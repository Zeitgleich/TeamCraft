//! The server as the client core sees it: REST calls and the realtime gateway (docs/gateway.md).
//!
//! [`ServerApi`] has two implementations: [`HttpServerApi`] against the real `teamcraft-server` and
//! `fake::FakeServer` in process for tests
//! (only there and with the `test-support` feature, so no app carries it). Futures are not required to be `Send`, so the same
//! code runs on a single-threaded browser executor.

#[cfg(not(target_arch = "wasm32"))]
mod connect;
pub mod dpop;
#[cfg(any(test, feature = "test-support"))]
pub mod fake;
#[cfg(not(target_arch = "wasm32"))]
pub mod fetch;
mod http;
#[cfg(not(target_arch = "wasm32"))]
pub mod proxy;
mod read_only;
mod server_clock;
#[cfg(not(target_arch = "wasm32"))]
mod tls;
#[cfg(target_arch = "wasm32")]
mod web_socket;
#[cfg(any(test, all(target_arch = "wasm32", feature = "service-worker")))]
pub mod worker;
#[cfg(target_arch = "wasm32")]
mod xhr;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

#[cfg(all(not(target_arch = "wasm32"), any(test, feature = "test-support")))]
pub use connect::black_hole;
pub(crate) use http::http_client;
pub use http::{
  AccessTokenSource, HttpGateway, HttpRendezvous, HttpServerApi, ProvenToken, StaticToken,
  change_web_push_subscription,
};
#[cfg(not(target_arch = "wasm32"))]
pub use http::{NativeSocket, open_call_socket};
pub use read_only::ReadOnlyApi;
pub use server_clock::ServerClockOffset;
use teamcraft_proto::{AcknowledgeSponsorshipsRequest, ExtendGuestRequest, ListExpiringGuestsResponse};
use teamcraft_proto::{
  AddConversationMemberRequest, AddSpaceMemberRequest, AdminJoinRequestResponse, ClaimKeyPackagesRequest,
  ClaimKeyPackagesResponse, ConfirmIdentityResetRequest, ConversationId, ConversationMemberResponse,
  ConversationResponse, CreateChannelRequest, CreateDmRequest, CreateGroupDmRequest, DeviceId,
  DeviceListResponse, DeviceResponse, ErrorBody, ErrorCode, GatewayClientMessage, GatewayServerMessage,
  GetMeResponse, IdentityKeyResponse, IdentityResetId, KeyBagResponse, KeyPackageStatusResponse,
  ListConversationMembersResponse, ListConversationsResponse, ListDevicesResponse,
  ListIdentityResetsResponse, ListMessagesQuery, ListMessagesResponse, ListMlsMessagesQuery,
  ListMlsMessagesResponse, ListScheduledMessagesResponse, ListSpaceMembersResponse, ListSpacesResponse,
  ListUserGroupRostersResponse, MessageResponse, MlsMessageResponse, MoveChannelRequest,
  PostMlsCommitRequest, PostMlsCommitResponse, PostMlsMessageRequest, PutDeviceListRequest, PutKeyBagRequest,
  RegisterDeviceRequest, ScheduleMessageRequest, ScheduledMessageId, ScheduledMessageResponse,
  SearchUsersResponse, SendMessageRequest, SendScheduledMessageResponse, SpaceId, SpaceMemberResponse,
  SpaceMembersGroupResponse, StartIdentityResetRequest, UpdateScheduledMessageRequest,
  UploadIdentityKeyRequest, UploadKeyPackagesRequest, UserEnrollmentResponse, UserId, UserSummary,
};
use teamcraft_proto::{
  AppendWorkspaceLogRequest, ListWorkspaceLogQuery, ListWorkspaceLogResponse, WorkspaceLogEntryResponse,
  WorkspaceLogKind,
};
use teamcraft_proto::{
  ApproveRecoveryRequest, ListRecoveryRequestsResponse, OrgRecoverySharesResponse, OrgRecoveryStatusResponse,
  PutOrgRecoverySharesRequest, PutRecoveryShareRequest, RecoveryMaterialResponse, RecoveryRequestId,
  RecoveryRequestResponse, RecoveryResultPayload,
};
use teamcraft_proto::{
  AttachmentDownloadResponse, AttachmentId, AttachmentResponse, CreateAttachmentRequest,
  CreateAttachmentResponse, CreateShareLinkRequest, ListShareLinksResponse, RegisterPushRequest,
  ShareLinkResponse,
};
use teamcraft_proto::{
  AttachmentPartUrlResponse, CompleteMultipartAttachmentRequest, CreateMultipartAttachmentResponse,
  PresignAttachmentPartRequest,
};
use teamcraft_proto::{
  BackgroundDownloadResponse, BackgroundId, CreateBackgroundUploadRequest, CreateBackgroundUploadResponse,
  CreateOrgBackgroundUploadRequest, CreateOrgBackgroundUploadResponse, OrgBackgroundDownloadResponse,
  OrgBackgroundId,
};
use teamcraft_proto::{
  CallJoinTokenResponse, CallProbeTicketResponse, CallStateResponse, CreateCallJoinTokenRequest,
  CreateCallProbeTicketRequest, DeclineCallRequest, MoveCallRequest,
};
use teamcraft_proto::{
  CategoryId, CategoryResponse, CreateCategoryRequest, CreateInviteRequest, CreateSpaceRequest, InviteId,
  InviteResponse, ListCategoriesResponse, ListInvitesResponse, SpaceResponse, UpdateCategoryRequest,
  UpdateConversationRequest, UpdateSpaceMemberRequest, UpdateSpaceRequest,
};
use teamcraft_proto::{
  ClientCompatibilityResponse, GatewayInfoResponse, PushGatewayResponse, WebPushKeyResponse,
};
use teamcraft_proto::{CreateDeviceLinkRequest, DeviceLinkRequest};
use teamcraft_proto::{
  CreateInstantMeetingRequest, MeetingAdmittersResponse, MeetingHostsResponse, MeetingId, MeetingResponse,
  PutMeetingAdmittersRequest, PutMeetingHostsRequest,
};
use teamcraft_proto::{DeleteConversationRequest, DeleteSpaceRequest, SpaceDeletionPreviewResponse};
use teamcraft_proto::{
  DirectoryChannelsQuery, DirectoryChannelsResponse, DirectoryFiltersQuery, DirectoryFiltersResponse,
  DirectoryInvitationsQuery, DirectoryInvitationsResponse, DirectoryPeopleQuery, DirectoryPeopleResponse,
};
use teamcraft_proto::{
  ImportDmRequest, ImportMemberStateRequest, ImportMessagesRequest, ImportMessagesResponse,
  ProvisionUsersRequest, ProvisionUsersResponse,
};
use teamcraft_proto::{ListAuditQuery, ListAuditResponse, PersonalDataResponse};
use teamcraft_proto::{
  ListCallHistoryQuery, ListCallHistoryResponse, ListPresenceResponse, PrivacyResponse, UpdatePrivacyRequest,
};
use teamcraft_proto::{ListThreadsQuery, ListThreadsResponse, MessageId, SyncHeadsResponse, UnreadResponse};
use teamcraft_proto::{NotificationSettings, TestPushResponse};
use teamcraft_proto::{PushHealthResponse, UpdateDeviceRequest};
use teamcraft_proto::{RendezvousClientMessage, RendezvousServerMessage};
use teamcraft_proto::{SetPresenceRequest, SetReadPositionRequest, UpdateConversationMemberRequest};
#[cfg(not(target_arch = "wasm32"))]
pub use tls::set_platform_roots;

use crate::transfers::ByteCounter;

/// A request that doesn't borrow the API: the sync loop keeps serving while it runs (a large blob
/// upload on a slow link takes minutes).
pub type DetachedRequest = Pin<Box<dyn Future<Output = Result<(), ApiError>>>>;

/// One part of an upload in parts, like [`DetachedRequest`]; it yields the part's `ETag`.
pub type DetachedPart = Pin<Box<dyn Future<Output = Result<String, ApiError>>>>;

/// A download that doesn't borrow the API, like [`DetachedRequest`]; it yields the blob.
pub type DetachedDownload = Pin<Box<dyn Future<Output = Result<Vec<u8>, ApiError>>>>;

/// The pieces of a blob as they arrive from the storage, each at most a few KiB.
#[cfg(not(target_arch = "wasm32"))]
pub type BlobPieces = Pin<Box<dyn futures_util::Stream<Item = Result<Vec<u8>, ApiError>>>>;

/// A ranged download that doesn't borrow the API, like [`DetachedRequest`]: it yields the blob from
/// an offset on, piece by piece, so a download to disk never holds the file and continues where an
/// interrupted one stopped.
#[cfg(not(target_arch = "wasm32"))]
pub type DetachedRange = Pin<Box<dyn Future<Output = Result<RangedBlob, ApiError>>>>;

/// The answer to a ranged blob download ([`ServerApi::get_blob_from_detached`]).
#[cfg(not(target_arch = "wasm32"))]
pub struct RangedBlob {
  /// The offset of the first piece: the one asked for, or 0 when the storage ignored the range and
  /// sends the whole blob again.
  pub start: u64,
  pub pieces: BlobPieces,
}

/// The session's tokens from the identity provider, as an app hands them over. An ID token is no
/// credential at the server; the access token is, and stays on this device and goes only to the
/// provider. No `Debug`: both name the person.
#[derive(Clone)]
pub struct ProviderTokens {
  pub id_token: String,
  pub access_token: String,
  /// Signs what goes to the provider, where the session is bound to a key.
  pub maybe_prover: Option<Arc<dpop::DpopProver>>,
}

/// Everything the sync engine needs from the server.
pub trait ServerApi {
  type Gateway: GatewayConnection;
  type Rendezvous: RendezvousConnection;

