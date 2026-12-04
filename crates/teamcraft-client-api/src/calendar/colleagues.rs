//! Colleagues' calendars (docs/calendar.md §6.3, "Colleagues' calendars"): a member opens other
//! people's calendars next to their own, Outlook style, and sees when they are busy, never what
//! they do. The blocks are the free/busy answer (`ChatBackend::free_busy`); the list of opened
//! people is part of the synced calendar settings, so it follows the user to every device.
//!
//! The day view draws one column per person ([`ColleagueCalendar::days`]); the week and month
//! views lay every shown person's blocks over the user's own days ([`ColleagueCalendars::overlay`]).
//! Overlapping blocks share the width with the core's day layout. One implementation for every
//! platform: [`of_backend`] composes it, the phones read it as JSON.

use jiff::civil::Date;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};
use teamcraft_proto::{BusyKind, UserFreeBusy, UserId};

use super::busy::{FreeBusyLookup, FreeBusyState, FreeBusyView};
use super::find_time::{MinuteSpan, clipped_span, day_bounds_ms};
use super::layout::{DaySpan, layout_day};
use super::screen::{day_at, format_day, zone_or_utc};
use super::settings::CalendarSettings;
use crate::backend::ChatBackend;

/// At most this many people are open at once (a free/busy question names them all; the server
/// answers for 50).
pub const MAX_COLLEAGUES: usize = 20;
/// The colours given to opened people in turn (the calendar list's swatches).
pub const COLLEAGUE_COLORS: [&str; 8] = [
  "#0090ff", "#e5484d", "#30a46c", "#f76b15", "#6e56cf", "#12a594", "#d6409f", "#ffc53d",
];
/// Blocks shorter than this get this much room in a column, like events.
const MIN_BLOCK_MINUTES: i64 = 15;
/// A range longer than this many days is cut (the server answers for 62).
const MAX_DAYS: usize = 62;

/// Everything the views draw for the opened people.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColleagueCalendars {
  /// The opened people in the order they were opened, hidden ones too (their toggles).
  pub people: Vec<ColleagueCalendar>,
  /// Per day of the range, the shown people's blocks laid out together (week and month views).
  pub overlay: Vec<OverlayDay>,
  /// "Looking up" while the server is asked.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_loading: bool,
  /// Something the views say above the blocks.
  #[serde(rename = "notice", default, skip_serializing_if = "Option::is_none")]
  pub maybe_notice: Option<ColleaguesNotice>,
}

/// One opened person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColleagueCalendar {
  pub user_id: UserId,
  /// `#rrggbb`.
  pub color: String,
  /// Switched off in the list: kept, but not looked up or drawn.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_hidden: bool,
  /// Later busy times may be missing (a long series).
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_truncated: bool,
  /// The person's own column per day of the range (day view); empty while hidden.
  pub days: Vec<ColleagueDay>,
}

/// One day of a person's column.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColleagueDay {
  /// `YYYY-MM-DD`.
  pub day: String,
  pub blocks: Vec<ColleagueBlock>,
}

/// A busy time in a day column, placed like an event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColleagueBlock {
  /// Minutes after midnight, cut to the day.
  pub start_minute: u32,
  pub end_minute: u32,
  pub kind: BusyKind,
  /// Index into [`ColleagueCalendars::people`].
  pub person: u16,
  pub column: u16,
  pub span: u16,
  pub columns: u16,
}

/// The shown people's blocks of one day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlayDay {
  /// `YYYY-MM-DD`.
  pub day: String,
  pub blocks: Vec<ColleagueBlock>,
}

/// Why the views show fewer blocks than asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColleaguesNotice {
  /// The server's policy has busy times off: only meetings show.
  BusyTimesOff,
  /// Guests can't see colleagues' calendars.
  NotForGuests,
  /// The server couldn't answer (offline, refused): nothing shows.
  Failed,
  #[serde(other)]
  Unknown,
}

