//! Instance settings admins change in the console (admin.md §6.3): groups of values that used to
//! need the configuration file. A group without a stored row comes from the file; storing one puts
//! it on top, deleting it goes back to the file.

use serde_json::json;
use teamcraft_db::StoredSetting;
use teamcraft_proto::{
  AppLinkSettings, BridgeAddressResponse, ConversationId, CrashReportSettings, DpopPolicy,
  EmailDigestSettings, GatewayEvent, HealthAlertSettings, HolidaySettings, IntegrationSettings,
  LimitSettings, LocalAccountSettings, MAX_AVATAR_SIDE_PX, MIN_AVATAR_SIDE_PX, MailTextSettings,
  MeetingMailSettings, NotificationLevel, NotificationRuntimeSettings, Permission, RuntimeSettingsKey,
  RuntimeSettingsResponse, RuntimeSettingsSection, RuntimeSettingsState, ServerRulesSettings, SettingSource,
  ShareSettings, SignInMethod, SignInPageSettings, Target, check_bridge_public_url,
};
use tracing::{error, warn};

use super::access::{load_conversation, require};
use super::audit;
use super::convert::unix_millis;
use crate::auth::{AuthenticatedUser, public_origins};
use crate::error::ApiError;
use crate::holidays::HolidayRegion;
use crate::holidays::feed::MAX_FEED_URL_CHARS;
use crate::outbound::check_public_url_text;
use crate::state::{AppState, Settings};

/// Prefix of the rows in `server_settings`.
const NAME_PREFIX: &str = "settings.";
const ALL_KEYS: [RuntimeSettingsKey; 15] = [
  RuntimeSettingsKey::ServerRules,
  RuntimeSettingsKey::Notifications,
  RuntimeSettingsKey::EmailDigest,
  RuntimeSettingsKey::Shares,
  RuntimeSettingsKey::Limits,
  RuntimeSettingsKey::Integration,
  RuntimeSettingsKey::LocalAccounts,
  RuntimeSettingsKey::SignInPage,
  RuntimeSettingsKey::MailTexts,
  RuntimeSettingsKey::MeetingMail,
  RuntimeSettingsKey::TokenBinding,
  RuntimeSettingsKey::AppLinks,
  RuntimeSettingsKey::HealthAlerts,
  RuntimeSettingsKey::Holidays,
  RuntimeSettingsKey::CrashReports,
];
const MAX_TEXT_CHARS: usize = 5000;
/// Longest help text of the sign-in page, per language.
const MAX_HELP_TEXT_CHARS: usize = 1000;
const MAX_LIST_ENTRIES: usize = 200;
/// An Apple team ID's length.
const APPLE_TEAM_ID_LEN: usize = 10;
/// Longest application or bundle ID.
const MAX_APP_ID_CHARS: usize = 255;
const SHA256_BYTES: usize = 32;
/// Longest repeat or grace interval an admin can set: a day.
const MAX_INTERVAL_SECS: u64 = 86_400;
/// Shortest time a disconnected meeting guest may take to come back: below this a reload on a
/// slow link would end their part in the meeting.
const MIN_GUEST_RECONNECT_SECS: u64 = 30;
/// Longest period before deactivated users are removed from all chats automatically (ten years).
const MAX_REMOVAL_DAYS: u64 = 3_650;
/// Longest time an admin's request to join a private channel may stay open (a quarter).
const MAX_ADMIN_JOIN_REQUEST_DAYS: u64 = 90;

/// Shortest time a check must fail before it raises an alert, and be fine before it ends one: below
/// this a flapping check would page people all night.
const MIN_ALERT_HOLD_SECS: u64 = 60;
/// Longest backup age an admin can allow: a month.
const MAX_BACKUP_AGE_SECS: u64 = 30 * 86_400;
/// Longest time resolved health alerts can be kept: ten years (the history is capped by count too).
const MAX_HEALTH_HISTORY_DAYS: u64 = 3650;

/// Holiday feed: fetched at most hourly and at least weekly; a copy may be allowed to age between a
/// day and a quarter.
const MIN_FEED_REFRESH_SECS: u64 = 3_600;
const MAX_FEED_REFRESH_SECS: u64 = 7 * 86_400;
const MIN_FEED_MAX_AGE_SECS: u64 = 86_400;
const MAX_FEED_MAX_AGE_SECS: u64 = 90 * 86_400;

/// Fewest proofs remembered: fewer would turn normal use into 503s.
const MIN_REPLAY_CACHE_ENTRIES: u64 = 1000;
/// Most proofs remembered: some 1 GiB, far above what the rate limits let through.
const MAX_REPLAY_CACHE_ENTRIES: u64 = 10_000_000;
/// Fewest proofs kept for every account: fewer would refuse an app's burst at the start while
/// others flood the cache.
const MIN_REPLAY_CACHE_RESERVE: u64 = 16;
/// Most proofs kept for every account; never more than the account may have at all.
const MAX_REPLAY_CACHE_RESERVE: u64 = 100_000;

/// Puts the stored groups on top of the configuration; at startup and after every change.
pub async fn load(state: &AppState) -> Result<(), ApiError> {
  let stored = stored_sections(state).await?;
  let mut settings = (*state.settings.base()).clone();
  for (section, _) in &stored {
    apply(&mut settings, section);
  }
  if let DpopPolicy::Unknown(policy) = &settings.token_binding.dpop_policy {
    error!(
      %policy,
      "the stored DPoP policy is one this version doesn't know: it checks like optional, so tokens \
       without a key are accepted; set the policy in the admin console"
    );
  }
  state.settings.set_current(settings);
  Ok(())
}

/// The settings in force and where each group comes from.
pub async fn get_settings(
  state: &AppState,
  caller: &AuthenticatedUser,
) -> Result<RuntimeSettingsResponse, ApiError> {
  require(state, caller, Permission::ManageWorkspace, &Target::Instance)?;
  response(state).await
}

/// Replaces one group.
pub async fn put_settings(
  state: &AppState,
  caller: &AuthenticatedUser,
  section: RuntimeSettingsSection,
) -> Result<RuntimeSettingsResponse, ApiError> {
  require(state, caller, Permission::ManageWorkspace, &Target::Instance)?;
  validate(&section)?;
  let section = normalize(section);
  check_token_binding_is_safe(state, caller, &section)?;
  let key = section.key();
  let value = serde_json::to_string(&section).map_err(|error| ApiError::Internal(error.to_string()))?;
  {
    let _guard = state.settings_lock.lock().await;
    let before = state.settings.get().max_attachment_bytes;
    state
      .database
      .put_server_setting(&row_name(&key), &value, None, caller.user.id)
      .await?;
    load(state).await?;
    announce_attachment_limit(state, before);
  }
  if key == RuntimeSettingsKey::Holidays {
    state.holiday_feed.settings_changed();
  }
  audit::record(
    state,
    Some(caller.user.id),
    "settings_updated",
    None,
    &json!({"section": key.as_str()}),
  )
  .await?;
  response(state).await
}

/// The bridge public URL as it is stored: without trailing slashes. Valid by now.
fn normalize(mut section: RuntimeSettingsSection) -> RuntimeSettingsSection {
  if let RuntimeSettingsSection::Integration(values) = &mut section
    && let Some(url) = &values.maybe_bridge_public_url
    && let Ok(normalized) = check_bridge_public_url(url)
  {
    values.maybe_bridge_public_url = Some(normalized);
  }
  section
}

