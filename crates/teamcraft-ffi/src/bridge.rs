//! The JSON bridge to the chat backend: the same `ChatAction` / `ChatQuery` / `ChatSnapshot`
//! messages the desktop shell exchanges with its webview (teamcraft-client-api `remote`), so the
//! mobile apps reuse the core's chat logic instead of growing their own. The app mirrors the view
//! models as plain data classes.

use teamcraft_client_api::backend::ChatBackend;
use teamcraft_client_api::model::User;
use teamcraft_client_api::remote::{
  ChatAction, ChatQuery, ChatSnapshot, ContactKeys, MessageTail, MessageWindow, SecuritySnapshot,
};
use teamcraft_core::api::ServerApi as _;
use teamcraft_core::client::OrgRecoveryAttempt;
use teamcraft_core::records;
use teamcraft_core::store::StoreChanges;
use teamcraft_core::ui_backend::{FeedAnchor, FeedTail};
use teamcraft_crypto::identity::IdentityPublicKey;
use teamcraft_proto::{AvatarContentType, AvatarResponse, ConversationId, DeviceActivity, ErrorCode};

use crate::engine::{Api, Engine, feed_anchor, older_len, parse_id};
use crate::error::TeamCraftError;
use crate::reads::{Reads, Slice};
use crate::types::{AccountState, OrgRecoveryStart};

/// The [`ChatSnapshot`] as the apps read it. Its `users` are the people to offer in lists, pickers
/// and mentions; `former_users` are the deactivated and deleted accounts, offered nowhere but still
/// naming their old messages. The apps show a deleted one as their own "Deleted user", as desktop
/// and web do (issue #751).
#[derive(serde::Serialize)]
struct AppSnapshot {
  #[serde(flatten)]
  snapshot: ChatSnapshot,
  former_users: Vec<User>,
}

impl Reads {
  /// The snapshot as JSON, a slice at a time while it reads every entry ([`Reads::snapshot_slice`]).
  pub(crate) fn snapshot_json(&mut self) -> Slice<String> {
    self.snapshot_slice(|reads| {
      let security = reads.security_snapshot()?;
      let account = reads.account_mut()?;
      let (backend, snapshots) = account.parts();
      // The changes are the slice's: `snapshot_slice` took them.
      let snapshot = snapshots.snapshot(backend, StoreChanges::default(), || Some(security));
      // From the people the snapshot holds: no read of every person's record per call.
      let former_users = snapshot
        .users
        .iter()
        .filter(|user| user.is_deactivated)
        .cloned()
        .collect();
      to_json(&AppSnapshot {
        snapshot,
        former_users,
      })
    })
  }

  pub(crate) fn window_json(
    &self,
    conversation_id: &str,
    start: u32,
    len: u32,
  ) -> Result<String, TeamCraftError> {
    let conversation = parse_id(conversation_id)?;
    // The next catch-up starts with the conversation the user opened (issue #972).
    self.focus(conversation);
    let window = MessageWindow::read(
      self.backend()?,
      conversation,
      usize::try_from(start).unwrap_or(usize::MAX),
      usize::try_from(len).unwrap_or(usize::MAX),
    );
    to_json(&window)
  }

  pub(crate) fn tail_json(
    &self,
    conversation_id: &str,
    maybe_oldest_id: Option<&str>,
    oldest_sent_at_ms: i64,
    older: u32,
  ) -> Result<String, TeamCraftError> {
    let conversation = parse_id(conversation_id)?;
    self.focus(conversation);
    self.tail_of(
      conversation,
      feed_anchor(maybe_oldest_id, oldest_sent_at_ms)?,
      older_len(older),
    )
  }

  /// The newest `len` messages, read ahead for a conversation the user may open next: unlike
  /// [`Self::tail_json`] it leaves the catch-up focus where the user is.
  pub(crate) fn tail_ahead_json(&self, conversation_id: &str, len: u32) -> Result<String, TeamCraftError> {
    self.tail_of(parse_id(conversation_id)?, None, older_len(len))
  }

  /// The rows of a windowed feed between two anchors (issue #2618), as JSON (`MessageTail`).
  pub(crate) fn span_json(
    &self,
    conversation_id: &str,
    span: &crate::types::FeedWindowSpan,
  ) -> Result<String, TeamCraftError> {
    let conversation = parse_id(conversation_id)?;
    self.focus(conversation);
    let span = span.to_core()?;
    let tail = self.backend()?.feed_window(conversation, span);
    self.tail_json_of(conversation, tail)
  }

