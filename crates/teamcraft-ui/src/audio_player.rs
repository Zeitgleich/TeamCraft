//! The app's one audio player (#802): a single `<audio>` element outside the page's layout that
//! plays the audio attachment whose card was pressed. One element means one attachment plays at a
//! time; it lives in [`crate::state::AppState`], not in a message row, because a row is drawn anew
//! whenever its message changes (a reaction, a save, the download's progress) and playback must not
//! notice.
//!
//! - The file is end-to-end encrypted: it is downloaded and decrypted on the first press on play,
//!   not when the message scrolls into view, and handed to the element as a `blob:` URL
//!   ([`ObjectUrl`]). The card shows the download's progress (the core's transfer state).
//! - The URL is revoked as soon as the player lets go of the file: another attachment is played,
//!   the conversation is left ([`stop_when_leaving`]), or no card shows it any more (the row left
//!   the list, the message was deleted) — see [`AudioPlayer::show`].
//! - A failed download says so and can be tried again; a format the webview can't play says so and
//!   offers the download (#322). A load that finishes after the user moved on is dropped.
//! - A paused or finished player lets go of the element's source (#2488): WebKitGTK shows an element
//!   that holds a source as a media player of the desktop (MPRIS) with the window title, and the
//!   media keys and the panel's widget go to it. The file stays held; the source goes back on the
//!   element, at the position, when playback resumes.
//! - In the desktop app, playback pauses when the window goes to the tray or is minimized.
//! - A voice message (#204) plays at the speed its card asks for; one in Opus that the webview
//!   can't play (the macOS webview reads neither Ogg nor WebM) is decoded to WAV by the shell.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use leptos::prelude::*;
use leptos::task::spawn_local;
use teamcraft_client_api::remote::AttachmentPriority;
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;

use crate::audio::{AudioFailure, AudioFormat, AudioPhase};
use crate::lightbox::MediaKey;
use crate::media_source;
use crate::model::ConversationId;
use crate::object_url::{FetchError, ObjectUrl, fetch_decrypted, url_for};
use crate::state::{AppState, MainView};
use crate::video_controls::{PlayerCommand, seek_target, tenth_target, volume_target};

/// The volume unmuting goes back to when the volume was turned all the way down.
const UNMUTED_VOLUME: f64 = 0.5;

/// The player. One handle: `AppState` is copied into a great many closures, so it stays small.
#[derive(Clone, Copy)]
pub struct AudioPlayer(StoredValue<Parts>);

/// What the player holds, as signals, so every card showing the playing attachment follows it.
#[derive(Clone, Copy)]
struct Parts {
  /// The attachment the player holds (loading, loaded or failed), if any.
  track: RwSignal<Option<MediaKey>>,
  phase: RwSignal<AudioPhase>,
  /// Seconds played.
  position: RwSignal<f64>,
  /// Seconds; NaN until the element knows.
  duration: RwSignal<f64>,
  volume: RwSignal<f64>,
  is_muted: RwSignal<bool>,
  /// Bumped by every new attachment and every stop: a load that finishes for an older one is
  /// dropped.
  generation: StoredValue<u64>,
  /// Cards on screen per attachment: the player lets go of a file once none shows it.
  shown: StoredValue<HashMap<MediaKey, usize>>,
  /// What the last press asked for: its speed, and whether the shell's decoding is worth a try.
  maybe_request: StoredValue<Option<AudioRequest>>,
  /// The shell's decoding was tried for the attachment held: it isn't tried twice.
  has_tried_decoding: StoredValue<bool>,
  /// What played to its end (not a pause, a stop or a call).
  ends: RwSignal<Ends>,
  /// Made on the first press on play.
  element: StoredValue<Option<Element>, LocalStorage>,
  /// The decrypted file the element plays; dropping it revokes the URL.
  url: StoredValue<Option<ObjectUrl>, LocalStorage>,
}

/// Where the decrypted audio comes from, once it is needed.
type AudioSource = Pin<Box<dyn Future<Output = Result<ObjectUrl, FetchError>>>>;

/// What a press on play asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioRequest {
  pub conversation: ConversationId,
  pub key: MediaKey,
  pub format: AudioFormat,
  /// The playback rate: 1.0, or a voice message's chosen speed.
  pub rate: f64,
  /// A voice message (#204): Opus the shell can decode where the webview can't play it.
  pub is_voice: bool,
}

/// What last played to its end. Named, not only counted: one end that starts the next attachment
/// must not count as that one's end too.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ends {
  count: u64,
  maybe_key: Option<MediaKey>,
}