/// The range the views show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColleaguesQuery {
  pub from_ms: i64,
  pub to_ms: i64,
  /// The viewer's zone (IANA); unknown or absent: UTC.
  #[serde(rename = "zone", default, skip_serializing_if = "Option::is_none")]
  pub maybe_zone: Option<String>,
}

/// An opened person in the synced settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColleagueLook {
  pub user_id: UserId,
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_hidden: bool,
  /// `#rrggbb`, picked when opened; `None`: one of [`COLLEAGUE_COLORS`] by position.
  #[serde(rename = "color", default, skip_serializing_if = "Option::is_none")]
  pub maybe_color: Option<String>,
}

/// A change to the list of opened people.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColleagueChange {
  /// Open the person's calendar (shown again if it was hidden).
  Open,
  Remove,
  Show,
  Hide,
}

impl ColleagueCalendars {
  /// Nothing to show, and why.
  pub fn refused(notice: ColleaguesNotice) -> Self {
    Self {
      maybe_notice: Some(notice),
      ..Self::default()
    }
  }
}

impl CalendarSettings {
  /// The settings with `change` applied to `user`; the same settings when nothing changes (a
  /// person opened twice, or one more than [`MAX_COLLEAGUES`]).
  pub fn with_colleague(&self, user: UserId, change: ColleagueChange) -> Self {
    let mut settings = self.clone();
    let maybe_index = settings.colleagues.iter().position(|look| look.user_id == user);
    match (change, maybe_index) {
      (ColleagueChange::Open, None) => {
        if settings.colleagues.len() < MAX_COLLEAGUES {
          let color = free_color(&settings.colleagues);
          settings.colleagues.push(ColleagueLook {
            user_id: user,
            is_hidden: false,
            maybe_color: Some(color),
          });
        }
      },
      (ColleagueChange::Open | ColleagueChange::Show, Some(index)) => {
        settings.colleagues[index].is_hidden = false;
      },
      (ColleagueChange::Hide, Some(index)) => settings.colleagues[index].is_hidden = true,
      (ColleagueChange::Remove, Some(index)) => {
        settings.colleagues.remove(index);
      },
      (ColleagueChange::Remove | ColleagueChange::Show | ColleagueChange::Hide, None) => {},
    }
    settings
  }

  /// Whether `user`'s calendar is open (shown or hidden).
  pub fn is_colleague_open(&self, user: UserId) -> bool {
    self.colleagues.iter().any(|look| look.user_id == user)
  }
}

/// Colleagues' calendars for `backend` (docs/calendar.md §6.3): the opened people of the synced
/// settings with their busy blocks over `query`'s range, laid out for the views. Built from the
/// settings, the verified policy and `ChatBackend::free_busy`, so it never waits either; guests get
/// nothing. A function, not a method of the backend: as a trait method every backend's vtable
/// would carry the layout and the time zone code into pages that never show a calendar (a guest's
/// meeting).
pub fn of_backend<B: ChatBackend + ?Sized>(backend: &B, query: &ColleaguesQuery) -> ColleagueCalendars {
  if backend.me().is_guest {
    return ColleagueCalendars::refused(ColleaguesNotice::NotForGuests);
  }
  let settings = backend.personal_calendar_settings();
  let maybe_view = lookup(&settings, query).map(|lookup| backend.free_busy(&lookup));
  let are_busy_times_off = !backend.calendar_access_rules().are_busy_times_published();
  calendars(&settings, query, maybe_view.as_ref(), are_busy_times_off)
}

/// The free/busy question for the shown people over the query's range; `None` when nobody is
/// shown (nothing to ask).
pub fn lookup(settings: &CalendarSettings, query: &ColleaguesQuery) -> Option<FreeBusyLookup> {
  let users: Vec<UserId> = opened(settings)
    .filter(|look| !look.is_hidden)
    .map(|look| look.user_id)
    .collect();
  (!users.is_empty() && query.to_ms > query.from_ms).then_some(FreeBusyLookup {
    users,
    from_ms: query.from_ms,
    to_ms: query.to_ms,
  })
}

