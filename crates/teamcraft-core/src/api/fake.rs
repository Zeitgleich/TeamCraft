//! An in-process stand-in for `teamcraft-server`, for tests of the sync engine.
//!
//! It mirrors the server's observable behaviour that the client depends on: snowflake IDs in
//! creation order, membership checks, atomic key package claims, the MLS queue with "first commit
//! per epoch wins", welcomes per device, key bag compare-and-swap, and gateway sessions with
//! sequence numbers and resume. It never looks inside payloads, like the real server. Tests can take
//! a client offline or drop its gateway to exercise retries and resume.
//!
//! This file holds the server's state and its types. The answers and the test knobs are split by
//! area into the modules below; `server_api` is the `ServerApi` implementation, which forwards the
//! longer answers to them.

mod calendars;
mod calls;
mod devices;
mod files;
mod gateway;
mod identity_resets;
mod knobs;
mod members;
mod messages;
mod org_recovery;
mod roles;
mod server_api;
mod state;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender};

use teamcraft_proto::{
  AddSpaceMemberRequest, AttachmentId, AuditEntryResponse, BackgroundId, Base64Bytes, CallId,
  CallStateResponse, CategoryId, CategoryResponse, ChannelMentions, ChannelRole, ChannelRoleLogEntryResponse,
  ConversationId, ConversationResponse, DeviceActivity, DeviceId, DeviceLinkRequest, DeviceListResponse,
  DeviceResponse, ErrorCode, ExpiringGuestResponse, GatewayEvent, GatewayServerMessage, Id, IdempotencyKey,
  IdentityKeyResponse, InviteResponse, KeyBagResponse, KeyPackageStatusResponse, ListMlsMessagesResponse,
  MeetingResponse, MessageId, MessageResponse, MlsMessageResponse, MoveCallRequest, MyMembership,
  NewSponsorshipResponse, NotificationLevel, NotificationSettings, OrgBackgroundId, PostMlsMessageRequest,
  PushGatewayBinding, RegisterPushRequest, ScheduledMessageResponse, SignedChannelDeletion,
  SignedSpaceDeletion, Snowflake, SpaceId, SpaceResponse, SpaceRole, StrictChainChange, ThreadFollowReason,
  ThreadId, ThreadSummary, UnreadResponse, UserGroupRoster, UserId, UserSummary, WorkspaceLogEntryResponse,
};

use super::{ApiError, DetachedDownload, DetachedPart, DetachedRequest, ProviderTokens, RendezvousFrame};
#[cfg(not(target_arch = "wasm32"))]
use super::{DetachedRange, RangedBlob};
use crate::clock::Clock;

const PAGE_SIZE: usize = 50;

/// People per directory answer (the server's default `max_directory_results`).
const DIRECTORY_PAGE: usize = 50;

const HEARTBEAT_INTERVAL_MS: u64 = 30_000;

/// The lifetime a relay reports on join, as the server's default.
pub const RELAY_TTL_SECS: u64 = 300;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// The server's default `limits.max_seen_reactions`.
const FAKE_MAX_SEEN_REACTIONS: usize = 200;

/// The server's defaults: key packages are handed out while they stay valid this long, and count as
/// "expiring soon" within the renewal window (e2ee.md §4.3).
const KEY_PACKAGE_MIN_VALIDITY_MS: i64 = 42 * DAY_MS;

const KEY_PACKAGE_RENEWAL_WINDOW_MS: i64 = 56 * DAY_MS;

/// The server's default lifetime of an admin's request to join a private channel.
const ADMIN_JOIN_REQUEST_MS: i64 = 7 * DAY_MS;

/// The seed of the fake gateway's token key, to open what the client sealed (tests).
pub const FAKE_GATEWAY_TOKEN_SEED: [u8; 32] = [0x42; 32];

/// The VAPID key the fake server hands to browsers (not a real key; browser tests fake the push service).
pub const FAKE_WEB_PUSH_KEY: &str = "fake-web-push-key";

/// The shared server state. Clone it to hand the same server to several clients.
#[derive(Clone, Default)]

pub struct FakeServer {
  state: Arc<Mutex<State>>,
}

/// One user's view of the server, as an authenticated client sees it.
#[derive(Clone)]
pub struct FakeServerApi {
  server: FakeServer,
  user: UserId,
}

pub struct FakeGateway {
  server: FakeServer,
  user: UserId,
  connection: u64,
  receiver: UnboundedReceiver<GatewayServerMessage>,
  /// The frame on its way over a slow link ([`FakeServer::slow_down_gateways`]) and when it
  /// arrives; kept here so a `receive` that is dropped and called again doesn't lose it.
  #[cfg(not(target_arch = "wasm32"))]
  maybe_late: Option<(GatewayServerMessage, tokio::time::Instant)>,
}

