//! A space's `space_members` group (e2ee.md §4.15, docs/calendar.md §5): its anchor, and team
//! calendar protection changes as group context extensions commits.

use super::*;
use crate::calendar::{
  CaldavPolicy, CalendarProtection, CalendarScope, HeldCaldavPolicy, TeamProtectionChange,
};
use crate::channel_anchor::{
  AnchorExpectation, AnchorKind, ChannelAnchor, ExpectedKind, Founding, Judged, Standing,
};
use crate::ids::{CalendarId, SpaceId};

const SPACE: SpaceId = SpaceId::new(5);
const CALENDAR: CalendarId = CalendarId::new(77);
const POLICY_VERSION: u64 = 3;
const ROSTER_VERSION: u64 = 4;

#[test]
fn the_anchor_names_the_space_and_verifies_only_for_it() {
  let world = SpaceWorld::new(Some(CaldavPolicy::Allowed));
  let expected = AnchorExpectation {
    conversation_id: CONVERSATION,
    kind: ExpectedKind::SpaceMembers { space_id: SPACE },
  };
  assert!(
    world
      .carol_group
      .verified_anchor(&expected, &world.directory, &world.authority)
      .unwrap()
      .is_some()
  );
  for wrong in [
    ExpectedKind::SpaceMembers {
      space_id: SpaceId::new(6),
    },
    ExpectedKind::Channel,
  ] {
    let expected = AnchorExpectation {
      conversation_id: CONVERSATION,
      kind: wrong,
    };
    assert!(
      world
        .carol_group
        .verified_anchor(&expected, &world.directory, &world.authority)
        .is_err()
    );
  }
}

#[test]
fn the_workspace_members_anchor_names_no_space() {
  let world = SpaceWorld::with_scope(Some(CaldavPolicy::Allowed), CalendarScope::Workspace);
  let expected = |kind| AnchorExpectation {
    conversation_id: CONVERSATION,
    kind,
  };
  assert!(
    world
      .carol_group
      .verified_anchor(
        &expected(ExpectedKind::WorkspaceMembers),
        &world.directory,
        &world.authority
      )
      .unwrap()
      .is_some()
  );
  assert!(
    world
      .carol_group
      .verified_anchor(
        &expected(ExpectedKind::SpaceMembers { space_id: SPACE }),
        &world.directory,
        &world.authority
      )
      .is_err()
  );
  // A space's members group isn't the workspace's either.
  let space = SpaceWorld::new(Some(CaldavPolicy::Allowed));
  assert!(
    space
      .carol_group
      .verified_anchor(
        &expected(ExpectedKind::WorkspaceMembers),
        &space.directory,
        &space.authority
      )
      .is_err()
  );
}

#[test]
fn a_whole_team_switch_is_committed_only_for_the_workspace_scope() {
  let mut world = SpaceWorld::with_scope(Some(CaldavPolicy::Allowed), CalendarScope::Workspace);
  world.alice_commits(CalendarProtection::ServerReadable, 1);
  assert_eq!(
    world
      .carol_group
      .calendar_protections()
      .unwrap()
      .get(CALENDAR)
      .protection,
    CalendarProtection::ServerReadable
  );
  // A change naming a space doesn't go into the workspace's group, nor one by a plain member.
  let wrong_scope = change(
    CalendarProtection::Encrypted,
    2,
    world.alice_group.epoch(),
    CalendarScope::Space { space_id: SPACE },
  )
  .sign(&world.alice.user.device, world.alice.user.certificate.clone())
  .unwrap();
  let by_member = world.carol_change(CalendarProtection::Encrypted, 2);
  for signed in [wrong_scope, by_member] {
    assert!(
      world
        .alice_group
        .commit_calendar_protection(
          &world.alice.provider,
          &world.alice.user.device,
          &signed,
          &world.directory,
          &world.authority,
        )
        .is_err()
    );
  }
}

