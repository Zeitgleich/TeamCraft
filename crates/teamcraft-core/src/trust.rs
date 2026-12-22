//! Trust decisions the crypto layer asks for: whose identity keys are pinned, and who may change a
//! group's membership.

use std::collections::{BTreeMap, HashSet};

use teamcraft_crypto::calendar::{CaldavPolicy, HeldCaldavPolicy};
use teamcraft_crypto::channel_anchor::{Judged, Standing};
use teamcraft_crypto::device_list::VerifiedDeviceList;
use teamcraft_crypto::identity::{IdentityPublicKey, VerifiedDevice};
use teamcraft_crypto::ids as crypto;
use teamcraft_crypto::membership::{IdentityDirectory, MembershipAction, MembershipAuthority};
use teamcraft_proto::{AdminSelfJoin, CalendarCaldavPolicy, UserId};

use crate::account_data::AccountData;
use crate::convert;
use crate::records::PinnedIdentity;

/// Identity keys this device trusts: pinned on first use (e2ee.md §3), overridden by the keys the
/// verified admin roster vouches for. A key the server changed later is *not* used until the user
/// accepts the change.
pub(crate) struct PinnedDirectory {
  keys: BTreeMap<crypto::UserId, IdentityPublicKey>,
  /// Keys replaced by the ones above (e2ee.md §6.7).
  retired: BTreeMap<crypto::UserId, Vec<IdentityPublicKey>>,
  /// The newest verified device list per user. A user without one never published a list (older
  /// clients); their certified devices are accepted as before.
  device_lists: BTreeMap<crypto::UserId, VerifiedDeviceList>,
  /// Users the server lists as meeting guests (e2ee.md §4.6, "Meeting guests").
  guests: HashSet<crypto::UserId>,
}

/// Who may change a group's membership (e2ee.md §4.6, admin.md §2.3):
///
/// - current members of the MLS group: channel roles are signed (e2ee.md §4.6.1,
///   [`crate::channel_roles`]) but don't decide commits yet, so every member counts as allowed to
///   manage members, also to add an admin, until channels from before signed roles are signed
///   (security review A11),
/// - workspace owners and admins from the verified roster who aren't members, for any change
///   except bringing an owner or admin into a conversation that isn't an open public channel:
///   themselves or another one alike, as the policy's `admin_self_join` says (admin.md §2.4,
///   issue #816).
pub(crate) struct WorkspaceAuthority {
  members: HashSet<crypto::UserId>,
  /// Owners and admins of the fresh verified roster: who acts with an admin's authority, and who
  /// counts as an admin being let in.
  admins: HashSet<crypto::UserId>,
  /// Meeting guests are members of the group but manage nobody (e2ee.md §4.6, "Meeting guests").
  guests: HashSet<crypto::UserId>,
  /// In a meeting chat: the users the signed roster vouches for. Anybody else in the group is
  /// treated as a guest, whatever the server says their kind is.
  maybe_vouched_in_meeting: Option<HashSet<crypto::UserId>>,
  /// In a meeting chat: the admitters the organizer signed (#1103). Though the roster doesn't
  /// vouch for them, they let people in and take the guests out again.
  meeting_admitters: HashSet<crypto::UserId>,
  self_join: AdminSelfJoin,
  is_public_channel: bool,
  /// The admins of the channel's signed role log (e2ee.md §4.6.1), once anything is signed for it;
  /// `None` for a channel from before signed roles, which keeps the rule "every member".
  maybe_signed_channel_admins: Option<HashSet<crypto::UserId>>,
  /// Decides like clients before v1.0.9, which held only an admin's own self-join to the policy.
  /// Only for tests of how this version takes such members' commits.
  is_before_v1_0_9: bool,
  /// The version of the verified roster `admins` comes from, and whether it is fresh: what a
  /// workspace signer of a channel anchor is judged on (e2ee.md §4.6.5, check 4, D4).
  maybe_roster: Option<RosterStanding>,
  /// In a space's members group (docs/calendar.md §5.2): the users the signed roster vouches for.
  /// Only they get in, by themselves or added by a member; nobody else manages anybody.
  maybe_vouched_in_space: Option<HashSet<crypto::UserId>>,
  /// In a space-wide meeting's chat (docs/calendar.md §6.5): who may be added by anybody, and who
  /// adds the others.
  maybe_space_meeting: Option<SpaceMeetingAdds>,
  /// The verified policy's `calendar_caldav`; `None` without one (docs/calendar.md §5.1).
  maybe_calendar_caldav: Option<HeldCaldavPolicy>,
  /// The admins' tenures this device recorded, to judge a signer as of an older roster version.
  admin_tenures: Vec<TenureSpan>,
  /// Whether the tenures go back to the start of the roster log.
  is_tenure_history_complete: bool,
}

/// One admin tenure: from the roster version that began it to the one that ended it.
#[derive(Clone, Copy, Debug)]
struct TenureSpan {
  user: crypto::UserId,
  maybe_from_version: Option<u64>,
  maybe_until_version: Option<u64>,
}

/// The verified roster behind [`WorkspaceAuthority`]'s admins.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RosterStanding {
  pub(crate) version: u64,
  /// The roster is younger than `workspace_max_age` (a stale one grants no admin authority).
  pub(crate) is_fresh: bool,
}

