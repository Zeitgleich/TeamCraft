//! The line above the input that answers a command or says why something didn't go out.

use leptos::html;
use leptos::prelude::*;
use wasm_bindgen::JsCast;

use crate::components::composer_commands::{self, Notice, NoticeEvent};
use crate::components::icons::{Icon, IconName};
use crate::i18n::use_i18n;
use crate::model::ConversationId;
use crate::slash;
use crate::state::use_app_state;
use crate::view_part::view_part;

/// What the composer says to the user, until the next send, edit or press elsewhere.
#[derive(Clone, Copy)]
pub(super) struct ComposerNotice {
  shown: RwSignal<Option<Notice>>,
}

impl ComposerNotice {
  pub(super) fn new() -> Self {
    Self {
      shown: RwSignal::new(None),
    }
  }

  pub(super) fn show(self, notice: Notice) {
    self.shown.set(Some(notice));
  }

  pub(super) fn say(self, text: String) {
    self.show(Notice::Text(text));
  }

  pub(super) fn clear(self) {
    self.shown.set(None);
  }

  /// Takes the notice away if it is one that `event` closes.
  pub(super) fn close(self, event: NoticeEvent) {
    if self
      .shown
      .with_untracked(|shown| shown.as_ref().is_some_and(|shown| shown.closes_on(event)))
    {
      self.shown.set(None);
    }
  }

  pub(super) fn is_shown_untracked(self) -> bool {
    self.shown.with_untracked(Option::is_some)
  }

  pub(super) fn is_help_untracked(self) -> bool {
    self
      .shown
      .with_untracked(|shown| matches!(shown, Some(Notice::Help)))
  }

  /// A press outside the composer closes its notice. The listener goes with the composer: a late
  /// event must not reach its disposed signals.
  pub(super) fn close_on_outside_press(self, root: NodeRef<html::Div>) {
    let outside_listener = window_event_listener(leptos::ev::pointerdown, move |ev| {
      let is_inside = root.try_get_untracked().flatten().is_some_and(|root| {
        ev.target()
          .and_then(|target| target.dyn_into::<web_sys::Node>().ok())
          .is_some_and(|node| root.contains(Some(&node)))
      });
      if !is_inside && self.shown.try_with_untracked(Option::is_some).unwrap_or(false) {
        self.close(NoticeEvent::PointerOutside);
      }
    });
    on_cleanup(move || outside_listener.remove());
  }
}

#[component]
pub(super) fn NoticeText(notice: ComposerNotice, conversation: ConversationId) -> impl IntoView {
  let i18n = use_i18n();
  let state = use_app_state();
  view_part(move || {
    view! {
      {move || {
        notice.shown.get().map(|shown| match shown {
          Notice::Text(message) => view! { <p class="composer-notice" role="status">{message}</p> }.into_any(),
          Notice::Help => view! {
            <div class="composer-notice composer-help" role="status">
              <div class="composer-help-head">
                <p>{move || i18n.t("slash-help-title")}</p>
                <button
                  type="button"
                  class="icon-btn icon-btn-small"
                  aria-label=move || i18n.t("close") title=move || i18n.t("close")
                  on:mousedown=|ev| ev.prevent_default()
                  on:click=move |_| notice.close(NoticeEvent::CloseButton)
                >
                  <Icon name=IconName::Close />
                </button>
              </div>
              <ul>
                {slash::commands(composer_commands::context(state, conversation))
                  .map(|(name, usage)| view! { <li><code>{format!("/{name} {usage}").trim_end().to_owned()}</code></li> })
                  .collect_view()}
              </ul>
            </div>
          }
          .into_any(),
        })
      }}
    }
  })
}
