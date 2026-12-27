//! A shared personal calendar's group (docs/calendar.md §5.4): who may commit what, one module per
//! row of the table in `group/share.rs`, against modified members and a server that replays.

use super::*;
use crate::calendar::{
  CALENDAR_SHARE_AAD_MAGIC, CalendarCryptoError, CalendarProtection, CalendarScope, ShareAccess,
  ShareAccessList, ShareLevel, ShareProgress, ShareTarget, SignedShareAccessList, TeamProtectionChange,
};
use crate::channel_anchor::{
  AnchorExpectation, AnchorKind, ChannelAnchor, ExpectedKind, Founding, Judged, Standing,
};
use crate::ids::{CalendarId, SpaceId};
use crate::mls::RejoinRequest;

const CALENDAR: CalendarId = CalendarId::new(77);
const EDITOR: UserId = UserId::new(BOB);
const READER: UserId = UserId::new(CAROL);

#[test]
fn the_anchor_names_the_calendar_and_its_owner() {
  let world = ShareWorld::new();
  let expected = |calendar_id, owner| AnchorExpectation {
    conversation_id: CONVERSATION,
    kind: ExpectedKind::CalendarShare { calendar_id, owner },
  };
  let verify = |expected: AnchorExpectation| {
    world
      .reader_group
      .verified_anchor(&expected, &world.directory, &world.authority)
  };
  assert!(verify(expected(CALENDAR, UserId::new(ALICE))).unwrap().is_some());
  // A server that names another calendar or another owner for the group.
  assert!(verify(expected(CalendarId::new(78), UserId::new(ALICE))).is_err());
  assert!(verify(expected(CALENDAR, EDITOR)).is_err());
  let as_channel = AnchorExpectation {
    conversation_id: CONVERSATION,
    kind: ExpectedKind::Channel,
  };
  assert!(verify(as_channel).is_err());
}

#[test]
fn every_member_holds_the_owners_list() {
  let world = ShareWorld::new();
  for group in [&world.owner_group, &world.editor_group, &world.reader_group] {
    let state = group.calendar_share().unwrap().unwrap();
    assert_eq!(state.calendar_id, CALENDAR);
    assert_eq!(state.owner.user_id, UserId::new(ALICE));
    assert_eq!(state.access.grant(EDITOR).unwrap().level, ShareLevel::Edit);
    assert_eq!(state.access.grant(READER).unwrap().level, ShareLevel::Read);
  }
}

#[test]
fn a_share_group_needs_its_own_constructor() {
  let alice = Client::new(ALICE);
  let anchor = share_anchor(&alice);
  assert!(matches!(
    ConversationGroup::create_anchored(
      &alice.provider,
      &alice.user.device,
      &alice.user.certificate,
      CONVERSATION,
      &anchor,
    ),
    Err(MlsError::NotACalendarShare)
  ));
}

mod access_list {
  use super::*;

  #[test]
  fn the_owner_changes_a_level() {
    let mut world = ShareWorld::new();
    let list = world.owner_list(&[(BOB, ShareLevel::Read), (CAROL, ShareLevel::Edit)]);
    let commit = world.owner_commits_list(&list);
    for result in [world.editor_processes(&commit), world.reader_processes(&commit)] {
      let GroupEvent::MembershipChanged(update) = result.unwrap() else {
        panic!("expected a commit")
      };
      assert!(update.is_share_access_change);
    }
    let access = world.reader_group.calendar_share().unwrap().unwrap().access;
    assert_eq!(access.grant(EDITOR).unwrap().level, ShareLevel::Read);
    assert_eq!(access.grant(READER).unwrap().level, ShareLevel::Edit);
    assert_eq!(access.former_editors().len(), 1);
  }

