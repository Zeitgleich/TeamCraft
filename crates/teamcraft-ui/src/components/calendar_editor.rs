//! The calendar's editor (docs/calendar.md §10.2): one dialog for new and saved events, meetings
//! and tasks, built from the app's own form parts. Its rows: the time zone line, title, calendar,
//! invitees (through the one people search), start and end with the length and the all-day
//! switch, repeat (presets and the custom rule), the online meeting switch, location, description
//! with the Markdown toolbar of the phones' composers, and "More options" (colour, show as,
//! reminders, lobby, co-hosts, notetaker). A task has its due date, priority and assignees.
//!
//! Errors sit at their fields (forms.md): the core's `check_draft` names them, a refused save
//! focuses the first. A saved series asks "This event", "This and following events" or "All
//! events". A new meeting goes the way of every meeting (`meetings_view::create_meeting`) first;
//! once the server made it, the entry is saved linked to it (`EntryDraft::maybe_meeting`,
//! docs/calendar.md §6.1). A refused meeting saves nothing; an entry that can't be saved leaves the
//! meeting, which the calendar shows from the meeting list until the entry is there. Invitees: the
//! people search (with "Everyone in Space A" for the user's spaces; choosing a team calendar puts
//! its space there) and e-mail addresses.

use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use teamcraft_client_api::calendar::reminder_draft::{ReminderDraft, ReminderRules};
use teamcraft_client_api::calendar::repeat::{
  RepeatCustom, RepeatEnd, RepeatFrequency, RepeatPreset, RepeatProblem, custom_rule, preset_rule,
  repeat_view,
};
use teamcraft_client_api::calendar::rrule::weekday_to_proto;
use teamcraft_client_api::calendar::screen::{TimeFields, parse_day, timing_ms};
use teamcraft_client_api::calendar::view::{
  AuthorMark, CalendarCommand, CalendarScope, DraftField, DraftProblem, DraftTime, DraftTiming, EditScope,
  EntryDraft, EntryKindView, EntryRef, ProtectionView, ShowAsView, WriteState, check_draft_with,
};
use teamcraft_client_api::composer_format::{Format, apply_format};
use teamcraft_client_api::meeting_edits::{Repeat, SeriesEnd};
use teamcraft_proto::{CalendarEventId, CalendarId, MeetingId, SpaceId, Weekday as WeekdayProto};

use crate::channel_access::is_guest;
use crate::clock::now_ms;
use crate::components::calendar_find_time::FindTime;
use crate::components::calendar_month::CalendarSelect;
use crate::components::calendar_reminder_rows::{ReminderRows, converted_rows, reminder_errors};
use crate::components::calendar_view::{CalendarCtx, EditorOpen, EntryMark, is_hex_color};
use crate::components::icons::{Icon, IconName};
use crate::components::meetings_view::{create_meeting, show_created};
use crate::components::modal::Modal;
use crate::components::pending_button::PendingButton;
use crate::components::people_picker::PeoplePicker;
use crate::feedback::PendingAction;
use crate::form_errors::{FieldError, FieldErrors, FormErrors};
use crate::i18n::{I18n, use_i18n};
use crate::meetings::{MeetingsHub, ScheduleForm, error_key};
use crate::model::{User, UserId};
use crate::state::use_app_state;
use teamcraft_proto::MeetingResponse;

/// The form's element, for the focus of a refused save.
const BODY_ID: &str = "cal-editor-body";
const TITLE_ID: &str = "cal-title";
const CALENDAR_ID: &str = "cal-calendar";
const INVITEES_ID: &str = "cal-invitees";
const START_ID: &str = "cal-start-date";
const END_ID: &str = "cal-end-date";
const DUE_ID: &str = "cal-due-date";
const REPEAT_ID: &str = "cal-repeat";
const ZONE_ID: &str = "cal-zone";
const EXTERNALS_ID: &str = "cal-externals";
/// The reminder rows' fields: `cal-reminder-{index}`, `cal-reminder-add`.
const REMINDER_ID: &str = "cal-reminder";
/// The colours the editor offers besides the calendar's own.
const COLORS: [&str; 8] = [
  "#e5484d", "#f76b15", "#ffc53d", "#30a46c", "#12a594", "#0090ff", "#6e56cf", "#d6409f",
];
/// Task priorities as RFC 5545 counts them (1 highest, 9 lowest, 0 none).
const PRIORITIES: [(u8, &str); 4] = [
  (0, "calendar-priority-none"),
  (1, "calendar-priority-high"),
  (5, "calendar-priority-medium"),
  (9, "calendar-priority-low"),
];

/// The editor's fields.
#[derive(Clone, Debug, PartialEq, Eq)]
struct EditorForm {
  kind: EntryKindView,
  title: String,
  maybe_calendar: Option<CalendarId>,
  time: TimeFields,
  maybe_zone: Option<String>,
  preset: RepeatPreset,
  /// The custom form, when the rule fits it.
  maybe_custom: Option<RepeatCustom>,
  /// The rule as saved, kept when the user leaves "Custom" on a rule the form can't show.
  maybe_rule: Option<String>,
  location: String,
  description: String,
  maybe_color: Option<String>,
  show_as: ShowAsView,
  reminders: Vec<ReminderDraft>,
  due_date: String,
  due_time: String,
  priority: u8,
  is_done: bool,
  is_meeting: bool,
  has_lobby: bool,
  has_notetaker: bool,
  co_hosts: Vec<UserId>,
  /// "Everyone in Space A" (docs/calendar.md §6.2).
  maybe_invited_space: Option<SpaceId>,
  /// E-mail invitees, one per line ("name <address>" or the address).
  externals: String,
  /// "I send the invitations from my own mail program" (docs/meetings.md).
  sends_invitations_myself: bool,
  /// The meeting record a saved entry is linked to.
  maybe_meeting: Option<MeetingId>,
  /// The user's work days, for "every working day".
  work_days: Vec<jiff::civil::Weekday>,
}

/// What the footer asks before it goes on.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Asking {
  Nothing,
  /// Which occurrences a save of a series changes.
  SaveScope(Box<EntryDraft>),
  /// Which occurrences go, or (not a series) whether.
  Delete,
  /// Closing with unsaved changes.
  Discard,
}

#[component]
pub fn CalendarEditor(open: EditorOpen) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let maybe_hub = use_context::<MeetingsHub>();
  let settings = ctx.settings.get_untracked();
  let work_days = settings.work_days();

  // A saved entry's details are read from the store, perhaps a moment after the editor opened.
  let (maybe_entry, initial_draft, initial_calendar, is_new_meeting) = match &open {
    EditorOpen::New {
      draft,
      maybe_calendar,
      is_meeting,
    } => (None, Some((**draft).clone()), *maybe_calendar, *is_meeting),
    EditorOpen::Existing { entry } => (Some(entry.clone()), None, Some(entry.calendar_id), false),
    // Drawn by `InvitationDialog`, never here.
    EditorOpen::Invitation { occurrence } => (
      Some(occurrence.entry.clone()),
      None,
      Some(occurrence.entry.calendar_id),
      false,
    ),
  };
  let maybe_entry = StoredValue::new(maybe_entry);
  let details = Memo::new(move |_| {
    maybe_entry
      .get_value()
      .and_then(|entry| state.read(|backend| backend.calendar_entry(&entry)))
  });
  let base = Memo::new(move |_| {
    initial_draft
      .clone()
      .or_else(|| details.with(|details| details.as_ref().map(|details| details.draft.clone())))
  });
  let form = RwSignal::new(None::<EditorForm>);
  let invitees = RwSignal::new(Vec::<User>::new());
  let assignees = RwSignal::new(Vec::<User>::new());
  let initial = StoredValue::new(None::<(EditorForm, Vec<UserId>)>);
  // The form fills once, from the draft (a saved entry's, once it was read).
  Effect::new(move |_| {
    if form.with_untracked(Option::is_some) {
      return;
    }
    let Some(draft) = base.get() else {
      return;
    };
    let filled = EditorForm::of(&draft, initial_calendar, is_new_meeting, &work_days);
    let users = state.read(|backend| backend.users());
    assignees.set(
      users
        .iter()
        .filter(|user| draft.assignees.contains(&user.id))
        .cloned()
        .collect(),
    );
    initial.set_value(Some((filled.clone(), draft.assignees.clone())));
    form.set(Some(filled));
  });

  // Only whether the form is there decides what the dialog draws: tracking the whole form would
  // rebuild the body on every edit, and the body's own first edits would rebuild it forever.
  let has_form = Memo::new(move |_| form.with(Option::is_some));
  view! {
    <Modal labelled_by="cal-editor-title" class="modal-wide cal-editor-modal">
      {move || match has_form.get() {
        true => view! {
          <EditorBody
            form=form
            invitees=invitees
            assignees=assignees
            initial=initial
            maybe_entry=maybe_entry.get_value()
            details=details
            maybe_hub=maybe_hub
          />
        }
        .into_any(),
        false => view! {
          <header class="modal-head">
            <h2 id="cal-editor-title">{move || i18n.t("calendar-loading")}</h2>
            <button type="button" class="icon-btn" aria-label=move || i18n.t("close") title=move || i18n.t("close") on:click=move |_| state.close_overlay()>
              <Icon name=IconName::Close />
            </button>
          </header>
          <div class="modal-body"><span class="spinner" role="status" aria-label=move || i18n.t("calendar-loading")></span></div>
        }
        .into_any(),
      }}
    </Modal>
  }
}

