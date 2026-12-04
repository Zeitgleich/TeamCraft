//! E-mail reminders (docs/calendar.md §8.2): the server mails them, so they arrive while every
//! device of the user is off. The device registers each entry's e-mail reminders of the next
//! occurrences ([`EMAIL_REMINDER_HORIZON`], at most `MAX_EMAIL_REMINDER_OCCURRENCES` per entry) with
//! what the mail says, and replaces the set whenever it changes: an edit, a deletion (an empty set),
//! a series going on, the user's own reminders of a team entry, the app's language or zone.
//!
//! Like the busy records (`free_busy.rs`) the device keeps what it registered and sends only the
//! entries whose set changed, so a repeated round sends nothing. Registrations are compared without
//! the reminders already due: those are the server's to send, and a set never changes only because
//! time went on. The server answers whether it can send e-mail reminders to this user at all (the
//! policy `calendar_email_reminders`, a mail server, the account's address); the apps offer
//! "E-mail" only then ([`email_reminder_availability`]).

use std::collections::BTreeMap;

use jiff::SignedDuration;
use serde::{Deserialize, Serialize};
use teamcraft_proto::{
  CalendarEmailReminderPolicy, CalendarEventId, CalendarId, EmailReminderAvailability,
  EmailReminderRegistration, ErrorCode, PutEmailRemindersRequest,
};

use super::Client;
use crate::api::{ApiError, ServerApi};
use crate::calendar_store;
use crate::error::CoreError;
use crate::records;
use crate::store::{LocalStore, Table};

/// How far ahead e-mail reminders are registered; the device registers the next ones as the days
/// go on (the upkeep looks once a day, besides every change).
pub const EMAIL_REMINDER_HORIZON: SignedDuration = SignedDuration::from_hours(30 * 24);
/// Where the registered sets are kept.
const REGISTERED_KEY: &str = "email_reminders_registered";
/// Where the server's last answer about e-mail reminders is kept.
const AVAILABILITY_KEY: &str = "email_reminder_availability";
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// The sets the server holds as far as this device knows, by entry (`calendar/event`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Registered {
  entries: BTreeMap<String, Vec<EmailReminderRegistration>>,
}

