//! Resetting a person's encryption in the console (e2ee.md §6.7, admin.md §3.2.7): the dialog that
//! starts it, and on the person's page where the reset stands and the code of the new key to
//! confirm. The core signs and checks everything; the console never shows the code it expects.

use leptos::prelude::*;
use teamcraft_proto::IdentityResetStatus;
use teamcraft_proto::identity_reset_overview::{IdentityResetStep, OpenIdentityReset};

use crate::components::pending_button::PendingButton;
use crate::components::roster_banner::names;
use crate::components::workspace_dialogs::Dialog;
use crate::feedback::{PendingAction, failure_message};
use crate::form_errors::{FieldError, FieldErrors, FormErrors, focus_first_invalid};
use crate::i18n::use_i18n;
use crate::model::UserId;
use crate::state::{Overlay, use_app_state};

const CONFIRM_FORM_ID: &str = "reset-confirm";
const CODE_FIELD_ID: &str = "reset-confirm-code";
const CODE_HINT_ID: &str = "reset-confirm-hint";

/// Where this person's reset stands and what the admin does next; nothing without a reset.
#[component]
pub fn PersonResetView(user: UserId, name: String) -> impl IntoView {
  let state = use_app_state();
  let open = Memo::new(move |_| {
    state
      .read(|backend| backend.admin_identity_resets())
      .open
      .into_iter()
      .find(|open| open.user_id == user)
  });
  // The code being typed survives another admin's confirmation arriving.
  let status = Memo::new(move |_| open.with(|open| open.as_ref().map(|open| open.status.clone())));
  move || {
    let name = name.clone();
    match status.get()? {
      IdentityResetStatus::Removing => Some(view! { <Unfinished user=user name=name /> }.into_any()),
      IdentityResetStatus::Waiting => Some(view! { <Waiting name=name /> }.into_any()),
      IdentityResetStatus::Enrolled => {
        Some(view! { <ConfirmKey user=user name=name open=open /> }.into_any())
      },
      _ => None,
    }
  }
}

/// The removals from the channels were interrupted: carried on from here by any admin.
#[component]
fn Unfinished(user: UserId, name: String) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let continuing = PendingAction::new();
  let withdrawing = PendingAction::new();
  let step = move |pending: PendingAction, step: IdentityResetStep| {
    pending.run(|| state.write(|backend| backend.admin_identity_reset_step(step)));
  };
  view! {
    <h4 class="detail-heading">{move || i18n.t("admin-reset-heading")}</h4>
    <p class="auth-alert" role="status">{move || i18n.t_with("admin-reset-unfinished", &[("name", &name)])}</p>
    <div class="detail-actions">
      <PendingButton
        pending=continuing
        class="btn btn-primary"
        on_click=move |_| step(continuing, IdentityResetStep::Reset { user_id: user })
      >
        {move || i18n.t("admin-reset-continue")}
      </PendingButton>
      <PendingButton
        pending=withdrawing
        class="btn"
        on_click=move |_| step(withdrawing, IdentityResetStep::Withdraw { user_id: user })
      >
        {move || i18n.t("admin-reset-withdraw")}
      </PendingButton>
    </div>
  }
}

#[component]
fn Waiting(name: String) -> impl IntoView {
  let i18n = use_i18n();
  view! {
    <h4 class="detail-heading">{move || i18n.t("admin-reset-heading")}</h4>
    <p class="muted-text small" role="status">{move || i18n.t_with("admin-reset-waiting", &[("name", &name)])}</p>
  }
}