#[component]
fn EditorBody(
  form: RwSignal<Option<EditorForm>>,
  invitees: RwSignal<Vec<User>>,
  assignees: RwSignal<Vec<User>>,
  initial: StoredValue<Option<(EditorForm, Vec<UserId>)>>,
  maybe_entry: Option<EntryRef>,
  details: Memo<Option<teamcraft_client_api::calendar::view::EntryDetailsView>>,
  maybe_hub: Option<MeetingsHub>,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let errors = FormErrors::new();
  let pending = PendingAction::new();
  // The meeting record is being made (before the entry is saved).
  let is_creating = RwSignal::new(false);
  let asking = RwSignal::new(Asking::Nothing);
  let is_more_open = RwSignal::new(false);
  let is_new = maybe_entry.is_none();
  let maybe_entry = StoredValue::new(maybe_entry);
  // Read through `with`: the form is there while this body is.
  let get = move |read: fn(&EditorForm) -> bool| form.with(|form| form.as_ref().is_some_and(read));
  let edit = move |change: &dyn Fn(&mut EditorForm)| {
    form.update(|form| {
      if let Some(form) = form {
        change(form);
      }
    })
  };
  let is_member = !is_guest(state);
  let can_edit = Memo::new(move |_| match maybe_entry.get_value() {
    None => true,
    Some(_) => details.with(|details| details.as_ref().is_some_and(|details| details.can_edit)),
  });
  // Where a new entry can go; an entry stays in its calendar, which may be one to read only.
  let offered = Memo::new(move |_| {
    let maybe_home = maybe_entry.with_value(|entry| entry.as_ref().map(|entry| entry.calendar_id));
    ctx.calendars.with(|calendars| {
      calendars
        .iter()
        .filter(|calendar| match maybe_home {
          Some(home) => calendar.id == home,
          None => calendar.can_write && !calendar.is_archived && !calendar.is_waiting_for_access,
        })
        .cloned()
        .collect::<Vec<_>>()
    })
  });
  let chosen_calendar =
    RwSignal::new(form.with_untracked(|form| form.as_ref().and_then(|form| form.maybe_calendar)));
  Effect::new(move |_| {
    let calendar = chosen_calendar.get();
    edit(&|form| form.maybe_calendar = calendar);
  });
  // Nobody invites people in the name of the owner of a calendar shared with them (docs/calendar.md
  // §5.4): a new entry there is no meeting.
  let is_somebody_elses = Memo::new(move |_| {
    chosen_calendar
      .get()
      .and_then(|id| ctx.calendar(id))
      .is_some_and(|calendar| calendar.is_shared_with_me())
  });
  let can_meet = Memo::new(move |_| is_new && maybe_hub.is_some() && is_member && !is_somebody_elses.get());
  Effect::new(move |_| {
    if is_somebody_elses.get() {
      edit(&|form| form.is_meeting = false);
    }
  });
  // What the reminder rows may hold (the policy, and whether the server sends e-mail to the user).
  let rules = Memo::new(move |_| {
    ctx.calendars.track();
    state.read(|backend| backend.calendar_access_rules().reminders)
  });
  let is_encrypted = Memo::new(move |_| {
    chosen_calendar
      .get()
      .and_then(|id| ctx.calendar(id))
      .is_some_and(|calendar| calendar.protection == ProtectionView::Encrypted)
  });
  let is_team = Memo::new(move |_| {
    chosen_calendar
      .get()
      .and_then(|id| ctx.calendar(id))
      .is_some_and(|calendar| matches!(calendar.scope, CalendarScope::Team { .. }))
  });
  let has_own_reminders = Memo::new(move |_| {
    chosen_calendar
      .get()
      .and_then(|id| ctx.calendar(id))
      .is_some_and(|calendar| calendar.has_own_reminders())
  });
  let is_task = move || get(|form| form.kind == EntryKindView::Task);
  let is_meeting = move || get(|form| form.is_meeting);
  // "Everyone in Space A" (docs/calendar.md §6.2): a new meeting in a team calendar starts with its
  // space invited (removable, D9); one in a personal calendar with nobody.
  let chosen_space =
    RwSignal::new(form.with_untracked(|form| form.as_ref().and_then(|form| form.maybe_invited_space)));
  Effect::new(move |_| {
    let space = chosen_space.get();
    edit(&|form| form.maybe_invited_space = space);
  });
  Effect::new(move |maybe_before: Option<Option<CalendarId>>| {
    let calendar = chosen_calendar.get();
    let is_meeting_now = form.with_untracked(|form| form.as_ref().is_some_and(|form| form.is_meeting));
    if is_new && is_meeting_now && maybe_before.is_some_and(|before| before != calendar)
      || maybe_before.is_none()
    {
      let maybe_space = calendar
        .and_then(|id| ctx.calendar(id))
        .and_then(|calendar| match calendar.scope {
          CalendarScope::Team { space_id } => Some(space_id),
          CalendarScope::Personal | CalendarScope::Workspace => None,
        });
      if is_new && is_meeting_now {
        chosen_space.set(maybe_space);
      }
    }
    calendar
  });
  let spaces = Signal::derive(move || {
    state
      .read(|backend| backend.spaces())
      .into_iter()
      .map(|space| (space.id, space.name))
      .collect::<Vec<_>>()
  });
  let is_linked = move || get(|form| form.maybe_meeting.is_some());
  let field = move |read: fn(&EditorForm) -> String| {
    move || form.with(|form| form.as_ref().map(read).unwrap_or_default())
  };

  let validate = move || -> (FieldErrors, Option<EntryDraft>) {
    let Some(current) = form.get_untracked() else {
      return (FieldErrors::new(), None);
    };
    let mut found: Vec<(&'static str, String)> = Vec::new();
    let maybe_rule = match current.rule() {
      Ok(rule) => rule,
      Err(problem) => {
        found.push((REPEAT_ID, i18n.t(repeat_problem_key(problem))));
        None
      },
    };
    let base = details
      .with_untracked(|details| details.as_ref().map(|details| details.draft.clone()))
      .unwrap_or_else(|| current.empty_draft());
    let draft = current.to_draft(
      &base,
      maybe_rule,
      &assignees.get_untracked(),
      is_team.get_untracked(),
    );
    if current.maybe_calendar.is_none() {
      found.push((CALENDAR_ID, i18n.t("calendar-error-calendar")));
    }
    // The rows as the form shows them (a team calendar's are the user's own, saved apart).
    let mut checked = draft.clone();
    checked.reminders = converted_rows(&current.reminders, current.is_day_based());
    let saved_rows =
      details.with_untracked(|details| details.as_ref().map(|details| details.draft.reminders.clone()));
    let current_rules = rules.get_untracked();
    let problems = check_draft_with(&checked, now_ms(), &current_rules, saved_rows.as_deref());
    let row_errors = reminder_errors(i18n, &problems, &current_rules, REMINDER_ID);
    for problem in problems {
      if !matches!(
        problem,
        DraftProblem::InvalidReminder { .. } | DraftProblem::TooManyReminders { .. }
      ) {
        found.push(draft_problem(i18n, problem, current.kind));
      }
    }
    if is_new && current.is_meeting {
      let checked = current
        .meeting_form(
          &invitees.get_untracked(),
          notetaker_bot(state).filter(|_| current.has_notetaker),
        )
        .and_then(|form| {
          form
            .to_request(now_ms())
            .map(|_| ())
            .map_err(MeetingRefusal::Form)
        });
      if let Err(refusal) = checked {
        found.extend(meeting_problems(i18n, refusal));
      }
    }
    // One message per field: the first.
    let mut seen = std::collections::HashSet::new();
    found.retain(|(field_id, _)| seen.insert(*field_id));
    let mut all = in_field_order(found);
    // The reminders are the last fields, in "More options".
    all.extend(row_errors);
    (all, Some(draft))
  };
  // After a refused save the errors follow the input.
  Effect::new(move |_| {
    form.track();
    invitees.track();
    errors.follow(validate().0);
  });

  let save_with = move |draft: EntryDraft, scope: EditScope| {
    let Some(current) = form.get_untracked() else {
      return;
    };
    let Some(calendar_id) = current.maybe_calendar else {
      return;
    };
    let entry = maybe_entry.get_value().unwrap_or_else(|| EntryRef {
      calendar_id,
      event_id: CalendarEventId::random(),
      maybe_recurrence_key: None,
    });
    let maybe_own_reminders = has_own_reminders
      .get_untracked()
      .then(|| converted_rows(&current.reminders, current.is_day_based()));
    let maybe_meeting = (is_new && current.is_meeting)
      .then(|| {
        current
          .meeting_form(
            &invitees.get_untracked(),
            notetaker_bot(state).filter(|_| current.has_notetaker),
          )
          .ok()
      })
      .flatten()
      .map(|form| form.with_language_tag(i18n.locale().tag()))
      .and_then(|form| form.to_request(now_ms()).ok().map(|request| (form, request)));
    let save_entry =
      move |entry: EntryRef, draft: EntryDraft, maybe_created: Option<(MeetingsHub, MeetingResponse)>| {
        let saved_entry = entry.clone();
        pending.run_and_then(
          move || {
            state.write(|backend| {
              backend.calendar_command(CalendarCommand::SaveEntry {
                entry: saved_entry.clone(),
                scope,
                draft: Box::new(draft),
              })
            });
            // In a calendar others share, the reminders are the user's own choice, not a change of the event.
            if let Some(reminders) = maybe_own_reminders {
              state.write(|backend| {
                backend.calendar_command(CalendarCommand::SetEntryReminders {
                  entry: saved_entry,
                  reminders,
                })
              });
            }
          },
          move || {
            state.close_overlay();
            if let Some((hub, meeting)) = maybe_created {
              show_created(state, hub, meeting);
            }
          },
        );
      };
    match (maybe_meeting, maybe_hub) {
      // docs/calendar.md §6.1: the meeting record first (its request key makes a retry return the
      // same one), then the entry linked to it. A refused meeting saves nothing.
      (Some((form, mut request)), Some(hub)) => {
        request.maybe_space = form.maybe_invited_space.or_else(|| {
          ctx
            .calendar(calendar_id)
            .and_then(|calendar| match calendar.scope {
              CalendarScope::Team { space_id } => Some(space_id),
              CalendarScope::Personal | CalendarScope::Workspace => None,
            })
        });
        let me = state.me().id;
        let has_notetaker = form.maybe_notetaker.is_some();
        let co_hosts = form.co_hosts;
        is_creating.set(true);
        spawn_local(async move {
          let maybe_created = create_meeting(state, hub, me, request, has_notetaker, co_hosts).await;
          is_creating.try_set(false);
          if let Some(meeting) = maybe_created {
            let mut linked = draft;
            linked.maybe_meeting = Some(meeting.id);
            save_entry(entry, linked, Some((hub, meeting)));
          }
        });
      },
      _ => {
        // A saved entry linked to a meeting the user organizes: the meeting record follows the
        // series' title, description and time (docs/calendar.md §6.1). The server refuses anybody
        // but the organizer; then only the entry changed.
        if let (false, Some(meeting), Some(hub), EditScope::Series) =
          (is_new, current.maybe_meeting, maybe_hub, scope)
        {
          let maybe_times = draft
            .maybe_timing
            .as_ref()
            .and_then(|timing| timing_ms(timing, &ctx.zone()));
          let update = teamcraft_proto::UpdateMeetingRequest {
            maybe_title: Some(draft.title.clone()),
            maybe_description: Some(draft.maybe_description.clone().unwrap_or_default()),
            maybe_starts_at: maybe_times.map(|(start, _)| teamcraft_proto::UnixMillis(start)),
            maybe_ends_at: maybe_times.map(|(_, end)| teamcraft_proto::UnixMillis(end)),
            maybe_language: Some(teamcraft_proto::MailLanguage::from_tag(i18n.locale().tag())),
            ..teamcraft_proto::UpdateMeetingRequest::default()
          };
          let is_organizer = maybe_hub.is_some_and(|hub| {
            hub.meetings.with_untracked(|meetings| {
              meetings
                .iter()
                .any(|listed| listed.id == meeting && listed.organizer_user_id == state.me().id)
            })
          });
          if is_organizer {
            let me = state.me().id;
            spawn_local(async move {
              let client = hub.client();
              hub.run(me, now_ms(), client.update(meeting, &update)).await;
            });
          }
        }
        save_entry(entry, draft, None)
      },
    }
  };
  let save = move || {
    if !can_edit.get_untracked() {
      return;
    }
    let (found, maybe_draft) = validate();
    if !found.is_empty() {
      // A wrong reminder is in "More options": open it, so the focus can reach the row.
      if found
        .first_field()
        .is_some_and(|field| field.starts_with(REMINDER_ID))
      {
        is_more_open.set(true);
      }
      errors.refuse(BODY_ID, found);
      return;
    }
    let Some(draft) = maybe_draft else {
      return;
    };
    errors.clear();
    let is_occurrence_of_series = maybe_entry.with_value(|entry| {
      entry
        .as_ref()
        .is_some_and(|entry| entry.maybe_recurrence_key.is_some())
    }) && details
      .with_untracked(|details| details.as_ref().is_some_and(|details| details.is_recurring));
    if is_occurrence_of_series {
      asking.set(Asking::SaveScope(Box::new(draft)));
    } else {
      save_with(draft, EditScope::Series);
    }
  };
  let delete_with = move |scope: EditScope| {
    let Some(entry) = maybe_entry.get_value() else {
      return;
    };
    pending.run_and_then(
      move || state.write(|backend| backend.calendar_command(CalendarCommand::DeleteEntry { entry, scope })),
      move || state.close_overlay(),
    );
  };
  let is_dirty = move || {
    let now = form.get_untracked();
    let ids: Vec<UserId> = assignees.with_untracked(|list| list.iter().map(|user| user.id).collect());
    initial.with_value(|initial| {
      initial
        .as_ref()
        .map(|(form, assigned)| (Some(form.clone()), assigned.clone()))
        != Some((now, ids))
    }) || invitees.with_untracked(|list| !list.is_empty())
  };
  let close = move || {
    if can_edit.get_untracked() && is_dirty() {
      asking.set(Asking::Discard);
    } else {
      state.close_overlay();
    }
  };
  let heading = move || {
    if !is_new {
      return form
        .with(|form| {
          form
            .as_ref()
            .map(|form| form.title.clone())
            .filter(|title| !title.trim().is_empty())
        })
        .unwrap_or_else(|| i18n.t("calendar-edit"));
    }
    i18n.t(match (is_task(), is_meeting()) {
      (true, _) => "calendar-new-task",
      (false, true) => "calendar-new-meeting",
      (false, false) => "calendar-new-event",
    })
  };

  view! {
    <form
      class="cal-editor"
      on:submit=move |ev| {
        ev.prevent_default();
        save();
      }
      on:keydown=move |ev| {
        // Unsaved changes are asked about before the dialog's Escape closes it.
        if ev.key() == "Escape" && asking.get_untracked() == Asking::Nothing {
          ev.stop_propagation();
          close();
        }
      }
    >
      <header class="modal-head">
        <h2 id="cal-editor-title" class="grow">{heading}</h2>
        <button type="button" class="icon-btn" aria-label=move || i18n.t("close") title=move || i18n.t("close") on:click=move |_| close()>
          <Icon name=IconName::Close />
        </button>
      </header>
      <div class="modal-body cal-editor-body" id=BODY_ID>
        <EntryNotices details=details />
        <fieldset class="cal-editor-fields" prop:disabled=move || !can_edit.get()>
          <div class="cal-row">
            <span class="cal-row-spacer" aria-hidden="true"></span>
            <div class="field grow">
              <label class="visually-hidden" for=TITLE_ID>{move || i18n.t("calendar-field-title")}</label>
              <input
                id=TITLE_ID
                class="input cal-title-input"
                data-autofocus
                maxlength="500"
                placeholder=move || i18n.t("calendar-title-placeholder")
                aria-invalid=errors.invalid(TITLE_ID)
                aria-describedby=errors.described(TITLE_ID)
                prop:value=field(|form| form.title.clone())
                on:input=move |ev| {
                  let text = event_target_value(&ev);
                  edit(&|form| form.title = text.clone());
                }
              />
              <FieldError errors=errors field=TITLE_ID />
            </div>
          </div>
          <div class="cal-row">
            <span class="cal-swatch" style:--cal-color=move || chosen_calendar.get().map(|id| ctx.calendar_color(id)).unwrap_or_default() aria-hidden="true"></span>
            <div class="field grow">
              <label class="visually-hidden" for=CALENDAR_ID>{move || i18n.t("calendar-field-calendar")}</label>
              <CalendarSelect calendars=offered chosen=chosen_calendar id=CALENDAR_ID is_disabled=!is_new />
              <FieldError errors=errors field=CALENDAR_ID />
            </div>
          </div>
          <Show when=move || !is_task() && is_new && !is_somebody_elses.get() && (is_meeting() || !invitees.with(Vec::is_empty) || chosen_space.with(Option::is_some)) fallback=|| ()>
            <div class="cal-row">
              <Icon name=IconName::UserPlus />
              <div class="field grow" id=INVITEES_ID tabindex="-1" aria-invalid=errors.invalid(INVITEES_ID) aria-describedby=errors.described(INVITEES_ID)>
                <span class="field-label">{move || i18n.t("calendar-field-invitees")}</span>
                <PeoplePicker
                  chosen=invitees
                  chosen_label_key="calendar-field-invitees"
                  allows_guest_accounts=Signal::derive(|| true)
                  spaces=spaces
                  maybe_chosen_space=chosen_space
                />
                <FieldError errors=errors field=INVITEES_ID />
              </div>
            </div>
            <div class="cal-row">
              <Icon name=IconName::AtSign />
              <div class="field grow">
                <label for=EXTERNALS_ID>{move || i18n.t("calendar-field-externals")}</label>
                <textarea
                  id=EXTERNALS_ID
                  class="input"
                  rows="2"
                  placeholder=move || i18n.t("calendar-externals-placeholder")
                  aria-invalid=errors.invalid(EXTERNALS_ID)
                  aria-describedby=errors.described(EXTERNALS_ID)
                  prop:value=field(|form| form.externals.clone())
                  on:input=move |ev| {
                    let text = event_target_value(&ev);
                    edit(&|form| form.externals = text.clone());
                  }
                ></textarea>
                <FieldError errors=errors field=EXTERNALS_ID />
                <label class="checkbox">
                  <input
                    type="checkbox"
                    prop:checked=move || get(|form| form.sends_invitations_myself)
                    on:change=move |ev| {
                      let is_on = event_target_checked(&ev);
                      edit(&|form| form.sends_invitations_myself = is_on);
                    }
                  />
                  <span>{move || i18n.t("meetings-send-myself")}</span>
                </label>
                <p class="muted-text small">{move || i18n.t("meetings-send-myself-hint")}</p>
              </div>
            </div>
          </Show>
          <Show when=move || is_linked() || (is_new && is_meeting()) fallback=|| ()>
            <p class="cal-row cal-not-e2ee muted-text small" role="note">
              <Icon name=IconName::Info />
              <span>{move || i18n.t("calendar-meeting-not-e2ee")}</span>
            </p>
          </Show>
          <Show when=move || !is_task() fallback=move || view! { <TaskFields form=form errors=errors assignees=assignees is_team=is_team /> }>
            <TimeRow form=form errors=errors />
            <ZoneLine form=form errors=errors />
          </Show>
          // "Find a time" (docs/calendar.md §6.3): with people invited, for a timed entry.
          <Show when=move || !is_task() && !invitees.with(Vec::is_empty) && !get(|form| form.time.is_all_day) fallback=|| ()>
            <FindTime
              time=Signal::derive(move || form.with(|form| form.as_ref().map(|form| form.time.clone()).unwrap_or_default()))
              maybe_zone=Signal::derive(move || form.with(|form| form.as_ref().and_then(|form| form.maybe_zone.clone())))
              invitees=invitees
              on_pick=Callback::new(move |at: String| {
                form.update(|form| {
                  if let Some(form) = form {
                    form.time = form.time.with_start(&form.time.start_date.clone(), &at);
                  }
                })
              })
            />
          </Show>
          <RepeatRow form=form errors=errors />
          <Show when=move || can_meet.get() && !is_task() fallback=|| ()>
            <label class="cal-row cal-switch-row">
              <Icon name=IconName::Video />
              <span class="grow">{move || i18n.t("calendar-online-meeting")}</span>
              <input
                type="checkbox"
                role="switch"
                class="set-switch"
                prop:checked=is_meeting
                on:change=move |ev| {
                  let is_on = event_target_checked(&ev);
                  edit(&|form| form.is_meeting = is_on);
                }
              />
            </label>
          </Show>
          <div class="cal-row">
            <Icon name=IconName::Pin />
            <div class="field grow">
              <label class="visually-hidden" for="cal-location">{move || i18n.t("calendar-field-location")}</label>
              <input
                id="cal-location"
                class="input"
                placeholder=move || i18n.t("calendar-location-placeholder")
                prop:value=field(|form| form.location.clone())
                on:input=move |ev| {
                  let text = event_target_value(&ev);
                  edit(&|form| form.location = text.clone());
                }
              />
            </div>
          </div>
          <DescriptionField form=form />
          <button
            type="button"
            class="cal-more-toggle"
            aria-expanded=move || is_more_open.get().to_string()
            aria-controls="cal-more"
            on:click=move |_| is_more_open.update(|open| *open = !*open)
          >
            <Icon name=IconName::ChevronRight class="chevron" />
            <span>{move || i18n.t("calendar-more-options")}</span>
          </button>
          <Show when=move || is_more_open.get() fallback=|| ()>
            <MoreOptions form=form invitees=invitees has_own_reminders=has_own_reminders can_meet=can_meet errors=errors rules=rules is_encrypted=is_encrypted />
          </Show>
        </fieldset>
      </div>
      <footer class="modal-foot">
        {move || match asking.get() {
          Asking::Nothing => view! {
            {(!is_new).then(|| view! {
              <Show when=move || can_edit.get() fallback=|| ()>
                <button type="button" class="btn btn-danger-quiet" on:click=move |_| asking.set(Asking::Delete)>
                  <Icon name=IconName::Trash />
                  <span>{move || i18n.t("calendar-delete")}</span>
                </button>
              </Show>
            })}
            <span class="grow"></span>
            <button type="button" class="btn" on:click=move |_| close()>{move || i18n.t("cancel")}</button>
            // The app's dialogs keep their actions together at the foot, the primary one last.
            <Show when=move || can_edit.get() fallback=|| ()>
              <PendingButton pending=pending class="btn btn-primary" is_disabled=Signal::derive(move || is_creating.get()) on_click=move |_| save()>
                {move || i18n.t("calendar-save")}
              </PendingButton>
            </Show>
          }
          .into_any(),
          Asking::SaveScope(draft) => {
            let draft = StoredValue::new(*draft);
            view! {
              <p class="grow" role="alert">{move || i18n.t("calendar-scope-save")}</p>
              <button type="button" class="btn" on:click=move |_| asking.set(Asking::Nothing)>{move || i18n.t("cancel")}</button>
              <button type="button" class="btn" on:click=move |_| save_with(draft.get_value(), EditScope::ThisOccurrence)>{move || i18n.t("calendar-scope-this")}</button>
              <button type="button" class="btn" on:click=move |_| save_with(draft.get_value(), EditScope::ThisAndFollowing)>{move || i18n.t("calendar-scope-following")}</button>
              <button type="button" class="btn btn-primary" on:click=move |_| save_with(draft.get_value(), EditScope::Series)>{move || i18n.t("calendar-scope-all")}</button>
            }
            .into_any()
          },
          Asking::Delete => {
            let is_series = details.with_untracked(|details| details.as_ref().is_some_and(|details| details.is_recurring));
            let is_occurrence = maybe_entry.with_value(|entry| entry.as_ref().is_some_and(|entry| entry.maybe_recurrence_key.is_some()));
            view! {
              <p class="grow" role="alert">{move || i18n.t(if is_series { "calendar-delete-series" } else { "calendar-delete-confirm" })}</p>
              <button type="button" class="btn" on:click=move |_| asking.set(Asking::Nothing)>{move || i18n.t("cancel")}</button>
              {(is_series && is_occurrence).then(|| view! {
                <button type="button" class="btn btn-danger" on:click=move |_| delete_with(EditScope::ThisOccurrence)>{move || i18n.t("calendar-scope-this")}</button>
                <button type="button" class="btn btn-danger" on:click=move |_| delete_with(EditScope::ThisAndFollowing)>{move || i18n.t("calendar-scope-following")}</button>
              })}
              <button type="button" class="btn btn-danger" on:click=move |_| delete_with(EditScope::Series)>
                {move || i18n.t(if is_series { "calendar-scope-all" } else { "calendar-delete" })}
              </button>
            }
            .into_any()
          },
          Asking::Discard => view! {
            <p class="grow" role="alert">{move || i18n.t("calendar-discard-question")}</p>
            <button type="button" class="btn" on:click=move |_| asking.set(Asking::Nothing)>{move || i18n.t("calendar-keep-editing")}</button>
            <button type="button" class="btn btn-danger" on:click=move |_| state.close_overlay()>{move || i18n.t("calendar-discard")}</button>
          }
          .into_any(),
        }}
      </footer>
    </form>
  }
}

/// What the user should know about a saved entry before editing it: its write state with Retry and
/// Discard, and who wrote it when that isn't a verified member (docs/calendar.md §5.1).
#[component]
fn EntryNotices(
  details: Memo<Option<teamcraft_client_api::calendar::view::EntryDetailsView>>,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  move || {
    details.get().map(|details| {
      let entry = details.entry.clone();
      let calendar = entry.calendar_id;
      let failed = matches!(details.write_state, WriteState::Failed { .. });
      let author = match details.author {
        AuthorMark::Verified => None,
        AuthorMark::Unsigned | AuthorMark::Unknown => Some(EntryMark::Unsigned),
        AuthorMark::UnverifiableAuthor => Some(EntryMark::UnverifiableAuthor),
        AuthorMark::Suspicious => Some(EntryMark::Suspicious),
      };
      let pending = (details.write_state == WriteState::Pending).then_some(EntryMark::Pending);
      view! {
        {failed.then(|| view! {
          <div class="cal-notice is-error" role="alert">
            <Icon name=IconName::Alert />
            <span class="grow">{move || i18n.t("calendar-write-failed")}</span>
            <button type="button" class="btn btn-small" on:click=move |_| state.write(|backend| backend.calendar_command(CalendarCommand::RetryWrites { maybe_calendar: Some(calendar) }))>
              {move || i18n.t("calendar-retry")}
            </button>
            <button type="button" class="btn btn-small" on:click=move |_| {
              let entry = entry.clone();
              state.write(|backend| backend.calendar_command(CalendarCommand::DiscardWrite { entry }));
            }>
              {move || i18n.t("calendar-discard")}
            </button>
          </div>
        })}
        {pending.map(|mark| view! {
          <p class="cal-notice" role="status"><Icon name=mark.icon() /><span>{move || i18n.t(mark.label_key())}</span></p>
        })}
        {author.map(|mark| view! {
          <p class="cal-notice is-warning"><Icon name=mark.icon() /><span>{move || i18n.t(mark.label_key())}</span></p>
        })}
        {(!details.can_edit).then(|| view! {
          <p class="cal-notice"><Icon name=IconName::Lock /><span>{move || i18n.t("calendar-read-only")}</span></p>
        })}
      }
    })
  }
}

/// "Time zone: Europe/Berlin" below the times, with a menu to give this entry another zone (a flight).
#[component]
fn ZoneLine(form: RwSignal<Option<EditorForm>>, errors: FormErrors) -> impl IntoView {
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let device = ctx.zone_name.get_value();
  let second = ctx
    .settings
    .with_untracked(|settings| settings.maybe_second_time_zone.clone());
  let zones = Memo::new(move |_| {
    let current = form.with(|form| form.as_ref().and_then(|form| form.maybe_zone.clone()));
    let mut zones: Vec<String> = [device.clone(), second.clone(), current, Some("UTC".to_owned())]
      .into_iter()
      .flatten()
      .collect();
    zones.dedup();
    let mut seen = std::collections::HashSet::new();
    zones.retain(|zone| seen.insert(zone.clone()));
    zones
  });
  let is_timed = move || {
    form.with(|form| {
      form
        .as_ref()
        .is_some_and(|form| form.kind == EntryKindView::Event && !form.time.is_all_day)
    })
  };
  view! {
    <Show when=is_timed fallback=|| ()>
      <div class="cal-zone-line">
        <label for=ZONE_ID>{move || i18n.t("calendar-zone")}</label>
        <select
          id=ZONE_ID
          class="input input-quiet"
          aria-invalid=errors.invalid(ZONE_ID)
          aria-describedby=errors.described(ZONE_ID)
          on:change=move |ev| {
            let zone = event_target_value(&ev);
            form.update(|form| {
              if let Some(form) = form {
                form.maybe_zone = (!zone.is_empty()).then_some(zone);
              }
            });
          }
        >
          {move || {
            let current = form.with(|form| form.as_ref().and_then(|form| form.maybe_zone.clone()));
            zones
              .get()
              .into_iter()
              .map(|zone| {
                let is_current = current.as_deref() == Some(zone.as_str());
                let label = zone.clone();
                view! { <option value=zone selected=is_current>{label}</option> }
              })
              .collect_view()
          }}
        </select>
        <FieldError errors=errors field=ZONE_ID />
      </div>
    </Show>
  }
}

/// Start and end, the length as text and the all-day switch; moving the start keeps the length.
#[component]
fn TimeRow(form: RwSignal<Option<EditorForm>>, errors: FormErrors) -> impl IntoView {
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let time =
    Memo::new(move |_| form.with(|form| form.as_ref().map(|form| form.time.clone()).unwrap_or_default()));
  let set_time = move |next: TimeFields| {
    form.update(|form| {
      if let Some(form) = form {
        form.time = next;
      }
    })
  };
  let length = move || {
    time
      .with(TimeFields::length_minutes)
      .map(|minutes| length_text(i18n, minutes))
  };
  let default_minutes = ctx
    .settings
    .with_untracked(|settings| settings.default_length_minutes);
  view! {
    <div class="cal-row cal-time-row">
      <Icon name=IconName::Clock />
      <div class="grow cal-time-fields">
        <div class="field-row">
          <div class="field">
            <label for=START_ID>{move || i18n.t("calendar-start")}</label>
            <input
              id=START_ID
              class="input"
              type="date"
              aria-invalid=errors.invalid(START_ID)
              aria-describedby=errors.described(START_ID)
              prop:value=move || time.with(|time| time.start_date.clone())
              on:change=move |ev| {
                let date = event_target_value(&ev);
                let current = time.get_untracked();
                set_time(current.with_start(&date, &current.start_time));
              }
            />
          </div>
          <Show when=move || !time.with(|time| time.is_all_day) fallback=|| ()>
            <div class="field">
              <label for="cal-start-time" class="visually-hidden">{move || i18n.t("calendar-start-time")}</label>
              <input
                id="cal-start-time"
                class="input"
                type="time"
                step="300"
                prop:value=move || time.with(|time| time.start_time.clone())
                on:change=move |ev| {
                  let at = event_target_value(&ev);
                  let current = time.get_untracked();
                  set_time(current.with_start(&current.start_date, &at));
                }
              />
            </div>
          </Show>
          <span class="cal-arrow" aria-hidden="true"><Icon name=IconName::ArrowRight /></span>
          <div class="field">
            <label for=END_ID>{move || i18n.t("calendar-end")}</label>
            <input
              id=END_ID
              class="input"
              type="date"
              aria-invalid=errors.invalid(END_ID)
              aria-describedby=errors.described(END_ID)
              prop:value=move || time.with(|time| time.end_date.clone())
              on:change=move |ev| {
                let mut next = time.get_untracked();
                next.end_date = event_target_value(&ev);
                set_time(next);
              }
            />
          </div>
          <Show when=move || !time.with(|time| time.is_all_day) fallback=|| ()>
            <div class="field">
              <label for="cal-end-time" class="visually-hidden">{move || i18n.t("calendar-end-time")}</label>
              <input
                id="cal-end-time"
                class="input"
                type="time"
                step="300"
                prop:value=move || time.with(|time| time.end_time.clone())
                on:change=move |ev| {
                  let mut next = time.get_untracked();
                  next.end_time = event_target_value(&ev);
                  set_time(next);
                }
              />
            </div>
          </Show>
          <span class="cal-length muted-text" aria-live="polite">{length}</span>
        </div>
        <FieldError errors=errors field=START_ID />
        <FieldError errors=errors field=END_ID />
        <label class="checkbox">
          <input
            type="checkbox"
            role="switch"
            prop:checked=move || time.with(|time| time.is_all_day)
            on:change=move |ev| {
              let is_all_day = event_target_checked(&ev);
              set_time(time.get_untracked().with_all_day(is_all_day, default_minutes));
              form.update(|form| {
                if let Some(form) = form {
                  form.reminders = converted_rows(&form.reminders, is_all_day);
                }
              });
            }
          />
          <span>{move || i18n.t("calendar-all-day")}</span>
        </label>
      </div>
    </div>
  }
}

/// A task's due date and time, priority and (team calendars) assignees.
#[component]
fn TaskFields(
  form: RwSignal<Option<EditorForm>>,
  errors: FormErrors,
  assignees: RwSignal<Vec<User>>,
  is_team: Memo<bool>,
) -> impl IntoView {
  let i18n = use_i18n();
  let text = move |read: fn(&EditorForm) -> String| {
    move || form.with(|form| form.as_ref().map(read).unwrap_or_default())
  };
  let set = move |change: Box<dyn Fn(&mut EditorForm)>| {
    form.update(|form| {
      if let Some(form) = form {
        change(form);
      }
    })
  };
  view! {
    <div class="cal-row">
      <Icon name=IconName::Calendar />
      <div class="grow">
        <div class="field-row">
          <div class="field">
            <label for=DUE_ID>{move || i18n.t("calendar-due")}</label>
            <input
              id=DUE_ID
              class="input"
              type="date"
              aria-invalid=errors.invalid(DUE_ID)
              aria-describedby=errors.described(DUE_ID)
              prop:value=text(|form| form.due_date.clone())
              on:change=move |ev| {
                let date = event_target_value(&ev);
                set(Box::new(move |form| form.due_date = date.clone()));
              }
            />
          </div>
          <div class="field">
            <label for="cal-due-time">{move || i18n.t("calendar-due-time")}</label>
            <input
              id="cal-due-time"
              class="input"
              type="time"
              step="300"
              prop:value=text(|form| form.due_time.clone())
              on:change=move |ev| {
                let at = event_target_value(&ev);
                set(Box::new(move |form| {
                  form.due_time = at.clone();
                  // A task due at a time reminds before it, one due on a day at a time of day.
                  form.reminders = converted_rows(&form.reminders, form.is_day_based());
                }));
              }
            />
          </div>
          <div class="field">
            <label for="cal-priority">{move || i18n.t("calendar-priority")}</label>
            <select
              id="cal-priority"
              class="input"
              on:change=move |ev| {
                let priority: u8 = event_target_value(&ev).parse().unwrap_or(0);
                set(Box::new(move |form| form.priority = priority));
              }
            >
              {PRIORITIES
                .into_iter()
                .map(|(value, key)| {
                  let is_current = move || form.with(|form| form.as_ref().is_some_and(|form| priority_bucket(form.priority) == value));
                  view! { <option value=value.to_string() selected=is_current>{move || i18n.t(key)}</option> }
                })
                .collect_view()}
            </select>
          </div>
        </div>
        <FieldError errors=errors field=DUE_ID />
      </div>
    </div>
    <Show when=move || is_team.get() fallback=|| ()>
      <div class="cal-row">
        <Icon name=IconName::Users />
        <div class="field grow">
          <span class="field-label">{move || i18n.t("calendar-assignees")}</span>
          <PeoplePicker chosen=assignees chosen_label_key="calendar-assignees" allows_guest_accounts=Signal::derive(|| false) />
        </div>
      </div>
    </Show>
  }
}

/// The repeat menu and, for "Custom…", every n days/weeks/months/years, the days and the end.
#[component]
fn RepeatRow(form: RwSignal<Option<EditorForm>>, errors: FormErrors) -> impl IntoView {
  let i18n = use_i18n();
  let ctx = expect_context::<CalendarCtx>();
  let preset =
    Memo::new(move |_| form.with(|form| form.as_ref().map_or(RepeatPreset::Never, |form| form.preset)));
  let custom = Memo::new(move |_| form.with(|form| form.as_ref().and_then(|form| form.maybe_custom.clone())));
  let set = move |change: Box<dyn Fn(&mut EditorForm)>| {
    form.update(|form| {
      if let Some(form) = form {
        change(form);
      }
    })
  };
  let first_day = ctx.first_day(i18n);
  let week = teamcraft_client_api::calendar::screen::week_days(first_day);
  view! {
    <div class="cal-row">
      <Icon name=IconName::Repeat />
      <div class="field grow">
        <label class="visually-hidden" for=REPEAT_ID>{move || i18n.t("calendar-repeat")}</label>
        <select
          id=REPEAT_ID
          class="input"
          aria-invalid=errors.invalid(REPEAT_ID)
          aria-describedby=errors.described(REPEAT_ID)
          on:change=move |ev| {
            let picked = repeat_from_slug(&event_target_value(&ev));
            set(Box::new(move |form| {
              form.preset = picked;
              if picked == RepeatPreset::Custom && form.maybe_custom.is_none() {
                let weekday = parse_day(&form.start_day()).map(|day| weekday_to_proto(day.weekday()));
                form.maybe_custom = Some(RepeatCustom {
                  frequency: RepeatFrequency::Weekly,
                  interval: 1,
                  weekdays: weekday.into_iter().collect(),
                  end: RepeatEnd::Never,
                });
              }
            }));
          }
        >
          {REPEAT_MENU
            .into_iter()
            .map(|choice| view! {
              <option value=repeat_slug(choice) selected=move || preset.get() == choice>{move || i18n.t(repeat_key(choice))}</option>
            })
            .collect_view()}
        </select>
        <Show when=move || preset.get() == RepeatPreset::Custom && custom.with(Option::is_some) fallback=move || {
          (preset.get() == RepeatPreset::Custom).then(|| view! { <p class="muted-text small">{move || i18n.t("calendar-repeat-kept")}</p> })
        }>
          <fieldset class="cal-custom-repeat">
            <legend class="visually-hidden">{move || i18n.t("calendar-repeat-custom")}</legend>
            <div class="field-row">
              <label for="cal-repeat-interval">{move || i18n.t("calendar-repeat-every")}</label>
              <input
                id="cal-repeat-interval"
                class="input input-number"
                type="number"
                inputmode="numeric"
                min="1"
                max="999"
                prop:value=move || custom.with(|custom| custom.as_ref().map(|custom| custom.interval.to_string()).unwrap_or_default())
                on:input=move |ev| {
                  let interval: u32 = event_target_value(&ev).trim().parse().unwrap_or(0);
                  set(Box::new(move |form| {
                    if let Some(custom) = &mut form.maybe_custom {
                      custom.interval = interval;
                    }
                  }));
                }
              />
              <select
                class="input"
                aria-label=move || i18n.t("calendar-repeat-unit")
                on:change=move |ev| {
                  let frequency = frequency_from_slug(&event_target_value(&ev));
                  set(Box::new(move |form| {
                    if let Some(custom) = &mut form.maybe_custom {
                      custom.frequency = frequency;
                    }
                  }));
                }
              >
                {[RepeatFrequency::Daily, RepeatFrequency::Weekly, RepeatFrequency::Monthly, RepeatFrequency::Yearly]
                  .into_iter()
                  .map(|frequency| {
                    let count = move || custom.with(|custom| custom.as_ref().map_or(1, |custom| custom.interval as usize));
                    view! {
                      <option value=frequency_slug(frequency) selected=move || custom.with(|custom| custom.as_ref().is_some_and(|custom| custom.frequency == frequency))>
                        {move || i18n.t_count(frequency_unit_key(frequency), count())}
                      </option>
                    }
                  })
                  .collect_view()}
              </select>
            </div>
            <Show when=move || custom.with(|custom| custom.as_ref().is_some_and(|custom| custom.frequency == RepeatFrequency::Weekly)) fallback=|| ()>
              <div class="set-chips" role="group" aria-label=move || i18n.t("calendar-repeat-days")>
                {week
                  .into_iter()
                  .map(|weekday| {
                    let proto = weekday_to_proto(weekday);
                    let day_key = weekday_short_key(&proto);
                    let is_on = {
                      let proto = proto.clone();
                      move || custom.with(|custom| custom.as_ref().is_some_and(|custom| custom.weekdays.contains(&proto)))
                    };
                    view! {
                      <button
                        type="button"
                        class="set-chip"
                        aria-pressed=move || is_on().to_string()
                        on:click=move |_| {
                          let proto = proto.clone();
                          set(Box::new(move |form| {
                            if let Some(custom) = &mut form.maybe_custom {
                              toggle(&mut custom.weekdays, proto.clone());
                            }
                          }))
                        }
                      >
                        {move || i18n.t(day_key)}
                      </button>
                    }
                  })
                  .collect_view()}
              </div>
            </Show>
            <RepeatEndFields custom=custom form=form />
          </fieldset>
        </Show>
        <FieldError errors=errors field=REPEAT_ID />
      </div>
    </div>
  }
}

#[component]
fn RepeatEndFields(custom: Memo<Option<RepeatCustom>>, form: RwSignal<Option<EditorForm>>) -> impl IntoView {
  let i18n = use_i18n();
  let set_end = move |end: RepeatEnd| {
    form.update(|form| {
      if let Some(custom) = form.as_mut().and_then(|form| form.maybe_custom.as_mut()) {
        custom.end = end;
      }
    })
  };
  let end = move || custom.with(|custom| custom.as_ref().map(|custom| custom.end.clone()));
  view! {
    <div class="cal-repeat-end" role="radiogroup" aria-label=move || i18n.t("calendar-repeat-ends")>
      <label class="checkbox">
        <input type="radio" name="cal-repeat-end" prop:checked=move || matches!(end(), Some(RepeatEnd::Never)) on:change=move |_| set_end(RepeatEnd::Never) />
        <span>{move || i18n.t("calendar-repeat-end-never")}</span>
      </label>
      <label class="checkbox">
        <input
          type="radio"
          name="cal-repeat-end"
          prop:checked=move || matches!(end(), Some(RepeatEnd::AfterCount { .. }))
          on:change=move |_| set_end(RepeatEnd::AfterCount { count: 10 })
        />
        <span>{move || i18n.t("calendar-repeat-end-after")}</span>
        <input
          class="input input-number"
          type="number"
          inputmode="numeric"
          min="1"
          max="1000"
          aria-label=move || i18n.t("calendar-repeat-end-count")
          prop:value=move || match end() {
            Some(RepeatEnd::AfterCount { count }) => count.to_string(),
            _ => String::new(),
          }
          on:input=move |ev| set_end(RepeatEnd::AfterCount { count: event_target_value(&ev).trim().parse().unwrap_or(0) })
        />
        <span>{move || i18n.t_count("calendar-repeat-times", match end() { Some(RepeatEnd::AfterCount { count }) => count as usize, _ => 2 })}</span>
      </label>
      <label class="checkbox">
        <input
          type="radio"
          name="cal-repeat-end"
          prop:checked=move || matches!(end(), Some(RepeatEnd::OnDay { .. }))
          on:change=move |_| {
            let day = form.with_untracked(|form| form.as_ref().map(EditorForm::start_day).unwrap_or_default());
            set_end(RepeatEnd::OnDay { day });
          }
        />
        <span>{move || i18n.t("calendar-repeat-end-on")}</span>
        <input
          class="input"
          type="date"
          aria-label=move || i18n.t("calendar-repeat-end-day")
          prop:value=move || match end() {
            Some(RepeatEnd::OnDay { day }) => day,
            _ => String::new(),
          }
          on:change=move |ev| set_end(RepeatEnd::OnDay { day: event_target_value(&ev) })
        />
      </label>
    </div>
  }
}

/// The description with the Markdown toolbar of the composers (bold, italic, strike, lists, quote,
/// link, code): it edits the text as the phones' composers do (`composer_format`).
#[component]
fn DescriptionField(form: RwSignal<Option<EditorForm>>) -> impl IntoView {
  let i18n = use_i18n();
  let area = NodeRef::<html::Textarea>::new();
  let apply = move |format: Format| {
    let Some(element) = area.get_untracked() else {
      return;
    };
    let text = element.value();
    let start = element.selection_start().ok().flatten().unwrap_or(0);
    let end = element.selection_end().ok().flatten().unwrap_or(start);
    let edit = apply_format(&text, start, end, format);
    element.set_value(&edit.text);
    drop(element.set_selection_range(edit.selection_start, edit.selection_end));
    drop(element.focus());
    form.update(|form| {
      if let Some(form) = form {
        form.description = edit.text.clone();
      }
    });
  };
  // The composer's look: letters in the style they apply, the rest its line icons.
  let tool = move |format: Format, glyph: ToolGlyph, key: &'static str| {
    let content = match glyph {
      ToolGlyph::Letter(letter, class) => {
        view! { <span class=class aria-hidden="true">{letter}</span> }.into_any()
      },
      ToolGlyph::Icon(name) => view! { <Icon name=name /> }.into_any(),
    };
    view! {
      <button
        type="button"
        class="format-btn"
        aria-label=move || i18n.t(key)
        title=move || i18n.t(key)
        on:mousedown=|ev| ev.prevent_default()
        on:click=move |_| apply(format)
      >
        {content}
      </button>
    }
  };
  view! {
    <div class="cal-row cal-description">
      <Icon name=IconName::List />
      <div class="field grow">
        <label class="visually-hidden" for="cal-description">{move || i18n.t("calendar-field-description")}</label>
        <div class="format-toolbar cal-format" role="toolbar" aria-label=move || i18n.t("composer-format")>
          {tool(Format::Bold, ToolGlyph::Letter("B", "glyph-bold"), "format-bold")}
          {tool(Format::Italic, ToolGlyph::Letter("I", "glyph-italic"), "format-italic")}
          {tool(Format::Strike, ToolGlyph::Letter("S", "glyph-strike"), "format-strike")}
          <span class="format-sep" aria-hidden="true"></span>
          {tool(Format::Link, ToolGlyph::Icon(IconName::Link), "format-link")}
          {tool(Format::Numbered, ToolGlyph::Icon(IconName::ListNumbered), "format-numbered-list")}
          {tool(Format::Bulleted, ToolGlyph::Icon(IconName::List), "format-bulleted-list")}
          {tool(Format::Quote, ToolGlyph::Icon(IconName::Quote), "format-quote")}
          {tool(Format::Code, ToolGlyph::Icon(IconName::Code), "format-code")}
        </div>
        <textarea
          id="cal-description"
          class="input"
          rows="4"
          node_ref=area
          placeholder=move || i18n.t("calendar-description-placeholder")
          prop:value=move || form.with(|form| form.as_ref().map(|form| form.description.clone()).unwrap_or_default())
          on:input=move |ev| {
            let text = event_target_value(&ev);
            form.update(|form| {
              if let Some(form) = form {
                form.description = text;
              }
            });
          }
        ></textarea>
      </div>
    </div>
  }
}

