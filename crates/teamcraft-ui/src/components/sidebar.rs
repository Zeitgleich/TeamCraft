use std::collections::HashSet;
use std::time::Duration;

use leptos::html;
use leptos::prelude::*;
use teamcraft_client_api::channel_order::MoveStep;
use wasm_bindgen::JsCast;

use crate::activity_place::ActivityFilter;
use crate::channel_access::{can_create_channel_in, can_invite_to, is_guest};
use crate::channel_sort::is_sortable;
use crate::components::avatar::PresenceDot;
use crate::components::channel_glyph::{ChannelGlyph, channel_fallback_icon};
use crate::components::conversation_preview::{
  ConversationPreview, PREVIEW_DELAY, PREVIEW_GRACE, PREVIEW_HEIGHT_PX,
};
use crate::components::count_badge::{BadgeTone, CountBadge};
use crate::components::entry_menu::EntryMenuTrigger;
use crate::components::icons::{Icon, IconName};
use crate::components::scheduled_view::needs_attention;
use crate::components::space_tile::SpaceTile;
use crate::components::typing_indicator::{TypingDots, typing_text};
use crate::entry_actions::MenuEntry;
use crate::i18n::use_i18n;
use crate::meetings::MeetingsHub;
use crate::model::{Conversation, ConversationId, ConversationKind, PresenceStatus, SpaceId};
use crate::prefs::DmSort;
use crate::reactive::{items_by_key, keyed_item};
use crate::sections::{
  GroupedSidebar, RowBadgeTone, Section, SectionKind, SidebarOptions, SpaceGroup, build_grouped,
  build_sections_by, move_favorite,
};
use crate::settings::{load_json, store_json};
use crate::state::{AppState, MainView, Overlay, use_app_state};

/// The drag data of a sidebar row: its conversation's id, for dropping it on Favorites.
const CONVERSATION_DRAG_TYPE: &str = "application/x-teamcraft-conversation";
/// Sidebar sections and spaces the user collapsed, remembered on this device.
const KEY_COLLAPSED_SECTIONS: &str = "teamcraft.sidebar_collapsed";
const KEY_COLLAPSED_SPACES: &str = "teamcraft.sidebar_collapsed_spaces";
/// Whether the global entries (calls, meetings, people, ...) are folded away on a phone (#703).
const KEY_ENTRIES_COLLAPSED: &str = "teamcraft.sidebar_entries_collapsed";
/// How long the rows of a closing section stay: the exit (`--dur-exit`, 100 ms) plus a frame, in
/// case `animationend` never comes (the sidebar is hidden).
const SECTION_EXIT: Duration = Duration::from_millis(140);

/// Channel sidebar: search, threads, then the categories of the current space.
#[component]
pub fn Sidebar() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let collapsed = RwSignal::new(
    load_json::<Vec<String>>(KEY_COLLAPSED_SECTIONS)
      .unwrap_or_default()
      .iter()
      .filter_map(|slug| SectionKind::from_slug(slug))
      .collect::<HashSet<SectionKind>>(),
  );
  Effect::new(move |_| {
    let slugs: Vec<&str> = collapsed.with(|set| set.iter().map(|kind| kind.slug()).collect());
    store_json(KEY_COLLAPSED_SECTIONS, &slugs);
  });

  let current_space = Memo::new(move |_| {
    let space = state.space.get();
    state.read(|backend| {
      backend
        .spaces()
        .into_iter()
        .find(|candidate| candidate.id == space)
        // The head shows no counts: a new message must not build its tile (picture) again.
        .map(|mut space| {
          space.unread_count = 0;
          space.mention_count = 0;
          space
        })
    })
  });
  let is_grouped = Memo::new(move |_| {
    state
      .settings
      .prefs
      .with(|prefs| prefs.sidebar.is_grouped_by_space)
  });
  let spaces = Memo::new(move |_| {
    state.read(|backend| {
      backend
        .spaces()
        .into_iter()
        .map(|space| (space.id, space.name))
        .collect::<Vec<_>>()
    })
  });
  let conversations = Memo::new(move |_| {
    let space = state.space.get();
    let is_grouped = is_grouped.get();
    let list = if is_grouped {
      state.read(|backend| {
        backend
          .spaces()
          .into_iter()
          .flat_map(|space| backend.space_conversations(space.id))
          .collect()
      })
    } else {
      state.space_list(space)
    };
    state.sidebar_list(list)
  });
  let collapsed_spaces =
    RwSignal::new(load_json::<HashSet<SpaceId>>(KEY_COLLAPSED_SPACES).unwrap_or_default());
  Effect::new(move |_| collapsed_spaces.with(|set| store_json(KEY_COLLAPSED_SPACES, set)));
  // A local filter of the list below, not the global search.
  let filter = ListFilter::new();
  let query = filter.query;
  let entries = EntriesDisclosure::new();
  let listed = Memo::new(move |_| {
    let needle = query.get().trim().to_lowercase();
    let list = conversations.get();
    if needle.is_empty() {
      list
    } else {
      list
        .into_iter()
        .filter(|conversation| conversation.name.to_lowercase().contains(&needle))
        .collect()
    }
  });
  hold_unread_while_open(state);
  // An empty Favorites section says how to fill it, unless the list is being filtered (#299).
  let has_favorites =
    Memo::new(move |_| conversations.with(|list| list.iter().any(|conversation| conversation.is_favorite)));
  let shows_favorites_hint =
    Signal::derive(move || !has_favorites.get() && query.with(|query| query.trim().is_empty()));
  let sections = Memo::new(move |_| {
    let sort = state.favorites_sort();
    let held = state.held_unread.get();
    state.settings.prefs.with(|prefs| {
      state.with_favorites_order(sort, |favorites| {
        build_sections_by(
          &listed.get(),
          &SidebarOptions {
            lists_archived: is_guest(state),
            ..state.settings.sidebar_options(held, prefs)
          },
          favorites,
        )
      })
    })
  });
  let grouped = Memo::new(move |_| {
    let sort = state.favorites_sort();
    let held = state.held_unread.get();
    state.settings.prefs.with(|prefs| {
      state.with_favorites_order(sort, |favorites| {
        build_grouped(
          &spaces.get(),
          &listed.get(),
          &SidebarOptions {
            lists_archived: is_guest(state),
            ..state.settings.sidebar_options(held, prefs)
          },
          favorites,
        )
      })
    })
  });
  view! {
    <nav class="sidebar" aria-label=move || i18n.t("sidebar-label")>
      <div class="sidebar-head">
        <h2 class="space-name" translate="no">
          {move || {
            if is_grouped.get() {
              i18n.t("sidebar-all-spaces").into_any()
            } else {
              current_space
                .get()
                .map(|space| {
                  let name = space.name.clone();
                  // The head names the space: a right click or long-press on it has the space's menu.
                  let menu = EntryMenuTrigger::new(MenuEntry::Space(space.id));
                  view! {
                    <span
                      class="space-name-entry"
                      class:is-pressing=move || menu.is_pressing()
                      on:pointerdown=move |ev| menu.on_pointerdown(&ev)
                      on:pointermove=move |ev| menu.on_pointermove(&ev)
                      on:pointerup=move |_| menu.on_pointerup()
                      on:pointercancel=move |_| menu.on_pointerup()
                      on:contextmenu=move |ev| menu.on_contextmenu(&ev)
                    >
                      <SpaceTile space=space />
                      <span>{name}</span>
                    </span>
                  }
                })
                .into_any()
            }
          }}
        </h2>
        <EntriesToggle entries=entries controls="sidebar-entries" />
        <ListFilterToggle filter=filter field_id="sidebar-filter" label_key="sidebar-filter" />
        <Show when=move || !is_guest(state) fallback=|| ()>
          <button class="icon-btn" aria-label=move || i18n.t("browse-title") title=move || i18n.t("browse-title") on:click=move |_| state.overlay.set(Overlay::BrowseChannels(state.space.get_untracked()))>
            <Icon name=IconName::List />
          </button>
        </Show>
        <Show when=move || can_create_channel_in(state, state.space.get()) fallback=|| ()>
          <button class="icon-btn" aria-label=move || i18n.t("channel-new-title") title=move || i18n.t("channel-new-title") on:click=move |_| state.overlay.set(Overlay::NewChannel(state.space.get_untracked()))>
            <Icon name=IconName::Plus />
          </button>
        </Show>
        <Show when=move || !is_grouped.get() fallback=|| ()>
          <Show when=move || can_invite_to(state, state.space.get()) fallback=|| ()>
            <button class="icon-btn" aria-label=move || i18n.t("invite-title") title=move || i18n.t("invite-title") on:click=move |_| state.overlay.set(Overlay::InvitePeople(state.space.get_untracked()))>
              <Icon name=IconName::UserPlus />
            </button>
          </Show>
          <button class="icon-btn" aria-label=move || i18n.t("space-settings-title") title=move || i18n.t("space-settings-title") on:click=move |_| state.overlay.set(Overlay::SpaceSettings(state.space.get_untracked()))>
            <Icon name=IconName::Sliders />
          </button>
        </Show>
      </div>
      <GlobalEntries entries=entries id="sidebar-entries" />
      <ListFilterField filter=filter id="sidebar-filter" label_key="sidebar-filter" />
      <div class="sidebar-scroll">
        {move || {
          if is_grouped.get() {
            view! {
              <GroupedSections
                grouped=grouped
                collapsed=collapsed
                collapsed_spaces=collapsed_spaces
                shows_favorites_hint=shows_favorites_hint
              />
            }
              .into_any()
          } else {
            view! { <SectionList sections=sections.into() collapsed=collapsed shows_favorites_hint=shows_favorites_hint /> }
              .into_any()
          }
        }}
      </div>
    </nav>
  }
}

