//! Joining a group from a welcome, and claiming the key packages of new devices.

use super::rejoin::{RejoinRecord, rejoin_key};
use crate::api::ServerApi;
use crate::client::Client;
use crate::client::strict_channels::StrictWelcome;
use crate::convert;
use crate::error::CoreError;
use crate::records;
use crate::store::AwayChange;
use crate::store::LocalStore;
use crate::store::Table;
use crate::trust::PinnedDirectory;
use std::collections::BTreeSet;
use teamcraft_crypto::mls::ConversationGroup;
use teamcraft_crypto::mls::GroupMember;
use teamcraft_crypto::mls::MlsError;
use teamcraft_crypto::mls::VerifiedWelcome;
use teamcraft_proto::ClaimKeyPackagesRequest;
use teamcraft_proto::ConversationId;
use teamcraft_proto::Id;
use teamcraft_proto::MlsMessageResponse;
use teamcraft_proto::UserId;

/// What became of opening a welcome.
enum WelcomeJoin {
  Joined(Box<JoinedWelcome>),
  /// Not for this device or not acceptable; the welcome is done with.
  Rejected(MlsError),
  /// This device's leaf is in the members' tree, but it has no group and can't open the welcome
  /// again, so it asks to be added back: the welcome was opened (which spends the key package)
  /// and a network error stopped the join, or its key package was deleted already (e2ee.md
  /// §4.3.1) while the server still lists the user in the conversation.
  KeyPackageSpent,
}

/// A welcome opened and its group joined ([`WelcomeJoin::Joined`]).
struct JoinedWelcome {
  group: ConversationGroup,
  directory: PinnedDirectory,
  /// The member whose commit made the welcome.
  sender: GroupMember,
  /// Who is new or gone since this device's last tree, after an add-back into a strict channel
  /// (e2ee.md §4.6.2).
  away_lines: Vec<(UserId, AwayChange)>,
}

/// The claimed key packages of one user that can go into a commit.
#[derive(Default)]
pub(super) struct UsablePackages {
  pub(super) key_packages: Vec<Vec<u8>>,
  pub(super) recipients: Vec<teamcraft_proto::DeviceId>,
  /// Why the first left-out package was refused.
  pub(super) maybe_first_error: Option<MlsError>,
}

