//! The web core in a dedicated worker over the OPFS store (issue #2363, e2ee.md §9.1, §9.4).
//!
//! The IndexedDB store reads every record when it opens; the OPFS store reads an index and a record
//! when asked, but its sync access handles exist only in dedicated workers. So a member's core runs
//! in one, started by the tab that holds the account's Web Lock (`web_tabs`): that tab's page is to
//! its worker what a follower tab is to the owner tab. It sends the same `core_*` commands, as JSON,
//! and hears the same change notices; the worker runs `web_core` exactly as an owner tab without a
//! lock would.
//!
//! **No second download.** The worker runs the app's own wasm: the page posts its compiled module
//! (`wasm_bindgen::module()`) and the URL of its bindings to `core-worker.js`, which instantiates it
//! there; `main` sees the worker's scope and calls [`run`] instead of mounting the UI. The split
//! modules the core asks for load in the worker through the same chunk loader. A guest's meeting,
//! which runs the core in the page, downloads nothing more (robustness.md, "Download size").
//!
//! **What stays in the page**, and goes over the channel: the access token and ID token (the worker
//! reads the DPoP key from IndexedDB itself, it is the same origin's), visibility and the page's
//! lifecycle (hidden, frozen, closed: the worker saves the store's index and flushes), the request
//! for persistent storage, the service worker's messages, background failures and the "store was
//! ready" mark in `localStorage`. Calls run in the page, which asks the worker for the join and
//! each call key binding (the device key stays here, e2ee.md §8, #2397); streamed videos download
//! whole for now (the rest of #2363).
//!
//! **Which core.** The worker runs for a member who turned it on (`teamcraft.coreWorker = "1"`),
//! and always once the store lives on OPFS (its SQL store's pool, or an older record log): only a
//! worker can read it. Never for guests. A worker that finds the store in the page's IndexedDB
//! mirror (the core ran in the page) moves it into OPFS first (e2ee.md §9.1, "One home"). It isn't
//! the default yet (#2407); once it is, every member's store moves the same way.
//!
//! **The back/forward cache** (#2407). A navigation that keeps the page in the history may put it
//! into the browser's back/forward cache, which freezes the page and its worker, possibly between
//! two writes through an OPFS sync access handle; when Chrome later ends the frozen worker (the
//! cache evicts the page, or another page wants the files), its renderer crashes in the next write,
//! or hangs and keeps the files locked. So the page ends its worker itself when it goes into the
//! cache or is frozen (`pagehide` with `persisted`, `freeze`), before the browser freezes it: the
//! worker is then torn down like on a reload, which is safe, and the store's writes are in its
//! files. When the page comes back (`pageshow` with `persisted`, `resume`), a new worker opens the
//! store and catches up ([`watch_page_lifecycle`]).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::time::Duration;

use futures_channel::{mpsc, oneshot};
use futures_util::StreamExt;
use futures_util::future::{Either, select};
use serde_json::Value;
use teamcraft_client_api::failure::ActionFailure;
use teamcraft_core::platform;
use teamcraft_proto::UserId;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{DedicatedWorkerGlobalScope, MessageEvent, Worker, WorkerOptions, WorkerType};

use crate::core_worker_messages::{FailureTag, ToPage, ToWorker};
use crate::settings::load_string;
use crate::store_opening::StoreOpening;

/// The worker's script (`core-worker.js`, copied as it is): it instantiates the module it is sent.
const WORKER_SCRIPT: &str = "/core-worker.js";
/// Where `init.js` puts the absolute URL of the app's bindings, for the worker to import.
const GLUE_URL_GLOBAL: &str = "teamcraftMainJs";
/// Where `core-worker.js` keeps the messages that arrived before [`run`] listened.
const INBOX_GLOBAL: &str = "teamcraftCoreWorkerInbox";
/// The switch in `localStorage` that runs a member's core in the worker (`"1"`, #2397; not the
/// default yet, #2407). A store that already moved to the worker runs there anyway.
const SWITCH_KEY: &str = "teamcraft.coreWorker";
/// How long the page waits for the worker to start: instantiating the module and the support check.
/// The worker compiles nothing (it gets the compiled module), so this is generous.
const START_TIMEOUT: Duration = Duration::from_secs(20);
/// How long a call waits for its answer: a catch-up holds the core for a while, never this long.
const CALL_TIMEOUT: Duration = Duration::from_secs(120);
/// How long closing waits for the worker to drop its store (the next owner opens the files).
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
/// What calls answer once the worker failed.
const WORKER_DIED: &str = "the core's worker stopped; reload the page";
/// What calls answer that the worker had when the page went into the back/forward cache or was
/// frozen: the worker ended, and it may or may not have run them.
const WORKER_RESTARTED: &str = "the core's worker restarted; try again";

