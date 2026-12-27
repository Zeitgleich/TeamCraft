//! E-mail reminders of calendar entries (docs/calendar.md §8.2). A device registers the reminders
//! of one entry with what the mail says, in plain text (e2ee.md §7.4): the server mails them at
//! their time to the account's own address, also when all the user's devices are off.
//!
//! The signed policy `calendar_email_reminders` decides whether they exist: off, the server keeps
//! none and takes none, but a device can always cancel. The recipient is never taken from the
//! request.

use std::collections::{HashMap, HashSet};

use teamcraft_db::{ClaimedEmailReminder, NewEmailReminder, ReplaceEmailRemindersOutcome};
use teamcraft_proto::{
  CalendarEmailReminderPolicy, CalendarEventId, CalendarId, EmailReminderAvailability, EmailReminderContent,
  EmailReminderRegistration, MAX_EMAIL_REMINDER_KEY_CHARS, MAX_EMAIL_REMINDER_OCCURRENCES,
  MAX_EMAIL_REMINDER_TEXT_CHARS, MAX_EMAIL_REMINDER_URL_CHARS, MAX_EMAIL_REMINDERS_PER_REQUEST,
  PutEmailRemindersRequest, PutEmailRemindersResponse, UserId,
};
use time::{Duration, OffsetDateTime};
use tracing::{info, warn};

use super::calendars::{usable_calendar, user_may_use};
use super::reminder_mail::{MailBrand, compose};
use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::meetings::ical::Method;
use crate::meetings::mailer::OutgoingMail;
use crate::runtime::brand_mail::{MailRoute, run_per_route};
use crate::state::AppState;
use crate::time_zone::named;

/// Reminders one pass of the send job takes; a busy instance sends the rest on the next pass.
const BATCH_SIZE: i64 = 100;
/// How long a server holds the reminders it took: longer than sending a batch takes. One that
/// crashes leaves them to the next pass after this.
const CLAIM_LEASE: std::time::Duration = std::time::Duration::from_secs(5 * 60);
/// The waits after the first, second, ... failed try; the try after the last one is given up.
const RETRY_DELAYS_MINUTES: [i64; 5] = [1, 5, 15, 60, 60];
/// Sent and given-up reminders are kept this long, so the same registration written again within
/// it doesn't mail twice.
const KEEP_FIRED: Duration = Duration::days(3);
/// How far back a registration may lie: a device that was offline registers late.
const MAX_PAST: Duration = Duration::days(1);
/// How far ahead a registration may lie.
const MAX_AHEAD: Duration = Duration::days(400);

/// Whether the caller can use e-mail reminders now, and if not, why.
pub async fn availability(state: &AppState, user: UserId) -> Result<EmailReminderAvailability, ApiError> {
  if !is_allowed(state) {
    return Ok(EmailReminderAvailability::PolicyOff);
  }
  if !state.can_send_mail() {
    return Ok(EmailReminderAvailability::NoMailServer);
  }
  let emails = state.database.get_user_emails(&[user]).await?;
  let Some(address) = emails.get(&user) else {
    return Ok(EmailReminderAvailability::NoAddress);
  };
  let brands = state.brands.current();
  Ok(if state.mailer_for(brands.for_email(address)).is_some() {
    EmailReminderAvailability::Available
  } else {
    EmailReminderAvailability::NoMailServer
  })
}

