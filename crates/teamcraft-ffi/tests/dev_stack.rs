//! A mobile client (through the FFI) and a core client talk through the real server (feature
//! `integration`). Needs the dev stack and `TEAMCRAFT_TEST_SERVER_URL` (see teamcraft-core's
//! README); skips itself without the variable.
#![cfg(feature = "integration")]
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use teamcraft_core::api::{HttpServerApi, StaticToken};
use teamcraft_core::clock::{Clock, SystemClock};
use teamcraft_core::store::MemoryStore;
use teamcraft_core::{ClientSettings, EnrollmentOptions, EnrollmentSecret, PendingEnrollment};
use teamcraft_crypto::backup::Argon2Settings;
use teamcraft_crypto::secret::SecretBytes;
use teamcraft_ffi::{
  AccessToken, AccountState, AppConfig, ConnectionState, EventListener, PushService, TeamCraft, TokenProvider,
};
use teamcraft_proto::{CreateSpaceRequest, JoinPolicy, SpaceResponse};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

/// Same as teamcraft-core's dev-stack tests, so both recover the same identities.
const PASSPHRASE: &str = "dev-stack integration passphrase";

#[tokio::test]
async fn mobile_client_receives_and_answers_a_message() {
  let Some(server_url) = std::env::var("TEAMCRAFT_TEST_SERVER_URL").ok() else {
    skip_or_fail();
    return;
  };
  let (alice_token, bob_token) = (dev_token("alice"), dev_token("bob"));

  // Bob is the phone.
  let directory = tempfile::Builder::new()
    .prefix("teamcraft-ffi-it-")
    .tempdir()
    .unwrap()
    .keep();
  let changes = Arc::new(Changes(AtomicU32::new(0)));
  let phone = TeamCraft::open_blocking(
    AppConfig {
      server_url: server_url.clone(),
      data_dir: directory.to_string_lossy().into_owned(),
      account: "bob".into(),
      database_key: vec![42; 32],
      push_gateway_url: None,
      is_memory_constrained: false,
    },
    Arc::new(Token(bob_token.clone())),
    changes.clone(),
  )
  .unwrap();
  let state = phone.enroll("bob phone".into(), PASSPHRASE.into()).await.unwrap();
  let AccountState::Ready { user_id: bob_id, .. } = state else {
    panic!("not enrolled: {state:?}");
  };
  phone.start().await.unwrap();
  // The app starts again on every foreground; a running sync loop must survive that.
  phone.start().await.unwrap();

  // Alice is a desktop-like core client.
  let api = HttpServerApi::new(server_url.clone(), StaticToken(alice_token.clone()));
  let mut alice = PendingEnrollment::new()
    .complete(
      api,
      Arc::new(MemoryStore::new()),
      Box::new(SystemClock),
      ClientSettings::default(),
      EnrollmentOptions {
        device_name: "alice ffi integration".into(),
        secret: EnrollmentSecret::Passphrase(SecretBytes::new(PASSPHRASE.as_bytes().to_vec())),
        argon2: Argon2Settings {
          memory_kib: 1024,
          iterations: 1,
          parallelism: 1,
        },
        maybe_attestation: None,
      },
    )
    .await
    .unwrap();
  let (mut alice_gateway, _) = alice.connect_gateway().await.unwrap();
  let space = create_open_space(&server_url, &alice_token, &bob_token).await;
  let channel = alice.create_channel(space, "mobile-integration").await.unwrap();
  alice.add_member(channel, bob_id.parse().unwrap()).await.unwrap();
  alice.send_text(channel, None, "hello phone").await.unwrap();

  let channel_id = channel.to_string();
  wait_until("the phone shows Alice's message", || async {
    phone
      .message_tail(channel_id.clone(), None, 0, 20)
      .await
      .ok()
      .and_then(|json| serde_json::from_str::<teamcraft_client_api::remote::MessageTail>(&json).ok())
      .is_some_and(|tail| tail.messages.iter().any(|message| message.body == "hello phone"))
  })
  .await;
  assert!(
    changes.0.load(Ordering::Relaxed) > 0,
    "the app was told to re-read"
  );
  assert!(
    phone
      .conversations()
      .await
      .unwrap()
      .iter()
      .any(|conversation| conversation.id == channel_id)
  );

  phone
    .send_message(channel_id.clone(), None, "hello desktop".into())
    .await
    .unwrap();
  let deadline = Instant::now() + Duration::from_secs(20);
  loop {
    alice.pump(&mut alice_gateway).await.unwrap();
    let texts: Vec<String> = teamcraft_core::store::LocalStore::messages(
      alice.store().as_ref(),
      channel,
      teamcraft_core::store::MessageFilter::TopLevel,
    )
    .unwrap()
    .into_iter()
    .filter_map(|message| match message.content {
      teamcraft_core::store::MessageContent::Text { body, .. } => Some(body),
      _ => None,
    })
    .collect();
    if texts.iter().any(|text| text == "hello desktop") {
      break;
    }
    assert!(Instant::now() < deadline, "Alice never got the phone's reply");
    tokio::time::sleep(Duration::from_millis(200)).await;
  }

  // The JSON bridge the app uses for everything else: snapshot, window, actions, queries.
  let snapshot: serde_json::Value = serde_json::from_str(&phone.snapshot().await.unwrap()).unwrap();
  assert!(
    snapshot["conversations"]
      .as_array()
      .unwrap()
      .iter()
      .any(|conversation| conversation["id"] == channel_id.as_str())
  );
  let window: serde_json::Value =
    serde_json::from_str(&phone.message_window(channel_id.clone(), 0, 50).await.unwrap()).unwrap();
  let alices = window["messages"]
    .as_array()
    .unwrap()
    .iter()
    .find(|message| message["body"] == "hello phone")
    .unwrap()["id"]
    .clone();
  phone
    .act(
      serde_json::json!({
        "action": "toggle_reaction", "conversation": channel_id, "message": alices, "emoji": "👍"
      })
      .to_string(),
    )
    .await
    .unwrap();
  let window: serde_json::Value =
    serde_json::from_str(&phone.message_window(channel_id.clone(), 0, 50).await.unwrap()).unwrap();
  let reacted = window["messages"]
    .as_array()
    .unwrap()
    .iter()
    .find(|message| message["id"] == alices)
    .unwrap();
  assert_eq!(reacted["reactions"][0]["emoji"], "👍");
  let answer: serde_json::Value = serde_json::from_str(
    &phone
      .query(serde_json::json!({"kind": "followed_threads"}).to_string())
      .await
      .unwrap(),
  )
  .unwrap();
  assert_eq!(answer["answer"], "threads");
  let me: serde_json::Value =
    serde_json::from_str(&phone.api_request("GET".into(), "/me".into(), None).await.unwrap()).unwrap();
  assert_eq!(me["id"], bob_id.as_str());
  assert!(phone.act("{\"action\":\"publish_policy\"}".into()).await.is_err());

  phone.stop().await.unwrap();
  std::fs::remove_dir_all(&directory).unwrap();
}