thread_local! {
  static IS_WORKER: Cell<Option<bool>> = const { Cell::new(None) };
  /// In the worker: whether the page is visible, as the page last said.
  static IS_VISIBLE: Cell<bool> = const { Cell::new(true) };
  /// In the worker: whether the store was ready on this device before (the page's `localStorage`).
  static WAS_STORE_READY: Cell<bool> = const { Cell::new(false) };
  /// In the worker: the core's token copy, which [`run`] feeds from the page.
  static TOKENS: RefCell<Option<mpsc::UnboundedSender<TokenUpdate>>> = const { RefCell::new(None) };
  /// In the page: what its core's worker does on the page lifecycle ([`watch_page_lifecycle`]),
  /// set while the link lives. The link's code is in `tabs`, which a guest's page never loads.
  static ON_LIFECYCLE: RefCell<Option<js_sys::Function>> = const { RefCell::new(None) };
  /// In the page: its core's worker, which the panic hook ends ([`end_after_panic`]).
  static CURRENT_WORKER: RefCell<Option<Worker>> = const { RefCell::new(None) };
}

/// The page's end of its core's worker. Dropping it ends the worker.
pub(crate) struct WorkerLink {
  /// The worker that runs the core now: a new one after the page came back ([`Self::resume`]).
  worker: RefCell<Worker>,
  /// The URL of the app's bindings, which each worker imports.
  glue: String,
  /// What a new worker starts its core with: the first start, with the newest token and store
  /// state.
  restart: RefCell<WorkerStart>,
  phase: Cell<Phase>,
  /// How often the page ended the worker: a call's timeout starts over after that.
  suspensions: Cell<u32>,
  /// Messages for the worker while it is ended or starting again, sent once it started.
  held: RefCell<Vec<Held>>,
  next_call: Cell<u64>,
  pending: RefCell<HashMap<u64, oneshot::Sender<Result<Value, String>>>>,
  /// Until the worker said it started.
  maybe_started: RefCell<Option<oneshot::Sender<Result<(), StartFailure>>>>,
  /// Called on the worker's notices: data changed, the catalog build, failures.
  on_event: Box<dyn Fn(WorkerEvent)>,
  /// Alive as long as the link: the page's token loop stops with it.
  alive: Rc<()>,
  /// The worker failed (a panic ends its instance): calls fail at once instead of timing out.
  is_dead: Cell<bool>,
  /// Set on each worker the link starts.
  on_message: Closure<dyn FnMut(MessageEvent)>,
  on_error: Closure<dyn FnMut(web_sys::ErrorEvent)>,
  /// What [`watch_page_lifecycle`] calls while the link lives (`ON_LIFECYCLE`).
  on_lifecycle: Closure<dyn FnMut(web_sys::Event)>,
}

/// Where the worker stands in the page's lifecycle (#2407).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
  /// It runs and takes messages.
  Running,
  /// The page went into the back/forward cache or was frozen: the worker was ended, messages wait.
  Suspended,
  /// The page came back: a new worker starts, messages wait until it did.
  Restarting,
}

/// A message held for the next worker; `maybe_call` names the call it carries.
struct Held {
  maybe_call: Option<u64>,
  json: String,
}

/// What the page hears from its worker besides answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WorkerEvent {
  /// The core's data changed: this tab's UI and the follower tabs (`is_local`: this tab only).
  Changed { is_local: bool },
  /// How far the store's first catalog build (or its move from IndexedDB) is, or that it waits for
  /// files another worker holds, while it shows.
  StoreOpening(Option<StoreOpening>),
  /// A command the core ran by itself failed (`feedback::report_background_failure`).
  Failure(ActionFailure),
  /// The device's store is set up: noted in `localStorage` (`was_data_lost` of a later start).
  StoreReady,
  /// The core wants a fresh ID token.
  WantsIdToken,
  /// The server refused the core's access token.
  WantsToken,
}

/// Why the worker didn't start.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum StartFailure {
  /// The browser can't run it: no module workers, no sync access handles, no bindings URL.
  #[error("this browser can't run the core in a worker: {0}")]
  Unsupported(String),
  /// It started and failed, or didn't answer.
  #[error("the core's worker did not start: {0}")]
  Failed(String),
}

/// What the page sends the worker to start its core.
pub(crate) struct WorkerStart {
  pub(crate) user: UserId,
  pub(crate) server_url: String,
  pub(crate) maybe_token: Option<String>,
  pub(crate) maybe_id_token: Option<String>,
  pub(crate) is_bound: bool,
  pub(crate) is_visible: bool,
  pub(crate) was_store_ready: bool,
}

/// A token for the core in the worker.
struct TokenUpdate {
  token: String,
  maybe_id_token: Option<String>,
  is_bound: bool,
}

