//! Calendar writes (docs/calendar.md §11, "Offline actions" and "Concurrent edits"): entries are
//! changed in the store at once and queued in the calendar outbox ([`crate::calendar_store`]),
//! persisted across restarts, and sent by [`Client::flush_calendar_outbox`].
//!
//! - **Idempotent.** Event IDs are made here, and the request body sent for a base revision is kept
//!   and sent again unchanged on a retry, so a retry after a lost answer is the same write to the
//!   server (it answers with what it stored).
//! - **Conflicts.** A stale base (`409 version_conflict`) reads the calendar's changes, merges the
//!   change field by field against the version it started from (`merge_entries`), keeps the other
//!   side's values that lost for a one-time notice, and tries again on the new revision.
//! - **Form.** Sealed with the calendar's key (personal ring, members group) and signed by this
//!   device, or plaintext where the calendar is readable, confirmed here and allowed by the signed
//!   policy (§5.1); deletions of encrypted calendars are signed tombstones.
//! - **Reminders.** The user's settings, their own reminders of team entries and what they did
//!   with a reminder go into the account data (§8, §8.1).

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use rand_core::OsRng;
use teamcraft_client_api::calendar::entry::{
  CalendarEntry, EntryDetails, EntryUid, EventTiming, Recurrence, ReminderTrigger,
};
use teamcraft_client_api::calendar::expand::{ExpansionLimits, occurrences_between};
use teamcraft_client_api::calendar::ical::ParseLimits;
use teamcraft_client_api::calendar::mapping::{CalendarObject, entry_to_component, plain_occurrence_key};
use teamcraft_client_api::calendar::merge::merge_entries;
use teamcraft_client_api::calendar::reminder_draft::ReminderDraft;
use teamcraft_client_api::calendar::rrule::RecurrenceRule;
use teamcraft_client_api::calendar::settings::CalendarSettings;
use teamcraft_client_api::calendar::split::{
  is_from, moved_override, split_series, start_shift, truncate_series,
};
use teamcraft_client_api::calendar::time::CalendarTime;
use teamcraft_client_api::calendar::view::{
  AuthorMark, CalendarCommand, ConflictNotice, EditScope, EntryDraft, EntryKindView, EntryRef,
  ReminderAction, WriteFailure, apply_draft, draft_of, recurrence_key, recurrence_key_instant,
};
use teamcraft_crypto::calendar::{
  ObjectAddress, ObjectContent, OccurrenceKey, SealingKey, SeriesSecret, WriteBasis, Writer, seal_object,
  seal_tombstone,
};
use teamcraft_proto::synced_settings::{SettingWrite, SettingWriteKind};
use teamcraft_proto::{
  Base64Bytes, CalendarEntryKind, CalendarEventId, CalendarId, CalendarObjectWriteResponse,
  CalendarOccurrenceKey, CalendarPayload, DeleteCalendarObjectRequest, ErrorBody, ErrorCode, ICalendarText,
  PutCalendarObjectRequest, ReminderChannel, SealedCalendarPayload,
};

use super::Client;
use super::calendars::{PlaintextState, ProtectionSwitchOutcome, crypto_event, crypto_kind, token_position};
use crate::account_data::{CalendarReminderNote, Stamped};
use crate::api::{ApiError, ServerApi};
use crate::calendar_store::{
  self, PendingOp, PendingState, PendingWrite, SentWrite, StoredCalendar, StoredObject,
};
use crate::convert;
use crate::error::CoreError;
use crate::store::LocalStore;

/// Merges in a row after which a write is given up as failed (somebody keeps writing).
const MAX_CONFLICT_ROUNDS: u32 = 5;
/// The first wait before a write that failed on the way is tried again; doubles up to the cap.
const RETRY_BASE_MS: i64 = 5_000;
const RETRY_MAX_MS: i64 = 300_000;

/// What lost in a merge: the entry's title, the fields, the other side's version.
struct MergeNotice {
  title: String,
  fields: Vec<String>,
  maybe_losing: Option<EntryDraft>,
}

/// What came of sealing an object of a shared calendar again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reseal {
  Sealed,
  /// The server holds something else than this device by now.
  Outdated,
  /// This device lacks what sealing it takes (an override whose series is gone).
  Impossible,
}

