//! Runs the slash commands of the composer (see `slash.rs`) against the backend.

use leptos::prelude::*;
use teamcraft_client_api::actions::ChannelChanges;
use teamcraft_client_api::custom_status::is_allowed;
use teamcraft_client_api::meeting_schedule::{MeetingTimes, ScheduleNote};
use teamcraft_client_api::reminders::{ReminderCommand, text_refusal, time_refusal};
use teamcraft_proto::{HistoryPolicy, IdempotencyKey, Permission, Role};

use crate::channel_access::{can_create_poll_in, may_now};
use crate::clock::{end_of_local_day, format_date_time, now_ms};
use crate::feedback::{PendingAction, reminder_refusal_key};
use crate::i18n::I18n;
use crate::meetings::MeetingsHub;
use crate::model::{ConversationId, CustomStatus, StatusExpiry, User};
use crate::prefs::{ConversationNotify, MuteFor};
use crate::reminders::due_time;
use crate::slash::{CommandContext, ReminderTime, SlashCommand, SlashError, StatusChange, Unavailable};
use crate::state::{AppState, Overlay};
use teamcraft_client_api::entry_rules::{LeaveChoice, channel_leave};

// Markdown source: the backslash and both underscores are escaped so they show as typed.
const SHRUG: &str = "¯\\\\\\_(ツ)\\_/¯";
const MS_PER_DAY: i64 = 86_400_000;

/// What the composer shows after a command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
  Text(String),
  Help,
}

/// Something that may close the notice above the composer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeEvent<'a> {
  Escape,
  /// A press anywhere outside the composer.
  PointerOutside,
  /// A message went out.
  Sent,
  CloseButton,
  /// The user changed the text; this is what it reads now.
  Edited(&'a str),
}

impl Notice {
  /// Whether `event` closes the notice. The command list of `/help` also goes once the text no
  /// longer asks for it; a short answer stays while the user types on.
  pub fn closes_on(&self, event: NoticeEvent) -> bool {
    match event {
      NoticeEvent::Escape | NoticeEvent::PointerOutside | NoticeEvent::Sent | NoticeEvent::CloseButton => {
        true
      },
      NoticeEvent::Edited(text) => match self {
        Self::Help => !text.trim_start().to_lowercase().starts_with("/help"),
        Self::Text(_) => false,
      },
    }
  }
}

/// What the composer's `/` button does: it types the slash that opens the command list (the list
/// is the help), or closes the list again. Commands only work at the start of a message, so with
/// text in the composer it has nothing to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandButton {
  Open,
  Close,
  Unavailable,
}

impl CommandButton {
  pub fn of(is_blank: bool, is_command_list_open: bool) -> Self {
    match (is_command_list_open, is_blank) {
      (true, _) => Self::Close,
      (false, true) => Self::Open,
      (false, false) => Self::Unavailable,
    }
  }
}

/// What running a command asks of the composer.
pub enum Outcome {
  /// Nothing to send; show this.
  Notice(Notice),
  /// Send this text as a message.
  Send(String),
  /// Not done, and why; the text stays in the composer.
  Refused(String),
  Done,
}

pub fn explain_error(i18n: I18n, error: &SlashError) -> String {
  match error {
    SlashError::MissingArgument(hint) => i18n.t_with("slash-missing-argument", &[("usage", hint)]),
    SlashError::BadReminderTime => i18n.t("slash-bad-reminder"),
  }
}

