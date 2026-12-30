//! The calendar area (docs/calendar.md §10.1): its header (Today, back and on, the shown range as a
//! date picker, the view menu, joining by link, Meet now and New meeting with New event and New
//! task), the day, work week, week, month and agenda views, the Tasks panel and the editor.
//!
//! Everything shown comes from the core's reads (`calendars`, `calendar_range` with its layout,
//! `calendar_tasks`, `calendar_entry`), which are local and re-read when the backend changes; every
//! change is a queued [`CalendarCommand`]. Date arithmetic is the client model's
//! (`calendar::screen`), the layout of events the core's: this file only draws.

use jiff::civil::{Date, Weekday};
use jiff::tz::TimeZone;
use leptos::html;
use leptos::prelude::*;
use teamcraft_client_api::calendar::colleagues::{self, ColleagueCalendars, ColleaguesQuery};
use teamcraft_client_api::calendar::screen::{
  CalendarViewKind, ShownDays, day_at, day_start_ms, zone_or_utc,
};
use teamcraft_client_api::calendar::settings::CalendarSettings;
use teamcraft_client_api::calendar::view::{
  AuthorMark, CalendarCommand, CalendarRange, CalendarScope, CalendarView, ConflictNotice, EntryDraft,
  EntryKindView, EntryRef, OccurrenceView, RangeLayout, RangeQuery, WriteState,
};
use teamcraft_proto::CalendarId;
use wasm_bindgen::JsCast;

use crate::calendar_nav::CalendarNav;
use crate::channel_access::is_guest;
use crate::clock::{CalendarLabel, format_calendar, format_time, local_time_zone, now_ms};
use crate::components::calendar_colleagues::ColleaguesNoticeLine;
use crate::components::calendar_editor::CalendarEditor;
use crate::components::calendar_grid::TimeGrid;
use crate::components::calendar_invitation::InvitationDialog;
use crate::components::calendar_month::{AgendaList, MonthGrid, QuickCreateCard, TasksPanel};
use crate::components::calendar_peek::{PeekCard, PeekState};
use crate::components::compact_back::CompactBack;
use crate::components::icons::{Icon, IconName};
use crate::components::link_menu::{focus_first_item_when_open, menu_keydown};
use crate::components::meetings_view::start_meeting_now;
use crate::components::sheet::{PopoverBackdrop, Sheet};
use crate::i18n::{I18n, use_i18n};
use crate::meetings::MeetingsHub;
use crate::reactive::use_interval_while_visible;
use crate::route::Route;
use crate::settings::{load_json, store_json};
use crate::state::{AppState, Overlay, use_app_state};

/// Where this device remembers its calendar view (a phone and a desktop want different ones).
const VIEW_KEY: &str = "teamcraft.calendar.view";
/// The now line and the join buttons move once a minute while the calendar is seen.
const NOW_TICK_MS: u64 = 60_000;
/// Event chips a month cell shows before "+n more".
const MONTH_LANES: u16 = 3;

/// The calendar area's state, shared by its parts.
#[derive(Clone, Copy)]
pub struct CalendarCtx {
  pub kind: RwSignal<CalendarViewKind>,
  /// A day of the range shown; the view decides the range around it.
  pub anchor: RwSignal<Date>,
  pub editor: RwSignal<Option<EditorOpen>>,
  /// The short form after a drag or a double click on empty time.
  pub quick: RwSignal<Option<EntryDraft>>,
  pub is_tasks_open: RwSignal<bool>,
  /// The clock, ticking while the area is seen.
  pub now: RwSignal<i64>,
  /// The device's time zone (IANA), in which the views show days.
  pub zone_name: StoredValue<Option<String>>,
  pub settings: Memo<CalendarSettings>,
  pub calendars: Memo<Vec<CalendarView>>,
  /// Colleagues' calendars opened next to the user's, over the days shown (§6.3).
  pub colleagues: Memo<ColleagueCalendars>,
  /// The meetings the user sees, for joining one straight from an entry.
  pub maybe_hub: Option<MeetingsHub>,
  /// The details card shown while the pointer rests on an entry or it has the focus.
  pub peek: PeekState,
}

/// What the editor opens with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditorOpen {
  /// A new entry: an event, a meeting (online meeting on) or a task.
  New {
    draft: Box<EntryDraft>,
    maybe_calendar: Option<CalendarId>,
    is_meeting: bool,
  },
  /// A saved entry or one occurrence of it.
  Existing { entry: EntryRef },
  /// A meeting the user is invited to that has no entry of theirs: answered, not edited
  /// (docs/calendar.md §6.1).
  Invitation { occurrence: Box<OccurrenceView> },
}

impl CalendarCtx {
  pub fn zone(&self) -> TimeZone {
    self.zone_name.with_value(|name| zone_or_utc(name.as_deref()))
  }

  pub fn today(&self) -> Date {
    day_at(self.now.get(), &self.zone())
  }

  pub fn first_day(&self, i18n: I18n) -> Weekday {
    self
      .settings
      .with(|settings| settings.first_day_of_week(i18n.locale().tag()))
  }

  /// Opens the editor (the app's overlay, drawn by this area).
  pub fn open_editor(&self, state: AppState, open: EditorOpen) {
    self.peek.hide();
    self.quick.set(None);
    self.editor.set(Some(open));
    state.overlay.set(Overlay::CalendarEditor);
  }

  /// Opens what the user clicked: an invitation's answers, else the editor.
  pub fn open_occurrence(&self, state: AppState, occurrence: &OccurrenceView) {
    let open = match occurrence.maybe_invitation {
      Some(_) => EditorOpen::Invitation {
        occurrence: Box::new(occurrence.clone()),
      },
      None => EditorOpen::Existing {
        entry: occurrence.entry.clone(),
      },
    };
    self.open_editor(state, open);
  }

  /// The calendar a new entry goes into: the default one, else the first the user may write to.
  pub fn default_calendar(&self) -> Option<CalendarId> {
    self.calendars.with(|calendars| {
      let writable = || {
        calendars
          .iter()
          .filter(|calendar| calendar.can_write && !calendar.is_archived && !calendar.is_waiting_for_access)
      };
      writable()
        .find(|calendar| calendar.is_default)
        .or_else(|| writable().next())
        .map(|calendar| calendar.id)
    })
  }

