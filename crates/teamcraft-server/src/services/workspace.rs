//! The signed admin roster and workspace policy (admin.md §2.3, e2ee.md §11).
//!
//! Owners append entries signed by their devices. The server keeps the logs append-only and
//! ordered, reads out of the policy only what it must enforce (retention) and rejects what the
//! protocol reserves (compliance archive). Verifying signatures is up to the clients.

use serde_json::json;
use teamcraft_db::{AppendOutcome, NewWorkspaceLogEntry, WorkspaceLogEntry};
use teamcraft_proto::{
  AppendWorkspaceLogRequest, Base64Bytes, ComplianceArchiveMode, GatewayEvent, GuestDmStart, GuestPolicy,
  ListWorkspaceLogQuery, ListWorkspaceLogResponse, Permission, PolicyDocument, Target,
  WorkspaceLogEntryResponse, WorkspaceLogKind, WorkspacePolicy, WorkspacePolicyResponse,
};

use super::access::require;
use super::admin_join_requests;
use super::audit::{self, Target as AuditTarget};
use super::convert::unix_millis;
use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::state::AppState;

const MAX_PAYLOAD_BYTES: usize = 64 * 1024;
/// A roster carries every person's identity provider mark (issue #1378): up to a client's
/// `max_provider_marks` (8,000) of about 100 bytes each, and the owners and admins.
const MAX_ROSTER_PAYLOAD_BYTES: usize = 1024 * 1024;
const MAX_SIGNATURE_BYTES: usize = 4096;
const MAX_GUEST_EMAIL_DOMAINS: usize = 500;
const MAX_DOMAIN_CHARS: usize = 253;
/// Fewer would let one admin recover anybody alone.
const MIN_ORG_RECOVERY_ADMINS: u8 = 2;
const MAX_ORG_RECOVERY_ADMINS: u8 = 10;
pub(super) const MAX_GUEST_EXPIRY_DAYS: u32 = 3650;
const MAX_GUEST_NOTICES: usize = 5;
const MAX_GUEST_NOTICE_DAYS: u32 = 365;
const MIN_PASSWORD_CHARS_FLOOR: u32 = 8;
const MAX_PASSWORD_CHARS_CEILING: u32 = 128;
const MAX_STATUS_PRESETS: usize = 20;
const MAX_PRESET_TEXT_CHARS: usize = 100;
/// Organization backgrounds a policy may list.
pub const MAX_ORG_BACKGROUNDS: usize = 50;
const MAX_ORG_BACKGROUND_NAME_CHARS: usize = 100;
const SHA256_BYTES: usize = 32;
const MAX_RECOMMENDED_OWNERS: u8 = 10;

