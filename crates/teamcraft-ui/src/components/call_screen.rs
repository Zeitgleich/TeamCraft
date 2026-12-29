use std::cell::Cell;

use leptos::prelude::*;

use teamcraft_client_api::meeting_hosts::{MeetingRole, tile_role};
use teamcraft_proto::VideoTrackKind;

use crate::calls::{
  CallAudioDevice, CallEndReason, CallEvent, CallKind, CallLayout, CallRequest, MediaDevice, Participant,
  ScreenContentMode, ScreenShareResolution, ScreenShareSound, selected_camera_is_rear,
};
use crate::components::add_to_call::AddPeople;
use crate::components::call_announcer::CallAnnouncer;
use crate::components::call_audio_menu::AudioMenu;
use crate::components::call_captions::{CaptionsPanel, use_captions_control};
use crate::components::call_chat::{CallChat, CallChatPanel, CallChatToast};
use crate::components::call_notetaker::{NotetakerBanner, notetaker_refusal_key, use_notetaker_in_call};
use crate::components::call_popover::CallPopover;
use crate::components::call_prejoin::call_heading;
use crate::components::call_reactions::{FloatingReactions, ReactionPicker, reaction_name};
use crate::components::call_recording::{
  RecordingBanner, RecordingConsentPrompt, RecordingIndicator, is_self_left_out, sync_recording_view,
  use_recording_control,
};
use crate::components::call_video::{
  BackgroundPicker, LiveVideo, PickerSize, VideoSource, VideoTile, can_share_screen, can_show_video,
};
use crate::components::count_badge::{BadgeTone, CountBadge};
use crate::components::icons::{Icon, IconName};
use crate::components::share_preview::OwnSharePreview;
use crate::components::share_stage::use_strip_placement;
use crate::components::tab_list::{on_radio_keys, roving_tabindex};
use crate::components::video_quality::VideoQualityMenu;
use crate::components::video_stats::{VideoStatsHub, VideoStatsOverlay};
use crate::i18n::use_i18n;
use crate::model::{User, UserId};
use crate::reactive::use_interval;
use crate::state::{Overlay, use_app_state};
use crate::video_stats::StatsTarget;

const SPEAKER_ROTATE_MS: u64 = 2400;

/// Everything a tile needs, for remote participants and for the user.
#[derive(Clone, Debug, PartialEq)]
struct TileData {
  user: User,
  participant: Option<Participant>,
}

