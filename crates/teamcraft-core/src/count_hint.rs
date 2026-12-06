//! The server's unread counts as a hint (docs/unread-model.md §4.6): they stand in for the rows of a
//! conversation this device does not hold, and only for those.
//!
//! The device counts what it holds (`crate::unread_rule`, the store's summary). Where it holds every
//! row from the read position to the conversation's head, that count is shown: the conversation is
//! *complete*. Where it doesn't (a push before the sync, a long absence, a busy channel a catch-up
//! read only the newest page of, #2079), the server's count of the last `GET /unread` or
//! `unread_update` stands in for the rows up to the ID it was counted through, and the local rows
//! newer than that are added: `unread = hint.unread + local rows after counted_through`, and the
//! mentions likewise, but never less than what the device counts itself (a keyword or `@here`
//! mention the server can't see). Nothing is downloaded to complete a count; the conversation
//! becomes complete when the sync or the reader fills what is missing.
//!
//! What "complete" means here: the last full sync caught the conversation up to the server's head
//! (`client/heads.rs`, the followed conversations, whose heads the gateway's events then move),
//! no full sync is under way since (a fresh session after the resume window expired: the device
//! missed events), and no hole lies after the read position (`client/history_gaps.rs`, also the
//! backlog a catch-up left). One record per conversation in [`Table::CountHints`] keeps the hint and
//! whether the conversation was caught up; [`SYNCING_KEY`] marks a full sync under way.
//!
//! A "mark unread" is the device's own boundary the server doesn't know: under it the local count
//! is shown.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use teamcraft_proto::{ConversationId, MessageId, UnreadResponse};

#[cfg(feature = "ui")]
use crate::client::history_gaps;
use crate::error::CoreError;
use crate::records;
use crate::store::{LocalStore, Table};
#[cfg(feature = "ui")]
use crate::store::{UnreadStart, UnreadTally};

/// The record in [`Table::CountHints`] (whose other keys are conversation IDs) that marks a full
/// sync under way: the device may have missed events, so no conversation is complete until it ends.
pub(crate) const SYNCING_KEY: &str = "syncing";
/// Where the server's counts of every conversation were kept before they became a hint: one
/// record, rewritten with each message. Removed once.
const LEGACY_UNREAD_KEY: &str = "state";
/// The [`Table::SyncState`] record that says [`fill_once`] ran.
const FILLED_KEY: &str = "count_hints_filled";

/// Every conversation's record, the sync mark and the holes, read at once for a chat list's slice
/// or a full snapshot read: a lookup per entry cost the chat list a quarter of its time
/// (docs/performance.md, "The server's counts as a hint"). Taken for one look at the store: it
/// doesn't follow writes, which reach the reader as changes of their conversations.
#[cfg(feature = "ui")]
#[derive(Debug, Default)]
pub(crate) struct KnownHints {
  bases: BTreeMap<ConversationId, CountBasis>,
  is_syncing: bool,
  gaps: BTreeMap<ConversationId, history_gaps::GapsRecord>,
}

/// What this device keeps of a conversation for its counts besides its rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CountBasis {
  /// The server's counts, as last read or sent.
  #[serde(rename = "hint", default, skip_serializing_if = "Option::is_none")]
  pub maybe_hint: Option<ServerHint>,
  /// The last full sync caught the conversation up to the server's head, and the gateway's events
  /// have moved it since.
  #[serde(default, skip_serializing_if = "is_false")]
  pub is_caught_up: bool,
}

/// A conversation's unread counts as the server counts them (its rules, not the device's: events
/// and reactions count there until step 10, keyword mentions don't).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerHint {
  pub unread: u32,
  pub mentions: u32,
  /// The newest message the counts cover: rows after it the server had not counted yet. `None`:
  /// it covers every row this device holds.
  #[serde(rename = "counted_through", default, skip_serializing_if = "Option::is_none")]
  pub maybe_counted_through: Option<MessageId>,
}

/// `conversation`'s record; the default when none is kept.
pub fn basis(store: &impl LocalStore, conversation: ConversationId) -> Result<CountBasis, CoreError> {
  Ok(records::get_json(store, Table::CountHints, &conversation.to_string())?.unwrap_or_default())
}