pub async fn append(
  state: &AppState,
  caller: &AuthenticatedUser,
  kind: WorkspaceLogKind,
  request: AppendWorkspaceLogRequest,
) -> Result<WorkspaceLogEntryResponse, ApiError> {
  require(state, caller, Permission::SignWorkspace, &Target::Instance)?;
  let max_payload_bytes = match kind {
    WorkspaceLogKind::Roster => MAX_ROSTER_PAYLOAD_BYTES,
    _ => MAX_PAYLOAD_BYTES,
  };
  if request.payload.is_empty() || request.payload.len() > max_payload_bytes {
    return Err(ApiError::InvalidRequest("payload has an invalid size".into()));
  }
  if request.signature.is_empty() || request.signature.len() > MAX_SIGNATURE_BYTES {
    return Err(ApiError::InvalidRequest("signature has an invalid size".into()));
  }
  if !state
    .database
    .is_active_device_of(caller.user.id, request.signer_device_id)
    .await?
  {
    return Err(ApiError::device_not_found());
  }
  if kind == WorkspaceLogKind::Roster {
    check_roster_payload(request.payload.as_slice())?;
    if request.expected_version == 0 {
      require_recoverable_root(state, caller).await?;
    }
  }
  let version = request.expected_version + 1;
  let mut audit_rows = Vec::new();
  let mut new_holds = Vec::new();
  let mut maybe_held_people = None;
  let mut releases_holds = false;
  let maybe_document = if kind == WorkspaceLogKind::Policy {
    let document = check_policy_payload(request.payload.as_slice(), version)?;
    check_org_backgrounds_exist(state, &document.policy.call_backgrounds).await?;
    check_notetaker_bot(state, &document.policy.notetaker).await?;
    check_recorder_bot(state, &document.policy.call_recording).await?;
    // The policy this entry follows, from the log, not this instance's cache: if another entry
    // is appended meanwhile, this append conflicts and nothing is audited.
    let previous = policy_at(state, request.expected_version).await?;
    new_holds = super::legal_hold::new_holds(&previous, &document.policy);
    maybe_held_people = Some(super::legal_hold::held_people(&document.policy));
    audit_rows = super::legal_hold::audit_rows(state, caller.user.id, &previous, &document.policy, version)?;
    releases_holds = audit_rows.iter().any(super::legal_hold::AuditRow::is_release);
    Some(document)
  } else {
    None
  };
  let audit_entries: Vec<_> = audit_rows
    .iter()
    .map(super::legal_hold::AuditRow::entry)
    .collect();

  let outcome = state
    .database
    .append_workspace_log(&NewWorkspaceLogEntry {
      kind: &kind,
      expected_version: request.expected_version,
      payload: request.payload.as_slice(),
      signature: request.signature.as_slice(),
      signer: request.signer_device_id,
      new_holds: &new_holds,
      maybe_held_people: maybe_held_people.as_deref(),
      audit: &audit_entries,
    })
    .await?;
  match outcome {
    AppendOutcome::Appended => {},
    AppendOutcome::VersionConflict { current_version } => {
      return Err(ApiError::VersionConflict { current_version });
    },
    AppendOutcome::NotExistingConversations => return Err(super::legal_hold::not_a_channel()),
    AppendOutcome::UnknownPeople => return Err(super::legal_hold::unknown_person()),
  }

  let mut is_free_busy_off = false;
  let mut are_email_reminders_off = false;
  let maybe_self_join = maybe_document.map(|document| {
    let self_join = document.policy.admin_self_join.clone();
    is_free_busy_off =
      document.policy.calendar_free_busy != teamcraft_proto::CalendarFreeBusyPolicy::Published;
    are_email_reminders_off =
      document.policy.calendar_email_reminders != teamcraft_proto::CalendarEmailReminderPolicy::Allowed;
    state.policy.set(document.policy);
    self_join
  });
  if is_free_busy_off {
    // docs/calendar.md §6.3: with free/busy off the server keeps no busy records.
    super::free_busy::forget_all(state).await?;
  }
  if are_email_reminders_off {
    // docs/calendar.md §8.2: with e-mail reminders off nothing waits to be sent.
    super::email_reminders::forget_pending(state).await?;
  }
  audit::record(
    state,
    Some(caller.user.id),
    match kind {
      WorkspaceLogKind::Roster => "roster_appended",
      _ => "policy_appended",
    },
    None::<AuditTarget<'_>>,
    &log_entry_details(&kind, version, request.payload.as_slice()),
  )
  .await?;
  state.hub.publish_all(&GatewayEvent::WorkspaceUpdate {
    kind: kind.clone(),
    version,
  });
  // Best effort after the entry is stored and announced: requests left open are moot under the
  // new policy anyway (clients hide them) and expire.
  if let Some(self_join) = maybe_self_join
    && let Err(error) = admin_join_requests::close_all_after_policy_change(state, &self_join).await
  {
    tracing::warn!(%error, "could not close the admin join requests after a policy change");
  }
  // data-export.md §4.2: withdrawals a released hold kept go now; best effort, as every retention
  // run catches up (a restart, or a failure here).
  if releases_holds && let Err(error) = super::legal_hold::apply_pending_deletions(state).await {
    tracing::warn!(%error, "could not apply the deletions a released legal hold kept");
  }

  if kind == WorkspaceLogKind::Roster {
    super::role_evidence::settle_after_roster(state, request.payload.as_slice()).await;
  }
  let entries = state.database.list_workspace_log(&kind, version - 1, 1).await?;
  entries
    .first()
    .map(entry_response)
    .ok_or_else(|| ApiError::Internal("appended entry missing".into()))
}

/// What the audit log says about a new entry. A roster an owner's app signed by itself names what
/// changed and on what evidence, so somebody can follow it (e2ee.md §3.1.3); the app's word, as the
/// server doesn't verify the signature, and every client checks the roster itself.
fn log_entry_details(kind: &WorkspaceLogKind, version: u64, payload: &[u8]) -> serde_json::Value {
  let maybe_automatic = (*kind == WorkspaceLogKind::Roster)
    .then(|| serde_json::from_slice::<serde_json::Value>(payload).ok())
    .flatten()
    .and_then(|document| document.get("automatic").cloned())
    .filter(|automatic| automatic.as_array().is_some_and(|changes| !changes.is_empty()));
  match maybe_automatic {
    Some(automatic) => json!({"version": version, "automatic": automatic}),
    None => json!({"version": version}),
  }
}

