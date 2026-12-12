//! Linux: whether the page uses its simpler motion (#1047).
//!
//! WebKitGTK on an Intel GPU under Wayland shows one wrong frame, a dark flash, when an animation
//! ends that fades or slides a large part of the window: the main column that cross-fades on every
//! switch to another chat, and the side panel that fades in while it slides. Recording the window
//! frame by frame showed it with the GPU-buffer and the shared-memory renderer alike, every time
//! the animation ended, and not once with those two animations removed. A slide that moves only
//! (no fade) ends without the flash.
//!
//! So on that system the page gets the class `motion-simple` on its root element: no fade of the
//! main column, and the side panel slides without fading (`680-motion.css`). Everything else moves
//! as before. `TEAMCRAFT_WEBKIT_MOTION` picks by hand: `simple` or `full`
//! (apps/desktop/packaging/linux/README.md, "Rendering").

use std::ffi::OsStr;

use crate::webview_renderer::{self, RendererInputs};

/// The user's choice of motion: `simple` or `full`.
pub const MOTION_CHOICE_VARIABLE: &str = "TEAMCRAFT_WEBKIT_MOTION";

/// The class the page's stylesheet keys on.
const SIMPLE_MOTION_CLASS: &str = "motion-simple";

/// How much the page moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageMotion {
  Full,
  Simple,
}

/// The script that marks the page for simple motion, or none for full motion. It runs before the
/// page's own scripts, when the root element may not exist yet.
pub fn init_script() -> Option<String> {
  let maybe_choice = std::env::var_os(MOTION_CHOICE_VARIABLE);
  let inputs = webview_renderer::system_inputs(None, None, None, None, None);
  match choose(maybe_choice.as_deref(), &inputs) {
    PageMotion::Full => None,
    PageMotion::Simple => {
      tracing::info!(motion = "simple", "page motion");
      Some(format!(
        "(function () {{ var mark = function () {{ document.documentElement.classList.add('{SIMPLE_MOTION_CLASS}'); }}; \
         if (document.documentElement) {{ mark(); }} else {{ document.addEventListener('readystatechange', mark, {{ once: true }}); }} }})();"
      ))
    },
  }
}

/// The motion for this choice and system: the user's word first, else simple on Intel under Wayland.
fn choose(maybe_choice: Option<&OsStr>, inputs: &RendererInputs<'_>) -> PageMotion {
  let by_name =
    maybe_choice
      .and_then(OsStr::to_str)
      .and_then(|value| match value.trim().to_ascii_lowercase().as_str() {
        "simple" => Some(PageMotion::Simple),
        "full" => Some(PageMotion::Full),
        _ => None,
      });
  by_name.unwrap_or(if inputs.is_intel_wayland() {
    PageMotion::Simple
  } else {
    PageMotion::Full
  })
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::webview_renderer::{Gpu, Session};

  #[test]
  fn intel_on_wayland_gets_simple_motion() {
    assert_eq!(
      choose(None, &system("0x8086", Session::Wayland)),
      PageMotion::Simple
    );
  }

  #[test]
  fn other_systems_keep_full_motion() {
    assert_eq!(
      choose(None, &system("0x1002", Session::Wayland)),
      PageMotion::Full
    );
    assert_eq!(choose(None, &system("0x8086", Session::X11)), PageMotion::Full);
    assert_eq!(choose(None, &RendererInputs::default()), PageMotion::Full);
  }

  #[test]
  fn the_user_chooses_by_name() {
    let intel = system("0x8086", Session::Wayland);
    let amd = system("0x1002", Session::Wayland);
    assert_eq!(choose(Some(OsStr::new("full")), &intel), PageMotion::Full);
    assert_eq!(choose(Some(OsStr::new(" Simple ")), &amd), PageMotion::Simple);
    // Not a choice: the automatic one.
    assert_eq!(choose(Some(OsStr::new("fast")), &intel), PageMotion::Simple);
  }

  fn system(vendor: &str, session: Session) -> RendererInputs<'static> {
    RendererInputs {
      session,
      maybe_gpu: Some(Gpu {
        vendor: vendor.to_owned(),
        driver: "i915".to_owned(),
      }),
      ..RendererInputs::default()
    }
  }
}