/// Whether the server's last word is that nothing of `conversation` is unread (every top-level
/// message is read, also before this device has the new read position itself). False while it
/// hasn't said.
#[cfg(feature = "ui")]
pub fn is_server_read(store: &impl LocalStore, conversation: ConversationId) -> Result<bool, CoreError> {
  Ok(
    basis(store, conversation)?
      .maybe_hint
      .is_some_and(|hint| hint.unread == 0),
  )
}

/// The counts to show of `conversation`, from `local`, what the device counts from `start_of()` (the
/// unread boundary's start, `crate::unread_rule::UnreadBoundary::start`):
/// `local` where the conversation is complete, else the hint plus the local rows after it (see the
/// module docs), which `count_after` counts (the counting rows after a message, by the same rules
/// as `local`). Without it (a store that counts a range only by decoding the conversation, the
/// sealed store until S8) the rows after the hint aren't counted: the hint or the local count,
/// whichever is more.
/// `maybe_known` answers what it holds instead of the store.
#[cfg(feature = "ui")]
pub(crate) fn shown_tally(
  store: &impl LocalStore,
  maybe_known: Option<&KnownHints>,
  conversation: ConversationId,
  start_of: impl FnOnce() -> UnreadStart,
  local: UnreadTally,
  maybe_count_after: Option<&dyn Fn(MessageId) -> Result<UnreadTally, CoreError>>,
) -> Result<UnreadTally, CoreError> {
  let basis = match maybe_known {
    Some(known) => known.bases.get(&conversation).copied().unwrap_or_default(),
    None => basis(store, conversation)?,
  };
  let Some(hint) = basis.maybe_hint else {
    return Ok(local);
  };
  // Asked only now: most conversations have no hint, and the read position is a lookup.
  let start = start_of();
  if matches!(start, UnreadStart::From(_)) {
    return Ok(local);
  }
  if is_complete(store, maybe_known, conversation, basis, start)? {
    return Ok(local);
  }
  let after = match hint.maybe_counted_through {
    // Read past everything the server counted: its count is of rows read here.
    Some(through) if matches!(start, UnreadStart::After(read) if read >= through) => {
      return Ok(local);
    },
    Some(through) => maybe_count_after.map_or(Ok(UnreadTally::default()), |count| count(through))?,
    None => UnreadTally::default(),
  };
  Ok(combined(hint, after, local))
}

/// The hint plus the local rows after what it counted, never less than the local count.
#[cfg(feature = "ui")]
fn combined(hint: ServerHint, after: UnreadTally, local: UnreadTally) -> UnreadTally {
  let to_usize = |count: u32| usize::try_from(count).unwrap_or(usize::MAX);
  let rows = to_usize(hint.unread).saturating_add(after.rows).max(local.rows);
  let mentions = to_usize(hint.mentions)
    .saturating_add(after.mentions)
    .max(local.mentions)
    .min(rows);
  UnreadTally { rows, mentions }
}

/// Whether the device holds every row of `conversation` from `start` to its head.
#[cfg(feature = "ui")]
fn is_complete(
  store: &impl LocalStore,
  maybe_known: Option<&KnownHints>,
  conversation: ConversationId,
  basis: CountBasis,
  start: UnreadStart,
) -> Result<bool, CoreError> {
  if !basis.is_caught_up {
    return Ok(false);
  }
  let is_syncing = match maybe_known {
    Some(known) => known.is_syncing,
    None => store.get(Table::CountHints, SYNCING_KEY)?.is_some(),
  };
  if is_syncing {
    return Ok(false);
  }
  let maybe_record = match maybe_known {
    Some(known) => known.gaps.get(&conversation).cloned(),
    None => history_gaps::read_record(store, conversation)?,
  };
  let Some(record) = maybe_record else {
    return Ok(true);
  };
  let maybe_read = match start {
    UnreadStart::After(read) => Some(read),
    UnreadStart::Everything | UnreadStart::From(_) => None,
  };
  // A hole's rows lie between `after` and `maybe_before`: none of them is unread once the read
  // position reached the first row held after it.
  Ok(
    record
      .gaps
      .iter()
      .all(|gap| match (gap.maybe_before, maybe_read) {
        (Some(before), Some(read)) => read >= before,
        _ => false,
      }),
  )
}