impl PinnedDirectory {
  pub(crate) fn new(pinned: &BTreeMap<UserId, PinnedIdentity>, roster: &BTreeMap<UserId, [u8; 32]>) -> Self {
    let mut keys: BTreeMap<crypto::UserId, IdentityPublicKey> = pinned
      .iter()
      .map(|(user, identity)| {
        (
          convert::user(*user),
          IdentityPublicKey::from_bytes(identity.public_key),
        )
      })
      .collect();
    for (user, key) in roster {
      keys.insert(convert::user(*user), IdentityPublicKey::from_bytes(*key));
    }
    Self {
      keys,
      retired: BTreeMap::new(),
      device_lists: BTreeMap::new(),
      guests: HashSet::new(),
    }
  }

  /// The keys the user's devices stopped trusting, for the groups that still hold a device of one.
  pub(crate) fn with_retired_keys(mut self, data: &AccountData) -> Self {
    for user in data.retired_keys.keys().filter_map(|user| user.parse().ok()) {
      let keys = data.retired_keys_of(user);
      self.retired.insert(
        convert::user(user),
        keys.into_iter().map(IdentityPublicKey::from_bytes).collect(),
      );
    }
    self
  }

  pub(crate) fn with_guests(mut self, guests: impl IntoIterator<Item = UserId>) -> Self {
    self.guests = guests.into_iter().map(convert::user).collect();
    self
  }

  pub(crate) fn with_device_lists(mut self, lists: impl IntoIterator<Item = VerifiedDeviceList>) -> Self {
    for list in lists {
      self.device_lists.insert(list.user_id(), list);
    }
    self
  }

  pub(crate) fn device_list(&self, user: crypto::UserId) -> Option<&VerifiedDeviceList> {
    self.device_lists.get(&user)
  }
}

impl IdentityDirectory for PinnedDirectory {
  fn pinned_identity(&self, user_id: crypto::UserId) -> Option<IdentityPublicKey> {
    self.keys.get(&user_id).copied()
  }

  fn retired_identities(&self, user_id: crypto::UserId) -> Vec<IdentityPublicKey> {
    self.retired.get(&user_id).cloned().unwrap_or_default()
  }

  fn is_active_device(&self, device: &VerifiedDevice) -> bool {
    self
      .device_lists
      .get(&device.user_id())
      .is_none_or(|list| list.is_active(device))
  }

  fn is_listed_device(&self, device: &VerifiedDevice) -> bool {
    self
      .device_lists
      .get(&device.user_id())
      .is_some_and(|list| list.is_active(device))
  }

  fn is_guest(&self, user_id: crypto::UserId) -> bool {
    self.guests.contains(&user_id)
  }

  /// This device holds only the newest verified list of each user. `Newest`: that list, which must
  /// be at least `list_version` (`0`: any). `AsNamed`: a device the newest list still names was on
  /// the named one too; a revoked one may have been revoked before it, which this device can't
  /// tell, so it grants nothing (the anchor only grants).
  fn device_listing(&self, device: &VerifiedDevice, list_version: u64, judged: Judged) -> Standing {
    let Some(list) = self.device_lists.get(&device.user_id()) else {
      return Standing::Unknown;
    };
    if list.sequence() < list_version {
      return Standing::Unknown;
    }
    let is_revoked = list.is_revoked(device.device_id());
    match (list.is_active(device), is_revoked, judged) {
      (true, false, _) => Standing::Confirmed,
      (_, true, Judged::Newest) => Standing::Refused,
      _ => Standing::Unknown,
    }
  }
}

impl WorkspaceAuthority {
  pub(crate) fn new(
    members: impl IntoIterator<Item = crypto::UserId>,
    admins: impl IntoIterator<Item = UserId>,
    self_join: AdminSelfJoin,
  ) -> Self {
    Self {
      members: members.into_iter().collect(),
      admins: admins.into_iter().map(convert::user).collect(),
      guests: HashSet::new(),
      maybe_vouched_in_meeting: None,
      meeting_admitters: HashSet::new(),
      self_join,
      is_public_channel: false,
      maybe_signed_channel_admins: None,
      is_before_v1_0_9: false,
      maybe_roster: None,
      maybe_vouched_in_space: None,
      maybe_space_meeting: None,
      maybe_calendar_caldav: None,
      admin_tenures: Vec::new(),
      is_tenure_history_complete: false,
    }
  }

  /// The admin tenures the device recorded, so a team calendar's protection change is judged as of
  /// the roster version it names (docs/calendar.md §5.1), also on a newer roster.
  pub(crate) fn with_admin_tenures(mut self, history: &crate::workspace::AdminHistory) -> Self {
    self.admin_tenures = history
      .tenures
      .iter()
      .map(|tenure| TenureSpan {
        user: convert::user(tenure.user_id),
        maybe_from_version: tenure.maybe_from_version,
        maybe_until_version: tenure.maybe_until.as_ref().map(|until| until.version),
      })
      .collect();
    self.is_tenure_history_complete = history.is_complete;
    self
  }

