//! What the service worker says about the app code that is running (docs/e2ee.md §9.3): signed by
//! the release key, not signed (development), or an update that did not verify. The worker posts
//! `{type: "bundle", state, version, key_fingerprint, reason}`; the pages ask once with `status`.
//!
//! Updates: opening the app (a new tab, a reload) starts the newest verified release: before the
//! app starts, the loading screen asks the service worker for it (loader.js, sw.js `freshCheck`,
//! #2707). A page already open keeps running its release and offers the reload when a new one
//! waits. A page too old for the server (`/client-compatibility`) or for its data (a key bag a
//! newer version wrote) switches by itself once the user left it alone for a moment and no call
//! runs, else it says so. Every switch goes to a release the worker verified (docs/e2ee.md §9.3).

use std::cell::Cell;
use std::time::Duration;

use crate::reactive::SetIfAlive;
use leptos::prelude::*;
use teamcraft_client_api::failure::ActionFailure;
use teamcraft_client_api::updates::ClientVersion;
use teamcraft_proto::ClientCompatibilityResponse;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};

/// At most this often the page looks for a new release (`registration.update()`) and asks the
/// server which versions it supports.
const UPDATE_CHECK_THROTTLE: Duration = Duration::from_secs(15 * 60);
/// A page open for long looks this often even without becoming visible or online again.
const UPDATE_CHECK_INTERVAL_MS: u64 = 60 * 60 * 1000;
/// How long "Reload now" waits for the new release to take over before it says that it didn't. The
/// running worker may first finish an event (a push, a file it is fetching).
const SWITCH_TIMEOUT: Duration = Duration::from_secs(60);
const COMPATIBILITY_PATH: &str = "/api/v1/client-compatibility";
/// A page too old to keep working switches once the user left it alone this long.
const IDLE_BEFORE_SWITCH: Duration = Duration::from_secs(30);
/// At most one switch by itself per tab in this time: one that lands on the old release again (the
/// new one didn't take over) doesn't loop.
const AUTO_SWITCH_GAP: Duration = Duration::from_secs(10 * 60);
/// Where the tab keeps the time of its last switch by itself (`sessionStorage`, survives the reload).
const AUTO_SWITCH_KEY: &str = "teamcraft-release-auto-switch-ms";

thread_local! {
  static LAST_UPDATE_CHECK_MS: Cell<f64> = const { Cell::new(f64::MIN) };
  static IS_RELOADING: Cell<bool> = const { Cell::new(false) };
  /// The user's last key press or pointer press on the page; `None` before the first.
  static MAYBE_INTERACTION_MS: Cell<Option<f64>> = const { Cell::new(None) };
  static IS_RETRY_SCHEDULED: Cell<bool> = const { Cell::new(false) };
  static MAYBE_REGISTRATION: std::cell::RefCell<Option<web_sys::ServiceWorkerRegistration>> =
    const { std::cell::RefCell::new(None) };
}

/// Verification state of the web bundle.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum BundleState {
  /// No answer yet (no worker, the desktop shell, or still installing).
  #[default]
  Unknown,
  /// Every file matched the signed release manifest.
  Verified {
    version: String,
    key_fingerprint: String,
  },
  /// The worker has no release key pinned: a development build.
  Unsigned,
  /// The browser cannot verify Ed25519 signatures; the app runs unverified.
  Unsupported,
  /// The server offered a bundle that does not verify; the previous verified one keeps running.
  Rejected { reason: String },
}

impl BundleState {
  /// Reads a worker message; `None` for anything else.
  pub fn from_message(data: &JsValue) -> Option<Self> {
    let text = |key: &str| {
      js_sys::Reflect::get(data, &JsValue::from_str(key))
        .ok()
        .and_then(|value| value.as_string())
        .unwrap_or_default()
    };
    if text("type") != "bundle" {
      return None;
    }
    Some(Self::parse(
      &text("state"),
      text("version"),
      text("key_fingerprint"),
      text("reason"),
    ))
  }

