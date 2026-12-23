# TeamCraft UI – English (source language)
# The admin console: people, permissions, policies, the roster, the instance, audit, announcements.

## Administration
admin-title = Administration
admin-nav-label = Administration sections
admin-nav-search = Find a setting, person or channel
admin-nav-search-placeholder = Find a setting, person or channel
admin-nav-no-match = Nothing found. Try another word, such as “mail” or “guests”, or part of a name.
admin-nav-finding = Looking for people and channels…
admin-nav-found-people = Matching people
admin-nav-found-channels = Matching channels
admin-nav-found-person = Person
admin-group-overview = Overview
admin-group-people = People
admin-group-conversations = Conversations
admin-group-security = Security and data
admin-group-appearance = Appearance
admin-group-server = Server
admin-group-integrations = Integrations
admin-nav-health = System health
admin-nav-health-keywords = overview status alerts backups checks attention identity provider sync scim
admin-nav-users = Users and guests
admin-nav-users-keywords = accounts members devices deactivate delete recovery invite guests
admin-nav-people = Directory
admin-nav-people-keywords = profile fields names statuses notifications defaults directory
admin-nav-permissions = Roles and permissions
admin-nav-permissions-keywords = roles rights moderators who may allowed
admin-nav-channels = Spaces and channels
admin-nav-channels-keywords = rooms spaces channels owners archive moderation members
admin-nav-announcement = Announcement
admin-nav-announcement-keywords = banner maintenance news message to everybody
admin-nav-retention = Retention
admin-nav-retention-keywords = keep delete days messages legal hold storage
admin-nav-calendars = Calendars
admin-nav-calendars-keywords = calendar team caldav free busy subscribe link retention app password meetings leavers
admin-nav-security = Security policy
admin-nav-security-keywords = owners signatures signing recovery guests policy two-factor
admin-nav-audit = Audit log
admin-nav-audit-keywords = history actions who changed export compliance
admin-nav-import = Import history
admin-nav-import-keywords = migration other chat import account
admin-nav-brands = Brands
admin-nav-brands-keywords = logo colors host names texts links branding
admin-nav-backgrounds = Call backgrounds
admin-nav-backgrounds-keywords = camera video pictures background
admin-nav-emoji = Custom emoji
admin-nav-emoji-keywords = reactions shortcodes
admin-nav-stickers = Stickers
admin-nav-stickers-keywords = sticker packs pictures
admin-nav-instance = Servers and storage
admin-nav-instance-keywords = media server push providers storage telephony instance
admin-nav-settings = Limits and rules
admin-nav-settings-keywords = limits uploads sizes rules mail texts instance settings configuration file
admin-nav-mail = Mail server
admin-nav-mail-keywords = smtp email invitations digests
admin-nav-updates = Desktop updates
admin-nav-updates-keywords = desktop apps versions update channel
admin-nav-integrations = Bots
admin-nav-integrations-keywords = bridge integrations bots logs monitoring ci
admin-nav-webhooks = Webhooks
admin-nav-webhooks-keywords = events outgoing urls ticketing chat-ops
admin-nav-notetaker = AI notetaker
admin-nav-notetaker-keywords = transcript summary calls ai api key
admin-back = Back
admin-metadata-only = Metadata only
admin-metadata-detail = Admins manage rooms without being able to read them: no message text, files or reactions are shown.
admin-search = Search
admin-search-placeholder = Search by name…
admin-show-more = Show more
admin-filter = Filter
admin-empty = Nothing matches.
admin-detail-label = Details
admin-list-tab = List
admin-tab-channels = Channels
admin-tab-spaces = Spaces
admin-loading = Loading spaces and channels
admin-load-failed = Spaces and channels could not be loaded.
admin-col-channels = Channels
admin-col-created = Created
admin-space-select = Select a space to see its details.
admin-space-archived = Archived
admin-space-invite-only = Invite only
admin-space-open = Open to everyone
admin-space-name = Space name
admin-space-rename = Rename
admin-space-join = Who can join
admin-space-restore = Restore
admin-space-members-hint = Members and roles are managed by the space's owners; admins see only the counts.
admin-channels-title = Spaces and channels
admin-channels-subtitle = Every space and channel, including private ones you are not a member of.
admin-filter-all = All
admin-filter-private = Private
admin-filter-guests = With guests
admin-filter-inactive = Inactive
admin-filter-orphaned = No owner
admin-col-channel = Channel
admin-col-space = Space
admin-col-members = Members
admin-col-owner = Owner
admin-col-activity = Last activity
admin-col-storage = Storage
admin-channel-select = Select a channel to see its details.
admin-kind-private = Private
admin-orphaned = No owner
admin-guests = Guests
admin-messages = Messages
admin-history = History for new members
admin-history-from_join = From the moment of joining
admin-history-full = Complete history
admin-retention = Retention
admin-retention-days = { $count ->
    [one] { $count } day
   *[other] { $count } days
  }
admin-retention-messages = { $count ->
    [one] { $count } message
   *[other] { $count } messages
  }
admin-retention-forever = Keep everything
admin-no-content = Message text, files and reactions are end-to-end encrypted and not visible to admins.
admin-join = Add myself to this channel
admin-join-again = Request access again
admin-assign-owner = Assign owner
admin-archive = Archive
admin-join-adding = Adding you to the channel. The app of a member who is online adds you, usually within seconds; then the members see that a workspace admin joined.
admin-join-no-member-online = No member of this channel is online right now. You are added as soon as one is; the request is kept, also when you close the app.
admin-join-not-yet = You haven't been added yet. Members were online, but none of their apps added you, maybe because they refused the request. This app asks again on its own, or you can request access again now.
admin-join-member = You are a member of this channel.
admin-join-approval = Request sent. The security policy needs a channel owner's approval: the channel's owners decide, and its members see when you join.
admin-join-disabled = The security policy does not allow admins to join private channels.
admin-users-title = Users and guests
admin-users-subtitle = Accounts, devices and external guests.
admin-users-tabs = Account type
admin-tab-people = People
admin-tab-bots = Bots
admin-role-bot = Bot
admin-bot-no-devices = None: a bot signs in with its token.
admin-bots-hint = Automated accounts of integrations and the notetaker. They sign in with a token, not a device, and act only where they were added.
admin-bots-where = Integrations
admin-bots-empty = No bots yet. Integrations and the notetaker create them.
admin-tab-guests = Guests
admin-invite-user = Create user
admin-invite-guest = Invite guest
admin-col-user = User
admin-col-role = Role
admin-col-devices = Devices
admin-col-last-seen = Last seen
admin-col-spaces = Spaces
admin-col-sponsor = Sponsor
admin-col-expires = Expires
admin-user-select = Select a user to see their devices.
admin-role-owner = Owner
admin-role-admin = Admin
admin-role-member = Member
admin-role-guest = Guest
admin-role-unknown = Other
admin-deactivated = Deactivated
admin-devices = Devices
admin-device-remove = Remove
admin-device-confirm = Remove device
admin-no-devices = No devices registered.
admin-deactivate = Deactivate user
admin-deactivate-confirm = Deactivate and revoke sessions
admin-reactivate = Reactivate user
admin-remove-from-chats = Remove from all chats
admin-delete-user = Delete account
admin-delete-user-title = Delete this account?
admin-delete-user-explain = Deactivating only suspends an account: the person can't sign in, and reactivating restores everything. Deleting is final: your app signs their removal from every channel, then their devices, keys and memberships are removed and their sign-in is released, so signing in again creates a new, empty account.
admin-delete-user-dms = Direct messages with them are deleted; their messages in channels stay as "Deleted user".
admin-delete-user-type-name = Type { $name } to confirm
admin-delete-user-confirm = Delete account
admin-delete-user-channels-title = Channels where { $name } is the only channel admin
admin-delete-user-channels-hint = Choose for each channel what happens before the account is deleted.
admin-delete-user-channels-loading = Checking channels…
admin-delete-user-channel-unnamed = Unnamed channel
admin-delete-user-channel-others = { $count ->
    [one] 1 other person
   *[other] { $count } other people
  }
admin-delete-user-channel-only-delete = Only guests or deactivated accounts remain, so nobody can become channel admin.
admin-delete-user-channel-choose = Choose…
admin-delete-user-pass-to = Make { $name } channel admin
admin-delete-user-delete-channel = Delete the channel for everyone
admin-delete-user-choose-error = Choose what happens to this channel.
admin-delete-user-not-allowed = Handing this channel over or deleting it takes rights your role doesn't have. Ask a workspace admin who has them.
admin-delete-user-needs-keys = Deleting an account is signed by an admin's app with its encryption keys: use the desktop app or a browser where you set up this account.
admin-user-deleted = This account was deleted. Its messages in channels stay as "Deleted user".
admin-remove-from-chats-confirm = Remove and rotate keys
admin-remove-from-chats-needs-keys = Deactivated, but still in their chats. Removing them from all chats is signed by an admin's app with its encryption keys: use the desktop app or a browser where you set up this account.
admin-recovery-off = Organization recovery is turned off for this account type.
admin-security-title = Security policy
admin-security-subtitle = Signed workspace settings that every client enforces itself.
policy-self-join = Admins joining private channels
policy-self-join-hint = An admin can add themselves to a private channel and read its history. This is never silent.
policy-self-join-visible = Visible
policy-self-join-visible-hint = Allowed. Members see a message with an admin badge.
policy-self-join-owner_approval = Owner approval
policy-self-join-owner_approval-hint = A channel owner has to approve first.
policy-self-join-disabled = Disabled
policy-self-join-disabled-hint = Admins cannot join private channels.
policy-backup = Key backups
policy-backup-hint = How members protect the backup of their encryption keys. New members always get a generated recovery kit.
policy-backup-passphrase = Allow recovery passphrases
policy-backup-passphrase-hint = Off: members can't set or change a passphrase any more and are asked to replace theirs with a recovery kit; existing passphrases keep working until then. The phone apps can't set up brand-new accounts while this is off, until they support recovery kits.
policy-screen-share = Screen sharing
policy-screen-share-uhd = Allow 4K screen sharing
policy-screen-share-uhd-hint = People can choose 4K for a share (up to 16 Mbit/s per share and viewer, instead of up to 8 at 1440p). Off: every share is sent at up to 1440p.
policy-direct-media = Direct connections in calls
policy-direct-media-hint = In a call between two people, their apps can send audio and video straight to each other instead of through the server: less delay and less server traffic. Calls stay end-to-end encrypted either way, but each side sees the other's IP addresses, including addresses in their local network. People can still turn it off for themselves.
policy-direct-media-off = Off
policy-direct-media-off-hint = Every call goes through the server.
policy-direct-media-same_organization = Between members
policy-direct-media-same_organization-hint = Two members of this instance may connect directly. Guests and external people always go through the server.
policy-direct-media-everyone = Everyone, guests included
policy-direct-media-everyone-hint = Guests too may connect directly with the person they call, and learn their IP addresses.
policy-voice-messages = Voice messages
policy-voice-messages-enabled = Allow voice messages
policy-voice-messages-enabled-hint = People can record a voice message in the composer. It is sent end-to-end encrypted like any audio file. Off: the record button is gone; audio files can still be attached.
policy-voice-messages-max = Longest voice message
policy-call-recording = Call recording
policy-call-recording-hint = The server can't record calls: a participant's desktop app records what it hears and posts the file, encrypted, into the call's conversation. Everybody in the call sees who records and can leave. It can't stop anybody from recording covertly with other tools. Check the consent rules that apply to you before allowing it.
policy-call-recording-off = Nobody
policy-call-recording-admins = Owners and admins
policy-call-recording-members = Everybody except guests
policy-call-recording-recorder-bot-only = Only the recorder bot
policy-call-recording-bot = Recorder bot
policy-call-recording-bot-none = No recorder bot
policy-call-recording-bot-hint = A bot account that records the calls of every conversation it is a member of, without anybody pressing a button, and posts each recording, encrypted, into the call's conversation. Everybody in the call sees that it records. Add it to the channels whose calls must be recorded, and run it as described in the operations guide. It ends end-to-end encryption for those calls on the machine it runs on.
policy-call-recording-bot-required = Pick the recorder bot: only it may record in this mode.
policy-call-recording-max = Longest recording
policy-call-recording-limit = A recording stops by itself at this length.
policy-call-recording-consent = Ask everybody for consent
policy-call-recording-video = Record video too
policy-call-recording-video-hint = A recording on the desktop app also keeps a picture of the call: what the recorder's call screen shows, screen shares first. Someone left out of a recording that asked for consent shows as a blank tile. About 160 MB an hour instead of about 14 MB. The browser, the phones and the recorder bot keep recording the sound only.
policy-call-recording-consent-hint = A recording asks everybody in the call first and records only the voices of those who allow it. Who declines stays in the call but out of the recording; who joins later is asked too. Each answer is signed by the person's device. When this is off, everybody is told and objecting means leaving the call.
policy-call-recording-files = Allow saving recordings as files
policy-call-recording-files-hint = The recorder can save a recording on their device as an unencrypted file, after a warning. When this is off, a recording can only be posted, encrypted, into the call's conversation or deleted.
policy-leavers = People who leave
policy-leavers-hint = When the identity provider disables or deletes somebody, TeamCraft suspends them at once. Taking them out of the encrypted chats needs an owner's or admin's app, which signs the removal; the members' apps then change the keys.
policy-leavers-automatic = Remove leavers from all chats automatically
policy-leavers-automatic-hint = The app of an owner or admin does it on its own once the waiting time has passed. Owners and admins are never removed this way. Off: the Users page lists them, and an admin removes them by hand.
policy-leavers-grace = Waiting time after the deactivation
policy-leavers-at-once = At once
policy-leavers-limit = At most per device and day
policy-leavers-people = { $count ->
    [one] { $count } person
   *[other] { $count } people
  }
