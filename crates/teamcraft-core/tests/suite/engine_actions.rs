//! The chat actions that need the client itself, as desktop, web and mobile run them: each does its
//! operation, belongs to one part of the web app, and is refused by the other parts' runners.
#![cfg(feature = "ui")]
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use crate::common;

use common::{PASSPHRASE, Peer, TestClient, clock, options, settings, settle};
use rand_core::OsRng;
use teamcraft_client_api::admin::{RosterEntry, RosterRoleChoice};
use teamcraft_client_api::remote::{ChatAction, SecretText};
use teamcraft_core::api::ServerApi as _;
use teamcraft_core::api::fake::{FakeServer, FakeServerApi};
use teamcraft_core::client::engine_action_part;
use teamcraft_core::store::MemoryStore;
use teamcraft_core::ui_backend::CommandPart;
use teamcraft_core::workspace::RosterRole;
use teamcraft_core::{CoreError, EnrollmentOptions, EnrollmentSecret, PendingEnrollment, passkey_wire};
use teamcraft_crypto::backup::PasskeyCredential;
use teamcraft_crypto::recovery_key::RecoveryKey;
use teamcraft_proto::identity_reset_overview::IdentityResetStep;
use teamcraft_proto::org_recovery_overview::OrgRecoveryStep;
use teamcraft_proto::{ConversationId, Id as _, Snowflake, UserId, WorkspacePolicy};

mod shared {
  use super::*;

  #[tokio::test]
  async fn direct_messages_are_opened() {
    let server = FakeServer::new();
    let mut alice = Peer::enroll(&server, "Alice").await;
    let mut bob = Peer::enroll(&server, "Bob").await;
    let mut carol = Peer::enroll(&server, "Carol").await;
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;
    let (bob_id, carol_id) = (bob.client.user_id(), carol.client.user_id());

    run(&mut alice, ChatAction::OpenDm { user: bob_id })
      .await
      .unwrap();
    let group = vec![bob_id, carol_id];
    run(&mut alice, ChatAction::OpenGroupDm { users: group.clone() })
      .await
      .unwrap();

    // Opening finds the ones the actions made.
    let count = conversation_count(&alice).await;
    alice.client.open_dm(bob_id).await.unwrap();
    alice.client.open_group_dm(&group).await.unwrap();
    assert_eq!(conversation_count(&alice).await, count);
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;
    assert_eq!(conversation_count(&carol).await, 1);
  }

  /// A key the user wasn't shown is refused; `key_changes.rs` covers accepting one.
  #[tokio::test]
  async fn a_key_is_accepted_only_as_shown() {
    let server = FakeServer::new();
    let mut alice = Peer::enroll(&server, "Alice").await;
    let mut bob = Peer::enroll(&server, "Bob").await;
    settle(&mut [&mut alice, &mut bob]).await;
    let bob_id = bob.client.user_id();
    alice.client.open_dm(bob_id).await.unwrap();

    let fingerprint = "not the shown one".to_owned();
    let refused = run(
      &mut alice,
      ChatAction::AcceptKeyChange {
        user: bob_id,
        fingerprint,
      },
    )
    .await;
    assert!(
      matches!(refused, Err(CoreError::NotTheShownKey(user)) if user == bob_id),
      "{refused:?}"
    );
  }
}

#[tokio::test]
async fn a_channel_is_created_and_somebody_added() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let mut bob = Peer::enroll(&server, "Bob").await;
  settle(&mut [&mut alice, &mut bob]).await;
  let space = alice.space().await;
  let name = "project-a".to_owned();
  run(&mut alice, ChatAction::CreateChannel { space, name })
    .await
    .unwrap();
  let conversation = alice.api.list_conversations().await.unwrap().conversations[0].id;

  let user = bob.client.user_id();
  run(&mut alice, ChatAction::AddMember { conversation, user })
    .await
    .unwrap();
  alice
    .client
    .send_text(conversation, None, "welcome")
    .await
    .unwrap();
  settle(&mut [&mut alice, &mut bob]).await;
  assert!(bob.texts(conversation).contains(&"welcome".to_owned()));
}