  #[test]
  fn an_editor_cannot_sign_one() {
    let mut world = ShareWorld::new();
    // Bob signs a list that raises Carol, in his own name.
    let forged = world
      .next_list(&[(BOB, ShareLevel::Edit), (CAROL, ShareLevel::Edit)])
      .sign(&world.editor.user.device, world.editor.user.certificate.clone())
      .unwrap();
    assert!(
      world
        .editor_group
        .commit_share_access(&world.editor.provider, &world.editor.user.device, &forged)
        .is_err()
    );
    let commit = world.editor_raw_list(&forged);
    let error = world.reader_processes(&commit).unwrap_err();
    assert!(matches!(error, MlsError::CalendarProtection(_)), "{error}");
  }

  #[test]
  fn a_member_cannot_commit_the_owners_list_for_them() {
    let mut world = ShareWorld::new();
    let list = world.owner_list(&[(BOB, ShareLevel::Edit), (CAROL, ShareLevel::Edit)]);
    let commit = world.editor_raw_list(&list);
    let error = world.reader_processes(&commit).unwrap_err();
    assert!(matches!(error, MlsError::ShareListNotOwners(_)), "{error}");
  }

  #[test]
  fn a_replayed_list_is_refused() {
    let mut world = ShareWorld::new();
    let raised = world.owner_list(&[(BOB, ShareLevel::Edit), (CAROL, ShareLevel::Edit)]);
    let commit = world.owner_commits_list(&raised);
    world.editor_processes(&commit).unwrap();
    world.reader_processes(&commit).unwrap();
    let lowered = world.owner_list(&[(BOB, ShareLevel::Edit), (CAROL, ShareLevel::Read)]);
    let commit = world.owner_commits_list(&lowered);
    world.editor_processes(&commit).unwrap();
    world.reader_processes(&commit).unwrap();
    // Even the owner's own device can't commit the older list again.
    let commit = world.owner_raw_list(&raised);
    assert!(matches!(
      world.editor_processes(&commit),
      Err(MlsError::CalendarProtection(
        CalendarCryptoError::CounterRolledBack { .. }
      ))
    ));
  }

  #[test]
  fn a_list_signed_for_an_older_epoch_is_refused() {
    let mut world = ShareWorld::new();
    let stale = world.owner_list(&[(BOB, ShareLevel::Edit), (CAROL, ShareLevel::Read)]);
    // Bob is removed before the list gets in: it would give him access again.
    world.commit_removal(DAVE, remove(BOB));
    assert!(
      world
        .owner_group
        .commit_share_access(&world.owner.provider, &world.owner.user.device, &stale)
        .is_err()
    );
    let commit = world.owner_raw_list(&stale);
    assert!(world.reader_processes(&commit).is_err());
  }

  /// The context must hold what the signed list says, nothing more.
  #[test]
  fn a_context_that_says_more_than_the_list_is_refused() {
    let mut world = ShareWorld::new();
    let signed = world.owner_list(&[(BOB, ShareLevel::Edit), (CAROL, ShareLevel::Read)]);
    let other = world.owner_list(&[(BOB, ShareLevel::Edit), (CAROL, ShareLevel::Edit)]);
    let extensions = super::super::super::share::with_share_access(
      world.owner_group.group.extensions(),
      &ShareAccess::new(other),
    )
    .unwrap();
    let commit = raw_commit(
      &mut world.owner_group,
      &world.owner,
      &[],
      &[],
      list_aad(&signed),
      Some(extensions),
    );
    assert!(matches!(
      world.reader_processes(&commit),
      Err(MlsError::ContextChangeMismatch)
    ));
  }
}

mod adding {
  use super::*;

  #[test]
  fn only_people_on_the_list() {
    let mut world = ShareWorld::new();
    let add_dave = world.change(ALICE, add(DAVE, HistoryShare::Full));
    let key_package = world.admin.key_package();
    assert!(matches!(
      world.owner_commits(&add_dave, std::slice::from_ref(&key_package)),
      Err(MlsError::ShareRefused { .. })
    ));
    let commit = raw_commit(
      &mut world.owner_group,
      &world.owner,
      &[key_package],
      &[],
      add_dave.to_bytes().unwrap(),
      None,
    );
    assert!(world.reader_processes(&commit).is_err());
  }

