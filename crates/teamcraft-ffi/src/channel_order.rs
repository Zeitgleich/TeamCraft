//! How a space's channels are sorted, for the mobile apps (#2720, #2721): the rules are
//! `teamcraft_client_api::channel_order`, so Kotlin and Swift only draw the list and the menu.
//!
//! The choice is the synced setting `sidebar.channel_orders` ([`crate::SyncedAppSettings`]'s
//! `channel_orders`), which the apps keep as the text these functions read and return.

use std::collections::HashMap;

use teamcraft_client_api::channel_order::{
  ChannelSort, MoveStep, choose_sort, decode_orders, encode_orders, move_onto, neighbour, order_of,
  sort_channels,
};
use teamcraft_proto::{ConversationId, SpaceId};

/// The sort choices of a space, in the menu's order ([`space_channel_sort_choices`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum AppChannelSort {
  /// The app's own order (by name on the phones).
  Standard,
  /// The newest message first.
  Recent,
  NameAscending,
  NameDescending,
  /// The person's own order: "Move up" and "Move down", or dragging.
  Custom,
}

/// A channel of a space as the list has it.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct AppChannelRow {
  pub id: String,
  pub name: String,
  /// When the newest message on the device was sent; `None` without one.
  pub maybe_last_activity_ms: Option<i64>,
}

/// The choices the sort menu offers, in its order.
#[uniffi::export]
pub fn space_channel_sort_choices() -> Vec<AppChannelSort> {
  ChannelSort::CHOICES
    .into_iter()
    .map(AppChannelSort::from)
    .collect()
}

/// How `space_id`'s channels are sorted; the default for a space without a choice.
#[uniffi::export]
pub fn space_channel_sort(channel_orders: String, space_id: String) -> AppChannelSort {
  let Ok(space) = space_id.parse::<SpaceId>() else {
    return AppChannelSort::Standard;
  };
  order_of(&decode_orders(&channel_orders), space).sort.into()
}

/// The IDs of `channels` (a space's, in the app's own order) in the order chosen for the space.
/// One sort; each channel's last activity is read once.
#[uniffi::export]
pub fn sort_space_channels(
  channel_orders: String,
  space_id: String,
  channels: Vec<AppChannelRow>,
) -> Vec<String> {
  let ids = ordered(&channel_orders, &space_id, &channels);
  ids.iter().map(ToString::to_string).collect()
}

/// `channel_orders` with `space_id`'s channels sorted by `sort`. `channels` are every channel of
/// the space, favorites too, in the app's own order: the first own order starts as they are shown.
#[uniffi::export]
pub fn choose_space_channel_sort(
  channel_orders: String,
  space_id: String,
  sort: AppChannelSort,
  channels: Vec<AppChannelRow>,
) -> String {
  let Ok(space) = space_id.parse::<SpaceId>() else {
    return channel_orders;
  };
  let shown = ordered(&channel_orders, &space_id, &channels);
  let mut orders = decode_orders(&channel_orders);
  choose_sort(&mut orders, space, sort.into(), &shown);
  encode_orders(&orders)
}

/// The channel `channel_id` passes when moved one place up (`is_up`) or down in `section` (the
/// channel IDs as the space's section shows them); `None` at the ends. "Move up" and "Move down"
/// are offered only where this is some and the space is in its own order.
#[uniffi::export]
pub fn space_channel_neighbour(section: Vec<String>, channel_id: String, is_up: bool) -> Option<String> {
  let ids = parse_ids(&section);
  let channel = channel_id.parse().ok()?;
  neighbour(&ids, channel, step(is_up)).map(|id| id.to_string())
}

/// `channel_orders` after `channel_id` moved one place up or down in `section`, while the space is
/// in its own order; `None` when nothing moves. `channels` are every channel of the space, favorites
/// too, in the app's own order, so the ones in other sections keep their place.
#[uniffi::export]
pub fn move_space_channel(
  channel_orders: String,
  space_id: String,
  channels: Vec<AppChannelRow>,
  section: Vec<String>,
  channel_id: String,
  is_up: bool,
) -> Option<String> {
  let space = space_id.parse::<SpaceId>().ok()?;
  let channel: ConversationId = channel_id.parse().ok()?;
  let target = neighbour(&parse_ids(&section), channel, step(is_up))?;
  let full = ordered(&channel_orders, &space_id, &channels);
  let mut orders = decode_orders(&channel_orders);
  move_onto(&mut orders, space, &full, channel, target).then(|| encode_orders(&orders))
}

