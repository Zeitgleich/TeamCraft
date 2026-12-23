//! What needs an admin's attention outside the health checks (issue #958), at the top of the
//! console's first page: the owners and their signatures, roles that can't follow the identity
//! provider by themselves, and requests waiting for this person. Each item says where it is fixed and
//! goes there. Read from what the console holds already; it asks the server for nothing.

use leptos::prelude::*;
use teamcraft_proto::identity_reset_overview::OpenIdentityReset;
use teamcraft_proto::org_recovery_overview::{OrgRecoveryOverview, OrgRecoverySetupState, RecoveryStanding};
use teamcraft_proto::{GuestSponsorshipResponse, IdentityResetStatus};

use crate::admin::{AdminFocus, AdminSection, OwnerRosterStatus, OwnerWarning, RoleSigningIssue};
use crate::clock::now_ms;
use crate::components::admin_owners::warning_text;
use crate::components::guest_notice::sponsored_text;
use crate::components::icons::{Icon, IconName};
use crate::components::roster_banner::names;
use crate::i18n::{I18n, use_i18n};
use crate::model::TimestampMs;
use crate::state::{AppState, use_app_state};

/// The card; nothing while there is nothing to do, so a healthy instance shows the checks only.
#[component]
pub fn AttentionCard() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let items = Memo::new(move |_| {
    let maybe_roster = state.read(|backend| backend.admin_owner_roster());
    let join_requests = state.read(|backend| backend.join_requests().len());
    let maybe_recovery = state.read(|backend| backend.admin_org_recovery());
    let unsponsored = match state.read(|backend| backend.guest_sponsorships(None)) {
      Some(Ok(list)) => list.sponsorships,
      _ => Vec::new(),
    };
    let mut items = reset_items(state);
    items.extend(attention_items(
      maybe_roster.as_ref(),
      maybe_recovery.as_ref(),
      join_requests,
      now_ms(),
    ));
    items.extend(unsponsored_item(&unsponsored));
    items
  });
  move || {
    let list = items.get();
    (!list.is_empty()).then(|| {
      view! {
        <section class="instance-card attention-card" aria-labelledby="admin-attention">
          <h3 id="admin-attention"><Icon name=IconName::Alert /> {move || i18n.t("admin-attention-title")}</h3>
          <ul class="attention-list">
            {list.into_iter().map(|item| view! { <AttentionRow item=item state=state i18n=i18n /> }).collect_view()}
          </ul>
        </section>
      }
    })
  }
}

#[component]
fn AttentionRow(item: Attention, state: AppState, i18n: I18n) -> impl IntoView {
  let text = item_text(i18n, &item);
  let target = item.target();
  let (button_key, maybe_section) = match target {
    Target::Admin(section) => ("admin-attention-open", Some(section)),
    Target::GuestsWithoutSponsor => ("admin-attention-open", Some(AdminSection::Users)),
    Target::Activity => ("admin-attention-open-activity", None),
  };
  let page = maybe_section
    .map(|section| i18n.t(&format!("admin-nav-{}", section.slug())))
    .unwrap_or_default();
  view! {
    <li class="attention-item">
      <p>{text}</p>
      <button
        type="button"
        class="btn btn-small"
        on:click=move |_| match target {
          Target::Admin(section) => state.open_admin(section),
          Target::GuestsWithoutSponsor => state.open_admin_focus(AdminFocus::GuestsWithoutSponsor),
          Target::Activity => state.open_activity(),
        }
      >
        {move || i18n.t_with(button_key, &[("page", &page)])}
        <Icon name=IconName::ChevronRight />
      </button>
    </li>
  }
}

/// One thing to look at.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Attention {
  /// People back with a new key this admin has yet to confirm, by name (e2ee.md §6.7).
  KeysToConfirm(String),
  /// People whose reset was interrupted, by name.
  UnfinishedResets(String),
  Owners(OwnerWarning),
  /// Owners whose identity key this device can't use: they can't sign and don't count.
  UnverifiableOwners(usize),
  /// Roles can't follow the identity provider by themselves until somebody acts.
  RoleSigning(RoleSigningAction),
  /// People who ask to be recovered and whom this admin can approve.
  RecoveryRequests(usize),
  /// The org recovery key was used, or no longer fits the admins: an owner creates a new one.
  RecoveryRenewal,
  /// The policy promises recovery, but no owner has set it up.
  RecoveryNotSetUp,
  /// Admins asking this person to join one of their private channels.
  JoinRequests(usize),
  /// Guests and open guest invitations whose sponsor left (admin.md §3.2.2).
  WithoutSponsor {
    guests: u32,
    invitations: u32,
  },
}

/// Who has to act on a [`RoleSigningIssue`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RoleSigningAction {
  /// An owner looks at people or the provider (Security policy).
  Owner,
  /// The identity provider needs a setting of the operator.
  Operator,
}

/// Where an item is fixed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
  Admin(AdminSection),
  GuestsWithoutSponsor,
  Activity,
}

