//! Chats (the rail's first entry). DMs and group DMs live outside spaces (PLAN.md, ARCHITECTURE.md:
//! `conversations.space_id` is null for them), so they get their own entry on the space rail and
//! their own sidebar, as in Element or Discord: newest first, with a text filter, filter chips and "new message".

use std::collections::HashMap;

use leptos::prelude::*;
use wasm_bindgen::JsCast;

use crate::channel_access::{can_invite_to, can_start_any_direct, is_guest};
use crate::components::avatar::{Avatar, AvatarSize};
use crate::components::channel_view::shown_name;
use crate::components::entry_menu::EntryMenuTrigger;
use crate::components::icons::{Icon, IconName};
use crate::components::illustration::{Art, Illustration};
use crate::components::modal::Modal;
use crate::components::setup_checklist::SetupChecklist;
use crate::components::sidebar::{DraftMark, draft_marker};
use crate::components::sidebar::{
  EntriesDisclosure, EntriesToggle, GlobalEntries, ListFilter, ListFilterField, ListFilterToggle,
  SidebarItem, hold_unread_while_open,
};
use crate::components::space_tile::SpaceTile;

use crate::components::people_picker::PeoplePicker;
use crate::entry_actions::MenuEntry;
use crate::i18n::use_i18n;
use crate::model::{Conversation, ConversationKind, Space, SpaceId, User, UserId};
use crate::prefs::{DmSort, ListGrouping};
use crate::reactive::{items_by_key, keyed_item};
use crate::sections::{
  DirectList, DirectSectionKind, HomeFilter, ListOptions, RowBadgeTone, build_direct, build_list,
};
use crate::state::{MainView, Overlay, use_app_state};

/// Display limits offered for the list ("0" shows all).
const LIMIT_OPTIONS: [u32; 4] = [0, 5, 10, 20];

/// Rows the list layout adds at a time; a page is several screens, so scrolling doesn't run into
/// its end (#1151).
const LIST_PAGE_ROWS: usize = 100;
/// How far above the end of the list the next page comes in, in pixels.
const LIST_PAGE_AHEAD_PX: i32 = 800;