/// Replaces the caller's e-mail reminders of one entry. An empty set cancels them and always works;
/// a set to register needs the reminders to be available to the caller.
pub async fn put_reminders(
  state: &AppState,
  caller: &AuthenticatedUser,
  calendar: CalendarId,
  event: CalendarEventId,
  request: &PutEmailRemindersRequest,
) -> Result<PutEmailRemindersResponse, ApiError> {
  let stored_calendar = usable_calendar(state, caller, calendar).await?;
  let now = OffsetDateTime::now_utc();
  if !request.reminders.is_empty() {
    // A reminder tells the server what the entry says: for a calendar somebody else shared that is
    // not the caller's choice (docs/calendar.md §5.4).
    if !user_may_use(state, &caller.user, &stored_calendar).await? {
      return Err(ApiError::Forbidden(
        "e-mail reminders are for one's own and team calendars".into(),
      ));
    }
    match availability(state, caller.user.id).await? {
      EmailReminderAvailability::Available => {},
      EmailReminderAvailability::PolicyOff => return Err(ApiError::EmailRemindersOff),
      EmailReminderAvailability::NoAddress => return Err(ApiError::EmailRemindersNoAddress),
      _ => return Err(ApiError::EmailRemindersUnavailable),
    }
    let max_per_entry = state.policy.get().calendar_max_reminders();
    check_registrations(&request.reminders, max_per_entry, now)?;
  }
  let rows = request
    .reminders
    .iter()
    .map(stored)
    .collect::<Result<Vec<_>, _>>()?;
  let max_pending = state.settings.get().limits.max_email_reminders_per_user;
  match state
    .database
    .replace_email_reminders(caller.user.id, calendar, event, &rows, max_pending, now)
    .await?
  {
    ReplaceEmailRemindersOutcome::Replaced { pending } => Ok(PutEmailRemindersResponse { pending }),
    ReplaceEmailRemindersOutcome::LimitReached => Err(ApiError::EmailReminderLimit { max: max_pending }),
  }
}

/// Forgets every reminder that waits (the policy turned them off).
pub async fn forget_pending(state: &AppState) -> Result<(), ApiError> {
  let removed = state.database.delete_pending_email_reminders().await?;
  if removed > 0 {
    info!(removed, "e-mail reminders are off: waiting reminders removed");
  }
  Ok(())
}

/// Sends the reminders that are due, one queue per mail server side by side, so a brand's server
/// that hangs holds up only that brand's reminders. Returns how many mails went out.
///
/// A reminder is tried until it went out, up to [`RETRY_DELAYS_MINUTES`] apart; it is given up after
/// the last try or once its occurrence ended (a server that was down long sends what is still
/// ahead, nothing that is over). One whose user can't read the calendar any more, or was deactivated,
/// is given up too.
pub async fn run_due(state: &AppState, now: OffsetDateTime) -> Result<usize, ApiError> {
  if !is_allowed(state) {
    forget_pending(state).await?;
    return Ok(0);
  }
  state.database.prune_email_reminders(now - KEEP_FIRED).await?;
  if !state.can_send_mail() {
    // They wait for a mail server; what is over by then is given up.
    return Ok(0);
  }
  let due = state
    .database
    .claim_due_email_reminders(now, CLAIM_LEASE, BATCH_SIZE)
    .await?;
  if due.is_empty() {
    return Ok(0);
  }
  let users: Vec<UserId> = due
    .iter()
    .map(|reminder| reminder.user)
    .collect::<HashSet<_>>()
    .into_iter()
    .collect();
  let emails = state.database.get_user_emails(&users).await?;
  let brands = state.brands.current();
  let queued = due
    .into_iter()
    .map(|reminder| {
      let route = emails.get(&reminder.user).map_or(MailRoute::Instance, |address| {
        state.mail_route(brands.for_email(address))
      });
      (route, reminder)
    })
    .collect();
  let emails = &emails;
  let results = run_per_route(queued, |queue| run_queue(state, emails, now, queue)).await;
  let mut sent = 0;
  for result in results {
    sent += result?;
  }
  Ok(sent)
}

/// The reminders of one mail server, one after the other.
async fn run_queue(
  state: &AppState,
  emails: &HashMap<UserId, String>,
  now: OffsetDateTime,
  queue: Vec<ClaimedEmailReminder>,
) -> Result<usize, ApiError> {
  let mut sent = 0;
  for reminder in queue {
    if send_one(state, emails, now, &reminder).await? {
      sent += 1;
    }
  }
  Ok(sent)
}

