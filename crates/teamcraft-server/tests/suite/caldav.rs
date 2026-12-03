//! CalDAV against a real server and Postgres (docs/calendar.md §7, issue #2554): discovery, what
//! is listed (never an encrypted calendar), writes with ETags and preconditions, sync tokens, range
//! queries over recurrences, app passwords for every shared calendar or chosen ones, revocation on
//! deactivation, on the switch back to encrypted and on losing a space, the instance policy,
//! subscribe links and hostile input.
#![cfg(feature = "integration")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use base64::Engine;
use common::*;
use reqwest::header::HeaderMap;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use teamcraft_proto::{CalendarCaldavPolicy, CalendarSubscribeLinkPolicy, WorkspacePolicy};
use teamcraft_server::testing::{TestApp, TestUser};

const EVENT_UID: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";

macro_rules! app {
  () => {
    match TestApp::start().await {
      Some(app) => app,
      None => return,
    }
  };
}

/// A DAV answer.
struct Dav {
  status: StatusCode,
  headers: HeaderMap,
  body: String,
}

/// A user's app password and the paths of their account.
struct Tool {
  username: String,
  password: String,
  home: String,
}

mod discovery {
  use super::*;

  #[tokio::test]
  async fn the_well_known_uri_leads_to_the_principal_and_its_calendars() {
    let app = app!();
    let alice = owner();
    let calendar = personal_calendar(&app, &alice, "server_readable", "Work").await;
    let tool = app_password(&app, &alice, &[&calendar], "read_write").await;

    let redirect = dav(&app, "GET", "/.well-known/caldav", None, &[], "").await;
    assert_eq!(redirect.status, StatusCode::MOVED_PERMANENTLY);
    assert_eq!(redirect.headers["location"], "/dav/");

    // No credentials: a challenge, not a counted failure.
    let challenge = propfind(&app, None, "/dav/", "0", CURRENT_PRINCIPAL).await;
    assert_eq!(challenge.status, StatusCode::UNAUTHORIZED);
    assert!(
      challenge.headers["www-authenticate"]
        .to_str()
        .unwrap()
        .starts_with("Basic")
    );
    let wrong = propfind(
      &app,
      Some((&tool.username, "tcd_wrong")),
      "/dav/",
      "0",
      CURRENT_PRINCIPAL,
    )
    .await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);

    let root = propfind(&app, Some(tool.auth()), "/dav/", "0", CURRENT_PRINCIPAL).await;
    assert_eq!(root.status, StatusCode::MULTI_STATUS, "{}", root.body);
    let principal = format!("/dav/principals/{}/", tool.username);
    assert!(root.body.contains(&principal), "{}", root.body);
    let home_set = propfind(&app, Some(tool.auth()), &principal, "0", HOME_SET).await;
    assert!(home_set.body.contains(&tool.home), "{}", home_set.body);

    let options = dav(&app, "OPTIONS", "/dav/", None, &[], "").await;
    assert!(
      options.headers["dav"]
        .to_str()
        .unwrap()
        .contains("calendar-access")
    );
    app.stop().await;
  }

  #[tokio::test]
  async fn the_home_lists_readable_calendars_only_and_encrypted_ones_don_t_exist() {
    let app = app!();
    let alice = owner();
    let readable = personal_calendar(&app, &alice, "server_readable", "Work").await;
    let encrypted = personal_calendar(&app, &alice, "encrypted", "Private").await;

    // An encrypted calendar can't be put into a token.
    let refused = app
      .post(
        &alice,
        "/me/calendar-access/app-passwords",
        json!({"name": "Laptop", "mode": "read", "reach": {"kind": "selected", "calendars": [encrypted]}}),
      )
      .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);

    let tool = app_password(&app, &alice, &[&readable], "read").await;
    let home = propfind(&app, Some(tool.auth()), &tool.home, "1", DISPLAY_NAME).await;
    assert_eq!(home.status, StatusCode::MULTI_STATUS);
    assert!(
      home.body.contains(&format!("{}{readable}/", tool.home)),
      "{}",
      home.body
    );
    assert!(home.body.contains("Work"));
    assert!(
      !home.body.contains(&encrypted) && !home.body.contains("Private"),
      "{}",
      home.body
    );
    let hidden = propfind(
      &app,
      Some(tool.auth()),
      &format!("{}{encrypted}/", tool.home),
      "0",
      DISPLAY_NAME,
    )
    .await;
    assert_eq!(hidden.status, StatusCode::NOT_FOUND);
    // Another account's home is not found either.
    let other = propfind(&app, Some(tool.auth()), "/dav/calendars/1/", "0", DISPLAY_NAME).await;
    assert_eq!(other.status, StatusCode::NOT_FOUND);
    app.stop().await;
  }
}

mod objects {
  use super::*;

