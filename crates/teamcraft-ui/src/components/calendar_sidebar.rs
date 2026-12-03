//! The calendar list in the sidebar's place (docs/calendar.md §10.1): the personal calendars, then
//! the team calendars of each space, each with its colour and a check box to show or hide it. The
//! lock badge marks a calendar while it is end-to-end encrypted; a readable one says so (§5.1).
//! Who may manage a calendar sees its menu (rename, archive, delete, the switch to readable with
//! its confirmation); space admins see "New team calendar" for their spaces. Hidden calendars and
//! own colours are the user's synced settings.

use leptos::html;
use leptos::prelude::*;
use teamcraft_client_api::calendar::settings::{CalendarLook, CalendarSettings};
use teamcraft_client_api::calendar::view::{
  CalendarChanges, CalendarCommand, CalendarScope, CalendarSyncState, CalendarView, ColorChange,
  ProtectionView,
};
use teamcraft_proto::{CalendarEditRule, CalendarId, Role};

use crate::channel_access::is_guest;
use crate::components::calendar_colleagues::ColleaguesSection;
use crate::components::calendar_view::{calendar_color, calendar_label};
use crate::components::icons::{Icon, IconName};
use crate::components::link_menu::{focus_first_item_when_open, menu_keydown};
use crate::components::sheet::PopoverBackdrop;
use crate::feedback::PendingAction;
use crate::i18n::use_i18n;
use crate::model::{Space, SpaceId};
use crate::state::{AppState, Overlay, use_app_state};

/// Longest calendar name the form takes.
const MAX_NAME_CHARS: usize = 200;
/// The colours a calendar can take.
const COLORS: [&str; 8] = [
  "#e5484d", "#f76b15", "#ffc53d", "#30a46c", "#12a594", "#0090ff", "#6e56cf", "#d6409f",
];

/// What a calendar's row asks or edits in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowStep {
  Idle,
  Rename,
  Color,
  ConfirmReadable,
  ConfirmEncrypted,
  ConfirmDelete,
}

#[component]
pub fn CalendarSidebar() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let calendars = Memo::new(move |_| state.read(|backend| backend.calendars()));
  let settings = Memo::new(move |_| state.read(|backend| backend.personal_calendar_settings()));
  let spaces = Memo::new(move |_| state.read(|backend| backend.spaces()));
  let personal = Memo::new(move |_| {
    calendars.with(|calendars| {
      calendars
        .iter()
        .filter(|calendar| calendar.scope == CalendarScope::Personal)
        .cloned()
        .collect::<Vec<_>>()
    })
  });
  // "Whole team" (docs/calendar.md §4.2a): shown when there are whole-team calendars, or to the
  // workspace owners and admins who make them; never to guests.
  let whole_team = Memo::new(move |_| {
    calendars.with(|calendars| {
      calendars
        .iter()
        .filter(|calendar| calendar.scope == CalendarScope::Workspace)
        .cloned()
        .collect::<Vec<_>>()
    })
  });
  let can_make_whole_team =
    move || !is_guest(state) && state.read(|backend| backend.my_role()) >= Role::Admin;
  // A space shows when it has team calendars, or when the user may make one there.
  let team_spaces = Memo::new(move |_| {
    let guest = is_guest(state);
    spaces.with(|spaces| {
      spaces
        .iter()
        .filter(|space| {
          !guest
            && (space.can_manage_space
              || calendars.with(|calendars| {
                calendars
                  .iter()
                  .any(|calendar| calendar.scope == CalendarScope::Team { space_id: space.id })
              }))
        })
        .cloned()
        .collect::<Vec<_>>()
    })
  });
  view! {
    <nav class="sidebar calendar-sidebar" aria-label=move || i18n.t("calendar-list")>
      <div class="sidebar-head">
        <h2 class="space-name">{move || i18n.t("calendar-title")}</h2>
      </div>
      <div class="sidebar-scroll">
        <section class="cal-list-section" aria-labelledby="cal-list-personal">
          <h3 class="sb-section-head" id="cal-list-personal">{move || i18n.t("calendar-list-personal")}</h3>
          <ul class="cal-list">
            <For each=move || personal.get() key=|calendar| format!("{calendar:?}") let:calendar>
              <CalendarRow calendar=calendar settings=settings />
            </For>
          </ul>
          <NewCalendar target=NewCalendarIn::Personal />
        </section>
        <Show when=move || !is_guest(state) && (!whole_team.with(Vec::is_empty) || can_make_whole_team())>
          <section class="cal-list-section" aria-labelledby="cal-list-whole-team">
            <h3 class="sb-section-head" id="cal-list-whole-team">{move || i18n.t("calendar-list-whole-team")}</h3>
            <ul class="cal-list">
              <For each=move || whole_team.get() key=|calendar| format!("{calendar:?}") let:calendar>
                <CalendarRow calendar=calendar settings=settings />
              </For>
            </ul>
            // Creating whole-team calendars is for workspace owners and admins: permission-gated.
            <Show when=can_make_whole_team>
              <NewCalendar target=NewCalendarIn::Workspace />
            </Show>
          </section>
        </Show>
        <For each=move || team_spaces.get() key=|space| (space.id, space.name.clone(), space.can_manage_space) let:space>
          <TeamSection space=space calendars=calendars settings=settings />
        </For>
        <ColleaguesSection settings=settings />
        <ConnectEntry />
      </div>
    </nav>
  }
}