  fn me(&self) -> impl Future<Output = Result<GetMeResponse, ApiError>>;
  fn user(&self, user: UserId) -> impl Future<Output = Result<UserSummary, ApiError>>;
  /// The directory (`GET /users?query=`): people whose name or username contains `query`, at most
  /// one page of the server's size. Guests only find people they share a conversation with.
  fn search_users(&self, query: &str) -> impl Future<Output = Result<SearchUsersResponse, ApiError>>;
  /// One page of the directory's people (`GET /directory/people`, issue #298), filtered.
  fn directory_people(
    &self,
    query: &DirectoryPeopleQuery,
  ) -> impl Future<Output = Result<DirectoryPeopleResponse, ApiError>>;
  /// The organizations, departments and titles the people filters offer (`GET /directory/filters`).
  fn directory_filters(
    &self,
    query: &DirectoryFiltersQuery,
  ) -> impl Future<Output = Result<DirectoryFiltersResponse, ApiError>>;
  /// One page of channels across the user's spaces (`GET /directory/channels`).
  fn directory_channels(
    &self,
    query: &DirectoryChannelsQuery,
  ) -> impl Future<Output = Result<DirectoryChannelsResponse, ApiError>>;
  /// One page of the open invitations the user may manage (`GET /directory/invitations`).
  fn directory_invitations(
    &self,
    query: &DirectoryInvitationsQuery,
  ) -> impl Future<Output = Result<DirectoryInvitationsResponse, ApiError>>;

  fn register_device(
    &self,
    request: &RegisterDeviceRequest,
  ) -> impl Future<Output = Result<DeviceResponse, ApiError>>;
  fn list_user_devices(&self, user: UserId) -> impl Future<Output = Result<ListDevicesResponse, ApiError>>;
  /// Renames one of the user's devices (`PATCH /devices/{id}`).
  fn update_device(
    &self,
    device: DeviceId,
    request: &UpdateDeviceRequest,
  ) -> impl Future<Output = Result<DeviceResponse, ApiError>>;
  fn put_identity_key(
    &self,
    request: &UploadIdentityKeyRequest,
  ) -> impl Future<Output = Result<IdentityKeyResponse, ApiError>>;
  /// The user's identity key; `None` before they enrolled (or when the server doesn't know them).
  fn identity_key(&self, user: UserId)
  -> impl Future<Output = Result<Option<IdentityKeyResponse>, ApiError>>;
  /// The user's identity key together with their signed device list (security review A4), so whoever
  /// reads the list sees a changed key without another request. Empty for somebody not enrolled.
  fn enrollment(&self, user: UserId) -> impl Future<Output = Result<UserEnrollmentResponse, ApiError>>;
  fn put_device_list(
    &self,
    request: &PutDeviceListRequest,
  ) -> impl Future<Output = Result<DeviceListResponse, ApiError>>;
  /// Revokes one of the caller's own devices (it can't log in any more).
  fn revoke_device(&self, device: DeviceId) -> impl Future<Output = Result<(), ApiError>>;

  /// The new device, waiting in the relay, asks the caller's other devices to approve it.
  fn announce_device_link(
    &self,
    request: &CreateDeviceLinkRequest,
  ) -> impl Future<Output = Result<DeviceLinkRequest, ApiError>>;
  /// The link requests open for the caller; read on every (re)connect of the gateway.
  fn device_links(&self) -> impl Future<Output = Result<Vec<DeviceLinkRequest>, ApiError>>;
  /// Denies a request; the waiting device is told.
  fn reject_device_link(&self, request_id: &str) -> impl Future<Output = Result<(), ApiError>>;
  /// The new device gives up its request.
  fn withdraw_device_link(&self, request_id: &str) -> impl Future<Output = Result<(), ApiError>>;

