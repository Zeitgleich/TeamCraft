//! Keeps a call's microphone and speaker streams running (#2690).
//!
//! A stream can stop under a running call: the device goes away, or changes its rate or profile
//! underneath (a Bluetooth headset switches to its hands-free profile when its microphone opens;
//! cpal's CoreAudio host then pauses the stream and reports it invalidated), or its callbacks
//! just stop coming. The audio thread looks at its streams every [`SUPERVISE_INTERVAL`] and opens
//! a stopped one again at the device's current rate, with the resampler built for it. The
//! playback buffer and the capture channel are the call's, not the stream's, so they carry on.
//!
//! Reopening backs off: at once after a stream that ran well, then from [`FIRST_RETRY_DELAY`]
//! doubling to [`MAX_RETRY_DELAY`], so a device that keeps failing costs a try every 30 s at
//! most. It never stops trying while the call runs; after [`FAILURES_BEFORE_REPORT`] failures in
//! a row the call says so ([`AudioStreamEvent::Failed`]) and the UI shows it, until a reopened
//! stream runs again. A chosen device that is gone gives way to the system default (the opener's
//! job, `open_or_default`). A chosen device that is listed but doesn't work (a Bluetooth headset
//! the system still lists while it is off or with another computer, #2706) gives way to the
//! system default after [`FAILURES_BEFORE_STAND_IN`] failures in a row, and the call says so
//! ([`AudioStreamEvent::StandIn`]); a new choice tries the device again.
//!
//! The state machine takes the time from its caller, so tests drive it without sleeping.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use tracing::{info, warn};

use crate::audio_device::{AudioDeviceError, RatePreference, StreamWatch};
use crate::audio_io::AudioDirection;

/// How often the audio thread looks at its streams: a stopped one is back within a second or two,
/// and a look is a few atomic loads.
pub const SUPERVISE_INTERVAL: Duration = Duration::from_millis(500);
/// A running stream whose callbacks haven't come for this long counts as stopped (CoreAudio may
/// stop calling back without an error); longer than a Bluetooth headset's profile switch.
const STALL_TIMEOUT: Duration = Duration::from_secs(3);
/// A stream that ran this long counts as healthy: when it stops, it is reopened at once and the
/// back-off starts over.
const HEALTHY_AFTER: Duration = Duration::from_secs(10);
/// The wait before the second try in a row; doubled per failure.
const FIRST_RETRY_DELAY: Duration = Duration::from_millis(250);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(30);
/// Failures in a row (reopens that failed, or streams that stopped before they were healthy)
/// after which the user is told.
const FAILURES_BEFORE_REPORT: u32 = 3;
/// Failures in a row on a chosen device after which the system default stands in for it (#2706):
/// a device that opens but never delivers stalls twice within about seven seconds, sooner than
/// the user would leave and join again.
const FAILURES_BEFORE_STAND_IN: u32 = 2;

/// What the call hears from the audio thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioStreamEvent {
  /// The device's stream is down and reopening it keeps failing; tries go on.
  Failed(AudioDirection),
  /// A stream reported as failed runs again.
  Restored(AudioDirection),
  /// The chosen device kept failing, so the system default stands in for it from now on (#2706):
  /// which of the chosen devices that is (a voice-processing unit has both).
  StandIn(StandInDevices),
}

/// Which chosen devices a stream opens, so the system default can stand in for them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StandInDevices {
  pub is_microphone: bool,
  pub is_speakers: bool,
}

/// Which devices an opener opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenTarget {
  /// The call's choice (the system default where it follows it).
  Chosen,
  /// The system default, standing in for a chosen device that kept failing.
  SystemDefault,
}

/// One stream of the call, kept running.
pub struct SupervisedStream<S, O> {
  direction: AudioDirection,
  opener: O,
  state: StreamState<S>,
  /// Failures in a row since the stream last ran healthy.
  failures: u32,
  /// [`AudioStreamEvent::Failed`] went out and no `Restored` since.
  is_reported: bool,
  /// The chosen devices the system default may stand in for; none: the stream follows the
  /// default already.
  stand_in_for: StandInDevices,
  /// What the opener opens now.
  target: OpenTarget,
}