#[component]
fn TeamSection(
  space: Space,
  calendars: Memo<Vec<CalendarView>>,
  settings: Memo<CalendarSettings>,
) -> impl IntoView {
  let space_id = space.id;
  let heading_id = format!("cal-list-space-{space_id}");
  let labelled_by = heading_id.clone();
  let list = Memo::new(move |_| {
    calendars.with(|calendars| {
      calendars
        .iter()
        .filter(|calendar| calendar.scope == CalendarScope::Team { space_id })
        .cloned()
        .collect::<Vec<_>>()
    })
  });
  view! {
    <section class="cal-list-section" aria-labelledby=labelled_by>
      <h3 class="sb-section-head" id=heading_id translate="no">{space.name.clone()}</h3>
      <ul class="cal-list">
        <For each=move || list.get() key=|calendar| format!("{calendar:?}") let:calendar>
          <CalendarRow calendar=calendar settings=settings />
        </For>
      </ul>
      // Creating team calendars is for the space's admins (and server admins): permission-gated.
      {space.can_manage_space.then(|| view! { <NewCalendar target=NewCalendarIn::Space(space_id) /> })}
    </section>
  }
}

#[component]
fn CalendarRow(calendar: CalendarView, settings: Memo<CalendarSettings>) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let id = calendar.id;
  let name = calendar_label(state, i18n, &calendar);
  let shown_name = if calendar.name.trim().is_empty() {
    i18n.t("calendar-default-name")
  } else {
    calendar.name.clone()
  };
  let color = Memo::new({
    let calendar = calendar.clone();
    move |_| settings.with(|settings| calendar_color(&calendar, settings))
  });
  let step = RwSignal::new(RowStep::Idle);
  let is_hidden = calendar.is_hidden;
  let checkbox_id = format!("cal-show-{id}");
  let protection = calendar.protection;
  let status = calendar_status(&calendar);
  let can_manage = calendar.can_manage;
  let failed_writes = calendar.failed_writes;
  let maybe_notice = calendar.maybe_protection_notice.clone().map(|notice| {
    let key = match (notice.is_readable, notice.maybe_changed_by.is_some()) {
      (true, true) => "calendar-protection-notice-readable",
      (false, true) => "calendar-protection-notice-encrypted",
      (true, false) => "calendar-protection-notice-readable-own",
      (false, false) => "calendar-protection-notice-encrypted-own",
    };
    let changed_by = notice
      .maybe_changed_by
      .map(|user| {
        state
          .read(|backend| backend.user(user))
          .map(|person| person.display_name)
          .unwrap_or_else(|| i18n.t("calendar-someone"))
      })
      .unwrap_or_default();
    // The quiet line says who and when (docs/calendar.md §7.2).
    let when = crate::clock::format_relative(notice.at_ms, crate::clock::now_ms(), i18n.locale().tag());
    (key, changed_by, when)
  });
  let calendar = StoredValue::new(calendar);
  view! {
    <li class="cal-list-row" class:is-hidden=is_hidden class:is-archived=calendar.with_value(|calendar| calendar.is_archived)>
      <div class="cal-list-line">
        <input
          type="checkbox"
          class="cal-list-check"
          id=checkbox_id.clone()
          style:--cal-color=move || color.get()
          prop:checked=!is_hidden
          on:change=move |ev| {
            let is_shown = event_target_checked(&ev);
            change_look(state, settings, id, |look| look.is_hidden = !is_shown);
          }
        />
        <label class="cal-list-name grow" for=checkbox_id title=name.clone()>
          <span translate="no">{shown_name}</span>
        </label>
        {match protection {
          ProtectionView::Encrypted => view! {
            <span class="cal-badge" title=move || i18n.t("calendar-protection-encrypted")>
              <Icon name=IconName::Lock />
              <span class="visually-hidden">{move || i18n.t("calendar-protection-encrypted")}</span>
            </span>
          }
          .into_any(),
          ProtectionView::ServerReadable | ProtectionView::ServerReadableUnconfirmed => view! {
            <span class="cal-badge is-readable" title=move || i18n.t("calendar-protection-readable")>
              <Icon name=IconName::Eye />
              <span class="visually-hidden">{move || i18n.t("calendar-protection-readable")}</span>
            </span>
          }
          .into_any(),
        }}
        <RowMenu calendar=calendar step=step settings=settings />
      </div>
      {status.map(|key| view! { <p class="cal-list-status muted-text small">{move || i18n.t(key)}</p> })}
      {(failed_writes > 0).then(|| view! {
        <p class="cal-list-status is-error small" role="status">
          <span>{move || i18n.t_count("calendar-writes-failed", failed_writes as usize)}</span>
          <button type="button" class="link-btn" on:click=move |_| state.write(|backend| backend.calendar_command(CalendarCommand::RetryWrites { maybe_calendar: Some(id) }))>
            {move || i18n.t("calendar-retry")}
          </button>
        </p>
      })}
      {maybe_notice.map(|(key, changed_by, when)| view! {
        <p class="cal-list-status muted-text small">{move || format!("{} · {when}", i18n.t_with(key, &[("name", changed_by.as_str())]))}</p>
      })}
      // Only a device restored from a backup alone asks, once (docs/calendar.md §5.1, case 4).
      {(protection == ProtectionView::ServerReadableUnconfirmed).then(|| view! {
        <div class="cal-confirm" role="group" aria-labelledby=format!("cal-unconfirmed-{id}")>
          <p id=format!("cal-unconfirmed-{id}") class="small">{move || i18n.t("calendar-readable-restored")}</p>
          <p class="small muted-text">{move || i18n.t("calendar-readable-consequences")}</p>
          <button type="button" class="btn btn-small" on:click=move |_| state.write(|backend| backend.calendar_command(CalendarCommand::ConfirmReadable { calendar: id }))>
            {move || i18n.t("calendar-readable-keep")}
          </button>
        </div>
      })}
      {move || match step.get() {
        RowStep::Idle => ().into_any(),
        RowStep::Rename => view! { <RenameForm calendar=calendar step=step /> }.into_any(),
        RowStep::Color => view! { <ColorPicker id=id settings=settings step=step is_manager=can_manage /> }.into_any(),
        RowStep::ConfirmReadable => view! {
          <Confirm
            step=step
            text_keys=&["calendar-readable-question", "calendar-readable-consequences"]
            confirm_key="calendar-readable-confirm"
            command=CalendarCommand::SetProtection { calendar: id, is_readable: true }
          />
        }
        .into_any(),
        RowStep::ConfirmEncrypted => view! {
          <Confirm
            step=step
            text_keys=&["calendar-encrypt-question", "calendar-encrypt-consequences"]
            confirm_key="calendar-encrypt-confirm"
            command=CalendarCommand::SetProtection { calendar: id, is_readable: false }
          />
        }
        .into_any(),
        RowStep::ConfirmDelete => view! {
          <Confirm
            step=step
            text_keys=&["calendar-delete-calendar-question"]
            confirm_key="calendar-delete-calendar"
            command=CalendarCommand::DeleteCalendar { calendar: id }
          />
        }
        .into_any(),
      }}
    </li>
  }
}