impl Attention {
  fn target(&self) -> Target {
    match self {
      Self::Owners(_)
      | Self::UnverifiableOwners(_)
      | Self::RoleSigning(_)
      | Self::RecoveryRequests(_)
      | Self::RecoveryRenewal
      | Self::RecoveryNotSetUp => Target::Admin(AdminSection::Security),
      Self::KeysToConfirm(_) | Self::UnfinishedResets(_) => Target::Admin(AdminSection::Users),
      Self::JoinRequests(_) => Target::Activity,
      Self::WithoutSponsor { .. } => Target::GuestsWithoutSponsor,
    }
  }
}

fn item_text(i18n: I18n, item: &Attention) -> String {
  match item {
    Attention::KeysToConfirm(names) => i18n.t_with("admin-attention-reset-confirm", &[("names", names)]),
    Attention::UnfinishedResets(names) => {
      i18n.t_with("admin-attention-reset-unfinished", &[("names", names)])
    },
    Attention::Owners(warning) => warning_text(i18n, *warning),
    Attention::UnverifiableOwners(count) => i18n.t_count("admin-attention-unverifiable-owners", *count),
    Attention::RoleSigning(RoleSigningAction::Owner) => i18n.t("admin-attention-roles-owner"),
    Attention::RoleSigning(RoleSigningAction::Operator) => i18n.t("admin-attention-roles-operator"),
    Attention::RecoveryRequests(count) => i18n.t_count("admin-attention-recovery-requests", *count),
    Attention::RecoveryRenewal => i18n.t("admin-attention-recovery-renewal"),
    Attention::RecoveryNotSetUp => i18n.t("admin-attention-recovery-not-set-up"),
    Attention::JoinRequests(count) => i18n.t_count("admin-attention-join-requests", *count),
    Attention::WithoutSponsor { guests, invitations } => i18n.t_with(
      "admin-attention-without-sponsor",
      &[("what", &sponsored_text(i18n, *guests, *invitations))],
    ),
  }
}

/// Somebody who was reset waits for an admin: before everything else.
fn reset_items(state: AppState) -> Vec<Attention> {
  let me = state.read(|backend| backend.me().id);
  let open = state.read(|backend| backend.admin_identity_resets()).open;
  let people = |is_wanted: &dyn Fn(&OpenIdentityReset) -> bool| {
    let users: Vec<_> = open
      .iter()
      .filter(|reset| is_wanted(reset))
      .map(|reset| reset.user_id)
      .collect();
    (!users.is_empty()).then(|| names(state, &users))
  };
  let to_confirm =
    people(&|reset| reset.status == IdentityResetStatus::Enrolled && !reset.confirmed_by.contains(&me));
  let unfinished = people(&|reset| reset.status == IdentityResetStatus::Removing);
  to_confirm
    .map(Attention::KeysToConfirm)
    .into_iter()
    .chain(unfinished.map(Attention::UnfinishedResets))
    .collect()
}

/// The items in order of urgency. Signing issues the apps settle by themselves (people the server
/// reports gone, an owner role not signed yet) aren't listed: there is nothing to do.
fn attention_items(
  maybe_roster: Option<&OwnerRosterStatus>,
  maybe_recovery: Option<&OrgRecoveryOverview>,
  join_requests: usize,
  now: TimestampMs,
) -> Vec<Attention> {
  let mut items = Vec::new();
  // First: somebody is locked out and waits.
  if let Some(recovery) = maybe_recovery {
    items.extend(recovery_items(recovery));
  }
  if let Some(roster) = maybe_roster {
    items.extend(roster.warnings(now).into_iter().map(Attention::Owners));
    if !roster.unverifiable_owners.is_empty() {
      items.push(Attention::UnverifiableOwners(roster.unverifiable_owners.len()));
    }
    let maybe_action = roster
      .maybe_signing_problem
      .as_ref()
      .and_then(|issue| match issue {
        RoleSigningIssue::Contradictory { .. } | RoleSigningIssue::ProviderChanged { .. } => {
          Some(RoleSigningAction::Owner)
        },
        RoleSigningIssue::NoRoleClaim | RoleSigningIssue::NoKeyClaim => Some(RoleSigningAction::Operator),
        RoleSigningIssue::ReportedGone { .. } | RoleSigningIssue::AwaitingOwner => None,
      });
    items.extend(maybe_action.map(Attention::RoleSigning));
  }
  if join_requests > 0 {
    items.push(Attention::JoinRequests(join_requests));
  }
  items
}

/// Last: nobody waits, the guests keep their access until it ends.
fn unsponsored_item(sponsorships: &[GuestSponsorshipResponse]) -> Option<Attention> {
  let guests = sponsorships.iter().map(|entry| entry.guest_count).sum();
  let invitations = sponsorships.iter().map(|entry| entry.invitation_count).sum();
  (guests > 0 || invitations > 0).then_some(Attention::WithoutSponsor { guests, invitations })
}

