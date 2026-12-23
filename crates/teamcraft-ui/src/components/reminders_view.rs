//! "Remind me" on a message and the list of open reminders (docs/reminders.md).

use leptos::prelude::*;
use teamcraft_client_api::reminders::{
  RemindedMessageStanding, Reminder, ReminderCommand, ReminderId, ReminderRefusal, ReminderSubject,
  text_refusal, time_refusal,
};

use crate::clock::{
  format_date_time, format_local_datetime_input, next_monday_at, now_ms, parse_local_datetime, tomorrow_at,
};
use crate::components::empty_state::EmptyState;
use crate::components::icons::{Icon, IconName};
use crate::components::modal::Modal;
use crate::components::pending_button::PendingButton;
use crate::components::rich_text::RichText;
use crate::feedback::{PendingAction, reminder_refusal_key};
use crate::form_errors::{FieldError, FieldErrors, FormErrors};
use crate::i18n::{I18n, use_i18n};
use crate::model::{ConversationId, MessageId, TimestampMs};
use crate::reminders::{conversation_label, subject_text};
use crate::state::{AppState, Overlay, use_app_state};

const MS_PER_MINUTE: i64 = 60_000;
/// The morning the presets go for, as in "Send later": 08:00.
const PRESET_MINUTE_OF_DAY: u16 = 8 * 60;
const FORM_ID: &str = "remind-me-custom";
const TIME_FIELD: &str = "remind-me-at";

/// A quick time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReminderPreset {
  InTwentyMinutes,
  InOneHour,
  InThreeHours,
  TomorrowMorning,
  MondayMorning,
}

impl ReminderPreset {
  const ALL: [Self; 5] = [
    Self::InTwentyMinutes,
    Self::InOneHour,
    Self::InThreeHours,
    Self::TomorrowMorning,
    Self::MondayMorning,
  ];

  /// In server time. The short ones count from the server's clock, so a wrong local clock doesn't
  /// shift them; the mornings are what this device's calendar and time zone call that morning.
  fn due_at(self, local_now: TimestampMs, server_offset_ms: i64) -> TimestampMs {
    let in_minutes = |minutes: i64| local_now + server_offset_ms + minutes * MS_PER_MINUTE;
    match self {
      Self::InTwentyMinutes => in_minutes(20),
      Self::InOneHour => in_minutes(60),
      Self::InThreeHours => in_minutes(180),
      Self::TomorrowMorning => tomorrow_at(local_now, PRESET_MINUTE_OF_DAY),
      Self::MondayMorning => next_monday_at(local_now, PRESET_MINUTE_OF_DAY),
    }
  }

  fn label_key(self) -> &'static str {
    match self {
      Self::InTwentyMinutes => "reminder-in-20-minutes",
      Self::InOneHour => "reminder-in-1-hour",
      Self::InThreeHours => "reminder-in-3-hours",
      Self::TomorrowMorning => "reminder-tomorrow",
      Self::MondayMorning => "reminder-monday",
    }
  }
}