/// The conversation opened while unread stays in the "Unreads" section until another one opens, so
/// the list doesn't shift under the pointer (#890). Read untracked: the count dropping to zero
/// because the conversation is being read must not release it.
pub fn hold_unread_while_open(state: AppState) {
  Effect::new(move |_| {
    let held = match state.view.get() {
      MainView::Conversation(id) if state.held_unread.get_untracked() == Some(id) => Some(id),
      MainView::Conversation(id) => untrack(|| {
        state
          .read(|backend| backend.conversation(id))
          .filter(|conversation| state.row_attention(conversation).is_unread)
          .map(|conversation| conversation.id)
      }),
      _ => None,
    };
    if state.held_unread.get_untracked() != held {
      state.held_unread.set(held);
    }
  });
}

/// The entries that are not about one space: threads, calls, people, meetings, saved items. Home
/// and the space sidebar both start with them; activity is on the rail, search in the top bar.
#[component]
pub fn GlobalEntries(entries: EntriesDisclosure, id: &'static str) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();

  let is_threads =
    move || state.view.get() == MainView::Activity && state.activity_filter.get() == ActivityFilter::Threads;
  // One row of pills on a phone (#703), folded away there when the user chose so; a list on wide
  // layouts, which ignore the folding.
  view! {
    <div class="sb-entries" id=id class:is-collapsed=move || entries.is_collapsed.get()>
      // Threads, calls and the directory first, in the same place in Home and every space (#299).
      <button
        class="sb-item sb-threads"
        class:current=is_threads
        aria-current=move || is_threads().then_some("page")
        on:click=move |_| state.open_threads()
      >
        <Icon name=IconName::Threads />
        <span class="sb-name">{move || i18n.t("sidebar-threads")}</span>
      </button>
      <button
        class="sb-item sb-calls"
        class:current=move || state.view.get() == MainView::Calls
        aria-current=move || (state.view.get() == MainView::Calls).then_some("page")
        on:click=move |_| state.open_calls()
      >
        <Icon name=IconName::Phone />
        <span class="sb-name">{move || i18n.t("sidebar-calls")}</span>
      </button>
      <button
        class="sb-item"
        class:current=move || state.view.get() == MainView::Directory
        aria-current=move || (state.view.get() == MainView::Directory).then_some("page")
        on:click=move |_| state.open_directory()
      >
        <Icon name=IconName::Users />
        <span class="sb-name">{move || i18n.t("sidebar-people")}</span>
      </button>
      {use_context::<MeetingsHub>().map(|_| {
        view! {
          <button
            class="sb-item sb-meetings"
            class:current=move || state.view.get() == MainView::Meetings
            aria-current=move || (state.view.get() == MainView::Meetings).then_some("page")
            on:click=move |_| state.open_meetings()
          >
            <Icon name=IconName::Calendar />
            <span class="sb-name">{move || i18n.t("sidebar-meetings")}</span>
          </button>
        }
      })}
      <button
        class="sb-item"
        class:current=move || state.view.get() == MainView::Saved
        aria-current=move || (state.view.get() == MainView::Saved).then_some("page")
        on:click=move |_| state.open_saved()
      >
        <Icon name=IconName::Bookmark />
        <span class="sb-name">{move || i18n.t("sidebar-saved")}</span>
        <span class="visually-hidden" prop:hidden=move || state.due_reminders.get() == 0>
          {move || i18n.t_count("reminders-due-count", state.due_reminders.get() as usize)}
        </span>
        <CountBadge count=state.due_reminders is_decorative=true maybe_cap=SIDEBAR_BADGE_CAP />
      </button>
      <ScheduledEntry />
      <button
        class="sb-item"
        class:current=move || state.view.get() == MainView::Drafts
        aria-current=move || (state.view.get() == MainView::Drafts).then_some("page")
        on:click=move |_| state.open_drafts()
      >
        <Icon name=IconName::Compose />
        <span class="sb-name">{move || i18n.t("sidebar-drafts")}</span>
      </button>
      // Files is a place on the rail (#1510), not an entry here: one way there.
    </div>
  }
}

/// Whether the global entries are folded away on a phone (#703). Remembered on this device, the
/// same for Home and the space sidebar; wide layouts always show the entries.
#[derive(Clone, Copy)]
pub struct EntriesDisclosure {
  is_collapsed: RwSignal<bool>,
}