  #[tokio::test]
  async fn puts_honour_etags_and_preconditions_and_apps_see_the_unsigned_revision() {
    let app = app!();
    let alice = owner();
    let calendar = personal_calendar(&app, &alice, "server_readable", "Work").await;
    let tool = app_password(&app, &alice, &[&calendar], "read_write").await;
    let path = format!("{}{calendar}/{EVENT_UID}.ics", tool.home);

    let created = put(
      &app,
      &tool,
      &path,
      &[("if-none-match", "*")],
      &single_event(EVENT_UID, "Lunch"),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let first_tag = created.headers["etag"].to_str().unwrap().to_owned();
    let again = put(
      &app,
      &tool,
      &path,
      &[("if-none-match", "*")],
      &single_event(EVENT_UID, "Lunch"),
    )
    .await;
    assert_eq!(again.status, StatusCode::PRECONDITION_FAILED);

    let read = dav(&app, "GET", &path, Some(tool.auth()), &[], "").await;
    assert_eq!(read.status, StatusCode::OK);
    assert_eq!(read.headers["etag"].to_str().unwrap(), first_tag);
    assert!(read.body.contains("SUMMARY:Lunch") && read.body.contains(&format!("UID:{EVENT_UID}")));

    let stale = put(
      &app,
      &tool,
      &path,
      &[("if-match", "\"999\"")],
      &single_event(EVENT_UID, "Dinner"),
    )
    .await;
    assert_eq!(stale.status, StatusCode::PRECONDITION_FAILED);
    let changed = put(
      &app,
      &tool,
      &path,
      &[("if-match", &first_tag)],
      &single_event(EVENT_UID, "Dinner"),
    )
    .await;
    assert_eq!(changed.status, StatusCode::NO_CONTENT, "{}", changed.body);
    let second_tag = changed.headers["etag"].to_str().unwrap().to_owned();
    assert_ne!(second_tag, first_tag);

    // The apps see a plain object written by no device (A3 marks it unsigned).
    let listed = app.get(&alice, &format!("/calendars/{calendar}/objects")).await;
    let objects = listed.body["objects"].as_array().unwrap();
    assert_eq!(objects.len(), 1);
    assert_eq!(objects[0]["event_id"], EVENT_UID);
    assert_eq!(objects[0]["writer_device_id"], "0");
    assert!(objects[0]["payload"]["ical"].as_str().unwrap().contains("Dinner"));

    let stale_delete = dav(
      &app,
      "DELETE",
      &path,
      Some(tool.auth()),
      &[("if-match", &first_tag)],
      "",
    )
    .await;
    assert_eq!(stale_delete.status, StatusCode::PRECONDITION_FAILED);
    let deleted = dav(
      &app,
      "DELETE",
      &path,
      Some(tool.auth()),
      &[("if-match", &second_tag)],
      "",
    )
    .await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT);
    assert_eq!(
      dav(&app, "GET", &path, Some(tool.auth()), &[], "").await.status,
      StatusCode::NOT_FOUND
    );
    app.stop().await;
  }

