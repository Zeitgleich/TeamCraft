//! What moves the message list: the user's wheel, finger, scrollbar and keys, told apart from the
//! list's own scrolling, and what that means for following the newest message.

use leptos::ev;
use leptos::html;
use leptos::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;

use super::is_live;

/// Distance from the bottom that still counts as "following the latest message".
pub(super) const STICK_THRESHOLD_PX: f64 = 8.0;
/// The very bottom, whichever way the list came there (rows that shrink move it up): scaled displays
/// leave a fraction of a pixel.
const AT_BOTTOM_PX: f64 = 1.0;
/// How long after a scrolling key its scroll events count as the user's.
const KEY_SCROLL_MS: i64 = 1_000;

/// Who moves the list. Only the user's own scrolling leaves the bottom (#640, #642): programmatic
/// scrolls, late scroll events and rows that change height move it too, but never unpin it, or a
/// message sent right then would land below the visible area.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct ScrollIntent {
  /// The scrollbar is held.
  pub(super) is_dragging: bool,
  /// When a scrolling key (Page Up, arrows, Home, space) was pressed last, in ms.
  maybe_key_at: Option<i64>,
}

impl ScrollIntent {
  pub(super) fn key_pressed(&mut self, now: i64) {
    self.maybe_key_at = Some(now);
  }

  /// Whether a scroll event now comes from the user's scrollbar or keys. Wheel and touch don't
  /// need this: they leave the bottom themselves, before the list moves.
  pub(super) fn is_user_scrolling(&self, now: i64) -> bool {
    self.is_dragging
      || self
        .maybe_key_at
        .is_some_and(|at| (0..KEY_SCROLL_MS).contains(&now.saturating_sub(at)))
  }
}

/// Which way the user's own input scrolls the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ScrollDirection {
  Up,
  Down,
}

/// What a scroll event means for following the newest message: back at the bottom follows it
/// again, the user's own upward move stops following, anything else changes nothing. Any upward
/// move counts: a slow touchpad scroll moves less than a pixel per event.
///
/// Near the bottom but on the way up is not back at it: a browser that scrolls smoothly starts with
/// a step of a few pixels, and following again there pulled the reader back down with every notch
/// of the wheel.
pub(super) fn follow_after_scroll(
  bottom_gap: f64,
  top: f64,
  last_top: f64,
  is_user_scrolling: bool,
) -> Option<bool> {
  let is_up = top < last_top;
  if bottom_gap < AT_BOTTOM_PX || (bottom_gap <= STICK_THRESHOLD_PX && !is_up) {
    Some(true)
  } else if bottom_gap > STICK_THRESHOLD_PX && is_user_scrolling && is_up {
    Some(false)
  } else {
    None
  }
}

/// Keys that scroll the list up or down.
pub(super) fn is_scroll_key(ev: &web_sys::KeyboardEvent) -> bool {
  matches!(
    ev.key().as_str(),
    "PageUp" | "PageDown" | "ArrowUp" | "ArrowDown" | "Home" | "End" | " "
  )
}

/// Wheel and touch input that scrolls the list calls `on_user_scroll`. Passive listeners: an
/// active one would make the browser wait for it before every scroll step. A released scrollbar
/// ends the drag of `intent`.
pub(super) fn listen_to_user_scrolls(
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

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn reaching_the_bottom_follows_again() {
    assert_eq!(follow_after_scroll(0.0, 900.0, 950.0, false), Some(true));
    assert_eq!(
      follow_after_scroll(STICK_THRESHOLD_PX, 950.0, 900.0, true),
      Some(true)
    );
  }

  #[test]
  fn the_first_small_step_up_is_not_back_at_the_bottom() {
    for is_user_scrolling in [false, true] {
      for gap in [1.0, 3.5, STICK_THRESHOLD_PX] {
        assert_eq!(
          follow_after_scroll(gap, 1_000.0 - gap, 1_000.0, is_user_scrolling),
          None
        );
      }
    }
  }

  #[test]
  fn rows_that_shrink_leave_the_list_at_the_bottom() {
    assert_eq!(follow_after_scroll(0.0, 900.0, 950.0, false), Some(true));
    assert_eq!(follow_after_scroll(0.6, 900.0, 950.0, false), Some(true));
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