impl EntriesDisclosure {
  pub fn new() -> Self {
    let is_collapsed = RwSignal::new(load_json::<bool>(KEY_ENTRIES_COLLAPSED).unwrap_or(false));
    Effect::new(move |previous: Option<bool>| {
      let now = is_collapsed.get();
      // Nothing to write for the value just read.
      if previous.is_some() {
        store_json(KEY_ENTRIES_COLLAPSED, &now);
      }
      now
    });
    Self { is_collapsed }
  }

  fn toggle(self) {
    self.is_collapsed.update(|collapsed| *collapsed = !*collapsed);
  }
}

impl Default for EntriesDisclosure {
  fn default() -> Self {
    Self::new()
  }
}

/// The chevron beside a sidebar's title that folds its global entries away on a phone; wide layouts
/// hide it.
#[component]
pub fn EntriesToggle(entries: EntriesDisclosure, controls: &'static str) -> impl IntoView {
  let i18n = use_i18n();
  view! {
    <button
      type="button"
      class="icon-btn sb-entries-toggle"
      class:is-collapsed=move || entries.is_collapsed.get()
      aria-label=move || i18n.t("sidebar-shortcuts")
      title=move || i18n.t("sidebar-shortcuts")
      aria-controls=controls
      aria-expanded=move || (!entries.is_collapsed.get()).to_string()
      on:click=move |_| entries.toggle()
    >
      <Icon name=IconName::ChevronDown />
    </button>
  }
}

/// The text filter of a sidebar's list (#703). Wide layouts always show its field; on a phone the
/// field waits behind a search button in the sidebar's header until it is used, so the list starts
/// near the top of the screen. It stays while it holds text.
#[derive(Clone, Copy)]
pub struct ListFilter {
  pub query: RwSignal<String>,
  is_open: RwSignal<bool>,
  wrap: NodeRef<html::Div>,
  field: NodeRef<html::Input>,
  toggle: NodeRef<html::Button>,
}

impl ListFilter {
  pub fn new() -> Self {
    Self {
      query: RwSignal::new(String::new()),
      is_open: RwSignal::new(false),
      wrap: NodeRef::new(),
      field: NodeRef::new(),
      toggle: NodeRef::new(),
    }
  }

  /// Shows the field and puts the caret in it. The class goes on by hand before the focus: the
  /// reactive class follows a moment later, and a hidden field can't take focus (on iOS, the
  /// keyboard only opens for a focus inside the tap).
  fn open(self) {
    if let Some(wrap) = self.wrap.get_untracked() {
      drop(wrap.class_list().add_1("is-open"));
    }
    self.is_open.set(true);
    if let Some(field) = self.field.get_untracked() {
      drop(field.focus());
    }
  }

  fn close_if_empty(self) {
    if self.query.with_untracked(String::is_empty) {
      self.is_open.set(false);
    }
  }

  /// Hides the field from the keyboard; the focus goes back to the button that opened it.
  fn close(self) {
    self.is_open.set(false);
    if let Some(toggle) = self.toggle.get_untracked() {
      drop(toggle.focus());
    }
  }
}

impl Default for ListFilter {
  fn default() -> Self {
    Self::new()
  }
}

/// The search button that opens a [`ListFilter`] on a phone; wide layouts hide it.
#[component]
pub fn ListFilterToggle(
  filter: ListFilter,
  field_id: &'static str,
  label_key: &'static str,
) -> impl IntoView {
  let i18n = use_i18n();
  view! {
    <button
      type="button"
      class="icon-btn sb-filter-toggle"
      aria-label=move || i18n.t(label_key)
      title=move || i18n.t(label_key)
      aria-controls=field_id
      node_ref=filter.toggle
      aria-expanded=move || filter.is_open.get().to_string()
      // Keeps the focus in an open field, so its blur doesn't close it under the press.
      on:mousedown=|ev| ev.prevent_default()
      on:click=move |_| filter.open()
    >
      <Icon name=IconName::Search />
    </button>
  }
}

/// The field of a [`ListFilter`]. Escape clears it, a second Escape (or leaving it empty) hides it
/// again on a phone.
#[component]
pub fn ListFilterField(filter: ListFilter, id: &'static str, label_key: &'static str) -> impl IntoView {
  let i18n = use_i18n();
  let query = filter.query;
  view! {
    <div
      class="chats-filter"
      class:is-open=move || filter.is_open.get()
      class:has-query=move || !query.with(String::is_empty)
      node_ref=filter.wrap
    >
      <label class="visually-hidden" for=id>{move || i18n.t(label_key)}</label>
      <input
        id=id
        class="input"
        type="search"
        autocomplete="off"
        spellcheck="false"
        placeholder=move || i18n.t(label_key)
        node_ref=filter.field
        prop:value=move || query.get()
        on:input=move |ev| query.set(event_target_value(&ev))
        on:blur=move |_| filter.close_if_empty()
        on:keydown=move |ev| {
          if ev.key() != "Escape" {
            return;
          }
          if !query.with_untracked(String::is_empty) {
            ev.stop_propagation();
            query.set(String::new());
          } else if filter.is_open.get_untracked() {
            ev.stop_propagation();
            filter.close();
          }
        }
      />
    </div>
  }
}

/// The sections of the sidebar, each built once: a section and its rows stay while their channels
/// change (new messages, unread counts, presence), so nothing on screen is built again that didn't
/// change (issue #687). A section only goes when it has no channels left.
#[component]
fn SectionList(
  sections: Signal<Vec<Section>>,
  collapsed: RwSignal<HashSet<SectionKind>>,
  /// Keeps an empty Favorites section, after Unreads, to show how to add favorites.
  shows_favorites_hint: Signal<bool>,
) -> impl IntoView {
  let kinds = move || {
    let mut kinds = sections.with(|sections| sections.iter().map(|section| section.kind).collect::<Vec<_>>());
    if shows_favorites_hint.get() && !kinds.contains(&SectionKind::Favorites) {
      let at = usize::from(kinds.first() == Some(&SectionKind::Unreads));
      kinds.insert(at, SectionKind::Favorites);
    }
    kinds
  };
  view! {
    <For
      each=kinds
      key=|kind| *kind
      let:kind
    >
      <SidebarSection kind=kind conversations=section_conversations(sections, kind) collapsed=collapsed />
    </For>
  }
}

/// The channels of the section of `kind`; the last ones once it is gone (it is about to be removed).
/// Favorites can stay without any (its hint), so it never keeps the last ones.
fn section_conversations(sections: Signal<Vec<Section>>, kind: SectionKind) -> Memo<Vec<Conversation>> {
  Memo::new(move |previous: Option<&Vec<Conversation>>| {
    sections
      .with(|sections| {
        sections
          .iter()
          .find(|section| section.kind == kind)
          .map(|section| section.conversations.clone())
      })
      .or_else(|| previous.filter(|_| kind != SectionKind::Favorites).cloned())
      .unwrap_or_default()
  })
}