/// Colour, "Show as", reminders, and for a meeting the lobby, co-hosts and notetaker.
#[component]
fn MoreOptions(
  form: RwSignal<Option<EditorForm>>,
  invitees: RwSignal<Vec<User>>,
  has_own_reminders: Memo<bool>,
  can_meet: Memo<bool>,
  errors: FormErrors,
  rules: Memo<ReminderRules>,
  is_encrypted: Memo<bool>,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let set = move |change: Box<dyn Fn(&mut EditorForm)>| {
    form.update(|form| {
      if let Some(form) = form {
        change(form);
      }
    })
  };
  let get = move |read: fn(&EditorForm) -> bool| form.with(|form| form.as_ref().is_some_and(read));
  let reminder_rows = Memo::new(move |_| {
    form.with(|form| {
      form
        .as_ref()
        .map(|form| form.reminders.clone())
        .unwrap_or_default()
    })
  });
  let is_day_based = Memo::new(move |_| get(EditorForm::is_day_based));
  let on_rows = Callback::new(move |rows: Vec<ReminderDraft>| {
    // Writes only the rows; the memo above reads them back.
    untrack(|| set(Box::new(move |form| form.reminders = rows.clone())));
  });
  let notetaker = Memo::new(move |_| notetaker_bot(state));
  view! {
    <div class="cal-more" id="cal-more">
      <fieldset class="field">
        <legend>{move || i18n.t("calendar-color")}</legend>
        <div class="cal-colors" role="radiogroup" aria-label=move || i18n.t("calendar-color")>
          <label class="cal-color-choice is-calendar">
            <input type="radio" name="cal-color" prop:checked=move || get(|form| form.maybe_color.is_none()) on:change=move |_| set(Box::new(|form| form.maybe_color = None)) />
            <span>{move || i18n.t("calendar-color-calendar")}</span>
          </label>
          {COLORS
            .into_iter()
            .map(|color| view! {
              <label class="cal-color-choice" style:--cal-color=color title=color>
                <input
                  type="radio"
                  name="cal-color"
                  aria-label=color
                  prop:checked=move || form.with(|form| form.as_ref().is_some_and(|form| form.maybe_color.as_deref() == Some(color)))
                  on:change=move |_| set(Box::new(move |form| form.maybe_color = Some(color.to_owned())))
                />
              </label>
            })
            .collect_view()}
        </div>
      </fieldset>
      <Show when=move || get(|form| form.kind == EntryKindView::Event) fallback=|| ()>
        <div class="field">
          <label for="cal-show-as">{move || i18n.t("calendar-show-as")}</label>
          <select
            id="cal-show-as"
            class="input"
            on:change=move |ev| {
              let show_as = show_as_from_slug(&event_target_value(&ev));
              set(Box::new(move |form| form.show_as = show_as));
            }
          >
            {[ShowAsView::Busy, ShowAsView::Tentative, ShowAsView::Free, ShowAsView::OutOfOffice]
              .into_iter()
              .map(|show_as| view! {
                <option value=show_as_slug(show_as) selected=move || form.with(|form| form.as_ref().is_some_and(|form| form.show_as == show_as))>
                  {move || i18n.t(show_as_key(show_as))}
                </option>
              })
              .collect_view()}
          </select>
        </div>
      </Show>
      <fieldset class="field">
        <legend>{move || i18n.t("calendar-reminders")}</legend>
        {move || has_own_reminders.get().then(|| view! { <p class="muted-text small">{move || i18n.t("calendar-reminders-own")}</p> })}
        <ReminderRows
          rows=reminder_rows
          on_change=on_rows
          is_day_based=is_day_based
          rules=rules
          errors=errors
          id_prefix=REMINDER_ID
          e_mail_note=is_encrypted
        />
      </fieldset>
      <Show when=move || can_meet.get() && get(|form| form.is_meeting) fallback=|| ()>
        <label class="checkbox">
          <input type="checkbox" prop:checked=move || get(|form| form.has_lobby) on:change=move |ev| {
            let is_on = event_target_checked(&ev);
            set(Box::new(move |form| form.has_lobby = is_on));
          } />
          <span>{move || i18n.t("schedule-lobby")}</span>
        </label>
        <p class="muted-text small">{move || i18n.t("schedule-lobby-hint")}</p>
        {move || notetaker.get().map(|_| view! {
          <label class="checkbox">
            <input type="checkbox" prop:checked=move || get(|form| form.has_notetaker) on:change=move |ev| {
              let is_on = event_target_checked(&ev);
              set(Box::new(move |form| form.has_notetaker = is_on));
            } />
            <span>{move || i18n.t("schedule-notetaker")}</span>
          </label>
          <p class="muted-text small">{move || i18n.t("schedule-notetaker-hint")}</p>
        })}
        <CoHosts form=form invitees=invitees />
      </Show>
    </div>
  }
}

