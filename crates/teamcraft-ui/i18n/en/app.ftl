# TeamCraft UI – English (source language)
# General words, the app's frame (menus, window, tray, about, updates) and app-wide states.

## General
skip-to-content = Skip to main content
cancel = Cancel
save = Save
close = Close

## Compact layout (phones): bottom navigation, back, menus; calls in the browser
back = Back
history-back = Back
history-forward = Forward

## Sidebar
catching-up = Catching up…
catching-up-detail = Messages from while you were away are still loading.
first-sync-newest = Loading messages…
first-sync-older = Loading older messages…
first-sync-count = { $count ->
    [one] { $done } of { $count } conversation
   *[other] { $done } of { $count } conversations
  }
key-catch-up = Getting the keys for older messages
key-catch-up-detail = Messages fill in when one of your other devices or a member comes online.
key-catch-up-progress = { $count ->
    [one] { $caught_up } of { $count } conversation caught up
   *[other] { $caught_up } of { $count } conversations caught up
  }

## Messages
badge-bot = BOT
source-sender = Bot · { $name }
imported-from-synology = Synology Chat
imported-from-other = another chat
imported-until = Imported from { $source } up to here
imported-title = Imported from { $source }
badge-guest = GUEST
badge-organization = Organization

## Sign-in
data-failed-title = Your data could not be loaded
data-failed-body = The server answered, but your spaces and conversations could not be read. Try again.
data-retry = Try again

## Lists that could not be read
list-failed-title = This list could not be loaded
list-failed-network = The server could not be reached. Check your connection and try again.
list-failed-server = The server could not answer right now. Try again in a moment.
list-failed-timed-out = No answer came in time. Check your connection and try again.
list-failed-other = Something went wrong while reading it. Try again.

## Settings: display, sidebar, language, privacy, devices, calls
language-en = English
language-de = Deutsch

## First-run key setup
# ---- Meetings ----
bundle-rejected = The server offered a version of this app that is not signed by the release key. You keep running the previous version. Do not enter secrets until your administrator has checked this.
bundle-unsigned = This web app is not signed by a release key, so nothing checks that the server sends the real code.
about-title = About
about-bundle-verified = Web app version { $version }, verified against release key { $key }.
about-bundle-unsigned = Web app: not signed (development build). Nothing checks the code the server sends.
about-bundle-unsupported = Web app: this browser cannot verify release signatures; the code is not checked.
about-bundle-rejected = Web app: a new version was refused ({ $reason }); the previous verified version is running.
about-bundle-desktop = This app does not take its code from the server.
about-trust-note = The web app trusts whoever serves it: a server that replaces the app can read your messages when you open it. The signed-release check catches changed files, not a server that replaces the checker itself. For the strongest protection use the desktop or mobile app, which carry their own code.
about-notices = Third-party notices

# Message actions
webview-download-saved = { $name } saved to Downloads
webview-download-saved-unnamed = Saved to Downloads
webview-download-failed = The download didn’t finish.
badge-pinned = Pinned
badge-saved = Saved

# Files and link previews
route-unavailable = This page isn't available. It may have been removed, or you may not have access to it.

# Workspace management
create = Create
confirm = Confirm
badge-external = External
badge-archived = Archived
badge-private = Private

# Profiles, people and groups (v1 REST UI)
weekday-mon = Mon
weekday-tue = Tue
weekday-wed = Wed
weekday-thu = Thu
weekday-fri = Fri
weekday-sat = Sat
weekday-sun = Sun

