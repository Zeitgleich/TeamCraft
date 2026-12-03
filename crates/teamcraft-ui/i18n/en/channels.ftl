# TeamCraft UI – English (source language)
# Spaces and channels: settings, members, joining, browsing, integrations and their log.

## Compact layout (phones): bottom navigation, back, menus; calls in the browser
conversation-more = More
conversation-bell = Notifications for this conversation
conversation-search = Search in conversation ({ $shortcut })
conversation-mute = Mute this conversation
conversation-unmute = Unmute this conversation

## Channel
channel-region-label = Channel { $name }
channel-empty = Say hello and get the conversation going.
channel-empty-title = No messages yet
channel-tabs = Conversation views
channel-tab-messages = Messages
channel-tab-files = Files & links
channel-tab-notes = Notes

## A channel's shared notes (Notes tab)
canvas-page-label = Shared notes
canvas-mention-picker = People to mention
canvas-toolbar = Formatting
canvas-kind-paragraph = Text
canvas-kind-bullet = Bulleted list
canvas-kind-numbered = Numbered list
canvas-kind-check = Checklist
canvas-undo = Undo
canvas-redo = Redo
canvas-link-remove = Remove link
canvas-check-label = Done
canvas-placeholder = Write notes for this conversation. Start a line with # for a heading, - for a list, [] for a checklist or > for a quote.
canvas-encrypted = Everyone in this conversation sees and edits these notes; they are end-to-end encrypted like its messages.
canvas-read-only = You can read them; only members who may post here can change them.
canvas-loading-history = Loading earlier changes…
canvas-history-failed = Some earlier changes could not be loaded yet.
canvas-empty-title = No notes yet
canvas-empty = Everyone who may post here can write notes for the whole conversation.
canvas-history = Version history
canvas-history-close = Back to the notes
canvas-history-note = The versions this device received, with who made them and when. Restoring one makes it the current notes again, as a new change everyone gets.
canvas-history-empty = This device holds no versions of these notes yet.
canvas-history-current = Current
canvas-history-preview = The notes in this version
canvas-history-restore = Restore this version
canvas-history-someone = Someone
canvas-kind-file = File
canvas-insert-file = Add a file from this conversation
canvas-move-up = Move block up
canvas-move-down = Move block down
canvas-move-handle = Move block
canvas-move-handle-hint = Drag to move the block, or use the up and down arrow keys
canvas-moved = Moved to position { $position } of { $count }
canvas-file-missing = Not on this device: the message with this file is missing or was deleted.
canvas-file-picker-note = The file stays in the conversation, end-to-end encrypted as before; the notes show it from there.
canvas-file-picker-loading = Loading the conversation's files…
canvas-file-picker-empty = No files here yet. Send one in the conversation, then add it here.
canvas-file-picker-more = Show more
canvas-pages = Pages
canvas-page-first = Notes
canvas-page-untitled = Untitled
canvas-page-new = New page
canvas-pages-full = Notes have at most { $count } pages. Delete one to add another.
canvas-page-rename = Rename page
canvas-page-delete = Delete page
canvas-page-name = Name
canvas-page-name-empty = Enter a name for the page.
canvas-page-create = Create
canvas-page-delete-title = Delete “{ $title }”?
canvas-page-delete-body = The page is deleted for everyone in the conversation, with its version history.
canvas-page-delete-confirm = Delete page
canvas-page-needs-update = This page needs a newer version of TeamCraft on this device to be edited.
canvas-open-by = { $count ->
    [one] { $names } has this page open
   *[other] { $names } have this page open
  }
canvas-editing = { $count ->
    [one] { $names } is editing
   *[other] { $names } are editing
  }
members-button-label = { $count ->
    [one] Show members, { $count } member
   *[other] Show members, { $count } members
  }
members-title = Members
members-loading = Loading members
members-empty-title = No members yet
members-empty = People added to this conversation show up here.
members-panel-label = Channel members
members-count = { $count ->
    [one] { $count } member
   *[other] { $count } members
  }
bookmarks-label = Channel bookmarks
bookmarks-add = Add bookmark
bookmarks-add-soon = Bookmarks can't be edited yet