#[test]
fn a_space_admins_switch_is_committed_and_every_member_holds_it() {
  let mut world = SpaceWorld::new(Some(CaldavPolicy::Allowed));
  assert_eq!(
    world
      .carol_group
      .calendar_protections()
      .unwrap()
      .get(CALENDAR)
      .protection,
    CalendarProtection::Encrypted
  );
  let signed = world.alice_change(CalendarProtection::ServerReadable, 1);
  let output = world
    .alice_group
    .commit_calendar_protection(
      &world.alice.provider,
      &world.alice.user.device,
      &signed,
      &world.directory,
      &world.authority,
    )
    .unwrap();
  world.alice_group.confirm_commit(&world.alice.provider).unwrap();
  let GroupEvent::MembershipChanged(update) = world.carol_processes(&output.commit).unwrap() else {
    panic!("expected a commit")
  };
  assert_eq!(update.maybe_calendar_protection_change, Some(Box::new(signed)));
  for group in [&world.alice_group, &world.carol_group] {
    let entry = group.calendar_protections().unwrap().get(CALENDAR);
    assert_eq!(entry.protection, CalendarProtection::ServerReadable);
    assert_eq!(entry.counter, 1);
  }
  // The anchor stays byte for byte.
  assert_eq!(world.alice_group.anchor_bytes(), world.carol_group.anchor_bytes());

  // And back, with the next counter.
  let back = world.alice_change(CalendarProtection::Encrypted, 2);
  let output = world
    .alice_group
    .commit_calendar_protection(
      &world.alice.provider,
      &world.alice.user.device,
      &back,
      &world.directory,
      &world.authority,
    )
    .unwrap();
  world.alice_group.confirm_commit(&world.alice.provider).unwrap();
  world.carol_processes(&output.commit).unwrap();
  assert_eq!(
    world
      .carol_group
      .calendar_protections()
      .unwrap()
      .get(CALENDAR)
      .protection,
    CalendarProtection::Encrypted
  );
}

#[test]
fn a_members_switch_is_refused_not_hidden() {
  let mut world = SpaceWorld::new(Some(CaldavPolicy::Allowed));
  let signed = world.carol_change(CalendarProtection::ServerReadable, 1);
  assert!(matches!(
    world.carol_group.commit_calendar_protection(
      &world.carol.provider,
      &world.carol.user.device,
      &signed,
      &world.directory,
      &world.authority,
    ),
    Err(MlsError::CalendarProtectionRefused(_))
  ));
  // A modified client commits it anyway: the members refuse the commit and stay in their epoch.
  let commit = world.carol_raw_commit(&signed);
  let epoch = world.alice_group.epoch();
  assert!(matches!(
    world.alice_processes(&commit),
    Err(MlsError::CalendarProtectionRefused(_))
  ));
  assert_eq!(world.alice_group.epoch(), epoch);
}

/// docs/calendar.md §5.1 (product decision): any member the roster vouches for makes a group
/// calendar readable; the member who did may switch it back, another member may not, an admin may.
#[test]
fn a_vouched_member_makes_it_readable_and_may_switch_it_back() {
  let mut world = SpaceWorld::new(Some(CaldavPolicy::Allowed));
  world.authority.vouched.push(UserId::new(CAROL));
  let readable = world.carol_change(CalendarProtection::ServerReadable, 1);
  let output = world
    .carol_group
    .commit_calendar_protection(
      &world.carol.provider,
      &world.carol.user.device,
      &readable,
      &world.directory,
      &world.authority,
    )
    .unwrap();
  world.carol_group.confirm_commit(&world.carol.provider).unwrap();
  world.alice_processes(&output.commit).unwrap();
  let entry = world.alice_group.calendar_protections().unwrap().get(CALENDAR);
  assert_eq!(entry.protection, CalendarProtection::ServerReadable);
  assert_eq!(entry.maybe_readable_by, Some(UserId::new(CAROL)));
  assert_eq!(entry.readable_since_ms, 1_700_000_000_000);

  // Carol switches it back herself.
  let back = world.carol_change(CalendarProtection::Encrypted, 2);
  let output = world
    .carol_group
    .commit_calendar_protection(
      &world.carol.provider,
      &world.carol.user.device,
      &back,
      &world.directory,
      &world.authority,
    )
    .unwrap();
  world.carol_group.confirm_commit(&world.carol.provider).unwrap();
  world.alice_processes(&output.commit).unwrap();
  let entry = world.alice_group.calendar_protections().unwrap().get(CALENDAR);
  assert_eq!(entry.protection, CalendarProtection::Encrypted);
  assert_eq!(entry.maybe_readable_by, None);

  // Made readable by Alice now: Carol, a plain member, can't switch it back; a raw commit of hers
  // is refused by the members.
  world.alice_commits(CalendarProtection::ServerReadable, 3);
  let not_hers = world.carol_change(CalendarProtection::Encrypted, 4);
  assert!(matches!(
    world.carol_group.commit_calendar_protection(
      &world.carol.provider,
      &world.carol.user.device,
      &not_hers,
      &world.directory,
      &world.authority,
    ),
    Err(MlsError::CalendarProtectionRefused(_))
  ));
  let commit = world.carol_raw_commit(&not_hers);
  assert!(matches!(
    world.alice_processes(&commit),
    Err(MlsError::CalendarProtectionRefused(_))
  ));
}

