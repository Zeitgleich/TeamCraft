//! The [`ServerApi`] of the fake server. A trait impl can't span files, so the longer answers
//! live in the area files and are forwarded to from here.

use teamcraft_proto::{
  AcknowledgeSponsorshipsRequest, AddConversationMemberRequest, AddSpaceMemberRequest,
  AdminJoinRequestResponse, AppendWorkspaceLogRequest, ApproveRecoveryRequest, AttachmentDownloadResponse,
  AttachmentId, AttachmentPartUrlResponse, AttachmentResponse, BackgroundDownloadResponse, BackgroundId,
  CallJoinTokenResponse, CallProbeTicketResponse, CallStateResponse, CategoryId, CategoryResponse,
  ClaimKeyPackagesRequest, ClaimKeyPackagesResponse, ClientCompatibilityResponse,
  CompleteMultipartAttachmentRequest, ConfirmIdentityResetRequest, ConversationId,
  ConversationMemberResponse, ConversationResponse, CreateAttachmentRequest, CreateAttachmentResponse,
  CreateBackgroundUploadRequest, CreateBackgroundUploadResponse, CreateCallJoinTokenRequest,
  CreateCallProbeTicketRequest, CreateCategoryRequest, CreateChannelRequest, CreateDeviceLinkRequest,
  CreateDmRequest, CreateGroupDmRequest, CreateInstantMeetingRequest, CreateInviteRequest,
  CreateMultipartAttachmentResponse, CreateOrgBackgroundUploadRequest, CreateOrgBackgroundUploadResponse,
  CreateShareLinkRequest, CreateSpaceRequest, DeclineCallRequest, DeleteConversationRequest,
  DeleteSpaceRequest, DeviceId, DeviceLinkRequest, DeviceListResponse, DeviceResponse, ExtendGuestRequest,
  GatewayInfoResponse, GetMeResponse, IdentityKeyResponse, IdentityResetId, InviteResponse, KeyBagResponse,
  KeyPackageStatusResponse, ListAuditQuery, ListAuditResponse, ListCategoriesResponse,
  ListConversationMembersResponse, ListConversationsResponse, ListDevicesResponse,
  ListExpiringGuestsResponse, ListIdentityResetsResponse, ListMessagesQuery, ListMessagesResponse,
  ListMlsMessagesQuery, ListMlsMessagesResponse, ListRecoveryRequestsResponse, ListScheduledMessagesResponse,
  ListShareLinksResponse, ListSpaceMembersResponse, ListSpacesResponse, ListThreadsQuery,
  ListThreadsResponse, ListUserGroupRostersResponse, ListWorkspaceLogQuery, ListWorkspaceLogResponse,
  MeetingAdmittersResponse, MeetingHostsResponse, MeetingResponse, MessageId, MessageResponse,
  MlsMessageResponse, MlsStrictHintQuery, MoveCallRequest, MoveChannelRequest, NotificationSettings,
  OrgBackgroundDownloadResponse, OrgBackgroundId, OrgRecoverySharesResponse, OrgRecoveryStatusResponse,
  PersonalDataResponse, PostMlsCommitRequest, PostMlsCommitResponse, PostMlsMessageRequest,
  PresignAttachmentPartRequest, PushGatewayResponse, PushHealthResponse, PutDeviceListRequest,
  PutKeyBagRequest, PutMeetingAdmittersRequest, PutMeetingHostsRequest, PutOrgRecoverySharesRequest,
  PutRecoveryShareRequest, RecoveryMaterialResponse, RecoveryRequestId, RecoveryRequestResponse,
  RecoveryResultPayload, RegisterDeviceRequest, RegisterPushRequest, ScheduleMessageRequest,
  ScheduledMessageId, ScheduledMessageResponse, SendMessageRequest, SendScheduledMessageResponse,
  SetPresenceRequest, SetReadPositionRequest, ShareLinkResponse, SpaceDeletionPreviewResponse, SpaceId,
  SpaceMemberResponse, SpaceMembersGroupResponse, SpaceResponse, StartIdentityResetRequest,
  SyncHeadsResponse, TestPushResponse, ThreadId, UnreadResponse, UpdateCategoryRequest,
  UpdateConversationMemberRequest, UpdateConversationRequest, UpdateDeviceRequest,
  UpdateScheduledMessageRequest, UpdateSpaceRequest, UploadIdentityKeyRequest, UploadKeyPackagesRequest,
  UserEnrollmentResponse, UserId, UserSummary, WebPushKeyResponse, WorkspaceLogEntryResponse,
  WorkspaceLogKind,
};

use super::members::privacy_of;
use super::{FAKE_WEB_PUSH_KEY, FakeGateway, FakeRendezvous, FakeServerApi};
use crate::api::{ApiError, ServerApi};

impl ServerApi for FakeServerApi {
  type Gateway = FakeGateway;
  type Rendezvous = FakeRendezvous;

  async fn list_identity_resets(&self, after: u64) -> Result<ListIdentityResetsResponse, ApiError> {
    self.with(|state, _| Ok(state.list_identity_resets(after)))
  }

  async fn start_identity_reset(
    &self,
    user: UserId,
    request: &StartIdentityResetRequest,
  ) -> Result<(), ApiError> {
    self.answer_start_identity_reset(user, request).await
  }

  async fn finish_identity_reset(&self, user: UserId, reset: IdentityResetId) -> Result<(), ApiError> {
    self.with(|state, me| state.finish_identity_reset(me, user, reset))
  }

  async fn withdraw_identity_reset(&self, _user: UserId, reset: IdentityResetId) -> Result<(), ApiError> {
    self.with(|state, me| state.withdraw_identity_reset(me, reset))
  }

  async fn confirm_identity_reset(
    &self,
    _user: UserId,
    reset: IdentityResetId,
    request: &ConfirmIdentityResetRequest,
  ) -> Result<(), ApiError> {
    self.answer_confirm_identity_reset(_user, reset, request).await
  }

  async fn my_org_recovery_shares(&self) -> Result<OrgRecoverySharesResponse, ApiError> {
    self.with(|state, me| state.my_org_recovery_shares(me))
  }

  async fn org_recovery_status(&self) -> Result<OrgRecoveryStatusResponse, ApiError> {
    self.with(|state, me| state.org_recovery_status(me))
  }

  async fn put_org_recovery_shares(&self, request: &PutOrgRecoverySharesRequest) -> Result<(), ApiError> {
    self.with(|state, me| state.put_org_recovery_shares(me, request))
  }

