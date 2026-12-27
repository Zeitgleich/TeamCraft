# Calendar

Your calendars, your team's calendars, meetings and tasks in one place. Calendars are end-to-end
encrypted like your messages unless you make one readable for calendar apps. Design:
[docs/calendar.md](../../calendar.md).

## Views

- Open **Calendar** in the rail (desktop, web) or the tab bar (Android, iOS).
- Choose **Day**, **Work week**, **Week**, **Month** or **Agenda** in the header; the keys `1` to `5`
  switch on desktop and web. **Today** jumps back, the arrows page.
- The **calendar list** (sidebar, or the drawer on phones) shows your personal calendars, then the
  team calendars of each space and the whole-team calendars. The check box shows or hides one; a
  tap on its colour picks your own colour for it. A lock means end-to-end encrypted; an open lock
  means the server can read it (for calendar apps).
- **Tasks** opens the task list beside the views: overdue, today, upcoming, without a date, done.

## Events and tasks

- **New** (or drag over the grid, or a tap on an hour on phones) opens the editor: title, calendar,
  start and end, all day, repeat, location, description, reminders, "Show as" (busy, tentative,
  free, out of office) and a colour.
- Times are in your device's time zone; **Time zone** in the editor pins an event to another one.
  A second time zone can be shown in **Settings → Calendar**.
- Changing one occurrence of a series asks **This event**, **This and following** or **All events**.
- A **task** has a due date, a priority and, in team calendars, people it is assigned to. Tick it
  off in the list or in its reminder.
- Changes made offline wait and go out when you're back; a calendar says "Saving changes…" or
  offers **Retry** if a change failed. When someone else changed the same event meanwhile, a notice
  says so and shows both.

## Meetings and invitations

- Turn on **Online meeting**, or invite people, and the event becomes a meeting with a call and a
  chat. Invite members with the people search, a whole space with "Everyone in Space A", and people
  outside by e-mail address: they get the invitation by e-mail and answer from their own calendar.
- Invitations to you show in the calendar; open one to **Accept**, **Maybe** or **Decline**.
  Accepting keeps it in your default calendar.
- **Find a time** (below the start and end, once people are invited) shows everybody's busy times
  for that day next to yours, with your working hours shaded. Tap a free time, or a spot on the
  grid, to move the start there; the length stays. You only see that someone is busy, never what.

## Reminders

- Reminders come as notifications: **Join** and **Open chat** for meetings, **Snooze**, and
  **Complete** for tasks. Defaults for new events are in **Settings → Calendar**.
- On a team calendar, reminders are your own: others keep theirs.
- **Tell me about new and changed events** in the menu of a team or shared calendar notifies you
  when someone else adds, changes or deletes an event there.

## Team and whole-team calendars

- Every space can have team calendars: everyone in the space sees and edits them. Space admins
  create, rename, archive and delete them. A whole-team calendar is for everybody in the
  organization; admins create it.
- People who join a space get its calendars; people who leave lose them. "Waiting for access" means
  a member's device hasn't let yours in yet; it clears by itself.

## Colleagues' calendars

- **Open a colleague's calendar…** in the calendar list (on phones: the list behind the menu
  button), or **Show calendar** on a person's profile, puts their calendar next to yours. You see
  when they are busy, tentative or out of office, never what they do.
- The day view gives each person a column of their own; three days, the work week and the week lay
  their busy times under your events in the person's colour; the month marks the days they are busy.
- The people you opened follow you to your other devices. Switch one off in the list to hide them
  for a while, or remove them with the cross. Up to 20 people can be open at once.
- A calendar someone keeps private doesn't show, so you may see fewer busy times than they have.
  When busy times are off in your organization, you only see their meetings. Guests can't open
  colleagues' calendars.

## Share a personal calendar

- **Share…** in the menu of your own calendar gives people in your organization access: **All
  details** lets them see everything in it, past events included, **Edit** also lets them add and
  change events. Guests can't get access.
- **Everyone in the team** lets anybody add the calendar themselves. **No access** ends that, and
  whoever added it this way loses it.
- You can change the level or remove somebody at any time. Without a connection the access is
  removed as soon as the server can be reached. What somebody has already read stays known to them.
- Calendars others share with you are under **Shared with me**. **Add shared calendar** lists the
  ones offered to everyone; one you ask for appears once a device of its owner is online. **Remove
  calendar** gives your access up.
- Your reminders in a calendar somebody shares with you are only yours.
- A calendar that is or was shared with people stays end-to-end encrypted and can't be used in other
  apps.

## Keep your busy times private

Colleagues see when you are busy (not what) so they can find a time. **Keep private** in a
calendar's menu leaves that calendar out; **Show as: free** does the same for one event. Your
organization may turn busy times off for everyone.

## Use your calendars in another app

Thunderbird, Apple Calendar, DAVx5 (Android) and Outlook (with a CalDAV add-in) can show and
change the calendars you **share with other apps**. Each app gets its own **app password**, and one
password shows all your shared calendars, including the ones you share later.

**Share a calendar:** choose **Use in another app…** in the calendar's menu.

1. The first time, a notice says that the server reads the calendar from now on so other apps can
   show it (for a team calendar: the whole calendar, including the other members' entries).
   **Share** confirms it. You won't be asked again for that calendar.
2. If you already connected an app, that's it: the calendar appears there the next time the app
   updates. No new password is needed.
3. If you haven't connected an app yet, you go straight on to **Connect a calendar app**.

**Connect a calendar app:** choose **Connect a calendar app…** at the bottom of the calendar list.

1. Name the device or app ("Thunderbird on my laptop") and choose **Read and change** or
   **Read only**.
2. **All shared calendars** is the usual choice. **Only these calendars** limits the app to the
   ones you tick, for example only a vacation calendar; calendars you share later don't show up
   there.
3. **Make app password**, then copy the **server address**, the **username** and the **password**
   into your app. The password is shown only this once; if it gets lost, make a new one. On desktop
   and web, DAVx5 on your phone can scan the QR code for the server and username.

Your app passwords are listed in **Settings → Devices** (desktop, web) or **Settings → Calendar**
(phones), with "All shared calendars" or the ones you chose and when they were last used;
**Revoke** one you no longer use. Making a calendar end-to-end encrypted again (**Encrypt again…**,
for its admins and for whoever shared it) takes it out of every app; a password for all shared
calendars stays and shows the others.

If your organization allows it, **Use in another app…** can also make a **read-only subscribe link** for
tools that only subscribe. Anyone who has the link can read that calendar, so revoke it if it gets
out.

Your organization may not allow calendar apps, or only for team calendars: the dialogs then say so,
and those calendars don't appear in your apps.

## Settings

**Settings → Calendar** (in Preferences on desktop and web): work days and working hours (shaded in
the views and in Find a time), the first day of the week, the length and reminder of new events, a
second time zone. They follow you to all your devices.
