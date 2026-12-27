//! Mock data for calls, administration and device security. Child module of `mock` so it can read the
//! demo users and conversations the chat part owns.

use std::collections::HashMap;

use teamcraft_proto::identity_reset_overview::{IdentityResetOverview, IdentityResetStep, OpenIdentityReset};
use teamcraft_proto::org_recovery_overview::{
  OpenRecoveryRequest, OrgRecoveryOverview, OrgRecoverySetupState, OrgRecoveryStep, RecoveryStanding,
  RenewalReason,
};
use teamcraft_proto::{
  ALL_PERMISSIONS, AdminBrandsResponse, AdminHealthResponse, AdminInstanceResponse,
  AdminMailSettingsResponse, AdminOidcSyncPreviewResponse, AdminOidcSyncResponse,
  AdminSelfJoin as AdminSelfJoinWire, AnnouncementResponse, BrandAssetSlot, ChannelModeration,
  CreateBrandRequest, DeactivationCause, GuestPolicy, HealthAlertResponse, HealthCheckId,
  HealthCheckResponse, HealthCheckStatus, HeldDeactivationResponse, HistoryPolicy, OidcSyncBrakeSettings,
  OidcSyncMode, OidcSyncOutcome, OidcSyncRunResponse, OidcSyncState, OverrideEffect, Permission,
  PermissionScheme, PermissionSchemeResponse, PlannedDeactivationResponse, PushProvider, PushProviderState,
  PushProviderStatus, RetentionPolicy, RetentionSetting, Role, RuntimeSettingsKey, RuntimeSettingsResponse,
  RuntimeSettingsSection, SchemeChange, SchemeOverride, SchemeRole, SchemeRoleResponse, SendTestMailRequest,
  SessionPolicy, SetAnnouncementRequest, SettingsTestResponse, SfuStatus, StorageStatus, TestPushOutcome,
  UnixMillis, UpdateBrandRequest, UpdateMailSettingsRequest, WorkspacePolicy,
};
use teamcraft_proto::{IdentityResetId, IdentityResetStatus};

use super::{MockBackend, dm_first, id_from_raw};
use crate::admin::{
  AdminChannel, AdminSpace, AdminUser, AuditAction, AuditEntry, AuditFilter, DeviceInfo, DevicePushStatus,
  DeviceVerification, GuestInfo, OwnerRosterStatus, OwnerSigning, Retention, RetentionOverride,
  SelfJoinOutcome, SettingsTestKind,
};
use crate::backend::{AdminBackend, CallBackend, SecurityBackend};
use crate::calls::{HuddleInfo, MediaDevice, MediaDevices, Participant};
use crate::model::{
  ConversationId, ConversationKind, DeviceId, PresenceStatus, SpaceId, TimestampMs, UserId, raw_id,
};
use crate::security::{
  ContactVerification, KeyBackupState, KeyChange, RecoveryMethod, demo_fingerprint, demo_safety_number,
};

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
const MIB: u64 = 1024 * 1024;

/// Admin-only state: policy, audit log and per-user devices. Reset on reload like the rest of the mock.
pub(super) struct OpsState {
  policy_version: u64,
  policy: WorkspacePolicy,
  scheme_changes: HashMap<Option<SpaceId>, Vec<SchemeChange>>,
  moderation: HashMap<ConversationId, ChannelModeration>,
  announcement: Option<AnnouncementResponse>,
  audit_filter: AuditFilter,
  channels: Vec<AdminChannel>,
  users: Vec<AdminUser>,
  channel_query: teamcraft_client_api::admin::AdminChannelQuery,
  user_query: teamcraft_client_api::admin::AdminUserQuery,
  /// What the console's search asked for last.
  find_text: String,
  guest_query: teamcraft_proto::ListAdminGuestsQuery,
  /// Who took over the demo guests of nobody, once handed over.
  maybe_new_sponsor: Option<UserId>,
  audit: Vec<AuditEntry>,
  next_audit_id: u64,
  recovery: OrgRecoveryOverview,
  resets: IdentityResetOverview,
  acknowledged_key_changes: Vec<ConversationId>,
  verified_contacts: Vec<UserId>,
  /// How the last test push to each of the demo user's devices went.
  push_tests: HashMap<DeviceId, TestPushOutcome>,
  settings: super::settings_data::SettingsMock,
  scim_clients: Vec<teamcraft_proto::ScimClientResponse>,
  next_scim_client_id: u64,
  revealed_scim_token: Option<(teamcraft_proto::ScimClientId, teamcraft_proto::WebhookSecretText)>,
}

/// Hits per kind the console's search shows, as the server is asked for.
const FOUND_PER_KIND: usize = 5;

impl OpsState {
  pub(super) fn new(now: TimestampMs, users: &[crate::model::User]) -> Self {
    Self {
      policy_version: 12,
      policy: default_policy(),
      scheme_changes: HashMap::new(),
      moderation: HashMap::new(),
      announcement: None,
      audit_filter: AuditFilter::default(),
      channels: demo_channels(now, &default_policy().retention),
      users: demo_admin_users(now, users),
      channel_query: Default::default(),
      user_query: Default::default(),
      find_text: String::new(),
      guest_query: Default::default(),
      maybe_new_sponsor: None,
      audit: demo_audit(now),
      next_audit_id: 1000,
      recovery: demo_recovery(now),
      resets: demo_resets(now),
      acknowledged_key_changes: Vec::new(),
      // Sam was compared in person already.
      verified_contacts: vec![id_from_raw(2)],
      push_tests: HashMap::new(),
      settings: super::settings_data::SettingsMock::new(now),
      scim_clients: vec![demo_scim_client(now)],
      next_scim_client_id: 9_101,
      revealed_scim_token: None,
    }
  }

  /// The "bridge public URL" of the instance settings, for the channel's source section.
  pub(super) fn bridge_public_url(&self) -> Option<String> {
    self.settings.runtime.integration.maybe_bridge_public_url.clone()
  }

  fn record(&mut self, now: TimestampMs, action: AuditAction, target: &str, detail: &str) {
    self.next_audit_id += 1;
    self.audit.push(AuditEntry {
      id: self.next_audit_id,
      at: now,
      actor: id_from_raw(1),
      action,
      target: target.to_owned(),
      detail: detail.to_owned(),
    });
  }
}

impl CallBackend for MockBackend {
  fn media_devices(&self) -> MediaDevices {
    let device = |id: &str, label: &str| MediaDevice {
      id: id.into(),
      label: label.into(),
    };
    MediaDevices::listed(
      vec![
        device("cam-0", "Integrated Camera"),
        device("cam-1", "External USB Camera"),
      ],
      vec![
        device("mic-0", "Built-in Microphone"),
        device("mic-1", "Headset Microphone"),
        device("mic-2", "Conference Speakerphone"),
      ],
      vec![
        device("spk-0", "Built-in Speakers"),
        device("spk-1", "Headset Earphones"),
        device("spk-2", "Conference Speakerphone"),
      ],
    )
  }

  fn call_participants(&self, conversation: ConversationId) -> Vec<Participant> {
    let state = self.state.borrow();
    let members: Vec<UserId> = state
      .conversations
      .iter()
      .find(|conv| conv.id == conversation)
      .map(|conv| conv.member_ids.clone())
      .unwrap_or_default();
    // Group calls in big channels show a handful of people, enough to exercise the grid.
    members
      .into_iter()
      .filter(|member| *member != id_from_raw::<UserId>(1))
      .take(7)
      .enumerate()
      .map(|(index, user)| Participant {
        user,
        is_muted: index % 3 == 1,
        is_camera_on: index % 4 != 2,
        has_hand_raised: index == 3,
        is_sharing_screen: index == 0 && conversation == id_from_raw::<ConversationId>(13),
        is_recording: false,
        is_left_out_of_recording: false,
      })
      .collect()
  }

