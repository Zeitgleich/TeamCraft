//! "Share calendar" (docs/calendar.md §5.4): the owner gives people of the team access to one of
//! their personal calendars, as "All details" or "Edit", changes it and takes it away. Everything
//! shown is what the owner's devices signed, with this device's open decisions laid over it
//! ([`CalendarSharingView`]); a change shows once the core has it, never before.

use std::collections::HashSet;

use leptos::html;
use leptos::prelude::*;
use teamcraft_client_api::calendar::view::{
  CalendarCommand, CalendarSharingView, ProtectionView, SharedEntries, SharedPersonState, SharedPersonView,
};
use teamcraft_proto::{CalendarId, CalendarShareLevel, UserId};

use crate::components::avatar::{Avatar, AvatarSize};
use crate::components::calendar_view::calendar_label;
use crate::components::icons::{Icon, IconName};
use crate::components::modal::Modal;
use crate::components::pending_button::PendingButton;
use crate::components::people_picker::PeoplePicker;
use crate::feedback::{PendingAction, failure_message};
use crate::i18n::use_i18n;
use crate::model::User;
use crate::state::use_app_state;

/// The levels on offer, the weaker one first.
const LEVELS: [CalendarShareLevel; 2] = [CalendarShareLevel::Read, CalendarShareLevel::Edit];

#[component]
pub fn CalendarShareDialog(calendar: CalendarId) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  // `None` once the calendar is gone (deleted on another device).
  let maybe_view = Memo::new(move |_| {
    state.read(|backend| {
      backend
        .calendars()
        .into_iter()
        .find(|view| view.id == calendar && view.can_manage)
    })
  });
  let title = move || {
    let name = maybe_view
      .get()
      .map(|view| calendar_label(state, i18n, &view))
      .unwrap_or_default();
    i18n.t_with("calendar-people-title", &[("name", &name)])
  };
  // Shared with people or used in other apps, not both.
  let is_in_apps = Memo::new(move |_| {
    maybe_view.with(|view| {
      view
        .as_ref()
        .is_some_and(|view| view.protection != ProtectionView::Encrypted)
    })
  });
  let sharing = Memo::new(
    move |_| match maybe_view.get().and_then(|view| view.maybe_sharing) {
      Some(CalendarSharingView::Mine { people, entries }) => (people, entries),
      _ => (Vec::new(), SharedEntries::All),
    },
  );
  // Whoever was picked here from the directory has a name before the workspace's list knows them.
  let met = RwSignal::new(Vec::<User>::new());
  view! {
    <Modal labelled_by="cal-share-title">
      <header class="modal-head">
        <h2 id="cal-share-title">{title}</h2>
        <button type="button" class="icon-btn" aria-label=move || i18n.t("close") title=move || i18n.t("close") on:click=move |_| state.close_overlay()>
          <Icon name=IconName::Close />
        </button>
      </header>
      <div class="modal-body">
        <Show
          when=move || !is_in_apps.get() && maybe_view.with(Option::is_some)
          fallback=move || view! {
            <p role="note">{move || i18n.t(if is_in_apps.get() { "calendar-people-in-apps" } else { "calendar-people-gone" })}</p>
          }
        >
          <ShareForm calendar=calendar sharing=sharing met=met />
          <PeopleWithAccess calendar=calendar sharing=sharing met=met />
        </Show>
      </div>
      <footer class="modal-foot">
        <span class="grow"></span>
        <button type="button" class="btn" on:click=move |_| state.close_overlay()>{move || i18n.t("close")}</button>
      </footer>
    </Modal>
  }
}

