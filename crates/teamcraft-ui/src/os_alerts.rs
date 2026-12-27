//! System notifications of the signed-in app (notifications.md, "Desktop notifications"): new
//! messages, ringing and missed calls, meeting reminders, and what the user does with them.
//!
//! The policies are pure and tested elsewhere ([`crate::notifier`], [`crate::call_alerts`],
//! [`crate::meeting_reminders`]); this module feeds them from the backend and hands the results to
//! the desktop shell or the browser ([`tauri::show_notification`]). Clicks and buttons come back as
//! [`NotificationActionEvent`]s, from the shell's event or the service worker's message, and go
//! through the normal paths: replies are sent like composer messages (end-to-end encrypted, through
//! the outbox), Accept is the in-app card's Accept.
//!
//! In a browser only the tab that owns the account's store notifies (e2ee.md §9.4); every tab
//! records which conversation it shows in front, so the owner stays quiet about a conversation the
//! user reads in another tab.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use leptos::leptos_dom::helpers::{TimeoutHandle, set_timeout_with_handle};
use leptos::prelude::*;
use teamcraft_client_api::actions::{MessagePriority, OutgoingMessage};
use teamcraft_client_api::activity::{JoinRequest, JoinRequestStanding};
use teamcraft_client_api::call_window::{CallWindow, CallWindowTheme};
use teamcraft_client_api::live::LiveMeetingNoticeDismissal;
use teamcraft_client_api::os_notify::{
  NOTIFICATION_ACTION_EVENT, NotificationAction, NotificationActionEvent, NotificationButton,
  NotificationPicture, NotificationTag, OsNotificationKind, ReplyField, TagTarget,
};
use teamcraft_proto::{CanvasPageId, PushContentMode};
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;

use crate::auth::tauri;
use crate::backend::Backend;
use crate::call_alerts::{
  CallAlert, CallAlerts, RingDecision, RingInput, decide_missed, decide_ring, decide_ring_unknown, ring_end,
};
use crate::calls::{CallKind, CallPhase, CallRequest, IncomingCall};
use crate::clock::{local_utc_offset_minutes, now_ms};
use crate::i18n::I18n;
use crate::join_request_alerts::{AlertChanges, JoinRequestAlerts, tag as join_request_tag};
use crate::limited_notification::{self, LimitedNotification, Words};
use crate::meeting_reminders::{
  DueReminder, FiredReminders, ReminderKind, ReminderSchedule, ReminderSettings,
};
use crate::meetings::MeetingsHub;
use crate::message_sounds::{MessageSounds, notification_sound};
use crate::model::{ConversationId, PageMention, TimestampMs, User, UserId};
use crate::notification_pictures::picture_of;
use crate::notifier::{
  Decision, NotificationTitle, Notifier, PageMentionWatch, PictureSubject, ReadWatcher, all_conversations,
  group_mention_reach, needs_channel_confirmation, needs_group_confirmation, notifications_for,
  notifies_page_mention, picture_subject,
};
use crate::reactive::OwnerLiveness;
use crate::settings::{load_string, store_string};
use crate::state::{AppState, MainView};

/// How long another tab's "I show this conversation" counts without being renewed.
const TAB_FOCUS_FRESH_MS: i64 = 15_000;
/// How often a tab renews its record while it is in front.
const TAB_FOCUS_RENEW_MS: u64 = 5_000;
/// Delay before the meetings are loaded at start, so the first paint doesn't wait for them.
const FIRST_MEETINGS_LOAD: Duration = Duration::from_secs(3);
/// How early a meeting reminder may show: the clock is re-measured right before.
const DUE_SLACK_MS: i64 = 2_000;
/// Storage key prefix of the reminders shown on this device; the user ID follows.
const FIRED_REMINDERS_KEY: &str = "teamcraft.meeting_reminders.";
/// Storage key prefix of the conversation a tab shows in front; the user ID follows.
const TAB_FOCUS_KEY: &str = "teamcraft.focused_conversation.";
/// Storage key prefix of the join requests this device notified about; the user ID follows.
const JOIN_REQUESTS_KEY: &str = "teamcraft.join_request_alerts.";
/// The incoming-call window's avatar colour when the policy hides who calls.
const UNNAMED_CALLER_HUE: u16 = 0;

/// Ringing calls of this device, shared by the watcher and the call handler (which tells it when
/// the user accepted or declined here).
#[derive(Clone, Copy)]
pub struct CallAlertsCell(StoredValue<CallAlerts, LocalStorage>);

/// Starts everything once after sign-in.
pub fn start(state: AppState, i18n: I18n) {
  let calls = CallAlertsCell(StoredValue::new_local(CallAlerts::default()));
  provide_context(calls);
  limited_notification::watch_policy(state);
  watch_messages(state, i18n, MessageSounds::provide());
  watch_join_requests(state, i18n);
  // The browser rings too (#2492): before, only the desktop watched for ringing calls, so a call
  // never rang in a browser tab and showed no notification while the tab was in the background.
  watch_calls(state, i18n, calls);
  if !tauri::is_available() {
    share_tab_focus(state);
  }
  if let Some(hub) = use_context::<MeetingsHub>() {
    watch_meetings(state, i18n, hub);
  }
  crate::calendar_reminders::start(state, i18n);
  crate::reminders::start(state, i18n);
  listen_for_actions(state, i18n);
}

impl CallAlertsCell {
  /// The user accepted or declined `conversation`'s call on this device.
  pub fn handled_here(&self, conversation: ConversationId) {
    self.0.update_value(|alerts| alerts.handled_here(conversation));
  }
}

// ---- Messages -------------------------------------------------------------------------------------

