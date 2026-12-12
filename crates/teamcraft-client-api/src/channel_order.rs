//! How a space's sidebar orders its channels (#2720): newest first, by name either way, or the
//! person's own order, chosen per space and following the account (the `sidebar.channel_orders`
//! setting, e2ee.md §6.4). Favorites stay on top in their own section; this orders the rest.
//!
//! Pure rules, shared by every client: one sort over the channels of a space, `O(n log n)`, with
//! each channel's newest message time read once.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use teamcraft_proto::{ConversationId, SpaceId};

use crate::model::TimestampMs;

/// How many channels a space's own order names. The synced settings share 32 KiB
/// (`MAX_SYNCED_SETTINGS_BYTES`, e2ee.md §6.4) and an ID takes about 22 bytes there, so a few big
/// spaces in their own order still fit; channels past it follow the named ones as they come.
pub const MAX_CUSTOM_CHANNELS: usize = 250;

/// The person's choice per space. A space without an entry keeps the app-wide order.
pub type ChannelOrders = BTreeMap<SpaceId, SpaceChannelOrder>;

/// How the channels of one space are ordered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelSort {
  /// The app-wide order (as the server lists them, or by name when that is the setting).
  #[default]
  Default,
  /// The newest message first.
  Recent,
  /// By name, A to Z.
  NameAscending,
  /// By name, Z to A.
  NameDescending,
  /// The person's own order, set by dragging or with "Move up" and "Move down".
  Custom,
  /// A choice of a newer client: read as the default.
  #[serde(other)]
  Unknown,
}

/// The order of the channels of one space.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpaceChannelOrder {
  pub sort: ChannelSort,
  /// The channels in the person's order, used while [`ChannelSort::Custom`] is chosen and kept
  /// when another sort is, so switching back restores it. Channels missing from it (joined
  /// later) follow it in the order they come in.
  pub custom: Vec<ConversationId>,
}

/// Which way "Move up" and "Move down" go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveStep {
  Up,
  Down,
}

impl ChannelSort {
  /// The choices a menu offers, in its order.
  pub const CHOICES: [ChannelSort; 5] = [
    Self::Default,
    Self::Recent,
    Self::NameAscending,
    Self::NameDescending,
    Self::Custom,
  ];

  /// What the order is in effect: a newer client's choice counts as the default.
  pub fn effective(self) -> Self {
    match self {
      Self::Unknown => Self::Default,
      known => known,
    }
  }

  /// i18n key of the menu item.
  pub fn label_key(self) -> &'static str {
    match self.effective() {
      Self::Recent => "channel-sort-recent",
      Self::NameAscending => "channel-sort-name-ascending",
      Self::NameDescending => "channel-sort-name-descending",
      Self::Custom => "channel-sort-custom",
      Self::Default | Self::Unknown => "channel-sort-default",
    }
  }
}

/// The order chosen for `space`; the default for a space without a choice.
pub fn order_of(orders: &ChannelOrders, space: SpaceId) -> SpaceChannelOrder {
  orders.get(&space).cloned().unwrap_or_default()
}

/// Puts `items` into the order `order` asks for. `key` gives an item's channel and name;
/// `recency` its newest message time, read once per item and only for [`ChannelSort::Recent`].
/// [`ChannelSort::Default`] leaves the order as it came. Every sort is stable and breaks ties by
/// the order the items came in, so the result is the same on every device.
pub fn sort_channels<T>(
  items: &mut [T],
  order: &SpaceChannelOrder,
  key: impl Fn(&T) -> (ConversationId, &str),
  recency: impl Fn(ConversationId) -> Option<TimestampMs>,
) {
  match order.sort.effective() {
    ChannelSort::Default | ChannelSort::Unknown => {},
    ChannelSort::Recent => {
      // Newest first; channels without a message after them.
      items.sort_by_cached_key(|item| std::cmp::Reverse(recency(key(item).0).unwrap_or(TimestampMs::MIN)));
    },
    ChannelSort::NameAscending => items.sort_by_cached_key(|item| name_key(key(item).1)),
    ChannelSort::NameDescending => {
      items.sort_by_cached_key(|item| std::cmp::Reverse(name_key(key(item).1)));
    },
    ChannelSort::Custom => {
      let places: HashMap<ConversationId, usize> = order
        .custom
        .iter()
        .enumerate()
        .map(|(place, id)| (*id, place))
        .collect();
      items.sort_by_cached_key(|item| places.get(&key(item).0).copied().unwrap_or(usize::MAX));
    },
  }
}

