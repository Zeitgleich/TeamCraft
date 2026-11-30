//! Tauri commands for calls. Errors cross as plain text, like the core's commands.

use std::sync::Arc;

use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, State};
use teamcraft_client_api::calls::{BackgroundEffect as UiBackgroundEffect, MediaDevices, OrgBackgrounds};
use teamcraft_client_api::remote::{CallAction, CallActionAnswer, CallSnapshot};
use teamcraft_client_api::remote::{ChatAnswer, ChatQuery};
use teamcraft_client_api::video_stats::VideoStatsReport;
use teamcraft_media::effects::BackgroundImage;
use teamcraft_media::video::ScreenProfile;
use teamcraft_proto::MediaStreamId;

use super::{CallHost, ChannelId, CoreJoinTickets, push_to_talk, video};
use crate::core::commands::{CommandError, CoreHost};

#[tauri::command(rename_all = "snake_case")]
pub fn call_snapshot(calls: State<'_, Arc<CallHost>>) -> CallSnapshot {
  calls.page_snapshot()
}

/// Decrypts the finished call recording into the core's upload staging folder (e2ee.md §8.3);
/// returns the path the message names. The core uploads it encrypted and empties the folder.
#[tauri::command(rename_all = "snake_case")]
pub async fn call_recording_stage(
  host: State<'_, CoreHost>,
  calls: State<'_, Arc<CallHost>>,
) -> Result<String, CommandError> {
  let staging = host.current()?.staging_dir().to_path_buf();
  let path = calls.stage_recording(&staging).await?;
  Ok(path.to_string_lossy().into_owned())
}

/// "Save as file…" on the finished call recording (#2116): asks where to save it in the system's
/// save dialog, then writes an unencrypted copy there (the page warned about that). Answers
/// `false` when the user cancelled the dialog. The verified policy decides, not the page: an
/// organization that forbids local files gets none. The take stays, to post or delete.
#[tauri::command(rename_all = "snake_case")]
pub async fn call_recording_save(
  window: tauri::WebviewWindow,
  host: State<'_, CoreHost>,
  calls: State<'_, Arc<CallHost>>,
  file_name: String,
) -> Result<bool, CommandError> {
  if !host.current()?.call_recording_allows_files().await? {
    return Err(CommandError::from(
      teamcraft_client_api::failure::ActionFailure::other(
        "your organization's policy doesn't allow saving recordings as files",
      )
      .to_wire(),
    ));
  }
  let maybe_target = crate::core::commands::ask_save_path(&window, &file_name)
    .await
    .map_err(|error| CommandError::from(error.to_string()))?;
  let Some(target) = maybe_target else {
    return Ok(false);
  };
  // Never the path: it names the file.
  tracing::info!("saving the call recording to the picked place");
  calls.save_recording(target).await?;
  Ok(true)
}

/// Lists microphones and speakers again; the snapshot keeps the result.
#[tauri::command(rename_all = "snake_case")]
pub async fn call_media_devices(calls: State<'_, Arc<CallHost>>) -> Result<MediaDevices, CommandError> {
  Ok(calls.refresh_devices().await?)
}

/// Streams another device's video track to the webview through `frames`, one binary message
/// per frame (format: `calls::video::video_message`): H.264 for WebCodecs, or with `prefer_jpeg`
/// JPEG images for webviews without it.
#[tauri::command(rename_all = "snake_case")]
pub async fn call_watch_video(
  calls: State<'_, Arc<CallHost>>,
  stream_id: MediaStreamId,
  maybe_max_layer: Option<u8>,
  prefer_jpeg: bool,
  frames: Channel,
) -> Result<(), CommandError> {
  let channel = ChannelId(frames.id());
  let send = move |message| match frames.send(InvokeResponseBody::Raw(message)) {
    Ok(()) => true,
    Err(error) => {
      tracing::debug!(%error, "video frame not delivered to the webview");
      false
    },
  };
  let sink = if prefer_jpeg {
    calls.ensure_video_codec().await?;
    let host = Arc::clone(calls.inner());
    // Called on the transcoder's thread: the request goes through the call's control queue.
    let keyframe_needed = move || {
      let host = Arc::clone(&host);
      tauri::async_runtime::spawn(async move { host.request_keyframe(stream_id).await });
    };
    video::jpeg_sink(send, keyframe_needed)
  } else {
    video::h264_sink(send)
  };
  calls.watch_video(stream_id, channel, maybe_max_layer, sink).await;
  Ok(())
}

