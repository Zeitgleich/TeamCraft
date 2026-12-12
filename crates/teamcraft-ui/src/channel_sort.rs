//! Sorting the channels of a space from the sidebar (#2720): the choice per space, and moving a
//! channel in the person's own order by dragging it or with "Move up" and "Move down". The rules
//! are `teamcraft_client_api::channel_order`; the choice is the synced preference
//! `sidebar.channel_orders`, so it follows the account like the other sidebar settings.
//!
//! Favorites are the channels pinned on top: their section stays above the sorted channels.

use leptos::prelude::*;
use teamcraft_client_api::channel_order::{
  ChannelSort, MoveStep, SpaceChannelOrder, custom_from, neighbour, order_of, place_channel,
};

use crate::channel_access::is_guest;
use crate::model::{ConversationId, SpaceId};
use crate::sections::{Section, SectionKind, SidebarOptions, build_sections_by, channel_sequence};
use crate::state::AppState;

impl AppState {
  /// The order chosen for the channels of `space`. Tracks the preferences.
  pub fn channel_order(&self, space: SpaceId) -> SpaceChannelOrder {
    self
      .settings
      .prefs
      .with(|prefs| order_of(&prefs.sidebar.channel_orders, space))
  }

  /// Whether the channels of `space` are in the person's own order. Tracks the preferences.
  pub fn has_custom_order(&self, space: SpaceId) -> bool {
    self.settings.prefs.with(|prefs| {
      prefs
        .sidebar
        .channel_orders
        .get(&space)
        .is_some_and(|order| order.sort.effective() == ChannelSort::Custom)
    })
  }

  /// Sorts the channels of `space` by `sort`. The first time the person picks their own order it
  /// starts as the list is shown now, so nothing jumps; a later pick brings back the order they
  /// left. A space back at the default leaves no entry behind.
  pub fn set_channel_sort(&self, space: SpaceId, sort: ChannelSort) {
    let current = untrack(|| self.channel_order(space));
    let maybe_seed = (sort == ChannelSort::Custom && current.custom.is_empty())
      .then(|| custom_from(&self.channel_sequence(space)));
    self.settings.prefs.update(|prefs| {
      let orders = &mut prefs.sidebar.channel_orders;
      let entry = orders.entry(space).or_default();
      entry.sort = sort;
      if let Some(seed) = maybe_seed {
        entry.custom = seed;
      }
      if *entry == SpaceChannelOrder::default() {
        orders.remove(&space);
      }
    });
  }

  /// Puts `moved` where `target` is (a drop), while the space has the person's own order.
  pub fn place_channel(&self, space: SpaceId, moved: ConversationId, target: ConversationId) {
    if !untrack(|| self.has_custom_order(space)) {
      return;
    }
    let full = self.channel_sequence(space);
    if let Some(order) = place_channel(&full, moved, target) {
      self.settings.prefs.update(|prefs| {
        prefs.sidebar.channel_orders.entry(space).or_default().custom = order;
      });
    }
  }

  /// The channel `channel` passes when moved one place up or down in its sidebar section; `None`
  /// at the ends, outside a space, or while the space isn't in the person's own order. Tracks.
  pub fn channel_step_target(&self, channel: ConversationId, step: MoveStep) -> Option<ConversationId> {
    let space = self
      .read(|backend| backend.conversation(channel))
      .and_then(|conversation| conversation.maybe_space)?;
    if !self.has_custom_order(space) {
      return None;
    }
    let sections = self.space_sections(space);
    let section = sections.iter().find(|section| {
      is_sortable(section.kind) && section.conversations.iter().any(|found| found.id == channel)
    })?;
    let ids: Vec<ConversationId> = section.conversations.iter().map(|found| found.id).collect();
    neighbour(&ids, channel, step)
  }

  /// Moves `channel` one place up or down in its section ("Move up", "Move down", Ctrl+Shift+↑/↓).
  /// Whether it moved.
  pub fn step_channel(&self, channel: ConversationId, step: MoveStep) -> bool {
    let Some(target) = untrack(|| self.channel_step_target(channel, step)) else {
      return false;
    };
    let Some(space) = untrack(|| self.read(|backend| backend.conversation(channel)))
      .and_then(|conversation| conversation.maybe_space)
    else {
      return false;
    };
    self.place_channel(space, channel, target);
    true
  }

