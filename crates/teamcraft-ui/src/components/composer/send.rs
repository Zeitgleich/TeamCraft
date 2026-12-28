//! Sending what the composer holds: now, later, or as a voice message.

use leptos::prelude::*;

use teamcraft_client_api::actions::{MessagePriority, OutgoingFile, OutgoingLinkPreview, OutgoingMessage};
use teamcraft_client_api::scheduled::ScheduleCheck;
use teamcraft_proto::{ClientMessageId, DEFAULT_MAX_MENTIONS_PER_MESSAGE};

use crate::clock::format_date_time;
use crate::components::composer_commands::{self, NoticeEvent, Outcome};
use crate::components::composer_editor;
use crate::components::scheduled_view::refusal_text;
use crate::feedback::{PendingAction, run_or_undo};
use crate::i18n::{I18n, use_i18n};
use crate::large_files::Handover;
use crate::model::{ConversationId, ThreadId};
use crate::notifier::{
  GroupMentionReach, group_mention_reach, needs_channel_confirmation, needs_group_confirmation,
};
use crate::reactive::SetIfAlive;
use crate::slash::{self, Parsed};
use crate::state::{AppState, ReplyTarget};
use crate::unread_divider::DividerEvent;
use crate::view_part::view_part;
use crate::voice_recorder::ComposerKey;

use super::files::{Attachments, OutgoingFiles, SentFiles};
use super::notice::ComposerNotice;
use super::text::ComposerText;

/// What a message takes along besides its text and files. Every way out of the composer builds its
/// message here, so a new option is added in one place.
#[derive(Clone, Copy)]
pub(super) struct SendOptions {
  state: AppState,
  conversation: ConversationId,
  maybe_thread: Option<ThreadId>,
  pub(super) priority: RwSignal<MessagePriority>,
  pub(super) is_silent: RwSignal<bool>,
  pub(super) wants_acknowledgement: RwSignal<bool>,
  /// Thread replies can also be posted to the conversation itself.
  pub(super) also_send_to_channel: RwSignal<bool>,
}

impl SendOptions {
  pub(super) fn new(state: AppState, conversation: ConversationId, maybe_thread: Option<ThreadId>) -> Self {
    Self {
      state,
      conversation,
      maybe_thread,
      priority: RwSignal::new(MessagePriority::Normal),
      is_silent: RwSignal::new(false),
      wants_acknowledgement: RwSignal::new(false),
      also_send_to_channel: RwSignal::new(false),
    }
  }

  /// Only a channel's thread reply can also go to the channel: in a direct or group conversation
  /// everybody already sees the thread, so the choice would mean nothing.
  pub(super) fn maybe_channel_name(self) -> Option<String> {
    self
      .state
      .read(|backend| backend.conversation(self.conversation))
      .filter(|conv| conv.has_channel_settings())
      .map(|conv| format!("#{}", conv.name))
  }

  fn maybe_reply(self) -> Option<ReplyTarget> {
    self
      .state
      .reply_target
      .get_untracked()
      .filter(|target| target.conversation == self.conversation)
  }

  /// A message of `body` with the reply and the options as they are now.
  pub(super) fn message(self, body: String) -> OutgoingMessage {
    let maybe_reply = self.maybe_reply();
    let maybe_reply_attachment = maybe_reply
      .as_ref()
      .and_then(|target| target.maybe_image.as_ref())
      .map(|image| image.attachment);
    OutgoingMessage {
      maybe_client_message_id: None,
      conversation: self.conversation,
      maybe_thread: self.maybe_thread,
      body,
      maybe_reply_to: maybe_reply.map(|target| target.message),
      maybe_reply_attachment,
      priority: self.priority.get_untracked(),
      wants_acknowledgement: self.wants_acknowledgement.get_untracked(),
      is_silent: self.is_silent.get_untracked(),
      also_send_to_channel: self.maybe_thread.is_some()
        && self.maybe_channel_name().is_some()
        && self.also_send_to_channel.get_untracked(),
      files: Vec::new(),
      link_preview: OutgoingLinkPreview::AsShown,
    }
  }

  fn chosen(self) -> ChosenOptions {
    ChosenOptions {
      priority: self.priority.get_untracked(),
      is_silent: self.is_silent.get_untracked(),
      wants_acknowledgement: self.wants_acknowledgement.get_untracked(),
      also_send_to_channel: self.also_send_to_channel.get_untracked(),
    }
  }