/// Sends one reminder, or gives it up or retries it later. `true` when it went out.
async fn send_one(
  state: &AppState,
  emails: &HashMap<UserId, String>,
  now: OffsetDateTime,
  reminder: &ClaimedEmailReminder,
) -> Result<bool, ApiError> {
  if reminder.ends_at <= now || !is_still_allowed(state, reminder).await? {
    state.database.finish_email_reminder_failed(reminder, now).await?;
    return Ok(false);
  }
  let Some(address) = emails.get(&reminder.user) else {
    state.database.finish_email_reminder_failed(reminder, now).await?;
    return Ok(false);
  };
  let content: EmailReminderContent = match serde_json::from_str(&reminder.content) {
    Ok(content) => content,
    Err(error) => {
      warn!(%error, calendar_id = %reminder.calendar, "a stored e-mail reminder can't be read");
      state.database.finish_email_reminder_failed(reminder, now).await?;
      return Ok(false);
    },
  };
  // The reminder goes out as the recipient's home brand: sender name, link colour and mail server.
  let brands = state.brands.current();
  let brand = brands.for_email(address);
  let Some(mailer) = state.mailer_for(brand) else {
    retry_or_give_up(state, reminder, now).await?;
    return Ok(false);
  };
  let origin = brand.origin();
  let calendar_url = format!("{origin}/calendar");
  let mail = compose(
    &content,
    MailBrand {
      name: &brand.display_name,
      maybe_link_color: brand.response.colors.light.get("accent").map(String::as_str),
      // A brand without a host name has no link of its own to open.
      maybe_calendar_url: (!origin.is_empty()).then_some(calendar_url.as_str()),
    },
  );
  let mail = OutgoingMail {
    to_address: address.clone(),
    maybe_to_name: None,
    subject: mail.subject,
    text: mail.text,
    method: Method::Request,
    ics: String::new(),
    maybe_html: Some(mail.html),
    maybe_from_name: None,
    maybe_from_address: None,
  }
  .as_brand(brand);
  match mailer.send(&mail).await {
    Ok(()) => {
      state.database.finish_email_reminder_sent(reminder, now).await?;
      Ok(true)
    },
    Err(error) => {
      // Ids only: the title, place and address stay out of the log (security.md).
      warn!(
        %error,
        user_id = %reminder.user,
        calendar_id = %reminder.calendar,
        attempt = reminder.attempts,
        "sending an e-mail reminder failed"
      );
      retry_or_give_up(state, reminder, now).await?;
      Ok(false)
    },
  }
}

/// The next try after the failed one, unless it was the last or would come after the occurrence.
async fn retry_or_give_up(
  state: &AppState,
  reminder: &ClaimedEmailReminder,
  now: OffsetDateTime,
) -> Result<(), ApiError> {
  let maybe_delay = usize::try_from(reminder.attempts)
    .ok()
    .and_then(|attempts| attempts.checked_sub(1))
    .and_then(|index| RETRY_DELAYS_MINUTES.get(index));
  match maybe_delay.map(|minutes| now + Duration::minutes(*minutes)) {
    Some(retry_at) if retry_at < reminder.ends_at => {
      state.database.retry_email_reminder(reminder, retry_at).await?;
    },
    _ => {
      state.database.finish_email_reminder_failed(reminder, now).await?;
    },
  }
  Ok(())
}

/// Whether the reminder's user still has an active account that may read its calendar.
async fn is_still_allowed(state: &AppState, reminder: &ClaimedEmailReminder) -> Result<bool, ApiError> {
  let Some(user) = state.database.get_user(reminder.user).await? else {
    return Ok(false);
  };
  if user.is_deactivated || user.is_deleted {
    return Ok(false);
  }
  let Some(calendar) = state.database.get_calendar(reminder.calendar).await? else {
    return Ok(false);
  };
  user_may_use(state, &user, &calendar).await
}

/// Whether the workspace policy allows e-mail reminders. A value this server doesn't know counts as
/// off.
fn is_allowed(state: &AppState) -> bool {
  state.policy.get().calendar_email_reminders == CalendarEmailReminderPolicy::Allowed
}