  fn parse(state: &str, version: String, key_fingerprint: String, reason: String) -> Self {
    match state {
      "verified" => Self::Verified {
        version,
        key_fingerprint,
      },
      "unsigned" => Self::Unsigned,
      "unsupported" => Self::Unsupported,
      "rejected" => Self::Rejected { reason },
      _ => Self::Unknown,
    }
  }

  /// Whether the user should be told right away.
  pub fn needs_warning(&self) -> bool {
    match self {
      Self::Rejected { .. } => true,
      // A development build is expected to be unsigned; a release build should not be.
      Self::Unsigned | Self::Unsupported => !cfg!(debug_assertions),
      Self::Unknown | Self::Verified { .. } => false,
    }
  }
}

/// The state shared through context; created once in `App`.
#[derive(Clone, Copy)]
pub struct Bundle(pub RwSignal<BundleState>);

/// Whether a newer release than this page's should take over.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ReleaseUpdate {
  #[default]
  Current,
  /// A verified new release waits, or another tab already reloaded into it: reloading switches.
  Ready,
  /// The server no longer supports this version (`/client-compatibility`); reloading picks up the
  /// release the server serves now.
  TooOld { minimum_version: String },
  /// The data is in a format a newer version wrote (a key bag, a message, the local database):
  /// this version can't work with it (#2707).
  DataTooNew,
}

impl ReleaseUpdate {
  /// This version can't keep working: it switches by itself once nobody uses the page.
  fn is_needed(&self) -> bool {
    matches!(self, Self::TooOld { .. } | Self::DataTooNew)
  }
}

/// How the page is used right now, for [`may_switch_by_itself`].
#[derive(Clone, Copy, Debug, PartialEq)]
struct PageUse {
  /// Since the user's last key or pointer press; `None` when they haven't touched the page.
  maybe_idle_ms: Option<f64>,
  is_in_call: bool,
  /// Since this tab last switched by itself.
  maybe_since_auto_switch_ms: Option<f64>,
}

/// Whether a page too old to keep working switches to the waiting release without asking.
#[derive(Clone, Copy, Debug, PartialEq)]
enum AutoSwitch {
  Now,
  /// Not now (in use, in a call): ask again after this long.
  Later {
    after_ms: f64,
  },
  /// The banner offers the reload.
  Ask,
}

/// The update state shared through context; created once in `App`.
#[derive(Clone, Copy)]
pub struct Release(pub RwSignal<ReleaseUpdate>);

/// Follows the service worker's messages and asks for the current state. Browser only.
pub fn watch(state: RwSignal<BundleState>) {
  let Some(container) = crate::service_worker::container() else {
    return;
  };
  let listener = Closure::<dyn FnMut(web_sys::MessageEvent)>::new(move |event: web_sys::MessageEvent| {
    if let Some(next) = BundleState::from_message(&event.data()) {
      state.set_if_alive(next);
    }
  });
  if container
    .add_event_listener_with_callback("message", listener.as_ref().unchecked_ref())
    .is_err()
  {
    return;
  }
  listener.forget();
  let Ok(ask) = container.ready() else { return };
  wasm_bindgen_futures::spawn_local(async move {
    if let Ok(registration) = wasm_bindgen_futures::JsFuture::from(ask).await
      && let Ok(registration) = registration.dyn_into::<web_sys::ServiceWorkerRegistration>()
      && let Some(worker) = registration.active()
    {
      let request = js_sys::Object::new();
      drop(js_sys::Reflect::set(
        &request,
        &JsValue::from_str("type"),
        &JsValue::from_str("status"),
      ));
      drop(worker.post_message(&request));
    }
  });
}

