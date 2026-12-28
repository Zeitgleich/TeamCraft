//! Virtualized message feed. Only the rows near the viewport are in the DOM; the rest is represented
//! by two spacer heights. Row heights are estimated first and corrected by measuring rendered rows.

mod history;
mod keys;
mod pinned_day;
mod position;
mod reading;
mod row_slot;
mod scroll_input;
mod scroller;
mod size_watch;
mod window;

use std::cell::{Cell, RefCell};
use std::time::Duration;

use leptos::ev;
use leptos::html;
use leptos::prelude::*;
use wasm_bindgen::JsCast;

use crate::channel_access::ChannelAccess;
use crate::clock::{format_date, now_ms};
use crate::components::date_jump::{DateJumpMenu, DateJumpPopover, DatePill};
use crate::components::empty_state::{EmptyAction, EmptyState};
use crate::components::icons::{Icon, IconName};
use crate::components::message_toolbar::{MessageToolbar, ToolbarHost};
use crate::components::reaction_jump::ReactionJump;
use crate::components::rich_text::place_sticky_table_headers;
use crate::components::skeleton::MessageSkeleton;
use crate::feed_motion::{FeedMotion, newest_confirmed};
use crate::i18n::{I18n, use_i18n};
use crate::model::{ConversationId, ConversationKind, HistoryGap, OlderHistory};
use crate::reactive::SetIfAlive;
use crate::state::{AppState, Overlay, use_app_state};

use history::{OLDER_AHEAD_ROWS, asks_for_older, gap_near, is_on_screen, shown_older_status};
pub(crate) use keys::handle_list_keys;
use keys::is_escape_free;
use pinned_day::{day_starts, pinned_day};
use position::{JumpProgress, ListPosition, ScrollEvent};
use reading::{remember_reading, track_unread_divider};
use row_slot::RowSlot;
use scroll_input::{ScrollDirection, ScrollIntent, is_scroll_key, listen_to_user_scrolls};
use scroller::{Scroller, exact_scroll_top};
use size_watch::observe_size_changes;
use window::{compute_window, prefetch_range, visible_rows};

const ESTIMATED_MESSAGE_HEIGHT: f32 = 68.0;
pub(crate) const ESTIMATED_LOG_HEIGHT: f32 = 22.0;
/// How long the floating day stays after scrolling stops.
const FLOATING_DAY_LINGER: Duration = Duration::from_millis(1_000);
/// The pinned pill's height until it was measured.
const ESTIMATED_PILL_HEIGHT_PX: f64 = 22.0;
/// Heights differing by less than this are treated as equal, which ends the measure loop.
const MEASURE_EPSILON: f32 = 0.5;
/// Placeholder rows of a conversation whose messages are on their way (#1573).
const FEED_SKELETON_ROWS: usize = 6;

thread_local! {
  /// IDs of the lists that are mounted: usually one, two while a call's chat panel (#936) shows
  /// next to the conversation below the call screen.
  static LIVE_LISTS: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
  static NEXT_LIST: Cell<u64> = const { Cell::new(1) };
}

/// Whether the list `list_id` is still mounted.
fn is_live(list_id: u64) -> bool {
  LIVE_LISTS.with_borrow(|lists| lists.contains(&list_id))
}

/// Placed in the context of a feed that is shown next to a call, not below its screen (#936).
#[derive(Clone, Copy, Debug)]
pub struct BesideCall;

/// Runs `callback` on the next animation frame unless the list that asked for it was unmounted in
/// the meantime. Touching signals of a disposed list would panic.
fn defer_while_alive(list_id: u64, callback: impl FnOnce() + 'static) {
  request_animation_frame(move || {
    if is_live(list_id) {
      callback();
    }
  });
}

/// Runs `callback` in a task of its own, between two frames, unless the list was unmounted. What it
/// renders is measured by the next frame's callback, before that frame is painted; from inside a
/// frame's callback it would be painted first, unmeasured.
fn defer_between_frames_while_alive(list_id: u64, callback: impl FnOnce() + 'static) {
  set_timeout(
    move || {
      if is_live(list_id) {
        callback();
      }
    },
    Duration::ZERO,
  );
}