pub fn run(state: AppState, i18n: I18n, conversation: ConversationId, command: SlashCommand) -> Outcome {
  let text = |key: &str| Outcome::Notice(Notice::Text(i18n.t(key)));
  // Typed where it can't work (outside a channel, without the right): the server would refuse it
  // (#648, #692), so say why instead.
  match command.check(context(state, conversation)) {
    Ok(()) => {},
    Err(Unavailable::NotAChannel) => return text("slash-channel-only"),
    Err(Unavailable::NotAllowed) => return text("slash-not-allowed"),
  }
  match command {
    SlashCommand::Presence(presence) => {
      state.write(|backend| backend.set_presence(presence));
      Outcome::Done
    },
    SlashCommand::Status(StatusChange::Clear) => {
      state.write(|backend| backend.set_custom_status(None));
      text("slash-status-cleared")
    },
    SlashCommand::Status(StatusChange::Set { emoji, text: status }) => {
      let status = CustomStatus {
        emoji,
        text: status,
        expiry: StatusExpiry::Never,
        maybe_expires_at: None,
      };
      // The server would refuse it; say why instead of failing later.
      let policy = state.read(|backend| backend.presence_policy());
      if !is_allowed(&policy, &status) {
        return text(if policy.statuses_enabled {
          "slash-status-presets-only"
        } else {
          "slash-status-disabled"
        });
      }
      state.write(|backend| backend.set_custom_status(Some(status)));
      text("slash-status-set")
    },
    SlashCommand::Topic(topic) => change_channel(
      state,
      conversation,
      ChannelChanges {
        maybe_topic: Some(topic),
        ..ChannelChanges::default()
      },
    ),
    SlashCommand::Purpose(description) => change_channel(
      state,
      conversation,
      ChannelChanges {
        maybe_description: Some(description),
        ..ChannelChanges::default()
      },
    ),
    SlashCommand::Rename(name) => change_channel(
      state,
      conversation,
      ChannelChanges {
        maybe_name: Some(name),
        ..ChannelChanges::default()
      },
    ),
    SlashCommand::Join(name) => join_channel(state, i18n, conversation, &name),
    SlashCommand::Open(name) => match find_conversation(state, &name) {
      Some(found) => {
        state.open_conversation(found);
        Outcome::Done
      },
      None => Outcome::Notice(Notice::Text(i18n.t_with("slash-not-found", &[("name", &name)]))),
    },
    SlashCommand::Leave => {
      let roles = state.read(|backend| backend.channel_roles(conversation));
      let leave = state
        .read(|backend| backend.conversation(conversation))
        .map(|found| channel_leave(&found, state.me().id, &roles));
      // Leaving deletes the channel: that takes the menu's confirmation.
      if leave == Some(LeaveChoice::LastMember) {
        return Outcome::Notice(Notice::Text(i18n.t("slash-leave-last-member")));
      }
      state.leave_with_undo(conversation, left_text(state, i18n, conversation), false);
      Outcome::Done
    },
    SlashCommand::Kick(name) => match find_person(state, &name) {
      Some(person) => {
        state.write(|backend| backend.remove_member(conversation, person.id));
        Outcome::Notice(Notice::Text(
          i18n.t_with("slash-kicked", &[("name", &person.display_name)]),
        ))
      },
      None => Outcome::Notice(Notice::Text(i18n.t_with("slash-not-found", &[("name", &name)]))),
    },
    SlashCommand::Invite(name) => match find_person(state, &name) {
      Some(person) => {
        state
          .write(|backend| backend.add_member_with_history(conversation, person.id, HistoryPolicy::FromJoin));
        Outcome::Notice(Notice::Text(
          i18n.t_with("slash-invited", &[("name", &person.display_name)]),
        ))
      },
      None => Outcome::Notice(Notice::Text(i18n.t_with("slash-not-found", &[("name", &name)]))),
    },
    SlashCommand::Msg { user, text: body } => match find_person(state, &user) {
      Some(person) => {
        state.open_direct(person.id);
        if body.is_empty() {
          Outcome::Done
        } else {
          // The conversation may not exist yet; the text goes out once the user is in it.
          Outcome::Notice(Notice::Text(i18n.t("slash-msg-send-there")))
        }
      },
      None => Outcome::Notice(Notice::Text(i18n.t_with("slash-not-found", &[("name", &user)]))),
    },
    SlashCommand::GroupMsg(_) => text("slash-groupmsg-unsupported"),
    SlashCommand::Mute => {
      let id = conversation.to_string();
      state.settings.prefs.update(|prefs| {
        let mut entry = prefs.notifications.conversation(&id);
        entry.mute = if entry.mute == MuteFor::Off {
          MuteFor::Forever
        } else {
          MuteFor::Off
        };
        prefs
          .notifications
          .set_conversation(&id, ConversationNotify { ..entry });
      });
      let is_muted = state
        .settings
        .prefs
        .with_untracked(|prefs| prefs.notifications.is_muted(&id));
      text(if is_muted { "slash-muted" } else { "slash-unmuted" })
    },
    SlashCommand::Me(action) => Outcome::Send(format!("_{action}_")),
    SlashCommand::Shrug(body) => Outcome::Send(if body.is_empty() {
      SHRUG.to_owned()
    } else {
      format!("{body} {SHRUG}")
    }),
    SlashCommand::Code(code) => Outcome::Send(format!("```\n{code}\n```")),
    SlashCommand::Settings => {
      state.open_settings();
      Outcome::Done
    },
    SlashCommand::Shortcuts => {
      state.overlay.set(Overlay::Shortcuts);
      Outcome::Done
    },
    SlashCommand::Help => Outcome::Notice(Notice::Help),
    SlashCommand::Remind { when, text: body } => remind(state, i18n, when, body),
    SlashCommand::Meet => start_meeting(state, i18n),
    SlashCommand::Poll => {
      state.overlay.set(Overlay::NewPoll(conversation));
      Outcome::Done
    },
  }
}

