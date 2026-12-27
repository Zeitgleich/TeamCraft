//! [`ServerApi`] over HTTP (reqwest; `fetch` in the browser) and the gateway WebSocket
//! (tokio-tungstenite on native targets, the browser's `WebSocket` in wasm).

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, RwLock};
#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;

use reqwest::{Method, RequestBuilder, Response};
use serde::Serialize;
use serde::de::DeserializeOwned;
#[cfg(not(target_arch = "wasm32"))]
use teamcraft_net::traffic::TrafficClass;
use teamcraft_proto::RendezvousClientMessage;
use teamcraft_proto::{AcknowledgeSponsorshipsRequest, ExtendGuestRequest, ListExpiringGuestsResponse};
use teamcraft_proto::{
  AddConversationMemberRequest, AddSpaceMemberRequest, ClaimKeyPackagesRequest, ClaimKeyPackagesResponse,
  ConfirmIdentityResetRequest, ConversationId, ConversationMemberResponse, ConversationResponse,
  CreateChannelRequest, CreateDmRequest, CreateGroupDmRequest, DeviceId, DeviceResponse, ErrorBody,
  GatewayClientMessage, GatewayServerMessage, GetMeResponse, IdentityKeyResponse, IdentityResetId, InviteId,
  KeyBagResponse, KeyPackageStatusResponse, ListAdminConversationsResponse, ListConversationMembersResponse,
  ListConversationsResponse, ListDevicesResponse, ListIdentityResetsResponse, ListInvitesResponse,
  ListMessagesQuery, ListMessagesResponse, ListMlsMessagesQuery, ListMlsMessagesResponse,
  ListScheduledMessagesResponse, ListSpaceMembersResponse, ListSpacesResponse, ListUserGroupRostersResponse,
  MessageResponse, MlsMessageResponse, MoveChannelRequest, PostMlsCommitRequest, PostMlsCommitResponse,
  PostMlsMessageRequest, PutKeyBagRequest, RegisterDeviceRequest, ScheduleMessageRequest, ScheduledMessageId,
  ScheduledMessageResponse, SearchUsersResponse, SendMessageRequest, SendScheduledMessageResponse, SpaceId,
  SpaceMemberResponse, SpaceMembersGroupResponse, StartIdentityResetRequest, UpdateScheduledMessageRequest,
  UpdateSpaceMemberRequest, UploadIdentityKeyRequest, UploadKeyPackagesRequest, UserId, UserSummary,
};
use teamcraft_proto::{AdminJoinRequestResponse, ListAdminJoinRequestsResponse};
use teamcraft_proto::{
  AppendWorkspaceLogRequest, ListWorkspaceLogQuery, ListWorkspaceLogResponse, WorkspaceLogEntryResponse,
  WorkspaceLogKind,
};
use teamcraft_proto::{
  ApproveRecoveryRequest, CreateRecoveryRequest, ListRecoveryRequestsResponse, OrgRecoverySharesResponse,
  OrgRecoveryStatusResponse, PutOrgRecoverySharesRequest, PutRecoveryShareRequest, RecoveryMaterialResponse,
  RecoveryRequestId, RecoveryRequestResponse, RecoveryResultPayload,
};
use teamcraft_proto::{
  AttachmentDownloadResponse, AttachmentId, AttachmentPartUrlResponse, AttachmentResponse,
  CompleteMultipartAttachmentRequest, CreateAttachmentRequest, CreateAttachmentResponse,
  CreateMultipartAttachmentResponse, CreateShareLinkRequest, ListShareLinksResponse,
  PresignAttachmentPartRequest, RegisterPushRequest, ShareLinkResponse,
};
use teamcraft_proto::{
  BackgroundDownloadResponse, BackgroundId, CreateBackgroundUploadRequest, CreateBackgroundUploadResponse,
  CreateOrgBackgroundUploadRequest, CreateOrgBackgroundUploadResponse, OrgBackgroundDownloadResponse,
  OrgBackgroundId,
};
use teamcraft_proto::{
  Base64Bytes, ClientCompatibilityResponse, GatewayInfoResponse, GatewayRevokeRequest, PushGatewayResponse,
  WebPushKeyResponse,
};
use teamcraft_proto::{
  CallJoinTokenResponse, CallProbeTicketResponse, CallStateResponse, ChangeWebPushSubscriptionRequest,
  CreateCallJoinTokenRequest, CreateCallProbeTicketRequest, DeclineCallRequest, ErrorCode,
  ListRunningCallsResponse, MoveCallRequest,
};
use teamcraft_proto::{
  CategoryId, CategoryResponse, CreateCategoryRequest, CreateInviteRequest, CreateSpaceRequest,
  InviteResponse, ListCategoriesResponse, SpaceResponse, UpdateCategoryRequest, UpdateConversationRequest,
  UpdateSpaceRequest,
};
use teamcraft_proto::{
  CreateInstantMeetingRequest, MeetingAdmittersResponse, MeetingHostsResponse, MeetingId, MeetingResponse,
  PutMeetingAdmittersRequest, PutMeetingHostsRequest,
};
use teamcraft_proto::{DeleteConversationRequest, DeleteSpaceRequest, SpaceDeletionPreviewResponse};
use teamcraft_proto::{DeviceListResponse, PutDeviceListRequest, UserEnrollmentResponse};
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
use teamcraft_proto::{SetPresenceRequest, SetReadPositionRequest, UpdateConversationMemberRequest};
use tracing::Instrument as _;

use super::dpop::{
  DPOP_HEADER, DPOP_NONCE_HEADER, DpopAnswer, DpopProver, Learned, is_from_a_cache, signed_headers,
};
#[cfg(target_arch = "wasm32")]
use super::web_socket::{BrowserSocket, SocketFrame};
use super::{
  ApiError, DetachedDownload, DetachedPart, DetachedRequest, GatewayConnection, Interception,
  RendezvousConnection, RendezvousFrame, ServerApi, ServerClockOffset,
};
#[cfg(not(target_arch = "wasm32"))]
use super::{DetachedRange, RangedBlob};
use crate::client::OrgRecoveryRequestApi;
use crate::clock::{Clock, SystemClock};
use crate::retry::parse_retry_after;
use crate::transfers::ByteCounter;
use teamcraft_proto::{CreateDeviceLinkRequest, DeviceLinkRequest, ListDeviceLinksResponse};

