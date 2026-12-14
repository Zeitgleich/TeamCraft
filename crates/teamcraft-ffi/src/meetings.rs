//! Scheduling, changing, cancelling and starting meetings in the apps (#1841), as desktop and web
//! do it (`teamcraft-ui`'s meetings view, docs/meetings.md): the server saves the meeting, then the
//! organizer's device sets up the meeting chat's encryption group with the invitees by where each
//! comes from (`InviteeList`, #1726), founded anchored with the meeting (#1747), and keeps the
//! signed admitters current (#1103). The apps show the form and the list; the decisions are the
//! core's (`teamcraft_client_api::meeting_edits`) and are made here.
//!
//! Robustness (robustness.md): a create or "Meet now" carries the form's request key, so a retry
//! after a lost answer makes no second meeting. An edit that takes people off notes them before the
//! save is sent ([`PENDING_EDITS_KEY`]): if the answer is lost or the app dies before the group
//! changed, the next [`Engine::apply_meeting_list`] finishes it from the list. The chat setup itself
//! notes its progress in the core and is finished on a later sync when cut short.

use std::collections::HashMap;

use teamcraft_client_api::backend::ChatBackend;
use teamcraft_client_api::meeting_edits::{
  ADMITTERS_SYNC_INTERVAL_MS, DraftProblem, ExternalInvitee, MeetingDraft, PendingEdit, Repeat, RepeatRule,
  SeriesEnd, admitters_due, invited_users, invitee_change, noting_pending_edit, plan_reconcile,
};
use teamcraft_client_api::meeting_hosts::co_hosts_from_dialog;
use teamcraft_client_api::meeting_invitees::{ChatInvitees, added_users, attending_users, saved_change};
use teamcraft_client_api::meeting_links::with_verifier;
use teamcraft_client_api::meeting_rows::{
  MeetingActions, PAST_LIST_LIMIT, PAST_LOOKBACK_MS, RowFacts, past_meetings,
};
use teamcraft_client_api::meeting_schedule::{MeetingSchedule, MeetingTimes, ScheduleEdit, ScheduleNote};
use teamcraft_client_api::notetaker::may_ask_in;
use teamcraft_core::client::{guest_link_fragment, note_meeting_setup_owed};
use teamcraft_core::clock::{Clock as _, SystemClock};
use teamcraft_core::meeting_invitees::InviteeList;
use teamcraft_core::records;
use teamcraft_core::store::Table;
use teamcraft_core::ui_backend::CoreCommand;
use teamcraft_proto::{
  CancelScope, CreateInstantMeetingRequest, IdempotencyKey, ListMeetingsResponse, MailLanguage,
  MeetingControlAction, MeetingControlRequest, MeetingId, MeetingResponse, NotetakerRequest, NotetakerScope,
  RestoreMeetingRequest, SpaceId, UnixMillis, UserId,
};

use crate::bridge::{from_json, to_json};
use crate::engine::{Engine, parse_id, parse_ids};
use crate::error::TeamCraftError;
use crate::reads::Reads;

/// Where the edits whose chat change is still owed are kept (`SyncState`).
const PENDING_EDITS_KEY: &str = "meeting_edits_pending";
/// How far back the upkeep's list reaches: meetings that ended this recently are still listed, as
/// on desktop.
const LIST_LOOKBACK_MS: i64 = 60 * 60_000;
const LIST_LIMIT: u32 = 100;

/// The schedule form of the apps, as desktop and web have it: one meeting or a series, invited
/// members and e-mail addresses, co-hosts, the notetaker and the lobby. Checked by the core's one
/// validation (`teamcraft_client_api::meeting_edits::MeetingDraft`).
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct MeetingForm {
  pub title: String,
  pub description: String,
  pub starts_at_ms: i64,
  /// The user's offset from UTC at the start, in minutes (east positive): a series' days of the
  /// week are the user's local days. The app sets it with the start (and after
  /// [`crate::TeamCraft::meeting_edit_form`], which can't know the time zone).
  pub utc_offset_minutes: i32,
  pub duration_minutes: u32,
  /// The invited members, the organizer and the notetaker left out.
  pub invitee_user_ids: Vec<String>,
  /// People invited by e-mail address.
  pub external_invitees: Vec<MeetingExternalInvitee>,
  /// "I send the invitations from my own mail program" (docs/meetings.md, "Invitations from your
  /// own mail"): the server mails the e-mail invitees nothing; the app offers "Send by e-mail".
  #[uniffi(default = false)]
  pub sends_invitations_myself: bool,
  /// "Everyone in Space A" (docs/calendar.md §6.2): the space's ID. Set when the meeting is
  /// scheduled (choosing a team calendar preselects its space); an edit keeps it.
  #[uniffi(default = None)]
  pub maybe_invited_space_id: Option<String>,
  pub repeat_rule: MeetingRepeatForm,
  pub has_lobby: bool,
  /// "Notetaker joins the calls" ticked: the notetaker of [`crate::TeamCraft::meeting_notetaker`].
  pub maybe_notetaker_user_id: Option<String>,
  /// Invited members who host with the organizer (#1720), signed by this device once saved.
  pub co_host_user_ids: Vec<String>,
  /// Made with a new form and kept for every submit of it, so a retry after a lost answer
  /// schedules the meeting once. `None` in an edit's form.
  pub maybe_request_key: Option<String>,
}

/// Somebody invited by e-mail address; the name may be empty.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct MeetingExternalInvitee {
  pub email: String,
  pub name: String,
}

