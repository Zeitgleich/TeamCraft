//! Sharing a personal calendar with single people (docs/calendar.md §5.4): both levels, withdrawal
//! and sealing again, and what a hostile server, recipient or former editor can't do.
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

#[cfg(feature = "ui")]
use teamcraft_client_api::backend::ChatBackend as _;
use teamcraft_client_api::calendar::view::{
  AuthorMark, DraftTiming, EditScope, EntryDetailsView, EntryDraft, EntryKindView, EntryRef, ShowAsView,
};
#[cfg(feature = "ui")]
use teamcraft_client_api::calendar::view::{
  CalendarCommand, CalendarSharingView, CalendarView, SharedEntries, SharedPersonState,
};
use teamcraft_core::api::fake::FakeServer;
use teamcraft_core::calendar_store::{self, SharingRight, SharingState, StoredCalendar};
use teamcraft_core::client::{ProtectionSwitchOutcome, ShareChange};
#[cfg(feature = "ui")]
use teamcraft_core::clock::ManualClock;
use teamcraft_core::error::CoreError;
use teamcraft_core::store::MemoryStore;
use teamcraft_core::workspace::RosterRole;
use teamcraft_proto::{
  CalendarEventId, CalendarId, CalendarObjectResponse, CalendarPayload, CalendarShareLevel, ConversationId,
  UserId, WorkspacePolicy,
};

use crate::calendar_series::{occurrence_on, owned, standup, titles};
use crate::common::{self, Peer, TestClient, settle};

