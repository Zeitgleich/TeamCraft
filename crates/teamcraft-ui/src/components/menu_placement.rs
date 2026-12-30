//! Where a menu opens that sits inside a scrolling list: fixed to the window, because the list would
//! clip it, below its button or above it, whichever side has the room.

use leptos::html;
use leptos::prelude::*;
use leptos::wasm_bindgen::JsCast;

use crate::motion::PopoverSide;

/// Room a menu is assumed to need before it is measured, in rem (it grows with the text size).
const MENU_HEIGHT_REM: f64 = 18.75;
/// Space between the button and its menu.
const MENU_GAP_PX: f64 = 4.0;

/// Where the menu sits, as CSSOM values: the CSP (`style-src 'self'`) blocks `style` attributes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MenuPlacement {
  pub right: String,
  pub top: String,
  pub bottom: String,
  /// What fits on that side; a longer menu scrolls.
  pub max_height: String,
  /// The side it opens on, so it grows out of the button (#359).
  pub side: PopoverSide,
}

/// The placement of `menu` while `is_open`: worked out when it opens with an assumed height, then
/// again with the height it really has. `maybe_list` is the list the button scrolls in: its bottom
/// edge is the composer's top, which the menu must not cover.
pub fn use_menu_placement(
  is_open: Signal<bool>,
  button: NodeRef<html::Button>,
  menu: NodeRef<html::Div>,
  maybe_list: Option<NodeRef<html::Div>>,
) -> RwSignal<MenuPlacement> {
  let placement = RwSignal::new(MenuPlacement::default());
  Effect::new(move |_| {
    if !is_open.get() {
      return;
    }
    let Some(button) = button.get_untracked() else {
      return;
    };
    let maybe_measured = menu
      .get()
      .map(|menu| f64::from(menu.scroll_height()))
      .filter(|height| *height > 0.0);
    let menu_height = maybe_measured.unwrap_or_else(|| MENU_HEIGHT_REM * crate::viewport::rem_px());
    let maybe_bounds = maybe_list
      .and_then(|list| list.get_untracked())
      .map(|list| list.get_bounding_client_rect());
    let (width, height) = window_size();
    let rect = button
      .unchecked_ref::<web_sys::Element>()
      .get_bounding_client_rect();
    placement.set(place(
      ButtonBox {
        top: rect.top(),
        right: rect.right(),
        bottom: rect.bottom(),
      },
      maybe_bounds.map_or((0.0, height), |bounds| {
        (bounds.top().max(0.0), bounds.bottom().min(height))
      }),
      (width, height),
      menu_height,
    ));
  });
  placement
}

/// The button's edges in the window.
#[derive(Clone, Copy)]
struct ButtonBox {
  top: f64,
  right: f64,
  bottom: f64,
}

/// Below the button if `menu_height` fits there, else above it; with room on neither side, the
/// roomier one, the menu scrolling. `visible` is the top and bottom of the part it may cover.
fn place(
  button: ButtonBox,
  visible: (f64, f64),
  (width, height): (f64, f64),
  menu_height: f64,
) -> MenuPlacement {
  let right = format!("{}px", (width - button.right).max(0.0));
  let room_below = (visible.1 - button.bottom - 2.0 * MENU_GAP_PX).max(0.0);
  let room_above = (button.top - visible.0 - 2.0 * MENU_GAP_PX).max(0.0);
  if room_below >= menu_height || (room_above < menu_height && room_below >= room_above) {
    MenuPlacement {
      right,
      top: format!("{}px", button.bottom + MENU_GAP_PX),
      bottom: "auto".into(),
      max_height: format!("{room_below}px"),
      side: PopoverSide::Below,
    }
  } else {
    MenuPlacement {
      right,
      top: "auto".into(),
      bottom: format!("{}px", height - button.top + MENU_GAP_PX),
      max_height: format!("{room_above}px"),
      side: PopoverSide::Above,
    }
  }
}

fn window_size() -> (f64, f64) {
  let read = |value: Result<wasm_bindgen::JsValue, wasm_bindgen::JsValue>| {
    value.ok().and_then(|value| value.as_f64()).unwrap_or(0.0)
  };
  web_sys::window().map_or((1024.0, 768.0), |window| {
    (read(window.inner_width()), read(window.inner_height()))
  })
}

#[cfg(test)]
mod tests {
  use super::*;

  const WINDOW: (f64, f64) = (1000.0, 800.0);
  /// The list ends where the composer starts.
  const LIST: (f64, f64) = (100.0, 700.0);

  #[test]
  fn opens_below_when_it_fits() {
    let placement = place(button_at(200.0), LIST, WINDOW, 250.0);
    assert_eq!(placement.side, PopoverSide::Below);
    assert_eq!(
      (placement.top.as_str(), placement.right.as_str()),
      ("234px", "100px")
    );
  }

  #[test]
  fn opens_above_when_the_composer_would_cover_it() {
    let placement = place(button_at(600.0), LIST, WINDOW, 250.0);
    assert_eq!(placement.side, PopoverSide::Above);
    assert_eq!(
      (placement.top.as_str(), placement.bottom.as_str()),
      ("auto", "204px")
    );
  }

  #[test]
  fn scrolls_on_the_roomier_side_when_it_fits_on_neither() {
    let placement = place(button_at(300.0), LIST, WINDOW, 900.0);
    assert_eq!(placement.side, PopoverSide::Below);
    assert_eq!(placement.max_height, "362px");
  }

  fn button_at(top: f64) -> ButtonBox {
    ButtonBox {
      top,
      right: 900.0,
      bottom: top + 30.0,
    }
  }
}
