//! The details card of a calendar entry (docs/calendar.md §10.1): shown beside an event while the
//! pointer rests on it, or while it has the keyboard's focus, so a short event in a full week shows
//! its whole title, time, place, calendar, invitation and description without opening the editor.
//!
//! One card for the whole area, positioned next to the entry it describes and turned to the other
//! side at the edge of the window. It is a pointer convenience: everything in it is also in the
//! entry's accessible label and in the editor, so it stays out of the accessibility tree.

use std::time::Duration;

use leptos::leptos_dom::helpers::{TimeoutHandle, set_timeout_with_handle};
use leptos::prelude::*;
use teamcraft_client_api::calendar::screen::can_join;
use teamcraft_client_api::calendar::view::{EntryKindView, MeetingAnswer, OccurrenceView};
use wasm_bindgen::JsCast;

use crate::clock::{CalendarLabel, format_calendar, format_time};
use crate::components::calendar_view::{CalendarCtx, marks, occurrence_title, occurrence_when};
use crate::components::icons::{Icon, IconName};
use crate::i18n::use_i18n;
use crate::state::use_app_state;

/// How long the pointer rests on an entry before its card shows; a card already open moves on to
/// the next entry at once.
const SHOW_DELAY: Duration = Duration::from_millis(450);
/// How long the card stays after the pointer left, so it can move into the card.
const HIDE_DELAY: Duration = Duration::from_millis(150);
/// The card's width (as in the stylesheet) and its distance from the entry and the window's edge.
const CARD_WIDTH_PX: f64 = 320.0;
const GAP_PX: f64 = 8.0;
/// Below this share of the window's height the card hangs from the entry's bottom upwards.
const LOWER_PART: f64 = 0.55;
/// The description is cut to this many characters (the stylesheet clamps it to a few lines too).
const DESCRIPTION_CHARS: usize = 280;

/// The card's state: what it shows and where, and its pending timer.
#[derive(Clone, Copy)]
pub struct PeekState {
  shown: RwSignal<Option<Peek>>,
  timer: StoredValue<Option<TimeoutHandle>>,
}

/// An entry and where on the screen it is.
#[derive(Clone, Debug, PartialEq)]
struct Peek {
  occurrence: OccurrenceView,
  place: Place,
}

/// The card's position, in CSS pixels of the window.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
  left: f64,
  /// From the top of the window, or (in its lower part) from the bottom.
  vertical: Vertical,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Vertical {
  Top(f64),
  Bottom(f64),
}

impl PeekState {
  pub fn new() -> Self {
    Self {
      shown: RwSignal::new(None),
      timer: StoredValue::new(None),
    }
  }

  /// The pointer came onto an entry (a mouse or pen, not a finger: a tap opens the entry).
  pub fn pointer_enter(self, ev: &web_sys::PointerEvent, occurrence: &OccurrenceView) {
    if ev.pointer_type() == "touch" || ev.buttons() != 0 {
      return;
    }
    if let Some(element) = ev
      .current_target()
      .and_then(|target| target.dyn_into::<web_sys::Element>().ok())
    {
      self.show_soon(&element, occurrence);
    }
  }

  /// An entry got the keyboard's focus (not a click's).
  pub fn focus(self, ev: &web_sys::FocusEvent, occurrence: &OccurrenceView) {
    let Some(element) = ev
      .target()
      .and_then(|target| target.dyn_into::<web_sys::Element>().ok())
    else {
      return;
    };
    if element.matches(":focus-visible").unwrap_or(false) {
      self.show_soon(&element, occurrence);
    }
  }

  /// The pointer or the focus left an entry or the card.
  pub fn leave(self) {
    self.clear_timer();
    if self.shown.with_untracked(Option::is_none) {
      return;
    }
    self.start_timer(HIDE_DELAY, move || {
      let _ = self.shown.try_set(None);
    });
  }

  /// Gone at once: a press, a drag, scrolling, Escape, the editor opening.
  pub fn hide(self) {
    self.clear_timer();
    if self.shown.with_untracked(Option::is_some) {
      self.shown.set(None);
    }
  }

  fn show_soon(self, element: &web_sys::Element, occurrence: &OccurrenceView) {
    self.clear_timer();
    let peek = Peek {
      occurrence: occurrence.clone(),
      place: place_beside(&element.get_bounding_client_rect()),
    };
    if self.shown.with_untracked(Option::is_some) {
      self.shown.set(Some(peek));
      return;
    }
    self.start_timer(SHOW_DELAY, move || {
      let _ = self.shown.try_set(Some(peek));
    });
  }

