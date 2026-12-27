//! Which parts of the browser's core run in split modules of their own (`areas.rs`, #1413, #2412).
//!
//! `web_core` runs what every page's core needs. What only a member's places of the app ask for
//! (the workspace dialogs, the settings, the console, share links, the calendars) goes through here
//! to the module that has its engine code, which loads with the first request. Those modules hold no
//! view: the desktop app's page opens the places without them, as its core runs in the shell. The
//! guest build (#2571) has none of them and refuses what they would run.

use teamcraft_client_api::remote::{ChatAction, ChatAnswer, ChatQuery};
use teamcraft_core::CoreError;
use teamcraft_core::ui_backend::{CommandPart, CoreChatBackend, CoreCommand};
use teamcraft_core::upkeep::Upkeep;

use crate::web_core::{Store, WebClient, describe_failure};
#[cfg(feature = "member")]
use {
  leptos::wasm_split::SplitLoaderError, teamcraft_core::api::ApiError, teamcraft_core::passkey_wire,
  teamcraft_crypto::backup::Argon2Settings, teamcraft_crypto::secret::SecretBytes,
};

/// The engine module an operation of a chat action runs in (#1413), by the place of a member's app
/// that asks for it. A guest's page never does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EnginePart {
  /// A new channel (the workspace dialogs) and a member added to one.
  Workspace,
  /// The recovery passphrase and the recovery key (the security settings).
  Settings,
  /// The administration console: the workspace's policy and roster, its operations on users.
  Admin,
}

impl EnginePart {
  pub(crate) fn of(action: &ChatAction) -> Option<Self> {
    match action {
      ChatAction::CreateChannel { .. } | ChatAction::AddMember { .. } => Some(Self::Workspace),
      ChatAction::ChangePassphrase { .. }
      | ChatAction::StageRecoveryKey { .. }
      | ChatAction::SetRecoveryKey { .. }
      | ChatAction::RotateBackupKey { .. }
      | ChatAction::AddPasskey { .. }
      | ChatAction::RemovePasskey { .. } => Some(Self::Settings),
      ChatAction::PublishPolicy { .. }
      | ChatAction::PublishRoster { .. }
      | ChatAction::ForgetProviderAccount { .. }
      | ChatAction::AdminJoinChannel { .. }
      | ChatAction::AdminRemoveFromAllChats { .. }
      | ChatAction::AdminDeleteUser { .. }
      | ChatAction::AdminRemoveGroupLeftover { .. }
      | ChatAction::OrgRecovery { .. }
      | ChatAction::IdentityReset { .. } => Some(Self::Admin),
      _ => None,
    }
  }
}

/// Runs a command the UI adapter queued: the shared ones here, the others in the engine module of the
/// place of the app they come from (`CommandPart`, `areas.rs`, #1413), which loads with the first
/// command that needs it. The modules hold no view (#2412): the core's worker loads no UI for a
/// command, and the desktop app's page no engine for a view.
#[cfg(feature = "member")]
pub(crate) async fn run_command(client: &mut WebClient, command: CoreCommand) -> Result<(), CoreError> {
  let running = match command.part() {
    CommandPart::Shared => return client.run_shared_command(command).await,
    CommandPart::Workspace => crate::areas::workspace_command(client, command).await,
    CommandPart::Admin => crate::areas::admin_command(client, command).await,
    CommandPart::Settings => crate::areas::settings_command(client, command).await,
    CommandPart::Dialogs => crate::areas::dialogs_command(client, command).await,
    CommandPart::Member => crate::areas::member_command(client, command).await,
    CommandPart::Calendar => crate::areas::calendar_command(client, command).await,
  };
  match running {
    Ok(running) => running.await,
    Err(error) => Err(part_not_loaded(&error)),
  }
}

/// The guest build (#2571) runs the shared commands only: the others come from a member's places
/// of the app, which a meeting guest's page doesn't have, and their code isn't in the build.
#[cfg(not(feature = "member"))]
pub(crate) async fn run_command(client: &mut WebClient, command: CoreCommand) -> Result<(), CoreError> {
  match command.part() {
    CommandPart::Shared => client.run_shared_command(command).await,
    part => {
      tracing::warn!(?part, "a member's command on a meeting guest's page");
      Err(CoreError::MemberOnly)
    },
  }
}