  fn choose(self, options: ChosenOptions) {
    self.priority.try_set(options.priority);
    self.is_silent.try_set(options.is_silent);
    self.wants_acknowledgement.try_set(options.wants_acknowledgement);
    self.also_send_to_channel.try_set(options.also_send_to_channel);
  }

  /// The reply went with its message, after the composer was gone: one chosen since stays.
  fn forget_reply(self, maybe_sent: Option<&ReplyTarget>) {
    self.state.reply_target.try_update(|target| {
      if target.as_ref() == maybe_sent {
        *target = None;
      }
    });
  }

  /// Back to a plain message once one went out. `try_*`: a voice message is handed over in the
  /// background, and the composer may be gone by then.
  pub(super) fn reset(self) {
    self.state.reply_target.try_set(None);
    self.choose(ChosenOptions::default());
  }
}

/// What a refused message gives back to the composer.
struct SentMessage {
  /// As it was typed: a command before it ran, an emoticon before it became an emoji.
  typed: String,
  files: SentFiles,
  maybe_reply: Option<ReplyTarget>,
  options: ChosenOptions,
}

/// The [`SendOptions`] of one message.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ChosenOptions {
  priority: MessagePriority,
  is_silent: bool,
  wants_acknowledgement: bool,
  also_send_to_channel: bool,
}

/// The ways out of the composer.
#[derive(Clone, Copy)]
pub(super) struct Sending {
  state: AppState,
  i18n: I18n,
  conversation: ConversationId,
  maybe_thread: Option<ThreadId>,
  text: ComposerText,
  attachments: Attachments,
  options: SendOptions,
  notice: ComposerNotice,
  pub(super) is_menu_open: RwSignal<bool>,
  /// A message with @channel or a group mention notifying many people waits here until the user
  /// confirms.
  pending_confirm: RwSignal<Option<LargeMention>>,
  /// The time of a "Send later" while @channel waits for its confirmation.
  pending_schedule: RwSignal<Option<i64>>,
  /// This text's message ID until the server took it, so a retry after a lost answer holds one
  /// message (forms.md).
  schedule_attempt: StoredValue<Option<(String, ClientMessageId)>>,
  scheduling: PendingAction,
}

/// A send that would notify many people and waits for a confirmation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LargeMention {
  /// `@channel` and friends: how many people are in the conversation.
  Channel(usize),
  /// Group mentions: how many people they notify.
  Groups(usize),
}

impl LargeMention {
  fn text(self, i18n: crate::i18n::I18n) -> String {
    match self {
      Self::Channel(members) => i18n.t_with("composer-confirm-channel", &[("count", &members.to_string())]),
      Self::Groups(notified) if notified > DEFAULT_MAX_MENTIONS_PER_MESSAGE => i18n.t_with(
        "composer-confirm-group-capped",
        &[
          ("count", &notified.to_string()),
          ("cap", &DEFAULT_MAX_MENTIONS_PER_MESSAGE.to_string()),
        ],
      ),
      Self::Groups(notified) => i18n.t_with("composer-confirm-group", &[("count", &notified.to_string())]),
    }
  }
}

impl Sending {
  pub(super) fn new(
    state: AppState,
    i18n: I18n,
    key: ComposerKey,
    text: ComposerText,
    attachments: Attachments,
    options: SendOptions,
    notice: ComposerNotice,
  ) -> Self {
    Self {
      state,
      i18n,
      conversation: key.conversation,
      maybe_thread: key.maybe_thread,
      text,
      attachments,
      options,
      notice,
      is_menu_open: RwSignal::new(false),
      pending_confirm: RwSignal::new(None),
      pending_schedule: RwSignal::new(None),
      schedule_attempt: StoredValue::new(None),
      scheduling: PendingAction::new(),
    }
  }

  pub(super) fn send(self) {
    self.send_checked(false);
  }

  /// "Send later": the same way out of the composer, to the server to hold instead of the outbox
  /// (docs/scheduled-messages.md).
  pub(super) fn schedule(self, due_at: i64) {
    self.schedule_checked(due_at, false);
  }