  fn has_calls(&self) -> bool {
    true
  }

  fn has_simulated_calls(&self) -> bool {
    true
  }

  fn huddle(&self, conversation: ConversationId) -> Option<HuddleInfo> {
    (conversation == id_from_raw::<ConversationId>(12)).then(|| HuddleInfo {
      participants: vec![id_from_raw(2), id_from_raw(3)],
      own_devices: Default::default(),
    })
  }
}

impl MockBackend {
  /// In every space one guest with a sponsor and one whose sponsor left.
  fn demo_guests(&self) -> Vec<teamcraft_proto::AdminGuestResponse> {
    let spaces = self.admin_spaces();
    let ops = self.ops.borrow();
    let summary = |id: UserId| {
      let entry = ops.users.iter().find(|entry| entry.user.id == id)?;
      serde_json::from_value::<teamcraft_proto::UserSummary>(serde_json::json!({
        "id": id.to_string(), "display_name": entry.user.display_name, "kind": "member",
      }))
      .ok()
    };
    let guest = |number: u64, name: &str| {
      serde_json::from_value::<teamcraft_proto::UserSummary>(serde_json::json!({
        "id": number.to_string(), "display_name": name, "kind": "member",
      }))
      .ok()
    };
    spaces
      .into_iter()
      .flat_map(|space| {
        [
          (guest(9, "Riley Guest"), summary(id_from_raw(3))),
          (guest(90, "Jordan Guest"), ops.maybe_new_sponsor.and_then(summary)),
        ]
        .into_iter()
        .filter_map(move |(maybe_user, maybe_sponsor)| {
          Some(teamcraft_proto::AdminGuestResponse {
            user: maybe_user?,
            space_id: space.id,
            space_name: space.name.clone(),
            maybe_expires_at: Some(UnixMillis(self.now + 12 * DAY)),
            maybe_sponsor,
            has_signed_in: true,
          })
        })
        .collect::<Vec<_>>()
      })
      .collect()
  }
}

impl AdminBackend for MockBackend {
  fn my_role(&self) -> Role {
    Role::Admin
  }

  fn admin_channels(&self) -> Vec<AdminChannel> {
    let ops = self.ops.borrow();
    ops
      .channels
      .iter()
      .filter(|channel| ops.channel_query.matches(channel, self.now))
      .cloned()
      .collect()
  }

  fn admin_users(&self) -> Vec<AdminUser> {
    let ops = self.ops.borrow();
    ops
      .users
      .iter()
      .filter(|user| ops.user_query.matches(user))
      .cloned()
      .collect()
  }

  fn admin_known_users(&self) -> Vec<AdminUser> {
    self.ops.borrow().users.clone()
  }

  fn admin_referenced_channels(&self) -> Vec<AdminChannel> {
    self.ops.borrow().channels.clone()
  }

  fn admin_channel_query(&self) -> teamcraft_client_api::admin::AdminChannelQuery {
    self.ops.borrow().channel_query.clone()
  }

  fn admin_set_channel_query(&self, query: teamcraft_client_api::admin::AdminChannelQuery) {
    self.ops.borrow_mut().channel_query = query;
  }

  fn admin_user_query(&self) -> teamcraft_client_api::admin::AdminUserQuery {
    self.ops.borrow().user_query.clone()
  }

  fn admin_set_user_query(&self, query: teamcraft_client_api::admin::AdminUserQuery) {
    self.ops.borrow_mut().user_query = query;
  }

  fn admin_find(&self, text: String) {
    self.ops.borrow_mut().find_text = text;
  }

  fn admin_found(&self) -> teamcraft_client_api::admin::AdminFound {
    let ops = self.ops.borrow();
    let text = ops.find_text.clone();
    if text.trim().is_empty() {
      return Default::default();
    }
    let people_query = teamcraft_client_api::admin::AdminUserQuery {
      text: text.clone(),
      kind: Default::default(),
    };
    let channel_query = teamcraft_client_api::admin::AdminChannelQuery {
      text: text.clone(),
      filter: Default::default(),
    };
    teamcraft_client_api::admin::AdminFound {
      people: ops
        .users
        .iter()
        .filter(|user| people_query.matches(user))
        .take(FOUND_PER_KIND)
        .cloned()
        .collect(),
      channels: ops
        .channels
        .iter()
        .filter(|channel| channel_query.matches(channel, self.now))
        .take(FOUND_PER_KIND)
        .cloned()
        .collect(),
      text,
      is_searching: false,
    }
  }

  fn admin_guests(&self) -> teamcraft_proto::ListAdminGuestsResponse {
    let wants_unsponsored =
      self.ops.borrow().guest_query.maybe_filter == Some(teamcraft_proto::AdminGuestFilter::NoSponsor);
    let mut guests = self.demo_guests();
    guests.retain(|guest| !wants_unsponsored || guest.maybe_sponsor.is_none());
    teamcraft_proto::ListAdminGuestsResponse {
      guests,
      has_more: false,
    }
  }

  fn set_admin_guest_query(&self, query: teamcraft_proto::ListAdminGuestsQuery) {
    self.ops.borrow_mut().guest_query = query;
  }

  fn guest_sponsorships(
    &self,
    maybe_sponsor: Option<UserId>,
  ) -> Option<Result<teamcraft_proto::ListGuestSponsorshipsResponse, String>> {
    let sponsorships = self
      .admin_spaces()
      .into_iter()
      .filter_map(|space| {
        let of_space: Vec<_> = self
          .demo_guests()
          .into_iter()
          .filter(|guest| {
            guest.space_id == space.id
              && guest.maybe_sponsor.as_ref().map(|sponsor| sponsor.id) == maybe_sponsor
          })
          .collect();
        let first = of_space.first()?.clone();
        Some(teamcraft_proto::GuestSponsorshipResponse {
          space_id: space.id,
          space_name: space.name,
          maybe_sponsor: first.maybe_sponsor,
          guest_count: of_space.len() as u32,
          invitation_count: 1,
          can_hand_over: true,
        })
      })
      .collect();
    Some(Ok(teamcraft_proto::ListGuestSponsorshipsResponse {
      sponsorships,
      has_more: false,
    }))
  }

  fn sponsor_candidates(
    &self,
    _space: SpaceId,
  ) -> Option<Result<teamcraft_proto::ListSponsorCandidatesResponse, String>> {
    let candidates = self
      .ops
      .borrow()
      .users
      .iter()
      .filter(|entry| entry.is_active && entry.role != Role::Guest)
      .map(|entry| teamcraft_proto::SponsorCandidateResponse {
        user_id: entry.user.id,
        display_name: entry.user.display_name.clone(),
      })
      .collect();
    Some(Ok(teamcraft_proto::ListSponsorCandidatesResponse {
      candidates,
      has_more: false,
    }))
  }

  fn hand_over_guests(
    &self,
    handovers: Vec<(SpaceId, teamcraft_proto::HandOverGuestsRequest)>,
    maybe_deactivate: Option<UserId>,
  ) {
    if let Some((_, request)) = handovers.first() {
      let mut ops = self.ops.borrow_mut();
      ops.maybe_new_sponsor = Some(request.sponsor_user_id);
      ops.record(self.now, AuditAction::GuestSponsorChanged, "Project A", "");
    }
    if let Some(user) = maybe_deactivate {
      self.set_user_active(user, false);
    }
  }

  fn workspace_policy(&self) -> (u64, WorkspacePolicy) {
    let ops = self.ops.borrow();
    (ops.policy_version, ops.policy.clone())
  }