  /// The feed of a conversation opened at a message (a search hit, a link, a notification, the
  /// activity list): `older` rows before it and `newer` after it, however far back it is (issue
  /// #2618). `None` when the message is no row of the feed (a thread reply, deleted, not on this
  /// device).
  pub(crate) fn window_at_json(
    &self,
    conversation_id: &str,
    message_id: &str,
    older: u32,
    newer: u32,
  ) -> Result<Option<String>, TeamCraftError> {
    let conversation = parse_id(conversation_id)?;
    let message = parse_id(message_id)?;
    self.focus(conversation);
    self
      .backend()?
      .feed_window_at(conversation, message, older_len(older), older_len(newer))
      .map(|tail| self.tail_json_of(conversation, tail))
      .transpose()
  }

  fn tail_of(
    &self,
    conversation: ConversationId,
    maybe_anchor: Option<FeedAnchor>,
    older: usize,
  ) -> Result<String, TeamCraftError> {
    let tail = self.backend()?.feed_tail(conversation, maybe_anchor, older);
    self.tail_json_of(conversation, tail)
  }

  fn tail_json_of(&self, conversation: ConversationId, tail: FeedTail) -> Result<String, TeamCraftError> {
    let backend = self.backend()?;
    let gaps = tail.gaps_among(backend.history_gaps(conversation));
    let author_ids = tail.messages.iter().map(|message| message.author).collect();
    let (me, authors) = backend.me_and_known_users(&author_ids);
    to_json(&MessageTail {
      conversation,
      messages: tail.messages,
      has_older: tail.has_older,
      has_newer: tail.has_newer,
      total: tail.total,
      undecrypted: backend.undecrypted_count(conversation),
      gaps,
      maybe_me: Some(me),
      authors,
    })
  }

  pub(crate) fn query_json(&self, query: &str) -> Result<String, TeamCraftError> {
    let started = std::time::Instant::now();
    let started_at_ms = crate::perf_jobs::now_ms();
    let kind = query_kind(query);
    // Tracing (docs/tracing.md): the layer keeps the name only when the kind is a code name.
    let span = tracing::trace_span!("db.query", name = tracing::field::Empty);
    if !span.is_disabled() {
      span.record("name", format!("query_{kind}").as_str());
    }
    let _entered = span.enter();
    let parsed: ChatQuery = from_json(query)?;
    let answer = to_json(&parsed.answer(self.backend()?));
    crate::perf_jobs::query_ran(&kind, started_at_ms, started.elapsed());
    crate::logging::slow_query(kind, started.elapsed());
    answer
  }

  /// An action that only needs the backend ([`needs_client`]): its local half.
  pub(crate) fn apply_action(&self, action: ChatAction) -> Result<(), TeamCraftError> {
    let backend = self.backend()?;
    if let Some(refused) = legal_hold_refusal(backend, &action) {
      return Err(refused);
    }
    match action.apply_to(backend) {
      Some(unhandled) => Err(TeamCraftError::InvalidInput(format!(
        "unsupported action: {unhandled:?}"
      ))),
      None => Ok(()),
    }
  }

  /// The notetaker in the call of `conversation_id` with `participants` (the others), as desktop
  /// and web show it (`teamcraft_client_api::notetaker`). The mobile apps can move every call, so
  /// the notetaker can be brought into any call where the policy lets the user ask it in (added
  /// where the user can, `Engine::add_notetaker`, moved there otherwise).
  pub(crate) fn notetaker_in_call(
    &self,
    conversation_id: &str,
    participants: &[String],
  ) -> Result<Option<crate::NotetakerCallInfo>, TeamCraftError> {
    let conversation = parse_id(conversation_id)?;
    let participants = participants
      .iter()
      .map(|id| parse_id(id))
      .collect::<Result<Vec<_>, _>>()?;
    let backend = self.backend()?;
    let Some(policy) = backend.notetaker_policy() else {
      return Ok(None);
    };
    let me = backend.me();
    let member_ids = backend
      .conversation(conversation)
      .map(|found| found.member_ids)
      .unwrap_or_default();
    Ok(
      teamcraft_client_api::notetaker::notetaker_in_call(
        &policy,
        !me.is_guest && !me.is_bot,
        backend.can_manage_integration_sources(),
        &member_ids,
        &participants,
        true,
      )
      .map(Into::into),
    )
  }

