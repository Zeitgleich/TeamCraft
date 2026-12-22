//! MLS delivery service (e2ee.md §4): an ordered queue per conversation. The server never looks
//! inside the payloads; it orders entries, enforces "first commit per epoch wins" and fans them out.

use std::collections::HashSet;

use teamcraft_db::{
  CommitOutcome, MlsBacklogQuery, NewMlsMessage, PostOutcome, RewindBounds, RewindOutcome, StoredMlsMessage,
  StrictHint,
};
use teamcraft_proto::{
  Base64Bytes, ConversationId, ConversationKind, DeviceId, ErrorCode, GatewayEvent, Id, ListMlsMessagesQuery,
  ListMlsMessagesResponse, MAX_STRICT_CHANGE_BYTES, MAX_STRICT_CHANGES_PAGE, MAX_STRICT_HINT_VERSION,
  MlsGroupInfoResponse, MlsMessageId, MlsMessageKind, MlsMessageResponse, MlsStrictHintQuery,
  MlsStrictHintResponse, Permission, PostMlsCommitRequest, PostMlsCommitResponse, PostMlsMessageRequest,
  PutMlsGroupInfoRequest, Snowflake, StrictChainChange, StrictChannelHint, UserId,
};

use super::access::{load_conversation, load_conversation_for_removal, require, require_removal};
use super::audit::Target as AuditTarget;
use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::state::AppState;

pub async fn post_commit(
  state: &AppState,
  caller: &AuthenticatedUser,
  conversation: ConversationId,
  request: PostMlsCommitRequest,
) -> Result<PostMlsCommitResponse, ApiError> {
  let access = load_conversation(state, caller, conversation).await?;
  if !access.is_member() {
    return Err(ApiError::Forbidden("only members can commit".into()));
  }
  let checked = check_commit(state, caller, conversation, &request).await?;
  let maybe_strict = request.maybe_strict.as_ref().map(stored_hint).transpose()?;
  // Only a channel can be strict (e2ee.md §4.6.2): another conversation's change isn't kept.
  let is_channel = access.view.conversation.kind == ConversationKind::Channel;
  let maybe_strict_change = request
    .maybe_strict
    .as_ref()
    .and_then(|hint| hint.maybe_change.as_ref())
    .filter(|_| is_channel)
    .map(Base64Bytes::as_slice);
  let (commit, welcomes) = checked.messages(&request);
  let outcome = state
    .database
    .post_mls_commit(
      conversation,
      request.epoch,
      request.device_id,
      &commit,
      &welcomes,
      checked.maybe_group_info(&request),
      maybe_strict.as_ref(),
      maybe_strict_change,
    )
    .await?;
  let new_epoch = match outcome {
    CommitOutcome::Accepted { new_epoch } => new_epoch,
    CommitOutcome::EpochConflict { current_epoch } => return Err(ApiError::EpochConflict { current_epoch }),
  };
  let response = publish_commit(
    state,
    conversation,
    &request,
    &checked,
    &commit,
    &welcomes,
    new_epoch,
  );
  if maybe_strict.is_some() {
    // The UI shows whether the channel is strict from the conversation.
    state.hub.publish(
      checked.members.iter().copied(),
      &GatewayEvent::ConversationUpdate {
        conversation_id: conversation,
      },
    );
  }
  Ok(response)
}