  pub fn calendar(&self, id: CalendarId) -> Option<CalendarView> {
    self
      .calendars
      .with(|calendars| calendars.iter().find(|calendar| calendar.id == id).cloned())
  }

  /// An occurrence's colour: its own, else its calendar's.
  pub fn color_of(&self, occurrence: &OccurrenceView) -> String {
    occurrence
      .maybe_color
      .as_deref()
      .filter(|color| is_hex_color(color))
      .map(str::to_owned)
      .unwrap_or_else(|| self.calendar_color(occurrence.entry.calendar_id))
  }

  pub fn calendar_color(&self, id: CalendarId) -> String {
    let settings = self.settings;
    match self.calendar(id) {
      Some(calendar) => settings.with(|settings| calendar_color(&calendar, settings)),
      None => generated_color(id),
    }
  }

  /// Joins an entry's meeting: its call, or the Meetings page when this device doesn't know the
  /// meeting yet.
  pub fn join_meeting(&self, state: AppState, i18n: I18n, meeting: teamcraft_proto::MeetingId) {
    self.peek.hide();
    let maybe_conversation = self.maybe_hub.and_then(|hub| {
      hub.meetings.with_untracked(|meetings| {
        meetings
          .iter()
          .find(|candidate| candidate.id == meeting)
          .map(|candidate| candidate.conversation_id)
      })
    });
    match maybe_conversation {
      Some(conversation) => crate::components::meetings_view::join_meeting(state, i18n, conversation),
      None => state.open_meetings(),
    }
  }

  /// The name of a calendar for labels: the default one's word, a team calendar with its space.
  pub fn calendar_label(&self, state: AppState, i18n: I18n, id: CalendarId) -> String {
    self
      .calendar(id)
      .map(|calendar| calendar_label(state, i18n, &calendar))
      .unwrap_or_default()
  }
}

#[component]
pub fn CalendarArea() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let zone_name = local_time_zone();
  let zone = zone_or_utc(zone_name.as_deref());
  let now = RwSignal::new(now_ms());
  // Shared with the small month in the sidebar's place; each visit starts today, in the view this
  // device used last.
  let nav = CalendarNav::current();
  let kind = nav.kind;
  let anchor = nav.anchor;
  kind.set(load_json::<CalendarViewKind>(VIEW_KEY).unwrap_or_else(|| {
    if state.is_compact() {
      CalendarViewKind::Agenda
    } else {
      CalendarViewKind::WorkWeek
    }
  }));
  anchor.set(day_at(now.get_untracked(), &zone));
  let settings = Memo::new(move |_| state.read(|backend| backend.personal_calendar_settings()));
  let shown = Memo::new(move |_| {
    let first_day = settings.with(|settings| settings.first_day_of_week(i18n.locale().tag()));
    let work_days = settings.with(CalendarSettings::work_days);
    kind.get().shown_days(anchor.get(), first_day, &work_days)
  });
  let zone_name = StoredValue::new(zone_name);
  // Colleagues' calendars (docs/calendar.md §6.3): read again when the range or the backend moves.
  let colleagues = Memo::new(move |_| {
    if !matches!(
      kind.get(),
      CalendarViewKind::Day | CalendarViewKind::WorkWeek | CalendarViewKind::Week | CalendarViewKind::Month
    ) {
      return ColleagueCalendars::default();
    }
    let (from_ms, to_ms) = shown.with(|shown| shown.range_ms(&zone_or_utc(zone_name.get_value().as_deref())));
    let query = ColleaguesQuery {
      from_ms,
      to_ms,
      maybe_zone: zone_name.get_value(),
    };
    state.read(|backend| colleagues::of_backend(backend, &query))
  });
  let ctx = CalendarCtx {
    kind,
    anchor,
    editor: RwSignal::new(None),
    quick: RwSignal::new(None),
    is_tasks_open: RwSignal::new(false),
    now,
    zone_name,
    settings,
    calendars: Memo::new(move |_| state.read(|backend| backend.calendars())),
    colleagues,
    maybe_hub: use_context::<MeetingsHub>(),
    peek: PeekState::new(),
  };
  provide_context(ctx);
  use_interval_while_visible(NOW_TICK_MS, move || now.set(now_ms()));
  // The editor goes when its overlay does (Escape, the backdrop, another overlay).
  Effect::new(move |_| {
    if state.overlay.get() != Overlay::CalendarEditor && ctx.editor.with_untracked(Option::is_some) {
      ctx.editor.set(None);
    }
  });
  // "Schedule a meeting" from the Meetings page: the editor for a new meeting.
  Effect::new(move |_| {
    if state.calendar_new_meeting.get() {
      state.calendar_new_meeting.set(false);
      open_new(state, ctx, EntryKindView::Event, true);
    }
  });
  // A reminder's "Open" names an entry.
  Effect::new(move |_| {
    if let Some(entry) = state.calendar_focus.get() {
      state.calendar_focus.set(None);
      ctx.open_editor(state, EditorOpen::Existing { entry });
    }
  });

  let range = Memo::new(move |_| {
    let kind = ctx.kind.get();
    let query = range_query(&shown.get(), kind, &ctx);
    state.read(|backend| backend.calendar_range(&query))
  });
  // The view keys work wherever the focus is while the calendar is shown (after a click on the
  // rail it is still there), except while typing or with a dialog open.
  let keys = window_event_listener(leptos::ev::keydown, move |ev| area_keydown(&ev, state, ctx));
  on_cleanup(move || keys.remove());

  view! {
    <section class="calendar-view page-view" aria-label=move || i18n.t("calendar-title")>
      <CalendarHeader shown=shown />
      <ConflictNotices />
      <ColleaguesNoticeLine colleagues=colleagues />
      <div class="cal-body" class:has-tasks=move || ctx.is_tasks_open.get()>
        <div class="cal-main">
          {move || match ctx.kind.get() {
            CalendarViewKind::Day | CalendarViewKind::WorkWeek | CalendarViewKind::Week => {
              view! { <TimeGrid shown=shown range=range /> }.into_any()
            },
            CalendarViewKind::Month => view! { <MonthGrid shown=shown range=range /> }.into_any(),
            CalendarViewKind::Agenda => view! { <AgendaList shown=shown range=range /> }.into_any(),
          }}
          {move || range.with(|range| range.is_loading_older).then(|| view! {
            <p class="cal-loading muted-text small" role="status">{move || i18n.t("calendar-loading-older")}</p>
          })}
        </div>
        <Show when=move || ctx.is_tasks_open.get() fallback=|| ()>
          <TasksPanel />
        </Show>
      </div>
      {move || ctx.quick.get().map(|draft| view! { <QuickCreateCard draft=draft /> })}
      <PeekCard />
      {move || {
        (state.overlay.get() == Overlay::CalendarEditor)
          .then(|| ctx.editor.get())
          .flatten()
          .map(|open| match open {
            EditorOpen::Invitation { occurrence } => view! { <InvitationDialog occurrence=*occurrence /> }.into_any(),
            open => view! { <CalendarEditor open=open /> }.into_any(),
          })
      }}
    </section>
  }
}

