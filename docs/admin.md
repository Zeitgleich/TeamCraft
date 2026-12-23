# TeamCraft – Administration

Goal: server admins can manage **every** space and channel – including private ones they're not in –
but can't read messages of conversations they aren't a member of.

Status: design draft. Builds on [e2ee.md](e2ee.md).

## 1. Roles

| Role                          | Scope       | Can                                                                         |
|-------------------------------|-------------|-----------------------------------------------------------------------------|
| **Server owner**              | instance    | everything an admin can, plus manage admins and the org recovery key shares |
| **Server admin**              | instance    | manage all spaces, channels, users, guests, settings (§3)                   |
| **Space admin**               | one space   | manage that space's channels and members                                    |
| **Channel owner / moderator** | one channel | manage that channel's members, settings, pins; delete messages              |
| Member, guest                 | –           | normal use                                                                  |

Permissions follow the scheme in PLAN.md §13 (instance / space / channel scope; a channel can only
restrict). Custom roles: later.

### 1.1 What the clients offer

Every action in the UI (button, toggle, menu entry, editable field) is shown only to people whose
rights allow it; nobody gets a "Change" that ends in an error (issue #691). Read-only information
stays visible, and where hiding a control would confuse, it is disabled with an explanation (for
example the channel name for non-admins). The clients decide from the same facts the server
enforces, which the server hands out as hints:

| Fact                                   | Where                                    | Gates                                                                                            |
|----------------------------------------|------------------------------------------|--------------------------------------------------------------------------------------------------|
| `my_permissions`                       | `ConversationResponse` (list and single) | posting, reactions, pins and bookmarks, share links, members, roles, channel properties, privacy |
| `can_add_members`, `can_invite_guests` | `SpaceResponse`                          | "Invite people"                                                                                  |
| `can_manage_space`                     | `SpaceResponse`                          | space settings, moving channels between spaces                                                   |
| `can_create_channels`                  | `SpaceResponse`                          | "New channel"                                                                                    |
| instance role (guest, member, admin)   | the signed roster                        | browsing channels and spaces, meetings, admin console                                            |

`my_permissions` is evaluated with the conversation's space scheme and its moderation, so an
announcement channel takes "post" from its members in the UI too. A server that doesn't send it
leaves the client on the built-in scheme. The server checks every request again.

The desktop, web, Android and iOS clients offer the same actions from the same facts (issue #758).
When the facts change, the server tells the people concerned, and their clients fetch the
conversation (`conversation_update`) or the spaces (`space_update`) again, so the UI follows
without a reload:

| Change                        | Who hears it                                               | Event                                 |
|-------------------------------|------------------------------------------------------------|---------------------------------------|
| channel role, moderation      | the channel's members                                      | `conversation_update`                 |
| space role (e.g. space admin) | the space's members; the person for each of their channels | `space_update`, `conversation_update` |
| a space's permission scheme   | the space's members; each channel's members                | `space_update`, `conversation_update` |

Changes to the instance scheme reach every conversation of the instance and are not pushed (one
update per conversation would make every client fetch all of them at once); clients see them at
their next sync or the conversation's next update.

## 2. Managing rooms without reading them

### 2.1 What an admin sees for every conversation

- Name, icon, description (unless the space encrypts names, then "Encrypted channel"), space, category
- Members and their roles, guests in it, history policy, retention policy
- Created at, created by, last activity, message count, storage used
- Admin actions in the audit log

**Not** visible: message text, attachments, reactions, thread contents – the admin's devices aren't
MLS members and don't have the content keys.

### 2.2 How admin changes work without being a member

Adding or removing members changes the MLS group, and only members can commit MLS changes. So admin
actions run in two steps:

1. The admin's client creates a **signed admin action** (e.g. "add Anna to #project-a-dev",
   "remove Max from #project-b-internal"), signed with the admin's device key.
2. The admin's client posts the signed action into the group's queue first and only then asks the
   server to drop the membership, so a crash in between can't leave a removal without its signed
   action (e2ee.md §4.6, removal order). The server enforces it immediately for access control (e.g.
   stops delivering to removed users) and hands the signed action to the group's member clients. v1 delivers it as a pending change; the
   committing member puts it into the commit's authenticated data (e2ee.md §4.6). Later option: send
   it as an MLS **external proposal** (RFC 9420: the workspace's admin key registered as an
   `external_senders` entry in every group); the signed action stays the same.
3. The next online member client checks the signature and the admin's role (§2.3), commits the change
   automatically and, for adds, shares history keys according to the channel's history policy.
   Members see a system message: "Admin Paul added Anna".

If no member is online, the change is cryptographically pending; access control on the server already
applies. Removal is completed by the next commit, which also rotates the content key.

### 2.3 Why the server can't fake admin actions

The VPS is untrusted, so "the server says Paul is admin" isn't enough – otherwise a compromised server
could add itself to every channel.

- At setup, the **server owner's identity key** becomes the workspace root of trust. Every client pins
  it on first login (shown once, can be verified like a contact).
- The **admin roster** (who is owner/admin) is a signed, append-only log: each change is signed by an
  existing owner. Owners' apps sign changes by themselves, with nobody asked, on ID tokens the identity
  provider signed for that person and identity key (e2ee.md §3.1.3). The server carries the tokens and
  can't forge one, so it can't appoint anybody. A signed policy setting can require an owner's hand
  instead.
- Each roster and policy entry names the hash of the previous entry of its log and when it was
  signed; a policy also names the roster version its signer was an owner in, and is checked against
  exactly that roster. Clients apply rosters before policies and refuse a policy naming an older
  roster than the previous policy did; owners' clients sign the current policy again after every
  roster change, so an owner removed later can't sign a "back-dated" policy.
- **Freshness.** Owners' clients sign the roster again regularly; when the newest roster a client has
  is older than the accepted age (default 30 days, a client setting), admins have no authority on that
  client until an owner re-signs. A server that holds back a demotion gains at most that long. For
  commits the age is judged at the server's time of the commit, so every member decides the same way
  whatever its clock shows (e2ee.md §4.6). What a client judges by itself (its own commits, the admin
  actions it offers, when an owner's client re-signs) and the roster's signing time use the server's
  time as the client knows it, within a day of its own clock, so a device hours off agrees with the
  members. A roster signed more than that day past the server's time when a client verifies it is
  never fresh there.
- **Never without an owner.** A roster must name at least one owner with a usable identity key:
  nobody could sign the next roster or policy otherwise. Owners' clients refuse to sign such a
  roster (`last_owner`), the server refuses to store one, and every client refuses to apply one even
  when it is validly signed (an older or compromised owner device), keeping the last verified roster.
- **Fork detection.** Members send their verified roster and policy heads inside their encrypted
  messages. A colleague with a different entry for the same version, or with entries this client
  isn't shown, raises an alarm.
- Space admin and channel owner assignments are signed by an admin or a higher role. Channel roles
  (admin = owner, moderator) are a signed log per channel (e2ee.md §4.6.1): each entry is signed by
  a workspace admin or owner of the fresh roster, or by a channel admin of the previous signed
  entry, under the same role rules the UI and the server use; a channel's creator signs the first
  entry, and a channel from before is founded by the first app the server lists as its admin
  (e2ee.md §4.6.1, "Founding at first sight"). Nobody signs by hand: a role is signed when somebody
  who may sign changes it. Roles only the server lists (space admins' changes, older clients) count
  for what the server enforces and for nothing that needs a signed role; the person is told when
  they try. A device that can't verify a stretch of the log counts nobody as a channel admin until a
  workspace admin looked at the roles again, in the channel's members section, where only they see
  it. They confirm the whole list, never one role on top of a snapshot this device can't vouch for
  (e2ee.md §4.6.1, "Reading the log late"). Space roles are not signed yet.
- Member clients only commit membership changes that are signed by someone allowed to make them
  (admin, space admin, channel owner, or a member with `manage_members`). Unsigned or wrongly signed
  proposals are rejected and reported.

#### 2.3.1 Owner lifecycle

The workspace can only be administered while an owner with a working device exists: owners sign
every roster and policy, and admin authority lapses on member clients 30 days after the newest owner
signature (freshness above).

- **Keep at least two owners.** The Security section of the console lists the owners with the time
  each last signed a roster or policy, as this device verified it, and warns when there are fewer
  than the recommended number. That number is part of the signed policy (`owners.recommended_minimum`,
  default 2; 1 switches the warning off).
- **When an owner leaves, add the successor first, then remove the old owner.** Removing the last
  owner is refused, so a handover always passes through a roster with both.
- **The first roster.** The first owner's app signs it by itself, from its own provider token: that owner
  alone, as the root of trust. Everybody else follows from their own tokens. Nobody is asked, and a
  hostile server can't steer it (e2ee.md §3.1.3). On a realm without the role mapper, the first policy
  save signs the first roster with the signer alone.
- **Editing the roster by hand.** Rarely needed. Administration → Security → "Change the roster by hand"
  lists the signed roster. An owner on a device with signing keys (desktop or web) can add a person as owner or admin, make an owner an
  admin or the other way round, or remove someone. The console shows the changes, refuses a roster
  without an owner, and signs the new version on the owner's device (`publish_roster`, then the
  current policy again under it). People need an identity key (they set up TeamCraft once) before
  they can be added.
- **Confirm before signing.** Names come from the server and can be faked, so nothing is signed
  from the editor directly: a confirmation lists every change with the user ID and the fingerprint
  of the identity key this device pinned, marks keys that the identity provider didn't attest, that
  aren't pinned yet (they are pinned when signing) or that the server now shows changed, and only
  then signs. The owner compares ID and fingerprint with the person.
- **Concurrent edits.** The editor signs only if the verified roster is still the version it
  started from (`publish_roster_based_on`); if another owner signed meanwhile, nothing is signed
  (`roster_changed`) and the owner edits the new roster.
- **Identity provider roles.** The `owner` and `admin` roles in the identity provider are the source of
  truth. A role given there is in force as soon as the person's app has published a token and an owner's
  app has been open; a role taken away, as soon as a token of theirs showing it has expired and an owner's
  app has been open, or, for somebody who never signs in again, when the server's report has stood for a week
  (admins only, one a week per owner's device, shown only in the Security section meanwhile; an owner never goes on a report). e2ee.md §3.1.3 has the rules and what stays.
  An owner's edit by hand stands until the provider says the same once. Nothing to confirm. On a realm where tokens can't prove it (no mapper) or under the manual policy, the people
  the provider lists appear in "Change the roster by hand", to sign through the same confirmation. That
  list is the server's word, so it only adds people and promotes admins to owners.
- **Nothing is said in normal operation.** There are no banners or prompts about signing. An action
  refused because a role isn't in force yet says so where it happens ("Your admin role isn't in force yet.
  It will be as soon as an owner's app has been open; there's nothing you need to do."). A banner appears
  only when a person really must act: every owner has been away for the whole freshness window, so
  admin rights lapsed (to admins: which owner to ask to open TeamCraft), or evidence contradicts what is
  signed or the provider isn't the signed one (to owners of the verified roster, with the way to the
  console). The console's Security section also names admins the server reports gone, and tells somebody the
  provider made an owner that they wait for another owner's app. What an operator
  must do, the Security section says to those who see it (operations.md, "Role signing").
- **Admins can't sign.** For admins the form is read-only; the core refuses to sign a roster or
  policy for anyone who isn't an owner of the verified roster (`not_an_owner`), and every client
  would refuse such an entry anyway.
- **Keep an owner's app in use.** An owner's client signs the roster again by itself when half of
  the 30 days have passed, under either policy. The console warns a week before the window runs out (a
  client setting, `workspace_expiry_warning`) and once it has: then an owner only needs to open TeamCraft.
- **All owners lost** (every owner left, or lost all devices and the recovery kit): there is **no
  recovery path**, by decision (issue #188). A recovery by key shares or by re-rooting the trust
  would be one more way to take over a workspace, so there is none. What happens:
  - Nobody can sign a roster or a policy again: only an owner of the verified roster can
    (`not_an_owner`), and an owner needs a device with the identity key.
  - Admins keep their authority on a client until the newest roster it holds is older than the
    freshness window (30 days by default, the client setting `workspace_max_age`). After that,
    every client treats admins as members and admins see the banner above; nobody can sign
    the unchanged roster again to extend it. Chat itself keeps working.
  - A new genesis roster is refused by every client that pinned the root of trust
    (`WorkspaceError::RootChanged`), also when the server offers it. A new device of a member takes
    the root another of their devices pinned, so it does not help either.
  - Restoring a backup brings back the same locked state.

  The only way out is to set the workspace up from scratch: new database, new enrollment of
  everybody, and the history of the old one stays behind. The steps and what is kept are in
  operations.md, "Setting up again". Avoid it: keep two owners (above) and keep an owner's app in
  use.

#### 2.3.2 Organization recovery key

Switching recovery on in the policy isn't enough: an owner creates the recovery key once, in
*Security policy > Account recovery* (construction and checks: e2ee.md §6.3.1).

- **Set up.** Needs at least as many admins on the signed roster, each with a device, as the policy asks
  to approve (two or more). The owner's app creates the key, splits it between the devices of all owners
  and admins and signs its public part into the roster. Members' apps store their part the next time
  they are online; the console counts them.
- **Renew.** The same button. The console says why: the key was used for a recovery, too few admins hold
  a share, an admin or an admin's new device has none, a former admin still has one, or the number of
  approvals changed. After a use, a banner tells the owners until one of them renewed it.
- **Recover somebody.** The person signs in on a new device, chooses *Ask my IT department* and reads the
  code to an admin by phone or in person. Each admin enters the code and approves, on a device with a
  share, at any time while the request is open. Once enough did, their devices finish it by themselves
  when they are online. An admin can start nothing for a person, can't see the expected code and can't
  approve their own request; to recover an admin, the workspace needs one admin more than the policy asks for.
- **When it is impossible.** Without a stored key for the person (they were never online since the setup,
  or the policy didn't cover them) nobody can restore their messages. The person's page says so.

### 2.4 Admins joining private channels

An admin could add *themselves* to a private channel and read what is posted there from then on. A
self-join asks only for the history from the join on: members' apps refuse a signed self-add that
asks for more, whatever the workspace default (e2ee.md §4.7). Under `visible` nobody decides: the
server can't add a device to the encryption group, so the app of a member who is online commits the
signed self-add, which takes seconds (with a bridge in the channel, always). The channel details in
Administration → Channels show what happens, live from gateway events (membership, presence), never
polled (issue #908):

- **Adding you to the channel**: a member is online; the button is gone meanwhile.
- **No member is online**: the admin is added as soon as one is. The request is kept in the device's
  store, also across restarts and while the admin's device is offline, and posted again on its own.
- **Not added yet**: members were online, but none committed the self-add within `self_add_retry`
  (30 minutes, doubling up to a day), perhaps refused (an outdated app, a policy it read
  differently, issue #907). The app asks again on its own; "Request access again" asks at once.
- **You are a member**: the device is in the group; the button is gone.

The channel itself shows the same as a banner. Only `owner_approval` is a wait for people, and says
so. Why the admin's app doesn't join by an MLS external commit instead, so that no member had to be
online: e2ee.md §4.6, "An admin's self-join is committed by a member". That is allowed, but never
silent:

- Per instance setting `admin_self_join` for private channels:
  - `visible` (default) – allowed; members see "Paul joined this channel as a workspace admin"
    (§2.4.2). Unlike normal join/leave messages, it can't be hidden by the user setting,
  - `owner_approval` – a channel owner must approve (§2.4.1),
  - `disabled`.
- Member clients enforce this setting themselves (it's part of the signed workspace policy), so the
  server can't bypass it.
- **Nor can another admin** (issue #816). The setting is about admins getting in without the
  members, so members' apps hold every signed addition of an owner or admin by an admin who isn't
  in the channel to it, not only the admin's own: under `owner_approval` and `disabled` they
  refuse it, and two admins can't add each other around it. An addition signed by a member is an
  ordinary one under every setting, also of an admin; the approving owner of §2.4.1 is such a
  member. Admins outside the channel still add everybody else (§2.2). Like the self-join, this is
  about channels the members' apps know as private or archived (the server's word, §2.4.2); in an
  open public channel admins join like anybody.
- **What members' apps can check.** That whoever signed an addition is in the channel's MLS group,
  verified; not that they may add people there. Which members may (`manage_members`, the channel's
  owners) is the server's record until channel roles are signed (issues #380, #801), so a hostile
  server can let any member add an admin. And an admin outside the channel can still add somebody
  who isn't an admin (§2.2), who can then add an admin as a member: each step is a signed addition
  members verify, and the line of §2.4.2 names who let the admin in, but neither is refused. A refusal
  under `owner_approval` doesn't hold against a modified client either; the design that closes these
  per channel is e2ee.md §4.6.2 (issue #878), not implemented. Nor against a former owner whose demotion
  the server withholds: unlike the roster, channel roles have no freshness window, for the reasons in
  e2ee.md §4.6.3 (issue #876). The demotion reaches the members in the channel too, and once signed
  entries prove the server leaves it out, their apps refuse approvals until a workspace admin looked.
- **Members on older versions.** Clients before 1.0.9 still commit another admin's addition of an
  admin whatever the setting says. A member on 1.0.9 or later refuses that commit like any it
  can't verify, falls out of the group, asks to be added back and is added back into it, with the
  admin in (e2ee.md §4.6, "Falling out and coming back"); it shows no line for that join, since it
  never merged the commit. The group doesn't split, but the setting holds in a channel only once
  none of its members' devices runs an older version. The server doesn't refuse the membership
  either (it checks only an admin's own join, security review D11).
- **Where admins join.** The channel browser lists a space's private channels to workspace admins,
  marked private, as the verified policy allows: "Join as admin" for `visible`, "Ask to join" for
  `owner_approval` (§2.4.1), nothing for `disabled`. The admin's app signs the self-join. Members'
  apps let the admin in only while their role is in the fresh signed roster.
- **How members are told** (§2.4.2): each member's device writes the line "… joined this channel as
  a workspace admin" (with "approved by …" or "added by …" when somebody else let them in) itself,
  from the MLS commit that added the admin, once it verified that commit; shown whatever the
  join/leave setting. No message makes or suppresses it.

#### 2.4.1 Asking the owners (`owner_approval`)

Under `owner_approval` members' apps refuse an admin's own signed self-join, so the admin asks the
channel's owners instead (issue #776). The server only stores and relays the request; what lets the
admin in is an owner's own membership change.

- **Asking.** "Ask to join" in the channel browser (or "Add myself" in Administration → Channels)
  sends `POST /conversations/{id}/admin-join-requests`. The server takes it only from an instance
  admin, under its copy of the policy, for an open private channel the admin isn't in, in a space
  they belong to, that has an owner. There is one open request per admin and channel: asking again
  answers with the open one and tells nobody again. The admin sees "Requested" with "Withdraw".
  After a decline or a withdrawal the admin can ask again only once that request would have
  expired (`admin_join_request_too_soon`), so asking and withdrawing can't notify the owners over
  and over.
- **Who decides.** The channel's owners: members with the channel role `admin`. The server decides
  who is asked, but an owner's app approves only if its own verified channel roles (e2ee.md §4.6.1)
  make that owner an admin, and members take the add in only from a signed channel admin. On a
  channel from before signed roles the owner's app founds the log on the way. An owner the server
  alone lists on a signed channel sees the request with why members wouldn't accept the admin and can
  only decline, until a signed admin or a workspace admin sets their role again (for when nobody can,
  §2.5). On a channel where this device took nothing but junk they approve all the same, unless it was
  told of a real log by a member's head. A
  channel nobody signed yet keeps the rule of before for members, so older apps in the
  group are not split off; what an approval can do is limited by the checks below. The server tells
  them (gateway `admin_join_request_update`) and their apps show the request at the top of
  Activity, in the channel settings above the member list and as a system notification, each with
  Approve and Decline and the admin's name with their username. The badge counts it until it is
  decided.
- **Approving** is the owner's app adding the admin. The server approves the request and adds the
  membership in one transaction (`POST …/admin-join-requests/{user}/approve`, only while the
  request is open and the person who asked is still an instance admin, by their last sign-in), so
  of several owners or devices exactly one approves and a decline or an expiry at the same moment
  wins completely or not at all; only the approving owner's retry is answered again, everybody
  else gets `admin_join_request_not_found`. Then the owner's own MLS add, which members' apps
  check like any addition by a member and from which each of them shows "… joined this channel as
  a workspace admin, approved by …" whatever their join/leave setting (§2.4.2). For older versions
  the encrypted `AdminJoined` message with "approved by" goes out too, only when this commit put
  the admin's devices in (a second approval announces nothing).
- **History.** Approving shares what a self-join gets, the history from the join on (e2ee.md
  §4.7). The earlier history only when the owner ticks "Also share the earlier history" in
  Activity or the channel settings; Approve in a notification never shares it, and its text says
  so.
- **Declining** (`DELETE …/admin-join-requests/{user}`) closes the request; the admin can ask again
  once it would have expired.
- **The server's word is a hint.** The owner's app shows and approves a request only if its own
  state agrees: the verified policy says `owner_approval`, the conversation is a private,
  unarchived channel the owner is in (a request for a DM, a meeting chat or an unknown
  conversation is neither shown nor approved), the owner's device is in its group and the owner is
  a signed admin of the channel. Approve is
  offered only for somebody the fresh verified roster lists as an admin; for anybody else the app
  says so and offers Decline only. A request the server makes up can at most ask an owner to let a
  real admin of the signed roster into one of the owner's private channels, with the history from
  the join on, and the admin's devices are certified by their pinned identity key.
- **Expiry.** A request expires after `admin_join_request_days` (instance setting, §6.3, default 7
  days, 1 to 90, also when the configuration file says otherwise); the account housekeeping
  deletes it and tells owners and admin. A new policy without `owner_approval` deletes every
  request (admins join by themselves now, or not at all). Requests whose channel was archived,
  made public or deleted, whose admin was deactivated, deleted, left the space or lost the admin
  role, or who is in the channel already are never listed; adding the admin any other way settles
  their request.
- **Offline, several devices, restarts.** Requests live in the database, so a server restart loses
  none. Apps read the list again after every gateway connection while the verified policy asks
  for approval (otherwise they make no request), and on every `admin_join_request_update`; an
  owner who was away sees waiting requests when they come back. Telling people and the audit log
  follow the stored decision as best effort: a failure there is logged and never undoes or
  strands it. Every step is in the audit log (`admin_join_requested`, `…_approved`, `…_declined`,
  `…_withdrawn`, `…_expired` with the reason, also for a policy change).
- **On the phones** (issue #799) owners see the requests at the top of Activity (Android; on iOS
  above the channels of the Spaces list, whose tab counts them) and above the messages of the
  channel itself, with the admin's name and username and the same rules: Approve only for an admin
  of the fresh verified roster (otherwise Decline only, with the reason), the history from the join
  on unless the owner ticks "Also share the earlier history". While the app runs, a new request
  shows a notification with Approve and Decline (Decline only for somebody the roster doesn't
  list; neither names nor actions behind the app lock or while notifications show nothing), once
  per request and device and withdrawn when the request is gone; its Approve never shares the
  earlier history, and its text says so. A decision from the notification that doesn't go through
  shows the notification again with why. Admins ask, see "Requested" and withdraw in the channel
  browser; joining without asking (`visible`) stays on desktop and web.
- **Not yet:** no push wakes an owner's phone for a request (wake-ups name messages and calls
  only; a request kind is a follow-up); a phone that was closed sees the waiting requests when it
  connects again.

#### 2.4.2 The line comes from the commit (issue #811)

"Never silent" can't rest on a message: a member could send "joined as a workspace admin" without
anybody joining, and a committer that crashed after its commit, or a server that drops the
message, would keep a real join quiet. So the line is derived where the join happens:

- **When.** A device that merges a commit, one it verified like any other (§2.3) or its own,
  compares the group before and after: every user with a device in the group now and none before
  (not a further device or a device added back), whom the verified roster lists as an owner or
  admin, gets the line, in a channel that isn't open to everybody as the device knows it (a
  private channel, or an archived public one; not a DM, group DM or meeting chat, where admins
  have no way in of their own). The roster is the one the device holds when it processes the
  commit, as for the commit's own check: a device that catches up late may tell about somebody
  who was an admin then and isn't any more, or the other way round. The channel's visibility and
  kind are the server's word here as in the members' check of a self-join (`visible` doesn't
  apply to an open public channel), so a server that calls a private channel public keeps the
  line away, as it turns the self-join into an ordinary join. The roster's freshness decides an
  admin's authority, not whether members are told, so a member adding an admin while the roster
  waits for re-signing is still told. However the admin got in, the line is there: their own
  signed self-join, an owner's approval, a member's ordinary add, or another admin's signed change
  (§2.2; for an admin, only under `visible`, issue #816), which used to be silent.
- **Who let them in.** The line names the verified signer of the change that added the admin,
  unless that is the admin (a self-join): "approved by …" when the signer was a member of the
  channel while the verified policy says `owner_approval` (an owner's approval, whose device also
  commits it), "added by …" otherwise (a member's ordinary add under `visible` or `disabled`, or
  another admin who signed the change and only had a member's device commit it). A device's own
  commit keeps its signer, with the epoch the device made it in, next to the pending commit, so a
  commit whose answer was lost and that is merged from the queue later names the same person; a
  kept signer of another epoch, or a commit staged by an older version, names nobody.
- **Where.** The line sits at the commit's place in the conversation (the commit's ID is the
  server's time-ordered ID, like a message's), is stored like a message but marked as derived
  from that commit, and is no message of the server's (no read position, paging cursor or
  permalink uses it). Its ID comes from the commit and the admin, so processing the commit again
  after a restart writes it once, on every device of every member, the committer's included.
  That ID is known to whoever saw the commit, so a message with it is never stored over the line,
  and no edit, delete or pin changes it. The apps' row of the line goes by the commit's ID; a
  message the server gives the same ID doesn't take the line's place there either. The apps know
  it is a line from the message alone (the UI's `MessageKind::Change`), before its text arrives.
- **Unread.** The line counts as unread like a message at the commit's place, from anybody but
  the user (an owner's own approval isn't unread to them): the server's read position covers it
  once a later message was read. A line newer than every message is read when the user reads the
  conversation on this device; another device of theirs shows it unread until they read it there
  too (the server's read position names messages only).
- **Who doesn't see it.** The admin's own devices join by the welcome and see no commit: they show
  no line. A member who joins later doesn't see lines from before their time either.
- **Older versions.** The committer still sends the encrypted `AdminJoined` message (members'
  self-join commits, owners' approvals), which versions before this show; this version stores it
  hidden and never shows it, also one stored before the update. A self-join committed by an older
  version is still told here, from its commit.

### 2.5 Orphaned channels

When the last owner of a private channel leaves the company, an admin assigns a new owner from the
remaining members. The admin doesn't need to be a member for that. A workspace admin's signature is
what makes the new owner count on members' apps (e2ee.md §4.6.1); the console's assignment doesn't
sign it yet (a follow-up of issue #380), so until then the new owner's role is the server's word. An
admin who isn't in the channel's encryption group can't vouch for the key of somebody they can't check
(e2ee.md §4.6.1, "Whose key a role names"): on a channel with a log, a workspace admin in the group
signs it. Under `owner_approval`, with no workspace admin in the group and no owner whose role counts,
nobody can let one in. The repair: a workspace owner temporarily sets `admin_self_join` to `visible`, a
workspace admin joins, checks the roles in the channel's members and confirms them, and the owner sets
the policy back. Everybody in the channel sees the join.

**Decision (issue #877): workspace admins keep appointing channel admins.** There is no instance policy
that limits them to channels without an admin: an orphaned channel needs exactly this, and a switch
would have to be exempt for it. Instead the channel's member list says who appointed a role, so
nobody is surprised that a workspace admin, not a channel admin, made an owner:

- The line "Appointed by Alice (workspace admin)" (or "workspace owner", "channel admin") sits next
  to the role of a channel's owner or moderator. The signer and the authority come only from the
  signed role log this device verified (`teamcraft-core::channel_roles`), never from the server's
  list. **The display name is not verified:** it comes from the member directory the server serves,
  and the roster carries identity keys, not names. So the name is shown as its own isolated element
  (bidi-isolated, not translated), apart from the authority text, and never inside a sentence a
  hostile server could bend. A verified name needs names in the signed roster; not done.
- It is shown only when the snapshot goes back to a workspace admin by the rule that anchors the
  channel (e2ee.md §4.6, "A signed deletion purges at once"): the roster counts as fresh at this
  device's time and carries a signing time. A backdated entry, a stale or untimed roster and a
  founder's claim (trust on first use) show nothing, and neither does a channel admin's entry in a
  channel that doesn't go back to a workspace admin. The anchoring is judged by the roster this
  device has now, so a device that was offline may show a line another doesn't: one that read an entry
  only after its signer left the roster takes the role but shows no line until a workspace admin signs
  again (e2ee.md §4.6.1, "Reading the log late").
- It shows nothing where nothing verified says so: a role only the server lists (marked "Not
  signed", as before), a log accepted before appointments were recorded, somebody's own role, a
  guest, and any member whose role as the server lists it differs from the verified role (a space
  admin's unsigned demotion, say).
- A role an entry left as it was keeps its appointer; a later entry by someone else doesn't take it
  over. A changed identity key counts as a new appointment. A workspace admin's checkpoint that
  re-anchors a device names that admin for every role it lists.
- Whoever sees the roles sees this line; it adds nothing about people they can't see already.
  Mobile apps have no channel member list yet; they follow with it (v1.1, #1246).

## 3. Admin features

### 3.1 Spaces and channels

| Feature                                                                                                                     | Prio  |
|-----------------------------------------------------------------------------------------------------------------------------|-------|
| List all spaces/channels incl. private ones, filter (space, private, with guests, inactive, size)                           | v1    |
| Create, rename, describe, archive, unarchive, delete spaces and channels                                                    | v1    |
| Move channel between spaces, reorder categories                                                                             | v1    |
| Add/remove members, change roles, assign owners/space admins                                                                | v1    |
| Set posting permissions (announcement channels), history policy, guest access                                               | v1    |
| Retention per space/channel: last N days and/or last N messages; admin defaults and maximums, owners choose within them     | v1    |
| Integration channels: who may create them, register bridges, default retention; allow server-readable mode (off by default) | v1    |
| Delete a channel completely (all ciphertext + attachments), members or not, archived or not; §3.1.1                         | v1    |
| Default spaces/channels for new users (`policy.default_spaces` / `default_channels`, applied once at first sign-in)         | v1    |
| Space templates                                                                                                             | later |

#### 3.1.1 Leaving and deleting channels and spaces (issue #1130)

A workspace admin or owner of the roster, or a channel admin whose signed roles go back to one, signs a
channel's deletion, and members' devices that verify it drop the history at once. A workspace admin or owner
also signs a space's deletion, which drops at once only the channels whose anchor places them in that space,
on the deleter's own devices too (e2ee.md §4.6.5, D7, #1727). Any other deletion, a space admin's space
deletion among them, is the server's word there: hidden, its history kept for a retention (e2ee.md §4.6).
The confirmation of a space's deletion lists its channels with who last named each, on every platform; the
device signs only that list, and a deletion confirmed without it stays unsigned (#1875).

| Case                                              | Who                                                                                                             | What happens                                                                                                                         |
|---------------------------------------------------|-----------------------------------------------------------------------------------------------------------------|--------------------------------------------------------------------------------------------------------------------------------------|
| Delete a channel (`delete_channel`)               | Channel admin, workspace admin, owner; space admin where they reach it (public, or they are in it)              | Gone for all members, also with people in it, active or archived. A channel the caller can't see answers 404                        |
| Delete a space (`delete_space`)                   | Workspace admin, owner; space admin unless it holds a private channel they aren't in (409)                      | The space and all of its channels go for everybody in them; the confirmation lists them with who last named each                     |
| Either, while an import account holds a channel   | Nobody (409 `import_in_progress`)                                                                               | The import finishes first (docs/import-synology.md)                                                                                  |
| Leave, archived channel                           | Anybody in it, also the last channel admin                                                                      | Allowed: an archived channel takes no role changes. Removing the last admin by somebody else stays refused                           |
| Leave, last member of a private channel           | The last member, saying so (`delete_if_last`; otherwise 409 `last_member`, older clients leave it without members) | The channel is deleted. Leaving a space does the same for private channels only the leaver is in; its confirmation says so        |
| Leave or removal, public or imported channel      | Anybody                                                                                                         | Stays without members, findable, for an admin to restore: anyone could join and leave to delete it, and imports can't come back      |
| Admin removal or guest expiry of the last member  | As for any removal                                                                                              | Nothing is deleted                                                                                                                   |
| Leave, active channel, last admin, others present | Refused (409 `last_channel_admin`)                                                                              | The refusal says the way out: make someone else channel admin, or delete the channel                                                 |
| Deleting the account of the last admin            | The workspace admin deleting it (§3.2.1)                                                                        | They choose first, per channel: a member becomes channel admin, or the channel is deleted                                            |

Archiving keeps the channel and all of its history. For its members it leaves the lists on every
platform and from the unread badges, the composer gives way to a read-only note, and Browse's "show
archived" finds it again; guests, who have no Browse, get a section "Archived" in their list. Search
still covers it, because nothing leaves the device. Meeting chats aren't in these lists either way;
a cancelled meeting's chat stays where it was, with the meeting. A message queued before the archiving
fails for good, shown as failed. A bridge source pointing at an archived channel drops its messages
with a warning in the bridge's log. Admins archive and restore from the
channel's settings or the console (`PATCH /conversations/{id}`, audit `channel_archived`,
`channel_restored`), with no group state involved.

**Archiving a space archives its channels** (issue #212). `PATCH /spaces/{id}` with
`is_archived: true` archives the space and, in the same transaction, every channel in it that is still
open, so a half-archived space can't be left behind. Each channel gets the usual system line and
webhook (`channel.archived`) and its members are told; the audit log has one entry, `space_archived`,
with the number of channels (the channels that were archived before are not counted). Restoring the
space (`is_archived: false`, audit `space_restored`) reverts exactly that: the channels the archive took
along open again, while channels archived before, by hand or by the inactivity policy (§3.1.3), stay
archived. A channel nobody can run (no channel admin among its members) can't be restored by a space
(409 `channel_needs_admin` for the channel itself); it stays archived, and `space_restored` counts it in
`left_archived` until a workspace admin assigns an owner. Archiving and restoring a space take
`manage_space_properties`. Spaces archived before this existed have no marked channels: restoring them
changes the space only.

An archived channel left without an admin stays for its members: they read it and may leave. Restoring
it takes an admin (409 `channel_needs_admin`): a workspace admin assigns an owner (below) or deletes it.
Roles are signed, so the server can't make the restorer one. Archiving and restoring take
`manage_channel_properties`. None of this reaches content. On members' devices a deletion hides the
conversation and keeps its messages for a while, since nobody signs it yet (e2ee.md §4.6). Deletions
are in the audit log (`channel_deleted`, `channel_deleted_last_member`, `space_deleted`; a space leave
names the channels it deleted in `space_member_removed`).

#### 3.1.2 What the console reads (issue #1217)

The console is a client of this API, so it counts against the address's rate limit
(`ip_requests_per_minute`, shared by everybody behind the same address). It keeps its requests
independent of the size of the instance:

- `GET /admin/conversations` carries each channel's `owner_user_id` (its first channel admin by
  display name; absent for an orphaned channel) and `retention` (the effective value, as in
  `GET /conversations/{id}/retention`), so a list is one request per page of 200 channels, not two
  more per channel. Both fields are optional: an older server omits them, and the console then
  asks per channel for the first 100 channels, on the Channels and Retention pages only and at most
  every ten minutes. Older consoles ignore the fields.
- The open page refreshes the data of its section every 30 s (a few requests), not the whole
  console. The whole console loads once when it opens and after the admin's own changes.
- The devices of a user load when their details open, not for every user on every refresh
  (`device_count` in the list is the count shown in the table).
- The Channels, Retention and Users pages load a page of 100 (`after`) when they open and the next
  one when the admin asks ("Show more"). They search and filter through the server
  (`GET /admin/conversations?query=&visibility=&has_guests=&inactive_days=&orphaned=`,
  `GET /admin/users?query=`), asked 250 ms after the last key. `query` matches the channel's or its
  space's name; `GET /admin/users?role=` lists the accounts of one role (the roster proposals read
  the active owners and admins that way). The timer reads again the first pages of what is loaded
  (3 at most), never the whole list. The next page also loads by itself when the foot of the list
  scrolls into view; "Show more" stays for a failed read.
- The notices on the Channels page (removals this device could not confirm, people left in an
  encryption group) name channels and accounts that may sit on a page that isn't loaded. The
  console reads them by ID, once each (`GET /admin/conversations?ids=` and
  `GET /admin/users?ids=`, IDs separated by commas, at most 100 per request).
- A 429 is honoured: the console reads nothing until `Retry-After` has passed (`retry_after_secs`
  in the body, for browsers behind proxies that strip headers), then reads once more.

#### 3.1.3 Inactive channels (issue #212)

Channels nobody writes in pile up. The signed workspace policy (`inactivity`, console: security,
"Inactive channels") can have the server tell the owners, archive the channel later and, only if you
ask for it, delete it much later. **It is off by default**: an instance whose policy does not name
`inactivity` behaves exactly as before, and nothing is written, mailed or audited by the job while it
is off. A policy signed by an older app that doesn't know the field also reads as off.

The server is content-blind, so "quiet" is read from what it stores anyway: the time in the ID of the
channel's newest message (replies in threads count), else the channel's creation. Nothing about the
content, and no read state, is used. Only open channels of open spaces count; direct messages and group
messages never do, nor channels with an import running.

| Setting (`inactivity.`)         | Default            | Meaning                                                                                                    |
|---------------------------------|--------------------|------------------------------------------------------------------------------------------------------------|
| `is_enabled`                    | `false`            | Master switch                                                                                              |
| `notice_after_days`             | 180                | Days without a message before the owners are told (1 to 3650)                                              |
| `archive_after_more_days`       | 30                 | Days between the notice and the archiving; `0`: notices only, nothing is archived                          |
| `snooze_days`                   | 90                 | What "keep open" defers by (1 to 365)                                                                      |
| `max_per_run`                   | 10                 | Safety limit, below                                                                                        |
| `delete_after_archived_days`    | absent: never      | Days after the policy archived a channel that it is deleted (14 to 3650); the only way it deletes content  |

The job runs every `[inactivity] check_interval_secs` (default one hour):

1. **Notice.** A channel quiet for `notice_after_days` gets one notice: a mail to its channel admins (its
   space's admins if it has none), saying that the channel is archived in M days unless somebody writes in
   it or an admin keeps it open. The mail names no channel and no person (`[inactivity]` texts in the
   server file). Audit `channel_inactivity_notice`. **A notice nobody receives doesn't count**: with no
   mail server, no address or no owner, nothing is recorded and the channel is never archived by the
   policy; the console's "Inactive" filter still lists it.
2. **Archive.** M days (`archive_after_more_days`) after the notice, if no message arrived since, the
   channel is archived exactly like an archive by hand (system line "This channel was archived" without a
   name, webhook, `ConversationUpdate`), audit `channel_auto_archived` (no actor; quiet days and notice
   time in the detail). The check "no message since the notice" is part of the archiving statement, so a
   message that races the job wins. Any message after a notice ends the quiet spell.
3. **Snooze.** `POST /conversations/{id}/inactivity/snooze` (body `{"days": n}`, default `snooze_days`;
   needs `manage_channel_properties`: channel admins, space admins, workspace admins and owners; audit
   `channel_inactivity_snoozed`) defers everything until the snooze ends and forgets a notice already
   sent. After it a channel that is still quiet is noticed afresh and gets the full M days, so a snooze
   of 60 days with M = 30 defers the archiving by about 90. The console's channel page shows when a
   channel is archived or deleted and has "Keep open". The owners see the same in the channel itself on
   web, desktop, Android and iOS: `GET`/list of conversations carry `inactivity` (the status above)
   **only for callers who hold `manage_channel_properties` in a channel they are in**, so other members
   learn nothing; the server tells the channel's devices (`ConversationUpdate`) when a notice goes out
   or a snooze is set. The apps show a banner with "Keep open" (for an archived channel: "Postpone
   deletion", only while a deletion is due) that calls the snooze endpoint; the rule is
   `teamcraft_client_api::inactivity_notice`, shared by all shells. Restoring a channel by hand, or a space with its
   channels, snoozes the restored channels for `snooze_days`, so they aren't archived again at the next
   run.
4. **Delete (retention step).** Only with `delete_after_archived_days`, and only channels **the policy
   archived itself** that nobody restored: channels archived by hand or with a space are never deleted
   by it. At `delete_after − 7` days after the archiving the owners are warned (mail, audit
   `channel_inactivity_delete_notice`; no warning received by anybody, no deletion), and after the
   warning has stood 7 days and `delete_after` has passed, the channel is deleted as with
   `delete_channel` (§3.1.1; unsigned, so devices keep the history for a while) with audit
   `channel_inactivity_deleted` (no actor). A snooze defers it; a restore ends it.
5. **Old notices are repeated, not acted on.** A notice more than a period (at least 7 days) past the
   date it led to is stale (the policy was off, the server down): it is sent again instead of archiving
   or deleting on it, so turning the policy on again never acts on something old.

**Safety limit.** One run notices at most `max_per_run` channels, archives at most that many, warns
at most that many and deletes at most that many, quietest first. The rest wait for the next run;
a run that held something back writes `inactivity_run_limited` with the counts, so switching the policy
on for a large instance spreads over days instead of archiving it at once. The same switch off stops
everything at once; what was archived stays archived until somebody restores it.

**Local guest accounts.** `guests.deactivate_accounts_after_days` (absent: never, the default) deactivates
a local guest account (one with a password of its own, that has signed in: a guest whose invite is
still waiting for the first sign-in has no space yet and is left alone) that has belonged to no space for
that long (1 to 3650 days): the account is deactivated as by an admin (§3.2.1, audit `user_deactivated` without
an actor, the reason in its note), so it is reversible, nothing is deleted. The clock starts at the first
run that sees the guest without a space and stops if they get one; at most `[guests]
max_deactivations_per_run` (default 50) per run. §3.2.2 has the expiry that ends the memberships.

### 3.2 Users and guests

| Feature                                                                                                          | Prio |
|------------------------------------------------------------------------------------------------------------------|------|
| User list with status, devices, last seen, role, spaces                                                          | v1   |
| Deactivate (suspend) user, also automatically when disabled in the OIDC provider; reactivate restores everything | v1   |
| Remove a deactivated user from all chats (devices leave every group, keys rotate); optionally after a set period | v1   |
| Delete an account: a tombstone stays on old messages, direct messages go, the sign-in is released                | v1   |
| Remove a single device (lost phone)                                                                              | v1   |
| Set up organization recovery, approve or deny a person's request with a second admin (see e2ee.md §6.3)          | v1   |
| Reset a person's encryption: account and spaces stay, keys and devices are new (§3.2.7)                          | v1   |
| Invite guests, set expiry and sponsor, see all guests and where they are; extend them, also in bulk (§3.2.2)     | v1   |
| Local accounts: create, reset password/TOTP                                                                      | v1   |
| OIDC group → space/channel mapping ([provisioning.md](provisioning.md) §5)                                       | v1   |
| User groups (`@devteam`)                                                                                         | v1   |

The user list (`GET /admin/users?kind=people`) leaves out the one-time guests of meeting links: they joined
without an account, so there is nothing to administer, and after the meeting they would only pile up as deactivated
rows. They are recognised by the provider name their account is stored under (`teamcraft-meeting-guest`); local
guests, guests of the identity provider, guests invited to a space who haven't signed in yet, deactivated members and
deleted accounts' tombstones stay listed. The console's search asks for `kind=accounts` (people and bots, still without
link guests). A lookup by `ids` returns them too, since the audit log and notices name them. Nothing is deleted.

#### 3.2.1 Deactivating, reactivating, removing and deleting users

Deactivation and removal are two steps (issue #631); deletion is the final one (issue #630):

| Step                      | What happens                                                                                                                                                                                                                                                                                                                                                                                                          | Reversible                                  |
|---------------------------|-----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|---------------------------------------------|
| **Deactivate** (suspend)  | Gateway connections close and can't resume, local sessions end, every request and sign-in (SSO and local) is refused with `account_deactivated`, no pushes are sent (registrations are kept). Memberships, space memberships and devices stay; others see the user as deactivated.                                                                                                                                    | Yes: reactivate, same devices sign in again |
| **Reactivate**            | Lifts a deactivation: the same account signs in again with its devices and whatever memberships it still has. Not possible after a deletion.                                                                                                                                                                                                                                                                          | –                                           |
| **Remove from all chats** | Only for deactivated users. The admin's client signs the user's removal from every channel and members group they are in; members' clients commit it, which rotates the keys (e2ee.md §4.6). Then the server revokes the devices and drops direct messages and spaces.                                                                                                                                                | No: they have to be added again             |
| **Delete account**        | The removal from all chats, then: devices revoked (push registrations and key packages go), identity key, key bag, local account, sessions, profile and recovery shares removed, the OIDC identity released (signing in again creates a new, empty account), 1:1 direct messages deleted. The row stays as a tombstone named "Deleted user" because messages, reactions, the audit log and call history reference it. | No: final                                   |

- **Delete account** (`DELETE /admin/users/{id}`, audit `user_deleted`). Like "Remove from all
  chats", it runs on the admin's client, which needs its device keys: it signs the user's removal
  from every channel and every members group (`GET /admin/conversations?user_id=`; the groups of the
  team and whole-team calendars, calendar.md §9.3, issue #2800) and commits the removal in every group of
  its own where the user is left over, and only then calls the server. The console asks for the
  account's name to be typed and explains deactivating versus deleting. Rules:
  - Admins delete members and guests; only owners delete admins and owners (403). Nobody deletes
    their own account (409 `cannot_delete_self`), and deleting the last active owner (400
    `last_owner`) or admin (409 `last_admin`) is refused.
  - Idempotent: a retry after a lost answer finishes what is left and answers 204; the console's
    second try after a failed channel does the same.
  - **The only channel admin** (issue #2784). The removal of the only channel admin of a channel
    with other people in it is refused (409 `last_channel_admin`, §3.1.1), and the admin deleting
    the account usually isn't in it. So the dialog lists those channels first
    (`GET /admin/users/{id}/last-admin-channels`, `manage_users`; read on the same facts the removal
    is decided on, archived channels included), each with how many others are in it, and the admin
    chooses for each, nothing preselected: **a member becomes channel admin** (the other active
    members who aren't guests of the instance or the channel's space, by name), or **the channel is
    deleted** for everybody (the only choice when just guests or deactivated accounts remain). The
    dialog's delete button refuses until every channel has a choice, with the error at that
    channel's field. The choices follow the admin's role, asked before anything starts: handing over
    takes `manage_workspace`, deleting `delete_channel`; a channel the role allows neither for says
    so and blocks the deletion. On confirm the admin's client carries out the choices before any
    removal: first every new admin, so a channel has its new admin before the old one leaves and a
    failure halfway leaves no channel without one; then the channel deletions, which can't be
    undone, so a refused or lost handover deletes nothing. A new admin is assigned as for an
    orphaned channel (`POST /admin/conversations/{id}/owner`, `manage_workspace`, audit
    `channel_owner_assigned`, §2.5; the server refuses guests of the instance or the channel's
    space) and signed where this device can vouch for the snapshot (e2ee.md §4.6.1). Where it
    can't, the role is the server's word, as for every console assignment, and the admin is told
    after the deletion which channels' new admin isn't confirmed yet, for a workspace admin in them
    to sign. A deleted channel goes as in §3.1.1, signed where it may. Then the removals and the
    deletion follow as before. Every step is idempotent: a member already admin changes nothing, a
    channel already gone counts as deleted, and the list is read again after a failure, without
    the channels already handled. The list, the channel names and the candidates are the server's
    word, like every member list of the console; what makes a new admin count for members is the
    role this device signs for the member the admin picked, and the server still refuses a pick
    that isn't an eligible member. `DELETE /admin/users/{id}` itself refuses (409
    `last_channel_admin`) while the account is still the only admin of such a channel, so a client
    that skipped the choices can't leave one without an admin. A channel the
    person is alone in isn't listed: the removal leaves it without members, findable for an admin
    (§3.1.1). Direct messages are always handled as below, whatever the choices.
  - **Direct messages.** A 1:1 DM with the deleted user is deleted entirely: the conversation, its
    messages and ciphertext, attachments (also in storage) and MLS group state. A group DM stays
    like a channel unless only one other person would remain; then it is deleted like a 1:1 DM. In
    a group DM that stays, the admin's device commits the removal if it is in the group; elsewhere
    the user is listed as left in the group for an admin who is (below). The
    remaining participants' devices drop it with its local history when the gateway announces
    `conversation_delete`, or on their next full sync (`deleted_conversation_ids` of
    `GET /conversations`, remembered for `[policy] deleted_conversations_kept_days`, default 180).
    A DM is found by its participants, not by membership: a removal from all chats before the
    deletion took the membership, but the DM still goes (issue #1066). DMs that deletions before
    that fix left behind are deleted by the account housekeeping, a few accounts per run. A DM or
    group DM under a legal hold, by its ID or through a held person, stays with its content until
    the hold is released; the housekeeping then deletes such a DM (§3.14, data-export.md §4.2).
  - **Channels.** The user's messages stay; clients show the author as "Deleted user" (in their own
    language) in messages, profiles, member lists, conversation titles, search and notifications
    (the shells give the core its translation, `people_names`), and leave the tombstone out of people lists,
    the DM list and the mention picker. Optionally deleting their messages is out of scope: the
    server can't read them.
  - **The identity.** The OIDC issuer of the row gets a `deleted:{id}:` prefix, so the issuer and
    subject pair is free and the identity provider sync no longer sees the account. Only a sign-in
    after the deletion creates the new account: tokens from an earlier sign-in (`auth_time`, else
    `iat`, at or before the deletion), also ones refreshed since, are refused on REST, the gateway
    and device linking with 401 `account_deleted`. To keep the person out for good, disable them at
    the identity provider too.
  - **Signed roster.** A deleted admin or owner stays in the signed roster until an owner signs a
    new one; their devices are revoked, so the entry grants nothing.
- **Users left in encryption groups** (issue #734). The console's "Spaces and channels" lists, as one
  compact list, users still in the encryption group of a conversation the admin's device is in,
  whom the server no longer lists (issue #661): with the account's current name (marked when it is
  deactivated) and where (`#channel`, the direct message with someone, or a deleted conversation).
  "Remove from the group" (and "Remove from all" for several) makes the admin's device sign and
  commit the removal, which rotates the keys; nothing is removed on the server's word alone. The
  admin page of a deactivated user offers "Remove from all chats" also when only such leftovers
  remain.

- **Who triggers what.** An admin deactivates in the console (`POST /admin/users/{id}/deactivate`) and
  removes in a second, explicit step. "Remove from all chats" runs on the admin's client, which
  needs its device keys (desktop app, or a browser with the account set up; otherwise the console
  explains and offers nothing): it lists the user's channels (`GET /admin/conversations?user_id=`),
  signs a removal from each like any admin removal (§2.2), and only then calls
  `POST /admin/users/{id}/remove-from-chats` (409 `conflict` for an active user), which revokes the
  devices and drops direct messages and spaces. A channel that fails leaves the server step out; the
  admin removes again. Recommended for people who left the organization.
- **Automatic removal.** `server_rules.remove_deactivated_after_days` (config `[policy]
  remove_deactivated_after_days`, default none = never): the server removes users that long after
  their deactivation (checked with the account housekeeping). Without an admin's client this is the
  server's removal alone: it ends their memberships and devices on the server, but no client signs
  a removal on its word (security review A8), so the users stay in the encryption groups and are
  listed for admins in the console (issue #661) until an admin removes them. Users the identity
  provider sync deactivated in a burst (10 or more within an hour: an outage or a misconfigured
  provider) are left out of the automatic removal; an admin decides.
- **Guests they sponsor** (issue #212). The console says before a deactivation or a deletion that the
  person sponsors guests, space by space (`GET /admin/guest-sponsorships?sponsor_id=`), and offers to
  hand them over first (§3.2.2). The choice is optional: an urgent deactivation never waits for it,
  nor for a list that couldn't be read. The handovers run first; if one is refused, the account
  is neither deactivated nor deleted and the dialog stays open.
- **Direct messages.** Admins don't sign changes in DMs and group DMs; the server's removal drops
  the user there, and the participants' clients list them for admins like any server-only removal.
- **Their direct messages** leave the participants' main list: a DM or group DM whose other people
  are all deactivated is listed last under "Deactivated accounts", never cut off by "show more",
  and its history stays readable (issue #698).
- **Share links** of a deactivated user are paused (they answer like an unknown link) and work again
  after a reactivation if they haven't expired.
- **Guest links and invitations.** A meeting guest link issued by a deactivated user is paused the same
  way, and answers like an unknown one. A pending invitation of a guest whose sponsor is deactivated
  waits: the invitee gets no access from it until the sponsor is back or the invitation has a new
  sponsor (§3.2.2). Invitations of members are not
  affected, since those people sign in through the organization's identity provider anyway.
- **Bots** a deactivated user created are paused, reason `creator_deactivated`, because that person has
  seen the token. They come back with the person. An admin can bring one back before that only by
  issuing a new token, which also makes them its new creator (a plain "Reactivate" is refused).
- **Channels they own** are not reassigned automatically: the server can't sign a channel role
  (e2ee.md §4.6.1). The channel list's "No owner" filter finds them (a deactivated owner counts as
  none), and an admin assigns a new owner (§2.5).
- **Signed roster.** Roles in the roster are the owners' to sign; the server reports a deactivated admin
  in `GET /role-evidence` and an owner's app takes them off (e2ee.md §3.1.3).
- **Per reason** (`deactivation_reason`): `admin` and `oidc` only suspend; the OIDC sync reactivates a
  user it deactivated once the provider enables them again, with everything intact. Bots that are
  revoked and meeting guests (`left`, turned away, removed from the meeting, access ended) are
  removed from all chats at once: they don't come back.
- **Why removal is separate.** While suspended, the user's devices stay in the groups and new
  messages are still encrypted to them. The server refuses them every request, but a compromised
  server could keep handing them that ciphertext. Removal is what takes them out
  cryptographically: the admin's signed change, committed by members, rotates the keys. The
  server's own removal is only a hint to the clients (security review A8).

#### 3.2.3 The sync with the identity provider, its safety brake and the deactivation sequence (issue #210)

The sync is on as soon as `[oidc.sync] client_secret` (the service account) is set, and **it is required
for production**: without it someone disabled at the provider stays active here. `is_enabled = false`
switches it off (console and log warn).

**What an existing instance sees at the upgrade.** With a secret set and no `is_enabled`, the sync starts
with the first start after the upgrade. Users disabled or deleted at the provider or without a role are
deactivated `initial_delay_secs` later (a backlog over the brake's limit waits for an admin instead),
role changes are picked up, and groups with `sync_groups`. `mode = "dry_run"` shows it first. With
`is_enabled = false` set, nothing changes. Without a usable admin URL, the sync stays off with a warning;
it never stops the server from starting.

**System health** (console) shows the last run, its duration, the changes and a fixed error code (never
the provider's answer, tokens or addresses), how many runs failed in a row, and warns when the sync has
not run for `stale_after_intervals` intervals (default 3), raising the `oidc_sync` alert like other jobs.

**Accounts before the first sign-in.** A run also makes the accounts of the provider's members
(not guests) that don't have one yet, at most `max_created_per_run` (default 100) per run, listed as
"not yet signed in"; one that the provider disables before it ever signed in is removed outright
instead of deactivated. `precreate_accounts = false` turns it off. See
[provisioning.md §6](provisioning.md).

**One run.** It reads the whole provider first: all users, then the role of each. If any of that fails,
or the provider lists nobody while the instance has users, nothing changes. Then it applies; one change
that fails doesn't stop the others and is tried again by the next run.

**The safety brake.** One run may deactivate at most `max(brake_min_allowed, brake_max_percent % of the
active users)` (defaults 2 and 10 %, the share rounded up), and never everybody on an instance of two or
more. Ten percent because deactivations by the sync are suspensions that the provider can undo, so a few
false positives are cheap, while a mistake at the provider usually hits a group or all of the realm; the
floor because a share of a handful of users means nothing. One leaver always goes through, whatever is
configured. While it is engaged:

- A run over the limit holds **all** of its deactivations back (no arbitrary subset goes through), changes
  no roles or groups, is written to the audit log (`oidc_sync_brake_engaged`), and raises the
  `oidc_sync_brake` alert after the hold time.
- Users already held do not block later ones: the next run judges only those who newly appear, so a real
  leaver is deactivated while the others wait. New ones that are themselves too many engage it again.
- Fixing the provider ends it: whoever is no longer planned leaves the list; a list within the limit
  goes through.
- Confirming the list (`POST /admin/oidc-sync/brake/confirm` with the `held_revision` the admin saw, audit
  `oidc_sync_brake_confirmed`) applies it. An owner has to confirm if an owner or admin is on the list. The
  confirmation is stored first and stays on each entry until that deactivation has happened, so a provider
  that is down or a failure doesn't need a second one. A list that changed since is refused (409).

The brake limits what one run may do; several small runs in a row each pass it.

**SCIM.** Identity providers that push accounts through SCIM 2.0 (`/scim/v2`) go through the same
sequence and the same list of held deactivations, with the brake counted per time window instead of per
run, and owners and admins always held for a confirmation ([provisioning.md §7](provisioning.md)). Their
clients and tokens are made, rotated and revoked under System health, "SCIM provisioning". A SCIM client
takes over any existing account of the identity provider whose subject it sends (so an instance in use
can switch to SCIM), and can then disable it within these limits: treat its token like the provider's
own admin credentials.

**Dry run.** `[oidc.sync] mode = "dry_run"` runs the sync and reports what it would do; nothing changes, and
groups are not looked at. `POST /admin/oidc-sync/preview` answers the same for one run, whatever the mode.

**The deactivation sequence.** Every path (admin, sync, bots, meeting guests) goes through one function:

| Step | What happens                                                                                                   | If it fails                                                                       |
|------|----------------------------------------------------------------------------------------------------------------|-----------------------------------------------------------------------------------|
| 1    | One transaction: account marked deactivated, audit entry with `source` (`oidc_sync`, `manual`, `scim`, `system`), the bots the user created paused and audited, a follow-up record | Nothing happened. The sync re-plans the user next run; the admin sees the error   |
| 2    | Gateway connections close and can't resume                                                                     | Cannot fail; a crash ends the connections with the process                        |
| 3    | Local sessions end, the user leaves running calls                                                              | Retried from the follow-up record                                                 |
| 4    | Clients that share a conversation are told; the follow-up record goes                                         | Retried from the follow-up record                                                 |

From step 1 on every REST request, gateway identify and sign-in is refused, whatever happens to steps 2 to
4, so the user can't look deactivated and keep working, or the other way round. Follow-up records are
retried by the account housekeeping and at the start of every sync; a reactivation removes them.

**After the sequence.** Not part of it, by design:

- *Tokens* of the identity provider: not revoked by the server (only the provider can), but refused on every
  request; refresh tokens are the provider's.
- *Push registrations and devices* are kept but unused (reactivation restores them); removal revokes them.
- *MLS removal* needs an admin's device: see §3.2.1 and e2ee.md §4.6.4. Nothing queues it on the server, since
  a server-made removal is no removal to the clients (A8). For people the provider deactivated, an owner's or
  admin's app signs "Remove from all chats" on its own after the grace of the signed policy (`leavers`, Security
  section; default one hour, at most 10 per device and day, never anybody on the roster), see
  [provisioning.md](provisioning.md) §3. The signed change goes into the group, where the next online member
  commits it. The console shows how many deactivated accounts still have devices or memberships
  (`pending_removals`), the list is the Users page.

#### 3.2.2 Guest expiry (issue #212)

A guest's membership of a space carries an expiry and a sponsor, the person who added or invited
them. Both are the server's record, like the membership they belong to: nothing here is signed, and
a compromised server can't gain anything by them that it couldn't by keeping a removed member's
record. The lead times and the sponsor's limit are part of the signed workspace policy (`guests.`),
set in the console's security section; the server enforces them.

| Who                                      | Sees in "ending soon" | Extends                                                     |
|------------------------------------------|-----------------------|-------------------------------------------------------------|
| Workspace admin, owner, space admin      | Their spaces          | Without limit (at most ten years ahead)                     |
| Sponsor who still belongs to the space   | Their guests          | To `sponsor_extension_days` from now (default 120), 0: none |
| Sponsor who left or was removed          | Nothing, no mail      | No                                                          |
| Other member                             | Nothing               | No                                                          |
| The guest                                | Their own             | No, also when somebody made a guest a sponsor               |

- **Before the expiry:** at each lead time of `expiry_notice_days` (default 14 and 3 days before) the
  guest, the sponsor and the space's admins are told once: one `guest_terms_update` on the gateway per
  run, and a mail to the guest and the sponsor without any guest's or space's name. A deactivated or
  deleted person gets none. A guest past two lead times
  at once hears once. A new expiry starts over. The notice in the app comes from
  `GET /guests/expiring`, which also says what the caller may extend to, and stands until the expiry
  changes or passes, so somebody who was offline sees it too; a lost mail is not sent again.
- **Extending** (`POST /spaces/{id}/guests/{user}/extend`, audit `guest_extended`) takes an absolute
  time, so a retry after a lost response changes nothing, and never shortens; a removal, a promotion
  or a later extension at the same moment stands. The general member
  update (`PATCH /spaces/{id}/members/{user}`), adding and inviting with an expiry keep to the same
  limits, and the update is audited the same way; only somebody without limit clears an expiry.
- **Roles:** `invite_guest` covers a guest's own terms only. Making somebody a guest takes
  `demote_to_guest` or managing the space's members (`manage_space_members`, so space admins can). A
  guest made a member loses the expiry.
- **Overview:** the guests tab of the console's users section lists every guest membership, soonest
  expiry first (`GET /admin/guests`), filtered by space, sponsor (a search by the sponsor's name or username, `sponsor_query`, asked 250 ms after the last key), expiring soon, no sponsor (none, or
  deactivated or deleted) and never signed in, with bulk extend, change of sponsor and remove.
- **A new sponsor** (`POST /spaces/{id}/guests/sponsor`, audit `guest_sponsor_changed`) is named by
  whoever manages the space's members (`manage_space_members`), not by a guest and not by the sponsor
  alone, for selected guests (at most 200) or for everything one sponsor, or nobody any more, is
  responsible for in the space.
  - **Who can be one:** an active member of the space, no guest and no bot, who may invite guests there
    (`invite_guest`); `GET /spaces/{id}/guests/sponsors` lists them, and the server checks again
    (409 `cannot_sponsor_guests`).
  - **Pending guest invitations** of the old sponsor move with "everything", so one that waited for
    a deactivated sponsor works again under the new one.
  - **No expiry moves.** The new sponsor extends only to `sponsor_extension_days` from now, like the
    old one. How many guests somebody sponsors isn't limited.
  - **Two admins at once:** a selection names the sponsor the admin saw. If somebody else changed one
    meanwhile, nothing changes and the answer is 409 `guest_sponsor_changed`. A retry after a lost
    answer finds the guests with their new sponsor and succeeds without telling anybody twice.
  - **They are told:** a notice in the app until they close it on one of their devices
    (`new_sponsorships` of `GET /guests/expiring`, `POST /guests/new-sponsorships/acknowledge`) and
    one mail without any guest's or space's name (`guests.handover_subject`, `guests.handover_body`),
    no second one while the notice is unread. Web and desktop show the notice; on Android and iOS
    the mail tells them.
- **A sponsor who leaves without a dialog** (the identity provider's sync, SCIM, the inactivity rule)
  leaves guests without one. Nothing is extended, removed or handed over by itself: the guests keep
  their access until it ends, open invitations wait, and "Needs your attention" in System health
  counts both (`GET /admin/guest-sponsorships`) and opens the guests overview with the filter "no
  sponsor", where they are handed over.
- **At the expiry**, rechecked when the guest is removed, the guest leaves the space and its channels exactly as with a removal (§3.1.1,
  e2ee.md §4.6), audit `guest_expired`, and the guest, the sponsor if still in the space, and the space's admins are told. Their
  messages and files stay, under the retention rules like everybody's; nothing is deleted. The account
  itself remains and signs in to whatever it still belongs to. An admin deactivates or deletes it, or, if
  the policy says `guests.deactivate_accounts_after_days`, the server deactivates a local guest account
  after that many days without a space (§3.1.3); the default is never.

#### 3.2.3 Open invitations (issue #298)

The directory's Invitations tab lists open invitations across spaces, one page at a time. One rule
decides what somebody sees, resends and revokes (`InviteReach` in `services/invites.rs`):

| Who                                                  | Invitations                                     |
|------------------------------------------------------|-------------------------------------------------|
| Holds `manage_space_members` in the space            | All of that space                               |
| Holds `invite_guest` in the space, without the above | Only guest invitations they sent                |
| Anyone else in the space, or who has left it         | None; other people's look like they don't exist |
| Guests                                               | None; the list is refused                       |

Somebody who loses the permission loses their own invitations too; those who manage the space's
members still have them. An address has one open invitation per space; one that expired makes way for
a new one, and a guest account only ever takes guest invitations. Invitation mail counts against the sender's hourly budget
(`limits.max_meeting_mails_per_user_per_hour`, shared with their meetings). Resending goes out at most
once per `limits.invite_resend_interval_secs` (the invitation's own mail counts), and only for a valid
invitation in an unarchived space on a server that sends mail. It uses the current directory policy
and guest domains, and the personal note of the first mail isn't repeated, as it was never stored. Revoking and resending are in the audit log.

Creating an invitation answers `201` whatever became of its mail, and says so in `mail`: `sent`, `not_sent`
(the mail server refused it or could not be reached) or `no_mail_server` (no mail server, or a mail budget
of 0). Listings and older servers leave the field out; clients ignore values they don't know. The apps show a
`not_sent` or `no_mail_server` invitation as created without its mail, and offer a resend for `not_sent`.

#### 3.2.4 Group mentions (issue #206)

`@handle` of a user group notifies its members who are in the conversation, expanded on the sender's
device (e2ee.md §4.4). Admins limit who may do that with `use_group_mentions` (a channel permission, in the
scheme and channel moderation). The server can't read which handle a message mentions, so what it enforces
differs from what devices do:

| Who enforces it | What                                                                                                                           |
|-----------------|--------------------------------------------------------------------------------------------------------------------------------|
| The apps        | No suggestion and no expansion without the permission                                                                          |
| The server      | At most `[limits] max_mentions_without_group_mentions` (default 10) mentioned people per message without the permission        |
| The server      | At most `[limits] max_mentions_per_message` (default 200) for everybody; mentioned people must be members of the conversation  |
| The server      | At most `limits.max_large_mentions_per_user_per_hour` (default 30, `0` off) messages per hour naming more than the first limit |
| Nobody          | Whether a list of people really came from a group, or was typed: a modified client can name up to the limit                    |

`@admins` is a built-in group of the active admins and owners (notifications.md, "Group mentions"); the
notification setting `is_admins_mention_enabled` (admin console, default on) switches it off. Members
(not guests) then learn who the admins are from the rosters, as they would by mentioning them.

Group membership stays visible only to whom it already was: members of the workspace, never guests.

#### 3.2.5 Polls (issue #2120)

Polls are encrypted message content (e2ee.md §4.12), so the server can't see or refuse one. What
admins set:

| What                               | Where                                                                                                    | Default          |
|------------------------------------|----------------------------------------------------------------------------------------------------------|------------------|
| Who may send a poll                | the permission `create_poll` (channel permission; scheme per role, guests too; channel moderation)       | guests, members  |
| Options, question and option text, | admin console, Settings > Limits (`max_poll_options`, `max_poll_question_chars`,                         | 12, 300, 100 and |
| how far ahead a poll may close     | `max_poll_option_chars`, `max_poll_open_days`; file: `[limits]`)                                         | 365 days         |

The apps hold senders to both (they don't offer the poll without the permission, and refuse one over the
limits); receivers count any poll up to 32 options and 1000 characters whatever the limits say. A poll can
be closed by its sender and by the channel's moderators and admins by the signed roles (e2ee.md §4.12), so a
moderator ends a poll the sender left open.

#### 3.2.6 Live Photos and Motion Photos (issue #2181)

A Live Photo (iPhone) or Motion Photo (Android camera) goes out as its still picture plus a short video,
the motion part: a second encrypted attachment of the same message, named from the picture's encrypted
details (e2ee.md §4.5). The server sees two attachments and can't tell which is which. What admins set:

| What                                  | Where                                                                                  | Default |
|---------------------------------------|----------------------------------------------------------------------------------------|---------|
| Whether pictures go out with motion   | admin console, Settings > Limits (`allows_motion_parts`; file: `[limits]`)             | on      |
| Largest motion part (1 MiB to 64 MiB) | admin console, Settings > Limits (`max_motion_part_bytes`; file: `[limits]`)           | 16 MiB  |

The apps hold senders to both (published in `GET /me` as `motion_limits`): with motion off, or a clip over
the limit, the picture goes out alone and the sender sees that the motion was not sent. Each member can
turn motion off for their own sends on their phone (Settings, "Send Live Photos with motion"). Motion parts
count against the attachment quota and retention like any other file.

#### 3.2.7 Resetting a person's encryption (issue #2803)

For somebody who lost all devices and their recovery kit when organization recovery (e2ee.md §6.3) isn't there for
them. The person keeps the account, name, sign-in, spaces and channels and starts with new keys. The protocol, and
why the server can't fake it, is e2ee.md §6.7; this is what admins do and see.

| Action                | Keeps                     | Loses                                           | For                            |
|-----------------------|---------------------------|-------------------------------------------------|--------------------------------|
| Organization recovery | everything                | nothing                                         | whoever is set up for it       |
| **Reset encryption**  | account, spaces, channels | devices, keys, what was only readable with them | everything else is gone        |
| Delete account        | a tombstone               | the account, DMs, spaces, roles                 | somebody who doesn't come back |

- **Where.** "Reset encryption" on the person's page in the console, on desktop and web.
- **Who may reset whom.** It takes `manage_users` and a device with signing keys, like every signed action.

  | Target                                             | Admin | Owner              |
  |----------------------------------------------------|-------|--------------------|
  | Member, guest of a space                           | yes   | yes                |
  | Admin                                              | no    | yes                |
  | Owner                                              | no    | yes, another owner |
  | Oneself                                            | no    | no                 |
  | Bot, meeting guest, deleted or deactivated account | no    | no                 |

  The server checks it by its roles, every client by the signed roster (e2ee.md §6.7.2). A workspace whose only
  owner lost everything stays locked (§2.3.1, "All owners lost"): nobody else's signature could stand in for theirs.
- **What it takes from the identity provider.** Access tokens need the `auth_time` claim. It tells a new sign-in from
  a session that ran before the reset, so a lost device can't take the account over (e2ee.md §6.7.3). Without it the
  reset works, but this protection is off: end the person's sessions at the provider before resetting. The server
  logs a warning when it had to go by the token's issue time.
- **The dialog** says what stays and what goes and asks for the account's name to be typed, like a deletion.
- **Interrupted,** the page says so and offers "Continue reset" and "Cancel reset" to everybody who may reset the
  person; System health lists it under "Needs your attention".
- **Afterwards** the page says that the person can sign in again. Where the identity provider can't vouch for their
  new key, it then asks for the code the person reads out; their app shows it to them on every page. Admins find who
  waits under "Needs your attention". Their chats come back within moments of the confirmation.
- **Channel roles** the person had are not in force with the new key until they are set again (e2ee.md §6.7.5).
- **Setting.** Administration → Security, "Admins that must confirm the new key": part of the signed policy
  (`encryption_reset.confirmations_required`, default 1; decided, e2ee.md §6.7.10, D1). Above 1 the page shows how many
  confirmations there are and whose. The number for organization recovery is a setting of its own (default 2).
- **Audit:** `encryption_reset_started`, `encryption_reset_finished`, `encryption_reset_withdrawn`,
  `encryption_reset_key_confirmed`, each with the admin and the person.
- **Server API:** `POST /admin/users/{id}/encryption-reset`, `POST …/{reset_id}/finish`, `DELETE …/{reset_id}`,
  `PUT …/{reset_id}/confirmation`, and `GET /identity-resets` for every client.

### 3.3 Moderation

Admins can't read reported content unless a member shows it to them:

| Feature                                                                                                                                                                                                                       | Prio |
|-------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|------|
| **Report message**: a member sends the decrypted message + context to the admin team through an E2EE admin channel – the member's explicit choice                                                                             | v1.x |
| Delete a message by ID (from a report): server deletes ciphertext, clients honor a signed delete tombstone                                                                                                                    | v1.x |
| Channel moderators delete messages in their channels                                                                                                                                                                          | v1   |
| Mute/kick a user from a channel (the **channel moderator** role: `moderator`, grants `manage_members`, `delete_others_posts`, `remove_others_reactions`; can't manage roles, properties, privacy or remove admins/moderators) | v1   |

### 3.4 Instance

| Feature                                                                                                           | Prio |
|-------------------------------------------------------------------------------------------------------------------|------|
| Settings: name, logo, colors, space label ("Project"/"Space"/"Team"), file size limits                            | v1   |
| Security policy: `admin_self_join`, org recovery (members/guests, admins required), guest rules, history defaults | v1   |
| Desktop updates: allowed/disabled, channel, pinned/minimum version, mirror (`client_updates`, updates.md §4.4)    | v1   |
| SFU nodes: registration token, health, load                                                                       | v1   |
| Telephony: SIP trunks and their status, hotline config, queues                                                    | v1.x |
| Storage usage (Postgres, S3) per space                                                                            | v1.x |
| Audit log (metadata only), exportable                                                                             | v1   |
| Push setup (APNs, FCM, UnifiedPush)                                                                               | v1   |
| Backups status (a heartbeat from the deployment, System health page; operations.md "Health and alerts")           | v1.x |

**System health** (issue #213, [operations.md](operations.md) "Health and alerts"). Administration →
System health lists the server's checks (database, storage, identity provider, push, media server
and whether its UDP port answers over IPv4 and IPv6, call quality, jobs, expiring keys, the disk,
and the backup and certificate the deployment reports), each as OK, failing, alert, no data or not
set up, and the alerts raised since the server started. Owners and admins see a count on
the Administration menu when a check has failed for the hold time, pushed by the gateway
(`health_alert_update`, to admins only), not polled. It carries names, states, times and numbers,
never content. Thresholds, the probes' interval and timeout, and switching the probes off are under
Settings → Health alerts. Only people who may manage the workspace can read it (`GET /api/v1/admin/health`), and
the console shows the page only to them.

### 3.5 Call backgrounds

Admins upload pictures for the organization's call backgrounds; owners decide how they are used. The
rule is part of the signed workspace policy (`call_backgrounds`, §2.3), so member clients enforce it
themselves and the server can't relax it.

| Mode       | What people may use behind themselves                                                                      |
|------------|------------------------------------------------------------------------------------------------------------|
| `free`     | Anything; the organization's pictures are offered first, next to blur, built-in and own pictures (default) |
| `org_only` | The organization's pictures, blur or nothing                                                               |
| `required` | Always one of the organization's pictures while the camera is on; people pick which                        |

- **Default picture:** optional; preselected, and used when a choice isn't allowed (or none was made
  under `required`).
- **Guests:** exempt by default (`guests_exempt`), so external participants aren't forced into the
  organization's look; owners can include them.
- **Enforcement:** the client applies the rule when a background is chosen and when the camera turns
  on. Under `required`, a device that can't replace the background (no GPU or segmentation model) can't
  turn the camera on, so the room behind the person is never sent. The browser applies the rule the
  same way (#439): it puts the organization's picture behind the person where it runs the effects
  (Chrome, Edge, Firefox and browsers without WebGPU with WebGL2, Safari with WebGPU), and keeps
  the camera off with a hint where it can't (no WebGL2, graphics acceleration turned off). The mobile apps don't send camera video yet; they get the same check when they do.
- **Storage:** the pictures are stored unencrypted (every call participant sees them anyway); the policy
  lists each one with its SHA-256, and clients refuse a picture whose hash doesn't match (e2ee.md §8.1).
- **Admin UI:** Administration → Backgrounds: upload (JPEG or PNG; re-encoded as a Full HD JPEG without
  metadata), delete, order, default, mode and guest exemption. Admins upload; publishing the list is a
  policy change, which needs an owner (`sign_workspace`). A picture the current policy lists can't be
  deleted on the server; removing it from the list first is one step in the UI.
- **Limits:** 50 organization pictures, each up to `max_background_bytes` (8 MiB). Clients also refuse
  pictures over 8 MiB or 36 megapixels before decoding them.
- **Deleting:** a presigned upload URL keeps working until it expires, so a deleted picture's row stays,
  and counts towards the limits, until then; a sweeper (every 10 minutes) then deletes the object once
  more and the row. Uploads announced but never completed are swept the same way. The same applies to
  people's own backgrounds.

### 3.6 Screen sharing

How sharp screen shares may be is part of the signed workspace policy (`screen_share`, §2.3):
`max_resolution` is `uhd` (default) or `standard`. With `uhd`, people can tick "Share in 4K" in the
share options: the share is sent at up to 4K at 30 fps (1440p at 60 fps for motion) and up to 16
Mbit/s per share and viewer, instead of up to 1440p and 8 Mbit/s. With `standard`, the option isn't
offered and a share asked for in 4K is sent at the standard size. Each share starts at the standard
size unless its sharer picks 4K, so the default changes nothing for people who don't.

- **Phones:** the Android app shares the phone's screen at its own size within the standard size
  (it never asks for 4K), so either setting lets it through.
- **Enforcement:** member clients apply it (they read the verified policy); the SFU doesn't check
  picture sizes, so it is a bandwidth setting, not a security boundary. Clients from before the
  setting (#565) offer no 4K. An owner client from before it that signs the policy again drops the
  setting, which means `uhd` until an up-to-date owner client signs again.
- **Admin UI:** Administration → Security → Screen sharing → "Allow 4K screen sharing"; saving is a
  policy change, which needs an owner (`sign_workspace`).

### 3.7 Notetaker (AI transcript and summary of calls)

The notetaker is a participant people can ask into a call; afterwards it posts a summary and the
transcript into the call's conversation. **It sends the call's audio out of the end-to-end
encryption** to OpenRouter and the model's provider (e2ee.md §8.2), so it is off by default and every
participant sees when it is there. Read the data processing notes below before turning it on.

**Setting it up**

1. Create a bot account for it (Administration → Integrations, or `POST /api/v1/admin/bots`) with a
   name people recognize, such as "Notetaker".
2. Run `teamcraft-notetaker` with the bot's token on a host you trust, next to the bridge or on its
   own (`crates/teamcraft-notetaker/teamcraft-notetaker.example.toml`). Each release publishes the
   image `ghcr.io/zeitgleich/teamcraft-notetaker:X.Y.Z` (multi-arch, signed, like the server's;
   `containers/README.md`), and the deployment playbook
   ([teamcraft-deploy](https://github.com/Zeitgleich/teamcraft-deploy)) runs it with its optional
   role `teamcraft_notetaker` (`teamcraft_notetaker_enabled`, off by default). It needs to reach the
   server, the SFU (QUIC/UDP) and `https://openrouter.ai`, and listens on no port. On its first start
   it enrolls a device, like the bridge; keep its database volume (`/var/lib/teamcraft-notetaker`).
   Whoever controls that host can hear the calls the notetaker is in.
3. Administration → Notetaker (owners sign, like every policy page): turn it on, pick the bot account,
   choose who may add it, the models, the language and the summary instructions, and enter the
   OpenRouter API key.
4. Add the bot to the channels where it may be used (Channel settings → Integrations), or let people
   tick "Notetaker joins the calls" when they schedule a meeting. It can only join calls of
   conversations it is a member of, and must be in before the call starts (e2ee.md §8.2).

**Settings** (signed policy group `notetaker`, except the key)

| Setting                  | Default                                 | What                                                                                        |
|--------------------------|-----------------------------------------|---------------------------------------------------------------------------------------------|
| Notetaker on             | off                                     | Whether people can ask it into calls                                                        |
| Notetaker account        | none                                    | The bot account clients treat as the notetaker                                              |
| Who may add it           | members                                 | Members (not guests), or admins only                                                        |
| Anyone may remove it     | on                                      | Off: only whoever added it, people who may add it, and admins                               |
| Transcription model      | `mistralai/voxtral-mini-transcribe-3-0` | Any OpenRouter speech-to-text model; German and English among its languages                 |
| Summary model            | `mistralai/mistral-large-2512`          | Any OpenRouter chat model                                                                   |
| Language                 | automatic                               | Language of transcript and summary; `auto` detects it per piece                             |
| Summary instructions     | built in                                | The prompt: summary, decisions, action items with owners, open questions                    |
| Zero data retention only | on                                      | Requests may only go to endpoints that keep no data and don't train on it                   |
| OpenRouter API key       | none                                    | Write-only; stored encrypted with the settings key (§6.2), its SHA-256 goes into the policy |

The key is never shown again and never sent to member clients; only the bot account the policy names
can fetch it, and the notetaker refuses a key whose hash isn't the signed one. A server without a
settings key (`[secrets]`) can't store it: then put the key into the notetaker's own configuration
(`openrouter.api_key`) and enter it in the console all the same, which signs only its hash.

**In a call.** "Add notetaker" in the call's menu asks it in, for whoever the policy lets add it. It
need not be a member of the conversation before: in a channel where the user manages members, or in a
meeting the user organizes, the button adds it to the conversation first (from its join on, like an
integration bot) and then asks it in. In every other call (a DM or group DM, a channel whose
members somebody else manages, a meeting somebody else organizes) the call moves into a new meeting
room with everybody in it and the notetaker, which is asked in there; the others follow with a tap,
and the conversation itself doesn't change (e2ee.md §8.2, "In every call"). The Android and iOS call
screens offer it too. Scheduling a meeting offers it as the first entry of the people to invite. While it is in the call, everybody sees a banner and a changed encryption
badge, its tile says "Notetaker – transcribing", and it posts a message saying where the audio goes.
"Remove notetaker" (for whoever added it, admins and, by default, anybody) or a meeting host's "Remove"
stops it: it leaves, transcribes what it heard and posts the result. It leaves on its own a minute
after the last person left, and after 4 hours (`limits.max_call_minutes`).

**Costs.** OpenRouter bills the transcription per second of speech and the summary per token. With the
defaults, about $0.21 per hour of speech (Voxtral Mini Transcribe 3, $0.0035 per minute) plus about
$0.01 for the summary of an hour (Mistral Large, $0.50 per million input tokens): roughly **$0.22 per
meeting hour**. Overlapping speakers count once each; silence is not sent. The notetaker logs what
each call cost (`usage.cost` of every request) and the total when it posts.

**Data processing (GDPR).** The organization is the controller of the call audio and the transcript.
OpenRouter (a company in the USA) and the provider that runs the model are processors:

- Conclude a data processing agreement with OpenRouter and check the providers its routing may use
  for your models (with zero data retention on, only endpoints that store nothing); for transfers
  outside the EU you need a transfer mechanism (EU-US Data Privacy Framework or standard contractual
  clauses). The default models are Mistral's, a provider in the EU, but OpenRouter itself sits in the
  middle; whether it processes in the EU depends on your OpenRouter plan.
- Tell people before they join (privacy notice, Art. 13 GDPR) and have a legal basis. In some
  countries transcribing non-public spoken words needs everybody's consent (in Germany § 201 StGB);
  the notices in the app inform, they don't replace consent. In companies with a works council, a
  tool that processes employees' speech is usually subject to co-determination (in Germany § 87 (1)
  no. 6 BetrVG).
- Retention: no audio is kept anywhere in TeamCraft (e2ee.md §8.2). The summary and transcript are
  messages and follow the conversation's retention. The notetaker's own database keeps the messages
  of its conversations like any device; delete the volume when you stop using it.
- Access requests and erasure: transcripts are messages in the conversation; the providers keep
  nothing with zero data retention on.

### 3.8 Importing history from another chat (issue #402)

Teams moving from another chat system bring their channels, direct messages, files, threads,
reactions and read state. The import is end-to-end encrypted like every message: it runs on a client,
`teamcraft-import`, on a host the operator trusts (e2ee.md §4.10). Runbooks:
[Synology Chat](import-synology.md), [Slack](import-slack.md) and [Mattermost](import-mattermost.md)
(issue #209; the last two are converted into the Synology format first, then imported the same way).
The server only lets the import account post with the original order and keeps imports quiet.

**Setting up.**

1. An import account at the identity provider with the TeamCraft `admin` role, used for nothing
   else. One account per instance.
2. `teamcraft-import login` (runbook): it signs in as the import account in the browser and enrolls
   the tool's device, the account's first and only one.
3. An owner confirms the account in the signed roster like any admin (§2.3).
4. Administration → Import (owners sign it, like every policy page): pick the import account and until
   when it may join conversations (default 90 days). This is the signed `import` part of the
   workspace policy (e2ee.md §4.10); "End import" clears the date.
5. Run `teamcraft-import` with the export and the mappings (runbook).

**What the import account may do on the server** while the policy names it and the date hasn't passed
(otherwise 403 `import_not_allowed`), audit `import_*`:

| Endpoint                                              | Does                                                                                                                                                                                                                                                                                              |
|-------------------------------------------------------|---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| `POST /admin/import/users`                            | Pre-provisions accounts from the identity provider by user name (`[oidc.sync]` service account): the account exists before its first sign-in, with the provider's name, e-mail and role; the sign-in finds it by issuer and subject. Unknown, disabled or role-less names come back as not found. |
| `POST /admin/import/dms`                              | The DM of two people, or somebody's notes (one), made if missing, with the import account as a member that is not a participant.                                                                                                                                                                  |
| `POST /admin/import/conversations/{id}/messages`      | Up to 100 encrypted messages in their original order, each with `sent_at_ms`; see below.                                                                                                                                                                                                          |
| `PUT /admin/import/conversations/{id}/members/{user}` | That member's read position (never moved back), favourite and mute, from the old system.                                                                                                                                                                                                          |
| `POST /admin/import/conversations/{id}/finish`        | Marks the conversation's import done (`imported_through`), announced as `conversation_update`.                                                                                                                                                                                                    |

Channels are created, joined, archived and left with the ordinary endpoints; the import account is a
workspace admin. It leaves a DM or notes it imported into with the ordinary
`DELETE /conversations/{id}/members/{its own ID}` once its devices left the group, without a line in
the conversation. While it may import, it passes the rate limits (per user, and per address once it
authenticated from there, for ten minutes after its last request) and the upload limits (per file
and per user): it brings a whole team's history and files at once.

**Imported messages on the server.** They get IDs from one sequence for the whole server, on the
reserved import worker (the highest worker number, which `server.worker_id` may not use), starting
at the Snowflake epoch: imports wait for each other (an advisory lock), so IDs never collide between
conversations and follow the order the importer sends. An ID must stay below the conversation's
first message that wasn't imported (409 `import_window_full` otherwise; with IDs at the epoch that
only happens to a server whose live messages are from its first milliseconds). The row is marked
`is_imported`: it counts for no unread or mention count, causes no push, no reminder, no thread
follow and no `message_create`. Everything else (size limits, thread roots in the same conversation,
the device being the caller's) is checked like a send. A retry with the same client message IDs
returns the stored messages.

Retention judges an imported message by its ID like every message, and an imported ID is from the
start of 2026: a retention period counts imported history as that old, whatever its original date.

**People.** Only mapped accounts take part. Somebody the mapping doesn't name (left the company,
never had an account) is like a deleted account: their channel messages stay and show "Deleted user",
direct messages with them are not imported. Accounts are pre-provisioned so the importer can make
them members before they sign in; until then the conversation says they haven't set up the app yet,
and the importer adds them with the history when they do (it keeps running, `teamcraft-import serve`).
Pre-provisioned accounts are the accounts the identity provider sync makes before a first sign-in
anyway ([provisioning.md §6](provisioning.md)): listed as "not yet signed in", and removed outright
when the provider disables them before they ever signed in.

**Guests.** Guests otherwise see history only from their join on. In the channels, DMs and notes the
import made or took over, the import device also gives the guests the mapping names there the keys
of the import, while the policy's date runs and the workspace state is fresh (e2ee.md §4.10,
"Guests in imported conversations"): they read the imported history and everything from their
join on, not what members wrote in between. Nobody else shares history with a guest, and in a
channel merged into, guests keep seeing it from their join on. So guests can stay guests at the
identity provider during the import; somebody made a member for the import and switched back to
guest later keeps what they got. On the server, a member the import account adds to a conversation
whose import it finished, while the policy's date runs, is marked (`memberships.sees_imported_history`,
gone with the membership); such a guest lists the conversation's messages, files and lines from
before their join like a member, other guests from their join on. The migration marks memberships an
earlier import made, from the audit log: additions by an account that imported, from its first
import on, to conversations whose import was finished.

**The import account in DMs.** Clients leave it out of a DM's name and member list and show the
banner of e2ee.md §4.10 instead; elsewhere it is an ordinary admin account.

**After the import.** `teamcraft-import report` lists per conversation what was imported and skipped
(with the reason), who is still missing, and the old system's webhooks to recreate as bridge sources
(docs/bridge.md, "Sources"; their tokens are not carried over). Once nobody is missing the import
account has left everywhere; then end the import (above) and deactivate the account.

### 3.9 Voice messages

Voice messages (#204) are part of the signed workspace policy (`voice_messages`, §2.3): `enabled`
(default on) and `max_minutes`, the longest recording (default 10, 1 to 60; the console offers 1, 2,
5, 10, 30 and 60 minutes). Off, the composer has no record button; audio files can still be attached.
A recording stops at the maximum and waits for the user to send or discard it.

- **Enforcement:** member clients apply it, like `screen_share`; a voice message is an encrypted audio
  file, so the server can't tell one apart and doesn't check. A policy signed before the setting
  reads as the defaults.

### 3.10 Problem reports (issue #1362)

Who receives "Report a problem" reports is part of the signed workspace policy (`bug_reports`,
§2.3), so a hostile server can't redirect them: the owners and admins of the verified roster
(default), or people an owner names. A report reaches them as an end-to-end encrypted group DM with
the reporter; admins never get access to anything else through it. Details, the debug log and its
redaction: [bug-reports.md](bug-reports.md).

- **Admin UI:** Administration → Security policy → Problem reports; saving is a policy change, which
  needs an owner (`sign_workspace`).
- **Forwarding:** a recipient who wants the developers to look at a report writes the issue
  themselves, leaving out what the reporter wouldn't want there. Nothing goes out automatically.

### 3.11 Custom emoji (issue #207)

Admins and owners add the workspace's own emoji under Administration → Emoji: a name (`:ship_it:`,
2 to 32 lower-case letters, digits, `_` or `-`, none a built-in emoji has) and a still PNG or WebP
picture. They rename and delete them there too. Everybody uses them in messages and reactions,
through the emoji picker's "Workspace" section and the `:` suggestions of the composer.

- **Who:** `manage_workspace` on the server, and on every device an admin or owner of the verified
  roster, whose device signs each emoji (e2ee.md §4.13). Members adding their own emoji, enabling
  emoji per space, and reporting one are left for later in #207.
- **Storage:** unencrypted in object storage, like the organization's call backgrounds; the server
  operator can see the pictures, which the page says. Messages that use them stay encrypted.
- **Limits** (`[limits]`, also Settings → Limits): `max_custom_emoji` (500 emoji),
  `max_custom_emoji_bytes` (64 KB per picture) and `max_custom_emoji_side_px` (128 px). The server
  and the apps check them; animated pictures are refused until #201's reduced-motion rules cover them.
- **Deleting:** the picture is deleted from storage at once. Messages that use the emoji keep showing
  it on devices that hold the picture, and show the `:shortcode:` elsewhere; nothing in a message
  changes.
- **Audit:** `custom_emoji_added`, `custom_emoji_renamed` and `custom_emoji_deleted`.

**Stickers (issue #2132).** Under Administration → Stickers, admins and owners create sticker packs
(a name of up to 64 characters), add pictures to them with a name (as for emoji, unique within the
pack) and an alt text (required: what screen readers say and what apps without the picture show),
and rename, edit, reorder, remove and delete. Everybody sends them from the composer's picker
(Emoji | Stickers on web and desktop) or the sticker sheet (Android, iOS).

- **Who:** as for emoji: `manage_workspace` on the server, and on every device an admin or owner of
  the verified roster, whose device signs each version of a pack (e2ee.md §4.14). Packs are
  workspace-wide; per-space packs and members' own packs are left for later.
- **Storage:** as for emoji, unencrypted, keyed by the picture's SHA-256. A picture no pack names any
  more is deleted from storage a day after its upload (so a pack being put together keeps its
  pictures).
- **Limits** (`[limits]`, also Settings → Limits): `max_sticker_packs` (50), `max_stickers_per_pack`
  (120), `max_sticker_bytes` (256 KB per picture) and `max_sticker_side_px` (512 px), with ceilings
  of 500, 500, 1 MB and 1024 px. Still PNG or WebP only, as for emoji.
- **Deleting** a sticker or a pack changes no message: devices that hold the picture keep showing
  it, others show the message's fallback text (`[Sticker: alt text]`).
- **Audit:** `sticker_pack_added`, `sticker_pack_changed` and `sticker_pack_deleted`.

### 3.12 Profile pictures (issue #2071)

Where people's pictures come from is part of the signed workspace policy (`directory`), under
Administration → People:

| `avatar_source`     | What shows                                                                                                          |
|---------------------|---------------------------------------------------------------------------------------------------------------------|
| `user` (default)    | Everybody's own picture, uploaded and cropped in the app (desktop, web, Android, iOS); otherwise the initials       |
| `identity_provider` | The identity provider's picture (OIDC `picture` claim, SCIM `photos`); without one, the own picture or the initials |

- **Override:** with `identity_provider`, `allow_avatar_override` (off by default) lets people set
  their own picture, which then shows instead. Without it, people can change their picture only while
  the provider has none for them; the apps then show the picture read-only and say it comes from the
  organization's sign-in. The server refuses an upload or removal with `avatar_from_identity_provider`
  (403), and every profile carries `can_change_avatar` for the apps.
- **Import from the provider:** only while `avatar_source` is `identity_provider`. A SCIM write
  imports `photos` (the primary one, else type `photo`, else the first; a URL or a `data:` URI) and
  a replace without `photos` removes the provider's picture (docs/provisioning.md §7.2). A member's
  sign-in whose token has a `picture` claim imports that URL when it differs from the imported one (a
  token without the claim changes nothing: providers often leave it out of access tokens), but only
  while no SCIM client manages the person: SCIM takes precedence, so two differing sources never take
  turns. After switching to `identity_provider`, a person's picture arrives with their next request
  (OIDC) or the provider's next write (SCIM).
- **Import queue (issue #2125):** imports run in the background, one per person at a time; a source
  that arrives meanwhile is imported next (only the newest), and a removal or newer source makes the
  running import throw its picture away, so an older picture never comes back. At most
  `max_concurrent_avatar_imports` (4, read at start) run at once, and they wait for the picture pool
  instead of failing as busy; a SCIM write waits for a free import, which slows a bulk sync down to
  what the server imports. A failed import (OIDC or SCIM) is tried again after an hour or when the
  source changes.
- **The picture attribute must be admin-managed:** the server fetches whatever URL the `picture`
  claim or `photos` names. If people can edit the identity provider attribute behind it (a self-service
  profile field), a member can make the server send blind GET requests: to any public HTTPS URL, and to
  any path on the identity provider's own origin, which may be on a private network. Map `picture`
  and `photos` only from an attribute that admins or the directory sync set, never one users edit; in
  Keycloak, keep the attribute out of the user profile's user-editable attributes (`edit` permission
  for admins only).
- **Fetching (SSRF):** the server fetches picture URLs itself: `https` only and public addresses only
  (checked by the URL and again when the name resolves, redirects too, at most three), except URLs on
  the identity provider's own origin (the issuer's scheme, host and port), which the operator
  configured. Phase timeouts (connect 5 s, read 10 s, 30 s in all) and `max_avatar_bytes` bound a
  fetch. Picture URLs are not logged; they may carry a token of the provider's.
- **Checking:** uploads and provider pictures go through the same step: PNG, JPEG or WebP of the
  declared type (SVG and everything else refused), decoded within the decoder limits on the picture
  pool (`max_concurrent_image_decodes`, `image_decode_timeout_secs`), turned as their EXIF orientation
  says, cut to the middle square and re-encoded as a PNG of at most `avatar_side_px` (512 px) per side.
  What is stored has no metadata, and the client's dimensions are never trusted.
- **Limits** (`[limits]`, also Settings → Limits): `max_avatar_bytes` (1 MiB, the upload or the
  provider's file) and `avatar_side_px` (64 to 2048 px); in the config file only,
  `max_concurrent_avatar_imports` (4).
- **Storage:** unencrypted directory data in object storage (e2ee.md §4.4), served through presigned
  URLs to everybody who may see the person. Each person has at most two pictures, their own and the
  provider's; both go with the account (admin.md §3.2).

### 3.13 Call recording (issue #216)

Whether people may record calls is part of the signed workspace policy (`call_recording`, §2.3),
under Administration → Security → Call recording. It is **off by default**.

| Field         | Default       | Meaning                                                                                                                |
|---------------|---------------|------------------------------------------------------------------------------------------------------------------------|
| `recorders`   | `off`         | Who may record: `off`, `admins` (owners and admins), `members` (everybody but guests) or `recorder_bot_only` (#2273)   |
| `max_minutes` | `120`         | The longest recording, 1 to 480 minutes; the console offers 30, 60, 120, 240 and 480                                   |
| `local_files` | `allowed`     | "Allow saving recordings as files": the recorder may save a recording, unencrypted (#2116)                             |
| `bot`         | none          | The recorder bot's account (#2273): records the calls of its conversations unattended; required by `recorder_bot_only` |
| `consent`     | `notice_only` | "Ask everybody for consent" (`all_consent`, #2115): a recording records only the voices of those who allowed it        |
| `video`       | `audio_only`  | "Record video too" (`audio_and_video`, #2250): the desktop app also records what its call screen shows                 |

- **How it works:** the server can't record (calls are end-to-end encrypted), so a participant's
  app records what it plays and its own microphone, and posts the file, encrypted, into the call's
  conversation when the recorder chooses to (e2ee.md §8.3). In this version the desktop app and
  the browser record; the phone apps show that a call is being recorded but don't record.
- **Everybody is told:** every app shows a recording indicator with the recorder's name for as long
  as the recording runs, plays a short tone when one starts, and shows people who join later that
  the call is being recorded, with the choice to leave. The notice is signed by the recording
  device, so the server can't hide it from a member it reaches or end it on screen.
- **It can't prevent covert recording.** Anybody in a call can record it with a screen recorder,
  another device or a modified app that tells nobody. The policy and the notices make compliant
  recording visible and governed; they are not a technical barrier. Tell people so.
- **Consent:** whether a recording needs the consent of everybody recorded depends on the
  jurisdiction (in some, every participant must agree; in others, informing them suffices). Check
  with your data protection officer before allowing recording, and say in your internal rules when
  it is acceptable. The `consent` setting picks between the two:
  - `notice_only` (the default): everybody is told, and objecting means leaving the call.
  - `all_consent` ("Ask everybody for consent", #2115): a recording first asks everybody in the
    call ("Allow" / "Don't allow"). It starts once everybody answered; the recorder can also start
    it without those who haven't answered yet. Only the voices of those who allowed it are in the
    recording: who declines (or hasn't answered) stays in the call, marked "Not recorded" on their
    tile, and is left out of the file. Who joins later is asked too and is left out until they
    allow it; anybody can change their answer while it runs, which takes effect from then on. Each
    answer is signed by the answering device, so neither the server nor the recorder can claim a
    consent nobody gave (e2ee.md §8.3). The recorder bot asks the same way and starts without who
    hasn't answered after `consent_wait_secs` (operations.md). In a recording with video, who is
    left out shows as a blank tile marked "Not recorded"; their picture never goes into the file.
  - The same limit as above applies: a modified app can record anybody; the setting governs
    compliant apps. An owner app from before the setting re-signs without it, which reads as
    `notice_only`; a value from a newer app reads as asking.
- **Video:** with "Record video too" (`audio_and_video`, off by default) a recording made in the
  desktop app is a video of what the recorder's call screen shows: screen shares first, then the
  speaker or the gallery, about 160 MB an hour instead of about 14 MB for the sound only. Plan the
  conversations' storage for it. The browser, the phones and the recorder bot keep recording the
  sound only. The setting is signed like the others; an owner app from before it re-signs without
  it, which reads as sound only.
- **Storage and retention:** a posted recording is an encrypted attachment of the call's
  conversation, readable by its members only, and the conversation's retention applies to it.
  While a recording runs, the file is on the recorder's computer, encrypted, in the app's private
  folder (in the browser: the site's private storage, or memory where the browser has none), and it
  is deleted there once posted or discarded. A desktop app that crashes, is killed or quits keeps
  the recording, encrypted, and offers it again at its next start (an unfinished one up to a few
  seconds before the crash); signing out deletes it. In the browser, closing or reloading the tab
  loses a recording that wasn't posted.
- **Saving as a file:** with `local_files` allowed (the default), the recorder can also save a
  recording as a file on their device, after a warning that the file is then **unencrypted**:
  from then on it is outside TeamCraft's encryption, retention and deletion, wherever they put it.
  Turn it off where recordings must stay in the encrypted conversation; the desktop app checks
  the signed setting itself. An owner app from before the setting re-signs without it, which
  reads as allowed.
- **Enforcement:** member apps apply the policy, like `screen_share`: the recording app checks it
  before it starts, and every app says so when somebody records whom the policy doesn't allow. A
  modified app can ignore it (see above). An owner app from before the setting re-signs without it,
  which reads as `off`.
- **Audit:** every recording that starts and ends is an entry in the audit log (§4): "Call
  recording started" and "Call recording stopped", by the person whose device records, on the
  call's conversation, with the number of devices in the call and how long it ran (#2117). The SFU
  reports them from the signed notices it passes on, so the log shows what the people in the call
  were shown, and a modified app can't leave out or make up an entry for anybody but itself; a
  recording made without a notice (a screen recorder, a modified app) is in no log, as on nobody's
  screen. Metadata only: never a file name or anything of the recording.
- **Recorder bot (#2273):** for the compliance case, where certain calls must always be recorded,
  a bot account records them without anybody pressing a button (`teamcraft-recorder`, run as in
  operations.md, "Recorder bot"):
  - **Setup:** create a bot account (Administration → Integrations), pick it as "Recorder bot"
    under Security → Call recording, and add it to the channels whose calls must be recorded. It
    joins every call people start there (never starting one itself), records it, and posts each
    recording, encrypted, into the call's conversation, readable by its members like any
    attachment. A call longer than `max_minutes` is posted in parts.
  - **Modes:** with `recorder_bot_only` only the bot records: people's record buttons show
    disabled with "Your organization records calls with its recorder only". In `admins` and
    `members` the named bot records too, next to the people the mode allows. With `off` nobody
    records, the bot neither: it leaves the calls it is in. The server accepts only an active bot
    account as the recorder; apps trust only the owners' signature, so the server can't make any
    other account the recorder, and treat every other bot account as a guest (never a recorder).
  - **Everybody is told,** as for a person: the bot's own signed notice shows "Recorded by
    Recorder" (the bot's name) in every app, with the tone, the banner and the choice to leave;
    the audit log has its entries. It never records unannounced: when the server doesn't confirm
    its notice for 30 seconds, it stops and says so in the conversation.
  - **It ends end-to-end encryption for the calls it records,** on the machine it runs on: it is a
    participant with the call's keys, like the notetaker. Run it on infrastructure you trust as much
    as the people's devices, not on the untrusted VPS of the server. Its takes are sealed on its
    disk while it records (the key only in the process), and decrypted only for the upload.
  - **What can go wrong, and what the conversation is told:** the bot restarting mid-call loses the
    part being recorded (it rejoins and says so); a host removing it from a call, a call whose keys
    it doesn't get, a nearly full disk or a failed write end the recording of that call with a
    message in the conversation.
- **Later steps:** consent from everybody before a recording starts, and leaving people out of it
  (#2115); video (#2250).

### 3.14 Legal hold and compliance archive (issue #211)

A **legal hold** keeps a conversation for a case: retention doesn't delete its messages, files or
search segments, the inactivity policy doesn't delete it, deleting it (or its space) is refused until
the hold is released, and a message its author deletes stays on the server, hidden, until then;
leaving a space keeps it, without members. A hold names a channel, or a **person** (issue #2135):
then every channel, direct message and group they are in is held, also the ones they leave while
held, or only their direct messages and groups. Deleting an account keeps the held direct messages
that would go with it. A hold placed at the same moment as a deletion either stops it or is refused
for the deleted conversation (data-export.md §4.2). Holds are part of the signed workspace policy
(`compliance_archive.legal_holds` and `person_holds`, §2.3), under Administration → Retention → Legal
hold.

- **Who:** owners place and release holds; their app signs the policy. Admins see the list read-only.
- **What the console offers:** channels, and people with what their hold covers ("All their
  conversations" or "Their direct messages and groups"); the table says what each hold covers. It
  doesn't list other people's direct messages (§2.1 shows channels only), so those are held through
  the person. A hold by a direct message's ID is accepted through the API.
- **Reference:** each hold carries the organisation's case reference (1 to 64 characters). Every member
  of a held conversation sees it in a banner, and the signed policy is readable by everybody signed
  in: use a case number, never a person's name or the reason.
- **Members are told:** a held conversation shows "This conversation is under legal hold" with the
  reference to every member, also when a person's hold covers it, from the verified policy: the server
  can't fake it, though like any policy update it can delay or withhold a newer one. Desktop, web,
  Android and iOS show it, from the same shared list, so person holds show everywhere.
- **Audit:** placing and releasing a hold are audit entries with the owner who signed it, on the
  conversation or the person; deletions a released hold had kept are "Held deletions applied".
- **Limits:** a hold keeps what is on the server against the routine deletions, not against a hostile
  operator; edits and reactions of a deleted message stay until retention either way
  (data-export.md §4.2).

The **compliance archive** (an archive device that keeps every covered conversation and exports it
for auditors) is designed in data-export.md §4.1 and e2ee.md §11 (issue #2134). The policy can pin the
archive account already; `compliance_archive.mode` stays `off`, and the server and the owners' apps
refuse `on` until member apps add the archive. An export will need at least two admins' signatures
(`exports.approvals_required`).

### 3.15 Link previews (issue #2107)

Whether messages show previews of their links is part of the signed workspace policy
(`link_previews`, §2.3), on the security policy page: **Off** (the default), **All sites**, **All
except listed sites** or **Only listed sites**, with a list of host names for the last two (one per
line, at most 500; `example.com` covers its subdomains). The list field is disabled, not hidden,
while the choice doesn't use it, and keeps what was typed so switching back restores it.

- **Checks:** the console checks the list on save with the same rules as the server (a host name per
  line, no URL, port or path; at least one site for "only listed"); a wrong line is named at the
  field and gets the focus. It stores the entries in their canonical form (lower case, punycode).
  The rules and the matching are in e2ee.md §12.
- **Enforcement:** member clients, on both sides: the sender's device makes previews only of allowed
  sites (every redirect hop and the image host included, never of `localhost` or private and
  other non-public addresses, whatever the list says), and receivers drop previews of sites the
  current policy doesn't allow, also of messages sent before the change. The server can't see links
  and only checks the list's form.
- **Privacy:** the sender's device opens the link to make the preview, so the linked site sees the
  sender's IP address; the console says so. The web client makes no previews (browsers can't read
  other sites' pages) but shows those others sent, under the same policy.

### 3.16 Direct connections in calls (issue #127)

Whether two devices in a 1:1 call may send their media directly to each other instead of through
the SFU is part of the signed workspace policy (`direct_media`, §2.3), on the security policy page
under Calls: **Off**, **Between members** (the default) or **Everyone, guests included**. A direct
path shows each side's IP addresses, local network addresses included, to the other side; the
console says so next to the choice. How it works: ARCHITECTURE.md §6.7; what it reveals and to
whom: e2ee.md §8.4.

- **Enforcement:** each member's app, for itself: it offers a direct path only when the policy it
  verified allows it for the other side, and ignores offers otherwise. The server can't enable it
  (it can only drop offers, which keeps the call on the SFU). Guests' apps follow the policy of the
  instance they joined; "Between members" never connects a guest directly.
- **People:** everybody can turn it off for themselves under Settings → Calls ("Connect directly in
  calls"); it follows the account to all their devices. Either side's "off" keeps the call on the SFU.
- **Calls stay end-to-end encrypted** on either path, with the same DAVE keys; the policy is about
  addresses, not about content.

### 3.17 Calendars (issue #2555)

Administration > **Calendars** (docs/calendar.md §9.4). Metadata only: nobody reads an entry here.

| Part                        | What                                                                                                                                                                                                                                                       | Who                                             |
|-----------------------------|------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|-------------------------------------------------|
| Calendar rules              | Signed policy: CalDAV (`calendar_caldav`), busy times (`calendar_free_busy`), subscribe links, retention (`calendar_retention`, months), e-mail reminders (`calendar_email_reminders`, needs mail sending), reminders per entry (`calendar_max_reminders`) | Owners sign, admins see                         |
| Team calendars              | Per space: name, members, entries, protection, last change; archive, restore, delete (`GET /spaces/{id}/team-calendars`)                                                                                                                                   | Server admins; the endpoint space admins        |
| Meetings of people who left | Scheduled meetings ahead whose organizer is deactivated; cancel (`GET /meetings/left-behind`, `POST /meetings/{id}/cancel-left-behind`)                                                                                                                    | Server admins; space admins and co-hosts by API |
| CalDAV access of a person   | App passwords and subscribe links: name, kind, calendars, last use; revoke (`/admin/users/{id}/calendar-access`)                                                                                                                                           | Server admins                                   |

- **Retention** is done by the apps that manage a calendar, with signed deletions, once a day: the
  server can't see when an encrypted entry ended. A legal hold keeps a calendar (its space's members
  group held, or its owner held with scope `all`): the apps skip it, the server refuses to delete it.
- **Limits** (calendars per user and per space, entries per calendar, entry size, how long deletions
  are reported) stay under Settings > Limits.
- **Deleting an account** deletes its personal calendars unless a legal hold keeps the person.
- **Audit entries:** `team_calendar_created`, `team_calendar_deleted`, `team_calendar_protection_changed`,
  `calendar_access_created`, `calendar_access_revoked` (with `by_admin` when an admin revoked) and
  `left_behind_meeting_cancelled`.
- Space admins rename and recolour team calendars in the calendar area, where their app signs the
  calendar's anchor (e2ee.md §4.15); the console doesn't offer it for that reason.

## 4. Audit log

Every admin action, recovery, device change and role change is logged with actor, target and time.

- Admins see the full log.
- Members see admin actions affecting their conversations as system messages. Archiving,
  converting and moving a channel show as lines each member's device derives from the server's
  record of the channel ("This channel was archived"); the member who made the change is named only
  when their own encrypted announcement matches it (e2ee.md §4.9, issue #818). Until channel
  properties are signed, the change itself is the server's word.
- Users see actions affecting themselves (device removed, recovery started) in their security settings.
- The log contains metadata only, never message content.
- Legal holds placed and released (`legal_hold_placed`, `legal_hold_released`) name the owner who
  signed the policy, the conversation and the case reference (§3.14).
- Call recordings (`call_recording_started`, `call_recording_stopped`, §3.13) name the person whose
  device records and the call's conversation; the detail has the call, the device, the number of
  devices in the call (at the start; at the stop the most at once while it ran), and at the stop
  how long it ran in seconds and how it ended (`stopped`, or `left`: the device left the call, or
  the SFU no longer had it, without a stop). The console words the detail; the export keeps it as
  JSON.

### 4.1 Server API of the admin features

What the server offers for the features above (all under `/api/v1`; instance admins unless noted).

| Feature                                  | Calls                                                                              |
|------------------------------------------|------------------------------------------------------------------------------------|
| Announcement banner                      | `PUT/DELETE /admin/announcement`; everybody: `GET /announcement`, `POST /announcement/{id}/dismiss` |
| Channels without an admin                | `GET /admin/conversations?orphaned=true`, `POST /admin/conversations/{id}/owner`   |
| System messages from the audit log      | `GET /conversations/{id}/system-events` (members), live as `system_event` gateway events |
| Permission scheme                        | `GET/PUT /admin/permission-scheme`, `GET/PUT /admin/spaces/{id}/permission-scheme` (grant, revoke, inherit) |
| Move a channel to another space         | `PUT /conversations/{id}/space` (`manage_space_properties` in both spaces; audit `channel_moved`, system event `moved`) |
| Channel moderation for members / guests  | `GET/PUT /admin/conversations/{id}/moderation` (channel admins use `PATCH /conversations/{id}`) |
| Local guest accounts                     | `POST /spaces/{id}/local-guests`, `POST /admin/local-accounts/{user}/activation`   |
| User groups                              | `/user-groups` (create, edit and manage members need `create_user_group` / `manage_user_group_members`) |
| Organization recovery                    | `/org-recovery/...`, see e2ee.md §6.3.1                                            |
| Share links                              | `/shares` (members), public `/shares/{id}`; `[shares]` configuration               |
| Call backgrounds                         | `POST /admin/backgrounds`, `POST /admin/backgrounds/{id}/complete`, `DELETE /admin/backgrounds/{id}`; everybody: `GET /org-backgrounds/{id}/download` |
| Brands (§6)                              | `GET/POST /admin/brands`, `PUT/DELETE /admin/brands/{id}`, `POST /admin/brands/{id}/take-over`, `GET/PUT/DELETE /admin/brands/{id}/assets/{slot}` |
| Mail server (§6.2)                       | `GET/PUT/DELETE /admin/settings/mail`, `POST /admin/settings/mail/test`            |
| A brand's own mail server (§6.2)         | `PUT/DELETE /admin/brands/{id}/mail-server`, `POST /admin/brands/{id}/mail-server/test`; read in `GET /admin/brands` |
| Calendar (§6.2)                          | `GET/PUT/DELETE /admin/settings/calendar`, `POST /admin/settings/calendar/test`    |
| Instance settings (§6.3)                 | `GET/PUT /admin/settings`, `DELETE /admin/settings/{section}`                      |
| Deactivate, reactivate, remove (§3.2.1)  | `POST /admin/users/{id}/deactivate`, `.../reactivate`, `.../remove-from-chats`      |
| Admin join requests (§2.4.1)             | `GET /admin-join-requests`; `POST /conversations/{id}/admin-join-requests`, `POST .../{user}/approve`, `DELETE .../{user}` (owners decide, the admin withdraws) |
| Delete an account (§3.2.1)               | `DELETE /admin/users/{id}`; before it `GET /admin/users/{id}/last-admin-channels`  |
| Guests' sponsors (§3.2.2)                | `GET /admin/guest-sponsorships`, `GET /spaces/{id}/guests/sponsors`, `POST /spaces/{id}/guests/sponsor` |
| SCIM clients (provisioning.md §7)        | `GET/POST /admin/scim/clients`, `POST /admin/scim/clients/{id}/token`, `DELETE /admin/scim/clients/{id}`; the endpoint itself is `/scim/v2` with the client's token |

Session length, idle timeout, required second factor, display name format and the privacy of names and
e-mail addresses, and the presence switches (statuses on/off, custom status on/off, presets, away
timeout, last seen on/off) the thread options (threaded view on/off, auto-follow default) and the allowed guest e-mail domains
(`guests.allowed_email_domains`: invitations, meeting invitees and guest sign-in; added to the server's
`[guests] allowed_email_domains`) are part of the signed workspace policy; the server enforces them. The display name format and the full name/e-mail privacy apply
to every response that names a person (directory, member lists, `/me`, meeting attendees, gateway events)
and to the names in e-mail the server sends (iCalendar organizer and attendees, `{inviter}`); only the
admin console's user list shows the identity provider's name, because admins must recognise accounts. A permission scheme change
cannot touch the owner role or `sign_workspace`, cannot give guests permissions beyond channel content
and direct messages, and cannot change instance-wide permissions inside a space.

## 5. Admin UI

Part of the regular client (desktop/web) under "Administration", visible only to admins. No separate
admin app, so admin actions get signed with the admin's device key.

## 6. Settings: GUI vs config

Everything an admin changes while the instance runs is changed in the admin console. The
configuration file (`teamcraft.toml`, written by the deployment playbook) is for **bootstrap**: what
the server needs before it can read its database, and what the layers in front of it must agree on.
For runtime settings it is the **seed**: a setting nobody changed in the console comes from the file
(`source = config`); changing it in the console stores it in the database (`source = database`) on
top, and "Reset to configuration file" removes the stored value again. So a fresh deployment works
from the file alone, and a later playbook run never overwrites what an admin set in the console.

Every change is an audit log entry (`brand_*`, `mail_settings_*`, `mail_test_sent`,
`calendar_settings_*`, `calendar_test`, `settings_updated`, `settings_reset`) with what changed but
never a password. All endpoints need `manage_workspace` (instance admins and owners).

| Area              | Console page                                 | In the configuration file                                                                                                              |
|-------------------|----------------------------------------------|----------------------------------------------------------------------------------------------------------------------------------------|
| Brands            | Administration → Brands                      | `[[brands]]` (seed, read-only until taken over), `[branding]`                                                                          |
| Mail server       | Administration → Mail                        | `[mail.smtp]` (seed; `[meetings.smtp]` if that is missing)                                                                             |
| Instance settings | Administration → Settings                    | `[policy]`, `[notifications]`, `[shares]`, `[limits]`, `[integration]`, `[local_accounts]`, `[mail]` texts, `[meetings]` texts (seeds) |
| Signed policy     | Security, Retention, Updates, Backgrounds, … | none: owner-signed, see §2.3                                                                                                           |

### 6.1 Brands

Admins list, create, edit and delete brands (docs/branding.md §2.1): display name, organization name,
host names, e-mail domains, colors for the light and dark theme (with a live preview and a contrast
check), the default colour theme and which themes people may pick (branding.md §5.1, with a live
preview of the default), login title and text per language, support/privacy/terms/imprint links, the mail sender
(name and From address) and the images (logo, icon, favicon, each with a dark variant), which are
kept in the object storage. Brands of the configuration file are shown as "from configuration file"
and are read-only; "Take over into the database" copies one (with its images) into the database,
where it can be edited. Deleting a database brand that replaced a configuration brand brings the
configuration brand back.

**Host names** are bootstrap: the reverse proxy and TLS layer must route and certify every host name,
so a brand can only use host names the server is deployed for, `[branding].served_hostnames` plus the
host names of `[[brands]]`. The console shows each served host name with the brand it selects now
(or none). A per-brand content security policy and extra connect origins stay in the file: they
widen what the web client may load and talk to.

### 6.2 Mail server and calendar

Mail the server sends (invitations, activations, digests, guest notices, meeting invitations, test
mail) goes through one SMTP server: host, port, security (STARTTLS, TLS, or none for a server on the
same machine only), user, password, default sender address and name. Brands may have their own
sender (§6.1). The page shows the delivery status since the start (last success, last failure and
its error) and sends a test mail. "Mail per brand" lists each brand's sender, the server its mail
goes through and how a brand's own server is doing.

**A brand's own mail server.** Brands of different organizations often need their own relay, SPF and
DKIM. The brand editor has an "Own mail server" section: host, port, security, user and password,
with its own test mail and delivery status. The checks are those of the instance's server. The
sender stays in the brand's settings, and a brand needs a sender address before it can have a
server. An empty host (or `DELETE`) means the brand uses the instance's server, as without one. Only
database brands have one: take a configuration brand over first (§6.1). Deleting a brand deletes its
server. Instance admins (`manage_workspace`) read and change it, like the instance's server; changes
and test mails are in the audit log (`brand_mail_server_updated`, `brand_mail_server_removed`,
`brand_mail_test_sent`), never the password.

The mail of a brand takes the brand's server: the recipient's home brand for digests and guest
notices, the brand of the recipient's domain or else the inviter's for invitations and activations,
the organizer's for meeting invitations. Each server is a transport of its own. A broken one fails
only its own brand's mail and shows that at the brand, and its mail **never** moves to the instance's
server, which would send with the wrong SPF and DKIM. Jobs that mail many people run one queue per
server side by side. On every server, the instance's own too (#743), one mail is limited to three
network timeouts, and a server that could not be reached is left alone for a minute (those mails
fail at once and take their usual failure path, a test mail still asks the server). A changed server is in force at once, without a restart.

**Passwords are write-only.** They are never sent back (the console sees "has password"). Before they
reach the database they are encrypted with the server's **settings key** (XChaCha20-Poly1305 under a
key derived with HKDF from `[secrets] key` or the file `[secrets] key_path`, which the server creates
on first start; the setting's name is the associated data). This keeps them out of database dumps
and backups. It is not end-to-end encryption: the server must hold the plaintext to log in to those
services. Without a settings key passwords can only be set in the configuration file, and the console
says so. Losing the key means entering the passwords again.

### 6.3 Instance settings

Groups that are stored and reset as a whole:

| Group            | Values                                                                                                                                        |
|------------------|-----------------------------------------------------------------------------------------------------------------------------------------------|
| `server_rules`   | invites need a verified e-mail address; default spaces and channels for new members; days until deactivated users are removed from all chats; days until an admin's request to join a private channel expires (§2.4.1); whether a 1:1 call ends for both when one side hangs up (default on) |
| `notifications`  | read receipt default, urgent repeat interval and count, phone push delay, desktop attention                                                   |
| `email_digest`   | on/off, default and shortest interval, grace period, subjects and texts                                                                       |
| `shares`         | on/off, default and longest expiry, download cap, links per user                                                                              |
| `limits`         | mentioned people per message (`max_mentions_per_message`, `max_mentions_without_group_mentions`), attachment size and per-user total, avatar and background sizes, the avatar's side (`avatar_side_px`), backgrounds per user, group DM size, user group size, meeting mails per hour |
| `integration`    | default retention of integration channels; the bridge public URL (below)                                                                      |
| `local_accounts` | on/off (off: the form disappears, `/auth/local/*` answers 403 `local_accounts_disabled`, sessions end), second factor required, activation and session lifetime, failed attempts, lockout |
| `sign_in_page`   | which methods the sign-in page offers (SSO, e-mail and password) and in which order; help text per language; help link; whether every sign-in shows the identity provider's login page |
| `mail_texts`     | invitation and activation mail                                                                                                                |
| `meeting_mail`   | most invitees; invitation, update and cancellation mail                                                                                       |
| `token_binding`  | DPoP: off, optional (default) or required; proof age, clock leeway, nonce rotation, replay cache size in all and per account (e2ee.md §3.1.2) |
| `holidays`       | the region (DE, AT, CH and their states or cantons) and an iCalendar feed whose public holidays repeating meetings can skip, how often the feed is fetched and when its copy counts as stale (none by default; organizers can pick a region of their own; docs/meetings.md, "Holidays") |

**Bridge public URL** (`integration.bridge_public_url`, `[integration] bridge_public_url`, empty by
default): where producers reach an integration bridge that runs on its own host, such as
`https://bridge.example.com`. It is the base of `/hooks/<token>` and `/ingest/<token>`. `https`, or
`http` for localhost, 127.0.0.0/8 and `::1`; no user name or password, no query and no fragment; a
path is kept (a proxy may mount the bridge under one) and trailing slashes are dropped. A refused
value shows its error at the field, and the server checks it again. Nothing in it is secret, but
channel admins are not instance admins and can't read these settings, so the server answers
`GET /api/v1/conversations/{id}/bridge-address` (`{"public_url": "..."}`, or `{}` when none is set)
for whoever has `ManageChannelProperties` on that channel: owners and channel admins get 200,
plain members 403, non-members 404. That call holds this one value and no other setting. While one
is set the channel's "Connect a source" section offers it as a third choice, "At the configured
address", and selects it first; without one only "On this server" and "On its own machine" show
(docs/bridge.md, "Where producers reach the bridge"). The apps read it when the section opens and
again after a refresh, so a changed address shows without a restart. It is stored like the other
groups (a `settings.integration` row), without a migration; a group stored by an older server simply
has none.

**Signed or not.** Settings that member clients must be able to verify against a compromised server
are part of the owner-signed workspace policy (§2.3) and are edited there: `admin_self_join`, org
recovery, whether members may still set a recovery passphrase instead of a recovery kit
(`recovery.is_passphrase_allowed`, e2ee.md §6.5.8), history and retention defaults, session rules, directory privacy, presence, threads, guest
rules (allowed e-mail domains, default expiry, whom guests may start a DM with), the shortest
password, push content, call backgrounds, 4K screen sharing, desktop updates and the recommended
number of owners.
Everything in this section is enforced
by the server alone (the server sends the mail, checks the sizes, applies invites): a compromised
server could ignore these settings whether they were signed or not, so a signature would protect
nothing. Brands, mail and calendar are server-side presentation and transport for the same reason.
A brand's colour theme policy (branding.md §5.1) is enforced by the clients, but it decides colours
alone, on a host whose name, logo and colours the server already sets, so it is presentation too and
not signed: a server that tampers with it can show its default instead of someone's chosen theme,
and shorten the picker, nothing else, and the synced choice is never touched.

"Scheduled messages" under People (signed policy, `scheduled_messages`): whether people may schedule, how
far ahead, and how many messages one person can have waiting. The server holds these messages encrypted
and enforces this; docs/scheduled-messages.md.

### 6.4 What deliberately stays in the configuration file

| Setting                                                           | Why                                                                                                  |
|-------------------------------------------------------------------|------------------------------------------------------------------------------------------------------|
| `[server]`, `[database]`, `[logging]`                             | needed before the database can be read                                                               |
| `[oidc]` (issuer, clients, roles, sync)                           | sign-in itself depends on it; a mistake would lock every admin out                                   |
| `[storage]` endpoint and keys                                     | brand images and attachments live there; also needed to start                                        |
| `[branding]` served host names, unknown host policy, proxies      | must match the reverse proxy and its certificates                                                    |
| `[web]` and per-brand content security policies                   | widen what the web client may load; a console mistake could open it up                               |
| `[security]` request limits, rate limits, `trust_forwarded_for`   | must match the proxy in front; wrong values block everybody                                          |
| `[gateway]`, `[rendezvous]`, protocol `[limits]`                  | tuning of connections and message, MLS and key sizes, not policy                                     |
| `[retention]` job and `[presence]` intervals, scheduler intervals | operational tuning; read when the jobs start                                                         |
| `[push]` credentials and the push gateway URL and key             | the store apps register against the gateway of their publisher; changing it re-registers every phone |
| `[calls]` SFU URL, signing key, tokens                            | shared with the SFU's own configuration                                                              |
| `[meetings]` base URL, guest token secret, inbox token            | secrets shared with other components, and the base of every join link                                |
| `[local_accounts]` availability and session secret                | the password hashing setup is built at start; the console switches configured accounts off and on    |
| `[secrets]`                                                       | the key that protects the console's passwords cannot live next to them                               |
