//! Calendar sync (docs/calendar.md §4, §5, §11, e2ee.md §4.15): the calendar list, each calendar's
//! objects by sync token, opening and judging what the server hands over, the default calendar, team
//! calendar management and the protection switch. The writes and their outbox are
//! [`super::calendar_writes`]; what the screens read is [`crate::calendar_store`].
//!
//! - **No polling.** The list and every calendar are read once per gateway connection; in between
//!   `calendar_update` events mark a calendar stale (or the list, when its version moved) and the
//!   upkeep reads just that ([`Client::sync_calendars`]). Space membership changes and commits of a
//!   members group mark the list stale too.
//! - **Tokens.** Changes come by `changes?since=`; an expired token (`410`) lists the calendar
//!   fully, keeps the first page's token and asks for the changes since it.
//! - **Judging.** Every sealed object is opened with the calendar's keys, checked against the
//!   highest revision this device accepted (`check_revision`) and its writer judged; the result is
//!   a mark the screens show ([`AuthorMark`]), never a silent drop, except for what crypto refuses
//!   outright. Plaintext objects of readable calendars are marked unsigned. An object whose keys
//!   haven't arrived is parked and tried again with the next sync.

use std::collections::BTreeSet;

use rand_core::OsRng;
use serde::{Deserialize, Serialize};
#[cfg(doc)]
use teamcraft_client_api::calendar::view::CalendarCommand;
use teamcraft_client_api::calendar::view::{
  AuthorMark, CalendarChangeNotice, CalendarChanges, ColorChange, EntryChange, EntryRef,
  ProtectionNoticeView, ReadableByView, recurrence_key,
};
use teamcraft_crypto::calendar::{
  Authorship, CalendarCryptoError, CalendarKeyRing, CalendarProtection as CryptoProtection, DeviceListing,
  KeyStanding, ObjectAddress, OccurrenceKey, OpeningKeys, ProtectionAdvance, ProtectionSwitch, SealInfo,
  SealedObject, SeriesSecret, SignedProtectionSwitch, TeamWriterFacts, Writer, accept_protection_switch,
  check_revision, judge_personal_writer, judge_share_writer, judge_team_writer, open_object, open_tombstone,
};
use teamcraft_crypto::content_key::ContentKeyId;
use teamcraft_crypto::identity::DeviceSigningPublicKey;
use teamcraft_proto::{
  Base64Bytes, CalendarChangesQuery, CalendarDetails, CalendarEditRule, CalendarEntryKind, CalendarEventId,
  CalendarId, CalendarKind, CalendarObjectResponse, CalendarPayload, CalendarProtection, CalendarResponse,
  CalendarSyncToken, CreatePersonalCalendarRequest, CreateTeamCalendarRequest, DeviceId, ErrorCode,
  IdempotencyKey, ListCalendarObjectsQuery, MAX_CALENDAR_ACCESS_NAME_CHARS, SetCalendarProtectionRequest,
  SpaceId, UpdateCalendarRequest, UserId,
};

use super::calendar_anchors::AnchorVerdict;
use super::{Client, MembersScope, ProtectionCommit};
use crate::account_data::CalendarProtectionFloor;
use crate::api::ServerApi;
use crate::calendar_store::{
  self, CalendarEditor, PendingOp, PendingState, PendingWrite, SeenSwitch, StoredCalendar, StoredObject,
};
use crate::convert;
use crate::error::CoreError;
use crate::records;
use crate::store::{LocalStore, Table};

/// Where the calendar list's state is kept, in [`Table::SyncState`].
const LIST_STATE_KEY: &str = "calendar_list";
/// `calendar_update` events the gateway noted for the next calendar round ([`QueuedUpdates`]).
const QUEUED_UPDATES_KEY: &str = "calendar_updates";
/// At most this many calendars' events wait for the round; past it the whole list is read again,
/// which covers them all, so a flood of events can't grow the record without bound.
const MAX_QUEUED_UPDATES: usize = 256;
/// Where the epochs of a shared personal calendar's group begin in the order of its keys: after
/// every key of the owner's own ring, which sealed the calendar before.
const SHARED_KEY_ORDER: u64 = 1 << 32;

/// What came of switching a calendar's protection (docs/calendar.md §5.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProtectionSwitchOutcome {
  /// Switched; the history goes up in the new form through the outbox.
  Switched,
  /// It already was so.
  Unchanged,
  /// Not allowed: the signed policy (`calendar_caldav`) forbids it, or (team calendars) this user
  /// isn't a workspace owner or admin of the signed roster.
  Refused,
  /// This device can't judge the roster or policy yet, or has no members group: try again later.
  NotYet,
}

/// The calendar list's sync state.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct ListState {
  /// The list (or a calendar's metadata) changed since it was last read.
  #[serde(default)]
  is_stale: bool,
  /// The list was read at least once.
  #[serde(default)]
  is_listed: bool,
}

/// How an object from the server was judged.
/// The `calendar_update` events the gateway took since the last calendar round, newest per
/// calendar. The gateway only notes them: judging them needs the stored calendars, whose code is
/// the calendar round's (in the web client a module of its own, which a guest's page never loads).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct QueuedUpdates {
  #[serde(default)]
  updates: Vec<QueuedUpdate>,
  /// More calendars than [`MAX_QUEUED_UPDATES`] had events: the list is read again.
  #[serde(default)]
  has_overflowed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct QueuedUpdate {
  calendar: CalendarId,
  token: CalendarSyncToken,
  version: u64,
}

