//! The dialog that turns the selection into a link.

use leptos::html;
use leptos::prelude::*;

use crate::components::composer_editor;
use crate::i18n::use_i18n;
use crate::markdown;
use crate::view_part::view_part;

use super::text::ComposerText;

#[derive(Clone, Copy)]
pub(super) struct LinkDialog {
  text: ComposerText,
  is_open: RwSignal<bool>,
  /// What was selected when it opened.
  original: StoredValue<String>,
  label: RwSignal<String>,
  url: RwSignal<String>,
  is_invalid: RwSignal<bool>,
  url_input: NodeRef<html::Input>,
}

impl LinkDialog {
  pub(super) fn new(text: ComposerText) -> Self {
    Self {
      text,
      is_open: RwSignal::new(false),
      original: StoredValue::new(String::new()),
      label: RwSignal::new(String::new()),
      url: RwSignal::new(String::new()),
      is_invalid: RwSignal::new(false),
      url_input: NodeRef::new(),
    }
  }

  pub(super) fn open(self) {
    let Some(element) = self.text.focus() else {
      return;
    };
    self.text.save_selection(&element);
    let selected = composer_editor::selected_text();
    let maybe_url = markdown::is_allowed_link(selected.trim()).then(|| selected.trim().to_owned());
    self.original.set_value(selected.clone());
    self.label.set(if maybe_url.is_some() {
      String::new()
    } else {
      selected
    });
    self.url.set(maybe_url.unwrap_or_default());
    self.is_invalid.set(false);
    self.is_open.set(true);
    request_animation_frame(move || {
      if let Some(input) = self.url_input.try_get_untracked().flatten() {
        drop(input.focus());
      }
    });
  }

  fn save(self) {
    let url = markdown::with_scheme(self.url.get_untracked().trim());
    if !markdown::is_allowed_link(&url) {
      self.is_invalid.set(true);
      return;
    }
    self.is_open.set(false);
    let Some(element) = self.text.editor.get_untracked() else {
      return;
    };
    self.text.restore_selection(&element);
    // An unchanged label keeps the selection's own formatting.
    let label = self.label.get_untracked();
    let keeps_selection = self
      .original
      .with_value(|original| !original.is_empty() && label == *original);
    composer_editor::insert_link(&url, if keeps_selection { "" } else { &label });
    self.text.after_edit();
  }

  fn close(self) {
    self.is_open.set(false);
    if let Some(element) = self.text.editor.get_untracked() {
      self.text.restore_selection(&element);
    }
  }
}

/// `error_id` is unique per composer: a thread's and the channel's can both be open.
#[component]
pub(super) fn LinkDialogForm(dialog: LinkDialog, #[prop(into)] error_id: String) -> impl IntoView {
  let i18n = use_i18n();
  let error_id = StoredValue::new(error_id);
  view_part(move || {
    view! {
      {move || {
        dialog.is_open.get().then(|| {
          view! {
            <form
              class="link-dialog"
              novalidate
              role="dialog"
              aria-label=move || i18n.t("format-link")
              on:submit=move |ev| {
                ev.prevent_default();
                dialog.save();
              }
              on:keydown=move |ev: web_sys::KeyboardEvent| {
                if ev.key() == "Escape" {
                  ev.prevent_default();
                  dialog.close();
                }
              }
            >
              <label>
                <span>{move || i18n.t("composer-link-text")}</span>
                <input
                  type="text"
                  class="input"
                  prop:value=move || dialog.label.get()
                  on:input=move |ev| dialog.label.set(event_target_value(&ev))
                />
              </label>
              <label>
                <span>{move || i18n.t("composer-link-url")}</span>
                <input
                  type="text"
                  class="input"
                  autocomplete="url"
                  inputmode="url"
                  placeholder="https://"
                  node_ref=dialog.url_input
                  prop:value=move || dialog.url.get()
                  aria-invalid=move || dialog.is_invalid.get().then_some("true")
                  aria-describedby=move || dialog.is_invalid.get().then(|| error_id.get_value())
                  on:input=move |ev| {
                    dialog.url.set(event_target_value(&ev));
                    dialog.is_invalid.set(false);
                  }
                />
              </label>
              {move || dialog.is_invalid.get().then(|| view! { <p id=error_id.get_value() class="composer-error small" role="alert">{move || i18n.t("composer-link-invalid")}</p> })}
              <div class="link-dialog-actions">
                <button type="button" class="btn btn-small" on:click=move |_| dialog.close()>{move || i18n.t("cancel")}</button>
                <button type="submit" class="btn btn-small btn-primary">{move || i18n.t("save")}</button>
              </div>
            </form>
          }
        })
      }}
    }
  })
}