/// Who hosts with the organizer: invited people the signed roster vouches for (#1720, #1926), as
/// in the schedule dialog.
#[component]
fn CoHosts(form: RwSignal<Option<EditorForm>>, invitees: RwSignal<Vec<User>>) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let people = Memo::new(move |_| {
    invitees.with(|list| {
      list
        .iter()
        .filter(|user| {
          !user.is_guest && !user.is_bot && state.read(|backend| backend.is_signed_member(user.id))
        })
        .cloned()
        .collect::<Vec<_>>()
    })
  });
  view! {
    <Show when=move || people.with(|people| !people.is_empty()) fallback=|| ()>
      <fieldset class="field">
        <legend>{move || i18n.t("schedule-co-hosts")}</legend>
        <ul class="invite-list">
          <For each=move || people.get() key=|user| user.id let:user>
            {
              let id = user.id;
              view! {
                <li>
                  <label class="checkbox">
                    <input
                      type="checkbox"
                      prop:checked=move || form.with(|form| form.as_ref().is_some_and(|form| form.co_hosts.contains(&id)))
                      on:change=move |ev| {
                        let is_on = event_target_checked(&ev);
                        form.update(|form| {
                          if let Some(form) = form {
                            form.co_hosts.retain(|host| *host != id);
                            if is_on {
                              form.co_hosts.push(id);
                            }
                          }
                        });
                      }
                    />
                    <span translate="no">{user.display_name.clone()}</span>
                  </label>
                </li>
              }
            }
          </For>
        </ul>
        <p class="muted-text small">{move || i18n.t("schedule-co-hosts-hint")}</p>
      </fieldset>
    </Show>
  }
}

