//! The store as one thread of the app sees it (issue #1476). The engine reads and writes through the
//! writing connection. A read thread reads through a connection of its own, which doesn't wait for
//! the engine's groups of writes, and writes through the writer's: the writer's caches stay valid,
//! and once the write committed the read connection takes a new snapshot, so the thread reads what
//! it wrote. Inside the thread's own group of writes its reads go to the writer, which holds them.
//!
//! The same for both SQLite stores ([`LaneConnection`]): the sealed store the phones run today and
//! the SQLCipher store they move to (docs/unread-model.md §9).

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use teamcraft_proto::{ClientMessageId, ConversationId, MessageId, ThreadId, UserId};

use super::lane_call::Call;
use super::{
  Attached, AttachedRange, ClassifySlice, FeedSide, FeedVersion, LocalStore, MessageEdge, MessageFilter,
  MessageOrder, MessageSlot, ReadThrough, RowClassifier, RulesRevision, StoreError, StoredMessage, Table,
  UnreadStart, UnreadSummary, UnreadTally, UserLink, WordProbe, WriteTally, Written,
};
use crate::push_preview::ShownMessage;

/// A thread's view of a SQLite store: the writer alone, or a reader beside it.
pub struct LaneStore<S> {
  writer: Arc<S>,
  maybe_reader: Option<Arc<S>>,
  /// Depth of this lane's groups of writes; inside one, reads go to the writer.
  writing: Arc<AtomicU32>,
  /// A lane that must not write ([`Self::read_only`]).
  is_read_only: bool,
}

/// A connection a lane reads or writes through: the writing connection of a SQLite store, or one
/// opened beside it that only reads (`open_reader`).
pub trait LaneConnection: LocalStore {
  /// A reader catches up with the writer: inside a group of reads it takes a new snapshot, and
  /// either way what it keeps follows the commits since its last look. What this thread wrote
  /// through the writer is seen from here on.
  fn renew_reads(&self);
}

impl<S> Clone for LaneStore<S> {
  fn clone(&self) -> Self {
    Self {
      writer: Arc::clone(&self.writer),
      maybe_reader: self.maybe_reader.clone(),
      writing: Arc::clone(&self.writing),
      is_read_only: self.is_read_only,
    }
  }
}

impl<S: LaneConnection> LaneStore<S> {
  /// The writing connection alone: the engine, and every thread of a process that opens no reader.
  pub fn writer(writer: Arc<S>) -> Self {
    Self {
      writer,
      maybe_reader: None,
      writing: Arc::default(),
      is_read_only: false,
    }
  }

  /// Reads through `reader` (`open_reader` of the store) and writes through `writer`.
  pub fn reader(writer: Arc<S>, reader: Arc<S>) -> Self {
    Self {
      writer,
      maybe_reader: Some(reader),
      writing: Arc::default(),
      is_read_only: false,
    }
  }

  /// [`Self::reader`] for a thread that never writes (the app's read threads, issues #1962 and
  /// #2225). A write there waits for the writer's lock and the log purge's hold on writes, and
  /// every read queued on the thread waits with it; it is a bug, caught in debug builds and logged
  /// in release builds.
  pub fn read_only(writer: Arc<S>, reader: Arc<S>) -> Self {
    Self {
      is_read_only: true,
      ..Self::reader(writer, reader)
    }
  }