/// New messages, mentions and followed thread replies; withdrawn once read anywhere. Those that
/// notify play the message sound, once for a burst (#800).
fn watch_messages(state: AppState, i18n: I18n, sounds: MessageSounds) {
  let notifier = Notifier::default();
  let read_watcher = ReadWatcher::default();
  let page_mentions = PageMentionWatch::default();
  let settings = state.settings;
  Effect::new(move |_| {
    // Reading through the state subscribes to every backend change.
    let found = state.read(|backend| notifier.collect(backend));
    let mentioned = page_mentions.new_mentions(state.read(|backend| backend.page_mentions()));
    if !mentioned.is_empty() && is_notifying_tab() {
      let shown = page_mention_notifications(state, i18n, mentioned);
      if !shown.is_empty() {
        let prefs = settings.prefs.get_untracked().notifications;
        sounds.on_notifications(&prefs, state.call.phase.get_untracked() == CallPhase::Active);
      }
      leptos::task::spawn_local(async move {
        for notification in &shown {
          tauri::show_notification(notification).await;
        }
      });
    }
    let read = state.read(|backend| {
      let unread: Vec<(ConversationId, u32)> = all_conversations(backend)
        .iter()
        .map(|conversation| (conversation.id, conversation.unread_count))
        .collect();
      read_watcher.newly_read(&unread)
    });
    if !read.is_empty() {
      leptos::task::spawn_local(async move { tauri::withdraw_notifications(&read).await });
    }
    if found.is_empty() || !is_notifying_tab() {
      return;
    }
    let prefs = settings.prefs.get_untracked().notifications;
    let current = state.current_conversation_id();
    let is_in_front = is_window_in_front();
    let me = state.me().id;
    let notifications = state.read(|backend| {
      notifications_for(
        found,
        &prefs,
        backend,
        |conversation| {
          (is_in_front && current == Some(conversation)) || is_shown_in_other_tab(me, conversation)
        },
        prefs.maybe_dnd_until,
      )
    });
    if !notifications.is_empty() {
      let is_in_call = state.call.phase.get_untracked() == CallPhase::Active;
      sounds.on_notifications(&prefs, is_in_call);
    }
    let sound = notification_sound(prefs.message_sound);
    let mode = state.read(|backend| backend.push_content_mode());
    for notification in notifications {
      // A source's name always says it's a bot.
      let shown = |name: &String| {
        if notification.is_source {
          i18n.t_with("source-sender", &[("name", name)])
        } else {
          name.clone()
        }
      };
      let named = || Words {
        title: match &notification.title {
          NotificationTitle::Sender(name) => shown(name),
          NotificationTitle::InChannel { sender, channel } => i18n.t_with(
            "notify-in-channel",
            &[("name", &shown(sender)), ("channel", channel)],
          ),
          NotificationTitle::ThreadReply { sender } => {
            i18n.t_with("notify-thread-reply", &[("name", &shown(sender))])
          },
        },
        // Without the text the body says what happened; with neither, the title does.
        maybe_body: Some(i18n.t("notify-new-message")),
        maybe_picture: state.read(|backend| picture_of(backend, notification.picture)),
      };
      // Browsers have no text field in notifications.
      let maybe_reply = (notification.can_reply && tauri::is_available()).then(|| ReplyField {
        placeholder: i18n.t("notify-reply-placeholder"),
        send_label: i18n.t("notify-action-send"),
      });
      let shown = LimitedNotification::new(
        &mode,
        NotificationTag::conversation(notification.conversation),
        OsNotificationKind::Message,
        i18n.t("notify-new-message"),
      )
      .with_names(named)
      .with_text(|| notification.body.clone())
      .with_actions(vec![button(
        NotificationAction::MarkRead,
        i18n.t("notify-action-mark-read"),
      )])
      .with_reply(maybe_reply)
      .with_sound(sound);
      leptos::task::spawn_local(async move { tauri::show_notification(&shown).await });
    }
  });
  // Opening a conversation withdraws its notifications, also those of thread replies and a missed
  // call from there.
  Effect::new(move |_| {
    if let Some(conversation) = state.current_conversation_id() {
      let tags = [
        NotificationTag::conversation(conversation),
        NotificationTag::missed_call(conversation),
      ];
      leptos::task::spawn_local(async move { tauri::withdraw_tags(&tags).await });
    }
  });
}

/// "Anna mentioned you in the notes" for new mentions in channels' notes (issue #2361), by the
/// policy of a message that mentions the user; a click opens the page. Where the workspace policy
/// shows no names, only "New message".
fn page_mention_notifications(
  state: AppState,
  i18n: I18n,
  mentioned: Vec<PageMention>,
) -> Vec<LimitedNotification> {
  let prefs = state.settings.prefs.get_untracked().notifications;
  let me = state.me();
  let current = state.current_conversation_id();
  let is_in_front = is_window_in_front();
  let mode = state.read(|backend| backend.push_content_mode());
  let sound = notification_sound(prefs.message_sound);
  mentioned
    .into_iter()
    .filter_map(|mention| {
      let conversation = state.read(|backend| backend.conversation(mention.conversation))?;
      let is_viewing =
        (is_in_front && current == Some(conversation.id)) || is_shown_in_other_tab(me.id, conversation.id);
      if !notifies_page_mention(
        &prefs,
        &me,
        &conversation,
        mention.by,
        is_viewing,
        prefs.maybe_dnd_until,
      ) {
        return None;
      }
      let named = || {
        let sender = state
          .read(|backend| backend.user(mention.by))
          .map(|user| user.display_name)
          .unwrap_or_default();
        let subject = picture_subject(&conversation, mention.by);
        Words {
          title: conversation.name.clone(),
          maybe_body: Some(i18n.t_with("notify-mentioned-in-notes", &[("name", &sender)])),
          maybe_picture: state.read(|backend| picture_of(backend, subject)),
        }
      };
      let notification = LimitedNotification::new(
        &mode,
        NotificationTag::notes(conversation.id, mention.maybe_page.as_ref()),
        OsNotificationKind::Message,
        i18n.t("notify-new-message"),
      )
      .with_names(named)
      .with_sound(sound);
      Some(notification)
    })
    .collect()
}

// ---- Join requests --------------------------------------------------------------------------------

/// Admins asking to join a channel the user owns (admin.md §2.4): one notification per request,
/// with Approve where the verified roster lists the admin and Decline always; withdrawn once the
/// request is gone. Each device notifies once per request, also across restarts.
fn watch_join_requests(state: AppState, i18n: I18n) {
  let alerts = StoredValue::new_local(None::<JoinRequestAlerts>);
  Effect::new(move |_| {
    let requests = state.read(|backend| backend.join_requests());
    // Only the tab that notifies keeps the record (tabs share it): another tab marking a request
    // as notified would keep the notifying one from ever showing it.
    if !is_notifying_tab() {
      return;
    }
    let key = format!("{JOIN_REQUESTS_KEY}{}", state.me().id);
    let Some(changes) = alerts.try_update_value(|maybe_alerts| {
      let alerts = maybe_alerts.get_or_insert_with(|| {
        load_string(&key)
          .map(|text| JoinRequestAlerts::from_json(&text))
          .unwrap_or_default()
      });
      let changes = alerts.update(&requests);
      store_string(&key, &alerts.to_json());
      changes
    }) else {
      return;
    };
    if changes == AlertChanges::default() {
      return;
    }
    let mode = state.read(|backend| backend.push_content_mode());
    let shown: Vec<LimitedNotification> = changes
      .new
      .iter()
      .map(|request| {
        state.read(|backend| {
          join_request_notification(i18n, request, &mode, || {
            named_join_request(backend, i18n, request)
          })
        })
      })
      .collect();
    let gone = changes.gone;
    leptos::task::spawn_local(async move {
      if !gone.is_empty() {
        tauri::withdraw_tags(&gone).await;
      }
      for notification in &shown {
        tauri::show_notification(notification).await;
      }
    });
  });
}

/// The answers are only there with the names: nobody decides about a person they can't see. Without
/// them a click opens Activity.
fn join_request_notification(
  i18n: I18n,
  request: &JoinRequest,
  mode: &PushContentMode,
  named: impl FnOnce() -> Words,
) -> LimitedNotification {
  let mut actions = Vec::new();
  if mode.shows_names() {
    if request.standing == JoinRequestStanding::Approvable {
      actions.push(button(
        NotificationAction::Approve,
        i18n.t("join-request-approve"),
      ));
    }
    actions.push(button(
      NotificationAction::Decline,
      i18n.t("join-request-decline"),
    ));
  }
  LimitedNotification::new(
    mode,
    join_request_tag(request),
    OsNotificationKind::JoinRequest,
    i18n.t("notify-join-request-unnamed"),
  )
  .with_names(named)
  .with_actions(actions)
}