#[derive(Default)]
struct State {
  /// Calendars and their objects (docs/calendar.md §4).
  calendars: calendars::Calendars,
  org_recovery: org_recovery::OrgRecovery,
  identity_resets: identity_resets::IdentityResets,
  /// Published busy records per user and source (docs/calendar.md §6.3), and how many
  /// replacements each user sent.
  busy_records: BTreeMap<UserId, BTreeMap<teamcraft_proto::BusySourceKey, Vec<teamcraft_proto::BusyRecord>>>,
  busy_puts: BTreeMap<UserId, usize>,
  /// E-mail reminders registered, per user and entry (docs/calendar.md §8.2).
  email_reminders: BTreeMap<
    (
      UserId,
      teamcraft_proto::CalendarId,
      teamcraft_proto::CalendarEventId,
    ),
    Vec<teamcraft_proto::EmailReminderRegistration>,
  >,
  /// How many e-mail reminder replacements each user's devices sent.
  email_reminder_puts: BTreeMap<UserId, usize>,
  /// What `GET …/email-reminders/availability` answers; available when unset.
  maybe_email_reminder_availability: Option<teamcraft_proto::EmailReminderAvailability>,
  /// `GET /client-compatibility`'s minimum; `None`: `1.0.0`.
  maybe_minimum_client_version: Option<String>,
  /// `GET /user-groups/rosters` as a real server answers it.
  user_groups: Vec<UserGroupRoster>,
  /// The built-in `@admins` the rosters announce.
  admin_ids: Vec<UserId>,
  /// Users the groups are refused to (guests).
  user_groups_refused: HashSet<UserId>,
  /// The identity provider's tokens each user's app holds (e2ee.md §3.1.3).
  provider_tokens: HashMap<UserId, String>,
  provider_access_tokens: HashMap<UserId, String>,
  /// What users published, newest per user.
  role_evidence: BTreeMap<UserId, String>,
  /// What a hostile server adds to the list.
  forged_role_evidence: Vec<teamcraft_proto::RoleEvidenceEntry>,
  withdrawn_roles: Vec<teamcraft_proto::WithdrawnRole>,
  role_losses: Vec<teamcraft_proto::RoleLossEntry>,
  /// How often an app attached an attestation to its published identity key.
  attestation_uploads: usize,
  /// An older server: `PUT /me/identity-key/attestation` answers 404.
  lacks_attestation_endpoint: bool,
  next_id: i64,
  /// See [`FakeServer::challenge_first_frames`].
  first_frame_challenges: usize,
  noted_dpop_nonces: usize,
  /// See [`FakeServer::refuse_first_frame_proofs`].
  first_frame_proof_refusals: usize,
  /// `GET /sync/heads` answers a bare 404, like a server from before the endpoint (issue #714):
  /// a full sync then reads everything.
  lacks_sync_heads: bool,
  /// `…/role-log` answers 404, like a server from before signed channel roles (issue #380).
  lacks_role_log: bool,
  directory_searches: u64,
  /// Conversations whose history answers 403 (a removal the list doesn't show yet, a policy).
  forbidden_histories: HashSet<ConversationId>,
  /// Conversations whose member list answers with an unreadable response.
  broken_member_lists: HashSet<ConversationId>,
  /// Conversations whose read position writes answer 503.
  failing_read_positions: HashSet<ConversationId>,
  /// Reads of the workspace logs answer 503: all of them, or only those from the start.
  failing_workspace_log: Option<WorkspaceLogFailure>,
  /// Reads of role logs of these channels answer 503.
  failing_role_logs: HashSet<ConversationId>,
  /// Per reader and channel, the last role log version the server shows them: a withheld entry.
  withheld_role_logs: HashMap<(UserId, ConversationId), u64>,
  /// Per reader, the last workspace roster version the server shows them: withheld entries.
  withheld_rosters: HashMap<UserId, u64>,
  role_log_reads: HashMap<ConversationId, usize>,
  /// Roster entries after this version are shown only once a role log was read: as if they were
  /// published between the two reads.
  maybe_roster_shown_until_role_log_read: Option<u64>,
  /// Requests that read the workspace roster log, and the policy log.
  roster_log_reads: usize,
  policy_log_reads: usize,
  /// The next append to a role log answers 409, as if another admin got there first.
  is_next_role_append_in_conflict: bool,
  /// `PUT read-position` requests that arrived, to check that queued ones are sent once.
  read_position_writes: u64,
  /// `GET /threads` answered so far.
  thread_list_reads: u64,
  /// Meetings cancelled through the API, in order.
  cancelled_meetings: Vec<teamcraft_proto::MeetingId>,
  /// What `GET /meetings` lists (set by a test, [`FakeServer::set_listed_meetings`]).
  listed_meetings: Vec<MeetingResponse>,
  /// Answers given through the API, in order.
  meeting_answers: Vec<(teamcraft_proto::MeetingId, teamcraft_proto::RsvpStatus)>,
  /// The newest signed admitters of each meeting chat, as published (or swapped in by a test).
  meeting_admitters: HashMap<ConversationId, Vec<u8>>,
  /// The signed host lists of each meeting chat a checker follows: every handover and the newest.
  meeting_hosts: HashMap<ConversationId, Vec<Vec<u8>>>,
  /// The running call of each conversation (a new one after [`FakeServer::end_call`]).
  calls: HashMap<ConversationId, CallId>,
  /// Who is in each conversation's call, as the SFU reported it ([`FakeServer::join_call`]); a
  /// conversation is listed only while somebody is in its call.
  call_rosters: BTreeMap<ConversationId, CallStateResponse>,
  /// Instant meetings by the idempotency key they were created with.
  instant_meetings: HashMap<IdempotencyKey, MeetingResponse>,
  /// The start and end the server answers an instant meeting's create with (default: none).
  maybe_instant_times: Option<(i64, i64)>,
  /// Calls moved into a meeting (`move_call`), in order.
  call_moves: Vec<(ConversationId, MoveCallRequest)>,
  /// REST calls per user, also those that failed (tests about idle traffic).
  rest_calls: HashMap<UserId, u64>,
  message_lists: HashMap<UserId, u64>,
  /// Per user, the message list after which they fail as on a lost network
  /// ([`FakeServer::cut_message_lists_after`]).
  message_list_cuts: HashMap<UserId, u64>,
  users: BTreeMap<UserId, UserSummary>,
  devices: BTreeMap<DeviceId, Device>,
  identity_keys: HashMap<UserId, IdentityKeyResponse>,
  key_packages: HashMap<DeviceId, KeyPackages>,
  space: Option<SpaceId>,
  conversations: BTreeMap<ConversationId, Conversation>,
  welcomes: Vec<MlsMessageResponse>,
  key_bags: HashMap<UserId, KeyBagResponse>,
  /// What happened to each user's account (`GET /me/security-log`), oldest first.
  security_logs: HashMap<UserId, Vec<AuditEntryResponse>>,
  /// Held messages with their owners; the real rules are tested against the real server.
  scheduled: Vec<(UserId, ScheduledMessageResponse)>,
  next_scheduled: i64,
  /// Scripted answers to `update_scheduled_message`: always, or for the next one only.
  scheduled_update_failure: Option<(u16, ErrorCode)>,
  next_scheduled_update_failure: Option<(u16, ErrorCode)>,
  scheduled_update_attempts: u64,
  device_lists: HashMap<UserId, DeviceListResponse>,
  sessions: HashMap<String, Session>,
  offline_users: HashSet<UserId>,
  /// Users whose blob uploads the network refuses (a browser's CSP, a proxy) while REST works.
  blob_refused_users: HashSet<UserId>,
  maybe_upload_urls_expire_at_ms: Option<i64>,
  /// Users whose REST calls fail while their gateway still connects.
  rest_failing_users: HashSet<UserId>,
  /// Users the server answers 503 with this `Retry-After` (seconds): a dependency outage or a
  /// restart behind the proxy (`set_unavailable`).
  unavailable_users: HashMap<UserId, u64>,
  /// Users whose REST calls get 429 with this `Retry-After` (seconds).
  rate_limited_users: HashMap<UserId, u64>,
  /// Gateway connects answered with that 503.
  unavailable_connects: u64,
  /// Users whose access token the server rejects (401), as after an expired session.
  signed_out_users: HashSet<UserId>,
  /// Users the identity provider lists no role for any more: REST 403 and a refused handshake,
  /// both `no_teamcraft_role` (`set_without_role`).
  roleless_users: HashSet<UserId>,
  /// Users whose REST calls a captive portal answers (`set_behind_captive_portal`).
  portal_users: HashSet<UserId>,
  /// Heartbeats received, to check that a busy client keeps sending them.
  heartbeats: u64,
  /// `set_activity` frames per user, in order (presence after an away timeout, issue #472).
  activity_reports: HashMap<UserId, Vec<DeviceActivity>>,
  /// `typing` frames per user, in order: the conversations typed in.
  typing_reports: HashMap<UserId, Vec<ConversationId>>,
  /// `canvas_presence` frames in order: sender, conversation, sealed word.
  canvas_presence_reports: Vec<(UserId, ConversationId, Vec<u8>)>,
  /// What `GET /unread` answers per user; without an entry nothing is unread.
  unread: HashMap<UserId, UnreadResponse>,
  /// A malicious server: the next registered device gets this ID instead of a fresh one.
  maybe_forced_device_id: Option<DeviceId>,
  /// A malicious server: the next message gets this ID instead of a fresh one.
  maybe_forced_message_id: Option<MessageId>,
  /// A malicious server: every group DM asked for is answered with this conversation instead.
  maybe_redirected_group_dm: Option<ConversationId>,
  /// A network cut armed per user: after the given number of calls, the next one fails.
  network_cuts: HashMap<UserId, (u32, NetworkCut)>,
  /// Users whose gateway connections stay open but carry nothing either way: no `hello`, no
  /// answers, no events (a half-open connection after a network change, a stalled server).
  silent_gateway_users: HashSet<UserId>,
  /// Connections that died without the client noticing: frames sent on them vanish and nothing
  /// arrives on them any more.
  frozen_connections: HashSet<u64>,
  /// Users whose gateway frames arrive this late (a saturated link), one after the other.
  gateway_latencies: HashMap<UserId, std::time::Duration>,
  /// Handshakes refused because the token was (as `set_signed_out`), to check a client stops trying.
  gateway_refusals: u64,
  /// Gateway connections opened so far.
  gateway_connects: u64,
  next_connection: u64,
  /// The rewinds of strict channels the server took, with the epoch each went back to.
  rewinds: Vec<(ConversationId, u64)>,
  /// A hostile server's chain of a strict channel's roles changes, shown instead of the one its
  /// members committed (`show_strict_chain`).
  shown_strict_chains: HashMap<ConversationId, Vec<StrictChainChange>>,
  /// How the chain's pages are served (`page_strict_chain`).
  strict_chain_paging: StrictChainPaging,
  /// Reads of a chain (`GET …/mls/strict?after=`) that fail as on a lost connection.
  failing_strict_chain_reads: u32,
  stock_replacements: Vec<DeviceId>,
  /// Users with workspace admin rights (permission checks only; trust comes from the roster).
  admins: HashSet<UserId>,
  /// Leavers the identity provider deactivated (docs/provisioning.md §3), with how long ago and
  /// which device claimed them.
  leavers: BTreeMap<UserId, FakeLeaver>,
  /// How many times each leaver was claimed.
  leaver_claims: HashMap<UserId, u32>,
  /// Direct messages deleted with a deleted account, per remaining participant.
  deleted_conversations: HashMap<UserId, Vec<ConversationId>>,
  /// The signatures deletions came with, or that the server claims they did.
  deletion_signatures: HashMap<ConversationId, SignedChannelDeletion>,
  /// The signed space deletion each channel went with (#1727).
  space_deletion_signatures: HashMap<ConversationId, SignedSpaceDeletion>,
  /// The role logs of deleted channels, for devices verifying a signed deletion later.
  deleted_role_logs: HashMap<ConversationId, Vec<ChannelRoleLogEntryResponse>>,
  maybe_delete_answer: Option<(u16, ErrorCode)>,
  /// Deleted spaces; the default one isn't made again.
  deleted_spaces: HashSet<SpaceId>,
  attachments: HashMap<AttachmentId, FakeAttachment>,
  push_registrations: HashMap<DeviceId, RegisterPushRequest>,
  notification_settings: HashMap<UserId, NotificationSettings>,
  /// What `GET /push/gateway` answers (`None`: the server sends to APNs and FCM itself).
  push_gateway: Option<PushGatewayBinding>,
  /// Sealed tokens that were revoked at the (fake) gateway.
  revoked_gateway_tokens: Vec<Vec<u8>>,
  revoked_gateway_urls: Vec<String>,
  relays: HashMap<String, Relay>,
  /// Open device link requests by relay ID (the server keeps them next to the relays).
  link_requests: HashMap<String, FakeLinkRequest>,
  /// Requests of admins to join a private channel (admin.md §2.4.1), kept after a decision like
  /// the server keeps them until they expire.
  admin_join_requests: BTreeMap<(ConversationId, UserId), FakeJoinRequest>,
  expiring_guests: Vec<ExpiringGuestResponse>,
  new_sponsorships: Vec<NewSponsorshipResponse>,
  refuses_posts_in: BTreeSet<ConversationId>,
  /// Relayed binary frames still to be lost on the way (a flaky connection during linking).
  relay_frames_to_lose: u32,
  /// Like the server: a repeated idempotency key returns the first space / channel.
  created_spaces: HashMap<(UserId, IdempotencyKey), SpaceId>,
  created_channels: HashMap<(UserId, IdempotencyKey), ConversationId>,
  /// Create answers still to be lost after the resource was made (a timeout).
  create_answers_to_lose: u32,
  /// Key package uploads still to be lost after the server stored them (a timeout).
  key_package_answers_to_lose: u32,
  /// Message sends still to be lost after the server stored the message (a timeout, or the app
  /// killed before the answer came).
  send_answers_to_lose: u32,
  /// The next ranged downloads break after this many bytes each (a dropped connection).
  download_cuts: std::collections::VecDeque<u64>,
  /// Ranged downloads answer the whole blob, like a storage without `Range` support.
  ignores_ranges: bool,
  /// The offset of every ranged download asked for, in order.
  download_starts: Vec<u64>,
  /// Every range of a blob read for streaming playback, in order.
  download_ranges: Vec<(u64, u64)>,
  roster_log: Vec<WorkspaceLogEntryResponse>,
  policy_log: Vec<WorkspaceLogEntryResponse>,
  /// Larger attachments are refused like the server's `max_attachment_bytes`; `None`: no limit.
  maybe_max_attachment_bytes: Option<u64>,
  /// The poll limits `me` publishes; `None`: like an older server.
  maybe_poll_limits: Option<teamcraft_proto::PollLimits>,
  maybe_motion_limits: Option<teamcraft_proto::MotionLimits>,
  /// What the fake publishes in `GET /me`: `None` like an older server.
  maybe_draft_file_retention_days: Option<u32>,
  /// Parts stored by uploads in parts, counted over the whole run.
  part_uploads: u64,
  /// Unfinished uploads the clients gave up (`abandon_attachment`).
  abandoned_attachments: Vec<AttachmentId>,
  /// Drafts' files the clients kept as they sent them, in order.
  kept_attachments: Vec<AttachmentId>,
  /// While set, keeping a draft's file fails with a server error.
  is_failing_keeps: bool,
  /// Uploads in parts keep only the parts' sizes, not their bytes (memory tests with large files).
  is_discarding_parts: bool,
  share_links: HashMap<String, AttachmentId>,
  /// Links that were revoked; the server still lists them, as revoked.
  revoked_share_links: std::collections::HashSet<String>,
  backgrounds: HashMap<BackgroundId, FakeBackground>,
  org_backgrounds: HashMap<OrgBackgroundId, FakeBackground>,
  /// Custom emoji (issue #207) and their pictures; admins only change them, like the server.
  custom_emoji: BTreeMap<teamcraft_proto::CustomEmojiId, (teamcraft_proto::CustomEmojiResponse, Vec<u8>)>,
  /// Sticker packs in the order they were created, and the pictures uploaded for them.
  sticker_packs: Vec<teamcraft_proto::StickerPackResponse>,
  sticker_pictures: BTreeMap<teamcraft_proto::CustomEmojiHash, Vec<u8>>,
  /// Spaces besides the default one, and changes to the default one.
  spaces: BTreeMap<SpaceId, SpaceResponse>,
  categories: BTreeMap<CategoryId, CategoryResponse>,
  invites: Vec<InviteResponse>,
  /// Created invitations report that their e-mail was refused.
  does_invite_mail_fail: bool,
  /// People added to spaces through `add_space_member`, in order.
  space_member_adds: Vec<(SpaceId, AddSpaceMemberRequest)>,
  /// Known users who are in no space until `add_space_member` adds them.
  space_outsiders: HashSet<UserId>,
  /// Space roles other than plain member, set through `update_space_member`.
  space_roles: HashMap<(SpaceId, UserId), SpaceRole>,
  /// The personal message of each invitation, in order (the response doesn't carry it).
  invite_messages: Vec<Option<String>>,
  /// Calls served by `list_call_history` to everybody who took part (newest first).
  call_history: Vec<teamcraft_proto::CallHistoryEntry>,
  /// When people were last active, and who chose to hide it.
  last_seen: HashMap<UserId, i64>,
  hidden_last_seen: HashSet<UserId>,
  /// Custom statuses set through `PUT /me/status`.
  custom_statuses: HashMap<UserId, teamcraft_proto::CustomStatus>,
  /// Key bag uploads above this size answer 413 ([`FakeServer::limit_key_bags`]).
  maybe_max_key_bag_bytes: Option<usize>,
  /// How the next key bag upload fails ([`FakeServer::fail_next_key_bag_upload`]).
  maybe_key_bag_upload_failure: Option<KeyBagUploadFailure>,
  /// The workspace allows only presets: `PUT /me/status` answers 403 ([`FakeServer::refuse_custom_statuses`]).
  refuses_custom_statuses: bool,
  /// How far the server's clock runs ahead of the system clock ([`FakeServer::advance_clock`]).
  clock_offset_ms: i64,
  /// The offset the answers' `Date` names against the device's clock
  /// ([`FakeServer::report_clock_offset`]); `None`, like answers without one, by default.
  maybe_reported_clock_offset_ms: Option<i64>,
  /// Key bag uploads that asked to wake the user's sleeping devices.
  device_wakes: u32,
  /// Users whose conversation list answers only after this long (a slow server in a big sync).
  conversation_list_delays: HashMap<UserId, std::time::Duration>,
  /// The resume window `ready` names; `None` like a server before 1.0.24. Sessions still expire
  /// only through [`FakeServer::expire_sessions`].
  maybe_resume_window: Option<std::time::Duration>,
  /// Users whose member lists answer only after this long.
  member_list_delays: HashMap<UserId, std::time::Duration>,
  /// Users whose reads of a user's registered devices answer only after this long.
  user_device_delays: HashMap<UserId, std::time::Duration>,
  /// Users whose reads of a user's registered devices are refused (403).
  user_device_refusals: HashSet<UserId>,
  /// The gateway's heartbeat timeout on a clock of the test's ([`FakeServer::enforce_heartbeat_timeout`]).
  maybe_heartbeat_timeout: Option<(Arc<dyn Clock + Send + Sync>, i64)>,
  /// When each gateway connection last sent a frame, while the timeout is enforced.
  last_client_frames: HashMap<u64, i64>,
  /// Gateway connections closed because the client went silent for longer than the timeout.
  heartbeat_timeouts: u64,
  /// Revoked devices stay listed with their key packages, as a stale or malicious server would.
  is_ignoring_revocations: bool,
  /// The next commit of these users is stored and fanned out, but the answer is lost.
  losing_commit_answers: HashSet<UserId>,
  /// Users whose removals the server refuses (a moderator removing an admin, the last admin).
  refusing_removals_by: HashSet<UserId>,
  /// The next member removal or device revocation of these users fails this way.
  removal_cuts: HashMap<UserId, NetworkCut>,
  /// The next commit of these users is lost on the way (never stored).
  dropping_commits: HashSet<UserId>,
  /// These users get the next commit (of anyone) garbled, so their client refuses it.
  garbling_next_commit_for: HashSet<UserId>,
  /// MLS entries each user gets garbled (gateway and backlog alike).
  garbled_entries: HashMap<UserId, HashSet<teamcraft_proto::MlsMessageId>>,
  /// Group information served whatever the group's epoch ([`FakeServer::serve_group_info`]).
  forced_group_infos: HashMap<ConversationId, teamcraft_proto::MlsGroupInfoResponse>,
  /// How many more group information reads answer "not found" per conversation
  /// ([`FakeServer::hide_group_info_reads`]).
  hidden_group_info_reads: HashMap<ConversationId, u32>,
  /// Users whose member removals (`DELETE …/members/{user}`) are refused, the check before them
  /// still allowed ([`FakeServer::refuse_removal_steps_by`]).
  refusing_removal_steps_by: HashSet<UserId>,
  /// Member removals requested so far, refused or not.
  removal_requests: u64,
  /// The next proposal of these users fails this way ([`FakeServer::cut_next_proposal`]).
  proposal_cuts: HashMap<UserId, NetworkCut>,
  /// The next application message of these users fails this way
  /// ([`FakeServer::cut_next_application`]).
  application_cuts: HashMap<UserId, NetworkCut>,
  /// The next application message of these users is accepted but published only on
  /// [`FakeServer::release_held_messages`].
  holding_application_of: HashSet<UserId>,
  /// The next proposal of these users is accepted but published only on
  /// [`FakeServer::release_held_messages`].
  holding_proposal_of: HashSet<UserId>,
  /// Held application messages and proposals, in the order they were posted.
  held_applications: Vec<(UserId, ConversationId, PostMlsMessageRequest)>,
  /// Users whose messages are answered as stored but never kept or delivered
  /// ([`FakeServer::drop_messages_of`]).
  dropping_messages_of: HashSet<UserId>,
  /// Members refused their groups' queues ([`FakeServer::refuse_queue_to`]).
  queue_refused_to: HashSet<UserId>,
  /// The next identity key lookup of these users fails with a network error.
  failing_identity_lookups: HashSet<UserId>,
  /// Users the server answers "not found" for when asked who they are
  /// ([`FakeServer::hide_user`]).
  hidden_users: HashSet<UserId>,
}

