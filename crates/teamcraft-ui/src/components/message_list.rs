//! Virtualized message feed. Only the rows near the viewport are in the DOM; the rest is represented
//! by two spacer heights. Row heights are estimated first and corrected by measuring rendered rows.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use leptos::ev;
use leptos::html;
use leptos::leptos_dom::helpers::{TimeoutHandle, set_timeout_with_handle};
use leptos::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;

use crate::channel_access::ChannelAccess;
use crate::clock::{format_date, local_day, now_ms};
use crate::components::date_jump::{DateJumpMenu, DateJumpPopover, DatePill};
use crate::components::empty_state::{EmptyAction, EmptyState};
use crate::components::icons::{Icon, IconName};
use crate::components::message_row::MessageRow;
use crate::components::message_toolbar::{MessageToolbar, ToolbarHost};
use crate::components::reaction_jump::ReactionJump;
use crate::components::rich_text::place_sticky_table_headers;
use crate::components::skeleton::MessageSkeleton;
use crate::feed_motion::{FeedMotion, Shown, newest_confirmed};
use crate::i18n::{I18n, use_i18n};
use crate::model::{
  ConversationId, ConversationKind, GapEdge, HistoryGap, Message, OlderHistory, TimestampMs, as_chat_message,
};
use crate::reactive::SetIfAlive;
use crate::scroll_perf::ScrollBackWatch;
use crate::state::{AppState, Overlay, use_app_state};
use crate::unread_divider::{DividerEvent, DwellClock, ReadMarkerGate};

/// Extra pixels rendered above and below the viewport.
const OVERSCAN_PX: f64 = 700.0;
/// How far beyond the rendered rows messages are loaded ahead, in viewport heights. A page is
/// asked for when its first rows are this far away instead of when they come into view, so at a
/// brisk wheel speed it has arrived before it is reached (issue #1050).
const PREFETCH_VIEWPORTS: f64 = 4.0;
/// Distance from the bottom that still counts as "following the latest message".
const STICK_THRESHOLD_PX: f64 = 8.0;
const ESTIMATED_MESSAGE_HEIGHT: f32 = 68.0;
pub(crate) const ESTIMATED_LOG_HEIGHT: f32 = 22.0;
/// New messages looked at for the first one from somebody else (the divider goes there).
const MAX_NEW_SCAN: usize = 50;
/// How long after a scrolling key its scroll events count as the user's.
const KEY_SCROLL_MS: i64 = 1_000;
/// How long the floating day stays after scrolling stops.
const FLOATING_DAY_LINGER: Duration = Duration::from_millis(1_000);
/// Where the pinned day's pill sits below the top of the feed (`.floating-day`, top padding).
const PINNED_DAY_TOP_PX: f64 = 8.0;
/// Where a day divider's pill sits in its row (`.date-divider`, top padding).
const DIVIDER_PILL_TOP_PX: f64 = 14.0;
/// The pinned pill's height until it was measured.
const ESTIMATED_PILL_HEIGHT_PX: f64 = 22.0;
/// Space kept above the "New messages" divider when a conversation opens there.
const DIVIDER_CONTEXT_PX: f64 = 48.0;
/// Heights differing by less than this are treated as equal, which ends the measure loop.
const MEASURE_EPSILON: f32 = 0.5;
/// How long after the last scroll event the list counts as resting: a wheel's smooth scrolling
/// sends one per frame while it runs.
const SCROLL_REST: Duration = Duration::from_millis(150);
/// Rows above the first one on screen at which the list asks for older history: a few screens
/// ahead, so a reader scrolling back doesn't meet the end of what is here.
const OLDER_AHEAD_ROWS: usize = 40;
/// Rows above the first one on screen at which the state of that request shows.
const OLDER_STATUS_ROWS: usize = 2;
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

/// The slice of rows to render plus the spacer sizes around it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Window {
  pub first: usize,
  pub end: usize,
  pub pad_top: f64,
  pub pad_bottom: f64,
  pub total: f64,
  /// First row that intersects the viewport (not the overscan); anchors scroll corrections.
  pub first_visible: usize,
}

/// Computes the visible window from row heights. Linear in the row count, which stays well below a
/// millisecond for the 50,000-line demo channel.
pub fn compute_window(heights: &[f32], scroll_top: f64, viewport: f64) -> Window {
  let from = (scroll_top - OVERSCAN_PX).max(0.0);
  let to = scroll_top + viewport + OVERSCAN_PX;
  let mut offset = 0.0_f64;
  let (mut first, mut first_visible, mut pad_top) = (None, None, 0.0);
  let mut end = heights.len();
  let mut end_offset = None;
  for (index, height) in heights.iter().enumerate() {
    let bottom = offset + f64::from(*height);
    if first.is_none() && bottom > from {
      first = Some(index);
      pad_top = offset;
    }
    if first_visible.is_none() && bottom > scroll_top {
      first_visible = Some(index);
    }
    if end_offset.is_none() && offset >= to {
      end = index;
      end_offset = Some(offset);
    }
    offset = bottom;
  }
  let total = offset;
  let first = first.unwrap_or(heights.len());
  Window {
    first,
    end: end.max(first),
    pad_top,
    pad_bottom: (total - end_offset.unwrap_or(total)).max(0.0),
    total,
    first_visible: first_visible.unwrap_or(heights.len().saturating_sub(1)),
  }
}

/// The rows that intersect the viewport (not the overscan around it). Walks only the window.
pub fn visible_rows(heights: &[f32], window: &Window, scroll_top: f64, viewport: f64) -> Range<usize> {
  let bottom_edge = scroll_top + viewport;
  let mut offset = window.pad_top;
  let mut maybe_start = None;
  let end = window.end.min(heights.len());
  for (index, height) in heights.iter().enumerate().take(end).skip(window.first) {
    if offset >= bottom_edge {
      return maybe_start.map_or(index..index, |start| start..index);
    }
    let bottom = offset + f64::from(*height);
    if maybe_start.is_none() && bottom > scroll_top {
      maybe_start = Some(index);
    }
    offset = bottom;
  }
  maybe_start.map_or(end..end, |start| start..end)
}

/// A day that begins among the rows around the viewport: the top of its row in the feed and the
/// time of its first message.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DayStart {
  pub top: f64,
  pub sent_at: TimestampMs,
}

/// The day pinned over the feed at `scroll_top` and how far up the next day's divider pushes it
/// (#1046), like the section headers of iOS. A day becomes the pinned one once its divider's pill
/// has reached the pinned pill's place, so the two never show side by side; the divider below it
/// keeps a gap of [`PINNED_DAY_TOP_PX`] while it pushes the old one out. `None` above the first
/// day, whose own divider is still in view. `days` are in feed order and start with the day of
/// the row above the viewport.
pub fn pinned_day(days: &[DayStart], scroll_top: f64, pill_height: f64) -> Option<(TimestampMs, f64)> {
  // A divider row starting above this line has its pill at or above the pinned one.
  let slot = scroll_top + PINNED_DAY_TOP_PX - DIVIDER_PILL_TOP_PX;
  let current = days.iter().take_while(|day| day.top <= slot).last()?;
  let push = days.iter().find(|day| day.top > slot).map_or(0.0, |next| {
    let divider_pill = next.top + DIVIDER_PILL_TOP_PX - scroll_top;
    (divider_pill - 2.0 * PINNED_DAY_TOP_PX - pill_height).min(0.0)
  });
  Some((current.sent_at, push))
}