/// Issue #1142, the app's cold start as Android runs it: the sync loop starts, then the push refresh
/// and the token's registration follow right away. They must not cost the loop its connection.
#[tokio::test]
async fn push_upkeep_leaves_the_gateway_connection_open() {
  let Some(server_url) = std::env::var("TEAMCRAFT_TEST_SERVER_URL").ok() else {
    skip_or_fail();
    return;
  };
  let (proxy_url, connections) = counting_proxy(&server_url).await;
  let token = dev_token("bob");
  let directory = tempfile::Builder::new()
    .prefix("teamcraft-ffi-push-")
    .tempdir()
    .unwrap()
    .keep();
  let open = || {
    TeamCraft::open_blocking(
      AppConfig {
        server_url: proxy_url.clone(),
        data_dir: directory.to_string_lossy().into_owned(),
        account: "bob".into(),
        database_key: vec![42; 32],
        push_gateway_url: None,
        is_memory_constrained: false,
      },
      Arc::new(Token(token.clone())),
      Arc::new(Changes(AtomicU32::new(0))),
    )
    .unwrap()
  };
  let enrolled = open();
  enrolled
    .enroll("bob phone".into(), PASSPHRASE.into())
    .await
    .unwrap();
  enrolled.start().await.unwrap();
  enrolled
    .register_push(PushService::Fcm, "device-token-before".into())
    .await
    .unwrap();
  enrolled.stop().await.unwrap();
  drop(enrolled);
  tokio::time::sleep(Duration::from_millis(200)).await;

  let phone = open();
  connections.store(0, Ordering::Relaxed);
  let started = Instant::now();
  phone.start().await.unwrap();
  phone.refresh_push().await.unwrap();
  phone
    .register_push(PushService::Fcm, "device-token-after".into())
    .await
    .unwrap();
  let push_done = started.elapsed();
  wait_until("the gateway connection", || async {
    phone.connection_state() == ConnectionState::Connected
  })
  .await;
  let connected = started.elapsed();
  eprintln!(
    "cold start: push done after {push_done:?}, connected after {connected:?}, {} gateway connections",
    connections.load(Ordering::Relaxed)
  );
  assert_eq!(connections.load(Ordering::Relaxed), 1);

  phone.stop().await.unwrap();
  drop(phone);
  std::fs::remove_dir_all(&directory).unwrap();
}