  /// A voice message (#204): the take goes out as a message of its own, with the reply and the send
  /// options the composer holds; the text in the input stays.
  pub(super) fn send_voice(self) {
    let mut message = OutgoingMessage {
      // A voice message has no text, and the draft's preview stays with the draft.
      link_preview: OutgoingLinkPreview::MadeOnSend,
      ..self.options.message(String::new())
    };
    leptos::task::spawn_local(async move {
      match self.state.voice.take_file().await {
        Ok(None) => {},
        Ok(Some(file)) => {
          message.files.push(file);
          self.options.reset();
          self.state.try_write(|backend| backend.send_message(message));
          if self.maybe_thread.is_none() {
            self.state.jump_to_latest.try_update(|value| *value += 1);
            self.state.mark_read_on_send(self.conversation);
          }
          self.state.divider_event(self.conversation, DividerEvent::Sent);
        },
        Err(error) => {
          tracing::warn!(%error, "a voice message was not handed to the core");
          self
            .attachments
            .upload_error
            .set_if_alive(Some(self.i18n.t("voice-send-failed")));
        },
      }
    });
  }

  /// Another text is another message, also if the same words come back later.
  pub(super) fn forget_schedule_attempt(self) {
    self.schedule_attempt.set_value(None);
  }

  /// Whether a message waits for the user to confirm it.
  pub(super) fn is_asking_untracked(self) -> bool {
    self.pending_confirm.with_untracked(Option::is_some)
  }

  fn send_checked(self, is_confirmed: bool) {
    let Some(element) = self.text.editor.get_untracked() else {
      return;
    };
    let typed = composer_editor::markdown(&element);
    let mut body = typed.clone();
    if body.trim().is_empty() && !self.attachments.has_files_untracked() {
      return;
    }
    // A file the server held too long is gone: the user decides, nothing goes out without it unsaid.
    if self.attachments.has_expired_untracked() {
      self
        .attachments
        .upload_error
        .set(Some(self.i18n.t("composer-draft-files-expired")));
      return;
    }
    // Slash commands run on the client; a command that sends something falls through to the send.
    if !self.attachments.has_files_untracked() {
      match slash::parse(&body) {
        Parsed::Invalid(error) => {
          self
            .notice
            .say(composer_commands::explain_error(self.i18n, &error));
          return;
        },
        Parsed::Command(command) => {
          let outcome = composer_commands::run(self.state, self.i18n, self.conversation, command);
          let sends = match outcome {
            Outcome::Send(sent) => {
              body = sent;
              self.notice.clear();
              true
            },
            Outcome::Refused(reason) => {
              self.notice.say(reason);
              return;
            },
            Outcome::Notice(shown) => {
              self.notice.show(shown);
              false
            },
            Outcome::Done => {
              self.notice.clear();
              false
            },
          };
          if !sends {
            self.text.clear();
            self
              .state
              .write(|backend| backend.update_composer_link(self.conversation, self.maybe_thread, ""));
            return;
          }
        },
        Parsed::Message(message) => body = message,
      }
    }
    if self
      .state
      .settings
      .prefs
      .get_untracked()
      .composer
      .convert_emoticons
    {
      body = crate::emoji::convert(&body);
    }
    if !is_confirmed && let Some(large) = large_mention(self.state, self.conversation, &body) {
      self.pending_confirm.set(Some(large));
      return;
    }
    self.pending_confirm.set(None);
    let OutgoingFiles {
      ready: files,
      large,
      sent,
    } = self.attachments.take_for_send();
    let sent = SentMessage {
      typed,
      files: sent,
      maybe_reply: self.options.maybe_reply(),
      options: self.options.chosen(),
    };
    // The core compares the text sent with the one its preview is for: a link changed in the last
    // pause goes out without a preview, never with one nobody saw (#2073).
    self
      .state
      .write(|backend| backend.update_composer_link(self.conversation, self.maybe_thread, &body));
    let mut message = OutgoingMessage {
      files,
      ..self.options.message(body)
    };
    if large.is_empty() {
      run_or_undo(
        || self.state.write(|backend| backend.send_message(message)),
        move || self.give_back(sent),
      );
    } else {
      // Large files are handed to the core first (staged or registered), joining the draft's
      // handover where one runs (#2364). The row shows now, with stand-ins for them; the message
      // follows once they are handed over.
      let (stand_ins, handovers): (Vec<OutgoingFile>, Vec<Handover>) = large.into_iter().unzip();
      message.files.extend(stand_ins);
      self.state.write(|backend| backend.show_before_send(&mut message));
      leptos::task::spawn_local(async move {
        let maybe_message = after_handover(self.state, message, handovers, |file_name| {
          let error = self.i18n.t_with("composer-file-unstaged", &[("name", file_name)]);
          self.attachments.upload_error.set_if_alive(Some(error));
        })
        .await;
        if let Some(message) = maybe_message {
          run_or_undo(
            || {
              self.state.try_write(|backend| backend.send_message(message));
            },
            move || self.give_back(sent),
          );
        }
      });
    }
    self.text.clear();
    self.notice.close(NoticeEvent::Sent);
    self.options.reset();
    self.attachments.clear();
    if self.maybe_thread.is_none() {
      self.state.jump_to_latest.update(|value| *value += 1);
      // A thread reply reads the thread (thread_panel.rs), not the conversation's feed.
      self.state.mark_read_on_send(self.conversation);
    }
    self.state.divider_event(self.conversation, DividerEvent::Sent);
  }

