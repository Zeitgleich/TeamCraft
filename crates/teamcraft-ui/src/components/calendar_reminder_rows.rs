//! The reminder rows of the event editor and of the calendar settings (docs/calendar.md §8, §10.4):
//! "[App notification ▾] [10] [minutes ▾] before [×]" for timed entries, "[E-mail ▾] [On the day ▾]
//! at [09:00] [×]" for all-day entries and tasks due on a day, and "+ Add reminder". The rows are
//! `ReminderDraft`s of the core; their checks are the core's (`check_reminders`), shown at their
//! row (forms.md).
//!
//! Leptos: the list renders one row per index (`For` keyed by index, its length a `Memo`), and each
//! control reads its row's value by index, so typing in a number field never rebuilds the row and
//! the focus stays. Writers read the rows untracked and hand the whole list to `on_change`.

use leptos::prelude::*;
use teamcraft_client_api::calendar::reminder_draft::{
  MAX_REMINDER_DAYS, ReminderDraft, ReminderProblem, ReminderRules, ReminderUnit, ReminderWhen,
};
use teamcraft_client_api::calendar::view::DraftProblem;
use teamcraft_proto::{EmailReminderAvailability, ReminderChannel};

use crate::components::icons::{Icon, IconName};
use crate::form_errors::{FieldError, FieldErrors, FormErrors};
use crate::i18n::{I18n, use_i18n};

/// A new timed row: 10 minutes before.
const NEW_TIMED: (u32, ReminderUnit) = (10, ReminderUnit::Minutes);
/// A new day row: the day before at 17:00.
const NEW_DAY: (u32, u32) = (1, 17 * 60);
/// A day row made from "at the start": on the day at 09:00.
const MORNING_MINUTE: u32 = 9 * 60;
const UNITS: [ReminderUnit; 4] = [
  ReminderUnit::Minutes,
  ReminderUnit::Hours,
  ReminderUnit::Days,
  ReminderUnit::Weeks,
];

/// The rows, their "+ Add reminder" and their errors. `id_prefix` names the rows' fields
/// (`{id_prefix}-{index}`, `{id_prefix}-add`) for the errors.
#[component]
pub fn ReminderRows(
  #[prop(into)] rows: Signal<Vec<ReminderDraft>>,
  on_change: Callback<Vec<ReminderDraft>>,
  #[prop(into)] is_day_based: Signal<bool>,
  #[prop(into)] rules: Signal<ReminderRules>,
  errors: FormErrors,
  id_prefix: &'static str,
  /// The quiet line under the rows when one of them is an e-mail reminder (an encrypted calendar).
  #[prop(into, optional)]
  e_mail_note: Option<Signal<bool>>,
) -> impl IntoView {
  let i18n = use_i18n();
  let count = Memo::new(move |_| rows.with(Vec::len));
  let is_full = Memo::new(move |_| {
    rules.with(|rules| u32::try_from(count.get()).map_or(true, |count| count >= rules.max_per_entry))
  });
  let has_e_mail =
    Memo::new(move |_| rows.with(|rows| rows.iter().any(|row| row.channel == ReminderChannel::Email)));
  let add_id = format!("{id_prefix}-add");
  let add = move |_| {
    let mut next = rows.get_untracked();
    next.push(new_row(&next, is_day_based.get_untracked()));
    on_change.run(next);
  };
  view! {
    <ul class="cal-reminder-rows">
      <For each=move || 0..count.get() key=|index| *index let:index>
        <ReminderRow rows=rows on_change=on_change index=index is_day_based=is_day_based rules=rules errors=errors id_prefix=id_prefix />
      </For>
    </ul>
    <button
      type="button"
      class="btn btn-small cal-reminder-add"
      id=add_id.clone()
      disabled=move || is_full.get()
      aria-invalid=errors.invalid(add_id.clone())
      aria-describedby=errors.described(add_id.clone())
      on:click=add
    >
      <Icon name=IconName::Plus />
      <span>{move || i18n.t("calendar-reminder-add")}</span>
    </button>
    <Show when=move || is_full.get() fallback=|| ()>
      <p class="muted-text small">
        {move || i18n.t_count("calendar-reminder-max", usize::try_from(rules.with(|rules| rules.max_per_entry)).unwrap_or(0))}
      </p>
    </Show>
    <FieldError errors=errors field=add_id />
    {move || {
      let is_shown = has_e_mail.get() && e_mail_note.is_some_and(|note| note.get());
      is_shown.then(|| view! { <p class="muted-text small">{move || i18n.t("calendar-reminder-email-note")}</p> })
    }}
  }
}