## Messages
system-joined = { $name } joined the channel.
system-left = { $name } left the channel.
system-topic-changed = { $name } changed the topic to "{ $topic }".
system-renamed = { $name } renamed the channel to { $channel }.
log-level-debug = DEBUG
log-level-info = INFO
log-level-warn = WARN
log-level-error = ERROR
log-copy-line = Copy line

## Administration
retention-days = Days
retention-messages = Messages
retention-pinned = Keep pinned messages
retention-actions = Actions

## Device approval, linking and key changes
leave-pending = Leaving this conversation. It finishes when a member's device has removed you from the encrypted group.
leave-failed = Leaving this conversation failed: the server refused it.
removal-pending = Removing { $name } from this conversation.
removal-failed = Removing { $name } failed: the server refused it.
removal-retry = Retry
removal-unconfirmed = Your removal of { $name } from #{ $channel } isn't confirmed: the server lists them again or someone may have added them back.
removal-unconfirmed-remove = Remove again
removal-unconfirmed-keep = Keep them

## First-run key setup
# ---- Meetings ----
external-badge = External people
external-badge-detail = This conversation includes people from outside your organization.

# Workspace management
space-new-title = New space
space-name = Name
space-description = Description
space-color = Color
space-color-reset = Default color
space-image = Picture
space-image-hint = Shown in the space list instead of the initials. PNG, JPEG or WebP; you choose the square after picking it.
space-image-upload = Upload picture
space-image-change = Change picture
space-image-remove = Remove picture
space-image-uploading = Saving the picture…
space-image-size = That picture is too large.
space-image-unreadable = The picture could not be read.
space-image-forbidden = You are not allowed to change the picture.
space-image-failed = The picture could not be saved. Try again.
space-image-offline = No connection to the server. Try again when you are online.
space-image-demo = The demo keeps no pictures; with a server, this one would be saved now.
channel-image = Picture
channel-image-hint = Shown for this channel in its settings. PNG, JPEG or WebP; you choose the square after picking it.
space-open = Anyone in the workspace can join
space-settings-title = Space settings
space-categories = Categories
space-category-new = New category
space-category-rename = Category name
space-category-delete = Delete category
space-archive-action = Archive this space
space-settings-read-only = Only space admins can change this.
space-join-policy = Who can join
space-join-open = Open
space-join-open-hint = Everyone in the organization can find the space and join it.
space-join-invite-only = Invite only
space-join-invite-only-hint = Only people who are added or invited see the space.
space-members-filter = Find a member
space-members-read-only = Space admins add, remove and change members.
space-members-loading = Loading members…
space-members-hidden = Only members of the space see who is in it.
space-invites-pending = Pending invitations
space-removals-pending = Removal pending
space-removals-pending-hint = Removed from the space, but still in its team calendars' encryption until a workspace owner's or admin's app takes them out.
space-invite-revoke = Withdraw
space-invite-resend = Send again
space-invite-mail-unsent = The invitation was created, but the e-mail could not be sent. Resend it later.
space-role = Role
space-role-member = Member
space-role-admin = Space admin
space-role-guest = Guest
space-member-remove-confirm = Remove { $name } from the space? They also leave its channels and can no longer read new messages there.
space-member-integration = Integration
space-member-integration-hint = A bot account of an integration. Add or remove it in a channel's settings under Integrations.
space-categories-hint = Categories group the channels in the sidebar for everyone in the space.
space-channels = Channels
space-archive-hint = Archiving a space archives its open channels with it: they become read-only and leave the sidebar. Members, history and encryption stay as they are. Restoring the space brings back exactly the channels the archive took along; channels archived before stay archived.
space-archive-confirm = Archive this space for everyone?
channel-new-title = New channel
channel-name = Name
channel-topic = Topic
channel-private = Private (invitation only)
channel-category = Category
channel-uncategorized = No category
channel-history = What new members can read
history-default = Workspace default
history-from-join = Only messages from when they join
history-full = The full history
channel-settings-title = Channel settings
channel-missing = This channel is not available.
channel-move-category = Move to category
channel-privacy = Privacy
channel-privacy-hint-public = Anyone in the space can find and join this channel.
channel-privacy-hint-private = Only invited people can see this channel.
channel-make-private = Make private
channel-make-public = Make public
channel-make-private-confirm = Make this channel private? People who are not members lose access.
channel-make-public-confirm = Make this channel public? Anyone in the space can join and read new messages.
channel-archive = Archive
channel-archive-action = Archive this channel
channel-roles-hint = Admins manage members, roles and settings. Moderators remove members and delete messages.
channel-roles-read-only = Only channel admins change roles.
channel-roles-review-title = Check this channel's roles
channel-roles-review-hint = This device or a member's can't vouch for every role here, or the member list shows one nobody confirmed. You can check them if you want to: what you confirm counts on every member's device. Chat isn't affected.
channel-roles-review-hint-quiet = You can check this channel's roles if you want to: what you confirm counts on every member's device.
channel-roles-review-asked = Asked for by: { $names }. Their app says it can't vouch for these roles.
channel-roles-review-action = Check roles
channel-roles-review-confirm = Confirm exactly these roles
channel-roles-review-new = New
channel-roles-review-new-hint = New: only the server says this person has this role. Make sure it's right, and that the name is who you think it is.
channel-roles-review-knows-none = This device knows no signed roles for this channel. Anybody who holds one elsewhere and isn't on this list would lose it, and can't be named here.
channel-roles-review-key-changed = Key changed
channel-roles-review-key-changed-hint = Key changed: this device saw another security key for this person than the signed roles name. That's normal after they set up their account again; if they didn't, ask them before you confirm.
channel-roles-review-key-uncheckable = Can't check
channel-roles-review-uncheckable-refused = This device can't check that the security key of somebody marked here is really theirs: only the server says so. A workspace admin who is in this channel can confirm these roles, once that person is in its encryption group.
channel-roles-alarm = This device and another member's see different roles for this channel: the server may be showing people different lists. Chat isn't affected, and deleting this channel takes the retention on this device. Tell a workspace admin, who can check the roles here.
channel-roles-review-dropped = Confirming takes a role from or lowers the role of: { $names }. Only the server's list says so, so make sure that's right.
channel-roles-review-unknown = Unknown person
channel-roles-review-unknown-refused = The member list doesn't say who somebody here is, so these roles can't be confirmed. Try again once the list has loaded.
channel-roles-review-changed = The channel's roles changed while you were looking, and nothing was confirmed. Check them again.
channel-roles-review-no-admin = A channel needs an admin. Give somebody the admin role first.
channel-settings-read-only = Only channel admins can change this.
channel-role = Role
channel-role-admin = Channel admin
channel-role-moderator = Moderator
channel-role-member = Member
channel-role-appointed-by = Appointed by
channel-role-appointer-owner = (workspace owner)
channel-role-appointer-workspace-admin = (workspace admin)
channel-role-appointer-channel-admin = (channel admin)
channel-role-appointed-by-owner-unnamed = Appointed by a workspace owner
channel-role-appointed-by-workspace-admin-unnamed = Appointed by a workspace admin
channel-role-appointed-by-channel-admin-unnamed = Appointed by a channel admin
role-change-confirm = Change the role of { $name } to { $role }?
channel-archive-hint = Archived channels are read-only. Admins can restore them.
channel-archive-confirm = Archive this channel for everyone?
channel-restore-action = Restore this channel
channel-restore-hint = This channel is archived and read-only. Restoring it lets its members write again.
channel-restore-confirm = Restore this channel for everyone?
channel-delete = Delete
channel-delete-action = Delete this channel
channel-delete-hint = Deletes the channel for everyone, with its messages and files, also on their devices.
channel-delete-confirm = Delete this channel for everyone? All members lose this channel and its messages and files. This can't be undone.
channel-delete-name-stale = The name shown isn't the one members' apps hold for this channel, so their devices keep its messages for 30 days before removing them.
channel-delete-named-by-founder = { $name } named this channel when creating it.
channel-delete-renamed-by-workspace = Last renamed by { $name }, as a workspace admin.
channel-delete-renamed-by-channel-admin = Last renamed by { $name }, as a channel admin.
channel-delete-renamed-by-member = Last renamed by { $name }, as a member, so members' devices keep its messages for 30 days before removing them.
channel-delete-renamed-by = Last renamed by { $name }.
channel-name-stale = Name not confirmed
channel-name-stale-hint = Members' apps hold another name for this channel: this one was changed on the server only, or by an app that couldn't confirm it.
channel-anchor-forked-founding = Your devices have seen two different foundings of this channel: someone may have set up a copy of its encrypted group. Until that is settled, it confirms neither who founded the channel nor its name on your devices.
channel-anchor-forked-properties = Your devices have seen two different names or spaces of this channel at the same step: someone may have set up a copy of its encrypted group. A later rename or move settles it; until then it confirms neither the name nor the space on your devices.
channel-anchor-forked = Your devices disagree about this channel's encrypted group, and a newer app can say more. Until then it confirms neither who founded the channel nor its name on your devices.
space-delete-action = Delete this space
space-delete-hint = Deletes the space and all of its channels for everyone, with their messages and files, also on their devices.
space-delete-confirm = Delete this space for everyone? Channels that go with it: { $count }, with their messages and files, for all their members. This can't be undone.
space-delete-listing = Listing the channels…
space-delete-channels = Channels that go with the space
space-delete-named-by-founder = Named by { $name }, who created it
space-delete-renamed-by-admin = Last renamed by { $name }, an admin
space-delete-renamed-by-member = Last renamed by { $name }, a member
space-delete-member-name-kept = A member chose this name, so its members' devices keep its history for a while before it goes.
space-delete-unconfirmed-may-be-kept = Members' devices may keep this channel's history for a while: this device can't confirm its name and space.
channel-add-people = Add people
channel-pick-person = Choose a person
channel-share-history = Share the earlier history with them
channel-share-history-on = They can read everything posted so far.
channel-share-history-off = They only see messages from when they join.
channel-add = Add
channel-add-chosen = People to add
channel-already-member = Already in the channel
channel-add-joins-space = People who are not in the space yet join it as members first.
channel-add-space-only = Only people in the space can be added. Space admins can bring others in:
browse-title = Browse channels
browse-filter = Find a channel
browse-archived = Show archived channels
browse-empty = No channels found.
browse-open = Open
browse-join = Join
browse-join-admin = Join as admin
browse-join-admin-hint = A private channel: you join as workspace admin, and its members see that you joined.
browse-join-ask = Ask to join
browse-join-ask-hint = A private channel: its owners decide whether you join as workspace admin, and its members see when you do.
browse-join-requested = Requested
browse-join-requested-hint = The channel's owners decide. The request expires if nobody does.
browse-join-withdraw = Withdraw
browse-leave = Leave
invite-title = Invite people
invite-role = Invite as
invite-role-member = Member: sees the space's public channels
invite-role-guest = Guest: sees only what they are added to
invite-guests-only = You can invite guests to this space. Space admins add members.
invite-link-only = Only space admins can add people to this space. Share the link below: anyone in your organization can join this open space with it.
invite-from-directory = People in your organization
invite-chosen = People to invite
invite-nobody-found = Nobody found. People who have never signed in can be invited by e-mail.
invite-by-email = Invite by e-mail
invite-email-placeholder = name@example.com, …
invite-email-hint = For people without an account yet. They get an e-mail and join the space when they first sign in.
invite-email-invalid = Please check these addresses: { $addresses }
invite-email-too-many = At most { $max } addresses at a time.
invite-email-refused = The server refused these addresses. Check them and send again.
invite-email-already-open = An invitation for one of these addresses is already open in this space. Find it under People, Invitations, to send it again or revoke it.
invite-message = Personal message (optional)
invite-message-hint = Added to the invitation e-mails.
invite-done = { $count ->
    [one] { $count } person invited.
   *[other] { $count } people invited.
  }
