//! v1 acceptance, PLAN.md §9 and §12, issue #987: an external guest follows the link from the
//! invitation mail in a browser, waits in the lobby, the organizer's device lets the guest's own
//! device into the meeting chat's encryption, and the guest's browser and the organizer share the
//! meeting's call (e2ee.md §4.6, "Meeting guests"); and (#1231) a member, not the organizer, lets
//! the guest in; and (#1720) a co-host lets the guest in while the organizer is gone.
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chromiumoxide::cdp::browser_protocol::browser::{
  PermissionDescriptor, PermissionSetting, SetPermissionParams,
};
use chromiumoxide::page::Page;
use reqwest::StatusCode;
use serde_json::json;
use teamcraft_core::client::{HostsChange, admits_link_arrivals};
use teamcraft_core::workspace::RosterRole;
use teamcraft_e2e::browser::{BrowserSession, web_dir};
use teamcraft_e2e::call::{SfuIdentity, join_call};
use teamcraft_e2e::peer::settle;
use teamcraft_e2e::{Mailpit, Peer, Stack};
use teamcraft_media::call_engine::CallEngineEvent;
use teamcraft_media::call_native::NativeCall;
use teamcraft_proto::{ConversationId, MeetingId, UserId};

use crate::web::{TEST_CSP, body_text, click_text, type_until_kept, wait_for_element, wait_for_text};
use crate::web_calls::{MEDIA_ARGS, click_selector, console_log};