  /// The pointer is on the card: it stays.
  fn keep(self) {
    self.clear_timer();
  }

  fn start_timer(self, delay: Duration, run: impl FnOnce() + 'static) {
    // A timer that can't be set leaves the card as it is; the next pointer move tries again.
    if let Ok(handle) = set_timeout_with_handle(run, delay) {
      let _ = self.timer.try_set_value(Some(handle));
    }
  }

  fn clear_timer(self) {
    if let Some(handle) = self.timer.try_update_value(Option::take).flatten() {
      handle.clear();
    }
  }
}

impl Default for PeekState {
  fn default() -> Self {
    Self::new()
  }
}

/// The card of the area, drawn once in its root.
#[component]
pub fn PeekCard() -> impl IntoView {
  let ctx = expect_context::<CalendarCtx>();
  let peek = ctx.peek;
  let escape = window_event_listener(leptos::ev::keydown, move |ev| {
    if ev.key() == "Escape" {
      peek.hide();
    }
  });
  on_cleanup(move || escape.remove());
  move || peek.shown.get().map(|shown| view! { <PeekBody shown=shown /> })
}

#[component]
fn PeekBody(shown: Peek) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let peek = ctx.peek;
  let Peek { occurrence, place } = shown;
  let entry = occurrence.entry.clone();
  // The description is in the entry's details, read (and fetched, when not here yet) for the card.
  let description = Memo::new(move |_| {
    state
      .read(|backend| backend.calendar_entry(&entry))
      .and_then(|details| details.draft.maybe_description)
      .map(|text| shorten(text.trim(), DESCRIPTION_CHARS))
      .filter(|text| !text.is_empty())
  });
  let title = occurrence_title(i18n, &occurrence);
  // The day on the first line, the times below it; an entry over several days says both days.
  let locale = i18n.locale().tag();
  let (when_day, when_time) = if occurrence.is_all_day {
    (occurrence_when(i18n, &occurrence), None)
  } else {
    (
      format_calendar(occurrence.starts_at_ms, CalendarLabel::FullDay, locale),
      Some(format!(
        "{} – {}",
        format_time(occurrence.starts_at_ms, locale),
        format_time(occurrence.ends_at_ms, locale)
      )),
    )
  };
  let calendar = ctx.calendar_label(state, i18n, occurrence.entry.calendar_id);
  let maybe_organizer = occurrence
    .maybe_invitation
    .as_ref()
    .filter(|invitation| !invitation.is_organizer)
    .and_then(|invitation| state.read(|backend| backend.user(invitation.organizer)))
    .map(|user| user.display_name);
  let maybe_answer = occurrence
    .maybe_invitation
    .as_ref()
    .filter(|invitation| !invitation.is_organizer)
    .map(|invitation| answer_key(invitation.answer));
  let maybe_task = (occurrence.kind == EntryKindView::Task).then_some(if occurrence.is_done {
    "calendar-peek-task-done"
  } else {
    "calendar-peek-task-open"
  });
  let entry_marks = marks(&occurrence);
  let (starts, ends) = (occurrence.starts_at_ms, occurrence.ends_at_ms);
  let maybe_meeting = occurrence.maybe_meeting_id;
  let opened = occurrence.clone();
  let (top, bottom) = match place.vertical {
    Vertical::Top(top) => (format!("{top}px"), "auto".to_owned()),
    Vertical::Bottom(bottom) => ("auto".to_owned(), format!("{bottom}px")),
  };
  view! {
    <div
      class="cal-peek"
      class:is-cancelled=occurrence.is_cancelled
      aria-hidden="true"
      style:--cal-color=ctx.color_of(&occurrence)
      style:left=format!("{}px", place.left)
      style:top=top
      style:bottom=bottom
      on:pointerenter=move |_| peek.keep()
      on:pointerleave=move |_| peek.leave()
    >
      <h3 class="cal-peek-title">{title}</h3>
      <p class="cal-peek-line">
        <Icon name=IconName::Clock />
        <span class="cal-peek-when">
          <span>{when_day}</span>
          {when_time.map(|time| view! { <span class="cal-peek-time">{time}</span> })}
        </span>
      </p>
      {occurrence.is_recurring.then(|| view! {
        <p class="cal-peek-line"><Icon name=IconName::Repeat /><span>{move || i18n.t("calendar-peek-recurring")}</span></p>
      })}
      {occurrence.maybe_location.clone().filter(|place| !place.trim().is_empty()).map(|place| view! {
        <p class="cal-peek-line"><Icon name=IconName::Pin /><span>{place}</span></p>
      })}
      {(!calendar.is_empty()).then(|| view! {
        <p class="cal-peek-line"><span class="cal-dot" aria-hidden="true"></span><span>{calendar}</span></p>
      })}
      {maybe_organizer.map(|name| view! {
        <p class="cal-peek-line">
          <Icon name=IconName::User />
          <span>{move || i18n.t_with("calendar-invitation-organizer", &[("name", &name)])}</span>
        </p>
      })}
      {maybe_answer.map(|key| view! {
        <p class="cal-peek-line"><Icon name=IconName::Help /><span>{move || i18n.t(key)}</span></p>
      })}
      {maybe_task.map(|key| view! {
        <p class="cal-peek-line"><Icon name=IconName::Check /><span>{move || i18n.t(key)}</span></p>
      })}
      {entry_marks
        .into_iter()
        .filter(|mark| !matches!(mark, crate::components::calendar_view::EntryMark::Unanswered))
        .map(|mark| view! {
          <p class="cal-peek-line cal-peek-mark"><Icon name=mark.icon() /><span>{move || i18n.t(mark.label_key())}</span></p>
        })
        .collect_view()}
      {move || description.get().map(|text| view! { <p class="cal-peek-description">{text}</p> })}
      <div class="cal-peek-actions">
        {move || maybe_meeting.filter(|_| can_join(starts, ends, ctx.now.get())).map(|meeting| view! {
          <button type="button" class="btn btn-small btn-primary" tabindex="-1" on:click=move |_| ctx.join_meeting(state, i18n, meeting)>
            <Icon name=IconName::Video />
            <span>{move || i18n.t("meetings-join")}</span>
          </button>
        })}
        <button type="button" class="btn btn-small" tabindex="-1" on:click=move |_| ctx.open_occurrence(state, &opened)>
          <span>{move || i18n.t("calendar-open")}</span>
        </button>
      </div>
    </div>
  }
}

