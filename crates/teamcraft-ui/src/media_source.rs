//! Letting go of a media element's source while nothing plays (#2488, #2586).
//!
//! WebKitGTK registers a media player of the desktop (MPRIS) for every media element that holds a
//! source, titled with the window title, and the desktop's media keys and widget go to it for as
//! long as the element lives: after a pause, after the end, and after the element left the page
//! (until the garbage collector gets to it). An element without a source has no player. So an idle
//! element lets go of its source and takes it back, at the position, when playback resumes.
//!
//! The state sits on the element itself (`data-*` attributes), so every caller that holds only the
//! element (the lightbox's keys, the players' buttons) can restore it before it plays or seeks.

use leptos::html;
use leptos::prelude::*;
use wasm_bindgen::JsCast;

/// A position this close to the end counts as finished: playing again starts over.
const FINISHED_EPSILON_SECONDS: f64 = 0.1;
/// The longest side of the still frame left in place of a released video.
const POSTER_MAX_SIDE: u32 = 1280;
/// JPEG quality of that still frame.
const POSTER_QUALITY: f64 = 0.8;

const RELEASED_SRC: &str = "data-released-src";
const RESUME_AT: &str = "data-resume-at";
const RESUME_RATE: &str = "data-resume-rate";

/// Whether this webview shows a media element with a source as a player of the desktop: WebKitGTK,
/// which is the Linux desktop app's webview (Chrome and Firefox on Linux do not).
pub fn is_webkit_gtk() -> bool {
  let agent = web_sys::window()
    .and_then(|window| window.navigator().user_agent().ok())
    .unwrap_or_default();
  agent.contains("Linux")
    && agent.contains("AppleWebKit")
    && !agent.contains("Chrome")
    && !agent.contains("Android")
}

/// Whether the element's source was let go by [`release`] and not put back since.
pub fn is_released(media: &web_sys::HtmlMediaElement) -> bool {
  media.has_attribute(RELEASED_SRC) && !media.has_attribute("src")
}

/// Lets go of the source of a paused or finished element, remembering where it stood. A no-op for
/// an element without a source, or one that is released already.
pub fn release(media: &web_sys::HtmlMediaElement) {
  let Some(source) = media.get_attribute("src") else {
    return;
  };
  let duration = media.duration();
  let position = media.current_time();
  let is_finished =
    media.ended() || (duration.is_finite() && position >= duration - FINISHED_EPSILON_SECONDS);
  let resume_at = if is_finished { 0.0 } else { position };
  drop(media.set_attribute(RELEASED_SRC, &source));
  drop(media.set_attribute(RESUME_AT, &resume_at.to_string()));
  drop(media.set_attribute(RESUME_RATE, &media.playback_rate().to_string()));
  drop_source(media);
}

/// Puts the source back on a released element, at the position it stood at (the start after a
/// finished play), and at its speed. A no-op for an element that holds its source.
pub fn restore(media: &web_sys::HtmlMediaElement) {
  if !is_released(media) {
    return;
  }
  let Some(source) = media.get_attribute(RELEASED_SRC) else {
    return;
  };
  let resume_at = number_attribute(media, RESUME_AT).unwrap_or(0.0);
  let resume_rate = number_attribute(media, RESUME_RATE).unwrap_or(1.0);
  forget(media);
  media.set_src(&source);
  media.set_default_playback_rate(resume_rate);
  media.set_playback_rate(resume_rate);
  media.set_current_time(resume_at);
}

/// Takes the source off the element for good (it left the page, or its file is let go): without a
/// source the webview drops the element's player and the blob at once, not at garbage collection.
pub fn drop_source(media: &web_sys::HtmlMediaElement) {
  drop(media.remove_attribute("src"));
  media.load();
}

/// Like [`drop_source`], and the element forgets what [`release`] remembered.
pub fn clear(media: &web_sys::HtmlMediaElement) {
  forget(media);
  drop_source(media);
}

/// Keeps the last picture of a video in its place while its source is let go, so a paused video
/// doesn't turn blank. The frame goes on the element as its poster.
pub fn leave_still_frame(video: &web_sys::HtmlVideoElement) {
  let (width, height) = (video.video_width(), video.video_height());
  if width == 0 || height == 0 {
    return;
  }
  let scale = f64::from(POSTER_MAX_SIDE) / f64::from(width.max(height));
  let scale = scale.min(1.0);
  let (target_width, target_height) = (
    (f64::from(width) * scale).round() as u32,
    (f64::from(height) * scale).round() as u32,
  );
  let Some(document) = web_sys::window().and_then(|window| window.document()) else {
    return;
  };
  let Some(canvas) = document
    .create_element("canvas")
    .ok()
    .and_then(|element| element.dyn_into::<web_sys::HtmlCanvasElement>().ok())
  else {
    return;
  };
  canvas.set_width(target_width);
  canvas.set_height(target_height);
  let Some(context) = canvas
    .get_context("2d")
    .ok()
    .flatten()
    .and_then(|context| context.dyn_into::<web_sys::CanvasRenderingContext2d>().ok())
  else {
    return;
  };
  let drawn = context.draw_image_with_html_video_element_and_dw_and_dh(
    video,
    0.0,
    0.0,
    f64::from(target_width),
    f64::from(target_height),
  );
  if drawn.is_err() {
    return;
  }
  if let Ok(url) = canvas.to_data_url_with_type_and_encoder_options("image/jpeg", &POSTER_QUALITY.into()) {
    drop(video.set_attribute("poster", &url));
  }
}

/// Takes the source off `video` when the component that made it goes, so the webview drops its
/// player and the file at once, not when the element is collected. Call it while the component is
/// built, with the node ref the element is bound to.
pub fn clear_when_gone(video: NodeRef<html::Video>) {
  let held = StoredValue::<Option<web_sys::HtmlVideoElement>, LocalStorage>::new_local(None);
  video.on_load(move |element| drop(held.try_set_value(Some(element))));
  on_cleanup(move || {
    if let Some(Some(element)) = held.try_get_value() {
      clear(&element);
    }
  });
}

fn forget(media: &web_sys::HtmlMediaElement) {
  for name in [RELEASED_SRC, RESUME_AT, RESUME_RATE] {
    drop(media.remove_attribute(name));
  }
}

fn number_attribute(media: &web_sys::HtmlMediaElement, name: &str) -> Option<f64> {
  media.get_attribute(name)?.parse().ok()
}