/// Where the composer of `conversation` is and what the user may do there, read once.
pub fn context(state: AppState, conversation: ConversationId) -> CommandContext {
  let is_channel = state
    .read(|backend| backend.conversation(conversation))
    .is_some_and(|conv| conv.has_channel_settings());
  CommandContext {
    is_channel,
    can_change_channel: is_channel && may_now(state, conversation, &Permission::ManageChannelProperties),
    can_manage_members: is_channel && may_now(state, conversation, &Permission::ManageMembers),
    is_guest: state.read(|backend| backend.my_role()) == Role::Guest,
    can_create_poll: can_create_poll_in(state, conversation),
  }
}

fn change_channel(state: AppState, conversation: ConversationId, changes: ChannelChanges) -> Outcome {
  state.write(|backend| backend.update_channel(conversation, changes));
  Outcome::Done
}

fn join_channel(state: AppState, i18n: I18n, current: ConversationId, name: &str) -> Outcome {
  let space = state
    .read(|backend| backend.conversation(current))
    .and_then(|conversation| conversation.maybe_space)
    .unwrap_or_else(|| state.space.get_untracked());
  let found = state.read(|backend| {
    backend
      .browse_channels(space)
      .into_iter()
      .find(|channel| channel.name.eq_ignore_ascii_case(name) && !channel.is_archived)
  });
  match found {
    Some(channel) => {
      let conversation = channel.conversation;
      // Set first: a backend that refuses at once calls the cleanup inside `run_or_else`.
      state.pending_open.set(Some(conversation));
      if !channel.is_member {
        // A refused join shows its error and forgets the open (issues #322, #328).
        PendingAction::new().run_or_else(
          || state.write(|backend| backend.join_channel(conversation)),
          move |_| state.forget_pending_open(conversation),
        );
      }
      Outcome::Done
    },
    None => Outcome::Notice(Notice::Text(i18n.t_with("slash-not-found", &[("name", name)]))),
  }
}

fn find_conversation(state: AppState, name: &str) -> Option<ConversationId> {
  state.read(|backend| {
    let mut all = Vec::new();
    for space in backend.spaces() {
      all.extend(backend.space_conversations(space.id));
    }
    all.extend(backend.direct_conversations());
    all
      .into_iter()
      .find(|conversation| conversation.name.eq_ignore_ascii_case(name))
      .map(|conversation| conversation.id)
  })
}

/// A person by username or display name (case-insensitive).
pub fn find_person(state: AppState, name: &str) -> Option<User> {
  state.read(|backend| {
    backend
      .users()
      .into_iter()
      .find(|user| user.username.eq_ignore_ascii_case(name) || user.display_name.eq_ignore_ascii_case(name))
  })
}

