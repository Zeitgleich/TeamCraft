//! Organization recovery in the console (e2ee.md §6.3.1): the setup with who holds shares and why
//! the key should be renewed, the open requests with the code the person reads out, and what a
//! person's page says about recovering them. Everything shown is the core's view: it checks the
//! roster, the policy and the code; the console never shows the code it expects.

use leptos::prelude::*;
use teamcraft_proto::org_recovery_overview::{
  OpenRecoveryRequest, OrgRecoveryOverview, OrgRecoverySetupState, OrgRecoveryStep, RecoveryStanding,
  RenewalReason,
};

use crate::admin::AdminSection;
use crate::clock::{format_relative, now_ms};
use crate::components::pending_button::PendingButton;
use crate::feedback::{PendingAction, failure_message};
use crate::form_errors::{FieldError, FieldErrors, FormErrors, focus_first_invalid};
use crate::i18n::{I18n, use_i18n};
use crate::model::UserId;
use crate::state::{AppState, use_app_state};

/// What a person's page says about recovering them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PersonRecovery {
  /// The signed policy doesn't cover this kind of account.
  Off,
  /// This device holds no verified view: it isn't set up, or its admin isn't on the signed roster.
  Unknown,
  NotSetUp,
  /// No key of theirs is stored for the organization: nobody can recover the account.
  NoWrap,
  /// Everything is there; the person starts it on their new device.
  Possible,
  /// The person asked for it.
  Requested,
}

impl PersonRecovery {
  pub fn of(
    is_covered: bool,
    has_wrap: bool,
    maybe_overview: Option<&OrgRecoveryOverview>,
    user: UserId,
  ) -> Self {
    let Some(overview) = maybe_overview else {
      return if is_covered { Self::Unknown } else { Self::Off };
    };
    // First: a request stays visible, whatever changed since it was made.
    if overview.request_of(user).is_some() {
      return Self::Requested;
    }
    if !is_covered {
      return Self::Off;
    }
    match overview.setup {
      OrgRecoverySetupState::NotSetUp => Self::NotSetUp,
      OrgRecoverySetupState::SetUp { .. } if has_wrap => Self::Possible,
      OrgRecoverySetupState::SetUp { .. } => Self::NoWrap,
    }
  }

  fn text_key(self) -> &'static str {
    match self {
      Self::Off => "admin-recovery-off",
      Self::Unknown => "admin-recovery-unknown",
      Self::NotSetUp => "admin-recovery-not-set-up",
      Self::NoWrap => "admin-recovery-no-key",
      Self::Possible => "admin-recovery-possible",
      Self::Requested => "admin-recovery-requested",
    }
  }
}

/// Recovery on a person's page: its state, and their request while one is open.
#[component]
pub fn PersonRecoveryView(user: UserId, name: String, is_covered: bool, has_wrap: bool) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let overview = use_overview(state);
  let standing =
    Memo::new(move |_| overview.with(|found| PersonRecovery::of(is_covered, has_wrap, found.as_ref(), user)));
  let request = Memo::new(move |_| {
    overview.with(|found| found.as_ref().and_then(|found| found.request_of(user).cloned()))
  });
  view! {
    <h4 class="detail-heading">{move || i18n.t("admin-recovery-heading")}</h4>
    <p class="muted-text small">{move || i18n.t_with(standing.get().text_key(), &[("name", &name)])}</p>
    <Show when=move || standing.get() == PersonRecovery::NotSetUp fallback=|| ()>
      <button type="button" class="btn btn-small" on:click=move |_| state.open_admin(AdminSection::Security)>
        {move || i18n.t("admin-recovery-open-security")}
      </button>
    </Show>
    <Requests requests=Signal::derive(move || request.get().into_iter().collect()) />
  }
}

