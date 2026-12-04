//! The console's calendar administration (docs/calendar.md §9.1, admin.md §3.17): a space's team
//! calendars with their counts, a person's CalDAV app passwords and subscribe links, and the
//! meetings of people who left. Each list is read once when the page first asks for it and again
//! after every change made here.

use std::collections::{HashMap, HashSet};

use teamcraft_proto::{
  CalendarAccessId, CalendarId, LeaverMeetingsResponse, ListCalendarAccessResponse, MeetingId, SpaceId,
  TeamCalendarsResponse, UpdateCalendarRequest, UserId,
};

use super::{AdminLive, Loaded, Stored};
use crate::auth::ApiMethod;

const LEFT_BEHIND_PATH: &str = "/api/v1/meetings/left-behind";

/// What the console read of calendars, until the next change made here.
#[derive(Default)]
pub struct CalendarAdminCache {
  team_calendars: HashMap<SpaceId, TeamCalendarsResponse>,
  user_access: HashMap<UserId, ListCalendarAccessResponse>,
  maybe_left_behind: Option<LeaverMeetingsResponse>,
  /// Lists asked for once; a refusal doesn't ask again on every render.
  asked: HashSet<String>,
}

impl CalendarAdminCache {
  /// Forgets everything: the next look reads anew.
  pub fn clear(&mut self) {
    *self = Self::default();
  }

  pub fn store_team_calendars(&mut self, space: SpaceId, list: TeamCalendarsResponse) {
    self.team_calendars.insert(space, list);
  }

  pub fn store_user_access(&mut self, user: UserId, list: ListCalendarAccessResponse) {
    self.user_access.insert(user, list);
  }

  pub fn store_left_behind(&mut self, list: LeaverMeetingsResponse) {
    self.maybe_left_behind = Some(list);
  }
}

impl AdminLive {
  /// The team calendars of a space, with counts and without contents.
  pub fn team_calendars(&self, space: SpaceId) -> Option<TeamCalendarsResponse> {
    let maybe_list = self.data.borrow().calendars.team_calendars.get(&space).cloned();
    if maybe_list.is_none() {
      self.ask_once(
        format!("team-calendars-{space}"),
        format!("/api/v1/spaces/{space}/team-calendars"),
        Loaded::TeamCalendars(space),
      );
    }
    maybe_list
  }

  /// Archives or restores a team calendar; `expected_version` is the listed one.
  pub fn set_team_calendar_archived(&self, calendar: CalendarId, expected_version: u64, is_archived: bool) {
    let request = UpdateCalendarRequest {
      expected_version,
      maybe_details: None,
      maybe_anchor: None,
      maybe_edit_rule: None,
      maybe_is_archived: Some(is_archived),
      maybe_dav_name: None,
    };
    if let Ok(body) = serde_json::to_string(&request) {
      self.send_stored(
        ApiMethod::Patch,
        format!("/api/v1/calendars/{calendar}"),
        Some(body),
        Stored::Calendars,
      );
    }
  }

  /// Deletes a team calendar with its entries.
  pub fn delete_team_calendar(&self, calendar: CalendarId) {
    self.send_stored(
      ApiMethod::Delete,
      format!("/api/v1/calendars/{calendar}"),
      None,
      Stored::Calendars,
    );
  }

  /// A person's app passwords and subscribe links, without secrets.
  pub fn user_calendar_access(&self, user: UserId) -> Option<ListCalendarAccessResponse> {
    let maybe_list = self.data.borrow().calendars.user_access.get(&user).cloned();
    if maybe_list.is_none() {
      self.ask_once(
        format!("calendar-access-{user}"),
        format!("/api/v1/admin/users/{user}/calendar-access"),
        Loaded::UserCalendarAccess(user),
      );
    }
    maybe_list
  }

  pub fn revoke_user_calendar_access(&self, user: UserId, access: CalendarAccessId) {
    self.send_stored(
      ApiMethod::Delete,
      format!("/api/v1/admin/users/{user}/calendar-access/{access}"),
      None,
      Stored::Calendars,
    );
  }

  /// Meetings whose organizer left and that are still ahead.
  pub fn left_behind_meetings(&self) -> Option<LeaverMeetingsResponse> {
    let maybe_list = self.data.borrow().calendars.maybe_left_behind.clone();
    if maybe_list.is_none() {
      self.ask_once(
        "left-behind-meetings".to_owned(),
        LEFT_BEHIND_PATH.to_owned(),
        Loaded::LeftBehindMeetings,
      );
    }
    maybe_list
  }

  pub fn cancel_left_behind_meeting(&self, meeting: MeetingId) {
    self.send_stored(
      ApiMethod::Post,
      format!("/api/v1/meetings/{meeting}/cancel-left-behind"),
      Some("{}".to_owned()),
      Stored::Calendars,
    );
  }

  fn ask_once(&self, key: String, path: String, what: Loaded) {
    let is_first_ask = self.data.borrow_mut().calendars.asked.insert(key.clone());
    if is_first_ask {
      self.load(key, path, what);
    }
  }
}