mod backup {
  use super::*;

  #[tokio::test]
  async fn a_changed_passphrase_is_the_one_that_recovers() {
    let server = FakeServer::new();
    let mut alice = Peer::enroll(&server, "Alice").await;
    let passphrase = "a new passphrase of some length".to_owned();
    run(
      &mut alice,
      ChatAction::ChangePassphrase {
        passphrase: SecretText(passphrase.clone()),
      },
    )
    .await
    .unwrap();

    recover(&alice.api, options(&passphrase)).await.unwrap();
    assert!(recover(&alice.api, options(PASSPHRASE)).await.is_err());
  }

  #[tokio::test]
  async fn a_kit_is_staged_then_set_then_replaced_with_the_backup_key() {
    let server = FakeServer::new();
    let mut alice = Peer::enroll(&server, "Alice").await;
    let kit = RecoveryKey::generate(&mut OsRng);
    let text = kit.to_display().to_string();

    let staged = ChatAction::StageRecoveryKey {
      recovery_key: SecretText(text.clone()),
    };
    run(&mut alice, staged).await.unwrap();
    recover(&alice.api, with_kit(&kit)).await.unwrap();
    recover(&alice.api, options(PASSPHRASE)).await.unwrap();

    run(
      &mut alice,
      ChatAction::SetRecoveryKey {
        recovery_key: SecretText(text),
      },
    )
    .await
    .unwrap();
    recover(&alice.api, with_kit(&kit)).await.unwrap();
    assert!(recover(&alice.api, options(PASSPHRASE)).await.is_err());

    let next = RecoveryKey::generate(&mut OsRng);
    let rotated = ChatAction::RotateBackupKey {
      recovery_key: SecretText(next.to_display().to_string()),
    };
    run(&mut alice, rotated).await.unwrap();
    recover(&alice.api, with_kit(&next)).await.unwrap();
    assert!(recover(&alice.api, with_kit(&kit)).await.is_err());
  }

  /// A mistyped key is refused before anything is uploaded, in every action that takes one.
  #[tokio::test]
  async fn a_mistyped_recovery_key_changes_nothing() {
    let server = FakeServer::new();
    let mut alice = Peer::enroll(&server, "Alice").await;
    let typo = || "not a recovery key".to_owned();
    for action in [
      ChatAction::StageRecoveryKey {
        recovery_key: SecretText(typo()),
      },
      ChatAction::SetRecoveryKey {
        recovery_key: SecretText(typo()),
      },
      ChatAction::RotateBackupKey {
        recovery_key: SecretText(typo()),
      },
    ] {
      let refused = run(&mut alice, action).await;
      assert!(
        matches!(refused, Err(CoreError::RecoveryKeyInvalid(_))),
        "{refused:?}"
      );
    }
    recover(&alice.api, options(PASSPHRASE)).await.unwrap();
  }

  #[tokio::test]
  async fn a_passkey_is_added_and_removed() {
    let server = FakeServer::new();
    let mut alice = Peer::enroll(&server, "Alice").await;
    let credential = PasskeyCredential::generate(b"credential".to_vec(), &mut OsRng).unwrap();
    let passkey = passkey_wire::to_wire(&credential);
    let credential_id = passkey.credential_id.clone();
    // 32 bytes in base64url.
    let prf_output = SecretText("A".repeat(43));
    run(&mut alice, ChatAction::AddPasskey { passkey, prf_output })
      .await
      .unwrap();
    assert_eq!(
      alice.client.passkeys().await.unwrap(),
      std::slice::from_ref(&credential)
    );

    run(&mut alice, ChatAction::RemovePasskey { credential_id })
      .await
      .unwrap();
    assert!(alice.client.passkeys().await.unwrap().is_empty());
  }
}

mod administration {
  use super::*;