/// The custom order after `moved` takes the place of `target` in `full`, every channel of the
/// space in its current order: a channel dragged down lands after the target, one dragged up before
/// it. `None` when either is missing from `full` or they are the same. Channels no longer in the
/// space drop out here, so the list never grows past the space; channels shown in another section
/// (favorites, unread) keep their place.
pub fn place_channel(
  full: &[ConversationId],
  moved: ConversationId,
  target: ConversationId,
) -> Option<Vec<ConversationId>> {
  let from = full.iter().position(|id| *id == moved)?;
  let to = full.iter().position(|id| *id == target)?;
  if from == to {
    return None;
  }
  let mut order = full.to_vec();
  let channel = order.remove(from);
  order.insert(to, channel);
  order.truncate(MAX_CUSTOM_CHANNELS);
  Some(order)
}

/// `full` as a space's own order, within [`MAX_CUSTOM_CHANNELS`].
pub fn custom_from(full: &[ConversationId]) -> Vec<ConversationId> {
  full.iter().copied().take(MAX_CUSTOM_CHANNELS).collect()
}

/// The channel next to `channel` in `section` (the channels as one sidebar section shows them),
/// one place up or down; `None` at the ends.
pub fn neighbour(
  section: &[ConversationId],
  channel: ConversationId,
  step: MoveStep,
) -> Option<ConversationId> {
  let at = section.iter().position(|id| *id == channel)?;
  match step {
    MoveStep::Up => at.checked_sub(1).and_then(|index| section.get(index)).copied(),
    MoveStep::Down => section.get(at + 1).copied(),
  }
}

/// Sorts `space`'s channels by `sort`. `shown` is every channel of the space as the list shows it
/// now: the first time the person picks their own order it starts from there, so nothing jumps; a
/// later pick brings back the order they left. A space back at the default leaves no entry.
pub fn choose_sort(orders: &mut ChannelOrders, space: SpaceId, sort: ChannelSort, shown: &[ConversationId]) {
  let entry = orders.entry(space).or_default();
  if sort == ChannelSort::Custom && entry.custom.is_empty() {
    entry.custom = custom_from(shown);
  }
  entry.sort = sort;
  if *entry == SpaceChannelOrder::default() {
    orders.remove(&space);
  }
}

/// Moves `moved` to `target`'s place in `space`'s own order; `full` is every channel of the space
/// in its current order ([`place_channel`]). Whether it moved: only while the own order is chosen.
pub fn move_onto(
  orders: &mut ChannelOrders,
  space: SpaceId,
  full: &[ConversationId],
  moved: ConversationId,
  target: ConversationId,
) -> bool {
  let Some(entry) = orders.get_mut(&space) else {
    return false;
  };
  if entry.sort.effective() != ChannelSort::Custom {
    return false;
  }
  match place_channel(full, moved, target) {
    Some(order) => {
      entry.custom = order;
      true
    },
    None => false,
  }
}

/// Whether `space`'s channels are in the person's own order.
pub fn is_custom(orders: &ChannelOrders, space: SpaceId) -> bool {
  orders
    .get(&space)
    .is_some_and(|order| order.sort.effective() == ChannelSort::Custom)
}

/// Reads the stored setting (the phones keep it as this text); anything unreadable is no choice.
pub fn decode_orders(text: &str) -> ChannelOrders {
  if text.is_empty() {
    return ChannelOrders::new();
  }
  serde_json::from_str(text).unwrap_or_default()
}

/// The setting as text for the phones to store; empty when no space has a choice.
pub fn encode_orders(orders: &ChannelOrders) -> String {
  if orders.is_empty() {
    return String::new();
  }
  // Invariant: a map of IDs, names and lists always serializes.
  serde_json::to_string(orders).unwrap_or_default()
}

/// What a channel is sorted by when sorted by name: case-insensitive.
fn name_key(name: &str) -> String {
  name.to_lowercase()
}

#[cfg(test)]
mod tests {
  use teamcraft_proto::{Id, Snowflake};

  use super::*;

  mod sorting {
    use super::*;

    #[test]
    fn default_keeps_the_order_given() {
      let mut items = sample();
      sort_channels(&mut items, &order(ChannelSort::Default, &[]), key, no_recency);
      assert_eq!(names(&items), ["general", "Zeta", "alpha", "Beta"]);
    }

    #[test]
    fn a_newer_clients_choice_is_the_default() {
      let mut items = sample();
      sort_channels(&mut items, &order(ChannelSort::Unknown, &[]), key, no_recency);
      assert_eq!(names(&items), ["general", "Zeta", "alpha", "Beta"]);
    }