  async fn open_recovery_requests(&self) -> Result<ListRecoveryRequestsResponse, ApiError> {
    self.with(|state, me| state.open_recovery_requests(me))
  }

  async fn approve_recovery(
    &self,
    id: RecoveryRequestId,
    request: &ApproveRecoveryRequest,
  ) -> Result<RecoveryRequestResponse, ApiError> {
    self.answer_approve_recovery(id, request).await
  }

  async fn deny_recovery(&self, id: RecoveryRequestId) -> Result<(), ApiError> {
    self.with(|state, me| state.deny_recovery(me, id))
  }

  async fn put_recovery_share(
    &self,
    id: RecoveryRequestId,
    request: &PutRecoveryShareRequest,
  ) -> Result<(), ApiError> {
    self.answer_put_recovery_share(id, request).await
  }

  async fn recovery_material(&self, id: RecoveryRequestId) -> Result<RecoveryMaterialResponse, ApiError> {
    self.with(|state, me| state.recovery_material(me, id))
  }

  async fn put_recovery_result(
    &self,
    id: RecoveryRequestId,
    request: &RecoveryResultPayload,
  ) -> Result<(), ApiError> {
    self.answer_put_recovery_result(id, request).await
  }

  async fn me(&self) -> Result<GetMeResponse, ApiError> {
    self.answer_me().await
  }

  async fn user(&self, user: UserId) -> Result<UserSummary, ApiError> {
    self.answer_user(user).await
  }

  async fn directory_people(
    &self,
    query: &teamcraft_proto::DirectoryPeopleQuery,
  ) -> Result<teamcraft_proto::DirectoryPeopleResponse, ApiError> {
    self.answer_directory_people(query).await
  }

  async fn directory_filters(
    &self,
    _query: &teamcraft_proto::DirectoryFiltersQuery,
  ) -> Result<teamcraft_proto::DirectoryFiltersResponse, ApiError> {
    self.answer_directory_filters(_query).await
  }

  async fn directory_channels(
    &self,
    _query: &teamcraft_proto::DirectoryChannelsQuery,
  ) -> Result<teamcraft_proto::DirectoryChannelsResponse, ApiError> {
    self.answer_directory_channels(_query).await
  }

  async fn directory_invitations(
    &self,
    query: &teamcraft_proto::DirectoryInvitationsQuery,
  ) -> Result<teamcraft_proto::DirectoryInvitationsResponse, ApiError> {
    self.answer_directory_invitations(query).await
  }

  async fn search_users(&self, query: &str) -> Result<teamcraft_proto::SearchUsersResponse, ApiError> {
    self.answer_search_users(query).await
  }

  async fn register_device(&self, request: &RegisterDeviceRequest) -> Result<DeviceResponse, ApiError> {
    self.answer_register_device(request).await
  }

  async fn list_user_devices(&self, user: UserId) -> Result<ListDevicesResponse, ApiError> {
    self.answer_list_user_devices(user).await
  }

  async fn update_device(
    &self,
    device: DeviceId,
    request: &UpdateDeviceRequest,
  ) -> Result<DeviceResponse, ApiError> {
    self.answer_update_device(device, request).await
  }

  async fn put_identity_key(
    &self,
    request: &UploadIdentityKeyRequest,
  ) -> Result<IdentityKeyResponse, ApiError> {
    self.answer_put_identity_key(request).await
  }

  async fn identity_key(&self, user: UserId) -> Result<Option<IdentityKeyResponse>, ApiError> {
    self.answer_identity_key(user).await
  }

  async fn enrollment(&self, user: UserId) -> Result<UserEnrollmentResponse, ApiError> {
    self.with(|state, _| {
      Ok(UserEnrollmentResponse {
        maybe_identity_key: state.identity_keys.get(&user).cloned(),
        maybe_device_list: state.device_lists.get(&user).cloned(),
      })
    })
  }

  async fn put_device_list(&self, request: &PutDeviceListRequest) -> Result<DeviceListResponse, ApiError> {
    self.answer_put_device_list(request).await
  }

  async fn revoke_device(&self, device: DeviceId) -> Result<(), ApiError> {
    self.answer_revoke_device(device).await
  }

  async fn announce_device_link(
    &self,
    request: &CreateDeviceLinkRequest,
  ) -> Result<DeviceLinkRequest, ApiError> {
    self.answer_announce_device_link(request).await
  }

  async fn device_links(&self) -> Result<Vec<DeviceLinkRequest>, ApiError> {
    self.answer_device_links().await
  }

  async fn reject_device_link(&self, request_id: &str) -> Result<(), ApiError> {
    self.answer_reject_device_link(request_id).await
  }

  async fn expiring_guests(&self) -> Result<ListExpiringGuestsResponse, ApiError> {
    self.answer_expiring_guests().await
  }

  async fn acknowledge_sponsorships(&self, request: &AcknowledgeSponsorshipsRequest) -> Result<(), ApiError> {
    self.answer_acknowledge_sponsorships(request).await
  }

  async fn extend_guest(
    &self,
    space: SpaceId,
    user: UserId,
    request: &ExtendGuestRequest,
  ) -> Result<(), ApiError> {
    self.answer_extend_guest(space, user, request).await
  }

  async fn admin_join_requests(&self) -> Result<Vec<AdminJoinRequestResponse>, ApiError> {
    self.answer_admin_join_requests().await
  }

  async fn request_admin_join(
    &self,
    conversation: ConversationId,
  ) -> Result<AdminJoinRequestResponse, ApiError> {
    self.answer_request_admin_join(conversation).await
  }

  async fn approve_admin_join(
    &self,
    conversation: ConversationId,
    user: UserId,
  ) -> Result<ConversationMemberResponse, ApiError> {
    self.answer_approve_admin_join(conversation, user).await
  }

  async fn close_admin_join(&self, conversation: ConversationId, user: UserId) -> Result<(), ApiError> {
    self.answer_close_admin_join(conversation, user).await
  }

  async fn withdraw_device_link(&self, request_id: &str) -> Result<(), ApiError> {
    self.answer_withdraw_device_link(request_id).await
  }

  async fn upload_key_packages(
    &self,
    device: DeviceId,
    request: &UploadKeyPackagesRequest,
  ) -> Result<KeyPackageStatusResponse, ApiError> {
    self.answer_upload_key_packages(device, request).await
  }

  async fn key_package_status(&self, device: DeviceId) -> Result<KeyPackageStatusResponse, ApiError> {
    self.answer_key_package_status(device).await
  }