  #[tokio::test]
  async fn an_owner_signs_the_first_policy_and_a_roster() {
    let server = FakeServer::new();
    let mut alice = Peer::enroll(&server, "Alice").await;
    let mut bob = Peer::enroll(&server, "Bob").await;
    settle(&mut [&mut alice, &mut bob]).await;
    let (alice_id, bob_id) = (alice.client.user_id(), bob.client.user_id());
    let publish = ChatAction::PublishPolicy {
      base: alice.client.workspace().unwrap().policy.clone(),
      policy: WorkspacePolicy::default(),
      owners: vec![alice_id],
      admins: Vec::new(),
    };
    run(&mut alice, publish).await.unwrap();
    let state = alice.client.workspace().unwrap();
    assert_eq!(state.policy_version, 1);

    let members = vec![
      RosterEntry {
        user: alice_id,
        role: RosterRoleChoice::Owner,
      },
      RosterEntry {
        user: bob_id,
        role: RosterRoleChoice::Admin,
      },
    ];
    let base_version = state.roster.version;
    let publish = ChatAction::PublishRoster {
      base_version,
      members: members.clone(),
    };
    run(&mut alice, publish).await.unwrap();
    assert_eq!(alice.client.workspace().unwrap().roster.version, base_version + 1);
    // From an outdated roster nothing is signed.
    let outdated = ChatAction::PublishRoster {
      base_version,
      members,
    };
    assert!(run(&mut alice, outdated).await.is_err());
    assert_eq!(alice.client.workspace().unwrap().roster.version, base_version + 1);
  }

  #[tokio::test]
  async fn an_admin_joins_a_channel_and_takes_people_out() {
    let mut team = Team::new().await;
    let conversation = team.channel_of_carol().await;
    run(&mut team.alice, ChatAction::AdminJoinChannel { conversation })
      .await
      .unwrap();
    team.settle().await;
    assert!(team.alice.client.has_group(conversation).unwrap());

    // Not Carol: the only channel admin has to name another one first.
    let user = team.bob.client.user_id();
    // Nobody is left over in the group, so there is nothing to remove.
    let leftover = ChatAction::AdminRemoveGroupLeftover { conversation, user };
    let refused = run(&mut team.alice, leftover).await.unwrap_err();
    assert!(!refused.is_transient(), "{refused}");

    run(&mut team.alice, ChatAction::AdminRemoveFromAllChats { user })
      .await
      .unwrap();
    assert!(!is_member(&team.alice, conversation, user).await);
    let delete = ChatAction::AdminDeleteUser {
      user,
      decisions: Vec::new(),
    };
    run(&mut team.alice, delete).await.unwrap();
  }

  #[tokio::test]
  async fn recovery_and_resets_are_read_for_the_console() {
    let mut team = Team::new().await;
    let step = OrgRecoveryStep::Refresh;
    run(&mut team.alice, ChatAction::OrgRecovery { step })
      .await
      .unwrap();
    let step = IdentityResetStep::Refresh;
    run(&mut team.alice, ChatAction::IdentityReset { step })
      .await
      .unwrap();
    let user = team.bob.client.user_id();
    run(&mut team.alice, ChatAction::ForgetProviderAccount { user })
      .await
      .unwrap();
  }

  /// The client decides who may, whichever host asks.
  #[tokio::test]
  async fn a_member_is_refused() {
    let mut team = Team::new().await;
    let conversation = team.channel_of_carol().await;
    let user = team.carol.client.user_id();
    let version = team.bob.client.workspace().unwrap().roster.version;
    let policy = team.bob.client.workspace().unwrap().policy.clone();
    for action in [
      ChatAction::PublishPolicy {
        base: policy.clone(),
        policy,
        owners: Vec::new(),
        admins: Vec::new(),
      },
      ChatAction::PublishRoster {
        base_version: version,
        members: Vec::new(),
      },
      ChatAction::ForgetProviderAccount { user },
      ChatAction::AdminRemoveFromAllChats { user },
      ChatAction::AdminDeleteUser {
        user,
        decisions: Vec::new(),
      },
      ChatAction::AdminRemoveGroupLeftover { conversation, user },
      ChatAction::OrgRecovery {
        step: OrgRecoveryStep::SetUp,
      },
      ChatAction::IdentityReset {
        step: IdentityResetStep::Reset { user_id: user },
      },
    ] {
      let shown = format!("{action:?}");
      assert!(run(&mut team.bob, action).await.is_err(), "{shown}");
    }
  }
}