/// The genesis roster makes its signer the workspace root of trust (admin.md §2.3). Their identity
/// must be recoverable: an identity key without a key bag (an enrollment interrupted by an older
/// client) would pin a root whose owner can never sign again after losing the device.
async fn require_recoverable_root(state: &AppState, caller: &AuthenticatedUser) -> Result<(), ApiError> {
  let has_identity = state.database.get_identity_key(caller.user.id).await?.is_some();
  let has_key_bag = state.database.get_key_bag(caller.user.id).await?.is_some();
  if !has_identity || !has_key_bag {
    return Err(ApiError::Conflict(
      "the first owner needs an identity key and a key bag before signing the roster".into(),
    ));
  }
  Ok(())
}

pub async fn list(
  state: &AppState,
  _caller: &AuthenticatedUser,
  kind: WorkspaceLogKind,
  query: ListWorkspaceLogQuery,
) -> Result<ListWorkspaceLogResponse, ApiError> {
  // The logs are public to every signed-in user: clients must be able to verify them.
  let limits = &state.settings.get().limits;
  let limit = query
    .maybe_limit
    .unwrap_or(limits.default_page_size)
    .clamp(1, limits.max_page_size);
  let mut rows = state
    .database
    .list_workspace_log(&kind, query.maybe_after.unwrap_or(0), i64::from(limit))
    .await?;
  let has_more = rows.len() > limit as usize;
  rows.truncate(limit as usize);
  Ok(ListWorkspaceLogResponse {
    entries: rows.iter().map(entry_response).collect(),
    has_more,
  })
}

/// The latest policy (the default one if none was signed yet).
/// Days until a guest without an explicit expiry expires (`0`: never).
pub fn effective_guest_expiry_days(state: &AppState) -> u32 {
  state
    .policy
    .get()
    .guests
    .maybe_default_expiry_days
    .unwrap_or(state.settings.get().guests.default_expiry_days)
}

/// The guest rules of the signed policy in force.
pub fn current_guest_policy(state: &AppState) -> GuestPolicy {
  state.policy.get().guests.clone()
}

/// Whom guests may start a direct message with: the signed policy, else the server file.
pub fn effective_guest_dm_start(state: &AppState) -> GuestDmStart {
  state
    .policy
    .get()
    .guests
    .effective_dm_start(state.settings.get().policy.effective_guests_dm_start())
}

/// Shortest password of a local account.
pub fn effective_min_password_chars(state: &AppState) -> usize {
  state
    .policy
    .get()
    .passwords
    .maybe_min_chars
    .map_or(state.settings.get().local_accounts.min_password_chars, |chars| {
      chars as usize
    })
}

/// The policy of entry `version` of the log; the default one for version 0 or a missing entry (an
/// append after it conflicts anyway).
async fn policy_at(state: &AppState, version: u64) -> Result<WorkspacePolicy, ApiError> {
  if version == 0 {
    return Ok(WorkspacePolicy::default());
  }
  let entries = state
    .database
    .list_workspace_log(&WorkspaceLogKind::Policy, version - 1, 1)
    .await?;
  match entries.first().filter(|entry| entry.version == version) {
    Some(entry) => stored_policy(&entry.payload),
    None => Ok(WorkspacePolicy::default()),
  }
}

/// The policy in a stored entry's payload. The server only stores payloads it parsed on append, so
/// one it can't read again is an internal error.
pub(super) fn stored_policy(payload: &[u8]) -> Result<WorkspacePolicy, ApiError> {
  serde_json::from_slice::<PolicyDocument>(payload)
    .map(|document| document.policy)
    .map_err(|e| ApiError::Internal(format!("stored policy is unreadable: {e}")))
}

pub async fn current_policy(
  state: &AppState,
) -> Result<(u64, WorkspacePolicy, Option<WorkspaceLogEntry>), ApiError> {
  match state
    .database
    .latest_workspace_log_entry(&WorkspaceLogKind::Policy)
    .await?
  {
    Some(entry) => {
      let policy = stored_policy(&entry.payload)?;
      Ok((entry.version, policy, Some(entry)))
    },
    None => Ok((0, WorkspacePolicy::default(), None)),
  }
}

pub async fn get_policy(
  state: &AppState,
  _caller: &AuthenticatedUser,
) -> Result<WorkspacePolicyResponse, ApiError> {
  let (version, policy, entry) = current_policy(state).await?;
  Ok(WorkspacePolicyResponse {
    version,
    policy,
    maybe_entry: entry.as_ref().map(entry_response),
  })
}

/// The parts of a roster document the server looks at. Clients verify the rest (and the
/// signatures); the server only refuses what no honest client sends.
#[derive(serde::Deserialize)]
struct RosterOutline {
  members: Vec<RosterMemberOutline>,
}

#[derive(serde::Deserialize)]
struct RosterMemberOutline {
  role: RosterRoleOutline,
}

#[derive(serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum RosterRoleOutline {
  Owner,
  #[serde(other)]
  Other,
}