  /// Demo: the signed-in user is the only owner, so the console shows the "too few owners" warning.
  fn admin_owner_roster(&self) -> Option<OwnerRosterStatus> {
    Some(OwnerRosterStatus {
      owners: vec![OwnerSigning {
        user: crate::backend::ChatBackend::me(self).id,
        maybe_last_signed_at: Some(self.now - 3 * DAY),
      }],
      version: 1,
      admins: Vec::new(),
      unverifiable_owners: Vec::new(),
      maybe_expires_at: Some(self.now + 27 * DAY),
      recommended_minimum: self.ops.borrow().policy.owners.recommended_minimum,
      warning_lead_ms: 7 * DAY,
      is_signing_manual: false,
      maybe_signing_problem: None,
      is_own_account_mismatched: false,
      contradicted_accounts: Vec::new(),
    })
  }

  fn set_workspace_policy(&self, policy: WorkspacePolicy) {
    let mut ops = self.ops.borrow_mut();
    ops.policy_version += 1;
    let detail = format!("policy version {}", ops.policy_version);
    ops.policy = policy;
    // A new instance default applies at once to every channel that follows it.
    let retention = ops.policy.retention;
    for channel in &mut ops.channels {
      channel.retention = applied_retention(channel.own_retention, channel.space_retention, &retention);
    }
    ops.record(self.now, AuditAction::PolicyChanged, "security policy", &detail);
  }

  fn admin_spaces(&self) -> Vec<AdminSpace> {
    let mut spaces: Vec<(String, SpaceId)> = self
      .ops
      .borrow()
      .channels
      .iter()
      .filter_map(|c| Some((c.space_name.clone(), c.maybe_space_id?)))
      .collect();
    spaces.sort();
    spaces.dedup();
    spaces
      .into_iter()
      .filter(|(name, _)| !name.is_empty())
      .map(|(name, id)| AdminSpace {
        id,
        name,
        join_policy: teamcraft_proto::JoinPolicy::Open,
        is_archived: false,
        member_count: 0,
        guest_count: 0,
        channel_count: 0,
        created_at: 0,
      })
      .collect()
  }

  fn permission_scheme(&self, maybe_space: Option<SpaceId>) -> PermissionSchemeResponse {
    let ops = self.ops.borrow();
    let at = |scope: Option<SpaceId>| ops.scheme_changes.get(&scope).cloned().unwrap_or_default();
    let edits = |changes: &[SchemeChange]| -> Vec<(SchemeRole, Permission, bool)> {
      changes
        .iter()
        .filter_map(|change| match change.effect {
          OverrideEffect::Grant => Some((change.role.clone(), change.permission.clone(), true)),
          OverrideEffect::Revoke => Some((change.role.clone(), change.permission.clone(), false)),
          _ => None,
        })
        .collect()
    };
    let instance = PermissionScheme::default().with_changes(&edits(&at(None)));
    let own = maybe_space.map(|space| at(Some(space))).unwrap_or_default();
    let scheme = if maybe_space.is_some() {
      instance.with_changes(&edits(&own))
    } else {
      instance
    };
    let own = if maybe_space.is_some() { own } else { at(None) };
    PermissionSchemeResponse {
      roles: [
        SchemeRole::Guest,
        SchemeRole::Member,
        SchemeRole::SpaceAdmin,
        SchemeRole::ChannelAdmin,
        SchemeRole::Admin,
        SchemeRole::Owner,
      ]
      .into_iter()
      .map(|role| SchemeRoleResponse {
        granted: ALL_PERMISSIONS
          .iter()
          .filter(|permission| scheme.grants(&role, permission))
          .cloned()
          .collect(),
        overrides: own
          .iter()
          .filter(|change| change.role == role)
          .map(|change| SchemeOverride {
            permission: change.permission.clone(),
            effect: change.effect.clone(),
          })
          .collect(),
        role,
      })
      .collect(),
    }
  }

  fn change_permissions(&self, maybe_space: Option<SpaceId>, changes: Vec<SchemeChange>) {
    let mut ops = self.ops.borrow_mut();
    let list = ops.scheme_changes.entry(maybe_space).or_default();
    for change in changes {
      list.retain(|existing| !(existing.role == change.role && existing.permission == change.permission));
      if change.effect != OverrideEffect::Inherit {
        list.push(change);
      }
    }
    let target = if maybe_space.is_some() {
      "space scheme"
    } else {
      "instance scheme"
    };
    ops.record(
      self.now,
      AuditAction::PermissionsChanged,
      target,
      "permissions changed",
    );
  }

  fn channel_moderation(&self, channel: ConversationId) -> ChannelModeration {
    self
      .ops
      .borrow()
      .moderation
      .get(&channel)
      .cloned()
      .unwrap_or_default()
  }

  fn set_channel_moderation(&self, channel: ConversationId, moderation: ChannelModeration) {
    let mut ops = self.ops.borrow_mut();
    ops.moderation.insert(channel, moderation);
    let name = ops
      .channels
      .iter()
      .find(|c| c.id == channel)
      .map(|c| format!("#{}", c.name));
    ops.record(
      self.now,
      AuditAction::ModerationChanged,
      &name.unwrap_or_default(),
      "moderation changed",
    );
  }

  fn channel_member_candidates(&self, channel: ConversationId) -> Vec<UserId> {
    let _ = channel;
    self
      .ops
      .borrow()
      .users
      .iter()
      .filter(|u| u.is_active)
      .take(4)
      .map(|u| u.user.id)
      .collect()
  }

  fn assign_channel_owner(&self, channel: ConversationId, user: UserId) {
    let mut ops = self.ops.borrow_mut();
    let Some(entry) = ops.channels.iter_mut().find(|c| c.id == channel) else {
      return;
    };
    entry.maybe_owner = Some(user);
    let name = format!("#{}", entry.name);
    ops.record(self.now, AuditAction::OwnerAssigned, &name, "");
  }

  fn announcement(&self) -> Option<AnnouncementResponse> {
    self.ops.borrow().announcement.clone()
  }

  fn set_announcement(&self, announcement: SetAnnouncementRequest) {
    let mut ops = self.ops.borrow_mut();
    ops.announcement = Some(AnnouncementResponse {
      id: id_from_raw(1),
      text: announcement.text,
      level: announcement.level,
      is_dismissible: announcement.is_dismissible,
      created_at: UnixMillis(self.now),
      maybe_expires_at: announcement.maybe_expires_at,
      is_dismissed: false,
    });
    ops.record(self.now, AuditAction::AnnouncementChanged, "announcement", "set");
  }

  fn clear_announcement(&self) {
    let mut ops = self.ops.borrow_mut();
    ops.announcement = None;
    ops.record(
      self.now,
      AuditAction::AnnouncementChanged,
      "announcement",
      "cleared",
    );
  }

  fn admin_brands(&self) -> Option<AdminBrandsResponse> {
    Some(self.ops.borrow().settings.brands.clone())
  }

  fn create_brand(&self, request: CreateBrandRequest) {
    let mut ops = self.ops.borrow_mut();
    let id = request.id.clone();
    ops.settings.create_brand(request);
    ops.record(self.now, AuditAction::BrandChanged, &id, "created");
  }

  fn update_brand(&self, id: String, request: UpdateBrandRequest) {
    let mut ops = self.ops.borrow_mut();
    ops.settings.update_brand(&id, request);
    ops.record(self.now, AuditAction::BrandChanged, &id, "updated");
  }

  fn delete_brand(&self, id: String) {
    let mut ops = self.ops.borrow_mut();
    ops.settings.delete_brand(&id);
    ops.record(self.now, AuditAction::BrandChanged, &id, "deleted");
  }