/// Follows the service worker registration for a waiting release and checks for one now and then
/// (when the page becomes visible, comes back online, and hourly; throttled). Browser only.
pub fn watch_releases(state: RwSignal<ReleaseUpdate>) {
  let Some(container) = crate::service_worker::container() else {
    return;
  };
  follow_interaction();
  let on_controller_change = Closure::<dyn FnMut()>::new(move || {
    // async-ok: a thread-local Cell, not a signal.
    if IS_RELOADING.get() {
      reload();
    } else {
      // Another tab reloaded into the new release; this page still runs the old one.
      state.set_if_alive(ReleaseUpdate::Ready);
    }
  });
  if container
    .add_event_listener_with_callback("controllerchange", on_controller_change.as_ref().unchecked_ref())
    .is_ok()
  {
    // Lives as long as the page.
    on_controller_change.forget();
  }
  let Ok(ready) = container.ready() else { return };
  wasm_bindgen_futures::spawn_local(async move {
    let Ok(registration) = wasm_bindgen_futures::JsFuture::from(ready).await else {
      return;
    };
    let registration: web_sys::ServiceWorkerRegistration = registration.unchecked_into();
    // async-ok: a thread-local, not a signal.
    MAYBE_REGISTRATION.with(|slot| *slot.borrow_mut() = Some(registration.clone()));
    if registration.waiting().is_some() && has_controller() {
      mark_ready(state);
    }
    follow_installs(&registration, state);
    check_for_update(&registration, state);
    let check = {
      let registration = registration.clone();
      move || check_for_update(&registration, state)
    };
    let on_wake = Closure::<dyn FnMut()>::new({
      let check = check.clone();
      move || {
        if web_sys::window()
          .and_then(|window| window.document())
          .is_some_and(|document| document.visibility_state() == web_sys::VisibilityState::Visible)
        {
          check();
        }
      }
    });
    if let Some(window) = web_sys::window() {
      for event in ["visibilitychange", "online"] {
        drop(window.add_event_listener_with_callback(event, on_wake.as_ref().unchecked_ref()));
      }
    }
    on_wake.forget();
    // Only the throttle decides; checks while hidden are cheap and skipped often.
    if let Some(window) = web_sys::window() {
      let tick = Closure::<dyn FnMut()>::new(check);
      drop(window.set_interval_with_callback_and_timeout_and_arguments_0(
        tick.as_ref().unchecked_ref(),
        i32::try_from(UPDATE_CHECK_INTERVAL_MS).unwrap_or(i32::MAX),
      ));
      tick.forget();
    }
  });
}

/// Reloads into the new release: asks the waiting worker to take over and reloads once it has
/// (`controllerchange`). Without a waiting worker (another tab switched already) it just reloads.
///
/// It never reloads before the new release took over (#1045): the browser activates the waiting
/// worker only once the running one has finished its events, and a reload before that comes back
/// on the old release, with the banner still there. Fails when the switch took longer than
/// [`SWITCH_TIMEOUT`]; the page then keeps running and the user can try again.
pub async fn apply_update() -> Result<(), ActionFailure> {
  IS_RELOADING.set(true);
  let maybe_registration = match crate::service_worker::container().map(|container| container.ready()) {
    Some(Ok(ready)) => wasm_bindgen_futures::JsFuture::from(ready)
      .await
      .ok()
      .map(JsCast::unchecked_into::<web_sys::ServiceWorkerRegistration>),
    _ => None,
  };
  let Some(registration) = maybe_registration else {
    reload();
    return stays_on_page().await;
  };
  let deadline_ms = js_sys::Date::now() + SWITCH_TIMEOUT.as_secs_f64() * 1000.0;
  let mut maybe_worker = registration.waiting();
  while let Some(worker) = maybe_worker {
    ask_to_take_over(&worker);
    let remaining_ms = deadline_ms - js_sys::Date::now();
    let event = if remaining_ms <= 0.0 {
      SwitchEvent::TimedOut
    } else {
      next_switch_event(&worker, remaining_ms).await
    };
    maybe_worker = match switch_step(event, registration.waiting().is_some()) {
      // The page reloads on `controllerchange` (`watch_releases`).
      SwitchStep::KeepWaiting => Some(worker),
      SwitchStep::AskNewer => registration.waiting(),
      SwitchStep::GiveUp => {
        return Err(ActionFailure::other("the new release did not take over in time"));
      },
      SwitchStep::Reload => None,
    };
  }
  reload();
  stays_on_page().await
}

