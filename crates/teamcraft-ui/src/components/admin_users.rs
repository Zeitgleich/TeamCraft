use std::collections::HashMap;

use leptos::prelude::*;
use teamcraft_proto::{
  AdminGuestFilter, LastAdminChannel, LastAdminChoice, LastAdminDecision, Permission, Role,
};

use crate::admin::{AdminAccountKind, AdminFocus, AdminSection, AdminUser, AdminUserQuery, DeviceInfo};
use crate::channel_access::{can_in_any_channel_now, can_in_workspace_now};
use crate::clock::{format_relative, now_ms};
use crate::components::admin_console::{ListMore, SectionHeader};
use crate::components::admin_guests::GuestsOverview;
use crate::components::admin_org_recovery::PersonRecoveryView;
use crate::components::admin_reset::{PersonResetView, ResetEncryptionDialog};
use crate::components::admin_save::refusal_text;
use crate::components::admin_sponsors::{
  DeactivateSponsorDialog, HandoverChoice, HandoverForm, LeavingSponsor, leaving_groups,
};
use crate::components::avatar::{Avatar, AvatarSize};
use crate::components::icons::{Icon, IconName};
use crate::components::pending_button::PendingButton;
use crate::components::sliding_indicator::SlidingIndicator;
use crate::components::workspace_dialogs::Dialog;
use crate::feedback::{FailureKind, PendingAction};
use crate::form_errors::{FieldError, FieldErrors, FormErrors};
use crate::i18n::use_i18n;
use crate::model::{ConversationId, DeviceId, UserId};
use crate::reactive::{items_by_key, keyed_item, use_debounced};
use crate::state::{Overlay, use_app_state};

/// The element that holds the "Delete account" dialog's fields, for the focus on a refused submit.
const DELETE_USER_FORM_ID: &str = "delete-user-form";

/// The wait after the last key before the search asks the server.
const SEARCH_DEBOUNCE_MS: u64 = 250;

/// The Users page's lists: people (members and guests with their accounts), guests with their
/// sponsors and expiry, and bots apart from both (issue #2360).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UserTab {
  People,
  Guests,
  Bots,
}

impl UserTab {
  /// The accounts the list asks the server for; the guests tab has a list of its own.
  fn account_kind(self) -> AdminAccountKind {
    match self {
      UserTab::People | UserTab::Guests => AdminAccountKind::People,
      UserTab::Bots => AdminAccountKind::Bots,
    }
  }
}