/// The group's epoch and what its members told the server about its strict roles (e2ee.md §4.6.2),
/// for a workspace owner or admin outside the group who signs the next roles change; with `after`,
/// the signed roles changes the members committed after that version, for a device that fell out
/// ("Falling out in a strict channel"). Members read it, and so do those who may post an admin's
/// proposal into the group (`manage_members`). A device that fell out asks to be added back with a
/// proposal, which only those two may post: its user is still a member, whether or not its device
/// has a group.
pub async fn strict_hint(
  state: &AppState,
  caller: &AuthenticatedUser,
  conversation: ConversationId,
  query: MlsStrictHintQuery,
) -> Result<MlsStrictHintResponse, ApiError> {
  let access = load_conversation(state, caller, conversation).await?;
  if access.view.conversation.kind != ConversationKind::Channel {
    return Err(ApiError::InvalidRequest("only a channel can be strict".into()));
  }
  if !access.is_member() {
    require(state, caller, Permission::ManageMembers, &access.target())?;
  }
  let epoch = state.database.current_epoch(conversation).await?;
  let (changes, has_more) = match query.maybe_after {
    Some(after) => strict_changes_page(state, conversation, after, query.maybe_after_commit).await?,
    None => (Vec::new(), false),
  };
  Ok(MlsStrictHintResponse {
    epoch,
    maybe_strict: access
      .view
      .conversation
      .maybe_strict
      .as_ref()
      .map(super::convert::strict_hint),
    changes,
    has_more,
  })
}

/// One page of the strict channel's chain after `after` (and `maybe_after_commit`), and whether
/// more follow.
async fn strict_changes_page(
  state: &AppState,
  conversation: ConversationId,
  after: u64,
  maybe_after_commit: Option<MlsMessageId>,
) -> Result<(Vec<StrictChainChange>, bool), ApiError> {
  let limit = i64::try_from(MAX_STRICT_CHANGES_PAGE).unwrap_or(i64::MAX);
  let mut rows = state
    .database
    .strict_changes_after(conversation, after, maybe_after_commit, limit)
    .await?;
  let has_more = rows.len() > MAX_STRICT_CHANGES_PAGE;
  rows.truncate(MAX_STRICT_CHANGES_PAGE);
  let changes = rows
    .into_iter()
    .map(|row| StrictChainChange {
      version: row.version,
      commit: row.commit,
      change: Base64Bytes::new(row.change),
    })
    .collect();
  Ok((changes, has_more))
}

/// A commit's strict hint as stored: a 32-byte hash and a version the database holds, and a signed
/// change of at most [`MAX_STRICT_CHANGE_BYTES`]. The server can't check them against the commit,
/// and doesn't need to: no decision of its reads them, and devices verify the chain themselves.
fn stored_hint(hint: &StrictChannelHint) -> Result<StrictHint, ApiError> {
  if hint.hash.len() != 32 || hint.version > MAX_STRICT_HINT_VERSION {
    return Err(ApiError::InvalidRequest("a malformed strict hint".into()));
  }
  if let Some(change) = &hint.maybe_change {
    if change.is_empty() {
      return Err(ApiError::InvalidRequest("an empty strict roles change".into()));
    }
    if change.len() > MAX_STRICT_CHANGE_BYTES {
      return Err(ApiError::PayloadTooLarge(format!(
        "a strict roles change exceeds {MAX_STRICT_CHANGE_BYTES} bytes"
      )));
    }
  }
  Ok(StrictHint {
    is_strict: hint.is_strict,
    version: hint.version,
    hash: hint.hash.as_slice().to_vec(),
  })
}