/// How an armed network cut ([`FakeServer::cut_network_after`]) hits the call it catches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkCut {
  /// The request never reaches the server.
  BeforeRequest,
  /// The server handles the request, the response is lost.
  ResponseLost,
}

/// A device-linking relay: at most two endpoints of one user, frames held for an absent peer.
/// A leaver as the fake server lists them.
#[derive(Clone, Copy, Debug)]
struct FakeLeaver {
  deactivated_for_secs: u64,
  maybe_claim: Option<DeviceId>,
}

#[derive(Default)]
struct Relay {
  endpoints: Vec<(u64, UserId, UnboundedSender<RendezvousFrame>)>,
  held: Vec<(u64, Vec<u8>)>,
}

struct FakeLinkRequest {
  user: UserId,
  request: DeviceLinkRequest,
}

/// One device's end of a fake relay.
pub struct FakeRendezvous {
  server: FakeServer,
  user: UserId,
  connection: u64,
  maybe_rendezvous_id: Option<String>,
  sender: UnboundedSender<RendezvousFrame>,
  receiver: UnboundedReceiver<RendezvousFrame>,
}

struct FakeBackground {
  owner: UserId,
  size_bytes: u64,
  maybe_blob: Option<Vec<u8>>,
  is_complete: bool,
}

struct FakeAttachment {
  conversation: ConversationId,
  size_bytes: u64,
  maybe_blob: Option<Vec<u8>>,
  is_complete: bool,
  /// An upload in parts: the parts stored so far, by part number.
  maybe_parts: Option<BTreeMap<u16, FakePart>>,
  /// A file of an unsent draft not kept yet (#1220).
  is_held: bool,
}

