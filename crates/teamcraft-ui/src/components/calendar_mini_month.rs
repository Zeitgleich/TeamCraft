//! The small month at the top of the calendar list (docs/calendar.md §10.1): a month with its week
//! numbers, today marked and the days the calendar shows highlighted. A day moves the calendar
//! there; the arrows page the small month only, so the user can look ahead before jumping.
//!
//! The grid is one tab stop: the focused day moves with the arrow keys (a week with up and down),
//! Page Up and Page Down change the month, Enter or Space shows the day.

use jiff::ToSpan;
use jiff::civil::{Date, Weekday};
use leptos::html;
use leptos::prelude::*;
use teamcraft_client_api::calendar::screen::{CalendarViewKind, day_start_ms, zone_or_utc};
use teamcraft_client_api::calendar::settings::CalendarSettings;

use crate::calendar_nav::{CalendarNav, today};
use crate::clock::{CalendarLabel, format_calendar, local_time_zone};
use crate::components::icons::{Icon, IconName};
use crate::i18n::use_i18n;

/// Six weeks, so the month's height doesn't change from month to month.
const WEEKS: usize = 6;

#[component]
pub fn MiniMonth(settings: Memo<CalendarSettings>) -> impl IntoView {
  let i18n = use_i18n();
  let nav = use_context::<CalendarNav>().unwrap_or_default();
  let zone = StoredValue::new(zone_or_utc(local_time_zone().as_deref()));
  // The month shown here follows the calendar, and pages on its own with the arrows.
  let month = RwSignal::new(nav.anchor.get_untracked().first_of_month());
  let focused = RwSignal::new(nav.anchor.get_untracked());
  Effect::new(move |_| {
    let anchor = nav.anchor.get();
    month.set(anchor.first_of_month());
    focused.set(anchor);
  });
  let first_day =
    Memo::new(move |_| settings.with(|settings| settings.first_day_of_week(i18n.locale().tag())));
  // The days a day or week view shows; a month or the agenda would mark the whole small month.
  let shown = Memo::new(move |_| {
    let kind = nav.kind.get();
    if matches!(kind, CalendarViewKind::Month | CalendarViewKind::Agenda) {
      return Vec::new();
    }
    let work_days = settings.with(CalendarSettings::work_days);
    kind
      .shown_days(nav.anchor.get(), first_day.get(), &work_days)
      .days
  });

  let weeks = Memo::new(move |_| month_weeks(month.get(), first_day.get()));
  let grid = NodeRef::<html::Div>::new();
  let page = move |months: i32| {
    month.update(|month| *month = add_months(*month, months));
    focused.update(|day| *day = add_months(*day, months));
  };
  let show = move |day: Date| {
    nav.anchor.set(day);
  };
  let on_keydown = move |ev: web_sys::KeyboardEvent| {
    let step: Option<i64> = match ev.key().as_str() {
      "ArrowLeft" => Some(-1),
      "ArrowRight" => Some(1),
      "ArrowUp" => Some(-7),
      "ArrowDown" => Some(7),
      _ => None,
    };
    let next = match (step, ev.key().as_str()) {
      (Some(days), _) => focused.get_untracked().checked_add(days.days()).ok(),
      (None, "PageUp") => Some(add_months(focused.get_untracked(), -1)),
      (None, "PageDown") => Some(add_months(focused.get_untracked(), 1)),
      (None, "Enter" | " ") => {
        ev.prevent_default();
        show(focused.get_untracked());
        return;
      },
      _ => None,
    };
    let Some(next) = next else {
      return;
    };
    ev.prevent_default();
    focused.set(next);
    if next.first_of_month() != month.get_untracked() {
      month.set(next.first_of_month());
    }
    focus_day(grid);
  };
  let title = move || {
    let at = day_start_ms(month.get(), &zone.get_value());
    format_calendar(at, CalendarLabel::Month, i18n.locale().tag())
  };
  view! {
    <div class="cal-mini">
      <div class="cal-mini-head">
        <h3 class="cal-mini-title" aria-live="polite">{title}</h3>
        <button type="button" class="icon-btn icon-btn-small" aria-label=move || i18n.t("calendar-mini-previous") title=move || i18n.t("calendar-mini-previous") on:click=move |_| page(-1)>
          <Icon name=IconName::ChevronLeft />
        </button>
        <button type="button" class="icon-btn icon-btn-small" aria-label=move || i18n.t("calendar-mini-next") title=move || i18n.t("calendar-mini-next") on:click=move |_| page(1)>
          <Icon name=IconName::ChevronRight />
        </button>
      </div>
      <div class="cal-mini-grid" role="grid" aria-label=title node_ref=grid on:keydown=on_keydown>
        <div class="cal-mini-row" role="row">
          <span class="cal-mini-week" role="columnheader">
            <span class="visually-hidden">{move || i18n.t("calendar-week-column")}</span>
          </span>
          {move || {
            let first_week = weeks.with(|weeks| weeks.first().map(|week| week.days));
            first_week
              .into_iter()
              .flatten()
              .map(|day| {
                let name = format_calendar(day_start_ms(day, &zone.get_value()), CalendarLabel::Weekday, i18n.locale().tag());
                let title = name.clone();
                let initial = name.chars().next().map(|first| first.to_uppercase().collect::<String>()).unwrap_or_default();
                view! {
                  <span class="cal-mini-weekday" role="columnheader" title=title>
                    <span aria-hidden="true">{initial}</span>
                    <span class="visually-hidden">{name}</span>
                  </span>
                }
              })
              .collect_view()
          }}
        </div>
        {move || {
          weeks
            .get()
            .into_iter()
            .map(|week| {
              view! {
                <div class="cal-mini-row" role="row">
                  <span class="cal-mini-week" role="rowheader">{week.number.to_string()}</span>
                  {week
                    .days
                    .into_iter()
                    .map(|day| {
                      let at = day_start_ms(day, &zone.get_value());
                      view! {
                        <button
                          type="button"
                          role="gridcell"
                          class="cal-mini-day"
                          class:is-other-month=move || day.first_of_month() != month.get()
                          class:is-today=move || day == today()
                          class:is-shown=move || shown.with(|shown| shown.contains(&day))
                          class:is-anchor=move || nav.anchor.get() == day
                          aria-selected=move || shown.with(|shown| shown.contains(&day)).to_string()
                          aria-label=move || format_calendar(at, CalendarLabel::FullDay, i18n.locale().tag())
                          tabindex=move || if focused.get() == day { "0" } else { "-1" }
                          on:click=move |_| {
                            focused.set(day);
                            show(day);
                          }
                        >
                          {move || format_calendar(at, CalendarLabel::Day, i18n.locale().tag())}
                        </button>
                      }
                    })
                    .collect_view()}
                </div>
              }
            })
            .collect_view()
        }}
      </div>
    </div>
  }
}

