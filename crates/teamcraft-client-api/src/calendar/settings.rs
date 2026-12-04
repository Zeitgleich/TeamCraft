//! Personal calendar settings (docs/calendar.md §10.4): per user, synced to the user's devices in the
//! key bag's account data (e2ee.md §6.4), so the server doesn't learn them. Every field has a
//! default, so settings written by an older or newer version read back.

use std::collections::BTreeMap;

use jiff::SignedDuration;
use jiff::civil::{Time, Weekday};
use serde::{Deserialize, Serialize};
use teamcraft_proto::{CalendarId, ReminderChannel, Weekday as WeekdayProto};

use super::colleagues::ColleagueLook;
use super::reminder_draft::{ReminderDraft, ReminderWhen};
use super::rrule::{RecurrenceRule, weekday_from_proto, weekday_to_proto};
use super::time::ZoneName;

/// New events last this long by default.
pub const DEFAULT_EVENT_LENGTH: SignedDuration = SignedDuration::from_mins(30);
/// New events remind this long before by default (meetings keep their server's 5 min).
pub const DEFAULT_REMINDER: SignedDuration = SignedDuration::from_mins(10);
/// Longest default length or reminder a setting may hold.
const MAX_SETTING_MINUTES: u32 = 14 * 24 * 60;

/// The user's calendar settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CalendarSettings {
  /// Monday to Friday by default; days this version doesn't know are ignored.
  pub work_days: Vec<WeekdayProto>,
  pub working_hours: WorkingHours,
  pub first_day_of_week: FirstDayOfWeek,
  /// Length of new events and meetings.
  pub default_length_minutes: u32,
  /// Reminder of new events; `None`: no reminder. Read by older apps; this version reads
  /// [`Self::maybe_default_timed_reminders`] first and keeps this one in step
  /// ([`Self::set_default_timed_reminders`]).
  #[serde(rename = "default_reminder_minutes")]
  pub maybe_default_reminder_minutes: Option<u32>,
  /// Reminder rows of new timed events and tasks with a due time (§10.4); `None`: as
  /// [`Self::maybe_default_reminder_minutes`] says.
  #[serde(rename = "default_timed_reminders", skip_serializing_if = "Option::is_none")]
  pub maybe_default_timed_reminders: Option<Vec<ReminderDraft>>,
  /// Reminder rows of new all-day events and tasks due on a day; none by default.
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub default_all_day_reminders: Vec<ReminderDraft>,
  /// Per calendar: hidden, and the user's own colour for it.
  pub calendars: BTreeMap<CalendarId, CalendarLook>,
  /// A second zone column in the week and day views (desktop).
  #[serde(rename = "second_time_zone")]
  pub maybe_second_time_zone: Option<String>,
  /// Colleagues' calendars the user opened next to their own (docs/calendar.md §6.3), in order.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub colleagues: Vec<ColleagueLook>,
}

/// The hours shown first and not shaded in the day and week views.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkingHours {
  /// Minutes after midnight.
  pub start_minute: u16,
  /// Minutes after midnight; after `start_minute`.
  pub end_minute: u16,
}

/// Which day weeks start on in the week and month views and the date pickers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FirstDayOfWeek {
  /// From the app's language and region.
  #[default]
  FromLocale,
  Day {
    day: WeekdayProto,
  },
  /// Written by a newer version.
  #[serde(other)]
  Unknown,
}

/// The user's view of one calendar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct CalendarLook {
  pub is_hidden: bool,
  /// `#rrggbb`; `None`: the calendar's own colour.
  #[serde(rename = "color")]
  pub maybe_color: Option<String>,
  /// "Tell me about new and changed events" (§8): changes others make to this team calendar
  /// notify. Off by default.
  pub notifies_changes: bool,
  /// Left out of free/busy (docs/calendar.md §6.3): a private calendar's times stay invisible to
  /// colleagues and to "in a meeting". Included by default.
  pub is_free_busy_excluded: bool,
  /// The opaque key the calendar's busy records are published under (§6.3), made by the first of
  /// the user's devices that publishes it, so the others replace the same set. Never the calendar's
  /// ID: the server isn't told which calendar a busy time comes from.
  #[serde(rename = "busy_source")]
  pub maybe_busy_source: Option<String>,
  /// The one-time notice "Calendar apps need the server to read this calendar" was shown and
  /// confirmed (docs/calendar.md §7.2): later app passwords for it switch it without asking.
  pub has_seen_caldav_notice: bool,
}