/// Checks a set of registrations: count, keys, times and texts.
fn check_registrations(
  registrations: &[EmailReminderRegistration],
  max_per_entry: u32,
  now: OffsetDateTime,
) -> Result<(), ApiError> {
  let max = MAX_EMAIL_REMINDERS_PER_REQUEST
    .min(usize::try_from(max_per_entry.saturating_mul(MAX_EMAIL_REMINDER_OCCURRENCES)).unwrap_or(usize::MAX));
  if registrations.len() > max {
    return Err(ApiError::InvalidRequest(format!(
      "at most {max} e-mail reminders per entry"
    )));
  }
  let mut keys = HashSet::with_capacity(registrations.len());
  for registration in registrations {
    check_key(&registration.key)?;
    if !keys.insert(registration.key.as_str()) {
      return Err(ApiError::InvalidRequest(
        "every e-mail reminder needs its own key".into(),
      ));
    }
    let fire_at = timestamp(registration.fire_at.0, "fire_at")?;
    if fire_at < now - MAX_PAST || fire_at > now + MAX_AHEAD {
      return Err(ApiError::InvalidRequest(
        "fire_at is too far in the past or the future".into(),
      ));
    }
    check_content(&registration.content)?;
  }
  Ok(())
}

/// 1 to [`MAX_EMAIL_REMINDER_KEY_CHARS`] characters of `A-Z a-z 0-9 - _ . : + = /`.
fn check_key(key: &str) -> Result<(), ApiError> {
  let is_valid = !key.is_empty()
    && key.chars().count() <= MAX_EMAIL_REMINDER_KEY_CHARS
    && key
      .chars()
      .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '+' | '=' | '/'));
  if is_valid {
    Ok(())
  } else {
    Err(ApiError::InvalidRequest(format!(
      "an e-mail reminder key is 1 to {MAX_EMAIL_REMINDER_KEY_CHARS} characters of A-Z a-z 0-9 - _ . : + = /"
    )))
  }
}

fn check_content(content: &EmailReminderContent) -> Result<(), ApiError> {
  check_line(&content.title, "title")?;
  check_line(&content.calendar_name, "calendar_name")?;
  if let Some(location) = &content.maybe_location {
    // A place may have several lines (street, city).
    check_text(location, "location", MAX_EMAIL_REMINDER_TEXT_CHARS, |c| c == '\n')?;
  }
  if let Some(url) = &content.maybe_join_url {
    let is_web = url.starts_with("https://") || url.starts_with("http://");
    if !is_web || url.chars().any(char::is_whitespace) {
      return Err(ApiError::InvalidRequest(
        "join_url must be an http or https address".into(),
      ));
    }
    check_text(url, "join_url", MAX_EMAIL_REMINDER_URL_CHARS, |_| false)?;
  }
  if named(&content.time_zone).is_none() {
    return Err(ApiError::InvalidRequest(
      "time_zone must be an IANA time zone".into(),
    ));
  }
  let starts_at = timestamp(content.starts_at.0, "starts_at")?;
  let ends_at = timestamp(content.ends_at.0, "ends_at")?;
  if starts_at > ends_at {
    return Err(ApiError::InvalidRequest("ends_at is before starts_at".into()));
  }
  Ok(())
}

/// One line of text: it goes into the subject too, so no line breaks.
fn check_line(value: &str, what: &str) -> Result<(), ApiError> {
  check_text(value, what, MAX_EMAIL_REMINDER_TEXT_CHARS, |_| false)
}

fn check_text(
  value: &str,
  what: &str,
  max_chars: usize,
  allows: impl Fn(char) -> bool,
) -> Result<(), ApiError> {
  super::validate_text(value, what, max_chars)?;
  if value.chars().any(|c| c.is_control() && !allows(c)) {
    return Err(ApiError::InvalidRequest(format!(
      "{what} must not contain control characters"
    )));
  }
  Ok(())
}

fn timestamp(millis: i64, what: &str) -> Result<OffsetDateTime, ApiError> {
  OffsetDateTime::from_unix_timestamp_nanos(i128::from(millis) * 1_000_000)
    .map_err(|_| ApiError::InvalidRequest(format!("{what} is out of range")))
}