/// Setup and open requests, in the Security section. Nothing while recovery is off and nobody asks.
#[component]
pub fn OrgRecoveryPanel() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let overview = use_overview(state);
  let requests = Memo::new(move |_| {
    overview.with(|found| {
      found
        .as_ref()
        .map(|found| found.requests.clone())
        .unwrap_or_default()
    })
  });
  let is_shown = Memo::new(move |_| {
    overview.with(|found| {
      found
        .as_ref()
        .is_some_and(|found| found.is_enabled || !found.requests.is_empty())
    })
  });
  // One for the panel: its views are drawn again whenever the overview changes.
  let pending = PendingAction::new();
  view! {
    <Show when=move || is_shown.get() fallback=|| ()>
      <fieldset class="policy-group">
        <legend>{move || i18n.t("org-recovery-panel-title")}</legend>
        {move || overview.get().filter(|found| found.is_enabled).map(|found| view! { <Setup overview=found pending=pending /> })}
        <Show when=move || !requests.with(Vec::is_empty) fallback=|| ()>
          <h4 class="detail-heading">{move || i18n.t("org-recovery-requests")}</h4>
        </Show>
        <Requests requests=requests />
      </fieldset>
    </Show>
  }
}

/// The core's view, read again once when it is first shown: how many people are protected changes
/// without an event. A device without one (not set up) asks for nothing.
fn use_overview(state: AppState) -> Memo<Option<OrgRecoveryOverview>> {
  let overview = Memo::new(move |_| state.read(|backend| backend.admin_org_recovery()));
  let is_known = Memo::new(move |_| overview.with(Option::is_some));
  Effect::new(move |was_known: Option<bool>| {
    let was_known = was_known.unwrap_or(false);
    if is_known.get() && !was_known {
      state.read(|backend| backend.admin_org_recovery_step(OrgRecoveryStep::Refresh));
    }
    was_known || is_known.get()
  });
  overview
}

#[component]
fn Setup(overview: OrgRecoveryOverview, pending: PendingAction) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let approvals = usize::from(overview.approvals_required);
  let has_enough_admins = overview.has_enough_admins();
  let is_due = overview.is_renewal_due() || overview.setup == OrgRecoverySetupState::NotSetUp;
  let button_key = match overview.setup {
    OrgRecoverySetupState::NotSetUp => "org-recovery-set-up",
    OrgRecoverySetupState::SetUp { .. } => "org-recovery-renew",
  };
  let status = match &overview.setup {
    OrgRecoverySetupState::NotSetUp => view! {
      <p class="auth-alert" role="status">{i18n.t("org-recovery-not-set-up")}</p>
    }
    .into_any(),
    OrgRecoverySetupState::SetUp {
      holders,
      protected_count,
      renewal,
      ..
    } => view! {
      {renewal
        .iter()
        .map(|reason| {
          let class = if reason.is_pressing() { "auth-alert" } else { "muted-text small" };
          view! { <p class=class role="status">{renewal_text(i18n, state, reason)}</p> }
        })
        .collect_view()}
      <p>{i18n.t_count("org-recovery-protected", usize::try_from(*protected_count).unwrap_or(usize::MAX))}</p>
      <p>
        {i18n.t("org-recovery-holders")}
        " "
        <strong translate="no">{names(state, holders)}</strong>
      </p>
    }
    .into_any(),
  };
  // An admin's own request needs the approval of others.
  let is_admin_uncovered =
    has_enough_admins && overview.admin_count <= u32::from(overview.approvals_required);
  view! {
    {status}
    {(!has_enough_admins).then(|| view! {
      <p class="auth-alert" role="status">{i18n.t_count("org-recovery-too-few-admins", approvals)}</p>
    })}
    {is_admin_uncovered.then(|| view! {
      <p class="muted-text small">{i18n.t_count("org-recovery-admins-uncovered", approvals + 1)}</p>
    })}
    {if overview.is_owner {
      view! {
        <p class="muted-text small">{i18n.t("org-recovery-set-up-hint")}</p>
        <PendingButton
          pending=pending
          class=if is_due { "btn btn-primary" } else { "btn" }
          is_disabled=!has_enough_admins
          on_click=move |_| {
            pending.run(|| state.write(|backend| backend.admin_org_recovery_step(OrgRecoveryStep::SetUp)));
          }
        >
          {i18n.t(button_key)}
        </PendingButton>
      }
      .into_any()
    } else if is_due {
      view! { <p class="muted-text small">{i18n.t("org-recovery-owner-only")}</p> }.into_any()
    } else {
      ().into_any()
    }}
  }
}

