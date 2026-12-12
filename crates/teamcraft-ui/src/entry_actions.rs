//! What the menu of a sidebar entry offers (#903): a channel or chat, or a space on the rail or
//! in the sidebar's head. Only actions the user may take are offered (#691); where leaving is not
//! allowed for a reason the user can fix, the entry says why instead of failing after the click.
//! The menu itself is `components::entry_menu`; the leave and link rules are
//! `teamcraft_client_api::entry_rules`, shared with the phone apps (#1105).

use leptos::prelude::*;
pub use teamcraft_client_api::entry_rules::LeaveChoice;
use teamcraft_client_api::entry_rules::{channel_leave, conversation_link, space_leave};

use crate::model::{ConversationId, SpaceId, SpaceRole, SpaceRoster};
use crate::state::{AppState, RailEntry};

/// The entry a menu is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MenuEntry {
  Conversation(ConversationId),
  Space(SpaceId),
  /// The "Channels" header of a space's sidebar: how its channels are sorted (#2720).
  ChannelList(SpaceId),
}

/// The menu of a channel or chat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationMenu {
  pub has_unread: bool,
  pub is_muted: bool,
  /// The address to share; `None` where the app has no web address (a desktop without a server).
  pub maybe_link: Option<String>,
  pub leave: LeaveChoice,
  /// "Delete channel" is offered (`delete_channel`).
  pub can_delete: bool,
  pub name: String,
  /// A favorite: pinned on top of the space's sidebar and listed in Chats.
  pub is_favorite: bool,
  /// The space whose channels "Sort channels" sorts: a channel in the sidebar of its space
  /// (#2720). `None` in Chats and in the one-list layout, which have orders of their own.
  pub maybe_sort_space: Option<SpaceId>,
}

/// The menu of a space.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpaceMenu {
  pub name: String,
  pub has_unread: bool,
  pub is_muted: bool,
  pub leave: LeaveChoice,
  /// "Delete space" is offered (`delete_space`).
  pub can_delete: bool,
  /// How many channels go with the space.
  pub channel_count: u32,
}

impl ConversationMenu {
  /// The menu of a conversation the user is in; `None` for one that is gone. `maybe_origin` is
  /// where the web app lives ([`crate::components::space_invites::web_origin`]).
  pub fn of(state: AppState, conversation: ConversationId, maybe_origin: Option<&str>) -> Option<Self> {
    let found = state.read(|backend| backend.conversation(conversation))?;
    let roles = state.read(|backend| backend.channel_roles(conversation));
    let is_muted = state.row_attention(&found).is_muted;
    Some(Self {
      has_unread: found.unread_count > 0 || found.mention_count > 0,
      is_muted,
      maybe_link: maybe_origin.and_then(|origin| conversation_link(origin, conversation)),
      leave: channel_leave(&found, state.me().id, &roles),
      can_delete: found.can_delete_channel(),
      is_favorite: found.is_favorite,
      maybe_sort_space: found
        .maybe_space
        .filter(|_| !found.kind.is_direct_like() && is_space_sidebar(state)),
      name: found.name,
    })
  }
}

/// Whether the sidebar shows a space's channels in sections (one space, or grouped by space).
pub fn is_space_sidebar(state: AppState) -> bool {
  state.rail.get() == RailEntry::Space && !state.is_list_layout()
}

impl SpaceMenu {
  /// The menu of a space the user sees; `None` for one that is gone.
  pub fn of(state: AppState, space: SpaceId) -> Option<Self> {
    let found = state
      .read(|backend| backend.spaces())
      .into_iter()
      .find(|candidate| candidate.id == space)?;
    let has_unread = state
      .read(|backend| backend.space_conversations(space))
      .iter()
      .any(|conversation| conversation.unread_count > 0 || conversation.mention_count > 0);
    let is_muted = state
      .settings
      .prefs
      .with(|prefs| prefs.notifications.is_space_muted(&space.to_string()));
    let roster = if found.maybe_my_role == Some(SpaceRole::SpaceAdmin) {
      state.read(|backend| backend.space_members(space))
    } else {
      SpaceRoster::Loading
    };
    Some(Self {
      can_delete: found.can_delete_space,
      channel_count: found.deleted_channel_count,
      name: found.name,
      has_unread,
      is_muted,
      leave: space_leave(found.maybe_my_role.as_ref(), state.me().id, &roster),
    })
  }
}

impl AppState {
  /// Marks every channel of the space as read.
  pub fn mark_space_read(&self, space: SpaceId) {
    let unread: Vec<ConversationId> = self
      .read(|backend| backend.space_conversations(space))
      .into_iter()
      .filter(|conversation| conversation.unread_count > 0 || conversation.mention_count > 0)
      .map(|conversation| conversation.id)
      .collect();
    if unread.is_empty() {
      return;
    }
    self.write(|backend| {
      for conversation in unread {
        backend.mark_read(conversation);
      }
    });
  }

  /// Leaves the space and its channels; the chats open if it was the one shown. A refusal reaches
  /// the user through the backend's failure toast.
  pub fn leave_space(&self, space: SpaceId) {
    if self.space.get_untracked() == space {
      self.open_chats();
    }
    let me = self.me().id;
    self.write(|backend| backend.remove_space_member(space, me));
  }
}

#[cfg(test)]
mod tests {
  use std::rc::Rc;

  use super::*;
  use crate::backend::Backend;
  use crate::mock::MockBackend;
  use crate::model::{ConversationKind, TimestampMs};
  use crate::settings::Settings;

  const NOW: TimestampMs = 1_792_584_000_000;