/// How long a TCP and TLS handshake may take.
#[cfg(not(target_arch = "wasm32"))]
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// How long opening the gateway WebSocket may take: TCP, a proxy's `CONNECT`, TLS and the upgrade
/// are four round trips or more, each seconds long on a saturated link (issue #1064).
#[cfg(not(target_arch = "wasm32"))]
const WEBSOCKET_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Keepalive probes and HTTP/2 pings on open connections, below the idle timeout of common proxies.
#[cfg(not(target_arch = "wasm32"))]
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(20);
#[cfg(not(target_arch = "wasm32"))]
const KEEPALIVE_RETRIES: u32 = 3;
/// How long a JSON API call may wait for its answer to start: connecting, sending the request, the
/// server's work and the first byte. On macOS, iOS and Windows a request on a connection that died
/// mid-flight would otherwise hang until the OS gives up: keepalive only probes idle sockets and
/// there is no `TCP_USER_TIMEOUT`. Per phase, not in total (issue #1064): a big answer on a slow
/// link is slow, not dead, so its body only has to keep moving ([`API_READ_IDLE_TIMEOUT`]).
#[cfg(not(target_arch = "wasm32"))]
const API_ANSWER_TIMEOUT: Duration = Duration::from_secs(45);
/// How long the body of a JSON API answer may stop moving.
#[cfg(not(target_arch = "wasm32"))]
const API_READ_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a blob upload may go without handing a byte to the connection (or, once all is handed
/// over, without an answer) before it counts as dead. Generous: the socket's send buffer (up to a
/// few MB) still drains after the last byte was handed over, slowly on a slow uplink.
#[cfg(not(target_arch = "wasm32"))]
const TRANSFER_STALL_TIMEOUT: Duration = Duration::from_secs(120);
/// How long sent data may stay unacknowledged before the connection counts as dead.
#[cfg(any(target_os = "android", target_os = "linux"))]
const UNACKNOWLEDGED_TIMEOUT: Duration = Duration::from_secs(45);

/// Silence after which the gateway connection counts as dead: two heartbeat intervals (25 s, plus
/// up to one runner tick) and room for a slow round trip. The apps' `ConnectionSupervisor` detects
/// silence itself, with the interval from `hello`; this is the transport's backstop for clients that
/// drive the connection on their own (the notetaker and the import tool).
const GATEWAY_SILENCE_LIMIT_MS: i64 = 50_000;

/// Supplies a valid OIDC access token. The app owns login and refresh; the core only asks.
pub trait AccessTokenSource {
  fn access_token(&self) -> Result<String, ApiError>;

  /// What a request waits for. A source that may block (a token refresh in the app) answers here
  /// without holding the caller's thread, which also runs the sync loop.
  fn fresh_token(&self) -> impl Future<Output = Result<String, ApiError>> {
    std::future::ready(self.access_token())
  }

  /// What signs DPoP proofs for this source's tokens; `None` where the app has no key yet. Tokens
  /// that aren't bound to a key need none (`dpop.rs`).
  fn dpop_prover(&self) -> Option<Arc<DpopProver>> {
    None
  }

  /// The session's newest ID token, where the app hands it over (role signing, e2ee.md §3.1.3).
  fn id_token(&self) -> Option<String> {
    None
  }

  /// An ID token that names what was just written to the provider would be welcome soon.
  fn ask_for_new_id_token(&self) {}
}

/// A fixed token (tests, command-line tools).
pub struct StaticToken(pub String);

/// A fixed token with the key it may be bound to (the service worker, tests).
pub struct ProvenToken {
  pub token: String,
  pub maybe_prover: Option<Arc<DpopProver>>,
}

/// Waits until the local store has persisted what was written so far. Hosts whose store writes
/// asynchronously (the browser's IndexedDB) set it, so nothing the server is told about can be
/// lost locally when the page dies right after (an MLS commit, uploaded key packages).
#[cfg(target_arch = "wasm32")]
pub type WriteBarrier = std::rc::Rc<dyn Fn() -> futures_util::future::LocalBoxFuture<'static, ()>>;

pub struct HttpServerApi<T> {
  /// Replaced by [`HttpServerApi::drop_connections`] after a wake-up or network change.
  client: RwLock<reqwest::Client>,
  /// For requests with a proof, which stay on their host; made when the first one goes out.
  maybe_proof_client: RwLock<Option<reqwest::Client>>,
  /// Awaited before every request that changes server state.
  #[cfg(target_arch = "wasm32")]
  maybe_write_barrier: Option<WriteBarrier>,
  base_url: String,
  /// Why `base_url` is refused, checked once in [`HttpServerApi::new`].
  maybe_insecure: Option<String>,
  tokens: T,
  /// Set once `/enrollment` answered a bare 404 (a server from before the endpoint): later calls
  /// go to the single endpoints directly instead of probing first.
  lacks_enrollment_endpoint: AtomicBool,
  /// The server's clock as its answers' `Date` names it; shared by the handles on this server.
  server_clock: Arc<ServerClockOffset>,
}

/// What `GET /users/{id}/enrollment` answered.
enum Enrollment {
  Known(UserEnrollmentResponse),
  /// A server from before the endpoint: the single endpoints answer instead (404 for nothing).
  NoEndpoint,
}

impl<T: AccessTokenSource> HttpServerApi<T> {
  /// `base_url` without trailing slash, e.g. `https://chat.example.com`.
  pub fn new(base_url: impl Into<String>, tokens: T) -> Self {
    let client = RwLock::new(http_client());
    let base_url = base_url.into().trim_end_matches('/').to_string();
    Self {
      client,
      maybe_proof_client: RwLock::new(None),
      maybe_insecure: insecure_reason(&base_url),
      base_url,
      tokens,
      lacks_enrollment_endpoint: AtomicBool::new(false),
      server_clock: Arc::new(ServerClockOffset::new()),
      #[cfg(target_arch = "wasm32")]
      maybe_write_barrier: None,
    }
  }

  /// Awaits `barrier` before every request that changes server state.
  #[cfg(target_arch = "wasm32")]
  pub fn with_write_barrier(mut self, barrier: WriteBarrier) -> Self {
    self.maybe_write_barrier = Some(barrier);
    self
  }

  /// Another handle on the same server that uses this one's connection pools as they are now: its
  /// requests reuse open connections instead of each handle opening (and handshaking) its own. A
  /// host that hands out a handle per call keeps one and shares it; [`Self::drop_connections`] on
  /// the kept one reaches handles made after it.
  pub fn sharing_connections(&self) -> Self
  where
    T: Clone,
  {
    Self {
      client: RwLock::new(self.http()),
      // Made here if it wasn't yet, so the handles share it too.
      maybe_proof_client: RwLock::new(Some(self.proof_http())),
      maybe_insecure: self.maybe_insecure.clone(),
      base_url: self.base_url.clone(),
      tokens: self.tokens.clone(),
      lacks_enrollment_endpoint: AtomicBool::new(self.lacks_enrollment_endpoint.load(Ordering::Relaxed)),
      server_clock: Arc::clone(&self.server_clock),
      #[cfg(target_arch = "wasm32")]
      maybe_write_barrier: self.maybe_write_barrier.clone(),
    }
  }

  /// The server's address, without trailing slash.
  pub fn base_url(&self) -> &str {
    &self.base_url
  }

  /// Forgets the pooled connections: after a suspend or a network change they are usually dead,
  /// and a request on one would only fail once the HTTP/2 keep-alive gives up (issue #883).
  /// Requests already running keep theirs.
  pub fn drop_connections(&self) {
    *self.client.write().unwrap_or_else(PoisonError::into_inner) = http_client();
    *self
      .maybe_proof_client
      .write()
      .unwrap_or_else(PoisonError::into_inner) = None;
  }

  /// The client of a request with a proof. reqwest takes `Authorization` off a redirect to another
  /// host and leaves `DPoP` on, so these requests don't follow one at all.
  fn proof_http(&self) -> reqwest::Client {
    let mut slot = self
      .maybe_proof_client
      .write()
      .unwrap_or_else(PoisonError::into_inner);
    slot.get_or_insert_with(same_origin_http_client).clone()
  }

  /// The HTTP client of the next request (a cheap handle on the shared pool).
  fn http(&self) -> reqwest::Client {
    self.client.read().unwrap_or_else(PoisonError::into_inner).clone()
  }

  /// Local writes are durable before the server hears of anything that follows from them.
  async fn before_change(&self, method: &Method) {
    #[cfg(target_arch = "wasm32")]
    if *method != Method::GET
      && *method != Method::HEAD
      && let Some(barrier) = &self.maybe_write_barrier
    {
      barrier().await;
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = method;
  }

  async fn request(&self, method: Method, path: &str) -> Result<RequestBuilder, ApiError> {
    self.require_secure_transport()?;
    let token = self.tokens.fresh_token().await?;
    let url = format!("{}/api/v1{path}", self.base_url);
    let maybe_prover = self.tokens.dpop_prover();
    let signed = signed_headers(maybe_prover.as_deref(), &token, method.as_str(), &url).await?;
    let client = if signed.maybe_proof.is_some() {
      self.proof_http()
    } else {
      self.http()
    };
    let mut request = client
      .request(method, url)
      .header(reqwest::header::AUTHORIZATION, sensitive(&signed.authorization)?);
    if let Some(proof) = signed.maybe_proof {
      request = request.header(DPOP_HEADER, sensitive(proof.as_str())?);
    }
    Ok(request)
  }

  /// Sends an API request, with what DPoP asks for: the answer's nonce and clock are kept, and a
  /// proof refused for them is made again once, never more (e2ee.md §3.1.2).
  async fn call(&self, request: RequestBuilder) -> Result<Response, ApiError> {
    let Some(prover) = self.tokens.dpop_prover() else {
      return send_api_noting(request, |headers| note_server_date(&self.server_clock, headers)).await;
    };
    let maybe_again = request.try_clone();
    let mut learned = Learned::default();
    let outcome = send_api_noting(request, |headers| {
      note_server_date(&self.server_clock, headers);
      learned = note_answer(&prover, headers);
    })
    .await;
    let (Err(error), Some(again)) = (&outcome, maybe_again) else {
      return outcome;
    };
    let is_retried = matches!(error, ApiError::Status { status: 401, .. })
      && error
        .error_code()
        .is_some_and(|code| learned.is_worth_a_retry(code));
    if !is_retried {
      return outcome;
    }
    let again = with_new_proof(again, &prover).await?;
    send_api_noting(again, |headers| {
      note_server_date(&self.server_clock, headers);
      note_answer(&prover, headers);
    })
    .await
  }

  async fn get<R: DeserializeOwned>(&self, path: &str) -> Result<R, ApiError> {
    decode_api(self.call(self.request(Method::GET, path).await?).await?).await
  }

  /// A user the server doesn't show the caller (404 with an error code) has published nothing, as
  /// the single endpoints said; a bare 404 is a server that doesn't have the endpoint yet.
  async fn read_enrollment(&self, user: UserId) -> Result<Enrollment, ApiError> {
    if self.lacks_enrollment_endpoint.load(Ordering::Relaxed) {
      return Ok(Enrollment::NoEndpoint);
    }
    match self.get(&format!("/users/{user}/enrollment")).await {
      Ok(enrollment) => Ok(Enrollment::Known(enrollment)),
      Err(error) if error.is_not_found() && error.error_code().is_none() => {
        self.lacks_enrollment_endpoint.store(true, Ordering::Relaxed);
        Ok(Enrollment::NoEndpoint)
      },
      Err(error) if error.is_not_found() => Ok(Enrollment::Known(UserEnrollmentResponse::default())),
      Err(error) => Err(error),
    }
  }

  async fn send_json<B: Serialize, R: DeserializeOwned>(
    &self,
    method: Method,
    path: &str,
    body: &B,
  ) -> Result<R, ApiError> {
    self.before_change(&method).await;
    decode_api(self.call(self.request(method, path).await?.json(body)).await?).await
  }

  async fn send_without_response<B: Serialize>(
    &self,
    method: Method,
    path: &str,
    maybe_body: Option<&B>,
  ) -> Result<(), ApiError> {
    self.before_change(&method).await;
    let mut request = self.request(method, path).await?;
    if let Some(body) = maybe_body {
      request = request.json(body);
    }
    self.call(request).await.map(|_| ())
  }

  /// An authenticated request to `/api/v1{path}` with a JSON body, answered with the raw JSON
  /// text (empty for no content): for shells that call plain server endpoints (notification
  /// settings, meetings) without a typed method here. `method` is an HTTP verb.
  pub async fn raw_request(
    &self,
    method: &str,
    path: &str,
    maybe_body: Option<String>,
  ) -> Result<String, ApiError> {
    if !path.starts_with('/') || path.contains("..") {
      return Err(ApiError::Decode(format!("not an API path: {path}")));
    }
    let method =
      Method::from_bytes(method.as_bytes()).map_err(|error| ApiError::Decode(error.to_string()))?;
    self.before_change(&method).await;
    let mut request = self.request(method, path).await?;
    if let Some(body) = maybe_body {
      request = request
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body);
    }
    let body = read_api_body(self.call(request).await?).await?;
    String::from_utf8(body).map_err(|error| ApiError::Decode(error.to_string()))
  }

  /// An authenticated `PUT /api/v1{path}` with a binary body of `content_type` (a picture), answered
  /// with the raw JSON text.
  pub async fn put_bytes(&self, path: &str, content_type: &str, bytes: Vec<u8>) -> Result<String, ApiError> {
    if !path.starts_with('/') || path.contains("..") {
      return Err(ApiError::Decode(format!("not an API path: {path}")));
    }
    self.before_change(&Method::PUT).await;
    let request = self
      .request(Method::PUT, path)
      .await?
      .header(reqwest::header::CONTENT_TYPE, content_type)
      .body(bytes);
    let body = read_api_body(self.call(request).await?).await?;
    String::from_utf8(body).map_err(|error| ApiError::Decode(error.to_string()))
  }

  /// An authenticated GET of `/api/v1{path}` answered with the raw body, refused above
  /// `max_bytes`: for pictures the server serves itself (a space's picture). `method` is GET.
  pub async fn get_bytes_capped(&self, path: &str, max_bytes: u64) -> Result<Vec<u8>, ApiError> {
    if !path.starts_with('/') || path.contains("..") {
      return Err(ApiError::Decode(format!("not an API path: {path}")));
    }
    let response = self.call(self.request(Method::GET, path).await?).await?;
    if response.content_length().is_some_and(|length| length > max_bytes) {
      return Err(ApiError::BlobTooLarge { max_bytes });
    }
    read_capped(response, max_bytes).await
  }

  fn gateway_url(&self) -> String {
    self.websocket_url("/api/v1/gateway")
  }

  /// Tokens and key material only travel over TLS; plain http only to a loopback dev server.
  fn require_secure_transport(&self) -> Result<(), ApiError> {
    match &self.maybe_insecure {
      Some(reason) => Err(ApiError::InsecureServerUrl(reason.clone())),
      None => Ok(()),
    }
  }

  fn websocket_url(&self, path: &str) -> String {
    let websocket_base = if let Some(rest) = self.base_url.strip_prefix("https://") {
      format!("wss://{rest}")
    } else if let Some(rest) = self.base_url.strip_prefix("http://") {
      format!("ws://{rest}")
    } else {
      self.base_url.clone()
    };
    format!("{websocket_base}{path}")
  }
}

impl<T: AccessTokenSource> ServerApi for HttpServerApi<T> {
  type Gateway = HttpGateway;
  type Rendezvous = HttpRendezvous;

  async fn me(&self) -> Result<GetMeResponse, ApiError> {
    self.get("/me").await
  }

  async fn user(&self, user: UserId) -> Result<UserSummary, ApiError> {
    self.get(&format!("/users/{user}")).await
  }

  async fn search_users(&self, query: &str) -> Result<SearchUsersResponse, ApiError> {
    let encoded: String = url::form_urlencoded::byte_serialize(query.as_bytes()).collect();
    self.get(&format!("/users?query={encoded}")).await
  }

  async fn directory_people(
    &self,
    query: &DirectoryPeopleQuery,
  ) -> Result<DirectoryPeopleResponse, ApiError> {
    let parameters = encoded_query(&[
      ("query", Some(query.query.clone())),
      (
        "kind",
        query.maybe_kind.as_ref().map(|kind| kind.as_str().to_owned()),
      ),
      ("organization", query.maybe_organization.clone()),
      ("department", query.maybe_department.clone()),
      ("title", query.maybe_title.clone()),
      ("space_id", query.maybe_space_id.map(|space| space.to_string())),
      ("after", query.maybe_after.clone()),
    ]);
    self.get(&format!("/directory/people{parameters}")).await
  }

  async fn directory_filters(
    &self,
    query: &DirectoryFiltersQuery,
  ) -> Result<DirectoryFiltersResponse, ApiError> {
    let parameters = encoded_query(&[
      (
        "kind",
        query.maybe_kind.as_ref().map(|kind| kind.as_str().to_owned()),
      ),
      ("space_id", query.maybe_space_id.map(|space| space.to_string())),
    ]);
    self.get(&format!("/directory/filters{parameters}")).await
  }

  async fn directory_channels(
    &self,
    query: &DirectoryChannelsQuery,
  ) -> Result<DirectoryChannelsResponse, ApiError> {
    let parameters = encoded_query(&[
      ("query", Some(query.query.clone())),
      ("space_id", query.maybe_space_id.map(|space| space.to_string())),
      ("after", query.maybe_after.clone()),
    ]);
    self.get(&format!("/directory/channels{parameters}")).await
  }

  async fn directory_invitations(
    &self,
    query: &DirectoryInvitationsQuery,
  ) -> Result<DirectoryInvitationsResponse, ApiError> {
    let parameters = encoded_query(&[
      ("query", Some(query.query.clone())),
      ("space_id", query.maybe_space_id.map(|space| space.to_string())),
      ("after", query.maybe_after.map(|invite| invite.to_string())),
    ]);
    self.get(&format!("/directory/invitations{parameters}")).await
  }

  async fn register_device(&self, request: &RegisterDeviceRequest) -> Result<DeviceResponse, ApiError> {
    self.send_json(Method::POST, "/devices", request).await
  }

  async fn list_user_devices(&self, user: UserId) -> Result<ListDevicesResponse, ApiError> {
    self.get(&format!("/users/{user}/devices")).await
  }

  async fn update_device(
    &self,
    device: DeviceId,
    request: &UpdateDeviceRequest,
  ) -> Result<DeviceResponse, ApiError> {
    self
      .send_json(Method::PATCH, &format!("/devices/{device}"), request)
      .await
  }

  async fn put_identity_key(
    &self,
    request: &UploadIdentityKeyRequest,
  ) -> Result<IdentityKeyResponse, ApiError> {
    self.send_json(Method::PUT, "/me/identity-key", request).await
  }

  async fn identity_key(&self, user: UserId) -> Result<Option<IdentityKeyResponse>, ApiError> {
    match self.read_enrollment(user).await? {
      Enrollment::Known(enrollment) => Ok(enrollment.maybe_identity_key),
      Enrollment::NoEndpoint => found(self.get(&format!("/users/{user}/identity-key")).await),
    }
  }

  async fn enrollment(&self, user: UserId) -> Result<UserEnrollmentResponse, ApiError> {
    match self.read_enrollment(user).await? {
      Enrollment::Known(enrollment) => Ok(enrollment),
      Enrollment::NoEndpoint => Ok(UserEnrollmentResponse {
        maybe_identity_key: found(self.get(&format!("/users/{user}/identity-key")).await)?,
        maybe_device_list: found(self.get(&format!("/users/{user}/device-list")).await)?,
      }),
    }
  }

  async fn put_device_list(&self, request: &PutDeviceListRequest) -> Result<DeviceListResponse, ApiError> {
    self.send_json(Method::PUT, "/me/device-list", request).await
  }

  async fn revoke_device(&self, device: DeviceId) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(Method::DELETE, &format!("/devices/{device}"), None)
      .await
  }

  async fn announce_device_link(
    &self,
    request: &CreateDeviceLinkRequest,
  ) -> Result<DeviceLinkRequest, ApiError> {
    self.send_json(Method::POST, "/device-links", request).await
  }

  async fn device_links(&self) -> Result<Vec<DeviceLinkRequest>, ApiError> {
    Ok(
      self
        .get::<ListDeviceLinksResponse>("/device-links")
        .await?
        .requests,
    )
  }

  async fn reject_device_link(&self, request_id: &str) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(Method::POST, &format!("/device-links/{request_id}/reject"), None)
      .await
  }

  async fn withdraw_device_link(&self, request_id: &str) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(Method::DELETE, &format!("/device-links/{request_id}"), None)
      .await
  }

  async fn expiring_guests(&self) -> Result<ListExpiringGuestsResponse, ApiError> {
    self.get("/guests/expiring").await
  }

  async fn acknowledge_sponsorships(&self, request: &AcknowledgeSponsorshipsRequest) -> Result<(), ApiError> {
    self
      .send_without_response(
        Method::POST,
        "/guests/new-sponsorships/acknowledge",
        Some(request),
      )
      .await
  }

  async fn extend_guest(
    &self,
    space: SpaceId,
    user: UserId,
    request: &ExtendGuestRequest,
  ) -> Result<(), ApiError> {
    let _: SpaceMemberResponse = self
      .send_json(
        Method::POST,
        &format!("/spaces/{space}/guests/{user}/extend"),
        request,
      )
      .await?;
    Ok(())
  }

  async fn list_identity_resets(&self, after: u64) -> Result<ListIdentityResetsResponse, ApiError> {
    self.get(&format!("/identity-resets?after={after}")).await
  }

  async fn start_identity_reset(
    &self,
    user: UserId,
    request: &StartIdentityResetRequest,
  ) -> Result<(), ApiError> {
    self
      .send_without_response(
        Method::POST,
        &format!("/admin/users/{user}/encryption-reset"),
        Some(request),
      )
      .await
  }

  async fn finish_identity_reset(&self, user: UserId, reset: IdentityResetId) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(
        Method::POST,
        &format!("/admin/users/{user}/encryption-reset/{reset}/finish"),
        None,
      )
      .await
  }

  async fn withdraw_identity_reset(&self, user: UserId, reset: IdentityResetId) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(
        Method::DELETE,
        &format!("/admin/users/{user}/encryption-reset/{reset}"),
        None,
      )
      .await
  }

  async fn confirm_identity_reset(
    &self,
    user: UserId,
    reset: IdentityResetId,
    request: &ConfirmIdentityResetRequest,
  ) -> Result<(), ApiError> {
    self
      .send_without_response(
        Method::PUT,
        &format!("/admin/users/{user}/encryption-reset/{reset}/confirmation"),
        Some(request),
      )
      .await
  }

  async fn my_org_recovery_shares(&self) -> Result<OrgRecoverySharesResponse, ApiError> {
    self.get("/org-recovery/shares/mine").await
  }

  async fn org_recovery_status(&self) -> Result<OrgRecoveryStatusResponse, ApiError> {
    self.get("/org-recovery/status").await
  }

  async fn put_org_recovery_shares(&self, request: &PutOrgRecoverySharesRequest) -> Result<(), ApiError> {
    self
      .send_without_response(Method::PUT, "/org-recovery/shares", Some(request))
      .await
  }

  async fn open_recovery_requests(&self) -> Result<ListRecoveryRequestsResponse, ApiError> {
    self.get("/org-recovery/requests").await
  }

  async fn approve_recovery(
    &self,
    id: RecoveryRequestId,
    request: &ApproveRecoveryRequest,
  ) -> Result<RecoveryRequestResponse, ApiError> {
    self
      .send_json(
        Method::POST,
        &format!("/org-recovery/requests/{id}/approve"),
        request,
      )
      .await
  }

  async fn deny_recovery(&self, id: RecoveryRequestId) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(Method::POST, &format!("/org-recovery/requests/{id}/deny"), None)
      .await
  }

  async fn put_recovery_share(
    &self,
    id: RecoveryRequestId,
    request: &PutRecoveryShareRequest,
  ) -> Result<(), ApiError> {
    self
      .send_without_response(
        Method::PUT,
        &format!("/org-recovery/requests/{id}/share"),
        Some(request),
      )
      .await
  }

  async fn recovery_material(&self, id: RecoveryRequestId) -> Result<RecoveryMaterialResponse, ApiError> {
    self.get(&format!("/org-recovery/requests/{id}/material")).await
  }

  async fn put_recovery_result(
    &self,
    id: RecoveryRequestId,
    request: &RecoveryResultPayload,
  ) -> Result<(), ApiError> {
    self
      .send_without_response(
        Method::PUT,
        &format!("/org-recovery/requests/{id}/result"),
        Some(request),
      )
      .await
  }

  async fn admin_join_requests(&self) -> Result<Vec<AdminJoinRequestResponse>, ApiError> {
    Ok(
      self
        .get::<ListAdminJoinRequestsResponse>("/admin-join-requests")
        .await?
        .requests,
    )
  }

  async fn request_admin_join(
    &self,
    conversation: ConversationId,
  ) -> Result<AdminJoinRequestResponse, ApiError> {
    self
      .send_json(
        Method::POST,
        &format!("/conversations/{conversation}/admin-join-requests"),
        &serde_json::json!({}),
      )
      .await
  }

  async fn approve_admin_join(
    &self,
    conversation: ConversationId,
    user: UserId,
  ) -> Result<ConversationMemberResponse, ApiError> {
    self
      .send_json(
        Method::POST,
        &format!("/conversations/{conversation}/admin-join-requests/{user}/approve"),
        &serde_json::json!({}),
      )
      .await
  }

  async fn close_admin_join(&self, conversation: ConversationId, user: UserId) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(
        Method::DELETE,
        &format!("/conversations/{conversation}/admin-join-requests/{user}"),
        None,
      )
      .await
  }

  async fn upload_key_packages(
    &self,
    device: DeviceId,
    request: &UploadKeyPackagesRequest,
  ) -> Result<KeyPackageStatusResponse, ApiError> {
    self
      .send_json(Method::POST, &format!("/devices/{device}/key-packages"), request)
      .await
  }

  async fn key_package_status(&self, device: DeviceId) -> Result<KeyPackageStatusResponse, ApiError> {
    self.get(&format!("/devices/{device}/key-packages")).await
  }

  async fn claim_key_packages(
    &self,
    user: UserId,
    request: &ClaimKeyPackagesRequest,
  ) -> Result<ClaimKeyPackagesResponse, ApiError> {
    self
      .send_json(
        Method::POST,
        &format!("/users/{user}/key-packages/claim"),
        request,
      )
      .await
  }

  async fn list_spaces(&self) -> Result<ListSpacesResponse, ApiError> {
    self.get("/spaces").await
  }

  async fn list_space_members(&self, space: SpaceId) -> Result<ListSpaceMembersResponse, ApiError> {
    self.get(&format!("/spaces/{space}/members")).await
  }

  async fn list_conversations(&self) -> Result<ListConversationsResponse, ApiError> {
    self.get("/conversations").await
  }

  async fn list_user_group_rosters(&self) -> Result<ListUserGroupRostersResponse, ApiError> {
    self.get("/user-groups/rosters").await
  }

  async fn list_custom_emoji(&self) -> Result<teamcraft_proto::ListCustomEmojiResponse, ApiError> {
    self.get("/custom-emoji").await
  }

  async fn create_custom_emoji(
    &self,
    request: &teamcraft_proto::CreateCustomEmojiRequest,
  ) -> Result<teamcraft_proto::CustomEmojiResponse, ApiError> {
    self.send_json(Method::POST, "/custom-emoji", request).await
  }

  async fn rename_custom_emoji(
    &self,
    emoji: teamcraft_proto::CustomEmojiId,
    request: &teamcraft_proto::RenameCustomEmojiRequest,
  ) -> Result<teamcraft_proto::CustomEmojiResponse, ApiError> {
    self
      .send_json(Method::PUT, &format!("/custom-emoji/{emoji}"), request)
      .await
  }

  async fn delete_custom_emoji(&self, emoji: teamcraft_proto::CustomEmojiId) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(Method::DELETE, &format!("/custom-emoji/{emoji}"), None)
      .await
  }

  async fn download_custom_emoji(
    &self,
    emoji: teamcraft_proto::CustomEmojiId,
  ) -> Result<teamcraft_proto::CustomEmojiDownloadResponse, ApiError> {
    self.get(&format!("/custom-emoji/{emoji}/download")).await
  }

  async fn list_sticker_packs(&self) -> Result<teamcraft_proto::ListStickerPacksResponse, ApiError> {
    self.get("/sticker-packs").await
  }

  async fn upload_sticker_picture(
    &self,
    request: &teamcraft_proto::UploadStickerPictureRequest,
  ) -> Result<teamcraft_proto::StickerPictureResponse, ApiError> {
    self.send_json(Method::POST, "/sticker-pictures", request).await
  }

  async fn save_sticker_pack(
    &self,
    pack: teamcraft_proto::StickerPackKey,
    request: &teamcraft_proto::SaveStickerPackRequest,
  ) -> Result<teamcraft_proto::StickerPackResponse, ApiError> {
    self
      .send_json(Method::PUT, &format!("/sticker-packs/{pack}"), request)
      .await
  }

  async fn delete_sticker_pack(&self, pack: teamcraft_proto::StickerPackKey) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(Method::DELETE, &format!("/sticker-packs/{pack}"), None)
      .await
  }

  async fn download_sticker_picture(
    &self,
    sha256: teamcraft_proto::CustomEmojiHash,
  ) -> Result<teamcraft_proto::StickerPictureDownloadResponse, ApiError> {
    self.get(&format!("/sticker-pictures/{sha256}/download")).await
  }

  async fn conversation(&self, conversation: ConversationId) -> Result<ConversationResponse, ApiError> {
    self.get(&format!("/conversations/{conversation}")).await
  }

  async fn list_members(
    &self,
    conversation: ConversationId,
  ) -> Result<ListConversationMembersResponse, ApiError> {
    self.get(&format!("/conversations/{conversation}/members")).await
  }

  async fn create_channel(
    &self,
    space: SpaceId,
    request: &CreateChannelRequest,
  ) -> Result<ConversationResponse, ApiError> {
    self
      .send_json(Method::POST, &format!("/spaces/{space}/channels"), request)
      .await
  }

  async fn create_workspace_calendar(
    &self,
    request: &teamcraft_proto::CreateTeamCalendarRequest,
  ) -> Result<teamcraft_proto::CalendarResponse, ApiError> {
    self
      .send_json(Method::POST, "/workspace/calendars", request)
      .await
  }

  async fn ensure_workspace_members_group(&self) -> Result<SpaceMembersGroupResponse, ApiError> {
    self.send_json(Method::PUT, "/workspace/members-group", &()).await
  }

  async fn ensure_space_members_group(&self, space: SpaceId) -> Result<SpaceMembersGroupResponse, ApiError> {
    self
      .send_json(Method::PUT, &format!("/spaces/{space}/members-group"), &())
      .await
  }

  async fn list_calendars(&self) -> Result<teamcraft_proto::ListCalendarsResponse, ApiError> {
    self.get("/me/calendars").await
  }

  async fn create_personal_calendar(
    &self,
    request: &teamcraft_proto::CreatePersonalCalendarRequest,
  ) -> Result<teamcraft_proto::CalendarResponse, ApiError> {
    self.send_json(Method::POST, "/me/calendars", request).await
  }

  async fn create_team_calendar(
    &self,
    space: SpaceId,
    request: &teamcraft_proto::CreateTeamCalendarRequest,
  ) -> Result<teamcraft_proto::CalendarResponse, ApiError> {
    self
      .send_json(Method::POST, &format!("/spaces/{space}/calendars"), request)
      .await
  }

  async fn update_calendar(
    &self,
    calendar: teamcraft_proto::CalendarId,
    request: &teamcraft_proto::UpdateCalendarRequest,
  ) -> Result<teamcraft_proto::CalendarResponse, ApiError> {
    self
      .send_json(Method::PATCH, &format!("/calendars/{calendar}"), request)
      .await
  }

  async fn delete_calendar(&self, calendar: teamcraft_proto::CalendarId) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(Method::DELETE, &format!("/calendars/{calendar}"), None)
      .await
  }

  async fn set_calendar_protection(
    &self,
    calendar: teamcraft_proto::CalendarId,
    request: &teamcraft_proto::SetCalendarProtectionRequest,
  ) -> Result<teamcraft_proto::CalendarResponse, ApiError> {
    self
      .send_json(Method::PUT, &format!("/calendars/{calendar}/protection"), request)
      .await
  }

  async fn ensure_calendar_share_group(
    &self,
    calendar: teamcraft_proto::CalendarId,
  ) -> Result<teamcraft_proto::CalendarShareGroupResponse, ApiError> {
    self
      .send_json(Method::PUT, &format!("/calendars/{calendar}/share-group"), &())
      .await
  }

  async fn set_calendar_share(
    &self,
    calendar: teamcraft_proto::CalendarId,
    user: UserId,
    request: &teamcraft_proto::SetCalendarShareRequest,
  ) -> Result<teamcraft_proto::CalendarResponse, ApiError> {
    self
      .send_json(
        Method::PUT,
        &format!("/calendars/{calendar}/shares/{user}"),
        request,
      )
      .await
  }

  async fn remove_calendar_share(
    &self,
    calendar: teamcraft_proto::CalendarId,
    user: UserId,
  ) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(
        Method::DELETE,
        &format!("/calendars/{calendar}/shares/{user}"),
        None,
      )
      .await
  }

  async fn set_calendar_team_share(
    &self,
    calendar: teamcraft_proto::CalendarId,
    request: &teamcraft_proto::SetCalendarTeamShareRequest,
  ) -> Result<teamcraft_proto::CalendarResponse, ApiError> {
    self
      .send_json(Method::PUT, &format!("/calendars/{calendar}/team-share"), request)
      .await
  }

  async fn end_calendar_team_share(&self, calendar: teamcraft_proto::CalendarId) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(Method::DELETE, &format!("/calendars/{calendar}/team-share"), None)
      .await
  }

  async fn put_calendar_object(
    &self,
    calendar: teamcraft_proto::CalendarId,
    event: teamcraft_proto::CalendarEventId,
    request: &teamcraft_proto::PutCalendarObjectRequest,
  ) -> Result<teamcraft_proto::CalendarObjectWriteResponse, ApiError> {
    self
      .send_json(
        Method::PUT,
        &format!("/calendars/{calendar}/objects/{event}"),
        request,
      )
      .await
  }

  async fn delete_calendar_object(
    &self,
    calendar: teamcraft_proto::CalendarId,
    event: teamcraft_proto::CalendarEventId,
    request: &teamcraft_proto::DeleteCalendarObjectRequest,
  ) -> Result<teamcraft_proto::CalendarObjectWriteResponse, ApiError> {
    self
      .send_json(
        Method::DELETE,
        &format!("/calendars/{calendar}/objects/{event}"),
        request,
      )
      .await
  }

  async fn list_calendar_objects(
    &self,
    calendar: teamcraft_proto::CalendarId,
    query: &teamcraft_proto::ListCalendarObjectsQuery,
  ) -> Result<teamcraft_proto::ListCalendarObjectsResponse, ApiError> {
    let parameters = query_string(&[
      ("after", query.maybe_after.map(|after| after.to_string())),
      ("limit", query.maybe_limit.map(|limit| limit.to_string())),
      ("with_deleted", query.with_deleted.then(|| "true".to_owned())),
    ]);
    self
      .get(&format!("/calendars/{calendar}/objects{parameters}"))
      .await
  }

  async fn calendar_changes(
    &self,
    calendar: teamcraft_proto::CalendarId,
    query: &teamcraft_proto::CalendarChangesQuery,
  ) -> Result<teamcraft_proto::CalendarChangesResponse, ApiError> {
    let parameters = encoded_query(&[
      ("since", Some(query.since.as_str().to_owned())),
      ("limit", query.maybe_limit.map(|limit| limit.to_string())),
    ]);
    self
      .get(&format!("/calendars/{calendar}/changes{parameters}"))
      .await
  }

  async fn list_busy_records(&self) -> Result<teamcraft_proto::ListBusyRecordsResponse, ApiError> {
    self.get("/me/busy-records").await
  }

  async fn put_busy_records(
    &self,
    source: &teamcraft_proto::BusySourceKey,
    request: &teamcraft_proto::PutBusyRecordsRequest,
  ) -> Result<(), ApiError> {
    self
      .send_without_response(Method::PUT, &format!("/me/busy-records/{source}"), Some(request))
      .await
  }

  async fn email_reminder_availability(
    &self,
  ) -> Result<teamcraft_proto::EmailReminderAvailabilityResponse, ApiError> {
    self.get("/calendars/email-reminders/availability").await
  }

  async fn put_email_reminders(
    &self,
    calendar: teamcraft_proto::CalendarId,
    event: teamcraft_proto::CalendarEventId,
    request: &teamcraft_proto::PutEmailRemindersRequest,
  ) -> Result<teamcraft_proto::PutEmailRemindersResponse, ApiError> {
    self
      .send_json(
        Method::PUT,
        &format!("/calendars/{calendar}/events/{event}/email-reminders"),
        request,
      )
      .await
  }

  async fn free_busy(
    &self,
    query: &teamcraft_proto::FreeBusyQuery,
  ) -> Result<teamcraft_proto::FreeBusyResponse, ApiError> {
    let parameters = encoded_query(&[
      ("users", Some(query.users.clone())),
      ("from", Some(query.from.to_string())),
      ("to", Some(query.to.to_string())),
    ]);
    self.get(&format!("/free-busy{parameters}")).await
  }

  async fn create_dm(&self, request: &CreateDmRequest) -> Result<ConversationResponse, ApiError> {
    self.send_json(Method::POST, "/dms", request).await
  }

  async fn create_group_dm(&self, request: &CreateGroupDmRequest) -> Result<ConversationResponse, ApiError> {
    self.send_json(Method::POST, "/group-dms", request).await
  }

  async fn add_member(
    &self,
    conversation: ConversationId,
    request: &AddConversationMemberRequest,
  ) -> Result<ConversationMemberResponse, ApiError> {
    self
      .send_json(
        Method::POST,
        &format!("/conversations/{conversation}/members"),
        request,
      )
      .await
  }

  async fn check_member_removal(&self, conversation: ConversationId, user: UserId) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(
        Method::GET,
        &format!("/conversations/{conversation}/members/{user}/removal"),
        None,
      )
      .await
  }

  async fn remove_member(&self, conversation: ConversationId, user: UserId) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(
        Method::DELETE,
        &format!("/conversations/{conversation}/members/{user}"),
        None,
      )
      .await
  }

  async fn check_leave(
    &self,
    conversation: ConversationId,
    me: UserId,
    deletes_if_last: bool,
  ) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(
        Method::GET,
        &format!("/conversations/{conversation}/members/{me}/removal?delete_if_last={deletes_if_last}"),
        None,
      )
      .await
  }

  async fn leave_conversation(
    &self,
    conversation: ConversationId,
    me: UserId,
    deletes_if_last: bool,
  ) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(
        Method::DELETE,
        &format!("/conversations/{conversation}/members/{me}?delete_if_last={deletes_if_last}"),
        None,
      )
      .await
  }

  async fn delete_space(&self, space: SpaceId, request: &DeleteSpaceRequest) -> Result<(), ApiError> {
    // An unsigned deletion goes without a body, as before signed space deletions.
    let maybe_body = request.maybe_signed_deletion.as_ref().map(|_| request);
    self
      .send_without_response(Method::DELETE, &format!("/spaces/{space}"), maybe_body)
      .await
  }

  async fn space_deletion_preview(&self, space: SpaceId) -> Result<SpaceDeletionPreviewResponse, ApiError> {
    self.get(&format!("/spaces/{space}/deletion")).await
  }

  async fn delete_conversation(
    &self,
    conversation: ConversationId,
    request: &DeleteConversationRequest,
  ) -> Result<(), ApiError> {
    self
      .send_without_response(
        Method::DELETE,
        &format!("/conversations/{conversation}"),
        Some(request),
      )
      .await
  }

  async fn admin_channels_of(&self, user: UserId) -> Result<Vec<ConversationId>, ApiError> {
    let mut channels = Vec::new();
    loop {
      let after = channels
        .last()
        .map(|last: &ConversationId| format!("&after={last}"))
        .unwrap_or_default();
      let page: ListAdminConversationsResponse = self
        .get(&format!("/admin/conversations?user_id={user}{after}"))
        .await?;
      channels.extend(page.conversations.iter().map(|channel| channel.id));
      if !page.has_more || page.conversations.is_empty() {
        return Ok(channels);
      }
    }
  }

  async fn admin_remove_from_chats(&self, user: UserId) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(
        Method::POST,
        &format!("/admin/users/{user}/remove-from-chats"),
        None,
      )
      .await
  }

  async fn admin_remove_leaver_from_chats(&self, user: UserId) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(
        Method::POST,
        &format!("/admin/users/{user}/remove-from-chats?as_leaver=true"),
        None,
      )
      .await
  }

  async fn admin_list_leavers(
    &self,
    query: &teamcraft_proto::ListLeaversQuery,
  ) -> Result<teamcraft_proto::ListLeaversResponse, ApiError> {
    let mut params = Vec::new();
    if let Some(after) = query.maybe_after {
      params.push(format!("after={after}"));
    }
    if let Some(device) = query.maybe_device_id {
      params.push(format!("device_id={device}"));
    }
    let query = if params.is_empty() {
      String::new()
    } else {
      format!("?{}", params.join("&"))
    };
    self.get(&format!("/admin/leavers{query}")).await
  }

  async fn admin_claim_leaver(
    &self,
    user: UserId,
    request: &teamcraft_proto::ClaimLeaverRequest,
  ) -> Result<(), ApiError> {
    self
      .send_without_response(
        Method::POST,
        &format!("/admin/leavers/{user}/claim"),
        Some(request),
      )
      .await
  }

  async fn admin_delete_user(&self, user: UserId) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(Method::DELETE, &format!("/admin/users/{user}"), None)
      .await
  }

  async fn admin_assign_channel_owner(
    &self,
    conversation: ConversationId,
    user: UserId,
  ) -> Result<(), ApiError> {
    self
      .send_without_response(
        Method::POST,
        &format!("/admin/conversations/{conversation}/owner"),
        Some(&teamcraft_proto::AssignChannelOwnerRequest { user_id: user }),
      )
      .await
  }

  async fn update_member(
    &self,
    conversation: ConversationId,
    user: UserId,
    request: &UpdateConversationMemberRequest,
  ) -> Result<(), ApiError> {
    let path = format!("/conversations/{conversation}/members/{user}");
    self
      .send_without_response(Method::PATCH, &path, Some(request))
      .await
  }

  async fn set_read_position(
    &self,
    conversation: ConversationId,
    request: &SetReadPositionRequest,
  ) -> Result<(), ApiError> {
    let path = format!("/conversations/{conversation}/read-position");
    self
      .send_without_response(Method::PUT, &path, Some(request))
      .await
  }

  async fn mark_reactions_seen(
    &self,
    conversation: ConversationId,
    request: &teamcraft_proto::MarkReactionsSeenRequest,
  ) -> Result<(), ApiError> {
    let path = format!("/conversations/{conversation}/reactions-seen");
    self
      .send_without_response(Method::PUT, &path, Some(request))
      .await
  }

  async fn set_thread_read(
    &self,
    conversation: ConversationId,
    thread: teamcraft_proto::ThreadId,
    request: &teamcraft_proto::SetThreadReadRequest,
  ) -> Result<(), ApiError> {
    let path = format!("/conversations/{conversation}/threads/{thread}/read");
    self
      .send_without_response(Method::PUT, &path, Some(request))
      .await
  }

  async fn set_presence(&self, request: &SetPresenceRequest) -> Result<(), ApiError> {
    self
      .send_without_response(Method::PUT, "/me/presence", Some(request))
      .await
  }

  async fn set_custom_status(
    &self,
    request: &teamcraft_proto::SetCustomStatusRequest,
  ) -> Result<(), ApiError> {
    self
      .send_without_response(Method::PUT, "/me/status", Some(request))
      .await
  }

  async fn clear_custom_status(&self) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(Method::DELETE, "/me/status", None)
      .await
  }

  async fn list_presence(&self, users: &[UserId]) -> Result<ListPresenceResponse, ApiError> {
    let ids: Vec<String> = users.iter().map(ToString::to_string).collect();
    let parameters = query_string(&[("user_ids", Some(ids.join(",")))]);
    self.get(&format!("/presence{parameters}")).await
  }

  async fn get_privacy(&self) -> Result<PrivacyResponse, ApiError> {
    self.get("/me/privacy").await
  }

  async fn put_privacy(&self, request: &UpdatePrivacyRequest) -> Result<PrivacyResponse, ApiError> {
    self.send_json(Method::PUT, "/me/privacy", request).await
  }

  async fn list_call_history(
    &self,
    query: &ListCallHistoryQuery,
  ) -> Result<ListCallHistoryResponse, ApiError> {
    let parameters = query_string(&[
      ("before", query.maybe_before.map(|id| id.to_string())),
      ("limit", query.maybe_limit.map(|limit| limit.to_string())),
    ]);
    self.get(&format!("/calls/history{parameters}")).await
  }

  async fn create_call_join_token(
    &self,
    conversation: ConversationId,
    request: &CreateCallJoinTokenRequest,
  ) -> Result<CallJoinTokenResponse, ApiError> {
    self
      .send_json(
        Method::POST,
        &format!("/conversations/{conversation}/call/join-token"),
        request,
      )
      .await
  }

  async fn create_call_probe_ticket(
    &self,
    request: &CreateCallProbeTicketRequest,
  ) -> Result<CallProbeTicketResponse, ApiError> {
    self.send_json(Method::POST, "/calls/probe-ticket", request).await
  }

  async fn running_call(&self, conversation: ConversationId) -> Result<Option<CallStateResponse>, ApiError> {
    match self.get(&format!("/conversations/{conversation}/call")).await {
      Ok(call) => Ok(Some(call)),
      Err(error) if error.error_code() == Some(&ErrorCode::CallNotFound) => Ok(None),
      Err(error) => Err(error),
    }
  }

  async fn running_calls(&self) -> Result<Option<Vec<CallStateResponse>>, ApiError> {
    match self.get::<ListRunningCallsResponse>("/calls").await {
      Ok(list) => Ok(Some(list.calls)),
      // A server from before the endpoint: the call events alone keep the roster.
      Err(error) if error.is_not_found() => Ok(None),
      Err(error) => Err(error),
    }
  }

  async fn create_instant_meeting(
    &self,
    request: &CreateInstantMeetingRequest,
  ) -> Result<MeetingResponse, ApiError> {
    self.send_json(Method::POST, "/meetings/instant", request).await
  }

  async fn cancel_meeting(&self, meeting: MeetingId) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(Method::DELETE, &format!("/meetings/{meeting}"), None)
      .await
  }

  async fn list_meetings(
    &self,
    query: &teamcraft_proto::ListMeetingsQuery,
  ) -> Result<teamcraft_proto::ListMeetingsResponse, ApiError> {
    let mut parameters = Vec::new();
    if let Some(from) = query.maybe_from {
      parameters.push(format!("from={}", from.0));
    }
    if let Some(to) = query.maybe_to {
      parameters.push(format!("to={}", to.0));
    }
    if let Some(limit) = query.maybe_limit {
      parameters.push(format!("limit={limit}"));
    }
    self.get(&format!("/meetings?{}", parameters.join("&"))).await
  }

  async fn set_meeting_rsvp(
    &self,
    meeting: MeetingId,
    status: teamcraft_proto::RsvpStatus,
  ) -> Result<(), ApiError> {
    self
      .send_without_response(
        Method::PUT,
        &format!("/meetings/{meeting}/rsvp"),
        Some(&teamcraft_proto::SetRsvpRequest { status }),
      )
      .await
  }

  async fn put_meeting_admitters(
    &self,
    conversation: ConversationId,
    request: &PutMeetingAdmittersRequest,
  ) -> Result<(), ApiError> {
    self
      .send_without_response(
        Method::PUT,
        &format!("/conversations/{conversation}/meeting-admitters"),
        Some(request),
      )
      .await
  }

  async fn meeting_admitters(
    &self,
    conversation: ConversationId,
  ) -> Result<MeetingAdmittersResponse, ApiError> {
    self
      .get(&format!("/conversations/{conversation}/meeting-admitters"))
      .await
  }

  async fn put_meeting_hosts(
    &self,
    conversation: ConversationId,
    request: &PutMeetingHostsRequest,
  ) -> Result<(), ApiError> {
    self
      .send_without_response(
        Method::PUT,
        &format!("/conversations/{conversation}/meeting-hosts"),
        Some(request),
      )
      .await
  }

  async fn meeting_hosts(&self, conversation: ConversationId) -> Result<MeetingHostsResponse, ApiError> {
    self
      .get(&format!("/conversations/{conversation}/meeting-hosts"))
      .await
  }

  async fn decline_call(
    &self,
    conversation: ConversationId,
    request: &DeclineCallRequest,
  ) -> Result<(), ApiError> {
    let path = format!("/conversations/{conversation}/call/decline");
    self
      .send_without_response(Method::POST, &path, Some(request))
      .await
  }

  async fn move_call(&self, conversation: ConversationId, request: &MoveCallRequest) -> Result<(), ApiError> {
    let path = format!("/conversations/{conversation}/call/move");
    self
      .send_without_response(Method::POST, &path, Some(request))
      .await
  }

  async fn send_message(
    &self,
    conversation: ConversationId,
    request: &SendMessageRequest,
  ) -> Result<MessageResponse, ApiError> {
    self
      .send_json(
        Method::POST,
        &format!("/conversations/{conversation}/messages"),
        request,
      )
      .await
  }

  async fn provision_users(
    &self,
    request: &ProvisionUsersRequest,
  ) -> Result<ProvisionUsersResponse, ApiError> {
    self.send_json(Method::POST, "/admin/import/users", request).await
  }

  async fn import_dm(&self, request: &ImportDmRequest) -> Result<ConversationResponse, ApiError> {
    self.send_json(Method::POST, "/admin/import/dms", request).await
  }

  async fn import_messages(
    &self,
    conversation: ConversationId,
    request: &ImportMessagesRequest,
  ) -> Result<ImportMessagesResponse, ApiError> {
    self
      .send_json(
        Method::POST,
        &format!("/admin/import/conversations/{conversation}/messages"),
        request,
      )
      .await
  }

  async fn set_import_member_state(
    &self,
    conversation: ConversationId,
    user: UserId,
    request: &ImportMemberStateRequest,
  ) -> Result<(), ApiError> {
    self
      .send_without_response(
        Method::PUT,
        &format!("/admin/import/conversations/{conversation}/members/{user}"),
        Some(request),
      )
      .await
  }

  async fn finish_import(&self, conversation: ConversationId) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(
        Method::POST,
        &format!("/admin/import/conversations/{conversation}/finish"),
        None,
      )
      .await
  }

  async fn admin_space_names(&self) -> Result<Vec<(SpaceId, String)>, ApiError> {
    let spaces: teamcraft_proto::ListAdminSpacesResponse = self.get("/admin/spaces").await?;
    Ok(
      spaces
        .spaces
        .into_iter()
        .map(|space| (space.id, space.name))
        .collect(),
    )
  }

  async fn admin_channel_names(
    &self,
    space: SpaceId,
  ) -> Result<Vec<(ConversationId, Option<String>)>, ApiError> {
    let mut channels = Vec::new();
    loop {
      let after = channels
        .last()
        .map(|(last, _): &(ConversationId, Option<String>)| format!("&after={last}"))
        .unwrap_or_default();
      let page: ListAdminConversationsResponse = self
        .get(&format!("/admin/conversations?space_id={space}{after}"))
        .await?;
      channels.extend(
        page
          .conversations
          .iter()
          .map(|channel| (channel.id, channel.maybe_name.clone())),
      );
      if !page.has_more || page.conversations.is_empty() {
        return Ok(channels);
      }
    }
  }

  async fn admin_find_user(&self, username: &str) -> Result<Option<UserId>, ApiError> {
    let query: String = url::form_urlencoded::byte_serialize(username.as_bytes()).collect();
    let page: teamcraft_proto::ListAdminUsersResponse =
      self.get(&format!("/admin/users?query={query}")).await?;
    Ok(
      page
        .users
        .into_iter()
        .find(|user| {
          user
            .maybe_username
            .as_deref()
            .is_some_and(|name| name.eq_ignore_ascii_case(username))
        })
        .map(|user| user.id),
    )
  }

  async fn list_messages(
    &self,
    conversation: ConversationId,
    query: &ListMessagesQuery,
  ) -> Result<ListMessagesResponse, ApiError> {
    let parameters = query_string(&[
      ("before", query.maybe_before.map(|id| id.to_string())),
      ("after", query.maybe_after.map(|id| id.to_string())),
      ("limit", query.maybe_limit.map(|limit| limit.to_string())),
    ]);
    self
      .get(&format!("/conversations/{conversation}/messages{parameters}"))
      .await
  }

  async fn post_mls_commit(
    &self,
    conversation: ConversationId,
    request: &PostMlsCommitRequest,
  ) -> Result<PostMlsCommitResponse, ApiError> {
    self
      .send_json(
        Method::POST,
        &format!("/conversations/{conversation}/mls/commits"),
        request,
      )
      .await
  }

  async fn rewind_mls(
    &self,
    conversation: ConversationId,
    request: &PostMlsCommitRequest,
  ) -> Result<PostMlsCommitResponse, ApiError> {
    self
      .send_json(
        Method::POST,
        &format!("/conversations/{conversation}/mls/rewind"),
        request,
      )
      .await
  }

  async fn post_mls_message(
    &self,
    conversation: ConversationId,
    request: &PostMlsMessageRequest,
  ) -> Result<MlsMessageResponse, ApiError> {
    self
      .send_json(
        Method::POST,
        &format!("/conversations/{conversation}/mls/messages"),
        request,
      )
      .await
  }

  async fn list_mls_messages(
    &self,
    conversation: ConversationId,
    query: &ListMlsMessagesQuery,
  ) -> Result<ListMlsMessagesResponse, ApiError> {
    let parameters = mls_query(query);
    self
      .get(&format!("/conversations/{conversation}/mls{parameters}"))
      .await
  }

  async fn list_welcomes(
    &self,
    device: DeviceId,
    query: &ListMlsMessagesQuery,
  ) -> Result<ListMlsMessagesResponse, ApiError> {
    let parameters = mls_query(query);
    self.get(&format!("/devices/{device}/welcomes{parameters}")).await
  }

  async fn mls_strict_hint(
    &self,
    conversation: ConversationId,
    query: &teamcraft_proto::MlsStrictHintQuery,
  ) -> Result<teamcraft_proto::MlsStrictHintResponse, ApiError> {
    let parameters = query_string(&[("after", query.maybe_after.map(|after| after.to_string()))]);
    self
      .get(&format!("/conversations/{conversation}/mls/strict{parameters}"))
      .await
  }

  async fn mls_group_info(
    &self,
    conversation: ConversationId,
  ) -> Result<teamcraft_proto::MlsGroupInfoResponse, ApiError> {
    self
      .get(&format!("/conversations/{conversation}/mls/group-info"))
      .await
  }

  async fn put_mls_group_info(
    &self,
    conversation: ConversationId,
    request: &teamcraft_proto::PutMlsGroupInfoRequest,
  ) -> Result<(), ApiError> {
    self
      .send_without_response(
        Method::PUT,
        &format!("/conversations/{conversation}/mls/group-info"),
        Some(request),
      )
      .await
  }

  async fn put_key_bag(&self, request: &PutKeyBagRequest) -> Result<KeyBagResponse, ApiError> {
    self.send_json(Method::PUT, "/me/key-bag", request).await
  }

  async fn join_space(&self, space: SpaceId) -> Result<SpaceResponse, ApiError> {
    self
      .send_json(
        Method::POST,
        &format!("/spaces/{space}/join"),
        &serde_json::json!({}),
      )
      .await
  }

  async fn add_space_member(
    &self,
    space: SpaceId,
    request: &AddSpaceMemberRequest,
  ) -> Result<SpaceMemberResponse, ApiError> {
    self
      .send_json(Method::POST, &format!("/spaces/{space}/members"), request)
      .await
  }

  async fn join_conversation(&self, conversation: ConversationId) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(Method::POST, &format!("/conversations/{conversation}/join"), None)
      .await
  }

  async fn update_conversation(
    &self,
    conversation: ConversationId,
    request: &UpdateConversationRequest,
  ) -> Result<ConversationResponse, ApiError> {
    self
      .send_json(Method::PATCH, &format!("/conversations/{conversation}"), request)
      .await
  }

  async fn snooze_inactivity(
    &self,
    conversation: ConversationId,
    request: &teamcraft_proto::SnoozeInactivityRequest,
  ) -> Result<teamcraft_proto::ChannelInactivityStatus, ApiError> {
    self
      .send_json(
        Method::POST,
        &format!("/conversations/{conversation}/inactivity/snooze"),
        request,
      )
      .await
  }

  async fn move_conversation(
    &self,
    conversation: ConversationId,
    request: &MoveChannelRequest,
  ) -> Result<ConversationResponse, ApiError> {
    self
      .send_json(
        Method::PUT,
        &format!("/conversations/{conversation}/space"),
        request,
      )
      .await
  }

  async fn list_joinable(&self, space: SpaceId) -> Result<ListConversationsResponse, ApiError> {
    self
      .get(&format!("/conversations?space_id={space}&joinable=true"))
      .await
  }

  async fn create_space(&self, request: &CreateSpaceRequest) -> Result<SpaceResponse, ApiError> {
    self.send_json(Method::POST, "/spaces", request).await
  }

  async fn update_space(
    &self,
    space: SpaceId,
    request: &UpdateSpaceRequest,
  ) -> Result<SpaceResponse, ApiError> {
    self
      .send_json(Method::PATCH, &format!("/spaces/{space}"), request)
      .await
  }

  async fn list_categories(&self, space: SpaceId) -> Result<ListCategoriesResponse, ApiError> {
    self.get(&format!("/spaces/{space}/categories")).await
  }

  async fn create_category(
    &self,
    space: SpaceId,
    request: &CreateCategoryRequest,
  ) -> Result<CategoryResponse, ApiError> {
    self
      .send_json(Method::POST, &format!("/spaces/{space}/categories"), request)
      .await
  }

  async fn update_category(
    &self,
    space: SpaceId,
    category: CategoryId,
    request: &UpdateCategoryRequest,
  ) -> Result<CategoryResponse, ApiError> {
    self
      .send_json(
        Method::PATCH,
        &format!("/spaces/{space}/categories/{category}"),
        request,
      )
      .await
  }

  async fn delete_category(&self, space: SpaceId, category: CategoryId) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(
        Method::DELETE,
        &format!("/spaces/{space}/categories/{category}"),
        None,
      )
      .await
  }

  async fn create_invite(
    &self,
    space: SpaceId,
    request: &CreateInviteRequest,
  ) -> Result<InviteResponse, ApiError> {
    self
      .send_json(Method::POST, &format!("/spaces/{space}/invites"), request)
      .await
  }

  async fn list_invites(&self, space: SpaceId) -> Result<ListInvitesResponse, ApiError> {
    self.get(&format!("/spaces/{space}/invites")).await
  }

  async fn delete_invite(&self, space: SpaceId, invite: InviteId) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(Method::DELETE, &format!("/spaces/{space}/invites/{invite}"), None)
      .await
  }

  async fn resend_invite(&self, space: SpaceId, invite: InviteId) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(
        Method::POST,
        &format!("/spaces/{space}/invites/{invite}/resend"),
        None,
      )
      .await
  }

  async fn update_space_member(
    &self,
    space: SpaceId,
    user: UserId,
    request: &UpdateSpaceMemberRequest,
  ) -> Result<SpaceMemberResponse, ApiError> {
    self
      .send_json(Method::PATCH, &format!("/spaces/{space}/members/{user}"), request)
      .await
  }

  async fn remove_space_member(&self, space: SpaceId, user: UserId) -> Result<(), ApiError> {
    self
      // Honoured only when leaving: the confirmation said that channels only they are in go.
      .send_without_response::<()>(
        Method::DELETE,
        &format!("/spaces/{space}/members/{user}?delete_if_last=true"),
        None,
      )
      .await
  }

  async fn open_ballot_box(
    &self,
    conversation: ConversationId,
    message: MessageId,
    request: &teamcraft_proto::OpenBallotBoxRequest,
  ) -> Result<(), ApiError> {
    self
      .send_without_response(
        Method::PUT,
        &format!("/conversations/{conversation}/messages/{message}/ballot-box"),
        Some(request),
      )
      .await
  }

  async fn ballot_box(
    &self,
    conversation: ConversationId,
    message: MessageId,
  ) -> Result<teamcraft_proto::BallotBoxResponse, ApiError> {
    self
      .get(&format!(
        "/conversations/{conversation}/messages/{message}/ballot-box"
      ))
      .await
  }

  async fn set_ballot(
    &self,
    conversation: ConversationId,
    message: MessageId,
    maybe_request: Option<&teamcraft_proto::CastBallotRequest>,
  ) -> Result<teamcraft_proto::BallotBoxResponse, ApiError> {
    let path = format!("/conversations/{conversation}/messages/{message}/ballot-box/ballot");
    match maybe_request {
      Some(request) => self.send_json(Method::PUT, &path, request).await,
      None => {
        self
          .send_json(Method::DELETE, &path, &serde_json::json!({}))
          .await
      },
    }
  }

  async fn close_ballot_box(
    &self,
    conversation: ConversationId,
    message: MessageId,
  ) -> Result<teamcraft_proto::BallotBoxResponse, ApiError> {
    self
      .send_json(
        Method::POST,
        &format!("/conversations/{conversation}/messages/{message}/ballot-box/close"),
        &serde_json::json!({}),
      )
      .await
  }

  async fn set_message_pinned(
    &self,
    conversation: ConversationId,
    message: MessageId,
    is_pinned: bool,
  ) -> Result<(), ApiError> {
    let method = if is_pinned { Method::PUT } else { Method::DELETE };
    self
      .send_without_response::<()>(
        method,
        &format!("/conversations/{conversation}/messages/{message}/pin"),
        None,
      )
      .await
  }

  async fn acknowledge_message(
    &self,
    conversation: ConversationId,
    message: MessageId,
  ) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(
        Method::PUT,
        &format!("/conversations/{conversation}/messages/{message}/acknowledgement"),
        None,
      )
      .await
  }

  async fn list_threads(&self, query: &ListThreadsQuery) -> Result<ListThreadsResponse, ApiError> {
    let parameters = query_string(&[
      ("unread_only", query.unread_only.then(|| "true".to_string())),
      ("before", query.maybe_before.map(|id| id.to_string())),
      ("limit", query.maybe_limit.map(|limit| limit.to_string())),
    ]);
    self.get(&format!("/threads{parameters}")).await
  }

  async fn unread(&self) -> Result<UnreadResponse, ApiError> {
    self.get("/unread").await
  }

  async fn sync_heads(&self) -> Result<SyncHeadsResponse, ApiError> {
    self.get("/sync/heads").await
  }

  async fn read_receipts(
    &self,
    conversation: ConversationId,
  ) -> Result<teamcraft_proto::ReadReceiptsResponse, ApiError> {
    self
      .get(&format!("/conversations/{conversation}/read-receipts"))
      .await
  }

  async fn key_bag(&self) -> Result<KeyBagResponse, ApiError> {
    self.get("/me/key-bag").await
  }

  async fn personal_data(&self) -> Result<PersonalDataResponse, ApiError> {
    self.get("/me/personal-data").await
  }

  async fn security_log(&self, query: &ListAuditQuery) -> Result<ListAuditResponse, ApiError> {
    let parameters = encoded_query(&[
      ("before", query.maybe_before.map(|before| before.to_string())),
      ("limit", query.maybe_limit.map(|limit| limit.to_string())),
    ]);
    self.get(&format!("/me/security-log{parameters}")).await
  }

  async fn schedule_message(
    &self,
    conversation: ConversationId,
    request: &ScheduleMessageRequest,
  ) -> Result<ScheduledMessageResponse, ApiError> {
    self
      .send_json(
        Method::POST,
        &format!("/conversations/{conversation}/scheduled-messages"),
        request,
      )
      .await
  }

  async fn list_scheduled_messages(&self) -> Result<ListScheduledMessagesResponse, ApiError> {
    self.get("/me/scheduled-messages").await
  }

  async fn update_scheduled_message(
    &self,
    id: ScheduledMessageId,
    request: &UpdateScheduledMessageRequest,
  ) -> Result<ScheduledMessageResponse, ApiError> {
    self
      .send_json(Method::PUT, &format!("/me/scheduled-messages/{id}"), request)
      .await
  }

  async fn cancel_scheduled_message(&self, id: ScheduledMessageId) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(Method::DELETE, &format!("/me/scheduled-messages/{id}"), None)
      .await
  }

  async fn send_scheduled_message(
    &self,
    id: ScheduledMessageId,
  ) -> Result<SendScheduledMessageResponse, ApiError> {
    self
      .send_json(
        Method::POST,
        &format!("/me/scheduled-messages/{id}/send"),
        &serde_json::json!({}),
      )
      .await
  }

  fn server_clock_offset_ms(&self) -> Option<i64> {
    self.server_clock.offset_ms()
  }

  fn provider_tokens(&self) -> Option<super::ProviderTokens> {
    let id_token = self.tokens.id_token()?;
    let access_token = self.tokens.access_token().ok()?;
    Some(super::ProviderTokens {
      id_token,
      access_token,
      maybe_prover: self.tokens.dpop_prover(),
    })
  }

  fn ask_for_new_id_token(&self) {
    self.tokens.ask_for_new_id_token();
  }

  async fn put_role_evidence(
    &self,
    request: &teamcraft_proto::PutRoleEvidenceRequest,
  ) -> Result<(), ApiError> {
    self
      .send_without_response(Method::PUT, "/me/role-evidence", Some(request))
      .await
  }

  async fn put_identity_key_attestation(
    &self,
    request: &teamcraft_proto::PutIdentityKeyAttestationRequest,
  ) -> Result<(), ApiError> {
    self
      .send_without_response(Method::PUT, "/me/identity-key/attestation", Some(request))
      .await
  }

  async fn list_role_evidence(&self) -> Result<teamcraft_proto::ListRoleEvidenceResponse, ApiError> {
    self.get("/role-evidence").await
  }

  async fn list_workspace_log(
    &self,
    kind: &WorkspaceLogKind,
    query: &ListWorkspaceLogQuery,
  ) -> Result<ListWorkspaceLogResponse, ApiError> {
    let parameters = query_string(&[
      ("after", query.maybe_after.map(|version| version.to_string())),
      ("limit", query.maybe_limit.map(|limit| limit.to_string())),
    ]);
    self
      .get(&format!("{}{parameters}", workspace_log_path(kind, false)))
      .await
  }

  async fn append_workspace_log(
    &self,
    kind: &WorkspaceLogKind,
    request: &AppendWorkspaceLogRequest,
  ) -> Result<WorkspaceLogEntryResponse, ApiError> {
    self
      .send_json(Method::POST, workspace_log_path(kind, true), request)
      .await
  }

  async fn list_channel_role_log(
    &self,
    conversation: ConversationId,
    query: &teamcraft_proto::ListChannelRoleLogQuery,
  ) -> Result<teamcraft_proto::ListChannelRoleLogResponse, ApiError> {
    let parameters = query_string(&[
      ("after", query.maybe_after.map(|version| version.to_string())),
      ("limit", query.maybe_limit.map(|limit| limit.to_string())),
    ]);
    self
      .get(&format!("/conversations/{conversation}/role-log{parameters}"))
      .await
  }

  async fn append_channel_role_log(
    &self,
    conversation: ConversationId,
    request: &teamcraft_proto::AppendChannelRoleLogRequest,
  ) -> Result<teamcraft_proto::ChannelRoleLogEntryResponse, ApiError> {
    let path = format!("/conversations/{conversation}/role-log");
    self.send_json(Method::POST, &path, request).await
  }

  async fn create_attachment(
    &self,
    request: &CreateAttachmentRequest,
  ) -> Result<CreateAttachmentResponse, ApiError> {
    self.send_json(Method::POST, "/attachments", request).await
  }

  async fn complete_attachment(&self, attachment: AttachmentId) -> Result<AttachmentResponse, ApiError> {
    self.before_change(&Method::POST).await;
    let request = self
      .request(Method::POST, &format!("/attachments/{attachment}/complete"))
      .await?;
    decode_api(self.call(request).await?).await
  }

  async fn create_multipart_attachment(
    &self,
    request: &CreateAttachmentRequest,
  ) -> Result<CreateMultipartAttachmentResponse, ApiError> {
    self
      .send_json(Method::POST, "/attachments/multipart", request)
      .await
  }

  async fn presign_attachment_part(
    &self,
    attachment: AttachmentId,
    request: &PresignAttachmentPartRequest,
  ) -> Result<AttachmentPartUrlResponse, ApiError> {
    self
      .send_json(Method::POST, &format!("/attachments/{attachment}/parts"), request)
      .await
  }

  async fn complete_multipart_attachment(
    &self,
    attachment: AttachmentId,
    request: &CompleteMultipartAttachmentRequest,
  ) -> Result<AttachmentResponse, ApiError> {
    self
      .send_json(
        Method::POST,
        &format!("/attachments/{attachment}/multipart/complete"),
        request,
      )
      .await
  }

  async fn abandon_attachment(&self, attachment: AttachmentId) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(Method::DELETE, &format!("/attachments/{attachment}"), None)
      .await
  }

  async fn keep_attachment(&self, attachment: AttachmentId) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(Method::POST, &format!("/attachments/{attachment}/keep"), None)
      .await
  }

  async fn download_attachment(
    &self,
    attachment: AttachmentId,
  ) -> Result<AttachmentDownloadResponse, ApiError> {
    self.get(&format!("/attachments/{attachment}/download")).await
  }

  async fn create_background_upload(
    &self,
    request: &CreateBackgroundUploadRequest,
  ) -> Result<CreateBackgroundUploadResponse, ApiError> {
    self.send_json(Method::POST, "/me/backgrounds", request).await
  }

  async fn complete_background_upload(&self, background: BackgroundId) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(
        Method::POST,
        &format!("/me/backgrounds/{background}/complete"),
        None,
      )
      .await
  }

  async fn download_background(
    &self,
    background: BackgroundId,
  ) -> Result<BackgroundDownloadResponse, ApiError> {
    self.get(&format!("/me/backgrounds/{background}/download")).await
  }

  async fn delete_background(&self, background: BackgroundId) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(Method::DELETE, &format!("/me/backgrounds/{background}"), None)
      .await
  }

  async fn create_org_background_upload(
    &self,
    request: &CreateOrgBackgroundUploadRequest,
  ) -> Result<CreateOrgBackgroundUploadResponse, ApiError> {
    self.send_json(Method::POST, "/admin/backgrounds", request).await
  }

  async fn complete_org_background_upload(&self, background: OrgBackgroundId) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(
        Method::POST,
        &format!("/admin/backgrounds/{background}/complete"),
        None,
      )
      .await
  }

  async fn download_org_background(
    &self,
    background: OrgBackgroundId,
  ) -> Result<OrgBackgroundDownloadResponse, ApiError> {
    self.get(&format!("/org-backgrounds/{background}/download")).await
  }

  async fn delete_org_background(&self, background: OrgBackgroundId) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(Method::DELETE, &format!("/admin/backgrounds/{background}"), None)
      .await
  }

  async fn put_blob(&self, url: &str, bytes: Vec<u8>) -> Result<(), ApiError> {
    // Presigned: the URL carries the authorization, so no bearer token goes to object storage.
    send(self.http().put(url).body(bytes)).await.map(|_| ())
  }

  #[cfg(not(target_arch = "wasm32"))]
  fn put_blob_detached(&self, url: &str, bytes: Vec<u8>, sent: ByteCounter) -> DetachedRequest {
    // Presigned URLs want the exact length; a streamed body would otherwise go chunked.
    let request = self
      .http()
      .put(url)
      .header(reqwest::header::CONTENT_LENGTH, bytes.len())
      .body(counted_body(bytes, sent.clone()));
    Box::pin(unless_stalled(
      sent,
      async move { send(request).await.map(|_| ()) },
    ))
  }

  #[cfg(target_arch = "wasm32")]
  fn put_blob_detached(&self, url: &str, bytes: Vec<u8>, sent: ByteCounter) -> DetachedRequest {
    let url = url.to_owned();
    Box::pin(async move { super::xhr::put(&url, bytes, sent).await })
  }

  #[cfg(not(target_arch = "wasm32"))]
  fn put_part_detached(&self, url: &str, bytes: Vec<u8>, sent: ByteCounter) -> DetachedPart {
    let request = self
      .http()
      .put(url)
      .header(reqwest::header::CONTENT_LENGTH, bytes.len())
      .body(counted_body(bytes, sent.clone()));
    Box::pin(unless_stalled(sent, async move {
      let response = send(request).await?;
      response
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
        .ok_or_else(|| ApiError::Decode("the storage answered a part without an ETag".into()))
    }))
  }

  #[cfg(target_arch = "wasm32")]
  fn put_part_detached(&self, url: &str, bytes: Vec<u8>, sent: ByteCounter) -> DetachedPart {
    let url = url.to_owned();
    Box::pin(async move { super::xhr::put_part(&url, bytes, sent).await })
  }

  #[cfg(not(target_arch = "wasm32"))]
  fn get_blob_detached(
    &self,
    url: &str,
    maybe_max_bytes: Option<u64>,
    received: ByteCounter,
  ) -> DetachedDownload {
    let request = self.http().get(url);
    Box::pin(async move {
      let mut response = send(request).await?;
      let max_bytes = maybe_max_bytes.unwrap_or(u64::MAX);
      if response.content_length().is_some_and(|length| length > max_bytes) {
        return Err(ApiError::BlobTooLarge { max_bytes });
      }
      let mut blob = Vec::new();
      while let Some(chunk) = response.chunk().await.map_err(network_error)? {
        if blob.len() as u64 + chunk.len() as u64 > max_bytes {
          return Err(ApiError::BlobTooLarge { max_bytes });
        }
        blob.extend_from_slice(&chunk);
        received.add(chunk.len() as u64);
      }
      Ok(blob)
    })
  }

  #[cfg(target_arch = "wasm32")]
  fn get_blob_detached(
    &self,
    url: &str,
    maybe_max_bytes: Option<u64>,
    received: ByteCounter,
  ) -> DetachedDownload {
    let url = url.to_owned();
    Box::pin(async move { super::xhr::get(&url, maybe_max_bytes, received).await })
  }

  #[cfg(not(target_arch = "wasm32"))]
  fn get_blob_from_detached(&self, url: &str, start: u64) -> DetachedRange {
    let mut request = self.http().get(url);
    if start > 0 {
      request = request.header(reqwest::header::RANGE, format!("bytes={start}-"));
    }
    Box::pin(async move {
      // Per phase: the answer within the API's answer timeout, then each piece within the stall
      // timeout; no total timeout, a big file on a slow link is slow, not dead.
      let answer = tokio::time::timeout(API_ANSWER_TIMEOUT, send(request))
        .await
        .map_err(|_| ApiError::Network(format!("no answer within {} s", API_ANSWER_TIMEOUT.as_secs())))?;
      let response = match answer {
        Ok(response) => response,
        // 416: nothing from `start` on, the blob ended there (all of it was received before).
        Err(ApiError::Status { status: 416, .. }) if start > 0 => {
          return Ok(RangedBlob {
            start,
            pieces: Box::pin(futures_util::stream::empty()),
          });
        },
        Err(error) => return Err(error),
      };
      let start = if response.status() == reqwest::StatusCode::PARTIAL_CONTENT {
        content_range_start(response.headers())
          .ok_or_else(|| ApiError::Decode("the storage answered a range without Content-Range".into()))?
      } else {
        0
      };
      let pieces = futures_util::stream::try_unfold(response, |mut response| async move {
        let piece = tokio::time::timeout(TRANSFER_STALL_TIMEOUT, response.chunk())
          .await
          .map_err(|_| {
            ApiError::Network(format!(
              "the transfer made no progress for {} s",
              TRANSFER_STALL_TIMEOUT.as_secs()
            ))
          })?
          .map_err(network_error)?;
        Ok(piece.map(|piece| (piece.to_vec(), response)))
      });
      Ok(RangedBlob {
        start,
        pieces: Box::pin(pieces),
      })
    })
  }

  #[cfg(not(target_arch = "wasm32"))]
  fn get_blob_range_detached(&self, url: &str, start: u64, end: u64) -> DetachedDownload {
    let wanted = end.saturating_sub(start);
    let request = self.http().get(url).header(
      reqwest::header::RANGE,
      format!("bytes={start}-{}", end.saturating_sub(1)),
    );
    Box::pin(async move {
      if wanted == 0 {
        return Ok(Vec::new());
      }
      // Per phase like `get_blob_from_detached`: the answer, then each piece.
      let mut response = tokio::time::timeout(API_ANSWER_TIMEOUT, send(request))
        .await
        .map_err(|_| ApiError::Network(format!("no answer within {} s", API_ANSWER_TIMEOUT.as_secs())))??;
      if response.status() != reqwest::StatusCode::PARTIAL_CONTENT
        || content_range_start(response.headers()) != Some(start)
      {
        return Err(ApiError::Decode(
          "the storage did not answer the range asked for".into(),
        ));
      }
      let mut blob = Vec::with_capacity(usize::try_from(wanted).unwrap_or(0));
      loop {
        let piece = tokio::time::timeout(TRANSFER_STALL_TIMEOUT, response.chunk())
          .await
          .map_err(|_| {
            ApiError::Network(format!(
              "the transfer made no progress for {} s",
              TRANSFER_STALL_TIMEOUT.as_secs()
            ))
          })?
          .map_err(network_error)?;
        let Some(piece) = piece else {
          break;
        };
        if blob.len() as u64 + piece.len() as u64 > wanted {
          return Err(ApiError::BlobTooLarge { max_bytes: wanted });
        }
        blob.extend_from_slice(&piece);
      }
      if blob.len() as u64 != wanted {
        return Err(ApiError::Network("the range ended early".into()));
      }
      Ok(blob)
    })
  }

  #[cfg(target_arch = "wasm32")]
  fn get_blob_range_detached(&self, url: &str, start: u64, end: u64) -> DetachedDownload {
    let url = url.to_owned();
    Box::pin(async move { super::xhr::get_range(&url, start, end).await })
  }

  async fn get_blob(&self, url: &str) -> Result<Vec<u8>, ApiError> {
    let response = send(self.http().get(url)).await?;
    response
      .bytes()
      .await
      .map(|bytes| bytes.to_vec())
      .map_err(network_error)
  }

  async fn get_blob_capped(&self, url: &str, max_bytes: u64) -> Result<Vec<u8>, ApiError> {
    let response = send(self.http().get(url)).await?;
    if response.content_length().is_some_and(|length| length > max_bytes) {
      return Err(ApiError::BlobTooLarge { max_bytes });
    }
    read_capped(response, max_bytes).await
  }

  async fn create_share_link(
    &self,
    _attachment: AttachmentId,
    request: &CreateShareLinkRequest,
  ) -> Result<ShareLinkResponse, ApiError> {
    self.send_json(Method::POST, "/shares", request).await
  }

  async fn revoke_share_link(&self, share_id: &str) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(Method::DELETE, &format!("/shares/{share_id}"), None)
      .await
  }

  async fn list_share_links(&self) -> Result<ListShareLinksResponse, ApiError> {
    self.get("/shares").await
  }

  async fn register_push(&self, device: DeviceId, request: &RegisterPushRequest) -> Result<(), ApiError> {
    self
      .send_without_response(Method::PUT, &format!("/devices/{device}/push"), Some(request))
      .await
  }

  async fn unregister_push(&self, device: DeviceId) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(Method::DELETE, &format!("/devices/{device}/push"), None)
      .await
  }

  async fn send_test_push(&self, device: DeviceId) -> Result<TestPushResponse, ApiError> {
    self
      .send_json(
        Method::POST,
        &format!("/devices/{device}/push/test"),
        &serde_json::json!({}),
      )
      .await
  }

  async fn my_push_health(&self) -> Result<PushHealthResponse, ApiError> {
    self.get("/me/push-health").await
  }

  async fn notification_settings(&self) -> Result<NotificationSettings, ApiError> {
    self.get("/me/notification-settings").await
  }

  async fn push_gateway(&self) -> Result<PushGatewayResponse, ApiError> {
    self.get("/push/gateway").await
  }

  async fn web_push_key(&self) -> Result<WebPushKeyResponse, ApiError> {
    self.get("/push/web-key").await
  }

  async fn client_compatibility(&self) -> Result<ClientCompatibilityResponse, ApiError> {
    self.get("/client-compatibility").await
  }

  async fn gateway_info(&self, gateway_url: &str) -> Result<GatewayInfoResponse, ApiError> {
    let base = gateway_base(gateway_url)?;
    decode(send(self.http().get(format!("{base}/v1/info"))).await?).await
  }

  async fn revoke_gateway_token(&self, gateway_url: &str, sealed_token: &[u8]) -> Result<(), ApiError> {
    let base = gateway_base(gateway_url)?;
    let body = GatewayRevokeRequest {
      bound_token: Base64Bytes::new(sealed_token.to_vec()),
    };
    send(self.http().post(format!("{base}/v1/tokens/revoke")).json(&body))
      .await
      .map(drop)
  }

  async fn connect_gateway(&self) -> Result<HttpGateway, ApiError> {
    self.require_secure_transport()?;
    HttpGateway::connect(&self.gateway_url()).await
  }

  async fn connect_rendezvous(&self) -> Result<HttpRendezvous, ApiError> {
    self.require_secure_transport()?;
    HttpRendezvous::connect(&self.websocket_url("/api/v1/rendezvous")).await
  }

  async fn gateway_token(&self) -> Result<String, ApiError> {
    self.tokens.fresh_token().await
  }

  async fn first_frame_proof(&self, path: &str, token: &str) -> Result<Option<String>, ApiError> {
    let maybe_prover = self.tokens.dpop_prover();
    let url = format!("{}{path}", self.base_url);
    let signed = signed_headers(maybe_prover.as_deref(), token, Method::GET.as_str(), &url).await?;
    Ok(signed.maybe_proof.map(|proof| proof.as_str().to_owned()))
  }

  fn note_dpop_nonce(&self, nonce: &str) {
    if let Some(prover) = self.tokens.dpop_prover() {
      prover.remember_nonce(nonce);
    }
  }
}