#[cfg(feature = "ui")]
impl KnownHints {
  /// Everything from the store now: two scans of small records.
  pub(crate) fn read(store: &impl LocalStore) -> Result<Self, CoreError> {
    let mut known = Self::default();
    for (key, bytes) in store.list(Table::CountHints)? {
      match key.parse::<ConversationId>() {
        Ok(conversation) => {
          // One that doesn't decode reads as none, as a lookup of it would fail the same way.
          if let Ok(basis) = records::decode(&bytes) {
            known.bases.insert(conversation, basis);
          }
        },
        Err(_) => known.is_syncing |= key == SYNCING_KEY,
      }
    }
    known.gaps = history_gaps::read_all_records(store)?;
    Ok(known)
  }
}

/// Keeps the server's counts of `GET /unread`: the listed conversations' counts, and zero for
/// every other conversation in `known` or with a hint kept (the server lists only what is unread).
/// Records that don't change aren't written.
pub(crate) fn save_server_counts(
  store: &impl LocalStore,
  unread: &UnreadResponse,
  known: impl IntoIterator<Item = ConversationId>,
) -> Result<(), CoreError> {
  let listed: BTreeMap<ConversationId, (u32, u32)> = unread
    .conversations
    .iter()
    .map(|entry| (entry.conversation_id, (entry.unread_count, entry.mention_count)))
    .collect();
  let mut conversations: BTreeSet<ConversationId> = known.into_iter().collect();
  conversations.extend(listed.keys().copied());
  conversations.extend(
    store
      .list(Table::CountHints)?
      .into_iter()
      .filter_map(|(key, _)| key.parse::<ConversationId>().ok()),
  );
  for conversation in conversations {
    let (unread_count, mention_count) = listed.get(&conversation).copied().unwrap_or_default();
    update(store, conversation, |basis| {
      basis.maybe_hint = Some(ServerHint {
        unread: unread_count,
        mentions: mention_count.min(unread_count),
        maybe_counted_through: unread.maybe_counted_through,
      });
    })?;
  }
  if store.get(Table::Unread, LEGACY_UNREAD_KEY)?.is_some() {
    store.delete(Table::Unread, LEGACY_UNREAD_KEY)?;
  }
  Ok(())
}

/// Takes the server's counts of one conversation (`unread_update`, sent when the read position
/// moved on any device). The event comes after the messages the server counted, so they cover what
/// this device holds of the conversation.
pub(crate) fn note_server_counts(
  store: &impl LocalStore,
  conversation: ConversationId,
  unread_count: u32,
  mention_count: u32,
) -> Result<(), CoreError> {
  let maybe_held = store.read_through(conversation)?.maybe_server_id;
  update(store, conversation, |basis| {
    let maybe_before = basis.maybe_hint.and_then(|hint| hint.maybe_counted_through);
    basis.maybe_hint = Some(ServerHint {
      unread: unread_count,
      mentions: mention_count.min(unread_count),
      maybe_counted_through: maybe_before.max(maybe_held),
    });
  })
}

/// The user read `conversation` here through `maybe_through`: what the server counted is read,
/// before its `unread_update` confirms it.
#[cfg(feature = "ui")]
pub(crate) fn note_read_here(
  store: &impl LocalStore,
  conversation: ConversationId,
  maybe_through: Option<MessageId>,
) -> Result<(), CoreError> {
  update(store, conversation, |basis| {
    if let Some(hint) = &mut basis.maybe_hint {
      hint.unread = 0;
      hint.mentions = 0;
      hint.maybe_counted_through = hint.maybe_counted_through.max(maybe_through);
    }
  })
}

/// A full sync begins: until it ends, the device may lack events it missed.
pub(crate) fn begin_sync(store: &impl LocalStore) -> Result<(), CoreError> {
  if store.get(Table::CountHints, SYNCING_KEY)?.is_none() {
    store.put(Table::CountHints, SYNCING_KEY, b"1")?;
  }
  Ok(())
}

/// A full sync ended: `caught_up` names, of the conversations it looked at, those it caught up to
/// the server's head.
pub(crate) fn finish_sync(
  store: &impl LocalStore,
  looked_at: impl IntoIterator<Item = ConversationId>,
  caught_up: &BTreeSet<ConversationId>,
) -> Result<(), CoreError> {
  for conversation in looked_at {
    let is_caught_up = caught_up.contains(&conversation);
    update(store, conversation, |basis| basis.is_caught_up = is_caught_up)?;
  }
  if store.get(Table::CountHints, SYNCING_KEY)?.is_some() {
    store.delete(Table::CountHints, SYNCING_KEY)?;
  }
  Ok(())
}

