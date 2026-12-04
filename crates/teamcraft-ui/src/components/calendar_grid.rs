//! The day, work week and week views (docs/calendar.md §10.1): a column per day with the all-day
//! row above, the hours scrolled to the working hours (or now, on today), a line at now and today's
//! column marked. Events sit where the core's layout puts them (`DayColumn::timed`); dragging over
//! empty time opens the short form, dragging an event moves it, its lower edge resizes it.
//!
//! An ARIA grid: the columns are its cells, the arrow keys move between days and between the
//! events of a day, Enter on a day opens the short form at its working hours.

use jiff::civil::Date;
use leptos::html;
use leptos::prelude::*;
use teamcraft_client_api::calendar::screen::{
  CalendarViewKind, DAY_MINUTES, ShownDays, all_day_draft, can_join, day_start_ms, drag_span, moved_timing,
  shifted, slot_draft, snap_minute,
};
use teamcraft_client_api::calendar::view::{
  CalendarCommand, CalendarRange, EditScope, EntryKindView, EntryRef, OccurrenceView, TimedPlacement,
};
use wasm_bindgen::JsCast;

use crate::clock::{CalendarLabel, format_calendar, format_time, time_in_zone};
use crate::components::calendar_colleagues::{ColleagueDayColumn, ColleagueHead, ColleagueOverlay};
use crate::components::calendar_view::{
  CalendarCtx, EditorOpen, MarkIcons, TaskCheck, WeekNumber, marks, occurrence_at, occurrence_label,
  occurrence_title,
};
use crate::i18n::use_i18n;
use crate::state::{AppState, use_app_state};

/// Pixels a pointer moves before a press on an event becomes a drag.
/// Room above the first shown hour for its label, which sits centred on the hour line.
const LABEL_ROOM_PX: f64 = 10.0;
const DRAG_THRESHOLD_PX: f64 = 4.0;
/// Minutes shown above now when the grid scrolls to it.
const NOW_LEAD_MINUTES: u32 = 60;

/// A drag in the grid.
#[derive(Clone, Debug, PartialEq)]
enum Drag {
  /// Over empty time: from one minute to another of a day.
  Create { day: usize, from: u32, to: u32 },
  /// An event moved (or, with `is_resize`, its end): where it is now.
  Change {
    entry: EntryRef,
    day: usize,
    start: u32,
    end: u32,
    /// Minutes between the event's start and the press.
    grab: i64,
    is_resize: bool,
    /// The press point, for the drag threshold.
    origin: (f64, f64),
    has_moved: bool,
  },
}

/// A move waiting for the entry's details before it is saved.
#[derive(Clone, Debug, PartialEq)]
struct PendingMove {
  entry: EntryRef,
  day: Date,
  start: u32,
  end: u32,
}