/// User list, devices and guests with their sponsors.
#[component]
pub fn UsersSection() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  // Reached from what needs attention: the guests nobody is responsible for.
  let maybe_guest_filter = (state.admin_focus.get_untracked() == Some(AdminFocus::GuestsWithoutSponsor))
    .then(|| {
      state.admin_focus.set(None);
      AdminGuestFilter::NoSponsor
    });
  // Reached from the console's search: that person (or bot), found by name, with details open.
  let maybe_focus = match state.admin_focus.get_untracked() {
    Some(AdminFocus::Person { id, name, is_bot }) => {
      state.admin_focus.set(None);
      Some((id, name, is_bot))
    },
    _ => None,
  };
  let tab = RwSignal::new(match maybe_focus {
    Some((_, _, true)) => UserTab::Bots,
    _ if maybe_guest_filter.is_some() => UserTab::Guests,
    _ => UserTab::People,
  });
  let selected = RwSignal::new(maybe_focus.as_ref().map(|(id, _, _)| *id));
  let now = now_ms();
  // The server lists and searches accounts page by page (issue #1241).
  let search = RwSignal::new(match maybe_focus {
    Some((_, name, _)) => name,
    None => state.read(|backend| backend.admin_user_query()).text,
  });
  let debounced = use_debounced(search, SEARCH_DEBOUNCE_MS);
  Effect::new(move |_| {
    let asked = AdminUserQuery {
      text: debounced.get(),
      kind: tab.get().account_kind(),
    };
    state.write(|backend| backend.admin_set_user_query(asked));
  });
  let users = Memo::new(move |_| state.read(|backend| backend.admin_users()));
  let shown = users;
  let selected_user = Memo::new(move |_| {
    selected
      .get()
      .and_then(|id| users.get().into_iter().find(|entry| entry.user.id == id))
  });
  // The detail is built again for another person or when what it offers changes; a refresh that
  // brings new "last seen" times or a presence updates the device list in place, so the pane
  // doesn't flicker and a started confirmation stays (issue #687).
  let detail_key = Memo::new(move |_| {
    selected_user.with(|maybe_entry| {
      maybe_entry.as_ref().map(|entry| {
        (
          entry.user.id,
          entry.user.display_name.clone(),
          entry.user.username.clone(),
          entry.is_active,
          entry.is_in_chats,
          entry.maybe_guest.is_some(),
        )
      })
    })
  });
  let selected_devices = Memo::new(move |_| {
    selected_user.with(|maybe_entry| {
      maybe_entry
        .as_ref()
        .map(|entry| entry.devices.clone())
        .unwrap_or_default()
    })
  });

  view! {
    <SectionHeader
      title=Signal::derive(move || i18n.t("admin-users-title"))
      subtitle=Signal::derive(move || i18n.t("admin-users-subtitle"))
    />
    <div class="admin-toolbar">
      <div class="segmented" role="group" aria-label=move || i18n.t("admin-users-tabs")>
        <SlidingIndicator />
        {[(UserTab::People, "admin-tab-people"), (UserTab::Guests, "admin-tab-guests"), (UserTab::Bots, "admin-tab-bots")]
          .into_iter()
          .map(|(target, key)| {
            view! {
              <button
                aria-pressed=move || (tab.get() == target).to_string()
                on:click=move |_| {
                  if tab.get_untracked() != target {
                    selected.set(None);
                    tab.set(target);
                  }
                }
              >
                {move || i18n.t(key)}
              </button>
            }
          })
          .collect_view()}
      </div>
      <Show when=move || tab.get() != UserTab::Guests fallback=|| ()>
        <label class="visually-hidden" for="admin-user-search">{move || i18n.t("admin-search")}</label>
        <input
          id="admin-user-search"
          class="input"
          type="search"
          name="q"
          autocomplete="off"
          spellcheck="false"
          placeholder=move || i18n.t("admin-search-placeholder")
          prop:value=move || search.get()
          on:input=move |ev| search.set(event_target_value(&ev))
        />
      </Show>
      <span class="grow"></span>
      {move || match tab.get() {
        // Bots come from the integrations that use them: that is where they are made.
        UserTab::Bots => view! {
          <button type="button" class="btn" on:click=move |_| state.open_admin(AdminSection::Integrations)>
            <Icon name=IconName::Terminal />
            <span>{move || i18n.t("admin-bots-where")}</span>
          </button>
        }
        .into_any(),
        UserTab::People | UserTab::Guests => view! {
          <button class="btn" disabled title=move || i18n.t("admin-soon")>
            <Icon name=IconName::Plus />
            <span>{move || if tab.get() == UserTab::Guests { i18n.t("admin-invite-guest") } else { i18n.t("admin-invite-user") }}</span>
          </button>
        }
        .into_any(),
      }}
    </div>
    <Show when=move || tab.get() == UserTab::Bots fallback=|| ()>
      <p class="muted-text small admin-list-hint">{move || i18n.t("admin-bots-hint")}</p>
    </Show>
    <Show when=move || tab.get() == UserTab::Guests fallback=move || {
      view! {
    <div class="admin-split">
      <div class="table-wrap">
        <table class="data-table">
          <caption class="visually-hidden">{move || i18n.t("admin-users-title")}</caption>
          <thead>
            <tr>
              <th scope="col">{move || i18n.t("admin-col-user")}</th>
              <th scope="col">{move || i18n.t("admin-col-role")}</th>
              <th scope="col" class="num">{move || i18n.t("admin-col-devices")}</th>
              <th scope="col">{move || i18n.t("admin-col-last-seen")}</th>
              <th scope="col">{move || i18n.t("admin-col-spaces")}</th>
            </tr>
          </thead>
          <tbody>
            <For each=move || shown.get() key=|entry| (entry.user.id, entry.is_active, entry.device_count) let:entry>
              <UserRow entry=entry selected=selected now=now />
            </For>
          </tbody>
        </table>
        <Show when=move || shown.get().is_empty() fallback=|| ()>
          <p class="empty-state">{move || i18n.t(if tab.get() == UserTab::Bots { "admin-bots-empty" } else { "admin-empty" })}</p>
        </Show>
        <ListMore
          has_more=Signal::derive(move || state.read(|backend| backend.admin_users_have_more()))
          on_more=Callback::new(move |()| state.write(|backend| backend.admin_load_more_users()))
        />
      </div>
      <aside class="detail-pane" aria-label=move || i18n.t("admin-detail-label")>
        {move || match detail_key.with(Option::is_some).then(|| selected_user.get_untracked()).flatten() {
          Some(entry) => view! { <UserDetail entry=entry devices=selected_devices now=now /> }.into_any(),
          None => view! { <p class="empty-state">{move || i18n.t("admin-user-select")}</p> }.into_any(),
        }}
      </aside>
    </div>
      }
    }>
      <GuestsOverview maybe_filter=maybe_guest_filter.clone() />
    </Show>
  }
}

fn role_key(role: &Role) -> &'static str {
  match role {
    Role::Owner => "admin-role-owner",
    Role::Admin => "admin-role-admin",
    Role::Member => "admin-role-member",
    Role::Guest => "admin-role-guest",
    Role::Unknown(_) => "admin-role-unknown",
  }
}

