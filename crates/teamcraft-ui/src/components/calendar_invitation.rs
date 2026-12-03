//! A meeting the user is invited to, in the calendar (docs/calendar.md §6.1, §6.2): what it is,
//! who organizes it, that it isn't end-to-end encrypted, and Accept / Maybe / Decline (the core
//! answers the server and keeps an accepted meeting as an entry), Join while it runs.

use leptos::prelude::*;
use teamcraft_client_api::calendar::screen::can_join;
use teamcraft_client_api::calendar::view::{CalendarCommand, MeetingAnswer, OccurrenceView};

use crate::clock::{CalendarLabel, format_calendar, format_time};
use crate::components::calendar_view::{CalendarCtx, join_meeting_by_id, occurrence_title};
use crate::components::icons::{Icon, IconName};
use crate::components::modal::Modal;
use crate::feedback::PendingAction;
use crate::i18n::use_i18n;
use crate::state::use_app_state;

#[component]
pub fn InvitationDialog(occurrence: OccurrenceView) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let pending = PendingAction::new();
  let Some(invitation) = occurrence.maybe_invitation.clone() else {
    return ().into_any();
  };
  let locale = i18n.locale().tag();
  let when = i18n.t_with(
    "calendar-when",
    &[
      (
        "day",
        &format_calendar(occurrence.starts_at_ms, CalendarLabel::FullDay, locale),
      ),
      ("start", &format_time(occurrence.starts_at_ms, locale)),
      ("end", &format_time(occurrence.ends_at_ms, locale)),
    ],
  );
  let organizer = state
    .read(|backend| backend.user(invitation.organizer))
    .map(|user| user.display_name)
    .unwrap_or_default();
  let maybe_space = invitation.maybe_space.and_then(|space| {
    state
      .read(|backend| backend.spaces())
      .into_iter()
      .find(|candidate| candidate.id == space)
      .map(|candidate| candidate.name)
  });
  let meeting = invitation.meeting_id;
  let (starts, ends) = (occurrence.starts_at_ms, occurrence.ends_at_ms);
  let current = RwSignal::new(invitation.answer);
  let answer = move |choice: MeetingAnswer| {
    pending.run_and_then(
      move || {
        state.write(|backend| {
          backend.calendar_command(CalendarCommand::AnswerMeeting {
            meeting,
            answer: choice,
          })
        })
      },
      move || current.set(choice),
    );
  };
  let choice_button = move |choice: MeetingAnswer, key: &'static str| {
    view! {
      <button
        type="button"
        class="btn"
        class:btn-primary=move || current.get() == choice
        aria-pressed=move || (current.get() == choice).to_string()
        prop:disabled=move || pending.is_pending()
        on:click=move |_| answer(choice)
      >
        {move || i18n.t(key)}
      </button>
    }
  };
  let title = occurrence_title(i18n, &occurrence);
  view! {
    <Modal labelled_by="cal-invitation-title" class="cal-invitation-modal">
      <header class="modal-head">
        <h2 id="cal-invitation-title" class="grow">{title}</h2>
        <button type="button" class="icon-btn" aria-label=move || i18n.t("close") title=move || i18n.t("close") on:click=move |_| state.close_overlay()>
          <Icon name=IconName::Close />
        </button>
      </header>
      <div class="modal-body cal-invitation">
        <p class="cal-row"><Icon name=IconName::Clock /><span>{when}</span></p>
        {(!organizer.is_empty()).then(|| {
          let organizer = organizer.clone();
          view! {
            <p class="cal-row"><Icon name=IconName::User />
              <span>{move || i18n.t_with("calendar-invitation-organizer", &[("name", &organizer)])}</span>
            </p>
          }
        })}
        {maybe_space.map(|space| view! {
          <p class="cal-row"><Icon name=IconName::Users />
            <span>{move || i18n.t_with("calendar-everyone-in", &[("space", &space)])}</span>
          </p>
        })}
        <p class="cal-row cal-not-e2ee muted-text small" role="note">
          <Icon name=IconName::Info />
          <span>{move || i18n.t("calendar-meeting-not-e2ee")}</span>
        </p>
        {(!invitation.is_organizer).then(|| view! {
          <div class="cal-answer" role="group" aria-label=move || i18n.t("calendar-invitation-answer")>
            {choice_button(MeetingAnswer::Accepted, "calendar-answer-accept")}
            {choice_button(MeetingAnswer::Tentative, "calendar-answer-maybe")}
            {choice_button(MeetingAnswer::Declined, "calendar-answer-decline")}
          </div>
        })}
      </div>
      <footer class="modal-foot">
        <span class="grow"></span>
        {move || can_join(starts, ends, ctx.now.get()).then(|| view! {
          <button type="button" class="btn btn-primary" on:click=move |_| {
            state.close_overlay();
            join_meeting_by_id(state, i18n, meeting);
          }>
            {move || i18n.t("meetings-join")}
          </button>
        })}
        <button type="button" class="btn" on:click=move |_| state.close_overlay()>{move || i18n.t("close")}</button>
      </footer>
    </Modal>
  }
  .into_any()
}
