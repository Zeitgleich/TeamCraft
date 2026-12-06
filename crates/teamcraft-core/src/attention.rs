//! What people see of the unread counts (docs/unread-model.md §4.5): the one place that turns a
//! conversation's counts into a row's number and tone, and the counts of all conversations into the
//! totals of the rail, the bottom bar, the app badge and the tab title. The activity feed counts
//! entries, not messages, and keeps its own rule (`ActivityFeed::badge_count`).
//!
//! The stored counts don't depend on mute, notification levels, integration channels or archiving
//! (§4.2); those apply here, so a changed preference changes every badge at once without a
//! recount. [`RowAttention::of`] is the row rule, [`AttentionLedger`] keeps the totals in memory
//! and updates them per changed conversation, never by walking every conversation per change.
//!
//! Mute comes from one merged source: what the server's membership says (the conversation's own
//! setting and its space's, mute times included) and what the user's synced preferences say, which
//! a device may know before the server confirmed it. The host hands both in
//! ([`AttentionInput::is_muted_by_server`], [`AttentionInput::own`], [`AttentionInput::space`]);
//! nothing else ORs mutes on.
//!
//! The app badge counts messages (§7, decision 4): every unread message of a conversation at "all
//! messages", DMs and group DMs at any level, mentions elsewhere; muted and integration channels
//! count only their mentions, archived ones nothing. "Count muted conversations" (decision 8,
//! default off) counts a muted conversation like any other.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use teamcraft_proto::{ConversationId, SpaceId};

use crate::notified::PendingCounts;
use crate::row_badge::{RowBadge, RowBadgeTone, row_badge};

/// The synced setting "Count muted conversations" (notifications.md, "Badges").
pub const COUNTS_MUTED_SETTING_KEY: &str = "notifications.counts_muted_conversations";
/// The synced setting of the level conversations notify at unless they have their own.
pub const DEFAULT_LEVEL_SETTING_KEY: &str = "notifications.desktop";

/// What a conversation shows next to its name, by the user's settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowAttention {
  /// The number and tone next to the name; `None` when nothing is unread.
  pub maybe_badge: Option<RowBadge>,
  /// The one "is unread" predicate: a mention, or unread messages in a conversation that isn't
  /// muted. A muted conversation with only plain unread messages shows them grey and isn't.
  pub is_unread: bool,
  /// Muted by the server's membership or by the user's preferences.
  pub is_muted: bool,
  /// Unread messages as shown: an integration channel shows them only at its own "all messages".
  pub unread: u32,
  pub mentions: u32,
}

/// Which conversations a [`RowAttention`] rule distinguishes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AttentionKind {
  /// A DM or group DM: notifies at "mentions" too.
  Direct,
  /// A public or private channel.
  Channel,
  /// Logs, bots and webhooks: notify only for mentions unless set to "all messages" themselves.
  Integration,
}

/// Which messages notify.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttentionLevel {
  #[default]
  All,
  Mentions,
  Nothing,
}

/// A conversation's or a space's own notification choice; the default is "none made".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LevelChoice {
  pub maybe_level: Option<AttentionLevel>,
  /// A mute time that has not passed.
  pub is_muted: bool,
}

/// What applies to every conversation: the synced preferences that are not per conversation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AttentionPolicy {
  /// The level of a conversation without a choice of its own or of its space.
  pub default_level: AttentionLevel,
  /// "Count muted conversations": a muted conversation counts on the totals like any other.
  pub counts_muted_conversations: bool,
}

/// What [`RowAttention::of`] reads of one conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttentionInput {
  pub id: ConversationId,
  /// `None` for DMs, group DMs and conversations outside spaces.
  pub maybe_space: Option<SpaceId>,
  pub kind: AttentionKind,
  /// Unread messages and mentions as the store counts them.
  pub unread: u32,
  pub mentions: u32,
  pub is_archived: bool,
  /// What the server's membership says: the conversation's own level "none" or mute time, or its
  /// space's for a conversation the member never configured.
  pub is_muted_by_server: bool,
  /// The conversation's own choice, as the preferences on this device know it.
  pub own: LevelChoice,
  /// Its space's choice; the default for a conversation outside spaces.
  pub space: LevelChoice,
}