  /// A workspace owner or admin may remove, never add, not even themselves.
  #[test]
  fn an_admin_or_editor_adds_nobody() {
    let mut world = ShareWorld::new();
    let list = world.owner_list(&[
      (BOB, ShareLevel::Edit),
      (CAROL, ShareLevel::Read),
      (DAVE, ShareLevel::Read),
    ]);
    let commit = world.owner_commits_list(&list);
    world.editor_processes(&commit).unwrap();
    world.reader_processes(&commit).unwrap();
    // On the list, but signed by the admin or an editor, or committed by another than the owner.
    for signer in [DAVE, BOB, ALICE] {
      let signed = world.change(signer, add(DAVE, HistoryShare::Full));
      let commit = raw_commit(
        &mut world.editor_group,
        &world.editor,
        &[world.admin.key_package()],
        &[],
        signed.to_bytes().unwrap(),
        None,
      );
      let error = world.reader_processes(&commit).unwrap_err();
      assert!(
        matches!(error, MlsError::ShareRefused { .. }),
        "signed by {signer}: {error}"
      );
    }
    let signed = world.change(ALICE, add(DAVE, HistoryShare::Full));
    let commit = world
      .owner_commits(&signed, &[world.admin.key_package()])
      .unwrap()
      .commit;
    world.reader_processes(&commit).unwrap();
  }

  /// The server hands out a key package under a key the owner never confirmed.
  #[test]
  fn another_identity_key_than_the_granted_one_is_refused() {
    let mut world = ShareWorld::new();
    world.commit_removal(BOB, remove(BOB));
    let list = world.owner_list(&[(BOB, ShareLevel::Edit), (CAROL, ShareLevel::Read)]);
    let commit = world.owner_commits_list(&list);
    world.reader_processes(&commit).unwrap();
    let impostor = Client::new(BOB);
    world.directory = TestDirectory::with(&[
      &world.owner.user,
      &impostor.user,
      &world.reader.user,
      &world.admin.user,
    ]);
    let signed = world.change(ALICE, add(BOB, HistoryShare::Full));
    assert!(matches!(
      world.owner_commits(&signed, &[impostor.key_package()]),
      Err(MlsError::NotShared(EDITOR))
    ));
    let commit = raw_commit(
      &mut world.owner_group,
      &world.owner,
      &[impostor.key_package()],
      &[],
      signed.to_bytes().unwrap(),
      None,
    );
    assert!(matches!(
      world.reader_processes(&commit),
      Err(MlsError::NotShared(EDITOR))
    ));
  }

  #[test]
  fn a_person_adds_their_own_devices_and_nobody_elses() {
    let mut world = ShareWorld::new();
    let laptop = Client::from_user(world.editor.user.new_device(BOB * 100 + 1));
    let output = world
      .editor_group
      .commit_device_additions(
        &world.editor.provider,
        &world.editor.user.device,
        &[laptop.key_package()],
        &world.directory,
      )
      .unwrap();
    world.editor_group.confirm_commit(&world.editor.provider).unwrap();
    world.owner_processes(&output.commit).unwrap();
    world.reader_processes(&output.commit).unwrap();

    // Carol adds a device of Bob's.
    let phone = Client::from_user(world.editor.user.new_device(BOB * 100 + 2));
    assert!(
      world
        .reader_group
        .commit_device_additions(
          &world.reader.provider,
          &world.reader.user.device,
          &[phone.key_package()],
          &world.directory,
        )
        .is_err()
    );
    let commit = raw_commit(
      &mut world.reader_group,
      &world.reader,
      &[phone.key_package()],
      &[],
      Vec::new(),
      None,
    );
    assert!(world.owner_processes(&commit).is_err());
  }

