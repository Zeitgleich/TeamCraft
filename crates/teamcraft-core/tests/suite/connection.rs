//! The connection supervisor against the fake gateway, on tokio's paused clock: dead connections,
//! stalled handshakes, slow links, network changes, wake-ups, refused tokens and backoff.
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used)]

use crate::common;

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::{ClockJump, PASSPHRASE, TokioClock, options, settings};
use teamcraft_core::PendingEnrollment;
use teamcraft_core::api::fake::FakeServer;
use teamcraft_core::clock::Clock;
use teamcraft_core::connection::{
  ConnectionSettings, ConnectionState, ConnectionStatus, ConnectionSupervisor, NetworkChanges,
};
use teamcraft_core::runner::{RunnerCommand, RunnerHandle, RunnerSettings, SyncRunner};
use teamcraft_core::store::MemoryStore;
use teamcraft_proto::{GatewayEvent, GatewayServerMessage, SignInReason, UserId};
use tokio::time::Instant;

/// Steps in which the tests look at the state.
const POLL: Duration = Duration::from_millis(100);

#[tokio::test(start_paused = true)]
async fn a_silently_dead_connection_is_replaced_within_a_heartbeat_and_its_answer_time() {
  let rig = Rig::start("Alice").await;
  rig
    .drive(|rig| async move {
      rig.wait_for(is_connected, Duration::from_secs(5)).await;
      rig.server.freeze_gateways(rig.user);
      // The next heartbeat (at most 25 s away) and its 10 s to be answered.
      rig.wait_for(is_offline, Duration::from_secs(36)).await;
      rig.wait_for(is_connected, Duration::from_secs(5)).await;
      assert_eq!(rig.server.gateway_connect_count(), 2);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_stalled_handshake_times_out_and_is_retried() {
  let rig = Rig::start("Bob").await;
  rig.server.set_gateway_silent(rig.user, true);
  rig
    .drive(|rig| async move {
      // The socket opens but `hello` never comes: the attempt must fail, not hang.
      rig.wait_for(is_offline, Duration::from_secs(31)).await;
      rig.server.set_gateway_silent(rig.user, false);
      rig.wait_for(is_connected, Duration::from_secs(35)).await;
    })
    .await;
}

/// Attempts that fail slowly (a silent server, a handshake on a saturated link) keep the loop busy
/// for the whole handshake timeout. That is no sleep: the pauses between them keep growing instead
/// of starting over at once (issue #1064, "next attempt in 0 s").
#[tokio::test(start_paused = true)]
async fn attempts_that_fail_slowly_still_back_off() {
  let rig = Rig::start("Liam").await;
  rig.server.set_gateway_silent(rig.user, true);
  rig
    .drive(|rig| async move {
      let mut pauses = Vec::new();
      for _ in 0..4 {
        rig.wait_for(is_offline, Duration::from_secs(40)).await;
        let failed = Instant::now();
        rig.wait_for(is_connecting, Duration::from_secs(40)).await;
        pauses.push(failed.elapsed());
      }
      // 1, 2, 4, 8 s with equal jitter: the fourth pause is at least 4 s.
      assert!(pauses[3] >= Duration::from_secs(4), "{pauses:?}");
    })
    .await;
}

/// A saturated link (issue #1064): every frame arrives seconds late, but it arrives. The
/// connection stays, the state says "slow" instead of "unreachable", and network changes (Android
/// reports one on every return to the foreground) don't drop it.
#[tokio::test(start_paused = true)]
async fn a_slow_link_keeps_its_connection_and_says_it_is_slow() {
  let rig = Rig::start("Kim").await;
  rig
    .drive(|rig| async move {
      rig.wait_for(is_connected, Duration::from_secs(5)).await;
      rig
        .server
        .slow_down_gateways(rig.user, Some(Duration::from_secs(6)));
      // The next heartbeat (at most 25 s away) waits 6 s for its answer.
      rig.wait_for(is_slow, Duration::from_secs(35)).await;
      for _ in 0..4 {
        rig.network.notify();
        rig.stay(is_slow, Duration::from_secs(40)).await;
      }
      assert_eq!(
        rig.server.gateway_connect_count(),
        1,
        "the connection was replaced"
      );
      rig.server.slow_down_gateways(rig.user, None);
      // The next quick answer ends it.
      rig.wait_for(is_connected, Duration::from_secs(40)).await;
    })
    .await;
}

/// The catch-up after a long absence can take long while messages already arrive: the state is
/// connected once the server answered, not "connecting" until the whole catch-up is done (which
/// showed a "Connecting" banner for half a minute on a big workspace).
#[tokio::test(start_paused = true)]
async fn a_long_catch_up_shows_connected_once_the_server_answered() {
  let rig = Rig::start("Lou").await;
  rig
    .server
    .delay_conversation_list(rig.user, Duration::from_secs(60));
  rig
    .drive(|rig| async move {
      rig.wait_for(is_connected, Duration::from_secs(5)).await;
      rig.stay(is_connected, Duration::from_secs(70)).await;
      assert_eq!(
        rig.server.gateway_connect_count(),
        1,
        "the connection was replaced"
      );
    })
    .await;
}

/// The mobile apps read their state only when told (`EventListener::on_change`): they are told once
/// the server answered, not when the catch-up is done, or the banner, the list and the open chat
/// stay as they were for as long as it takes.
#[tokio::test(start_paused = true)]
async fn the_app_is_told_of_the_answer_before_a_long_catch_up_ends() {
  let rig = Rig::start("Mia").await;
  rig
    .drive(|rig| async move {
      rig.wait_for(is_connected, Duration::from_secs(5)).await;
      // Back after the resume window, and the catch-up takes a minute.
      rig.server.expire_sessions();
      rig
        .server
        .delay_conversation_list(rig.user, Duration::from_secs(60));
      rig.server.drop_gateways(rig.user);
      rig
        .wait_for(|state| !is_connected(state), Duration::from_secs(5))
        .await;
      let told_before = rig.told_connected.load(Ordering::SeqCst);
      rig.wait_for_new_connection(2, Duration::from_secs(10)).await;
      tokio::time::sleep(Duration::from_secs(1)).await;
      assert!(
        rig.told_connected.load(Ordering::SeqCst) > told_before,
        "the app wasn't told it is connected before the catch-up ended"
      );
    })
    .await;
}

/// Issue #2443: back after the resume window, the full sync takes longer than the server's
/// heartbeat timeout. The connection keeps heartbeating through it, so the server doesn't close it
/// and the client doesn't loop through reconnect, full sync, closed.
#[tokio::test(start_paused = true)]
async fn a_full_sync_longer_than_the_heartbeat_timeout_keeps_its_connection() {
  let rig = Rig::start("Nia").await;
  let timeout = Duration::from_secs(90);
  let (server_clock, _) = TokioClock::new();
  rig
    .server
    .enforce_heartbeat_timeout(Arc::new(server_clock), timeout);
  rig
    .drive(|rig| async move {
      rig.wait_for(is_connected, Duration::from_secs(5)).await;
      rig.server.expire_sessions();
      // Three heartbeat timeouts' worth of catch-up.
      rig.server.delay_conversation_list(rig.user, 3 * timeout);
      rig.server.drop_gateways(rig.user);
      // The refused resume, then `identify` and the full sync on a third socket.
      rig.wait_for_new_connection(3, Duration::from_secs(10)).await;
      let beats = rig.server.heartbeat_count();
      // The whole sync and two more timeouts after it.
      rig.stay(is_connected, 5 * timeout).await;
      assert_eq!(rig.server.heartbeat_timeout_count(), 0, "the server dropped it");
      assert_eq!(rig.server.gateway_connect_count(), 3, "it reconnected");
      assert!(
        rig.server.heartbeat_count() >= beats + 10,
        "{} heartbeats during and after the sync",
        rig.server.heartbeat_count() - beats
      );
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_network_change_replaces_a_dead_connection_within_five_seconds() {
  let rig = Rig::start("Carol").await;
  rig
    .drive(|rig| async move {
      rig.wait_for(is_connected, Duration::from_secs(5)).await;
      // Wi-Fi to mobile: the old connection is half-open, a new one works.
      rig.server.freeze_gateways(rig.user);
      rig.network.notify();
      let started = Instant::now();
      rig.wait_for_new_connection(2, Duration::from_secs(5)).await;
      assert!(
        started.elapsed() < Duration::from_secs(5),
        "took {:?}",
        started.elapsed()
      );
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_dead_connection_found_by_the_probe_is_replaced_without_a_backoff() {
  let rig = Rig::start("Grace").await;
  rig
    .drive(|rig| async move {
      rig.wait_for(is_connected, Duration::from_secs(5)).await;
      // Back from the camera app: the socket died while the page was frozen.
      rig.server.freeze_gateways(rig.user);
      rig.network.notify();
      let started = Instant::now();
      rig.wait_for_new_connection(2, Duration::from_secs(4)).await;
      let probe = ConnectionSettings::default().probe_timeout;
      assert!(
        started.elapsed() <= probe + POLL * 3,
        "took {:?}",
        started.elapsed()
      );
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_network_change_keeps_a_working_connection() {
  let rig = Rig::start("Dave").await;
  rig
    .drive(|rig| async move {
      rig.wait_for(is_connected, Duration::from_secs(5)).await;
      rig.network.notify();
      tokio::time::sleep(Duration::from_secs(10)).await;
      assert_eq!(rig.status.get(), ConnectionState::Connected);
      assert_eq!(
        rig.server.gateway_connect_count(),
        1,
        "the answered probe kept it"
      );
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn waking_up_from_sleep_replaces_the_connection_at_once() {
  let rig = Rig::start("Erin").await;
  rig
    .drive(|rig| async move {
      rig.wait_for(is_connected, Duration::from_secs(5)).await;
      // A night in standby: the wall clock jumps, the connection died meanwhile. The probe after
      // the leap finds it dead and a new one follows without a backoff (#2660: the leap itself
      // no longer counts as silence, so the replacement is the probe's).
      rig.server.freeze_gateways(rig.user);
      rig.jump.forward(Duration::from_secs(8 * 60 * 60));
      let started = Instant::now();
      rig.wait_for_new_connection(2, Duration::from_secs(10)).await;
      rig.wait_for(is_connected, Duration::from_secs(5)).await;
      assert!(
        started.elapsed() < Duration::from_secs(10),
        "took {:?}",
        started.elapsed()
      );
    })
    .await;
}

/// #2660: the wall clock jumps two hours forward (NTP after a dead battery) while the connection
/// works. That looks like a wake-up, worth a quick check, never the loss of a connection that
/// answers: no timer may read the jump as two hours of silence.
#[tokio::test(start_paused = true)]
async fn a_clock_set_forward_keeps_a_working_connection() {
  let rig = Rig::start("Olivia").await;
  rig
    .drive(|rig| async move {
      rig.wait_for(is_connected, Duration::from_secs(5)).await;
      for _ in 0..5 {
        rig.jump.forward(Duration::from_secs(2 * 60 * 60));
        tokio::time::sleep(Duration::from_secs(20)).await;
        assert_eq!(rig.status.get(), ConnectionState::Connected);
      }
      assert_eq!(
        rig.server.gateway_connect_count(),
        1,
        "the jumps cost the connection"
      );
    })
    .await;
}

/// The wall clock jumps back an hour: heartbeats keep their pace and a lost connection is
/// replaced after the usual backoff, not after the hour.
#[tokio::test(start_paused = true)]
async fn a_clock_set_back_postpones_neither_heartbeats_nor_reconnects() {
  let rig = Rig::start("Judy").await;
  rig
    .drive(|rig| async move {
      rig.wait_for(is_connected, Duration::from_secs(5)).await;
      let beats = rig.server.heartbeat_count();
      rig.jump.backward(Duration::from_secs(60 * 60));
      tokio::time::sleep(Duration::from_secs(30)).await;
      assert!(
        rig.server.heartbeat_count() > beats,
        "no heartbeat after the jump"
      );
      assert!(is_connected(rig.status.get()));

      rig.server.set_offline(rig.user, true);
      rig.server.drop_gateways(rig.user);
      rig.wait_for(is_offline, Duration::from_secs(5)).await;
      rig.jump.backward(Duration::from_secs(60 * 60));
      rig.server.set_offline(rig.user, false);
      rig.wait_for(is_connected, Duration::from_secs(35)).await;
    })
    .await;
}

/// Issue #1673: the wall clock jumps back an hour while a busy conversation sends a frame more
/// often than the runner ticks. The frames must not keep the runner from heartbeating until the
/// server drops it.
#[tokio::test(start_paused = true)]
async fn a_clock_set_back_in_a_busy_conversation_keeps_the_connection() {
  let rig = Rig::start("Mallory").await;
  // The server's clock doesn't jump with the device's.
  let (server_clock, _) = TokioClock::new();
  rig
    .server
    .enforce_heartbeat_timeout(Arc::new(server_clock), Duration::from_secs(60));
  rig
    .drive(|rig| async move {
      rig.wait_for(is_connected, Duration::from_secs(5)).await;
      let beats = rig.server.heartbeat_count();
      rig.jump.backward(Duration::from_secs(60 * 60));
      // Two minutes of a frame every 1.5 s, faster than the runner's tick (5 s).
      for _ in 0..80 {
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        rig
          .server
          .publish_event(&[rig.user], &GatewayEvent::AnnouncementUpdate);
      }
      assert_eq!(rig.server.heartbeat_timeout_count(), 0, "the server dropped it");
      assert_eq!(rig.server.gateway_connect_count(), 1, "it reconnected");
      assert!(
        rig.server.heartbeat_count() >= beats + 4,
        "{} heartbeats after the jump",
        rig.server.heartbeat_count() - beats
      );
      assert!(is_connected(rig.status.get()), "{:?}", rig.status.get());
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_refused_token_asks_to_sign_in_and_stops_retrying() {
  let rig = Rig::start("Frank").await;
  rig.server.set_signed_out(rig.user, true);
  rig
    .drive(|rig| async move {
      rig
        .wait_for(
          |state| matches!(state, ConnectionState::SignInRequired { .. }),
          Duration::from_secs(5),
        )
        .await;
      tokio::time::sleep(Duration::from_secs(10 * 60)).await;
      assert!(matches!(rig.status.get(), ConnectionState::SignInRequired { .. }));
      assert_eq!(
        rig.server.gateway_refusal_count(),
        1,
        "the refused token is not offered again"
      );
      // Signed in again; the network change (or a new token) tries once more.
      rig.server.set_signed_out(rig.user, false);
      rig.network.notify();
      rig.wait_for(is_connected, Duration::from_secs(5)).await;
    })
    .await;
}

/// Somebody loses their last role in the identity provider while the app is open: the connection
/// says so (not "session expired", not "unreachable"), stops retrying, and a role given back
/// recovers without a restart.
#[tokio::test(start_paused = true)]
async fn a_lost_last_role_is_named_stops_retrying_and_recovers_when_given_back() {
  let rig = Rig::start("Mallory").await;
  rig.server.set_without_role(rig.user, true);
  rig
    .drive(|rig| async move {
      rig
        .wait_for(
          |state| {
            state
              == ConnectionState::SignInRequired {
                reason: SignInReason::NoTeamcraftRole,
              }
          },
          Duration::from_secs(5),
        )
        .await;
      tokio::time::sleep(Duration::from_secs(10 * 60)).await;
      assert_eq!(
        rig.server.gateway_refusal_count(),
        1,
        "a refusal for a missing role is not retried as a network problem"
      );
      rig.server.set_without_role(rig.user, false);
      rig.network.notify();
      rig.wait_for(is_connected, Duration::from_secs(5)).await;
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn an_unreachable_server_is_retried_with_growing_pauses() {
  let rig = Rig::start("Grace").await;
  rig.server.set_offline(rig.user, true);
  rig
    .drive(|rig| async move {
      tokio::time::sleep(Duration::from_secs(5 * 60)).await;
      let attempts = rig.server.gateway_connect_count();
      assert_eq!(attempts, 0, "connecting fails before a socket opens");
      assert!(matches!(rig.status.get(), ConnectionState::Offline { .. }));
      rig.server.set_offline(rig.user, false);
      // At most the capped pause (30 s) until the next attempt.
      rig.wait_for(is_connected, Duration::from_secs(31)).await;
    })
    .await;
}

/// A server that answers 503 with `Retry-After` (a dependency outage, a restart behind the proxy)
/// is asked again no sooner than it said, not after the first 1-2 s of backoff, and the client
/// connects by itself once it is back.
#[tokio::test(start_paused = true)]
async fn a_server_that_answers_503_is_asked_again_only_after_its_retry_after() {
  let rig = Rig::start("Ivan").await;
  rig.server.set_unavailable(rig.user, Duration::from_secs(25));
  rig
    .drive(|rig| async move {
      rig.wait_for(is_offline, Duration::from_secs(5)).await;
      let connects = rig.server.unavailable_connects();
      assert!(connects >= 1);
      tokio::time::sleep(Duration::from_secs(20)).await;
      assert_eq!(
        rig.server.unavailable_connects(),
        connects,
        "asked again before Retry-After"
      );
      rig.server.clear_unavailable(rig.user);
      rig.wait_for(is_connected, Duration::from_secs(10)).await;
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_server_that_drops_every_connection_is_not_hammered() {
  let rig = Rig::start("Heidi").await;
  rig
    .drive(|rig| async move {
      rig.wait_for(is_connected, Duration::from_secs(5)).await;
      // The server accepts and drops each connection again right away, for two minutes.
      let started = Instant::now();
      while started.elapsed() < Duration::from_secs(120) {
        rig.server.drop_gateways(rig.user);
        tokio::time::sleep(POLL).await;
      }
      // Without a stable connection the backoff keeps growing: 1, 2, 4, 8, 16, 30, 30 ... s.
      let connects = rig.server.gateway_connect_count();
      assert!(connects <= 13, "{connects} connections in two minutes");
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn an_idle_connection_does_not_report_changes_for_its_heartbeats() {
  let rig = Rig::start("Ivan").await;
  rig
    .drive(|rig| async move {
      rig.wait_for(is_connected, Duration::from_secs(5)).await;
      tokio::time::sleep(Duration::from_secs(10)).await;
      let before = rig.changes.load(Ordering::SeqCst);
      // Twelve heartbeats; each change makes the apps re-read the store and the web client
      // refetch its counters, so heartbeats must not count.
      tokio::time::sleep(Duration::from_secs(5 * 60)).await;
      let changes = rig.changes.load(Ordering::SeqCst) - before;
      assert_eq!(rig.status.get(), ConnectionState::Connected);
      // The account data sync (every minute) still reports one.
      assert!(changes <= 5, "{changes} changes in five idle minutes");
    })
    .await;
}

/// Issue #325: work that holds the loop longer than the server's heartbeat timeout (a big upload,
/// a resync of many conversations) keeps the connection, and what arrives meanwhile comes after it.
#[tokio::test(start_paused = true)]
async fn long_work_keeps_the_connection_and_holds_what_arrives() {
  let server = FakeServer::new();
  let api = server.add_user("Judy");
  let user = api.user_id();
  let (clock, _) = TokioClock::new();
  let mut client = PendingEnrollment::new()
    .complete(
      api,
      Arc::new(MemoryStore::new()),
      Box::new(clock.clone()),
      settings(),
      options(PASSPHRASE),
    )
    .await
    .unwrap();
  let timeout = Duration::from_secs(90);
  server.enforce_heartbeat_timeout(Arc::new(clock.clone()), timeout);
  let mut supervisor = ConnectionSupervisor::new(ConnectionSettings::default(), ConnectionStatus::new());
  assert!(supervisor.connect_if_due(&mut client).await.is_some());
  let publisher = server.clone();
  let work = async move {
    tokio::time::sleep(Duration::from_secs(60)).await;
    publisher.publish_event(&[user], &GatewayEvent::AnnouncementUpdate);
    tokio::time::sleep(timeout).await;
    "done"
  };
  assert_eq!(supervisor.keep_alive(clock.now_ms(), work).await, "done");
  let held = supervisor.receive().await;
  assert!(
    matches!(held, Some(Ok(GatewayServerMessage::Event { .. }))),
    "{held:?}"
  );
  supervisor.on_frame(&mut client, held).await;
  supervisor.on_tick(clock.now_ms()).await;
  assert_eq!(supervisor.state(), ConnectionState::Connected);
  assert_eq!(server.heartbeat_timeout_count(), 0);
  assert!(
    server.heartbeat_count() >= 5,
    "{} heartbeats",
    server.heartbeat_count()
  );
}

/// A runner on the fake server, with handles to steer the network and the clock.
struct Rig {
  server: FakeServer,
  user: UserId,
  network: NetworkChanges,
  status: ConnectionStatus,
  jump: ClockJump,
  /// How often the runner reported a change.
  changes: Arc<AtomicUsize>,
  /// How often it reported one while the state was connected (the app then reads "connected").
  told_connected: Arc<AtomicUsize>,
  handle: RunnerHandle,
  runner: SyncRunner<teamcraft_core::api::fake::FakeServerApi, Arc<MemoryStore>>,
}

/// What the test body gets: everything but the runner, which runs alongside.
#[derive(Clone)]
struct Steer {
  server: FakeServer,
  user: UserId,
  network: NetworkChanges,
  status: ConnectionStatus,
  jump: ClockJump,
  changes: Arc<AtomicUsize>,
  told_connected: Arc<AtomicUsize>,
}

impl Rig {
  async fn start(name: &str) -> Self {
    let server = FakeServer::new();
    let api = server.add_user(name);
    let user = api.user_id();
    let (clock, jump) = TokioClock::new();
    let client = PendingEnrollment::new()
      .complete(
        api,
        Arc::new(MemoryStore::new()),
        Box::new(clock),
        settings(),
        options(PASSPHRASE),
      )
      .await
      .unwrap();
    let changes = Arc::new(AtomicUsize::new(0));
    let told_connected = Arc::new(AtomicUsize::new(0));
    let status = ConnectionStatus::new();
    let (counter, connected_counter, told_status) = (changes.clone(), told_connected.clone(), status.clone());
    let (mut runner, handle) = SyncRunner::new(
      client,
      RunnerSettings::default(),
      Box::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
        if is_connected(told_status.get()) {
          connected_counter.fetch_add(1, Ordering::SeqCst);
        }
      }),
    );
    runner.share_connection_status(status.clone());
    let network = NetworkChanges::new();
    runner.watch_network(&network);
    Self {
      server,
      user,
      network,
      status,
      jump,
      changes,
      told_connected,
      handle,
      runner,
    }
  }

  /// Runs the runner while `body` steers; stops it afterwards.
  async fn drive<F, Fut>(self, body: F)
  where
    F: FnOnce(Steer) -> Fut,
    Fut: Future<Output = ()>,
  {
    let steer = Steer {
      server: self.server,
      user: self.user,
      network: self.network,
      status: self.status,
      jump: self.jump,
      changes: self.changes,
      told_connected: self.told_connected,
    };
    let handle = self.handle;
    let test = async move {
      body(steer).await;
      assert!(handle.send(RunnerCommand::Stop));
    };
    tokio::join!(self.runner.run(), test);
  }
}

impl Steer {
  /// Waits until the state matches, at most `limit`.
  async fn wait_for(&self, matches: impl Fn(ConnectionState) -> bool, limit: Duration) {
    let started = Instant::now();
    while !matches(self.status.get()) {
      assert!(
        started.elapsed() <= limit,
        "still {:?} after {limit:?}",
        self.status.get()
      );
      tokio::time::sleep(POLL).await;
    }
  }
}

impl Steer {
  /// Checks the state matches throughout `duration`.
  async fn stay(&self, matches: impl Fn(ConnectionState) -> bool, duration: Duration) {
    let started = Instant::now();
    while started.elapsed() < duration {
      assert!(
        matches(self.status.get()),
        "{:?} after {:?}",
        self.status.get(),
        started.elapsed()
      );
      tokio::time::sleep(POLL).await;
    }
  }

  /// Waits until the `count`th gateway connection is up, at most `limit`.
  async fn wait_for_new_connection(&self, count: u64, limit: Duration) {
    let started = Instant::now();
    while self.server.gateway_connect_count() < count || !is_connected(self.status.get()) {
      assert!(
        started.elapsed() <= limit,
        "still {:?} after {limit:?}",
        self.status.get()
      );
      tokio::time::sleep(POLL).await;
    }
  }
}

fn is_connected(state: ConnectionState) -> bool {
  state == ConnectionState::Connected
}

fn is_slow(state: ConnectionState) -> bool {
  state == ConnectionState::Slow
}

fn is_connecting(state: ConnectionState) -> bool {
  state == ConnectionState::Connecting
}

fn is_offline(state: ConnectionState) -> bool {
  matches!(state, ConnectionState::Offline { .. })
}