fn named_join_request(backend: &dyn Backend, i18n: I18n, request: &JoinRequest) -> Words {
  let channel = backend
    .conversation(request.conversation)
    .map(|conversation| format!("#{}", conversation.name))
    .unwrap_or_default();
  Words {
    title: i18n.t_with(
      "notify-join-request",
      &[("name", &named(request)), ("channel", &channel)],
    ),
    maybe_body: Some(i18n.t("notify-join-request-body")),
    maybe_picture: picture_of(backend, PictureSubject::Person(request.user)),
  }
}

/// The admin's name with the username, so two people with one name differ.
fn named(request: &JoinRequest) -> String {
  match &request.maybe_username {
    Some(username) => format!("{} (@{username})", request.user_name),
    None => request.user_name.clone(),
  }
}

fn on_join_request_action(state: AppState, conversation: &str, user: &str, action: NotificationAction) {
  let (Ok(conversation), Ok(user)) = (conversation.parse(), user.parse()) else {
    return;
  };
  // Only while the request still waits (and, for Approve, may be approved here): a notification
  // left over from before is no reason to add anybody.
  let maybe_request = state.read(|backend| {
    backend
      .join_requests()
      .into_iter()
      .find(|request| request.conversation == conversation && request.user == user)
  });
  match (action, maybe_request) {
    (NotificationAction::Approve, Some(request)) if request.standing == JoinRequestStanding::Approvable => {
      // One click shares no more than a self-join would: history from the join on.
      state.write(|backend| {
        backend.approve_admin_join(conversation, user, teamcraft_proto::HistoryPolicy::FromJoin)
      });
    },
    (NotificationAction::Decline, Some(_)) => {
      state.write(|backend| backend.decline_admin_join(conversation, user));
    },
    _ => state.open_activity(),
  }
}

// ---- Calls ----------------------------------------------------------------------------------------

/// A ringing call gets the ringtone and, while the window is not in front, the incoming-call window
/// (desktop, a setting, on by default) or else a notification with Accept and Decline, and an
/// attention request (#650). Leaving the window while it rings shows them then; coming back takes
/// them away again (the in-app card is on screen). All of it stops the moment the call stops
/// ringing here, and an unanswered call leaves a missed-call notification. In the browser only the
/// tab that notifies does this (#2492), so several open tabs ring once.
fn watch_calls(state: AppState, i18n: I18n, cell: CallAlertsCell) {
  let here = Rc::new(RefCell::new(RingingHere::default()));
  {
    let here = here.clone();
    Effect::new(move |_| {
      let incoming = state.read(|backend| backend.incoming_calls());
      let me = state.me().id;
      let alerts = cell.0.try_update_value(|alerts| {
        alerts.update(&incoming, |call| {
          let participants: Vec<_> = state
            .read(|backend| backend.call_participants(call.conversation))
            .into_iter()
            .map(|participant| participant.user)
            .collect();
          let maybe_participants = (!participants.is_empty()).then_some(participants.as_slice());
          ring_end(call, me, maybe_participants)
        })
      });
      for alert in alerts.unwrap_or_default() {
        apply_call_alert(state, i18n, &here, alert);
      }
    });
  }
  // A policy that changes while it rings: worded again (the same tag replaces what shows).
  {
    let here = here.clone();
    let mode = Memo::new(move |_| state.read(|backend| backend.push_content_mode()));
    Effect::new(move |maybe_before: Option<PushContentMode>| {
      let mode = mode.get();
      if maybe_before.is_some_and(|before| before != mode) {
        let is_surfaced = !std::mem::take(&mut here.borrow_mut().surfaced).is_empty();
        if is_surfaced && !is_window_in_front() {
          untrack(|| surface_ringing(state, i18n, &here));
        }
      }
      mode
    });
  }
  for event in ["blur", "visibilitychange"] {
    let here = here.clone();
    on_window_event(event, move || {
      if !is_window_in_front() {
        surface_ringing(state, i18n, &here);
      }
    });
  }
  on_window_event("focus", move || {
    let surfaced = std::mem::take(&mut here.borrow_mut().surfaced);
    if !surfaced.is_empty() {
      for conversation in surfaced {
        hide_surfaced(conversation);
      }
      leptos::task::spawn_local(tauri::request_attention(false));
    }
  });
}

/// What the call watcher keeps about the calls ringing on this device.
#[derive(Default)]
struct RingingHere {
  /// Calls that play the ringtone.
  ringtone_for: Vec<ConversationId>,
  /// Every call ringing here, so leaving the window can still show them.
  calls: Vec<IncomingCall>,
  /// Calls shown outside the window right now (call window or notification).
  surfaced: Vec<ConversationId>,
}

fn apply_call_alert(state: AppState, i18n: I18n, here: &Rc<RefCell<RingingHere>>, alert: CallAlert) {
  match alert {
    CallAlert::Ring(call) => {
      if !is_notifying_tab() {
        return;
      }
      let prefs = state.settings.prefs.get_untracked().notifications;
      let Some(decision) = ring_decision(state, &call, prefs.plays_ringtone) else {
        return;
      };
      here.borrow_mut().calls.push(call);
      if decision.shows_notification {
        surface(state, i18n, here, &call);
      }
      // A second call while the user is in one rings only as a notification ("call waiting").
      let is_in_call = state.call.phase.get_untracked() == CallPhase::Active;
      if decision.plays_ringtone && !is_in_call {
        let was_silent = here.borrow().ringtone_for.is_empty();
        here.borrow_mut().ringtone_for.push(call.conversation);
        if was_silent {
          let speaker_id = state.settings.prefs.get_untracked().calls.speaker_id;
          leptos::task::spawn_local(tauri::set_ringtone(Some(tauri::Ringtone {
            speaker_id,
            volume_percent: prefs.ringtone_volume_percent,
            output: prefs.ringtone_output,
          })));
        }
      }
    },
    CallAlert::StopRinging(conversation) => {
      let (had_ringtone, has_ringtone) = {
        let mut here = here.borrow_mut();
        let had_ringtone = !here.ringtone_for.is_empty();
        here.ringtone_for.retain(|other| *other != conversation);
        here.calls.retain(|call| call.conversation != conversation);
        here.surfaced.retain(|other| *other != conversation);
        (had_ringtone, !here.ringtone_for.is_empty())
      };
      // Withdrawn also when not surfaced by this page: one may be left from before a reload.
      hide_surfaced(conversation);
      if had_ringtone && !has_ringtone {
        leptos::task::spawn_local(tauri::set_ringtone(None));
      }
      if state.read(|backend| backend.incoming_calls().is_empty()) {
        leptos::task::spawn_local(tauri::request_attention(false));
      }
    },
    CallAlert::Missed(call) => {
      if is_window_in_front() || !is_notifying_tab() {
        // The card was on screen; the call history lists it.
        return;
      }
      let decision = with_ring_input(state, &call, decide_missed);
      if decision != Some(Decision::Notify) {
        return;
      }
      let shown = missed_call_notification(state, i18n, &call);
      leptos::task::spawn_local(async move { tauri::show_notification(&shown).await });
    },
  }
}