  async fn claim_key_packages(
    &self,
    user: UserId,
    request: &ClaimKeyPackagesRequest,
  ) -> Result<ClaimKeyPackagesResponse, ApiError> {
    self.answer_claim_key_packages(user, request).await
  }

  async fn list_spaces(&self) -> Result<ListSpacesResponse, ApiError> {
    self.answer_list_spaces().await
  }

  /// Every known user is in every fake space, except the outsiders.
  async fn list_space_members(&self, space: SpaceId) -> Result<ListSpaceMembersResponse, ApiError> {
    self.with(|state, _| state.space_members_answer(space))
  }

  async fn list_custom_emoji(&self) -> Result<teamcraft_proto::ListCustomEmojiResponse, ApiError> {
    self.answer_list_custom_emoji().await
  }

  async fn create_custom_emoji(
    &self,
    request: &teamcraft_proto::CreateCustomEmojiRequest,
  ) -> Result<teamcraft_proto::CustomEmojiResponse, ApiError> {
    self.answer_create_custom_emoji(request).await
  }

  async fn rename_custom_emoji(
    &self,
    emoji: teamcraft_proto::CustomEmojiId,
    request: &teamcraft_proto::RenameCustomEmojiRequest,
  ) -> Result<teamcraft_proto::CustomEmojiResponse, ApiError> {
    self.answer_rename_custom_emoji(emoji, request).await
  }

  async fn delete_custom_emoji(&self, emoji: teamcraft_proto::CustomEmojiId) -> Result<(), ApiError> {
    self.answer_delete_custom_emoji(emoji).await
  }

  async fn download_custom_emoji(
    &self,
    emoji: teamcraft_proto::CustomEmojiId,
  ) -> Result<teamcraft_proto::CustomEmojiDownloadResponse, ApiError> {
    self.answer_download_custom_emoji(emoji).await
  }

  async fn list_sticker_packs(&self) -> Result<teamcraft_proto::ListStickerPacksResponse, ApiError> {
    self.answer_list_sticker_packs().await
  }

  async fn upload_sticker_picture(
    &self,
    request: &teamcraft_proto::UploadStickerPictureRequest,
  ) -> Result<teamcraft_proto::StickerPictureResponse, ApiError> {
    self.answer_upload_sticker_picture(request).await
  }

  async fn save_sticker_pack(
    &self,
    pack: teamcraft_proto::StickerPackKey,
    request: &teamcraft_proto::SaveStickerPackRequest,
  ) -> Result<teamcraft_proto::StickerPackResponse, ApiError> {
    self.answer_save_sticker_pack(pack, request).await
  }

  async fn delete_sticker_pack(&self, pack: teamcraft_proto::StickerPackKey) -> Result<(), ApiError> {
    self.answer_delete_sticker_pack(pack).await
  }

  async fn download_sticker_picture(
    &self,
    sha256: teamcraft_proto::CustomEmojiHash,
  ) -> Result<teamcraft_proto::StickerPictureDownloadResponse, ApiError> {
    self.answer_download_sticker_picture(sha256).await
  }

  async fn list_user_group_rosters(&self) -> Result<ListUserGroupRostersResponse, ApiError> {
    self.answer_list_user_group_rosters().await
  }

  async fn list_conversations(&self) -> Result<ListConversationsResponse, ApiError> {
    self.answer_list_conversations().await
  }

  async fn conversation(&self, conversation: ConversationId) -> Result<ConversationResponse, ApiError> {
    self.answer_conversation(conversation).await
  }

  async fn list_members(
    &self,
    conversation: ConversationId,
  ) -> Result<ListConversationMembersResponse, ApiError> {
    self.answer_list_members(conversation).await
  }

  async fn create_channel(
    &self,
    space: SpaceId,
    request: &CreateChannelRequest,
  ) -> Result<ConversationResponse, ApiError> {
    self.answer_create_channel(space, request).await
  }

  async fn ensure_space_members_group(&self, space: SpaceId) -> Result<SpaceMembersGroupResponse, ApiError> {
    self.answer_ensure_space_members_group(space).await
  }

  async fn ensure_workspace_members_group(&self) -> Result<SpaceMembersGroupResponse, ApiError> {
    self.answer_ensure_workspace_members_group().await
  }

  async fn create_workspace_calendar(
    &self,
    request: &teamcraft_proto::CreateTeamCalendarRequest,
  ) -> Result<teamcraft_proto::CalendarResponse, ApiError> {
    self.answer_create_workspace_calendar(request).await
  }

  async fn list_calendars(&self) -> Result<teamcraft_proto::ListCalendarsResponse, ApiError> {
    self.answer_list_calendars().await
  }

  async fn create_personal_calendar(
    &self,
    request: &teamcraft_proto::CreatePersonalCalendarRequest,
  ) -> Result<teamcraft_proto::CalendarResponse, ApiError> {
    self.answer_create_personal_calendar(request).await
  }

  async fn create_team_calendar(
    &self,
    space: SpaceId,
    request: &teamcraft_proto::CreateTeamCalendarRequest,
  ) -> Result<teamcraft_proto::CalendarResponse, ApiError> {
    self.answer_create_team_calendar(space, request).await
  }

  async fn update_calendar(
    &self,
    calendar: teamcraft_proto::CalendarId,
    request: &teamcraft_proto::UpdateCalendarRequest,
  ) -> Result<teamcraft_proto::CalendarResponse, ApiError> {
    self.answer_update_calendar(calendar, request).await
  }

  async fn delete_calendar(&self, calendar: teamcraft_proto::CalendarId) -> Result<(), ApiError> {
    self.answer_delete_calendar(calendar).await
  }

  async fn set_calendar_protection(
    &self,
    calendar: teamcraft_proto::CalendarId,
    request: &teamcraft_proto::SetCalendarProtectionRequest,
  ) -> Result<teamcraft_proto::CalendarResponse, ApiError> {
    self.answer_set_calendar_protection(calendar, request).await
  }

  async fn ensure_calendar_share_group(
    &self,
    calendar: teamcraft_proto::CalendarId,
  ) -> Result<teamcraft_proto::CalendarShareGroupResponse, ApiError> {
    self.with(|state, me| state.ensure_calendar_share_group(calendar, me))
  }

  async fn set_calendar_share(
    &self,
    calendar: teamcraft_proto::CalendarId,
    user: UserId,
    request: &teamcraft_proto::SetCalendarShareRequest,
  ) -> Result<teamcraft_proto::CalendarResponse, ApiError> {
    self.with(|state, me| state.set_calendar_share(calendar, user, request, me))
  }

