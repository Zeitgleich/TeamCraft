//! The ringtone of an incoming call, on the speakers chosen for calls, the default output or both
//! (notifications.md, "Calls"). The webview decides when a call rings audibly (the user's setting,
//! mutes, the app's do-not-disturb); the shell adds the desktop's own do-not-disturb where it can
//! read it and plays `teamcraft-media`'s synthesized ringtone until told to stop.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use tauri::State;
use teamcraft_client_api::calls::RingtoneOutput;
use teamcraft_media::audio_io::AudioDeviceChoice;
use teamcraft_media::ringtone::{FULL_VOLUME_PERCENT, RingtonePlayer};

/// The ringtone while it plays.
#[derive(Default)]
pub struct RingtoneState {
  maybe_player: Mutex<Option<RingtonePlayer>>,
  /// Counts the page's requests: a start that waited for the do-not-disturb probe while a stop came
  /// must not ring on after it (#2492).
  generation: AtomicU64,
}

#[tauri::command(rename_all = "snake_case")]
pub async fn set_ringtone(
  ringtone: State<'_, RingtoneState>,
  probe: State<'_, crate::attention::OsProbe>,
  is_ringing: bool,
  maybe_speakers: Option<String>,
  volume_percent: Option<u8>,
  output: Option<RingtoneOutput>,
) -> Result<(), ()> {
  let generation = ringtone.generation.fetch_add(1, Ordering::SeqCst) + 1;
  let is_quiet = is_ringing && is_desktop_quiet(&probe).await;
  if is_quiet {
    tracing::debug!("the desktop's do-not-disturb is on: no ringtone");
  }
  if ringtone.generation.load(Ordering::SeqCst) != generation {
    // A newer request (a stop, or another start) came while this one asked the desktop.
    return Ok(());
  }
  let maybe_player = (is_ringing && !is_quiet).then(|| {
    RingtonePlayer::start_on(
      outputs(
        maybe_speakers.filter(|id| !id.is_empty()),
        output.unwrap_or_default(),
      ),
      volume_percent.unwrap_or(FULL_VOLUME_PERCENT),
    )
  });
  let previous = std::mem::replace(
    &mut *ringtone
      .maybe_player
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner),
    maybe_player,
  );
  // Stopping joins the player's thread (a few milliseconds); not under the lock.
  drop(previous);
  Ok(())
}

/// The devices the ringtone plays on: the call speakers (the default output when none is chosen),
/// the default output, or both. The player rings a device named twice once.
fn outputs(maybe_speakers: Option<String>, output: RingtoneOutput) -> Vec<AudioDeviceChoice> {
  let mut devices = Vec::new();
  if output.plays_on_call_speakers() {
    devices.push(crate::calls::device_choice(maybe_speakers));
  }
  if output.plays_on_default() {
    devices.push(AudioDeviceChoice::Default);
  }
  devices
}

/// Whether the desktop asked for quiet: GNOME's or KDE's do-not-disturb, Windows' notification
/// state (a full-screen app, presentation mode, quiet time or Focus assist) and, where the user
/// allowed it, a macOS Focus. A system that does not answer never silences (a missed call costs
/// more than an unwanted ring). The message sound asks the same.
pub(crate) async fn is_desktop_quiet(probe: &crate::attention::OsProbe) -> bool {
  #[cfg(target_os = "linux")]
  {
    probe.buses().is_do_not_disturb().await
  }
  #[cfg(windows)]
  {
    let _ = probe;
    teamcraft_desktop_native::windows_notification_state().is_quiet()
  }
  #[cfg(target_os = "macos")]
  {
    let _ = probe;
    teamcraft_desktop_native::focus_state().is_quiet()
  }
  #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
  {
    let _ = probe;
    false
  }
}

#[cfg(test)]
mod tests {
  use teamcraft_media::audio_io::AudioDeviceId;

  use super::*;

  #[test]
  fn the_output_setting_picks_the_devices() {
    let headset = || Some("headset".to_owned());
    let chosen = AudioDeviceChoice::Device(AudioDeviceId::new("headset"));
    assert_eq!(
      outputs(headset(), RingtoneOutput::CallSpeakers),
      vec![chosen.clone()]
    );
    assert_eq!(
      outputs(headset(), RingtoneOutput::SystemDefault),
      vec![AudioDeviceChoice::Default]
    );
    assert_eq!(
      outputs(headset(), RingtoneOutput::Both),
      vec![chosen, AudioDeviceChoice::Default]
    );
    assert_eq!(
      outputs(None, RingtoneOutput::CallSpeakers),
      vec![AudioDeviceChoice::Default]
    );
    assert_eq!(
      outputs(headset(), RingtoneOutput::Unknown),
      outputs(headset(), RingtoneOutput::CallSpeakers)
    );
  }
}