// ---- The form's data -------------------------------------------------------------------------------

/// Why a meeting can't be made from the form.
enum MeetingRefusal {
  Form(Vec<crate::meetings::FormError>),
  /// A rule meetings can't repeat by (yearly, custom ones the form can't show).
  Repeat,
}

impl EditorForm {
  fn of(
    draft: &EntryDraft,
    maybe_calendar: Option<CalendarId>,
    is_meeting: bool,
    work_days: &[jiff::civil::Weekday],
  ) -> Self {
    let view = repeat_view(draft.maybe_rule.as_deref(), work_days);
    let (due_date, due_time) = match &draft.maybe_due {
      Some(DraftTime::Date { date }) => (date.clone(), String::new()),
      Some(DraftTime::Time { local, .. }) => match local.split_once('T') {
        Some((date, time)) => (date.to_owned(), time.get(..5).unwrap_or(time).to_owned()),
        None => (local.clone(), String::new()),
      },
      None => (String::new(), String::new()),
    };
    let maybe_zone = match &draft.maybe_timing {
      Some(DraftTiming::Timed { maybe_zone, .. }) => maybe_zone.clone(),
      _ => None,
    };
    Self {
      kind: draft.kind,
      title: draft.title.clone(),
      maybe_calendar,
      time: TimeFields::of(draft.maybe_timing.as_ref()),
      maybe_zone,
      preset: view.preset,
      maybe_custom: view.maybe_custom,
      maybe_rule: draft.maybe_rule.clone(),
      location: draft.maybe_location.clone().unwrap_or_default(),
      description: draft.maybe_description.clone().unwrap_or_default(),
      maybe_color: draft.maybe_color.clone().filter(|color| is_hex_color(color)),
      show_as: draft.show_as,
      reminders: draft.reminders.clone(),
      due_date,
      due_time,
      priority: draft.priority,
      is_done: draft.is_done,
      is_meeting,
      has_lobby: true,
      has_notetaker: false,
      co_hosts: Vec::new(),
      maybe_invited_space: None,
      externals: String::new(),
      sends_invitations_myself: false,
      maybe_meeting: draft.maybe_meeting,
      work_days: work_days.to_vec(),
    }
  }