/// A sanity check, not a trust decision (clients refuse a roster without an owner themselves):
/// a roster nobody owns could never be changed again (admin.md §2.3).
fn check_roster_payload(payload: &[u8]) -> Result<(), ApiError> {
  let roster: RosterOutline = serde_json::from_slice(payload)
    .map_err(|e| ApiError::InvalidRequest(format!("the payload is not a roster document: {e}")))?;
  if roster
    .members
    .iter()
    .any(|member| member.role == RosterRoleOutline::Owner)
  {
    Ok(())
  } else {
    Err(ApiError::LastOwner)
  }
}

/// Parses and validates a policy document before it is appended.
fn check_policy_payload(payload: &[u8], expected_new_version: u64) -> Result<PolicyDocument, ApiError> {
  let document: PolicyDocument = serde_json::from_slice(payload)
    .map_err(|e| ApiError::InvalidRequest(format!("the payload is not a policy document: {e}")))?;
  if document.version != expected_new_version {
    return Err(ApiError::InvalidRequest(format!(
      "the document says version {}, the entry would be version {expected_new_version}",
      document.version
    )));
  }
  let policy = &document.policy;
  policy
    .compliance_archive
    .check_archive()
    .map_err(|error| ApiError::InvalidRequest(format!("compliance_archive: {error}")))?;
  // Not yet: archiving stays off until member apps add the archive to covered conversations and
  // refuse to send without it (e2ee.md §11.6, issue #2134). The archive account may be pinned.
  if policy.compliance_archive.mode != ComplianceArchiveMode::Off {
    return Err(ApiError::InvalidRequest(
      "compliance_archive: archiving can't be switched on yet".into(),
    ));
  }
  if !(MIN_ORG_RECOVERY_ADMINS..=MAX_ORG_RECOVERY_ADMINS).contains(&policy.org_recovery.admins_required) {
    return Err(ApiError::InvalidRequest(
      "org_recovery.admins_required must be between 2 and 10".into(),
    ));
  }
  if policy
    .maybe_encryption_reset
    .is_some_and(|reset| !reset.is_valid())
  {
    return Err(ApiError::InvalidRequest(format!(
      "encryption_reset.confirmations_required must be between 1 and {}",
      teamcraft_proto::MAX_RESET_CONFIRMATIONS
    )));
  }
  if matches!(policy.admin_self_join, teamcraft_proto::AdminSelfJoin::Unknown(_))
    || matches!(
      policy.link_previews.mode,
      teamcraft_proto::LinkPreviewMode::Unknown(_)
    )
    || matches!(policy.history_default, teamcraft_proto::HistoryPolicy::Unknown(_))
  {
    return Err(ApiError::InvalidRequest(
      "the policy contains values this server does not know".into(),
    ));
  }
  if matches!(
    policy.directory.display_name_format,
    teamcraft_proto::DisplayNameFormat::Unknown(_)
  ) {
    return Err(ApiError::InvalidRequest(
      "the policy contains values this server does not know".into(),
    ));
  }
  let presence = &policy.presence;
  if presence
    .maybe_away_timeout_minutes
    .is_some_and(|minutes| minutes < teamcraft_proto::MIN_AWAY_TIMEOUT_MINUTES)
    || presence.presets.len() > MAX_STATUS_PRESETS
    || presence.presets.iter().any(|preset| {
      preset.text.trim().is_empty()
        || preset.text.chars().count() > MAX_PRESET_TEXT_CHARS
        || preset
          .maybe_emoji
          .as_deref()
          .is_some_and(|emoji| emoji.chars().count() > MAX_PRESET_TEXT_CHARS)
        || preset.maybe_duration_minutes == Some(0)
    })
  {
    return Err(ApiError::InvalidRequest("invalid presence policy".into()));
  }
  if policy.session.maybe_max_age_hours == Some(0) || policy.session.maybe_idle_timeout_minutes == Some(0) {
    return Err(ApiError::InvalidRequest(
      "session limits must be positive; leave them out for no limit".into(),
    ));
  }
  check_guest_and_password_policy(policy)?;
  policy
    .notetaker
    .check()
    .map_err(|error| ApiError::InvalidRequest(format!("notetaker: {error}")))?;
  if !(1..=MAX_RECOMMENDED_OWNERS).contains(&policy.owners.recommended_minimum) {
    return Err(ApiError::InvalidRequest(format!(
      "owners.recommended_minimum must be between 1 and {MAX_RECOMMENDED_OWNERS}"
    )));
  }
  if matches!(
    policy.notifications.push_content,
    teamcraft_proto::PushContentMode::Unknown(_)
  ) {
    return Err(ApiError::InvalidRequest(
      "the policy contains values this server does not know".into(),
    ));
  }
  // e2ee.md §12: the same rules the console and every client apply to the list.
  policy
    .link_previews
    .check()
    .map_err(|error| ApiError::InvalidRequest(format!("link_previews: {error}")))?;
  let domains = &policy.guests.allowed_email_domains;
  if domains.len() > MAX_GUEST_EMAIL_DOMAINS || domains.iter().any(|domain| !is_plausible_domain(domain)) {
    return Err(ApiError::InvalidRequest(
      "guests.allowed_email_domains must be domain names".into(),
    ));
  }
  check_retention(&policy.retention)?;
  check_call_backgrounds(&policy.call_backgrounds)?;
  if !policy.inactivity.is_valid() {
    return Err(ApiError::InvalidRequest(
      "inactivity periods or limit are out of range".into(),
    ));
  }
  if !policy.scheduled_messages.is_valid() {
    return Err(ApiError::InvalidRequest(
      "scheduled_messages limits are out of range".into(),
    ));
  }
  if !policy.calendar_retention.is_valid() {
    return Err(ApiError::InvalidRequest(
      "calendar_retention.months is out of range".into(),
    ));
  }
  if !policy.is_calendar_max_reminders_valid() {
    return Err(ApiError::InvalidRequest(
      "calendar_max_reminders is out of range".into(),
    ));
  }
  policy
    .compliance_archive
    .check_holds()
    .map_err(|error| ApiError::InvalidRequest(format!("compliance_archive: {error}")))?;
  // Clients read the group from the signature anyway; this keeps owners from publishing one no app
  // understands (e2ee.md §8.3).
  if !policy.call_recording.is_valid() {
    return Err(ApiError::InvalidRequest(
      "call_recording: unknown recorders, max_minutes out of range, or recorder_bot_only without its bot"
        .into(),
    ));
  }
  Ok(document)
}