## Daily-use improvements (docs/ux-backlog.md)
connection-banner-captive-portal = This network wants you to sign in first (a login page answered instead of the server). Open a web page to sign in; messages wait. Next attempt in { $seconds } s.
connection-banner-untrusted-certificate = The server's certificate isn't trusted. On a network that inspects encrypted traffic, use another network or ask your IT to install the company certificate on this device; if it happens everywhere, the server's certificate may be broken: tell your administrator. Next attempt in { $seconds } s.
connection-banner-proof-refused = The server keeps refusing this device's proof of who it is. A proxy on the way may change requests, or the server may not know this address: tell your administrator. Messages wait. Next attempt in { $seconds } s.
connection-note-unreachable = Server can't be reached right now
connection-note-offline = You're offline
connection-hint-connecting = Connecting…
connection-hint-slow = Slow connection
connection-banner-retry = Try now
connection-banner-sign-in = Your session has expired. Messages wait until you sign in again.
connection-banner-sign-in-action = Sign in again
connection-banner-device-binding-required = This server only accepts sign-ins bound to your device, and this one isn't. Sign in again; if that doesn't help, update the app or tell your administrator. Messages wait.
connection-banner-device-key-lost = This device lost the key your sign-in is bound to, for example when its local data was cleared. Sign in again to get going; messages wait.
connection-banner-session-ended = You were signed out at your organization's sign-in or on another device. Messages wait until you sign in again.
connection-banner-session-timed-out = Your session reached the time limit your organization set. Messages wait until you sign in again.
connection-banner-no-role-left = Your account has no TeamCraft role any more, so the server refuses everything. Ask an admin to give you one, then sign in again. Messages wait.
storage-quota-exceeded = Your browser has no storage space left for TeamCraft. New messages and keys are not saved on this device and are lost if you reload. Free up space, then keep this tab open: TeamCraft saves them as soon as it can.
storage-closed = A newer version of TeamCraft was opened in another tab. Reload this tab to keep working; until then, changes here are not saved.
storage-not-saved = TeamCraft can't save data in this browser. Changes are lost if you reload this tab.
storage-reload = Reload
browser-unsupported = This browser is too old for TeamCraft or restricts what it needs (a private window, for example), so the app can stall here. Update your browser, or use the desktop app.
browser-unsupported-dismiss = Got it
release-ready = A new version of TeamCraft is ready.
release-too-old = This version of TeamCraft is no longer supported by the server (version { $version } or newer is needed).
release-data-too-new = This version of TeamCraft can’t read data saved by a newer version.
release-reload = Reload now
release-switch-failed = The new version has not started yet. Try again in a moment.
undo = Undo
undo-shortcut-hint = Undo with { $shortcut }
tray-show = Show window
tray-quit = Quit
tray-tooltip-unread = { $name }: { $count } unread
tray-status-available = Available
tray-status-offline = Appear offline
tray-pause-notifications = Pause notifications
tray-resume-notifications = Resume notifications
tray-call-minutes = { $minutes } min
tray-call-hours = { $hours } h { $minutes } min
tray-end-for-everyone = End for everyone…
tray-call-accept = Accept
tray-check-updates = Check for updates
menubar-about = About { $name }
menubar-services = Services
menubar-hide = Hide { $name }
menubar-hide-others = Hide Others
menubar-show-all = Show All
menubar-quit = Quit { $name }
menubar-file = File
menubar-close-window = Close Window
menubar-edit = Edit
menubar-undo = Undo
menubar-redo = Redo
menubar-cut = Cut
menubar-copy = Copy
menubar-paste = Paste
menubar-select-all = Select All
menubar-view = View
menubar-fullscreen = Toggle Full Screen
menubar-window = Window
menubar-minimize = Minimize
menubar-zoom = Zoom
menubar-help = Help