  /// The core refused the message, and its row is gone again: what the user made comes back for
  /// another try. The failure is said by the backend.
  fn give_back(self, sent: SentMessage) {
    self.attachments.give_back(sent.files);
    match self.text.maybe_holds("") {
      Some(true) => {
        self.text.put_back(&sent.typed);
        self.options.choose(sent.options);
      },
      // The next message is being written: it stays as it is.
      Some(false) => return,
      // The user left meanwhile (#2888): it is the draft again, unless a newer one is there.
      None if sent.typed.is_empty() => {},
      None => {
        self
          .state
          .try_write(|backend| backend.replace_draft(self.conversation, self.maybe_thread, "", &sent.typed));
      },
    }
    self
      .state
      .reply_target
      .try_update(|target| *target = target.take().or(sent.maybe_reply));
  }

  fn schedule_checked(self, due_at: i64, is_confirmed: bool) {
    let Some(element) = self.text.editor.get_untracked() else {
      return;
    };
    self.is_menu_open.set(false);
    let typed = composer_editor::markdown(&element);
    let mut body = match slash::parse(&typed) {
      Parsed::Invalid(error) => {
        self
          .notice
          .say(composer_commands::explain_error(self.i18n, &error));
        return;
      },
      Parsed::Command(_) => {
        self.notice.say(self.i18n.t("schedule-no-command"));
        return;
      },
      Parsed::Message(message) => message,
    };
    if self
      .state
      .settings
      .prefs
      .get_untracked()
      .composer
      .convert_emoticons
    {
      body = crate::emoji::convert(&body);
    }
    let overview = self.state.read(|backend| backend.scheduled_overview());
    let refusals = ScheduleCheck {
      body: &body,
      due_at,
      server_now: overview.server_now,
      waiting: overview.messages.len(),
      is_new: true,
    }
    .refusals(&overview.policy);
    if let Some(refusal) = refusals.first() {
      self
        .notice
        .say(refusal_text(self.i18n, *refusal, &overview.policy));
      return;
    }
    if !is_confirmed && let Some(large) = large_mention(self.state, self.conversation, &body) {
      self.pending_schedule.set(Some(due_at));
      self.pending_confirm.set(Some(large));
      return;
    }
    self.pending_confirm.set(None);
    self.pending_schedule.set(None);
    let id = self
      .schedule_attempt
      .get_value()
      .filter(|(attempted, _)| *attempted == body)
      .map_or_else(ClientMessageId::random, |(_, id)| id);
    self.schedule_attempt.set_value(Some((body.clone(), id)));
    self
      .state
      .write(|backend| backend.update_composer_link(self.conversation, self.maybe_thread, &body));
    let message = OutgoingMessage {
      maybe_client_message_id: Some(id),
      ..self.options.message(body)
    };
    let maybe_reply = self.options.maybe_reply();
    // The server takes it or refuses it: the text stays here until it did.
    self.scheduling.run_and_then(
      || {
        self
          .state
          .write(|backend| backend.schedule_message(message, due_at))
      },
      move || {
        match self.text.maybe_holds(&typed) {
          Some(true) => {
            self.schedule_attempt.set_value(None);
            self.text.clear();
            self.options.reset();
          },
          // Written on meanwhile: that is another message.
          Some(false) => {},
          // Left meanwhile, which stored the text as the draft and kept the reply.
          None => {
            self.options.forget_reply(maybe_reply.as_ref());
            self
              .state
              .try_write(|backend| backend.replace_draft(self.conversation, self.maybe_thread, &typed, ""));
            return;
          },
        }
        let time = format_date_time(due_at, self.i18n.locale().tag());
        self
          .notice
          .say(self.i18n.t_with("schedule-done", &[("time", &time)]));
      },
    );
  }
}