/// Whether this code runs in a dedicated worker (the core's), not in a page.
pub(crate) fn is_worker() -> bool {
  IS_WORKER.with(|cached| match cached.get() {
    Some(is_worker) => is_worker,
    None => {
      let is_worker = js_sys::global().dyn_into::<DedicatedWorkerGlobalScope>().is_ok();
      cached.set(Some(is_worker));
      is_worker
    },
  })
}

/// Whether the core should run in a worker: when the user turned it on (#2397; not the default
/// yet, #2407).
pub(crate) fn is_wanted() -> bool {
  load_string(SWITCH_KEY).as_deref() == Some("1")
}

impl WorkerLink {
  /// Starts the worker and its core. `on_event` hears its notices for as long as the link lives.
  /// Called through `areas::start_core_worker`: only a member's page runs a worker, so the code
  /// that starts it and hears it is in `tabs`, not in a guest's download.
  pub(crate) async fn start(
    start: WorkerStart,
    on_event: impl Fn(WorkerEvent) + 'static,
  ) -> Result<Rc<Self>, StartFailure> {
    let glue = js_sys::Reflect::get(&js_sys::global(), &GLUE_URL_GLOBAL.into())
      .ok()
      .and_then(|url| url.as_string())
      .ok_or_else(|| StartFailure::Unsupported("the page doesn't name its bindings".to_owned()))?;
    let worker = new_worker()?;
    let (started, mut is_started) = oneshot::channel();
    let link = Rc::new_cyclic(|weak: &Weak<Self>| {
      let weak_for_errors = weak.clone();
      let weak_for_lifecycle = weak.clone();
      let weak = weak.clone();
      let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
        if let Some(link) = weak.upgrade() {
          link.receive(&event.data());
        }
      });
      let on_error = Closure::<dyn FnMut(web_sys::ErrorEvent)>::new(move |event: web_sys::ErrorEvent| {
        if let Some(link) = weak_for_errors.upgrade() {
          link.died(&event.message());
        }
      });
      let on_lifecycle = Closure::<dyn FnMut(web_sys::Event)>::new(move |event: web_sys::Event| {
        if let Some(link) = weak_for_lifecycle.upgrade() {
          link.on_page_lifecycle(&event);
        }
      });
      Self {
        worker: RefCell::new(worker),
        glue,
        restart: RefCell::new(start),
        phase: Cell::new(Phase::Running),
        suspensions: Cell::new(0),
        held: RefCell::default(),
        next_call: Cell::new(0),
        pending: RefCell::default(),
        maybe_started: RefCell::new(Some(started)),
        on_event: Box::new(on_event),
        alive: Rc::new(()),
        is_dead: Cell::new(false),
        on_message,
        on_error,
        on_lifecycle,
      }
    });
    link.listen(&link.worker.borrow());
    link.boot().map_err(StartFailure::Failed)?;
    let handler: &js_sys::Function = link.on_lifecycle.as_ref().unchecked_ref();
    ON_LIFECYCLE.with(|current| *current.borrow_mut() = Some(handler.clone()));
    loop {
      let suspensions = link.suspensions.get();
      let timeout = Box::pin(platform::sleep(START_TIMEOUT));
      match select(&mut is_started, timeout).await {
        Either::Left((Ok(Ok(())), _)) => return Ok(link),
        Either::Left((Ok(Err(failure)), _)) => return Err(failure),
        Either::Left((Err(_), _)) => return Err(StartFailure::Failed("the worker went away".to_owned())),
        // The page was away meanwhile: the worker that took over gets its time from now.
        // async-ok: a cell of the link, not a signal.
        Either::Right(_) if link.suspensions.get() != suspensions => {},
        Either::Right(_) => return Err(StartFailure::Failed("no answer".to_owned())),
      }
    }
  }

  /// Runs a `core_*` command on the worker's core, as a follower tab does on the owner's.
  pub(crate) async fn call(&self, command: &str, args: Value) -> Result<Value, String> {
    if self.is_dead.get() {
      return Err(WORKER_DIED.to_owned());
    }
    let id = self.next_call.get().wrapping_add(1);
    self.next_call.set(id);
    let (reply, mut answer) = oneshot::channel();
    self.pending.borrow_mut().insert(id, reply);
    self.post(&ToWorker::Call {
      id,
      command: command.to_owned(),
      args,
    });
    loop {
      let suspensions = self.suspensions.get();
      let timeout = Box::pin(platform::sleep(CALL_TIMEOUT));
      match select(&mut answer, timeout).await {
        Either::Left((Ok(result), _)) => return result,
        Either::Left((Err(_), _)) => return Err("the core's worker went away".to_owned()),
        // The page was away meanwhile (its timers ran out while it was frozen): the call waits for
        // the next worker, counted from now.
        // async-ok: cells of the link, not signals.
        Either::Right(_) if self.suspensions.get() != suspensions && !self.is_dead.get() => {},
        Either::Right(_) => {
          self.pending.borrow_mut().remove(&id);
          return Err(format!("{command}: the core's worker did not answer"));
        },
      }
    }
  }

  /// Hands the core a fresh access token (and ID token); `is_bound` says whether it is a DPoP
  /// token, whose key the worker reads itself.
  pub(crate) fn send_token(&self, token: String, maybe_id_token: Option<String>, is_bound: bool) {
    {
      let mut restart = self.restart.borrow_mut();
      restart.maybe_token = Some(token.clone());
      restart.maybe_id_token.clone_from(&maybe_id_token);
      restart.is_bound = is_bound;
    }
    self.post(&ToWorker::Token {
      token,
      maybe_id_token,
      is_bound,
    });
  }

  /// The page was shown or hidden: the core reads in the background only while it is in view.
  pub(crate) fn set_visible(&self, is_visible: bool) {
    self.post(&ToWorker::Visible { is_visible });
  }

  /// The page is hidden, frozen or closing: the worker saves the store's index and flushes.
  pub(crate) fn write_now(&self) {
    self.post(&ToWorker::WriteNow);
  }

  /// Saves and closes the store (its files are free for the next owner), then ends the worker.
  pub(crate) async fn close(&self) {
    let closed = Box::pin(self.call("core_close", Value::Null));
    match select(closed, Box::pin(platform::sleep(CLOSE_TIMEOUT))).await {
      Either::Left((Ok(_), _)) => {},
      Either::Left((Err(error), _)) => tracing::warn!(%error, "the core's worker did not close its store"),
      Either::Right(_) => tracing::warn!("the core's worker is still closing its store; ending it"),
    }
    self.worker.borrow().terminate();
  }

  /// Alive while the link is: loops for the worker end with it.
  pub(crate) fn alive(&self) -> Weak<()> {
    Rc::downgrade(&self.alive)
  }

  /// The page went into the back/forward cache or was frozen, or came back.
  fn on_page_lifecycle(self: &Rc<Self>, event: &web_sys::Event) {
    match event.type_().as_str() {
      "pagehide" if is_persisted(event) => self.suspend(),
      "freeze" => self.suspend(),
      "pageshow" if is_persisted(event) => self.resume(),
      "resume" => self.resume(),
      _ => {},
    }
  }

  /// The page goes into the back/forward cache or is frozen: the worker ends now, before the
  /// browser freezes it (#2407). It is torn down like on a reload; the store's writes are in its
  /// files. The calls it had may or may not have run: they fail, and the caller asks again. Calls
  /// from now on wait for the next worker ([`Self::resume`]).
  fn suspend(&self) {
    if self.phase.replace(Phase::Suspended) == Phase::Suspended {
      return;
    }
    self.suspensions.set(self.suspensions.get().wrapping_add(1));
    self.end_worker();
    let held: HashSet<u64> = self
      .held
      .borrow()
      .iter()
      .filter_map(|message| message.maybe_call)
      .collect();
    let sent: Vec<_> = {
      let mut pending = self.pending.borrow_mut();
      let ids: Vec<u64> = pending.keys().filter(|id| !held.contains(id)).copied().collect();
      ids.into_iter().filter_map(|id| pending.remove(&id)).collect()
    };
    for reply in sent {
      // The caller may have timed out.
      let _ = reply.send(Err(WORKER_RESTARTED.to_owned()));
    }
    tracing::info!("the page is away; its core's worker ended");
  }

  /// The page came back from the back/forward cache or a freeze: a new worker opens the store and
  /// catches up. What waited goes to it once it started ([`Self::restarted`]).
  fn resume(self: &Rc<Self>) {
    if self.phase.get() != Phase::Suspended || self.is_dead.get() {
      return;
    }
    let worker = match new_worker() {
      Ok(worker) => worker,
      Err(failure) => {
        self.died(&failure.to_string());
        return;
      },
    };
    self.listen(&worker);
    *self.worker.borrow_mut() = worker;
    self.phase.set(Phase::Restarting);
    self.restart.borrow_mut().is_visible = is_document_visible();
    if let Err(error) = self.boot() {
      self.died(&error);
      return;
    }
    let weak = Rc::downgrade(self);
    let suspensions = self.suspensions.get();
    wasm_bindgen_futures::spawn_local(async move {
      platform::sleep(START_TIMEOUT).await;
      let Some(link) = weak.upgrade() else {
        return;
      };
      // async-ok: cells of the link, not signals.
      let is_still_starting = link.phase.get() == Phase::Restarting;
      // async-ok: a cell of the link, not a signal.
      if is_still_starting && link.suspensions.get() == suspensions {
        link.died("no answer after the page came back");
      }
    });
  }

  /// Hands `worker` the link's listeners; the panic hook ends it from now on.
  fn listen(&self, worker: &Worker) {
    worker.set_onmessage(Some(self.on_message.as_ref().unchecked_ref()));
    worker.set_onerror(Some(self.on_error.as_ref().unchecked_ref()));
    CURRENT_WORKER.with(|current| *current.borrow_mut() = Some(worker.clone()));
  }

  /// Sends the worker the app's module and its core's start.
  fn boot(&self) -> Result<(), String> {
    let boot = js_sys::Object::new();
    let set = |name: &str, value: &JsValue| {
      // Deliberately ignored: setting a field of a fresh plain object can't fail.
      let _ = js_sys::Reflect::set(&boot, &name.into(), value);
    };
    set("type", &"boot".into());
    set("module", &wasm_bindgen::module());
    set("glue", &self.glue.as_str().into());
    self
      .worker
      .borrow()
      .post_message(&boot)
      .map_err(|error| format!("{error:?}"))?;
    let start = {
      let restart = self.restart.borrow();
      ToWorker::Start {
        user: restart.user,
        server_url: restart.server_url.clone(),
        maybe_token: restart.maybe_token.clone(),
        maybe_id_token: restart.maybe_id_token.clone(),
        is_bound: restart.is_bound,
        is_visible: restart.is_visible,
        was_store_ready: restart.was_store_ready,
      }
    };
    self.post_now(&start);
    Ok(())
  }

  /// Ends the current worker; nothing it still sends arrives.
  fn end_worker(&self) {
    let worker = self.worker.borrow();
    worker.set_onmessage(None);
    worker.set_onerror(None);
    worker.terminate();
  }

  /// Sends `message` to the worker, or holds it while the worker is ended or starts again. The
  /// page's visibility and "save now" aren't held: the next start carries the visibility, and an
  /// ended worker has nothing to save.
  fn post(&self, message: &ToWorker) {
    if self.phase.get() == Phase::Running {
      self.post_now(message);
      return;
    }
    if self.is_dead.get() || matches!(message, ToWorker::Visible { .. } | ToWorker::WriteNow) {
      return;
    }
    let maybe_call = match message {
      ToWorker::Call { id, .. } => Some(*id),
      _ => None,
    };
    if let Some(json) = encode(message) {
      self.held.borrow_mut().push(Held { maybe_call, json });
    }
  }

  fn post_now(&self, message: &ToWorker) {
    if let Some(json) = encode(message) {
      self.post_json(&json);
    }
  }

  fn post_json(&self, json: &str) {
    if let Err(error) = self.worker.borrow().post_message(&JsValue::from_str(json)) {
      tracing::warn!(?error, "could not reach the core's worker");
    }
  }

  fn receive(&self, data: &JsValue) {
    let maybe_message = data
      .as_string()
      .and_then(|json| serde_json::from_str::<ToPage>(&json).ok())
      .or_else(|| boot_failure(data));
    let Some(message) = maybe_message else {
      tracing::warn!("an unreadable message from the core's worker");
      return;
    };
    match message {
      ToPage::Started => {
        self.started(Ok(()));
        self.restarted();
      },
      ToPage::Unsupported { reason } => self.start_failed(StartFailure::Unsupported(reason)),
      ToPage::BootFailed { error } => self.start_failed(StartFailure::Failed(error)),
      ToPage::Answer { id, result } => {
        if let Some(reply) = self.pending.borrow_mut().remove(&id) {
          // The caller may have timed out.
          let _ = reply.send(result);
        }
      },
      ToPage::Changed { is_local } => (self.on_event)(WorkerEvent::Changed { is_local }),
      ToPage::StoreOpening { maybe_opening } => (self.on_event)(WorkerEvent::StoreOpening(maybe_opening)),
      ToPage::Failure { kind, detail } => (self.on_event)(WorkerEvent::Failure(ActionFailure {
        kind: kind.into(),
        detail,
      })),
      ToPage::StoreReady => {
        self.restart.borrow_mut().was_store_ready = true;
        (self.on_event)(WorkerEvent::StoreReady);
      },
      ToPage::WantsIdToken => (self.on_event)(WorkerEvent::WantsIdToken),
      ToPage::WantsToken => (self.on_event)(WorkerEvent::WantsToken),
      // The page runs the calls; its core's worker hears the gateway (#2397).
      ToPage::CallEvent { event } => crate::web_calls::on_gateway_event(&event),
      // Kept for "Report a problem" and crash breadcrumbs, and shown where the page's log is.
      ToPage::Log { line } => {
        web_sys::console::log_1(&wasm_bindgen::JsValue::from_str(&line));
        teamcraft_client_api::debug_log::global().add_line(line);
      },
      // The worker dies with it: what waits for it fails when its error arrives.
      ToPage::Panic { panic } => crate::crash_reports::capture_worker_panic(*panic),
    }
  }

  /// A worker started again after the page came back: what waited goes to it, then the page's
  /// visibility as it is now.
  fn restarted(&self) {
    if self.phase.get() != Phase::Restarting {
      return;
    }
    self.phase.set(Phase::Running);
    let held = std::mem::take(&mut *self.held.borrow_mut());
    for message in &held {
      self.post_json(&message.json);
    }
    self.post_now(&ToWorker::Visible {
      is_visible: is_document_visible(),
    });
    tracing::info!("the page is back; its core's worker started again");
  }

  /// The worker can't run the core: the start fails, or, for a worker started again, the link.
  fn start_failed(&self, failure: StartFailure) {
    match self.phase.get() {
      Phase::Restarting => self.died(&failure.to_string()),
      Phase::Running | Phase::Suspended => self.started(Err(failure)),
    }
  }

  /// The worker's instance failed: what waits for it fails now, and the user hears it once. The
  /// page reloads to start a new one (the store's writes are in its files).
  fn died(&self, error: &str) {
    if self.is_dead.replace(true) {
      return;
    }
    tracing::error!(error, "the core's worker failed");
    self.started(Err(StartFailure::Failed(error.to_owned())));
    self.held.borrow_mut().clear();
    let pending: Vec<_> = self
      .pending
      .borrow_mut()
      .drain()
      .map(|(_, reply)| reply)
      .collect();
    for reply in pending {
      // The caller may have timed out.
      let _ = reply.send(Err(WORKER_DIED.to_owned()));
    }
    (self.on_event)(WorkerEvent::Failure(ActionFailure {
      kind: teamcraft_client_api::failure::FailureKind::Other,
      detail: format!("{WORKER_DIED}: {error}"),
    }));
  }

  fn started(&self, outcome: Result<(), StartFailure>) {
    if let Some(started) = self.maybe_started.borrow_mut().take() {
      // The start may have timed out.
      let _ = started.send(outcome);
    }
  }
}