## Desktop updates (docs/updates.md)
update-state-idle = TeamCraft is up to date.
update-state-unchecked = Not checked for updates yet.
update-state-checking = Looking for a new version…
update-state-downloading = Downloading TeamCraft { $version }…
update-state-downloading-percent = Downloading TeamCraft { $version }… { $percent } %
update-state-installing = Installing TeamCraft { $version }…
update-installing = Installing { $version }…
update-downloading = Downloading…
update-downloading-percent = Downloading… { $percent } %
update-waiting-authorization = Waiting for authorization…
update-waiting-authorization-hint = Confirm in the system’s password dialog to install TeamCraft { $version }.
update-state-failed = The last update check failed: { $message }
update-off-policy = Your organization manages updates of this app.
update-off-machine = Updates are turned off on this computer.
update-off-preference = TeamCraft does not look for new versions.
update-off-not_configured = This build cannot update itself. New versions are on the releases page.
update-off-unpackaged = Development build: no updates.
update-ready = TeamCraft { $version } is ready.
update-ready-banner = TeamCraft { $version } is ready — restart to update.
update-ready-installed = TeamCraft { $version } is installed — restart to use the new version.
update-restart-short = Restart
update-available = TeamCraft { $version } is available.
update-restart = Restart to update
update-restart-after-call = Restart after the call
update-download = Download
update-later = Later
update-whats-new = What’s new
update-package-manager = Update it with your package manager:
update-package-kit = Update now
update-flatpak = Update it with Flatpak or your software center:
update-copy-command = Copy
update-command-copied = Copied
update-download-package = Download the new package
update-download-appimage = Download the new AppImage
update-add-repository = Add the repository for automatic updates
update-dismiss = Dismiss
update-too-old = This version of TeamCraft is too old for your organization. Please update to { $version } or later.
update-too-old-self = The update is on its way; restart when TeamCraft says it is ready.
update-too-old-elsewhere = Your IT department or software center provides the update.

## Window controls of the desktop app's own title bar
window-controls = Window
window-minimize = Minimize
window-maximize = Maximize
window-restore = Restore
window-close = Close

## Failed actions (an error toast) and the panic overlay
error-copy-details = Copy details
error-generic = That didn't work. Try again; if it keeps failing, copy the details for your admin.
area-load-failed = This part of the app could not be loaded. Check your connection, then try again. If it still fails, reload the app: a new version may have come out.
area-reload = Reload app
error-network = The server can't be reached. Check your connection and try again.
error-notification-not-allowed = Notifications are blocked for this app. Allow them in your browser's or system's settings, then try again.
error-notification-unsupported = This browser can't show notifications.
error-notification-refused = The system didn't show the notification. Check its notification settings, such as focus or do-not-disturb modes.
error-captive-portal = This network wants you to sign in first. Open a web page to sign in, then try again.
error-untrusted-certificate = The server's certificate isn't trusted. On a network that inspects encrypted traffic, use another network or ask your IT to install the company certificate on this device; if it happens everywhere, the server's certificate may be broken: tell your administrator.
error-not-space-member = This person isn't in the space yet. Invite them to the space first, then add them to the channel.
error-forbidden = You don't have permission for this. Ask an admin of the space or workspace.
error-signed-out = Your sign-in has expired. Sign in again, then try once more.
error-account-deactivated = Your account is deactivated. Ask an admin to reactivate it.
error-no-role-left = Your account has no TeamCraft role any more. Ask an admin to give you one, then sign in again.
error-device-binding-required = This server only accepts sign-ins bound to your device. Sign in again; if that doesn't help, update the app or tell your administrator.
error-proof-refused = The server refused this device's proof of who it is. A proxy may change requests, or the server may not know this address: tell your administrator.
error-rate-limited = Too many requests at once. Wait a moment and try again.
error-invite-already-open = An invitation for this address is already open. Send it again or revoke it under People, Invitations.
error-too-large = That is too large for the server. Try something smaller.
error-attachment-gone = This file is no longer available.
error-server-trouble = The server has a problem right now. Try again in a few minutes.
error-conflict = Someone changed this at the same time. Look at the current state and try again.
error-caldav-not-allowed = Your organization doesn't allow calendar apps for this.
error-email-reminders-off = E-mail reminders are turned off for this workspace.
error-email-reminders-no-mail-server = This server doesn't send e-mail, so e-mail reminders can't be sent.
error-email-reminders-no-address = Your account has no e-mail address for e-mail reminders.
error-email-reminder-limit = You have too many e-mail reminders waiting. Remove some, or use app notifications.
error-not-found = This doesn't exist any more. It may have been deleted or moved.
error-call-not-running = No call is running in this meeting any more.
error-meeting-gone = This meeting no longer exists. It may have been cancelled or removed.
panic-title = Something went wrong
panic-body = The app ran into an error and has to be reloaded. What you were typing just now may be lost.
panic-reload = Reload
panic-details-label = Technical details for your admin (version and where the error happened)