policy-hours = { $count ->
    [one] { $count } hour
   *[other] { $count } hours
  }
policy-recovery = Organization recovery
policy-recovery-hint = Lets admins restore access when someone loses all devices and their passkey.
policy-recovery-members = Allow for members
policy-recovery-guests = Allow for guests
policy-recovery-approvals = Admins that must approve
policy-owners = Owners
policy-owners-unknown = This device has not verified an admin roster yet.
policy-owners-last-signed = last signed { $time }
policy-owners-never-signed = no signature seen on this device yet
policy-owners-unnamed = A workspace owner
policy-owners-valid-until = Admin rights stay valid on members' devices until { $time }. An owner's app signs again by itself well before that whenever it is open.
policy-owners-too-few = { $count } of the recommended { $minimum } owners. Add another owner so the workspace can still be managed if one leaves or loses their devices.
policy-owners-expires-soon = No owner has signed for a while: members' devices stop accepting the admins on { $time }. An owner needs to open TeamCraft before then.
policy-owners-expired = No owner signed in time: members' devices no longer accept the admins. An owner needs to open TeamCraft to sign again.
policy-owners-minimum = Recommended number of owners
roster-title = Owners and admins in the signed roster
roster-role-owner = Owner
roster-role-admin = Admin
roster-make-owner = Make owner
roster-make-admin = Make admin
roster-remove = Remove
roster-key-unverifiable = key can't be verified on this device
roster-add-label = Add a person
roster-add-choose = Choose a person
roster-add-owner = Add as owner
roster-add-admin = Add as admin
roster-pending = Changes to sign
roster-change-add-owner = Add { $name } as owner
roster-change-add-admin = Add { $name } as admin
roster-change-make-owner = Make { $name } an owner
roster-change-make-admin = Make { $name } an admin (no longer owner)
roster-change-remove = Remove { $name }
roster-no-owner = The roster needs at least one owner. Add the successor before removing the last owner.
roster-sign-hint = The roster is signed with your device key; every member's device checks it. People need to have set up TeamCraft once before they can be added.
roster-reset = Discard changes
roster-idp-title = The identity provider lists owners or admins the signed roster doesn't have yet:
roster-idp-sign = Review and sign these roles
roster-idp-hint = Nobody is removed or demoted from here: the server's role list can be out of date. Remove people yourself in the list above.
roster-confirm-title = Check every change before signing
roster-confirm-hint = Names come from the server and can be faked. Compare the user ID and the key fingerprint with the person (for example in a call) before you vouch for them.
roster-confirm-id = User ID { $id }
roster-confirm-fingerprint = Key { $fingerprint }
roster-confirm-attested = attested by the identity provider
roster-confirm-unattested = not attested: trusted on first use
roster-confirm-own = your own key
roster-confirm-new-key = no key pinned on this device yet: it is pinned from the server when you sign (trust on first use)
roster-confirm-changed-key = the server now shows a different key; accept or reject it first
roster-confirm-sign = Sign these changes
roster-confirm-cancel = Back
roster-review = Review and sign
policy-owners-minimum-hint = Fewer owners than this shows a warning here. 1 switches the warning off.
policy-owners-count = { $count ->
    [one] { $count } owner
   *[other] { $count } owners
  }
policy-admins = { $count } admins
policy-signin = Sign-in
policy-mfa = Require multi-factor authentication
policy-mfa-guests = Require it for guests too
policy-session = Session length
policy-days = { $count ->
    [one] { $count } day
   *[other] { $count } days
  }
policy-idle = Sign out after inactivity
policy-minutes = { $count ->
    [one] { $count } minute
   *[other] { $count } minutes
  }
policy-sharing = Guests and messaging
policy-guest-domains = Allowed guest email domains
policy-history = Default history for new members
policy-link-previews = Link previews
policy-link-previews-hint = A preview shows the title, a short text and a picture of a linked page below the message. The sender's device opens the link to make it, so the linked site sees the sender's IP address. Every member's app follows this setting, also for previews others sent.
policy-link-previews-off = Off
policy-link-previews-off-hint = No previews. Links stay plain links.
policy-link-previews-all = All sites
policy-link-previews-all-hint = Previews of links to any site.
policy-link-previews-except = All except listed sites
policy-link-previews-except-hint = Previews of links to any site but those below.
policy-link-previews-only = Only listed sites
policy-link-previews-only-hint = Previews only of links to the sites below.
policy-link-previews-domains = Sites
policy-link-previews-domains-hint = One host name per line, at most { $max }. A name covers its subdomains: example.com also covers docs.example.com.
policy-link-previews-error-invalid = “{ $entry }” is not a host name. Write only the name, like example.com, without https:// or a path.
policy-link-previews-error-empty = List at least one site, or choose another option.
policy-link-previews-error-too-many = { $count ->
    [one] List at most { $count } site.
   *[other] List at most { $count } sites.
  }
policy-dm = Who can start direct messages
policy-dm-anyone = Anyone
policy-dm-shared_spaces = Only people who share a space
policy-signing = Policy version { $version } is in force. Saving signs your changes with this device's key, so every member's app can check that an owner made them.
policy-saved = Saved as policy version { $version }.
policy-reset = Discard changes
policy-save = Save policy
admin-backgrounds-title = Call backgrounds
admin-backgrounds-subtitle = Pictures for everybody's camera background, and whether people must use them. Every change is a new signed policy version.
admin-backgrounds-pictures = Organization pictures
admin-backgrounds-default = Default
admin-backgrounds-up = Move up
admin-backgrounds-down = Move down
admin-backgrounds-delete = Delete
admin-backgrounds-name = Name (optional)
admin-backgrounds-add = Add picture
admin-backgrounds-choose-file = Choose a JPEG or PNG picture first.
admin-backgrounds-unreadable = The picture could not be read.
admin-emoji-title = Custom emoji
admin-emoji-subtitle = The workspace's own emoji, used as :shortcode: in messages and reactions. Each change is signed by your device; apps show only emoji an admin signed.
admin-emoji-storage-note = The pictures are stored unencrypted on the server, like the call backgrounds: the server operator can see them. Messages that use an emoji stay encrypted.
admin-emoji-list = Emoji of the workspace
admin-emoji-count = { $count } of { $max } emoji
admin-emoji-none = No custom emoji yet.
admin-emoji-name = Shortcode
admin-emoji-file = Picture
admin-emoji-file-hint = A still PNG or WebP picture, up to { $kb } KB and { $px }×{ $px } pixels. Square pictures with a transparent background look best.
admin-emoji-add = Add emoji
admin-emoji-rename = Rename
admin-emoji-delete = Delete
admin-emoji-delete-confirm = Delete { $name }? Messages that use it show the name instead, except on devices that already have the picture.
admin-emoji-signed-by = Signed by { $name }
admin-emoji-choose-file = Choose a PNG or WebP picture.
admin-emoji-error-name = Use 2 to 32 lower-case letters, digits, _ or -.
admin-emoji-error-built-in = A built-in emoji already has this shortcode.
admin-emoji-error-taken = Another custom emoji already has this shortcode.
admin-emoji-error-too-large = The picture is larger than the limit.
admin-emoji-error-too-wide = The picture is wider or taller than the limit.
admin-emoji-error-animated = Animated pictures aren't supported yet. Choose a still picture.
admin-emoji-error-format = Choose a PNG or WebP picture.
admin-stickers-title = Stickers
admin-stickers-subtitle = Packs of pictures everybody can send as a message. Each change is signed by your device; apps show only packs an admin signed.
admin-stickers-storage-note = The pictures are stored unencrypted on the server, like the custom emoji: the server operator can see them. Messages that send a sticker stay encrypted.
admin-stickers-pack-count = { $count } of { $max } packs
admin-stickers-none = No sticker packs yet.
admin-stickers-pack-name = Pack name
admin-stickers-create = Create pack
admin-stickers-delete-pack = Delete pack
admin-stickers-delete-pack-confirm = Delete the pack { $name }? Messages that sent its stickers show their text instead, except on devices that already have the pictures.
admin-stickers-name = Name
admin-stickers-alt = Description
admin-stickers-alt-hint = What a screen reader says and what apps without the picture show, for example "Waving hand".
admin-stickers-file-hint = A still PNG or WebP picture, up to { $kb } KB and { $px }×{ $px } pixels. Pictures with a transparent background look best.
admin-stickers-add = Add sticker
admin-stickers-edit = Edit
admin-stickers-remove = Remove
admin-stickers-remove-confirm = Remove { $name } from the pack? Messages that sent it show its text instead, except on devices that already have the picture.
admin-stickers-move-up = Move up
admin-stickers-move-down = Move down
admin-stickers-pack-full = This pack has as many stickers as the limit allows.
admin-stickers-error-pack-name = Give the pack a name of up to 64 characters.
admin-stickers-error-alt = Describe the sticker in up to 200 characters.
admin-stickers-error-taken = Another sticker of this pack already has this name.
policy-backgrounds-mode = Rule for camera backgrounds
policy-backgrounds-free = Free choice
policy-backgrounds-free-hint = Organization pictures are offered first, next to blur, the built-in pictures and people's own.
policy-backgrounds-org-only = Organization pictures only
policy-backgrounds-org-only-hint = People choose between the organization's pictures, blur and no background.
policy-backgrounds-required = Required
policy-backgrounds-required-hint = The camera always shows one of the organization's pictures behind the person; people pick which. Devices that can't replace the background can't turn the camera on.
policy-backgrounds-guests-exempt = Guests choose freely
policy-backgrounds-required-needs-picture = Add at least one picture before requiring one.
admin-updates-title = Desktop updates
admin-updates-subtitle = How the desktop apps of this organization update. Signed by an owner; every app enforces it.
policy-updates-mode = Self-updates
policy-updates-allowed = Allowed
policy-updates-allowed-hint = Apps update themselves as each person set it up (automatic by default).
policy-updates-disabled = Disabled
policy-updates-disabled-hint = Apps never update themselves; your IT deploys new versions. Apps below the minimum version still ask for an update.
policy-updates-releases = Releases
policy-updates-channel = Channel
policy-updates-channel-stable = Stable releases
policy-updates-channel-prerelease = Beta: release candidates and stable releases
policy-updates-pinned = Pinned version
policy-updates-pinned-hint = Apps update to exactly this version and no further. Empty: the newest version of the channel.
policy-updates-minimum = Minimum version
policy-updates-minimum-hint = Older apps show a banner asking for an update. The server can require a higher one.
policy-updates-feed = Update mirror
policy-updates-feed-hint = An https address of your own copy of latest.json. Updates still have to carry the release signature.
policy-updates-invalid-version = Enter a version like 1.2.3 or 1.2.3-rc.1.
policy-updates-invalid-url = Enter an address that starts with https://.
policy-updates-defaults = Back to the defaults
admin-retention-title = Retention
admin-retention-subtitle = How long each channel keeps its messages. A channel without a setting of its own follows its space and the instance default; when both a number of days and a number of messages apply, the stricter one wins.
admin-retention-limited = Keep only the last
admin-retention-unit-days = { $count ->
    [one] day
   *[other] days
  }
admin-retention-unit-messages = { $count ->
    [one] message
   *[other] messages
  }
admin-retention-choice-days = { $channel }: how long to keep messages
admin-retention-choice-messages = { $channel }: how many messages to keep
admin-retention-error-days = Enter a whole number of days from 1 to { $max }.
admin-retention-error-messages = Enter a whole number of messages from 1 to { $max }.
admin-retention-default-title = Instance default
admin-retention-default = Channels without their own setting keep
admin-retention-limit = Channel owners may keep at most
admin-retention-no-limit = No limit
admin-retention-no-limit-short = no limit
admin-retention-pinned = Pinned messages
admin-retention-pinned-kept = Kept, whatever retention deletes
admin-retention-pinned-deleted = Deleted like every other message
admin-retention-default-hint = The default and the limit are part of the signed workspace policy. A space can set its own; channels follow it.
admin-retention-read-only = Only admins who may change channel properties can change retention here.
admin-retention-follow-default = Default ({ $value })
admin-retention-follow-space = Space ({ $value })
admin-retention-follow-plain = Default
admin-retention-own = Own setting
admin-retention-changed = Not saved
admin-retention-reset = Use default
admin-retention-select = Select { $channel }
admin-retention-select-all = Select every channel in the list
admin-retention-selected = { $count ->
    [one] 1 channel selected
   *[other] { $count } channels selected
  }
admin-retention-bulk-label = Change the selected channels
admin-retention-bulk-days = Selected channels: how long to keep messages
admin-retention-bulk-messages = Selected channels: how many messages to keep
admin-retention-bulk-apply = Set for selected
admin-retention-bulk-reset = Back to default
admin-retention-bulk-clear = Clear selection
admin-retention-save = { $count ->
    [0] Save
    [one] Save 1 channel
   *[other] Save { $count } channels
  }
admin-list-cut = This list is cut: the console shows the first 1000 entries, and the instance has more.
admin-error-rate-limited = The server received too many requests from this network address. The console pauses and tries again shortly.
admin-error-read-failed = Some data could not be loaded. The console tries again shortly.
admin-error-unreachable = The server could not be reached. The console tries again shortly.
admin-audit-title = Audit log
admin-audit-subtitle = Admin actions, recoveries and device changes. Metadata only, never message content.
audit-filter-action = Action
audit-all-actions = All actions
audit-export = Export
audit-col-time = Time
audit-col-actor = By
audit-col-action = Action
audit-col-target = Affected
audit-col-detail = Details
audit-policy-changed = Policy changed
audit-retention-changed = Retention changed
audit-device-removed = Device removed
audit-user-deactivated = User deactivated
audit-user-reactivated = User reactivated
audit-user-removed-from-chats = User removed from all chats
audit-user-deleted = Account deleted
audit-recovery-started = Recovery started
audit-admin-joined-channel = Admin joined channel
audit-owner-assigned = Owner assigned
audit-guest-invited = Guest invited
audit-channel-archived = Channel archived
audit-channel-deleted = Channel deleted
audit-space-deleted = Space deleted