impl Ends {
  /// Whether `key` played to its end since `before`.
  pub fn is_new_end_of(self, key: MediaKey, before: Ends) -> bool {
    self.count != before.count && self.maybe_key == Some(key)
  }

  fn note(&mut self, maybe_key: Option<MediaKey>) {
    self.count += 1;
    self.maybe_key = maybe_key;
  }
}

/// The `<audio>` element and the listeners it needs kept alive.
struct Element {
  audio: web_sys::HtmlMediaElement,
  _listeners: Vec<Closure<dyn Fn()>>,
}

impl Parts {
  pub fn new() -> Self {
    Self {
      track: RwSignal::new(None),
      phase: RwSignal::new(AudioPhase::Paused),
      position: RwSignal::new(0.0),
      duration: RwSignal::new(f64::NAN),
      volume: RwSignal::new(1.0),
      is_muted: RwSignal::new(false),
      generation: StoredValue::new(0),
      maybe_request: StoredValue::new(None),
      has_tried_decoding: StoredValue::new(false),
      shown: StoredValue::new(HashMap::new()),
      ends: RwSignal::new(Ends::default()),
      element: StoredValue::new_local(None),
      url: StoredValue::new_local(None),
    }
  }

  /// Where the player stands with `key`; `None` while it holds another attachment or none.
  pub fn phase_of(self, key: MediaKey) -> Option<AudioPhase> {
    (self.track.get() == Some(key)).then(|| self.phase.get())
  }

  pub fn position(self) -> f64 {
    self.position.get()
  }

  pub fn duration(self) -> f64 {
    self.duration.get()
  }

  pub fn volume(self) -> f64 {
    self.volume.get()
  }

  pub fn is_muted(self) -> bool {
    self.is_muted.get()
  }

  /// Play, or pause, the attachment of a card. A new attachment stops the one before and loads;
  /// a failed download is tried again.
  pub fn press(self, request: AudioRequest, source: AudioSource) {
    let is_current = self.track.try_get_untracked().flatten() == Some(request.key);
    let phase = self.phase.try_get_untracked().unwrap_or(AudioPhase::Paused);
    match phase {
      AudioPhase::Playing if is_current => self.pause(),
      AudioPhase::Paused if is_current => self.resume(),
      AudioPhase::Loading | AudioPhase::Failed(AudioFailure::Unplayable) if is_current => {},
      _ => self.load(request, source),
    }
  }

  pub fn pause(self) {
    if let Some(audio) = self.audio() {
      drop(audio.pause());
    }
  }

  /// Lets go of the attachment: playback ends, the URL is revoked, a load under way is dropped.
  pub fn stop(self) {
    self.generation.try_update_value(|generation| *generation += 1);
    if let Some(audio) = self.audio() {
      drop(audio.pause());
      // Without a source the element lets go of the blob; `load` resets it.
      media_source::clear(&audio);
    }
    self.url.try_set_value(None);
    self.track.try_set(None);
    self.phase.try_set(AudioPhase::Paused);
    self.position.try_set(0.0);
    self.duration.try_set(f64::NAN);
  }

  /// A key pressed on a card's player, or one of its buttons.
  pub fn run(self, command: PlayerCommand) {
    let Some(audio) = self.audio() else {
      return;
    };
    if command.moves_position() {
      self.attach(&audio);
    }
    match command {
      PlayerCommand::TogglePlay if audio.paused() => self.resume(),
      PlayerCommand::TogglePlay => self.pause(),
      PlayerCommand::SeekBy(seconds) => {
        audio.set_current_time(seek_target(audio.current_time(), seconds, audio.duration()));
      },
      PlayerCommand::SeekToStart => audio.set_current_time(0.0),
      PlayerCommand::SeekToEnd => {
        let duration = audio.duration();
        if duration.is_finite() {
          audio.set_current_time(duration);
        }
      },
      PlayerCommand::SeekToTenth(tenths) => {
        if let Some(target) = tenth_target(tenths, audio.duration()) {
          audio.set_current_time(target);
        }
      },
      PlayerCommand::VolumeBy(delta) => self.set_volume(volume_target(audio.volume(), delta)),
      // Unmuted at zero volume would still be silent.
      PlayerCommand::ToggleMute if audio.muted() && audio.volume() == 0.0 => self.set_volume(UNMUTED_VOLUME),
      PlayerCommand::ToggleMute => audio.set_muted(!audio.muted()),
      // Nothing to show full screen, and no frames to step through.
      PlayerCommand::ToggleFullscreen | PlayerCommand::StepFrame(_) => {},
    }
  }