  #[tokio::test]
  async fn foreign_uids_get_an_event_id_and_keep_their_name() {
    let app = app!();
    let alice = owner();
    let calendar = personal_calendar(&app, &alice, "server_readable", "Work").await;
    let tool = app_password(&app, &alice, &[&calendar], "read_write").await;
    let path = format!("{}{calendar}/meeting%40example.com.ics", tool.home);
    let created = put(
      &app,
      &tool,
      &path,
      &[],
      &single_event("meeting@example.com", "Visit"),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let read = dav(&app, "GET", &path, Some(tool.auth()), &[], "").await;
    assert!(read.body.contains("UID:meeting@example.com"), "{}", read.body);

    // The same UID under another name is a conflict (RFC 4791 no-uid-conflict).
    let other = format!("{}{calendar}/copy.ics", tool.home);
    let conflict = put(
      &app,
      &tool,
      &other,
      &[],
      &single_event("meeting@example.com", "Copy"),
    )
    .await;
    assert_eq!(conflict.status, StatusCode::CONFLICT, "{}", conflict.body);
    assert!(conflict.body.contains("no-uid-conflict"));

    let multiget = report(
      &app,
      &tool,
      &format!("{}{calendar}/", tool.home),
      &format!(
        r#"<C:calendar-multiget xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav">
          <D:prop><D:getetag/><C:calendar-data/></D:prop><D:href>{path}</D:href><D:href>{other}</D:href>
        </C:calendar-multiget>"#
      ),
    )
    .await;
    assert_eq!(multiget.status, StatusCode::MULTI_STATUS, "{}", multiget.body);
    assert!(multiget.body.contains("Visit"));
    assert!(multiget.body.contains("404"), "{}", multiget.body);
    app.stop().await;
  }

  #[tokio::test]
  async fn hostile_or_malformed_input_is_refused() {
    let app = app!();
    let alice = owner();
    let calendar = personal_calendar(&app, &alice, "server_readable", "Work").await;
    let tool = app_password(&app, &alice, &[&calendar], "read_write").await;
    let collection = format!("{}{calendar}/", tool.home);
    let path = format!("{collection}{EVENT_UID}.ics");

    let entity = r#"<?xml version="1.0"?><!DOCTYPE d [<!ENTITY x "x">]><d:propfind xmlns:d="DAV:"><d:allprop/></d:propfind>"#;
    assert_eq!(
      propfind(&app, Some(tool.auth()), &collection, "0", entity)
        .await
        .status,
      StatusCode::BAD_REQUEST
    );
    assert_eq!(
      propfind(&app, Some(tool.auth()), &collection, "0", "<d:propfind")
        .await
        .status,
      StatusCode::BAD_REQUEST
    );
    let broken = put(&app, &tool, &path, &[], "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\n").await;
    assert_eq!(broken.status, StatusCode::FORBIDDEN);
    assert!(broken.body.contains("valid-calendar-data"), "{}", broken.body);
    let journal =
      "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VJOURNAL\r\nUID:j\r\nEND:VJOURNAL\r\nEND:VCALENDAR\r\n";
    let refused = put(&app, &tool, &path, &[], journal).await;
    assert!(
      refused.body.contains("supported-calendar-component"),
      "{}",
      refused.body
    );
    let scheduling = single_event(EVENT_UID, "x").replace("VERSION:2.0", "VERSION:2.0\r\nMETHOD:REQUEST");
    let refused = put(&app, &tool, &path, &[], &scheduling).await;
    assert!(
      refused.body.contains("valid-calendar-object-resource"),
      "{}",
      refused.body
    );
    let too_large = single_event(EVENT_UID, &"x".repeat(70 * 1024));
    let refused = put(&app, &tool, &path, &[], &too_large).await;
    assert!(refused.body.contains("max-resource-size"), "{}", refused.body);
    let unsupported = report(&app, &tool, &collection, r#"<D:expand-property xmlns:D="DAV:"/>"#).await;
    assert_eq!(unsupported.status, StatusCode::FORBIDDEN);

    // Apps' plain payloads go through the same checks.
    let device = register_device(&app, &alice).await;
    let app_put = app
      .put(
        &alice,
        &format!("/calendars/{calendar}/objects/{EVENT_UID}"),
        json!({"device_id": device, "entry_kind": "event", "base_revision": 0,
               "payload": {"form": "plain", "ical": "BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n"}}),
      )
      .await;
    assert_eq!(app_put.status, StatusCode::BAD_REQUEST, "{}", app_put.body);
    app.stop().await;
  }
}

mod sync_and_queries {
  use super::*;

  #[tokio::test]
  async fn sync_collection_reports_changes_and_deletions_since_a_token() {
    let app = app!();
    let alice = owner();
    let calendar = personal_calendar(&app, &alice, "server_readable", "Work").await;
    let tool = app_password(&app, &alice, &[&calendar], "read_write").await;
    let collection = format!("{}{calendar}/", tool.home);
    let first = format!("{collection}{EVENT_UID}.ics");
    put(&app, &tool, &first, &[], &single_event(EVENT_UID, "One")).await;

    let initial = sync(&app, &tool, &collection, "").await;
    assert_eq!(initial.status, StatusCode::MULTI_STATUS, "{}", initial.body);
    assert!(initial.body.contains(&format!("{EVENT_UID}.ics")));
    let token = sync_token_of(&initial.body);

    let second_uid = "7c9e6679-7425-40de-944b-e07fc1f90ae7";
    put(
      &app,
      &tool,
      &format!("{collection}{second_uid}.ics"),
      &[],
      &single_event(second_uid, "Two"),
    )
    .await;
    dav(&app, "DELETE", &first, Some(tool.auth()), &[], "").await;
    let later = sync(&app, &tool, &collection, &token).await;
    assert!(
      later.body.contains(&format!("{second_uid}.ics")),
      "{}",
      later.body
    );
    assert!(
      later.body.contains(&format!("{EVENT_UID}.ics")) && later.body.contains("404"),
      "{}",
      later.body
    );
    let next = sync_token_of(&later.body);
    assert_ne!(next, token);
    let quiet = sync(&app, &tool, &collection, &next).await;
    assert!(!quiet.body.contains(".ics"), "{}", quiet.body);

    // A token of another server, or one older than the kept deletions, starts over.
    let foreign = sync(&app, &tool, &collection, "http://example.com/sync/1").await;
    assert_eq!(foreign.status, StatusCode::FORBIDDEN);
    assert!(foreign.body.contains("valid-sync-token"));
    sqlx_exec(
      &app,
      &format!("UPDATE calendars SET pruned_seq = change_seq WHERE id = {calendar}"),
    )
    .await;
    let expired = sync(&app, &tool, &collection, &token).await;
    assert_eq!(expired.status, StatusCode::FORBIDDEN);
    app.stop().await;
  }

  #[tokio::test]
  async fn a_range_query_expands_recurrences() {
    let app = app!();
    let alice = owner();
    let calendar = personal_calendar(&app, &alice, "server_readable", "Work").await;
    let tool = app_password(&app, &alice, &[&calendar], "read_write").await;
    let collection = format!("{}{calendar}/", tool.home);
    let stored = put(&app, &tool, &format!("{collection}weekly.ics"), &[], WEEKLY).await;
    assert_eq!(stored.status, StatusCode::CREATED, "{}", stored.body);
    put(
      &app,
      &tool,
      &format!("{collection}{EVENT_UID}.ics"),
      &[],
      &single_event(EVENT_UID, "Once"),
    )
    .await;

    // Two objects (series and override) went into the store for the weekly one.
    let listed = app.get(&alice, &format!("/calendars/{calendar}/objects")).await;
    assert_eq!(listed.body["objects"].as_array().unwrap().len(), 3);

    let fourth_week = query(&app, &tool, &collection, "20261123T000000Z", "20261124T000000Z").await;
    assert!(
      fourth_week.contains("weekly.ics") && !fourth_week.contains(EVENT_UID),
      "{fourth_week}"
    );
    let after_the_end = query(&app, &tool, &collection, "20270201T000000Z", "20270202T000000Z").await;
    assert!(!after_the_end.contains("weekly.ics"), "{after_the_end}");
    let once = query(&app, &tool, &collection, "20261201T000000Z", "20261202T000000Z").await;
    assert!(once.contains(EVENT_UID) && !once.contains("weekly.ics"), "{once}");

    let free_busy = report(
      &app,
      &tool,
      &collection,
      r#"<C:free-busy-query xmlns:C="urn:ietf:params:xml:ns:caldav">
        <C:time-range start="20261102T000000Z" end="20261103T000000Z"/></C:free-busy-query>"#,
    )
    .await;
    assert_eq!(free_busy.status, StatusCode::OK);
    assert!(
      free_busy
        .body
        .contains("FREEBUSY;FBTYPE=BUSY:20261102T080000Z/20261102T090000Z"),
      "{}",
      free_busy.body
    );
    app.stop().await;
  }
}

mod tokens {
  use super::*;

  #[tokio::test]
  async fn a_token_reaches_its_calendars_only_and_read_only_ones_don_t_write() {
    let app = app!();
    let alice = owner();
    let work = personal_calendar(&app, &alice, "server_readable", "Work").await;
    let home = personal_calendar(&app, &alice, "server_readable", "Home").await;
    let reader = app_password(&app, &alice, &[&work], "read").await;
    let path = format!("{}{work}/{EVENT_UID}.ics", reader.home);
    let refused = put(&app, &reader, &path, &[], &single_event(EVENT_UID, "x")).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert!(refused.body.contains("need-privileges"));
    let other = propfind(
      &app,
      Some(reader.auth()),
      &format!("{}{home}/", reader.home),
      "0",
      DISPLAY_NAME,
    )
    .await;
    assert_eq!(other.status, StatusCode::NOT_FOUND);

    let listed = app.get(&alice, "/me/calendar-access").await;
    let tokens = listed.body["tokens"].as_array().unwrap();
    assert_eq!(tokens.len(), 1);
    assert_eq!(tokens[0]["mode"], "read");
    assert!(tokens[0].get("secret").is_none());
    let revoked = app
      .delete(
        &alice,
        &format!("/me/calendar-access/{}", tokens[0]["id"].as_str().unwrap()),
      )
      .await;
    assert_eq!(revoked.status, StatusCode::NO_CONTENT);
    let gone = propfind(&app, Some(reader.auth()), "/dav/", "0", CURRENT_PRINCIPAL).await;
    assert_eq!(gone.status, StatusCode::UNAUTHORIZED);
    app.stop().await;
  }

  #[tokio::test]
  async fn tokens_die_with_deactivation_the_switch_back_and_a_lost_space() {
    let app = app!();
    let (alice, carol) = (owner(), member("carol"));
    let space = create_space(&app, &alice, "Team", "invite_only").await;
    let carol_id = user_id(&app, &carol).await;
    add_space_member(&app, &alice, &space, &carol_id, "member").await;
    let team = team_calendar(&app, &alice, &space).await;
    let work = personal_calendar(&app, &carol, "server_readable", "Work").await;
    let tool = app_password(&app, &carol, &[&team, &work], "read").await;
    let principal = propfind(&app, Some(tool.auth()), "/dav/", "0", CURRENT_PRINCIPAL).await;
    assert_eq!(principal.status, StatusCode::MULTI_STATUS);

    // Leaving the space takes the team calendar out of the token; the personal one stays.
    sqlx_exec(
      &app,
      &format!("DELETE FROM space_members WHERE space_id = {space} AND user_id = {carol_id}"),
    )
    .await;
    let listed = app.get(&carol, "/me/calendar-access").await;
    let scopes = listed.body["tokens"][0]["reach"]["calendars"].as_array().unwrap();
    assert_eq!(scopes.len(), 1);
    assert_eq!(scopes[0], work.as_str());

    // Switching the last calendar back to encrypted ends the token.
    let switched = app
      .put(
        &carol,
        &format!("/calendars/{work}/protection"),
        json!({"protection": "encrypted", "counter": 5, "signed_record": "cmVjb3Jk"}),
      )
      .await;
    assert_eq!(switched.status, StatusCode::OK, "{}", switched.body);
    assert!(
      app.get(&carol, "/me/calendar-access").await.body["tokens"]
        .as_array()
        .unwrap()
        .is_empty()
    );
    assert_eq!(
      propfind(&app, Some(tool.auth()), "/dav/", "0", CURRENT_PRINCIPAL)
        .await
        .status,
      StatusCode::UNAUTHORIZED
    );

    // Deactivation ends every token at once.
    let personal = personal_calendar(&app, &carol, "server_readable", "Again").await;
    let again = app_password(&app, &carol, &[&personal], "read").await;
    sqlx_exec(
      &app,
      &format!("UPDATE users SET deactivated_at = now() WHERE id = {carol_id}"),
    )
    .await;
    assert_eq!(
      propfind(&app, Some(again.auth()), "/dav/", "0", CURRENT_PRINCIPAL)
        .await
        .status,
      StatusCode::UNAUTHORIZED
    );
    let left = count(
      &app,
      &format!("SELECT count(*) FROM calendar_access_tokens WHERE user_id = {carol_id}"),
    )
    .await;
    assert_eq!(left, 0);
    app.stop().await;
  }

  #[tokio::test]
  async fn the_instance_policy_decides_what_is_served() {
    let app = app!();
    let alice = owner();
    let work = personal_calendar(&app, &alice, "server_readable", "Work").await;
    let tool = app_password(&app, &alice, &[&work], "read").await;
    let collection = format!("{}{work}/", tool.home);

    set_policy(&app, |policy| {
      policy.calendar_caldav = CalendarCaldavPolicy::TeamCalendarsOnly
    });
    assert_eq!(
      propfind(&app, Some(tool.auth()), &collection, "0", DISPLAY_NAME)
        .await
        .status,
      StatusCode::NOT_FOUND
    );
    set_policy(&app, |policy| {
      policy.calendar_caldav = CalendarCaldavPolicy::Forbidden
    });
    assert_eq!(
      propfind(&app, Some(tool.auth()), "/dav/", "0", CURRENT_PRINCIPAL)
        .await
        .status,
      StatusCode::FORBIDDEN
    );
    let refused = app
      .post(
        &alice,
        "/me/calendar-access/app-passwords",
        json!({"name": "Laptop", "mode": "read", "reach": {"kind": "selected", "calendars": [work]}}),
      )
      .await;
    assert_eq!(refused.error_code(), "caldav_not_allowed");
    let other = personal_calendar_reply(&app, &alice, "encrypted", "Other").await;
    let switched = app
      .put(
        &alice,
        &format!("/calendars/{}/protection", other["id"].as_str().unwrap()),
        json!({"protection": "server_readable", "counter": 1, "signed_record": "cmVjb3Jk"}),
      )
      .await;
    assert_eq!(switched.error_code(), "caldav_not_allowed");
    app.stop().await;
  }

  #[tokio::test]
  async fn subscribe_links_are_off_until_allowed_and_read_one_calendar() {
    let app = app!();
    let alice = owner();
    let work = personal_calendar(&app, &alice, "server_readable", "Work").await;
    let request = json!({"name": "Phone", "calendar_id": work});
    let refused = app
      .post(&alice, "/me/calendar-access/subscribe-links", request.clone())
      .await;
    assert_eq!(refused.error_code(), "caldav_not_allowed");

    set_policy(&app, |policy| {
      policy.calendar_subscribe_links = CalendarSubscribeLinkPolicy::Allowed
    });
    let created = app
      .post(&alice, "/me/calendar-access/subscribe-links", request)
      .await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.body);
    let path = created.body["path"].as_str().unwrap().to_owned();
    assert!(path.starts_with("/dav/subscribe/tcs_"));
    let writer = app_password(&app, &alice, &[&work], "read_write").await;
    put(
      &app,
      &writer,
      &format!("{}{work}/{EVENT_UID}.ics", writer.home),
      &[],
      &single_event(EVENT_UID, "Shared"),
    )
    .await;

    let feed = dav(&app, "GET", &path, None, &[], "").await;
    assert_eq!(feed.status, StatusCode::OK);
    assert!(feed.body.contains("SUMMARY:Shared"));
    assert_eq!(
      dav(&app, "PUT", &path, None, &[], "x").await.status,
      StatusCode::METHOD_NOT_ALLOWED
    );
    assert_eq!(
      dav(&app, "GET", "/dav/subscribe/tcs_guess", None, &[], "")
        .await
        .status,
      StatusCode::NOT_FOUND
    );

    set_policy(&app, |policy| {
      policy.calendar_subscribe_links = CalendarSubscribeLinkPolicy::Forbidden
    });
    assert_eq!(
      dav(&app, "GET", &path, None, &[], "").await.status,
      StatusCode::NOT_FOUND
    );
    app.stop().await;
  }
}

mod all_shared {
  use super::*;