/// Lays out the answer `maybe_view` (to [`lookup`]) for the views. `are_busy_times_off`: the
/// verified policy has free/busy off, so only meetings come back.
pub fn calendars(
  settings: &CalendarSettings,
  query: &ColleaguesQuery,
  maybe_view: Option<&FreeBusyView>,
  are_busy_times_off: bool,
) -> ColleagueCalendars {
  let zone = zone_or_utc(query.maybe_zone.as_deref());
  let days = days_of(query, &zone);
  let looks: Vec<&ColleagueLook> = opened(settings).collect();
  let mut people: Vec<ColleagueCalendar> = looks
    .iter()
    .enumerate()
    .map(|(index, look)| ColleagueCalendar {
      user_id: look.user_id,
      color: color_of(look, index),
      is_hidden: look.is_hidden,
      is_truncated: false,
      days: Vec::new(),
    })
    .collect();
  let answers: &[UserFreeBusy] = maybe_view.map_or(&[], |view| view.users.as_slice());
  // Per person, per day: the blocks before layout.
  let mut spans: Vec<Vec<Vec<(MinuteSpan, BusyKind)>>> = vec![Vec::new(); people.len()];
  for (index, person) in people.iter_mut().enumerate() {
    if person.is_hidden {
      continue;
    }
    let maybe_answer = answers.iter().find(|answer| answer.user_id == person.user_id);
    person.is_truncated = maybe_answer.is_some_and(|answer| answer.is_truncated);
    spans[index] = days
      .iter()
      .map(|day| {
        let bounds = day_bounds_ms(*day, &zone);
        maybe_answer
          .map(|answer| {
            answer
              .periods
              .iter()
              .filter_map(|period| {
                let span = clipped_span(period.starts_at.0, period.ends_at.0, bounds, &zone)?;
                Some((span, period.kind.clone()))
              })
              .collect()
          })
          .unwrap_or_default()
      })
      .collect();
  }
  for (index, person) in people.iter_mut().enumerate() {
    if person.is_hidden {
      continue;
    }
    let person_index = u16::try_from(index).unwrap_or(u16::MAX);
    person.days = days
      .iter()
      .zip(&spans[index])
      .map(|(day, day_spans)| ColleagueDay {
        day: format_day(*day),
        blocks: placed(day_spans.iter().map(|(span, kind)| (person_index, *span, kind))),
      })
      .collect();
  }
  let overlay = days
    .iter()
    .enumerate()
    .map(|(day_index, day)| OverlayDay {
      day: format_day(*day),
      blocks: placed(spans.iter().enumerate().flat_map(|(person, by_day)| {
        let person = u16::try_from(person).unwrap_or(u16::MAX);
        by_day
          .get(day_index)
          .into_iter()
          .flatten()
          .map(move |(span, kind)| (person, *span, kind))
      })),
    })
    .collect();
  let state = maybe_view.map(|view| view.state);
  let maybe_notice = match state {
    Some(FreeBusyState::Failed | FreeBusyState::Unknown) => Some(ColleaguesNotice::Failed),
    _ if are_busy_times_off && !people.is_empty() => Some(ColleaguesNotice::BusyTimesOff),
    _ => None,
  };
  ColleagueCalendars {
    people,
    overlay,
    is_loading: state == Some(FreeBusyState::Loading),
    maybe_notice,
  }
}

/// The opened people without doubles, at most [`MAX_COLLEAGUES`].
fn opened(settings: &CalendarSettings) -> impl Iterator<Item = &ColleagueLook> {
  settings
    .colleagues
    .iter()
    .enumerate()
    .filter(|(index, look)| {
      !settings.colleagues[..*index]
        .iter()
        .any(|earlier| earlier.user_id == look.user_id)
    })
    .map(|(_, look)| look)
    .take(MAX_COLLEAGUES)
}