/// Fills the caught-up flags of a store from before the hints, once, from the conversations the
/// last full sync left followed: a resumed session runs no full sync, and without them every
/// conversation would show the server's number until the next one. Later starts read one record.
pub fn fill_once(store: &impl LocalStore) -> Result<(), CoreError> {
  if store.get(Table::SyncState, FILLED_KEY)?.is_some() {
    return Ok(());
  }
  let followed = crate::client::heads::stored_followed(store)?;
  crate::store::write_group(store, || -> Result<(), CoreError> {
    for conversation in &followed {
      update(store, *conversation, |basis| basis.is_caught_up = true)?;
    }
    records::put_json(store, Table::SyncState, FILLED_KEY, &true)
  })
}

/// `conversation`'s local history is gone: it isn't caught up until a full sync caught it up again.
pub(crate) fn stop_following(store: &impl LocalStore, conversation: ConversationId) -> Result<(), CoreError> {
  update(store, conversation, |basis| basis.is_caught_up = false)
}

/// Changes `conversation`'s record; written only when it changed, removed when it holds nothing.
fn update(
  store: &impl LocalStore,
  conversation: ConversationId,
  change: impl FnOnce(&mut CountBasis),
) -> Result<(), CoreError> {
  let before = basis(store, conversation)?;
  let mut after = before;
  change(&mut after);
  if after == before {
    return Ok(());
  }
  let key = conversation.to_string();
  if after == CountBasis::default() {
    store.delete(Table::CountHints, &key)?;
    return Ok(());
  }
  records::put_json(store, Table::CountHints, &key, &after)
}

fn is_false(value: &bool) -> bool {
  !value
}

#[cfg(test)]
#[cfg(feature = "ui")]
mod tests {
  use teamcraft_proto::ConversationUnread;

  use super::*;
  use crate::client::history_gaps::{Gap, GapsRecord};
  use crate::row_flags::UnreadRules;
  use crate::store::MemoryStore;
  use crate::unread_rule::UnreadBoundary;
  use crate::unread_rule::tests::{ME, PEER, id, rule, text};

  /// The conversation of `crate::unread_rule::tests::text`.
  const CONVERSATION: i64 = 10;

  mod shown {
    use super::*;

    #[test]
    fn a_complete_conversation_shows_what_the_device_counts() {
      let store = store_with_rows(1..=5);
      caught_up(&store);
      hint(&store, 40, 7, Some(5));
      assert_eq!(
        shown(&store, Some(2)),
        tally(3, 0),
        "the server's 40 doesn't stand"
      );
    }

    /// A push before the sync: the device holds the pushed row only.
    #[test]
    fn a_conversation_not_caught_up_shows_the_hint_and_the_rows_after_it() {
      let store = store_with_rows(6..=7);
      hint(&store, 40, 2, Some(5));
      assert_eq!(shown(&store, Some(1)), tally(42, 2));
    }

    /// A long absence: the resume window expired, a full sync runs.
    #[test]
    fn a_full_sync_under_way_makes_no_conversation_complete() {
      let store = store_with_rows(1..=3);
      caught_up(&store);
      hint(&store, 40, 0, Some(3));
      begin_sync(&store).unwrap();
      assert_eq!(shown(&store, Some(1)).rows, 40);
      finish_sync(&store, [conversation()], &BTreeSet::from([conversation()])).unwrap();
      assert_eq!(
        shown(&store, Some(1)).rows,
        2,
        "after catch-up the local count wins"
      );
    }

    /// A busy channel the catch-up read only the newest page of.
    #[test]
    fn a_hole_after_the_read_position_makes_it_incomplete() {
      let store = store_with_rows((1..=2).chain(50..=52));
      caught_up(&store);
      hint(&store, 40, 0, Some(52));
      gap(&store, 2, Some(50));
      assert_eq!(shown(&store, Some(1)).rows, 40);
    }

    #[test]
    fn a_hole_before_the_read_position_doesn_t() {
      let store = store_with_rows((1..=2).chain(50..=52));
      caught_up(&store);
      hint(&store, 40, 0, Some(52));
      gap(&store, 2, Some(50));
      assert_eq!(shown(&store, Some(50)).rows, 2);
    }

