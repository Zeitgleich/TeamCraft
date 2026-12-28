//! What the reader has seen: the read marker, the "New messages" divider and the reopened place.

use std::time::Duration;

use leptos::ev;
use leptos::leptos_dom::helpers::{TimeoutHandle, set_timeout_with_handle};
use leptos::prelude::*;

use super::position::ListPosition;
use super::window::Window;
use super::{BesideCall, newest_confirmed_of};
use crate::clock::now_ms;
use crate::model::ConversationId;
use crate::state::{AppState, use_app_state};
use crate::unread_divider::{DividerEvent, DwellClock, ReadMarkerGate};

/// New messages looked at for the first one from somebody else (the divider goes there).
const MAX_NEW_SCAN: usize = 50;

/// Moves or removes the "New messages" divider as the user reads (#321, `unread_divider`):
/// staying at the bottom of the focused window for the dwell time removes it, and messages that
/// arrive while the window is blurred or hidden move it to the first one from somebody else.
/// Leaving the conversation is handled where it happens (`AppState::open_conversation`), so a
/// remount of this list (layout change, thread pane) keeps it. One timer, only while the user sits
/// at the bottom with a divider shown; it is cancelled when that ends or the list goes away. The
/// read marker doesn't wait for the divider: see [`mark_read_while_watched`].
/// The desktop app reopens at this position (#721): the top message while the reader is scrolled
/// up, nothing while they follow the newest. Saved once scrolling has settled.
pub(super) fn remember_reading(
  state: AppState,
  conversation: ConversationId,
  position: RwSignal<ListPosition>,
  window: Memo<Window>,
) {
  if !crate::auth::tauri::is_available() {
    return;
  }
  let (Some(position), Some(window)) = (position.try_get_untracked(), window.try_get_untracked()) else {
    return;
  };
  let maybe_message = match position.is_following() {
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
pub(super) fn track_unread_divider(
  conversation: ConversationId,
  count: Memo<usize>,
  prepended: Memo<usize>,
  position: RwSignal<ListPosition>,
) -> Signal<bool> {
  let state = use_app_state();
  let is_focused = RwSignal::new(is_window_focused());
  // A call screen over the app hides the feed below it; the feed next to the call stays in sight.
  let is_beside_call = use_context::<BesideCall>().is_some();
  let is_watched = Signal::derive(move || is_focused.get() && (is_beside_call || !state.call.covers_app()));
  mark_read_while_watched(conversation, position, is_watched);
  // Whether the user was at the bottom (had seen the divider) when they looked away.
  let was_at_bottom_when_away = StoredValue::new(false);
  let on_focus_change = move || {
    let focused = is_window_focused();
    if !focused && is_focused.try_get_untracked() == Some(true) {
      was_at_bottom_when_away.try_set_value(
        position
          .try_get_untracked()
          .is_some_and(ListPosition::is_following),
      );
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
    let is_reading = has_divider && position.get().is_following() && is_watched.get();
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
  position: RwSignal<ListPosition>,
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
    let (maybe_through, at_bottom, focused) = (
      maybe_unread_through.get(),
      position.get().is_following(),
      is_watched.get(),
    );
    let should_mark = gate
      .try_update_value(|gate| gate.should_mark(maybe_through, at_bottom, focused))
      .unwrap_or(false);
    if should_mark {
      state.write(|backend| backend.mark_read(conversation));
    }
  });
}

/// Whether the window has the focus and the page is visible.
fn is_window_focused() -> bool {
  web_sys::window()
    .and_then(|window| window.document())
    .is_some_and(|document| !document.hidden() && document.has_focus().unwrap_or(true))
}