/// How the meeting repeats: every `interval` days, weeks or months, on which days, until when.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct MeetingRepeatForm {
  pub frequency: MeetingRepeat,
  /// Every n-th day, week or month (1 to 100).
  pub interval: u32,
  /// Seven entries, Monday first: the days a daily or weekly series meets on.
  pub weekdays: Vec<bool>,
  pub ends: MeetingSeriesEnd,
  /// Number of meetings of a series that ends after a count (1 to 1000).
  pub count: u32,
  /// The last second of the last day of a series that ends on a date, in the user's time zone.
  pub maybe_until_ms: Option<i64>,
  /// The series leaves out the region's public holidays (#1053).
  pub skips_holidays: bool,
}

/// How often a meeting repeats.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum MeetingRepeat {
  Never,
  Daily,
  Weekly,
  Monthly,
}

/// How a series ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum MeetingSeriesEnd {
  Never,
  AfterCount,
  OnDate,
}

/// Why a form can't be saved; the app shows each at its field.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum MeetingFormProblem {
  MissingTitle,
  StartInThePast,
  InvalidDuration,
  InvalidInterval,
  NoWeekday,
  /// The start isn't on one of the chosen days.
  StartOffWeekdays,
  InvalidCount,
  InvalidUntil,
  UntilBeforeStart,
  /// One of the e-mail invitees can't be an address.
  InvalidEmail {
    email: String,
  },
}

/// A meeting the server saved, for the app to show and join.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct SavedMeeting {
  pub meeting_id: String,
  pub conversation_id: String,
  pub title: String,
  pub starts_at_ms: i64,
  pub ends_at_ms: i64,
  /// The link for members of the workspace (guests get personal links).
  pub join_url: String,
}

/// How saving a form went.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum MeetingSave {
  Saved {
    meeting: SavedMeeting,
  },
  /// Nothing was sent: the form has these problems.
  Refused {
    problems: Vec<MeetingFormProblem>,
  },
}

/// What a cancel takes away.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum MeetingCancelScope {
  /// The whole meeting (the only scope of one that doesn't repeat).
  Series,
  /// One occurrence of a repeating meeting.
  Occurrence,
  /// The occurrence and every one after it.
  Following,
}

/// What a meeting's row offers the user now (`teamcraft_client_api::meeting_rows`, as desktop).
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Record)]
pub struct MeetingRowActions {
  /// "Copy link": while the meeting is still to come or runs.
  pub can_copy_link: bool,
  /// "Edit" and "Cancel": its organizer, while it is still to come or runs.
  pub can_change: bool,
  /// Take the cancellation back (of the meeting or of this occurrence).
  pub can_restore: bool,
  /// "Remove" a cancelled meeting from the lists.
  pub can_hide: bool,
  /// "Invite guests": a one-time guest link and the organizer's code, for organizer and co-hosts.
  pub can_invite_guests: bool,
  /// "New meeting link": its organizer only.
  pub can_renew_link: bool,
}

/// A meeting the user organizes, as its edit form opens.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct MeetingEditForm {
  pub form: MeetingForm,
  /// The meeting repeats: the form changes the series, the cancel asks which meetings.
  pub is_repeating: bool,
}

/// A new form: 30 minutes at the next full hour with some lead, with a lobby and a request key.
/// `utc_offset_minutes` is the user's offset from UTC at that start.
#[uniffi::export]
pub fn new_meeting_form(now_ms: i64, utc_offset_minutes: i32) -> MeetingForm {
  form_of(&MeetingDraft::new(now_ms, utc_offset_minutes))
}

/// `form` repeating `frequency`, with the days that go with it: every day for a daily series, the
/// start's day for a weekly one (as desktop's dialog picks them).
#[uniffi::export]
pub fn meeting_form_with_repeat(
  form: MeetingForm,
  frequency: MeetingRepeat,
) -> Result<MeetingForm, TeamCraftError> {
  let mut draft = draft_of(&form)?;
  draft.set_repeat(repeat_of(frequency));
  Ok(form_of(&draft))
}

/// What keeps `form` from being saved now, in the order of the fields. `maybe_saved_start_ms` is
/// the saved start of a meeting being edited (unchanged, it may lie in the past).
#[uniffi::export]
pub fn meeting_form_problems(
  form: MeetingForm,
  now_ms: i64,
  maybe_saved_start_ms: Option<i64>,
) -> Vec<MeetingFormProblem> {
  match draft_of(&form) {
    Ok(draft) => problems_of(&draft.problems(now_ms, maybe_saved_start_ms)),
    // Malformed IDs are the app's bug, not the user's: the save reports them.
    Err(_) => Vec::new(),
  }
}

/// What the row of a meeting offers, from what the app's list has of it: `is_organizer` (the user
/// organizes it), `is_co_host` (the list's co-hosts name the user), whether it or only this occurrence is cancelled, whether it ended or was cancelled
/// (`status` other than scheduled, or `ends_at_ms` passed) and when it ends, at `now_ms` (the
/// server's clock where the app has it).
#[uniffi::export]
pub fn meeting_row_actions(
  is_organizer: bool,
  is_co_host: bool,
  is_cancelled: bool,
  is_occurrence_cancelled: bool,
  is_ended: bool,
  ends_at_ms: i64,
  now_ms: i64,
) -> MeetingRowActions {
  let actions = MeetingActions::from_facts(
    RowFacts {
      is_organizer,
      is_co_host,
      is_cancelled,
      is_occurrence_cancelled,
      is_over: is_cancelled || is_ended || ends_at_ms <= now_ms,
      ends_at: ends_at_ms,
    },
    now_ms,
  );
  MeetingRowActions {
    can_copy_link: actions.can_copy_link,
    can_change: actions.can_change,
    can_restore: actions.can_restore,
    can_hide: actions.can_hide,
    can_invite_guests: actions.can_invite_guests,
    can_renew_link: actions.can_renew_link,
  }
}