  #[test]
  fn a_further_device_joins_on_its_own_only_with_a_grant() {
    let mut world = ShareWorld::new();
    let info = world
      .owner_group
      .export_group_info(&world.owner.provider, &world.owner.user.device)
      .unwrap();
    let join = |client: &Client, info: &[u8], directory: &TestDirectory| {
      ConversationGroup::join_external(
        &client.provider,
        &client.user.device,
        &client.user.certificate,
        info,
        CONVERSATION,
        0,
        directory,
      )
      .map(|(_, output)| output.commit)
    };
    let laptop = Client::from_user(world.reader.user.new_device(CAROL * 100 + 1));
    let commit = join(&laptop, &info, &world.directory).unwrap();
    world.owner_processes(&commit).unwrap();
    // The admin isn't in the group: no own way in.
    let info = world
      .owner_group
      .export_group_info(&world.owner.provider, &world.owner.user.device)
      .unwrap();
    assert!(join(&world.admin, &info, &world.directory).is_err());
  }

  #[test]
  fn a_member_adds_a_lost_device_back() {
    let mut world = ShareWorld::new();
    let request = RejoinRequest::new(
      CONVERSATION,
      world.reader_group.epoch(),
      member(&world.reader.user),
      &mut OsRng,
    )
    .sign(&world.reader.user.device, world.reader.user.certificate.clone())
    .unwrap();
    let output = world
      .editor_group
      .commit_rejoin(
        &world.editor.provider,
        &world.editor.user.device,
        &request,
        &world.reader.key_package(),
        &world.directory,
      )
      .unwrap();
    world.editor_group.confirm_commit(&world.editor.provider).unwrap();
    world.owner_processes(&output.commit).unwrap();
    let access = world.owner_group.calendar_share().unwrap().unwrap().access;
    assert!(access.grant(READER).is_some(), "a rejoin ends no grant");
  }
}

mod removing {
  use super::*;

  /// The person, the owner and a workspace admin may; the grant ends with it, for everybody.
  #[test]
  fn ends_the_grant() {
    for signer in [BOB, ALICE, DAVE] {
      let mut world = ShareWorld::new();
      world.commit_removal(signer, remove(BOB));
      for group in [&world.owner_group, &world.reader_group] {
        let access = group.calendar_share().unwrap().unwrap().access;
        assert!(access.grant(EDITOR).is_none(), "signed by {signer}");
        assert_eq!(access.former_editors()[0].user_id, EDITOR);
      }
      // A reactivated account or a guest made a member again: the old grant doesn't bring them back.
      let signed = world.change(ALICE, add(BOB, HistoryShare::Full));
      let key_package = world.editor.key_package();
      assert!(matches!(
        world.owner_commits(&signed, std::slice::from_ref(&key_package)),
        Err(MlsError::ShareRefused { .. })
      ));
      let commit = raw_commit(
        &mut world.owner_group,
        &world.owner,
        std::slice::from_ref(&key_package),
        &[],
        signed.to_bytes().unwrap(),
        None,
      );
      assert!(world.reader_processes(&commit).is_err());
      // A new list of the owner's does.
      let list = world.owner_list(&[(BOB, ShareLevel::Edit), (CAROL, ShareLevel::Read)]);
      let commit = world.owner_commits_list(&list);
      world.reader_processes(&commit).unwrap();
      let signed = world.change(ALICE, add(BOB, HistoryShare::Full));
      let commit = world.owner_commits(&signed, &[key_package]).unwrap().commit;
      world.reader_processes(&commit).unwrap();
    }
  }

  /// A modified member removes somebody but leaves their grant in place.
  #[test]
  fn that_keeps_the_grant_is_refused() {
    let mut world = ShareWorld::new();
    let signed = world.change(DAVE, remove(BOB));
    let leaf = leaf_of(&world.owner_group, BOB * 100);
    let commit = raw_commit(
      &mut world.owner_group,
      &world.owner,
      &[],
      &[leaf],
      signed.to_bytes().unwrap(),
      None,
    );
    assert!(matches!(
      world.reader_processes(&commit),
      Err(MlsError::ContextChangeMismatch)
    ));
  }