enum StreamState<S> {
  Running {
    /// Dropped to stop the stream.
    _stream: S,
    watch: Arc<StreamWatch>,
    /// The watch's callback count at `last_progress`.
    seen_callbacks: u64,
    last_progress: Instant,
    opened_at: Instant,
  },
  Down {
    retry_at: Instant,
  },
}

/// What the supervisor asks a running stream besides its [`StreamWatch`].
pub trait RunningStream {
  /// The stream runs on devices that are no longer the ones it should use (the system's default
  /// changed under a stream that follows it but can't move by itself): it is reopened at once,
  /// without counting as a failure.
  fn has_moved(&self) -> bool {
    false
  }
}

/// Why a running stream is closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StopReason {
  Broken,
  Stalled,
  Moved,
}

/// A stream the audio thread keeps, whatever it plays or records.
pub trait Supervise {
  /// Looks at the stream at `now`: reopens it when it stopped and its retry is due.
  fn poll(&mut self, now: Instant) -> Option<AudioStreamEvent>;
  /// Devices came, went or became the default: a stream that is down tries again at once.
  fn on_devices_changed(&mut self, now: Instant);
}

/// Keeps `streams` running until `stop` says so (or its sender is gone), handing what happens to
/// `on_event`. Runs on the thread that opened the streams (cpal streams aren't `Send` everywhere);
/// `maybe_device_changes` ticks when devices come and go, where the backend tells.
pub fn supervise(
  streams: &mut [Box<dyn Supervise>],
  stop: &Receiver<()>,
  mut maybe_device_changes: Option<tokio::sync::watch::Receiver<u64>>,
  mut on_event: impl FnMut(AudioStreamEvent),
) {
  while let Err(RecvTimeoutError::Timeout) = stop.recv_timeout(SUPERVISE_INTERVAL) {
    let now = Instant::now();
    let have_devices_changed = maybe_device_changes.as_mut().is_some_and(|changes| {
      let has_changed = changes.has_changed().unwrap_or(false);
      changes.mark_unchanged();
      has_changed
    });
    for stream in streams.iter_mut() {
      if have_devices_changed {
        stream.on_devices_changed(now);
      }
      if let Some(event) = stream.poll(now) {
        on_event(event);
      }
    }
  }
}