/// The grouped layout: unread and favorite channels, then one collapsible group per space.
#[component]
fn GroupedSections(
  grouped: Memo<GroupedSidebar>,
  collapsed: RwSignal<HashSet<SectionKind>>,
  collapsed_spaces: RwSignal<HashSet<SpaceId>>,
  shows_favorites_hint: Signal<bool>,
) -> impl IntoView {
  let top = Signal::derive(move || grouped.with(|grouped| grouped.top.clone()));
  view! {
    <SectionList sections=top collapsed=collapsed shows_favorites_hint=shows_favorites_hint />
    <For
      each=move || grouped.with(|grouped| grouped.spaces.iter().map(|group| group.space).collect::<Vec<_>>())
      key=|space| *space
      let:space
    >
      <SpaceGroupSection space=space grouped=grouped collapsed=collapsed_spaces />
    </For>
  }
}

/// The channels of one space, under a header with the space's name, a mute toggle and its settings.
#[component]
fn SpaceGroupSection(
  space: SpaceId,
  grouped: Memo<GroupedSidebar>,
  collapsed: RwSignal<HashSet<SpaceId>>,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  // Like `section_conversations`: the last one once the space has no group any more.
  let group = Memo::new(move |previous: Option<&Option<SpaceGroup>>| {
    grouped
      .with(|grouped| grouped.spaces.iter().find(|group| group.space == space).cloned())
      .or_else(|| previous.cloned().flatten())
  });
  let conversations = Memo::new(move |_| {
    group
      .with(|group| group.as_ref().map(|group| group.conversations.clone()))
      .unwrap_or_default()
  });
  let space_id = space.to_string();
  let is_collapsed = move || collapsed.with(|set| set.contains(&space));
  let mentions = Memo::new(move |_| conversations.with(|list| state.list_attention(list)).loud);
  let list_id = format!("sb-space-{space_id}");
  let phase = RwSignal::new(SectionPhase::Still);
  let space_menu = EntryMenuTrigger::new(MenuEntry::Space(space));
  let is_muted = {
    let space_id = space_id.clone();
    Memo::new(move |_| {
      state
        .settings
        .prefs
        .with(|prefs| prefs.notifications.is_space_muted(&space_id))
    })
  };
  let name = Memo::new(move |_| {
    group
      .with(|group| group.as_ref().map(|group| group.name.clone()))
      .unwrap_or_default()
  });
  let toggle_label = move || {
    i18n.t_with(
      if is_muted.get() {
        "space-unmute"
      } else {
        "space-mute"
      },
      &[("name", &name.get())],
    )
  };

  view! {
    <section class="sb-section sb-space-group" class:muted=move || is_muted.get()>
      <div class="sb-section-head sb-space-head">
        <button
          class="sb-space-toggle"
          class:is-pressing=move || space_menu.is_pressing()
          aria-expanded=move || (!is_collapsed()).to_string()
          aria-controls=list_id.clone()
          on:pointerdown=move |ev| space_menu.on_pointerdown(&ev)
          on:pointermove=move |ev| space_menu.on_pointermove(&ev)
          on:pointerup=move |_| space_menu.on_pointerup()
          on:pointercancel=move |_| space_menu.on_pointerup()
          on:contextmenu=move |ev| space_menu.on_contextmenu(&ev)
          on:keydown=move |ev| space_menu.on_keydown(&ev)
          on:click:capture=move |ev| space_menu.on_click_capture(&ev)
          on:click=move |_| {
            collapsed.update(|set| {
              if set.remove(&space) {
                phase.set(SectionPhase::Opening);
              } else {
                set.insert(space);
                close_section(phase);
              }
            });
          }
        >
          <Icon name=IconName::ChevronDown class="chevron" />
          <span translate="no">{move || name.get()}</span>
          {move || {
            let mentions = mentions.get();
            (is_collapsed() && mentions > 0).then(|| view! { <span class="badge-count">{mentions}</span> })
          }}
        </button>
        <button
          class="icon-btn icon-btn-small"
          aria-pressed=move || is_muted.get().to_string()
          aria-label=toggle_label
          title=toggle_label
          on:click={
            let space_id = space_id.clone();
            move |_| {
              state.settings.prefs.update(|prefs| {
                let muted = prefs.notifications.is_space_muted(&space_id);
                prefs.notifications.set_space(&space_id, space_mute_entry(!muted));
              })
            }
          }
        >
          <Icon name=IconName::Bell />
        </button>
        <Show when=move || can_invite_to(state, space) fallback=|| ()>
          <button
            class="icon-btn icon-btn-small"
            aria-label=move || i18n.t("invite-title")
            title=move || i18n.t("invite-title")
            on:click=move |_| state.overlay.set(Overlay::InvitePeople(space))
          >
            <Icon name=IconName::UserPlus />
          </button>
        </Show>
        <button
          class="icon-btn icon-btn-small"
          aria-label=move || i18n.t("space-settings-title")
          title=move || i18n.t("space-settings-title")
          on:click=move |_| state.overlay.set(Overlay::SpaceSettings(space))
        >
          <Icon name=IconName::Sliders />
        </button>
      </div>
      <ul
        id=list_id
        hidden=move || is_collapsed() && phase.get() != SectionPhase::Closing
        class:is-opening=move || phase.get() == SectionPhase::Opening
        // A closed list keeps its exit's end while hidden: dropping both at once can draw it for a frame.
        class:is-closing=move || phase.get() == SectionPhase::Closing || is_collapsed()
        class:sb-sortable=move || state.has_custom_order(space)
        on:animationend=move |ev| end_phase(&ev, phase)
      >
        <ConversationRows conversations=conversations is_sortable=true />
      </ul>
    </section>
  }
}