## One active tab (#744)
tab-elsewhere-title = TeamCraft is already open in another tab
tab-elsewhere-body = Use it here instead? The other tab becomes inactive.
tab-moved-title = TeamCraft was opened in another tab
tab-moved-body = This tab is inactive now. Use it here to continue in this tab.
tab-call-title = A call is running in the other tab
tab-call-body = Using TeamCraft here ends the call there.
tab-timed-out = The other tab didn’t respond. Try again.
tab-use-here = Use here
tab-end-call-use-here = End call and use here
tab-cancel = Cancel
tab-close = Close
tab-close-hint = You can close this tab now.

# Errors at a form field (forms.md)
form-error-name = Enter a name.
channel-name-error-bidi = Remove the character that changes the writing direction.
channel-name-error-control = Remove the line break or control character.
channel-name-error-invisible = Remove the invisible character, such as a zero-width space.
channel-name-error-refused = Use a name without invisible, control or direction-changing characters.
error-last-channel-admin = Make someone else channel admin in the channel's settings first, or delete the channel.
error-cannot-sponsor-guests = This person can't sponsor guests in this space. Choose an active member who may invite guests there.
error-guest-sponsor-changed = Someone else changed the sponsor of these guests in the meantime. Check the list and try again.
reminder-error-text = Enter a text.
reminder-error-text-long = Use at most 500 characters.
reminder-error-past = Pick a time in the future.
reminder-error-far = Pick a time within the next year.
reminder-error-many = You have 100 open reminders. Delete some first.
reminder-error-message = The message isn't available on this device.
error-not-the-shown-key = The security key changed again. Compare the new one.
error-recovery-key-not-current = This recovery key doesn't match the account's current recovery kit. Try another device or your passphrase.
error-org-recovery-code = The code doesn't match. Have it read out again. If it still doesn't match, deny the request.
error-org-recovery-closed = This request is no longer open.
error-org-recovery-no-share = This device has no key share, so it can't approve.
error-org-recovery-not-covered = The security policy doesn't allow recovery for this account.
error-org-recovery-too-few-admins = Not enough admins have a device that can hold a key share.
roster-recovery-renewal = The organization's recovery key was used and has to be renewed.
roster-recovery-request = { $name } is waiting for account recovery.
roster-recovery-open = Open security policy
error-must-update = { $name } has to update TeamCraft before they can be added to this channel.
error-not-set-up = { $name } has to sign in to TeamCraft first.
error-calendar-limit = The server's limit is reached.
error-role-change-not-confirmed = The role changed, but this device couldn't confirm it for the channel's members, so their apps don't count it yet. A workspace admin who is in this channel can.
error-handover-not-confirmed = The account is deleted. The new channel admin in { $channels } couldn't be confirmed for the channel's members, so their apps don't count the role yet. A workspace admin who is in the channel can confirm it.
error-channel-roles-disputed = Not approved: members' apps show different roles for this channel, and signed entries prove it. A workspace admin can check the roles here; until then you can only decline.
error-last-member = Nobody else is in this channel, so leaving deletes it. Choose Leave in its menu to confirm.
error-import-in-progress = An import is running into this channel. Delete it once the import is done.
error-legal-hold = This conversation is under legal hold. It can be deleted once an owner releases the hold.
error-space-has-hidden-channels = This space holds private channels you aren't in. Ask a workspace admin to delete it.
error-channel-needs-admin = This channel has no admin. A workspace admin assigns one before it can be restored.
error-not-a-channel = This only works for channels, not for direct messages.
deletions-suspect = The server says { $count } of your conversations were deleted at once. Those an administrator signed for are gone from this device; the others are hidden, and their messages stay here for now. Tell your administrator.