  /// The first day: the start's, a task's due day.
  fn start_day(&self) -> String {
    match self.kind {
      EntryKindView::Event => self.time.start_date.clone(),
      EntryKindView::Task => self.due_date.clone(),
    }
  }

  /// The repeat rule the menu stands for.
  fn rule(&self) -> Result<Option<String>, RepeatProblem> {
    match (self.preset, &self.maybe_custom) {
      (RepeatPreset::Custom, Some(custom)) => {
        let custom = RepeatCustom {
          // A weekly rule without days repeats on the start's day.
          weekdays: if custom.frequency == RepeatFrequency::Weekly && custom.weekdays.is_empty() {
            parse_day(&self.start_day())
              .map(|day| weekday_to_proto(day.weekday()))
              .into_iter()
              .collect()
          } else {
            custom.weekdays.clone()
          },
          ..custom.clone()
        };
        custom_rule(
          &custom,
          self.time.is_all_day || self.kind == EntryKindView::Task,
          self.maybe_zone.as_deref(),
        )
        .map(Some)
      },
      (RepeatPreset::Custom, None) => Ok(self.maybe_rule.clone()),
      (preset, _) => preset_rule(preset, &self.work_days),
    }
  }

  /// A draft of nothing but this form's kind, for a new entry.
  /// Whether the reminders are days and times: an all-day event, or a task due on a day.
  fn is_day_based(&self) -> bool {
    match self.kind {
      EntryKindView::Event => self.time.is_all_day,
      EntryKindView::Task => self.due_time.trim().is_empty(),
    }
  }

