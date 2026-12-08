//! What the echo canceller takes as the speakers' sound (#2697).
//!
//! By default that is the call's own playback: [`PlaybackMixer`](crate::audio_pipeline::PlaybackMixer)
//! hands every mixed frame to [`AudioProcessor::analyze_render`]. Sound that other applications
//! play on the same speakers (music, a video, system sounds) is then unknown to the canceller, and
//! the microphone sends it to the others as echo.
//!
//! On Linux with PipeWire the call can capture the monitor of the sink it plays on: everything the
//! speakers play, the call included. While that monitor delivers, [`MonitorFeed`] hands it to the
//! canceller in 10 ms frames and the mixer stops feeding its own frames (the call's sound would be
//! in the reference twice otherwise). When the monitor stops delivering, the mixer takes over
//! again after [`MONITOR_STALE_FRAMES`] of its frames, so a monitor that fails or stalls never
//! leaves the canceller without a reference for long.
//!
//! Privacy: the monitor's samples are only a local reference for the echo canceller. They are
//! never encoded, sent, recorded or stored, and nothing of their content is logged; the canceller
//! uses them to subtract what the speakers play from the microphone, nothing else.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tracing::{info, warn};

use crate::audio_device::{AudioDeviceError, StreamWatch};
use crate::audio_io::{AudioDeviceChoice, AudioDeviceId, AudioDeviceInfo};
use crate::audio_processing::{AudioProcessor, PROCESSING_FRAME_SAMPLES};
use crate::audio_supervisor::{AudioStreamEvent, Supervise};

/// Mixer frames (20 ms each) without a monitor frame after which the mixer feeds the canceller
/// again: longer than the largest PipeWire quantum (8192 samples at 48 kHz, 170 ms), so a monitor
/// that delivers in big chunks still counts as running.
pub const MONITOR_STALE_FRAMES: u32 = 25;
/// A monitor whose callbacks haven't come for this long counts as stopped (the speakers' own
/// stream keeps the sink running, so its monitor delivers silence, not nothing).
const MONITOR_STALL_TIMEOUT: Duration = Duration::from_secs(3);
/// The wait before opening a failed monitor again; a device change tries at once. The mixer feeds
/// the canceller meanwhile, so there is no hurry.
const MONITOR_RETRY_DELAY: Duration = Duration::from_secs(30);

/// Shared between the monitor's callback and the mixer: how many 10 ms frames the monitor has
/// given the canceller.
#[derive(Debug, Default)]
pub struct EchoReference {
  monitor_frames: AtomicU64,
}

/// What a monitor stream needs to feed the canceller: handed to the audio thread.
#[derive(Debug, Clone)]
pub struct MonitorReference {
  pub processor: Arc<AudioProcessor>,
  pub reference: Arc<EchoReference>,
}

/// The monitor's side: collects its samples (mono, 48 kHz, any chunk size) into 10 ms frames for
/// the canceller. Lives in the monitor stream's callback.
pub struct MonitorFeed {
  processor: Arc<AudioProcessor>,
  reference: Arc<EchoReference>,
  pending: Vec<f32>,
}

/// The mixer's side: decides frame by frame whether the mixer feeds the canceller.
#[derive(Debug)]
pub struct MixerReferenceGate {
  reference: Arc<EchoReference>,
  /// The monitor's frame count at the mixer's last look.
  seen_monitor_frames: u64,
  /// Mixer frames since the monitor last delivered.
  frames_without_monitor: u32,
  source: ReferenceSource,
}

/// Where the canceller's reference comes from right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReferenceSource {
  /// The call's own playback, from the mixer.
  CallPlayback,
  /// The monitor of the sink the call plays on: all of the speakers' sound.
  SpeakerMonitor,
}

impl EchoReference {
  pub fn new() -> Arc<Self> {
    Arc::new(Self::default())
  }

  /// A feed for a newly opened monitor stream; each reopen gets a fresh one.
  pub fn monitor_feed(self: &Arc<Self>, processor: Arc<AudioProcessor>) -> MonitorFeed {
    MonitorFeed {
      processor,
      reference: Arc::clone(self),
      pending: Vec::with_capacity(2 * PROCESSING_FRAME_SAMPLES),
    }
  }

  /// The gate for the call's mixer.
  pub fn mixer_gate(self: &Arc<Self>) -> MixerReferenceGate {
    MixerReferenceGate {
      reference: Arc::clone(self),
      seen_monitor_frames: self.monitor_frames(),
      frames_without_monitor: MONITOR_STALE_FRAMES,
      source: ReferenceSource::CallPlayback,
    }
  }