/// One row of the small month: its ISO week number and its seven days.
#[derive(Clone, Debug, PartialEq, Eq)]
struct MiniWeek {
  number: i8,
  days: [Date; 7],
}

/// The six weeks around a month, from the week holding its first day.
fn month_weeks(first_of_month: Date, first_day: Weekday) -> Vec<MiniWeek> {
  let offset = i64::from(
    (first_of_month.weekday().to_monday_zero_offset() - first_day.to_monday_zero_offset()).rem_euclid(7),
  );
  let start = first_of_month
    .checked_sub(offset.days())
    .unwrap_or(first_of_month);
  (0..WEEKS)
    .map(|week| {
      let days: [Date; 7] = std::array::from_fn(|day| {
        start
          .checked_add(((week * 7 + day) as i64).days())
          .unwrap_or(start)
      });
      // The week's middle day names it, so a week starting on Sunday gets its ISO week.
      MiniWeek {
        number: days[3].iso_week_date().week(),
        days,
      }
    })
    .collect()
}

/// The same day `months` later, on the month's last day where it is shorter.
fn add_months(day: Date, months: i32) -> Date {
  day.checked_add(months.months()).unwrap_or(day)
}

/// After the arrow keys moved the focused day, the focus follows it (it is drawn by then).
fn focus_day(grid: NodeRef<html::Div>) {
  request_animation_frame(move || {
    let Some(grid) = grid.try_get_untracked().flatten() else {
      return;
    };
    if let Ok(Some(day)) = grid.query_selector(".cal-mini-day[tabindex=\"0\"]")
      && let Ok(day) = wasm_bindgen::JsCast::dyn_into::<web_sys::HtmlElement>(day)
    {
      let _ = day.focus();
    }
  });
}

#[cfg(test)]
mod tests {
  use jiff::civil::date;

  use super::*;

  #[test]
  fn weeks_start_on_the_first_day_of_the_week() {
    let weeks = month_weeks(date(2026, 12, 1), Weekday::Monday);
    assert_eq!(weeks.len(), WEEKS);
    assert_eq!(weeks[0].days[0], date(2026, 11, 30));
    assert_eq!(weeks[0].number, 49);
    assert_eq!(weeks[5].days[6], date(2027, 1, 10));
  }

  #[test]
  fn sunday_weeks_keep_the_iso_week_of_their_middle() {
    let weeks = month_weeks(date(2026, 12, 1), Weekday::Sunday);
    assert_eq!(weeks[0].days[0], date(2026, 11, 29));
    assert_eq!(weeks[0].number, 49);
  }

  #[test]
  fn months_clamp_to_shorter_months() {
    assert_eq!(add_months(date(2027, 1, 31), 1), date(2027, 2, 28));
    assert_eq!(add_months(date(2027, 1, 15), -1), date(2026, 12, 15));
  }
}