#[component]
fn ReminderRow(
  rows: Signal<Vec<ReminderDraft>>,
  on_change: Callback<Vec<ReminderDraft>>,
  index: usize,
  is_day_based: Signal<bool>,
  rules: Signal<ReminderRules>,
  errors: FormErrors,
  id_prefix: &'static str,
) -> impl IntoView {
  let i18n = use_i18n();
  let field_id = format!("{id_prefix}-{index}");
  let number = index + 1;
  let row = Memo::new(move |_| rows.with(|rows| rows.get(index).cloned()));
  let when = Memo::new(move |_| row.with(|row| row.as_ref().map(|row| row.when.clone())));
  let channel = Memo::new(move |_| row.with(|row| row.as_ref().map(|row| row.channel.clone())));
  let is_known = Memo::new(move |_| {
    when.with(|when| !matches!(when, None | Some(ReminderWhen::Unknown)))
      && channel.with(|channel| matches!(channel, Some(ReminderChannel::App | ReminderChannel::Email)))
  });
  let shows_day = Memo::new(move |_| match when.get() {
    Some(ReminderWhen::DayAt { .. }) => true,
    Some(ReminderWhen::Before { .. }) => false,
    _ => is_day_based.get(),
  });
  let write = move |change: &dyn Fn(&mut ReminderDraft)| {
    let mut next = rows.get_untracked();
    if let Some(row) = next.get_mut(index) {
      change(row);
      on_change.run(next);
    }
  };
  let remove = move |_| {
    let mut next = rows.get_untracked();
    if index < next.len() {
      next.remove(index);
      on_change.run(next);
    }
  };
  let label = move |key: &str| i18n.t_with(key, &[("number", &number.to_string())]);
  view! {
    <li
      class="cal-reminder-row"
      id=field_id.clone()
      role="group"
      tabindex="-1"
      aria-label=move || label("calendar-reminder-row")
      aria-invalid=errors.invalid(field_id.clone())
      aria-describedby=errors.described(field_id.clone())
    >
      <div class="cal-reminder-controls">
        <Show
          when=move || is_known.get()
          fallback=move || view! { <span class="muted-text">{move || i18n.t("calendar-reminder-unknown")}</span> }
        >
          <select
            class="input"
            aria-label=move || label("calendar-reminder-kind-label")
            on:change=move |ev| {
              let channel = ReminderChannel::from(event_target_value(&ev));
              write(&|row| row.channel = channel.clone());
            }
          >
            <option value="app" selected=move || channel.get() == Some(ReminderChannel::App)>
              {move || i18n.t("calendar-reminder-kind-app")}
            </option>
            {move || {
              let is_offered = rules.with(|rules| rules.allows_email)
                || channel.get() == Some(ReminderChannel::Email);
              is_offered.then(|| view! {
                <option value="email" selected=move || channel.get() == Some(ReminderChannel::Email)>
                  {move || i18n.t("calendar-reminder-kind-email")}
                </option>
              })
            }}
          </select>
          <Show
            when=move || shows_day.get()
            fallback=move || view! {
              <input
                class="input cal-reminder-amount"
                type="number"
                inputmode="numeric"
                min="0"
                max=move || before_parts(when.get()).1.max_amount().to_string()
                aria-label=move || label("calendar-reminder-amount-label")
                prop:value=move || before_parts(when.get()).0.to_string()
                on:input=move |ev| {
                  // An empty or unreadable field keeps the last number; the check names the range.
                  if let Ok(amount) = event_target_value(&ev).trim().parse::<u32>() {
                    write(&|row| {
                      let (_, unit) = before_parts(Some(row.when.clone()));
                      row.when = ReminderWhen::Before { amount, unit };
                    });
                  }
                }
              />
              <select
                class="input"
                aria-label=move || label("calendar-reminder-unit-label")
                on:change=move |ev| {
                  let unit = unit_of(&event_target_value(&ev));
                  write(&|row| {
                    let (amount, _) = before_parts(Some(row.when.clone()));
                    row.when = ReminderWhen::Before { amount: amount.min(unit.max_amount()), unit };
                  });
                }
              >
                {UNITS
                  .into_iter()
                  .map(|unit| view! {
                    <option value=unit_slug(unit) selected=move || before_parts(when.get()).1 == unit>
                      {move || i18n.t_count(unit_key(unit), usize::try_from(before_parts(when.get()).0).unwrap_or(0))}
                    </option>
                  })
                  .collect_view()}
              </select>
              <span>{move || i18n.t("calendar-reminder-before")}</span>
            }
          >
            <select
              class="input"
              aria-label=move || label("calendar-reminder-day-label")
              on:change=move |ev| {
                let is_on_the_day = event_target_value(&ev) == "on_the_day";
                write(&|row| {
                  let (days, minute) = day_parts(Some(row.when.clone()));
                  let days_before = if is_on_the_day { 0 } else { days.max(1) };
                  row.when = ReminderWhen::DayAt { days_before, minute_of_day: minute };
                });
              }
            >
              <option value="on_the_day" selected=move || day_parts(when.get()).0 == 0>
                {move || i18n.t("calendar-reminder-on-the-day")}
              </option>
              <option value="days_before" selected=move || day_parts(when.get()).0 > 0>
                {move || i18n.t("calendar-reminder-days-before-choice")}
              </option>
            </select>
            <Show when=move || { day_parts(when.get()).0 > 0 } fallback=|| ()>
              <input
                class="input cal-reminder-amount"
                type="number"
                inputmode="numeric"
                min="1"
                max=MAX_REMINDER_DAYS.to_string()
                aria-label=move || label("calendar-reminder-days-label")
                prop:value=move || day_parts(when.get()).0.to_string()
                on:input=move |ev| {
                  if let Ok(days_before) = event_target_value(&ev).trim().parse::<u32>() {
                    write(&|row| {
                      let (_, minute_of_day) = day_parts(Some(row.when.clone()));
                      row.when = ReminderWhen::DayAt { days_before, minute_of_day };
                    });
                  }
                }
              />
              <span>{move || i18n.t_count("calendar-reminder-days-unit", usize::try_from(day_parts(when.get()).0).unwrap_or(0))}</span>
            </Show>
            <span>{move || i18n.t("calendar-reminder-at")}</span>
            <input
              class="input cal-reminder-time"
              type="time"
              aria-label=move || label("calendar-reminder-time-label")
              prop:value=move || minute_text(day_parts(when.get()).1)
              on:change=move |ev| {
                if let Some(minute_of_day) = parse_minute(&event_target_value(&ev)) {
                  write(&|row| {
                    let (days_before, _) = day_parts(Some(row.when.clone()));
                    row.when = ReminderWhen::DayAt { days_before, minute_of_day };
                  });
                }
              }
            />
          </Show>
        </Show>
        <button
          type="button"
          class="icon-btn"
          aria-label=move || label("calendar-reminder-remove")
          title=move || label("calendar-reminder-remove")
          on:click=remove
        >
          <Icon name=IconName::Close />
        </button>
      </div>
      <FieldError errors=errors field=field_id.clone() />
    </li>
  }
}

