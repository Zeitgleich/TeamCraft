//! Notification preferences: per user (DND schedule, push mode, receipts, thread follow, level) and per
//! conversation (level, mute time). The push routing reads them (`push::routing`).

use teamcraft_db::{Conversation, StoredSpaceNotifications, StoredUserSettings};
use teamcraft_proto::{
  ChannelMentions, ConversationId, ConversationKind, ConversationNotificationSettings, DndSchedule,
  DndWindow, GatewayEvent, MAX_MEETING_REMINDER_MINUTES, MINUTES_PER_DAY, MessageId, NotificationLevel,
  NotificationSettings, PushMode, QuietHours, ReadReceipt, ReadReceiptsResponse, SpaceId,
  SpaceNotificationSettings, UserId,
};
use time::OffsetDateTime;
use tracing::warn;

use super::access::{load_conversation, load_space};
use super::convert::{offset_date_time, space_notification_settings, unix_millis};
use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::state::AppState;
use crate::time_zone;

const MAX_DND_WINDOWS: usize = 14;
const MAX_DND_ALLOWED_USERS: usize = 50;
const MAX_UTC_OFFSET_MINUTES: i16 = 14 * 60;
/// The longest IANA zone name is about 30 characters; this bounds stored garbage.
const MAX_TIME_ZONE_CHARS: usize = 64;

pub async fn get_settings(
  state: &AppState,
  caller: &AuthenticatedUser,
) -> Result<NotificationSettings, ApiError> {
  let stored = state
    .database
    .get_user_notification_settings(caller.user.id)
    .await?;
  settings_response(state, &stored)
}

/// Replaces all of the caller's preferences.
pub async fn put_settings(
  state: &AppState,
  caller: &AuthenticatedUser,
  request: NotificationSettings,
) -> Result<NotificationSettings, ApiError> {
  if matches!(request.push_mode, PushMode::Unknown(_)) {
    return Err(ApiError::InvalidRequest("unknown push_mode".into()));
  }
  if let Some(schedule) = &request.maybe_dnd_schedule {
    validate_schedule(schedule)?;
  }
  if matches!(request.maybe_level, Some(NotificationLevel::Unknown(_))) {
    return Err(ApiError::InvalidRequest("unknown notification level".into()));
  }
  if request
    .maybe_meeting_reminder_minutes
    .is_some_and(|minutes| minutes > MAX_MEETING_REMINDER_MINUTES)
  {
    return Err(ApiError::InvalidRequest(format!(
      "a meeting reminder is at most {MAX_MEETING_REMINDER_MINUTES} minutes ahead"
    )));
  }
  let maybe_dnd_schedule = request
    .maybe_dnd_schedule
    .as_ref()
    .map(serde_json::to_string)
    .transpose()
    .map_err(|error| ApiError::Internal(format!("serializing the DND schedule failed: {error}")))?;
  let previous = state
    .database
    .get_user_notification_settings(caller.user.id)
    .await?;
  let stored = StoredUserSettings {
    maybe_auto_follow_mentioned_threads: Some(request.auto_follow_mentioned_threads),
    push_mode: request.push_mode.as_str().to_owned(),
    maybe_send_read_receipts: Some(request.send_read_receipts),
    // Clients from before delivered ticks leave it out; that keeps the user's choice.
    maybe_send_delivery_receipts: request
      .maybe_send_delivery_receipts
      .or(previous.maybe_send_delivery_receipts),
    maybe_dnd_schedule,
    maybe_uses_desktop_attention: request
      .maybe_uses_desktop_attention
      .or(previous.maybe_uses_desktop_attention),
    // Clients that don't know the level leave it out; that keeps the user's choice.
    maybe_level: request.maybe_level.or(previous.maybe_level),
    maybe_meeting_reminder_minutes: request
      .maybe_meeting_reminder_minutes
      .map(i16::try_from)
      .transpose()
      .map_err(|_| ApiError::InvalidRequest("meeting reminder out of range".into()))?
      .or(previous.maybe_meeting_reminder_minutes),
    maybe_notifies_meeting_start: request
      .maybe_notifies_meeting_start
      .or(previous.maybe_notifies_meeting_start),
    maybe_space_meeting_notifies: request
      .maybe_space_meeting_notifies
      .or(previous.maybe_space_meeting_notifies),
  };
  state
    .database
    .set_user_notification_settings(caller.user.id, &stored)
    .await?;
  // The user's other devices check DND again before they show anything; keep them current.
  state
    .hub
    .publish([caller.user.id], &GatewayEvent::NotificationSettingsUpdate);
  settings_response(state, &stored)
}

