//! Dragging an attachment out of the desktop app into a file manager or another app (#208). The
//! page only notices the drag: the shell makes a decrypted copy and starts the system's own drag with
//! it (apps/desktop/src/drag_out.rs). The browser keeps its own behaviour.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use leptos::ev;
use leptos::prelude::*;
use teamcraft_client_api::actions::FileInfo;

use crate::areas;
use crate::auth::tauri;
use crate::i18n::I18n;
use crate::model::{ConversationId, MessageId};
use crate::state::AppState;

/// A preparation shorter than this ends without a word when the user let go meanwhile: it was a
/// slip, or they changed their mind.
const TOLD_AFTER_MS: f64 = 1_000.0;

thread_local! {
  /// Files being prepared; dragging one again meanwhile changes nothing.
  static PREPARING: RefCell<HashSet<(MessageId, String)>> = RefCell::default();
}

/// The drag of one attachment, on the element that stands for it.
#[derive(Clone, Copy)]
pub struct FileDrag {
  /// `None`: it can't be dragged (the browser, a file that isn't on the server yet).
  maybe_file: StoredValue<Option<DraggedFile>>,
  state: AppState,
  i18n: I18n,
}

#[derive(Clone)]
pub struct DraggedFile {
  conversation: ConversationId,
  message: MessageId,
  file_id: String,
  name: String,
}

impl FileDrag {
  pub fn new(state: AppState, i18n: I18n, file: &FileInfo) -> Self {
    let can_drag = tauri::is_available() && file.file_id.parse::<u64>().is_ok();
    Self {
      maybe_file: StoredValue::new(can_drag.then(|| DraggedFile {
        conversation: file.conversation,
        message: file.message,
        file_id: file.file_id.clone(),
        name: file.file_name.clone(),
      })),
      state,
      i18n,
    }
  }

  /// The element's `draggable` attribute.
  pub fn draggable(self) -> Option<&'static str> {
    self
      .maybe_file
      .with_value(|maybe_file| maybe_file.as_ref().map(|_| "true"))
  }

  /// The element's `dragstart`: the shell's drag instead of the webview's.
  pub fn start(self, ev: &web_sys::DragEvent) {
    let Some(file) = self.maybe_file.get_value() else {
      return;
    };
    ev.prevent_default();
    let Self { state, i18n, .. } = self;
    leptos::task::spawn_local(async move {
      if let Err(error) = areas::drag_file_out(state, i18n, file).await {
        state.show_error(i18n.t("file-drag-failed"), error.to_string());
      }
    });
  }
}

/// Has the shell prepare `file` and, while the button is still held, drag it.
pub fn drag(state: AppState, i18n: I18n, file: DraggedFile) {
  let key = (file.message, file.file_id.clone());
  if !PREPARING.with_borrow_mut(|preparing| preparing.insert(key.clone())) {
    return;
  }
  let is_held = Rc::new(Cell::new(true));
  let released = is_held.clone();
  let on_release = window_event_listener(ev::pointerup, move |_| released.set(false));
  leptos::task::spawn_local(async move {
    let started_ms = js_sys::Date::now();
    let outcome = prepare_and_start(&file, &is_held).await;
    on_release.remove();
    PREPARING.with_borrow_mut(|preparing| preparing.remove(&key));
    match outcome {
      Ok(true) => {},
      Ok(false) if js_sys::Date::now() - started_ms < TOLD_AFTER_MS => {},
      // A large file took longer than the user held it: its copy waits for a second try.
      Ok(false) => state.show_brief_toast(i18n.t_with("file-drag-ready", &[("name", &file.name)])),
      Err(error) => {
        tracing::warn!(%error, "a file could not be dragged out");
        state.show_error(i18n.t("file-drag-failed"), error);
      },
    }
  });
}

/// Whether the system's drag started; `false` when the user let go before the copy was there.
async fn prepare_and_start(file: &DraggedFile, is_held: &Cell<bool>) -> Result<bool, String> {
  let args = serde_json::json!({
    "conversation": file.conversation,
    "message": file.message,
    "file_id": file.file_id,
  });
  let id: u32 = tauri::call("file_drag_prepare", &args).await?;
  // async-ok: a plain cell, not a signal.
  if !is_held.get() {
    return Ok(false);
  }
  tauri::call("file_drag_start", &serde_json::json!({ "id": id })).await
}