/// The person is back with a new key: the admin types the code they read out.
#[component]
fn ConfirmKey(user: UserId, name: String, open: Memo<Option<OpenIdentityReset>>) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let code = RwSignal::new(String::new());
  let pending = PendingAction::new();
  let errors = FormErrors::new();
  let me = state.read(|backend| backend.me().id);
  let has_confirmed =
    Memo::new(move |_| open.with(|open| open.as_ref().is_some_and(|open| open.confirmed_by.contains(&me))));
  // Only where the policy asks for more than one admin is there something to count.
  let progress = move || {
    let open = open.get().filter(|open| open.confirmations_required > 1)?;
    let confirmed = open.confirmed_by.len().to_string();
    let text = i18n.t_count_with(
      "admin-reset-progress",
      usize::from(open.confirmations_required),
      &[("confirmed", &confirmed)],
    );
    let by = (!open.confirmed_by.is_empty()).then(|| format!(" ({})", names(state, &open.confirmed_by)));
    Some(view! {
      <p class="muted-text small" role="status">{text}{by.map(|by| view! { <span translate="no">{by}</span> })}</p>
    })
  };
  let confirm = move || {
    let typed = code.get_untracked();
    if typed.trim().is_empty() {
      let mut found = FieldErrors::new();
      found.push(CODE_FIELD_ID, i18n.t("org-recovery-code-missing"));
      errors.refuse(CONFIRM_FORM_ID, found);
      return;
    }
    errors.clear();
    pending.run_with(
      move || {
        let step = IdentityResetStep::Confirm {
          user_id: user,
          code: typed,
        };
        state.write(|backend| backend.admin_identity_reset_step(step));
      },
      move |maybe_failure| {
        let Some(failure) = maybe_failure.filter(|failure| failure.is_wrong_reset_code()) else {
          return;
        };
        // The form is gone once the key is confirmed.
        if code.try_get_untracked().is_none() {
          return;
        }
        let mut found = FieldErrors::new();
        found.push(CODE_FIELD_ID, failure_message(i18n, failure));
        errors.show(found);
        focus_first_invalid(CONFIRM_FORM_ID);
      },
    );
  };
  let name = StoredValue::new(name);
  view! {
    <h4 class="detail-heading">{move || i18n.t("admin-reset-heading")}</h4>
    <p class="muted-text small">{move || i18n.t_with("admin-reset-enrolled", &[("name", &name.get_value())])}</p>
    {progress}
    <Show
      when=move || !has_confirmed.get()
      fallback=move || view! { <p class="status-line" role="status">{i18n.t("admin-reset-confirmed")}</p> }
    >
      <div class="field" id=CONFIRM_FORM_ID>
        <label for=CODE_FIELD_ID>{move || i18n.t_with("org-recovery-enter-code", &[("name", &name.get_value())])}</label>
        <input
          id=CODE_FIELD_ID
          class="input recovery-code"
          autocomplete="off"
          autocapitalize="none"
          spellcheck="false"
          translate="no"
          aria-invalid=errors.invalid(CODE_FIELD_ID)
          aria-describedby=errors.described_or(CODE_FIELD_ID, Some(CODE_HINT_ID))
          prop:value=move || code.get()
          on:input=move |ev| {
            code.set(event_target_value(&ev));
            errors.clear();
          }
          on:keydown=move |ev| {
            if ev.key() == "Enter" {
              ev.prevent_default();
              confirm();
            }
          }
        />
        <FieldError errors=errors field=CODE_FIELD_ID />
        <p id=CODE_HINT_ID class="muted-text small">
          {move || i18n.t_with("org-recovery-enter-code-hint", &[("name", &name.get_value())])}
        </p>
      </div>
      <div class="detail-actions">
        <PendingButton pending=pending class="btn btn-primary" on_click=move |_| confirm()>
          {move || i18n.t("admin-reset-confirm-key")}
        </PendingButton>
      </div>
    </Show>
  }
}

/// "Reset encryption": what is lost and what stays, and the account's name typed before anything
/// happens. Rendered by the console while the overlay is open.
#[component]
pub fn ResetEncryptionDialog(user: UserId, name: String) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let typed = RwSignal::new(String::new());
  let pending = PendingAction::new();
  let expected = name.trim().to_owned();
  let is_name_confirmed = Signal::derive(move || !expected.is_empty() && typed.get().trim() == expected);
  view! {
    <Dialog title_key="admin-reset-title" class="modal-small">
      <div class="reset-explain">
        <p>{move || i18n.t("admin-reset-explain-stays")}</p>
        <p><strong>{move || i18n.t("admin-reset-explain-lost")}</strong></p>
        <p>{move || i18n.t("admin-reset-explain-after")}</p>
        <div class="field">
          <label for="reset-encryption-name" translate="no">
            {move || i18n.t_with("admin-delete-user-type-name", &[("name", &name)])}
          </label>
          <input
            id="reset-encryption-name"
            class="input"
            data-autofocus
            autocomplete="off"
            spellcheck="false"
            prop:value=move || typed.get()
            on:input=move |ev| typed.set(event_target_value(&ev))
          />
        </div>
      </div>
      <footer class="modal-foot">
        <span class="grow"></span>
        <button type="button" class="btn" on:click=move |_| state.close_overlay()>{move || i18n.t("cancel")}</button>
        <PendingButton
          pending=pending
          class="btn btn-danger"
          is_disabled=Signal::derive(move || !is_name_confirmed.get())
          on_click=move |_| {
            if !is_name_confirmed.get_untracked() {
              return;
            }
            pending.run_with(
              || {
                let step = IdentityResetStep::Reset { user_id: user };
                state.write(|backend| backend.admin_identity_reset_step(step));
              },
              move |maybe_failure| {
                let is_open = state.overlay.try_get_untracked() == Some(Overlay::ResetEncryption(user));
                if maybe_failure.is_none() && is_open {
                  state.close_overlay();
                }
              },
            );
          }
        >
          {move || i18n.t("admin-reset")}
        </PendingButton>
      </footer>
    </Dialog>
  }
}
