//! Parts of a view with a stack frame of their own (#2917).

use leptos::prelude::*;

/// Builds a part of a big view apart from the rest. A view is one nested type, and its value stands
/// on the stack while it is built: as one type, the composer took a third of the web client's
/// stack. Type erasure alone isn't enough, since a release build inlines the parts into their
/// parent's frame again. Numbers: docs/performance.md, "Stack".
#[inline(never)]
pub fn view_part<V: IntoAny>(build: impl FnOnce() -> V) -> AnyView {
  build().into_any()
}
