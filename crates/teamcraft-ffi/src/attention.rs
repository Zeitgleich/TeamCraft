//! The totals and rows of docs/unread-model.md §4.5 for the apps: the app badge, Chats, each
//! space's rail entry, and what each conversation's row shows, decided by
//! `teamcraft_core::attention` as on desktop and web. Kept per changed conversation, so reading
//! them costs what changed since the last read, not a pass over every conversation.

use teamcraft_core::attention::{AttentionTotals as TotalsRule, RowAttention};
use teamcraft_proto::ConversationId;

use crate::error::TeamCraftError;
use crate::reads::Reads;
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

impl Reads {
  pub(crate) fn attention_totals(&mut self) -> Result<AttentionTotals, TeamCraftError> {
    let security = self.security_snapshot()?;
    let changes = self.store.take_changes();
    let account = self.account_mut()?;
    let (backend, snapshots) = account.parts();
    Ok(AttentionTotals::from(snapshots.attention_totals(
      backend,
      changes,
      || Some(security),
    )))
  }

  pub(crate) fn attention_since(&mut self, revision: u64) -> Result<AttentionRows, TeamCraftError> {
    let security = self.security_snapshot()?;
    let changes = self.store.take_changes();
    let account = self.account_mut()?;
    let (backend, snapshots) = account.parts();
    let (next, rows) = snapshots.attention_since(backend, changes, || Some(security), revision);
    Ok(AttentionRows {
      revision: next,
      rows: rows.into_iter().map(AttentionRow::from).collect(),
    })
  }
}

impl From<TotalsRule> for AttentionTotals {
  fn from(totals: TotalsRule) -> Self {
    Self {
      revision: totals.revision,
      app_badge: totals.app_badge,
      chats: totals.chats,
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