/// Whether a verified welcome is of the DM this device founded a group of one for: its tree holds
/// exactly this user and the DM's other participants (this device among them), and one of those
/// participants, or another device of this user, made it. The import account of the signed
/// workspace policy (`maybe_importer`) may also have made it and be in it: it founds the groups of
/// the DMs it imports (e2ee.md §4.10), adds the people without a device later, and leaves once
/// both people are in.
fn check_dm_welcome(
  verified: &VerifiedWelcome,
  me: GroupMember,
  others: &[UserId],
  maybe_importer: Option<UserId>,
) -> Result<(), MlsError> {
  let maybe_importer = maybe_importer
    .map(convert::user)
    .filter(|importer| *importer != me.user_id);
  let mut in_tree: BTreeSet<_> = verified.members.iter().map(|member| member.user_id).collect();
  let is_importers =
    maybe_importer.is_some_and(|importer| verified.sender.user_id == importer && in_tree.remove(&importer));
  let expected: BTreeSet<_> = others
    .iter()
    .map(|user| convert::user(*user))
    .chain([me.user_id])
    .collect();
  // The import account adds a participant without a device yet once they set one up, as this
  // device would have: such a participant isn't in its tree yet.
  let is_the_dms = if is_importers {
    in_tree.is_subset(&expected)
  } else {
    in_tree == expected
  };
  if !is_the_dms {
    return Err(MlsError::UnexpectedMessage(
      "the welcome's group isn't the DM's participants",
    ));
  }
  if !verified.members.contains(&me) {
    return Err(MlsError::UnexpectedMessage(
      "the welcome's group doesn't hold this device",
    ));
  }
  let sender = verified.sender;
  let is_participant = sender.user_id != me.user_id && expected.contains(&sender.user_id);
  let is_own_other_device = sender.user_id == me.user_id && sender.device_id != me.device_id;
  if !is_participant && !is_own_other_device && !is_importers {
    return Err(MlsError::UnexpectedMessage(
      "the welcome wasn't made by another participant",
    ));
  }
  Ok(())
}

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  pub(crate) async fn join_from_welcome(&mut self, welcome: &MlsMessageResponse) -> Result<(), CoreError> {
    let _step = crate::timing::step("mls_join_welcome");
    let conversation = welcome.conversation_id;
    if self.is_welcome_outdated(conversation, welcome)? {
      return self.welcome_handled(welcome);
    }
    // A DM group of one this device founded and nobody joined (setup cut short, or opened on both
    // sides at once): a welcome may be of the group that was founded first. It replaces ours only
    // once it checks out (`join_welcome_group`); without this, it would be dropped as one for a
    // group this device already follows.
    let maybe_founded_for = match self.is_unfinished_dm_founding(conversation)? {
      true => self.dm_setup(conversation)?.map(|setup| setup.others),
      false => None,
    };
    if maybe_founded_for.is_none()
      && self.has_group(conversation)?
      && !self.has_requested_rejoin(conversation)?
    {
      // A welcome to a later epoch of a group this device follows: the queue decides first. A
      // commit that replaced this device's leaf comes before its welcome and drops the group.
      self.sync_mls(conversation).await?;
      if self.is_welcome_outdated(conversation, welcome)? {
        return self.welcome_handled(welcome);
      }
    }
    let is_rejoin = self.has_requested_rejoin(conversation)?;
    if maybe_founded_for.is_none() && self.has_group(conversation)? {
      if !is_rejoin {
        return self.welcome_handled(welcome);
      }
      // This device asked to be added back: the welcome replaces the group it can't follow. In a
      // strict channel its tree is kept first, to tell who is new or gone once it is back.
      self.keep_strict_last_tree(conversation)?;
      self.drop_group(conversation)?;
    }
    match self
      .join_welcome_group(conversation, welcome, maybe_founded_for.as_deref(), is_rejoin)
      .await?
    {
      WelcomeJoin::Joined(joined) => {
        let JoinedWelcome {
          group,
          directory,
          sender: welcome_sender,
          away_lines,
        } = *joined;
        // The joining epoch's key: the members switched to it if they shared history from the
        // join on; the committer's bundle says which key is current.
        let key = group.epoch_content_key(&self.provider)?;
        let key_id = key.id();
        let joined_epoch = group.epoch();
        // What this device had in an earlier membership doesn't count for this one.
        self.forget_key_history(conversation)?;
        crate::client::member_device::end_current_key_wait(&self.store, conversation)?;
        if !is_rejoin {
          // The key bag's current key may be stale (#178): a member's bundle brings the current
          // one (the adder's history share, or the hand-over to a further device).
          let origin = crate::client::member_device::WelcomeOrigin::new(welcome_sender, joined_epoch)?;
          self.wait_for_current_key(conversation, Some(origin))?;
        }
        self.note_key_epochs(conversation, &[key_id], joined_epoch)?;
        let ring = self.account.key_bag.ring_mut(convert::conversation(conversation));
        ring.insert(key)?;
        if is_rejoin {
          // The members switched to this epoch's key with the commit that added this device back;
          // only members of the epoch can derive it (security review A5).
          ring.set_current(key_id)?;
          self.note_current_at_join(conversation, key_id)?;
        }
        // The key, the joined group, the welcome cursor and the MLS cursor go to the store
        // together (issue #160): a crash never leaves a group whose welcome counts as unhandled.
        self.atomically(|client| {
          client.persist_keys()?;
          client.groups.insert(conversation, group);
          client.persist_group(conversation)?;
          client
            .store
            .delete(Table::AppliedChanges, &rejoin_key(conversation))?;
          client.store.delete(
            Table::AppliedChanges,
            &crate::client::member_device::device_add_key(conversation),
          )?;
          client.forget_self_add(conversation)?;
          client.welcome_handled(welcome)?;
          client.remember_member_keys(conversation, &directory, welcome.id.snowflake().unix_millis())?;
          // Everything up to the welcome belongs to epochs before we joined; everything after it
          // is this group's, also what this device passed over without a group (its own requests,
          // entries it couldn't read), which may have moved the cursor past the keys sealed to it.
          client.set_cursor(conversation, welcome.id)
        })?;
        self.note_dm_welcome_joined(conversation)?;
        #[cfg(feature = "ui")]
        if self.is_group_of_listed_calendar(conversation)? {
          // The server lists a shared or a group calendar before this device is in its group: what
          // was read until now waits for access.
          self.note_calendar_list_stale()?;
        }
        self.note_changed_while_away(conversation, welcome.id, &away_lines)?;
        if let Ok(response) = self.api.conversation(conversation).await {
          self.store_conversation(
            &response,
            crate::client::server_changes::Observed::FromServer { maybe_head: None },
          )?;
        }
        self.sync_mls(conversation).await
      },
      WelcomeJoin::Rejected(error) => {
        tracing::warn!(conversation_id = %conversation, %error, "rejected welcome");
        self.welcome_handled(welcome)
      },
      WelcomeJoin::KeyPackageSpent => {
        // Noted before the welcome counts as handled, so the request is made even if posting it
        // fails now (`join_missing_groups` asks again).
        records::put_json(
          &self.store,
          Table::AppliedChanges,
          &rejoin_key(conversation),
          &RejoinRecord {
            requested_at_ms: 0,
            attempts: 0,
          },
        )?;
        self.welcome_handled(welcome)?;
        self.request_rejoin(conversation, welcome.epoch).await
      },
    }
  }

  /// Verifies and joins the group a welcome brings, with the directory it was verified against.
  /// Identities are pinned for everybody the welcome's tree holds, not only whom the server lists:
  /// somebody removed after the welcome was made is still in its tree, their removal commit next in
  /// the queue, while the server dropped them already (its membership goes after the MLS removal,
  /// e2ee.md §4.6). Every leaf is verified against its user's pinned identity either way.
  /// `maybe_founded_for`: the DM's other participants, when this device holds a group of one it
  /// founded for it, which the welcome's group replaces only if it is that DM's group, made by one
  /// of its participants (e2ee.md §4.6). A welcome that doesn't check out leaves the group as is.
  async fn join_welcome_group(
    &mut self,
    conversation: ConversationId,
    welcome: &MlsMessageResponse,
    maybe_founded_for: Option<&[UserId]>,
    is_rejoin: bool,
  ) -> Result<WelcomeJoin, CoreError> {
    // Pinned before the welcome is opened, which takes this device's key package: a network error
    // here leaves the welcome for the next try. A conversation the server doesn't let this user
    // read (left, removed, or a misrouted welcome) has no group to join.
    let members = match self.api.list_members(conversation).await {
      Ok(members) => members,
      Err(error) if error.is_not_found() || error.is_forbidden() => {
        return Ok(WelcomeJoin::Rejected(MlsError::UnexpectedMessage(
          "welcome for a conversation this user isn't in",
        )));
      },
      Err(error) => return Err(error.into()),
    };
    let me = self.user_id();
    let is_meeting_chat = self.is_meeting_chat_setup(conversation)?;
    let is_listed = members.members.iter().any(|member| member.user.id == me);
    self
      .pin_identities(members.members.iter().map(|member| member.user.id))
      .await?;
    if let Some(others) = maybe_founded_for {
      // The newest device lists of everybody the DM's group may hold, before the welcome is
      // opened: a revoked device must not be the one that replaces this device's group.
      let me = self.user_id();
      let maybe_importer = crate::imported::importer(&self.store);
      self
        .trusted_directory(others.iter().copied().chain([me]).chain(maybe_importer))
        .await?;
    }
    let stage = match maybe_founded_for {
      Some(_) => ConversationGroup::stage_join_replacing,
      None => ConversationGroup::stage_join,
    };
    let staged = match stage(
      &self.provider,
      welcome.payload.as_slice(),
      convert::conversation(conversation),
    ) {
      Ok(staged) => staged,
      // The key package is gone (deleted after it expired or was replaced, e2ee.md §4.3.1): the
      // members' tree holds this device's leaf, so it asks to be added back, unless the user is no
      // longer in the conversation (a welcome replayed or misrouted after leaving): the members
      // wouldn't answer, and the server would refuse the request (issue #395).
      Err(MlsError::NoMatchingKeyPackage) if !is_listed => {
        tracing::info!(conversation_id = %conversation, "welcome for a spent key package of a conversation this user isn't in; dropped");
        return Ok(WelcomeJoin::Rejected(MlsError::NoMatchingKeyPackage));
      },
      Err(MlsError::NoMatchingKeyPackage) => {
        tracing::warn!(conversation_id = %conversation, "welcome for a key package this device no longer holds; asking to be added back");
        return Ok(WelcomeJoin::KeyPackageSpent);
      },
      Err(error) => return Ok(WelcomeJoin::Rejected(error)),
    };
    let mut users = Vec::new();
    for user in staged.claimed_users()? {
      users.push(convert::user_from_crypto(user)?);
    }
    // Pinned above already, except somebody removed meanwhile.
    let directory = match self.pin_identities(users).await {
      Ok(directory) => directory,
      // openmls takes the key package while it decrypts the welcome, before the tree can be read,
      // so the welcome can't be opened a second time: this device's leaf is in the members' tree
      // but it has no group. It asks to be added back like a device that fell out (e2ee.md §4.6).
      Err(error) if error.is_transient() => {
        tracing::warn!(conversation_id = %conversation, %error, "welcome opened but not joined; asking to be added back");
        return Ok(WelcomeJoin::KeyPackageSpent);
      },
      Err(error) => return Err(error),
    };
    // A meeting chat's group needn't match this device's list (an invitee without a device, a guest
    // somebody admitted, a list changed on another device): `is_founded_by_organizer` below decides.
    if let Some(others) = maybe_founded_for.filter(|_| !is_meeting_chat) {
      let me = self.own_member();
      let maybe_importer = crate::imported::importer(&self.store);
      let checked = staged
        .verify(&directory)
        .and_then(|verified| check_dm_welcome(&verified, me, others, maybe_importer));
      if let Err(error) = checked {
        return Ok(WelcomeJoin::Rejected(error));
      }
    }
    let welcome_sender = match staged.sender() {
      Ok(sender) => sender,
      Err(error) => return Ok(WelcomeJoin::Rejected(error)),
    };
    // Back into a channel the user's devices knew strict: only from an admin of those roles, or on
    // the user's word (e2ee.md §4.6.2, "Falling out in a strict channel").
    // Boxed: the check may read the roster, which would add its size to every join's future.
    let away_lines =
      match Box::pin(self.check_strict_welcome(conversation, &staged, &directory, is_rejoin)).await {
        Ok(StrictWelcome::Open(lines)) => lines,
        Ok(StrictWelcome::Refused(error)) => return Ok(WelcomeJoin::Rejected(error)),
        // Opened already: be added back once the network is there, as for a failed pin.
        Err(error) if error.is_transient() => return Ok(WelcomeJoin::KeyPackageSpent),
        Err(error) => return Err(error),
      };
    let group = match staged.complete(&self.provider, &directory) {
      Ok(group) => group,
      Err(error) => return Ok(WelcomeJoin::Rejected(error)),
    };
    // A welcome or add-back into a group without the pinned anchor, with another founding or
    // below the floor: the device stays out (e2ee.md §4.6.5, "Stripping and replacing").
    match Box::pin(self.admit_anchor_entering(conversation, &group)).await {
      Ok(Ok(())) => {},
      Ok(Err(refusal)) => {
        group.delete(&self.provider)?;
        tracing::warn!(conversation_id = %conversation, %refusal, "welcome refused against the channel's anchor");
        return Ok(WelcomeJoin::Rejected(MlsError::UnexpectedMessage(
          "welcome into a group the channel's anchor pin refuses",
        )));
      },
      // Opened already: be added back once the network is there, as for a failed pin.
      Err(error) if error.is_transient() => {
        group.delete(&self.provider)?;
        return Ok(WelcomeJoin::KeyPackageSpent);
      },
      Err(error) => {
        group.delete(&self.provider)?;
        return Err(error);
      },
    }
    match self
      .is_founded_by_organizer(conversation, &group, &directory, Some(welcome_sender))
      .await
    {
      Ok(true) => {},
      Ok(false) => {
        tracing::warn!(conversation_id = %conversation, "welcome into a meeting chat group its organizer didn't found; dropped");
        // Opening the welcome stored the group.
        group.delete(&self.provider)?;
        return Ok(WelcomeJoin::Rejected(MlsError::UnexpectedMessage(
          "the meeting chat's group was not founded by its organizer",
        )));
      },
      // The welcome is opened already: like a failed pin, be added back once the network is there.
      Err(error) if error.is_transient() => {
        group.delete(&self.provider)?;
        return Ok(WelcomeJoin::KeyPackageSpent);
      },
      Err(error) => {
        group.delete(&self.provider)?;
        return Err(error);
      },
    };
    if maybe_founded_for.is_some() {
      // Only now that the join went through: a failed one leaves the founded group as it was.
      tracing::info!(conversation_id = %conversation, "joined the DM group that was founded first");
      self.give_up_founded_group(conversation)?;
    }
    Ok(WelcomeJoin::Joined(Box::new(JoinedWelcome {
      group,
      directory,
      sender: welcome_sender,
      away_lines,
    })))
  }

  /// Whether this device's group is already at or past the welcome's epoch.
  fn is_welcome_outdated(
    &mut self,
    conversation: ConversationId,
    welcome: &MlsMessageResponse,
  ) -> Result<bool, CoreError> {
    Ok(
      self
        .group(conversation)?
        .is_some_and(|group| welcome.epoch <= group.epoch()),
    )
  }

  /// Moves the welcome cursor past `welcome` once it has been joined or definitely rejected. Only
  /// then: a welcome skipped after a network error would be lost, and with it the conversation.
  fn welcome_handled(&mut self, welcome: &MlsMessageResponse) -> Result<(), CoreError> {
    if self.is_welcome_cursor_held {
      // Handled out of order (a catch-up's focused conversation): the in-order pass meets it
      // again and finds it outdated.
      return Ok(());
    }
    self.sync.maybe_welcome_cursor = Some(
      self
        .sync
        .maybe_welcome_cursor
        .map_or(welcome.id, |cursor| cursor.max(welcome.id)),
    );
    self.persist_sync()
  }

  /// Claims key packages for the user's devices that aren't in the group yet.
  pub(super) async fn claim_new_devices(
    &mut self,
    conversation: ConversationId,
    user: UserId,
    directory: &PinnedDirectory,
  ) -> Result<(Vec<Vec<u8>>, Vec<teamcraft_proto::DeviceId>), CoreError> {
    let claimed = match self
      .api
      .claim_key_packages(user, &ClaimKeyPackagesRequest::new(conversation))
      .await
    {
      Ok(claimed) => claimed,
      Err(error) if error.error_code() == Some(&teamcraft_proto::ErrorCode::KeyPackageExhausted) => {
        return Ok((Vec::new(), Vec::new()));
      },
      Err(error) => return Err(error.into()),
    };
    let usable = self.usable_key_packages(conversation, user, claimed.packages, directory)?;
    match usable.maybe_first_error {
      // An app from before the channel anchor can't be in an anchored channel (e2ee.md §4.6.5):
      // the adder is told that person has to update, before anything is sent.
      Some(MlsError::MustUpdate(_)) if usable.key_packages.is_empty() => Err(CoreError::MustUpdate {
        user,
        name: self.display_name(user)?,
      }),
      // Not one device of the user can be added: say why instead of doing nothing.
      Some(error) if usable.key_packages.is_empty() => Err(error.into()),
      _ => Ok((usable.key_packages, usable.recipients)),
    }
  }

  /// The claimed packages of `user`'s devices that aren't in the group yet and pass the checks a
  /// commit makes. A bad package (expired, revoked device, not the device or user the server says)
  /// is left out and logged, so one broken device doesn't keep its user's other devices out.
  pub(super) fn usable_key_packages(
    &mut self,
    conversation: ConversationId,
    user: UserId,
    claimed: Vec<teamcraft_proto::ClaimedKeyPackage>,
    directory: &PinnedDirectory,
  ) -> Result<UsablePackages, CoreError> {
    let in_group = self.group_device_ids(conversation)?;
    let group = self
      .groups
      .get(&conversation)
      .ok_or(CoreError::NoGroup(conversation))?;
    let mut usable = UsablePackages::default();
    // The server claims for every device of the user, including ones already in the group (and
    // this device); those packages are wasted (crate README: server gaps).
    for package in claimed {
      if in_group.contains(&package.device_id) {
        continue;
      }
      let bytes = package.key_package.into_vec();
      match group.check_key_package(&self.provider, &bytes, directory) {
        Ok(member)
          if member.user_id == convert::user(user)
            && member.device_id == convert::device(package.device_id) =>
        {
          usable.recipients.push(package.device_id);
          usable.key_packages.push(bytes);
        },
        Ok(_) => {
          tracing::warn!(conversation_id = %conversation, device_id = %package.device_id, "skipped a key package of another device");
          usable
            .maybe_first_error
            .get_or_insert(MlsError::UnexpectedMessage("key package of another device"));
        },
        Err(error) => {
          tracing::warn!(conversation_id = %conversation, device_id = %package.device_id, %error, "skipped an invalid key package");
          usable.maybe_first_error.get_or_insert(error);
        },
      }
    }
    Ok(usable)
  }
}