/// The row of one checked registration.
fn stored(registration: &EmailReminderRegistration) -> Result<NewEmailReminder<'_>, ApiError> {
  let content = serde_json::to_string(&registration.content)
    .map_err(|error| ApiError::Internal(format!("an e-mail reminder can't be stored: {error}")))?;
  Ok(NewEmailReminder {
    key: &registration.key,
    fire_at: timestamp(registration.fire_at.0, "fire_at")?,
    ends_at: timestamp(registration.content.ends_at.0, "ends_at")?,
    content,
  })
}

#[cfg(test)]
mod tests {
  use teamcraft_proto::{MailLanguage, UnixMillis};

  use super::*;

  const NOW_MS: i64 = 1_796_288_400_000;
  const HOUR_MS: i64 = 3_600_000;

  #[test]
  fn a_good_set_passes() {
    assert!(check_registrations(&[registration("a:0"), registration("a:1")], 5, now()).is_ok());
  }

  #[test]
  fn sets_too_large_for_the_policy_or_with_a_key_twice_are_refused() {
    let many: Vec<_> = (0..11).map(|index| registration(&format!("k{index}"))).collect();
    assert!(check_registrations(&many, 1, now()).is_err());
    assert!(check_registrations(&many[..10], 1, now()).is_ok());
    assert!(check_registrations(&[registration("same"), registration("same")], 5, now()).is_err());
  }

  #[test]
  fn keys_texts_zones_and_times_are_checked() {
    for broken in [
      with(|r| r.key = String::new()),
      with(|r| r.key = "a b".into()),
      with(|r| r.key = "k".repeat(MAX_EMAIL_REMINDER_KEY_CHARS + 1)),
      with(|r| r.content.title = "x".repeat(MAX_EMAIL_REMINDER_TEXT_CHARS + 1)),
      with(|r| r.content.title = "Line\nbreak".into()),
      with(|r| r.content.calendar_name = "Tab\tname".into()),
      with(|r| r.content.time_zone = "Mars/Olympus".into()),
      with(|r| r.content.time_zone = "europe/berlin".into()),
      with(|r| r.content.maybe_join_url = Some("javascript:alert(1)".into())),
      with(|r| r.content.maybe_join_url = Some("https://example.com/a b".into())),
      with(|r| r.content.ends_at = UnixMillis(NOW_MS)),
      with(|r| r.fire_at = UnixMillis(NOW_MS - 25 * HOUR_MS)),
      with(|r| r.fire_at = UnixMillis(NOW_MS + 401 * 24 * HOUR_MS)),
      with(|r| r.fire_at = UnixMillis(i64::MAX)),
    ] {
      assert!(
        check_registrations(std::slice::from_ref(&broken), 5, now()).is_err(),
        "{broken:?}"
      );
    }
    let two_lines = with(|r| r.content.maybe_location = Some("Street 1\nTown".into()));
    assert!(check_registrations(&[two_lines], 5, now()).is_ok());
  }

  fn now() -> OffsetDateTime {
    timestamp(NOW_MS, "now").unwrap()
  }

  fn with(change: impl FnOnce(&mut EmailReminderRegistration)) -> EmailReminderRegistration {
    let mut registration = registration("key:0");
    change(&mut registration);
    registration
  }

  fn registration(key: &str) -> EmailReminderRegistration {
    EmailReminderRegistration {
      key: key.into(),
      fire_at: UnixMillis(NOW_MS + HOUR_MS),
      content: EmailReminderContent {
        title: "Planning".into(),
        starts_at: UnixMillis(NOW_MS + 2 * HOUR_MS),
        ends_at: UnixMillis(NOW_MS + 3 * HOUR_MS),
        is_all_day: false,
        time_zone: "Europe/Berlin".into(),
        maybe_location: None,
        calendar_name: String::new(),
        maybe_join_url: Some("https://chat.example.com/meeting/abc".into()),
        language: MailLanguage::En,
      },
    }
  }
}