/// Streams the own camera's capture (with background effects) to the webview's self
/// view through `frames`: JPEG images in the format of `call_watch_video`, sized by
/// `call_size_camera`.
#[tauri::command(rename_all = "snake_case")]
pub fn call_watch_camera(calls: State<'_, Arc<CallHost>>, frames: Channel) {
  let channel = ChannelId(frames.id());
  calls.watch_camera(channel, move |message| {
    match frames.send(InvokeResponseBody::Raw(message)) {
      Ok(()) => true,
      Err(error) => {
        tracing::debug!(%error, "self view image not delivered to the webview");
        false
      },
    }
  });
}

/// Stops the self view; `channel` is the id of the `frames` channel it was started with.
#[tauri::command(rename_all = "snake_case")]
pub fn call_unwatch_camera(calls: State<'_, Arc<CallHost>>, channel: u32) {
  calls.unwatch_camera(ChannelId(channel));
}

/// Streams what the own screen share sends to the webview's preview through `frames` (#1175):
/// small JPEG images in the format of `call_watch_video`.
#[tauri::command(rename_all = "snake_case")]
pub fn call_watch_screen(calls: State<'_, Arc<CallHost>>, frames: Channel) {
  let channel = ChannelId(frames.id());
  calls.watch_screen(channel, move |message| {
    match frames.send(InvokeResponseBody::Raw(message)) {
      Ok(()) => true,
      Err(error) => {
        tracing::debug!(%error, "share preview image not delivered to the webview");
        false
      },
    }
  });
}

/// Stops the share's preview; `channel` is the id of the `frames` channel it was started with.
#[tauri::command(rename_all = "snake_case")]
pub fn call_unwatch_screen(calls: State<'_, Arc<CallHost>>, channel: u32) {
  calls.unwatch_screen(ChannelId(channel));
}

/// The size the webview draws the self view in, in device pixels (the tile's size times the
/// display's scale): the images of `call_watch_camera` are made just large enough to cover it.
#[tauri::command(rename_all = "snake_case")]
pub fn call_size_camera(calls: State<'_, Arc<CallHost>>, width: u32, height: u32) {
  calls.size_camera(width, height);
}

/// The size the webview shows a watched track in, in device pixels (the tile's size times the
/// display's scale): while the viewer leaves the quality to the call, it receives the smallest
/// layer that covers it (#967).
#[tauri::command(rename_all = "snake_case")]
pub async fn call_size_video(
  calls: State<'_, Arc<CallHost>>,
  stream_id: MediaStreamId,
  width: u32,
  height: u32,
) -> Result<(), CommandError> {
  calls.size_video(stream_id, width, height).await;
  Ok(())
}

/// Sends the pre-join check's microphone level (0.0 to 1.0) through `levels`, about ten times a
/// second while the check measures (#442).
#[tauri::command(rename_all = "snake_case")]
pub fn call_watch_level(calls: State<'_, Arc<CallHost>>, levels: Channel<f32>) {
  let channel = ChannelId(levels.id());
  calls.watch_level(channel, move |level| match levels.send(level) {
    Ok(()) => true,
    Err(error) => {
      tracing::debug!(%error, "microphone level not delivered to the webview");
      false
    },
  });
}

/// Stops the level; `channel` is the id of the `levels` channel it was started with.
#[tauri::command(rename_all = "snake_case")]
pub fn call_unwatch_level(calls: State<'_, Arc<CallHost>>, channel: u32) {
  calls.unwatch_level(ChannelId(channel));
}