/// The bridge's public address for the people who may configure a channel's integrations (the
/// "Connect a source" section). Channel admins usually are no instance admins and can't read the
/// settings, so this is the one value they get, and only this one.
pub async fn get_bridge_address(
  state: &AppState,
  caller: &AuthenticatedUser,
  conversation: ConversationId,
) -> Result<BridgeAddressResponse, ApiError> {
  let access = load_conversation(state, caller, conversation).await?;
  require(
    state,
    caller,
    Permission::ManageChannelProperties,
    &access.target(),
  )?;
  Ok(BridgeAddressResponse {
    maybe_public_url: state.settings.get().integration.maybe_bridge_public_url.clone(),
  })
}

/// Tells everyone online the new attachment limit if the settings changed it, so that clients
/// check files against it at once, without a restart.
fn announce_attachment_limit(state: &AppState, before: u64) {
  let now = state.settings.get().max_attachment_bytes;
  if now != before {
    state.hub.publish_all(&GatewayEvent::AttachmentLimitUpdate {
      max_attachment_bytes: now,
    });
  }
}

/// Goes back to the configuration file's values of one group.
pub async fn reset_settings(
  state: &AppState,
  caller: &AuthenticatedUser,
  key: RuntimeSettingsKey,
) -> Result<RuntimeSettingsResponse, ApiError> {
  require(state, caller, Permission::ManageWorkspace, &Target::Instance)?;
  if matches!(key, RuntimeSettingsKey::Unknown(_)) {
    return Err(ApiError::InvalidRequest("unknown settings section".into()));
  }
  let is_deleted = {
    let _guard = state.settings_lock.lock().await;
    let before = state.settings.get().max_attachment_bytes;
    let is_deleted = state.database.delete_server_setting(&row_name(&key)).await?;
    load(state).await?;
    announce_attachment_limit(state, before);
    is_deleted
  };
  if key == RuntimeSettingsKey::Holidays {
    state.holiday_feed.settings_changed();
  }
  if is_deleted {
    audit::record(
      state,
      Some(caller.user.id),
      "settings_reset",
      None,
      &json!({"section": key.as_str()}),
    )
    .await?;
  }
  response(state).await
}

async fn response(state: &AppState) -> Result<RuntimeSettingsResponse, ApiError> {
  let stored = stored_sections(state).await?;
  let settings = state.settings.get();
  let sources = ALL_KEYS
    .iter()
    .map(|key| {
      let maybe_row = stored.iter().find(|(section, _)| section.key() == *key);
      RuntimeSettingsState {
        key: key.clone(),
        source: if maybe_row.is_some() {
          SettingSource::Database
        } else {
          SettingSource::Config
        },
        maybe_updated_at: maybe_row.map(|(_, row)| unix_millis(row.updated_at)),
      }
    })
    .collect();
  let mut response = view(&settings, sources);
  response.maybe_holiday_feed = settings
    .holidays
    .maybe_feed_url
    .as_deref()
    .map(|url| state.holiday_feed.status(url));
  response.maybe_publisher_crash_reports_host =
    state.crash_relay.publisher().map(|dsn| dsn.host().to_owned());
  Ok(response)
}

/// The stored groups that still parse; a row this version cannot read is skipped with a warning.
async fn stored_sections(state: &AppState) -> Result<Vec<(RuntimeSettingsSection, StoredSetting)>, ApiError> {
  let rows = state.database.server_settings().await?;
  Ok(
    rows
      .into_iter()
      .filter(|row| row.name.starts_with(NAME_PREFIX))
      .filter_map(
        |row| match serde_json::from_str::<RuntimeSettingsSection>(&row.value) {
          Ok(section) => Some((section, row)),
          Err(error) => {
            if row.name == row_name(&RuntimeSettingsKey::TokenBinding) {
              // Fails towards the default on purpose: a lockout has no way back from inside the app,
              // and bound tokens stay protected. Tokens without a key are accepted meanwhile, so an
              // admin has to hear about it.
              error!(%error, "the stored DPoP settings can't be read: the default optional applies");
            } else {
              warn!(name = %row.name, %error, "ignoring stored settings this version cannot read");
            }
            None
          },
        },
      )
      .collect(),
  )
}

fn row_name(key: &RuntimeSettingsKey) -> String {
  format!("{NAME_PREFIX}{}", key.as_str())
}