  fn monitor_frames(&self) -> u64 {
    self.monitor_frames.load(Ordering::Relaxed)
  }
}

impl MonitorReference {
  /// A feed for a newly opened monitor stream.
  pub fn feed(&self) -> MonitorFeed {
    self.reference.monitor_feed(Arc::clone(&self.processor))
  }
}

impl MonitorFeed {
  /// Hands the monitor's samples to the canceller, 10 ms at a time; a rest waits for the next
  /// samples.
  pub fn push(&mut self, samples: &[f32]) {
    self.pending.extend_from_slice(samples);
    let whole = self.pending.len() / PROCESSING_FRAME_SAMPLES * PROCESSING_FRAME_SAMPLES;
    for frame in self.pending[..whole].chunks_exact(PROCESSING_FRAME_SAMPLES) {
      // Every frame here has the processor's size, the only thing `analyze_render` rejects.
      let _ = self.processor.analyze_render(frame);
      self.reference.monitor_frames.fetch_add(1, Ordering::Relaxed);
    }
    self.pending.drain(..whole);
  }
}

impl MixerReferenceGate {
  /// Called once per mixed 20 ms frame: whether the mixer hands this frame to the canceller.
  pub fn mixer_feeds(&mut self) -> bool {
    let monitor_frames = self.reference.monitor_frames();
    if monitor_frames == self.seen_monitor_frames {
      self.frames_without_monitor = self.frames_without_monitor.saturating_add(1);
    } else {
      self.seen_monitor_frames = monitor_frames;
      self.frames_without_monitor = 0;
    }
    let source = if self.frames_without_monitor < MONITOR_STALE_FRAMES {
      ReferenceSource::SpeakerMonitor
    } else {
      ReferenceSource::CallPlayback
    };
    if source != self.source {
      info!(?source, "echo canceller reference");
      self.source = source;
    }
    source == ReferenceSource::CallPlayback
  }

  pub fn source(&self) -> ReferenceSource {
    self.source
  }
}

/// The speakers' monitor as one of the call's supervised streams: opened at the start, reopened
/// when it breaks or stalls, and moved when the speakers follow the system default to another sink.
/// Unlike the microphone and the speakers it never tells the user anything: without it the mixer
/// feeds the canceller, as it always did.
pub struct SpeakerMonitor<S, T, O> {
  /// The sink the speakers play on now.
  target: T,
  /// Opens a sink's monitor.
  open: O,
  state: MonitorState<S>,
  /// The monitor is unavailable and the log says so; reset once it runs.
  is_unavailable_logged: bool,
}

enum MonitorState<S> {
  Running {
    /// Dropped to stop the stream.
    _stream: S,
    sink: AudioDeviceId,
    watch: Arc<StreamWatch>,
    seen_callbacks: u64,
    last_progress: Instant,
  },
  /// Tried again at `maybe_retry_at`, and whenever devices change.
  Down { maybe_retry_at: Option<Instant> },
}

impl<S, T, O> SpeakerMonitor<S, T, O>
where
  T: FnMut() -> Option<AudioDeviceId>,
  O: FnMut(&AudioDeviceId) -> Result<(S, Arc<StreamWatch>), AudioDeviceError>,
{
  /// Opens the monitor of the sink `target` names, if it can.
  pub fn start(target: T, open: O, now: Instant) -> Self {
    let mut monitor = Self {
      target,
      open,
      state: MonitorState::Down { maybe_retry_at: None },
      is_unavailable_logged: false,
    };
    monitor.open_now(now);
    monitor
  }

  /// Whether the monitor's stream is open now.
  pub fn is_running(&self) -> bool {
    matches!(self.state, MonitorState::Running { .. })
  }

  fn open_now(&mut self, now: Instant) {
    // The old stream goes first, so a sink is never captured twice.
    self.state = MonitorState::Down { maybe_retry_at: None };
    let Some(sink) = (self.target)() else {
      self.log_unavailable("the speakers play on no sink with a monitor");
      return;
    };
    match (self.open)(&sink) {
      Ok((stream, watch)) => {
        info!("echo canceller reference: the speakers' monitor is open");
        self.is_unavailable_logged = false;
        self.state = MonitorState::Running {
          _stream: stream,
          sink,
          seen_callbacks: watch.callbacks(),
          watch,
          last_progress: now,
        };
      },
      Err(error) => {
        self.log_unavailable(&error.to_string());
        self.state = MonitorState::Down {
          maybe_retry_at: Some(now + MONITOR_RETRY_DELAY),
        };
      },
    }
  }

  /// Once until the monitor runs again: a failing monitor retries quietly.
  fn log_unavailable(&mut self, reason: &str) {
    if !self.is_unavailable_logged {
      self.is_unavailable_logged = true;
      info!(
        reason,
        "echo canceller reference: the call's own playback (no speakers' monitor)"
      );
    }
  }

  /// Whether a running monitor broke or its callbacks stopped; notes its progress.
  fn has_stopped(&mut self, now: Instant) -> bool {
    let MonitorState::Running {
      watch,
      seen_callbacks,
      last_progress,
      ..
    } = &mut self.state
    else {
      return false;
    };
    if watch.is_broken() {
      return true;
    }
    let callbacks = watch.callbacks();
    if callbacks != *seen_callbacks {
      *seen_callbacks = callbacks;
      *last_progress = now;
      return false;
    }
    now.duration_since(*last_progress) >= MONITOR_STALL_TIMEOUT
  }
}

