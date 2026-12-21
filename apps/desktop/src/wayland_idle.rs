//! Idle time on Wayland compositors without GNOME's idle monitor (KDE Plasma's KWin, sway and other
//! wlroots compositors; #2796), through the `ext-idle-notify-v1` protocol. KWin refuses the
//! freedesktop screen saver's `GetSessionIdleTime` on Wayland, and a Wayland client sees no input
//! of other windows, so this is the only way to learn that the user works elsewhere.
//!
//! The protocol tells no idle time; it sends `idled` once the seat had no input for a timeout and
//! `resumed` at the next input. With a short timeout ([`IDLE_STEP`]) the idle time follows from
//! those: below the step it counts as zero, after `idled` at T the last input was at T − step.
//! Version 2's input notification is preferred: it ignores idle inhibitors (a playing video), which
//! say nothing about whether the user is at the computer.
//!
//! A thread of its own holds the connection and blocks on it, never the UI thread or the async
//! runtime. It starts on the first probe that needs it (GNOME never does) and connects again, with
//! backoff, when the compositor goes away.

use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use wayland_client::globals::{BindError, GlobalError, GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::{ConnectError, Connection, DispatchError, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notification_v1::{
  self, ExtIdleNotificationV1,
};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::ExtIdleNotifierV1;

/// The compositor reports "idle" after this long without input. Below it the idle time counts as
/// zero, so the reading errs by at most this much; a pause in typing longer than it costs two small
/// events.
const IDLE_STEP: Duration = Duration::from_secs(10);
/// The notifier version that adds input-only notifications.
const INPUT_IDLE_VERSION: u32 = 2;
/// Waits before connecting again after the compositor went away, doubling up to the cap.
const RECONNECT_FIRST: Duration = Duration::from_secs(1);
const RECONNECT_MAX: Duration = Duration::from_secs(60);

/// The idle time from the compositor, once it is asked for.
#[derive(Default)]
pub struct WaylandIdle {
  tracker: Arc<Mutex<IdleTracker>>,
  started: OnceLock<()>,
}

/// What the compositor's last event says, as times on a monotonic clock the caller passes in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IdleTracker {
  step: Duration,
  state: IdleState,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum IdleState {
  /// Not connected, or the compositor doesn't offer the protocol.
  #[default]
  Unknown,
  /// Input within the step.
  Active,
  /// No input since then.
  Idle { last_input_at: Instant },
}

#[derive(Debug, thiserror::Error)]
enum WatchError {
  #[error("the compositor offers no {0}")]
  Unsupported(&'static str),
  #[error("no connection to the compositor: {0}")]
  Connect(#[from] ConnectError),
  #[error("reading the compositor's globals failed: {0}")]
  Globals(#[from] GlobalError),
  #[error("the connection to the compositor broke: {0}")]
  Dispatch(#[from] DispatchError),
}

/// The event handler of the watching thread.
struct Watcher {
  tracker: Arc<Mutex<IdleTracker>>,
}

impl WaylandIdle {
  /// The idle time at `now`; `None` while the compositor hasn't answered, or isn't a Wayland
  /// compositor with `ext-idle-notify-v1`. The first call starts watching.
  pub fn idle(&self, now: Instant) -> Option<Duration> {
    self.started.get_or_init(|| self.start());
    lock(&self.tracker).idle_at(now)
  }

  fn start(&self) {
    if std::env::var_os("WAYLAND_DISPLAY").is_none() && std::env::var_os("WAYLAND_SOCKET").is_none() {
      return;
    }
    let tracker = self.tracker.clone();
    let spawned = std::thread::Builder::new()
      .name("wayland-idle".into())
      .spawn(move || watch_until_unsupported(&tracker));
    if let Err(error) = spawned {
      tracing::warn!(%error, "no thread for the Wayland idle time");
    }
  }
}

impl IdleTracker {
  pub fn new(step: Duration) -> Self {
    Self {
      step,
      state: IdleState::Unknown,
    }
  }

  /// The notification exists: the compositor counts from now and reports the next idle.
  pub fn on_connected(&mut self) {
    self.state = IdleState::Active;
  }

  /// `idled`: no input for the step, so the last one was a step before `at`.
  pub fn on_idled(&mut self, at: Instant) {
    let last_input_at = at.checked_sub(self.step).unwrap_or(at);
    self.state = IdleState::Idle { last_input_at };
  }

  /// `resumed`: input just now.
  pub fn on_resumed(&mut self) {
    self.state = IdleState::Active;
  }

  /// The connection is gone: nothing is known until it is back.
  pub fn on_disconnected(&mut self) {
    self.state = IdleState::Unknown;
  }

  pub fn idle_at(&self, now: Instant) -> Option<Duration> {
    match self.state {
      IdleState::Unknown => None,
      IdleState::Active => Some(Duration::ZERO),
      IdleState::Idle { last_input_at } => Some(now.saturating_duration_since(last_input_at)),
    }
  }
}

impl Default for IdleTracker {
  fn default() -> Self {
    Self::new(IDLE_STEP)
  }
}

/// Watches until the compositor turns out not to offer the protocol; connects again with backoff
/// whenever the connection breaks (compositor restart, a session that came back).
fn watch_until_unsupported(tracker: &Arc<Mutex<IdleTracker>>) {
  let mut backoff = RECONNECT_FIRST;
  loop {
    let mut was_connected = false;
    let error = match watch(tracker, &mut was_connected) {
      Ok(never) => match never {},
      Err(error) => error,
    };
    lock(tracker).on_disconnected();
    if let WatchError::Unsupported(what) = error {
      tracing::debug!(missing = what, "no Wayland idle time");
      return;
    }
    if was_connected {
      backoff = RECONNECT_FIRST;
    }
    tracing::debug!(%error, retry_in = ?backoff, "Wayland idle time lost");
    std::thread::sleep(backoff);
    backoff = (backoff * 2).min(RECONNECT_MAX);
  }
}

/// Connects, asks for idle notifications and handles them until the connection breaks.
fn watch(
  tracker: &Arc<Mutex<IdleTracker>>,
  was_connected: &mut bool,
) -> Result<std::convert::Infallible, WatchError> {
  let connection = Connection::connect_to_env()?;
  let (globals, mut queue) = registry_queue_init::<Watcher>(&connection)?;
  let handle = queue.handle();
  let notifier: ExtIdleNotifierV1 = globals
    .bind(&handle, 1..=INPUT_IDLE_VERSION, ())
    .map_err(|error| unsupported(error, "ext_idle_notifier_v1"))?;
  let seat: WlSeat = globals
    .bind(&handle, 1..=1, ())
    .map_err(|error| unsupported(error, "wl_seat"))?;
  let timeout_ms = u32::try_from(IDLE_STEP.as_millis()).unwrap_or(u32::MAX);
  let is_input_only = notifier.version() >= INPUT_IDLE_VERSION;
  // Its events reach the `Watcher` until the connection closes.
  let _notification = if is_input_only {
    notifier.get_input_idle_notification(timeout_ms, &seat, &handle, ())
  } else {
    notifier.get_idle_notification(timeout_ms, &seat, &handle, ())
  };
  lock(tracker).on_connected();
  *was_connected = true;
  tracing::debug!(is_input_only, "Wayland idle time from ext-idle-notify-v1");
  let mut watcher = Watcher {
    tracker: tracker.clone(),
  };
  loop {
    queue.blocking_dispatch(&mut watcher)?;
  }
}

fn unsupported(error: BindError, what: &'static str) -> WatchError {
  match error {
    BindError::NotPresent | BindError::UnsupportedVersion => WatchError::Unsupported(what),
  }
}

/// The tracker holds plain values, so a panic elsewhere while it was locked leaves nothing torn.
fn lock(tracker: &Mutex<IdleTracker>) -> std::sync::MutexGuard<'_, IdleTracker> {
  tracker.lock().unwrap_or_else(PoisonError::into_inner)
}

impl wayland_client::Dispatch<ExtIdleNotificationV1, ()> for Watcher {
  fn event(
    watcher: &mut Self,
    _notification: &ExtIdleNotificationV1,
    event: ext_idle_notification_v1::Event,
    _data: &(),
    _connection: &Connection,
    _handle: &QueueHandle<Self>,
  ) {
    let mut tracker = lock(&watcher.tracker);
    match event {
      ext_idle_notification_v1::Event::Idled => tracker.on_idled(Instant::now()),
      ext_idle_notification_v1::Event::Resumed => tracker.on_resumed(),
      // A newer protocol's event: says nothing about input.
      _ => {},
    }
  }
}

/// Globals that come and go after the start don't matter: the seat and notifier are bound.
impl wayland_client::Dispatch<WlRegistry, GlobalListContents> for Watcher {
  fn event(
    _watcher: &mut Self,
    _registry: &WlRegistry,
    _event: <WlRegistry as Proxy>::Event,
    _data: &GlobalListContents,
    _connection: &Connection,
    _handle: &QueueHandle<Self>,
  ) {
  }
}

delegate_noop!(Watcher: ignore WlSeat);
delegate_noop!(Watcher: ignore ExtIdleNotifierV1);

#[cfg(test)]
mod tests {
  use super::*;

  const STEP: Duration = Duration::from_secs(10);

  #[test]
  fn nothing_is_known_before_the_compositor_answers() {
    let tracker = IdleTracker::new(STEP);
    assert_eq!(tracker.idle_at(Instant::now()), None);
  }

  #[test]
  fn input_within_the_step_counts_as_none() {
    let start = Instant::now();
    let mut tracker = IdleTracker::new(STEP);
    tracker.on_connected();
    assert_eq!(
      tracker.idle_at(start + Duration::from_secs(5)),
      Some(Duration::ZERO)
    );
  }

  #[test]
  fn idled_dates_the_last_input_one_step_back() {
    let start = Instant::now();
    let mut tracker = IdleTracker::new(STEP);
    tracker.on_connected();
    let idled_at = start + Duration::from_secs(30);
    tracker.on_idled(idled_at);
    assert_eq!(tracker.idle_at(idled_at), Some(STEP));
    assert_eq!(
      tracker.idle_at(idled_at + Duration::from_secs(290)),
      Some(Duration::from_secs(300))
    );
  }

  #[test]
  fn resumed_is_input_now() {
    let start = Instant::now();
    let mut tracker = IdleTracker::new(STEP);
    tracker.on_connected();
    tracker.on_idled(start + Duration::from_secs(20));
    tracker.on_resumed();
    assert_eq!(
      tracker.idle_at(start + Duration::from_secs(600)),
      Some(Duration::ZERO)
    );
  }

  #[test]
  fn a_lost_connection_forgets_the_state() {
    let start = Instant::now();
    let mut tracker = IdleTracker::new(STEP);
    tracker.on_connected();
    tracker.on_idled(start + Duration::from_secs(20));
    tracker.on_disconnected();
    assert_eq!(tracker.idle_at(start + Duration::from_secs(30)), None);
  }

  /// By hand in a Wayland session, printing the idle time each second for `TC_LIVE_SECS` (30):
  /// `cargo test -p teamcraft-desktop --bin teamcraft-desktop live_compositor -- --ignored --nocapture`
  #[test]
  #[ignore = "needs a Wayland session whose compositor offers ext-idle-notify-v1"]
  fn live_compositor_reports_the_idle_time() {
    let idle = WaylandIdle::default();
    let seconds: u32 = std::env::var("TC_LIVE_SECS")
      .ok()
      .and_then(|value| value.parse().ok())
      .unwrap_or(30);
    for second in 0..seconds {
      println!("{second:>4} s: idle {:?}", idle.idle(Instant::now()));
      std::thread::sleep(Duration::from_secs(1));
    }
    assert!(idle.idle(Instant::now()).is_some());
  }

  #[test]
  fn a_clock_before_the_last_input_reads_as_no_idle() {
    let start = Instant::now();
    let mut tracker = IdleTracker::new(STEP);
    tracker.on_idled(start + Duration::from_secs(60));
    assert_eq!(tracker.idle_at(start), Some(Duration::ZERO));
  }
}