/// The rows to have loaded around `window`: [`PREFETCH_VIEWPORTS`] viewport heights above its first
/// and below its last rendered row. Walks only those rows.
pub fn prefetch_range(heights: &[f32], window: &Window, viewport: f64) -> Range<usize> {
  let distance = viewport.max(1.0) * PREFETCH_VIEWPORTS;
  let first = window.first.min(heights.len());
  let end = window.end.clamp(first, heights.len());
  let mut start = first;
  let mut above = 0.0_f64;
  while start > 0 && above < distance {
    start -= 1;
    above += f64::from(heights[start]);
  }
  let mut stop = end;
  let mut below = 0.0_f64;
  while stop < heights.len() && below < distance {
    below += f64::from(heights[stop]);
    stop += 1;
  }
  start..stop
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
  let stick_to_bottom = RwSignal::new(maybe_marker.is_none() && maybe_saved_anchor.is_none());
  let last_top = StoredValue::new(0.0_f64);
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
  // How far the feed's position (`scroll_top`, from the row heights) is ahead of the element's
  // scroll position. While the reader scrolls, rows above them that arrive or change height are
  // made up for in the top spacer, not in the scroll position: setting that ends the smooth
  // scrolling of a mouse wheel in WebKit, so scrolling up stuttered and jumped wherever rows were
  // new (#1595). Settled into the scroll position once scrolling rests, or near the top.
  let drift_px = StoredValue::new(0.0_f64);
  let settle_generation = StoredValue::new(0_u32);
  // Scrolling back as a performance measure: smooth or not, and what the list corrected meanwhile.
  let scroll_back = StoredValue::new_local(ScrollBackWatch::default());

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

  // After a programmatic scroll: the window follows, and the next scroll event compares against it.
  let note_position = move |element: &web_sys::Element| {
    let top = exact_scroll_top(element);
    scroll_top.set(top + drift_px.get_value());
    last_top.set_value(top);
  };
  // The top spacer as the window and the drift say, before anything can be painted.
  let set_top_spacer = move || {
    if let Some(spacer) = top_spacer.get_untracked() {
      let height = format!(
        "{}px",
        (window.get_untracked().pad_top - drift_px.get_value()).max(0.0)
      );
      // Refused only for a malformed property; the spacer's effect sets it anyway.
      let _ = web_sys::HtmlElement::style(&spacer).set_property("height", &height);
    }
  };
  // Moves the drift into the scroll position: the spacer grows by it and the position follows, in
  // one go, so nothing on screen moves.
  let settle_drift = move || {
    let drift = drift_px.get_value();
    let Some(element) = container.get_untracked() else {
      return;
    };
    if drift == 0.0 {
      return;
    }
    drift_px.set_value(0.0);
    set_top_spacer();
    element.scroll_by_with_x_and_y(0.0, drift);
    note_position(&element);
  };
  // Settles the drift once scrolling rests; every scroll event postpones it.
  let settle_when_resting = move || {
    let generation = settle_generation.try_update_value(|generation| {
      *generation += 1;
      *generation
    });
    set_timeout(
      move || {
        if is_live(list_id) && settle_generation.try_get_value() == generation {
          settle_drift();
        }
      },
      SCROLL_REST,
    );
  };
  // Rows above the reader changed the feed by `shift`: made up for in the spacer, or, when it is
  // too short for that, in the scroll position.
  let follow_above = move |shift: f64| {
    let drift = drift_px.get_value() + shift;
    let is_spacer_long_enough = window.get_untracked().pad_top - drift >= 0.0;
    scroll_back.with_value(|watch| watch.corrected(!is_spacer_long_enough));
    if is_spacer_long_enough {
      drift_px.set_value(drift);
      set_top_spacer();
    } else {
      settle_drift();
      if let Some(element) = container.get_untracked() {
        element.scroll_by_with_x_and_y(0.0, shift);
      }
    }
    settle_when_resting();
  };

  // Puts row `index` near the top, with a little context above, as far as the heights are known.
  let go_to_row = move |index: usize| {
    let Some(element) = container.get_untracked() else {
      return;
    };
    let top: f32 = heights.with_value(|heights| heights.iter().take(index).sum());
    settle_drift();
    stick_to_bottom.set(false);
    element.set_scroll_top((f64::from(top) - DIVIDER_CONTEXT_PX).max(0.0) as i32);
    note_position(&element);
    layout_rev.update(|rev| *rev += 1);
  };
  let scroll_to_bottom = move || {
    if let Some(element) = container.get_untracked() {
      element.set_scroll_top(element.scroll_height());
      note_position(&element);
    }
  };
  // On the next frame, and only if the list still follows the newest message then: a jump or the
  // reader may have taken it elsewhere meanwhile (#2829).
  let follow_bottom = move || {
    defer_while_alive(list_id, move || {
      if stick_to_bottom.get_untracked() {
        scroll_to_bottom();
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
    if stick_to_bottom.get_untracked() {
      layout_rev.update(|rev| *rev += 1);
      follow_bottom();
    } else {
      // Rows above the one at the top changed height, the rows on screen stay where they are.
      if shift_above_anchor != 0.0 {
        follow_above(shift_above_anchor);
      }
      // The next scroll event compares with this at once; the window follows between frames, so
      // the rows it adds are measured and corrected before they are painted.
      last_top.set_value(exact_scroll_top(&container_element));
      defer_between_frames_while_alive(list_id, move || {
        if let Some(element) = container.get_untracked() {
          note_position(&element);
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
    settle_drift();
    let offset = row.get_bounding_client_rect().top() - list.get_bounding_client_rect().top();
    let before = exact_scroll_top(&list);
    if (offset - DIVIDER_CONTEXT_PX).abs() > 1.0 {
      list.scroll_by_with_x_and_y(0.0, offset - DIVIDER_CONTEXT_PX);
      note_position(&list);
    }
    let has_moved = (exact_scroll_top(&list) - before).abs() > f64::from(MEASURE_EPSILON);
    if has_moved || has_height_changed {
      jump_step.update(|step| *step += 1);
      return;
    }
    let shown = window.get_untracked();
    let is_loaded =
      !untrack(|| state.read(|backend| backend.messages(conversation, shown.first, shown.end - shown.first)))
        .is_empty();
    // Else the rows come with a backend change, which takes the next step.
    if is_loaded {
      state.end_jump(conversation);
      let bottom_gap =
        f64::from(list.scroll_height()) - exact_scroll_top(&list) - f64::from(list.client_height());
      stick_to_bottom.set(bottom_gap <= STICK_THRESHOLD_PX);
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
      follow_above(unfollowed);
      if let Some(element) = container.get_untracked() {
        note_position(&element);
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
    if asks_for_older(first_visible, stick_to_bottom.get(), fits_on_screen()) {
      // A request, not a change: the page tells the UI once its rows are here. Telling it now too
      // re-read everything shown while the reader scrolls, a stall per page (#1595).
      untrack(|| state.read(|backend| backend.load_older_history(conversation)));
    }
  });
  let older_status = move || {
    let first_visible = window.get().first_visible;
    shown_older_status(
      first_visible,
      stick_to_bottom.get(),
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
    let is_wanted = !stick_to_bottom.get() || fits || is_on_screen(&gap, &window);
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
    if stick_to_bottom.get_untracked() {
      follow_bottom();
    }
  });
  let go_to_latest = move || {
    state.end_jump(conversation);
    stick_to_bottom.set(true);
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
    stick_to_bottom.track();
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
      let maybe_divider_top = maybe_marker.and_then(|index| {
        let (top, total) = heights.with_value(|heights| {
          let top: f32 = heights.iter().take(index).sum();
          (f64::from(top), f64::from(heights.iter().sum::<f32>()))
        });
        (total - top > height).then_some(top)
      });
      let maybe_saved_top = maybe_saved_anchor.map(|index| {
        let top: f32 = heights.with_value(|heights| heights.iter().take(index).sum());
        f64::from(top) + DIVIDER_CONTEXT_PX
      });
      match maybe_divider_top.or(maybe_saved_top) {
        Some(top) => {
          let top = (top - DIVIDER_CONTEXT_PX).max(0.0);
          element.set_scroll_top(top as i32);
          note_position(&element);
        },
        None => {
          stick_to_bottom.set(true);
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
    if container.get().is_some()
      && let Some(index) = jump_row.get()
    {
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
    if stick_to_bottom.get() {
      away_from.set(None);
    } else if away_from.get_untracked().is_none() {
      away_from.set(Some(count.get_untracked()));
    }
  });
  on_cleanup(move || {
    let (Some(is_following), Some(window)) =
      (stick_to_bottom.try_get_untracked(), window.try_get_untracked())
    else {
      return;
    };
    state.scroll_anchors.update_value(|anchors| {
      if is_following {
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
    if stick_to_bottom.get() {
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
    if stick_to_bottom.get_untracked() {
      scroll_to_bottom();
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

  let on_scroll = move |_| {
    let Some(element) = container.get_untracked() else {
      return;
    };
    let top = exact_scroll_top(&element);
    let bottom_gap = f64::from(element.scroll_height()) - top - f64::from(element.client_height());
    place_sticky_table_headers(&element);
    let height = f64::from(element.client_height());
    scroll_top.set(top + drift_px.get_value());
    viewport.set(height);
    // Near the top the spacer runs out (or the feed starts) before the element's top: settled now.
    let drift = drift_px.get_value();
    let spacer = window.get_untracked().pad_top - drift;
    if (drift > 0.0 && spacer < height) || (drift < 0.0 && top + drift < height) {
      scroll_back.with_value(|watch| watch.corrected(true));
      settle_drift();
    } else if drift != 0.0 {
      settle_when_resting();
    }
    // Fades the floating day out 1 s after the last scroll event (opacity only). A position the
    // list set itself (`note_position`) is no scrolling to show the day for.
    if (top - last_top.get_value()).abs() > f64::from(MEASURE_EPSILON) {
      is_scrolling.set(true);
    }
    let is_up = top < last_top.get_value() - f64::from(MEASURE_EPSILON);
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
          remember_reading(state, conversation, stick_to_bottom, window);
        }
      },
      FLOATING_DAY_LINGER,
    );
    let is_user_scrolling = intent.with_value(|intent| intent.is_user_scrolling(now_ms()));
    let maybe_follow = follow_after_scroll(bottom_gap, top, last_top.get_value(), is_user_scrolling);
    // On its way to a message the list may touch the bottom; that is not the reader's doing.
    let is_passing = maybe_follow == Some(true) && untrack(|| state.has_feed_jump(conversation));
    if let Some(is_following) = maybe_follow
      && !is_passing
      && stick_to_bottom.get_untracked() != is_following
    {
      stick_to_bottom.set(is_following);
    }
    last_top.set_value(top);
  };

  // The user's own scrolling up leaves the bottom at once, before the scroll event: a row that
  // grows meanwhile must not pin the list back down against them (#642). Scrolling either way ends
  // a jump: the user took over.
  let on_user_scroll = move |direction: ScrollDirection| {
    state.end_jump(conversation);
    if direction == ScrollDirection::Down {
      return;
    }
    let can_scroll_up = container
      .get_untracked()
      .is_some_and(|element| exact_scroll_top(&element) > 0.0);
    if can_scroll_up && stick_to_bottom.get_untracked() {
      stick_to_bottom.set(false);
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

  let is_watched = track_unread_divider(conversation, count, prepended, stick_to_bottom);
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
        <div class="spacer" node_ref=top_spacer style:height=move || format!("{}px", (window.get().pad_top - drift_px.get_value()).max(0.0))></div>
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
      <Show when=move || !stick_to_bottom.get() fallback=|| ()>
        <button
          class="jump-latest"
          aria-label=move || jump_latest_label(i18n, new_below())
          title=move || jump_latest_label(i18n, new_below())
          on:click=move |_| {
            go_to_latest();
            scroll_to_bottom();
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

/// Whether the list asks for older history with `first_visible` as the first row on screen.
fn asks_for_older(first_visible: usize, is_following: bool, fits_on_screen: bool) -> bool {
  first_visible < OLDER_AHEAD_ROWS && (!is_following || fits_on_screen)
}

/// What the top of the list says about older history, if anything. At the top with more to read, a
/// page is on its way when the list asks for one ([`asks_for_older`]), so "available" there means
/// "loading". A list a little taller than the screen, read at its bottom, asks for nothing until
/// the reader scrolls: a spinner there would turn forever and keep the page painting (#1022).
fn shown_older_status(
  first_visible: usize,
  is_following: bool,
  fits_on_screen: bool,
  history: OlderHistory,
) -> Option<OlderHistory> {
  if first_visible >= OLDER_STATUS_ROWS {
    return None;
  }
  match history {
    OlderHistory::Available => {
      asks_for_older(first_visible, is_following, fits_on_screen).then_some(OlderHistory::Loading)
    },
    status => Some(status),
  }
}

/// The first hole in the history within `ahead` rows of the rendered ones, and the side the reader
/// comes from: a hole below the first row on screen is read from its older side, so its rows arrive
/// below the reader; one above it from its newer side.
fn gap_near(gaps: &[HistoryGap], window: &Window, ahead: usize) -> Option<(HistoryGap, GapEdge)> {
  let gap = gaps
    .iter()
    .find(|gap| gap.index + ahead >= window.first && gap.index <= window.end + ahead)?;
  let edge = if gap.index > window.first_visible {
    GapEdge::Older
  } else {
    GapEdge::Newer
  };
  Some((*gap, edge))
}

/// Whether `gap` lies among the rows on screen: below the first one the viewport shows and not
/// past the rendered ones.
fn is_on_screen(gap: &HistoryGap, window: &Window) -> bool {
  gap.index >= window.first_visible && gap.index <= window.end
}

/// The name of the round "jump to latest" button, which has no text of its own.
fn jump_latest_label(i18n: I18n, new_below: usize) -> String {
  match new_below {
    0 => i18n.t("jump-to-latest"),
    count => i18n.t_count("jump-to-latest-new", count),
  }
}

/// Moves or removes the "New messages" divider as the user reads (#321, `unread_divider`):
/// staying at the bottom of the focused window for the dwell time removes it, and messages that
/// arrive while the window is blurred or hidden move it to the first one from somebody else.
/// Leaving the conversation is handled where it happens (`AppState::open_conversation`), so a
/// remount of this list (layout change, thread pane) keeps it. One timer, only while the user sits
/// at the bottom with a divider shown; it is cancelled when that ends or the list goes away. The
/// read marker doesn't wait for the divider: see [`mark_read_while_watched`].
/// The desktop app reopens at this position (#721): the top message while the reader is scrolled
/// up, nothing while they follow the newest. Saved once scrolling has settled.
fn remember_reading(
  state: AppState,
  conversation: ConversationId,
  stick_to_bottom: RwSignal<bool>,
  window: Memo<Window>,
) {
  if !crate::auth::tauri::is_available() {
    return;
  }
  let (Some(is_following), Some(window)) = (stick_to_bottom.try_get_untracked(), window.try_get_untracked())
  else {
    return;
  };
  let maybe_message = match is_following {
    true => None,
    // async-ok: the app state outlives every feed.
    false => state
      .read(|backend| backend.messages(conversation, window.first_visible, 1))
      .first()
      .map(|message| message.id),
  };
  // async-ok: the app state outlives every feed.
  let user = state.me().id;
  crate::last_place::remember_reading(user, conversation, maybe_message);
}

/// Returns whether the user watches the feed: the window is focused and no call screen covers it.
fn track_unread_divider(
  conversation: ConversationId,
  count: Memo<usize>,
  prepended: Memo<usize>,
  is_at_bottom: RwSignal<bool>,
) -> Signal<bool> {
  let state = use_app_state();
  let is_focused = RwSignal::new(is_window_focused());
  // A call screen over the app hides the feed below it; the feed next to the call stays in sight.
  let is_beside_call = use_context::<BesideCall>().is_some();
  let is_watched = Signal::derive(move || is_focused.get() && (is_beside_call || !state.call.covers_app()));
  mark_read_while_watched(conversation, is_at_bottom, is_watched);
  // Whether the user was at the bottom (had seen the divider) when they looked away.
  let was_at_bottom_when_away = StoredValue::new(false);
  let on_focus_change = move || {
    let focused = is_window_focused();
    if !focused && is_focused.try_get_untracked() == Some(true) {
      was_at_bottom_when_away.try_set_value(is_at_bottom.try_get_untracked().unwrap_or(false));
    }
    is_focused.try_set(focused);
  };
  let listeners = [
    window_event_listener(ev::focus, move |_| on_focus_change()),
    window_event_listener(ev::blur, move |_| on_focus_change()),
    window_event_listener(ev::visibilitychange, move |_| on_focus_change()),
  ];
  // Removed with the list: dropping a handle keeps the listener, so every list shown left three
  // listeners behind with all they hold (docs/performance.md, "Desktop on Linux: memory").
  on_cleanup(move || listeners.into_iter().for_each(|listener| listener.remove()));

  // News while the user looks elsewhere.
  Effect::new(move |previous: Option<(usize, usize)>| {
    let total = count.get();
    let older = prepended.get();
    // Older history is no news: only what came after the rows the list had.
    if let Some(previous) = previous.map(|(total, was_older)| total + older - was_older)
      && total > previous
      && !is_watched.get_untracked()
    {
      let me = state.me().id;
      let len = (total - previous).min(MAX_NEW_SCAN);
      let maybe_first_foreign = state
        .read(|backend| backend.messages(conversation, previous, len))
        .iter()
        .position(|message| message.author != me);
      state.divider_event(
        conversation,
        DividerEvent::ArrivedWhileAway {
          first_new: previous + maybe_first_foreign.unwrap_or(0),
          is_own: maybe_first_foreign.is_none(),
          has_seen_divider: was_at_bottom_when_away.get_value(),
        },
      );
    }
    (total, older)
  });

  let maybe_dwell = Memo::new(move |_| {
    state
      .settings
      .prefs
      .with(|prefs| prefs.display.maybe_divider_dwell_secs)
      .map(|secs| Duration::from_secs(u64::from(secs)))
  });
  let clock = StoredValue::new(DwellClock::default());
  let timer = StoredValue::new(None::<TimeoutHandle>);
  let cancel_timer = move || {
    if let Some(Some(handle)) = timer.try_update_value(Option::take) {
      handle.clear();
    }
  };
  on_cleanup(cancel_timer);
  Effect::new(move |_| {
    let has_divider = state
      .unread_marker
      .get()
      .is_some_and(|marker| marker.conversation == conversation);
    let is_reading = has_divider && is_at_bottom.get() && is_watched.get();
    let maybe_dwell = maybe_dwell.get();
    cancel_timer();
    let now = now_ms();
    clock.update_value(|clock| clock.update(is_reading && maybe_dwell.is_some(), now));
    let Some(dwell) = maybe_dwell else { return };
    let Some(remaining) = clock.with_value(|clock| clock.remaining(now, dwell)) else {
      return;
    };
    let fire = move || {
      timer.try_set_value(None);
      let is_due = clock
        .try_with_value(|clock| clock.remaining(now_ms(), dwell))
        .flatten()
        .is_some_and(|left| left.is_zero());
      if is_due {
        state.divider_event(conversation, DividerEvent::DwelledAtBottom);
      }
    };
    match set_timeout_with_handle(fire, remaining) {
      Ok(handle) => timer.set_value(Some(handle)),
      Err(error) => tracing::debug!(?error, "no timer for the divider"),
    }
  });
  is_watched
}

/// Marks the conversation read whenever something in it is unread while the user watches its newest
/// message: at the bottom of the focused, visible window, and not below a call screen (`is_watched`,
/// #936). Covers messages that arrive while it is open, coming back to the window and scrolling
/// down to the end; opening it marks it read in `AppState::open_conversation`. Each newest message is sent once ([`ReadMarkerGate`]):
/// an `unread_update` the server sent before it applied the new position raises the count again,
/// and that must not queue another read position for the same message. A new message does.
fn mark_read_while_watched(
  conversation: ConversationId,
  is_at_bottom: RwSignal<bool>,
  is_watched: Signal<bool>,
) {
  let state = use_app_state();
  // The newest message the server stored while something is unread; looked up only then. A
  // reaction is no row but counts as unread, so the newest row alone would never read it (#641).
  let maybe_unread_through = Memo::new(move |_| {
    let has_unread = state
      .read(|backend| backend.conversation(conversation))
      .is_some_and(|conversation| conversation.has_unread());
    has_unread
      .then(|| {
        state
          .read(|backend| backend.newest_message(conversation))
          .or_else(|| newest_confirmed_of(state, conversation))
      })
      .flatten()
  });
  let gate = StoredValue::new(ReadMarkerGate::default());
  Effect::new(move |_| {
    let (maybe_through, at_bottom, focused) =
      (maybe_unread_through.get(), is_at_bottom.get(), is_watched.get());
    let should_mark = gate
      .try_update_value(|gate| gate.should_mark(maybe_through, at_bottom, focused))
      .unwrap_or(false);
    if should_mark {
      state.write(|backend| backend.mark_read(conversation));
    }
  });
}

/// Whether an Esc that reached the feed has no other job: nothing handled it yet, it doesn't come
/// from a text field, and there is no dialog or side panel for it to close.
fn is_escape_free(ev: &web_sys::KeyboardEvent) -> bool {
  let state = use_app_state();
  let is_from_text_field = ev
    .target()
    .and_then(|target| target.dyn_into::<web_sys::Element>().ok())
    .is_some_and(|element| {
      element
        .closest("input, textarea, select, [contenteditable]")
        .ok()
        .flatten()
        .is_some()
    });
  !ev.default_prevented()
    && !is_from_text_field
    && state.overlay.get_untracked() == Overlay::None
    && state.panel.get_untracked() == crate::state::SidePanel::Closed
}

/// Who moves the list. Only the user's own scrolling leaves the bottom (#640, #642): programmatic
/// scrolls, late scroll events and rows that change height move it too, but never unpin it, or a
/// message sent right then would land below the visible area.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollIntent {
  /// The scrollbar is held.
  pub is_dragging: bool,
  /// When a scrolling key (Page Up, arrows, Home, space) was pressed last, in ms.
  maybe_key_at: Option<i64>,
}

impl ScrollIntent {
  pub fn key_pressed(&mut self, now: i64) {
    self.maybe_key_at = Some(now);
  }

  /// Whether a scroll event now comes from the user's scrollbar or keys. Wheel and touch don't
  /// need this: they leave the bottom themselves, before the list moves.
  pub fn is_user_scrolling(&self, now: i64) -> bool {
    self.is_dragging
      || self
        .maybe_key_at
        .is_some_and(|at| (0..KEY_SCROLL_MS).contains(&now.saturating_sub(at)))
  }
}

/// Where a feed starts at its unread divider: never in a log, which opens at its newest line (#943).
fn opening_marker(maybe_marker: Option<usize>, is_log: bool) -> Option<usize> {
  maybe_marker.filter(|_| !is_log)
}

/// What a scroll event means for following the newest message: back at the bottom follows it
/// again, the user's own upward move stops following, anything else changes nothing. Any upward
/// move counts: a slow touchpad scroll moves less than a pixel per event.
pub fn follow_after_scroll(
  bottom_gap: f64,
  top: f64,
  last_top: f64,
  is_user_scrolling: bool,
) -> Option<bool> {
  if bottom_gap <= STICK_THRESHOLD_PX {
    Some(true)
  } else if is_user_scrolling && top < last_top {
    Some(false)
  } else {
    None
  }
}

/// Keys that scroll the list up or down.
fn is_scroll_key(ev: &web_sys::KeyboardEvent) -> bool {
  matches!(
    ev.key().as_str(),
    "PageUp" | "PageDown" | "ArrowUp" | "ArrowDown" | "Home" | "End" | " "
  )
}

/// Which way the user's own input scrolls the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScrollDirection {
  Up,
  Down,
}

/// Wheel and touch input that scrolls the list calls `on_user_scroll`. Passive listeners: an
/// active one would make the browser wait for it before every scroll step. A released scrollbar
/// ends the drag of `intent`.
fn listen_to_user_scrolls(
  list_id: u64,
  container: NodeRef<html::Div>,
  intent: StoredValue<ScrollIntent>,
  on_user_scroll: impl Fn(ScrollDirection) + Copy + 'static,
) {
  let touch_y = StoredValue::new(None::<i32>);
  let on_wheel = Closure::<dyn FnMut(web_sys::WheelEvent)>::new(move |ev: web_sys::WheelEvent| {
    if is_live(list_id) && ev.delta_y() != 0.0 && !ev.ctrl_key() {
      on_user_scroll(if ev.delta_y() < 0.0 {
        ScrollDirection::Up
      } else {
        ScrollDirection::Down
      });
    }
  });
  let on_touch_start = Closure::<dyn FnMut(web_sys::TouchEvent)>::new(move |ev: web_sys::TouchEvent| {
    touch_y.try_set_value(ev.touches().get(0).map(|touch| touch.client_y()));
  });
  // The finger moving down scrolls the list up.
  let on_touch_move = Closure::<dyn FnMut(web_sys::TouchEvent)>::new(move |ev: web_sys::TouchEvent| {
    let (Some(Some(start)), Some(touch)) = (touch_y.try_get_value(), ev.touches().get(0)) else {
      return;
    };
    if is_live(list_id) && touch.client_y() != start {
      on_user_scroll(if touch.client_y() > start {
        ScrollDirection::Up
      } else {
        ScrollDirection::Down
      });
    }
  });
  let listeners = StoredValue::new_local([
    ("wheel", on_wheel.into_js_value()),
    ("touchstart", on_touch_start.into_js_value()),
    ("touchmove", on_touch_move.into_js_value()),
  ]);
  Effect::new(move |_| {
    let Some(element) = container.get() else { return };
    let options = web_sys::AddEventListenerOptions::new();
    options.set_passive(true);
    listeners.with_value(|listeners| {
      for (name, listener) in listeners {
        let added = element.add_event_listener_with_callback_and_add_event_listener_options(
          name,
          listener.unchecked_ref(),
          &options,
        );
        if added.is_err() {
          tracing::debug!(name, "could not listen to scroll input");
        }
      }
    });
  });
  let released = [
    window_event_listener(ev::pointerup, move |_| {
      intent.try_update_value(|intent| intent.is_dragging = false);
    }),
    window_event_listener(ev::pointercancel, move |_| {
      intent.try_update_value(|intent| intent.is_dragging = false);
    }),
  ];
  on_cleanup(move || {
    released.into_iter().for_each(|listener| listener.remove());
    let Some(element) = container.get_untracked() else {
      return;
    };
    listeners.try_with_value(|listeners| {
      for (name, listener) in listeners {
        // Removing a listener that was never added is a no-op; nothing to report.
        drop(element.remove_event_listener_with_callback(name, listener.unchecked_ref()));
      }
    });
  });
}

/// The exact scroll position. `Element::scroll_top` truncates to whole pixels, which loses the
/// fraction on scaled displays: corrections drift by a pixel each, and a slow upward scroll looks
/// like no move at all (#642).
fn exact_scroll_top(element: &web_sys::Element) -> f64 {
  js_sys::Reflect::get(element, &wasm_bindgen::JsValue::from_str("scrollTop"))
    .ok()
    .and_then(|value| value.as_f64())
    .unwrap_or_else(|| f64::from(element.scroll_top()))
}

/// Whether the window has the focus and the page is visible.
fn is_window_focused() -> bool {
  web_sys::window()
    .and_then(|window| window.document())
    .is_some_and(|document| !document.hidden() && document.has_focus().unwrap_or(true))
}

/// Calls `on_change` whenever the scrolling list or one of its rendered rows changes size: after
/// layout, before the frame is painted, unless the list that asked for it was unmounted in the
/// meantime.
///
/// `on_change` measures rows and moves the list, which changes the rows rendered. It never watches
/// what that resizes: a resize of an element the browser already reported in a frame is not
/// delivered again in that frame, and the browser reports "ResizeObserver loop completed with
/// undelivered notifications" instead. Watching the element that holds the rows did that whenever
/// a row grew: WebKit (Safari, the desktop app on macOS and Linux) on every such frame, even with
/// the correction put off to the next frame (#1575). So each row is watched on its own, which the
/// corrections don't resize: a row they render is watched from the next frame on ([`RowWatch`]).
fn observe_size_changes(
  list_id: u64,
  container: NodeRef<html::Div>,
  rows: NodeRef<html::Div>,
  on_change: impl Fn() + 'static,
) {
  let callback = Closure::<dyn FnMut()>::new(move || {
    if is_live(list_id) {
      on_change();
    }
  });
  let Ok(observer) = web_sys::ResizeObserver::new(callback.as_ref().unchecked_ref()) else {
    tracing::debug!("ResizeObserver unavailable");
    return;
  };
  let watch = Rc::new(RowWatch::new(observer.clone()));
  let on_rows_changed = Closure::<dyn FnMut()>::new({
    let watch = Rc::clone(&watch);
    move || {
      if is_live(list_id)
        && let Some(element) = rows.try_get_untracked().flatten()
      {
        watch.follow(list_id, &element);
      }
    }
  });
  let Ok(mutations) = web_sys::MutationObserver::new(on_rows_changed.as_ref().unchecked_ref()) else {
    tracing::debug!("MutationObserver unavailable");
    return;
  };
  let handle = StoredValue::new_local((observer, callback, mutations, on_rows_changed));
  Effect::new(move |_| {
    if let Some(element) = container.get() {
      handle.with_value(|(observer, ..)| observer.observe(&element));
    }
  });
  Effect::new(move |_| {
    if let Some(element) = rows.get() {
      let options = web_sys::MutationObserverInit::new();
      options.set_child_list(true);
      handle.with_value(|(_, _, mutations, _)| {
        if mutations.observe_with_options(&element, &options).is_err() {
          tracing::debug!("could not watch the rendered rows");
        }
      });
      watch.follow(list_id, &element);
    }
  });
  on_cleanup(move || {
    handle.try_with_value(|(observer, _, mutations, _)| {
      mutations.disconnect();
      observer.disconnect();
    });
  });
}

/// The rendered rows the list's size observer watches ([`observe_size_changes`]).
struct RowWatch {
  observer: web_sys::ResizeObserver,
  watched: RefCell<Vec<web_sys::Element>>,
  is_pending: Cell<bool>,
}

impl RowWatch {
  fn new(observer: web_sys::ResizeObserver) -> Self {
    Self {
      observer,
      watched: RefCell::new(Vec::new()),
      is_pending: Cell::new(false),
    }
  }

  /// After the rendered rows changed: a row that left is let go at once (its size would drop to
  /// zero, a resize within the frame that removed it), a new one is watched from the next frame on.
  /// Its first report comes in that frame, after it was laid out, and is measured like any other.
  fn follow(self: &Rc<Self>, list_id: u64, rows: &web_sys::Element) {
    self.watched.borrow_mut().retain(|row| {
      let is_rendered = row.parent_element().as_ref() == Some(rows);
      if !is_rendered {
        self.observer.unobserve(row);
      }
      is_rendered
    });
    if self.is_pending.replace(true) {
      return;
    }
    let watch = Rc::clone(self);
    let rows = rows.clone();
    // async-ok: the observer's own cells, not signals; an unmounted list skips it.
    defer_while_alive(list_id, move || {
      watch.is_pending.set(false);
      watch.watch_new(&rows);
    });
  }

  fn watch_new(&self, rows: &web_sys::Element) {
    let children = rows.children();
    let mut watched = self.watched.borrow_mut();
    for index in 0..children.length() {
      let Some(row) = children.item(index) else {
        continue;
      };
      // Observing a row again would start it over and report it once more.
      if !watched.contains(&row) {
        self.observer.observe(&row);
        watched.push(row);
      }
    }
  }
}

/// Wrapper that carries the row index for measuring and re-renders only when its own data changes.
#[component]
fn RowSlot(
  conversation: ConversationId,
  /// Its place in the feed apart from older history that arrives ([`ChatBackend::rows_prepended`]).
  position: i64,
  prepended: Memo<usize>,
  is_chat: bool,
  motion: StoredValue<FeedMotion, LocalStorage>,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  // Invariant: the rows rendered start at index 0 or later, and `prepended` only grows.
  let index = move || (position + prepended.get() as i64).max(0) as usize;
  let has_divider = move || {
    state
      .unread_marker
      .get()
      .is_some_and(|marker| marker.conversation == conversation && marker.index == index())
  };
  // Compared by value: a row whose index moved with its message doesn't render again.
  let data = Memo::new(move |previous: Option<&Option<(Message, Option<Message>)>>| {
    let index = index();
    let start = index.saturating_sub(1);
    let mut messages = state.read(|backend| backend.messages(conversation, start, 2));
    if is_chat {
      messages.iter_mut().for_each(as_chat_message);
    }
    // Not all read yet. A row that shows its message keeps it: older rows arrived and the one before
    // it is still on its way, and a placeholder here would move what the reader looks at.
    let is_complete = if index == 0 {
      !messages.is_empty()
    } else {
      messages.len() == 2
    };
    if !is_complete {
      return previous.cloned().flatten();
    }
    // A channel switch is done once its first row shows a message; a catch-up once the
    // conversation no longer is behind the server (perf.rs).
    if crate::perf::is_pending(crate::perf::PerfOperation::ChannelSwitch) {
      crate::perf::end_pending(
        crate::perf::PerfOperation::ChannelSwitch,
        &conversation.to_string(),
        crate::perf::PerfStatus::Ok,
      );
    }
    if crate::perf::is_pending(crate::perf::PerfOperation::CatchUp)
      && !state
        .read(|backend| backend.conversation(conversation))
        .is_some_and(|conv| conv.is_catching_up)
    {
      crate::perf::end_pending(
        crate::perf::PerfOperation::CatchUp,
        &conversation.to_string(),
        crate::perf::PerfStatus::Ok,
      );
    }
    if index == 0 {
      return messages.into_iter().next().map(|message| (message, None));
    }
    let message = messages.remove(1);
    Some((message, messages.into_iter().next()))
  });
  // What this row showed last, so a re-render knows what changed (feed_motion.rs).
  let shown = StoredValue::new(None::<Shown>);
  view! {
    <div class="row" data-idx=move || index().to_string()>
      <Show when=has_divider fallback=|| ()>
        <div class="new-divider">
          <span>{move || i18n.t("new-messages")}</span>
        </div>
      </Show>
      {move || match data.get() {
        Some((message, maybe_prev)) => {
          let row_motion = motion
            .try_update_value(|motion| shown.with_value(|shown| motion.row_motion(shown.as_ref(), &message, crate::motion::now())))
            .unwrap_or_default();
          shown.set_value(Some(Shown::of(&message)));
          view! { <MessageRow message=message maybe_prev=maybe_prev motion=row_motion /> }.into_any()
        },
        // Still loading (or decrypting): a placeholder instead of a gap.
        None => view! { <MessageSkeleton /> }.into_any(),
      }}
    </div>
  }
}

/// The days that begin among `messages` (rows from `start` on), each with the top of its row, for
/// [`pinned_day`]. The first message always opens one: the day carried in from above.
fn day_starts(messages: &[Message], start: usize, heights: &[f32], window: &Window) -> Vec<DayStart> {
  let mut days = Vec::new();
  let mut maybe_prev_day = None;
  for (offset, message) in messages.iter().enumerate() {
    let day = local_day(message.sent_at);
    if maybe_prev_day != Some(day) {
      days.push(DayStart {
        top: row_top(heights, window, start + offset),
        sent_at: message.sent_at,
      });
    }
    maybe_prev_day = Some(day);
  }
  days
}

/// The top of row `index` in the feed, counted from the window's first row; the rows around the
/// viewport are few, so this walks only a handful of heights.
fn row_top(heights: &[f32], window: &Window, index: usize) -> f64 {
  let first = window.first.min(heights.len());
  let index = index.min(heights.len());
  if index >= first {
    window.pad_top
      + heights[first..index]
        .iter()
        .map(|height| f64::from(*height))
        .sum::<f64>()
  } else {
    window.pad_top
      - heights[index..first]
        .iter()
        .map(|height| f64::from(*height))
        .sum::<f64>()
  }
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

/// Arrow keys move between rendered rows; Home/End jump to the oldest/newest loaded row.
pub(crate) fn handle_list_keys(
  ev: &web_sys::KeyboardEvent,
  container: NodeRef<html::Div>,
  rows: NodeRef<html::Div>,
) {
  let key = ev.key();
  if !matches!(key.as_str(), "ArrowUp" | "ArrowDown") {
    return;
  }
  let (Some(container_element), Some(rows_element)) = (container.get_untracked(), rows.get_untracked())
  else {
    return;
  };
  let Ok(list) = rows_element.query_selector_all("[data-nav='row']") else {
    return;
  };
  let items: Vec<web_sys::HtmlElement> = (0..list.length())
    .filter_map(|i| list.item(i))
    .filter_map(|node| node.dyn_into().ok())
    .collect();
  if items.is_empty() {
    return;
  }
  ev.prevent_default();
  let active = web_sys::window()
    .and_then(|window| window.document())
    .and_then(|doc| doc.active_element());
  let current = active.and_then(|active| items.iter().position(|item| active.is_same_node(Some(item))));
  let target = match (current, key.as_str()) {
    (None, "ArrowUp") => items.len() - 1,
    (None, _) => 0,
    (Some(position), "ArrowUp") => position.saturating_sub(1),
    (Some(position), _) => (position + 1).min(items.len() - 1),
  };
  if let Some(item) = items.get(target) {
    // A log row can be wider than the pane: moving between rows only scrolls vertically, so the
    // part of a long line being read stays where it is (#1744).
    let left = container_element.scroll_left();
    drop(item.focus());
    item.scroll_into_view();
    container_element.set_scroll_left(left);
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn older_history_is_asked_for_near_the_oldest_row_once_the_reader_left_the_bottom() {
    assert!(asks_for_older(OLDER_AHEAD_ROWS - 1, false, false));
    assert!(!asks_for_older(OLDER_AHEAD_ROWS, false, false));
    assert!(
      !asks_for_older(10, true, false),
      "opening a conversation at its bottom costs no request"
    );
    assert!(
      asks_for_older(0, true, true),
      "a list too short to scroll can't get any nearer"
    );
  }

  /// #1022: a list a little taller than the screen, opened at its bottom, showed "Loading older
  /// messages" for good while nothing was asked, and its spinner kept the app painting.
  #[test]
  fn the_top_shows_loading_only_while_a_page_is_asked_for() {
    let available = OlderHistory::Available;
    assert_eq!(shown_older_status(0, true, false, available), None);
    assert_eq!(
      shown_older_status(0, false, false, available),
      Some(OlderHistory::Loading),
      "scrolled up to the top: the page is asked for"
    );
    assert_eq!(
      shown_older_status(0, true, true, available),
      Some(OlderHistory::Loading),
      "a list too short to scroll asks at once"
    );
    assert_eq!(
      shown_older_status(OLDER_STATUS_ROWS, false, false, available),
      None
    );
    assert_eq!(
      shown_older_status(0, true, false, OlderHistory::Failed),
      Some(OlderHistory::Failed)
    );
    assert_eq!(
      shown_older_status(0, true, false, OlderHistory::Loading),
      Some(OlderHistory::Loading)
    );
  }

  #[test]
  fn a_hole_is_read_from_the_side_the_reader_comes_from() {
    let gap = HistoryGap {
      after: crate::model::id_from_raw(5),
      index: 120,
      status: OlderHistory::Available,
    };
    let window = |first: usize, first_visible: usize, end: usize| Window {
      first,
      end,
      pad_top: 0.0,
      pad_bottom: 0.0,
      total: 0.0,
      first_visible,
    };
    assert_eq!(
      gap_near(&[gap], &window(60, 70, 90), OLDER_AHEAD_ROWS),
      Some((gap, GapEdge::Older)),
      "reading down towards it"
    );
    assert_eq!(
      gap_near(&[gap], &window(150, 160, 180), OLDER_AHEAD_ROWS),
      Some((gap, GapEdge::Newer)),
      "reading up towards it"
    );
    assert_eq!(
      gap_near(&[gap], &window(100, 110, 130), 0),
      Some((gap, GapEdge::Older)),
      "on screen, below the first row"
    );
    assert_eq!(gap_near(&[gap], &window(0, 10, 30), OLDER_AHEAD_ROWS), None);
    assert_eq!(gap_near(&[gap], &window(200, 210, 230), OLDER_AHEAD_ROWS), None);
    assert_eq!(
      gap_near(&[gap], &window(60, 70, 90), 0),
      None,
      "no status that far"
    );
  }

  /// Issue #1951: a backlog right above the newest page is on screen at the bottom of the list,
  /// where no scroll asks for it: it is read at once. One above the viewport waits for the reader.
  #[test]
  fn a_hole_the_reader_sees_is_on_screen() {
    let gap = HistoryGap {
      after: crate::model::id_from_raw(5),
      index: 120,
      status: OlderHistory::Available,
    };
    let window = |first: usize, first_visible: usize, end: usize| Window {
      first,
      end,
      pad_top: 0.0,
      pad_bottom: 0.0,
      total: 0.0,
      first_visible,
    };
    assert!(is_on_screen(&gap, &window(100, 110, 140)));
    assert!(
      is_on_screen(&gap, &window(100, 120, 140)),
      "right above the first row shown"
    );
    assert!(!is_on_screen(&gap, &window(110, 125, 140)), "above the viewport");
    assert!(
      !is_on_screen(&gap, &window(60, 70, 100)),
      "below the rendered rows"
    );
  }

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

  #[test]
  fn window_covers_viewport_plus_overscan() {
    let heights = vec![50.0_f32; 1000];
    let window = compute_window(&heights, 10_000.0, 600.0);
    assert_eq!(window.first_visible, 200);
    assert_eq!(window.first, 200 - 14);
    assert!(window.end > 200 + 12 && window.end < 260);
    assert_eq!(window.total, 50_000.0);
    assert_eq!(window.pad_top, window.first as f64 * 50.0);
    assert_eq!(window.pad_bottom, (1000 - window.end) as f64 * 50.0);
  }

  #[test]
  fn window_at_the_end_and_when_empty() {
    let heights = vec![20.0_f32; 100];
    let window = compute_window(&heights, 1400.0, 600.0);
    assert_eq!(window.end, 100);
    assert_eq!(window.pad_bottom, 0.0);
    let empty = compute_window(&[], 0.0, 600.0);
    assert_eq!((empty.first, empty.end, empty.total), (0, 0, 0.0));
  }

  #[test]
  fn visible_rows_are_those_in_the_viewport_without_the_overscan() {
    let heights = vec![50.0_f32; 1000];
    let window = compute_window(&heights, 10_025.0, 600.0);
    // Row 200 is partly in view at the top, row 212 partly at the bottom.
    assert_eq!(visible_rows(&heights, &window, 10_025.0, 600.0), 200..213);
    let window = compute_window(&heights, 49_400.0, 600.0);
    assert_eq!(visible_rows(&heights, &window, 49_400.0, 600.0), 988..1000);
    let empty = compute_window(&[], 0.0, 600.0);
    assert!(visible_rows(&[], &empty, 0.0, 600.0).is_empty());
  }

  mod following {
    use super::*;

    #[test]
    fn reaching_the_bottom_follows_again() {
      assert_eq!(follow_after_scroll(0.0, 900.0, 950.0, false), Some(true));
      assert_eq!(
        follow_after_scroll(STICK_THRESHOLD_PX, 900.0, 950.0, true),
        Some(true)
      );
    }

    #[test]
    fn only_the_user_scrolling_up_stops_following() {
      // #640: a programmatic scroll or a late scroll event while rows settle moves the list up,
      // and a message sent right then must still scroll into view.
      assert_eq!(follow_after_scroll(60.0, 900.0, 950.0, false), None);
      assert_eq!(follow_after_scroll(60.0, 900.0, 950.0, true), Some(false));
      assert_eq!(
        follow_after_scroll(60.0, 950.0, 900.0, true),
        None,
        "down is no leaving"
      );
    }

    #[test]
    fn a_sub_pixel_step_up_counts() {
      // #642: a slow touchpad scroll; pinning it back down made the list jump.
      assert_eq!(follow_after_scroll(20.0, 999.6, 1_000.0, true), Some(false));
    }

    #[test]
    fn keys_count_for_a_moment_and_the_scrollbar_while_held() {
      let mut intent = ScrollIntent::default();
      assert!(!intent.is_user_scrolling(5_000));
      intent.key_pressed(5_000);
      assert!(intent.is_user_scrolling(5_000 + KEY_SCROLL_MS - 1));
      assert!(!intent.is_user_scrolling(5_000 + KEY_SCROLL_MS));
      assert!(!intent.is_user_scrolling(4_000), "a clock that went back");
      intent.is_dragging = true;
      assert!(intent.is_user_scrolling(60_000));
    }
  }

  mod prefetch {
    use super::*;

    #[test]
    fn reaches_a_few_viewports_beyond_the_rendered_rows() {
      let heights = vec![50.0_f32; 1000];
      let window = compute_window(&heights, 25_000.0, 600.0);
      let range = prefetch_range(&heights, &window, 600.0);
      let rows = (600.0 * PREFETCH_VIEWPORTS / 50.0) as usize;
      assert_eq!(range, window.first - rows..window.end + rows);
    }

    #[test]
    fn stops_at_both_ends() {
      let heights = vec![50.0_f32; 100];
      let window = compute_window(&heights, 0.0, 600.0);
      assert_eq!(prefetch_range(&heights, &window, 600.0).start, 0);
      let window = compute_window(&heights, 4_400.0, 600.0);
      assert_eq!(prefetch_range(&heights, &window, 600.0).end, 100);
      let empty = compute_window(&[], 0.0, 600.0);
      assert_eq!(prefetch_range(&[], &empty, 600.0), 0..0);
    }

    #[test]
    fn log_lines_reach_further_in_rows() {
      // Short rows: the distance is in pixels, so a log channel asks for more rows ahead.
      let heights = vec![ESTIMATED_LOG_HEIGHT; 10_000];
      let window = compute_window(&heights, 100_000.0, 800.0);
      let range = prefetch_range(&heights, &window, 800.0);
      assert!(window.first - range.start > 140, "{range:?} for {window:?}");
    }
  }

  mod pinned {
    use super::*;

    const PILL: f64 = 22.0;
    const FIRST: DayStart = DayStart { top: 0.0, sent_at: 1 };
    const SECOND: DayStart = DayStart {
      top: 1_000.0,
      sent_at: 2,
    };

    #[test]
    fn the_day_at_the_top_stays_in_place() {
      assert_eq!(pinned_day(&[FIRST, SECOND], 500.0, PILL), Some((1, 0.0)));
    }

    #[test]
    fn the_next_divider_pushes_it_up() {
      // The divider's pill is 34 px below the top: 4 px into the pinned pill's place and gap.
      assert_eq!(pinned_day(&[FIRST, SECOND], 980.0, PILL), Some((1, -4.0)));
    }

    #[test]
    fn it_is_out_of_sight_when_the_next_day_takes_over() {
      let swap = SECOND.top + DIVIDER_PILL_TOP_PX - PINNED_DAY_TOP_PX;
      let (day, push) = pinned_day(&[FIRST, SECOND], swap - 0.1, PILL).expect("a day");
      assert_eq!(day, 1);
      assert!(PINNED_DAY_TOP_PX + push + PILL < 0.2, "still shows {push}");
      assert_eq!(pinned_day(&[FIRST, SECOND], swap, PILL), Some((2, 0.0)));
    }

    #[test]
    fn nothing_is_pinned_above_the_first_day() {
      assert_eq!(pinned_day(&[FIRST], 0.0, PILL), None);
      assert_eq!(pinned_day(&[], 300.0, PILL), None);
    }

    #[test]
    fn row_tops_count_from_the_window_both_ways() {
      let heights = vec![50.0_f32; 100];
      let window = compute_window(&heights, 2_000.0, 600.0);
      for index in [
        0,
        window.first.saturating_sub(1),
        window.first,
        window.first_visible + 3,
      ] {
        assert_eq!(row_top(&heights, &window, index), index as f64 * 50.0);
      }
    }
  }

  #[test]
  fn huge_list_renders_few_rows() {
    let heights = vec![22.0_f32; 50_000];
    let window = compute_window(&heights, 500_000.0, 800.0);
    assert!(window.end - window.first < 150);
  }
}