  async fn remove_calendar_share(
    &self,
    calendar: teamcraft_proto::CalendarId,
    user: UserId,
  ) -> Result<(), ApiError> {
    self.with(|state, me| state.remove_calendar_share(calendar, user, me))
  }

  async fn set_calendar_team_share(
    &self,
    calendar: teamcraft_proto::CalendarId,
    request: &teamcraft_proto::SetCalendarTeamShareRequest,
  ) -> Result<teamcraft_proto::CalendarResponse, ApiError> {
    self.with(|state, me| state.set_calendar_team_share(calendar, &request.level, me))
  }

  async fn end_calendar_team_share(&self, calendar: teamcraft_proto::CalendarId) -> Result<(), ApiError> {
    self.with(|state, me| state.end_calendar_team_share(calendar, me))
  }

  async fn put_calendar_object(
    &self,
    calendar: teamcraft_proto::CalendarId,
    event: teamcraft_proto::CalendarEventId,
    request: &teamcraft_proto::PutCalendarObjectRequest,
  ) -> Result<teamcraft_proto::CalendarObjectWriteResponse, ApiError> {
    self.answer_put_calendar_object(calendar, event, request).await
  }

  async fn delete_calendar_object(
    &self,
    calendar: teamcraft_proto::CalendarId,
    event: teamcraft_proto::CalendarEventId,
    request: &teamcraft_proto::DeleteCalendarObjectRequest,
  ) -> Result<teamcraft_proto::CalendarObjectWriteResponse, ApiError> {
    self.answer_delete_calendar_object(calendar, event, request).await
  }

  async fn list_calendar_objects(
    &self,
    calendar: teamcraft_proto::CalendarId,
    query: &teamcraft_proto::ListCalendarObjectsQuery,
  ) -> Result<teamcraft_proto::ListCalendarObjectsResponse, ApiError> {
    self.answer_list_calendar_objects(calendar, query).await
  }

  async fn calendar_changes(
    &self,
    calendar: teamcraft_proto::CalendarId,
    query: &teamcraft_proto::CalendarChangesQuery,
  ) -> Result<teamcraft_proto::CalendarChangesResponse, ApiError> {
    self.answer_calendar_changes(calendar, query).await
  }

  async fn list_busy_records(&self) -> Result<teamcraft_proto::ListBusyRecordsResponse, ApiError> {
    self.answer_list_busy_records().await
  }

  async fn put_busy_records(
    &self,
    source: &teamcraft_proto::BusySourceKey,
    request: &teamcraft_proto::PutBusyRecordsRequest,
  ) -> Result<(), ApiError> {
    self.answer_put_busy_records(source, request).await
  }

  async fn email_reminder_availability(
    &self,
  ) -> Result<teamcraft_proto::EmailReminderAvailabilityResponse, ApiError> {
    self.answer_email_reminder_availability().await
  }

  async fn put_email_reminders(
    &self,
    calendar: teamcraft_proto::CalendarId,
    event: teamcraft_proto::CalendarEventId,
    request: &teamcraft_proto::PutEmailRemindersRequest,
  ) -> Result<teamcraft_proto::PutEmailRemindersResponse, ApiError> {
    self.answer_put_email_reminders(calendar, event, request).await
  }

  async fn free_busy(
    &self,
    query: &teamcraft_proto::FreeBusyQuery,
  ) -> Result<teamcraft_proto::FreeBusyResponse, ApiError> {
    self.answer_free_busy(query).await
  }

  async fn create_dm(&self, request: &CreateDmRequest) -> Result<ConversationResponse, ApiError> {
    self.answer_create_dm(request).await
  }

  async fn create_group_dm(&self, request: &CreateGroupDmRequest) -> Result<ConversationResponse, ApiError> {
    self.answer_create_group_dm(request).await
  }

  async fn add_member(
    &self,
    conversation: ConversationId,
    request: &AddConversationMemberRequest,
  ) -> Result<ConversationMemberResponse, ApiError> {
    self.answer_add_member(conversation, request).await
  }

  async fn admin_channels_of(&self, user: UserId) -> Result<Vec<ConversationId>, ApiError> {
    self.answer_admin_channels_of(user).await
  }

  async fn admin_remove_leaver_from_chats(&self, user: UserId) -> Result<(), ApiError> {
    self.answer_admin_remove_leaver_from_chats(user).await
  }

  async fn admin_list_leavers(
    &self,
    query: &teamcraft_proto::ListLeaversQuery,
  ) -> Result<teamcraft_proto::ListLeaversResponse, ApiError> {
    self.answer_admin_list_leavers(query).await
  }

  async fn admin_claim_leaver(
    &self,
    user: UserId,
    request: &teamcraft_proto::ClaimLeaverRequest,
  ) -> Result<(), ApiError> {
    self.answer_admin_claim_leaver(user, request).await
  }

  async fn admin_remove_from_chats(&self, user: UserId) -> Result<(), ApiError> {
    self.answer_admin_remove_from_chats(user).await
  }

  async fn admin_delete_user(&self, user: UserId) -> Result<(), ApiError> {
    self.answer_admin_delete_user(user).await
  }

  async fn admin_assign_channel_owner(
    &self,
    conversation: ConversationId,
    user: UserId,
  ) -> Result<(), ApiError> {
    self.answer_admin_assign_channel_owner(conversation, user).await
  }

  async fn check_member_removal(&self, conversation: ConversationId, user: UserId) -> Result<(), ApiError> {
    self.answer_check_member_removal(conversation, user).await
  }

  async fn remove_member(&self, conversation: ConversationId, user: UserId) -> Result<(), ApiError> {
    self.answer_remove_member(conversation, user).await
  }

  async fn check_leave(
    &self,
    conversation: ConversationId,
    _me: UserId,
    deletes_if_last: bool,
  ) -> Result<(), ApiError> {
    self.answer_check_leave(conversation, _me, deletes_if_last).await
  }

  async fn leave_conversation(
    &self,
    conversation: ConversationId,
    _me: UserId,
    deletes_if_last: bool,
  ) -> Result<(), ApiError> {
    self
      .answer_leave_conversation(conversation, _me, deletes_if_last)
      .await
  }

  async fn delete_space(&self, space: SpaceId, request: &DeleteSpaceRequest) -> Result<(), ApiError> {
    self.answer_delete_space(space, request).await
  }

  async fn space_deletion_preview(&self, space: SpaceId) -> Result<SpaceDeletionPreviewResponse, ApiError> {
    self.answer_space_deletion_preview(space).await
  }

  async fn delete_conversation(
    &self,
    conversation: ConversationId,
    request: &DeleteConversationRequest,
  ) -> Result<(), ApiError> {
    self.answer_delete_conversation(conversation, request).await
  }