#[component]
pub fn TimeGrid(shown: Memo<ShownDays>, range: Memo<CalendarRange>) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let scroller = NodeRef::<html::Div>::new();
  let columns = NodeRef::<html::Div>::new();
  let drag = RwSignal::new(None::<Drag>);
  let pending_move = RwSignal::new(None::<PendingMove>);
  let days = Memo::new(move |_| shown.with(|shown| shown.days.clone()));
  // The day view gives each shown colleague a column of their own (docs/calendar.md §6.3).
  let people = Memo::new(move |_| {
    if ctx.kind.get() != CalendarViewKind::Day {
      return Vec::new();
    }
    ctx.colleagues.with(|colleagues| {
      colleagues
        .people
        .iter()
        .filter(|person| !person.is_hidden)
        .cloned()
        .collect::<Vec<_>>()
    })
  });
  let column_count = move || days.with(Vec::len) + people.with(Vec::len);
  let work = Memo::new(move |_| {
    ctx.settings.with(|settings| {
      let (start, end) = settings.working_hours();
      (minute_of(start), minute_of(end))
    })
  });
  let second_zone = Memo::new(move |_| {
    ctx
      .settings
      .with(|settings| settings.maybe_second_time_zone.clone())
  });

  // Scrolled to now on today, else to the start of the working hours, whenever the days change.
  Effect::new(move |_| {
    let days = days.get();
    let today = ctx.today();
    let target = if days.contains(&today) {
      teamcraft_client_api::calendar::screen::minute_of_day_at(ctx.now.get_untracked(), &ctx.zone())
        .saturating_sub(NOW_LEAD_MINUTES)
        .min(work.get_untracked().0)
    } else {
      work.get_untracked().0
    };
    request_animation_frame(move || {
      if let Some(element) = scroller.try_get_untracked().flatten() {
        let hour_px = f64::from(element.scroll_height()) / 24.0;
        // A few pixels above the hour, so its label (centred on the line) isn't cut off.
        let top = (hour_px * f64::from(target) / 60.0 - LABEL_ROOM_PX).max(0.0);
        element.set_scroll_top(top as i32);
      }
    });
  });

  // A move whose entry's details weren't read yet is saved once they are.
  Effect::new(move |_| {
    let Some(pending) = pending_move.get() else {
      return;
    };
    let Some(details) = state.read(|backend| backend.calendar_entry(&pending.entry)) else {
      return;
    };
    pending_move.set(None);
    let draft = moved_timing(&details.draft, pending.day, pending.start, pending.end);
    let scope = if pending.entry.maybe_recurrence_key.is_some() {
      EditScope::ThisOccurrence
    } else {
      EditScope::Series
    };
    state.write(|backend| {
      backend.calendar_command(CalendarCommand::SaveEntry {
        entry: pending.entry.clone(),
        scope,
        draft: Box::new(draft),
      })
    });
  });

  let minute_at = move |client_y: f64| -> Option<f64> {
    let element = columns.get_untracked()?;
    let rect = element.get_bounding_client_rect();
    (rect.height() > 0.0).then(|| (client_y - rect.top()) / rect.height() * f64::from(DAY_MINUTES))
  };
  let day_at_x = move |client_x: f64| -> Option<usize> {
    let element = columns.get_untracked()?;
    let rect = element.get_bounding_client_rect();
    let count = days.with_untracked(Vec::len);
    if count == 0 || rect.width() <= 0.0 {
      return None;
    }
    let index = ((client_x - rect.left()) / rect.width() * count as f64).floor();
    Some((index.max(0.0) as usize).min(count - 1))
  };

  let on_pointer_move = move |ev: web_sys::PointerEvent| {
    let Some(current) = drag.get_untracked() else {
      return;
    };
    let Some(minute) = minute_at(f64::from(ev.client_y())) else {
      return;
    };
    match current {
      Drag::Create { day, from, .. } => drag.set(Some(Drag::Create {
        day,
        from,
        to: snap_minute(minute),
      })),
      Drag::Change {
        entry,
        day,
        start,
        end,
        grab,
        is_resize,
        origin,
        has_moved,
      } => {
        let distance = (f64::from(ev.client_x()) - origin.0).hypot(f64::from(ev.client_y()) - origin.1);
        if !has_moved && distance < DRAG_THRESHOLD_PX {
          return;
        }
        let (day, start, end) = if is_resize {
          (day, start, snap_minute(minute).max(start + 15).min(DAY_MINUTES))
        } else {
          let new_day = day_at_x(f64::from(ev.client_x())).unwrap_or(day);
          let new_start = i64::from(snap_minute(minute - grab as f64));
          let (start, end) = shifted(start, end, new_start - i64::from(start));
          (new_day, start, end)
        };
        drag.set(Some(Drag::Change {
          entry,
          day,
          start,
          end,
          grab,
          is_resize,
          origin,
          has_moved: true,
        }));
      },
    }
  };
  let on_pointer_up = move |_ev: web_sys::PointerEvent| {
    let Some(finished) = drag.get_untracked() else {
      return;
    };
    drag.set(None);
    let day_of = |index: usize| days.with_untracked(|days| days.get(index).copied());
    match finished {
      Drag::Create { day, from, to } => {
        let Some(date) = day_of(day) else {
          return;
        };
        let (start, end) = drag_span(from, to);
        let draft = slot_draft(
          date,
          start,
          end,
          ctx.zone_name.get_value(),
          &ctx.settings.get_untracked(),
        );
        ctx.quick.set(Some(draft));
      },
      Drag::Change {
        entry,
        day,
        start,
        end,
        has_moved,
        ..
      } => {
        if !has_moved {
          ctx.open_editor(state, EditorOpen::Existing { entry });
          return;
        }
        if let Some(date) = day_of(day) {
          // Read now, so a details read that is still on its way starts.
          drop(state.read(|backend| backend.calendar_entry(&entry)));
          pending_move.set(Some(PendingMove {
            entry,
            day: date,
            start,
            end,
          }));
        }
      },
    }
  };

  view! {
    <div
      class="cal-grid"
      role="grid"
      aria-label=move || i18n.t("calendar-grid-label")
      aria-colcount=move || column_count().to_string()
      style:--cal-days=move || column_count().to_string()
      on:keydown=move |ev| grid_keydown(&ev, ctx, days)
    >
      <div class="cal-grid-head" role="row">
        <div class="cal-gutter cal-grid-corner" role="columnheader">
          {move || days.with(|days| days.get(days.len() / 2).copied()).map(|day| view! { <WeekNumber day=day /> })}
          {move || second_zone.get().map(|zone| view! { <span class="cal-zone-name">{zone}</span> })}
        </div>
        <For each=move || days.get() key=|day| *day let:day>
          <DayHead day=day />
        </For>
        <For each=move || people.get() key=|person| format!("{person:?}") let:person>
          <ColleagueHead person=person />
        </For>
      </div>
      <div class="cal-allday-row" role="row">
        <div class="cal-gutter cal-allday-label" role="rowheader">{move || i18n.t("calendar-all-day")}</div>
        {move || {
          days
            .get()
            .into_iter()
            .enumerate()
            .map(|(index, day)| view! { <AllDayCell day=day index=index range=range /> })
            .collect_view()
        }}
        {move || (0..people.with(Vec::len)).map(|_| view! { <div class="cal-allday-cell" role="gridcell"></div> }).collect_view()}
      </div>
      <div class="cal-scroll" node_ref=scroller on:scroll=move |_| ctx.peek.hide()>
        <div class="cal-timed" role="row">
          <HourLabels days=days second_zone=second_zone />
          <div
            class="cal-columns"
            node_ref=columns
            on:pointermove=on_pointer_move
            on:pointerup=on_pointer_up
            on:pointercancel=move |_| drag.set(None)
          >
            {move || {
              days
                .get()
                .into_iter()
                .enumerate()
                .map(|(index, day)| {
                  view! { <DayColumnView day=day index=index range=range drag=drag pending_move=pending_move work=work minute_at=minute_at /> }
                })
                .collect_view()
            }}
            {move || {
              let maybe_day = days.with(|days| days.first().copied());
              let first = days.with(Vec::len);
              maybe_day.map(|day| {
                people
                  .get()
                  .into_iter()
                  .enumerate()
                  .map(|(at, person)| view! { <ColleagueDayColumn person=person day=day index=first + at /> })
                  .collect_view()
              })
            }}
          </div>
        </div>
      </div>
    </div>
  }
}