/// Sets, moves or deletes the reminder of a message.
#[component]
pub fn RemindMeDialog(conversation: ConversationId, message: MessageId) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let overview = Memo::new(move |_| state.read(|backend| backend.reminder_overview()));
  let maybe_current = Memo::new(move |_| {
    overview.with(|overview| {
      overview
        .reminders
        .iter()
        .find(|reminder| {
          matches!(&reminder.subject, ReminderSubject::Message(about)
            if about.conversation == conversation && about.message == message)
        })
        .map(|reminder| (reminder.id.clone(), reminder.due_at))
    })
  });
  let offset_ms = move || overview.with_untracked(|overview| overview.server_offset_ms);
  let custom_at = RwSignal::new(format_local_datetime_input(now_ms() + 60 * MS_PER_MINUTE));
  let errors = FormErrors::new();
  let pending = PendingAction::new();
  let set = move |due_at: TimestampMs| {
    pending.run_and_then(
      || {
        state.write(|backend| {
          backend.reminder_command(ReminderCommand::RemindOfMessage {
            conversation,
            message,
            due_at,
          })
        })
      },
      move || {
        close_dialog(state);
        if state.is_alive() {
          let time = format_date_time(due_at, i18n.locale().tag());
          state.show_brief_toast(i18n.t_with("reminder-set", &[("time", &time)]));
        }
      },
    );
  };
  let delete = move |id: ReminderId| {
    pending.run_and_then(
      || state.write(|backend| backend.reminder_command(ReminderCommand::Dismiss { id })),
      move || close_dialog(state),
    );
  };
  let submit = move |ev: leptos::ev::SubmitEvent| {
    ev.prevent_default();
    match checked_time(&custom_at.get_untracked(), offset_ms()) {
      Ok(due_at) => set(due_at),
      Err(refusal) => errors.refuse(FORM_ID, time_error(i18n, TIME_FIELD, Some(refusal))),
    }
  };
  view! {
    <Modal labelled_by="remind-me-title" class="modal-small">
      <form id=FORM_ID novalidate on:submit=submit>
        <header class="modal-head">
          <h2 id="remind-me-title">{move || i18n.t("action-remind")}</h2>
          <button type="button" class="icon-btn" aria-label=move || i18n.t("close") title=move || i18n.t("close") on:click=move |_| state.close_overlay()>
            <Icon name=IconName::Close />
          </button>
        </header>
        <div class="modal-body">
          {move || maybe_current.get().map(|(id, due_at)| view! {
            <div class="reminder-current">
              <Icon name=IconName::Clock />
              <span class="grow">
                {i18n.t_with("reminder-set", &[("time", &format_date_time(due_at, i18n.locale().tag()))])}
              </span>
              <button type="button" class="btn btn-small btn-quiet" prop:disabled=move || pending.is_pending() on:click=move |_| delete(id.clone())>
                {i18n.t("reminder-delete")}
              </button>
            </div>
          })}
          <ul class="reminder-presets">
            {ReminderPreset::ALL.into_iter().enumerate().map(|(index, preset)| view! {
              <li>
                <button
                  type="button"
                  class="reminder-preset"
                  data-autofocus=(index == 0).then_some("")
                  prop:disabled=move || pending.is_pending()
                  on:click=move |_| set(preset.due_at(now_ms(), offset_ms()))
                >
                  <span>{move || i18n.t(preset.label_key())}</span>
                  <time>{move || {
                    let due_at = overview.with(|overview| preset.due_at(now_ms(), overview.server_offset_ms));
                    format_date_time(due_at, i18n.locale().tag())
                  }}</time>
                </button>
              </li>
            }).collect_view()}
          </ul>
          <div class="field">
            <label for=TIME_FIELD>{move || i18n.t("reminder-custom")}</label>
            <input
              id=TIME_FIELD
              class="input"
              type="datetime-local"
              aria-invalid=errors.invalid(TIME_FIELD)
              aria-describedby=errors.described(TIME_FIELD)
              prop:value=move || custom_at.get()
              on:input=move |ev| {
                custom_at.set(event_target_value(&ev));
                let found = checked_time(&custom_at.get_untracked(), offset_ms()).err();
                errors.follow(time_error(i18n, TIME_FIELD, found));
              }
            />
            <FieldError errors=errors field=TIME_FIELD />
          </div>
        </div>
        <footer class="modal-foot">
          <span class="grow"></span>
          <button type="button" class="btn" on:click=move |_| state.close_overlay()>{move || i18n.t("cancel")}</button>
          <button
            type="submit"
            class="btn btn-primary"
            prop:disabled=move || pending.is_pending()
            aria-busy=move || pending.is_pending().then_some("true")
          >
            {move || i18n.t("reminder-set-button")}
          </button>
        </footer>
      </form>
    </Modal>
  }
}

/// The open reminders, soonest first: open what they are about, change or delete them.
#[component]
pub fn ReminderList() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let overview = Memo::new(move |_| state.read(|backend| backend.reminder_overview()));
  let offset_ms = Memo::new(move |_| overview.with(|overview| overview.server_offset_ms));
  view! {
    <ul class="page-cards">
      <For
        each=move || overview.with(|overview| overview.reminders.clone())
        key=|reminder| format!("{} {:?}", reminder.alert_key(), reminder.subject)
        let:reminder
      >
        <ReminderCard reminder=reminder offset_ms=offset_ms />
      </For>
    </ul>
    <Show when=move || overview.with(|overview| overview.reminders.is_empty()) fallback=|| ()>
      <EmptyState icon=IconName::Clock title_key="reminders-empty-title" body_key="reminders-empty" />
    </Show>
    // A due reminder is one more or less without the list changing.
    <span class="visually-hidden" role="status">
      {move || match state.due_reminders.get() {
        0 => String::new(),
        due => i18n.t_count("reminders-due-count", due as usize),
      }}
    </span>
  }
}