  /// A space's members group (docs/calendar.md §5.2): its members are the space's members who
  /// aren't guests, and only the signed roster says who isn't one (e2ee.md §4.3). A user it
  /// vouches for may add themselves or be added; anybody else is neither added nor manages.
  pub(crate) fn for_space_members(mut self, vouched: impl IntoIterator<Item = UserId>) -> Self {
    self.maybe_vouched_in_space = Some(vouched.into_iter().map(convert::user).collect());
    self
  }

  /// For a space-wide meeting's chat (docs/calendar.md §6.5): joiners of the space are added by
  /// the organizer's or a host's device, so an add is taken only of somebody `vouched` (the signed
  /// roster's members), or by one of `letting_in` (the verified hosts and the organizer's signed
  /// admitters, who let guests in from the lobby). An empty roster vouches for nobody and changes
  /// nothing, as in [`Self::for_meeting_chat`].
  pub(crate) fn for_space_meeting(
    mut self,
    vouched: impl IntoIterator<Item = UserId>,
    letting_in: impl IntoIterator<Item = UserId>,
  ) -> Self {
    let vouched: HashSet<crypto::UserId> = vouched.into_iter().map(convert::user).collect();
    if !vouched.is_empty() {
      self.maybe_space_meeting = Some(SpaceMeetingAdds {
        vouched,
        letting_in: letting_in.into_iter().map(convert::user).collect(),
      });
    }
    self
  }

  /// The verified policy's rule for making calendars readable by the server, which team calendar
  /// protection commits are held to. A value this version doesn't know allows nothing.
  /// `version`: the verified policy's version, which protection changes name (crypto review 2,
  /// point 3); 0 while no policy is verified, which holds none.
  pub(crate) fn with_calendar_caldav(mut self, policy: &CalendarCaldavPolicy, version: u64) -> Self {
    self.maybe_calendar_caldav = (version > 0).then(|| HeldCaldavPolicy {
      version,
      policy: caldav_policy(policy),
    });
    self
  }

  /// The verified roster the admins come from. Without one, nobody is a workspace signer of an
  /// anchor (`Unknown`).
  pub(crate) fn with_roster(mut self, roster: RosterStanding) -> Self {
    self.maybe_roster = Some(roster);
    self
  }

  /// The group's meeting guests: they are not allowed to change anybody's membership but their own.
  pub(crate) fn with_guests(mut self, guests: impl IntoIterator<Item = UserId>) -> Self {
    self.guests = guests.into_iter().map(convert::user).collect();
    self
  }

  /// For a meeting chat: only users in `vouched` (the signed roster's members) may manage anybody
  /// else's membership; everybody else in the group is a guest. An empty roster vouches for nobody
  /// and changes nothing (an instance without a roster keeps the old rule).
  pub(crate) fn for_meeting_chat(mut self, vouched: impl IntoIterator<Item = UserId>) -> Self {
    let vouched: HashSet<crypto::UserId> = vouched.into_iter().map(convert::user).collect();
    if !vouched.is_empty() {
      self.maybe_vouched_in_meeting = Some(vouched);
    }
    self
  }

  /// For a meeting chat: the admitters the organizer signed and this device verified, in force at
  /// the commit's time (e2ee.md §4.6, "Meeting guests"). They may add people, and remove guests
  /// besides themselves, also where the roster doesn't vouch for them.
  pub(crate) fn with_meeting_admitters(mut self, admitters: impl IntoIterator<Item = UserId>) -> Self {
    self.meeting_admitters = admitters.into_iter().map(convert::user).collect();
    self
  }

  /// A public, unarchived channel: members joining by themselves is fine.
  pub(crate) fn for_public_channel(mut self, is_public_channel: bool) -> Self {
    self.is_public_channel = is_public_channel;
    self
  }

  /// The channel's signed admins. From then on, under `owner_approval`, a member lets an admin in
  /// only if it is one of them (e2ee.md §4.6.1, issue #380). Pass `None` while nothing is signed
  /// for the channel: it keeps the rule of before, so a channel nobody signed yet doesn't refuse
  /// every approval. An empty list isn't that: during an unverified stretch of the log nobody counts.
  pub(crate) fn with_signed_channel_admins(
    mut self,
    maybe_admins: Option<impl IntoIterator<Item = UserId>>,
  ) -> Self {
    self.maybe_signed_channel_admins =
      maybe_admins.map(|admins| admins.into_iter().map(convert::user).collect());
    self
  }

  /// Tests of mixed versions only: decide like clients before v1.0.9 (issue #816).
  pub(crate) fn like_before_v1_0_9(mut self, is_before_v1_0_9: bool) -> Self {
    self.is_before_v1_0_9 = is_before_v1_0_9;
    self
  }
}