#[component]
fn DayHead(day: Date) -> impl IntoView {
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let at = Memo::new(move |_| day_start_ms(day, &ctx.zone()));
  let is_today = move || ctx.today() == day;
  let is_off = move || {
    ctx
      .settings
      .with(|settings| !settings.work_days().contains(&day.weekday()))
  };
  view! {
    <div
      class="cal-day-head"
      class:is-today=is_today
      class:is-off=is_off
      role="columnheader"
      aria-label=move || format_calendar(at.get(), CalendarLabel::FullDay, i18n.locale().tag())
    >
      <span class="cal-day-name" aria-hidden="true">{move || format_calendar(at.get(), CalendarLabel::Weekday, i18n.locale().tag())}</span>
      <button
        type="button"
        class="cal-day-number"
        aria-hidden="true"
        tabindex="-1"
        on:click=move |_| {
          ctx.anchor.set(day);
          crate::components::calendar_view::set_view(ctx, teamcraft_client_api::calendar::screen::CalendarViewKind::Day);
        }
      >
        {move || format_calendar(at.get(), CalendarLabel::Day, i18n.locale().tag())}
      </button>
    </div>
  }
}

/// The all-day row's cell of one day: all-day events and tasks due that day.
#[component]
fn AllDayCell(day: Date, index: usize, range: Memo<CalendarRange>) -> impl IntoView {
  let state = use_app_state();
  let ctx = expect_context::<CalendarCtx>();
  let items = Memo::new(move |_| {
    range.with(|range| {
      range
        .days
        .get(index)
        .map(|column| {
          column
            .all_day
            .iter()
            .filter_map(|occurrence| occurrence_at(range, *occurrence).cloned())
            .collect::<Vec<_>>()
        })
        .unwrap_or_default()
    })
  });
  view! {
    <div
      class="cal-allday-cell"
      role="gridcell"
      on:dblclick=move |ev| {
        if ev.target() == ev.current_target() {
          let draft = all_day_draft(day, &ctx.settings.get_untracked());
          ctx.quick.set(Some(draft));
        }
      }
    >
      <For each=move || items.get() key=|occurrence| format!("{occurrence:?}") let:occurrence>
        <AllDayChip occurrence=occurrence state=state />
      </For>
    </div>
  }
}