/// The rows of a section, one per conversation, each built once and updated in place. In a
/// section the space's order applies to (`is_sortable`), and while that order is the person's own,
/// a row dragged onto another takes its place, and Ctrl+Shift+↑/↓ moves the focused one (#2720).
#[component]
fn ConversationRows(conversations: Memo<Vec<Conversation>>, is_sortable: bool) -> impl IntoView {
  let state = use_app_state();
  let by_id = items_by_key(conversations.into(), |conv: &Conversation| conv.id);
  let drag = RowDrag::new();
  // Positions are read when they are needed: the rows stay while the order changes.
  let index_of =
    move |id: ConversationId| conversations.with_untracked(|list| list.iter().position(|conv| conv.id == id));
  let space_of = move |id: ConversationId| {
    conversations.with_untracked(|list| {
      list
        .iter()
        .find(|conv| conv.id == id)
        .and_then(|conv| conv.maybe_space)
    })
  };
  let is_custom = move |id: ConversationId| {
    is_sortable && space_of(id).is_some_and(|space| untrack(|| state.has_custom_order(space)))
  };
  view! {
    <For each=move || conversations.get() key=|conv| conv.id let:conv>
      {
        let id = conv.id;
        view! {
          // Dragged onto Favorites, a channel becomes a favorite (#299).
          <li
            draggable="true"
            class:is-dragging=move || drag.dragged.get() == Some(id)
            class:is-drop-before=move || drag.over.get() == Some((id, DropSide::Before))
            class:is-drop-after=move || drag.over.get() == Some((id, DropSide::After))
            on:dragstart=move |ev| {
              start_conversation_drag(&ev, id);
              if is_custom(id) {
                drag.dragged.set(Some(id));
              }
            }
            on:dragend=move |_| drag.clear()
            on:dragover=move |ev| {
              let Some(moving) = drag.dragged.get_untracked() else {
                return;
              };
              let (Some(from), Some(to)) = (index_of(moving), index_of(id)) else {
                return;
              };
              ev.prevent_default();
              let side = if from < to { DropSide::After } else { DropSide::Before };
              let over = (moving != id).then_some((id, side));
              if drag.over.get_untracked() != over {
                drag.over.set(over);
              }
            }
            on:dragleave=move |_| {
              if drag.over.get_untracked().is_some_and(|(over, _)| over == id) {
                drag.over.set(None);
              }
            }
            on:drop=move |ev| {
              let Some(moving) = drag.dragged.get_untracked() else {
                return;
              };
              ev.prevent_default();
              drag.clear();
              if let Some(space) = space_of(id) {
                state.place_channel(space, moving, id);
              }
            }
            on:keydown=move |ev| {
              if !(ev.ctrl_key() && ev.shift_key()) || !is_custom(id) {
                return;
              }
              let step = match ev.key().as_str() {
                "ArrowUp" => MoveStep::Up,
                "ArrowDown" => MoveStep::Down,
                _ => return,
              };
              ev.prevent_default();
              if state.step_channel(id, step) {
                // The moved row is put in its new place; keep the keyboard focus on it.
                set_timeout(move || focus_sidebar_item(id), std::time::Duration::ZERO);
              }
            }
          >
            <SidebarItem conversation=keyed_item(by_id, id, conv) />
          </li>
        }
      }
    </For>
  }
}

/// Which side of a row a dragged channel lands on: the side it comes from is passed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DropSide {
  Before,
  After,
}

/// A channel being dragged within its section, and the row it would land on.
#[derive(Clone, Copy)]
struct RowDrag {
  dragged: RwSignal<Option<ConversationId>>,
  over: RwSignal<Option<(ConversationId, DropSide)>>,
}

impl RowDrag {
  fn new() -> Self {
    Self {
      dragged: RwSignal::new(None),
      over: RwSignal::new(None),
    }
  }

  fn clear(self) {
    self.dragged.set(None);
    self.over.set(None);
  }
}

/// The notification entry of a muted (or unmuted) space: "mute space" silences it until undone.
pub fn space_mute_entry(is_muted: bool) -> crate::prefs::ConversationNotify {
  crate::prefs::ConversationNotify {
    maybe_level: None,
    mute: if is_muted {
      crate::prefs::MuteFor::Forever
    } else {
      crate::prefs::MuteFor::Off
    },
  }
}

#[component]
fn SidebarSection(
  kind: SectionKind,
  conversations: Memo<Vec<Conversation>>,
  collapsed: RwSignal<HashSet<SectionKind>>,
) -> impl IntoView {
  let i18n = use_i18n();
  let is_collapsed = move || collapsed.with(|set| set.contains(&kind));
  let state = use_app_state();
  // Hidden mentions and unread DMs stay red (like every other badge); plain unread messages in
  // channels that aren't muted are quiet.
  let hidden = Memo::new(move |_| conversations.with(|list| state.list_attention(list)));
  let list_id = format!("sb-{}", kind.slug());
  // Only a click animates the rows, not a re-render with new counts.
  let phase = RwSignal::new(SectionPhase::Still);
  // The "Channels" header's menu sorts the shown space's channels (#2720); the section stays
  // while the space changes, so the menu reads the space when it opens.
  let has_sort_menu = kind == SectionKind::Channels;
  let sort_menu =
    EntryMenuTrigger::following(Signal::derive(move || MenuEntry::ChannelList(state.space.get())));
  let is_custom = Memo::new(move |_| is_sortable(kind) && state.has_custom_order(state.space.get()));

  let is_drop_target = RwSignal::new(false);
  // A channel dragged from another section onto Favorites becomes one (#299); reordering inside
  // Favorites is FavoriteItems' own drag and carries no conversation.
  let on_dragover = move |ev: leptos::ev::DragEvent| {
    if kind == SectionKind::Favorites && carries_conversation(&ev) {
      ev.prevent_default();
      is_drop_target.set(true);
    }
  };
  let on_drop = move |ev: leptos::ev::DragEvent| {
    is_drop_target.set(false);
    if kind != SectionKind::Favorites {
      return;
    }
    let maybe_id = ev
      .data_transfer()
      .and_then(|transfer| transfer.get_data(CONVERSATION_DRAG_TYPE).ok())
      .and_then(|text| text.parse::<ConversationId>().ok());
    if let Some(id) = maybe_id {
      ev.prevent_default();
      state.write(|backend| backend.set_favorite(id, true));
      collapsed.update(|set| {
        set.remove(&SectionKind::Favorites);
      });
    }
  };
  view! {
    <section
      class="sb-section"
      class:is-drop-target=move || is_drop_target.get()
      on:dragover=on_dragover
      on:dragleave=move |_| is_drop_target.set(false)
      on:drop=on_drop
    >
      <div class="sb-section-row">
        <button
          class="sb-section-head"
          class:is-pressing=move || has_sort_menu && sort_menu.is_pressing()
          aria-expanded=move || (!is_collapsed()).to_string()
          aria-controls=list_id.clone()
          on:pointerdown=move |ev| {
            if has_sort_menu {
              sort_menu.on_pointerdown(&ev);
            }
          }
          on:pointermove=move |ev| {
            if has_sort_menu {
              sort_menu.on_pointermove(&ev);
            }
          }
          on:pointerup=move |_| sort_menu.on_pointerup()
          on:pointercancel=move |_| sort_menu.on_pointerup()
          on:contextmenu=move |ev| {
            if has_sort_menu {
              sort_menu.on_contextmenu(&ev);
            }
          }
          on:keydown=move |ev| {
            if has_sort_menu {
              sort_menu.on_keydown(&ev);
            }
          }
          on:click:capture=move |ev| sort_menu.on_click_capture(&ev)
          on:click=move |_| {
            collapsed.update(|set| {
              if set.remove(&kind) {
                phase.set(SectionPhase::Opening);
              } else {
                set.insert(kind);
                close_section(phase);
              }
            });
          }
        >
          <Icon name=IconName::ChevronDown class="chevron" />
          <span>{move || i18n.t(kind.title_key())}</span>
          {move || {
            let mentions = hidden.get().loud;
            (is_collapsed() && mentions > 0).then(|| view! { <span class="badge-count">{mentions}</span> })
          }}
          {move || {
            let unread = hidden.get().quiet;
            (is_collapsed() && unread > 0).then(|| view! { <span class="badge-count is-quiet">{unread}</span> })
          }}
        </button>
        {(kind == SectionKind::Unreads)
          .then(|| {
            view! {
              <button
                class="icon-btn icon-btn-small sb-section-action"
                aria-label=move || i18n.t("sidebar-mark-all-read")
                title=move || i18n.t("sidebar-mark-all-read")
                on:click=move |_| state.mark_all_read()
              >
                <Icon name=IconName::Check />
              </button>
            }
          })}
      </div>
      <ul
        id=list_id
        hidden=move || is_collapsed() && phase.get() != SectionPhase::Closing
        class:is-opening=move || phase.get() == SectionPhase::Opening
        // A closed list keeps its exit's end while hidden: dropping both at once can draw it for a frame.
        class:is-closing=move || phase.get() == SectionPhase::Closing || is_collapsed()
        class:sb-sortable=move || is_custom.get()
        on:animationend=move |ev| end_phase(&ev, phase)
      >
        {if kind == SectionKind::Favorites {
          view! {
            <FavoriteItems conversations=conversations />
            <Show when=move || conversations.with(Vec::is_empty) fallback=|| ()>
              <li class="sb-empty-hint">{move || i18n.t("sidebar-favorites-hint")}</li>
            </Show>
          }
            .into_any()
        } else {
          view! { <ConversationRows conversations=conversations is_sortable=is_sortable(kind) /> }.into_any()
        }}
      </ul>
      // The end of the channel list says where the others are.
      {(kind == SectionKind::Channels && !is_guest(state))
        .then(|| {
          view! {
            <button
              class="sb-more sb-footer"
              hidden=is_collapsed
              on:click=move |_| state.overlay.set(Overlay::BrowseChannels(state.space.get_untracked()))
            >
              {move || i18n.t("browse-title")}
            </button>
          }
        })}
    </section>
  }
}

