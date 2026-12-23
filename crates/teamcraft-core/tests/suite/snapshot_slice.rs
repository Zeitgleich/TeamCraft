//! The snapshot's read of every entry, a slice at a time (docs/unread-model.md §5, step 11): on a
//! workspace of many spaces and 600 conversations it ends with what a read in one go shows, a write
//! between two slices shows in the answer, changes that keep coming can't hold the answer back, a
//! restart begins again, and a conversation a view opens is read next, not after every other.
#![cfg(all(feature = "ui", feature = "sqlcipher"))]
#![allow(clippy::unwrap_used)]

use teamcraft_client_api::remote::{ChatSnapshot, SecuritySnapshot};
use teamcraft_core::chat_list_pass::SliceLimit;
use teamcraft_core::records;
use teamcraft_core::store::{LocalStore, SqlCipherStore, StoreChanges, Table, write_group};
use teamcraft_core::ui_backend::CoreChatBackend;
use teamcraft_core::ui_snapshot::{SnapshotCache, SnapshotRead};
use teamcraft_proto::{
  ChannelModeration, ConversationId, Id, JoinPolicy, Snowflake, SpaceId, SpaceResponse, SpaceRole, UserId,
  UserKind, UserSummary,
};

use crate::common::large_workspace::{AppStore, LargeWorkspace, Shape};

const SPACES: i64 = 12;
const CHANNELS_PER_SPACE: i64 = 25;
const PEOPLE: i64 = 200;
/// Entries a slice reads at most: the fixture's clock stands still, so the count ends a slice.
const ENTRIES_PER_SLICE: usize = 16;
const LIMIT: SliceLimit = SliceLimit {
  max_ms: i64::MAX,
  max_entries: ENTRIES_PER_SLICE,
};
const FIRST_SPACE: i64 = 70_000;
const FIRST_CHANNEL: i64 = 80_000;
const FIRST_PERSON: i64 = 90_000;

type Store = AppStore<SqlCipherStore>;

#[tokio::test]
async fn a_sliced_read_of_many_spaces_shows_what_a_whole_read_shows() {
  let fixture = Fixture::build("many-spaces").await;
  let mut cache = SnapshotCache::new(1);

  let slices = fixture.read_sliced(&mut cache);

  let snapshot = fixture.snapshot(&mut cache);
  assert_eq!(snapshot.spaces.len(), SPACES as usize);
  assert_eq!(snapshot.conversations.len(), fixture.conversations());
  // The beginning, the entries a slice at a time, the people a slice at a time.
  let entries = fixture.conversations().div_ceil(ENTRIES_PER_SLICE);
  assert!(
    slices > entries,
    "{slices} slices for {entries} slices of entries"
  );
  assert_eq!(snapshot, fixture.whole());
  assert!(!cache.is_reading());
}

#[tokio::test]
async fn a_write_between_two_slices_shows_in_the_answer() {
  let fixture = Fixture::build("write-between").await;
  let longest = fixture.workspace.longest;
  let before = unread_of(&fixture.whole(), longest);
  let mut cache = SnapshotCache::new(1);

  let mut is_written = false;
  while cache.advance(&fixture.backend, fixture.store.take_changes(), None, LIMIT) == SnapshotRead::More {
    // Once the longest's entry is read: a sync writes a new message into it.
    if !is_written && cache.is_reading() && !cache.is_entry_pending(longest) {
      // The next row after the seeded ones is the user's own; the one after it the peer's.
      let row = fixture
        .workspace
        .later_row(0, fixture.workspace.shape.rows_of(0) + 1);
      write_group(fixture.store.as_ref(), || fixture.store.upsert_message(&row)).unwrap();
      is_written = true;
    }
  }
  assert!(is_written);

  let snapshot = fixture.snapshot(&mut cache);
  assert_eq!(unread_of(&snapshot, longest), before + 1);
  assert_eq!(snapshot, fixture.whole());
}

#[tokio::test]
async fn changes_that_keep_coming_dont_hold_the_answer_back() {
  let fixture = Fixture::build("keep-coming").await;
  let mut cache = SnapshotCache::new(1);
  let mut calls = 0;
  let mut ready = false;
  // Every slice is followed by a change of everything (a draft kept in the account data, a
  // space renamed): the read under way still ends and answers.
  while calls < 10_000 {
    calls += 1;
    let changes = fixture.store.take_changes();
    if cache.advance(&fixture.backend, changes, None, LIMIT) == SnapshotRead::Ready {
      ready = true;
      break;
    }
    fixture.rename_space(calls);
  }
  assert!(ready, "no answer after {calls} slices");
  let answered = fixture.snapshot_after_advance(&mut cache);
  assert_eq!(answered.conversations.len(), fixture.conversations());
  // The next ask reads again and shows the last name.
  fixture.read_sliced(&mut cache);
  assert_eq!(fixture.snapshot(&mut cache), fixture.whole());
}