#[component]
fn AllDayChip(occurrence: OccurrenceView, state: AppState) -> impl IntoView {
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let label = occurrence_label(state, i18n, ctx, &occurrence);
  let title = occurrence_title(i18n, &occurrence);
  let color = ctx.color_of(&occurrence);
  let opened = occurrence.clone();
  let peeked = StoredValue::new(occurrence.clone());
  let is_task = occurrence.kind == EntryKindView::Task;
  let item_marks = marks(&occurrence);
  view! {
    <div
      class="cal-chip"
      on:pointerenter=move |ev| peeked.with_value(|occurrence| ctx.peek.pointer_enter(&ev, occurrence))
      on:pointerleave=move |_| ctx.peek.leave()
      on:pointerdown=move |_| ctx.peek.hide()
      class:is-done=occurrence.is_done
      class:is-cancelled=occurrence.is_cancelled
      style:--cal-color=color
    >
      {is_task.then(|| view! { <TaskCheck occurrence=occurrence.clone() /> })}
      <button
        type="button"
        class="cal-chip-open cal-event-focus"
        aria-label=label
        on:focus=move |ev| peeked.with_value(|occurrence| ctx.peek.focus(&ev, occurrence))
        on:blur=move |_| ctx.peek.leave()
        on:click=move |_| ctx.open_occurrence(state, &opened)
      >
        <span class="cal-chip-title">{title}</span>
        <MarkIcons marks=item_marks />
      </button>
    </div>
  }
}

#[component]
fn HourLabels(days: Memo<Vec<Date>>, second_zone: Memo<Option<String>>) -> impl IntoView {
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let first_day = Memo::new(move |_| days.with(|days| days.first().copied()));
  view! {
    <div class="cal-hours" role="rowheader" aria-hidden="true">
      {(1..24_u32)
        .map(|hour| {
          let at = move || {
            first_day
              .get()
              .map(|day| day_start_ms(day, &ctx.zone()) + i64::from(hour) * 3_600_000)
              .unwrap_or_default()
          };
          view! {
            <span class="cal-hour" style:--cal-hour=hour.to_string()>
              <span>{move || format_time(at(), i18n.locale().tag())}</span>
              {move || {
                second_zone.get().and_then(|zone| time_in_zone(at(), &zone, i18n.locale().tag())).map(|text| {
                  view! { <span class="cal-hour-second">{text}</span> }
                })
              }}
            </span>
          }
        })
        .collect_view()}
    </div>
  }
}

