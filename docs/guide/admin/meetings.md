# Meetings and mail

Scheduled and instant meetings with their own chat, invitation e-mail, RSVP handling and guests who
wait in a lobby. Meetings show up as events in the apps' calendars ([docs/calendar.md](../../calendar.md)
§6). Reference: [docs/meetings.md](../../meetings.md). Without the
`[meetings]` section the meetings endpoints answer 503.

## What leaves end-to-end encryption

Title, time, description and the invitee list are **not** encrypted: they are in the invitation
e-mails anyway, and the apps mark meeting events as not end-to-end encrypted. The meeting chat and media are encrypted like any other conversation.

## Configure

Uncomment and fill `[meetings]` in the server file ([example](../../../teamcraft.example.toml)):

| Key                          | Purpose                                                                                    |
|------------------------------|--------------------------------------------------------------------------------------------|
| `public_base_url`            | Join links are `<base>/meeting/<id>`; also the host part of iCalendar UIDs                 |
| `guest_token_secret`         | **Required**, 32+ random bytes (`openssl rand -base64 48`). Signs guest links and sessions |
| `guest_grace_secs`           | Links work until this long after the meeting ends (default 2 h)                            |
| `organizer_fallback_address` | Organizer of events when the organizer has no e-mail address                               |
| `max_invitees`               | Default 200                                                                                |
| `inbox_token`                | Bearer token of the inbox handler for RSVP e-mail; without it that endpoint answers 503    |

### The CalDAV mirror is gone

Earlier versions wrote every meeting into one CalDAV collection (`[meetings.caldav]`, often a
CalCraft account). That mirror is removed: meetings are events in the organizer's and the
invitees' calendars in the apps, and calendar tools connect to TeamCraft's own CalDAV access for
server-readable calendars ([docs/calendar.md](../../calendar.md) §7). A `[meetings.caldav]`
section still loads but does nothing (the server logs a warning); delete it. To keep the old
collection, export it with any CalDAV client (or the CalDAV server's own export) before you shut
the server down, and import the `.ics` into a calendar tool of your choice.

### Mail (iMIP)

```toml
[meetings.smtp]
host = "smtp.example.com"
port = 587
security = "start_tls"        # or "tls" (465); "none" only for a local mail catcher
username = "teamcraft"
from_address = "meetings@example.com"
```

Invitations, updates and cancellations are sent as `text/calendar` mail with `invite.ics`; external
invitees get a personal join link. Texts live in `[meetings.mail_texts]` (translate them there;
placeholders `{title} {organizer} {start} {end} {description} {join_url}`). Without SMTP no mail is
sent.

### RSVP by e-mail

Invitees can answer by mail. Your inbox handler forwards the iMIP REPLY as
`text/calendar` to `POST /api/internal/v1/meetings/replies` with `Authorization: Bearer <inbox_token>`.
The handler vouches for the sender (check DKIM/SPF there): the server does not authenticate mail.
Keep `/api/internal/` off the public internet.

## Guests and the lobby

The organizer or a host creates a personal one-time link for a person without an account:
`<base>/meeting/<id>#invite=<token>`. The token sits in the URL fragment and never reaches servers
in requests until the page sends it. The guest enters a name, waits in the lobby and a host admits
or turns them away. Guests are ordinary guest users limited to the meeting. `has_lobby: false`
skips the lobby.

A guest leaves with the call: hanging up ends their session, and when the meeting's call ends (or
only guests are left in it, or a host ends it for everyone) every guest leaves at once. A guest
whose connection dropped may come back into the running call without the lobby within *Meeting
guests who lost the connection may come back within* (Administration > Settings > Server rules,
`guest_reconnect_secs`, default 10 minutes); after that they have left. The grace time after the
meeting's end only matters for guests nobody let into a call yet.

Rotating `guest_token_secret` invalidates open links and guest sessions; do it between meetings.

## Host controls

Organizers and hosts can **mute everyone, lock the meeting, remove a person and end it for
everyone**. The server forwards these to the SFU, which carries them out: it needs
`[calls] sfu_control_url` (the SFU's health listener, for example `http://sfu.internal:8081`) and the
registration token on both sides; without them the controls answer 503. A removed person gets no
new join token; after *End for everyone* nobody can join.

## "In a meeting" status

Being in a call or in a TeamCraft meeting sets the status by itself. Busy times from the apps'
calendars are a later step (free/busy, [docs/calendar.md](../../calendar.md) §6.3).

## Space-wide meetings

"Everyone in Space A" invites the space's members who aren't guests, as they are at each meeting:
joiners get the later meetings, leavers drop out. Such meetings don't mail each member an
invitation unless the member turned "Invitations to space-wide meetings" on in their notification
settings; reminders and start notices go to everybody who hasn't declined.

## Not done yet

Meetings created in other CalDAV clients and browser audio/video for guests.

## Development

`docker compose -f docker-compose.dev.yml up -d mailpit` starts a mail catcher (SMTP
`127.0.0.1:1025`, UI `http://127.0.0.1:8025`).