/// The window went to the background while calls ring: shows those the rules let through.
fn surface_ringing(state: AppState, i18n: I18n, here: &Rc<RefCell<RingingHere>>) {
  let waiting: Vec<IncomingCall> = {
    let here = here.borrow();
    here
      .calls
      .iter()
      .filter(|call| !here.surfaced.contains(&call.conversation))
      .copied()
      .collect()
  };
  let prefs = state.settings.prefs.get_untracked().notifications;
  for call in waiting {
    let is_shown =
      ring_decision(state, &call, prefs.plays_ringtone).is_some_and(|decision| decision.shows_notification);
    if is_shown {
      surface(state, i18n, here, &call);
    }
  }
}

/// Shows a ringing call outside the window: the incoming-call window where the setting is on and
/// the shell can open it, the notification otherwise; and asks for attention.
fn surface(state: AppState, i18n: I18n, here: &Rc<RefCell<RingingHere>>, call: &IncomingCall) {
  if here.borrow().surfaced.contains(&call.conversation) {
    return;
  }
  here.borrow_mut().surfaced.push(call.conversation);
  let prefs = state.settings.prefs.get_untracked().notifications;
  let maybe_window = prefs
    .shows_call_window
    .then(|| call_window(state, i18n, call))
    .flatten();
  let notification = incoming_call_notification(state, i18n, call);
  let conversation = call.conversation;
  let here = here.clone();
  leptos::task::spawn_local(async move {
    let is_window_shown = match maybe_window {
      Some(window) => tauri::show_call_window(&window).await,
      None => false,
    };
    // The shell brings the main window up when no notification can show either (#962).
    if !is_window_shown && let Err(failure) = tauri::try_show_notification(&notification).await {
      tracing::warn!(detail = %failure.detail, "could not show the incoming-call notification");
    }
    // It stopped ringing (or the user came back) while the shell showed it.
    if !here.borrow().surfaced.contains(&conversation) {
      hide_surfaced(conversation);
    }
  });
  leptos::task::spawn_local(tauri::request_attention(true));
}

/// Takes a ringing call's window and notification away.
fn hide_surfaced(conversation: ConversationId) {
  let tag = NotificationTag::call(conversation);
  leptos::task::spawn_local(async move {
    tauri::close_call_window(&tag).await;
    tauri::withdraw_tags(&[tag]).await;
  });
}

/// Runs `decide` on the policy input of a call; `None` when the conversation is unknown.
/// How `call` rings here: the rules of a direct message from the caller, or, in a conversation
/// this device doesn't know yet, as an unmuted one (`None`: the in-app card only).
fn ring_decision(state: AppState, call: &IncomingCall, wants_ringtone: bool) -> Option<RingDecision> {
  match with_ring_input(state, call, |input| decide_ring(input, wants_ringtone)) {
    Some(maybe_decision) => maybe_decision,
    None => {
      tracing::debug!(conversation_id = %call.conversation, "a call rings in a conversation not synced yet");
      Some(decide_ring_unknown(is_window_in_front(), wants_ringtone))
    },
  }
}

fn with_ring_input<T>(
  state: AppState,
  call: &IncomingCall,
  decide: impl FnOnce(&RingInput) -> T,
) -> Option<T> {
  let conversation = state.read(|backend| backend.conversation(call.conversation))?;
  let me = state.me();
  let prefs = state.settings.prefs.get_untracked().notifications;
  let now = now_ms();
  let input = RingInput {
    prefs: &prefs,
    me: &me,
    conversation: &conversation,
    caller: call.caller,
    now,
    is_window_in_front: is_window_in_front(),
    utc_offset_minutes: local_utc_offset_minutes(now),
    maybe_dnd_until: prefs.maybe_dnd_until,
  };
  Some(decide(&input))
}

fn incoming_call_notification(state: AppState, i18n: I18n, call: &IncomingCall) -> LimitedNotification {
  let mut actions = vec![button(
    NotificationAction::AcceptAudio,
    i18n.t("incoming-accept-audio"),
  )];
  // As on the in-app card: the desktop answers video calls with audio first.
  if !tauri::is_available() {
    actions.push(button(
      NotificationAction::AcceptVideo,
      i18n.t("incoming-accept-video"),
    ));
  }
  actions.push(button(NotificationAction::Decline, i18n.t("incoming-decline")));
  state.read(|backend| {
    call_notification(
      i18n,
      &backend.push_content_mode(),
      NotificationTag::call(call.conversation),
      OsNotificationKind::IncomingCall,
      "incoming-title",
      || CallerWords::of(backend, call, incoming_text_key(call)),
    )
    .with_actions(actions)
  })
}

fn missed_call_notification(state: AppState, i18n: I18n, call: &IncomingCall) -> LimitedNotification {
  state.read(|backend| {
    call_notification(
      i18n,
      &backend.push_content_mode(),
      NotificationTag::missed_call(call.conversation),
      OsNotificationKind::MissedCall,
      "notify-missed-call",
      || CallerWords::of(backend, call, "notify-missed-call-from"),
    )
    .with_actions(vec![button(
      NotificationAction::CallBack,
      i18n.t("notify-action-call-back"),
    )])
  })
}

/// Who calls, for the second line of a call's notification.
struct CallerWords {
  /// The text that names the caller.
  key: &'static str,
  /// `None` for somebody this device doesn't know.
  maybe_name: Option<String>,
  maybe_picture: Option<NotificationPicture>,
}

impl CallerWords {
  fn of(backend: &dyn Backend, call: &IncomingCall, key: &'static str) -> Self {
    Self {
      key,
      maybe_name: backend.user(call.caller).map(|user| user.display_name),
      maybe_picture: picture_of(backend, PictureSubject::Person(call.caller)),
    }
  }
}

fn call_notification(
  i18n: I18n,
  mode: &PushContentMode,
  tag: NotificationTag,
  kind: OsNotificationKind,
  title_key: &str,
  caller: impl FnOnce() -> CallerWords,
) -> LimitedNotification {
  let title = i18n.t(title_key);
  LimitedNotification::new(mode, tag, kind, title.clone()).with_names(|| {
    let caller = caller();
    Words {
      title,
      maybe_body: caller
        .maybe_name
        .map(|name| i18n.t_with(caller.key, &[("name", &name)])),
      maybe_picture: caller.maybe_picture,
    }
  })
}

fn incoming_text_key(call: &IncomingCall) -> &'static str {
  if call.with_video {
    "incoming-video"
  } else {
    "incoming-audio"
  }
}

/// What the incoming-call window shows: the in-app card's content, in the app's theme. `None` when
/// the caller is unknown (the notification shows instead).
fn call_window(state: AppState, i18n: I18n, call: &IncomingCall) -> Option<CallWindow> {
  let caller = state.read(|backend| backend.user(call.caller))?;
  let mode = state.read(|backend| backend.push_content_mode());
  let theme = crate::call_mini::window_theme(state.settings.theme.get_untracked());
  Some(call_window_for(i18n, call, &caller, &mode, theme))
}

