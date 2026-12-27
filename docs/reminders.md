# Reminders ("remind me")

Issue #203. A person asks to be reminded of a message ("Remind me" in its menu) or of a note of their
own (`/remind in 10m Call back`). The reminder is theirs alone, works on all their devices, and leads
back to the message. This note states where reminders live, when they fire, what the server learns, and
where the limits are.

## The choice: account data and local alarms

Reminders are entries of the user's encrypted **account data** in the key bag (e2ee.md §6.4), like
saved items and drafts. Every device plans its own alarms from them, as calendar reminders do
(calendar.md §8). The server holds no time, no message and no text, and it can't fire a reminder.

A server timer would ring more reliably on a phone that lost its alarms, but it would tell the server
when the user wants to be reminded, and a compromised server could ring at will. Local alarms need no
network at their time, so they also work in a train.

`/remind` used to live in one browser's local storage. It now uses the same entries; there is no second
implementation. A browser or desktop app that still holds old ones hands them over at its first start
and forgets them once the core has them. The entry's key is made from the time and a hash of the text,
so two tabs, or a second start after a crash, don't add one twice.

## The entry

| Field                | Content                                                                          |
|----------------------|----------------------------------------------------------------------------------|
| Key                  | `message/{conversation}/{client message id}`, or `note/{random}`                 |
| Target               | A message's IDs (conversation, message, thread), or the text of a note           |
| `due_at_ms`          | When it is due, in server time                                                   |
| `maybe_shown_due_ms` | The due time for which a device showed it to the user                            |
| `updated_at_ms`      | The change's stamp: server time, always later than the entry's previous stamp    |

- **Never a message's text.** The screen and the notification read it from the local store, so an edit
  shows and a deletion is respected.
- A message has one reminder: a second "Remind me" moves it.
- A dismissed or deleted reminder stays as a tombstone for 90 days, without its target or text.
- Limits: 100 open reminders, 500 characters, 366 days ahead. They bound the key bag.

## Two devices at once

Entries merge one by one (`reminder_store.rs`):

- The newer stamp wins. A device whose clock is behind still writes a later stamp than the one it
  changed, so its snooze isn't lost.
- With the same stamp, a removal wins, then the later time. Both devices come to the same result.
- `maybe_shown_due_ms` merges by its maximum on its own, so "shown" and a snooze made at the same time
  both survive. It counts only for the entry's present time: a snoozed reminder rings again.
- An action on a reminder that was dismissed elsewhere does nothing.

## Once per person

- **Desktop and web** alert when a reminder is due, with a toast and a system notification. They note it
  as *shown* only while the window is in front, or once the user comes back to it. One that came due in
  front of nobody leaves the phone to ring.
- **A laptop that slept through it** (more than a minute late) waits up to 20 s for the account data. If
  another device showed the reminder, it stays quiet; it still lists the reminder as due.
- **Android** gives a desktop in front the first word: at the alarm it waits 2.5 s, fetches the account
  data for up to 2.5 s, and rings unless the reminder was shown. Offline, or with the app open, it rings
  at once. Whatever it posts it notes as shown.
- **iOS** shows a scheduled notification without asking the app, so a phone and a desktop in front of the
  user can both alert at the same moment. The app notes it as shown when it next runs.
- **Snooze** (15 minutes) and **Done** change the entry. The other devices withdraw their notification
  and plan again.
- **A tap** opens the message, in its thread if it has one, and dismisses the reminder. A note, or a
  message the user can no longer open, opens the list of reminders instead.
- Swiping the notification away only clears it on that device: the reminder stays in the list as due.

## A closed phone

A reminder set on the desktop has to reach a phone whose app is closed. An upload of the key bag that
carries such a change says `should_wake_devices`, and the server queues the existing silent `sync`
wake-up (notifications.md, "Sync wake-ups") for the user's devices without a live connection. The phone
catches up, reads the account data and sets its alarm.

- Asked for when a reminder is set, moved, snoozed or dismissed. Not when one was shown: a wake for each
  alert would cost more than the rare second one.
- Android sets one alarm, for the next reminder: exact where the system allows it, else within the
  system's window. It sets it again after a restart, an app update, and a change of the clock, the time
  zone or the exact-alarm permission.
- iOS holds the next 8 as pending notifications (the calendar has 50 of the 64). They are planned again
  when the app runs, after a wake-up and in the background refresh.

