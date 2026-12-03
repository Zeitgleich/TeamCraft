# TeamCraft UI – English (source language)
# The calendar: its views, editor, calendar list, tasks, reminders and settings (docs/calendar.md).

## Place
rail-calendar = Calendar
rail-calendar-tip = Your events, meetings and tasks, and the team calendars of your spaces
calendar-title = Calendar
calendar-default-name = Calendar
calendar-team-label = { $name } ({ $space })
calendar-workspace-label = { $name } (whole team)
calendar-list-whole-team = Whole team
calendar-new-whole-team-calendar = New whole-team calendar
calendar-creator-only = Only the creator and admins edit events
calendar-loading = Loading…
calendar-loading-older = Loading older entries…

## Header
calendar-today = Today
calendar-today-tip = Go to today (T)
calendar-previous = Previous
calendar-next = Next
calendar-pick-date = Pick a date
calendar-go-to = Go to
calendar-range = { $from } – { $to } { $year }
calendar-view-tip = Change the calendar view
calendar-view-day = Day
calendar-view-work-week = Work week
calendar-view-week = Week
calendar-view-month = Month
calendar-view-agenda = Agenda
calendar-tasks = Tasks
calendar-join-link = Join with a link or code
calendar-join-label = Meeting link or code
calendar-join-invalid = This isn't a meeting link or code. Paste the whole link.
calendar-new-meeting = New meeting
calendar-new-event = New event
calendar-new-task = New task
calendar-new-more = More ways to add
calendar-open = Open

## Views
calendar-grid-label = Days and times
calendar-all-day = All day
calendar-day-events = { $count ->
    [0] { $day }, no events
    [one] { $day }, one event
   *[other] { $day }, { $count } events
}
calendar-more = { $count ->
    [one] +1 more
   *[other] +{ $count } more
}
calendar-agenda-empty = Nothing planned in these days.
calendar-no-title = (No title)
calendar-when = { $day }, { $start } to { $end }
calendar-when-all-day = { $day }, all day
calendar-task-open = not done
calendar-task-done = done
calendar-task-check = Done: { $title }

## Marks
calendar-mark-pending = Not saved yet
calendar-mark-failed = Couldn't be saved
calendar-mark-needs-confirmation = Waits for your confirmation
calendar-mark-unsigned = Written outside TeamCraft: not signed by a member
calendar-mark-unverifiable = Written by somebody this device can't verify any more
calendar-mark-suspicious = Signed with a replaced key: check it with the author
calendar-mark-cancelled = Cancelled

## Conflicts
calendar-conflict = Changed by someone else while you edited “{ $title }”: your { $fields } didn't stay.
calendar-conflict-dismiss = Got it
calendar-field-title = Title
calendar-field-time = time
calendar-field-location = Location
calendar-field-description = Description
calendar-field-repeat = repeat
calendar-field-other = other changes
calendar-field-calendar = Calendar
calendar-field-invitees = Invitees

## Tasks
calendar-tasks-empty = No tasks. Add one with the plus.
calendar-tasks-overdue = Overdue
calendar-tasks-today = Today
calendar-tasks-upcoming = Upcoming
calendar-tasks-no-date = No date
calendar-tasks-done = Done