/// The reminder rows' problems of a draft check as errors at their rows (`{id_prefix}-{index}`)
/// and at "+ Add reminder".
pub fn reminder_errors(
  i18n: I18n,
  problems: &[DraftProblem],
  rules: &ReminderRules,
  id_prefix: &str,
) -> FieldErrors {
  let mut errors = FieldErrors::new();
  for problem in problems {
    match problem {
      DraftProblem::InvalidReminder { index, issue } => {
        errors.push(format!("{id_prefix}-{index}"), problem_text(i18n, *issue, rules));
      },
      DraftProblem::TooManyReminders { max } => errors.push(
        format!("{id_prefix}-add"),
        i18n.t_count("calendar-reminder-too-many", usize::try_from(*max).unwrap_or(0)),
      ),
      _ => {},
    }
  }
  errors
}

/// The rows after the entry became all-day (or a task due on a day) or timed again: each row in
/// the other form, as close as it goes ("1 hour before" → "the day before at 17:00"; "2 days
/// before at 17:00" → "2 days before"), without doubles. Unknown rows stay.
pub fn converted_rows(rows: &[ReminderDraft], is_day_based: bool) -> Vec<ReminderDraft> {
  let mut converted: Vec<ReminderDraft> = Vec::new();
  for row in rows {
    let when = match (&row.when, is_day_based) {
      (ReminderWhen::Before { amount, unit }, true) => {
        let days_before = match unit {
          _ if *amount == 0 => 0,
          ReminderUnit::Minutes | ReminderUnit::Hours => 1,
          ReminderUnit::Days => *amount,
          ReminderUnit::Weeks => amount.saturating_mul(7),
        }
        .min(MAX_REMINDER_DAYS);
        let minute_of_day = if *amount == 0 { MORNING_MINUTE } else { NEW_DAY.1 };
        ReminderWhen::DayAt {
          days_before,
          minute_of_day,
        }
      },
      (ReminderWhen::DayAt { days_before, .. }, false) => match days_before {
        0 => ReminderWhen::Before {
          amount: 0,
          unit: ReminderUnit::Minutes,
        },
        days => ReminderWhen::Before {
          amount: *days,
          unit: ReminderUnit::Days,
        },
      },
      (when, _) => when.clone(),
    };
    let next = ReminderDraft {
      channel: row.channel.clone(),
      when,
    };
    if !converted.contains(&next) {
      converted.push(next);
    }
  }
  converted
}