  pub(crate) fn security_snapshot(&self) -> Result<SecuritySnapshot, TeamCraftError> {
    let my_fingerprint = self.identity_fingerprint()?;
    let fingerprint = |key: [u8; 32]| IdentityPublicKey::from_bytes(key).fingerprint().to_string();
    let contacts = records::pinned_identities(&self.store)?
      .into_iter()
      .map(|(user, pinned)| ContactKeys {
        user,
        fingerprint: fingerprint(pinned.public_key),
        maybe_new_fingerprint: pinned.maybe_changed_to.map(fingerprint),
        is_attested: pinned.is_attested,
      })
      .collect();
    Ok(SecuritySnapshot {
      my_fingerprint,
      contacts,
      maybe_push_content: Some(teamcraft_core::push_preview::push_content_mode(&self.store)),
      maybe_owners: {
        let settings = teamcraft_core::ClientSettings::default();
        teamcraft_core::workspace::owner_roster_status(
          &self.store,
          settings.workspace_max_age,
          settings.workspace_expiry_warning,
        )
      },
      maybe_presence_policy: teamcraft_core::workspace::presence_policy(&self.store),
      maybe_screen_share_policy: teamcraft_core::workspace::screen_share_policy(&self.store),
      maybe_voice_message_policy: teamcraft_core::workspace::voice_message_policy(&self.store),
      maybe_call_recording_policy: teamcraft_core::workspace::call_recording_policy(&self.store),
      legal_holds: teamcraft_core::workspace::legal_holds(&self.store),
      maybe_reset_code: teamcraft_core::client::identity_reset_overview(&self.store)?.maybe_own_code,
      maybe_notetaker: teamcraft_core::notetaker::notetaker_policy(&self.store),
      // The Android screen doesn't name them yet.
      bug_report_recipients: Vec::new(),
      maybe_backup: teamcraft_core::ui_snapshot::key_backup_state(&self.store).unwrap_or_else(|error| {
        // The app then shows the backup as unknown; the rest of the snapshot still counts.
        tracing::warn!(%error, "the key backup state is unreadable");
        None
      }),
    })
  }
}

/// The refusal of a deletion the verified policy forbids (data-export.md §4.2): a held channel, or
/// a space with a held channel, can't be deleted until an owner releases the hold. The server
/// refuses it too (`legal_hold`); this tells the user at once, where the core's queued commands
/// have no way to answer. `None` for every other action, and for a hold this device hasn't
/// verified yet (the server decides then).
fn legal_hold_refusal(backend: &impl ChatBackend, action: &ChatAction) -> Option<TeamCraftError> {
  deletion_refused_by_hold(
    action,
    |conversation| backend.legal_hold(conversation).is_some(),
    |space| {
      backend
        .space_deletion_preview(space)
        .map(|preview| {
          preview
            .channels
            .into_iter()
            .map(|channel| channel.conversation)
            .collect()
        })
        .unwrap_or_default()
    },
  )
}

/// [`legal_hold_refusal`] for a policy that says whether a conversation `is_held` and a space's
/// channels.
fn deletion_refused_by_hold(
  action: &ChatAction,
  is_held: impl Fn(ConversationId) -> bool,
  channels_of: impl Fn(teamcraft_proto::SpaceId) -> Vec<ConversationId>,
) -> Option<TeamCraftError> {
  let is_refused = match action {
    ChatAction::DeleteChannel { conversation } => is_held(*conversation),
    ChatAction::DeleteSpace { space } => channels_of(*space).into_iter().any(is_held),
    _ => false,
  };
  is_refused.then(|| TeamCraftError::LegalHold("the conversation is under legal hold".into()))
}

/// Whether an action takes the client (encryption groups, keys) or the engine, and so runs there;
/// the others run on the backend ([`Reads::apply_action`]).
pub(crate) fn needs_client(action: &ChatAction) -> bool {
  matches!(
    action,
    ChatAction::ChangePassphrase { .. }
      | ChatAction::AcceptKeyChange { .. }
      | ChatAction::SetActivity { .. }
      | ChatAction::SetAttention { .. }
      | ChatAction::PublishPolicy { .. }
      | ChatAction::PublishRoster { .. }
      | ChatAction::ForgetProviderAccount { .. }
      | ChatAction::AdminJoinChannel { .. }
      | ChatAction::AdminRemoveFromAllChats { .. }
      | ChatAction::AdminDeleteUser { .. }
      | ChatAction::AdminRemoveGroupLeftover { .. }
      | ChatAction::OrgRecovery { .. }
      | ChatAction::IdentityReset { .. }
      | ChatAction::ScheduleMessage { .. }
      | ChatAction::UpdateScheduled { .. }
      | ChatAction::CancelScheduled { .. }
      | ChatAction::SendScheduledNow { .. }
      | ChatAction::SendBugReport { .. }
  )
}