fn check_guest_and_password_policy(policy: &WorkspacePolicy) -> Result<(), ApiError> {
  let guests = &policy.guests;
  if guests
    .maybe_default_expiry_days
    .is_some_and(|days| days > MAX_GUEST_EXPIRY_DAYS)
  {
    return Err(ApiError::InvalidRequest(
      "guests.default_expiry_days is too large".into(),
    ));
  }
  if guests.maybe_expiry_notice_days.as_ref().is_some_and(|days| {
    days.len() > MAX_GUEST_NOTICES || days.iter().any(|day| !(1..=MAX_GUEST_NOTICE_DAYS).contains(day))
  }) {
    return Err(ApiError::InvalidRequest(
      "guests.expiry_notice_days must be a few days before the expiry".into(),
    ));
  }
  if guests
    .maybe_sponsor_extension_days
    .is_some_and(|days| days > MAX_GUEST_EXPIRY_DAYS)
  {
    return Err(ApiError::InvalidRequest(
      "guests.sponsor_extension_days is too large".into(),
    ));
  }
  if guests
    .maybe_deactivate_accounts_after_days
    .is_some_and(|days| !(1..=MAX_GUEST_EXPIRY_DAYS).contains(&days))
  {
    return Err(ApiError::InvalidRequest(
      "guests.deactivate_accounts_after_days is out of range".into(),
    ));
  }
  if let Some(chars) = policy.passwords.maybe_min_chars
    && !(MIN_PASSWORD_CHARS_FLOOR..=MAX_PASSWORD_CHARS_CEILING).contains(&chars)
  {
    return Err(ApiError::InvalidRequest(format!(
      "passwords.min_chars must be between {MIN_PASSWORD_CHARS_FLOOR} and {MAX_PASSWORD_CHARS_CEILING}"
    )));
  }
  Ok(())
}

/// The organization backgrounds' list is well-formed: known mode, unique ids, SHA-256 hashes,
/// names, a default from the list, and at least one picture when one is required.
fn check_call_backgrounds(backgrounds: &teamcraft_proto::CallBackgroundPolicy) -> Result<(), ApiError> {
  use teamcraft_proto::CallBackgroundMode;

  let invalid = |what: &str| Err(ApiError::InvalidRequest(format!("call_backgrounds: {what}")));
  if matches!(backgrounds.mode, CallBackgroundMode::Unknown(_)) {
    return Err(ApiError::InvalidRequest(
      "the policy contains values this server does not know".into(),
    ));
  }
  if backgrounds.images.len() > MAX_ORG_BACKGROUNDS {
    return invalid("too many pictures");
  }
  let mut ids = std::collections::HashSet::new();
  for image in &backgrounds.images {
    if !ids.insert(image.id) {
      return invalid("a picture is listed twice");
    }
    if image.sha256.len() != SHA256_BYTES || image.size_bytes == 0 {
      return invalid("each picture needs its SHA-256 and size");
    }
    let name = image.name.trim();
    if name.is_empty()
      || name.chars().count() > MAX_ORG_BACKGROUND_NAME_CHARS
      || name.chars().any(char::is_control)
    {
      return invalid("each picture needs a short name");
    }
  }
  if backgrounds.maybe_default.is_some_and(|id| !ids.contains(&id)) {
    return invalid("the default must be one of the pictures");
  }
  if backgrounds.mode == CallBackgroundMode::Required && backgrounds.images.is_empty() {
    return invalid("a required background needs at least one picture");
  }
  Ok(())
}

