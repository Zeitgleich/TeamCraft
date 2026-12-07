//! The app's own video controls (#638), kept apart from the view so they can be tested without a
//! browser: which key does what, and where the scrubber's played and buffered parts end. The
//! platform's native controls differ per webview (WebKitGTK's GStreamer bar, WKWebView, WebView2),
//! so the player draws its own on every platform.

use std::time::Duration;

/// Seconds the arrow keys seek.
pub const SEEK_STEP_SECONDS: f64 = 5.0;
/// Seconds J and L seek, the longer step players use those keys for.
pub const LONG_SEEK_STEP_SECONDS: f64 = 10.0;
/// One frame back or forward (`,` and `.`). The video element doesn't say a video's frame rate;
/// at 30 frames per second, the common one, this lands on the neighbouring frame.
pub const FRAME_STEP_SECONDS: f64 = 1.0 / 30.0;
/// Volume step of the up and down arrow keys.
pub const VOLUME_STEP: f64 = 0.1;
/// The speeds the speed button goes through.
pub const PLAYBACK_SPEEDS: [f64; 6] = [1.0, 1.25, 1.5, 2.0, 0.5, 0.75];
/// How long a video may give no sign of playing before the player says it can't be played (#804):
/// from the file being there to its length and size being known, and while it plays, for its clock
/// to move on ([`MIN_PROGRESS_SECONDS`]). The file is already decrypted in memory, so a webview that
/// can play it does both within a moment. WebKitGTK without a decoder fires no error: it either
/// never gets that far, or it reports the length with a picture size of zero
/// ([`PlaybackState::lacks_picture`]). With some valid files it shows the first frame and stops
/// there, saying it has data enough to play on.
pub const STALL_TIMEOUT: Duration = Duration::from_secs(8);
/// How far the clock of a playing video moves at least between two stall checks. A video playing
/// at half speed moves four seconds in [`STALL_TIMEOUT`]; one stuck after its first frame moves a
/// hundredth of a second.
pub const MIN_PROGRESS_SECONDS: f64 = 0.5;
/// How much buffered ahead of the position counts as the next part being at hand, besides what
/// `readyState` says: WebKitGTK may report `HAVE_CURRENT_DATA` with all of a stuck file buffered.
pub const MIN_BUFFERED_AHEAD_SECONDS: f64 = 1.0;
/// A buffered stretch ending this close to the duration reaches the end of the video.
const END_EPSILON_SECONDS: f64 = 0.1;
/// [`STALL_TIMEOUT`] for a video that streams (#200): its bytes still come over the network, a
/// read of a range at a time, so on a slow link the length or the first frame take longer.
pub const STREAMED_STALL_TIMEOUT: Duration = Duration::from_secs(30);

/// What the player waits for, checked [`STALL_TIMEOUT`] after it began waiting.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StallCheck {
  /// The video's length and size, from when the player got the file.
  Metadata,
  /// The clock moving on while the video plays: from "play" or a seek at this position, then from
  /// each check that found it moving, until it pauses or ends.
  Progress { from_seconds: f64 },
}

/// What a stall check found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StallVerdict {
  /// The video can't be played here.
  Stalled,
  /// It plays: the next check starts from where it is now.
  Playing,
  /// Nothing to watch: it never had to get that far, or it is paused, ended or seeking.
  Done,
}

/// What the video element reports when a check is due.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlaybackState {
  /// `readyState` reached `HAVE_METADATA`.
  pub has_metadata: bool,
  /// `readyState` reached `HAVE_CURRENT_DATA`. Not proof of a picture: WebKitGTK gets there
  /// without a video decoder too.
  pub has_frame: bool,
  /// What comes next is at hand ([`has_data_ahead`]), so a clock that doesn't move isn't waiting
  /// for the network.
  pub has_data_ahead: bool,
  /// The picture's size is known (`videoWidth` above zero).
  pub has_picture: bool,
  pub is_paused: bool,
  pub is_ended: bool,
  pub is_seeking: bool,
  /// The page is hidden (the window minimized or in the tray), where a webview may hold the video's
  /// clock: no stall is judged then.
  pub is_hidden: bool,
  pub current_seconds: f64,
}