impl Engine {
  /// Runs an action that [`needs_client`]; admin actions stay on desktop and web.
  pub(crate) async fn act(&mut self, action: ChatAction) -> Result<(), TeamCraftError> {
    match action {
      ChatAction::ScheduleMessage { message, due_at } => {
        self
          .with_client(|client| Box::pin(async move { client.schedule_now_for(message, due_at).await }))
          .await
      },
      ChatAction::UpdateScheduled { id, body, due_at } => {
        self
          .with_client(|client| Box::pin(async move { client.change_scheduled(id, body, due_at).await }))
          .await
      },
      ChatAction::CancelScheduled { id } => {
        self
          .with_client(|client| Box::pin(async move { client.drop_scheduled(id).await }))
          .await
      },
      ChatAction::SendBugReport { report } => {
        self
          .with_client(|client| Box::pin(async move { client.queue_bug_report(report).await }))
          .await
      },
      ChatAction::SendScheduledNow { id } => {
        self
          .with_client(|client| Box::pin(async move { client.release_scheduled(id).await }))
          .await
      },
      ChatAction::ChangePassphrase { passphrase } => {
        let passphrase = teamcraft_crypto::secret::SecretBytes::new(passphrase.into_bytes());
        self
          .with_client(|client| {
            Box::pin(async move {
              client
                .upload_key_bag_with(&passphrase, teamcraft_crypto::backup::Argon2Settings::default())
                .await
            })
          })
          .await
      },
      ChatAction::AcceptKeyChange { user } => {
        self
          .with_client(|client| Box::pin(async move { client.accept_identity_change(user) }))
          .await
      },
      // Unthrottled; the apps report through `TeamCraft::report_activity`, which repeats input at
      // most every 30 s.
      ChatAction::SetActivity { is_idle } => {
        self.report_activity(if is_idle {
          DeviceActivity::Idle
        } else {
          DeviceActivity::Active
        });
        Ok(())
      },
      // Attention holds phone pushes back while a desktop or web session is looked at; a phone
      // reports none.
      ChatAction::SetAttention { .. } => Ok(()),
      ChatAction::PublishPolicy { .. }
      | ChatAction::PublishRoster { .. }
      | ChatAction::ForgetProviderAccount { .. }
      | ChatAction::AdminJoinChannel { .. }
      | ChatAction::AdminRemoveFromAllChats { .. }
      | ChatAction::AdminDeleteUser { .. }
      | ChatAction::AdminRemoveGroupLeftover { .. }
      | ChatAction::OrgRecovery { .. }
      | ChatAction::IdentityReset { .. } => Err(TeamCraftError::InvalidInput(
        "workspace administration is on desktop and web".into(),
      )),
      other => Err(TeamCraftError::InvalidInput(format!(
        "unsupported action: {other:?}"
      ))),
    }
  }

  /// An authenticated call of a plain server endpoint (notification settings, meetings).
  pub(crate) async fn api_request(
    &self,
    method: &str,
    path: &str,
    maybe_body: Option<String>,
  ) -> Result<String, TeamCraftError> {
    Ok(
      self
        .api()
        .raw_request(method, path, maybe_body)
        .await
        .map_err(teamcraft_core::CoreError::from)?,
    )
  }

  /// An integration source's picture, from the local store.
  pub(crate) fn integration_source_picture(
    &self,
    conversation: &str,
    sha256: &str,
  ) -> Result<Option<Vec<u8>>, TeamCraftError> {
    let conversation: teamcraft_proto::ConversationId = parse_id(conversation)?;
    let Ok(sha256) = teamcraft_proto::SourcePictureHash::from_hex(sha256) else {
      return Ok(None);
    };
    Ok(teamcraft_core::integration_sources::source_picture(
      &self.store,
      conversation,
      sha256,
    )?)
  }