impl MembershipAuthority for WorkspaceAuthority {
  fn is_authorized(
    &self,
    actor: crypto::UserId,
    _conversation_id: crypto::ConversationId,
    action: &MembershipAction,
  ) -> bool {
    if let Some(vouched) = &self.maybe_vouched_in_space {
      return space_members_may(vouched, &self.admins, actor, action);
    }
    if let Some(adds) = &self.maybe_space_meeting
      && let MembershipAction::AddUser { user_id, .. } = *action
      && !adds.vouched.contains(&user_id)
      && !adds.letting_in.contains(&actor)
    {
      return false;
    }
    let is_unvouched = self
      .maybe_vouched_in_meeting
      .as_ref()
      .is_some_and(|vouched| !vouched.contains(&actor));
    if self.guests.contains(&actor) || is_unvouched {
      // A guest is never an admitter, whatever a list says.
      let is_admitter = !self.guests.contains(&actor) && self.meeting_admitters.contains(&actor);
      return match *action {
        MembershipAction::RemoveUser { user_id } | MembershipAction::RemoveDevice { user_id, .. } => {
          user_id == actor || (is_admitter && self.guests.contains(&user_id))
        },
        MembershipAction::AddUser { .. } => is_admitter,
      };
    }
    if self.members.contains(&actor) {
      return self.member_may(actor, action);
    }
    // Anyone the server let into a public channel may add themselves (and only themselves).
    if self.is_public_channel
      && matches!(action, MembershipAction::AddUser { user_id, .. } if *user_id == actor)
    {
      return true;
    }
    if !self.admins.contains(&actor) {
      return false;
    }
    match action {
      MembershipAction::AddUser { user_id, .. } if self.lets_an_admin_in(actor, *user_id) => {
        match self.self_join {
          AdminSelfJoin::Visible => true,
          // Under `owner_approval` the admin asks instead and a channel owner adds them with an
          // ordinary member's commit (admin.md §2.4.1): neither their own self-join nor another
          // admin's signed addition of them is ever committed.
          AdminSelfJoin::OwnerApproval | AdminSelfJoin::Disabled | AdminSelfJoin::Unknown(_) => false,
        }
      },
      // Anybody else, or a removal: an admin's change for the members to commit (admin.md §2.2).
      _ => true,
    }
  }

  /// A workspace owner or admin of the verified roster (e2ee.md §4.6.5, check 4, D4). This device
  /// holds the newest roster only: `Newest` asks that it is fresh and names them, at or above
  /// `roster_version`; `AsNamed` takes a signer the newest roster still names (a demoted one may
  /// have been an admin then, which this device can't tell: `Unknown`, granting nothing).
  fn workspace_signer(&self, user_id: crypto::UserId, roster_version: u64, judged: Judged) -> Standing {
    let Some(roster) = self.maybe_roster else {
      return Standing::Unknown;
    };
    if roster.version < roster_version || !roster.is_fresh {
      return Standing::Unknown;
    }
    match (self.admins.contains(&user_id), judged) {
      (true, _) => Standing::Confirmed,
      (false, Judged::Newest) => Standing::Refused,
      (false, Judged::AsNamed) => Standing::Unknown,
    }
  }

  /// Space admins aren't signed facts (e2ee.md §4.6, "Moderators, members, space admins …"): only
  /// a workspace owner or admin of the fresh verified roster counts as one for a team calendar's
  /// protection (docs/calendar.md §5.1), so the server can't make anybody one.
  ///
  /// Judged as of `roster_version`, the one the change names: on that roster by the admins it
  /// lists, on a newer one by the tenures recorded (an admin demoted since still counts for what
  /// they signed before), never on an older one (`Unknown`: read the roster first).
  /// Any member the signed roster vouches for may make a group calendar readable (docs/calendar.md
  /// §5.1): judged on the roster the change names or a newer one. On a newer one a member it still
  /// vouches for counts; one it doesn't may have been vouched for at the named version, which this
  /// device can't tell (`Unknown`: it asks to be added back rather than fork).
  fn calendar_member(
    &self,
    user_id: crypto::UserId,
    _scope: teamcraft_crypto::calendar::CalendarScope,
    roster_version: u64,
  ) -> Standing {
    let (Some(roster), Some(vouched)) = (
      self.maybe_roster.filter(|roster| roster.is_fresh),
      &self.maybe_vouched_in_space,
    ) else {
      return Standing::Unknown;
    };
    if roster_version > roster.version {
      return Standing::Unknown;
    }
    match (vouched.contains(&user_id), roster_version == roster.version) {
      (true, _) => Standing::Confirmed,
      (false, true) => Standing::Refused,
      (false, false) => Standing::Unknown,
    }
  }

  fn calendar_admin(
    &self,
    user_id: crypto::UserId,
    _scope: teamcraft_crypto::calendar::CalendarScope,
    roster_version: u64,
  ) -> Standing {
    let Some(roster) = self.maybe_roster.filter(|roster| roster.is_fresh) else {
      return Standing::Unknown;
    };
    if roster_version > roster.version {
      return Standing::Unknown;
    }
    if roster_version == roster.version {
      return if self.admins.contains(&user_id) {
        Standing::Confirmed
      } else {
        Standing::Refused
      };
    }
    let was_admin_then = self.admin_tenures.iter().any(|tenure| {
      tenure.user == user_id
        && tenure
          .maybe_from_version
          .is_none_or(|from| from <= roster_version)
        && tenure
          .maybe_until_version
          .is_none_or(|until| roster_version < until)
    });
    match (was_admin_then, self.is_tenure_history_complete) {
      (true, _) => Standing::Confirmed,
      (false, true) => Standing::Refused,
      (false, false) => Standing::Unknown,
    }
  }