pub async fn get_conversation_settings(
  state: &AppState,
  caller: &AuthenticatedUser,
  conversation: ConversationId,
) -> Result<ConversationNotificationSettings, ApiError> {
  let access = load_conversation(state, caller, conversation).await?;
  let membership = access
    .view
    .maybe_membership
    .ok_or_else(|| ApiError::Forbidden("not a member of this conversation".into()))?;
  Ok(ConversationNotificationSettings {
    level: membership.notification_level,
    maybe_muted_until: membership.maybe_muted_until.map(unix_millis),
    is_inherited: membership.is_notification_inherited,
    maybe_channel_mentions: Some(membership.channel_mentions).filter(|policy| !policy.is_default()),
    maybe_quiet_hours: quiet_hours(membership.maybe_quiet_hours.as_deref()),
  })
}

/// Stored quiet hours for a response; a value this version can't read reads as none (it was
/// validated on write, so it comes from an incompatible version).
pub fn quiet_hours(maybe_raw: Option<&str>) -> Option<QuietHours> {
  maybe_raw.and_then(|raw| serde_json::from_str(raw).ok())
}

/// Sets the caller's notification level and mute time for one conversation.
pub async fn put_conversation_settings(
  state: &AppState,
  caller: &AuthenticatedUser,
  conversation: ConversationId,
  request: ConversationNotificationSettings,
) -> Result<ConversationNotificationSettings, ApiError> {
  let access = load_conversation(state, caller, conversation).await?;
  if !access.is_member() {
    return Err(ApiError::Forbidden("not a member of this conversation".into()));
  }
  if matches!(request.maybe_channel_mentions, Some(ChannelMentions::Unknown(_))) {
    return Err(ApiError::InvalidRequest("unknown channel_mentions".into()));
  }
  let quiet_hours_change = quiet_hours_change(request.maybe_quiet_hours.as_ref())?;
  if request.is_inherited {
    state
      .database
      .clear_conversation_notifications(conversation, caller.user.id)
      .await?;
    set_filters(state, caller, conversation, &request, quiet_hours_change).await?;
    announce_conversation_settings(state, caller, conversation);
    return get_conversation_settings(state, caller, conversation).await;
  }
  if matches!(request.level, NotificationLevel::Unknown(_)) {
    return Err(ApiError::InvalidRequest("unknown notification level".into()));
  }
  let maybe_muted_until = request
    .maybe_muted_until
    .map(|millis| {
      offset_date_time(millis).ok_or_else(|| ApiError::InvalidRequest("muted_until is out of range".into()))
    })
    .transpose()?;
  state
    .database
    .set_conversation_notifications(conversation, caller.user.id, &request.level, maybe_muted_until)
    .await?;
  set_filters(state, caller, conversation, &request, quiet_hours_change).await?;
  announce_conversation_settings(state, caller, conversation);
  get_conversation_settings(state, caller, conversation).await
}

/// What a request does to the stored quiet hours.
enum QuietHoursChange {
  /// The request leaves them out (a client from before the field).
  Keep,
  /// Hours without windows remove them.
  Remove,
  /// Validated, as stored (JSON text).
  Set(String),
}

fn quiet_hours_change(maybe_quiet: Option<&QuietHours>) -> Result<QuietHoursChange, ApiError> {
  let Some(quiet) = maybe_quiet else {
    return Ok(QuietHoursChange::Keep);
  };
  if quiet.windows.is_empty() {
    return Ok(QuietHoursChange::Remove);
  }
  validate_zone(quiet.utc_offset_minutes, quiet.maybe_time_zone.as_deref())?;
  validate_windows(&quiet.windows)?;
  serde_json::to_string(quiet)
    .map(QuietHoursChange::Set)
    .map_err(|error| ApiError::Internal(format!("serializing quiet hours failed: {error}")))
}

/// Stores the filters the request names; absent ones keep their stored value (older clients).
async fn set_filters(
  state: &AppState,
  caller: &AuthenticatedUser,
  conversation: ConversationId,
  request: &ConversationNotificationSettings,
  quiet_hours: QuietHoursChange,
) -> Result<(), ApiError> {
  if let Some(channel_mentions) = &request.maybe_channel_mentions {
    state
      .database
      .set_conversation_channel_mentions(conversation, caller.user.id, channel_mentions)
      .await?;
  }
  let maybe_stored = match &quiet_hours {
    QuietHoursChange::Keep => return Ok(()),
    QuietHoursChange::Remove => None,
    QuietHoursChange::Set(stored) => Some(stored.as_str()),
  };
  state
    .database
    .set_conversation_quiet_hours(conversation, caller.user.id, maybe_stored)
    .await?;
  Ok(())
}