/// Puts one group's values into the settings.
fn apply(settings: &mut Settings, section: &RuntimeSettingsSection) {
  match section {
    RuntimeSettingsSection::TokenBinding(values) => settings.token_binding = values.clone(),
    RuntimeSettingsSection::AppLinks(values) => settings.app_links = values.clone(),
    RuntimeSettingsSection::HealthAlerts(values) => settings.health_alerts = values.clone(),
    RuntimeSettingsSection::Holidays(values) => settings.holidays = values.clone(),
    RuntimeSettingsSection::CrashReports(values) => settings.crash_reports = values.clone(),
    RuntimeSettingsSection::ServerRules(rules) => {
      settings.policy.invites_require_verified_email = rules.invites_require_verified_email;
      settings.policy.default_spaces.clone_from(&rules.default_spaces);
      settings
        .policy
        .default_channels
        .clone_from(&rules.default_channels);
      settings.policy.maybe_remove_deactivated_after_days = rules.maybe_remove_deactivated_after_days;
      settings.policy.admin_join_request_days = rules.admin_join_request_days;
      settings.policy.one_to_one_call_ends_for_both = rules.one_to_one_call_ends_for_both;
      settings.policy.guest_reconnect_secs = rules.guest_reconnect_secs;
    },
    RuntimeSettingsSection::Notifications(values) => {
      let notifications = &mut settings.notifications;
      notifications.read_receipts_default = values.read_receipts_default;
      notifications.default_level = values.default_level.clone();
      notifications.urgent_repeat_interval_secs = values.urgent_repeat_interval_secs;
      notifications.urgent_max_pushes = values.urgent_max_pushes;
      notifications.mobile_push_delay_secs = values.mobile_push_delay_secs;
      notifications.is_desktop_attention_enabled = values.is_desktop_attention_enabled;
      notifications.is_admins_mention_enabled = values.is_admins_mention_enabled;
    },
    RuntimeSettingsSection::EmailDigest(values) => {
      let digest = &mut settings.notifications.email_digest;
      digest.is_enabled = values.is_enabled;
      digest.default_interval_secs = values.default_interval_secs;
      digest.min_interval_secs = values.min_interval_secs;
      digest.grace_secs = values.grace_secs;
      digest.subject_one.clone_from(&values.subject_one);
      digest.subject_many.clone_from(&values.subject_many);
      digest.body_one.clone_from(&values.body_one);
      digest.body_many.clone_from(&values.body_many);
    },
    RuntimeSettingsSection::Shares(values) => {
      let shares = &mut settings.shares;
      shares.is_enabled = values.is_enabled;
      shares.default_expiry_days = values.default_expiry_days;
      shares.max_expiry_days = values.max_expiry_days;
      shares.max_downloads_cap = values.max_downloads_cap;
      shares.max_links_per_user = to_usize(values.max_links_per_user);
    },
    RuntimeSettingsSection::Limits(values) => {
      settings.max_attachment_bytes = values.max_attachment_bytes;
      let limits = &mut settings.limits;
      limits.max_attachment_bytes_per_user = values.max_attachment_bytes_per_user;
      limits.max_avatar_bytes = values.max_avatar_bytes;
      limits.avatar_side_px = values.avatar_side_px;
      limits.max_space_image_bytes = values.max_space_image_bytes;
      limits.max_background_bytes = values.max_background_bytes;
      limits.max_backgrounds_per_user = values.max_backgrounds_per_user;
      limits.max_group_dm_participants = to_usize(values.max_group_dm_participants);
      limits.max_user_group_members = to_usize(values.max_user_group_members);
      limits.max_meeting_mails_per_user_per_hour = values.max_meeting_mails_per_user_per_hour;
      limits.max_large_mentions_per_user_per_hour = values.max_large_mentions_per_user_per_hour;
      limits.max_custom_emoji = values.max_custom_emoji;
      limits.max_custom_emoji_bytes = values.max_custom_emoji_bytes;
      limits.max_custom_emoji_side_px = values.max_custom_emoji_side_px;
      limits.max_sticker_packs = values.max_sticker_packs;
      limits.max_stickers_per_pack = values.max_stickers_per_pack;
      limits.max_sticker_bytes = values.max_sticker_bytes;
      limits.max_sticker_side_px = values.max_sticker_side_px;
      limits.max_poll_options = values.max_poll_options;
      limits.max_poll_question_chars = values.max_poll_question_chars;
      limits.max_poll_option_chars = values.max_poll_option_chars;
      limits.max_poll_open_days = values.max_poll_open_days;
      limits.allows_motion_parts = values.allows_motion_parts;
      limits.max_motion_part_bytes = values.max_motion_part_bytes;
      limits.max_personal_calendars = values.max_personal_calendars;
      limits.max_team_calendars_per_space = values.max_team_calendars_per_space;
      limits.max_workspace_calendars = values.max_workspace_calendars;
      limits.max_events_per_calendar = values.max_events_per_calendar;
      limits.max_calendar_payload_bytes = values.max_calendar_payload_bytes;
      limits.calendar_tombstone_retention_days = values.calendar_tombstone_retention_days;
      limits.max_busy_sources_per_user = values.max_busy_sources_per_user;
      limits.max_busy_records_per_user = values.max_busy_records_per_user;
      limits.max_busy_record_dates = values.max_busy_record_dates;
      limits.max_free_busy_users = values.max_free_busy_users;
      limits.max_free_busy_range_days = values.max_free_busy_range_days;
      limits.max_calendar_shares = values.max_calendar_shares;
      limits.max_calendar_access_per_user = values.max_calendar_access_per_user;
      limits.max_calendars_per_access = values.max_calendars_per_access;
      limits.max_email_reminders_per_user = values.max_email_reminders_per_user;
    },
    RuntimeSettingsSection::Integration(values) => {
      settings.integration.default_retention_days = values.default_retention_days;
      settings
        .integration
        .maybe_bridge_public_url
        .clone_from(&values.maybe_bridge_public_url);
    },
    RuntimeSettingsSection::LocalAccounts(values) => {
      let local = &mut settings.local_accounts;
      // Turns local accounts off or on again; on needs them configured (session secret) at start.
      local.is_enabled = values.is_enabled;
      local.require_totp = values.require_totp;
      local.activation_ttl_hours = values.activation_ttl_hours;
      local.session_ttl_hours = values.session_ttl_hours;
      local.max_failed_attempts = values.max_failed_attempts;
      local.lockout_secs = values.lockout_secs;
    },
    RuntimeSettingsSection::SignInPage(values) => {
      let page = &mut settings.sign_in_page;
      page.methods.clone_from(&values.methods);
      page.help_text.clone_from(&values.help_text);
      page.maybe_help_link.clone_from(&values.maybe_help_link);
      page.is_login_page_always_shown = values.is_login_page_always_shown;
    },
    RuntimeSettingsSection::MailTexts(values) => {
      let mail = &mut settings.mail;
      mail.invite_subject.clone_from(&values.invite_subject);
      mail.invite_body.clone_from(&values.invite_body);
      mail.activation_subject.clone_from(&values.activation_subject);
      mail.activation_body.clone_from(&values.activation_body);
    },
    RuntimeSettingsSection::MeetingMail(values) => {
      let meeting = &mut settings.meeting_mail;
      meeting.max_invitees = to_usize(values.max_invitees);
      meeting
        .texts
        .invitation_subject
        .clone_from(&values.invitation_subject);
      meeting.texts.invitation_body.clone_from(&values.invitation_body);
      meeting.texts.update_subject.clone_from(&values.update_subject);
      meeting.texts.update_body.clone_from(&values.update_body);
      meeting
        .texts
        .cancellation_subject
        .clone_from(&values.cancellation_subject);
      meeting
        .texts
        .cancellation_body
        .clone_from(&values.cancellation_body);
    },
  }
}

