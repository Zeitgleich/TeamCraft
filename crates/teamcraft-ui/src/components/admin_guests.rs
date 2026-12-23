//! The guests tab of the admin console (issue #212): every guest membership, soonest expiry first,
//! with filters and bulk extend and remove. Metadata only; admin.md §3.2.2.

use std::collections::HashSet;

use leptos::prelude::*;
use teamcraft_proto::{
  AdminGuestFilter, AdminGuestResponse, GuestHandoverSelection, ListAdminGuestsQuery, SelectedGuest, SpaceId,
  UserId,
};

use crate::clock::format_date;
use crate::components::admin_console::ListCutNotice;
use crate::components::admin_sponsors::{
  HandoverChoice, HandoverForm, HandoverGroup, HandoverRows, LeftBehindGuests,
};
use crate::components::pending_button::PendingButton;
use crate::feedback::PendingAction;
use crate::i18n::use_i18n;
use crate::reactive::use_debounced;
use crate::state::use_app_state;

/// The wait after the last key before the sponsor search asks the server.
const SEARCH_DEBOUNCE_MS: u64 = 250;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// The element that holds the "Change sponsor" fields, for the focus on a refused submit.
const SPONSOR_FORM_ID: &str = "guest-sponsor-form";

/// One guest membership.
type Key = (SpaceId, UserId);

/// What the panel below the bulk actions asks before it acts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BulkPanel {
  Closed,
  ConfirmRemoval,
  ChangeSponsor,
}

