//! The keys of the list.

use leptos::html;
use leptos::prelude::*;
use wasm_bindgen::JsCast;

use crate::state::{Overlay, use_app_state};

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

/// Whether an Esc that reached the feed has no other job: nothing handled it yet, it doesn't come
/// from a text field, and there is no dialog or side panel for it to close.
pub(super) fn is_escape_free(ev: &web_sys::KeyboardEvent) -> bool {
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
