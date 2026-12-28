//! Moves the message list: the only place that writes its scroll position, and what it has to know
//! for that. Where to is decided in [`super::position`].

use std::time::Duration;

use leptos::html;
use leptos::prelude::*;

use super::position::{Drift, ROW_CONTEXT_PX};
use super::window::Window;
use super::{MEASURE_EPSILON, is_live};
use crate::scroll_perf::ScrollBackWatch;

/// How long after the last scroll event the list counts as resting: a wheel's smooth scrolling
/// sends one per frame while it runs.
const SCROLL_REST: Duration = Duration::from_millis(150);

#[derive(Clone, Copy)]
pub(super) struct Scroller {
  list_id: u64,
  container: NodeRef<html::Div>,
  top_spacer: NodeRef<html::Div>,
  window: Memo<Window>,
  /// The feed's position, from the row heights; the window follows it.
  feed_top: RwSignal<f64>,
  /// The element's scroll position as the list knew it last.
  last_top: StoredValue<f64>,
  /// Settled into the scroll position once scrolling rests, or near the top.
  drift: StoredValue<Drift>,
  settle_generation: StoredValue<u32>,
  /// Scrolling back as a performance measure: smooth or not, and what the list corrected meanwhile.
  scroll_back: StoredValue<ScrollBackWatch, LocalStorage>,
}

/// One change of the scroll position.
enum Move {
  To(f64),
  By(f64),
}

impl Scroller {
  pub(super) fn new(
    list_id: u64,
    container: NodeRef<html::Div>,
    top_spacer: NodeRef<html::Div>,
    window: Memo<Window>,
    feed_top: RwSignal<f64>,
  ) -> Self {
    Self {
      list_id,
      container,
      top_spacer,
      window,
      feed_top,
      last_top: StoredValue::new(0.0),
      drift: StoredValue::new(Drift::default()),
      settle_generation: StoredValue::new(0),
      scroll_back: StoredValue::new_local(ScrollBackWatch::default()),
    }
  }

  pub(super) fn to_bottom(self) {
    if let Some(element) = self.container.get_untracked() {
      write(&element, Move::To(f64::from(element.scroll_height())));
      self.note_position(&element);
    }
  }

  /// Opens the list at `top`.
  pub(super) fn open_at(self, top: f64) {
    if let Some(element) = self.container.get_untracked() {
      write(&element, Move::To(top));
      self.note_position(&element);
    }
  }

  /// Goes to `top`, in the feed's own measure (the row heights).
  pub(super) fn go_to(self, top: f64) {
    if let Some(element) = self.container.get_untracked() {
      self.settle_drift();
      write(&element, Move::To(top));
      self.note_position(&element);
    }
  }

  /// Puts a rendered row near the top, with a little context above. Returns whether the list moved.
  pub(super) fn bring_into_place(self, list: &web_sys::Element, row: &web_sys::Element) -> bool {
    self.settle_drift();
    let offset = row.get_bounding_client_rect().top() - list.get_bounding_client_rect().top();
    let before = exact_scroll_top(list);
    if (offset - ROW_CONTEXT_PX).abs() > 1.0 {
      write(list, Move::By(offset - ROW_CONTEXT_PX));
      self.note_position(list);
    }
    (exact_scroll_top(list) - before).abs() > f64::from(MEASURE_EPSILON)
  }

  /// Rows above the reader changed the feed by `shift`: made up for in the spacer, or, when it is
  /// too short for that, in the scroll position.
  pub(super) fn follow_above(self, shift: f64) {
    let maybe_drift = self
      .drift
      .get_value()
      .with(shift, self.window.get_untracked().pad_top);
    self
      .scroll_back
      .with_value(|watch| watch.corrected(maybe_drift.is_none()));
    if let Some(drift) = maybe_drift {
      self.drift.set_value(drift);
      self.set_top_spacer();
    } else {
      self.settle_drift();
      if let Some(element) = self.container.get_untracked() {
        write(&element, Move::By(shift));
      }
    }
    self.settle_when_resting();
  }

  /// After a programmatic scroll: the window follows, and the next scroll event compares against it.
  pub(super) fn note_position(self, element: &web_sys::Element) {
    let top = exact_scroll_top(element);
    self.note_feed_top(top);
    self.note_top(top);
  }

  /// The window follows the element, which is at `top`.
  pub(super) fn note_feed_top(self, top: f64) {
    self.feed_top.set(top + self.drift.get_value().px());
  }

  /// The next scroll event compares against `top`.
  pub(super) fn note_top(self, top: f64) {
    self.last_top.set_value(top);
  }

  pub(super) fn last_top(self) -> f64 {
    self.last_top.get_value()
  }

  /// After a scroll event at `top`: settles the drift now where it can't wait, else once scrolling
  /// rests.
  pub(super) fn settle_after_scroll(self, top: f64, viewport: f64) {
    let drift = self.drift.get_value();
    if drift.is_due(top, viewport, self.window.get_untracked().pad_top) {
      self.scroll_back.with_value(|watch| watch.corrected(true));
      self.settle_drift();
    } else if drift.px() != 0.0 {
      self.settle_when_resting();
    }
  }

  /// The height of the top spacer; follows the window.
  pub(super) fn top_spacer_height(self) -> String {
    spacer_height(self.drift, self.window.get())
  }

  pub(super) fn scroll_back(self) -> StoredValue<ScrollBackWatch, LocalStorage> {
    self.scroll_back
  }

  /// Settles the drift once scrolling rests; every scroll event postpones it.
  fn settle_when_resting(self) {
    let generation = self.settle_generation.try_update_value(|generation| {
      *generation += 1;
      *generation
    });
    set_timeout(
      move || {
        if is_live(self.list_id) && self.settle_generation.try_get_value() == generation {
          self.settle_drift();
        }
      },
      SCROLL_REST,
    );
  }

  /// Moves the drift into the scroll position: the spacer grows by it and the position follows, in
  /// one go, so nothing on screen moves.
  fn settle_drift(self) {
    let shift = self.drift.get_value().px();
    let Some(element) = self.container.get_untracked() else {
      return;
    };
    if shift == 0.0 {
      return;
    }
    self.drift.set_value(Drift::default());
    self.set_top_spacer();
    write(&element, Move::By(shift));
    self.note_position(&element);
  }

  /// The top spacer as the window and the drift say, before anything can be painted.
  fn set_top_spacer(self) {
    if let Some(spacer) = self.top_spacer.get_untracked() {
      let height = spacer_height(self.drift, self.window.get_untracked());
      // Refused only for a malformed property; the spacer's effect sets it anyway.
      let _ = web_sys::HtmlElement::style(&spacer).set_property("height", &height);
    }
  }
}

/// The exact scroll position. `Element::scroll_top` truncates to whole pixels, which loses the
/// fraction on scaled displays: corrections drift by a pixel each, and a slow upward scroll looks
/// like no move at all (#642).
pub(super) fn exact_scroll_top(element: &web_sys::Element) -> f64 {
  js_sys::Reflect::get(element, &wasm_bindgen::JsValue::from_str("scrollTop"))
    .ok()
    .and_then(|value| value.as_f64())
    .unwrap_or_else(|| f64::from(element.scroll_top()))
}

fn write(element: &web_sys::Element, step: Move) {
  match step {
    Move::To(top) => element.set_scroll_top(top as i32),
    Move::By(shift) => element.scroll_by_with_x_and_y(0.0, shift),
  }
}

fn spacer_height(drift: StoredValue<Drift>, window: Window) -> String {
  format!("{}px", drift.get_value().spacer_height(window.pad_top))
}