  fn take_over_brand(&self, id: String) {
    let mut ops = self.ops.borrow_mut();
    ops.settings.take_over_brand(&id);
    ops.record(self.now, AuditAction::BrandChanged, &id, "taken over");
  }

  fn upload_brand_asset(&self, id: String, slot: BrandAssetSlot, _bytes: Vec<u8>, _content_type: String) {
    let mut ops = self.ops.borrow_mut();
    ops.settings.set_asset(&id, slot, true);
    ops.record(self.now, AuditAction::BrandChanged, &id, "image set");
  }

  fn delete_brand_asset(&self, id: String, slot: BrandAssetSlot) {
    let mut ops = self.ops.borrow_mut();
    ops.settings.set_asset(&id, slot, false);
    ops.record(self.now, AuditAction::BrandChanged, &id, "image removed");
  }

  fn save_brand_mail_server(&self, id: String, request: teamcraft_proto::UpdateBrandMailServerRequest) {
    let mut ops = self.ops.borrow_mut();
    ops.settings.save_brand_mail_server(&id, request);
    ops.record(
      self.now,
      AuditAction::MailSettingsChanged,
      &id,
      "own mail server updated",
    );
  }

  fn remove_brand_mail_server(&self, id: String) {
    let mut ops = self.ops.borrow_mut();
    ops.settings.remove_brand_mail_server(&id);
    ops.record(
      self.now,
      AuditAction::MailSettingsChanged,
      &id,
      "own mail server removed",
    );
  }

  fn send_brand_test_mail(&self, id: String, _request: SendTestMailRequest) {
    let mut ops = self.ops.borrow_mut();
    let now = self.now;
    ops.settings.record_brand_test_mail(&id, now);
    ops.record(now, AuditAction::MailSettingsChanged, &id, "test sent");
  }

  fn mail_settings(&self) -> Option<AdminMailSettingsResponse> {
    Some(self.ops.borrow().settings.mail.clone())
  }

  fn notetaker_settings(&self) -> Option<teamcraft_proto::AdminNotetakerResponse> {
    Some(self.ops.borrow().settings.notetaker.clone())
  }

  fn set_notetaker_key(&self, key: teamcraft_proto::SecretUpdate) {
    let mut ops = self.ops.borrow_mut();
    let now = self.now;
    let notetaker = &mut ops.settings.notetaker;
    match key {
      teamcraft_proto::SecretUpdate::Keep => {},
      teamcraft_proto::SecretUpdate::Clear => {
        notetaker.is_key_stored = false;
        notetaker.maybe_key_updated_at = None;
      },
      teamcraft_proto::SecretUpdate::Set(_) => {
        notetaker.is_key_stored = true;
        notetaker.maybe_key_updated_at = Some(teamcraft_proto::UnixMillis(now));
      },
    }
  }

  fn save_mail_settings(&self, request: UpdateMailSettingsRequest) {
    let mut ops = self.ops.borrow_mut();
    ops.settings.save_mail(request);
    ops.record(self.now, AuditAction::MailSettingsChanged, "mail", "updated");
  }

  fn reset_mail_settings(&self) {
    let mut ops = self.ops.borrow_mut();
    ops.settings.reset_mail(self.now);
    ops.record(self.now, AuditAction::MailSettingsChanged, "mail", "reset");
  }

  fn send_test_mail(&self, _request: SendTestMailRequest) {
    let mut ops = self.ops.borrow_mut();
    ops.settings.last_test = Some((
      SettingsTestKind::Mail,
      SettingsTestResponse {
        is_ok: true,
        maybe_error: None,
      },
    ));
    ops.record(self.now, AuditAction::MailSettingsChanged, "mail", "test sent");
  }

  fn last_settings_test(&self) -> Option<(SettingsTestKind, SettingsTestResponse)> {
    self.ops.borrow().settings.last_test.clone()
  }

  fn runtime_settings(&self) -> Option<RuntimeSettingsResponse> {
    Some(self.ops.borrow().settings.runtime.clone())
  }

  fn group_mappings(&self) -> Option<teamcraft_proto::GroupMappingsResponse> {
    Some(teamcraft_proto::GroupMappingsResponse {
      mappings: self.ops.borrow().settings.group_mappings.clone(),
    })
  }

  fn save_group_mappings(&self, rules: Vec<teamcraft_proto::GroupMappingRule>) {
    let mut ops = self.ops.borrow_mut();
    ops.settings.group_mappings = rules;
    ops.record(
      self.now,
      AuditAction::SettingsChanged,
      "group mappings",
      "updated",
    );
  }

  fn save_runtime_settings(&self, section: RuntimeSettingsSection) {
    let mut ops = self.ops.borrow_mut();
    let name = section.key().as_str().to_owned();
    ops.settings.save_runtime(section);
    ops.record(self.now, AuditAction::SettingsChanged, &name, "updated");
  }

  fn reset_runtime_settings(&self, key: RuntimeSettingsKey) {
    let mut ops = self.ops.borrow_mut();
    ops.settings.reset_runtime(key.clone());
    ops.record(self.now, AuditAction::SettingsChanged, key.as_str(), "reset");
  }

  fn health_status(&self) -> Option<AdminHealthResponse> {
    let check = |check, status, value| HealthCheckResponse {
      check,
      status,
      maybe_failing_since: None,
      maybe_value: value,
    };
    let hours = 3_600;
    Some(AdminHealthResponse {
      checks: vec![
        check(HealthCheckId::Database, HealthCheckStatus::Ok, None),
        check(HealthCheckId::ObjectStorage, HealthCheckStatus::Ok, Some(18)),
        check(HealthCheckId::IdentityProvider, HealthCheckStatus::Ok, None),
        check(HealthCheckId::PushGateway, HealthCheckStatus::NotConfigured, None),
        check(HealthCheckId::PushService, HealthCheckStatus::Ok, None),
        check(HealthCheckId::MediaServer, HealthCheckStatus::Ok, Some(4)),
        check(HealthCheckId::MediaUdpIpv4, HealthCheckStatus::Ok, Some(9)),
        check(
          HealthCheckId::MediaUdpIpv6,
          HealthCheckStatus::NotConfigured,
          None,
        ),
        check(HealthCheckId::CallQuality, HealthCheckStatus::Ok, Some(8)),
        check(HealthCheckId::OidcSync, HealthCheckStatus::Ok, Some(1_200)),
        check(HealthCheckId::OidcSyncBrake, HealthCheckStatus::Failing, Some(2)),
        check(HealthCheckId::Retention, HealthCheckStatus::NoData, None),
        check(
          HealthCheckId::PartitionMaintenance,
          HealthCheckStatus::Ok,
          Some(2 * hours),
        ),
        HealthCheckResponse {
          maybe_failing_since: Some(UnixMillis(self.now - 14 * 60_000)),
          ..check(HealthCheckId::Backup, HealthCheckStatus::Alert, Some(40 * hours))
        },
        check(HealthCheckId::Certificate, HealthCheckStatus::Ok, Some(52)),
        check(HealthCheckId::SecretExpiry, HealthCheckStatus::Ok, Some(140)),
        check(HealthCheckId::DiskSpace, HealthCheckStatus::Ok, Some(41)),
        check(HealthCheckId::HolidayFeed, HealthCheckStatus::NotConfigured, None),
      ],
      alerts: vec![HealthAlertResponse {
        check: HealthCheckId::Backup,
        raised_at: UnixMillis(self.now - 4 * 60_000),
        maybe_resolved_at: None,
      }],
      is_alerting_enabled: true,
      hold_secs: 600,
      started_at: UnixMillis(self.now - 26 * hours * 1000),
      maybe_checked_at: Some(UnixMillis(self.now - 12_000)),
    })
  }