/// What a sealed write went up as.
struct Sealed {
  payload: SealedCalendarPayload,
  /// The key's order (epoch or place in the ring) and the write's position, for the key marks.
  order: u64,
  position: u64,
}

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// Saves an entry from the editor: a new one (an event ID the UI made, no entry under it yet), a
  /// whole series, or one occurrence of a series (an override). Applied to the store at once and queued; problems with
  /// the fields come back as [`CoreError::InvalidRequest`] (the editor checks with
  /// [`apply_draft`] first and shows them at their fields).
  pub fn save_calendar_entry(
    &mut self,
    entry: &EntryRef,
    scope: EditScope,
    draft: &EntryDraft,
  ) -> Result<EntryRef, CoreError> {
    let calendar = entry.calendar_id;
    let stored = self.writable_calendar(calendar)?;
    let now = self.now_timestamp();
    let event = entry.event_id;
    let (maybe_series, overrides) = calendar_store::event_entries(&self.store, calendar, event)?;
    let uid = maybe_series
      .as_ref()
      .map_or_else(|| EntryUid::from(event), |series| series.uid.clone());
    let maybe_key = entry.maybe_recurrence_key.clone();
    let entry_kind = match draft.kind {
      EntryKindView::Task => CalendarEntryKind::Task,
      EntryKindView::Event => CalendarEntryKind::Event,
    };
    match (scope, maybe_key, maybe_series) {
      (EditScope::ThisAndFollowing, Some(key), Some(series)) if series.is_recurring() => {
        let maybe_split = self.split_for_edit(&stored, entry, &key, series, &overrides, draft, now)?;
        match maybe_split {
          Some(new_entry) => Ok(new_entry),
          // The first occurrence: the whole series is meant.
          None => self.save_calendar_entry(
            &EntryRef {
              maybe_recurrence_key: None,
              ..entry.clone()
            },
            EditScope::Series,
            draft,
          ),
        }
      },
      (EditScope::ThisOccurrence, Some(key), Some(series)) if series.is_recurring() => {
        let base = match overrides.iter().find(|entry| {
          entry
            .maybe_recurrence_id
            .as_ref()
            .and_then(recurrence_key)
            .as_ref()
            == Some(&key)
        }) {
          Some(existing) => existing.clone(),
          None => override_of(&series, &key)
            .ok_or_else(|| CoreError::InvalidRequest("no such occurrence in the series".into()))?,
        };
        let mut entry = apply_draft(Some(&base), uid, draft, now).map_err(draft_error)?;
        keep_shared_reminders(&stored, Some(&base), &mut entry);
        self.queue_entry(&stored, event, entry_kind, entry, now)?;
        Ok(EntryRef {
          calendar_id: calendar,
          event_id: event,
          maybe_recurrence_key: Some(key),
        })
      },
      (_, _, maybe_series) => {
        let mut entry = apply_draft(maybe_series.as_ref(), uid, draft, now).map_err(draft_error)?;
        keep_shared_reminders(&stored, maybe_series.as_ref(), &mut entry);
        self.queue_entry(&stored, event, entry_kind, entry, now)?;
        Ok(EntryRef {
          calendar_id: calendar,
          event_id: event,
          maybe_recurrence_key: None,
        })
      },
    }
  }

  /// Deletes an entry: the whole series with its overrides, or one occurrence (left out of the
  /// series, its override deleted).
  pub fn delete_calendar_entry(&mut self, entry: &EntryRef, scope: EditScope) -> Result<(), CoreError> {
    let stored = self.writable_calendar(entry.calendar_id)?;
    let now = self.now_timestamp();
    let (maybe_series, _) = calendar_store::event_entries(&self.store, entry.calendar_id, entry.event_id)?;
    // Under "creator and admins" the members wouldn't take anybody else's deletion (§4.2b).
    if !stored.may_edit(maybe_series.as_ref().and_then(|series| series.maybe_created_by())) {
      return Err(CoreError::InvalidRequest(
        "only the entry's creator and admins delete it in this calendar".into(),
      ));
    }
    let viewer = TimeZone::UTC;
    let maybe_truncated = match (scope, &entry.maybe_recurrence_key, &maybe_series) {
      (EditScope::ThisAndFollowing, Some(key), Some(series)) if series.is_recurring() => {
        recurrence_id_of(series, key)
          .and_then(|at| truncate_series(series, &at, &viewer).map(|before| (at, before)))
      },
      _ => None,
    };
    if let Some((at, before)) = maybe_truncated {
      // The series ends before the occurrence; its overrides from there on go with it.
      self.atomically(|client| {
        client.queue_entry(&stored, entry.event_id, kind_of(&before), before, now)?;
        client.drop_overrides_from(&stored, entry.event_id, &at)
      })?;
      return calendar_store::note_changed(&self.store);
    }
    match (scope, &entry.maybe_recurrence_key, maybe_series) {
      (EditScope::ThisOccurrence, Some(key), Some(mut series)) if series.is_recurring() => {
        if let Some(recurrence_id) = recurrence_id_of(&series, key) {
          series.recurrence.excluded_dates.push(recurrence_id);
          series.sequence = series.sequence.saturating_add(1);
          let kind = kind_of(&series);
          self.queue_entry(&stored, entry.event_id, kind, series, now)?;
        }
        for object in self.event_objects_stored(entry.calendar_id, entry.event_id)? {
          if object.maybe_recurrence_key.as_ref() == Some(key) {
            self.queue_delete(&object)?;
          }
        }
        self.drop_pending_override(entry.calendar_id, entry.event_id, key)?;
      },
      _ => {
        for object in self.event_objects_stored(entry.calendar_id, entry.event_id)? {
          self.queue_delete(&object)?;
        }
        // Writes of objects the server never had go with it.
        for (key, write) in calendar_store::pending_writes(&self.store)? {
          if write.calendar_id == entry.calendar_id
            && write.event_id == entry.event_id
            && write.base_revision == 0
            && matches!(write.op, PendingOp::Put { .. })
          {
            calendar_store::drop_pending(&self.store, &key)?;
          }
        }
      },
    }
    calendar_store::note_changed(&self.store)
  }

  /// "This and following" (§10.2): the series ends before the occurrence `key`, a new series
  /// starts there with the edit, and the overrides from there on move to it (shifted with its
  /// start). The new series' event ID is derived from the old one and the occurrence, so a retry or
  /// a second device making the same split writes the same object; all writes go into the outbox
  /// in one group of writes, so a crash leaves both or neither. `None` at the series' first
  /// occurrence.
  #[allow(clippy::too_many_arguments)]
  fn split_for_edit(
    &mut self,
    stored: &StoredCalendar,
    entry: &EntryRef,
    key: &str,
    series: CalendarEntry,
    overrides: &[CalendarEntry],
    draft: &EntryDraft,
    now: Timestamp,
  ) -> Result<Option<EntryRef>, CoreError> {
    let viewer = TimeZone::UTC;
    let at = recurrence_id_of(&series, key)
      .ok_or_else(|| CoreError::InvalidRequest("no such occurrence in the series".into()))?;
    let new_event = split_event_id(entry.event_id, key);
    let new_uid = EntryUid::from(new_event);
    let Some(split) = split_series(&series, &at, new_uid.clone(), &viewer) else {
      return Ok(None);
    };
    let mut after = apply_draft(Some(&split.after), new_uid.clone(), draft, now).map_err(draft_error)?;
    // The editor shows the original's repetition (its COUNT included): unless the user changed it,
    // the new series repeats as the split worked out.
    let original_rule = series.recurrence.maybe_rule.as_ref().map(RecurrenceRule::to_ical);
    if draft.maybe_rule == original_rule {
      after.recurrence.maybe_rule = split.after.recurrence.maybe_rule.clone();
    }
    after.recurrence.excluded_dates = split.after.recurrence.excluded_dates.clone();
    after.recurrence.extra_dates = split.after.recurrence.extra_dates.clone();
    let shift = start_shift(&at, &after).unwrap_or(SignedDuration::ZERO);
    let moved: Vec<CalendarEntry> = overrides
      .iter()
      .filter(|entry| is_from(entry, &at, &viewer))
      .filter_map(|entry| moved_override(entry, &new_uid, shift))
      .collect();
    let new_kind = kind_of(&after);
    self.atomically(|client| {
      client.queue_entry(stored, entry.event_id, kind_of(&split.before), split.before, now)?;
      client.queue_entry(stored, new_event, new_kind, after, now)?;
      for moved in moved {
        client.queue_entry(stored, new_event, kind_of(&moved), moved, now)?;
      }
      client.drop_overrides_from(stored, entry.event_id, &at)
    })?;
    calendar_store::note_changed(&self.store)?;
    Ok(Some(EntryRef {
      calendar_id: entry.calendar_id,
      event_id: new_event,
      maybe_recurrence_key: None,
    }))
  }

  /// Deletes the event's overrides of occurrences from `at` on (stored ones, and new ones that
  /// only wait in the outbox).
  fn drop_overrides_from(
    &mut self,
    stored: &StoredCalendar,
    event: CalendarEventId,
    at: &CalendarTime,
  ) -> Result<(), CoreError> {
    let viewer = TimeZone::UTC;
    let Some(at_instant) = at.to_timestamp(&viewer) else {
      return Ok(());
    };
    let is_from =
      |key: &str| recurrence_key_instant(key, &viewer).is_some_and(|instant| instant >= at_instant);
    for object in self.event_objects_stored(stored.server.id, event)? {
      if object.maybe_recurrence_key.as_deref().is_some_and(is_from) {
        self.queue_delete(&object)?;
      }
    }
    for (pending_key, write) in calendar_store::pending_writes(&self.store)? {
      let is_new_override = write.calendar_id == stored.server.id
        && write.event_id == event
        && write.base_revision == 0
        && write.maybe_recurrence_key.as_deref().is_some_and(is_from);
      if is_new_override {
        calendar_store::drop_pending(&self.store, &pending_key)?;
      }
    }
    Ok(())
  }

  /// Checks a task off (or on again): the series, or one occurrence of a repeating task.
  pub fn set_calendar_task_done(&mut self, entry: &EntryRef, is_done: bool) -> Result<(), CoreError> {
    let Some(details) = calendar_store::entry_details(&self.store, entry)? else {
      return Err(CoreError::InvalidRequest("no such task".into()));
    };
    let mut draft = details.draft;
    draft.is_done = is_done;
    let scope = if entry.maybe_recurrence_key.is_some() {
      EditScope::ThisOccurrence
    } else {
      EditScope::Series
    };
    self.save_calendar_entry(entry, scope, &draft).map(drop)
  }

  /// Tries failed writes again (of one calendar, or all): the user's Retry.
  pub fn retry_calendar_writes(&mut self, maybe_calendar: Option<CalendarId>) -> Result<(), CoreError> {
    for (_, mut write) in calendar_store::pending_writes(&self.store)? {
      if maybe_calendar.is_some_and(|calendar| calendar != write.calendar_id) || !write.is_failed() {
        continue;
      }
      write.state = PendingState::Waiting;
      write.attempts = 0;
      write.next_attempt_ms = 0;
      write.maybe_sent = None;
      calendar_store::put_pending(&self.store, &write)?;
    }
    calendar_store::note_changed(&self.store)
  }

  /// Drops this device's waiting change of an entry (the user's Discard): the server's version
  /// shows again.
  pub fn discard_calendar_write(&mut self, entry: &EntryRef) -> Result<(), CoreError> {
    for (key, write) in calendar_store::pending_writes(&self.store)? {
      let is_same = write.calendar_id == entry.calendar_id
        && write.event_id == entry.event_id
        && write.maybe_recurrence_key == entry.maybe_recurrence_key;
      if is_same {
        calendar_store::drop_pending(&self.store, &key)?;
      }
    }
    calendar_store::note_changed(&self.store)
  }

  /// Whether a calendar write waits to be sent now.
  pub fn has_due_calendar_writes(&self) -> Result<bool, CoreError> {
    let now = self.now_ms();
    Ok(
      calendar_store::pending_writes(&self.store)?
        .iter()
        .any(|(_, write)| write.state == PendingState::Waiting && write.next_attempt_ms <= now),
    )
  }

  /// Sends what waits in the calendar outbox. Stops at the first failure on the way (offline): it
  /// stays queued and is tried again after a pause. Returns how many writes the server took.
  pub async fn flush_calendar_outbox(&mut self) -> Result<usize, CoreError> {
    let now = self.now_ms();
    let mut taken = 0;
    for (key, write) in calendar_store::pending_writes(&self.store)? {
      if write.state != PendingState::Waiting || write.next_attempt_ms > now {
        continue;
      }
      match self.send_calendar_write(&key, write.clone()).await {
        Ok(true) => taken += 1,
        Ok(false) => {},
        Err(error) if error.is_transient() => {
          let mut write = write;
          write.attempts = write.attempts.saturating_add(1);
          write.next_attempt_ms = now.saturating_add(retry_delay_ms(write.attempts));
          calendar_store::put_pending(&self.store, &write)?;
          if taken > 0 {
            calendar_store::note_changed(&self.store)?;
          }
          return Err(error);
        },
        Err(error) => {
          tracing::warn!(calendar_id = %write.calendar_id, %error, "a calendar write failed");
          self.fail_write(write, WriteFailure::Refused)?;
        },
      }
    }
    if taken > 0 {
      calendar_store::note_changed(&self.store)?;
    }
    Ok(taken)
  }

  /// The user's calendar settings (§10.4), as a synced setting of the account (e2ee.md §6.4).
  pub fn set_calendar_settings(&mut self, settings: &CalendarSettings) -> Result<(), CoreError> {
    let value = serde_json::to_value(settings).map_err(|error| CoreError::Corrupt(error.to_string()))?;
    self.write_synced_settings(&[SettingWrite {
      key: calendar_store::SETTINGS_KEY.to_owned(),
      value,
      kind: SettingWriteKind::Change,
    }])?;
    calendar_store::note_changed(&self.store)
  }

  /// The user's reminders of an entry (§8): part of a personal entry; on a team calendar this
  /// user's own choice in the account data, not a change of the shared entry.
  pub fn set_entry_reminders(&mut self, entry: &EntryRef, rows: Vec<ReminderDraft>) -> Result<(), CoreError> {
    let calendar = self.known_calendar(entry.calendar_id)?;
    if calendar.has_own_reminders() {
      let key = calendar_store::reminder_choice_key(entry.calendar_id, entry.event_id);
      self.update_account_data(|data, now| {
        data.calendar_reminders.insert(
          key,
          Stamped {
            value: CalendarReminderNote::Choice {
              minutes: rows
                .iter()
                .filter_map(|row| match (&row.channel, row.trigger()) {
                  (ReminderChannel::App, Some(ReminderTrigger::RelativeToStart(offset)))
                    if offset <= SignedDuration::ZERO =>
                  {
                    u32::try_from(-offset.as_mins()).ok()
                  },
                  _ => None,
                })
                .collect(),
              rows: serde_json::to_value(&rows).ok(),
            }
            .into(),
            updated_at_ms: now,
            is_removed: false,
          },
        );
        true
      })?;
      return calendar_store::note_changed(&self.store);
    }
    let Some(details) = calendar_store::entry_details(&self.store, entry)? else {
      return Err(CoreError::InvalidRequest("no such entry".into()));
    };
    let mut draft = details.draft;
    draft.reminders = rows;
    let scope = if entry.maybe_recurrence_key.is_some() {
      EditScope::ThisOccurrence
    } else {
      EditScope::Series
    };
    self.save_calendar_entry(entry, scope, &draft).map(drop)
  }

  /// What the user did with a reminder notification (§8.1), kept in the account data so the
  /// user's other devices withdraw or move theirs. Done on a task also checks the task off.
  pub fn record_reminder_action(
    &mut self,
    entry: &EntryRef,
    occurrence_starts_at_ms: i64,
    action: ReminderAction,
  ) -> Result<(), CoreError> {
    let note = match action {
      ReminderAction::Dismiss | ReminderAction::Complete => CalendarReminderNote::Dismissed,
      ReminderAction::Snooze { until_ms } => CalendarReminderNote::Snoozed { until_ms },
    };
    let key =
      calendar_store::reminder_handled_key(entry.calendar_id, entry.event_id, occurrence_starts_at_ms);
    self.update_account_data(|data, now| {
      data.calendar_reminders.insert(
        key,
        Stamped {
          value: note.into(),
          updated_at_ms: now,
          is_removed: false,
        },
      );
      true
    })?;
    if action == ReminderAction::Complete {
      self.set_calendar_task_done(entry, true)?;
    }
    crate::read_state::update_marks(&self.store, |marks| marks.calendar_reminders += 1)
  }

  /// Runs a command of the calendar screens ([`CalendarCommand`]); writes go up with the next flush.
  pub(crate) async fn run_calendar_command(&mut self, command: CalendarCommand) -> Result<(), CoreError> {
    match command {
      CalendarCommand::SaveEntry { entry, scope, draft } => {
        self.save_calendar_entry(&entry, scope, &draft).map(drop)
      },
      CalendarCommand::DeleteEntry { entry, scope } => self.delete_calendar_entry(&entry, scope),
      CalendarCommand::SetTaskDone { entry, is_done } => self.set_calendar_task_done(&entry, is_done),
      CalendarCommand::RetryWrites { maybe_calendar } => self.retry_calendar_writes(maybe_calendar),
      CalendarCommand::DiscardWrite { entry } => self.discard_calendar_write(&entry),
      CalendarCommand::CreatePersonalCalendar { name, maybe_color } => {
        self.create_personal_calendar(&name, maybe_color).await.map(drop)
      },
      CalendarCommand::CreateTeamCalendar {
        space,
        name,
        maybe_color,
        edit_rule,
      } => self
        .create_group_calendar(super::MembersScope::Space(space), &name, maybe_color, edit_rule)
        .await
        .map(drop),
      CalendarCommand::CreateWorkspaceCalendar {
        name,
        maybe_color,
        edit_rule,
      } => self
        .create_group_calendar(super::MembersScope::Workspace, &name, maybe_color, edit_rule)
        .await
        .map(drop),
      CalendarCommand::ChangeCalendar { calendar, changes } => self.change_calendar(calendar, &changes).await,
      CalendarCommand::DeleteCalendar { calendar } => self.delete_calendar(calendar).await,
      CalendarCommand::SetProtection {
        calendar,
        is_readable,
        maybe_shared_name,
      } => match self
        .switch_calendar_protection(calendar, is_readable, maybe_shared_name.as_deref())
        .await?
      {
        ProtectionSwitchOutcome::Switched | ProtectionSwitchOutcome::Unchanged => Ok(()),
        ProtectionSwitchOutcome::Refused => Err(CoreError::InvalidRequest(
          "the workspace's signed rules or roles don't allow this protection switch".into(),
        )),
        ProtectionSwitchOutcome::NotYet => Err(CoreError::InvalidRequest(
          "this device can't switch the protection yet; try again shortly".into(),
        )),
      },
      CalendarCommand::ConfirmReadable { calendar } => self.confirm_calendar_readable(calendar),
      // A change that isn't through yet shows at the person, in the calendar's view.
      CalendarCommand::ShareCalendar {
        calendar,
        user,
        level,
      } => self.share_calendar(calendar, user, level).await.map(drop),
      CalendarCommand::WithdrawShare { calendar, user } => {
        self.withdraw_calendar_share(calendar, user).await.map(drop)
      },
      CalendarCommand::OfferToTeam { calendar, level } => {
        self.offer_calendar_to_team(calendar, level).await.map(drop)
      },
      CalendarCommand::EndTeamOffer { calendar } => self.end_calendar_team_offer(calendar).await.map(drop),
      CalendarCommand::LeaveCalendar { calendar } => self.leave_shared_calendar(calendar).await,
      CalendarCommand::SetSettings { settings } => self.set_calendar_settings(&settings),
      CalendarCommand::SetEntryReminders { entry, reminders } => self.set_entry_reminders(&entry, reminders),
      CalendarCommand::HandleReminder {
        entry,
        occurrence_starts_at_ms,
        action,
      } => self.record_reminder_action(&entry, occurrence_starts_at_ms, action),
      CalendarCommand::DismissConflict { id } => {
        calendar_store::dismiss_conflict(&self.store, id)?;
        calendar_store::note_changed(&self.store)
      },
      CalendarCommand::DismissChangeNotice { id } => {
        calendar_store::dismiss_change_notice(&self.store, id)?;
        calendar_store::note_changed(&self.store)
      },
      CalendarCommand::LoadOlder { from_ms } => self.load_older_calendar_entries(from_ms).await.map(drop),
      CalendarCommand::Refresh => self.sync_calendars(true).await.map(drop),
      CalendarCommand::EnsureDefault => self.ensure_default_calendar().await.map(drop),
      CalendarCommand::LookUpFreeBusy { lookup } => self.look_up_free_busy(&lookup).await,
      CalendarCommand::NoteViewer {
        maybe_zone,
        maybe_language,
      } => self.note_calendar_viewer(maybe_zone.as_deref(), maybe_language.as_deref()),
      CalendarCommand::AnswerMeeting { meeting, answer } => self.answer_meeting(meeting, answer).await,
      CalendarCommand::Unknown => Ok(()),
    }
  }

  /// Keeps the zone and language the calendar was last shown in, each only when it changed.
  fn note_calendar_viewer(
    &self,
    maybe_zone: Option<&str>,
    maybe_language: Option<&str>,
  ) -> Result<(), CoreError> {
    if let Some(zone) = maybe_zone {
      calendar_store::note_viewer_zone(&self.store, zone)?;
    }
    if let Some(language) = maybe_language {
      calendar_store::note_viewer_language(&self.store, language)?;
    }
    Ok(())
  }

  /// Queues `entry` as the content of its object (new, or replacing a queued change).
  fn queue_entry(
    &mut self,
    calendar: &StoredCalendar,
    event: CalendarEventId,
    entry_kind: CalendarEntryKind,
    mut entry: CalendarEntry,
    now: Timestamp,
  ) -> Result<(), CoreError> {
    entry.set_stamp(now);
    if calendar.server.kind.is_group() || calendar.is_shared_personal() {
      // The creator travels with the entry (docs/calendar.md §4.2b): the series' for an override,
      // this user for a new entry.
      let series_key = calendar_store::object_key(calendar.server.id, event, None);
      let maybe_creator = entry.maybe_created_by().or_else(|| {
        calendar_store::object(&self.store, &series_key)
          .ok()
          .flatten()
          .and_then(|series| {
            series
              .entries()
              .first()
              .and_then(|entry| entry.maybe_created_by())
          })
      });
      if !calendar.may_edit(maybe_creator) {
        return Err(CoreError::InvalidRequest(
          "only the entry's creator and admins edit it in this calendar".into(),
        ));
      }
      entry.set_created_by(maybe_creator.unwrap_or(self.account.user_id));
    }
    let maybe_recurrence = entry.maybe_recurrence_id.clone();
    let (maybe_occurrence, maybe_new_secret) = match &maybe_recurrence {
      Some(recurrence_id) => (
        Some(self.occurrence_key(calendar, event, &entry, recurrence_id)?),
        None,
      ),
      None => (None, None::<Base64Bytes>),
    };
    let key = calendar_store::object_key(calendar.server.id, event, maybe_occurrence.as_ref());
    let maybe_pending = calendar_store::pending(&self.store, &key)?;
    let maybe_stored = calendar_store::object(&self.store, &key)?;
    let previous_text = maybe_pending
      .as_ref()
      .and_then(|pending| match &pending.op {
        PendingOp::Put { ical } => Some(ical.clone()),
        PendingOp::Delete => None,
      })
      .or_else(|| maybe_stored.as_ref().and_then(|object| object.maybe_ical.clone()));
    let text = object_text(previous_text.as_deref(), entry);
    let write = match maybe_pending {
      Some(mut pending) => {
        pending.op = PendingOp::Put { ical: text };
        pending.entry_kind = entry_kind;
        pending.state = PendingState::Waiting;
        pending.attempts = 0;
        pending.next_attempt_ms = 0;
        pending.maybe_sent = None;
        pending
      },
      None => {
        let (base_revision, maybe_base_ical) = match &maybe_stored {
          Some(object) if object.maybe_parked.is_none() || object.revision > 0 => {
            (object.write_base(), object.maybe_ical.clone())
          },
          _ => (0, None),
        };
        PendingWrite {
          calendar_id: calendar.server.id,
          event_id: event,
          maybe_occurrence,
          maybe_recurrence_key: maybe_recurrence.as_ref().and_then(recurrence_key),
          maybe_series_secret: maybe_new_secret,
          entry_kind,
          op: PendingOp::Put { ical: text },
          base_revision,
          maybe_base_ical,
          maybe_sent: None,
          state: PendingState::Waiting,
          attempts: 0,
          next_attempt_ms: 0,
        }
      },
    };
    calendar_store::put_pending(&self.store, &write)?;
    calendar_store::note_changed(&self.store)
  }

  /// Queues the deletion of a stored object; a change of it that waits is replaced.
  fn queue_delete(&mut self, object: &StoredObject) -> Result<(), CoreError> {
    let key = calendar_store::object_key(
      object.calendar_id,
      object.event_id,
      object.maybe_occurrence.as_ref(),
    );
    if object.is_deleted || object.revision == 0 {
      return calendar_store::drop_pending(&self.store, &key);
    }
    let maybe_pending = calendar_store::pending(&self.store, &key)?;
    let (base_revision, maybe_base_ical) = maybe_pending.as_ref().map_or_else(
      || (object.write_base(), object.maybe_ical.clone()),
      |pending| (pending.base_revision, pending.maybe_base_ical.clone()),
    );
    let write = PendingWrite {
      calendar_id: object.calendar_id,
      event_id: object.event_id,
      maybe_occurrence: object.maybe_occurrence.clone(),
      maybe_recurrence_key: object.maybe_recurrence_key.clone(),
      maybe_series_secret: None,
      entry_kind: object.entry_kind.clone(),
      op: PendingOp::Delete,
      base_revision,
      maybe_base_ical,
      maybe_sent: None,
      state: PendingState::Waiting,
      attempts: 0,
      next_attempt_ms: 0,
    };
    calendar_store::put_pending(&self.store, &write)
  }

  fn drop_pending_override(
    &mut self,
    calendar: CalendarId,
    event: CalendarEventId,
    key: &str,
  ) -> Result<(), CoreError> {
    for (pending_key, write) in calendar_store::pending_writes(&self.store)? {
      let is_new_override = write.calendar_id == calendar
        && write.event_id == event
        && write.maybe_recurrence_key.as_deref() == Some(key)
        && write.base_revision == 0;
      if is_new_override {
        calendar_store::drop_pending(&self.store, &pending_key)?;
      }
    }
    Ok(())
  }

  fn event_objects_stored(
    &self,
    calendar: CalendarId,
    event: CalendarEventId,
  ) -> Result<Vec<StoredObject>, CoreError> {
    Ok(
      calendar_store::objects(&self.store, calendar)?
        .into_iter()
        .filter(|object| object.event_id == event)
        .collect(),
    )
  }

  /// The server's key of an override: its `RECURRENCE-ID` in a readable calendar, an HMAC under
  /// the series' secret in an encrypted one (e2ee.md §4.15).
  fn occurrence_key(
    &mut self,
    calendar: &StoredCalendar,
    event: CalendarEventId,
    entry: &CalendarEntry,
    recurrence_id: &CalendarTime,
  ) -> Result<CalendarOccurrenceKey, CoreError> {
    let (is_readable, _) = self.verified_protection(calendar)?;
    if is_readable {
      return plain_occurrence_key(recurrence_id)
        .ok_or_else(|| CoreError::InvalidRequest("an occurrence outside the representable range".into()));
    }
    let secret = self
      .series_secret(calendar.server.id, event)?
      .ok_or_else(|| CoreError::InvalidRequest("the series isn't readable on this device yet".into()))?;
    let text = recurrence_id_text(entry)
      .ok_or_else(|| CoreError::InvalidRequest("an override without a RECURRENCE-ID".into()))?;
    let key = OccurrenceKey::derive(
      &secret,
      convert::calendar(calendar.server.id),
      crypto_event(event),
      &text,
    )?;
    CalendarOccurrenceKey::parse(key.as_str()).map_err(|error| CoreError::InvalidRequest(error.to_string()))
  }

  /// A series' secret: kept with the stored series, or with this device's waiting write of a new
  /// series; a series without one (written as plaintext) gets one now, kept with its next write.
  fn series_secret(
    &mut self,
    calendar: CalendarId,
    event: CalendarEventId,
  ) -> Result<Option<SeriesSecret>, CoreError> {
    let key = calendar_store::object_key(calendar, event, None);
    let maybe_bytes = calendar_store::pending(&self.store, &key)?
      .and_then(|write| write.maybe_series_secret)
      .or(calendar_store::object(&self.store, &key)?.and_then(|object| object.maybe_series_secret));
    if let Some(bytes) = maybe_bytes {
      return Ok(
        <[u8; 32]>::try_from(bytes.as_slice())
          .ok()
          .map(SeriesSecret::from_bytes),
      );
    }
    let Some(mut write) = calendar_store::pending(&self.store, &key)? else {
      return Ok(None);
    };
    let secret = SeriesSecret::generate(&mut OsRng);
    write.maybe_series_secret = Some(Base64Bytes::new(secret.to_bytes().to_vec()));
    write.maybe_sent = None;
    calendar_store::put_pending(&self.store, &write)?;
    Ok(Some(secret))
  }

  /// Sends one write. `Ok(true)`: the server took it. `Ok(false)`: it waits (merged after a
  /// conflict, held for a confirmation, keys not here yet, or failed for good).
  async fn send_calendar_write(&mut self, key: &str, mut write: PendingWrite) -> Result<bool, CoreError> {
    let Some(mut calendar) = calendar_store::calendar(&self.store, write.calendar_id)? else {
      self.fail_write(write, WriteFailure::CalendarGone)?;
      return Ok(false);
    };
    if calendar.server.is_archived {
      self.fail_write(write, WriteFailure::Archived)?;
      return Ok(false);
    }
    if calendar.is_shared_personal() && calendar.sharing_state().is_none() {
      // This device isn't in the group yet: the edit waits, and is sealed there (§5.4).
      return self.hold_write(write);
    }
    let synced = token_position(calendar.maybe_token.as_ref()).max(write.base_revision);
    let state = self.calendar_plaintext_state(&calendar)?;
    let (maybe_payload, maybe_seal) = match state {
      PlaintextState::NeedsConfirmation => {
        write.state = PendingState::NeedsConfirmation;
        calendar_store::put_pending(&self.store, &write)?;
        calendar_store::note_changed(&self.store)?;
        return Ok(false);
      },
      // Nothing goes up while the signed policy forbids a readable calendar.
      PlaintextState::Held => return Ok(false),
      PlaintextState::Plain { .. } => match (&write.maybe_sent, &write.op) {
        (Some(sent), _)
          if sent.base_revision == write.base_revision && is_plain(sent.maybe_payload.as_ref()) =>
        {
          (sent.maybe_payload.clone(), None)
        },
        (_, PendingOp::Put { ical }) => (
          Some(CalendarPayload::Plain {
            ical: ICalendarText::new(ical.clone()),
          }),
          None,
        ),
        (_, PendingOp::Delete) => (None, None),
      },
      PlaintextState::Sealed { counter } => {
        let maybe_reused = write
          .maybe_sent
          .as_ref()
          .filter(|sent| sent.base_revision == write.base_revision)
          .and_then(|sent| match &sent.maybe_payload {
            // Never again in the old form once the calendar is shared.
            Some(CalendarPayload::Sealed(sealed))
              if sealed.maybe_mls_epoch.is_some() == calendar.sealing_group().is_some() =>
            {
              Some(sealed.clone())
            },
            _ => None,
          });
        match maybe_reused {
          Some(sealed) => (Some(CalendarPayload::Sealed(sealed)), None),
          None => match self.seal_write(&calendar, &mut write, counter, synced).await? {
            Some(sealed) => (
              Some(CalendarPayload::Sealed(sealed.payload.clone())),
              Some((sealed.order, sealed.position)),
            ),
            None => {
              self.fail_write(write, WriteFailure::NoKeys)?;
              return Ok(false);
            },
          },
        }
      },
    };
    write.maybe_sent = Some(SentWrite {
      base_revision: write.base_revision,
      maybe_payload: maybe_payload.clone(),
    });
    calendar_store::put_pending(&self.store, &write)?;
    match self.post_calendar_write(&write).await {
      Ok(answer) => {
        self.take_own_write(&mut calendar, key, &write, answer.object.revision, maybe_seal)?;
        calendar_store::drop_pending(&self.store, key)?;
        Ok(true)
      },
      Err(error) if error.is_version_conflict() => {
        self.resolve_calendar_conflict(key, write).await?;
        Ok(false)
      },
      Err(error) if error.is_transient() => Err(error.into()),
      Err(error) if error.error_code() == Some(&ErrorCode::CalendarShared) => {
        // Shared on another device since: this one hears of it now, joins the group and seals the
        // same edit there (§5.4).
        write.maybe_sent = None;
        self.note_calendar_list_stale()?;
        self.hold_write(write)
      },
      Err(error) => {
        let reason = failure_of(&error);
        tracing::warn!(calendar_id = %write.calendar_id, %error, "the server refused a calendar write");
        self.fail_write(write, reason)?;
        Ok(false)
      },
    }
  }

  /// Seals an object of a shared calendar again as it is, signed by this device (docs/calendar.md
  /// §5.4): one from before the first share, or one a former editor wrote last. The user's own
  /// waiting change of the entry stays in the outbox, on top of the new revision.
  pub(super) async fn reseal_object(&mut self, object: &StoredObject) -> Result<Reseal, CoreError> {
    let Some(mut calendar) = calendar_store::calendar(&self.store, object.calendar_id)? else {
      return Ok(Reseal::Impossible);
    };
    let Some(mut write) = PendingWrite::reseal_of(object) else {
      return Ok(Reseal::Impossible);
    };
    let synced = token_position(calendar.maybe_token.as_ref()).max(write.base_revision);
    let Some(sealed) = self.seal_write(&calendar, &mut write, 0, synced).await? else {
      return Ok(Reseal::Impossible);
    };
    write.maybe_sent = Some(SentWrite {
      base_revision: write.base_revision,
      maybe_payload: Some(CalendarPayload::Sealed(sealed.payload.clone())),
    });
    let revision = match self.post_calendar_write(&write).await {
      Ok(answer) => answer.object.revision,
      Err(error) if error.is_version_conflict() => return Ok(Reseal::Outdated),
      Err(error) => return Err(error.into()),
    };
    let key = calendar_store::object_key(
      object.calendar_id,
      object.event_id,
      object.maybe_occurrence.as_ref(),
    );
    self.take_own_write(
      &mut calendar,
      &key,
      &write,
      revision,
      Some((sealed.order, sealed.position)),
    )?;
    if let Some(mut waiting) = calendar_store::pending(&self.store, &key)?
      && waiting.base_revision == object.write_base()
    {
      waiting.base_revision = revision;
      waiting.maybe_sent = None;
      calendar_store::put_pending(&self.store, &waiting)?;
    }
    Ok(Reseal::Sealed)
  }

  /// Sends a write as [`PendingWrite::maybe_sent`] holds it.
  async fn post_calendar_write(&self, write: &PendingWrite) -> Result<CalendarObjectWriteResponse, ApiError> {
    let maybe_payload = write
      .maybe_sent
      .as_ref()
      .and_then(|sent| sent.maybe_payload.clone());
    match (&write.op, maybe_payload) {
      (PendingOp::Put { .. }, Some(payload)) => {
        let request = PutCalendarObjectRequest {
          device_id: self.account.device_id,
          maybe_occurrence: write.maybe_occurrence.clone(),
          entry_kind: write.entry_kind.clone(),
          base_revision: write.base_revision,
          payload,
        };
        self
          .api
          .put_calendar_object(write.calendar_id, write.event_id, &request)
          .await
      },
      (PendingOp::Put { .. }, None) => Err(ApiError::Status {
        status: 400,
        maybe_body: Some(ErrorBody::new(
          ErrorCode::InvalidRequest,
          "an entry without content",
        )),
        maybe_retry_after: None,
      }),
      (PendingOp::Delete, maybe_payload) => {
        let request = DeleteCalendarObjectRequest {
          device_id: self.account.device_id,
          maybe_occurrence: write.maybe_occurrence.clone(),
          base_revision: write.base_revision,
          maybe_tombstone: match maybe_payload {
            Some(CalendarPayload::Sealed(sealed)) => Some(sealed),
            _ => None,
          },
        };
        self
          .api
          .delete_calendar_object(write.calendar_id, write.event_id, &request)
          .await
      },
    }
  }

  /// Keeps a write for a later round.
  fn hold_write(&self, mut write: PendingWrite) -> Result<bool, CoreError> {
    write.next_attempt_ms = self.now_ms().saturating_add(RETRY_BASE_MS);
    calendar_store::put_pending(&self.store, &write)?;
    Ok(false)
  }

  /// Seals a write for an encrypted calendar. `None`: the keys aren't on this device.
  async fn seal_write(
    &mut self,
    calendar: &StoredCalendar,
    write: &mut PendingWrite,
    counter: u64,
    synced: u64,
  ) -> Result<Option<Sealed>, CoreError> {
    let maybe_group = if calendar.server.kind.is_group() {
      let group = match (
        calendar.server.maybe_conversation_id,
        super::MembersScope::of_calendar(&calendar.server),
      ) {
        (Some(group), _) => group,
        (None, Some(scope)) => self.ensure_members_group(scope).await?,
        (None, None) => return Ok(None),
      };
      if !self.has_group(group)? {
        return Ok(None);
      }
      Some(group)
    } else if calendar.is_shared_personal() {
      match calendar.sealing_group() {
        Some(group) if self.has_group(group)? => Some(group),
        _ => return Ok(None),
      }
    } else {
      if !self.ensure_calendar_ring(calendar, false).await? {
        return Ok(None);
      }
      None
    };
    let maybe_series_secret = match (&write.op, &write.maybe_occurrence) {
      (PendingOp::Put { .. }, None) => {
        let secret = self
          .series_secret(calendar.server.id, write.event_id)?
          .unwrap_or_else(|| SeriesSecret::generate(&mut OsRng));
        // Goes with the write into the stored object: this device needs it for the occurrences.
        write.maybe_series_secret = Some(Base64Bytes::new(secret.to_bytes().to_vec()));
        Some(secret)
      },
      (PendingOp::Put { .. }, Some(_)) => match self.series_secret(calendar.server.id, write.event_id)? {
        Some(secret) => Some(secret),
        None => return Ok(None),
      },
      (PendingOp::Delete, _) => None,
    };
    let maybe_epoch = match maybe_group {
      Some(group) => Some(self.group_or_error(group)?.epoch()),
      None => None,
    };
    let maybe_occurrence = match &write.maybe_occurrence {
      Some(key) => Some(OccurrenceKey::parse(key.as_str())?),
      None => None,
    };
    let address = ObjectAddress {
      calendar_id: convert::calendar(calendar.server.id),
      event_id: crypto_event(write.event_id),
      maybe_occurrence,
    };
    let writer = Writer {
      user_id: convert::user(self.account.user_id),
      device_id: convert::device(self.account.device_id),
    };
    let basis = WriteBasis {
      based_on_revision: write.base_revision,
      synced_revision: synced,
      protection_counter: counter,
    };
    let sealing_key = match (maybe_group, maybe_epoch) {
      (Some(group), Some(epoch)) => match self.account.key_bag.ring(convert::conversation(group)) {
        Some(ring) => SealingKey::Team { ring, epoch },
        None => return Ok(None),
      },
      _ => match self
        .account
        .key_bag
        .calendar_ring(convert::calendar(calendar.server.id))
      {
        Some(ring) => SealingKey::Personal(ring),
        None => return Ok(None),
      },
    };
    let sealed = match &write.op {
      PendingOp::Put { ical } => {
        let Some(secret) = &maybe_series_secret else {
          return Ok(None);
        };
        let content = match write.maybe_occurrence {
          None => ObjectContent::Series {
            series_secret: secret,
            body: ical.as_bytes(),
          },
          Some(_) => {
            let entries = calendar_store::parse_entries(ical);
            let Some(recurrence_id) = entries.first().and_then(recurrence_id_text) else {
              return Ok(None);
            };
            return Ok(Some(self.seal_override(
              sealing_key,
              &address,
              write,
              writer,
              basis,
              secret,
              &recurrence_id,
              ical,
              calendar,
            )?));
          },
        };
        seal_object(
          sealing_key,
          &address,
          crypto_kind(&write.entry_kind),
          writer,
          basis,
          content,
          &self.account.device,
          &mut OsRng,
        )?
      },
      PendingOp::Delete => seal_tombstone(
        sealing_key,
        &address,
        writer,
        basis,
        &self.account.device,
        &mut OsRng,
      )?,
    };
    let order = self.key_order_of(calendar, sealed.maybe_epoch, sealed.content_key_id);
    Ok(Some(Sealed {
      payload: SealedCalendarPayload {
        content_key_id: Base64Bytes::new(sealed.content_key_id.as_bytes().to_vec()),
        maybe_mls_epoch: sealed.maybe_epoch,
        ciphertext: Base64Bytes::new(sealed.envelope),
      },
      order,
      position: synced.max(write.base_revision),
    }))
  }

  #[allow(clippy::too_many_arguments)]
  fn seal_override(
    &self,
    sealing_key: SealingKey<'_>,
    address: &ObjectAddress,
    write: &PendingWrite,
    writer: Writer,
    basis: WriteBasis,
    secret: &SeriesSecret,
    recurrence_id: &str,
    ical: &str,
    calendar: &StoredCalendar,
  ) -> Result<Sealed, CoreError> {
    let sealed = seal_object(
      sealing_key,
      address,
      crypto_kind(&write.entry_kind),
      writer,
      basis,
      ObjectContent::Override {
        series_secret: secret,
        recurrence_id,
        body: ical.as_bytes(),
      },
      &self.account.device,
      &mut OsRng,
    )?;
    let order = self.key_order_of(calendar, sealed.maybe_epoch, sealed.content_key_id);
    Ok(Sealed {
      payload: SealedCalendarPayload {
        content_key_id: Base64Bytes::new(sealed.content_key_id.as_bytes().to_vec()),
        maybe_mls_epoch: sealed.maybe_epoch,
        ciphertext: Base64Bytes::new(sealed.envelope),
      },
      order,
      position: basis.synced_revision.max(basis.based_on_revision),
    })
  }

  pub(super) fn ring_position(
    &self,
    calendar: CalendarId,
    key: teamcraft_crypto::content_key::ContentKeyId,
  ) -> u64 {
    self
      .account
      .key_bag
      .calendar_ring(convert::calendar(calendar))
      .and_then(|ring| ring.keys().iter().position(|candidate| candidate.id() == key))
      .and_then(|position| u64::try_from(position).ok())
      .unwrap_or(0)
  }

  /// Keeps what the server took as this device's own object: its content is what was sent, signed
  /// by this device (or plaintext this device wrote).
  fn take_own_write(
    &mut self,
    calendar: &mut StoredCalendar,
    key: &str,
    write: &PendingWrite,
    revision: u64,
    maybe_seal: Option<(u64, u64)>,
  ) -> Result<(), CoreError> {
    let maybe_existing = calendar_store::object(&self.store, key)?;
    if let Some((order, position)) = maybe_seal {
      calendar.note_key_mark(order, position);
      calendar_store::put_calendar(&self.store, calendar)?;
    }
    let floor = maybe_existing
      .as_ref()
      .and_then(|existing| existing.maybe_floor)
      .map_or(write.base_revision, |floor| floor.max(write.base_revision));
    let object = StoredObject {
      calendar_id: write.calendar_id,
      event_id: write.event_id,
      maybe_occurrence: write.maybe_occurrence.clone(),
      entry_kind: write.entry_kind.clone(),
      revision,
      maybe_floor: Some(floor),
      is_deleted: matches!(write.op, PendingOp::Delete),
      is_pruned: false,
      maybe_ical: match &write.op {
        PendingOp::Put { ical } => Some(ical.clone()),
        PendingOp::Delete => None,
      },
      maybe_series_secret: write.maybe_series_secret.clone().or_else(|| {
        maybe_existing
          .as_ref()
          .and_then(|existing| existing.maybe_series_secret.clone())
      }),
      maybe_recurrence_key: write.maybe_recurrence_key.clone(),
      author: AuthorMark::Verified,
      writer_user_id: self.account.user_id,
      writer_device_id: self.account.device_id,
      is_first_seen_after_removal: false,
      maybe_parked: None,
      maybe_sealed_epoch: match write.maybe_sent.as_ref().map(|sent| &sent.maybe_payload) {
        Some(Some(CalendarPayload::Sealed(sealed))) => sealed.maybe_mls_epoch,
        _ => None,
      },
      maybe_refused_revision: None,
      is_gone: false,
    };
    calendar_store::put_object(&self.store, &object)
  }

  /// Somebody else wrote the object since this write's base: read their version, merge, try again.
  async fn resolve_calendar_conflict(&mut self, key: &str, mut write: PendingWrite) -> Result<(), CoreError> {
    write.attempts = write.attempts.saturating_add(1);
    if write.attempts > MAX_CONFLICT_ROUNDS {
      return self.fail_write(write, WriteFailure::Refused);
    }
    // Theirs comes in through the change feed, judged like any object.
    self.note_calendar_stale(write.calendar_id)?;
    Box::pin(self.sync_calendars(false)).await?;
    let maybe_theirs =
      calendar_store::object(&self.store, key)?.filter(|object| object.maybe_parked.is_none());
    write.maybe_sent = None;
    match (&write.op, maybe_theirs) {
      (PendingOp::Delete, None) => return calendar_store::drop_pending(&self.store, key),
      (PendingOp::Delete, Some(theirs)) if theirs.is_deleted => {
        return calendar_store::drop_pending(&self.store, key);
      },
      (PendingOp::Delete, Some(theirs)) => {
        write.base_revision = theirs.write_base();
        write.maybe_base_ical = theirs.maybe_ical;
      },
      (PendingOp::Put { .. }, None) => {},
      (PendingOp::Put { .. }, Some(theirs)) if theirs.is_deleted || theirs.maybe_ical.is_none() => {
        // Deleted meanwhile: this device's version comes back as the newer write.
        write.base_revision = theirs.write_base();
        write.maybe_base_ical = None;
      },
      (PendingOp::Put { ical }, Some(theirs)) => {
        let theirs_text = theirs.maybe_ical.clone().unwrap_or_default();
        let (merged, notice) = merge_texts(write.maybe_base_ical.as_deref(), ical, &theirs_text);
        if let Some(MergeNotice {
          title,
          fields,
          maybe_losing,
        }) = notice
        {
          calendar_store::note_conflict(
            &self.store,
            ConflictNotice {
              id: 0,
              entry: EntryRef {
                calendar_id: write.calendar_id,
                event_id: write.event_id,
                maybe_recurrence_key: write.maybe_recurrence_key.clone(),
              },
              title,
              fields,
              maybe_losing,
            },
          )?;
        }
        write.op = PendingOp::Put { ical: merged };
        write.base_revision = theirs.write_base();
        write.maybe_base_ical = Some(theirs_text);
      },
    }
    calendar_store::put_pending(&self.store, &write)?;
    calendar_store::note_changed(&self.store)
  }

  fn fail_write(&mut self, mut write: PendingWrite, reason: WriteFailure) -> Result<(), CoreError> {
    write.state = PendingState::Failed { reason };
    write.maybe_sent = None;
    calendar_store::put_pending(&self.store, &write)?;
    calendar_store::note_changed(&self.store)
  }

  /// Has the calendar read again before anything else is decided about it.
  pub(super) fn note_calendar_stale(&self, calendar: CalendarId) -> Result<(), CoreError> {
    if let Some(mut stored) = calendar_store::calendar(&self.store, calendar)?
      && !stored.is_stale
    {
      stored.is_stale = true;
      calendar_store::put_calendar(&self.store, &stored)?;
    }
    Ok(())
  }

  fn writable_calendar(&self, calendar: CalendarId) -> Result<StoredCalendar, CoreError> {
    let stored = calendar_store::calendar(&self.store, calendar)?
      .ok_or_else(|| CoreError::InvalidRequest(format!("calendar {calendar} isn't known on this device")))?;
    if stored.server.is_archived {
      return Err(CoreError::InvalidRequest("the calendar is archived".into()));
    }
    if !stored.can_write() {
      return Err(CoreError::InvalidRequest(
        "the calendar is shared with this user to read only".into(),
      ));
    }
    Ok(stored)
  }

  fn now_timestamp(&self) -> Timestamp {
    Timestamp::from_millisecond(self.now_ms()).unwrap_or(Timestamp::UNIX_EPOCH)
  }
}