impl Drop for WorkerLink {
  /// Sign-out or another account: the worker ends at once. Its writes are in the files already (a
  /// sync access handle writes through); a handover closes it first ([`WorkerLink::close`]).
  fn drop(&mut self) {
    self.end_worker();
    // Another account's link may have taken over already: only this link's handler and worker go.
    let handler: &JsValue = self.on_lifecycle.as_ref();
    ON_LIFECYCLE.with(|current| {
      let mut current = current.borrow_mut();
      if current
        .as_ref()
        .is_some_and(|other| js_sys::Object::is(other.as_ref(), handler))
      {
        *current = None;
      }
    });
    let worker = self.worker.borrow();
    CURRENT_WORKER.with(|current| {
      let mut current = current.borrow_mut();
      if current
        .as_ref()
        .is_some_and(|other| js_sys::Object::is(other.as_ref(), worker.as_ref()))
      {
        *current = None;
      }
    });
  }
}

/// In the page: ends its core's worker when the page goes into the back/forward cache or is frozen,
/// and starts a new one when it comes back (#2407, module docs). Called from `mount`, before
/// anything else listens, and capturing: what the page sends its core on the same events (drafts,
/// the actions of Undo toasts) then waits for the next worker instead of going to the one that
/// ends. Chrome fires `pagehide` and `freeze` before it freezes the page's workers; Firefox fires
/// `pagehide`.
pub fn watch_page_lifecycle() {
  let Some(window) = web_sys::window() else {
    return;
  };
  let listener = Closure::<dyn FnMut(web_sys::Event)>::new(|event: web_sys::Event| {
    // async-ok: a thread-local, not a signal.
    let maybe_handler = ON_LIFECYCLE.with(|current| current.borrow().clone());
    if let Some(handler) = maybe_handler
      && let Err(error) = handler.call1(&JsValue::NULL, &event)
    {
      tracing::warn!(?error, "the core's worker did not hear the page lifecycle");
    }
  });
  // `freeze` and `resume` go to the document: the window hears them while they are captured.
  for kind in ["pagehide", "freeze", "pageshow", "resume"] {
    if window
      .add_event_listener_with_callback_and_bool(kind, listener.as_ref().unchecked_ref(), true)
      .is_err()
    {
      tracing::debug!(kind, "could not watch the page lifecycle");
    }
  }
  // Lives as long as the page.
  listener.forget();
}

