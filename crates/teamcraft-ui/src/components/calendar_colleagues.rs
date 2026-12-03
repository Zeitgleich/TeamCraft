//! Colleagues' calendars (docs/calendar.md §6.3, "Colleagues' calendars"): a member opens other
//! people's calendars next to their own, Outlook style, and sees when they are busy, never what
//! they do. The list of opened people is in the synced calendar settings (one row per person,
//! shown or hidden, removable); the day view gives each shown person a column of their own, the
//! week views lay their blocks under the user's events in the person's colour, the month view
//! marks their busy days.
//!
//! Everything comes from the backend's `colleague_calendars` (the free/busy answer laid out by the
//! client model), which never waits: it is read again when the range or the calendar mark moves,
//! and the mark moves when the server's answer is in. No polling.

use std::collections::HashSet;

use jiff::civil::Date;
use leptos::prelude::*;
use teamcraft_client_api::calendar::colleagues::{
  ColleagueBlock, ColleagueCalendar, ColleagueCalendars, ColleagueChange, ColleaguesNotice, MAX_COLLEAGUES,
};
use teamcraft_client_api::calendar::screen::{day_start_ms, format_day};
use teamcraft_client_api::calendar::settings::CalendarSettings;
use teamcraft_client_api::calendar::view::CalendarCommand;
use teamcraft_proto::{BusyKind, UserId};

use crate::channel_access::is_guest;
use crate::clock::format_time;
use crate::components::calendar_sidebar::SectionHead;
use crate::components::calendar_view::CalendarCtx;
use crate::components::icons::{Icon, IconName};
use crate::components::people_picker::PeoplePicker;
use crate::components::workspace_dialogs::Dialog;
use crate::i18n::{I18n, use_i18n};
use crate::model::User;
use crate::state::{AppState, Overlay, use_app_state};

/// The opened people in the calendar list: a check box in the person's colour to show or hide
/// them, a button to remove them, and "Open a colleague's calendar…". Members only.
#[component]
pub fn ColleaguesSection(settings: Memo<CalendarSettings>) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let people = Memo::new(move |_| {
    settings.with(|settings| {
      settings
        .colleagues
        .iter()
        .enumerate()
        .map(|(index, look)| (index, look.clone()))
        .collect::<Vec<_>>()
    })
  });
  view! {
    <Show when=move || !is_guest(state) fallback=|| ()>
      <section class="cal-list-section" aria-labelledby="cal-list-colleagues">
        <SectionHead
          id="cal-list-colleagues"
          maybe_add=Some(("calendar-colleagues-open", Callback::new(move |()| state.overlay.set(Overlay::CalendarColleagues))))
        >
          {move || i18n.t("calendar-colleagues")}
        </SectionHead>
        <ul class="cal-list">
          <For each=move || people.get() key=|item| format!("{item:?}") let:item>
            <ColleagueRow index=item.0 user=item.1.user_id is_hidden=item.1.is_hidden maybe_color=item.1.maybe_color />
          </For>
        </ul>
        <Show when=move || people.with(Vec::is_empty)>
          <p class="cal-list-hint">{move || i18n.t("calendar-colleagues-empty")}</p>
        </Show>
      </section>
    </Show>
  }
}