## Quick create and editor
calendar-title-placeholder = Add a title
calendar-make-meeting = Make it a meeting
calendar-more-options = More options
calendar-save = Save
calendar-edit = Edit entry
calendar-zone = Time zone
calendar-start = Start
calendar-start-time = Start time
calendar-end = End
calendar-end-time = End time
calendar-due = Due
calendar-due-time = Due time
calendar-priority = Priority
calendar-priority-none = None
calendar-priority-high = High
calendar-priority-medium = Medium
calendar-priority-low = Low
calendar-assignees = Assigned to
calendar-online-meeting = Online meeting
calendar-location-placeholder = Add a location
calendar-description-placeholder = Add a description
calendar-length-minutes = { $count } min
calendar-length-hours = { $count ->
    [one] 1 h
   *[other] { $count } h
}
calendar-length-hours-minutes = { $hours } h { $minutes } min
calendar-length-days = { $count ->
    [one] 1 day
   *[other] { $count } days
}
calendar-repeat = Repeat
calendar-repeat-never = Does not repeat
calendar-repeat-working-days = Every working day
calendar-repeat-daily = Daily
calendar-repeat-weekly = Weekly
calendar-repeat-monthly = Monthly
calendar-repeat-yearly = Yearly
calendar-repeat-custom = Custom…
calendar-repeat-kept = Repeats by a rule from another app. It stays as it is unless you choose another.
calendar-repeat-every = Every
calendar-repeat-unit = Period
calendar-unit-days = { $count ->
    [one] day
   *[other] days
}
calendar-unit-weeks = { $count ->
    [one] week
   *[other] weeks
}
calendar-unit-months = { $count ->
    [one] month
   *[other] months
}
calendar-unit-years = { $count ->
    [one] year
   *[other] years
}
calendar-repeat-days = On these days
calendar-repeat-ends = Ends
calendar-repeat-end-never = Never
calendar-repeat-end-after = After
calendar-repeat-end-count = Number of times
calendar-repeat-times = { $count ->
    [one] time
   *[other] times
}
calendar-repeat-end-on = On
calendar-repeat-end-day = Last day
calendar-color = Colour
calendar-color-calendar = Calendar's colour
calendar-color-default = Its own colour
calendar-color-for-everyone = For everyone who sees this calendar
calendar-show-as = Show as
calendar-show-busy = Busy
calendar-show-tentative = Tentative
calendar-show-free = Free
calendar-show-out-of-office = Out of office
calendar-reminders = Reminders
calendar-reminders-own = Your own reminders: the others who see this calendar keep theirs.
calendar-reminder-at-start = At the start
calendar-reminder-minutes = { $count } min before
calendar-reminder-hours = { $count ->
    [one] 1 hour before
   *[other] { $count } hours before
}
calendar-reminder-days = { $count ->
    [one] 1 day before
   *[other] { $count } days before
}
calendar-reminder-days-before-at = { $count ->
    [one] The day before at { $time }
   *[other] { $count } days before at { $time }
}
calendar-scope-save = This event repeats. Change only this one, or all of them?
calendar-scope-this = This event
calendar-scope-all = All events
calendar-delete = Delete
calendar-delete-confirm = Delete this entry? It goes for everyone who sees this calendar.
calendar-delete-series = This entry repeats. Delete only this one, or all of them? They go for everyone who sees this calendar.
calendar-discard-question = Discard your changes?
calendar-keep-editing = Keep editing
calendar-discard = Discard
calendar-retry = Try again
calendar-write-failed = This change couldn't be saved. Try again, or discard it.
calendar-read-only = You can see this entry but not change it.

## Editor errors
calendar-error-title = Enter a title.
calendar-error-title-long = Shorten the title to { $max } characters.
calendar-error-calendar = Pick a calendar you can add to.
calendar-error-start = Enter a start date and time.
calendar-error-end = Enter an end date and time.
calendar-error-end-before-start = The end is before the start.
calendar-error-due = Enter a due date, or leave it empty.
calendar-error-zone = Pick a time zone from the list.
calendar-error-repeat = This repeat rule can't be read. Pick another.
calendar-error-interval = Enter a number from 1 to 999.
calendar-error-count = Enter a number of times from 1 to 1000.
calendar-error-until = Enter the last day.
calendar-error-no-work-days = Set your work days in the settings first.
calendar-error-meeting-repeat = Meetings repeat daily, weekly or monthly. Pick one of those.

## Calendar list
calendar-list = Calendars
calendar-list-personal = My calendars
calendar-list-options = Calendar options
calendar-new-calendar = New calendar
calendar-new-team-calendar = New team calendar
calendar-name = Name
calendar-create = Create
calendar-rename = Rename
calendar-archive = Archive
calendar-restore = Restore
calendar-delete-calendar = Delete calendar
calendar-delete-calendar-question = Delete this calendar with all its entries? Everyone who sees it loses them.
calendar-error-name = Enter a name of up to 200 characters.
calendar-protection-encrypted = End-to-end encrypted
calendar-protection-readable = Readable by the server (CalDAV)
calendar-make-readable = Make readable for CalDAV…
calendar-make-encrypted = Encrypt again…
calendar-readable-question = Make this calendar readable by the server, for CalDAV apps?
calendar-readable-consequences = The server can then read and change it, and its whole history is uploaded readable, not only new entries. Entries that CalDAV apps write aren't signed by a member; they are marked.
calendar-readable-confirm = Make readable
calendar-readable-restored = This calendar is readable by the server (CalDAV). This device was restored from a backup and can't confirm on its own that this is still your latest choice.
calendar-readable-keep = Keep it readable
calendar-protection-notice-readable = { $name } made this calendar readable by the server for CalDAV.
calendar-protection-notice-encrypted = { $name } made this calendar end-to-end encrypted again.
calendar-protection-notice-readable-own = Made readable by the server for CalDAV on another of your devices.
calendar-protection-notice-encrypted-own = Made end-to-end encrypted again on another of your devices.
calendar-someone = Someone
calendar-encrypt-question = Encrypt this calendar end to end again?
calendar-encrypt-consequences = The readable copy on the server is deleted. Copies CalDAV apps already fetched stay with them.
calendar-encrypt-confirm = Encrypt
calendar-status-pending = Saving changes…
calendar-status-archived = Archived: read only
calendar-status-waiting = Waiting for access: another member's device lets this device in.
calendar-status-updating = Updating…
calendar-status-failed = Can't be updated right now. It tries again.
calendar-writes-failed = { $count ->
    [one] One change couldn't be saved.
   *[other] { $count } changes couldn't be saved.
}