#[component]
fn UserRow(entry: AdminUser, selected: RwSignal<Option<UserId>>, now: i64) -> impl IntoView {
  let i18n = use_i18n();
  let id = entry.user.id;
  let is_selected = move || selected.get() == Some(id);
  let seen = move || format_relative(entry.last_seen, now, i18n.locale().tag());
  let role = role_key(&entry.role);
  let is_bot = entry.user.is_bot;
  let row_name = if entry.user.is_deleted {
    view! { <span class="row-name">{move || i18n.t("user-deleted-name")}</span> }.into_any()
  } else {
    view! { <span class="row-name" translate="no">{entry.user.display_name.clone()}</span> }.into_any()
  };

  view! {
    <tr class:selected=is_selected class:inactive=!entry.is_active>
      <th scope="row">
        <button class="row-button" aria-pressed=move || is_selected().to_string() on:click=move |_| selected.set(Some(id))>
          <Avatar user=entry.user.clone() size=AvatarSize::Small />
          {row_name}
          {(!entry.is_active && !entry.user.is_deleted)
            .then(|| view! { <span class="badge">{move || i18n.t("admin-deactivated")}</span> })}
        </button>
      </th>
      <td><span class="badge">{move || i18n.t(if is_bot { "admin-role-bot" } else { role })}</span></td>
      <td class="num">{entry.device_count}</td>
      <td>{seen}</td>
      <td translate="no">
        {if entry.space_names.is_empty() { entry.space_count.to_string() } else { entry.space_names.join(", ") }}
      </td>
    </tr>
  }
}

