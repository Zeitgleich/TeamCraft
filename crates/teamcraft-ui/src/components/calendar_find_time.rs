//! "Find a time" in the editor (docs/calendar.md §6.3): the invitees' and the user's busy times of
//! the chosen day in a compact grid below the time row, the working hours shaded, the chosen time
//! marked. A click on the grid or one of the free times sets the start; the length stays. The busy
//! times come from the backend's `free_busy`, which never waits: "Looking up" until the answer is
//! in (the calendar mark moves then), no polling.

use leptos::prelude::*;
use teamcraft_client_api::calendar::busy::FreeBusyState;
use teamcraft_client_api::calendar::find_time::{FindTimeGrid, MinuteSpan, day_lookup, grid, snapped_start};
use teamcraft_client_api::calendar::screen::{TimeFields, parse_day, zone_or_utc};
use teamcraft_proto::{BusyKind, UserId};

use crate::components::calendar_view::CalendarCtx;
use crate::components::icons::{Icon, IconName};
use crate::i18n::use_i18n;
use crate::model::User;
use crate::state::use_app_state;

/// The server answers for at most this many people at once.
const MAX_PEOPLE: usize = 50;
/// The free times offered as buttons.
const MAX_FREE_CHOICES: usize = 8;
/// The length looked for when the time row has none (an end before the start).
const FALLBACK_LENGTH_MINUTES: u32 = 30;

#[component]
pub fn FindTime(
  time: Signal<TimeFields>,
  maybe_zone: Signal<Option<String>>,
  invitees: RwSignal<Vec<User>>,
  /// A new start (`HH:MM`) on the same day.
  on_pick: Callback<String>,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let is_open = RwSignal::new(false);
  let me = state.me().id;
  let people = Memo::new(move |_| {
    let mut ids = vec![me];
    invitees.with(|invitees| {
      ids.extend(invitees.iter().map(|user| user.id).filter(|id| *id != me));
    });
    ids.truncate(MAX_PEOPLE);
    ids
  });
  let zone = move || {
    let name = maybe_zone.get().or_else(|| ctx.zone_name.get_value());
    zone_or_utc(name.as_deref())
  };
  let laid_out = Memo::new(move |_| {
    if !is_open.get() {
      return None;
    }
    let day = time.with(|time| parse_day(&time.start_date))?;
    let zone = zone();
    let lookup = day_lookup(day, &zone, people.get());
    let view = state.read(|backend| backend.free_busy(&lookup));
    let length = time
      .with(TimeFields::length_minutes)
      .and_then(|minutes| u32::try_from(minutes).ok())
      .filter(|minutes| *minutes > 0)
      .unwrap_or(FALLBACK_LENGTH_MINUTES);
    let settings = ctx.settings.get();
    Some((view.state, grid(day, &zone, &view.users, &settings, length)))
  });
  let chosen = Memo::new(move |_| {
    time.with(|time| {
      let start = minutes_of(&time.start_time)?;
      let length = time
        .length_minutes()
        .and_then(|minutes| u32::try_from(minutes).ok())?;
      (time.end_date == time.start_date).then_some(MinuteSpan {
        start,
        end: start + length,
      })
    })
  });
  view! {
    <div class="cal-find-time">
      <button
        type="button"
        class="link-btn"
        aria-expanded=move || is_open.get().to_string()
        aria-controls="cal-find-time-grid"
        on:click=move |_| is_open.update(|open| *open = !*open)
      >
        <Icon name=IconName::Grid />
        <span>{move || i18n.t("calendar-find-time")}</span>
      </button>
      <Show when=move || is_open.get() fallback=|| ()>
        <div id="cal-find-time-grid" class="cal-ft" role="group" aria-label=move || i18n.t("calendar-find-time")>
          {move || laid_out.get().map(|(status, grid)| view! {
            <FindTimeStatus status=status />
            <FindTimeGridView grid=grid chosen=chosen on_pick=on_pick />
          })}
        </div>
      </Show>
    </div>
  }
}

#[component]
fn FindTimeStatus(status: FreeBusyState) -> impl IntoView {
  let i18n = use_i18n();
  match status {
    FreeBusyState::Ready => ().into_any(),
    FreeBusyState::Loading => view! {
      <p class="muted-text small" role="status">{move || i18n.t("calendar-find-time-loading")}</p>
    }
    .into_any(),
    FreeBusyState::Failed | FreeBusyState::Unknown => view! {
      <p class="small is-error" role="status">{move || i18n.t("calendar-find-time-failed")}</p>
    }
    .into_any(),
  }
}