/// The sidebar of Home. `is_list`: the list layout's (#1151), which holds the channels of all spaces
/// too, a page at a time, with the spaces under it.
#[component]
pub fn HomeSidebar(#[prop(optional)] is_list: bool) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let show_all = RwSignal::new(false);
  let list_pages = RwSignal::new(1_usize);
  let show_options = RwSignal::new(false);
  let chip = RwSignal::new(HomeFilter::All);
  let filter = ListFilter::new();
  let query = filter.query;
  let entries = EntriesDisclosure::new();
  let list = Memo::new(move |_| {
    let (sort, limit) = state
      .settings
      .prefs
      .with(|prefs| (prefs.sidebar.dm_sort, prefs.sidebar.dm_limit as usize));
    if is_list {
      let maybe_space_order = state.list_space_order();
      let entries = state.list_entries();
      return state.settings.prefs.with(|prefs| {
        let options = ListOptions {
          sort,
          show_unreads_group: prefs.sidebar.shows_unreads_section,
          maybe_held_open: state.held_unread.get(),
          filter: &query.get(),
          chip: chip.get(),
          max_rows: list_pages.get() * LIST_PAGE_ROWS,
          maybe_space_order: maybe_space_order.as_deref(),
          notifications: &prefs.notifications,
        };
        build_list(entries, &options)
      });
    }
    let limit = if show_all.get() { 0 } else { limit };
    let entries = state.chats_entries();
    state.settings.prefs.with(|prefs| {
      build_direct(
        entries,
        sort,
        limit,
        &query.get(),
        chip.get(),
        &prefs.notifications,
      )
    })
  });
  // Notes to self are there from the start; they alone don't make the list less empty.
  let has_others = Memo::new(move |_| {
    is_list
      || state.read(|backend| {
        backend
          .direct_conversations()
          .iter()
          .any(|conversation| !conversation.is_notes_to_self)
          || !backend.favorite_channels().is_empty()
      })
  });
  let is_filtered_out = Memo::new(move |_| list.with(|list| list.sections.is_empty()));
  let is_filtering = move || chip.get() != HomeFilter::All || !query.with(|query| query.trim().is_empty());
  if is_list {
    hold_unread_while_open(state);
    // Another filter starts from its first page again.
    Effect::new(move |_| {
      chip.track();
      query.track();
      if list_pages.get_untracked() != 1 {
        list_pages.set(1);
      }
    });
  }
  let show_more = Callback::new(move |()| {
    if is_list {
      list_pages.update(|pages| *pages += 1);
    } else {
      show_all.set(true);
    }
  });
  let chips: &'static [HomeFilter] = if is_list {
    &HomeFilter::LIST_CHIPS
  } else {
    &HomeFilter::CHIPS
  };
  let is_compact = Memo::new(move |_| state.is_compact());
  let filter_chips = move || {
    view! {
    <div class="home-chips" role="group" aria-label=move || i18n.t("home-filters")>
      {chips
        .iter()
        .copied()
        .map(|kind| {
          view! {
            <button
              type="button"
              class="home-chip"
              aria-pressed=move || (chip.get() == kind).to_string()
              on:click=move |_| chip.update(|current| {
                // Pressing the selected chip again shows everything.
                *current = if *current == kind { HomeFilter::All } else { kind };
              })
            >
              {move || i18n.t(kind.label_key())}
            </button>
          }
        })
        .collect_view()}
    </div>
    }
  };
  // A phone shows them with the list's options, so the chats start higher up. A filter in use stays
  // in sight.
  let shows_chips_on_phone =
    Memo::new(move |_| is_compact.get() && (show_options.get() || chip.get() != HomeFilter::All));

  view! {
    <nav class="sidebar dm-sidebar" class:is-list=is_list aria-label=move || i18n.t("chats-title")>
      <div class="sidebar-head">
        <h2 class="space-name">{move || i18n.t("chats-title")}</h2>
        <EntriesToggle entries=entries controls="chats-entries" />
        <ListFilterToggle filter=filter field_id="chats-filter" label_key="chats-filter" />
        <button
          class="icon-btn"
          aria-label=move || i18n.t("dm-options")
          title=move || i18n.t("dm-options")
          aria-expanded=move || show_options.get().to_string()
          aria-controls="dm-options"
          on:click=move |_| show_options.update(|shown| *shown = !*shown)
        >
          <Icon name=IconName::More />
        </button>
        <Show when=move || can_start_any_direct(state) fallback=|| ()>
          <button
            class="icon-btn"
            aria-label=move || i18n.t("dm-new")
            title=move || i18n.t("dm-new")
            on:click=move |_| state.overlay.set(Overlay::NewMessage)
          >
            <Icon name=IconName::Compose />
          </button>
        </Show>
      </div>
      <Show when=move || show_options.get() fallback=|| ()>
        <DirectOptions is_list=is_list />
      </Show>
      <Show when=move || shows_chips_on_phone.get() fallback=|| ()>{filter_chips()}</Show>
      <GlobalEntries entries=entries id="chats-entries" />
      <ListFilterField filter=filter id="chats-filter" label_key="chats-filter" />
      <Show when=move || !is_compact.get() fallback=|| ()>{filter_chips()}</Show>
      <div
        class="sidebar-scroll"
        on:scroll=move |ev| {
          if is_list && list.with_untracked(|list| list.hidden_count) > 0 && is_near_the_end(&ev) {
            show_more.run(());
          }
        }
      >
        // Only a change between these three builds the list again; its rows follow `list` in place.
        {move || {
          let is_unread_chip = chip.get() == HomeFilter::Unread && query.with(|query| query.trim().is_empty());
          if is_filtered_out.get() && !is_filtering() {
            view! { <DirectEmpty art=Art::Conversations /> }.into_any()
          } else if is_filtered_out.get() && is_unread_chip {
            view! { <DirectEmpty art=Art::AllRead /> }.into_any()
          } else if is_filtered_out.get() {
            view! { <p class="sb-empty">{move || i18n.t("dm-filter-empty")}</p> }.into_any()
          } else {
            view! {
              <DirectSections list=list on_show_more=show_more />
              // Notes to self stay pinned on top; under them, where the direct messages will be.
              <Show when=move || !has_others.get() && !is_filtering() fallback=|| ()>
                <DirectEmpty art=Art::Conversations />
              </Show>
            }
            .into_any()
          }
        }}
        {is_list.then(|| {
          view! {
            <Show when=move || !is_filtering() fallback=|| ()>
              <ListSpaces />
            </Show>
          }
        })}
      </div>
      {(!is_list).then(|| view! { <InviteFooter /> })}
    </nav>
  }
}