/// What happened to the waiting worker while the page waits for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SwitchEvent {
  State(web_sys::ServiceWorkerState),
  TimedOut,
}

/// What [`apply_update`] does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SwitchStep {
  /// It takes over (or still waits for the running worker to finish): the reload follows on
  /// `controllerchange`.
  KeepWaiting,
  /// It was replaced by an even newer release, which waits now: ask that one.
  AskNewer,
  /// Nothing waits any more: the newest release is active, a reload loads it.
  Reload,
  GiveUp,
}

fn switch_step(event: SwitchEvent, has_waiting: bool) -> SwitchStep {
  match event {
    SwitchEvent::TimedOut => SwitchStep::GiveUp,
    SwitchEvent::State(web_sys::ServiceWorkerState::Redundant) if has_waiting => SwitchStep::AskNewer,
    SwitchEvent::State(web_sys::ServiceWorkerState::Redundant) => SwitchStep::Reload,
    SwitchEvent::State(_) => SwitchStep::KeepWaiting,
  }
}

fn ask_to_take_over(worker: &web_sys::ServiceWorker) {
  let message = js_sys::Object::new();
  drop(js_sys::Reflect::set(
    &message,
    &"type".into(),
    &"skip_waiting".into(),
  ));
  if let Err(error) = worker.post_message(&message) {
    tracing::warn!(?error, "could not ask the new release to take over");
  }
}

/// The worker's next state change, or [`SwitchEvent::TimedOut`] after `timeout_ms`.
async fn next_switch_event(worker: &web_sys::ServiceWorker, timeout_ms: f64) -> SwitchEvent {
  let changed = {
    let worker = worker.clone();
    js_sys::Promise::new(&mut |resolve, _reject| {
      let options = web_sys::AddEventListenerOptions::new();
      options.set_once(true);
      drop(
        worker.add_event_listener_with_callback_and_add_event_listener_options(
          "statechange",
          &resolve,
          &options,
        ),
      );
    })
  };
  let timeout = wait_promise(Duration::from_secs_f64(timeout_ms / 1000.0));
  let race = js_sys::Promise::race(&js_sys::Array::of2(&changed, &timeout));
  match wasm_bindgen_futures::JsFuture::from(race).await {
    // The timer resolves with `undefined`, a `statechange` with its event.
    Ok(value) if value.is_undefined() => SwitchEvent::TimedOut,
    _ => SwitchEvent::State(worker.state()),
  }
}

/// After `reload()` the page goes away; if it is still here after [`SWITCH_TIMEOUT`], the reload
/// didn't happen.
async fn stays_on_page() -> Result<(), ActionFailure> {
  wait(SWITCH_TIMEOUT).await;
  Err(ActionFailure::other("the page did not reload"))
}

/// Marks the update as ready when a new release finished installing while this page runs.
fn follow_installs(registration: &web_sys::ServiceWorkerRegistration, state: RwSignal<ReleaseUpdate>) {
  let on_update_found = Closure::<dyn FnMut()>::new({
    let registration = registration.clone();
    move || {
      let Some(installing) = registration.installing() else {
        return;
      };
      let worker = installing.clone();
      let on_state_change = Closure::<dyn FnMut()>::new(move || {
        if worker.state() == web_sys::ServiceWorkerState::Installed && has_controller() {
          mark_ready(state);
        }
      });
      drop(
        installing.add_event_listener_with_callback("statechange", on_state_change.as_ref().unchecked_ref()),
      );
      on_state_change.forget();
    }
  });
  drop(
    registration.add_event_listener_with_callback("updatefound", on_update_found.as_ref().unchecked_ref()),
  );
  on_update_found.forget();
}