/// The totals the rail, the bottom bar, the app badge and the tab title show.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttentionTotals {
  /// Changes whenever a number below does.
  pub revision: u64,
  /// What each space's rail entry counts: its own channels, never the DMs it lists (#701).
  pub per_space: BTreeMap<SpaceId, SpaceAttention>,
  /// Chats: mentions everywhere outside spaces plus unread DMs and group DMs that aren't muted.
  pub chats: u32,
  /// The app's badge (dock, taskbar, tray, launcher, icon), in messages.
  pub app_badge: u32,
  /// The "(N)" in the browser tab's title and its dot: the app badge's number.
  pub tab_title: u32,
  /// Mentions in every listed conversation, muted ones too: the phones' Activity tab.
  pub mentions: u32,
  /// Plain unread messages of channels that aren't muted: the "something new" dot of a list whose
  /// number counts only mentions (the phones' Home tab).
  pub quiet: u32,
}

/// A space's rail entry: the sum of the red numbers its channels' rows show, and the mentions in
/// them for the accessible name.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceAttention {
  pub count: u32,
  pub mention_count: u32,
}

/// The totals of one list (a collapsed sidebar section): the loud number (mentions and unread DMs,
/// as Chats counts them) and the quiet one (plain unread messages of channels that aren't muted).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ListAttention {
  pub loud: u32,
  pub quiet: u32,
}

/// The [`AttentionTotals`] kept in memory, with each conversation's part, so a changed conversation
/// costs its own part and nothing of the others.
#[derive(Debug, Default)]
pub struct AttentionLedger {
  policy: AttentionPolicy,
  entries: BTreeMap<ConversationId, Entry>,
  /// Entries by the revision they last changed at, for [`Self::rows_since`].
  by_revision: BTreeMap<u64, ConversationId>,
  sums: Sums,
  /// Bumped by every entry that changed; [`Self::rows_since`] answers from it.
  revision: u64,
  totals_revision: u64,
  /// How often a row was decided, for the tests that the ledger's cost follows the changes.
  evaluations: u64,
}

#[derive(Clone, Copy, Debug)]
struct Entry {
  input: AttentionInput,
  row: RowAttention,
  part: Part,
  changed_at: u64,
}

/// One conversation's part of the totals.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Part {
  maybe_space: Option<SpaceId>,
  app: u32,
  /// Chats' rule: mentions, plus unread messages of a DM that isn't muted.
  loud: u32,
  quiet: u32,
  /// The red number of the row, by the totals' mute.
  red: u32,
  mentions: u32,
}

/// Sums wide enough that adding and taking away parts never saturates.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Sums {
  app: u64,
  chats: u64,
  mentions: u64,
  quiet: u64,
  per_space: BTreeMap<SpaceId, (u64, u64)>,
}

impl RowAttention {
  /// The row of `input`: the integration rule, the mute merge, the number and the
  /// tone ([`row_badge`]) and whether it is unread.
  pub fn of(input: &AttentionInput) -> Self {
    let resolved = input.resolved();
    let is_muted = input.is_muted_by_server || resolved.mutes();
    let unread =
      if input.kind == AttentionKind::Integration && input.own.maybe_level != Some(AttentionLevel::All) {
        0
      } else {
        input.unread
      };
    Self {
      maybe_badge: row_badge(unread, input.mentions, is_muted),
      is_unread: input.mentions > 0 || (unread > 0 && !is_muted),
      is_muted,
      unread,
      mentions: input.mentions,
    }
  }

  /// Whether the row's number is red.
  pub fn is_loud(&self) -> bool {
    self
      .maybe_badge
      .is_some_and(|badge| badge.tone == RowBadgeTone::Red)
  }
}

