# Meetings

Server side of PLAN.md §9 and ARCHITECTURE.md §6.4: scheduled and instant meetings with their own
chat, events in the apps' calendars (docs/calendar.md §6), iMIP invitations, RSVP handling, and guests without an account who wait in a
lobby. Media (the call itself) is the existing call stack; a meeting's chat conversation is the
conversation the call belongs to.

## What is visible to the server

Title, time, description and the invitee list are **not** end-to-end encrypted: they are in the
invitation e-mails anyway, and the apps mark meeting events "not end-to-end encrypted" in their
calendars (docs/calendar.md §5.3). The meeting **chat and media are encrypted** like any
other conversation (e2ee.md). Guests get an ephemeral device and show up as "Guest (unverified)".
The server creates the chat without an encryption group; the organizer's app sets it up with the
users the organizer invited, and a host's "admit" lets an admitted person in (e2ee.md §4.6,
"Meeting chats"). A meeting from before that change gets its group the first time its organizer
opens or joins it; people invited later are added by the organizer's app when the organizer saves
the change, and people taken off the list are removed from the group. The organizer signs the
invitee list, so a host's Join adds only people the organizer invited; somebody the server lists
besides knocks at the lobby (#1726).

## Model

| Thing              | Notes                                                                                            |
|--------------------|--------------------------------------------------------------------------------------------------|
| Meeting            | `scheduled` (planned, in the calendars, mailed) or `instant` ("Meet now", shared by link)         |
| Meeting chat       | A conversation of kind `meeting` (no space). Organizer = admin, invited users = members          |
| Space of a meeting | The space it was scheduled or started in, if the organizer is a member of it (`space_id`, #954)  |
| Invitee            | A TeamCraft user or an external person identified by e-mail; carries the answer (`rsvp`)         |
| Meeting link       | `<base>/meeting/<token>#v=<fingerprint>` for everybody; lets the holder knock (see "Links")       |
| Invite (guest)     | A personal one-time join link for somebody without an account (`meeting_invites`)                |
| Shared guest link  | One link per meeting for many guests (`meeting_invites.is_shared`); revocable, ends with it      |
| Lobby              | Guests and knocking members wait until a host (organizer, co-host or chat admin) admits them     |
| Host               | The organizer, the co-hosts the organizer names (#1720) and the chat's admins (see "Hosts")      |

## Flows

1. **Schedule** (`POST /meetings`): chat and invitees are stored and every invitee with an address
   gets an iMIP e-mail (REQUEST), except those the organizer mails from their own mail program
   ("Invitations from your own mail"). The mail's iCalendar object (`URL`, `LOCATION`, description) and
   "Copy link" carry the same meeting link. The apps show the meeting in the organizer's and the
   invitees' calendars (docs/calendar.md §6.1); the server writes no calendar of its own. With "Notetaker joins the calls" (the first entry of the people to
   invite, when the signed policy has the notetaker on and lets the organizer ask it in, e2ee.md
   §8.2) the notetaker's bot account is invited like a member, so it is in the chat's group before
   any call, and the organizer's device puts a standing `join` request into the chat after setting
   it up; unticking it in the edit dialog sends a `stop` first. During a call, "Add notetaker" lets
   the organizer add it as an invitee then (one call's `join`); an invitee's "Add notetaker" moves
   the call into a room of theirs with the notetaker (step 7, e2ee.md §8.2, "In every call").
2. **Change / cancel** (`PATCH` / `DELETE /meetings/{id}`, organizer only): SEQUENCE increases,
   the event is replaced or deleted, staying invitees get an update, new ones an invitation,
   removed ones and everybody on cancellation a CANCEL. The chat of a cancelled meeting is archived
   and stays readable. Cancelling always asks first; of a repeating meeting it asks what (see
   "Repeating meetings"). The app's edit dialog (title, time, length, description, invitees, lobby,
   the repeat rule; a series stays a series) sends the whole invitee list; once the server saved it,
   the organizer's device calls `update_meeting_chat_members` with that list and the users taken off
   it, so later invitees join the chat's encryption group and removed ones leave it (a signed
   commit that rotates the key). The list comes from the organizer's request, never from the
   server's member list: users carried over from the server's list go in only where the
   organizer's signed invitee list names them (e2ee.md §4.6, "Meeting chats", "Only invited";
   #1726), and the organizer's device signs the new list into the admitters statement.
3. **Answer**: invitees answer in the app (`PUT /meetings/{id}/rsvp`) or by e-mail. The e-mail path
   is `POST /api/internal/v1/meetings/replies` with the iMIP REPLY as `text/calendar`, called by the
   inbox handler that receives the mail with the `inbox_token`. That caller vouches
   for the sender by passing the authenticated envelope sender in `X-Envelope-Sender`; the server does
   not authenticate mail itself, but accepts a reply only for exactly that address. A reply answers
   for one attendee (RFC 5546) and is short; anything else is refused.
   **Listing and reminders** (`GET /meetings`): a repeating series is stored once, with its first
   occurrence; the list expands it into one entry per occurrence in the range (same meeting ID,
   shifted start and end; without `to`, 90 days ahead). Occurrences repeat on the organizer's wall
   clock in the organizer's profile time zone (UTC without one), so "every Monday 09:00" stays at
   09:00 across a daylight-saving change; a monthly day that a month lacks takes the month's last
   day, and a wall-clock time the zone skips moves an hour on. The clients remind per occurrence.
   They read the list again when the gateway sends `meeting_update` (a meeting created, moved or
   cancelled elsewhere) and after each reconnect, not on a timer.
   **Starting** a meeting is joining its chat's call. A planned meeting's start is a notification
   at the scheduled time, not a ring (#1421): the server pushes "Meeting A starts in 5 min" (the
   user's `meeting_reminder_minutes`, default 5, `0` off) and "Meeting A has started" (`notifies_meeting_start`,
   default yes), each with Join, to every invited user who hasn't declined and to the organizer,
   whether or not anybody has started the call. No ringtone, no call screen, and the call starting
   rings nobody. A call starting early tells nobody by itself; the reminder and the start notice
   come at their time. The organizer's app labels the button of a planned meeting "Start"; "Meet
   now" is the separate meeting with nobody invited. Ringing stays for real calls and for people
   added to a running call on purpose (step 7; an organizer's "ring everyone" for an urgent start
   isn't built).

   *How it is sent* (`services::meeting_notices`, every 20 s, on every instance): the server works
   out what is due from the meetings as they are now, so a meeting that moved or was cancelled has
   nothing planned that could fire; a series is expanded per occurrence, cancelled occurrences and
   skipped holidays left out. Each notice is taken in the database first (table `meeting_notices`,
   one row per occurrence, kind and user; `INSERT ... ON CONFLICT DO NOTHING`), so a restart or a
   second instance sends none twice. The row is all that is new on the server: the title, time
   and invitees are the ones it already holds, and nobody's device or time is added. A server down
   at the time sends the start notice within 10 minutes after it, not later. A notice waiting
   for a retry is dropped when the occurrence no longer stands (`push_retries.meeting_*`).

   Pushes go to phones always (they keep no timers of their own; a phone in the background keeps
   its connection for half a minute and gets nothing over it) and to browsers without a connection.
   An open desktop or web app shows its own reminders (notifications.md, "Meeting reminders").
   The wake-up names the chat, the meeting and the occurrence's start, and the device takes the
   title from the chat it has, or fetches it, as for every notification: no meeting text is added
   to a push (e2ee.md §7). Mutes and do-not-disturb apply as to a ring; a user already in the
   meeting's call isn't told again. iOS and Android show it through the meetings channel with Join
   (a tap opens the chat); the web service worker uses the same tag as the page's reminder, so
   the start replaces the reminder. External invitees get the invitation mail only; they have no
   account to notify. A desktop app that isn't running can't be told (it has no push), nor can a
   phone without a push registration.

   *Dismissing a notice* on one phone takes it down on the user's others (#1473): Join, or swiping
   it away where the platform says so, makes the phone report the occurrence
   (`POST /meetings/{id}/notices/dismiss`, `{"starts_at": <occurrence start>}`), and the server sends
   a silent `dismiss` wake-up naming the meeting and the occurrence to the user's phones
   (notifications.md, "Meeting notices"). The report can name only an occurrence a notice went to the
   caller for (the `meeting_notices` row; anything else is 404, so nobody learns about a meeting
   they weren't told of), clears only the caller's own rows (`dismissed_at`), and is idempotent: of
   several reports, also from two devices at once, exactly one sends the withdrawal. A notice that
   comes later (the start after the reminder) is a row of its own and shows. Queued retries of the
   occurrence's notices on the user's devices are dropped with it.
4. **Guests** open the meeting link `<base>/meeting/<token>#v=<fingerprint>` (see "Links"). The
   web client sends the token from the path to `POST /meetings/join` (no authentication) together
   with a display name and receives a guest session token valid until the meeting's end plus
   `guest_grace_secs`. The guest then exists as an ordinary guest user, is put into the lobby,
   and the hosts get a `lobby_join` event; once the guest's page set up its device it says so
   (`PUT .../lobby/me/device`) and the hosts get `lobby_join` again. `POST .../lobby/{user}/admit`
   makes the guest a member of the meeting chat (`membership_add` to the members,
   `lobby_decision` to the guest); `deny` turns them away and ends their session. A guest reads
   and speaks only once a device of the organizer, or of an admitter the organizer signed (step
   9), added theirs to the chat's encryption group (see "Guests in the browser"): on a host's
   "admit" (a member only by the owners' signed roster, anybody else with the key their page
   reported and until the end the organizer signed, never the server's user kind or a longer end
   from the server; e2ee.md §4.6, "Who is a guest, and until when", #1873), or by itself when the organizer chose "no lobby" and the guest came with the meeting's
   token (the server's `has_lobby` doesn't decide it; whoever's device let them in is told each
   time, with "Remove"). Each guest of the link
   gets a one-time invite of their own (as for the shared guest link, step 5). Personal one-time links (`#invite=<token>`, a host's "One-time
   link", and the links mailed to external invitees before #987) still work; their guests always
   wait for a host's click.
   Hosts see who waits on the meeting's card and, while in the meeting's call, on the call screen.
   The meeting list (`GET /meetings`) marks each meeting whose lobby the caller hosts with
   `can_host_lobby: true` (the rule of the lobby's `is_host`: organizer, co-host or chat admin, in
   the meeting chat, meeting scheduled; #1305), so the devices of a host who isn't the organizer ask
   for its lobby and show it on the card outside the call too. With an older server, which sends
   no flag, such a host sees it on the call screen only, while in the call. A knock (`lobby_join`)
   reloads the lobby at once, without polling.
5. **Shared guest link** (`PUT /meetings/{id}/shared-guest-link`, hosts only): since #987 this is
   the meeting link itself. Every guest who uses it gets a one-time invite of their own
   (`shared_invite_id` names the link), so the rest is step 4. The link lets at most
   `max_shared_link_guests` guests (default 50) **in**: a place counts once its guest is admitted
   and is free again when the guest is turned away, leaves or their access ends. At most as many
   may wait at once, each for 15 minutes (the lobby timeout), so a leaked link fills the lobby
   for a while, not the meeting. The link ends with the meeting (its end plus
   `guest_grace_secs`, or its cancellation). A guest who reloads the page keeps their place, their
   ephemeral device and, once admitted, the meeting (below, "Guests in the browser"). **Making the link anew** (`POST /meetings/{id}/link`, hosts: organizer, co-hosts and chat admins;
   `DELETE .../shared-guest-link` does the same for older apps) does in one transaction: a new
   token (the old link opens nothing any more, `404`), every shared and unredeemed personal link
   of the meeting revoked, and guests still waiting no longer counted as "came with the link"
   (they wait for a click). A join that raced the change is checked against the token again and
   waits for a click too. Guests already admitted stay. Every invitee with an address gets an
   updated invitation with the new link. Anyone with the link can knock, so a link that got around
   can fill the lobby until the organizer makes it anew.
6. **Knocking**: a member who opens the meeting link without being in the meeting chat asks to be
   let in and waits in the lobby (`POST /meetings/link/{token}/knock` with the token, which answers
   the meeting and the lobby state; `POST /meetings/{id}/lobby/me` for an old link with the ID);
   the hosts get `lobby_join` (once per knock: knocking again while waiting is no news) and admit or
   deny as for guests. Members in the chat are answered `admitted` right away; a member admitted
   before who has left the chat waits again. A member with an old ID link always waits for a host,
   also without `has_lobby`: meeting IDs are not secret. With the token in a meeting without a
   lobby, the organizer's device (or an admitter's in the call, step 9) admits the member by
   itself, as for guests. For meetings that are
   over or cancelled, outsiders get the same 404 as for a meeting or token that doesn't exist, so
   knocking doesn't tell them which IDs are meetings; members of the chat get 409. Denying a member
   only refuses them (the decision is final for that meeting); their account stays. The server
   sends `lobby_decision` to the knocking member too; the web client doesn't act on it yet and asks
   `GET .../lobby/me` every few seconds while it waits and the page is visible.
7. **A call becomes a meeting**: a DM never takes more people, so "Add people" in a DM or group DM
   call moves the call into a new meeting room instead. The adding user's app starts an instant
   meeting with the people in the call and the added ones as invitees (`POST /meetings/instant` with
   `invitees`; no calendar entry, no e-mail), founds the meeting chat's encryption group with exactly
   those users (e2ee.md §4.6, "Meeting chats"), and only then calls
   `POST /conversations/{dm}/call/move` with the meeting chat and the added people. The server checks
   that the caller is in the DM's call and organizes the meeting, refuses a second move of the same
   call into another room (409: two people adding at once don't split the call), tells the DM's
   members (`call_move`), and rings the added people in the meeting chat: when its call starts, or
   at once if it runs. Only one of them answering, or the ring timeout, ends that ringing; the people
   moving over don't. The adding app then announces the move in the DM's encryption group (an
   encrypted `call_moved` event with the room, the added people and the DM call's ID). The history
   shows it as a line ("Alice moved the call into 'Call with notetaker'") which, for whoever is in
   the room, opens it: there the summary lands (issue #1290).
   `call_move` alone moves nobody: once the announcement is in, every device in the DM's call checks
   it (announced by a member of the DM's group, the room's group holds nobody but the DM's members
   and the named people, and the announcement is for the call this device is in now) and joins the
   room's call by itself with its microphone and camera as they were, so the whole call moves
   together without anybody tapping. While it follows, the call screen says "X moved the call into
   a meeting room and added Y" (for the notetaker: where the audio goes); a follow that fails stays
   in the DM's call and keeps a button to try again. A followed announcement is forgotten, so it
   never moves the device again, and the end of the call clears the announcements made for it (also
   those a failed follow left behind) and the device's note of the call's ID. The DM keeps its members and history, and the added people never
   see it. If the server refuses the move (409), the adding app cancels the room it just made.
   Web, desktop, iOS and Android all do this. "Add notetaker" in a DM or group DM call is such a
   move with the notetaker as the added one: it isn't rung but asked in with a request in the
   room, and the others' banner says where the audio goes (e2ee.md §8.2, "In every call"). So is
   "Add notetaker" in a channel call of a user who doesn't manage the channel's members and in the
   call of a meeting the user doesn't organize: for it the server moves the call of any
   conversation (the room must be another one), and the conversation, like the DM, doesn't
   change.

   **Latecomers** (issue #1321). Whoever starts or joins the conversation's call after it moved
   (everybody followed, so the DM's call ended and theirs would be a new one) is pointed at the
   room before joining: the pre-join screen (desktop, web), dialog (Android) and notice (iOS) say
   "The call moved into 'Room', which is running now" with a button to open the room. The rule
   (`teamcraft_client_api::notetaker::moved_call_hint`): the newest `call_moved` announced in the
   conversation (a member of its encryption group sent it; the core reads the room, not the
   server), the user is a member of that room (the core names no other, so nobody is pointed at a
   room they can't open), the room's call has other people in it now (the server roster), and the
   announcement is at most 3 hours old. The hint only opens the room; it joins nothing. The
   announcement's call ID plays no part: after the move the old call is gone.

   | Condition                   | What happens                                                                                                                                                                                                                 |
   |-----------------------------|------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
   | The added person declines   | Their ring stops on that device; the others go on in the meeting room. A missed call is noted only if nobody answered at all.                                                                                                |
   | Network loss while adding   | Nothing changes before the meeting room's group is set up and the move is accepted: the DM call goes on, the dialog shows the failure and retries with the same idempotency key (the same meeting room, nobody added twice). |
   | Network loss while moving   | A device that misses `call_move` (resume window gone) stays in the DM's call, alone once the others moved; the meeting room is in its list and its call can be joined from there.                                            |
   | A participant's old client  | It ignores `call_move` and stays in the DM's call; it is a member of the meeting room (and in its group) and joins its call from there.                                                                                      |
   | A forged or redirected move | The server's `call_move` without a matching announcement shows nothing; a room holding somebody the announcement didn't name is refused.                                                                                     |
   | Two people add at once      | The second move into another room gets 409; that user's app says so and both follow the first room.                                                                                                                          |
   | Server restart mid-move     | Calls and rings live in memory: the ring of the added people is lost, they find the running call in the meeting room.                                                                                                        |
8. **Adding people in a meeting's call** (#1141): only the organizer changes who is invited, so
   "Add people" in a meeting's call invites the picked people to the meeting when the organizer
   presses it (the edit path of the meeting dialog: the invitee list as a whole, then the chat's
   encryption group from that list, e2ee.md §4.6). They get the meeting's update (and its mail),
   its chat, and join the running call from Meetings; nothing rings them yet. Anybody else in the
   call gets the meeting's link to hand out instead: a member who opens it knocks and waits for the
   organizer (see 6).
9. **Admitters** (#1103; design in e2ee.md §4.6, "Meeting guests"): so that a guest isn't stuck
   while the organizer is away, the organizer's device signs who else may let guests into the
   chat's encryption group: everybody with a device in the meeting chat's group as that device sees
   it whom it vouches for as a member (the owners' signed roster, or a host by the verified host
   lists; guests and anybody only the server calls a member left out, #1873; a plain member whose
   account the owners' apps haven't noted yet isn't named), with the identity keys it pinned for them, and whether they let in people
   of the link by themselves (the organizer's "no lobby"). It publishes the statement with
   `PUT /conversations/{id}/meeting-admitters` (the meeting's organizer only) when the meeting is
   scheduled or edited, and keeps it current for meetings that run or start within a day (every
   ten minutes at most per meeting, and only if the list changed or ends too soon). The server
   keeps the newest per meeting (a higher sequence only, `409` otherwise) and checks its shape;
   members of the chat and admitted guests read it (`GET /conversations/{id}/meeting-admitters`).
   - **Lobby on:** a host's "admit" (organizer or chat admin) lets the guest's device in from that
     host's device if the organizer named the host.
   - **Lobby off:** a member's app in the meeting's call reads the lobby too (`GET .../lobby`
     answers members of a meeting without a lobby with those who came with the link,
     `is_host: false`; the server sends them `lobby_join` as well) and, if the organizer's signed
     list names this user and says "no lobby", admits them by itself like the organizer's
     (`POST .../lobby/{user}/admit` is allowed to them for people of the link; turning people away
     stays with the hosts).
10. **Co-hosts and handing the meeting over** (#1720; see "Hosts").

## Hosts

A meeting has one **organizer** and any number of **co-hosts** the organizer names; the meeting
chat's admins host too (as before). The organizer picks co-hosts among the invited people in the
schedule and edit dialogs ("Co-hosts", under the people invited) and in the call's host controls
(each participant: "Make co-host", "Remove as co-host", "Hand over host role"); the call's tiles
and the host controls' list label the organizer "Host" and co-hosts "Co-host", and the meeting
card shows "Co-host" to a co-host.

| What                                                                 | Organizer | Co-host | Chat admin | Member              | Guest |
|----------------------------------------------------------------------|-----------|---------|------------|---------------------|-------|
| Admit and deny in the lobby (members and guests)                     | yes       | yes     | yes        | link arrivals only¹ | no    |
| One-time guest links, the shared guest link, a new link              | yes       | yes     | yes        | no                  | no    |
| Host controls in the call (mute all, remove, lock, end for everyone) | yes       | yes     | yes        | no                  | no    |
| Change and cancel the meeting, restore, take it off the lists        | yes       | no      | no         | no                  | no    |
| Name co-hosts, hand the meeting over (`PUT .../meeting-hosts`)       | yes       | no      | no         | no                  | no    |
| Publish the admitters (`PUT .../meeting-admitters`)                  | yes       | no      | no         | no                  | no    |

¹ Without a lobby, as the organizer's signed admitters say (step 9). Hosts can't be removed from
the call by the host controls.

**Ending for everyone** (`POST /meetings/{id}/controls` with `end`, #1931) ends the meeting, not
only its call, and works whether or not a call runs and whether or not the host is in it: a
meeting that doesn't repeat is marked `ended`, the invited users get `meeting_update`, a running
call is stopped on the SFU (a call the SFU no longer knows is fine), and then every guest a host
let in leaves at once, also of a series' occurrence (after the stop, so their pages say the
meeting ended; "Guests in the browser", step 5). Muting, locking
and removing act on the call and answer `call_not_found` without one; the apps only offer them
while a call runs. Every refusal reaches the user worded by its `error_code`.

The apps offer it where people look for it (#1930): beside the call's hang-up for the meeting's
hosts (organizer and co-hosts). Desktop and web split the red button: the main part leaves, its
arrow opens a menu with "Leave" and "End for everyone…"; Android's hang-up opens that menu for
hosts, iOS's on a long press (a tap leaves). Everybody else's hang-up only leaves. "End for
everyone…" asks first and says what happens; the tray's entry asks the same question. All of them
run the one action above; the organizer's handover question (#1720) still comes with "Leave".

A "Meet now" meeting stays open for eight hours at most (its `ends_at`): long enough for a working
day, short enough that a forgotten one doesn't keep its guest link working for days. It doesn't
end when its call empties, because people drop out and come back (a lost connection, a moved
call); a host ends it with "End for everyone". The apps show it as "since 23:18", not with its
eight-hour window.

**Signed, not the server's word.** Who hosts is a list the organizer's identity key signs
(e2ee.md §4.6, "Meeting hosts"): the co-hosts with their identity keys, and the organizer from then
on. The organizer's device signs it and publishes it with `PUT /conversations/{id}/meeting-hosts`
(the organizer only; a sequence not above the stored one gets `409`); the server checks its shape,
that it is signed as the caller and that everybody it names is a person (no guest, no bot, not
deactivated) in the meeting chat, keeps it and reads from it who the co-hosts are
(`meeting_co_hosts`, shown as `co_host_user_ids` in the meeting). `GET .../meeting-hosts` serves
every handover and the newest list to the chat's members and admitted guests, who check them: so a
co-host's device lets guests into the encryption while the organizer is away, and the guest accepts
its welcome without trusting the server. Taking somebody off the invitees takes them off the
co-hosts on the server; the organizer's next list leaves them out.

**Handover.** "Hand over host role" signs a list naming the new organizer (a person in the meeting
chat) and keeps the former organizer as a co-host. The server makes them the meeting's organizer
(and the chat's admin, the former one a member and an invitee who accepted), raises the iCalendar
`SEQUENCE` and sends the invitees the update with the new `ORGANIZER` (a mailer that is down
doesn't undo the handover).
From then on the new organizer changes, cancels and names hosts. A series is handed over as a
whole: hosts belong to the meeting, not to one occurrence. Links made before keep working until
they expire or are made anew: they carry the former organizer's fingerprint, and guests follow the
signed handover from it; links copied afterwards carry the new organizer's. The new organizer's
device signs the hosts again with its own key as soon as it sees the handover (and with the
admitters' upkeep), so guests of new links find the co-hosts too. A meeting can be handed over at
most 32 times (the chain a guest reads stays short).

**When the organizer leaves.** Leaving the call of a meeting with people in its lobby and nobody
else to let them in (no co-host) asks first: "Hand over to …" (up to five people of the call, no
guests) signs the handover and leaves, "Leave anyway" leaves. The desktop tray's "Leave call"
brings the call up with the same question. Leaving from the system's call UI (CallKit, Android's
call notification, Telecom, the car) can't ask: the app leaves, then posts a local notification
"People are still waiting in the lobby of …" under the same conditions (the organizer, people
waiting, no co-host, a member still in the call; `lobby_left_waiting` in the FFI). Its "Hand over"
opens the app on the choice of whom to hand it to, read afresh; nobody left to choose or nobody
waiting any more says so instead.

**In the apps.** Android and iOS label the tiles of a meeting's call "Host" and "Co-host"; its
organizer gets "Hosts" in the call's controls (each other member in the call: "Make co-host",
"Remove as co-host", "Hand over host role") and the same question when leaving, the lobby count
read from `GET /meetings/{id}/lobby`. The apps' schedule form names co-hosts too (#1905), as
desktop's dialog does.

**Scheduling in the apps** (#1841). Android and iOS schedule, change and cancel meetings and start
one with "Meet now" through the core (teamcraft-ffi `schedule_meeting`, `save_meeting_edit`,
`cancel_meeting`, `start_meeting_now`; the decisions in `teamcraft_client_api::meeting_edits`,
shared with desktop and web). The form has what desktop's dialog has (#1905): title, description,
start, length, invited members and e-mail addresses, co-hosts, "Notetaker joins the calls", the
repeat rule (daily, weekly or monthly, every N, on which days, ending after a count or on a date,
skipping public holidays) and the lobby. One validation decides for all of them:
`MeetingDraft` in `meeting_edits`, which desktop's `ScheduleForm` fills from its text inputs and
the apps through `MeetingForm`. A series' days of the week are the user's local days: the form
carries the user's UTC offset at the start, set by the app. A series stays a series when edited
(its cancel asks which meetings). After the server saved it, the core
sets up or updates the chat's group exactly as desktop does (the invitees by source, #1726;
founded anchored, #1747), notes the lobby and signs the admitters. The organizer's Join founds the
group of a meeting from before 1.0.3 first (`prepare_meeting_join`). The apps read their meeting
list through `meeting_upkeep`, which also keeps the admitters of the organizer's meetings that run
or start within a day current and finishes edits whose removal is still owed (kept in the store
before the save, as desktop keeps them in local storage). The chat's setup after a create is
noted in the store before it is queued (#2258, `note_meeting_setup_owed`, desktop too) and cleared
once it ran: an app killed between the server's answer and the queue's run finishes it on the next
sync instead of leaving the chat without a group until the organizer joins its call. The co-hosts as ticked are signed after
the save (`ChangeMeetingHosts`, #1720); a ticked notetaker is asked into every call after the
chat's setup, an unticked one is stopped before the edit takes it out of the group.

After scheduling, the apps show "Your meeting is ready" with the link to copy or share, and a
row's menu has "Copy link" (#1905). The link is made by the core (`meeting_link`: the organizer's
key fingerprint as this device pinned it, `teamcraft_client_api::meeting_links::with_verifier`,
which desktop uses too); without it nothing is handed out. A space's meetings tab schedules into
that space. The organizer restores a cancelled meeting or occurrence ("Meet anyway" for a skipped
holiday) and removes a cancelled meeting from the lists; the Past view lists the meetings of the
last 30 days that ended. Which row offers what, and what the Past view lists, is
`teamcraft_client_api::meeting_rows`, shared with desktop.

**Guests from the apps** (#1905). "Invite guests" in a row's menu, for the organizer and the
co-hosts, makes a personal one-time link (`meeting_guest_link`: `POST /meetings/{id}/guest-links`
with the organizer's fingerprint as this device pinned it, never the server's; pinned before the
link is made, so the server holds no link the device can't hand out), shows the organizer's code a
guest's page shows (`meeting_organizer_code`), and for the organizer only "Make a new link"
(`renew_meeting_link`, after a confirmation: the current link stops working). The one-time link
is copied as a secret (Android's sensitive clip cleared later, iOS a local-only pasteboard item
that expires). On the meeting list, a live meeting the user hosts shows who waits in its lobby,
with the call's "Admit" and "Deny": the apps read the list and these lobbies in one call
(`meetings_with_lobbies`, one `GET /meetings` and a lobby read per live hosted meeting), again on
every knock (`lobby_join` changes the meetings). Which rows offer it is `MeetingActions`
(`can_invite_guests`, `can_renew_link`), which desktop's row menu uses too.

**The lobby in the apps** (#1859). The organizer and the co-hosts (and a chat admin the server
lets host it) see "Lobby" in the controls of the meeting's call with a count of who waits; nobody
else sees it, and the server refuses everybody else's `GET /meetings/{id}/lobby`. Each row is a
waiting person with "Admit" and "Deny"; a guest's row shows the code of their key to compare with
the guest's screen, and "Admit" waits until that code is shown (the guest's page set up its device
and this device pinned its key). Desktop, web and the apps share this rule
(`LobbyAdmission::can_admit`), and the core checks it again before it admits. The core does the
admitting (`decide_lobby_entry` in the FFI, `Client::let_in_from_lobby`), as desktop and web do: it
reads the entry afresh (somebody another host decided on is no error), tells the server, then lets
the person's devices into the chat's encryption on this device's own decision, a guest only with
the key their page reported and only from a device the organizer's signed host list or admitters
name (e2ee.md §4.6). A server that lists a phone user as a host without the organizer's signature
gets no guest in through them: the add fails and the app says so. A knock reaches a host in the
call as `lobby_join` (the call listener's `on_lobby_knock`), which reads the lobby again.
Whether a row is a member or a guest is the owners' signed roster's word, not the server's user
kind (#1873): a member the roster doesn't vouch for yet and who reported no key gets "Not
confirmed as a member yet. Invite them to the meeting instead." and no "Admit"
(`LobbyPersonStatus::UnconfirmedMember`); a guest the server calls a member is a guest row.

**Letting people of the link in from the apps** (#2258). The phones do what desktop does on top
of the lobby: while the app runs, the core's meeting watch (`meeting_watch` in the FFI) reads the
meeting list once per foreground, whenever the user's meetings change (`meetings_revision`: a
`meeting_update`, a knock, or a newly verified admitters list that lets this device admit) and after
joining a call. Each run is the organizer's upkeep (`meeting_upkeep`; a meeting handed to the user
since the last list gets its hosts and admitters signed with the user's key right away, whenever it
starts), then the lobbies of the meetings this device may let people of the link into: the ones the
user organizes, where the organizer chose "no lobby" on this device (`is_open_by_own_record`), and
the one whose call the device is in, where the organizer's signed admitters name the user with "no
lobby" (`admits_link_arrivals`, read again on each run). Who is let in is the core's one rule, which
desktop uses too (`teamcraft_core::meeting_lobby::admits_by_itself`): somebody who came with the
meeting's token, with a device whose key they reported, a member only by the signed roster; the
admission is a host's "Admit" (`Client::let_in_from_lobby`). Each admission is said with "Remove" (a
notification on the phones, so it shows in the call screen too; on the lock screen, and where the
workspace policy allows no names, only "somebody joined"), which takes the person out of the chat and its group. The app tells the server once per
start that it admits by itself (`PUT /meetings/admitter`), so guests of a phone-only organizer
aren't told the organizer's app needs an update. The meeting screens read their list on the same
revision, not on every change of the store. Join on a meeting's notice runs `prepare_meeting_join`
first, as Join on the list does (waited for five seconds at most).

A knock while the app isn't running reaches nobody's phone: no push wakes it for a knock. The
guest waits in the lobby until a host's app runs (the next foreground reads the lobbies at once) or
a host admits them from another device.

**Who is a guest in the meeting chat** (#1926; e2ee.md §4.6, "Who is a guest, and until when").
The same rule holds for every decision an app makes in a meeting chat, not only in the lobby: a
member is somebody the owners' signed roster vouches for, or the organizer or a co-host by the
verified host lists; an admitter the organizer signed lets people in besides; everybody else is a
guest, whatever the server calls them. So the chat's member list and messages show "Guest" for
them, the organizer can't make them a co-host or hand them the meeting (the co-host picker and
the leave prompt don't offer them), and every member's device refuses their changes to anybody
else's membership. A plain member whose account the owners' apps haven't noted yet is one of
them until it is noted; invite them like anybody else.

**Telling people.** Every change sends `meeting_update` to the organizer, the invitees and the
co-hosts before and after; a handover also `conversation_update` to the chat's members, whose
devices then read who organizes the chat. An app that sees its user became a co-host or the
organizer says so ("You are now a co-host of …"). A push tells the same to whoever was newly
named a co-host or handed the meeting (never the one who made the change), so phones and closed
browsers learn it with the app closed: `meeting_co_host` or `meeting_handover`, naming the meeting
chat and the meeting, no text; the device names it from the chat as for a reminder. It goes like a
meeting's notice (a mute or DND without an override keeps it back, an open desktop or web app gets
no push and says it itself, nobody in the meeting's call is pushed). Every change is an
audit entry (`meeting_hosts`, `meeting_handover`, with the co-hosts added and removed).

| Condition                                       | What happens                                                                                                    |
|-------------------------------------------------|-----------------------------------------------------------------------------------------------------------------|
| Two organizer devices change the hosts at once  | The second gets `409`; the UI shows the failure and the list reloads with the first change                      |
| The organizer's app is offline when it is asked | The change fails and the host controls say so; nothing changes on the server, the organizer tries again         |
| Network loss during a handover                  | The server took it or not as a whole (one transaction); a lost answer shows the result after the next reload    |
| A co-host without a device or identity key yet  | The organizer's device can't sign their key: the change fails with "unknown identity" and nothing is sent       |
| An app from before #1720                        | Ignores `co_host_user_ids`; a co-host on it decides in the lobby, its device lets guests in as an admitter only |
| The server serves an older or a forged list     | Devices that saw a newer one refuse it; a forged one (another key) is passed over (e2ee.md §4.6)                |

## Repeating meetings

A series repeats every N days, weeks or months (`RRULE` `FREQ`, `INTERVAL`), daily and weekly
series optionally only on chosen days of the week (`BYDAY`, the organizer's days: "Monday to
Friday"), and ends never, after a number of meetings (`COUNT`) or on a date (`UNTIL`, the end of
that day in the organizer's time zone; not both). The first meeting is the stored start, also on a
day the rule doesn't name (RFC 5545); the app asks for its day to be one of the chosen ones. The
mailed iCalendar object has the rule next to a UTC `DTSTART`, so its `BYDAY` days move with the start when the
organizer's day and the UTC day differ (a meeting at 00:30 in Berlin).

Cancelling a meeting of a series asks what to cancel (`DELETE /meetings/{id}?scope=…&occurrence=…`,
`occurrence` the start as listed):

| Scope        | What happens                                                                                                                                     |
|--------------|--------------------------------------------------------------------------------------------------------------------------------------------------|
| `occurrence` | That meeting is listed as cancelled (`is_occurrence_cancelled`), later mails have it as `EXDATE`, invitees get a CANCEL with its `RECURRENCE-ID` |
| `following`  | The series ends before it (`UNTIL`, `COUNT` dropped), invitees get the changed series; from the first meeting on it is the whole series          |
| `series`     | The default, and the only scope of a meeting that doesn't repeat: the whole meeting is cancelled as before                                       |

**Moving one meeting** of a series (an occurrence override, docs/calendar.md §6.5):
`PUT /meetings/{id}/occurrences/{start}` with the new `starts_at` and `ends_at`, `start` the
occurrence's start in the series. The list shows it at its new time with `occurrence_of` (its
start in the series, which names it for cancelling, restoring and moving it again); reminders and
the start notice come at the new time; invitees get a REQUEST with its `RECURRENCE-ID`. Restoring
the occurrence puts it back at its time in the series.

`POST /meetings/{id}/restore` takes a cancellation back: with `occurrence` that one meeting (the
`EXDATE` goes, invitees get the series again), without it the cancelled meeting (scheduled again,
update mails, chat no longer archived) while it is not over. A cancelled series
is listed once, marked, at the meeting that was next when it was cancelled, then it is gone; the
organizer can restore it there or take it off everybody's lists at once (`POST
/meetings/{id}/hide`). At most 1000 meetings of a series are cancelled one by one; beyond that the
rule ends it. Ending the call of a series for everyone (host controls) ends that call, not the
series.

### Holidays

"Skip public holidays" in the repeat section (`recurrence.skips_holidays`, stored in
`meetings.skips_holidays`) leaves out the meetings of a series that start on a public holiday, on
the organizer's wall clock (#1053). The holidays come from a `HolidaySource`
(`crates/teamcraft-server/src/holidays`), set by admins in the console (admin.md §6.3):

- **The bundled table**, picked by `holidays.region`: `DE` for Germany's nationwide holidays and
  `DE-BY` and the other federal states for theirs; `AT` for Austria (its holidays are federal law;
  the state patron days only schools and the public service keep are left out); `CH` for
  Switzerland's federal holidays and `CH-ZH` and the other cantons for theirs (without the
  cantons' optional and half days). Movable feasts are computed from Easter, so the table needs no
  network and no yearly update. Holidays only parts of a region keep are left out.
- **An iCalendar feed** (#1426), `holidays.feed_url` (https), instead of the region or on top of
  it: its all-day `VEVENT`s are holidays (`DTSTART;VALUE=DATE`, several days with `DTEND` or
  `DURATION` up to 31 days, a yearly `RRULE` with `COUNT`, `UNTIL`, `INTERVAL`, `BYMONTH`,
  `BYMONTHDAY` or one ordinal `BYDAY`, without `EXDATE`s); timed and cancelled events are not.
  Another `RRULE` keeps only the event's own date. A background task fetches it every
  `holidays.feed_refresh_secs` (a day) and right after the settings change, and keeps the last
  good copy in memory and in `server_settings` (`holidays.feed_copy`: five years back to ten
  ahead, at most 5000 dates), which is what the source answers from: a feed that is down never
  holds up listing or ringing. Fetching: https only, no proxy, the address checked for the URL,
  every redirect (at most three) and every connection, so neither a URL nor a name pointing into
  the server's network is reached (`crates/teamcraft-server/src/outbound.rs`, shared with Web
  Push); 10 s to connect, 20 s for the answer and between two pieces of the body, 60 s in all,
  2 MiB at most. An HTML page (a captive portal), a calendar that is cut off or broken, one
  without all-day events and one with too many are refused, and the copy before stays. After a
  failure it tries again after a minute, doubling up to the refresh interval (at most six hours),
  a quarter more or less at random; the console shows the copy and the last error under the
  setting, and the health check `holiday_feed` fails once the copy is older than
  `holidays.feed_max_age_secs` (a week) or no fetch worked since the start.

**Per organizer** (#1441): an organizer in another state or country picks a region of their own
under Settings, Account, "Public holidays" (`GET`/`PUT /api/v1/me/holiday-region`, stored in
`users.holiday_region`, one of the table's regions; absent or empty: the instance's region again).
Their series skip that region's holidays instead of the instance's; the instance's feed counts on
top of either, since it holds the company's own closing days. It is a setting of its own and not a
profile field: the profile's update replaces every field, so apps that don't know the region
would clear it, and the profile is what others see. Guests have none (403). The list asks for the
regions of all organizers of the listed series in one query and builds one source per organizer;
one series (its own page, restoring, ringing) reads its organizer's.
The Android and iOS apps (#1450) have the same row in their settings (Android: under the name,
iOS: above the status), talking to the endpoint directly rather than through the FFI like the other
`/me` settings; a pick is saved at once, the picker waits meanwhile and goes back on a failure, and
the row is off while the device is offline. The meeting list reads the meetings whenever it is
opened, so it shows the skipped occurrences without more.

Without a region (the organizer's or the instance's) or a feed copy nothing is skipped.

A skipped meeting is listed like a cancelled one (`is_occurrence_cancelled`), marked
`is_occurrence_holiday` ("Holiday"); the invitations have it as `EXDATE`
(for the series' past and the next two years), and it doesn't ring. Restoring it keeps that
meeting (`meeting_kept_holidays`, at most 1000 per series); cancelling it is refused with 409, it
is off already. Like `EXDATE`, skipped meetings count towards `COUNT`.

The apps' calendars read the listed meetings, so they follow a holiday change with the next list;
there is no calendar on the server to rewrite (the CalDAV mirror and its holiday job are gone,
docs/calendar.md §6.4).

| Condition                                | What happens                                                                                                                                           |
|------------------------------------------|--------------------------------------------------------------------------------------------------------------------------------------------------------|
| No region set, or the region changes     | Lists and ringing follow at once                                                                                                                       |
| An organizer picks another region        | Their lists and ringing follow at once                                                                                                                 |
| The feed is down, slow or not a calendar | The last good copy stays in use (also over a restart); the console and `holiday_feed` say so                                                           |
| The feed changes                         | Lists and ringing follow with the next fetch                                                                                                           |
| A holiday is also cancelled              | Listed as cancelled; restoring takes the cancellation back and keeps the meeting on the holiday                                                        |
| Old clients                              | They see a skipped meeting as cancelled and can restore it; changing the rule there turns skipping off; the region isn't part of the profile they save |

| Condition                        | What happens                                                                                                          |
|----------------------------------|-----------------------------------------------------------------------------------------------------------------------|
| Two devices cancel the same date | The second gets 409 (cancelled already); the list converges on the next `meeting_update`                              |
| The series' start moves          | Cancelled dates are kept by their old start and no longer match; the moved series has all its meetings                |
| Server restart while ringing     | Rings live in memory: the ring is lost, the meeting's call goes on and shows in the list                              |
| Old clients                      | They see a cancelled occurrence as a cancelled meeting, ignore `weekdays` and `until`, and cancel only whole meetings |

## Links

Opening one in an installed app: [app-links.md](app-links.md).

What a host copies and sends, and what each link lets the holder do:

| Link                                         | Who it is for                 | What it does                                                     |
|----------------------------------------------|-------------------------------|------------------------------------------------------------------|
| `<base>/meeting/<token>#v=<fingerprint>`     | everybody: members and guests | Opens the meeting for its members; others knock; a lobby decides |
| `<base>/meeting/<token>#invite=<jwt>&v=<fp>` | one guest without an account  | One-time; always waits for a host's click                        |
| `<base>/meeting/<id>` (and `#invite=…`)      | old links from before #987    | Still open the meeting, always through the lobby                 |

The **token** is 32 base64url characters (192 random bits, e2ee.md §4.6, "Meeting guests"); the
server resolves it to the meeting, and it is all the server needs. The **fragment** `v` is the
fingerprint of the organizer's identity key: no secret, it lets a guest's page check that the
device admitting it is the organizer's. Browsers never send the fragment to a server.
`MeetingResponse.join_url` is the full link with the fingerprint of the key the server holds; the
app copies it with the fingerprint the copying device has pinned. The invitation e-mails carry
`join_url`. The organizer makes the link anew with "New link" (old links stop
working, updated invitations go out).

The web client shows the meetings screen for `/meeting/<token>` or `/meeting/<id>` when signed in
and then opens the meeting (pre-join screen) or knocks. Signed out, the same link shows the guest
page, with "Sign in" for members, who come back to the link after signing in. The app offers "Copy
link" on every meeting that is not over and in a dialog right after scheduling or "Meet now"; hosts
copy a one-time link with one click (the link is made and copied at once).

Rate limits: `POST /meetings/join` counts against the per-address limit for requests without
credentials (`security.rate_limits.public_requests_per_minute`) and failed redemptions and unknown
tokens (401, 404) against `auth_failures_per_minute`; knocking and making links are writes of the
member (`user_writes_per_minute`). The link's guest limit bounds what one leaked link can do.

Guest sessions are HS256 tokens signed with `guest_token_secret`; every API call and gateway
connection accepts them like an access token and treats the holder as a guest. Guests can't schedule
meetings and see nothing until they are admitted.

## Invitations from your own mail

A customer books a slot on a website and the organizer confirms from their own mailbox: the
invitation should come from that mailbox too, so the customer's replies stay in the same thread.
The organizer's app writes the invitation and hands it to the user's mail program; the server mails
such an invitee nothing.

**One invitation builder** (`teamcraft_client_api::calendar::invitation`) writes every invitation,
the server's iMIP mail and the apps' alike:

- `METHOD:REQUEST` or `CANCEL`, one VEVENT with the meeting's `UID` and `SEQUENCE`, `DTSTAMP`,
  `DTSTART`/`DTEND` with `TZID` in the organizer's profile zone and a `VTIMEZONE` generated from the
  bundled zone database (the one CalDAV uses), `SUMMARY`, `LOCATION` "<Brand> meeting", `URL` and
  `X-TEAMCRAFT-MEETING-URL` with the join link, `ORGANIZER` with name and address, `ATTENDEE` with
  `ROLE=REQ-PARTICIPANT`, the answer so far and `RSVP=TRUE`, a series' `RRULE` in the organizer's
  wall clock with its left-out starts (`EXDATE`), a 15-minute `VALARM`, `CLASS`, `PRIORITY`,
  `TRANSP`, `STATUS`, and Outlook's extras (`X-MICROSOFT-CDO-BUSYSTATUS:TENTATIVE` until answered,
  `X-MICROSOFT-CDO-APPT-SEQUENCE`, `X-MICROSOFT-ISRESPONSEREQUESTED`, `X-MICROSOFT-DISALLOW-COUNTER`).
  Lines are folded at 75 octets with CRLF.
- The mail body, plain and HTML: a status line for an update or a cancellation, the title, when
  ("Friday, 4 December 2026, 03:00–03:30 (Europe/Berlin)" in the organizer's zone), the organizer,
  the description, then the meeting block between two separators: "<Brand> meeting", a
  button-style "Join meeting" link (the plain text has the link), the meeting code where a meeting
  has one (TeamCraft meetings have none), "Help" (the brand's documentation or support page, when
  it has one) and "Meeting options" (`<origin>/meeting/<id>`, which opens the meeting in the app).
  The event's `DESCRIPTION` and `X-ALT-DESC` carry the description and the meeting block. The HTML
  (`calendar::mail_html`) is a light card that sets text and background colours on every block, so
  it reads the same in light and dark mail programs; inline styles and tables only, the system font
  stack, the brand's accent for the button and links (black or white button text, whichever
  reads); everything people wrote is escaped, links are only `http(s)`, nothing is loaded from
  elsewhere, nothing tracks.
- The wording comes from the shared mail texts (`teamcraft-client-api/i18n/mail/*.ftl`, English and
  German, `calendar::mail_texts`) in the organizer's language: the organizer's app sends its
  interface language (`language` on create, `language` on update; the server stores it with the
  meeting, `meetings.mail_language`), and every mail of the meeting (invitation, update,
  cancellation) uses it. It is a language code, not content. A request without it, or with a
  language the server has no texts for, gives English; an update without it keeps the stored one.
  An admin's own `mail_texts`
  (fields changed from their defaults) win: their subject, and their body as the opening text.

**The server's mail** is `multipart/mixed`: a `multipart/alternative` of `text/plain`
(quoted-printable), `text/html` and `text/calendar; method=…` (base64), in that order, as large
calendar vendors send it, then the same calendar object as the attachment `invite.ics`
(`Content-Disposition: attachment`, `text/calendar; method=…`) for mail programs that show only
attachments. `UID`, `SEQUENCE` and `METHOD` are the same in both.

**The link** is the meeting's shared guest link (`join_url`, "Links" above): one link for everybody
the mail reaches, also when it is forwarded. Every holder knocks and waits in the lobby until a host
lets them in, and gets keys only then; the organizer can make the link anew at any time. The apps
put in the fingerprint this device pinned, as "Copy link" does.

**Marking** (`MeetingInvitee::External.sent_by_organizer`, column
`meeting_attendees.sent_by_organizer`): an e-mail invitee the organizer mails gets nothing from the
server, neither the invitation nor updates nor the cancellation. The mark comes in two ways: the
schedule and edit forms' "I send the invitations from my own mail program" sets it on every e-mail
invitee of the request, and `POST /meetings/{id}/invitations/sent` (`{"emails": [...]}`, organizer
only, every address an e-mail invitee of the meeting, at most 100) sets it on the invitees an app
is about to hand an invitation to. It is never unset: a later invitee list that leaves the flag out
keeps it, so a resent list can't make the server mail somebody a second invitation.

**What the app needs** comes from `GET /meetings/{id}/invitation` (organizer only, also of a
cancelled meeting): `uid`, `sequence`, the organizer's address and name, the zone, the series' rule
and left-out starts, the brand's name, help page and link colour. The invitees and times are the
meeting's own (`GET /meetings/{id}`).

**Hand-off**, per platform: "Send by e-mail…" (to everyone invited by e-mail in one mail, or one of
them), "Copy invitation text" and the `.ics` file alone. "Send by e-mail" and "Copy" mark the
recipients before the hand-off; a hand-off the user then abandons keeps the mark, and the menu
offers it again. A cancelled meeting offers "Send cancellation by e-mail…" (`METHOD:CANCEL`, the
higher `SEQUENCE`); after a change the same action sends the update ("Updated invitation: …",
`METHOD:REQUEST` with the new `SEQUENCE`).

| Platform | Hand-off                                                                                       |
|----------|------------------------------------------------------------------------------------------------|
| Android  | Share sheet (`ACTION_SEND`) with `invite.ics` as `text/calendar` (FileProvider), subject, text |
| iOS      | Mail's composer with the attachment and HTML body where Mail is set up, else the share sheet   |
| Web      | Web Share API with the file where `navigator.canShare({files})`, else `mailto:` and a download |
| Desktop  | `mailto:` with subject and text, the `.ics` file saved next to it                              |

Not built: macOS `NSSharingService` and Linux `xdg-email --attach` (the desktop uses `mailto:` and a
saved file everywhere), a meeting short code (TeamCraft meetings have none), sending one moved or
cancelled occurrence of a series from the apps (the server's own mail does).

## Guests in the browser

A guest's page keeps going after "You are in" (#446; design in e2ee.md §4.6, "Meeting guests"):

1. After joining, the page enrolls an ephemeral device for the guest session (no account, no backup)
   and publishes its key packages while the guest waits in the lobby.
2. A host's "admit" makes the guest a member on the server and lets their device into the chat's
   encryption group from the join on. The guest's page then shows a slim meeting view: the meeting
   chat (history from the join on) and the call, nothing else of the app (no sidebar, spaces or
   settings). Everybody sees the guest as "Guest (unverified)".
3. **Token scope and expiry.** The session token is valid until the meeting's end plus
   `guest_grace_secs` at the latest and is accepted only on a short list of routes (conversation and messages of
   the guest's chats, the MLS and key routes of their own device, device registration, the lobby state
   of the meeting, `leave`, calls). Anything else answers 403. Guests only ever see conversations
   they are members of, which for a guest is the one meeting chat.
4. **Keys at admission.** The link carries no secret (e2ee.md §4.6, "Meeting guests"). The
   guest's page makes its own keys (the ephemeral device), and a device of the organizer, of a
   co-host or of an admitter seals the meeting chat's keys to them when it adds the device: a new
   epoch, so nothing said before the admission is readable. The page checks that the device that
   added it is a host's by the signed host lists that follow from the fingerprint `v` of the link
   (the organizer, also after a handover, or a co-host; #1720), or an admitter's the current
   organizer signed for the meeting. A guest sees the other attendees' names, never their e-mail addresses. A
   guest can't replace their identity key.
5. **Leaving: a guest leaves with the call.** `POST /meetings/{id}/leave` (guests only) ends the
   guest's session: their place in the lobby is closed, the account is deactivated (devices
   flagged removed, gateway connections closed, removed from the chat and the call) and the hosts'
   devices commit the removal from the encryption group. The page wipes its store. Everything
   below ends a guest the same way, and is idempotent (a guest ended twice is ended once):
   - **Hanging up** is leaving: the guest page's hang-up and "Leave the meeting" both call `leave`
     and show "You left …".
   - **A lost connection may come back while the call runs.** Network loss, a reload, a sleeping
     laptop: the session stays valid and the guest rejoins the call without the lobby (they were
     let in), through the page's reconnect and reload paths below. A guest who is neither in the
     meeting's call nor connected to the gateway for `guest_reconnect_secs` (server rules in the
     admin console, default 600 s, 30 s to a day) has left. The server notes since when each
     admitted guest is away by a sweep that runs a tenth of that window apart (5 s to 60 s). It
     keeps that in memory on purpose: after a restart every guest's time starts anew, so a restart
     never ends the guests of a running call (it takes the call over from the SFU's roster), and
     a call's end the restarted server never heard of ends its guests one window later.
   - **The call's end ends every guest at once.** When the SFU reports the meeting's call ended
     (the last one left), or the last member left it and only guests remain, every guest a host let
     in is ended at once, also those only in the chat; guests still waiting in the lobby keep
     their place. A call with only guests left is stopped on the SFU first, so their pages hear
     "The meeting has ended" rather than that they were removed; a page that only had the chat
     open sees its token refused and shows the same. Guests alone in a call no member was in yet
     wait for them: only a member's leaving ends a call for its guests. An SFU that falls silent
     (`roster_timeout_secs`) proves nothing about the call and ends nobody; its guests come back
     with its roster or are ended after the window.
   - **"End for everyone"** (below) ends every admitted guest, also of a series' occurrence.
   - **The meeting's access ends**: guests' sessions also end when the meeting is cancelled or
     over plus `guest_grace_secs` (default 2 h), by the same sweep. With the rules above that grace
     only matters for guests nobody let into a call yet: a guest who came before the start and
     waits in the lobby, or one let in before anybody of the meeting joined its call.
   - Turned away by a host, or removed with their personal invitee link.

   **Coming back later.** The shared meeting link still leads into the lobby for a later call or
   the next occurrence of a series; a host lets them in again, as a new guest with a new identity
   added at the current epoch, so nothing of the earlier chat is readable to them. Personal
   one-time links are spent.
6. **Limits.** Joining counts against the per-address limits (above); a guest's writes count
   against `user_writes_per_minute`; devices and key packages against `limits.max_devices_per_user`
   and the key package limits like any user's. The shared link's guest limit bounds how many guests
   one link lets in.

### What the guest's page does

`components/guest_join.rs` and `guest_meeting.rs`; `auth/guest.rs` is the guest's session as an
`Authenticator`, so the same client core and chat views run for a guest:

1. The page reads the token from the path and `v` from the fragment (`o` of older links). A
   link without a fingerprint (one mailed before #987) still joins, anchored on the fingerprint
   the server answers the join with, and waits for a host's click. Mailed links carry the `v` the
   server writes, so a mail-only guest relies on the server for it (e2ee.md §4.6, "Where `v`
   comes from"), and a first-visit guest runs the page the server serves.
2. After joining, the page opens its client core with the guest token, enrolls the ephemeral device
   (`EnrollRequest.is_guest`), keeps the fingerprint for the meeting chat, and reports its key's
   fingerprint with the knock (retried on the next poll if that fails). It shows the guest's key
   code and the organizer's code; the host's lobby entry shows the same guest code, the
   organizer's app its own code, so they can compare out of band. If the organizer's app is too
   old to let guests in by this flow, the page says it needs an update. While nobody of the meeting is there yet it shows "Waiting for someone in the meeting to
   let you in"; that is the normal case for a guest who comes early.
3. Once an organizer's or admitter's device let the guest in (on "Let in", which the host's app offers when the
   guest's device is ready, or by itself without a lobby; `LetGuestIntoMeetingChat`), the page
   shows the slim meeting view: the meeting's name, the chat, "Join the call" and "Leave the
   meeting". The call is the browser call engine; the guest's call key binding is signed by the
   guest's device. Admission goes straight into the call (#1929): the page joins it at once.
   **Waiting for the welcome** (#1990): the server's admission comes before the admitter's device
   committed the guest's add, so the first join usually finds no group yet. The join then waits
   instead of failing, and the call screen says "Getting the call ready…": it tries again whenever
   the core saw a change (a welcome on the gateway joins the group there) and, in case none comes
   that way, after a pause that doubles from 250 ms to 4 s (each attempt fetches waiting welcomes).
   After 30 s (`CallGroupWaitSettings`, `teamcraft_core::call_group_wait`) the failure stands: the
   guest reads that the host's app hasn't let this device in yet and the host should keep
   TeamCraft open, with "Try again". Hanging up ends the wait. The wait never founds a group (only
   the scheduler's device does, e2ee.md §8). Members joining a meeting call whose chat they were
   just added to wait the same way and keep the member wording after the bound. The phones wait in
   the shared core binding (`TeamCraft::join_call`, #1994): between attempts the engine syncs, so
   the gateway's welcome gets through; its `JoinProgress` listener lets Android and iOS say "Getting
   the call ready…" meanwhile, and cancelling the join ends the wait.
4. "Leave" calls `POST .../leave`, deletes the page's database (its keys and messages) and shows a
   goodbye. Closing the page without leaving keeps the encrypted data in the browser until the next
   guest page is opened here, which deletes it (or the guest clears site data); nothing reuses it.

A member's app copies a link with the organizer's fingerprint as its core has it pinned
(`PrepareGuestLink`, made once per meeting); until it has it, "Copy link" says "Verifying…" and
copies nothing: a link with the server's fingerprint is never handed out from the app.

**Reloading.** Once the server let the guest into the lobby, the page seals what it needs to
carry on (the session token, the meeting, the chat, the guest's user and the organizer's
fingerprint) with a fresh random key (XChaCha20-Poly1305, `teamcraft_crypto::guest_resume`), keeps
only the ciphertext in the tab's **session storage** and moves to the guest's own address,
`/meeting/<link>#r=<key>&v=<fingerprint>`. The key is in the fragment only, so it never reaches a
server. Session storage belongs to the tab: a reload (F5, the panic overlay's "Reload") or the
browser restoring the tab brings the guest back; a closed tab, the address in another tab or
another browser opens nothing and knocks anew (with `v`, so the organizer's key is still checked). A
reload opens the session, keeps the device's database instead of deleting it, and asks the server
for the lobby state: admitted goes straight into the meeting, waiting keeps the place, a
turned-away guest or a refused token forgets the copy and ends the page. The server decides each
time; the stored copy proves nothing it doesn't accept. Any guest request the server answers with
401 (the meeting's access over, the guest removed) forgets the copy too, and so do "Leave" and a new
knock in the tab. A reload whose device database is gone (site data cleared) forgets the copy and
starts over at the plain link. A call the guest was in is joined again with "Join call".

Not done yet: a host the organizer's list doesn't name (not in the chat's group when the organizer's device
last signed it) lets nobody's device in, and the guest waits for another; the size of
what a guest downloads is not measured yet (the guest entry path is the initial chunk; the
chat and call chunks load after admission).

## Everyone in a space

"Everyone in Space A" (`{"kind": "space_members", "space_id": …}`) invites a space's members who
aren't guests, as they are at each meeting: listing, `meeting_update`, reminders and start notices
go to the space's members now (joiners get the later meetings, leavers and people made guests drop
out), never to those who declined. At most one space per meeting, set when it is scheduled. The
organizer must be a member of the space who isn't a guest (403 otherwise); a guest of the space is
never invited through it. People by name (also outside the space) and e-mail addresses may be
invited next to it. Like every meeting it has its own chat and call, with lobby, guest links and
hosts as usual, and its chat's history is like any meeting chat's. The chat lists the organizer, the
people named and the space's members who aren't guests; while the meeting is upcoming that list
follows the space: joiners are added, people who leave the space or become its guests are taken off
(unless they organize it or are named). Joiners get into the chat's encryption group from the
organizer's or a host's device, and only when the signed roster vouches for them; while the
organizer and the hosts are offline, joiners wait. Leavers are taken out of the group by a workspace
owner's or admin's device once two fresh member lists agree (docs/calendar.md §6.5).
Members' answers are kept per member and counted for the
organizer (`space_answers`). Invitation mail goes only to members who turned
`space_meeting_notifies` on in their notification settings (default off).

## Gateway events

| Event                 | To                                                               | When                                                   |
|-----------------------|------------------------------------------------------------------|--------------------------------------------------------|
| `meeting_update`      | organizer and invited users; on a host change also the co-hosts  | created, changed, cancelled, answered, hosts changed   |
| `conversation_update` | the meeting chat's members                                       | the meeting was handed over (the chat's organizer)     |
| `lobby_join`          | hosts; without a lobby also the chat's other members (no guests) | a guest knocked or set up its device, a member knocked |
| `lobby_decision`      | the guest or member                                              | admitted or denied                                     |
| `call_move`           | members of the DM                                                | its call moved into a meeting room                     |

## Configuration

`[meetings]` in the server configuration (`teamcraft.example.toml` documents every key). Without it
the endpoints answer 503. `guest_token_secret` is required (at least 32 bytes). SMTP and the inbox
token are optional; without SMTP no e-mail is sent. `[meetings.caldav]` is no longer used (the
server logs a warning). E-mail subjects and texts are templates in the configuration, so admins
translate them there.

## Development

`docker compose -f docker-compose.dev.yml up -d mailpit` starts Mailpit (SMTP on `127.0.0.1:1025`,
mails at <http://127.0.0.1:8025>). Tests use a fake mailer; one test sends through the real SMTP
sender to Mailpit when it runs.

## Not done yet

- "In a meeting" presence from the apps' calendars (free/busy, docs/calendar.md §6.3) and
  meetings created in other CalDAV clients.
- Hosts (#1720, #1859): the apps' schedule dialog has no co-host field; the apps show the lobby
  only in the meeting's call, not on the meeting list; the apps' lobby and the reminder after
  leaving from CallKit are untested on an iPhone.
- The apps' schedule form (#1841) has no repeat rule, e-mail invitees, notetaker or guest links,
  and doesn't offer the meeting link after scheduling; see the follow-up issue.
- Meeting links: member clients reacting to `lobby_decision` instead of asking; making the link
  anew also turning away the guests still waiting from it; the desktop and mobile apps opening
  `/meeting/…` links themselves; hosts seeing how many guests the link let in; a reloaded guest
  page joining the call by itself when the guest was in it.