/// The groups as the console shows them.
fn view(settings: &Settings, sources: Vec<RuntimeSettingsState>) -> RuntimeSettingsResponse {
  let notifications = &settings.notifications;
  let digest = &notifications.email_digest;
  let limits = &settings.limits;
  let local = &settings.local_accounts;
  let texts = &settings.meeting_mail.texts;
  RuntimeSettingsResponse {
    token_binding: settings.token_binding.clone(),
    app_links: settings.app_links.clone(),
    health_alerts: settings.health_alerts.clone(),
    holidays: settings.holidays.clone(),
    crash_reports: settings.crash_reports.clone(),
    maybe_publisher_crash_reports_host: None,
    maybe_holiday_feed: None,
    server_rules: ServerRulesSettings {
      invites_require_verified_email: settings.policy.invites_require_verified_email,
      default_spaces: settings.policy.default_spaces.clone(),
      default_channels: settings.policy.default_channels.clone(),
      maybe_remove_deactivated_after_days: settings.policy.maybe_remove_deactivated_after_days,
      admin_join_request_days: settings.policy.admin_join_request_days,
      one_to_one_call_ends_for_both: settings.policy.one_to_one_call_ends_for_both,
      guest_reconnect_secs: settings.policy.guest_reconnect_secs,
    },
    notifications: NotificationRuntimeSettings {
      read_receipts_default: notifications.read_receipts_default,
      default_level: notifications.default_level.clone(),
      urgent_repeat_interval_secs: notifications.urgent_repeat_interval_secs,
      urgent_max_pushes: notifications.urgent_max_pushes,
      mobile_push_delay_secs: notifications.mobile_push_delay_secs,
      is_desktop_attention_enabled: notifications.is_desktop_attention_enabled,
      is_admins_mention_enabled: notifications.is_admins_mention_enabled,
    },
    email_digest: EmailDigestSettings {
      is_enabled: digest.is_enabled,
      default_interval_secs: digest.default_interval_secs,
      min_interval_secs: digest.min_interval_secs,
      grace_secs: digest.grace_secs,
      subject_one: digest.subject_one.clone(),
      subject_many: digest.subject_many.clone(),
      body_one: digest.body_one.clone(),
      body_many: digest.body_many.clone(),
    },
    shares: ShareSettings {
      is_enabled: settings.shares.is_enabled,
      default_expiry_days: settings.shares.default_expiry_days,
      max_expiry_days: settings.shares.max_expiry_days,
      max_downloads_cap: settings.shares.max_downloads_cap,
      max_links_per_user: to_u32(settings.shares.max_links_per_user),
    },
    limits: LimitSettings {
      max_attachment_bytes: settings.max_attachment_bytes,
      max_attachment_bytes_per_user: limits.max_attachment_bytes_per_user,
      max_avatar_bytes: limits.max_avatar_bytes,
      avatar_side_px: limits.avatar_side_px,
      max_space_image_bytes: limits.max_space_image_bytes,
      max_background_bytes: limits.max_background_bytes,
      max_backgrounds_per_user: limits.max_backgrounds_per_user,
      max_group_dm_participants: to_u32(limits.max_group_dm_participants),
      max_user_group_members: to_u32(limits.max_user_group_members),
      max_meeting_mails_per_user_per_hour: limits.max_meeting_mails_per_user_per_hour,
      max_large_mentions_per_user_per_hour: limits.max_large_mentions_per_user_per_hour,
      max_custom_emoji: limits.max_custom_emoji,
      max_custom_emoji_bytes: limits.max_custom_emoji_bytes,
      max_custom_emoji_side_px: limits.max_custom_emoji_side_px,
      max_sticker_packs: limits.max_sticker_packs,
      max_stickers_per_pack: limits.max_stickers_per_pack,
      max_sticker_bytes: limits.max_sticker_bytes,
      max_sticker_side_px: limits.max_sticker_side_px,
      max_poll_options: limits.max_poll_options,
      max_poll_question_chars: limits.max_poll_question_chars,
      max_poll_option_chars: limits.max_poll_option_chars,
      max_poll_open_days: limits.max_poll_open_days,
      allows_motion_parts: limits.allows_motion_parts,
      max_motion_part_bytes: limits.max_motion_part_bytes,
      max_personal_calendars: limits.max_personal_calendars,
      max_team_calendars_per_space: limits.max_team_calendars_per_space,
      max_workspace_calendars: limits.max_workspace_calendars,
      max_events_per_calendar: limits.max_events_per_calendar,
      max_calendar_payload_bytes: limits.max_calendar_payload_bytes,
      calendar_tombstone_retention_days: limits.calendar_tombstone_retention_days,
      max_busy_sources_per_user: limits.max_busy_sources_per_user,
      max_busy_records_per_user: limits.max_busy_records_per_user,
      max_busy_record_dates: limits.max_busy_record_dates,
      max_free_busy_users: limits.max_free_busy_users,
      max_free_busy_range_days: limits.max_free_busy_range_days,
      max_calendar_shares: limits.max_calendar_shares,
      max_calendar_access_per_user: limits.max_calendar_access_per_user,
      max_calendars_per_access: limits.max_calendars_per_access,
      max_email_reminders_per_user: limits.max_email_reminders_per_user,
    },
    integration: IntegrationSettings {
      default_retention_days: settings.integration.default_retention_days,
      maybe_bridge_public_url: settings.integration.maybe_bridge_public_url.clone(),
    },
    local_accounts: LocalAccountSettings {
      is_enabled: local.is_enabled,
      require_totp: local.require_totp,
      activation_ttl_hours: local.activation_ttl_hours,
      session_ttl_hours: local.session_ttl_hours,
      max_failed_attempts: local.max_failed_attempts,
      lockout_secs: local.lockout_secs,
    },
    sign_in_page: SignInPageSettings {
      methods: settings.sign_in_page.methods.clone(),
      help_text: settings.sign_in_page.help_text.clone(),
      maybe_help_link: settings.sign_in_page.maybe_help_link.clone(),
      is_login_page_always_shown: settings.sign_in_page.is_login_page_always_shown,
    },
    mail_texts: MailTextSettings {
      invite_subject: settings.mail.invite_subject.clone(),
      invite_body: settings.mail.invite_body.clone(),
      activation_subject: settings.mail.activation_subject.clone(),
      activation_body: settings.mail.activation_body.clone(),
    },
    meeting_mail: MeetingMailSettings {
      max_invitees: to_u32(settings.meeting_mail.max_invitees),
      invitation_subject: texts.invitation_subject.clone(),
      invitation_body: texts.invitation_body.clone(),
      update_subject: texts.update_subject.clone(),
      update_body: texts.update_body.clone(),
      cancellation_subject: texts.cancellation_subject.clone(),
      cancellation_body: texts.cancellation_body.clone(),
    },
    sources,
  }
}

/// `required` refuses every unbound token of the identity provider, also the admin's. Whoever turns
/// it on has to show that binding works from where they sit, and the server has to know the origins
/// proofs name, or the change locks everybody out, the admin who could undo it included.
fn check_token_binding_is_safe(
  state: &AppState,
  caller: &AuthenticatedUser,
  section: &RuntimeSettingsSection,
) -> Result<(), ApiError> {
  let RuntimeSettingsSection::TokenBinding(values) = section else {
    return Ok(());
  };
  if values.dpop_policy != DpopPolicy::Required {
    return Ok(());
  }
  if public_origins(state).is_empty() {
    return Err(ApiError::InvalidRequest(
      "the server does not know its public origin: set security.public_origins".into(),
    ));
  }
  if !caller.has_verified_token_binding {
    return Err(ApiError::InvalidRequest(
      "dpop_policy required needs a client that signed in with a bound token".into(),
    ));
  }
  Ok(())
}