/// In the page, from the panic hook: the page's code is dead, so nothing would end the worker when
/// the page goes into the back/forward cache (the overlay's reload link navigates); it ends now.
/// Takes nothing that may be borrowed while the page panicked.
pub(crate) fn end_after_panic() {
  let maybe_worker = CURRENT_WORKER
    .try_with(|current| current.try_borrow().ok().and_then(|worker| worker.clone()))
    .ok()
    .flatten();
  if let Some(worker) = maybe_worker {
    worker.terminate();
  }
}

/// Whether a `pagehide` or `pageshow` is about the back/forward cache.
fn is_persisted(event: &web_sys::Event) -> bool {
  event
    .dyn_ref::<web_sys::PageTransitionEvent>()
    .is_some_and(web_sys::PageTransitionEvent::persisted)
}

/// In the page: whether it is in view.
fn is_document_visible() -> bool {
  web_sys::window()
    .and_then(|window| window.document())
    .is_none_or(|document| document.visibility_state() == web_sys::VisibilityState::Visible)
}

fn new_worker() -> Result<Worker, StartFailure> {
  let options = WorkerOptions::new();
  options.set_type(WorkerType::Module);
  Worker::new_with_options(WORKER_SCRIPT, &options)
    .map_err(|error| StartFailure::Unsupported(format!("{error:?}")))
}