/// As of the roster version the change names: a member a newer roster than the device holds would
/// have to vouch for waits for that roster; one the held roster doesn't vouch for is refused.
#[test]
fn a_members_readable_switch_is_judged_by_the_named_roster() {
  let mut world = SpaceWorld::new(Some(CaldavPolicy::Allowed));
  world.authority.vouched.push(UserId::new(CAROL));
  let mut ahead = change(
    CalendarProtection::ServerReadable,
    1,
    world.carol_group.epoch(),
    CalendarScope::Space { space_id: SPACE },
  );
  ahead.roster_version = ROSTER_VERSION + 1;
  let ahead = ahead
    .sign(&world.carol.user.device, world.carol.user.certificate.clone())
    .unwrap();
  assert!(matches!(
    world.carol_group.commit_calendar_protection(
      &world.carol.provider,
      &world.carol.user.device,
      &ahead,
      &world.directory,
      &world.authority,
    ),
    Err(MlsError::CalendarRosterNeeded(_))
  ));
}

#[test]
fn the_instance_policy_must_allow_readable() {
  // Without a verified policy readable waits for one; a policy that forbids it refuses.
  for maybe_policy in [None, Some(CaldavPolicy::Forbidden)] {
    let mut world = SpaceWorld::new(maybe_policy);
    let signed = world.alice_change(CalendarProtection::ServerReadable, 1);
    assert!(matches!(
      world.alice_group.commit_calendar_protection(
        &world.alice.provider,
        &world.alice.user.device,
        &signed,
        &world.directory,
        &world.authority,
      ),
      Err(MlsError::CalendarProtectionRefused(_) | MlsError::CalendarPolicyNeeded { .. })
    ));
  }
}

#[test]
fn a_replayed_or_skipping_counter_is_refused() {
  let mut world = SpaceWorld::new(Some(CaldavPolicy::Allowed));
  let signed = world.alice_change(CalendarProtection::ServerReadable, 2);
  assert!(matches!(
    world.alice_group.commit_calendar_protection(
      &world.alice.provider,
      &world.alice.user.device,
      &signed,
      &world.directory,
      &world.authority,
    ),
    Err(MlsError::CalendarProtection(_))
  ));
}

#[test]
fn a_channel_group_takes_no_calendar_protection() {
  let alice = Client::new(ALICE);
  let directory = TestDirectory::with(&[&alice.user]);
  let authority = SpaceAuthority {
    admins: vec![UserId::new(ALICE)],
    maybe_policy: Some(CaldavPolicy::Allowed),
    policy_version: POLICY_VERSION,
    is_unread: false,
    roster_version: ROSTER_VERSION,
    maybe_demoted_at: None,
    vouched: Vec::new(),
  };
  let anchor = found(&alice, AnchorKind::Channel);
  let mut group = ConversationGroup::create_anchored(
    &alice.provider,
    &alice.user.device,
    &alice.user.certificate,
    CONVERSATION,
    &anchor,
  )
  .unwrap();
  let signed = change(
    CalendarProtection::ServerReadable,
    1,
    group.epoch(),
    CalendarScope::Space { space_id: SPACE },
  )
  .sign(&alice.user.device, alice.user.certificate.clone())
  .unwrap();
  assert!(matches!(
    group.commit_calendar_protection(
      &alice.provider,
      &alice.user.device,
      &signed,
      &directory,
      &authority
    ),
    Err(MlsError::NotSpaceMembers)
  ));
}