impl Default for CalendarSettings {
  fn default() -> Self {
    Self {
      work_days: vec![
        WeekdayProto::Monday,
        WeekdayProto::Tuesday,
        WeekdayProto::Wednesday,
        WeekdayProto::Thursday,
        WeekdayProto::Friday,
      ],
      working_hours: WorkingHours::default(),
      first_day_of_week: FirstDayOfWeek::FromLocale,
      default_length_minutes: minutes(DEFAULT_EVENT_LENGTH),
      maybe_default_reminder_minutes: Some(minutes(DEFAULT_REMINDER)),
      maybe_default_timed_reminders: None,
      default_all_day_reminders: Vec::new(),
      calendars: BTreeMap::new(),
      maybe_second_time_zone: None,
      colleagues: Vec::new(),
    }
  }
}

impl Default for WorkingHours {
  fn default() -> Self {
    Self {
      start_minute: 8 * 60,
      end_minute: 18 * 60,
    }
  }
}

impl CalendarSettings {
  /// The work days in week order, without doubles and unknown days.
  pub fn work_days(&self) -> Vec<Weekday> {
    let mut days: Vec<Weekday> = self.work_days.iter().filter_map(weekday_from_proto).collect();
    days.sort_by_key(|day| day.to_monday_zero_offset());
    days.dedup();
    days
  }

  pub fn set_work_days(&mut self, days: &[Weekday]) {
    let mut days = days.to_vec();
    days.sort_by_key(|day| day.to_monday_zero_offset());
    days.dedup();
    self.work_days = days.into_iter().map(weekday_to_proto).collect();
  }

  /// The editor's "every working day" rule; `None` when no work day is set.
  pub fn every_working_day(&self) -> Option<RecurrenceRule> {
    RecurrenceRule::every_working_day(&self.work_days())
  }

  /// The first day of the week, for a locale such as `de-DE` or `en-US`.
  pub fn first_day_of_week(&self, locale: &str) -> Weekday {
    match &self.first_day_of_week {
      FirstDayOfWeek::Day { day } => weekday_from_proto(day).unwrap_or_else(|| first_day_for_locale(locale)),
      FirstDayOfWeek::FromLocale | FirstDayOfWeek::Unknown => first_day_for_locale(locale),
    }
  }

  /// Length of new events, within sensible bounds.
  pub fn default_length(&self) -> SignedDuration {
    let minutes = self.default_length_minutes.clamp(1, MAX_SETTING_MINUTES);
    SignedDuration::from_mins(i64::from(minutes))
  }

  /// Reminder of new events, if any.
  pub fn default_reminder(&self) -> Option<SignedDuration> {
    self
      .maybe_default_reminder_minutes
      .map(|minutes| SignedDuration::from_mins(i64::from(minutes.min(MAX_SETTING_MINUTES))))
  }

  /// Reminder rows of new timed entries.
  pub fn default_timed_reminders(&self) -> Vec<ReminderDraft> {
    match &self.maybe_default_timed_reminders {
      Some(rows) => rows.clone(),
      None => self
        .default_reminder()
        .and_then(|before| u32::try_from(before.as_mins()).ok())
        .map(ReminderDraft::app_before_minutes)
        .into_iter()
        .collect(),
    }
  }

  /// Reminder rows of new all-day entries and tasks due on a day.
  pub fn default_all_day_reminders(&self) -> Vec<ReminderDraft> {
    self.default_all_day_reminders.clone()
  }

  /// Sets the timed default rows, and the older single minute value to the first app row before
  /// the start (for apps that only read that).
  pub fn set_default_timed_reminders(&mut self, rows: Vec<ReminderDraft>) {
    self.maybe_default_reminder_minutes = rows.iter().find_map(|row| match (&row.channel, &row.when) {
      (ReminderChannel::App, ReminderWhen::Before { amount, unit }) => {
        u32::try_from(i64::from(*amount).saturating_mul(unit.minutes())).ok()
      },
      _ => None,
    });
    self.maybe_default_timed_reminders = Some(rows);
  }