  async fn update_member(
    &self,
    conversation: ConversationId,
    user: UserId,
    request: &UpdateConversationMemberRequest,
  ) -> Result<(), ApiError> {
    self.answer_update_member(conversation, user, request).await
  }

  async fn set_read_position(
    &self,
    conversation: ConversationId,
    request: &SetReadPositionRequest,
  ) -> Result<(), ApiError> {
    self.answer_set_read_position(conversation, request).await
  }

  async fn mark_reactions_seen(
    &self,
    conversation: ConversationId,
    request: &teamcraft_proto::MarkReactionsSeenRequest,
  ) -> Result<(), ApiError> {
    self.answer_mark_reactions_seen(conversation, request).await
  }

  async fn set_thread_read(
    &self,
    conversation: ConversationId,
    thread: ThreadId,
    request: &teamcraft_proto::SetThreadReadRequest,
  ) -> Result<(), ApiError> {
    self.answer_set_thread_read(conversation, thread, request).await
  }

  async fn set_presence(&self, _request: &SetPresenceRequest) -> Result<(), ApiError> {
    self.with(|_, _| Ok(()))
  }

  async fn set_custom_status(
    &self,
    request: &teamcraft_proto::SetCustomStatusRequest,
  ) -> Result<(), ApiError> {
    self.answer_set_custom_status(request).await
  }

  async fn clear_custom_status(&self) -> Result<(), ApiError> {
    self.answer_clear_custom_status().await
  }

  async fn list_presence(&self, users: &[UserId]) -> Result<teamcraft_proto::ListPresenceResponse, ApiError> {
    self.answer_list_presence(users).await
  }

  async fn get_privacy(&self) -> Result<teamcraft_proto::PrivacyResponse, ApiError> {
    self.with(|state, me| Ok(privacy_of(state, me)))
  }

  async fn put_privacy(
    &self,
    request: &teamcraft_proto::UpdatePrivacyRequest,
  ) -> Result<teamcraft_proto::PrivacyResponse, ApiError> {
    self.answer_put_privacy(request).await
  }

  async fn list_call_history(
    &self,
    query: &teamcraft_proto::ListCallHistoryQuery,
  ) -> Result<teamcraft_proto::ListCallHistoryResponse, ApiError> {
    self.answer_list_call_history(query).await
  }

  async fn create_call_probe_ticket(
    &self,
    _request: &CreateCallProbeTicketRequest,
  ) -> Result<CallProbeTicketResponse, ApiError> {
    self.answer_create_call_probe_ticket(_request).await
  }

  async fn create_call_join_token(
    &self,
    conversation: ConversationId,
    request: &CreateCallJoinTokenRequest,
  ) -> Result<CallJoinTokenResponse, ApiError> {
    self.answer_create_call_join_token(conversation, request).await
  }

  async fn running_call(&self, conversation: ConversationId) -> Result<Option<CallStateResponse>, ApiError> {
    self.answer_running_call(conversation).await
  }

  async fn running_calls(&self) -> Result<Option<Vec<CallStateResponse>>, ApiError> {
    self.answer_running_calls().await
  }

  async fn create_instant_meeting(
    &self,
    request: &CreateInstantMeetingRequest,
  ) -> Result<MeetingResponse, ApiError> {
    self.answer_create_instant_meeting(request).await
  }

  async fn cancel_meeting(&self, meeting: teamcraft_proto::MeetingId) -> Result<(), ApiError> {
    self.answer_cancel_meeting(meeting).await
  }

  async fn list_meetings(
    &self,
    _query: &teamcraft_proto::ListMeetingsQuery,
  ) -> Result<teamcraft_proto::ListMeetingsResponse, ApiError> {
    self.answer_list_meetings(_query).await
  }

  async fn set_meeting_rsvp(
    &self,
    meeting: teamcraft_proto::MeetingId,
    status: teamcraft_proto::RsvpStatus,
  ) -> Result<(), ApiError> {
    self.answer_set_meeting_rsvp(meeting, status).await
  }

  async fn put_meeting_admitters(
    &self,
    conversation: ConversationId,
    request: &PutMeetingAdmittersRequest,
  ) -> Result<(), ApiError> {
    self.answer_put_meeting_admitters(conversation, request).await
  }

  async fn meeting_admitters(
    &self,
    conversation: ConversationId,
  ) -> Result<MeetingAdmittersResponse, ApiError> {
    self.answer_meeting_admitters(conversation).await
  }

  async fn put_meeting_hosts(
    &self,
    conversation: ConversationId,
    request: &PutMeetingHostsRequest,
  ) -> Result<(), ApiError> {
    self.answer_put_meeting_hosts(conversation, request).await
  }

  async fn meeting_hosts(&self, conversation: ConversationId) -> Result<MeetingHostsResponse, ApiError> {
    self.answer_meeting_hosts(conversation).await
  }

  async fn decline_call(
    &self,
    conversation: ConversationId,
    _request: &DeclineCallRequest,
  ) -> Result<(), ApiError> {
    self.answer_decline_call(conversation, _request).await
  }

  async fn move_call(&self, conversation: ConversationId, request: &MoveCallRequest) -> Result<(), ApiError> {
    self.answer_move_call(conversation, request).await
  }

  async fn provision_users(
    &self,
    request: &teamcraft_proto::ProvisionUsersRequest,
  ) -> Result<teamcraft_proto::ProvisionUsersResponse, ApiError> {
    self.answer_provision_users(request).await
  }

  async fn import_dm(
    &self,
    request: &teamcraft_proto::ImportDmRequest,
  ) -> Result<ConversationResponse, ApiError> {
    self.answer_import_dm(request).await
  }

  async fn import_messages(
    &self,
    conversation: ConversationId,
    request: &teamcraft_proto::ImportMessagesRequest,
  ) -> Result<teamcraft_proto::ImportMessagesResponse, ApiError> {
    self.answer_import_messages(conversation, request).await
  }

  async fn set_import_member_state(
    &self,
    conversation: ConversationId,
    user: UserId,
    request: &teamcraft_proto::ImportMemberStateRequest,
  ) -> Result<(), ApiError> {
    self
      .answer_set_import_member_state(conversation, user, request)
      .await
  }

  async fn finish_import(&self, conversation: ConversationId) -> Result<(), ApiError> {
    self.answer_finish_import(conversation).await
  }

  async fn admin_space_names(&self) -> Result<Vec<(SpaceId, String)>, ApiError> {
    self.answer_admin_space_names().await
  }