impl AttentionInput {
  /// What applies: the conversation's own choice if it made one, else its space's.
  fn resolved(&self) -> LevelChoice {
    if self.own.is_set() || self.maybe_space.is_none() {
      self.own
    } else {
      self.space
    }
  }

  /// The level the conversation notifies at.
  fn level(&self, policy: &AttentionPolicy) -> AttentionLevel {
    self.resolved().maybe_level.unwrap_or(policy.default_level)
  }
}

impl LevelChoice {
  fn is_set(&self) -> bool {
    self.maybe_level.is_some() || self.is_muted
  }

  fn mutes(&self) -> bool {
    self.is_muted || self.maybe_level == Some(AttentionLevel::Nothing)
  }
}

impl AttentionTotals {
  /// The sum of every space's rail entry: the "all spaces" entry of the grouped sidebar.
  pub fn all_spaces(&self) -> SpaceAttention {
    self
      .per_space
      .values()
      .fold(SpaceAttention::default(), |sum, space| SpaceAttention {
        count: sum.count.saturating_add(space.count),
        mention_count: sum.mention_count.saturating_add(space.mention_count),
      })
  }

  /// One space's rail entry; nothing for a space without unread channels.
  pub fn space(&self, space: SpaceId) -> SpaceAttention {
    self.per_space.get(&space).copied().unwrap_or_default()
  }

  /// Chats' rule over every conversation: the list layout's Chats, which lists the channels too.
  pub fn everywhere(&self) -> u32 {
    self.chats.saturating_add(self.all_spaces().mention_count)
  }
}

impl ListAttention {
  /// The totals of `inputs`, by the same parts as [`AttentionTotals`].
  pub fn of<'a>(inputs: impl IntoIterator<Item = &'a AttentionInput>, policy: &AttentionPolicy) -> Self {
    inputs.into_iter().fold(Self::default(), |sum, input| {
      let part = Part::of(input, &RowAttention::of(input), policy);
      Self {
        loud: sum.loud.saturating_add(part.loud),
        quiet: sum.quiet.saturating_add(part.quiet),
      }
    })
  }
}

impl Part {
  fn of(input: &AttentionInput, row: &RowAttention, policy: &AttentionPolicy) -> Self {
    if input.is_archived {
      // No list row to clear it from.
      return Self {
        maybe_space: input.maybe_space,
        ..Self::default()
      };
    }
    let counts_as_muted = row.is_muted && !policy.counts_muted_conversations;
    let every = row.unread.max(row.mentions);
    let app = if counts_as_muted {
      row.mentions
    } else {
      match input.kind {
        AttentionKind::Direct => every,
        AttentionKind::Integration => row.mentions,
        AttentionKind::Channel if input.level(policy) == AttentionLevel::All => every,
        AttentionKind::Channel => row.mentions,
      }
    };
    let loud = if input.kind == AttentionKind::Direct && !counts_as_muted {
      every
    } else {
      row.mentions
    };
    let quiet = if row.is_muted || input.kind == AttentionKind::Direct {
      0
    } else {
      row.unread.saturating_sub(row.mentions)
    };
    let red = row_badge(row.unread, row.mentions, counts_as_muted)
      .filter(|badge| badge.tone == RowBadgeTone::Red)
      .map_or(0, |badge| badge.count);
    Self {
      maybe_space: input.maybe_space,
      app,
      loud,
      quiet,
      red,
      mentions: row.mentions,
    }
  }
}

impl AttentionLedger {
  pub fn new(policy: AttentionPolicy) -> Self {
    Self {
      policy,
      ..Self::default()
    }
  }

  pub fn policy(&self) -> AttentionPolicy {
    self.policy
  }

  /// Takes another policy: every row is decided again from what the ledger holds, without a read.
  pub fn set_policy(&mut self, policy: AttentionPolicy) {
    if policy == self.policy {
      return;
    }
    self.policy = policy;
    let inputs: Vec<AttentionInput> = self.entries.values().map(|entry| entry.input).collect();
    for input in inputs {
      self.update(input);
    }
  }