/// Runs an engine operation of a member's place of the app in that place's engine module (#1413).
#[cfg(feature = "member")]
pub(crate) async fn run_engine_part(
  client: &mut WebClient,
  part: EnginePart,
  action: ChatAction,
) -> Result<(), CoreError> {
  let running = match part {
    EnginePart::Workspace => crate::areas::workspace_action(client, action).await,
    EnginePart::Settings => crate::areas::settings_action(client, action).await,
    EnginePart::Admin => crate::areas::admin_action(client, action).await,
  };
  match running {
    Ok(running) => running.await,
    Err(error) => Err(part_not_loaded(&error)),
  }
}

/// The guest build (#2571) has none of a member's places of the app, nor their engine operations.
#[cfg(not(feature = "member"))]
pub(crate) async fn run_engine_part(
  _client: &mut WebClient,
  part: EnginePart,
  _action: ChatAction,
) -> Result<(), CoreError> {
  tracing::warn!(?part, "a member's operation on a meeting guest's page");
  Err(CoreError::MemberOnly)
}

/// A member's page's rounds of the upkeep after the shared ones: the member rounds, then the
/// calendars'. Whether the store may have changed.
#[cfg(feature = "member")]
pub(crate) async fn member_rounds(upkeep: &mut Upkeep, client: &mut WebClient, is_changed: bool) -> bool {
  let is_changed = is_changed | run_member_rounds(upkeep, client).await;
  is_changed | run_calendar_round(upkeep, client).await
}

/// The guest build (#2571) runs no member's page, nor the code of its rounds.
#[cfg(not(feature = "member"))]
pub(crate) async fn member_rounds(_upkeep: &mut Upkeep, _client: &mut WebClient, is_changed: bool) -> bool {
  is_changed
}

/// What the member-only rounds of the upkeep run on (`areas::member_rounds`).
#[cfg(feature = "member")]
pub(crate) struct MemberRoundsTurn<'a> {
  pub(crate) upkeep: &'a mut Upkeep,
  pub(crate) client: &'a mut WebClient,
}

/// The upkeep's member-only rounds, after every tick of a member's page: their code is in the
/// browser core's module (`engine`), which runs already when this is called; a guest's page never
/// calls it.
#[cfg(feature = "member")]
async fn run_member_rounds(upkeep: &mut Upkeep, client: &mut WebClient) -> bool {
  match crate::areas::member_rounds(MemberRoundsTurn { upkeep, client }).await {
    Ok(running) => running.await,
    Err(error) => {
      // The core runs from the same module, so it is loaded; the rounds stay due either way.
      tracing::warn!(%error, "the browser core's module did not load: member rounds wait");
      false
    },
  }
}

/// The upkeep's calendar round (docs/calendar.md §11), after the member rounds of a member's page:
/// its code is in the calendars' module (`calendar_engine`), which loads here, after the page's
/// start, and not with either first visit. While it can't load (offline before it was cached, a
/// deploy in between) the calendars wait and the round runs on a later tick.
#[cfg(feature = "member")]
async fn run_calendar_round(upkeep: &mut Upkeep, client: &mut WebClient) -> bool {
  match crate::areas::calendar_round(MemberRoundsTurn { upkeep, client }).await {
    Ok(running) => running.await,
    Err(error) => {
      tracing::debug!(%error, "the calendars' module did not load: the calendar round waits");
      false
    },
  }
}

/// A query of the calendars ([`ChatQuery::answer_calendar`]), answered in the calendars' module
/// (`calendar_engine`): only a member's calendar screens and reminders ask.
#[cfg(feature = "member")]
pub(crate) async fn answer_calendar(
  backend: &CoreChatBackend<Store>,
  query: ChatQuery,
) -> Result<ChatAnswer, String> {
  crate::areas::calendar_query(backend, query)
    .await
    .map_err(|error| describe_failure(part_not_loaded(&error)))
}

/// The guest build (#2571): a meeting guest has no calendars, nor their code.
#[cfg(not(feature = "member"))]
pub(crate) async fn answer_calendar(
  _backend: &CoreChatBackend<Store>,
  _query: ChatQuery,
) -> Result<ChatAnswer, String> {
  Err(describe_failure(CoreError::MemberOnly))
}