## Device approval, linking and key changes
admin-left-in-group-title = Still in encrypted groups, though the server no longer lists them
admin-left-in-group-hint = No signed removal is behind it, so no app removes them on the server's word. Remove them here: your app signs the removal and the keys rotate. Members don't see this.
admin-left-in-group-row = { $name } in { $conversation }
admin-left-in-group-remove = Remove from the group
admin-left-in-group-remove-all = Remove from all
admin-conversation-channel = #{ $name }
admin-conversation-direct = the direct message with { $names }
admin-conversation-direct-unnamed = a direct message
admin-conversation-deleted = a deleted conversation
admin-account-deactivated-name = { $name } (deactivated)

## First-run key setup
# ---- Meetings ----
policy-blocked-not-owner = Only owners can change the signed policy. You can read it here.
policy-blocked-no-keys = The policy is signed with your encryption keys. Open the desktop app to change it.
policy-not-stored = Not part of the signed policy yet. These rules come from your identity provider.
admin-error-roster-changed = Another owner changed the roster meanwhile. Nothing was signed; review the current roster and make your change again.
admin-error-roster-key-unusable = The roster keeps someone whose key can't be verified on this device, so it can't be signed as it is. Remove them explicitly, or let another owner sign.
admin-error-not-an-owner = Only owners of the signed roster can sign it, and you are not one on this device's records.
audit-member-added = Member added
audit-member-removed = Member removed
audit-member-role-changed = Role changed
audit-channel-updated = Channel updated
audit-space-created = Space created
audit-space-updated = Space updated
audit-session-ended = Session ended
audit-other = Other
policy-saving = Signing and publishing…

## Administration console: permissions, people, announcement, instance
admin-permissions-title = Roles and permissions
admin-permissions-subtitle = What each role may do. Changes are collected and described below the table; nothing changes until you apply them. A channel can only take permissions away again.
permissions-scope = Applies to
permissions-instance = The whole instance
permissions-instance-hint = These changes apply everywhere unless a space overrides them.
permissions-space-hint = Changes here apply only in this space and win over the instance.
permissions-legend = Click a cell to grant or revoke. A marked cell differs from the default; click it again to go back. The owner and the signing right cannot change.
permissions-permission = Permission
permissions-granted = granted
permissions-revoked = revoked
permissions-role-guest = Guest
permissions-role-member = Member
permissions-role-space_admin = Space admin
permissions-role-channel_admin = Channel admin
permissions-role-admin = Admin
permissions-role-owner = Owner
permissions-group-content = In conversations
permissions-group-channel = Managing a channel
permissions-group-space = Managing a space
permissions-group-instance = Across the instance
permissions-scope-locked = Apply or discard your changes before you switch.
permissions-cell = { $permission }: { $role }
permissions-default = default
permissions-review = { $count ->
    [one] Review the change
   *[other] Review { $count } changes
  }
permissions-apply = Apply changes
permissions-changes-instance = When you apply, everywhere unless a space says otherwise:
permissions-changes-space = When you apply, in { $space } only:
permissions-change-grant = { $role } get “{ $permission }”.
permissions-change-revoke = { $role } lose “{ $permission }”.
permissions-change-inherit-instance = { $role }: “{ $permission }” goes back to the built-in default.
permissions-change-inherit-space = { $role }: “{ $permission }” follows the whole instance again.
permissions-roles-guest = Guests
permissions-roles-member = Members
permissions-roles-space_admin = Space admins
permissions-roles-channel_admin = Channel admins
permissions-roles-admin = Admins
permissions-roles-owner = Owners
admin-moderation = What people may do here
admin-moderation-hint = Turn something off to take it away from the members or guests of this channel. What stays on follows the permission settings; channel admins keep everything.
admin-moderation-action = Action
admin-moderation-on = On
admin-moderation-off = Off
admin-moderation-members-may = Members: { $action }
admin-moderation-guests-may = Guests: { $action }
admin-moderation-read-only = Only admins who may change the workspace settings can change this.
admin-retention-source-own = { $value } (own setting)
admin-retention-source-space = { $value } (from the space)
admin-retention-source-default = { $value } (instance default)
admin-guests-count = { $count ->
    [0] None
    [one] 1 guest
   *[other] { $count } guests
  }
admin-messages-count = { $count ->
    [0] None yet
    [one] 1 message
   *[other] { $count } messages
  }
admin-assign = Assign
admin-assign-owner-hint = This channel has no owner. Choose one of its members; you do not need to be a member yourself.
admin-owner-candidate = New owner
admin-owner-choose = Choose a member
admin-owner-assigned = Owner assigned.
policy-no-limit = No limit
policy-server-default = Server default
policy-chars = { $count } characters
policy-signin-hint = Applies to everybody. Sessions that exceed a limit end at the next request.
policy-mfa-hint = Identity provider tokens need a second factor; local accounts need an authenticator code.
policy-password = Shortest password of local accounts
policy-password-hint = Only for accounts that live in TeamCraft, such as local guests.
policy-call-recording-off-hint = No one can record calls in TeamCraft.
policy-call-recording-admins-hint = Owners and admins can record; everybody in the call sees that they do.
policy-call-recording-members-hint = Every member can record; guests can't.
policy-call-recording-recorder-bot-only-hint = Only the recorder bot records. People's record buttons say that the organization records with its recorder.
policy-session-consequence-none = People stay signed in until they sign out, or until they are inactive for longer than allowed below.
policy-session-consequence = { $count ->
    [one] Everybody signs in again a day after signing in, whatever they are doing.
   *[other] Everybody signs in again { $count } days after signing in, whatever they are doing.
  }
policy-idle-consequence-none = Nobody is signed out for being inactive.
policy-idle-consequence = { $count ->
    [one] Somebody who does nothing for a minute is signed out.
   *[other] Somebody who does nothing for { $count } minutes is signed out.
  }
policy-recovery-approvals-consequence = { $count ->
    [one] Access is restored once an admin approves.
   *[other] Access is restored only once { $count } different admins have approved, so no single admin can take over an account.
  }
policy-guest-dm-consequence-default = The server's configuration file decides.
policy-guest-dm-consequence-nobody = Guests can't write first. They answer when somebody writes to them.
policy-guest-dm-consequence-shared = Guests can write first to people they already share a channel or conversation with.
policy-guest-dm-consequence-anyone = Guests can write first to anybody they can find by name.
policy-guest-expiry-consequence-default = The server's configuration file decides when a new guest's access ends.
policy-guest-expiry-consequence-never = A new guest keeps access until somebody removes them.
policy-guest-expiry-consequence = { $count ->
    [one] A new guest's access ends a day after the invitation, unless a sponsor or admin extends it.
   *[other] A new guest's access ends { $count } days after the invitation, unless a sponsor or admin extends it.
  }
policy-history-consequence-from_join = People added to a new channel read only what is written after they join.
policy-history-consequence-full = People added to a new channel can also read everything written before they joined.
policy-guests = Guests
policy-guest-domains-hint = Guests can only be invited with these domains and their subdomains. Empty: the server file decides.
policy-guest-dm = Guests may start direct messages with
policy-guest-dm-nobody = Nobody (they only answer)
policy-guest-dm-shared = People they share a conversation with
policy-guest-dm-hint = Members, admins and owners can always message guests, and guests can answer there and write in the channels they were added to.
policy-guest-expiry = Guest access ends after
policy-guest-never = Never
admin-people-title = Directory
admin-people-subtitle = How names appear, which statuses exist and what notifications show by default.
policy-directory = Directory and privacy
policy-directory-hint = What other people see about a person. Guests never see e-mail addresses.
policy-name-format = Display name format
policy-name-as_provided = As the identity provider delivers it
policy-name-first_last = First name, last name
policy-name-last_first = Last name, first name
policy-name-username = Username only
policy-full-name = Show the full name
policy-full-name-hint = Off shows only the username where there is one.
policy-show-email = Show e-mail addresses to members
policy-show-email-hint = In directory lookups.
policy-name-override = Let members change their name
policy-name-override-hint = Instead of the name from the identity provider. Clearing it brings the provider's name back; names already chosen stay until cleared.
policy-avatar-source = Profile pictures
policy-avatar-source-user = Members upload their own
policy-avatar-source-identity_provider = From the identity provider
policy-avatar-source-hint = From the identity provider: the picture of the sign-in (OIDC picture claim) or of SCIM provisioning is imported and shown. Members without one keep their own picture or their initials.
policy-avatar-override = Let members replace the provider's picture
policy-avatar-override-hint = Their own picture then shows instead. Without this, members can change their picture only while the provider has none for them.
policy-status = Status
policy-statuses = Allow statuses
policy-statuses-hint = Off shows presence only, without custom statuses or "in a meeting".
policy-custom-status = Allow custom statuses
policy-custom-status-hint = Off leaves people the presets below.
policy-away = Away after
policy-away-device = Let devices decide
policy-presets = Status presets
policy-presets-hint = Statuses people can pick with one click. The end time is used when they set none.
policy-preset-add = Add a preset
policy-preset-new = New status
policy-preset-remove = Remove this preset
policy-notifications = Notification defaults
policy-notifications-hint = What a push notification shows on the lock screen. The receiving device applies it after opening the sealed payload, so the push service never learns more.
policy-push-generic = Generic
policy-push-generic-hint = Only "New message".
policy-push-sender = Sender
policy-push-sender-hint = Who wrote and where, not the text.
policy-push-full = Full
policy-push-full-hint = Sender, conversation and the beginning of the text.
policy-auto-follow = Follow threads people are mentioned in
policy-auto-follow-hint = The default for people who have not chosen.
policy-threads = Threads
policy-threaded-view = Allow replies in threads
policy-threaded-view-hint = Off makes the workspace flat: the server refuses thread replies. Existing threads stay readable.
admin-announcement-title = Announcement
admin-announcement-subtitle = A banner above the app for everybody, for maintenance or news.
announcement-current = In force now
announcement-none = No announcement is shown.
announcement-edit = Write the announcement
announcement-text = Text
announcement-count = { $count } of { $max } characters
announcement-level = Importance
announcement-level-info = Information
announcement-level-warning = Warning
announcement-level-critical = Critical
announcement-expiry = Show for
announcement-no-expiry = Until cleared
announcement-1h = 1 hour
announcement-1d = 1 day
announcement-expires = Ends { $time }
announcement-dismissible = People can dismiss it
announcement-preview = Preview
announcement-publish = Publish
announcement-clear = Remove announcement
admin-instance-title = Servers and storage
admin-instance-subtitle = What this instance runs on: media server, push, storage. No secrets are shown.
instance-loading = Loading the status…
instance-yes = Yes
instance-no = No
instance-never = Never
instance-sfu = Media server (SFU)
instance-sfu-off = Not configured
instance-sfu-unknown = Configured, no report yet
instance-sfu-ok = Reporting
instance-sfu-silent = Silent for a while
instance-sfu-registration = Reports calls to the server
instance-sfu-controls = Host controls reach it
instance-sfu-contact = Last contact
instance-sfu-calls = Calls running
instance-sfu-hint = Set up in the server file under [calls] and with the SFU's own environment. See the administrator guide.
instance-push = Push providers
instance-push-provider = Provider
instance-push-state = State
instance-push-devices = Devices
instance-push-last-success = Last delivery
instance-push-failures = Failures
instance-push-endpoint-failures = Failed at endpoints users registered (Web Push, UnifiedPush); these never mark the provider as failing
instance-push-last-error = Last error
instance-provider-webpush = Web Push (browsers)
instance-provider-fcm = FCM (Android)
instance-provider-unifiedpush = UnifiedPush
instance-provider-apns = APNs (iOS)
instance-push-active = Active
instance-push-not-configured = Not configured
instance-push-failing = Failing
instance-push-unknown = Unknown
instance-push-hint = Counted since the server started. A failing provider reached its push service but was refused or could not connect; check its credentials. Web Push and UnifiedPush send to endpoints users registered: their failures are shown in brackets and never mark the provider as failing.
instance-storage = Storage
instance-storage-attachments = Attachments
instance-storage-index = Search index segments
instance-storage-hint = Encrypted objects as stored; the server cannot see inside them. Per-space usage is not available.
instance-storage-off = No object storage is configured, so attachments are off.
instance-telephony = Telephony
instance-telephony-soon = SIP trunks and the AI hotline are not part of this server yet.
instance-coming-soon = Coming soon
audit-filter-actor = Filter by person
audit-all-actors = Everybody
audit-filter-since = From
audit-filter-until = To
audit-permissions-changed = Permissions changed
audit-moderation-changed = Moderation changed
audit-announcement-changed = Announcement changed
permission-create_post = Write messages
permission-create_post-hint = Post in a conversation.
permission-add_reaction = React to messages
permission-add_reaction-hint = Add emoji reactions.
permission-remove_others_reactions = Remove others' reactions
permission-remove_others_reactions-hint = Clear reactions people added.
permission-edit_others_posts = Edit others' messages
permission-edit_others_posts-hint = Change what somebody else wrote.
permission-delete_others_posts = Delete others' messages
permission-delete_others_posts-hint = Moderate by removing messages.
permission-use_channel_mentions = Use @channel and @here
permission-use_channel_mentions-hint = Notify everybody in a channel.
permission-use_group_mentions = Mention groups
permission-use_group_mentions-hint = Notify a user group.
permission-create_poll = Create polls
permission-create_poll-hint = Send a poll to the conversation.
permission-manage_bookmarks = Manage bookmarks
permission-manage_bookmarks-hint = Edit the bookmarks bar of a channel.
permission-manage_members = Manage channel members
permission-manage_members-hint = Add and remove people.
permission-manage_channel_roles = Manage channel roles
permission-manage_channel_roles-hint = Make people channel admins.
permission-manage_channel_properties = Edit channel properties
permission-manage_channel_properties-hint = Name, topic, history policy.
permission-convert_channel_privacy = Make channels public or private
permission-convert_channel_privacy-hint = Change a channel's visibility.
permission-delete_channel = Delete channels
permission-delete_channel-hint = Delete a channel for everybody, with its messages and files.
permission-create_dm = Start direct messages
permission-create_dm-hint = Open a conversation with one person.
permission-create_group_dm = Start group messages
permission-create_group_dm-hint = Open a conversation with a few people.
permission-create_channel = Create channels
permission-create_channel-hint = In a space the person belongs to.
permission-create_user_group = Create user groups
permission-create_user_group-hint = For mentions and access.
permission-manage_user_group_members = Manage group members
permission-manage_user_group_members-hint = Add and remove people in groups.
permission-invite_guest = Invite guests
permission-invite_guest-hint = Invite external people to a space.
permission-promote_guest = Turn guests into members
permission-promote_guest-hint = Give a guest full access.
permission-demote_to_guest = Turn members into guests
permission-demote_to_guest-hint = Limit an existing account.
permission-create_emoji = Add custom emoji
permission-create_emoji-hint = Upload emoji.
permission-delete_others_emoji = Delete others' emoji
permission-delete_others_emoji-hint = Remove uploaded emoji.
permission-manage_webhooks = Manage webhooks
permission-manage_webhooks-hint = Integrations that post into channels.
permission-create_bot = Create bots
permission-create_bot-hint = Register bridge accounts.
permission-use_slash_commands = Use slash commands
permission-use_slash_commands-hint = Run commands from the composer.
permission-create_share_link = Create share links
permission-create_share_link-hint = Let outsiders download a file.
permission-read_audit_log = Read the audit log
permission-read_audit_log-hint = Metadata of admin actions.
permission-manage_branding = Change branding
permission-manage_branding-hint = Name, logo and colors.
permission-create_space = Create spaces
permission-create_space-hint = Top-level groups of channels.
permission-manage_space_properties = Edit space properties
permission-manage_space_properties-hint = Name and settings of a space.
permission-delete_space = Delete spaces
permission-delete_space-hint = Delete a space for everybody, with its channels, messages and files.
permission-manage_space_members = Manage space members
permission-manage_space_members-hint = Add and remove people in a space.
permission-manage_workspace = Administer the workspace
permission-manage_workspace-hint = See all spaces and channels (metadata).
permission-manage_users = Manage users
permission-manage_users-hint = Deactivate users, remove devices.
permission-sign_workspace = Sign the policy
permission-sign_workspace-hint = Owners only; cannot be changed.