  /// docs/calendar.md §7.2: one app password shows every calendar the user shares with other apps,
  /// also those shared after it was made; one switched back, one of a space left or one the policy
  /// keeps out just isn't there, and the password lives on while nothing is shared.
  #[tokio::test]
  async fn one_password_follows_what_is_shared() {
    let app = app!();
    let (alice, carol) = (owner(), member("carol"));
    let space = create_space(&app, &alice, "Team", "invite_only").await;
    let carol_id = user_id(&app, &carol).await;
    add_space_member(&app, &alice, &space, &carol_id, "member").await;
    let tool = all_shared_password(&app, &carol, "read").await;
    let listed = app.get(&carol, "/me/calendar-access").await;
    assert_eq!(listed.body["tokens"][0]["reach"], json!({"kind": "all_shared"}));
    assert_eq!(home_listing(&app, &tool).await, Vec::<String>::new());

    // Sharing a sealed personal calendar: it appears under the name its device passed along.
    let holidays = sealed_calendar(&app, &carol).await;
    assert_eq!(home_listing(&app, &tool).await, Vec::<String>::new());
    let shared = app
      .put(
        &carol,
        &format!("/calendars/{holidays}/protection"),
        json!({"protection": "server_readable", "counter": 1, "signed_record": "cmVjb3Jk", "dav_name": "Holidays"}),
      )
      .await;
    assert_eq!(shared.status, StatusCode::OK, "{}", shared.body);
    assert_eq!(home_listing(&app, &tool).await, vec![holidays.clone()]);
    let home = propfind(&app, Some(tool.auth()), &tool.home, "1", DISPLAY_NAME).await;
    assert!(home.body.contains("Holidays"), "{}", home.body);

    // A team calendar shared later appears too; a password for chosen calendars doesn't see it.
    let chosen = app_password(&app, &carol, &[&holidays], "read").await;
    let team = team_calendar(&app, &alice, &space).await;
    let mut both = vec![holidays.clone(), team.clone()];
    both.sort();
    assert_eq!(home_listing(&app, &tool).await, both);
    assert_eq!(home_listing(&app, &chosen).await, vec![holidays.clone()]);

    // The policy keeps personal calendars out while it allows team calendars only.
    set_policy(&app, |policy| {
      policy.calendar_caldav = CalendarCaldavPolicy::TeamCalendarsOnly
    });
    assert_eq!(home_listing(&app, &tool).await, vec![team.clone()]);
    assert_eq!(
      propfind(
        &app,
        Some(tool.auth()),
        &format!("{}{holidays}/", tool.home),
        "0",
        DISPLAY_NAME
      )
      .await
      .status,
      StatusCode::NOT_FOUND
    );
    set_policy(&app, |policy| {
      policy.calendar_caldav = CalendarCaldavPolicy::Allowed
    });

    // Switched back to encrypted: gone, with its name; the chosen password dies with it.
    let encrypted = app
      .put(
        &carol,
        &format!("/calendars/{holidays}/protection"),
        json!({"protection": "encrypted", "counter": 2, "signed_record": "cmVjb3Jk"}),
      )
      .await;
    assert_eq!(encrypted.status, StatusCode::OK, "{}", encrypted.body);
    assert_eq!(home_listing(&app, &tool).await, vec![team.clone()]);
    assert_eq!(
      count(
        &app,
        &format!("SELECT count(*) FROM calendars WHERE id = {holidays} AND dav_name IS NOT NULL")
      )
      .await,
      0
    );
    let tokens = app.get(&carol, "/me/calendar-access").await;
    assert_eq!(tokens.body["tokens"].as_array().unwrap().len(), 1);

    // A guest of the space doesn't see its team calendars; a member again does; leaving ends it.
    let role = |role: &str| {
      format!("UPDATE space_members SET role = '{role}' WHERE space_id = {space} AND user_id = {carol_id}")
    };
    sqlx_exec(&app, &role("guest")).await;
    assert_eq!(home_listing(&app, &tool).await, Vec::<String>::new());
    sqlx_exec(&app, &role("member")).await;
    assert_eq!(home_listing(&app, &tool).await, vec![team.clone()]);
    sqlx_exec(
      &app,
      &format!("DELETE FROM space_members WHERE space_id = {space} AND user_id = {carol_id}"),
    )
    .await;
    assert_eq!(home_listing(&app, &tool).await, Vec::<String>::new());

    // Reaching nothing, the password stays.
    let principal = propfind(&app, Some(tool.auth()), "/dav/", "0", CURRENT_PRINCIPAL).await;
    assert_eq!(principal.status, StatusCode::MULTI_STATUS);
    let tokens = app.get(&carol, "/me/calendar-access").await;
    assert_eq!(tokens.body["tokens"].as_array().unwrap().len(), 1);

    // With calendar apps forbidden, none can be made.
    set_policy(&app, |policy| {
      policy.calendar_caldav = CalendarCaldavPolicy::Forbidden
    });
    let refused = app
      .post(
        &carol,
        "/me/calendar-access/app-passwords",
        json!({"name": "Phone", "mode": "read"}),
      )
      .await;
    assert_eq!(refused.error_code(), "caldav_not_allowed");
    app.stop().await;
  }