struct FakePart {
  etag: String,
  size_bytes: u64,
  /// `None` while the server discards parts (`discard_parts`).
  maybe_bytes: Option<Vec<u8>>,
}

struct Device {
  user: UserId,
  response: DeviceResponse,
}

#[derive(Default)]
struct KeyPackages {
  regular: VecDeque<StoredKeyPackage>,
  maybe_last_resort: Option<StoredKeyPackage>,
}

/// How the next key bag upload fails ([`FakeServer::fail_next_key_bag_upload`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyBagUploadFailure {
  /// The connection drops before the request reaches the server: nothing is stored.
  BeforeStoring,
  /// The server stores the bag, but the response is lost.
  ResponseLost,
}

/// Which reads of the workspace logs fail ([`FakeServer::fail_workspace_log`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceLogFailure {
  Every,
  RosterFromTheStart,
}

/// A key package with its expiry on the server's clock.
#[derive(Clone)]
struct StoredKeyPackage {
  bytes: Base64Bytes,
  expires_at_ms: i64,
}

/// How the fake serves a strict channel's chain of roles changes ([`FakeServer::page_strict_chain`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StrictChainPaging {
  /// Pages of `MAX_STRICT_CHANGES_PAGE`, as the server.
  #[default]
  Honest,
  /// The first page again whatever the cursor, always with more to come: a hostile server that
  /// never lets a reader finish.
  Stuck,
  /// The first page only, saying nothing follows: a hostile server that cuts the chain.
  EndsEarly,
}