#[component]
fn UserDetail(entry: AdminUser, devices: Memo<Vec<DeviceInfo>>, now: i64) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let user_id = entry.user.id;
  // The list carries the count only; the devices load now, once per user (issue #1217).
  state.read(|backend| backend.admin_load_devices(user_id));
  let device_count = entry.device_count;
  let by_id = items_by_key(devices.into(), |device: &DeviceInfo| device.id);
  let pending_device = RwSignal::new(None::<DeviceId>);
  // A bot has no key bag to recover: it signs in with a token, not a device.
  let is_bot = entry.user.is_bot;
  let (_, policy) = state.read(|backend| backend.workspace_policy());
  let is_recovery_covered = if entry.user.is_guest || entry.maybe_guest.is_some() {
    policy.org_recovery.is_enabled_for_guests
  } else {
    policy.org_recovery.is_enabled_for_members
  };
  let has_org_recovery = entry.has_org_recovery;
  let is_active = entry.is_active;
  if entry.user.is_deleted {
    return view! { <DeletedUserDetail /> }.into_any();
  }
  // Still in an encryption group of this device although the server dropped them (#734): the
  // signed removal is still to be done.
  let has_leftovers = state.read(|backend| {
    backend
      .group_leftovers()
      .iter()
      .any(|(_, leftover)| *leftover == user_id)
  });
  let can_remove_from_chats = !entry.is_active && (entry.is_in_chats || has_leftovers);
  // The removals are signed by this client (admin.md §3.2.1); without its keys nothing is offered.
  let can_sign_removals = state.read(|backend| backend.can_remove_from_chats());
  // Admins manage members and guests; only owners manage admins and owners (the server refuses
  // the rest), so the console doesn't offer what would be refused.
  let my_role = state.read(|backend| backend.my_role());
  let may_delete = entry.role < Role::Admin || my_role >= Role::Owner;
  let display_name = entry.user.display_name.clone();
  let is_deleting = move || state.overlay.get() == Overlay::DeleteUser(user_id);
  let reset_name = display_name.clone();
  let is_resetting = move || state.overlay.get() == Overlay::ResetEncryption(user_id);
  // By rank like deleting; nobody resets themselves, and an unfinished reset is carried on above.
  let is_me = state.read(|backend| backend.me().id) == user_id;
  let may_reset = is_active && !is_bot && !is_me && may_delete;
  // Somebody responsible for guests gets a dialog that says so and offers to hand them over; so
  // does everybody whose guests aren't known, for the dialog to find out.
  let can_sponsor = is_active && !is_bot && entry.role != Role::Guest;
  if can_sponsor {
    state.read(|backend| backend.forget_guest_sponsorships(Some(user_id)));
  }
  let is_sponsor = Memo::new(move |_| {
    can_sponsor
      && !matches!(
        state.read(|backend| backend.guest_sponsorships(Some(user_id))),
        Some(Ok(list)) if list.sponsorships.is_empty()
      )
  });
  let is_deactivating = move || state.overlay.get() == Overlay::DeactivateUser(user_id);
  let deactivate_name = display_name.clone();

  view! {
    <h3 translate="no">{entry.user.display_name.clone()}</h3>
    <p class="muted-text" translate="no">{format!("@{}", entry.user.username)}</p>
    <h4 class="detail-heading">{move || i18n.t("admin-devices")}</h4>
    <ul class="device-list">
      <For each=move || devices.get() key=|device| device.id let:device>
        {
          let device_id = device.id;
          let device = keyed_item(by_id, device_id, device);
          let is_pending = move || pending_device.get() == Some(device_id);
          let seen = move || format_relative(device.with(|device| device.last_seen), now, i18n.locale().tag());
          view! {
            <li class="device">
              <Icon name=IconName::Smartphone />
              <div class="device-info">
                <span translate="no">{move || device.with(|device| device.name.clone())}</span>
                <span class="muted-text small">{seen}</span>
              </div>
              <Show
                when=is_pending
                fallback=move || {
                  view! {
                    <button class="btn btn-small" on:click=move |_| pending_device.set(Some(device_id))>
                      {move || i18n.t("admin-device-remove")}
                    </button>
                  }
                }
              >
                <button
                  class="btn btn-small btn-danger"
                  on:click=move |_| {
                    state.write(|backend| backend.remove_device(user_id, device_id));
                    pending_device.set(None);
                  }
                >
                  {move || i18n.t("admin-device-confirm")}
                </button>
                <button class="btn btn-small" on:click=move |_| pending_device.set(None)>
                  {move || i18n.t("cancel")}
                </button>
              </Show>
            </li>
          }
        }
      </For>
      <Show when=move || device_count == 0 && devices.with(Vec::is_empty) fallback=|| ()>
        <li class="muted-text">{move || i18n.t(if is_bot { "admin-bot-no-devices" } else { "admin-no-devices" })}</li>
      </Show>
    </ul>
    {(!is_active).then(|| view! { <h4 class="detail-heading">{move || i18n.t("admin-user-access")}</h4> })}
    <div class="detail-actions">
      {(!is_active).then(|| view! {
        <button class="btn" on:click=move |_| state.write(|backend| backend.set_user_active(user_id, true))>
          {move || i18n.t("admin-reactivate")}
        </button>
      })}
    </div>
    {(!is_bot).then(|| view! {
      <PersonRecoveryView
        user=user_id
        name=display_name.clone()
        is_covered=is_recovery_covered
        has_wrap=has_org_recovery
      />
      <PersonResetView user=user_id name=display_name.clone() />
    })}
    // Issue #958: what can't be taken back sits apart, and says what it does to this person before
    // the click, not after.
    <section class="danger-zone" aria-labelledby="admin-user-danger">
      <h4 id="admin-user-danger" class="detail-heading">{move || i18n.t("admin-user-danger")}</h4>
      {may_reset.then(|| {
        let name = display_name.clone();
        view! {
          <DangerRow
            title_key="admin-reset"
            consequence=Signal::derive(move || {
              if can_sign_removals {
                i18n.t_with("admin-reset-what", &[("name", &name)])
              } else {
                i18n.t("admin-reset-needs-keys")
              }
            })
            confirm_key="admin-reset"
            is_disabled=!can_sign_removals
            on_confirm=Callback::new(move |()| state.overlay.set(Overlay::ResetEncryption(user_id)))
          />
        }
      })}
      {is_active.then(|| {
        let name = display_name.clone();
        move || {
          let what_name = name.clone();
          let consequence = Signal::derive(move || i18n.t_with("admin-deactivate-what", &[("name", &what_name)]));
          if is_sponsor.get() {
            return view! {
              <DangerRow
                title_key="admin-deactivate"
                consequence=consequence
                confirm_key="admin-deactivate-confirm"
                on_confirm=Callback::new(move |()| state.overlay.set(Overlay::DeactivateUser(user_id)))
              />
            }
            .into_any();
          }
          let name = name.clone();
          view! {
            <DangerRow
              title_key="admin-deactivate"
              consequence=consequence
              maybe_question=Signal::derive(move || i18n.t_with("admin-deactivate-question", &[("name", &name)]))
              confirm_key="admin-deactivate-confirm"
              on_confirm=Callback::new(move |()| state.write(|backend| backend.set_user_active(user_id, false)))
            />
          }
          .into_any()
        }
      })}
      {(!is_active && !can_remove_from_chats).then(|| view! {
        <p class="muted-text small">{move || i18n.t("admin-deactivated-done")}</p>
      })}
      {can_remove_from_chats.then(|| {
        let name = display_name.clone();
        view! {
          <DangerRow
            title_key="admin-remove-from-chats"
            consequence=Signal::derive({
              let name = name.clone();
              move || {
                if can_sign_removals {
                  i18n.t_with("admin-remove-from-chats-what", &[("name", &name)])
                } else {
                  i18n.t("admin-remove-from-chats-needs-keys")
                }
              }
            })
            maybe_question=Signal::derive(move || i18n.t_with("admin-remove-from-chats-question", &[("name", &name)]))
            confirm_key="admin-remove-from-chats-confirm"
            is_disabled=!can_sign_removals
            on_confirm=Callback::new(move |()| state.write(|backend| backend.remove_user_from_chats(user_id)))
          />
        }
      })}
      {may_delete.then(|| {
        let name = display_name.clone();
        view! {
          <DangerRow
            title_key="admin-delete-user"
            consequence=Signal::derive(move || {
              if can_sign_removals {
                i18n.t_with("admin-delete-user-what", &[("name", &name)])
              } else {
                i18n.t("admin-delete-user-needs-keys")
              }
            })
            confirm_key="admin-delete-user"
            is_disabled=!can_sign_removals
            on_confirm=Callback::new(move |()| state.overlay.set(Overlay::DeleteUser(user_id)))
          />
        }
      })}
    </section>
    <Show when=is_resetting fallback=|| ()>
      <ResetEncryptionDialog user=user_id name=reset_name.clone() />
    </Show>
    <Show when=is_deactivating fallback=|| ()>
      <DeactivateSponsorDialog user=user_id name=deactivate_name.clone() />
    </Show>
    <Show when=is_deleting fallback=|| ()>
      <DeleteUserDialog user=user_id name=display_name.clone() />
    </Show>
  }
  .into_any()
}