/// Every listed picture was uploaded completely and has the size the policy states (clients
/// check the hash; this only keeps owners from publishing pictures nobody can fetch).
async fn check_org_backgrounds_exist(
  state: &AppState,
  backgrounds: &teamcraft_proto::CallBackgroundPolicy,
) -> Result<(), ApiError> {
  for image in &backgrounds.images {
    let stored = state.database.get_org_background(image.id).await?;
    if !stored.is_some_and(|stored| stored.is_complete && stored.size_bytes == image.size_bytes) {
      return Err(ApiError::InvalidRequest(format!(
        "call_backgrounds: picture {} is not uploaded (or has another size)",
        image.id
      )));
    }
  }
  Ok(())
}

/// An enabled notetaker names an active bot account (e2ee.md §8.2). Clients trust only the
/// signature; this keeps owners from publishing a notetaker that can't fetch its key.
async fn check_notetaker_bot(
  state: &AppState,
  notetaker: &teamcraft_proto::NotetakerPolicy,
) -> Result<(), ApiError> {
  let Some(bot) = notetaker.active_bot() else {
    return Ok(());
  };
  let maybe_user = state.database.get_user(bot).await?;
  if !maybe_user.is_some_and(|user| user.kind == teamcraft_proto::UserKind::Bot && !user.is_deactivated) {
    return Err(ApiError::InvalidRequest(
      "notetaker: the account is not an active bot account".into(),
    ));
  }
  Ok(())
}

/// A named recorder bot (e2ee.md §8.3, #2273) is an active bot account. Clients trust only the
/// signature; this keeps owners from publishing a recorder that can't sign in, or a person's
/// account as the "bot".
async fn check_recorder_bot(
  state: &AppState,
  recording: &teamcraft_proto::CallRecordingPolicy,
) -> Result<(), ApiError> {
  let Some(bot) = recording.maybe_bot else {
    return Ok(());
  };
  let maybe_user = state.database.get_user(bot).await?;
  if !maybe_user.is_some_and(|user| user.kind == teamcraft_proto::UserKind::Bot && !user.is_deactivated) {
    return Err(ApiError::InvalidRequest(
      "call_recording: the recorder bot is not an active bot account".into(),
    ));
  }
  Ok(())
}

fn check_retention(retention: &teamcraft_proto::RetentionPolicy) -> Result<(), ApiError> {
  for setting in [&retention.default, &retention.limit] {
    if setting.maybe_max_age_days == Some(0) || setting.maybe_max_messages == Some(0) {
      return Err(ApiError::InvalidRequest(
        "retention values must be positive".into(),
      ));
    }
  }
  // A default beyond the limit would be invalid for every channel using it.
  let age_ok = match (
    retention.default.maybe_max_age_days,
    retention.limit.maybe_max_age_days,
  ) {
    (Some(default), Some(limit)) => default <= limit,
    (None, Some(_)) => false,
    _ => true,
  };
  let count_ok = match (
    retention.default.maybe_max_messages,
    retention.limit.maybe_max_messages,
  ) {
    (Some(default), Some(limit)) => default <= limit,
    (None, Some(_)) => false,
    _ => true,
  };
  if age_ok && count_ok {
    Ok(())
  } else {
    Err(ApiError::InvalidRequest(
      "the default retention must be within the limit".into(),
    ))
  }
}

fn is_plausible_domain(domain: &str) -> bool {
  !domain.is_empty()
    && domain.len() <= MAX_DOMAIN_CHARS
    && !domain.starts_with('.')
    && !domain.ends_with('.')
    && domain
      .bytes()
      .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
}

fn entry_response(entry: &WorkspaceLogEntry) -> WorkspaceLogEntryResponse {
  WorkspaceLogEntryResponse {
    kind: entry.kind.clone(),
    version: entry.version,
    payload: Base64Bytes::new(entry.payload.clone()),
    signature: Base64Bytes::new(entry.signature.clone()),
    maybe_signer_device_id: entry.maybe_signer,
    created_at: unix_millis(entry.created_at),
  }
}

#[cfg(test)]
mod tests {
  use teamcraft_proto::{AdminSelfJoin, RetentionSetting};

  use super::*;