/// The in-call screen: gallery, active speaker or shared-screen layout with the control bar.
#[component]
pub fn CallScreen(request: CallRequest) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let call = state.call;
  let conversation = Memo::new(move |_| state.read(|backend| backend.conversation(request.conversation)));
  let remote = Memo::new(move |_| {
    state.read(|backend| {
      backend
        .call_participants(request.conversation)
        .into_iter()
        .filter_map(|participant| {
          backend.user(participant.user).map(|user| TileData {
            user,
            participant: Some(participant),
          })
        })
        .collect::<Vec<_>>()
    })
  });
  // The notetaker (e2ee.md §8.2): its account comes from the verified policy, its presence from
  // who is in the call; the badge, the banner and its tile say so to everybody.
  let others =
    Memo::new(move |_| remote.with(|tiles| tiles.iter().map(|tile| tile.user.id).collect::<Vec<_>>()));
  let (notetaker, notetaker_invite) = use_notetaker_in_call(request.conversation, others);
  let recording = use_recording_control();
  // A recording with video shows what this screen shows (#2250).
  sync_recording_view(state, recording, call.layout);
  let captions = use_captions_control();
  let is_notetaker_present =
    Memo::new(move |_| notetaker.get().is_some_and(|notetaker| notetaker.is_present));
  let remote_sharer = Memo::new(move |_| {
    remote
      .get()
      .into_iter()
      .find(|tile| tile.participant.as_ref().is_some_and(|p| p.is_sharing_screen))
  });
  let host_open = RwSignal::new(false);
  // The organizer asked to hand the meeting over before leaving (#1720).
  let leave_prompt = RwSignal::new(None::<crate::components::meeting_controls::HandoverOffer>);
  let maybe_hub = use_context::<crate::meetings::MeetingsHub>();
  // The meeting this user may end for everyone (#1930): the hang-up gets its menu, else it only
  // leaves. Hosts only; ad-hoc calls have none.
  let meeting_to_end = Memo::new(move |_| {
    maybe_hub.and_then(|hub| {
      crate::components::meeting_controls::meeting_to_end(hub, request.conversation, state.me().id)
    })
  });
  let is_leave_menu_open = RwSignal::new(false);
  let is_end_asked = RwSignal::new(false);
  let (leave_menu, leave_trigger) = (
    NodeRef::<leptos::html::Div>::new(),
    NodeRef::<leptos::html::Button>::new(),
  );
  crate::components::link_menu::focus_first_item_when_open(is_leave_menu_open, leave_menu);
  // The tray's "End for everyone…" asks the same question as the hang-up menu.
  Effect::new(move |_| {
    if call.is_end_for_everyone_asked.get() {
      call.is_end_for_everyone_asked.set(false);
      is_end_asked.set(true);
    }
  });
  // Leaving: the organizer leaving with people in the lobby and nobody else to let them in is
  // asked to hand the meeting over first (#1720), from the button and the tray's "Leave call".
  let ask_to_leave = move || {
    let me = state.me().id;
    let candidates = crate::components::meeting_controls::handover_candidates(state, request.conversation);
    match maybe_hub.and_then(|hub| {
      crate::components::meeting_controls::handover_offer(hub, request.conversation, me, candidates)
    }) {
      Some(offer) => leave_prompt.set(Some(offer)),
      None => call.leave(),
    }
  };
  Effect::new(move |_| {
    if call.is_leave_asked.get() {
      call.is_leave_asked.set(false);
      ask_to_leave();
    }
  });
  // A DM's call moves into a meeting room with the added people; a meeting's organizer invites
  // them, anybody else in it hands out its link (#1141).
  let can_add_people = Memo::new(move |_| {
    maybe_hub.is_some()
      && request.kind != CallKind::Huddle
      && state.read(|backend| !backend.has_simulated_calls())
      && AddPeople::for_call(state, maybe_hub, request.conversation).is_some()
  });

  // Real calls report who is speaking; the demo rotates the active speaker among people who are not
  // muted.
  let is_real = !untrack(|| state.read(|backend| backend.has_simulated_calls()));
  let has_effects = untrack(|| state.read(|backend| backend.effects_offer().has_picker()));
  // Real video where the page shows it: others' tracks by person and kind, and the own camera once
  // the media layer sends it.
  let video_tracks = Memo::new(move |_| state.read(|backend| backend.call_video_tracks()));
  let track_of = move |user: UserId, kind: VideoTrackKind| {
    can_show_video()
      .then(|| {
        video_tracks
          .get()
          .into_iter()
          .find(|track| track.user == user && track.kind == kind)
          .map(|track| VideoSource::Remote(track.stream_id))
      })
      .flatten()
  };
  // Memos: a view that changed the same way (another backend revision) must not remount the video.
  let own_video = Memo::new(move |_| {
    let is_sending = state.read(|backend| backend.active_call().is_some_and(|active| active.is_camera_on));
    (can_show_video() && is_sending).then_some(VideoSource::OwnCamera)
  });
  let speaking = RwSignal::new(None::<UserId>);
  Effect::new(move |_| {
    if is_real {
      let loudest = state.read(|backend| {
        backend
          .active_call()
          .and_then(|active| active.active_speakers.first().copied())
      });
      // Every backend change runs this; only a new speaker may tell the stage (issue #687).
      if speaking.get_untracked() != loudest {
        speaking.set(loudest);
      }
    }
  });
  let privacy_code = Memo::new(move |_| {
    state.read(|backend| backend.active_call().and_then(|active| active.maybe_privacy_code))
  });
  let is_connecting = Memo::new(move |_| {
    is_real && !call.has_ended.get() && state.read(|backend| backend.active_call().is_none())
  });
  // Performance data: a call's setup ends when its media is secured and flows (perf.rs).
  Effect::new(move |_| {
    if is_real && state.read(|backend| backend.active_call().is_some_and(|active| active.is_secured)) {
      crate::perf::end_pending(
        crate::perf::PerfOperation::CallSetup,
        "",
        crate::perf::PerfStatus::Ok,
      );
    }
  });
  let is_reconnecting = Memo::new(move |_| {
    state.read(|backend| backend.active_call().is_some_and(|active| active.is_reconnecting))
  });
  let is_on_limited_network = Memo::new(move |_| {
    state.read(|backend| {
      backend
        .active_call()
        .is_some_and(|active| active.is_on_limited_network && !active.is_reconnecting)
    })
  });
  // #1762: this device's own decoders hold the video back, not the network.
  let is_video_limited_by_device = Memo::new(move |_| {
    state.read(|backend| {
      backend
        .active_call()
        .is_some_and(|active| active.is_video_limited_by_device && !active.is_reconnecting)
    })
  });
  // #1891: this device's own video waits while its voice is lost on the way.
  let is_video_held_for_voice = Memo::new(move |_| {
    state.read(|backend| {
      backend
        .active_call()
        .is_some_and(|active| active.is_video_held_for_voice && !active.is_reconnecting)
    })
  });
  // #1891: the SFU holds the others' video back while this device's voice is lost on the way.
  let is_video_yielded_for_voice = Memo::new(move |_| {
    state.read(|backend| {
      backend
        .active_call()
        .is_some_and(|active| active.is_video_yielded_for_voice && !active.is_reconnecting)
    })
  });
  // #1805: this device's own capture gives the others a still picture.
  let is_own_capture_stalled = Memo::new(move |_| {
    state.read(|backend| {
      backend
        .active_call()
        .is_some_and(|active| active.is_own_capture_stalled && !active.is_reconnecting)
    })
  });
  // #2690: this device's microphone or speakers that stopped and don't open again; the call keeps
  // trying.
  let failed_audio_devices = Memo::new(move |_| {
    state.read(|backend| {
      backend
        .active_call()
        .map(|active| active.failed_audio_devices.clone())
        .unwrap_or_default()
    })
  });
  // #1805: others whose capture stalled, as their video says; by name where known.
  let stalled_videos = Memo::new(move |_| {
    state.read(|backend| {
      let Some(active) = backend.active_call() else {
        return Vec::new();
      };
      if active.is_reconnecting {
        return Vec::new();
      }
      active
        .stalled_videos
        .iter()
        .map(|user| {
          backend
            .user(*user)
            .map(|user| user.display_name)
            .filter(|name| !name.is_empty())
        })
        .collect::<Vec<_>>()
    })
  });
  let reconnecting = Memo::new(move |_| {
    state.read(|backend| {
      backend
        .active_call()
        .map(|active| active.reconnecting)
        .unwrap_or_default()
    })
  });
  let unverified = Memo::new(move |_| {
    state.read(|backend| {
      backend
        .active_call()
        .map(|active| active.unverified)
        .unwrap_or_default()
    })
  });
  let rotation = Cell::new(0_usize);
  use_interval(SPEAKER_ROTATE_MS, move || {
    if is_real {
      return;
    }
    let candidates: Vec<UserId> = remote
      .get_untracked()
      .into_iter()
      .filter(|tile| tile.participant.as_ref().is_some_and(|p| !p.is_muted))
      .map(|tile| tile.user.id)
      .collect();
    if candidates.is_empty() {
      if speaking.get_untracked().is_some() {
        speaking.set(None);
      }
    } else {
      rotation.set(rotation.get() + 1);
      speaking.set(candidates.get(rotation.get() % candidates.len()).copied());
    }
  });
  // The call's own count (#1329): it goes on over a minimized call screen and a reload, and the
  // tray's call header reads the same.
  let clock = move || crate::calls::call_clock(call.elapsed_ms.get().unwrap_or(0));

  let effects_open = RwSignal::new(false);
  let share_open = RwSignal::new(false);
  let reactions_open = RwSignal::new(false);
  // Stats for nerds (#938) over the real video; the overlays find the hub.
  let video_stats = VideoStatsHub::provide(call.shows_video_stats);
  let has_video_stats = is_real && can_show_video();
  // The conversation's chat next to the video (#936).
  let chat = CallChat::new(state, request.conversation, call.is_chat_open);
  let screen_sound = Memo::new(move |_| {
    state.read(|backend| {
      backend
        .active_call()
        .map(|active| active.screen_sound)
        .unwrap_or_default()
    })
  });
  let set_screen_mode = move |mode: ScreenContentMode| {
    call.screen_mode.set(mode);
    state
      .settings
      .prefs
      .update(|prefs| prefs.calls.screen_mode = mode);
  };
  let set_screen_resolution = move |resolution: ScreenShareResolution| {
    call.screen_resolution.set(resolution.clone());
    state
      .settings
      .prefs
      .update(|prefs| prefs.calls.screen_resolution = resolution);
  };
  // The 4K choice is offered where the workspace allows it (#565).
  let can_share_uhd = Memo::new(move |_| {
    state.read(|backend| backend.screen_share_policy().max_resolution == ScreenShareResolution::Uhd)
  });
  let set_share_sound = move |has_sound: bool| {
    call.share_sound.set(has_sound);
    state
      .settings
      .prefs
      .update(|prefs| prefs.calls.share_sound = has_sound);
  };

  let maybe_meetings = use_context::<crate::meetings::MeetingsHub>();
  let title = move || {
    let name = conversation.get().map(|conv| conv.name).unwrap_or_default();
    let maybe_meeting_title =
      crate::meetings::MeetingsHub::heading_title(maybe_meetings, request.conversation, &name);
    call_heading(i18n, request.kind, maybe_meeting_title.as_deref(), &name)
  };
  let participant_count = move || remote.get().len() + 1;

  let cameras = Memo::new(move |_| state.read(|backend| backend.media_devices()).cameras);
  // A phone flips between front and back with one tap; elsewhere the camera button has a menu of
  // the cameras (#819).
  let has_camera_menu = Memo::new(move |_| !state.is_compact() && cameras.with(|cameras| cameras.len() > 1));
  // The microphone's menu of microphones and speakers (#986) likewise stays off a phone's bar.
  let has_audio_menu = Memo::new(move |_| !state.is_compact());
  let has_camera_flip = Memo::new(move |_| state.is_compact() && cameras.with(|cameras| cameras.len() > 1));
  // The list may be old: a camera plugged in, an iPhone that came near.
  Effect::new(move |_| {
    if call.is_camera_menu_open.get() {
      effects_open.set(false);
      share_open.set(false);
      call.maybe_quality_menu.set(None);
      call.is_audio_menu_open.set(false);
      call.emit(CallEvent::RefreshDevices);
    }
  });
  // A video's quality menu (#967) takes the place of the others.
  Effect::new(move |_| {
    if call.maybe_quality_menu.with(Option::is_some) {
      effects_open.set(false);
      share_open.set(false);
      call.is_camera_menu_open.set(false);
      call.is_audio_menu_open.set(false);
    }
  });
  // So does the microphone and speaker menu (#986), which lists the devices itself.
  Effect::new(move |_| {
    if call.is_audio_menu_open.get() {
      effects_open.set(false);
      share_open.set(false);
      call.is_camera_menu_open.set(false);
      call.maybe_quality_menu.set(None);
    }
  });
  // The next call screen starts with the menus closed.
  on_cleanup(move || {
    // Gone only while the app itself is torn down.
    let _ = call.is_camera_menu_open.try_set(false);
    let _ = call.maybe_quality_menu.try_set(None);
    let _ = call.is_audio_menu_open.try_set(false);
  });
  let pick_camera = move |id: String| {
    call.is_camera_menu_open.set(false);
    call.choose_camera(id.clone());
    state.settings.prefs.update(|prefs| prefs.calls.camera_id = id);
  };
  // Only the front camera is mirrored; a back camera shows the scene as it is.
  let is_self_mirrored = Signal::derive(move || {
    call.mirror_self_view.get()
      && !cameras.with(|cameras| selected_camera_is_rear(cameras, &call.camera_id.get()))
  });

  // Who hosts this call's meeting (#1720): the organizer and the co-hosts, for the tiles' labels.
  let meeting_hosts = Memo::new(move |_| {
    maybe_hub.and_then(|hub| {
      hub.meetings.with(|all| {
        all
          .iter()
          .find(|meeting| meeting.conversation_id == request.conversation)
          .map(|meeting| (meeting.organizer_user_id, meeting.co_host_user_ids.clone()))
      })
    })
  });
  // "Co-host" only marks somebody who differs from the others in the call (#2689); the stage is
  // built again when somebody joins or leaves, which relabels the tiles.
  let host_role_label = move |hosts: Memo<Option<(UserId, Vec<UserId>)>>, id: UserId| {
    hosts.with_untracked(|maybe| {
      maybe.as_ref().and_then(|(organizer, co_hosts)| {
        let mut present: Vec<UserId> =
          remote.with_untracked(|tiles| tiles.iter().map(|tile| tile.user.id).collect());
        present.push(untrack(|| state.me().id));
        match tile_role(*organizer, co_hosts, &present, id) {
          MeetingRole::Organizer => Some(i18n.t("tile-host")),
          MeetingRole::CoHost => Some(i18n.t("tile-co-host")),
          MeetingRole::Participant => None,
        }
      })
    })
  };
  // What the call announcer watches (#2281). The status lines above are plain text, not live
  // regions of their own: they mount with their text, which screen readers often skip.
  let announced_remote = Signal::derive(move || {
    remote.with(|tiles| {
      tiles
        .iter()
        .map(|tile| (tile.user.id, tile.user.display_name.clone()))
        .collect()
    })
  });
  // Raised hands and the others' reactions, said once each (#2324).
  let announced_hands = Signal::derive(move || {
    remote.with(|tiles| {
      tiles
        .iter()
        .filter(|tile| {
          tile
            .participant
            .as_ref()
            .is_some_and(|participant| participant.has_hand_raised)
        })
        .map(|tile| (tile.user.id, tile.user.display_name.clone()))
        .collect()
    })
  });
  let announced_reactions = Signal::derive(move || {
    let reactions = state.read(|backend| {
      backend
        .active_call()
        .map(|active| active.reactions)
        .unwrap_or_default()
    });
    remote.with(|tiles| {
      reactions
        .into_iter()
        .map(|shown| {
          let name = tiles
            .iter()
            .find(|tile| tile.user.id == shown.user)
            .map(|tile| tile.user.display_name.clone())
            .unwrap_or_else(|| i18n.t("call-recording-someone"));
          let worded = i18n.t_with(
            "call-reaction-by",
            &[
              ("name", &name),
              ("reaction", &reaction_name(i18n, &shown.reaction)),
            ],
          );
          (shown.id, worded)
        })
        .collect()
    })
  });
  let announced_lobby = Signal::derive(move || {
    let Some(hub) = maybe_hub else {
      return Vec::new();
    };
    let me = state.me().id;
    let Some(meeting) = hub
      .hosted_meeting_for(request.conversation, me)
      .or_else(|| hub.cohosted_meeting_for(request.conversation))
    else {
      return Vec::new();
    };
    hub.lobbies.with(|all| {
      all
        .iter()
        .find(|(id, _)| *id == meeting)
        .map(|(_, entries)| {
          entries
            .iter()
            .map(|entry| (entry.user.id, entry.user.display_name.clone()))
            .collect()
        })
        .unwrap_or_default()
    })
  });
  // Somebody new in the lobby of a meeting this user hosts: the call plays the lobby sound (#2493),
  // as the announcer says it. Who already waited when the screen opened is no news.
  Effect::new(move |maybe_known: Option<std::collections::BTreeSet<UserId>>| {
    let waiting: std::collections::BTreeSet<UserId> =
      announced_lobby.get().into_iter().map(|(user, _)| user).collect();
    if maybe_known.is_some_and(|known| waiting.iter().any(|user| !known.contains(user))) {
      call.emit(CallEvent::LobbyWaiting);
    }
    waiting
  });
  let announced_phases = Signal::derive(move || {
    vec![
      (is_connecting.get(), "call-connecting"),
      (call.has_ended.get(), "call-ended"),
      (is_reconnecting.get(), "call-reconnecting"),
      (is_on_limited_network.get(), "call-limited-network"),
    ]
  });
  // Built untracked (#2687): the stage builds its tiles once per layout, and `state.me()` would
  // otherwise subscribe it to every change of the backend, which builds every tile again (and
  // reloads every avatar) about once a second in a call.
  let self_tile = move |is_large: bool| {
    let me = untrack(|| state.me());
    let maybe_role = untrack(|| host_role_label(meeting_hosts, me.id));
    view! {
      <VideoTile
        user=me
        maybe_role=maybe_role
        is_self=true
        is_large=is_large
        is_muted=Signal::derive(move || !call.is_mic_on.get())
        is_camera_on=call.is_camera_on
        has_hand_raised=call.has_hand_raised
        is_left_out_of_recording=Signal::derive(move || is_self_left_out(state))
        effect=call.effect
        is_mirrored=is_self_mirrored
        video=own_video
      />
    }
  };
  // A tile follows its person's microphone, camera and hand in place: muting someone must not build
  // the stage again, which would remount every video (issue #687).
  let participant_flag = move |id: UserId, flag: fn(&Participant) -> bool, fallback: bool| {
    Memo::new(move |_| {
      remote.with(|tiles| {
        tiles
          .iter()
          .find(|tile| tile.user.id == id)
          .and_then(|tile| tile.participant.as_ref())
          .map_or(fallback, flag)
      })
    })
  };
  let remote_tile = move |id: UserId, is_large: bool| {
    // Untracked: a new presence or name doesn't build the tile again.
    let maybe_user = remote.with_untracked(|tiles| {
      tiles
        .iter()
        .find(|tile| tile.user.id == id)
        .map(|tile| tile.user.clone())
    });
    let maybe_role = notetaker
      .with_untracked(|notetaker| notetaker.as_ref().is_some_and(|notetaker| notetaker.bot == id))
      .then(|| i18n.t("tile-notetaker"))
      .or_else(|| host_role_label(meeting_hosts, id));
    maybe_user.map(|user| {
      view! {
        <VideoTile
          user=user
          maybe_role=maybe_role
          is_large=is_large
          is_muted=participant_flag(id, |participant| participant.is_muted, false)
          is_camera_on=participant_flag(id, |participant| participant.is_camera_on, true)
          has_hand_raised=participant_flag(id, |participant| participant.has_hand_raised, false)
          is_recording=participant_flag(id, |participant| participant.is_recording, false)
          is_left_out_of_recording=participant_flag(id, |participant| participant.is_left_out_of_recording, false)
          is_speaking=Signal::derive(move || speaking.get() == Some(id))
          is_reconnecting=Signal::derive(move || reconnecting.get().contains(&id))
          is_unverified=Signal::derive(move || unverified.get().contains(&id))
          video=Memo::new(move |_| track_of(id, VideoTrackKind::Camera))
        />
      }
    })
  };
  // What the stage is built from: who is in the call (in order), and who shares their screen.
  let remote_ids =
    Memo::new(move |_| remote.with(|tiles| tiles.iter().map(|tile| tile.user.id).collect::<Vec<_>>()));
  let sharer = Memo::new(move |_| {
    remote_sharer.with(|maybe_tile| {
      maybe_tile
        .as_ref()
        .map(|tile| (tile.user.id, tile.user.display_name.clone()))
    })
  });
  let is_share_layout = move || call.is_sharing_screen.get() || sharer.with(Option::is_some);
  let shared_screen = Memo::new(move |_| {
    sharer
      .with(|maybe_sharer| maybe_sharer.as_ref().map(|(id, _)| *id))
      .and_then(|id| track_of(id, VideoTrackKind::Screen))
  });

  // The active speaker layout moves a tile only when the one in focus is someone else.
  let speaker_focus = Memo::new(move |_| {
    speaking
      .get()
      .and_then(|id| remote_ids.with(|ids| ids.iter().position(|candidate| *candidate == id)))
      .unwrap_or(0)
  });

  // #1801: the shared screen gets the room first; the people's strip goes where it costs least.
  let stage_wrap = NodeRef::<leptos::html::Div>::new();
  let strip_placement = use_strip_placement(stage_wrap);
  let stage = move || {
    // A new host (#1720) relabels the tiles: rare enough to build the stage again for.
    meeting_hosts.track();
    let remote_tiles = remote_ids.get();
    if is_share_layout() {
      let maybe_screen = shared_screen.get();
      let sharer_name = sharer.get().map(|(_, name)| name).unwrap_or_default();
      let sharer_name_for_wait = sharer_name.clone();
      let is_me_sharing = call.is_sharing_screen.get();
      let banner = if is_me_sharing {
        i18n.t("share-banner-self")
      } else {
        i18n.t_with("share-banner-remote", &[("name", &sharer_name)])
      };
      let label = i18n.t_with(
        "share-screen-label",
        &[(
          "name",
          &if is_me_sharing {
            untrack(|| me_name(state))
          } else {
            sharer_name
          },
        )],
      );
      let strip: Vec<_> = remote_tiles
        .into_iter()
        .map(|tile| remote_tile(tile, false).into_any())
        .collect();
      return view! {
        <div
          class="stage stage-share"
          class:strip-bottom=move || strip_placement.get().is_some_and(|placement| placement.is_bottom())
          style:--strip-size=move || strip_placement.get().map(|placement| placement.css_size())
        >
          <div class="share-main">
            <div class="share-banner" role="status">
              <Icon name=IconName::Monitor />
              <span>{banner}</span>
              {move || {
                let key = match screen_sound.get() {
                  ScreenShareSound::Shared => "share-sound-on",
                  ScreenShareSound::Unavailable => "share-sound-unavailable",
                  ScreenShareSound::Off | ScreenShareSound::Unknown => return None,
                };
                call.is_sharing_screen.get().then(|| view! { <span class="share-sound muted-text small">{i18n.t(key)}</span> })
              }}
              <Show when=move || call.is_sharing_screen.get() fallback=|| ()>
                <button class="btn btn-small" on:click=move |_| call.set_screen_share(false)>
                  {move || i18n.t("share-stop")}
                </button>
              </Show>
            </div>
            // With the own share's preview in it, this is more than a picture: it has a button.
            <div class="shared-screen" role=if is_me_sharing { "group" } else { "img" } aria-label=label>
              // Its stats go with the share, not with the preview, which may be collapsed.
              {is_me_sharing.then(|| view! { <VideoStatsOverlay target=StatsTarget::OwnScreen /> })}
              {match maybe_screen {
                Some(source) => view! {
                  <LiveVideo source=source is_mirrored=false />
                  {is_me_sharing.then(|| view! { <OwnSharePreview is_over_picture=true /> })}
                }
                .into_any(),
                None if is_me_sharing => view! { <OwnSharePreview is_over_picture=false /> }.into_any(),
                None => {
                  let waiting = i18n.t_with("share-waiting", &[("name", &sharer_name_for_wait)]);
                  view! { <p class="share-waiting" role="status">{waiting}</p> }.into_any()
                },
              }}
            </div>
          </div>
          <div class="filmstrip filmstrip-side" role="group" tabindex="0" aria-label=move || i18n.t("call-filmstrip")>{self_tile(false)} {strip}</div>
        </div>
      }
      .into_any();
    }
    match call.layout.get() {
      CallLayout::Gallery => {
        let total = remote_tiles.len() + 1;
        let columns = match total {
          0..=1 => 1,
          2..=4 => 2,
          5..=9 => 3,
          _ => 4,
        };
        let tiles: Vec<_> = remote_tiles
          .into_iter()
          .map(|tile| remote_tile(tile, false).into_any())
          .collect();
        view! {
          <div class="stage stage-gallery" style:--cols=columns.to_string()>
            {tiles} {self_tile(false)}
          </div>
        }
        .into_any()
      },
      CallLayout::ActiveSpeaker => {
        let focus = speaker_focus.get();
        let mut others = remote_tiles;
        let main = if others.is_empty() {
          None
        } else {
          Some(others.remove(focus))
        };
        let strip: Vec<_> = others
          .into_iter()
          .map(|tile| remote_tile(tile, false).into_any())
          .collect();
        view! {
          <div class="stage stage-speaker">
            <div class="speaker-main">
              {match main {
                Some(tile) => remote_tile(tile, true).into_any(),
                None => self_tile(true).into_any(),
              }}
            </div>
            <div class="filmstrip" role="group" tabindex="0" aria-label=move || i18n.t("call-filmstrip")>
              {strip}
              {self_tile(false)}
            </div>
          </div>
        }
        .into_any()
      },
    }
  };

  let is_compact = Memo::new(move |_| state.is_compact());
  let voice = move || {
    view! {
      // The microphone with its menu of microphones and speakers (#986).
      <div class="control-split">
        <ControlButton
          is_off=Signal::derive(move || !call.is_mic_on.get())
          icon=Signal::derive(move || if call.is_mic_on.get() { IconName::Mic } else { IconName::MicOff })
          label=Signal::derive(move || if call.is_mic_on.get() { i18n.t("control-mic-mute") } else { i18n.t("control-mic-unmute") })
          on_press=move || call.set_muted(call.is_mic_on.get_untracked())
        />
        <Show when=move || has_audio_menu.get() fallback=|| ()>
          <button
            class="control-btn control-menu-btn"
            class:active=move || call.is_audio_menu_open.get()
            aria-label=move || i18n.t("control-audio-choose")
            title=move || i18n.t("control-audio-choose")
            aria-haspopup="dialog"
            aria-expanded=move || call.is_audio_menu_open.get().to_string()
            on:click=move |_| call.is_audio_menu_open.update(|open| *open = !*open)
          >
            <Icon name=IconName::ChevronDown class="is-flipped" />
          </button>
        </Show>
      </div>
    }
  };
  let deafen = move || {
    view! {
      <Show when=move || is_real fallback=|| ()>
        <ControlButton
          is_off=Signal::derive(move || call.is_deafened.get())
          icon=IconName::Headphones
          label=Signal::derive(move || if call.is_deafened.get() { i18n.t("control-undeafen") } else { i18n.t("control-deafen") })
          on_press=move || call.set_deafened(!call.is_deafened.get_untracked())
        />
      </Show>
    }
  };
  let camera = move || {
    view! {
      <ControlButton
        is_off=Signal::derive(move || !call.is_camera_on.get())
        icon=Signal::derive(move || if call.is_camera_on.get() { IconName::Video } else { IconName::VideoOff })
        label=Signal::derive(move || if call.is_camera_on.get() { i18n.t("control-camera-off") } else { i18n.t("control-camera-on") })
        on_press=move || call.set_camera(!call.is_camera_on.get_untracked())
      />
    }
  };
  let camera_choice = move || {
    view! {
      <Show when=move || has_camera_flip.get() fallback=|| ()>
        <ControlButton
          icon=IconName::SwitchCamera
          label=Signal::derive(move || i18n.t("control-camera-flip"))
          on_press=move || {
            cameras.with_untracked(|cameras| call.flip_camera(cameras));
            let id = call.camera_id.get_untracked();
            state.settings.prefs.update(|prefs| prefs.calls.camera_id = id);
          }
        />
      </Show>
      <Show when=move || has_camera_menu.get() fallback=|| ()>
        <ControlButton
          is_active=call.is_camera_menu_open
          popup=Signal::derive(move || Some(call.is_camera_menu_open.get()))
          icon=IconName::SwitchCamera
          label=Signal::derive(move || i18n.t("control-camera-choose"))
          on_press=move || call.is_camera_menu_open.update(|open| *open = !*open)
        />
      </Show>
    }
  };
  let share = move || {
    view! {
      <Show when=can_share_screen fallback=|| ()>
      <ControlButton
        is_active=Signal::derive(move || call.is_sharing_screen.get() || share_open.get())
        popup=Signal::derive(move || (!call.is_sharing_screen.get()).then(|| share_open.get()))
        icon=IconName::Monitor
        label=Signal::derive(move || if call.is_sharing_screen.get() { i18n.t("share-stop") } else { i18n.t("share-start") })
        on_press=move || {
          if call.is_sharing_screen.get_untracked() {
            call.set_screen_share(false);
          } else {
            // What to share comes from the system picker; the options come first.
            effects_open.set(false);
            call.is_camera_menu_open.set(false);
            call.maybe_quality_menu.set(None);
            call.is_audio_menu_open.set(false);
            share_open.update(|open| *open = !*open);
          }
        }
      />
      </Show>
    }
  };
  let reactions = move || {
    view! {
      // Reactions and the raised hand reach everybody end-to-end encrypted (#2324, e2ee.md §8.5).
      <ControlButton
        is_active=reactions_open
        popup=Signal::derive(move || Some(reactions_open.get()))
        icon=IconName::Smile
        label=Signal::derive(move || i18n.t("call-reactions"))
        on_press=move || {
          share_open.set(false);
          effects_open.set(false);
          call.is_camera_menu_open.set(false);
          call.maybe_quality_menu.set(None);
          call.is_audio_menu_open.set(false);
          reactions_open.update(|open| *open = !*open);
        }
      />
    }
  };
  let hand = move || {
    view! {
      <ControlButton
        is_active=Signal::derive(move || call.has_hand_raised.get())
        icon=IconName::Hand
        label=Signal::derive(move || if call.has_hand_raised.get() { i18n.t("call-hand-lower") } else { i18n.t("call-hand-raise") })
        on_press=move || call.set_hand_raised(!call.has_hand_raised.get_untracked())
      />
    }
  };
  // What a call needs less often: beside the others where there is room, on a phone in the menu.
  let extras = move || {
    view! {
      {has_effects.then(|| view! {
        <ControlButton
          is_active=Signal::derive(move || effects_open.get())
          popup=Signal::derive(move || Some(effects_open.get()))
          icon=IconName::Image
          label=Signal::derive(move || i18n.t("call-effects"))
          on_press=move || {
            share_open.set(false);
            call.is_camera_menu_open.set(false);
            call.maybe_quality_menu.set(None);
            call.is_audio_menu_open.set(false);
            effects_open.update(|open| *open = !*open);
          }
        />
      })}
      <ControlButton
        icon=Signal::derive(move || if call.layout.get() == CallLayout::Gallery { IconName::Spotlight } else { IconName::Grid })
        label=Signal::derive(move || {
          if call.layout.get() == CallLayout::Gallery { i18n.t("call-layout-speaker") } else { i18n.t("call-layout-gallery") }
        })
        on_press=move || {
          call
            .layout
            .update(|layout| {
              *layout = if *layout == CallLayout::Gallery { CallLayout::ActiveSpeaker } else { CallLayout::Gallery };
            })
        }
      />
      // A DM doesn't take more people: they go into a meeting room the call moves to.
      <Show when=move || can_add_people.get() fallback=|| ()>
        <ControlButton
          icon=IconName::UserPlus
          label=Signal::derive(move || i18n.t("call-add-people"))
          on_press=move || state.overlay.set(Overlay::AddToCall(request.conversation))
        />
      </Show>
      // Where the notetaker is no member yet, the button adds it first (e2ee.md §8.2). Who the
      // policy keeps from asking it in sees it disabled, and a press says why (issue #1290).
      <Show
        when=move || {
          notetaker.get().is_some_and(|notetaker| notetaker.can_invite || notetaker.maybe_refusal.is_some())
            && !notetaker_invite.is_busy()
        }
        fallback=|| ()
      >
        <ControlButton
          icon=IconName::Compose
          label=Signal::derive(move || {
            match notetaker.get().and_then(|notetaker| notetaker.maybe_refusal) {
              Some(refusal) => i18n.t(notetaker_refusal_key(refusal)),
              None => i18n.t("call-notetaker-add"),
            }
          })
          is_disabled=Signal::derive(move || notetaker.get().is_some_and(|notetaker| notetaker.maybe_refusal.is_some()))
          on_press=move || {
            let Some(found) = notetaker.get_untracked() else {
              return;
            };
            match found.maybe_refusal {
              Some(refusal) => state.show_toast(i18n.t(notetaker_refusal_key(refusal))),
              None => notetaker_invite.press(&found),
            }
          }
        />
      </Show>
      // Recording (e2ee.md §8.3): where this app records and the verified policy allows the user.
      // Where only the organization's recorder bot records (#2273), members see it disabled, and
      // a press says why.
      <Show when=move || recording.is_offered.get() || recording.is_bot_only.get() fallback=|| ()>
        <ControlButton
          is_active=recording.is_recording
          is_disabled=Signal::derive(move || recording.is_bot_only.get() && !recording.is_offered.get())
          icon=Signal::derive(move || if recording.is_recording.get() { IconName::Stop } else { IconName::Record })
          label=Signal::derive(move || {
            if recording.is_bot_only.get() && !recording.is_offered.get() {
              return i18n.t("call-recording-bot-only");
            }
            i18n.t(if recording.is_recording.get() { "call-recording-stop" } else { "call-recording-start" })
          })
          on_press=move || {
            if recording.is_bot_only.get_untracked() && !recording.is_offered.get_untracked() {
              state.show_toast(i18n.t("call-recording-bot-only"));
            } else {
              recording.toggle();
            }
          }
        />
      </Show>
      // Live captions, recognized on this device only (#215, e2ee.md §8.6): where the app
      // captions calls and this computer runs the speech model.
      <Show when=move || captions.is_offered.get() fallback=|| ()>
        <ControlButton
          is_active=captions.is_on
          is_toggle=true
          icon=IconName::Captions
          label=Signal::derive(move || i18n.t("call-captions"))
          on_press=move || captions.toggle()
        />
      </Show>
      // A phone's control bar keeps to what a call needs.
      <Show when=move || has_video_stats && !state.is_compact() fallback=|| ()>
        <ControlButton
          is_active=call.shows_video_stats
          is_toggle=true
          icon=IconName::Info
          label=Signal::derive(move || i18n.t("stats-title"))
          on_press=move || video_stats.toggle()
        />
      </Show>
      <ControlButton
        is_active=chat.is_open
        icon=IconName::Chat
        label=Signal::derive(move || match (chat.is_open.get(), chat.badge()) {
          (true, _) => i18n.t("call-chat-hide"),
          (false, 0) => i18n.t("call-chat-show"),
          (false, unread) => i18n.t_count("call-chat-show-unread", unread as usize),
        })
        on_press=move || chat.toggle()
      >
        <CountBadge count=Signal::derive(move || chat.badge()) tone=Signal::derive(move || chat.badge_tone()) is_decorative=true maybe_cap=99 />
      </ControlButton>
      <ControlButton
        icon=IconName::Minimize
        label=Signal::derive(move || i18n.t("call-minimize"))
        on_press=move || call.is_minimized.set(true)
      />
    }
  };

  view! {
    <section class="call-screen" aria-labelledby="call-title">
      <header class="call-header">
        <div class="call-heading">
          <h1 id="call-title">{title}</h1>
          <span class="call-meta">
            <time aria-label=move || i18n.t_with("call-elapsed", &[("time", &clock())])>{clock}</time>
            <span>{move || i18n.t_count("call-participants", participant_count())}</span>
          </span>
        </div>
        <Show
          when=move || is_notetaker_present.get()
          fallback=move || view! {
            <span class="e2ee-pill" title=move || i18n.t("call-encrypted-detail")>
              <Icon name=IconName::Shield />
              <span>{move || i18n.t("call-encrypted")}</span>
              {move || {
                let code = if is_real { privacy_code.get() } else { Some("48 20 17".to_owned()) };
                code.map(|code| view! { <span class="mono" translate="no">{i18n.t_with("call-verification-code", &[("code", &code)])}</span> })
              }}
            </span>
          }
        >
          <span class="e2ee-pill is-notetaker" title=move || i18n.t("call-notetaker-badge-detail")>
            <Icon name=IconName::Alert />
            <span>{move || i18n.t("call-notetaker-badge")}</span>
          </span>
        </Show>
        // Joins, leaves, the lobby, the microphone, recording and the phases, said once (#2281).
        <CallAnnouncer
          remote=announced_remote
          lobby=announced_lobby
          phases=announced_phases
          hands=announced_hands
          reactions=announced_reactions
        />
        // Who records the call (e2ee.md §8.3): always shown while anybody does.
        <RecordingIndicator />
        <Show when=move || is_connecting.get() fallback=|| ()>
          // Waiting for this device's way into the call's encryption (#1990): calm, no error.
          <span class="muted-text">
            {move || {
              let key = if state.read(|backend| backend.is_call_awaiting_encryption()) {
                "call-getting-ready"
              } else {
                "call-connecting"
              };
              i18n.t(key)
            }}
          </span>
        </Show>
        <Show when=move || call.has_ended.get() fallback=|| ()>
          <span class="muted-text">
            {move || {
              // Nobody answered the ring: said as a phone says it, not as a plain end (#2500).
              i18n.t(ended_text_key(state.read(|backend| backend.call_end_reason())))
            }}
          </span>
        </Show>
        <Show when=move || is_reconnecting.get() fallback=|| ()>
          <span class="muted-text">{move || i18n.t("call-reconnecting")}</span>
        </Show>
        <Show when=move || is_on_limited_network.get() fallback=|| ()>
          <span class="muted-text">{move || i18n.t("call-limited-network")}</span>
        </Show>
        <Show when=move || is_video_held_for_voice.get() fallback=|| ()>
          <span class="muted-text">{move || i18n.t("call-video-held-for-voice")}</span>
        </Show>
        <Show when=move || is_video_yielded_for_voice.get() fallback=|| ()>
          <span class="muted-text">{move || i18n.t("call-video-yielded-for-voice")}</span>
        </Show>
        <Show when=move || is_video_limited_by_device.get() fallback=|| ()>
          <span class="muted-text">{move || i18n.t("call-device-busy")}</span>
        </Show>
        <Show when=move || is_own_capture_stalled.get() fallback=|| ()>
          <span class="muted-text">{move || i18n.t("call-capture-stalled")}</span>
        </Show>
        <For
          each=move || failed_audio_devices.get()
          key=|device| *device
          let:device
        >
          <span class="muted-text" role="status">
            {i18n.t(match device {
              CallAudioDevice::Microphone => "call-microphone-failed",
              CallAudioDevice::Speakers | CallAudioDevice::Unknown => "call-speakers-failed",
            })}
          </span>
        </For>
        <For
          each=move || stalled_videos.get().into_iter().enumerate()
          key=|(index, maybe_name)| (*index, maybe_name.clone())
          let:stalled
        >
          <span class="muted-text">
            {match stalled.1 {
              Some(name) => i18n.t_with("call-video-stalled", &[("name", &name)]),
              None => i18n.t("call-video-stalled-unnamed"),
            }}
          </span>
        </For>
      </header>
      // The organizer, and a host of somebody else's meeting (a co-host, #1720, or a chat admin,
      // #1103): the host controls and the lobby.
      {move || {
        let hub = use_context::<crate::meetings::MeetingsHub>()?;
        let me = state.me().id;
        let meeting = hub
          .hosted_meeting_for(request.conversation, me)
          .or_else(|| hub.cohosted_meeting_for(request.conversation))?;
        Some(view! {
          <div class="call-host">
            <button class="btn btn-small" aria-expanded=move || host_open.get().to_string() on:click=move |_| host_open.update(|open| *open = !*open)>
              {move || i18n.t("host-controls")}
            </button>
            <Show when=move || host_open.get() fallback=|| ()>
              <crate::components::meeting_controls::HostControls meeting=meeting conversation=request.conversation />
            </Show>
            // Who waits to be let in, while the host is in the call (it shows only when somebody does).
            <crate::components::meetings_view::Lobby meeting=meeting />
          </div>
        })
      }}
      {move || leave_prompt.get().map(|offer| view! { <crate::components::meeting_controls::LeavePrompt offer=offer prompt=leave_prompt /> })}
      {move || {
        let meeting = meeting_to_end.get().filter(|_| is_end_asked.get())?;
        Some(view! { <crate::components::meeting_controls::EndPrompt meeting=meeting is_open=is_end_asked return_focus=leave_trigger /> })
      }}
      <crate::components::add_to_call::CallMoveBanner />
      <crate::components::call_encryption::EncryptionFailureBanner request=request />
      <NotetakerBanner conversation=request.conversation notetaker=notetaker is_asked=notetaker_invite.is_asked />
      <RecordingBanner />
      <RecordingConsentPrompt />
      <div class="call-body">
        <div class="call-stage-wrap" node_ref=stage_wrap>
          {stage}
          <FloatingReactions names=announced_remote />
          <CaptionsPanel control=captions />
        </div>
        <Show when=move || chat.is_open.get() fallback=|| ()>
          <CallChatPanel chat=chat />
        </Show>
        <CallChatToast chat=chat />
      </div>
      <footer class="call-controls" role="toolbar" aria-label=move || i18n.t("call-controls-label")>
        {move || if is_compact.get() {
          view! {
            {voice()}
            {camera()}
            {share()}
            {hand()}
            <MoreControls
              badge=Signal::derive(move || chat.badge())
              tone=Signal::derive(move || chat.badge_tone())
            >
              {reactions()}
              {camera_choice()}
              {deafen()}
              {extras()}
            </MoreControls>
          }
          .into_any()
        } else {
          view! {
            {voice()}
            {deafen()}
            {camera()}
            {camera_choice()}
            {share()}
            {reactions()}
            {hand()}
            {extras()}
          }
          .into_any()
        }}
        // Hang-up: leaves. Hosts get an arrow beside it with "Leave" and "End for everyone…"
        // (#1930), like the microphone's device arrow.
        <div class="leave-split" class:has-menu=move || meeting_to_end.get().is_some()>
          <button
            class="leave-btn"
            on:click=move |_| ask_to_leave()
          >
            <Icon name=IconName::Phone class="hangup" />
            <span>{move || i18n.t("call-leave")}</span>
          </button>
          <Show when=move || meeting_to_end.get().is_some() fallback=|| ()>
            <button
              type="button"
              class="leave-menu-btn"
              node_ref=leave_trigger
              aria-label=move || i18n.t("call-leave-options")
              title=move || i18n.t("call-leave-options")
              aria-haspopup="menu"
              aria-expanded=move || is_leave_menu_open.get().to_string()
              aria-controls="leave-menu"
              on:click=move |_| is_leave_menu_open.update(|open| *open = !*open)
            >
              <Icon name=IconName::ChevronDown class="is-flipped" />
            </button>
          </Show>
          <Show when=move || is_leave_menu_open.get() fallback=|| ()>
            <crate::components::sheet::PopoverBackdrop
              on_close=Callback::new(move |()| is_leave_menu_open.set(false))
              popover=leave_menu
            />
            // A chosen item closes the menu (its click bubbles up here).
            <div
              class="popover menu-popover opens-up leave-menu"
              id="leave-menu"
              role="menu"
              node_ref=leave_menu
              aria-label=move || i18n.t("call-leave-options")
              on:keydown=move |ev| crate::components::link_menu::menu_keydown(ev, leave_menu, is_leave_menu_open, leave_trigger)
              on:click=move |_| is_leave_menu_open.set(false)
            >
              <button type="button" class="menu-item" role="menuitem" on:click=move |_| ask_to_leave()>
                <Icon name=IconName::Phone class="hangup" />
                <span class="menu-label">{move || i18n.t("call-leave")}</span>
              </button>
              <button type="button" class="menu-item is-danger" role="menuitem" on:click=move |_| is_end_asked.set(true)>
                <Icon name=IconName::Close />
                <span class="menu-label">{move || i18n.t("call-end-for-everyone")}</span>
              </button>
            </div>
          </Show>
        </div>
      </footer>
      // After the controls in the DOM, so the keyboard reaches a popover from its trigger.
      <Show when=move || reactions_open.get() fallback=|| ()>
        <ReactionPicker on_close=Callback::new(move |()| reactions_open.set(false)) />
      </Show>
      <Show when=move || share_open.get() fallback=|| ()>
        <CallPopover class="effects-popover share-popover" labelled_by="share-menu-title" on_close=Callback::new(move |()| share_open.set(false))>
          <h2 id="share-menu-title">{move || i18n.t("share-options")}</h2>
          <label class="checkbox">
            <input
              type="checkbox"
              prop:checked=move || call.share_sound.get()
              on:change=move |ev| set_share_sound(event_target_checked(&ev))
            />
            <span>
              {move || i18n.t("share-sound")}
              <small class="muted-text">{move || i18n.t("share-sound-hint")}</small>
            </span>
          </label>
          <label class="checkbox">
            <input
              type="checkbox"
              prop:checked=move || call.screen_mode.get() == ScreenContentMode::Motion
              on:change=move |ev| {
                set_screen_mode(if event_target_checked(&ev) { ScreenContentMode::Motion } else { ScreenContentMode::Detail })
              }
            />
            <span>
              {move || i18n.t("share-motion")}
              <small class="muted-text">{move || i18n.t("share-motion-hint")}</small>
            </span>
          </label>
          <Show when=move || can_share_uhd.get() fallback=|| ()>
            <label class="checkbox">
              <input
                type="checkbox"
                prop:checked=move || call.screen_resolution.get() == ScreenShareResolution::Uhd
                on:change=move |ev| {
                  set_screen_resolution(if event_target_checked(&ev) {
                    ScreenShareResolution::Uhd
                  } else {
                    ScreenShareResolution::Standard
                  })
                }
              />
              <span>
                {move || i18n.t("share-uhd")}
                <small class="muted-text">{move || i18n.t("share-uhd-hint")}</small>
              </span>
            </label>
          </Show>
          <button
            class="btn btn-primary"
            on:click=move |_| {
              share_open.set(false);
              call.set_screen_share(true);
            }
          >
            {move || i18n.t("share-choose")}
          </button>
        </CallPopover>
      </Show>
      <Show when=move || effects_open.get() fallback=|| ()>
        <CallPopover class="effects-popover" labelled_by="effects-menu-title" on_close=Callback::new(move |()| effects_open.set(false))>
          <h2 id="effects-menu-title">{move || i18n.t("call-effects")}</h2>
          <BackgroundPicker effect=call.effect size=PickerSize::Compact />
        </CallPopover>
      </Show>
      {move || call.maybe_quality_menu.get().map(|stream_id| view! { <VideoQualityMenu stream_id=stream_id /> })}
      <Show when=move || has_audio_menu.get() && call.is_audio_menu_open.get() fallback=|| ()>
        <AudioMenu />
      </Show>
      <Show when=move || call.is_camera_menu_open.get() fallback=|| ()>
        <CallPopover class="effects-popover camera-popover" labelled_by="camera-menu-title" on_close=Callback::new(move |()| call.is_camera_menu_open.set(false))>
          <h2 id="camera-menu-title">{move || i18n.t("prejoin-camera")}</h2>
          <div class="camera-options" role="radiogroup" on:keydown=|ev| on_radio_keys(&ev) aria-labelledby="camera-menu-title">
            {move || {
              let listed = cameras.get();
              if listed.is_empty() {
                return view! { <p class="muted-text">{i18n.t("prejoin-no-camera")}</p> }.into_any();
              }
              let default_id = listed[0].id.clone();
              listed
                .into_iter()
                .map(|camera| camera_option(camera, &default_id, call.camera_id, pick_camera))
                .collect_view()
                .into_any()
            }}
          </div>
        </CallPopover>
      </Show>
    </section>
  }
}