impl AccessTokenSource for ProvenToken {
  fn access_token(&self) -> Result<String, ApiError> {
    Ok(self.token.clone())
  }

  fn dpop_prover(&self) -> Option<Arc<DpopProver>> {
    self.maybe_prover.clone()
  }
}

/// A header value that stays out of logs.
fn sensitive(value: &str) -> Result<reqwest::header::HeaderValue, ApiError> {
  let mut value = reqwest::header::HeaderValue::from_str(value)
    .map_err(|_| ApiError::Token("the token can't go into a header".to_owned()))?;
  value.set_sensitive(true);
  Ok(value)
}

/// Takes in what an answer says for the next proof.
fn note_answer(prover: &DpopProver, headers: &reqwest::header::HeaderMap) -> Learned {
  let text = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
  prover.note_answer(DpopAnswer {
    maybe_nonce: text(DPOP_NONCE_HEADER),
    maybe_date: text(reqwest::header::DATE.as_str()).filter(|_| !is_from_a_cache(text("age"))),
  })
}

/// Takes in an answer's `Date` for the server's clock, unless a cache on the way kept it.
fn note_server_date(clock: &ServerClockOffset, headers: &reqwest::header::HeaderMap) {
  let text = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
  if let Some(date) = text(reqwest::header::DATE.as_str()).filter(|_| !is_from_a_cache(text("age"))) {
    clock.note_date(date);
  }
}