invite-mail-unsent = { $count ->
    [one] The invitation was created, but its e-mail could not be sent. Send it again from the member list of the space.
   *[other] { $count } invitations were created, but their e-mails could not be sent. Send them again from the member list of the space.
  }
invite-link = Space link
invite-link-copy = Copy link
invite-link-copied = Copied
invite-link-hint = Anyone in your organization who opens this link can join this open space.
space-missing = This space is not available.
invite-send = Send invitation

# Workspace system messages
ws-member-added = { $by } added { $name }
ws-member-added-history = { $by } added { $name } and shared the earlier history
ws-member-removed = { $by } removed { $name }
ws-archived = { $by } archived this channel
ws-unarchived = { $by } restored this channel
ws-made-private = { $by } made this channel private
ws-made-public = { $by } made this channel public

# The server reports the change; no member's announcement named who made it (issue #818).
ws-archived-unattributed = This channel was archived
ws-unarchived-unattributed = This channel was restored
ws-made-private-unattributed = This channel was made private
ws-made-public-unattributed = This channel was made public
ws-pinned = { $by } pinned a message
ws-admin-joined = { $name } joined this channel as a workspace admin
ws-admin-joined-approved = { $name } joined this channel as a workspace admin, approved by { $by }
ws-admin-joined-added = { $name } joined this channel as a workspace admin, added by { $by }
# A device added back into a strict channel tells who is new or gone since its last tree
# (e2ee.md §4.6.2, "Falling out in a strict channel").
ws-joined-while-away = { $name } joined while this device was out of the channel
ws-gone-while-away = { $name } was no longer in the channel when this device came back
log-toolbar-label = Log view options
log-mode-log = Log
log-mode-chat = Chat
log-filter-level = Minimum level
log-filter-text = Filter log text
log-follow = Follow
log-filter-none = No log entries match the filter.
log-filter-truncated = Showing the newest { $count } matching entries.