  async fn admin_channel_names(
    &self,
    space: SpaceId,
  ) -> Result<Vec<(ConversationId, Option<String>)>, ApiError> {
    self.answer_admin_channel_names(space).await
  }

  async fn admin_find_user(&self, username: &str) -> Result<Option<UserId>, ApiError> {
    self.answer_admin_find_user(username).await
  }

  async fn send_message(
    &self,
    conversation: ConversationId,
    request: &SendMessageRequest,
  ) -> Result<MessageResponse, ApiError> {
    self.answer_send_message(conversation, request).await
  }

  async fn list_messages(
    &self,
    conversation: ConversationId,
    query: &ListMessagesQuery,
  ) -> Result<ListMessagesResponse, ApiError> {
    self.answer_list_messages(conversation, query).await
  }

  async fn post_mls_commit(
    &self,
    conversation: ConversationId,
    request: &PostMlsCommitRequest,
  ) -> Result<PostMlsCommitResponse, ApiError> {
    self.answer_post_mls_commit(conversation, request).await
  }

  async fn rewind_mls(
    &self,
    conversation: ConversationId,
    request: &PostMlsCommitRequest,
  ) -> Result<PostMlsCommitResponse, ApiError> {
    self.answer_rewind_mls(conversation, request).await
  }

  async fn post_mls_message(
    &self,
    conversation: ConversationId,
    request: &PostMlsMessageRequest,
  ) -> Result<MlsMessageResponse, ApiError> {
    self.answer_post_mls_message(conversation, request).await
  }

  async fn list_mls_messages(
    &self,
    conversation: ConversationId,
    query: &ListMlsMessagesQuery,
  ) -> Result<ListMlsMessagesResponse, ApiError> {
    self.answer_list_mls_messages(conversation, query).await
  }

  async fn mls_strict_hint(
    &self,
    conversation: ConversationId,
    query: &MlsStrictHintQuery,
  ) -> Result<teamcraft_proto::MlsStrictHintResponse, ApiError> {
    self.answer_mls_strict_hint(conversation, query).await
  }

  async fn mls_group_info(
    &self,
    conversation: ConversationId,
  ) -> Result<teamcraft_proto::MlsGroupInfoResponse, ApiError> {
    self.answer_mls_group_info(conversation).await
  }

  async fn put_mls_group_info(
    &self,
    conversation: ConversationId,
    request: &teamcraft_proto::PutMlsGroupInfoRequest,
  ) -> Result<(), ApiError> {
    self.answer_put_mls_group_info(conversation, request).await
  }

  async fn list_welcomes(
    &self,
    device: DeviceId,
    query: &ListMlsMessagesQuery,
  ) -> Result<ListMlsMessagesResponse, ApiError> {
    self.answer_list_welcomes(device, query).await
  }

  async fn put_key_bag(&self, request: &PutKeyBagRequest) -> Result<KeyBagResponse, ApiError> {
    self.answer_put_key_bag(request).await
  }

  async fn join_space(&self, space: SpaceId) -> Result<SpaceResponse, ApiError> {
    self.answer_join_space(space).await
  }

  async fn add_space_member(
    &self,
    space: SpaceId,
    request: &AddSpaceMemberRequest,
  ) -> Result<SpaceMemberResponse, ApiError> {
    self.answer_add_space_member(space, request).await
  }

  async fn join_conversation(&self, conversation: ConversationId) -> Result<(), ApiError> {
    self.answer_join_conversation(conversation).await
  }

  async fn update_conversation(
    &self,
    conversation: ConversationId,
    request: &UpdateConversationRequest,
  ) -> Result<ConversationResponse, ApiError> {
    self.answer_update_conversation(conversation, request).await
  }

  async fn snooze_inactivity(
    &self,
    conversation: ConversationId,
    request: &teamcraft_proto::SnoozeInactivityRequest,
  ) -> Result<teamcraft_proto::ChannelInactivityStatus, ApiError> {
    self.answer_snooze_inactivity(conversation, request).await
  }

  async fn move_conversation(
    &self,
    conversation: ConversationId,
    request: &MoveChannelRequest,
  ) -> Result<ConversationResponse, ApiError> {
    self.answer_move_conversation(conversation, request).await
  }

  async fn list_joinable(&self, space: SpaceId) -> Result<ListConversationsResponse, ApiError> {
    self.answer_list_joinable(space).await
  }

  async fn create_space(&self, request: &CreateSpaceRequest) -> Result<SpaceResponse, ApiError> {
    self.answer_create_space(request).await
  }

  async fn update_space(
    &self,
    space: SpaceId,
    request: &UpdateSpaceRequest,
  ) -> Result<SpaceResponse, ApiError> {
    self.answer_update_space(space, request).await
  }

  async fn list_categories(&self, space: SpaceId) -> Result<ListCategoriesResponse, ApiError> {
    self.answer_list_categories(space).await
  }

  async fn create_category(
    &self,
    space: SpaceId,
    request: &CreateCategoryRequest,
  ) -> Result<CategoryResponse, ApiError> {
    self.answer_create_category(space, request).await
  }

  async fn update_category(
    &self,
    space: SpaceId,
    category: CategoryId,
    request: &UpdateCategoryRequest,
  ) -> Result<CategoryResponse, ApiError> {
    self.answer_update_category(space, category, request).await
  }

  async fn delete_category(&self, space: SpaceId, category: CategoryId) -> Result<(), ApiError> {
    self.answer_delete_category(space, category).await
  }

  async fn create_invite(
    &self,
    space: SpaceId,
    request: &CreateInviteRequest,
  ) -> Result<InviteResponse, ApiError> {
    self.answer_create_invite(space, request).await
  }

  async fn list_invites(&self, space: SpaceId) -> Result<teamcraft_proto::ListInvitesResponse, ApiError> {
    self.answer_list_invites(space).await
  }

  async fn resend_invite(&self, space: SpaceId, invite: teamcraft_proto::InviteId) -> Result<(), ApiError> {
    self.answer_resend_invite(space, invite).await
  }

  async fn delete_invite(&self, space: SpaceId, invite: teamcraft_proto::InviteId) -> Result<(), ApiError> {
    self.answer_delete_invite(space, invite).await
  }

  async fn update_space_member(
    &self,
    space: SpaceId,
    user: UserId,
    request: &teamcraft_proto::UpdateSpaceMemberRequest,
  ) -> Result<SpaceMemberResponse, ApiError> {
    self.answer_update_space_member(space, user, request).await
  }