enum Judged {
  Taken(Box<StoredObject>),
  /// Not judgeable yet (keys, writer's key, series secret): tried again later.
  Parked,
  /// Refused for good: kept as before.
  Refused(String),
}

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// Brings the calendars up to date: the list when it is stale (or `is_full`, after a gateway
  /// connection), then every calendar marked stale (all of them when `is_full`). Creates the
  /// user's default calendar once (§4.1). Returns whether anything shown changed.
  pub async fn sync_calendars(&mut self, is_full: bool) -> Result<bool, CoreError> {
    let state = self.calendar_list_state()?;
    let mut is_changed = false;
    if is_full {
      // Back on the network: writes that failed on the way go now, not after their pause.
      for (_, mut write) in calendar_store::pending_writes(&self.store)? {
        if write.state == PendingState::Waiting && write.next_attempt_ms > 0 {
          write.next_attempt_ms = 0;
          calendar_store::put_pending(&self.store, &write)?;
        }
      }
    }
    if is_full || state.is_stale || !state.is_listed {
      is_changed |= self.refresh_calendar_list().await?;
    }
    for calendar in calendar_store::calendars(&self.store)? {
      let has_parked = calendar_store::objects(&self.store, calendar.server.id)?
        .iter()
        .any(|object| object.maybe_parked.is_some());
      let is_due = is_full || calendar.is_stale || calendar.maybe_token.is_none() || has_parked;
      if !is_due {
        continue;
      }
      match self.sync_calendar(calendar.server.id).await {
        Ok(changed) => is_changed |= changed,
        Err(error) if error.is_transient() => return Err(error),
        Err(error) => {
          tracing::warn!(calendar_id = %calendar.server.id, %error, "a calendar could not be synced");
          if let Some(mut stored) = calendar_store::calendar(&self.store, calendar.server.id)? {
            stored.has_failed = true;
            calendar_store::put_calendar(&self.store, &stored)?;
          }
          is_changed = true;
        },
      }
    }
    if is_changed {
      calendar_store::note_changed(&self.store)?;
    }
    Ok(is_changed)
  }

  /// Whether a calendar or the list waits for a read: the upkeep asks before it syncs.
  pub fn are_calendars_stale(&self) -> Result<bool, CoreError> {
    let state = self.calendar_list_state()?;
    if state.is_stale || !state.is_listed {
      return Ok(true);
    }
    Ok(
      calendar_store::calendars(&self.store)?
        .iter()
        .any(|calendar| calendar.is_stale || calendar.maybe_token.is_none()),
    )
  }

  /// Notes a `calendar_update` event (docs/calendar.md §11) for the next calendar round
  /// ([`Self::apply_queued_calendar_updates`]), which reads the calendars anyway: a burst of events
  /// costs one read, and the gateway's code doesn't reference the stored calendars'.
  pub(crate) fn queue_calendar_update(
    &self,
    calendar: CalendarId,
    token: &CalendarSyncToken,
    version: u64,
  ) -> Result<(), CoreError> {
    let mut queued: QueuedUpdates =
      records::get_json(&self.store, Table::SyncState, QUEUED_UPDATES_KEY)?.unwrap_or_default();
    let update = QueuedUpdate {
      calendar,
      token: token.clone(),
      version,
    };
    let is_full = queued.updates.len() >= MAX_QUEUED_UPDATES;
    match queued
      .updates
      .iter_mut()
      .find(|queued| queued.calendar == calendar)
    {
      Some(existing) => *existing = update,
      None if !is_full => queued.updates.push(update),
      None => {
        queued.updates.clear();
        queued.has_overflowed = true;
      },
    }
    records::put_json(&self.store, Table::SyncState, QUEUED_UPDATES_KEY, &queued)
  }

  /// Whether `calendar_update` events wait to be judged (they end the upkeep's backoff after a
  /// failed round).
  pub(crate) fn has_queued_calendar_updates(&self) -> bool {
    records::get_json::<QueuedUpdates>(&self.store, Table::SyncState, QUEUED_UPDATES_KEY)
      .is_ok_and(|queued| queued.is_some())
  }

  /// Judges the events [`Self::queue_calendar_update`] noted, once, before the round decides what
  /// to read.
  pub(crate) fn apply_queued_calendar_updates(&mut self) -> Result<(), CoreError> {
    let Some(queued): Option<QueuedUpdates> =
      records::get_json(&self.store, Table::SyncState, QUEUED_UPDATES_KEY)?
    else {
      return Ok(());
    };
    if queued.has_overflowed {
      self.note_calendar_list_stale()?;
    }
    for update in &queued.updates {
      self.note_calendar_update(update.calendar, &update.token, update.version)?;
    }
    Ok(self.store.delete(Table::SyncState, QUEUED_UPDATES_KEY)?)
  }

  /// A `calendar_update` event (docs/calendar.md §11): a new token marks the calendar stale, a new
  /// version (or an unknown calendar) the list.
  fn note_calendar_update(
    &mut self,
    calendar: CalendarId,
    token: &CalendarSyncToken,
    version: u64,
  ) -> Result<(), CoreError> {
    let Some(mut stored) = calendar_store::calendar(&self.store, calendar)? else {
      return self.note_calendar_list_stale();
    };
    if stored.server.version != version {
      self.note_calendar_list_stale()?;
    }
    if stored.maybe_token.as_ref() != Some(token) && !stored.is_stale {
      stored.is_stale = true;
      calendar_store::put_calendar(&self.store, &stored)?;
    }
    Ok(())
  }

  /// The calendar list may have changed: a space membership changed, or a members group's
  /// commit (protection and members, e2ee.md §4.15). Read with the next upkeep tick.
  pub(crate) fn note_calendar_list_stale(&self) -> Result<(), CoreError> {
    let mut state = self.calendar_list_state()?;
    if !state.is_stale {
      state.is_stale = true;
      records::put_json(&self.store, Table::SyncState, LIST_STATE_KEY, &state)?;
    }
    // The protection a members group holds may have moved: the screens and the outbox read again.
    calendar_store::note_changed(&self.store)
  }

  /// Whether a calendar this device lists is encrypted in the group of `conversation`.
  pub(crate) fn is_group_of_listed_calendar(
    &self,
    conversation: teamcraft_proto::ConversationId,
  ) -> Result<bool, CoreError> {
    Ok(
      calendar_store::calendars(&self.store)?
        .iter()
        .any(|calendar| calendar.server.maybe_conversation_id == Some(conversation)),
    )
  }

  /// Reads entries before what the store keeps (13 months back): the calendars are listed again,
  /// keeping what ended after `from_ms` (docs/calendar.md §11, "Large data").
  pub async fn load_older_calendar_entries(&mut self, from_ms: i64) -> Result<bool, CoreError> {
    let now = self.now_ms();
    let mut is_changed = false;
    for mut calendar in calendar_store::calendars(&self.store)? {
      if calendar.kept_from_ms(now) <= from_ms {
        continue;
      }
      calendar.maybe_kept_from_ms = Some(from_ms);
      // Listed again: the objects kept only as floors open again.
      calendar.maybe_token = None;
      calendar_store::put_calendar(&self.store, &calendar)?;
      for mut object in calendar_store::objects(&self.store, calendar.server.id)? {
        if object.is_pruned {
          object.revision = 0;
          calendar_store::put_object(&self.store, &object)?;
        }
      }
      is_changed |= self.sync_calendar(calendar.server.id).await?;
    }
    if is_changed {
      calendar_store::note_changed(&self.store)?;
    }
    Ok(is_changed)
  }

  /// Creates a personal calendar (§4.1) with a key ring of its own, uploaded with the key bag
  /// before anything is sealed with it.
  pub async fn create_personal_calendar(
    &mut self,
    name: &str,
    maybe_color: Option<String>,
  ) -> Result<CalendarId, CoreError> {
    // Made with an empty plain name: the name and colour are sealed under the calendar's own
    // ring, which needs the calendar's ID (e2ee.md §4.15).
    let request = CreatePersonalCalendarRequest {
      protection: CalendarProtection::Encrypted,
      details: CalendarDetails::Plain {
        name: String::new(),
        maybe_color: None,
      },
      is_default: false,
      maybe_idempotency_key: Some(IdempotencyKey::random()),
    };
    let created = self.api.create_personal_calendar(&request).await?;
    let id = self.take_created_calendar(created, true).await?;
    let name = name.trim();
    if !name.is_empty() || maybe_color.is_some() {
      let changes = CalendarChanges {
        maybe_name: Some(name.to_owned()),
        color: maybe_color.map_or(ColorChange::Keep, |color| ColorChange::Set { color }),
        maybe_is_archived: None,
        maybe_edit_rule: None,
      };
      self.change_calendar(id, &changes).await?;
    }
    Ok(id)
  }

  /// Creates a team calendar in a space (§4.2; space admins and server admins). The space's
  /// members group is made (and founded by this device) first if it is missing.
  ///
  /// The anchor (e2ee.md §4.15) names the calendar's ID, so it is signed right after the server
  /// made the calendar; a failure there is finished on a later read of the list.
  pub async fn create_team_calendar(
    &mut self,
    space: SpaceId,
    name: &str,
    maybe_color: Option<String>,
  ) -> Result<CalendarId, CoreError> {
    self
      .create_group_calendar(
        MembersScope::Space(space),
        name,
        maybe_color,
        CalendarEditRule::Everyone,
      )
      .await
  }

  /// Creates a team calendar (`MembersScope::Space`, §4.2) or a whole-team calendar
  /// (`MembersScope::Workspace`, §4.2a: workspace owners and admins) with its edit rule (§4.2b).
  /// The members group is made (and founded by this device) first if it is missing.
  pub async fn create_group_calendar(
    &mut self,
    scope: MembersScope,
    name: &str,
    maybe_color: Option<String>,
    edit_rule: CalendarEditRule,
  ) -> Result<CalendarId, CoreError> {
    let request = CreateTeamCalendarRequest {
      protection: CalendarProtection::Encrypted,
      edit_rule,
      name: name.trim().to_owned(),
      maybe_color,
      maybe_anchor: None,
      maybe_idempotency_key: Some(IdempotencyKey::random()),
    };
    // First: the device whose request makes the group founds it, and creating the calendar would
    // make it on the server without founding it.
    self.ensure_members_group(scope).await?;
    let created = match scope {
      MembersScope::Space(space) => self.api.create_team_calendar(space, &request).await?,
      MembersScope::Workspace => self.api.create_workspace_calendar(&request).await?,
    };
    let anchored = match self.anchor_created_team_calendar(created.clone()).await {
      Ok(anchored) => anchored,
      Err(error) => {
        tracing::warn!(calendar_id = %created.id, %error, "could not anchor the new team calendar yet; finished on a later read");
        created
      },
    };
    self.take_created_calendar(anchored, false).await
  }

  /// Renames, recolours, archives or restores a calendar. On a version conflict the list is read
  /// again and the change made on top.
  pub async fn change_calendar(
    &mut self,
    calendar: CalendarId,
    changes: &CalendarChanges,
  ) -> Result<(), CoreError> {
    let attempts = self.settings.max_commit_attempts.max(1);
    for _ in 0..attempts {
      let stored = self.known_calendar(calendar)?;
      if stored.is_shared_with_me() {
        return Err(CoreError::InvalidRequest(
          "only its owner changes a calendar".into(),
        ));
      }
      let (name, color) = (stored.name(), stored.color());
      let is_detail_change = changes.maybe_name.is_some() || changes.color != ColorChange::Keep;
      let new_color = match &changes.color {
        ColorChange::Keep => color,
        ColorChange::Set { color } => Some(color.clone()),
        ColorChange::Clear => None,
      };
      let new_name = changes
        .maybe_name
        .clone()
        .map_or(name.clone(), |name| name.trim().to_owned());
      let is_team = stored.server.kind.is_group();
      // A team calendar's name is plain and signed in a new anchor version; a personal one's is
      // sealed (e2ee.md §4.15).
      let maybe_details = match (is_detail_change, is_team) {
        (false, _) => None,
        (true, true) => Some(CalendarDetails::Plain {
          name: new_name.clone(),
          maybe_color: new_color,
        }),
        (true, false) => {
          let version = stored
            .maybe_opened_details
            .as_ref()
            .map_or(0, |opened| opened.version)
            .saturating_add(1);
          Some(self.seal_personal_details(&stored, &new_name, new_color, version)?)
        },
      };
      let new_rule = changes
        .maybe_edit_rule
        .clone()
        .unwrap_or_else(|| stored.edit_rule.clone());
      let is_rule_change = new_rule != stored.edit_rule;
      let maybe_anchor = if is_team && (new_name != name || is_rule_change) {
        let version = stored.maybe_anchor_version.unwrap_or(1).saturating_add(1);
        Some(self.sign_team_anchor(&stored.server, &new_name, &new_rule, version)?)
      } else {
        None
      };
      let request = UpdateCalendarRequest {
        expected_version: stored.server.version,
        maybe_details,
        maybe_anchor,
        maybe_edit_rule: (is_team && is_rule_change).then_some(new_rule),
        maybe_is_archived: changes.maybe_is_archived,
        // A personal calendar shared with other apps: they show the new name too (§7.2).
        maybe_dav_name: (!is_team
          && changes.maybe_name.is_some()
          && stored.server.protection == CalendarProtection::ServerReadable)
          .then(|| {
            new_name
              .chars()
              .take(MAX_CALENDAR_ACCESS_NAME_CHARS)
              .collect::<String>()
          })
          .filter(|name| !name.is_empty()),
      };
      match self.api.update_calendar(calendar, &request).await {
        Ok(server) => {
          self.take_listed_calendar(server).await?;
          calendar_store::note_changed(&self.store)?;
          return Ok(());
        },
        Err(error) if error.is_version_conflict() => {
          self.refresh_calendar_list().await?;
        },
        Err(error) => return Err(error.into()),
      }
    }
    Err(CoreError::GaveUp {
      attempts,
      reason: "the calendar kept changing".into(),
    })
  }

  /// Deletes a calendar (not the default one), with everything this device kept of it.
  pub async fn delete_calendar(&mut self, calendar: CalendarId) -> Result<(), CoreError> {
    match self.api.delete_calendar(calendar).await {
      Ok(()) => {},
      Err(error) if error.error_code() == Some(&ErrorCode::CalendarNotFound) => {},
      Err(error) => return Err(error.into()),
    }
    calendar_store::forget_calendar(&self.store, calendar)?;
    calendar_store::note_changed(&self.store)
  }

  /// Switches a calendar between end-to-end encrypted and readable by the server (§5.1). A
  /// personal calendar's switch is a record this device signs; a team calendar's a commit of its
  /// members group, mirrored to the server. Switching to readable is the user's confirmation on
  /// this device (the UI asked: the whole history goes up readable). The history goes up again in
  /// the new form through the outbox. `maybe_shared_name` is the name calendar apps show for a
  /// personal calendar switched to readable (its own is sealed; docs/calendar.md §7.2); without one
  /// its own name goes along.
  pub async fn switch_calendar_protection(
    &mut self,
    calendar: CalendarId,
    is_readable: bool,
    maybe_shared_name: Option<&str>,
  ) -> Result<ProtectionSwitchOutcome, CoreError> {
    let stored = self.known_calendar(calendar)?;
    if stored.is_shared_personal() {
      // Shared with people or open for calendar apps, not both (docs/calendar.md §5.4).
      return Ok(if is_readable {
        ProtectionSwitchOutcome::Refused
      } else {
        ProtectionSwitchOutcome::Unchanged
      });
    }
    let is_team = stored.server.kind.is_group();
    let protection = if is_readable {
      CryptoProtection::ServerReadable
    } else {
      CryptoProtection::Encrypted
    };
    if is_readable && !self.policy_allows_readable(is_team)? {
      return Ok(ProtectionSwitchOutcome::Refused);
    }
    let outcome = if is_team {
      self.switch_team_protection(stored, protection).await?
    } else {
      let maybe_dav_name = is_readable
        .then(|| {
          maybe_shared_name
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map_or_else(|| stored.name().trim().to_owned(), str::to_owned)
        })
        .filter(|name| !name.is_empty())
        .map(|name| name.chars().take(MAX_CALENDAR_ACCESS_NAME_CHARS).collect());
      self
        .switch_personal_protection(stored, protection, maybe_dav_name)
        .await?
    };
    if outcome == ProtectionSwitchOutcome::Switched {
      self.requeue_history(calendar)?;
      calendar_store::note_changed(&self.store)?;
    }
    Ok(outcome)
  }

  /// The user confirmed on this device that a calendar switched elsewhere is readable by the
  /// server (§5.1): its writes waiting for that go up now.
  pub fn confirm_calendar_readable(&mut self, calendar: CalendarId) -> Result<(), CoreError> {
    let mut stored = self.known_calendar(calendar)?;
    let counter = stored
      .maybe_seen_switch
      .map_or(stored.server.protection_counter, |switch| switch.counter);
    stored.maybe_confirmed_readable = Some(counter);
    calendar_store::put_calendar(&self.store, &stored)?;
    for (_, mut write) in calendar_store::pending_writes(&self.store)? {
      if write.calendar_id == calendar && write.state == PendingState::NeedsConfirmation {
        write.state = PendingState::Waiting;
        write.next_attempt_ms = 0;
        calendar_store::put_pending(&self.store, &write)?;
      }
    }
    calendar_store::note_changed(&self.store)
  }

  /// Whether this device may put plaintext of the calendar on the server now: readable by its
  /// verified protection (a personal calendar's signed switch, a team calendar's group context),
  /// confirmed here for a personal calendar, and still allowed by the signed policy (review 2).
  pub(crate) fn calendar_plaintext_state(
    &mut self,
    calendar: &StoredCalendar,
  ) -> Result<PlaintextState, CoreError> {
    let is_team = calendar.server.kind.is_group();
    let (is_readable, counter) = self.verified_protection(calendar)?;
    if !is_readable {
      return Ok(PlaintextState::Sealed { counter });
    }
    if !self.policy_allows_readable(is_team)? {
      return Ok(PlaintextState::Held);
    }
    if !is_team && !calendar.may_upload_plaintext() {
      return Ok(PlaintextState::NeedsConfirmation);
    }
    Ok(PlaintextState::Plain { counter })
  }

  /// The protection this device holds for verified, and its counter: a team calendar's from its
  /// members group's context (the server's mirror otherwise, until the group is here: nothing is
  /// sealed or uploaded without the group anyway), a personal calendar's from its switch.
  /// Who made a group calendar readable and when, as its group's context says; `None` while it is
  /// encrypted or this device isn't in the group.
  fn readable_by(&mut self, calendar: &StoredCalendar) -> Result<Option<ReadableByView>, CoreError> {
    let Some(group) = calendar.server.maybe_conversation_id else {
      return Ok(None);
    };
    if !self.has_group(group)? {
      return Ok(None);
    }
    let held = self
      .calendar_protections(group)?
      .get(convert::calendar(calendar.server.id));
    let Some(user) = held
      .maybe_readable_by
      .filter(|_| held.protection == CryptoProtection::ServerReadable)
    else {
      return Ok(None);
    };
    Ok(Some(ReadableByView {
      user: convert::user_from_crypto(user)?,
      at_ms: i64::try_from(held.readable_since_ms).unwrap_or(i64::MAX),
    }))
  }

  pub(crate) fn verified_protection(&mut self, calendar: &StoredCalendar) -> Result<(bool, u64), CoreError> {
    if calendar.server.kind.is_group() {
      if let Some(group) = calendar.server.maybe_conversation_id
        && self.has_group(group)?
      {
        let held = self
          .calendar_protections(group)?
          .get(convert::calendar(calendar.server.id));
        return Ok((held.protection == CryptoProtection::ServerReadable, held.counter));
      }
      return Ok((
        calendar.server.protection == CalendarProtection::ServerReadable,
        calendar.server.protection_counter,
      ));
    }
    if calendar.is_shared_personal() {
      return Ok((false, 0));
    }
    Ok(match calendar.maybe_seen_switch {
      Some(switch) => (switch.is_readable, switch.counter),
      None => (false, 0),
    })
  }

  /// The personal key ring of a calendar, made when this device just created the calendar, or when
  /// the account holds none after reading the key bag again and the calendar is empty (a creation
  /// that crashed before its ring went up). The key bag with it goes up before anything is sealed
  /// with it: [`Self::ensure_calendar_ring`] is called with `is_new` false before every seal.
  pub(crate) async fn ensure_calendar_ring(
    &mut self,
    calendar: &StoredCalendar,
    is_new: bool,
  ) -> Result<bool, CoreError> {
    let id = convert::calendar(calendar.server.id);
    if self.account.key_bag.calendar_ring(id).is_some() {
      // A ring this device made goes up with the key bag before anything is sealed with it.
      if self.sync.is_key_bag_dirty && !is_new {
        self.upload_key_bag().await?;
      }
      return Ok(true);
    }
    if !is_new {
      self.sync_account_data().await?;
      if self.account.key_bag.calendar_ring(id).is_some() {
        return Ok(true);
      }
      if calendar.server.object_count > 0 {
        // Objects sealed under a ring this device hasn't got: it waits for the key bag.
        return Ok(false);
      }
    }
    self
      .account
      .key_bag
      .add_calendar_ring(CalendarKeyRing::generate(id, &mut OsRng))?;
    // Uploaded by the next account sync, or at the latest before the first seal (above).
    self.persist_keys()?;
    Ok(true)
  }

  /// This device's view of the calendar the server answered.
  async fn take_created_calendar(
    &mut self,
    created: CalendarResponse,
    is_personal: bool,
  ) -> Result<CalendarId, CoreError> {
    let id = created.id;
    let stored = self
      .take_listed_calendar(created)
      .await?
      .ok_or_else(|| CoreError::InvalidRequest("the new team calendar's anchor doesn't hold".into()))?;
    if is_personal {
      self.ensure_calendar_ring(&stored, true).await?;
      // This device made it: it knows its protection from the start.
      if stored.maybe_seen_switch.is_none() {
        let mut known = stored;
        known.maybe_seen_switch = Some(SeenSwitch {
          counter: known.server.protection_counter,
          is_readable: false,
        });
        calendar_store::put_calendar(&self.store, &known)?;
      }
    }
    calendar_store::note_changed(&self.store)?;
    Ok(id)
  }

  /// Stores the server's record of a calendar, checking a personal calendar's protection record
  /// and opening its sealed name, and a team calendar's anchor. A team calendar whose anchor
  /// doesn't hold isn't kept (`None`): the server can't invent, move or rename one (e2ee.md §4.15).
  pub(super) async fn take_listed_calendar(
    &mut self,
    mut server: CalendarResponse,
  ) -> Result<Option<StoredCalendar>, CoreError> {
    let maybe_known = calendar_store::calendar(&self.store, server.id)?;
    let mut maybe_anchor = None;
    if server.kind.is_group() {
      let maybe_floor = maybe_known.as_ref().and_then(|known| known.maybe_anchor_version);
      match self.judge_team_anchor(&server, maybe_floor).await? {
        AnchorVerdict::Verified { version, edit_rule } => maybe_anchor = Some((version, edit_rule)),
        AnchorVerdict::Refused(reason) => match self.finish_own_anchor(&server).await {
          Ok(Some(anchored)) => {
            maybe_anchor = Some((1, anchored.edit_rule.clone()));
            server = anchored;
          },
          Ok(None) | Err(_) => {
            tracing::warn!(calendar_id = %server.id, %reason, "a team calendar whose anchor doesn't hold is left out");
            if maybe_known.is_some() {
              calendar_store::forget_calendar(&self.store, server.id)?;
            }
            return Ok(None);
          },
        },
      }
    }
    let mut stored = maybe_known.unwrap_or_else(|| StoredCalendar::new(server.clone()));
    if let Some((version, edit_rule)) = maybe_anchor {
      stored.maybe_anchor_version = Some(version);
      // The rule the verified anchor signs, not the server's mirror (docs/calendar.md §4.2b).
      stored.edit_rule = edit_rule;
      let me = self.account.user_id;
      stored.maybe_editor = Some(CalendarEditor {
        user: me,
        is_admin: self.workspace()?.is_admin(me),
      });
    }
    if stored.maybe_token.as_ref() != Some(&server.sync_token) {
      stored.is_stale = true;
    }
    stored.server = server;
    if stored.server.kind == CalendarKind::Personal {
      let had_access = stored.sharing_state().is_some();
      stored.maybe_sharing = self.read_sharing(&stored).await?;
      // The entries that waited for the group can be judged now.
      stored.is_stale |= !had_access && stored.sharing_state().is_some();
    }
    if let Some(opened) = self.open_personal_details(&stored).await? {
      stored.maybe_opened_details = Some(opened);
    }
    stored.is_waiting_for_access = match (stored.server.kind.is_group(), stored.server.maybe_conversation_id)
    {
      (false, _) => stored.is_shared_personal() && stored.sharing_state().is_none(),
      (true, Some(group)) => !self.has_group(group)?,
      (true, None) => true,
    };
    self.check_protection_record(&mut stored).await?;
    if stored.server.kind.is_group() {
      // The group's context decides; the server's field only mirrors it (§5.1).
      let (is_readable, counter) = self.verified_protection(&stored)?;
      stored.maybe_readable_by = self.readable_by(&stored)?;
      // A change of the group's context is applied by itself; the calendar shows a quiet line.
      if stored
        .maybe_group_protection
        .is_some_and(|held| held.counter < counter)
      {
        stored.maybe_protection_notice = Some(ProtectionNoticeView {
          is_readable,
          maybe_changed_by: match stored.maybe_readable_by {
            Some(by) => Some(by.user),
            None => self.calendar_protection_changer(stored.server.id, counter)?,
          },
          at_ms: stored.maybe_readable_by.map_or(self.now_ms(), |by| by.at_ms),
        });
      }
      stored.maybe_group_protection = Some(SeenSwitch { counter, is_readable });
    }
    calendar_store::put_calendar(&self.store, &stored)?;
    Ok(Some(stored))
  }

  /// Reads the calendar list: new and changed calendars kept, gone ones forgotten (with what this
  /// device kept of them), the default calendar made once.
  pub(super) async fn refresh_calendar_list(&mut self) -> Result<bool, CoreError> {
    let listed = self.api.list_calendars().await?.calendars;
    let mut gone: BTreeSet<CalendarId> = calendar_store::calendars(&self.store)?
      .into_iter()
      .map(|calendar| calendar.server.id)
      .collect();
    let mut is_changed = false;
    for server in listed {
      gone.remove(&server.id);
      let maybe_before = calendar_store::calendar(&self.store, server.id)?;
      let maybe_after = self.take_listed_calendar(server).await?;
      is_changed |= maybe_before != maybe_after;
    }
    for calendar in gone {
      calendar_store::forget_calendar(&self.store, calendar)?;
      is_changed = true;
    }
    let state = ListState {
      is_stale: false,
      is_listed: true,
    };
    records::put_json(&self.store, Table::SyncState, LIST_STATE_KEY, &state)?;
    Ok(is_changed)
  }

  /// The user's default calendar (§4.1): made by the first device that finds none in the list,
  /// exactly once across devices (the server answers a second default with the first one). Asked
  /// for when the calendar screens first read the calendars ([`CalendarCommand::EnsureDefault`]),
  /// not on every connection: an account that never opens the calendar costs nothing.
  pub async fn ensure_default_calendar(&mut self) -> Result<bool, CoreError> {
    if !self.calendar_list_state()?.is_listed {
      self.refresh_calendar_list().await?;
    }
    let has_default = calendar_store::calendars(&self.store)?
      .iter()
      .any(StoredCalendar::is_own_default);
    if has_default {
      return Ok(false);
    }
    let request = CreatePersonalCalendarRequest {
      protection: CalendarProtection::Encrypted,
      // Its name is the app's own word for it, in each device's language.
      details: CalendarDetails::Plain {
        name: String::new(),
        maybe_color: None,
      },
      is_default: true,
      maybe_idempotency_key: Some(IdempotencyKey::random()),
    };
    let created = self.api.create_personal_calendar(&request).await?;
    // Another device may have made it a moment before: its ring comes with the key bag then.
    let is_new = created.object_count == 0;
    let Some(stored) = self.take_listed_calendar(created).await? else {
      return Ok(false);
    };
    self
      .ensure_calendar_ring(&stored, is_new && self.is_only_ring_maker(&stored))
      .await?;
    Ok(true)
  }

  /// Whether nobody else can have made the calendar's ring: the account's key bag (just read)
  /// holds none and the calendar is empty.
  fn is_only_ring_maker(&self, calendar: &StoredCalendar) -> bool {
    calendar.server.object_count == 0
      && self
        .account
        .key_bag
        .calendar_ring(convert::calendar(calendar.server.id))
        .is_none()
  }

  /// Reads one calendar's changes since its token, or lists it fully without one (or when the
  /// token expired), then tries the parked objects again.
  pub(super) async fn sync_calendar(&mut self, id: CalendarId) -> Result<bool, CoreError> {
    let Some(mut calendar) = calendar_store::calendar(&self.store, id)? else {
      return Ok(false);
    };
    if self.is_series_secret_missing(&calendar)? {
      calendar.maybe_token = None;
    }
    calendar.is_reading_news = calendar.maybe_token.is_some();
    let mut is_changed = match calendar.maybe_token.clone() {
      None => self.list_calendar_fully(&mut calendar).await?,
      Some(token) => match self.read_calendar_changes(&mut calendar, token).await {
        Ok(changed) => changed,
        Err(CoreError::Api(error)) if error.error_code() == Some(&ErrorCode::CalendarSyncTokenExpired) => {
          self.list_calendar_fully(&mut calendar).await?
        },
        Err(CoreError::Api(error)) if error.error_code() == Some(&ErrorCode::CalendarNotFound) => {
          calendar_store::forget_calendar(&self.store, id)?;
          return Ok(true);
        },
        Err(error) => return Err(error),
      },
    };
    for object in calendar_store::objects(&self.store, id)? {
      if let Some(parked) = object.maybe_parked {
        is_changed |= self.take_object(&mut calendar, *parked).await?;
      }
    }
    calendar.is_stale = false;
    calendar.has_failed = false;
    // Only now: a listing that failed on the way starts over.
    calendar.has_series_secrets = true;
    calendar_store::put_calendar(&self.store, &calendar)?;
    Ok(is_changed)
  }

  /// Once per calendar: up to v1.0.57 a device didn't keep the secret of a series it wrote itself, and
  /// could neither change single occurrences nor open those changed elsewhere. The secret is in the
  /// entry on the server, so the calendar is listed again and [`Self::take_object`] takes such an
  /// entry at the revision this device has.
  fn is_series_secret_missing(&self, calendar: &StoredCalendar) -> Result<bool, CoreError> {
    Ok(
      !calendar.has_series_secrets
        && calendar_store::objects(&self.store, calendar.server.id)?
          .iter()
          .any(lacks_series_secret),
    )
  }

  async fn read_calendar_changes(
    &mut self,
    calendar: &mut StoredCalendar,
    token: CalendarSyncToken,
  ) -> Result<bool, CoreError> {
    let mut since = token;
    let mut is_changed = false;
    loop {
      let query = CalendarChangesQuery {
        since: since.clone(),
        maybe_limit: None,
      };
      let page = self.api.calendar_changes(calendar.server.id, &query).await?;
      for object in page.changes {
        is_changed |= self.take_object(calendar, object).await?;
      }
      since = page.sync_token;
      calendar.maybe_token = Some(since.clone());
      calendar_store::put_calendar(&self.store, calendar)?;
      if !page.has_more {
        return Ok(is_changed);
      }
    }
  }

  /// A full listing (first sync, expired token): every live object, then the changes since the
  /// first page's token. Objects this device kept that the listing leaves out were deleted and
  /// their tombstones pruned.
  async fn list_calendar_fully(&mut self, calendar: &mut StoredCalendar) -> Result<bool, CoreError> {
    // A first or full listing announces nothing: it isn't news.
    calendar.is_reading_news = false;
    let id = calendar.server.id;
    let mut query = ListCalendarObjectsQuery {
      with_deleted: calendar.is_complete_copy,
      ..ListCalendarObjectsQuery::default()
    };
    let mut maybe_first_token = None;
    let mut listed = BTreeSet::new();
    let mut is_changed = false;
    loop {
      let page = self.api.list_calendar_objects(id, &query).await?;
      maybe_first_token.get_or_insert(page.sync_token.clone());
      for object in page.objects {
        listed.insert(calendar_store::object_key(
          id,
          object.event_id,
          object.maybe_occurrence.as_ref(),
        ));
        is_changed |= self.take_object(calendar, object).await?;
      }
      match page.maybe_next_after {
        Some(after) => query.maybe_after = Some(after),
        None => break,
      }
    }
    for object in calendar_store::objects(&self.store, id)? {
      let key = calendar_store::object_key(id, object.event_id, object.maybe_occurrence.as_ref());
      // A complete copy also lists the deletions: one left out is no longer on the server.
      let is_known_gone = object.is_gone || (object.is_deleted && !calendar.is_complete_copy);
      if !listed.contains(&key) && !is_known_gone && object.maybe_parked.is_none() {
        let was_deleted = object.is_deleted;
        let mut gone = object;
        gone.is_deleted = true;
        gone.is_gone = true;
        gone.maybe_ical = None;
        is_changed |= !was_deleted;
        calendar_store::put_object(&self.store, &gone)?;
      }
    }
    let Some(first_token) = maybe_first_token else {
      return Ok(is_changed);
    };
    calendar.maybe_token = Some(first_token.clone());
    is_changed |= self.read_calendar_changes(calendar, first_token).await?;
    Ok(is_changed)
  }

  /// Opens and judges one object from the server and keeps it if it is taken.
  async fn take_object(
    &mut self,
    calendar: &mut StoredCalendar,
    object: CalendarObjectResponse,
  ) -> Result<bool, CoreError> {
    let key = calendar_store::object_key(
      object.calendar_id,
      object.event_id,
      object.maybe_occurrence.as_ref(),
    );
    let maybe_existing = calendar_store::object(&self.store, &key)?;
    // The very revision this device has, for the secret it lacks; never an older one.
    let is_reread = !calendar.has_series_secrets
      && maybe_existing
        .as_ref()
        .is_some_and(|existing| existing.revision == object.revision && lacks_series_secret(existing));
    let is_known = !is_reread
      && maybe_existing
        .as_ref()
        .is_some_and(|existing| existing.revision >= object.revision && existing.maybe_parked.is_none());
    if is_known || object.calendar_id != calendar.server.id {
      return Ok(false);
    }
    match self
      .judge_object(calendar, &object, maybe_existing.as_ref())
      .await?
    {
      Judged::Taken(stored) => {
        let mut stored = *stored;
        let kept_from = calendar.kept_from_ms(self.now_ms());
        let entries = stored.entries();
        if !entries.is_empty()
          && entries
            .iter()
            .all(|entry| calendar_store::ended_before(entry, kept_from))
        {
          stored.is_pruned = true;
          stored.maybe_ical = None;
        }
        if calendar.is_reading_news {
          self.note_change_notice(calendar, &object, maybe_existing.as_ref(), &stored)?;
        }
        calendar_store::put_object(&self.store, &stored)?;
        Ok(true)
      },
      Judged::Parked => {
        let mut parked = maybe_existing.unwrap_or_else(|| placeholder(&object));
        parked.maybe_parked = Some(Box::new(object));
        calendar_store::put_object(&self.store, &parked)?;
        Ok(false)
      },
      Judged::Refused(reason) => {
        tracing::warn!(
          calendar_id = %object.calendar_id,
          revision = object.revision,
          %reason,
          "refused a calendar object"
        );
        if let Some(mut existing) = maybe_existing {
          existing.maybe_parked = None;
          existing.maybe_refused_revision = Some(object.revision);
          calendar_store::put_object(&self.store, &existing)?;
        }
        Ok(false)
      },
    }
  }

  /// "Tell me about new and changed events" (§8): a change somebody else made to a team calendar
  /// the user turned it on for becomes a notice for the screens and the shells.
  fn note_change_notice(
    &self,
    calendar: &StoredCalendar,
    object: &CalendarObjectResponse,
    maybe_existing: Option<&StoredObject>,
    stored: &StoredObject,
  ) -> Result<(), CoreError> {
    let has_others = calendar.server.kind.is_group() || calendar.is_shared_personal();
    if !has_others || object.writer_user_id == self.account.user_id {
      return Ok(());
    }
    let settings = calendar_store::settings(&self.account_data());
    if !settings
      .calendars
      .get(&calendar.server.id)
      .is_some_and(|look| look.notifies_changes)
    {
      return Ok(());
    }
    let was_live =
      maybe_existing.is_some_and(|existing| !existing.is_deleted && existing.maybe_ical.is_some());
    let change = match (object.is_deleted, was_live) {
      (true, _) => EntryChange::Deleted,
      (false, true) => EntryChange::Changed,
      (false, false) => EntryChange::Created,
    };
    let title = stored
      .entries()
      .into_iter()
      .chain(maybe_existing.map(StoredObject::entries).unwrap_or_default())
      .map(|entry| entry.title)
      .next()
      .unwrap_or_default();
    calendar_store::note_change(
      &self.store,
      CalendarChangeNotice {
        id: 0,
        entry: EntryRef {
          calendar_id: calendar.server.id,
          event_id: object.event_id,
          maybe_recurrence_key: stored
            .maybe_recurrence_key
            .clone()
            .or_else(|| maybe_existing.and_then(|existing| existing.maybe_recurrence_key.clone())),
        },
        title,
        calendar_name: calendar.name(),
        change,
        changed_by: object.writer_user_id,
        at_ms: self.now_ms(),
      },
    )
  }

  async fn judge_object(
    &mut self,
    calendar: &mut StoredCalendar,
    object: &CalendarObjectResponse,
    maybe_existing: Option<&StoredObject>,
  ) -> Result<Judged, CoreError> {
    if let Some(judged) = judge_shared_form(calendar, object) {
      return Ok(judged);
    }
    match &object.maybe_payload {
      Some(CalendarPayload::Plain { ical }) if !object.is_deleted => Ok(Judged::Taken(Box::new(
        plain_object(object, ical.as_str(), maybe_existing),
      ))),
      None if object.is_deleted => {
        // A deletion nobody signed: only a calendar readable by the server takes one (a CalDAV
        // tool can't sign); in an encrypted one it could bring nothing back, but hide anything.
        let (is_readable, _) = self.verified_protection(calendar)?;
        if !is_readable {
          return Ok(Judged::Refused(
            "an unsigned deletion in an encrypted calendar".into(),
          ));
        }
        let mut stored = plain_object(object, "", maybe_existing);
        stored.maybe_ical = None;
        stored.is_deleted = true;
        Ok(Judged::Taken(Box::new(stored)))
      },
      Some(CalendarPayload::Sealed(sealed)) => {
        self.judge_sealed(calendar, object, sealed, maybe_existing).await
      },
      _ => Ok(Judged::Refused("a payload of an unknown form".into())),
    }
  }

  async fn judge_sealed(
    &mut self,
    calendar: &mut StoredCalendar,
    object: &CalendarObjectResponse,
    payload: &teamcraft_proto::SealedCalendarPayload,
    maybe_existing: Option<&StoredObject>,
  ) -> Result<Judged, CoreError> {
    let Ok(key_id) = <[u8; 16]>::try_from(payload.content_key_id.as_slice()) else {
      return Ok(Judged::Refused("a malformed key ID".into()));
    };
    let sealed = SealedObject {
      content_key_id: ContentKeyId::from_bytes(key_id),
      maybe_epoch: payload.maybe_mls_epoch,
      envelope: payload.ciphertext.as_slice().to_vec(),
    };
    let maybe_occurrence = match &object.maybe_occurrence {
      Some(key) => match OccurrenceKey::parse(key.as_str()) {
        Ok(key) => Some(key),
        Err(error) => return Ok(Judged::Refused(error.to_string())),
      },
      None => None,
    };
    let address = ObjectAddress {
      calendar_id: convert::calendar(calendar.server.id),
      event_id: crypto_event(object.event_id),
      maybe_occurrence,
    };
    let writer = Writer {
      user_id: convert::user(object.writer_user_id),
      device_id: convert::device(object.writer_device_id),
    };
    let Some(writer_key) = self
      .calendar_writer_key(object.writer_user_id, object.writer_device_id)
      .await?
    else {
      return Ok(Judged::Parked);
    };
    let maybe_series_secret = if object.maybe_occurrence.is_some() {
      let series_key = calendar_store::object_key(calendar.server.id, object.event_id, None);
      match calendar_store::object(&self.store, &series_key)?
        .and_then(|series| series.maybe_series_secret)
        .and_then(|bytes| <[u8; 32]>::try_from(bytes.as_slice()).ok())
      {
        Some(bytes) => Some(SeriesSecret::from_bytes(bytes)),
        None if object.is_deleted => None,
        None => return Ok(Judged::Parked),
      }
    } else {
      None
    };
    let opened = {
      let keys = match self.opening_keys(calendar, sealed.maybe_epoch.is_some()) {
        Some(keys) => keys,
        None => return Ok(Judged::Parked),
      };
      if object.is_deleted {
        open_tombstone(keys, &address, writer, &sealed, &writer_key).map(|info| (info, None))
      } else {
        open_object(
          keys,
          &address,
          crypto_kind(&object.entry_kind),
          writer,
          &sealed,
          &writer_key,
          maybe_series_secret.as_ref(),
        )
        .map(|opened| (opened.info, Some(opened)))
      }
    };
    let (info, maybe_opened) = match opened {
      Ok(opened) => opened,
      // The key may still come (the key bag, a welcome).
      Err(CalendarCryptoError::UnknownKey(_)) => return Ok(Judged::Parked),
      Err(error) => return Ok(Judged::Refused(error.to_string())),
    };
    if let Err(error) = check_revision(
      maybe_existing.and_then(|existing| existing.maybe_floor),
      object.revision,
      &info,
    ) {
      return Ok(Judged::Refused(error.to_string()));
    }
    let (verdict, is_first_seen_after_removal) = match self
      .judge_writer(calendar, object, &info, writer, maybe_existing)
      .await?
    {
      Some(judged) => judged,
      None => return Ok(Judged::Parked),
    };
    let author = match verdict {
      Ok(Authorship::Verified) => AuthorMark::Verified,
      Ok(Authorship::UnverifiableAuthor) => AuthorMark::UnverifiableAuthor,
      Ok(Authorship::StaleKey) => AuthorMark::Suspicious,
      Err(error) => return Ok(Judged::Refused(error.to_string())),
    };
    let order = self.key_order(calendar, &info);
    calendar.note_key_mark(order, info.position());
    let floor = maybe_existing
      .and_then(|existing| existing.maybe_floor)
      .map_or(info.based_on_revision, |floor| floor.max(info.based_on_revision));
    let (maybe_ical, maybe_series_secret, maybe_recurrence_key) = match maybe_opened {
      Some(opened) => {
        let Ok(text) = String::from_utf8(opened.body.expose_secret().to_vec()) else {
          return Ok(Judged::Refused("the body isn't text".into()));
        };
        let maybe_secret = opened
          .maybe_series_secret
          .map(|secret| Base64Bytes::new(secret.to_bytes().to_vec()))
          .or_else(|| maybe_existing.and_then(|existing| existing.maybe_series_secret.clone()));
        let maybe_key = calendar_store::parse_entries(&text)
          .first()
          .and_then(|entry| entry.maybe_recurrence_id.as_ref())
          .and_then(recurrence_key);
        (Some(text), maybe_secret, maybe_key)
      },
      None => (
        None,
        maybe_existing.and_then(|existing| existing.maybe_series_secret.clone()),
        maybe_existing.and_then(|existing| existing.maybe_recurrence_key.clone()),
      ),
    };
    if let Err(reason) = self.check_edit_rule(calendar, object, maybe_existing, maybe_ical.as_deref()) {
      return Ok(Judged::Refused(reason));
    }
    Ok(Judged::Taken(Box::new(StoredObject {
      calendar_id: object.calendar_id,
      event_id: object.event_id,
      maybe_occurrence: object.maybe_occurrence.clone(),
      entry_kind: object.entry_kind.clone(),
      revision: object.revision,
      maybe_floor: Some(floor),
      is_deleted: object.is_deleted,
      is_pruned: false,
      maybe_ical,
      maybe_series_secret,
      maybe_recurrence_key,
      author,
      writer_user_id: object.writer_user_id,
      writer_device_id: object.writer_device_id,
      is_first_seen_after_removal,
      maybe_parked: None,
      maybe_sealed_epoch: info.maybe_epoch,
      maybe_refused_revision: None,
      is_gone: false,
    })))
  }

  /// Under the edit rule "creator and admins" (docs/calendar.md §4.2b): a revision (or deletion)
  /// counts only from the entry's creator or a workspace owner or admin of the verified roster, and
  /// never one that names another creator than the one this device saw first. The creator is the
  /// one the series names (an override belongs to its series); for an entry this device never saw,
  /// the one the revision names, else its writer.
  fn check_edit_rule(
    &self,
    calendar: &StoredCalendar,
    object: &CalendarObjectResponse,
    maybe_existing: Option<&StoredObject>,
    maybe_text: Option<&str>,
  ) -> Result<(), String> {
    if calendar.edit_rule != CalendarEditRule::CreatorAndAdmins {
      return Ok(());
    }
    let creator_of = |object: &StoredObject| {
      object
        .entries()
        .first()
        .and_then(|entry| entry.maybe_created_by())
    };
    let maybe_first = maybe_existing.and_then(creator_of).or_else(|| {
      object.maybe_occurrence.as_ref()?;
      let series_key = calendar_store::object_key(calendar.server.id, object.event_id, None);
      calendar_store::object(&self.store, &series_key)
        .ok()
        .flatten()
        .as_ref()
        .and_then(creator_of)
    });
    let maybe_claimed = maybe_text
      .map(calendar_store::parse_entries)
      .and_then(|entries| entries.first().and_then(|entry| entry.maybe_created_by()));
    if let (Some(first), Some(claimed)) = (maybe_first, maybe_claimed)
      && first != claimed
    {
      return Err("a revision that names another creator".into());
    }
    let creator = maybe_first.or(maybe_claimed).unwrap_or(object.writer_user_id);
    let is_admin = self
      .workspace()
      .is_ok_and(|workspace| workspace.is_admin(object.writer_user_id));
    if object.writer_user_id != creator && !is_admin {
      return Err("written by somebody who is neither the creator nor an admin".into());
    }
    Ok(())
  }

  /// The writer's verdict (crypto review 2): a team writer by its membership in the members group
  /// and the key's epochs, a personal one by the owner's signed device list. `None`: the group
  /// isn't here yet.
  async fn judge_writer(
    &mut self,
    calendar: &StoredCalendar,
    object: &CalendarObjectResponse,
    info: &SealInfo,
    writer: Writer,
    maybe_existing: Option<&StoredObject>,
  ) -> Result<Option<(Result<Authorship, CalendarCryptoError>, bool)>, CoreError> {
    let order = self.key_order(calendar, info);
    let maybe_seen_flag = maybe_existing
      .filter(|existing| existing.revision == object.revision)
      .map(|existing| existing.is_first_seen_after_removal);
    if calendar.server.kind.is_group() {
      let Some(group) = calendar.server.maybe_conversation_id else {
        return Ok(None);
      };
      if !self.has_group(group)? {
        return Ok(None);
      }
      let maybe_signer =
        self.calendar_signer_standing(group, object.writer_user_id, object.writer_device_id)?;
      let is_first_seen_after_removal = maybe_seen_flag
        .unwrap_or_else(|| maybe_signer.is_some_and(|signer| signer.maybe_removed_epoch.is_some()));
      let key = KeyStanding {
        maybe_superseded_at_revision: calendar.superseded_at(order),
        maybe_epochs: self.key_epoch_span(group, info.content_key_id)?,
      };
      let facts = TeamWriterFacts {
        maybe_signer,
        key,
        is_first_seen_after_removal,
      };
      return Ok(Some((
        judge_team_writer(info, facts),
        is_first_seen_after_removal,
      )));
    }
    if let (Some(epoch), Some(sharing)) = (info.maybe_epoch, calendar.maybe_sharing.as_ref()) {
      return self
        .judge_shared_writer(calendar, sharing.group, epoch, object, info, maybe_seen_flag)
        .await;
    }
    let me = self.account.user_id;
    let listing = self
      .own_device_listing(object.writer_device_id, maybe_seen_flag)
      .await?;
    let is_first_seen = matches!(
      listing,
      DeviceListing::Revoked {
        is_first_seen_after_revocation: true
      }
    );
    let key = KeyStanding {
      maybe_superseded_at_revision: calendar.superseded_at(order),
      maybe_epochs: None,
    };
    Ok(Some((
      judge_personal_writer(info, convert::user(me), writer, listing, key),
      is_first_seen,
    )))
  }

  /// The verdict on an entry in the group of a shared personal calendar (docs/calendar.md §5.4): by
  /// the owner's signed list, as this device has it now. `None` while it can't tell: it isn't in the
  /// group, or the entry is of an epoch it hasn't reached, whose list may give the writer the right.
  async fn judge_shared_writer(
    &mut self,
    calendar: &StoredCalendar,
    group: teamcraft_proto::ConversationId,
    epoch: u64,
    object: &CalendarObjectResponse,
    info: &SealInfo,
    maybe_seen_flag: Option<bool>,
  ) -> Result<Option<(Result<Authorship, CalendarCryptoError>, bool)>, CoreError> {
    let Some(held) = self.verified_share(calendar, group)? else {
      return Ok(None);
    };
    if epoch > self.group_or_error(group)?.epoch() {
      return Ok(None);
    }
    let maybe_signer =
      self.calendar_signer_standing(group, object.writer_user_id, object.writer_device_id)?;
    let writer = convert::user(object.writer_user_id);
    // Seen only now, though its writer's device is gone or the writer lost the right to edit.
    let is_first_seen_after_loss = maybe_seen_flag.unwrap_or_else(|| {
      maybe_signer.is_some_and(|signer| signer.maybe_removed_epoch.is_some())
        || held
          .access
          .former_editors()
          .iter()
          .any(|former| former.user_id == writer)
    });
    let facts = TeamWriterFacts {
      maybe_signer,
      key: KeyStanding {
        maybe_superseded_at_revision: calendar.superseded_at(self.key_order(calendar, info)),
        maybe_epochs: self.key_epoch_span(group, info.content_key_id)?,
      },
      is_first_seen_after_removal: is_first_seen_after_loss,
    };
    let verdict = judge_share_writer(
      info,
      held.owner.user_id,
      writer,
      &held.access,
      facts,
      is_first_seen_after_loss,
    );
    Ok(Some((verdict, is_first_seen_after_loss)))
  }

  /// Where a device of `user` stands on their signed device list: a calendar's owner, this user or
  /// somebody else.
  pub(super) async fn calendar_owner_listing(
    &mut self,
    user: UserId,
    device: DeviceId,
  ) -> Result<DeviceListing, CoreError> {
    if user == self.account.user_id {
      return self.own_device_listing(device, Some(false)).await;
    }
    let directory = self.trusted_directory([user]).await?;
    let is_listed = self.stored_device_lists(&directory, &[user]).iter().any(|list| {
      !list.is_revoked(convert::device(device))
        && list
          .devices()
          .iter()
          .any(|entry| entry.device_id == convert::device(device))
    });
    Ok(if is_listed {
      DeviceListing::Listed
    } else {
      DeviceListing::Unlisted
    })
  }

  /// Where one of this user's devices stands on their signed device list.
  pub(super) async fn own_device_listing(
    &mut self,
    device: DeviceId,
    maybe_seen_flag: Option<bool>,
  ) -> Result<DeviceListing, CoreError> {
    if device == self.account.device_id {
      return Ok(DeviceListing::Listed);
    }
    let me = self.account.user_id;
    let identity = self.account.identity_public_key();
    let mut maybe_list = self.stored_device_list(me, &identity)?;
    let is_named = |list: &teamcraft_crypto::device_list::VerifiedDeviceList| {
      list.is_revoked(convert::device(device))
        || list
          .devices()
          .iter()
          .any(|entry| entry.device_id == convert::device(device))
    };
    if !maybe_list.as_ref().is_some_and(is_named) {
      maybe_list = self.fetch_device_list(me, &identity).await?;
    }
    let Some(list) = maybe_list else {
      return Ok(DeviceListing::Unlisted);
    };
    if list.is_revoked(convert::device(device)) {
      return Ok(DeviceListing::Revoked {
        is_first_seen_after_revocation: maybe_seen_flag.unwrap_or(true),
      });
    }
    if list
      .devices()
      .iter()
      .any(|entry| entry.device_id == convert::device(device))
    {
      return Ok(DeviceListing::Listed);
    }
    Ok(DeviceListing::Unlisted)
  }

  /// The verified signing key of a writer's device: this device's own, a recorded one, or from the
  /// writer's signed device list (fetched once when unknown). `None` while it can't be had.
  pub(super) async fn calendar_writer_key(
    &mut self,
    user: UserId,
    device: DeviceId,
  ) -> Result<Option<DeviceSigningPublicKey>, CoreError> {
    if device == self.account.device_id {
      return Ok(Some(self.account.device.public_keys().signing_key));
    }
    if let Some(key) = records::device_signing_key(&self.store, user, device)? {
      return Ok(Some(key));
    }
    let directory = self.trusted_directory([user]).await?;
    let maybe_entry = self
      .stored_device_lists(&directory, &[user])
      .iter()
      .flat_map(|list| list.devices().to_vec())
      .find(|entry| entry.device_id == convert::device(device));
    if let Some(entry) = maybe_entry {
      records::put_device_signing_key(&self.store, user, device, &entry.signing_key)?;
      return Ok(Some(entry.signing_key));
    }
    Ok(None)
  }

  /// The keys that open an object of the calendar: the owner's personal ring, or the group's (of the
  /// members, or of a shared personal calendar for what `is_sealed_in_group`).
  pub(super) fn opening_keys(
    &self,
    calendar: &StoredCalendar,
    is_sealed_in_group: bool,
  ) -> Option<OpeningKeys<'_>> {
    match calendar.sealing_group() {
      Some(group) if calendar.server.kind.is_group() || is_sealed_in_group => self
        .account
        .key_bag
        .ring(convert::conversation(group))
        .map(OpeningKeys::Team),
      None if calendar.server.kind.is_group() => None,
      _ => self
        .account
        .key_bag
        .calendar_ring(convert::calendar(calendar.server.id))
        .map(OpeningKeys::Personal),
    }
  }

  /// The order of the key an object was sealed under: the epoch (a group's key) or its place in the
  /// owner's ring.
  pub(crate) fn key_order(&self, calendar: &StoredCalendar, info: &SealInfo) -> u64 {
    self.key_order_of(calendar, info.maybe_epoch, info.content_key_id)
  }

  pub(super) fn key_order_of(
    &self,
    calendar: &StoredCalendar,
    maybe_epoch: Option<u64>,
    key_id: ContentKeyId,
  ) -> u64 {
    match maybe_epoch {
      Some(epoch) if calendar.server.kind == CalendarKind::Personal => SHARED_KEY_ORDER.saturating_add(epoch),
      Some(epoch) => epoch,
      None => self.ring_position(calendar.server.id, key_id),
    }
  }

  /// Checks a personal calendar's protection record and keeps the highest verified switch (never
  /// lowered: a rolled-back or forked record is refused, §5.1).
  /// Takes a personal calendar's protection switch (docs/calendar.md §5.1): the newest one the
  /// user's devices verified (account data, which a link carries device to device) and the record
  /// the server lists, if one of the owner's listed devices signed it and its counter is above what
  /// this device knows. A device that already followed the calendar, was linked, or is the
  /// account's first applies it by itself, with a quiet line; only a device restored from a backup
  /// alone that first sees the calendar readable asks once (`ServerReadableUnconfirmed`).
  async fn check_protection_record(&mut self, calendar: &mut StoredCalendar) -> Result<(), CoreError> {
    // The owner's record; a shared calendar stays encrypted without one (docs/calendar.md §5.4).
    if !calendar.is_own_personal() || calendar.is_shared_personal() {
      return Ok(());
    }
    let calendar_key = calendar.server.id.to_string();
    let is_restored_alone = self.is_restored_without_link()?;
    let is_followed = calendar.maybe_seen_switch.is_some() || !is_restored_alone;
    // The user's devices' newest: never take a lower one, whatever the server lists.
    if let Some(floor) = self.account_data().calendar_protection(&calendar_key).cloned()
      && calendar
        .maybe_seen_switch
        .is_none_or(|seen| seen.counter < floor.counter)
    {
      self.apply_protection(calendar, floor.counter, floor.is_readable, is_followed);
    }
    // Counter 0 is the encrypted start every calendar has: the baseline a later switch counts from
    // (it then shows its quiet line).
    if calendar.maybe_seen_switch.is_none() && calendar.server.protection_counter == 0 {
      calendar.maybe_seen_switch = Some(SeenSwitch {
        counter: 0,
        is_readable: false,
      });
    }
    let Some(record) = calendar.server.maybe_protection_record.clone() else {
      return Ok(());
    };
    let switch = match SignedProtectionSwitch::from_bytes(record.as_slice()) {
      Ok(switch) => switch,
      Err(error) => {
        tracing::warn!(calendar_id = %calendar.server.id, %error, "an unreadable protection record");
        return Ok(());
      },
    };
    let signer = convert::device_from_crypto(switch.signer_device_id())?;
    let listing = self.own_device_listing(signer, None).await?;
    if listing != DeviceListing::Listed {
      tracing::warn!(calendar_id = %calendar.server.id, "a protection record of a device not on the list");
      return Ok(());
    }
    let Some(key) = self.calendar_writer_key(self.account.user_id, signer).await? else {
      return Ok(());
    };
    let verified = match switch.verify(
      convert::calendar(calendar.server.id),
      convert::user(self.account.user_id),
      &key,
    ) {
      Ok(verified) => *verified,
      Err(error) => {
        tracing::warn!(calendar_id = %calendar.server.id, %error, "refused a protection record");
        return Ok(());
      },
    };
    let maybe_seen = calendar.maybe_seen_switch.map(|seen| {
      (
        seen.counter,
        if seen.is_readable {
          CryptoProtection::ServerReadable
        } else {
          CryptoProtection::Encrypted
        },
      )
    });
    match accept_protection_switch(&verified, maybe_seen) {
      Ok(ProtectionAdvance::Newer) => {
        let is_readable = verified.protection == CryptoProtection::ServerReadable;
        let is_followed = calendar.maybe_seen_switch.is_some() || !is_restored_alone;
        self.apply_protection(calendar, verified.counter, is_readable, is_followed);
        self.update_account_data(|data, _| {
          data.note_calendar_protection(
            &calendar_key,
            CalendarProtectionFloor {
              counter: verified.counter,
              is_readable,
            },
          )
        })?;
      },
      Ok(ProtectionAdvance::Same) => {},
      Err(error) => {
        tracing::warn!(calendar_id = %calendar.server.id, %error, "refused a protection switch");
      },
    }
    Ok(())
  }

  /// Takes a newer protection switch. Applied by itself (`is_followed`): readable goes up without a
  /// question, and a device that held an earlier state shows a quiet line about it.
  fn apply_protection(
    &self,
    calendar: &mut StoredCalendar,
    counter: u64,
    is_readable: bool,
    is_followed: bool,
  ) {
    let had_state = calendar.maybe_seen_switch.is_some();
    calendar.maybe_seen_switch = Some(SeenSwitch { counter, is_readable });
    if is_readable && is_followed {
      calendar.maybe_confirmed_readable = Some(counter);
    }
    if had_state && is_followed {
      calendar.maybe_protection_notice = Some(ProtectionNoticeView {
        is_readable,
        maybe_changed_by: None,
        at_ms: self.now_ms(),
      });
    }
  }

  async fn switch_personal_protection(
    &mut self,
    mut calendar: StoredCalendar,
    protection: CryptoProtection,
    maybe_dav_name: Option<String>,
  ) -> Result<ProtectionSwitchOutcome, CoreError> {
    let is_readable = protection == CryptoProtection::ServerReadable;
    let (held_readable, held_counter) = self.verified_protection(&calendar)?;
    if held_readable == is_readable && calendar.maybe_seen_switch.is_some() {
      if is_readable && !calendar.may_upload_plaintext() {
        self.confirm_calendar_readable(calendar.server.id)?;
      }
      if is_readable {
        self.restate_dav_name(&calendar, maybe_dav_name).await?;
      }
      return Ok(ProtectionSwitchOutcome::Unchanged);
    }
    let counter = held_counter
      .max(calendar.server.protection_counter)
      .saturating_add(1);
    let switch = ProtectionSwitch {
      calendar_id: convert::calendar(calendar.server.id),
      owner: convert::user(self.account.user_id),
      protection,
      counter,
      signed_at_ms: u64::try_from(self.now_ms()).unwrap_or(0),
    }
    .sign(&self.account.device)?;
    let request = SetCalendarProtectionRequest {
      protection: wire_protection(protection),
      counter,
      maybe_signed_record: Some(Base64Bytes::new(switch.to_bytes()?)),
      maybe_dav_name,
    };
    let server = self
      .api
      .set_calendar_protection(calendar.server.id, &request)
      .await?;
    calendar.server = server;
    calendar.maybe_seen_switch = Some(SeenSwitch { counter, is_readable });
    if is_readable {
      calendar.maybe_confirmed_readable = Some(counter);
    }
    calendar_store::put_calendar(&self.store, &calendar)?;
    // The user's other devices (and a device linked later) take it as the newest.
    let calendar_key = calendar.server.id.to_string();
    self.update_account_data(|data, _| {
      data.note_calendar_protection(&calendar_key, CalendarProtectionFloor { counter, is_readable })
    })?;
    Ok(ProtectionSwitchOutcome::Switched)
  }

  /// Shares a personal calendar again that is shared already: the server's stored switch once more
  /// (it changes nothing), with the name calendar apps show, so a calendar shared before the name
  /// went along gets one.
  async fn restate_dav_name(
    &mut self,
    calendar: &StoredCalendar,
    maybe_dav_name: Option<String>,
  ) -> Result<(), CoreError> {
    let (Some(dav_name), Some(record)) = (maybe_dav_name, calendar.server.maybe_protection_record.clone())
    else {
      return Ok(());
    };
    let request = SetCalendarProtectionRequest {
      protection: calendar.server.protection.clone(),
      counter: calendar.server.protection_counter,
      maybe_signed_record: Some(record),
      maybe_dav_name: Some(dav_name),
    };
    self
      .api
      .set_calendar_protection(calendar.server.id, &request)
      .await?;
    Ok(())
  }

  async fn switch_team_protection(
    &mut self,
    mut calendar: StoredCalendar,
    protection: CryptoProtection,
  ) -> Result<ProtectionSwitchOutcome, CoreError> {
    let Some(scope) = MembersScope::of_calendar(&calendar.server) else {
      return Ok(ProtectionSwitchOutcome::Refused);
    };
    let group = self.ensure_members_group(scope).await?;
    if !self.has_group(group)? {
      return Ok(ProtectionSwitchOutcome::NotYet);
    }
    let counter = match self
      .commit_calendar_protection(group, scope, calendar.server.id, protection)
      .await?
    {
      ProtectionCommit::Committed { counter } => counter,
      ProtectionCommit::Unchanged => {
        let held = self
          .calendar_protections(group)?
          .get(convert::calendar(calendar.server.id));
        if calendar.server.protection == wire_protection(protection) {
          return Ok(ProtectionSwitchOutcome::Unchanged);
        }
        held.counter
      },
      ProtectionCommit::Refused => return Ok(ProtectionSwitchOutcome::Refused),
      ProtectionCommit::Unjudgeable => return Ok(ProtectionSwitchOutcome::NotYet),
    };
    // The server's mirror of the group context (no record: the commit is the record).
    let request = SetCalendarProtectionRequest {
      protection: wire_protection(protection),
      counter,
      maybe_signed_record: None,
      maybe_dav_name: None,
    };
    calendar.server = self
      .api
      .set_calendar_protection(calendar.server.id, &request)
      .await?;
    calendar_store::put_calendar(&self.store, &calendar)?;
    Ok(ProtectionSwitchOutcome::Switched)
  }

  /// After a switch, every entry goes up again in the new form (plaintext of the whole history, or
  /// sealed again, replacing the server's plaintext; §5.1): a put of the current content based on
  /// the stored revision. Overrides are filed under another key in each form, so the old one is
  /// deleted and the new one written.
  fn requeue_history(&mut self, calendar: CalendarId) -> Result<(), CoreError> {
    for object in calendar_store::objects(&self.store, calendar)? {
      if object.is_deleted || object.maybe_parked.is_some() {
        continue;
      }
      let key = calendar_store::object_key(calendar, object.event_id, object.maybe_occurrence.as_ref());
      if let Some(mut pending) = calendar_store::pending(&self.store, &key)? {
        // Its form is decided when it is sent.
        pending.maybe_sent = None;
        pending.state = PendingState::Waiting;
        calendar_store::put_pending(&self.store, &pending)?;
        continue;
      }
      let Some(text) = object.maybe_ical.clone() else {
        // Kept as a floor only (older than 13 months): written again once read again.
        continue;
      };
      let write = PendingWrite {
        calendar_id: calendar,
        event_id: object.event_id,
        maybe_occurrence: object.maybe_occurrence.clone(),
        maybe_recurrence_key: object.maybe_recurrence_key.clone(),
        maybe_series_secret: None,
        entry_kind: object.entry_kind.clone(),
        op: PendingOp::Put { ical: text.clone() },
        base_revision: object.write_base(),
        maybe_base_ical: Some(text),
        maybe_sent: None,
        state: PendingState::Waiting,
        attempts: 0,
        next_attempt_ms: 0,
      };
      calendar_store::put_pending(&self.store, &write)?;
    }
    Ok(())
  }

  /// Whether the verified policy allows a readable calendar of this kind (docs/calendar.md §5.1).
  fn policy_allows_readable(&self, is_team: bool) -> Result<bool, CoreError> {
    let workspace = self.workspace()?;
    Ok(
      crate::trust::caldav_policy(&workspace.policy.calendar_caldav)
        .allows(CryptoProtection::ServerReadable, is_team),
    )
  }

  pub(super) fn known_calendar(&self, calendar: CalendarId) -> Result<StoredCalendar, CoreError> {
    calendar_store::calendar(&self.store, calendar)?
      .ok_or_else(|| CoreError::InvalidRequest(format!("calendar {calendar} isn't known on this device")))
  }

  fn calendar_list_state(&self) -> Result<ListState, CoreError> {
    Ok(records::get_json(&self.store, Table::SyncState, LIST_STATE_KEY)?.unwrap_or_default())
  }
}