/// Favorites can be put in order by dragging, or with Ctrl+Shift+↑/↓ on the focused one, unless
/// they are sorted newest first (the order is then not the user's to set).
#[component]
fn FavoriteItems(conversations: Memo<Vec<Conversation>>) -> impl IntoView {
  let state = use_app_state();
  let is_manual = move || {
    state
      .settings
      .prefs
      .with(|prefs| prefs.sidebar.favorites_sort == DmSort::Alphabetical)
  };
  let by_id = items_by_key(conversations.into(), |conv: &Conversation| conv.id);
  let dragged = RwSignal::new(None::<ConversationId>);
  // Positions are read when they are needed: the rows stay while the order changes.
  let index_of =
    move |id: ConversationId| conversations.with_untracked(|list| list.iter().position(|conv| conv.id == id));
  let move_to = move |moved: ConversationId, to: usize| {
    if !is_manual() {
      return;
    }
    let shown: Vec<ConversationId> =
      conversations.with_untracked(|list| list.iter().map(|conv| conv.id).collect());
    state
      .settings
      .favorite_order
      .set(move_favorite(&shown, moved, to));
    // The moved row is put in its new place; keep the keyboard focus on it.
    set_timeout(move || focus_sidebar_item(moved), std::time::Duration::ZERO);
  };
  view! {
    <For each=move || conversations.get() key=|conv| conv.id let:conv>
      {
        let id = conv.id;
        view! {
          <li
            draggable=move || is_manual().to_string()
            on:dragstart=move |_| dragged.set(Some(id))
            on:dragend=move |_| dragged.set(None)
            on:dragover=move |ev| {
              if dragged.get_untracked().is_some() {
                ev.prevent_default();
              }
            }
            on:drop=move |ev| {
              if let Some(moving) = dragged.get_untracked() {
                ev.prevent_default();
                dragged.set(None);
                if let Some(index) = index_of(id) {
                  move_to(moving, index);
                }
              }
            }
            on:keydown=move |ev| {
              if !(ev.ctrl_key() && ev.shift_key()) {
                return;
              }
              let Some(index) = index_of(id) else {
                return;
              };
              let maybe_to = match ev.key().as_str() {
                "ArrowUp" => index.checked_sub(1),
                "ArrowDown" => Some(index + 1),
                _ => None,
              };
              if let Some(to) = maybe_to {
                ev.prevent_default();
                move_to(id, to);
              }
            }
          >
            <SidebarItem conversation=keyed_item(by_id, id, conv) />
          </li>
        }
      }
    </For>
  }
}

fn start_conversation_drag(ev: &leptos::ev::DragEvent, conversation: ConversationId) {
  if let Some(transfer) = ev.data_transfer() {
    // Setting drag data on a fresh drag doesn't fail; without it the row is simply not dropped.
    drop(transfer.set_data(CONVERSATION_DRAG_TYPE, &conversation.to_string()));
    transfer.set_effect_allowed("link");
  }
}

/// Whether a drag carries a sidebar row (its data can only be read on drop).
fn carries_conversation(ev: &leptos::ev::DragEvent) -> bool {
  ev.data_transfer().is_some_and(|transfer| {
    let types = transfer.types();
    (0..types.length()).any(|index| types.get(index).as_string().as_deref() == Some(CONVERSATION_DRAG_TYPE))
  })
}

fn focus_sidebar_item(conversation: ConversationId) {
  let selector = format!("[data-conversation=\"{conversation}\"]");
  if let Some(element) = web_sys::window()
    .and_then(|window| window.document())
    .and_then(|document| document.query_selector(&selector).ok().flatten())
    .and_then(|element| element.dyn_into::<web_sys::HtmlElement>().ok())
  {
    drop(element.focus());
  }
}

/// The largest unread count a sidebar row shows; above it the badge says "99+" (#891).
const SIDEBAR_BADGE_CAP: u32 = 99;