/// `channels` in the order chosen for the space, as IDs; rows with an unreadable ID are left out.
fn ordered(channel_orders: &str, space_id: &str, channels: &[AppChannelRow]) -> Vec<ConversationId> {
  let mut rows: Vec<(ConversationId, &AppChannelRow)> = channels
    .iter()
    .filter_map(|row| row.id.parse().ok().map(|id| (id, row)))
    .collect();
  if let Ok(space) = space_id.parse::<SpaceId>() {
    let order = order_of(&decode_orders(channel_orders), space);
    // Each row's time, collected once before the sort (not looked up per comparison).
    let times: HashMap<ConversationId, i64> = rows
      .iter()
      .filter_map(|(id, row)| row.maybe_last_activity_ms.map(|at| (*id, at)))
      .collect();
    sort_channels(
      &mut rows,
      &order,
      |(id, row)| (*id, row.name.as_str()),
      |id| times.get(&id).copied(),
    );
  }
  rows.into_iter().map(|(id, _)| id).collect()
}

fn parse_ids(ids: &[String]) -> Vec<ConversationId> {
  ids.iter().filter_map(|id| id.parse().ok()).collect()
}

fn step(is_up: bool) -> MoveStep {
  if is_up { MoveStep::Up } else { MoveStep::Down }
}

impl From<ChannelSort> for AppChannelSort {
  fn from(sort: ChannelSort) -> Self {
    match sort.effective() {
      ChannelSort::Recent => Self::Recent,
      ChannelSort::NameAscending => Self::NameAscending,
      ChannelSort::NameDescending => Self::NameDescending,
      ChannelSort::Custom => Self::Custom,
      ChannelSort::Default | ChannelSort::Unknown => Self::Standard,
    }
  }
}

impl From<AppChannelSort> for ChannelSort {
  fn from(sort: AppChannelSort) -> Self {
    match sort {
      AppChannelSort::Standard => Self::Default,
      AppChannelSort::Recent => Self::Recent,
      AppChannelSort::NameAscending => Self::NameAscending,
      AppChannelSort::NameDescending => Self::NameDescending,
      AppChannelSort::Custom => Self::Custom,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  const SPACE: &str = "7";

  #[test]
  fn sorts_by_the_spaces_choice_and_keeps_the_apps_order_without_one() {
    let rows = vec![
      row("1", "general", None),
      row("2", "zeta", Some(5)),
      row("3", "alpha", Some(9)),
    ];
    assert_eq!(
      sort_space_channels(String::new(), SPACE.into(), rows.clone()),
      ["1", "2", "3"]
    );
    let orders = choose_space_channel_sort(String::new(), SPACE.into(), AppChannelSort::Recent, rows.clone());
    assert_eq!(
      space_channel_sort(orders.clone(), SPACE.into()),
      AppChannelSort::Recent
    );
    assert_eq!(sort_space_channels(orders, SPACE.into(), rows), ["3", "2", "1"]);
  }

  #[test]
  fn moves_in_the_own_order_only() {
    let rows = vec![row("1", "a", None), row("2", "b", None), row("3", "c", None)];
    let section = vec!["1".to_owned(), "2".to_owned(), "3".to_owned()];
    assert_eq!(
      move_space_channel(
        String::new(),
        SPACE.into(),
        rows.clone(),
        section.clone(),
        "2".into(),
        true
      ),
      None
    );
    let orders = choose_space_channel_sort(String::new(), SPACE.into(), AppChannelSort::Custom, rows.clone());
    assert_eq!(space_channel_neighbour(section.clone(), "1".into(), true), None);
    let moved = move_space_channel(orders, SPACE.into(), rows.clone(), section, "2".into(), true).unwrap();
    assert_eq!(sort_space_channels(moved, SPACE.into(), rows), ["2", "1", "3"]);
  }

  #[test]
  fn unreadable_input_changes_nothing() {
    let rows = vec![row("1", "a", None), row("x", "b", None)];
    assert_eq!(
      sort_space_channels("garbage".into(), "x".into(), rows.clone()),
      ["1"]
    );
    assert_eq!(
      choose_space_channel_sort("{}".into(), "x".into(), AppChannelSort::Recent, rows),
      "{}"
    );
    assert_eq!(
      space_channel_sort(String::new(), "x".into()),
      AppChannelSort::Standard
    );
    assert_eq!(space_channel_sort_choices().len(), 5);
  }

  fn row(id: &str, name: &str, at: Option<i64>) -> AppChannelRow {
    AppChannelRow {
      id: id.into(),
      name: name.into(),
      maybe_last_activity_ms: at,
    }
  }
}