/// Whether a scroller has come close to the end of its content.
fn is_near_the_end(ev: &web_sys::Event) -> bool {
  ev.current_target()
    .and_then(|target| target.dyn_into::<web_sys::Element>().ok())
    .is_some_and(|element| {
      element.scroll_top() + element.client_height() + LIST_PAGE_AHEAD_PX >= element.scroll_height()
    })
}

/// The spaces under the list layout's list (#1151): where a space's own actions are, since its
/// channels are in the list and it has no sidebar. A press opens the space's menu.
#[component]
fn ListSpaces() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let spaces = Memo::new(move |_| state.read(|backend| backend.spaces()));
  view! {
    <section class="sb-section sb-list-spaces" aria-labelledby="sb-list-spaces-title">
      <h3 id="sb-list-spaces-title" class="sb-section-title">{move || i18n.t("bottom-nav-spaces")}</h3>
      <ul>
        // A new name, color or picture renders the row again, as on the rail.
        <For
          each=move || spaces.get()
          key=|space| (space.id, space.name.clone(), space.hue, space.maybe_image_version.clone())
          let:space
        >
          <li><ListSpaceRow space=space /></li>
        </For>
      </ul>
      <Show when=move || !is_guest(state) fallback=|| ()>
        <button class="sb-more" on:click=move |_| state.overlay.set(Overlay::BrowseSpaces(None))>
          {move || i18n.t("rail-add-space")}
        </button>
      </Show>
    </section>
  }
}

#[component]
fn ListSpaceRow(space: Space) -> impl IntoView {
  let menu = EntryMenuTrigger::new(MenuEntry::Space(space.id));
  let name = space.name.clone();
  view! {
    <button
      type="button"
      class="sb-item"
      class:is-pressing=move || menu.is_pressing()
      aria-haspopup="menu"
      on:pointerdown=move |ev| menu.on_pointerdown(&ev)
      on:pointermove=move |ev| menu.on_pointermove(&ev)
      on:pointerup=move |_| menu.on_pointerup()
      on:pointercancel=move |_| menu.on_pointerup()
      on:contextmenu=move |ev| menu.on_contextmenu(&ev)
      on:keydown=move |ev| menu.on_keydown(&ev)
      on:click:capture=move |ev| menu.on_click_capture(&ev)
      on:click=move |ev| menu.on_click(&ev)
    >
      <SpaceTile space=space />
      <span class="sb-name" translate="no">{name}</span>
    </button>
  }
}

/// "Invite people" under the list, for people who may invite to the current space (not guests).
#[component]
fn InviteFooter() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let can_invite = Memo::new(move |_| can_invite_to(state, state.space.get()));
  view! {
    <Show when=move || can_invite.get() fallback=|| ()>
      <button class="sb-more sb-footer" on:click=move |_| state.overlay.set(Overlay::InvitePeople(state.space.get_untracked()))>
        {move || i18n.t("invite-title")}
      </button>
    </Show>
  }
}

