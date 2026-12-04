//! The month view with its event chips and "+n more", the agenda, the Tasks panel and the short
//! form a drag or a double click on the grid opens (docs/calendar.md §4.3, §10.1).

use jiff::civil::Date;
use leptos::prelude::*;
use teamcraft_client_api::calendar::screen::{
  CalendarViewKind, ShownDays, TaskGroup, TimeFields, can_join, day_at, day_start_ms, format_day, parse_day,
  task_group,
};
use teamcraft_client_api::calendar::view::{
  CalendarCommand, CalendarRange, DraftTiming, EditScope, EntryDraft, EntryKindView, EntryRef, OccurrenceView,
};
use teamcraft_proto::{CalendarEventId, CalendarId};

use crate::clock::{CalendarLabel, format_calendar, format_time};
use crate::components::calendar_colleagues::ColleagueMonthMarks;
use crate::components::calendar_view::{
  CalendarCtx, EditorOpen, MarkIcons, TaskCheck, WeekNumber, calendar_label, marks, occurrence_at,
  occurrence_label, occurrence_title, set_view,
};
use crate::components::icons::{Icon, IconName};
use crate::components::sliding_indicator::SlidingIndicator;
use crate::feedback::PendingAction;
use crate::i18n::use_i18n;
use crate::state::use_app_state;

// ---- Month -----------------------------------------------------------------------------------------

#[component]
pub fn MonthGrid(shown: Memo<ShownDays>, range: Memo<CalendarRange>) -> impl IntoView {
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let weeks =
    Memo::new(move |_| shown.with(|shown| shown.days.chunks(7).map(<[Date]>::to_vec).collect::<Vec<_>>()));
  let head = Memo::new(move |_| weeks.with(|weeks| weeks.first().cloned().unwrap_or_default()));
  view! {
    <div class="cal-month" role="grid" aria-label=move || i18n.t("calendar-view-month")>
      <div class="cal-month-head" role="row">
        {move || {
          head
            .get()
            .into_iter()
            .map(|day| {
              let at = day_start_ms(day, &ctx.zone());
              view! { <span role="columnheader" class="cal-month-weekday">{move || format_calendar(at, CalendarLabel::Weekday, i18n.locale().tag())}</span> }
            })
            .collect_view()
        }}
      </div>
      {move || {
        weeks
          .get()
          .into_iter()
          .enumerate()
          .map(|(row, days)| view! { <MonthWeek days=days row=row range=range /> })
          .collect_view()
      }}
    </div>
  }
}