/// The window shows above other apps, where others may look: the workspace policy limits it like
/// the notification. Without names it says that somebody calls, on a neutral avatar.
fn call_window_for(
  i18n: I18n,
  call: &IncomingCall,
  caller: &User,
  mode: &PushContentMode,
  theme: CallWindowTheme,
) -> CallWindow {
  let (text, initials, avatar_hue) = if mode.shows_names() {
    let text = i18n.t_with(incoming_text_key(call), &[("name", &caller.display_name)]);
    (text, caller.initials(), caller.avatar_hue)
  } else {
    (i18n.t("notify-call-unknown"), String::new(), UNNAMED_CALLER_HUE)
  };
  CallWindow {
    tag: NotificationTag::call(call.conversation),
    title: i18n.t("incoming-title"),
    text,
    initials,
    avatar_hue,
    decline_label: i18n.t("incoming-decline"),
    accept_label: i18n.t("incoming-accept-audio"),
    theme,
  }
}

// ---- Meetings -------------------------------------------------------------------------------------

/// Reminders before and at the start of the user's meetings. One timer sleeps until the next
/// reminder; the list is read again when the gateway reports a meeting change, after a reconnect,
/// on wake, and right before showing a reminder, so a cancelled or moved meeting stays quiet.
fn watch_meetings(state: AppState, i18n: I18n, hub: MeetingsHub) {
  let watch = Rc::new(MeetingWatch {
    state,
    i18n,
    hub,
    timer: RefCell::new(None),
    admitters_synced_at: RefCell::new(std::collections::HashMap::new()),
  });
  // The list may change elsewhere (the meetings view, an RSVP) and so may the settings: plan again
  // without fetching.
  {
    let watch = watch.clone();
    Effect::new(move |_| {
      hub.meetings.track();
      state.settings.prefs.track();
      watch.plan_next();
    });
  }
  // Whoever knocked with the meeting link in a meeting without a lobby is let in by the
  // organizer's device as soon as the lobbies show them (e2ee.md §4.6, "Meeting guests").
  {
    // Guests of this user's meetings are told otherwise that the organizer's app needs an update.
    leptos::task::spawn_local(async move {
      if let Err(error) = hub.client().mark_admitter().await {
        tracing::warn!(%error, "could not tell the server that this app lets guests in");
      }
    });
    let started = StoredValue::new_local(std::collections::HashSet::new());
    Effect::new(move |_| {
      hub.lobbies.track();
      crate::components::meetings_view::admit_link_arrivals(state, i18n, hub, started);
    });
  }
  // In the call of somebody else's meeting, its lobby is read too: a host decides there, and an
  // admitter the organizer named lets people of the link in by itself (#1103). Entering the call
  // checks the organizer's signed admitters and reads the lobbies at once.
  {
    let watch = watch.clone();
    Effect::new(
      move |maybe_last: Option<std::collections::HashSet<teamcraft_proto::MeetingId>>| {
        let me = state.me().id;
        let maybe_call = state.read(|backend| backend.active_call().map(|active| active.conversation));
        let now = now_ms();
        let current: std::collections::HashSet<_> = hub.meetings.with(|all| {
          all
            .iter()
            .filter(|meeting| Some(meeting.conversation_id) == maybe_call)
            .filter(|meeting| meeting.organizer_user_id != me && !crate::meetings::is_over(meeting, now))
            .map(|meeting| meeting.id)
            .collect()
        });
        if maybe_last.as_ref() != Some(&current) {
          hub.in_call.set(current.clone());
          if let Some(conversation) = maybe_call.filter(|_| !current.is_empty()) {
            state.try_write(|backend| backend.check_meeting_admission(conversation));
            watch.check();
          }
        }
        current
      },
    );
  }
  // Made a co-host, or handed a meeting (#1720): said once. A meeting handed to this user gets its
  // hosts and admitters signed with this user's key right away, so links made from now on (with
  // this key) find the co-hosts and the admitters.
  Effect::new(move |maybe_last: Option<Vec<teamcraft_proto::MeetingResponse>>| {
    let current = hub.meetings.get();
    let me = state.me().id;
    if let Some(last) = maybe_last.filter(|last| !last.is_empty()) {
      use teamcraft_client_api::meeting_hosts::{MeetingRole, hosting_news};
      for news in hosting_news(&last, &current, me) {
        let key = if news.role == MeetingRole::Organizer {
          "meetings-now-organizer"
        } else {
          "meetings-now-co-host"
        };
        state.show_toast(i18n.t_with(key, &[("title", &news.title)]));
        if news.role != MeetingRole::Organizer {
          continue;
        }
        if let Some(meeting) = current.iter().find(|meeting| meeting.id == news.meeting) {
          let times = teamcraft_client_api::meeting_schedule::MeetingTimes::of(meeting);
          let (id, conversation) = (meeting.id, meeting.conversation_id);
          state.try_write(|backend| backend.sync_meeting_admitters(id, conversation, times));
        }
      }
    }
    current
  });
  // A meeting created, moved or cancelled elsewhere (gateway `meeting_update`), and a reconnect
  // (updates in between may be lost): read the list again now. This replaces a periodic refresh.
  {
    let watch = watch.clone();
    Effect::new(move |maybe_last: Option<u64>| {
      let revision = state.read(|backend| backend.meetings_revision());
      if maybe_last.is_some_and(|last| last != revision) {
        watch.check();
      }
      revision
    });
  }
  // Joined or swiped away on another device (gateway `meeting_notice_dismiss`, #1473): this
  // device's notice goes, and what it covered doesn't show here later.
  {
    let handled = StoredValue::new_local(std::collections::HashSet::new());
    Effect::new(move |_| {
      let dismissals = state.read(|backend| backend.meeting_notice_dismissals());
      take_down_dismissed(state, hub, &dismissals, handled);
    });
  }
  // Laptops sleep: on wake or reconnect the timer may be late or stale, so check now.
  for event in ["online", "pageshow"] {
    let watch = watch.clone();
    on_window_event(event, move || watch.check());
  }
  leptos::prelude::set_timeout(move || watch.check(), FIRST_MEETINGS_LOAD);
}

/// What the meeting reminders keep between checks.
struct MeetingWatch {
  state: AppState,
  i18n: I18n,
  hub: MeetingsHub,
  timer: RefCell<Option<TimeoutHandle>>,
  /// When this app last had the core compare the signed admitters of each of the user's meetings
  /// (#1103), so a busy list doesn't ask the server on every reload.
  admitters_synced_at: RefCell<std::collections::HashMap<teamcraft_proto::MeetingId, TimestampMs>>,
}

impl MeetingWatch {
  /// Fetches the list, shows what is due on it and plans the next check.
  fn check(self: &Rc<Self>) {
    let watch = self.clone();
    leptos::task::spawn_local(async move {
      // A timer of a shell that is gone (signed out): nothing to remind of any more.
      if !watch.is_alive() {
        return;
      }
      let me = watch.state.me().id;
      watch.hub.refresh(me, now_ms()).await;
      if !watch.is_alive() {
        return;
      }
      watch.keep_admitters_current(me);
      crate::meetings::finish_pending_edits(watch.state, watch.hub);
      remind_due(watch.state, watch.i18n, watch.hub);
      watch.plan_next();
    });
  }