/// The words below a calendar's name for where its copy stands, if it isn't plainly in sync.
fn calendar_status(calendar: &CalendarView) -> Option<&'static str> {
  // A team calendar whose members group hasn't let this device in yet (e2ee.md §4.15): it can't
  // be written to until a member's device does.
  if calendar.is_waiting_for_access {
    return Some("calendar-status-waiting");
  }
  match calendar.sync {
    CalendarSyncState::Synced if calendar.pending_writes > 0 => Some("calendar-status-pending"),
    CalendarSyncState::Synced => calendar.is_archived.then_some("calendar-status-archived"),
    CalendarSyncState::Stale => Some("calendar-status-updating"),
    CalendarSyncState::Failed => Some("calendar-status-failed"),
  }
}

#[component]
fn RowMenu(
  calendar: StoredValue<CalendarView>,
  step: RwSignal<RowStep>,
  settings: Memo<CalendarSettings>,
) -> impl IntoView {
  let i18n = use_i18n();
  let is_open = RwSignal::new(false);
  let trigger = NodeRef::<html::Button>::new();
  let menu = NodeRef::<html::Div>::new();
  focus_first_item_when_open(is_open, menu);
  let (can_manage, is_default, is_archived, protection, scope, is_creator_only) =
    calendar.with_value(|calendar| {
      (
        calendar.can_manage,
        calendar.is_default,
        calendar.is_archived,
        calendar.protection,
        calendar.scope,
        calendar.edit_rule == CalendarEditRule::CreatorAndAdmins,
      )
    });
  let state = use_app_state();
  let id = calendar.with_value(|calendar| calendar.id);
  // Who made a team calendar readable may encrypt it again, besides its managers (§7.2).
  let me = state.me().id;
  let is_switcher = calendar.with_value(|calendar| {
    calendar.protection != ProtectionView::Encrypted
      && calendar
        .maybe_readable_by
        .as_ref()
        .is_some_and(|readable_by| readable_by.user == me)
  });
  // "Keep private" (docs/calendar.md §6.3): left out of the busy times colleagues see.
  let is_private = move || {
    settings.with(|settings| {
      settings
        .calendars
        .get(&id)
        .is_some_and(|look| look.is_free_busy_excluded)
    })
  };
  // "Tell me about new and changed events" (docs/calendar.md §8): the user's own, per calendar.
  let notifies = move || {
    settings.with(|settings| {
      settings
        .calendars
        .get(&id)
        .is_some_and(|look| look.notifies_changes)
    })
  };
  let go = move |next: RowStep| {
    is_open.set(false);
    step.set(next);
  };
  let item = move |icon: IconName, key: &'static str, next: RowStep| {
    view! {
      <button type="button" class="menu-item" role="menuitem" on:click=move |_| go(next)>
        <Icon name=icon />
        <span class="menu-label">{move || i18n.t(key)}</span>
      </button>
    }
  };
  let archive = move |is_archived: bool| {
    is_open.set(false);
    state.write(|backend| {
      backend.calendar_command(CalendarCommand::ChangeCalendar {
        calendar: id,
        changes: CalendarChanges {
          maybe_name: None,
          color: ColorChange::Keep,
          maybe_is_archived: Some(is_archived),
          maybe_edit_rule: None,
        },
      })
    });
  };
  // docs/calendar.md §4.2b (D6): signed in a new anchor version, so the members follow it.
  let set_creator_only = move |is_on: bool| {
    is_open.set(false);
    state.write(|backend| {
      backend.calendar_command(CalendarCommand::ChangeCalendar {
        calendar: id,
        changes: CalendarChanges {
          maybe_name: None,
          color: ColorChange::Keep,
          maybe_is_archived: None,
          maybe_edit_rule: Some(if is_on {
            CalendarEditRule::CreatorAndAdmins
          } else {
            CalendarEditRule::Everyone
          }),
        },
      })
    });
  };
  view! {
    <div class="menu-anchor">
      <button
        type="button"
        class="icon-btn cal-list-more"
        node_ref=trigger
        aria-haspopup="menu"
        aria-expanded=move || is_open.get().to_string()
        aria-label=move || i18n.t("calendar-list-options")
        title=move || i18n.t("calendar-list-options")
        on:click=move |_| is_open.update(|open| *open = !*open)
      >
        <Icon name=IconName::More />
      </button>
      <Show when=move || is_open.get() fallback=|| ()>
        <PopoverBackdrop on_close=Callback::new(move |()| is_open.set(false)) popover=menu />
        <div
          class="popover menu-popover align-end"
          role="menu"
          node_ref=menu
          aria-label=move || i18n.t("calendar-list-options")
          on:keydown=move |ev| menu_keydown(ev, menu, is_open, trigger)
        >
          {item(IconName::Sun, "calendar-color", RowStep::Color)}
          <button
            type="button"
            class="menu-item"
            role="menuitemcheckbox"
            aria-checked=move || is_private().to_string()
            title=move || i18n.t("calendar-keep-private-hint")
            on:click=move |_| {
              is_open.set(false);
              let is_on = !is_private();
              change_look(state, settings, id, move |look| look.is_free_busy_excluded = is_on);
            }
          >
            <span class="menu-check">{move || is_private().then(|| view! { <Icon name=IconName::Check /> })}</span>
            <span class="menu-label">{move || i18n.t("calendar-keep-private")}</span>
          </button>
          // "Use in another app…" (docs/calendar.md §7.2): the connect dialog for this calendar.
          <button
            type="button"
            class="menu-item"
            role="menuitem"
            on:click=move |_| {
              is_open.set(false);
              state.overlay.set(Overlay::CalendarConnect(Some(id)));
            }
          >
            <Icon name=IconName::Link />
            <span class="menu-label">{move || i18n.t("calendar-use-in-app")}</span>
          </button>
          {(scope != CalendarScope::Personal).then(|| view! {
            <button
              type="button"
              class="menu-item"
              role="menuitemcheckbox"
              aria-checked=move || notifies().to_string()
              on:click=move |_| {
                is_open.set(false);
                let is_on = !notifies();
                change_look(state, settings, id, move |look| look.notifies_changes = is_on);
              }
            >
              <span class="menu-check">{move || notifies().then(|| view! { <Icon name=IconName::Check /> })}</span>
              <span class="menu-label">{move || i18n.t("calendar-notify-changes")}</span>
            </button>
          })}
          {can_manage.then(|| view! {
            {item(IconName::Compose, "calendar-rename", RowStep::Rename)}
            {match protection {
              ProtectionView::Encrypted => item(IconName::Eye, "calendar-make-readable", RowStep::ConfirmReadable).into_any(),
              _ => item(IconName::Lock, "calendar-make-encrypted", RowStep::ConfirmEncrypted).into_any(),
            }}
            {(scope != CalendarScope::Personal).then(|| view! {
              <button
                type="button"
                class="menu-item"
                role="menuitemcheckbox"
                aria-checked=is_creator_only.to_string()
                on:click=move |_| set_creator_only(!is_creator_only)
              >
                <span class="menu-check">{is_creator_only.then(|| view! { <Icon name=IconName::Check /> })}</span>
                <span class="menu-label">{move || i18n.t("calendar-creator-only")}</span>
              </button>
            })}
            {(scope != CalendarScope::Personal).then(|| view! {
              <button type="button" class="menu-item" role="menuitem" on:click=move |_| archive(!is_archived)>
                <Icon name=IconName::Folder />
                <span class="menu-label">{move || i18n.t(if is_archived { "calendar-restore" } else { "calendar-archive" })}</span>
              </button>
            })}
            {(!is_default).then(|| item(IconName::Trash, "calendar-delete-calendar", RowStep::ConfirmDelete))}
          })}
          {(!can_manage && is_switcher).then(|| item(IconName::Lock, "calendar-make-encrypted", RowStep::ConfirmEncrypted))}
        </div>
      </Show>
    </div>
  }
}