/// `request` with a new proof in place of the one it was sent with.
async fn with_new_proof(request: RequestBuilder, prover: &DpopProver) -> Result<RequestBuilder, ApiError> {
  let (client, request) = request.build_split();
  let mut request = request.map_err(network_error)?;
  let maybe_token = request
    .headers()
    .get(reqwest::header::AUTHORIZATION)
    .and_then(|value| value.to_str().ok())
    .and_then(|value| value.strip_prefix("DPoP "))
    .map(str::to_owned);
  let token = maybe_token.ok_or_else(|| ApiError::Token("the request has no bound token".to_owned()))?;
  let proof = prover
    .proof(request.method().as_str(), request.url().as_str(), Some(&token))
    .await
    .map_err(super::dpop::DpopSendError::from)?;
  request
    .headers_mut()
    .insert(DPOP_HEADER, sensitive(proof.as_str())?);
  Ok(RequestBuilder::from_parts(client, request))
}

/// Sends the service worker's proof for a rotated Web Push subscription (e2ee.md §7). No access
/// token: the request authenticates itself (`ChangeWebPushSubscriptionRequest::mac`).
pub async fn change_web_push_subscription(
  server_url: &str,
  request: &ChangeWebPushSubscriptionRequest,
) -> Result<(), ApiError> {
  let base_url = server_url.trim_end_matches('/');
  if let Some(reason) = insecure_reason(base_url) {
    return Err(ApiError::InsecureServerUrl(reason));
  }
  let builder = http_client()
    .post(format!("{base_url}/api/v1/push/web/subscription-change"))
    .json(request);
  send_api(builder).await.map(drop)
}