impl<S, O> SupervisedStream<S, O>
where
  S: RunningStream,
  O: FnMut(RatePreference, OpenTarget) -> Result<(S, Arc<StreamWatch>), AudioDeviceError>,
{
  /// A stream that just opened; `opener` opens it again.
  pub fn running(
    direction: AudioDirection,
    stream: S,
    watch: Arc<StreamWatch>,
    opener: O,
    now: Instant,
  ) -> Self {
    Self {
      direction,
      opener,
      state: Self::running_state(stream, watch, now),
      failures: 0,
      is_reported: false,
      stand_in_for: StandInDevices::default(),
      target: OpenTarget::Chosen,
    }
  }

  /// The stream opened chosen devices: the system default stands in for them once they keep
  /// failing.
  pub fn standing_in_for(mut self, devices: StandInDevices) -> Self {
    self.stand_in_for = devices;
    self
  }

  /// Whether the stream is open now.
  pub fn is_running(&self) -> bool {
    matches!(self.state, StreamState::Running { .. })
  }

  fn running_state(stream: S, watch: Arc<StreamWatch>, now: Instant) -> StreamState<S> {
    StreamState::Running {
      _stream: stream,
      seen_callbacks: watch.callbacks(),
      watch,
      last_progress: now,
      opened_at: now,
    }
  }

  /// Why a running stream counts as stopped, if it does, and whether it ran healthy; notes its
  /// progress.
  fn check_running(&mut self, now: Instant) -> Option<(StopReason, bool)> {
    let StreamState::Running {
      _stream: stream,
      watch,
      seen_callbacks,
      last_progress,
      opened_at,
    } = &mut self.state
    else {
      return None;
    };
    let is_healthy = now.duration_since(*opened_at) >= HEALTHY_AFTER;
    if watch.is_broken() {
      return Some((StopReason::Broken, is_healthy));
    }
    if stream.has_moved() {
      return Some((StopReason::Moved, is_healthy));
    }
    let callbacks = watch.callbacks();
    if callbacks != *seen_callbacks {
      *seen_callbacks = callbacks;
      *last_progress = now;
      return None;
    }
    (now.duration_since(*last_progress) >= STALL_TIMEOUT).then_some((StopReason::Stalled, is_healthy))
  }

  /// Closes a stopped stream and schedules its reopen.
  fn stop(&mut self, reason: StopReason, was_healthy: bool, now: Instant) -> Option<AudioStreamEvent> {
    self.failures = match reason {
      _ if was_healthy => 0,
      // A move is the system's doing, not the stream's.
      StopReason::Moved => self.failures,
      StopReason::Broken | StopReason::Stalled => self.failures + 1,
    };
    warn!(direction = ?self.direction, ?reason, failures = self.failures, "audio stream stopped; reopening");
    // Dropping the old stream releases the device before it is opened again.
    self.state = StreamState::Down {
      retry_at: now
        + match reason {
          StopReason::Moved => Duration::ZERO,
          StopReason::Broken | StopReason::Stalled => retry_delay(self.failures),
        },
    };
    self.report_if_failing()
  }

  fn reopen(&mut self, now: Instant) -> Option<AudioStreamEvent> {
    let maybe_stand_in = self.take_stand_in();
    match (self.opener)(RatePreference::Current, self.target) {
      Ok((stream, watch)) => {
        info!(direction = ?self.direction, failures = self.failures, target = ?self.target, "audio stream reopened");
        self.state = Self::running_state(stream, watch, now);
        maybe_stand_in
      },
      Err(error) => {
        self.failures += 1;
        warn!(
          direction = ?self.direction,
          %error,
          failures = self.failures,
          "reopening the audio stream failed"
        );
        self.state = StreamState::Down {
          retry_at: now + retry_delay(self.failures),
        };
        maybe_stand_in.or_else(|| self.report_if_failing())
      },
    }
  }

  /// Switches the opener to the system default when the chosen devices kept failing; the event
  /// that says so goes out once the default opened.
  fn take_stand_in(&mut self) -> Option<AudioStreamEvent> {
    let has_chosen = self.stand_in_for.is_microphone || self.stand_in_for.is_speakers;
    if !has_chosen || self.target == OpenTarget::SystemDefault || self.failures < FAILURES_BEFORE_STAND_IN {
      return None;
    }
    warn!(direction = ?self.direction, failures = self.failures, "the chosen audio device doesn't work; using the system default");
    self.target = OpenTarget::SystemDefault;
    // The default is a new device: its own failures count from here.
    self.failures = 0;
    self.is_reported = false;
    Some(AudioStreamEvent::StandIn(self.stand_in_for))
  }

  fn report_if_failing(&mut self) -> Option<AudioStreamEvent> {
    if self.is_reported || self.failures < FAILURES_BEFORE_REPORT {
      return None;
    }
    self.is_reported = true;
    warn!(direction = ?self.direction, "the audio device keeps failing");
    Some(AudioStreamEvent::Failed(self.direction))
  }
}

