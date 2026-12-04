//! Administration > Calendars (docs/calendar.md §9, admin.md §3.17): the calendar rules of the
//! signed policy, the team calendars of a space without their contents, a person's CalDAV app
//! passwords and subscribe links, and the meetings of people who left. Metadata only.

use leptos::prelude::*;
use teamcraft_proto::{
  CalendarAccessKind, CalendarAccessResponse, CalendarCaldavPolicy, CalendarEmailReminderPolicy,
  CalendarFreeBusyPolicy, CalendarProtection, CalendarRetentionPolicy, CalendarSubscribeLinkPolicy,
  DEFAULT_MAX_REMINDERS_PER_ENTRY, LeaverMeeting, MAX_CALENDAR_RETENTION_MONTHS,
  MAX_REMINDERS_PER_ENTRY_LIMIT, TeamCalendarSummary,
};

use crate::clock::{format_date, format_relative, now_ms};
use crate::components::admin_console::SectionHeader;
use crate::components::admin_policy::{PolicyBlockerNote, PolicyFooter, SelectRow, use_policy_draft};
use crate::components::icons::{Icon, IconName};
use crate::form_errors::error_id;
use crate::i18n::use_i18n;
use crate::model::{SpaceId, UserId};
use crate::state::use_app_state;

const RETENTION_FIELD_ID: &str = "calendar-retention-months";
const MAX_REMINDERS_FIELD_ID: &str = "calendar-max-reminders";
/// The months a new retention starts with when the admin turns it on.
const DEFAULT_RETENTION_MONTHS: u32 = 24;
/// People offered for a typed name at once.
const MAX_PEOPLE_MATCHES: usize = 8;

#[component]
pub fn CalendarsSection() -> impl IntoView {
  let i18n = use_i18n();
  view! {
    <SectionHeader
      title=Signal::derive(move || i18n.t("admin-calendars-title"))
      subtitle=Signal::derive(move || i18n.t("admin-calendars-subtitle"))
    />
    <CalendarPolicyCard />
    <TeamCalendarsCard />
    <LeftBehindMeetingsCard />
    <CalendarAccessCard />
  }
}