/// The requests by ID, so the code being typed survives another admin's approval arriving.
#[component]
fn Requests(#[prop(into)] requests: Signal<Vec<OpenRecoveryRequest>>) -> impl IntoView {
  let ids = move || {
    let list = requests.get();
    list.into_iter().map(|request| request.id).collect::<Vec<_>>()
  };
  view! {
    <ul class="recovery-requests">
      <For
        each=ids
        key=|id| *id
        let:id
      >
        {
          let request = Memo::new(move |_| {
            requests.with(|list| list.iter().find(|request| request.id == id).cloned())
          });
          view! { <Request request=request /> }
        }
      </For>
    </ul>
  }
}

#[component]
fn Request(request: Memo<Option<OpenRecoveryRequest>>) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let Some(first) = request.get_untracked() else {
    return ().into_any();
  };
  let id = first.id;
  let name = first.user.display_name.clone();
  let account = first
    .user
    .maybe_username
    .clone()
    .map(|username| format!("@{username}"));
  let form_id = format!("recovery-{id}");
  let field_id = format!("recovery-{id}-code");
  let hint_id = format!("recovery-{id}-hint");
  let code = RwSignal::new(String::new());
  let is_denying = RwSignal::new(false);
  let approving = PendingAction::new();
  let denying = PendingAction::new();
  let errors = FormErrors::new();
  let standing = Memo::new(move |_| request.with(|found| found.as_ref().map(|found| found.standing)));
  let progress = move || {
    request.get().map(|found| {
      let asked = format_relative(found.created_at.0, now_ms(), i18n.locale().tag());
      let approved = i18n.t_count_with(
        "org-recovery-progress",
        usize::try_from(found.required_approvals).unwrap_or(usize::MAX),
        &[("approvals", &found.approved_by.len().to_string())],
      );
      let by = (!found.approved_by.is_empty()).then(|| names(state, &found.approved_by));
      view! {
        <p class="muted-text small">
          {i18n.t_with("org-recovery-asked", &[("time", &asked)])}
          " "
          {approved}
          {by.map(|by| view! { " " <span translate="no">{format!("({by})")}</span> })}
        </p>
      }
    })
  };
  let approve = {
    let form_id = form_id.clone();
    let field_id = field_id.clone();
    move || {
      let typed = code.get_untracked();
      if typed.trim().is_empty() {
        let mut found = FieldErrors::new();
        found.push(field_id.clone(), i18n.t("org-recovery-code-missing"));
        errors.refuse(form_id.clone(), found);
        return;
      }
      errors.clear();
      let form_id = form_id.clone();
      let field_id = field_id.clone();
      approving.run_with(
        move || {
          let step = OrgRecoveryStep::Approve {
            request: id,
            code: typed,
          };
          state.write(|backend| backend.admin_org_recovery_step(step));
        },
        move |maybe_failure| {
          let Some(failure) = maybe_failure.filter(|failure| failure.is_wrong_recovery_code()) else {
            return;
          };
          // The request may be gone by now, and its form with it.
          if code.try_get_untracked().is_none() {
            return;
          }
          let mut found = FieldErrors::new();
          found.push(field_id, failure_message(i18n, failure));
          errors.show(found);
          focus_first_invalid(form_id);
        },
      );
    }
  };
  let deny = move |_| {
    denying.run(|| {
      state.write(|backend| backend.admin_org_recovery_step(OrgRecoveryStep::Deny { request: id }));
    });
  };
  let deny_question = i18n.t_with("org-recovery-deny-question", &[("name", &name)]);
  let code_label = i18n.t_with("org-recovery-enter-code", &[("name", &name)]);
  let code_hint = i18n.t_with("org-recovery-enter-code-hint", &[("name", &name)]);
  let can_approve = move || standing.get() == Some(RecoveryStanding::CanApprove);
  let form = StoredValue::new((form_id, field_id, hint_id, code_label, code_hint));
  let approve = StoredValue::new(approve);
  let deny_question = StoredValue::new(deny_question);

  view! {
    <li class="recovery-request">
      <p>
        <strong translate="no">{name}</strong>
        {account.map(|account| view! { " " <span class="muted-text" translate="no">{account}</span> })}
      </p>
      {progress}
      {move || standing.get().and_then(standing_key).map(|key| view! {
        <p class="status-line" role="status">{i18n.t(key)}</p>
      })}
      <Show when=can_approve fallback=|| ()>
        {
          let (form_id, field_id, hint_id, code_label, code_hint) = form.get_value();
          let described = {
            let error = errors.described(field_id.clone());
            let hint_id = hint_id.clone();
            move || error().or_else(|| Some(hint_id.clone()))
          };
          view! {
            <div class="field" id=form_id>
              <label for=field_id.clone()>{code_label}</label>
              <input
                id=field_id.clone()
                class="input recovery-code"
                autocomplete="off"
                autocapitalize="none"
                spellcheck="false"
                translate="no"
                aria-invalid=errors.invalid(field_id.clone())
                aria-describedby=described
                prop:value=move || code.get()
                on:input=move |ev| {
                  code.set(event_target_value(&ev));
                  errors.clear();
                }
                on:keydown=move |ev| {
                  // The section's form around it saves the policy; Enter here approves.
                  if ev.key() == "Enter" {
                    ev.prevent_default();
                    approve.with_value(|approve| approve());
                  }
                }
              />
              <FieldError errors=errors field=field_id />
              <p id=hint_id class="muted-text small">{code_hint}</p>
            </div>
          }
        }
      </Show>
      <div class="detail-actions">
        <Show when=can_approve fallback=|| ()>
          <PendingButton
            pending=approving
            class="btn btn-primary"
            on_click=move |_| approve.with_value(|approve| approve())
          >
            {i18n.t("org-recovery-approve")}
          </PendingButton>
        </Show>
        <Show when=move || standing.get() != Some(RecoveryStanding::Own) fallback=|| ()>
          <Show
            when=move || is_denying.get()
            fallback=move || view! {
              <button type="button" class="btn" on:click=move |_| is_denying.set(true)>
                {i18n.t("org-recovery-deny")}
              </button>
            }
          >
            <div class="danger-row-confirm" role="group" aria-label=deny_question.get_value()>
              <span>{deny_question.get_value()}</span>
              <PendingButton pending=denying class="btn btn-danger" on_click=deny>
                {i18n.t("org-recovery-deny")}
              </PendingButton>
              <button type="button" class="btn" on:click=move |_| is_denying.set(false)>
                {i18n.t("cancel")}
              </button>
            </div>
          </Show>
        </Show>
      </div>
    </li>
  }
  .into_any()
}