  /// Guests ending soon that concern the caller, and guests they became the sponsor of
  /// (`GET /guests/expiring`).
  fn expiring_guests(&self) -> impl Future<Output = Result<ListExpiringGuestsResponse, ApiError>>;
  /// Closes the notice about new sponsorships on all of the caller's devices.
  fn acknowledge_sponsorships(
    &self,
    request: &AcknowledgeSponsorshipsRequest,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// Extends a guest's membership of a space to an absolute time; a retry changes nothing.
  fn extend_guest(
    &self,
    space: SpaceId,
    user: UserId,
    request: &ExtendGuestRequest,
  ) -> impl Future<Output = Result<(), ApiError>>;

  /// The encryption resets that changed after `revision` (`GET /identity-resets`, e2ee.md §6.7).
  fn list_identity_resets(
    &self,
    after: u64,
  ) -> impl Future<Output = Result<ListIdentityResetsResponse, ApiError>>;
  /// Starts resetting a person's encryption (`POST /admin/users/{id}/encryption-reset`, admins).
  fn start_identity_reset(
    &self,
    user: UserId,
    request: &StartIdentityResetRequest,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// Deletes the person's keys (`POST …/encryption-reset/{reset}/finish`; idempotent).
  fn finish_identity_reset(
    &self,
    user: UserId,
    reset: IdentityResetId,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// Calls an unfinished reset off (`DELETE …/encryption-reset/{reset}`; idempotent).
  fn withdraw_identity_reset(
    &self,
    user: UserId,
    reset: IdentityResetId,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// Stores an admin's confirmation of the new key (`PUT …/{reset}/confirmation`; idempotent).
  fn confirm_identity_reset(
    &self,
    user: UserId,
    reset: IdentityResetId,
    request: &ConfirmIdentityResetRequest,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// The shares sealed to the caller's devices (`GET /org-recovery/shares/mine`, admins).
  fn my_org_recovery_shares(&self) -> impl Future<Output = Result<OrgRecoverySharesResponse, ApiError>>;
  /// The org keys there are shares of and who holds them (`GET /org-recovery/status`, admins).
  fn org_recovery_status(&self) -> impl Future<Output = Result<OrgRecoveryStatusResponse, ApiError>>;
  /// An owner stores the shares of a new org key (`PUT /org-recovery/shares`).
  fn put_org_recovery_shares(
    &self,
    request: &PutOrgRecoverySharesRequest,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// The open recovery requests (`GET /org-recovery/requests`, admins).
  fn open_recovery_requests(&self) -> impl Future<Output = Result<ListRecoveryRequestsResponse, ApiError>>;
  /// The caller approves on one of their devices; `409` if they did before.
  fn approve_recovery(
    &self,
    id: RecoveryRequestId,
    request: &ApproveRecoveryRequest,
  ) -> impl Future<Output = Result<RecoveryRequestResponse, ApiError>>;
  /// An admin turns a request down.
  fn deny_recovery(&self, id: RecoveryRequestId) -> impl Future<Output = Result<(), ApiError>>;
  /// An approver's share, sealed to the combining admin's device; a repeat replaces it.
  fn put_recovery_share(
    &self,
    id: RecoveryRequestId,
    request: &PutRecoveryShareRequest,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// What the combining device needs; `409` until every approver handed in their share.
  fn recovery_material(
    &self,
    id: RecoveryRequestId,
  ) -> impl Future<Output = Result<RecoveryMaterialResponse, ApiError>>;
  /// The backup key sealed to the recovering device.
  fn put_recovery_result(
    &self,
    id: RecoveryRequestId,
    request: &RecoveryResultPayload,
  ) -> impl Future<Output = Result<(), ApiError>>;

  /// The open requests of admins to join private channels the caller owns, and the caller's own
  /// (`GET /admin-join-requests`, admin.md §2.4).
  fn admin_join_requests(&self) -> impl Future<Output = Result<Vec<AdminJoinRequestResponse>, ApiError>>;
  /// The caller, a workspace admin, asks the owners of a private channel to let them in;
  /// idempotent while a request is open.
  fn request_admin_join(
    &self,
    conversation: ConversationId,
  ) -> impl Future<Output = Result<AdminJoinRequestResponse, ApiError>>;
  /// An owner lets the admin in: the server membership (the MLS add is the owner's commit).
  /// Answers the membership also when the admin is in already.
  fn approve_admin_join(
    &self,
    conversation: ConversationId,
    user: UserId,
  ) -> impl Future<Output = Result<ConversationMemberResponse, ApiError>>;
  /// Declines a request (an owner) or withdraws one's own; idempotent.
  fn close_admin_join(
    &self,
    conversation: ConversationId,
    user: UserId,
  ) -> impl Future<Output = Result<(), ApiError>>;

  fn upload_key_packages(
    &self,
    device: DeviceId,
    request: &UploadKeyPackagesRequest,
  ) -> impl Future<Output = Result<KeyPackageStatusResponse, ApiError>>;
  fn key_package_status(
    &self,
    device: DeviceId,
  ) -> impl Future<Output = Result<KeyPackageStatusResponse, ApiError>>;
  fn claim_key_packages(
    &self,
    user: UserId,
    request: &ClaimKeyPackagesRequest,
  ) -> impl Future<Output = Result<ClaimKeyPackagesResponse, ApiError>>;

  fn list_spaces(&self) -> impl Future<Output = Result<ListSpacesResponse, ApiError>>;
  fn list_space_members(
    &self,
    space: SpaceId,
  ) -> impl Future<Output = Result<ListSpaceMembersResponse, ApiError>>;
  fn list_conversations(&self) -> impl Future<Output = Result<ListConversationsResponse, ApiError>>;
  /// Every user group with its members (`GET /user-groups/rosters`); refused for guests.
  fn list_user_group_rosters(&self) -> impl Future<Output = Result<ListUserGroupRostersResponse, ApiError>>;
  /// The workspace's custom emoji with their signed documents (`GET /custom-emoji`, issue #207).
  fn list_custom_emoji(
    &self,
  ) -> impl Future<Output = Result<teamcraft_proto::ListCustomEmojiResponse, ApiError>>;
  /// Admins: adds a custom emoji with the document this device signed.
  fn create_custom_emoji(
    &self,
    request: &teamcraft_proto::CreateCustomEmojiRequest,
  ) -> impl Future<Output = Result<teamcraft_proto::CustomEmojiResponse, ApiError>>;
  /// Admins: a new name, signed over the same picture.
  fn rename_custom_emoji(
    &self,
    emoji: teamcraft_proto::CustomEmojiId,
    request: &teamcraft_proto::RenameCustomEmojiRequest,
  ) -> impl Future<Output = Result<teamcraft_proto::CustomEmojiResponse, ApiError>>;
  fn delete_custom_emoji(
    &self,
    emoji: teamcraft_proto::CustomEmojiId,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// Where to fetch a custom emoji's picture.
  fn download_custom_emoji(
    &self,
    emoji: teamcraft_proto::CustomEmojiId,
  ) -> impl Future<Output = Result<teamcraft_proto::CustomEmojiDownloadResponse, ApiError>>;
  /// The workspace's sticker packs with their signed documents (`GET /sticker-packs`, issue #2132).
  fn list_sticker_packs(
    &self,
  ) -> impl Future<Output = Result<teamcraft_proto::ListStickerPacksResponse, ApiError>>;
  /// Admins: uploads a picture for packs.
  fn upload_sticker_picture(
    &self,
    request: &teamcraft_proto::UploadStickerPictureRequest,
  ) -> impl Future<Output = Result<teamcraft_proto::StickerPictureResponse, ApiError>>;
  /// Admins: creates a pack or saves a newer version this device signed.
  fn save_sticker_pack(
    &self,
    pack: teamcraft_proto::StickerPackKey,
    request: &teamcraft_proto::SaveStickerPackRequest,
  ) -> impl Future<Output = Result<teamcraft_proto::StickerPackResponse, ApiError>>;
  fn delete_sticker_pack(
    &self,
    pack: teamcraft_proto::StickerPackKey,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// Where to fetch a sticker's picture.
  fn download_sticker_picture(
    &self,
    sha256: teamcraft_proto::CustomEmojiHash,
  ) -> impl Future<Output = Result<teamcraft_proto::StickerPictureDownloadResponse, ApiError>>;
  fn conversation(
    &self,
    conversation: ConversationId,
  ) -> impl Future<Output = Result<ConversationResponse, ApiError>>;
  fn list_members(
    &self,
    conversation: ConversationId,
  ) -> impl Future<Output = Result<ListConversationMembersResponse, ApiError>>;
  fn create_channel(
    &self,
    space: SpaceId,
    request: &CreateChannelRequest,
  ) -> impl Future<Output = Result<ConversationResponse, ApiError>>;
  fn create_dm(
    &self,
    request: &CreateDmRequest,
  ) -> impl Future<Output = Result<ConversationResponse, ApiError>>;
  /// `PUT /spaces/{id}/members-group`: the space's members group, made if missing (docs/calendar.md
  /// §5.2).
  fn ensure_space_members_group(
    &self,
    space: SpaceId,
  ) -> impl Future<Output = Result<SpaceMembersGroupResponse, ApiError>>;
  /// `GET /me/calendars`: the user's personal calendars and their spaces' team calendars
  /// (docs/calendar.md §4).
  fn list_calendars(&self) -> impl Future<Output = Result<teamcraft_proto::ListCalendarsResponse, ApiError>>;
  /// `POST /me/calendars`.
  fn create_personal_calendar(
    &self,
    request: &teamcraft_proto::CreatePersonalCalendarRequest,
  ) -> impl Future<Output = Result<teamcraft_proto::CalendarResponse, ApiError>>;
  /// `POST /spaces/{id}/calendars`.
  fn create_team_calendar(
    &self,
    space: SpaceId,
    request: &teamcraft_proto::CreateTeamCalendarRequest,
  ) -> impl Future<Output = Result<teamcraft_proto::CalendarResponse, ApiError>>;
  /// `POST /workspace/calendars`: a whole-team calendar (docs/calendar.md §4.2a).
  fn create_workspace_calendar(
    &self,
    request: &teamcraft_proto::CreateTeamCalendarRequest,
  ) -> impl Future<Output = Result<teamcraft_proto::CalendarResponse, ApiError>>;
  /// `PUT /workspace/members-group`: the workspace's members group, made if missing (§4.2a).
  fn ensure_workspace_members_group(
    &self,
  ) -> impl Future<Output = Result<SpaceMembersGroupResponse, ApiError>>;
  /// `PATCH /calendars/{id}`.
  fn update_calendar(
    &self,
    calendar: teamcraft_proto::CalendarId,
    request: &teamcraft_proto::UpdateCalendarRequest,
  ) -> impl Future<Output = Result<teamcraft_proto::CalendarResponse, ApiError>>;
  /// `DELETE /calendars/{id}`.
  fn delete_calendar(
    &self,
    calendar: teamcraft_proto::CalendarId,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// `PUT /calendars/{id}/protection`.
  fn set_calendar_protection(
    &self,
    calendar: teamcraft_proto::CalendarId,
    request: &teamcraft_proto::SetCalendarProtectionRequest,
  ) -> impl Future<Output = Result<teamcraft_proto::CalendarResponse, ApiError>>;
  /// `PUT /calendars/{id}/share-group`: the group of the caller's personal calendar for sharing it,
  /// made if missing (docs/calendar.md §5.4).
  fn ensure_calendar_share_group(
    &self,
    calendar: teamcraft_proto::CalendarId,
  ) -> impl Future<Output = Result<teamcraft_proto::CalendarShareGroupResponse, ApiError>>;
  /// `PUT /calendars/{id}/shares/{user_id}`: lets somebody read or edit the caller's calendar.
  fn set_calendar_share(
    &self,
    calendar: teamcraft_proto::CalendarId,
    user: UserId,
    request: &teamcraft_proto::SetCalendarShareRequest,
  ) -> impl Future<Output = Result<teamcraft_proto::CalendarResponse, ApiError>>;
  /// `DELETE /calendars/{id}/shares/{user_id}`: ends it; everybody their own, too.
  fn remove_calendar_share(
    &self,
    calendar: teamcraft_proto::CalendarId,
    user: UserId,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// `PUT /calendars/{id}/team-share`: offers the caller's calendar to everyone in the team.
  fn set_calendar_team_share(
    &self,
    calendar: teamcraft_proto::CalendarId,
    request: &teamcraft_proto::SetCalendarTeamShareRequest,
  ) -> impl Future<Output = Result<teamcraft_proto::CalendarResponse, ApiError>>;
  /// `DELETE /calendars/{id}/team-share`: ends the offer with the access it gave.
  fn end_calendar_team_share(
    &self,
    calendar: teamcraft_proto::CalendarId,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// `PUT /calendars/{id}/objects/{event_id}`.
  fn put_calendar_object(
    &self,
    calendar: teamcraft_proto::CalendarId,
    event: teamcraft_proto::CalendarEventId,
    request: &teamcraft_proto::PutCalendarObjectRequest,
  ) -> impl Future<Output = Result<teamcraft_proto::CalendarObjectWriteResponse, ApiError>>;
  /// `DELETE /calendars/{id}/objects/{event_id}` (with a JSON body).
  fn delete_calendar_object(
    &self,
    calendar: teamcraft_proto::CalendarId,
    event: teamcraft_proto::CalendarEventId,
    request: &teamcraft_proto::DeleteCalendarObjectRequest,
  ) -> impl Future<Output = Result<teamcraft_proto::CalendarObjectWriteResponse, ApiError>>;
  /// `GET /calendars/{id}/objects`: one page of the live objects.
  fn list_calendar_objects(
    &self,
    calendar: teamcraft_proto::CalendarId,
    query: &teamcraft_proto::ListCalendarObjectsQuery,
  ) -> impl Future<Output = Result<teamcraft_proto::ListCalendarObjectsResponse, ApiError>>;
  /// `GET /calendars/{id}/changes?since=`: changes after a sync token; `410` when it expired.
  fn calendar_changes(
    &self,
    calendar: teamcraft_proto::CalendarId,
    query: &teamcraft_proto::CalendarChangesQuery,
  ) -> impl Future<Output = Result<teamcraft_proto::CalendarChangesResponse, ApiError>>;
  /// `GET /me/busy-records`: what the user's devices published for free/busy.
  fn list_busy_records(
    &self,
  ) -> impl Future<Output = Result<teamcraft_proto::ListBusyRecordsResponse, ApiError>>;
  /// `PUT /me/busy-records/{source}`: replaces one source's busy records; empty removes it.
  fn put_busy_records(
    &self,
    source: &teamcraft_proto::BusySourceKey,
    request: &teamcraft_proto::PutBusyRecordsRequest,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// `GET /calendars/email-reminders/availability`: whether e-mail reminders reach this user
  /// (docs/calendar.md §8.2).
  fn email_reminder_availability(
    &self,
  ) -> impl Future<Output = Result<teamcraft_proto::EmailReminderAvailabilityResponse, ApiError>>;
  /// `PUT /calendars/{id}/events/{event}/email-reminders`: replaces the user's e-mail reminders of
  /// one entry; empty cancels them.
  fn put_email_reminders(
    &self,
    calendar: teamcraft_proto::CalendarId,
    event: teamcraft_proto::CalendarEventId,
    request: &teamcraft_proto::PutEmailRemindersRequest,
  ) -> impl Future<Output = Result<teamcraft_proto::PutEmailRemindersResponse, ApiError>>;
  /// `GET /free-busy`: when the named users are busy in a range.
  fn free_busy(
    &self,
    query: &teamcraft_proto::FreeBusyQuery,
  ) -> impl Future<Output = Result<teamcraft_proto::FreeBusyResponse, ApiError>>;
  fn create_group_dm(
    &self,
    request: &CreateGroupDmRequest,
  ) -> impl Future<Output = Result<ConversationResponse, ApiError>>;
  fn add_member(
    &self,
    conversation: ConversationId,
    request: &AddConversationMemberRequest,
  ) -> impl Future<Output = Result<ConversationMemberResponse, ApiError>>;
  /// Asks whether the caller may remove `user` (or leave), changing nothing
  /// (`GET /conversations/{id}/members/{user}/removal`). Asked before the MLS removal commit.
  fn check_member_removal(
    &self,
    conversation: ConversationId,
    user: UserId,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// Removes `user` (or leaves); idempotent. Sent after the MLS removal commit (e2ee.md §4.6).
  fn remove_member(
    &self,
    conversation: ConversationId,
    user: UserId,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// Asks whether this user may leave (`…/members/{me}/removal`); see [`Self::leave_conversation`].
  fn check_leave(
    &self,
    conversation: ConversationId,
    me: UserId,
    deletes_if_last: bool,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// This user leaves, saying what to do if they are the last member of a private channel:
  /// `deletes_if_last` deletes it, otherwise the server refuses with `last_member`.
  fn leave_conversation(
    &self,
    conversation: ConversationId,
    me: UserId,
    deletes_if_last: bool,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// Deletes a channel for everybody (`DELETE /conversations/{id}`, `delete_channel`); not found
  /// once it is gone (e2ee.md §4.6).
  fn delete_conversation(
    &self,
    conversation: ConversationId,
    request: &DeleteConversationRequest,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// Every channel `user` is a member of (`GET /admin/conversations?user_id=`, all pages; instance
  /// admins): the admin's client signs a removal from each (admin.md §3.2.1).
  fn admin_channels_of(&self, user: UserId) -> impl Future<Output = Result<Vec<ConversationId>, ApiError>>;
  /// Removes a deactivated user from what is left after the signed removals: devices, direct
  /// messages, spaces (`POST /admin/users/{id}/remove-from-chats`; idempotent).
  fn admin_remove_from_chats(&self, user: UserId) -> impl Future<Output = Result<(), ApiError>>;
  /// [`Self::admin_remove_from_chats`] for an automatic removal of a leaver
  /// (`?as_leaver=true`): 409 if they are no leaver any more.
  fn admin_remove_leaver_from_chats(&self, user: UserId) -> impl Future<Output = Result<(), ApiError>>;
  /// Leavers the identity provider deactivated, one page (`GET /admin/leavers`, instance admins;
  /// docs/provisioning.md §3).
  fn admin_list_leavers(
    &self,
    query: &teamcraft_proto::ListLeaversQuery,
  ) -> impl Future<Output = Result<teamcraft_proto::ListLeaversResponse, ApiError>>;
  /// Claims a leaver for this device before it signs their removals (`POST
  /// /admin/leavers/{id}/claim`); 409 `leaver_claimed` while another device holds it.
  fn admin_claim_leaver(
    &self,
    user: UserId,
    request: &teamcraft_proto::ClaimLeaverRequest,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// Deletes the account after the signed removals (`DELETE /admin/users/{id}`, admin.md §3.2.1):
  /// devices, key material, memberships and direct messages go, a tombstone stays; idempotent.
  fn admin_delete_user(&self, user: UserId) -> impl Future<Output = Result<(), ApiError>>;
  /// Makes an existing member channel admin on the server (`POST /admin/conversations/{id}/owner`,
  /// workspace admins, admin.md §2.5); members count it once a signed role entry says so.
  fn admin_assign_channel_owner(
    &self,
    conversation: ConversationId,
    user: UserId,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// Joins an open space (`POST /spaces/{id}/join`).
  fn join_space(&self, space: SpaceId) -> impl Future<Output = Result<SpaceResponse, ApiError>>;
  /// Adds a person to a space as member or guest (`POST /spaces/{id}/members`). On someone who is
  /// already a member it changes their role, so callers skip existing members.
  fn add_space_member(
    &self,
    space: SpaceId,
    request: &AddSpaceMemberRequest,
  ) -> impl Future<Output = Result<SpaceMemberResponse, ApiError>>;
  /// Joins a public channel (`POST /conversations/{id}/join`).
  fn join_conversation(&self, conversation: ConversationId) -> impl Future<Output = Result<(), ApiError>>;
  /// Renames, converts, archives or recategorizes a channel (`PATCH /conversations/{id}`).
  fn update_conversation(
    &self,
    conversation: ConversationId,
    request: &UpdateConversationRequest,
  ) -> impl Future<Output = Result<ConversationResponse, ApiError>>;
  /// Keeps a channel open for a while: the inactivity policy leaves it alone
  /// (`POST /conversations/{id}/inactivity/snooze`, issue #212).
  fn snooze_inactivity(
    &self,
    conversation: ConversationId,
    request: &teamcraft_proto::SnoozeInactivityRequest,
  ) -> impl Future<Output = Result<teamcraft_proto::ChannelInactivityStatus, ApiError>>;
  /// Moves a channel to another space (`PUT /conversations/{id}/space`).
  fn move_conversation(
    &self,
    conversation: ConversationId,
    request: &MoveChannelRequest,
  ) -> impl Future<Output = Result<ConversationResponse, ApiError>>;
  /// Public channels of a space the caller hasn't joined (the channel browser).
  fn list_joinable(
    &self,
    space: SpaceId,
  ) -> impl Future<Output = Result<ListConversationsResponse, ApiError>>;
  /// Deletes a space with its channels for everybody (`DELETE /spaces/{id}`, `delete_space`); not
  /// found once it is gone. A signed deletion must name each channel's current epoch
  /// (`409 epoch_conflict` otherwise).
  fn delete_space(
    &self,
    space: SpaceId,
    request: &DeleteSpaceRequest,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// What deleting a space takes (`GET /spaces/{id}/deletion`): its channels the caller may see,
  /// with names and epochs, for the confirmation and the signature (e2ee.md §4.6.5, D7).
  fn space_deletion_preview(
    &self,
    space: SpaceId,
  ) -> impl Future<Output = Result<SpaceDeletionPreviewResponse, ApiError>>;
  fn create_space(
    &self,
    request: &CreateSpaceRequest,
  ) -> impl Future<Output = Result<SpaceResponse, ApiError>>;
  fn update_space(
    &self,
    space: SpaceId,
    request: &UpdateSpaceRequest,
  ) -> impl Future<Output = Result<SpaceResponse, ApiError>>;
  fn list_categories(&self, space: SpaceId)
  -> impl Future<Output = Result<ListCategoriesResponse, ApiError>>;
  fn create_category(
    &self,
    space: SpaceId,
    request: &CreateCategoryRequest,
  ) -> impl Future<Output = Result<CategoryResponse, ApiError>>;
  fn update_category(
    &self,
    space: SpaceId,
    category: CategoryId,
    request: &UpdateCategoryRequest,
  ) -> impl Future<Output = Result<CategoryResponse, ApiError>>;
  fn delete_category(
    &self,
    space: SpaceId,
    category: CategoryId,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// Invites someone by email to a space, as member or guest.
  fn create_invite(
    &self,
    space: SpaceId,
    request: &CreateInviteRequest,
  ) -> impl Future<Output = Result<InviteResponse, ApiError>>;
  /// Pending invitations of a space (`GET /spaces/{id}/invites`, member managers only).
  fn list_invites(&self, space: SpaceId) -> impl Future<Output = Result<ListInvitesResponse, ApiError>>;
  /// Withdraws a pending invitation (`DELETE /spaces/{id}/invites/{invite}`).
  fn delete_invite(&self, space: SpaceId, invite: InviteId) -> impl Future<Output = Result<(), ApiError>>;
  /// Sends a pending invitation's e-mail again (`POST /spaces/{id}/invites/{invite}/resend`).
  fn resend_invite(&self, space: SpaceId, invite: InviteId) -> impl Future<Output = Result<(), ApiError>>;
  /// Changes a space member's role (`PATCH /spaces/{id}/members/{user}`).
  fn update_space_member(
    &self,
    space: SpaceId,
    user: UserId,
    request: &UpdateSpaceMemberRequest,
  ) -> impl Future<Output = Result<SpaceMemberResponse, ApiError>>;
  /// Removes someone from a space and its channels (`DELETE /spaces/{id}/members/{user}`).
  fn remove_space_member(&self, space: SpaceId, user: UserId) -> impl Future<Output = Result<(), ApiError>>;
  /// A member's role, or the caller's own preferences (favorite, notification level).
  fn update_member(
    &self,
    conversation: ConversationId,
    user: UserId,
    request: &UpdateConversationMemberRequest,
  ) -> impl Future<Output = Result<(), ApiError>>;
  fn set_read_position(
    &self,
    conversation: ConversationId,
    request: &SetReadPositionRequest,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// Adds reaction messages to those the caller saw (`PUT /conversations/{id}/reactions-seen`).
  fn mark_reactions_seen(
    &self,
    conversation: ConversationId,
    request: &teamcraft_proto::MarkReactionsSeenRequest,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// Moves the caller's read position in a followed thread forward (`PUT /conversations/{id}/threads/{id}/read`).
  fn set_thread_read(
    &self,
    conversation: ConversationId,
    thread: teamcraft_proto::ThreadId,
    request: &teamcraft_proto::SetThreadReadRequest,
  ) -> impl Future<Output = Result<(), ApiError>>;
  fn set_presence(&self, request: &SetPresenceRequest) -> impl Future<Output = Result<(), ApiError>>;
  /// Sets the caller's custom status (`PUT /me/status`); replaces the previous one.
  fn set_custom_status(
    &self,
    request: &teamcraft_proto::SetCustomStatusRequest,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// Clears the caller's custom status (`DELETE /me/status`).
  fn clear_custom_status(&self) -> impl Future<Output = Result<(), ApiError>>;
  /// Presence and last seen of some people (`GET /presence`, at most 200).
  fn list_presence(&self, users: &[UserId]) -> impl Future<Output = Result<ListPresenceResponse, ApiError>>;
  /// The caller's privacy choices (`GET /me/privacy`).
  fn get_privacy(&self) -> impl Future<Output = Result<PrivacyResponse, ApiError>>;
  fn put_privacy(
    &self,
    request: &UpdatePrivacyRequest,
  ) -> impl Future<Output = Result<PrivacyResponse, ApiError>>;
  /// The caller's calls, newest first (`GET /calls/history`).
  fn list_call_history(
    &self,
    query: &ListCallHistoryQuery,
  ) -> impl Future<Output = Result<ListCallHistoryResponse, ApiError>>;
  /// A token to join the conversation's call on the SFU (starts the call if none runs).
  fn create_call_join_token(
    &self,
    conversation: ConversationId,
    request: &CreateCallJoinTokenRequest,
  ) -> impl Future<Output = Result<CallJoinTokenResponse, ApiError>>;
  /// A ticket for measuring this device's link to the SFU before joining (#1959,
  /// `POST /calls/probe-ticket`). Starts nothing.
  fn create_call_probe_ticket(
    &self,
    request: &CreateCallProbeTicketRequest,
  ) -> impl Future<Output = Result<CallProbeTicketResponse, ApiError>>;

  /// The call running in the conversation (`GET /conversations/{id}/call`), `None` if none runs.
  /// Unlike a join token it never starts one.
  fn running_call(
    &self,
    conversation: ConversationId,
  ) -> impl Future<Output = Result<Option<CallStateResponse>, ApiError>>;

  /// The calls running in the user's conversations (`GET /calls`, issue #976). `None` from a server
  /// without the endpoint.
  fn running_calls(&self) -> impl Future<Output = Result<Option<Vec<CallStateResponse>>, ApiError>>;

  /// "Meet now" (`POST /meetings/instant`); `invitees` become members of its chat.
  fn create_instant_meeting(
    &self,
    request: &CreateInstantMeetingRequest,
  ) -> impl Future<Output = Result<MeetingResponse, ApiError>>;

  /// Cancels a meeting the user organizes (`DELETE /meetings/{id}`).
  fn cancel_meeting(&self, meeting: MeetingId) -> impl Future<Output = Result<(), ApiError>>;

  /// The user's meetings in a time range, series expanded (`GET /meetings`): the calendar shows
  /// the ones it has no entry of (docs/calendar.md §6.1).
  fn list_meetings(
    &self,
    query: &teamcraft_proto::ListMeetingsQuery,
  ) -> impl Future<Output = Result<teamcraft_proto::ListMeetingsResponse, ApiError>>;

  /// The user's answer to a meeting (`PUT /meetings/{id}/rsvp`).
  fn set_meeting_rsvp(
    &self,
    meeting: MeetingId,
    status: teamcraft_proto::RsvpStatus,
  ) -> impl Future<Output = Result<(), ApiError>>;

  /// Publishes the organizer-signed admitters of the meeting whose chat this is
  /// (`PUT /conversations/{id}/meeting-admitters`, the organizer only); `409` when the server
  /// holds the same or a newer sequence.
  fn put_meeting_admitters(
    &self,
    conversation: ConversationId,
    request: &PutMeetingAdmittersRequest,
  ) -> impl Future<Output = Result<(), ApiError>>;

  /// The newest admitters the organizer published (`GET /conversations/{id}/meeting-admitters`,
  /// members of the meeting chat); `404` before the first. Unverified: the caller checks the
  /// signature.
  fn meeting_admitters(
    &self,
    conversation: ConversationId,
  ) -> impl Future<Output = Result<MeetingAdmittersResponse, ApiError>>;

  /// Publishes an organizer-signed host list of the meeting whose chat this is
  /// (`PUT /conversations/{id}/meeting-hosts`, the organizer only, #1720); one naming another
  /// organizer hands the meeting over. `409` when the server holds the same or a newer sequence.
  fn put_meeting_hosts(
    &self,
    conversation: ConversationId,
    request: &PutMeetingHostsRequest,
  ) -> impl Future<Output = Result<(), ApiError>>;

  /// Every handover and the newest host list (`GET /conversations/{id}/meeting-hosts`, members of
  /// the meeting chat), oldest first; empty before the first. Unverified: the caller follows them
  /// from the key it trusts.
  fn meeting_hosts(
    &self,
    conversation: ConversationId,
  ) -> impl Future<Output = Result<MeetingHostsResponse, ApiError>>;

  /// Declines the conversation's ringing call (#2500); idempotent, `call_not_found` once it is over.
  fn decline_call(
    &self,
    conversation: ConversationId,
    request: &DeclineCallRequest,
  ) -> impl Future<Output = Result<(), ApiError>>;

  /// Moves the conversation's call into a meeting the user started for it (docs/meetings.md).
  fn move_call(
    &self,
    conversation: ConversationId,
    request: &MoveCallRequest,
  ) -> impl Future<Output = Result<(), ApiError>>;

  fn send_message(
    &self,
    conversation: ConversationId,
    request: &SendMessageRequest,
  ) -> impl Future<Output = Result<MessageResponse, ApiError>>;
  /// The import account pre-provisions accounts by user name (admin.md §3.8).
  fn provision_users(
    &self,
    request: &ProvisionUsersRequest,
  ) -> impl Future<Output = Result<ProvisionUsersResponse, ApiError>>;
  /// The import account opens a DM or somebody's notes as a member that is no participant.
  fn import_dm(
    &self,
    request: &ImportDmRequest,
  ) -> impl Future<Output = Result<ConversationResponse, ApiError>>;
  /// The import account stores a batch of imported messages (e2ee.md §4.10).
  fn import_messages(
    &self,
    conversation: ConversationId,
    request: &ImportMessagesRequest,
  ) -> impl Future<Output = Result<ImportMessagesResponse, ApiError>>;
  /// The import account sets a member's read position, favourite and mute.
  fn set_import_member_state(
    &self,
    conversation: ConversationId,
    user: UserId,
    request: &ImportMemberStateRequest,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// The import account marks a conversation's import as finished.
  fn finish_import(&self, conversation: ConversationId) -> impl Future<Output = Result<(), ApiError>>;
  /// Every space of the instance, by ID and name (admins).
  fn admin_space_names(&self) -> impl Future<Output = Result<Vec<(SpaceId, String)>, ApiError>>;
  /// Every channel of a space, also private ones, by ID and name (admins).
  fn admin_channel_names(
    &self,
    space: SpaceId,
  ) -> impl Future<Output = Result<Vec<(ConversationId, Option<String>)>, ApiError>>;
  /// The account with exactly this identity provider user name, if the server knows it (admins).
  fn admin_find_user(&self, username: &str) -> impl Future<Output = Result<Option<UserId>, ApiError>>;
  fn list_messages(
    &self,
    conversation: ConversationId,
    query: &ListMessagesQuery,
  ) -> impl Future<Output = Result<ListMessagesResponse, ApiError>>;

  /// Sets the server's pin flag (pinned messages survive retention). Members learn about pins from
  /// the encrypted pin message.
  fn set_message_pinned(
    &self,
    conversation: ConversationId,
    message: MessageId,
    is_pinned: bool,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// Opens the ballot box of the user's anonymous poll `message` (e2ee.md §4.12.1).
  fn open_ballot_box(
    &self,
    conversation: ConversationId,
    message: MessageId,
    request: &teamcraft_proto::OpenBallotBoxRequest,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// The ballot box of the anonymous poll `message` as the user sees it.
  fn ballot_box(
    &self,
    conversation: ConversationId,
    message: MessageId,
  ) -> impl Future<Output = Result<teamcraft_proto::BallotBoxResponse, ApiError>>;
  /// Hands in the user's sealed ballot, replacing an earlier one, or withdraws it with `None`.
  fn set_ballot(
    &self,
    conversation: ConversationId,
    message: MessageId,
    maybe_request: Option<&teamcraft_proto::CastBallotRequest>,
  ) -> impl Future<Output = Result<teamcraft_proto::BallotBoxResponse, ApiError>>;
  /// Closes the ballot box of the anonymous poll `message`.
  fn close_ballot_box(
    &self,
    conversation: ConversationId,
    message: MessageId,
  ) -> impl Future<Output = Result<teamcraft_proto::BallotBoxResponse, ApiError>>;
  /// Confirms having read a message that asked for acknowledgement.
  fn acknowledge_message(
    &self,
    conversation: ConversationId,
    message: MessageId,
  ) -> impl Future<Output = Result<(), ApiError>>;

  /// Followed threads, most recently active first (`GET /threads`).
  fn list_threads(
    &self,
    query: &ListThreadsQuery,
  ) -> impl Future<Output = Result<ListThreadsResponse, ApiError>>;
  /// Unread and mention counts (`GET /unread`).
  fn unread(&self) -> impl Future<Output = Result<UnreadResponse, ApiError>>;
  /// Where each of the user's conversations and spaces stands (`GET /sync/heads`, issue #714); a
  /// bare 404 from a server older than the endpoint.
  fn sync_heads(&self) -> impl Future<Output = Result<SyncHeadsResponse, ApiError>>;

  /// How far the other members of a DM or group DM read (`GET /conversations/{id}/read-receipts`).
  fn read_receipts(
    &self,
    conversation: ConversationId,
  ) -> impl Future<Output = Result<teamcraft_proto::ReadReceiptsResponse, ApiError>>;

  fn post_mls_commit(
    &self,
    conversation: ConversationId,
    request: &PostMlsCommitRequest,
  ) -> impl Future<Output = Result<PostMlsCommitResponse, ApiError>>;
  /// Continues a strict channel's group from `request.epoch` with this admin's commit
  /// (`POST /conversations/{id}/mls/rewind`, e2ee.md §4.6.2, D4).
  fn rewind_mls(
    &self,
    conversation: ConversationId,
    request: &PostMlsCommitRequest,
  ) -> impl Future<Output = Result<PostMlsCommitResponse, ApiError>>;
  fn post_mls_message(
    &self,
    conversation: ConversationId,
    request: &PostMlsMessageRequest,
  ) -> impl Future<Output = Result<MlsMessageResponse, ApiError>>;
  fn list_mls_messages(
    &self,
    conversation: ConversationId,
    query: &ListMlsMessagesQuery,
  ) -> impl Future<Output = Result<ListMlsMessagesResponse, ApiError>>;
  fn list_welcomes(
    &self,
    device: DeviceId,
    query: &ListMlsMessagesQuery,
  ) -> impl Future<Output = Result<ListMlsMessagesResponse, ApiError>>;
  /// The group's epoch and what its members told the server about its strict roles
  /// (`GET /conversations/{id}/mls/strict`, e2ee.md §4.6.2): for a workspace admin outside the
  /// group who signs a roles change. A hint, never a decision. With `after`, a page of the signed
  /// roles changes since that version, for a device that fell out; it verifies them itself.
  fn mls_strict_hint(
    &self,
    conversation: ConversationId,
    query: &teamcraft_proto::MlsStrictHintQuery,
  ) -> impl Future<Output = Result<teamcraft_proto::MlsStrictHintResponse, ApiError>>;
  /// The group information for the group's current epoch (a new device joins with it).
  fn mls_group_info(
    &self,
    conversation: ConversationId,
  ) -> impl Future<Output = Result<teamcraft_proto::MlsGroupInfoResponse, ApiError>>;
  fn put_mls_group_info(
    &self,
    conversation: ConversationId,
    request: &teamcraft_proto::PutMlsGroupInfoRequest,
  ) -> impl Future<Output = Result<(), ApiError>>;

  fn put_key_bag(&self, request: &PutKeyBagRequest)
  -> impl Future<Output = Result<KeyBagResponse, ApiError>>;
  fn key_bag(&self) -> impl Future<Output = Result<KeyBagResponse, ApiError>>;

  /// Everything the server holds about the user that it can read (`GET /me/personal-data`), for
  /// their data export (docs/data-export.md).
  fn personal_data(&self) -> impl Future<Output = Result<PersonalDataResponse, ApiError>>;
  /// One page of what happened to the user's account (`GET /me/security-log`), newest first.
  fn security_log(&self, query: &ListAuditQuery)
  -> impl Future<Output = Result<ListAuditResponse, ApiError>>;

  /// "Send later" (docs/scheduled-messages.md).
  fn schedule_message(
    &self,
    conversation: ConversationId,
    request: &ScheduleMessageRequest,
  ) -> impl Future<Output = Result<ScheduledMessageResponse, ApiError>>;
  fn list_scheduled_messages(&self) -> impl Future<Output = Result<ListScheduledMessagesResponse, ApiError>>;
  fn update_scheduled_message(
    &self,
    id: ScheduledMessageId,
    request: &UpdateScheduledMessageRequest,
  ) -> impl Future<Output = Result<ScheduledMessageResponse, ApiError>>;
  fn cancel_scheduled_message(&self, id: ScheduledMessageId) -> impl Future<Output = Result<(), ApiError>>;
  fn send_scheduled_message(
    &self,
    id: ScheduledMessageId,
  ) -> impl Future<Output = Result<SendScheduledMessageResponse, ApiError>>;

  /// The session's tokens from the identity provider, for role signing (e2ee.md §3.1.3). `None` where
  /// there is no such session (a local account, an app that doesn't hand them over).
  fn provider_tokens(&self) -> Option<ProviderTokens> {
    None
  }
  /// How far the server's clock runs ahead of this device's system clock, from the `Date` of its
  /// newest answer (robustness.md, "Time"); `None` before any answer named one.
  fn server_clock_offset_ms(&self) -> Option<i64> {
    None
  }
  /// Asks the app to get a new ID token soon: the attribute it should name was just written.
  fn ask_for_new_id_token(&self) {}
  /// Publishes this user's newest ID token for the owners' apps.
  fn put_role_evidence(
    &self,
    request: &teamcraft_proto::PutRoleEvidenceRequest,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// Stores the provider's attestation of this user's current identity key (e2ee.md §3.1).
  fn put_identity_key_attestation(
    &self,
    request: &teamcraft_proto::PutIdentityKeyAttestationRequest,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// What owners' apps verify (owners only).
  fn list_role_evidence(
    &self,
  ) -> impl Future<Output = Result<teamcraft_proto::ListRoleEvidenceResponse, ApiError>>;

  /// Entries of the roster or policy log after `query.maybe_after`, oldest first.
  fn list_workspace_log(
    &self,
    kind: &WorkspaceLogKind,
    query: &ListWorkspaceLogQuery,
  ) -> impl Future<Output = Result<ListWorkspaceLogResponse, ApiError>>;
  /// Appends an owner-signed entry (owners only).
  fn append_workspace_log(
    &self,
    kind: &WorkspaceLogKind,
    request: &AppendWorkspaceLogRequest,
  ) -> impl Future<Output = Result<WorkspaceLogEntryResponse, ApiError>>;

  /// Entries of a channel's signed role log after `query.maybe_after`, oldest first (issue #380).
  fn list_channel_role_log(
    &self,
    conversation: ConversationId,
    query: &teamcraft_proto::ListChannelRoleLogQuery,
  ) -> impl Future<Output = Result<teamcraft_proto::ListChannelRoleLogResponse, ApiError>>;
  /// Appends an entry to a channel's role log (needs `manage_channel_roles`).
  fn append_channel_role_log(
    &self,
    conversation: ConversationId,
    request: &teamcraft_proto::AppendChannelRoleLogRequest,
  ) -> impl Future<Output = Result<teamcraft_proto::ChannelRoleLogEntryResponse, ApiError>>;

  /// Announces an attachment upload; returns the presigned upload URL.
  fn create_attachment(
    &self,
    request: &CreateAttachmentRequest,
  ) -> impl Future<Output = Result<CreateAttachmentResponse, ApiError>>;
  fn complete_attachment(
    &self,
    attachment: AttachmentId,
  ) -> impl Future<Output = Result<AttachmentResponse, ApiError>>;
  /// Announces a large upload that goes up in parts ([`Self::presign_attachment_part`]).
  fn create_multipart_attachment(
    &self,
    request: &CreateAttachmentRequest,
  ) -> impl Future<Output = Result<CreateMultipartAttachmentResponse, ApiError>>;
  fn presign_attachment_part(
    &self,
    attachment: AttachmentId,
    request: &PresignAttachmentPartRequest,
  ) -> impl Future<Output = Result<AttachmentPartUrlResponse, ApiError>>;
  fn complete_multipart_attachment(
    &self,
    attachment: AttachmentId,
    request: &CompleteMultipartAttachmentRequest,
  ) -> impl Future<Output = Result<AttachmentResponse, ApiError>>;
  /// Gives up an unfinished upload (cancelled) or a file of an unsent draft (removed from it): the
  /// server frees its parts or object.
  fn abandon_attachment(&self, attachment: AttachmentId) -> impl Future<Output = Result<(), ApiError>>;
  /// Keeps a file of the user's unsent draft as it is sent (#1220): the server no longer deletes it
  /// with the draft. 404 when the server no longer has it.
  fn keep_attachment(&self, attachment: AttachmentId) -> impl Future<Output = Result<(), ApiError>>;
  fn download_attachment(
    &self,
    attachment: AttachmentId,
  ) -> impl Future<Output = Result<AttachmentDownloadResponse, ApiError>>;
  /// Announces the upload of one of the user's own call backgrounds; returns the presigned URL.
  fn create_background_upload(
    &self,
    request: &CreateBackgroundUploadRequest,
  ) -> impl Future<Output = Result<CreateBackgroundUploadResponse, ApiError>>;
  fn complete_background_upload(
    &self,
    background: BackgroundId,
  ) -> impl Future<Output = Result<(), ApiError>>;
  fn download_background(
    &self,
    background: BackgroundId,
  ) -> impl Future<Output = Result<BackgroundDownloadResponse, ApiError>>;
  fn delete_background(&self, background: BackgroundId) -> impl Future<Output = Result<(), ApiError>>;
  /// Admins: announces an organization background (stored unencrypted, hash in the policy).
  fn create_org_background_upload(
    &self,
    request: &CreateOrgBackgroundUploadRequest,
  ) -> impl Future<Output = Result<CreateOrgBackgroundUploadResponse, ApiError>>;
  fn complete_org_background_upload(
    &self,
    background: OrgBackgroundId,
  ) -> impl Future<Output = Result<(), ApiError>>;
  fn download_org_background(
    &self,
    background: OrgBackgroundId,
  ) -> impl Future<Output = Result<OrgBackgroundDownloadResponse, ApiError>>;
  fn delete_org_background(&self, background: OrgBackgroundId) -> impl Future<Output = Result<(), ApiError>>;
  /// Uploads an encrypted blob to a presigned URL (object storage, not the API).
  fn put_blob(&self, url: &str, bytes: Vec<u8>) -> impl Future<Output = Result<(), ApiError>>;
  /// [`Self::put_blob`] as a request of its own, for the host to drive beside its loop, counting
  /// the bytes sent into `sent`. Dropping it stops the upload.
  fn put_blob_detached(&self, url: &str, bytes: Vec<u8>, sent: ByteCounter) -> DetachedRequest;
  /// Uploads one part of an upload in parts to its presigned URL, adding the bytes sent to `sent`;
  /// resolves to the `ETag` the storage answered with. Dropping it stops the upload.
  fn put_part_detached(&self, url: &str, bytes: Vec<u8>, sent: ByteCounter) -> DetachedPart;
  /// [`Self::get_blob_capped`] (or uncapped) as a request of its own, counting the bytes received
  /// into `received`. Dropping it stops the download.
  fn get_blob_detached(
    &self,
    url: &str,
    maybe_max_bytes: Option<u64>,
    received: ByteCounter,
  ) -> DetachedDownload;
  /// Downloads a blob from byte `start` on (an HTTP `Range` request), as a request of its own
  /// whose pieces the caller writes away as they arrive. A `start` at or past the end yields no
  /// pieces. Stops with a network error once a piece takes longer than the stall timeout.
  #[cfg(not(target_arch = "wasm32"))]
  fn get_blob_from_detached(&self, url: &str, start: u64) -> DetachedRange;
  /// Downloads bytes `start..end` of a blob (an HTTP `Range` request) as a request of its own, for
  /// playing a video while it streams. Exactly those bytes or an error: a storage that ignores the
  /// range, or answers fewer or more bytes, fails.
  fn get_blob_range_detached(&self, url: &str, start: u64, end: u64) -> DetachedDownload;
  /// Downloads an encrypted blob from a presigned URL.
  fn get_blob(&self, url: &str) -> impl Future<Output = Result<Vec<u8>, ApiError>>;
  /// Like [`Self::get_blob`], but stops reading (and fails) once the blob grows past `max_bytes`,
  /// so a hostile server or storage can't make the client buffer an unbounded download.
  fn get_blob_capped(&self, url: &str, max_bytes: u64) -> impl Future<Output = Result<Vec<u8>, ApiError>>;
  /// Makes an attachment downloadable without an account (`POST /shares`; the request names the attachment).
  fn create_share_link(
    &self,
    attachment: AttachmentId,
    request: &CreateShareLinkRequest,
  ) -> impl Future<Output = Result<ShareLinkResponse, ApiError>>;
  /// Stops a share link from working (`DELETE /shares/{id}`).
  fn revoke_share_link(&self, share_id: &str) -> impl Future<Output = Result<(), ApiError>>;
  /// The caller's share links with their download counts (`GET /shares`).
  fn list_share_links(&self) -> impl Future<Output = Result<ListShareLinksResponse, ApiError>>;
  fn register_push(
    &self,
    device: DeviceId,
    request: &RegisterPushRequest,
  ) -> impl Future<Output = Result<(), ApiError>>;
  /// Removes the device's push registration (`DELETE /devices/{id}/push`).
  fn unregister_push(&self, device: DeviceId) -> impl Future<Output = Result<(), ApiError>>;
  /// Asks the server to send a test wake-up to the device (`POST /devices/{id}/push/test`).
  fn send_test_push(&self, device: DeviceId) -> impl Future<Output = Result<TestPushResponse, ApiError>>;
  /// Push service and delivery counts of the user's own devices (`GET /me/push-health`).
  fn my_push_health(&self) -> impl Future<Output = Result<PushHealthResponse, ApiError>>;
  /// The user's notification settings (`GET /me/notification-settings`).
  fn notification_settings(&self) -> impl Future<Output = Result<NotificationSettings, ApiError>>;
  /// How the server reaches its push gateway (`GET /push/gateway`), for sealing device tokens.
  fn push_gateway(&self) -> impl Future<Output = Result<PushGatewayResponse, ApiError>>;
  /// The key browsers subscribe to Web Push with (`GET /push/web-key`).
  fn web_push_key(&self) -> impl Future<Output = Result<WebPushKeyResponse, ApiError>>;
  /// The public information of a push gateway (`GET /v1/info`, no account): its token key. Asked
  /// of the gateway itself, never through the server, so a server can't substitute a key.
  fn gateway_info(&self, gateway_url: &str) -> impl Future<Output = Result<GatewayInfoResponse, ApiError>>;
  /// The server's version and the oldest app it supports (`GET /client-compatibility`, no
  /// account): whether new channels are founded anchored (e2ee.md §4.6.5, D2).
  fn client_compatibility(&self) -> impl Future<Output = Result<ClientCompatibilityResponse, ApiError>>;
  /// Ends a sealed device token at its gateway (`POST /v1/tokens/revoke`, no account).
  fn revoke_gateway_token(
    &self,
    gateway_url: &str,
    sealed_token: &[u8],
  ) -> impl Future<Output = Result<(), ApiError>>;

  /// Opens the gateway WebSocket. The caller runs the hello/identify handshake.
  fn connect_gateway(&self) -> impl Future<Output = Result<Self::Gateway, ApiError>>;
  /// Opens the device-linking relay (`/api/v1/rendezvous`). The caller sends `join` first.
  fn connect_rendezvous(&self) -> impl Future<Output = Result<Self::Rendezvous, ApiError>>;
  /// The token for the gateway's `identify`/`resume` frame.
  fn gateway_token(&self) -> impl Future<Output = Result<String, ApiError>>;
  /// The DPoP proof for a WebSocket's first frame that carries `token`, for `GET` on `path` (e2ee.md
  /// §3.1.2); `None` for a token that isn't bound to a key, or where the app has no key.
  fn first_frame_proof(
    &self,
    _path: &str,
    _token: &str,
  ) -> impl Future<Output = Result<Option<String>, ApiError>> {
    std::future::ready(Ok(None))
  }
  /// The nonce of a `dpop_nonce` frame, for the next proof.
  fn note_dpop_nonce(&self, _nonce: &str) {}
}

/// One open gateway connection.
pub trait GatewayConnection {
  fn send(&mut self, message: &GatewayClientMessage) -> impl Future<Output = Result<(), ApiError>>;
  /// The next frame; `None` once the connection is closed.
  fn receive(&mut self) -> impl Future<Output = Option<Result<GatewayServerMessage, ApiError>>>;
}

/// One open device-linking relay connection (docs/gateway.md, "Device-linking relay").
pub trait RendezvousConnection {
  /// A text control frame (`join`).
  fn send_control(&mut self, message: &RendezvousClientMessage)
  -> impl Future<Output = Result<(), ApiError>>;
  /// A binary frame, relayed verbatim to the other device.
  fn send_binary(&mut self, frame: Vec<u8>) -> impl Future<Output = Result<(), ApiError>>;
  /// The next frame; `None` once the connection is closed.
  fn receive(&mut self) -> impl Future<Output = Option<Result<RendezvousFrame, ApiError>>>;
}

/// What arrives on the relay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RendezvousFrame {
  Control(RendezvousServerMessage),
  Binary(Vec<u8>),
}

/// What answered instead of the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Interception {
  /// A login or terms page of the network (hotel, train, guest Wi-Fi): an HTML page where the API
  /// answers JSON, a redirect to another site, or HTTP 511.
  CaptivePortal,
  /// The TLS certificate isn't trusted: usually a proxy that inspects encrypted traffic with a
  /// company CA this device doesn't trust.
  UntrustedCertificate,
  /// The server keeps refusing this device's DPoP proofs: something on the way changes requests or
  /// strips headers, or the server doesn't know the address it is reached on (operations.md).
  ProofRefused,
}

impl std::fmt::Display for Interception {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(match self {
      Self::CaptivePortal => "captive portal",
      Self::UntrustedCertificate => "untrusted certificate",
      Self::ProofRefused => "refused proof",
    })
  }
}

/// Whether an HTTP status without the server's own error body means the server is out of reach
/// rather than refusing the request: a proxy or load balancer in front of it answers 502 (bad
/// gateway), 503 (unavailable) or 504 (gateway timeout) while the server restarts or is down. The
/// same request succeeds once it is back. A 503 with the server's error body is the server itself
/// (a storage outage, with `Retry-After`): it is up, and that stays a refusal.
pub fn is_unreachable_status(status: u16) -> bool {
  matches!(status, 502..=504)
}

/// Longest `Retry-After` a client honours; a longer one (or a hostile server) waits this long.
pub const MAX_RETRY_AFTER: std::time::Duration = std::time::Duration::from_secs(10 * 60);

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
  /// The server could not be reached; the request may be retried later.
  #[error("network error: {0}")]
  Network(String),
  /// Something on the way answered instead of the server: a captive portal or a TLS-intercepting
  /// proxy (issue #157). Retried like [`Self::Network`]; the UI says what the user can do.
  #[error("the network intercepted the connection ({kind}): {detail}")]
  Intercepted { kind: Interception, detail: String },
  /// The sign-in is bound to a key this device doesn't have any more (e2ee.md §3.1.2): the user has
  /// to sign in again, and is told why.
  #[error("the key this sign-in is bound to is gone")]
  BoundKeyLost,
  #[error("server answered {status}: {}", .maybe_body.as_ref().map_or("", |body| body.message.as_str()))]
  Status {
    status: u16,
    maybe_body: Option<ErrorBody>,
    /// How long the server asked to wait (`Retry-After` in seconds, e.g. on a storage outage),
    /// capped at [`MAX_RETRY_AFTER`].
    maybe_retry_after: Option<std::time::Duration>,
  },
  #[error("unreadable server response: {0}")]
  Decode(String),
  #[error("gateway protocol error: {0}")]
  Gateway(String),
  #[error("no access token: {0}")]
  Token(String),
  /// The identity provider refused the app's refresh token (`invalid_grant`): the sign-in has
  /// ended for good and the user has to sign in again (issue #883). Set by the app's token source,
  /// never by a server answer.
  #[error("the sign-in has expired at the identity provider")]
  SignInExpired,
  #[error("not supported on this platform yet: {0}")]
  Unsupported(&'static str),
  /// A downloaded blob was larger than it may be.
  #[error("the download is larger than {max_bytes} bytes")]
  BlobTooLarge { max_bytes: u64 },
  /// The server URL is not `https://` (plain `http://` is only allowed to a loopback address, for
  /// development): no request or token is sent.
  #[error("the server address must use https: {0}")]
  InsecureServerUrl(String),
}

impl ApiError {
  pub fn error_code(&self) -> Option<&ErrorCode> {
    match self {
      Self::Status {
        maybe_body: Some(body),
        ..
      } => Some(&body.error_code),
      _ => None,
    }
  }

  /// Another member's commit won this epoch (first commit wins); fetch the backlog and rebase.
  pub fn is_epoch_conflict(&self) -> bool {
    self.error_code() == Some(&ErrorCode::EpochConflict)
  }

  pub fn is_version_conflict(&self) -> bool {
    self.error_code() == Some(&ErrorCode::VersionConflict)
  }

  pub fn is_not_found(&self) -> bool {
    matches!(self, Self::Status { status: 404, .. })
  }

  pub fn is_forbidden(&self) -> bool {
    matches!(self, Self::Status { status: 403, .. })
  }

  /// Any `409`: the server holds something that conflicts (e.g. a newer version).
  pub fn is_conflict(&self) -> bool {
    matches!(self, Self::Status { status: 409, .. })
  }

  /// The server can't be reached right now: offline, intercepted on the way, or a proxy in front of
  /// the server answered that the server is down (a restart, an update; [`is_unreachable_status`]). The shells show it as the
  /// connection state, not as a failed action; the request is retried.
  pub fn is_unreachable(&self) -> bool {
    match self {
      Self::Network(_) | Self::Intercepted { .. } => true,
      Self::Status {
        status,
        maybe_body: None,
        ..
      } => is_unreachable_status(*status),
      _ => false,
    }
  }

  /// What intercepted the connection, if something did.
  pub fn interception(&self) -> Option<Interception> {
    match self {
      Self::Intercepted { kind, .. } => Some(*kind),
      _ if self.is_proof_refusal() => Some(Interception::ProofRefused),
      _ => None,
    }
  }

  /// Worth retrying later without changing the request (offline, server overloaded, a captive
  /// portal the user has yet to sign in to).
  pub fn is_transient(&self) -> bool {
    match self {
      Self::Network(_) | Self::Intercepted { .. } => true,
      Self::Status { status, .. } => *status == 429 || *status >= 500 || self.is_proof_refusal(),
      _ => false,
    }
  }

  /// Worth retrying once the app has a fresh access token, too: after sleep the token has often
  /// expired before the app refreshed it. Queued work (outbox, uploads) waits instead of failing
  /// for good; the app handles the signed-out state itself.
  pub fn is_retry_later(&self) -> bool {
    self.is_transient() || self.is_sign_in_required()
  }

  /// No access token, the server refused it, or the account is deactivated or has no role left:
  /// retrying with the same token won't help, the user (or the app's token refresh) has to sign in
  /// again. Queued work of such an account waits for a reactivation or a role given back like for a
  /// new token, and the connection says why instead of retrying as if the network were down.
  pub fn is_sign_in_required(&self) -> bool {
    let is_refused = matches!(
      self,
      Self::Token(_) | Self::SignInExpired | Self::BoundKeyLost | Self::Status { status: 401, .. }
    );
    (is_refused && !self.is_proof_refusal()) || self.is_account_deactivated() || self.has_no_role_left()
  }

  /// The server refused the access token (401) and a new one can help: it expired during a suspend
  /// (issue #883). Not when the server said that a new token changes nothing: the session ended or
  /// timed out, the account is deleted or deactivated, or the proof was refused, not the token.
  pub fn is_refused_token(&self) -> bool {
    matches!(self, Self::Status { status: 401, .. })
      && !matches!(
        self.error_code(),
        Some(
          ErrorCode::SessionEnded
            | ErrorCode::SessionTimedOut
            | ErrorCode::AccountDeleted
            | ErrorCode::AccountDeactivated
            | ErrorCode::UseDpopNonce
            | ErrorCode::InvalidDpopProof
        )
      )
  }

  /// The server took the token and refused the DPoP proof with it, after the one retry
  /// (`use_dpop_nonce`, `invalid_dpop_proof`). Another sign-in wouldn't help: something on the way
  /// changes requests, or the server's public origin is wrong (operations.md). The session stays,
  /// and the connection tries again.
  pub fn is_proof_refusal(&self) -> bool {
    matches!(
      self.error_code(),
      Some(ErrorCode::UseDpopNonce | ErrorCode::InvalidDpopProof)
    )
  }

  /// The account is deactivated (suspended): nothing works until an admin reactivates it.
  pub fn is_account_deactivated(&self) -> bool {
    self.error_code() == Some(&ErrorCode::AccountDeactivated)
  }

  /// The identity provider lists no TeamCraft role for the account any more
  /// (`no_teamcraft_role`): nothing works until an admin gives one back.
  pub fn has_no_role_left(&self) -> bool {
    self.error_code() == Some(&ErrorCode::NoTeamcraftRole)
  }

  /// The wait the server asked for with `Retry-After`, if it did.
  pub fn retry_after(&self) -> Option<std::time::Duration> {
    match self {
      Self::Status {
        maybe_retry_after, ..
      } => *maybe_retry_after,
      _ => None,
    }
  }

  /// A refusal as the fake server and the tests make one.
  #[cfg(any(test, feature = "test-support"))]
  pub(crate) fn status(status: u16, code: ErrorCode, message: impl Into<String>) -> Self {
    Self::Status {
      status,
      maybe_body: Some(ErrorBody::new(code, message)),
      maybe_retry_after: None,
    }
  }
}

/// A `Retry-After` value in seconds, capped at [`MAX_RETRY_AFTER`]. The HTTP-date form is ignored:
/// it would rest on this device's clock (robustness.md, "Time"); the backoff applies instead.
pub(crate) fn parse_retry_after(value: &str) -> Option<std::time::Duration> {
  let seconds: u64 = value.trim().parse().ok()?;
  Some(std::time::Duration::from_secs(seconds).min(MAX_RETRY_AFTER))
}

#[cfg(test)]
mod tests {
  use std::time::Duration;

  use super::*;

  /// One try with a new token follows only where it can help (issue #883).
  #[test]
  fn a_refused_token_is_told_from_an_ended_session() {
    let refused = |maybe_code: Option<ErrorCode>| ApiError::Status {
      status: 401,
      maybe_body: maybe_code.map(|code| ErrorBody::new(code, "refused")),
      maybe_retry_after: None,
    };
    assert!(refused(None).is_refused_token());
    for code in [
      ErrorCode::SessionEnded,
      ErrorCode::SessionTimedOut,
      ErrorCode::AccountDeleted,
      ErrorCode::AccountDeactivated,
      ErrorCode::UseDpopNonce,
      ErrorCode::InvalidDpopProof,
    ] {
      assert!(!refused(Some(code.clone())).is_refused_token(), "{code:?}");
    }
    assert!(!ApiError::Token("not signed in".into()).is_refused_token());
    assert!(!ApiError::Network("down".into()).is_refused_token());
  }

  mod unreachable {
    use super::*;

    fn proxy_answer(status: u16) -> ApiError {
      ApiError::Status {
        status,
        maybe_body: None,
        maybe_retry_after: None,
      }
    }

    #[test]
    fn a_proxy_answering_for_a_server_that_is_down_is_unreachable() {
      for status in [502, 503, 504] {
        let error = proxy_answer(status);
        assert!(is_unreachable_status(status));
        assert!(error.is_unreachable(), "{status}");
        assert!(error.is_transient() && error.is_retry_later(), "{status}");
      }
    }

    #[test]
    fn other_statuses_are_answers_of_the_server() {
      for status in [400, 401, 403, 404, 409, 413, 429, 500, 501, 505, 511] {
        assert!(!is_unreachable_status(status), "{status}");
        assert!(!proxy_answer(status).is_unreachable(), "{status}");
      }
    }

    #[test]
    fn the_servers_own_unavailable_answer_is_a_refusal_not_unreachable() {
      // The server is up; its storage isn't (it says how long to wait).
      let error = ApiError::Status {
        status: 503,
        maybe_body: Some(ErrorBody::new(ErrorCode::Unavailable, "storage is down")),
        maybe_retry_after: Some(Duration::from_secs(30)),
      };
      assert!(!error.is_unreachable());
      assert!(error.is_transient());
    }

    #[test]
    fn no_connection_timeouts_and_interceptions_are_unreachable() {
      for error in [
        ApiError::Network("connection refused".into()),
        ApiError::Network("dns error: failed to lookup address".into()),
        ApiError::Network("connection reset by peer".into()),
        ApiError::Network("no answer within 30 s".into()),
        ApiError::Intercepted {
          kind: Interception::CaptivePortal,
          detail: "HTML".into(),
        },
      ] {
        assert!(error.is_unreachable(), "{error}");
      }
    }

    #[test]
    fn local_and_refusal_errors_are_not_unreachable() {
      for error in [
        ApiError::Decode("bad json".into()),
        ApiError::Token("none".into()),
        ApiError::SignInExpired,
        ApiError::BoundKeyLost,
        ApiError::status(403, ErrorCode::Forbidden, "no"),
      ] {
        assert!(!error.is_unreachable(), "{error}");
      }
    }
  }

  #[test]
  fn retry_after_is_read_in_seconds_capped_and_dates_are_ignored() {
    assert_eq!(parse_retry_after("30"), Some(Duration::from_secs(30)));
    assert_eq!(parse_retry_after(" 0 "), Some(Duration::ZERO));
    assert_eq!(parse_retry_after("999999999"), Some(MAX_RETRY_AFTER));
    assert_eq!(parse_retry_after("Wed, 21 Oct 2026 07:28:00 GMT"), None);
    assert_eq!(parse_retry_after("-5"), None);
    assert_eq!(parse_retry_after(""), None);
  }
}