  /// New device without the passphrase: asks the organization's admins to recover the account.
  /// Returns the code the user reads to an admin. A request this device made before is withdrawn.
  pub(crate) async fn start_org_recovery(&mut self) -> Result<OrgRecoveryStart, TeamCraftError> {
    let api = self.api();
    if let Some(previous) = self.maybe_recovery.take() {
      // Best effort: an open request whose key is gone can only expire.
      if let Err(error) = OrgRecoveryAttempt::cancel(&api, previous.request_id()).await {
        tracing::info!(%error, "could not withdraw the previous recovery request");
      }
    }
    // Switched off for this person, not set up or nothing to recover: say so plainly.
    let attempt = match OrgRecoveryAttempt::start(&api).await? {
      teamcraft_core::client::OrgRecoveryStart::Started(attempt) => attempt,
      teamcraft_core::client::OrgRecoveryStart::Unavailable => {
        return Err(TeamCraftError::OrgRecoveryUnavailable);
      },
    };
    let start = OrgRecoveryStart {
      request_id: attempt.request_id().to_string(),
      verification_code: attempt.verification_code(),
    };
    self.maybe_recovery = Some(attempt);
    Ok(start)
  }

  /// Once the admins answered: opens the backup key, enrolls this device and switches the account
  /// to a new backup key wrapped with the key of a new recovery kit (`recovery_key`, e2ee.md
  /// §6.5). Fails with `RecoveryPending` before that.
  pub(crate) async fn finish_org_recovery(
    &mut self,
    device_name: String,
    recovery_key: teamcraft_crypto::recovery_key::RecoveryKey,
  ) -> Result<AccountState, TeamCraftError> {
    let attempt = self
      .maybe_recovery
      .as_ref()
      .ok_or(TeamCraftError::NoLinkInProgress)?;
    let new_secret = teamcraft_core::NewBackupSecret::RecoveryKey(recovery_key);
    let secret = match attempt.enrollment_secret(&self.api(), new_secret).await {
      Ok(Some(secret)) => secret,
      Ok(None) | Err(teamcraft_core::CoreError::Api(_)) => return Err(TeamCraftError::RecoveryPending),
      Err(other) => return Err(other.into()),
    };
    let options = teamcraft_core::EnrollmentOptions {
      device_name,
      secret,
      argon2: teamcraft_crypto::backup::Argon2Settings::default(),
      maybe_attestation: None,
    };
    let state = self.complete_enrollment(options).await?;
    self.maybe_recovery = None;
    Ok(state)
  }
}

pub(crate) fn to_json(value: &impl serde::Serialize) -> Result<String, TeamCraftError> {
  serde_json::to_string(value).map_err(|error| TeamCraftError::Core(error.to_string()))
}

pub(crate) fn from_json<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, TeamCraftError> {
  serde_json::from_str(text).map_err(|error| TeamCraftError::InvalidInput(error.to_string()))
}

/// Which kind of query `json` is, for a log line (never its content: a search's text, a name).
fn query_kind(json: &str) -> String {
  #[derive(serde::Deserialize)]
  struct Kind {
    kind: String,
  }
  serde_json::from_str::<Kind>(json).map_or_else(|_| "unknown".to_owned(), |kind| kind.kind)
}

/// The profile picture of `user` as image bytes (JPEG, PNG or WebP); `None` if the person has
/// none. The API names a presigned URL (profile pictures are not secret from members) and the
/// download is capped at `max_bytes`, so a hostile answer can't make the phone buffer a huge body.
/// Runs on the HTTP runtime, beside the engine: two round trips that held up every job behind them
/// at the app's start, when the screens ask for many pictures at once.
pub(crate) async fn avatar_picture(
  api: &Api,
  user: &str,
  max_bytes: u64,
) -> Result<Option<Vec<u8>>, TeamCraftError> {
  let user: teamcraft_proto::UserId = parse_id(user)?;
  let answer = match api
    .raw_request("GET", &format!("/users/{user}/avatar"), None)
    .await
  {
    Ok(answer) => answer,
    Err(error) if error.error_code() == Some(&ErrorCode::AvatarNotFound) => return Ok(None),
    Err(error) => return Err(teamcraft_core::CoreError::from(error).into()),
  };
  // Plain http only for a development server on this computer, which is plain http itself.
  let (url, size_bytes) = avatar_location(&answer, api.base_url().starts_with("http://"))?;
  let picture = api
    .get_blob_capped(&url, size_bytes.min(max_bytes))
    .await
    .map_err(teamcraft_core::CoreError::from)?;
  Ok(Some(picture))
}

/// Makes `png` (already cropped) the signed-in person's own picture (`PUT /me/avatar`); the server
/// checks and re-encodes it. Answers the profile JSON. Runs on the HTTP runtime, like
/// [`avatar_picture`].
pub(crate) async fn set_own_avatar(api: &Api, png: Vec<u8>) -> Result<String, TeamCraftError> {
  api
    .put_bytes("/me/avatar", "image/png", png)
    .await
    .map_err(|error| teamcraft_core::CoreError::from(error).into())
}