/// Asks before a message that notifies many people goes out.
#[component]
pub(super) fn LargeMentionQuestion(sending: Sending) -> impl IntoView {
  let i18n = use_i18n();
  view_part(move || {
    view! {
      {move || {
        sending.pending_confirm.get().map(|large| {
          view! {
            <div class="composer-confirm" role="alertdialog" aria-live="assertive">
              <span>{large.text(i18n)}</span>
              <button class="btn btn-small btn-primary" on:click=move |_| match sending.pending_schedule.get_untracked() {
                Some(due_at) => sending.schedule_checked(due_at, true),
                None => sending.send_checked(true),
              }>
                {move || i18n.t("composer-confirm-send")}
              </button>
              <button class="btn btn-small" on:click=move |_| {
                sending.pending_schedule.set(None);
                sending.pending_confirm.set(None);
              }>
                {move || i18n.t("cancel")}
              </button>
            </div>
          }
        })
      }}
    }
  })
}

/// Who a text's group mentions reach in the conversation.
fn mention_reach(state: AppState, conversation: ConversationId, text: &str) -> GroupMentionReach {
  if !text.contains('@') {
    return GroupMentionReach::default();
  }
  group_mention_reach(
    text,
    &state.read(|backend| backend.mentionable_groups(conversation)),
  )
}

/// Whether sending `text` notifies more people than the user wants to without being asked.
fn large_mention(state: AppState, conversation: ConversationId, text: &str) -> Option<LargeMention> {
  let threshold = state
    .settings
    .prefs
    .get_untracked()
    .notifications
    .confirm_channel_over;
  let members = state
    .read(|backend| backend.conversation(conversation))
    .map_or(0, |conv| conv.member_ids.len());
  if needs_channel_confirmation(text, members, threshold) {
    return Some(LargeMention::Channel(members));
  }
  let reach = mention_reach(state, conversation, text);
  needs_group_confirmation(&reach, threshold).then_some(LargeMention::Groups(reach.notified.len()))
}

