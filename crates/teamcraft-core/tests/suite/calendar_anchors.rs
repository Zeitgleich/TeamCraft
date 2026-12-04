//! A team calendar's signed anchor and a personal calendar's sealed name (e2ee.md §4.15).
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use teamcraft_client_api::backend::ChatBackend as _;
use teamcraft_client_api::calendar::view::{CalendarChanges, ColorChange};
use teamcraft_core::api::ServerApi as _;
use teamcraft_core::api::fake::FakeServer;
use teamcraft_core::store::MemoryStore;
use teamcraft_core::ui_backend::CoreChatBackend;
use teamcraft_core::workspace::RosterRole;
use teamcraft_proto::{CalendarDetails, Id as _, UpdateCalendarRequest};

use crate::common::{self, Peer, settle};

/// The server renames a team calendar on its own: members leave it out; the anchored rename of a
/// member is shown.
#[tokio::test]
async fn a_team_calendar_the_server_renamed_is_left_out_and_a_signed_rename_shown() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let mut bob = Peer::enroll(&server, "Bob").await;
  let (alice_id, bob_id) = (alice.client.user_id(), bob.client.user_id());
  alice
    .client
    .publish_roster(&[(alice_id, RosterRole::Owner), (bob_id, RosterRole::Admin)])
    .await
    .unwrap();
  server.set_admin(alice_id);
  settle(&mut [&mut alice, &mut bob]).await;
  let space = alice.space().await;
  let calendar = alice
    .client
    .create_team_calendar(space, "Team", None)
    .await
    .unwrap();
  bob.client.sync_calendars(true).await.unwrap();
  assert_eq!(names(&bob), vec!["Team".to_owned()]);

  // A signed rename by a member goes through.
  alice
    .client
    .change_calendar(
      calendar,
      &CalendarChanges {
        maybe_name: Some("Team A".into()),
        color: ColorChange::Keep,
        maybe_is_archived: None,
        maybe_edit_rule: None,
      },
    )
    .await
    .unwrap();
  bob.client.sync_calendars(true).await.unwrap();
  assert_eq!(names(&bob), vec!["Team A".to_owned()]);

  // The server's own rename, with no anchor for it.
  let listed = alice.api.list_calendars().await.unwrap().calendars;
  let current = listed.iter().find(|entry| entry.id == calendar).unwrap();
  alice
    .api
    .update_calendar(
      calendar,
      &UpdateCalendarRequest {
        expected_version: current.version,
        maybe_details: Some(CalendarDetails::Plain {
          name: "Payroll".into(),
          maybe_color: None,
        }),
        maybe_anchor: None,
        maybe_edit_rule: None,
        maybe_is_archived: None,
        maybe_dav_name: None,
      },
    )
    .await
    .unwrap();
  bob.client.sync_calendars(true).await.unwrap();
  assert!(names(&bob).is_empty(), "left out: its anchor names another name");
}

/// A personal calendar's name is sealed: the server holds no plaintext of it; the user's other
/// device reads it.
#[tokio::test]
async fn a_personal_calendars_name_is_sealed() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let calendar = alice
    .client
    .create_personal_calendar("Doctor", Some("#336699".into()))
    .await
    .unwrap();
  let listed = alice.api.list_calendars().await.unwrap().calendars;
  let on_server = listed.iter().find(|entry| entry.id == calendar).unwrap();
  assert!(matches!(on_server.details, CalendarDetails::Sealed(_)));
  assert_eq!(names(&alice), vec!["Doctor".to_owned()]);

  let (mut phone, store) =
    common::link_device_with_store(&mut alice, common::settings(), common::clock()).await;
  phone.sync_account_data().await.unwrap();
  phone.sync_calendars(true).await.unwrap();
  let phone_ui = CoreChatBackend::new(store, phone.user_id(), common::clock());
  let shown: Vec<_> = phone_ui
    .calendars()
    .into_iter()
    .filter(|view| view.id == calendar)
    .map(|view| (view.name, view.maybe_color))
    .collect();
  assert_eq!(shown, vec![("Doctor".to_owned(), Some("#336699".to_owned()))]);
}

/// The server serves a personal calendar's older sealed details again (a rolled-back rename):
/// the device keeps the newer name.
#[tokio::test]
async fn a_rolled_back_rename_of_a_personal_calendar_is_refused() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let calendar = alice
    .client
    .create_personal_calendar("Doctor", None)
    .await
    .unwrap();
  let details_of = |listed: Vec<teamcraft_proto::CalendarResponse>| {
    listed
      .into_iter()
      .find(|entry| entry.id == calendar)
      .unwrap()
      .details
  };
  let old_details = details_of(alice.api.list_calendars().await.unwrap().calendars);
  alice
    .client
    .change_calendar(
      calendar,
      &CalendarChanges {
        maybe_name: Some("Dentist".into()),
        color: ColorChange::Keep,
        maybe_is_archived: None,
        maybe_edit_rule: None,
      },
    )
    .await
    .unwrap();
  assert_eq!(names(&alice), vec!["Dentist".to_owned()]);

  let listed = alice.api.list_calendars().await.unwrap().calendars;
  let current = listed.iter().find(|entry| entry.id == calendar).unwrap();
  alice
    .api
    .update_calendar(
      calendar,
      &UpdateCalendarRequest {
        expected_version: current.version,
        maybe_details: Some(old_details),
        maybe_anchor: None,
        maybe_edit_rule: None,
        maybe_is_archived: None,
        maybe_dav_name: None,
      },
    )
    .await
    .unwrap();
  alice.client.sync_calendars(true).await.unwrap();
  assert_eq!(
    names(&alice),
    vec!["Dentist".to_owned()],
    "the older name is refused"
  );
}

/// Details sealed with the account's ring but signed by a device not on the owner's signed device
/// list (a removed device that kept the ring key): refused, the device keeps the name it had.
#[tokio::test]
async fn details_signed_by_an_unlisted_device_are_refused() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let calendar = alice
    .client
    .create_personal_calendar("Doctor", None)
    .await
    .unwrap();
  assert_eq!(names(&alice), vec!["Doctor".to_owned()]);
  let stranger = teamcraft_crypto::identity::DeviceKeyPair::generate(
    teamcraft_crypto::ids::UserId::new(u64::try_from(alice.client.user_id().snowflake().get()).unwrap()),
    teamcraft_crypto::ids::DeviceId::new(987_654),
    &mut rand_core::OsRng,
  );
  let forged = alice
    .client
    .seal_calendar_details_as(calendar, br#"{"name":"Payroll"}"#, 9, &stranger)
    .unwrap();
  let listed = alice.api.list_calendars().await.unwrap().calendars;
  let current = listed.iter().find(|entry| entry.id == calendar).unwrap();
  alice
    .api
    .update_calendar(
      calendar,
      &UpdateCalendarRequest {
        expected_version: current.version,
        maybe_details: Some(forged),
        maybe_anchor: None,
        maybe_edit_rule: None,
        maybe_is_archived: None,
        maybe_dav_name: None,
      },
    )
    .await
    .unwrap();
  alice.client.sync_calendars(true).await.unwrap();
  assert_eq!(
    names(&alice),
    vec!["Doctor".to_owned()],
    "an unlisted writer is refused"
  );
}

/// The calendars a peer's screens list, by name (the default calendar left out).
fn names(peer: &Peer) -> Vec<String> {
  let ui =
    CoreChatBackend::<Arc<MemoryStore>>::new(peer.store.clone(), peer.client.user_id(), common::clock());
  ui.calendars()
    .into_iter()
    .filter(|view| !view.is_default)
    .map(|view| view.name)
    .collect()
}