#[component]
fn ColleagueRow(index: usize, user: UserId, is_hidden: bool, maybe_color: Option<String>) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let name = person_name(state, i18n, user);
  let color = maybe_color
    .filter(|color| crate::components::calendar_view::is_hex_color(color))
    .unwrap_or_else(|| {
      teamcraft_client_api::calendar::colleagues::COLLEAGUE_COLORS
        [index % teamcraft_client_api::calendar::colleagues::COLLEAGUE_COLORS.len()]
      .to_owned()
    });
  let checkbox_id = format!("cal-colleague-{user}");
  let remove_label = i18n.t_with("calendar-colleague-remove", &[("name", name.as_str())]);
  view! {
    <li class="cal-list-row" class:is-hidden=is_hidden>
      <div class="cal-list-line">
        <input
          type="checkbox"
          class="cal-list-check"
          id=checkbox_id.clone()
          style:--cal-color=color
          prop:checked=!is_hidden
          on:change=move |ev| {
            let change = if event_target_checked(&ev) { ColleagueChange::Show } else { ColleagueChange::Hide };
            change_colleague(state, user, change);
          }
        />
        <label class="cal-list-name grow" for=checkbox_id title=name.clone()>
          <span translate="no">{name.clone()}</span>
        </label>
        <button
          type="button"
          class="icon-btn icon-btn-small cal-list-more"
          aria-label=remove_label.clone()
          title=remove_label
          on:click=move |_| change_colleague(state, user, ColleagueChange::Remove)
        >
          <Icon name=IconName::Close />
        </button>
      </div>
    </li>
  }
}

/// "Open a colleague's calendar": the one people search; the people picked are opened.
#[component]
pub fn OpenColleaguesDialog() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let chosen = RwSignal::new(Vec::<User>::new());
  let settings = Memo::new(move |_| state.read(|backend| backend.personal_calendar_settings()));
  let opened = Signal::derive(move || {
    let mut people: HashSet<UserId> =
      settings.with(|settings| settings.colleagues.iter().map(|look| look.user_id).collect());
    people.insert(state.me().id);
    people
  });
  let is_over_limit = Memo::new(move |_| {
    settings.with(|settings| settings.colleagues.len()) + chosen.with(Vec::len) > MAX_COLLEAGUES
  });
  let open = move || {
    if is_over_limit.get_untracked() || chosen.with_untracked(Vec::is_empty) {
      return;
    }
    let mut next = settings.get_untracked();
    for person in chosen.get_untracked() {
      next = next.with_colleague(person.id, ColleagueChange::Open);
    }
    state.write(|backend| backend.calendar_command(CalendarCommand::SetSettings { settings: next }));
    state.close_overlay();
  };
  view! {
    <Dialog title_key="calendar-colleagues-dialog">
      <form on:submit=move |ev: leptos::ev::SubmitEvent| { ev.prevent_default(); open(); }>
        <div
          aria-invalid=move || is_over_limit.get().then_some("true")
          aria-describedby=move || is_over_limit.get().then_some("cal-colleagues-limit")
        >
          <PeoplePicker
            chosen=chosen
            chosen_label_key="calendar-colleagues-chosen"
            allows_guest_accounts=false
            already_in=opened
            already_in_key="calendar-colleagues-already"
            on_submit=Callback::new(move |()| open())
          />
        </div>
        <Show when=move || is_over_limit.get() fallback=|| ()>
          <p class="small is-error" id="cal-colleagues-limit" role="alert">
            {move || i18n.t_count("calendar-colleagues-limit", MAX_COLLEAGUES)}
          </p>
        </Show>
        <p class="hint">{move || i18n.t("calendar-colleagues-hint")}</p>
        <footer class="modal-foot">
          <span class="grow"></span>
          <button type="button" class="btn" on:click=move |_| state.close_overlay()>{move || i18n.t("cancel")}</button>
          <button type="submit" class="btn btn-primary" prop:disabled=move || chosen.with(Vec::is_empty) || is_over_limit.get()>
            {move || i18n.t("calendar-colleagues-confirm")}
          </button>
        </footer>
      </form>
    </Dialog>
  }
}