mod parts {
  use super::*;

  /// The web calls one runner per part: each refuses the others' actions, and names none.
  #[tokio::test]
  async fn a_runner_refuses_what_is_not_its_own() {
    let server = FakeServer::new();
    let mut alice = Peer::enroll(&server, "Alice").await;
    let user = alice.client.user_id();
    let secret = "a passphrase in the wrong place";
    let settings_action = || ChatAction::ChangePassphrase {
      passphrase: SecretText(secret.to_owned()),
    };
    let refusals = [
      alice.client.run_shared_action(settings_action()).await,
      alice.client.run_workspace_action(settings_action()).await,
      alice.client.run_admin_action(settings_action()).await,
      alice
        .client
        .run_settings_action(ChatAction::OpenDm { user }, options(PASSPHRASE).argon2)
        .await,
    ];
    for refused in refusals {
      let Err(CoreError::InvalidRequest(message)) = refused else {
        panic!("{refused:?}");
      };
      assert!(!message.contains(secret));
    }
    recover(&alice.api, options(PASSPHRASE)).await.unwrap();
  }

  #[tokio::test]
  async fn other_actions_are_handed_back() {
    let server = FakeServer::new();
    let mut alice = Peer::enroll(&server, "Alice").await;
    let action = ChatAction::SetActivity { is_idle: true };
    let argon2 = options(PASSPHRASE).argon2;
    let returned = alice.client.run_engine_action(action, argon2).await.unwrap();
    assert!(matches!(
      returned,
      Some(ChatAction::SetActivity { is_idle: true })
    ));
  }

  #[test]
  fn each_place_of_the_app_has_its_own() {
    let user = UserId::from_snowflake(Snowflake::new(1).unwrap());
    let passphrase = SecretText(String::new());
    assert_eq!(
      engine_action_part(&ChatAction::OpenDm { user }),
      Some(CommandPart::Shared)
    );
    assert_eq!(
      engine_action_part(&ChatAction::ChangePassphrase { passphrase }),
      Some(CommandPart::Settings)
    );
    assert_eq!(
      engine_action_part(&ChatAction::ForgetProviderAccount { user }),
      Some(CommandPart::Admin)
    );
    assert_eq!(
      engine_action_part(&ChatAction::SetActivity { is_idle: true }),
      None
    );
  }

  /// Every action is run by exactly one place: the adapter (`apply_to`), the client, or the host
  /// itself. One that is in none would be dropped with a warning in the log (issue #2836).
  #[test]
  fn every_action_has_one_place_that_runs_it() {
    const HOSTS: [&str; 2] = ["SetActivity", "SetAttention"];
    let remote = unix_lines(include_str!("../../../teamcraft-client-api/src/remote.rs"));
    let engine = unix_lines(include_str!("../../src/client/engine_actions.rs"));
    let all = variants(between(&remote, "pub enum ChatAction {", "\n}\n"));
    assert!(all.len() > 100, "only {} actions found", all.len());
    let applied = named(between(&remote, "pub fn apply_to", "\n  }\n"));
    let client = named(between(&engine, "pub fn engine_action_part", "\n}\n"));
    for action in all {
      let places = [
        applied.contains(&action),
        client.contains(&action),
        HOSTS.contains(&action),
      ];
      let count = places.iter().filter(|is_run| **is_run).count();
      assert_eq!(count, 1, "{action}: adapter, client, host = {places:?}");
    }
  }

  /// Git for Windows checks the sources out with CRLF line ends.
  #[test]
  fn a_source_with_windows_line_ends_reads_the_same() {
    let source = "pub enum ChatAction {\r\n  First,\r\n  Second {\r\n    id: u64,\r\n  },\r\n}\r\n\
      pub fn part(action: &ChatAction) {\r\n    ChatAction::First\r\n    | ChatAction::Second => {},\r\n}\r\n";
    let source = unix_lines(source);
    let all = variants(between(&source, "pub enum ChatAction {", "\n}\n"));
    assert_eq!(all, ["First", "Second"]);
    assert_eq!(named(between(&source, "pub fn part", "\n}\n")), all);
  }

