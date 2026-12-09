//! Keeps a microphone and speakers open the way a call does (`audio_supervisor`, #2690) and
//! reports, every second, whether samples still flow both ways. Meanwhile change the devices
//! underneath: switch a card's profile, change its rate, unplug it. Both streams should come back
//! on their own within a second or two, and nothing else should be needed.
//!
//! ```text
//! cargo run -p teamcraft-media --features native --example audio_reopen_check -- [name] [seconds]
//! # in another terminal, e.g.:
//! pactl set-card-profile <card> output:analog-stereo+input:mono-fallback
//! ```
//!
//! `name` picks the first microphone and speakers whose name contains it (default: the system
//! defaults). Exits non-zero when either stream delivered nothing in the last 3 seconds.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::bail;
use teamcraft_media::audio_device::{
  AudioInput, AudioOutput, PlaybackBuffer, RatePreference, audio_backend, device_changes, list_input_devices,
  list_output_devices, open_or_default,
};
use teamcraft_media::audio_frame::SAMPLE_RATE_HZ;
use teamcraft_media::audio_io::{AudioDeviceChoice, AudioDeviceInfo, AudioDirection, sine_tone};
use teamcraft_media::audio_supervisor::{OpenTarget, Supervise, SupervisedStream, supervise};
use tracing::{info, warn};

const TONE_HZ: f32 = 440.0;
const TONE_AMPLITUDE: f32 = 0.005;
/// Both streams must have delivered within this window at the end.
const FINAL_WINDOW: Duration = Duration::from_secs(3);

fn main() -> anyhow::Result<()> {
  tracing_subscriber::fmt()
    .with_target(false)
    .with_env_filter(tracing_subscriber::EnvFilter::from_default_env().add_directive("info".parse()?))
    .init();
  let mut args = std::env::args().skip(1);
  let maybe_name = args.next().filter(|name| !name.is_empty());
  let seconds: u64 = args.next().map_or(Ok(60), |value| value.parse())?;
  info!(backend = ?audio_backend(), seconds, "keeping the devices open");
  let input_choice = choice(&list_input_devices()?, maybe_name.as_deref());
  let output_choice = choice(&list_output_devices()?, maybe_name.as_deref());

  let captured = Arc::new(AtomicUsize::new(0));
  let buffer = Arc::new(PlaybackBuffer::new(SAMPLE_RATE_HZ as usize));
  let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
  let (ready_tx, ready_rx) = std::sync::mpsc::channel::<anyhow::Result<()>>();
  let thread_captured = Arc::clone(&captured);
  let thread_buffer = Arc::clone(&buffer);
  // cpal streams stay on the thread that opened them, as in a call.
  let audio = std::thread::spawn(move || {
    let opened = (|| -> anyhow::Result<Vec<Box<dyn Supervise>>> {
      let open_input = move |preference, _target| {
        let captured = Arc::clone(&thread_captured);
        let input = open_or_default(&input_choice, |choice| {
          let captured = Arc::clone(&captured);
          AudioInput::open_at(choice, preference, move |samples| {
            captured.fetch_add(samples.len(), Ordering::Relaxed);
          })
        })?;
        let watch = Arc::clone(input.watch());
        Ok((input, watch))
      };
      let open_output = move |preference, _target| {
        let output = open_or_default(&output_choice, |choice| {
          AudioOutput::open_at(choice, preference, Arc::clone(&thread_buffer))
        })?;
        let watch = Arc::clone(output.watch());
        Ok((output, watch))
      };
      let (input, input_watch) = open_input(RatePreference::initial(), OpenTarget::Chosen)?;
      let (output, output_watch) = open_output(RatePreference::initial(), OpenTarget::Chosen)?;
      let now = Instant::now();
      Ok(vec![
        Box::new(SupervisedStream::running(
          AudioDirection::Microphone,
          input,
          input_watch,
          open_input,
          now,
        )),
        Box::new(SupervisedStream::running(
          AudioDirection::Speakers,
          output,
          output_watch,
          open_output,
          now,
        )),
      ])
    })();
    match opened {
      Ok(mut streams) => {
        let _ = ready_tx.send(Ok(()));
        supervise(&mut streams, &stop_rx, device_changes(), |event| {
          info!(?event, "audio stream event");
        });
      },
      Err(error) => {
        let _ = ready_tx.send(Err(error));
      },
    }
  });
  ready_rx.recv()??;

  let started = Instant::now();
  let mut tone_position = 0u64;
  let mut history: Vec<(Instant, usize, usize)> = Vec::new();
  let mut played = 0usize;
  while started.elapsed() < Duration::from_secs(seconds) {
    // Keep a little ahead of the speakers, as the call's mixer does.
    while buffer.len() < SAMPLE_RATE_HZ as usize / 10 {
      let tone = sine_tone(TONE_HZ, TONE_AMPLITUDE, tone_position, 480);
      tone_position += tone.len() as u64;
      buffer.push(&tone);
      played += tone.len();
    }
    std::thread::sleep(Duration::from_millis(20));
    let now = Instant::now();
    let total_captured = captured.load(Ordering::Relaxed);
    if history
      .last()
      .is_none_or(|(at, _, _)| now.duration_since(*at) >= Duration::from_secs(1))
    {
      let (captured_per_second, played_per_second) = history
        .last()
        .map_or((0, 0), |(_, c, p)| (total_captured - c, played - p));
      info!(
        second = started.elapsed().as_secs(),
        captured_per_second, played_per_second, "flow"
      );
      history.push((now, total_captured, played));
    }
  }
  let _ = stop_tx.send(());
  if audio.join().is_err() {
    warn!("audio thread panicked");
  }
  let window_start = history
    .iter()
    .rev()
    .find(|(at, _, _)| started.elapsed() - at.duration_since(started) >= FINAL_WINDOW)
    .copied();
  let Some((_, captured_then, played_then)) = window_start else {
    bail!("ran too short to judge");
  };
  let (captured_now, played_now) = (captured.load(Ordering::Relaxed), played);
  info!(
    captured = captured_now - captured_then,
    played = played_now - played_then,
    "samples in the last seconds"
  );
  if captured_now == captured_then || played_now == played_then {
    bail!("a stream delivered nothing at the end");
  }
  Ok(())
}

fn choice(devices: &[AudioDeviceInfo], maybe_name: Option<&str>) -> AudioDeviceChoice {
  let Some(name) = maybe_name else {
    return AudioDeviceChoice::Default;
  };
  match devices.iter().find(|device| device.name.contains(name)) {
    Some(device) => {
      info!(name = %device.name, id = %device.id, "using");
      AudioDeviceChoice::Device(device.id.clone())
    },
    None => {
      warn!(name, "no such device; using the default");
      AudioDeviceChoice::Default
    },
  }
}