/// `message` once its large files are handed over: `handovers` belong to the last of its
/// files, in order, which are stand-ins until then. A file that can't be handed over is left out
/// and `report`ed by name; a message left with nothing to send is taken back from the feed.
async fn after_handover(
  state: AppState,
  mut message: OutgoingMessage,
  handovers: Vec<Handover>,
  report: impl Fn(&str),
) -> Option<OutgoingMessage> {
  let first = message.files.len().saturating_sub(handovers.len());
  let mut failed = Vec::new();
  for ((index, file), handover) in message.files.iter_mut().enumerate().skip(first).zip(handovers) {
    match handover.await {
      Ok(source) => file.source = source,
      Err(error) => {
        tracing::warn!(%error, "a large file could not be handed to the core");
        report(&file.file_name);
        failed.push(index);
      },
    }
  }
  let mut index = 0;
  message.files.retain(|_| {
    let is_kept = !failed.contains(&index);
    index += 1;
    is_kept
  });
  if message.files.is_empty() && message.body.trim().is_empty() {
    state.try_write(|backend| backend.withdraw_before_send(&message));
    return None;
  }
  Some(message)
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::rc::Rc;

  use teamcraft_client_api::model::id_from_raw;

  use crate::mock::MockBackend;
  use crate::settings::Settings;
  use crate::state::{ReplyImage, ReplyTarget};

  #[test]
  fn a_message_takes_every_option_along() {
    Owner::new().with(|| {
      let (state, channel) = channel();
      let options = chosen(state, channel, Some(id_from_raw(9)));
      let message = options.message("Hello".into());
      assert_eq!(message.body, "Hello");
      assert_eq!(message.conversation, channel);
      assert_eq!(message.maybe_thread, Some(id_from_raw(9)));
      assert_eq!(message.maybe_reply_to, Some(id_from_raw(5)));
      assert_eq!(message.maybe_reply_attachment, Some(id_from_raw(6)));
      assert_eq!(message.priority, MessagePriority::Urgent);
      assert!(message.is_silent && message.wants_acknowledgement && message.also_send_to_channel);
    });
  }

  #[test]
  fn only_a_reply_in_a_thread_goes_to_the_channel_too() {
    Owner::new().with(|| {
      let (state, channel) = channel();
      assert!(
        !chosen(state, channel, None)
          .message(String::new())
          .also_send_to_channel
      );
    });
  }

  #[test]
  fn a_reply_in_another_conversation_stays_there() {
    Owner::new().with(|| {
      let (state, channel) = channel();
      let options = chosen(state, channel, None);
      state
        .reply_target
        .update(|target| target.as_mut().unwrap().conversation = id_from_raw(4_000));
      let message = options.message(String::new());
      assert_eq!(message.maybe_reply_to, None);
      assert_eq!(message.maybe_reply_attachment, None);
    });
  }

  #[test]
  fn a_reset_leaves_a_plain_message() {
    Owner::new().with(|| {
      let (state, channel) = channel();
      let thread = Some(id_from_raw(9));
      let options = chosen(state, channel, thread);
      options.reset();
      let plain = SendOptions::new(state, channel, thread).message("Hello".into());
      assert_eq!(options.message("Hello".into()), plain);
    });
  }

  #[test]
  fn a_refused_message_gives_its_options_back() {
    Owner::new().with(|| {
      let (state, channel) = channel();
      let options = chosen(state, channel, Some(id_from_raw(9)));
      let (sent, message) = (options.chosen(), options.message("Hello".into()));
      let maybe_reply = options.maybe_reply();
      options.reset();
      options.choose(sent);
      state.reply_target.set(maybe_reply);
      assert_eq!(options.message("Hello".into()), message);
    });
  }

  #[test]
  fn a_scheduled_reply_is_forgotten_unless_another_was_chosen() {
    Owner::new().with(|| {
      let (state, channel) = channel();
      let options = chosen(state, channel, None);
      let maybe_sent = options.maybe_reply();
      state
        .reply_target
        .update(|target| target.as_mut().unwrap().message = id_from_raw(7));
      options.forget_reply(maybe_sent.as_ref());
      assert!(options.maybe_reply().is_some(), "another message is answered now");
      options.forget_reply(options.maybe_reply().as_ref());
      assert_eq!(options.maybe_reply(), None);
    });
  }

  /// #2888: what settles after the user left the composer goes through this.
  #[test]
  fn a_draft_is_replaced_only_while_it_is_the_expected_one() {
    Owner::new().with(|| {
      let (state, channel) = channel();
      state.write(|backend| {
        backend.set_draft(channel, None, "");
        backend.replace_draft(channel, None, "", "refused");
        assert_eq!(backend.draft(channel, None).as_deref(), Some("refused"));
        backend.replace_draft(channel, None, "", "refused later");
        assert_eq!(
          backend.draft(channel, None).as_deref(),
          Some("refused"),
          "a newer draft stays"
        );
        backend.replace_draft(channel, None, "refused", "");
        assert_eq!(backend.draft(channel, None), None, "scheduled: the draft goes");
      });
    });
  }

  /// The options with everything chosen that can be.
  fn chosen(state: AppState, conversation: ConversationId, maybe_thread: Option<ThreadId>) -> SendOptions {
    let options = SendOptions::new(state, conversation, maybe_thread);
    options.priority.set(MessagePriority::Urgent);
    options.is_silent.set(true);
    options.wants_acknowledgement.set(true);
    options.also_send_to_channel.set(true);
    state.reply_target.set(Some(ReplyTarget {
      conversation,
      message: id_from_raw(5),
      author_name: "Alex Example".into(),
      excerpt: "A picture".into(),
      maybe_image: Some(ReplyImage {
        attachment: id_from_raw(6),
        maybe_thumbnail: None,
      }),
    }));
    options
  }

  fn channel() -> (AppState, ConversationId) {
    let state = AppState::new(
      Rc::new(MockBackend::new(1_792_569_600_000)),
      Settings::for_tests(),
      None,
    );
    let channel = state.read(|backend| {
      let space = backend.spaces()[0].id;
      backend
        .space_conversations(space)
        .into_iter()
        .find(|found| found.has_channel_settings())
        .unwrap()
    });
    (state, channel.id)
  }
}