  /// The connection reads go to now, for the call `name`.
  fn reading(&self, name: &'static str) -> Call<'_, S> {
    match &self.maybe_reader {
      Some(reader) if self.writing.load(Ordering::Acquire) == 0 => Call::on(reader, name),
      _ => self.writing_connection(name),
    }
  }

  /// The writing connection, for the call `name`.
  fn writing_connection(&self, name: &'static str) -> Call<'_, S> {
    Call::on_shared(&self.writer, name)
  }

  /// After a write outside a group: the reader sees it from here on.
  fn wrote(&self) {
    if self.writing.load(Ordering::Acquire) == 0
      && let Some(reader) = &self.maybe_reader
    {
      reader.renew_reads();
    }
  }

  fn write<T>(
    &self,
    name: &'static str,
    write: impl FnOnce(&S) -> Result<T, StoreError>,
  ) -> Result<T, StoreError> {
    self.check_may_write();
    let result = write(&self.writing_connection(name));
    self.wrote();
    result
  }

  /// A read-only lane that writes is a bug: loud in debug builds, a warning in release builds,
  /// where the write still happens rather than losing what it keeps.
  fn check_may_write(&self) {
    if self.is_read_only {
      // The panic log names only this line (issue #2391): debug builds name the writer too.
      #[cfg(debug_assertions)]
      tracing::error!(
        backtrace = %std::backtrace::Backtrace::force_capture(),
        "a read-only lane wrote to the store"
      );
      debug_assert!(false, "a read-only lane wrote to the store");
      tracing::warn!("a read-only lane wrote to the store");
    }
  }
}

impl<S: LaneConnection> LocalStore for LaneStore<S> {
  fn get(&self, table: Table, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
    self.reading("store.get").get(table, key)
  }

  fn put(&self, table: Table, key: &str, value: &[u8]) -> Result<(), StoreError> {
    self.write("store.put", |writer| writer.put(table, key, value))
  }

  fn delete(&self, table: Table, key: &str) -> Result<(), StoreError> {
    self.write("store.delete", |writer| writer.delete(table, key))
  }

  fn list(&self, table: Table) -> Result<Vec<(String, Vec<u8>)>, StoreError> {
    self.reading("store.list").list(table)
  }

  fn list_prefix(&self, table: Table, prefix: &str) -> Result<Vec<(String, Vec<u8>)>, StoreError> {
    self.reading("store.list_prefix").list_prefix(table, prefix)
  }

  fn upsert_message(&self, message: &StoredMessage) -> Result<(), StoreError> {
    self.write("store.upsert_message", |writer| writer.upsert_message(message))
  }

  fn message(
    &self,
    conversation: ConversationId,
    client_message_id: ClientMessageId,
  ) -> Result<Option<StoredMessage>, StoreError> {
    self
      .reading("store.message")
      .message(conversation, client_message_id)
  }

  fn messages(
    &self,
    conversation: ConversationId,
    filter: MessageFilter,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    self.reading("store.messages").messages(conversation, filter)
  }

  fn message_by_server_id(
    &self,
    conversation: ConversationId,
    server_id: MessageId,
  ) -> Result<Option<StoredMessage>, StoreError> {
    self
      .reading("store.message_by_server_id")
      .message_by_server_id(conversation, server_id)
  }

  fn shown_message_by_server_id(
    &self,
    conversation: ConversationId,
    server_id: MessageId,
  ) -> Result<Option<ShownMessage>, StoreError> {
    self
      .reading("store.shown_message_by_server_id")
      .shown_message_by_server_id(conversation, server_id)
  }

  fn visit_messages(
    &self,
    conversation: ConversationId,
    filter: MessageFilter,
    visit: &mut dyn FnMut(&StoredMessage),
  ) -> Result<(), StoreError> {
    self
      .reading("store.visit_messages")
      .visit_messages(conversation, filter, visit)
  }

  fn with_all_messages(
    &self,
    conversation: ConversationId,
    read: &mut dyn FnMut(&[StoredMessage]),
  ) -> Result<(), StoreError> {
    self
      .reading("store.with_all_messages")
      .with_all_messages(conversation, read)
  }

  fn messages_at(
    &self,
    conversation: ConversationId,
    slot: MessageSlot,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    self.reading("store.messages_at").messages_at(conversation, slot)
  }

  fn message_revision(&self, conversation: ConversationId) -> Option<u64> {
    self
      .reading("store.message_revision")
      .message_revision(conversation)
  }

  fn feed_version(&self, conversation: ConversationId) -> Result<Option<FeedVersion>, StoreError> {
    self.reading("store.feed_version").feed_version(conversation)
  }

  fn written_cursor(&self) -> Option<u64> {
    self.reading("store.written_cursor").written_cursor()
  }

  fn is_awaited(&self) -> bool {
    self.writer.is_awaited()
  }

  fn snapshot_commit(&self) -> Option<u64> {
    self.maybe_reader.as_ref()?.snapshot_commit()
  }

  fn last_commit(&self) -> Option<u64> {
    self.writer.last_commit()
  }

  fn renew_snapshot(&self) {
    if let Some(reader) = &self.maybe_reader {
      reader.renew_reads();
    }
  }

  /// A reader's group of reads stays on the reader also while the thread writes: its reads go to
  /// the writer meanwhile, and the snapshot is taken again after the writes.
  fn begin_reads(&self) -> Result<(), StoreError> {
    match &self.maybe_reader {
      Some(reader) => reader.begin_reads(),
      None => self.writing_connection("store.begin_reads").begin_reads(),
    }
  }

  fn end_reads(&self) {
    match &self.maybe_reader {
      Some(reader) => reader.end_reads(),
      None => self.writer.end_reads(),
    }
  }

  fn written_since(&self, conversation: ConversationId, cursor: u64) -> Option<Vec<Written>> {
    self
      .reading("store.written_since")
      .written_since(conversation, cursor)
  }

  fn edge_server_id(
    &self,
    conversation: ConversationId,
    edge: MessageEdge,
  ) -> Result<Option<MessageId>, StoreError> {
    self
      .reading("store.edge_server_id")
      .edge_server_id(conversation, edge)
  }

  fn read_through(&self, conversation: ConversationId) -> Result<ReadThrough, StoreError> {
    self.reading("store.read_through").read_through(conversation)
  }

  fn attached_messages(
    &self,
    conversation: ConversationId,
    kind: Attached,
    range: AttachedRange,
    limit: usize,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    self
      .reading("store.attached_messages")
      .attached_messages(conversation, kind, range, limit)
  }

  fn attachments_cursor(&self) -> Option<u64> {
    self.reading("store.attachments_cursor").attachments_cursor()
  }

  fn indexes_feed(&self) -> bool {
    self.reading("store.indexes_feed").indexes_feed()
  }

  fn keeps_row_flags(&self) -> bool {
    self.writer.keeps_row_flags()
  }

  /// The writer decides the rows it writes by the rules, and a reader counts by them where the
  /// flags don't cover a range.
  fn set_row_classifier(&self, classifier: Arc<dyn RowClassifier>) -> Result<(), StoreError> {
    if let Some(reader) = &self.maybe_reader {
      reader.set_row_classifier(Arc::clone(&classifier))?;
    }
    if self.is_read_only {
      return Ok(());
    }
    self.write("store.set_row_classifier", |writer| {
      writer.set_row_classifier(classifier)
    })
  }

  fn next_unclassified(&self) -> Result<Option<ConversationId>, StoreError> {
    self.reading("store.next_unclassified").next_unclassified()
  }

  fn classify_rows(
    &self,
    conversation: ConversationId,
    start: UnreadStart,
    maybe_resume: Option<MessageOrder>,
    max_rows: usize,
  ) -> Result<ClassifySlice, StoreError> {
    self.write("store.classify_rows", |writer| {
      writer.classify_rows(conversation, start, maybe_resume, max_rows)
    })
  }

  fn unread_tally(
    &self,
    conversation: ConversationId,
    start: UnreadStart,
    classifier: &dyn RowClassifier,
  ) -> Result<UnreadTally, StoreError> {
    self
      .reading("store.unread_tally")
      .unread_tally(conversation, start, classifier)
  }

  fn first_unread(
    &self,
    conversation: ConversationId,
    start: UnreadStart,
    classifier: &dyn RowClassifier,
  ) -> Result<Option<MessageOrder>, StoreError> {
    self
      .reading("store.first_unread")
      .first_unread(conversation, start, classifier)
  }

  /// The writer's: it is the one that would write.
  fn row_rules_differ(&self, revision: RulesRevision) -> Result<bool, StoreError> {
    self
      .writing_connection("store.row_rules_differ")
      .row_rules_differ(revision)
  }

  fn keeps_summary(&self) -> bool {
    self.writer.keeps_summary()
  }

  fn unread_summary(&self, conversation: ConversationId) -> Result<Option<UnreadSummary>, StoreError> {
    self.reading("store.unread_summary").unread_summary(conversation)
  }

  fn next_unsummarized(&self) -> Result<Option<ConversationId>, StoreError> {
    self.reading("store.next_unsummarized").next_unsummarized()
  }

  fn rebuild_summary(&self, conversation: ConversationId) -> Result<(), StoreError> {
    self.write("store.rebuild_summary", |writer| {
      writer.rebuild_summary(conversation)
    })
  }

  fn set_import_account(&self, maybe_importer: Option<UserId>) -> Result<bool, StoreError> {
    self.write("store.set_import_account", |writer| {
      writer.set_import_account(maybe_importer)
    })
  }

  fn next_import_undecided(&self) -> Result<Option<ConversationId>, StoreError> {
    self
      .reading("store.next_import_undecided")
      .next_import_undecided()
  }

  fn decide_import_rows(&self, conversation: ConversationId) -> Result<(), StoreError> {
    self.write("store.decide_import_rows", |writer| {
      writer.decide_import_rows(conversation)
    })
  }

  fn feed_hides_imports(
    &self,
    conversation: ConversationId,
    maybe_importer: Option<UserId>,
  ) -> Result<bool, StoreError> {
    self
      .reading("store.feed_hides_imports")
      .feed_hides_imports(conversation, maybe_importer)
  }

  fn import_hidden_rows(&self, conversation: ConversationId) -> Result<Vec<ClientMessageId>, StoreError> {
    self
      .reading("store.import_hidden_rows")
      .import_hidden_rows(conversation)
  }

  fn feed_len(&self, conversation: ConversationId) -> Result<usize, StoreError> {
    self.reading("store.feed_len").feed_len(conversation)
  }

  fn feed_rows(
    &self,
    conversation: ConversationId,
    start: usize,
    len: usize,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    self
      .reading("store.feed_rows")
      .feed_rows(conversation, start, len)
  }

  fn feed_ranks(
    &self,
    conversation: ConversationId,
    orders: &[MessageOrder],
  ) -> Result<Vec<usize>, StoreError> {
    self.reading("store.feed_ranks").feed_ranks(conversation, orders)
  }

  fn messages_from(
    &self,
    conversation: ConversationId,
    from: MessageOrder,
    len: usize,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    self
      .reading("store.messages_from")
      .messages_from(conversation, from, len)
  }

  fn feed_rows_beside(
    &self,
    conversation: ConversationId,
    anchor: MessageOrder,
    side: FeedSide,
    len: usize,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    self
      .reading("store.feed_rows_beside")
      .feed_rows_beside(conversation, anchor, side, len)
  }

  fn event_messages(&self, conversation: ConversationId) -> Result<Vec<StoredMessage>, StoreError> {
    self.reading("store.event_messages").event_messages(conversation)
  }

  fn newest_event(
    &self,
    conversation: ConversationId,
    is_wanted: &dyn Fn(&StoredMessage) -> bool,
  ) -> Result<Option<StoredMessage>, StoreError> {
    self
      .reading("store.newest_event")
      .newest_event(conversation, is_wanted)
  }

  fn pinned_messages(&self, conversation: ConversationId) -> Result<Vec<StoredMessage>, StoreError> {
    self
      .reading("store.pinned_messages")
      .pinned_messages(conversation)
  }

  fn controls_from(
    &self,
    conversation: ConversationId,
    from: MessageId,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    self
      .reading("store.controls_from")
      .controls_from(conversation, from)
  }

  fn user_messages(
    &self,
    conversation: ConversationId,
    user: UserId,
    link: UserLink,
    limit: usize,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    self
      .reading("store.user_messages")
      .user_messages(conversation, user, link, limit)
  }

  fn word_candidates(
    &self,
    conversation: ConversationId,
    probe: &WordProbe,
  ) -> Result<Option<Vec<StoredMessage>>, StoreError> {
    self
      .reading("store.word_candidates")
      .word_candidates(conversation, probe)
  }

  fn reactions_to(
    &self,
    conversation: ConversationId,
    targets: &[ClientMessageId],
  ) -> Result<Vec<StoredMessage>, StoreError> {
    self
      .reading("store.reactions_to")
      .reactions_to(conversation, targets)
  }

  fn reply_counts(
    &self,
    conversation: ConversationId,
    threads: &[ThreadId],
  ) -> Result<Vec<usize>, StoreError> {
    self
      .reading("store.reply_counts")
      .reply_counts(conversation, threads)
  }

  fn delete_messages(&self, conversation: ConversationId) -> Result<(), StoreError> {
    self.write("store.delete_messages", |writer| {
      writer.delete_messages(conversation)
    })
  }

  fn delete_message(
    &self,
    conversation: ConversationId,
    client_message_id: ClientMessageId,
  ) -> Result<(), StoreError> {
    self.write("store.delete_message", |writer| {
      writer.delete_message(conversation, client_message_id)
    })
  }

  fn purge_freed(&self) -> Result<(), StoreError> {
    self.writing_connection("store.purge_freed").purge_freed()
  }

  fn purge_freed_soon(&self) {
    self.writer.purge_freed_soon();
  }

  fn purge_freed_if_pending(&self) -> Result<bool, StoreError> {
    self
      .writing_connection("store.purge_freed_if_pending")
      .purge_freed_if_pending()
  }

  fn wait_for_purge(&self, max_wait: std::time::Duration) -> bool {
    self.writer.wait_for_purge(max_wait)
  }

  fn begin_writes(&self) -> Result<(), StoreError> {
    self.check_may_write();
    self.writing_connection("store.begin_writes").begin_writes()?;
    self.writing.fetch_add(1, Ordering::AcqRel);
    Ok(())
  }

  fn try_begin_writes(&self) -> Result<bool, StoreError> {
    self.check_may_write();
    let has_begun = self
      .writing_connection("store.try_begin_writes")
      .try_begin_writes()?;
    if has_begun {
      self.writing.fetch_add(1, Ordering::AcqRel);
    }
    Ok(has_begun)
  }

  fn end_writes(&self) -> Result<(), StoreError> {
    let ended = self.writing_connection("store.end_writes").end_writes();
    // One thread per lane: nothing else moves the depth between the two steps.
    let was = self.writing.load(Ordering::Acquire);
    if was > 0 {
      self.writing.fetch_sub(1, Ordering::AcqRel);
    }
    if was <= 1 {
      self.wrote();
    }
    ended
  }

  fn fail_writes(&self) {
    self.writer.fail_writes();
  }

  fn write_soon(&self) {
    self.writer.write_soon();
  }

  /// The writer's: a commit of this app's own reader or writer is no other process's.
  /// A thread that reads beside the writer takes the writer's last look while another thread holds
  /// the writing connection (issue #2711): every read looks here first, and the engine holds it
  /// through a `BEGIN` that waits for the log purge, or a commit's sync.
  fn write_tally(&self) -> Option<WriteTally> {
    if self.maybe_reader.is_some() && self.writing.load(Ordering::Acquire) == 0 {
      self.writer.recent_write_tally()
    } else {
      self.writing_connection("store.write_tally").write_tally()
    }
  }

  fn recent_write_tally(&self) -> Option<WriteTally> {
    self.writer.recent_write_tally()
  }

  fn lost_deletes(&self, table: Table) -> Vec<String> {
    self.writer.lost_deletes(table)
  }
}

// The SQLCipher store's lanes are tested in `sqlite.rs` (`tests::lanes`).
#[cfg(test)]
#[cfg(feature = "sealed-sqlite")]
mod tests {
  use std::path::{Path, PathBuf};
  use std::sync::mpsc;

  use rand_core::{OsRng, RngCore};
  use teamcraft_crypto::secret::SymmetricKey;

  use super::*;
  use crate::store::tests::{id, message};
  use crate::store::{
    CommitJournal, SealedSqliteStore, SealedStoreLimits, StaticKeySource, TrackedStore, read_together,
    try_write_group,
  };

  mod caches {
    use super::*;

    #[test]
    fn a_commit_of_the_writer_drops_only_what_it_changed_from_the_reader() {
      let lanes = Lanes::open();
      let (changed, untouched) = (id(10), id(11));
      lanes.writer.put(Table::Users, "a", b"1").unwrap();
      lanes.writer.put(Table::Users, "b", b"1").unwrap();
      lanes
        .writer
        .upsert_message(&message(changed, 1, Some(10), None, 1))
        .unwrap();
      lanes
        .writer
        .upsert_message(&message(untouched, 1, Some(20), None, 1))
        .unwrap();
      assert_eq!(lanes.reader.get(Table::Users, "a").unwrap(), Some(b"1".to_vec()));
      assert_eq!(
        lanes.reader.messages(changed, MessageFilter::All).unwrap().len(),
        1
      );
      let (changed_before, untouched_before) = (
        lanes.reader.message_revision(changed),
        lanes.reader.message_revision(untouched),
      );

      lanes.writer.put(Table::Users, "a", b"2").unwrap();
      lanes
        .writer
        .upsert_message(&message(changed, 2, Some(11), None, 2))
        .unwrap();

      assert_eq!(lanes.reader.get(Table::Users, "a").unwrap(), Some(b"2".to_vec()));
      assert_eq!(lanes.reader.get(Table::Users, "b").unwrap(), Some(b"1".to_vec()));
      assert_eq!(
        lanes.reader.messages(changed, MessageFilter::All).unwrap().len(),
        2
      );
      assert_eq!(lanes.reader.feed_len(changed).unwrap(), 2);
      assert_ne!(lanes.reader.message_revision(changed), changed_before);
      // Not dropped: the caches stayed warm across the commit (a drop raises every revision).
      assert_eq!(lanes.reader.message_revision(untouched), untouched_before);
      lanes.finish();
    }

    #[test]
    fn a_commit_of_another_process_drops_everything_and_is_seen() {
      let lanes = Lanes::open();
      let conversation = id(10);
      lanes.writer.put(Table::Users, "a", b"1").unwrap();
      assert_eq!(lanes.reader.get(Table::Users, "a").unwrap(), Some(b"1".to_vec()));
      let before = lanes.reader.message_revision(conversation);
      // The notification extension: a connection of its own, which stages nothing.
      let other = SealedSqliteStore::open(&lanes.path, &lanes.key).unwrap();
      other.put(Table::Users, "a", b"other").unwrap();
      drop(other);
      assert_eq!(
        lanes.reader.get(Table::Users, "a").unwrap(),
        Some(b"other".to_vec())
      );
      assert_ne!(lanes.reader.message_revision(conversation), before);
      // The writer's next commit is replayed again.
      lanes.writer.put(Table::Users, "a", b"3").unwrap();
      assert_eq!(lanes.reader.get(Table::Users, "a").unwrap(), Some(b"3".to_vec()));
      lanes.finish();
    }

    #[test]
    fn a_rolled_back_group_is_never_seen_and_its_number_is_taken_again() {
      let lanes = Lanes::open();
      lanes.writer.put(Table::Users, "a", b"old").unwrap();
      assert_eq!(
        lanes.reader.get(Table::Users, "a").unwrap(),
        Some(b"old".to_vec())
      );
      lanes.writer.begin_writes().unwrap();
      lanes.writer.put(Table::Users, "a", b"lost").unwrap();
      lanes.writer.fail_writes();
      lanes.writer.end_writes().unwrap_err();
      assert_eq!(
        lanes.reader.get(Table::Users, "a").unwrap(),
        Some(b"old".to_vec())
      );
      lanes.writer.put(Table::Users, "a", b"new").unwrap();
      assert_eq!(
        lanes.reader.get(Table::Users, "a").unwrap(),
        Some(b"new".to_vec())
      );
      lanes.finish();
    }
  }

  mod lanes {
    use super::*;

    /// Issue #1756: a read thread that would write while the engine holds the store's group gets no
    /// group, at once, instead of waiting with every read behind it; once the group ended it gets one.
    #[test]
    fn a_try_group_does_not_wait_for_another_threads_group() {
      let lanes = Lanes::open();
      let lane = TrackedStore::new(LaneStore::reader(
        Arc::clone(&lanes.writer),
        Arc::clone(&lanes.reader),
      ));
      let writer = Arc::clone(&lanes.writer);
      let (held, is_held) = mpsc::channel();
      let (release, released) = mpsc::channel::<()>();
      let engine = std::thread::spawn(move || {
        crate::store::write_group(&*writer, || {
          writer.put(Table::Users, "engine", b"1")?;
          held.send(()).unwrap();
          released.recv().unwrap();
          Ok::<_, StoreError>(())
        })
        .unwrap();
      });
      is_held.recv().unwrap();

      let skipped = try_write_group(&lane, || lane.put(Table::Users, "a", b"tally")).unwrap();
      assert_eq!(skipped, None);
      // Reads go on meanwhile, on the reader.
      assert_eq!(lane.get(Table::Users, "a").unwrap(), None);

      release.send(()).unwrap();
      engine.join().unwrap();
      let kept = try_write_group(&lane, || lane.put(Table::Users, "a", b"tally")).unwrap();
      assert_eq!(kept, Some(()));
      assert_eq!(lane.get(Table::Users, "a").unwrap(), Some(b"tally".to_vec()));
      drop(lane);
      lanes.finish();
    }

    #[test]
    fn a_try_group_nests_in_the_threads_own_group() {
      let lanes = Lanes::open();
      let lane = LaneStore::reader(Arc::clone(&lanes.writer), Arc::clone(&lanes.reader));
      crate::store::write_group(&lane, || {
        let nested = try_write_group(&lane, || lane.put(Table::Users, "a", b"inner"))?;
        assert_eq!(nested, Some(()));
        Ok::<_, StoreError>(())
      })
      .unwrap();
      assert_eq!(lane.get(Table::Users, "a").unwrap(), Some(b"inner".to_vec()));
      drop(lane);
      lanes.finish();
    }

    /// Issue #1583: a long read on the reader holds up neither the writer nor its commit.
    #[test]
    fn a_long_read_on_the_reader_does_not_hold_up_the_writer() {
      let lanes = Lanes::open();
      lanes.writer.put(Table::Users, "a", b"old").unwrap();
      let lane = LaneStore::reader(Arc::clone(&lanes.writer), Arc::clone(&lanes.reader));
      lane.begin_reads().unwrap();
      assert_eq!(lane.get(Table::Users, "a").unwrap(), Some(b"old".to_vec()));
      let writer = Arc::clone(&lanes.writer);
      let (done, wrote) = mpsc::channel();
      let engine = std::thread::spawn(move || {
        writer.put(Table::Users, "a", b"new").unwrap();
        done.send(()).unwrap();
      });
      // On one connection this would wait for the read group to end.
      wrote.recv().unwrap();
      engine.join().unwrap();
      assert_eq!(
        lane.get(Table::Users, "a").unwrap(),
        Some(b"old".to_vec()),
        "the read group keeps its snapshot"
      );
      lane.end_reads();
      assert_eq!(lane.get(Table::Users, "a").unwrap(), Some(b"new".to_vec()));
      drop(lane);
      lanes.finish();
    }

    #[test]
    fn a_read_thread_reads_what_it_wrote_inside_its_read_group() {
      let lanes = Lanes::open();
      let lane = LaneStore::reader(Arc::clone(&lanes.writer), Arc::clone(&lanes.reader));
      let conversation = id(10);
      read_together(&lane, || {
        assert_eq!(lane.get(Table::Users, "a")?, None);
        lane.put(Table::Users, "a", b"mine")?;
        assert_eq!(lane.get(Table::Users, "a")?, Some(b"mine".to_vec()));
        lane.begin_writes()?;
        lane.upsert_message(&message(conversation, 1, Some(10), None, 1))?;
        assert_eq!(
          lane.messages(conversation, MessageFilter::All)?.len(),
          1,
          "inside the group"
        );
        lane.end_writes()?;
        assert_eq!(
          lane.messages(conversation, MessageFilter::All)?.len(),
          1,
          "after it"
        );
        Ok::<_, StoreError>(())
      })
      .unwrap();
      drop(lane);
      lanes.finish();
    }
  }

  mod notes {
    use super::*;

    /// A reader on its own connection never takes a note of a write its snapshot doesn't hold:
    /// not of an open group, and not of one committed after its snapshot began.
    #[test]
    fn notes_of_a_group_reach_a_reader_after_its_commit_with_a_snapshot_that_holds_it() {
      let lanes = Lanes::open();
      let engine = TrackedStore::with_message_cache(LaneStore::writer(Arc::clone(&lanes.writer)), 1 << 20);
      let reader = engine.sharing(LaneStore::reader(
        Arc::clone(&lanes.writer),
        Arc::clone(&lanes.reader),
      ));
      let conversation = id(10);
      engine
        .upsert_message(&message(conversation, 1, Some(10), None, 1))
        .unwrap();
      reader.take_changes();
      reader.begin_reads().unwrap();
      let cursor = reader.written_cursor().unwrap();
      assert_eq!(
        reader.messages(conversation, MessageFilter::All).unwrap().len(),
        1
      );

      let (in_group, opened) = mpsc::channel();
      let (end_group, ended) = mpsc::channel::<()>();
      let writer = {
        let engine = engine.clone();
        std::thread::spawn(move || {
          engine.begin_writes().unwrap();
          engine
            .upsert_message(&message(conversation, 2, Some(11), None, 2))
            .unwrap();
          in_group.send(()).unwrap();
          ended.recv().unwrap();
          engine.end_writes().unwrap();
        })
      };
      opened.recv().unwrap();
      assert_eq!(
        reader.take_changes(),
        StoreChanges::default(),
        "the group is open"
      );
      assert_eq!(reader.written_since(conversation, cursor), Some(Vec::new()));
      assert_eq!(
        reader.message_revision(conversation),
        None,
        "nothing kept meanwhile"
      );
      end_group.send(()).unwrap();
      writer.join().unwrap();

      // The snapshot began before the commit: taking its notes takes a new one.
      assert_eq!(reader.take_changes().conversations, [conversation].into());
      assert_eq!(
        reader
          .written_since(conversation, cursor)
          .map(|written| written.len()),
        Some(1)
      );
      assert_eq!(
        reader.messages(conversation, MessageFilter::All).unwrap().len(),
        2
      );
      assert!(reader.message_revision(conversation).is_some());
      reader.end_reads();
      drop((engine, reader));
      lanes.finish();
    }

    /// A busy channel's writes leave the open conversation's screen where it was, and the busy
    /// channel's number moves only once its group committed, so a reader that sees it reads the
    /// write (issue #2533).
    #[test]
    fn a_screens_number_moves_only_with_its_own_committed_writes() {
      let lanes = Lanes::open();
      let engine = TrackedStore::with_message_cache(LaneStore::writer(Arc::clone(&lanes.writer)), 1 << 20);
      let reader = engine.sharing(LaneStore::reader(
        Arc::clone(&lanes.writer),
        Arc::clone(&lanes.reader),
      ));
      let views = reader.view_revisions();
      let (busy, open) = (id(10), id(11));
      let open_before = views.of(open);
      for at in 1..=50 {
        engine
          .upsert_message(&message(busy, at, Some(i64::from(at)), None, i64::from(at)))
          .unwrap();
      }
      assert_eq!(views.of(open), open_before, "fifty messages elsewhere");

      let busy_before = views.of(busy);
      let (in_group, opened) = mpsc::channel();
      let (end_group, ended) = mpsc::channel::<()>();
      let writer = {
        let engine = engine.clone();
        std::thread::spawn(move || {
          engine.begin_writes().unwrap();
          engine
            .upsert_message(&message(busy, 51, Some(51), None, 51))
            .unwrap();
          in_group.send(()).unwrap();
          ended.recv().unwrap();
          engine.end_writes().unwrap();
        })
      };
      opened.recv().unwrap();
      assert_eq!(views.of(busy), busy_before, "the group is open");
      end_group.send(()).unwrap();
      writer.join().unwrap();
      assert_ne!(views.of(busy), busy_before);
      assert_eq!(reader.messages(busy, MessageFilter::All).unwrap().len(), 51);
      assert_eq!(views.of(open), open_before);

      // A person's record may show on every screen.
      engine.put(Table::Users, "5", b"{}").unwrap();
      assert_ne!(views.of(open), open_before);
      drop((engine, reader));
      lanes.finish();
    }
  }

  /// A writing connection and a reading one on one database file.
  struct Lanes {
    writer: Arc<SealedSqliteStore>,
    reader: Arc<SealedSqliteStore>,
    key: StaticKeySource,
    path: PathBuf,
    directory: PathBuf,
  }

  impl Lanes {
    fn open() -> Self {
      let directory = std::env::temp_dir().join(format!("teamcraft-lanes-{}", OsRng.next_u64()));
      std::fs::create_dir_all(&directory).unwrap();
      let path = directory.join("store.db");
      let key = StaticKeySource::new(SymmetricKey::generate(&mut OsRng));
      let journal = CommitJournal::new();
      let writer = SealedSqliteStore::open(&path, &key).unwrap();
      writer.publish_commits(Arc::clone(&journal));
      let reader = open_reader(&path, &key, journal);
      Self {
        writer: Arc::new(writer),
        reader: Arc::new(reader),
        key,
        path,
        directory,
      }
    }

    fn finish(self) {
      drop((self.writer, self.reader));
      std::fs::remove_dir_all(&self.directory).unwrap();
    }
  }

  fn open_reader(path: &Path, key: &StaticKeySource, journal: Arc<CommitJournal>) -> SealedSqliteStore {
    SealedSqliteStore::open_reader(path, key, SealedStoreLimits::default(), journal).unwrap()
  }

  use crate::store::StoreChanges;

  /// Issue #2711: the apps' read thread waited seconds for the engine, which held the writing
  /// connection in a `BEGIN` behind the log purge's truncation (as long as the phone's syncs take):
  /// every read looked for other processes' commits through the writer's lock first. Here the
  /// truncation is held on cue, so the engine waits in its `BEGIN` for as long as the test wants.
  mod beside_a_held_writer {
    use std::sync::Mutex;
    use std::thread;
    use std::time::Duration;

    use super::*;
    use crate::store::log_purger::LogPurge;
    use crate::store::write_group;

    /// A bound for what should take milliseconds: a regression fails here instead of hanging.
    const MAX_WAIT: Duration = Duration::from_secs(10);

    #[test]
    fn a_read_lane_takes_the_changes_while_the_writer_waits_for_the_purge() {
      let lanes = Lanes::open();
      let (engine, reader) = lanes.tracked();
      engine.put(Table::Users, "1", b"before").unwrap();
      let _ = reader.take_changes();

      lanes.while_engine_waits_to_begin(&engine, || {
        let changes = reader.take_changes();
        assert!(!changes.is_foreign, "no other process committed");
        assert_eq!(
          reader.get(Table::Users, "1").unwrap().as_deref(),
          Some(&b"before"[..])
        );
      });

      assert_eq!(
        reader.get(Table::Users, "1").unwrap().as_deref(),
        Some(&b"after"[..])
      );
      drop((engine, reader));
      lanes.finish();
    }

    #[cfg(feature = "ui")]
    #[test]
    fn the_totals_do_not_wait_for_a_writer_the_purge_holds() {
      use teamcraft_client_api::remote::SecuritySnapshot;

      use crate::clock::ManualClock;
      use crate::ui_backend::CoreChatBackend;
      use crate::ui_snapshot::SnapshotCache;

      let lanes = Lanes::open();
      let (engine, reader) = lanes.tracked();
      let general = id(7);
      crate::ui_snapshot::store_test_conversation(&engine, general, "general");
      for n in 1..=3 {
        engine
          .upsert_message(&from_peer(message(
            general,
            n,
            Some(i64::from(n)),
            None,
            i64::from(n),
          )))
          .unwrap();
      }
      let backend = CoreChatBackend::new(reader.clone(), id(99), Box::new(ManualClock::new(0)))
        .with_tally_keeper(Box::new(|_| {}));
      let mut cache = SnapshotCache::new(1);
      let security = || Some(SecuritySnapshot::default());
      assert_eq!(
        cache
          .attention_totals(&backend, reader.take_changes(), security)
          .app_badge,
        3
      );
      engine
        .upsert_message(&from_peer(message(general, 4, Some(4), None, 4)))
        .unwrap();

      lanes.while_engine_waits_to_begin(&engine, || {
        let totals = cache.attention_totals(&backend, reader.take_changes(), security);
        assert_eq!(totals.app_badge, 4, "the commit before the held group counts");
      });

      drop((backend, engine, reader));
      lanes.finish();
    }

    impl Lanes {
      /// The engine's view and a read thread's beside it, sharing the notes as `Engine::open` does.
      fn tracked(
        &self,
      ) -> (
        TrackedStore<LaneStore<SealedSqliteStore>>,
        TrackedStore<LaneStore<SealedSqliteStore>>,
      ) {
        let engine = TrackedStore::new(LaneStore::writer(Arc::clone(&self.writer)));
        let reader = engine.sharing(LaneStore::read_only(
          Arc::clone(&self.writer),
          Arc::clone(&self.reader),
        ));
        (engine, reader)
      }

      /// Runs `read` while the engine waits on another thread in a group's `BEGIN` for the log
      /// purge's truncation, which a reader of another process holds in SQLite; checks that `read`
      /// returned while the engine still waited, then lets the engine write "after".
      fn while_engine_waits_to_begin<S: LocalStore + Clone + Send + 'static>(
        &self,
        engine: &S,
        read: impl FnOnce(),
      ) {
        let purge: Arc<LogPurge> = self.writer.backend().log_purge().unwrap();
        let other_process = pin_log(&self.path);
        engine
          .put(Table::Users, "pin", b"a page the purge must write back")
          .unwrap();
        let held = Mutex::new(Some(purge.hold_next_truncation()));
        engine.purge_freed().unwrap();
        assert!(held.lock().unwrap().as_ref().unwrap().wait_until_held(MAX_WAIT));
        let writing = {
          let engine = engine.clone();
          thread::spawn(move || {
            write_group(&engine, || engine.put(Table::Users, "1", b"after")).unwrap();
          })
        };
        assert!(
          purge.wait_for_waiting_write(MAX_WAIT),
          "the engine waits in its BEGIN"
        );

        let (read_done, is_read_done) = mpsc::channel::<()>();
        let held = &held;
        thread::scope(|scope| {
          // Lets the truncation go once the read returned, or after the bound: a read that waits
          // for the engine then ends, and fails below, instead of hanging.
          let release = scope.spawn(move || {
            let has_read = is_read_done.recv_timeout(MAX_WAIT).is_ok();
            drop(held.lock().unwrap().take());
            has_read
          });
          read();
          let was_engine_waiting = !writing.is_finished();
          // Gone only once the bound ran out, which the assertion reports.
          let _ = read_done.send(());
          assert!(release.join().unwrap(), "the read waited for the engine");
          assert!(was_engine_waiting, "the read ran while the engine waited");
        });
        writing.join().unwrap();
        drop(other_process);
      }
    }

    fn from_peer(mut message: crate::store::StoredMessage) -> crate::store::StoredMessage {
      message.sender_user_id = id(2);
      message
    }

    /// A connection of another process in the middle of a read: the purge's truncation waits for
    /// it, holding SQLite's write lock (and, on cue, keeps holding it: `hold_next_truncation`).
    fn pin_log(path: &Path) -> rusqlite::Connection {
      let connection = rusqlite::Connection::open(path).unwrap();
      connection.execute_batch("BEGIN").unwrap();
      connection
        .query_row("SELECT count(*) FROM sealed_records", [], |row| {
          row.get::<_, i64>(0)
        })
        .unwrap();
      connection
    }
  }

  /// Issue #2643: a push woke the killed Android app, which then planned its calendar reminders:
  /// `next_calendar_reminders` on the read thread, in the phone's zone. The read kept the zone,
  /// a write through the read-only lane (a panic in debug builds, before the write, so every cold
  /// start hit it again). The calendar reads now queue what they would keep, and the engine keeps
  /// it.
  #[cfg(feature = "ui")]
  mod calendar_reads {
    use teamcraft_client_api::backend::ChatBackend as _;
    use teamcraft_client_api::calendar::busy::FreeBusyLookup;
    use teamcraft_client_api::calendar::view::{CalendarCommand, RangeLayout, RangeQuery};

    use super::*;
    use crate::calendar_store::{note_viewer_language, note_viewer_zone, viewer_language, viewer_zone_name};
    use crate::clock::ManualClock;
    use crate::command::CoreCommand;
    use crate::store::TrackedStore;
    use crate::ui_backend::CoreChatBackend;

    const ZONE: &str = "Europe/Berlin";

    #[test]
    fn reminders_read_after_a_cold_push_queue_the_zone_instead_of_writing_it() {
      let lanes = Lanes::open();
      let (engine, reader) = tracked(&lanes);
      let backend = CoreChatBackend::new(reader.clone(), id(99), Box::new(ManualClock::new(0)));

      // As `CalendarReminders.run` asks it after a push started the app.
      let _ = backend.next_calendar_reminders(0, Some(0), Some(ZONE), 50);
      assert_eq!(backend.drain_commands(), vec![note_viewer(Some(ZONE), None)]);
      assert_eq!(
        viewer_zone_name(&reader).unwrap(),
        "UTC",
        "the read wrote nothing"
      );

      // The engine runs the command; the next read finds the zone kept and queues nothing.
      note_viewer_zone(&engine, ZONE).unwrap();
      let _ = backend.next_calendar_reminders(0, Some(0), Some(ZONE), 50);
      assert!(backend.drain_commands().is_empty());
      assert_eq!(viewer_zone_name(&reader).unwrap(), ZONE);

      drop((backend, engine, reader));
      lanes.finish();
    }

    #[test]
    fn a_range_read_queues_a_new_zone_and_language_and_nothing_known() {
      let lanes = Lanes::open();
      let (engine, reader) = tracked(&lanes);
      let backend = CoreChatBackend::new(reader.clone(), id(99), Box::new(ManualClock::new(0)));
      let query = RangeQuery {
        from_ms: 0,
        to_ms: 86_400_000,
        maybe_zone: Some(ZONE.to_owned()),
        maybe_language: Some("de-DE".to_owned()),
        layout: RangeLayout::Agenda,
        calendars: Vec::new(),
      };

      let _ = backend.calendar_range(&query);
      assert_eq!(
        backend.drain_commands(),
        vec![note_viewer(Some(ZONE), Some("de-DE"))]
      );

      note_viewer_language(&engine, "de-DE").unwrap();
      let _ = backend.calendar_range(&query);
      assert_eq!(
        backend.drain_commands(),
        vec![note_viewer(Some(ZONE), None)],
        "only what still differs"
      );
      note_viewer_zone(&engine, ZONE).unwrap();
      let unknown = RangeQuery {
        maybe_zone: Some("Nowhere/Atlantis".to_owned()),
        ..query.clone()
      };
      let _ = backend.calendar_range(&query);
      let _ = backend.calendar_range(&unknown);
      assert!(backend.drain_commands().is_empty());
      assert_eq!(viewer_language(&reader).unwrap().as_str(), "de");

      drop((backend, engine, reader));
      lanes.finish();
    }

    #[test]
    fn a_free_busy_read_queues_the_question_without_noting_it() {
      let lanes = Lanes::open();
      let (engine, reader) = tracked(&lanes);
      let backend = CoreChatBackend::new(reader.clone(), id(99), Box::new(ManualClock::new(0)));
      let lookup = FreeBusyLookup {
        users: vec![id(7)],
        from_ms: 0,
        to_ms: 86_400_000,
      };

      let _ = backend.free_busy(&lookup);
      assert_eq!(
        backend.drain_commands(),
        vec![CoreCommand::Calendar(Box::new(CalendarCommand::LookUpFreeBusy {
          lookup: lookup.clone()
        }))]
      );

      drop((backend, engine, reader));
      lanes.finish();
    }

    /// The engine's view and a read thread's read-only one, as `Engine::open` makes them.
    fn tracked(
      lanes: &Lanes,
    ) -> (
      TrackedStore<LaneStore<SealedSqliteStore>>,
      TrackedStore<LaneStore<SealedSqliteStore>>,
    ) {
      let engine = TrackedStore::new(LaneStore::writer(Arc::clone(&lanes.writer)));
      let reader = engine.sharing(LaneStore::read_only(
        Arc::clone(&lanes.writer),
        Arc::clone(&lanes.reader),
      ));
      (engine, reader)
    }

    fn note_viewer(maybe_zone: Option<&str>, maybe_language: Option<&str>) -> CoreCommand {
      CoreCommand::Calendar(Box::new(CalendarCommand::NoteViewer {
        maybe_zone: maybe_zone.map(str::to_owned),
        maybe_language: maybe_language.map(str::to_owned),
      }))
    }
  }
}