/// The picture of a space as PNG bytes (`GET /spaces/{id}/image`, at most `max_bytes`); `None`
/// when the space has none (any more). The app caches by the version the space list names, so
/// it asks only for a version it doesn't hold. Runs on the HTTP runtime, like [`avatar_picture`].
pub(crate) async fn space_picture(
  api: &Api,
  space: &str,
  max_bytes: u64,
) -> Result<Option<Vec<u8>>, TeamCraftError> {
  let space: teamcraft_proto::SpaceId = parse_id(space)?;
  match api
    .get_bytes_capped(&format!("/spaces/{space}/image"), max_bytes)
    .await
  {
    Ok(picture) => Ok(Some(picture)),
    Err(error) if error.error_code() == Some(&ErrorCode::SpaceImageNotFound) => Ok(None),
    Err(error) => Err(teamcraft_core::CoreError::from(error).into()),
  }
}

/// The picture of a channel as image bytes (`GET /conversations/{id}/image`, at most
/// `max_bytes`); `None` when the channel has none (any more). Like [`space_picture`], the app
/// caches by the version the conversation names (`ConversationItem.maybe_image_version`).
pub(crate) async fn channel_picture(
  api: &Api,
  conversation: &str,
  max_bytes: u64,
) -> Result<Option<Vec<u8>>, TeamCraftError> {
  let conversation: teamcraft_proto::ConversationId = parse_id(conversation)?;
  match api
    .get_bytes_capped(&format!("/conversations/{conversation}/image"), max_bytes)
    .await
  {
    Ok(picture) => Ok(Some(picture)),
    Err(error) if error.error_code() == Some(&ErrorCode::ChannelImageNotFound) => Ok(None),
    Err(error) => Err(teamcraft_core::CoreError::from(error).into()),
  }
}

/// The download URL and size of `GET /users/{id}/avatar`'s answer; refuses a type that is not a
/// picture and a URL that is not `https` (`http` only if `is_plain_http_allowed`).
fn avatar_location(answer: &str, is_plain_http_allowed: bool) -> Result<(String, u64), TeamCraftError> {
  let location: AvatarResponse =
    serde_json::from_str(answer).map_err(|error| TeamCraftError::Core(error.to_string()))?;
  if let AvatarContentType::Unknown(other) = &location.content_type {
    return Err(TeamCraftError::Core(format!("{other:?} is not a picture type")));
  }
  let is_secure = location.download_url.starts_with("https://");
  if !is_secure && !(is_plain_http_allowed && location.download_url.starts_with("http://")) {
    return Err(TeamCraftError::Core(
      "the picture is not at a secure web address".into(),
    ));
  }
  Ok((location.download_url, location.size_bytes))
}

#[cfg(test)]
mod snapshot_tests {
  use teamcraft_client_api::model::id_from_raw;
  use teamcraft_core::clock::ManualClock;
  use teamcraft_core::store::{MemoryStore, Table};
  use teamcraft_proto::{UserKind, UserSummary};

  use super::*;

  #[test]
  fn deactivated_and_deleted_accounts_only_name_their_old_messages() {
    let store = MemoryStore::new();
    for summary in [
      summary(1, "Alex Example", false, false),
      summary(2, "Sam Doe", false, false),
      summary(3, "Former Colleague", true, false),
      summary(4, "Deleted user", true, true),
    ] {
      records::put_json(&store, Table::Users, &summary.id.to_string(), &summary).unwrap();
    }
    let backend = teamcraft_core::ui_backend::CoreChatBackend::new(
      store,
      id_from_raw(1),
      Box::new(ManualClock::default()),
    );

    let json = serde_json::to_value(AppSnapshot {
      snapshot: ChatSnapshot::read(&backend, SecuritySnapshot::default()),
      former_users: backend.former_users(),
    })
    .unwrap();

    assert_eq!(
      json["me"]["id"], "1",
      "the snapshot's own fields stay at the top level"
    );
    assert_eq!(ids(&json["users"]), ["1", "2"]);
    assert_eq!(ids(&json["former_users"]), ["3", "4"]);
    assert_eq!(json["former_users"][0]["is_deactivated"], true);
    assert!(json["former_users"][0].get("is_deleted").is_none());
    assert_eq!(json["former_users"][1]["is_deleted"], true);
  }

