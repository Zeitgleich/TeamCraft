# Calendars

Calendars are end-to-end encrypted by default: the server stores encrypted objects and never reads
an entry. Admins set the rules and manage team calendars without reading them. Design:
[docs/calendar.md](../../calendar.md); the console section: [docs/admin.md](../../admin.md) §3.17.

## Rules (signed policy)

**Admin console → Calendars → Calendar rules.** Owners sign these with the other workspace rules;
the apps check the signature, so a server can't change them.

| Rule                       | Choices                                                                          | Default     |
|----------------------------|----------------------------------------------------------------------------------|-------------|
| CalDAV access              | Personal and team calendars, Team calendars only, Not allowed                    | Allowed     |
| Busy times for scheduling  | Shown to colleagues (start and end only), Not shown                              | Shown       |
| Subscribe links            | Allowed, Not allowed (a secret in a URL: anyone with it reads that calendar)      | Not allowed |
| Keep calendar entries      | Always, or delete entries that ended more than *n* months ago (1 to 240)         | Always      |

- **CalDAV access** decides whether calendars may be made readable by the server for calendar apps
  (Thunderbird, Apple Calendar, DAVx5, Outlook with an add-in). A person makes a personal calendar
  readable; any member makes a team or whole-team calendar readable when they connect an app, after
  a one-time notice that says what changes for everyone in it. Switching back to encrypted is for
  the space's admins and the member who switched it. "Not allowed" keeps every calendar encrypted;
  existing app passwords stop working.
- **Busy times** feed "Find a time" in the meeting editor and "in a meeting". People can keep single
  calendars private and mark events as free.
- **Retention** is carried out by the apps of each calendar's owner or admins, not by the server;
  repeating entries and open tasks stay, and a legal hold keeps everything.

## Limits

**Admin console → Settings → Limits**, with defaults from `[limits]` in the TOML file:

| Setting                         | Default | Meaning                                              |
|---------------------------------|---------|------------------------------------------------------|
| `max_team_calendars_per_space`  | 20      | Team calendars in one space                          |
| `max_calendar_payload_bytes`    | 65536   | One encrypted entry                                  |
| `max_busy_records_per_user`     | 5000    | Busy records one person publishes                    |
| `max_free_busy_users`           | 50      | People in one "Find a time" lookup                   |
| `max_free_busy_range_days`      | 62      | Days in one lookup                                   |
| `max_calendar_access_per_user`  | 20      | App passwords and subscribe links of one person      |
| `max_calendar_shares`           | 50      | People one personal calendar is shared with          |
| `max_calendars_per_access`      | 50      | Calendars one app password chooses ("Only these")    |

## CalDAV

The server answers calendar apps under `/dav/` (discovery at `/.well-known/caldav`) for calendars
that are readable by the server, and only those. People make their own **app passwords** in the app
("Connect a calendar app…"): each is shown once and can be revoked. A password shows every calendar
the person shares with other apps ("Use in another app…"), also ones shared later, unless they chose
"Only these calendars".
Your reverse proxy must pass `/dav/` and `/.well-known/caldav` to the server, with `PROPFIND`,
`REPORT` and the other WebDAV methods.

**Admin console → Calendars → CalDAV access of a person** lists one person's app passwords and
subscribe links (name, "All shared calendars" or how many were chosen, last use) and revokes them.
All of them end when the person is deactivated. A calendar encrypted again, or a team calendar of a
space the person left, disappears from their apps; a password for chosen calendars ends with the
last of them.

## Team calendars

**Admin console → Calendars → Team calendars** lists the team calendars per space with their
protection, member and entry counts and last change, without names you can't read; archive, restore
or delete them there. Space admins create and rename them in the calendar itself. Whole-team
calendars (for everyone in the organization) are created by workspace admins in the calendar.

## Export

**Export my data** includes the person's calendars as `.ics`, decrypted on their device
([docs/data-export.md](../../data-export.md)). The server can't export encrypted calendars for you.

## People who leave

When an account is deactivated, its app passwords stop at once and the apps of the remaining
members remove it from team calendars; when it is deleted, its personal calendars go with it
(unless a legal hold keeps them). Meetings it organized stay with the invitees: **Admin console → Calendars → Meetings of
people who left** lists them; cancel one there (the invitees are told), or plan it again yourself.
Nobody can take a meeting over, because the organizer's key went with them.