#[component]
fn RenameForm(calendar: StoredValue<CalendarView>, step: RwSignal<RowStep>) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let (id, name) = calendar.with_value(|calendar| (calendar.id, calendar.name.clone()));
  let text = RwSignal::new(name);
  let is_refused = RwSignal::new(false);
  let pending = PendingAction::new();
  let field_id = format!("cal-rename-{id}");
  let error_id = format!("{field_id}-error");
  let submit = move |ev: leptos::ev::SubmitEvent| {
    ev.prevent_default();
    let name = text.get_untracked().trim().to_owned();
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
      is_refused.set(true);
      return;
    }
    pending.run_and_then(
      move || {
        state.write(|backend| {
          backend.calendar_command(CalendarCommand::ChangeCalendar {
            calendar: id,
            changes: CalendarChanges {
              maybe_name: Some(name),
              color: ColorChange::Keep,
              maybe_is_archived: None,
              maybe_edit_rule: None,
            },
          })
        })
      },
      move || {
        let _ = step.try_set(RowStep::Idle);
      },
    );
  };
  view! {
    <form class="cal-inline-form" on:submit=submit>
      <label class="visually-hidden" for=field_id.clone()>{move || i18n.t("calendar-name")}</label>
      <input
        id=field_id
        class="input"
        autofocus
        maxlength=MAX_NAME_CHARS.to_string()
        aria-invalid=move || is_refused.get().then_some("true")
        aria-describedby=move || is_refused.get().then(|| format!("cal-rename-{id}-error"))
        prop:value=move || text.get()
        on:input=move |ev| {
          text.set(event_target_value(&ev));
          is_refused.set(false);
        }
        on:keydown=move |ev| {
          if ev.key() == "Escape" {
            step.set(RowStep::Idle);
          }
        }
      />
      <p class="field-error" id=error_id>{move || is_refused.get().then(|| i18n.t("calendar-error-name"))}</p>
      <div class="cal-inline-actions">
        <button type="button" class="btn btn-small" on:click=move |_| step.set(RowStep::Idle)>{move || i18n.t("cancel")}</button>
        <button type="submit" class="btn btn-small btn-primary" prop:disabled=move || pending.is_pending()>{move || i18n.t("calendar-save")}</button>
      </div>
    </form>
  }
}