/// What a key does to the focused player.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PlayerCommand {
  TogglePlay,
  /// Forward (positive) or back, in seconds.
  SeekBy(f64),
  SeekToStart,
  SeekToEnd,
  /// To this share of the video, in tenths (the digit keys).
  SeekToTenth(u8),
  /// Pauses and moves one frame: forward (positive) or back, in seconds.
  StepFrame(f64),
  /// Louder (positive) or quieter.
  VolumeBy(f64),
  ToggleMute,
  ToggleFullscreen,
}

impl PlayerCommand {
  /// Whether the command moves the playback position, so it needs the source on the element.
  pub fn moves_position(self) -> bool {
    matches!(
      self,
      Self::SeekBy(_) | Self::SeekToStart | Self::SeekToEnd | Self::SeekToTenth(_) | Self::StepFrame(_)
    )
  }

  /// The command of a key pressed while the player has focus; `None` for keys it leaves alone (and
  /// for every key with Ctrl, ⌘ or Alt, which belong to the app and the system).
  pub fn for_key(key: &str, has_modifier: bool) -> Option<Self> {
    if has_modifier {
      return None;
    }
    match key {
      " " | "k" | "K" => Some(Self::TogglePlay),
      "ArrowLeft" => Some(Self::SeekBy(-SEEK_STEP_SECONDS)),
      "ArrowRight" => Some(Self::SeekBy(SEEK_STEP_SECONDS)),
      "j" | "J" => Some(Self::SeekBy(-LONG_SEEK_STEP_SECONDS)),
      "l" | "L" => Some(Self::SeekBy(LONG_SEEK_STEP_SECONDS)),
      "," => Some(Self::StepFrame(-FRAME_STEP_SECONDS)),
      "." => Some(Self::StepFrame(FRAME_STEP_SECONDS)),
      "Home" => Some(Self::SeekToStart),
      "End" => Some(Self::SeekToEnd),
      "ArrowUp" => Some(Self::VolumeBy(VOLUME_STEP)),
      "ArrowDown" => Some(Self::VolumeBy(-VOLUME_STEP)),
      "m" | "M" => Some(Self::ToggleMute),
      "f" | "F" => Some(Self::ToggleFullscreen),
      _ => digit_of(key).map(Self::SeekToTenth),
    }
  }
}

/// The position `delta` seconds from `current`, within the video. An unknown duration (not loaded,
/// or a live stream: NaN or infinite) only keeps it from going below zero.
pub fn seek_target(current: f64, delta: f64, duration: f64) -> f64 {
  let target = (current + delta).max(0.0);
  match duration.is_finite() {
    true => target.min(duration),
    false => target,
  }
}

/// The position `tenths` tenths into the video; `None` while its length is unknown.
pub fn tenth_target(tenths: u8, duration: f64) -> Option<f64> {
  (duration.is_finite() && duration > 0.0).then(|| duration * f64::from(tenths) / 10.0)
}

/// The speed after `current` on the speed button, back to normal after the last one; normal for a
/// speed it doesn't list.
pub fn next_speed(current: f64) -> f64 {
  let index = PLAYBACK_SPEEDS.iter().position(|speed| *speed == current);
  index.map_or(PLAYBACK_SPEEDS[0], |index| {
    PLAYBACK_SPEEDS[(index + 1) % PLAYBACK_SPEEDS.len()]
  })
}

/// A speed as the button shows it ("1×", "1.25×").
pub fn format_speed(speed: f64) -> String {
  format!("{speed}×")
}

/// The time under the pointer on the scrubber: `pointer_x` from its left edge, `width` wide. `None`
/// while the length is unknown or the scrubber has no width.
pub fn scrubber_time(pointer_x: f64, width: f64, duration: f64) -> Option<f64> {
  (duration.is_finite() && width > 0.0).then(|| (pointer_x / width).clamp(0.0, 1.0) * duration)
}