/// The core's query for the days shown.
fn range_query(shown: &ShownDays, kind: CalendarViewKind, ctx: &CalendarCtx) -> RangeQuery {
  let (from_ms, to_ms) = shown.range_ms(&ctx.zone());
  RangeQuery {
    from_ms,
    to_ms,
    maybe_zone: ctx.zone_name.get_value(),
    // The language e-mail reminders are written in (docs/calendar.md §8.2).
    maybe_language: use_context::<I18n>().map(|i18n| i18n.locale().tag().to_owned()),
    layout: match kind {
      CalendarViewKind::Day | CalendarViewKind::WorkWeek | CalendarViewKind::Week => RangeLayout::Days,
      CalendarViewKind::Month => RangeLayout::Month {
        max_lanes: MONTH_LANES,
      },
      CalendarViewKind::Agenda => RangeLayout::Agenda,
    },
    calendars: Vec::new(),
  }
}

/// The area's keys (docs/calendar.md §10.1): `1` to `5` switch the view, `T` goes to today, `N`
/// makes a new event. Not while typing, and not with modifier keys (the app's shortcuts).
fn area_keydown(ev: &web_sys::KeyboardEvent, state: AppState, ctx: CalendarCtx) {
  if ev.default_prevented()
    || ev.ctrl_key()
    || ev.meta_key()
    || ev.alt_key()
    || is_typing(ev)
    || state.overlay.get_untracked() != Overlay::None
  {
    return;
  }
  let key = ev.key();
  if let Some(kind) = CalendarViewKind::from_key(&key) {
    ev.prevent_default();
    set_view(ctx, kind);
    return;
  }
  match key.as_str() {
    "t" | "T" => {
      ev.prevent_default();
      ctx.anchor.set(ctx.today());
    },
    "n" | "N" => {
      ev.prevent_default();
      open_new(state, ctx, EntryKindView::Event, false);
    },
    _ => {},
  }
}

fn is_typing(ev: &web_sys::KeyboardEvent) -> bool {
  ev.target()
    .and_then(|target| target.dyn_into::<web_sys::HtmlElement>().ok())
    .is_some_and(|element| {
      matches!(element.tag_name().as_str(), "INPUT" | "TEXTAREA" | "SELECT") || element.is_content_editable()
    })
}

/// Switches the view and remembers it on this device.
pub fn set_view(ctx: CalendarCtx, kind: CalendarViewKind) {
  ctx.kind.set(kind);
  store_json(VIEW_KEY, &kind);
}

/// Opens the editor for a new entry starting at the next half hour.
pub fn open_new(state: AppState, ctx: CalendarCtx, kind: EntryKindView, is_meeting: bool) {
  let zone = ctx.zone();
  let settings = ctx.settings.get_untracked();
  let start = teamcraft_client_api::calendar::screen::suggested_start(now_ms(), &zone);
  let draft =
    teamcraft_client_api::calendar::screen::new_draft(kind, start, ctx.zone_name.get_value(), &settings);
  ctx.open_editor(
    state,
    EditorOpen::New {
      draft: Box::new(draft),
      maybe_calendar: ctx.default_calendar(),
      is_meeting,
    },
  );
}

// ---- Header ----------------------------------------------------------------------------------------

#[component]
fn CalendarHeader(shown: Memo<ShownDays>) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let title =
    Memo::new(move |_| range_title(&shown.get(), ctx.kind.get(), ctx, i18n, CalendarLabel::MonthDay));
  // Where the header is short of room the months are abbreviated, and where it is tight the range
  // is all digits ("30.11.–4.12.26"), instead of the range being cut off.
  let short_title = Memo::new(move |_| {
    range_title(
      &shown.get(),
      ctx.kind.get(),
      ctx,
      i18n,
      CalendarLabel::MonthDayShort,
    )
  });
  let tiny_title = Memo::new(move |_| numeric_range_title(&shown.get(), ctx.kind.get(), ctx, i18n));
  let step = move |is_forward: bool| {
    ctx
      .anchor
      .update(|anchor| *anchor = ctx.kind.get_untracked().step(*anchor, is_forward))
  };
  let (back_key, on_key) = match_step_keys();
  let can_meet = !is_guest(state);
  let is_compact = Memo::new(move |_| state.layout.get().is_compact());
  let steps = move || {
    view! {
      <button type="button" class="icon-btn" aria-label=move || i18n.t(back_key) title=move || i18n.t(back_key) on:click=move |_| step(false)>
        <Icon name=IconName::ChevronLeft />
      </button>
      <button type="button" class="icon-btn" aria-label=move || i18n.t(on_key) title=move || i18n.t(on_key) on:click=move |_| step(true)>
        <Icon name=IconName::ChevronRight />
      </button>
    }
  };
  // A phone has one row: the range, its arrows, a new event, and everything else in the menu.
  let compact = move || {
    view! {
      <div class="cal-nav">
        <RangePicker title=title short_title=short_title tiny_title=tiny_title />
      </div>
      <span class="grow"></span>
      <div class="cal-actions">
        {steps()}
        <NewEventButton />
        <CompactMenu can_meet=can_meet />
      </div>
    }
  };
  let wide = move || {
    view! {
      <div class="cal-nav">
        <button type="button" class="btn" on:click=move |_| ctx.anchor.set(ctx.today()) title=move || i18n.t("calendar-today-tip")>
          {move || i18n.t("calendar-today")}
        </button>
        {steps()}
        <RangePicker title=title short_title=short_title tiny_title=tiny_title />
      </div>
      <span class="grow"></span>
      <div class="cal-actions">
        <ViewMenu />
        <button
          type="button"
          class="btn"
          aria-pressed=move || ctx.is_tasks_open.get().to_string()
          title=move || i18n.t("calendar-tasks")
          on:click=move |_| ctx.is_tasks_open.update(|open| *open = !*open)
        >
          <Icon name=IconName::List />
          <span class="cal-label-wide">{move || i18n.t("calendar-tasks")}</span>
        </button>
        <Show when=move || can_meet fallback=|| ()>
          <JoinByLink />
          <MeetNow />
        </Show>
        <NewMenu />
      </div>
    }
  };
  view! {
    <header class="panel-header cal-header">
      <CompactBack />
      {move || if is_compact.get() { compact().into_any() } else { wide().into_any() }}
    </header>
  }
}