/// What a write may put on the server now (docs/calendar.md §5.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlaintextState {
  /// Sealed, at this protection counter.
  Sealed { counter: u64 },
  /// iCalendar text, at this protection counter.
  Plain { counter: u64 },
  /// Readable, but this device's user hasn't confirmed it here.
  NeedsConfirmation,
  /// Readable by the context, but the signed policy no longer allows it: nothing goes up.
  Held,
}

/// What the form of an object already settles in a shared personal calendar (docs/calendar.md
/// §5.4): only what is sealed in its group counts, but for the owner's devices until everything is
/// sealed again. `None`: it goes on to be opened and judged.
fn judge_shared_form(calendar: &StoredCalendar, object: &CalendarObjectResponse) -> Option<Judged> {
  if calendar.server.kind != CalendarKind::Personal {
    return None;
  }
  let is_sealed_in_group = matches!(&object.maybe_payload, Some(CalendarPayload::Sealed(sealed)) if sealed.maybe_mls_epoch.is_some());
  if !calendar.is_shared_personal() {
    // This device hasn't heard of the sharing yet.
    return is_sealed_in_group.then_some(Judged::Parked);
  }
  if calendar.sharing_state().is_none() {
    return Some(Judged::Parked);
  }
  if is_sealed_in_group {
    return None;
  }
  if !calendar.takes_unshared_objects() {
    return Some(Judged::Refused(
      "an entry of a shared calendar that isn't sealed in its group".into(),
    ));
  }
  // Plaintext the calendar had while calendar apps could read it, and never otherwise: sealing it
  // again puts the owner's signature on it.
  let was_readable = calendar
    .maybe_seen_switch
    .is_some_and(|switch| switch.counter > 0);
  let is_plain = matches!(&object.maybe_payload, Some(CalendarPayload::Plain { .. }));
  (is_plain && !was_readable)
    .then(|| Judged::Refused("plaintext in a calendar that was always encrypted".into()))
}