  pub fn seek_to(self, seconds: f64) {
    if let Some(audio) = self.audio() {
      self.attach(&audio);
      audio.set_current_time(seconds);
    }
  }

  /// Sets the volume; turning it up unmutes.
  pub fn set_volume(self, level: f64) {
    if let Some(audio) = self.audio() {
      audio.set_volume(level);
      audio.set_muted(level == 0.0);
    }
  }

  /// Plays `key` at `rate` from now on, if the player holds it.
  pub fn set_rate(self, key: MediaKey, rate: f64) {
    if self.track.try_get_untracked().flatten() != Some(key) {
      return;
    }
    self.maybe_request.try_update_value(|maybe_request| {
      if let Some(request) = maybe_request {
        request.rate = rate;
      }
    });
    if let Some(audio) = self.audio() {
      apply_rate(&audio, rate);
    }
  }

  /// A card of `key` is on screen until the current scope ends. Once no card shows the attachment
  /// the player holds (its row left the list, the message was deleted, the conversation closed),
  /// the player stops and frees the file. A row drawn anew drops its old card and makes a new one
  /// in the same turn, so the count is checked after it.
  pub fn show(self, key: MediaKey) {
    self
      .shown
      .update_value(|shown| *shown.entry(key).or_default() += 1);
    on_cleanup(move || {
      self.shown.try_update_value(|shown| {
        if let Some(count) = shown.get_mut(&key) {
          *count = count.saturating_sub(1);
          if *count == 0 {
            shown.remove(&key);
          }
        }
      });
      set_timeout(
        move || {
          let is_shown = self
            .shown
            .try_with_value(|shown| shown.contains_key(&key))
            .unwrap_or(false);
          if !is_shown && self.track.try_get_untracked().flatten() == Some(key) {
            self.stop();
          }
        },
        Duration::ZERO,
      );
    });
  }

  /// Waits for the audio (an attachment is downloaded and decrypted), then plays it.
  fn load(self, request: AudioRequest, source: AudioSource) {
    self.stop();
    let Some(audio) = self.audio_or_make() else {
      self.track.try_set(Some(request.key));
      self.phase.try_set(AudioPhase::Failed(AudioFailure::Unplayable));
      return;
    };
    // Inside the press: WebKit lets an element play later without a new gesture once it was
    // loaded during one.
    audio.load();
    let generation = self.generation.try_get_value().unwrap_or_default();
    self.track.try_set(Some(request.key));
    self.phase.try_set(AudioPhase::Loading);
    self.maybe_request.try_set_value(Some(request));
    self.has_tried_decoding.try_set_value(false);
    let AudioRequest {
      conversation, rate, ..
    } = request;
    spawn_local(async move {
      let result = source.await;
      // Stopped, or another attachment pressed, in the meantime.
      if self.generation.try_get_value() != Some(generation) {
        return;
      }
      match result {
        Ok(url) => {
          audio.set_src(url.as_str());
          apply_rate(&audio, rate);
          self.url.try_set_value(Some(url));
          self.phase.try_set(AudioPhase::Paused);
          self.resume();
        },
        Err(error) => {
          tracing::debug!(%error, conversation_id = %conversation, "audio not loaded");
          let failure = match error {
            FetchError::Unavailable(_) => AudioFailure::Unavailable,
            FetchError::Undecodable(_) => AudioFailure::Unplayable,
          };
          self.phase.try_set(AudioPhase::Failed(failure));
        },
      }
    });
  }

  /// Starts playing what is loaded. A refused start (no user gesture any more after a long
  /// download) leaves it paused for the next press; a format the webview can't play fails.
  fn resume(self) {
    let Some(audio) = self.audio() else {
      return;
    };
    self.attach(&audio);
    let Ok(started) = audio.play() else {
      return;
    };
    let generation = self.generation.try_get_value().unwrap_or_default();
    spawn_local(async move {
      let Err(error) = wasm_bindgen_futures::JsFuture::from(started).await else {
        return;
      };
      let name = js_sys::Reflect::get(&error, &"name".into())
        .ok()
        .and_then(|name| name.as_string())
        .unwrap_or_default();
      tracing::debug!(%name, "audio did not start");
      if name == "NotSupportedError" && self.generation.try_get_value() == Some(generation) {
        self.fail_unplayable();
      }
    });
  }