/// The user's own colour for a calendar; a manager can set the calendar's colour for everyone.
#[component]
fn ColorPicker(
  id: CalendarId,
  settings: Memo<CalendarSettings>,
  step: RwSignal<RowStep>,
  is_manager: bool,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let for_everyone = RwSignal::new(false);
  let pick = move |maybe_color: Option<&'static str>| {
    if for_everyone.get_untracked() {
      state.write(|backend| {
        backend.calendar_command(CalendarCommand::ChangeCalendar {
          calendar: id,
          changes: CalendarChanges {
            maybe_name: None,
            color: match maybe_color {
              Some(color) => ColorChange::Set {
                color: color.to_owned(),
              },
              None => ColorChange::Clear,
            },
            maybe_is_archived: None,
            maybe_edit_rule: None,
          },
        })
      });
    } else {
      change_look(state, settings, id, move |look| {
        look.maybe_color = maybe_color.map(str::to_owned)
      });
    }
    step.set(RowStep::Idle);
  };
  view! {
    <div class="cal-inline-form" role="group" aria-label=move || i18n.t("calendar-color")>
      <div class="cal-colors">
        <button type="button" class="set-chip" on:click=move |_| pick(None)>{move || i18n.t("calendar-color-default")}</button>
        {COLORS
          .into_iter()
          .map(|color| view! {
            <button type="button" class="cal-color-swatch" style:--cal-color=color aria-label=color title=color on:click=move |_| pick(Some(color))></button>
          })
          .collect_view()}
      </div>
      {is_manager.then(|| view! {
        <label class="checkbox small">
          <input type="checkbox" prop:checked=move || for_everyone.get() on:change=move |ev| for_everyone.set(event_target_checked(&ev)) />
          <span>{move || i18n.t("calendar-color-for-everyone")}</span>
        </label>
      })}
      <button type="button" class="btn btn-small" on:click=move |_| step.set(RowStep::Idle)>{move || i18n.t("cancel")}</button>
    </div>
  }
}