    #[test]
    fn by_name_either_way_ignores_case() {
      let mut items = sample();
      sort_channels(
        &mut items,
        &order(ChannelSort::NameAscending, &[]),
        key,
        no_recency,
      );
      assert_eq!(names(&items), ["alpha", "Beta", "general", "Zeta"]);
      sort_channels(
        &mut items,
        &order(ChannelSort::NameDescending, &[]),
        key,
        no_recency,
      );
      assert_eq!(names(&items), ["Zeta", "general", "Beta", "alpha"]);
    }

    #[test]
    fn newest_first_puts_silent_channels_last_in_the_order_given() {
      let mut items = sample();
      let at = |id: ConversationId| match id {
        id if id == conversation(3) => Some(300),
        id if id == conversation(2) => Some(100),
        _ => None,
      };
      sort_channels(&mut items, &order(ChannelSort::Recent, &[]), key, at);
      assert_eq!(names(&items), ["alpha", "Zeta", "general", "Beta"]);
    }

    #[test]
    fn custom_follows_the_list_and_puts_new_channels_after_it() {
      let mut items = sample();
      let custom = [conversation(4), conversation(9), conversation(2)];
      sort_channels(&mut items, &order(ChannelSort::Custom, &custom), key, no_recency);
      // 9 is gone; 1 and 3 aren't in the list, so they follow in the order given.
      assert_eq!(names(&items), ["Beta", "Zeta", "general", "alpha"]);
    }

    #[test]
    fn recency_is_read_once_per_channel() {
      let mut items = sample();
      let reads = std::cell::Cell::new(0);
      sort_channels(&mut items, &order(ChannelSort::Recent, &[]), key, |_| {
        reads.set(reads.get() + 1);
        None
      });
      assert_eq!(reads.get(), 4);
    }
  }

  mod moving {
    use super::*;

    #[test]
    fn takes_the_targets_place_from_either_side() {
      let full = [conversation(1), conversation(2), conversation(3), conversation(4)];
      // Down: after the target.
      assert_eq!(
        place_channel(&full, conversation(1), conversation(3)),
        Some(vec![
          conversation(2),
          conversation(3),
          conversation(1),
          conversation(4)
        ])
      );
      // Up: before the target.
      assert_eq!(
        place_channel(&full, conversation(4), conversation(2)),
        Some(vec![
          conversation(1),
          conversation(4),
          conversation(2),
          conversation(3)
        ])
      );
    }

    #[test]
    fn nothing_moves_onto_itself_or_with_a_channel_not_in_the_space() {
      let full = [conversation(1), conversation(2)];
      assert_eq!(place_channel(&full, conversation(1), conversation(1)), None);
      assert_eq!(place_channel(&full, conversation(9), conversation(1)), None);
      assert_eq!(place_channel(&full, conversation(1), conversation(9)), None);
    }

    #[test]
    fn channels_of_other_sections_keep_their_place() {
      // 2 is a favorite: the section shows 1, 3, 4; moving 3 up passes 1, not 2.
      let full = [conversation(1), conversation(2), conversation(3), conversation(4)];
      let section = [conversation(1), conversation(3), conversation(4)];
      let above = neighbour(&section, conversation(3), MoveStep::Up).unwrap();
      assert_eq!(above, conversation(1));
      assert_eq!(
        place_channel(&full, conversation(3), above),
        Some(vec![
          conversation(3),
          conversation(1),
          conversation(2),
          conversation(4)
        ])
      );
    }

    #[test]
    fn the_order_names_at_most_the_bound() {
      let full: Vec<ConversationId> = (1..=(MAX_CUSTOM_CHANNELS as i64 + 10))
        .map(conversation)
        .collect();
      assert_eq!(custom_from(&full).len(), MAX_CUSTOM_CHANNELS);
      let last = *full.last().unwrap();
      let placed = place_channel(&full, last, full[0]).unwrap();
      assert_eq!(placed.len(), MAX_CUSTOM_CHANNELS);
      assert_eq!(placed[0], last);
    }

    #[test]
    fn neighbours_stop_at_the_ends() {
      let section = [conversation(1), conversation(2), conversation(3)];
      assert_eq!(
        neighbour(&section, conversation(2), MoveStep::Up),
        Some(conversation(1))
      );
      assert_eq!(
        neighbour(&section, conversation(2), MoveStep::Down),
        Some(conversation(3))
      );
      assert_eq!(neighbour(&section, conversation(1), MoveStep::Up), None);
      assert_eq!(neighbour(&section, conversation(3), MoveStep::Down), None);
      assert_eq!(neighbour(&section, conversation(9), MoveStep::Up), None);
    }
  }

  mod choosing {
    use super::*;