/// Rejects values that would break the server or its users; the bounds are generous on purpose.
fn validate(section: &RuntimeSettingsSection) -> Result<(), ApiError> {
  match section {
    RuntimeSettingsSection::AppLinks(values) => check_app_links(values),
    RuntimeSettingsSection::HealthAlerts(values) => check_health_alerts(values),
    RuntimeSettingsSection::Holidays(values) => check_holidays(values),
    RuntimeSettingsSection::CrashReports(values) => check_crash_reports(values),
    RuntimeSettingsSection::TokenBinding(values) => {
      if matches!(values.dpop_policy, DpopPolicy::Unknown(_)) {
        return Err(ApiError::InvalidRequest(
          "dpop_policy must be off, optional or required".into(),
        ));
      }
      check_range(
        "proof_max_age_secs",
        u64::from(values.proof_max_age_secs),
        1,
        3600,
      )?;
      check_range("proof_leeway_secs", u64::from(values.proof_leeway_secs), 0, 3600)?;
      check_range(
        "nonce_rotation_secs",
        u64::from(values.nonce_rotation_secs),
        1,
        MAX_INTERVAL_SECS,
      )?;
      check_range(
        "replay_cache_max_entries",
        u64::from(values.replay_cache_max_entries),
        MIN_REPLAY_CACHE_ENTRIES,
        MAX_REPLAY_CACHE_ENTRIES,
      )?;
      check_range(
        "replay_cache_max_entries_per_user",
        u64::from(values.replay_cache_max_entries_per_user),
        MIN_REPLAY_CACHE_ENTRIES,
        MAX_REPLAY_CACHE_ENTRIES,
      )?;
      check_range(
        "replay_cache_reserved_per_user",
        u64::from(values.replay_cache_reserved_per_user),
        MIN_REPLAY_CACHE_RESERVE,
        u64::from(values.replay_cache_max_entries_per_user).min(MAX_REPLAY_CACHE_RESERVE),
      )
    },
    RuntimeSettingsSection::ServerRules(rules) => {
      check_count("default_spaces", rules.default_spaces.len())?;
      check_range(
        "guest_reconnect_secs",
        u64::from(rules.guest_reconnect_secs),
        MIN_GUEST_RECONNECT_SECS,
        MAX_INTERVAL_SECS,
      )?;
      check_count("default_channels", rules.default_channels.len())?;
      check_range(
        "admin_join_request_days",
        u64::from(rules.admin_join_request_days),
        1,
        MAX_ADMIN_JOIN_REQUEST_DAYS,
      )?;
      match rules.maybe_remove_deactivated_after_days {
        Some(days) => check_range(
          "remove_deactivated_after_days",
          u64::from(days),
          1,
          MAX_REMOVAL_DAYS,
        ),
        None => Ok(()),
      }
    },
    RuntimeSettingsSection::Notifications(values) => {
      if !matches!(
        values.default_level,
        NotificationLevel::All | NotificationLevel::Mentions
      ) {
        return Err(ApiError::InvalidRequest(
          "default_level must be all or mentions".into(),
        ));
      }
      check_range(
        "urgent_repeat_interval_secs",
        values.urgent_repeat_interval_secs,
        30,
        MAX_INTERVAL_SECS,
      )?;
      check_range("urgent_max_pushes", u64::from(values.urgent_max_pushes), 1, 100)?;
      check_range("mobile_push_delay_secs", values.mobile_push_delay_secs, 0, 3600)
    },
    RuntimeSettingsSection::EmailDigest(values) => {
      check_range(
        "min_interval_secs",
        values.min_interval_secs,
        60,
        7 * MAX_INTERVAL_SECS,
      )?;
      check_range(
        "default_interval_secs",
        values.default_interval_secs,
        values.min_interval_secs,
        7 * MAX_INTERVAL_SECS,
      )?;
      check_range("grace_secs", values.grace_secs, 0, MAX_INTERVAL_SECS)?;
      for text in [&values.subject_one, &values.subject_many] {
        check_subject(text)?;
      }
      for text in [&values.body_one, &values.body_many] {
        check_body(text)?;
      }
      Ok(())
    },
    RuntimeSettingsSection::Shares(values) => {
      check_range("max_expiry_days", u64::from(values.max_expiry_days), 1, 3650)?;
      check_range(
        "default_expiry_days",
        u64::from(values.default_expiry_days),
        1,
        u64::from(values.max_expiry_days),
      )?;
      check_range(
        "max_links_per_user",
        u64::from(values.max_links_per_user),
        1,
        100_000,
      )
    },
    RuntimeSettingsSection::Limits(values) => {
      check_range("max_attachment_bytes", values.max_attachment_bytes, 1024, 1 << 40)?;
      check_range(
        "max_attachment_bytes_per_user",
        values.max_attachment_bytes_per_user,
        values.max_attachment_bytes,
        1 << 50,
      )?;
      check_range("max_avatar_bytes", values.max_avatar_bytes, 1024, 64 << 20)?;
      check_range(
        "avatar_side_px",
        values.avatar_side_px.into(),
        MIN_AVATAR_SIDE_PX.into(),
        MAX_AVATAR_SIDE_PX.into(),
      )?;
      check_range(
        "max_space_image_bytes",
        values.max_space_image_bytes,
        64 * 1024,
        16 << 20,
      )?;
      check_range(
        "max_background_bytes",
        values.max_background_bytes,
        1024,
        64 << 20,
      )?;
      check_range(
        "max_backgrounds_per_user",
        u64::from(values.max_backgrounds_per_user),
        0,
        1000,
      )?;
      check_range(
        "max_group_dm_participants",
        u64::from(values.max_group_dm_participants),
        3,
        100,
      )?;
      check_range(
        "max_user_group_members",
        u64::from(values.max_user_group_members),
        1,
        100_000,
      )?;
      check_range(
        "max_meeting_mails_per_user_per_hour",
        u64::from(values.max_meeting_mails_per_user_per_hour),
        0,
        100_000,
      )?;
      check_range(
        "max_large_mentions_per_user_per_hour",
        u64::from(values.max_large_mentions_per_user_per_hour),
        0,
        100_000,
      )?;
      check_range(
        "max_custom_emoji",
        u64::from(values.max_custom_emoji),
        0,
        u64::from(teamcraft_proto::MAX_CUSTOM_EMOJI_LIMIT),
      )?;
      check_range(
        "max_custom_emoji_bytes",
        values.max_custom_emoji_bytes,
        1024,
        teamcraft_proto::MAX_CUSTOM_EMOJI_BYTES_LIMIT,
      )?;
      check_range(
        "max_custom_emoji_side_px",
        u64::from(values.max_custom_emoji_side_px),
        16,
        u64::from(teamcraft_proto::MAX_CUSTOM_EMOJI_SIDE_PX_LIMIT),
      )?;
      check_range(
        "max_sticker_packs",
        u64::from(values.max_sticker_packs),
        0,
        u64::from(teamcraft_proto::MAX_STICKER_PACKS_LIMIT),
      )?;
      check_range(
        "max_stickers_per_pack",
        u64::from(values.max_stickers_per_pack),
        1,
        u64::from(teamcraft_proto::MAX_STICKERS_PER_PACK_LIMIT),
      )?;
      check_range(
        "max_sticker_bytes",
        values.max_sticker_bytes,
        1024,
        teamcraft_proto::MAX_STICKER_BYTES_LIMIT,
      )?;
      check_range(
        "max_sticker_side_px",
        u64::from(values.max_sticker_side_px),
        64,
        u64::from(teamcraft_proto::MAX_STICKER_SIDE_PX_LIMIT),
      )?;
      check_range(
        "max_poll_options",
        u64::from(values.max_poll_options),
        teamcraft_proto::MIN_POLL_OPTIONS as u64,
        teamcraft_proto::MAX_RECEIVED_POLL_OPTIONS as u64,
      )?;
      check_range(
        "max_poll_question_chars",
        u64::from(values.max_poll_question_chars),
        1,
        teamcraft_proto::MAX_RECEIVED_POLL_TEXT_CHARS as u64,
      )?;
      check_range(
        "max_poll_option_chars",
        u64::from(values.max_poll_option_chars),
        1,
        teamcraft_proto::MAX_RECEIVED_POLL_TEXT_CHARS as u64,
      )?;
      check_range(
        "max_poll_open_days",
        u64::from(values.max_poll_open_days),
        1,
        u64::from(teamcraft_proto::MAX_POLL_OPEN_DAYS_LIMIT),
      )?;
      check_range(
        "max_motion_part_bytes",
        values.max_motion_part_bytes,
        teamcraft_proto::MIN_MOTION_BYTES_LIMIT,
        teamcraft_proto::MAX_MOTION_BYTES_LIMIT,
      )?;
      check_calendar_limits(values)
    },
    RuntimeSettingsSection::Integration(values) => {
      check_range(
        "default_retention_days",
        u64::from(values.default_retention_days),
        0,
        36_500,
      )?;
      match &values.maybe_bridge_public_url {
        Some(url) => check_bridge_public_url(url)
          .map(drop)
          .map_err(|error| ApiError::InvalidRequest(format!("bridge_public_url: {error}"))),
        None => Ok(()),
      }
    },
    RuntimeSettingsSection::LocalAccounts(values) => {
      check_range(
        "activation_ttl_hours",
        u64::from(values.activation_ttl_hours),
        1,
        24 * 90,
      )?;
      check_range(
        "session_ttl_hours",
        u64::from(values.session_ttl_hours),
        1,
        24 * 365,
      )?;
      check_range(
        "max_failed_attempts",
        u64::from(values.max_failed_attempts),
        1,
        1000,
      )?;
      check_range("lockout_secs", values.lockout_secs, 0, MAX_INTERVAL_SECS)
    },
    RuntimeSettingsSection::SignInPage(values) => check_sign_in_page(values),
    RuntimeSettingsSection::MailTexts(values) => {
      check_subject(&values.invite_subject)?;
      check_subject(&values.activation_subject)?;
      check_body(&values.invite_body)?;
      check_body(&values.activation_body)
    },
    RuntimeSettingsSection::MeetingMail(values) => {
      check_range("max_invitees", u64::from(values.max_invitees), 1, 10_000)?;
      for subject in [
        &values.invitation_subject,
        &values.update_subject,
        &values.cancellation_subject,
      ] {
        check_subject(subject)?;
      }
      // An empty opening text leaves it out of the mail.
      for body in [
        &values.invitation_body,
        &values.update_body,
        &values.cancellation_body,
      ] {
        if !body.is_empty() {
          check_body(body)?;
        }
      }
      Ok(())
    },
  }
}