/// What the header of a phone has no room for: today, the views, tasks and the ways to meet.
#[component]
fn CompactMenu(can_meet: bool) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let is_open = RwSignal::new(false);
  let is_join_open = RwSignal::new(false);
  let is_starting = RwSignal::new(false);
  let trigger = NodeRef::<html::Button>::new();
  let menu = NodeRef::<html::Div>::new();
  let maybe_hub = use_context::<MeetingsHub>().filter(|_| can_meet);
  let can_write = Memo::new(move |_| ctx.default_calendar().is_some());
  let label = Signal::derive(move || i18n.t("calendar-more-options"));
  let close = move || {
    is_open.set(false);
    if let Some(trigger) = trigger.get_untracked() {
      drop(trigger.focus());
    }
  };
  let item = move |icon: IconName, key: &'static str, run: Callback<()>| {
    view! {
      <button
        type="button"
        class="menu-item"
        role="menuitem"
        on:click=move |_| {
          close();
          run.run(());
        }
      >
        <Icon name=icon />
        <span class="menu-label">{move || i18n.t(key)}</span>
      </button>
    }
  };
  let new_entry = move |kind: EntryKindView, is_meeting: bool| {
    Callback::new(move |()| open_new(state, ctx, kind, is_meeting))
  };
  let items = move || {
    view! {
      {item(IconName::Clock, "calendar-today", Callback::new(move |()| ctx.anchor.set(ctx.today())))}
      <div class="menu-sep" role="separator"></div>
      <ViewItems on_choice=Callback::new(move |()| close()) />
      <div class="menu-sep" role="separator"></div>
      {move || can_write.get().then(|| view! {
        {maybe_hub.is_some().then(|| item(IconName::Video, "calendar-new-meeting", new_entry(EntryKindView::Event, true)))}
        {item(IconName::Plus, "calendar-new-task", new_entry(EntryKindView::Task, false))}
      })}
      {maybe_hub.map(|hub| item(
        IconName::Video,
        "meetings-start-now",
        Callback::new(move |()| {
          if !is_starting.get_untracked() {
            start_meeting_now(state, hub, None, is_starting);
          }
        }),
      ))}
      {can_meet.then(|| item(IconName::Link, "calendar-join-link", Callback::new(move |()| is_join_open.set(true))))}
      <button
        type="button"
        class="menu-item"
        role="menuitemcheckbox"
        aria-checked=move || ctx.is_tasks_open.get().to_string()
        on:click=move |_| {
          close();
          ctx.is_tasks_open.update(|open| *open = !*open);
        }
      >
        <Icon name=IconName::List />
        <span class="menu-label">{move || i18n.t("calendar-tasks")}</span>
        <span class="menu-check">{move || ctx.is_tasks_open.get().then(|| view! { <Icon name=IconName::Check /> })}</span>
      </button>
    }
  };
  view! {
    <button
      type="button"
      class="icon-btn"
      node_ref=trigger
      aria-haspopup="menu"
      aria-expanded=move || is_open.get().to_string()
      aria-label=label
      title=label
      on:click=move |_| is_open.update(|open| *open = !*open)
    >
      <Icon name=IconName::More />
    </button>
    <Show when=move || is_open.get() fallback=|| ()>
      <Sheet
        role="menu"
        label=label
        on_close=Callback::new(move |()| is_open.set(false))
        node_ref=menu
        on_keydown=Callback::new(move |ev| menu_keydown(ev, menu, is_open, trigger))
      >
        {items()}
      </Sheet>
    </Show>
    <Show when=move || is_join_open.get() fallback=|| ()>
      <Sheet
        class="cal-join-popover"
        label=Signal::derive(move || i18n.t("calendar-join-link"))
        on_close=Callback::new(move |()| is_join_open.set(false))
      >
        <JoinForm is_open=is_join_open />
      </Sheet>
    </Show>
  }
}

fn match_step_keys() -> (&'static str, &'static str) {
  ("calendar-previous", "calendar-next")
}

/// "30 November – 4 December 2026", "December 2026" or "Thursday, 3 December 2026".
fn range_title(
  shown: &ShownDays,
  kind: CalendarViewKind,
  ctx: CalendarCtx,
  i18n: I18n,
  day_label: CalendarLabel,
) -> String {
  let zone = ctx.zone();
  let locale = i18n.locale().tag();
  let at = |day: Date| day_start_ms(day, &zone);
  match kind {
    CalendarViewKind::Day => format_calendar(at(shown.first), CalendarLabel::FullDay, locale),
    CalendarViewKind::Month => {
      let anchor = ctx.anchor.get();
      format_calendar(at(anchor.first_of_month()), CalendarLabel::Month, locale)
    },
    CalendarViewKind::WorkWeek | CalendarViewKind::Week | CalendarViewKind::Agenda => {
      let last = shown.last();
      i18n.t_with(
        "calendar-range",
        &[
          ("from", &format_calendar(at(shown.first), day_label, locale)),
          ("to", &format_calendar(at(last), day_label, locale)),
          ("year", &last.year().to_string()),
        ],
      )
    },
  }
}

/// The shown range in digits: "30.11.–4.12.26", "3.12.26" (a day) or the month as it is.
fn numeric_range_title(shown: &ShownDays, kind: CalendarViewKind, ctx: CalendarCtx, i18n: I18n) -> String {
  let zone = ctx.zone();
  let locale = i18n.locale().tag();
  let at = |day: Date| day_start_ms(day, &zone);
  match kind {
    CalendarViewKind::Day => format_calendar(at(shown.first), CalendarLabel::NumericDate, locale),
    CalendarViewKind::Month => format_calendar(
      at(ctx.anchor.get().first_of_month()),
      CalendarLabel::MonthShort,
      locale,
    ),
    CalendarViewKind::WorkWeek | CalendarViewKind::Week | CalendarViewKind::Agenda => format!(
      "{}\u{2013}{}",
      format_calendar(at(shown.first), CalendarLabel::NumericDay, locale),
      format_calendar(at(shown.last()), CalendarLabel::NumericDate, locale)
    ),
  }
}