#[component]
fn MonthWeek(days: Vec<Date>, row: usize, range: Memo<CalendarRange>) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let chips = Memo::new(move |_| {
    range.with(|range| {
      range
        .weeks
        .get(row)
        .map(|week| {
          week
            .chips
            .iter()
            .filter_map(|chip| {
              occurrence_at(range, chip.occurrence).map(|occurrence| (*chip, occurrence.clone()))
            })
            .collect::<Vec<_>>()
        })
        .unwrap_or_default()
    })
  });
  // Per day of the row, how many occurrences its "+n more" stands for (the core's count).
  let more_counts = Memo::new(move |_| {
    range.with(|range| {
      range
        .weeks
        .get(row)
        .map(|week| week.more.clone())
        .unwrap_or_default()
    })
  });
  let anchor_month = move || ctx.anchor.get().month();
  let cells = days
    .iter()
    .enumerate()
    .map(|(column, day)| {
      let day = *day;
      let at = day_start_ms(day, &ctx.zone());
      let more = Memo::new(move |_| {
        more_counts.with(|counts| counts.get(column).copied().map_or(0, |count| count as usize))
      });
      let open_day = move || {
        ctx.anchor.set(day);
        set_view(ctx, CalendarViewKind::Day);
      };
      view! {
        <div
          class="cal-month-cell"
          class:is-today=move || ctx.today() == day
          class:is-other-month=move || day.month() != anchor_month()
          role="gridcell"
          style:--cal-col=(column + 1).to_string()
          on:dblclick=move |ev| {
            if ev.target() == ev.current_target() {
              let draft = teamcraft_client_api::calendar::screen::all_day_draft(day, &ctx.settings.get_untracked());
              ctx.quick.set(Some(draft));
            }
          }
        >
          <button
            type="button"
            class="cal-month-day"
            aria-label=move || format_calendar(at, CalendarLabel::FullDay, i18n.locale().tag())
            on:click=move |_| open_day()
          >
            {move || format_calendar(at, CalendarLabel::Day, i18n.locale().tag())}
          </button>
          {(column == 0).then(|| view! { <WeekNumber day=day /> })}
          <ColleagueMonthMarks colleagues=ctx.colleagues day=day />
          {move || (more.get() > 0).then(|| view! {
            <button type="button" class="cal-month-more" on:click=move |_| open_day()>
              {move || i18n.t_count("calendar-more", more.get())}
            </button>
          })}
        </div>
      }
    })
    .collect_view();
  view! {
    <div class="cal-month-week" role="row">
      {cells}
      <For each=move || chips.get() key=|item| format!("{item:?}") let:item>
        {
          let (chip, occurrence) = item;
          let label = occurrence_label(state, i18n, ctx, &occurrence);
          let title = occurrence_title(i18n, &occurrence);
          let opened = occurrence.clone();
          let peeked = StoredValue::new(occurrence.clone());
          let time = (!occurrence.is_all_day).then(|| format_time(occurrence.starts_at_ms, i18n.locale().tag()));
          let is_task = occurrence.kind == EntryKindView::Task;
          view! {
            <div
              class="cal-month-chip"
              class:is-all-day=occurrence.is_all_day
              class:is-done=occurrence.is_done
              class:continues-before=chip.continues_from_before
              class:continues-after=chip.continues_after
              style:--cal-color=ctx.color_of(&occurrence)
              style:--cal-col=(chip.first_column + 1).to_string()
              style:--cal-span=chip.span.max(1).to_string()
              style:--cal-lane=chip.lane.to_string()
              on:pointerenter=move |ev| peeked.with_value(|occurrence| ctx.peek.pointer_enter(&ev, occurrence))
              on:pointerleave=move |_| ctx.peek.leave()
              on:pointerdown=move |_| ctx.peek.hide()
            >
              {is_task.then(|| view! { <TaskCheck occurrence=occurrence.clone() /> })}
              <button
                type="button"
                class="cal-chip-open"
                aria-label=label
                on:focus=move |ev| peeked.with_value(|occurrence| ctx.peek.focus(&ev, occurrence))
                on:blur=move |_| ctx.peek.leave()
                on:click=move |_| ctx.open_occurrence(state, &opened)
              >
                {time.map(|time| view! { <span class="cal-chip-time">{time}</span> })}
                <span class="cal-chip-title">{title}</span>
                <MarkIcons marks=marks(&occurrence) />
              </button>
            </div>
          }
        }
      </For>
    </div>
  }
}

/// Whether an occurrence takes place on `day`.
fn covers(occurrence: &OccurrenceView, day: Date, zone: &jiff::tz::TimeZone) -> bool {
  if occurrence.is_all_day {
    let first = parse_day(&occurrence.first_day).unwrap_or_else(|| day_at(occurrence.starts_at_ms, zone));
    let last = parse_day(&occurrence.last_day).unwrap_or(first);
    return first <= day && day <= last;
  }
  let first = day_at(occurrence.starts_at_ms, zone);
  let last = day_at((occurrence.ends_at_ms - 1).max(occurrence.starts_at_ms), zone);
  first <= day && day <= last
}

// ---- Agenda ----------------------------------------------------------------------------------------