/// An inline question with its consequences, before a command that can't be taken back quietly.
#[component]
fn Confirm(
  step: RwSignal<RowStep>,
  text_keys: &'static [&'static str],
  confirm_key: &'static str,
  command: CalendarCommand,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let pending = PendingAction::new();
  let command = StoredValue::new(command);
  view! {
    <div class="cal-confirm" role="alertdialog" aria-label=move || i18n.t(text_keys[0])>
      {text_keys
        .iter()
        .enumerate()
        .map(|(index, key)| {
          let is_detail = index > 0;
          view! { <p class="small" class:muted-text=is_detail>{move || i18n.t(key)}</p> }
        })
        .collect_view()}
      <div class="cal-inline-actions">
        <button type="button" class="btn btn-small" autofocus on:click=move |_| step.set(RowStep::Idle)>{move || i18n.t("cancel")}</button>
        <button
          type="button"
          class="btn btn-small btn-danger"
          prop:disabled=move || pending.is_pending()
          on:click=move |_| {
            let command = command.get_value();
            pending.run_and_then(
              move || state.write(|backend| backend.calendar_command(command)),
              move || {
        let _ = step.try_set(RowStep::Idle);
      },
            );
          }
        >
          {move || i18n.t(confirm_key)}
        </button>
      </div>
    </div>
  }
}