/// `maybe_filter`: what the list opens with.
#[component]
pub fn GuestsOverview(maybe_filter: Option<AdminGuestFilter>) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  // Who can be a sponsor may have changed since the page was last open.
  state.read(|backend| backend.forget_guest_sponsorships(None));
  let query = RwSignal::new(ListAdminGuestsQuery {
    maybe_filter,
    ..ListAdminGuestsQuery::default()
  });
  let selected = RwSignal::new(HashSet::<Key>::new());
  let panel = RwSignal::new(BulkPanel::Closed);
  let sponsor_text = RwSignal::new(String::new());
  let debounced_sponsor = use_debounced(sponsor_text, SEARCH_DEBOUNCE_MS);
  Effect::new(move |_| {
    let mut current = query.get();
    let text = debounced_sponsor.get();
    let text = text.trim();
    current.maybe_sponsor_query = (!text.is_empty()).then(|| text.to_owned());
    state.write(|backend| backend.set_admin_guest_query(current));
  });
  let list = Memo::new(move |_| state.read(|backend| backend.admin_guests()));
  let chosen = move || {
    let picked = selected.get();
    list.with(|list| {
      list
        .guests
        .iter()
        .filter(|guest| picked.contains(&(guest.space_id, guest.user.id)))
        .cloned()
        .collect::<Vec<_>>()
    })
  };
  let extend = move |days: i64| {
    let requests: Vec<_> = chosen()
      .into_iter()
      .filter_map(|guest| {
        let expires_at = guest.maybe_expires_at?;
        Some((guest.space_id, guest.user.id, expires_at.0 + days * DAY_MS))
      })
      .collect();
    state.write(|backend| backend.admin_extend_guests(requests));
    selected.set(HashSet::new());
  };
  let remove = move || {
    let requests: Vec<_> = chosen()
      .into_iter()
      .map(|guest| (guest.space_id, guest.user.id))
      .collect();
    state.write(|backend| backend.admin_remove_guests(requests));
    selected.set(HashSet::new());
    panel.set(BulkPanel::Closed);
  };
  let filter = Memo::new(move |_| query.with(|query| query.maybe_filter.clone()));
  let handover_groups = Memo::new(move |_| groups_by_space(chosen()));
  let spaces = Memo::new(move |_| state.read(|backend| backend.admin_spaces()));
  view! {
    <div class="admin-toolbar guest-filters">
      <label class="field-inline">
        <span>{move || i18n.t("admin-guests-filter")}</span>
        <select class="input" prop:value=move || filter.get().map_or_else(String::new, |filter| filter.as_str().to_owned()) on:change=move |event| {
          let value = event_target_value(&event);
          query.update(|query| query.maybe_filter = (!value.is_empty()).then(|| AdminGuestFilter::from(value)));
        }>
          <option value="">{move || i18n.t("admin-guests-filter-all")}</option>
          <option value="expiring_soon">{move || i18n.t("admin-guests-filter-expiring")}</option>
          <option value="no_sponsor">{move || i18n.t("admin-guests-filter-no-sponsor")}</option>
          <option value="never_signed_in">{move || i18n.t("admin-guests-filter-never")}</option>
        </select>
      </label>
      <label class="field-inline">
        <span>{move || i18n.t("admin-col-space")}</span>
        <select class="input" on:change=move |event| {
          let value = event_target_value(&event);
          query.update(|query| query.maybe_space_id = value.parse().ok());
        }>
          <option value="">{move || i18n.t("admin-guests-any")}</option>
          <For each=move || spaces.get() key=|space| space.id let:space>
            <option value=space.id.to_string() translate="no">{space.name.clone()}</option>
          </For>
        </select>
      </label>
      <label class="field-inline">
        <span>{move || i18n.t("admin-col-sponsor")}</span>
        <input
          class="input"
          type="search"
          name="sponsor"
          autocomplete="off"
          spellcheck="false"
          placeholder=move || i18n.t("admin-guests-sponsor-placeholder")
          prop:value=move || sponsor_text.get()
          on:input=move |event| sponsor_text.set(event_target_value(&event))
        />
      </label>
    </div>
    <Show when=move || filter.get() == Some(AdminGuestFilter::NoSponsor) fallback=|| ()>
      <LeftBehindGuests />
    </Show>
    <Show when=move || !chosen().is_empty() fallback=|| ()>
      <div class="admin-toolbar guest-bulk" role="group" aria-label=move || i18n.t("admin-guests-bulk")>
        <span>{move || i18n.t_count("admin-guests-selected", chosen().len())}</span>
        {move || {
          let without_expiry = chosen().iter().filter(|guest| guest.maybe_expires_at.is_none()).count();
          (without_expiry > 0).then(|| view! { <span class="muted-text small">{move || i18n.t_count("admin-guests-skipped", without_expiry)}</span> })
        }}
        <button type="button" class="btn btn-small" on:click=move |_| extend(30)>{move || i18n.t_count("guest-notice-extend", 30)}</button>
        <button type="button" class="btn btn-small" on:click=move |_| extend(90)>{move || i18n.t_count("guest-notice-extend", 90)}</button>
        <button
          type="button"
          class="btn btn-small"
          aria-expanded=move || (panel.get() == BulkPanel::ChangeSponsor).to_string()
          on:click=move |_| panel.set(BulkPanel::ChangeSponsor)
        >
          {move || i18n.t("admin-sponsor-save")}
        </button>
        <button type="button" class="btn btn-small btn-danger" on:click=move |_| panel.set(BulkPanel::ConfirmRemoval)>{move || i18n.t("admin-guests-remove")}</button>
      </div>
      <Show when=move || panel.get() == BulkPanel::ConfirmRemoval fallback=|| ()>
        <div class="guest-bulk" role="alert">
          <p>{move || i18n.t_count("admin-guests-remove-confirm", chosen().len())}</p>
          <button type="button" class="btn btn-small btn-danger" on:click=move |_| remove()>{move || i18n.t("admin-guests-remove")}</button>
          <button type="button" class="btn btn-small" on:click=move |_| panel.set(BulkPanel::Closed)>{move || i18n.t("cancel")}</button>
        </div>
      </Show>
      <Show when=move || panel.get() == BulkPanel::ChangeSponsor fallback=|| ()>
        <ChangeSponsor
          groups=handover_groups
          on_close=Callback::new(move |()| {
            // May come after the page is gone.
            let _ = panel.try_set(BulkPanel::Closed);
          })
          on_done=Callback::new(move |()| {
            let _ = selected.try_set(HashSet::new());
          })
        />
      </Show>
    </Show>
    <div class="table-wrap">
      <table class="data-table">
        <caption class="visually-hidden">{move || i18n.t("admin-tab-guests")}</caption>
        <thead>
          <tr>
            <th scope="col"><span class="visually-hidden">{move || i18n.t("admin-guests-bulk")}</span></th>
            <th scope="col">{move || i18n.t("admin-col-user")}</th>
            <th scope="col">{move || i18n.t("admin-col-space")}</th>
            <th scope="col">{move || i18n.t("admin-col-sponsor")}</th>
            <th scope="col">{move || i18n.t("admin-col-expires")}</th>
          </tr>
        </thead>
        <tbody>
          <For
            each=move || list.with(|list| list.guests.clone())
            key=|guest| (guest.space_id, guest.user.id, guest.maybe_expires_at, guest.maybe_sponsor.as_ref().map(|sponsor| sponsor.id))
            let:guest
          >
            <GuestRow guest=guest selected=selected />
          </For>
        </tbody>
      </table>
      <Show when=move || list.with(|list| list.guests.is_empty()) fallback=|| ()>
        <p class="empty-state">{move || i18n.t("admin-empty")}</p>
      </Show>
      <ListCutNotice is_cut=Signal::derive(move || list.with(|list| list.has_more)) />
    </div>
  }
}