/// On a team calendar, and one somebody shares with the user, the reminders of the shared entry stay
/// as they were (a new entry gets none): each member's own reminders are their account data (§8, `set_entry_reminders`), so an editor
/// showing them never writes them into the shared entry.
fn keep_shared_reminders(
  calendar: &StoredCalendar,
  maybe_base: Option<&CalendarEntry>,
  entry: &mut CalendarEntry,
) {
  if calendar.has_own_reminders() {
    entry.reminders = maybe_base.map(|base| base.reminders.clone()).unwrap_or_default();
  }
}

/// An override of `series` at the occurrence `key`: the series' values at that occurrence.
fn override_of(series: &CalendarEntry, key: &str) -> Option<CalendarEntry> {
  let occurrence = find_occurrence(series, key)?;
  let mut entry = series.clone();
  entry.maybe_recurrence_id = occurrence.maybe_recurrence_id.clone();
  entry.recurrence = Recurrence::default();
  match &mut entry.details {
    EntryDetails::Event(event) => {
      event.timing = match (&occurrence.start, &occurrence.end) {
        (CalendarTime::Date(start), CalendarTime::Date(end)) => EventTiming::AllDay {
          start: *start,
          end: *end,
        },
        (CalendarTime::Time(start), CalendarTime::Time(end)) => EventTiming::Timed {
          start: start.clone(),
          end: end.clone(),
        },
        _ => return None,
      };
    },
    EntryDetails::Task(task) => {
      task.maybe_due = Some(occurrence.end.clone());
      if task.maybe_start.is_some() {
        task.maybe_start = Some(occurrence.start.clone());
      }
    },
  }
  Some(entry)
}

