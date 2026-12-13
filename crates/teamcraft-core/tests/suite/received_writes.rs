//! What a received message costs the disk on SQLCipher (issue #2610): the commits and the bytes of
//! the write-ahead log per message, received live (one at a time) and in a burst (frames that wait
//! on the connection together). The store is the apps' (tracked, with its message cache), and the
//! client hands it the unread rules as the apps' does, so the row flags and the summary are kept.
#![cfg(feature = "sqlcipher")]
#![allow(clippy::unwrap_used)]

use std::path::PathBuf;
use std::sync::Arc;

use teamcraft_core::Client;
use teamcraft_core::PendingEnrollment;
use teamcraft_core::api::fake::{FakeGateway, FakeServer, FakeServerApi};
use teamcraft_core::store::{
  DEFAULT_MESSAGE_CACHE_BYTES, LogVolume, SqlCipherStore, StaticKeySource, TrackedStore,
};
use teamcraft_crypto::secret::SymmetricKey;
use teamcraft_proto::ConversationId;

use crate::common::{PASSPHRASE, Peer, clock, options, settings};

/// Messages received in each measurement.
const MESSAGES: u64 = 40;

type DiskClient = Client<FakeServerApi, Arc<TrackedStore<Arc<SqlCipherStore>>>>;

#[tokio::test]
async fn a_received_message_costs_the_disk_little() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let mut bob = Receiver::enroll(&server, "Bob").await;
  let channel = alice
    .client
    .create_channel(alice.space().await, "general")
    .await
    .unwrap();
  alice
    .client
    .add_member(channel, bob.client.user_id())
    .await
    .unwrap();
  bob.settle(&mut alice).await;
  // The first message of a conversation decides more than the next ones (its summary, its head).
  send(&mut alice, channel, 0..1).await;
  bob.settle(&mut alice).await;

  let before = bob.volume();
  for n in 1..=MESSAGES {
    send(&mut alice, channel, n..n + 1).await;
    bob.settle(&mut alice).await;
  }
  let live = Cost::per_message(before, bob.volume(), bob.page_bytes());

  let before = bob.volume();
  send(&mut alice, channel, MESSAGES + 1..2 * MESSAGES + 1).await;
  bob.settle(&mut alice).await;
  let burst = Cost::per_message(before, bob.volume(), bob.page_bytes());

  println!("received live:  {live}");
  println!("received burst: {burst}");
  // Before #2610: 5 commits and about 62 KiB of log for each message, live or in a burst.
  assert!(live.commits <= 1.0, "one group per message: {live}");
  assert!(live.bytes <= 52.0 * 1024.0, "{live}");
  assert!(burst.commits <= 0.1, "a burst shares its groups: {burst}");
  assert!(burst.bytes <= 8.0 * 1024.0, "{burst}");
  assert_eq!(
    bob.texts(channel),
    usize::try_from(2 * MESSAGES + 1).unwrap(),
    "every message stored once"
  );
}

/// Issue #2609: every push ends in the engine's `stop()`. A wake that only received a message
/// freed nothing secret, so it asks for no truncation of the log (which wrote back every page
/// since the last one and synced twice); before, each did. Prints what the process wrote to the
/// disk per wake both ways, where the OS counts it.
#[tokio::test]
async fn a_push_wake_that_only_received_a_message_skips_the_purge() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let mut bob = Receiver::enroll(&server, "Bob").await;
  let channel = alice
    .client
    .create_channel(alice.space().await, "general")
    .await
    .unwrap();
  alice
    .client
    .add_member(channel, bob.client.user_id())
    .await
    .unwrap();
  bob.settle(&mut alice).await;
  send(&mut alice, channel, 0..1).await;
  bob.settle(&mut alice).await;
  bob.stop(Stop::Always);

  let mut next = 1;
  let mut wakes = |stop: Stop| {
    let numbers = next..next + WAKES;
    next += WAKES;
    (numbers, stop)
  };
  let (numbers, stop) = wakes(Stop::Always);
  let always = bob.wakes(&mut alice, channel, numbers, stop).await;
  let (numbers, stop) = wakes(Stop::IfPending);
  let if_pending = bob.wakes(&mut alice, channel, numbers, stop).await;
  println!("push wake, purge always (before #2609): {always}");
  println!("push wake, purge if pending:            {if_pending}");
  assert_eq!(if_pending.purges, 0, "no wake freed a secret: {if_pending}");
  assert_eq!(always.purges, WAKES, "{always}");
}

/// Push wakes measured in [`a_push_wake_that_only_received_a_message_skips_the_purge`].
const WAKES: u64 = 20;

/// How a push wake ends.
#[derive(Clone, Copy)]
enum Stop {
  /// As before #2609: a purge every time.
  Always,
  /// As `stop()` does now.
  IfPending,
}

/// What the push wakes cost the disk.
struct Wakes {
  purges: u64,
  /// Bytes the process wrote, per wake ([`written_bytes`]); `None` where the OS doesn't count them.
  maybe_bytes: Option<f64>,
}