impl<S, O> Supervise for SupervisedStream<S, O>
where
  S: RunningStream,
  O: FnMut(RatePreference, OpenTarget) -> Result<(S, Arc<StreamWatch>), AudioDeviceError>,
{
  fn poll(&mut self, now: Instant) -> Option<AudioStreamEvent> {
    let was_progressing = matches!(
      &self.state,
      StreamState::Running { seen_callbacks, watch, .. } if watch.callbacks() != *seen_callbacks
    );
    if let Some((reason, was_healthy)) = self.check_running(now) {
      let maybe_report = self.stop(reason, was_healthy, now);
      if maybe_report.is_some() {
        return maybe_report;
      }
    }
    match self.state {
      StreamState::Running { .. } if was_progressing && self.is_reported => {
        // Callbacks come again: the device works, though the back-off only resets once it ran
        // healthy.
        self.is_reported = false;
        info!(direction = ?self.direction, "the audio device works again");
        Some(AudioStreamEvent::Restored(self.direction))
      },
      StreamState::Down { retry_at } if now >= retry_at => self.reopen(now),
      _ => None,
    }
  }

  fn on_devices_changed(&mut self, now: Instant) {
    if let StreamState::Down { retry_at } = &mut self.state {
      *retry_at = now;
    }
  }
}

/// The wait before the next try after `failures` failures in a row: none after a healthy run.
fn retry_delay(failures: u32) -> Duration {
  match failures {
    0 => Duration::ZERO,
    _ => FIRST_RETRY_DELAY
      .saturating_mul(1 << (failures - 1).min(16))
      .min(MAX_RETRY_DELAY),
  }
}

#[cfg(test)]
mod tests {
  use std::cell::RefCell;
  use std::rc::Rc;

  use super::*;

  #[test]
  fn a_running_stream_is_left_alone() {
    let rig = Rig::new();
    let mut stream = rig.stream();
    let mut now = rig.start;
    for _ in 0..20 {
      now += SUPERVISE_INTERVAL;
      rig.callback();
      assert_eq!(stream.poll(now), None);
    }
    assert_eq!(rig.opens(), 0);
  }

  #[test]
  fn a_broken_stream_is_reopened_at_the_current_rate() {
    let rig = Rig::new();
    let mut stream = rig.stream();
    let now = rig.start + HEALTHY_AFTER;
    rig.watch().mark_broken();
    assert_eq!(stream.poll(now), None);
    assert!(
      stream.is_running(),
      "a healthy stream is reopened in the same look"
    );
    assert_eq!(rig.opens(), 1);
    assert_eq!(rig.preferences(), [RatePreference::Current]);
    assert!(!rig.watch().is_broken(), "the new stream has its own watch");
  }

  #[test]
  fn a_stream_whose_callbacks_stop_is_reopened() {
    let rig = Rig::new();
    let mut stream = rig.stream();
    rig.callback();
    assert_eq!(stream.poll(rig.start + SUPERVISE_INTERVAL), None);
    assert_eq!(stream.poll(rig.start + STALL_TIMEOUT), None);
    assert_eq!(rig.opens(), 0, "not stalled before the timeout");
    let stalled_at = rig.start + SUPERVISE_INTERVAL + STALL_TIMEOUT;
    assert_eq!(stream.poll(stalled_at), None);
    assert!(
      !stream.is_running(),
      "closed; a young stream retries after a short wait"
    );
    assert_eq!(stream.poll(stalled_at + FIRST_RETRY_DELAY), None);
    assert_eq!(rig.opens(), 1);
    assert!(stream.is_running());
  }

  #[test]
  fn a_failing_device_backs_off_and_is_reported_then_restored() {
    let rig = Rig::new();
    let mut stream = rig.stream();
    rig.fail_opens(true);
    let mut now = rig.start + HEALTHY_AFTER;
    rig.watch().mark_broken();
    let mut events = Vec::new();
    let mut open_times = Vec::new();
    // A minute of looks every interval.
    for _ in 0..120 {
      let opens = rig.opens();
      events.extend(stream.poll(now));
      if rig.opens() > opens {
        open_times.push(now.duration_since(rig.start + HEALTHY_AFTER));
      }
      now += SUPERVISE_INTERVAL;
    }
    assert_eq!(events, [AudioStreamEvent::Failed(AudioDirection::Microphone)]);
    let gaps: Vec<_> = open_times.windows(2).map(|pair| pair[1] - pair[0]).collect();
    assert!(
      gaps.windows(2).all(|pair| pair[1] >= pair[0]),
      "backs off: {gaps:?}"
    );
    assert!(
      gaps
        .iter()
        .all(|gap| *gap <= MAX_RETRY_DELAY + SUPERVISE_INTERVAL)
    );
    assert!(
      open_times.len() < 15,
      "bounded: {} tries in a minute",
      open_times.len()
    );
    // The device comes back: the next try opens it, and its first callbacks restore it.
    rig.fail_opens(false);
    stream.on_devices_changed(now);
    assert_eq!(stream.poll(now), None);
    assert!(stream.is_running());
    rig.callback();
    now += SUPERVISE_INTERVAL;
    assert_eq!(
      stream.poll(now),
      Some(AudioStreamEvent::Restored(AudioDirection::Microphone))
    );
    now += SUPERVISE_INTERVAL;
    rig.callback();
    assert_eq!(stream.poll(now), None);
  }