## Activity, last seen and call history
policy-last-seen = Show when people were last active
policy-last-seen-hint = Each person can still hide theirs in the privacy settings.

## Getting started (empty workspace)
# Runtime settings: brands, mail, calendar and instance settings in the admin console
audit-brand-changed = Brand changed
audit-mail-settings-changed = Mail settings changed
audit-calendar-settings-changed = Calendar settings changed
audit-settings-changed = Instance settings changed
audit-call-recording-started = Call recording started
audit-call-recording-stopped = Call recording stopped
audit-team-calendar-created = Team calendar created
audit-team-calendar-deleted = Team calendar deleted
audit-team-calendar-protection-changed = Team calendar protection changed
audit-calendar-access-created = CalDAV access created
audit-calendar-access-revoked = CalDAV access revoked
audit-left-behind-meeting-cancelled = Meeting of a former member cancelled
# Detail of an audit entry: devices in the call when the recording started.
audit-detail-recording-started = { $count ->
    [one] 1 device in the call
   *[other] { $count } devices in the call
}
# Detail of an audit entry: how long the recording ran ($length like 12:34) and the most devices in the call.
audit-detail-recording-stopped = { $count ->
    [one] Ran { $length }, 1 device in the call
   *[other] Ran { $length }, up to { $count } devices in the call
}
audit-detail-recording-left = { $count ->
    [one] Ran { $length }, 1 device in the call; the recording device left without stopping
   *[other] Ran { $length }, up to { $count } devices in the call; the recording device left without stopping
}
admin-source-config = From configuration file
admin-source-database = Changed in console
admin-save = Save
admin-save-unsaved = Unsaved changes
admin-save-saving = Saving…
admin-save-saved = Saved
admin-save-failed = Not saved: { $reason }
admin-save-failed-unknown = the server didn't confirm the change. Try again.
admin-save-discard = Discard changes
admin-reset-to-config = Reset to configuration file
admin-settings-loading = Loading settings…
admin-secrets-unavailable = Passwords cannot be stored: the server has no key for secrets. Set up the [secrets] section in the configuration file first.
admin-test-running = Testing …
admin-test-ok = The test succeeded.
admin-test-failed = The test failed: { $detail }
admin-error-required = This field is required.
admin-error-too-long = This text is too long.
admin-error-host = Enter a host name or IP address, for example smtp.example.com.
admin-error-port = Enter a port between 1 and 65535.
admin-error-email = Enter an e-mail address such as name@example.com.
admin-error-url = Enter a link that starts with https://.
admin-error-template = The template must be an https:// link that contains the placeholder for the address.
admin-error-domains = Enter domain names such as example.com, one per line.
admin-error-color = Enter a color such as #0b7f78 or #fff.
admin-error-brand-id = Use 1 to 32 lower-case letters, digits or hyphens.
admin-error-number = Enter a whole or decimal number that is not negative and not too large.
admin-error-ids = Enter numeric IDs, one per line.
admin-error-invalid = These values cannot be saved together. Check the fields.
admin-error-image-type = Use a PNG, JPEG, WebP, SVG or ICO image.
admin-error-image-size = The image is empty or larger than the allowed size.
admin-error-image-unreadable = The image could not be read.
admin-mail-title = Mail server
admin-mail-subtitle = The mail server for everything the server sends itself: invitations, activations, digests and meeting invitations. A brand can have its own mail server.
admin-mail-server = SMTP server
admin-mail-none = No mail server is set up, so no mail is sent.
admin-mail-host = Host
admin-mail-port = Port
admin-mail-security = Connection security
admin-mail-security-start-tls = STARTTLS (required)
admin-mail-security-tls = TLS from the start (port 465)
admin-mail-security-none = None (only for a mail catcher on the same machine)
admin-mail-username = User name
admin-mail-password = Password
admin-mail-password-hint = Never shown again. Leave empty to keep the stored password.
admin-mail-clear-password = Remove the stored password
admin-mail-from-address = Sender address
admin-mail-from-address-hint = Used for all mail unless a brand has its own sender.
admin-mail-from-name = Sender name
admin-mail-status = Delivery
admin-mail-never = Not since the server started
admin-mail-last-success = Last successful mail
admin-mail-last-failure = Last failed mail
admin-mail-last-error = What the mail server said
admin-mail-test-hint = The test uses the saved settings. Save your changes first.
admin-mail-test-to = Send the test mail to
admin-mail-test-send = Send test mail
admin-mail-senders = Mail per brand
admin-mail-senders-hint = Each brand's sender and the mail server its mail goes through. Edit them in the brand itself.
admin-mail-sender-default = (default)
admin-mail-open-brands = Open brands
admin-mail-brand-server = Mail server
admin-mail-brand-server-instance = Instance mail server
admin-mail-brand-delivery-ok = Working
admin-mail-brand-delivery-failed = Failed { $time }
admin-mail-brand-delivery-unknown = No mail yet
admin-brands-own-mail = Own mail server
admin-brands-own-mail-hint = Mail of this brand goes through this server, with the sender set above. If it fails, the mail fails: it is never sent through the instance's mail server. Leave the host empty to use the instance's mail server.
admin-brands-own-mail-active = This brand uses its own mail server.
admin-brands-own-mail-instance = This brand uses the instance's mail server.
admin-brands-own-mail-needs-sender = Set and save a sender address for this brand first: its mail server sends with that address.
admin-brands-own-mail-remove = Use the instance's mail server
admin-brands-title = Brands
admin-brands-subtitle = How the server presents itself on each host name: name, colors, images, texts and links. Brands from the configuration file can be taken over to edit them here.
admin-brands-list = All brands
admin-brands-new = New brand
admin-brands-name = Brand
admin-brands-default = Default
admin-brands-overrides = Replaces the configuration file
admin-brands-view = View
admin-brands-edit = Edit
admin-brands-source-builtin = Built-in
admin-brands-source-config = From configuration file
admin-brands-source-database = In the database
admin-brands-builtin-note = The built-in brand is used when no other brand is the default. It cannot be changed.
admin-brands-config-note = This brand comes from the configuration file and is read-only. Take it over into the database to edit it here.
admin-brands-id = Brand ID
admin-brands-id-hint = Lower-case letters, digits and hyphens. It cannot be changed later.
admin-brands-display-name = Display name
admin-brands-organization = Organization
admin-brands-organization-hint = Shown in the footer of the sign-in page. Optional.
admin-brands-is-default = Default brand
admin-brands-is-default-hint = Used for host names no brand claims.
admin-brands-hosts = Host names and people
admin-brands-hosts-hint = Only host names the server is deployed for can be chosen. The first one chosen is the canonical address.
admin-brands-host-active = active
admin-brands-host-used-by = used by { $brand }
admin-brands-host-unused = unused
admin-brands-host-not-served = not served by this server
admin-brands-email-domains = E-mail domains
admin-brands-email-domains-hint = People with an address in these domains have this brand as their home brand. One per line.
admin-brands-login = Sign-in page
admin-brands-title-en = Title (English)
admin-brands-title-de = Title (German)
admin-brands-text-en = Text (English)
admin-brands-text-de = Text (German)
admin-brands-links = Links
admin-brands-link-support = Support
admin-brands-link-documentation = Documentation
admin-brands-link-privacy = Privacy
admin-brands-link-terms = Terms
admin-brands-link-imprint = Imprint
admin-brands-link-download = App download page
admin-brands-mail = Mail sender
admin-brands-mail-hint = Mail that goes out as this brand. Without an address the default sender of the mail server is used.
admin-brands-sender-name = Sender name
admin-brands-from-address = Sender address
admin-brands-colors = Colors
admin-brands-colors-hint = All colors are optional. Empty fields keep the built-in color.
admin-brands-colors-light = Light theme
admin-brands-colors-dark = Dark theme
admin-brands-color-accent = Accent
admin-brands-color-accent-strong = Accent, strong
admin-brands-color-on-accent = Text on accent
admin-brands-color-accent-soft = Accent, soft
admin-brands-color-sidebar = Sidebar
admin-brands-color-sidebar-current = Sidebar, current item
admin-brands-color-chrome = Window bar
admin-brands-color-picker = Pick a color
admin-brands-preview-button = Button
admin-brands-preview-soft = Highlight
admin-brands-contrast-on-accent = Contrast of the text on the accent: { $ratio }:1
admin-brands-contrast-default-text = Contrast of the interface text on the accent: { $ratio }:1
admin-brands-contrast-warning = Below 4.5:1, hard to read.
admin-brands-themes = Colour themes
admin-brands-themes-hint = The theme people get by default and what they may change it to. A choice this brand doesn't allow shows the default here and stays saved, because another brand may allow it.
admin-brands-theme-default = Default theme
admin-brands-theme-brand-colors = Brand colours
admin-brands-theme-own-colors = Custom colours
admin-brands-theme-contrast-hint = Colours that would be hard to read are adjusted automatically, in every theme.
admin-brands-theme-allowed = What people may pick
admin-brands-theme-allow-custom = People may make a theme of their own colours
admin-brands-theme-allow-all-presets = Every preset, also ones added later
admin-brands-theme-allow-all-presets-hint = Turn this off for a fixed corporate look. The accessibility presets help people with colour vision differences, so consider keeping them.
admin-brands-theme-allowed-hint = Only these presets can be picked. The default theme is always available.
admin-brands-images = Images
admin-brands-images-hint = PNG, JPEG, WebP, SVG or ICO, at most { $max }.
admin-brands-images-unavailable = Image upload is not available: the server has no object storage set up.
admin-brands-slot-logo = Logo
admin-brands-slot-logo-dark = Logo, dark theme
admin-brands-slot-icon = App icon
admin-brands-slot-icon-dark = App icon, dark theme
admin-brands-slot-favicon = Favicon
admin-brands-slot-favicon-dark = Favicon, dark theme
admin-brands-slot-sso-icon = Sign-in provider icon
admin-brands-sso-label = Sign-in provider
admin-brands-sso-label-hint = Shown on the sign-in button as "Sign in with …", e.g. Microsoft. Empty: the display name.
admin-brands-image-set = Image set
admin-brands-image-none = No image
admin-brands-image-delete = Remove
admin-brands-take-over = Take over into the database
admin-brands-take-over-hint = Copies the brand into the database. From then on the console's version is used instead of the file's.
admin-brands-delete = Delete brand
admin-brands-delete-restore = Delete and use the configuration file again
admin-brands-delete-confirm = Click again to delete
admin-brands-close = Close
admin-settings-title = Limits and rules
admin-settings-subtitle = Limits, rules and mail texts that used to need the configuration file. A group you do not change keeps the file's values.

## Key names in keyboard shortcuts (the caps shown on a keyboard)