/// Picks people and their level, and gives them access. Needs the server: a failure stays here
/// with the people picked.
#[component]
fn ShareForm(
  calendar: CalendarId,
  sharing: Memo<(Vec<SharedPersonView>, SharedEntries)>,
  met: RwSignal<Vec<User>>,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let chosen = RwSignal::new(Vec::<User>::new());
  let level = RwSignal::new(CalendarShareLevel::Read);
  let pending = PendingAction::new();
  let have_access = Signal::derive(move || {
    sharing.with(|(people, _)| {
      people
        .iter()
        .map(|person| person.user_id)
        .collect::<HashSet<UserId>>()
    })
  });
  // A new picker, with an empty search, once everybody picked has access.
  let round = RwSignal::new(0_u32);
  // Who got access leaves the picked ones, also when a later one of them failed.
  Effect::new(move |_| {
    let have_access = have_access.get();
    if chosen.with_untracked(|people| people.iter().any(|person| have_access.contains(&person.id))) {
      chosen.update(|people| people.retain(|person| !have_access.contains(&person.id)));
      if chosen.with_untracked(Vec::is_empty) {
        round.update(|round| *round += 1);
        // To the result, not back into the search: that would open a phone's keyboard.
        request_animation_frame(|| focus_element("cal-share-people"));
      }
    }
  });
  let share = move || {
    let people = chosen.get_untracked();
    if people.is_empty() {
      return;
    }
    met.update(|met| met.extend(people.iter().cloned()));
    let level = level.get_untracked();
    pending.run(move || {
      state.write(|backend| {
        for person in people {
          backend.calendar_command(CalendarCommand::ShareCalendar {
            calendar,
            user: person.id,
            level: level.clone(),
          });
        }
      })
    });
  };
  view! {
    {move || {
      round.get();
      view! {
        <PeoplePicker
          chosen=chosen
          chosen_label_key="calendar-people-chosen"
          allows_guest_accounts=false
          already_in=have_access
          already_in_key="calendar-people-already"
          hides_already_in=true
          on_submit=Callback::new(move |()| share())
        />
      }
    }}
    <div class="cal-share-line">
      <label for="cal-share-level">{move || i18n.t("calendar-people-level")}</label>
      <LevelSelect
        id="cal-share-level"
        level=level.into()
        is_disabled=Signal::derive(move || pending.is_pending())
        on_pick=Callback::new(move |picked| level.set(picked))
      />
      <span class="grow"></span>
      <PendingButton
        pending=pending
        class="btn btn-primary"
        is_disabled=Signal::derive(move || chosen.with(Vec::is_empty))
        on_click=move |_| share()
      >
        {move || i18n.t("calendar-people-share")}
      </PendingButton>
    </div>
    <ShareFailure pending=pending />
    <p class="muted-text">{move || i18n.t("calendar-people-hint")}</p>
  }
}

#[component]
fn PeopleWithAccess(
  calendar: CalendarId,
  sharing: Memo<(Vec<SharedPersonView>, SharedEntries)>,
  met: RwSignal<Vec<User>>,
) -> impl IntoView {
  let i18n = use_i18n();
  let ids = Memo::new(move |_| {
    sharing.with(|(people, _)| people.iter().map(|person| person.user_id).collect::<Vec<_>>())
  });
  let maybe_progress = Memo::new(move |_| {
    sharing.with(|(people, entries)| {
      let has_readers = people
        .iter()
        .any(|person| person.state != SharedPersonState::Withdrawing);
      match entries {
        SharedEntries::Sealing if has_readers => Some(("calendar-people-sealing", true)),
        SharedEntries::Waiting if has_readers => Some(("calendar-people-entries-wait", false)),
        _ => None,
      }
    })
  });
  view! {
    <Show when=move || !ids.with(Vec::is_empty)>
      <h3 class="cal-share-heading" id="cal-share-people" tabindex="-1">{move || i18n.t("calendar-people-access")}</h3>
      <ul class="settings-member-list" aria-labelledby="cal-share-people">
        <For each=move || ids.get() key=|id| *id let:user>
          <PersonRow calendar=calendar user=user sharing=sharing met=met />
        </For>
      </ul>
    </Show>
    <p class="hint" role="status">
      {move || maybe_progress.get().map(|(key, is_running)| view! {
        {is_running.then(|| view! { <span class="spinner" aria-hidden="true"></span>" " })}
        {move || i18n.t(key)}
      })}
    </p>
  }
}