  mod stand_in {
    use super::*;

    const HEADSET: StandInDevices = StandInDevices {
      is_microphone: true,
      is_speakers: true,
    };

    #[test]
    fn a_chosen_device_that_never_delivers_gives_way_to_the_system_default() {
      // Listed but off (#2706): the stream opens, and no callback ever comes.
      let rig = Rig::new();
      let mut stream = rig.stream().standing_in_for(HEADSET);
      let mut now = rig.start;
      let mut events = Vec::new();
      while rig.targets().last() != Some(&OpenTarget::SystemDefault) {
        now += SUPERVISE_INTERVAL;
        events.extend(stream.poll(now));
        assert!(
          now < rig.start + Duration::from_secs(10),
          "too slow: {:?}",
          rig.targets()
        );
      }
      assert_eq!(events, [AudioStreamEvent::StandIn(HEADSET)]);
      assert_eq!(
        rig.targets(),
        [OpenTarget::Chosen, OpenTarget::SystemDefault],
        "one retry on the chosen device, then the default"
      );
      // The default works: it stays, and nothing more is reported.
      for _ in 0..40 {
        now += SUPERVISE_INTERVAL;
        rig.callback();
        assert_eq!(stream.poll(now), None);
      }
      rig.watch().mark_broken();
      now += SUPERVISE_INTERVAL;
      assert_eq!(stream.poll(now), None);
      assert_eq!(rig.targets().last(), Some(&OpenTarget::SystemDefault));
    }

    #[test]
    fn a_chosen_device_that_fails_to_open_gives_way_too() {
      let rig = Rig::new();
      let mut stream = rig.stream().standing_in_for(HEADSET);
      rig.fail_opens(true);
      rig.watch().mark_broken();
      let mut now = rig.start;
      let mut events = Vec::new();
      for _ in 0..20 {
        now += SUPERVISE_INTERVAL;
        events.extend(stream.poll(now));
      }
      assert_eq!(events.first(), Some(&AudioStreamEvent::StandIn(HEADSET)));
      assert!(rig.targets().contains(&OpenTarget::SystemDefault));
    }

    #[test]
    fn a_stream_on_the_default_or_a_healthy_device_stays() {
      // Nothing chosen: no stand-in, only the usual report.
      let rig = Rig::new();
      let mut stream = rig.stream();
      let mut now = rig.start;
      for _ in 0..40 {
        now += SUPERVISE_INTERVAL;
        stream.poll(now);
      }
      assert!(rig.targets().iter().all(|target| *target == OpenTarget::Chosen));
      // A chosen device that ran healthy and broke once is reopened as it is.
      let rig = Rig::new();
      let mut stream = rig.stream().standing_in_for(HEADSET);
      let mut now = rig.start;
      while now < rig.start + HEALTHY_AFTER {
        now += SUPERVISE_INTERVAL;
        rig.callback();
        stream.poll(now);
      }
      rig.watch().mark_broken();
      now += SUPERVISE_INTERVAL;
      assert_eq!(stream.poll(now), None);
      assert_eq!(rig.targets(), [OpenTarget::Chosen]);
    }
  }

