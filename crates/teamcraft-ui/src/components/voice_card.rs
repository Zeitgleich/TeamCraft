//! A voice message in the conversation (#204): play and pause, the sender's waveform as the
//! scrubber with the played part filled, the time, and the speed (1×, 1.5×, 2×, remembered on the
//! device). It steers the app's one player ([`crate::audio_player`]) like the audio card, so one
//! thing plays at a time and a row drawn anew keeps playing.
//!
//! The waveform and the duration come from the sender, inside the encrypted message; the file
//! itself is downloaded and decrypted on the first press, as any audio attachment.
//!
//! One the user hasn't played on any device has a dot; starting it takes the dot away everywhere.
//! Once it played to its end, the next one plays by itself (`voice::next_voice_to_play`); a pause, a
//! call or leaving the conversation ends that.

use leptos::prelude::*;
use teamcraft_client_api::actions::{FileInfo, FileTransfer, MessageExtras};
use teamcraft_client_api::model::FeedPosition;
use teamcraft_client_api::voice::{PLAY_ON_LOOKAHEAD, VoiceFollower, Waveform, next_voice_to_play};

use crate::audio::{AudioFailure, AudioFormat, AudioPhase};
use crate::audio_player::{AudioRequest, Ends};
use crate::components::attachment_menu;
use crate::components::audio_card::is_audio_card;
use crate::components::file_views::{FileActions, FileMenu, TransferRing, transfer_status};
use crate::components::icons::{Icon, IconName};
use crate::i18n::use_i18n;
use crate::lightbox::MediaKey;
use crate::model::{ConversationId, MessageId};
use crate::settings::{self, AudioLimit};
use crate::state::{AppState, SidePanel, use_app_state};
use crate::video_controls::{PlayerCommand, format_seconds};
use crate::voice_recorder::{SPEED_KEY, is_in_call};

/// Bars the card draws.
const BARS: usize = 40;
/// Seconds an arrow key moves.
const KEY_STEP_SECONDS: f64 = 5.0;