  fn oidc_sync_status(&self) -> Option<AdminOidcSyncResponse> {
    let held = |id: u64, name: &str, cause| HeldDeactivationResponse {
      user_id: id_from_raw::<UserId>(id),
      display_name: name.to_owned(),
      maybe_username: Some(name.to_lowercase().replace(' ', ".")),
      cause,
      held_at: UnixMillis(self.now - 40 * 60_000),
      is_confirmed: false,
    };
    Some(AdminOidcSyncResponse {
      state: OidcSyncState::Active,
      mode: OidcSyncMode::Apply,
      interval_secs: 300,
      stale_after_intervals: 3,
      brake: OidcSyncBrakeSettings {
        max_percent: 10,
        min_allowed: 2,
      },
      maybe_last_success_at: Some(UnixMillis(self.now - 4 * 60_000)),
      maybe_last_run: Some(OidcSyncRunResponse {
        started_at: UnixMillis(self.now - 4 * 60_000 - 2_400),
        finished_at: UnixMillis(self.now - 4 * 60_000),
        duration_ms: 2_400,
        outcome: OidcSyncOutcome::Held,
        maybe_error: None,
        consecutive_failures: 0,
        deactivated: 1,
        reactivated: 0,
        role_changes: 2,
        groups_changed: 0,
        failed: 0,
        created: 3,
        deleted: 0,
      }),
      is_stale: false,
      held: vec![
        held(9001, "Jordan Lee", DeactivationCause::NoRole),
        held(9002, "Sam Taylor", DeactivationCause::NoRole),
      ],
      held_revision: 4,
      pending_removals: 3,
      unfinished_deactivations: 0,
    })
  }

  fn oidc_sync_preview(&self) -> Option<AdminOidcSyncPreviewResponse> {
    Some(AdminOidcSyncPreviewResponse {
      would_deactivate: vec![PlannedDeactivationResponse {
        user_id: id_from_raw::<UserId>(9003),
        display_name: "Morgan Reed".to_owned(),
        maybe_username: Some("morgan.reed".to_owned()),
        cause: DeactivationCause::Disabled,
      }],
      would_hold: Vec::new(),
      would_reactivate: 0,
      would_change_roles: 1,
      would_create: 2,
      active_users: 48,
      allowed: 5,
    })
  }

  fn health_alert_count(&self) -> usize {
    1
  }

  fn scim_clients(&self) -> Option<teamcraft_proto::ScimClientsResponse> {
    Some(teamcraft_proto::ScimClientsResponse {
      clients: self.ops.borrow().scim_clients.clone(),
      maybe_base_url: Some("https://chat.example.com/scim/v2".to_owned()),
    })
  }

  fn create_scim_client(&self, request: teamcraft_proto::CreateScimClientRequest) {
    let mut ops = self.ops.borrow_mut();
    ops.next_scim_client_id += 1;
    let id = id_from_raw(ops.next_scim_client_id);
    ops.scim_clients.push(teamcraft_proto::ScimClientResponse {
      id,
      name: request.name,
      identity_attribute: request.identity_attribute,
      created_at: UnixMillis(self.now),
      token_rotated_at: UnixMillis(self.now),
      maybe_last_used_at: None,
      user_count: 0,
      group_count: 0,
    });
    ops.revealed_scim_token = Some((id, demo_scim_token()));
  }

  fn rotate_scim_client_token(&self, id: teamcraft_proto::ScimClientId) {
    let mut ops = self.ops.borrow_mut();
    let now = self.now;
    if let Some(client) = ops.scim_clients.iter_mut().find(|client| client.id == id) {
      client.token_rotated_at = UnixMillis(now);
      ops.revealed_scim_token = Some((id, demo_scim_token()));
    }
  }

  fn delete_scim_client(&self, id: teamcraft_proto::ScimClientId) {
    let mut ops = self.ops.borrow_mut();
    ops.scim_clients.retain(|client| client.id != id);
    if ops
      .revealed_scim_token
      .as_ref()
      .is_some_and(|(revealed, _)| *revealed == id)
    {
      ops.revealed_scim_token = None;
    }
  }

  fn revealed_scim_token(
    &self,
  ) -> Option<(teamcraft_proto::ScimClientId, teamcraft_proto::WebhookSecretText)> {
    self.ops.borrow().revealed_scim_token.clone()
  }

  fn dismiss_scim_token(&self) {
    self.ops.borrow_mut().revealed_scim_token = None;
  }

  fn instance_status(&self) -> Option<AdminInstanceResponse> {
    Some(AdminInstanceResponse {
      sfu: SfuStatus {
        is_configured: true,
        maybe_url: Some("https://sfu.example.com:4433/call".to_owned()),
        is_reporting_enabled: true,
        has_host_controls: true,
        maybe_last_contact_at: Some(UnixMillis(self.now - 4_000)),
        active_calls: 2,
      },
      push: vec![
        push_status(PushProvider::WebPush, PushProviderState::Active, 14, self.now),
        push_status(PushProvider::Fcm, PushProviderState::Active, 9, self.now),
        push_status(PushProvider::UnifiedPush, PushProviderState::Active, 1, self.now),
        push_status(PushProvider::Apns, PushProviderState::NotConfigured, 0, self.now),
      ],
      storage: StorageStatus {
        is_configured: true,
        attachment_count: 1_842,
        attachment_bytes: 3 * 1024 * MIB + 412 * MIB,
        index_segment_bytes: 96 * MIB,
      },
      is_telephony_available: false,
    })
  }

  fn audit_filter(&self) -> AuditFilter {
    self.ops.borrow().audit_filter
  }

  fn set_audit_filter(&self, filter: AuditFilter) {
    self.ops.borrow_mut().audit_filter = filter;
  }

  fn set_channel_retention(&self, channel: ConversationId, own: RetentionOverride) {
    let mut ops = self.ops.borrow_mut();
    let policy = ops.policy.retention;
    let Some(entry) = ops.channels.iter_mut().find(|candidate| candidate.id == channel) else {
      return;
    };
    entry.own_retention = own;
    entry.retention = applied_retention(own, entry.space_retention, &policy);
    let name = entry.name.clone();
    ops.record(
      self.now,
      AuditAction::RetentionChanged,
      &format!("#{name}"),
      "retention updated",
    );
  }

  fn remove_device(&self, user: UserId, device: DeviceId) {
    let mut ops = self.ops.borrow_mut();
    let Some(entry) = ops.users.iter_mut().find(|candidate| candidate.user.id == user) else {
      return;
    };
    let Some(position) = entry.devices.iter().position(|candidate| candidate.id == device) else {
      return;
    };
    let removed = entry.devices.remove(position);
    let target = format!("{} / {}", entry.user.display_name, removed.name);
    ops.record(self.now, AuditAction::DeviceRemoved, &target, "sessions revoked");
  }

  fn set_user_active(&self, user: UserId, is_active: bool) {
    let mut ops = self.ops.borrow_mut();
    let Some(entry) = ops.users.iter_mut().find(|candidate| candidate.user.id == user) else {
      return;
    };
    entry.is_active = is_active;
    let target = entry.user.display_name.clone();
    let action = if is_active {
      AuditAction::UserReactivated
    } else {
      AuditAction::UserDeactivated
    };
    ops.record(self.now, action, &target, "");
  }

  fn can_remove_from_chats(&self) -> bool {
    true
  }

  fn remove_user_from_chats(&self, user: UserId) {
    let mut ops = self.ops.borrow_mut();
    let Some(entry) = ops
      .users
      .iter_mut()
      .find(|candidate| candidate.user.id == user && !candidate.is_active)
    else {
      return;
    };
    entry.is_in_chats = false;
    entry.devices.clear();
    entry.space_names.clear();
    entry.space_count = 0;
    let target = entry.user.display_name.clone();
    ops.record(self.now, AuditAction::UserRemovedFromChats, &target, "");
  }

