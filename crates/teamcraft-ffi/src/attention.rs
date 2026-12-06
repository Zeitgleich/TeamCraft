//! The totals and rows of docs/unread-model.md §4.5 for the apps: the app badge, Chats, each
//! space's rail entry, and what each conversation's row shows, decided by
//! `teamcraft_core::attention` as on desktop and web. Kept per changed conversation, so reading
//! them costs what changed since the last read, not a pass over every conversation.

use teamcraft_core::attention::{AttentionTotals as TotalsRule, RowAttention};
use teamcraft_core::notified;
use teamcraft_core::store::StoreChanges;
use teamcraft_proto::ConversationId;

use crate::reads::{Reads, Slice};
use crate::row_badge::RowBadge;

/// The numbers outside the rows: the app badge, Chats and each space's rail entry, in messages.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct AttentionTotals {
  /// Changes whenever a number here does.
  pub revision: u64,
  /// The app's badge (launcher, icon).
  pub app_badge: u32,
  /// Chats: mentions outside spaces plus unread DMs and group DMs that aren't muted.
  pub chats: u32,
  /// Chats' rule over every conversation: the list layout's Home, which lists the channels too.
  pub everywhere: u32,
  /// The mentions in the spaces' channels: Home's number where it lists the spaces.
  pub space_mentions: u32,
  /// Mentions in every listed conversation, muted ones too: the Activity tab.
  pub mentions: u32,
  /// Plain unread messages of channels that aren't muted: the "something new" dot next to a
  /// number that counts only mentions.
  pub quiet: u32,
  /// The spaces with something to count.
  pub spaces: Vec<SpaceAttention>,
}

/// A space's rail entry.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct SpaceAttention {
  pub space_id: String,
  /// The red numbers of its channels' rows, added up.
  pub count: u32,
  pub mention_count: u32,
}

/// The rows that changed since a revision, and the revision to ask from next.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct AttentionRows {
  pub revision: u64,
  pub rows: Vec<AttentionRow>,
}

/// What one conversation's row shows.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct AttentionRow {
  pub conversation_id: String,
  /// The number next to the name; `None` when nothing is unread.
  pub maybe_badge: Option<RowBadge>,
  /// A mention, or unread messages in a conversation that isn't muted.
  pub is_unread: bool,
  pub is_muted: bool,
}

// Each answers once the snapshot read every entry, a slice at a time ([`Reads::snapshot_slice`],
// which took the store's changes): the first read of a process (a start, a push) reads them all.
impl Reads {
  pub(crate) fn attention_totals(&mut self) -> Slice<AttentionTotals> {
    self.snapshot_slice(|reads| {
      let security = reads.security_snapshot()?;
      let account = reads.account_mut()?;
      let (backend, snapshots) = account.parts();
      Ok(AttentionTotals::from(snapshots.attention_totals(
        backend,
        StoreChanges::default(),
        || Some(security),
      )))
    })
  }

  /// The app icon badge after a push (docs/unread-model.md §4.6): the device's own count, with the
  /// messages pushes announced that the store doesn't hold yet counted as if it did (the preview
  /// never stores them; the sync does). `None` while nothing could be counted: the badge stays.
  pub(crate) fn push_badge(&mut self) -> Slice<Option<u32>> {
    self.snapshot_slice(|reads| {
      let security = reads.security_snapshot()?;
      let pending = notified::pending_counts(&reads.store)?;
      let account = reads.account_mut()?;
      let (backend, snapshots) = account.parts();
      Ok(snapshots.attention_app_badge_with(backend, StoreChanges::default(), || Some(security), pending))
    })
  }

  pub(crate) fn attention_since(&mut self, revision: u64) -> Slice<AttentionRows> {
    self.snapshot_slice(move |reads| {
      let security = reads.security_snapshot()?;
      let account = reads.account_mut()?;
      let (backend, snapshots) = account.parts();
      let (next, rows) =
        snapshots.attention_since(backend, StoreChanges::default(), || Some(security), revision);
      Ok(AttentionRows {
        revision: next,
        rows: rows.into_iter().map(AttentionRow::from).collect(),
      })
    })
  }
}

impl From<TotalsRule> for AttentionTotals {
  fn from(totals: TotalsRule) -> Self {
    Self {
      revision: totals.revision,
      app_badge: totals.app_badge,
      chats: totals.chats,
      everywhere: totals.everywhere(),
      space_mentions: totals.all_spaces().mention_count,
      mentions: totals.mentions,
      quiet: totals.quiet,
      spaces: totals
        .per_space
        .into_iter()
        .map(|(space, attention)| SpaceAttention {
          space_id: space.to_string(),
          count: attention.count,
          mention_count: attention.mention_count,
        })
        .collect(),
    }
  }
}

impl From<(ConversationId, RowAttention)> for AttentionRow {
  fn from((conversation, row): (ConversationId, RowAttention)) -> Self {
    Self {
      conversation_id: conversation.to_string(),
      maybe_badge: row.maybe_badge.map(RowBadge::from),
      is_unread: row.is_unread,
      is_muted: row.is_muted,
    }
  }
}