#[cfg(test)]
mod tests {
  use teamcraft_proto::Snowflake;

  use super::*;
  use teamcraft_proto::DeviceId;

  const ME: i64 = 10;
  const BOB: i64 = 20;
  const CAROL: i64 = 30;
  const IMPORTER: i64 = 40;
  const MY_PHONE: i64 = 1;
  const MY_LAPTOP: i64 = 2;
  const BOB_PHONE: i64 = 3;
  const CAROL_PHONE: i64 = 4;
  const IMPORTER_DEVICE: i64 = 5;

  mod dm_welcome {
    use super::*;

    #[test]
    fn the_other_participants_welcome_checks_out() {
      let welcome = welcome_of(
        &[member(ME, MY_PHONE), member(BOB, BOB_PHONE)],
        member(BOB, BOB_PHONE),
      );
      assert!(check_dm_welcome(&welcome, member(ME, MY_PHONE), &[user(BOB)], None).is_ok());
    }

    #[test]
    fn another_device_of_the_user_may_have_made_it() {
      let welcome = welcome_of(
        &[
          member(ME, MY_PHONE),
          member(ME, MY_LAPTOP),
          member(BOB, BOB_PHONE),
        ],
        member(ME, MY_LAPTOP),
      );
      assert!(check_dm_welcome(&welcome, member(ME, MY_PHONE), &[user(BOB)], None).is_ok());
    }