/// A deleted account: only its tombstone is left, nothing to manage.
#[component]
fn DeletedUserDetail() -> impl IntoView {
  let i18n = use_i18n();
  view! {
    <h3>{move || i18n.t("user-deleted-name")}</h3>
    <p class="muted-text">{move || i18n.t("admin-user-deleted")}</p>
  }
}

/// One action that is hard or impossible to take back: its name, what it does to this person, and
/// a button. With `maybe_question` the button first asks in place ("Deactivate Alex?") and acts on
/// the second, red button; without, it acts at once (a dialog of its own asks).
#[component]
fn DangerRow(
  title_key: &'static str,
  #[prop(into)] consequence: Signal<String>,
  #[prop(optional)] maybe_question: Option<Signal<String>>,
  confirm_key: &'static str,
  #[prop(optional)] is_disabled: bool,
  on_confirm: Callback<()>,
) -> impl IntoView {
  let i18n = use_i18n();
  let is_asking = RwSignal::new(false);
  let confirm_button = NodeRef::<leptos::html::Button>::new();
  // The button that asked is gone: the focus moves to the one that acts, not to the page.
  Effect::new(move |_| {
    if is_asking.get()
      && let Some(button) = confirm_button.get()
    {
      drop(button.focus());
    }
  });
  let consequence_id = format!("{title_key}-what");
  let start = move |_| match maybe_question {
    Some(_) => is_asking.set(true),
    None => on_confirm.run(()),
  };
  view! {
    <div class="danger-row">
      <div class="danger-row-text">
        <strong>{move || i18n.t(title_key)}</strong>
        <p id=consequence_id.clone() class="muted-text small">{move || consequence.get()}</p>
      </div>
      <Show
        when=move || is_asking.get()
        fallback=move || {
          let consequence_id = consequence_id.clone();
          view! {
            <button class="btn danger-row-start" disabled=is_disabled aria-describedby=consequence_id on:click=start>
              {move || i18n.t(title_key)}
            </button>
          }
        }
      >
        <div class="danger-row-confirm" role="group" aria-label=move || maybe_question.map(|question| question.get())>
          <span>{move || maybe_question.map(|question| question.get())}</span>
          <button
            class="btn btn-danger"
            node_ref=confirm_button
            on:click=move |_| {
              on_confirm.run(());
              is_asking.set(false);
            }
          >
            {move || i18n.t(confirm_key)}
          </button>
          <button class="btn" on:click=move |_| is_asking.set(false)>{move || i18n.t("cancel")}</button>
        </div>
      </Show>
    </div>
  }
}