/// What this admin waits for; nothing while they can approve.
fn standing_key(standing: RecoveryStanding) -> Option<&'static str> {
  Some(match standing {
    RecoveryStanding::CanApprove => return None,
    RecoveryStanding::Sending => "org-recovery-standing-sending",
    RecoveryStanding::Own => "org-recovery-standing-own",
    RecoveryStanding::NoShare => "org-recovery-standing-no-share",
    RecoveryStanding::NotCovered => "org-recovery-standing-not-covered",
    RecoveryStanding::Approved => "org-recovery-standing-approved",
    RecoveryStanding::Unlocking => "org-recovery-standing-unlocking",
    RecoveryStanding::Failed => "org-recovery-standing-failed",
  })
}

fn renewal_text(i18n: I18n, state: AppState, reason: &RenewalReason) -> String {
  match reason {
    RenewalReason::Used => i18n.t("org-recovery-renewal-used"),
    RenewalReason::TooFewHolders => i18n.t("org-recovery-renewal-too-few"),
    RenewalReason::AdminsWithoutShare { users } => i18n.t_with(
      "org-recovery-renewal-without-share",
      &[("names", &names(state, users))],
    ),
    RenewalReason::FormerAdmins { users } => {
      i18n.t_with("org-recovery-renewal-former", &[("names", &names(state, users))])
    },
    RenewalReason::ApprovalsChanged => i18n.t("org-recovery-renewal-approvals"),
  }
}