/// The engine operations of [`EnginePart::Workspace`] (in the `workspace_engine` module).
#[cfg(feature = "member")]
pub(crate) async fn workspace_action(client: &mut WebClient, action: ChatAction) -> Result<(), CoreError> {
  match action {
    ChatAction::CreateChannel { space, name } => client.create_channel(space, &name).await.map(|_| ()),
    ChatAction::AddMember { conversation, user } => client.add_member(conversation, user).await,
    _ => Err(not_this_part()),
  }
}

/// The engine operations of [`EnginePart::Settings`] (in the `settings_engine` module).
#[cfg(feature = "member")]
pub(crate) async fn settings_action(client: &mut WebClient, action: ChatAction) -> Result<(), CoreError> {
  match action {
    ChatAction::ChangePassphrase { passphrase } => {
      let passphrase = SecretBytes::new(passphrase.into_bytes());
      client
        .upload_key_bag_with(&passphrase, Argon2Settings::default())
        .await
    },
    ChatAction::StageRecoveryKey { recovery_key } => {
      let recovery_key = teamcraft_core::parse_recovery_key(&recovery_key.0)?;
      client.stage_recovery_key(&recovery_key).await
    },
    ChatAction::SetRecoveryKey { recovery_key } => {
      let recovery_key = teamcraft_core::parse_recovery_key(&recovery_key)?;
      client.set_recovery_key(&recovery_key).await
    },
    ChatAction::RotateBackupKey { recovery_key } => {
      let recovery_key = teamcraft_core::parse_recovery_key(&recovery_key.0)?;
      client.rotate_backup_key_with_kit(&recovery_key).await
    },
    ChatAction::AddPasskey { passkey, prf_output } => {
      let credential = passkey_wire::from_wire(&passkey)?;
      client
        .add_passkey(credential, &passkey_wire::prf_output(&prf_output.0)?)
        .await
    },
    ChatAction::RemovePasskey { credential_id } => {
      client
        .remove_passkey(&passkey_wire::credential_id(&credential_id)?)
        .await
    },
    _ => Err(not_this_part()),
  }
}

/// The engine operations of [`EnginePart::Admin`] (in the `admin_engine` module).
#[cfg(feature = "member")]
pub(crate) async fn admin_action(client: &mut WebClient, action: ChatAction) -> Result<(), CoreError> {
  match action {
    ChatAction::PublishPolicy {
      base,
      policy,
      owners,
      admins,
    } => {
      client
        .publish_policy_with_genesis(&base, policy, &owners, &admins)
        .await
    },
    ChatAction::PublishRoster {
      base_version,
      members,
    } => {
      let roles = teamcraft_core::workspace::roster_roles(&members);
      client.publish_roster_based_on(base_version, &roles).await
    },
    ChatAction::ForgetProviderAccount { user } => client.forget_provider_account(user).await,
    ChatAction::AdminJoinChannel { conversation } => {
      let me = client.user_id();
      client.admin_add_member(conversation, me).await
    },
    ChatAction::AdminRemoveFromAllChats { user } => client.admin_remove_from_all_chats(user).await,
    ChatAction::AdminDeleteUser { user, decisions } => client.admin_delete_user(user, &decisions).await,
    ChatAction::AdminRemoveGroupLeftover { conversation, user } => {
      client.admin_remove_group_leftover(conversation, user).await
    },
    ChatAction::OrgRecovery { step } => client.org_recovery_step(step).await,
    ChatAction::IdentityReset { step } => client.identity_reset_step(step).await,
    _ => Err(not_this_part()),
  }
}

/// The chunk with the code of a request did not load: offline before it was ever cached, or a
/// deploy in between. Said as a network failure, which the request was: trying again later helps.
#[cfg(feature = "member")]
pub(crate) fn part_not_loaded(error: &SplitLoaderError) -> CoreError {
  tracing::warn!(%error, "the part of the app that runs a request did not load");
  CoreError::Api(ApiError::Network(format!(
    "a part of the app did not load: {error}"
  )))
}

/// A chat action given to the engine part it isn't of: a mistake here, refused before anything ran.
#[cfg(feature = "member")]
fn not_this_part() -> CoreError {
  CoreError::InvalidRequest("a chat action given to the wrong part of the app".to_owned())
}