/// What a registration round did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EmailReminderOutcome {
  /// Entries whose set was replaced (or cancelled) on the server.
  pub sent: usize,
}

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// Asks the server whether e-mail reminders reach this user and keeps the answer for the apps
  /// (once per gateway connection, and after a refusal).
  pub async fn refresh_email_reminder_availability(
    &mut self,
  ) -> Result<EmailReminderAvailability, CoreError> {
    let answer = self.api.email_reminder_availability().await?.availability;
    let maybe_kept: Option<EmailReminderAvailability> =
      records::get_json(&self.store, Table::SyncState, AVAILABILITY_KEY)?;
    if maybe_kept.as_ref() != Some(&answer) {
      records::put_json(&self.store, Table::SyncState, AVAILABILITY_KEY, &answer)?;
      calendar_store::note_changed(&self.store)?;
    }
    Ok(answer)
  }

  /// Registers the e-mail reminders whose set changed since the last round, and cancels those of
  /// entries that have none any more (deleted, changed, the reminder removed). While the policy or
  /// the server rules them out nothing is registered: the server dropped its sets then.
  pub async fn sync_email_reminders(&mut self) -> Result<EmailReminderOutcome, CoreError> {
    let now_ms = self.now_ms();
    let mut registered: Registered =
      records::get_json(&self.store, Table::SyncState, REGISTERED_KEY)?.unwrap_or_default();
    let is_policy_on =
      self.workspace()?.policy.calendar_email_reminders == CalendarEmailReminderPolicy::Allowed;
    if !is_policy_on {
      // The server deleted every pending registration when the policy went off.
      if !registered.entries.is_empty() {
        registered.entries.clear();
        self.keep_registered(&registered)?;
      }
      return Ok(EmailReminderOutcome::default());
    }
    let is_available =
      email_reminder_availability(&self.store)? == Some(EmailReminderAvailability::Available);
    let wanted: BTreeMap<String, Vec<EmailReminderRegistration>> = if is_available {
      calendar_store::email_registrations(&self.store, now_ms, EMAIL_REMINDER_HORIZON)?
        .into_iter()
        .map(|((calendar, event), registrations)| (entry_key(calendar, event), registrations))
        .collect()
    } else {
      BTreeMap::new()
    };
    let mut outcome = EmailReminderOutcome::default();
    let keys: Vec<String> = wanted.keys().chain(registered.entries.keys()).cloned().collect();
    for key in dedup(keys) {
      let new = wanted.get(&key).cloned().unwrap_or_default();
      let old = registered.entries.get(&key).cloned().unwrap_or_default();
      if upcoming(&new, now_ms) == upcoming(&old, now_ms) {
        continue;
      }
      let Some((calendar, event)) = parse_entry_key(&key) else {
        registered.entries.remove(&key);
        continue;
      };
      match self
        .api
        .put_email_reminders(
          calendar,
          event,
          &PutEmailRemindersRequest {
            reminders: new.clone(),
          },
        )
        .await
      {
        Ok(_) => {},
        Err(error) if is_unavailable(&error) => {
          // The policy or the mail server changed: ask again; nothing more goes up this round.
          tracing::debug!(%error, "e-mail reminders are not available");
          self.refresh_email_reminder_availability().await?;
          return Ok(outcome);
        },
        Err(error) if is_refused(&error) => {
          // A set the server won't take (a calendar gone, a limit): kept as sent so it isn't sent
          // again every round; the next change of the entry tries again.
          tracing::warn!(calendar_id = %calendar, %error, "the server refused e-mail reminders");
        },
        Err(error) => return Err(error.into()),
      }
      if new.is_empty() {
        registered.entries.remove(&key);
      } else {
        registered.entries.insert(key, new);
      }
      self.keep_registered(&registered)?;
      outcome.sent += 1;
    }
    Ok(outcome)
  }

  /// What a registration round depends on: the calendar mark (entries, settings, own reminders),
  /// the verified policy's version, the server's answer and the day (the horizon moves on).
  pub fn email_reminder_round_key(&self) -> Result<(u64, u64, String, i64), CoreError> {
    let marks = crate::read_state::marks(&self.store)?;
    let availability = email_reminder_availability(&self.store)?
      .map(|availability| availability.as_str().to_owned())
      .unwrap_or_default();
    Ok((
      marks.calendars,
      self.workspace()?.policy_version,
      availability,
      self.now_ms().div_euclid(DAY_MS),
    ))
  }

  fn keep_registered(&self, registered: &Registered) -> Result<(), CoreError> {
    records::put_json(&self.store, Table::SyncState, REGISTERED_KEY, registered)
  }
}

/// The server's last answer whether e-mail reminders reach this user; `None` before it was asked.
pub fn email_reminder_availability(
  store: &impl LocalStore,
) -> Result<Option<EmailReminderAvailability>, CoreError> {
  records::get_json(store, Table::SyncState, AVAILABILITY_KEY)
}

/// The registrations not yet due at `now_ms`, in a stable order.
fn upcoming(registrations: &[EmailReminderRegistration], now_ms: i64) -> Vec<&EmailReminderRegistration> {
  let mut upcoming: Vec<&EmailReminderRegistration> = registrations
    .iter()
    .filter(|registration| registration.fire_at.0 > now_ms)
    .collect();
  upcoming.sort_by(|left, right| left.key.cmp(&right.key));
  upcoming
}

fn dedup(mut keys: Vec<String>) -> Vec<String> {
  keys.sort();
  keys.dedup();
  keys
}

fn entry_key(calendar: CalendarId, event: CalendarEventId) -> String {
  format!("{calendar}/{event}")
}

fn parse_entry_key(key: &str) -> Option<(CalendarId, CalendarEventId)> {
  let (calendar, event) = key.split_once('/')?;
  Some((calendar.parse().ok()?, CalendarEventId::parse(event).ok()?))
}

/// The server can't send e-mail reminders to this user now (policy, mail server, address).
fn is_unavailable(error: &ApiError) -> bool {
  matches!(
    error.error_code(),
    Some(
      ErrorCode::EmailRemindersOff
        | ErrorCode::EmailRemindersUnavailable
        | ErrorCode::EmailRemindersNoAddress
    )
  )
}

/// The server refused the set itself; sending it again changes nothing.
fn is_refused(error: &ApiError) -> bool {
  matches!(error, ApiError::Status { status, .. } if (400..500).contains(status) && *status != 408 && *status != 429)
}