/// An object of a readable calendar: plaintext, nobody's signature.
fn plain_object(
  object: &CalendarObjectResponse,
  text: &str,
  maybe_existing: Option<&StoredObject>,
) -> StoredObject {
  let maybe_recurrence_key = calendar_store::parse_entries(text)
    .first()
    .and_then(|entry| entry.maybe_recurrence_id.as_ref())
    .and_then(recurrence_key);
  StoredObject {
    calendar_id: object.calendar_id,
    event_id: object.event_id,
    maybe_occurrence: object.maybe_occurrence.clone(),
    entry_kind: object.entry_kind.clone(),
    revision: object.revision,
    maybe_floor: maybe_existing.and_then(|existing| existing.maybe_floor),
    is_deleted: object.is_deleted,
    is_pruned: false,
    maybe_ical: Some(text.to_owned()),
    maybe_series_secret: maybe_existing.and_then(|existing| existing.maybe_series_secret.clone()),
    maybe_recurrence_key,
    author: AuthorMark::Unsigned,
    writer_user_id: object.writer_user_id,
    writer_device_id: object.writer_device_id,
    is_first_seen_after_removal: false,
    maybe_parked: None,
    maybe_sealed_epoch: None,
    maybe_refused_revision: None,
    is_gone: false,
  }
}