impl std::fmt::Display for Wakes {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "{} purges in {WAKES} wakes", self.purges)?;
    match self.maybe_bytes {
      Some(bytes) => write!(f, ", {:.1} KiB written per wake", bytes / 1024.0),
      None => Ok(()),
    }
  }
}

/// The disk cost per received message.
struct Cost {
  commits: f64,
  bytes: f64,
}

impl Cost {
  fn per_message(before: LogVolume, after: LogVolume, page_bytes: u64) -> Self {
    let commits = after.commits - before.commits;
    // A frame of the log is the page and a 24-byte header.
    let bytes = (after.pages - before.pages) * (page_bytes + 24);
    #[allow(clippy::cast_precision_loss)]
    Self {
      commits: commits as f64 / MESSAGES as f64,
      bytes: bytes as f64 / MESSAGES as f64,
    }
  }
}

impl std::fmt::Display for Cost {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(
      f,
      "{:.2} commits, {:.1} KiB of log per message",
      self.commits,
      self.bytes / 1024.0
    )
  }
}

/// Bob, on a SQLCipher store on disk as the apps open it.
struct Receiver {
  client: DiskClient,
  gateway: FakeGateway,
  store: Arc<SqlCipherStore>,
  directory: PathBuf,
}

impl Receiver {
  async fn enroll(server: &FakeServer, name: &str) -> Self {
    let directory = std::env::temp_dir().join(format!(
      "teamcraft-received-writes-{}",
      rand_core::RngCore::next_u64(&mut rand_core::OsRng)
    ));
    std::fs::create_dir_all(&directory).unwrap();
    let key = StaticKeySource::new(SymmetricKey::generate(&mut rand_core::OsRng));
    let store = Arc::new(SqlCipherStore::open(&directory.join("store.db"), &key).unwrap());
    let tracked = Arc::new(TrackedStore::with_message_cache(
      store.clone(),
      DEFAULT_MESSAGE_CACHE_BYTES,
    ));
    let mut client = PendingEnrollment::new()
      .complete(
        server.add_user(name),
        tracked,
        clock(),
        settings(),
        options(PASSPHRASE),
      )
      .await
      .unwrap();
    let (gateway, _) = client.connect_gateway().await.unwrap();
    Self {
      client,
      gateway,
      store,
      directory,
    }
  }

  /// Both process their frames until neither receives anything new.
  async fn settle(&mut self, other: &mut Peer) {
    for _ in 0..50 {
      let handled = self.client.pump(&mut self.gateway).await.unwrap()
        + other.client.pump(&mut other.gateway).await.unwrap();
      if handled == 0 {
        return;
      }
    }
    panic!("clients did not settle");
  }

  /// One message per wake, each received and then stopped as `stop`.
  async fn wakes(
    &mut self,
    alice: &mut Peer,
    channel: ConversationId,
    numbers: std::ops::Range<u64>,
    stop: Stop,
  ) -> Wakes {
    let before = written_bytes();
    let mut purges = 0;
    for n in numbers {
      send(alice, channel, n..n + 1).await;
      self.settle(alice).await;
      purges += u64::from(self.stop(stop));
    }
    #[allow(clippy::cast_precision_loss)]
    let maybe_bytes = before
      .zip(written_bytes())
      .map(|(before, after)| (after - before) as f64 / WAKES as f64);
    Wakes { purges, maybe_bytes }
  }

  /// What the engine's `stop()` does with the store; whether it purged.
  fn stop(&self, stop: Stop) -> bool {
    use teamcraft_core::store::LocalStore;
    let has_purged = match stop {
      Stop::Always => {
        self.store.purge_freed().unwrap();
        true
      },
      Stop::IfPending => self.store.purge_freed_if_pending().unwrap(),
    };
    assert!(self.store.wait_for_purge(std::time::Duration::from_secs(10)));
    has_purged
  }

  fn volume(&self) -> LogVolume {
    self.store.log_volume().unwrap().0
  }

  fn page_bytes(&self) -> u64 {
    self.store.log_volume().unwrap().1
  }

  fn texts(&self, conversation: ConversationId) -> usize {
    use teamcraft_core::store::{LocalStore, MessageContent, MessageFilter};
    self
      .store
      .messages(conversation, MessageFilter::TopLevel)
      .unwrap()
      .iter()
      .filter(|message| matches!(message.content, MessageContent::Text { .. }))
      .count()
  }
}

impl Drop for Receiver {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.directory);
  }
}

async fn send(alice: &mut Peer, channel: ConversationId, numbers: std::ops::Range<u64>) {
  for n in numbers {
    alice
      .client
      .send_text(channel, None, &format!("message {n}"))
      .await
      .unwrap();
  }
}

/// What this process wrote to files so far (Linux: `/proc/self/io`, `wchar`: what it handed to
/// `write`, so also on a temporary directory in memory). The log's frames and the purge's
/// write-back of the database pages; the purge's two syncs come on top on a real disk.
fn written_bytes() -> Option<u64> {
  let io = std::fs::read_to_string("/proc/self/io").ok()?;
  io.lines()
    .find_map(|line| line.strip_prefix("wchar: "))?
    .trim()
    .parse()
    .ok()
}