/// Continues a strict channel's group from the last good epoch (e2ee.md §4.6.2, "A commit that
/// is refused", D4): a channel admin's or workspace admin's commit for `request.epoch` replaces
/// what the queue holds from there, in one transaction with an audit row. Nothing about it is
/// signed or needs to be: the first commit per epoch has always been the server's word, and the
/// members judge this one like any other. A device already past that epoch ignores it.
pub async fn rewind(
  state: &AppState,
  caller: &AuthenticatedUser,
  conversation: ConversationId,
  request: PostMlsCommitRequest,
) -> Result<PostMlsCommitResponse, ApiError> {
  // The server can't tell a strict group from another: off, no group is rewound at all.
  if !state.settings.get().policy.strict_channels {
    return Err(ApiError::Forbidden(
      "strict channels are off on this server".into(),
    ));
  }
  let access = load_conversation(state, caller, conversation).await?;
  if !access.is_member() {
    return Err(ApiError::Forbidden("only members can commit".into()));
  }
  // Only a channel can be strict (e2ee.md §4.6.2): a DM, a meeting chat or the notes never.
  if access.view.conversation.kind != ConversationKind::Channel {
    return Err(ApiError::InvalidRequest(
      "only a channel's group is continued".into(),
    ));
  }
  require(state, caller, Permission::ManageChannelRoles, &access.target())?;
  let checked = check_commit(state, caller, conversation, &request).await?;
  let (commit, welcomes) = checked.messages(&request);
  let target = AuditTarget::new("conversation", conversation);
  let detail = serde_json::json!({
    "epoch": request.epoch,
    "device_id": request.device_id,
  })
  .to_string();
  let mut audit = super::audit::prepared(state, caller.user.id, "mls_group_rewound", &target)?;
  audit.detail = &detail;
  let outcome = state
    .database
    .rewind_mls(
      conversation,
      request.epoch,
      request.maybe_replaces,
      request.device_id,
      &commit,
      &welcomes,
      checked.maybe_group_info(&request),
      rewind_bounds(),
      &audit,
    )
    .await?;
  let new_epoch = match outcome {
    RewindOutcome::Accepted {
      new_epoch,
      dropped_from_epoch,
      dropped_entries,
    } => {
      tracing::warn!(
        conversation_id = %conversation,
        epoch = request.epoch,
        dropped_from_epoch,
        dropped_entries,
        "a strict channel's group was continued from an earlier epoch"
      );
      new_epoch
    },
    RewindOutcome::EpochConflict { current_epoch } => return Err(ApiError::EpochConflict { current_epoch }),
    RewindOutcome::TooFarBack { current_epoch } => {
      return Err(ApiError::InvalidRequest(format!(
        "a rewind goes back at most {MAX_REWIND_EPOCHS} epochs from epoch {current_epoch} and {MAX_REWIND_AGE_DAYS} days"
      )));
    },
  };
  Ok(publish_commit(
    state,
    conversation,
    &request,
    &checked,
    &commit,
    &welcomes,
    new_epoch,
  ))
}

/// How many epochs behind the group's a rewind may go (e2ee.md §4.6.2, D4). A refused commit stops
/// every honest device at once, so the last good epoch is a few behind at most: entries built on
/// the refused commit by the committer, or by what it let in. Anything further back would take
/// back real changes for devices that are offline, and lose their queue entries.
pub const MAX_REWIND_EPOCHS: u64 = 8;
/// How old the oldest dropped commit (the one of the epoch gone back to) may be: a stop waits
/// for an admin, but not past the time devices keep their queue position.
pub const MAX_REWIND_AGE_DAYS: i64 = 30;

/// The bounds of a rewind now: [`MAX_REWIND_EPOCHS`] and [`MAX_REWIND_AGE_DAYS`].
fn rewind_bounds() -> RewindBounds {
  let now_ms = i64::try_from(
    std::time::SystemTime::now()
      .duration_since(std::time::UNIX_EPOCH)
      .unwrap_or_default()
      .as_millis(),
  )
  .unwrap_or(i64::MAX);
  let cutoff_ms = now_ms.saturating_sub(MAX_REWIND_AGE_DAYS.saturating_mul(24 * 60 * 60 * 1000));
  RewindBounds {
    max_epochs: MAX_REWIND_EPOCHS,
    not_before: MlsMessageId::from_snowflake(Snowflake::cursor_before(cutoff_ms)),
  }
}

/// A commit request checked against the conversation's members, with the IDs its entries get.
struct CheckedCommit {
  members: HashSet<UserId>,
  owners: Vec<(DeviceId, UserId)>,
  commit_id: MlsMessageId,
  welcome_ids: Vec<MlsMessageId>,
  max_payload: usize,
}