/// Asks the browser to look for a new release and the server whether this version is still
/// supported; at most once per [`UPDATE_CHECK_THROTTLE`].
fn check_for_update(registration: &web_sys::ServiceWorkerRegistration, state: RwSignal<ReleaseUpdate>) {
  let now = js_sys::Date::now();
  let throttle_ms = UPDATE_CHECK_THROTTLE.as_secs_f64() * 1000.0;
  if now - LAST_UPDATE_CHECK_MS.get() < throttle_ms {
    return;
  }
  LAST_UPDATE_CHECK_MS.set(now);
  if let Ok(promise) = registration.update() {
    wasm_bindgen_futures::spawn_local(async move {
      if let Err(error) = wasm_bindgen_futures::JsFuture::from(promise).await {
        tracing::debug!(?error, "could not look for a new release");
      }
    });
  }
  wasm_bindgen_futures::spawn_local(async move {
    match fetch_compatibility().await {
      Ok(compatibility) => {
        if let Some(update) = compatibility_update(env!("CARGO_PKG_VERSION"), &compatibility) {
          needs_newer_release(state, update);
        }
      },
      Err(error) => tracing::debug!(%error, "could not ask the server for supported versions"),
    }
  });
}

/// A newer release waits: the banner offers it, and a page too old to keep working switches to it
/// when it may ([`may_switch_by_itself`]).
fn mark_ready(state: RwSignal<ReleaseUpdate>) {
  offer_reload(state);
  try_switch_by_itself(state);
}

/// The banner offers the waiting release, unless it already says why this version can't go on.
fn offer_reload(state: RwSignal<ReleaseUpdate>) {
  if state
    .try_get_untracked()
    .is_some_and(|current| !current.is_needed())
  {
    state.set_if_alive(ReleaseUpdate::Ready);
  }
}

/// This version can't keep working (`update` is [`ReleaseUpdate::TooOld`] or
/// [`ReleaseUpdate::DataTooNew`]): says so, looks for a new release at once and switches to one
/// as soon as it waits and the page may.
pub fn needs_newer_release(state: RwSignal<ReleaseUpdate>, update: ReleaseUpdate) {
  let Some(current) = state.try_get_untracked() else {
    return;
  };
  if current.is_needed() {
    return;
  }
  tracing::warn!(?update, "this version is too old; looking for a newer release");
  state.set_if_alive(update);
  let Some(registration) = MAYBE_REGISTRATION.with(|slot| slot.borrow().clone()) else {
    return;
  };
  if registration.waiting().is_some() {
    // Not now (in use, in a call): it asks again later, and the banner says why meanwhile.
    try_switch_by_itself(state);
  } else if let Ok(promise) = registration.update() {
    // A release it finds is installed and verified by the worker; `follow_installs` switches.
    wasm_bindgen_futures::spawn_local(async move {
      if let Err(error) = wasm_bindgen_futures::JsFuture::from(promise).await {
        tracing::debug!(?error, "could not look for a new release");
      }
    });
  }
}