/// Crypto review 2, point 2: switching back needs no policy.
#[test]
fn switching_back_to_encrypted_needs_no_policy() {
  let mut world = SpaceWorld::new(Some(CaldavPolicy::Allowed));
  world.alice_commits(CalendarProtection::ServerReadable, 1);
  world.authority.maybe_policy = None;
  let back = world.alice_change(CalendarProtection::Encrypted, 2);
  let output = world
    .alice_group
    .commit_calendar_protection(
      &world.alice.provider,
      &world.alice.user.device,
      &back,
      &world.directory,
      &world.authority,
    )
    .unwrap();
  world.alice_group.confirm_commit(&world.alice.provider).unwrap();
  world.carol_processes(&output.commit).unwrap();
  assert_eq!(
    world
      .carol_group
      .calendar_protections()
      .unwrap()
      .get(CALENDAR)
      .protection,
    CalendarProtection::Encrypted
  );
}

/// Crypto review 2, point 3: a member that can't judge yet is told to read the roster or the
/// policy, distinct from a refusal, and stays in its epoch.
#[test]
fn an_unread_roster_or_an_older_policy_asks_for_a_read_not_a_refusal() {
  let mut world = SpaceWorld::new(Some(CaldavPolicy::Allowed));
  let signed = world.alice_change(CalendarProtection::ServerReadable, 1);
  let output = world
    .alice_group
    .commit_calendar_protection(
      &world.alice.provider,
      &world.alice.user.device,
      &signed,
      &world.directory,
      &world.authority,
    )
    .unwrap();
  world.authority.is_unread = true;
  let epoch = world.carol_group.epoch();
  let error = world.carol_processes(&output.commit).unwrap_err();
  assert!(matches!(error, MlsError::CalendarRosterNeeded(_)), "{error}");
  assert!(error.is_calendar_retry());
  assert_eq!(world.carol_group.epoch(), epoch);

  world.authority.is_unread = false;
  world.authority.policy_version = POLICY_VERSION - 1;
  let mut other = SpaceWorld::new(Some(CaldavPolicy::Allowed));
  let signed = other.alice_change(CalendarProtection::ServerReadable, 1);
  let output = other
    .alice_group
    .commit_calendar_protection(
      &other.alice.provider,
      &other.alice.user.device,
      &signed,
      &other.directory,
      &other.authority,
    )
    .unwrap();
  other.authority.policy_version = POLICY_VERSION - 1;
  let error = other.carol_processes(&output.commit).unwrap_err();
  assert!(
    matches!(
      error,
      MlsError::CalendarPolicyNeeded {
        needed: POLICY_VERSION
      }
    ),
    "{error}"
  );
  // The commit is found in the message before processing it.
  assert_eq!(
    crate::mls::calendar_protection_change_of(&output.commit)
      .map(|change| change.unverified().policy_version),
    Some(POLICY_VERSION)
  );
}

/// Follow-up of review 2: an admin demoted a moment ago commits on the roster they held; a member
/// holding the newer roster judges as of the version the change names and takes it like the
/// others; a member holding an older roster reads it first; a change naming a roster without the
/// signer as admin is refused.
#[test]
fn a_change_is_judged_as_of_the_roster_version_it_names() {
  for (held, maybe_demoted_at, is_expected) in [
    (ROSTER_VERSION + 1, Some(ROSTER_VERSION + 1), "accepted"),
    (ROSTER_VERSION - 1, None, "roster needed"),
    (ROSTER_VERSION, Some(ROSTER_VERSION), "refused"),
  ] {
    let mut world = SpaceWorld::new(Some(CaldavPolicy::Allowed));
    let signed = world.alice_change(CalendarProtection::ServerReadable, 1);
    let commit = world.alice_raw_commit(&signed);
    world.authority.roster_version = held;
    world.authority.maybe_demoted_at = maybe_demoted_at;
    let result = world.carol_processes(&commit);
    match is_expected {
      "accepted" => {
        result.unwrap();
        assert_eq!(
          world
            .carol_group
            .calendar_protections()
            .unwrap()
            .get(CALENDAR)
            .protection,
          CalendarProtection::ServerReadable
        );
      },
      "roster needed" => assert!(
        matches!(result, Err(MlsError::CalendarRosterNeeded(_))),
        "{result:?}"
      ),
      _ => assert!(
        matches!(result, Err(MlsError::CalendarProtectionRefused(_))),
        "{result:?}"
      ),
    }
  }
}