  fn calendar_caldav(&self) -> Option<HeldCaldavPolicy> {
    self.maybe_calendar_caldav
  }
}

/// The signed policy's `calendar_caldav` as the crypto layer judges it; a value this version
/// doesn't know allows nothing.
pub(crate) fn caldav_policy(policy: &CalendarCaldavPolicy) -> CaldavPolicy {
  match policy {
    CalendarCaldavPolicy::Allowed => CaldavPolicy::Allowed,
    CalendarCaldavPolicy::TeamCalendarsOnly => CaldavPolicy::TeamCalendarsOnly,
    CalendarCaldavPolicy::Forbidden | CalendarCaldavPolicy::Unknown(_) => CaldavPolicy::Forbidden,
  }
}

/// The add rule of a space-wide meeting's chat ([`WorkspaceAuthority::for_space_meeting`]).
struct SpaceMeetingAdds {
  vouched: HashSet<crypto::UserId>,
  letting_in: HashSet<crypto::UserId>,
}

/// A change in a space's members group: anybody vouched for joins or is added (never a guest), a
/// member leaves on their own, and workspace owners and admins remove leavers and guests
/// (docs/calendar.md §9.3). Nobody else removes anybody: the server's word that someone left the
/// space is a hint.
fn space_members_may(
  vouched: &HashSet<crypto::UserId>,
  admins: &HashSet<crypto::UserId>,
  actor: crypto::UserId,
  action: &MembershipAction,
) -> bool {
  match *action {
    MembershipAction::AddUser { user_id, .. } => vouched.contains(&actor) && vouched.contains(&user_id),
    MembershipAction::RemoveUser { user_id } | MembershipAction::RemoveDevice { user_id, .. } => {
      user_id == actor || admins.contains(&actor)
    },
  }
}

impl WorkspaceAuthority {
  /// A member's change: anything, except bringing a workspace admin into a private channel whose
  /// roles are signed while the policy asks for an owner's approval: that takes a signed channel
  /// admin (admin.md §2.4.1). The server's member list never decides it.
  fn member_may(&self, actor: crypto::UserId, action: &MembershipAction) -> bool {
    let MembershipAction::AddUser { user_id, .. } = action else {
      return true;
    };
    let Some(signed_admins) = &self.maybe_signed_channel_admins else {
      return true;
    };
    let is_admin_added = self.admins.contains(user_id);
    let needs_owner = self.self_join == AdminSelfJoin::OwnerApproval && !self.is_public_channel;
    !(is_admin_added && needs_owner) || signed_admins.contains(&actor)
  }

  /// Whether `actor`, an admin who isn't a member, adding `target` lets an admin in without the
  /// members: their own self-join, or another admin's addition of them, so two admins can't add
  /// each other around the policy (issue #816). `admin_self_join` decides those (admin.md §2.4).
  /// An open public channel is anybody's to join.
  fn lets_an_admin_in(&self, actor: crypto::UserId, target: crypto::UserId) -> bool {
    if self.is_public_channel {
      return false;
    }
    target == actor || (!self.is_before_v1_0_9 && self.admins.contains(&target))
  }
}

#[cfg(test)]
mod tests {
  use teamcraft_crypto::membership::HistoryShare;
  use teamcraft_proto::{Id, Snowflake};

  use super::*;

  /// docs/calendar.md §5.1 (follow-up of crypto review 2): a team calendar's protection change is
  /// judged as of the roster version it names, so an admin demoted since counts for what they
  /// signed before on a device holding the newer roster, and a newer version than held is unknown.
  #[test]
  fn a_space_admin_is_judged_as_of_the_roster_version_named() {
    use crate::workspace::{AdminHistory, AdminTenure, TenureEnd};
    let current = UserId::from_snowflake(Snowflake::new(1).unwrap());
    let demoted = UserId::from_snowflake(Snowflake::new(2).unwrap());
    let space = crypto::SpaceId::new(9);
    let tenure = |user: UserId, from: u64, maybe_until: Option<u64>| AdminTenure {
      user_id: user,
      identity_key: teamcraft_proto::Base64Bytes::new(vec![0; 32]),
      is_owner: false,
      maybe_from_ms: None,
      maybe_from_version: Some(from),
      maybe_until: maybe_until.map(|version| TenureEnd {
        version,
        maybe_at_ms: None,
      }),
    };
    let history = AdminHistory {
      is_complete: true,
      tenures: vec![tenure(current, 1, None), tenure(demoted, 1, Some(5))],
      ..AdminHistory::default()
    };
    let authority = WorkspaceAuthority::new(Vec::new(), [current], AdminSelfJoin::Visible)
      .with_roster(RosterStanding {
        version: 5,
        is_fresh: true,
      })
      .with_admin_tenures(&history);
    let (current, demoted) = (convert::user(current), convert::user(demoted));
    assert_eq!(
      authority.calendar_admin(
        demoted,
        teamcraft_crypto::calendar::CalendarScope::Space { space_id: space },
        4
      ),
      Standing::Confirmed
    );
    assert_eq!(
      authority.calendar_admin(
        demoted,
        teamcraft_crypto::calendar::CalendarScope::Space { space_id: space },
        5
      ),
      Standing::Refused
    );
    assert_eq!(
      authority.calendar_admin(
        current,
        teamcraft_crypto::calendar::CalendarScope::Space { space_id: space },
        5
      ),
      Standing::Confirmed
    );
    assert_eq!(
      authority.calendar_admin(
        current,
        teamcraft_crypto::calendar::CalendarScope::Space { space_id: space },
        6
      ),
      Standing::Unknown
    );
    let partial = AdminHistory {
      is_complete: false,
      ..history
    };
    let authority = authority.with_admin_tenures(&partial);
    assert_eq!(
      authority.calendar_admin(
        crypto::UserId::new(3),
        teamcraft_crypto::calendar::CalendarScope::Space { space_id: space },
        4
      ),
      Standing::Unknown
    );
  }