  /// Every channel of `space` in the order the sidebar puts them in now.
  fn channel_sequence(&self, space: SpaceId) -> Vec<ConversationId> {
    untrack(|| {
      let list = self.sidebar_list(self.space_list(space));
      let held = self.held_unread.get();
      self.settings.prefs.with(|prefs| {
        let options = self.settings.sidebar_options(held, prefs);
        self.read(|backend| channel_sequence(&list, &options, &|id| backend.last_activity(id)))
      })
    })
  }

  /// The sections of `space`'s sidebar, as the sidebar builds them.
  fn space_sections(&self, space: SpaceId) -> Vec<Section> {
    let list = self.sidebar_list(self.space_list(space));
    let sort = self.favorites_sort();
    let held = self.held_unread.get();
    self.settings.prefs.with(|prefs| {
      let options = SidebarOptions {
        lists_archived: is_guest(*self),
        ..self.settings.sidebar_options(held, prefs)
      };
      self.with_favorites_order(sort, |favorites| build_sections_by(&list, &options, favorites))
    })
  }
}

/// Whether the space's order applies to a section: the channels and integrations, not the
/// favorites (pinned on top, with an order of their own), unread or direct messages.
pub fn is_sortable(kind: SectionKind) -> bool {
  matches!(kind, SectionKind::Channels | SectionKind::Integrations)
}

#[cfg(test)]
mod tests {
  use std::rc::Rc;

  use super::*;
  use crate::backend::Backend;
  use crate::mock::MockBackend;
  use crate::model::TimestampMs;
  use crate::settings::Settings;

  const NOW: TimestampMs = 1_792_584_000_000;

  #[test]
  fn the_first_custom_order_starts_as_shown_and_default_leaves_no_entry() {
    let state = demo_state();
    let space = busiest_space(state);
    let shown = state.channel_sequence(space);
    assert!(shown.len() >= 3, "the demo space has channels");

    state.set_channel_sort(space, ChannelSort::Custom);
    assert_eq!(state.channel_order(space).custom, shown);
    assert_eq!(state.channel_sequence(space), shown);

    state.set_channel_sort(space, ChannelSort::NameAscending);
    // The own order stays for later.
    assert_eq!(state.channel_order(space).custom, shown);

    state.set_channel_sort(space, ChannelSort::Default);
    assert_eq!(state.channel_order(space).sort, ChannelSort::Default);
    assert_eq!(state.channel_order(space).custom, shown);

    // Nothing to keep: the space leaves no entry.
    state.settings.prefs.update(|prefs| {
      if let Some(order) = prefs.sidebar.channel_orders.get_mut(&space) {
        order.custom.clear();
      }
    });
    state.set_channel_sort(space, ChannelSort::Default);
    assert!(
      state
        .settings
        .prefs
        .with(|prefs| prefs.sidebar.channel_orders.is_empty())
    );
  }

  #[test]
  fn moves_only_in_the_own_order_and_stops_at_the_ends() {
    let state = demo_state();
    let space = busiest_space(state);
    let section = channels_section(state, space);
    let first = section[0];
    let second = section[1];
    assert_eq!(
      state.channel_step_target(second, MoveStep::Up),
      None,
      "not in the own order yet"
    );
    assert!(!state.step_channel(second, MoveStep::Up));

    state.set_channel_sort(space, ChannelSort::Custom);
    assert_eq!(state.channel_step_target(first, MoveStep::Up), None);
    assert!(state.step_channel(second, MoveStep::Up));
    let moved = channels_section(state, space);
    assert_eq!(&moved[..2], &[second, first]);
    assert!(state.step_channel(second, MoveStep::Down));
    assert_eq!(channels_section(state, space), section);
  }

  fn channels_section(state: AppState, space: SpaceId) -> Vec<ConversationId> {
    state
      .space_sections(space)
      .into_iter()
      .find(|section| section.kind == SectionKind::Channels)
      .map(|section| section.conversations.iter().map(|found| found.id).collect())
      .unwrap_or_default()
  }

  /// The demo space with the most channels in its "Channels" section, shown.
  fn busiest_space(state: AppState) -> SpaceId {
    let space = state
      .read(|backend| backend.spaces())
      .into_iter()
      .map(|space| space.id)
      .max_by_key(|space| channels_section(state, *space).len())
      .expect("a demo space");
    state.space.set(space);
    space
  }

  fn demo_state() -> AppState {
    let backend: Rc<dyn Backend> = Rc::new(MockBackend::new(NOW));
    AppState::new(backend, Settings::for_tests(), None)
  }
}