/// Asks the waiting release to take over when [`may_switch_by_itself`] allows it; the page reloads
/// on `controllerchange` (`watch_releases`), like after "Reload". `true` when it asked.
fn try_switch_by_itself(state: RwSignal<ReleaseUpdate>) -> bool {
  if !state.try_get_untracked().is_some_and(|update| update.is_needed()) {
    return false;
  }
  let maybe_waiting = MAYBE_REGISTRATION.with(|slot| {
    slot
      .borrow()
      .as_ref()
      .and_then(|registration| registration.waiting())
  });
  let Some(waiting) = maybe_waiting else {
    return false;
  };
  if !has_controller() || IS_RELOADING.get() {
    return false;
  }
  match may_switch_by_itself(page_use()) {
    AutoSwitch::Now => {
      tracing::info!("this version is too old: switching to the new release");
      remember_auto_switch();
      IS_RELOADING.set(true);
      let message = js_sys::Object::new();
      drop(js_sys::Reflect::set(
        &message,
        &"type".into(),
        &"skip_waiting".into(),
      ));
      if let Err(error) = waiting.post_message(&message) {
        IS_RELOADING.set(false);
        tracing::warn!(?error, "could not ask the new release to take over");
        return false;
      }
      true
    },
    AutoSwitch::Later { after_ms } => {
      if !IS_RETRY_SCHEDULED.replace(true) {
        wasm_bindgen_futures::spawn_local(async move {
          wait(Duration::from_secs_f64(after_ms / 1000.0)).await;
          // async-ok: a thread-local Cell, not a signal.
          IS_RETRY_SCHEDULED.set(false);
          try_switch_by_itself(state);
        });
      }
      false
    },
    AutoSwitch::Ask => false,
  }
}

/// A page too old to keep working switches once the user left it alone for [`IDLE_BEFORE_SWITCH`]
/// (or never touched it) and no call runs, other tabs or not (they can't keep working either).
/// Never twice within [`AUTO_SWITCH_GAP`]: then the banner says why and offers the reload.
fn may_switch_by_itself(page: PageUse) -> AutoSwitch {
  let gap_ms = AUTO_SWITCH_GAP.as_secs_f64() * 1000.0;
  if page
    .maybe_since_auto_switch_ms
    .is_some_and(|since| (0.0..gap_ms).contains(&since))
  {
    return AutoSwitch::Ask;
  }
  let idle_needed_ms = IDLE_BEFORE_SWITCH.as_secs_f64() * 1000.0;
  match page.maybe_idle_ms {
    _ if page.is_in_call => AutoSwitch::Later {
      after_ms: idle_needed_ms,
    },
    Some(idle_ms) if idle_ms < idle_needed_ms => AutoSwitch::Later {
      after_ms: idle_needed_ms - idle_ms,
    },
    _ => AutoSwitch::Now,
  }
}

fn page_use() -> PageUse {
  let now = js_sys::Date::now();
  PageUse {
    maybe_idle_ms: MAYBE_INTERACTION_MS.get().map(|at| now - at),
    is_in_call: is_in_call(),
    maybe_since_auto_switch_ms: last_auto_switch_ms().map(|at| now - at),
  }
}

#[cfg(target_arch = "wasm32")]
fn is_in_call() -> bool {
  crate::web_calls::is_in_call()
}

#[cfg(not(target_arch = "wasm32"))]
fn is_in_call() -> bool {
  false
}

fn session_storage() -> Option<web_sys::Storage> {
  web_sys::window()?.session_storage().ok().flatten()
}

fn last_auto_switch_ms() -> Option<f64> {
  session_storage()?
    .get_item(AUTO_SWITCH_KEY)
    .ok()
    .flatten()?
    .parse()
    .ok()
}

fn remember_auto_switch() {
  // Without the session's storage the gap isn't kept; the idle wait still keeps it from repeating
  // under the user's hands.
  if let Some(storage) = session_storage() {
    drop(storage.set_item(AUTO_SWITCH_KEY, &js_sys::Date::now().to_string()));
  }
}

/// Notes the user's key and pointer presses: a page they touched is in use.
fn follow_interaction() {
  let Some(window) = web_sys::window() else { return };
  // async-ok: a thread-local Cell, not a signal; the listener lives as long as the page.
  let on_input = Closure::<dyn FnMut()>::new(|| MAYBE_INTERACTION_MS.set(Some(js_sys::Date::now())));
  let options = web_sys::AddEventListenerOptions::new();
  options.set_capture(true);
  options.set_passive(true);
  for event in ["pointerdown", "keydown"] {
    drop(
      window.add_event_listener_with_callback_and_add_event_listener_options(
        event,
        on_input.as_ref().unchecked_ref(),
        &options,
      ),
    );
  }
  // Lives as long as the page.
  on_input.forget();
}