/// One voice message; see the module. `MessageFiles` only puts audio on the server here.
#[component]
pub fn VoiceCard(file: FileInfo) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let player = state.audio;
  let speed = state.voice_speed;
  let (Some(key), Some(format), Some(waveform)) = (
    MediaKey::for_file(&file),
    AudioFormat::of(&file.media_type, &file.file_name),
    file.maybe_waveform.as_deref().and_then(Waveform::checked),
  ) else {
    return ().into_any();
  };
  let heights = waveform.heights(BARS);
  let actions = FileActions::new(state, &file);
  let phase = Memo::new(move |_| player.phase_of(key));
  let conversation = file.conversation;
  let is_unplayed = Memo::new(move |_| {
    state
      .read(|backend| backend.message_extras(conversation, &[key.message]))
      .iter()
      .any(|extras| extras.message == key.message && extras.is_voice_unplayed)
  });
  Effect::new(move |_| {
    if phase.get() == Some(AudioPhase::Playing) && is_unplayed.get() {
      state.write(|backend| backend.mark_voice_played(conversation, key.message));
    }
  });
  play_on_after(state, conversation, key);
  let sent_seconds = file
    .maybe_duration_ms
    .map(|duration_ms| duration_ms as f64 / 1000.0);
  let duration = move || {
    let maybe_known = phase
      .get()
      .map(|_| player.duration())
      .filter(|known| known.is_finite() && *known > 0.0);
    maybe_known.or(sent_seconds).unwrap_or(0.0)
  };
  let position = move || match phase.get() {
    Some(_) => player.position(),
    None => 0.0,
  };
  let (done_bytes, total_bytes) = match file.transfer {
    FileTransfer::Downloading {
      done_bytes,
      total_bytes,
    } => (done_bytes, total_bytes),
    _ => (0, 0),
  };
  let status = transfer_status(&file.transfer, actions);
  let press = move || {
    // No voice message plays over a call (#204).
    if is_in_call(state) {
      return;
    }
    state.active_inline_video.set(None);
    player.press(AudioRequest {
      conversation,
      key,
      format,
      rate: speed.get_untracked().rate(),
      is_voice: true,
    });
  };
  let cycle_speed = move |_| {
    let next = speed.get_untracked().next();
    speed.set(next);
    settings::store_json(SPEED_KEY, &next);
    player.set_rate(key, next.rate());
  };
  let play_label = move || {
    let length = format_seconds(duration());
    if is_in_call(state) && phase.get() != Some(AudioPhase::Playing) {
      return i18n.t("voice-in-call-playback");
    }
    let key = match phase.get() {
      Some(AudioPhase::Playing) => "voice-pause",
      Some(AudioPhase::Loading) => "voice-loading",
      _ => "voice-play",
    };
    i18n.t_with(key, &[("length", &length)])
  };
  let time_text = move || match phase.get() {
    Some(_) => format!("{} / {}", format_seconds(position()), format_seconds(duration())),
    None => format_seconds(duration()),
  };
  let speed_label = move || i18n.t_with("voice-speed", &[("speed", speed.get().label())]);
  let failure = move || {
    match phase.get() {
    Some(AudioPhase::Failed(AudioFailure::Unplayable)) => Some(
      view! {
        <span class="file-error" role="alert">{move || i18n.t("audio-unplayable")}</span>
        <button class="link-btn" on:click=move |_| actions.download()>{move || i18n.t("file-download")}</button>
      }
      .into_any(),
    ),
    Some(AudioPhase::Failed(AudioFailure::Unavailable)) => Some(
      view! {
        <span class="file-error" role="alert">{move || i18n.t("audio-unavailable")}</span>
        <button class="link-btn" on:click=move |_| press()>{move || i18n.t("file-retry")}</button>
      }
      .into_any(),
    ),
    _ => None,
  }
  };
  let maybe_menu = attachment_menu::use_attachment_menu();
  let menu_file = StoredValue::new(file.clone());
  let on_context_menu = move |ev: web_sys::MouseEvent| {
    let is_touch = crate::viewport::is_touch_primary();
    menu_file.with_value(|file| attachment_menu::open_on_right_click(maybe_menu, &ev, file, is_touch, false));
  };
  view! {
    <div
      class="file-card voice-card"
      class:is-active=move || phase.get().is_some()
      role="group"
      aria-label=move || i18n.t_with("voice-message", &[("length", &format_seconds(duration()))])
      on:contextmenu=on_context_menu
    >
      <button
        class="audio-play"
        class:is-playing=move || phase.get() == Some(AudioPhase::Playing)
        aria-label=play_label
        aria-busy=move || (phase.get() == Some(AudioPhase::Loading)).to_string()
        disabled=move || {
          phase.get() == Some(AudioPhase::Failed(AudioFailure::Unplayable))
            || (is_in_call(state) && phase.get() != Some(AudioPhase::Playing))
        }
        on:click=move |_| press()
      >
        {move || match phase.get() {
          Some(AudioPhase::Loading) => view! { <TransferRing done_bytes=done_bytes total_bytes=total_bytes /> }.into_any(),
          Some(AudioPhase::Playing) => view! { <Icon name=IconName::Pause /> }.into_any(),
          _ => view! { <Icon name=IconName::Play /> }.into_any(),
        }}
      </button>
      <div class="voice-body">
        <VoiceWave
          key=key
          heights=heights
          duration=Signal::derive(duration)
          on_start=Callback::new(move |()| press())
        />
        <div class="voice-meta">
          <Show when=move || is_unplayed.get() fallback=|| ()>
            <span class="voice-unplayed" role="img" aria-label=move || i18n.t("voice-unplayed") title=move || i18n.t("voice-unplayed")></span>
          </Show>
          <span class="voice-time" aria-hidden="true">{time_text}</span>
          {status}
          {failure}
        </div>
      </div>
      <button class="voice-speed" aria-label=speed_label title=speed_label on:click=cycle_speed>
        {move || speed.get().label()}
      </button>
      <FileMenu actions=actions />
    </div>
  }
  .into_any()
}

/// A voice message's waveform as the scrubber: the played part is filled, a click or the arrow keys
/// move, and one that isn't loaded starts (`on_start`).
#[component]
pub fn VoiceWave(
  key: MediaKey,
  heights: Vec<f32>,
  /// Seconds, as good as known.
  duration: Signal<f64>,
  on_start: Callback<()>,
) -> impl IntoView {
  let i18n = use_i18n();
  let player = use_app_state().audio;
  let is_loaded = move || player.phase_of(key).is_some_and(AudioPhase::is_loaded);
  let position = move || match player.phase_of(key) {
    Some(_) => player.position(),
    None => 0.0,
  };
  let played = Memo::new(move |_| match duration.get() {
    total if total > 0.0 => (position() / total).clamp(0.0, 1.0),
    _ => 0.0,
  });
  let on_click = move |ev: web_sys::MouseEvent| {
    let Some(target) = ev.current_target() else {
      return;
    };
    let Ok(element) = wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(target) else {
      return;
    };
    let rect = element.get_bounding_client_rect();
    if !is_loaded() {
      on_start.run(());
    } else if rect.width() > 0.0 {
      let fraction = (f64::from(ev.client_x()) - rect.left()) / rect.width();
      player.seek_to(fraction.clamp(0.0, 1.0) * duration.get());
    }
  };
  let on_key = move |ev: web_sys::KeyboardEvent| {
    let command = match ev.key().as_str() {
      "ArrowLeft" | "ArrowDown" => PlayerCommand::SeekBy(-KEY_STEP_SECONDS),
      "ArrowRight" | "ArrowUp" => PlayerCommand::SeekBy(KEY_STEP_SECONDS),
      "Home" => PlayerCommand::SeekToStart,
      "End" => PlayerCommand::SeekToEnd,
      " " | "Enter" | "k" => PlayerCommand::TogglePlay,
      _ => return,
    };
    ev.prevent_default();
    ev.stop_propagation();
    match is_loaded() {
      true => player.run(command),
      false if command == PlayerCommand::TogglePlay => on_start.run(()),
      false => {},
    }
  };
  let position_text = move || {
    i18n.t_with(
      "video-position",
      &[
        ("current", &format_seconds(position())),
        ("total", &format_seconds(duration.get())),
      ],
    )
  };
  let count = heights.len() as f64;
  let bars = heights
    .into_iter()
    .enumerate()
    .map(|(index, height)| {
      let threshold = (index as f64 + 0.5) / count;
      let is_played = Signal::derive(move || played.get() >= threshold);
      view! {
        <span
          class="voice-bar"
          class:is-played=is_played
          style:--media-bar-height=format!("{:.0}%", 12.0 + f64::from(height) * 88.0)
        ></span>
      }
    })
    .collect_view();
  view! {
    <div
      class="voice-wave"
      role="slider"
      tabindex="0"
      aria-label=move || i18n.t("video-seek")
      aria-valuemin="0"
      aria-valuemax=move || format!("{:.0}", duration.get())
      aria-valuenow=move || format!("{:.0}", position())
      aria-valuetext=position_text
      on:click=on_click
      on:keydown=on_key
    >
      {bars}
    </div>
  }
}