/// The push gateway's base URL without trailing slash; device tokens go to it, so it must be
/// `https://` (or loopback, for development) like the server.
fn gateway_base(gateway_url: &str) -> Result<String, ApiError> {
  let base = gateway_url.trim_end_matches('/').to_owned();
  match insecure_reason(&base) {
    Some(reason) => Err(ApiError::InsecureServerUrl(reason)),
    None => Ok(base),
  }
}

/// `None` if `base_url` may carry tokens: `https://`, or `http://` to a loopback address.
pub(super) fn insecure_reason(base_url: &str) -> Option<String> {
  let Ok(url) = url::Url::parse(base_url) else {
    return Some(format!("{base_url:?} is not a URL"));
  };
  let is_loopback = match url.host() {
    Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
    Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
    Some(url::Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
    None => false,
  };
  match url.scheme() {
    "https" => None,
    "http" if is_loopback => None,
    scheme => Some(format!("{scheme}:// to {}", url.host_str().unwrap_or(""))),
  }
}

impl<T> fmt::Debug for HttpServerApi<T> {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("HttpServerApi")
      .field("base_url", &self.base_url)
      .finish_non_exhaustive()
  }
}

impl AccessTokenSource for StaticToken {
  fn access_token(&self) -> Result<String, ApiError> {
    Ok(self.0.clone())
  }
}

impl fmt::Debug for StaticToken {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str("StaticToken([redacted])")
  }
}

/// Reads a body chunk by chunk and stops as soon as it passes `max_bytes`.
#[cfg(not(target_arch = "wasm32"))]
async fn read_capped(mut response: reqwest::Response, max_bytes: u64) -> Result<Vec<u8>, ApiError> {
  let mut blob = Vec::new();
  while let Some(chunk) = response.chunk().await.map_err(network_error)? {
    if blob.len() as u64 + chunk.len() as u64 > max_bytes {
      return Err(ApiError::BlobTooLarge { max_bytes });
    }
    blob.extend_from_slice(&chunk);
  }
  Ok(blob)
}

/// The first byte of a `206 Partial Content` answer, from `Content-Range: bytes 100-999/1000`.
#[cfg(not(target_arch = "wasm32"))]
fn content_range_start(headers: &reqwest::header::HeaderMap) -> Option<u64> {
  let value = headers.get(reqwest::header::CONTENT_RANGE)?.to_str().ok()?;
  let (first, _) = value.strip_prefix("bytes ")?.split_once('-')?;
  first.trim().parse().ok()
}

/// An upload body in chunks of 64 KiB, each counted into `sent` as the connection takes it.
#[cfg(not(target_arch = "wasm32"))]
fn counted_body(bytes: Vec<u8>, sent: ByteCounter) -> reqwest::Body {
  const CHUNK_BYTES: usize = 64 * 1024;
  let length = bytes.len();
  let chunks = futures_util::stream::iter((0..length).step_by(CHUNK_BYTES).map(move |start| {
    let end = start.saturating_add(CHUNK_BYTES).min(length);
    let chunk = bytes[start..end].to_vec();
    sent.add(chunk.len() as u64);
    Ok::<_, std::io::Error>(chunk)
  }));
  reqwest::Body::wrap_stream(chunks)
}

/// Fails `transfer` once `moved` hasn't grown for [`TRANSFER_STALL_TIMEOUT`] (#742). Blob
/// transfers have no total timeout (a big file on a slow link is slow, not dead), and on macOS and
/// Windows a connection that died mid-upload is never noticed by the socket (no
/// `TCP_USER_TIMEOUT`, keepalive only probes idle sockets): the upload would hang for good and
/// the message wait forever. A transfer that stops moving is a network failure the retry handles.
#[cfg(not(target_arch = "wasm32"))]
async fn unless_stalled<T>(
  moved: ByteCounter,
  transfer: impl std::future::Future<Output = Result<T, ApiError>>,
) -> Result<T, ApiError> {
  watch_progress(moved, TRANSFER_STALL_TIMEOUT, transfer).await
}

#[cfg(not(target_arch = "wasm32"))]
async fn watch_progress<T>(
  moved: ByteCounter,
  stall_after: Duration,
  transfer: impl std::future::Future<Output = Result<T, ApiError>>,
) -> Result<T, ApiError> {
  let mut transfer = std::pin::pin!(transfer);
  let mut last_moved = moved.get();
  loop {
    match tokio::time::timeout(stall_after, transfer.as_mut()).await {
      Ok(result) => return result,
      Err(_) => {
        let now_moved = moved.get();
        if now_moved == last_moved {
          return Err(ApiError::Network(format!(
            "the transfer made no progress for {} s",
            stall_after.as_secs()
          )));
        }
        last_moved = now_moved;
      },
    }
  }
}

/// The browser's fetch has no chunked reads in reqwest, so the body is read whole; the
/// Content-Length check before it already refuses announced oversized bodies.
#[cfg(target_arch = "wasm32")]
async fn read_capped(response: reqwest::Response, max_bytes: u64) -> Result<Vec<u8>, ApiError> {
  let blob = response.bytes().await.map_err(network_error)?;
  if blob.len() as u64 > max_bytes {
    return Err(ApiError::BlobTooLarge { max_bytes });
  }
  Ok(blob.to_vec())
}

/// The gateway WebSocket on native targets.
#[cfg(not(target_arch = "wasm32"))]
pub struct HttpGateway {
  socket: tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
  liveness: Liveness,
}

/// The gateway WebSocket in the browser.
#[cfg(target_arch = "wasm32")]
pub struct HttpGateway {
  socket: BrowserSocket,
  liveness: Liveness,
}

/// When the server was last heard from. Every client heartbeat is answered, so a connection that
/// stays silent for [`GATEWAY_SILENCE_LIMIT_MS`] is dead even if the socket never reports an error
/// (a half-open TCP connection after a network change). Wall-clock time on purpose: after a laptop
/// sleeps, the jump marks the connection as stale at once.
#[derive(Clone, Copy, Debug)]
struct Liveness {
  last_heard_ms: i64,
}

#[cfg(not(target_arch = "wasm32"))]
impl HttpGateway {
  async fn connect(url: &str) -> Result<Self, ApiError> {
    Ok(Self {
      socket: connect_websocket(url).await?,
      liveness: Liveness::new(SystemClock.now_ms()),
    })
  }
}

#[cfg(not(target_arch = "wasm32"))]
impl GatewayConnection for HttpGateway {
  async fn send(&mut self, message: &GatewayClientMessage) -> Result<(), ApiError> {
    use futures_util::SinkExt;
    use tokio_tungstenite::tungstenite::Message;

    self.liveness.check(SystemClock.now_ms())?;
    let text = serde_json::to_string(message).map_err(|error| ApiError::Decode(error.to_string()))?;
    self
      .socket
      .send(Message::text(text))
      .await
      .map_err(|error| ApiError::Network(error.to_string()))
  }

  async fn receive(&mut self) -> Option<Result<GatewayServerMessage, ApiError>> {
    use futures_util::StreamExt;
    use tokio_tungstenite::tungstenite::Message;

    loop {
      let frame = self.socket.next().await?;
      self.liveness.heard(SystemClock.now_ms());
      match frame {
        Ok(Message::Text(text)) => {
          return Some(
            serde_json::from_str(text.as_str()).map_err(|error| ApiError::Decode(error.to_string())),
          );
        },
        Ok(Message::Close(_)) => return None,
        // Pings are answered by tungstenite; binary frames aren't used by the gateway.
        Ok(_) => {},
        Err(error) => return Some(Err(ApiError::Network(error.to_string()))),
      }
    }
  }
}