impl Engine {
  /// Schedules `form` (in the space `maybe_space_id`, where it is listed) and sets up its chat with
  /// the members invited here, from this request and never the server's member list.
  pub(crate) async fn schedule_meeting(
    &mut self,
    form: &MeetingForm,
    maybe_space_id: Option<&str>,
  ) -> Result<MeetingSave, TeamCraftError> {
    let draft = draft_of(form)?.with_language(self.backend()?.viewer_mail_language());
    self.check_notetaker(&draft)?;
    let mut request = match draft.to_request(SystemClock.now_ms()) {
      Ok(request) => request,
      Err(problems) => {
        return Ok(MeetingSave::Refused {
          problems: problems_of(&problems),
        });
      },
    };
    request.maybe_space = maybe_space_id.map(parse_id::<SpaceId>).transpose()?;
    let meeting: MeetingResponse = from_json(
      &self
        .api_request("POST", "/meetings", Some(to_json(&request)?))
        .await?,
    )?;
    let invitees = InviteeList::Chosen {
      added: invited_users(&request),
      kept: Vec::new(),
    };
    let set_up = self.owed_chat_setup(&meeting, invitees)?;
    self
      .run_commands(vec![
        set_up,
        // The lobby as the organizer chose it here, never as the server reports it, decides
        // whether this device lets guests of the link in by itself (#987).
        CoreCommand::NoteMeetingLobby {
          meeting: meeting.id,
          has_lobby: request.has_lobby,
        },
        // The schedule as chosen here, never as the server reports it later, bounds the
        // admitters' validity (#1919).
        CoreCommand::NoteMeetingSchedule {
          meeting: meeting.id,
          note: ScheduleNote::Scheduled {
            schedule: MeetingSchedule::scheduled(&request),
          },
        },
        sync_admitters(&meeting),
      ])
      .await?;
    self.note_admitters_synced(meeting.id);
    // Queued behind the chat's setup, so it goes into the group the notetaker is in.
    if draft.maybe_notetaker.is_some() {
      self
        .backend()?
        .request_notetaker(meeting.conversation_id, every_call());
    }
    self.change_co_hosts(&meeting, &draft.co_hosts).await?;
    Ok(MeetingSave::Saved {
      meeting: saved(&meeting),
    })
  }

  /// "Meet now": a meeting that starts at once, with nobody invited yet; its chat is set up with
  /// the organizer alone. `request_key` (hex, made once per tap) makes a retry return the same one.
  pub(crate) async fn start_meeting_now(
    &mut self,
    maybe_title: Option<String>,
    maybe_space_id: Option<&str>,
    request_key: &str,
  ) -> Result<SavedMeeting, TeamCraftError> {
    let request = CreateInstantMeetingRequest {
      maybe_title: maybe_title
        .map(|title| title.trim().to_owned())
        .filter(|title| !title.is_empty()),
      invitees: Vec::new(),
      maybe_space: maybe_space_id.map(parse_id::<SpaceId>).transpose()?,
      maybe_idempotency_key: Some(request_key_of(request_key)?),
    };
    let meeting: MeetingResponse = from_json(
      &self
        .api_request("POST", "/meetings/instant", Some(to_json(&request)?))
        .await?,
    )?;
    let set_up = self.owed_chat_setup(
      &meeting,
      InviteeList::Chosen {
        added: Vec::new(),
        kept: Vec::new(),
      },
    )?;
    self
      .run_commands(vec![
        set_up,
        // The times the server gave the meeting just started, bounded, are its schedule from here
        // (#1919).
        CoreCommand::NoteMeetingSchedule {
          meeting: meeting.id,
          note: ScheduleNote::Started {
            server_times: MeetingTimes::of(&meeting),
          },
        },
        sync_admitters(&meeting),
      ])
      .await?;
    self.note_admitters_synced(meeting.id);
    Ok(saved(&meeting))
  }

  /// The edit form of the meeting `meeting_id`, as the server has it now; only its organizer edits.
  pub(crate) async fn meeting_edit_form(&self, meeting_id: &str) -> Result<MeetingEditForm, TeamCraftError> {
    let me = self.backend()?.me().id;
    let meeting = self.own_meeting(meeting_id, me).await?;
    let draft =
      MeetingDraft::from_meeting(&meeting, me, 0).with_notetaker(askable_notetaker(self.backend()?));
    Ok(MeetingEditForm {
      form: form_of(&draft),
      is_repeating: meeting.maybe_recurrence.is_some(),
    })
  }