/// The volume `delta` from `current`, between silent and full.
pub fn volume_target(current: f64, delta: f64) -> f64 {
  (current + delta).clamp(0.0, 1.0)
}

/// How far along `duration` the time `at` is, in percent for the scrubber's CSS (0 while the
/// duration is unknown).
pub fn percent_of(at: f64, duration: f64) -> f64 {
  if !duration.is_finite() || duration <= 0.0 || !at.is_finite() {
    return 0.0;
  }
  (at / duration * 100.0).clamp(0.0, 100.0)
}

/// Where the buffered stretch that holds `at` ends: the scrubber shows what plays without waiting.
/// `ranges` are the media element's buffered `(start, end)` pairs; `at` itself when none holds it.
pub fn buffered_until(ranges: &[(f64, f64)], at: f64) -> f64 {
  ranges
    .iter()
    .find(|(start, end)| *start <= at && at <= *end)
    .map_or(at, |(_, end)| *end)
}

/// Whether what comes after `at` is at hand: the webview says so (`readyState` reached
/// `HAVE_FUTURE_DATA`), or the buffered `ranges` reach [`MIN_BUFFERED_AHEAD_SECONDS`] ahead or to
/// the end of the video (`duration`, NaN while unknown).
pub fn has_data_ahead(has_future_data: bool, ranges: &[(f64, f64)], at: f64, duration: f64) -> bool {
  let buffered_end = buffered_until(ranges, at);
  let reaches_end = duration.is_finite() && buffered_end >= duration - END_EPSILON_SECONDS;
  has_future_data || buffered_end - at >= MIN_BUFFERED_AHEAD_SECONDS || reaches_end
}

/// Whole seconds as the player shows them ("0:07", "12:34", "1:02:03"); an unknown duration shows
/// as "0:00".
pub fn format_seconds(seconds: f64) -> String {
  let total = match seconds.is_finite() && seconds > 0.0 {
    // Truncation is intended: a running clock shows the seconds that have passed.
    true => seconds as u64,
    false => 0,
  };
  let (hours, minutes, seconds) = (total / 3600, total / 60 % 60, total % 60);
  match hours {
    0 => format!("{minutes}:{seconds:02}"),
    _ => format!("{hours}:{minutes:02}:{seconds:02}"),
  }
}

/// The value of a single digit key.
fn digit_of(key: &str) -> Option<u8> {
  let mut chars = key.chars();
  let digit = chars.next()?.to_digit(10)?;
  // Invariant: `to_digit(10)` is below 10, which fits a u8.
  chars.next().is_none().then_some(digit as u8)
}

impl PlaybackState {
  /// The length is known but the picture has no size: the webview can't decode the video track
  /// (WebKitGTK without an H.264 or HEVC decoder). Known the moment the metadata is there, so the
  /// player says so at once.
  pub fn lacks_picture(self) -> bool {
    self.has_metadata && !self.has_picture
  }
}