/// The shown range as a button that opens a date picker.
#[component]
fn RangePicker(title: Memo<String>, short_title: Memo<String>, tiny_title: Memo<String>) -> impl IntoView {
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let is_open = RwSignal::new(false);
  let popover = NodeRef::<html::Div>::new();
  let input = NodeRef::<html::Input>::new();
  Effect::new(move |_| {
    if is_open.get()
      && let Some(input) = input.get()
    {
      drop(input.focus());
    }
  });
  view! {
    <div class="menu-anchor">
      <button
        type="button"
        class="cal-range-btn"
        aria-haspopup="dialog"
        aria-expanded=move || is_open.get().to_string()
        title=move || i18n.t("calendar-pick-date")
        on:click=move |_| is_open.update(|open| *open = !*open)
      >
        <h1 class="cal-range" aria-live="polite">
          <span class="cal-range-long">{move || title.get()}</span>
          <span class="cal-range-short">{move || short_title.get()}</span>
          <span class="cal-range-tiny">{move || tiny_title.get()}</span>
        </h1>
        <Icon name=IconName::ChevronDown />
      </button>
      <Show when=move || is_open.get() fallback=|| ()>
        <PopoverBackdrop on_close=Callback::new(move |()| is_open.set(false)) popover=popover />
        <div
          class="popover cal-date-popover"
          role="dialog"
          aria-label=move || i18n.t("calendar-pick-date")
          node_ref=popover
          on:keydown=move |ev| {
            if ev.key() == "Escape" {
              ev.stop_propagation();
              is_open.set(false);
            }
          }
        >
          <label class="field">
            <span>{move || i18n.t("calendar-go-to")}</span>
            <input
              class="input"
              type="date"
              node_ref=input
              prop:value=move || teamcraft_client_api::calendar::screen::format_day(ctx.anchor.get())
              on:change=move |ev| {
                if let Some(day) = teamcraft_client_api::calendar::screen::parse_day(&event_target_value(&ev)) {
                  ctx.anchor.set(day);
                  is_open.set(false);
                }
              }
            />
          </label>
        </div>
      </Show>
    </div>
  }
}

/// The view menu: names the current view, opens Day, Work week, Week, Month and Agenda with a
/// check mark at the current one (docs/calendar.md §10.1).
#[component]
fn ViewMenu() -> impl IntoView {
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let is_open = RwSignal::new(false);
  let trigger = NodeRef::<html::Button>::new();
  let menu = NodeRef::<html::Div>::new();
  focus_first_item_when_open(is_open, menu);
  view! {
    <div class="menu-anchor">
      <button
        type="button"
        class="btn cal-view-btn"
        node_ref=trigger
        aria-haspopup="menu"
        aria-expanded=move || is_open.get().to_string()
        title=move || i18n.t("calendar-view-tip")
        on:click=move |_| is_open.update(|open| *open = !*open)
      >
        {move || view! { <Icon name=view_icon(ctx.kind.get()) /> }}
        <span class="cal-view-name">{move || i18n.t(view_key(ctx.kind.get()))}</span>
        <Icon name=IconName::ChevronDown />
      </button>
      <Show when=move || is_open.get() fallback=|| ()>
        <PopoverBackdrop on_close=Callback::new(move |()| is_open.set(false)) popover=menu />
        <div
          class="popover menu-popover align-end"
          role="menu"
          node_ref=menu
          aria-label=move || i18n.t("calendar-view-tip")
          on:keydown=move |ev| menu_keydown(ev, menu, is_open, trigger)
        >
          <ViewItems on_choice=Callback::new(move |()| {
            is_open.set(false);
            if let Some(trigger) = trigger.get_untracked() {
              drop(trigger.focus());
            }
          }) />
        </div>
      </Show>
    </div>
  }
}

/// The views as menu entries, with a check mark at the current one.
#[component]
fn ViewItems(on_choice: Callback<()>) -> impl IntoView {
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  view! {
    {CalendarViewKind::ALL
      .into_iter()
      .enumerate()
      .map(|(index, kind)| {
        let is_current = move || ctx.kind.get() == kind;
        view! {
          <button
            type="button"
            class="menu-item"
            role="menuitemradio"
            aria-checked=move || is_current().to_string()
            aria-keyshortcuts=(index + 1).to_string()
            on:click=move |_| {
              set_view(ctx, kind);
              on_choice.run(());
            }
          >
            <span class="menu-check">{move || is_current().then(|| view! { <Icon name=IconName::Check /> })}</span>
            <Icon name=view_icon(kind) />
            <span class="menu-label">{move || i18n.t(view_key(kind))}</span>
            <kbd class="menu-key">{(index + 1).to_string()}</kbd>
          </button>
        }
      })
      .collect_view()}
  }
}

pub fn view_key(kind: CalendarViewKind) -> &'static str {
  match kind {
    CalendarViewKind::Day => "calendar-view-day",
    CalendarViewKind::WorkWeek => "calendar-view-work-week",
    CalendarViewKind::Week => "calendar-view-week",
    CalendarViewKind::Month => "calendar-view-month",
    CalendarViewKind::Agenda => "calendar-view-agenda",
  }
}

fn view_icon(kind: CalendarViewKind) -> IconName {
  match kind {
    CalendarViewKind::Day => IconName::Clock,
    CalendarViewKind::WorkWeek | CalendarViewKind::Week => IconName::Calendar,
    CalendarViewKind::Month => IconName::Grid,
    CalendarViewKind::Agenda => IconName::List,
  }
}

/// "Join with a link or code": a meeting link pasted here goes the way of every meeting link.
#[component]
fn JoinByLink() -> impl IntoView {
  let i18n = use_i18n();
  let is_open = RwSignal::new(false);
  let popover = NodeRef::<html::Div>::new();
  view! {
    <div class="menu-anchor">
      <button
        type="button"
        class="btn"
        aria-haspopup="dialog"
        aria-expanded=move || is_open.get().to_string()
        title=move || i18n.t("calendar-join-link")
        on:click=move |_| is_open.update(|open| *open = !*open)
      >
        <Icon name=IconName::Link />
        <span class="cal-label-wide">{move || i18n.t("calendar-join-link")}</span>
      </button>
      <Show when=move || is_open.get() fallback=|| ()>
        <PopoverBackdrop on_close=Callback::new(move |()| is_open.set(false)) popover=popover />
        <div class="popover cal-join-popover align-end" role="dialog" aria-label=move || i18n.t("calendar-join-link") node_ref=popover>
          <JoinForm is_open=is_open />
        </div>
      </Show>
    </div>
  }
}

