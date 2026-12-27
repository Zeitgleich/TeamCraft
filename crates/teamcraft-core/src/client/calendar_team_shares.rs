//! Offering a personal calendar to everyone in the team (docs/calendar.md §5.4).
//!
//! The offer itself gives nobody a key. Whoever adds the calendar asks for it through the server, and
//! one of the owner's devices answers with a grant in the owner's signed list, like for somebody the
//! owner named (`calendar_shares`). What decides here is the owner's:
//!
//! - **The offer and its level** are the owner's word in their account data; the server's copy is
//!   only compared with it and brought in line.
//! - **Who came through it** is noted there before they get access, so that their access ends with the
//!   offer on whichever device ends it.
//! - **Who may add it** is a member the signed roster vouches for. The server can make up a request:
//!   that lets in a member of the team who was offered the calendar anyway, and nobody else.

use std::collections::BTreeSet;

use teamcraft_client_api::calendar::view::TeamShareView;
use teamcraft_crypto::calendar::{ShareLevel, ShareProgress};
use teamcraft_proto::{CalendarId, CalendarShareLevel, SetCalendarTeamShareRequest, UserId};

use super::Client;
use super::calendar_shares::{AccessThrough, Round, ShareChange, ShareIntent, share_level, targets_of};
use super::pending_add::is_worth_retrying;
use crate::account_data::AccountData;
use crate::api::ServerApi;
use crate::calendar_store::{self, StoredCalendar};
use crate::convert;
use crate::error::CoreError;
use crate::store::LocalStore;