/// "Connect a calendar app…" (docs/calendar.md §7.2): every calendar in an app of the user's choice.
/// Disabled with the reason while the policy allows no calendar apps; guests have no calendars.
#[component]
fn ConnectEntry() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let is_forbidden = Memo::new(move |_| {
    state
      .read(|backend| backend.calendar_access_rules())
      .is_caldav_forbidden()
  });
  view! {
    <Show when=move || !is_guest(state) fallback=|| ()>
      <section class="cal-list-section cal-connect-entry">
        <button
          type="button"
          class="sb-item cal-list-add"
          prop:disabled=move || is_forbidden.get()
          aria-describedby=move || is_forbidden.get().then_some("cal-connect-forbidden")
          on:click=move |_| state.overlay.set(Overlay::CalendarConnect(None))
        >
          <Icon name=IconName::Smartphone />
          <span class="sb-name">{move || i18n.t("calendar-connect-entry")}</span>
        </button>
        <Show when=move || is_forbidden.get() fallback=|| ()>
          <p class="cal-list-status muted-text small" id="cal-connect-forbidden">{move || i18n.t("calendar-connect-forbidden")}</p>
        </Show>
      </section>
    </Show>
  }
}

/// Where "New calendar" makes one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NewCalendarIn {
  Personal,
  /// A team calendar of the space (its admins).
  Space(SpaceId),
  /// A whole-team calendar (workspace owners and admins).
  Workspace,
}