fn remind(state: AppState, i18n: I18n, when: ReminderTime, text: String) -> Outcome {
  let now = now_ms();
  let start_of_today = end_of_local_day(now) - MS_PER_DAY;
  let local_due_at = due_time(when, now, start_of_today);
  let offset_ms = state.server_offset_ms.get_value();
  // "In 10 minutes" counts from the server's clock, "at 14:30" is what the clock here shows.
  let due_at = match when {
    ReminderTime::In { .. } => local_due_at.saturating_add(offset_ms),
    ReminderTime::At { .. } => local_due_at,
  };
  // Refused before the composer is cleared: the text stays to be fixed.
  if let Some(refusal) = text_refusal(&text).or_else(|| time_refusal(due_at, now.saturating_add(offset_ms))) {
    return Outcome::Refused(i18n.t(reminder_refusal_key(refusal)));
  }
  let time = format_date_time(due_at, i18n.locale().tag());
  // The toast says it once the core took it; a refusal is reported like any failure.
  PendingAction::new().run_and_then(
    || state.write(|backend| backend.reminder_command(ReminderCommand::RemindOfNote { text, due_at })),
    move || {
      if state.is_alive() {
        state.show_brief_toast(i18n.t_with("reminder-set", &[("time", &time)]));
      }
    },
  );
  Outcome::Done
}

fn start_meeting(state: AppState, i18n: I18n) -> Outcome {
  let Some(hub) = use_context::<MeetingsHub>() else {
    return Outcome::Notice(Notice::Text(i18n.t("slash-meet-unavailable")));
  };
  let client = hub.client();
  let scope = untrack(|| state.maybe_scoped_space());
  leptos::task::spawn_local(async move {
    if let Ok(meeting) = client
      .start_instant(None, Vec::new(), scope, Some(IdempotencyKey::random()))
      .await
    {
      // The server makes the chat without encryption; an instant meeting invites nobody.
      // Gone only with the app; then the chat stays without encryption (nobody else founds it).
      state.try_write(|backend| {
        backend.set_up_meeting_chat(
          meeting.conversation_id,
          meeting.id,
          teamcraft_client_api::meeting_invitees::ChatInvitees::chosen(Vec::new()),
        )
      });
      // The times the server gave the meeting just started, bounded, are its schedule from here
      // (#1919).
      let server_times = MeetingTimes::of(&meeting);
      state.try_write(|backend| {
        backend.note_meeting_schedule(meeting.id, ScheduleNote::Started { server_times })
      });
      state.open_meetings();
    }
  });
  Outcome::Notice(Notice::Text(i18n.t("slash-meet-starting")))
}

/// "Left #name" for the undo toast.
pub fn left_text(state: AppState, i18n: I18n, conversation: ConversationId) -> String {
  let name = state
    .read(|backend| backend.conversation(conversation))
    .map(|conv| conv.name)
    .unwrap_or_default();
  i18n.t_with("channel-left-toast", &[("name", &name)])
}

#[cfg(test)]
mod tests {
  use super::*;

  mod notice {
    use super::*;

    #[test]
    fn every_notice_closes_on_escape_outside_press_send_and_its_button() {
      for notice in [Notice::Help, Notice::Text("Status set.".into())] {
        for event in [
          NoticeEvent::Escape,
          NoticeEvent::PointerOutside,
          NoticeEvent::Sent,
          NoticeEvent::CloseButton,
        ] {
          assert!(notice.closes_on(event), "{notice:?} on {event:?}");
        }
      }
    }

    #[test]
    fn the_command_list_stays_while_the_text_asks_for_it() {
      assert!(!Notice::Help.closes_on(NoticeEvent::Edited("/help")));
      assert!(!Notice::Help.closes_on(NoticeEvent::Edited("  /HELP")));
      assert!(Notice::Help.closes_on(NoticeEvent::Edited("/hel")));
      assert!(Notice::Help.closes_on(NoticeEvent::Edited("hello")));
      assert!(Notice::Help.closes_on(NoticeEvent::Edited("")));
    }

    #[test]
    fn a_short_answer_stays_while_typing() {
      assert!(!Notice::Text("Status set.".into()).closes_on(NoticeEvent::Edited("hello")));
    }
  }

  #[test]
  fn the_command_button_toggles_the_list_and_needs_an_empty_composer() {
    assert_eq!(CommandButton::of(true, false), CommandButton::Open);
    assert_eq!(
      CommandButton::of(false, true),
      CommandButton::Close,
      "the slash it typed"
    );
    assert_eq!(CommandButton::of(true, true), CommandButton::Close);
    assert_eq!(CommandButton::of(false, false), CommandButton::Unavailable);
  }
}