  /// Saves an edit and, once the server took it, brings the meeting chat's group in line: the
  /// members the organizer added here go in as its own choice, those carried over only where the
  /// signed list names them, and those taken off are removed with a key-rotating commit (e2ee.md
  /// §4.6, "Meeting chats").
  pub(crate) async fn save_meeting_edit(
    &mut self,
    meeting_id: &str,
    form: &MeetingForm,
  ) -> Result<MeetingSave, TeamCraftError> {
    let me = self.backend()?.me().id;
    // Diffed against the meeting as the server has it now, not a list the app showed earlier.
    let before = self.own_meeting(meeting_id, me).await?;
    let draft = draft_of(form)?.with_language(self.backend()?.viewer_mail_language());
    self.check_notetaker(&draft)?;
    let request = match draft.to_update_request(SystemClock.now_ms(), &before) {
      Ok(request) => request,
      Err(problems) => {
        return Ok(MeetingSave::Refused {
          problems: problems_of(&problems),
        });
      },
    };
    let had_notetaker =
      askable_notetaker(self.backend()?).is_some_and(|bot| attending_users(&before).contains(&bot));
    let has_notetaker = draft.maybe_notetaker.is_some();
    if had_notetaker && !has_notetaker {
      // Sent while the notetaker is still in the chat's group, before the edit takes it out.
      self
        .backend()?
        .request_notetaker(before.conversation_id, NotetakerRequest::Stop);
    }
    let added = added_users(&request, &[&before]);
    // Written down before the save: if the answer is lost or the app dies before the chat's group
    // lost the removed users, the upkeep finishes the removal from the list.
    if let Some((_, removed)) = invitee_change(&before, &request) {
      self.note_pending_edit(before.id, removed)?;
    }
    let path = format!("/meetings/{}", before.id);
    let saved_meeting: MeetingResponse =
      from_json(&self.api_request("PATCH", &path, Some(to_json(&request)?)).await?)?;
    let (invitees, removed) = saved_change(&before, &saved_meeting, added);
    let mut commands = Vec::new();
    if let Some(has_lobby) = request.maybe_has_lobby {
      commands.push(CoreCommand::NoteMeetingLobby {
        meeting: saved_meeting.id,
        has_lobby,
      });
    }
    if let Some(edit) = ScheduleEdit::of(&before, &request) {
      commands.push(CoreCommand::NoteMeetingSchedule {
        meeting: saved_meeting.id,
        note: ScheduleNote::Edited { edit },
      });
    }
    commands.push(CoreCommand::UpdateMeetingChatMembers {
      conversation: saved_meeting.conversation_id,
      meeting: saved_meeting.id,
      invitees: InviteeList::from(invitees),
      removed,
    });
    commands.push(sync_admitters(&saved_meeting));
    self.run_commands(commands).await?;
    self.note_admitters_synced(saved_meeting.id);
    // The core keeps the removal from here on (`update_meeting_chat_members`).
    self.clear_pending_edit(saved_meeting.id)?;
    self.change_co_hosts(&saved_meeting, &draft.co_hosts).await?;
    if has_notetaker && !had_notetaker {
      self
        .backend()?
        .request_notetaker(saved_meeting.conversation_id, every_call());
    }
    Ok(MeetingSave::Saved {
      meeting: saved(&saved_meeting),
    })
  }

  /// "End for everyone" from the call (#1930): ends the meeting, whether or not a call runs, and
  /// stops its call (#1931). Hosts only; the server checks who hosts. A meeting that doesn't repeat
  /// is over for good: this device's records of it go (#1939); a series goes on.
  pub(crate) async fn end_meeting_for_everyone(&mut self, meeting_id: &str) -> Result<(), TeamCraftError> {
    let meeting: MeetingId = parse_id(meeting_id)?;
    let request = MeetingControlRequest {
      action: MeetingControlAction::End,
    };
    self
      .api_request(
        "POST",
        &format!("/meetings/{meeting}/controls"),
        Some(to_json(&request)?),
      )
      .await?;
    // The meeting ended either way: a failed read only keeps its records until the chat goes.
    let read = self
      .api_request("GET", &format!("/meetings/{meeting}"), None)
      .await
      .and_then(|json| from_json::<MeetingResponse>(&json));
    match read {
      Ok(ended) if ended.maybe_recurrence.is_none() => {
        self
          .run_commands(vec![CoreCommand::ForgetMeetingRecords { meeting }])
          .await?;
      },
      Ok(_) => {},
      Err(error) => {
        tracing::warn!(meeting_id = %meeting, %error, "could not read the ended meeting; its records stay");
      },
    }
    Ok(())
  }

  /// Cancels the meeting, or of a repeating one the occurrence starting at `occurrence_ms` (and
  /// with [`MeetingCancelScope::Following`] every one after it). The chat stays; the server tells
  /// everybody.
  pub(crate) async fn cancel_meeting(
    &mut self,
    meeting_id: &str,
    scope: MeetingCancelScope,
    occurrence_ms: i64,
  ) -> Result<(), TeamCraftError> {
    let meeting: MeetingId = parse_id(meeting_id)?;
    let path = match scope {
      MeetingCancelScope::Series => format!("/meetings/{meeting}"),
      MeetingCancelScope::Occurrence => {
        format!(
          "/meetings/{meeting}?scope={}&occurrence={occurrence_ms}",
          CancelScope::Occurrence
        )
      },
      MeetingCancelScope::Following => {
        format!(
          "/meetings/{meeting}?scope={}&occurrence={occurrence_ms}",
          CancelScope::Following
        )
      },
    };
    self.api_request("DELETE", &path, None).await?;
    // The whole meeting is cancelled here: its records on this device go with it (#1939).
    if scope == MeetingCancelScope::Series {
      self
        .run_commands(vec![CoreCommand::ForgetMeetingRecords { meeting }])
        .await?;
    }
    Ok(())
  }

  /// The setup of a new meeting's chat, noted as owed before it is queued: if the app dies before
  /// the core ran it, the next sync finishes it (#2258, `teamcraft_core::client::note_meeting_setup_owed`).
  fn owed_chat_setup(
    &self,
    meeting: &MeetingResponse,
    invitees: InviteeList,
  ) -> Result<CoreCommand, TeamCraftError> {
    note_meeting_setup_owed(&self.store, meeting.conversation_id, meeting.id, &invitees)?;
    Ok(CoreCommand::SetUpMeetingChat {
      conversation: meeting.conversation_id,
      meeting: meeting.id,
      invitees,
    })
  }