fn recurrence_id_of(series: &CalendarEntry, key: &str) -> Option<CalendarTime> {
  find_occurrence(series, key)?.maybe_recurrence_id
}

fn find_occurrence(
  series: &CalendarEntry,
  key: &str,
) -> Option<teamcraft_client_api::calendar::expand::Occurrence> {
  let viewer = TimeZone::UTC;
  let instant = recurrence_key_instant(key, &viewer)?;
  let margin = SignedDuration::from_hours(48);
  let expanded = occurrences_between(
    series,
    &[],
    instant.checked_sub(margin).ok()?,
    instant.checked_add(margin).ok()?,
    &viewer,
    &ExpansionLimits::default(),
  );
  expanded.occurrences.into_iter().find(|occurrence| {
    occurrence
      .maybe_recurrence_id
      .as_ref()
      .and_then(recurrence_key)
      .as_deref()
      == Some(key)
  })
}

/// The `RECURRENCE-ID` exactly as the entry's iCalendar text writes it.
fn recurrence_id_text(entry: &CalendarEntry) -> Option<String> {
  entry_to_component(entry)
    .property("RECURRENCE-ID")
    .map(|property| property.value.clone())
}

/// The object's text with `entry` replacing the entry of the same occurrence, keeping what else
/// the calendar object carried (other tools' properties, time zones).
fn object_text(maybe_previous: Option<&str>, entry: CalendarEntry) -> String {
  let mut object = maybe_previous
    .and_then(|text| CalendarObject::parse(text, &ParseLimits::default()).ok())
    .unwrap_or_default();
  match object
    .entries
    .iter_mut()
    .find(|candidate| candidate.maybe_recurrence_id == entry.maybe_recurrence_id)
  {
    Some(slot) => *slot = entry,
    None => object.entries = vec![entry],
  }
  object.to_ical()
}