  async fn remove_space_member(&self, space: SpaceId, user: UserId) -> Result<(), ApiError> {
    self.answer_remove_space_member(space, user).await
  }

  async fn set_message_pinned(
    &self,
    conversation: ConversationId,
    message: MessageId,
    is_pinned: bool,
  ) -> Result<(), ApiError> {
    self
      .answer_set_message_pinned(conversation, message, is_pinned)
      .await
  }

  async fn open_ballot_box(
    &self,
    conversation: ConversationId,
    message: MessageId,
    request: &teamcraft_proto::OpenBallotBoxRequest,
  ) -> Result<(), ApiError> {
    self.answer_open_ballot_box(conversation, message, request).await
  }

  async fn ballot_box(
    &self,
    conversation: ConversationId,
    message: MessageId,
  ) -> Result<teamcraft_proto::BallotBoxResponse, ApiError> {
    self.answer_ballot_box(conversation, message).await
  }

  async fn set_ballot(
    &self,
    conversation: ConversationId,
    message: MessageId,
    maybe_request: Option<&teamcraft_proto::CastBallotRequest>,
  ) -> Result<teamcraft_proto::BallotBoxResponse, ApiError> {
    self.answer_set_ballot(conversation, message, maybe_request).await
  }

  async fn close_ballot_box(
    &self,
    conversation: ConversationId,
    message: MessageId,
  ) -> Result<teamcraft_proto::BallotBoxResponse, ApiError> {
    self.answer_close_ballot_box(conversation, message).await
  }

  async fn acknowledge_message(
    &self,
    conversation: ConversationId,
    message: MessageId,
  ) -> Result<(), ApiError> {
    self.answer_acknowledge_message(conversation, message).await
  }

  async fn list_threads(&self, query: &ListThreadsQuery) -> Result<ListThreadsResponse, ApiError> {
    self.answer_list_threads(query).await
  }

  async fn sync_heads(&self) -> Result<SyncHeadsResponse, ApiError> {
    self.answer_sync_heads().await
  }

  async fn unread(&self) -> Result<UnreadResponse, ApiError> {
    self.answer_unread().await
  }

  async fn read_receipts(
    &self,
    conversation: ConversationId,
  ) -> Result<teamcraft_proto::ReadReceiptsResponse, ApiError> {
    self.answer_read_receipts(conversation).await
  }

  async fn key_bag(&self) -> Result<KeyBagResponse, ApiError> {
    self.answer_key_bag().await
  }

  async fn personal_data(&self) -> Result<PersonalDataResponse, ApiError> {
    self.answer_personal_data().await
  }

  async fn security_log(&self, query: &ListAuditQuery) -> Result<ListAuditResponse, ApiError> {
    self.answer_security_log(query).await
  }

  async fn schedule_message(
    &self,
    conversation: ConversationId,
    request: &ScheduleMessageRequest,
  ) -> Result<ScheduledMessageResponse, ApiError> {
    self.answer_schedule_message(conversation, request).await
  }

  async fn list_scheduled_messages(&self) -> Result<ListScheduledMessagesResponse, ApiError> {
    self.answer_list_scheduled_messages().await
  }

  async fn update_scheduled_message(
    &self,
    id: ScheduledMessageId,
    request: &UpdateScheduledMessageRequest,
  ) -> Result<ScheduledMessageResponse, ApiError> {
    self.answer_update_scheduled_message(id, request).await
  }

  async fn cancel_scheduled_message(&self, id: ScheduledMessageId) -> Result<(), ApiError> {
    self.answer_cancel_scheduled_message(id).await
  }

  async fn send_scheduled_message(
    &self,
    id: ScheduledMessageId,
  ) -> Result<SendScheduledMessageResponse, ApiError> {
    self.answer_send_scheduled_message(id).await
  }

  fn server_clock_offset_ms(&self) -> Option<i64> {
    self.server.lock().maybe_reported_clock_offset_ms
  }

  fn provider_tokens(&self) -> Option<super::ProviderTokens> {
    self.answer_provider_tokens()
  }

  async fn put_role_evidence(
    &self,
    request: &teamcraft_proto::PutRoleEvidenceRequest,
  ) -> Result<(), ApiError> {
    self.answer_put_role_evidence(request).await
  }

  async fn put_identity_key_attestation(
    &self,
    request: &teamcraft_proto::PutIdentityKeyAttestationRequest,
  ) -> Result<(), ApiError> {
    self.answer_put_identity_key_attestation(request).await
  }

  async fn list_role_evidence(&self) -> Result<teamcraft_proto::ListRoleEvidenceResponse, ApiError> {
    self.answer_list_role_evidence().await
  }

  async fn list_workspace_log(
    &self,
    kind: &WorkspaceLogKind,
    query: &ListWorkspaceLogQuery,
  ) -> Result<ListWorkspaceLogResponse, ApiError> {
    self.answer_list_workspace_log(kind, query).await
  }

  async fn append_workspace_log(
    &self,
    kind: &WorkspaceLogKind,
    request: &AppendWorkspaceLogRequest,
  ) -> Result<WorkspaceLogEntryResponse, ApiError> {
    self.answer_append_workspace_log(kind, request).await
  }

  async fn list_channel_role_log(
    &self,
    conversation: ConversationId,
    query: &teamcraft_proto::ListChannelRoleLogQuery,
  ) -> Result<teamcraft_proto::ListChannelRoleLogResponse, ApiError> {
    self.answer_list_channel_role_log(conversation, query).await
  }

  async fn append_channel_role_log(
    &self,
    conversation: ConversationId,
    request: &teamcraft_proto::AppendChannelRoleLogRequest,
  ) -> Result<teamcraft_proto::ChannelRoleLogEntryResponse, ApiError> {
    self.answer_append_channel_role_log(conversation, request).await
  }

  async fn create_attachment(
    &self,
    request: &CreateAttachmentRequest,
  ) -> Result<CreateAttachmentResponse, ApiError> {
    self.answer_create_attachment(request).await
  }

  async fn create_share_link(
    &self,
    attachment: AttachmentId,
    request: &CreateShareLinkRequest,
  ) -> Result<ShareLinkResponse, ApiError> {
    self.answer_create_share_link(attachment, request).await
  }

  async fn revoke_share_link(&self, share_id: &str) -> Result<(), ApiError> {
    self.answer_revoke_share_link(share_id).await
  }

  async fn list_share_links(&self) -> Result<ListShareLinksResponse, ApiError> {
    self.answer_list_share_links().await
  }

  async fn complete_attachment(&self, attachment: AttachmentId) -> Result<AttachmentResponse, ApiError> {
    self.answer_complete_attachment(attachment).await
  }