  /// The source with `\n` line ends, whatever the checkout has; the helpers below expect them.
  fn unix_lines(source: &str) -> String {
    source.replace("\r\n", "\n")
  }

  fn between<'a>(source: &'a str, start: &str, end: &str) -> &'a str {
    let from = source.find(start).unwrap();
    let rest = &source[from..];
    &rest[..rest.find(end).unwrap()]
  }

  /// The variant names of an enum's source, indented by two.
  fn variants(source: &str) -> Vec<&str> {
    source
      .lines()
      .filter_map(|line| line.strip_prefix("  "))
      .filter(|line| line.starts_with(|first: char| first.is_ascii_uppercase()))
      .map(name_at_start)
      .collect()
  }

  /// The actions a function's source names in a pattern.
  fn named(source: &str) -> Vec<&str> {
    source
      .lines()
      .map(|line| line.trim_start().trim_start_matches("| "))
      .filter(|line| line.starts_with("ChatAction::") || line.starts_with("Self::"))
      .flat_map(|line| line.split(" | "))
      .filter_map(|pattern| pattern.split_once("::"))
      .map(|(_, rest)| name_at_start(rest))
      .collect()
  }

  fn name_at_start(text: &str) -> &str {
    text.split(|c: char| !c.is_ascii_alphanumeric()).next().unwrap()
  }
}

/// Alice owns the workspace and administers the server; Bob and Carol are members.
struct Team {
  alice: Peer,
  bob: Peer,
  carol: Peer,
}

impl Team {
  async fn new() -> Self {
    let server = FakeServer::new();
    let mut alice = Peer::enroll(&server, "Alice").await;
    let bob = Peer::enroll(&server, "Bob").await;
    let carol = Peer::enroll(&server, "Carol").await;
    let alice_id = alice.client.user_id();
    alice
      .client
      .publish_roster(&[(alice_id, RosterRole::Owner)])
      .await
      .unwrap();
    server.set_admin(alice_id);
    let mut team = Self { alice, bob, carol };
    team.settle().await;
    team
  }

  /// A channel of Carol and Bob, which Alice isn't in.
  async fn channel_of_carol(&mut self) -> ConversationId {
    let space = self.carol.space().await;
    let channel = self.carol.client.create_channel(space, "private").await.unwrap();
    let bob = self.bob.client.user_id();
    self.carol.client.add_member(channel, bob).await.unwrap();
    self.settle().await;
    channel
  }

  async fn settle(&mut self) {
    settle(&mut [&mut self.alice, &mut self.bob, &mut self.carol]).await;
  }
}

/// Runs an action of the client as desktop and mobile do.
async fn run(peer: &mut Peer, action: ChatAction) -> Result<(), CoreError> {
  let returned = peer
    .client
    .run_engine_action(action, options(PASSPHRASE).argon2)
    .await?;
  assert!(returned.is_none(), "not an action of the client");
  Ok(())
}

/// A new device of the account that has only what `options` names.
async fn recover(api: &FakeServerApi, options: EnrollmentOptions) -> Result<TestClient, CoreError> {
  PendingEnrollment::new()
    .complete(
      api.clone(),
      Arc::new(MemoryStore::new()),
      clock(),
      settings(),
      options,
    )
    .await
}

fn with_kit(kit: &RecoveryKey) -> EnrollmentOptions {
  EnrollmentOptions {
    secret: EnrollmentSecret::RecoveryKey(kit.duplicate()),
    ..options(PASSPHRASE)
  }
}

async fn is_member(peer: &Peer, conversation: ConversationId, user: UserId) -> bool {
  let members = peer.api.list_members(conversation).await.unwrap().members;
  members.iter().any(|member| member.user.id == user)
}

async fn conversation_count(peer: &Peer) -> usize {
  peer.api.list_conversations().await.unwrap().conversations.len()
}