/// One day's column of timed events.
#[component]
fn DayColumnView(
  day: Date,
  index: usize,
  range: Memo<CalendarRange>,
  drag: RwSignal<Option<Drag>>,
  pending_move: RwSignal<Option<PendingMove>>,
  work: Memo<(u32, u32)>,
  minute_at: impl Fn(f64) -> Option<f64> + Copy + Send + Sync + 'static,
) -> impl IntoView {
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let at = Memo::new(move |_| day_start_ms(day, &ctx.zone()));
  let is_today = move || ctx.today() == day;
  let is_off = move || {
    ctx
      .settings
      .with(|settings| !settings.work_days().contains(&day.weekday()))
  };
  let placed = Memo::new(move |_| {
    range.with(|range| {
      range
        .days
        .get(index)
        .map(|column| {
          column
            .timed
            .iter()
            .filter_map(|placement| {
              occurrence_at(range, placement.occurrence).map(|occurrence| (*placement, occurrence.clone()))
            })
            .collect::<Vec<_>>()
        })
        .unwrap_or_default()
    })
  });
  let now_minute =
    move || teamcraft_client_api::calendar::screen::minute_of_day_at(ctx.now.get(), &ctx.zone());
  let on_pointer_down = move |ev: web_sys::PointerEvent| {
    if ev.button() != 0 || ev.target() != ev.current_target() {
      return;
    }
    let Some(minute) = minute_at(f64::from(ev.client_y())) else {
      return;
    };
    capture(&ev);
    let from = snap_minute(minute - 7.0);
    drag.set(Some(Drag::Create {
      day: index,
      from,
      to: from,
    }));
  };
  view! {
    <div
      class="cal-col"
      class:is-today=is_today
      class:is-off=is_off
      role="gridcell"
      tabindex="0"
      data-col=index.to_string()
      style:--cal-work-start=move || work.get().0.to_string()
      style:--cal-work-end=move || work.get().1.to_string()
      aria-label=move || {
        let day_text = format_calendar(at.get(), CalendarLabel::FullDay, i18n.locale().tag());
        i18n.t_count_with("calendar-day-events", placed.with(Vec::len), &[("day", &day_text)])
      }
      on:pointerdown=on_pointer_down
    >
      <div class="cal-work-hours" aria-hidden="true"></div>
      // The week views lay colleagues' busy times under the user's events; the day view gives them
      // columns of their own.
      {move || (ctx.kind.get() != CalendarViewKind::Day).then(|| view! { <ColleagueOverlay colleagues=ctx.colleagues day=day /> })}
      <For
        each=move || placed.get()
        key=|item| format!("{item:?}")
        let:item
      >
        <TimedEvent placement=item.0 occurrence=item.1 index=index drag=drag minute_at=minute_at />
      </For>
      {move || is_today().then(|| view! { <div class="cal-now" style:--cal-now=move || now_minute().to_string() aria-hidden="true"></div> })}
      {move || ghost(drag.get(), pending_move.get(), index, day).map(|(start, end)| view! {
        <div class="cal-ghost" style:--cal-start=start.to_string() style:--cal-end=end.to_string() aria-hidden="true"></div>
      })}
    </div>
  }
}

/// Where the drag shows a box in column `index`: the span being made, the event being moved, or a
/// move waiting to be saved.
fn ghost(
  maybe_drag: Option<Drag>,
  maybe_pending: Option<PendingMove>,
  index: usize,
  day: Date,
) -> Option<(u32, u32)> {
  match maybe_drag {
    Some(Drag::Create { day, from, to }) if day == index => Some(drag_span(from, to)),
    Some(Drag::Change {
      day,
      start,
      end,
      has_moved: true,
      ..
    }) if day == index => Some((start, end)),
    _ => maybe_pending
      .filter(|pending| pending.day == day)
      .map(|pending| (pending.start, pending.end)),
  }
}