    #[test]
    fn the_first_own_order_starts_as_shown_and_a_later_one_comes_back() {
      let mut orders = ChannelOrders::new();
      let shown = [conversation(2), conversation(1)];
      choose_sort(&mut orders, space(1), ChannelSort::Custom, &shown);
      assert_eq!(orders[&space(1)].custom, shown);
      choose_sort(&mut orders, space(1), ChannelSort::NameAscending, &[]);
      choose_sort(&mut orders, space(1), ChannelSort::Custom, &[conversation(9)]);
      assert_eq!(
        orders[&space(1)].custom,
        shown,
        "the own order is kept, not seeded again"
      );
    }

    #[test]
    fn the_default_without_an_own_order_leaves_no_entry() {
      let mut orders = ChannelOrders::new();
      choose_sort(&mut orders, space(1), ChannelSort::Recent, &[]);
      assert!(orders.contains_key(&space(1)));
      choose_sort(&mut orders, space(1), ChannelSort::Default, &[]);
      assert!(orders.is_empty());
    }

    #[test]
    fn moves_only_in_the_own_order() {
      let mut orders = ChannelOrders::new();
      let full = [conversation(1), conversation(2)];
      assert!(!move_onto(
        &mut orders,
        space(1),
        &full,
        conversation(2),
        conversation(1)
      ));
      choose_sort(&mut orders, space(1), ChannelSort::NameAscending, &full);
      assert!(!move_onto(
        &mut orders,
        space(1),
        &full,
        conversation(2),
        conversation(1)
      ));
      choose_sort(&mut orders, space(1), ChannelSort::Custom, &full);
      assert!(is_custom(&orders, space(1)));
      assert!(move_onto(
        &mut orders,
        space(1),
        &full,
        conversation(2),
        conversation(1)
      ));
      assert_eq!(orders[&space(1)].custom, [conversation(2), conversation(1)]);
    }

    #[test]
    fn stored_text_round_trips_and_bad_text_is_no_choice() {
      let mut orders = ChannelOrders::new();
      assert_eq!(encode_orders(&orders), "");
      choose_sort(&mut orders, space(3), ChannelSort::NameDescending, &[]);
      assert_eq!(decode_orders(&encode_orders(&orders)), orders);
      assert!(decode_orders("not json").is_empty());
      assert!(decode_orders("").is_empty());
    }
  }

  mod wire {
    use super::*;

    #[test]
    fn values_are_stable() {
      let orders: ChannelOrders = BTreeMap::from([(
        SpaceId::from_snowflake(Snowflake::new(7).unwrap()),
        order(ChannelSort::NameDescending, &[conversation(2), conversation(1)]),
      )]);
      let json = serde_json::to_string(&orders).unwrap();
      assert_eq!(json, r#"{"7":{"sort":"name_descending","custom":["2","1"]}}"#);
      assert_eq!(serde_json::from_str::<ChannelOrders>(&json).unwrap(), orders);
    }

    #[test]
    fn an_unknown_sort_reads_as_unknown_and_missing_fields_as_defaults() {
      let read: SpaceChannelOrder = serde_json::from_str(r#"{"sort":"by_colour"}"#).unwrap();
      assert_eq!(read.sort, ChannelSort::Unknown);
      assert_eq!(read.sort.effective(), ChannelSort::Default);
      assert!(read.custom.is_empty());
    }

    #[test]
    fn a_space_without_a_choice_has_the_default() {
      let orders = ChannelOrders::new();
      assert_eq!(
        order_of(&orders, SpaceId::from_snowflake(Snowflake::new(1).unwrap())),
        SpaceChannelOrder::default()
      );
    }
  }

  fn sample() -> Vec<(ConversationId, &'static str)> {
    vec![
      (conversation(1), "general"),
      (conversation(2), "Zeta"),
      (conversation(3), "alpha"),
      (conversation(4), "Beta"),
    ]
  }

  fn order(sort: ChannelSort, custom: &[ConversationId]) -> SpaceChannelOrder {
    SpaceChannelOrder {
      sort,
      custom: custom.to_vec(),
    }
  }

  fn key<'a>(item: &'a (ConversationId, &'static str)) -> (ConversationId, &'a str) {
    (item.0, item.1)
  }

  fn no_recency(_: ConversationId) -> Option<TimestampMs> {
    None
  }

  fn names(items: &[(ConversationId, &'static str)]) -> Vec<&'static str> {
    items.iter().map(|item| item.1).collect()
  }

  fn space(raw: i64) -> SpaceId {
    SpaceId::from_snowflake(Snowflake::new(raw).unwrap())
  }

  fn conversation(raw: i64) -> ConversationId {
    ConversationId::from_snowflake(Snowflake::new(raw).unwrap())
  }
}