fn encode(message: &ToWorker) -> Option<String> {
  serde_json::to_string(message)
    .inspect_err(|error| tracing::error!(%error, "could not write a message for the core's worker"))
    .ok()
}

/// `core-worker.js`'s own report of a module that didn't instantiate: a plain object.
fn boot_failure(data: &JsValue) -> Option<ToPage> {
  let kind = js_sys::Reflect::get(data, &"type".into()).ok()?.as_string()?;
  if kind != "boot_failed" {
    return None;
  }
  let error = js_sys::Reflect::get(data, &"error".into())
    .ok()
    .and_then(|error| error.as_string())
    .unwrap_or_default();
  Some(ToPage::BootFailed { error })
}

/// The worker's entry: `main` calls it instead of mounting the UI when it runs in the core's
/// worker. Listens to the page and takes what arrived before.
pub fn run() {
  // The page keeps the core's log lines for its reports (#2397).
  teamcraft_client_api::debug_log::global().forward_lines(forward_log_line);
  // Logged to the console, and reported by the page: the worker has no reporter (#2397).
  std::panic::set_hook(Box::new(|info| {
    console_error_panic_hook::hook(info);
    post_to_page(&ToPage::Panic {
      panic: Box::new(crate::crash_reports::worker_panic(info)),
    });
  }));
  // The core's split modules and the media cache spawn on Leptos' executor.
  if any_spawner::Executor::init_wasm_bindgen().is_err() {
    tracing::debug!("the task executor was set up already");
  }
  let scope: DedicatedWorkerGlobalScope = js_sys::global().unchecked_into();
  let on_message = Closure::<dyn FnMut(MessageEvent)>::new(|event: MessageEvent| receive(&event.data()));
  scope.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
  // Lives as long as the worker.
  on_message.forget();
  let inbox = js_sys::Reflect::get(&scope, &INBOX_GLOBAL.into()).unwrap_or(JsValue::UNDEFINED);
  if let Some(inbox) = inbox.dyn_ref::<js_sys::Array>() {
    for event in inbox.iter() {
      if let Some(event) = event.dyn_ref::<MessageEvent>() {
        receive(&event.data());
      }
    }
    inbox.set_length(0);
  }
}

