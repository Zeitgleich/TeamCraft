//! One row of the list.

use leptos::prelude::*;

use crate::components::message_row::MessageRow;
use crate::components::skeleton::MessageSkeleton;
use crate::feed_motion::{FeedMotion, Shown};
use crate::i18n::use_i18n;
use crate::model::{ConversationId, Message, as_chat_message};
use crate::state::use_app_state;

/// Wrapper that carries the row index for measuring and re-renders only when its own data changes.
#[component]
pub(super) fn RowSlot(
  conversation: ConversationId,
  /// Its place in the feed apart from older history that arrives ([`ChatBackend::rows_prepended`]).
  position: i64,
  prepended: Memo<usize>,
  is_chat: bool,
  motion: StoredValue<FeedMotion, LocalStorage>,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  // Invariant: the rows rendered start at index 0 or later, and `prepended` only grows.
  let index = move || (position + prepended.get() as i64).max(0) as usize;
  let has_divider = move || {
    state
      .unread_marker
      .get()
      .is_some_and(|marker| marker.conversation == conversation && marker.index == index())
  };
  // Compared by value: a row whose index moved with its message doesn't render again.
  let data = Memo::new(move |previous: Option<&Option<(Message, Option<Message>)>>| {
    let index = index();
    let start = index.saturating_sub(1);
    let mut messages = state.read(|backend| backend.messages(conversation, start, 2));
    if is_chat {
      messages.iter_mut().for_each(as_chat_message);
    }
    // Not all read yet. A row that shows its message keeps it: older rows arrived and the one before
    // it is still on its way, and a placeholder here would move what the reader looks at.
    let is_complete = if index == 0 {
      !messages.is_empty()
    } else {
      messages.len() == 2
    };
    if !is_complete {
      return previous.cloned().flatten();
    }
    // A channel switch is done once its first row shows a message; a catch-up once the
    // conversation no longer is behind the server (perf.rs).
    if crate::perf::is_pending(crate::perf::PerfOperation::ChannelSwitch) {
      crate::perf::end_pending(
        crate::perf::PerfOperation::ChannelSwitch,
        &conversation.to_string(),
        crate::perf::PerfStatus::Ok,
      );
    }
    if crate::perf::is_pending(crate::perf::PerfOperation::CatchUp)
      && !state
        .read(|backend| backend.conversation(conversation))
        .is_some_and(|conv| conv.is_catching_up)
    {
      crate::perf::end_pending(
        crate::perf::PerfOperation::CatchUp,
        &conversation.to_string(),
        crate::perf::PerfStatus::Ok,
      );
    }
    if index == 0 {
      return messages.into_iter().next().map(|message| (message, None));
    }
    let message = messages.remove(1);
    Some((message, messages.into_iter().next()))
  });
  // What this row showed last, so a re-render knows what changed (feed_motion.rs).
  let shown = StoredValue::new(None::<Shown>);
  view! {
    <div class="row" data-idx=move || index().to_string()>
      <Show when=has_divider fallback=|| ()>
        <div class="new-divider">
          <span>{move || i18n.t("new-messages")}</span>
        </div>
      </Show>
      {move || match data.get() {
        Some((message, maybe_prev)) => {
          let row_motion = motion
            .try_update_value(|motion| shown.with_value(|shown| motion.row_motion(shown.as_ref(), &message, crate::motion::now())))
            .unwrap_or_default();
          shown.set_value(Some(Shown::of(&message)));
          view! { <MessageRow message=message maybe_prev=maybe_prev motion=row_motion /> }.into_any()
        },
        // Still loading (or decrypting): a placeholder instead of a gap.
        None => view! { <MessageSkeleton /> }.into_any(),
      }}
    </div>
  }
}