  /// Before the user joins the call of `meeting_id`: its organizer's device founds the chat's group
  /// where a meeting from before 1.0.3 has none, with the server's attendees of whom only those the
  /// organizer's signed list names go in (#1726); anybody else knocks at the lobby. Nothing happens
  /// for somebody else's meeting, or when the group is there.
  pub(crate) async fn prepare_meeting_join(&mut self, meeting_id: &str) -> Result<(), TeamCraftError> {
    let me = self.backend()?.me().id;
    let meeting: MeetingResponse = from_json(
      &self
        .api_request("GET", &format!("/meetings/{meeting_id}"), None)
        .await?,
    )?;
    if meeting.organizer_user_id != me {
      return Ok(());
    }
    self
      .run_commands(vec![CoreCommand::SetUpMeetingChat {
        conversation: meeting.conversation_id,
        meeting: meeting.id,
        invitees: InviteeList::from(ChatInvitees::listed(attending_users(&meeting))),
      }])
      .await
  }

  /// The organizer's upkeep, as desktop runs it with every meeting list: the signed admitters of
  /// the user's meetings that run or start within a day are compared (at most every ten minutes
  /// per meeting), and edits whose chat change is still owed are finished. `json` is the list
  /// (`GET /meetings`, [`meeting_list_path`]) as read beside the engine (#2401): this only applies
  /// it, so the engine is never held while the list loads. Returns the meetings, parsed.
  pub(crate) async fn apply_meeting_list(
    &mut self,
    json: &str,
  ) -> Result<Vec<MeetingResponse>, TeamCraftError> {
    let me = self.backend()?.me().id;
    let now = SystemClock.now_ms();
    let list: ListMeetingsResponse = from_json(json)?;
    let mut commands = Vec::new();
    // Handed a meeting since the last list (#1720): its hosts and admitters are signed with this
    // user's key right away, whenever it starts, so links made from now on find them (#2258).
    for meeting in self.meeting_watch.handed_over(&list.meetings, me) {
      self.meeting_admitters_synced.insert(meeting.id, now);
      commands.push(sync_admitters(&meeting));
    }
    for due in admitters_due(&list.meetings, me, now) {
      if self
        .meeting_admitters_synced
        .get(&due.meeting)
        .is_some_and(|at| now - at < ADMITTERS_SYNC_INTERVAL_MS)
      {
        continue;
      }
      self.meeting_admitters_synced.insert(due.meeting, now);
      commands.push(CoreCommand::SyncMeetingAdmitters {
        meeting: due.meeting,
        conversation: due.conversation,
        server_times: due.server_times,
      });
    }
    let edits = self.pending_edits()?;
    let (kept, owed) = plan_reconcile(&edits, now, &list.meetings);
    for change in owed {
      commands.push(CoreCommand::UpdateMeetingChatMembers {
        conversation: change.conversation,
        meeting: change.meeting,
        // The server's list: only users the organizer's signed list names are added (#1726).
        invitees: InviteeList::Listed(change.attending),
        removed: change.removed,
      });
    }
    if !commands.is_empty() {
      self.run_commands(commands).await?;
    }
    if kept != edits {
      self.store_pending_edits(&kept)?;
    }
    Ok(list.meetings)
  }

  /// The meeting's link to hand out: the server's address with the organizer's key fingerprint as
  /// this device has it pinned (`v=`, e2ee.md §4.6), never the server's. Fails when this device
  /// can't pin the organizer's key: then no link is handed out (#987 review).
  pub(crate) async fn meeting_link(&mut self, meeting_id: &str) -> Result<String, TeamCraftError> {
    let found = self.meeting(meeting_id).await?;
    let fragment = self.verified_fragment(&found).await?;
    Ok(with_verifier(&found.join_url, &fragment))
  }

  /// The meeting `meeting_id` as the server has it for the user (`404` for others).
  pub(crate) async fn meeting(&self, meeting_id: &str) -> Result<MeetingResponse, TeamCraftError> {
    let meeting: MeetingId = parse_id(meeting_id)?;
    from_json(
      &self
        .api_request("GET", &format!("/meetings/{meeting}"), None)
        .await?,
    )
  }

  /// The link fragment with the organizer's key fingerprint as this device pins it (`v=`, e2ee.md
  /// §4.6). Fails when this device can't pin the organizer's key: then no link is handed out.
  pub(crate) async fn verified_fragment(
    &mut self,
    meeting: &MeetingResponse,
  ) -> Result<String, TeamCraftError> {
    let (id, conversation) = (meeting.id, meeting.conversation_id);
    self
      .with_client(move |client| Box::pin(async move { client.prepare_guest_link(conversation, id).await }))
      .await?;
    guest_link_fragment(&self.store, id)
      .ok_or_else(|| TeamCraftError::InvalidInput("this device could not verify the meeting link".into()))
  }

  /// Takes a cancellation back: of the whole meeting, or with `maybe_occurrence_ms` of that
  /// occurrence of a series (a holiday's too). Its organizer only; the server tells everybody.
  /// A whole meeting restored here is open again on this device (#1983): the close mark its
  /// cancel left goes, and its admitters are signed again, so its guests can be let in.
  pub(crate) async fn restore_meeting(
    &mut self,
    meeting_id: &str,
    maybe_occurrence_ms: Option<i64>,
  ) -> Result<(), TeamCraftError> {
    let meeting: MeetingId = parse_id(meeting_id)?;
    let request = RestoreMeetingRequest {
      maybe_occurrence: maybe_occurrence_ms.map(UnixMillis),
    };
    let json = self
      .api_request(
        "POST",
        &format!("/meetings/{meeting}/restore"),
        Some(to_json(&request)?),
      )
      .await?;
    if maybe_occurrence_ms.is_none() {
      let restored: MeetingResponse = from_json(&json)?;
      self.meeting_admitters_synced.remove(&meeting);
      self
        .run_commands(vec![
          CoreCommand::ReopenMeetingRecords {
            meeting,
            organizer: restored.organizer_user_id,
          },
          sync_admitters(&restored),
        ])
        .await?;
    }
    Ok(())
  }