  fn is_alive(&self) -> bool {
    self.state.is_alive() && !self.hub.clock.is_disposed()
  }

  /// The organizer's device keeps the signed admitters of the user's meetings that run or start
  /// within a day current: who is in the meeting chat's group changes, and a series' next meeting
  /// needs a list that lasts until its end (#1103). The core signs anew only when that differs.
  /// In the call of somebody else's meeting the device reads the organizer's list again, so a
  /// change (the lobby turned off) counts from the next knock on.
  fn keep_admitters_current(&self, me: UserId) {
    let now = now_ms();
    let due = self
      .hub
      .meetings
      .with_untracked(|all| teamcraft_client_api::meeting_edits::admitters_due(all, me, now));
    let mut synced = self.admitters_synced_at.borrow_mut();
    for due in due {
      if synced
        .get(&due.meeting)
        .is_some_and(|at| now - at < teamcraft_client_api::meeting_edits::ADMITTERS_SYNC_INTERVAL_MS)
      {
        continue;
      }
      synced.insert(due.meeting, now);
      self
        .state
        .try_write(|backend| backend.sync_meeting_admitters(due.meeting, due.conversation, due.server_times));
    }
    let maybe_call = self
      .state
      .try_read(|backend| backend.active_call().map(|active| active.conversation))
      .flatten();
    let is_in_meeting_call = !self
      .hub
      .in_call
      .try_get_untracked()
      .unwrap_or_default()
      .is_empty();
    if let Some(conversation) = maybe_call.filter(|_| is_in_meeting_call) {
      self
        .state
        .try_write(|backend| backend.check_meeting_admission(conversation));
    }
  }

  fn plan_next(self: &Rc<Self>) {
    if let Some(handle) = self.timer.borrow_mut().take() {
      handle.clear();
    }
    let clock = self.hub.clock.get_untracked();
    let fired = load_fired(self.state);
    let server_now = clock.now(now_ms());
    let next = self.hub.meetings.with_untracked(|meetings| {
      ReminderSchedule {
        meetings,
        me: self.state.me().id,
        settings: reminder_settings(self.state),
      }
      .next_due_at(server_now, &fired)
    });
    let wait_ms = u64::try_from(clock.local_time_of(next) - now_ms()).unwrap_or(0);
    let watch = self.clone();
    match set_timeout_with_handle(move || watch.check(), Duration::from_millis(wait_ms)) {
      Ok(handle) => *self.timer.borrow_mut() = Some(handle),
      Err(_) => tracing::debug!("could not plan the next meeting reminder"),
    }
  }
}

/// Takes down the notices of meetings the user dealt with on another device, each once per page.
/// Every tab does it (a browser's push notice shows in any of them), unlike showing reminders.
fn take_down_dismissed(
  state: AppState,
  hub: MeetingsHub,
  dismissals: &[LiveMeetingNoticeDismissal],
  handled: StoredValue<std::collections::HashSet<LiveMeetingNoticeDismissal>, LocalStorage>,
) {
  let new: Vec<_> = dismissals
    .iter()
    .filter(|dismissal| !handled.with_value(|seen| seen.contains(*dismissal)))
    .copied()
    .collect();
  if new.is_empty() {
    return;
  }
  handled.update_value(|seen| seen.extend(new.iter().copied()));
  let server_now = hub.clock.get_untracked().now(now_ms());
  let mut fired = load_fired(state);
  let tags: Vec<_> = new
    .iter()
    .filter(|dismissal| fired.note_dismissed(dismissal, server_now))
    .map(|dismissal| NotificationTag::meeting(dismissal.meeting_id))
    .collect();
  store_string(&fired_key(state), &fired.to_json());
  if !tags.is_empty() {
    leptos::task::spawn_local(async move { tauri::withdraw_tags(&tags).await });
  }
}

/// Shows the reminders due now on the freshly loaded list and remembers them.
fn remind_due(state: AppState, i18n: I18n, hub: MeetingsHub) {
  if !is_notifying_tab() {
    return;
  }
  // A timer that fires a moment early (a re-measured clock) still counts.
  let server_now = hub.clock.get_untracked().now(now_ms()) + DUE_SLACK_MS;
  let mut fired = load_fired(state);
  let due = hub.meetings.with_untracked(|meetings| {
    ReminderSchedule {
      meetings,
      me: state.me().id,
      settings: reminder_settings(state),
    }
    .due(server_now, &fired)
  });
  if due.is_empty() {
    return;
  }
  let mode = state.read(|backend| backend.push_content_mode());
  for reminder in &due {
    fired.insert(reminder);
    let shown = meeting_notification(i18n, reminder, server_now, &mode);
    leptos::task::spawn_local(async move { tauri::show_notification(&shown).await });
  }
  fired.forget_old(server_now);
  store_string(&fired_key(state), &fired.to_json());
}

fn meeting_notification(
  i18n: I18n,
  reminder: &DueReminder,
  server_now: TimestampMs,
  mode: &PushContentMode,
) -> LimitedNotification {
  let minutes = ((reminder.starts_at - server_now).max(0) + 59_999) / 60_000;
  let title = match reminder.kind {
    ReminderKind::Before => i18n.t_with("notify-meeting-soon", &[("minutes", &minutes.to_string())]),
    ReminderKind::AtStart => i18n.t("notify-meeting-now"),
  };
  LimitedNotification::new(
    mode,
    NotificationTag::meeting(reminder.meeting),
    OsNotificationKind::MeetingReminder,
    title.clone(),
  )
  .with_names(|| Words {
    title,
    maybe_body: Some(reminder.title.clone()),
    maybe_picture: None,
  })
  .with_actions(vec![button(
    NotificationAction::JoinMeeting,
    i18n.t("meetings-join"),
  )])
}

fn reminder_settings(state: AppState) -> ReminderSettings {
  let prefs = state.settings.prefs.get_untracked().notifications;
  ReminderSettings {
    maybe_minutes_before: prefs.maybe_meeting_reminder_minutes,
    notifies_at_start: prefs.notifies_meeting_start,
  }
}

fn fired_key(state: AppState) -> String {
  format!("{FIRED_REMINDERS_KEY}{}", state.me().id)
}

fn load_fired(state: AppState) -> FiredReminders {
  load_string(&fired_key(state))
    .map(|text| FiredReminders::from_json(&text))
    .unwrap_or_default()
}

// ---- Actions --------------------------------------------------------------------------------------

/// Clicks and buttons: the desktop shell's event, or the service worker's message in a browser.
fn listen_for_actions(state: AppState, i18n: I18n) {
  if tauri::is_available() {
    tauri::listen_text(
      NOTIFICATION_ACTION_EVENT,
      move |payload| match serde_json::from_str::<NotificationActionEvent>(&payload) {
        Ok(event) => handle_action(state, i18n, event),
        Err(error) => tracing::debug!(%error, "unreadable notification action"),
      },
    );
    return;
  }
  let Some(container) = crate::service_worker::container() else {
    return;
  };
  let liveness = OwnerLiveness::of_current_owner();
  let listener = Closure::<dyn FnMut(web_sys::MessageEvent)>::new(move |message: web_sys::MessageEvent| {
    if !liveness.is_alive() {
      return;
    }
    let data = message.data();
    let text = |key: &str| {
      js_sys::Reflect::get(&data, &key.into())
        .ok()
        .and_then(|value| value.as_string())
    };
    if text("type").as_deref() != Some("notification_action") {
      return;
    }
    let (Some(tag), Some(action)) = (text("tag"), text("action")) else {
      return;
    };
    handle_action(
      state,
      i18n,
      NotificationActionEvent {
        tag: NotificationTag::from_raw(tag),
        action: NotificationAction::from_key(&action),
        maybe_text: text("text"),
      },
    );
  });
  if container
    .add_event_listener_with_callback("message", listener.as_ref().unchecked_ref())
    .is_ok()
  {
    // Lives as long as the page.
    listener.forget();
  }
}