#[component]
fn TimedEvent(
  placement: TimedPlacement,
  occurrence: OccurrenceView,
  index: usize,
  drag: RwSignal<Option<Drag>>,
  minute_at: impl Fn(f64) -> Option<f64> + Copy + Send + Sync + 'static,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let label = occurrence_label(state, i18n, ctx, &occurrence);
  let title = occurrence_title(i18n, &occurrence);
  let color = ctx.color_of(&occurrence);
  let can_change = occurrence.kind == EntryKindView::Event
    && occurrence.maybe_invitation.is_none()
    && !occurrence.is_cancelled
    && ctx
      .calendar(occurrence.entry.calendar_id)
      .is_some_and(|calendar| calendar.can_write && !calendar.is_archived && !calendar.is_waiting_for_access);
  let entry = StoredValue::new(occurrence.entry.clone());
  let opened = StoredValue::new(occurrence.clone());
  let time_text = format!(
    "{} – {}",
    format_time(occurrence.starts_at_ms, i18n.locale().tag()),
    format_time(occurrence.ends_at_ms, i18n.locale().tag())
  );
  let (starts, ends) = (occurrence.starts_at_ms, occurrence.ends_at_ms);
  let maybe_meeting = occurrence.maybe_meeting_id;
  let is_joinable = move || maybe_meeting.is_some() && can_join(starts, ends, ctx.now.get());
  let item_marks = marks(&occurrence);
  let maybe_location = occurrence.maybe_location.clone();
  let is_hidden_by_drag = move || matches!(drag.get(), Some(Drag::Change { entry: ref dragged, has_moved: true, .. }) if entry.with_value(|entry| entry == dragged));
  let on_pointer_down = move |ev: web_sys::PointerEvent| {
    ctx.peek.hide();
    if ev.button() != 0 {
      return;
    }
    ev.stop_propagation();
    if !can_change {
      return;
    }
    let is_resize = ev
      .target()
      .and_then(|target| target.dyn_into::<web_sys::Element>().ok())
      .is_some_and(|element| element.class_list().contains("cal-resize"));
    let minute = minute_at(f64::from(ev.client_y())).unwrap_or(f64::from(placement.start_minute));
    capture(&ev);
    drag.set(Some(Drag::Change {
      entry: entry.get_value(),
      day: index,
      start: placement.start_minute,
      end: placement.end_minute,
      grab: (minute - f64::from(placement.start_minute)) as i64,
      is_resize,
      origin: (f64::from(ev.client_x()), f64::from(ev.client_y())),
      has_moved: false,
    }));
  };
  view! {
    <div
      class="cal-event"
      class:is-short=placement.end_minute.saturating_sub(placement.start_minute) < 45
      class:is-tentative=occurrence.show_as == teamcraft_client_api::calendar::view::ShowAsView::Tentative
      class:is-free=occurrence.show_as == teamcraft_client_api::calendar::view::ShowAsView::Free
      class:is-cancelled=occurrence.is_cancelled
      class:is-dragged=is_hidden_by_drag
      style:--cal-color=color
      style:--cal-start=placement.start_minute.to_string()
      style:--cal-end=placement.end_minute.to_string()
      style:--cal-col=placement.column.to_string()
      style:--cal-span=placement.span.to_string()
      style:--cal-cols=placement.columns.max(1).to_string()
      on:pointerdown=on_pointer_down
      on:pointerenter=move |ev| opened.with_value(|occurrence| ctx.peek.pointer_enter(&ev, occurrence))
      on:pointerleave=move |_| ctx.peek.leave()
    >
      // The press opens the editor (a drag that didn't move); the button is the keyboard's way.
      <button
        type="button"
        class="cal-event-focus"
        aria-label=label
        on:focus=move |ev| opened.with_value(|occurrence| ctx.peek.focus(&ev, occurrence))
        on:blur=move |_| ctx.peek.leave()
        on:click=move |ev| {
          // A pointer's click comes after its press and release, which opened it already.
          if ev.detail() == 0 || !can_change {
            ctx.open_occurrence(state, &opened.get_value());
          }
        }
      >
        <span class="cal-event-title">{title}</span>
        <span class="cal-event-time">{time_text}</span>
        {maybe_location.map(|location| view! { <span class="cal-event-place">{location}</span> })}
        <span class="cal-event-marks"><MarkIcons marks=item_marks /></span>
      </button>
      {move || is_joinable().then(|| view! {
        <button
          type="button"
          class="btn btn-small btn-primary cal-join"
          on:pointerdown=|ev| ev.stop_propagation()
          on:click=move |_| {
            if let Some(meeting) = maybe_meeting {
              ctx.join_meeting(state, i18n, meeting);
            }
          }
        >
          {move || i18n.t("meetings-join")}
        </button>
      })}
      {can_change.then(|| view! { <span class="cal-resize" aria-hidden="true"></span> })}
    </div>
  }
}