  /// "Remove": takes a cancelled meeting off the organizer's lists.
  pub(crate) async fn hide_meeting(&mut self, meeting_id: &str) -> Result<(), TeamCraftError> {
    let meeting: MeetingId = parse_id(meeting_id)?;
    self
      .api_request("POST", &format!("/meetings/{meeting}/hide"), None)
      .await?;
    Ok(())
  }

  /// The Past view: the user's meetings of the last 30 days that ended, latest first, as the
  /// list's JSON (`{"meetings": [...]}`), the way desktop lists them.
  pub(crate) async fn past_meetings(&self) -> Result<String, TeamCraftError> {
    let now = SystemClock.now_ms();
    let path = format!(
      "/meetings?from={}&to={now}&limit={PAST_LIST_LIMIT}",
      now - PAST_LOOKBACK_MS
    );
    let list: ListMeetingsResponse = from_json(&self.api_request("GET", &path, None).await?)?;
    to_json(&ListMeetingsResponse {
      meetings: past_meetings(&list.meetings, now),
      ..list
    })
  }

  /// The meeting `meeting_id` if `me` organizes it.
  async fn own_meeting(&self, meeting_id: &str, me: UserId) -> Result<MeetingResponse, TeamCraftError> {
    let meeting: MeetingId = parse_id(meeting_id)?;
    let found: MeetingResponse = from_json(
      &self
        .api_request("GET", &format!("/meetings/{meeting}"), None)
        .await?,
    )?;
    if found.organizer_user_id != me {
      return Err(TeamCraftError::InvalidInput(
        "only the organizer changes a meeting".into(),
      ));
    }
    Ok(found)
  }

  /// The co-hosts as ticked in the form, signed by this device once the invitees are saved (#1720);
  /// nothing when they are as the meeting has them.
  async fn change_co_hosts(
    &mut self,
    meeting: &MeetingResponse,
    picked: &[UserId],
  ) -> Result<(), TeamCraftError> {
    let Some(change) = co_hosts_from_dialog(meeting, picked) else {
      return Ok(());
    };
    self
      .run_commands(vec![CoreCommand::ChangeMeetingHosts {
        meeting: change.meeting,
        conversation: change.conversation,
        co_hosts: change.co_hosts,
        maybe_new_organizer: change.maybe_new_organizer,
      }])
      .await
  }

  /// Only the notetaker the verified policy lets this user ask in can be ticked.
  fn check_notetaker(&self, draft: &MeetingDraft) -> Result<(), TeamCraftError> {
    match draft.maybe_notetaker {
      Some(bot) if askable_notetaker(self.backend()?) != Some(bot) => Err(TeamCraftError::InvalidInput(
        "that is not the notetaker you can ask in".into(),
      )),
      _ => Ok(()),
    }
  }

  fn note_admitters_synced(&mut self, meeting: MeetingId) {
    self
      .meeting_admitters_synced
      .insert(meeting, SystemClock.now_ms());
  }

  fn pending_edits(&self) -> Result<Vec<PendingEdit>, TeamCraftError> {
    Ok(records::get_json(&self.store, Table::SyncState, PENDING_EDITS_KEY)?.unwrap_or_default())
  }

  fn store_pending_edits(&self, edits: &[PendingEdit]) -> Result<(), TeamCraftError> {
    Ok(records::put_json(
      &self.store,
      Table::SyncState,
      PENDING_EDITS_KEY,
      &edits,
    )?)
  }

  fn note_pending_edit(&self, meeting: MeetingId, removed: Vec<UserId>) -> Result<(), TeamCraftError> {
    if removed.is_empty() {
      return Ok(());
    }
    let edits = noting_pending_edit(self.pending_edits()?, meeting, removed, SystemClock.now_ms());
    self.store_pending_edits(&edits)
  }

  fn clear_pending_edit(&self, meeting: MeetingId) -> Result<(), TeamCraftError> {
    let mut edits = self.pending_edits()?;
    let before = edits.len();
    edits.retain(|edit| edit.meeting != meeting);
    if edits.len() != before {
      self.store_pending_edits(&edits)?;
    }
    Ok(())
  }
}

/// The admitters statement of `meeting` as the organizer's device signs it after a save.
/// The user's meeting list as the upkeep reads it at `now`: from an hour ago.
pub(crate) fn meeting_list_path(now: i64) -> String {
  format!("/meetings?from={}&limit={LIST_LIMIT}", now - LIST_LOOKBACK_MS)
}

fn sync_admitters(meeting: &MeetingResponse) -> CoreCommand {
  CoreCommand::SyncMeetingAdmitters {
    meeting: meeting.id,
    conversation: meeting.conversation_id,
    server_times: MeetingTimes::of(meeting),
  }
}

fn saved(meeting: &MeetingResponse) -> SavedMeeting {
  SavedMeeting {
    meeting_id: meeting.id.to_string(),
    conversation_id: meeting.conversation_id.to_string(),
    title: meeting.title.clone(),
    starts_at_ms: meeting.starts_at.0,
    ends_at_ms: meeting.ends_at.0,
    join_url: meeting.join_url.clone(),
  }
}