/// An entry or series this device can read but has no series secret of: written by a version that
/// didn't keep it, or an entry of a calendar the server can read, which has none.
fn lacks_series_secret(object: &StoredObject) -> bool {
  object.maybe_occurrence.is_none() && object.maybe_ical.is_some() && object.maybe_series_secret.is_none()
}

/// Holds a parked object's place until it can be judged: shows nothing.
fn placeholder(object: &CalendarObjectResponse) -> StoredObject {
  StoredObject {
    calendar_id: object.calendar_id,
    event_id: object.event_id,
    maybe_occurrence: object.maybe_occurrence.clone(),
    entry_kind: object.entry_kind.clone(),
    revision: 0,
    maybe_floor: None,
    is_deleted: false,
    is_pruned: false,
    maybe_ical: None,
    maybe_series_secret: None,
    maybe_recurrence_key: None,
    author: AuthorMark::Unknown,
    writer_user_id: object.writer_user_id,
    writer_device_id: object.writer_device_id,
    is_first_seen_after_removal: false,
    maybe_parked: None,
    maybe_sealed_epoch: None,
    maybe_refused_revision: None,
    is_gone: false,
  }
}

pub(crate) fn crypto_event(event: CalendarEventId) -> teamcraft_crypto::ids::CalendarEventId {
  teamcraft_crypto::ids::CalendarEventId::from_bytes(*event.as_bytes())
}

pub(crate) fn crypto_kind(kind: &CalendarEntryKind) -> teamcraft_crypto::calendar::CalendarEntryKind {
  match kind {
    CalendarEntryKind::Task => teamcraft_crypto::calendar::CalendarEntryKind::Task,
    _ => teamcraft_crypto::calendar::CalendarEntryKind::Event,
  }
}

pub(crate) fn wire_protection(protection: CryptoProtection) -> CalendarProtection {
  match protection {
    CryptoProtection::Encrypted => CalendarProtection::Encrypted,
    CryptoProtection::ServerReadable => CalendarProtection::ServerReadable,
  }
}

/// The change number a sync token stands for (the server's `1.<n>`); 0 for one it can't read.
pub(crate) fn token_position(maybe_token: Option<&CalendarSyncToken>) -> u64 {
  maybe_token
    .and_then(|token| token.as_str().rsplit('.').next())
    .and_then(|number| number.parse().ok())
    .unwrap_or(0)
}