/// A new row: the usual one, or the next common one when that is there already.
fn new_row(rows: &[ReminderDraft], is_day_based: bool) -> ReminderDraft {
  let candidates: Vec<ReminderWhen> = if is_day_based {
    [
      (NEW_DAY.0, NEW_DAY.1),
      (0, MORNING_MINUTE),
      (2, NEW_DAY.1),
      (7, NEW_DAY.1),
    ]
    .into_iter()
    .map(|(days_before, minute_of_day)| ReminderWhen::DayAt {
      days_before,
      minute_of_day,
    })
    .collect()
  } else {
    [
      NEW_TIMED,
      (0, ReminderUnit::Minutes),
      (30, ReminderUnit::Minutes),
      (1, ReminderUnit::Hours),
      (1, ReminderUnit::Days),
    ]
    .into_iter()
    .map(|(amount, unit)| ReminderWhen::Before { amount, unit })
    .collect()
  };
  let when = candidates
    .iter()
    .find(|when| {
      !rows
        .iter()
        .any(|row| row.channel == ReminderChannel::App && row.when == **when)
    })
    .unwrap_or(&candidates[0])
    .clone();
  ReminderDraft {
    channel: ReminderChannel::App,
    when,
  }
}

fn problem_text(i18n: I18n, issue: ReminderProblem, rules: &ReminderRules) -> String {
  match issue {
    ReminderProblem::AmountOutOfRange { min, max } => i18n.t_with(
      "calendar-reminder-error-range",
      &[("min", &min.to_string()), ("max", &max.to_string())],
    ),
    ReminderProblem::InvalidTime => i18n.t("calendar-reminder-error-time"),
    ReminderProblem::Duplicate => i18n.t("calendar-reminder-error-duplicate"),
    ReminderProblem::EmailNotAllowed => i18n.t(match &rules.maybe_email_unavailable {
      Some(EmailReminderAvailability::PolicyOff) => "calendar-reminder-email-policy-off",
      Some(EmailReminderAvailability::NoMailServer) => "calendar-reminder-email-no-mail-server",
      Some(EmailReminderAvailability::NoAddress) => "calendar-reminder-email-no-address",
      _ => "calendar-reminder-email-unavailable",
    }),
    ReminderProblem::Unknown => i18n.t("calendar-reminder-error-unknown"),
  }
}