#[cfg(target_arch = "wasm32")]
impl HttpGateway {
  async fn connect(url: &str) -> Result<Self, ApiError> {
    Ok(Self {
      socket: BrowserSocket::connect(url).await?,
      liveness: Liveness::new(SystemClock.now_ms()),
    })
  }
}

#[cfg(target_arch = "wasm32")]
impl GatewayConnection for HttpGateway {
  async fn send(&mut self, message: &GatewayClientMessage) -> Result<(), ApiError> {
    self.liveness.check(SystemClock.now_ms())?;
    let text = serde_json::to_string(message).map_err(|error| ApiError::Decode(error.to_string()))?;
    self.socket.send_text(&text)
  }

  async fn receive(&mut self) -> Option<Result<GatewayServerMessage, ApiError>> {
    loop {
      let frame = self.socket.next().await?;
      self.liveness.heard(SystemClock.now_ms());
      match frame {
        Ok(SocketFrame::Text(text)) => {
          return Some(serde_json::from_str(&text).map_err(|error| ApiError::Decode(error.to_string())));
        },
        // The gateway doesn't use binary frames.
        Ok(SocketFrame::Binary(_)) => {},
        Err(error) => return Some(Err(error)),
      }
    }
  }
}

impl Liveness {
  fn new(now_ms: i64) -> Self {
    Self {
      last_heard_ms: now_ms,
    }
  }

  fn heard(&mut self, now_ms: i64) {
    self.last_heard_ms = now_ms;
  }

  /// Fails once the server has been silent for too long, so the caller reconnects as it does after
  /// any failed send.
  fn check(&self, now_ms: i64) -> Result<(), ApiError> {
    let silent_ms = now_ms.saturating_sub(self.last_heard_ms);
    if silent_ms > GATEWAY_SILENCE_LIMIT_MS {
      return Err(ApiError::Network(format!(
        "no frame from the gateway for {} s",
        silent_ms / 1000
      )));
    }
    Ok(())
  }
}

impl fmt::Debug for HttpGateway {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str("HttpGateway")
  }
}

/// The device-linking relay on native targets.
#[cfg(not(target_arch = "wasm32"))]
pub struct HttpRendezvous {
  socket: tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
}

/// The device-linking relay in the browser.
#[cfg(target_arch = "wasm32")]
pub struct HttpRendezvous {
  socket: BrowserSocket,
}

#[cfg(not(target_arch = "wasm32"))]
impl HttpRendezvous {
  async fn connect(url: &str) -> Result<Self, ApiError> {
    Ok(Self {
      socket: connect_websocket(url).await?,
    })
  }
}

#[cfg(not(target_arch = "wasm32"))]
impl RendezvousConnection for HttpRendezvous {
  async fn send_control(&mut self, message: &RendezvousClientMessage) -> Result<(), ApiError> {
    use futures_util::SinkExt;
    let text = serde_json::to_string(message).map_err(|error| ApiError::Decode(error.to_string()))?;
    self
      .socket
      .send(tokio_tungstenite::tungstenite::Message::text(text))
      .await
      .map_err(|error| ApiError::Network(error.to_string()))
  }

  async fn send_binary(&mut self, frame: Vec<u8>) -> Result<(), ApiError> {
    use futures_util::SinkExt;
    self
      .socket
      .send(tokio_tungstenite::tungstenite::Message::binary(frame))
      .await
      .map_err(|error| ApiError::Network(error.to_string()))
  }

  async fn receive(&mut self) -> Option<Result<RendezvousFrame, ApiError>> {
    use futures_util::StreamExt;
    use tokio_tungstenite::tungstenite::Message;
    loop {
      match self.socket.next().await? {
        Ok(Message::Text(text)) => {
          return Some(
            serde_json::from_str(text.as_str())
              .map(RendezvousFrame::Control)
              .map_err(|error| ApiError::Decode(error.to_string())),
          );
        },
        Ok(Message::Binary(bytes)) => return Some(Ok(RendezvousFrame::Binary(bytes.to_vec()))),
        Ok(Message::Close(_)) => return None,
        Ok(_) => {},
        Err(error) => return Some(Err(ApiError::Network(error.to_string()))),
      }
    }
  }
}

#[cfg(target_arch = "wasm32")]
impl HttpRendezvous {
  async fn connect(url: &str) -> Result<Self, ApiError> {
    Ok(Self {
      socket: BrowserSocket::connect(url).await?,
    })
  }
}

#[cfg(target_arch = "wasm32")]
impl RendezvousConnection for HttpRendezvous {
  async fn send_control(&mut self, message: &RendezvousClientMessage) -> Result<(), ApiError> {
    let text = serde_json::to_string(message).map_err(|error| ApiError::Decode(error.to_string()))?;
    self.socket.send_text(&text)
  }

  async fn send_binary(&mut self, frame: Vec<u8>) -> Result<(), ApiError> {
    self.socket.send_binary(&frame)
  }

  async fn receive(&mut self) -> Option<Result<RendezvousFrame, ApiError>> {
    Some(match self.socket.next().await? {
      Ok(SocketFrame::Text(text)) => serde_json::from_str(&text)
        .map(RendezvousFrame::Control)
        .map_err(|error| ApiError::Decode(error.to_string())),
      Ok(SocketFrame::Binary(bytes)) => Ok(RendezvousFrame::Binary(bytes)),
      Err(error) => Err(error),
    })
  }
}

impl fmt::Debug for HttpRendezvous {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str("HttpRendezvous")
  }
}

/// The HTTP client of the native apps. reqwest has no timeouts by default, so a request on a
/// connection that died silently (Wi-Fi to mobile handover, laptop sleep) would hang until the
/// kernel gives up, which takes many minutes. There is deliberately no total or read timeout: a big
/// upload on a slow link is slow, not dead. Instead a connection is dropped when it stops making
/// progress (robustness.md, "Network loss and change").
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn http_client() -> reqwest::Client {
  match http_client_builder().build() {
    Ok(client) => client,
    // Only a reqwest/rustls version mismatch can cause this; the default client still works for
    // plain HTTP (development) and reports TLS errors per request.
    Err(error) => {
      tracing::error!(%error, "HTTP client configuration rejected, using the default client");
      reqwest::Client::new()
    },
  }
}

/// [`http_client`] that follows no redirect to another origin (see [`HttpServerApi::proof_http`]).
#[cfg(not(target_arch = "wasm32"))]
fn same_origin_http_client() -> reqwest::Client {
  match http_client_builder()
    .redirect(reqwest::redirect::Policy::custom(follow_same_origin_redirect))
    .build()
  {
    Ok(client) => client,
    Err(error) => {
      tracing::error!(%error, "HTTP client configuration rejected, using the default client");
      reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_default()
    },
  }
}

#[cfg(not(target_arch = "wasm32"))]
fn follow_same_origin_redirect(attempt: reqwest::redirect::Attempt<'_>) -> reqwest::redirect::Action {
  let is_same_origin = attempt
    .previous()
    .last()
    .is_some_and(|previous| previous.origin() == attempt.url().origin());
  if is_same_origin {
    follow_redirect(attempt)
  } else {
    attempt.stop()
  }
}

/// reqwest has no redirect policy in the browser, whose `fetch` follows redirects itself, and takes a
/// custom header to another origin only if that origin's CORS rule allows it.
#[cfg(target_arch = "wasm32")]
fn same_origin_http_client() -> reqwest::Client {
  http_client()
}

/// reqwest races IPv6 and IPv4 itself (hyper-util's Happy Eyeballs, 300 ms; issue #420), with the
/// connect timeout split across a family's addresses.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn http_client_builder() -> reqwest::ClientBuilder {
  let builder = reqwest::Client::builder()
    .connect_timeout(CONNECT_TIMEOUT)
    .tcp_keepalive(KEEPALIVE_INTERVAL)
    .tcp_keepalive_interval(KEEPALIVE_INTERVAL)
    .tcp_keepalive_retries(KEEPALIVE_RETRIES)
    .http2_keep_alive_interval(KEEPALIVE_INTERVAL)
    .http2_keep_alive_timeout(KEEPALIVE_INTERVAL)
    .http2_keep_alive_while_idle(true);
  // Data that the peer doesn't acknowledge for this long means the connection is gone, even while a
  // request is in flight (keepalive probes only run on an idle socket).
  #[cfg(any(target_os = "android", target_os = "linux"))]
  let builder = builder.tcp_user_timeout(UNACKNOWLEDGED_TIMEOUT);
  #[cfg(target_os = "android")]
  let builder = builder.tls_backend_preconfigured((*super::tls::client_config()).clone());
  // The same proxy as the WebSockets, also one the mobile app set (api/proxy.rs).
  builder
    .proxy(reqwest::Proxy::custom(super::proxy::proxy_for))
    .redirect(reqwest::redirect::Policy::custom(follow_redirect))
}

/// Redirects are followed up to [`MAX_REDIRECTS`] hops, but never from `https` down to `http`: a
/// presigned URL or a token-bearing request must not leave TLS because a server said so.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn follow_redirect(attempt: reqwest::redirect::Attempt<'_>) -> reqwest::redirect::Action {
  if attempt.previous().len() >= MAX_REDIRECTS {
    return attempt.stop();
  }
  let comes_from_https = attempt
    .previous()
    .last()
    .is_some_and(|previous| previous.scheme() == "https");
  if is_downgrade(comes_from_https, attempt.url().scheme()) {
    return attempt.error("refusing a redirect from https to http");
  }
  attempt.follow()
}

#[cfg(not(target_arch = "wasm32"))]
fn is_downgrade(comes_from_https: bool, next_scheme: &str) -> bool {
  comes_from_https && next_scheme != "https"
}

/// reqwest's own default.
#[cfg(not(target_arch = "wasm32"))]
const MAX_REDIRECTS: usize = 10;

/// The browser's `fetch` has its own timeouts and connection handling.
#[cfg(target_arch = "wasm32")]
pub(crate) fn http_client() -> reqwest::Client {
  reqwest::Client::new()
}

#[cfg(not(target_arch = "wasm32"))]
pub type NativeSocket =
  tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// The largest message on a call's fallback socket: a signaling message and its kind byte. Bounds
/// what a server or a proxy in the way can make the client hold.
#[cfg(not(target_arch = "wasm32"))]
const MAX_CALL_SOCKET_MESSAGE_BYTES: usize = 1024 * 1024 + 1;

/// Opens a call's WebSocket fallback for networks that block UDP (ARCHITECTURE.md §6.6): like the
/// gateway's, through the same proxy with the same trust store. `protocols` go along in
/// `Sec-WebSocket-Protocol` (the call's join token, for the SFU to check before the upgrade). Nothing
/// is sent on it yet. A socket of the voice alone (#1979) has its packets marked for the voice queue
/// on the way (`class`, #1989).
#[cfg(not(target_arch = "wasm32"))]
pub async fn open_call_socket(
  url: &str,
  protocols: &[String],
  class: TrafficClass,
) -> Result<NativeSocket, ApiError> {
  let parsed = url::Url::parse(url).map_err(|error| ApiError::Network(format!("{url}: {error}")))?;
  let maybe_proxy = super::proxy::tunnel_proxy_for(&parsed);
  let config = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default()
    .max_message_size(Some(MAX_CALL_SOCKET_MESSAGE_BYTES))
    .max_frame_size(Some(MAX_CALL_SOCKET_MESSAGE_BYTES));
  tokio::time::timeout(
    WEBSOCKET_CONNECT_TIMEOUT,
    open_websocket_with(&parsed, maybe_proxy.as_ref(), Some(config), protocols, class),
  )
  .await
  .map_err(|_| ApiError::Network("WebSocket connection timed out".into()))?
}

/// Opens a WebSocket: TCP with Happy Eyeballs, through the system or environment proxy with
/// `CONNECT` if one applies (issue #157), then TLS and the WebSocket handshake.
#[cfg(not(target_arch = "wasm32"))]
async fn connect_websocket(url: &str) -> Result<NativeSocket, ApiError> {
  // A black-holed server or proxy would otherwise stall the caller's loop (outbox, heartbeats) for
  // minutes.
  let parsed = url::Url::parse(url).map_err(|error| ApiError::Network(format!("{url}: {error}")))?;
  let maybe_proxy = super::proxy::tunnel_proxy_for(&parsed);
  tokio::time::timeout(
    WEBSOCKET_CONNECT_TIMEOUT,
    open_websocket(&parsed, maybe_proxy.as_ref()),
  )
  .await
  .map_err(|_| ApiError::Network("WebSocket connection timed out".into()))?
}

#[cfg(not(target_arch = "wasm32"))]
async fn open_websocket(url: &url::Url, maybe_proxy: Option<&url::Url>) -> Result<NativeSocket, ApiError> {
  open_websocket_with(url, maybe_proxy, None, &[], TrafficClass::BestEffort).await
}

#[cfg(not(target_arch = "wasm32"))]
async fn open_websocket_with(
  url: &url::Url,
  maybe_proxy: Option<&url::Url>,
  maybe_config: Option<tokio_tungstenite::tungstenite::protocol::WebSocketConfig>,
  protocols: &[String],
  class: TrafficClass,
) -> Result<NativeSocket, ApiError> {
  use tokio_tungstenite::tungstenite::client::IntoClientRequest;
  let mut request = url
    .as_str()
    .into_client_request()
    .map_err(|error| ApiError::Network(error.to_string()))?;
  if !protocols.is_empty() {
    let offered = protocols
      .join(", ")
      .parse()
      .map_err(|_| ApiError::Network("a WebSocket subprotocol that no header can carry".into()))?;
    request.headers_mut().insert(
      tokio_tungstenite::tungstenite::http::header::SEC_WEBSOCKET_PROTOCOL,
      offered,
    );
  }
  let stream = super::connect::connect_via(url, maybe_proxy)
    .await
    .map_err(|error| ApiError::Network(error.to_string()))?;
  if class != TrafficClass::BestEffort
    && let Err(error) = teamcraft_net::traffic::mark_tcp(&stream, class)
  {
    // Unmarked, the voice still flows: the mark only helps where the network honours it.
    tracing::debug!(%error, ?class, "could not mark the call socket's packets");
  }
  // Always an explicit configuration: tungstenite's default one panics in rustls (api/tls.rs).
  let maybe_connector = Some(tokio_tungstenite::Connector::Rustls(super::tls::client_config()));
  let (socket, _) =
    tokio_tungstenite::client_async_tls_with_config(request, stream, maybe_config, maybe_connector)
      .await
      .map_err(websocket_error)?;
  Ok(socket)
}

/// A failed WebSocket handshake, told apart like [`network_error`]: a refused certificate, or an
/// HTTP answer instead of the upgrade that looks like a captive portal (a page, a redirect, 511).
#[cfg(not(target_arch = "wasm32"))]
fn websocket_error(error: tokio_tungstenite::tungstenite::Error) -> ApiError {
  use tokio_tungstenite::tungstenite::Error as WsError;
  if super::tls::is_certificate_rejection(&error) {
    return ApiError::Intercepted {
      kind: Interception::UntrustedCertificate,
      detail: error_chain(&error),
    };
  }
  if let WsError::Http(response) = &error {
    let status = response.status();
    let is_portal = status.is_success()
      || status.is_redirection()
      || status == reqwest::StatusCode::NETWORK_AUTHENTICATION_REQUIRED;
    if is_portal {
      return ApiError::Intercepted {
        kind: Interception::CaptivePortal,
        detail: format!("HTTP {} instead of a WebSocket", status.as_u16()),
      };
    }
  }
  ApiError::Network(error_chain(&error))
}

async fn send(request: RequestBuilder) -> Result<Response, ApiError> {
  send_noting(request, |_| {}).await
}

/// [`send`], with `note` looking at the headers of the server's answer: not at a captive portal's,
/// whose clock and headers say nothing about the server.
async fn send_noting(
  request: RequestBuilder,
  note: impl FnOnce(&reqwest::header::HeaderMap),
) -> Result<Response, ApiError> {
  send_traced(request, note, None).await
}

/// How a request that got no answer in time is described (and told from other network failures).
const NO_ANSWER: &str = "no answer within";

/// Every HTTP request of the core goes through here (docs/tracing.md): one `http.client` span with
/// the method, the route template (no IDs, no query), the status and the time until the answer's
/// headers; an API request carries the span to the server as `sentry-trace`. `maybe_timeout` caps
/// the wait for the headers (native only: the browser has its own).
async fn send_traced(
  request: RequestBuilder,
  note: impl FnOnce(&reqwest::header::HeaderMap),
  maybe_timeout: Option<std::time::Duration>,
) -> Result<Response, ApiError> {
  let (client, request) = request.build_split();
  let mut request = request.map_err(network_error)?;
  let span = tracing::trace_span!(
    "http.client",
    method = request.method().as_str(),
    route = tracing::field::Empty,
    status = tracing::field::Empty,
    error = tracing::field::Empty,
  );
  if !span.is_disabled() {
    span.record(
      "route",
      teamcraft_proto::route_template(request.url().path()).as_str(),
    );
  }
  let outcome = async {
    if request.headers().contains_key(reqwest::header::AUTHORIZATION)
      && let Some(header) = teamcraft_proto::current_trace_header()
      && let Ok(value) = reqwest::header::HeaderValue::from_str(&header)
    {
      request
        .headers_mut()
        .insert(teamcraft_proto::SENTRY_TRACE_HEADER, value);
    }
    let sending = send_built(client, request, note);
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(limit) = maybe_timeout {
      return match tokio::time::timeout(limit, sending).await {
        Ok(outcome) => outcome,
        Err(_) => Err(ApiError::Network(format!("{NO_ANSWER} {} s", limit.as_secs()))),
      };
    }
    #[cfg(target_arch = "wasm32")]
    let _ = maybe_timeout;
    sending.await
  }
  .instrument(span.clone())
  .await;
  note_outcome(&span, &outcome);
  outcome
}

/// The status or the class of failure, on the request's span.
fn note_outcome(span: &tracing::Span, outcome: &Result<Response, ApiError>) {
  match outcome {
    Ok(response) => {
      span.record("status", response.status().as_u16());
    },
    Err(ApiError::Status { status, .. }) => {
      span.record("status", *status);
    },
    Err(ApiError::Intercepted { .. }) => {
      span.record("error", "intercepted");
    },
    Err(ApiError::Network(text)) if text.starts_with(NO_ANSWER) => {
      span.record("error", "timeout");
    },
    Err(ApiError::Network(_)) => {
      span.record("error", "network");
    },
    Err(_) => {
      span.record("error", "request");
    },
  }
}

async fn send_built(
  client: reqwest::Client,
  request: reqwest::Request,
  note: impl FnOnce(&reqwest::header::HeaderMap),
) -> Result<Response, ApiError> {
  let origin = request.url().origin();
  let response = client.execute(request).await.map_err(network_error)?;
  let status = response.status();
  if let Some(detail) = captive_portal_sign(&origin, &response) {
    return Err(ApiError::Intercepted {
      kind: Interception::CaptivePortal,
      detail,
    });
  }
  // Another host's clock and nonce say nothing about the server.
  if response.url().origin() == origin {
    note(response.headers());
  }
  if status.is_success() {
    return Ok(response);
  }
  let maybe_header = response
    .headers()
    .get(reqwest::header::RETRY_AFTER)
    .and_then(|value| value.to_str().ok())
    .map(str::to_owned);
  let maybe_header_wait = maybe_header.as_deref().and_then(parse_retry_after);
  // Uploads read the capped header wait from the error (#772); the retry policy reads the body,
  // filled from the header when only that was sent (#743).
  let maybe_retry_after = maybe_header.as_deref().and_then(super::parse_retry_after);
  let maybe_body = response.json::<ErrorBody>().await.ok().map(|body| {
    match (body.maybe_retry_after_secs, maybe_header_wait) {
      (None, Some(wait)) => body.with_retry_after_secs(wait.as_secs()),
      _ => body,
    }
  });
  Err(ApiError::Status {
    status: status.as_u16(),
    maybe_body,
    maybe_retry_after,
  })
}