/// The caller's devices keep the conversation (with their membership's level and mute time) and
/// show it muted or not; they refetch it on this event, or they would show the old state.
fn announce_conversation_settings(
  state: &AppState,
  caller: &AuthenticatedUser,
  conversation: ConversationId,
) {
  state.hub.publish(
    [caller.user.id],
    &GatewayEvent::ConversationUpdate {
      conversation_id: conversation,
    },
  );
}

/// The caller's notification setting for a whole space.
pub async fn get_space_settings(
  state: &AppState,
  caller: &AuthenticatedUser,
  space: SpaceId,
) -> Result<SpaceNotificationSettings, ApiError> {
  let access = load_space(state, caller, space).await?;
  if access.view.maybe_role.is_none() {
    return Err(ApiError::Forbidden("not a member of this space".into()));
  }
  Ok(space_notification_settings(&access.view.notifications))
}

/// Sets the caller's notification level and mute time for a whole space: the channels in it follow
/// unless the caller configured them individually.
pub async fn put_space_settings(
  state: &AppState,
  caller: &AuthenticatedUser,
  space: SpaceId,
  request: SpaceNotificationSettings,
) -> Result<SpaceNotificationSettings, ApiError> {
  get_space_settings(state, caller, space).await?;
  if matches!(request.maybe_level, Some(NotificationLevel::Unknown(_))) {
    return Err(ApiError::InvalidRequest("unknown notification level".into()));
  }
  let maybe_muted_until = request
    .maybe_muted_until
    .map(|millis| {
      offset_date_time(millis).ok_or_else(|| ApiError::InvalidRequest("muted_until is out of range".into()))
    })
    .transpose()?;
  let stored = StoredSpaceNotifications {
    maybe_level: request.maybe_level,
    maybe_muted_until,
  };
  state
    .database
    .set_space_notifications(space, caller.user.id, &stored)
    .await?;
  Ok(space_notification_settings(&stored))
}

/// The read positions of the members who send receipts, for a caller who sends them too.
pub async fn get_read_receipts(
  state: &AppState,
  caller: &AuthenticatedUser,
  conversation: ConversationId,
) -> Result<ReadReceiptsResponse, ApiError> {
  let access = load_conversation(state, caller, conversation).await?;
  if !access.is_member() {
    return Err(ApiError::Forbidden("not a member of this conversation".into()));
  }
  let mut receipts = Vec::new();
  if has_receipts(&access.view.conversation) {
    let members = state
      .database
      .list_receipt_members(
        conversation,
        state.settings.get().notifications.read_receipts_default,
      )
      .await?;
    if members.iter().any(|member| member.user == caller.user.id) {
      receipts = members
        .into_iter()
        .filter(|member| member.user != caller.user.id)
        .filter_map(|member| {
          member.maybe_last_read.map(|message_id| ReadReceipt {
            user_id: member.user,
            message_id,
          })
        })
        .collect();
    }
  }
  let maybe_delivered_up_to = if has_receipts(&access.view.conversation) {
    super::delivery::delivered_up_to(state, conversation, caller.user.id).await?
  } else {
    None
  };
  Ok(ReadReceiptsResponse {
    conversation_id: conversation,
    receipts,
    maybe_delivered_up_to,
  })
}

/// Tells the other receipt-sending members of a DM or group DM that `reader` read up to `message`.
pub async fn publish_read_receipt(
  state: &AppState,
  reader: UserId,
  conversation: &Conversation,
  message: MessageId,
) -> Result<(), ApiError> {
  if !has_receipts(conversation) {
    return Ok(());
  }
  let members = state
    .database
    .list_receipt_members(
      conversation.id,
      state.settings.get().notifications.read_receipts_default,
    )
    .await?;
  if !members.iter().any(|member| member.user == reader) {
    return Ok(());
  }
  state.hub.publish(
    members
      .into_iter()
      .map(|member| member.user)
      .filter(|user| *user != reader),
    &GatewayEvent::ReadReceipt {
      conversation_id: conversation.id,
      user_id: reader,
      message_id: message,
    },
  );
  Ok(())
}

/// Receipts exist only in DMs and group DMs.
pub(crate) fn has_receipts(conversation: &Conversation) -> bool {
  matches!(conversation.kind, ConversationKind::Dm | ConversationKind::Group)
}