/// `TooOld` when the server needs a newer client than `running`.
fn compatibility_update(running: &str, compatibility: &ClientCompatibilityResponse) -> Option<ReleaseUpdate> {
  let running = ClientVersion::parse(running).ok()?;
  let minimum = ClientVersion::parse(&compatibility.minimum_client_version).ok()?;
  (running < minimum).then(|| ReleaseUpdate::TooOld {
    minimum_version: compatibility.minimum_client_version.clone(),
  })
}

async fn fetch_compatibility() -> Result<ClientCompatibilityResponse, String> {
  let window = web_sys::window().ok_or("no window")?;
  let response: web_sys::Response =
    wasm_bindgen_futures::JsFuture::from(window.fetch_with_str(COMPATIBILITY_PATH))
      .await
      .map_err(|error| format!("{error:?}"))?
      .unchecked_into();
  if !response.ok() {
    return Err(format!("HTTP {}", response.status()));
  }
  let text = response.text().map_err(|error| format!("{error:?}"))?;
  let text = wasm_bindgen_futures::JsFuture::from(text)
    .await
    .map_err(|error| format!("{error:?}"))?
    .as_string()
    .unwrap_or_default();
  serde_json::from_str(&text).map_err(|error| error.to_string())
}

/// A `setTimeout` as a future.
async fn wait(duration: Duration) {
  drop(wasm_bindgen_futures::JsFuture::from(wait_promise(duration)).await);
}

/// A promise that resolves with `undefined` after `duration`.
fn wait_promise(duration: Duration) -> js_sys::Promise {
  let timeout_ms = i32::try_from(duration.as_millis()).unwrap_or(i32::MAX);
  js_sys::Promise::new(&mut |resolve, _reject| {
    if let Some(window) = web_sys::window() {
      drop(window.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, timeout_ms));
    }
  })
}

fn has_controller() -> bool {
  crate::service_worker::container().is_some_and(|container| container.controller().is_some())
}