    #[test]
    fn a_hole_with_nothing_held_after_it_is_incomplete_wherever_the_read_is() {
      let store = store_with_rows(1..=2);
      caught_up(&store);
      hint(&store, 9, 0, None);
      gap(&store, 2, None);
      assert_eq!(shown(&store, Some(2)).rows, 9);
    }

    /// Server and device count differently (keyword mentions): the device's never goes below.
    #[test]
    fn a_keyword_mention_the_server_can_t_see_still_shows() {
      let store = MemoryStore::new();
      store.upsert_message(&text(1, PEER, "time to deploy")).unwrap();
      hint(&store, 1, 0, Some(1));
      assert_eq!(shown(&store, None), tally(1, 1));
    }

    #[test]
    fn a_hint_older_than_the_rows_held_never_hides_them() {
      let store = store_with_rows(1..=4);
      hint(&store, 0, 0, Some(4));
      assert_eq!(shown(&store, None).rows, 4);
    }

    #[test]
    fn read_past_what_the_server_counted_shows_the_device_s_count() {
      let store = store_with_rows(1..=6);
      hint(&store, 30, 0, Some(3));
      assert_eq!(shown(&store, Some(4)).rows, 2);
    }

    #[test]
    fn a_mark_unread_is_the_device_s_own_boundary() {
      let store = store_with_rows(1..=3);
      hint(&store, 30, 0, Some(3));
      let local = tally(2, 0);
      let boundary = UnreadBoundary::new(Some(sid(2)), Some(sid(3)));
      let shown = shown_tally(&store, None, conversation(), || boundary.start(), local, None).unwrap();
      assert_eq!(shown, local);
    }

    #[test]
    fn without_a_range_count_the_hint_or_the_local_count_stands() {
      let store = store_with_rows(4..=6);
      hint(&store, 2, 0, Some(3));
      let boundary = UnreadBoundary::new(None, Some(sid(1)));
      let shown = shown_tally(
        &store,
        None,
        conversation(),
        || boundary.start(),
        tally(3, 0),
        None,
      )
      .unwrap();
      assert_eq!(shown.rows, 3);
    }

    /// The web's sealed store counts no range: a keyword mention still shows red there.
    #[test]
    fn without_a_range_count_a_keyword_mention_still_shows() {
      let store = MemoryStore::new();
      store.upsert_message(&text(1, PEER, "time to deploy")).unwrap();
      hint(&store, 3, 0, Some(1));
      let boundary = UnreadBoundary::new(None, None);
      let shown = shown_tally(
        &store,
        None,
        conversation(),
        || boundary.start(),
        tally(1, 1),
        None,
      )
      .unwrap();
      assert_eq!(shown, tally(3, 1));
    }

    /// The store the desktop and the phones run: the rows after the hint come from the flags.
    #[cfg(all(feature = "sqlcipher", not(target_arch = "wasm32")))]
    #[test]
    fn sqlcipher_counts_the_rows_after_the_hint_from_its_index() {
      use std::sync::Arc;

      use rand_core::OsRng;
      use teamcraft_crypto::secret::SymmetricKey;

      use crate::store::{SqlCipherStore, StaticKeySource};

      let store =
        SqlCipherStore::open_in_memory(&StaticKeySource::new(SymmetricKey::generate(&mut OsRng))).unwrap();
      let rules = Arc::new(UnreadRules::new(rule(), None));
      store.set_row_classifier(rules.clone()).unwrap();
      for n in 1..=6 {
        store.upsert_message(&text(n, PEER, "hello")).unwrap();
      }
      store.upsert_message(&text(7, PEER, "deploy now")).unwrap();
      hint(&store, 20, 1, Some(5));
      let boundary = UnreadBoundary::new(None, Some(sid(1)));
      let local = rules.unread_tally(&store, conversation(), boundary).unwrap();
      let count_after = |through: MessageId| {
        rules.unread_tally(&store, conversation(), UnreadBoundary::new(None, Some(through)))
      };
      let shown = shown_tally(
        &store,
        None,
        conversation(),
        || boundary.start(),
        local,
        Some(&count_after),
      )
      .unwrap();
      assert_eq!(
        shown,
        tally(22, 2),
        "20 counted by the server, rows 6 and 7 after it"
      );
    }