#[tokio::test]
async fn a_restart_in_the_middle_of_the_read_begins_it_again() {
  let fixture = Fixture::build("restart").await;
  let mut cache = SnapshotCache::new(1);
  for _ in 0..5 {
    let changes = fixture.store.take_changes();
    assert_eq!(
      cache.advance(&fixture.backend, changes, None, LIMIT),
      SnapshotRead::More
    );
  }
  drop(cache);

  // The process ends: the read kept nothing, and the next start reads again from the beginning.
  let store = fixture.workspace.open();
  let backend = fixture.workspace.backend(&store);
  let mut restarted = SnapshotCache::new(2);
  let mut slices = 0;
  while restarted.advance(&backend, store.take_changes(), None, LIMIT) == SnapshotRead::More {
    slices += 1;
  }
  assert!(slices > fixture.conversations().div_ceil(ENTRIES_PER_SLICE));
  let snapshot = restarted.snapshot(&backend, StoreChanges::default(), security);
  assert_eq!(snapshot, fixture.whole());
}

#[tokio::test]
async fn a_conversation_a_view_opens_is_read_next() {
  let fixture = Fixture::build("opened").await;
  let mut cache = SnapshotCache::new(1);
  // The beginning and a first slice of entries.
  for _ in 0..2 {
    let changes = fixture.store.take_changes();
    cache.advance(&fixture.backend, changes, None, LIMIT);
  }
  // A notification opens a conversation that comes last in the list (a DM after every channel).
  let opened = *fixture.workspace.conversations.last().unwrap();
  assert!(cache.is_entry_pending(opened));

  cache.advance(&fixture.backend, StoreChanges::default(), Some(opened), LIMIT);

  assert!(!cache.is_entry_pending(opened), "read in the next slice");
  assert!(cache.is_reading(), "not after every other entry");
}

/// Issue #2530: a full sync wrote every conversation, and one answer read all their entries again in
/// one job of the read thread (2 s on a phone in the background), with every read behind it.
#[tokio::test]
async fn many_changed_entries_are_read_a_slice_at_a_time_before_the_answer() {
  let fixture = Fixture::build("many-changed").await;
  let mut cache = SnapshotCache::new(1);
  fixture.snapshot(&mut cache);
  let changed = 3 * ENTRIES_PER_SLICE as i64;
  for conversation in 0..changed {
    fixture.receive(conversation, 1);
  }

  let mut slices = 0;
  let mut is_written = false;
  while cache.advance(&fixture.backend, fixture.store.take_changes(), None, LIMIT) == SnapshotRead::More {
    slices += 1;
    if !is_written {
      // Read ahead or not yet: each entry is out of date now, and the answer shows the new one.
      for conversation in [0, changed - 1] {
        fixture.receive(conversation, 3);
      }
      is_written = true;
    }
  }

  assert_eq!(slices, 2, "the last slice says ready");
  assert_eq!(fixture.snapshot_after_advance(&mut cache), fixture.whole());
}

#[tokio::test]
async fn a_few_changed_entries_are_the_answers() {
  let fixture = Fixture::build("few-changed").await;
  let mut cache = SnapshotCache::new(1);
  fixture.snapshot(&mut cache);
  for conversation in 0..3 {
    fixture.receive(conversation, 1);
  }

  assert_eq!(fixture.read_sliced(&mut cache), 0, "nothing ahead of the answer");
  assert_eq!(fixture.snapshot_after_advance(&mut cache), fixture.whole());
}

#[tokio::test]
async fn messages_that_keep_coming_dont_hold_the_answer_of_changed_entries_back() {
  let fixture = Fixture::build("keep-writing").await;
  let mut cache = SnapshotCache::new(1);
  fixture.snapshot(&mut cache);
  let changed = 3 * ENTRIES_PER_SLICE as i64;
  let write_all = |nth: i64| {
    for conversation in 0..changed {
      fixture.receive(conversation, nth);
    }
  };
  write_all(1);
  let mut slices = 0;
  while cache.advance(&fixture.backend, fixture.store.take_changes(), None, LIMIT) == SnapshotRead::More {
    slices += 1;
    assert!(slices < 10, "each entry is read ahead once");
    write_all(1 + 2 * slices);
  }
  assert_eq!(fixture.snapshot_after_advance(&mut cache), fixture.whole());
}

/// The large workspace's DMs, with spaces of channels and people added.
struct Fixture {
  workspace: LargeWorkspace<SqlCipherStore>,
  store: Store,
  backend: CoreChatBackend<Store>,
}