/// Checks a commit request of a member (the caller's device, payload sizes, welcomes only to
/// devices of members, one each) and takes the IDs of its entries.
async fn check_commit(
  state: &AppState,
  caller: &AuthenticatedUser,
  conversation: ConversationId,
  request: &PostMlsCommitRequest,
) -> Result<CheckedCommit, ApiError> {
  ensure_own_device(state, caller, request.device_id).await?;
  check_payload(state, &request.commit)?;
  let limits = &state.settings.get().limits;
  if request.welcomes.len() > limits.max_welcomes_per_commit {
    return Err(ApiError::InvalidRequest("too many welcomes".into()));
  }
  for welcome in &request.welcomes {
    check_payload(state, &welcome.welcome)?;
  }
  let max_payload = limits.max_mls_payload_bytes;

  // Welcomes go to devices of members only, one per device.
  let members: HashSet<UserId> = state
    .database
    .conversation_member_ids(conversation)
    .await?
    .into_iter()
    .collect();
  let recipients: Vec<DeviceId> = request.welcomes.iter().map(|w| w.device_id).collect();
  if recipients.iter().collect::<HashSet<_>>().len() != recipients.len() {
    return Err(ApiError::InvalidRequest("duplicate welcome recipient".into()));
  }
  let owners = state.database.device_owners(&recipients).await?;
  if owners.len() != recipients.len() || owners.iter().any(|(_, owner)| !members.contains(owner)) {
    return Err(ApiError::InvalidRequest(
      "welcomes must address devices of members".into(),
    ));
  }

  let commit_id: MlsMessageId = state.next_id()?;
  let welcome_ids: Vec<MlsMessageId> = request
    .welcomes
    .iter()
    .map(|_| state.next_id())
    .collect::<Result<_, _>>()?;
  let checked = CheckedCommit {
    members,
    owners,
    commit_id,
    welcome_ids,
    max_payload,
  };
  if request.maybe_group_info.is_some() && checked.maybe_group_info(request).is_none() {
    tracing::debug!(conversation_id = %conversation, "commit stored without its group information");
  }
  Ok(checked)
}

impl CheckedCommit {
  /// The commit's and its welcomes' queue entries.
  fn messages<'a>(&self, request: &'a PostMlsCommitRequest) -> (NewMlsMessage<'a>, Vec<NewMlsMessage<'a>>) {
    let welcomes = request
      .welcomes
      .iter()
      .zip(&self.welcome_ids)
      .map(|(welcome, id)| NewMlsMessage {
        id: *id,
        kind: MlsMessageKind::Welcome,
        maybe_recipient: Some(welcome.device_id),
        payload: welcome.welcome.as_slice(),
      })
      .collect();
    let commit = NewMlsMessage {
      id: self.commit_id,
      kind: MlsMessageKind::Commit,
      maybe_recipient: None,
      payload: request.commit.as_slice(),
    };
    (commit, welcomes)
  }

  /// Group information too large to keep is dropped, never the commit: removals must go through.
  fn maybe_group_info<'a>(&self, request: &'a PostMlsCommitRequest) -> Option<&'a [u8]> {
    request
      .maybe_group_info
      .as_ref()
      .filter(|info| !info.is_empty() && info.len() <= self.max_payload)
      .map(Base64Bytes::as_slice)
  }
}