/// Why `response` comes from a captive portal rather than the server, if it does: HTTP 511, or a
/// successful answer that is an HTML page (the API and object storage never answer HTML), named
/// with the site it was redirected to. A redirect alone is no sign: object storage may hand a blob
/// over to a CDN. Error pages of the server's own reverse proxy (a 502 in HTML) are server trouble,
/// not a portal.
fn captive_portal_sign(origin: &url::Origin, response: &Response) -> Option<String> {
  let status = response.status();
  if status == reqwest::StatusCode::NETWORK_AUTHENTICATION_REQUIRED {
    return Some("HTTP 511 network authentication required".into());
  }
  // Only a client that doesn't follow it gets to see one (requests with a proof). The API doesn't
  // send people to other sites.
  if status.is_redirection()
    && let Some(host) = redirect_host_elsewhere(origin, response)
  {
    return Some(format!("redirected to {host}"));
  }
  if !status.is_success() {
    return None;
  }
  if !is_html(response.headers()) {
    return None;
  }
  if response.url().origin() != *origin {
    let host = response.url().host_str().unwrap_or_default();
    return Some(format!("redirected to an HTML page on {host}"));
  }
  Some(format!("HTTP {} with an HTML page", status.as_u16()))
}

/// The host a redirect points to, if that is another origin.
fn redirect_host_elsewhere(origin: &url::Origin, response: &Response) -> Option<String> {
  let location = response.headers().get(reqwest::header::LOCATION)?.to_str().ok()?;
  let target = response.url().join(location).ok()?;
  (target.origin() != *origin).then(|| target.host_str().unwrap_or_default().to_owned())
}

fn is_html(headers: &reqwest::header::HeaderMap) -> bool {
  headers
    .get(reqwest::header::CONTENT_TYPE)
    .and_then(|value| value.to_str().ok())
    .is_some_and(|value| {
      let essence = value.split(';').next().unwrap_or_default().trim();
      essence.eq_ignore_ascii_case("text/html") || essence.eq_ignore_ascii_case("application/xhtml+xml")
    })
}

/// A request that got no answer: a certificate the device refuses means interception (or a server
/// that isn't who it claims), everything else is the network. The URL is left out of the text: a
/// presigned storage URL carries its signature, and these errors end up in logs.
fn network_error(error: reqwest::Error) -> ApiError {
  let error = error.without_url();
  #[cfg(not(target_arch = "wasm32"))]
  if super::tls::is_certificate_rejection(&error) {
    return ApiError::Intercepted {
      kind: Interception::UntrustedCertificate,
      detail: error_chain(&error),
    };
  }
  ApiError::Network(error_chain(&error))
}

/// The error and its causes, so the details name the actual reason ("certificate expired") and not
/// only reqwest's "error sending request".
pub(super) fn error_chain(error: &(dyn std::error::Error + 'static)) -> String {
  let mut text = error.to_string();
  let mut maybe_source = error.source();
  while let Some(source) = maybe_source {
    let cause = source.to_string();
    if !text.contains(&cause) {
      text.push_str(": ");
      text.push_str(&cause);
    }
    maybe_source = source.source();
  }
  text
}

/// The single endpoints' 404: nothing published.
fn found<R>(result: Result<R, ApiError>) -> Result<Option<R>, ApiError> {
  match result {
    Ok(response) => Ok(Some(response)),
    Err(error) if error.is_not_found() => Ok(None),
    Err(error) => Err(error),
  }
}

/// [`send`] for a JSON API call, within [`API_ANSWER_TIMEOUT`] (the browser's fetch has its own).
async fn send_api(request: RequestBuilder) -> Result<Response, ApiError> {
  send_api_noting(request, |_| {}).await
}

/// [`send_api`] with [`send_noting`]'s look at the answer.
async fn send_api_noting(
  request: RequestBuilder,
  note: impl FnOnce(&reqwest::header::HeaderMap),
) -> Result<Response, ApiError> {
  #[cfg(not(target_arch = "wasm32"))]
  let maybe_timeout = Some(API_ANSWER_TIMEOUT);
  #[cfg(target_arch = "wasm32")]
  let maybe_timeout = None;
  send_traced(request, note, maybe_timeout).await
}

/// The recovering device's side of organization recovery (e2ee.md §6.3.1).
impl<T: AccessTokenSource> OrgRecoveryRequestApi for HttpServerApi<T> {
  async fn create_recovery_request(
    &self,
    request: &CreateRecoveryRequest,
  ) -> Result<RecoveryRequestResponse, ApiError> {
    self
      .send_json(Method::POST, "/org-recovery/requests", request)
      .await
  }

  async fn recovery_request(&self, id: RecoveryRequestId) -> Result<RecoveryRequestResponse, ApiError> {
    self.get(&format!("/org-recovery/requests/{id}")).await
  }

  async fn recovery_result(&self, id: RecoveryRequestId) -> Result<RecoveryResultPayload, ApiError> {
    self.get(&format!("/org-recovery/requests/{id}/result")).await
  }

  async fn cancel_recovery_request(&self, id: RecoveryRequestId) -> Result<(), ApiError> {
    self
      .send_without_response::<()>(Method::DELETE, &format!("/org-recovery/requests/{id}"), None)
      .await
  }

  async fn stored_wrapped_keys(&self) -> Result<Vec<u8>, ApiError> {
    let key_bag = ServerApi::key_bag(self).await?;
    Ok(key_bag.wrapped_backup_keys.into_vec())
  }
}

/// The JSON of an API answer, read by [`read_api_body`].
async fn decode_api<R: DeserializeOwned>(response: Response) -> Result<R, ApiError> {
  let body = read_api_body(response).await?;
  serde_json::from_slice(&body).map_err(|error| ApiError::Decode(error.to_string()))
}

/// An API answer's body; natively it fails once it stops moving for [`API_READ_IDLE_TIMEOUT`],
/// however long it takes in total.
async fn read_api_body(response: Response) -> Result<Vec<u8>, ApiError> {
  let span = tracing::trace_span!(
    "http.body",
    body_bytes = tracing::field::Empty,
    error = tracing::field::Empty
  );
  let outcome = read_api_body_untraced(response).instrument(span.clone()).await;
  match &outcome {
    Ok(body) => span.record("body_bytes", body.len()),
    Err(_) => span.record("error", "network"),
  };
  outcome
}

async fn read_api_body_untraced(response: Response) -> Result<Vec<u8>, ApiError> {
  #[cfg(not(target_arch = "wasm32"))]
  {
    let mut response = response;
    let mut body = Vec::new();
    loop {
      match tokio::time::timeout(API_READ_IDLE_TIMEOUT, response.chunk()).await {
        Ok(Ok(Some(chunk))) => body.extend_from_slice(&chunk),
        Ok(Ok(None)) => return Ok(body),
        Ok(Err(error)) => return Err(network_error(error)),
        Err(_) => {
          return Err(ApiError::Network(format!(
            "the answer stopped for {} s",
            API_READ_IDLE_TIMEOUT.as_secs()
          )));
        },
      }
    }
  }
  #[cfg(target_arch = "wasm32")]
  response
    .bytes()
    .await
    .map(|bytes| bytes.to_vec())
    .map_err(network_error)
}

async fn decode<R: DeserializeOwned>(response: Response) -> Result<R, ApiError> {
  response
    .json()
    .await
    .map_err(|error| ApiError::Decode(error.to_string()))
}

/// The roster log is read and appended at one path; the policy log is appended at
/// `/workspace/policy` and listed at `/workspace/policy/log`.
fn workspace_log_path(kind: &WorkspaceLogKind, is_append: bool) -> &'static str {
  match (kind, is_append) {
    (WorkspaceLogKind::Policy, true) => "/workspace/policy",
    (WorkspaceLogKind::Policy, false) => "/workspace/policy/log",
    _ => "/workspace/roster",
  }
}

fn mls_query(query: &ListMlsMessagesQuery) -> String {
  query_string(&[
    ("after", query.maybe_after.map(|id| id.to_string())),
    ("limit", query.maybe_limit.map(|limit| limit.to_string())),
  ])
}

/// `?a=1&b=2` from the present parameters. Values are IDs and numbers, so no escaping is needed.
fn query_string(parameters: &[(&str, Option<String>)]) -> String {
  let pairs: Vec<String> = parameters
    .iter()
    .filter_map(|(name, maybe_value)| maybe_value.as_ref().map(|value| format!("{name}={value}")))
    .collect();
  if pairs.is_empty() {
    String::new()
  } else {
    format!("?{}", pairs.join("&"))
  }
}

