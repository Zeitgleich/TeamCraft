# Calendar (design draft, for decision)

Status: **proposal, nothing built.** This document plans a calendar as a core feature of TeamCraft:
a personal calendar for every user, team calendars per space, and CalDAV access for external tools.
It replaces the CalCraft integration of meetings (ARCHITECTURE.md §6.4, PLAN.md §9) and closes the
PLAN.md entries "Calendar view inside TeamCraft" and "In a meeting status from calendar". The open
decisions are collected in §12; nothing below them is final until they are made.

## 1. Goals

| Goal                                                                                                                                                    | Section  |
|---------------------------------------------------------------------------------------------------------------------------------------------------------|----------|
| Every user has a personal calendar, created automatically, used in the app like Outlook or Teams                                                        | §4.1     |
| Space admins and owners create team calendars; every member of the space reads and edits them                                                           | §4.2     |
| Workspace admins and owners create whole-team calendars ("Vacation"); every member of the workspace reads and edits them                                | §4.2a    |
| Guests never see a space's team calendars or the whole-team calendars                                                                                   | §4.2a    |
| A universal calendar, not a meeting list: plain events (appointments, out of office, reminders to self), tasks with due dates and meetings side by side | §4.3, §6 |
| Meetings are events: scheduled from the calendar, shown in it, answered in it                                                                           | §6       |
| External tools (Thunderbird, Apple Calendar, DAVx5, Outlook with a CalDAV add-in) reach calendars                                                       | §7       |
| Free/busy ("in a meeting", picking a time that suits everyone)                                                                                          | §6.3     |
| Reminders that fire offline and on every platform                                                                                                       | §8       |
| Day, week, month and agenda views; editor with recurrence and time zones on desktop, web, Android, iOS                                                  | §10      |

Out of scope for the first milestone (§13 lists them as later issues): room and resource calendars,
subscriptions to external `webcal://` feeds, CardDAV, end-to-end encrypted
invitations between members (§6.2), and the operating systems' own calendar stores on the phones.

## 2. The current state: why the CalCraft integration doesn't work

What exists (docs/meetings.md, `crates/teamcraft-server/src/meetings/`):

- Meetings live in TeamCraft's own database (`meetings`, invitees, RSVP, occurrences, holidays).
  The app's meeting list, reminders and pushes all read that table.
- When `[meetings.caldav]` is set, the server additionally writes each meeting as an iCalendar
  event (`ical.rs`) into **one CalDAV collection, written by one service account** (`caldav.rs`).
  It is a write-only mirror: nothing is read back from it.
- Invitations go out as iMIP mail (`mailer.rs`); replies by mail need an inbox handler the operator
  builds and runs (`POST /api/internal/v1/meetings/replies`).
- "In a meeting" asks a per-user CalDAV URL (`free_busy_url_template`) for busy periods.

Why that is "barely functional" in practice:

| Gap                                                                                                                                                  | Consequence                                                                     |
|------------------------------------------------------------------------------------------------------------------------------------------------------|---------------------------------------------------------------------------------|
| One collection for all meetings of the instance, written by a service account                                                                        | Nobody has *their* calendar; the shared collection is everyone's meetings mixed |
| No calendar in TeamCraft (PLAN.md §9: "embed CalCraft", v1.x)                                                                                        | Users see a meeting list, not a calendar; private appointments have no place    |
| Events made in other CalDAV clients are not read                                                                                                     | The calendar can't be the source of anything                                    |
| `free_busy_url_template` points at per-user calendars TeamCraft never writes, read by a service account that needs access to all of them             | "In a meeting" is empty unless people keep a second calendar by hand            |
| CalCraft accounts are separate from TeamCraft's (own users, own app passwords, own ACLs); no team or group calendars (CalCraft PLAN.md: ACL M5 open) | Spaces, roles, guests and leavers have no counterpart there                     |
| CalCraft is alpha (0.1.0-alpha.4), built from a pinned commit in the dev stack, tested only nightly; its iMIP (stage B) is open                      | Operators run a second, unfinished service for a mirror nobody reads            |
| RSVP by mail needs an operator-built inbox handler; recurring-series exceptions are not done                                                         | Answers by mail don't arrive in most setups                                     |

The integration is a mirror bolted onto meetings, not a calendar. Fixing it inside CalCraft would
still leave two identity systems and two permission models (§3).

## 3. Rework CalCraft or build into TeamCraft?

