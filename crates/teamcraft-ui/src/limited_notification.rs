//! What a system notification may show (notifications.md, "Notification content"): the workspace
//! policy limits every one of them, whatever it is about.
//!
//! [`LimitedNotification`] is the only thing [`crate::auth::tauri::show_notification`] takes, and
//! it can't be made without the policy's mode and words that name nobody. Names and text come on
//! top through [`LimitedNotification::with_names`] and [`LimitedNotification::with_text`], whose
//! closures only run where the mode allows them. So a new kind of notification can't forget the
//! policy: without them it says too little, never too much.
//!
//! What is on screen was worded under an earlier policy. [`note_shown`] remembers the mode of each
//! notification, across restarts, and [`watch_policy`] takes down those that show more than a
//! policy that got stricter allows.

use leptos::prelude::*;
use serde::{Deserialize, Serialize};
use teamcraft_client_api::os_notify::{
  NotificationButton, NotificationPicture, NotificationSound, NotificationTag, OsNotification,
  OsNotificationKind, ReplyField,
};
use teamcraft_proto::PushContentMode;

use crate::auth::tauri;
use crate::settings::{load_json, store_json};
use crate::state::AppState;

/// Storage key of [`ShownRecord`].
const SHOWN_KEY: &str = "teamcraft.notifications.shown";
/// Notifications remembered at most; the oldest go first.
const MAX_REMEMBERED: usize = 200;

/// A system notification worded within the workspace policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LimitedNotification {
  mode: PushContentMode,
  notification: OsNotification,
}

/// The parts of a notification that can give something away.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Words {
  pub title: String,
  pub maybe_body: Option<String>,
  /// A face or a channel's picture names who or where as the name does.
  pub maybe_picture: Option<NotificationPicture>,
}

/// The notifications that may still be on screen, with the mode each was worded under.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct ShownRecord {
  /// The last mode the policy was seen with: what the service worker showed while no page was open
  /// had at most this.
  #[serde(rename = "mode", default, skip_serializing_if = "Option::is_none")]
  maybe_mode: Option<PushContentMode>,
  /// Oldest first.
  #[serde(default)]
  shown: Vec<(NotificationTag, PushContentMode)>,
}

/// Takes down what shows more than the policy allows, whenever it gets stricter, also when that
/// happened while the app was closed. A policy that isn't known yet takes nothing down: only the
/// words of new notifications treat it as the strictest.
pub fn watch_policy(state: AppState) {
  let maybe_mode = Memo::new(move |_| state.read(|backend| backend.maybe_push_content_mode()));
  Effect::new(move |_| {
    let Some(mode) = maybe_mode.get() else {
      return;
    };
    if !crate::os_alerts::is_notifying_tab() {
      return;
    }
    let mut record = load_record();
    let stale = record.take_stale(&mode);
    store_json(SHOWN_KEY, &record);
    if let Some(tags) = stale {
      leptos::task::spawn_local(async move { tauri::withdraw_stale(&tags).await });
    }
  });
}

/// A notification with this tag is on screen, worded under `mode`.
pub(crate) fn note_shown(notification: &LimitedNotification) {
  let mut record = load_record();
  record.note(&notification.notification.tag, &notification.mode);
  store_json(SHOWN_KEY, &record);
}

/// The notifications with these tags were taken down.
pub(crate) fn note_withdrawn(tags: &[NotificationTag]) {
  let mut record = load_record();
  let before = record.shown.len();
  record.shown.retain(|(tag, _)| !tags.contains(tag));
  if record.shown.len() != before {
    store_json(SHOWN_KEY, &record);
  }
}

fn load_record() -> ShownRecord {
  load_json(SHOWN_KEY).unwrap_or_default()
}

impl LimitedNotification {
  /// A notification under `mode` with `title`, which must name nobody and nothing: it shows
  /// whatever the policy says.
  pub fn new(mode: &PushContentMode, tag: NotificationTag, kind: OsNotificationKind, title: String) -> Self {
    Self {
      mode: mode.clone(),
      notification: OsNotification {
        tag,
        kind,
        title,
        maybe_body: None,
        actions: Vec::new(),
        maybe_reply: None,
        maybe_picture: None,
        sound: NotificationSound::System,
      },
    }
  }

  /// A second line that names nobody and nothing.
  pub fn with_plain_body(mut self, body: String) -> Self {
    self.notification.maybe_body = Some(body);
    self
  }

  /// The words with people, conversations and titles, where the policy allows names.
  pub fn with_names(mut self, words: impl FnOnce() -> Words) -> Self {
    if self.mode.shows_names() {
      let words = words();
      self.notification.title = words.title;
      self.notification.maybe_body = words.maybe_body;
      self.notification.maybe_picture = words.maybe_picture;
    }
    self
  }

  /// The body with what was written (or an entry's details), where the policy allows it; without
  /// one the body stays.
  pub fn with_text(mut self, maybe_body: impl FnOnce() -> Option<String>) -> Self {
    if self.mode.shows_text()
      && let Some(body) = maybe_body()
    {
      self.notification.maybe_body = Some(body);
    }
    self
  }