app-link-title = Open this link?
app-link-foreign-add = You didn't enter this server: a link brought you here, and this app has no account yet. Signing in gives this server access to your account, so sign in only if you trust it. Otherwise open the link in the browser.
app-link-foreign-other = This link leads to another server, not the one this app is signed in to. The app holds one account at a time, so it can only open this link in the browser.
app-link-web-only = This link only works in the browser.
app-link-sign-in = Sign in there
app-link-open-browser = Open in browser
open-in-app = Open in the app
open-in-app-text = Open TeamCraft in the app for better integration
tray-custom-status = Set a custom status…
tray-new-message = New message…

guest-notice-self = Your guest access to { $space } ends on { $date }. Ask the person who invited you to extend it.
guest-notice-others = { $count ->
    [one] The access of one guest ends soon.
   *[other] The access of { $count } guests ends soon.
}
guest-notice-show = Show
guest-notice-hide = Hide
guest-notice-row = { $name } in { $space }, until { $date }
guest-notice-extend = { $count ->
    [one] { $count } more day
   *[other] { $count } more days
}
guest-notice-extend-until = Until { $date }
guest-notice-new-sponsor = You are now the sponsor of { $what } in { $space }.
guest-sponsor-guests = { $count ->
    [one] { $count } guest
   *[other] { $count } guests
}
guest-sponsor-invitations = { $count ->
    [one] { $count } open guest invitation
   *[other] { $count } open guest invitations
}
guest-sponsor-both = { $guests } and { $invitations }

# Words of the administration side that the rest of the app shows too (a banner, an error toast, a
# disabled entry): not in admin.ftl, whose file only the console loads (#1462).
admin-soon = Not available yet
admin-error-cannot-delete-self = You can't delete your own account.
admin-error-last-admin = The workspace needs another active admin before this account can be deleted.
admin-error-last-owner = This change would leave the workspace without an owner, and nobody could manage it again. Add the new owner first, then remove the old one.
admin-integrations-copy = Copy
announcement-dismiss = Dismiss the announcement
roster-signing-contradictory = What the identity provider or the server says about { $names } doesn't match what the owners signed. Look at it under Security.
roster-signing-provider-changed = This app's sign-in comes from another identity provider than the workspace trusts, so roles aren't changed by themselves. Check it under Security.
roster-signing-account-mismatch = The owners signed another identity provider account for you than the one you sign in with, so colleagues' apps can't confirm your key. Ask an owner to correct it.
roster-standing-expired-ask = No owner signed the admin roster within 30 days, so admin rights are paused on every app. An owner ({ $owners }) only needs to open TeamCraft on a device with their keys.
roster-standing-expired-ask-unnamed = No owner signed the admin roster within 30 days, so admin rights are paused on every app. An owner only needs to open TeamCraft on a device with their keys.
roster-standing-open = Open owners
roster-standing-waiting = Your admin role isn't in force yet. It will be as soon as an owner's app has been open; there's nothing you need to do.
channel-roles-alarm-banner = This device and another member's see different roles in { $channel }: the server may be showing people different lists. Look at the channel's members.
channel-roles-alarm-banner-unnamed = This device and another member's see different roles in a channel: the server may be showing people different lists.

## Resetting a person's encryption (docs/e2ee.md §6.7)
reset-own-code = Your encryption was reset. To get back into your chats, call an administrator and read out this code: { $code }
error-reset-not-allowed = You can't reset this person's encryption. Admins and owners can only be reset by an owner, and nobody resets themselves.
error-reset-nothing = This person has no encryption to reset. They set it up at their next sign-in.
error-reset-key-not-trusted = This person's key changed and your app doesn't trust the new one yet. Open the direct message with them and compare the key first.
error-reset-not-open = The reset has moved on or was canceled. Look at the person's page again.
error-reset-code = The code doesn't match. Have it read out again. If it still doesn't match, don't confirm the key.
error-reset-running = Your IT department is resetting your account right now. Try again in a few minutes.
error-reset-sign-in = Your account was reset. Sign out and sign in again to set up the app.