/// The days of the range in `zone`, at most [`MAX_DAYS`].
fn days_of(query: &ColleaguesQuery, zone: &TimeZone) -> Vec<Date> {
  if query.to_ms <= query.from_ms {
    return Vec::new();
  }
  let last = day_at(query.to_ms - 1, zone);
  let mut days = Vec::new();
  let mut day = day_at(query.from_ms, zone);
  while day <= last && days.len() < MAX_DAYS {
    days.push(day);
    let Ok(next) = day.tomorrow() else {
      break;
    };
    day = next;
  }
  days
}

/// The blocks placed with the day layout, in the input's order.
fn placed<'a>(items: impl Iterator<Item = (u16, MinuteSpan, &'a BusyKind)>) -> Vec<ColleagueBlock> {
  let items: Vec<(u16, MinuteSpan, &BusyKind)> = items.collect();
  let spans: Vec<DaySpan> = items
    .iter()
    .map(|(_, span, _)| DaySpan {
      start: i64::from(span.start),
      end: i64::from(span.end),
    })
    .collect();
  layout_day(&spans, MIN_BLOCK_MINUTES)
    .into_iter()
    .zip(items)
    .map(|(placement, (person, span, kind))| ColleagueBlock {
      start_minute: span.start,
      end_minute: span.end,
      kind: kind.clone(),
      person,
      column: placement.column,
      span: placement.span,
      columns: placement.columns,
    })
    .collect()
}

/// The person's colour: the stored one when it is `#rrggbb`, else one by position.
fn color_of(look: &ColleagueLook, index: usize) -> String {
  look
    .maybe_color
    .clone()
    .filter(|color| is_hex_color(color))
    .unwrap_or_else(|| COLLEAGUE_COLORS[index % COLLEAGUE_COLORS.len()].to_owned())
}

/// The first colour no opened person has, else the next in turn.
fn free_color(looks: &[ColleagueLook]) -> String {
  COLLEAGUE_COLORS
    .iter()
    .find(|color| {
      !looks
        .iter()
        .any(|look| look.maybe_color.as_deref() == Some(**color))
    })
    .copied()
    .unwrap_or(COLLEAGUE_COLORS[looks.len() % COLLEAGUE_COLORS.len()])
    .to_owned()
}