  mod wiring {
    use super::*;

    #[test]
    fn mark_space_read_reads_every_channel_of_the_space() {
      let state = demo_state();
      let space = state.read(|backend| backend.spaces())[1].id;
      assert!(SpaceMenu::of(state, space).is_some_and(|menu| menu.has_unread));
      state.mark_space_read(space);
      let unread: u32 = state
        .read(|backend| backend.space_conversations(space))
        .iter()
        .map(|conversation| conversation.unread_count)
        .sum();
      assert_eq!(unread, 0);
      assert!(SpaceMenu::of(state, space).is_some_and(|menu| !menu.has_unread));
    }

    #[test]
    fn a_muted_space_mutes_its_channels_in_their_menu() {
      let state = demo_state();
      let space = state.read(|backend| backend.spaces())[1].id;
      let channel = state.read(|backend| backend.space_conversations(space))[0].id;
      assert!(ConversationMenu::of(state, channel, None).is_some_and(|menu| !menu.is_muted));
      state.settings.prefs.update(|prefs| {
        prefs.notifications.set_space(
          &space.to_string(),
          crate::components::sidebar::space_mute_entry(true),
        );
      });
      assert!(SpaceMenu::of(state, space).is_some_and(|menu| menu.is_muted));
      assert!(ConversationMenu::of(state, channel, None).is_some_and(|menu| menu.is_muted));
    }

    #[test]
    fn mute_and_unmute_from_the_menu_reach_the_entry() {
      use crate::components::conversation_notify::{NotifyTarget, update_entry};
      use crate::prefs::MuteFor;

      let state = demo_state();
      let space = state.read(|backend| backend.spaces())[1].id;
      let channel = state.read(|backend| backend.space_conversations(space))[0].id;
      update_entry(state, NotifyTarget::Conversation(channel), |entry| {
        entry.mute = MuteFor::OneHour
      });
      assert!(ConversationMenu::of(state, channel, None).is_some_and(|menu| menu.is_muted));
      update_entry(state, NotifyTarget::Conversation(channel), |entry| {
        entry.mute = MuteFor::Off
      });
      assert!(ConversationMenu::of(state, channel, None).is_some_and(|menu| !menu.is_muted));
      update_entry(state, NotifyTarget::Space(space), |entry| {
        entry.mute = MuteFor::UntilTomorrow
      });
      assert!(SpaceMenu::of(state, space).is_some_and(|menu| menu.is_muted));
    }

    #[test]
    fn mark_read_clears_the_entry() {
      let state = demo_state();
      let space = state.read(|backend| backend.spaces())[1].id;
      let unread = state
        .read(|backend| backend.space_conversations(space))
        .into_iter()
        .find(|conversation| conversation.has_unread())
        .map(|conversation| conversation.id)
        .expect("an unread demo channel");
      assert!(ConversationMenu::of(state, unread, None).is_some_and(|menu| menu.has_unread));
      state.write(|backend| backend.mark_read(unread));
      assert!(ConversationMenu::of(state, unread, None).is_some_and(|menu| !menu.has_unread));
    }

    #[test]
    fn the_demo_admin_space_waits_for_the_member_list() {
      let state = demo_state();
      let spaces = state.read(|backend| backend.spaces());
      let (admin_space, member_space) = (spaces[0].id, spaces[1].id);
      assert_eq!(
        SpaceMenu::of(state, member_space).map(|menu| menu.leave),
        Some(LeaveChoice::Allowed)
      );
      assert_ne!(
        SpaceMenu::of(state, admin_space).map(|menu| menu.leave),
        Some(LeaveChoice::Hidden)
      );
    }

    #[test]
    fn sorting_is_offered_for_a_channel_in_its_spaces_sidebar_only() {
      let state = demo_state();
      let space = state.read(|backend| backend.spaces())[1].id;
      let channel = state
        .read(|backend| backend.space_conversations(space))
        .into_iter()
        .find(|conversation| !conversation.kind.is_direct_like())
        .expect("a demo channel");
      let dm = state
        .read(|backend| backend.direct_conversations())
        .into_iter()
        .next()
        .expect("a demo DM");
      state.rail.set(RailEntry::Space);
      let menu = ConversationMenu::of(state, channel.id, None).expect("a menu");
      assert_eq!(menu.maybe_sort_space, Some(space));
      assert_eq!(menu.is_favorite, channel.is_favorite);
      let dm_menu = ConversationMenu::of(state, dm.id, None).expect("a menu");
      assert_eq!(dm_menu.maybe_sort_space, None);
      // Chats has an order of its own.
      state.rail.set(RailEntry::Chats);
      let menu = ConversationMenu::of(state, channel.id, None).expect("a menu");
      assert_eq!(menu.maybe_sort_space, None);
    }

    #[test]
    fn a_dm_menu_offers_no_leave() {
      let state = demo_state();
      let dm = state
        .read(|backend| backend.direct_conversations())
        .into_iter()
        .find(|conversation| conversation.kind == ConversationKind::Direct)
        .map(|conversation| conversation.id)
        .expect("a demo DM");
      assert_eq!(
        ConversationMenu::of(state, dm, Some("https://chat.example.com"))
          .map(|menu| (menu.leave, menu.maybe_link)),
        Some((
          LeaveChoice::Hidden,
          Some(format!("https://chat.example.com/c/{dm}"))
        ))
      );
    }
  }

  fn demo_state() -> AppState {
    let backend: Rc<dyn Backend> = Rc::new(MockBackend::new(NOW));
    AppState::new(backend, Settings::for_tests(), None)
  }
}