    #[test]
    fn no_hint_shows_the_device_s_count() {
      let store = store_with_rows(1..=3);
      assert_eq!(shown(&store, None).rows, 3);
    }
  }

  mod writes {
    use super::*;

    #[test]
    fn get_unread_zeroes_what_it_doesn_t_list_and_drops_the_old_record() {
      let store = MemoryStore::new();
      let (listed, known, kept) = (id(10), id(11), id(12));
      hint_of(&store, kept, 3);
      store.put(Table::Unread, LEGACY_UNREAD_KEY, b"{}").unwrap();
      let answer = UnreadResponse {
        conversations: vec![ConversationUnread {
          conversation_id: listed,
          unread_count: 4,
          mention_count: 9,
        }],
        unread_thread_count: 0,
        thread_mention_count: 0,
        maybe_max_counted: None,
        maybe_counted_through: Some(id(77)),
      };
      save_server_counts(&store, &answer, [known]).unwrap();
      let hint_of = |conversation| basis(&store, conversation).unwrap().maybe_hint.unwrap();
      assert_eq!((hint_of(listed).unread, hint_of(listed).mentions), (4, 4));
      assert_eq!(hint_of(listed).maybe_counted_through, Some(id(77)));
      assert_eq!(hint_of(known).unread, 0);
      assert_eq!(hint_of(kept).unread, 0);
      assert!(is_server_read(&store, known).unwrap());
      assert!(store.get(Table::Unread, LEGACY_UNREAD_KEY).unwrap().is_none());
    }

    /// The `unread_update` event comes after the messages the server counted.
    #[test]
    fn an_unread_update_covers_the_rows_held() {
      let store = store_with_rows(1..=5);
      note_server_counts(&store, conversation(), 2, 1).unwrap();
      let hint = basis(&store, conversation()).unwrap().maybe_hint.unwrap();
      // The newest row held is the user's own (`store_with_rows`).
      assert_eq!(hint.maybe_counted_through, Some(sid(1_000)));
      assert_eq!(shown(&store, Some(3)), tally(2, 1));
    }

    #[test]
    fn a_read_here_zeroes_the_hint_before_the_server_confirms() {
      let store = store_with_rows(1..=5);
      hint(&store, 40, 3, Some(2));
      note_read_here(&store, conversation(), Some(sid(5))).unwrap();
      assert_eq!(shown(&store, Some(5)), tally(0, 0));
    }

    #[test]
    fn a_conversation_whose_history_went_is_no_longer_caught_up() {
      let store = MemoryStore::new();
      caught_up(&store);
      stop_following(&store, conversation()).unwrap();
      assert_eq!(basis(&store, conversation()).unwrap(), CountBasis::default());
      assert!(
        store.list(Table::CountHints).unwrap().is_empty(),
        "an empty record goes"
      );
    }

    /// The UI's totals take only the conversations a change names (docs/unread-model.md §4.5): a
    /// `GET /unread` answer or an `unread_update` names the conversations whose hint moved, never
    /// every conversation.
    #[test]
    fn a_server_answer_moves_only_the_conversations_whose_hint_changed() {
      let store = crate::store::TrackedStore::new(MemoryStore::new());
      let (busy, quiet) = (id(10), id(11));
      save_server_counts(&store, &answer(&[(busy, 2), (quiet, 1)]), []).unwrap();
      store.take_changes();

      save_server_counts(&store, &answer(&[(busy, 5), (quiet, 1)]), [busy, quiet]).unwrap();
      let changes = store.take_changes();
      assert_eq!(changes.conversations, BTreeSet::from([busy]));
      assert!(!changes.is_everything && !changes.is_live);

      note_server_counts(&store, quiet, 0, 0).unwrap();
      let changes = store.take_changes();
      assert_eq!(changes.conversations, BTreeSet::from([quiet]));
      assert!(!changes.is_everything);

      save_server_counts(&store, &answer(&[(busy, 5)]), [busy, quiet]).unwrap();
      assert_eq!(
        store.take_changes(),
        crate::store::StoreChanges::default(),
        "the same answer again moves nothing"
      );
    }