  fn summary(id: u64, display_name: &str, is_deactivated: bool, is_deleted: bool) -> UserSummary {
    UserSummary {
      id: id_from_raw(id),
      maybe_username: (!is_deleted).then(|| display_name.to_lowercase().replace(' ', ".")),
      display_name: display_name.into(),
      kind: UserKind::Member,
      maybe_email: None,
      maybe_organization: None,
      maybe_has_devices: None,
      is_awaiting_first_sign_in: false,
      is_deactivated,
      is_deleted,
    }
  }

  fn ids(users: &serde_json::Value) -> Vec<&str> {
    users
      .as_array()
      .into_iter()
      .flatten()
      .filter_map(|user| user["id"].as_str())
      .collect()
  }
}

#[cfg(test)]
mod window_at_tests {
  use rand_core::OsRng;
  use teamcraft_client_api::model::id_from_raw;
  use teamcraft_core::clock::ManualClock;
  use teamcraft_core::store::{
    LocalStore, MemoryStore, MessageContent, SealedSqliteStore, StaticKeySource, StoredMessage,
  };
  use teamcraft_core::ui_backend::CoreChatBackend;
  use teamcraft_crypto::secret::SymmetricKey;
  use teamcraft_proto::{ClientMessageId, MessageId};

  const CONVERSATION: u64 = 42;
  const ROWS: u64 = 300;
  const OLDER: usize = 10;

  /// A search hit or link to a message far older than the feed's first page (issue #2618): a page
  /// on each side of it, not the rows from the newest down to it, in both kinds of store.
  #[test]
  fn reaches_a_message_older_than_the_first_page() {
    let key = StaticKeySource::new(SymmetricKey::generate(&mut OsRng));
    reaches_in(MemoryStore::new());
    reaches_in(SealedSqliteStore::open_in_memory(&key).unwrap());
  }

  /// A thread reply and a message this device doesn't hold are no feed row: nothing to open at.
  #[test]
  fn a_message_that_is_no_row_reaches_nothing() {
    let mut reply = message(ROWS + 1);
    reply.maybe_thread_id = Some(id_from_raw(row_id(5)));
    let backend = seeded(MemoryStore::new(), &[reply]);
    let conversation = id_from_raw(CONVERSATION);

    let at = |message: u64| backend.feed_window_at(conversation, id_from_raw(message), OLDER, OLDER);
    assert!(at(row_id(ROWS + 1)).is_none());
    assert!(at(777_777).is_none());
  }

  fn reaches_in<S: LocalStore>(store: S) {
    let backend = seeded(store, &[]);
    let conversation = id_from_raw(CONVERSATION);
    for (target, start, end) in [
      (20, 10, 31),
      (3, 0, 14),
      (ROWS - 1, ROWS as usize - 1 - OLDER, ROWS as usize),
    ] {
      let window = backend
        .feed_window_at(conversation, id_from_raw(row_id(target)), OLDER, OLDER)
        .unwrap();
      let ids: Vec<MessageId> = window.messages.iter().map(|message| message.id).collect();
      assert_eq!(window.start, start, "message {target}");
      assert_eq!(window.start + ids.len(), end, "message {target}");
      assert!(ids.contains(&id_from_raw(row_id(target))), "message {target}");
      assert_eq!(window.has_older, start > 0);
      assert_eq!(window.has_newer, end < ROWS as usize, "message {target}");
      assert_eq!(window.total, ROWS as usize);
    }
  }

  fn seeded<S: LocalStore>(store: S, more: &[StoredMessage]) -> CoreChatBackend<S> {
    for stored in (0..ROWS).map(message).chain(more.iter().cloned()) {
      store.upsert_message(&stored).unwrap();
    }
    CoreChatBackend::new(store, id_from_raw(1), Box::new(ManualClock::default()))
  }

  fn message(n: u64) -> StoredMessage {
    let mut client_message_id = [0u8; 16];
    client_message_id[..8].copy_from_slice(&n.to_be_bytes());
    StoredMessage {
      conversation_id: id_from_raw(CONVERSATION),
      client_message_id: ClientMessageId::from_bytes(client_message_id),
      maybe_server_id: Some(id_from_raw(row_id(n))),
      sender_user_id: id_from_raw(5),
      maybe_thread_id: None,
      sent_at_ms: 1_700_000_000_000 + i64::try_from(n).unwrap(),
      content: MessageContent::text("a message", Vec::new()),
      is_edited: false,
      edits: Vec::new(),
      maybe_edit_id: None,
      is_pinned: false,
      maybe_verified_commit: None,
      maybe_server_change: None,
      maybe_unreadable: None,
    }
  }

  fn row_id(n: u64) -> u64 {
    1_000 + n
  }
}

#[cfg(test)]
mod avatar_tests {
  use super::*;

