//! The search field of the file lists (issue #2513): the Files place and a conversation's Files
//! tab. What is typed goes to the core after a pause ([`use_file_search`]); the core matches it
//! against every file of the list (`teamcraft_client_api::file_search`) and answers the best first.
//! The field has a label, a clear button and a status that tells screen readers how many match.

use leptos::prelude::*;
use teamcraft_client_api::file_search::{CharRange, FileSearch, SearchWords};

use crate::clock::{local_utc_offset_minutes, now_ms};
use crate::components::icons::{Icon, IconName};
use crate::i18n::{I18n, use_i18n};
use crate::reactive::use_debounced;

/// The pause after the last key press before the list is searched.
const SEARCH_DEBOUNCE_MS: u64 = 200;
/// The i18n keys of the words the search understands, by [`SearchWords`] field.
const MONTHS_KEY: &str = "files-search-months";

/// The field: a search icon, the input and, once something is typed, a button that clears it.
#[component]
pub fn FileSearchField(
  /// The text as typed.
  text: RwSignal<String>,
  /// The input's element ID (two lists may show at once).
  id: &'static str,
) -> impl IntoView {
  let i18n = use_i18n();
  let input = NodeRef::<leptos::html::Input>::new();
  view! {
    <div class="files-search" role="search">
      <label class="visually-hidden" for=id>{move || i18n.t("files-search-label")}</label>
      <span class="files-search-icon" aria-hidden="true"><Icon name=IconName::Search /></span>
      <input
        id=id
        node_ref=input
        type="search"
        class="files-search-input"
        enterkeyhint="search"
        autocomplete="off"
        spellcheck="false"
        placeholder=move || i18n.t("files-search-placeholder")
        prop:value=move || text.get()
        on:input=move |ev| text.set(event_target_value(&ev))
        on:keydown=move |ev| {
          if ev.key() == "Escape" && !text.get_untracked().is_empty() {
            // Escape clears the field first; a second one is the view's.
            ev.stop_propagation();
            text.set(String::new());
          }
        }
      />
      <Show when=move || !text.with(String::is_empty) fallback=|| ()>
        <button
          type="button"
          class="files-search-clear"
          aria-label=move || i18n.t("files-search-clear")
          on:click=move |_| {
            text.set(String::new());
            if let Some(input) = input.get_untracked() {
              let _ = input.focus();
            }
          }
        >
          <Icon name=IconName::Close />
        </button>
      </Show>
    </div>
  }
}

/// The search the list asks the core for: `None` while nothing is typed. Follows the text once the
/// user paused typing, so a fast typist starts one search, not one per key; a newer text replaces
/// the older search before it is asked for.
pub fn use_file_search(text: RwSignal<String>) -> Memo<Option<FileSearch>> {
  let i18n = use_i18n();
  let debounced = use_debounced(text, SEARCH_DEBOUNCE_MS);
  Memo::new(move |_| {
    let text = debounced.get();
    if text.trim().is_empty() {
      return None;
    }
    // Read with the text, not on every reading of the list, so the kept answer stays valid.
    let now = now_ms();
    Some(FileSearch {
      text,
      now_ms: now,
      utc_offset_minutes: local_utc_offset_minutes(now),
      words: search_words(&i18n),
    })
  })
}

/// How many files match, for screen readers (a polite live region; the list says it to the eye).
#[component]
pub fn FileSearchStatus(
  #[prop(into)] maybe_search: Signal<Option<FileSearch>>,
  #[prop(into)] shown: Signal<usize>,
  #[prop(into)] has_more: Signal<bool>,
) -> impl IntoView {
  let i18n = use_i18n();
  view! {
    <p class="visually-hidden" role="status" aria-live="polite">
      {move || {
        maybe_search.with(Option::is_some).then(|| {
          let key = if has_more.get() { "files-search-count-more" } else { "files-search-count" };
          i18n.t_count(key, shown.get())
        })
      }}
    </p>
  }
}