  /// e2ee.md §4.6.5, check 4 and D4: a workspace signer of an anchor is an admin of a fresh roster
  /// at least as new as the one named; nothing is known without a roster.
  #[test]
  fn a_workspace_signer_needs_a_fresh_roster_that_names_them() {
    let admin = UserId::from_snowflake(Snowflake::new(1).unwrap());
    let (admin_id, member) = (convert::user(admin), crypto::UserId::new(2));
    let fresh = RosterStanding {
      version: 5,
      is_fresh: true,
    };
    let authority = WorkspaceAuthority::new([member], [admin], AdminSelfJoin::Visible);
    assert_eq!(
      authority.workspace_signer(admin_id, 5, Judged::Newest),
      Standing::Unknown
    );
    let authority = authority.with_roster(fresh);
    assert_eq!(
      authority.workspace_signer(admin_id, 5, Judged::Newest),
      Standing::Confirmed
    );
    assert_eq!(
      authority.workspace_signer(admin_id, 0, Judged::AsNamed),
      Standing::Confirmed
    );
    assert_eq!(
      authority.workspace_signer(member, 5, Judged::Newest),
      Standing::Refused
    );
    assert_eq!(
      authority.workspace_signer(member, 3, Judged::AsNamed),
      Standing::Unknown
    );
    // A roster newer than this device's can't be checked yet.
    assert_eq!(
      authority.workspace_signer(admin_id, 6, Judged::Newest),
      Standing::Unknown
    );
    let stale =
      WorkspaceAuthority::new([member], [admin], AdminSelfJoin::Visible).with_roster(RosterStanding {
        version: 5,
        is_fresh: false,
      });
    assert_eq!(
      stale.workspace_signer(admin_id, 5, Judged::Newest),
      Standing::Unknown
    );
  }

  /// Issue #380: under `owner_approval` in a channel with signed roles, only a signed admin lets
  /// an admin in; everything else a member does is unchanged. Nothing signed: every member, as before.
  #[test]
  fn signed_channel_roles_decide_who_lets_an_admin_in() {
    let (owner, member, guest_admin_target) = (
      crypto::UserId::new(1),
      crypto::UserId::new(2),
      UserId::from_snowflake(Snowflake::new(3).unwrap()),
    );
    let conversation = crypto::ConversationId::new(9);
    let add = |user| MembershipAction::AddUser {
      user_id: user,
      history: HistoryShare::FromJoin,
    };
    let admin_target = convert::user(guest_admin_target);
    let owner_user = UserId::from_snowflake(Snowflake::new(1).unwrap());
    let authority = |policy, signed: Option<Vec<UserId>>| {
      WorkspaceAuthority::new([owner, member], [guest_admin_target], policy)
        .with_signed_channel_admins(signed)
    };

    // Signed: the owner may, a member (the server's "owner" included) may not.
    let signed = authority(AdminSelfJoin::OwnerApproval, Some(vec![owner_user]));
    assert!(signed.is_authorized(owner, conversation, &add(admin_target)));
    assert!(!signed.is_authorized(member, conversation, &add(admin_target)));
    // An unverified stretch of the log: the channel is still signed, and nobody counts (e2ee.md
    // §4.6.1, "Reading the log late"). Not the rule of an unsigned channel, where every member may.
    let stretch = authority(AdminSelfJoin::OwnerApproval, Some(Vec::new()));
    assert!(!stretch.is_authorized(owner, conversation, &add(admin_target)));
    assert!(!stretch.is_authorized(member, conversation, &add(admin_target)));
    assert!(stretch.is_authorized(member, conversation, &add(crypto::UserId::new(7))));
    // Everything else a member does is untouched: ordinary adds, removals.
    assert!(signed.is_authorized(member, conversation, &add(crypto::UserId::new(7))));
    assert!(signed.is_authorized(
      member,
      conversation,
      &MembershipAction::RemoveUser { user_id: owner }
    ));
    // Nothing signed (a channel from before): every member, so no approval is refused.
    let legacy = authority(AdminSelfJoin::OwnerApproval, None);
    assert!(legacy.is_authorized(member, conversation, &add(admin_target)));
    // An empty signed snapshot still counts as signed: nobody is admin.
    let none = authority(AdminSelfJoin::OwnerApproval, Some(Vec::new()));
    assert!(!none.is_authorized(owner, conversation, &add(admin_target)));
    // Other policies and public channels don't ask for an owner.
    let visible = authority(AdminSelfJoin::Visible, Some(vec![owner_user]));
    assert!(visible.is_authorized(member, conversation, &add(admin_target)));
    let public = authority(AdminSelfJoin::OwnerApproval, Some(vec![owner_user])).for_public_channel(true);
    assert!(public.is_authorized(member, conversation, &add(admin_target)));
  }

