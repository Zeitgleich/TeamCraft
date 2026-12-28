//! The raw text of a failure nobody could word, folded away under "Technical details" for whoever
//! helps: the message above it says in plain words what happened.

use leptos::prelude::*;

use crate::i18n::use_i18n;

#[component]
pub fn TechnicalDetails(text: String) -> impl IntoView {
  let i18n = use_i18n();
  view! {
    <details class="auth-details">
      <summary>{move || i18n.t("login-details")}</summary>
      <p class="mono" translate="no">{text}</p>
    </details>
  }
}