/// Somebody with access: their level to change, a button to take the access away, and below what
/// their access waits for.
#[component]
fn PersonRow(
  calendar: CalendarId,
  user: UserId,
  sharing: Memo<(Vec<SharedPersonView>, SharedEntries)>,
  met: RwSignal<Vec<User>>,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let pending = PendingAction::new();
  let person = Memo::new(move |_| {
    sharing.with(|(people, _)| people.iter().find(|person| person.user_id == user).cloned())
  });
  let level = Signal::derive(move || {
    person
      .get()
      .map_or(CalendarShareLevel::Read, |person| person.level)
  });
  let access = Memo::new(move |_| person.with(|person| person.as_ref().map(|person| person.state)));
  let maybe_user = Memo::new(move |_| {
    state
      .read(|backend| backend.user(user))
      .or_else(|| met.with(|met| met.iter().find(|met| met.id == user).cloned()))
  });
  let name = move || {
    maybe_user.with(|user| {
      user
        .as_ref()
        .map_or_else(|| i18n.t("calendar-someone"), |user| user.display_name.clone())
    })
  };
  let remove_label = move || i18n.t_with("calendar-people-remove", &[("name", &name())]);
  let level_id = format!("cal-share-level-{user}");
  let level_label = move || i18n.t_with("calendar-people-level-of", &[("name", &name())]);
  let is_locked =
    Signal::derive(move || pending.is_pending() || access.get() == Some(SharedPersonState::Withdrawing));
  // Not while the change runs: then the state is on its way to the next one.
  let maybe_note = move || {
    if pending.is_pending() {
      return None;
    }
    match access.get()? {
      SharedPersonState::NoDevice => Some("calendar-people-no-device"),
      SharedPersonState::Granting => Some("calendar-people-granting"),
      SharedPersonState::Withdrawing => Some("calendar-people-withdrawing"),
      SharedPersonState::Active | SharedPersonState::Unknown => None,
    }
  };
  view! {
    <li class="settings-member cal-share-person">
      {move || maybe_user.get().map(|user| view! { <Avatar user=user size=AvatarSize::Small /> })}
      <span class="member-name cal-share-name" translate="no" title=name>{name}</span>
      <Show when=move || pending.is_pending() fallback=|| ()>
        <span class="spinner" role="status" aria-label=move || i18n.t("action-running")></span>
      </Show>
      <label class="visually-hidden" for=level_id.clone()>{level_label}</label>
      <LevelSelect
        id=level_id
        level=level
        is_disabled=is_locked
        on_pick=Callback::new(move |level| {
          pending.run(move || state.write(|backend| {
            backend.calendar_command(CalendarCommand::ShareCalendar { calendar, user, level })
          }))
        })
      />
      <button
        type="button"
        class="icon-btn icon-btn-small"
        aria-label=remove_label
        title=remove_label
        prop:disabled=move || is_locked.get()
        on:click=move |_| {
          pending.run_and_then(
            move || state.write(|backend| backend.calendar_command(CalendarCommand::WithdrawShare { calendar, user })),
            // The row goes, and the focus with it.
            || focus_element("people-picker-filter"),
          )
        }
      >
        <Icon name=IconName::Close />
      </button>
      {move || maybe_note().map(|key| view! { <p class="settings-member-note hint">{move || i18n.t(key)}</p> })}
      <ShareFailure pending=pending />
    </li>
  }
}

/// "All details" or "Edit". A pick that comes to nothing goes back to the level that stands.
#[component]
fn LevelSelect(
  #[prop(into)] id: String,
  level: Signal<CalendarShareLevel>,
  is_disabled: Signal<bool>,
  on_pick: Callback<CalendarShareLevel>,
) -> impl IntoView {
  let i18n = use_i18n();
  let select = NodeRef::<html::Select>::new();
  // Runs again when the change is over, whichever way it went.
  Effect::new(move |_| {
    let level = level.get();
    if !is_disabled.get()
      && let Some(select) = select.get()
    {
      select.set_value(level.as_str());
    }
  });
  view! {
    <select
      id=id
      node_ref=select
      class="input"
      prop:disabled=move || is_disabled.get()
      on:change=move |ev| on_pick.run(CalendarShareLevel::from(event_target_value(&ev)))
    >
      {LEVELS
        .into_iter()
        .map(|option| {
          let key = level_key(&option);
          view! { <option value=option.as_str().to_owned()>{move || i18n.t(key)}</option> }
        })
        .collect_view()}
    </select>
  }
}

/// Why the last change failed, where it was made; being offline is no toast, so it is said here.
#[component]
fn ShareFailure(pending: PendingAction) -> impl IntoView {
  let i18n = use_i18n();
  move || {
    pending.maybe_failure().map(|failure| {
      view! {
        <p class="field-error settings-member-note" role="alert">{failure_message(i18n, &failure)}</p>
      }
    })
  }
}

fn level_key(level: &CalendarShareLevel) -> &'static str {
  match level {
    CalendarShareLevel::Edit => "calendar-people-level-edit",
    CalendarShareLevel::Read | CalendarShareLevel::Unknown(_) => "calendar-people-level-read",
  }
}

/// Moves the focus to the element, if it is still there.
fn focus_element(id: &str) {
  use wasm_bindgen::JsCast as _;

  let maybe_element = web_sys::window()
    .and_then(|window| window.document())
    .and_then(|document| document.get_element_by_id(id))
    .and_then(|element| element.dyn_into::<web_sys::HtmlElement>().ok());
  if let Some(element) = maybe_element {
    drop(element.focus());
  }
}