/// Alice (space admin) founded the space's members group and added Carol (a member).
struct SpaceWorld {
  scope: CalendarScope,
  alice: Client,
  carol: Client,
  directory: TestDirectory,
  authority: SpaceAuthority,
  alice_group: ConversationGroup,
  carol_group: ConversationGroup,
}

impl SpaceWorld {
  fn new(maybe_policy: Option<CaldavPolicy>) -> Self {
    Self::with_scope(maybe_policy, CalendarScope::Space { space_id: SPACE })
  }

  /// A members group of `scope`: a space's, or the workspace's.
  fn with_scope(maybe_policy: Option<CaldavPolicy>, scope: CalendarScope) -> Self {
    let alice = Client::new(ALICE);
    let carol = Client::new(CAROL);
    let directory = TestDirectory::with(&[&alice.user, &carol.user]);
    let authority = SpaceAuthority {
      admins: vec![UserId::new(ALICE)],
      maybe_policy,
      policy_version: POLICY_VERSION,
      is_unread: false,
      roster_version: ROSTER_VERSION,
      maybe_demoted_at: None,
      vouched: Vec::new(),
    };
    let kind = match scope {
      CalendarScope::Space { space_id } => AnchorKind::SpaceMembers { space_id },
      CalendarScope::Workspace => AnchorKind::WorkspaceMembers,
    };
    let anchor = found(&alice, kind);
    let mut alice_group = ConversationGroup::create_anchored(
      &alice.provider,
      &alice.user.device,
      &alice.user.certificate,
      CONVERSATION,
      &anchor,
    )
    .unwrap();
    let add_carol = MembershipChange::new(CONVERSATION, 0, add(CAROL, HistoryShare::Full), &mut OsRng)
      .sign(&alice.user.device, alice.user.certificate.clone())
      .unwrap();
    let output = alice_group
      .commit_membership_change(
        &alice.provider,
        &alice.user.device,
        &add_carol,
        &[carol.key_package()],
        &directory,
        &authority,
      )
      .unwrap();
    alice_group.confirm_commit(&alice.provider).unwrap();
    let carol_group = ConversationGroup::join(
      &carol.provider,
      &output.maybe_welcome.unwrap(),
      CONVERSATION,
      &directory,
    )
    .unwrap();
    Self {
      scope,
      alice,
      carol,
      directory,
      authority,
      alice_group,
      carol_group,
    }
  }

  fn alice_commits(&mut self, protection: CalendarProtection, counter: u64) {
    let signed = self.alice_change(protection, counter);
    let output = self
      .alice_group
      .commit_calendar_protection(
        &self.alice.provider,
        &self.alice.user.device,
        &signed,
        &self.directory,
        &self.authority,
      )
      .unwrap();
    self.alice_group.confirm_commit(&self.alice.provider).unwrap();
    self.carol_processes(&output.commit).unwrap();
  }

  fn alice_change(&self, protection: CalendarProtection, counter: u64) -> SignedTeamProtectionChange {
    change(protection, counter, self.alice_group.epoch(), self.scope)
      .sign(&self.alice.user.device, self.alice.user.certificate.clone())
      .unwrap()
  }

  fn carol_change(&self, protection: CalendarProtection, counter: u64) -> SignedTeamProtectionChange {
    change(protection, counter, self.carol_group.epoch(), self.scope)
      .sign(&self.carol.user.device, self.carol.user.certificate.clone())
      .unwrap()
  }

  /// Carol commits the context change without TeamCraft's checks, as a modified client could.
  fn carol_raw_commit(&mut self, signed: &SignedTeamProtectionChange) -> Vec<u8> {
    let protections = self
      .carol_group
      .calendar_protections()
      .unwrap()
      .with_change(signed.unverified(), signed.signer_user());
    let extensions = with_calendar_protections(
      self.carol_group.group.extensions(),
      protections.to_bytes().unwrap(),
    )
    .unwrap();
    let mut aad = CALENDAR_PROTECTION_AAD_MAGIC.to_vec();
    aad.extend_from_slice(&signed.to_bytes().unwrap());
    self.carol_group.group.set_aad(aad);
    let output = self
      .carol_group
      .stage_context_commit(&self.carol.provider, &self.carol.user.device, extensions)
      .unwrap();
    self.carol_group.group.set_aad(Vec::new());
    self.carol_group.discard_commit(&self.carol.provider).unwrap();
    output.commit
  }