/// A timed row's number and unit; the new row's for anything else.
fn before_parts(maybe_when: Option<ReminderWhen>) -> (u32, ReminderUnit) {
  match maybe_when {
    Some(ReminderWhen::Before { amount, unit }) => (amount, unit),
    _ => NEW_TIMED,
  }
}

/// A day row's days before and minute of the day; the new row's for anything else.
fn day_parts(maybe_when: Option<ReminderWhen>) -> (u32, u32) {
  match maybe_when {
    Some(ReminderWhen::DayAt {
      days_before,
      minute_of_day,
    }) => (days_before, minute_of_day),
    _ => NEW_DAY,
  }
}

fn unit_slug(unit: ReminderUnit) -> &'static str {
  match unit {
    ReminderUnit::Minutes => "minutes",
    ReminderUnit::Hours => "hours",
    ReminderUnit::Days => "days",
    ReminderUnit::Weeks => "weeks",
  }
}

fn unit_of(slug: &str) -> ReminderUnit {
  UNITS
    .into_iter()
    .find(|unit| unit_slug(*unit) == slug)
    .unwrap_or(ReminderUnit::Minutes)
}

fn unit_key(unit: ReminderUnit) -> &'static str {
  match unit {
    ReminderUnit::Minutes => "calendar-reminder-unit-minutes",
    ReminderUnit::Hours => "calendar-reminder-unit-hours",
    ReminderUnit::Days => "calendar-reminder-unit-days",
    ReminderUnit::Weeks => "calendar-reminder-unit-weeks",
  }
}

fn minute_text(minute_of_day: u32) -> String {
  format!("{:02}:{:02}", minute_of_day / 60, minute_of_day % 60)
}

fn parse_minute(text: &str) -> Option<u32> {
  let (hours, minutes) = text.split_once(':')?;
  let (hours, minutes): (u32, u32) = (hours.parse().ok()?, minutes.get(..2)?.parse().ok()?);
  (hours < 24 && minutes < 60).then_some(hours * 60 + minutes)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn rows_turn_into_day_rows_and_back() {
    let rows = vec![
      ReminderDraft::app_before_minutes(0),
      ReminderDraft::app_before_minutes(60),
      ReminderDraft::app_before_minutes(30),
      ReminderDraft {
        channel: ReminderChannel::Email,
        when: ReminderWhen::Before {
          amount: 2,
          unit: ReminderUnit::Weeks,
        },
      },
    ];
    let day = converted_rows(&rows, true);
    assert_eq!(
      day.iter().map(|row| row.when.clone()).collect::<Vec<_>>(),
      vec![
        ReminderWhen::DayAt {
          days_before: 0,
          minute_of_day: 9 * 60
        },
        ReminderWhen::DayAt {
          days_before: 1,
          minute_of_day: 17 * 60
        },
        ReminderWhen::DayAt {
          days_before: 14,
          minute_of_day: 17 * 60
        },
      ],
      "an hour and half an hour before both become the day before, once"
    );
    assert_eq!(day[2].channel, ReminderChannel::Email);
    let timed = converted_rows(&day, false);
    assert_eq!(
      timed[2].when,
      ReminderWhen::Before {
        amount: 14,
        unit: ReminderUnit::Days
      }
    );
  }

  #[test]
  fn a_new_row_skips_one_that_is_there() {
    let first = new_row(&[], false);
    assert_eq!(first, ReminderDraft::app_before_minutes(10));
    assert_ne!(new_row(&[first], false), ReminderDraft::app_before_minutes(10));
    assert_eq!(
      new_row(&[], true).when,
      ReminderWhen::DayAt {
        days_before: 1,
        minute_of_day: 17 * 60
      }
    );
  }

  #[test]
  fn times_of_day_parse() {
    assert_eq!(parse_minute("17:05"), Some(17 * 60 + 5));
    assert_eq!(parse_minute("24:00"), None);
    assert_eq!(minute_text(9 * 60), "09:00");
  }
}