  fn admin_org_recovery(&self) -> Option<OrgRecoveryOverview> {
    Some(self.ops.borrow().recovery.clone())
  }

  fn admin_org_recovery_step(&self, step: OrgRecoveryStep) {
    let mut ops = self.ops.borrow_mut();
    match step {
      OrgRecoveryStep::Refresh => {},
      OrgRecoveryStep::SetUp => {
        if let OrgRecoverySetupState::SetUp { renewal, .. } = &mut ops.recovery.setup {
          renewal.clear();
        }
      },
      OrgRecoveryStep::Approve { request, .. } => {
        for open in &mut ops.recovery.requests {
          if open.id == request {
            open.standing = RecoveryStanding::Approved;
          }
        }
      },
      OrgRecoveryStep::Deny { request } => ops.recovery.requests.retain(|open| open.id != request),
    }
  }

  fn admin_identity_resets(&self) -> IdentityResetOverview {
    self.ops.borrow().resets.clone()
  }

  fn admin_identity_reset_step(&self, step: IdentityResetStep) {
    let mut ops = self.ops.borrow_mut();
    match step {
      IdentityResetStep::Refresh => {},
      IdentityResetStep::Reset { user_id } => {
        ops.resets.open.retain(|open| open.user_id != user_id);
        let started_at = self.now;
        ops
          .resets
          .open
          .push(demo_reset(user_id, IdentityResetStatus::Waiting, started_at));
      },
      IdentityResetStep::Withdraw { user_id } | IdentityResetStep::Confirm { user_id, .. } => {
        ops.resets.open.retain(|open| open.user_id != user_id);
      },
    }
  }

  fn admin_join_channel(&self, channel: ConversationId) -> SelfJoinOutcome {
    let mut ops = self.ops.borrow_mut();
    let outcome = match ops.policy.admin_self_join {
      AdminSelfJoinWire::Visible => SelfJoinOutcome::Adding,
      AdminSelfJoinWire::OwnerApproval => SelfJoinOutcome::ApprovalRequested,
      AdminSelfJoinWire::Disabled | AdminSelfJoinWire::Unknown(_) => SelfJoinOutcome::Disabled,
    };
    if outcome == SelfJoinOutcome::Adding
      && let Some(name) = ops
        .channels
        .iter()
        .find(|c| c.id == channel)
        .map(|c| c.name.clone())
    {
      ops.record(
        self.now,
        AuditAction::AdminJoinedChannel,
        &format!("#{name}"),
        "members were notified",
      );
    }
    outcome
  }

  fn audit_log(&self) -> Vec<AuditEntry> {
    let mut log = self.ops.borrow().audit.clone();
    log.sort_by_key(|entry| std::cmp::Reverse((entry.at, entry.id)));
    log
  }
}

impl SecurityBackend for MockBackend {
  /// The admin console's devices of the demo user, with what the user's own list adds: both are
  /// verified, the phone gets pushes.
  fn my_devices(&self) -> Vec<DeviceInfo> {
    let ops = self.ops.borrow();
    let mut devices = ops
      .users
      .iter()
      .find(|entry| entry.user.id == id_from_raw::<UserId>(1))
      .map(|entry| entry.devices.clone())
      .unwrap_or_default();
    for device in &mut devices {
      device.verification = DeviceVerification::Verified;
      device.maybe_push = Some(DevicePushStatus {
        maybe_provider: device.platform.contains("iOS").then_some(PushProvider::Apns),
        maybe_last_sent_at: device.platform.contains("iOS").then_some(self.now - 20 * MINUTE),
        maybe_last_failed_at: None,
        maybe_test: ops.push_tests.get(&device.id).cloned(),
      });
    }
    devices
  }

  fn remove_my_device(&self, device: DeviceId) {
    self.remove_device(id_from_raw(1), device);
  }

  fn rename_my_device(&self, device: DeviceId, name: String) {
    let mut ops = self.ops.borrow_mut();
    let maybe_entry = ops
      .users
      .iter_mut()
      .find(|entry| entry.user.id == id_from_raw::<UserId>(1));
    if let Some(found) =
      maybe_entry.and_then(|entry| entry.devices.iter_mut().find(|known| known.id == device))
    {
      found.name = name.trim().to_owned();
    }
  }

  fn test_push_my_device(&self, device: DeviceId) {
    self
      .ops
      .borrow_mut()
      .push_tests
      .insert(device, TestPushOutcome::Sent);
  }

  fn key_backup(&self) -> Option<KeyBackupState> {
    Some(KeyBackupState {
      is_stored: true,
      has_pending_upload: false,
      recovery: vec![RecoveryMethod::RecoveryKey, RecoveryMethod::Organization],
      maybe_recovery_key_set_at: Some(self.now - 40 * DAY),
      ..KeyBackupState::default()
    })
  }

  fn key_change(&self, conversation: ConversationId) -> Option<KeyChange> {
    let ops = self.ops.borrow();
    // Robin's identity key changed after a full reset (the third demo DM).
    (conversation == id_from_raw::<ConversationId>(dm_first() + 2)
      && !ops.acknowledged_key_changes.contains(&conversation))
    .then(|| KeyChange {
      user: id_from_raw(4),
      conversation,
      old_fingerprint: "3fa9c1d27b84e05a916c2d48f07be3a5".into(),
      new_fingerprint: "b71e04c98d2a5f63e0187a4c5d9b2f16".into(),
      changed_at: self.now - 3 * HOUR,
    })
  }

  fn acknowledge_key_change(&self, shown: &KeyChange) {
    self
      .ops
      .borrow_mut()
      .acknowledged_key_changes
      .push(shown.conversation);
  }

  fn my_identity_fingerprint(&self) -> String {
    demo_fingerprint(raw_id(self.state.borrow().users[0].id))
  }

  fn contact_verification(&self, user: UserId) -> ContactVerification {
    let me = raw_id(self.state.borrow().users[0].id);
    ContactVerification {
      safety_number: demo_safety_number(me, raw_id(user)),
      is_verified: self.ops.borrow().verified_contacts.contains(&user),
      is_attested: true,
    }
  }

  fn set_contact_verified(&self, user: UserId, is_verified: bool) {
    let mut ops = self.ops.borrow_mut();
    ops.verified_contacts.retain(|known| *known != user);
    if is_verified {
      ops.verified_contacts.push(user);
    }
  }
}

/// What applies to a channel: its own setting, else its space's, else the instance default, as
/// the server works it out.
fn applied_retention(
  own: RetentionOverride,
  space: RetentionOverride,
  policy: &RetentionPolicy,
) -> Retention {
  let applied = own.or(space).or(RetentionOverride::from(policy.default));
  Retention {
    maybe_days: applied.maybe_days,
    maybe_max_messages: applied.maybe_max_messages,
    keeps_pinned: policy.keep_pinned,
  }
}

fn default_policy() -> WorkspacePolicy {
  let defaults = WorkspacePolicy::default();
  WorkspacePolicy {
    retention: RetentionPolicy {
      default: RetentionSetting {
        maybe_max_age_days: Some(365),
        maybe_max_messages: None,
      },
      ..defaults.retention
    },
    history_default: HistoryPolicy::FromJoin,
    session: SessionPolicy {
      requires_mfa: true,
      maybe_max_age_hours: Some(30 * 24),
      maybe_idle_timeout_minutes: Some(120),
    },
    guests: GuestPolicy {
      allowed_email_domains: vec!["example.com".to_owned(), "partner.example".to_owned()],
      ..GuestPolicy::default()
    },
    ..defaults
  }
}