/// Admins' names: many share no conversation with this one, so the core brings those along.
fn names(state: AppState, users: &[UserId]) -> String {
  let people = state
    .read(|backend| backend.admin_org_recovery())
    .map(|found| found.people)
    .unwrap_or_default();
  users
    .iter()
    .map(|user| {
      state
        .read(|backend| backend.user(*user))
        .map(|found| found.display_name)
        .or_else(|| {
          let maybe_person = people.iter().find(|person| person.id == *user);
          maybe_person.map(|person| person.display_name.clone())
        })
        .unwrap_or_else(|| user.to_string())
    })
    .collect::<Vec<_>>()
    .join(", ")
}

#[cfg(test)]
mod tests {
  use teamcraft_proto::{Id, UnixMillis, UserSummary};

  use super::*;
  use crate::model::Snowflake;

  #[test]
  fn the_page_says_what_is_missing_for_a_recovery() {
    let set_up = overview(set_up_state());
    let not_set_up = overview(OrgRecoverySetupState::NotSetUp);
    let of = |is_covered, has_wrap, found: &OrgRecoveryOverview| {
      PersonRecovery::of(is_covered, has_wrap, Some(found), user(5))
    };
    assert_eq!(of(true, true, &set_up), PersonRecovery::Possible);
    assert_eq!(of(true, false, &set_up), PersonRecovery::NoWrap);
    assert_eq!(of(true, true, &not_set_up), PersonRecovery::NotSetUp);
    assert_eq!(of(false, true, &set_up), PersonRecovery::Off);
    assert_eq!(
      PersonRecovery::of(true, true, None, user(5)),
      PersonRecovery::Unknown
    );
    assert_eq!(
      PersonRecovery::of(false, true, None, user(5)),
      PersonRecovery::Off
    );
  }

  #[test]
  fn an_open_request_shows_for_its_person_only() {
    let mut found = overview(set_up_state());
    found.requests.push(OpenRecoveryRequest {
      id: Id::from_snowflake(Snowflake::new(70).unwrap()),
      user: UserSummary {
        id: user(5),
        ..serde_json::from_value(serde_json::json!({
          "id": user(5), "display_name": "Person A", "kind": "member"
        }))
        .unwrap()
      },
      created_at: UnixMillis(1),
      expires_at: UnixMillis(2),
      approved_by: Vec::new(),
      required_approvals: 2,
      standing: RecoveryStanding::CanApprove,
    });
    assert_eq!(
      PersonRecovery::of(true, true, Some(&found), user(5)),
      PersonRecovery::Requested
    );
    assert_eq!(
      PersonRecovery::of(true, true, Some(&found), user(6)),
      PersonRecovery::Possible
    );
  }

  fn set_up_state() -> OrgRecoverySetupState {
    OrgRecoverySetupState::SetUp {
      holders: vec![user(1), user(2)],
      is_held_here: true,
      protected_count: 3,
      renewal: Vec::new(),
    }
  }

  fn overview(setup: OrgRecoverySetupState) -> OrgRecoveryOverview {
    OrgRecoveryOverview {
      is_enabled: true,
      approvals_required: 2,
      admin_count: 3,
      is_owner: true,
      setup,
      requests: Vec::new(),
      people: Vec::new(),
    }
  }

  fn user(raw: i64) -> UserId {
    UserId::from_snowflake(Snowflake::new(raw).unwrap())
  }
}
