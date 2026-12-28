//! Adding members and their devices to a group.

use super::ChangeSource;
use crate::api::ServerApi;
use crate::client::Client;
use crate::convert;
use crate::error::CoreError;
use crate::store::ConversationEvent;
use crate::store::LocalStore;
use std::collections::BTreeSet;
use teamcraft_crypto::membership::HistoryShare;
use teamcraft_crypto::membership::MembershipAction;
use teamcraft_proto::AddConversationMemberRequest;
use teamcraft_proto::ClaimKeyPackagesRequest;
use teamcraft_proto::ConversationId;
use teamcraft_proto::HistoryPolicy;
use teamcraft_proto::UserId;

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// Adds `user` to the conversation on the server and in the MLS group, and shares history keys
  /// according to the conversation's history policy (e2ee.md §4.3).
  pub async fn add_member(&mut self, conversation: ConversationId, user: UserId) -> Result<(), CoreError> {
    self.add_member_with_history(conversation, user, None).await
  }

  /// Like [`Self::add_member`], with an explicit "share history" choice (guests still only get
  /// what is sent from their join on). Announces the addition to the members.
  pub async fn add_member_with_history(
    &mut self,
    conversation: ConversationId,
    user: UserId,
    maybe_history: Option<HistoryPolicy>,
  ) -> Result<(), CoreError> {
    self.cancel_removal_on_add(conversation, user)?;
    self
      .api
      .add_member(
        conversation,
        &AddConversationMemberRequest {
          user_id: user,
          maybe_role: None,
        },
      )
      .await?;
    let requested = match maybe_history {
      Some(HistoryPolicy::FromJoin) => HistoryShare::FromJoin,
      Some(HistoryPolicy::Full) => HistoryShare::Full,
      // No choice made: the signed default, not the server's word for the channel (A9).
      _ => self.implicit_history_in(conversation, user).await?,
    };
    // A failed commit is queued and tried again (issue #2718): the user is a member already, so
    // the line saying so goes out either way, and the failure is still reported.
    let (history, committed) = match self.commit_addition(conversation, user, requested).await {
      Ok(history) => (history, Ok(())),
      Err(error) => (requested, Err(error)),
    };
    let shared = match history {
      HistoryShare::FromJoin => HistoryPolicy::FromJoin,
      _ => HistoryPolicy::Full,
    };
    let announced = self
      .announce(
        conversation,
        ConversationEvent::MemberAdded {
          user,
          history: shared,
        },
      )
      .await;
    committed.and(announced)
  }

  /// This device's own MLS add of `user`, whom the server lists already, with the history the user
  /// may get of `requested`; a commit that could not happen now, or failed, is queued. Returns the
  /// history shared.
  pub(crate) async fn commit_addition(
    &mut self,
    conversation: ConversationId,
    user: UserId,
    requested: HistoryShare,
  ) -> Result<HistoryShare, CoreError> {
    let _step = crate::timing::step("commit_addition");
    let committed = self.try_commit_addition(conversation, user, requested).await;
    match committed {
      Ok(history) => {
        self
          .queue_user_addition_if_missing(conversation, user, history)
          .await?;
        Ok(history)
      },
      Err(error) => {
        // The server lists the user already, and only this device decided to add them: without
        // the queued addition nobody ever would (e2ee.md §4.6, "Asking again for a lost
        // hand-over"; issue #2718).
        self.queue_failed_user_addition(conversation, user, requested, &error)?;
        Err(error)
      },
    }
  }

  async fn try_commit_addition(
    &mut self,
    conversation: ConversationId,
    user: UserId,
    requested: HistoryShare,
  ) -> Result<HistoryShare, CoreError> {
    let history = self.effective_history(conversation, user, requested).await?;
    self
      .commit_change(
        conversation,
        ChangeSource::Own(MembershipAction::AddUser {
          user_id: convert::user(user),
          history,
        }),
      )
      .await?;
    Ok(history)
  }

  /// Adds devices of current members that aren't in the group yet (a colleague's new laptop).
  /// These need no signed change: each device is cross-signed by its user (e2ee.md §4.6).
  pub async fn add_missing_devices(&mut self, conversation: ConversationId) -> Result<usize, CoreError> {
    self.resolve_pending_commit(conversation).await?;
    let members = self.api.list_members(conversation).await?;
    let directory = self
      .trusted_directory(members.members.iter().map(|member| member.user.id))
      .await?;
    let group_devices = self.group_device_ids(conversation)?;
    let group_users: BTreeSet<UserId> = self.group_users(conversation)?.into_iter().collect();
    // A guest's device adds further devices of its own user only: the members refuse a guest's
    // commit that touches anybody else (e2ee.md §4.6, "What a guest may commit", #1077), so
    // committing another member's new device here would split the group. The members add it.
    // The same in the group of a shared calendar, where only its owner adds others (docs/calendar.md
    // §5.4).
    let maybe_only = if self.is_seen_as_guest(conversation).await? || !self.adds_others(conversation)? {
      Some(self.account.user_id)
    } else {
      None
    };
    let mut key_packages = Vec::new();
    let mut recipients = Vec::new();
    for member in &members.members {
      if maybe_only.is_some_and(|only| only != member.user.id) {
        continue;
      }
      // Only further devices of users in the group go in without a signed change. A user the
      // server still lists but who has no device here is being removed (the server's membership
      // goes after the MLS removal) or not added yet: claiming their key packages would waste them.
      if !group_users.contains(&member.user.id) {
        continue;
      }
      let devices = self.api.list_user_devices(member.user.id).await?;
      if devices
        .devices
        .iter()
        .all(|device| group_devices.contains(&device.id))
      {
        continue;
      }
      let claimed = self
        .api
        .claim_key_packages(member.user.id, &ClaimKeyPackagesRequest::new(conversation))
        .await?;
      // Other users' devices still go in when one user's packages are all bad.
      let usable = self.usable_key_packages(conversation, member.user.id, claimed.packages, &directory)?;
      key_packages.extend(usable.key_packages);
      recipients.extend(usable.recipients);
    }
    if key_packages.is_empty() {
      return Ok(0);
    }
    let group = self
      .groups
      .get_mut(&conversation)
      .ok_or(CoreError::NoGroup(conversation))?;
    let output =
      group.commit_device_additions(&self.provider, &self.account.device, &key_packages, &directory)?;
    let Some(own) = self.post_commit(conversation, output, &recipients).await? else {
      return Err(CoreError::GaveUp {
        attempts: 1,
        reason: "another commit won the epoch".into(),
      });
    };
    self.remember_member_keys(conversation, &directory, own.at_ms)?;
    Ok(recipients.len())
  }

  /// Whether this user's device may add further devices of other members: everywhere but in the
  /// group of a calendar somebody else shares.
  pub(crate) fn adds_others(&mut self, conversation: ConversationId) -> Result<bool, CoreError> {
    let me = convert::user(self.account.user_id);
    Ok(
      !self
        .group_or_error(conversation)?
        .calendar_share()?
        .is_some_and(|held| held.owner.user_id != me),
    )
  }
}