/// Carries out what the user chose in a notification (also usable by the tray menu).
pub fn handle_action(state: AppState, i18n: I18n, event: NotificationActionEvent) {
  match event.tag.target() {
    TagTarget::Conversation(id) => {
      if let Ok(conversation) = id.parse() {
        on_message_action(state, conversation, event.action, event.maybe_text);
      }
    },
    TagTarget::Call(id) => {
      if let Ok(conversation) = id.parse() {
        on_call_action(state, conversation, event.action);
      }
    },
    TagTarget::MissedCall(id) => {
      if let Ok(conversation) = id.parse::<ConversationId>() {
        state.open_conversation(conversation);
        if event.action == NotificationAction::CallBack {
          call_back(state, conversation);
        }
      }
    },
    TagTarget::Meeting(id) => on_meeting_action(state, i18n, &id, event.action),
    TagTarget::Calendar(id) => crate::calendar_reminders::handle_action(state, i18n, &id, event.action),
    TagTarget::JoinRequest { conversation, user } => {
      on_join_request_action(state, &conversation, &user, event.action);
    },
    TagTarget::Reminder(id) => crate::reminders::handle_action(state, i18n, &id, event.action),
    TagTarget::Notes {
      conversation,
      maybe_page,
    } => {
      if let Ok(conversation) = conversation.parse() {
        on_notes_action(state, conversation, maybe_page.as_deref(), event.action);
      }
    },
  }
}

/// A mention in a channel's notes: a click opens the page there (issue #2361). A page ID that
/// isn't one opens the first page.
fn on_notes_action(
  state: AppState,
  conversation: ConversationId,
  maybe_page: Option<&str>,
  action: NotificationAction,
) {
  if action.brings_window_up() {
    state.open_notes(conversation, maybe_page.and_then(CanvasPageId::parse));
  }
}

fn on_message_action(
  state: AppState,
  conversation: ConversationId,
  action: NotificationAction,
  maybe_text: Option<String>,
) {
  match action {
    NotificationAction::MarkRead => mark_read(state, conversation),
    NotificationAction::Reply => {
      let text = maybe_text.unwrap_or_default();
      if text.trim().is_empty() {
        return;
      }
      if needs_confirmation(state, conversation, &text) {
        // `@channel` in a big conversation needs the composer's confirmation: open it with the text.
        state.write(|backend| backend.set_draft(conversation, None, &text));
        state.open_conversation(conversation);
        return;
      }
      state.write(|backend| {
        backend.send_message(OutgoingMessage {
          maybe_client_message_id: None,
          conversation,
          maybe_thread: None,
          body: text,
          maybe_reply_to: None,
          maybe_reply_attachment: None,
          priority: MessagePriority::Normal,
          wants_acknowledgement: false,
          is_silent: false,
          also_send_to_channel: false,
          files: Vec::new(),
          link_preview: Default::default(),
        });
      });
      mark_read(state, conversation);
    },
    _ => state.open_conversation(conversation),
  }
}

fn needs_confirmation(state: AppState, conversation: ConversationId, text: &str) -> bool {
  let members = state
    .read(|backend| backend.conversation(conversation))
    .map_or(0, |conversation| conversation.member_ids.len());
  let threshold = state
    .settings
    .prefs
    .get_untracked()
    .notifications
    .confirm_channel_over;
  needs_channel_confirmation(text, members, threshold)
    || needs_group_confirmation(
      &group_mention_reach(
        text,
        &state.read(|backend| backend.mentionable_groups(conversation)),
      ),
      threshold,
    )
}

fn mark_read(state: AppState, conversation: ConversationId) {
  state.write(|backend| backend.mark_read(conversation));
  leptos::task::spawn_local(async move { tauri::withdraw_notifications(&[conversation]).await });
}

fn on_call_action(state: AppState, conversation: ConversationId, action: NotificationAction) {
  let maybe_call = state.read(|backend| {
    backend
      .incoming_calls()
      .into_iter()
      .find(|call| call.conversation == conversation)
  });
  let Some(call) = maybe_call else {
    // It stopped ringing meanwhile: show where it was.
    state.open_conversation(conversation);
    return;
  };
  match action {
    NotificationAction::AcceptAudio => state.accept_call(call, false),
    NotificationAction::AcceptVideo => state.accept_call(call, true),
    NotificationAction::Decline => {
      if state
        .call
        .incoming
        .get_untracked()
        .map(|incoming| incoming.conversation)
        == Some(conversation)
      {
        state.call.decline_incoming();
      } else {
        state.call.emit(crate::calls::CallEvent::Decline {
          conversation,
          call: call.call,
        });
      }
    },
    // A click on the notification: the in-app card is on screen now.
    _ => state.open_conversation(conversation),
  }
}

fn call_back(state: AppState, conversation: ConversationId) {
  if !state.read(|backend| backend.has_calls()) || state.call.phase.get_untracked() != CallPhase::Idle {
    return;
  }
  let kind = match state
    .read(|backend| backend.conversation(conversation))
    .map(|c| c.kind)
  {
    Some(crate::model::ConversationKind::Direct) | None => CallKind::Direct,
    Some(_) => CallKind::Group,
  };
  state.call.prepare(CallRequest { conversation, kind }, false);
}

fn on_meeting_action(state: AppState, i18n: I18n, id: &str, action: NotificationAction) {
  let maybe_conversation = use_context::<MeetingsHub>().and_then(|hub| {
    hub.meetings.with_untracked(|meetings| {
      meetings
        .iter()
        .find(|meeting| meeting.id.to_string() == id)
        .map(|meeting| meeting.conversation_id)
    })
  });
  match (action, maybe_conversation) {
    (NotificationAction::JoinMeeting, Some(conversation)) => {
      crate::components::meetings_view::join_meeting(state, i18n, conversation);
    },
    _ => state.view.set(MainView::Meetings),
  }
}

// ---- Tabs and windows -----------------------------------------------------------------------------

fn button(action: NotificationAction, label: String) -> NotificationButton {
  NotificationButton { action, label }
}

/// Whether this page shows notifications: always in the desktop app; in a browser only the tab
/// that owns the account's store, so several tabs notify once.
pub(crate) fn is_notifying_tab() -> bool {
  #[cfg(target_arch = "wasm32")]
  {
    tauri::is_available() || crate::web_core::is_notifying_tab()
  }
  #[cfg(not(target_arch = "wasm32"))]
  {
    true
  }
}