/// Sort order and display limit of the list (moved here from the sidebar settings).
#[component]
fn DirectOptions(is_list: bool) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let prefs = state.settings.prefs;
  view! {
    <div id="dm-options" class="dm-options">
      <label for="dm-sort">{move || i18n.t("dm-sort")}</label>
      <select
        id="dm-sort"
        class="input"
        on:change=move |ev| {
          if let Some(sort) = DmSort::from_slug(&event_target_value(&ev)) {
            prefs.update(|all| all.sidebar.dm_sort = sort);
          }
        }
      >
        {DmSort::ALL
          .into_iter()
          .map(|sort| {
            view! {
              <option value=sort.slug() selected=move || prefs.with(|all| all.sidebar.dm_sort == sort)>
                {move || i18n.t(&format!("dm-sort-{}", sort.slug()))}
              </option>
            }
          })
          .collect_view()}
      </select>
      // Next to the order, whether the list keeps the channels of a space together (#1345).
      {is_list.then(|| view! {
        <label for="dm-grouping">{move || i18n.t("settings-list-grouping")}</label>
        <select
          id="dm-grouping"
          class="input"
          on:change=move |ev| {
            if let Some(grouping) = ListGrouping::from_slug(&event_target_value(&ev)) {
              prefs.update(|all| all.sidebar.list_grouping = grouping);
            }
          }
        >
          {ListGrouping::ALL
            .into_iter()
            .map(|grouping| {
              view! {
                <option value=grouping.slug() selected=move || prefs.with(|all| all.sidebar.list_grouping == grouping)>
                  {move || i18n.t(&format!("settings-list-grouping-{}", grouping.slug()))}
                </option>
              }
            })
            .collect_view()}
        </select>
      })}
      // The list layout pages through everything by itself; the limit is about the DMs of Chats.
      {(!is_list).then(|| view! {
        <label for="dm-limit">{move || i18n.t("settings-dm-limit")}</label>
        <select
          id="dm-limit"
          class="input"
          aria-describedby="dm-limit-hint"
          on:change=move |ev| {
            if let Ok(limit) = event_target_value(&ev).parse::<u32>() {
              prefs.update(|all| all.sidebar.dm_limit = limit);
            }
          }
        >
          {LIMIT_OPTIONS
            .into_iter()
            .map(|limit| {
              view! {
                <option value=limit.to_string() selected=move || prefs.with(|all| all.sidebar.dm_limit == limit)>
                  {move || i18n.t(&format!("settings-dm-limit-{limit}"))}
                </option>
              }
            })
            .collect_view()}
        </select>
        <p id="dm-limit-hint" class="muted-text small">{move || i18n.t("settings-dm-limit-hint")}</p>
      })}
    </div>
  }
}