    #[test]
    fn a_tree_with_someone_else_is_refused() {
      let welcome = welcome_of(
        &[
          member(ME, MY_PHONE),
          member(BOB, BOB_PHONE),
          member(CAROL, CAROL_PHONE),
        ],
        member(BOB, BOB_PHONE),
      );
      assert!(check_dm_welcome(&welcome, member(ME, MY_PHONE), &[user(BOB)], None).is_err());
    }

    #[test]
    fn a_tree_without_a_participant_is_refused() {
      let welcome = welcome_of(
        &[member(ME, MY_PHONE), member(CAROL, CAROL_PHONE)],
        member(CAROL, CAROL_PHONE),
      );
      assert!(check_dm_welcome(&welcome, member(ME, MY_PHONE), &[user(BOB)], None).is_err());
      let group_dm = welcome_of(
        &[member(ME, MY_PHONE), member(BOB, BOB_PHONE)],
        member(BOB, BOB_PHONE),
      );
      assert!(check_dm_welcome(&group_dm, member(ME, MY_PHONE), &[user(BOB), user(CAROL)], None).is_err());
    }

    #[test]
    fn a_tree_without_this_device_is_refused() {
      let welcome = welcome_of(
        &[member(ME, MY_LAPTOP), member(BOB, BOB_PHONE)],
        member(BOB, BOB_PHONE),
      );
      assert!(check_dm_welcome(&welcome, member(ME, MY_PHONE), &[user(BOB)], None).is_err());
    }