#[component]
pub fn MessageList(
  conversation: ConversationId,
  /// Show an integration channel as plain chat messages instead of log lines.
  #[prop(default = false)]
  is_chat: bool,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let list_id = NEXT_LIST.get();
  NEXT_LIST.set(list_id + 1);
  LIVE_LISTS.with_borrow_mut(|lists| lists.push(list_id));
  on_cleanup(move || LIVE_LISTS.with_borrow_mut(|lists| lists.retain(|live| *live != list_id)));
  let container = NodeRef::<html::Div>::new();
  let rows = NodeRef::<html::Div>::new();
  let top_spacer = NodeRef::<html::Div>::new();
  let toolbar = ToolbarHost::provide(container);

  let is_log = state
    .read(|backend| backend.conversation(conversation))
    .is_some_and(|conv| conv.kind == ConversationKind::Integration)
    && !is_chat;
  let estimate = if is_log {
    ESTIMATED_LOG_HEIGHT
  } else {
    ESTIMATED_MESSAGE_HEIGHT
  };

  let count = Memo::new(move |_| state.read(|backend| backend.message_count(conversation)));
  let motion = StoredValue::new_local(FeedMotion::new(newest_confirmed_of(state, conversation)));
  // A conversation that opened empty (still loading): its first messages are history, not news.
  Effect::new(move |_| {
    if count.get() > 0
      && let Some(newest) = newest_confirmed_of(state, conversation)
    {
      motion.update_value(|motion| motion.set_baseline_if_unset(newest));
    }
  });
  // #217: the list is `aria-live="off"`: rows mounted by scrolling and older pages would all be
  // read out. A new message from somebody else is announced here instead, once.
  let arrival = RwSignal::new(String::new());
  let announced_newest = StoredValue::new(newest_confirmed_of(state, conversation));
  Effect::new(move |_| {
    count.track();
    if is_log {
      return;
    }
    let Some(newest) = newest_confirmed_of(state, conversation) else {
      return;
    };
    let maybe_previous = announced_newest.get_value();
    if maybe_previous == Some(newest) {
      return;
    }
    announced_newest.set_value(Some(newest));
    // Opened empty (still loading): the first messages are history, not news.
    if maybe_previous.is_some()
      && let Some(text) = arrival_text(state, i18n, conversation, newest)
    {
      arrival.set_if_alive(text);
    }
  });
  let heights = StoredValue::new_local(vec![estimate; count.get_untracked()]);
  let scroll_top = RwSignal::new(0.0_f64);
  let viewport = RwSignal::new(800.0_f64);
  // Bumped whenever `heights` changed, so the window is recomputed.
  let layout_rev = RwSignal::new(0_u64);
  // Opened with unread messages: start at the "New messages" divider instead of the bottom. A log
  // opens at its newest line instead (#943), however much is unread.
  let maybe_marker = opening_marker(
    state
      .unread_marker
      .get_untracked()
      .filter(|marker| marker.conversation == conversation)
      .map(|marker| marker.index),
    is_log,
  );
  // The desktop app reopened where the reader was when it closed (#721).
  if let Some(index) = state.take_restored_reading(conversation) {
    state.scroll_anchors.update_value(|anchors| {
      anchors.insert(conversation, index);
    });
  }
  // Otherwise return to where the reader was when they left this conversation scrolled up.
  let maybe_saved_anchor = (maybe_marker.is_none() && !is_log)
    .then(|| {
      state
        .scroll_anchors
        .with_value(|anchors| anchors.get(&conversation).copied())
    })
    .flatten();
  let position = RwSignal::new(ListPosition::before_opening(maybe_marker, maybe_saved_anchor));
  // Scrollbar drags and scrolling keys; wheel and touch leave the bottom on their own.
  let intent = StoredValue::new(ScrollIntent::default());
  // A jump to a message (`message_jump.rs`) says where the list goes until it arrived there.
  let jump_row = Memo::new(move |_| state.jump_row(conversation));
  // Bumped to take another step towards the jump's row on the next frame.
  let jump_step = RwSignal::new(0_u32);
  // The message count when the reader left the bottom (or where the unread ones began): what is
  // newer is announced on the "Jump to latest" bar.
  let away_from = RwSignal::new(maybe_marker);

  // Older history arrives before what the list shows while it is open (#1132): every row's index
  // grows. The rows stay as they are, with their messages and heights, and the position follows,
  // before the next frame is painted (WebKit has no scroll anchoring).
  let prepended = Memo::new(move |_| state.read(|backend| backend.rows_prepended(conversation)));
  let prepended_in_heights = StoredValue::new(prepended.get_untracked());
  // What the top spacer grew by and the scroll position has not followed yet.
  let unfollowed_px = StoredValue::new(0.0_f64);

  let window = Memo::new(move |_| {
    layout_rev.track();
    let count = count.get();
    let shift = prepended.get().saturating_sub(prepended_in_heights.get_value());
    if shift > 0 {
      prepended_in_heights.update_value(|applied| *applied += shift);
      heights.update_value(|heights| {
        heights.splice(0..0, std::iter::repeat_n(estimate, shift));
      });
      unfollowed_px.update_value(|unfollowed| *unfollowed += shift as f64 * f64::from(estimate));
    }
    heights.update_value(|heights| heights.resize(count, estimate));
    let top = scroll_top.get() + unfollowed_px.get_value();
    heights.with_value(|heights| compute_window(heights, top, viewport.get()))
  });

  let scroller = Scroller::new(list_id, container, top_spacer, window, scroll_top);

  // Puts row `index` near the top, with a little context above, as far as the heights are known.
  let go_to_row = move |index: usize| {
    let top = heights.with_value(|heights| position::top_showing(heights, index));
    position.set(ListPosition::GoingToMessage);
    // The heights are free again: settling the drift computes the window, which may write them.
    scroller.go_to(top);
    layout_rev.update(|rev| *rev += 1);
  };
  // On the next frame, and only if the list still follows the newest message then: a jump or the
  // reader may have taken it elsewhere meanwhile (#2829).
  let follow_bottom = move || {
    defer_while_alive(list_id, move || {
      if position.get_untracked().is_following() {
        scroller.to_bottom();
      }
    });
  };

  // Measure rendered rows, store their real heights and keep the viewport anchored. Returns whether
  // a height changed.
  let measure = move || {
    let (Some(rows_element), Some(container_element)) = (rows.get_untracked(), container.get_untracked())
    else {
      return false;
    };
    let anchor = window.get_untracked().first_visible;
    let mut changed = false;
    let mut shift_above_anchor = 0.0_f64;
    let children = rows_element.children();
    heights.update_value(|heights| {
      for position in 0..children.length() {
        let Some(child) = children.item(position) else {
          continue;
        };
        let Some(index) = child
          .get_attribute("data-idx")
          .and_then(|value| value.parse::<usize>().ok())
        else {
          continue;
        };
        // The exact height: `offset_height` rounds, and the rounding adds up in the corrections.
        let measured = child.get_bounding_client_rect().height() as f32;
        // A row whose message is still loading is empty; keep its estimate so it stays in the window.
        if measured <= 0.0 {
          continue;
        }
        if let Some(slot) = heights.get_mut(index)
          && (*slot - measured).abs() > MEASURE_EPSILON
        {
          // The row at the top too: it loses its header when older rows of its author arrive, and
          // what follows it stays where it is.
          if index <= anchor {
            shift_above_anchor += f64::from(measured - *slot);
          }
          *slot = measured;
          changed = true;
        }
      }
    });
    if !changed {
      return false;
    }
    toolbar.reposition();
    if position.get_untracked().is_following() {
      layout_rev.update(|rev| *rev += 1);
      follow_bottom();
    } else {
      // Rows above the one at the top changed height, the rows on screen stay where they are.
      if shift_above_anchor != 0.0 {
        scroller.follow_above(shift_above_anchor);
      }
      // The next scroll event compares with this at once; the window follows between frames, so
      // the rows it adds are measured and corrected before they are painted.
      scroller.note_top(exact_scroll_top(&container_element));
      defer_between_frames_while_alive(list_id, move || {
        if let Some(element) = container.get_untracked() {
          scroller.note_position(&element);
        }
        layout_rev.update(|rev| *rev += 1);
      });
    }
    true
  };
  // Takes the list to the jump's row and keeps it there while the rows around it load and get their
  // real heights. Arrived once nothing moves any more, the rows on screen are loaded, and the row
  // is in its place, or as near to it as the end of the feed lets it.
  let approach_jump = move |has_height_changed: bool| {
    let Some(index) = jump_row.get_untracked() else {
      return;
    };
    let (Some(list), Some(rows_element)) = (container.get_untracked(), rows.get_untracked()) else {
      return;
    };
    // Not on screen: its size observer goes on once it is.
    if list.client_height() == 0 {
      return;
    }
    let Ok(Some(row)) = rows_element.query_selector(&format!("[data-idx=\"{index}\"]")) else {
      go_to_row(index);
      jump_step.update(|step| *step += 1);
      return;
    };
    let has_moved = scroller.bring_into_place(&list, &row);
    let are_rows_loaded = || {
      let shown = window.get_untracked();
      !untrack(|| state.read(|backend| backend.messages(conversation, shown.first, shown.end - shown.first)))
        .is_empty()
    };
    match position::jump_progress(has_moved, has_height_changed, are_rows_loaded) {
      JumpProgress::Again => jump_step.update(|step| *step += 1),
      JumpProgress::WaitForRows => {},
      JumpProgress::Arrived => {
        state.end_jump(conversation);
        let bottom_gap =
          f64::from(list.scroll_height()) - exact_scroll_top(&list) - f64::from(list.client_height());
        position.set(ListPosition::arrived(bottom_gap));
      },
    }
  };
  let measure_and_approach = move || approach_jump(measure());
  let schedule_measure = move || defer_while_alive(list_id, measure_and_approach);

  // Re-measure whenever the rendered range changes.
  Effect::new(move |_| {
    window.track();
    let unfollowed = unfollowed_px.get_value();
    if unfollowed != 0.0 {
      unfollowed_px.set_value(0.0);
      scroll_top.update(|top| *top += unfollowed);
      // Together, before anything can be painted: the spacer's own effect may run after this one.
      scroller.follow_above(unfollowed);
      if let Some(element) = container.get_untracked() {
        scroller.note_position(&element);
      }
    }
    schedule_measure();
  });
  // What is kept by index moves along with the rows.
  Effect::new(move |previous: Option<usize>| {
    let now = prepended.get();
    let shift = now.saturating_sub(previous.unwrap_or(now));
    if shift > 0 {
      if away_from.get_untracked().is_some() {
        away_from.update(|from| *from = from.map(|from| from + shift));
      }
      let is_marker_here = state
        .unread_marker
        .get_untracked()
        .is_some_and(|marker| marker.conversation == conversation);
      if is_marker_here {
        state.unread_marker.update(|maybe_marker| {
          if let Some(marker) = maybe_marker {
            marker.index += shift;
          }
        });
      }
    }
    now
  });
  // Near the oldest row, older history comes from the server. Nothing is asked for at the bottom of
  // a list that scrolls, so opening a conversation costs no extra request; a list too short to
  // scroll could never get there. Read again when a request ends, so a page without a visible row
  // (or the next connection after a failure) goes on by itself.
  let older_history = Memo::new(move |_| state.read(|backend| backend.older_history(conversation)));
  let fits_on_screen =
    move || heights.with_value(|heights| f64::from(heights.iter().sum::<f32>())) <= viewport.get();
  // Until the list took its opening position it stands at the top, whatever the reader will see.
  let is_positioned = RwSignal::new(false);
  Effect::new(move |_| {
    // Read here, not from the memo: asked again after every change, also one that leaves the
    // answer as it was (a page without a row to show).
    let is_available = state.read(|backend| backend.older_history(conversation)) == OlderHistory::Available;
    if !is_positioned.get() || !is_available {
      return;
    }
    let first_visible = window.get().first_visible;
    if asks_for_older(first_visible, position.get().is_following(), fits_on_screen()) {
      // A request, not a change: the page tells the UI once its rows are here. Telling it now too
      // re-read everything shown while the reader scrolls, a stall per page (#1595).
      untrack(|| state.read(|backend| backend.load_older_history(conversation)));
    }
  });
  let older_status = move || {
    let first_visible = window.get().first_visible;
    shown_older_status(
      first_visible,
      position.get().is_following(),
      fits_on_screen(),
      older_history.get(),
    )
  };
  // A jump to a date can leave a hole between the rows held (#1156). Near one, a page of it comes
  // from the server, from the reader's side, so what the reader looks at stays where it is. Asked
  // like older history: not at the bottom of a list that scrolls, again when a request ends.
  let gaps = Memo::new(move |_| state.read(|backend| backend.history_gaps(conversation)));
  Effect::new(move |_| {
    if !is_positioned.get() {
      return;
    }
    let window = window.get();
    // Read here, not from the memo, like older history above.
    let gaps = state.read(|backend| backend.history_gaps(conversation));
    let Some((gap, edge)) = gap_near(&gaps, &window, OLDER_AHEAD_ROWS) else {
      return;
    };
    let fits = heights.with_value(|heights| f64::from(heights.iter().sum::<f32>())) <= viewport.get();
    // A hole the reader already sees is read at once, also at the bottom (a catch-up's backlog
    // right above the newest page, issue #1951): no scroll would ever ask for it.
    let is_wanted = !position.get().is_following() || fits || is_on_screen(&gap, &window);
    if gap.status == OlderHistory::Available && is_wanted {
      // A request, not a change, like older history above.
      untrack(|| state.read(|backend| backend.fill_history_gap(conversation, gap, edge)));
    }
  });
  // At a hole whose page can be read, that page is on its way (asked for as above).
  let gap_status = move || {
    gap_near(&gaps.get(), &window.get(), 0).map(|(gap, edge)| match gap.status {
      OlderHistory::Available => (
        HistoryGap {
          status: OlderHistory::Loading,
          ..gap
        },
        edge,
      ),
      _ => (gap, edge),
    })
  };
  // The pages beyond the rendered rows load ahead, so scrolling into them doesn't wait (#1050).
  // Asked again after every change too, like the rows read theirs: a backend keeps what is read.
  Effect::new(move |_| {
    let window = window.get();
    let range = heights.with_value(|heights| prefetch_range(heights, &window, viewport.get_untracked()));
    state.read(|backend| backend.prefetch_messages(conversation, range.start, range.len()));
  });
  // The side panel changes the width, hence the wrapping and heights.
  Effect::new(move |_| {
    state.panel.track();
    schedule_measure();
  });
  // New content while following: stay at the bottom.
  Effect::new(move |_| {
    count.track();
    if position.get_untracked().is_following() {
      follow_bottom();
    }
  });
  let go_to_latest = move || {
    state.end_jump(conversation);
    position.set(ListPosition::FollowingNewest);
  };
  // The composer asks for the latest message after sending.
  Effect::new(move |previous: Option<u64>| {
    let latest = state.jump_to_latest.get();
    if previous.is_some_and(|previous| previous != latest) {
      go_to_latest();
      follow_bottom();
    }
    latest
  });
  // The jump bar takes space from the feed, so the viewport size changes when it appears.
  Effect::new(move |_| {
    position.track();
    defer_while_alive(list_id, move || {
      if let Some(element) = container.get_untracked() {
        viewport.set(f64::from(element.client_height()));
      }
    });
  });
  // Initial viewport size and position: the unread divider when the unread messages don't fit,
  // the latest message otherwise.
  Effect::new(move |_| {
    if let Some(element) = container.get() {
      let height = f64::from(element.client_height());
      viewport.set(height);
      let maybe_top = heights
        .with_value(|heights| position::opening_top(heights, height, maybe_marker, maybe_saved_anchor));
      match maybe_top {
        Some(top) => scroller.open_at(top),
        None => {
          position.set(ListPosition::FollowingNewest);
          follow_bottom();
        },
      }
      is_positioned.set(true);
    }
  });
  // After the opening position, which a jump that knows its row already replaces before a frame is
  // painted.
  Effect::new(move |_| state.advance_jump(conversation));
  Effect::new(move |_| {
    if container.get().is_none() {
      return;
    }
    let maybe_row = jump_row.get();
    let before = position.get_untracked();
    let now = before.after_jump_row(maybe_row);
    if now != before {
      position.set(now);
    }
    if let Some(index) = maybe_row {
      untrack(|| go_to_row(index));
    }
  });
  // The next step towards the jump's row: asked for, or rows on screen arrived.
  Effect::new(move |_| {
    if jump_row.get().is_none() {
      return;
    }
    jump_step.track();
    let window = window.get();
    state.read(|backend| backend.messages(conversation, window.first, window.end - window.first));
    schedule_measure();
  });
  // Remember where the reader left the bottom; back at the bottom, everything counts as seen.
  Effect::new(move |_| {
    if position.get().is_following() {
      away_from.set(None);
    } else if away_from.get_untracked().is_none() {
      away_from.set(Some(count.get_untracked()));
    }
  });
  on_cleanup(move || {
    let (Some(position), Some(window)) = (position.try_get_untracked(), window.try_get_untracked()) else {
      return;
    };
    state.scroll_anchors.update_value(|anchors| {
      if position.is_following() {
        anchors.remove(&conversation);
      } else {
        anchors.insert(conversation, window.first_visible);
      }
    });
  });
  // While reading older messages, the day at the top stays pinned over the feed (#1046). Its
  // place comes from the row heights the window was computed from: no layout reads per frame.
  let days = Memo::new(move |_| {
    layout_rev.track();
    let window = window.get();
    let start = window.first_visible.saturating_sub(1);
    let messages =
      state.read(|backend| backend.messages(conversation, start, window.end.saturating_sub(start)));
    heights.with_value(|heights| day_starts(&messages, start, heights, &window))
  });
  let pill_height = RwSignal::new(ESTIMATED_PILL_HEIGHT_PX);
  let pinned = Memo::new(move |_| {
    if position.get().is_following() {
      return None;
    }
    days.with(|days| pinned_day(days, scroll_top.get(), pill_height.get()))
  });
  // Separate, so the label is only formatted again when the day changes, not on every push.
  let pinned_at = Memo::new(move |_| pinned.get().map(|(sent_at, _)| sent_at));
  let pinned_label = Memo::new(move |_| {
    pinned_at
      .get()
      .map(|sent_at| format_date(sent_at, i18n.locale().tag()))
  });
  let pinned_push = move || pinned.get().map_or(0.0, |(_, push)| push);
  let pinned_pill = NodeRef::<html::Div>::new();
  // Measured once per day, after the new label was rendered (it wraps differently per language).
  Effect::new(move |_| {
    pinned_label.track();
    if let Some(element) = pinned_pill.get_untracked() {
      let height = element.get_bounding_client_rect().height();
      if height > 0.0 && (height - pill_height.get_untracked()).abs() > f64::from(MEASURE_EPSILON) {
        pill_height.set(height);
      }
    }
  });
  // The day pills open one menu per feed; the floating one fades out while the feed rests.
  let date_menu = DateJumpMenu(RwSignal::new(None));
  provide_context(date_menu);
  let is_scrolling = RwSignal::new(false);
  let scroll_generation = StoredValue::new(0_u32);
  let new_below = move || away_from.get().map_or(0, |from| count.get().saturating_sub(from));
  // Rows grow after they were measured (reactions, edits, late-loading content). While following,
  // stay at the bottom so the newest line is never cut off. Corrected in the same frame, before it
  // is painted: a frame later the rows would visibly jump and jump back (#642).
  // The list itself shrinks or grows when the composer does (it grows with its text, and with the
  // window): the viewport height follows, and a following reader stays at the newest line instead
  // of having it slide behind the composer.
  observe_size_changes(list_id, container, rows, move || {
    if let Some(element) = container.get_untracked() {
      viewport.set(f64::from(element.client_height()));
    }
    if position.get_untracked().is_following() {
      scroller.to_bottom();
    }
    measure_and_approach();
  });
  let listener = window_event_listener(ev::resize, move |_| {
    if let Some(element) = container.get_untracked() {
      viewport.set(f64::from(element.client_height()));
      schedule_measure();
    }
  });
  // Removed with the component: a late event must not reach its disposed signals.
  on_cleanup(move || listener.remove());

  let scroll_back = scroller.scroll_back();
  let on_scroll = move |_| {
    let Some(element) = container.get_untracked() else {
      return;
    };
    let top = exact_scroll_top(&element);
    let bottom_gap = f64::from(element.scroll_height()) - top - f64::from(element.client_height());
    place_sticky_table_headers(&element);
    let height = f64::from(element.client_height());
    scroller.note_feed_top(top);
    viewport.set(height);
    // Near the top the spacer runs out (or the feed starts) before the element's top: settled now.
    scroller.settle_after_scroll(top, height);
    // Fades the floating day out 1 s after the last scroll event (opacity only). A position the
    // list set itself ([`Scroller::note_position`]) is no scrolling to show the day for.
    if (top - scroller.last_top()).abs() > f64::from(MEASURE_EPSILON) {
      is_scrolling.set(true);
    }
    let is_up = top < scroller.last_top() - f64::from(MEASURE_EPSILON);
    scroll_back.with_value(|watch| watch.scrolled(top, is_up));
    let generation = scroll_generation.try_update_value(|generation| {
      *generation += 1;
      *generation
    });
    set_timeout(
      move || {
        if scroll_generation.try_get_value() == generation {
          is_scrolling.set_if_alive(false);
          scroll_back.try_with_value(|watch| watch.rested(height));
          remember_reading(state, conversation, position, window);
        }
      },
      FLOATING_DAY_LINGER,
    );
    let event = ScrollEvent {
      top,
      last_top: scroller.last_top(),
      bottom_gap,
      is_user_scrolling: intent.with_value(|intent| intent.is_user_scrolling(now_ms())),
    };
    let before = position.get_untracked();
    let now = before.after_scroll(event, || untrack(|| state.has_feed_jump(conversation)));
    if now != before {
      position.set(now);
    }
    scroller.note_top(top);
  };

  // Scrolling either way ends a jump: the user took over.
  let on_user_scroll = move |direction: ScrollDirection| {
    state.end_jump(conversation);
    let before = position.get_untracked();
    let now = before.after_user_scroll(direction, || {
      container
        .get_untracked()
        .is_some_and(|element| exact_scroll_top(&element) > 0.0)
    });
    if now != before {
      position.set(now);
    }
  };
  listen_to_user_scrolls(list_id, container, intent, on_user_scroll);

  // A row is known by its place apart from the older history that arrived, which that history
  // doesn't change, so it keeps its DOM when its index moves (#1132).
  let positions = move || {
    let window = window.get();
    let opened_at = prepended_in_heights.get_value() as i64;
    (window.first..window.end)
      .map(|index| index as i64 - opened_at)
      .collect::<Vec<i64>>()
  };

  let is_watched = track_unread_divider(conversation, count, prepended, position);
  let visible = Memo::new(move |_| {
    let window = window.get();
    heights.with_value(|heights| visible_rows(heights, &window, scroll_top.get(), viewport.get()))
  });
  let on_keydown = move |ev: web_sys::KeyboardEvent| {
    // Esc marks everything read and removes the "New messages" divider (#321), unless it is used
    // for something else (an editor, a menu, closing the side panel or a dialog).
    if ev.key() == "Escape" {
      if is_escape_free(&ev) {
        state.mark_conversation_read(conversation);
      }
      return;
    }
    if is_scroll_key(&ev) {
      intent.update_value(|intent| intent.key_pressed(now_ms()));
      state.end_jump(conversation);
    }
    handle_list_keys(&ev, container, rows);
  };
  // Bubbles show no avatars in a conversation of two (#576).
  let is_dm = move || {
    state
      .read(|backend| backend.conversation(conversation))
      .is_some_and(|conv| conv.kind == ConversationKind::Direct)
  };
  // Offered to people who may add members only.
  let access = ChannelAccess::new(state, conversation);
  let is_alone_in_channel = move || {
    state
      .read(|backend| backend.conversation(conversation))
      .is_some_and(|conv| {
        matches!(conv.kind, ConversationKind::Public | ConversationKind::Private)
          && conv.member_ids.len() <= 1
      })
      && access.can_add_members()
  };

  let is_known_empty = move || {
    older_history.get() == OlderHistory::Complete
      && !state
        .read(|backend| backend.conversation(conversation))
        .is_some_and(|conv| conv.is_catching_up)
  };
  view! {
    <div class="message-list-wrap">
      {move || {
        pinned_label.get().map(|label| {
          view! {
            <div class="floating-day" class:is-idle=move || !is_scrolling.get() && date_menu.0.get().is_none()>
              <div
                class="floating-day-pill"
                node_ref=pinned_pill
                style:transform=move || format!("translateY({}px)", pinned_push())
              >
                <DatePill label=label />
              </div>
            </div>
          }
        })
      }}
      <DateJumpPopover conversation=conversation menu=date_menu />
      // Over the list, not in it: a row that comes and goes would move what the reader looks at.
      // An empty list shows its placeholder rows instead of the spinner; a failure shows anyway.
      {move || match older_status().filter(|status| count.get() > 0 || *status != OlderHistory::Loading) {
        Some(OlderHistory::Loading) => Some(view! {
          <div class="older-history" role="status">
            <span class="spinner" aria-hidden="true"></span>
            <span>{move || i18n.t("older-history-loading")}</span>
          </div>
        }.into_any()),
        Some(OlderHistory::Failed) => Some(view! {
          <div class="older-history" role="alert">
            <span>{move || i18n.t("older-history-failed")}</span>
            <button
              class="older-history-retry"
              on:click=move |_| state.write(|backend| backend.load_older_history(conversation))
            >
              {move || i18n.t("older-history-retry")}
            </button>
          </div>
        }.into_any()),
        _ => match gap_status() {
          Some((gap, _)) if gap.status == OlderHistory::Loading => Some(view! {
            <div class="older-history" role="status">
              <span class="spinner" aria-hidden="true"></span>
              <span>{move || i18n.t("history-gap-loading")}</span>
            </div>
          }.into_any()),
          Some((gap, edge)) if gap.status == OlderHistory::Failed => Some(view! {
            <div class="older-history" role="alert">
              <span>{move || i18n.t("history-gap-failed")}</span>
              <button
                class="older-history-retry"
                on:click=move |_| state.write(|backend| backend.fill_history_gap(conversation, gap, edge))
              >
                {move || i18n.t("older-history-retry")}
              </button>
            </div>
          }.into_any()),
          _ => None,
        },
      }}
      <div
        class="message-list"
        class:log-view=is_log
        class:is-dm=is_dm
        role="log"
        aria-live="off"
        tabindex="0"
        aria-label=move || i18n.t("messages-label")
        node_ref=container
        on:scroll=on_scroll
        on:pointerdown=move |ev: web_sys::PointerEvent| {
          // A press on the list itself, not on a row: its scrollbar.
          let is_on_list = ev.target().zip(container.get_untracked()).is_some_and(|(target, element)| {
            target.dyn_ref::<web_sys::Element>().is_some_and(|target| target.is_same_node(Some(&element)))
          });
          if is_on_list {
            intent.update_value(|intent| intent.is_dragging = true);
            state.end_jump(conversation);
          }
        }
        on:keydown=on_keydown
      >
        <Show when=move || count.get() == 0 fallback=|| ()>
          // Alone in a new channel: the obvious next step is bringing the team in.
          {move || {
            // "No messages yet" only once the server said so: while history or a catch-up is on
            // its way the conversation is not empty, only not here yet (#1573).
            if !is_known_empty() {
              return view! {
                <div class="feed-skeleton" role="status" aria-busy="true" aria-label=move || i18n.t("messages-loading")>
                  {(0..FEED_SKELETON_ROWS).map(|_| view! { <MessageSkeleton /> }).collect_view()}
                </div>
              }.into_any();
            }
            let maybe_action = is_alone_in_channel().then_some(EmptyAction {
              label_key: "channel-add-people",
              on_click: Callback::new(move |()| state.overlay.set(Overlay::AddToChannel(conversation))),
            });
            // The notes to self have nobody to greet (#699).
            let is_notes = state
              .read(|backend| backend.conversation(conversation))
              .is_some_and(|conv| conv.is_notes_to_self);
            let (icon, title_key, body_key) = if is_notes {
              (IconName::Compose, "notes-empty-title", "notes-empty")
            } else {
              (IconName::Smile, "channel-empty-title", "channel-empty")
            };
            // An empty conversation is shown in full: its switch is done (perf.rs).
            crate::perf::end_pending(
              crate::perf::PerfOperation::ChannelSwitch,
              &conversation.to_string(),
              crate::perf::PerfStatus::Ok,
            );
            view! { <EmptyState icon=icon title_key=title_key body_key=body_key maybe_action=maybe_action /> }.into_any()
          }}
        </Show>
        <div class="spacer" node_ref=top_spacer style:height=move || scroller.top_spacer_height()></div>
        <div class="rows" node_ref=rows>
          <For each=positions key=|position| *position let:position>
            <RowSlot conversation=conversation position=position prepended=prepended is_chat=is_chat motion=motion />
          </For>
        </div>
        <div class="spacer" style:height=move || format!("{}px", window.get().pad_bottom)></div>
        <MessageToolbar host=toolbar />
      </div>
      <div class="visually-hidden" role="status">{move || arrival.get()}</div>
      <div class="jump-stack">
      <ReactionJump conversation=conversation visible=visible is_watched=is_watched />
      <Show when=move || !position.get().is_following() fallback=|| ()>
        <button
          class="jump-latest"
          aria-label=move || jump_latest_label(i18n, new_below())
          title=move || jump_latest_label(i18n, new_below())
          on:click=move |_| {
            go_to_latest();
            scroller.to_bottom();
          }
        >
          <Icon name=IconName::ArrowDown />
          {move || match new_below() {
            0 => None,
            count => Some(view! { <span class="badge-count jump-latest-count">{count}</span> }),
          }}
        </button>
      </Show>
      </div>
    </div>
  }
}