  fn payload(version: u64, edit: impl FnOnce(&mut WorkspacePolicy)) -> Vec<u8> {
    let mut policy = WorkspacePolicy::default();
    edit(&mut policy);
    serde_json::to_vec(&PolicyDocument { version, policy }).unwrap()
  }

  #[test]
  fn call_background_lists_are_checked() {
    use teamcraft_proto::{Base64Bytes, CallBackgroundMode, OrgBackground};

    fn image(id: &str) -> OrgBackground {
      OrgBackground {
        id: id.parse().unwrap(),
        name: "Lobby".into(),
        sha256: Base64Bytes::new(vec![7; 32]),
        size_bytes: 1000,
      }
    }
    let valid = payload(1, |p| {
      p.call_backgrounds.mode = CallBackgroundMode::Required;
      p.call_backgrounds.images = vec![image("1"), image("2")];
      p.call_backgrounds.maybe_default = Some("2".parse().unwrap());
    });
    assert!(check_policy_payload(&valid, 1).is_ok());
    type Edit = Box<dyn FnOnce(&mut WorkspacePolicy)>;
    let failing: [Edit; 6] = [
      Box::new(|p| {
        p.call_backgrounds.mode = CallBackgroundMode::Required;
      }),
      Box::new(|p| p.call_backgrounds.images = vec![image("1"), image("1")]),
      Box::new(|p| {
        let mut short = image("1");
        short.sha256 = Base64Bytes::new(vec![1; 20]);
        p.call_backgrounds.images = vec![short];
      }),
      Box::new(|p| {
        let mut unnamed = image("1");
        unnamed.name = "  ".into();
        p.call_backgrounds.images = vec![unnamed];
      }),
      Box::new(|p| {
        p.call_backgrounds.images = vec![image("1")];
        p.call_backgrounds.maybe_default = Some("9".parse().unwrap());
      }),
      Box::new(|p| p.call_backgrounds.mode = CallBackgroundMode::Unknown("by_team".into())),
    ];
    for edit in failing {
      assert!(check_policy_payload(&payload(1, edit), 1).is_err());
    }
  }

  #[test]
  fn the_away_timeout_has_a_minimum() {
    for (minutes, is_valid) in [
      (Some(0), false),
      (Some(4), false),
      (Some(5), true),
      (Some(60), true),
      (None, true),
    ] {
      let document = payload(1, |p| p.presence.maybe_away_timeout_minutes = minutes);
      assert_eq!(
        check_policy_payload(&document, 1).is_ok(),
        is_valid,
        "{minutes:?}"
      );
    }
  }

  #[test]
  fn a_valid_document_for_the_next_version_passes() {
    assert!(check_policy_payload(&payload(3, |_| {}), 3).is_ok());
    assert!(check_policy_payload(&payload(3, |p| p.admin_self_join = AdminSelfJoin::Disabled), 3).is_ok());
  }

  #[test]
  fn guest_and_password_rules_are_checked() {
    let ok = |edit: fn(&mut WorkspacePolicy)| check_policy_payload(&payload(1, edit), 1).is_ok();
    assert!(ok(|p| {
      p.guests.allowed_email_domains = vec!["example.com".into(), "partner.example".into()];
      p.guests.maybe_default_expiry_days = Some(30);
      p.passwords.maybe_min_chars = Some(14);
    }));
    assert!(!ok(
      |p| p.guests.allowed_email_domains = vec!["not a domain".into()]
    ));
    assert!(!ok(|p| p.guests.maybe_default_expiry_days = Some(100_000)));
    assert!(ok(|p| p.guests.maybe_expiry_notice_days = Some(vec![14, 3])));
    assert!(ok(|p| p.guests.maybe_expiry_notice_days = Some(Vec::new())));
    assert!(!ok(|p| p.guests.maybe_expiry_notice_days = Some(vec![0])));
    assert!(!ok(|p| p.guests.maybe_expiry_notice_days = Some(vec![366])));
    assert!(!ok(|p| p.guests.maybe_expiry_notice_days = Some(vec![1; 6])));
    assert!(ok(|p| p.guests.maybe_sponsor_extension_days = Some(0)));
    assert!(!ok(|p| p.guests.maybe_sponsor_extension_days = Some(100_000)));
    assert!(!ok(|p| p.passwords.maybe_min_chars = Some(3)));
    assert!(!ok(|p| p.passwords.maybe_min_chars = Some(500)));
  }

  #[test]
  fn unknown_notification_defaults_are_rejected() {
    let mut value = serde_json::to_value(PolicyDocument {
      version: 1,
      policy: WorkspacePolicy::default(),
    })
    .unwrap();
    value["policy"]["notifications"]["push_content"] = serde_json::json!("everything");
    assert!(check_policy_payload(&serde_json::to_vec(&value).unwrap(), 1).is_err());
  }