/// Issue #2530: a send stays instant while a busy channel syncs (an integration posting every few
/// hundred milliseconds, as logging channels do). Alice floods a channel at `LOAD_RATE` messages a
/// second while the phone, Bob, reads like the app does on every change and sends into another
/// channel now and then. Reports how long `act` took and when the message was in the list.
/// Long-running and machine-dependent: run by hand (`--ignored`), with `LOAD_SECS` and `LOAD_RATE`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "load measurement, run by hand against the dev stack"]
#[allow(clippy::print_stderr)]
async fn send_stays_instant_while_a_busy_channel_syncs() {
  let Some(server_url) = std::env::var("TEAMCRAFT_TEST_SERVER_URL").ok() else {
    skip_or_fail();
    return;
  };
  {
    use tracing_subscriber::layer::{Layer as _, SubscriberExt as _};
    let targets: tracing_subscriber::filter::Targets = std::env::var("LOAD_LOG")
      .unwrap_or_else(|_| "warn,teamcraft_lifecycle=info".into())
      .parse()
      .unwrap();
    let _ = tracing::subscriber::set_global_default(
      tracing_subscriber::registry().with(
        tracing_subscriber::fmt::layer()
          .with_writer(std::io::stderr)
          .with_filter(targets),
      ),
    );
  }
  let seconds: u64 = env_number("LOAD_SECS", 60);
  let rate: u64 = env_number("LOAD_RATE", 20);
  let (alice_token, bob_token) = (dev_token("alice"), dev_token("bob"));
  let base = std::env::var_os("LOAD_DATA_DIR").map_or_else(std::env::temp_dir, PathBuf::from);
  let directory = tempfile::Builder::new()
    .prefix("teamcraft-ffi-load-")
    .tempdir_in(&base)
    .unwrap()
    .keep();
  let changes = Arc::new(Changes(AtomicU32::new(0)));
  let phone = TeamCraft::open_blocking(
    AppConfig {
      server_url: server_url.clone(),
      data_dir: directory.to_string_lossy().into_owned(),
      account: "bob".into(),
      database_key: vec![42; 32],
      push_gateway_url: None,
      is_memory_constrained: false,
    },
    Arc::new(Token(bob_token.clone())),
    changes.clone(),
  )
  .unwrap();
  let AccountState::Ready { user_id: bob_id, .. } =
    phone.enroll("bob phone".into(), PASSPHRASE.into()).await.unwrap()
  else {
    panic!("not enrolled");
  };
  phone.start().await.unwrap();

  // Alice's client isn't `Send`: she lives on a thread of her own and floods from there.
  let deadline = Instant::now() + Duration::from_secs(seconds);
  let (ready, channels) = std::sync::mpsc::channel();
  let flood = {
    let (server_url, alice_token, bob_token, bob_id) = (
      server_url.clone(),
      alice_token.clone(),
      bob_token.clone(),
      bob_id.clone(),
    );
    std::thread::spawn(move || {
      let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
      runtime.block_on(async move {
        let api = HttpServerApi::new(server_url.clone(), StaticToken(alice_token.clone()));
        let mut alice = PendingEnrollment::new()
          .complete(
            api,
            Arc::new(MemoryStore::new()),
            Box::new(SystemClock),
            ClientSettings::default(),
            EnrollmentOptions {
              device_name: "alice load".into(),
              secret: EnrollmentSecret::Passphrase(SecretBytes::new(PASSPHRASE.as_bytes().to_vec())),
              argon2: Argon2Settings {
                memory_kib: 1024,
                iterations: 1,
                parallelism: 1,
              },
              maybe_attestation: None,
            },
          )
          .await
          .unwrap();
        let space = create_open_space(&server_url, &alice_token, &bob_token).await;
        let logs = alice.create_channel(space, "load-logs").await.unwrap();
        let chat = alice.create_channel(space, "load-chat").await.unwrap();
        for channel in [logs, chat] {
          alice.add_member(channel, bob_id.parse().unwrap()).await.unwrap();
        }
        alice.send_text(chat, None, "start").await.unwrap();
        ready.send((logs.to_string(), chat.to_string())).unwrap();
        let mut ticks = tokio::time::interval(Duration::from_micros(1_000_000 / rate.max(1)));
        let mut sent = 0u64;
        while Instant::now() < deadline {
          ticks.tick().await;
          let line = format!("level=info service=load seq={sent} {}", "x".repeat(120));
          if alice.send_text(logs, None, &line).await.is_ok() {
            sent += 1;
          }
        }
        sent
      })
    })
  };
  let (logs_id, chat_id) = tokio::task::spawn_blocking(move || channels.recv().unwrap())
    .await
    .unwrap();
  wait_until("the phone has the chat", || async {
    tail_bodies(&phone, &chat_id)
      .await
      .iter()
      .any(|body| body == "start")
  })
  .await;

  // The app: every change reads the chat list, the open chat's tail and its extras again.
  let reader = {
    let phone = phone.clone();
    let changes = changes.clone();
    let (chat_id, logs_id) = (chat_id.clone(), logs_id.clone());
    tokio::spawn(async move {
      let mut seen = 0;
      let mut last_len = 0;
      let mut reads = Vec::new();
      while Instant::now() < deadline {
        let now = changes.0.load(Ordering::Relaxed);
        if now == seen {
          tokio::time::sleep(Duration::from_millis(16)).await;
          continue;
        }
        seen = now;
        // The Android conversation screen's pass on a change (Conversation.kt): the tail, its
        // extras, the snapshot, then the smaller queries; the chat list behind it reads too.
        let started = Instant::now();
        let ids: Vec<serde_json::Value> = phone
          .message_tail(chat_id.clone(), None, 0, 50)
          .await
          .ok()
          .and_then(|json| serde_json::from_str::<serde_json::Value>(&json).ok())
          .and_then(|tail| tail["messages"].as_array().cloned())
          .unwrap_or_default()
          .iter()
          .map(|message| message["id"].clone())
          .collect();
        let query = |kind: &str| {
          serde_json::json!({"kind": kind, "conversation": chat_id, "messages": ids}).to_string()
        };
        let _ = phone.query(query("message_extras")).await;
        let _ = phone.snapshot().await;
        for kind in ["older_history", "pinned_messages", "unseen_reactions"] {
          let _ = phone.query(query(kind)).await;
        }
        let _ = phone.conversations().await;
        if ids.len() != last_len {
          last_len = ids.len();
          let _ = phone.mark_read(chat_id.clone()).await;
        }
        let _ = &logs_id;
        reads.push(started.elapsed());
      }
      reads
    })
  };

  // A phone's read threads are rarely idle while a busy channel syncs: its reads take many times
  // a desktop's. `LOAD_BUSY_READERS` loops keep the read connections that busy here.
  let busy: Vec<_> = (0..env_number("LOAD_BUSY_READERS", 0))
    .map(|reader| {
      let phone = phone.clone();
      let (chat_id, logs_id) = (chat_id.clone(), logs_id.clone());
      tokio::spawn(async move {
        while Instant::now() < deadline {
          if reader % 2 == 0 {
            let _ = phone.message_tail(logs_id.clone(), None, 0, 200).await;
          } else {
            let _ = phone.snapshot().await;
            let _ = phone.message_tail(chat_id.clone(), None, 0, 50).await;
          }
        }
      })
    })
    .collect();
  let mut acts = Vec::new();
  let mut visible = Vec::new();
  let mut taken = Vec::new();
  let mut number = 0u32;
  tokio::time::sleep(Duration::from_secs(3)).await;
  while Instant::now() + Duration::from_secs(5) < deadline {
    number += 1;
    let body = format!("phone message {number}");
    let action = serde_json::json!({
      "action": "send_message",
      "message": {"conversation": chat_id, "body": body, "files": []},
    })
    .to_string();
    let started = Instant::now();
    let act = async {
      phone.act(action).await.unwrap();
      started.elapsed()
    };
    let shown = async {
      loop {
        if tail_bodies(&phone, &chat_id).await.contains(&body) {
          return started.elapsed();
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
      }
    };
    let (act_took, shown_after) = tokio::join!(act, shown);
    acts.push(act_took);
    visible.push(shown_after);
    let sent_deadline = Instant::now() + Duration::from_secs(30);
    loop {
      if tail_sent(&phone, &chat_id, &body).await {
        taken.push(started.elapsed());
        break;
      }
      if Instant::now() > sent_deadline {
        break;
      }
      tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(700)).await;
  }
  let flooded = tokio::task::spawn_blocking(move || flood.join().unwrap())
    .await
    .unwrap();
  let reads = reader.await.unwrap();
  for reader in busy {
    reader.await.unwrap();
  }
  eprintln!("load: {flooded} messages flooded in {seconds} s ({rate}/s asked), {number} sends");
  report("act (composer waits)", &mut acts);
  report("in the list", &mut visible);
  report("server took it", &mut taken);
  let mut reads = reads;
  report("app re-read on change", &mut reads);
  phone.stop().await.unwrap();
  if std::env::var_os("LOAD_KEEP").is_none() {
    let _ = std::fs::remove_dir_all(&directory);
  }
}

/// The load of [`send_stays_instant_while_a_busy_channel_syncs`] for a real phone (issue #2530):
/// Alice creates a space with a busy channel and a chat channel for `LOAD_PHONE_USER` (default
/// bob), writes `LOAD_PREFILL` messages of history into the busy one as fast as she can, then
/// `LOAD_RATE` a second for `LOAD_SECS`. Run by hand against the dev stack (`--ignored`).
#[test]
#[ignore = "load for a phone, run by hand against the dev stack"]
#[allow(clippy::print_stderr)]
fn flood_a_channel_for_a_phone() {
  let Some(server_url) = std::env::var("TEAMCRAFT_TEST_SERVER_URL").ok() else {
    skip_or_fail();
    return;
  };
  let runtime = tokio::runtime::Builder::new_current_thread()
    .enable_all()
    .build()
    .unwrap();
  runtime.block_on(async move {
    let user = std::env::var("LOAD_PHONE_USER").unwrap_or_else(|_| "bob".into());
    let (alice_token, phone_token) = (dev_token("alice"), dev_token(&user));
    let me: serde_json::Value = reqwest::Client::new()
      .get(format!("{server_url}/api/v1/me"))
      .bearer_auth(&phone_token)
      .send()
      .await
      .unwrap()
      .json()
      .await
      .unwrap();
    let phone_id: teamcraft_proto::UserId = me["id"].as_str().unwrap().parse().unwrap();
    // The flood outlives a dev token: an expired one's 401s used up the address's rate limit.
    let api = HttpServerApi::new(server_url.clone(), DevToken::new("alice"));
    let mut alice = PendingEnrollment::new()
      .complete(
        api,
        Arc::new(MemoryStore::new()),
        Box::new(SystemClock),
        ClientSettings::default(),
        EnrollmentOptions {
          device_name: "alice flood".into(),
          secret: EnrollmentSecret::Passphrase(SecretBytes::new(PASSPHRASE.as_bytes().to_vec())),
          argon2: Argon2Settings {
            memory_kib: 1024,
            iterations: 1,
            parallelism: 1,
          },
          maybe_attestation: None,
        },
      )
      .await
      .unwrap();
    let space = create_open_space(&server_url, &alice_token, &phone_token).await;
    let logs = alice.create_channel(space, "busy-logs").await.unwrap();
    let chat = alice.create_channel(space, "busy-chat").await.unwrap();
    for channel in [logs, chat] {
      alice.add_member(channel, phone_id).await.unwrap();
    }
    alice.send_text(chat, None, "ready").await.unwrap();
    eprintln!("flood: space {space}, busy channel {logs}, chat {chat}");
    let line = |seq: u64| format!("level=info service=load seq={seq} {}", "x".repeat(120));
    let mut sent = 0u64;
    for _ in 0..env_number("LOAD_PREFILL", 0) {
      if alice.send_text(logs, None, &line(sent)).await.is_ok() {
        sent += 1;
      }
    }
    eprintln!(
      "flood: {sent} messages of history; waiting {} s before the flood",
      env_number("LOAD_PAUSE_SECS", 0)
    );
    tokio::time::sleep(Duration::from_secs(env_number("LOAD_PAUSE_SECS", 0))).await;
    let rate = env_number("LOAD_RATE", 2).max(1);
    let deadline = Instant::now() + Duration::from_secs(env_number("LOAD_SECS", 60));
    let mut ticks = tokio::time::interval(Duration::from_micros(1_000_000 / rate));
    while Instant::now() < deadline {
      ticks.tick().await;
      if alice.send_text(logs, None, &line(sent)).await.is_ok() {
        sent += 1;
      }
    }
    eprintln!("flood: done, {sent} messages");
  });
}

fn env_number(name: &str, default: u64) -> u64 {
  std::env::var(name)
    .ok()
    .and_then(|value| value.parse().ok())
    .unwrap_or(default)
}

#[allow(clippy::print_stderr)]
fn report(what: &str, samples: &mut [Duration]) {
  if samples.is_empty() {
    eprintln!("{what}: no samples");
    return;
  }
  samples.sort();
  let at = |share: f64| {
    let index = ((samples.len() as f64 - 1.0) * share).round() as usize;
    samples[index].as_millis()
  };
  eprintln!(
    "{what}: n={} p50={} ms p90={} ms p95={} ms max={} ms",
    samples.len(),
    at(0.5),
    at(0.9),
    at(0.95),
    samples[samples.len() - 1].as_millis()
  );
}

async fn tail_bodies(phone: &TeamCraft, conversation: &str) -> Vec<String> {
  phone
    .message_tail(conversation.to_owned(), None, 0, 30)
    .await
    .ok()
    .and_then(|json| serde_json::from_str::<teamcraft_client_api::remote::MessageTail>(&json).ok())
    .map(|tail| tail.messages.into_iter().map(|message| message.body).collect())
    .unwrap_or_default()
}

async fn tail_sent(phone: &TeamCraft, conversation: &str, body: &str) -> bool {
  phone
    .message_tail(conversation.to_owned(), None, 0, 30)
    .await
    .ok()
    .and_then(|json| serde_json::from_str::<teamcraft_client_api::remote::MessageTail>(&json).ok())
    .is_some_and(|tail| {
      tail
        .messages
        .iter()
        .any(|message| message.body == body && !teamcraft_client_api::model::is_pending(message.id))
    })
}

/// A dev user's token, fetched again every minute: the flood runs longer than one lives.
struct DevToken {
  user: String,
  cached: Mutex<(String, Instant)>,
}

impl DevToken {
  fn new(user: &str) -> Self {
    Self {
      user: user.to_owned(),
      cached: Mutex::new((dev_token(user), Instant::now())),
    }
  }
}

impl teamcraft_core::api::AccessTokenSource for DevToken {
  fn access_token(&self) -> Result<String, teamcraft_core::api::ApiError> {
    let mut cached = self.cached.lock().unwrap();
    if cached.1.elapsed() > Duration::from_secs(60) {
      *cached = (dev_token(&self.user), Instant::now());
    }
    Ok(cached.0.clone())
  }
}

impl std::fmt::Debug for DevToken {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str("DevToken([redacted])")
  }
}