#[component]
fn DirectSections(list: Memo<DirectList>, on_show_more: Callback<()>) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  // One lookup for all channel rows and space headings; it changes only when a space does.
  let spaces = Memo::new(move |_| {
    state.read(|backend| {
      backend
        .spaces()
        .into_iter()
        .map(|space| (space.id, space))
        .collect::<HashMap<SpaceId, Space>>()
    })
  });
  let hidden = Memo::new(move |_| list.with(|list| list.hidden_count));
  // Sections and rows are built once and follow the list (issue #687): a new message reorders the
  // rows and changes a count, it doesn't build the avatars again.
  view! {
    <For
      each=move || list.with(|list| list.sections.iter().map(|section| section.kind).collect::<Vec<_>>())
      key=|kind| *kind
      let:kind
    >
      {
        let heading_id = format!("dm-section-{}", section_slug(kind));
        let labelled_by = heading_id.clone();
        // The pinned notes need no heading of their own: the row says what it is.
        let is_notes = kind == DirectSectionKind::Notes;
        // A space's group (#1345): its rows don't repeat the space the heading names.
        let maybe_group_space = match kind {
          DirectSectionKind::Space(space) => Some(space),
          _ => None,
        };
        let heading = match maybe_group_space {
          Some(space) => {
            let maybe_space = Memo::new(move |_| spaces.with(|spaces| spaces.get(&space).cloned()));
            view! {
              <h3 id=heading_id class="sb-section-title sb-list-space-title">
                // A new name, color or picture draws the heading again, as on the rail.
                {move || {
                  maybe_space.get().map(|space| {
                    let name = space.name.clone();
                    view! {
                      <SpaceTile space=space />
                      <span translate="no">{name}</span>
                    }
                  })
                }}
              </h3>
            }
            .into_any()
          },
          None => view! {
            <h3 id=heading_id class="sb-section-title" class:visually-hidden=is_notes>{move || i18n.t(kind.title_key())}</h3>
          }
          .into_any(),
        };
        let conversations = Memo::new(move |previous: Option<&Vec<Conversation>>| {
          list
            .with(|list| {
              list
                .sections
                .iter()
                .find(|section| section.kind == kind)
                .map(|section| section.conversations.clone())
            })
            .or_else(|| previous.cloned())
            .unwrap_or_default()
        });
        let by_id = items_by_key(conversations.into(), |conv: &Conversation| conv.id);
        view! {
          <section class="sb-section" aria-labelledby=labelled_by>
            {heading}
            <ul>
              <For each=move || conversations.get() key=|conv| conv.id let:conv>
                <li>
                  {
                    let item = keyed_item(by_id, conv.id, conv.clone());
                    if conv.kind.is_direct_like() {
                      view! { <DirectItem conversation=item /> }.into_any()
                    } else if maybe_group_space.is_some() {
                      view! { <SidebarItem conversation=item /> }.into_any()
                    } else {
                      // A starred channel of a space (#1152): the row of the space's own list, and
                      // the space under its name.
                      let space = Signal::derive(move || {
                        item.with(|conv| {
                          conv
                            .maybe_space
                            .and_then(|space| spaces.with(|spaces| spaces.get(&space).map(|space| space.name.clone())))
                            .unwrap_or_default()
                        })
                      });
                      view! { <SidebarItem conversation=item maybe_space_name=space /> }.into_any()
                    }
                  }
                </li>
              </For>
            </ul>
          </section>
        }
      }
    </For>
    {move || {
      let hidden = hidden.get();
      (hidden > 0)
        .then(|| {
          view! {
            <button class="sb-more" on:click=move |_| on_show_more.run(())>
              {move || i18n.t_count("sidebar-show-more", hidden)}
            </button>
          }
        })
    }}
  }
}

fn section_slug(kind: DirectSectionKind) -> String {
  match kind {
    DirectSectionKind::Notes => "notes".into(),
    DirectSectionKind::Unreads => "unreads".into(),
    DirectSectionKind::Favorites => "favorites".into(),
    DirectSectionKind::Conversations => "conversations".into(),
    DirectSectionKind::Everything => "everything".into(),
    DirectSectionKind::Space(space) => format!("space-{space}"),
    DirectSectionKind::Deactivated => "deactivated".into(),
  }
}