| Criterion                       | Rework CalCraft as the calendar backend                                                                                          | Calendar in TeamCraft's core (recommended)                                                        |
|---------------------------------|----------------------------------------------------------------------------------------------------------------------------------|---------------------------------------------------------------------------------------------------|
| Identity and sign-in            | Second account system; TeamCraft needs per-user CalCraft credentials or an all-powerful service account (today's problem)        | One identity (OIDC, device keys); CalDAV app passwords are issued by TeamCraft itself             |
| Spaces, roles, guests, leavers  | Must be mirrored into CalCraft ACLs (not built there) and kept in sync; every sync gap is a leak (a guest or leaver with access) | Same membership, signed roles and leaver sequence as channels (e2ee.md §4.6, provisioning.md)     |
| End-to-end encryption           | Impossible: a CalDAV server stores plaintext by design                                                                           | Possible per calendar (§5); CalDAV only where chosen                                              |
| Offline, multi-device, push     | CalDAV sync in every TeamCraft app plus a second connection; no gateway events, no encrypted push                                | Existing store, outbox, gateway events and push                                                   |
| Meetings, chat, calls, presence | Glue code across two servers (today's integration)                                                                               | An event *is* the meeting's record; one place to join, answer, remind                             |
| Standards and external tools    | Full CalDAV, scheduling between local users (RFC 6638 stage A) already done                                                      | CalDAV must be served by `teamcraft-server` (§7) — a subset, but only for calendars that allow it |
| Operations                      | Two services, two databases, two backups, two upgrade paths                                                                      | One server, one database                                                                          |
| Build cost                      | Lower server cost, higher integration cost, the integration cost never ends                                                      | Higher one-off cost (model, sync, UI on three platforms); reuse CalCraft's crates to lower it     |

**Recommendation: build the calendar into TeamCraft's core** and reuse CalCraft's code as
libraries where it fits: `calcraft-ical` (iCalendar parsing and writing, recurrence; it builds for
`wasm32`) and the DAV request handling of `calcraft-dav` for §7. Both are AGPL-3.0 like TeamCraft.
Whether they are taken as git dependencies, published crates or vendored, and whether their APIs fit,
is the first check of the core issue (§13); `cargo deny` must pass. CalCraft stays a standalone
product; TeamCraft stops depending on it (the dev stack's `calcraft` service, `[meetings.caldav]`,
the nightly CalCraft tests go away with the migration, §6.4). TeamCraft is alpha with a handful of
users, so no compatibility period is needed for the old mirror.

## 4. Model

| Thing               | What it is                                                                                                                                                       |
|---------------------|------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| Calendar            | A named collection of events with an owner scope: one user (personal) or one space (team). `CalendarId` (Snowflake newtype)                                      |
| Calendar kind       | `CalendarKind::Personal`, `CalendarKind::Team`; `Unknown(String)` on the wire                                                                                    |
| Protection          | `CalendarProtection::Encrypted` or `CalendarProtection::ServerReadable` (§5); per calendar, changed only by a signed decision                                    |
| Event               | One `VEVENT` series or single event: `EventId` (client-made UUID, also the iCalendar `UID`), revision, payload                                                   |
| Occurrence override | A changed or cancelled single occurrence of a series (`RECURRENCE-ID`), stored as its own object under the event so editing one doesn't conflict with the series |
| Payload             | The event's iCalendar data (`teamcraft-client-api` model, serialized as iCalendar): encrypted, or plaintext for server-readable calendars                        |
| Task                | A `VTODO`: to-do with optional due date, in the same calendars and with the same payload, encryption and sync as events (§4.3)                                   |
| Busy record         | Start, end, recurrence rule and transparency of an event, no title (§6.3); published only where policy allows                                                    |
| Meeting link        | An event may carry a `MeetingId`: the meeting record (call, chat, invitees, guests) of docs/meetings.md                                                          |

### 4.1 Personal calendar

- Created by the user's first device on first start after the feature ships, no question asked; one
  per user, named "Calendar" (i18n), cannot be deleted. Further personal calendars ("Private",
  "Sport") are allowed, limited per user (`max_personal_calendars`, default 10).
- Visible only to the user's own devices, unless the user shares it with people of the team or offers
  it to everyone in the team (§5.4), to read or to edit. Inviting or answering in the owner's name is later.
- The organizer's meetings and the meetings a user accepted appear in it (§6).

### 4.2 Team calendars

- **Created** by space admins and server admins (admin.md §1) in a space, any number up to
  `max_team_calendars_per_space` (default 20). Name, colour, description. Created like a channel:
  the creation, the space and the name are signed by the creator's device (e2ee.md §4.6.5,
  "Anchoring a channel's founder, space and name"), so the server can't invent a team calendar or
  move it to another space.
- **Members:** every member of the space who is not a guest, automatically, including later joiners.
  Read and write for all of them: create, edit, move and delete any event. Space admins also rename,
  recolour, archive and delete the calendar. Per calendar, its admins can choose **"Only the
  creator and admins edit an event"** (D6, §4.2b); the default is that every member edits.
- **Guests never:** a guest is not added to the calendar's group and the server refuses them every
  calendar request of the space. Both sides check: the server by role, member apps by the signed role
  (e2ee.md §3.1.3) before they add anybody to the group. A member who becomes a guest is removed like
  a leaver (§9.3). **Known limit (as built):** "not a guest" is what the signed roster vouches for:
  owners, admins, and members whose provider account the owners' apps noted (e2ee.md §3.1.4). A local
  account that is neither (or a member whose account isn't noted yet) is a space member on the server
  but never gets into the members group: the app shows the team calendar as "waiting for access" and
  the space's admins see the person as waiting, until an owner puts them on the roster.
- **History for joiners:** a new space member sees all events, past and future, like a public channel
  with full history (e2ee.md §4.3).
- In the app, each member can hide a team calendar or turn its notifications off; that is account
  data (e2ee.md §6.4), not a membership change.

### 4.2a Whole-team calendars

- **Created** by workspace owners and admins, not in a space but for the whole workspace ("Vacation",
  "Company holidays"), any number up to `max_workspace_calendars` (default 20, admin console). Name,
  colour, description, like a team calendar.
- **Members:** every member of the workspace who is not a guest (or a bot), automatically, including
  later joiners. Read and write for all of them, with the same per-calendar option as team
  calendars (§4.2b). Workspace owners and admins rename, recolour, archive and delete them and switch
  their protection (§5.1, by the signed policy).
- **Guests never**, as for team calendars: the server refuses guests every request about them, and
  member apps add only people the signed roster vouches for as non-guests.
- **Encryption group:** one group of the workspace's non-guest members, shared by all whole-team
  calendars: the instance's one conversation of kind `workspace_members` (§5.2), never shown as a
  chat. Its anchor (`AnchorKind::WorkspaceMembers`) can be founded by any member the roster vouches
  for, like a space's members group. Joiners are added with full history by self-adds the members
  commit for vouched users; leavers and people made guests are removed with signed removals by the
  workspace owners' and admins' devices in the leaver run (§9.3).
- **Anchor:** the creation and every rename are signed by the device of a workspace owner or admin.
  Here the signed roster carries the role (e2ee.md §3.1), so readers refuse an anchor whose signer
  isn't an owner or admin of the verified roster; the server can't make up a whole-team calendar or
  have a plain member sign one.
- **In the apps:** the calendar list shows a section "Whole team" above the spaces; the create entry
  there is shown to workspace owners and admins only. The editor's calendar picker lists them.

### 4.2b Who edits an event (D6)

- A team or whole-team calendar's anchor carries its **edit rule**: `everyone` (default) or
  `creator_and_admins`. Changing it is a re-anchoring like a rename, so the server can't flip it.
- Every event carries its creator in the signed payload (`X-TEAMCRAFT-CREATED-BY`). Under
  `creator_and_admins`, member apps accept a revision only from the creator or a workspace owner or
  admin of the verified roster; others' revisions are refused like a forged one (the device keeps
  the revision it had), and a revision that changes the creator is refused. The apps hide editing
  of such events for everyone else. Space admins who aren't workspace admins count as "others",
  since space roles aren't signed facts (as for protection, §5.1).
- **Known limit:** a fresh device that never saw an event's earlier revisions trusts the creator the
  latest revision names; the device that saw the event keeps the first creator it saw.

### 4.3 What goes into a calendar

The calendar is general-purpose, not a meeting planner. Three kinds of entries share one model, one
store, one sync path and one encryption (§5); only the editor's fields differ:

| Entry   | What it is                                                                                 | Server record besides the encrypted object |
|---------|--------------------------------------------------------------------------------------------|--------------------------------------------|
| Event   | An appointment: dentist, customer visit, out of office, a blocked focus time, a birthday   | None                                       |
| Meeting | An event with invitees or an online meeting (call, chat, lobby) (§6.1)                     | The meeting record of docs/meetings.md     |
| Task    | A to-do (`VTODO`): title, optional due date or time, optional start, priority, notes, done | None                                       |

**Tasks:**

- Shown in the calendar at their due date (a row with a check box in the all-day area, or at the due
  time), and in a **Tasks** list: a side panel of the calendar area and a filter of the agenda, grouped
  as overdue, today, upcoming, no date, done. Checking one off marks it done (`COMPLETED`), keeps it
  visible as done for the day, then only in "Done".
- Repeating tasks ("every Monday: send the report") use the same recurrence as events; checking off
  an occurrence completes only that one.
- In a **team calendar** a task can be assigned to one or more members of the space (not guests);
  the assignee gets a notification and sees the task in their own Tasks list as well. Every member can
  edit and check it off (D6 applies).
- Reminders like events (§8); an overdue task is shown, not pushed again.
- Through CalDAV (§7) tasks are `VTODO` components in the same collections, so tools with tasks
  support (Thunderbird, the phones' task apps through DAVx5) show them.
- Not in the first milestone: subtasks, checklists inside a task, boards. Tasks attached to a chat
  message ("make this a task") are a later issue.

## 5. Encryption and CalDAV: the options

The server is untrusted (ARCHITECTURE.md §2). Calendar contents — who meets whom, a doctor's
appointment, a customer visit — are as sensitive as messages. CalDAV clients, however, talk HTTP to a
server and expect plaintext iCalendar; they know nothing of MLS or device keys. Every option below is
a different answer to "who decrypts for the external tool?".

| Option                                                         | How                                                                                                                                                               | External tools                                                                         | What the server sees                                       | Cost and risk                                                                                                                                           |
|----------------------------------------------------------------|-------------------------------------------------------------------------------------------------------------------------------------------------------------------|----------------------------------------------------------------------------------------|------------------------------------------------------------|---------------------------------------------------------------------------------------------------------------------------------------------------------|
| **A. All calendars server-readable**                           | The server stores iCalendar plaintext and is a CalDAV server; apps sync through the TeamCraft API                                                                 | Every calendar, everywhere, incl. phones' built-in apps                                | Everything                                                 | Simplest; full interop, server-side reminders, search and free/busy. Breaks "everything is end-to-end encrypted" for a whole feature                    |
| **B. All calendars encrypted, CalDAV on the device**           | Events encrypted like channel content; the desktop app serves CalDAV on loopback; Android writes into the system calendar (`CalendarContract`); iOS into EventKit | Only tools on a device that runs TeamCraft; no Thunderbird on another PC, no web tools | Ciphertext, sizes, change times                            | Strongest; three device-side bridges, each with platform limits (iOS can't serve CalDAV to other apps; desktop bridge only while the app runs)          |
| **C. Encrypted by default, CalDAV per calendar (recommended)** | Each calendar is `Encrypted` or `ServerReadable`. Turning CalDAV on for a calendar makes *that* calendar server-readable, by a visible, signed decision           | Any tool, for the calendars that allow it                                              | Ciphertext for encrypted calendars; plaintext for the rest | One model, two payload forms; the server's CalDAV part only touches server-readable calendars. Members must understand the difference (shown in the UI) |
| D. Encrypted, CalDAV through a trusted gateway node            | A headless TeamCraft client (like `teamcraft-bridge` and the vault, e2ee.md §11.1) on the organisation's hardware is a member of the calendars and serves CalDAV  | Any tool that can reach the gateway                                                    | Ciphertext                                                 | Keeps the VPS blind, but the organisation runs and secures one more node, and whoever runs it reads every calendar it serves. Good later add-on to C    |

**Recommendation: C**, with D as a later option for organisations that need CalDAV without trusting
the VPS. Reasons:

- It keeps TeamCraft's default promise (calendars are as private as chats) and still meets "CalDAV
  links for external tools" where somebody consciously wants them.
- One data model and one sync path in the apps; the payload is either ciphertext or plaintext
  iCalendar (`CalendarPayload::Sealed` / `CalendarPayload::Plain`). Not two implementations.
- Meetings are already server-readable today (docs/meetings.md, "What is visible to the server");
  C doesn't make anything worse than it is and makes private appointments and team calendars better.

### 5.1 Who decides the protection

| Calendar         | Who may switch to `ServerReadable` (CalDAV)                        | Who may switch back                                             | How members learn it                                                                                                                                                      |
|------------------|--------------------------------------------------------------------|-----------------------------------------------------------------|---------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| Personal         | The user                                                           | The user                                                        | Only the user's devices: a confirmation on the device that switches, a quiet line on the others ("Made readable … on another of your devices")                            |
| Team, whole team | Any member the signed roster vouches for as no guest (§4.2, §4.2a) | Workspace owners and admins, or the member who made it readable | A line in the calendar ("A made this calendar readable by the server for CalDAV", with the time), a lock badge while encrypted, its absence otherwise; an audit log entry |
| Instance rule    | Server owners, in the signed policy (admin.md §2.3)                | –                                                               | `calendar_caldav`: `allowed` (default, D3), `forbidden`, or `team_calendars_only`                                                                                         |

The protection is state the server can't withhold or roll back (crypto review on #2544, points 1, 2, 6):

- **Team calendars:** the protection is part of the MLS group context (a GroupContext extension,
  like the anchor), changed only by a commit. Every member agrees on it per epoch; the server can't
  keep one device on an older value without forking the group. *Product decision:* any member of
  the group the signed roster vouches for as no guest, judged as of the roster version the change
  names, may switch it to `ServerReadable`, as far as the signed instance policy (`calendar_caldav`)
  allows; switching back to `Encrypted` takes a workspace owner or admin of that roster (space
  admins aren't signed facts, e2ee.md §4.6) or the member who made it readable. Anything else is
  refused, not just hidden. The context keeps who made it readable and their (signed, shown-only)
  time, so every member sees it (`CalendarView.readable_by`, the quiet line), and the server's
  mirror of the switch goes into the audit log under that member. The apps switch a calendar when
  the user first includes it in a CalDAV link, after a one-time notice (D3's). Plaintext is
  uploaded only while the current epoch says `ServerReadable`.
- **Personal calendars:** there is no group, so the switch is a record signed by one of the user's
  devices with a monotonic counter. Each device keeps the highest counter it has seen and never
  accepts a lower one. The highest counter and its state also go into the account data in the key
  bag, so they travel to a new device with the device-linking transfer (device to device, not the
  server's word, e2ee.md §4.15).
- **No per-device confirmation (UX decision after review):** the confirmation is shown once, on
  the device where the user (or for a team calendar, the space admin) makes the switch. Elsewhere:
  1. *Team calendars* apply the protection of the current epoch directly; the MLS group context
     rules out a rollback or fork. The calendar shows a quiet line: "Space admin A made this
     calendar readable by the server for CalDAV".
  2. *Personal calendars, existing devices:* a device that knew counter n-1 and verifies counter n,
     signed by one of the owner's listed devices, applies it by itself with the same quiet line. A
     lower counter (rollback) is still refused.
  3. *Personal calendars, linked devices* take the counters from the linking transfer, so they know
     the true latest state and ask nothing; a rolled-back record the server serves them is refused
     like on any other device.
  4. *Only a device restored without another device* (backup restore, no linking transfer) that
     first sees a personal calendar as readable asks once, during setup ("This device was restored
     from a backup and can't confirm on its own that this is still your latest choice"): its key bag
     came from the server and may be an older one. Until the user keeps it readable, it uploads
     nothing in plaintext. Later switches on that device follow rule 2.
- **What the confirmation says:** the server can *read and change* the calendar, and the *whole
  history* is uploaded in plaintext, not only new events. Tools write unsigned iCalendar and the
  server stores it, so integrity goes along with confidentiality: apps mark revisions not signed by a
  member's device (written by a tool or the server) instead of showing them like signed ones.
- Switching back deletes the plaintext copy on the server (member apps re-encrypt and upload); copies
  external tools already fetched stay with them.

### 5.2 Keys

- **Personal calendars:** one content key per calendar, kept in the key bag (e2ee.md §6.4) like the
  other personal keys, so every device of the user and a restored account have it. Rotation on demand
  (device removed) re-encrypts nothing old: new events use the new key, the key bag keeps both;
  editing an old event re-seals it under the current key.
- **Team calendars:** the calendar is a group like a channel (MLS group of the space's non-guest
  members, e2ee.md §4), with membership commits, signed removals and key rotation as for channels.
  Concretely the space's one conversation of kind `space_members` (§6.2), shared by all its team
  calendars, that the apps never show as a chat. Reusing the
  conversation machinery buys anchoring, joiners, leavers, the compliance vault (§9.2) and history
  sharing for free; the calendar's events are not messages but objects encrypted with the group's
  current content key (the shared-notes approach, e2ee.md §4.11, without Yjs).
  Whole-team calendars (§4.2a) do the same in the instance's one `workspace_members` group.
- **Event payload:** XChaCha20-Poly1305 with a random 192-bit nonce per seal (many small objects per
  key, so no counter nonces and no 96-bit random nonces), payload padded to size buckets like
  messages. Associated data: calendar ID, event ID, for an occurrence override also the parent event
  ID and its `RECURRENCE-ID`, revision, protection, and the key/epoch ID. No moving an event to
  another calendar, an override to another event or occurrence, or relabelling a revision unnoticed.
- **Signature:** the writing device signs ciphertext, AD and key/epoch ID together. Verifiers check
  that the device belonged to a member of the group *at that epoch* and reject objects sealed under a
  key older than the signer's removal, so a removed member's device can't keep writing with a key it
  still holds. Edits after a rotation use the current key; an edit sealed under a superseded key is
  treated as suspicious unless its revision predates the rotation. Crypto lives in `teamcraft-crypto`.
- **Rollback and hiding:** the AD stops relabelling, not rollback. Clients keep the highest revision
  seen per event and refuse lower ones; deletions are signed tombstones, so a dropped deletion
  can't resurrect an event on a device that saw it. **Known limit**, as for messages: a fresh device
  can't detect an event the server hides or an old revision it serves first. A signed per-calendar
  manifest can close this later.

**As built (A2, e2ee.md §4.15).** Where the code settles what the text above leaves open:

- **Revision in the AD** is the revision the write was *based on* (the request's `base_revision`): the
  server numbers a write after it is sealed. Along one object's history it only grows, so the highest
  one seen per object is the rollback floor.
- **Padding**: messages aren't padded, so calendar objects have their own buckets (powers of two from
  256 bytes up to 16 KiB, then steps of 16 KiB), inside the AEAD.
- **Occurrence keys** are an HMAC under a random per-series secret sealed inside the series (not under
  the calendar key, which rotates): stable across rotations, opaque to the server. Opening an override
  checks its sealed `RECURRENCE-ID` derives to the key it is filed under.
- **The members group**: the server makes it on first need (`PUT /spaces/{id}/members-group`, and with
  every new team calendar, which it links to it: `calendars.conversation_id`), keeps its member list to
  the space's non-guest members by a database trigger, and the device whose request made it founds the
  encryption group, always anchored (kind `space_members`). Others join by self-add with full history,
  committed only for users the signed roster vouches for (owners, admins, noted provider accounts,
  e2ee.md §3.1.4); a member whose account isn't noted yet waits for it.
- **Removals** (§9.3): the leaver run lists the members groups with the channels; a workspace owner's
  or admin's device signs the removal when it removes someone from the space or makes them a guest.
  A space admin's removal or demotion: the server drops the membership and tells the group; every
  workspace owner's or admin's device in it removes the person once two fresh member lists agree, and
  the space's member list shows "removal pending" until then (review 2, point 4). The window: until
  such a device is online and has seen both lists.
- **Who may take somebody out of a members group** (issue #2800): whoever holds `manage_users`, also
  from outside the group (§9.3). A role in the space or in a channel counts for nothing, and nobody
  leaves a members group by itself (`not_a_channel`): it follows the space and the account. Somebody
  taken out while they are still in the space is listed again only by a real change (they join the
  space again, get another role in it, or the account becomes a member's or is reactivated), not by
  the same role written again at a sign-in or a provider sync (migration 0142).
- **Writers** (review 2 of #2544): a write binds the writer's sync position too, so a new object has a
  position; the key must be the group's key of the claimed epoch; an object first seen after its
  device's removal is at most marked as suspicious; one by a device that left before the reading
  device joined is shown as "author no longer verifiable", never dropped.
- **Protection commits** name the policy version they were judged by; a member that can't verify the
  roster or that policy reads it first and is never refused for it. Switching back to encrypted needs
  no policy. Plaintext is uploaded only while the context says readable and the policy in force allows
  it.

### 5.3 What the server learns from an encrypted calendar

(For a personal calendar its owner shares, also the list in §5.4, "What the server learns".)

That the calendar exists, its kind, its space (team) or user (personal), its member list (team),
how many events it holds, their sizes rounded to the padding buckets, when they were written and by
which device (which reveals working patterns), whether an object is an event or a task, how many
occurrence overrides a series has (their keys are opaque, derived under a per-series secret, so not
their times; a removed member who kept a series' secret can map its future override keys to dates),
and whom a task assignment notifies (§4.3). Not titles, times,
places, descriptions, attendees or recurrence — except what the user chooses to publish as busy
records (§6.3) or attaches to a meeting (§6.1). The name of a team calendar is in the signed anchor
and readable by the server, like a channel's name (decision: encrypt it? The channel name isn't, for
the admin console; same rule here). A personal calendar's name and colour are sealed (as built).

An event linked to a meeting inherits the meeting record's server-readable title, time and
invitees (§6.1); the app marks such events as not end-to-end encrypted, like the missing lock badge
of a readable calendar. App reminders of encrypted calendars are device-local only (§8); an e-mail reminder the user chooses gives the server that entry's title, time and place (§8.2).

### 5.4 Shared personal calendars (issue #2565)

The owner shares a personal calendar with people of the team, each as **All details** (read) or
**Edit**, and can offer it to **everyone in the team** at one of these levels. Every entry is visible to everybody it is shared with; the share dialog says so. Guests
never. An entry somebody else may edit is still the owner's calendar: nobody invites or answers in the
owner's name.

**Mechanism.** One encryption group per shared calendar, of the same kind of machinery as a team
calendar's: a conversation of kind `calendar_share`, never shown as a chat, whose MLS group the
owner's device founds and anchors (e2ee.md §4.6.5) with kind `calendar_share { calendar_id }`. The
founder the anchor names *is* the owner. The entries are sealed with the group's current content key,
like a team calendar's. People who get access see the whole history, like a new space member.

**Who has access is signed state.** The group's context carries the owner's signed **access list**: for
each person their identity key, the level and the epoch it began, and the *former editors* (below). The
server's own copy decides only what the server hands out and takes; the apps never derive a right from
it. A reader holds the same key as an editor, so what a reader may not do is refused by every app that
reads the entry, and by the server on top.

**Always encrypted.** Nobody can make a shared calendar readable by the server, the owner included.
The group's rules refuse the protection change of the team calendars for this kind of group
(`judge_calendar_protection_change` in `mls/group.rs` knows only members groups), the apps treat a
shared calendar as `Encrypted` whatever the owner's personal protection record (§5.1) says, and the
server refuses CalDAV and plaintext for it. Shared or CalDAV, not both: turning on one is refused while
the other is on.

**Who may commit what** (`mls/group/share.rs`; each row has its tests in `mls/group/tests/share.rs`):

| Commit                                    | Signed by                                                 | Committed by          | Effect on the grant                                        |
|-------------------------------------------|-----------------------------------------------------------|-----------------------|------------------------------------------------------------|
| A new access list                         | A device of the owner                                     | That device           | Exactly what the list says                                 |
| Adding a person the list names            | The owner                                                 | A device of the owner | –                                                          |
| Adding a further device of a person       | – (certified by that person's identity key)               | That person, owner    | –                                                          |
| A further device joining on its own       | – (that person's signed device list)                      | That device           | –                                                          |
| Adding a member's lost device back        | That device                                               | Any member            | –                                                          |
| Removing a person                         | That person, the owner, or a workspace owner or admin     | Any member            | Ends it                                                    |
| Removing one of a person's devices        | That person, the owner, or a workspace owner or admin     | Any member            | Ends it if an admin removes the last one                   |
| Removing a device of the owner            | The owner                                                 | Any member            | –                                                          |
| Refreshing the committer's own keys       | –                                                         | Any member            | –                                                          |
| Protection, name, strict roles, the owner | Nobody                                                    | Nobody                | –                                                          |

- An added device must be certified by the identity key the list names for its user. After an encryption
  reset a person has another one: the owner's app asks the owner before it grants access again.
- A workspace owner or admin signs removals from outside (§9.3) and never becomes a member that way;
  the owner can share the calendar with them like with anybody else.
- An access list names the epoch it was signed in and counts only there, with the next counter. An
  older list can't be replayed, and a list signed before somebody's removal can't undo it.

**A removal ends the grant** in the same commit: the removing device adds the person to the *ended
grants* next to the owner's list, every member computes the same result and refuses a removal without
it. A reactivated account, or a guest who is a member again, gets back in only by a new list of the
owner's. Signing out on one's last device isn't such a removal: the owner's device adds the next device
of somebody who still has a grant. Somebody who has a grant but never joined has no device to remove:
the owner's app drops the grant when the account is deactivated or becomes a guest.

**Former editors.** Somebody who loses the right to edit (removed, or set to All details) keeps the keys
of the epochs they were in and could seal an entry into the past, claiming one of them. The signed
state settles which entries count, the same on every device, also on one that joins later:

| The writer                                   | An entry sealed in an epoch …                      | Verdict                                                           |
|----------------------------------------------|----------------------------------------------------|-------------------------------------------------------------------|
| The owner                                    | any                                                | Accepted                                                          |
| May edit                                     | since their right began                            | Accepted                                                          |
| Lost the right, entries not all sealed again | before they lost it                                | Accepted; marked if this device first sees it after the loss      |
| Lost the right, entries not all sealed again | after they lost it                                 | Refused                                                           |
| Doesn't have the right (settled, or never)   | any                                                | Refused                                                           |

On top come the checks of every group calendar (e2ee.md §4.15 "Writers"): the key was the group's in
that epoch, the device a member then. When somebody loses the right:

1. The server refuses their writes at once.
2. The owner's device commits the new list or the removal; the person is now a former editor.
3. An owner's device reads the calendar completely and seals and signs again every object that person
   wrote last, overrides and deletions included, in batches. The work list is what is still signed by
   that person, so it goes on where it stopped after a restart, on whichever of the owner's devices.
   Such an entry then names the owner as who changed it last; who created it stays inside the entry.
   For this the device lists the calendar once with its deletions and without the 13-month window, and
   drops the older part again afterwards.
4. When none is left, the owner signs a list without that former editor. From then on every device
   refuses whatever that person signed in this calendar.

Until step 4 a late or backdated entry of theirs is shown and marked, not dropped. A former editor who
gets the right again before step 4 has a new beginning; their older entries still wait for step 3.
Changing somebody from Edit to All details doesn't replace the group's key: they may go on reading, and
the key proves nothing about who may write; the epoch the entry names does.

**The first share, and the owner's other devices.** The owner's app founds the group, signs the first
list and seals the name, the colour and every entry again under the group's key, in batches that can be
interrupted. From the start of the sharing the server takes no write under the personal key. When the
last entry is done the owner signs a list that says so (`history: complete`, never taken back), and the
owner's devices refuse any object of this calendar under the personal key from then on; the people it is
shared with never had that key.

An edit waiting on another of the owner's devices is sealed only when it is sent, never in the queue.
That device therefore learns of the sharing first (the server answers a write in the old form with
`calendar_shared`), joins the group and seals the same edit under the group's key; if the entry changed
meanwhile it is merged like every conflict. Nothing is lost, and nothing is sent under the old key.

**Ending the sharing** removes everybody. The group stays with the owner as its only member, and the
calendar stays sealed under the group's key: going back to the personal key would need the whole history
sealed once more for nothing. A shared calendar is deleted by its owner only.

**Order of a withdrawal:** the server's copy first (it stops handing out and taking entries at once),
then the commits. The owner's device keeps what it is about to do in its own store until the group says
so, and never fills in the list from the server's copy: a server that adds a name there gives nobody a
key.

**Everyone in the team.** The offer itself gives nobody a key: a calendar whose group every colleague's
devices joined would cost everybody work for calendars they never look at. Whoever wants it adds it from
"Add shared calendar", which leaves a request on the server; one of the owner's devices answers with a
grant in the signed list, exactly as for somebody the owner named, and lets them in. There is no new kind
of right and no new commit rule: everything above holds for them, too.

| Question                           | Who decides                                                                                                 |
|------------------------------------|-------------------------------------------------------------------------------------------------------------|
| Whether it is offered, which level | The owner's record in their synced account data (`calendar_team_offers`); the server's copy only follows it |
| Who came in through the offer      | The owner's record (`calendar_team_joiners`), written before they get access                                |
| Who may add it                     | A member the signed roster vouches for, so somebody who joins the team later, too; never a guest            |

- *The level is the offer's.* A new one changes everybody who added the calendar with one new list.
- *Ending the offer* takes the access from everybody who added the calendar and from nobody the owner
  named. The server stops handing out at once, then the removals follow in batches. It works offline like
  every withdrawal; offering needs the server.
- *Naming somebody* who added the calendar makes the access their own: it stays when the offer ends.
- *Several devices of the owner:* a device whose record differs from the server's copy first reads the
  account data again, so one that was away doesn't bring an ended offer back. An ended offer is
  remembered for good for the same reason.
- *A hostile server* can make up a request. That lets in a member of the team, at the offered level, to a
  calendar the owner offered to exactly these people. It can't offer a calendar, raise the level or let a
  guest in. It can hold a request, or the account data between the owner's devices, back.

**In the app.** "Share…" in the menu of an own calendar opens the
dialog: people of the team, "All details" or "Edit", below it "Everyone in the team" with the same levels or "No access", and who has
access, marked if they came through the offer. It shows what the owner
signed, with this device's open decisions over it:

| Shown                                   | Meaning                                                                                  |
|-----------------------------------------|------------------------------------------------------------------------------------------|
| Gets access after the next sign-in      | The list names the person, but they have no device in the group                          |
| Not shared yet                          | This device waits for another of the owner's devices to let it into the group            |
| Access is removed once …                | The withdrawal is kept on this device until the server can be reached                    |
| Sharing existing entries                | The history is being sealed                                                              |
| Some existing entries aren't shared yet | Two tries left something this device can't open; it goes on trying, more and more rarely |

The last one has no end the server couldn't put off: it can hold a key or a writer's certificate back, and
then nobody but the server knows. The owner sees it, everything else is shared meanwhile. An entry that can
never be sealed again is one the owner doesn't see either (a changed occurrence of a deleted series, an
entry every check refused), so nothing is missing for the others that the owner has.

Giving access and changing it need the server and fail in the dialog without it; only taking access away
is kept for later. Calendars of others are listed under "Shared with me" with the owner's name, stay out
of the user's own busy times and apps, and are given up there. The + of that section opens what colleagues
offer to everyone; a request shows as waiting and can be taken back.

On the phones the dialog (`ui/calendar/CalendarShare.kt`, `CalendarShareView.swift`) has "Add people" as a second
page with the one people picker; the offers are `CalendarOffers.kt` and `CalendarOffersView.swift`. Both send their commands through `run_calendar_commands` of
`teamcraft-ffi`, which waits for them and answers the first failure, so it shows at the row it was made in.

**What the server learns** beyond §5.3: that the calendar is shared, with whom, at which level and since
when, and which person's device wrote each object; for an offer to everyone in the team its level, since when, and
who asked for it. Not the name, colour, titles, places, times or what an
entry says. Whoever holds `manage_users` can ask it who is in the group, as for a members group (§9.3): that
is what taking a leaver out needs. They see neither the calendar nor the group's messages.

**Known limits.**

- *What somebody already read stays with them*, as with any shared content.
- *Hiding:* the server can withhold the commit that takes a right away from a single device, like every
  commit (e2ee.md §4.6). That device goes on accepting the former editor's entries until it catches up;
  it can't be made to take a list the owner didn't sign.
- *A member who makes up a welcome* can hand a new device a group whose context leaves grants out or
  carries an older list of the owner's. They can't add a grant or raise a level the owner never signed.
- *Laundering:* until step 4, a former editor who works together with the server can slip in an entry
  sealed into the past, and the owner's device seals it again as the owner's. No device can tell such an
  entry from an honest one that arrived late. The window is kept short: the withdrawing device reads the
  calendar completely right before it commits the withdrawal, and sealing starts right after it. Dropping
  everything not seen before the withdrawal would close it, and lose what an honest editor wrote last.
- *A lost group:* resetting the owner's encryption deletes their encrypted personal calendars, the shared
  ones included, so the people they were shared with lose them, too. The owner's copy is the original;
  there is no other.
- *An offer shows only its owner*, not the calendar's name, which is sealed for the people who have it. Two
  offered calendars of one owner look alike until they are added.
- *`max_calendar_shares`* (default 50) counts everybody who added an offered calendar, and who asked.
- *A device of the owner has to be online* to let in who added an offered calendar, to add people, to add their next device after they signed out
  everywhere, and to seal a former editor's entries again.

**The compliance vault** (§9.4) isn't built, so sharing brings a calendar into no archive: no app adds one,
and the group's rules let nobody in whom the owner's list doesn't name. A personal calendar follows the
rule of direct messages, shared or not. Whether an archive that covers everything may join these groups,
and what the share dialog then says, is decided with the vault (#2134).

## 6. Meetings, invitations and free/busy

### 6.1 Meetings become events

- Two ways in, one editor: **New meeting** (invitees, online meeting on) and **New event** (a plain
  appointment, nobody invited). Adding invitees or ticking "Online meeting" turns an event into a
  meeting, removing both turns it back. A meeting creates a meeting record (docs/meetings.md) and
  carries its `MeetingId`; a plain event creates nothing on the server but the (encrypted) event
  object.
- The meeting record keeps what it has today: title, time, recurrence, invitee list, RSVPs, chat,
  call, guests, lobby, hosts. These stay server-readable as today, because the server sends iMIP
  mail, reminders and start notices for them and lets guests in.
- The organizer's event lives in the calendar it was created in (personal or team). Each internal
  invitee's apps show the meeting in that invitee's personal calendar as soon as it is listed for them
  (`GET /meetings` already returns it), marked by their answer; accepting adds a local event object
  so it stays in the calendar after the meeting record is gone (cancelled, history).
- Series exceptions (one occurrence moved or cancelled) are occurrence overrides on both sides,
  which also closes "Recurring-series exceptions" from docs/meetings.md "Not done yet".

### 6.2 Invitations

| Invitee            | Today                 | With the calendar                                                                                                                                  |
|--------------------|-----------------------|----------------------------------------------------------------------------------------------------------------------------------------------------|
| Member             | Meeting record, push  | Same record; shows in the personal calendar with Accept / Maybe / Decline; push and gateway event `meeting_update` as today                        |
| External (e-mail)  | iMIP mail from server | Unchanged: `REQUEST`/`CANCEL` with `invite.ics` and join link; replies through the inbox endpoint. Built-in IMAP reply fetching is later (§13)     |
| External, own mail | –                     | The organizer sends the same invitation from their own mail program; the server mails them nothing (meetings.md, "Invitations from your own mail") |
| Guest of the space | Meeting guest link    | Unchanged; guests can be invited to a meeting but never see a team calendar                                                                        |

#### Picking invitees

- **People of the server** through the one people search of the app (#1536): name, address, role;
  people one shares spaces or recent chats with first; guests marked as guests. External people by
  e-mail address in the same field.
- **Space members as one invitee:** the field offers "Everyone in Space A" for each space the
  organizer is a member of. It stands for the space's non-guest members *at each occurrence*, not a
  copy of today's list: people who join the space later get the future occurrences, leavers drop out.
  Single people and external addresses can be added next to it.
- **Choosing a team calendar preselects its space:** when the organizer picks "Team calendar B of
  Space A" as the calendar, "Everyone in Space A" is put into the invitees (removable, decision D9).
  A meeting in a personal calendar starts with no invitees.
- Big audiences stay quiet: a space-wide meeting shows up in members' calendars and in the gateway
  event, but is not pushed as a new invitation to each member (`space_meeting_notifies`, default
  off); reminders and the start notice go to those who haven't declined, as for any meeting. Answers
  are optional; the organizer sees counts and the list.
- The meeting record stores the space as an invitee (`Invitee::SpaceMembers(SpaceId)` next to users and
  addresses). Like every meeting it has a chat and a call of its own; its encryption group holds the
  people named and the space's non-guest members, and follows the space while the meeting is
  upcoming: the organizer's or a host's device adds joiners the signed roster vouches for, and member
  apps check every add against the roster before they accept it (crypto review item, e2ee.md §4.6.5
  "Meetings").
- Checks from the crypto review (#2544, point 7): the organizer must be a non-guest member of the
  space by its signed roster, verified by member apps before they treat the invitation as valid, so
  an outsider can't pull a whole space into a group they control. `SpaceMembers` never adds a space
  guest; a guest only gets in as an individually listed meeting guest. Removals from the derived
  groups run in the same leaver run as the space removal (§9.3); a device checks against the newest
  roster epoch it can fetch, and a later signed removal wins.
- **A chat per meeting, the members group for calendars:** all team calendars of a space share one
  space-members group (anchored, kind `space_members`, §5.2). A space-wide meeting doesn't: it is an
  ordinary meeting with its own chat and call (product decision during C2), so a join or leave of the
  space also reaches the groups of its upcoming space-wide meetings (§6.5).

End-to-end encrypted invitations between members (iTIP messages inside MLS, so the server doesn't
learn titles of internal-only meetings) are possible later (decision D4); they would need their own
answer path and server-blind reminders, and they lose server-side start notices.

### 6.3 Free/busy

- Each user's apps publish **busy records** for the user's calendars: start, end (or start, duration
  and the recurrence rule with its exceptions), and whether it is busy or tentative. No title, no
  calendar ID. The server expands recurrences itself, so a series is published once and stays right
  without a device online.
- The server uses them for "in a meeting" (replacing `free_busy_url_template` and its polling) and
  answers `GET /free-busy?users=…&from=…&to=…` to members of the instance (not guests) for the
  meeting editor's "Find a time".
- **Policy:** `calendar_free_busy` in the signed policy: `published` (default) or `off`; a user can
  exclude single calendars ("Private" stays invisible) and single events ("Show as free").
- This is a deliberate leak of times; with it off, "in a meeting" comes only from meeting records and
  calls, and "Find a time" shows only meetings.

**As built (C3, #2553).** Server, core and FFI. **"Find a time" (D3):** in the editor, with people
invited to a timed event or meeting, a compact grid below the time row shows one row per person
(the user first) for the chosen day: busy, tentative and out-of-office blocks, the user's working
hours shaded, the chosen time outlined. A click on a row (snapped to the half hour) or one of the
free times sets the start; the length stays. "Looking up" until the answer is in, a quiet line if
it failed; re-read when the calendar mark moves, no polling. Layout shared in
`teamcraft_client_api::calendar::find_time` (phones: `find_time_lookup_json`,
`find_time_grid_json`). "Keep private" per calendar in its menu sets
`CalendarLook.is_free_busy_excluded`.

- **Records** (`teamcraft_proto::BusyRecord`): `id` (opaque, unique in its source), `kind`
  (`busy` | `tentative` | `out_of_office` + unknown), `start` (wall clock `2026-12-07T09:00:00`),
  `zone` (IANA name or `UTC`), `duration_secs` (at most 92 days), optional `rule` (`RRULE` value),
  `excluded` and `extra` (occurrence starts in the same zone, `EXDATE` / `RDATE`). No title, no
  calendar or event ID. A single entry is a record without rule; whole days go from midnight to
  midnight in the user's zone.
- **Sources:** the apps publish one replace-set per *source*, a random key kept in the synced
  calendar settings (`CalendarLook.busy_source`), so all of a user's devices replace the same set and
  the server can't map a set to a calendar. Routes (tag `calendars`): `PUT /me/busy-records/{source}`
  `{ records }` → 204 (an empty set removes the source), `GET /me/busy-records` →
  `{ sources: [{ source, records }] }`, `GET /free-busy?users=<ids>&from=<ms>&to=<ms>` →
  `{ users: [{ user_id, periods: [{ starts_at, ends_at, kind }], is_truncated? }] }` (every asked-for
  user, in the order asked; overlapping periods of one kind merged).
- **Expansion:** one implementation, `teamcraft_client_api::calendar::busy`: the apps turn entries
  into records (`records_of`, `number_records`), the server checks them (`check`: zone, start, rule,
  limits; the window of all occurrences is stored for range questions, open for an endless series)
  and expands them (`periods_between`) with the calendar's engine, on the record's wall clock across
  daylight-saving changes. Each record's expansion per question is capped (2 000 instances).
- **What is published:** events of every calendar the device holds, except calendars the user left
  out (`CalendarLook.is_free_busy_excluded`, synced; the switch in the calendar settings comes with
  the UI), entries shown as free, cancelled entries and occurrences, tasks, and entries that already
  ended. Overrides: the series leaves the occurrence out (`excluded`) and a moved one is its own
  record. Floating times and whole days are read in the zone the apps last showed the calendar in
  (the `zone` of a range or reminder read), `UTC` before any.
- **When:** the upkeep's calendar round, after the outbox flush, when the calendar mark or the
  verified policy's version moved; once per gateway connection it reads the server's sets first, so
  drift and sources of calendars deleted elsewhere (or keys two devices made at once) are removed.
  Only sources that differ are sent: a repeated round sends nothing.
- **Find a time:** `ChatBackend::free_busy(&FreeBusyLookup { users, from_ms, to_ms }) ->
  FreeBusyView { state: loading | ready | failed, users }` reads what the device has and queues
  `CalendarCommand::LookUpFreeBusy` when the answer is missing or older than a minute; the calendar
  mark moves when it arrives. Desktop/web forward it (`ChatQuery::FreeBusy`), phones call
  `free_busy_json(lookup_json)`. Core: `Client::free_busy(users, from_ms, to_ms)`.
- **Who may ask:** members; guests get 403. At most `max_free_busy_users` (50) people and
  `max_free_busy_range_days` (62) days per question. The answer also holds the asked-for users'
  meetings (organizer, or invited and not declined; series expanded, cancelled and holiday-skipped
  occurrences left out), so with the policy off "Find a time" still shows meetings.
- **Limits** (`[limits]`, defaults in `teamcraft_proto`): `max_busy_sources_per_user` 50,
  `max_busy_records_per_user` 5 000, `max_busy_record_dates` 500 (left-out plus extra occurrences
  per record), `max_free_busy_users` 50, `max_free_busy_range_days` 62. Admins change them in the
  console (Settings > Limits); the server reads them at every request.
- **"In a meeting":** the server's derived status takes the later end of a current meeting record
  and a current busy record of kind `busy` or `out_of_office` (tentative doesn't count); a call still
  beats both. A replaced set refreshes the user's presence at once; the periodic refresh of online
  users covers the rest. No remote calendar is polled.
- **Policy off:** appending a signed policy with `calendar_free_busy` other than `published` deletes
  every busy record at once; `PUT` is refused (403) while it is off, reads answer no busy times, and
  the apps publish nothing (they judge by the verified policy, not the server's word).
- **Leavers:** deactivating an account deletes its busy records at once (a trigger on
  `users.deactivated_at`, like C1's tokens).

#### Colleagues' calendars (D4)

Outlook's "open another person's calendar", built on the same free/busy answer: a member sees when
colleagues are busy, never what they do. Sharing a calendar with its details is a separate feature
(issue #2565).

- **Opening:** "Open a colleague's calendar…" in the calendar list (desktop/web sidebar, the
  Android drawer, the iOS list) picks people through the one people search (members, not guests;
  the user and the people already open are greyed out); "Show calendar" on a person's profile opens
  that one and switches to the calendar. Guests see neither: the backend answers them
  `not_for_guests`.
- **The list** is part of the synced calendar settings (`CalendarSettings.colleagues`, account
  data), so it follows the user's devices: per person `user_id`, `is_hidden` (the switch in the
  list) and `color` (`#rrggbb`, the first of eight colours no opened person has, picked when
  opened). At most `MAX_COLLEAGUES` (20) people; a person is removed with the cross in their row.
  Changes are `teamcraft_client_api::calendar::colleagues` (`CalendarSettings::with_colleague`,
  phones: `calendar_settings_with_colleague(settings_json, user_id, change_json)`), sent as
  `SetSettings`.
- **Views:** day view: one column per shown person next to the user's day, headed by their name;
  three days, work week and week: their blocks under the user's events (pointer-transparent, so a
  drag over them still makes an event), tinted in the person's colour; month: a small mark per busy
  person in each day cell, the blocks read out in the cell's label. Agenda and Tasks show none.
  Busy is a tint, tentative lighter (hatched on desktop/web), out of office stronger (dotted edge).
- **Layout:** `colleagues::calendars` cuts each period to the viewer's days (a block over midnight
  is in both) and places overlapping blocks with the core's `layout_day` (15 min at least), per
  person (`people[].days`, day view) and for all shown people together (`overlay`, week and month).
- **Reads:** `colleagues::of_backend(backend, &ColleaguesQuery { from_ms, to_ms, zone })` (a
  function over the backend's `personal_calendar_settings`, `free_busy` and the verified policy, so
  remote and hybrid backends need no forwarding of their own, and not a trait method, so a page
  without the calendar doesn't link its layout; phones: `colleague_calendars_json`). One
  free/busy question for the shown people over the shown range; never waits. The views read it
  again when the range or the calendar mark moves; the answer arriving moves the mark. No polling.
  The core keeps the last eight answers (`free_busy_lookups`), so the views and the editor's "Find
  a time" don't push each other's answers out and ask in turn.
- **Accessibility:** each block is labelled "Anna: busy, 10:00 to 11:00"; a day-view column "Anna:
  busy 3 times"; a person whose answer was cut ("is_truncated") says that later times may be
  missing.
- **Policy and privacy:** with `calendar_free_busy` off the views say "Busy times are switched off
  on this server" (`CalendarAccessRules.free_busy`) and show only the meetings the server still
  answers. A person who keeps a calendar private simply shows fewer blocks. A failed answer says so
  in a quiet line; "Looking up busy times…" while the server is asked.
- **Robustness:** an answer is kept for a minute and shown while the next is asked; offline the
  question fails and the views show no blocks with the quiet line; the
  list syncs like every setting (last write wins between devices, as the other settings); a person
  who left the organization shows no blocks (their records are deleted) and can be removed.

### 6.4 Migration from the CalCraft mirror

- Existing meeting records stay; they appear in organizers' and invitees' calendars from the first
  start of the new app.
- `[meetings.caldav]` and `free_busy_url_template` are removed; `caldav.rs`, the dev stack's
  `calcraft` service, `dev/init-calcraft.sh`, the `TEST_CALCRAFT_REQUIRED` tests and the
  `deny.toml` exception go with them. The admin guide says how to export the old mirror collection
  if anybody used it.

### 6.5 As built (C2, #2552)

Where the code settles or departs from §6.1, §6.2 and §6.4:

- **Mirror gone:** `[meetings.caldav]` (and `[presence] calendar_poll_interval_secs`,
  `calendar_lookahead_secs`) still load but do nothing; the server logs a warning. The admin
  console's "Calendar server" page, its endpoints (`/admin/settings/calendar`), the holiday job that
  rewrote mirrored events and its health check `holiday_resync` are gone, and so is
  `meetings.calendar_holidays`. "In a meeting" comes from meeting records and calls until busy
  records (§6.3). The meetings' RRULE text (`services/meetings.rs`) and the iMIP writer and reply
  parser (`meetings/ical.rs`) run on `teamcraft_client_api::calendar` (`RecurrenceRule::from_meeting`,
  `to_meeting`, `shift_weekdays`; `ical::Component`, `ical::parse`): one implementation.
- **Linking:** the editor makes the meeting record first (its request key makes a retry return the
  same one), then saves the entry with the meeting's ID (`EntryDraft::maybe_meeting`,
  `X-TEAMCRAFT-MEETING`); a refused meeting saves nothing. Nothing goes missing in between: the core
  keeps the user's meetings from `GET /meetings` (`client/calendar_meetings.rs`, read on every
  gateway connection and after `meeting_update`) and shows every listed meeting no entry is linked to
  in the default calendar (`OccurrenceView::maybe_invitation`), so a meeting without its entry (a
  crash, an old meeting, an organizer's meeting from before the calendar) still shows. It takes the
  default calendar's colour as the range view resolves it (the user's look, then the calendar's own;
  none leaves the UI's own) and hides with the calendar. Occurrences
  carry `maybe_meeting_id`; Join joins directly. Editing a linked entry's series (title, description,
  time) changes the meeting record when the user organizes it (desktop and web); a meeting changed
  elsewhere reaches invitees through the list at once, an organizer's linked entry keeps its own
  values until edited (a reconcile is a follow-up).
- **Invitations:** `CalendarCommand::AnswerMeeting { meeting, answer }` answers the server, then keeps
  an accepted ("maybe" too) meeting as an entry of the default calendar under an ID made from the
  meeting's (`meeting_entry_id`: the same on every device, kept once), declining removes it.
- **Occurrence overrides on the meeting record:** `PUT /meetings/{id}/occurrences/{start}` moves one
  occurrence (`meeting_moved_occurrences`); the list shows it at its new time with
  `occurrence_of` (its start in the series), reminders and start notices follow, invitees get a
  REQUEST with its `RECURRENCE-ID`; `POST .../restore` with the occurrence puts it back. Moving one
  meeting from the calendar's editor (rather than the API) is a follow-up; "This and following" of a
  linked series changes the entry only.
- **Everyone in Space A** (`MeetingInvitee::SpaceMembers { space_id }`, `meetings.invited_space_id`):
  at most one space, set when the meeting is scheduled (an edit can't change it). The server refuses
  an organizer who isn't a member of the space or is its guest (403); `SpaceMembers` never brings in
  a guest of the space. People by name (also outside the space) and e-mail addresses may be invited
  next to it, as in any meeting.
- **Its own chat and call**, like every meeting (Meetings tab): the organizer's app founds the chat's
  encryption group as for any meeting, with the people named; its history is like any meeting
  chat's. On the server the chat lists the organizer, the people named and the space's members who
  aren't guests; while the meeting is upcoming (scheduled, and a series or not over) that list
  follows the space (trigger on `space_members`, migration 0123): joiners are listed, people who
  leave the space or become its guests are taken off, unless they organize it or are named.
- **Joiners** go into the encryption group by the organizer's or a host's device
  (`Client::add_space_meeting_joiners`, after each read of the meetings: on every gateway connection,
  after `meeting_update` and `space_member_add`, and right after the founding): only users the chat
  lists whom the signed roster vouches for as members and who, where that device holds the space's
  members group, are in it. Never on the server's list alone. While the organizer and the hosts are
  offline, joiners wait. Every member app holds each add commit in such a chat to the same rule: an
  add of somebody the roster doesn't vouch for counts only from a verified host or the organizer's
  signed admitters (a guest from the lobby), never as a joiner of the space
  (`WorkspaceAuthority::for_space_meeting`). Somebody taken off the names stays while the space
  invites them.
- **Leavers and guests:** somebody a space admin removes from the space or makes a guest leaves the
  server's list of every upcoming space-wide meeting chat at once; every workspace owner's or
  admin's device in the group removes them by itself once two fresh member lists agree (the leftover
  check, as for a members group, §5.2). Deactivated users follow the same way once the leaver run
  dropped their memberships (§9.3).
- **Invitees resolved at every read:** listing, `meeting_update`, reminders and start notices go
  to the space's members who aren't guests now and haven't declined. A member's answer is a row of
  its own (`meeting_attendees.is_from_space`), counted for the organizer (`space_answers`) and gone
  once they leave the space. Invitation mail goes only to members who turned
  `space_meeting_notifies` on (default off; desktop and web settings, the phones later).
  Member apps show a space-wide meeting only while the signed roster vouches for its organizer and,
  where the device is in the members group, the organizer is in it too (crypto review point 7). A
  members group is never a meeting's chat: no device founds or changes one as a meeting chat
  (`set_up_meeting_chat` and `update_meeting_chat_members` leave it alone).
- **Editors:** desktop and web offer "Everyone in Space A" inside the people search (a team calendar
  preselects its space), e-mail invitees, the "not end-to-end encrypted" note, and "This and
  following"; the Meetings page's "Schedule" opens the calendar's editor (editing a meeting from the
  Meetings page still uses its own form). Android and iOS: the calendar picker for new meetings, the
  space as chips (Android) or a picker (iOS) next to the people search, the note, invitations with
  Accept / Maybe / Decline and Join, and "This and following".

**Known limits of the joiner check** (crypto review on #2544):

- "Vouched" means a non-guest member of the workspace by the signed roster, not of the space: the
  roster doesn't sign space membership. A member of a space-wide meeting can therefore add a
  workspace member from outside the space. That needs an insider; the server can't do it alone.
- Without a signed roster (a workspace that never signed one), the space-wide rule falls back to the
  ordinary meeting rule, where any member of the meeting chat can add anybody.

## 7. CalDAV access

### 7.1 What is served

- `teamcraft-server` serves CalDAV (RFC 4791) under `/dav/` for calendars with
  `ServerReadable` protection only, with `/.well-known/caldav` discovery (RFC 6764). Encrypted
  calendars don't exist for CalDAV (not listed, 404), so a tool can't even see their names.
- Subset: `PROPFIND` (principal, home set, calendars), `REPORT` `calendar-query` with time ranges,
  `calendar-multiget`, `sync-collection` (RFC 6578), `GET`/`PUT`/`DELETE` with ETags and
  `If-Match`/`If-None-Match`, `free-busy-query` on the user's own calendars. No `MKCALENDAR` (calendars
  are created in the app), no ACL editing, no scheduling inbox/outbox (RFC 6638): invitations stay in
  the app (an event with attendees written through CalDAV is stored, but sends nothing; decision for
  later).
- A `PUT` from a tool is validated (size, component count, recurrence limits, `VEVENT` and `VTODO` only) and
  stored as a new revision, then announced to members' apps by the same gateway event as an app
  edit. Plaintext calendars are therefore also editable by tools.
- Parsing and DAV handling reuse CalCraft's hardened code where it fits (§3); a fuzz target covers
  the iCalendar and XML parsers (security.md).

### 7.2 Access tokens ("CalDAV link")

- CalDAV clients can't do OIDC with DPoP; they use **app passwords**: random tokens a user creates in
  the app ("Connect a calendar app"), shown once with the server URL and a username, revocable one by
  one, with a name and the time of last use. The server stores a hash only.
- An app password is per app or device and reaches, by default, **every calendar the user can use
  that is shared with other apps** (`ServerReadable`), including ones shared later: sharing another
  calendar needs no new password, it shows up in the app on its next sync (product owner decision,
  D5 step). Optionally it reaches only chosen calendars ("Only these calendars", e.g. an app that
  should see the vacation calendar only). Read-only or read-write; it inherits nothing else (no chat
  API). Rate-limited, failed logins counted per client.
- A read-only "subscribe" URL (`webcal://`) with a secret in the path is offered too, for tools that
  only subscribe (Outlook on the web, Google Calendar). It is a secret in a URL by nature (security.md
  allows only fragments); hence off by default (`calendar_subscribe_links` policy), revocable and
  clearly marked as such. Decision D5.
- Tokens of a user die with the user's deactivation (the server refuses them at once, §9.3). A
  calendar switched back to `Encrypted` or one the user loses access to just disappears from every
  token; a token for chosen calendars dies with the last of them, one for every shared calendar lives
  on while nothing is shared.

**"Use in another app…" and "Connect a calendar app" (product owner decisions, D3 UI, D5).** Kept
simple: sharing a calendar and connecting an app are two separate steps.

- **"Use in another app…"** on a calendar shares it with other apps: an encrypted calendar the user
  may switch is **made readable**, the owner for a personal calendar, **any non-guest member** for a
  team or whole-team calendar (the protection commit by any vouched member, e2ee.md §4.15; switching
  back to encrypted stays with the space's admins and the member who switched it). Calendars the
  signed policy keeps from calendar apps (`calendar_caldav`) say so, and with calendar apps forbidden
  altogether the entries are disabled with the reason. Once the calendar reads as shared (the
  calendar mark moves; no polling), a user who has an app password for every shared calendar is told
  "It will appear in your connected calendar apps" (no new password); anyone else goes on to
  "Connect a calendar app".
- **One-time notice per calendar** before the first switch: "Calendar apps need the server to read
  this calendar. It will be readable by the server from now on." For team and whole-team calendars
  also: "The server can then read and change this whole calendar, including the other members'
  entries." The §5.1 facts sit one step further ("More"). Confirmed notices are remembered per
  user in the synced settings (`CalendarLook.has_seen_caldav_notice`), so a later share of that
  calendar switches it without asking.
- **Names in calendar apps:** a personal calendar's name is sealed, so the device that switches it to
  readable sends the plain name it shows (`dav_name` of the protection switch; the default calendar
  its word in the user's language). The server keeps it on the calendar (`calendars.dav_name`, it
  reads the calendar anyway once readable), takes a new one with a rename while it is readable
  (`dav_name` of `PATCH /calendars/{id}`), and drops it with the switch back to encrypted. Sharing a
  calendar that is shared already sends the stored switch once more with the name, so one shared
  before names went along gets one. Team and whole-team calendars have plain names (the anchor).
- **"Connect a calendar app"**: the user names the device and gets a new app password, shown once;
  nothing old is shown again. **All shared calendars** by default; **Only these calendars** offers
  the shared ones as checkboxes. The dialog switches nothing itself; it says how to add a calendar
  ("Use in another app…").
- **Members see it:** the calendar shows the quiet line "A made this calendar readable by the
  server" with the time; the member who switched it is offered "Encrypt again…" next to the admins.
- **Shown once:** the server address (`/dav/` and each calendar's own address it reaches now), the
  username and the password, with copy buttons; on desktop and web a QR code
  (`caldavs://user@host/dav/`, no password) for phones, and short hints for Thunderbird, Apple
  Calendar, DAVx5 and Outlook.
- **Where else:** Settings > Devices > App passwords (desktop, web), Settings > Calendar > App
  passwords (Android, iOS): name, "All shared calendars" or the chosen ones, made, last used, Revoke
  after a confirm. Subscribe links (one calendar, from "Use in another app…") only when the signed
  policy allows them (default off), named and revoked the same way.
- Shared logic: `teamcraft_client_api::calendar::access` (plan, notices, shared names, whether a
  connection exists, requests, addresses), for the phones through `calendar_connect.rs` of
  `teamcraft-ffi`; the passwords are plain REST calls.

### 7.3 As built (C1)

| Path                                       | What                                                        |
|--------------------------------------------|-------------------------------------------------------------|
| `/.well-known/caldav`                      | `301` to `/dav/` (RFC 6764)                                 |
| `/dav/`                                    | Context path: `current-user-principal`, `calendar-home-set` |
| `/dav/principals/<user id>/`               | The principal and its `calendar-home-set`                   |
| `/dav/calendars/<user id>/`                | Calendar home: the calendars the token reaches now          |
| `/dav/calendars/<user id>/<calendar id>/`  | A calendar collection (`VEVENT`, `VTODO`)                   |
| `/dav/calendars/<user id>/<calendar id>/n` | One `UID`: the series and its overrides                     |
| `/dav/subscribe/<secret>`                  | Subscribe link: the whole calendar, `GET`/`HEAD` only       |

- **Methods:** `OPTIONS` (`DAV: 1, 3, calendar-access`), `PROPFIND` (depth 0 and 1; no Depth or
  `infinity` is answered as 1), `REPORT` `calendar-query` (component and one `time-range`; property,
  parameter and text filters answer `supported-filter`), `calendar-multiget`, `sync-collection`
  (level 1, `nresults`), `free-busy-query`; `GET`/`HEAD`, `PUT`, `DELETE` with `If-Match` and
  `If-None-Match: *`. `PROPPATCH` refuses every property (names and colours are the app's);
  `MKCALENDAR`, `MKCOL`, `COPY`, `MOVE`, ACLs and scheduling answer `405`. An event with attendees is
  stored and sends nothing. `calendar-data` comes whole (no `expand` or partial retrieval).
- **Resources:** one resource is one `UID`, stored as one object per series and override (§4),
  overrides keyed by their `RECURRENCE-ID` (`plain_occurrence_key`). The ETag is the highest
  revision among its objects, tombstones included. A `PUT` is parsed and checked with the calendar's
  own parser and model (`teamcraft-client-api` `calendar`: `VCALENDAR` with `VEVENT` or `VTODO` of one
  `UID` and kind, at most one series, no `METHOD`, a readable `RRULE`, at most 200 overrides, each
  stored object within `max_calendar_payload_bytes`), split, and written in one transaction (series,
  overrides, deletions of overrides it no longer has) as unsigned revisions by device `0`; the usual
  `calendar_update` event follows. Apps' plain payloads (`PUT /calendars/…/objects/…`) go through the
  same check. Objects still sealed after a switch to readable are left out until the apps re-upload.
- **Names and UIDs:** an app's object is `<event id>.ics` with its event ID as `UID`. A tool's name
  or `UID` that differs (`abc@example.com`) is kept in `calendar_object_names`; a UUID `UID` becomes
  the event ID, any other gets a random one. The `UID` text stays as the tool wrote it. A `UID` lives
  in one resource of the calendar (`no-uid-conflict`, `409`), and a resource keeps its `UID`.
- **Zones:** answers carry a `VTIMEZONE` for every IANA zone a `TZID` names and the object doesn't
  carry (apps write none): the zone's transitions from the year before the object's first start
  until three years past the later of that and now, at most 64; a zone without transitions there
  gets one observance. A tool's own `VTIMEZONE`s are kept as they came.
- **Queries:** a time range is matched by expanding the series with the shared engine
  (`occurrences_between`, dates and floating times in UTC), overrides on their own span too; a task
  with neither start nor due matches every range. Free-busy lists events not shown as free and not
  cancelled (`BUSY`, `BUSY-TENTATIVE`, `BUSY-UNAVAILABLE` for out of office), clipped to the range.
- **Sync:** the token is `urn:x-teamcraft:calendar-sync:1.<change number>` (the app sync token in a
  URI). One answer covers at most 500 changed objects; more answers `507` on the collection and a
  token to go on from. A token from the future, below the pruned tombstones or not this server's
  answers `403 valid-sync-token`. A deleted resource is reported `404` under the name the tool knew.
- **App passwords and links** (`GET/POST /api/v1/me/calendar-access…`, `DELETE …/{access_id}`): name,
  `reach` (`{"kind": "all_shared"}`, the default, or `{"kind": "selected", "calendars": […]}`; a
  subscribe link names its one `calendar_id`), read or read-write; the secret (`tcd_…` password, `tcs_…` link) is shown once and kept as SHA-256 (the
  bots' token helper). HTTP Basic with the user ID or username; nothing else accepts them. At most 20
  per user and 50 chosen calendars each (`[limits] max_calendar_access_per_user`,
  `max_calendars_per_access`; Settings > Limits in the console). Every chosen calendar must be
  `ServerReadable`, the user's to use, and allowed by `calendar_caldav`; a password for all shared
  calendars is refused only while the policy forbids calendar apps (`caldav_not_allowed`). Creating and revoking go to
  the audit log (`calendar_access_created`, `calendar_access_revoked`). Last use is noted to five
  minutes.
- **Reach (D5, migration 0135):** a token for all shared calendars (`calendar_access_tokens.reach =
  'all_shared'`) is resolved on every request: the user's personal calendars, the team calendars of
  spaces where they are a non-guest member (not for a guest account) and, for a member account, the
  whole-team calendars, each `server_readable` and allowed by `calendar_caldav`
  (`list_shared_calendars_for_user`). A calendar switched back to encrypted or no longer reachable
  simply isn't listed or served any more. Existing app passwords were migrated to all shared
  calendars (alpha, no compatibility kept); the display names they carried became the calendars'
  `dav_name`. Subscribe links stay `selected`.
- **Revocation:** database triggers take a calendar out of every token's chosen list when it is
  switched back to `Encrypted` or deleted, a space's team calendars when the user leaves it or
  becomes a guest, and delete a token for chosen calendars that reaches none any more; all tokens of
  a deactivated account go. A token for all shared calendars is never deleted for reaching nothing.
  Every DAV request checks again: calendar readable, user may use it (§4), policy allows it.
- **Policy:** `calendar_caldav` is enforced on the server when a calendar is created readable or
  switched to readable (`caldav_not_allowed`), when a token is made, and on every DAV request
  (`forbidden`: `403` for everything; `team_calendars_only`: personal calendars don't exist).
  Subscribe links follow `calendar_subscribe_links` (new in the signed policy, `forbidden` by
  default, D5): off, links can't be made and existing ones answer `404`.
- **Hostile input:** XML bodies through a parser after CalCraft's (`quick-xml`, no DTD, no entities
  but the predefined five, at most 24 levels, 10 000 elements, 8 KiB text per element, 64 KiB
  `PROPFIND`, 512 KiB `REPORT`, 1 MiB `PUT`). Requests are counted per client address like the API;
  a `401` without credentials (the tools' first request) isn't a failed sign-in, a wrong password
  and a guessed subscribe link are. Fuzz targets `caldav_xml` and `caldav_put`. Subscribe secrets
  are left out of request logs.
- **Not done:** interop with Thunderbird, DAVx5 and Apple Calendar was not tried (no client here);
  `expand` in `calendar-data`. The admin console's token list came with C4, the users' UI with D3
  (above).

## 8. Reminders and notifications

| Platform | How a reminder fires                                                                                                                                   | Offline |
|----------|--------------------------------------------------------------------------------------------------------------------------------------------------------|---------|
| Android  | The app schedules the next reminders with `AlarmManager` (inexact window by default, exact where the user granted it), rescheduled after boot and sync | Yes     |
| iOS      | `UNUserNotificationCenter` with calendar triggers; at most 64 pending, so the app keeps the next 50 and refills on sync and background refresh         | Yes     |
| Desktop  | The running app's timer for the next reminder; missed ones show once on resume                                                                         | Yes     |
| Web      | Optional server-held wake-up: the app registers (time, opaque reminder ID) and gets an encrypted push then (e2ee.md §7); off by default                | No      |

- Reminder texts are built on the device from the decrypted event; the server never sends a title
  for an encrypted calendar. Meetings keep their server push (reminder and start notice) as today; the
  device suppresses its own reminder for an event that has one.
- **Per entry:** the editor's reminder field takes any number of reminders ("10 min before", "1 day
  before at 09:00", custom), defaulting to the user's setting (§10.4); all-day events and tasks
  remind at a time of day ("the day before at 17:00"). Reminders are part of the entry, so all of the
  user's devices fire them; on a team calendar each member's own reminder choice is account data
  (e2ee.md §6.4), not a change of the shared event.

### 8.1 What a reminder shows and offers

| Entry   | Text                                                                            | Actions                                                        |
|---------|---------------------------------------------------------------------------------|----------------------------------------------------------------|
| Meeting | Title, "in 10 min" / start–end, calendar, organizer, location if any            | **Join** (opens the call screen), Open chat, Snooze            |
| Event   | Title, start–end or "all day", location, calendar                               | Open, Snooze, Dismiss                                          |
| Task    | Title, "due today 17:00" / "overdue since …", calendar, assignee if not oneself | **Done** (marks it completed through the outbox), Open, Snooze |

- **Tapping** the notification opens the entry in the calendar; "Join" goes straight to the call
  screen, "Open chat" to the meeting's chat. Snooze offers 5 min, 15 min, "at start" (meetings) and
  "tomorrow" (tasks).
- **Per platform**, each with its native means, all through the existing notification code (one
  implementation):
  - Android: a "Calendar reminders" notification channel (own sound and importance, user-adjustable),
    notification actions, full-screen intent never (a reminder is not a ring), grouped per day.
  - iOS: a `UNNotificationCategory` per entry kind with the actions above, time-sensitive interruption
    level for meetings when the user allows it, thread identifier per calendar.
  - Desktop: OS notifications with action buttons where the OS has them (Windows toasts, macOS
    actions, Linux servers that support actions); otherwise click opens the entry.
  - Web: service-worker notifications with `actions` (Chrome, Edge; others show click-only).
- **Dismissed once, gone everywhere:** dismissing, snoozing or completing on one device records it in
  account data, and the other devices withdraw or move their notification (like read messages
  withdraw message notifications).
- **Text privacy:** the lock-screen text follows the user's existing notification preview setting
  (full / name only / hidden) and the workspace policy, whichever is stricter (notifications.md, "One
  decision for every notification"): the title is a name; the calendar, organizer and location, and
  who changed what, are content. Texts and actions go through i18n; no emoji (design.md).
- Changes to team calendars do not notify by default (noise); a member can turn on "Tell me about new
  and changed events" per calendar. *As built:* the switch is the member's synced calendar setting
  (`CalendarLook::notifies_changes`); the device keeps a notice per entry for changes others made, read
  after its last sync (not on a first or full listing), until dismissed; the shells show them through
  the existing notification code. Invitations and changes to meetings one is invited to notify as
  today.
- The server-held web wake-up reveals reminder times to the server (roughly event times); that is
  why it is opt-in and only for the web.

*As built (D6): reminder rows.* A reminder is a `VALARM` with a channel: **App notification**
(`ACTION:DISPLAY`, or `AUDIO` kept as it came) or **E-mail** (`ACTION:EMAIL`, written with `SUMMARY`
and `DESCRIPTION`, no `ATTENDEE`: the recipient is always the account's own address); other actions
are kept by name and never fire. The editor shows rows (`ReminderDraft`,
`teamcraft_client_api::calendar::reminder_draft`): for timed entries "[App notification ▾] [10]
[minutes ▾] before" (minutes, hours, days, weeks; up to four weeks), for all-day entries and tasks
due on a day "[E-mail ▾] [On the day | N days before] at [17:00]" (a trigger relative to the day's
midnight, read as days and a time of day, so it stays at 17:00 across a daylight-saving change), "+
Add reminder" and a remove button per row. Reminders the rows can't show (after the start of a timed
entry, relative to the end, at a fixed time, other actions) are kept unchanged. Switching an entry
between timed and all-day converts the rows ("1 hour before" becomes "the day before at 17:00").
Checks at their row (forms.md): the number's range, a time of day, doubles, "E-mail" while it isn't
available (an e-mail row the entry already had may stay), and at most `calendar_max_reminders` rows
(signed policy, 1–20, 5 when absent) at "+ Add reminder". The planner (`calendar/reminders.rs`) plans
one channel at a time: the devices only app reminders. On a team calendar the member's own rows are
account data (`CalendarReminderNote::Choice`, rows as JSON; older minute lists still read), the
editor shows them, and a save never writes them into the shared entry. Desktop and web:
`components/calendar_reminder_rows.rs`; Android `ui/calendar/ReminderRows.kt`; iOS
`UI/Calendar/ReminderRowsView.swift`.

### 8.2 E-mail reminders (as built, D6)

The server sends them, so they arrive while every device of the user is off.

- **Registration.** For every entry with e-mail reminders the device registers the next occurrences'
  reminders: 30 days ahead, at most 10 occurrences per entry
  (`teamcraft_core::client::EMAIL_REMINDER_HORIZON`, `MAX_EMAIL_REMINDER_OCCURRENCES`), each with its
  send time and what the mail says: title, start and end (all-day: the first day's midnight and the
  day after the last, in the user's zone), place, the calendar's name, a meeting's join link, the
  user's zone and app language (en/de). `PUT /api/v1/calendars/{calendar_id}/events/{event_id}/email-reminders`
  replaces the user's whole set of that entry, keyed by occurrence and reminder (`{start_ms}:{index}`),
  so a retry or a second device writes the same rows and a sent reminder is never sent twice; an
  empty set cancels (always allowed, also with the policy off). The device keeps what it registered
  and sends only entries whose set changed (compared without the reminders already due), once per
  calendar change, policy change, availability answer or day, so the series' next occurrences are
  registered as it goes on; an edit, a deletion or a removed reminder replaces or cancels the set.
  Server-readable calendars use the same registration (no server-side derivation).
- **Availability.** `GET /api/v1/calendars/email-reminders/availability`: `available`, `policy_off`
  (signed policy `calendar_email_reminders`: `allowed` (default) or `off`), `no_mail_server` (no mail
  sending set up, for the user's brand), `no_address`. Asked once per gateway connection and after a
  refusal; the apps offer "E-mail" only when it is `available` (`ReminderRules` in the calendar access
  rules, FFI `calendar_reminder_rules_json`). The admin console's switch is disabled with "Set up mail
  sending first" while the server has no mail server.
- **Refusals.** `email_reminders_off` (403), `email_reminders_unavailable` (503), `email_reminders_no_address`
  (409), `email_reminder_limit` (409, more than `max_email_reminders_per_user` waiting, default 1000,
  admin console limit), `invalid_request` (count, key, text lengths, zone, time window). The device
  asks the availability again after one of the first three and registers nothing more that round.
- **Sending.** A job every 30 s on every instance takes due rows (`FOR UPDATE SKIP LOCKED`, a short
  lease), mails them through the mail server of the user's brand with the invitation mail's layout
  (plain text and HTML, texts in `crates/teamcraft-server/i18n/{en,de}.ftl`), retries after 1, 5, 15
  and 60 minutes but never after the occurrence ended, and gives up (failed) for a deactivated or
  deleted account, a calendar the user lost, no address, or an ended occurrence. Sent and failed rows
  go after three days. Deleting the event (its series object) or the calendar deletes its rows; the
  policy turned off deletes all waiting rows.
- **Privacy.** For an encrypted calendar this is what the server learns (e2ee.md §4.15, "E-mail
  reminders"); the editor shows "For e-mail reminders the server gets this event's title, time and
  place." when an e-mail row is there on an encrypted calendar.
- **Not done.** No Mailpit end-to-end test (the send job is tested with a fake mail sender). Two
  devices with different data may briefly overwrite each other's set until both synced.

## 9. Admin, compliance, leavers

### 9.1 Admin console

- Space admins: list, create, rename, archive and delete team calendars of their space without
  reading them (admin.md §2): name, member count, event count, protection, last change.
- Workspace owners and admins: create, rename, archive and delete whole-team calendars (§4.2a);
  `max_workspace_calendars` with the other calendar limits.
- Server admins: the instance policy (`calendar_caldav`, `calendar_free_busy`,
  `calendar_subscribe_links`, limits), the list of CalDAV tokens per user (name, last use; revoke),
  no contents. Settings live in the admin console, not the TOML file.
- Audit log entries for creating, deleting and switching the protection of team calendars and for
  creating and revoking CalDAV tokens.

### 9.2 Export, retention, compliance

- "Export my data" (docs/data-export.md) adds `calendars/<name>.ics` for each personal calendar and
  each team calendar the user can read.
- Retention: the instance's message retention doesn't touch calendars by default; a calendar
  retention setting (`calendar_retention`, default "keep") can drop events that ended more than N
  months ago. Legal hold keeps calendar objects like messages.
- The compliance vault (e2ee.md §11) can be a member of team calendars when archive mode covers them;
  personal calendars are as private as DMs and follow the same archive rule.

### 9.3 Leavers and guests (provisioning.md)

- On deactivation the server refuses the leaver's API and CalDAV tokens at once. Admin apps remove
  the leaver from every team calendar group and from the `workspace_members` group with signed removals
  and the key rotates, in the same run as their channels (provisioning.md §3). Someone made a guest
  leaves the `workspace_members` group the same way.
- "Delete account" and "Remove from all chats" (admin.md §3.2.1) go through the members groups the
  same way: `GET /admin/conversations?user_id=` lists them, and for each the admin's client asks
  whether it may (`GET /conversations/{id}/members/{user_id}/removal`), signs the removal, in the
  group as a commit, from outside as a signed change the members commit (`POST
  /conversations/{id}/mls/messages`), and then has the server drop the membership. The server allows
  all of it with `manage_users`, and reading the member list, also to an admin outside the group;
  everything else of the group stays 404 to them. As for every action on an account, only owners take
  admins and owners out (403). An admin who removes another admin from a space, or makes them a guest
  there, has the server do it without signing first, and a device of an owner or admin in the group
  removes them as after a space admin's removal (§5.2). Direct messages stay refused (`not_a_channel`).
- An account deletion that fails halfway and isn't tried again leaves the person without the team
  calendars' new keys, though their account still works. A retry finishes the deletion; to keep the
  person, take them out of the space and add them again, and for whole-team calendars deactivate and
  reactivate the account.
- Events the leaver created in team calendars stay; they belong to the team. Meetings the leaver
  organized: future occurrences are listed to the space admins (and co-hosts) to take over or cancel;
  nothing is cancelled silently.
- The leaver's personal calendars are deleted with the account (after the account deletion period),
  their busy records at once.
- Personal calendars shared with the leaver (§5.4): the same run signs the removal from each of those
  groups, which ends the grant for good. Calendars the leaver shared go with their account.
- A member demoted to guest is removed from team calendars like a leaver, and from the personal
  calendars shared with them; their own personal calendar stays theirs, and is shared with nobody any more. Removed or demoted by a space admin who isn't a workspace admin: workspace owners' and
  admins' devices in the group remove them by themselves (§5.2 "As built"); until then the person still
  gets the team calendars' new keys, and the space's member list says "removal pending".

### 9.4 As built (C4)

**Console.** Administration > Calendars (`AdminSection::Calendars`, admin.md §3.17), server admins:

- The calendar rules of the signed policy, signed by an owner like the rest of it:
  `calendar_caldav` (A2a), `calendar_free_busy` (`published` default | `off`; an app that doesn't
  know the value publishes nothing; enforced by the busy records of #2553), `calendar_subscribe_links`
  (C1, `forbidden` default) and `calendar_retention` (below). The limits of §4.1, §4.2 and §11 stay
  under Settings > Limits (A1).
- A space's team calendars without contents: `GET /spaces/{space_id}/team-calendars` →
  `TeamCalendarsResponse { calendars: [TeamCalendarSummary { id, space_id, name, color?,
  protection, is_archived, member_count, object_count, version, created_at, last_change_at }] }`,
  for whoever manages the space's properties (space admins, server admins; members 403, guests 403).
  Archive, restore and delete from the console use the calendar routes of A1. Rename isn't offered
  there: the name is in the anchor a member device signs (e2ee.md §4.15), so space admins rename in
  the calendar area. Space admins have no console; they manage their team calendars in the calendar
  area (B1). The listing with counts in the space settings is not built (the endpoint is ready).
- A person's CalDAV app passwords and subscribe links (C1's storage): `GET
  /admin/users/{user_id}/calendar-access` (name, kind, calendars, created, last use; never the
  secret) and `DELETE /admin/users/{user_id}/calendar-access/{access_id}` (at once).

**Audit.** `team_calendar_created`, `team_calendar_deleted` (A1), `team_calendar_protection_changed`
(a team calendar's mirrored switch, with the protection and counter), `calendar_access_created`,
`calendar_access_revoked` (C1; `by_admin` when an admin revoked) and `left_behind_meeting_cancelled`.

**Export.** "Export my data" writes `calendars/<calendar-id>-<name>.ics` for every personal calendar
and every team calendar the device can open (not those still waiting for access), from what the
device opened, never from the server's ciphertext. Before the files it reads every calendar's whole
history (the store keeps 13 months otherwise; `load_older_calendar_entries`), so afterwards the
device keeps that history like after "show older". The default calendar's file is named after the
account's display name (the UI's word for it while none is known). `manifest.json` counts `calendars` (data-export.md §1.1).

**Retention.** The server can't see when an encrypted entry ended, so the honest option is pruning by
the devices: the signed policy's `calendar_retention { months }` (absent: keep for good; 1 to 240)
makes the devices that manage a calendar (the owner's for a personal calendar, a space admin's for a
team calendar; not every member at once) delete entries whose every object ended more than that
many calendar months ago, once a day, at most 100 entries per pass (`client/calendar_retention.rs`,
run by the upkeep before the outbox). Each deletion is the ordinary signed tombstone, so the server
can't fake one and members see who deleted. Server-readable calendars are pruned the same way: one
implementation; a server job would be a second one for a minority of calendars. Kept: repeating
series (also one whose rule ended: `ended_before` doesn't expand), open tasks, objects waiting for
their keys. An object a device keeps only as a floor (ended more than 13 months before it was read)
counts as expired for rules of up to 13 months and is kept otherwise (a gap for longer rules on
devices that never held the entry whole). Nothing is pruned while no managing device is online.

**Legal hold.** A team calendar is held while its space's members group is held (by name, or through
a held member, as every conversation); a personal calendar while its owner is held with scope `all`.
Devices skip held calendars when they prune; the server refuses to delete a held calendar
(`legal_hold`); an account deletion keeps a held owner's personal calendars. Not built: the server
keeps no earlier revision of an object a member edits or deletes under a hold (calendar objects are
one row each), and the calendar deletion's hold check takes no lock against a hold placed at the
same moment (#2143 does it for conversations). Both are follow-ups.

**Compliance vault.** Not built: the vault itself isn't (data-export.md §4.4, #2134). When it is, it
joins a space's members group like any member device when archive mode covers the space (e2ee.md
§11: covered by `covers.spaces`, the members group is a conversation of the space), and personal
calendars follow the direct-message rule (`covers.scope = all`): they have no group, so the vault
would need the calendar key from the owner's key bag, which no design gives it yet. A shared personal
calendar (§5.4) has a group, but its rules let no archive in either; that is decided with the vault.
Missing: member apps adding the archive to members groups, and a way for personal calendars.

**Leavers.** The leaver run removes the person from the members groups with the channels (A2a: the
per-user conversation listing includes them; the server drops the group membership on the admin's signed
removal, §9.3, and with the space membership). Their CalDAV tokens die at deactivation (C1's trigger).
Meetings they organized that are still ahead are listed at `GET /meetings/left-behind`
(`LeaverMeetingsResponse`): all for server admins, those of their spaces for space admins, those they
co-host for co-hosts; `POST /meetings/{meeting_id}/cancel-left-behind` cancels one like the organizer
would (the invitees are told). Taking a meeting over isn't possible without the organizer: the host list
is signed by the organizer's key (#1720); somebody plans it anew. The console lists them for server
admins; the list for space admins and co-hosts outside the console is not built. Personal calendars are
deleted with the account (`DELETE /admin/users/{id}`); busy records arrive with #2553, which deletes
them at deactivation.

## 10. Clients

All calendar logic is in `teamcraft-core` (and `teamcraft-client-api` for the shared model), behind
UniFFI for the phones: event model, iCalendar mapping, recurrence expansion for a visible range, time
zone conversion, the layout of overlapping events in a day column, the sync engine, outbox and
conflict merge, reminder planning. The shells only draw and schedule what the core hands them.

### 10.1 Views

| View             | Desktop / web                                                                 | Android (Compose)                     | iOS (SwiftUI)                      |
|------------------|-------------------------------------------------------------------------------|---------------------------------------|------------------------------------|
| Agenda (list)    | Side panel and its own view                                                   | Default view on phones                | Default view on phones             |
| Day              | Yes                                                                           | Yes, swipe between days               | Yes, swipe between days            |
| Week / work week | Default on desktop, drag to create, move and resize                           | 3-day on phones, week on tablets      | 3-day on phones, week on iPad      |
| Month            | Yes, with event chips and "+n more"                                           | Yes, dots on phones, chips on tablets | Yes, dots on phones, chips on iPad |
| Calendar list    | Sidebar: personal calendars, then team calendars per space; colour, show/hide | Drawer                                | Sheet                              |

- **A Calendar entry in the navigation rail** (desktop/web, next to chats and calls; a tab on the
  phones), opening the calendar as its own area, the way Teams and Outlook do it. One navigation
  (polished-UX umbrella #273). Lazy-loaded on the web (`areas.rs`) so neither the guest's nor the
  signed-in first-visit download budget grows (robustness.md, "Performance and resources").
- **Header of the area:** "Today", previous / next, the shown range ("30 November – 4 December
  2026") as a date picker, the view switch (day, work week, week, month, agenda; remembered per
  device), and on the right "Join with a link or code", "Meet now" and the primary **New meeting**
  with a menu next to it for "New event" and "New task" (§4.3, §6.1).
- **View menu:** a button in the header that names the current view with its icon ("Work week"),
  tooltip "Change the calendar view", opening a menu of Day, Work week, Week, Month and Agenda with
  a check mark at the current one. Keyboard: `1` to `5` switch directly, the menu is a proper ARIA
  menu. The choice is remembered per device (a phone and a desktop want different views); default
  work week on desktop and web, agenda on phones, 3-day/week on tablets. Work week follows the
  user's work days (§10.4).
- **Grid:** working hours shown first (from the user's settings, §10.4) and scrolled to
  the current time; a line marks now; today's column is highlighted. Dragging over empty time (or
  a double click, or Enter on a focused slot) opens a short form with title, time, calendar and
  "Make it a meeting"; "More" opens the full editor. Events are coloured by calendar; a meeting
  shows its join button from ten minutes before its start.
- Today's next events in the sidebar or home ("Next: Meeting A in 10 min, Join").
- Keyboard: arrow keys move between days and events, `N` new event, `T` today; the grid is a proper
  ARIA grid; screen readers read "Meeting A, Tuesday 10:00 to 11:00, Team calendar B"
  (docs/accessibility.md).
- Design follows the `apple-design` skill (design.md); no emoji as icons.

### 10.2 Event editor

**Layout:** the editor is built from TeamCraft's own components and fits the app's existing look:
the meeting form of today, its dialogs and settings panes, their spacing, type and controls
(design.md). It must not look like a foreign module. Whether it is a pane in the calendar area or
the app's usual dialog is decided in the design issue. The table is the content and its order, not
a visual spec:

| Row            | Content                                                                                                           |
|----------------|-------------------------------------------------------------------------------------------------------------------|
| Header         | "New meeting" / "New event" (or the title when editing), **Save** (primary) and **Close** on the right            |
| Time zone      | A quiet line above the form: "Time zone: Europe/Berlin (UTC+01:00)", a menu to change it for this event           |
| Title          | Focused on open                                                                                                   |
| Calendar       | Picker of personal and team calendars, with their colour                                                          |
| Invitees       | "Name, space or e-mail address" (§6.2); hidden for a plain event until "Invite people" is chosen                  |
| Time           | Start date, start time → end date, end time, the duration as text ("30 min"), the all-day switch                  |
| Repeat         | A menu: does not repeat, every working day (the user's work days, §10.4), daily, weekly, monthly, yearly, custom… |
| Online meeting | Switch (on for "New meeting"), with lobby and co-hosts under "More options"                                       |
| Location       | Free text                                                                                                         |
| Description    | Formatting toolbar (bold, italic, strike, lists, quote, link, code) over the text, Markdown like messages         |

The start time defaults to the next half hour, the length to the user's default (30 min); moving the
start moves the end with it, keeping the length. Quick create from the grid (§10.1) opens this
editor prefilled. On the phones the same rows are a full-screen sheet with Save in the toolbar and
the native date and time pickers. "More options" holds colour, "Show as", reminders, lobby, co-hosts
and the notetaker. Close with unsaved changes asks first.

- Title, calendar, start/end or all-day, time zone (default: the user's profile zone; another zone
  per event, e.g. a flight), location, description (Markdown like messages), colour, "Show as"
  (busy, tentative, free), reminders, invitees and "Online meeting" (§6.1).
- **Calendar first:** the calendar picker sits next to the title and lists the personal calendars and
  the team calendars of the user's spaces (not for guests). Picking a team calendar preselects
  "Everyone in Space A" as invitees (§6.2, "Picking invitees").
- **Invitees** with the people search and the space entries of §6.2, each with its answer; "Find a
  time" shows everyone's busy times (§6.3) next to the chosen slot.
- **Recurrence:** daily, weekly (days), monthly (day of month, or "second Tuesday"), yearly, every n,
  ending never / after n / on a date; holidays as in meetings. Imported or CalDAV-written events may
  carry any RFC 5545 rule; the editor shows those as "Custom" and keeps them unless changed.
- Editing an occurrence asks "This event / This and following / All events"; deleting likewise.
- Forms follow forms.md: errors at the field ("End is before start."), units visible, the dialog
  closes only once the change is stored locally and queued.


*As built: "this and following".* The series ends before the chosen occurrence: a rule with `COUNT`
keeps as many instances as fell before it and the new series gets the rest; any other rule ends with
`UNTIL` one second before it in UTC (the day before for all-day series), so a daylight-saving change in
between can't move it. A new series starts there with the edit; exceptions and extra dates go with the
part they fall in, and overrides from the occurrence on move to the new series, shifted with its start.
The new series' ID is derived from the old one and the occurrence, and all writes enter the outbox in
one group, so a crash or a retry leaves both parts or neither, never two new series. Deleting "this and
following" ends the series there and deletes its later overrides.
### 10.3 Time zones

- Timed events are stored as wall-clock time plus IANA zone (`TZID`), all-day events as dates, UTC
  only for instants (reminder trigger times, revision times). Recurrence expands in the event's zone,
  so "every Monday 09:00 Berlin" stays 09:00 across daylight-saving changes (as meetings do today).
- The zone database ships with the app (`jiff` with its bundled tzdb, the crate the server's meeting
  series already used; one expansion serves both); iCalendar `VTIMEZONE` blocks from external tools
  are mapped to IANA names where they match and kept otherwise (unknown zones read as the viewer's).
- Views show the user's current device zone; an optional second zone column on desktop.

### 10.4 Personal calendar settings

Per user, synced to all the user's devices as settings in the key bag's account data (e2ee.md §6.4,
settings rule), so the server doesn't learn them:

| Setting                  | Default                                                                   | Used by                                                                                                         |
|--------------------------|---------------------------------------------------------------------------|-----------------------------------------------------------------------------------------------------------------|
| Work days                | Monday to Friday                                                          | Work week view, the "every working day" repeat preset, shading of off days                                      |
| Working hours            | 08:00–18:00                                                               | First visible hours of the day and week views, shading outside them                                             |
| First day of the week    | From the language and region (Monday in DE)                               | Week and month views, date pickers                                                                              |
| Default length           | 30 min                                                                    | New events and meetings                                                                                         |
| Default reminders        | Timed: 10 min before; all-day and tasks: none (meetings: as today, 5 min) | New events and tasks: the reminder rows of §8, one list for timed entries and one for all-day entries and tasks |
| Calendars shown, colours | All shown, colour per calendar                                            | Calendar list (§10.1)                                                                                           |
| Second time zone         | None                                                                      | Week and day views on desktop                                                                                   |

- The "every working day" preset is stored as an explicit rule (`BYDAY=MO,TU,WE,TH,FR` for the
  default), so invitees and CalDAV tools see the same days whatever their own setting is; changing
  the setting later doesn't move existing series.
- Work days and hours are not published to the server by default. With free/busy on (§6.3), "Find a
  time" may later grey out times outside other people's working hours; that would publish them as
  part of the busy records and is a decision for the free/busy issue.

**As built (B2, Android).** The calendar is the fourth tab of the floating tab bar (`ui/calendar`).
Views: agenda (phone default), day, three days (phones) or work week and week (from 600 dp; tablet
default week), month (dots on phones, the core's chips with "+n" on tablets) and Tasks; the choice is
kept per device. Day, three days, weeks and months swipe (a pager). Where it differs from §10.2:

- The editor is a full-screen dialog with Save and Delete in its top bar. A series asks "This event /
  All events" for a change or a delete of one occurrence; the core has no "this and following" scope
  yet, so it isn't offered.
- One editor for events, tasks and meetings: the old meeting form (`MeetingFormSheet`) opens it in
  its meeting form. A meeting is still the meeting record of docs/meetings.md, saved as before (its
  people, e-mail invitees, co-hosts, notetaker, repeat with holidays and lobby rows are the meeting
  form's); "Invite people" or "Online meeting" on a new event turns it into one. Meetings in the
  calendar, the calendar picker and the location for meetings and "Everyone in Space A" come with the
  meetings issue (#2552). The description is plain text (Markdown like messages) without a toolbar.
- The repeat menu's presets and the custom form ("every n days/weeks/months/years, on days, ends
  never/after n/on a day") are `teamcraft_client_api::calendar::repeat` (shared with desktop and web),
  exported to the phones as `calendar_repeat_json`, `calendar_preset_rule`, `calendar_custom_rule`;
  the week start as `calendar_week_start`.
- Reminders: one alarm for the next reminder (`setExactAndAllowWhileIdle` where exact alarms are
  allowed, else `setAndAllowWhileIdle`); at its time the receiver asks the core again, so no title
  goes into an alarm. A run posts what is due, withdraws shown reminders the core no longer lists
  (handled on another device) and sets the next alarm; it runs on the reminder mark, at the alarm,
  after boot, an update and clock or zone changes. Snooze offers 15 minutes, or "at start" for a
  meeting before its start. Change notices of followed team calendars post silently on the same
  channel and are dismissed in the core once posted.

**As built (B3, iOS).** The calendar is a tab of the floating tab bar next to Meetings
(`UI/Calendar`); on the iPhone it fills the screen, on the iPad the calendar list is the sidebar and
the views the detail column. Views: agenda (iPhone default), day, three days (iPhone) or work week
and week (iPad default week), month (dots on the iPhone, the core's chips with "+n" on the iPad)
and Tasks, from a menu with a check mark, kept per device (`@AppStorage`). Day, three days, weeks
and months swipe (a paging scroll view). The tab bar's round button is "New" on this tab (meeting,
event, task). Where it differs from §10.2 and §8.1:

- The editor is a sheet with Close and Save in the toolbar and Delete at the end of the form; the
  scope question is the same as Android's ("This event / All events", no "this and following").
  `MeetingFormView` opens this editor in its meeting form (one implementation); a meeting is saved
  as before. Time zone line, calendar picker, repeat presets and the custom form are the shared
  core exports (`calendar_repeat_json`, `calendar_preset_rule`, `calendar_custom_rule`); the
  description is plain text without a toolbar.
- Reminders: the next 50 go to `UNUserNotificationCenter` with calendar triggers and are replaced by
  ID on every change of the reminder mark, at launch, after an action and in a background app
  refresh (`de.zeitgleich.teamcraft.calendar-refill`, a few times a day). Due ones the system
  didn't show (the app planned them late) are posted at once without a sound; ones the core no
  longer lists are withdrawn. Categories per kind: a meeting's Join, Open chat and Snooze 5 min; an
  event's Snooze 15 min and Dismiss; a task's Done, Snooze 15 min and Tomorrow (09:00). Clearing a
  reminder dismisses it on every device. Meetings are time-sensitive where the user allows it; the
  thread is the calendar. Texts follow the notification preview setting and the app lock. Change
  notices post as passive notifications and are dismissed in the core once posted.

### 10.5 As built (B1, desktop and web)

- **Place:** a Calendar entry in the rail (`RailEntry::Calendar`, `/calendar`), the calendar list in
  the sidebar's place and the views in the main column, both in the `calendar` chunk (`areas.rs`);
  the reminder planner (`calendar_reminders.rs`) is small and in the signed-in app, as it runs
  without the area. In a browser the core's calendar code (the upkeep's calendar round, the
  calendar commands and reads: sync, iCalendar, recurrence expansion, the zone database) is a
  module of its own, `calendar_engine` (`CommandPart::Calendar`, `ChatQuery::answer_calendar`,
  `Upkeep::run_calendar_round`): a member's page loads it after its start, when the planner or the
  upkeep first asks, and a meeting guest's page never does, so neither first visit downloads any
  of it (docs/performance.md, "Web bundle size"). Phones' web width has no bottom-navigation tab yet (the five tabs are full);
  `/calendar` opens it.
- **Views:** day, work week (the user's work days), week, month and agenda from `calendar_range`
  with the core's layout; date arithmetic in `teamcraft-client-api` `calendar::screen` (tested).
  The view is remembered per device (local storage), keys `1`–`5`, `T`, `N`.
- **Drags:** create, move (across days) and resize on the grid; a move of one occurrence of a series
  saves "this occurrence" without asking (the editor asks).
- **Editor:** one dialog for events, meetings and tasks. "This and following" is not offered: the
  core's `EditScope` has only this occurrence and the series (needs a split command, follow-up).
  A new meeting saves its calendar entry and creates the meeting through the schedule dialog's own
  path (`meetings_view::create_meeting`); linking the two (`MeetingId` on the entry) and the
  space-wide invitee are #2552. Until then the grid's Join button opens the Meetings page
  (occurrences carry `has_meeting`, not the meeting's ID); reminders, which carry it, join directly.
- **Reminders:** one timer for the next reminder, missed ones once on start or resume (desktop);
  in a browser only while a tab of the account runs (the server-held web wake-up is not built:
  no server endpoint yet). Snooze is 5 min (events, meetings) or tomorrow 09:00 (tasks); the
  notification has no submenu for the other choices.
- **Change notices** ("Tell me about new and changed events", §8): a check item in a team
  calendar's menu; each notice shows once as a notification (a click opens the entry) and is
  dismissed in the core. "Waiting for access" (`is_waiting_for_access`) shows under the calendar
  and keeps it out of the pickers; "Removal pending" lists people under the space's members.

## 11. Robustness (robustness.md checklist)

| Condition                                        | Behaviour                                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
|--------------------------------------------------|----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| Network loss and change                          | Calendar sync rides the gateway connection (heartbeat, reconnect with backoff). After reconnect the app asks `GET /calendars/{id}/changes?since=<sync token>`; an expired token means a full resync of that calendar                                                                                                                                                                                                                                                                   |
| Offline actions                                  | Create, edit, move, delete, answer are applied locally and queued in the outbox, persisted across restarts, shown as pending/failed with retry. The event ID is client-made, so a retried create can't duplicate                                                                                                                                                                                                                                                                       |
| Concurrent edits (multi-device, several members) | Every write names the revision it is based on; the server refuses a stale one. The app fetches the current revision, merges field by field against the common base (title, time, place, description, attendees, recurrence separately) and retries; when both sides changed the same field the later save wins and the losing value is shown once ("Changed by B while you edited"). Overrides are separate objects, so editing one occurrence never conflicts with editing the series |
| Ordering and monotonic state                     | Revisions only grow; a late or replayed write is refused as stale; the sync token only advances                                                                                                                                                                                                                                                                                                                                                                                        |
| Lifecycle                                        | Mobile: edits survive process death (outbox), reminders are scheduled with the OS, not held in memory. Desktop: sleep/resume triggers a sync and reschedules timers. Web: several tabs share one store owner (e2ee.md §9.4)                                                                                                                                                                                                                                                            |
| App update                                       | Local store migration forward-only and tested; queued edits keep their payload format version                                                                                                                                                                                                                                                                                                                                                                                          |
| Hostile networks                                 | Calendar payloads are small; per-phase timeouts as everywhere. CalDAV endpoint: request size, depth and rate limits; a captive portal gives a clear error in the app                                                                                                                                                                                                                                                                                                                   |
| Long absence, key rotation                       | A device offline for weeks catches up by sync token or full resync; team calendar keys reach it like channel keys (welcome or key bag)                                                                                                                                                                                                                                                                                                                                                 |
| Server restart, deploy                           | Everything is in Postgres; the CalDAV endpoint is stateless; wake-ups for web reminders persist like push retries                                                                                                                                                                                                                                                                                                                                                                      |
| Dependencies down                                | Postgres or push unavailable: requests fail with clear errors, the app keeps the edit queued; reminders on phones and desktop don't need the server at all                                                                                                                                                                                                                                                                                                                             |
| Large data                                       | The app keeps events from 13 months back to all future in its store; older ones are fetched per range when the user scrolls there. Series are stored once and expanded only for the visible range. Limits: events per calendar (`max_events_per_calendar`, default 50 000), payload size (64 KiB), attendees (as meetings), occurrences expanded per request                                                                                                                           |
| Performance                                      | Opening the calendar reads the local store only (target: first paint of the week view within the channel-switch budget, ≤ 100 ms desktop/web, ≤ 150 ms mobile); no work proportional to the calendar's size on scroll; no timers except the next reminder; no polling                                                                                                                                                                                                                  |
| Time                                             | Ordering by server revision, not client clocks; reminders use the device clock by nature (a wrong clock fires at the wrong time, as any alarm); relative labels tolerate skew                                                                                                                                                                                                                                                                                                          |
| User-visible status                              | Sync state per calendar, pending/failed edits marked on the event, failures as toasts through `feedback::report_failure`                                                                                                                                                                                                                                                                                                                                                               |

**As built (A3, the client core).** `teamcraft-core`'s `calendar_store` and `client::calendars` /
`client::calendar_writes`; where the code settles or departs from the text above:

- **Store:** three tables of the encrypted local store (calendars, opened objects, outbox). Entries
  that ended more than 13 months ago are kept as their revision floor only; a range before that
  lists the calendars again keeping what ended after its start. Series are expanded per read; no
  time index yet (a read walks the calendars' objects, fine for thousands, not for 50 000).
- **Sync:** the list and every calendar once per gateway connection, in between only what a
  `calendar_update` event or a space membership change marked stale (the upkeep's calendar round).
  A team calendar's protection is read from its members group's context at every list read and
  before every upload; no hook on members group commits is needed for that.
- **Default calendar:** made when the calendar screens first find none (`EnsureDefault`), not on
  every device's first start: an account that never opens the calendar costs nothing. Its name is
  empty on the server; the core view (`CalendarView::name`, reminders, export) shows the account's
  display name for it, and each UI its own word only while none is known. Renaming stores a name,
  which then wins. Its key ring goes up with the next key bag upload,
  at the latest before the first object is sealed.
- **Writes:** the request body sent for a base revision is kept and sent again on a retry (sealing
  is randomised, so a new seal would look like a different write). A stale base merges against the
  entry the change started from; fields both sides changed keep this device's value and leave a
  notice with the other side's version. After a protection switch the switching device writes the
  whole history again in the new form.
- **Marks, never silent drops:** objects are shown verified, unsigned (plaintext), author no longer
  verifiable, or suspicious; only what the crypto crate refuses (rollback, a removed device's late
  write, an unlisted device) is dropped. Objects whose keys haven't arrived wait parked.
- **Not built yet:** the signed team calendar anchor (needs a signed record type in
  `teamcraft-crypto`), sealed names of personal calendars (plain for now), re-founding a members
  group nobody founded, and "Tell me about new and changed events".

## 12. Decisions for the product owner

| ID  | Decision                                                                            | Recommendation                                                                                                       |
|-----|-------------------------------------------------------------------------------------|----------------------------------------------------------------------------------------------------------------------|
| D1  | Build into TeamCraft or rework CalCraft (§3)                                        | TeamCraft core, reusing CalCraft crates as libraries                                                                 |
| D2  | Encryption and CalDAV model (§5)                                                    | C: encrypted by default, CalDAV per calendar makes it server-readable; D (gateway node) later                        |
| D3  | Instance default for CalDAV (`calendar_caldav`)                                     | `allowed`, so team calendars can be connected without an extra step by the owner; switch per calendar stays explicit |
| D4  | Meetings with only internal invitees: server-readable as today, or E2EE invitations | As today for now; E2EE invitations as a later issue                                                                  |
| D5  | Read-only subscribe links with a secret in the URL                                  | Off by default, admin may allow                                                                                      |
| D6  | Who edits an event in a team calendar                                               | Every member (requirement), with a per-calendar option "creator and admins only" (§4.2b, built)                      |
| D7  | Free/busy published to the server (§6.3)                                            | On by default (it powers "in a meeting" and "Find a time"); users exclude calendars and events                       |
| D8  | Remove the CalCraft mirror without a transition (§6.4)                              | Yes; alpha, few users                                                                                                |
| D9  | Meeting in a team calendar: preselect "Everyone in the space" as invitees (§6.2)    | Yes, removable; no per-member invitation push for space-wide meetings                                                |
| D10 | Tasks (`VTODO`) in the first calendar milestone (§4.3)                              | Yes, as their own issue after events; subtasks and "task from message" later                                         |

## 13. Milestone and issues

Milestone **Calendar**. Order is the dependency order; #2546–#2548 can run in parallel after #2545, the client
issues after #2547.

| Issue | Title                                                                                                                                                                                                                                                        | Depends on                                             |
|-------|--------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|--------------------------------------------------------|
| #2544 | Calendar design review: settle D1–D10, finalise this document, crypto review of §5.2                                                                                                                                                                         | –                                                      |
| #2545 | Wire and storage: proto types (`CalendarId`, kinds, protection, payloads, sync API), DB tables and migrations, REST endpoints, `calendar_update` gateway event, limits, permission checks (guests refused)                                                   | #2544                                                  |
| #2546 | Crypto and groups: personal calendar keys in the key bag; team calendar as an anchored `calendar` conversation of the space's non-guest members; event sealing and signing; leaver and guest removal                                                         | #2545                                                  |
| #2547 | Core: event model and iCalendar mapping (evaluate `calcraft-ical`), recurrence and time zones, local store, sync by token, outbox, revision merge, day-layout algorithm, UniFFI exports                                                                      | #2545                                                  |
| #2548 | Core: reminder planning for shells; server-held web wake-ups (opt-in)                                                                                                                                                                                        | #2547                                                  |
| #2549 | Desktop/web: Calendar entry in the rail, area with header (Today, range, views, Meet now, New meeting / New event), agenda, day, work week, week, month, quick create, event editor with recurrence and time zones, calendar list, lazy chunk, accessibility | #2547                                                  |
| #2550 | Android: calendar screens, editor, reminders via `AlarmManager`                                                                                                                                                                                              | #2547, #2548                                           |
| #2551 | iOS: calendar screens, editor, reminders via `UNUserNotificationCenter` (device test by the Mac/iOS owner)                                                                                                                                                   | #2547, #2548                                           |
| #2552 | Meetings as events: one editor, invitees by people search and "Everyone in Space A" (`Invitee::SpaceMembers`), meetings in personal calendars, RSVP in the calendar, occurrence overrides for series; remove the CalCraft mirror and dev stack service       | #2547, #2549                                           |
| #2553 | Free/busy: busy records, server-side expansion, "in a meeting" from them, "Find a time" in the editor, policy                                                                                                                                                | #2547, #2552                                           |
| #2554 | CalDAV: `/dav/` for server-readable calendars, discovery, sync-collection, app passwords with scopes, protection switch with signed statement, fuzz targets                                                                                                  | #2546, #2547                                           |
| #2555 | Admin and compliance: console for team calendars, policies, CalDAV tokens, audit log, export `.ics`, retention, vault membership, leaver sequence                                                                                                            | #2546, #2554                                           |
| #2556 | Tasks: `VTODO` in the model and mapping, Tasks list and check-off on all clients, assignment in team calendars with notification, CalDAV `VTODO`                                                                                                             | #2547, #2549, #2550, #2551                             |
| #2557 | User and admin guide pages; acceptance tests across devices                                                                                                                                                                                                  | #2549, #2550, #2551, #2552, #2553, #2554, #2555, #2556 |

Later (milestone after Calendar): import of `.ics` files and from another CalDAV server (CalCraft's
`migrate` code), read-only `webcal` subscriptions to external calendars, the phones' system calendars
(Android `CalendarContract` sync adapter, iOS EventKit), a loopback CalDAV bridge in the desktop app
for encrypted calendars, the trusted CalDAV gateway node (option D), E2EE invitations between members
(D4), IMAP fetching of iMIP replies, room and resource calendars, delegation, subtasks, tasks from chat messages.