  #[test]
  fn the_last_device_ends_the_grant_only_by_an_admin() {
    for (signer, is_ended) in [(BOB, false), (ALICE, false), (DAVE, true)] {
      let mut world = ShareWorld::new();
      world.commit_removal(
        signer,
        MembershipAction::RemoveDevice {
          user_id: EDITOR,
          device_id: DeviceId::new(BOB * 100),
        },
      );
      let access = world.reader_group.calendar_share().unwrap().unwrap().access;
      assert_eq!(access.grant(EDITOR).is_none(), is_ended, "signed by {signer}");
    }
  }

  #[test]
  fn another_member_or_the_owner_is_refused() {
    let mut world = ShareWorld::new();
    // An editor removes a reader; an editor or an admin removes the owner.
    for (signer, target) in [(BOB, CAROL), (BOB, ALICE), (DAVE, ALICE), (ALICE, ALICE)] {
      let signed = world.change(signer, remove(target));
      let leaf = leaf_of(&world.editor_group, target * 100);
      let commit = raw_commit(
        &mut world.editor_group,
        &world.editor,
        &[],
        &[leaf],
        signed.to_bytes().unwrap(),
        None,
      );
      let result = if target == CAROL {
        world.owner_processes(&commit)
      } else {
        world.reader_processes(&commit)
      };
      assert!(
        matches!(result, Err(MlsError::ShareRefused { .. })),
        "{signer} removes {target}"
      );
    }
  }

  /// A device that hasn't read the roster stays in its epoch and asks to be added back: the commit
  /// is judged only once, so the app reads the roster before (`users_named_in_change`).
  #[test]
  fn by_an_admin_waits_for_the_roster() {
    let mut world = ShareWorld::new();
    let signed = world.change(DAVE, remove(BOB));
    let output = world.owner_commits(&signed, &[]).unwrap();
    world.authority.is_unread = true;
    let epoch = world.reader_group.epoch();
    let error = world.reader_processes(&output.commit).unwrap_err();
    assert!(error.is_calendar_retry(), "{error}");
    assert_eq!(world.reader_group.epoch(), epoch);
    let named = crate::mls::users_named_in_change(&output.commit);
    assert_eq!(named, [UserId::new(BOB), UserId::new(DAVE)]);
  }

  #[test]
  fn without_a_signature_is_refused() {
    let mut world = ShareWorld::new();
    let leaf = leaf_of(&world.editor_group, CAROL * 100);
    let commit = raw_commit(
      &mut world.editor_group,
      &world.editor,
      &[],
      &[leaf],
      Vec::new(),
      None,
    );
    assert!(matches!(
      world.owner_processes(&commit),
      Err(MlsError::MissingSignedChange)
    ));
  }
}