struct Token(String);

impl TokenProvider for Token {
  fn access_token(&self) -> AccessToken {
    AccessToken::Token {
      value: self.0.clone(),
    }
  }
}

struct Changes(AtomicU32);

impl EventListener for Changes {
  fn on_change(&self) {
    self.0.fetch_add(1, Ordering::Relaxed);
  }
}

async fn wait_until<F, Fut>(what: &str, mut done: F)
where
  F: FnMut() -> Fut,
  Fut: std::future::Future<Output = bool>,
{
  let deadline = Instant::now() + Duration::from_secs(20);
  while !done().await {
    assert!(Instant::now() < deadline, "timed out waiting until {what}");
    tokio::time::sleep(Duration::from_millis(200)).await;
  }
}

async fn create_open_space(
  server_url: &str,
  owner_token: &str,
  member_token: &str,
) -> teamcraft_proto::SpaceId {
  let http = reqwest::Client::new();
  let request = CreateSpaceRequest {
    maybe_idempotency_key: None,
    name: format!("Mobile {}", SystemClock.now_ms()),
    maybe_icon: None,
    maybe_color: None,
    maybe_description: None,
    join_policy: JoinPolicy::Open,
  };
  let space: SpaceResponse = http
    .post(format!("{server_url}/api/v1/spaces"))
    .bearer_auth(owner_token)
    .json(&request)
    .send()
    .await
    .unwrap()
    .error_for_status()
    .unwrap()
    .json()
    .await
    .unwrap();
  http
    .post(format!("{server_url}/api/v1/spaces/{}/join", space.id))
    .bearer_auth(member_token)
    .send()
    .await
    .unwrap()
    .error_for_status()
    .unwrap();
  space.id
}