/// People let in or taken out per round: each is a commit, and the rounds between give everything
/// else its turn.
const PEOPLE_BATCH: usize = 10;

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// Lets everyone in the team add one of the user's own calendars, or changes the level of the offer
  /// and of everybody who added it. Not queued while offline: it happens now or fails visibly.
  pub async fn offer_calendar_to_team(
    &mut self,
    calendar: CalendarId,
    level: CalendarShareLevel,
  ) -> Result<ShareChange, CoreError> {
    self.check_shareable(calendar, &level)?;
    let has_group = Box::pin(self.ensure_share_group(calendar)).await?.is_some();
    let maybe_before = self.account_data().calendar_team_offer(calendar).cloned();
    self.note_team_offer(calendar, Some(level.clone()))?;
    if !has_group {
      // Another device of the user has to let this one into the group first.
      return Ok(ShareChange::Pending);
    }
    match Box::pin(self.settle_team_share(calendar)).await {
      Ok(_) => Ok(ShareChange::Done),
      // The server has it: only the people who added the calendar are left.
      Err(error) if is_worth_retrying(&error) && self.offered_level(calendar)?.as_ref() == Some(&level) => {
        tracing::debug!(calendar_id = %calendar, %error, "a new level for the team isn't through yet");
        Ok(ShareChange::Pending)
      },
      Err(error) => {
        // If the server took it all the same, the next round takes it back there.
        self.note_team_offer(calendar, maybe_before)?;
        Err(error)
      },
    }
  }

  /// Ends the offer and the access of everybody who added the calendar. Kept and finished later when
  /// the server can't be reached now.
  pub async fn end_calendar_team_offer(&mut self, calendar: CalendarId) -> Result<ShareChange, CoreError> {
    self.own_personal_calendar(calendar)?;
    self.note_team_offer(calendar, None)?;
    match Box::pin(self.settle_team_share(calendar)).await {
      Ok(Round::Done) => Ok(ShareChange::Done),
      Ok(Round::More | Round::Waiting) => Ok(ShareChange::Pending),
      Err(error) if is_worth_retrying(&error) => {
        tracing::debug!(calendar_id = %calendar, %error, "the end of an offer to the team waits for the server");
        Ok(ShareChange::Pending)
      },
      Err(error) => Err(error),
    }
  }

  /// Whether the offer needs anything of this device, by the local store.
  pub(super) fn has_team_share_work(&self, calendar: &StoredCalendar) -> Result<bool, CoreError> {
    if !calendar.is_shared_personal() && calendar.server.maybe_team_share.is_none() {
      // Offering founds the group first, so there is no offer without one.
      return Ok(false);
    }
    let id = calendar.server.id;
    let data = self.account_data();
    let maybe_level = data.calendar_team_offer(id);
    if maybe_level != server_level(calendar) {
      return Ok(true);
    }
    let shares = calendar.sharing_state().map(|state| state.shares.as_slice());
    let joiners = data.calendar_team_joiners(id);
    let is_outdated = shares
      .unwrap_or_default()
      .iter()
      .any(|share| joiners.contains(&share.user_id) && maybe_level != Some(&share.level));
    Ok(is_outdated || !self.answerable_requests(calendar)?.is_empty())
  }

  /// Brings the offer to the server and the group, then lets in who asked for the calendar.
  pub(super) async fn settle_team_share(&mut self, calendar: CalendarId) -> Result<Round, CoreError> {
    if !self.has_team_share_work(&self.known_calendar(calendar)?)? {
      return Ok(Round::Done);
    }
    // By what the user decided last on any of their devices, and said to the others before the
    // server: none of them then takes the server's older state for something to put right.
    Box::pin(self.sync_account_data()).await?;
    match self.account_data().calendar_team_offer(calendar).cloned() {
      Some(level) => self.settle_offer(calendar, level).await,
      None => self.settle_ended_offer(calendar).await,
    }
  }

  async fn settle_offer(
    &mut self,
    calendar: CalendarId,
    level: CalendarShareLevel,
  ) -> Result<Round, CoreError> {
    let Some(group) = self.ensure_share_group(calendar).await? else {
      return Ok(Round::Waiting);
    };
    let Some(crypto_level) = share_level(&level) else {
      // Of a newer version: a device that knows it goes on.
      return Ok(Round::Waiting);
    };
    if self.offered_level(calendar)?.as_ref() != Some(&level) {
      let request = SetCalendarTeamShareRequest { level: level.clone() };
      let updated = self.api.set_calendar_team_share(calendar, &request).await?;
      self.take_listed_calendar(updated).await?;
      if self.offered_level(calendar)?.as_ref() != Some(&level) {
        return Ok(Round::Waiting);
      }
    }
    self.sync_mls(group).await?;
    if crypto_level == ShareLevel::Read {
      // Somebody may lose the right to edit now, as in `Self::end_access`.
      self.sync_calendar(calendar).await?;
    }
    let joiners: BTreeSet<_> = self
      .account_data()
      .calendar_team_joiners(calendar)
      .into_iter()
      .map(convert::user)
      .collect();
    self
      .commit_share_list(calendar, group, &ShareProgress::default(), |access| {
        let mut targets = targets_of(access);
        for target in &mut targets {
          if joiners.contains(&target.user_id) {
            target.level = crypto_level;
          }
        }
        targets
      })
      .await?;
    self.refresh_sharing(calendar).await?;

    if self
      .answerable_requests(&self.known_calendar(calendar)?)?
      .is_empty()
    {
      return Ok(Round::Done);
    }
    // Decided on the roster as it is now, not on an older one this device still holds.
    Box::pin(self.sync_workspace()).await?;
    let mut waiting = self.answerable_requests(&self.known_calendar(calendar)?)?;
    let has_more = waiting.len() > PEOPLE_BATCH;
    waiting.truncate(PEOPLE_BATCH);
    for user in &waiting {
      self.note_team_joiner(calendar, *user, true)?;
    }
    Box::pin(self.sync_account_data()).await?;
    let mut is_everybody_in = true;
    for user in waiting {
      let given = self
        .give_access(calendar, group, user, level.clone(), AccessThrough::Team)
        .await;
      match given {
        Ok(()) => {},
        Err(error) if is_worth_retrying(&error) => return Err(error),
        // Not ready for keys yet, or the offer ended meanwhile: asked again later.
        Err(error) => {
          tracing::warn!(calendar_id = %calendar, %error, "somebody who added a calendar can't be let in yet");
          is_everybody_in = false;
        },
      }
    }
    self.refresh_sharing(calendar).await?;
    Ok(match (is_everybody_in, has_more) {
      (false, _) => Round::Waiting,
      (true, true) => Round::More,
      (true, false) => Round::Done,
    })
  }

  async fn settle_ended_offer(&mut self, calendar: CalendarId) -> Result<Round, CoreError> {
    let mut stored = self.known_calendar(calendar)?;
    if stored.server.maybe_team_share.is_some() {
      // The server stops handing out and taking entries at once, before the group follows.
      self.api.end_calendar_team_share(calendar).await?;
      stored = self.known_calendar(calendar)?;
      stored.server.maybe_team_share = None;
      calendar_store::put_calendar(&self.store, &stored)?;
    }
    let joiners = self.account_data().calendar_team_joiners(calendar);
    let ended: Vec<UserId> = stored
      .sharing_state()
      .map(|state| state.shares.iter().map(|share| share.user_id))
      .into_iter()
      .flatten()
      .filter(|user| joiners.contains(user))
      .collect();
    if ended.is_empty() {
      return Ok(Round::Done);
    }
    for user in ended.iter().take(PEOPLE_BATCH) {
      self.note_share_intent(calendar, *user, Some(ShareIntent::Withdraw))?;
    }
    let round = self.settle_people(calendar).await?;
    Ok(if round == Round::Done && ended.len() > PEOPLE_BATCH {
      Round::More
    } else {
      round
    })
  }

  /// Who asked for the calendar and can be let in: a member of the team by the signed roster, without
  /// access, and not somebody the owner is taking it from.
  fn answerable_requests(&self, calendar: &StoredCalendar) -> Result<Vec<UserId>, CoreError> {
    let requests = calendar
      .server
      .maybe_team_share
      .as_ref()
      .map(|offer| offer.requests.as_slice())
      .unwrap_or_default();
    if requests.is_empty() {
      return Ok(Vec::new());
    }
    let workspace = self.workspace()?;
    let people = self.share_work(calendar.server.id)?.people;
    let has_access = |user: UserId| {
      calendar
        .sharing_state()
        .is_some_and(|state| state.shares.iter().any(|share| share.user_id == user))
    };
    Ok(
      requests
        .iter()
        .copied()
        .filter(|user| {
          *user != self.account.user_id
            && workspace.vouches_for_member(*user)
            && !people.contains_key(user)
            && !has_access(*user)
        })
        .collect(),
    )
  }

  /// At which level the server offers the calendar, as this device last heard.
  fn offered_level(&self, calendar: CalendarId) -> Result<Option<CalendarShareLevel>, CoreError> {
    Ok(server_level(&self.known_calendar(calendar)?).cloned())
  }

  fn note_team_offer(
    &mut self,
    calendar: CalendarId,
    maybe_level: Option<CalendarShareLevel>,
  ) -> Result<(), CoreError> {
    self.update_account_data(|data, now| data.note_calendar_team_offer(calendar, maybe_level, now))?;
    calendar_store::note_changed(&self.store)
  }

  /// Notes whether `user` has access through the offer; returns whether that changed anything.
  pub(super) fn note_team_joiner(
    &mut self,
    calendar: CalendarId,
    user: UserId,
    is_joined: bool,
  ) -> Result<bool, CoreError> {
    let mut is_changed = false;
    self.update_account_data(|data, now| {
      is_changed = data.note_calendar_team_joiner(calendar, user, is_joined, now);
      is_changed
    })?;
    Ok(is_changed)
  }
}

/// The offer of one of the user's own calendars, for the screens.
pub(super) fn team_share_view(calendar: &StoredCalendar, data: &AccountData) -> Option<TeamShareView> {
  let level = data.calendar_team_offer(calendar.server.id)?;
  Some(TeamShareView {
    level: level.clone(),
    is_pending: server_level(calendar) != Some(level),
  })
}

fn server_level(calendar: &StoredCalendar) -> Option<&CalendarShareLevel> {
  calendar
    .server
    .maybe_team_share
    .as_ref()
    .map(|offer| &offer.level)
}