/// Plays the voice message after `key` once `key` played to its end. The card of what plays is
/// always on screen (the player stops otherwise), so it is the one to carry on.
fn play_on_after(state: AppState, conversation: ConversationId, key: MediaKey) {
  let player = state.audio;
  let is_held = Memo::new(move |_| player.phase_of(key).is_some());
  // The backend answers a moment later, over several questions: asked while this one plays, not at
  // its end. A memo nobody reads looks nothing up, and tracking it alone is no read.
  let next = Memo::new(move |_| {
    is_held
      .get()
      .then(|| next_voice(state, conversation, key.message))
      .flatten()
  });
  Effect::new(move |_| next.with(|_| ()));
  Effect::new(move |maybe_before: Option<Ends>| {
    let ends = player.ends();
    let has_ended = maybe_before.is_some_and(|before| ends.is_new_end_of(key, before));
    if has_ended
      && is_held.get_untracked()
      && !untrack(|| is_in_call(state))
      && let Some(request) = next.get_untracked()
    {
      state.active_inline_video.set(None);
      player.press(request);
      if !player.is_shown(request.key) {
        state.jump_to_message(conversation, request.key.message);
      }
    }
    ends
  });
}

/// The voice message that plays by itself after `message`, in the feed or the thread it is in.
fn next_voice(state: AppState, conversation: ConversationId, message: MessageId) -> Option<AudioRequest> {
  let maybe_thread = match state.panel.get() {
    SidePanel::Thread {
      conversation: open,
      thread,
    } if open == conversation => Some(thread),
    _ => None,
  };
  let extras = state.read(|backend| {
    let after = match backend.feed_position(conversation, message) {
      FeedPosition::At(index) => backend.messages(conversation, index + 1, PLAY_ON_LOOKAHEAD),
      FeedPosition::Pending => return Vec::new(),
      FeedPosition::Absent => maybe_thread
        .map(|thread| backend.thread(conversation, thread))
        .unwrap_or_default()
        .into_iter()
        .skip_while(|reply| reply.id != message)
        .skip(1)
        .take(PLAY_ON_LOOKAHEAD)
        .collect(),
    };
    let ids: Vec<MessageId> = after.iter().map(|message| message.id).collect();
    let mut extras = backend.message_extras(conversation, &ids);
    // One without an answer yet still stands between two voice messages.
    ids
      .into_iter()
      .map(|id| match extras.iter().position(|extras| extras.message == id) {
        Some(index) => extras.swap_remove(index),
        None => MessageExtras::new(id),
      })
      .collect()
  });
  let limit = AudioLimit::load();
  let playable = |extras: &MessageExtras| {
    let file = extras
      .files
      .iter()
      .find(|file| file.is_voice() && is_audio_card(file) && limit.allows(file.size_bytes))?;
    Some(AudioRequest {
      conversation,
      key: MediaKey::for_file(file)?,
      format: AudioFormat::of(&file.media_type, &file.file_name)?,
      rate: state.voice_speed.get_untracked().rate(),
      is_voice: true,
    })
  };
  let followers: Vec<VoiceFollower> = extras
    .iter()
    .map(|extras| match playable(extras) {
      None => VoiceFollower::Other,
      Some(_) if extras.is_voice_unplayed => VoiceFollower::Unplayed,
      Some(_) => VoiceFollower::Played,
    })
    .collect();
  playable(&extras[next_voice_to_play(&followers)?])
}