/// Merges this device's text with theirs against the base. Returns the merged text and, when
/// both changed a field differently, the notice: the title, the fields and their losing version.
fn merge_texts(maybe_base: Option<&str>, ours: &str, theirs: &str) -> (String, Option<MergeNotice>) {
  let ours_entries = calendar_store::parse_entries(ours);
  let theirs_entries = calendar_store::parse_entries(theirs);
  let base_entries = maybe_base.map(calendar_store::parse_entries).unwrap_or_default();
  let (Some(ours_entry), Some(theirs_entry)) = (ours_entries.first(), theirs_entries.first()) else {
    return (ours.to_owned(), None);
  };
  let Some(base_entry) = base_entries.first() else {
    // Nothing to merge against: this device's version is the later save.
    return (ours.to_owned(), None);
  };
  let outcome = merge_entries(base_entry, ours_entry, theirs_entry);
  let notice = (!outcome.conflicts.is_empty()).then(|| MergeNotice {
    title: outcome.merged.title.clone(),
    fields: outcome
      .conflicts
      .iter()
      .map(|field| format!("{field:?}").to_lowercase())
      .collect(),
    maybe_losing: Some(draft_of(theirs_entry)),
  });
  (object_text(Some(ours), outcome.merged), notice)
}

fn kind_of(entry: &CalendarEntry) -> CalendarEntryKind {
  if entry.is_task() {
    CalendarEntryKind::Task
  } else {
    CalendarEntryKind::Event
  }
}