#[tauri::command(rename_all = "snake_case")]
pub async fn call_unwatch_video(
  calls: State<'_, Arc<CallHost>>,
  stream_id: MediaStreamId,
  channel: u32,
) -> Result<(), CommandError> {
  calls.unwatch_video(stream_id, ChannelId(channel)).await;
  Ok(())
}

/// The webview's decoder of a watched track failed: the call asks for a keyframe (at most once
/// a second) and drops the track's deltas until it comes.
#[tauri::command(rename_all = "snake_case")]
pub async fn call_request_keyframe(
  calls: State<'_, Arc<CallHost>>,
  stream_id: MediaStreamId,
) -> Result<(), CommandError> {
  calls.request_keyframe(stream_id).await;
  Ok(())
}

/// The webview's decoder of a watched track has `queued` frames waiting (#1775): the call asks
/// for a lower layer while decoders here fall behind. `channel` is the id of the watch's `frames`
/// channel.
#[tauri::command(rename_all = "snake_case")]
pub fn call_video_decode_queue(
  calls: State<'_, Arc<CallHost>>,
  stream_id: MediaStreamId,
  channel: u32,
  queued: u32,
) {
  calls.set_video_decode_queue(stream_id, ChannelId(channel), queued);
}

/// What the active call's video does (stats for nerds, #938): the counters of every own and
/// received track, the encoders and the round trip; `None` outside a call.
#[tauri::command(rename_all = "snake_case")]
pub async fn call_video_stats(
  calls: State<'_, Arc<CallHost>>,
) -> Result<Option<VideoStatsReport>, CommandError> {
  Ok(calls.video_stats().await)
}

/// Applies `requested` as far as the organization's rule allows (admin.md §3.5) and loads the
/// picture it needs: the user's own (decrypted) or the organization's (hash-checked).
async fn apply_background(
  core: &CoreHost,
  calls: &CallHost,
  requested: UiBackgroundEffect,
) -> Result<(), String> {
  let org = org_backgrounds(core).await;
  let effect = org.effective(requested);
  match load_background_picture(core, effect).await {
    Ok(maybe_image) => {
      calls.set_background_effect(effect, maybe_image, org.is_required());
      Ok(())
    },
    // A required picture that can't be fetched or doesn't match the signed hash: hide the room
    // anyway (strong blur, or the camera goes off) rather than send it.
    Err(error) if org.is_required() => {
      calls.fail_closed_background().await;
      Err(error)
    },
    Err(error) => Err(error),
  }
}

/// Turns the camera on behind the current background choice under the current rule (it may have
/// changed since the choice was made).
async fn start_camera(core: &CoreHost, calls: &CallHost) -> Result<(), String> {
  let current = calls
    .snapshot()
    .maybe_active
    .map(|active| active.background)
    .unwrap_or_default();
  apply_background(core, calls, current).await?;
  calls.set_camera(true).await
}

/// Opens the system's video effects panel (macOS 14+: Portrait, background replacement, Studio
/// Light), where the user turns them off; AppKit wants it on the main thread.
#[cfg(target_os = "macos")]
fn open_system_video_effects(app: &AppHandle) -> Result<(), String> {
  use avcapture::{CaptureDevice, CaptureSystemUserInterface};

  app
    .run_on_main_thread(|| {
      if let Err(error) = CaptureDevice::show_system_user_interface(CaptureSystemUserInterface::VideoEffects)
      {
        tracing::warn!(%error, "the video effects panel did not open");
      }
    })
    .map_err(|error| error.to_string())
}

/// Other systems have no video effects of their own.
#[cfg(not(target_os = "macos"))]
fn open_system_video_effects(_app: &AppHandle) -> Result<(), String> {
  Ok(())
}

