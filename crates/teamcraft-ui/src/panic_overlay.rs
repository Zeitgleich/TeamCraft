//! What the user sees after a panic (issue #322). The wasm instance is dead once the panic hook
//! returns (`RuntimeError: unreachable`): no event handler of the app runs again. So the hook builds
//! a plain DOM overlay over everything that only offers a reload, through a link that works without
//! any code of the app (and without inline script, which the CSP forbids). The desktop webview
//! reloads the same way.

use std::cell::Cell;
use std::panic::PanicHookInfo;

use crate::i18n::{Locale, translate};

/// Longest panic message copied into the details; the rest is cut.
const MAX_MESSAGE_CHARS: usize = 500;

thread_local! {
  static IS_SHOWN: Cell<bool> = const { Cell::new(false) };
}

/// Logs panics to the console (as before) and shows the overlay.
pub fn install() {
  std::panic::set_hook(Box::new(|info| {
    console_error_panic_hook::hook(info);
    #[cfg(target_arch = "wasm32")]
    crate::crash_reports::capture_panic(info);
    // Nothing of the page ends its core's worker any more, not even when the reload link puts the
    // page into the back/forward cache (#2407).
    #[cfg(target_arch = "wasm32")]
    crate::core_worker::end_after_panic();
    show(info);
  }));
}

/// Demo builds only: `?panic` in the address panics a second after start, to look at the overlay.
#[cfg(feature = "demo")]
pub fn panic_on_request() {
  let is_requested = web_sys::window()
    .and_then(|window| window.location().search().ok())
    .is_some_and(|search| search.contains("panic"));
  if is_requested {
    leptos::prelude::set_timeout(
      || panic!("panic requested with ?panic (demo build)"),
      std::time::Duration::from_secs(1),
    );
  }
}

fn show(info: &PanicHookInfo<'_>) {
  if IS_SHOWN.with(|shown| shown.replace(true)) {
    return;
  }
  let Some(document) = web_sys::window().and_then(|window| window.document()) else {
    return;
  };
  let locale = document
    .document_element()
    .and_then(|root| root.get_attribute("lang"))
    .and_then(|tag| Locale::from_tag(&tag))
    .unwrap_or(Locale::En);
  crate::startup::remove_loading_screen();
  // Errors building the overlay are ignored: there is nothing left to report them to.
  let _ = build(&document, locale, &details(info), &reload_href());
}

fn build(document: &web_sys::Document, locale: Locale, details: &str, reload_href: &str) -> Option<()> {
  let text = |key| translate(locale, key, None);
  let element = |tag: &str, class: &str| {
    let element = document.create_element(tag).ok()?;
    element.set_class_name(class);
    Some(element)
  };
  let overlay = element("div", "panic-overlay")?;
  overlay.set_attribute("role", "alertdialog").ok()?;
  overlay.set_attribute("aria-modal", "true").ok()?;
  overlay.set_attribute("aria-labelledby", "panic-title").ok()?;
  let card = element("div", "panic-card")?;
  let title = element("h2", "")?;
  title.set_id("panic-title");
  title.set_text_content(Some(&text("panic-title")));
  let body = element("p", "")?;
  body.set_text_content(Some(&text("panic-body")));
  let reload = element("a", "panic-reload")?;
  reload.set_attribute("href", reload_href).ok()?;
  reload.set_text_content(Some(&text("panic-reload")));
  let label = element("label", "small")?;
  label.set_attribute("for", "panic-details").ok()?;
  label.set_text_content(Some(&text("panic-details-label")));
  let area = element("textarea", "panic-details input")?;
  area.set_id("panic-details");
  area.set_attribute("readonly", "").ok()?;
  area.set_attribute("translate", "no").ok()?;
  area.set_text_content(Some(details));
  for child in [&title, &body, &reload, &label, &area] {
    card.append_child(child).ok()?;
  }
  overlay.append_child(&card).ok()?;
  document.body()?.append_child(&overlay).ok()?;
  // Focus is trapped by the overlay covering everything; put it on the one thing to do.
  if let Some(link) = wasm_bindgen::JsCast::dyn_ref::<web_sys::HtmlElement>(&reload) {
    let _ = link.focus();
  }
  Some(())
}

/// Version, place and message of the panic. Panic messages come from the code (assertions, the
/// reactive runtime), not from user data; they are cut to a bound all the same.
fn details(info: &PanicHookInfo<'_>) -> String {
  let message = info
    .payload()
    .downcast_ref::<&str>()
    .map(|text| (*text).to_owned())
    .or_else(|| info.payload().downcast_ref::<String>().cloned())
    .unwrap_or_default();
  let message: String = message.chars().take(MAX_MESSAGE_CHARS).collect();
  let location = info
    .location()
    .map(|location| format!("{}:{}:{}", location.file(), location.line(), location.column()))
    .unwrap_or_default();
  format!("TeamCraft {}\n{location}\n{message}", env!("CARGO_PKG_VERSION"))
}

/// The current page, loaded anew. Following a link to the same URL with a fragment would only
/// scroll, not reload, so a page with a fragment (a meeting guest's address carries the key that
/// brings them back) gets a query that differs by an empty part. The desktop webview starts over at
/// its root, the one page its asset protocol is sure to serve.
fn reload_href() -> String {
  if crate::auth::tauri::is_available() {
    return "/".to_owned();
  }
  web_sys::window()
    .map(|window| window.location())
    .and_then(|location| {
      Some(reload_target(
        &location.pathname().ok()?,
        &location.search().ok()?,
        &location.hash().ok()?,
      ))
    })
    .unwrap_or_else(|| "/".to_owned())
}

fn reload_target(path: &str, search: &str, hash: &str) -> String {
  if hash.is_empty() {
    return format!("{path}{search}");
  }
  let search = if search.is_empty() {
    "?".to_owned()
  } else {
    format!("{search}&")
  };
  format!("{path}{search}{hash}")
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn reload_target_differs_from_the_page_and_keeps_the_fragment() {
    assert_eq!(reload_target("/threads", "", ""), "/threads");
    assert_eq!(reload_target("/meeting/x", "", "#r=k&v=f"), "/meeting/x?#r=k&v=f");
    assert_eq!(reload_target("/meeting/x", "?a=1", "#r=k"), "/meeting/x?a=1&#r=k");
  }
}