/// Keeps a pointer's moves coming to the grid while it drags, also outside the column.
fn capture(ev: &web_sys::PointerEvent) {
  if let Some(element) = ev
    .current_target()
    .and_then(|target| target.dyn_into::<web_sys::Element>().ok())
    .and_then(|element| element.closest(".cal-columns").ok().flatten())
  {
    drop(element.set_pointer_capture(ev.pointer_id()));
  }
}

/// Arrow keys between days and events, Enter on a day for the short form (docs/calendar.md §10.1).
fn grid_keydown(ev: &web_sys::KeyboardEvent, ctx: CalendarCtx, days: Memo<Vec<Date>>) {
  let Some(active) = ev
    .target()
    .and_then(|target| target.dyn_into::<web_sys::HtmlElement>().ok())
  else {
    return;
  };
  let Ok(Some(column)) = active.closest(".cal-col") else {
    return;
  };
  let is_on_column = active.class_list().contains("cal-col");
  let index: usize = column
    .get_attribute("data-col")
    .and_then(|text| text.parse().ok())
    .unwrap_or(0);
  match ev.key().as_str() {
    "ArrowLeft" | "ArrowRight" => {
      ev.prevent_default();
      let next = if ev.key() == "ArrowLeft" {
        index.checked_sub(1)
      } else {
        Some(index + 1)
      };
      if let Some(next) = next {
        focus(&format!(".cal-col[data-col='{next}']"));
      }
    },
    "ArrowDown" | "ArrowUp" => {
      ev.prevent_default();
      let Ok(events) = column.query_selector_all(".cal-event-focus") else {
        return;
      };
      let count = events.length();
      if count == 0 {
        return;
      }
      let current = (0..count).find(|at| {
        events
          .item(*at)
          .is_some_and(|item| item.is_same_node(Some(&active)))
      });
      let next = match (current, ev.key() == "ArrowDown") {
        (None, _) if is_on_column => Some(0),
        (Some(at), true) => (at + 1 < count).then_some(at + 1),
        (Some(at), false) => at.checked_sub(1),
        (None, _) => None,
      };
      match next
        .and_then(|at| events.item(at))
        .and_then(|item| item.dyn_into::<web_sys::HtmlElement>().ok())
      {
        Some(item) => drop(item.focus()),
        None if !is_on_column => {
          if let Ok(column) = column.dyn_into::<web_sys::HtmlElement>() {
            drop(column.focus());
          }
        },
        None => {},
      }
    },
    "Enter" | " " if is_on_column => {
      ev.prevent_default();
      if let Some(day) = days.with_untracked(|days| days.get(index).copied()) {
        let settings = ctx.settings.get_untracked();
        let (start, _) = settings.working_hours();
        let minute = minute_of(start);
        let length = settings.default_length_minutes.clamp(15, DAY_MINUTES);
        let draft = slot_draft(day, minute, minute + length, ctx.zone_name.get_value(), &settings);
        ctx.quick.set(Some(draft));
      }
    },
    _ => {},
  }
}

fn focus(selector: &str) {
  if let Some(element) = web_sys::window()
    .and_then(|window| window.document())
    .and_then(|document| document.query_selector(selector).ok().flatten())
    .and_then(|element| element.dyn_into::<web_sys::HtmlElement>().ok())
  {
    drop(element.focus());
  }
}

fn minute_of(time: jiff::civil::Time) -> u32 {
  u32::from(time.hour().unsigned_abs()) * 60 + u32::from(time.minute().unsigned_abs())
}