## Settings: sections, search and rows (#327)
# Files view and setup checklist (issue #301)
admin-integrations-unavailable = Bots are not available in this build.
admin-integrations-title = Bots
admin-integrations-subtitle = Bot accounts for the integration bridge: logs, monitoring alerts and CI results in encrypted channels.
admin-integrations-name = New bot
admin-integrations-name-example = e.g. NAS bridge
admin-integrations-create = Create bot
admin-integrations-hint = A bot is a guest account without a password. Create it here, run the bridge with its token, then add the bot to channels in the channel settings under Integrations.
admin-integrations-col-bot = Bot
admin-integrations-col-created = Created
admin-integrations-col-status = Status
admin-integrations-empty = No bots yet.
admin-integrations-active = Active
admin-integrations-revoked = Revoked
admin-integrations-paused = Paused
admin-integrations-paused-hint = The person who created this bot was deactivated, and they know its token. A new token brings the bot back.
admin-integrations-rotate = New token
admin-integrations-picture = Picture
admin-integrations-picture-remove = Remove picture
admin-integrations-revoke = Revoke
admin-integrations-revoke-confirm = Revoke for good
admin-integrations-reveal-title = Token of { $name }
admin-integrations-reveal-once = Copy it now: it is shown only once and cannot be looked up later. A new token replaces this one at once.
admin-integrations-token = Bot token (save it into /run/secrets/teamcraft-bridge-token)
admin-integrations-config = Bridge configuration (teamcraft-bridge.toml)
admin-integrations-reveal-done = I have saved it
admin-integrations-next-steps = Next: add the bot to the channels it serves (channel settings, Integrations), then start the bridge once so it enrolls its device.

## Outgoing webhooks (docs/webhooks.md)
admin-webhooks-title = Webhooks
admin-webhooks-subtitle = Tell other systems (ticketing, CI, chat-ops) when channels are created or archived, people join or leave, or calls start and end. Only IDs and times are sent: never names or messages, and nothing about direct messages.
admin-webhooks-secret-title = Signing secret
admin-webhooks-secret-once = Copy it now: it is shown only once. The receiver checks the webhook-signature header with it (Standard Webhooks). A new secret replaces this one at once.
admin-webhooks-secret = Secret
admin-webhooks-secrets-unavailable = Webhooks need a settings key to store their secrets ([secrets] in the configuration file).
admin-webhooks-new = New webhook
admin-webhooks-url-hint = The URL must use https and point to a public address; addresses of the server's own network are refused.
admin-webhooks-url-hint-private = This server allows targets in private networks and plain http ([webhooks] allow_private_targets).
admin-webhooks-create = Add webhook
admin-webhooks-empty = No webhooks yet.
admin-webhooks-status-on = Active
admin-webhooks-status-off = Off
admin-webhooks-status-failing = Failing
admin-webhooks-queued = { $count ->
    [one] { $count } event waiting
   *[other] { $count } events waiting
  }
admin-webhooks-dropped = { $count ->
    [one] { $count } dropped
   *[other] { $count } dropped
  }
admin-webhooks-last-success = Last delivered
admin-webhooks-last-failure = Last failure
admin-webhooks-paused-until = Next attempt
admin-webhooks-events = Events
admin-webhooks-edit = Edit
admin-webhooks-test = Send test
admin-webhooks-test-ok = The test event was accepted.
admin-webhooks-rotate = New secret
admin-webhooks-rotate-warning = The old secret stops working at once: the receiver rejects requests until it has the new one.
admin-webhooks-rotate-confirm = Replace the secret
admin-webhooks-deliveries = Deliveries
admin-webhooks-deliveries-empty = Nothing sent yet.
admin-webhooks-delete = Delete
admin-webhooks-delete-confirm = Delete with its waiting events
admin-webhooks-col-time = Time
admin-webhooks-col-attempt = Attempt
admin-webhooks-col-result = Result
admin-webhooks-outcome-delivered = Delivered
admin-webhooks-outcome-retrying = Failed, will retry
admin-webhooks-outcome-failed = Failed, dropped
admin-webhooks-url = URL
admin-webhooks-description = Description
admin-webhooks-description-hint = Optional: what receives the events, for the admins.
admin-webhooks-enabled = Send events
admin-webhooks-error-description = Use one line of at most 200 characters.
admin-webhooks-error-events = Pick at least one event.
admin-webhooks-event-channel-created = Channel created
admin-webhooks-event-channel-archived = Channel archived
admin-webhooks-event-channel-unarchived = Channel restored
admin-webhooks-event-channel-deleted = Channel deleted
admin-webhooks-event-member-joined = Member joined
admin-webhooks-event-member-left = Member left
admin-webhooks-event-call-started = Call started
admin-webhooks-event-call-ended = Call ended
admin-webhooks-event-health-alert_raised = Health alert raised
admin-webhooks-event-health-alert_resolved = Health alert resolved
admin-webhooks-event-ping = Test