/// Reloads the page (into the newest release).
pub(crate) fn reload() {
  if let Some(window) = web_sys::window()
    && let Err(error) = window.location().reload()
  {
    tracing::warn!(?error, "could not reload");
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_update_banner_is_translated() {
    use crate::i18n::{Locale, translate};
    for locale in [Locale::En, Locale::De] {
      for key in [
        "release-ready",
        "release-too-old",
        "release-data-too-new",
        "release-reload",
      ] {
        assert_ne!(translate(locale, key, None), key, "{locale:?} lacks {key}");
      }
    }
  }

  #[test]
  fn the_switch_waits_for_the_new_release_and_never_reloads_onto_the_old_one() {
    use web_sys::ServiceWorkerState as State;
    // Still waiting for the running worker, or taking over: the reload comes with
    // `controllerchange`, not before.
    for state in [State::Installed, State::Activating, State::Activated] {
      assert_eq!(
        switch_step(SwitchEvent::State(state), true),
        SwitchStep::KeepWaiting
      );
      assert_eq!(
        switch_step(SwitchEvent::State(state), false),
        SwitchStep::KeepWaiting
      );
    }
    // Replaced by an even newer release (a nightly while the user decided).
    assert_eq!(
      switch_step(SwitchEvent::State(State::Redundant), true),
      SwitchStep::AskNewer
    );
    assert_eq!(
      switch_step(SwitchEvent::State(State::Redundant), false),
      SwitchStep::Reload
    );
    // Too long: say so instead of reloading onto the old release.
    assert_eq!(switch_step(SwitchEvent::TimedOut, true), SwitchStep::GiveUp);
  }

  #[test]
  fn the_switch_failure_is_translated() {
    use crate::i18n::{Locale, translate};
    for locale in [Locale::En, Locale::De] {
      assert_ne!(
        translate(locale, "release-switch-failed", None),
        "release-switch-failed"
      );
    }
  }

  #[test]
  fn only_a_server_that_needs_a_newer_client_asks_for_an_update() {
    let compatibility = |minimum: &str| ClientCompatibilityResponse {
      server_version: "1.4.0".into(),
      minimum_client_version: minimum.into(),
    };
    assert_eq!(compatibility_update("1.0.0", &compatibility("1.0.0")), None);
    assert_eq!(compatibility_update("1.2.0", &compatibility("1.0.0")), None);
    assert_eq!(
      compatibility_update("1.0.0-rc.7", &compatibility("1.0.0")),
      Some(ReleaseUpdate::TooOld {
        minimum_version: "1.0.0".into()
      })
    );
    // Garbage from the server never blocks the app.
    assert_eq!(compatibility_update("1.0.0", &compatibility("latest")), None);
  }

  mod switching_by_itself {
    use super::*;

    const MINUTE_MS: f64 = 60_000.0;

    #[test]
    fn a_page_too_old_switches_once_left_alone() {
      assert_eq!(may_switch_by_itself(page(None)), AutoSwitch::Now);
      assert_eq!(may_switch_by_itself(page(Some(40_000.0))), AutoSwitch::Now);
      assert_eq!(
        may_switch_by_itself(page(Some(5_000.0))),
        AutoSwitch::Later { after_ms: 25_000.0 }
      );
    }

    #[test]
    fn never_in_a_call() {
      let in_call = PageUse {
        is_in_call: true,
        ..page(Some(MINUTE_MS))
      };
      assert_eq!(
        may_switch_by_itself(in_call),
        AutoSwitch::Later { after_ms: 30_000.0 }
      );
    }

    #[test]
    fn a_tab_switches_by_itself_at_most_once_in_the_gap() {
      let just_switched = PageUse {
        maybe_since_auto_switch_ms: Some(5_000.0),
        ..page(None)
      };
      assert_eq!(may_switch_by_itself(just_switched), AutoSwitch::Ask);
      let long_ago = PageUse {
        maybe_since_auto_switch_ms: Some(11.0 * MINUTE_MS),
        ..page(None)
      };
      assert_eq!(may_switch_by_itself(long_ago), AutoSwitch::Now);
    }

    fn page(maybe_idle_ms: Option<f64>) -> PageUse {
      PageUse {
        maybe_idle_ms,
        is_in_call: false,
        maybe_since_auto_switch_ms: None,
      }
    }
  }

  #[test]
  fn states_are_read_from_the_workers_words() {
    assert_eq!(
      BundleState::parse("verified", "1.2".into(), "abcd".into(), String::new()),
      BundleState::Verified {
        version: "1.2".into(),
        key_fingerprint: "abcd".into()
      }
    );
    assert_eq!(
      BundleState::parse("unsigned", String::new(), String::new(), String::new()),
      BundleState::Unsigned
    );
    assert_eq!(
      BundleState::parse("rejected", String::new(), String::new(), "hash mismatch".into()),
      BundleState::Rejected {
        reason: "hash mismatch".into()
      }
    );
    assert_eq!(
      BundleState::parse("pending", String::new(), String::new(), String::new()),
      BundleState::Unknown
    );
  }

  #[test]
  fn only_a_rejected_bundle_always_warns() {
    assert!(
      BundleState::Rejected {
        reason: String::new()
      }
      .needs_warning()
    );
    assert!(
      !BundleState::Verified {
        version: String::new(),
        key_fingerprint: String::new()
      }
      .needs_warning()
    );
    assert!(!BundleState::Unknown.needs_warning());
  }
}