# Bookmarks
bookmarks-edit = Edit bookmarks
bookmarks-edit-title = Bookmarks
bookmarks-emoji = Emoji
bookmarks-title = Title
bookmarks-url = Link
bookmarks-up = Move up
bookmarks-down = Move down
bookmarks-remove = Remove bookmark
bookmarks-error-title = Enter a title.
bookmarks-error-url = Enter a link that starts with https:// or http://.

## Activity, last seen and call history
join-requests-title = Requests to join
join-request-summary = { $name } asks to join { $channel } as a workspace admin
join-request-summary-here = { $name } asks to join as a workspace admin
join-request-hint = Approving lets them read what is posted from now on, as joining by themselves would. Everybody in the channel sees that a workspace admin joined.
join-request-hint-history = Approving lets them read the earlier history too. Everybody in the channel sees that a workspace admin joined.
join-request-share-history = Also share the earlier history
join-request-not-admin = The signed roster on this device doesn't list them as a workspace admin, so you can only decline.
join-request-owner-not-signed = Other members wouldn't accept an admin you let in: this device can't confirm your owner role in this channel. Another channel owner or a workspace admin can approve, or set your role again. Until then you can only decline.
join-request-roles-disputed = Members' apps show different roles for this channel, and signed entries prove it: your own role may have changed without this device being told. Approving waits until a workspace admin has checked the roles here. Until then you can only decline.
join-request-approve = Approve
join-request-decline = Decline

