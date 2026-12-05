//! The user's mention preferences, kept in the sealed local store so that every process that opens
//! it (the app and the iOS notification extension) applies the same ones. The matching itself is
//! `teamcraft_client_api::notify::MentionRule`, shared with the desktop; what counts as a mention
//! beyond the sender's explicit list is decided on the device, on the decrypted text
//! (docs/notifications.md).

use serde::{Deserialize, Serialize};
#[cfg(feature = "ui")]
use teamcraft_client_api::notify::{MentionRule, MentionRules};
#[cfg(feature = "ui")]
use teamcraft_proto::{UserId, UserSummary};

use crate::error::CoreError;
use crate::records;
use crate::store::{LocalStore, Table};

pub(crate) const MENTION_PREFERENCES_RECORD: &str = "mention_rules";

/// What counts as a mention besides `@username`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MentionPreferences {
  /// A message that contains the user's first name counts as a mention.
  pub first_name_is_mention: bool,
  /// `@channel`, `@here` and `@all` count as a mention.
  pub channel_mentions_notify: bool,
  /// Words or phrases that count as a mention (case-insensitive substring).
  pub keywords: Vec<String>,
}

impl Default for MentionPreferences {
  /// Desktop's defaults: the first name and `@channel` notify, no keywords.
  fn default() -> Self {
    Self {
      first_name_is_mention: true,
      channel_mentions_notify: true,
      keywords: Vec::new(),
    }
  }
}

impl MentionPreferences {
  /// The preferences without empty or duplicate keywords, for saving.
  #[must_use]
  pub fn normalized(mut self) -> Self {
    let mut seen: Vec<String> = Vec::new();
    self.keywords.retain_mut(|keyword| {
      let trimmed = keyword.trim().to_owned();
      let lower = trimmed.to_lowercase();
      if trimmed.is_empty() || seen.contains(&lower) {
        return false;
      }
      seen.push(lower);
      *keyword = trimmed;
      true
    });
    self
  }
}

/// The saved preferences, or the defaults if none were saved.
pub fn load_mention_preferences(store: &impl LocalStore) -> Result<MentionPreferences, CoreError> {
  Ok(records::get_json(store, Table::Account, MENTION_PREFERENCES_RECORD)?.unwrap_or_default())
}

/// The mention rule of `me` (whose summary is `maybe_me`, `None` while the store doesn't know it)
/// under `preferences`: what the counts, the activity feed and the notification texts decide by.
/// Here `@channel` follows the general choice; the desktop notifier also applies a conversation's
/// own (`teamcraft-ui`'s `notifier::mention_rule`).
#[cfg(feature = "ui")]
pub fn mention_rule(
  me: UserId,
  maybe_me: Option<&UserSummary>,
  preferences: &MentionPreferences,
) -> MentionRule {
  MentionRule::new(
    me,
    &MentionRules {
      username: maybe_me
        .and_then(|me| me.maybe_username.as_deref())
        .unwrap_or_default(),
      display_name: maybe_me.map_or("", |me| me.display_name.as_str()),
      first_name_is_mention: preferences.first_name_is_mention,
      channel_mentions_notify: preferences.channel_mentions_notify,
      keywords: &preferences.keywords,
    },
  )
}

/// [`mention_rule`] as the store knows the user and the preferences; `None` before enrollment. A
/// broken preferences record only costs the preferences (the defaults apply).
#[cfg(feature = "ui")]
pub fn stored_mention_rule(store: &impl LocalStore) -> Option<MentionRule> {
  let account = records::load_account(store).ok().flatten()?;
  let maybe_me: Option<UserSummary> = records::get_json(store, Table::Users, &account.user_id.to_string())
    .ok()
    .flatten();
  let preferences = load_mention_preferences(store).unwrap_or_else(|error| {
    tracing::warn!(%error, "mention preferences unreadable, using defaults");
    MentionPreferences::default()
  });
  Some(mention_rule(account.user_id, maybe_me.as_ref(), &preferences))
}

pub fn save_mention_preferences(
  store: &impl LocalStore,
  preferences: &MentionPreferences,
) -> Result<(), CoreError> {
  records::put_json(
    store,
    Table::Account,
    MENTION_PREFERENCES_RECORD,
    &preferences.clone().normalized(),
  )
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::store::MemoryStore;

  #[test]
  fn preferences_round_trip_normalized() {
    let store = MemoryStore::new();
    assert_eq!(
      load_mention_preferences(&store).unwrap(),
      MentionPreferences::default()
    );
    let preferences = MentionPreferences {
      keywords: vec![" deploy ".into(), "".into(), "DEPLOY".into(), "release".into()],
      ..MentionPreferences::default()
    };
    save_mention_preferences(&store, &preferences).unwrap();
    assert_eq!(
      load_mention_preferences(&store).unwrap().keywords,
      ["deploy", "release"]
    );
  }
}