    #[test]
    fn the_import_account_of_the_policy_may_have_made_it() {
      let welcome = welcome_of(
        &[
          member(ME, MY_PHONE),
          member(BOB, BOB_PHONE),
          member(IMPORTER, IMPORTER_DEVICE),
        ],
        member(IMPORTER, IMPORTER_DEVICE),
      );
      let me = member(ME, MY_PHONE);
      assert!(check_dm_welcome(&welcome, me, &[user(BOB)], Some(user(IMPORTER))).is_ok());
      // Anybody else is somebody the DM isn't for.
      assert!(check_dm_welcome(&welcome, me, &[user(BOB)], None).is_err());
      assert!(check_dm_welcome(&welcome, me, &[user(BOB)], Some(user(CAROL))).is_err());
      // Bob has no device yet: the import account adds him later.
      let without_bob = welcome_of(
        &[member(ME, MY_PHONE), member(IMPORTER, IMPORTER_DEVICE)],
        member(IMPORTER, IMPORTER_DEVICE),
      );
      assert!(check_dm_welcome(&without_bob, me, &[user(BOB)], Some(user(IMPORTER))).is_ok());
      // Nobody else comes in with it, and only a welcome the import account made may lack him.
      let with_carol = welcome_of(
        &[
          member(ME, MY_PHONE),
          member(CAROL, CAROL_PHONE),
          member(IMPORTER, IMPORTER_DEVICE),
        ],
        member(IMPORTER, IMPORTER_DEVICE),
      );
      assert!(check_dm_welcome(&with_carol, me, &[user(BOB)], Some(user(IMPORTER))).is_err());
      let bobs_without_bob = welcome_of(
        &[member(ME, MY_PHONE), member(IMPORTER, IMPORTER_DEVICE)],
        member(ME, MY_LAPTOP),
      );
      assert!(check_dm_welcome(&bobs_without_bob, me, &[user(BOB)], Some(user(IMPORTER))).is_err());
    }

    #[test]
    fn a_welcome_this_device_made_itself_is_refused() {
      let welcome = welcome_of(
        &[member(ME, MY_PHONE), member(BOB, BOB_PHONE)],
        member(ME, MY_PHONE),
      );
      assert!(check_dm_welcome(&welcome, member(ME, MY_PHONE), &[user(BOB)], None).is_err());
    }
  }

  fn welcome_of(members: &[GroupMember], sender: GroupMember) -> VerifiedWelcome {
    VerifiedWelcome {
      members: members.to_vec(),
      sender,
    }
  }

  fn member(user_id: i64, device_id: i64) -> GroupMember {
    GroupMember {
      user_id: convert::user(user(user_id)),
      device_id: convert::device(DeviceId::from_snowflake(Snowflake::new(device_id).unwrap())),
    }
  }

  fn user(id: i64) -> UserId {
    UserId::from_snowflake(Snowflake::new(id).unwrap())
  }
}