/// One DM or group DM: avatar with presence (or the group icon), name, bot marker, status and
/// unread count; bold while unread. Built once per row; what it shows follows `conversation`.
#[component]
fn DirectItem(#[prop(into)] conversation: Signal<Conversation>) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  // A conversation keeps its id, kind and members' other person.
  let (id, kind, is_notes, member_ids) =
    conversation.with_untracked(|conv| (conv.id, conv.kind, conv.is_notes_to_self, conv.member_ids.clone()));
  let is_current = move || state.view.get() == MainView::Conversation(id);
  let attention = Memo::new(move |_| conversation.with(|conv| state.row_attention(conv)));
  let is_muted = Memo::new(move |_| attention.get().is_muted);
  let is_unread = Memo::new(move |_| attention.get().is_unread);
  let has_draft = draft_marker(conversation, id);
  // The row's red number: every unread message of a DM, a muted one's mentions only.
  let count = Memo::new(move |_| {
    attention
      .get()
      .maybe_badge
      .filter(|badge| badge.tone == RowBadgeTone::Red)
      .map_or(0, |badge| badge.count)
  });
  let me = state.me().id;
  let maybe_other = (kind == ConversationKind::Direct)
    .then(|| member_ids.iter().copied().find(|member| *member != me))
    .flatten();
  let maybe_other_user =
    Memo::new(move |_| maybe_other.and_then(|other| state.read(|backend| backend.user(other))));
  let leading = match maybe_other {
    // Notes to self show the user's own picture, as other chat apps do.
    _ if is_notes => {
      let me = state.me();
      view! { <span class="home-avatar"><Avatar user=me size=AvatarSize::Small /></span> }.into_any()
    },
    // Presence arrives later than the row is built, so the avatar is read reactively.
    Some(_) => view! {
      <span class="home-avatar">
        {move || {
          maybe_other_user
            .get()
            .map(|user| view! { <Avatar user=user size=AvatarSize::Small show_presence=true /> })
        }}
      </span>
    }
    .into_any(),
    None => {
      view! { <span class="home-avatar home-avatar-group"><Icon name=IconName::Users /></span> }.into_any()
    },
  };
  let is_bot = Memo::new(move |_| {
    maybe_other_user.with(|maybe_user| maybe_user.as_ref().is_some_and(|user| user.is_bot))
  });
  let status_emoji = Memo::new(move |_| {
    maybe_other_user.with(|maybe_user| {
      maybe_user
        .as_ref()
        .and_then(|user| user.maybe_custom_status.as_ref())
        .map(|status| status.emoji.clone())
    })
  });
  let name = Memo::new(move |_| conversation.with(|conv| shown_name(i18n, conv)));
  let is_peer_in_call =
    Memo::new(move |_| maybe_other.is_some_and(|other| state.read(|backend| backend.is_in_call(other))));
  let menu = EntryMenuTrigger::new(MenuEntry::Conversation(id));
  let label = move || {
    let aria_name = name.get();
    let count = count.get();
    let label = if count > 0 {
      i18n.t_with(
        "dm-item-unread",
        &[("name", &aria_name), ("count", &count.to_string())],
      )
    } else {
      aria_name
    };
    let label = if is_muted.get() {
      i18n.t_with("sidebar-item-muted-label", &[("label", &label)])
    } else {
      label
    };
    if has_draft.get() {
      i18n.t_with("sidebar-item-draft-label", &[("label", &label)])
    } else {
      label
    }
  };

  view! {
    <button
      class="sb-item"
      class:current=is_current
      class:unread=move || is_unread.get()
      class:muted=move || is_muted.get()
      class:is-pressing=move || menu.is_pressing()
      data-conversation=id.to_string()
      aria-current=move || is_current().then_some("page")
      aria-label=label
      on:pointerdown=move |ev| menu.on_pointerdown(&ev)
      on:pointermove=move |ev| menu.on_pointermove(&ev)
      on:pointerup=move |_| menu.on_pointerup()
      on:pointercancel=move |_| menu.on_pointerup()
      on:contextmenu=move |ev| menu.on_contextmenu(&ev)
      on:keydown=move |ev| menu.on_keydown(&ev)
      on:click:capture=move |ev| menu.on_click_capture(&ev)
      on:click=move |_| state.open_conversation(id)
    >
      {leading}
      <span class="sb-name" translate="no">{move || name.get()}</span>
      {move || is_bot.get().then(|| view! { <span class="badge">{move || i18n.t("badge-bot")}</span> })}
      {move || status_emoji.get().map(|emoji| view! { <span class="sb-status" aria-hidden="true">{emoji}</span> })}
      {move || {
        is_peer_in_call
          .get()
          .then(|| view! { <span class="sb-call" title=i18n.t("presence-in-call")><Icon name=IconName::Phone /></span> })
      }}
      {move || is_muted.get().then(|| view! { <span class="sb-muted-icon" title=i18n.t("sidebar-item-muted")><Icon name=IconName::BellOff /></span> })}
      {move || has_draft.get().then(|| view! { <DraftMark /> })}
      {move || {
        let count = count.get();
        (count > 0).then(|| view! { <span class="badge-count" aria-hidden="true">{count}</span> })
      }}
    </button>
  }
}