Snooze, Done and an alert on a phone whose app is closed go the other way: a changed reminder counts as
pending work (`pending_work.rs`), so the phone syncs until it is uploaded. Android hands it to the outbox
work as well, which sends it once there is a network. iOS uses the time a notification action gets; what
doesn't go out then goes out on the next start.

### What the server learns

| What                                       | Before                           | With reminders                                                   |
|--------------------------------------------|----------------------------------|------------------------------------------------------------------|
| The key bag changed, and its size          | yes, for every account data edit | the same                                                         |
| That this change is one devices act on     | –                                | yes: one bit with the upload, so probably a reminder was changed |
| When it is due, what about, who, how many  | –                                | no                                                               |

The bit is the only addition. It can't name the message, and the server doesn't store it. The wake-up is
the same as one for a message, so the push service can't tell them apart. An upload that also carries a
draft says no more than one without.

A malicious server can withhold a key bag or a wake-up. Then a reminder rings only on the devices that
already know it, or an alert comes twice. It can't read or forge one, and it can move one only through
its clock (below).

## Clocks

- `due_at` is **server time**. The device derives `fires_at` on its own clock from the offset between the
  two, which it learns from the server's answers and keeps for offline use. So a phone that is 10 minutes
  slow still rings on time, and two devices agree on "due".
- The offset counts up to 24 hours: a server that lies about the time moves a reminder by a day at most.
  Differences below 30 s are ignored. When the offset changes, alarms are set again.
- "In 1 hour" counts from server time. "Tomorrow morning" (08:00) is the device's own calendar and time
  zone.
- **A change of the time zone** doesn't move a reminder: it is an instant, not a time of day. The list
  shows it in the current zone.

## The message is gone

| What happened                              | What the reminder shows                                                     |
|--------------------------------------------|-----------------------------------------------------------------------------|
| Edited                                     | The text as it is now                                                       |
| Deleted                                    | "Message deleted"; it still fires, and a tap opens the conversation         |
| The user left or was removed               | "No access to this conversation", without its name, the author or the text  |
| Not on this device (new device, retention) | "Message not on this device"                                                |

The user set the reminder, so it always fires; silence would look like a bug. A notification that is
already on the screen keeps its text until it is dismissed, or until the workspace policy gets stricter
(notifications.md, "One decision for every notification").

What a notification shows is the strictest of the workspace policy, the device's setting for message
notifications and the app lock: the text (the user's own note too), only the conversation's name, or
just "Reminder". A device that never read the policy shows only "Reminder". The toast inside the open
app shows the text.

## Where the code is

| Part                                       | Place                                                                                 |
|--------------------------------------------|---------------------------------------------------------------------------------------|
| Types, commands, limits                    | `teamcraft-client-api` `reminders.rs`                                                 |
| Entries and merge                          | `teamcraft-core` `reminder_store.rs`                                                  |
| Commands, clock offset, what screens show  | `teamcraft-core` `client/reminders.rs`, `client/server_clock.rs`, `ui_reminders.rs`   |
| Desktop and web: alerts; list and dialog   | `teamcraft-ui` `reminders.rs`; `components/reminders_view.rs`                         |
| Android: alarms; list and sheet            | `notifications/OwnReminders.kt`, `ReminderAlarms.kt`; `ui/screens/Reminders.kt`       |
| iOS: pending notifications; list and sheet | `Model/OwnReminders.swift`; `UI/RemindersView.swift`                                  |
| Wake-up                                    | `teamcraft-server` `services/key_bag.rs`, `push/routing.rs` (`wake_user_to_sync`)     |

## Limits

- A phone in Doze, or an iPhone in Low Power Mode, gets a silent wake-up late or not at all, and there is
  at most one per 5 minutes (`push.sync_wake_min_interval_secs`). A reminder set on the desktop for "in 3
  minutes" may not reach a sleeping phone in time. The desktop alerts by itself.
- An iPhone whose app the user closed from the app switcher gets no silent wake-ups until it is opened.
- A browser alerts only while a tab is open. A closed browser shows a due reminder at its next start.
- iOS shows the text from when the reminder was last planned; an edit or a deletion reaches it when the
  app next runs.
- With more than 8 reminders on iOS, the ninth is planned once the app runs again.