  #[test]
  fn a_stream_that_keeps_breaking_backs_off() {
    let rig = Rig::new();
    let mut stream = rig.stream();
    let mut now = rig.start + HEALTHY_AFTER;
    let mut events = Vec::new();
    // Every new stream breaks right away (a device switching rates back and forth).
    for _ in 0..40 {
      rig.watch().mark_broken();
      events.extend(stream.poll(now));
      now += SUPERVISE_INTERVAL;
    }
    assert!(rig.opens() < 15, "{} reopens in 20 s", rig.opens());
    assert_eq!(events, [AudioStreamEvent::Failed(AudioDirection::Microphone)]);
  }

  #[test]
  fn a_stream_on_a_former_default_is_reopened_at_once() {
    let rig = Rig::new();
    let mut stream = rig.stream();
    rig.callback();
    assert_eq!(stream.poll(rig.start + SUPERVISE_INTERVAL), None);
    rig.set_moved(true);
    assert_eq!(stream.poll(rig.start + SUPERVISE_INTERVAL * 2), None);
    assert_eq!(rig.opens(), 1, "a young stream that moved doesn't wait");
    assert!(stream.is_running());
    assert_eq!(stream.failures, 0, "a move is no failure");
  }

  #[test]
  fn retry_delays_double_up_to_the_cap() {
    assert_eq!(retry_delay(0), Duration::ZERO);
    assert_eq!(retry_delay(1), FIRST_RETRY_DELAY);
    assert_eq!(retry_delay(2), FIRST_RETRY_DELAY * 2);
    assert_eq!(retry_delay(40), MAX_RETRY_DELAY);
  }

  /// The fake's stream: it has moved when the device says so (reset by a reopen).
  struct FakeStream(Rc<RefCell<FakeDevice>>);

  impl RunningStream for FakeStream {
    fn has_moved(&self) -> bool {
      self.0.borrow().has_moved
    }
  }

  /// A fake device: counts opens, fails them on demand, hands out a fresh watch per stream.
  struct Rig {
    start: Instant,
    state: Rc<RefCell<FakeDevice>>,
  }

  #[derive(Default)]
  struct FakeDevice {
    watch: Arc<StreamWatch>,
    preferences: Vec<RatePreference>,
    targets: Vec<OpenTarget>,
    does_fail: bool,
    has_moved: bool,
  }

  type FakeOpener =
    Box<dyn FnMut(RatePreference, OpenTarget) -> Result<(FakeStream, Arc<StreamWatch>), AudioDeviceError>>;

  impl Rig {
    fn new() -> Self {
      Self {
        start: Instant::now(),
        state: Rc::default(),
      }
    }

    fn stream(&self) -> SupervisedStream<FakeStream, FakeOpener> {
      let state = Rc::clone(&self.state);
      let opener: FakeOpener = Box::new(move |preference, target| {
        let mut device = state.borrow_mut();
        device.preferences.push(preference);
        device.targets.push(target);
        if device.does_fail {
          return Err(AudioDeviceError::NoDevice("input"));
        }
        device.watch = Arc::new(StreamWatch::default());
        device.has_moved = false;
        Ok((FakeStream(Rc::clone(&state)), Arc::clone(&device.watch)))
      });
      let stream = FakeStream(Rc::clone(&self.state));
      SupervisedStream::running(
        AudioDirection::Microphone,
        stream,
        self.watch(),
        opener,
        self.start,
      )
    }

    fn set_moved(&self, has_moved: bool) {
      self.state.borrow_mut().has_moved = has_moved;
    }

    fn watch(&self) -> Arc<StreamWatch> {
      Arc::clone(&self.state.borrow().watch)
    }

    fn callback(&self) {
      self.watch().on_callback();
    }

    fn fail_opens(&self, does_fail: bool) {
      self.state.borrow_mut().does_fail = does_fail;
    }

    fn opens(&self) -> usize {
      self.state.borrow().preferences.len()
    }

    fn preferences(&self) -> Vec<RatePreference> {
      self.state.borrow().preferences.clone()
    }

    fn targets(&self) -> Vec<OpenTarget> {
      self.state.borrow().targets.clone()
    }
  }
}