/// No DMs yet (`Art::Conversations`): say where they come from and offer to write one. Or nothing
/// unread under the Unread chip (`Art::AllRead`).
#[component]
fn DirectEmpty(art: Art) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let (title_key, body_key, offers_new) = match art {
    Art::Conversations => ("dm-empty-title", "dm-empty", true),
    Art::AllRead => ("dm-unread-empty-title", "dm-unread-empty", false),
  };
  view! {
    <div class="sb-empty dm-empty">
      <Illustration art=art />
      <p class="dm-empty-title">{move || i18n.t(title_key)}</p>
      <p>{move || i18n.t(body_key)}</p>
      <Show when=move || offers_new && can_start_any_direct(state) fallback=|| ()>
        <button class="btn btn-primary" on:click=move |_| state.overlay.set(Overlay::NewMessage)>
          {move || i18n.t("dm-new")}
        </button>
      </Show>
    </div>
  }
}

/// The main column of Home while no conversation is open.
#[component]
pub fn HomeStart() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  view! {
    <section class="dm-home" aria-labelledby="dm-home-title">
      <Icon name=IconName::Chat class="dm-home-icon" />
      <h1 id="dm-home-title">{move || i18n.t("chats-title")}</h1>
      <p>{move || i18n.t("dm-home-hint")}</p>
      <Show when=move || can_start_any_direct(state) fallback=|| ()>
        <button class="btn btn-primary" on:click=move |_| state.overlay.set(Overlay::NewMessage)>
          {move || i18n.t("dm-new")}
        </button>
      </Show>
      <SetupChecklist />
    </section>
  }
}

/// Pick one person (a DM) or several (a group DM) and open the conversation with them.
#[component]
pub fn NewMessageDialog() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let chosen = RwSignal::new(Vec::<User>::new());
  let start = move || {
    let users: Vec<UserId> = chosen.with_untracked(|list| list.iter().map(|user| user.id).collect());
    if users.is_empty() {
      return;
    }
    state.close_overlay();
    state.open_direct_with(users);
  };

  view! {
    <Modal labelled_by="new-message-title" class="modal-small new-message">
      <form on:submit=move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        start();
      }>
        <header class="modal-head">
          <h2 id="new-message-title">{move || i18n.t("dm-new")}</h2>
          <button type="button" class="icon-btn" aria-label=move || i18n.t("close") title=move || i18n.t("close") on:click=move |_| state.close_overlay()>
            <Icon name=IconName::Close />
          </button>
        </header>
        <div class="modal-body">
          // Enter picks the first match while searching, and opens the conversation otherwise.
          <PeoplePicker chosen=chosen chosen_label_key="dm-new-chosen" allows_guest_accounts=true on_submit=Callback::new(move |()| start()) />
          <p class="muted-text small">{move || i18n.t("dm-new-hint")}</p>
        </div>
        <footer class="modal-foot">
          <span class="grow"></span>
          <button type="button" class="btn" on:click=move |_| state.close_overlay()>{move || i18n.t("cancel")}</button>
          <button type="button" class="btn btn-primary" prop:disabled=move || chosen.with(Vec::is_empty) on:click=move |_| start()>
            {move || {
              if chosen.with(|list| list.len() > 1) { i18n.t("dm-new-start-group") } else { i18n.t("dm-new-start") }
            }}
          </button>
        </footer>
      </form>
    </Modal>
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn keys_built_from_options_exist() {
    let mut keys: Vec<String> = DmSort::ALL
      .iter()
      .map(|sort| format!("dm-sort-{}", sort.slug()))
      .collect();
    keys.extend(
      ListGrouping::ALL
        .iter()
        .map(|grouping| format!("settings-list-grouping-{}", grouping.slug())),
    );
    keys.extend(
      LIMIT_OPTIONS
        .iter()
        .map(|limit| format!("settings-dm-limit-{limit}")),
    );
    let en = crate::i18n::joined_source(crate::i18n::Locale::En);
    let de = crate::i18n::joined_source(crate::i18n::Locale::De);
    for key in keys {
      let line = format!("\n{key} = ");
      assert!(
        en.contains(&line) && de.contains(&line),
        "missing translation {key}"
      );
    }
  }
}