/// One conversation of the sidebar. Built once per row; what it shows follows `conversation`, so a
/// new count or presence changes the badge or the dot, not the whole row (issue #687).
#[component]
pub fn SidebarItem(
  #[prop(into)] conversation: Signal<Conversation>,
  /// The space the channel belongs to, shown after its name where the list is not that space's own
  /// (a favorite channel in Chats, #1152): names repeat across spaces.
  #[prop(optional, into)]
  maybe_space_name: Option<Signal<String>>,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  // A conversation keeps its id and kind.
  let (id, kind) = conversation.with_untracked(|conv| (conv.id, conv.kind));
  let is_current = move || state.view.get() == MainView::Conversation(id);
  let attention = Memo::new(move |_| conversation.with(|conv| state.row_attention(conv)));
  let is_muted = Memo::new(move |_| attention.get().is_muted);
  let is_unread = Memo::new(move |_| attention.get().is_unread);
  let mentions = Memo::new(move |_| attention.get().mentions);
  let unread = Memo::new(move |_| attention.get().unread);
  let badge = Memo::new(move |_| attention.get().maybe_badge);
  let badge_count = Signal::derive(move || badge.get().map_or(0, |badge| badge.count));
  let badge_tone = Signal::derive(move || match badge.get().map(|badge| badge.tone) {
    Some(RowBadgeTone::Quiet) => BadgeTone::Unread,
    _ => BadgeTone::Mention,
  });
  let is_catching_up = Memo::new(move |_| conversation.with(|conv| conv.is_catching_up));
  let has_draft = draft_marker(conversation, id);
  let name = Memo::new(move |_| conversation.with(|conv| conv.name.clone()));
  let me = state.me().id;
  // The other person of a DM.
  let maybe_peer = Memo::new(move |_| {
    (kind == ConversationKind::Direct)
      .then(|| conversation.with(|conv| conv.member_ids.iter().copied().find(|member| *member != me)))
      .flatten()
  });
  let maybe_other = Memo::new(move |_| {
    maybe_peer
      .get()
      .and_then(|member| state.read(|backend| backend.user(member)))
  });

  // A direct conversation's row says the person's presence in its label (#2282); the dot beside
  // the name is the only place the state shows, and the label overrides what the row contains.
  let dm_presence = StoredValue::new(None::<Memo<PresenceStatus>>);
  let leading = match kind {
    ConversationKind::Public | ConversationKind::Private | ConversationKind::Integration => {
      let fallback = channel_fallback_icon(kind).unwrap_or(IconName::Hash);
      let version = Memo::new(move |_| conversation.with(|conv| conv.maybe_image_version.clone()));
      view! { <ChannelGlyph conversation=id maybe_version=version fallback=fallback /> }.into_any()
    },
    ConversationKind::Group => view! { <Icon name=IconName::Users /> }.into_any(),
    ConversationKind::Direct => {
      // Presence arrives later than the row is built, so it is read reactively.
      let presence = Memo::new(move |_| {
        maybe_other.with(|maybe_user| {
          maybe_user
            .as_ref()
            .map_or(PresenceStatus::Offline, |user| user.presence)
        })
      });
      dm_presence.set_value(Some(presence));
      view! { <span class="dm-dot">{move || view! { <PresenceDot presence=presence.get() is_labelled=false /> }}</span> }
        .into_any()
    },
  };
  let status_emoji = Memo::new(move |_| {
    maybe_other.with(|maybe_user| {
      maybe_user
        .as_ref()
        .and_then(|user| user.maybe_custom_status.as_ref())
        .map(|status| status.emoji.clone())
    })
  });
  let has_external = Memo::new(move |_| {
    state.shows_guest_markers()
      && conversation.with(|conv| {
        state.read(|backend| crate::components::channel_view::has_external_members(backend, conv))
      })
  });
  let is_peer_in_call = Memo::new(move |_| {
    maybe_peer
      .get()
      .is_some_and(|peer| state.read(|backend| backend.is_in_call(peer)))
  });
  let menu = EntryMenuTrigger::new(MenuEntry::Conversation(id));
  // "typing…" in a DM, "Alice is typing…" elsewhere (#882); replies in threads don't count.
  let typing = typing_text(id, None, kind == ConversationKind::Direct);
  let label = move || {
    let aria_name = name.get();
    let mentions = mentions.get();
    let unread = unread.get();
    let label = if is_catching_up.get() {
      i18n.t_with("sidebar-item-catching-up", &[("name", &aria_name)])
    } else if mentions > 0 && !is_muted.get() && unread > mentions {
      // More unread messages than mentions, so the unread count is always plural.
      i18n.t_count_with(
        "sidebar-item-unread-mentions",
        mentions as usize,
        &[("name", &aria_name), ("unread", &unread.to_string())],
      )
    } else if mentions > 0 {
      i18n.t_with(
        "sidebar-item-mentions",
        &[("name", &aria_name), ("count", &mentions.to_string())],
      )
    } else if unread > 0 {
      i18n.t_count_with("sidebar-item-unread", unread as usize, &[("name", &aria_name)])
    } else {
      aria_name
    };
    let label = match maybe_space_name {
      Some(space) => i18n.t_with(
        "sidebar-item-in-space",
        &[("label", &label), ("space", &space.get())],
      ),
      None => label,
    };
    let label = if is_muted.get() {
      i18n.t_with("sidebar-item-muted-label", &[("label", &label)])
    } else {
      label
    };
    let label = if has_draft.get() {
      i18n.t_with("sidebar-item-draft-label", &[("label", &label)])
    } else {
      label
    };
    let label = match dm_presence.get_value() {
      Some(presence) => i18n.t_with(
        "sidebar-item-presence",
        &[
          ("label", &label),
          (
            "status",
            &i18n.t(crate::components::avatar::presence_key(presence.get())),
          ),
        ],
      ),
      None => label,
    };
    match typing.get() {
      Some(typing) => format!("{label}, {typing}"),
      None => label,
    }
  };

  // Name and space share one line, so every row has the same height; the space shortens first
  // and stays in the tooltip.
  let name_view = match maybe_space_name {
    Some(space) => view! {
      <span class="sb-name" translate="no">{move || name.get()}</span>
      <span class="sb-space" translate="no" title=move || space.get()>{move || space.get()}</span>
    }
    .into_any(),
    None => view! { <span class="sb-name" translate="no">{move || name.get()}</span> }.into_any(),
  };

  let preview = RowPreview::new();
  let preview_id = format!("sb-preview-{id}");
  let described_by = preview_id.clone();

  view! {
    <button
      class="sb-item"
      class:current=is_current
      class:unread=move || is_unread.get()
      class:muted=move || is_muted.get()
      class:catching-up=move || is_catching_up.get()
      class:is-pressing=move || menu.is_pressing()
      data-conversation=id.to_string()
      aria-current=move || is_current().then_some("page")
      aria-label=label
      aria-describedby=move || preview.is_shown().then(|| described_by.clone())
      on:pointerdown=move |ev| {
        preview.hide_now();
        menu.on_pointerdown(&ev)
      }
      on:pointerenter=move |ev| {
        // A finger has no hover; a tap opens the conversation.
        if ev.pointer_type() == "mouse" && !is_current() {
          preview.show_soon(event_target::<web_sys::Element>(&ev));
        }
      }
      on:pointerleave=move |_| preview.hide_soon()
      on:focus=move |ev| {
        // Keyboard focus only: a click focuses the row too and would open the card at once.
        let element = event_target::<web_sys::Element>(&ev);
        if !is_current() && element.matches(":focus-visible").unwrap_or(false) {
          preview.show_soon(element);
        }
      }
      on:blur=move |_| preview.hide_now()
      on:pointermove=move |ev| menu.on_pointermove(&ev)
      on:pointerup=move |_| menu.on_pointerup()
      on:pointercancel=move |_| menu.on_pointerup()
      on:contextmenu=move |ev| {
        preview.hide_now();
        menu.on_contextmenu(&ev)
      }
      on:keydown=move |ev| {
        // Esc dismisses the card without moving the focus (WCAG 1.4.13).
        if ev.key() == "Escape" && preview.is_shown() {
          ev.stop_propagation();
          preview.hide_now();
        }
        menu.on_keydown(&ev)
      }
      on:click:capture=move |ev| menu.on_click_capture(&ev)
      on:click=move |_| {
        preview.hide_now();
        state.open_conversation(id)
      }
    >
      {leading} {name_view} {move || status_emoji.get().map(|emoji| view! { <span class="sb-status" aria-hidden="true">{emoji}</span> })}
      {move || {
        typing.get().map(|text| {
          view! {
            <span class="sb-typing" aria-hidden="true" translate="no">
              <TypingDots />
              <span class="sb-typing-text">{text}</span>
            </span>
          }
        })
      }}
      {move || {
        has_external
          .get()
          .then(|| view! { <span class="sb-external" title=i18n.t("external-badge-detail")><Icon name=IconName::User /></span> })
      }}
      {move || {
        is_peer_in_call
          .get()
          .then(|| view! { <span class="sb-call" title=i18n.t("presence-in-call")><Icon name=IconName::Phone /></span> })
      }}
      {move || is_muted.get().then(|| view! { <span class="sb-muted-icon" title=i18n.t("sidebar-item-muted")><Icon name=IconName::BellOff /></span> })}
      {move || has_draft.get().then(|| view! { <DraftMark /> })}
      {move || is_catching_up.get().then(|| view! { <span class="sb-catching-up" aria-hidden="true" title=i18n.t("catching-up")><Icon name=IconName::Clock /></span> })}
      <CountBadge count=badge_count tone=badge_tone is_decorative=true maybe_cap=SIDEBAR_BADGE_CAP />
    </button>
    {move || preview.position().map(|(top, left)| view! {
      <ConversationPreview
        conversation=id
        name=name.get_untracked()
        top=top
        left=left
        id=preview_id.clone()
        on_enter=Callback::new(move |()| preview.cancel())
        on_leave=Callback::new(move |()| preview.hide_soon())
      />
    })}
  }
}