/// The quiet line above the views: looking up, busy times off on this server, or failed.
#[component]
pub fn ColleaguesNoticeLine(colleagues: Memo<ColleagueCalendars>) -> impl IntoView {
  let i18n = use_i18n();
  let line = Memo::new(move |_| {
    colleagues.with(|colleagues| {
      let has_shown = colleagues.people.iter().any(|person| !person.is_hidden);
      match colleagues.maybe_notice {
        Some(ColleaguesNotice::BusyTimesOff) => Some(("calendar-colleagues-off", false)),
        Some(ColleaguesNotice::Failed | ColleaguesNotice::Unknown) => {
          Some(("calendar-colleagues-failed", true))
        },
        // Guests have no list to open people from.
        Some(ColleaguesNotice::NotForGuests) => None,
        None if colleagues.is_loading && has_shown => Some(("calendar-find-time-loading", false)),
        None => None,
      }
    })
  });
  move || {
    line.get().map(|(key, is_error)| {
      view! {
        <p class="cal-colleagues-notice small" class:muted-text=!is_error class:is-error=is_error role="status">
          {move || i18n.t(key)}
        </p>
      }
    })
  }
}

/// The shown people's blocks of `day` under the user's events (week and work week).
#[component]
pub fn ColleagueOverlay(colleagues: Memo<ColleagueCalendars>, day: Date) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let key = format_day(day);
  let blocks = Memo::new(move |_| {
    colleagues.with(|colleagues| {
      colleagues
        .overlay
        .iter()
        .find(|overlay| overlay.day == key)
        .map(|overlay| {
          overlay
            .blocks
            .iter()
            .filter_map(|block| {
              let person = colleagues.people.get(usize::from(block.person))?;
              Some((block.clone(), person.user_id, person.color.clone()))
            })
            .collect::<Vec<_>>()
        })
        .unwrap_or_default()
    })
  });
  view! {
    <div class="cal-busy-layer">
      <For each=move || blocks.get() key=|item| format!("{item:?}") let:item>
        {
          let (block, user, color) = item;
          let name = person_name(state, i18n, user);
          let label = block_label(i18n, &name, &block, day, ctx);
          view! { <BusyBlock block=block color=color label=label /> }
        }
      </For>
    </div>
  }
}

/// One person's own column of `day` (day view).
#[component]
pub fn ColleagueDayColumn(person: ColleagueCalendar, day: Date, index: usize) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let name = person_name(state, i18n, person.user_id);
  let key = format_day(day);
  let blocks: Vec<ColleagueBlock> = person
    .days
    .iter()
    .find(|column| column.day == key)
    .map(|column| column.blocks.clone())
    .unwrap_or_default();
  let column_label = i18n.t_count_with("calendar-colleague-day", blocks.len(), &[("name", name.as_str())]);
  let truncated = person
    .is_truncated
    .then(|| i18n.t_with("calendar-colleagues-truncated", &[("name", name.as_str())]));
  view! {
    <div class="cal-col cal-colleague-col" role="gridcell" tabindex="0" data-col=index.to_string() aria-label=column_label style:--cal-color=person.color.clone()>
      {blocks
        .into_iter()
        .map(|block| {
          let label = block_label(i18n, &name, &block, day, ctx);
          view! { <BusyBlock block=block color=person.color.clone() label=label /> }
        })
        .collect_view()}
      {truncated.map(|text| view! { <span class="visually-hidden">{text}</span> })}
    </div>
  }
}

/// The head of a person's column (day view): their name in their colour.
#[component]
pub fn ColleagueHead(person: ColleagueCalendar) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let name = person_name(state, i18n, person.user_id);
  let title = name.clone();
  view! {
    <div class="cal-day-head cal-colleague-head" role="columnheader" style:--cal-color=person.color>
      <span class="cal-colleague-dot" aria-hidden="true"></span>
      <span class="cal-colleague-name" translate="no" title=title>{name}</span>
    </div>
  }
}