fn is_plain(maybe_payload: Option<&CalendarPayload>) -> bool {
  !matches!(maybe_payload, Some(CalendarPayload::Sealed(_)))
}

fn draft_error(problems: Vec<teamcraft_client_api::calendar::view::DraftProblem>) -> CoreError {
  CoreError::InvalidRequest(format!("the entry's fields: {problems:?}"))
}

/// Why the server refused a write for good.
fn failure_of(error: &ApiError) -> WriteFailure {
  match error.error_code() {
    Some(ErrorCode::CalendarNotFound) => WriteFailure::CalendarGone,
    Some(ErrorCode::CalendarArchived) => WriteFailure::Archived,
    Some(ErrorCode::CalendarLimit) => WriteFailure::Full,
    Some(ErrorCode::PayloadTooLarge) => WriteFailure::TooLarge,
    _ if error.is_forbidden() => WriteFailure::NotAllowed,
    _ if error.is_not_found() => WriteFailure::CalendarGone,
    _ => WriteFailure::Refused,
  }
}

pub(super) fn retry_delay_ms(attempts: u32) -> i64 {
  let shift = attempts.saturating_sub(1).min(10);
  RETRY_BASE_MS.saturating_mul(1_i64 << shift).min(RETRY_MAX_MS)
}

/// The event ID of the series a split of `event` at the occurrence `key` starts (e2ee.md §4.15).
fn split_event_id(event: CalendarEventId, key: &str) -> CalendarEventId {
  CalendarEventId::from_bytes(
    *teamcraft_crypto::calendar::split_event_id(crypto_event(event), key).as_bytes(),
  )
}