impl<S, T, O> Supervise for SpeakerMonitor<S, T, O>
where
  T: FnMut() -> Option<AudioDeviceId>,
  O: FnMut(&AudioDeviceId) -> Result<(S, Arc<StreamWatch>), AudioDeviceError>,
{
  fn poll(&mut self, now: Instant) -> Option<AudioStreamEvent> {
    if self.has_stopped(now) {
      warn!("the speakers' monitor stopped; the mix feeds the echo canceller until it is back");
      self.state = MonitorState::Down {
        maybe_retry_at: Some(now + MONITOR_RETRY_DELAY),
      };
    }
    if let MonitorState::Down {
      maybe_retry_at: Some(retry_at),
    } = self.state
      && now >= retry_at
    {
      self.open_now(now);
    }
    None
  }

  fn on_devices_changed(&mut self, now: Instant) {
    let is_current = match &self.state {
      MonitorState::Running { sink, .. } => (self.target)().as_ref() == Some(sink),
      MonitorState::Down { .. } => false,
    };
    if !is_current {
      self.open_now(now);
    }
  }
}

/// Whether this platform's sound system can capture the speakers' monitor for the canceller: Linux
/// with PipeWire, where an output device's id opened as an input captures its monitor. macOS
/// cancels echo in the system's voice processing (#2693); Windows' loopback comes later.
pub fn has_speaker_monitor() -> bool {
  #[cfg(target_os = "linux")]
  return crate::audio_device::audio_backend() == crate::audio_device::AudioBackend::PipeWire;
  #[cfg(not(target_os = "linux"))]
  false
}

/// The sink whose monitor carries what the call's speakers play: the chosen one, or the current
/// default among `outputs` for [`AudioDeviceChoice::Default`] and for a chosen one that is gone
/// (the speakers then play on the default too, `open_or_default`). `None` without such a sink.
pub fn monitor_target(choice: &AudioDeviceChoice, outputs: &[AudioDeviceInfo]) -> Option<AudioDeviceId> {
  let maybe_chosen = match choice {
    AudioDeviceChoice::Device(id) => outputs.iter().find(|device| &device.id == id),
    AudioDeviceChoice::Default => None,
  };
  maybe_chosen
    .or_else(|| outputs.iter().find(|device| device.is_default))
    .map(|device| device.id.clone())
}

#[cfg(test)]
mod tests {
  use std::cell::RefCell;
  use std::rc::Rc;

  use super::*;
  use crate::audio_processing::AudioProcessingConfig;

  mod switching {
    use super::*;

    #[test]
    fn the_mixer_feeds_until_the_monitor_delivers() {
      let reference = EchoReference::new();
      let mut gate = reference.mixer_gate();
      assert!(gate.mixer_feeds());
      assert_eq!(gate.source(), ReferenceSource::CallPlayback);
    }

    #[test]
    fn the_monitor_takes_over_with_its_first_frame() {
      let reference = EchoReference::new();
      let mut gate = reference.mixer_gate();
      let mut feed = reference.monitor_feed(processor());
      feed.push(&[0.0; PROCESSING_FRAME_SAMPLES]);
      assert!(!gate.mixer_feeds());
      assert_eq!(gate.source(), ReferenceSource::SpeakerMonitor);
    }