  /// A personal calendar renamed while shared shows the new name; sharing it again brings a name
  /// to one shared before it went along.
  #[tokio::test]
  async fn the_shared_name_follows_the_calendar() {
    let app = app!();
    let alice = owner();
    let tool = all_shared_password(&app, &alice, "read").await;
    let holidays = sealed_calendar(&app, &alice).await;
    let switch = json!({"protection": "server_readable", "counter": 1, "signed_record": "cmVjb3Jk"});
    let shared = app
      .put(
        &alice,
        &format!("/calendars/{holidays}/protection"),
        switch.clone(),
      )
      .await;
    assert_eq!(shared.status, StatusCode::OK, "{}", shared.body);
    let home = propfind(&app, Some(tool.auth()), &tool.home, "1", DISPLAY_NAME).await;
    assert!(home.body.contains("Calendar"), "{}", home.body);

    let mut again = switch;
    again["dav_name"] = json!("Holidays");
    let restated = app
      .put(&alice, &format!("/calendars/{holidays}/protection"), again)
      .await;
    assert_eq!(restated.status, StatusCode::OK, "{}", restated.body);
    let home = propfind(&app, Some(tool.auth()), &tool.home, "1", DISPLAY_NAME).await;
    assert!(home.body.contains("Holidays"), "{}", home.body);

    let renamed = app
      .patch(
        &alice,
        &format!("/calendars/{holidays}"),
        json!({"expected_version": restated.body["version"], "dav_name": "Trips"}),
      )
      .await;
    assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.body);
    let home = propfind(&app, Some(tool.auth()), &tool.home, "1", DISPLAY_NAME).await;
    assert!(home.body.contains("Trips"), "{}", home.body);
    app.stop().await;
  }
}