/// The window is focused and visible.
pub(crate) fn is_window_in_front() -> bool {
  web_sys::window()
    .and_then(|window| window.document())
    .is_some_and(|document| {
      document.has_focus().unwrap_or(false)
        && document.visibility_state() == web_sys::VisibilityState::Visible
    })
}

/// Browser: records which conversation this tab shows while it is in front, for the tab that
/// notifies (another tab of the same browser).
fn share_tab_focus(state: AppState) {
  let me = state.me().id;
  let record = move || {
    let maybe_conversation = state.current_conversation_id().filter(|_| is_window_in_front());
    let key = format!("{TAB_FOCUS_KEY}{me}");
    match maybe_conversation {
      Some(conversation) => store_string(&key, &format!("{conversation}|{}", now_ms())),
      None => {
        // Only clear what this tab wrote: another tab may be in front now.
        if !is_window_in_front()
          && load_string(&key).is_some_and(|value| {
            state
              .current_conversation_id()
              .is_some_and(|current| value.starts_with(&format!("{current}|")))
          })
        {
          store_string(&key, "");
        }
      },
    }
  };
  Effect::new(move |_| {
    state.view.track();
    record();
  });
  for event in ["focus", "blur", "pagehide"] {
    on_window_event(event, record);
  }
  // Only a tab in front has a record to renew; blur and pagehide end it when it leaves.
  crate::reactive::use_interval_while_visible(TAB_FOCUS_RENEW_MS, record);
}

/// Whether another tab of this browser shows `conversation` in front right now.
fn is_shown_in_other_tab(me: crate::model::UserId, conversation: ConversationId) -> bool {
  if tauri::is_available() {
    return false;
  }
  let Some(value) = load_string(&format!("{TAB_FOCUS_KEY}{me}")) else {
    return false;
  };
  let Some((shown, at)) = value.split_once('|') else {
    return false;
  };
  let is_fresh = at
    .parse::<i64>()
    .is_ok_and(|at| now_ms().saturating_sub(at) < TAB_FOCUS_FRESH_MS);
  is_fresh && shown == conversation.to_string()
}

fn on_window_event(event: &str, callback: impl Fn() + 'static) {
  let Some(window) = web_sys::window() else { return };
  let liveness = OwnerLiveness::of_current_owner();
  let closure = Closure::<dyn FnMut()>::new(move || {
    if liveness.is_alive() {
      callback();
    }
  });
  if window
    .add_event_listener_with_callback(event, closure.as_ref().unchecked_ref())
    .is_ok()
  {
    // Lives as long as the page.
    closure.forget();
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::backend::ChatBackend;
  use crate::i18n::Locale;
  use crate::mock::MockBackend;
  use crate::model::id_from_raw;

  const NOW: TimestampMs = 1_792_540_800_000;

  #[test]
  fn a_join_request_names_and_answers_only_with_names() {
    each_mode(|i18n, mode| {
      let request = JoinRequest {
        conversation: id_from_raw(1),
        user: id_from_raw(2),
        user_name: "Alice".into(),
        maybe_username: None,
        requested_at: NOW,
        expires_at: NOW + 1,
        standing: JoinRequestStanding::Approvable,
      };
      let shown = join_request_notification(i18n, &request, mode, || Words {
        title: "Alice asks to join #planning".into(),
        maybe_body: Some("As a workspace admin.".into()),
        maybe_picture: Some(picture()),
      });
      if mode.shows_names() {
        assert_eq!(shown.worded().title, "Alice asks to join #planning", "{mode:?}");
        assert_eq!(shown.worded().actions.len(), 2, "{mode:?}");
      } else {
        assert_eq!(shown.worded().title, "An admin asks to join a private channel");
        assert_eq!(shown.worded().maybe_body, None, "{mode:?}");
        assert_eq!(shown.worded().maybe_picture, None, "{mode:?}");
        assert!(shown.worded().actions.is_empty(), "{mode:?}");
      }
    });
  }

  #[test]
  fn a_call_names_the_caller_only_with_names() {
    each_mode(|i18n, mode| {
      for (kind, title, key) in [
        (
          OsNotificationKind::IncomingCall,
          "incoming-title",
          "incoming-audio",
        ),
        (
          OsNotificationKind::MissedCall,
          "notify-missed-call",
          "notify-missed-call-from",
        ),
      ] {
        let shown = call_notification(i18n, mode, NotificationTag::call(1), kind, title, || {
          CallerWords {
            key,
            maybe_name: Some("Alice".into()),
            maybe_picture: Some(picture()),
          }
        });
        assert_eq!(shown.worded().title, i18n.t(title), "{mode:?}");
        let maybe_body = mode.shows_names().then(|| i18n.t_with(key, &[("name", "Alice")]));
        assert_eq!(shown.worded().maybe_body, maybe_body, "{mode:?}");
        assert_eq!(
          shown.worded().maybe_picture.is_some(),
          mode.shows_names(),
          "{mode:?}"
        );
      }
    });
  }

  #[test]
  fn the_call_window_follows_the_policy_like_the_notification() {
    let backend = MockBackend::new(NOW);
    let caller = backend.me();
    each_mode(|i18n, mode| {
      let call = IncomingCall {
        conversation: id_from_raw(1),
        caller: caller.id,
        call: id_from_raw(3),
        with_video: true,
      };
      let window = call_window_for(i18n, &call, &caller, mode, CallWindowTheme::System);
      if mode.shows_names() {
        assert!(window.text.contains(&caller.display_name), "{mode:?}");
        assert_eq!(window.initials, caller.initials(), "{mode:?}");
        assert_eq!(window.avatar_hue, caller.avatar_hue, "{mode:?}");
      } else {
        assert_eq!(window.text, "Someone is calling you", "{mode:?}");
        assert_eq!(window.initials, "", "{mode:?}");
        assert_eq!(window.avatar_hue, UNNAMED_CALLER_HUE, "{mode:?}");
      }
    });
  }

  #[test]
  fn a_meeting_reminder_shows_the_title_only_with_names() {
    each_mode(|i18n, mode| {
      let reminder = DueReminder {
        meeting: id_from_raw(1),
        kind: ReminderKind::AtStart,
        title: "Budget".into(),
        starts_at: NOW,
      };
      let shown = meeting_notification(i18n, &reminder, NOW, mode);
      assert_eq!(shown.worded().title, i18n.t("notify-meeting-now"), "{mode:?}");
      let maybe_title = mode.shows_names().then_some("Budget");
      assert_eq!(shown.worded().maybe_body.as_deref(), maybe_title, "{mode:?}");
    });
  }

  fn each_mode(check: impl Fn(I18n, &PushContentMode)) {
    Owner::new().with(|| {
      let i18n = I18n::new(Locale::En);
      for mode in [
        PushContentMode::Full,
        PushContentMode::Sender,
        PushContentMode::Generic,
        PushContentMode::Unknown("later".into()),
      ] {
        check(i18n, &mode);
      }
    });
  }

  fn picture() -> NotificationPicture {
    NotificationPicture {
      shape: teamcraft_client_api::os_notify::PictureShape::Circle,
      maybe_key: None,
      maybe_fallback_png: None,
    }
  }
}