/// Review condition 1: a shared calendar stays encrypted, whoever asks.
#[test]
fn nobody_switches_the_protection() {
  let mut world = ShareWorld::new();
  for scope in [
    CalendarScope::Workspace,
    CalendarScope::Space {
      space_id: SpaceId::new(5),
    },
  ] {
    for is_owner in [true, false] {
      let client = if is_owner { &world.owner } else { &world.editor };
      let signed = TeamProtectionChange {
        conversation_id: CONVERSATION,
        scope,
        calendar_id: CALENDAR,
        protection: CalendarProtection::ServerReadable,
        counter: 1,
        signed_for_epoch: world.owner_group.epoch(),
        policy_version: 1,
        roster_version: 1,
        signed_at_ms: 1_700_000_000_000,
      }
      .sign(&client.user.device, client.user.certificate.clone())
      .unwrap();
      let group = if is_owner {
        &mut world.owner_group
      } else {
        &mut world.editor_group
      };
      assert!(matches!(
        group.commit_calendar_protection(
          &client.provider,
          &client.user.device,
          &signed,
          &world.directory,
          &world.authority,
        ),
        Err(MlsError::NotSpaceMembers)
      ));
      // A modified client commits it with the protections added to the context.
      let mut extensions: Vec<Extension> = group.group.extensions().iter().cloned().collect();
      let protections = crate::calendar::TeamCalendarProtections::default()
        .with_change(signed.unverified(), signed.signer_user());
      extensions.push(Extension::Unknown(
        CALENDAR_PROTECTIONS_EXTENSION_TYPE,
        UnknownExtension(protections.to_bytes().unwrap()),
      ));
      let mut aad = CALENDAR_PROTECTION_AAD_MAGIC.to_vec();
      aad.extend_from_slice(&signed.to_bytes().unwrap());
      group.group.set_aad(aad);
      let staged = Extensions::from_vec(extensions).ok().and_then(|extensions| {
        group
          .stage_commit_with(
            &client.provider,
            &client.user.device,
            Vec::new(),
            Vec::new(),
            false,
            Some(extensions),
          )
          .ok()
      });
      group.group.set_aad(Vec::new());
      group.discard_commit(&client.provider).unwrap();
      // openmls may refuse an extension the group doesn't require already; if it doesn't, the
      // members do.
      if let Some(output) = staged {
        assert!(world.reader_processes(&output.commit).is_err());
      }
    }
  }
}

#[test]
fn nobody_renames_the_group() {
  let mut world = ShareWorld::new();
  assert!(world.owner_group.calendar_share().unwrap().is_some());
  let extensions = world.owner_group.group.extensions().clone();
  let mut aad = PROPERTIES_CHANGE_AAD_MAGIC.to_vec();
  aad.extend_from_slice(&[0; 8]);
  let commit = raw_commit(
    &mut world.owner_group,
    &world.owner,
    &[],
    &[],
    aad,
    Some(extensions),
  );
  assert!(world.reader_processes(&commit).is_err());
}

/// The owner (Alice), somebody who may edit (Bob) and a reader (Carol); Dave is a workspace admin
/// outside the group.
struct ShareWorld {
  owner: Client,
  editor: Client,
  reader: Client,
  admin: Client,
  directory: TestDirectory,
  authority: ShareAuthority,
  owner_group: ConversationGroup,
  editor_group: ConversationGroup,
  reader_group: ConversationGroup,
}

impl ShareWorld {
  fn new() -> Self {
    let owner = Client::new(ALICE);
    let editor = Client::new(BOB);
    let reader = Client::new(CAROL);
    let admin = Client::new(DAVE);
    let directory = TestDirectory::with(&[&owner.user, &editor.user, &reader.user, &admin.user]);
    let authority = ShareAuthority { is_unread: false };
    let first_list = ShareAccessList::founding(CONVERSATION, CALENDAR)
      .sign(&owner.user.device, owner.user.certificate.clone())
      .unwrap();
    let mut owner_group = ConversationGroup::create_calendar_share(
      &owner.provider,
      &owner.user.device,
      &owner.user.certificate,
      CONVERSATION,
      &share_anchor(&owner),
      first_list,
    )
    .unwrap();
    let list = next_list(
      &owner_group,
      &[
        target(&editor, ShareLevel::Edit),
        target(&reader, ShareLevel::Read),
      ],
    )
    .sign(&owner.user.device, owner.user.certificate.clone())
    .unwrap();
    owner_group
      .commit_share_access(&owner.provider, &owner.user.device, &list)
      .unwrap();
    owner_group.confirm_commit(&owner.provider).unwrap();
    let mut add_person = |client: &Client| {
      let action = add(client.user.user_id.get(), HistoryShare::Full);
      let signed = MembershipChange::new(CONVERSATION, owner_group.epoch(), action, &mut OsRng)
        .sign(&owner.user.device, owner.user.certificate.clone())
        .unwrap();
      let output = owner_group
        .commit_membership_change(
          &owner.provider,
          &owner.user.device,
          &signed,
          &[client.key_package()],
          &directory,
          &authority,
        )
        .unwrap();
      owner_group.confirm_commit(&owner.provider).unwrap();
      let group = ConversationGroup::join(
        &client.provider,
        output.maybe_welcome.as_ref().unwrap(),
        CONVERSATION,
        &directory,
      )
      .unwrap();
      (group, output.commit)
    };
    let (mut editor_group, _) = add_person(&editor);
    let (reader_group, commit) = add_person(&reader);
    editor_group
      .process_message(&editor.provider, &commit, &directory, &authority)
      .unwrap();
    Self {
      owner,
      editor,
      reader,
      admin,
      directory,
      authority,
      owner_group,
      editor_group,
      reader_group,
    }
  }