const CURRENT_PRINCIPAL: &str =
  r#"<d:propfind xmlns:d="DAV:"><d:prop><d:current-user-principal/></d:prop></d:propfind>"#;
const HOME_SET: &str = r#"<d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop>
  <c:calendar-home-set/></d:prop></d:propfind>"#;
const DISPLAY_NAME: &str = r#"<d:propfind xmlns:d="DAV:"><d:prop><d:displayname/><d:resourcetype/></d:prop>
  </d:propfind>"#;
const WEEKLY: &str = "BEGIN:VCALENDAR\r
VERSION:2.0\r
PRODID:-//Example//Client//EN\r
BEGIN:VEVENT\r
UID:weekly-1@example.com\r
DTSTAMP:20261101T000000Z\r
DTSTART:20261102T080000Z\r
DTEND:20261102T090000Z\r
RRULE:FREQ=WEEKLY;COUNT=10\r
SUMMARY:Standup\r
END:VEVENT\r
BEGIN:VEVENT\r
UID:weekly-1@example.com\r
DTSTAMP:20261101T000000Z\r
RECURRENCE-ID:20261109T080000Z\r
DTSTART:20261109T130000Z\r
DTEND:20261109T140000Z\r
SUMMARY:Standup (moved)\r
END:VEVENT\r
END:VCALENDAR\r
";