/// Whether the user's receipts are on, with the instance default for users who never chose.
pub fn receipts_enabled(state: &AppState, stored: &StoredUserSettings) -> bool {
  stored
    .maybe_send_read_receipts
    .unwrap_or(state.settings.get().notifications.read_receipts_default)
}

/// The user's UTC offset at `unix_seconds` in minutes: from the schedule's time zone if it names
/// one this server knows (so daylight saving time needs no client), else the stored offset.
pub fn utc_offset_at(schedule: &DndSchedule, unix_seconds: i64) -> i16 {
  zone_offset_at(
    schedule.maybe_time_zone.as_deref(),
    schedule.utc_offset_minutes,
    unix_seconds,
  )
}

/// Quiet hours are evaluated like the DND schedule: in their time zone at that moment, so they
/// follow daylight saving time without a client.
pub fn quiet_offset_at(quiet: &QuietHours, unix_seconds: i64) -> i16 {
  zone_offset_at(
    quiet.maybe_time_zone.as_deref(),
    quiet.utc_offset_minutes,
    unix_seconds,
  )
}

/// Whether a conversation's quiet hours (as stored) are on at `now`. A stored value this version
/// can't read doesn't silence anything.
pub fn is_quiet(maybe_quiet_hours: Option<&str>, now: OffsetDateTime) -> bool {
  let Some(raw) = maybe_quiet_hours else {
    return false;
  };
  match serde_json::from_str::<QuietHours>(raw) {
    Ok(quiet) => {
      let unix_seconds = now.unix_timestamp();
      quiet.is_active_at(unix_seconds, quiet_offset_at(&quiet, unix_seconds))
    },
    Err(error) => {
      // Validated on write, so this is a value from an incompatible version: notify.
      warn!(%error, "ignoring unreadable quiet hours");
      false
    },
  }
}

fn zone_offset_at(maybe_time_zone: Option<&str>, fallback_minutes: i16, unix_seconds: i64) -> i16 {
  let maybe_offset = maybe_time_zone
    .and_then(time_zone::named)
    .zip(jiff::Timestamp::from_second(unix_seconds).ok())
    .map(|(zone, at)| zone.to_offset(at).seconds() / 60);
  maybe_offset
    .and_then(|minutes| i16::try_from(minutes).ok())
    .unwrap_or(fallback_minutes)
}

/// Whether desktop attention holds the user's phone pushes back: the instance allows it and the user
/// did not turn it off.
pub fn uses_desktop_attention(state: &AppState, maybe_choice: Option<bool>) -> bool {
  state.settings.get().notifications.is_desktop_attention_enabled && maybe_choice.unwrap_or(true)
}

/// Whether a conversation is muted by time at `now`.
pub fn is_muted(maybe_muted_until: Option<OffsetDateTime>, now: OffsetDateTime) -> bool {
  maybe_muted_until.is_some_and(|until| until > now)
}

fn settings_response(
  state: &AppState,
  stored: &StoredUserSettings,
) -> Result<NotificationSettings, ApiError> {
  let maybe_dnd_schedule = stored
    .maybe_dnd_schedule
    .as_deref()
    .map(serde_json::from_str::<DndSchedule>)
    .transpose()
    .map_err(|error| ApiError::Internal(format!("stored DND schedule is invalid: {error}")))?;
  Ok(NotificationSettings {
    auto_follow_mentioned_threads: stored
      .maybe_auto_follow_mentioned_threads
      .unwrap_or(state.policy.get().threads.auto_follows_mentioned_threads),
    push_mode: PushMode::from(stored.push_mode.clone()),
    send_read_receipts: receipts_enabled(state, stored),
    maybe_dnd_schedule,
    maybe_uses_desktop_attention: Some(uses_desktop_attention(state, stored.maybe_uses_desktop_attention)),
    maybe_level: stored.maybe_level.clone(),
    maybe_default_level: Some(state.settings.get().notifications.default_level.clone()),
    maybe_meeting_reminder_minutes: stored
      .maybe_meeting_reminder_minutes
      .and_then(|minutes| u16::try_from(minutes).ok()),
    maybe_notifies_meeting_start: stored.maybe_notifies_meeting_start,
    maybe_space_meeting_notifies: stored.maybe_space_meeting_notifies,
    maybe_send_delivery_receipts: Some(
      stored
        .maybe_send_delivery_receipts
        .unwrap_or(state.settings.get().notifications.read_receipts_default),
    ),
  })
}