  fn empty_draft(&self) -> EntryDraft {
    EntryDraft {
      kind: self.kind,
      title: String::new(),
      maybe_location: None,
      maybe_description: None,
      maybe_color: None,
      maybe_timing: None,
      maybe_due: None,
      priority: 0,
      is_done: false,
      assignees: Vec::new(),
      show_as: self.show_as,
      reminders: Vec::new(),
      maybe_rule: None,
      maybe_meeting: None,
    }
  }

  /// The draft to save: `base` (the saved entry's, which keeps what the editor doesn't show) with
  /// this form's fields. A team calendar's reminders stay as they are (the user's own choice goes
  /// to account data).
  fn to_draft(
    &self,
    base: &EntryDraft,
    maybe_rule: Option<String>,
    assignees: &[User],
    is_team: bool,
  ) -> EntryDraft {
    let mut draft = base.clone();
    draft.kind = self.kind;
    draft.title = self.title.trim().to_owned();
    draft.maybe_location = non_empty(&self.location);
    draft.maybe_description = non_empty(&self.description);
    draft.maybe_color = self.maybe_color.clone();
    draft.show_as = self.show_as;
    draft.maybe_rule = maybe_rule;
    if !is_team {
      draft.reminders = converted_rows(&self.reminders, self.is_day_based());
    }
    match self.kind {
      EntryKindView::Event => {
        draft.maybe_timing = Some(self.time.timing(self.maybe_zone.clone()));
      },
      EntryKindView::Task => {
        draft.maybe_due = match (self.due_date.trim(), self.due_time.trim()) {
          ("", _) => None,
          (date, "") => Some(DraftTime::Date {
            date: date.to_owned(),
          }),
          (date, time) => Some(DraftTime::Time {
            local: format!("{date}T{time}"),
            maybe_zone: self.maybe_zone.clone(),
          }),
        };
        draft.priority = self.priority;
        draft.is_done = self.is_done;
        if is_team {
          draft.assignees = assignees
            .iter()
            .filter(|user| !user.is_guest)
            .map(|user| user.id)
            .collect();
        }
      },
    }
    draft
  }

  /// The meeting the form schedules (docs/calendar.md §6.1): through the schedule dialog's form, so
  /// a meeting from the calendar is checked and made as every meeting is.
  fn meeting_form(
    &self,
    invitees: &[User],
    maybe_notetaker: Option<UserId>,
  ) -> Result<ScheduleForm, MeetingRefusal> {
    let mut form = ScheduleForm::new(format!("{}T{}", self.time.start_date, self.time.start_time));
    form.title = self.title.trim().to_owned();
    form.description = self.description.clone();
    form.duration_minutes = self
      .time
      .length_minutes()
      .and_then(|minutes| u32::try_from(minutes).ok())
      .unwrap_or(0);
    form.members = invitees
      .iter()
      .filter(|user| !user.is_bot)
      .map(|user| user.id)
      .collect();
    form.has_lobby = self.has_lobby;
    form.maybe_notetaker = maybe_notetaker;
    form.co_hosts = self.co_hosts.clone();
    form.maybe_invited_space = self.maybe_invited_space;
    form.externals = external_invitees(&self.externals);
    form.sends_invitations_myself = self.sends_invitations_myself;
    let custom = match (self.preset, &self.maybe_custom) {
      (RepeatPreset::Never, _) => None,
      (RepeatPreset::Daily, _) => Some(RepeatCustom {
        frequency: RepeatFrequency::Daily,
        interval: 1,
        weekdays: Vec::new(),
        end: RepeatEnd::Never,
      }),
      (RepeatPreset::Weekly, _) => Some(RepeatCustom {
        frequency: RepeatFrequency::Weekly,
        interval: 1,
        weekdays: parse_day(&self.time.start_date)
          .map(|day| weekday_to_proto(day.weekday()))
          .into_iter()
          .collect(),
        end: RepeatEnd::Never,
      }),
      (RepeatPreset::EveryWorkingDay, _) => Some(RepeatCustom {
        frequency: RepeatFrequency::Weekly,
        interval: 1,
        weekdays: self.work_days.iter().copied().map(weekday_to_proto).collect(),
        end: RepeatEnd::Never,
      }),
      (RepeatPreset::Monthly, _) => Some(RepeatCustom {
        frequency: RepeatFrequency::Monthly,
        interval: 1,
        weekdays: Vec::new(),
        end: RepeatEnd::Never,
      }),
      (RepeatPreset::Custom, Some(custom)) => Some(custom.clone()),
      (RepeatPreset::Yearly | RepeatPreset::Custom, _) => return Err(MeetingRefusal::Repeat),
    };
    if let Some(custom) = custom {
      let repeat = match custom.frequency {
        RepeatFrequency::Daily => Repeat::Daily,
        RepeatFrequency::Weekly => Repeat::Weekly,
        RepeatFrequency::Monthly => Repeat::Monthly,
        RepeatFrequency::Yearly => return Err(MeetingRefusal::Repeat),
      };
      form.set_repeat(repeat);
      form.interval = custom.interval;
      if repeat != Repeat::Monthly && !custom.weekdays.is_empty() {
        form.weekdays = monday_first(&custom.weekdays);
      }
      match custom.end {
        RepeatEnd::Never => form.ends = SeriesEnd::Never,
        RepeatEnd::AfterCount { count } => {
          form.ends = SeriesEnd::AfterCount;
          form.count = count;
        },
        RepeatEnd::OnDay { day } => {
          form.ends = SeriesEnd::OnDate;
          form.until = day;
        },
      }
    }
    Ok(form)
  }
}

/// E-mail invitees from the field, one per line or separated by commas: `Name <address>` or the
/// address alone.
fn external_invitees(text: &str) -> Vec<teamcraft_client_api::meeting_edits::ExternalInvitee> {
  text
    .split(['\n', ',', ';'])
    .map(str::trim)
    .filter(|line| !line.is_empty())
    .map(|line| match (line.rfind('<'), line.rfind('>')) {
      (Some(open), Some(close)) if open < close => teamcraft_client_api::meeting_edits::ExternalInvitee {
        email: line[open + 1..close].trim().to_owned(),
        name: line[..open].trim().trim_matches('"').to_owned(),
      },
      _ => teamcraft_client_api::meeting_edits::ExternalInvitee {
        email: line.to_owned(),
        name: String::new(),
      },
    })
    .collect()
}

/// The notetaker the user may ask into a meeting's calls (e2ee.md §8.2), as the schedule dialog
/// finds it.
fn notetaker_bot(state: crate::state::AppState) -> Option<UserId> {
  state.read(|backend| {
    let policy = backend.notetaker_policy()?;
    let me = backend.me();
    let may_ask = crate::notetaker::may_ask_in(
      &policy,
      !me.is_guest && !me.is_bot,
      backend.can_manage_integration_sources(),
    );
    policy.active_bot().filter(|_| may_ask)
  })
}

fn monday_first(days: &[WeekdayProto]) -> [bool; 7] {
  let mut week = [false; 7];
  for day in days {
    if let Some(weekday) = teamcraft_client_api::calendar::rrule::weekday_from_proto(day) {
      week[usize::from(weekday.to_monday_zero_offset().unsigned_abs())] = true;
    }
  }
  week
}

fn toggle(days: &mut Vec<WeekdayProto>, day: WeekdayProto) {
  if let Some(at) = days.iter().position(|existing| *existing == day) {
    days.remove(at);
  } else {
    days.push(day);
  }
}

fn non_empty(text: &str) -> Option<String> {
  let text = text.trim();
  (!text.is_empty()).then(|| text.to_owned())
}

/// The bucket of the priority select a stored priority falls in.
fn priority_bucket(priority: u8) -> u8 {
  match priority {
    0 => 0,
    1..=4 => 1,
    5 => 5,
    _ => 9,
  }
}