impl Reads {
  /// The notetaker "Notetaker joins the calls" asks in, when the verified policy has it on and lets
  /// this user ask it in (e2ee.md §8.2); `None` hides the box.
  pub(crate) fn meeting_notetaker(&self) -> Result<Option<String>, TeamCraftError> {
    Ok(askable_notetaker(self.backend()?).map(|bot| bot.to_string()))
  }
}

/// The notetaker of the verified policy, if it is on and the policy lets the user ask it in.
fn askable_notetaker<B: ChatBackend + ?Sized>(backend: &B) -> Option<UserId> {
  let policy = backend.notetaker_policy()?;
  let me = backend.me();
  let may_ask = may_ask_in(
    &policy,
    !me.is_guest && !me.is_bot,
    backend.can_manage_integration_sources(),
  );
  policy.active_bot().filter(|_| may_ask)
}

/// The notetaker's standing request for a meeting's calls (e2ee.md §8.2).
fn every_call() -> NotetakerRequest {
  NotetakerRequest::Join {
    scope: NotetakerScope::EveryCall,
  }
}

fn form_of(draft: &MeetingDraft) -> MeetingForm {
  let rule = &draft.repeat;
  MeetingForm {
    title: draft.title.clone(),
    description: draft.description.clone(),
    // Invariant: the core's drafts of the apps always have a start (only desktop's text input can
    // hold none).
    starts_at_ms: draft.maybe_starts_at.unwrap_or_default(),
    utc_offset_minutes: draft.utc_offset_minutes,
    duration_minutes: draft.duration_minutes,
    invitee_user_ids: ids_of(&draft.members),
    external_invitees: draft
      .externals
      .iter()
      .map(|external| MeetingExternalInvitee {
        email: external.email.clone(),
        name: external.name.clone(),
      })
      .collect(),
    sends_invitations_myself: draft.sends_invitations_myself,
    maybe_invited_space_id: draft.maybe_invited_space.map(|space| space.to_string()),
    repeat_rule: MeetingRepeatForm {
      frequency: match rule.repeat {
        Repeat::Never => MeetingRepeat::Never,
        Repeat::Daily => MeetingRepeat::Daily,
        Repeat::Weekly => MeetingRepeat::Weekly,
        Repeat::Monthly => MeetingRepeat::Monthly,
      },
      interval: rule.interval,
      weekdays: rule.weekdays.to_vec(),
      ends: match rule.ends {
        SeriesEnd::Never => MeetingSeriesEnd::Never,
        SeriesEnd::AfterCount => MeetingSeriesEnd::AfterCount,
        SeriesEnd::OnDate => MeetingSeriesEnd::OnDate,
      },
      count: rule.count,
      maybe_until_ms: rule.maybe_until,
      skips_holidays: rule.skips_holidays,
    },
    has_lobby: draft.has_lobby,
    maybe_notetaker_user_id: draft.maybe_notetaker.map(|bot| bot.to_string()),
    co_host_user_ids: ids_of(&draft.co_hosts),
    maybe_request_key: draft.maybe_idempotency_key.map(|key| key.to_hex()),
  }
}

fn draft_of(form: &MeetingForm) -> Result<MeetingDraft, TeamCraftError> {
  let repeat = &form.repeat_rule;
  let weekdays: [bool; 7] = repeat
    .weekdays
    .as_slice()
    .try_into()
    .map_err(|_| TeamCraftError::InvalidInput("a week has seven days".into()))?;
  Ok(MeetingDraft {
    // Set by the engine from the app language it keeps (`Backend::viewer_mail_language`).
    language: MailLanguage::default(),
    title: form.title.clone(),
    description: form.description.clone(),
    maybe_starts_at: Some(form.starts_at_ms),
    utc_offset_minutes: form.utc_offset_minutes,
    duration_minutes: form.duration_minutes,
    members: parse_ids(&form.invitee_user_ids)?,
    externals: form
      .external_invitees
      .iter()
      .map(|external| ExternalInvitee {
        email: external.email.clone(),
        name: external.name.clone(),
      })
      .collect(),
    sends_invitations_myself: form.sends_invitations_myself,
    maybe_invited_space: form.maybe_invited_space_id.as_deref().map(parse_id).transpose()?,
    repeat: RepeatRule {
      repeat: repeat_of(repeat.frequency),
      interval: repeat.interval,
      weekdays,
      ends: match repeat.ends {
        MeetingSeriesEnd::Never => SeriesEnd::Never,
        MeetingSeriesEnd::AfterCount => SeriesEnd::AfterCount,
        MeetingSeriesEnd::OnDate => SeriesEnd::OnDate,
      },
      count: repeat.count,
      maybe_until: repeat.maybe_until_ms,
      skips_holidays: repeat.skips_holidays,
    },
    has_lobby: form.has_lobby,
    maybe_notetaker: form
      .maybe_notetaker_user_id
      .as_deref()
      .map(parse_id::<UserId>)
      .transpose()?,
    co_hosts: parse_ids(&form.co_host_user_ids)?,
    maybe_idempotency_key: form
      .maybe_request_key
      .as_deref()
      .map(request_key_of)
      .transpose()?,
  })
}

fn repeat_of(frequency: MeetingRepeat) -> Repeat {
  match frequency {
    MeetingRepeat::Never => Repeat::Never,
    MeetingRepeat::Daily => Repeat::Daily,
    MeetingRepeat::Weekly => Repeat::Weekly,
    MeetingRepeat::Monthly => Repeat::Monthly,
  }
}

