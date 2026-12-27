//! Offering a personal calendar to everyone in the team (docs/calendar.md §5.4): who gets in through
//! the offer, what ends with it, and what a hostile server or a device that was away can't do.
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;

#[cfg(feature = "ui")]
use teamcraft_client_api::calendar::view::{
  CalendarCommand, CalendarSharingView, SharedPersonState, TeamShareView,
};
use teamcraft_core::client::ShareChange;
use teamcraft_core::workspace::RosterRole;
use teamcraft_proto::{CalendarId, CalendarShareLevel, CalendarTeamShare, UserId};

#[cfg(feature = "ui")]
use crate::calendar_shares::{command, view};
use crate::calendar_shares::{
  default_calendar, finish, group_of, linked, maybe_stored, save, share, sharing, stored, team, title, write,
};
use crate::common::Peer;

/// The offer alone lets nobody in; who adds the calendar gets it from the owner's device, also
/// somebody who joins the team later.
#[tokio::test]
async fn who_adds_an_offered_calendar_gets_it() {
  let (server, mut alice, mut bob, mut carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  let event = write(&mut alice, calendar, "Dentist").await;
  offer(&mut alice, calendar, CalendarShareLevel::Read).await;
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert!(people(&alice, calendar).is_empty());
  assert!(maybe_stored(&bob.store, calendar).is_none());

  let bob_id = bob.client.user_id();
  server.request_calendar_share(calendar, bob_id);
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert_eq!(people(&alice, calendar), BTreeSet::from([bob_id]));
  assert_eq!(title(&bob.store, calendar, event), Some("Dentist".into()));
  assert!(save(&mut bob, calendar, event, "Mine").is_err());
  assert!(maybe_stored(&carol.store, calendar).is_none());

  let mut dora = Peer::enroll(&server, "Dora").await;
  let dora_id = dora.client.user_id();
  roster(&mut alice, &[bob_id, carol.client.user_id(), dora_id]).await;
  finish(&mut [&mut alice, &mut bob, &mut carol, &mut dora]).await;
  server.request_calendar_share(calendar, dora_id);
  finish(&mut [&mut alice, &mut bob, &mut carol, &mut dora]).await;
  assert_eq!(title(&dora.store, calendar, event), Some("Dentist".into()));
}

/// The level of the offer is the level of everybody who came through it, not of who was named.
#[tokio::test]
async fn a_new_level_counts_for_everybody_who_added_the_calendar() {
  let (server, mut alice, mut bob, mut carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  share(&mut alice, calendar, &carol, CalendarShareLevel::Read).await;
  offer(&mut alice, calendar, CalendarShareLevel::Edit).await;
  server.request_calendar_share(calendar, bob.client.user_id());
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  let event = write(&mut bob, calendar, "From Bob").await;
  assert_eq!(level_of(&alice, calendar, &carol), Some(CalendarShareLevel::Read));

  offer(&mut alice, calendar, CalendarShareLevel::Read).await;
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert_eq!(level_of(&alice, calendar, &bob), Some(CalendarShareLevel::Read));
  assert!(save(&mut bob, calendar, event, "Changed").is_err());
  assert_eq!(title(&alice.store, calendar, event), Some("From Bob".into()));
  assert_eq!(title(&carol.store, calendar, event), Some("From Bob".into()));
}

/// With the offer goes who came through it. Who the owner named stays, also when they had added the
/// calendar before.
#[tokio::test]
async fn ending_the_offer_leaves_who_was_named() {
  let (server, mut alice, mut bob, mut carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  let (bob_id, carol_id) = (bob.client.user_id(), carol.client.user_id());
  offer(&mut alice, calendar, CalendarShareLevel::Read).await;
  server.request_calendar_share(calendar, bob_id);
  server.request_calendar_share(calendar, carol_id);
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert_eq!(people(&alice, calendar), BTreeSet::from([bob_id, carol_id]));

  share(&mut alice, calendar, &carol, CalendarShareLevel::Read).await;
  let change = alice.client.end_calendar_team_offer(calendar).await.unwrap();
  assert_eq!(change, ShareChange::Done);
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert_eq!(people(&alice, calendar), BTreeSet::from([carol_id]));
  let users = alice
    .client
    .group_users(group_of(&alice.store, calendar))
    .unwrap();
  assert!(!users.contains(&bob_id) && users.contains(&carol_id));
  assert!(maybe_stored(&bob.store, calendar).is_none());
}

/// Offering needs the server; ending works offline and goes through later.
#[tokio::test]
async fn offline_an_offer_fails_and_its_end_waits() {
  let (server, mut alice, mut bob, mut carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  let alice_id = alice.client.user_id();
  server.set_rest_failing(alice_id, true);
  let refused = alice
    .client
    .offer_calendar_to_team(calendar, CalendarShareLevel::Read)
    .await;
  assert!(refused.is_err());
  assert_eq!(alice.client.account_data().calendar_team_offer(calendar), None);
  server.set_rest_failing(alice_id, false);

  offer(&mut alice, calendar, CalendarShareLevel::Read).await;
  server.request_calendar_share(calendar, bob.client.user_id());
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  server.set_rest_failing(alice_id, true);
  let change = alice.client.end_calendar_team_offer(calendar).await.unwrap();
  assert_eq!(change, ShareChange::Pending);
  server.set_rest_failing(alice_id, false);
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert!(people(&alice, calendar).is_empty());
  assert!(stored(&alice.store, calendar).server.maybe_team_share.is_none());
}

/// Without the owner's own record a server's offer is nothing, and it lets in nobody the signed
/// roster doesn't vouch for.
#[tokio::test]
async fn what_the_server_invents_lets_nobody_in() {
  let (server, mut alice, mut bob, mut carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  let guest = Peer::enroll_as(server.add_guest("Dave"), "Dave").await;
  share(&mut alice, calendar, &carol, CalendarShareLevel::Read).await;
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  let named = BTreeSet::from([carol.client.user_id()]);
  let invented = CalendarTeamShare {
    level: CalendarShareLevel::Edit,
    requests: vec![bob.client.user_id()],
  };
  server.force_calendar_team_share(calendar, Some(invented.clone()));
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert_eq!(people(&alice, calendar), named);

  // Really offered for reading: the server neither raises the level nor adds a guest.
  offer(&mut alice, calendar, CalendarShareLevel::Read).await;
  server.force_calendar_team_share(
    calendar,
    Some(CalendarTeamShare {
      requests: vec![guest.client.user_id(), bob.client.user_id()],
      ..invented
    }),
  );
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert_eq!(
    people(&alice, calendar),
    BTreeSet::from([bob.client.user_id(), carol.client.user_id()])
  );
  assert_eq!(level_of(&alice, calendar, &bob), Some(CalendarShareLevel::Read));
}

/// Another device of the owner lets people in, and one that still holds an ended offer doesn't bring
/// it back.
#[tokio::test]
async fn the_owners_devices_agree_on_the_offer() {
  let (server, mut alice, mut bob, mut carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  offer(&mut alice, calendar, CalendarShareLevel::Read).await;
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  let (mut phone, phone_store) = linked(&mut alice).await;
  for _ in 0..3 {
    phone.sync_calendars(true).await.unwrap();
    phone.settle_calendar_shares().await.unwrap();
    finish(&mut [&mut alice, &mut bob, &mut carol]).await;
    phone.full_sync().await.unwrap();
  }
  let bob_id = bob.client.user_id();
  server.request_calendar_share(calendar, bob_id);
  phone.sync_calendars(true).await.unwrap();
  phone.settle_calendar_shares().await.unwrap();
  assert!(
    phone
      .account_data()
      .calendar_team_joiners(calendar)
      .contains(&bob_id)
  );

  // The first device ends it, for who came in through the other one, too.
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  alice.client.end_calendar_team_offer(calendar).await.unwrap();
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert!(people(&alice, calendar).is_empty());
  assert!(phone.account_data().calendar_team_offer(calendar).is_some());
  phone.sync_calendars(true).await.unwrap();
  phone.settle_calendar_shares().await.unwrap();
  assert_eq!(phone.account_data().calendar_team_offer(calendar), None);
  phone.sync_calendars(true).await.unwrap();
  assert!(stored(&phone_store, calendar).server.maybe_team_share.is_none());
}

/// Who leaves the team loses a calendar they added like any other.
#[tokio::test]
async fn a_leaver_loses_an_added_calendar() {
  let (server, mut alice, mut bob, mut carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  offer(&mut alice, calendar, CalendarShareLevel::Read).await;
  server.request_calendar_share(calendar, bob.client.user_id());
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  roster(&mut alice, &[carol.client.user_id()]).await;
  // The server goes on asking in their name.
  server.request_calendar_share(calendar, bob.client.user_id());
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert!(people(&alice, calendar).is_empty());
  let group = group_of(&alice.store, calendar);
  assert!(
    !alice
      .client
      .group_users(group)
      .unwrap()
      .contains(&bob.client.user_id())
  );
}

/// A calendar other apps read isn't offered, and nobody offers somebody else's.
#[tokio::test]
async fn only_an_own_encrypted_calendar_is_offered() {
  let (_server, mut alice, mut bob, mut carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  share(&mut alice, calendar, &bob, CalendarShareLevel::Edit).await;
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  for level in [
    CalendarShareLevel::Read,
    CalendarShareLevel::Unknown("everything".into()),
  ] {
    let refused = bob.client.offer_calendar_to_team(calendar, level).await;
    assert!(refused.is_err());
  }
  let unknown = CalendarShareLevel::Unknown("everything".into());
  assert!(
    alice
      .client
      .offer_calendar_to_team(calendar, unknown)
      .await
      .is_err()
  );
  assert!(bob.client.end_calendar_team_offer(calendar).await.is_err());
}

/// What the share dialog shows of the offer and who came through it.
#[cfg(feature = "ui")]
#[tokio::test]
async fn the_dialog_shows_the_offer_and_who_added_the_calendar() {
  let (server, mut alice, mut bob, mut carol) = team().await;
  let calendar = default_calendar(&mut alice).await;
  let level = CalendarShareLevel::Read;
  command(
    &mut alice,
    CalendarCommand::OfferToTeam {
      calendar,
      level: level.clone(),
    },
  )
  .await;
  share(&mut alice, calendar, &carol, CalendarShareLevel::Edit).await;
  server.request_calendar_share(calendar, bob.client.user_id());
  finish(&mut [&mut alice, &mut bob, &mut carol]).await;
  let Some(CalendarSharingView::Mine {
    people, maybe_team, ..
  }) = view(&alice, calendar).maybe_sharing
  else {
    panic!("not shared");
  };
  let offered = TeamShareView {
    level,
    is_pending: false,
  };
  assert_eq!(maybe_team, Some(offered));
  for person in people {
    assert_eq!(person.state, SharedPersonState::Active);
    assert_eq!(person.is_through_team, person.user_id == bob.client.user_id());
  }

  let alice_id = alice.client.user_id();
  server.set_rest_failing(alice_id, true);
  command(&mut alice, CalendarCommand::EndTeamOffer { calendar }).await;
  let Some(CalendarSharingView::Mine {
    people, maybe_team, ..
  }) = view(&alice, calendar).maybe_sharing
  else {
    panic!("not shared");
  };
  assert_eq!(maybe_team, None);
  let state = people
    .iter()
    .find(|person| person.user_id == bob.client.user_id())
    .map(|person| person.state);
  assert_eq!(state, Some(SharedPersonState::Withdrawing));
}

async fn offer(owner: &mut Peer, calendar: CalendarId, level: CalendarShareLevel) {
  let change = owner
    .client
    .offer_calendar_to_team(calendar, level)
    .await
    .unwrap();
  assert_eq!(change, ShareChange::Done);
}

/// Alice signs who is in the team besides her.
async fn roster(alice: &mut Peer, members: &[UserId]) {
  let owner = (alice.client.user_id(), RosterRole::Owner);
  let entries: Vec<_> = [owner]
    .into_iter()
    .chain(members.iter().map(|user| (*user, RosterRole::Admin)))
    .collect();
  alice.client.publish_roster(&entries).await.unwrap();
}

/// Who the owner signed access for.
fn people(owner: &Peer, calendar: CalendarId) -> BTreeSet<UserId> {
  sharing(&owner.store, calendar)
    .shares
    .iter()
    .map(|share| share.user_id)
    .collect()
}

fn level_of(owner: &Peer, calendar: CalendarId, person: &Peer) -> Option<CalendarShareLevel> {
  sharing(&owner.store, calendar)
    .shares
    .into_iter()
    .find(|share| share.user_id == person.client.user_id())
    .map(|share| share.level)
}