struct Conversation {
  response: ConversationResponse,
  /// Member and the MLS entry ID before they joined (they see later entries only).
  members: BTreeMap<UserId, (ChannelRole, i64)>,
  epoch: u64,
  mls: Vec<MlsMessageResponse>,
  messages: Vec<MessageResponse>,
  favorites: HashMap<UserId, bool>,
  read_positions: HashMap<UserId, MessageId>,
  /// How far a device of each member stored the messages (delivered ticks, issue #598).
  delivered_positions: HashMap<UserId, MessageId>,
  /// The reactions to their own messages each member saw.
  reactions_seen: HashMap<UserId, teamcraft_proto::ReactionsSeen>,
  /// How far each member read each thread.
  thread_read_positions: HashMap<(UserId, ThreadId), MessageId>,
  pinned: HashSet<MessageId>,
  /// Ballot boxes of anonymous polls, by poll message (e2ee.md §4.12.1).
  ballot_boxes: BTreeMap<MessageId, FakeBallotBox>,
  /// The newest MLS group information and the epoch it is for.
  maybe_group_info: Option<(u64, Base64Bytes)>,
  /// A strict channel's signed roles changes, every commit's, ascending by version and commit
  /// (e2ee.md §4.6.2): like the server's chain, a rewind drops what its dropped commits carried.
  strict_changes: Vec<StrictChainChange>,
  /// The signed channel role log (issue #380), oldest first.
  role_log: Vec<teamcraft_proto::ChannelRoleLogEntryResponse>,
  /// The creator of a channel created anchored: the only one whose first role entry is taken.
  maybe_anchored_founder: Option<UserId>,
}