fn ids_of(users: &[UserId]) -> Vec<String> {
  users.iter().map(ToString::to_string).collect()
}

fn request_key_of(text: &str) -> Result<IdempotencyKey, TeamCraftError> {
  IdempotencyKey::from_hex(text).map_err(|_| TeamCraftError::InvalidInput("not a request key".to_owned()))
}

fn problems_of(problems: &[DraftProblem]) -> Vec<MeetingFormProblem> {
  problems
    .iter()
    .map(|problem| match problem {
      DraftProblem::MissingTitle => MeetingFormProblem::MissingTitle,
      // The apps' start is a time picker: a start it can't read is one in the past to them.
      DraftProblem::InvalidStart | DraftProblem::StartInThePast => MeetingFormProblem::StartInThePast,
      DraftProblem::InvalidDuration => MeetingFormProblem::InvalidDuration,
      DraftProblem::InvalidInterval => MeetingFormProblem::InvalidInterval,
      DraftProblem::NoWeekday => MeetingFormProblem::NoWeekday,
      DraftProblem::StartOffWeekdays => MeetingFormProblem::StartOffWeekdays,
      DraftProblem::InvalidCount => MeetingFormProblem::InvalidCount,
      DraftProblem::InvalidUntil => MeetingFormProblem::InvalidUntil,
      DraftProblem::UntilBeforeStart => MeetingFormProblem::UntilBeforeStart,
      DraftProblem::InvalidEmail(email) => MeetingFormProblem::InvalidEmail { email: email.clone() },
    })
    .collect()
}

/// When the upkeep last had the core compare each meeting's signed admitters, on this engine.
pub(crate) type AdmittersSyncedAt = HashMap<MeetingId, i64>;

#[cfg(test)]
mod tests {
  use super::*;

  const NOW: i64 = 1_800_000_000_000;

  #[test]
  fn a_new_form_carries_a_request_key_and_needs_a_title() {
    let form = new_meeting_form(NOW, 0);
    assert!(
      form
        .maybe_request_key
        .as_deref()
        .is_some_and(|key| key.len() == 32)
    );
    assert!(form.starts_at_ms > NOW);
    assert_eq!(
      meeting_form_problems(form.clone(), NOW, None),
      vec![MeetingFormProblem::MissingTitle]
    );
    let draft = draft_of(&form).expect("readable");
    assert_eq!(form_of(&draft), form, "the form goes through the core unchanged");
  }

  #[test]
  fn a_form_in_the_past_is_refused_unless_it_is_the_saved_start() {
    let mut form = new_meeting_form(NOW, 0);
    form.title = "Planning".into();
    form.starts_at_ms = NOW - 30 * 60_000;
    assert_eq!(
      meeting_form_problems(form.clone(), NOW, None),
      vec![MeetingFormProblem::StartInThePast]
    );
    assert!(meeting_form_problems(form, NOW, Some(NOW - 30 * 60_000)).is_empty());
  }

  #[test]
  fn a_series_goes_through_the_core_and_is_checked_like_desktop() {
    let mut form = new_meeting_form(NOW, 60);
    form.title = "Planning".into();
    let form = meeting_form_with_repeat(form, MeetingRepeat::Weekly).expect("readable");
    assert_eq!(form.repeat_rule.weekdays.iter().filter(|day| **day).count(), 1);
    let draft = draft_of(&form).expect("readable");
    assert_eq!(form_of(&draft), form);
    let mut off_day = form.clone();
    off_day.repeat_rule.weekdays = off_day.repeat_rule.weekdays.iter().map(|day| !day).collect();
    off_day.repeat_rule.ends = MeetingSeriesEnd::OnDate;
    off_day.external_invitees = vec![MeetingExternalInvitee {
      email: "nobody".into(),
      name: String::new(),
    }];
    assert_eq!(
      meeting_form_problems(off_day, NOW, None),
      vec![
        MeetingFormProblem::StartOffWeekdays,
        MeetingFormProblem::InvalidUntil,
        MeetingFormProblem::InvalidEmail {
          email: "nobody".into()
        },
      ]
    );
  }

  #[test]
  fn row_actions_are_the_cores_rules() {
    let later = NOW + 60 * 60_000;
    let organizer = meeting_row_actions(true, false, false, false, false, later, NOW);
    assert!(organizer.can_copy_link && organizer.can_change && !organizer.can_restore);
    assert!(organizer.can_invite_guests && organizer.can_renew_link);
    let co_host = meeting_row_actions(false, true, false, false, false, later, NOW);
    assert!(co_host.can_invite_guests && !co_host.can_renew_link && !co_host.can_change);
    let cancelled = meeting_row_actions(true, false, true, true, false, later, NOW);
    assert!(!cancelled.can_change && cancelled.can_restore && !cancelled.can_hide);
    let ended = meeting_row_actions(false, false, false, false, true, later, NOW);
    assert!(!ended.can_copy_link && !ended.can_change);
  }

  #[test]
  fn malformed_ids_and_keys_are_the_apps_bug() {
    let mut form = new_meeting_form(NOW, 0);
    form.invitee_user_ids = vec!["nope".into()];
    assert!(matches!(draft_of(&form), Err(TeamCraftError::InvalidInput(_))));
    let mut form = new_meeting_form(NOW, 0);
    form.maybe_request_key = Some("short".into());
    assert!(matches!(draft_of(&form), Err(TeamCraftError::InvalidInput(_))));
    let mut form = new_meeting_form(NOW, 0);
    form.repeat_rule.weekdays.pop();
    assert!(matches!(draft_of(&form), Err(TeamCraftError::InvalidInput(_))));
  }
}