/// The decoded picture `effect` needs, if any.
async fn load_background_picture(
  core: &CoreHost,
  effect: UiBackgroundEffect,
) -> Result<Option<Arc<BackgroundImage>>, String> {
  let picture = match effect {
    UiBackgroundEffect::Custom(id) => core.current()?.background_picture(id).await?,
    UiBackgroundEffect::Org(id) => core.current()?.org_background_picture(id).await?,
    _ => return Ok(None),
  };
  tauri::async_runtime::spawn_blocking(move || video::decode_background(&picture))
    .await
    .map_err(|error| error.to_string())?
    .map(Some)
}

/// The organization's backgrounds and rule from the verified policy; without a running core
/// nothing is known, and nothing is restricted.
async fn org_backgrounds(core: &CoreHost) -> OrgBackgrounds {
  let Ok(runtime) = core.current() else {
    return OrgBackgrounds::default();
  };
  match runtime.query(ChatQuery::OrgBackgrounds).await {
    Ok(ChatAnswer::OrgBackgrounds { backgrounds }) => backgrounds,
    _ => OrgBackgrounds::default(),
  }
}

/// A small JPEG of a preset or one of the user's own backgrounds, for the picker.
#[tauri::command(rename_all = "snake_case")]
pub async fn call_background_preview(
  core: State<'_, CoreHost>,
  effect: UiBackgroundEffect,
  width: u32,
  height: u32,
) -> Result<tauri::ipc::Response, CommandError> {
  let maybe_picture = match effect {
    UiBackgroundEffect::Custom(id) => Some(core.current()?.background_picture(id).await?),
    UiBackgroundEffect::Org(id) => Some(core.current()?.org_background_picture(id).await?),
    _ => None,
  };
  let (width, height) = (width.clamp(16, 640), height.clamp(16, 360));
  let jpeg = tauri::async_runtime::spawn_blocking(move || {
    video::background_preview(effect, maybe_picture.as_deref(), width, height)
  })
  .await
  .map_err(|error| error.to_string())??;
  Ok(tauri::ipc::Response::new(jpeg))
}