/// "Delete account" (admin.md §3.2.1): explains deactivating versus deleting and what happens to
/// direct messages, lists the channels where the person is the only channel admin with a choice for
/// each (a member who becomes channel admin, or deleting the channel; issue #2784), and deletes
/// only once the admin typed the account's name and chose for every channel. Guests the person is
/// responsible for can get a new sponsor first (issue #212). Rendered by the
/// console while the overlay is open, so it closes like every dialog (Escape, backdrop, Cancel).
#[component]
fn DeleteUserDialog(user: UserId, name: String) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let typed = RwSignal::new(String::new());
  let pending = PendingAction::new();
  // The guests get their new sponsors first; the deletion starts only once that is done.
  let handing_over = PendingAction::new();
  let handover = HandoverForm::new(HandoverChoice::Optional, Some(user));
  state.read(|backend| backend.forget_guest_sponsorships(Some(user)));
  let guests = leaving_groups(state, user);
  let errors = FormErrors::new();
  // What the admin chose per channel: a `<select>` value ([`LastAdminPick`]).
  let picks = RwSignal::new(HashMap::<ConversationId, String>::new());
  // Read fresh each time the dialog opens, and again after a deletion failed halfway.
  let reads = RwSignal::new(0_u32);
  state.read(|backend| backend.forget_last_admin_channels(user));
  let channels = Memo::new(move |_| {
    reads.track();
    state.read(|backend| backend.last_admin_channels(user))
  });
  // What this admin may choose, by the permission scheme: asked before anything starts, so no step
  // is refused halfway for want of a right (security review of #2784).
  let rights = LastAdminRights {
    may_assign: can_in_workspace_now(state, &Permission::ManageWorkspace),
    may_delete: can_in_any_channel_now(state, &Permission::DeleteChannel),
  };
  let expected = name.trim().to_owned();
  let is_name_confirmed = Signal::derive(move || !expected.is_empty() && typed.get().trim() == expected);
  let is_list_ready = Signal::derive(move || {
    matches!(channels.get(), Some(Ok(_)))
      && state.read(|backend| backend.guest_sponsorships(Some(user)).is_some())
  });
  let decide = move || {
    let listed = match channels.get_untracked() {
      Some(Ok(listed)) => listed,
      _ => Vec::new(),
    };
    picks.with_untracked(|picks| {
      last_admin_decisions(&listed, picks, rights, &|problem| {
        i18n.t(match problem {
          LastAdminProblem::Unchosen => "admin-delete-user-choose-error",
          LastAdminProblem::NotAllowed => "admin-delete-user-not-allowed",
        })
      })
    })
  };
  let on_pick = move |channel: ConversationId, value: String| {
    picks.update(|picks| drop(picks.insert(channel, value)));
    if let Err(found) = decide() {
      errors.follow(found);
    } else {
      errors.follow(FieldErrors::default());
    }
  };
  let prompt_name = name.clone();
  let title_name = name.clone();
  let sponsor_name = name.clone();
  let delete = move |decisions: Vec<LastAdminDecision>| {
    pending.run_with(
      || state.write(|backend| backend.delete_user(user, decisions)),
      move |maybe_failure| {
        // Deleted, only the new admins aren't confirmed: the toast names the channels.
        let is_deleted =
          maybe_failure.is_none_or(|failure| failure.kind == FailureKind::HandoverNotConfirmed);
        if !is_deleted {
          // Some channels may be settled now; the list shows what is left.
          state.try_read(|backend| backend.forget_last_admin_channels(user));
          let _ = reads.try_update(|reads| *reads += 1);
        } else if state.overlay.try_get_untracked() == Some(Overlay::DeleteUser(user)) {
          state.close_overlay();
        }
      },
    );
  };
  view! {
    <Dialog title_key="admin-delete-user-title" class="modal-small">
      <div id=DELETE_USER_FORM_ID>
        <p>{move || i18n.t("admin-delete-user-explain")}</p>
        <p><strong>{move || i18n.t("admin-delete-user-dms")}</strong></p>
        {move || match channels.get() {
          None => view! {
            <p class="muted-text small" role="status">{i18n.t("admin-delete-user-channels-loading")}</p>
          }
          .into_any(),
          Some(Err(detail)) => view! {
            <p class="auth-alert" role="alert">{refusal_text(i18n, Some(detail))}</p>
          }
          .into_any(),
          Some(Ok(listed)) if listed.is_empty() => ().into_any(),
          Some(Ok(listed)) => {
            let title_name = title_name.clone();
            view! {
              <section class="last-admin-channels" aria-labelledby="last-admin-title">
                <h4 id="last-admin-title" class="detail-heading">
                  {i18n.t_with("admin-delete-user-channels-title", &[("name", &title_name)])}
                </h4>
                <p class="muted-text small">{i18n.t("admin-delete-user-channels-hint")}</p>
                <ul class="last-admin-list">
                  {listed
                    .into_iter()
                    .map(|channel| view! { <LastAdminRow channel=channel rights=rights picks=picks errors=errors on_pick=on_pick /> })
                    .collect_view()}
                </ul>
              </section>
            }
            .into_any()
          },
        }}
        <LeavingSponsor user=user name=sponsor_name groups=guests form=handover />
        <label for="delete-user-name" translate="no">
          {move || i18n.t_with("admin-delete-user-type-name", &[("name", &prompt_name)])}
        </label>
        <input
          id="delete-user-name"
          class="input"
          data-autofocus
          autocomplete="off"
          spellcheck="false"
          prop:value=move || typed.get()
          on:input=move |ev| typed.set(event_target_value(&ev))
        />
      </div>
      <footer class="modal-foot">
        <span class="grow muted-text small" role="status">
          {move || handing_over.is_pending().then(|| i18n.t("admin-sponsor-running"))}
        </span>
        <button type="button" class="btn" on:click=move |_| state.close_overlay()>{move || i18n.t("cancel")}</button>
        <PendingButton
          pending=pending
          class="btn btn-danger"
          is_disabled=Signal::derive(move || !is_name_confirmed.get() || !is_list_ready.get() || handing_over.is_pending())
          on_click=move |_| {
            if !is_name_confirmed.get_untracked() {
              return;
            }
            let decisions = match decide() {
              Ok(decisions) => decisions,
              Err(found) => {
                errors.refuse(DELETE_USER_FORM_ID, found);
                return;
              },
            };
            let message = i18n.t("admin-sponsor-choose-error");
            let Some(handovers) = handover.submit(state, DELETE_USER_FORM_ID, &guests.get_untracked(), message) else {
              return;
            };
            if handovers.is_empty() {
              delete(decisions);
              return;
            }
            handing_over.run_with(
              || state.write(|backend| backend.hand_over_guests(handovers, None)),
              move |maybe_failure| {
                state.try_read(|backend| backend.forget_guest_sponsorships(Some(user)));
                // Closed meanwhile: nothing is deleted.
                if maybe_failure.is_none()
                  && state.overlay.try_get_untracked() == Some(Overlay::DeleteUser(user))
                {
                  delete(decisions);
                }
              },
            );
          }
        >
          {move || i18n.t("admin-delete-user-confirm")}
        </PendingButton>
      </footer>
    </Dialog>
  }
}