/// Requests are for every admin; the key is the owners' to create.
fn recovery_items(recovery: &OrgRecoveryOverview) -> Vec<Attention> {
  let mut items = Vec::new();
  let waiting = recovery
    .requests
    .iter()
    .filter(|request| request.standing == RecoveryStanding::CanApprove)
    .count();
  if waiting > 0 {
    items.push(Attention::RecoveryRequests(waiting));
  }
  if recovery.is_owner && recovery.is_enabled {
    if recovery.setup == OrgRecoverySetupState::NotSetUp {
      items.push(Attention::RecoveryNotSetUp);
    } else if recovery.is_renewal_due() {
      items.push(Attention::RecoveryRenewal);
    }
  }
  items
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::admin::OwnerSigning;
  use teamcraft_proto::Id;
  use teamcraft_proto::org_recovery_overview::RenewalReason;

  use crate::model::UserId;

  const NOW: TimestampMs = 1_000_000_000;

  #[test]
  fn nothing_to_do_lists_nothing() {
    assert!(attention_items(None, None, 0, NOW).is_empty());
    assert!(attention_items(Some(&roster(2)), None, 0, NOW).is_empty());
  }

  #[test]
  fn too_few_owners_and_unusable_keys_point_to_security() {
    let mut status = roster(1);
    status.unverifiable_owners = vec![user(7)];
    let items = attention_items(Some(&status), None, 0, NOW);
    assert_eq!(
      items,
      [
        Attention::Owners(OwnerWarning::TooFewOwners { count: 1, minimum: 2 }),
        Attention::UnverifiableOwners(1),
      ]
    );
    assert!(
      items
        .iter()
        .all(|item| item.target() == Target::Admin(AdminSection::Security))
    );
  }

  #[test]
  fn only_signing_issues_somebody_must_act_on_are_listed() {
    let with = |issue| {
      let mut status = roster(2);
      status.maybe_signing_problem = Some(issue);
      attention_items(Some(&status), None, 0, NOW)
    };
    assert_eq!(
      with(RoleSigningIssue::Contradictory { users: vec![user(3)] }),
      [Attention::RoleSigning(RoleSigningAction::Owner)]
    );
    assert_eq!(
      with(RoleSigningIssue::NoRoleClaim),
      [Attention::RoleSigning(RoleSigningAction::Operator)]
    );
    assert!(with(RoleSigningIssue::ReportedGone { users: vec![user(3)] }).is_empty());
    assert!(with(RoleSigningIssue::AwaitingOwner).is_empty());
  }

  #[test]
  fn waiting_join_requests_go_to_activity() {
    let items = attention_items(None, None, 2, NOW);
    assert_eq!(items, [Attention::JoinRequests(2)]);
    assert_eq!(items[0].target(), Target::Activity);
  }

  #[test]
  fn recovery_asks_owners_for_the_key_and_every_admin_for_approvals() {
    let mut recovery = OrgRecoveryOverview {
      people: Vec::new(),
      is_enabled: true,
      approvals_required: 2,
      admin_count: 3,
      is_owner: true,
      setup: OrgRecoverySetupState::NotSetUp,
      requests: Vec::new(),
    };
    let items = |recovery: &OrgRecoveryOverview| attention_items(None, Some(recovery), 0, NOW);
    assert_eq!(items(&recovery), [Attention::RecoveryNotSetUp]);
    recovery.setup = OrgRecoverySetupState::SetUp {
      holders: vec![user(1), user(2)],
      is_held_here: true,
      protected_count: 1,
      renewal: vec![RenewalReason::Used],
    };
    assert_eq!(items(&recovery), [Attention::RecoveryRenewal]);
    recovery.is_owner = false;
    assert!(items(&recovery).is_empty());
  }

  #[test]
  fn guests_whose_sponsor_left_are_counted_over_all_spaces() {
    let left = |guest_count, invitation_count| GuestSponsorshipResponse {
      space_id: "1".parse().unwrap(),
      space_name: "Project A".into(),
      maybe_sponsor: None,
      guest_count,
      invitation_count,
      can_hand_over: true,
    };
    assert_eq!(unsponsored_item(&[]), None);
    let item = unsponsored_item(&[left(2, 0), left(1, 3)]).unwrap();
    assert_eq!(
      item,
      Attention::WithoutSponsor {
        guests: 3,
        invitations: 3
      }
    );
    assert_eq!(item.target(), Target::GuestsWithoutSponsor);
  }

  fn roster(owners: i64) -> OwnerRosterStatus {
    OwnerRosterStatus {
      version: 1,
      owners: (1..=owners)
        .map(|id| OwnerSigning {
          user: user(id),
          maybe_last_signed_at: Some(NOW),
        })
        .collect(),
      admins: Vec::new(),
      unverifiable_owners: Vec::new(),
      maybe_expires_at: None,
      recommended_minimum: 2,
      warning_lead_ms: 0,
      is_signing_manual: false,
      is_own_account_mismatched: false,
      maybe_signing_problem: None,
      contradicted_accounts: Vec::new(),
    }
  }

  fn user(raw: i64) -> UserId {
    UserId::from_snowflake(crate::model::Snowflake::new(raw).unwrap())
  }
}