impl Tool {
  fn auth(&self) -> (&str, &str) {
    (&self.username, &self.password)
  }
}

fn single_event(uid: &str, title: &str) -> String {
  format!(
    "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Example//Client//EN\r\nBEGIN:VEVENT\r\nUID:{uid}\r\n\
     DTSTAMP:20261101T000000Z\r\nDTSTART:20261201T120000Z\r\nDTEND:20261201T130000Z\r\nSUMMARY:{title}\r\n\
     END:VEVENT\r\nEND:VCALENDAR\r\n"
  )
}

async fn personal_calendar(app: &TestApp, user: &TestUser, protection: &str, name: &str) -> String {
  personal_calendar_reply(app, user, protection, name).await["id"]
    .as_str()
    .unwrap()
    .to_owned()
}

async fn personal_calendar_reply(app: &TestApp, user: &TestUser, protection: &str, name: &str) -> Value {
  let reply = app
    .post(
      user,
      "/me/calendars",
      json!({"protection": protection, "details": {"form": "plain", "name": name}, "is_default": false}),
    )
    .await;
  assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
  reply.body
}

async fn team_calendar(app: &TestApp, admin: &TestUser, space: &str) -> String {
  let reply = app
    .post(
      admin,
      &format!("/spaces/{space}/calendars"),
      json!({"protection": "server_readable", "name": "Team", "anchor": "YW5jaG9y"}),
    )
    .await;
  assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
  reply.id()
}

/// An app password for the chosen calendars only.
async fn app_password(app: &TestApp, user: &TestUser, calendars: &[&str], mode: &str) -> Tool {
  let reach = json!({"kind": "selected", "calendars": calendars});
  app_password_reaching(app, user, reach, mode).await
}

/// An app password for every calendar the user shares with other apps (the default).
async fn all_shared_password(app: &TestApp, user: &TestUser, mode: &str) -> Tool {
  let reply = app
    .post(
      user,
      "/me/calendar-access/app-passwords",
      json!({"name": "Laptop", "mode": mode}),
    )
    .await;
  tool_of(app, user, reply).await
}

async fn app_password_reaching(app: &TestApp, user: &TestUser, reach: Value, mode: &str) -> Tool {
  let reply = app
    .post(
      user,
      "/me/calendar-access/app-passwords",
      json!({"name": "Laptop", "mode": mode, "reach": reach}),
    )
    .await;
  tool_of(app, user, reply).await
}