/// Who takes over the selected guests, one choice per space: a sponsor belongs to the space.
#[component]
fn ChangeSponsor(
  groups: Memo<Vec<HandoverGroup>>,
  on_close: Callback<()>,
  on_done: Callback<()>,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let pending = PendingAction::new();
  let form = HandoverForm::new(HandoverChoice::Required, None);
  let submit = move |_| {
    let message = i18n.t("admin-sponsor-choose-error");
    let Some(handovers) = form.submit(state, SPONSOR_FORM_ID, &groups.get_untracked(), message) else {
      return;
    };
    pending.run_with(
      || state.write(|backend| backend.hand_over_guests(handovers, None)),
      move |maybe_failure| {
        // Refused: the list is read again and the choices stay. Spaces done already change nothing
        // when they are sent once more.
        if maybe_failure.is_none() {
          on_close.run(());
          on_done.run(());
        } else {
          state.try_read(|backend| backend.forget_guest_sponsorships(None));
        }
      },
    );
  };
  view! {
    <div id=SPONSOR_FORM_ID class="last-admin-channels" role="group" aria-label=move || i18n.t("admin-sponsor-save")>
      <HandoverRows groups=groups form=form />
      <div class="handover-actions">
        <PendingButton pending=pending class="btn btn-primary btn-small" on_click=submit>
          {move || i18n.t("admin-sponsor-save")}
        </PendingButton>
        <button type="button" class="btn btn-small" on:click=move |_| on_close.run(())>{move || i18n.t("cancel")}</button>
      </div>
    </div>
  }
}

/// The selected guests by space, in the order of the list, each with the sponsor the list shows: if
/// another admin changed it meanwhile, the server refuses instead of overwriting.
fn groups_by_space(chosen: Vec<AdminGuestResponse>) -> Vec<HandoverGroup> {
  let mut spaces: Vec<(SpaceId, String, Vec<SelectedGuest>)> = Vec::new();
  for guest in chosen {
    let selected = SelectedGuest {
      user_id: guest.user.id,
      maybe_sponsor_user_id: guest.maybe_sponsor.map(|sponsor| sponsor.id),
    };
    match spaces.iter_mut().find(|(space, _, _)| *space == guest.space_id) {
      Some((_, _, guests)) => guests.push(selected),
      None => spaces.push((guest.space_id, guest.space_name, vec![selected])),
    }
  }
  spaces
    .into_iter()
    .map(|(space, space_name, guests)| HandoverGroup {
      field_id: format!("change-sponsor-{space}"),
      space,
      space_name,
      guest_count: u32::try_from(guests.len()).unwrap_or(u32::MAX),
      selection: GuestHandoverSelection::Selected { guests },
      maybe_previous: None,
      invitation_count: 0,
      // The overview is for workspace admins, who manage every space.
      can_hand_over: true,
    })
    .collect()
}

#[component]
fn GuestRow(guest: AdminGuestResponse, selected: RwSignal<HashSet<Key>>) -> impl IntoView {
  let i18n = use_i18n();
  let key = (guest.space_id, guest.user.id);
  let name = guest.user.display_name.clone();
  let label = name.clone();
  let expires = guest.maybe_expires_at;
  view! {
    <tr>
      <td>
        <input
          type="checkbox"
          aria-label=move || i18n.t_with("admin-guests-select", &[("name", &label)])
          prop:checked=move || selected.with(|picked| picked.contains(&key))
          on:change=move |event| {
            let is_checked = event_target_checked(&event);
            selected.update(|picked| {
              if is_checked {
                picked.insert(key);
              } else {
                picked.remove(&key);
              }
            });
          }
        />
      </td>
      <th scope="row">
        <span class="row-name" translate="no">{name}</span>
        {(!guest.has_signed_in).then(|| view! { <span class="badge">{move || i18n.t("admin-guests-never")}</span> })}
      </th>
      <td translate="no">{guest.space_name.clone()}</td>
      <td translate="no">
        {match guest.maybe_sponsor {
          Some(sponsor) => sponsor.display_name.into_any(),
          None => view! { <span class="badge badge-warn">{move || i18n.t("admin-guests-no-sponsor")}</span> }.into_any(),
        }}
      </td>
      <td>
        {move || match expires {
          Some(at) => format_date(at.0, i18n.locale().tag()),
          None => i18n.t("admin-guests-no-expiry"),
        }}
      </td>
    </tr>
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn selected_guests_are_handed_over_by_space_with_the_sponsor_shown() {
    let guest = |space: &str, user: &str, maybe_sponsor: Option<&str>| -> AdminGuestResponse {
      serde_json::from_value(serde_json::json!({
        "user": {"id": user, "display_name": "Guest", "kind": "guest"},
        "space_id": space,
        "space_name": "Project A",
        "sponsor": maybe_sponsor.map(|id| serde_json::json!({"id": id, "display_name": "Alex", "kind": "member"})),
        "has_signed_in": true,
      }))
      .unwrap()
    };
    let groups = groups_by_space(vec![
      guest("1", "10", Some("7")),
      guest("2", "11", None),
      guest("1", "12", None),
    ]);
    assert_eq!(groups.len(), 2);
    assert_eq!((groups[0].guest_count, groups[1].guest_count), (2, 1));
    assert_eq!(
      groups[0].selection,
      GuestHandoverSelection::Selected {
        guests: vec![
          SelectedGuest {
            user_id: "10".parse().unwrap(),
            maybe_sponsor_user_id: Some("7".parse().unwrap()),
          },
          SelectedGuest {
            user_id: "12".parse().unwrap(),
            maybe_sponsor_user_id: None,
          },
        ]
      }
    );
  }
}