#[component]
fn ReminderCard(reminder: Reminder, offset_ms: Memo<i64>) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let locale = i18n.locale().tag();
  let is_editing = RwSignal::new(false);
  let deleting = PendingAction::new();
  let due_at = reminder.due_at;
  let fires_at = reminder.fires_at;
  let is_due = Memo::new(move |_| {
    // The planner's count moves when one comes due.
    state.due_reminders.track();
    fires_at <= now_ms()
  });
  let id = StoredValue::new(reminder.id.clone());
  let text = subject_text(i18n, &reminder.subject);
  let maybe_where = conversation_label(i18n, &reminder.subject);
  let (maybe_open, maybe_author, is_placeholder, maybe_note) = match reminder.subject {
    ReminderSubject::Note { text } => (None, None, false, Some(text)),
    ReminderSubject::Message(message) => (
      (message.standing != RemindedMessageStanding::NoAccess).then_some((
        message.conversation,
        message.message,
        message.maybe_thread,
      )),
      Some(message.author_name).filter(|name| !name.is_empty()),
      message.standing != RemindedMessageStanding::Available,
      None,
    ),
  };
  view! {
    <li class="page-card saved-card">
      <div class="saved-meta">
        <Icon name=IconName::Clock />
        <time class="reminder-time" class:is-due=move || is_due.get()>{format_date_time(due_at, locale)}</time>
        <Show when=move || is_due.get() fallback=|| ()>
          <span class="reminder-due-mark">{move || i18n.t("reminder-is-due")}</span>
        </Show>
        {maybe_author.map(|name| view! { <span class="saved-author" translate="no">{name}</span> })}
        {maybe_where.map(|name| view! { <span class="saved-where" translate="no">{name}</span> })}
      </div>
      <Show
        when=move || is_editing.get()
        fallback={
          let text = text.clone();
          move || {
            if is_placeholder {
              view! { <p class="saved-body muted">{text.clone()}</p> }.into_any()
            } else {
              view! { <div class="saved-body"><RichText body=text.clone() me=state.me().username /></div> }.into_any()
            }
          }
        }
      >
        <ReminderEditor
          id=id.get_value()
          due_at=due_at
          maybe_note=maybe_note.clone()
          offset_ms=offset_ms
          on_close=Callback::new(move |()| is_editing.set(false))
        />
      </Show>
      <Show when=move || !is_editing.get() fallback=|| ()>
        <div class="saved-actions">
          {maybe_open.map(|(conversation, message, maybe_thread)| view! {
            <button class="btn btn-small" on:click=move |_| state.open_message(conversation, message, maybe_thread)>
              {move || i18n.t("reminder-open")}
            </button>
          })}
          <button class="btn btn-small" on:click=move |_| is_editing.set(true)>
            {move || i18n.t("reminder-change")}
          </button>
          {move || {
            // "Done" finishes one that is due; before that it is a deletion.
            let (label_key, class) = if is_due.get() {
              ("reminder-dismiss", "btn btn-small")
            } else {
              ("reminder-delete", "btn btn-small btn-quiet")
            };
            let delete = move |_| {
              let id = id.get_value();
              deleting.run(|| state.write(|backend| backend.reminder_command(ReminderCommand::Dismiss { id })));
            };
            view! {
              <PendingButton pending=deleting class=class on_click=delete>
                {move || i18n.t(label_key)}
              </PendingButton>
            }
          }}
        </div>
      </Show>
    </li>
  }
}

