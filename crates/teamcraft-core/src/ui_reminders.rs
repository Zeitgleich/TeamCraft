//! The open reminders as the UI shows them (docs/reminders.md): what a reminder is about is read
//! from the store here, so an edited message shows as it is now and a deleted one is gone.

use std::collections::BTreeMap;

use teamcraft_client_api::backend::ChatBackend;
use teamcraft_client_api::model::Message;
use teamcraft_client_api::reminders::{
  RemindedMessage, RemindedMessageStanding, Reminder, ReminderId, ReminderOverview, ReminderSubject,
};
use teamcraft_proto::{ClientMessageId, ConversationId};

use crate::client::{server_clock_offset_ms, stored_account_data};
use crate::error::CoreError;
use crate::reminder_store::ReminderTarget;
use crate::store::LocalStore;
use crate::ui_backend::{CoreChatBackend, is_deleted};

/// How a conversation is called, as far as the user is in it.
struct ConversationLabel {
  name: String,
  is_notes_to_self: bool,
}

impl<S: LocalStore> CoreChatBackend<S> {
  pub(crate) fn ui_reminder_overview(&self) -> ReminderOverview {
    let data = self.read(stored_account_data(self.store_ref()));
    let offset_ms = server_clock_offset_ms(self.store_ref());
    let mut labels = BTreeMap::new();
    let reminders = data
      .open_reminders()
      .into_iter()
      .filter_map(|(key, stored)| {
        Some(Reminder {
          id: ReminderId::from_raw(key),
          due_at: stored.due_at_ms,
          fires_at: stored.due_at_ms.saturating_sub(offset_ms),
          was_shown: stored.was_shown(),
          subject: self.reminder_subject(stored.target.target(), &mut labels)?,
        })
      })
      .collect();
    ReminderOverview {
      reminders,
      server_offset_ms: offset_ms,
    }
  }

  /// `None` for a kind of a newer version: this one can't say what it is about.
  fn reminder_subject(
    &self,
    target: ReminderTarget,
    labels: &mut BTreeMap<ConversationId, Option<ConversationLabel>>,
  ) -> Option<ReminderSubject> {
    let (conversation, client_message_id, message, maybe_thread) = match target {
      ReminderTarget::Unknown => return None,
      ReminderTarget::Note { text } => return Some(ReminderSubject::Note { text }),
      ReminderTarget::Message {
        conversation_id,
        client_message_id,
        message_id,
        maybe_thread_id,
      } => (conversation_id, client_message_id, message_id, maybe_thread_id),
    };
    let mut reminded = RemindedMessage {
      conversation,
      message,
      maybe_thread,
      standing: RemindedMessageStanding::NoAccess,
      conversation_name: String::new(),
      is_notes_to_self: false,
      author_name: String::new(),
      body: String::new(),
    };
    let maybe_label = labels
      .entry(conversation)
      .or_insert_with(|| self.conversation_label(conversation));
    if let Some(label) = maybe_label {
      reminded.conversation_name.clone_from(&label.name);
      reminded.is_notes_to_self = label.is_notes_to_self;
      self.describe_reminded(&mut reminded, client_message_id);
    }
    Some(ReminderSubject::Message(reminded))
  }

  fn describe_reminded(&self, reminded: &mut RemindedMessage, client_message_id: ClientMessageId) {
    let maybe_stored = self.read(
      self
        .store_ref()
        .message(reminded.conversation, client_message_id)
        .map_err(CoreError::from),
    );
    reminded.standing = match &maybe_stored {
      None => RemindedMessageStanding::NotLoaded,
      Some(stored) if is_deleted(stored) => RemindedMessageStanding::Deleted,
      Some(_) => RemindedMessageStanding::Available,
    };
    if reminded.standing == RemindedMessageStanding::Available
      && let Some(message) = self.message_by_client_id(reminded.conversation, client_message_id)
    {
      reminded.author_name = self.shown_author_name(&message);
      reminded.body = message.body;
    }
  }

  fn conversation_label(&self, conversation: ConversationId) -> Option<ConversationLabel> {
    let response = self
      .conversation_raw(conversation)
      .filter(|response| response.maybe_my_membership.is_some())?;
    let named = self.to_conversation(&response, &self.summaries(), &self.mention_preferences());
    Some(ConversationLabel {
      name: named.name,
      is_notes_to_self: named.is_notes_to_self,
    })
  }

  /// Empty where the list has no name either (a deleted account).
  fn shown_author_name(&self, message: &Message) -> String {
    use teamcraft_client_api::model::ImportedAuthorView;

    if let Some(source) = &message.maybe_source {
      return source.name.clone();
    }
    match message.maybe_imported.as_ref().map(|mark| &mark.author) {
      Some(ImportedAuthorView::Named { name }) => name.clone(),
      Some(ImportedAuthorView::Deleted) => String::new(),
      _ => self
        .user(message.author)
        .filter(|user| !user.is_deleted)
        .map(|user| user.display_name)
        .unwrap_or_default(),
    }
  }
}
