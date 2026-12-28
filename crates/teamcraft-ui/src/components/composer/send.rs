//! Sending what the composer holds: now, later, or as a voice message.

use leptos::prelude::*;

use teamcraft_client_api::actions::{MessagePriority, OutgoingLinkPreview, OutgoingMessage};

use crate::model::{ConversationId, ThreadId};
use crate::state::AppState;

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

  /// A message of `body` with the reply and the options as they are now.
  pub(super) fn message(self, body: String) -> OutgoingMessage {
    let maybe_reply = self
      .state
      .reply_target
      .get_untracked()
      .filter(|target| target.conversation == self.conversation);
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

  /// Back to a plain message once one went out. `try_*`: a voice message is handed over in the
  /// background, and the composer may be gone by then.
  pub(super) fn reset(self) {
    self.reset_but_channel();
    self.also_send_to_channel.try_set(false);
  }

  pub(super) fn reset_but_channel(self) {
    self.state.reply_target.try_set(None);
    self.priority.try_set(MessagePriority::Normal);
    self.is_silent.try_set(false);
    self.wants_acknowledgement.try_set(false);
  }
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