/// What a search that found nothing says, with what was searched for.
#[component]
pub fn FileSearchEmpty(#[prop(into)] text: Signal<String>) -> impl IntoView {
  let i18n = use_i18n();
  // The empty state's look, with a title that names the search.
  view! {
    <div class="empty-state is-rich">
      <span class="empty-icon" aria-hidden="true"><Icon name=IconName::Search /></span>
      <p class="empty-title">{move || i18n.t_with("files-search-empty-title", &[("text", text.get().trim())])}</p>
      <p class="empty-body">{move || i18n.t("files-search-empty")}</p>
    </div>
  }
}

/// `name` with the parts a search matched marked.
pub fn highlighted_name(name: &str, matches: &[CharRange]) -> AnyView {
  if matches.is_empty() {
    return name.to_owned().into_any();
  }
  name_parts(name, matches)
    .into_iter()
    .map(|(text, is_match)| match is_match {
      true => view! { <mark class="file-name-match">{text}</mark> }.into_any(),
      false => text.into_any(),
    })
    .collect_view()
    .into_any()
}

/// The words the search understands besides names, in the user's language.
fn search_words(i18n: &I18n) -> SearchWords {
  SearchWords {
    today: i18n.t("files-search-today"),
    yesterday: i18n.t("files-search-yesterday"),
    months: i18n
      .t(MONTHS_KEY)
      .split(';')
      .map(|month| month.trim().to_owned())
      .collect(),
    image: i18n.t("files-search-kind-image"),
    video: i18n.t("files-search-kind-video"),
    audio: i18n.t("files-search-kind-audio"),
    document: i18n.t("files-search-kind-document"),
  }
}

/// `name` cut at the matched ranges (char indices): each piece with whether it matched.
fn name_parts(name: &str, matches: &[CharRange]) -> Vec<(String, bool)> {
  let mut parts: Vec<(String, bool)> = Vec::new();
  for (index, c) in name.chars().enumerate() {
    let index = u32::try_from(index).unwrap_or(u32::MAX);
    let is_match = matches.iter().any(|range| (range.0..range.1).contains(&index));
    match parts.last_mut() {
      Some((text, was_match)) if *was_match == is_match => text.push(c),
      _ => parts.push((c.to_string(), is_match)),
    }
  }
  parts
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn names_are_cut_at_the_matches() {
    let parts = name_parts("Rechnung.pdf", &[CharRange(0, 4), CharRange(9, 12)]);
    assert_eq!(
      parts,
      [
        ("Rech".to_owned(), true),
        ("nung.".to_owned(), false),
        ("pdf".to_owned(), true)
      ]
    );
    assert_eq!(name_parts("äöü", &[CharRange(1, 2)])[1], ("ö".to_owned(), true));
    // Ranges beyond the name change nothing.
    assert_eq!(name_parts("a", &[CharRange(5, 9)]), [("a".to_owned(), false)]);
  }

  #[test]
  fn every_key_exists_in_both_languages_and_months_has_twelve() {
    let keys = [
      "files-search-label",
      "files-search-placeholder",
      "files-search-clear",
      "files-search-count",
      "files-search-count-more",
      "files-search-empty-title",
      "files-search-empty",
      "files-search-today",
      "files-search-yesterday",
      "files-search-kind-image",
      "files-search-kind-video",
      "files-search-kind-audio",
      "files-search-kind-document",
      MONTHS_KEY,
    ];
    for file in [
      include_str!("../../i18n/en/files.ftl"),
      include_str!("../../i18n/de/files.ftl"),
    ] {
      for key in keys {
        assert!(file.contains(&format!("\n{key} =")), "{key}");
      }
      let months = file
        .lines()
        .find_map(|line| line.strip_prefix(&format!("{MONTHS_KEY} = ")))
        .unwrap_or_default();
      assert_eq!(months.split(';').count(), 12, "{months}");
    }
  }
}