## Notetaker (admin.md §3.7)
admin-import-title = Import history
admin-import-subtitle = History from another chat: the account the import tool signs in as, and until when it may import and join conversations.
import-e2ee-warning = While the import runs, the import account is a member of the conversations it imports into, direct messages and notes included, and can read what is written there until everybody is in and it leaves. People see a notice in those direct messages.
import-account = Import account
import-account-none = No import
import-account-hint = An account of the identity provider with the admin role, used only for the import. Messages it imported show their original author only while it is named here.
import-until = May import until
import-open = The import is open.
import-closed = The import is closed: imported messages keep their origin, nothing new is imported.
import-end = End import
admin-notetaker-title = AI notetaker
admin-notetaker-subtitle = An AI participant that can be added to calls: it makes a transcript of the call and posts a summary and the transcript in the call's conversation.
notetaker-e2ee-warning = Calls with the notetaker are not end-to-end encrypted towards it: their audio goes to the notetaker and on to OpenRouter and the model's provider. Everyone in the call sees that it is there. Read the data processing notes in the admin guide (GDPR) before you turn it on.
notetaker-enabled = Notetaker on
notetaker-enabled-hint = It can be added to calls: in a call, "Add notetaker" first adds it to the conversation where needed (channels where the user manages members, and the user's own meetings). When scheduling a meeting it is the first entry of "Invite people".
notetaker-bot = Notetaker account
notetaker-bot-none = Choose a bot account
notetaker-bot-hint = Create a bot account under Integrations and run teamcraft-notetaker with its token. Everybody's app shows this account as the notetaker.
notetaker-inviters = Who may add it
notetaker-inviters-members = Members (not guests)
notetaker-inviters-admins = Admins only
notetaker-anyone-stop = Anyone may remove it
notetaker-anyone-stop-hint = Everyone in the conversation, guests included, can remove it from a call. Off: only whoever added it, people who may add it, and admins.
notetaker-models = Models and language
notetaker-models-hint = OpenRouter model IDs (author/model). The defaults cost about USD 0.22 per meeting hour.
notetaker-transcription-model = Transcription model
notetaker-summary-model = Summary model
notetaker-language = Language of transcript and summary
notetaker-language-auto = Automatic
notetaker-language-de = German
notetaker-language-en = English
notetaker-language-fr = French
notetaker-language-es = Spanish
notetaker-language-it = Italian
notetaker-language-nl = Dutch
notetaker-prompt = Summary instructions
notetaker-prompt-hint = Leave empty for the built-in instructions (summary, decisions, action items with owners, open questions). {"{"}language{"}"}, {"{"}date{"}"} and {"{"}participants{"}"} are filled in.
notetaker-zdr = Zero data retention only
notetaker-zdr-hint = Requests may only go to endpoints that keep no data and don't train on it.
notetaker-key = OpenRouter API key
notetaker-key-hint = Write-only: stored encrypted on the server and handed only to the notetaker's account. Its fingerprint is signed with the policy, so the notetaker uses no other key.
notetaker-key-stored = A key is stored on the server (since { $date }).
notetaker-key-stored-undated = A key is stored on the server.
notetaker-key-not-stored = No key is stored on the server.
notetaker-key-no-secrets = This server can't store keys (no settings key): put the key into the notetaker's configuration and enter it here too, which signs only its fingerprint.
notetaker-key-signed = Signed fingerprint: { $fingerprint }…
notetaker-key-remove = Remove the stored key
notetaker-error-bot = Choose the notetaker's account before turning it on.
notetaker-error-key = Enter the OpenRouter API key before turning the notetaker on.
notetaker-error-model = Model IDs look like author/model, in lower case.
notetaker-error-language = Choose a language.
notetaker-error-prompt = The instructions are empty or longer than 8000 characters.
notetaker-error-other = These settings can't be signed. Reload the page and try again.

## System health (issue #213)
admin-health-title = System health
admin-health-subtitle = Whether the server, its backends and its backups are working. Names, states and times only: nothing from any conversation.
health-loading = Loading the checks…
health-summary-ok = All checks pass.
health-summary-failing = { $count ->
    [one] One check is failing. It is not an alert yet.
   *[other] { $count } checks are failing. They are not alerts yet.
}
health-summary-alerts = { $count ->
    [one] One check needs attention.
   *[other] { $count } checks need attention.
}
health-alerting-on = { $count ->
    [one] Alerts are on: a check must fail for a minute before admins are told.
   *[other] Alerts are on: a check must fail for { $count } minutes before admins are told.
}
health-alerting-off = Alerts are off. The checks still show here.
health-open-settings = Change in Settings
health-checks = Checks
health-checked = Checked { $when }.
health-not-checked = Not checked yet.
health-footnote = This page updates when an alert changes, and every 30 seconds while it is open.
health-alerts = Alerts
health-alerts-none = No alerts since the server started.
health-alerts-hint = Admins and owners see new alerts here and on the Administration menu, by e-mail when that is on in the settings, and through webhooks subscribed to health alerts. The list starts again when the server restarts.
health-alert-open = Raised { $raised }, still open.
health-alert-resolved = Raised { $raised }, resolved { $resolved }.
health-failing-since = Failing since { $when }.
health-status-ok = OK
health-status-failing = Failing
health-status-alert = Alert
health-status-no-data = No data yet
health-status-not-configured = Not set up
health-detail-backup = Last backup { $when }.
health-detail-report = Last report { $when }.
health-detail-job = Last ran { $when }.
health-detail-holiday-feed = Copy fetched { $when }.
health-detail-job-not-yet = Has not run since the server started.
health-detail-certificate = { $count ->
    [one] One day until it expires.
   *[other] { $count } days until it expires.
}
health-detail-certificate-expired = Expired.
health-detail-disk = { $percent }% in use.
health-detail-probe = Answered the last probe in { $ms } ms.
health-detail-loss = Packet loss of the worst 5 % of call samples: { $percent }% or more.
health-check-database = Database
health-check-database-hint = Answers the server's queries.
health-check-object_storage = Object storage
health-check-object_storage-hint = Holds attachments. The server asks it every few seconds, also when nobody uploads. Off when none is set up.
health-check-identity_provider = Identity provider
health-check-identity_provider-hint = Signs people in and answers the server's checks.
health-check-push_gateway = Push gateway
health-check-push_gateway-hint = Delivers wake-ups to the store apps. The server asks it now and then, also when nobody needs a wake-up. Off when none is set up.
health-check-push_service = Push services
health-check-push_service-hint = The services the server sends to directly. Fails when the last attempt of one was refused.
health-check-media_server = Media server
health-check-media_server-hint = Reports to the server every few seconds while it runs.
health-check-media_udp_ipv4 = Media server reachable (IPv4)
health-check-media_udp_ipv4-hint = The server knocks on the media server's public UDP port like an app does. Fails when nothing answers, usually because a firewall blocks it: calls then fall back to the slower TCP way. Off without calls, or when probing is off in Settings.
health-check-media_udp_ipv6 = Media server reachable (IPv6)
health-check-media_udp_ipv6-hint = The same over IPv6. Off when the media server has no IPv6 address or the server itself has no IPv6 connection.
health-check-call_quality = Call quality
health-check-call_quality-hint = From the media server's figures over the last minutes. Fails when calls lose more packets than the limit in Settings, or when almost every call comes over the TCP fallback because UDP is blocked. A few calls are not enough to tell.
health-check-secret_expiry = Expiring keys
health-check-secret_expiry-hint = The server's keys that expire and whose expiry it can read: the FCM service account key and the identity provider's client secret. Fails when one expires within the limit in Settings. Off when none of them is set up.
health-check-oidc_sync = Identity provider sync
health-check-oidc_sync-hint = Compares users with the identity provider on a schedule. Late after the set number of missed runs, three by default.
oidc-sync-title = Identity provider sync
settings-group-mappings = Groups from the identity provider
settings-group-mappings-hint = Members of a group at the identity provider join these spaces and, of those spaces, these public channels, once each, with the sync's next run. Leaving the group removes nobody.
settings-group-mappings-rule = Rule
settings-group-mappings-path = Group path
settings-group-mappings-path-error = Enter the group's path, for example /engineering.
settings-group-mappings-spaces = Spaces
settings-group-mappings-spaces-error = Choose at least one space.
settings-group-mappings-channels = Public channels in these spaces (optional)
settings-group-mappings-add = Add rule
settings-group-mappings-remove = Remove rule
provider-events-title = Identity provider events
provider-events-hint = With a secret set, the identity provider can report changes (a user disabled, a role or group changed) to POST /api/v1/identity-provider/events with the header "Authorization: Bearer" and the secret. The sync then runs within seconds instead of at its next interval. The report only starts a run: the sync reads the provider itself.
provider-events-needs-sync = Events only start the sync, which is not running on this instance.
provider-events-off = Off: changes are picked up at the sync's next interval.
provider-events-none-yet = On. No event has arrived yet.
provider-events-last = On. Last event { $when }.
provider-events-secret-once = Copy it now: it is shown only once. Enter it in the identity provider's event listener. A new secret replaces this one at once.
provider-events-create = Create secret
provider-events-rotate = New secret
provider-events-delete = Turn off
provider-events-delete-question = Turn events off? The provider's reports are refused; the sync still runs at its interval.
provider-events-delete-yes = Turn off
scim-title = SCIM provisioning
scim-hint = Identity providers that push accounts and groups, for example through SCIM, use this base URL and a token made here.
scim-base-url = Base URL
scim-loading = Loading SCIM clients…
scim-empty = No SCIM client yet.
scim-limit-reached = { $count ->
    [one] At most { $count } SCIM client. Revoke one to add another.
   *[other] At most { $count } SCIM clients. Revoke one to add another.
  }
scim-token = Token
scim-token-once = Copy it now: it is shown only once. Enter it in the identity provider as the bearer token. A new token replaces this one at once.
scim-client-attribute = Sign-in subject: { $attribute }
scim-client-users = { $count ->
    [one] { $count } account
   *[other] { $count } accounts
  }
scim-client-groups = { $count ->
    [one] { $count } group
   *[other] { $count } groups
  }
scim-client-last-used = Last used { $when }
scim-client-never-used = Not used yet
scim-client-token-rotated = Token from { $date }
scim-rotate = New token
scim-rotate-question = Make a new token? The current one stops working at once.
scim-rotate-yes = Make new token
scim-revoke = Revoke
scim-revoke-question = Revoke this client? Its token stops working; the accounts it made stay.
scim-revoke-yes = Revoke
scim-new = New SCIM client
scim-name = Name
scim-name-hint = How you recognise it, for example the identity provider's application name.
scim-error-name = Enter a name of at most 100 characters.
scim-attribute = Identity attribute
scim-attribute-hint = The SCIM attribute that equals the sign-in subject (sub), so the first sign-in finds the account SCIM made.
scim-attribute-external-id-hint = Okta, and providers that send their own user ID there.
scim-attribute-user-name-hint = When the user name is the sign-in subject.
scim-create = Add client
oidc-sync-not-configured = Not set up. Without it, someone disabled at the identity provider keeps access until their sign-in ends. Set oidc.sync.client_secret: it is required for production.
oidc-sync-switched-off = Switched off by oidc.sync.is_enabled = false. Someone disabled at the identity provider keeps access until their sign-in ends. It is required for production.
oidc-sync-dry-run = Dry run: the sync only reports what it would change and changes nothing.
oidc-sync-stale = { $count ->
    [one] The sync has not run for more than one interval. Check the identity provider and the service account.
   *[other] The sync has not run for more than { $count } intervals. Check the identity provider and the service account.
}
oidc-sync-held = { $count ->
    [one] The safety brake is holding back 1 deactivation.
   *[other] The safety brake is holding back { $count } deactivations.
}
oidc-sync-held-hint = This looks more like a mistake at the identity provider than like people leaving. Check the provider first: if it was a mistake, fix it there and this list clears by itself. Other leavers are still deactivated as usual.
oidc-sync-leavers-held = { $count ->
    [one] This app reached its daily limit of automatic removals: { $count } more person who left waits to be removed from all chats by an admin.
   *[other] This app reached its daily limit of automatic removals: { $count } more people who left wait to be removed from all chats by an admin.
  }
oidc-sync-confirm = Confirm these deactivations
oidc-sync-confirm-question = { $count ->
    [one] Deactivate this person now? Their sessions end at once. This is undone when the identity provider enables them again.
   *[other] Deactivate these { $count } people now? Their sessions end at once. This is undone when the identity provider enables them again.
}
oidc-sync-confirm-yes = Yes, deactivate
oidc-sync-confirmed = Confirmed
oidc-sync-cause-removed = removed from the identity provider
oidc-sync-cause-disabled = disabled at the identity provider
oidc-sync-cause-no-role = no TeamCraft role left at the identity provider
oidc-sync-cause-other = other reason
oidc-sync-never-ran = Has not run yet.
oidc-sync-last-run = Last run
oidc-sync-outcome = Result
oidc-sync-changes-title = Changes
oidc-sync-duration = { $when }, took { $seconds } s
oidc-sync-outcome-ok = Finished
oidc-sync-outcome-partial = Finished with errors: some changes failed and are tried again next run
oidc-sync-outcome-held = Finished, safety brake engaged
oidc-sync-outcome-dry-run = Finished as a dry run
oidc-sync-outcome-failed = Failed, nothing was changed
oidc-sync-error-unreachable = The identity provider did not answer.
oidc-sync-error-refused = The identity provider refused the service account.
oidc-sync-error-invalid = The identity provider sent an unexpected answer.
oidc-sync-error-no-users = The identity provider listed no users.
oidc-sync-error-database = The database refused.
oidc-sync-failures = { $count } failures in a row.
oidc-sync-changes = { $deactivated } deactivated, { $reactivated } reactivated, { $roles } role changes, { $groups } group changes, { $created } accounts made before their first sign-in, { $deleted } never signed in and removed, { $failed } failed
oidc-sync-unfinished = { $count ->
    [one] 1 deactivation is still being finished; access is already refused.
   *[other] { $count } deactivations are still being finished; access is already refused.
}
oidc-sync-pending-removals = { $count ->
    [one] 1 deactivated account still has devices in encryption groups. Only an admin's "Remove from all chats" takes them out.
   *[other] { $count } deactivated accounts still have devices in encryption groups. Only an admin's "Remove from all chats" takes them out.
}
oidc-sync-open-users = Open Users
oidc-sync-preview = Check what a run would change
oidc-sync-preview-title = What a run would change now
oidc-sync-preview-summary = { $deactivate } deactivated, { $held } held back, { $reactivate } reactivated, { $roles } role changes, { $created } accounts made before their first sign-in. A run may deactivate { $allowed } of { $active } active users.
health-detail-held = { $count ->
    [one] 1 deactivation is waiting for a decision.
   *[other] { $count } deactivations are waiting for a decision.
}
health-check-oidc_sync_brake = Identity provider sync: safety brake
health-check-oidc_sync_brake-hint = Holds deactivations back when a run would deactivate too many people at once. Fails while any are waiting for a decision.
health-check-retention = Retention job
health-check-retention-hint = Deletes what is past its retention. Late after three missed runs.
health-check-partition_maintenance = Message partitions
health-check-partition_maintenance-hint = Creates the storage for coming months ahead of time. Late after three missed runs.
health-check-backup = Backup
health-check-backup-hint = Reported by the deployment. Fails when the last backup is older than the limit in Settings.
health-check-certificate = Certificate
health-check-certificate-hint = Reported by the deployment. Fails when the served certificate expires within the limit in Settings.
health-check-disk_space = Disk space
health-check-disk_space-hint = Measured by the server, and reported by the deployment where it does; the fuller disk counts. Fails when it is fuller than the limit in Settings.
health-check-holiday_feed = Holiday feed
health-check-holiday_feed-hint = The iCalendar feed of public holidays set under Settings. Fails when its copy is older than the limit there, or when no fetch has worked yet. Off without a feed.
policy-owners-hint = Owners keep the workspace in order, and their apps sign the admin roster and this policy by themselves. Keep at least two: if the only owner leaves or loses all devices and the recovery kit, nobody can manage the workspace again. To replace an owner, add the new one first.
roster-by-hand = Change the roster by hand
roster-signing-no-role-claim = Roles can't follow the identity provider by themselves yet, because its ID tokens don't carry them where this workspace reads them. Your operator needs to add the role mapper, or, if the provider names roles in another claim, enter it under "Identity provider settings" below; see "Role signing" in the operations guide. Until then, change roles below by hand.
roster-signing-no-key-claim = Roles can't follow the identity provider by themselves yet, because it doesn't keep the attribute with people's identity keys. Your operator needs to set it up; see "Role signing" in the operations guide. Until then, change roles below by hand.
roster-signing-provider-changed-detail = This app's sign-in comes from { $issuer }, not from the identity provider the workspace trusts, so roles aren't changed by themselves. If you moved to a new provider on purpose, choose "Trust the provider I sign in with next" below.
policy-role-signing = Who signs role changes
policy-role-signing-automatic = Owners' apps, following the identity provider (recommended)
policy-role-signing-manual = An owner, by hand
policy-role-signing-hint = Automatic means whoever controls the identity provider can appoint admins, as far as they can already sign in as people. Admins can't read old content either way. By hand, an owner has to confirm every change here.
policy-key-attestation = Colleagues' keys
policy-key-attestation-optional = Confirmed by the identity provider where possible (recommended)
policy-key-attestation-required = Only keys the identity provider confirmed
policy-key-attestation-hint = Apps check with the identity provider that a colleague's key is theirs, so a compromised server can't slip in a fake one. For now this covers owners and admins, whose provider accounts the owners' apps signed; other members' keys are trusted on first use either way. "Only confirmed keys" refuses unconfirmed keys of owners and admins. Keys apps trusted before stay trusted.
policy-role-owner-name = Owner role at the identity provider
policy-role-admin-name = Admin role at the identity provider
policy-role-names-hint = The client roles that make somebody an owner or admin. Only change them if your identity provider uses other names.
policy-role-name-empty = Enter the name of the role. Saved empty, it goes back to the usual name.
policy-roles-claim = Claim with the roles
policy-roles-claim-hint = Where the identity provider's ID tokens name the roles, as claim names separated by dots, for example groups. Leave it empty for the client roles (Keycloak). Your operator knows which claim the server reads.
policy-roles-claim-unusable = This claim names the person, not their roles, so no role is read from it. Enter a claim only the identity provider sets, or leave it empty.
policy-role-provider = Trusted identity provider: { $issuer }
policy-role-provider-reset = Trust the provider I sign in with next
policy-role-provider-details = Identity provider settings
roster-signing-reported-gone = The server reports that { $names } no longer holds an admin role. Unless the identity provider says otherwise, they come off the roster in a few days, one at a time. If that's wrong, check the server: nothing else is needed.
roster-signing-awaiting-owner = The identity provider makes you an owner. That's in force as soon as another owner's app has been open. If no other owner is left, ask your operator to give the former owner their role back for a moment.

# Contradictions about people and the owner's correction of a member's account (issue #1880)
roster-signing-contradictory-roles = What the identity provider or the server says about { $names } doesn't match the roster. Check their role at the provider and, if needed, change it below under "Change the roster by hand".
roster-signing-contradictory-accounts = The identity provider account noted for { $names } isn't the one their app signs in with, so colleagues' apps can't confirm their key. Another account may have got in first, or their account at the provider changed. Ask them which account is theirs, then forget the noted one.
roster-forget-account = Forget the noted account
roster-forget-confirm-title = Forget the account noted for { $name }?
roster-forget-confirm-what = Their key stays unconfirmed until their app next signs in; the account it signs in with then is noted for them. No account from before now can be noted for them again.
roster-forget-confirm-close = If the noted account isn't theirs, also close it at the identity provider: otherwise it can try again with a fresh sign-in.
roster-forget-confirm = Forget account
roster-account-noted = Noted account:
roster-account-signing-in = Signs in with:
roster-account-unseen = not seen on this device
roster-account-id = ID { $id }

policy-scheduled = Scheduled messages
policy-scheduled-hint = The server holds these encrypted and releases them at their time, whether their author's devices are on or not. It enforces this rule.
policy-scheduled-enabled = People can schedule messages
policy-scheduled-enabled-hint = Off: "Send later" goes away, and messages already scheduled don't go out by themselves: they wait until their owner sends or cancels them.
policy-scheduled-horizon = How far ahead
policy-scheduled-cap = Waiting messages per person
admin-channel-restore = Restore
admin-channel-archive-confirm = Archive this channel for everyone? Its members can still read it but nobody can post, and it leaves their lists. Nothing is deleted, and you can restore it here.
admin-guests-filter = Show
admin-guests-filter-all = All guests
admin-guests-filter-expiring = Expiring soon
admin-guests-filter-no-sponsor = Without a sponsor
admin-guests-filter-never = Never signed in
admin-guests-sponsor-placeholder = Search by sponsor name…
admin-guests-any = Any
admin-guests-bulk = Selected guests
admin-guests-selected = { $count ->
    [one] { $count } guest selected
   *[other] { $count } guests selected
}
admin-guests-select = Select { $name }
admin-guests-remove = Remove
admin-guests-remove-confirm = { $count ->
    [one] Remove this guest now? They lose access to the space and its channels, and their sponsor is not told. Their messages stay under the retention rules.
   *[other] Remove these { $count } guests now? They lose access to the space and its channels, and their sponsors are not told. Their messages stay under the retention rules.
}
admin-guests-never = Never signed in
admin-guests-no-sponsor = No sponsor
admin-guests-no-expiry = Never
policy-guest-notices = Notices before a guest's access ends
policy-guest-notices-hint = The guest, their sponsor and the space's admins get a notice in the app. The guest and the sponsor also get a mail, which names no guest and no space.
policy-guest-notices-default = 14 and 3 days before
policy-guest-notices-long = 30, 14 and 3 days before
policy-guest-notices-short = 7 and 1 day before
policy-guest-notices-off = No notices
policy-guest-sponsor-extension = How far sponsors may extend a guest
policy-guest-sponsor-extension-hint = From today. Admins aren't limited.
policy-guest-sponsor-none = Sponsors may not extend
policy-guest-sponsor-days = { $count ->
    [one] Up to { $count } day
   *[other] Up to { $count } days
}
audit-guest-extended = Guest extended
audit-guest-sponsor-changed = Guest sponsor changed
audit-channel-restored = Channel restored
admin-guests-skipped = { $count ->
    [one] One of them never expires and is left out when extending.
   *[other] { $count } of them never expire and are left out when extending.
}

## Problem reports (docs/bug-reports.md)
policy-bug-reports = Problem reports
policy-bug-reports-hint = "Report a problem" sends a person's description, an optional screenshot and the app's recent log, end-to-end encrypted, as a direct message. Choose who receives them.
policy-bug-reports-admins = Owners and admins
policy-bug-reports-admins-hint = Everyone with a role in the workspace's signed admin list. Nothing to set up.
policy-bug-reports-named = These people
policy-bug-reports-named-hint = For example the people who look after TeamCraft. Until you pick someone, reports go to the owners and admins.
policy-bug-reports-chosen = Recipients of problem reports

## Inactive channels and idle guest accounts (issue #212)
policy-guest-deactivate = Deactivate a local guest account after its last space ended
policy-guest-deactivate-never = Never
policy-guest-deactivate-hint = Applies to guests with a password of their own that belong to no space any more. The account is only deactivated, not deleted, and an admin can reactivate it.
policy-inactivity = Inactive channels
policy-inactivity-hint = The server only sees when the last message was stored, never what it says. Off by default: nothing is noticed, archived or deleted until you turn it on.
policy-inactivity-enable = Look after channels nobody writes in
policy-inactivity-enable-hint = The owners of a quiet channel get a mail first. The channel is archived later only if nobody writes in it or keeps it open. Channels nobody can be told about are left alone.
policy-inactivity-notice = Tell the owners after this long without a message
policy-inactivity-archive = Archive after the notice
policy-inactivity-archive-hint = Archived channels stay readable and an admin can restore them. With "notices only" nothing is archived.
policy-inactivity-notice-only = Notices only, never archive
policy-inactivity-snooze = Keeping a channel open lasts
policy-inactivity-limit = Most channels per run
policy-inactivity-limit-hint = A safety limit for noticing, archiving and deleting each, per hourly run. The audit log says when it held something back.
policy-inactivity-channels = { $count ->
    [one] { $count } channel
   *[other] { $count } channels
  }
policy-inactivity-delete = Delete channels the policy archived
policy-inactivity-delete-never = Never
policy-inactivity-delete-hint = The only way this policy deletes messages. It deletes only channels it archived itself and nobody restored, and the owners are warned 7 days before. Cannot be undone.
admin-inactivity-notified = The owners were told that this channel is quiet.
admin-inactivity-archive-on = Archived on { $date } unless somebody writes in it or keeps it open.
admin-inactivity-archived = Archived automatically because it was quiet.
admin-inactivity-delete-on = Deleted on { $date } unless somebody restores it or postpones the deletion.
admin-inactivity-kept-open = Kept open until { $date }.
admin-inactivity-keep-open = Keep open
admin-inactivity-postpone-delete = Postpone deletion
audit-inactivity-notice = Owners told about a quiet channel
audit-channel-auto-archived = Quiet channel archived
audit-channel-auto-deleted = Archived channel deleted
audit-inactivity-snoozed = Channel kept open
audit-inactivity-limited = Inactivity run stopped at its limit
audit-legal-hold-placed = Legal hold placed
audit-legal-hold-released = Legal hold released
audit-audit-exported = Audit log exported
legal-hold-title = Legal hold
legal-hold-intro = A held conversation keeps everything: retention doesn't delete its messages and files, nobody can delete it, and a message its author deletes stays on the server, hidden, until the hold is released. Hold a channel, or a person: then every conversation they are in is held, their direct messages and groups too. Every member sees that the conversation is held, with its reference. Only owners place and release holds; their app signs the change.
legal-hold-none = No channel or person is under legal hold.
legal-hold-col-reference = Reference
legal-hold-col-since = Since
legal-hold-release = Release
legal-hold-release-label = Release the legal hold on { $channel }
legal-hold-place-title = Place a legal hold
legal-hold-choose-channel = Choose a channel
legal-hold-reference = Case reference
legal-hold-reference-hint = A case or matter number. Every member of the channel reads it: no names, no reasons.
legal-hold-place = Place hold
legal-hold-error-channel = Choose the channel to hold.
legal-hold-error-held = This channel is already held.
legal-hold-error-full = At most { $max } channels and people can be held. Release one first.
legal-hold-error-reference = Enter a reference of 1 to { $max } characters, on one line.
audit-space-archived = Space archived with its channels
audit-space-restored = Space restored

# Legal hold on people and direct messages (issue #2135)
audit-legal-hold-deletions-applied = Held deletions applied
legal-hold-col-held = Held
legal-hold-col-covers = Covers
legal-hold-covers-channel = This channel
legal-hold-covers-direct = This conversation
legal-hold-target = What to hold
legal-hold-target-channel = A channel
legal-hold-target-person = A person
legal-hold-person = Person
legal-hold-choose-person = Choose a person
legal-hold-scope = What it covers
legal-hold-scope-all = All their conversations
legal-hold-scope-all-hint = Every channel, direct message and group they are in, and the ones they leave while held. Meeting chats aren't covered.
legal-hold-scope-direct = Their direct messages and groups
legal-hold-scope-direct-hint = Also once the person or the other side is deleted. Their channels aren't held.
legal-hold-person-release-label = Release the legal hold on { $person }
legal-hold-error-person = Choose the person to hold.
legal-hold-error-person-held = This person is already held.

## Users: access and the actions that can't be taken back (issue #958)
admin-user-access = Access
admin-user-danger = Restrict or remove
admin-deactivate-what = { $name } is signed out on every device and can't sign in. Their chats, devices and messages stay, so reactivating restores everything.
admin-deactivate-question = Deactivate { $name }?
admin-deactivated-done = Deactivated and no longer in any chat.
admin-remove-from-chats-what = Your app signs the removal of { $name } from every channel; the members' apps then remove their devices and rotate the keys. They leave their direct messages and spaces too. Reactivating does not undo this.
admin-remove-from-chats-question = Remove { $name } from all chats?
admin-delete-user-what = Final: the devices, keys and memberships of { $name } are removed and direct messages with them are deleted. Their channel messages stay as "Deleted user".

## What needs attention, at the top of System health (issue #958)
admin-attention-title = Needs your attention
admin-attention-open = Open { $page }
admin-attention-open-activity = Open Activity
admin-attention-unverifiable-owners = { $count ->
    [one] One owner's key can't be checked on this device, so they can't sign and don't count as an owner.
   *[other] { $count } owners' keys can't be checked on this device, so they can't sign and don't count as owners.
}
admin-attention-roles-owner = Admin roles can't follow the identity provider by themselves right now: an owner has to look at who is affected.
admin-attention-roles-operator = Admin roles can't follow the identity provider by themselves: the provider needs a setting, which the operator of the instance makes.
admin-attention-join-requests = { $count ->
    [one] An admin asks to join one of your private channels.
   *[other] { $count } admins ask to join your private channels.
}

## Administration > Calendars (docs/calendar.md §9)
admin-calendars-title = Calendars
admin-calendars-subtitle = Calendar rules, team calendars, CalDAV access and meetings of people who left. Entries can't be read here.
admin-calendars-policy = Calendar rules
admin-calendars-caldav = CalDAV access
admin-calendars-caldav-allowed = Personal and team calendars
admin-calendars-caldav-team-calendars-only = Team calendars only
admin-calendars-caldav-forbidden = Not allowed
admin-calendars-caldav-consequence = Calendars reachable over CalDAV are readable for the server. Each calendar is shared on its own.
admin-calendars-free-busy = Busy times for scheduling
admin-calendars-free-busy-published = Shown to colleagues
admin-calendars-free-busy-off = Not shown
admin-calendars-free-busy-consequence = Busy times only, no details.
admin-calendars-links = Subscribe links
admin-calendars-links-forbidden = Not allowed
admin-calendars-links-allowed = Allowed
admin-calendars-links-consequence = Anyone with the link can read the calendar. Revoked links stop working.
admin-calendars-email-reminders = E-mail reminders
admin-calendars-email-reminders-allowed = Allowed
admin-calendars-email-reminders-off = Off
admin-calendars-email-reminders-consequence = People can choose e-mail reminders. For encrypted calendars the server then gets the event's title, time and place.
admin-calendars-email-reminders-no-mail = Set up mail sending first (Administration > Mail server): without it the server can't send e-mail reminders.
admin-calendars-max-reminders = Reminders per event
admin-calendars-max-reminders-unit = at most
admin-calendars-max-reminders-range = Enter a whole number from 1 to { $max }.
admin-calendars-retention = Keep calendar entries
admin-calendars-retention-hint = Older finished entries are deleted automatically. Recurring entries and open tasks stay. A legal hold keeps everything.
admin-calendars-retention-keep = Always
admin-calendars-retention-after = Delete entries that ended more than
admin-calendars-retention-months-label = Months
admin-calendars-retention-unit = { $count ->
    [one] month ago
   *[other] months ago
}
admin-calendars-retention-range = Enter a whole number of months from 1 to { $max }.
admin-calendars-team = Team calendars
admin-calendars-team-hint = All space members except guests can read and write. Space admins rename them in the calendar.
admin-calendars-space = Space
admin-calendars-no-spaces = There are no spaces yet.
admin-calendars-loading = Loading…
admin-calendars-team-empty = This space has no team calendars.
admin-calendars-readable = Readable by the server (CalDAV)
admin-calendars-encrypted = End-to-end encrypted
admin-calendars-archived = Archived
admin-calendars-members = { $count ->
    [one] { $count } member
   *[other] { $count } members
}
admin-calendars-entries = { $count ->
    [one] { $count } entry
   *[other] { $count } entries
}
admin-calendars-changed = changed { $when }
admin-calendars-archive = Archive
admin-calendars-restore = Restore
admin-calendars-delete = Delete…
admin-calendars-delete-question = { $count ->
    [one] Delete the calendar and its entry for all members?
   *[other] Delete the calendar and its { $count } entries for all members?
}
admin-calendars-delete-yes = Delete calendar
admin-calendars-left-behind = Meetings of people who left
admin-calendars-left-behind-hint = Meetings of deactivated accounts. Invitees are notified when one is cancelled.
admin-calendars-left-behind-empty = No open meetings.
admin-calendars-organizer = Organized by { $name }
admin-calendars-series-since = repeats since { $date }
admin-calendars-cancel-meeting = Cancel meeting…
admin-calendars-cancel-meeting-question = Cancel the meeting for everyone invited?
admin-calendars-cancel-meeting-yes = Cancel meeting
admin-calendars-access = CalDAV access of a person
admin-calendars-access-hint = App passwords and subscribe links a person made for calendar apps. Revoking one stops it at once.
admin-calendars-access-person = Find a person
admin-calendars-access-empty = This person has no app passwords or subscribe links.
admin-calendars-access-password = App password
admin-calendars-access-link = Subscribe link
admin-calendars-access-calendars = { $count ->
    [one] { $count } calendar
   *[other] { $count } calendars
}
admin-calendars-access-all-shared = All shared calendars
admin-calendars-access-last-used = last used { $when }
admin-calendars-access-never-used = never used
admin-calendars-access-revoke = Revoke…
admin-calendars-access-revoke-question = Revoke it? Calendar apps using it lose access at once.
admin-calendars-access-revoke-yes = Revoke

## The runtime settings' fields and their errors (only the console shows them)
settings-f-methods = Sign-in methods
settings-f-help_text-en = Help text (English)
settings-f-help_text-de = Help text (German)
settings-f-help_link = Help page
settings-f-is_login_page_always_shown = Always show the identity provider's login page (users see and can switch the account)
settings-f-invites_require_verified_email = Invitations need a verified e-mail address
settings-f-default_spaces = Spaces every new member joins
settings-f-default_channels = Public channels they join with them
settings-f-remove_deactivated_after_days = Remove deactivated users from all chats after (empty: never)
settings-f-admin_join_request_days = Admins' requests to join a private channel expire after
settings-f-one_to_one_call_ends_for_both = 1:1 calls end for both when one side hangs up
settings-f-guest_reconnect_secs = Meeting guests who lost the connection may come back within
settings-f-read_receipts_default = Send read receipts by default
settings-f-default_level = Notify by default about
settings-f-urgent_repeat_interval_secs = Repeat urgent messages every
settings-f-urgent_max_pushes = Most pushes for an urgent message
settings-f-mobile_push_delay_secs = Delay phone pushes while the desktop is in use
settings-f-is_desktop_attention_enabled = Take desktop attention into account
settings-f-is_admins_mention_enabled = Allow @admins to mention the admins and owners
settings-f-is_enabled = Enabled
settings-f-default_interval_secs = Default interval
settings-f-min_interval_secs = Shortest interval people may choose
settings-f-grace_secs = A mention counts as missed after
settings-f-subject_one = Subject, one mention
settings-f-subject_many = Subject, several mentions
settings-f-body_one = Text, one mention
settings-f-body_many = Text, several mentions
settings-f-default_expiry_days = Default expiry
settings-f-max_expiry_days = Longest expiry
settings-f-max_downloads_cap = Most downloads per link (0: no cap)
settings-f-max_links_per_user = Most links per person
settings-f-max_attachment_bytes = Largest attachment
settings-f-max_attachment_bytes_per_user = Attachments per person in total
settings-f-max_avatar_bytes = Largest profile picture
settings-f-avatar_side_px = Profile picture size
settings-f-max_space_image_bytes = Largest space or channel picture
settings-f-max_background_bytes = Largest call background
settings-f-max_backgrounds_per_user = Call backgrounds per person
settings-f-max_group_dm_participants = Most people in a group message
settings-f-max_user_group_members = Most members in a user group
settings-f-max_meeting_mails_per_user_per_hour = Meeting mails per person and hour
settings-f-max_large_mentions_per_user_per_hour = Messages naming many people, per person and hour
settings-f-max_custom_emoji = Custom emoji in the workspace
settings-f-max_custom_emoji_bytes = Largest custom emoji picture
settings-f-max_custom_emoji_side_px = Longest side of a custom emoji picture
settings-f-max_sticker_packs = Sticker packs in the workspace
settings-f-max_stickers_per_pack = Stickers per pack
settings-f-max_sticker_bytes = Largest sticker picture
settings-f-max_sticker_side_px = Longest side of a sticker picture
settings-f-max_poll_options = Most options of a poll
settings-f-max_poll_question_chars = Longest poll question
settings-f-max_poll_option_chars = Longest poll option
settings-f-max_poll_open_days = Furthest closing time of a poll
settings-f-allows_motion_parts = Send Live Photos and Motion Photos with motion
settings-f-max_motion_part_bytes = Largest motion of a Live Photo
settings-f-max_personal_calendars = Personal calendars per person
settings-f-max_team_calendars_per_space = Team calendars per space
settings-f-max_events_per_calendar = Events and tasks per calendar
settings-f-max_calendar_payload_bytes = Largest event or task
settings-f-calendar_tombstone_retention_days = Keep deleted events for syncing devices
settings-f-max_busy_sources_per_user = Calendars a person publishes busy times for
settings-f-max_busy_records_per_user = Busy times per person
settings-f-max_email_reminders_per_user = Waiting e-mail reminders per person
settings-f-max_busy_record_dates = Changed occurrences of one repeating busy time
settings-f-max_free_busy_users = People in one "Find a time"
settings-f-max_free_busy_range_days = Days one "Find a time" covers
settings-f-max_calendar_access_per_user = CalDAV app passwords and links per person
settings-f-max_calendars_per_access = Calendars per CalDAV app password
settings-f-default_retention_days = Retention of integration channels (0: keep)
settings-f-bridge_public_url = Bridge public URL
settings-f-require_totp = Require an authenticator app
settings-f-activation_ttl_hours = Activation link valid for
settings-f-session_ttl_hours = Session valid for
settings-f-max_failed_attempts = Failed sign-ins before a lockout
settings-f-lockout_secs = Lockout lasts
settings-f-invite_subject = Invitation, subject
settings-f-invite_body = Invitation, text
settings-f-activation_subject = Activation, subject
settings-f-activation_body = Activation, text
settings-f-max_invitees = Most people per meeting
settings-f-invitation_subject = Invitation, subject
settings-f-invitation_body = Invitation, text
settings-f-update_subject = Update, subject
settings-f-update_body = Update, text
settings-f-cancellation_subject = Cancellation, subject
settings-f-cancellation_body = Cancellation, text
settings-f-dpop_policy = Tokens bound to a device
settings-f-proof_max_age_secs = Proofs are good for
settings-f-proof_leeway_secs = Allowed clock difference
settings-f-nonce_rotation_secs = The server's nonce changes every
settings-f-replay_cache_max_entries = Proofs remembered in the pool all accounts share, to refuse replays
settings-f-replay_cache_max_entries_per_user = At most for one account
settings-f-replay_cache_reserved_per_user = Kept for every account, whatever others send
settings-f-android_package_names = Android application IDs
settings-f-android_cert_fingerprints = Android signing certificates (SHA-256)
settings-f-apple_team_id = Apple team ID
settings-f-apple_bundle_id = iOS bundle ID
settings-f-hold_secs = A check must fail for
settings-f-clear_secs = An alert ends after the check was fine for
settings-f-backup_max_age_secs = The last backup is too old after
settings-f-certificate_min_days = The certificate is too close to expiry with fewer than
settings-f-disk_max_percent = The disk is too full above
settings-f-is_email_enabled = Also e-mail alerts to owners and admins
settings-f-history_days = Keep resolved alerts in the history for
settings-f-secret_min_days = A secret is too close to expiry with fewer than
settings-f-is_probing_enabled = Probe the push gateway and the media server's UDP port
settings-f-probe_interval_secs = Probe every
settings-f-probe_timeout_secs = A probe fails without an answer within
settings-f-call_max_loss_percent = Calls go badly with a packet loss above
settings-f-call_max_fallback_percent = Or with more new call sessions over the TCP fallback than
settings-f-call_window_secs = Judge calls over the last
settings-error-health-minutes = Enter 1 to 1,440 minutes.
settings-error-health-backup-hours = Enter 1 to 720 hours.
settings-error-health-days = Enter 1 to 365 days.
settings-error-health-percent = Enter 50 to 99 percent.
settings-error-health-history-days = Enter 1 to 3,650 days.
settings-error-health-probe-interval = Enter 10 to 3,600 seconds.
settings-error-health-probe-timeout = Enter 1 to 60 seconds, and no more than the interval.
settings-error-health-call-loss = Enter 1 to 50 percent.
settings-error-health-call-fallback = Enter 10 to 100 percent.
settings-error-health-call-window = Enter 1 to 60 minutes.
settings-f-mode = Crash reports go to
settings-f-dsn = DSN of the backend project
settings-f-sample_percent = Share of handled errors sent (crashes are always sent)
settings-f-trace_percent = Share of measured operations sent as performance data (start, channel switch, send, sync; lower it as the instance grows)
settings-f-slow_job_ms = Report a job of the mobile apps' core as slow after (it names the job, its wait and its queue; 0: never)
settings-f-call_reports_per_call = Problem reports one call may send at most (encryption failures, frozen video, reconnects; sampled like other errors; 0: none)
settings-f-environment = Environment name
settings-f-allows_opt_out = People may turn crash reports off in their privacy settings
settings-f-shows_notice = Tell people on the first start that the app sends crash reports
settings-error-dsn = Enter the project's DSN, like https://key@errors.example.com/1.
settings-error-bridge-url = Enter an https address without a user name, query or #fragment (http only for localhost).
settings-error-crash-percent = Enter 0 to 100 percent.
settings-error-slow-job = Enter 0 to 60000 milliseconds.
settings-error-avatar-side = Enter 64 to 2048 pixels.
settings-error-poll-options = Enter 2 to 32 options.
settings-error-poll-text = Enter 1 to 1000 characters.
settings-error-poll-days = Enter 1 to 3650 days.
settings-error-motion-bytes = Enter 1 to 64 MiB.
settings-error-personal-calendars = Enter 1 to 100 calendars.
settings-error-team-calendars = Enter 0 to 1000 calendars.
settings-error-calendar-events = Enter 100 to 1000000 events.
settings-error-calendar-payload = Enter 1 to 1024 KiB.
settings-error-calendar-tombstones = Enter 1 to 3650 days.
settings-error-busy-sources = Enter 1 to 1000 calendars.
settings-error-busy-records = Enter 100 to 1000000 busy times.
settings-error-email-reminders = Enter 10 to 100000 e-mail reminders.
settings-error-busy-dates = Enter 10 to 10000 occurrences.
settings-error-free-busy-users = Enter 1 to 500 people.
settings-error-free-busy-days = Enter 1 to 366 days.
settings-error-calendar-access = Enter 1 to 200 app passwords and links.
settings-error-calendars-per-access = Enter 1 to 500 calendars.
settings-error-call-reports = Enter 0 to 50 reports.
settings-error-crash-environment = Use 1 to 64 lowercase letters, digits, "-", "_" or ".".
settings-f-region = Region
settings-f-feed_url = iCalendar feed
settings-f-feed_refresh_secs = Fetch the feed every
settings-f-feed_max_age_secs = Alert when the feed's copy is older than
settings-error-holiday-refresh-hours = Enter 1 to 168 hours.
settings-error-holiday-max-age-days = Enter 1 to 90 days, at least one fetch interval.
settings-f-max_workspace_calendars = Whole-team calendars
settings-error-workspace-calendars = Enter 0 to 1000 calendars.

## Organization recovery: setup, requests and a person's page (docs/e2ee.md §6.3.1)
admin-recovery-heading = Account recovery
admin-recovery-unknown = Status not available on this device.
admin-recovery-not-set-up = Not set up. An owner sets it up in the security policy.
admin-recovery-no-key = Not possible. No recovery key is stored for { $name } yet. Their app stores it the next time it is online.
admin-recovery-possible = Possible. { $name } starts it: sign in on the new device and choose "Ask my IT department". The request then appears here.
admin-recovery-requested = { $name } has asked for recovery.
admin-recovery-open-security = Open security policy
org-recovery-panel-title = Account recovery
org-recovery-not-set-up = Not set up. Until then, no account can be recovered.
org-recovery-set-up = Set up recovery
org-recovery-renew = Renew recovery key
org-recovery-set-up-hint = Creates a new recovery key and splits it between the devices of all admins. Members' apps switch to it the next time they are online.
org-recovery-owner-only = Only an owner can do this.
org-recovery-too-few-admins = { $count ->
    [one] Needs at least one admin with a device.
   *[other] Needs at least { $count } admins with a device each.
  }
org-recovery-admins-uncovered = Admins can't approve their own recovery. For admins to be recoverable, you need at least { $count } admins.
org-recovery-protected = { $count ->
    [one] { $count } account can be recovered.
   *[other] { $count } accounts can be recovered.
  }
org-recovery-holders = Admins with a key share:
org-recovery-renewal-used = The recovery key was used. Renew it now: the admin who completed the recovery could have kept it.
org-recovery-renewal-too-few = Too few admins hold a key share. Until the key is renewed, no account can be recovered.
org-recovery-renewal-without-share = No key share yet: { $names }. Renew the recovery key to include them.
org-recovery-renewal-former = No longer admins, but still hold a key share: { $names }. Renew the recovery key.
org-recovery-renewal-approvals = The number of required approvals has changed. Renew the recovery key to apply it.
org-recovery-requests = Open requests
org-recovery-asked = Requested { $time }.
org-recovery-progress = { $count ->
    [one] { $approvals } of { $count } approval.
   *[other] { $approvals } of { $count } approvals.
  }
org-recovery-enter-code = Code from { $name }
org-recovery-enter-code-hint = Call { $name } on a number you know, or meet in person, and have the code read out. Never accept it by chat or email.
org-recovery-code-missing = Enter the code.
org-recovery-approve = Approve
org-recovery-deny = Deny
org-recovery-deny-question = Deny the recovery of { $name }?
org-recovery-standing-sending = Your approval is sent once you are online.
org-recovery-standing-own = This is your own request. Other admins have to approve it.
org-recovery-standing-no-share = This device has no key share, so it can't approve.
org-recovery-standing-not-covered = The security policy doesn't allow recovery for this account.
org-recovery-standing-approved = You approved. Waiting for other admins.
org-recovery-standing-unlocking = Approved. It completes once the approving admins' devices are online.
org-recovery-standing-failed = The key could not be restored. Deny the request and ask for a new one.
admin-attention-recovery-requests = { $count ->
    [one] A person is waiting for account recovery.
   *[other] { $count } people are waiting for account recovery.
  }
admin-attention-recovery-renewal = The recovery key has to be renewed.
admin-attention-recovery-not-set-up = Organization recovery is allowed but not set up.

## Resetting a person's encryption (docs/e2ee.md §6.7)
admin-reset = Reset encryption
admin-reset-what = For when { $name } has lost every device and the recovery kit. They start with new keys; their old messages are lost.
admin-reset-needs-keys = Resetting encryption is signed by an admin's app with its encryption keys: use the desktop app or a browser where you set up this account.
admin-reset-title = Reset encryption?
admin-reset-explain-stays = The account, name, sign-in, spaces and channels stay.
admin-reset-explain-lost = All devices are signed out and removed. The person can't read their earlier messages any more, and their encrypted personal calendars and scheduled messages are deleted. This can't be undone.
admin-reset-explain-after = At the next sign-in they set up the app again and get back into their chats. If their new key has to be confirmed, they read you a code for it.
admin-reset-heading = Encryption reset
admin-reset-unfinished = The reset of { $name } was interrupted. Their devices are signed out, but they can't set up the app again yet.
admin-reset-continue = Continue reset
admin-reset-withdraw = Cancel reset
admin-reset-waiting = Reset. { $name } can now sign in and set up the app again.
admin-reset-enrolled = { $name } has set up the app again. Confirm the new key so that they get back into their chats.
admin-reset-progress = { $count ->
    [one] { $confirmed } of { $count } confirmation.
   *[other] { $confirmed } of { $count } confirmations.
  }
admin-reset-confirm-key = Confirm key
admin-reset-confirmed = You confirmed. Waiting for other admins.
admin-attention-reset-confirm = Waiting for you to confirm their new key: { $names }.
admin-attention-reset-unfinished = Encryption reset interrupted: { $names }.
policy-encryption-reset = Encryption reset
policy-encryption-reset-hint = For people who lost every device and can't be recovered. An admin resets their encryption on their page under Users.
policy-encryption-reset-confirmations = Admins that must confirm the new key
policy-encryption-reset-admins = { $count ->
    [one] { $count } admin
   *[other] { $count } admins
  }
policy-encryption-reset-consequence = { $count ->
    [one] The person is back in their chats once one admin has compared their code.
   *[other] The person is back in their chats only once { $count } different admins have compared their code.
  }
audit-encryption-reset-started = Encryption reset started
audit-encryption-reset-finished = Encryption reset
audit-encryption-reset-withdrawn = Encryption reset canceled
audit-encryption-reset-key-confirmed = New key confirmed after a reset

## Guests get a new sponsor (issue #212)
admin-sponsor-save = Change sponsor
admin-sponsor-assign = Assign sponsors
admin-sponsor-choose = Choose a sponsor…
admin-sponsor-later = No new sponsor
admin-sponsor-choose-error = Choose a sponsor for these guests.
admin-sponsor-previous = Previously { $name }
admin-sponsor-loading = Loading members…
admin-sponsor-nobody = Nobody in this space may sponsor guests. Make a member space admin first.
admin-sponsor-not-allowed = You can't change sponsors in this space.
admin-sponsor-cut = Not all members are listed.
admin-sponsor-checking = Checking sponsored guests…
admin-sponsor-unknown = Sponsored guests couldn't be loaded.
admin-sponsor-running = Changing sponsors…
admin-sponsor-leaving-title = { $name } sponsors guests
admin-sponsor-leaving-hint = Choose a new sponsor for each space. Otherwise these guests keep their access until it ends, without a sponsor, and open invitations wait.
admin-sponsor-left-title = Left behind by former sponsors
admin-sponsor-left-hint = These guests keep their access until it ends. Open invitations wait until they have a sponsor.
admin-deactivate-title = Deactivate this user?
admin-attention-without-sponsor = Without a sponsor: { $what }.