/// A hold and a clear time long enough not to flap, thresholds that can be met.
/// No region or one of the bundled table; no feed or a public https URL; a refresh between an
/// hour and a week, and a copy allowed to be at least as old as one refresh.
fn check_holidays(values: &HolidaySettings) -> Result<(), ApiError> {
  if !values.region.is_empty() && HolidayRegion::from_code(&values.region).is_none() {
    return Err(ApiError::InvalidRequest(
      "region must be empty or a region of the holiday table, like DE or DE-BY".into(),
    ));
  }
  if let Some(url) = &values.maybe_feed_url {
    if url.chars().count() > MAX_FEED_URL_CHARS {
      return Err(ApiError::InvalidRequest(format!(
        "feed_url must have at most {MAX_FEED_URL_CHARS} characters"
      )));
    }
    if let Err(refusal) = check_public_url_text(url) {
      return Err(ApiError::InvalidRequest(format!("feed_url {refusal}")));
    }
  }
  check_range(
    "feed_refresh_secs",
    values.feed_refresh_secs,
    MIN_FEED_REFRESH_SECS,
    MAX_FEED_REFRESH_SECS,
  )?;
  check_range(
    "feed_max_age_secs",
    values.feed_max_age_secs,
    values.feed_refresh_secs.max(MIN_FEED_MAX_AGE_SECS),
    MAX_FEED_MAX_AGE_SECS,
  )
}

fn check_health_alerts(values: &HealthAlertSettings) -> Result<(), ApiError> {
  check_range(
    "hold_secs",
    values.hold_secs,
    MIN_ALERT_HOLD_SECS,
    MAX_INTERVAL_SECS,
  )?;
  check_range(
    "clear_secs",
    values.clear_secs,
    MIN_ALERT_HOLD_SECS,
    MAX_INTERVAL_SECS,
  )?;
  check_range(
    "backup_max_age_secs",
    values.backup_max_age_secs,
    3600,
    MAX_BACKUP_AGE_SECS,
  )?;
  check_range(
    "certificate_min_days",
    u64::from(values.certificate_min_days),
    1,
    365,
  )?;
  check_range("disk_max_percent", u64::from(values.disk_max_percent), 50, 99)?;
  check_range(
    "history_days",
    u64::from(values.history_days),
    1,
    MAX_HEALTH_HISTORY_DAYS,
  )?;
  check_range("secret_min_days", u64::from(values.secret_min_days), 1, 365)?;
  check_range("probe_interval_secs", values.probe_interval_secs, 10, 3600)?;
  // Shorter than the interval, so one round ends before the next.
  check_range(
    "probe_timeout_secs",
    values.probe_timeout_secs,
    1,
    values.probe_interval_secs.clamp(1, 60),
  )?;
  check_range(
    "call_max_loss_percent",
    u64::from(values.call_max_loss_percent),
    1,
    50,
  )?;
  check_range(
    "call_max_fallback_percent",
    u64::from(values.call_max_fallback_percent),
    10,
    100,
  )?;
  check_range("call_window_secs", values.call_window_secs, 60, 3600)
}

/// At least one known method, each once; short help texts; an https help link.
/// docs/crash-reports.md: a DSN the apps can use, a percentage, a plain environment name.
fn check_crash_reports(values: &CrashReportSettings) -> Result<(), ApiError> {
  values
    .check()
    .map_err(|error| ApiError::InvalidRequest(error.to_string()))
}

/// What goes into a file another company's servers read: nothing but well-formed identifiers.
fn check_app_links(values: &AppLinkSettings) -> Result<(), ApiError> {
  check_count("android_package_names", values.android_package_names.len())?;
  check_count(
    "android_cert_fingerprints",
    values.android_cert_fingerprints.len(),
  )?;
  let refuse = |message: &str| Err(ApiError::InvalidRequest(message.to_owned()));
  if !values.android_package_names.iter().all(|name| is_app_id(name)) {
    return refuse("android_package_names must be application IDs like com.example.app");
  }
  if !values
    .android_cert_fingerprints
    .iter()
    .all(|fingerprint| is_cert_fingerprint(fingerprint))
  {
    return refuse("android_cert_fingerprints must be SHA-256 as upper-case hex pairs with colons");
  }
  if !values.apple_team_id.is_empty()
    && (values.apple_team_id.len() != APPLE_TEAM_ID_LEN
      || !values
        .apple_team_id
        .bytes()
        .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit()))
  {
    return refuse("apple_team_id must be ten upper-case letters and digits");
  }
  if !is_app_id(&values.apple_bundle_id) {
    return refuse("apple_bundle_id must be a bundle ID like com.example.app");
  }
  Ok(())
}

/// `com.example.app`: at least two dot-separated parts of letters, digits, `_` and `-`.
fn is_app_id(text: &str) -> bool {
  text.len() <= MAX_APP_ID_CHARS
    && text.split('.').count() >= 2
    && text.split('.').all(|part| {
      !part.is_empty()
        && part
          .bytes()
          .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    })
}

/// 32 bytes as `AB:CD:…`.
fn is_cert_fingerprint(text: &str) -> bool {
  text.split(':').count() == SHA256_BYTES
    && text.split(':').all(|pair| {
      pair.len() == 2
        && pair
          .bytes()
          .all(|byte| byte.is_ascii_digit() || (b'A'..=b'F').contains(&byte))
    })
}

fn check_sign_in_page(values: &SignInPageSettings) -> Result<(), ApiError> {
  let invalid = |reason: &str| Err(ApiError::InvalidRequest(reason.to_owned()));
  if values.methods.is_empty() {
    return invalid("choose at least one sign-in method");
  }
  for (index, method) in values.methods.iter().enumerate() {
    if matches!(method, SignInMethod::Unknown(_)) {
      return invalid("unknown sign-in method");
    }
    if values.methods[..index].contains(method) {
      return invalid("each sign-in method at most once");
    }
  }
  check_count("help_text", values.help_text.len())?;
  for (language, text) in &values.help_text {
    let is_language = !language.is_empty()
      && language.len() <= 16
      && language
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
    if !is_language || text.chars().count() > MAX_HELP_TEXT_CHARS {
      return invalid("help texts need a language code and at most 1000 characters");
    }
  }
  if let Some(link) = &values.maybe_help_link {
    let is_https = url::Url::parse(link).is_ok_and(|url| {
      url.scheme() == "https" && url.host().is_some() && url.username().is_empty() && url.password().is_none()
    });
    if !is_https {
      return invalid("the help link must be an https address");
    }
  }
  Ok(())
}

