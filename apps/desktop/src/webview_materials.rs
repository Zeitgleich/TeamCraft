//! Linux: whether the page's translucent materials blur what is behind them (#2659).
//!
//! Without a GPU's OpenGL (no render node, `LIBGL_ALWAYS_SOFTWARE`; `webview_renderer.rs`), WebKit
//! composites the page with Mesa's software rasterizer. A `backdrop-filter` blur is then drawn on
//! the CPU on every frame, and the first one compiles its shaders with LLVM on the compositor
//! thread: the album's upload pill held the window for 1.5 s on a two-core machine after a send.
//! There the page gets the class `materials-solid` on its root element, and its materials take the
//! opaque fills of reduced transparency (`790-materials-solid.css`). `TEAMCRAFT_WEBKIT_MATERIALS`
//! picks by hand: `solid` or `blur` (apps/desktop/packaging/linux/README.md, "Rendering").

use std::ffi::OsStr;

use crate::webview_renderer::{self, OpenGl, RendererInputs};

/// The user's choice of materials: `solid` or `blur`.
pub const MATERIALS_CHOICE_VARIABLE: &str = "TEAMCRAFT_WEBKIT_MATERIALS";

/// The class the page's stylesheet keys on.
const SOLID_MATERIALS_CLASS: &str = "materials-solid";

/// How the page's materials look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageMaterials {
  /// Translucent, blurring what is behind them.
  Blur,
  /// Opaque fills.
  Solid,
}

/// The script that marks the page for solid materials, or none where they blur. It runs before
/// the page's own scripts, when the root element may not exist yet.
pub fn init_script() -> Option<String> {
  let maybe_choice = std::env::var_os(MATERIALS_CHOICE_VARIABLE);
  let inputs = webview_renderer::system_inputs(None, None, None, None, None);
  match choose(maybe_choice.as_deref(), &inputs) {
    PageMaterials::Blur => None,
    PageMaterials::Solid => {
      tracing::info!(materials = "solid", gl = %inputs.gl, "page materials");
      Some(format!(
        "(function () {{ var mark = function () {{ document.documentElement.classList.add('{SOLID_MATERIALS_CLASS}'); }}; \
         if (document.documentElement) {{ mark(); }} else {{ document.addEventListener('readystatechange', mark, {{ once: true }}); }} }})();"
      ))
    },
  }
}

/// The materials for this choice and system: the user's word first, else solid on software OpenGL.
fn choose(maybe_choice: Option<&OsStr>, inputs: &RendererInputs<'_>) -> PageMaterials {
  let by_name =
    maybe_choice
      .and_then(OsStr::to_str)
      .and_then(|value| match value.trim().to_ascii_lowercase().as_str() {
        "solid" => Some(PageMaterials::Solid),
        "blur" => Some(PageMaterials::Blur),
        _ => None,
      });
  by_name.unwrap_or(match inputs.gl {
    OpenGl::Hardware => PageMaterials::Blur,
    OpenGl::Software => PageMaterials::Solid,
  })
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn software_opengl_gets_solid_materials() {
    assert_eq!(choose(None, &software()), PageMaterials::Solid);
    assert_eq!(choose(None, &RendererInputs::default()), PageMaterials::Blur);
  }

  #[test]
  fn the_user_chooses_by_name() {
    let hardware = RendererInputs::default();
    assert_eq!(choose(Some(OsStr::new("blur")), &software()), PageMaterials::Blur);
    assert_eq!(
      choose(Some(OsStr::new(" Solid ")), &hardware),
      PageMaterials::Solid
    );
    // Not a choice: the automatic one.
    assert_eq!(
      choose(Some(OsStr::new("glass")), &software()),
      PageMaterials::Solid
    );
  }

  fn software() -> RendererInputs<'static> {
    RendererInputs {
      gl: OpenGl::Software,
      ..RendererInputs::default()
    }
  }
}