  #[test]
  fn members_and_admins_may_change_membership_but_self_join_follows_policy() {
    let member = crypto::UserId::new(1);
    let admin = UserId::from_snowflake(Snowflake::new(2).unwrap());
    let stranger = crypto::UserId::new(3);
    let conversation = crypto::ConversationId::new(9);
    let add = |user| MembershipAction::AddUser {
      user_id: user,
      history: HistoryShare::Full,
    };

    for (self_join, may_self_join) in [
      (AdminSelfJoin::Visible, true),
      (AdminSelfJoin::OwnerApproval, false),
      (AdminSelfJoin::Disabled, false),
    ] {
      let authority = WorkspaceAuthority::new([member], [admin], self_join);
      assert!(authority.is_authorized(member, conversation, &add(stranger)));
      assert!(authority.is_authorized(convert::user(admin), conversation, &add(stranger)));
      assert_eq!(
        authority.is_authorized(convert::user(admin), conversation, &add(convert::user(admin))),
        may_self_join
      );
      assert!(!authority.is_authorized(stranger, conversation, &add(stranger)));
    }
  }

  /// Issue #816: an admin outside the group bringing another admin in follows the policy like a
  /// self-join; a member adding an admin, admin or not, is an ordinary addition.
  #[test]
  fn an_admin_outside_lets_another_admin_in_only_as_the_policy_says() {
    let (member, user, conversation) = (
      crypto::UserId::new(1),
      crypto::UserId::new(3),
      crypto::ConversationId::new(9),
    );
    let (outsider, other, member_admin) = (admin(2), admin(4), admin(5));
    let (outsider_id, other_id) = (convert::user(outsider), convert::user(other));

    for (self_join, may_let_in) in [
      (AdminSelfJoin::Visible, true),
      (AdminSelfJoin::OwnerApproval, false),
      (AdminSelfJoin::Disabled, false),
      (AdminSelfJoin::Unknown("later".into()), false),
    ] {
      let authority = WorkspaceAuthority::new(
        [member, convert::user(member_admin)],
        [outsider, other, member_admin],
        self_join.clone(),
      );
      assert_eq!(
        authority.is_authorized(outsider_id, conversation, &add(other_id)),
        may_let_in,
        "{self_join:?}: another admin"
      );
      assert_eq!(
        authority.is_authorized(outsider_id, conversation, &add(outsider_id)),
        may_let_in,
        "{self_join:?}: the self-join"
      );
      for adder in [member, convert::user(member_admin)] {
        assert!(
          authority.is_authorized(adder, conversation, &add(other_id)),
          "{self_join:?}: a member adds an admin"
        );
      }
      // Admin changes about anybody else stay as they were (admin.md §2.2).
      assert!(authority.is_authorized(outsider_id, conversation, &add(user)));
      assert!(authority.is_authorized(
        outsider_id,
        conversation,
        &MembershipAction::RemoveUser { user_id: other_id }
      ));
    }
  }

  #[test]
  fn admins_join_an_open_channel_whatever_the_policy() {
    let (member, conversation) = (crypto::UserId::new(1), crypto::ConversationId::new(9));
    let (outsider, other) = (admin(2), admin(4));
    let public =
      WorkspaceAuthority::new([member], [outsider, other], AdminSelfJoin::Disabled).for_public_channel(true);
    let (outsider_id, other_id) = (convert::user(outsider), convert::user(other));
    assert!(public.is_authorized(outsider_id, conversation, &add(other_id)));
    assert!(public.is_authorized(outsider_id, conversation, &add(outsider_id)));
  }

  /// The seam for the tests of mixed versions: what v1.0.8 let through, and only that.
  #[test]
  fn before_v1_0_9_only_the_self_join_followed_the_policy() {
    let (member, conversation) = (crypto::UserId::new(1), crypto::ConversationId::new(9));
    let (outsider, other) = (admin(2), admin(4));
    let before =
      WorkspaceAuthority::new([member], [outsider, other], AdminSelfJoin::Disabled).like_before_v1_0_9(true);
    let (outsider_id, other_id) = (convert::user(outsider), convert::user(other));
    assert!(before.is_authorized(outsider_id, conversation, &add(other_id)));
    assert!(!before.is_authorized(outsider_id, conversation, &add(outsider_id)));
  }

  #[test]
  fn a_guest_manages_nobody_but_their_own_leaves() {
    let (member, guest, other) = (
      crypto::UserId::new(1),
      crypto::UserId::new(5),
      crypto::UserId::new(6),
    );
    let conversation = crypto::ConversationId::new(9);
    let authority = WorkspaceAuthority::new(
      [member, guest, other],
      Vec::<UserId>::new(),
      AdminSelfJoin::Visible,
    )
    .with_guests([convert::user_from_crypto(guest).unwrap()]);

    let add = |user| MembershipAction::AddUser {
      user_id: user,
      history: HistoryShare::FromJoin,
    };
    assert!(!authority.is_authorized(guest, conversation, &add(other)));
    assert!(!authority.is_authorized(guest, conversation, &add(guest)));
    assert!(!authority.is_authorized(
      guest,
      conversation,
      &MembershipAction::RemoveUser { user_id: other }
    ));
    assert!(authority.is_authorized(
      guest,
      conversation,
      &MembershipAction::RemoveUser { user_id: guest }
    ));
    assert!(
      authority.is_authorized(member, conversation, &add(other)),
      "members are unaffected"
    );
  }

