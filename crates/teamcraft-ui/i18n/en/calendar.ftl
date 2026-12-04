# TeamCraft UI – English (source language)
# The calendar: its views, editor, calendar list, tasks, reminders and settings (docs/calendar.md).

## Place
calendar-default-name = Calendar
calendar-team-label = { $name } ({ $space })
calendar-workspace-label = { $name } (whole team)
calendar-list-whole-team = Whole team
calendar-new-whole-team-calendar = New calendar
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
calendar-week-short = Wk { $week }
calendar-week-full = Week { $week }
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
calendar-when-days = { $first } to { $last }, all day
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
calendar-reminder-row = Reminder { $number }
calendar-reminder-kind-label = Reminder { $number }, kind
calendar-reminder-amount-label = Reminder { $number }, number
calendar-reminder-unit-label = Reminder { $number }, unit
calendar-reminder-day-label = Reminder { $number }, day
calendar-reminder-days-label = Reminder { $number }, days before
calendar-reminder-time-label = Reminder { $number }, time
calendar-reminder-remove = Remove reminder { $number }
calendar-reminder-kind-app = App notification
calendar-reminder-kind-email = E-mail
calendar-reminder-unit-minutes = { $count ->
    [one] minute
   *[other] minutes
}
calendar-reminder-unit-hours = { $count ->
    [one] hour
   *[other] hours
}
calendar-reminder-unit-days = { $count ->
    [one] day
   *[other] days
}
calendar-reminder-unit-weeks = { $count ->
    [one] week
   *[other] weeks
}
calendar-reminder-before = before
calendar-reminder-on-the-day = On the day
calendar-reminder-days-before-choice = Days before
calendar-reminder-days-unit = { $count ->
    [one] day before
   *[other] days before
}
calendar-reminder-at = at
calendar-reminder-add = Add reminder
calendar-reminder-max = { $count ->
    [one] You can add 1 reminder.
   *[other] You can add up to { $count } reminders.
}
calendar-reminder-too-many = { $count ->
    [one] Keep 1 reminder at most.
   *[other] Keep { $count } reminders at most.
}
calendar-reminder-unknown = A reminder from another app; it can't be changed here.
calendar-reminder-error-range = Enter a number from { $min } to { $max }.
calendar-reminder-error-time = Enter a time of day.
calendar-reminder-error-duplicate = This reminder is there already.
calendar-reminder-error-unknown = This reminder can't be saved here. Remove it.
calendar-reminder-email-policy-off = E-mail reminders are turned off for this workspace. Choose App notification or remove the reminder.
calendar-reminder-email-no-mail-server = This server doesn't send e-mail. Choose App notification or remove the reminder.
calendar-reminder-email-no-address = Your account has no e-mail address. Choose App notification or remove the reminder.
calendar-reminder-email-unavailable = E-mail reminders aren't available right now. Choose App notification or remove the reminder.
calendar-reminder-email-note = For e-mail reminders the server gets this event's title, time and place.
calendar-scope-save = This event repeats. Change only this one, or all of them?
calendar-scope-this = This event
calendar-scope-all = All events
calendar-delete = Delete
calendar-delete-confirm = Delete this entry? It goes for everyone who sees this calendar.
calendar-delete-series = This entry repeats. Delete only this one, or all of them? They go for everyone who sees this calendar.
calendar-discard-question = Discard your changes?
calendar-keep-editing = Keep editing
calendar-discard = Discard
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
calendar-protection-readable = Usable in other apps
calendar-make-encrypted = Stop using in other apps…
calendar-readable-consequences = So other calendar apps can show it, the server then reads this calendar too and could also change it. That covers all earlier entries as well. What another app adds is marked.
calendar-readable-restored = This calendar is shared with other calendar apps. This device was restored from a backup and can't check on its own whether that is still wanted.
calendar-readable-keep = Keep sharing
calendar-protection-notice-readable = { $name } also uses this calendar in other calendar apps.
calendar-protection-notice-encrypted = { $name } stopped using this calendar in other apps.
calendar-protection-notice-readable-own = Shared with other calendar apps on another of your devices.
calendar-protection-notice-encrypted-own = Stopped sharing with other apps on another of your devices.
calendar-someone = Someone
calendar-encrypt-question = Stop using this calendar in other apps?
calendar-encrypt-consequences = Connected calendar apps get no more changes, and the server can no longer read the calendar. What the apps already loaded stays with them.
calendar-encrypt-confirm = Stop using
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

## Meetings in the calendar (docs/calendar.md §6)
calendar-scope-following = This and following events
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
calendar-keep-private = Don't show busy times
calendar-keep-private-hint = Others don't see in Find a time or your status when this calendar has you busy.
calendar-use-in-app = Use in another app…
calendar-connect-title = Connect a calendar app
calendar-connect-one-title = Use in another app
calendar-connect-made-title = Your new app password
calendar-connect-intro = Calendar apps like Thunderbird, Apple Calendar, DAVx5 or Outlook can show and change the calendars you share with other apps. They can't use your sign-in, so each app gets its own password.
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
calendar-connect-reach-all = All shared calendars
calendar-connect-reach-all-hint = Calendars you share later show up in the app too, without a new password.
calendar-connect-reach-only = Only these calendars
calendar-connect-none-shared = You don't share a calendar with other apps yet. To add one, choose “Use in another app…” on it.
calendar-connect-add-hint = To add another calendar, choose “Use in another app…” on it.
calendar-connect-make = Make app password
calendar-connect-make-link = Make subscribe link
calendar-connect-error-name = Name the device or app this password is for.
calendar-connect-error-name-long = Use at most 100 characters.
calendar-connect-error-calendars = Pick at least one calendar.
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
calendar-connect-notice-title = Share with other apps
calendar-connect-notice = So calendar apps can show “{ $name }”, the server reads the calendar from now on and could also change it.
calendar-connect-notice-team = The server can then read and change this whole calendar, including the other members' entries.
calendar-connect-notice-more = More
calendar-connect-notice-confirm = Share
calendar-connect-switching = Sharing the calendar…
calendar-connect-done = Done
calendar-connect-shared = “{ $name }” will appear in your connected calendar apps the next time they update.
calendar-connect-another = Connect another app…
calendar-share-not-yours = Only those who manage this calendar can share it with other apps.
calendar-share-not-allowed = Your organization doesn't allow calendar apps for this calendar.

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
calendar-colleagues-open = Open someone's calendar…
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

## The details card beside an entry
calendar-peek-recurring = Repeats
calendar-peek-task-done = Done
calendar-peek-task-open = Not done yet
calendar-peek-answer-none = Not answered yet
calendar-peek-answer-accepted = You accepted
calendar-peek-answer-tentative = You said maybe
calendar-peek-answer-declined = You declined
calendar-colleagues-empty = Open others' calendars to see when they're free.
calendar-whole-team-empty = Calendars here are for everyone, such as holidays.

## The small month in the calendar list
calendar-mini-previous = Previous month
calendar-mini-next = Next month
calendar-week-column = Week

## The quick form
calendar-quick-kind = Kind
calendar-kind-event = Event
calendar-kind-meeting = Meeting
calendar-kind-task = Task
calendar-quick-title-placeholder = Add a title
calendar-quick-due-at = Due { $when }
calendar-quick-meeting-hint = With a call and its own chat; invite people in the next step.
calendar-quick-continue = Continue