  /// The webview can't play the file: a voice message is decoded by the desktop app's shell once;
  /// otherwise it is let go, the card says so and offers the download.
  fn fail_unplayable(self) {
    let maybe_request = self.maybe_request.try_get_value().flatten();
    let has_tried = self.has_tried_decoding.try_get_value().unwrap_or(true);
    if let Some(request) = maybe_request
      && request.is_voice
      && !has_tried
      && crate::auth::tauri::is_available()
    {
      self.has_tried_decoding.try_set_value(true);
      self.play_decoded(request);
      return;
    }
    self.give_up_unplayable();
  }

  /// Plays the shell's WAV of a voice message instead of its Opus.
  fn play_decoded(self, request: AudioRequest) {
    let generation = self.generation.try_get_value().unwrap_or_default();
    self.phase.try_set(AudioPhase::Loading);
    spawn_local(async move {
      let result = decoded_wav(request.conversation, request.key).await;
      if self.generation.try_get_value() != Some(generation) {
        return;
      }
      let Some(audio) = self.audio() else {
        return;
      };
      match result {
        Ok(url) => {
          audio.set_src(url.as_str());
          let rate = self
            .maybe_request
            .try_get_value()
            .flatten()
            .map_or(request.rate, |current| current.rate);
          apply_rate(&audio, rate);
          self.url.try_set_value(Some(url));
          self.phase.try_set(AudioPhase::Paused);
          self.resume();
        },
        Err(error) => {
          tracing::debug!(%error, conversation_id = %request.conversation, "voice message not decoded");
          self.give_up_unplayable();
        },
      }
    });
  }

  fn give_up_unplayable(self) {
    if let Some(audio) = self.audio() {
      drop(audio.remove_attribute("src"));
      audio.load();
    }
    self.url.try_set_value(None);
    self.phase.try_set(AudioPhase::Failed(AudioFailure::Unplayable));
  }

  fn audio(self) -> Option<web_sys::HtmlMediaElement> {
    self
      .element
      .try_with_value(|maybe_element| maybe_element.as_ref().map(|element| element.audio.clone()))
      .flatten()
  }

  fn audio_or_make(self) -> Option<web_sys::HtmlMediaElement> {
    if let Some(audio) = self.audio() {
      return Some(audio);
    }
    let element = Element::new(self)?;
    let audio = element.audio.clone();
    self.element.try_set_value(Some(element));
    Some(audio)
  }

  /// Lets go of the source of a paused or finished element, so the webview doesn't keep a player
  /// for it (#2488). The position and the duration stay in the signals; the URL stays held.
  fn detach(self, audio: &web_sys::HtmlMediaElement) {
    if self.url.try_with_value(Option::is_none).unwrap_or(true) {
      return;
    }
    media_source::release(audio);
  }

  /// Puts the held file back on a detached element, at the position the player stood at (the start
  /// after a finished play).
  fn attach(self, audio: &web_sys::HtmlMediaElement) {
    if !media_source::is_released(audio) {
      return;
    }
    media_source::restore(audio);
    if let Some(request) = self.maybe_request.try_get_value().flatten() {
      apply_rate(audio, request.rate);
    }
  }

  /// What the element reports, into the signals. It may report after its attachment was let go.
  fn on_event(self, event: &str, audio: &web_sys::HtmlMediaElement) {
    // A detached element reports its reset (no duration, position zero): not the player's state.
    if media_source::is_released(audio) {
      return;
    }
    let phase = self.phase.try_get_untracked().unwrap_or(AudioPhase::Paused);
    match event {
      "play" if phase == AudioPhase::Paused => drop(self.phase.try_set(AudioPhase::Playing)),
      "pause" | "ended" if phase == AudioPhase::Playing => {
        // Read before the source goes; at its end the element pauses first, then says it ended.
        let has_ended = audio.ended();
        self.position.try_set(audio.current_time());
        self.phase.try_set(AudioPhase::Paused);
        self.detach(audio);
        if has_ended {
          let maybe_key = self.track.try_get_untracked().flatten();
          self.ends.try_update(|ends| ends.note(maybe_key));
        }
      },
      "timeupdate" => drop(self.position.try_set(audio.current_time())),
      "durationchange" | "loadedmetadata" => drop(self.duration.try_set(audio.duration())),
      "volumechange" => {
        self.volume.try_set(audio.volume());
        self.is_muted.try_set(audio.muted());
      },
      // A source the element can't play; an element without one reports nothing.
      "error" if phase.is_loaded() => self.fail_unplayable(),
      _ => {},
    }
  }
}