/// A ballot box like the server's: one ballot per voter while open, voters forgotten on close.
struct FakeBallotBox {
  creator: UserId,
  maybe_closes_at_ms: Option<i64>,
  is_closed: bool,
  by_voter: BTreeMap<UserId, Base64Bytes>,
  /// Ballots whose voters were forgotten.
  anonymous: Vec<Base64Bytes>,
}

struct Session {
  user: UserId,
  seq: u64,
  buffer: Vec<(u64, GatewayEvent)>,
  maybe_live: Option<(u64, UnboundedSender<GatewayServerMessage>)>,
}

impl FakeServer {
  pub fn new() -> Self {
    Self::default()
  }

  fn lock(&self) -> MutexGuard<'_, State> {
    // A poisoned lock only means a test thread panicked; the state is still usable.
    self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
  }
}

impl FakeServerApi {
  pub fn user_id(&self) -> UserId {
    self.user
  }

  pub fn server(&self) -> &FakeServer {
    &self.server
  }

  /// Runs `action` on the state if the user is online.
  fn with<R>(&self, action: impl FnOnce(&mut State, UserId) -> Result<R, ApiError>) -> Result<R, ApiError> {
    let mut state = self.server.lock();
    *state.rest_calls.entry(self.user).or_default() += 1;
    if state.offline_users.contains(&self.user) || state.rest_failing_users.contains(&self.user) {
      return Err(ApiError::Network("fake server: client is offline".into()));
    }
    if let Some(error) = state.unavailable_answer(self.user) {
      return Err(error);
    }
    if state.signed_out_users.contains(&self.user) {
      return Err(ApiError::status(401, ErrorCode::Unauthorized, "token expired"));
    }
    if state.roleless_users.contains(&self.user) {
      return Err(ApiError::status(
        403,
        ErrorCode::NoTeamcraftRole,
        "no TeamCraft role",
      ));
    }
    if state.portal_users.contains(&self.user) {
      return Err(ApiError::Intercepted {
        kind: super::Interception::CaptivePortal,
        detail: "fake server: HTTP 200 with an HTML page".into(),
      });
    }
    let Some(cut) = state.take_network_cut(self.user) else {
      return action(&mut state, self.user);
    };
    if cut == NetworkCut::ResponseLost {
      // Deliberately ignored: the client never learns the outcome.
      let _ = action(&mut state, self.user);
    }
    Err(ApiError::Network("fake server: network cut".into()))
  }
}