/// The calendar limits (docs/calendar.md §6.3, §7.2, §11): wide ranges, but none that turns
/// calendars off for a user or lets one object or one calendar grow without bound.
fn check_calendar_limits(values: &LimitSettings) -> Result<(), ApiError> {
  check_range(
    "max_personal_calendars",
    u64::from(values.max_personal_calendars),
    1,
    100,
  )?;
  check_range(
    "max_team_calendars_per_space",
    u64::from(values.max_team_calendars_per_space),
    0,
    1000,
  )?;
  check_range(
    "max_workspace_calendars",
    u64::from(values.max_workspace_calendars),
    0,
    1000,
  )?;
  check_range(
    "max_events_per_calendar",
    u64::from(values.max_events_per_calendar),
    100,
    1_000_000,
  )?;
  check_range(
    "max_calendar_payload_bytes",
    values.max_calendar_payload_bytes,
    1024,
    1024 * 1024,
  )?;
  check_range(
    "calendar_tombstone_retention_days",
    u64::from(values.calendar_tombstone_retention_days),
    1,
    3650,
  )?;
  // Free/busy (§6.3) and CalDAV tokens (§7.2): none of them can turn the feature off.
  check_range(
    "max_busy_sources_per_user",
    u64::from(values.max_busy_sources_per_user),
    1,
    1_000,
  )?;
  check_range(
    "max_busy_records_per_user",
    u64::from(values.max_busy_records_per_user),
    100,
    1_000_000,
  )?;
  check_range(
    "max_busy_record_dates",
    u64::from(values.max_busy_record_dates),
    10,
    10_000,
  )?;
  check_range(
    "max_free_busy_users",
    u64::from(values.max_free_busy_users),
    1,
    500,
  )?;
  check_range(
    "max_free_busy_range_days",
    u64::from(values.max_free_busy_range_days),
    1,
    366,
  )?;
  check_range(
    "max_calendar_access_per_user",
    u64::from(values.max_calendar_access_per_user),
    1,
    200,
  )?;
  check_range(
    "max_calendars_per_access",
    u64::from(values.max_calendars_per_access),
    1,
    500,
  )?;
  check_range(
    "max_calendar_shares",
    u64::from(values.max_calendar_shares),
    1,
    500,
  )?;
  // E-mail reminders (§8.2): the policy turns them off, not this limit.
  check_range(
    "max_email_reminders_per_user",
    u64::from(values.max_email_reminders_per_user),
    10,
    100_000,
  )
}

fn check_range(name: &str, value: u64, min: u64, max: u64) -> Result<(), ApiError> {
  if (min..=max).contains(&value) {
    Ok(())
  } else {
    Err(ApiError::InvalidRequest(format!(
      "{name} must be between {min} and {max}"
    )))
  }
}

fn check_count(name: &str, count: usize) -> Result<(), ApiError> {
  if count <= MAX_LIST_ENTRIES {
    Ok(())
  } else {
    Err(ApiError::InvalidRequest(format!(
      "{name} has more than {MAX_LIST_ENTRIES} entries"
    )))
  }
}

/// A mail subject: one non-empty line (a line break would inject headers).
fn check_subject(text: &str) -> Result<(), ApiError> {
  if text.trim().is_empty() || text.chars().count() > 200 || text.chars().any(char::is_control) {
    return Err(ApiError::InvalidRequest(
      "mail subjects must be one non-empty line of at most 200 characters".into(),
    ));
  }
  Ok(())
}

fn check_body(text: &str) -> Result<(), ApiError> {
  if text.trim().is_empty()
    || text.chars().count() > MAX_TEXT_CHARS
    || text.chars().any(|c| c.is_control() && c != '\n' && c != '\t')
  {
    return Err(ApiError::InvalidRequest(format!(
      "mail texts must be non-empty and at most {MAX_TEXT_CHARS} characters"
    )));
  }
  Ok(())
}

fn to_usize(value: u32) -> usize {
  usize::try_from(value).unwrap_or(usize::MAX)
}