#[component]
pub fn AgendaList(shown: Memo<ShownDays>, range: Memo<CalendarRange>) -> impl IntoView {
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let groups = Memo::new(move |_| {
    let zone = ctx.zone();
    let days = shown.with(|shown| shown.days.clone());
    range.with(|range| {
      days
        .into_iter()
        .filter_map(|day| {
          let mut items: Vec<OccurrenceView> = range
            .occurrences
            .iter()
            .filter(|occurrence| covers(occurrence, day, &zone))
            .cloned()
            .collect();
          items.sort_by_key(|occurrence| (!occurrence.is_all_day, occurrence.starts_at_ms));
          (!items.is_empty()).then_some((day, items))
        })
        .collect::<Vec<_>>()
    })
  });
  view! {
    <div class="cal-agenda">
      <Show
        when=move || groups.with(|groups| !groups.is_empty())
        fallback=move || view! { <p class="cal-empty muted-text">{move || i18n.t("calendar-agenda-empty")}</p> }
      >
        <For each=move || groups.get() key=|group| format!("{group:?}") let:group>
          <AgendaDay day=group.0 items=group.1 />
        </For>
      </Show>
    </div>
  }
}

#[component]
fn AgendaDay(day: Date, items: Vec<OccurrenceView>) -> impl IntoView {
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let at = day_start_ms(day, &ctx.zone());
  let heading_id = format!("cal-agenda-{}", format_day(day));
  let heading_for = heading_id.clone();
  view! {
    <section class="cal-agenda-day" class:is-today=move || ctx.today() == day aria-labelledby=heading_id.clone()>
      <h2 class="cal-agenda-head" id=heading_for>{move || format_calendar(at, CalendarLabel::FullDay, i18n.locale().tag())}</h2>
      <ul class="cal-agenda-list">
        {items.into_iter().map(|occurrence| view! { <AgendaRow occurrence=occurrence /> }).collect_view()}
      </ul>
    </section>
  }
}

#[component]
fn AgendaRow(occurrence: OccurrenceView) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let label = occurrence_label(state, i18n, ctx, &occurrence);
  let title = occurrence_title(i18n, &occurrence);
  let locale = i18n.locale().tag();
  let time = if occurrence.is_all_day {
    i18n.t("calendar-all-day")
  } else {
    format!(
      "{} – {}",
      format_time(occurrence.starts_at_ms, locale),
      format_time(occurrence.ends_at_ms, locale)
    )
  };
  let opened = occurrence.clone();
  let is_task = occurrence.kind == EntryKindView::Task;
  let (starts, ends, maybe_meeting) = (
    occurrence.starts_at_ms,
    occurrence.ends_at_ms,
    occurrence.maybe_meeting_id,
  );
  let calendar = ctx.calendar_label(state, i18n, occurrence.entry.calendar_id);
  view! {
    <li class="cal-agenda-row" class:is-done=occurrence.is_done class:is-cancelled=occurrence.is_cancelled style:--cal-color=ctx.color_of(&occurrence)>
      <span class="cal-dot" aria-hidden="true"></span>
      {is_task.then(|| view! { <TaskCheck occurrence=occurrence.clone() /> })}
      <button type="button" class="cal-agenda-open" aria-label=label on:click=move |_| ctx.open_occurrence(state, &opened)>
        <span class="cal-agenda-time">{time}</span>
        <span class="cal-agenda-title">{title}</span>
        {occurrence.maybe_location.clone().map(|location| view! { <span class="cal-agenda-place muted-text">{location}</span> })}
        <span class="cal-agenda-calendar muted-text">{calendar}</span>
        <MarkIcons marks=marks(&occurrence) />
      </button>
      {move || maybe_meeting.filter(|_| can_join(starts, ends, ctx.now.get())).map(|meeting| view! {
        <button type="button" class="btn btn-small btn-primary" on:click=move |_| ctx.join_meeting(state, i18n, meeting)>
          {move || i18n.t("meetings-join")}
        </button>
      })}
    </li>
  }
}

// ---- Tasks -----------------------------------------------------------------------------------------

