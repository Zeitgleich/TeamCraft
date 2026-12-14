//! The link page, `/link#<code>` (issue #2783, docs/e2ee.md §5): an app on this device that
//! isn't set up yet opens it in the browser, with the code it would otherwise show as a QR code in
//! the fragment. The signed-in web client reads that code as if it had scanned it.
//!
//! The fragment never goes to a server; the page takes it out of the address at once, before
//! anything else runs, so it is gone from the tab's back stack, a reload and the sign-in's way
//! back. The browser's global history may still keep the visited address (and sync it); the code
//! is bounded by itself there: it works once, for the relay's lifetime, and only for a device of
//! the same user (e2ee.md §5). The code waits in memory only, for the link dialog, which asks
//! before it joins the relay: nothing is approved by opening a page.

use std::cell::RefCell;

use zeroize::Zeroizing;

thread_local! {
  /// What the address carried, until the link dialog takes it.
  static PENDING: RefCell<Option<PageCode>> = const { RefCell::new(None) };
}

/// What the link page's fragment carried. No `Debug`: the code holds the relay's key.
// Only the browser reads an address; native builds (checks and tests) never make one.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub enum PageCode {
  /// A new device's code, checked.
  Code(Zeroizing<String>),
  /// Not a code this device may take, as a failure's wire text (`ActionFailure::from_wire`).
  Refused(String),
}

/// At the page's start: when this is the link page, takes the code out of the address and keeps
/// it for the link dialog. Returns whether it was the link page.
#[cfg(target_arch = "wasm32")]
pub fn take_from_location() -> bool {
  use teamcraft_core::LinkOffer;

  let Some(window) = web_sys::window() else {
    return false;
  };
  let location = window.location();
  if !location
    .pathname()
    .is_ok_and(|path| LinkOffer::is_link_page(&path))
  {
    return false;
  }
  let fragment = Zeroizing::new(location.hash().unwrap_or_default());
  // Out of the address bar and the tab's history entry before anything else can read it.
  if let Ok(history) = window.history()
    && history
      .replace_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some("/"))
      .is_err()
  {
    tracing::warn!("could not take the link code out of the address");
  }
  let code = match LinkOffer::from_page_fragment(&fragment) {
    Ok(offer) => PageCode::Code(Zeroizing::new(offer.to_code())),
    // Never the fragment itself in a log (security.md).
    Err(error) => {
      tracing::info!("the link page carried no usable code");
      PageCode::Refused(error.to_failure().to_wire())
    },
  };
  PENDING.with(|pending| *pending.borrow_mut() = Some(code));
  true
}

/// Whether a code from the link page waits for the link dialog.
pub fn is_pending() -> bool {
  PENDING.with(|pending| pending.borrow().is_some())
}

/// The code from the link page, once: the dialog that takes it is the only one that sees it.
pub fn take_pending() -> Option<PageCode> {
  PENDING.with(|pending| pending.borrow_mut().take())
}