fn me_name(state: crate::state::AppState) -> String {
  state.me().display_name
}

/// One camera in the call's camera menu, checked while it is the one in use (nothing chosen: the
/// default, `default_id`).
fn camera_option(
  camera: MediaDevice,
  default_id: &str,
  chosen: RwSignal<String>,
  pick: impl Fn(String) + Copy + 'static,
) -> impl IntoView {
  let id = camera.id;
  let is_default = id == default_id;
  let is_chosen = {
    let id = id.clone();
    Signal::derive(move || chosen.with(|chosen| *chosen == id || (chosen.is_empty() && is_default)))
  };
  view! {
    <button
      type="button"
      role="radio"
      class="camera-option"
      tabindex=move || roving_tabindex(is_chosen.get())
      class:chosen=move || is_chosen.get()
      aria-checked=move || is_chosen.get().to_string()
      on:click=move |_| pick(id.clone())
    >
      <span class="camera-option-name">{camera.label}</span>
      <Show when=move || is_chosen.get() fallback=|| ()>
        <Icon name=IconName::Check />
      </Show>
    </button>
  }
}

/// A phone's bar has room for what a call needs all the time; the rest stands here, with its words.
#[component]
fn MoreControls(
  /// The chat's unread messages, which the closed menu would hide.
  badge: Signal<u32>,
  tone: Signal<BadgeTone>,
  children: ChildrenFn,
) -> impl IntoView {
  let i18n = use_i18n();
  let is_open = RwSignal::new(false);
  let trigger = NodeRef::<leptos::html::Button>::new();
  // Stored: the popover takes its content once per opening, the menu opens many times.
  let children = StoredValue::new(children);
  let label = Signal::derive(move || match badge.get() {
    0 => i18n.t("call-more-controls"),
    unread => i18n.t_count("call-more-controls-unread", unread as usize),
  });
  view! {
    <div class="more-controls">
      <button
        type="button"
        class="control-btn"
        class:active=move || is_open.get()
        node_ref=trigger
        aria-label=label
        title=label
        aria-expanded=move || is_open.get().to_string()
        aria-haspopup="dialog"
        on:click=move |_| {
          // A click focuses the button in every engine but Safari; the popover gives the focus back
          // to whatever had it when it opened.
          if let Some(trigger) = trigger.get_untracked() {
            drop(trigger.focus());
          }
          is_open.update(|open| *open = !*open);
        }
      >
        <Icon name=IconName::More />
        <CountBadge count=badge tone=tone is_decorative=true maybe_cap=99 />
      </button>
      <Show when=move || is_open.get() fallback=|| ()>
        <CallPopover
          class="more-controls-panel"
          labelled_by="more-controls-title"
          on_close=Callback::new(move |()| is_open.set(false))
        >
          <h2 id="more-controls-title" class="visually-hidden">{move || i18n.t("call-more-controls")}</h2>
          // A pressed control closes the menu. The focus goes to the menu's button first: what the
          // control opens gives it back there, not to a control that is gone.
          <div
            class="more-controls-list"
            on:click:capture=move |_| {
              if let Some(trigger) = trigger.get_untracked() {
                drop(trigger.focus());
              }
            }
            on:click=move |_| is_open.set(false)
          >
            {children.with_value(|children| children())}
          </div>
        </CallPopover>
      </Show>
    </div>
  }
}