  async fn create_multipart_attachment(
    &self,
    request: &CreateAttachmentRequest,
  ) -> Result<CreateMultipartAttachmentResponse, ApiError> {
    self.answer_create_multipart_attachment(request).await
  }

  async fn presign_attachment_part(
    &self,
    attachment: AttachmentId,
    request: &PresignAttachmentPartRequest,
  ) -> Result<AttachmentPartUrlResponse, ApiError> {
    self.answer_presign_attachment_part(attachment, request).await
  }

  async fn complete_multipart_attachment(
    &self,
    attachment: AttachmentId,
    request: &CompleteMultipartAttachmentRequest,
  ) -> Result<AttachmentResponse, ApiError> {
    self
      .answer_complete_multipart_attachment(attachment, request)
      .await
  }

  async fn keep_attachment(&self, attachment: AttachmentId) -> Result<(), ApiError> {
    self.answer_keep_attachment(attachment).await
  }

  async fn abandon_attachment(&self, attachment: AttachmentId) -> Result<(), ApiError> {
    self.answer_abandon_attachment(attachment).await
  }

  async fn download_attachment(
    &self,
    attachment: AttachmentId,
  ) -> Result<AttachmentDownloadResponse, ApiError> {
    self.answer_download_attachment(attachment).await
  }

  async fn create_background_upload(
    &self,
    request: &CreateBackgroundUploadRequest,
  ) -> Result<CreateBackgroundUploadResponse, ApiError> {
    self.answer_create_background_upload(request).await
  }

  async fn complete_background_upload(&self, background: BackgroundId) -> Result<(), ApiError> {
    self.answer_complete_background_upload(background).await
  }

  async fn download_background(
    &self,
    background: BackgroundId,
  ) -> Result<BackgroundDownloadResponse, ApiError> {
    self.answer_download_background(background).await
  }

  async fn delete_background(&self, background: BackgroundId) -> Result<(), ApiError> {
    self.answer_delete_background(background).await
  }

  async fn create_org_background_upload(
    &self,
    request: &CreateOrgBackgroundUploadRequest,
  ) -> Result<CreateOrgBackgroundUploadResponse, ApiError> {
    self.answer_create_org_background_upload(request).await
  }

  async fn complete_org_background_upload(&self, background: OrgBackgroundId) -> Result<(), ApiError> {
    self.answer_complete_org_background_upload(background).await
  }

  async fn download_org_background(
    &self,
    background: OrgBackgroundId,
  ) -> Result<OrgBackgroundDownloadResponse, ApiError> {
    self.answer_download_org_background(background).await
  }

  async fn delete_org_background(&self, background: OrgBackgroundId) -> Result<(), ApiError> {
    self.answer_delete_org_background(background).await
  }

  fn put_blob_detached(
    &self,
    url: &str,
    bytes: Vec<u8>,
    sent: crate::transfers::ByteCounter,
  ) -> super::DetachedRequest {
    self.answer_put_blob_detached(url, bytes, sent)
  }

  fn put_part_detached(
    &self,
    url: &str,
    bytes: Vec<u8>,
    sent: crate::transfers::ByteCounter,
  ) -> super::DetachedPart {
    self.answer_put_part_detached(url, bytes, sent)
  }

  fn get_blob_detached(
    &self,
    url: &str,
    maybe_max_bytes: Option<u64>,
    received: crate::transfers::ByteCounter,
  ) -> super::DetachedDownload {
    self.answer_get_blob_detached(url, maybe_max_bytes, received)
  }

  fn get_blob_range_detached(&self, url: &str, start: u64, end: u64) -> super::DetachedDownload {
    self.answer_get_blob_range_detached(url, start, end)
  }

  #[cfg(not(target_arch = "wasm32"))]
  fn get_blob_from_detached(&self, url: &str, start: u64) -> super::DetachedRange {
    self.answer_get_blob_from_detached(url, start)
  }

  async fn put_blob(&self, url: &str, bytes: Vec<u8>) -> Result<(), ApiError> {
    self.answer_put_blob(url, bytes).await
  }

  async fn get_blob_capped(&self, url: &str, max_bytes: u64) -> Result<Vec<u8>, ApiError> {
    self.answer_get_blob_capped(url, max_bytes).await
  }

  async fn get_blob(&self, url: &str) -> Result<Vec<u8>, ApiError> {
    self.answer_get_blob(url).await
  }

  async fn register_push(&self, device: DeviceId, request: &RegisterPushRequest) -> Result<(), ApiError> {
    self.answer_register_push(device, request).await
  }

  async fn push_gateway(&self) -> Result<PushGatewayResponse, ApiError> {
    self.answer_push_gateway().await
  }

  async fn web_push_key(&self) -> Result<WebPushKeyResponse, ApiError> {
    Ok(WebPushKeyResponse {
      maybe_public_key: Some(FAKE_WEB_PUSH_KEY.to_owned()),
    })
  }

  async fn client_compatibility(&self) -> Result<ClientCompatibilityResponse, ApiError> {
    self.answer_client_compatibility().await
  }

  async fn gateway_info(&self, _gateway_url: &str) -> Result<GatewayInfoResponse, ApiError> {
    self.answer_gateway_info(_gateway_url).await
  }

  async fn revoke_gateway_token(&self, gateway_url: &str, sealed_token: &[u8]) -> Result<(), ApiError> {
    self.answer_revoke_gateway_token(gateway_url, sealed_token).await
  }

  async fn unregister_push(&self, device: DeviceId) -> Result<(), ApiError> {
    self.answer_unregister_push(device).await
  }

  async fn send_test_push(&self, device: DeviceId) -> Result<TestPushResponse, ApiError> {
    self.answer_send_test_push(device).await
  }

  async fn my_push_health(&self) -> Result<PushHealthResponse, ApiError> {
    self.answer_my_push_health().await
  }

  async fn notification_settings(&self) -> Result<NotificationSettings, ApiError> {
    self.answer_notification_settings().await
  }

  async fn connect_gateway(&self) -> Result<FakeGateway, ApiError> {
    self.answer_connect_gateway().await
  }

  async fn connect_rendezvous(&self) -> Result<FakeRendezvous, ApiError> {
    self.answer_connect_rendezvous().await
  }

  async fn gateway_token(&self) -> Result<String, ApiError> {
    Ok(format!("fake-token-{}", self.user))
  }

  fn note_dpop_nonce(&self, _nonce: &str) {
    self.server.lock().noted_dpop_nonces += 1;
  }
}