  /// The working hours as times; the defaults when the stored ones are out of order.
  pub fn working_hours(&self) -> (Time, Time) {
    let hours = if self.working_hours.start_minute < self.working_hours.end_minute
      && self.working_hours.end_minute <= 24 * 60
    {
      self.working_hours
    } else {
      WorkingHours::default()
    };
    (minute_of_day(hours.start_minute), minute_of_day(hours.end_minute))
  }

  /// The second zone column, when one is set and known.
  pub fn second_time_zone(&self) -> Option<ZoneName> {
    self.maybe_second_time_zone.as_deref().and_then(ZoneName::iana)
  }

  pub fn is_calendar_hidden(&self, calendar: CalendarId) -> bool {
    self.calendars.get(&calendar).is_some_and(|look| look.is_hidden)
  }

  /// Whether the user left the calendar out of free/busy (docs/calendar.md §6.3).
  pub fn is_free_busy_excluded(&self, calendar: CalendarId) -> bool {
    self
      .calendars
      .get(&calendar)
      .is_some_and(|look| look.is_free_busy_excluded)
  }
}

/// The first day of the week customary for a locale (`de`, `en-US`, `ar_EG`): Sunday in the
/// Americas and much of Asia, Saturday in parts of the Middle East, Monday elsewhere (CLDR
/// `firstDay`, the regions TeamCraft is likely used in).
pub fn first_day_for_locale(locale: &str) -> Weekday {
  let mut parts = locale.split(['-', '_']);
  let language = parts.next().unwrap_or_default().to_ascii_lowercase();
  let maybe_region = parts
    .find(|part| part.len() == 2 && part.chars().all(|character| character.is_ascii_alphabetic()))
    .map(str::to_ascii_uppercase);
  let region = maybe_region.unwrap_or_else(|| default_region(&language).to_owned());
  match region.as_str() {
    "US" | "CA" | "MX" | "BR" | "JP" | "KR" | "IL" | "PH" | "IN" | "ZA" | "AU" | "HK" | "TW" | "SA"
    | "PE" | "CO" | "VE" | "GT" | "SV" | "HN" | "NI" | "PA" | "DO" | "PR" | "PY" | "TH" | "ID" | "KE"
    | "ZW" => Weekday::Sunday,
    "AE" | "AF" | "BH" | "DJ" | "DZ" | "EG" | "IQ" | "IR" | "JO" | "KW" | "LY" | "OM" | "QA" | "SD"
    | "SY" => Weekday::Saturday,
    _ => Weekday::Monday,
  }
}

/// The region a bare language usually means.
fn default_region(language: &str) -> &'static str {
  match language {
    "en" => "US",
    "ja" => "JP",
    "ko" => "KR",
    "he" => "IL",
    "pt" => "BR",
    "ar" => "EG",
    "fa" => "IR",
    _ => "",
  }
}

fn minutes(duration: SignedDuration) -> u32 {
  u32::try_from(duration.as_mins()).unwrap_or(0)
}