  /// Alice commits the change without TeamCraft's checks (as a device judging on an older roster
  /// would): only the members' verdict is tested.
  fn alice_raw_commit(&mut self, signed: &SignedTeamProtectionChange) -> Vec<u8> {
    let protections = self
      .alice_group
      .calendar_protections()
      .unwrap()
      .with_change(signed.unverified(), signed.signer_user());
    let extensions = with_calendar_protections(
      self.alice_group.group.extensions(),
      protections.to_bytes().unwrap(),
    )
    .unwrap();
    let mut aad = CALENDAR_PROTECTION_AAD_MAGIC.to_vec();
    aad.extend_from_slice(&signed.to_bytes().unwrap());
    self.alice_group.group.set_aad(aad);
    let output = self
      .alice_group
      .stage_context_commit(&self.alice.provider, &self.alice.user.device, extensions)
      .unwrap();
    self.alice_group.group.set_aad(Vec::new());
    self.alice_group.discard_commit(&self.alice.provider).unwrap();
    output.commit
  }

  fn alice_processes(&mut self, message: &[u8]) -> Result<GroupEvent, MlsError> {
    self
      .alice_group
      .process_message(&self.alice.provider, message, &self.directory, &self.authority)
  }

  fn carol_processes(&mut self, message: &[u8]) -> Result<GroupEvent, MlsError> {
    self
      .carol_group
      .process_message(&self.carol.provider, message, &self.directory, &self.authority)
  }
}

/// Space admins and the instance policy as a verified roster and policy would say; `is_unread`:
/// the roster can't be verified yet.
struct SpaceAuthority {
  admins: Vec<UserId>,
  maybe_policy: Option<CaldavPolicy>,
  policy_version: u64,
  is_unread: bool,
  /// The newest roster this device holds.
  roster_version: u64,
  /// The roster that took the admins off (their tenure ended there).
  maybe_demoted_at: Option<u64>,
  /// Members the roster vouches for as no guests (besides the admins).
  vouched: Vec<UserId>,
}

impl MembershipAuthority for SpaceAuthority {
  fn is_authorized(&self, actor: UserId, _: ConversationId, _: &MembershipAction) -> bool {
    self.admins.contains(&actor)
  }

  fn workspace_signer(&self, _: UserId, _: u64, _: Judged) -> Standing {
    Standing::Refused
  }

  fn calendar_admin(&self, user_id: UserId, _scope: CalendarScope, roster_version: u64) -> Standing {
    let was_admin_then = self.admins.contains(&user_id)
      && self
        .maybe_demoted_at
        .is_none_or(|demoted| roster_version < demoted);
    if self.is_unread || roster_version > self.roster_version {
      Standing::Unknown
    } else if was_admin_then {
      Standing::Confirmed
    } else {
      Standing::Refused
    }
  }

  fn calendar_member(&self, user_id: UserId, _scope: CalendarScope, roster_version: u64) -> Standing {
    if self.is_unread || roster_version > self.roster_version {
      Standing::Unknown
    } else if self.vouched.contains(&user_id) {
      Standing::Confirmed
    } else {
      Standing::Refused
    }
  }

  fn calendar_caldav(&self) -> Option<HeldCaldavPolicy> {
    self.maybe_policy.map(|policy| HeldCaldavPolicy {
      version: self.policy_version,
      policy,
    })
  }
}

fn change(
  protection: CalendarProtection,
  counter: u64,
  epoch: u64,
  scope: CalendarScope,
) -> TeamProtectionChange {
  TeamProtectionChange {
    conversation_id: CONVERSATION,
    scope,
    calendar_id: CALENDAR,
    protection,
    counter,
    signed_for_epoch: epoch,
    policy_version: POLICY_VERSION,
    roster_version: ROSTER_VERSION,
    signed_at_ms: 1_700_000_000_000,
  }
}

fn found(client: &Client, kind: AnchorKind) -> ChannelAnchor {
  ChannelAnchor::found(
    &client.user.device,
    &client.user.certificate,
    &Founding {
      conversation_id: CONVERSATION,
      kind,
      device_list_version: 1,
      signed_at_ms: 1_700_000_000_000,
      maybe_space_id: match kind {
        AnchorKind::SpaceMembers { space_id } => Some(space_id),
        _ => None,
      },
      name: "",
    },
  )
  .unwrap()
}