/// The Tasks panel (docs/calendar.md §4.3): all tasks, grouped as overdue, today, upcoming, no date
/// and done.
#[component]
pub fn TasksPanel() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let tasks = Memo::new(move |_| state.read(|backend| backend.calendar_tasks()));
  let groups = Memo::new(move |_| {
    let zone = ctx.zone();
    let now = ctx.now.get();
    let today = day_at(now, &zone);
    let mut groups: Vec<(TaskGroup, Vec<OccurrenceView>)> = Vec::new();
    for task in tasks.get() {
      let group = task_group(&task, now, today, &zone);
      match groups.iter_mut().find(|(existing, _)| *existing == group) {
        Some((_, list)) => list.push(task),
        None => groups.push((group, vec![task])),
      }
    }
    groups.sort_by_key(|(group, _)| *group);
    for (_, list) in &mut groups {
      list.sort_by_key(|task| (task.starts_at_ms == 0, task.starts_at_ms));
    }
    groups
  });
  view! {
    <aside class="cal-tasks" aria-labelledby="cal-tasks-title">
      <header class="cal-tasks-head">
        <h2 id="cal-tasks-title">{move || i18n.t("calendar-tasks")}</h2>
        <button
          type="button"
          class="icon-btn"
          aria-label=move || i18n.t("calendar-new-task")
          title=move || i18n.t("calendar-new-task")
          on:click=move |_| crate::components::calendar_view::open_new(state, ctx, EntryKindView::Task, false)
        >
          <Icon name=IconName::Plus />
        </button>
        <button
          type="button"
          class="icon-btn"
          aria-label=move || i18n.t("close")
          title=move || i18n.t("close")
          on:click=move |_| ctx.is_tasks_open.set(false)
        >
          <Icon name=IconName::Close />
        </button>
      </header>
      <Show
        when=move || groups.with(|groups| !groups.is_empty())
        fallback=move || view! { <p class="cal-empty muted-text">{move || i18n.t("calendar-tasks-empty")}</p> }
      >
        <For each=move || groups.get() key=|group| format!("{group:?}") let:group>
          {
            let (kind, list) = group;
            let id = format!("cal-tasks-{}", task_group_slug(kind));
            let labelled_by = id.clone();
            view! {
              <section class="cal-task-group" class:is-overdue=kind == TaskGroup::Overdue aria-labelledby=labelled_by>
                <h3 id=id class="cal-task-group-head">{move || i18n.t(task_group_key(kind))}</h3>
                <ul>
                  {list.into_iter().map(|task| view! { <TaskRow task=task /> }).collect_view()}
                </ul>
              </section>
            }
          }
        </For>
      </Show>
    </aside>
  }
}

#[component]
fn TaskRow(task: OccurrenceView) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let label = occurrence_label(state, i18n, ctx, &task);
  let title = occurrence_title(i18n, &task);
  let entry = task.entry.clone();
  let locale = i18n.locale().tag();
  let due = match (task.starts_at_ms, task.is_all_day) {
    (0, _) if task.first_day.is_empty() => None,
    (at, true) => Some(format_calendar(at, CalendarLabel::MonthDay, locale)),
    (at, false) => Some(format!(
      "{} {}",
      format_calendar(at, CalendarLabel::MonthDay, locale),
      format_time(at, locale)
    )),
  };
  view! {
    <li class="cal-task-row" class:is-done=task.is_done style:--cal-color=ctx.color_of(&task)>
      <TaskCheck occurrence=task.clone() />
      <button type="button" class="cal-task-open" aria-label=label on:click=move |_| ctx.open_editor(state, EditorOpen::Existing { entry: entry.clone() })>
        <span class="cal-task-title">{title}</span>
        {due.map(|due| view! { <span class="cal-task-due muted-text">{due}</span> })}
        <MarkIcons marks=marks(&task) />
      </button>
    </li>
  }
}

fn task_group_key(group: TaskGroup) -> &'static str {
  match group {
    TaskGroup::Overdue => "calendar-tasks-overdue",
    TaskGroup::Today => "calendar-tasks-today",
    TaskGroup::Upcoming => "calendar-tasks-upcoming",
    TaskGroup::NoDate => "calendar-tasks-no-date",
    TaskGroup::Done => "calendar-tasks-done",
  }
}

fn task_group_slug(group: TaskGroup) -> &'static str {
  match group {
    TaskGroup::Overdue => "overdue",
    TaskGroup::Today => "today",
    TaskGroup::Upcoming => "upcoming",
    TaskGroup::NoDate => "no-date",
    TaskGroup::Done => "done",
  }
}