/// `?a=1&b=two%20words` from the present parameters, escaped: for free text such as a search.
fn encoded_query(parameters: &[(&str, Option<String>)]) -> String {
  let mut serializer = url::form_urlencoded::Serializer::new(String::new());
  for (name, maybe_value) in parameters {
    if let Some(value) = maybe_value {
      serializer.append_pair(name, value);
    }
  }
  let pairs = serializer.finish();
  if pairs.is_empty() {
    String::new()
  } else {
    format!("?{pairs}")
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn encoded_queries_escape_free_text_and_skip_absent_parameters() {
    assert_eq!(encoded_query(&[("query", None)]), "");
    assert_eq!(
      encoded_query(&[
        ("query", Some("Ann & Bo".into())),
        ("title", None),
        ("department", Some("R&D".into())),
      ]),
      "?query=Ann+%26+Bo&department=R%26D"
    );
  }

  #[cfg(not(target_arch = "wasm32"))]
  #[test]
  fn a_ranged_answer_names_where_it_starts() {
    let mut headers = reqwest::header::HeaderMap::new();
    assert_eq!(content_range_start(&headers), None);
    headers.insert(
      reqwest::header::CONTENT_RANGE,
      "bytes 100-999/1000".parse().unwrap(),
    );
    assert_eq!(content_range_start(&headers), Some(100));
    headers.insert(reqwest::header::CONTENT_RANGE, "bytes */1000".parse().unwrap());
    assert_eq!(content_range_start(&headers), None);
    headers.insert(reqwest::header::CONTENT_RANGE, "items 1-2/3".parse().unwrap());
    assert_eq!(content_range_start(&headers), None);
  }

  #[cfg(not(target_arch = "wasm32"))]
  #[test]
  fn a_redirect_never_leaves_https() {
    assert!(is_downgrade(true, "http"));
    assert!(!is_downgrade(true, "https"));
    assert!(!is_downgrade(false, "http"));
  }

  #[test]
  fn query_string_skips_absent_parameters() {
    assert_eq!(
      query_string(&[("before", None), ("limit", Some("50".into()))]),
      "?limit=50"
    );
    assert_eq!(query_string(&[("after", None)]), "");
  }

  #[test]
  fn gateway_url_follows_the_scheme() {
    let api = HttpServerApi::new("https://chat.example.com/", StaticToken("t".into()));
    assert_eq!(api.gateway_url(), "wss://chat.example.com/api/v1/gateway");
    let api = HttpServerApi::new("http://127.0.0.1:8081", StaticToken("t".into()));
    assert_eq!(api.gateway_url(), "ws://127.0.0.1:8081/api/v1/gateway");
  }

  #[test]
  fn only_https_or_loopback_http_carries_tokens() {
    for allowed in [
      "https://chat.example.com",
      "http://127.0.0.1:8081",
      "http://[::1]:8081",
      "http://localhost:8080",
    ] {
      assert_eq!(insecure_reason(allowed), None, "{allowed}");
    }
    for refused in [
      "http://chat.example.com",
      "http://10.0.0.5",
      "http://localhost.example.com",
      "ftp://chat.example.com",
      "chat.example.com",
      "",
    ] {
      assert!(insecure_reason(refused).is_some(), "{refused}");
    }
  }

  #[cfg(not(target_arch = "wasm32"))]
  #[tokio::test]
  async fn a_plain_http_server_gets_no_request_and_no_token() {
    let api = HttpServerApi::new("http://chat.example.com", PanickingToken);
    assert!(matches!(
      api.get::<serde_json::Value>("/me").await,
      Err(ApiError::InsecureServerUrl(_))
    ));
    assert!(matches!(
      api.connect_gateway().await,
      Err(ApiError::InsecureServerUrl(_))
    ));
  }

  #[cfg(not(target_arch = "wasm32"))]
  #[tokio::test(start_paused = true)]
  async fn an_upload_that_stops_moving_fails_instead_of_hanging() {
    let moved = ByteCounter::new();
    let stalled = watch_progress(
      moved,
      Duration::from_secs(120),
      std::future::pending::<Result<(), ApiError>>(),
    )
    .await;
    assert!(matches!(stalled, Err(ApiError::Network(message)) if message.contains("no progress")));
  }

  #[cfg(not(target_arch = "wasm32"))]
  #[tokio::test(start_paused = true)]
  async fn a_slow_upload_that_keeps_moving_is_left_alone() {
    let moved = ByteCounter::new();
    let counter = moved.clone();
    // 64 KiB every 100 s: slow, but alive for longer than one stall window.
    let transfer = async move {
      for _ in 0..5 {
        tokio::time::sleep(Duration::from_secs(100)).await;
        counter.add(64 * 1024);
      }
      Ok::<_, ApiError>("done")
    };
    let answer = watch_progress(moved, Duration::from_secs(120), transfer).await;
    assert!(matches!(answer, Ok("done")));
  }

  #[cfg(not(target_arch = "wasm32"))]
  #[tokio::test(start_paused = true)]
  async fn a_server_that_never_answers_the_websocket_handshake_times_out() {
    let listener = loopback_listener().await;
    let address = listener.local_addr().unwrap();
    // Accepts the TCP connection and then stays silent, like a black-holed proxy.
    tokio::spawn(async move {
      let (_socket, _) = listener.accept().await.unwrap();
      std::future::pending::<()>().await;
    });
    // Paused time jumps ahead while everything waits, so the timeout fires without a real wait.
    let result = connect_websocket(&format!("ws://{address}/api/v1/gateway")).await;
    assert!(matches!(result, Err(ApiError::Network(message)) if message.contains("timed out")));
  }

  #[cfg(not(target_arch = "wasm32"))]
  #[tokio::test(start_paused = true)]
  async fn an_api_call_to_a_server_that_never_answers_times_out() {
    let listener = loopback_listener().await;
    let address = listener.local_addr().unwrap();
    // Takes the request and never answers, like a connection that died mid-flight.
    tokio::spawn(async move {
      let (_socket, _) = listener.accept().await.unwrap();
      std::future::pending::<()>().await;
    });
    let api = HttpServerApi::new(format!("http://{address}"), StaticToken("token".into()));
    let result = api.me().await;
    assert!(matches!(result, Err(ApiError::Network(_))), "{result:?}");
  }

  /// A presigned storage URL carries its signature; a failed upload's error (which ends up in logs)
  /// must not repeat it.
  #[cfg(not(target_arch = "wasm32"))]
  #[tokio::test]
  async fn a_failed_upload_does_not_repeat_the_presigned_url() {
    let listener = loopback_listener().await;
    let address = listener.local_addr().unwrap();
    // Accepts and closes at once: the request fails without an answer.
    tokio::spawn(async move {
      while let Ok((socket, _)) = listener.accept().await {
        drop(socket);
      }
    });
    let api = HttpServerApi::new(format!("http://{address}"), StaticToken("token".into()));
    let url = format!("http://{address}/bucket/blob?X-Amz-Credential=key&X-Amz-Signature=deadbeef");
    let result = api.put_blob(&url, b"ciphertext".to_vec()).await;
    let Err(ApiError::Network(message)) = result else {
      panic!("{result:?}")
    };
    assert!(
      !message.contains("deadbeef") && !message.contains("X-Amz"),
      "{message}"
    );
  }

  /// What a client does with the answers a proof can get, whatever the server: one more try when
  /// the answer gives a reason, never two (e2ee.md §3.1.2).
  #[cfg(not(target_arch = "wasm32"))]
  mod dpop {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use teamcraft_crypto::dpop::DpopSigningKey;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;
    use crate::api::dpop::SoftwareDpopSigner;
    use crate::clock::{Clock, SystemClock};

    const CHALLENGE: &str =
      r#"{"error_code":"use_dpop_nonce","message":"the DPoP proof needs the current nonce"}"#;

    #[tokio::test]
    async fn a_server_that_keeps_challenging_gets_two_requests() {
      let server = scripted(|attempt| {
        format!(
          "HTTP/1.1 401 Unauthorized\r\ndpop-nonce: nonce-{attempt}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{CHALLENGE}",
          CHALLENGE.len()
        )
      })
      .await;
      let error = bound_api(&server.url).me().await.unwrap_err();
      assert_eq!(server.requests(), 2);
      assert!(error.is_proof_refusal(), "{error}");
      assert!(!error.is_sign_in_required());
    }

    /// A proxy that strips `DPoP-Nonce`: nothing new to try with, and the user is told.
    #[tokio::test]
    async fn a_challenge_without_a_nonce_gets_no_retry() {
      let server = scripted(|_| {
        format!(
          "HTTP/1.1 401 Unauthorized\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{CHALLENGE}",
          CHALLENGE.len()
        )
      })
      .await;
      let error = bound_api(&server.url).me().await.unwrap_err();
      assert_eq!(server.requests(), 1);
      assert_eq!(error.interception(), Some(Interception::ProofRefused));
    }

    /// A proxy that strips the `DPoP` request header: the server takes it for a client without a
    /// proof. No retry, and it reads as what it is.
    #[tokio::test]
    async fn dpop_required_gets_no_retry_and_asks_for_a_sign_in() {
      let body = r#"{"error_code":"dpop_required","message":"this token is bound to a key"}"#;
      let server = scripted(move |_| {
        format!(
          "HTTP/1.1 401 Unauthorized\r\ndpop-nonce: n\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
          body.len()
        )
      })
      .await;
      let error = bound_api(&server.url).me().await.unwrap_err();
      assert_eq!(server.requests(), 1);
      assert!(error.is_sign_in_required());
    }

    /// reqwest leaves `DPoP` on a redirect to another host. A request with a proof doesn't follow it.
    #[tokio::test]
    async fn a_proof_never_follows_a_redirect_to_another_host() {
      let elsewhere = scripted(|_| {
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}"
          .to_owned()
      })
      .await;
      let target = elsewhere.url.clone();
      let server = scripted(move |_| {
        format!(
          "HTTP/1.1 302 Found\r\nlocation: {target}/x\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
        )
      })
      .await;
      let error = bound_api(&server.url).me().await.unwrap_err();
      assert_eq!(elsewhere.requests(), 0);
      assert_eq!(error.interception(), Some(Interception::CaptivePortal), "{error}");
    }

    /// An unbound request still follows, as before; what the other host says isn't taken in.
    #[tokio::test]
    async fn another_hosts_answer_teaches_the_prover_nothing() {
      let elsewhere = scripted(|_| {
        "HTTP/1.1 403 Forbidden\r\ndpop-nonce: from-elsewhere\r\ndate: Sun, 06 Nov 1994 08:49:37 GMT\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
          .to_owned()
      })
      .await;
      let target = elsewhere.url.clone();
      let server = scripted(move |_| {
        format!(
          "HTTP/1.1 302 Found\r\nlocation: {target}/x\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
        )
      })
      .await;
      let prover = prover();
      let api = HttpServerApi::new(
        server.url.as_str(),
        ProvenToken {
          token: "unbound".to_owned(),
          maybe_prover: Some(Arc::clone(&prover)),
        },
      );
      api.me().await.unwrap_err();
      assert_eq!(elsewhere.requests(), 1);
      assert!(!prover.has_nonce());
      assert_eq!(prover.clock_offset(), 0);
    }

    /// A captive portal's `Date` and headers say nothing about the server.
    #[tokio::test]
    async fn a_captive_portal_teaches_the_prover_nothing() {
      let server = scripted(|_| {
        let body = "<html>sign in</html>";
        format!(
          "HTTP/1.1 200 OK\r\ndpop-nonce: portal\r\ndate: Sun, 06 Nov 1994 08:49:37 GMT\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
          body.len()
        )
      })
      .await;
      let prover = prover();
      let error = api_with(&server.url, Arc::clone(&prover)).me().await.unwrap_err();
      assert_eq!(error.interception(), Some(Interception::CaptivePortal));
      assert!(!prover.has_nonce());
    }

    /// Issue #2478: the server's own answer sets the server clock, with or without a proof; a
    /// captive portal's doesn't.
    #[tokio::test]
    async fn the_servers_date_sets_the_server_clock_and_a_portals_doesnt() {
      let ahead_secs = 3 * 86_400;
      let date = crate::api::dpop::tests::http_date(SystemClock.now_ms() / 1_000 + ahead_secs);
      let server = scripted(move |_| {
        format!("HTTP/1.1 404 Not Found\r\ndate: {date}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
      })
      .await;
      let unbound = HttpServerApi::new(server.url.as_str(), StaticToken("unbound".to_owned()));
      assert_reads_the_date(&unbound, ahead_secs).await;
      assert_reads_the_date(&bound_api(&server.url), ahead_secs).await;

      let portal = scripted(|_| {
        let body = "<html>sign in</html>";
        format!(
          "HTTP/1.1 200 OK\r\ndate: Sun, 06 Nov 2011 08:49:37 GMT\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
          body.len()
        )
      })
      .await;
      let api = HttpServerApi::new(portal.url.as_str(), StaticToken("unbound".to_owned()));
      api.me().await.unwrap_err();
      assert_eq!(api.server_clock_offset_ms(), None);
    }

    struct Scripted {
      url: String,
      count: Arc<AtomicUsize>,
    }

    impl Scripted {
      fn requests(&self) -> usize {
        self.count.load(Ordering::SeqCst)
      }
    }

    /// Answers request number `n` (from 0) with `answer(n)`.
    async fn scripted(answer: impl Fn(usize) -> String + Send + 'static) -> Scripted {
      let listener = loopback_listener().await;
      let address = listener.local_addr().unwrap();
      let count = Arc::new(AtomicUsize::new(0));
      let counting = Arc::clone(&count);
      tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
          let mut request = [0u8; 8192];
          let _ = socket.read(&mut request).await;
          let attempt = counting.fetch_add(1, Ordering::SeqCst);
          let _ = socket.write_all(answer(attempt).as_bytes()).await;
        }
      });
      Scripted {
        url: format!("http://{address}"),
        count,
      }
    }

    fn prover() -> Arc<DpopProver> {
      Arc::new(DpopProver::new(Arc::new(SoftwareDpopSigner::new(
        DpopSigningKey::generate(),
      ))))
    }

    /// `api`'s first answer names a server clock `ahead_secs` ahead.
    async fn assert_reads_the_date<T: AccessTokenSource>(api: &HttpServerApi<T>, ahead_secs: i64) {
      assert_eq!(api.server_clock_offset_ms(), None);
      api.me().await.unwrap_err();
      let offset_ms = api.server_clock_offset_ms().unwrap();
      assert!((offset_ms - ahead_secs * 1_000).abs() <= 2_000, "{offset_ms}");
    }

    fn bound_api(url: &str) -> HttpServerApi<ProvenToken> {
      api_with(url, prover())
    }

    fn api_with(url: &str, prover: Arc<DpopProver>) -> HttpServerApi<ProvenToken> {
      let claims = format!(r#"{{"cnf":{{"jkt":"{}"}}}}"#, prover.thumbprint().as_str());
      HttpServerApi::new(
        url,
        ProvenToken {
          token: format!("e30.{}.c2ln", URL_SAFE_NO_PAD.encode(claims)),
          maybe_prover: Some(prover),
        },
      )
    }
  }

  #[cfg(not(target_arch = "wasm32"))]
  mod hostile_networks {
    use std::sync::Arc;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;
    use crate::api::connect::black_hole::{BlackHole, FixedResolver};
    use crate::api::tls::untrusted_tls_server;

    /// A mandatory company proxy: the gateway goes through `CONNECT` to the server.
    #[tokio::test]
    async fn the_gateway_connects_through_a_connect_proxy() {
      let server = loopback_listener().await;
      let server_address = server.local_addr().unwrap();
      tokio::spawn(async move {
        let (socket, _) = server.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_async(socket).await.unwrap();
        use futures_util::SinkExt;
        socket
          .send(tokio_tungstenite::tungstenite::Message::text(
            "hello through the proxy",
          ))
          .await
          .unwrap();
      });
      let (proxy_url, requests) = connect_proxy().await;
      let url = url::Url::parse(&format!("ws://{server_address}/api/v1/gateway")).unwrap();
      let mut socket = open_websocket(&url, Some(&proxy_url)).await.unwrap();
      use futures_util::StreamExt;
      let frame = socket.next().await.unwrap().unwrap();
      assert_eq!(frame.into_text().unwrap().as_str(), "hello through the proxy");
      let request = requests.await.unwrap();
      let authority = server_address.to_string();
      assert!(
        request.starts_with(&format!("CONNECT {authority} HTTP/1.1\r\n")),
        "{request}"
      );
    }

    /// A captive portal: the login page arrives with 200 where the API answers JSON. That's a
    /// network problem to retry (the outbox waits), not an unreadable answer that fails for good.
    #[tokio::test]
    async fn an_html_page_instead_of_json_is_a_captive_portal_and_retried() {
      let base = canned_server(
        "200 OK",
        "text/html; charset=utf-8",
        "<html>Sign in to the Wi-Fi</html>",
      )
      .await;
      let api = HttpServerApi::new(base, StaticToken("t".into()));
      let error = api.me().await.unwrap_err();
      assert_eq!(error.interception(), Some(Interception::CaptivePortal), "{error}");
      assert!(error.is_transient() && error.is_retry_later() && error.is_unreachable());
      // Also where no answer body is read (read markers, uploads' completion).
      let device =
        <DeviceId as teamcraft_proto::Id>::from_snowflake(teamcraft_proto::Snowflake::new(1).unwrap());
      let error = api.unregister_push(device).await.unwrap_err();
      assert_eq!(error.interception(), Some(Interception::CaptivePortal), "{error}");
    }

    #[tokio::test]
    async fn http_511_is_a_captive_portal() {
      let base = canned_server("511 Network Authentication Required", "text/plain", "sign in").await;
      let api = HttpServerApi::new(base, StaticToken("t".into()));
      assert_eq!(
        api.me().await.unwrap_err().interception(),
        Some(Interception::CaptivePortal)
      );
    }

    #[tokio::test]
    async fn an_html_error_page_of_the_reverse_proxy_is_server_trouble() {
      let base = canned_server("502 Bad Gateway", "text/html", "<html>bad gateway</html>").await;
      let api = HttpServerApi::new(base, StaticToken("t".into()));
      let error = api.me().await.unwrap_err();
      assert!(matches!(error, ApiError::Status { status: 502, .. }), "{error}");
      assert!(error.is_transient());
      assert_eq!(error.retry_after(), None, "no Retry-After, no wait asked for");
    }

    #[tokio::test]
    async fn a_storage_outage_says_when_to_come_back() {
      let base = canned_server(
        "503 Service Unavailable\r\nretry-after: 30",
        "application/json",
        r#"{"error_code":"unavailable","message":"storage"}"#,
      )
      .await;
      let api = HttpServerApi::new(base, StaticToken("t".into()));
      let error = api.me().await.unwrap_err();
      assert!(matches!(error, ApiError::Status { status: 503, .. }), "{error}");
      assert_eq!(error.retry_after(), Some(Duration::from_secs(30)));
      assert_eq!(error.error_code(), Some(&teamcraft_proto::ErrorCode::Unavailable));
    }

    #[tokio::test]
    async fn a_portal_answering_the_websocket_handshake_is_a_captive_portal() {
      let base = canned_server(
        "302 Found\r\nlocation: http://portal.example.com/login",
        "text/html",
        "",
      )
      .await;
      let url = url::Url::parse(&base.replace("http://", "ws://")).unwrap();
      let error = open_websocket(&url, None).await.unwrap_err();
      assert_eq!(error.interception(), Some(Interception::CaptivePortal), "{error}");
    }

    /// A proxy that inspects TLS with its own CA: the certificate it shows isn't trusted, both for
    /// REST (reqwest) and the gateway WebSocket (tungstenite).
    #[tokio::test]
    async fn a_certificate_nobody_trusts_is_named_as_interception() {
      let base = untrusted_tls_server().await;
      let api = HttpServerApi::new(base.clone(), StaticToken("t".into()));
      let error = api.me().await.unwrap_err();
      assert_eq!(
        error.interception(),
        Some(Interception::UntrustedCertificate),
        "{error}"
      );
      assert!(error.is_transient());
      let url = url::Url::parse(&format!("{}/api/v1/gateway", base.replace("https://", "wss://"))).unwrap();
      let error = open_websocket(&url, None).await.unwrap_err();
      assert_eq!(
        error.interception(),
        Some(Interception::UntrustedCertificate),
        "{error}"
      );
    }

    /// The portal sends the request to its own site, which answers its login page.
    #[tokio::test]
    async fn a_redirect_to_an_html_page_elsewhere_is_a_captive_portal() {
      let portal = canned_server("200 OK", "text/html", "<html>Accept the terms</html>").await;
      let redirect: &'static str =
        Box::leak(format!("302 Found\r\nlocation: {portal}/login").into_boxed_str());
      let base = canned_server(redirect, "text/plain", "").await;
      let api = HttpServerApi::new(base, StaticToken("t".into()));
      let error = api.me().await.unwrap_err();
      assert_eq!(error.interception(), Some(Interception::CaptivePortal), "{error}");
      assert!(error.to_string().contains("redirected"), "{error}");
    }

    /// Object storage may hand a blob over to a CDN: a redirect to bytes is no portal.
    #[tokio::test]
    async fn a_redirect_to_a_blob_elsewhere_is_fine() {
      let cdn = canned_server("200 OK", "application/octet-stream", "ciphertext").await;
      let redirect: &'static str = Box::leak(format!("302 Found\r\nlocation: {cdn}/blob").into_boxed_str());
      let storage = canned_server(redirect, "text/plain", "").await;
      let api = HttpServerApi::new("http://[::1]:1", StaticToken("t".into()));
      assert_eq!(
        api.get_blob(&format!("{storage}/blob")).await.unwrap(),
        b"ciphertext"
      );
    }

    /// The 1.0.2 failure (issue #420) for REST: the server's name resolves to an IPv6 address that
    /// swallows the SYN and an IPv4 address that works. The request goes out over IPv4.
    #[tokio::test]
    async fn rest_falls_back_to_ipv4_when_ipv6_is_black_holed() {
      let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
      let v4 = listener.local_addr().unwrap();
      tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
          let mut request = [0u8; 4096];
          let _ = socket.read(&mut request).await;
          let body = r#"{"ok":true}"#;
          let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
          );
          let _ = socket.write_all(response.as_bytes()).await;
        }
      });
      let Some(black_hole) = BlackHole::ipv6(v4.port()).await else {
        return;
      };
      let client = http_client_builder()
        .dns_resolver(Arc::new(FixedResolver(vec![black_hole.address, v4])))
        .build()
        .unwrap();
      let started = std::time::Instant::now();
      let request = client
        .get(format!("http://chat.example.com:{}/api/v1/me", v4.port()))
        .send();
      let response = tokio::time::timeout(std::time::Duration::from_secs(5), request)
        .await
        .expect("fell back to IPv4 within the timeout")
        .unwrap();
      assert!(response.status().is_success());
      // IPv6 was tried first and swallowed the attempt.
      assert!(started.elapsed() >= std::time::Duration::from_millis(250));
    }

    /// A local `CONNECT` proxy: tunnels one connection and hands back the request head it got.
    async fn connect_proxy() -> (url::Url, tokio::task::JoinHandle<String>) {
      let listener = loopback_listener().await;
      let address = listener.local_addr().unwrap();
      let requests = tokio::spawn(async move {
        let (mut client, _) = listener.accept().await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
          let mut byte = [0u8; 1];
          client.read_exact(&mut byte).await.unwrap();
          head.push(byte[0]);
        }
        let head = String::from_utf8(head).unwrap();
        let target = head.split_whitespace().nth(1).unwrap().to_owned();
        let mut upstream = tokio::net::TcpStream::connect(target).await.unwrap();
        client
          .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
          .await
          .unwrap();
        tokio::spawn(async move {
          let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
        });
        head
      });
      (url::Url::parse(&format!("http://{address}")).unwrap(), requests)
    }

    /// Answers every request with `status`, `content_type` and `body`.
    async fn canned_server(status: &'static str, content_type: &'static str, body: &'static str) -> String {
      let listener = loopback_listener().await;
      let address = listener.local_addr().unwrap();
      tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
          let mut request = [0u8; 4096];
          let _ = socket.read(&mut request).await;
          let response = format!(
            "HTTP/1.1 {status}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
          );
          let _ = socket.write_all(response.as_bytes()).await;
        }
      });
      format!("http://{address}")
    }
  }

  mod liveness {
    use super::*;

    #[test]
    fn a_connection_that_hears_heartbeat_acks_stays_alive() {
      let mut liveness = Liveness::new(0);
      for now_ms in (25_000..=250_000).step_by(30_000) {
        assert!(liveness.check(now_ms).is_ok(), "{now_ms}");
        liveness.heard(now_ms + 200);
      }
    }

    #[test]
    fn a_silent_connection_is_dead_after_the_limit() {
      let liveness = Liveness::new(0);
      assert!(liveness.check(GATEWAY_SILENCE_LIMIT_MS).is_ok());
      assert!(matches!(
        liveness.check(GATEWAY_SILENCE_LIMIT_MS + 1),
        Err(ApiError::Network(_))
      ));
    }

    #[test]
    fn a_wall_clock_jump_after_sleep_marks_the_connection_dead() {
      let liveness = Liveness::new(1_000_000);
      // The laptop slept over the weekend; the first heartbeat after waking fails at once.
      assert!(liveness.check(1_000_000 + 2 * 86_400_000).is_err());
    }
  }

  #[test]
  fn token_is_redacted() {
    assert!(!format!("{:?}", StaticToken("secret".into())).contains("secret"));
  }

  /// Serves one HTTP response per connection: `body`, with or without a content length.
  /// IPv6 loopback, or IPv4 on hosts whose kernel has no IPv6 (some CI sandboxes).
  #[cfg(not(target_arch = "wasm32"))]
  async fn loopback_listener() -> tokio::net::TcpListener {
    match tokio::net::TcpListener::bind("[::1]:0").await {
      Ok(listener) => listener,
      Err(_) => tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap(),
    }
  }

  #[cfg(not(target_arch = "wasm32"))]
  async fn blob_server(body: Vec<u8>, has_length: bool) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = loopback_listener().await;
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
      while let Ok((mut socket, _)) = listener.accept().await {
        let mut request = [0u8; 1024];
        let _ = socket.read(&mut request).await;
        let head = if has_length {
          format!(
            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            body.len()
          )
        } else {
          "HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n".to_owned()
        };
        let _ = socket.write_all(head.as_bytes()).await;
        let _ = socket.write_all(&body).await;
      }
    });
    format!("http://{address}/blob")
  }

  #[cfg(not(target_arch = "wasm32"))]
  #[tokio::test]
  async fn capped_downloads_stop_at_the_cap() {
    let api = HttpServerApi::new("http://[::1]:1", StaticToken("t".into()));
    let declared = blob_server(vec![7; 100], true).await;
    assert!(matches!(
      api.get_blob_capped(&declared, 50).await,
      Err(ApiError::BlobTooLarge { max_bytes: 50 })
    ));
    assert_eq!(api.get_blob_capped(&declared, 100).await.unwrap().len(), 100);
    // Without a content length the stream is counted as it arrives.
    let undeclared = blob_server(vec![7; 100_000], false).await;
    assert!(matches!(
      api.get_blob_capped(&undeclared, 1000).await,
      Err(ApiError::BlobTooLarge { .. })
    ));
  }

  #[cfg(not(target_arch = "wasm32"))]
  mod enrollment {
    use teamcraft_proto::{Id, Snowflake};

    use super::*;

    const USER: i64 = 7;

    #[tokio::test]
    async fn a_user_without_keys_is_not_enrolled_without_a_404() {
      let base = route_server(&[("/api/v1/users/7/enrollment", 200, "{}")]).await;
      let api = HttpServerApi::new(base, StaticToken("t".into()));
      assert_eq!(api.identity_key(user()).await.unwrap(), None);
      assert_eq!(
        api.enrollment(user()).await.unwrap(),
        UserEnrollmentResponse::default()
      );
    }

    #[tokio::test]
    async fn the_published_keys_come_from_the_enrollment() {
      let body = r#"{"device_list":{"sequence":2,"signed_list":"AQID"}}"#;
      let base = route_server(&[("/api/v1/users/7/enrollment", 200, body)]).await;
      let api = HttpServerApi::new(base, StaticToken("t".into()));
      assert_eq!(api.identity_key(user()).await.unwrap(), None);
      let enrollment = api.enrollment(user()).await.unwrap();
      assert_eq!(enrollment.maybe_device_list.unwrap().sequence, 2);
    }

    #[tokio::test]
    async fn an_unknown_user_is_not_enrolled() {
      let not_found = r#"{"error_code":"user_not_found","message":"no such user"}"#;
      let base = route_server(&[("/api/v1/users/7/enrollment", 404, not_found)]).await;
      let api = HttpServerApi::new(base, StaticToken("t".into()));
      assert_eq!(api.identity_key(user()).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_server_without_the_endpoint_is_asked_the_old_way() {
      let key = r#"{"user_id":"7","public_key":"AQID","signature":"BAUG","created_at":1}"#;
      let missing = r#"{"error_code":"device_list_not_found","message":"none"}"#;
      let base = route_server(&[
        ("/api/v1/users/7/identity-key", 200, key),
        ("/api/v1/users/7/device-list", 404, missing),
      ])
      .await;
      let api = HttpServerApi::new(base, StaticToken("t".into()));
      let identity_key = api.identity_key(user()).await.unwrap().unwrap();
      assert_eq!(identity_key.public_key.as_slice(), [1, 2, 3]);
      let enrollment = api.enrollment(user()).await.unwrap();
      assert_eq!(enrollment.maybe_identity_key, Some(identity_key));
      assert_eq!(enrollment.maybe_device_list, None);
    }

    #[tokio::test]
    async fn an_old_server_is_probed_only_once() {
      let key = r#"{"user_id":"7","public_key":"AQID","signature":"BAUG","created_at":1}"#;
      let base = route_server(&[("/api/v1/users/7/identity-key", 200, key)]).await;
      let api = HttpServerApi::new(base, StaticToken("t".into()));
      assert!(!api.lacks_enrollment_endpoint.load(Ordering::Relaxed));
      api.identity_key(user()).await.unwrap();
      assert!(api.lacks_enrollment_endpoint.load(Ordering::Relaxed));
      api.identity_key(user()).await.unwrap();
    }

    fn user() -> UserId {
      UserId::from_snowflake(Snowflake::new(USER).unwrap())
    }

    /// Answers `(path, status, body)`; any other path gets a bare 404, like an unknown API route.
    async fn route_server(routes: &[(&'static str, u16, &'static str)]) -> String {
      use tokio::io::{AsyncReadExt, AsyncWriteExt};

      let routes = routes.to_vec();
      let listener = loopback_listener().await;
      let address = listener.local_addr().unwrap();
      tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
          let mut request = [0u8; 4096];
          let read = socket.read(&mut request).await.unwrap_or(0);
          let head = String::from_utf8_lossy(&request[..read]);
          let path = head.split_whitespace().nth(1).unwrap_or_default().to_owned();
          let (status, body) = routes
            .iter()
            .find(|(route, ..)| *route == path)
            .map_or((404, ""), |(_, status, body)| (*status, *body));
          let response = format!(
            "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
          );
          let _ = socket.write_all(response.as_bytes()).await;
        }
      });
      format!("http://{address}")
    }
  }

  #[cfg(not(target_arch = "wasm32"))]
  struct PanickingToken;

  #[cfg(not(target_arch = "wasm32"))]
  impl AccessTokenSource for PanickingToken {
    fn access_token(&self) -> Result<String, ApiError> {
      panic!("no token may be read for an insecure server");
    }
  }
}