/// One channel of the "Delete account" dialog where the person is the only channel admin: its name,
/// how many others are in it, and the choice between a member who becomes channel admin and
/// deleting the channel. No choice is made for the admin: deleting a channel can't be undone.
#[component]
fn LastAdminRow(
  channel: LastAdminChannel,
  rights: LastAdminRights,
  picks: RwSignal<HashMap<ConversationId, String>>,
  errors: FormErrors,
  on_pick: impl Fn(ConversationId, String) + Copy + 'static,
) -> impl IntoView {
  let i18n = use_i18n();
  let id = channel.id;
  let field_id = last_admin_field_id(id);
  let hint_id = format!("{field_id}-hint");
  let name = channel
    .maybe_name
    .clone()
    .filter(|name| !name.trim().is_empty())
    .unwrap_or_else(|| i18n.t("admin-delete-user-channel-unnamed"));
  let others = usize::try_from(channel.other_member_count).unwrap_or(usize::MAX);
  let candidates = if rights.may_assign {
    channel.candidates
  } else {
    Vec::new()
  };
  let maybe_note = match (candidates.is_empty(), rights.may_delete) {
    (true, false) => Some("admin-delete-user-not-allowed"),
    (true, true) if !rights.may_assign => None,
    (true, true) => Some("admin-delete-user-channel-only-delete"),
    (false, _) => None,
  };
  let others_text = i18n.t_count("admin-delete-user-channel-others", others);
  let hint = match maybe_note {
    Some(key) => format!("{others_text} {}", i18n.t(key)),
    None => others_text,
  };
  let described = {
    let field_id = field_id.clone();
    let hint_id = hint_id.clone();
    move || match errors.described(field_id.clone())() {
      Some(error_id) => format!("{error_id} {hint_id}"),
      None => hint_id.clone(),
    }
  };
  view! {
    <li class="last-admin-row">
      <label for=field_id.clone() class="last-admin-name" translate="no">{name}</label>
      <p id=hint_id class="muted-text small">{hint}</p>
      <select
        id=field_id.clone()
        class="input"
        aria-invalid=errors.invalid(field_id.clone())
        aria-describedby=described
        prop:value=move || picks.with(|picks| picks.get(&id).cloned().unwrap_or_default())
        on:change=move |ev| on_pick(id, event_target_value(&ev))
      >
        <option value="">{i18n.t("admin-delete-user-channel-choose")}</option>
        {candidates
          .into_iter()
          .map(|candidate| {
            let label = i18n.t_with("admin-delete-user-pass-to", &[("name", &candidate.display_name)]);
            view! { <option value=LastAdminPick::PassTo(candidate.user_id).value() translate="no">{label}</option> }
          })
          .collect_view()}
        {rights
          .may_delete
          .then(|| {
            view! {
              <option value=LastAdminPick::DeleteChannel.value()>{i18n.t("admin-delete-user-delete-channel")}</option>
            }
          })}
      </select>
      <FieldError errors=errors field=field_id />
    </li>
  }
}

/// The field of one channel's choice in the "Delete account" dialog.
fn last_admin_field_id(channel: ConversationId) -> String {
  format!("last-admin-{channel}")
}

/// Which choices this admin's role allows in the "Delete account" dialog: handing a channel over
/// takes `manage_workspace` (the server's owner assignment), deleting it `delete_channel`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LastAdminRights {
  may_assign: bool,
  may_delete: bool,
}

/// Why a channel of the "Delete account" dialog has no usable choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LastAdminProblem {
  Unchosen,
  /// This admin may neither hand it over nor delete it.
  NotAllowed,
}

/// A choice of the "Delete account" dialog as its `<select>` value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LastAdminPick {
  PassTo(UserId),
  DeleteChannel,
}

impl LastAdminPick {
  fn value(self) -> String {
    match self {
      Self::PassTo(user) => format!("user:{user}"),
      Self::DeleteChannel => "delete".to_owned(),
    }
  }

  /// `None` for no choice yet, a member the channel doesn't list, or a choice `rights` don't allow.
  fn parse(value: &str, channel: &LastAdminChannel, rights: LastAdminRights) -> Option<Self> {
    if value == "delete" {
      return rights.may_delete.then_some(Self::DeleteChannel);
    }
    if !rights.may_assign {
      return None;
    }
    let user = value.strip_prefix("user:")?;
    channel
      .candidates
      .iter()
      .find(|candidate| candidate.user_id.to_string() == user)
      .map(|candidate| Self::PassTo(candidate.user_id))
  }
}