// ---- Quick create ----------------------------------------------------------------------------------

/// The short form after a drag or a double click (docs/calendar.md §10.1): title, time, calendar and
/// "Make it a meeting"; More opens the full editor with what was typed.
#[component]
pub fn QuickCreateCard(draft: EntryDraft) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let title = RwSignal::new(String::new());
  let calendar = RwSignal::new(ctx.default_calendar());
  let is_refused = RwSignal::new(false);
  let pending = PendingAction::new();
  let draft = StoredValue::new(draft);
  let kind = RwSignal::new(QuickKind::Event);
  let when = Memo::new(move |_| {
    let locale = i18n.locale().tag();
    let zone = ctx.zone();
    draft.with_value(|draft| {
      let fields = TimeFields::of(draft.maybe_timing.as_ref());
      let day = parse_day(&fields.start_date)
        .map(|day| format_calendar(day_start_ms(day, &zone), CalendarLabel::FullDay, locale));
      let is_task = kind.get() == QuickKind::Task;
      match (&draft.maybe_timing, day) {
        (Some(DraftTiming::AllDay { .. }), Some(day)) if is_task => {
          i18n.t_with("calendar-quick-due-at", &[("when", &day)])
        },
        (Some(DraftTiming::AllDay { .. }), Some(day)) => {
          i18n.t_with("calendar-when-all-day", &[("day", &day)])
        },
        (_, Some(day)) if is_task => i18n.t_with(
          "calendar-quick-due-at",
          &[("when", &format!("{day}, {}", fields.start_time))],
        ),
        (_, Some(day)) => format!("{day}, {} – {}", fields.start_time, fields.end_time),
        _ => String::new(),
      }
    })
  });
  let writable = Memo::new(move |_| {
    ctx.calendars.with(|calendars| {
      calendars
        .iter()
        .filter(|calendar| calendar.can_write && !calendar.is_archived && !calendar.is_waiting_for_access)
        .cloned()
        .collect::<Vec<_>>()
    })
  });
  let current = move || {
    let mut current = draft.get_value();
    if kind.get_untracked() == QuickKind::Task {
      current = teamcraft_client_api::calendar::screen::as_task(&current);
    }
    current.title = title.get_untracked();
    current
  };
  let more = move |_| {
    ctx.open_editor(
      state,
      EditorOpen::New {
        draft: Box::new(current()),
        maybe_calendar: calendar.get_untracked(),
        is_meeting: kind.get_untracked() == QuickKind::Meeting,
      },
    );
  };
  let save = move |ev: leptos::ev::SubmitEvent| {
    ev.prevent_default();
    if kind.get_untracked() == QuickKind::Meeting {
      // A meeting needs its invitees: on in the full editor.
      more(());
      return;
    }
    if title.with_untracked(|title| title.trim().is_empty()) {
      is_refused.set(true);
      crate::form_errors::focus_first_invalid("cal-quick");
      return;
    }
    let Some(calendar_id) = calendar.get_untracked() else {
      return;
    };
    let entry = EntryRef {
      calendar_id,
      event_id: CalendarEventId::random(),
      maybe_recurrence_key: None,
    };
    let draft = current();
    pending.run_and_then(
      move || {
        state.write(|backend| {
          backend.calendar_command(CalendarCommand::SaveEntry {
            entry,
            scope: EditScope::Series,
            draft: Box::new(draft),
          })
        })
      },
      move || {
        let _ = ctx.quick.try_set(None);
      },
    );
  };
  let more = move |_| more(());
  view! {
    <div class="cal-quick-backdrop" on:click=move |ev| {
      if ev.target() == ev.current_target() {
        ctx.quick.set(None);
      }
    }>
      <form
        class="cal-quick"
        id="cal-quick"
        role="dialog"
        aria-labelledby="cal-quick-title"
        on:submit=save
        on:keydown=move |ev| {
          if ev.key() == "Escape" {
            ev.stop_propagation();
            ctx.quick.set(None);
          }
        }
      >
        <header class="cal-quick-head">
          <h2 id="cal-quick-title" class="visually-hidden">{move || i18n.t(kind.get().title_key())}</h2>
          <div class="segmented" role="group" aria-label=move || i18n.t("calendar-quick-kind")>
            <SlidingIndicator />
            {QuickKind::ALL
              .into_iter()
              .map(|option| view! {
                <button type="button" aria-pressed=move || (kind.get() == option).to_string() on:click=move |_| kind.set(option)>
                  {move || i18n.t(option.label_key())}
                </button>
              })
              .collect_view()}
          </div>
          <button type="button" class="icon-btn" aria-label=move || i18n.t("close") title=move || i18n.t("close") on:click=move |_| ctx.quick.set(None)>
            <Icon name=IconName::Close />
          </button>
        </header>
        <label class="visually-hidden" for="cal-quick-name">{move || i18n.t("calendar-field-title")}</label>
        <input
          id="cal-quick-name"
          class="cal-quick-title"
          autofocus
          placeholder=move || i18n.t("calendar-quick-title-placeholder")
          aria-invalid=move || is_refused.get().then_some("true")
          aria-describedby=move || is_refused.get().then_some("cal-quick-name-error")
          prop:value=move || title.get()
          on:input=move |ev| {
            title.set(event_target_value(&ev));
            is_refused.set(false);
          }
        />
        <p class="field-error" id="cal-quick-name-error">{move || is_refused.get().then(|| i18n.t("calendar-error-title"))}</p>
        <div class="cal-quick-row">
          <Icon name=IconName::Clock />
          <span>
            {move || when.get()}
          </span>
        </div>
        {move || (kind.get() == QuickKind::Meeting).then(|| view! {
          <div class="cal-quick-row muted-text">
            <Icon name=IconName::Video />
            <span>{i18n.t("calendar-quick-meeting-hint")}</span>
          </div>
        })}
        <div class="cal-quick-row">
          <Icon name=IconName::Calendar />
          <label class="visually-hidden" for="cal-quick-calendar">{move || i18n.t("calendar-field-calendar")}</label>
          <CalendarSelect calendars=writable chosen=calendar id="cal-quick-calendar" />
        </div>
        <div class="modal-foot cal-quick-actions">
          <button type="button" class="btn" on:click=more>{move || i18n.t("calendar-more-options")}</button>
          <span class="grow"></span>
          <button type="submit" class="btn btn-primary" prop:disabled=move || pending.is_pending()>
            {move || i18n.t(if kind.get() == QuickKind::Meeting { "calendar-quick-continue" } else { "calendar-save" })}
          </button>
        </div>
      </form>
    </div>
  }
}