impl FakeBallotBox {
  fn close(&mut self) {
    self.is_closed = true;
    let voters = std::mem::take(&mut self.by_voter);
    self.anonymous.extend(voters.into_values());
  }
}

impl FakeGateway {
  pub fn user_id(&self) -> UserId {
    self.user
  }
}

impl Conversation {
  fn view(&self, me: UserId) -> ConversationResponse {
    let mut response = self.response.clone();
    response.maybe_my_membership = self.members.get(&me).map(|(role, _)| MyMembership {
      role: role.clone(),
      notification_level: NotificationLevel::All,
      is_favorite: self.favorites.get(&me).copied().unwrap_or(false),
      maybe_last_read_message_id: self.read_positions.get(&me).copied(),
      maybe_muted_until: None,
      is_notification_inherited: false,
      channel_mentions: ChannelMentions::Default,
      maybe_quiet_hours: None,
      reactions_seen: self.reactions_seen.get(&me).cloned().unwrap_or_default(),
    });
    response
  }
}

impl KeyPackages {
  /// Like the server: packages expiring within the renewal window are "expiring soon".
  fn status(&self, now_ms: i64) -> KeyPackageStatusResponse {
    let renew_before = now_ms.saturating_add(KEY_PACKAGE_RENEWAL_WINDOW_MS);
    let count = |is_expiring: bool| {
      let matching = self
        .regular
        .iter()
        .filter(|package| package.expires_at_ms > now_ms)
        .filter(|package| (package.expires_at_ms <= renew_before) == is_expiring)
        .count();
      u32::try_from(matching).unwrap_or(u32::MAX)
    };
    KeyPackageStatusResponse {
      available: count(false),
      expiring_soon: count(true),
      has_last_resort: self
        .maybe_last_resort
        .as_ref()
        .is_some_and(|package| package.expires_at_ms > renew_before),
    }
  }
}

