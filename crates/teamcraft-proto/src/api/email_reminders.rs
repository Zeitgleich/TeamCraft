//! E-mail reminders of calendar entries (docs/calendar.md §8.2). The server sends them, as the
//! user's devices may all be off. For an end-to-end encrypted calendar a device registers each
//! reminder with what the mail says (title, times, place, calendar name, join link) in plain text:
//! that is all the server learns, and only for entries with an e-mail reminder (e2ee.md §7.4).
//!
//! Registrations are replaced per entry (`PUT …/email-reminders` with the whole set), so a retry,
//! a second device or a later refresh writes the same rows again; an empty set cancels them.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::wire_enum::wire_enum;
use crate::{CalendarEventId, CalendarId, UnixMillis};

/// Default of the signed policy's `calendar_max_reminders`: reminders one entry may have.
pub const DEFAULT_MAX_REMINDERS_PER_ENTRY: u32 = 5;
/// Highest `calendar_max_reminders` an owner may sign.
pub const MAX_REMINDERS_PER_ENTRY_LIMIT: u32 = 20;
/// Occurrences of one entry a device registers e-mail reminders for at once; the device refreshes
/// them as the series goes on.
pub const MAX_EMAIL_REMINDER_OCCURRENCES: u32 = 10;
/// Registrations of one entry in one request: occurrences times reminders.
pub const MAX_EMAIL_REMINDERS_PER_REQUEST: usize =
  (MAX_EMAIL_REMINDER_OCCURRENCES * MAX_REMINDERS_PER_ENTRY_LIMIT) as usize;
/// Longest title, place or calendar name in a registration, in characters.
pub const MAX_EMAIL_REMINDER_TEXT_CHARS: usize = 500;
/// Longest join link in a registration, in characters.
pub const MAX_EMAIL_REMINDER_URL_CHARS: usize = 2048;
/// Longest registration key (occurrence and reminder), in characters.
pub const MAX_EMAIL_REMINDER_KEY_CHARS: usize = 128;
/// Default of `[limits] max_email_reminders_per_user`: e-mail reminders one user may wait for over
/// all entries.
pub const DEFAULT_MAX_EMAIL_REMINDERS_PER_USER: u32 = 1000;

wire_enum! {
  /// How a reminder reaches the user (`VALARM` `ACTION`, docs/calendar.md §8): a notification on
  /// the user's devices, or an e-mail the server sends.
  #[derive(Default)]
  pub enum ReminderChannel {
    /// `ACTION:DISPLAY` (or `AUDIO`): the devices show it.
    #[default]
    App => "app",
    /// `ACTION:EMAIL`: the server mails it to the account's own address.
    Email => "email",
  }
}

wire_enum! {
  /// Whether e-mail reminders can be used by this user, from
  /// `GET /api/v1/calendars/email-reminders/availability`. An app that doesn't know the value
  /// offers no e-mail reminders.
  pub enum EmailReminderAvailability {
    Available => "available",
    /// The signed policy's `calendar_email_reminders` is off.
    PolicyOff => "policy_off",
    /// The server has no mail sending set up.
    NoMailServer => "no_mail_server",
    /// The account has no e-mail address.
    NoAddress => "no_address",
  }
}

wire_enum! {
  /// The language of a mail the server writes for a user (a reminder, a meeting invitation): the
  /// user's app language; English for anything else.
  #[derive(Default)]
  pub enum MailLanguage {
    #[default]
    En => "en",
    De => "de",
  }
}

impl MailLanguage {
  /// The language of a BCP 47 tag like `de-DE` or `en_US`, by its primary subtag.
  pub fn from_tag(tag: &str) -> Self {
    let primary = tag.split(['-', '_']).next().unwrap_or_default().trim();
    Self::from(primary.to_ascii_lowercase())
  }
}

/// `GET /api/v1/calendars/email-reminders/availability`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct EmailReminderAvailabilityResponse {
  pub availability: EmailReminderAvailability,
}

/// `PUT /api/v1/calendars/{calendar_id}/events/{event_id}/email-reminders`: the whole set of the
/// caller's e-mail reminders of one entry, replacing what was registered before. Rows that fired
/// already stay sent; an empty set cancels the rest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PutEmailRemindersRequest {
  pub reminders: Vec<EmailReminderRegistration>,
}

/// One e-mail reminder of one occurrence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct EmailReminderRegistration {
  /// Stable for one reminder of one occurrence (made by the device from the occurrence's start
  /// and the reminder): the same key again is the same reminder.
  pub key: String,
  /// When to send it.
  pub fire_at: UnixMillis,
  pub content: EmailReminderContent,
}

/// What the mail says: plain text the device gives the server (docs/calendar.md §8.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct EmailReminderContent {
  pub title: String,
  pub starts_at: UnixMillis,
  pub ends_at: UnixMillis,
  /// Whole days: the mail names the days, not times.
  #[serde(default)]
  pub is_all_day: bool,
  /// IANA zone the times are shown in (the user's).
  pub time_zone: String,
  #[serde(rename = "location", default, skip_serializing_if = "Option::is_none")]
  pub maybe_location: Option<String>,
  /// The calendar's name as the user sees it; empty for the default calendar.
  #[serde(default)]
  pub calendar_name: String,
  /// A meeting's join link.
  #[serde(rename = "join_url", default, skip_serializing_if = "Option::is_none")]
  pub maybe_join_url: Option<String>,
  #[serde(default)]
  pub language: MailLanguage,
}

/// The answer of a `PUT`: how many reminders wait to be sent now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PutEmailRemindersResponse {
  pub pending: u32,
}

/// The path of one entry's e-mail reminders, for clients.
pub fn email_reminders_path(calendar: CalendarId, event: CalendarEventId) -> String {
  format!("/api/v1/calendars/{calendar}/events/{event}/email-reminders")
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn channels_and_availability_keep_their_wire_names() {
    assert_eq!(serde_json::to_value(ReminderChannel::Email).unwrap(), "email");
    assert_eq!(
      serde_json::from_value::<ReminderChannel>("pager".into()).unwrap(),
      ReminderChannel::Unknown("pager".into())
    );
    assert_eq!(
      serde_json::to_value(EmailReminderAvailability::NoMailServer).unwrap(),
      "no_mail_server"
    );
  }

  #[test]
  fn a_registration_reads_back_with_defaults() {
    let json = serde_json::json!({
      "key": "1796000000000:0",
      "fire_at": 1_796_000_000_000_i64,
      "content": {
        "title": "Planning",
        "starts_at": 1_796_000_600_000_i64,
        "ends_at": 1_796_004_200_000_i64,
        "time_zone": "Europe/Berlin"
      }
    });
    let registration: EmailReminderRegistration = serde_json::from_value(json).unwrap();
    assert_eq!(registration.content.language, MailLanguage::En);
    assert_eq!(MailLanguage::from_tag("de-DE"), MailLanguage::De);
    assert_eq!(MailLanguage::from_tag("EN_us"), MailLanguage::En);
    assert_eq!(MailLanguage::from_tag("fr"), MailLanguage::Unknown("fr".into()));
    assert!(!registration.content.is_all_day);
    assert_eq!(registration.content.maybe_join_url, None);
  }
}