fn is_hex_color(text: &str) -> bool {
  text.len() == 7 && text.starts_with('#') && text[1..].chars().all(|character| character.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
  use teamcraft_proto::{BusyPeriod, UnixMillis};

  use super::*;

  /// 2026-12-07 00:00 UTC, a Monday.
  const MONDAY_MS: i64 = 1_796_601_600_000;
  const HOUR_MS: i64 = 3_600_000;
  const DAY_MS: i64 = 24 * HOUR_MS;

  mod settings {
    use super::*;

    #[test]
    fn opening_twice_keeps_one_entry_and_shows_it_again() {
      let anna = user(1);
      let settings = CalendarSettings::default().with_colleague(anna, ColleagueChange::Open);
      let hidden = settings.with_colleague(anna, ColleagueChange::Hide);
      assert!(hidden.colleagues[0].is_hidden);
      let again = hidden.with_colleague(anna, ColleagueChange::Open);
      assert_eq!(again.colleagues.len(), 1);
      assert!(!again.colleagues[0].is_hidden);
      assert!(again.is_colleague_open(anna));
      let removed = again.with_colleague(anna, ColleagueChange::Remove);
      assert!(removed.colleagues.is_empty());
      assert_eq!(removed.with_colleague(anna, ColleagueChange::Hide), removed);
    }

    #[test]
    fn colours_go_round_and_free_ones_are_reused() {
      let mut settings = CalendarSettings::default();
      for id in 1..=3 {
        settings = settings.with_colleague(user(id), ColleagueChange::Open);
      }
      let colors: Vec<_> = settings
        .colleagues
        .iter()
        .map(|look| look.maybe_color.clone())
        .collect();
      assert_eq!(colors[0].as_deref(), Some(COLLEAGUE_COLORS[0]));
      assert_eq!(colors[2].as_deref(), Some(COLLEAGUE_COLORS[2]));
      settings = settings
        .with_colleague(user(1), ColleagueChange::Remove)
        .with_colleague(user(4), ColleagueChange::Open);
      assert_eq!(
        settings.colleagues[2].maybe_color.as_deref(),
        Some(COLLEAGUE_COLORS[0])
      );
    }

    #[test]
    fn no_more_than_the_limit_are_opened() {
      let mut settings = CalendarSettings::default();
      for id in 1..=u64::try_from(MAX_COLLEAGUES + 3).unwrap() {
        settings = settings.with_colleague(user(id), ColleagueChange::Open);
      }
      assert_eq!(settings.colleagues.len(), MAX_COLLEAGUES);
    }

    #[test]
    fn the_list_round_trips_and_old_settings_read_without_it() {
      let settings = CalendarSettings::default().with_colleague(user(9), ColleagueChange::Open);
      let json = serde_json::to_string(&settings).unwrap();
      assert!(
        json.contains(r##""colleagues":[{"user_id":"9","color":"#0090ff"}]"##),
        "{json}"
      );
      assert_eq!(serde_json::from_str::<CalendarSettings>(&json).unwrap(), settings);
      let old: CalendarSettings = serde_json::from_str(r#"{"work_days":["mon"]}"#).unwrap();
      assert!(old.colleagues.is_empty());
    }
  }

  mod lookups {
    use super::*;

    #[test]
    fn only_shown_people_are_asked_for() {
      let settings = opened_settings().with_colleague(user(2), ColleagueChange::Hide);
      let found = lookup(&settings, &week()).unwrap();
      assert_eq!(found.users, vec![user(1)]);
      assert_eq!((found.from_ms, found.to_ms), (MONDAY_MS, MONDAY_MS + 7 * DAY_MS));
      let none = settings.with_colleague(user(1), ColleagueChange::Hide);
      assert_eq!(lookup(&none, &week()), None);
      assert_eq!(lookup(&CalendarSettings::default(), &week()), None);
    }
  }

  mod layout {
    use super::*;

    #[test]
    fn each_person_gets_a_column_per_day_and_the_overlay_shares_the_width() {
      let view = ready(vec![
        answer(
          1,
          &[(MONDAY_MS + 10 * HOUR_MS, MONDAY_MS + 11 * HOUR_MS, BusyKind::Busy)],
        ),
        answer(
          2,
          &[(
            MONDAY_MS + 10 * HOUR_MS + 30 * 60_000,
            MONDAY_MS + 12 * HOUR_MS,
            BusyKind::Tentative,
          )],
        ),
      ]);
      let laid_out = calendars(&opened_settings(), &week(), Some(&view), false);
      assert_eq!(laid_out.people.len(), 2);
      assert_eq!(laid_out.people[0].days.len(), 7);
      let anna_monday = &laid_out.people[0].days[0];
      assert_eq!(anna_monday.day, "2026-12-07");
      assert_eq!(
        (
          anna_monday.blocks[0].start_minute,
          anna_monday.blocks[0].end_minute
        ),
        (600, 660)
      );
      assert_eq!(anna_monday.blocks[0].columns, 1);
      let monday = &laid_out.overlay[0];
      assert_eq!(monday.blocks.len(), 2);
      assert_eq!(monday.blocks[0].person, 0);
      assert_eq!(monday.blocks[1].person, 1);
      assert_eq!(monday.blocks[1].kind, BusyKind::Tentative);
      assert!(monday.blocks.iter().all(|block| block.columns == 2));
      assert!(laid_out.overlay[1].blocks.is_empty());
      assert!(!laid_out.is_loading && laid_out.maybe_notice.is_none());
    }

    #[test]
    fn a_block_over_midnight_is_cut_into_both_days() {
      let view = ready(vec![answer(
        1,
        &[(
          MONDAY_MS + 22 * HOUR_MS,
          MONDAY_MS + 26 * HOUR_MS,
          BusyKind::OutOfOffice,
        )],
      )]);
      let laid_out = calendars(&opened_settings(), &week(), Some(&view), false);
      let days = &laid_out.people[0].days;
      assert_eq!(
        (days[0].blocks[0].start_minute, days[0].blocks[0].end_minute),
        (1320, 1440)
      );
      assert_eq!(
        (days[1].blocks[0].start_minute, days[1].blocks[0].end_minute),
        (0, 120)
      );
    }

    #[test]
    fn days_follow_the_viewers_zone() {
      let query = ColleaguesQuery {
        maybe_zone: Some("Europe/Berlin".to_owned()),
        from_ms: MONDAY_MS - HOUR_MS,
        to_ms: MONDAY_MS + 23 * HOUR_MS,
      };
      let view = ready(vec![answer(
        1,
        &[(MONDAY_MS + 9 * HOUR_MS, MONDAY_MS + 10 * HOUR_MS, BusyKind::Busy)],
      )]);
      let laid_out = calendars(&opened_settings(), &query, Some(&view), false);
      assert_eq!(laid_out.overlay.len(), 1);
      assert_eq!(laid_out.overlay[0].blocks[0].start_minute, 600);
    }

    #[test]
    fn hidden_people_are_listed_without_blocks() {
      let settings = opened_settings().with_colleague(user(1), ColleagueChange::Hide);
      let view = ready(vec![answer(
        2,
        &[(MONDAY_MS, MONDAY_MS + HOUR_MS, BusyKind::Busy)],
      )]);
      let laid_out = calendars(&settings, &week(), Some(&view), false);
      assert!(laid_out.people[0].is_hidden && laid_out.people[0].days.is_empty());
      assert_eq!(laid_out.overlay[0].blocks.len(), 1);
      assert_eq!(laid_out.overlay[0].blocks[0].person, 1);
    }
  }

  mod notices {
    use super::*;

    #[test]
    fn loading_failure_and_policy_are_told() {
      let mut view = ready(Vec::new());
      view.state = FreeBusyState::Loading;
      assert!(calendars(&opened_settings(), &week(), Some(&view), false).is_loading);
      view.state = FreeBusyState::Failed;
      assert_eq!(
        calendars(&opened_settings(), &week(), Some(&view), false).maybe_notice,
        Some(ColleaguesNotice::Failed)
      );
      view.state = FreeBusyState::Ready;
      assert_eq!(
        calendars(&opened_settings(), &week(), Some(&view), true).maybe_notice,
        Some(ColleaguesNotice::BusyTimesOff)
      );
      assert_eq!(
        calendars(&CalendarSettings::default(), &week(), None, true).maybe_notice,
        None
      );
    }

    #[test]
    fn notices_are_forward_compatible() {
      let notice: ColleaguesNotice = serde_json::from_str(r#""someday""#).unwrap();
      assert_eq!(notice, ColleaguesNotice::Unknown);
      assert_eq!(
        serde_json::to_string(&ColleaguesNotice::BusyTimesOff).unwrap(),
        r#""busy_times_off""#
      );
    }
  }

  fn opened_settings() -> CalendarSettings {
    CalendarSettings::default()
      .with_colleague(user(1), ColleagueChange::Open)
      .with_colleague(user(2), ColleagueChange::Open)
  }

  fn week() -> ColleaguesQuery {
    ColleaguesQuery {
      from_ms: MONDAY_MS,
      to_ms: MONDAY_MS + 7 * DAY_MS,
      maybe_zone: None,
    }
  }

  fn ready(users: Vec<UserFreeBusy>) -> FreeBusyView {
    FreeBusyView {
      state: FreeBusyState::Ready,
      users,
    }
  }

  fn answer(id: u64, periods: &[(i64, i64, BusyKind)]) -> UserFreeBusy {
    UserFreeBusy {
      user_id: user(id),
      periods: periods
        .iter()
        .map(|(starts, ends, kind)| BusyPeriod {
          starts_at: UnixMillis(*starts),
          ends_at: UnixMillis(*ends),
          kind: kind.clone(),
        })
        .collect(),
      is_truncated: false,
    }
  }

  fn user(id: u64) -> UserId {
    id.to_string().parse().unwrap()
  }
}