  /// Takes a conversation's new state: O(1) besides the map lookups.
  pub fn update(&mut self, input: AttentionInput) {
    self.evaluations += 1;
    let row = RowAttention::of(&input);
    let part = Part::of(&input, &row, &self.policy);
    let maybe_before = self.entries.get(&input.id).copied();
    if let Some(before) = maybe_before {
      if before.input == input && before.row == row && before.part == part {
        return;
      }
      self.by_revision.remove(&before.changed_at);
      self.take(&before.part);
    }
    self.add(&part);
    self.revision += 1;
    self.by_revision.insert(self.revision, input.id);
    self.entries.insert(
      input.id,
      Entry {
        input,
        row,
        part,
        changed_at: self.revision,
      },
    );
    if maybe_before.is_none_or(|before| before.part != part) {
      self.totals_revision += 1;
    }
  }

  /// Forgets a conversation (left, deleted).
  pub fn remove(&mut self, conversation: ConversationId) {
    if let Some(before) = self.entries.remove(&conversation) {
      self.by_revision.remove(&before.changed_at);
      self.take(&before.part);
      self.revision += 1;
      if before.part != Part::default() {
        self.totals_revision += 1;
      }
    }
  }

  /// Keeps exactly `inputs`: the first read, or after a change of everything.
  pub fn replace_all(&mut self, inputs: impl IntoIterator<Item = AttentionInput>) {
    let mut gone: BTreeSet<ConversationId> = self.entries.keys().copied().collect();
    for input in inputs {
      gone.remove(&input.id);
      self.update(input);
    }
    for conversation in gone {
      self.remove(conversation);
    }
  }

  /// The totals as they stand: O(spaces).
  pub fn totals(&self) -> AttentionTotals {
    let app_badge = clamp(self.sums.app);
    AttentionTotals {
      revision: self.totals_revision,
      per_space: self
        .sums
        .per_space
        .iter()
        .map(|(space, (count, mentions))| {
          (
            *space,
            SpaceAttention {
              count: clamp(*count),
              mention_count: clamp(*mentions),
            },
          )
        })
        .collect(),
      chats: clamp(self.sums.chats),
      app_badge,
      tab_title: app_badge,
      mentions: clamp(self.sums.mentions),
      quiet: clamp(self.sums.quiet),
    }
  }

  /// The app badge with messages the device was told of but doesn't hold yet (a push's,
  /// docs/unread-model.md §4.6), each counted by the rule as if it were stored: O(pending). A
  /// conversation the ledger doesn't know yet (new to the device) counts them as a DM would; the
  /// server pushes it only where it notifies.
  pub fn app_badge_with(&self, pending: impl IntoIterator<Item = (ConversationId, PendingCounts)>) -> u32 {
    let mut sum = self.sums.app;
    for (conversation, extra) in pending {
      match self.entries.get(&conversation) {
        Some(entry) => {
          let input = AttentionInput {
            unread: entry.input.unread.saturating_add(extra.messages),
            mentions: entry.input.mentions.saturating_add(extra.mentions),
            ..entry.input
          };
          let part = Part::of(&input, &RowAttention::of(&input), &self.policy);
          sum = sum - u64::from(entry.part.app) + u64::from(part.app);
        },
        None => sum += u64::from(extra.messages.max(extra.mentions)),
      }
    }
    clamp(sum)
  }

  /// What the ledger holds of every conversation, to carry it over to another ledger.
  pub fn inputs(&self) -> Vec<AttentionInput> {
    self.entries.values().map(|entry| entry.input).collect()
  }

  /// The revision of the newest change of any row.
  pub fn revision(&self) -> u64 {
    self.revision
  }

  /// The row of a conversation the ledger holds.
  pub fn row(&self, conversation: ConversationId) -> Option<RowAttention> {
    self.entries.get(&conversation).map(|entry| entry.row)
  }