/// The name of the round "jump to latest" button, which has no text of its own.
fn jump_latest_label(i18n: I18n, new_below: usize) -> String {
  match new_below {
    0 => i18n.t("jump-to-latest"),
    count => i18n.t_count("jump-to-latest-new", count),
  }
}

/// Where a feed starts at its unread divider: never in a log, which opens at its newest line (#943).
fn opening_marker(maybe_marker: Option<usize>, is_log: bool) -> Option<usize> {
  maybe_marker.filter(|_| !is_log)
}

/// The newest message the server confirmed, from the end of the conversation.
fn newest_confirmed_of(
  state: crate::state::AppState,
  conversation: ConversationId,
) -> Option<crate::model::MessageId> {
  /// The user's own unsent messages are at the end; a few are enough to look past them.
  const LOOK_BACK: usize = 8;
  state.read(|backend| {
    let count = backend.message_count(conversation);
    let start = count.saturating_sub(LOOK_BACK);
    let tail = backend.messages(conversation, start, count - start);
    newest_confirmed(tail.iter().rev())
  })
}

/// What a screen reader hears when `newest` arrived (#217): who wrote it and the start of it.
/// Nothing for the user's own messages (sent from here or another device).
fn arrival_text(
  state: AppState,
  i18n: I18n,
  conversation: ConversationId,
  newest: crate::model::MessageId,
) -> Option<String> {
  const LOOK_BACK: usize = 8;
  let me = state.me().id;
  state.read(|backend| {
    let count = backend.message_count(conversation);
    let start = count.saturating_sub(LOOK_BACK);
    let message = backend
      .messages(conversation, start, count - start)
      .into_iter()
      .find(|message| message.id == newest)
      .filter(|message| message.author != me)?;
    let author = backend
      .user(message.author)
      .map(|user| user.display_name)
      .unwrap_or_default();
    let text = crate::components::message_actions::excerpt(&message.body);
    let text = if text.is_empty() {
      i18n.t("new-messages")
    } else {
      text
    };
    Some(i18n.t_with("message-arrived", &[("author", &author), ("text", &text)]))
  })
}

#[cfg(test)]
mod tests {
  use super::scroll_input::follow_after_scroll;
  use super::*;

  #[test]
  fn a_log_opens_at_the_newest_line_not_at_the_unread_divider() {
    assert_eq!(opening_marker(Some(40), false), Some(40));
    assert_eq!(opening_marker(Some(40), true), None);
    assert_eq!(opening_marker(None, true), None);
  }

  #[test]
  fn following_a_log_pauses_on_scrolling_up_and_resumes_at_the_bottom() {
    assert_eq!(follow_after_scroll(60.0, 900.0, 950.0, true), Some(false));
    assert_eq!(follow_after_scroll(0.0, 960.0, 900.0, false), Some(true));
  }
}