/// The hover and focus preview of one row (#2078): where the card is while it shows, and the timer
/// that opens or closes it. Each new start or stop cancels the one before it.
#[derive(Clone, Copy)]
struct RowPreview {
  maybe_position: RwSignal<Option<(f64, f64)>>,
  generation: StoredValue<u32>,
}

impl RowPreview {
  fn new() -> Self {
    Self {
      maybe_position: RwSignal::new(None),
      generation: StoredValue::new(0),
    }
  }

  fn position(self) -> Option<(f64, f64)> {
    self.maybe_position.get()
  }

  fn is_shown(self) -> bool {
    self.maybe_position.get().is_some()
  }

  /// Opens the card beside `anchor` once it rested for [`PREVIEW_DELAY`].
  fn show_soon(self, anchor: web_sys::Element) {
    self.after(PREVIEW_DELAY, move || {
      let rect = anchor.get_bounding_client_rect();
      let window_height = web_sys::window()
        .and_then(|window| window.inner_height().ok())
        .and_then(|height| height.as_f64())
        .unwrap_or(f64::MAX);
      // Right of the row, with its top at the row's, moved up where the card would leave the window.
      let top = rect.top().min(window_height - PREVIEW_HEIGHT_PX - 8.0).max(4.0);
      self.maybe_position.try_set(Some((top, rect.right() + 8.0)));
    });
  }

  fn hide_soon(self) {
    self.after(PREVIEW_GRACE, move || {
      self.maybe_position.try_set(None);
    });
  }

  fn hide_now(self) {
    self.cancel();
    self.maybe_position.try_set(None);
  }

  /// Keeps the card: the pointer reached it.
  fn cancel(self) {
    self.generation.try_update_value(|generation| *generation += 1);
  }

  fn after(self, delay: Duration, action: impl FnOnce() + 'static) {
    self.cancel();
    let generation = self.generation.try_get_value();
    set_timeout(
      move || {
        if generation.is_some() && self.generation.try_get_value() == generation {
          action();
        }
      },
      delay,
    );
  }
}

/// Whether a row shows the pencil of a draft (#1220): not on the open conversation, where the text
/// is in front of the user and the pencil would only blink in while they type. Reads the row's own
/// entry, so the marker costs the sidebar nothing but a comparison.
pub(crate) fn draft_marker(conversation: Signal<Conversation>, id: ConversationId) -> Memo<bool> {
  let state = use_app_state();
  Memo::new(move |_| {
    conversation.with(|conv| conv.maybe_draft_preview.is_some())
      && state.view.get() != MainView::Conversation(id)
  })
}

/// The pencil of a row with a draft; the row's label says it for screen readers.
#[component]
pub(crate) fn DraftMark() -> impl IntoView {
  let i18n = use_i18n();
  view! { <span class="sb-draft" title=move || i18n.t("sidebar-item-draft")><Icon name=IconName::Compose /></span> }
}

/// How the rows of a sidebar section move after a click on its head: they slide in when it opens
/// and out when it closes (#371); the list is only hidden once the exit played.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SectionPhase {
  Still,
  Opening,
  Closing,
}

/// Plays the exit of a section the user just collapsed; its rows stay until it ended.
fn close_section(phase: RwSignal<SectionPhase>) {
  phase.set(SectionPhase::Closing);
  set_timeout(
    move || {
      phase.try_update(|phase| {
        if *phase == SectionPhase::Closing {
          *phase = SectionPhase::Still;
        }
      });
    },
    SECTION_EXIT,
  );
}

/// Ends a section's opening or closing when its own animation ended. `animationend` bubbles: a
/// badge animating inside the list must not end it early (issue #328).
fn end_phase(ev: &leptos::ev::AnimationEvent, phase: RwSignal<SectionPhase>) {
  if ev.target() == ev.current_target() {
    phase.set(SectionPhase::Still);
  }
}

/// The way to the messages waiting for their time: offered while scheduling is allowed or something
/// waits, with the number of those that need the user (docs/scheduled-messages.md: nothing waits
/// silently).
#[component]
fn ScheduledEntry() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let overview = Memo::new(move |_| state.read(|backend| backend.scheduled_overview()));
  let is_offered =
    move || overview.with(|overview| overview.policy.is_enabled || !overview.messages.is_empty());
  let waiting_for_me = Memo::new(move |_| {
    overview.with(|overview| {
      let count = overview
        .messages
        .iter()
        .filter(|message| needs_attention(message.status))
        .count();
      u32::try_from(count).unwrap_or(u32::MAX)
    })
  });
  view! {
    <Show when=is_offered fallback=|| ()>
      <button
        class="sb-item"
        class:current=move || state.view.get() == MainView::Scheduled
        aria-current=move || (state.view.get() == MainView::Scheduled).then_some("page")
        on:click=move |_| state.open_scheduled()
      >
        <Icon name=IconName::Clock />
        <span class="sb-name">{move || i18n.t("sidebar-scheduled")}</span>
        <span
          class="visually-hidden"
          prop:hidden=move || waiting_for_me.get() == 0
        >
          {move || i18n.t_count("sidebar-scheduled-attention", waiting_for_me.get() as usize)}
        </span>
        <CountBadge count=waiting_for_me is_decorative=true maybe_cap=SIDEBAR_BADGE_CAP />
      </button>
    </Show>
  }
}