/// Tells the members about a stored commit and each welcome's device owner about their welcome.
fn publish_commit(
  state: &AppState,
  conversation: ConversationId,
  request: &PostMlsCommitRequest,
  checked: &CheckedCommit,
  commit: &NewMlsMessage<'_>,
  welcomes: &[NewMlsMessage<'_>],
  new_epoch: u64,
) -> PostMlsCommitResponse {
  super::scheduled_messages::note_epoch_moved(state, conversation);
  let commit_response = response(conversation, request.epoch, request.device_id, commit);
  state.hub.publish(
    checked.members.iter().copied(),
    &GatewayEvent::MlsMessage {
      message: commit_response.clone(),
    },
  );
  for (welcome, new) in request.welcomes.iter().zip(welcomes) {
    let message = response(conversation, new_epoch, request.device_id, new);
    if let Some((_, owner)) = checked
      .owners
      .iter()
      .find(|(device, _)| *device == welcome.device_id)
    {
      state.hub.publish([*owner], &GatewayEvent::MlsMessage { message });
    }
  }
  PostMlsCommitResponse {
    new_epoch,
    commit: commit_response,
  }
}

/// Stores a proposal or application message for the current epoch.
///
/// Members may send both. Proposals can also come from non-members who may manage the channel
/// (external proposals of admins, admin.md §2.2); member clients verify the signed action inside.
pub async fn post_message(
  state: &AppState,
  caller: &AuthenticatedUser,
  conversation: ConversationId,
  request: PostMlsMessageRequest,
) -> Result<MlsMessageResponse, ApiError> {
  let access = load_conversation_for_removal(state, caller, conversation).await?;
  match request.kind {
    MlsMessageKind::Application if !access.is_member() => {
      return Err(ApiError::Forbidden("only members can send group messages".into()));
    },
    // From outside it carries a signed change of the members, which the members' clients verify.
    MlsMessageKind::Proposal if !access.is_member() => {
      require_removal(state, caller, &access)?;
    },
    MlsMessageKind::Application | MlsMessageKind::Proposal => {},
    _ => {
      return Err(ApiError::InvalidRequest(
        "kind must be proposal or application".into(),
      ));
    },
  }
  ensure_own_device(state, caller, request.device_id).await?;
  check_payload(state, &request.payload)?;

  let message = NewMlsMessage {
    id: state.next_id()?,
    kind: request.kind.clone(),
    maybe_recipient: None,
    payload: request.payload.as_slice(),
  };
  match state
    .database
    .post_mls_message(conversation, request.epoch, request.device_id, &message)
    .await?
  {
    PostOutcome::Accepted => {},
    PostOutcome::EpochConflict { current_epoch } => return Err(ApiError::EpochConflict { current_epoch }),
  }
  let stored = response(conversation, request.epoch, request.device_id, &message);
  let members = state.database.conversation_member_ids(conversation).await?;
  state.hub.publish(
    members,
    &GatewayEvent::MlsMessage {
      message: stored.clone(),
    },
  );
  Ok(stored)
}

/// The group information for the current epoch, for a member's new device to join by external
/// commit. Members only; the server never looks inside.
pub async fn group_info(
  state: &AppState,
  caller: &AuthenticatedUser,
  conversation: ConversationId,
) -> Result<MlsGroupInfoResponse, ApiError> {
  let access = load_conversation(state, caller, conversation).await?;
  if !access.is_member() {
    return Err(ApiError::Forbidden(
      "only members can read the group information".into(),
    ));
  }
  match state.database.current_mls_group_info(conversation).await? {
    Some((epoch, group_info)) => Ok(MlsGroupInfoResponse {
      epoch,
      group_info: Base64Bytes::new(group_info),
    }),
    None => Err(ApiError::NotFound {
      code: ErrorCode::MlsGroupInfoNotFound,
      what: "MLS group information",
    }),
  }
}

/// A member publishes the group information for the current epoch.
pub async fn put_group_info(
  state: &AppState,
  caller: &AuthenticatedUser,
  conversation: ConversationId,
  request: PutMlsGroupInfoRequest,
) -> Result<(), ApiError> {
  let access = load_conversation(state, caller, conversation).await?;
  if !access.is_member() {
    return Err(ApiError::Forbidden(
      "only members can publish the group information".into(),
    ));
  }
  ensure_own_device(state, caller, request.device_id).await?;
  check_payload(state, &request.group_info)?;
  // A meeting chat's group is founded by the organizer's devices only (e2ee.md §4.6): at epoch 0
  // nobody else can occupy the slot the others join from.
  if request.epoch == 0 && access.view.conversation.kind == ConversationKind::Meeting {
    let maybe_meeting = state.database.get_meeting_by_conversation(conversation).await?;
    if maybe_meeting.is_none_or(|meeting| meeting.organizer != caller.user.id) {
      return Err(ApiError::Forbidden(
        "only the organizer's devices publish a meeting chat's first group information".into(),
      ));
    }
  } else if request.is_replacement {
    return Err(ApiError::Forbidden(
      "only a meeting chat's first group information is replaced".into(),
    ));
  }
  match state
    .database
    .put_mls_group_info(
      conversation,
      request.epoch,
      request.group_info.as_slice(),
      request.is_replacement,
    )
    .await?
  {
    PostOutcome::Accepted => Ok(()),
    PostOutcome::EpochConflict { current_epoch } => Err(ApiError::EpochConflict { current_epoch }),
  }
}

/// Backlog since the last entry the client processed, for catching up after a gap.
pub async fn list_messages(
  state: &AppState,
  caller: &AuthenticatedUser,
  conversation: ConversationId,
  query: ListMlsMessagesQuery,
) -> Result<ListMlsMessagesResponse, ApiError> {
  let access = load_conversation(state, caller, conversation).await?;
  let Some(membership) = &access.view.maybe_membership else {
    return Err(ApiError::Forbidden(
      "only members can read the group's messages".into(),
    ));
  };
  let limit = page_limit(state, query.maybe_limit);
  let rows = state
    .database
    .list_mls_messages(&MlsBacklogQuery {
      conversation,
      maybe_after: query.maybe_after,
      maybe_not_before: Some(membership.joined_floor),
      reader: caller.user.id,
      limit: i64::from(limit),
    })
    .await?;
  let current_epoch = state.database.current_epoch(conversation).await?;
  Ok(page(rows, limit, current_epoch))
}

/// Welcomes waiting for one of the caller's devices, across all conversations.
pub async fn list_welcomes(
  state: &AppState,
  caller: &AuthenticatedUser,
  device: DeviceId,
  query: ListMlsMessagesQuery,
) -> Result<ListMlsMessagesResponse, ApiError> {
  ensure_own_device(state, caller, device).await?;
  let limit = page_limit(state, query.maybe_limit);
  let rows = state
    .database
    .list_welcomes_for_device(device, query.maybe_after, i64::from(limit))
    .await?;
  Ok(page(rows, limit, 0))
}

fn page(mut rows: Vec<StoredMlsMessage>, limit: u32, current_epoch: u64) -> ListMlsMessagesResponse {
  let has_more = rows.len() > limit as usize;
  rows.truncate(limit as usize);
  ListMlsMessagesResponse {
    messages: rows.iter().map(stored_response).collect(),
    has_more,
    current_epoch,
  }
}

fn page_limit(state: &AppState, maybe_limit: Option<u32>) -> u32 {
  let limits = &state.settings.get().limits;
  maybe_limit
    .unwrap_or(limits.default_page_size)
    .clamp(1, limits.max_page_size)
}

async fn ensure_own_device(
  state: &AppState,
  caller: &AuthenticatedUser,
  device: DeviceId,
) -> Result<(), ApiError> {
  if state.database.is_active_device_of(caller.user.id, device).await? {
    Ok(())
  } else {
    Err(ApiError::device_not_found())
  }
}

fn check_payload(state: &AppState, payload: &Base64Bytes) -> Result<(), ApiError> {
  let max = state.settings.get().limits.max_mls_payload_bytes;
  if payload.is_empty() {
    return Err(ApiError::InvalidRequest("payload must not be empty".into()));
  }
  if payload.len() > max {
    return Err(ApiError::PayloadTooLarge(format!("payload exceeds {max} bytes")));
  }
  Ok(())
}

fn response(
  conversation: ConversationId,
  epoch: u64,
  sender: DeviceId,
  message: &NewMlsMessage<'_>,
) -> MlsMessageResponse {
  MlsMessageResponse {
    id: message.id,
    conversation_id: conversation,
    epoch,
    kind: message.kind.clone(),
    sender_device_id: sender,
    maybe_recipient_device_id: message.maybe_recipient,
    payload: Base64Bytes::new(message.payload.to_vec()),
  }
}

fn stored_response(message: &StoredMlsMessage) -> MlsMessageResponse {
  MlsMessageResponse {
    id: message.id,
    conversation_id: message.conversation_id,
    epoch: message.epoch,
    kind: message.kind.clone(),
    sender_device_id: message.sender_device_id,
    maybe_recipient_device_id: message.maybe_recipient_device_id,
    payload: Base64Bytes::new(message.payload.clone()),
  }
}