# Spaces: moving channels, muting, scoped search, grouped sidebar, channel retention
ws-moved = { $by } moved this channel to { $space }
ws-moved-unnamed = { $by } moved this channel to another space
ws-moved-unattributed = This channel was moved to { $space }
ws-moved-unnamed-unattributed = This channel was moved to another space
channel-move-space = Move to another space
channel-move-space-hint = Members, history and encryption stay as they are. Only the space the channel is listed in changes.
channel-move-space-choose = Choose a space…
channel-move-space-action = Move channel
channel-move-space-confirm = Move this channel? Everyone in it must already be a member of the new space; the admins of that space manage it from then on.
retention-channel-title = Message retention
retention-channel-hint = Messages older than this, or beyond this count, are deleted for everyone. Leave both fields empty to follow the defaults of the space and the workspace.
retention-channel-effective = In effect: { $value }.
retention-channel-limit = Administrators allow at most { $value }.
retention-channel-saved = Retention saved.
retention-unlimited = keep everything
retention-summary-days = { $days } days
retention-summary-messages = the last { $count } messages
retention-summary-both = { $days } days or the last { $count } messages, whichever is stricter
retention-error-number = Enter whole numbers only.
retention-error-positive = Values must be greater than zero.
retention-error-refused = The server refused this setting. It may exceed the limit set by the administrators, or you may not manage this channel.
space-notifications = Notifications
space-mute-label = Mute this space
space-mute-hint = Its channels stop notifying, unless you set a notification level for a channel itself.
space-mute = Mute { $name }
space-unmute = Unmute { $name }