fn minute_of_day(minute: u16) -> Time {
  if minute >= 24 * 60 {
    return Time::MAX;
  }
  let hour = i8::try_from(minute / 60).unwrap_or(0);
  let minute = i8::try_from(minute % 60).unwrap_or(0);
  Time::new(hour, minute, 0, 0).unwrap_or(Time::MIN)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_defaults_are_the_documented_ones() {
    let settings = CalendarSettings::default();
    assert_eq!(
      settings.work_days(),
      vec![
        Weekday::Monday,
        Weekday::Tuesday,
        Weekday::Wednesday,
        Weekday::Thursday,
        Weekday::Friday
      ]
    );
    assert_eq!(
      settings.working_hours(),
      (Time::new(8, 0, 0, 0).unwrap(), Time::new(18, 0, 0, 0).unwrap())
    );
    assert_eq!(settings.default_length(), SignedDuration::from_mins(30));
    assert_eq!(settings.default_reminder(), Some(SignedDuration::from_mins(10)));
    assert_eq!(settings.first_day_of_week("de-DE"), Weekday::Monday);
    assert_eq!(settings.first_day_of_week("en-US"), Weekday::Sunday);
    assert_eq!(
      settings.every_working_day().unwrap().to_ical(),
      "FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR"
    );
  }

  #[test]
  fn settings_round_trip_through_json() {
    let mut settings = CalendarSettings::default();
    settings.set_work_days(&[
      Weekday::Sunday,
      Weekday::Monday,
      Weekday::Tuesday,
      Weekday::Wednesday,
      Weekday::Thursday,
    ]);
    settings.first_day_of_week = FirstDayOfWeek::Day {
      day: WeekdayProto::Sunday,
    };
    settings.maybe_default_reminder_minutes = None;
    settings.calendars.insert(
      "7".parse().unwrap(),
      CalendarLook {
        is_hidden: true,
        maybe_color: Some("#336699".to_owned()),
        notifies_changes: true,
        is_free_busy_excluded: true,
        maybe_busy_source: Some("b-0123456789abcdef".to_owned()),
        has_seen_caldav_notice: true,
      },
    );
    settings.maybe_second_time_zone = Some("America/New_York".to_owned());
    let json = serde_json::to_string(&settings).unwrap();
    assert_eq!(serde_json::from_str::<CalendarSettings>(&json).unwrap(), settings);
    assert!(settings.is_calendar_hidden("7".parse().unwrap()));
    assert_eq!(settings.second_time_zone().unwrap().as_str(), "America/New_York");
    assert_eq!(
      settings.every_working_day().unwrap().to_ical(),
      "FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,SU"
    );
  }

  #[test]
  fn missing_and_unknown_fields_read_as_defaults() {
    let settings: CalendarSettings = serde_json::from_str(
      r#"{"work_days":["mon","someday"],"first_day_of_week":{"kind":"lunar"},"new_field":1}"#,
    )
    .unwrap();
    assert_eq!(settings.work_days(), vec![Weekday::Monday]);
    assert_eq!(settings.first_day_of_week, FirstDayOfWeek::Unknown);
    assert_eq!(settings.first_day_of_week("ar-EG"), Weekday::Saturday);
    assert_eq!(settings.default_length(), SignedDuration::from_mins(30));
    assert_eq!(
      serde_json::from_str::<CalendarSettings>("{}").unwrap(),
      CalendarSettings::default()
    );
  }

  #[test]
  fn default_reminder_rows_read_the_older_minutes_and_keep_them_in_step() {
    let mut settings = CalendarSettings::default();
    assert_eq!(
      settings.default_timed_reminders(),
      vec![ReminderDraft::app_before_minutes(10)]
    );
    assert!(settings.default_all_day_reminders().is_empty());
    settings.set_default_timed_reminders(vec![
      ReminderDraft {
        channel: ReminderChannel::Email,
        when: ReminderWhen::before_minutes(24 * 60),
      },
      ReminderDraft::app_before_minutes(120),
    ]);
    assert_eq!(settings.maybe_default_reminder_minutes, Some(120));
    let json = serde_json::to_string(&settings).unwrap();
    let back: CalendarSettings = serde_json::from_str(&json).unwrap();
    assert_eq!(back.default_timed_reminders().len(), 2);
    settings.set_default_timed_reminders(Vec::new());
    assert_eq!(settings.maybe_default_reminder_minutes, None);
    assert!(settings.default_timed_reminders().is_empty());
  }

  #[test]
  fn out_of_order_working_hours_fall_back_to_the_defaults() {
    let settings = CalendarSettings {
      working_hours: WorkingHours {
        start_minute: 1000,
        end_minute: 10,
      },
      ..CalendarSettings::default()
    };
    assert_eq!(
      settings.working_hours(),
      CalendarSettings::default().working_hours()
    );
  }

  #[test]
  fn locales_pick_their_first_day() {
    for (locale, day) in [
      ("de", Weekday::Monday),
      ("en", Weekday::Sunday),
      ("en-GB", Weekday::Monday),
      ("en_US", Weekday::Sunday),
      ("fr-CA", Weekday::Sunday),
      ("ar", Weekday::Saturday),
      ("", Weekday::Monday),
      ("zh-Hant-TW", Weekday::Sunday),
    ] {
      assert_eq!(first_day_for_locale(locale), day, "{locale}");
    }
  }
}