#[tauri::command(rename_all = "snake_case")]
pub async fn call_action(
  app: AppHandle,
  core: State<'_, CoreHost>,
  calls: State<'_, Arc<CallHost>>,
  action: CallAction,
) -> Result<CallActionAnswer, CommandError> {
  match action {
    CallAction::Join {
      request,
      is_muted,
      is_camera_on,
      video_decoders,
    } => {
      let runtime = core.current()?;
      let preparation = runtime.prepare_call(request.conversation).await?;
      let tickets = Arc::new(CoreJoinTickets::new(runtime, request.conversation));
      calls
        .join(request, is_muted, &video_decoders, preparation, tickets)
        .await?;
      // The camera starts with the call (#453). One that can't start leaves the call running; the
      // answer says why.
      if is_camera_on {
        return Ok(start_camera(&core, &calls).await.err());
      }
    },
    CallAction::Leave => calls.leave().await,
    CallAction::Decline { conversation } => calls.decline(conversation),
    CallAction::SetMuted { is_muted } => calls.set_muted(is_muted).await,
    CallAction::SetDeafened { is_deafened } => calls.set_deafened(is_deafened).await,
    CallAction::MoveHere => calls.move_here().await,
    CallAction::SendReaction { reaction } => calls.send_reaction(reaction).await,
    CallAction::SetHandRaised { is_raised } => calls.set_hand_raised(is_raised).await,
    CallAction::SelectMicrophone { maybe_device } => calls.select_microphone(maybe_device).await?,
    CallAction::SelectSpeakers { maybe_device } => calls.select_speakers(maybe_device).await?,
    CallAction::SetCamera { is_on: true } => start_camera(&core, &calls).await?,
    CallAction::SetCamera { is_on: false } => calls.set_camera(false).await?,
    CallAction::SelectCamera { maybe_device } => calls.select_camera(maybe_device).await?,
    CallAction::SetBackgroundEffect { effect } => apply_background(&core, &calls, effect).await?,
    CallAction::StartScreenShare {
      has_sound,
      content_mode,
      resolution,
    } => {
      let profile = ScreenProfile {
        mode: content_mode,
        size: resolution,
      };
      calls.start_screen_share(has_sound, profile).await?
    },
    CallAction::StopScreenShare => calls.stop_screen_share().await,
    CallAction::StartRecording { max_secs, .. } => {
      // The verified policy decides, not the page (e2ee.md §8.3): who may, and for how long.
      let Some(allowance) = core.current()?.call_recording_allowance().await? else {
        return Err(CommandError::from(
          teamcraft_client_api::failure::ActionFailure::other(
            "the policy doesn't allow this user to record calls",
          )
          .to_wire(),
        ));
      };
      // Whether to ask everybody first is the signed policy's too (#2115), never the page's.
      calls
        .start_recording(
          max_secs.min(allowance.max_secs),
          allowance.requires_consent,
          // And whether to keep a picture of the call (#2250).
          allowance.records_video,
        )
        .await?
    },
    CallAction::SetRecordingView { layout, maybe_label } => {
      calls.set_recording_view(layout, maybe_label.as_ref());
    },
    CallAction::StartRecordingNow => calls.start_recording_now().await,
    CallAction::AnswerRecording { recorder, is_allowed } => {
      calls.answer_recording(recorder, is_allowed).await
    },
    CallAction::StopRecording => calls.stop_recording().await?,
    CallAction::DiscardRecording => calls.discard_recording(),
    CallAction::SetCaptions { is_on, language } => calls.set_captions(is_on, language).await?,
    CallAction::DeleteCaptionModel => calls.delete_caption_model().await?,
    CallAction::OpenSystemVideoEffects => open_system_video_effects(&app)?,
    CallAction::SetPushToTalk {
      is_enabled,
      maybe_shortcut,
    } => {
      let current = calls.snapshot().push_to_talk;
      let shortcut = maybe_shortcut.unwrap_or(current.shortcut.clone());
      let maybe_previous = current.is_global.then_some(current.shortcut.as_str());
      let maybe_new = is_enabled.then_some(shortcut.as_str());
      let is_global = push_to_talk::register(&app, &calls, maybe_previous, maybe_new).await;
      calls.set_push_to_talk(is_enabled, shortcut, is_global).await;
    },
    CallAction::SetTalking { is_talking } => calls.set_talking(is_talking).await,
    CallAction::SetStatusSounds { sounds } => calls.set_status_sounds(sounds).await,
    CallAction::SetPresenceSounds { sounds } => calls.set_presence_sounds(sounds).await,
    CallAction::LobbyWaiting => calls.lobby_waiting().await,
    CallAction::SetRingback { tone } => calls.set_ringback(tone).await,
    CallAction::SetDirectConnections { is_allowed } => calls.set_direct_connections(is_allowed).await,
    CallAction::SetCameraQuality { quality } => calls.set_camera_quality(quality).await?,
    CallAction::SetVideoQuality { stream_id, quality } => calls.set_video_quality(stream_id, quality).await,
    CallAction::RefreshDevices => drop(calls.refresh_devices().await?),
    // The native call measures its link at the join (#1969 brings it to the pre-join screen).
    CallAction::MeasureLink { .. } => {},
    CallAction::SetPreview { preview } => {
      // The current choice under the current rule, as for the call's camera: the check shows
      // what the call would send. A failure still leaves the check running (a picture the
      // organization requires that can't load: strong blur).
      let applied = if preview.is_camera_on {
        apply_background(&core, &calls, calls.background()).await
      } else {
        Ok(())
      };
      calls.set_preview(preview).await?;
      applied?;
    },
    CallAction::TestSpeakers { maybe_device } => calls.test_speakers(maybe_device).await?,
    CallAction::Unknown => return Err(CommandError::from("unknown call action".to_owned())),
  }
  Ok(None)
}