/// Alice shares her calendar with Bob for reading: he reads what was there before and what comes
/// after, and can't change anything. Everything the server holds is sealed in the group by then.
#[tokio::test]
async fn a_reader_sees_the_whole_calendar_and_changes_nothing() {
  let (server, mut alice, mut bob, mut carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  let before = write(&mut alice, calendar, "Dentist").await;
  let deleted = write(&mut alice, calendar, "Cancelled").await;
  delete(&mut alice, calendar, deleted).await;
  let bob_id = bob.client.user_id();
  let change = alice
    .client
    .share_calendar(calendar, bob_id, CalendarShareLevel::Read)
    .await
    .unwrap();
  assert_eq!(change, ShareChange::Done);
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;

  assert_eq!(title(&bob.store, calendar, before), Some("Dentist".into()));
  assert_eq!(title(&bob.store, calendar, deleted), None);
  let shown = stored(&bob.store, calendar);
  assert!(shown.is_shared_with_me() && !shown.is_waiting_for_access);
  let state = sharing(&bob.store, calendar);
  assert_eq!(state.right, SharingRight::Read);
  assert_eq!(state.owner, alice.client.user_id());
  assert!(state.is_history_sealed && state.former_editors.is_empty());
  let objects = server.calendar_objects(calendar);
  assert_eq!(objects.len(), 2);
  assert!(objects.iter().all(|object| epoch_of(object).is_some()));

  let details = details(&bob.store, calendar, before).unwrap();
  assert!(!details.can_edit && details.author == AuthorMark::Verified);
  assert!(save(&mut bob, calendar, before, "Mine").is_err());
  let after = write(&mut alice, calendar, "Lunch").await;
  bob.client.sync_calendars(true).await.unwrap();
  assert_eq!(title(&bob.store, calendar, after), Some("Lunch".into()));
  // Nobody else has any of it.
  assert!(maybe_stored(&carol.store, calendar).is_none());
}

/// The server lists a shared calendar before the owner's device has added Bob's to the group: a list
/// read in between waits for access, and joining the group ends that by itself.
#[tokio::test]
async fn a_list_read_before_the_group_is_read_again_after_joining() {
  let (_server, mut alice, mut bob, _carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  let entry = write(&mut alice, calendar, "Dentist").await;
  let bob_id = bob.client.user_id();
  alice
    .client
    .share_calendar(calendar, bob_id, CalendarShareLevel::Read)
    .await
    .unwrap();
  bob.client.sync_calendars(true).await.unwrap();
  assert!(stored(&bob.store, calendar).is_waiting_for_access);
  assert!(!bob.client.are_calendars_stale().unwrap());

  bob.client.sync_welcomes().await.unwrap();
  assert!(bob.client.are_calendars_stale().unwrap());
  bob.client.sync_calendars(false).await.unwrap();
  assert!(!stored(&bob.store, calendar).is_waiting_for_access);

  // The owner's device seals what was there before for the group after that.
  finish(&mut [&mut alice, &mut bob]).await;
  assert_eq!(title(&bob.store, calendar, entry), Some("Dentist".into()));
}

/// With "Edit" Bob writes and deletes like the owner; both see each other's changes.
#[tokio::test]
async fn an_editor_writes_and_deletes() {
  let (_server, mut alice, mut bob, mut carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  let first = write(&mut alice, calendar, "Dentist").await;
  let second = write(&mut alice, calendar, "Lunch").await;
  share(&mut alice, calendar, &bob, CalendarShareLevel::Edit).await;
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;

  assert!(details(&bob.store, calendar, first).unwrap().can_edit);
  save(&mut bob, calendar, first, "Dentist, moved").unwrap();
  assert_eq!(bob.client.flush_calendar_outbox().await.unwrap(), 1);
  delete(&mut bob, calendar, second).await;
  let third = write(&mut bob, calendar, "From Bob").await;
  alice.client.sync_calendars(true).await.unwrap();
  assert_eq!(
    title(&alice.store, calendar, first),
    Some("Dentist, moved".into())
  );
  assert_eq!(title(&alice.store, calendar, second), None);
  assert_eq!(title(&alice.store, calendar, third), Some("From Bob".into()));
}

/// The server's list is no right: a server that calls the reader Bob an editor, and a client of his
/// that skips its own check, get nothing past the owner's signed list.
#[tokio::test]
async fn a_readers_write_the_server_took_is_refused() {
  let (server, mut alice, mut bob, mut carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  let event = write(&mut alice, calendar, "Dentist").await;
  share(&mut alice, calendar, &bob, CalendarShareLevel::Read).await;
  share(&mut alice, calendar, &carol, CalendarShareLevel::Read).await;
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;

  server.force_calendar_share(calendar, bob.client.user_id(), Some(CalendarShareLevel::Edit));
  bob.client.sync_calendars(true).await.unwrap();
  assert_eq!(sharing(&bob.store, calendar).right, SharingRight::Read);
  claim_right(&bob.store, calendar, SharingRight::Edit);
  save(&mut bob, calendar, event, "Hijacked").unwrap();
  assert_eq!(bob.client.flush_calendar_outbox().await.unwrap(), 1);
  for peer in [&mut alice, &mut carol] {
    peer.client.sync_calendars(true).await.unwrap();
    assert_eq!(
      title(&peer.store, calendar, event),
      Some("Dentist".into()),
      "{}",
      peer.name
    );
  }
  // The owner's next change replaces what the others refused.
  save(&mut alice, calendar, event, "Dentist, moved").unwrap();
  alice.client.flush_calendar_outbox().await.unwrap();
  carol.client.sync_calendars(true).await.unwrap();
  assert_eq!(
    title(&carol.store, calendar, event),
    Some("Dentist, moved".into())
  );
}

/// Somebody the server adds by itself never gets a key.
#[tokio::test]
async fn a_share_the_server_invented_lets_nobody_in() {
  let (server, mut alice, mut bob, mut carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  let event = write(&mut alice, calendar, "Dentist").await;
  share(&mut alice, calendar, &bob, CalendarShareLevel::Edit).await;
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;

  let carol_id = carol.client.user_id();
  server.force_calendar_share(calendar, carol_id, Some(CalendarShareLevel::Edit));
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  let group = group_of(&alice.store, calendar);
  assert!(!alice.client.group_users(group).unwrap().contains(&carol_id));
  assert!(!carol.client.has_group(group).unwrap());
  assert_eq!(title(&carol.store, calendar, event), None);
}

/// Withdrawing ends the access: the group's key changes, and the server letting Bob in again
/// doesn't bring him back; Alice granting it again does.
#[tokio::test]
async fn a_withdrawn_share_ends_until_the_owner_grants_it_again() {
  let (server, mut alice, mut bob, mut carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  write(&mut alice, calendar, "Dentist").await;
  share(&mut alice, calendar, &bob, CalendarShareLevel::Read).await;
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  let group = group_of(&alice.store, calendar);
  let bob_id = bob.client.user_id();
  let epoch = alice.client.group_epoch(group).unwrap();

  let change = alice
    .client
    .withdraw_calendar_share(calendar, bob_id)
    .await
    .unwrap();
  assert_eq!(change, ShareChange::Done);
  assert!(alice.client.group_epoch(group).unwrap() > epoch);
  assert!(sharing(&alice.store, calendar).shares.is_empty());
  let secret = write(&mut alice, calendar, "Surprise party").await;

  server.force_calendar_share(calendar, bob_id, Some(CalendarShareLevel::Read));
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert!(!alice.client.group_users(group).unwrap().contains(&bob_id));
  assert_eq!(title(&bob.store, calendar, secret), None);

  share(&mut alice, calendar, &bob, CalendarShareLevel::Read).await;
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert_eq!(title(&bob.store, calendar, secret), Some("Surprise party".into()));
}

/// What a former editor wrote stays: Alice's device seals it again under her name. Then a late
/// entry of theirs from the old time is refused, by a device that joins later too, and so is the
/// old copy of one that was sealed again.
#[tokio::test]
async fn a_former_editors_entries_stay_and_their_late_ones_dont() {
  let (server, mut alice, mut bob, mut carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  write(&mut alice, calendar, "Dentist").await;
  share(&mut alice, calendar, &carol, CalendarShareLevel::Edit).await;
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  let kept = write(&mut carol, calendar, "From Carol").await;
  let dropped = write(&mut carol, calendar, "Deleted by Carol").await;
  delete(&mut carol, calendar, dropped).await;
  let replayed = object_of(&server, calendar, kept);
  let hidden = write(&mut carol, calendar, "Held back").await;
  let withheld = object_of(&server, calendar, hidden);
  server.withhold_calendar_object(calendar, hidden);

  let carol_id = carol.client.user_id();
  alice
    .client
    .withdraw_calendar_share(calendar, carol_id)
    .await
    .unwrap();
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  let state = sharing(&alice.store, calendar);
  assert!(state.former_editors.is_empty(), "sealing again is done");
  let alice_id = alice.client.user_id();
  assert!(
    server
      .calendar_objects(calendar)
      .iter()
      .all(|object| object.writer_user_id == alice_id)
  );
  assert_eq!(title(&alice.store, calendar, kept), Some("From Carol".into()));

  server.plant_calendar_object(replayed);
  server.plant_calendar_object(withheld);
  share(&mut alice, calendar, &bob, CalendarShareLevel::Read).await;
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  alice.client.sync_calendars(true).await.unwrap();
  assert_eq!(title(&alice.store, calendar, kept), Some("From Carol".into()));
  for peer in [&alice, &bob] {
    assert_eq!(title(&peer.store, calendar, hidden), None, "{}", peer.name);
    assert_eq!(title(&peer.store, calendar, dropped), None, "{}", peer.name);
  }
  assert_eq!(
    title(&bob.store, calendar, kept),
    None,
    "Bob joined later and is shown only what still verifies"
  );
}

/// A series with one occurrence changed and one deleted, and an entry that ended before the window
/// this device keeps: all of it is sealed again for the first share, and again when the person who
/// changed the occurrences last can't edit any more.
#[tokio::test]
async fn series_and_old_entries_are_sealed_again() {
  let (server, mut alice, mut bob, mut carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  let series = entry_ref(calendar, CalendarEventId::random());
  alice
    .client
    .save_calendar_entry(&series, EditScope::Series, &standup("Standup"))
    .unwrap();
  change_occurrence(&mut alice, "2027-03-08", "Standup, by Alice");
  let mut old = draft("Long ago");
  old.maybe_timing = Some(DraftTiming::Timed {
    start: "2024-01-20T09:00".into(),
    end: "2024-01-20T10:00".into(),
    maybe_zone: Some("UTC".into()),
  });
  let ended = entry_ref(calendar, CalendarEventId::random());
  alice
    .client
    .save_calendar_entry(&ended, EditScope::Series, &old)
    .unwrap();
  alice.client.flush_calendar_outbox().await.unwrap();
  alice.client.sync_calendars(true).await.unwrap();

  share(&mut alice, calendar, &carol, CalendarShareLevel::Edit).await;
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert!(sharing(&alice.store, calendar).is_history_sealed);
  assert_eq!(server.calendar_objects(calendar).len(), 3);
  assert!(server.calendar_objects(calendar).iter().all(is_sealed));
  let mut expected = owned(&[
    ("2027-03-01", "Standup"),
    ("2027-03-08", "Standup, by Alice"),
    ("2027-03-15", "Standup"),
    ("2027-03-22", "Standup"),
    ("2027-03-29", "Standup"),
    ("2027-04-05", "Standup"),
  ]);
  assert_eq!(titles(&carol), expected);

  change_occurrence(&mut carol, "2027-03-15", "Standup, by Carol");
  let cut = occurrence_on(&carol, "2027-03-22").entry;
  carol
    .client
    .delete_calendar_entry(&cut, EditScope::ThisOccurrence)
    .unwrap();
  carol.client.flush_calendar_outbox().await.unwrap();
  alice.client.sync_calendars(true).await.unwrap();
  let carol_id = carol.client.user_id();
  alice
    .client
    .withdraw_calendar_share(calendar, carol_id)
    .await
    .unwrap();
  share(&mut alice, calendar, &bob, CalendarShareLevel::Read).await;
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert!(sharing(&alice.store, calendar).former_editors.is_empty());
  assert!(!stored(&alice.store, calendar).is_complete_copy);
  let alice_id = alice.client.user_id();
  assert!(
    server
      .calendar_objects(calendar)
      .iter()
      .all(|object| object.writer_user_id == alice_id)
  );
  expected[2].1 = "Standup, by Carol".into();
  expected.remove(3);
  assert_eq!(titles(&alice), expected);
  assert_eq!(titles(&bob), expected);
}

/// Losing only the right to edit works the same, and Carol goes on reading.
#[tokio::test]
async fn an_editor_made_a_reader_keeps_reading() {
  let (server, mut alice, mut bob, mut carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  share(&mut alice, calendar, &carol, CalendarShareLevel::Edit).await;
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  let event = write(&mut carol, calendar, "From Carol").await;
  share(&mut alice, calendar, &carol, CalendarShareLevel::Read).await;
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert_eq!(sharing(&carol.store, calendar).right, SharingRight::Read);
  assert!(sharing(&carol.store, calendar).former_editors.is_empty());
  let shown = details(&carol.store, calendar, event).unwrap();
  assert_eq!(shown.draft.title, "From Carol");
  assert!(!shown.can_edit);
  assert_eq!(
    object_of(&server, calendar, event).writer_user_id,
    alice.client.user_id()
  );
}

/// Entries from before the first share come back from the server under the old personal key: once
/// sealing again is done, the owner's devices refuse them.
#[tokio::test]
async fn an_entry_under_the_personal_key_is_refused_after_the_first_share() {
  let (server, mut alice, mut bob, mut carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  let event = write(&mut alice, calendar, "Dentist").await;
  let old = object_of(&server, calendar, event);
  assert!(epoch_of(&old).is_none());
  let hidden = write(&mut alice, calendar, "Held back").await;
  let withheld = object_of(&server, calendar, hidden);
  server.withhold_calendar_object(calendar, hidden);
  alice.client.sync_calendars(true).await.unwrap();
  share(&mut alice, calendar, &bob, CalendarShareLevel::Read).await;
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  save(&mut alice, calendar, event, "Dentist, moved").unwrap();
  alice.client.flush_calendar_outbox().await.unwrap();

  let (mut phone, phone_store) = linked(&mut alice).await;
  server.plant_calendar_object(old);
  server.plant_calendar_object(withheld);
  alice.client.sync_calendars(true).await.unwrap();
  assert_eq!(
    title(&alice.store, calendar, event),
    Some("Dentist, moved".into())
  );
  phone.sync_calendars(true).await.unwrap();
  assert_eq!(title(&phone_store, calendar, hidden), None);
}

/// Another device of Alice's holds an edit made offline while the calendar was shared: it goes up
/// sealed in the group, nothing is lost, and the device needs nothing but the group.
#[tokio::test]
async fn an_edit_queued_on_another_device_goes_up_in_the_group() {
  let (server, mut alice, mut bob, mut carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  let event = write(&mut alice, calendar, "Dentist").await;
  let (mut phone, phone_store) = linked(&mut alice).await;
  phone.sync_calendars(true).await.unwrap();
  assert_eq!(title(&phone_store, calendar, event), Some("Dentist".into()));
  phone
    .save_calendar_entry(
      &entry_ref(calendar, event),
      EditScope::Series,
      &draft("Dentist, from the phone"),
    )
    .unwrap();

  share(&mut alice, calendar, &bob, CalendarShareLevel::Read).await;
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  for _ in 0..3 {
    phone.full_sync().await.unwrap();
    phone.sync_calendars(true).await.unwrap();
    phone.flush_calendar_outbox().await.unwrap();
    phone.settle_calendar_shares().await.unwrap();
    finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  }
  assert!(phone.has_group(group_of(&alice.store, calendar)).unwrap());
  assert!(epoch_of(&object_of(&server, calendar, event)).is_some());
  assert_eq!(sharing(&phone_store, calendar).right, SharingRight::Owner);
  bob.client.sync_calendars(true).await.unwrap();
  assert_eq!(
    title(&bob.store, calendar, event),
    Some("Dentist, from the phone".into())
  );
}

/// A device linked later takes over: it reads the shared calendar and withdraws a share itself,
/// and a device that hasn't read the roster yet withdraws nobody's.
#[tokio::test]
async fn a_new_device_of_the_owner_takes_over() {
  let (_server, mut alice, mut bob, mut carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  let event = write(&mut alice, calendar, "Dentist").await;
  share(&mut alice, calendar, &bob, CalendarShareLevel::Read).await;
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  let group = group_of(&alice.store, calendar);
  let bob_id = bob.client.user_id();
  let (mut phone, phone_store) = linked(&mut alice).await;
  for _ in 0..3 {
    phone.sync_calendars(true).await.unwrap();
    phone.settle_calendar_shares().await.unwrap();
    finish(&mut [&mut alice, &mut bob, &mut carol]).await;
    phone.full_sync().await.unwrap();
  }
  phone.sync_calendars(true).await.unwrap();
  assert_eq!(title(&phone_store, calendar, event), Some("Dentist".into()));
  assert!(alice.client.group_users(group).unwrap().contains(&bob_id));

  let change = phone.withdraw_calendar_share(calendar, bob_id).await.unwrap();
  assert_eq!(change, ShareChange::Done);
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert!(!alice.client.group_users(group).unwrap().contains(&bob_id));
}

/// A server that names another group for a shared calendar, here one Carol owns, moves nobody.
#[tokio::test]
async fn another_group_named_by_the_server_is_ignored() {
  let (server, mut alice, mut bob, mut carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  let event = write(&mut alice, calendar, "Dentist").await;
  share(&mut alice, calendar, &bob, CalendarShareLevel::Edit).await;
  let hers = default_calendar(&mut carol).await;
  share(&mut carol, hers, &alice, CalendarShareLevel::Edit).await;
  share(&mut carol, hers, &bob, CalendarShareLevel::Edit).await;
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  let group = group_of(&alice.store, calendar);
  let other = group_of(&carol.store, hers);
  assert_ne!(group, other);

  server.relink_calendar_group(calendar, other);
  for peer in [&mut alice, &mut bob] {
    peer.client.sync_calendars(true).await.unwrap();
    assert_eq!(group_of(&peer.store, calendar), group, "{}", peer.name);
  }
  let after = write(&mut alice, calendar, "Lunch").await;
  bob.client.sync_calendars(true).await.unwrap();
  assert_eq!(title(&bob.store, calendar, event), Some("Dentist".into()));
  assert_eq!(title(&bob.store, calendar, after), Some("Lunch".into()));
}

/// Offline, a withdrawal waits and shows as waiting; nothing brings the person back meanwhile, and
/// it goes through with the network.
#[tokio::test]
async fn a_withdrawal_made_offline_goes_through_later() {
  let (server, mut alice, mut bob, mut carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  share(&mut alice, calendar, &bob, CalendarShareLevel::Edit).await;
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  let (alice_id, bob_id) = (alice.client.user_id(), bob.client.user_id());
  server.set_rest_failing(alice_id, true);
  let change = alice
    .client
    .withdraw_calendar_share(calendar, bob_id)
    .await
    .unwrap();
  assert_eq!(change, ShareChange::Pending);
  assert_eq!(alice.client.pending_withdrawals(calendar).unwrap(), vec![bob_id]);
  server.set_rest_failing(alice_id, false);
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert!(alice.client.pending_withdrawals(calendar).unwrap().is_empty());
  let group = group_of(&alice.store, calendar);
  assert!(!alice.client.group_users(group).unwrap().contains(&bob_id));
}

/// Bob gives a calendar shared with him up: gone from his devices, and out of its group.
#[tokio::test]
async fn a_recipient_gives_a_shared_calendar_up() {
  let (_server, mut alice, mut bob, mut carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  share(&mut alice, calendar, &bob, CalendarShareLevel::Edit).await;
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  let kept = write(&mut bob, calendar, "From Bob").await;
  let group = group_of(&alice.store, calendar);
  bob.client.leave_shared_calendar(calendar).await.unwrap();
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert!(maybe_stored(&bob.store, calendar).is_none());
  assert!(
    !alice
      .client
      .group_users(group)
      .unwrap()
      .contains(&bob.client.user_id())
  );
  let state = sharing(&alice.store, calendar);
  assert!(state.shares.is_empty() && state.former_editors.is_empty());
  assert_eq!(title(&alice.store, calendar, kept), Some("From Bob".into()));
}

/// Somebody the signed roster doesn't vouch for any more loses their access without the owner doing
/// anything, and doesn't get it back with their account.
#[tokio::test]
async fn a_leaver_loses_their_access_for_good() {
  let (_server, mut alice, mut bob, mut carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  share(&mut alice, calendar, &bob, CalendarShareLevel::Edit).await;
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  let group = group_of(&alice.store, calendar);
  let (alice_id, bob_id, carol_id) = (
    alice.client.user_id(),
    bob.client.user_id(),
    carol.client.user_id(),
  );
  alice
    .client
    .publish_roster(&[(alice_id, RosterRole::Owner), (carol_id, RosterRole::Admin)])
    .await
    .unwrap();
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert!(!alice.client.group_users(group).unwrap().contains(&bob_id));

  alice
    .client
    .publish_roster(&[
      (alice_id, RosterRole::Owner),
      (bob_id, RosterRole::Admin),
      (carol_id, RosterRole::Admin),
    ])
    .await
    .unwrap();
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert!(!alice.client.group_users(group).unwrap().contains(&bob_id));
  assert!(sharing(&alice.store, calendar).shares.is_empty());
}

/// Who the roster doesn't vouch for, a guest too, gets no share; neither does the owner themselves,
/// and only the owner shares.
#[tokio::test]
async fn only_the_owner_shares_and_only_with_members() {
  let (server, mut alice, mut bob, mut carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  let guest = Peer::enroll_as(server.add_guest("Dave"), "Dave").await;
  for user in [guest.client.user_id(), alice.client.user_id()] {
    assert!(
      alice
        .client
        .share_calendar(calendar, user, CalendarShareLevel::Read)
        .await
        .is_err()
    );
  }
  let unknown = CalendarShareLevel::Unknown("everything".into());
  let bob_id = bob.client.user_id();
  assert!(
    alice
      .client
      .share_calendar(calendar, bob_id, unknown)
      .await
      .is_err()
  );
  share(&mut alice, calendar, &bob, CalendarShareLevel::Edit).await;
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  let carol_id = carol.client.user_id();
  assert!(
    bob
      .client
      .share_calendar(calendar, carol_id, CalendarShareLevel::Read)
      .await
      .is_err()
  );
}

/// Shared or readable for calendar apps, not both, whichever comes first.
#[tokio::test]
async fn a_shared_calendar_stays_encrypted() {
  let (server, mut alice, mut bob, mut carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  share(&mut alice, calendar, &bob, CalendarShareLevel::Edit).await;
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert_eq!(
    alice
      .client
      .switch_calendar_protection(calendar, true, None)
      .await
      .unwrap(),
    ProtectionSwitchOutcome::Refused
  );
  write(&mut alice, calendar, "Dentist").await;
  assert!(server.calendar_objects(calendar).iter().all(is_sealed));

  let hers = default_calendar(&mut carol).await;
  carol
    .client
    .switch_calendar_protection(hers, true, None)
    .await
    .unwrap();
  let bob_id = bob.client.user_id();
  assert!(
    carol
      .client
      .share_calendar(hers, bob_id, CalendarShareLevel::Read)
      .await
      .is_err()
  );
}

/// What the share dialog shows, driven the way it drives the core: given, changed, taken away while
/// offline and later through, given up; and who shares it on the other side.
#[cfg(feature = "ui")]
#[tokio::test]
async fn the_screens_show_where_a_share_stands() {
  let (server, mut alice, mut bob, mut carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  let (alice_id, bob_id) = (alice.client.user_id(), bob.client.user_id());
  assert_eq!(view(&alice, calendar).maybe_sharing, None);
  let share = |level| CalendarCommand::ShareCalendar {
    calendar,
    user: bob_id,
    level,
  };
  command(&mut alice, share(CalendarShareLevel::Read)).await;
  assert_eq!(
    shown_people(&alice, calendar).0,
    vec![(bob_id, CalendarShareLevel::Read, SharedPersonState::Active)],
    "at once, before the calendar list is read again"
  );
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert_eq!(
    shown_people(&alice, calendar),
    (
      vec![(bob_id, CalendarShareLevel::Read, SharedPersonState::Active)],
      SharedEntries::All
    )
  );
  let shown = view(&bob, calendar);
  assert_eq!(shown.maybe_sharer(), Some(alice_id));
  assert_eq!((shown.can_manage, shown.can_write), (false, false));
  assert_eq!(shown.name, "Alice");

  command(&mut alice, share(CalendarShareLevel::Edit)).await;
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert!(view(&bob, calendar).can_write);

  server.set_rest_failing(alice_id, true);
  let withdraw = CalendarCommand::WithdrawShare {
    calendar,
    user: bob_id,
  };
  command(&mut alice, withdraw).await;
  assert_eq!(
    shown_people(&alice, calendar).0,
    vec![(bob_id, CalendarShareLevel::Edit, SharedPersonState::Withdrawing)]
  );
  server.set_rest_failing(alice_id, false);
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert_eq!(shown_people(&alice, calendar), (vec![], SharedEntries::All));

  command(&mut alice, share(CalendarShareLevel::Edit)).await;
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  command(&mut bob, CalendarCommand::LeaveCalendar { calendar }).await;
  assert!(maybe_stored(&bob.store, calendar).is_none());
}

/// Sharing with somebody who never signed in says so by name, and leaves the calendar as it was:
/// founding a group for nobody would keep it from calendar apps for good.
#[tokio::test]
async fn somebody_who_never_signed_in_is_refused_by_name() {
  let (server, mut alice, mut bob, mut carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  let dave = server.add_precreated_user("Dave").user_id();
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  let refused = alice
    .client
    .share_calendar(calendar, dave, CalendarShareLevel::Read)
    .await;
  assert!(matches!(refused, Err(CoreError::NotSetUp { user, .. }) if user == dave));
  assert!(!stored(&alice.store, calendar).is_shared_personal());
  assert_eq!(server.calendar(calendar).unwrap().maybe_conversation_id, None);
}

/// A changed occurrence left over from a deleted series can't be opened by a device that comes
/// later. It shows nowhere, so it doesn't keep the sharing from being finished.
#[tokio::test]
async fn a_leftover_of_a_deleted_series_doesnt_hold_the_sharing_up() {
  let (server, mut alice, mut bob, _carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  let event = write(&mut alice, calendar, "Dentist").await;
  let series = entry_ref(calendar, CalendarEventId::random());
  alice
    .client
    .save_calendar_entry(&series, EditScope::Series, &standup("Standup"))
    .unwrap();
  alice.client.flush_calendar_outbox().await.unwrap();
  alice.client.sync_calendars(true).await.unwrap();
  change_occurrence(&mut alice, "2027-03-08", "Standup, moved");
  alice.client.flush_calendar_outbox().await.unwrap();
  alice.client.sync_calendars(true).await.unwrap();
  let leftover = server
    .calendar_objects(calendar)
    .into_iter()
    .find(|object| object.maybe_occurrence.is_some())
    .unwrap();
  alice
    .client
    .delete_calendar_entry(&series, EditScope::Series)
    .unwrap();
  alice.client.flush_calendar_outbox().await.unwrap();
  server.plant_calendar_object(leftover);

  let (mut phone, phone_store) = linked(&mut alice).await;
  phone.sync_calendars(true).await.unwrap();
  let bob_id = bob.client.user_id();
  phone
    .share_calendar(calendar, bob_id, CalendarShareLevel::Read)
    .await
    .unwrap();
  for _ in 0..4 {
    phone.settle_calendar_shares().await.unwrap();
  }
  assert!(sharing(&phone_store, calendar).is_history_sealed);
  bob.client.full_sync().await.unwrap();
  bob.client.sync_calendars(true).await.unwrap();
  assert_eq!(title(&bob.store, calendar, event), Some("Dentist".into()));
}

/// While an entry can't be sealed for the others, the owner's screens say that it waits instead of
/// that it is being worked on, for as long as the server holds it up.
#[cfg(feature = "ui")]
#[tokio::test]
async fn an_entry_that_stays_unreadable_shows_as_waiting() {
  let (server, mut alice, mut bob, _carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  let event = write(&mut alice, calendar, "Dentist").await;
  let mut foreign = object_of(&server, calendar, event);
  foreign.event_id = CalendarEventId::random();
  foreign.writer_device_id = bob.client.device_id();
  server.plant_calendar_object(foreign);
  let clock = Arc::new(ManualClock::new(1_800_000_000_000));
  let (mut phone, phone_store) =
    common::link_device_with_store(&mut alice, common::settings(), Box::new(clock.clone())).await;
  phone.sync_account_data().await.unwrap();
  phone.sync_calendars(true).await.unwrap();
  let bob_id = bob.client.user_id();
  let change = phone
    .share_calendar(calendar, bob_id, CalendarShareLevel::Read)
    .await
    .unwrap();
  assert_eq!(change, ShareChange::Done);
  let entries = || match view_in(&phone_store, alice.client.user_id(), calendar).maybe_sharing {
    Some(CalendarSharingView::Mine { entries, .. }) => entries,
    other => panic!("not shared: {other:?}"),
  };
  assert_eq!(entries(), SharedEntries::Sealing);
  for _ in 0..3 {
    phone.settle_calendar_shares().await.unwrap();
    clock.advance(24 * 60 * 60 * 1000);
  }
  assert_eq!(entries(), SharedEntries::Waiting);
  // Everything else is there for Bob already.
  bob.client.full_sync().await.unwrap();
  bob.client.sync_calendars(true).await.unwrap();
  assert_eq!(title(&bob.store, calendar, event), Some("Dentist".into()));
}

/// Alice owns the workspace; Bob and Carol are on its signed roster.
pub(crate) async fn team() -> (FakeServer, Peer, Peer, Peer) {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let mut bob = Peer::enroll(&server, "Bob").await;
  let mut carol = Peer::enroll(&server, "Carol").await;
  server.set_admin(alice.client.user_id());
  alice
    .client
    .publish_roster(&[
      (alice.client.user_id(), RosterRole::Owner),
      (bob.client.user_id(), RosterRole::Admin),
      (carol.client.user_id(), RosterRole::Admin),
    ])
    .await
    .unwrap();
  alice
    .client
    .publish_policy(WorkspacePolicy::default())
    .await
    .unwrap();
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  (server, alice, bob, carol)
}

/// What the apps do in the background, until nothing is left of it.
pub(crate) async fn finish(peers: &mut [&mut Peer]) {
  for _ in 0..5 {
    for peer in peers.iter_mut() {
      peer.client.full_sync().await.unwrap();
    }
    settle(peers).await;
    for peer in peers.iter_mut() {
      peer.client.sync_calendars(true).await.unwrap();
      peer.client.settle_calendar_shares().await.unwrap();
    }
    settle(peers).await;
  }
}

pub(crate) async fn linked(owner: &mut Peer) -> (TestClient, Arc<MemoryStore>) {
  let (mut phone, store) = common::link_device_with_store(owner, common::settings(), common::clock()).await;
  phone.sync_account_data().await.unwrap();
  (phone, store)
}

pub(crate) async fn default_calendar(peer: &mut Peer) -> CalendarId {
  peer.client.sync_calendars(true).await.unwrap();
  peer.client.ensure_default_calendar().await.unwrap();
  calendar_store::calendars(&peer.store)
    .unwrap()
    .into_iter()
    .find(StoredCalendar::is_own_default)
    .unwrap()
    .server
    .id
}

#[cfg(feature = "ui")]
pub(crate) async fn command(peer: &mut Peer, command: CalendarCommand) {
  let ui = common::backend_of(peer);
  ui.calendar_command(command);
  common::run_commands(peer, &ui).await;
}

#[cfg(feature = "ui")]
pub(crate) fn view(peer: &Peer, calendar: CalendarId) -> CalendarView {
  view_in(&peer.store, peer.client.user_id(), calendar)
}

#[cfg(feature = "ui")]
fn view_in(store: &Arc<MemoryStore>, me: UserId, calendar: CalendarId) -> CalendarView {
  calendar_store::calendar_views(store, me)
    .unwrap()
    .into_iter()
    .find(|view| view.id == calendar)
    .unwrap()
}

#[cfg(feature = "ui")]
fn shown_people(
  peer: &Peer,
  calendar: CalendarId,
) -> (
  Vec<(UserId, CalendarShareLevel, SharedPersonState)>,
  SharedEntries,
) {
  match view(peer, calendar).maybe_sharing {
    Some(CalendarSharingView::Mine { people, entries, .. }) => (
      people
        .into_iter()
        .map(|person| (person.user_id, person.level, person.state))
        .collect(),
      entries,
    ),
    other => panic!("not the user's own shared calendar: {other:?}"),
  }
}

pub(crate) async fn share(owner: &mut Peer, calendar: CalendarId, with: &Peer, level: CalendarShareLevel) {
  let change = owner
    .client
    .share_calendar(calendar, with.client.user_id(), level)
    .await
    .unwrap();
  assert_eq!(change, ShareChange::Done);
}

pub(crate) async fn write(peer: &mut Peer, calendar: CalendarId, title: &str) -> CalendarEventId {
  let event = CalendarEventId::random();
  save(peer, calendar, event, title).unwrap();
  assert_eq!(peer.client.flush_calendar_outbox().await.unwrap(), 1);
  event
}

async fn delete(peer: &mut Peer, calendar: CalendarId, event: CalendarEventId) {
  peer
    .client
    .delete_calendar_entry(&entry_ref(calendar, event), EditScope::Series)
    .unwrap();
  assert_eq!(peer.client.flush_calendar_outbox().await.unwrap(), 1);
}

fn change_occurrence(peer: &mut Peer, day: &str, title: &str) {
  let occurrence = occurrence_on(peer, day).entry;
  let mut changed = calendar_store::entry_details(&peer.store, &occurrence)
    .unwrap()
    .unwrap()
    .draft;
  changed.title = title.into();
  peer
    .client
    .save_calendar_entry(&occurrence, EditScope::ThisOccurrence, &changed)
    .unwrap();
}

pub(crate) fn save(
  peer: &mut Peer,
  calendar: CalendarId,
  event: CalendarEventId,
  title: &str,
) -> Result<(), String> {
  peer
    .client
    .save_calendar_entry(&entry_ref(calendar, event), EditScope::Series, &draft(title))
    .map(drop)
    .map_err(|error| error.to_string())
}

/// What a client that skips its own check would hold.
fn claim_right(store: &Arc<MemoryStore>, calendar: CalendarId, right: SharingRight) {
  let mut tampered = stored(store, calendar);
  if let Some(state) = tampered
    .maybe_sharing
    .as_mut()
    .and_then(|sharing| sharing.maybe_state.as_mut())
  {
    state.right = right;
  }
  calendar_store::put_calendar(store, &tampered).unwrap();
}

pub(crate) fn stored(store: &Arc<MemoryStore>, calendar: CalendarId) -> StoredCalendar {
  maybe_stored(store, calendar).unwrap()
}

pub(crate) fn maybe_stored(store: &Arc<MemoryStore>, calendar: CalendarId) -> Option<StoredCalendar> {
  calendar_store::calendar(store, calendar).unwrap()
}

pub(crate) fn sharing(store: &Arc<MemoryStore>, calendar: CalendarId) -> SharingState {
  stored(store, calendar).sharing_state().unwrap().clone()
}

pub(crate) fn group_of(store: &Arc<MemoryStore>, calendar: CalendarId) -> ConversationId {
  stored(store, calendar).maybe_sharing.unwrap().group
}

fn details(
  store: &Arc<MemoryStore>,
  calendar: CalendarId,
  event: CalendarEventId,
) -> Option<EntryDetailsView> {
  calendar_store::entry_details(store, &entry_ref(calendar, event)).unwrap()
}

pub(crate) fn title(
  store: &Arc<MemoryStore>,
  calendar: CalendarId,
  event: CalendarEventId,
) -> Option<String> {
  details(store, calendar, event).map(|details| details.draft.title)
}

fn object_of(server: &FakeServer, calendar: CalendarId, event: CalendarEventId) -> CalendarObjectResponse {
  server
    .calendar_objects(calendar)
    .into_iter()
    .find(|object| object.event_id == event)
    .unwrap()
}

fn epoch_of(object: &CalendarObjectResponse) -> Option<u64> {
  match object.maybe_payload.as_ref()? {
    CalendarPayload::Sealed(sealed) => sealed.maybe_mls_epoch,
    _ => None,
  }
}

fn is_sealed(object: &CalendarObjectResponse) -> bool {
  epoch_of(object).is_some()
}

fn entry_ref(calendar: CalendarId, event: CalendarEventId) -> EntryRef {
  EntryRef {
    calendar_id: calendar,
    event_id: event,
    maybe_recurrence_key: None,
  }
}

fn draft(title: &str) -> EntryDraft {
  EntryDraft {
    kind: EntryKindView::Event,
    title: title.into(),
    maybe_location: None,
    maybe_description: None,
    maybe_color: None,
    maybe_timing: Some(DraftTiming::Timed {
      start: "2027-01-20T09:00".into(),
      end: "2027-01-20T10:00".into(),
      maybe_zone: Some("UTC".into()),
    }),
    maybe_due: None,
    priority: 0,
    is_done: false,
    assignees: Vec::new(),
    show_as: ShowAsView::Busy,
    reminders: Vec::new(),
    maybe_rule: None,
    maybe_meeting: None,
  }
}