/// Ends a few minutes from now, so the call may start (a meeting that is over can't be joined).
const MEETING_LENGTH_MS: i64 = 60 * 60_000;
/// How long after the meeting's end the guest keeps access (the server's `guest_grace_secs`, as the
/// host's app passes it).
const GUEST_ACCESS_GRACE_MS: i64 = 2 * 60 * 60_000;
const SETUP_TIMEOUT: Duration = Duration::from_secs(60);
const CALL_DURATION: Duration = Duration::from_secs(8);
/// How long after the server's admission the host's app lets the guest's device in (#1990).
const HOST_ADD_DELAY: Duration = Duration::from_secs(3);
/// The guest page's refusal of a knock without a name (#1953).
const NAME_REQUIRED: &str = "Enter your name.";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_guest_joins_a_meeting_with_the_mailed_link_and_shares_its_call() {
  let Some(Env {
    stack,
    browser,
    certificate_hash,
  }) = Env::start().await
  else {
    return;
  };
  let mut alice = Peer::enroll(&stack, "alice").await;
  let address = format!("gus-{}@example.org", alice.client.device_id());
  let starts_at = now_ms() - 60_000;
  let ends_at = starts_at + MEETING_LENGTH_MS;
  let meeting = stack
    .post(
      &alice.tokens,
      "/meetings",
      json!({
        "title": "Customer call", "starts_at": starts_at, "ends_at": ends_at,
        "has_lobby": true,
        "invitees": [{"kind": "external", "email": address, "name": "Gus"}],
      }),
    )
    .await
    .expect(StatusCode::CREATED);
  let meeting_id: MeetingId = meeting.id().parse().unwrap();
  let chat: ConversationId = meeting.body["conversation_id"].as_str().unwrap().parse().unwrap();
  let mail = Mailpit::new()
    .wait_for_mail_to(&address, Duration::from_secs(20))
    .await;
  // The mail carries the meeting link: an unguessable token, the organizer's fingerprint, no
  // secret and no meeting ID; the same link "Copy link" gives.
  let link = mail
    .text
    .split_whitespace()
    .find(|word| word.contains("/meeting/"))
    .unwrap_or_else(|| panic!("no meeting link in the mail:\n{}", mail.text))
    .to_owned();
  assert!(link.contains("#v="), "{link}");
  assert!(!link.contains("#invite=") && !link.contains("k="), "{link}");
  assert!(!link.contains(&meeting_id.to_string()), "{link}");
  assert_eq!(meeting.body["join_url"], link.as_str());

  // The organizer's app sets up the meeting chat's encryption group.
  alice.client.set_up_meeting_chat(chat, &[]).await.unwrap();

  let origin = stack.base_url.clone();
  let tokens = alice.tokens.clone();
  let lobby_path = format!("/meetings/{meeting_id}/lobby");
  let stack_ref = &stack;
  let alice_ref = &mut alice;
  let page = browser.page.clone();
  let console = console_log(&page).await;
  grant_media(&page, &stack.base_url).await;
  browser
    .screenshot_on_failure("meeting-guest-mail-link", |page| async move {
      knock(&page, &origin, link, "Gus (customer)").await;
      // Nobody let the guest in yet: the normal case, said plainly.
      wait_for_text(&page, "Waiting for someone to let you in").await;
      wait_for_element(&page, ".guest-waiting-devices .prejoin-preview").await;
      expect_no_panic(&page).await;
      guest_shots(&page, "waiting").await;

      // The organizer's app sees the guest in the lobby once the guest's page set up its device.
      let deadline = Instant::now() + SETUP_TIMEOUT;
      let entry = loop {
        let lobby = stack_ref.get(&tokens, &lobby_path).await.expect(StatusCode::OK);
        let entry = lobby.body["entries"][0].clone();
        if entry["has_device"] == true && entry["knock_fingerprint"].is_string() {
          break entry;
        }
        assert!(
          Instant::now() < deadline,
          "the guest's device never got ready: {}",
          lobby.body
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
      };
      assert_eq!(entry["user"]["display_name"], "Gus (customer)");
      assert_eq!(entry["is_by_link"], true);
      let guest: UserId = entry["user"]["id"].as_str().unwrap().parse().unwrap();
      let fingerprint = entry["knock_fingerprint"].as_str().unwrap().to_owned();
      // The host's lobby entry shows the same key code as the guest's page.
      alice_ref.client.prepare_guest_key_code(guest).await.unwrap();
      let code = teamcraft_core::client::guest_key_code(alice_ref.store.as_ref(), guest).unwrap();
      // The codes are behind "Verify the connection" (#1927), for whoever wants to compare.
      click_selector(&page, ".lobby-verify summary").await;
      wait_for_text(&page, &code).await;

      // Admitting makes the guest a member; the organizer's device adds the guest's own device to
      // the chat's group (a new epoch, the welcome sealed to the guest's key package), and the
      // guest's page, having checked the admitting device against `v`, opens the meeting.
      stack_ref
        .post(&tokens, &format!("{lobby_path}/{guest}/admit"), json!({}))
        .await
        .expect(StatusCode::NO_CONTENT);
      // The host's app adds the guest's device seconds after the server's admission (#1990): the
      // guest's page goes into the call and gets it ready meanwhile, without an error.
      wait_for_text(&page, "Getting the call ready").await;
      tokio::time::sleep(HOST_ADD_DELAY).await;
      expect_no_error_toast(&page).await;
      alice_ref
        .client
        .let_guest_into_meeting_chat(chat, guest, &fingerprint, ends_at + GUEST_ACCESS_GRACE_MS)
        .await
        .unwrap();
      join_call_in_browser(&page).await;
      // The welcome came: the guest is in the call without a click, and was never told otherwise.
      wait_until(
        &page,
        "!document.querySelector('.call-screen')?.textContent.includes('Getting the call ready')",
      )
      .await;
      expect_no_error_toast(&page).await;
    })
    .await;

  // The organizer joins natively: both verify each other's DAVE keys, media flows both ways.
  let call = join_call(&mut alice, chat, certificate_hash, 550.0).await;
  expect_secured_call(call, &console, "the organizer").await;

  // The guest hangs up: their part is over, said warmly, with a way back in (#1933).
  browser
    .screenshot_on_failure("meeting-guest-end", |page| async move {
      click_selector(&page, ".call-screen .leave-btn").await;
      wait_for_text(&page, "Thanks for joining.").await;
      wait_for_text(&page, "Rejoin").await;
      expect_no_panic(&page).await;
      guest_shots(&page, "end").await;
    })
    .await;

  browser.close().await;
  stack.stop().await;
}

/// #1231: the organizer scheduled without a lobby and left; a member stays and his app, as the
/// organizer's signed admitters allow, lets the browser guest in, who then shares the call with
/// him, DAVE-secured. (As in the app, the lobby is read and answered by the member's own device;
/// "while in the meeting's call" is the app's gate, the server and core accept the member any time.)
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_member_admits_a_browser_guest_when_the_organizer_has_left_and_they_share_the_call() {
  let Some(Env {
    stack,
    browser,
    certificate_hash,
  }) = Env::start().await
  else {
    return;
  };
  let mut alice = Peer::enroll(&stack, "alice").await;
  let mut bob = Peer::enroll(&stack, "bob").await;
  let bob_id = bob.user_id();
  let starts_at = now_ms() - 60_000;
  let ends_at = starts_at + MEETING_LENGTH_MS;
  let meeting = stack
    .post(
      &alice.tokens,
      "/meetings",
      json!({
        "title": "Open call", "starts_at": starts_at, "ends_at": ends_at,
        "has_lobby": false,
        "invitees": [{"kind": "user", "user_id": bob_id.to_string()}],
      }),
    )
    .await
    .expect(StatusCode::CREATED);
  let meeting_id: MeetingId = meeting.id().parse().unwrap();
  let chat: ConversationId = meeting.body["conversation_id"].as_str().unwrap().parse().unwrap();
  let link = meeting.body["join_url"].as_str().unwrap().to_owned();

  // The signed roster vouches for Bob (e2ee.md §4.6): the organizer's device names as admitters
  // only the members it can vouch for.
  alice
    .client
    .publish_roster(&[(alice.user_id(), RosterRole::Owner), (bob_id, RosterRole::Admin)])
    .await
    .unwrap();
  // The organizer's app sets the chat's group up with Bob in it, chooses "no lobby", signs Bob
  // as an admitter, and is gone from here on.
  alice.client.set_up_meeting_chat(chat, &[bob_id]).await.unwrap();
  alice.client.note_meeting_lobby(meeting_id, false).unwrap();
  let access_ends_at = ends_at + GUEST_ACCESS_GRACE_MS;
  assert!(
    alice
      .client
      .sync_meeting_admitters(meeting_id, chat, access_ends_at)
      .await
      .unwrap()
  );
  settle(&mut [&mut alice, &mut bob], Duration::from_secs(1)).await;
  bob.client.full_sync().await.unwrap();
  assert!(bob.client.has_group(chat).unwrap());
  bob.client.check_meeting_admission(chat).await.unwrap();
  assert!(admits_link_arrivals(bob.store.as_ref(), chat, now_ms()));
  drop(alice);

  let origin = stack.base_url.clone();
  let lobby_path = format!("/meetings/{meeting_id}/lobby");
  let page = browser.page.clone();
  let console = console_log(&page).await;
  grant_media(&page, &origin).await;
  let (stack_ref, bob_ref) = (&stack, &mut bob);
  browser
    .screenshot_on_failure("meeting-member-admits-guest", |page| async move {
      knock(&page, &origin, link, "Gus (customer)").await;
      wait_for_text(&page, "Waiting for someone to let you in").await;

      // Bob's app sees the guest, who came with the link, once the guest's device is ready.
      let deadline = Instant::now() + SETUP_TIMEOUT;
      let entry = loop {
        let lobby = stack_ref
          .get(&bob_ref.tokens, &lobby_path)
          .await
          .expect(StatusCode::OK);
        assert_eq!(lobby.body["is_host"], false);
        let entry = lobby.body["entries"][0].clone();
        if entry["has_device"] == true && entry["knock_fingerprint"].is_string() {
          break entry;
        }
        assert!(
          Instant::now() < deadline,
          "the guest's device never got ready: {}",
          lobby.body
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
      };
      assert_eq!(entry["is_by_link"], true);
      let guest: UserId = entry["user"]["id"].as_str().unwrap().parse().unwrap();
      let fingerprint = entry["knock_fingerprint"].as_str().unwrap().to_owned();

      // Bob's app admits on the server and adds the guest's device to the chat's group.
      stack_ref
        .post(&bob_ref.tokens, &format!("{lobby_path}/{guest}/admit"), json!({}))
        .await
        .expect(StatusCode::NO_CONTENT);
      bob_ref
        .client
        .let_guest_into_meeting_chat(chat, guest, &fingerprint, access_ends_at)
        .await
        .unwrap();
      join_call_in_browser(&page).await;
    })
    .await;

  // Bob joins natively: he and the guest verify each other's DAVE keys, media flows to him.
  let call = join_call(&mut bob, chat, certificate_hash, 550.0).await;
  expect_secured_call(call, &console, "the admitting member").await;

  browser.close().await;
  stack.stop().await;
}

/// #1720: the organizer named a co-host and left the meeting; a guest knocks in the lobby, the
/// co-host's device lets the guest in, and the guest's browser accepts it by the host list the
/// organizer signed (checked from the organizer's key in the link, `v`), not by the server's word.
/// Then the guest shares the call with the co-host, DAVE-secured.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_co_host_admits_a_browser_guest_when_the_organizer_has_left() {
  let Some(Env {
    stack,
    browser,
    certificate_hash,
  }) = Env::start().await
  else {
    return;
  };
  let mut alice = Peer::enroll(&stack, "alice").await;
  let mut bob = Peer::enroll(&stack, "bob").await;
  let bob_id = bob.user_id();
  let starts_at = now_ms() - 60_000;
  let ends_at = starts_at + MEETING_LENGTH_MS;
  let meeting = stack
    .post(
      &alice.tokens,
      "/meetings",
      json!({
        "title": "Hosted call", "starts_at": starts_at, "ends_at": ends_at,
        "has_lobby": true,
        "invitees": [{"kind": "user", "user_id": bob_id.to_string()}],
      }),
    )
    .await
    .expect(StatusCode::CREATED);
  let meeting_id: MeetingId = meeting.id().parse().unwrap();
  let chat: ConversationId = meeting.body["conversation_id"].as_str().unwrap().parse().unwrap();
  let link = meeting.body["join_url"].as_str().unwrap().to_owned();

  // The organizer's app sets the chat's group up with Bob in it, names Bob co-host (a host list
  // signed with Alice's identity key) and is gone from here on. No admitters are signed: only the
  // host list makes Bob's device one the guest accepts.
  alice.client.set_up_meeting_chat(chat, &[bob_id]).await.unwrap();
  alice
    .client
    .change_meeting_hosts(&HostsChange {
      meeting: meeting_id,
      conversation: chat,
      co_hosts: vec![bob_id],
      maybe_new_organizer: None,
    })
    .await
    .unwrap();
  settle(&mut [&mut alice, &mut bob], Duration::from_secs(1)).await;
  bob.client.full_sync().await.unwrap();
  assert!(bob.client.has_group(chat).unwrap());
  drop(alice);

  let origin = stack.base_url.clone();
  let lobby_path = format!("/meetings/{meeting_id}/lobby");
  let page = browser.page.clone();
  let console = console_log(&page).await;
  grant_media(&page, &origin).await;
  let access_ends_at = ends_at + GUEST_ACCESS_GRACE_MS;
  let (stack_ref, bob_ref) = (&stack, &mut bob);
  browser
    .screenshot_on_failure("meeting-co-host-admits-guest", |page| async move {
      knock(&page, &origin, link, "Gus (customer)").await;
      wait_for_text(&page, "Waiting for someone to let you in").await;

      // The co-host hosts the lobby: the server lists the guest to Bob as to a host.
      let deadline = Instant::now() + SETUP_TIMEOUT;
      let entry = loop {
        let lobby = stack_ref
          .get(&bob_ref.tokens, &lobby_path)
          .await
          .expect(StatusCode::OK);
        assert_eq!(lobby.body["is_host"], true, "{}", lobby.body);
        let entry = lobby.body["entries"][0].clone();
        if entry["has_device"] == true && entry["knock_fingerprint"].is_string() {
          break entry;
        }
        assert!(
          Instant::now() < deadline,
          "the guest's device never got ready: {}",
          lobby.body
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
      };
      let guest: UserId = entry["user"]["id"].as_str().unwrap().parse().unwrap();
      let fingerprint = entry["knock_fingerprint"].as_str().unwrap().to_owned();

      // Bob admits on the server and adds the guest's device to the chat's group; the guest's
      // page checks Bob's device against the organizer's signed host list and opens the meeting.
      stack_ref
        .post(&bob_ref.tokens, &format!("{lobby_path}/{guest}/admit"), json!({}))
        .await
        .expect(StatusCode::NO_CONTENT);
      bob_ref
        .client
        .let_guest_into_meeting_chat(chat, guest, &fingerprint, access_ends_at)
        .await
        .unwrap();
      join_call_in_browser(&page).await;
    })
    .await;

  let call = join_call(&mut bob, chat, certificate_hash, 550.0).await;
  expect_secured_call(call, &console, "the co-host").await;

  browser.close().await;
  stack.stop().await;
}

/// The stack with its SFU and web build, and a Chromium for the guest.
struct Env {
  stack: Stack,
  browser: BrowserSession,
  certificate_hash: [u8; 32],
}

impl Env {
  async fn start() -> Option<Self> {
    let Some(web_dir) = web_dir() else {
      let is_required = std::env::var("E2E_REQUIRED").is_ok_and(|value| value == "1");
      assert!(!is_required, "no web build: run tests/e2e/web/build.sh");
      eprintln!("skipping: no web build (tests/e2e/web/build.sh)");
      return None;
    };
    let SfuIdentity {
      certificate_pem: certificate,
      key_pem: key,
      sha256_hex: sha256,
    } = SfuIdentity::generate();
    let stack = Stack::builder()
      .with_meetings()
      .with_calls()
      .with_sfu_identity(certificate, key, sha256)
      .with_web_dir(web_dir)
      // The SFU listens on a random port of its own: the test policy lets the page reach it.
      .with_env("TEAMCRAFT_WEB__CONTENT_SECURITY_POLICY", TEST_CSP)
      .start()
      .await?;
    let browser = BrowserSession::launch_with_pointer(&guest_browser_args()).await?;
    let certificate_hash = stack.maybe_sfu.as_ref().unwrap().certificate_hash;
    Some(Self {
      stack,
      browser,
      certificate_hash,
    })
  }
}

/// The call's fake devices, and a mouse: headless Chromium reports no hovering pointer, so
/// `(hover: hover) and (pointer: fine)` styles (a button's hover) would never apply, and CDP's
/// media emulation doesn't cover these two features.
fn guest_browser_args() -> Vec<&'static str> {
  let mut args = MEDIA_ARGS.to_vec();
  args.push(
    "--blink-settings=primaryHoverType=2,availableHoverTypes=2,primaryPointerType=4,availablePointerTypes=4",
  );
  args
}

/// Headless Chromium denies the microphone and camera unless the origin has them.
async fn grant_media(page: &Page, origin: &str) {
  for name in ["microphone", "camera"] {
    page
      .execute(
        SetPermissionParams::builder()
          .permission(PermissionDescriptor::new(name))
          .setting(PermissionSetting::Granted)
          .origin(origin)
          .build()
          .unwrap(),
      )
      .await
      .unwrap();
  }
}

/// The guest opens the meeting link and asks to join under `name`.
async fn knock(page: &Page, origin: &str, link: String, name: &str) {
  // The UI follows the browser language; pin English (same origin, before the app loads).
  page.goto(format!("{origin}/healthz")).await.unwrap();
  page
    .evaluate("localStorage.setItem('teamcraft.locale', 'en')")
    .await
    .unwrap();
  page.goto(link).await.unwrap();
  // One screen (#1928): the name under the preview, the devices turned on, "Join now" knocks.
  wait_for_text(page, "Join the meeting").await;
  wait_for_element(page, "#guest-name").await;
  click_selector(page, ".prejoin-access-actions .btn-primary").await;
  wait_for_element(page, ".prejoin .meter").await;
  // The camera's picture is there too: the preview is live, not only the placeholder.
  wait_for_element(page, ".prejoin-preview .live-video").await;
  expect_join_readable_on_hover(page).await;
  expect_nameless_knock_refused(page).await;
  type_until_kept(page, "#guest-name", name).await;
  // The error follows the input: gone once there is a name.
  wait_until(page, "!document.querySelector('#guest-name[aria-invalid]')").await;
  expect_no_panic(page).await;
  guest_shots(page, "setup").await;
  click_text(page, "Join now").await;
}

/// "Join now" without a name, or with blanks only, stays on the page: the error is at the name
/// field, which is marked invalid and has the focus (#1953, forms.md).
async fn expect_nameless_knock_refused(page: &Page) {
  for blanks in ["", "   "] {
    let field = wait_for_element(page, "#guest-name").await;
    field.click().await.unwrap();
    if !blanks.is_empty() {
      field.type_str(blanks).await.unwrap();
    }
    click_text(page, "Join now").await;
    wait_for_text(page, NAME_REQUIRED).await;
    wait_until(
      page,
      "(() => { const field = document.querySelector('#guest-name'); \
       return field.getAttribute('aria-invalid') === 'true' \
         && field.getAttribute('aria-describedby') === 'guest-name-error' \
         && document.getElementById('guest-name-error').innerText.length > 0 \
         && document.activeElement === field; })()",
    )
    .await;
    assert!(
      !body_text(page)
        .await
        .contains("Waiting for someone to let you in"),
      "a guest without a name ({blanks:?}) knocked"
    );
  }
  // Clears the blanks the loop typed, as the guest would.
  page
    .evaluate(
      "(() => { const field = document.querySelector('#guest-name'); field.value = ''; \
       field.dispatchEvent(new Event('input', { bubbles: true })); })()",
    )
    .await
    .unwrap();
}

/// The pointer on "Join now" keeps its label readable (#1953: the call surface's hover turned it
/// dark on dark): the fill changes, and label and fill stay at least 4.5:1 apart, in light and
/// dark. With `E2E_GUEST_SHOTS`, a picture of each.
async fn expect_join_readable_on_hover(page: &Page) {
  use chromiumoxide::cdp::browser_protocol::emulation::{
    ClearDeviceMetricsOverrideParams, MediaFeature, SetDeviceMetricsOverrideParams, SetEmulatedMediaParams,
  };
  use chromiumoxide::page::ScreenshotParams;
  const COLORS: &str = "(() => { const button = document.querySelector('.prejoin-actions .btn-primary'); \
    const style = getComputedStyle(button); \
    return [matchMedia('(hover: hover) and (pointer: fine)').matches, button.matches(':hover'), \
      style.color, style.backgroundColor]; })()";
  page
    .execute(SetDeviceMetricsOverrideParams::new(1440, 900, 1.0, false))
    .await
    .unwrap();
  let button = wait_for_element(page, ".prejoin-actions .btn-primary").await;
  for scheme in ["light", "dark"] {
    page
      .execute(
        SetEmulatedMediaParams::builder()
          .feature(MediaFeature::new("prefers-color-scheme", scheme))
          .build(),
      )
      .await
      .unwrap();
    // Away from the button first, for its fill at rest.
    wait_for_element(page, "#prejoin-title")
      .await
      .hover()
      .await
      .unwrap();
    // The theme's colours settle (no transition is longer than this).
    tokio::time::sleep(Duration::from_millis(600)).await;
    let (is_desktop, _, _, rest_fill) = button_colors(page, COLORS).await;
    assert!(
      is_desktop,
      "the page doesn't see a mouse that hovers (guest_browser_args)"
    );
    button.scroll_into_view().await.unwrap();
    button.hover().await.unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
    let (_, is_hovered, label, fill) = button_colors(page, COLORS).await;
    assert!(is_hovered, "the pointer is not on \"Join now\"");
    assert_ne!(fill, rest_fill, "\"Join now\" shows no hover in {scheme}");
    let ratio = contrast(&label, &fill);
    assert!(
      ratio >= 4.5,
      "\"Join now\" on hover in {scheme}: {label} on {fill} is {ratio:.2}:1"
    );
    if std::env::var_os("E2E_GUEST_SHOTS").is_some() {
      let dir = teamcraft_e2e::browser::artifact_dir();
      let _ = std::fs::create_dir_all(&dir);
      let _ = page
        .save_screenshot(
          ScreenshotParams::builder().build(),
          dir.join(format!("guest-join-hover-{scheme}.png")),
        )
        .await;
    }
  }
  page
    .execute(ClearDeviceMetricsOverrideParams::default())
    .await
    .unwrap();
}

/// Whether the page sees a hovering mouse, whether "Join now" is hovered, its label and its fill.
async fn button_colors(page: &Page, script: &str) -> (bool, bool, String, String) {
  page
    .evaluate(script)
    .await
    .unwrap()
    .into_value::<(bool, bool, String, String)>()
    .unwrap()
}

/// The WCAG contrast ratio of two opaque `rgb(r, g, b)` colours as `getComputedStyle` gives them.
fn contrast(first: &str, second: &str) -> f64 {
  let luminance = |color: &str| {
    let channels: Vec<f64> = color
      .trim_start_matches("rgba(")
      .trim_start_matches("rgb(")
      .trim_end_matches(')')
      .split(',')
      .take(3)
      .map(|channel| channel.trim().parse::<f64>().unwrap() / 255.0)
      .map(|c| {
        if c <= 0.039_28 {
          c / 12.92
        } else {
          ((c + 0.055) / 1.055).powf(2.4)
        }
      })
      .collect();
    0.2126 * channels[0] + 0.7152 * channels[1] + 0.0722 * channels[2]
  };
  let (a, b) = (luminance(first), luminance(second));
  (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Waits until the page's `expression` is true.
async fn wait_until(page: &Page, expression: &str) {
  let deadline = Instant::now() + SETUP_TIMEOUT;
  loop {
    let is_true = page
      .evaluate(expression)
      .await
      .ok()
      .and_then(|value| value.into_value::<bool>().ok())
      .unwrap_or(false);
    if is_true {
      return;
    }
    assert!(Instant::now() < deadline, "never true: {expression}");
    tokio::time::sleep(Duration::from_millis(200)).await;
  }
}

/// The guest, let in, is in the meeting's call: admission joins it at once with the devices the
/// guest set up before knocking (#1929, #1928), without a second pre-join screen.
async fn join_call_in_browser(page: &Page) {
  wait_for_element(page, ".call-screen").await;
  expect_no_panic(page).await;
  // The chat behind the call offers a guest no second way to start a call.
  let call_starts = page
    .evaluate(r#"document.querySelectorAll('.channel-header [aria-label="Start audio call"]').length"#)
    .await
    .unwrap()
    .into_value::<u64>()
    .unwrap();
  assert_eq!(call_starts, 0, "the guest's chat header offers to start a call");
}

/// The page shows no error toast (a join that failed, #1990).
async fn expect_no_error_toast(page: &Page) {
  let errors = page
    .evaluate(
      "Array.from(document.querySelectorAll('.toast-error')).map(toast => toast.textContent).join(' | ')",
    )
    .await
    .unwrap()
    .into_value::<String>()
    .unwrap();
  assert!(errors.is_empty(), "the guest's page shows an error: {errors}");
}

/// The page never showed the reload overlay of a panic (`panic_overlay.rs`).
async fn expect_no_panic(page: &Page) {
  let overlays = page
    .evaluate("document.querySelectorAll('.panic-overlay').length")
    .await
    .unwrap()
    .into_value::<u64>()
    .unwrap();
  assert_eq!(overlays, 0, "the guest's page panicked");
}

/// With `E2E_GUEST_SHOTS` set, pictures of the guest's screen for a pull request: desktop and
/// the narrowest phone, light and dark, in `target/e2e-artifacts/guest-<name>-<width>-<scheme>.png`.
async fn guest_shots(page: &Page, name: &str) {
  use chromiumoxide::cdp::browser_protocol::emulation::{
    ClearDeviceMetricsOverrideParams, MediaFeature, SetDeviceMetricsOverrideParams, SetEmulatedMediaParams,
  };
  use chromiumoxide::page::ScreenshotParams;
  if std::env::var_os("E2E_GUEST_SHOTS").is_none() {
    return;
  }
  let dir = teamcraft_e2e::browser::artifact_dir();
  let _ = std::fs::create_dir_all(&dir);
  for (width, height, is_phone) in [(1440, 900, false), (320, 640, true)] {
    page
      .execute(SetDeviceMetricsOverrideParams::new(width, height, 2.0, is_phone))
      .await
      .unwrap();
    for scheme in ["light", "dark"] {
      page
        .execute(
          SetEmulatedMediaParams::builder()
            .feature(MediaFeature::new("prefers-color-scheme", scheme))
            .build(),
        )
        .await
        .unwrap();
      // Let the layout and the theme's colors settle (no transition is longer than this).
      tokio::time::sleep(Duration::from_millis(600)).await;
      let _ = page
        .save_screenshot(
          ScreenshotParams::builder().build(),
          dir.join(format!("guest-{name}-{width}-{scheme}.png")),
        )
        .await;
    }
  }
  page
    .execute(ClearDeviceMetricsOverrideParams::default())
    .await
    .unwrap();
}

/// The native peer listens for [`CALL_DURATION`], then leaves: the DAVE group with the guest was
/// established and the guest's fake microphone (a beep) reached it and decoded.
async fn expect_secured_call(mut call: NativeCall, console: &Arc<Mutex<Vec<String>>>, who: &str) {
  let mut is_secured = false;
  let deadline = tokio::time::Instant::now() + CALL_DURATION;
  while let Ok(Some(event)) = tokio::time::timeout_at(deadline, call.next_event()).await {
    assert!(
      !matches!(
        event,
        CallEngineEvent::UntrustedRoster | CallEngineEvent::UnauthenticatedKeys | CallEngineEvent::Error(_)
      ),
      "{event:?}"
    );
    is_secured |= matches!(event, CallEngineEvent::Secured { .. });
  }
  let stats = call.leave().await.expect("leaving the call");
  if !is_secured || stats.frames_received <= 50 {
    for line in console.lock().unwrap().iter() {
      eprintln!("console: {line}");
    }
  }
  assert!(
    is_secured,
    "the DAVE group with the guest was never established ({who})"
  );
  assert!(stats.frames_received > 50, "{who}: {stats:?}");
}

fn now_ms() -> i64 {
  let now = std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)
    .unwrap_or_default();
  i64::try_from(now.as_millis()).unwrap_or(i64::MAX)
}