  #[test]
  fn anyone_may_join_a_public_channel_but_only_themselves() {
    let (member, stranger, other) = (
      crypto::UserId::new(1),
      crypto::UserId::new(3),
      crypto::UserId::new(4),
    );
    let conversation = crypto::ConversationId::new(9);
    let add = |user| MembershipAction::AddUser {
      user_id: user,
      history: HistoryShare::FromJoin,
    };
    let public = WorkspaceAuthority::new([member], Vec::<UserId>::new(), AdminSelfJoin::Visible)
      .for_public_channel(true);
    assert!(public.is_authorized(stranger, conversation, &add(stranger)));
    assert!(!public.is_authorized(stranger, conversation, &add(other)));
    let private = WorkspaceAuthority::new([member], Vec::<UserId>::new(), AdminSelfJoin::Visible);
    assert!(!private.is_authorized(stranger, conversation, &add(stranger)));
  }

  /// #1103: in a meeting chat, an admitter the organizer signed adds people and takes guests out,
  /// though the roster doesn't vouch for them; members off the list and guests still manage nobody
  /// but themselves, and a guest on a list is no admitter.
  #[test]
  fn signed_meeting_admitters_let_guests_in_and_out() {
    let (organizer, bob, carol, gus) = (admin(1), admin(2), admin(3), admin(4));
    let conversation = crypto::ConversationId::new(9);
    let user = convert::user;
    let authority = WorkspaceAuthority::new(
      [organizer, bob, carol, gus].map(user),
      Vec::<UserId>::new(),
      AdminSelfJoin::Visible,
    )
    .with_guests([gus])
    .for_meeting_chat([organizer])
    .with_meeting_admitters([bob, gus]);
    let remove = |target| MembershipAction::RemoveUser { user_id: target };

    assert!(authority.is_authorized(user(bob), conversation, &add(crypto::UserId::new(77))));
    assert!(authority.is_authorized(user(bob), conversation, &remove(user(gus))));
    assert!(!authority.is_authorized(user(bob), conversation, &remove(user(carol))));
    assert!(!authority.is_authorized(user(carol), conversation, &add(crypto::UserId::new(77))));
    assert!(!authority.is_authorized(user(gus), conversation, &add(crypto::UserId::new(77))));
    assert!(authority.is_authorized(user(gus), conversation, &remove(user(gus))));
    assert!(authority.is_authorized(user(organizer), conversation, &remove(user(carol))));
  }

  /// docs/calendar.md §6.5: in a space-wide meeting's chat a member adds only somebody the signed
  /// roster vouches for (a joiner of the space); a host or admitter also lets a guest in from the
  /// lobby. Without a roster the ordinary meeting rule stays.
  #[test]
  fn space_meeting_adds_only_vouched_joiners_unless_a_host_lets_in() {
    let (organizer, carol, joiner, stranger, host) = (admin(1), admin(2), admin(3), admin(4), admin(5));
    let conversation = crypto::ConversationId::new(9);
    let user = convert::user;
    let authority = WorkspaceAuthority::new(
      [organizer, carol, host].map(user),
      Vec::<UserId>::new(),
      AdminSelfJoin::Visible,
    )
    .for_space_meeting([organizer, carol, joiner, host], [organizer, host])
    .for_meeting_chat([organizer, carol, joiner, host]);

    assert!(authority.is_authorized(user(carol), conversation, &add(user(joiner))));
    assert!(authority.is_authorized(user(organizer), conversation, &add(user(joiner))));
    assert!(!authority.is_authorized(user(carol), conversation, &add(user(stranger))));
    assert!(authority.is_authorized(user(host), conversation, &add(user(stranger))));
    assert!(authority.is_authorized(user(organizer), conversation, &add(user(stranger))));
    assert!(
      authority.is_authorized(
        user(carol),
        conversation,
        &MembershipAction::RemoveUser { user_id: user(carol) }
      ),
      "removals keep the meeting rule"
    );

    let without_roster = WorkspaceAuthority::new(
      [organizer, carol].map(user),
      Vec::<UserId>::new(),
      AdminSelfJoin::Visible,
    )
    .for_space_meeting(Vec::<UserId>::new(), [organizer]);
    assert!(without_roster.is_authorized(user(carol), conversation, &add(user(stranger))));
  }

  /// A roster admin with the ID `id`.
  fn admin(id: i64) -> UserId {
    UserId::from_snowflake(Snowflake::new(id).unwrap())
  }

  fn add(user: crypto::UserId) -> MembershipAction {
    MembershipAction::AddUser {
      user_id: user,
      history: HistoryShare::FromJoin,
    }
  }
}