/// What the admin chose for every listed channel, or an error at each channel without a choice.
fn last_admin_decisions(
  listed: &[LastAdminChannel],
  picks: &HashMap<ConversationId, String>,
  rights: LastAdminRights,
  message: &dyn Fn(LastAdminProblem) -> String,
) -> Result<Vec<LastAdminDecision>, FieldErrors> {
  let mut decisions = Vec::new();
  let mut found = FieldErrors::default();
  for channel in listed {
    let maybe_pick = picks
      .get(&channel.id)
      .and_then(|value| LastAdminPick::parse(value, channel, rights));
    match maybe_pick {
      Some(pick) => decisions.push(LastAdminDecision {
        conversation_id: channel.id,
        maybe_name: channel.maybe_name.clone(),
        choice: match pick {
          LastAdminPick::PassTo(user_id) => LastAdminChoice::PassTo { user_id },
          LastAdminPick::DeleteChannel => LastAdminChoice::DeleteChannel,
        },
      }),
      None => {
        let can_choose = rights.may_delete || (rights.may_assign && !channel.candidates.is_empty());
        let problem = if can_choose {
          LastAdminProblem::Unchosen
        } else {
          LastAdminProblem::NotAllowed
        };
        found.push(last_admin_field_id(channel.id), message(problem));
      },
    }
  }
  if found.is_empty() {
    Ok(decisions)
  } else {
    Err(found)
  }
}

#[cfg(test)]
mod tests {
  use teamcraft_proto::{Id, LastAdminCandidate, Snowflake};

  use super::*;

  const ALL: LastAdminRights = LastAdminRights {
    may_assign: true,
    may_delete: true,
  };

  #[test]
  fn every_channel_needs_its_own_choice_and_only_a_listed_member_counts() {
    let (handed, deleted, open) = (channel(1, &[11]), channel(2, &[]), channel(3, &[12]));
    let listed = [handed.clone(), deleted.clone(), open.clone()];
    let mut picks = HashMap::new();
    picks.insert(handed.id, LastAdminPick::PassTo(user(11)).value());
    picks.insert(deleted.id, LastAdminPick::DeleteChannel.value());
    // Somebody the channel doesn't list as a candidate is no choice.
    picks.insert(open.id, LastAdminPick::PassTo(user(99)).value());

    let found = last_admin_decisions(&listed, &picks, ALL, &|_| "choose".to_owned()).unwrap_err();
    assert_eq!(found.first_field(), Some(last_admin_field_id(open.id).as_str()));
    assert!(!found.is_invalid(&last_admin_field_id(handed.id)));

    picks.insert(open.id, LastAdminPick::PassTo(user(12)).value());
    let decisions = last_admin_decisions(&listed, &picks, ALL, &|_| "choose".to_owned()).unwrap();
    assert_eq!(
      decisions
        .iter()
        .map(|decision| decision.choice.clone())
        .collect::<Vec<_>>(),
      vec![
        LastAdminChoice::PassTo { user_id: user(11) },
        LastAdminChoice::DeleteChannel,
        LastAdminChoice::PassTo { user_id: user(12) },
      ]
    );
  }

  #[test]
  fn a_choice_the_admins_role_does_not_allow_is_no_choice() {
    let listed = [channel(1, &[11]), channel(2, &[])];
    let mut picks = HashMap::new();
    picks.insert(listed[0].id, LastAdminPick::DeleteChannel.value());
    picks.insert(listed[1].id, LastAdminPick::DeleteChannel.value());
    let assign_only = LastAdminRights {
      may_assign: true,
      may_delete: false,
    };
    let problems = std::cell::RefCell::new(Vec::new());
    let found = last_admin_decisions(&listed, &picks, assign_only, &|problem| {
      problems.borrow_mut().push(problem);
      "refused".to_owned()
    })
    .unwrap_err();
    assert!(found.is_invalid(&last_admin_field_id(listed[0].id)));
    // Nobody can take the second one over, and this admin may not delete it.
    assert_eq!(
      *problems.borrow(),
      vec![LastAdminProblem::Unchosen, LastAdminProblem::NotAllowed]
    );
  }

  #[test]
  fn nothing_is_chosen_for_the_admin() {
    let listed = [channel(1, &[11])];
    let found = last_admin_decisions(&listed, &HashMap::new(), ALL, &|_| "choose".to_owned()).unwrap_err();
    assert!(found.is_invalid(&last_admin_field_id(listed[0].id)));
  }

  fn channel(raw: i64, candidates: &[i64]) -> LastAdminChannel {
    LastAdminChannel {
      id: ConversationId::from_snowflake(Snowflake::new(raw).unwrap()),
      maybe_name: Some(format!("channel {raw}")),
      is_archived: false,
      other_member_count: 2,
      candidates: candidates
        .iter()
        .map(|raw| LastAdminCandidate {
          user_id: user(*raw),
          display_name: format!("user {raw}"),
        })
        .collect(),
    }
  }

  fn user(raw: i64) -> UserId {
    UserId::from_snowflake(Snowflake::new(raw).unwrap())
  }
}