  fn client(&self, user: u64) -> &Client {
    match user {
      ALICE => &self.owner,
      BOB => &self.editor,
      CAROL => &self.reader,
      _ => &self.admin,
    }
  }

  fn next_list(&self, people: &[(u64, ShareLevel)]) -> ShareAccessList {
    let targets: Vec<ShareTarget> = people
      .iter()
      .map(|(user, level)| target(self.client(*user), *level))
      .collect();
    next_list(&self.owner_group, &targets)
  }

  fn owner_list(&self, people: &[(u64, ShareLevel)]) -> SignedShareAccessList {
    self
      .next_list(people)
      .sign(&self.owner.user.device, self.owner.user.certificate.clone())
      .unwrap()
  }

  fn owner_commits_list(&mut self, list: &SignedShareAccessList) -> Vec<u8> {
    let output = self
      .owner_group
      .commit_share_access(&self.owner.provider, &self.owner.user.device, list)
      .unwrap();
    self.owner_group.confirm_commit(&self.owner.provider).unwrap();
    output.commit
  }

  /// A signed change for the group's current epoch.
  fn change(&self, signer: u64, action: MembershipAction) -> SignedMembershipChange {
    let user = &self.client(signer).user;
    MembershipChange::new(CONVERSATION, self.owner_group.epoch(), action, &mut OsRng)
      .sign(&user.device, user.certificate.clone())
      .unwrap()
  }

  fn owner_commits(
    &mut self,
    signed: &SignedMembershipChange,
    key_packages: &[Vec<u8>],
  ) -> Result<CommitOutput, MlsError> {
    let output = self.owner_group.commit_membership_change(
      &self.owner.provider,
      &self.owner.user.device,
      signed,
      key_packages,
      &self.directory,
      &self.authority,
    )?;
    self.owner_group.confirm_commit(&self.owner.provider).unwrap();
    Ok(output)
  }

  /// The owner's device commits `signer`'s removal and the reader takes it.
  fn commit_removal(&mut self, signer: u64, action: MembershipAction) {
    let signed = self.change(signer, action);
    let output = self.owner_commits(&signed, &[]).unwrap();
    self.reader_processes(&output.commit).unwrap();
  }

  fn editor_raw_list(&mut self, signed: &SignedShareAccessList) -> Vec<u8> {
    raw_list(&mut self.editor_group, &self.editor, signed)
  }

  fn owner_raw_list(&mut self, signed: &SignedShareAccessList) -> Vec<u8> {
    raw_list(&mut self.owner_group, &self.owner, signed)
  }

  fn owner_processes(&mut self, message: &[u8]) -> Result<GroupEvent, MlsError> {
    self
      .owner_group
      .process_message(&self.owner.provider, message, &self.directory, &self.authority)
  }

  fn editor_processes(&mut self, message: &[u8]) -> Result<GroupEvent, MlsError> {
    self
      .editor_group
      .process_message(&self.editor.provider, message, &self.directory, &self.authority)
  }