    /// The upgrade: a resumed session runs no full sync, so the followed set is taken over once.
    #[test]
    fn a_store_from_before_takes_the_followed_conversations_once() {
      let store = MemoryStore::new();
      store
        .put(Table::SyncState, "seen_heads", br#"{"followed":["10"]}"#)
        .unwrap();
      fill_once(&store).unwrap();
      assert!(basis(&store, conversation()).unwrap().is_caught_up);
      stop_following(&store, conversation()).unwrap();
      fill_once(&store).unwrap();
      assert!(!basis(&store, conversation()).unwrap().is_caught_up, "once only");
    }

    #[test]
    fn the_record_keeps_its_wire_form() {
      let basis = CountBasis {
        maybe_hint: Some(ServerHint {
          unread: 3,
          mentions: 1,
          maybe_counted_through: Some(id(7)),
        }),
        is_caught_up: true,
      };
      assert_eq!(
        serde_json::to_value(basis).unwrap(),
        serde_json::json!({ "hint": { "unread": 3, "mentions": 1, "counted_through": "7" }, "is_caught_up": true })
      );
    }
  }

  fn shown(store: &MemoryStore, maybe_read: Option<i64>) -> UnreadTally {
    let rules = UnreadRules::new(rule(), None);
    let boundary = UnreadBoundary::new(None, maybe_read.map(sid));
    let local = rules.unread_tally(store, conversation(), boundary).unwrap();
    let count_after = |through: MessageId| {
      rules.unread_tally(store, conversation(), UnreadBoundary::new(None, Some(through)))
    };
    let looked_up = shown_tally(
      store,
      None,
      conversation(),
      || boundary.start(),
      local,
      Some(&count_after),
    )
    .unwrap();
    let known = KnownHints::read(store).unwrap();
    let from_memory = shown_tally(
      store,
      Some(&known),
      conversation(),
      || boundary.start(),
      local,
      Some(&count_after),
    )
    .unwrap();
    assert_eq!(
      from_memory, looked_up,
      "the hints read at once answer like a lookup"
    );
    looked_up
  }

  /// A `GET /unread` answer counting these conversations' unread messages.
  fn answer(counts: &[(ConversationId, u32)]) -> UnreadResponse {
    UnreadResponse {
      conversations: counts
        .iter()
        .map(|(conversation, unread_count)| ConversationUnread {
          conversation_id: *conversation,
          unread_count: *unread_count,
          mention_count: 0,
        })
        .collect(),
      unread_thread_count: 0,
      thread_mention_count: 0,
      maybe_max_counted: None,
      maybe_counted_through: None,
    }
  }

  fn store_with_rows(rows: impl IntoIterator<Item = i64>) -> MemoryStore {
    let store = MemoryStore::new();
    for n in rows {
      store.upsert_message(&text(n, PEER, "hello")).unwrap();
    }
    // One own row, which never counts.
    store.upsert_message(&text(1_000, ME, "mine")).unwrap();
    store
  }

  fn hint(store: &impl LocalStore, unread: u32, mentions: u32, maybe_through: Option<i64>) {
    update(store, conversation(), |basis| {
      basis.maybe_hint = Some(ServerHint {
        unread,
        mentions,
        maybe_counted_through: maybe_through.map(sid),
      });
    })
    .unwrap();
  }

  fn hint_of(store: &MemoryStore, conversation: ConversationId, unread: u32) {
    update(store, conversation, |basis| {
      basis.maybe_hint = Some(ServerHint {
        unread,
        ..ServerHint::default()
      });
    })
    .unwrap();
  }

  fn caught_up(store: &MemoryStore) {
    finish_sync(store, [conversation()], &BTreeSet::from([conversation()])).unwrap();
  }

  fn gap(store: &MemoryStore, after: i64, maybe_before: Option<i64>) {
    let record = GapsRecord {
      gaps: vec![Gap {
        after: sid(after),
        maybe_before: maybe_before.map(sid),
      }],
      ..GapsRecord::default()
    };
    history_gaps::write_record(store, conversation(), &record).unwrap();
  }

  fn tally(rows: usize, mentions: usize) -> UnreadTally {
    UnreadTally { rows, mentions }
  }

  fn conversation() -> ConversationId {
    id(CONVERSATION)
  }

  /// The server ID of row `n` of `crate::unread_rule::tests::text`.
  fn sid(n: i64) -> MessageId {
    id(1_000 + n)
  }
}