/// Demo status: configured providers delivered a minute ago, the others never.
fn push_status(
  provider: PushProvider,
  state: PushProviderState,
  device_count: u32,
  now: i64,
) -> PushProviderStatus {
  let is_active = state == PushProviderState::Active;
  PushProviderStatus {
    provider,
    state,
    device_count,
    success_count: if is_active {
      u64::from(device_count) * 40
    } else {
      0
    },
    failure_count: 0,
    endpoint_failure_count: 0,
    maybe_last_success_at: is_active.then_some(UnixMillis(now - 60_000)),
    maybe_last_failure_at: None,
    maybe_last_error: None,
  }
}

/// The demo's spaces, by name: the console lists them in this order, from `DEMO_SPACE_BASE`.
fn demo_space_id(name: &str) -> SpaceId {
  id_from_raw(DEMO_SPACE_BASE + u64::from(name == "Project B"))
}

const DEMO_SPACE_BASE: u64 = 900;

fn demo_channels(now: TimestampMs, policy: &RetentionPolicy) -> Vec<AdminChannel> {
  // The demo's channels' own settings; the rest follows the instance default.
  let retention = |days: Option<u32>, messages: Option<u32>| RetentionOverride {
    maybe_days: days,
    maybe_max_messages: messages,
  };
  #[allow(clippy::too_many_arguments)]
  let channel = |id: u64,
                 space: &str,
                 name: &str,
                 kind: ConversationKind,
                 members: u32,
                 guests: u32,
                 owner: Option<u64>,
                 idle: i64,
                 messages: u64,
                 storage_mib: u64,
                 own_retention: RetentionOverride,
                 history: HistoryPolicy| AdminChannel {
    id: id_from_raw(id),
    maybe_space_id: Some(demo_space_id(space)),
    space_name: space.into(),
    name: name.into(),
    kind,
    member_count: members,
    guest_count: guests,
    maybe_owner: owner.map(id_from_raw),
    last_activity: now - idle,
    message_count: messages,
    storage_bytes: storage_mib * MIB,
    retention: applied_retention(own_retention, RetentionOverride::default(), policy),
    own_retention,
    space_retention: RetentionOverride::default(),
    history,
    is_archived: false,
    maybe_inactivity: None,
  };
  use ConversationKind::{Integration, Private, Public};
  let from_join = HistoryPolicy::FromJoin;
  let full = HistoryPolicy::Full;
  vec![
    channel(
      10,
      "Project A",
      "general",
      Public,
      8,
      1,
      Some(1),
      4 * MINUTE,
      6_240,
      412,
      retention(None, None),
      full.clone(),
    ),
    channel(
      11,
      "Project A",
      "announcements",
      Public,
      8,
      1,
      Some(1),
      3 * DAY,
      48,
      12,
      retention(None, None),
      full.clone(),
    ),
    channel(
      12,
      "Project A",
      "engineering",
      Public,
      7,
      0,
      Some(2),
      9 * MINUTE,
      18_730,
      1_840,
      retention(Some(365), None),
      full.clone(),
    ),
    channel(
      13,
      "Project A",
      "design",
      Public,
      5,
      1,
      Some(3),
      2 * HOUR,
      3_120,
      2_210,
      retention(Some(180), Some(20_000)),
      full.clone(),
    ),
    channel(
      14,
      "Project A",
      "leadership",
      Private,
      3,
      0,
      Some(1),
      5 * HOUR,
      1_064,
      96,
      retention(None, None),
      from_join.clone(),
    ),
    channel(
      15,
      "Project A",
      "ci-builds",
      Integration,
      8,
      0,
      Some(2),
      2 * MINUTE,
      2_400,
      38,
      retention(Some(30), None),
      from_join.clone(),
    ),
    channel(
      16,
      "Project A",
      "app-logs",
      Integration,
      8,
      0,
      Some(2),
      MINUTE,
      50_000,
      4_610,
      retention(Some(30), Some(100_000)),
      from_join.clone(),
    ),
    channel(
      40,
      "Project A",
      "hr-confidential",
      Private,
      2,
      0,
      None,
      11 * DAY,
      312,
      41,
      retention(Some(90), None),
      from_join.clone(),
    ),
    channel(
      41,
      "Project A",
      "customer-escalations",
      Private,
      6,
      2,
      Some(6),
      6 * HOUR,
      2_906,
      530,
      retention(Some(365), None),
      from_join.clone(),
    ),
    channel(
      42,
      "Project A",
      "incident-2025-03",
      Private,
      4,
      0,
      Some(2),
      140 * DAY,
      877,
      64,
      retention(None, None),
      full.clone(),
    ),
    channel(
      20,
      "Project B",
      "general",
      Public,
      6,
      0,
      Some(1),
      40 * MINUTE,
      1_422,
      150,
      retention(None, None),
      full.clone(),
    ),
    channel(
      21,
      "Project B",
      "planning",
      Public,
      5,
      0,
      Some(5),
      7 * HOUR,
      960,
      88,
      retention(Some(365), None),
      from_join.clone(),
    ),
    channel(
      43,
      "Project B",
      "budget",
      Private,
      3,
      0,
      Some(1),
      DAY,
      205,
      19,
      retention(Some(730), None),
      from_join,
    ),
  ]
}

fn demo_admin_users(now: TimestampMs, users: &[crate::model::User]) -> Vec<AdminUser> {
  let device = |id: u64, name: &str, platform: &str, seen: i64, current: bool| DeviceInfo {
    id: id_from_raw(id),
    name: name.into(),
    platform: platform.into(),
    last_seen: now - seen,
    is_current: current,
    verification: DeviceVerification::Unknown,
    maybe_push: None,
  };
  users
    .iter()
    .map(|user| {
      let n = raw_id(user.id);
      let role = match n {
        1 => Role::Admin,
        2 => Role::Owner,
        9 => Role::Guest,
        _ => Role::Member,
      };
      // Bots sign in with a token, not a device.
      let devices = match n {
        _ if user.is_bot => vec![],
        1 => vec![
          device(101, "Laptop (Linux)", "Linux desktop", 0, true),
          device(102, "Phone (iOS)", "iOS", 3 * HOUR, false),
        ],
        2 => vec![
          device(201, "Laptop (macOS)", "macOS desktop", 12 * MINUTE, false),
          device(202, "Phone (Android)", "Android", 40 * MINUTE, false),
          device(203, "Office desktop", "Linux desktop", 9 * DAY, false),
        ],
        5 => vec![],
        9 => vec![device(901, "Firefox on Windows", "Web", 2 * DAY, false)],
        _ => vec![
          device(
            n * 100 + 1,
            "Laptop",
            "macOS desktop",
            (n as i64) * 17 * MINUTE,
            false,
          ),
          device(n * 100 + 2, "Phone", "iOS", (n as i64) * 3 * HOUR, false),
        ],
      };
      let last_seen = devices
        .iter()
        .map(|d| d.last_seen)
        .max()
        .unwrap_or(now - 30 * DAY);
      let mut user = user.clone();
      if n == 5 {
        user.presence = PresenceStatus::Offline;
      }
      AdminUser {
        space_names: if n == 9 {
          vec!["Project A".into()]
        } else {
          vec!["Project A".into(), "Project B".into()]
        },
        space_count: if n == 9 { 1 } else { 2 },
        is_active: n != 8,
        is_in_chats: true,
        has_org_recovery: n != 6,
        maybe_guest: (n == 9).then(|| GuestInfo {
          sponsor: id_from_raw(3),
          expires_at: now + 12 * DAY,
        }),
        role,
        device_count: devices.len() as u32,
        devices,
        last_seen,
        user,
      }
    })
    .collect()
}

