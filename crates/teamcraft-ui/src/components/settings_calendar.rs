//! The calendar's personal settings (docs/calendar.md §10.4) in Preferences: work days, working
//! hours, the first day of the week, the length and reminder of new events and a second time
//! zone. They are the user's synced settings (account data, e2ee.md §6.4): every device shows the
//! same, the server learns none of them.

use leptos::prelude::*;
use teamcraft_client_api::calendar::rrule::{weekday_from_proto, weekday_to_proto};
use teamcraft_client_api::calendar::screen::{TIMED_REMINDERS, week_days};
use teamcraft_client_api::calendar::settings::{CalendarSettings, FirstDayOfWeek, WorkingHours};
use teamcraft_client_api::calendar::time::ZoneName;
use teamcraft_client_api::calendar::view::CalendarCommand;
use teamcraft_proto::Weekday as WeekdayProto;

use crate::components::calendar_editor::{length_text, reminder_text, weekday_short_key};
use crate::components::settings_rows::{SelectRow, SettingRow, SettingsCard};
use crate::form_errors::error_id;
use crate::i18n::use_i18n;
use crate::state::use_app_state;

/// The lengths new events can default to, in minutes.
const LENGTHS: [u32; 6] = [15, 30, 45, 60, 90, 120];
const ZONE_FIELD_ID: &str = "settings-calendar-second-zone-input";