  #[test]
  fn replayed_or_wrongly_numbered_documents_fail() {
    assert!(check_policy_payload(&payload(2, |_| {}), 3).is_err());
    assert!(check_policy_payload(b"not json", 1).is_err());
    assert!(check_policy_payload(b"{}", 1).is_err());
  }

  #[test]
  fn the_compliance_archive_cannot_be_switched_on() {
    let mut value = serde_json::to_value(PolicyDocument {
      version: 1,
      policy: WorkspacePolicy::default(),
    })
    .unwrap();
    value["policy"]["compliance_archive"]["mode"] = json!("on");
    assert!(check_policy_payload(&serde_json::to_vec(&value).unwrap(), 1).is_err());
  }

  #[test]
  fn org_recovery_needs_a_sane_number_of_admins() {
    // One admin alone must never recover anybody, and one share can't be split.
    assert!(check_policy_payload(&payload(1, |p| p.org_recovery.admins_required = 1), 1).is_err());
    assert!(check_policy_payload(&payload(1, |p| p.org_recovery.admins_required = 2), 1).is_ok());
    assert!(check_policy_payload(&payload(1, |p| p.org_recovery.admins_required = 11), 1).is_err());
  }

  #[test]
  fn retention_defaults_must_respect_the_limit() {
    let with = |default: RetentionSetting, limit: RetentionSetting| {
      payload(1, move |p| {
        p.retention.default = default;
        p.retention.limit = limit;
      })
    };
    let days = |n| RetentionSetting {
      maybe_max_age_days: Some(n),
      maybe_max_messages: None,
    };
    assert!(check_policy_payload(&with(days(30), days(90)), 1).is_ok());
    assert!(check_policy_payload(&with(days(120), days(90)), 1).is_err());
    assert!(
      check_policy_payload(&with(RetentionSetting::default(), days(90)), 1).is_err(),
      "unlimited exceeds a limit"
    );
    assert!(check_policy_payload(&with(days(0), RetentionSetting::default()), 1).is_err());
  }

  #[test]
  fn a_roster_without_an_owner_is_refused() {
    let roster =
      |members: serde_json::Value| serde_json::to_vec(&json!({"version": 2, "members": members})).unwrap();
    let member = |role: &str| json!({"user_id": "1", "role": role, "identity_key": "AAAA"});
    assert!(check_roster_payload(&roster(json!([member("owner"), member("admin")]))).is_ok());
    for members in [json!([]), json!([member("admin")]), json!([member("auditor")])] {
      assert!(matches!(
        check_roster_payload(&roster(members)),
        Err(ApiError::LastOwner)
      ));
    }
    assert!(matches!(
      check_roster_payload(b"not json"),
      Err(ApiError::InvalidRequest(_))
    ));
    assert!(matches!(
      check_roster_payload(b"{}"),
      Err(ApiError::InvalidRequest(_))
    ));
  }

  #[test]
  fn the_recommended_number_of_owners_is_bounded() {
    assert!(check_policy_payload(&payload(1, |p| p.owners.recommended_minimum = 1), 1).is_ok());
    assert!(check_policy_payload(&payload(1, |p| p.owners.recommended_minimum = 0), 1).is_err());
    assert!(check_policy_payload(&payload(1, |p| p.owners.recommended_minimum = 11), 1).is_err());
    let without: serde_json::Value =
      json!({"version": 1, "policy": serde_json::to_value(WorkspacePolicy::default()).unwrap()});
    let mut older = without.clone();
    older["policy"].as_object_mut().unwrap().remove("owners");
    let parsed = check_policy_payload(&serde_json::to_vec(&older).unwrap(), 1).unwrap();
    assert_eq!(
      parsed.policy.owners.recommended_minimum, 2,
      "older documents get the default"
    );
  }

  #[test]
  fn link_preview_domains_must_be_host_names_in_stored_form() {
    let with = |domain: &str| payload(1, |p| p.link_previews.domains = vec![domain.to_owned()]);
    assert!(check_policy_payload(&with("example.com"), 1).is_ok());
    assert!(check_policy_payload(&with("xn--bcher-kva.example"), 1).is_ok());
    for bad in [
      "",
      "https://example.com",
      "exa mple.com",
      ".example.com",
      "example.com.",
      "Example.com",
      "*.example.com",
      "bücher.example",
      "example.com:443",
      "user@example.com",
    ] {
      assert!(check_policy_payload(&with(bad), 1).is_err(), "{bad:?}");
    }
    let empty_allow_list = payload(1, |p| {
      p.link_previews.mode = teamcraft_proto::LinkPreviewMode::AllowList;
      p.link_previews.domains.clear();
    });
    assert!(check_policy_payload(&empty_allow_list, 1).is_err());
  }
}