  /// Buttons that make sense whoever or whatever the notification hides.
  pub fn with_actions(mut self, actions: Vec<NotificationButton>) -> Self {
    self.notification.actions = actions;
    self
  }

  pub fn with_reply(mut self, maybe_reply: Option<ReplyField>) -> Self {
    self.notification.maybe_reply = maybe_reply;
    self
  }

  pub fn with_sound(mut self, sound: NotificationSound) -> Self {
    self.notification.sound = sound;
    self
  }

  /// What the system shows.
  pub fn worded(&self) -> &OsNotification {
    &self.notification
  }
}

impl ShownRecord {
  fn note(&mut self, tag: &NotificationTag, mode: &PushContentMode) {
    self.shown.retain(|(other, _)| other != tag);
    // One without names can't show too much.
    if mode.shows_names() {
      self.shown.push((tag.clone(), mode.clone()));
    }
    let extra = self.shown.len().saturating_sub(MAX_REMEMBERED);
    self.shown.drain(..extra);
  }

  /// The policy is `mode` now: what was worded under a looser one, taken out of the record; `None`
  /// when nothing can show too much. The list may be empty: a service worker's notifications aren't
  /// in it.
  fn take_stale(&mut self, mode: &PushContentMode) -> Option<Vec<NotificationTag>> {
    let was_looser = self
      .maybe_mode
      .as_ref()
      .is_some_and(|before| mode.is_stricter_than(before));
    self.maybe_mode = Some(mode.clone());
    let (stale, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.shown)
      .into_iter()
      .partition(|(_, shown)| mode.is_stricter_than(shown));
    self.shown = kept;
    (was_looser || !stale.is_empty()).then(|| stale.into_iter().map(|(tag, _)| tag).collect())
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn names_and_text_show_only_where_the_mode_allows_them() {
    for (mode, title, maybe_body) in [
      (PushContentMode::Full, "Alice", Some("lunch at noon?")),
      (PushContentMode::Sender, "Alice", Some("New message")),
      (PushContentMode::Generic, "New message", None),
      (unknown(), "New message", None),
    ] {
      let shown = message(&mode);
      assert_eq!(shown.worded().title, title, "{mode:?}");
      assert_eq!(shown.worded().maybe_body.as_deref(), maybe_body, "{mode:?}");
    }
  }

  #[test]
  fn what_the_mode_forbids_is_not_even_worded() {
    let hidden = |mode: &PushContentMode| {
      LimitedNotification::new(mode, tag(1), OsNotificationKind::Message, "New message".into())
    };
    for mode in [PushContentMode::Generic, unknown()] {
      let _ = hidden(&mode)
        .with_names(|| panic!("names under {mode:?}"))
        .with_text(|| panic!("text under {mode:?}"));
    }
    let _ = hidden(&PushContentMode::Sender).with_text(|| panic!("text under the sender mode"));
  }

  mod a_policy_that_changes {
    use super::*;

    #[test]
    fn takes_down_what_was_worded_under_a_looser_one() {
      let mut record = ShownRecord::default();
      assert_eq!(record.take_stale(&PushContentMode::Full), None);
      record.note(&tag(1), &PushContentMode::Full);
      record.note(&tag(2), &PushContentMode::Sender);
      record.note(&tag(3), &PushContentMode::Generic);
      assert_eq!(record.take_stale(&PushContentMode::Full), None);
      assert_eq!(record.take_stale(&PushContentMode::Sender), Some(vec![tag(1)]));
      assert_eq!(record.take_stale(&PushContentMode::Sender), None);
      assert_eq!(record.take_stale(&unknown()), Some(vec![tag(2)]));
      assert_eq!(record.take_stale(&PushContentMode::Full), None, "looser again");
    }

    #[test]
    fn counts_also_what_only_the_service_worker_showed() {
      let mut record = ShownRecord::default();
      let _ = record.take_stale(&PushContentMode::Full);
      assert_eq!(record.take_stale(&PushContentMode::Generic), Some(Vec::new()));
    }

    #[test]
    fn a_replaced_notification_counts_with_its_newest_words() {
      let mut record = ShownRecord::default();
      record.note(&tag(1), &PushContentMode::Full);
      record.note(&tag(1), &PushContentMode::Generic);
      assert_eq!(record.take_stale(&PushContentMode::Generic), None);
    }

    #[test]
    fn the_record_stays_bounded() {
      let mut record = ShownRecord::default();
      for id in 0..=MAX_REMEMBERED {
        record.note(&tag(id), &PushContentMode::Full);
      }
      assert_eq!(record.shown.len(), MAX_REMEMBERED);
      assert_eq!(record.shown[0].0, tag(1));
    }
  }

  fn message(mode: &PushContentMode) -> LimitedNotification {
    LimitedNotification::new(mode, tag(1), OsNotificationKind::Message, "New message".into())
      .with_names(|| Words {
        title: "Alice".into(),
        maybe_body: Some("New message".into()),
        maybe_picture: None,
      })
      .with_text(|| Some("lunch at noon?".into()))
  }

  fn tag(id: usize) -> NotificationTag {
    NotificationTag::conversation(id)
  }

  fn unknown() -> PushContentMode {
    PushContentMode::Unknown("later".into())
  }
}