  const ANSWER: &str = r#"{"download_url":"https://files.example.com/a?sig=1","content_type":"image/jpeg","size_bytes":1234,"expires_at":0}"#;

  #[test]
  fn reads_the_location_of_a_picture() {
    let (url, size) = avatar_location(ANSWER, false).unwrap();
    assert_eq!(url, "https://files.example.com/a?sig=1");
    assert_eq!(size, 1234);
  }

  #[test]
  fn refuses_other_content_types() {
    let answer = ANSWER.replace("image/jpeg", "text/html");
    assert!(avatar_location(&answer, false).is_err());
  }

  #[test]
  fn refuses_other_schemes() {
    let answer = ANSWER.replace("https://files.example.com/a?sig=1", "file:///etc/passwd");
    assert!(avatar_location(&answer, false).is_err());
  }

  #[test]
  fn plain_http_only_where_the_server_is_plain_http() {
    let answer = ANSWER.replace("https://", "http://");
    assert!(avatar_location(&answer, false).is_err());
    assert!(avatar_location(&answer, true).is_ok());
  }

  #[test]
  fn refuses_garbage() {
    assert!(avatar_location("<html>login</html>", false).is_err());
  }
}

#[cfg(test)]
mod legal_hold_tests {
  use teamcraft_client_api::model::id_from_raw;

  use super::*;

  fn held(conversation: ConversationId) -> bool {
    conversation == id_from_raw(7)
  }

  fn channels(_: teamcraft_proto::SpaceId) -> Vec<ConversationId> {
    vec![id_from_raw(3), id_from_raw(7)]
  }

  #[test]
  fn a_held_channel_is_not_deleted() {
    let delete = |raw| ChatAction::DeleteChannel {
      conversation: id_from_raw(raw),
    };
    assert!(matches!(
      deletion_refused_by_hold(&delete(7), held, channels),
      Some(TeamCraftError::LegalHold(_))
    ));
    assert!(deletion_refused_by_hold(&delete(3), held, channels).is_none());
  }

  #[test]
  fn a_space_with_a_held_channel_is_not_deleted() {
    let delete = ChatAction::DeleteSpace {
      space: id_from_raw(1),
    };
    assert!(matches!(
      deletion_refused_by_hold(&delete, held, channels),
      Some(TeamCraftError::LegalHold(_))
    ));
    assert!(deletion_refused_by_hold(&delete, |_| false, channels).is_none());
    // No preview yet: nothing to check, the server decides.
    assert!(deletion_refused_by_hold(&delete, held, |_| Vec::new()).is_none());
  }

  /// The apps decode this shape (`SecuritySnapshot.legalHolds` in Wire.kt, `LegalHoldSnapshot` in
  /// LegalHold.swift): the snapshot's security part carries the verified holds.
  #[test]
  fn the_snapshot_carries_the_holds_the_apps_read() {
    let security = SecuritySnapshot {
      legal_holds: vec![teamcraft_proto::LegalHold {
        conversation_id: id_from_raw(5),
        reference: "Case 2026-14".into(),
        placed_at: teamcraft_proto::UnixMillis(1_700_000_000_000),
      }],
      ..SecuritySnapshot::default()
    };
    let json = serde_json::to_value(&security).unwrap();
    assert_eq!(
      json["legal_holds"],
      serde_json::json!([{
        "conversation_id": "5",
        "reference": "Case 2026-14",
        "placed_at": 1_700_000_000_000_i64,
      }])
    );
    let none = serde_json::to_value(SecuritySnapshot::default()).unwrap();
    assert!(none.get("legal_holds").is_none(), "absent without holds");
  }

  /// `SecuritySnapshot.maybeResetCode` in Wire.kt, `OwnRosterSnapshot.Security` in Wire.swift.
  #[test]
  fn the_snapshot_carries_the_reset_code_the_apps_show() {
    let security = SecuritySnapshot {
      maybe_reset_code: Some("0123-4567".into()),
      ..SecuritySnapshot::default()
    };
    let json = serde_json::to_value(&security).unwrap();
    assert_eq!(json["reset_code"], "0123-4567");
    let none = serde_json::to_value(SecuritySnapshot::default()).unwrap();
    assert!(none.get("reset_code").is_none());
  }

  #[test]
  fn other_actions_are_never_refused() {
    let leave = ChatAction::LeaveChannel {
      conversation: id_from_raw(7),
      deletes_if_last: true,
    };
    assert!(deletion_refused_by_hold(&leave, held, channels).is_none());
  }
}