  fn reader_processes(&mut self, message: &[u8]) -> Result<GroupEvent, MlsError> {
    self
      .reader_group
      .process_message(&self.reader.provider, message, &self.directory, &self.authority)
  }
}

/// Dave is a workspace admin; the server's roles would let everybody do everything.
struct ShareAuthority {
  is_unread: bool,
}

impl MembershipAuthority for ShareAuthority {
  fn is_authorized(&self, _: UserId, _: ConversationId, _: &MembershipAction) -> bool {
    true
  }

  fn workspace_signer(&self, user_id: UserId, _: u64, _: Judged) -> Standing {
    if self.is_unread {
      Standing::Unknown
    } else if user_id == UserId::new(DAVE) {
      Standing::Confirmed
    } else {
      Standing::Refused
    }
  }
}

fn next_list(group: &ConversationGroup, targets: &[ShareTarget]) -> ShareAccessList {
  group
    .calendar_share()
    .unwrap()
    .unwrap()
    .access
    .next_list(targets, &ShareProgress::default(), group.epoch())
}

fn target(client: &Client, level: ShareLevel) -> ShareTarget {
  ShareTarget {
    user_id: client.user.user_id,
    identity_key: client.user.identity.public_key(),
    level,
  }
}

fn remove(user: u64) -> MembershipAction {
  MembershipAction::RemoveUser {
    user_id: UserId::new(user),
  }
}

fn list_aad(signed: &SignedShareAccessList) -> Vec<u8> {
  let mut aad = CALENDAR_SHARE_AAD_MAGIC.to_vec();
  aad.extend_from_slice(&signed.to_bytes().unwrap());
  aad
}

/// Commits `signed` with its context, without TeamCraft's checks.
fn raw_list(group: &mut ConversationGroup, client: &Client, signed: &SignedShareAccessList) -> Vec<u8> {
  let extensions =
    super::super::share::with_share_access(group.group.extensions(), &ShareAccess::new(signed.clone()))
      .unwrap();
  raw_commit(group, client, &[], &[], list_aad(signed), Some(extensions))
}

/// A commit as a modified member would make it, not merged by its maker.
fn raw_commit(
  group: &mut ConversationGroup,
  client: &Client,
  key_packages: &[Vec<u8>],
  removals: &[LeafNodeIndex],
  aad: Vec<u8>,
  maybe_extensions: Option<Extensions<GroupContext>>,
) -> Vec<u8> {
  let key_packages = key_packages
    .iter()
    .map(|bytes| {
      KeyPackageIn::tls_deserialize_exact(bytes.as_slice())
        .unwrap()
        .validate(client.provider.crypto(), ProtocolVersion::Mls10)
        .unwrap()
    })
    .collect();
  let removals = removals
    .iter()
    .map(|index| (*index, member(&client.user)))
    .collect();
  group.group.set_aad(aad);
  let output = group.stage_commit_with(
    &client.provider,
    &client.user.device,
    key_packages,
    removals,
    false,
    maybe_extensions,
  );
  group.group.set_aad(Vec::new());
  group.discard_commit(&client.provider).unwrap();
  output.unwrap().commit
}

fn leaf_of(group: &ConversationGroup, device_id: u64) -> LeafNodeIndex {
  group
    .group
    .members()
    .find(|member| credential::member_of(&member.credential).unwrap().device_id.get() == device_id)
    .unwrap()
    .index
}

fn share_anchor(owner: &Client) -> ChannelAnchor {
  ChannelAnchor::found(
    &owner.user.device,
    &owner.user.certificate,
    &Founding {
      conversation_id: CONVERSATION,
      kind: AnchorKind::CalendarShare {
        calendar_id: CALENDAR,
      },
      device_list_version: 1,
      signed_at_ms: 1_700_000_000_000,
      maybe_space_id: None,
      name: "",
    },
  )
  .unwrap()
}