  /// The rows that changed after `revision`, oldest change first: O(changed). Conversations
  /// removed since are not listed; a reader that must know reads [`Self::row`] or starts over at 0.
  pub fn rows_since(&self, revision: u64) -> Vec<(ConversationId, RowAttention)> {
    self
      .by_revision
      .range(revision.saturating_add(1)..)
      .filter_map(|(_, conversation)| self.row(*conversation).map(|row| (*conversation, row)))
      .collect()
  }

  /// How many rows were decided since the ledger was made.
  pub fn evaluations(&self) -> u64 {
    self.evaluations
  }

  fn add(&mut self, part: &Part) {
    self.sums.app += u64::from(part.app);
    self.sums.mentions += u64::from(part.mentions);
    self.sums.quiet += u64::from(part.quiet);
    match part.maybe_space {
      None => self.sums.chats += u64::from(part.loud),
      Some(space) => {
        let sums = self.sums.per_space.entry(space).or_default();
        sums.0 += u64::from(part.red);
        sums.1 += u64::from(part.mentions);
      },
    }
  }

  fn take(&mut self, part: &Part) {
    self.sums.app -= u64::from(part.app);
    self.sums.mentions -= u64::from(part.mentions);
    self.sums.quiet -= u64::from(part.quiet);
    match part.maybe_space {
      None => self.sums.chats -= u64::from(part.loud),
      Some(space) => {
        if let Some(sums) = self.sums.per_space.get_mut(&space) {
          sums.0 -= u64::from(part.red);
          sums.1 -= u64::from(part.mentions);
          if *sums == (0, 0) {
            self.sums.per_space.remove(&space);
          }
        }
      },
    }
  }
}