/// An admin's request to join, as the fake server keeps it.
#[derive(Clone, Debug)]
struct FakeJoinRequest {
  requested_at: i64,
  state: FakeJoinState,
  maybe_decided_by: Option<UserId>,
  /// Made up by a "malicious" server for these users ([`FakeServer::plant_admin_join_request`]).
  planted_for: HashSet<UserId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FakeJoinState {
  Open,
  Approved,
  Declined,
  Withdrawn,
}

impl FakeJoinRequest {
  fn open(requested_at: i64) -> Self {
    Self {
      requested_at,
      state: FakeJoinState::Open,
      maybe_decided_by: None,
      planted_for: HashSet::new(),
    }
  }
}

const PENDING_PREFIX: &str = "pending-";

const BLOB_SCHEME: &str = "fake-blob://";

/// Presigned part URLs: `fake-part://{attachment}/{part number}/{size}`.
const PART_SCHEME: &str = "fake-part://";

/// Like S3's 5 MiB, scaled down so tests stay small.
pub const FAKE_MIN_PART_BYTES: u64 = 1024;

const BACKGROUND_SCHEME: &str = "fake-background://";

const ORG_BACKGROUND_SCHEME: &str = "fake-org-background://";

const CUSTOM_EMOJI_SCHEME: &str = "fake-custom-emoji://";

const STICKER_PICTURE_SCHEME: &str = "fake-sticker-picture://";

fn fake_digest(answer: &impl serde::Serialize) -> String {
  teamcraft_crypto::change_digest::change_digest(&serde_json::to_vec(answer).unwrap_or_default())
}

fn page(
  mut messages: Vec<MlsMessageResponse>,
  maybe_limit: Option<u32>,
  current_epoch: u64,
) -> ListMlsMessagesResponse {
  let limit = maybe_limit
    .map_or(PAGE_SIZE, |limit| limit as usize)
    .clamp(1, PAGE_SIZE);
  let has_more = messages.len() > limit;
  messages.truncate(limit);
  ListMlsMessagesResponse {
    messages,
    has_more,
    current_epoch,
  }
}

fn snowflake(raw: i64) -> Snowflake {
  // Invariant: the counter starts at 1 and only grows, so it is always a valid snowflake.
  Snowflake::new(raw).unwrap_or_else(|_| unreachable!("positive counter"))
}

impl Conversation {
  /// Threads `user` follows (started or replied to), with their unread replies.
  fn threads(&self, user: UserId) -> Vec<ThreadSummary> {
    let mut by_thread: BTreeMap<ThreadId, Vec<&MessageResponse>> = BTreeMap::new();
    for message in &self.messages {
      if let Some(thread) = message.maybe_thread_id {
        by_thread.entry(thread).or_default().push(message);
      }
    }
    by_thread
      .into_iter()
      .filter_map(|(thread, replies)| {
        let is_starter = self
          .messages
          .iter()
          .any(|message| is_root(message, thread) && message.sender_user_id == user);
        let has_replied = replies.iter().any(|reply| reply.sender_user_id == user);
        let maybe_read = self.thread_read_positions.get(&(user, thread)).copied();
        let follow_reason = match (is_starter, has_replied) {
          (true, _) => ThreadFollowReason::Started,
          (false, true) => ThreadFollowReason::Replied,
          (false, false) => return None,
        };
        Some(ThreadSummary {
          conversation_id: self.response.id,
          thread_id: thread,
          follow_reason,
          reply_count: u32::try_from(replies.len()).unwrap_or(u32::MAX),
          unread_count: u32::try_from(
            replies
              .iter()
              .filter(|reply| reply.sender_user_id != user && maybe_read.is_none_or(|read| reply.id > read))
              .count(),
          )
          .unwrap_or(u32::MAX),
          mention_count: 0,
          maybe_last_reply: replies
            .iter()
            .max_by_key(|reply| reply.id)
            .map(|reply| (*reply).clone()),
          maybe_last_read: maybe_read,
        })
      })
      .collect()
  }
}

fn is_root(message: &MessageResponse, thread: ThreadId) -> bool {
  message.id.snowflake() == thread.snowflake()
}

#[derive(PartialEq)]
enum LastMemberStep {
  Deletes,
  Stays,
}