    #[test]
    fn a_monitor_in_big_chunks_keeps_the_reference() {
      let reference = EchoReference::new();
      let mut gate = reference.mixer_gate();
      let mut feed = reference.monitor_feed(processor());
      // 8192-sample quanta (170 ms) arrive about every 8.5 mixer frames.
      for frame in 0..200u32 {
        if frame % 8 == 0 {
          feed.push(&[0.0; 8192]);
        }
        if frame > 0 {
          assert!(!gate.mixer_feeds(), "frame {frame}");
        }
      }
    }

    #[test]
    fn a_stalled_monitor_gives_the_reference_back_to_the_mixer() {
      let reference = EchoReference::new();
      let mut gate = reference.mixer_gate();
      let mut feed = reference.monitor_feed(processor());
      feed.push(&[0.0; PROCESSING_FRAME_SAMPLES]);
      assert!(!gate.mixer_feeds());
      for _ in 1..MONITOR_STALE_FRAMES {
        assert!(!gate.mixer_feeds());
      }
      assert!(gate.mixer_feeds());
      assert_eq!(gate.source(), ReferenceSource::CallPlayback);
    }

    #[test]
    fn a_reopened_monitor_takes_over_again() {
      let reference = EchoReference::new();
      let mut gate = reference.mixer_gate();
      reference
        .monitor_feed(processor())
        .push(&[0.0; PROCESSING_FRAME_SAMPLES]);
      for _ in 0..=MONITOR_STALE_FRAMES {
        gate.mixer_feeds();
      }
      assert_eq!(gate.source(), ReferenceSource::CallPlayback);
      reference
        .monitor_feed(processor())
        .push(&[0.0; PROCESSING_FRAME_SAMPLES]);
      assert!(!gate.mixer_feeds());
    }
  }

  mod chunking {
    use super::*;

    #[test]
    fn samples_reach_the_canceller_in_whole_10_ms_frames() {
      let reference = EchoReference::new();
      let mut feed = reference.monitor_feed(processor());
      feed.push(&[0.0; 1000]);
      assert_eq!(reference.monitor_frames(), 2);
      feed.push(&[0.0; 439]);
      assert_eq!(reference.monitor_frames(), 2, "40 + 439 is not a frame yet");
      feed.push(&[0.0; 1]);
      assert_eq!(reference.monitor_frames(), 3);
      assert!(feed.pending.is_empty());
    }

    #[test]
    fn an_empty_push_changes_nothing() {
      let reference = EchoReference::new();
      let mut feed = reference.monitor_feed(processor());
      feed.push(&[]);
      assert_eq!(reference.monitor_frames(), 0);
    }
  }

  mod target {
    use super::*;

    #[test]
    fn default_speakers_follow_the_default_sink() {
      let outputs = [info("a", false), info("b", true)];
      assert_eq!(
        monitor_target(&AudioDeviceChoice::Default, &outputs),
        Some(AudioDeviceId::new("b"))
      );
    }

    #[test]
    fn chosen_speakers_are_their_own_sink() {
      let outputs = [info("a", false), info("b", true)];
      let choice = AudioDeviceChoice::Device(AudioDeviceId::new("a"));
      assert_eq!(monitor_target(&choice, &outputs), Some(AudioDeviceId::new("a")));
    }

    #[test]
    fn gone_speakers_follow_the_default_sink() {
      let choice = AudioDeviceChoice::Device(AudioDeviceId::new("gone"));
      assert_eq!(
        monitor_target(&choice, &[info("a", true)]),
        Some(AudioDeviceId::new("a"))
      );
    }

    #[test]
    fn no_sink_no_monitor() {
      assert_eq!(
        monitor_target(&AudioDeviceChoice::Default, &[info("a", false)]),
        None
      );
      assert_eq!(monitor_target(&AudioDeviceChoice::Default, &[]), None);
    }
  }

  mod monitor_stream {
    use super::*;

    #[test]
    fn opens_the_monitor_of_the_speakers_sink() {
      let rig = Rig::new(Some("sink-a"));
      let monitor = rig.monitor();
      assert!(monitor.is_running());
      assert_eq!(rig.opened(), ["sink-a"]);
    }

    #[test]
    fn without_a_sink_nothing_opens_until_devices_change() {
      let rig = Rig::new(None);
      let mut monitor = rig.monitor();
      assert!(!monitor.is_running());
      assert_eq!(monitor.poll(rig.start + Duration::from_secs(3600)), None);
      assert!(rig.opened().is_empty());
      rig.set_target(Some("sink-a"));
      monitor.on_devices_changed(rig.start + Duration::from_secs(3601));
      assert!(monitor.is_running());
    }