impl AudioPlayer {
  pub fn new() -> Self {
    Self(StoredValue::new(Parts::new()))
  }

  /// Where the player stands with `key`; `None` while it holds another attachment or none.
  pub fn phase_of(self, key: MediaKey) -> Option<AudioPhase> {
    self.parts()?.phase_of(key)
  }

  /// Seconds played.
  pub fn position(self) -> f64 {
    self.parts().map_or(0.0, Parts::position)
  }

  /// Seconds; NaN while unknown.
  pub fn duration(self) -> f64 {
    self.parts().map_or(f64::NAN, Parts::duration)
  }

  pub fn volume(self) -> f64 {
    self.parts().map_or(1.0, Parts::volume)
  }

  pub fn is_muted(self) -> bool {
    self.parts().is_some_and(Parts::is_muted)
  }

  /// Play, or pause, the attachment of a card. A new attachment stops the one before and loads;
  /// a failed download is tried again.
  pub fn press(self, request: AudioRequest) {
    let AudioRequest {
      conversation,
      key,
      format,
      ..
    } = request;
    self.press_from(request, async move { fetch(conversation, key, format).await });
  }

  /// [`Self::press`] for audio that is no attachment: `source` makes its URL when it is needed (a
  /// voice message before it is sent).
  pub fn press_from(
    self,
    request: AudioRequest,
    source: impl Future<Output = Result<ObjectUrl, FetchError>> + 'static,
  ) {
    if let Some(parts) = self.parts() {
      parts.press(request, Box::pin(source));
    }
  }

  /// What last played to its end, and how many did.
  pub fn ends(self) -> Ends {
    self.parts().map_or_else(Ends::default, |parts| parts.ends.get())
  }

  /// Whether a card of `key` is on screen.
  pub fn is_shown(self, key: MediaKey) -> bool {
    self.parts().is_some_and(|parts| {
      parts
        .shown
        .try_with_value(|shown| shown.contains_key(&key))
        .unwrap_or(false)
    })
  }

  pub fn pause(self) {
    if let Some(parts) = self.parts() {
      parts.pause();
    }
  }

  /// Lets go of the attachment: playback ends, the URL is revoked, a load under way is dropped.
  pub fn stop(self) {
    if let Some(parts) = self.parts() {
      parts.stop();
    }
  }

  /// A key pressed on a card's player, or one of its buttons.
  pub fn run(self, command: PlayerCommand) {
    if let Some(parts) = self.parts() {
      parts.run(command);
    }
  }

  pub fn seek_to(self, seconds: f64) {
    if let Some(parts) = self.parts() {
      parts.seek_to(seconds);
    }
  }

  /// Sets the volume; turning it up unmutes.
  pub fn set_volume(self, level: f64) {
    if let Some(parts) = self.parts() {
      parts.set_volume(level);
    }
  }

  /// Plays `key` at `rate` from now on, if the player holds it.
  pub fn set_rate(self, key: MediaKey, rate: f64) {
    if let Some(parts) = self.parts() {
      parts.set_rate(key, rate);
    }
  }

  /// A card of `key` is on screen until the current scope ends; see [`Parts::show`].
  pub fn show(self, key: MediaKey) {
    if let Some(parts) = self.parts() {
      parts.show(key);
    }
  }

  fn parts(self) -> Option<Parts> {
    self.0.try_get_value()
  }
}

impl Default for AudioPlayer {
  fn default() -> Self {
    Self::new()
  }
}

impl Element {
  /// The `<audio>` element, not in the page; `None` where the browser refuses.
  fn new(player: Parts) -> Option<Self> {
    let document = web_sys::window()?.document()?;
    let audio = document
      .create_element("audio")
      .ok()?
      .dyn_into::<web_sys::HtmlMediaElement>()
      .ok()?;
    audio.set_preload("auto");
    let mut listeners = Vec::new();
    let events = [
      "play",
      "pause",
      "ended",
      "timeupdate",
      "durationchange",
      "loadedmetadata",
      "volumechange",
      "error",
    ];
    for event in events {
      let target = audio.clone();
      let listener = Closure::<dyn Fn()>::new(move || player.on_event(event, &target));
      drop(audio.add_event_listener_with_callback(event, listener.as_ref().unchecked_ref()));
      listeners.push(listener);
    }
    // The desktop app hidden to the tray (or minimized) doesn't play on unseen.
    if crate::auth::tauri::is_available() {
      let target = audio.clone();
      let listener = Closure::<dyn Fn()>::new(move || {
        if !crate::reactive::is_document_visible() {
          drop(target.pause());
        }
      });
      drop(document.add_event_listener_with_callback("visibilitychange", listener.as_ref().unchecked_ref()));
      listeners.push(listener);
    }
    Some(Self {
      audio,
      _listeners: listeners,
    })
  }
}