impl StallCheck {
  /// What the check finds [`STALL_TIMEOUT`] after it began. A user who paused or seeked meanwhile
  /// started something else, which is not a stall.
  pub fn verdict(self, state: PlaybackState) -> StallVerdict {
    match self {
      Self::Metadata if !state.has_metadata || state.lacks_picture() => StallVerdict::Stalled,
      Self::Metadata => StallVerdict::Done,
      Self::Progress { from_seconds } => {
        let is_playing = !state.is_paused && !state.is_ended && !state.is_seeking;
        if !is_playing {
          return StallVerdict::Done;
        }
        // A loop starts over with a seek, which starts a new check; a backwards jump moved too.
        let has_moved = (state.current_seconds - from_seconds).abs() >= MIN_PROGRESS_SECONDS;
        // Sound alone moves the clock: without a picture it still doesn't play. A stream waiting
        // for its bytes (nothing ahead at hand) is slow, not unplayable.
        let is_stuck = !has_moved && (state.has_data_ahead || !state.has_frame);
        match !state.is_hidden && (state.lacks_picture() || is_stuck) {
          true => StallVerdict::Stalled,
          false => StallVerdict::Playing,
        }
      },
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  mod keys {
    use super::*;

    #[test]
    fn the_usual_player_keys_work() {
      let cases = [
        (" ", PlayerCommand::TogglePlay),
        ("k", PlayerCommand::TogglePlay),
        ("ArrowLeft", PlayerCommand::SeekBy(-SEEK_STEP_SECONDS)),
        ("ArrowRight", PlayerCommand::SeekBy(SEEK_STEP_SECONDS)),
        ("Home", PlayerCommand::SeekToStart),
        ("End", PlayerCommand::SeekToEnd),
        ("ArrowUp", PlayerCommand::VolumeBy(VOLUME_STEP)),
        ("ArrowDown", PlayerCommand::VolumeBy(-VOLUME_STEP)),
        ("m", PlayerCommand::ToggleMute),
        ("F", PlayerCommand::ToggleFullscreen),
        ("j", PlayerCommand::SeekBy(-LONG_SEEK_STEP_SECONDS)),
        ("L", PlayerCommand::SeekBy(LONG_SEEK_STEP_SECONDS)),
        (",", PlayerCommand::StepFrame(-FRAME_STEP_SECONDS)),
        (".", PlayerCommand::StepFrame(FRAME_STEP_SECONDS)),
        ("0", PlayerCommand::SeekToTenth(0)),
        ("9", PlayerCommand::SeekToTenth(9)),
      ];
      for (key, command) in cases {
        assert_eq!(PlayerCommand::for_key(key, false), Some(command), "{key}");
      }
    }

    #[test]
    fn other_keys_and_shortcuts_are_left_alone() {
      assert_eq!(PlayerCommand::for_key("Escape", false), None);
      assert_eq!(PlayerCommand::for_key("x", false), None);
      assert_eq!(PlayerCommand::for_key("F5", false), None);
      assert_eq!(PlayerCommand::for_key("12", false), None);
      assert_eq!(
        PlayerCommand::for_key("f", true),
        None,
        "Ctrl+F is the app's search"
      );
      assert_eq!(PlayerCommand::for_key(" ", true), None);
    }
  }

  mod timeline {
    use super::*;

    #[test]
    fn seeking_stays_within_the_video() {
      assert_eq!(seek_target(3.0, -5.0, 60.0), 0.0);
      assert_eq!(seek_target(58.0, 5.0, 60.0), 60.0);
      assert_eq!(seek_target(10.0, 5.0, 60.0), 15.0);
      assert_eq!(
        seek_target(10.0, 5.0, f64::NAN),
        15.0,
        "the duration isn't known yet"
      );
      assert_eq!(seek_target(10.0, 5.0, f64::INFINITY), 15.0);
    }

    #[test]
    fn digits_jump_to_tenths_once_the_length_is_known() {
      assert_eq!(tenth_target(0, 60.0), Some(0.0));
      assert_eq!(tenth_target(5, 60.0), Some(30.0));
      assert_eq!(tenth_target(9, 60.0), Some(54.0));
      assert_eq!(tenth_target(5, f64::NAN), None);
      assert_eq!(tenth_target(5, f64::INFINITY), None);
      assert_eq!(tenth_target(5, 0.0), None);
    }

    #[test]
    fn the_speed_button_goes_round_from_normal() {
      let mut speed = 1.0;
      for expected in [1.25, 1.5, 2.0, 0.5, 0.75, 1.0] {
        speed = next_speed(speed);
        assert_eq!(speed, expected);
      }
      assert_eq!(next_speed(3.0), 1.0, "a speed the button doesn't list");
      assert_eq!(format_speed(1.0), "1×");
      assert_eq!(format_speed(1.25), "1.25×");
    }

    #[test]
    fn the_scrubber_names_the_time_under_the_pointer() {
      assert_eq!(scrubber_time(50.0, 200.0, 60.0), Some(15.0));
      assert_eq!(scrubber_time(-5.0, 200.0, 60.0), Some(0.0));
      assert_eq!(scrubber_time(500.0, 200.0, 60.0), Some(60.0));
      assert_eq!(scrubber_time(50.0, 200.0, f64::NAN), None);
      assert_eq!(scrubber_time(50.0, 0.0, 60.0), None);
    }

    #[test]
    fn volume_stays_between_silent_and_full() {
      assert_eq!(volume_target(0.95, VOLUME_STEP), 1.0);
      assert_eq!(volume_target(0.05, -VOLUME_STEP), 0.0);
      assert!((volume_target(0.5, VOLUME_STEP) - 0.6).abs() < 1e-9);
    }

    #[test]
    fn progress_is_a_percentage_and_zero_while_the_duration_is_unknown() {
      assert_eq!(percent_of(15.0, 60.0), 25.0);
      assert_eq!(percent_of(90.0, 60.0), 100.0);
      assert_eq!(percent_of(5.0, f64::NAN), 0.0);
      assert_eq!(percent_of(5.0, f64::INFINITY), 0.0);
      assert_eq!(percent_of(5.0, 0.0), 0.0);
    }

    #[test]
    fn the_buffered_part_is_the_stretch_that_holds_the_position() {
      let ranges = [(0.0, 12.0), (30.0, 45.0)];
      assert_eq!(buffered_until(&ranges, 5.0), 12.0);
      assert_eq!(buffered_until(&ranges, 31.0), 45.0);
      assert_eq!(
        buffered_until(&ranges, 20.0),
        20.0,
        "a gap: nothing ahead is buffered"
      );
      assert_eq!(buffered_until(&[], 7.0), 7.0);
    }

    #[test]
    fn times_read_like_a_clock() {
      assert_eq!(format_seconds(7.9), "0:07");
      assert_eq!(format_seconds(754.0), "12:34");
      assert_eq!(format_seconds(3723.0), "1:02:03");
      assert_eq!(format_seconds(f64::NAN), "0:00");
      assert_eq!(format_seconds(-3.0), "0:00");
    }
  }

  mod stalls {
    use super::*;

    #[test]
    fn a_player_that_never_gets_metadata_is_stalled() {
      assert_eq!(
        StallCheck::Metadata.verdict(nothing_loaded()),
        StallVerdict::Stalled
      );
      assert_eq!(StallCheck::Metadata.verdict(loaded()), StallVerdict::Done);
    }

    #[test]
    fn metadata_without_a_picture_size_is_unplayable() {
      // What WebKitGTK reports for an H.264 video without a decoder (#804).
      let without_decoder = PlaybackState {
        has_picture: false,
        has_frame: true,
        ..loaded()
      };
      assert!(without_decoder.lacks_picture());
      assert_eq!(
        StallCheck::Metadata.verdict(without_decoder),
        StallVerdict::Stalled
      );
      assert!(!loaded().lacks_picture());
      assert!(!nothing_loaded().lacks_picture(), "not known before the metadata");
    }

    #[test]
    fn sound_without_a_picture_is_not_playing() {
      let sound_only = PlaybackState {
        has_picture: false,
        current_seconds: 4.0,
        ..playing()
      };
      assert_eq!(from(0.0).verdict(sound_only), StallVerdict::Stalled);
    }

    #[test]
    fn playing_at_zero_without_a_frame_is_stalled() {
      let waiting = PlaybackState {
        is_paused: false,
        ..loaded()
      };
      assert_eq!(from(0.0).verdict(waiting), StallVerdict::Stalled);
    }

    #[test]
    fn a_first_frame_with_the_clock_stuck_is_stalled() {
      // What WebKitGTK shows for a phone's MP4 from a `blob:` URL: one frame, a hundredth of a
      // second on the clock, all of the file at hand, and no error.
      let stuck = PlaybackState {
        current_seconds: 0.01,
        ..playing()
      };
      assert_eq!(from(0.0).verdict(stuck), StallVerdict::Stalled);
    }

    #[test]
    fn a_clock_that_moves_on_is_playing_and_watched_again() {
      let check = from(3.0);
      assert_eq!(
        check.verdict(PlaybackState {
          current_seconds: 3.5,
          ..playing()
        }),
        StallVerdict::Playing
      );
      // Half speed for a whole check moves the clock four seconds.
      assert_eq!(
        check.verdict(PlaybackState {
          current_seconds: 7.0,
          ..playing()
        }),
        StallVerdict::Playing
      );
      // A loop started over (its seek starts a new check, but one may already be due).
      assert_eq!(
        check.verdict(PlaybackState {
          current_seconds: 0.2,
          ..playing()
        }),
        StallVerdict::Playing
      );
    }

    #[test]
    fn a_clock_stuck_with_the_rest_buffered_is_stalled_whatever_the_ready_state() {
      // WebKitGTK without an audio output: the whole file buffered, `HAVE_CURRENT_DATA`.
      assert!(has_data_ahead(false, &[(0.0, 3.03)], 1.88, 3.03));
      assert!(
        has_data_ahead(false, &[(0.0, 2.95)], 2.9, 2.95),
        "the rest of the file"
      );
      assert!(has_data_ahead(true, &[], 1.0, f64::NAN), "the webview says so");
      assert!(
        !has_data_ahead(false, &[(0.0, 12.3)], 12.0, 60.0),
        "a stream waiting for bytes"
      );
      assert!(!has_data_ahead(false, &[], 0.0, f64::NAN));
      let stuck = PlaybackState {
        has_data_ahead: has_data_ahead(false, &[(0.0, 3.03)], 1.88, 3.03),
        current_seconds: 1.88,
        ..playing()
      };
      assert_eq!(from(1.88).verdict(stuck), StallVerdict::Stalled);
    }

    #[test]
    fn a_stream_waiting_for_its_bytes_is_slow_not_unplayable() {
      let buffering = PlaybackState {
        has_data_ahead: false,
        current_seconds: 12.0,
        ..playing()
      };
      assert_eq!(from(12.0).verdict(buffering), StallVerdict::Playing);
    }

    #[test]
    fn a_hidden_page_is_not_judged() {
      let held = PlaybackState {
        is_hidden: true,
        current_seconds: 5.0,
        ..playing()
      };
      assert_eq!(
        from(5.0).verdict(held),
        StallVerdict::Playing,
        "checked again later"
      );
    }

    #[test]
    fn pausing_seeking_or_the_end_is_not_a_stall() {
      let check = from(0.0);
      for state in [
        PlaybackState {
          is_paused: true,
          ..nothing_loaded()
        },
        PlaybackState {
          is_paused: false,
          is_seeking: true,
          ..nothing_loaded()
        },
        PlaybackState {
          is_paused: false,
          is_ended: true,
          ..nothing_loaded()
        },
      ] {
        assert_eq!(check.verdict(state), StallVerdict::Done, "{state:?}");
      }
    }

    fn from(from_seconds: f64) -> StallCheck {
      StallCheck::Progress { from_seconds }
    }

    fn nothing_loaded() -> PlaybackState {
      PlaybackState {
        has_metadata: false,
        has_frame: false,
        has_data_ahead: false,
        has_picture: false,
        is_paused: true,
        is_ended: false,
        is_seeking: false,
        is_hidden: false,
        current_seconds: 0.0,
      }
    }

    /// Playing with what comes next at hand.
    fn playing() -> PlaybackState {
      PlaybackState {
        is_paused: false,
        has_frame: true,
        has_data_ahead: true,
        ..loaded()
      }
    }

    /// Length and size known, nothing decoded yet.
    fn loaded() -> PlaybackState {
      PlaybackState {
        has_metadata: true,
        has_picture: true,
        ..nothing_loaded()
      }
    }
  }
}