async fn tool_of(app: &TestApp, user: &TestUser, reply: teamcraft_server::testing::Reply) -> Tool {
  assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
  assert_eq!(reply.body["path"], "/dav/");
  let id = user_id(app, user).await;
  Tool {
    username: id.clone(),
    password: reply.body["secret"].as_str().unwrap().to_owned(),
    home: format!("/dav/calendars/{id}/"),
  }
}

/// A personal calendar with sealed details, encrypted: the server can't read its name.
async fn sealed_calendar(app: &TestApp, user: &TestUser) -> String {
  let reply = app
    .post(
      user,
      "/me/calendars",
      json!({"protection": "encrypted", "details": {"form": "sealed", "content_key_id": "AQID", "ciphertext": "BAUG"}}),
    )
    .await;
  assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
  reply.id()
}

/// The calendars an app password's home lists, by ID, sorted.
async fn home_listing(app: &TestApp, tool: &Tool) -> Vec<String> {
  let home = propfind(app, Some(tool.auth()), &tool.home, "1", DISPLAY_NAME).await;
  assert_eq!(home.status, StatusCode::MULTI_STATUS, "{}", home.body);
  let mut found: Vec<String> = home
    .body
    .split(&tool.home)
    .skip(1)
    .filter_map(|rest| rest.split('/').next())
    .filter(|segment| !segment.is_empty() && segment.chars().all(|c| c.is_ascii_digit()))
    .map(str::to_owned)
    .collect();
  found.sort();
  found.dedup();
  found
}

fn set_policy(app: &TestApp, edit: impl FnOnce(&mut WorkspacePolicy)) {
  let mut policy = (*app.state.policy.get()).clone();
  edit(&mut policy);
  app.state.policy.set(policy);
}

async fn dav(
  app: &TestApp,
  method: &str,
  path: &str,
  maybe_auth: Option<(&str, &str)>,
  headers: &[(&str, &str)],
  body: &str,
) -> Dav {
  let client = reqwest::Client::builder()
    .redirect(reqwest::redirect::Policy::none())
    .build()
    .unwrap();
  let mut request = client.request(
    Method::from_bytes(method.as_bytes()).unwrap(),
    format!("{}{path}", app.base_url),
  );
  if let Some((username, password)) = maybe_auth {
    let encoded = base64::engine::general_purpose::STANDARD.encode(format!("{username}:{password}"));
    request = request.header("authorization", format!("Basic {encoded}"));
  }
  for (name, value) in headers {
    request = request.header(*name, *value);
  }
  let response = request.body(body.to_owned()).send().await.unwrap();
  Dav {
    status: response.status(),
    headers: response.headers().clone(),
    body: response.text().await.unwrap(),
  }
}

async fn propfind(
  app: &TestApp,
  maybe_auth: Option<(&str, &str)>,
  path: &str,
  depth: &str,
  body: &str,
) -> Dav {
  dav(app, "PROPFIND", path, maybe_auth, &[("depth", depth)], body).await
}

async fn put(app: &TestApp, tool: &Tool, path: &str, headers: &[(&str, &str)], body: &str) -> Dav {
  dav(app, "PUT", path, Some(tool.auth()), headers, body).await
}

async fn report(app: &TestApp, tool: &Tool, path: &str, body: &str) -> Dav {
  dav(app, "REPORT", path, Some(tool.auth()), &[("depth", "1")], body).await
}

async fn sync(app: &TestApp, tool: &Tool, collection: &str, token: &str) -> Dav {
  report(
    app,
    tool,
    collection,
    &format!(
      r#"<d:sync-collection xmlns:d="DAV:"><d:sync-token>{token}</d:sync-token><d:sync-level>1</d:sync-level>
        <d:prop><d:getetag/></d:prop></d:sync-collection>"#
    ),
  )
  .await
}

async fn query(app: &TestApp, tool: &Tool, collection: &str, start: &str, end: &str) -> String {
  let answer = report(
    app,
    tool,
    collection,
    &format!(
      r#"<C:calendar-query xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav"><D:prop><D:getetag/></D:prop>
        <C:filter><C:comp-filter name="VCALENDAR"><C:comp-filter name="VEVENT">
        <C:time-range start="{start}" end="{end}"/></C:comp-filter></C:comp-filter></C:filter></C:calendar-query>"#
    ),
  )
  .await;
  assert_eq!(answer.status, StatusCode::MULTI_STATUS, "{}", answer.body);
  answer.body
}

fn sync_token_of(body: &str) -> String {
  let start = body.find("<d:sync-token>").unwrap() + "<d:sync-token>".len();
  let end = body[start..].find("</d:sync-token>").unwrap();
  body[start..start + end].to_owned()
}

async fn sqlx_exec(app: &TestApp, statement: &str) {
  teamcraft_db::testing::sqlx::query(teamcraft_db::testing::sqlx::AssertSqlSafe(statement.to_owned()))
    .execute(app.sql_pool())
    .await
    .unwrap();
}

async fn count(app: &TestApp, statement: &str) -> i64 {
  teamcraft_db::testing::sqlx::query_scalar(teamcraft_db::testing::sqlx::AssertSqlSafe(statement.to_owned()))
    .fetch_one(app.sql_pool())
    .await
    .unwrap()
}