#[component]
pub fn CalendarSettingsCard() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let settings = Memo::new(move |_| state.read(|backend| backend.personal_calendar_settings()));
  let save = move |change: Box<dyn FnOnce(&mut CalendarSettings)>| {
    let mut next = settings.get_untracked();
    change(&mut next);
    state.write(|backend| backend.calendar_command(CalendarCommand::SetSettings { settings: next }));
  };
  let first_day = move || {
    let locale = i18n.locale().tag();
    settings.with(|settings| settings.first_day_of_week(locale))
  };
  let zone_text = RwSignal::new(
    settings.with_untracked(|settings| settings.maybe_second_time_zone.clone().unwrap_or_default()),
  );
  let is_zone_refused = RwSignal::new(false);
  let save_zone = move || {
    let text = zone_text.get_untracked().trim().to_owned();
    if !text.is_empty() && ZoneName::iana(&text).is_none() {
      is_zone_refused.set(true);
      return;
    }
    is_zone_refused.set(false);
    save(Box::new(move |settings| {
      settings.maybe_second_time_zone = (!text.is_empty()).then_some(text)
    }));
  };
  let minutes_text = |minute: u16| format!("{:02}:{:02}", minute / 60, minute % 60);
  let parse_minutes = |text: &str| -> Option<u16> {
    let (hours, minutes) = text.split_once(':')?;
    let (hours, minutes): (u16, u16) = (hours.parse().ok()?, minutes.get(..2)?.parse().ok()?);
    (hours < 24 && minutes < 60).then_some(hours * 60 + minutes)
  };

  view! {
    <SettingsCard heading="settings-calendar" hint="settings-calendar-hint">
      <SettingRow label="settings-calendar-work-days" hint="settings-calendar-work-days-hint" is_stacked=true>
        <div class="set-chips" role="group" aria-label=move || i18n.t("settings-calendar-work-days")>
          {move || {
            week_days(first_day())
              .into_iter()
              .map(|weekday| {
                let day_key = weekday_short_key(&weekday_to_proto(weekday));
                let is_on = move || settings.with(|settings| settings.work_days().contains(&weekday));
                view! {
                  <button
                    type="button"
                    class="set-chip"
                    aria-pressed=move || is_on().to_string()
                    on:click=move |_| {
                      save(Box::new(move |settings| {
                        let mut days = settings.work_days();
                        match days.iter().position(|day| *day == weekday) {
                          Some(at) => drop(days.remove(at)),
                          None => days.push(weekday),
                        }
                        settings.set_work_days(&days);
                      }))
                    }
                  >
                    {move || i18n.t(day_key)}
                  </button>
                }
              })
              .collect_view()
          }}
        </div>
      </SettingRow>
      <SettingRow label="settings-calendar-hours" hint="settings-calendar-hours-hint">
        <div class="field-row">
          <input
            class="input"
            type="time"
            step="900"
            aria-label=move || i18n.t("settings-calendar-hours-start")
            prop:value=move || settings.with(|settings| minutes_text(settings.working_hours.start_minute))
            on:change=move |ev| {
              if let Some(start) = parse_minutes(&event_target_value(&ev)) {
                save(Box::new(move |settings| {
                  let end = settings.working_hours.end_minute.max(start + 15).min(24 * 60);
                  settings.working_hours = WorkingHours { start_minute: start, end_minute: end };
                }));
              }
            }
          />
          <span aria-hidden="true">"–"</span>
          <input
            class="input"
            type="time"
            step="900"
            aria-label=move || i18n.t("settings-calendar-hours-end")
            prop:value=move || settings.with(|settings| minutes_text(settings.working_hours.end_minute.min(24 * 60 - 1)))
            on:change=move |ev| {
              if let Some(end) = parse_minutes(&event_target_value(&ev)) {
                save(Box::new(move |settings| {
                  let start = settings.working_hours.start_minute.min(end.saturating_sub(15));
                  settings.working_hours = WorkingHours { start_minute: start, end_minute: end };
                }));
              }
            }
          />
        </div>
      </SettingRow>
      <SelectRow
        label="settings-calendar-first-day"
        options=vec![
          ("locale".to_owned(), "settings-calendar-first-day-locale".to_owned()),
          ("monday".to_owned(), "settings-calendar-monday".to_owned()),
          ("sunday".to_owned(), "settings-calendar-sunday".to_owned()),
          ("saturday".to_owned(), "settings-calendar-saturday".to_owned()),
        ]
        value=Signal::derive(move || settings.with(|settings| first_day_slug(&settings.first_day_of_week)))
        on_change=Callback::new(move |slug: String| {
          save(Box::new(move |settings| settings.first_day_of_week = first_day_from_slug(&slug)));
        })
      />
      <SettingRow label="settings-calendar-length">
        <select
          class="input set-select"
          aria-label=move || i18n.t("settings-calendar-length")
          on:change=move |ev| {
            if let Ok(minutes) = event_target_value(&ev).parse::<u32>() {
              save(Box::new(move |settings| settings.default_length_minutes = minutes));
            }
          }
        >
          {move || {
            let current = settings.with(|settings| settings.default_length_minutes);
            let mut lengths = LENGTHS.to_vec();
            if !lengths.contains(&current) {
              lengths.push(current);
              lengths.sort_unstable();
            }
            lengths
              .into_iter()
              .map(|minutes| view! {
                <option value=minutes.to_string() selected=minutes == current>{length_text(i18n, i64::from(minutes))}</option>
              })
              .collect_view()
          }}
        </select>
      </SettingRow>
      <SettingRow label="settings-calendar-reminder">
        <select
          class="input set-select"
          aria-label=move || i18n.t("settings-calendar-reminder")
          on:change=move |ev| {
            let maybe_minutes = event_target_value(&ev).parse::<u32>().ok();
            save(Box::new(move |settings| settings.maybe_default_reminder_minutes = maybe_minutes));
          }
        >
          <option value="none" selected=move || settings.with(|settings| settings.maybe_default_reminder_minutes.is_none())>
            {move || i18n.t("settings-calendar-reminder-none")}
          </option>
          {TIMED_REMINDERS
            .into_iter()
            .map(|minutes| view! {
              <option value=minutes.to_string() selected=move || settings.with(|settings| settings.maybe_default_reminder_minutes == Some(minutes))>
                {move || reminder_text(i18n, minutes, false)}
              </option>
            })
            .collect_view()}
        </select>
      </SettingRow>
      <SettingRow label="settings-calendar-second-zone" hint="settings-calendar-second-zone-hint">
        <form class="field-row" on:submit=move |ev| {
          ev.prevent_default();
          save_zone();
        }>
          <input
            id=ZONE_FIELD_ID
            class="input"
            autocomplete="off"
            placeholder="Europe/Berlin"
            aria-label=move || i18n.t("settings-calendar-second-zone")
            aria-invalid=move || is_zone_refused.get().then_some("true")
            aria-describedby=move || is_zone_refused.get().then(|| error_id(ZONE_FIELD_ID))
            prop:value=move || zone_text.get()
            on:input=move |ev| {
              zone_text.set(event_target_value(&ev));
              is_zone_refused.set(false);
            }
            on:change=move |_| save_zone()
          />
        </form>
        <p class="field-error" id=error_id(ZONE_FIELD_ID)>{move || is_zone_refused.get().then(|| i18n.t("settings-calendar-zone-unknown"))}</p>
      </SettingRow>
    </SettingsCard>
  }
}

fn first_day_slug(first_day: &FirstDayOfWeek) -> String {
  match first_day {
    FirstDayOfWeek::Day { day } => match weekday_from_proto(day) {
      Some(jiff::civil::Weekday::Sunday) => "sunday",
      Some(jiff::civil::Weekday::Saturday) => "saturday",
      Some(_) => "monday",
      None => "locale",
    },
    FirstDayOfWeek::FromLocale | FirstDayOfWeek::Unknown => "locale",
  }
  .to_owned()
}

fn first_day_from_slug(slug: &str) -> FirstDayOfWeek {
  let day = match slug {
    "monday" => WeekdayProto::Monday,
    "sunday" => WeekdayProto::Sunday,
    "saturday" => WeekdayProto::Saturday,
    _ => return FirstDayOfWeek::FromLocale,
  };
  FirstDayOfWeek::Day { day }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn first_day_choices_round_trip() {
    for slug in ["locale", "monday", "sunday", "saturday"] {
      assert_eq!(first_day_slug(&first_day_from_slug(slug)), slug);
    }
  }
}