/// What the quick form makes: an event, a meeting (finished in the editor, which takes its
/// invitees) or a task due when the event would start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QuickKind {
  Event,
  Meeting,
  Task,
}

impl QuickKind {
  const ALL: [Self; 3] = [Self::Event, Self::Meeting, Self::Task];

  fn label_key(self) -> &'static str {
    match self {
      Self::Event => "calendar-kind-event",
      Self::Meeting => "calendar-kind-meeting",
      Self::Task => "calendar-kind-task",
    }
  }

  fn title_key(self) -> &'static str {
    match self {
      Self::Event => "calendar-new-event",
      Self::Meeting => "calendar-new-meeting",
      Self::Task => "calendar-new-task",
    }
  }
}

/// A select of calendars, each named as the calendar list names it.
#[component]
pub fn CalendarSelect(
  calendars: Memo<Vec<teamcraft_client_api::calendar::view::CalendarView>>,
  chosen: RwSignal<Option<CalendarId>>,
  id: &'static str,
  #[prop(optional)] is_disabled: bool,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  view! {
    <select
      id=id
      class="input"
      prop:disabled=is_disabled
      on:change=move |ev| chosen.set(event_target_value(&ev).parse().ok())
    >
      {move || {
        calendars
          .get()
          .into_iter()
          .map(|calendar| {
            let id = calendar.id;
            let name = calendar_label(state, i18n, &calendar);
            view! { <option value=id.to_string() selected=move || chosen.get() == Some(id)>{name}</option> }
          })
          .collect_view()
      }}
    </select>
  }
}