/// The field for the link or code; closes what it stands in once it goes there.
#[component]
fn JoinForm(is_open: RwSignal<bool>) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let text = RwSignal::new(String::new());
  let is_refused = RwSignal::new(false);
  let submit = move |ev: leptos::ev::SubmitEvent| {
    ev.prevent_default();
    match meeting_route(&text.get_untracked()) {
      Some(route) => {
        is_open.set(false);
        state.follow_route(route);
      },
      None => is_refused.set(true),
    }
  };
  view! {
    <form class="field" on:submit=submit>
      <label for="cal-join-input">{move || i18n.t("calendar-join-label")}</label>
      <input
        id="cal-join-input"
        class="input"
        data-autofocus
        autocomplete="off"
        aria-invalid=move || is_refused.get().then_some("true")
        aria-describedby=move || is_refused.get().then_some("cal-join-input-error")
        prop:value=move || text.get()
        on:input=move |ev| {
          text.set(event_target_value(&ev));
          is_refused.set(false);
        }
      />
      <p class="field-error" id="cal-join-input-error">{move || is_refused.get().then(|| i18n.t("calendar-join-invalid"))}</p>
      <button type="submit" class="btn btn-primary">{move || i18n.t("meetings-join")}</button>
    </form>
  }
}

/// The meeting a pasted link or code names: a meeting link of this server (`…/meeting/{token}`) or
/// the bare token or ID.
pub fn meeting_route(text: &str) -> Option<Route> {
  let text = text.trim();
  let path = match text.find("/meeting/") {
    Some(at) => text[at..].split(['?', '#']).next().unwrap_or_default().to_owned(),
    None => format!("/meeting/{text}"),
  };
  match Route::parse(&path)? {
    route @ Route::Meeting(_) => Some(route),
    _ => None,
  }
}

#[component]
fn MeetNow() -> impl IntoView {
  let i18n = use_i18n();
  let state = use_app_state();
  let is_starting = RwSignal::new(false);
  let maybe_hub = use_context::<MeetingsHub>();
  view! {
    {maybe_hub.map(|hub| view! {
      <button
        type="button"
        class="btn"
        title=move || i18n.t("meetings-start-now-hint")
        prop:disabled=move || is_starting.get()
        on:click=move |_| start_meeting_now(state, hub, None, is_starting)
      >
        <Icon name=IconName::Video />
        <span class="cal-label-wide">{move || i18n.t("meetings-start-now")}</span>
      </button>
    })}
  }
}

/// New event as a single button; a phone has the other kinds in its menu.
#[component]
fn NewEventButton() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let can_write = Memo::new(move |_| ctx.default_calendar().is_some());
  view! {
    <button
      type="button"
      class="btn btn-primary cal-new-icon"
      aria-label=move || i18n.t("calendar-new-event")
      title=move || i18n.t("calendar-new-event")
      prop:disabled=move || !can_write.get()
      on:click=move |_| open_new(state, ctx, EntryKindView::Event, false)
    >
      <Icon name=IconName::Plus />
    </button>
  }
}

/// The primary New meeting, with a menu next to it for New event and New task.
#[component]
fn NewMenu() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let is_open = RwSignal::new(false);
  let trigger = NodeRef::<html::Button>::new();
  let menu = NodeRef::<html::Div>::new();
  let can_meet = !is_guest(state) && use_context::<MeetingsHub>().is_some();
  let can_write = Memo::new(move |_| ctx.default_calendar().is_some());
  focus_first_item_when_open(is_open, menu);
  let item = move |icon: IconName, key: &'static str, kind: EntryKindView, is_meeting: bool| {
    view! {
      <button
        type="button"
        class="menu-item"
        role="menuitem"
        on:click=move |_| {
          is_open.set(false);
          open_new(state, ctx, kind, is_meeting);
        }
      >
        <Icon name=icon />
        <span class="menu-label">{move || i18n.t(key)}</span>
      </button>
    }
  };
  view! {
    <div class="menu-anchor cal-new">
      <button
        type="button"
        class="btn btn-primary cal-new-main"
        title=move || i18n.t("calendar-new-event")
        prop:disabled=move || !can_write.get()
        on:click=move |_| open_new(state, ctx, EntryKindView::Event, false)
      >
        <Icon name=IconName::Plus />
        <span class="cal-new-label">{move || i18n.t("calendar-new-event")}</span>
      </button>
      <button
        type="button"
        class="btn btn-primary cal-new-more"
        node_ref=trigger
        aria-haspopup="menu"
        aria-expanded=move || is_open.get().to_string()
        aria-label=move || i18n.t("calendar-new-more")
        title=move || i18n.t("calendar-new-more")
        prop:disabled=move || !can_write.get()
        on:click=move |_| is_open.update(|open| *open = !*open)
      >
        <Icon name=IconName::ChevronDown />
      </button>
      <Show when=move || is_open.get() fallback=|| ()>
        <PopoverBackdrop on_close=Callback::new(move |()| is_open.set(false)) popover=menu />
        <div
          class="popover menu-popover align-end"
          role="menu"
          node_ref=menu
          aria-label=move || i18n.t("calendar-new-more")
          on:keydown=move |ev| menu_keydown(ev, menu, is_open, trigger)
        >
          // A calendar is a planner first: the primary button makes an appointment, a meeting (call,
          // chat, invitations) is one choice away here and one switch away in the editor.
          {can_meet.then(|| item(IconName::Video, "calendar-new-meeting", EntryKindView::Event, true))}
          {item(IconName::List, "calendar-new-task", EntryKindView::Task, false)}
        </div>
      </Show>
    </div>
  }
}

// ---- Conflicts -------------------------------------------------------------------------------------