/// One message from the page, in the worker.
fn receive(data: &JsValue) {
  let Some(message) = data
    .as_string()
    .and_then(|json| serde_json::from_str::<ToWorker>(&json).ok())
  else {
    // The boot message (an object) was `core-worker.js`'s; anything else is not ours.
    return;
  };
  match message {
    ToWorker::Start {
      user,
      server_url,
      maybe_token,
      maybe_id_token,
      is_bound,
      is_visible,
      was_store_ready,
    } => {
      if let Err(reason) = check_support() {
        post_to_page(&ToPage::Unsupported { reason });
        return;
      }
      IS_VISIBLE.with(|visible| visible.set(is_visible));
      WAS_STORE_READY.with(|ready| ready.set(was_store_ready));
      crate::persisted_media::use_account(user);
      let (updates, received) = mpsc::unbounded();
      TOKENS.with(|current| *current.borrow_mut() = Some(updates));
      wasm_bindgen_futures::spawn_local(async move {
        // A bound token goes with the DPoP key, read before the core makes its first request.
        let maybe_prover = match maybe_token.is_some() && is_bound {
          true => dpop_prover().await,
          false => None,
        };
        let tokens =
          crate::web_core::start_in_worker(user, server_url, maybe_token, maybe_id_token, maybe_prover);
        post_to_page(&ToPage::Started);
        feed_tokens(tokens, received).await;
      });
    },
    ToWorker::Call { id, command, args } => {
      wasm_bindgen_futures::spawn_local(async move {
        let result = crate::web_core::serve_page_of_worker(&command, args).await;
        post_to_page(&ToPage::Answer { id, result });
      });
    },
    ToWorker::Token {
      token,
      maybe_id_token,
      is_bound,
    } => TOKENS.with(|current| {
      if let Some(updates) = current.borrow().as_ref() {
        // The core stopped: nothing to hand the token to.
        let _ = updates.unbounded_send(TokenUpdate {
          token,
          maybe_id_token,
          is_bound,
        });
      }
    }),
    ToWorker::Visible { is_visible } => IS_VISIBLE.with(|visible| visible.set(is_visible)),
    ToWorker::WriteNow => crate::web_core::write_store_now(),
  }
}