fn validate_schedule(schedule: &DndSchedule) -> Result<(), ApiError> {
  if schedule.allow_user_ids.len() > MAX_DND_ALLOWED_USERS {
    return Err(ApiError::InvalidRequest("too many allowed users".into()));
  }
  validate_zone(schedule.utc_offset_minutes, schedule.maybe_time_zone.as_deref())?;
  validate_windows(&schedule.windows)
}

fn validate_zone(utc_offset_minutes: i16, maybe_time_zone: Option<&str>) -> Result<(), ApiError> {
  if utc_offset_minutes.abs() > MAX_UTC_OFFSET_MINUTES {
    return Err(ApiError::InvalidRequest(
      "utc_offset_minutes is out of range".into(),
    ));
  }
  if let Some(zone) = maybe_time_zone
    && (zone.len() > MAX_TIME_ZONE_CHARS || !time_zone::is_known(zone))
  {
    return Err(ApiError::InvalidRequest("unknown time_zone".into()));
  }
  Ok(())
}

fn validate_windows(windows: &[DndWindow]) -> Result<(), ApiError> {
  if windows.len() > MAX_DND_WINDOWS {
    return Err(ApiError::InvalidRequest("too many DND windows".into()));
  }
  for window in windows {
    if window.weekdays.is_empty()
      || window
        .weekdays
        .iter()
        .any(|day| matches!(day, teamcraft_proto::Weekday::Unknown(_)))
    {
      return Err(ApiError::InvalidRequest(
        "a DND window needs valid weekdays".into(),
      ));
    }
    if window.start_minute >= MINUTES_PER_DAY
      || window.end_minute >= MINUTES_PER_DAY
      || window.start_minute == window.end_minute
    {
      return Err(ApiError::InvalidRequest(
        "DND window minutes must be below 1440 and start and end must differ".into(),
      ));
    }
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;

  /// 2026-03-29 01:00:00 UTC: Central Europe moves from UTC+1 to UTC+2.
  const BERLIN_SPRING_CHANGE: i64 = 1_774_746_000;
  /// 2026-10-25 01:00:00 UTC: Central Europe moves back to UTC+1.
  const BERLIN_AUTUMN_CHANGE: i64 = 1_792_890_000;

  #[test]
  fn the_offset_follows_the_zone_across_its_changes() {
    let berlin = Some("Europe/Berlin");
    assert_eq!(zone_offset_at(berlin, 0, BERLIN_SPRING_CHANGE - 1), 60);
    assert_eq!(zone_offset_at(berlin, 0, BERLIN_SPRING_CHANGE), 120);
    assert_eq!(zone_offset_at(berlin, 0, BERLIN_AUTUMN_CHANGE - 1), 120);
    assert_eq!(zone_offset_at(berlin, 0, BERLIN_AUTUMN_CHANGE), 60);
  }

  #[test]
  fn offsets_off_the_hour_and_west_of_utc_are_kept() {
    assert_eq!(zone_offset_at(Some("Asia/Kolkata"), 0, BERLIN_SPRING_CHANGE), 330);
    assert_eq!(
      zone_offset_at(Some("Asia/Kathmandu"), 0, BERLIN_SPRING_CHANGE),
      345
    );
    // 2026-03-29: New York is on daylight-saving time (UTC-4), Etc/GMT+5 is UTC-5.
    assert_eq!(
      zone_offset_at(Some("America/New_York"), 0, BERLIN_SPRING_CHANGE),
      -240
    );
    assert_eq!(zone_offset_at(Some("Etc/GMT+5"), 0, BERLIN_SPRING_CHANGE), -300);
  }

  #[test]
  fn an_unknown_or_missing_zone_falls_back_to_the_stored_offset() {
    assert_eq!(zone_offset_at(None, 90, BERLIN_SPRING_CHANGE), 90);
    assert_eq!(zone_offset_at(Some("Mars/Base"), -90, BERLIN_SPRING_CHANGE), -90);
    assert_eq!(
      zone_offset_at(Some("europe/berlin"), 15, BERLIN_SPRING_CHANGE),
      15
    );
  }

  #[test]
  fn zones_are_checked_by_their_exact_name() {
    assert!(validate_zone(60, Some("Europe/Berlin")).is_ok());
    assert!(validate_zone(60, None).is_ok());
    assert!(validate_zone(60, Some("Europe/Berlinn")).is_err());
    assert!(validate_zone(60, Some("europe/berlin")).is_err());
    assert!(validate_zone(60, Some(&"A".repeat(MAX_TIME_ZONE_CHARS + 1))).is_err());
  }
}