/// Stops the player when the main view changes (another conversation, search, settings pages):
/// what plays belongs to the conversation that was open.
pub fn stop_when_leaving(state: AppState) {
  Effect::new(move |maybe_before: Option<MainView>| {
    let view = state.view.get();
    if maybe_before.is_some_and(|before| before != view) {
      state.audio.stop();
    }
    view
  });
}

/// Sets the rate, also as the default a new source starts with.
fn apply_rate(audio: &web_sys::HtmlMediaElement, rate: f64) {
  audio.set_default_playback_rate(rate);
  audio.set_playback_rate(rate);
}

/// A voice message decoded to WAV by the desktop app's shell, as a URL.
async fn decoded_wav(conversation: ConversationId, key: MediaKey) -> Result<ObjectUrl, String> {
  let args = serde_json::json!({
    "conversation": conversation,
    "message": key.message,
    "file_id": key.attachment.to_string(),
  });
  shell_wav("voice_playback_prepare", args).await
}

/// The WAV the desktop app's shell decodes on `command`, as a URL.
pub async fn shell_wav(command: &'static str, args: serde_json::Value) -> Result<ObjectUrl, String> {
  #[derive(serde::Deserialize)]
  struct Decoded {
    token: String,
    size_bytes: u64,
  }
  let decoded = crate::auth::tauri::call::<Decoded>(command, &args).await?;
  let read = read_decoded(&decoded.token, decoded.size_bytes).await;
  let release = serde_json::json!({ "token": decoded.token });
  if let Err(error) = crate::auth::tauri::call::<()>("voice_playback_release", &release).await {
    tracing::debug!(%error, "a decoded voice message was not deleted");
  }
  let parts = read?;
  let bag = web_sys::BlobPropertyBag::new();
  bag.set_type("audio/wav");
  let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &bag)
    .map_err(|_| "the decoded voice message could not be put together".to_owned())?;
  ObjectUrl::from_blob(&blob).ok_or_else(|| "no URL for the decoded voice message".to_owned())
}

/// Reads a decoded voice message from the shell in parts (no single huge IPC message).
async fn read_decoded(token: &str, size_bytes: u64) -> Result<js_sys::Array, String> {
  let parts = js_sys::Array::new();
  let mut offset = 0u64;
  while offset < size_bytes {
    let args = serde_json::json!({ "token": token, "offset": offset });
    let js_args =
      js_sys::JSON::parse(&args.to_string()).map_err(|_| "could not encode the arguments".to_owned())?;
    let answer = crate::auth::tauri::invoke("voice_playback_read", js_args)
      .await
      .map_err(|error| error.to_string())?;
    if !answer.is_instance_of::<js_sys::ArrayBuffer>() {
      return Err("unreadable answer of voice_playback_read".to_owned());
    }
    let chunk = js_sys::Uint8Array::new(&answer);
    if chunk.length() == 0 {
      break;
    }
    offset += u64::from(chunk.length());
    parts.push(&chunk);
  }
  Ok(parts)
}

/// The decrypted file as a URL of its audio type.
async fn fetch(
  conversation: ConversationId,
  key: MediaKey,
  format: AudioFormat,
) -> Result<ObjectUrl, FetchError> {
  let bytes = fetch_decrypted(
    conversation,
    key.message,
    key.attachment.to_string(),
    AttachmentPriority::Now,
  )
  .await?;
  url_for(&bytes, format.blob_type().unwrap_or_default(), None).await
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn an_end_counts_for_what_ended_and_only_once() {
    let [first, second] = [1, 2].map(|message| MediaKey {
      message: crate::model::id_from_raw(message),
      attachment: crate::model::id_from_raw(message),
    });
    let before = Ends::default();
    let mut ends = before;
    ends.note(Some(first));
    assert!(ends.is_new_end_of(first, before));
    assert!(
      !ends.is_new_end_of(second, before),
      "the one it starts did not end"
    );
    assert!(!ends.is_new_end_of(first, ends));
    let after_first = ends;
    ends.note(Some(first));
    assert!(ends.is_new_end_of(first, after_first), "played again");
  }
}