fn clamp(sum: u64) -> u32 {
  u32::try_from(sum).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
  use super::*;

  use teamcraft_proto::{Id, Snowflake};

  const CONVERSATION: i64 = 1;
  const SPACE: i64 = 10;

  mod rows {
    use super::*;

    #[test]
    fn every_combination_follows_the_rules() {
      let kinds = [
        AttentionKind::Direct,
        AttentionKind::Channel,
        AttentionKind::Integration,
      ];
      let levels = [
        None,
        Some(AttentionLevel::All),
        Some(AttentionLevel::Mentions),
        Some(AttentionLevel::Nothing),
      ];
      let mut checked = 0;
      for kind in kinds {
        for own_level in levels {
          for is_server_muted in [false, true] {
            for is_pref_muted in [false, true] {
              for is_archived in [false, true] {
                for counts_muted in [false, true] {
                  for (unread, mentions) in [(0, 0), (5, 0), (5, 2), (0, 2)] {
                    let input = AttentionInput {
                      kind,
                      maybe_space: (kind != AttentionKind::Direct).then(space),
                      unread,
                      mentions,
                      is_archived,
                      is_muted_by_server: is_server_muted,
                      own: LevelChoice {
                        maybe_level: own_level,
                        is_muted: is_pref_muted,
                      },
                      ..input(kind, 0, 0)
                    };
                    let policy = AttentionPolicy {
                      default_level: AttentionLevel::All,
                      counts_muted_conversations: counts_muted,
                    };
                    expect(&input, &policy);
                    checked += 1;
                  }
                }
              }
            }
          }
        }
      }
      assert_eq!(checked, 3 * 4 * 2 * 2 * 2 * 2 * 4);
    }

    #[test]
    fn a_muted_conversation_is_grey_until_somebody_mentions_you() {
      let muted = AttentionInput {
        is_muted_by_server: true,
        ..input(AttentionKind::Channel, 7, 0)
      };
      let row = RowAttention::of(&muted);
      assert_eq!(row.maybe_badge.map(|badge| badge.tone), Some(RowBadgeTone::Quiet));
      assert!(
        !row.is_unread,
        "plain unread messages of a muted conversation are quiet"
      );
      let mentioned = RowAttention::of(&AttentionInput { mentions: 1, ..muted });
      assert!(mentioned.is_unread && mentioned.is_loud());
      assert_eq!(mentioned.maybe_badge.map(|badge| badge.count), Some(1));
    }

    #[test]
    fn the_preferences_mute_what_the_server_does_not_know_yet() {
      let row = RowAttention::of(&AttentionInput {
        own: muted(),
        ..input(AttentionKind::Channel, 3, 0)
      });
      assert!(row.is_muted);
      let by_space = RowAttention::of(&AttentionInput {
        space: muted(),
        ..spaced(1, AttentionKind::Channel, 3, 0)
      });
      assert!(by_space.is_muted, "a muted space mutes its channels");
      let own_wins = RowAttention::of(&AttentionInput {
        space: muted(),
        own: level(AttentionLevel::All),
        ..spaced(1, AttentionKind::Channel, 3, 0)
      });
      assert!(!own_wins.is_muted, "a channel's own choice ignores its space's");
    }

    #[test]
    fn an_integration_channel_shows_messages_only_at_its_own_all() {
      let quiet = RowAttention::of(&input(AttentionKind::Integration, 40, 1));
      assert_eq!(
        (quiet.unread, quiet.maybe_badge.map(|badge| badge.count)),
        (0, Some(1))
      );
      let all = RowAttention::of(&AttentionInput {
        own: level(AttentionLevel::All),
        ..input(AttentionKind::Integration, 40, 1)
      });
      assert_eq!(all.unread, 40);
    }
  }

  mod totals {
    use super::*;

    #[test]
    fn the_app_badge_counts_messages_by_the_notification_settings() {
      let mut ledger = AttentionLedger::new(AttentionPolicy::default());
      ledger.update(input_of(1, AttentionKind::Direct, 3, 0));
      ledger.update(spaced(2, AttentionKind::Channel, 4, 1));
      ledger.update(AttentionInput {
        own: level(AttentionLevel::Mentions),
        ..spaced(3, AttentionKind::Channel, 9, 2)
      });
      ledger.update(spaced(4, AttentionKind::Integration, 50, 1));
      ledger.update(AttentionInput {
        is_archived: true,
        ..input_of(5, AttentionKind::Direct, 8, 8)
      });
      let totals = ledger.totals();
      assert_eq!(totals.app_badge, 3 + 4 + 2 + 1);
      assert_eq!(totals.tab_title, totals.app_badge);
      assert_eq!(totals.chats, 3);
      assert_eq!(
        totals.space(space()),
        SpaceAttention {
          count: 4 + 9 + 1,
          mention_count: 1 + 2 + 1
        }
      );
    }

    /// The phones write the setting through their synced settings; it must be the key read here.
    #[cfg(feature = "ui")]
    #[test]
    fn the_phones_write_the_key_read_here() {
      assert_eq!(
        COUNTS_MUTED_SETTING_KEY,
        teamcraft_client_api::mobile_settings::KEY_COUNTS_MUTED_CONVERSATIONS
      );
    }

    #[test]
    fn pushed_messages_count_by_the_rule_as_if_stored() {
      let mut ledger = AttentionLedger::new(AttentionPolicy::default());
      ledger.update(input_of(1, AttentionKind::Direct, 2, 0));
      ledger.update(AttentionInput {
        own: muted(),
        ..spaced(2, AttentionKind::Channel, 0, 0)
      });
      ledger.update(AttentionInput {
        own: level(AttentionLevel::Mentions),
        ..spaced(3, AttentionKind::Channel, 0, 0)
      });
      let pending = |messages, mentions| PendingCounts { messages, mentions };
      assert_eq!(ledger.app_badge_with([]), 2);
      let badge = ledger.app_badge_with([
        // A DM counts every message.
        (id(1), pending(3, 0)),
        // A muted channel only its mentions.
        (id(2), pending(5, 1)),
        // A channel at "mentions" only its mentions.
        (id(3), pending(4, 2)),
        // A conversation new to the device, as a DM.
        (id(9), pending(2, 0)),
      ]);
      assert_eq!(badge, 2 + 3 + 1 + 2 + 2);
      // Nothing is kept: the next read starts from the stored counts again.
      assert_eq!(ledger.totals().app_badge, 2);
    }

    #[test]
    fn mentions_and_quiet_messages_follow_the_listed_rows() {
      let mut ledger = AttentionLedger::new(AttentionPolicy::default());
      ledger.update(input_of(1, AttentionKind::Direct, 3, 1));
      ledger.update(spaced(2, AttentionKind::Channel, 4, 1));
      ledger.update(AttentionInput {
        own: muted(),
        ..spaced(3, AttentionKind::Channel, 9, 2)
      });
      ledger.update(spaced(4, AttentionKind::Integration, 50, 1));
      ledger.update(AttentionInput {
        is_archived: true,
        ..input_of(5, AttentionKind::Channel, 8, 8)
      });
      let totals = ledger.totals();
      // Muted rows keep their mentions; archived ones count nothing.
      assert_eq!(totals.mentions, 1 + 1 + 2 + 1);
      // Channels that aren't muted, without their mentions; an integration's lines are quiet.
      assert_eq!(totals.quiet, 4 - 1);
      ledger.remove(id(2));
      assert_eq!((ledger.totals().mentions, ledger.totals().quiet), (4, 0));
    }

    #[test]
    fn counting_muted_conversations_counts_them_like_any_other() {
      let muted_dm = AttentionInput {
        is_muted_by_server: true,
        ..input_of(1, AttentionKind::Direct, 6, 1)
      };
      let mut ledger = AttentionLedger::new(AttentionPolicy::default());
      ledger.update(muted_dm);
      assert_eq!((ledger.totals().app_badge, ledger.totals().chats), (1, 1));
      ledger.set_policy(AttentionPolicy {
        counts_muted_conversations: true,
        ..AttentionPolicy::default()
      });
      assert_eq!((ledger.totals().app_badge, ledger.totals().chats), (6, 6));
      assert_eq!(
        ledger.row(muted_dm.id).map(|row| row.is_loud()),
        Some(true),
        "the row keeps its own rule: a mention is red"
      );
    }

    #[test]
    fn a_change_costs_its_own_conversation() {
      let mut ledger = AttentionLedger::new(AttentionPolicy::default());
      ledger.replace_all((1..=300).map(|id| spaced(id, AttentionKind::Channel, 1, 0)));
      let after_start = ledger.evaluations();
      let revision = ledger.totals().revision;
      ledger.update(spaced(7, AttentionKind::Channel, 2, 1));
      assert_eq!(
        ledger.evaluations() - after_start,
        1,
        "one conversation changed: one row decided"
      );
      assert_eq!(ledger.totals().space(space()).count, 301);
      assert!(ledger.totals().revision > revision);
      assert_eq!(ledger.rows_since(ledger.revision() - 1).len(), 1);
    }

    #[test]
    fn an_unchanged_conversation_moves_nothing() {
      let mut ledger = AttentionLedger::new(AttentionPolicy::default());
      ledger.update(input_of(1, AttentionKind::Direct, 2, 0));
      let (revision, totals) = (ledger.revision(), ledger.totals());
      ledger.update(input_of(1, AttentionKind::Direct, 2, 0));
      assert_eq!((ledger.revision(), ledger.totals()), (revision, totals));
    }

    #[test]
    fn removing_and_replacing_keeps_the_sums_exact() {
      let mut ledger = AttentionLedger::new(AttentionPolicy::default());
      ledger.update(input_of(1, AttentionKind::Direct, u32::MAX, 0));
      ledger.update(input_of(2, AttentionKind::Direct, 5, 0));
      assert_eq!(
        ledger.totals().chats,
        u32::MAX,
        "the totals saturate, the sums don't"
      );
      ledger.remove(id(1));
      assert_eq!(ledger.totals().chats, 5);
      ledger.replace_all([spaced(3, AttentionKind::Channel, 1, 1)]);
      let totals = ledger.totals();
      assert_eq!((totals.chats, totals.app_badge), (0, 1));
      assert!(ledger.row(id(2)).is_none());
    }

    #[test]
    fn a_list_sums_its_loud_and_quiet_numbers() {
      let policy = AttentionPolicy::default();
      let list = [
        input_of(1, AttentionKind::Direct, 3, 0),
        spaced(2, AttentionKind::Channel, 5, 2),
        AttentionInput {
          is_muted_by_server: true,
          ..spaced(3, AttentionKind::Channel, 9, 0)
        },
      ];
      assert_eq!(
        ListAttention::of(&list, &policy),
        ListAttention {
          loud: 3 + 2,
          quiet: 3
        }
      );
    }
  }

  /// The rules spelled out once more, plainly, for the table test.
  fn expect(input: &AttentionInput, policy: &AttentionPolicy) {
    let row = RowAttention::of(input);
    let own_mutes = input.own.is_muted || input.own.maybe_level == Some(AttentionLevel::Nothing);
    let is_muted = input.is_muted_by_server || own_mutes;
    assert_eq!(row.is_muted, is_muted, "{input:?}");
    let shown = match input.kind {
      AttentionKind::Integration if input.own.maybe_level != Some(AttentionLevel::All) => 0,
      _ => input.unread,
    };
    assert_eq!(row.unread, shown, "{input:?}");
    assert_eq!(
      row.is_unread,
      input.mentions > 0 || (shown > 0 && !is_muted),
      "{input:?}"
    );
    let mut ledger = AttentionLedger::new(*policy);
    ledger.update(*input);
    let totals = ledger.totals();
    let counts_as_muted = is_muted && !policy.counts_muted_conversations;
    let level = input.own.maybe_level.unwrap_or(policy.default_level);
    let app = if input.is_archived {
      0
    } else if counts_as_muted {
      input.mentions
    } else {
      match input.kind {
        AttentionKind::Direct => shown.max(input.mentions),
        AttentionKind::Integration => input.mentions,
        AttentionKind::Channel if level == AttentionLevel::All => shown.max(input.mentions),
        AttentionKind::Channel => input.mentions,
      }
    };
    assert_eq!(totals.app_badge, app, "{input:?} {policy:?}");
    if input.kind == AttentionKind::Direct {
      let chats = match (input.is_archived, counts_as_muted) {
        (true, _) => 0,
        (false, true) => input.mentions,
        (false, false) => shown.max(input.mentions),
      };
      assert_eq!(totals.chats, chats, "{input:?} {policy:?}");
    } else {
      let space = totals.space(space());
      let red = match (input.is_archived, counts_as_muted) {
        (true, _) => 0,
        (false, true) => input.mentions,
        (false, false) => shown.max(input.mentions),
      };
      assert_eq!(space.count, red, "{input:?} {policy:?}");
      assert_eq!(
        space.mention_count,
        if input.is_archived { 0 } else { input.mentions }
      );
    }
  }

  fn input(kind: AttentionKind, unread: u32, mentions: u32) -> AttentionInput {
    AttentionInput {
      id: id(CONVERSATION),
      maybe_space: None,
      kind,
      unread,
      mentions,
      is_archived: false,
      is_muted_by_server: false,
      own: LevelChoice::default(),
      space: LevelChoice::default(),
    }
  }

  fn input_of(id: i64, kind: AttentionKind, unread: u32, mentions: u32) -> AttentionInput {
    AttentionInput {
      id: self::id(id),
      ..input(kind, unread, mentions)
    }
  }

  fn spaced(id: i64, kind: AttentionKind, unread: u32, mentions: u32) -> AttentionInput {
    AttentionInput {
      maybe_space: Some(space()),
      ..input_of(id, kind, unread, mentions)
    }
  }

  fn space() -> SpaceId {
    id(SPACE)
  }

  fn id<T: Id>(raw: i64) -> T {
    T::from_snowflake(Snowflake::new(raw).unwrap())
  }

  fn muted() -> LevelChoice {
    LevelChoice {
      maybe_level: None,
      is_muted: true,
    }
  }

  fn level(level: AttentionLevel) -> LevelChoice {
    LevelChoice {
      maybe_level: Some(level),
      is_muted: false,
    }
  }
}