## Daily-use improvements (docs/ux-backlog.md)
channel-left-toast = You left { $name }

## Getting started (empty workspace)
space-join = Join
spaces-browse-title = Browse spaces
spaces-browse-filter = Find a space
spaces-browse-open = Open spaces you can join
spaces-browse-open-none = There are no open spaces to join.
spaces-browse-mine = Your spaces
spaces-browse-mine-none = You are not in any space yet.
spaces-browse-invite-only-hint = Invite-only spaces show up here as soon as someone invites you.

## Failed actions (an error toast) and the panic overlay
error-admin-join-request-gone = This request is no longer open: it was decided on another device or by another owner, withdrawn, or it expired.
error-admin-join-request-too-soon = You asked to join this channel recently, and that request was declined or withdrawn. You can ask again once it would have expired.
error-guest-dm-not-allowed = Guests can't start conversations on their own. You can answer as soon as someone writes to you first.
error-recovery-passphrase-not-allowed = Your organization allows only recovery kits, no passphrases. Create a recovery kit instead.

## Settings: sections, search and rows (#327)
# Files view and setup checklist (issue #301)
channel-kind = Channel type
channel-mode = Mode
channel-mode-normal = Normal
channel-mode-log = Log channel
channel-mode-normal-hint = A normal channel for conversation. Bots can post here too.
channel-mode-log-hint = Machine output: shown as a log, kept for the log retention period, and pushes only for mentions.
channel-mode-public-hint = Make the channel private to use it as a log channel.
channel-bots = Bots in this channel
channel-bots-none = No bots yet.
channel-bots-add = Add a bot
channel-bots-search = Search bots by name
channel-bots-hint = A bot reads and writes like a member but sees only what is written after it joined. Admins create bots in the admin console.
channel-bots-add-button = Add
channel-bots-remove = Remove
channel-bots-remove-confirm = Remove bot
channel-sources = Sources
channel-sources-none = No sources yet.
channel-sources-added-by = Added by { $name } on { $date }
channel-sources-revoke = Revoke
channel-sources-revoke-confirm = Revoke source
channel-sources-rename = Rename
channel-sources-rename-save = Save name
channel-sources-rename-hint = Messages sent from now on show the new name. Earlier messages keep theirs.
channel-sources-picture = Source picture
channel-sources-picture-set = Set picture
channel-sources-picture-change = Change picture
channel-sources-picture-remove = Remove picture
channel-sources-picture-too-large = This picture stays too large even when scaled down. Pick a simpler one.
channel-sources-name = Source name
channel-sources-name-placeholder = e.g. ci or nas-logs
channel-sources-name-invalid = Enter a name of up to { $max } characters, on one line.
channel-sources-kind = Kind
channel-sources-kind-webhook = Webhook
channel-sources-kind-log = Log lines
channel-sources-kind-other = Other
channel-sources-danger-alert = Attachments marked "danger" mention people
channel-sources-add = Add source
channel-sources-hint = Point Grafana, CI or journalctl at the bridge. A new source reaches the bridge as an encrypted message in this channel; there is nothing to configure or restart.
channel-sources-needs-bot = Add a bot to this channel first: the bridge learns about sources from the channel.
channel-sources-admins-only = Only workspace admins can add sources for now: the bridge trusts their signed role and doesn't read channel roles yet.
channel-sources-ask-admins = Only workspace admins can add sources for now: the bridge trusts their signed role and doesn't read channel roles yet. Ask { $admins }.
channel-sources-no-random = No random source is available, so no token could be made. Try another browser.
channel-sources-created = { $name } is ready. Copy its address now: it is shown only once.
channel-sources-url = Address
channel-sources-example = Example
channel-sources-shown-once = The address contains the source's secret token. Anyone who has it can post into this channel, so keep it private. To replace it, revoke the source and add a new one.
channel-sources-done = Done
channel-sources-bridge = Where the bridge runs
channel-sources-bridge-instance = On this server
channel-sources-bridge-loopback = On its own machine
channel-sources-bridge-instance-hint = The bridge runs beside the server (deployment option teamcraft_bridge); producers post to this server's address.
channel-sources-bridge-loopback-hint = The bridge runs next to the producers and listens on its default local address. Use the bridge's own address if you opened its listener.
channel-sources-bridge-configured = At the configured address
channel-sources-bridge-configured-hint = The bridge runs on its own host and producers post to { $url }, the address the admins set.