/// "Changed by someone else while you edited" (docs/calendar.md §11): the core merged two edits and
/// says once which fields of the user's went.
#[component]
fn ConflictNotices() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let notices = Memo::new(move |_| state.read(|backend| backend.calendar_conflicts()));
  view! {
    <For each=move || notices.get() key=|notice| notice.id let:notice>
      {
        let ConflictNotice { id, entry, title, fields, .. } = notice;
        let fields = fields.into_iter().map(|field| field_label(i18n, &field)).collect::<Vec<_>>().join(", ");
        view! {
          <div class="cal-conflict" role="status">
            <Icon name=IconName::Alert />
            <p class="grow">
              {move || i18n.t_with("calendar-conflict", &[("title", &title), ("fields", &fields)])}
            </p>
            <button type="button" class="btn btn-small" on:click=move |_| ctx.open_editor(state, EditorOpen::Existing { entry: entry.clone() })>
              {move || i18n.t("calendar-open")}
            </button>
            <button
              type="button"
              class="icon-btn"
              aria-label=move || i18n.t("calendar-conflict-dismiss")
              title=move || i18n.t("calendar-conflict-dismiss")
              on:click=move |_| state.write(|backend| backend.calendar_command(CalendarCommand::DismissConflict { id }))
            >
              <Icon name=IconName::Close />
            </button>
          </div>
        }
      }
    </For>
  }
}

fn field_label(i18n: I18n, field: &str) -> String {
  let key = match field {
    "title" => "calendar-field-title",
    "time" => "calendar-field-time",
    "location" => "calendar-field-location",
    "description" => "calendar-field-description",
    "repeat" | "rule" => "calendar-field-repeat",
    _ => "calendar-field-other",
  };
  i18n.t(key)
}

// ---- Shared pieces ---------------------------------------------------------------------------------

/// An occurrence for screen readers: "Meeting A, Tuesday 10:00 to 11:00, Team calendar B", with
/// its marks (docs/calendar.md §10.1).
pub fn occurrence_label(
  state: AppState,
  i18n: I18n,
  ctx: CalendarCtx,
  occurrence: &OccurrenceView,
) -> String {
  let when = occurrence_when(i18n, occurrence);
  let mut parts = vec![
    occurrence_title(i18n, occurrence),
    when,
    ctx.calendar_label(state, i18n, occurrence.entry.calendar_id),
  ];
  if occurrence.kind == EntryKindView::Task {
    parts.push(i18n.t(if occurrence.is_done {
      "calendar-task-done"
    } else {
      "calendar-task-open"
    }));
  }
  parts.extend(marks(occurrence).into_iter().map(|mark| i18n.t(mark.label_key())));
  parts.retain(|part| !part.is_empty());
  parts.join(", ")
}

/// When an occurrence is: "Tuesday, 3 December, 10:00 to 11:00", or the day and "all day".
pub fn occurrence_when(i18n: I18n, occurrence: &OccurrenceView) -> String {
  let locale = i18n.locale().tag();
  // An all-day entry ends at the start of the day after its last one.
  let last_day_ms = occurrence
    .ends_at_ms
    .saturating_sub(1)
    .max(occurrence.starts_at_ms);
  let first = format_calendar(occurrence.starts_at_ms, CalendarLabel::FullDay, locale);
  let last = format_calendar(last_day_ms, CalendarLabel::FullDay, locale);
  if occurrence.is_all_day && first != last {
    i18n.t_with("calendar-when-days", &[("first", &first), ("last", &last)])
  } else if occurrence.is_all_day {
    i18n.t_with(
      "calendar-when-all-day",
      &[(
        "day",
        &format_calendar(occurrence.starts_at_ms, CalendarLabel::FullDay, locale),
      )],
    )
  } else {
    i18n.t_with(
      "calendar-when",
      &[
        (
          "day",
          &format_calendar(occurrence.starts_at_ms, CalendarLabel::FullDay, locale),
        ),
        ("start", &format_time(occurrence.starts_at_ms, locale)),
        ("end", &format_time(occurrence.ends_at_ms, locale)),
      ],
    )
  }
}

/// The ISO week number of a day ("Wk 49"), with the full words for screen readers. The middle day
/// of a shown week stands for it, so a week that starts on Sunday still gets its ISO week.
#[component]
pub fn WeekNumber(day: Date) -> impl IntoView {
  let i18n = use_i18n();
  let week = day.iso_week_date().week().to_string();
  let full = week.clone();
  view! {
    <span class="cal-week-number">
      <span class="visually-hidden">{move || i18n.t_with("calendar-week-full", &[("week", &full)])}</span>
      <span aria-hidden="true">{move || i18n.t_with("calendar-week-short", &[("week", &week)])}</span>
    </span>
  }
}

/// The title, or "(No title)" for one somebody left empty in another tool.
pub fn occurrence_title(i18n: I18n, occurrence: &OccurrenceView) -> String {
  if occurrence.title.trim().is_empty() {
    i18n.t("calendar-no-title")
  } else {
    occurrence.title.clone()
  }
}

/// What an occurrence is marked with: its write state and who wrote it (docs/calendar.md §5.1).
/// Marked, never hidden.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryMark {
  Pending,
  Failed,
  NeedsConfirmation,
  Unsigned,
  UnverifiableAuthor,
  Suspicious,
  Cancelled,
  /// Linked to a meeting record: its title, time and invitees are server-readable
  /// (docs/calendar.md §5.3).
  NotEndToEnd,
  /// An invitation not answered yet.
  Unanswered,
}

impl EntryMark {
  pub fn label_key(self) -> &'static str {
    match self {
      Self::Pending => "calendar-mark-pending",
      Self::Failed => "calendar-mark-failed",
      Self::NeedsConfirmation => "calendar-mark-needs-confirmation",
      Self::Unsigned => "calendar-mark-unsigned",
      Self::UnverifiableAuthor => "calendar-mark-unverifiable",
      Self::Suspicious => "calendar-mark-suspicious",
      Self::Cancelled => "calendar-mark-cancelled",
      Self::NotEndToEnd => "calendar-mark-not-e2ee",
      Self::Unanswered => "calendar-mark-unanswered",
    }
  }

  pub fn icon(self) -> IconName {
    match self {
      Self::Pending => IconName::Clock,
      Self::Failed | Self::Suspicious => IconName::Alert,
      Self::NeedsConfirmation => IconName::Eye,
      Self::Unsigned | Self::UnverifiableAuthor => IconName::Shield,
      Self::Cancelled => IconName::Close,
      Self::NotEndToEnd => IconName::Video,
      Self::Unanswered => IconName::Help,
    }
  }
}