fn dev_token(user: &str) -> String {
  let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../dev/dev-token.py");
  let output = Command::new("python3")
    .arg(script)
    .arg(user)
    .output()
    .expect("python3 runs dev-token.py");
  assert!(output.status.success(), "dev-token.py failed");
  String::from_utf8(output.stdout).unwrap().trim().to_string()
}

/// A relay in front of the server that counts the gateway connections opened through it, as the
/// proxy's access log does. Returns the relay's URL.
async fn counting_proxy(server_url: &str) -> (String, Arc<AtomicU32>) {
  let upstream = server_url.trim_start_matches("http://").to_owned();
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let url = format!("http://{}", listener.local_addr().unwrap());
  let connections = Arc::new(AtomicU32::new(0));
  let counted = connections.clone();
  tokio::spawn(async move {
    loop {
      let (mut downstream, _) = listener.accept().await.unwrap();
      let mut server = tokio::net::TcpStream::connect(&upstream).await.unwrap();
      let counted = counted.clone();
      tokio::spawn(async move {
        let mut first = vec![0; 4096];
        let Ok(read) = downstream.read(&mut first).await else {
          return;
        };
        if first[..read].windows(15).any(|part| part == b"/api/v1/gateway") {
          counted.fetch_add(1, Ordering::Relaxed);
        }
        if server.write_all(&first[..read]).await.is_ok() {
          // Either side closing ends the relay; nothing to report.
          let _ = tokio::io::copy_bidirectional(&mut downstream, &mut server).await;
        }
      });
    }
  });
  (url, connections)
}

/// Skips the test, or fails it when CI requires the dev stack: a skipped suite looks like a passed
/// one (#1284).
#[allow(clippy::print_stderr)]
fn skip_or_fail() {
  assert!(
    std::env::var_os("TEST_SERVICES_REQUIRED").is_none(),
    "TEST_SERVICES_REQUIRED is set, so this test may not skip, but TEAMCRAFT_TEST_SERVER_URL is not set"
  );
  eprintln!("skipping: TEAMCRAFT_TEST_SERVER_URL is not set");
}