impl Fixture {
  async fn build(name: &str) -> Self {
    let workspace =
      LargeWorkspace::<SqlCipherStore>::build(Shape::TEST, &format!("snapshot-slice-{name}")).await;
    let store = workspace.open();
    write_group(store.as_ref(), || {
      for space in 0..SPACES {
        let space_id: SpaceId = id(FIRST_SPACE + space);
        records::put_json(
          store.as_ref(),
          Table::Spaces,
          &space_id.to_string(),
          &space_record(space_id, 0),
        )?;
        for channel in 0..CHANNELS_PER_SPACE {
          let conversation: ConversationId = id(FIRST_CHANNEL + space * CHANNELS_PER_SPACE + channel);
          records::put_json(
            store.as_ref(),
            Table::Conversations,
            &conversation.to_string(),
            &channel_record(conversation, space_id),
          )?;
        }
      }
      for person in 0..PEOPLE {
        let user: UserId = id(FIRST_PERSON + person);
        records::put_json(
          store.as_ref(),
          Table::Users,
          &user.to_string(),
          &person_record(user),
        )?;
      }
      Ok::<_, teamcraft_core::CoreError>(())
    })
    .unwrap();
    drop(store.take_changes());
    let backend = workspace.backend(&store);
    Self {
      workspace,
      store,
      backend,
    }
  }

  /// The `nth` message after the seeded ones comes into the conversation at `index`.
  fn receive(&self, index: i64, nth: i64) {
    let shape = self.workspace.shape;
    let row = self.workspace.later_row(index, shape.rows_of(index) + nth);
    write_group(self.store.as_ref(), || self.store.upsert_message(&row)).unwrap();
  }

  /// The conversations the snapshot lists: the fixture's DMs and the channels.
  fn conversations(&self) -> usize {
    self.workspace.conversations.len() + usize::try_from(SPACES * CHANNELS_PER_SPACE).unwrap()
  }

  /// Advances `cache` to the end of its read; returns how many slices it took.
  fn read_sliced(&self, cache: &mut SnapshotCache) -> usize {
    let mut slices = 0;
    while cache.advance(&self.backend, self.store.take_changes(), None, LIMIT) == SnapshotRead::More {
      slices += 1;
    }
    slices
  }

  /// The answer of a sliced host after [`SnapshotCache::advance`] said ready.
  fn snapshot_after_advance(&self, cache: &mut SnapshotCache) -> ChatSnapshot {
    cache.snapshot(&self.backend, StoreChanges::default(), security)
  }

  fn snapshot(&self, cache: &mut SnapshotCache) -> ChatSnapshot {
    cache.snapshot(&self.backend, self.store.take_changes(), security)
  }

  /// A read of every entry in one go, on the store as it is, by a cache of its own.
  fn whole(&self) -> ChatSnapshot {
    let store = self.workspace.open();
    let backend = self.workspace.backend(&store);
    SnapshotCache::new(99).snapshot(&backend, StoreChanges::default(), security)
  }

  fn rename_space(&self, version: usize) {
    let space: SpaceId = id(FIRST_SPACE);
    write_group(self.store.as_ref(), || {
      records::put_json(
        self.store.as_ref(),
        Table::Spaces,
        &space.to_string(),
        &space_record(space, version),
      )
    })
    .unwrap();
  }
}

fn unread_of(snapshot: &ChatSnapshot, conversation: ConversationId) -> u32 {
  snapshot
    .conversations
    .iter()
    .find(|entry| entry.id == conversation)
    .unwrap()
    .unread_count
}

fn security() -> Option<SecuritySnapshot> {
  Some(SecuritySnapshot::default())
}

fn space_record(space: SpaceId, version: usize) -> SpaceResponse {
  SpaceResponse {
    id: space,
    name: format!("Project {space} v{version}"),
    maybe_icon: None,
    maybe_color: None,
    maybe_description: None,
    maybe_image: None,
    join_policy: JoinPolicy::InviteOnly,
    is_archived: false,
    maybe_brand_id: None,
    maybe_my_role: Some(SpaceRole::Member),
    maybe_my_notifications: None,
    member_count: 40,
    can_add_members: false,
    can_invite_guests: false,
    can_manage_space: false,
    can_delete_space: false,
    deleted_channel_count: 0,
    can_create_channels: true,
  }
}

fn channel_record(conversation: ConversationId, space: SpaceId) -> serde_json::Value {
  let record = serde_json::json!({
    "id": conversation,
    "space_id": space,
    "kind": "channel",
    "name": format!("channel-{conversation}"),
    "visibility": "public",
    "history_policy": "from_join",
    "is_archived": false,
    "moderation": ChannelModeration::default(),
    "contains_guests": false,
    "my_membership": { "role": "member", "notification_level": "all", "is_favorite": false },
  });
  // A record the app can't decode would be skipped when read.
  serde_json::from_value::<teamcraft_proto::ConversationResponse>(record.clone()).unwrap();
  record
}

fn person_record(user: UserId) -> UserSummary {
  let mut summary: UserSummary = serde_json::from_value(serde_json::json!({
    "id": user,
    "display_name": format!("Person {user}"),
    "kind": "member",
    "is_deactivated": false,
  }))
  .unwrap();
  summary.kind = UserKind::Member;
  summary
}

fn id<T: Id>(raw: i64) -> T {
  T::from_snowflake(Snowflake::new(raw).unwrap())
}