## Change notices
calendar-notify-changes = Tell me about new and changed events
calendar-change-created = { $name } added it to { $calendar }
calendar-change-changed = { $name } changed it in { $calendar }
calendar-change-deleted = { $name } deleted it from { $calendar }
calendar-change-private = A team calendar changed

## Reminders
calendar-reminder-private = Calendar reminder
calendar-reminder-in = { $count ->
    [one] In 1 min · { $span }
   *[other] In { $count } min · { $span }
}
calendar-reminder-now = Now · { $span }
calendar-reminder-due = Due { $time }
calendar-reminder-overdue = Overdue since { $time }
calendar-reminder-done = Done
calendar-reminder-snooze = Snooze
calendar-reminder-dismiss = Dismiss
calendar-reminder-open-chat = Open chat

## Settings
settings-calendar = Calendar
settings-calendar-hint = Synced to your devices, end-to-end encrypted.
settings-calendar-work-days = Work days
settings-calendar-work-days-hint = The work week view and “Every working day” use them.
settings-calendar-hours = Working hours
settings-calendar-hours-hint = Shown first in the day and week views; the rest is shaded.
settings-calendar-hours-start = Working hours start
settings-calendar-hours-end = Working hours end
settings-calendar-first-day = First day of the week
settings-calendar-first-day-locale = From the language
settings-calendar-monday = Monday
settings-calendar-sunday = Sunday
settings-calendar-saturday = Saturday
settings-calendar-length = Length of new events
settings-calendar-reminder = Reminder for new events
settings-calendar-reminder-none = No reminder
settings-calendar-second-zone = Second time zone
settings-calendar-second-zone-hint = A second column of hours in the day and week views, e.g. America/New_York. Empty: none.
settings-calendar-zone-unknown = This time zone is unknown. Use a name like Europe/Berlin.

## Meetings in the calendar (docs/calendar.md §6)
calendar-scope-following = This and following events
calendar-everyone-in = Everyone in { $space }
calendar-field-externals = Invite by email
calendar-externals-placeholder = name@example.com, one per line
calendar-meeting-not-e2ee = Meeting details (title, time, invitees) are not end-to-end encrypted: the server sends the invitations and reminders. The meeting's chat and call are encrypted.
calendar-mark-not-e2ee = Meeting, not end-to-end encrypted
calendar-mark-unanswered = Invitation, not answered yet
calendar-invitation-organizer = Organized by { $name }
calendar-invitation-answer = Your answer
calendar-answer-accept = Accept
calendar-answer-maybe = Maybe
calendar-answer-decline = Decline