/// Beside the entry, on its right where the window has room, else on its left; at the entry's
/// top, or in the window's lower part hanging from its bottom, so the card stays on screen.
fn place_beside(rect: &web_sys::DomRect) -> Place {
  let (width, height) = window_size();
  let card = CARD_WIDTH_PX.min(width - 2.0 * GAP_PX);
  let right_side = rect.right() + GAP_PX;
  let left_side = rect.left() - GAP_PX - card;
  let left = if right_side + card <= width - GAP_PX {
    right_side
  } else if left_side >= GAP_PX {
    left_side
  } else {
    (width - card - GAP_PX).max(GAP_PX)
  };
  let vertical = if rect.top() > height * LOWER_PART {
    Vertical::Bottom((height - rect.bottom()).max(GAP_PX))
  } else {
    Vertical::Top(rect.top().max(GAP_PX))
  };
  Place { left, vertical }
}

fn window_size() -> (f64, f64) {
  let window = window();
  let size =
    |value: Result<wasm_bindgen::JsValue, _>| value.ok().and_then(|value| value.as_f64()).unwrap_or(0.0);
  (size(window.inner_width()), size(window.inner_height()))
}

fn answer_key(answer: MeetingAnswer) -> &'static str {
  match answer {
    MeetingAnswer::NeedsAction => "calendar-peek-answer-none",
    MeetingAnswer::Accepted => "calendar-peek-answer-accepted",
    MeetingAnswer::Tentative => "calendar-peek-answer-tentative",
    MeetingAnswer::Declined => "calendar-peek-answer-declined",
  }
}

/// The first characters of a text, cut at a word, with an ellipsis when cut.
fn shorten(text: &str, max_chars: usize) -> String {
  if text.chars().count() <= max_chars {
    return text.to_owned();
  }
  let cut: String = text.chars().take(max_chars).collect();
  let at_word = cut
    .rfind(char::is_whitespace)
    .map_or(cut.as_str(), |index| &cut[..index]);
  format!("{}…", at_word.trim_end())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn shorten_keeps_short_text() {
    assert_eq!(shorten("Agenda", 10), "Agenda");
  }

  #[test]
  fn shorten_cuts_at_a_word() {
    assert_eq!(shorten("one two three four", 10), "one two…");
  }

  #[test]
  fn shorten_cuts_one_long_word() {
    assert_eq!(shorten("abcdefghijkl", 5), "abcde…");
  }
}