pub fn marks(occurrence: &OccurrenceView) -> Vec<EntryMark> {
  let mut marks = Vec::new();
  if occurrence.is_cancelled {
    marks.push(EntryMark::Cancelled);
  }
  match occurrence.write_state {
    WriteState::Synced => {},
    WriteState::Pending => marks.push(EntryMark::Pending),
    WriteState::NeedsConfirmation => marks.push(EntryMark::NeedsConfirmation),
    WriteState::Failed { .. } => marks.push(EntryMark::Failed),
  }
  match occurrence.author {
    AuthorMark::Verified => {},
    AuthorMark::Unsigned | AuthorMark::Unknown => marks.push(EntryMark::Unsigned),
    AuthorMark::UnverifiableAuthor => marks.push(EntryMark::UnverifiableAuthor),
    AuthorMark::Suspicious => marks.push(EntryMark::Suspicious),
  }
  if occurrence.has_meeting {
    marks.push(EntryMark::NotEndToEnd);
  }
  if occurrence.maybe_invitation.as_ref().is_some_and(|invitation| {
    invitation.answer == teamcraft_client_api::calendar::view::MeetingAnswer::NeedsAction
  }) {
    marks.push(EntryMark::Unanswered);
  }
  marks
}

/// The marks as small icons with their words as tooltip.
#[component]
pub fn MarkIcons(marks: Vec<EntryMark>) -> impl IntoView {
  let i18n = use_i18n();
  marks
    .into_iter()
    .map(|mark| {
      view! {
        <span class="cal-mark" title=move || i18n.t(mark.label_key())>
          <Icon name=mark.icon() />
        </span>
      }
    })
    .collect_view()
}

/// A task's check box (in the grid, the agenda and the Tasks panel): checking it off completes
/// this occurrence through the outbox.
#[component]
pub fn TaskCheck(occurrence: OccurrenceView) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let can_write = ctx
    .calendar(occurrence.entry.calendar_id)
    .is_some_and(|calendar| calendar.can_write && !calendar.is_archived && !calendar.is_waiting_for_access);
  let title = occurrence.title.clone();
  let entry = occurrence.entry.clone();
  let is_done = occurrence.is_done;
  view! {
    <input
      type="checkbox"
      class="cal-task-check"
      prop:checked=is_done
      prop:disabled=!can_write
      aria-label=move || i18n.t_with("calendar-task-check", &[("title", &title)])
      on:click=|ev| ev.stop_propagation()
      on:pointerdown=|ev| ev.stop_propagation()
      on:change=move |ev| {
        let is_done = event_target_checked(&ev);
        let entry = entry.clone();
        state.write(|backend| backend.calendar_command(CalendarCommand::SetTaskDone { entry, is_done }));
      }
    />
  }
}

/// The name a calendar shows: the default calendar's word, a team calendar with its space.
pub fn calendar_label(state: AppState, i18n: I18n, calendar: &CalendarView) -> String {
  let name = if calendar.name.trim().is_empty() {
    i18n.t("calendar-default-name")
  } else {
    calendar.name.clone()
  };
  if let Some(owner) = calendar
    .maybe_sharer()
    .and_then(|owner| state.read(|backend| backend.user(owner)))
    .filter(|owner| owner.display_name != name)
  {
    return i18n.t_with(
      "calendar-shared-label",
      &[("name", &name), ("owner", &owner.display_name)],
    );
  }
  match calendar.scope {
    CalendarScope::Personal => name,
    CalendarScope::Workspace => i18n.t_with("calendar-workspace-label", &[("name", &name)]),
    CalendarScope::Team { space_id } => {
      let maybe_space = state.read(|backend| backend.spaces().into_iter().find(|space| space.id == space_id));
      match maybe_space {
        Some(space) => i18n.t_with("calendar-team-label", &[("name", &name), ("space", &space.name)]),
        None => name,
      }
    },
  }
}

/// A calendar's colour: the user's own for it, else the calendar's, else one made from its ID.
pub fn calendar_color(calendar: &CalendarView, settings: &CalendarSettings) -> String {
  settings
    .calendars
    .get(&calendar.id)
    .and_then(|look| look.maybe_color.clone())
    .or_else(|| calendar.maybe_color.clone())
    .filter(|color| is_hex_color(color))
    .unwrap_or_else(|| generated_color(calendar.id))
}

/// A colour of its own for a calendar without one, the same on every device.
pub fn generated_color(id: CalendarId) -> String {
  let hue = id.to_string().bytes().fold(7_u32, |hash, byte| {
    hash.wrapping_mul(31).wrapping_add(u32::from(byte))
  }) % 360;
  format!("hsl({hue} 55% 50%)")
}

/// `#rrggbb`, the only colours taken from stored data (they go into a style property).
pub fn is_hex_color(text: &str) -> bool {
  text.len() == 7 && text.starts_with('#') && text[1..].chars().all(|character| character.is_ascii_hexdigit())
}

/// The range's occurrences of one day column, for the views that draw by day.
pub fn occurrence_at(range: &CalendarRange, index: u32) -> Option<&OccurrenceView> {
  range.occurrences.get(usize::try_from(index).ok()?)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn meeting_links_and_tokens_name_a_meeting() {
    let token = "AbCdEfGhIjKlMnOpQrStUvWxYz012345";
    for text in [
      format!("https://chat.example.com/meeting/{token}"),
      format!("https://chat.example.com/meeting/{token}?x=1"),
      format!("  {token} "),
      "/meeting/1234".to_owned(),
    ] {
      assert!(matches!(meeting_route(&text), Some(Route::Meeting(_))), "{text}");
    }
    for text in ["", "hello", "https://chat.example.com/c/12", "/meeting/a/b"] {
      assert_eq!(meeting_route(text), None, "{text}");
    }
  }

  #[test]
  fn only_hex_colours_are_taken() {
    assert!(is_hex_color("#a1B2c3"));
    for text in ["red", "#abc", "#abcdeg", "#abcdef;x", "url(x)"] {
      assert!(!is_hex_color(text), "{text}");
    }
  }

  #[test]
  fn generated_colours_are_stable() {
    let id: CalendarId = "42".parse().unwrap();
    assert_eq!(generated_color(id), generated_color(id));
    assert!(generated_color(id).starts_with("hsl("));
  }
}