/// The calendar rules of the signed workspace policy: CalDAV, free/busy, subscribe links and
/// retention. Owners sign them like the rest of the policy.
#[component]
fn CalendarPolicyCard() -> impl IntoView {
  let i18n = use_i18n();
  let state = use_app_state();
  let policy = use_policy_draft();
  let locked = Signal::derive(move || policy.is_locked());
  let caldav = Signal::derive(move || {
    policy
      .draft
      .with(|draft| draft.calendar_caldav.as_str().to_owned())
  });
  let free_busy = Signal::derive(move || {
    policy
      .draft
      .with(|draft| draft.calendar_free_busy.as_str().to_owned())
  });
  let links = Signal::derive(move || {
    policy
      .draft
      .with(|draft| draft.calendar_subscribe_links.as_str().to_owned())
  });
  let maybe_months = Signal::derive(move || policy.draft.with(|draft| draft.calendar_retention.maybe_months));
  let months_text = RwSignal::new(
    maybe_months
      .get_untracked()
      .unwrap_or(DEFAULT_RETENTION_MONTHS)
      .to_string(),
  );
  let months_error = Signal::derive(move || {
    maybe_months.get().is_some()
      && !CalendarRetentionPolicy {
        maybe_months: parse_months(&months_text.get()),
      }
      .is_valid()
  });
  let email_reminders = Signal::derive(move || {
    policy
      .draft
      .with(|draft| draft.calendar_email_reminders.as_str().to_owned())
  });
  // docs/calendar.md §8.2: without mail sending the server can't send e-mail reminders at all.
  // Unknown while the mail settings load: the switch stays usable, the server refuses anyway.
  let has_no_mail = Memo::new(move |_| {
    let maybe_mail = state.read(|backend| backend.mail_settings());
    maybe_mail.is_some_and(|mail| {
      mail.maybe_smtp.is_none()
        && !state
          .read(|backend| backend.admin_brands())
          .is_some_and(|brands| {
            brands
              .brands
              .iter()
              .any(|brand| brand.maybe_mail_server.is_some())
          })
    })
  });
  let max_reminders_text = RwSignal::new(
    policy
      .draft
      .with_untracked(|draft| draft.calendar_max_reminders())
      .to_string(),
  );
  let max_reminders_error = Signal::derive(move || {
    max_reminders_text
      .with(|text| text.trim().parse::<u32>().ok())
      .is_none_or(|max| !(1..=MAX_REMINDERS_PER_ENTRY_LIMIT).contains(&max))
  });
  let options = |values: &[&'static str], prefix: &'static str| {
    let values = values.to_vec();
    Signal::derive(move || {
      values
        .iter()
        .map(|value| {
          (
            (*value).to_owned(),
            i18n.t(&format!("{prefix}-{}", value.replace('_', "-"))),
          )
        })
        .collect::<Vec<_>>()
    })
  };
  view! {
    <section class="instance-card" aria-labelledby="calendar-policy">
      <h3 id="calendar-policy"><Icon name=IconName::Key /> {move || i18n.t("admin-calendars-policy")}</h3>
      <PolicyBlockerNote policy=policy />
      <SelectRow
        id="calendar-caldav"
        label=Signal::derive(move || i18n.t("admin-calendars-caldav"))
        options=options(&["allowed", "team_calendars_only", "forbidden"], "admin-calendars-caldav")
        selected=caldav
        on_select=Callback::new(move |value: String| {
          policy.edit(|draft| draft.calendar_caldav = CalendarCaldavPolicy::from(value));
        })
        disabled=locked
        consequence=Signal::derive(move || i18n.t("admin-calendars-caldav-consequence"))
      />
      <SelectRow
        id="calendar-free-busy"
        label=Signal::derive(move || i18n.t("admin-calendars-free-busy"))
        options=options(&["published", "off"], "admin-calendars-free-busy")
        selected=free_busy
        on_select=Callback::new(move |value: String| {
          policy.edit(|draft| draft.calendar_free_busy = CalendarFreeBusyPolicy::from(value));
        })
        disabled=locked
        consequence=Signal::derive(move || i18n.t("admin-calendars-free-busy-consequence"))
      />
      <SelectRow
        id="calendar-subscribe-links"
        label=Signal::derive(move || i18n.t("admin-calendars-links"))
        options=options(&["forbidden", "allowed"], "admin-calendars-links")
        selected=links
        on_select=Callback::new(move |value: String| {
          policy.edit(|draft| draft.calendar_subscribe_links = CalendarSubscribeLinkPolicy::from(value));
        })
        disabled=locked
        consequence=Signal::derive(move || i18n.t("admin-calendars-links-consequence"))
      />
      <SelectRow
        id="calendar-email-reminders"
        label=Signal::derive(move || i18n.t("admin-calendars-email-reminders"))
        options=options(&["allowed", "off"], "admin-calendars-email-reminders")
        selected=email_reminders
        on_select=Callback::new(move |value: String| {
          policy.edit(|draft| draft.calendar_email_reminders = CalendarEmailReminderPolicy::from(value));
        })
        disabled=Signal::derive(move || locked.get() || has_no_mail.get())
        consequence=Signal::derive(move || {
          if has_no_mail.get() {
            i18n.t("admin-calendars-email-reminders-no-mail")
          } else {
            i18n.t("admin-calendars-email-reminders-consequence")
          }
        })
      />
      <div class="field inline">
        <label for=MAX_REMINDERS_FIELD_ID>{move || i18n.t("admin-calendars-max-reminders")}</label>
        <span class="admin-number">
        <span class="field-unit muted-text">{move || i18n.t("admin-calendars-max-reminders-unit")}</span>
        <input
          id=MAX_REMINDERS_FIELD_ID
          class="input input-number"
          type="number"
          inputmode="numeric"
          min="1"
          max=MAX_REMINDERS_PER_ENTRY_LIMIT.to_string()
          aria-invalid=move || max_reminders_error.get().then_some("true")
          aria-describedby=error_id(MAX_REMINDERS_FIELD_ID)
          prop:value=move || max_reminders_text.get()
          prop:disabled=move || locked.get()
          on:input=move |ev| {
            let text = event_target_value(&ev);
            max_reminders_text.set(text.clone());
            if let Ok(max) = text.trim().parse::<u32>()
              && (1..=MAX_REMINDERS_PER_ENTRY_LIMIT).contains(&max)
            {
              // The default is left unsigned, so a later default change reaches this workspace.
              let maybe_max = (max != DEFAULT_MAX_REMINDERS_PER_ENTRY).then_some(max);
              policy.edit(|draft| draft.maybe_calendar_max_reminders = maybe_max);
            }
          }
        />
        </span>
      </div>
      <p class="field-error" id=error_id(MAX_REMINDERS_FIELD_ID)>
        {move || max_reminders_error.get().then(|| i18n.t_with("admin-calendars-max-reminders-range", &[("max", &MAX_REMINDERS_PER_ENTRY_LIMIT.to_string())]))}
      </p>
      <fieldset class="radio-group" aria-describedby="calendar-retention-hint">
        <legend>{move || i18n.t("admin-calendars-retention")}</legend>
        <p id="calendar-retention-hint" class="muted-text small">{move || i18n.t("admin-calendars-retention-hint")}</p>
        <label class="radio">
          <input
            type="radio"
            name="calendar_retention"
            prop:checked=move || maybe_months.get().is_none()
            prop:disabled=move || locked.get()
            on:change=move |_| policy.edit(|draft| draft.calendar_retention.maybe_months = None)
          />
          <span>{move || i18n.t("admin-calendars-retention-keep")}</span>
        </label>
        <label class="radio">
          <input
            type="radio"
            name="calendar_retention"
            prop:checked=move || maybe_months.get().is_some()
            prop:disabled=move || locked.get()
            on:change=move |_| {
              let months = parse_months(&months_text.get_untracked()).unwrap_or(DEFAULT_RETENTION_MONTHS);
              policy.edit(|draft| draft.calendar_retention.maybe_months = Some(months));
            }
          />
          <span>{move || i18n.t("admin-calendars-retention-after")}</span>
        </label>
        <div class="admin-number admin-number-under-radio">
          <input
            id=RETENTION_FIELD_ID
            class="input input-number"
            type="number"
            inputmode="numeric"
            min="1"
            max=MAX_CALENDAR_RETENTION_MONTHS.to_string()
            aria-label=move || i18n.t("admin-calendars-retention-months-label")
            aria-invalid=move || months_error.get().then_some("true")
            aria-describedby=error_id(RETENTION_FIELD_ID)
            prop:value=move || months_text.get()
            prop:disabled=move || locked.get() || maybe_months.get().is_none()
            on:input=move |ev| {
              let text = event_target_value(&ev);
              months_text.set(text.clone());
              if let Some(months) = parse_months(&text) {
                policy.edit(|draft| draft.calendar_retention.maybe_months = Some(months));
              }
            }
          />
          <span class="field-unit">{move || i18n.t_count("admin-calendars-retention-unit", parse_months(&months_text.get()).unwrap_or(0) as usize)}</span>
        </div>
        <p class="field-error" id=error_id(RETENTION_FIELD_ID)>
          {move || months_error.get().then(|| i18n.t_with("admin-calendars-retention-range", &[("max", &MAX_CALENDAR_RETENTION_MONTHS.to_string())]))}
        </p>
      </fieldset>
      <PolicyFooter policy=policy />
    </section>
  }
}

/// The team calendars of one space: name, members, entries, protection and last change, with
/// archive, restore and delete. Contents never (admin.md §2).
#[component]
fn TeamCalendarsCard() -> impl IntoView {
  let i18n = use_i18n();
  let state = use_app_state();
  let spaces = Memo::new(move |_| state.read(|backend| backend.admin_spaces()));
  let chosen = RwSignal::new(None::<SpaceId>);
  Effect::new(move |_| {
    if chosen.get().is_none()
      && let Some(first) = spaces.get().first()
    {
      chosen.set(Some(first.id));
    }
  });
  let calendars = Memo::new(move |_| {
    chosen
      .get()
      .and_then(|space| state.read(|backend| backend.admin_team_calendars(space)))
  });
  view! {
    <section class="instance-card" aria-labelledby="team-calendars">
      <h3 id="team-calendars"><Icon name=IconName::Calendar /> {move || i18n.t("admin-calendars-team")}</h3>
      <p class="muted-text small">{move || i18n.t("admin-calendars-team-hint")}</p>
      // No spaces: only the line below that says so, not an empty select.
      <div class="field inline" hidden=move || chosen.get().is_none()>
        <label for="team-calendars-space">{move || i18n.t("admin-calendars-space")}</label>
        <select
          id="team-calendars-space"
          class="input"
          on:change=move |ev| chosen.set(event_target_value(&ev).parse::<i64>().ok().and_then(space_id))
        >
          {move || {
            let current = chosen.get();
            spaces
              .get()
              .into_iter()
              .map(|space| {
                let is_selected = Some(space.id) == current;
                view! { <option value=space.id.to_string() selected=is_selected translate="no">{space.name}</option> }
              })
              .collect_view()
          }}
        </select>
      </div>
      {move || match (chosen.get(), calendars.get()) {
        (None, _) => view! { <p class="muted-text">{move || i18n.t("admin-calendars-no-spaces")}</p> }.into_any(),
        (Some(_), None) => view! { <p class="muted-text" role="status">{move || i18n.t("admin-calendars-loading")}</p> }.into_any(),
        (Some(_), Some(list)) if list.calendars.is_empty() => {
          view! { <p class="muted-text">{move || i18n.t("admin-calendars-team-empty")}</p> }.into_any()
        },
        (Some(_), Some(list)) => view! {
          <ul class="health-alert-list">
            {list.calendars.into_iter().map(|calendar| view! { <TeamCalendarRow calendar=calendar /> }).collect_view()}
          </ul>
        }.into_any(),
      }}
    </section>
  }
}

#[component]
fn TeamCalendarRow(calendar: TeamCalendarSummary) -> impl IntoView {
  let i18n = use_i18n();
  let state = use_app_state();
  let is_confirming = RwSignal::new(false);
  let id = calendar.id;
  let version = calendar.version;
  let is_archived = calendar.is_archived;
  let members = calendar.member_count as usize;
  let entries = calendar.object_count as usize;
  let changed = calendar.last_change_at.0;
  let protection_key = match calendar.protection {
    CalendarProtection::ServerReadable => "admin-calendars-readable",
    _ => "admin-calendars-encrypted",
  };
  let locale = move || i18n.locale().tag();
  view! {
    <li>
      <strong translate="no">{calendar.name}</strong>
      {is_archived.then(|| view! { " " <span class="badge">{move || i18n.t("admin-calendars-archived")}</span> })}
      <p class="muted-text small">
        {move || i18n.t_count("admin-calendars-members", members)}
        " · "
        {move || i18n.t_count("admin-calendars-entries", entries)}
        " · "
        {move || i18n.t(protection_key)}
        " · "
        {move || i18n.t_with("admin-calendars-changed", &[("when", &format_relative(changed, now_ms(), locale()))])}
      </p>
      <p class="row-actions">
        <button
          type="button"
          class="btn btn-small"
          on:click=move |_| state.write(|backend| backend.admin_set_team_calendar_archived(id, version, !is_archived))
        >
          {move || i18n.t(if is_archived { "admin-calendars-restore" } else { "admin-calendars-archive" })}
        </button>
        " "
        <Show
          when=move || is_confirming.get()
          fallback=move || view! {
            <button type="button" class="btn btn-small btn-quiet" on:click=move |_| is_confirming.set(true)>
              {move || i18n.t("admin-calendars-delete")}
            </button>
          }
        >
          <span>{move || i18n.t_count("admin-calendars-delete-question", entries)}</span>
          " "
          <button
            type="button"
            class="btn btn-small btn-danger"
            on:click=move |_| {
              is_confirming.set(false);
              state.write(|backend| backend.admin_delete_team_calendar(id));
            }
          >
            {move || i18n.t("admin-calendars-delete-yes")}
          </button>
          <button type="button" class="btn btn-small" on:click=move |_| is_confirming.set(false)>
            {move || i18n.t("cancel")}
          </button>
        </Show>
      </p>
    </li>
  }
}

/// Meetings whose organizer left (docs/calendar.md §9.3): listed so somebody cancels them or plans
/// them anew; nothing is cancelled silently.
#[component]
fn LeftBehindMeetingsCard() -> impl IntoView {
  let i18n = use_i18n();
  let state = use_app_state();
  let meetings = Memo::new(move |_| state.read(|backend| backend.admin_left_behind_meetings()));
  view! {
    <section class="instance-card" aria-labelledby="left-behind-meetings">
      <h3 id="left-behind-meetings"><Icon name=IconName::Users /> {move || i18n.t("admin-calendars-left-behind")}</h3>
      <p class="muted-text small">{move || i18n.t("admin-calendars-left-behind-hint")}</p>
      {move || match meetings.get() {
        None => view! { <p class="muted-text" role="status">{move || i18n.t("admin-calendars-loading")}</p> }.into_any(),
        Some(list) if list.meetings.is_empty() => {
          view! { <p class="muted-text">{move || i18n.t("admin-calendars-left-behind-empty")}</p> }.into_any()
        },
        Some(list) => view! {
          <ul class="health-alert-list">
            {list.meetings.into_iter().map(|meeting| view! { <LeftBehindMeetingRow meeting=meeting /> }).collect_view()}
          </ul>
        }.into_any(),
      }}
    </section>
  }
}

#[component]
fn LeftBehindMeetingRow(meeting: LeaverMeeting) -> impl IntoView {
  let i18n = use_i18n();
  let state = use_app_state();
  let is_confirming = RwSignal::new(false);
  let id = meeting.meeting_id;
  let organizer = meeting.organizer;
  let organizer_name =
    Memo::new(move |_| person_name(&state.read(|backend| backend.admin_known_users()), organizer));
  let starts_at = meeting.starts_at.0;
  let is_recurring = meeting.is_recurring;
  let locale = move || i18n.locale().tag();
  view! {
    <li>
      <strong translate="no">{meeting.title}</strong>
      <p class="muted-text small">
        {move || i18n.t_with("admin-calendars-organizer", &[("name", &organizer_name.get())])}
        " · "
        {move || {
          let date = format_date(starts_at, locale());
          if is_recurring {
            i18n.t_with("admin-calendars-series-since", &[("date", &date)])
          } else {
            date
          }
        }}
      </p>
      <p class="row-actions">
        <Show
          when=move || is_confirming.get()
          fallback=move || view! {
            <button type="button" class="btn btn-small btn-quiet" on:click=move |_| is_confirming.set(true)>
              {move || i18n.t("admin-calendars-cancel-meeting")}
            </button>
          }
        >
          <span>{move || i18n.t("admin-calendars-cancel-meeting-question")}</span>
          " "
          <button
            type="button"
            class="btn btn-small btn-danger"
            on:click=move |_| {
              is_confirming.set(false);
              state.write(|backend| backend.admin_cancel_left_behind_meeting(id));
            }
          >
            {move || i18n.t("admin-calendars-cancel-meeting-yes")}
          </button>
          <button type="button" class="btn btn-small" on:click=move |_| is_confirming.set(false)>
            {move || i18n.t("cancel")}
          </button>
        </Show>
      </p>
    </li>
  }
}

/// A person's CalDAV app passwords and subscribe links: name, kind, last use, revoke. Found by name
/// among the accounts the console loaded.
#[component]
fn CalendarAccessCard() -> impl IntoView {
  let i18n = use_i18n();
  let state = use_app_state();
  let query = RwSignal::new(String::new());
  let chosen = RwSignal::new(None::<UserId>);
  let matches = Memo::new(move |_| {
    let text = query.get().trim().to_lowercase();
    if text.is_empty() {
      return Vec::new();
    }
    state
      .read(|backend| backend.admin_known_users())
      .into_iter()
      .filter(|person| {
        person.user.display_name.to_lowercase().contains(&text)
          || person.user.username.to_lowercase().contains(&text)
      })
      .take(MAX_PEOPLE_MATCHES)
      .map(|person| (person.user.id, person.user.display_name))
      .collect::<Vec<_>>()
  });
  let tokens = Memo::new(move |_| {
    chosen
      .get()
      .and_then(|user| state.read(|backend| backend.admin_user_calendar_access(user)))
  });
  view! {
    <section class="instance-card" aria-labelledby="calendar-access">
      <h3 id="calendar-access"><Icon name=IconName::Link /> {move || i18n.t("admin-calendars-access")}</h3>
      <p class="muted-text small">{move || i18n.t("admin-calendars-access-hint")}</p>
      <div class="field">
        <label for="calendar-access-person">{move || i18n.t("admin-calendars-access-person")}</label>
        <input
          id="calendar-access-person"
          class="input"
          type="search"
          autocomplete="off"
          prop:value=move || query.get()
          on:input=move |ev| query.set(event_target_value(&ev))
        />
      </div>
      <ul class="picker-matches">
        {move || matches.get().into_iter().map(|(user, name)| {
          view! {
            <li>
              <button
                type="button"
                class="btn btn-small btn-quiet"
                aria-pressed=move || (chosen.get() == Some(user)).to_string()
                on:click=move |_| chosen.set(Some(user))
                translate="no"
              >
                {name}
              </button>
            </li>
          }
        }).collect_view()}
      </ul>
      {move || match (chosen.get(), tokens.get()) {
        (None, _) => ().into_any(),
        (Some(_), None) => view! { <p class="muted-text" role="status">{move || i18n.t("admin-calendars-loading")}</p> }.into_any(),
        (Some(_), Some(list)) if list.tokens.is_empty() => {
          view! { <p class="muted-text">{move || i18n.t("admin-calendars-access-empty")}</p> }.into_any()
        },
        (Some(user), Some(list)) => view! {
          <ul class="health-alert-list">
            {list.tokens.into_iter().map(|token| view! { <CalendarAccessRow user=user token=token /> }).collect_view()}
          </ul>
        }.into_any(),
      }}
    </section>
  }
}

#[component]
fn CalendarAccessRow(user: UserId, token: CalendarAccessResponse) -> impl IntoView {
  let i18n = use_i18n();
  let state = use_app_state();
  let is_confirming = RwSignal::new(false);
  let id = token.id;
  let kind_key = match token.kind {
    CalendarAccessKind::SubscribeLink => "admin-calendars-access-link",
    _ => "admin-calendars-access-password",
  };
  let is_all_shared = token.reach == teamcraft_proto::CalendarAccessReach::AllShared;
  let calendars = token.reach.selected().len();
  let maybe_last_used = token.maybe_last_used_at.map(|at| at.0);
  let locale = move || i18n.locale().tag();
  view! {
    <li>
      <strong translate="no">{token.name}</strong>
      <p class="muted-text small">
        {move || i18n.t(kind_key)}
        " · "
        {move || if is_all_shared {
          i18n.t("admin-calendars-access-all-shared")
        } else {
          i18n.t_count("admin-calendars-access-calendars", calendars)
        }}
        " · "
        {move || match maybe_last_used {
          Some(at) => i18n.t_with("admin-calendars-access-last-used", &[("when", &format_relative(at, now_ms(), locale()))]),
          None => i18n.t("admin-calendars-access-never-used"),
        }}
      </p>
      <p class="row-actions">
        <Show
          when=move || is_confirming.get()
          fallback=move || view! {
            <button type="button" class="btn btn-small btn-quiet" on:click=move |_| is_confirming.set(true)>
              {move || i18n.t("admin-calendars-access-revoke")}
            </button>
          }
        >
          <span>{move || i18n.t("admin-calendars-access-revoke-question")}</span>
          " "
          <button
            type="button"
            class="btn btn-small btn-danger"
            on:click=move |_| {
              is_confirming.set(false);
              state.write(|backend| backend.admin_revoke_user_calendar_access(user, id));
            }
          >
            {move || i18n.t("admin-calendars-access-revoke-yes")}
          </button>
          <button type="button" class="btn btn-small" on:click=move |_| is_confirming.set(false)>
            {move || i18n.t("cancel")}
          </button>
        </Show>
      </p>
    </li>
  }
}

/// The months typed, if they are a whole number.
fn parse_months(text: &str) -> Option<u32> {
  text.trim().parse().ok()
}

fn space_id(raw: i64) -> Option<SpaceId> {
  use teamcraft_proto::{Id, Snowflake};
  Snowflake::new(raw).ok().map(SpaceId::from_snowflake)
}

/// A person's name as the console knows it; their ID while it doesn't.
fn person_name(people: &[crate::admin::AdminUser], user: UserId) -> String {
  people
    .iter()
    .find(|person| person.user.id == user)
    .map_or_else(|| user.to_string(), |person| person.user.display_name.clone())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn months_are_whole_numbers() {
    assert_eq!(parse_months(" 12 "), Some(12));
    assert_eq!(parse_months("1.5"), None);
    assert_eq!(parse_months(""), None);
  }
}
