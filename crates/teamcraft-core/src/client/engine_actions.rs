//! Runs the chat actions that need the client itself, not only the store: they found or change
//! encryption groups, sign, or touch keys. The UI adapter queues all others ([`ChatAction::apply_to`]).

use teamcraft_client_api::remote::ChatAction;
use teamcraft_crypto::backup::Argon2Settings;
use teamcraft_crypto::secret::SecretBytes;

use super::{Client, parse_recovery_key};
use crate::api::ServerApi;
use crate::command::CommandPart;
use crate::error::CoreError;
use crate::passkey_wire;
use crate::store::LocalStore;
use crate::workspace::roster_roles;

/// The part of the web app that runs `action` ([`CommandPart`], #1413), or `None` if it isn't one
/// for the client: the adapter takes it, or the host itself, which holds the connection (activity
/// and attention).
pub fn engine_action_part(action: &ChatAction) -> Option<CommandPart> {
  match action {
    ChatAction::OpenDm { .. } | ChatAction::OpenGroupDm { .. } | ChatAction::AcceptKeyChange { .. } => {
      Some(CommandPart::Shared)
    },
    ChatAction::CreateChannel { .. } | ChatAction::AddMember { .. } => Some(CommandPart::Workspace),
    ChatAction::ChangePassphrase { .. }
    | ChatAction::StageRecoveryKey { .. }
    | ChatAction::SetRecoveryKey { .. }
    | ChatAction::RotateBackupKey { .. }
    | ChatAction::AddPasskey { .. }
    | ChatAction::RemovePasskey { .. } => Some(CommandPart::Settings),
    ChatAction::PublishPolicy { .. }
    | ChatAction::PublishRoster { .. }
    | ChatAction::ForgetProviderAccount { .. }
    | ChatAction::AdminJoinChannel { .. }
    | ChatAction::AdminRemoveFromAllChats { .. }
    | ChatAction::AdminDeleteUser { .. }
    | ChatAction::AdminRemoveGroupLeftover { .. }
    | ChatAction::OrgRecovery { .. }
    | ChatAction::IdentityReset { .. } => Some(CommandPart::Admin),
    _ => None,
  }
}

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// Runs `action` if it is one for the client ([`engine_action_part`]), whatever its part: the
  /// hosts that are one program (desktop, mobile, tests). Hands every other action back. `argon2`
  /// protects a new recovery passphrase.
  pub async fn run_engine_action(
    &mut self,
    action: ChatAction,
    argon2: Argon2Settings,
  ) -> Result<Option<ChatAction>, CoreError> {
    match engine_action_part(&action) {
      Some(CommandPart::Shared) => self.run_shared_action(action).await?,
      Some(CommandPart::Workspace) => self.run_workspace_action(action).await?,
      Some(CommandPart::Settings) => self.run_settings_action(action, argon2).await?,
      Some(CommandPart::Admin) => self.run_admin_action(action).await?,
      Some(CommandPart::Dialogs | CommandPart::Member | CommandPart::Calendar) | None => {
        return Ok(Some(action));
      },
    }
    Ok(None)
  }

  /// Runs an action of [`CommandPart::Shared`]; refuses the others. The web app calls the runner of
  /// each part from where that part's code is (teamcraft-ui `engine_parts.rs`, `areas.rs`).
  pub async fn run_shared_action(&mut self, action: ChatAction) -> Result<(), CoreError> {
    match action {
      ChatAction::OpenDm { user } => self.open_dm(user).await.map(|_| ()),
      ChatAction::OpenGroupDm { users } => self.open_group_dm(&users).await.map(|_| ()),
      ChatAction::AcceptKeyChange { user, fingerprint } => self.accept_identity_change(user, &fingerprint),
      _ => Err(not_this_part()),
    }
  }

  /// Runs an action of [`CommandPart::Workspace`]; refuses the others.
  pub async fn run_workspace_action(&mut self, action: ChatAction) -> Result<(), CoreError> {
    match action {
      ChatAction::CreateChannel { space, name } => self.create_channel(space, &name).await.map(|_| ()),
      ChatAction::AddMember { conversation, user } => self.add_member(conversation, user).await,
      _ => Err(not_this_part()),
    }
  }

  /// Runs an action of [`CommandPart::Settings`]; refuses the others.
  pub async fn run_settings_action(
    &mut self,
    action: ChatAction,
    argon2: Argon2Settings,
  ) -> Result<(), CoreError> {
    match action {
      ChatAction::ChangePassphrase { passphrase } => {
        let passphrase = SecretBytes::new(passphrase.0.as_bytes().to_vec());
        self.upload_key_bag_with(&passphrase, argon2).await
      },
      ChatAction::StageRecoveryKey { recovery_key } => {
        let recovery_key = parse_recovery_key(&recovery_key.0)?;
        self.stage_recovery_key(&recovery_key).await
      },
      ChatAction::SetRecoveryKey { recovery_key } => {
        let recovery_key = parse_recovery_key(&recovery_key.0)?;
        self.set_recovery_key(&recovery_key).await
      },
      ChatAction::RotateBackupKey { recovery_key } => {
        let recovery_key = parse_recovery_key(&recovery_key.0)?;
        self.rotate_backup_key_with_kit(&recovery_key).await
      },
      ChatAction::AddPasskey { passkey, prf_output } => {
        let credential = passkey_wire::from_wire(&passkey)?;
        self
          .add_passkey(credential, &passkey_wire::prf_output(&prf_output.0)?)
          .await
      },
      ChatAction::RemovePasskey { credential_id } => {
        self
          .remove_passkey(&passkey_wire::credential_id(&credential_id)?)
          .await
      },
      _ => Err(not_this_part()),
    }
  }

  /// Runs an action of [`CommandPart::Admin`]; refuses the others.
  pub async fn run_admin_action(&mut self, action: ChatAction) -> Result<(), CoreError> {
    match action {
      ChatAction::PublishPolicy {
        base,
        policy,
        owners,
        admins,
      } => {
        self
          .publish_policy_with_genesis(&base, policy, &owners, &admins)
          .await
      },
      ChatAction::PublishRoster {
        base_version,
        members,
      } => {
        let roles = roster_roles(&members);
        self.publish_roster_based_on(base_version, &roles).await
      },
      ChatAction::ForgetProviderAccount { user } => self.forget_provider_account(user).await,
      ChatAction::AdminJoinChannel { conversation } => {
        let me = self.user_id();
        self.admin_add_member(conversation, me).await
      },
      ChatAction::AdminRemoveFromAllChats { user } => self.admin_remove_from_all_chats(user).await,
      ChatAction::AdminDeleteUser { user, decisions } => self.admin_delete_user(user, &decisions).await,
      ChatAction::AdminRemoveGroupLeftover { conversation, user } => {
        self.admin_remove_group_leftover(conversation, user).await
      },
      ChatAction::OrgRecovery { step } => self.org_recovery_step(step).await,
      ChatAction::IdentityReset { step } => self.identity_reset_step(step).await,
      _ => Err(not_this_part()),
    }
  }
}

/// A chat action given to the engine part it isn't of: a mistake here, refused before anything ran.
/// Names no action: some carry secrets.
fn not_this_part() -> CoreError {
  CoreError::InvalidRequest("a chat action given to the wrong part of the app".to_owned())
}
