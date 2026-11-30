//! The ringtone of an incoming call in the browser (notifications.md, "Calls"): the desktop's
//! synthesized tone (`teamcraft_media::ringtone`), looped with Web Audio while the call rings.
//!
//! Browsers let a page play sound only after the user interacted with it; a tab nobody touched
//! since it loaded stays quiet and shows the incoming call card and notification only. The page
//! asks for it through the module's `ring` export.

use std::cell::RefCell;

use teamcraft_media::audio_frame::SAMPLE_RATE_HZ;
use teamcraft_media::ringtone;
use web_sys::{AudioBufferSourceNode, AudioContext, GainNode};

thread_local! {
  static PLAYING: RefCell<Option<Ringing>> = const { RefCell::new(None) };
}

struct Ringing {
  context: AudioContext,
  _source: AudioBufferSourceNode,
  gain: GainNode,
}

/// Starts the ringtone at `Some(volume_percent)` (the user's ringtone volume), or stops it.
pub fn set_ringing(maybe_volume_percent: Option<u8>) {
  let Some(volume_percent) = maybe_volume_percent else {
    if let Some(ringing) = PLAYING.with(|playing| playing.borrow_mut().take()) {
      // Closing releases the audio device; a context that is closed already throws.
      let _ = ringing.context.close();
    }
    return;
  };
  let gain = ringtone::volume_gain(volume_percent);
  let is_playing = PLAYING.with(|playing| {
    playing
      .borrow()
      .as_ref()
      .map(|ringing| ringing.gain.gain().set_value(gain))
      .is_some()
  });
  if is_playing {
    return;
  }
  match start(gain) {
    Ok(ringing) => PLAYING.with(|playing| *playing.borrow_mut() = Some(ringing)),
    Err(error) => tracing::debug!(?error, "the ringtone can't play in this tab"),
  }
}

fn start(gain: f32) -> Result<Ringing, wasm_bindgen::JsValue> {
  let context = AudioContext::new()?;
  // A context made outside a user gesture starts suspended; it plays once the page may (the
  // promise settles then, or never in a tab nobody touched).
  let _ = context.resume();
  let samples = ringtone::synthesize();
  let buffer = context.create_buffer(1, samples.len() as u32, SAMPLE_RATE_HZ as f32)?;
  buffer.copy_to_channel(&samples, 0)?;
  let volume = context.create_gain()?;
  volume.gain().set_value(gain);
  volume.connect_with_audio_node(&context.destination())?;
  let source = context.create_buffer_source()?;
  source.set_buffer(Some(&buffer));
  source.set_loop(true);
  source.connect_with_audio_node(&volume)?;
  source.start()?;
  Ok(Ringing {
    context,
    _source: source,
    gain: volume,
  })
}