    #[test]
    fn a_failed_open_retries_later_without_telling_the_user() {
      let rig = Rig::new(Some("sink-a"));
      rig.fail_opens(true);
      let mut monitor = rig.monitor();
      assert!(!monitor.is_running());
      assert_eq!(monitor.poll(rig.start + MONITOR_RETRY_DELAY / 2), None);
      assert_eq!(rig.opened().len(), 1, "no retry before the delay");
      rig.fail_opens(false);
      assert_eq!(monitor.poll(rig.start + MONITOR_RETRY_DELAY), None);
      assert!(monitor.is_running());
    }

    #[test]
    fn a_broken_monitor_is_reopened() {
      let rig = Rig::new(Some("sink-a"));
      let mut monitor = rig.monitor();
      rig.watch().mark_broken();
      assert_eq!(monitor.poll(rig.start), None);
      assert!(!monitor.is_running());
      assert_eq!(monitor.poll(rig.start + MONITOR_RETRY_DELAY), None);
      assert!(monitor.is_running());
      assert_eq!(rig.opened().len(), 2);
    }

    #[test]
    fn a_stalled_monitor_is_closed() {
      let rig = Rig::new(Some("sink-a"));
      let mut monitor = rig.monitor();
      rig.watch().on_callback();
      monitor.poll(rig.start + Duration::from_secs(1));
      assert!(monitor.is_running());
      monitor.poll(rig.start + Duration::from_secs(1) + MONITOR_STALL_TIMEOUT);
      assert!(!monitor.is_running());
    }

    #[test]
    fn the_monitor_follows_a_new_default_sink() {
      let rig = Rig::new(Some("sink-a"));
      let mut monitor = rig.monitor();
      monitor.on_devices_changed(rig.start);
      assert_eq!(rig.opened(), ["sink-a"], "the same sink stays open");
      rig.set_target(Some("sink-b"));
      monitor.on_devices_changed(rig.start);
      assert_eq!(rig.opened(), ["sink-a", "sink-b"]);
      assert!(monitor.is_running());
    }

    type FakeMonitor = SpeakerMonitor<
      (),
      Box<dyn FnMut() -> Option<AudioDeviceId>>,
      Box<dyn FnMut(&AudioDeviceId) -> Result<((), Arc<StreamWatch>), AudioDeviceError>>,
    >;

    struct Rig {
      start: Instant,
      state: Rc<RefCell<FakeSinks>>,
    }

    #[derive(Default)]
    struct FakeSinks {
      maybe_target: Option<AudioDeviceId>,
      opened: Vec<String>,
      does_fail: bool,
      watch: Arc<StreamWatch>,
    }

    impl Rig {
      fn new(maybe_target: Option<&str>) -> Self {
        let rig = Self {
          start: Instant::now(),
          state: Rc::default(),
        };
        rig.set_target(maybe_target);
        rig
      }

      fn monitor(&self) -> FakeMonitor {
        let target_state = Rc::clone(&self.state);
        let open_state = Rc::clone(&self.state);
        SpeakerMonitor::start(
          Box::new(move || target_state.borrow().maybe_target.clone()),
          Box::new(move |sink: &AudioDeviceId| {
            let mut state = open_state.borrow_mut();
            state.opened.push(sink.as_str().to_owned());
            if state.does_fail {
              return Err(AudioDeviceError::DeviceGone("monitor"));
            }
            state.watch = Arc::default();
            Ok(((), Arc::clone(&state.watch)))
          }),
          self.start,
        )
      }

      fn set_target(&self, maybe_target: Option<&str>) {
        self.state.borrow_mut().maybe_target = maybe_target.map(AudioDeviceId::new);
      }

      fn fail_opens(&self, does_fail: bool) {
        self.state.borrow_mut().does_fail = does_fail;
      }

      fn opened(&self) -> Vec<String> {
        self.state.borrow().opened.clone()
      }

      fn watch(&self) -> Arc<StreamWatch> {
        Arc::clone(&self.state.borrow().watch)
      }
    }
  }

  fn processor() -> Arc<AudioProcessor> {
    Arc::new(AudioProcessor::new(AudioProcessingConfig::default()).unwrap())
  }

  fn info(id: &str, is_default: bool) -> AudioDeviceInfo {
    AudioDeviceInfo {
      id: AudioDeviceId::new(id),
      name: id.to_owned(),
      is_default,
    }
  }
}