/// Hands the core its tokens in order. A bound token goes with the DPoP key, which the worker reads
/// from IndexedDB (the same origin's, e2ee.md §3.1.2) before the token: the token needs it.
async fn feed_tokens(tokens: crate::web_core::WebTokens, mut received: mpsc::UnboundedReceiver<TokenUpdate>) {
  while let Some(update) = received.next().await {
    if !update.is_bound {
      tokens.set_prover(None);
    } else if teamcraft_core::api::AccessTokenSource::dpop_prover(&tokens).is_none() {
      tokens.set_prover(dpop_prover().await);
    }
    crate::web_core::take_worker_token(&tokens, update.token, update.maybe_id_token);
  }
}

async fn dpop_prover() -> Option<std::sync::Arc<teamcraft_core::api::dpop::DpopProver>> {
  teamcraft_core::store::browser_dpop_prover()
    .await
    .inspect_err(|error| tracing::warn!(%error, "could not read the DPoP key in the core's worker"))
    .ok()
    .flatten()
}

/// What the worker needs of the browser: sync access handles on OPFS files.
fn check_support() -> Result<(), String> {
  let global = js_sys::global();
  let handle = js_sys::Reflect::get(&global, &"FileSystemFileHandle".into()).unwrap_or(JsValue::UNDEFINED);
  let prototype = js_sys::Reflect::get(&handle, &"prototype".into()).unwrap_or(JsValue::UNDEFINED);
  let has_sync_handles = !prototype.is_undefined()
    && js_sys::Reflect::has(&prototype, &"createSyncAccessHandle".into()).unwrap_or(false);
  if has_sync_handles {
    Ok(())
  } else {
    Err("no sync access handles on OPFS".to_owned())
  }
}

fn post_to_page(message: &ToPage) {
  let scope: DedicatedWorkerGlobalScope = js_sys::global().unchecked_into();
  match serde_json::to_string(message) {
    Ok(json) => {
      if let Err(error) = scope.post_message(&JsValue::from_str(&json)) {
        tracing::warn!(?error, "could not reach the page of the core's worker");
      }
    },
    Err(error) => tracing::error!(%error, "could not write a message for the page"),
  }
}

/// In the worker: the core's data changed (`is_local`: for the page only, not its follower tabs).
pub(crate) fn notify_page(is_local: bool) {
  post_to_page(&ToPage::Changed { is_local });
}

/// In the worker: how far the catalog build or the move from IndexedDB is, or that it waits.
pub(crate) fn report_store_opening(maybe_opening: Option<StoreOpening>) {
  post_to_page(&ToPage::StoreOpening { maybe_opening });
}

/// In the worker: a background command failed; the page shows it.
pub(crate) fn report_failure(failure: &ActionFailure) {
  post_to_page(&ToPage::Failure {
    kind: FailureTag::of(&failure.kind),
    detail: failure.detail.clone(),
  });
}

/// In the worker: the store is set up; the page notes it.
pub(crate) fn mark_store_ready() {
  WAS_STORE_READY.with(|ready| ready.set(true));
  post_to_page(&ToPage::StoreReady);
}

/// In the worker: whether the store was set up on this device before.
pub(crate) fn was_store_ready() -> bool {
  WAS_STORE_READY.with(Cell::get)
}

/// In the worker: whether the page is in view.
pub(crate) fn is_page_visible() -> bool {
  IS_VISIBLE.with(Cell::get)
}

/// In the worker: a line of the debug log for the page. Logs nothing itself: a failure here would
/// write a line, which comes here again.
fn forward_log_line(line: &str) {
  let message = ToPage::Log {
    line: line.to_owned(),
  };
  if let Ok(json) = serde_json::to_string(&message) {
    let scope: DedicatedWorkerGlobalScope = js_sys::global().unchecked_into();
    // Deliberately ignored: see above; a page that is gone hears nothing anyway.
    let _ = scope.post_message(&wasm_bindgen::JsValue::from_str(&json));
  }
}

/// In the worker: a call event of the gateway for the page's calls (#2397).
pub(crate) fn forward_call_event(event: &teamcraft_proto::GatewayEvent) {
  post_to_page(&ToPage::CallEvent {
    event: Box::new(event.clone()),
  });
}

/// In the worker: the core wants a new ID token.
pub(crate) fn ask_for_id_token() {
  post_to_page(&ToPage::WantsIdToken);
}

/// In the worker: the server refused the access token, the core needs a new one now.
pub(crate) fn ask_for_token() {
  post_to_page(&ToPage::WantsToken);
}