/// Changes the time of a reminder and a note's text, right in its card.
#[component]
fn ReminderEditor(
  id: ReminderId,
  due_at: TimestampMs,
  maybe_note: Option<String>,
  offset_ms: Memo<i64>,
  on_close: Callback<()>,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let is_note = maybe_note.is_some();
  let text = RwSignal::new(maybe_note.unwrap_or_default());
  // Its own time, so a change of the text alone doesn't move it; one that has passed needs a new one.
  let first_at = if due_at > now_ms() + offset_ms.get_untracked() {
    due_at
  } else {
    now_ms() + 60 * MS_PER_MINUTE
  };
  let at = RwSignal::new(format_local_datetime_input(first_at));
  let errors = FormErrors::new();
  let form_id = format!("reminder-edit-{}", id.as_str());
  let text_field = format!("{form_id}-text");
  let time_field = format!("{form_id}-time");
  let validate = {
    let (text_field, time_field) = (text_field.clone(), time_field.clone());
    move || -> (FieldErrors, Option<TimestampMs>) {
      let mut found = FieldErrors::new();
      if let Some(refusal) = is_note.then(|| text_refusal(&text.get_untracked())).flatten() {
        found.push(text_field.clone(), i18n.t(reminder_refusal_key(refusal)));
      }
      match checked_time(&at.get_untracked(), offset_ms.get_untracked()) {
        Ok(due_at) => (found, Some(due_at)),
        Err(refusal) => {
          found.push(time_field.clone(), i18n.t(reminder_refusal_key(refusal)));
          (found, None)
        },
      }
    }
  };
  let saving = PendingAction::new();
  let save = {
    let (validate, form_id) = (validate.clone(), form_id.clone());
    move |_| {
      let (found, maybe_due_at) = validate();
      let Some(due_at) = maybe_due_at.filter(|_| found.is_empty()) else {
        errors.refuse(form_id.clone(), found);
        return;
      };
      let command = ReminderCommand::Change {
        id: id.clone(),
        due_at,
        maybe_text: is_note.then(|| text.get_untracked()),
      };
      // Stays open if the core refused it, with the input.
      saving.run_and_then(
        || state.write(|backend| backend.reminder_command(command)),
        move || on_close.run(()),
      );
    }
  };
  let follow = {
    let validate = validate.clone();
    move || errors.follow(validate().0)
  };
  let follow_text = follow.clone();
  view! {
    <div id=form_id class="scheduled-editor">
      {is_note.then(|| view! {
        <label for=text_field.clone()>{move || i18n.t("reminder-text")}</label>
        <textarea
          id=text_field.clone()
          class="input"
          rows="2"
          data-autofocus
          aria-invalid=errors.invalid(text_field.clone())
          aria-describedby=errors.described(text_field.clone())
          prop:value=move || text.get()
          on:input=move |ev| {
            text.set(event_target_value(&ev));
            follow_text();
          }
        ></textarea>
        <FieldError errors=errors field=text_field.clone() />
      })}
      <label for=time_field.clone()>{move || i18n.t("reminder-custom")}</label>
      <input
        id=time_field.clone()
        class="input"
        type="datetime-local"
        aria-invalid=errors.invalid(time_field.clone())
        aria-describedby=errors.described(time_field.clone())
        prop:value=move || at.get()
        on:input=move |ev| {
          at.set(event_target_value(&ev));
          follow();
        }
      />
      <FieldError errors=errors field=time_field.clone() />
      <div class="saved-actions">
        <PendingButton pending=saving class="btn btn-small btn-primary" on_click=save>
          {move || i18n.t("reminder-save")}
        </PendingButton>
        <button type="button" class="btn btn-small btn-quiet" on:click=move |_| on_close.run(())>
          {move || i18n.t("cancel")}
        </button>
      </div>
    </div>
  }
}

/// The chosen time, or why it can't be one. An empty field is no time in the future.
fn checked_time(text: &str, server_offset_ms: i64) -> Result<TimestampMs, ReminderRefusal> {
  let due_at = parse_local_datetime(text).ok_or(ReminderRefusal::NotInFuture)?;
  match time_refusal(due_at, now_ms() + server_offset_ms) {
    Some(refusal) => Err(refusal),
    None => Ok(due_at),
  }
}

fn time_error(i18n: I18n, field: &str, maybe_refusal: Option<ReminderRefusal>) -> FieldErrors {
  let mut found = FieldErrors::new();
  if let Some(refusal) = maybe_refusal {
    found.push(field.to_owned(), i18n.t(reminder_refusal_key(refusal)));
  }
  found
}

/// Closes the dialog unless another one opened meanwhile.
fn close_dialog(state: AppState) {
  if let Some(Overlay::RemindMe(..)) = state.overlay.try_get_untracked() {
    state.close_overlay();
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn short_presets_count_from_the_server_s_clock() {
    const NOW: TimestampMs = 1_800_000_000_000;
    let behind_ms = 5 * 3_600_000;
    assert_eq!(
      ReminderPreset::InOneHour.due_at(NOW - behind_ms, behind_ms),
      NOW + 3_600_000
    );
  }
}