/// The people busy on `day` in a month cell: a small mark in each one's colour.
#[component]
pub fn ColleagueMonthMarks(colleagues: Memo<ColleagueCalendars>, day: Date) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let key = format_day(day);
  let marks = Memo::new(move |_| {
    colleagues.with(|colleagues| {
      let Some(overlay) = colleagues.overlay.iter().find(|overlay| overlay.day == key) else {
        return Vec::new();
      };
      let mut marks: Vec<(u16, String, Vec<ColleagueBlock>)> = Vec::new();
      for block in &overlay.blocks {
        let Some(person) = colleagues.people.get(usize::from(block.person)) else {
          continue;
        };
        match marks.iter_mut().find(|(index, _, _)| *index == block.person) {
          Some((_, _, blocks)) => blocks.push(block.clone()),
          None => marks.push((block.person, person.color.clone(), vec![block.clone()])),
        }
      }
      marks
        .into_iter()
        .map(|(index, color, blocks)| {
          let user = colleagues.people[usize::from(index)].user_id;
          (user, color, blocks)
        })
        .collect::<Vec<_>>()
    })
  });
  move || {
    let marks = marks.get();
    (!marks.is_empty()).then(|| {
      view! {
        <span class="cal-month-busy">
          {marks
            .into_iter()
            .map(|(user, color, blocks)| {
              let name = person_name(state, i18n, user);
              let label = blocks
                .iter()
                .map(|block| block_label(i18n, &name, block, day, ctx))
                .collect::<Vec<_>>()
                .join("; ");
              view! { <span class="cal-month-busy-mark" role="img" style:--cal-color=color aria-label=label.clone() title=label></span> }
            })
            .collect_view()}
        </span>
      }
    })
  }
}

/// A busy block placed like an event, in the person's colour; hatched when tentative, dotted when
/// out of office. Not interactive: it names the person, the kind and the time for screen readers.
#[component]
fn BusyBlock(block: ColleagueBlock, color: String, label: String) -> impl IntoView {
  let kind = kind_class(&block.kind);
  view! {
    <span
      class=format!("cal-busy {kind}")
      role="img"
      aria-label=label.clone()
      title=label
      style:--cal-color=color
      style:--cal-start=block.start_minute.to_string()
      style:--cal-end=block.end_minute.to_string()
      style:--cal-col=block.column.to_string()
      style:--cal-span=block.span.max(1).to_string()
      style:--cal-cols=block.columns.max(1).to_string()
    ></span>
  }
}

/// Opens, removes, shows or hides a person's calendar in the synced settings.
pub fn change_colleague(state: AppState, user: UserId, change: ColleagueChange) {
  let next = state
    .read(|backend| backend.personal_calendar_settings())
    .with_colleague(user, change);
  state.write(|backend| backend.calendar_command(CalendarCommand::SetSettings { settings: next }));
}

/// "Anna: busy, 10:00 to 11:00".
fn block_label(i18n: I18n, name: &str, block: &ColleagueBlock, day: Date, ctx: CalendarCtx) -> String {
  let day_ms = day_start_ms(day, &ctx.zone());
  let locale = i18n.locale().tag();
  let start = format_time(day_ms + i64::from(block.start_minute) * 60_000, locale);
  let end = format_time(day_ms + i64::from(block.end_minute) * 60_000, locale);
  let kind = i18n.t(kind_key(&block.kind));
  i18n.t_with(
    "calendar-colleague-block",
    &[("name", name), ("kind", &kind), ("start", &start), ("end", &end)],
  )
}

fn kind_key(kind: &BusyKind) -> &'static str {
  match kind {
    BusyKind::Tentative => "calendar-colleague-tentative",
    BusyKind::OutOfOffice => "calendar-colleague-away",
    _ => "calendar-colleague-busy",
  }
}

fn kind_class(kind: &BusyKind) -> &'static str {
  match kind {
    BusyKind::Tentative => "is-tentative",
    BusyKind::OutOfOffice => "is-away",
    _ => "is-busy",
  }
}

fn person_name(state: AppState, i18n: I18n, user: UserId) -> String {
  state
    .read(|backend| backend.user(user))
    .map(|person| person.display_name)
    .unwrap_or_else(|| i18n.t("calendar-someone"))
}