#[component]
fn FindTimeGridView(
  grid: FindTimeGrid,
  chosen: Memo<Option<MinuteSpan>>,
  on_pick: Callback<String>,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let me = state.me().id;
  let (from, to) = (grid.from_minute, grid.to_minute);
  let span = (to - from).max(1);
  let percent = move |minute: u32| {
    format!(
      "{:.3}%",
      f64::from(minute.saturating_sub(from).min(span)) * 100.0 / f64::from(span)
    )
  };
  let width = move |part: MinuteSpan| {
    let end = part.end.min(to);
    let start = part.start.max(from);
    format!(
      "{:.3}%",
      f64::from(end.saturating_sub(start)) * 100.0 / f64::from(span)
    )
  };
  let hours: Vec<u32> = (from..to).step_by(120).collect();
  let working = grid.maybe_working;
  let pick_at = move |ev: leptos::ev::MouseEvent| {
    let Some(target) = ev
      .current_target()
      .and_then(|target| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(target).ok())
    else {
      return;
    };
    let rect = target.get_bounding_client_rect();
    if rect.width() <= 0.0 {
      return;
    }
    let share = ((f64::from(ev.client_x()) - rect.left()) / rect.width()).clamp(0.0, 1.0);
    // Whole minutes of a day: the product is at most 1440.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let minute = from + (share * f64::from(span)).round() as u32;
    on_pick.run(clock_text(snapped_start(minute)));
  };
  let free: Vec<u32> = grid.free_starts.iter().copied().take(MAX_FREE_CHOICES).collect();
  let has_free = !free.is_empty();
  view! {
    <div class="cal-ft-hours" aria-hidden="true">
      <span class="cal-ft-name"></span>
      <div class="cal-ft-track">
        {hours.into_iter().map(|hour| view! { <span class="cal-ft-hour" style:left=percent(hour)>{clock_text(hour)}</span> }).collect_view()}
      </div>
    </div>
    {grid
      .rows
      .into_iter()
      .map(|row| {
        let name = person_name(state, i18n, row.user_id, me);
        let busy_count = row.blocks.len();
        view! {
          <div class="cal-ft-row">
            <span class="cal-ft-name small" translate="no" title=name.clone()>{name.clone()}</span>
            <div
              class="cal-ft-track"
              role="img"
              aria-label=move || i18n.t_count_with("calendar-find-time-row", busy_count, &[("name", name.as_str())])
              on:click=pick_at
            >
              {working.map(|hours| view! { <span class="cal-ft-working" style:left=percent(hours.start) style:width=width(hours)></span> })}
              {row
                .blocks
                .iter()
                .map(|block| {
                  let kind = match block.kind {
                    BusyKind::Tentative => "is-tentative",
                    BusyKind::OutOfOffice => "is-away",
                    _ => "is-busy",
                  };
                  view! { <span class=format!("cal-ft-busy {kind}") style:left=percent(block.span.start) style:width=width(block.span)></span> }
                })
                .collect_view()}
              {move || chosen.get().map(|chosen| view! { <span class="cal-ft-chosen" style:left=percent(chosen.start) style:width=width(chosen)></span> })}
              {row.is_truncated.then(|| view! { <span class="visually-hidden">{move || i18n.t("calendar-find-time-truncated")}</span> })}
            </div>
          </div>
        }
      })
      .collect_view()}
    <div class="cal-ft-free">
      <span class="small muted-text">{move || i18n.t(if has_free { "calendar-find-time-free" } else { "calendar-find-time-none-free" })}</span>
      {free
        .into_iter()
        .map(|start| {
          let text = clock_text(start);
          let label = text.clone();
          view! { <button type="button" class="set-chip" on:click=move |_| on_pick.run(text.clone())>{label}</button> }
        })
        .collect_view()}
    </div>
    <p class="cal-ft-legend small muted-text" aria-hidden="true">
      <span class="cal-ft-key is-busy"></span>{move || i18n.t("calendar-find-time-busy")}
      <span class="cal-ft-key is-tentative"></span>{move || i18n.t("calendar-find-time-tentative")}
      <span class="cal-ft-key is-away"></span>{move || i18n.t("calendar-find-time-away")}
      <span class="cal-ft-key is-working"></span>{move || i18n.t("calendar-find-time-working")}
    </p>
  }
}

fn person_name(state: crate::state::AppState, i18n: crate::i18n::I18n, user: UserId, me: UserId) -> String {
  if user == me {
    return i18n.t("calendar-find-time-you");
  }
  state
    .read(|backend| backend.user(user))
    .map(|person| person.display_name)
    .unwrap_or_else(|| i18n.t("calendar-someone"))
}

/// `HH:MM` of minutes after midnight.
fn clock_text(minute: u32) -> String {
  format!("{:02}:{:02}", minute / 60 % 24, minute % 60)
}

/// Minutes after midnight of `HH:MM`.
fn minutes_of(text: &str) -> Option<u32> {
  let (hours, minutes) = text.split_once(':')?;
  let (hours, minutes): (u32, u32) = (hours.parse().ok()?, minutes.get(..2)?.parse().ok()?);
  (hours < 24 && minutes < 60).then_some(hours * 60 + minutes)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn clock_times_round_trip() {
    assert_eq!(clock_text(9 * 60 + 5), "09:05");
    assert_eq!(minutes_of("09:05"), Some(545));
    assert_eq!(minutes_of("24:00"), None);
    assert_eq!(minutes_of("9"), None);
  }
}