fn to_u32(value: usize) -> u32 {
  u32::try_from(value).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn every_group_round_trips_through_the_view() {
    let settings = Settings {
      max_attachment_bytes: 10 << 20,
      ..Settings::default()
    };
    let original = view(&settings, Vec::new());
    let sections = [
      RuntimeSettingsSection::ServerRules(original.server_rules.clone()),
      RuntimeSettingsSection::Notifications(original.notifications.clone()),
      RuntimeSettingsSection::EmailDigest(original.email_digest.clone()),
      RuntimeSettingsSection::Shares(original.shares.clone()),
      RuntimeSettingsSection::Limits(original.limits.clone()),
      RuntimeSettingsSection::Integration(original.integration.clone()),
      RuntimeSettingsSection::LocalAccounts(original.local_accounts.clone()),
      RuntimeSettingsSection::SignInPage(original.sign_in_page.clone()),
      RuntimeSettingsSection::MailTexts(original.mail_texts.clone()),
      RuntimeSettingsSection::MeetingMail(original.meeting_mail.clone()),
      RuntimeSettingsSection::TokenBinding(original.token_binding.clone()),
      RuntimeSettingsSection::AppLinks(original.app_links.clone()),
      RuntimeSettingsSection::HealthAlerts(original.health_alerts.clone()),
      RuntimeSettingsSection::Holidays(original.holidays.clone()),
      RuntimeSettingsSection::CrashReports(original.crash_reports.clone()),
    ];
    assert_eq!(sections.len(), ALL_KEYS.len());
    let mut applied = Settings::default();
    for section in &sections {
      apply(&mut applied, section);
    }
    assert_eq!(view(&applied, Vec::new()), original);
  }

  #[test]
  fn a_stored_group_changes_only_its_own_values() {
    let mut settings = Settings::default();
    apply(
      &mut settings,
      &RuntimeSettingsSection::Integration(IntegrationSettings {
        default_retention_days: 7,
        maybe_bridge_public_url: Some("https://bridge.example.com".into()),
      }),
    );
    assert_eq!(settings.integration.default_retention_days, 7);
    assert_eq!(
      settings.integration.maybe_bridge_public_url.as_deref(),
      Some("https://bridge.example.com")
    );
    assert_eq!(
      settings.notifications.read_receipts_default,
      Settings::default().notifications.read_receipts_default
    );
  }

  #[test]
  fn the_holiday_region_is_none_or_one_of_the_table() {
    let region = |code: &str| HolidaySettings {
      region: code.into(),
      ..HolidaySettings::default()
    };
    for good in ["", "DE", "DE-BY", "DE-TH", "AT", "CH", "CH-ZH", "CH-VS"] {
      assert!(check_holidays(&region(good)).is_ok(), "{good}");
    }
    for bad in ["de-by", "DE-XX", "Bavaria", " DE"] {
      assert!(check_holidays(&region(bad)).is_err(), "{bad}");
    }
  }

  #[test]
  fn the_holiday_feed_must_be_public_https_with_sane_intervals() {
    let feed = |url: &str| HolidaySettings {
      maybe_feed_url: Some(url.into()),
      ..HolidaySettings::default()
    };
    assert!(check_holidays(&feed("https://www.example.com/holidays/de.ics?key=abc")).is_ok());
    for bad in [
      "http://www.example.com/de.ics",
      "https://127.0.0.1/de.ics",
      "https://localhost/de.ics",
      "https://user:pw@www.example.com/de.ics",
      "webcal://www.example.com/de.ics",
      "",
    ] {
      assert!(check_holidays(&feed(bad)).is_err(), "{bad}");
    }
    let long = format!("https://www.example.com/{}", "a".repeat(MAX_FEED_URL_CHARS));
    assert!(check_holidays(&feed(&long)).is_err());
    let with = |refresh: u64, max_age: u64| HolidaySettings {
      feed_refresh_secs: refresh,
      feed_max_age_secs: max_age,
      ..HolidaySettings::default()
    };
    assert!(check_holidays(&with(3_600, 86_400)).is_ok());
    assert!(check_holidays(&with(60, 86_400)).is_err(), "too often");
    assert!(
      check_holidays(&with(30 * 86_400, 90 * 86_400)).is_err(),
      "too rarely"
    );
    assert!(
      check_holidays(&with(3 * 86_400, 2 * 86_400)).is_err(),
      "older than a refresh"
    );
    assert!(check_holidays(&with(86_400, 100 * 86_400)).is_err());
  }

  #[test]
  fn defaults_of_the_configuration_pass_validation() {
    let settings = Settings {
      max_attachment_bytes: 100 << 20,
      ..Settings::default()
    };
    let defaults = view(&settings, Vec::new());
    for section in [
      RuntimeSettingsSection::Notifications(defaults.notifications),
      RuntimeSettingsSection::EmailDigest(defaults.email_digest),
      RuntimeSettingsSection::Shares(defaults.shares),
      RuntimeSettingsSection::Limits(defaults.limits),
      RuntimeSettingsSection::Integration(defaults.integration),
      RuntimeSettingsSection::LocalAccounts(defaults.local_accounts),
      RuntimeSettingsSection::SignInPage(defaults.sign_in_page),
      RuntimeSettingsSection::MailTexts(defaults.mail_texts),
      RuntimeSettingsSection::MeetingMail(defaults.meeting_mail),
      RuntimeSettingsSection::AppLinks(defaults.app_links),
      RuntimeSettingsSection::HealthAlerts(defaults.health_alerts),
      RuntimeSettingsSection::Holidays(defaults.holidays),
      RuntimeSettingsSection::CrashReports(defaults.crash_reports),
    ] {
      assert!(validate(&section).is_ok(), "{}", section.key());
    }
  }

  #[test]
  fn health_alert_settings_refuse_values_that_would_flap_or_never_fire() {
    let good = HealthAlertSettings::default();
    assert!(check_health_alerts(&good).is_ok());
    for refused in [
      HealthAlertSettings {
        hold_secs: 10,
        ..good.clone()
      },
      HealthAlertSettings {
        hold_secs: 0,
        ..good.clone()
      },
      HealthAlertSettings {
        clear_secs: 59,
        ..good.clone()
      },
      HealthAlertSettings {
        backup_max_age_secs: 60,
        ..good.clone()
      },
      HealthAlertSettings {
        certificate_min_days: 0,
        ..good.clone()
      },
      HealthAlertSettings {
        disk_max_percent: 100,
        ..good.clone()
      },
      HealthAlertSettings {
        disk_max_percent: 10,
        ..good.clone()
      },
      HealthAlertSettings {
        secret_min_days: 0,
        ..good.clone()
      },
      HealthAlertSettings {
        probe_interval_secs: 5,
        ..good.clone()
      },
      HealthAlertSettings {
        probe_timeout_secs: 0,
        ..good.clone()
      },
      HealthAlertSettings {
        probe_interval_secs: 20,
        probe_timeout_secs: 30,
        ..good.clone()
      },
      HealthAlertSettings {
        call_max_loss_percent: 0,
        ..good.clone()
      },
      HealthAlertSettings {
        call_max_fallback_percent: 5,
        ..good.clone()
      },
      HealthAlertSettings {
        call_window_secs: 30,
        ..good.clone()
      },
    ] {
      assert!(check_health_alerts(&refused).is_err(), "{refused:?}");
    }
  }

  #[test]
  fn app_link_settings_take_only_well_formed_identifiers() {
    let good = AppLinkSettings::default();
    let refused = [
      AppLinkSettings {
        android_package_names: vec!["\"},{\"x".to_owned()],
        ..good.clone()
      },
      AppLinkSettings {
        android_package_names: vec!["nodots".to_owned()],
        ..good.clone()
      },
      AppLinkSettings {
        android_cert_fingerprints: vec!["ab:cd".to_owned()],
        ..good.clone()
      },
      AppLinkSettings {
        android_cert_fingerprints: vec![good.android_cert_fingerprints[0].to_lowercase()],
        ..good.clone()
      },
      AppLinkSettings {
        apple_team_id: "short".to_owned(),
        ..good.clone()
      },
      AppLinkSettings {
        apple_bundle_id: String::new(),
        ..good.clone()
      },
    ];
    for values in refused {
      assert!(check_app_links(&values).is_err(), "{values:?}");
    }
    let other_publisher = AppLinkSettings {
      apple_team_id: "ABCDE12345".to_owned(),
      ..good
    };
    assert!(check_app_links(&other_publisher).is_ok());
  }

  #[test]
  fn sign_in_pages_need_known_unique_methods_and_an_https_help_link() {
    let page = |methods: Vec<SignInMethod>, maybe_link: Option<&str>| {
      validate(&RuntimeSettingsSection::SignInPage(SignInPageSettings {
        methods,
        help_text: std::collections::BTreeMap::from([("en".to_owned(), "Call 1234.".to_owned())]),
        maybe_help_link: maybe_link.map(str::to_owned),
        is_login_page_always_shown: true,
      }))
    };
    assert!(
      page(
        vec![SignInMethod::Local, SignInMethod::Sso],
        Some("https://help.example.com")
      )
      .is_ok()
    );
    assert!(page(vec![SignInMethod::Local], None).is_ok());
    assert!(page(vec![], None).is_err());
    assert!(page(vec![SignInMethod::Sso, SignInMethod::Sso], None).is_err());
    assert!(page(vec![SignInMethod::Unknown("x".into())], None).is_err());
    assert!(page(vec![SignInMethod::Sso], Some("http://help.example.com")).is_err());
    assert!(page(vec![SignInMethod::Sso], Some("javascript:alert(1)")).is_err());
  }

  #[test]
  fn subjects_with_line_breaks_and_out_of_range_numbers_are_refused() {
    let mut texts = view(&Settings::default(), Vec::new()).mail_texts;
    texts.invite_subject = "Hi\r\nBcc: someone@example.com".into();
    assert!(validate(&RuntimeSettingsSection::MailTexts(texts)).is_err());
    let mut shares = view(&Settings::default(), Vec::new()).shares;
    shares.default_expiry_days = shares.max_expiry_days + 1;
    assert!(validate(&RuntimeSettingsSection::Shares(shares)).is_err());
  }
}