/// "New calendar" (personal), "New team calendar" (a space's admins) or "New whole-team calendar"
/// (workspace owners and admins).
#[component]
fn NewCalendar(target: NewCalendarIn) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let is_open = RwSignal::new(false);
  let text = RwSignal::new(String::new());
  let is_refused = RwSignal::new(false);
  let pending = PendingAction::new();
  let field_id = match target {
    NewCalendarIn::Space(space) => format!("cal-new-{space}"),
    NewCalendarIn::Personal => "cal-new-personal".to_owned(),
    NewCalendarIn::Workspace => "cal-new-whole-team".to_owned(),
  };
  let error_id = format!("{field_id}-error");
  let described = error_id.clone();
  let label_key = match target {
    NewCalendarIn::Space(_) => "calendar-new-team-calendar",
    NewCalendarIn::Personal => "calendar-new-calendar",
    NewCalendarIn::Workspace => "calendar-new-whole-team-calendar",
  };
  let submit = move |ev: leptos::ev::SubmitEvent| {
    ev.prevent_default();
    let name = text.get_untracked().trim().to_owned();
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
      is_refused.set(true);
      return;
    }
    let command = match target {
      NewCalendarIn::Space(space) => CalendarCommand::CreateTeamCalendar {
        space,
        name,
        maybe_color: None,
        edit_rule: CalendarEditRule::Everyone,
      },
      NewCalendarIn::Personal => CalendarCommand::CreatePersonalCalendar {
        name,
        maybe_color: None,
      },
      NewCalendarIn::Workspace => CalendarCommand::CreateWorkspaceCalendar {
        name,
        maybe_color: None,
        edit_rule: CalendarEditRule::Everyone,
      },
    };
    pending.run_and_then(
      move || state.write(|backend| backend.calendar_command(command)),
      move || {
        let _ = text.try_set(String::new());
        let _ = is_open.try_set(false);
      },
    );
  };
  let input_id = field_id.clone();
  view! {
    <Show
      when=move || is_open.get()
      fallback=move || view! {
        <button type="button" class="sb-item cal-list-add" on:click=move |_| is_open.set(true)>
          <Icon name=IconName::Plus />
          <span class="sb-name">{move || i18n.t(label_key)}</span>
        </button>
      }
    >
      <form class="cal-inline-form" on:submit=submit>
        <label for=input_id.clone()>{move || i18n.t(label_key)}</label>
        <input
          id=input_id.clone()
          class="input"
          autofocus
          maxlength=MAX_NAME_CHARS.to_string()
          placeholder=move || i18n.t("calendar-name")
          aria-invalid=move || is_refused.get().then_some("true")
          aria-describedby={
            let described = described.clone();
            move || is_refused.get().then(|| described.clone())
          }
          prop:value=move || text.get()
          on:input=move |ev| {
            text.set(event_target_value(&ev));
            is_refused.set(false);
          }
        />
        <p class="field-error" id=error_id.clone()>{move || is_refused.get().then(|| i18n.t("calendar-error-name"))}</p>
        <div class="cal-inline-actions">
          <button type="button" class="btn btn-small" on:click=move |_| is_open.set(false)>{move || i18n.t("cancel")}</button>
          <button type="submit" class="btn btn-small btn-primary" prop:disabled=move || pending.is_pending()>{move || i18n.t("calendar-create")}</button>
        </div>
      </form>
    </Show>
  }
}

/// Changes the user's own look of a calendar (hidden, colour) in the synced settings.
fn change_look(
  state: AppState,
  settings: Memo<CalendarSettings>,
  id: CalendarId,
  change: impl FnOnce(&mut CalendarLook),
) {
  let mut next = settings.get_untracked();
  let look = next.calendars.entry(id).or_default();
  change(look);
  if *look == CalendarLook::default() {
    next.calendars.remove(&id);
  }
  state.write(|backend| backend.calendar_command(CalendarCommand::SetSettings { settings: next }));
}