#[component]
fn ControlButton(
  #[prop(into)] icon: Signal<IconName>,
  #[prop(into)] label: Signal<String>,
  on_press: impl Fn() + 'static,
  #[prop(into, default = Signal::stored(false))] is_off: Signal<bool>,
  #[prop(into, default = Signal::stored(false))] is_active: Signal<bool>,
  /// Shown, but not available: a press still runs `on_press` (to say why), so the button stays
  /// focusable and its label reads out the reason.
  #[prop(into, default = Signal::stored(false))]
  is_disabled: Signal<bool>,
  /// A button that opens a popover: whether it is open (`None`: it opens none right now).
  #[prop(into, default = Signal::stored(None))]
  popup: Signal<Option<bool>>,
  /// A toggle whose label stays the same and says its state with `aria-pressed`. The others change
  /// their label to the action ("Unmute"), which already tells the state: no `aria-pressed`.
  #[prop(default = false)]
  is_toggle: bool,
  /// A badge on the button (the chat's unread count).
  #[prop(optional)]
  children: Option<Children>,
) -> impl IntoView {
  view! {
    <button
      class="control-btn"
      class:off=move || is_off.get()
      class:active=move || is_active.get()
      class:is-disabled=move || is_disabled.get()
      aria-disabled=move || is_disabled.get().then_some("true")
      aria-label=move || label.get()
      title=move || label.get()
      aria-pressed=move || is_toggle.then(|| is_active.get().to_string())
      aria-haspopup=move || popup.get().map(|_| "dialog")
      aria-expanded=move || popup.get().map(|is_open| is_open.to_string())
      on:click=move |_| on_press()
    >
      <Icon name=icon />
      <span class="control-label" aria-hidden="true">{move || label.get()}</span>
      {children.map(|children| children())}
    </button>
  }
}

/// What the call screen says once the call ended: why the ring ended when nobody answered
/// ("Declined", "Busy", "No answer", #2500), otherwise "Call ended".
fn ended_text_key(maybe_reason: Option<CallEndReason>) -> &'static str {
  match maybe_reason {
    Some(CallEndReason::NoAnswer) => "call-no-answer",
    Some(CallEndReason::Declined) => "call-declined",
    Some(CallEndReason::Busy) => "call-busy",
    _ => "call-ended",
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn an_unanswered_ring_says_why() {
    assert_eq!(ended_text_key(Some(CallEndReason::Declined)), "call-declined");
    assert_eq!(ended_text_key(Some(CallEndReason::Busy)), "call-busy");
    assert_eq!(ended_text_key(Some(CallEndReason::NoAnswer)), "call-no-answer");
    assert_eq!(ended_text_key(Some(CallEndReason::OtherSideLeft)), "call-ended");
    assert_eq!(ended_text_key(None), "call-ended");
  }
}