/// Recovery set up, one person asking, and a key used since: every part of the console's panel.
fn demo_recovery(now: TimestampMs) -> OrgRecoveryOverview {
  OrgRecoveryOverview {
    is_enabled: true,
    approvals_required: 2,
    admin_count: 3,
    is_owner: true,
    setup: OrgRecoverySetupState::SetUp {
      holders: vec![id_from_raw(1), id_from_raw(2)],
      is_held_here: true,
      protected_count: 7,
      renewal: vec![RenewalReason::Used],
    },
    requests: vec![OpenRecoveryRequest {
      id: id_from_raw(7001),
      user: teamcraft_proto::UserSummary {
        id: id_from_raw(5),
        maybe_username: Some("person.e".into()),
        display_name: "Person E".into(),
        kind: teamcraft_proto::UserKind::Member,
        maybe_email: None,
        maybe_organization: None,
        maybe_has_devices: None,
        is_awaiting_first_sign_in: false,
        is_deactivated: false,
        is_deleted: false,
      },
      created_at: teamcraft_proto::UnixMillis(now - 12 * MINUTE),
      expires_at: teamcraft_proto::UnixMillis(now + DAY),
      approved_by: vec![id_from_raw(2)],
      required_approvals: 2,
      standing: RecoveryStanding::CanApprove,
    }],
    people: Vec::new(),
  }
}

/// One person back with a new key: the form for their code.
fn demo_resets(now: TimestampMs) -> IdentityResetOverview {
  IdentityResetOverview {
    open: vec![demo_reset(
      id_from_raw(4),
      IdentityResetStatus::Enrolled,
      now - HOUR,
    )],
    maybe_own_code: None,
  }
}

fn demo_reset(user_id: UserId, status: IdentityResetStatus, started_at: TimestampMs) -> OpenIdentityReset {
  OpenIdentityReset {
    reset_id: IdentityResetId::from_bytes([7; 16]),
    user_id,
    status,
    started_at: teamcraft_proto::UnixMillis(started_at),
    confirmed_by: Vec::new(),
    confirmations_required: 1,
  }
}

fn demo_audit(now: TimestampMs) -> Vec<AuditEntry> {
  let rows: [(u64, AuditAction, &str, &str); 14] = [
    (
      2,
      AuditAction::PolicyChanged,
      "security policy",
      "policy version 12: admin_self_join set to visible",
    ),
    (
      1,
      AuditAction::AdminJoinedChannel,
      "#customer-escalations",
      "members were notified",
    ),
    (
      2,
      AuditAction::GuestInvited,
      "Riley Guest",
      "expires in 14 days, sponsor Jordan Lee",
    ),
    (
      1,
      AuditAction::RetentionChanged,
      "#app-logs",
      "30 days or 100,000 messages",
    ),
    (
      2,
      AuditAction::DeviceRemoved,
      "Casey Diaz / Phone",
      "reported lost",
    ),
    (
      1,
      AuditAction::OwnerAssigned,
      "#incident-2025-03",
      "new owner Sam Rivera",
    ),
    (
      2,
      AuditAction::UserDeactivated,
      "Casey Diaz",
      "disabled in the identity provider",
    ),
    (1, AuditAction::ChannelArchived, "#old-launch", ""),
    (
      2,
      AuditAction::RecoveryStarted,
      "Kim Novak",
      "approved by 2 admins",
    ),
    (
      1,
      AuditAction::PolicyChanged,
      "security policy",
      "policy version 11: session length 30 days",
    ),
    (
      2,
      AuditAction::RetentionChanged,
      "#design",
      "180 days or 20,000 messages",
    ),
    (1, AuditAction::GuestInvited, "Riley Guest", "pending first login"),
    (
      2,
      AuditAction::DeviceRemoved,
      "Kim Novak / Old laptop",
      "recovery cleanup",
    ),
    (
      1,
      AuditAction::PolicyChanged,
      "security policy",
      "policy version 10: org recovery enabled for members",
    ),
  ];
  rows
    .into_iter()
    .enumerate()
    .map(|(index, (actor, action, target, detail))| AuditEntry {
      id: index as u64 + 1,
      at: now - (index as i64 + 1) * (5 * HOUR + 17 * MINUTE),
      actor: id_from_raw(actor),
      action,
      target: target.to_owned(),
      detail: detail.to_owned(),
    })
    .collect()
}

/// The demo's SCIM client: an identity provider that made a few accounts and groups.
fn demo_scim_client(now: TimestampMs) -> teamcraft_proto::ScimClientResponse {
  teamcraft_proto::ScimClientResponse {
    id: id_from_raw(9_100),
    name: "Identity provider".to_owned(),
    identity_attribute: teamcraft_proto::ScimIdentityAttribute::ExternalId,
    created_at: UnixMillis(now - 30 * DAY),
    token_rotated_at: UnixMillis(now - 12 * DAY),
    maybe_last_used_at: Some(UnixMillis(now - 6 * MINUTE)),
    user_count: 42,
    group_count: 7,
  }
}

/// A token-shaped placeholder; the demo never accepts it anywhere.
fn demo_scim_token() -> teamcraft_proto::WebhookSecretText {
  teamcraft_proto::WebhookSecretText::new("tcscim_demo_0123456789abcdefghijklmnopqrstuv".to_owned())
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::backend::{AdminBackend, CallBackend, SecurityBackend};

  const NOW: TimestampMs = 1_792_584_000_000;

  #[test]
  fn admin_sees_private_channels_without_membership() {
    let backend = MockBackend::new(NOW);
    let channels = backend.admin_channels();
    let private: Vec<_> = channels
      .iter()
      .filter(|c| c.kind == ConversationKind::Private)
      .collect();
    assert!(private.len() >= 4);
    // Metadata of a channel the demo user is not a member of.
    assert!(crate::backend::ChatBackend::conversation(&backend, id_from_raw(40)).is_none());
    assert!(private.iter().any(|c| c.maybe_owner.is_none()));
  }

  #[test]
  fn self_join_follows_the_policy() {
    let backend = MockBackend::new(NOW);
    let channel = id_from_raw(41);
    assert_eq!(backend.admin_join_channel(channel), SelfJoinOutcome::Adding);
    let (_, mut policy) = backend.workspace_policy();
    policy.admin_self_join = AdminSelfJoinWire::Disabled;
    backend.set_workspace_policy(policy);
    assert_eq!(backend.admin_join_channel(channel), SelfJoinOutcome::Disabled);
    assert_eq!(backend.workspace_policy().0, 13);
  }

  #[test]
  fn changes_are_audited_newest_first() {
    let backend = MockBackend::new(NOW);
    let user = id_from_raw(2);
    let device = backend
      .admin_users()
      .into_iter()
      .find(|u| u.user.id == user)
      .map(|u| u.devices[0].id);
    backend.remove_device(user, device.expect("demo owner has devices"));
    let log = backend.audit_log();
    assert_eq!(log[0].action, AuditAction::DeviceRemoved);
    assert!(log.windows(2).all(|pair| pair[0].at >= pair[1].at));
  }

  #[test]
  fn key_change_can_be_acknowledged() {
    let backend = MockBackend::new(NOW);
    let conversation = id_from_raw(dm_first() + 2);
    let shown = backend.key_change(conversation).unwrap();
    backend.acknowledge_key_change(&shown);
    assert!(backend.key_change(conversation).is_none());
  }

  #[test]
  fn huddle_and_roster_exist() {
    let backend = MockBackend::new(NOW);
    assert_eq!(
      backend.huddle(id_from_raw(12)).map(|h| h.participants.len()),
      Some(2)
    );
    assert!(backend.huddle(id_from_raw(13)).is_none());
    assert!(!backend.call_participants(id_from_raw(12)).is_empty());
  }
}