/// The errors at their fields, in the order of the fields (forms.md).
fn in_field_order(mut found: Vec<(&'static str, String)>) -> FieldErrors {
  const ORDER: [&str; 8] = [
    ZONE_ID,
    TITLE_ID,
    CALENDAR_ID,
    INVITEES_ID,
    START_ID,
    END_ID,
    DUE_ID,
    REPEAT_ID,
  ];
  found.sort_by_key(|(field_id, _)| {
    ORDER
      .iter()
      .position(|known| known == field_id)
      .unwrap_or(ORDER.len())
  });
  let mut errors = FieldErrors::new();
  for (field_id, message) in found {
    errors.push(field_id, message);
  }
  errors
}

fn draft_problem(i18n: I18n, problem: DraftProblem, kind: EntryKindView) -> (&'static str, String) {
  let start = if kind == EntryKindView::Task {
    DUE_ID
  } else {
    START_ID
  };
  match problem {
    DraftProblem::EmptyTitle => (TITLE_ID, i18n.t("calendar-error-title")),
    DraftProblem::TitleTooLong { max } => (
      TITLE_ID,
      i18n.t_with("calendar-error-title-long", &[("max", &max.to_string())]),
    ),
    DraftProblem::InvalidTime { field } => match field {
      DraftField::Title => (TITLE_ID, i18n.t("calendar-error-title")),
      DraftField::Start => (start, i18n.t("calendar-error-start")),
      DraftField::End => (END_ID, i18n.t("calendar-error-end")),
      DraftField::Due => (DUE_ID, i18n.t("calendar-error-due")),
      DraftField::Zone => (ZONE_ID, i18n.t("calendar-error-zone")),
      DraftField::Rule => (REPEAT_ID, i18n.t("calendar-error-repeat")),
    },
    DraftProblem::EndBeforeStart => (END_ID, i18n.t("calendar-error-end-before-start")),
    DraftProblem::UnknownZone => (ZONE_ID, i18n.t("calendar-error-zone")),
    DraftProblem::InvalidRule => (REPEAT_ID, i18n.t("calendar-error-repeat")),
    DraftProblem::MissingTime => (start, i18n.t("calendar-error-start")),
    // At their rows (`reminder_errors`); the editor leaves them out before it gets here.
    DraftProblem::InvalidReminder { .. } | DraftProblem::TooManyReminders { .. } => {
      (REMINDER_ID, i18n.t("calendar-reminder-error-unknown"))
    },
  }
}

fn meeting_problems(i18n: I18n, refusal: MeetingRefusal) -> Vec<(&'static str, String)> {
  use crate::meetings::FormField;
  match refusal {
    MeetingRefusal::Repeat => vec![(REPEAT_ID, i18n.t("calendar-error-meeting-repeat"))],
    MeetingRefusal::Form(problems) => problems
      .into_iter()
      .map(|problem| {
        let field_id = match problem.field() {
          FormField::Title => TITLE_ID,
          FormField::Start | FormField::Duration => START_ID,
          FormField::Externals => EXTERNALS_ID,
          FormField::Interval | FormField::Weekdays | FormField::Count | FormField::Until => REPEAT_ID,
        };
        let detail = match &problem {
          crate::meetings::FormError::InvalidEmail(email) => email.clone(),
          _ => String::new(),
        };
        (field_id, i18n.t_with(error_key(&problem), &[("email", &detail)]))
      })
      .collect(),
  }
}

fn repeat_problem_key(problem: RepeatProblem) -> &'static str {
  match problem {
    RepeatProblem::InvalidInterval => "calendar-error-interval",
    RepeatProblem::InvalidCount => "calendar-error-count",
    RepeatProblem::InvalidEndDay => "calendar-error-until",
    RepeatProblem::NoWorkDays => "calendar-error-no-work-days",
  }
}

const REPEAT_MENU: [RepeatPreset; 7] = [
  RepeatPreset::Never,
  RepeatPreset::EveryWorkingDay,
  RepeatPreset::Daily,
  RepeatPreset::Weekly,
  RepeatPreset::Monthly,
  RepeatPreset::Yearly,
  RepeatPreset::Custom,
];

fn repeat_slug(preset: RepeatPreset) -> &'static str {
  match preset {
    RepeatPreset::Never => "never",
    RepeatPreset::EveryWorkingDay => "working-days",
    RepeatPreset::Daily => "daily",
    RepeatPreset::Weekly => "weekly",
    RepeatPreset::Monthly => "monthly",
    RepeatPreset::Yearly => "yearly",
    RepeatPreset::Custom => "custom",
  }
}

fn repeat_from_slug(slug: &str) -> RepeatPreset {
  REPEAT_MENU
    .into_iter()
    .find(|preset| repeat_slug(*preset) == slug)
    .unwrap_or(RepeatPreset::Never)
}

fn repeat_key(preset: RepeatPreset) -> &'static str {
  match preset {
    RepeatPreset::Never => "calendar-repeat-never",
    RepeatPreset::EveryWorkingDay => "calendar-repeat-working-days",
    RepeatPreset::Daily => "calendar-repeat-daily",
    RepeatPreset::Weekly => "calendar-repeat-weekly",
    RepeatPreset::Monthly => "calendar-repeat-monthly",
    RepeatPreset::Yearly => "calendar-repeat-yearly",
    RepeatPreset::Custom => "calendar-repeat-custom",
  }
}

fn frequency_slug(frequency: RepeatFrequency) -> &'static str {
  match frequency {
    RepeatFrequency::Daily => "daily",
    RepeatFrequency::Weekly => "weekly",
    RepeatFrequency::Monthly => "monthly",
    RepeatFrequency::Yearly => "yearly",
  }
}

fn frequency_from_slug(slug: &str) -> RepeatFrequency {
  match slug {
    "daily" => RepeatFrequency::Daily,
    "monthly" => RepeatFrequency::Monthly,
    "yearly" => RepeatFrequency::Yearly,
    _ => RepeatFrequency::Weekly,
  }
}

fn frequency_unit_key(frequency: RepeatFrequency) -> &'static str {
  match frequency {
    RepeatFrequency::Daily => "calendar-unit-days",
    RepeatFrequency::Weekly => "calendar-unit-weeks",
    RepeatFrequency::Monthly => "calendar-unit-months",
    RepeatFrequency::Yearly => "calendar-unit-years",
  }
}

pub fn weekday_short_key(day: &WeekdayProto) -> &'static str {
  match day {
    WeekdayProto::Monday => "weekday-mon",
    WeekdayProto::Tuesday => "weekday-tue",
    WeekdayProto::Wednesday => "weekday-wed",
    WeekdayProto::Thursday => "weekday-thu",
    WeekdayProto::Friday => "weekday-fri",
    WeekdayProto::Saturday => "weekday-sat",
    _ => "weekday-sun",
  }
}

fn show_as_slug(show_as: ShowAsView) -> &'static str {
  match show_as {
    ShowAsView::Busy => "busy",
    ShowAsView::Tentative => "tentative",
    ShowAsView::Free => "free",
    ShowAsView::OutOfOffice => "out-of-office",
  }
}

fn show_as_from_slug(slug: &str) -> ShowAsView {
  match slug {
    "tentative" => ShowAsView::Tentative,
    "free" => ShowAsView::Free,
    "out-of-office" => ShowAsView::OutOfOffice,
    _ => ShowAsView::Busy,
  }
}

fn show_as_key(show_as: ShowAsView) -> &'static str {
  match show_as {
    ShowAsView::Busy => "calendar-show-busy",
    ShowAsView::Tentative => "calendar-show-tentative",
    ShowAsView::Free => "calendar-show-free",
    ShowAsView::OutOfOffice => "calendar-show-out-of-office",
  }
}

/// "30 min", "1 h 30 min", "2 days".
pub fn length_text(i18n: I18n, minutes: i64) -> String {
  let minutes = minutes.max(0);
  let count = |value: i64| usize::try_from(value).unwrap_or(0);
  if minutes >= 1440 && minutes % 1440 == 0 {
    return i18n.t_count("calendar-length-days", count(minutes / 1440));
  }
  match (minutes / 60, minutes % 60) {
    (0, rest) => i18n.t_count("calendar-length-minutes", count(rest)),
    (hours, 0) => i18n.t_count("calendar-length-hours", count(hours)),
    (hours, rest) => i18n.t_with(
      "calendar-length-hours-minutes",
      &[("hours", &hours.to_string()), ("minutes", &rest.to_string())],
    ),
  }
}

/// What a description tool shows (the composer's toolbar draws the same).
#[derive(Clone, Copy)]
enum ToolGlyph {
  Letter(&'static str, &'static str),
  Icon(IconName),
}

#[cfg(test)]
mod tests {
  use jiff::civil::{Weekday, date};
  use teamcraft_client_api::calendar::screen::new_draft;
  use teamcraft_client_api::calendar::settings::CalendarSettings;

  use super::*;

  const WORK_DAYS: [Weekday; 5] = [
    Weekday::Monday,
    Weekday::Tuesday,
    Weekday::Wednesday,
    Weekday::Thursday,
    Weekday::Friday,
  ];

  #[test]
  fn an_untouched_form_saves_the_draft_it_was_filled_with() {
    let mut draft = new_draft(
      EntryKindView::Event,
      date(2026, 12, 3).at(10, 0, 0, 0),
      Some("Europe/Berlin".into()),
      &CalendarSettings::default(),
    );
    draft.title = "Meeting A".into();
    draft.maybe_rule = Some("FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR".into());
    let form = EditorForm::of(&draft, None, false, &WORK_DAYS);
    assert_eq!(form.preset, RepeatPreset::EveryWorkingDay);
    let rule = form.rule().unwrap();
    assert_eq!(form.to_draft(&draft, rule, &[], false), draft);
  }

  #[test]
  fn team_calendars_keep_the_shared_reminders() {
    let draft = new_draft(
      EntryKindView::Event,
      date(2026, 12, 3).at(10, 0, 0, 0),
      None,
      &CalendarSettings::default(),
    );
    let mut form = EditorForm::of(&draft, None, false, &WORK_DAYS);
    form.reminders = vec![ReminderDraft::app_before_minutes(60)];
    assert_eq!(form.to_draft(&draft, None, &[], true).reminders, draft.reminders);
    assert_eq!(
      form.to_draft(&draft, None, &[], false).reminders,
      vec![ReminderDraft::app_before_minutes(60)]
    );
  }

  #[test]
  fn meetings_repeat_as_the_schedule_dialog_can() {
    let draft = new_draft(
      EntryKindView::Event,
      date(2026, 12, 3).at(10, 0, 0, 0),
      None,
      &CalendarSettings::default(),
    );
    let mut form = EditorForm::of(&draft, None, true, &WORK_DAYS);
    form.preset = RepeatPreset::EveryWorkingDay;
    let meeting = form.meeting_form(&[], None).ok().unwrap();
    assert_eq!(meeting.repeat, Repeat::Weekly);
    assert_eq!(meeting.weekdays, [true, true, true, true, true, false, false]);
    assert_eq!(meeting.duration_minutes, 30);
    form.preset = RepeatPreset::Yearly;
    assert!(matches!(
      form.meeting_form(&[], None),
      Err(MeetingRefusal::Repeat)
    ));
  }

  #[test]
  fn priorities_fall_into_the_menu() {
    assert_eq!(priority_bucket(0), 0);
    assert_eq!(priority_bucket(3), 1);
    assert_eq!(priority_bucket(5), 5);
    assert_eq!(priority_bucket(7), 9);
  }
}