## Calendar apps (docs/calendar.md §7.2) and keeping busy times private (§6.3)
calendar-keep-private = Keep private
calendar-keep-private-hint = Colleagues don't see when you're busy from this calendar.
calendar-use-in-app = Use in another app…
calendar-connect-entry = Connect a calendar app…
calendar-connect-title = Connect a calendar app
calendar-connect-one-title = Use in another app
calendar-connect-made-title = Your new app password
calendar-connect-intro = Calendar apps like Thunderbird, Apple Calendar, DAVx5 or Outlook with a CalDAV add-in can show and change your calendars. They can't use your sign-in, so each app gets its own password.
calendar-connect-unavailable = Calendar apps can't be connected from here.
calendar-connect-forbidden = Your organization doesn't allow calendar apps.
calendar-connect-name = Device name
calendar-connect-name-example = Thunderbird on my laptop
calendar-connect-name-hint = So you can tell your app passwords apart and revoke the right one.
calendar-connect-kind = What to make
calendar-connect-kind-password = An app password
calendar-connect-kind-link = A read-only subscribe link
calendar-connect-link-warning = Anyone who has the link can read this calendar. Revoke it in Settings > Devices if it gets out.
calendar-connect-access = Access
calendar-connect-read-write = Read and change
calendar-connect-read-only = Read only
calendar-connect-calendars = Calendars
calendar-connect-none-included = None of these calendars can be used in calendar apps.
calendar-connect-encrypted = Left out because they are end-to-end encrypted and only their owner can make them readable.
calendar-connect-not-allowed = Left out because your organization doesn't allow calendar apps for them.
calendar-connect-make = Make app password
calendar-connect-make-link = Make subscribe link
calendar-connect-error-name = Name the device or app this password is for.
calendar-connect-error-name-long = Use at most 100 characters.
calendar-connect-error-calendars = None of these calendars can be used in calendar apps.
calendar-connect-once = Copy the password for “{ $name }” now: it is shown only this once. If it gets lost, make a new one.
calendar-connect-link-once = Copy the link for “{ $name }” now: it is shown only this once.
calendar-connect-server = Server address
calendar-connect-username = Username
calendar-connect-password = Password
calendar-connect-link = Subscribe link
calendar-connect-qr-hint = On a phone, scan this with DAVx5: it fills in the server and the username. Then paste the password.
calendar-connect-calendar-urls = Addresses of single calendars
calendar-connect-calendar-url = Calendar address
calendar-connect-hints = In your app
calendar-connect-hint-thunderbird = Thunderbird: New Calendar > On the Network, enter the username and the server address.
calendar-connect-hint-apple = Apple Calendar: Settings > Accounts > Add Account > Other CalDAV Account, choose Manual.
calendar-connect-hint-davx5 = DAVx5: scan the code, or log in with URL and username.
calendar-connect-hint-outlook = Outlook: install a CalDAV add-in, then add the server address.
calendar-connect-switched = Encrypted end to end now; made readable by the server for calendar apps when you continue:
calendar-connect-notice-title = Readable by the server
calendar-connect-notice = Calendar apps need the server to read “{ $name }”. It will be readable by the server from now on.
calendar-connect-notice-team = The server can then read and change this whole calendar, including the other members' entries.
calendar-connect-notice-more = More
calendar-connect-notice-confirm = Make readable and continue
calendar-connect-back = Back
calendar-connect-switching = Making the calendars readable…
calendar-connect-making = Making the app password…
calendar-connect-done = Done

## Find a time (docs/calendar.md §6.3)
calendar-find-time = Find a time
calendar-find-time-loading = Looking up busy times…
calendar-find-time-failed = Busy times couldn't be loaded. The grid shows none.
calendar-find-time-you = You
calendar-find-time-row = { $count ->
    [0] { $name }: free all day
    [one] { $name }: busy once
   *[other] { $name }: busy { $count } times
}
calendar-find-time-truncated = Later busy times may be missing.
calendar-find-time-free = Everyone is free at:
calendar-find-time-none-free = Nobody's shared times leave a free slot this day.
calendar-find-time-busy = Busy
calendar-find-time-tentative = Tentative
calendar-find-time-away = Out of office
calendar-find-time-working = Your working hours

## Colleagues' calendars (docs/calendar.md §6.3)

calendar-colleagues = Colleagues
calendar-colleagues-open = Open a colleague's calendar…
calendar-colleagues-dialog = Open a colleague's calendar
calendar-colleagues-chosen = Calendars to open
calendar-colleagues-already = Open already
calendar-colleagues-hint = You see when they're busy, never what they do. Calendars they keep private aren't included.
calendar-colleagues-confirm = Open
calendar-colleagues-limit = { $count ->
    [one] You can open one calendar. Remove one first.
   *[other] You can open up to { $count } calendars. Remove one first.
}
calendar-colleagues-off = Busy times are switched off on this server. Colleagues' calendars show only their meetings.
calendar-colleagues-failed = Colleagues' busy times couldn't be loaded.
calendar-colleagues-truncated = Later busy times of { $name } may be missing.
calendar-colleague-remove = Remove { $name }'s calendar
calendar-colleague-busy = busy
calendar-colleague-tentative = tentative
calendar-colleague-away = out of office
calendar-colleague-block = { $name }: { $kind }, { $start } to { $end }
calendar-colleague-day = { $count ->
    [0] { $name }: free
    [one] { $name }: busy once
   *[other] { $name }: busy { $count } times
}