inactivity-notice-quiet = Nobody has written in this channel for a while.
legal-hold-notice = This conversation is under legal hold ({ $reference }). Retention doesn't delete its messages and files, it can't be deleted, and a message you delete stays on the server, hidden, until the hold is released.
inactivity-notice-archive-on = Nobody has written in this channel for a while. It is archived on { $date } unless somebody writes in it or keeps it open.
inactivity-notice-archived = This channel was archived automatically because it was quiet.
inactivity-notice-delete-on = This channel was archived because it was quiet. It is deleted on { $date } unless somebody restores it or postpones the deletion.
inactivity-notice-kept-open = This channel is kept open until { $date }.
inactivity-notice-keep = Keep open
inactivity-notice-postpone = Postpone deletion

## Strict channels (e2ee.md §4.6.2): only signed admins change a private channel's members.
channel-strict-title = Member changes
channel-strict-on = Only the channel's admins and workspace admins change members
channel-strict-off = Every member's app accepts member changes from any member
channel-strict-hint = When this is on, every member's app checks each change to the members itself: only the channel's admins add and remove people, moderators only remove members, and workspace owners and admins keep both. Nobody else, and not the server, can add someone. It doesn't stop members from passing on what they can read.
channel-strict-public-hint = Turn member changes by admins only off before making this channel public.
channel-strict-role-admin = Admin
channel-strict-role-moderator = Moderator
channel-strict-turn-on = Turn on
channel-strict-turn-on-confirm = Turn on admin-only member changes? The people listed above lose what is named next to them. Only the channel's admins or a workspace owner or admin can turn it off again.
channel-strict-turn-off = Turn off
channel-strict-turn-off-confirm = Turn off admin-only member changes? Any member's app can then add and remove people again.
channel-strict-ask-workspace-admin = Only workspace owners and admins can turn this on. Ask one of them.
channel-strict-nobody-loses = Nobody who changes members today loses that.
channel-strict-losses = Who loses what when it is on:
channel-strict-loses-changing = can no longer add or remove people
channel-strict-loses-adding = can only remove members, not add anyone
channel-strict-make-admin = Make admin
channel-strict-needs-admin = Give at least one person in the channel the admin role first.
channel-strict-ask-hint = First every device in the channel has to be ready. Nothing changes for anyone yet.
channel-strict-ask = Check devices
channel-strict-waiting = { $count ->
    [0] Waiting for the devices to get ready.
    [one] { $count } device is on an older version or hasn't been online.
   *[other] { $count } devices are on an older version or haven't been online.
  }
channel-strict-refreshing = { $count ->
    [one] { $count } device is getting ready.
   *[other] { $count } devices are getting ready.
  }
channel-strict-blocker-device = a device on an older version or not online
channel-strict-remove-device = Remove device
channel-strict-remove-device-confirm = Remove this device of { $name } from the channel? Their other devices stay. They can add it back once it is updated.
channel-strict-stopped = A change to this channel's members was refused. Messages still reach the people who were in it. An admin has to decide.
channel-strict-continue = Continue
channel-strict-remove-and-continue = Remove { $name } and continue
channel-strict-remove-and-continue-confirm = Remove { $name } from the channel and continue? Their change is dropped.
channel-strict-rejoin-waiting = This device left the channel and waits for an admin to add it back.
channel-strict-rejoin-due = { $name } wants to add this device back. No admin of the channel did. Check who is in it before you join.
channel-strict-rejoin-joined = New since this device left: { $names }
channel-strict-rejoin-gone = Gone since this device left: { $names }
channel-strict-rejoin = Join
channel-strict-rejoin-accepted = This device joins with the next invitation back.
channel-strict-someone = Someone
