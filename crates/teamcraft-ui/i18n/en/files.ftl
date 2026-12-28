# TeamCraft UI – English (source language)
# Files, pictures and videos, previews, the lightbox and share links.

## Threads
files-count = { $count ->
    [one] { $count } file
   *[other] { $count } files
  }
files-download-all = Download all
files-saving = { $count ->
    [one] Saving { $count } file…
   *[other] Saving { $count } files…
  }
files-save-failed = The files couldn't be saved.

## First-run key setup
# ---- Meetings ----
share-page-loading = Checking the link…
share-page-title = A file was shared with you
share-page-size = Size: { $size }
share-page-password = Password
share-page-wrong-password = That password is not right.
share-page-download = Download
share-page-working = Decrypting…
share-page-note = The file is decrypted in your browser. The key stays in this link and is never sent to the server.
share-page-done-title = Your file is ready
share-page-save = Save file
share-page-failed-title = This link does not work
share-page-bad-link = The link is incomplete or damaged. Ask the sender to share it again and copy the whole link.
share-page-unavailable = The link has expired, was used up or revoked. Ask the sender for a new one.
share-page-too-large = This file is too large to open in the browser. Ask the sender to share it another way.
share-page-network = The server could not be reached. Check your connection and reload the page.
share-page-damaged = The file could not be decrypted. The link may belong to another file, or the download was damaged. Try again.
share-page-retry = Try again

# Message actions
attachment-menu-label = File
attachment-menu-open = Open
attachment-menu-save = Save…
attachment-menu-copy-image = Copy image
file-save-failed = The file couldn't be saved.

# Files and link previews
files-empty = Files and images shared here show up in this tab.
files-empty-title = No files yet
shared-kind-label = What is shared
shared-kind-files = Files
shared-kind-links = Links
links-empty-title = No links yet
links-empty = Links shared in this conversation show up here.
links-more = Show more
files-more = Show more
links-show-message = Show message
file-download = Download
file-progress = Transfer progress
file-saved = Saved on this device
file-download-network = Download failed. Check your connection and try again.
file-download-storage-unavailable = The file storage is unavailable right now. Try again in a moment.
file-download-missing = This file is no longer on the server.
file-download-intercepted = The network blocked the download: a sign-in page answered, or a certificate isn't trusted.
file-download-corrupted = The file arrived damaged and wasn't saved.
file-save-unwritable = The file couldn't be written there. Pick another folder, or check that TeamCraft may write to it.
file-drag-failed = The file couldn't be dragged. Save it instead.
file-drag-ready = “{ $name }” is ready. Drag it again.
file-too-large = File is too large
file-too-large-limit = File is too large. The limit is { $limit }.
file-retry = Try again
file-upload-stalled = Upload failed. It is tried again every few minutes, and the message waits until the file is sent.
file-cancel-upload = Cancel upload
file-progress-percent = { $percent } %
file-progress-bytes = { $done } / { $total }
file-upload-retrying = Retrying…
file-upload-processing = Processing…
file-upload-failed = Upload failed
file-upload-storage-unavailable = The file storage is unavailable right now. The file goes out by itself when it is back.
file-upload-unreadable = The file could not be read any more. Attach it again.
file-preview = Show preview
preview-unavailable = The file could not be loaded. Check your connection and try again.
preview-show-source = Show source
preview-show-formatted = Show formatted
preview-html-note = Shown without scripts and without loading anything from the web.
preview-links = { $count ->
    [one] { $count } link in this file
   *[other] { $count } links in this file
  }
preview-pdf-unreadable = This PDF could not be opened. Download it to view it elsewhere.
preview-pdf-not-drawn = This PDF can't be shown here. Download it to open it with another app.
preview-pdf-timed-out = This PDF is taking too long to open. Download it to open it with another app.
preview-zoom-in = Zoom in
preview-zoom-out = Zoom out
preview-page = Page
preview-find = Find in document
preview-find-none = No match
preview-too-large-title = Too large to preview
preview-too-large = This file is { $size }, more than the { $limit } a preview opens. Download it to open it, or raise the limit in Settings under Preferences.
preview-download-to-open = Download to open
text-preview-preparing = Preparing the preview…
text-preview-binary = This file doesn't look like text, so it can't be previewed. Download it to open it with another app.
text-preview-tools = Text tools
text-preview-content = Content of { $name }
text-preview-empty = This file is empty.
text-preview-find = Find in file
text-preview-find-count = { $current } of { $total }
text-preview-find-none = No match
text-preview-find-previous = Previous match
text-preview-find-next = Next match
text-preview-go-to-line = Go to line
text-preview-line = Line
text-preview-level = Levels shown
text-preview-level-all = All levels
text-preview-level-info = Info and above
text-preview-level-warn = Warnings and errors
text-preview-level-error = Errors only
text-preview-wrap = Wrap lines
text-preview-colors = Colors
text-preview-format-json = Format JSON
text-preview-copy = Copy the selection, or all lines shown
text-preview-filtered = { $shown } of { $total } lines shown.
text-preview-long-lines = Very long lines are shown in parts.
text-preview-json-invalid = Not valid JSON (line { $line }, column { $column }), so it is shown as it is.
text-preview-json-too-deep = Nested too deeply to format, so it is shown as it is.
text-preview-json-too-large = Too large to format, so it is shown as it is.
text-preview-truncated = Only the first { $count } lines are shown. Download the file to see all of it.
text-preview-encoding-repaired = Some bytes are not valid UTF-8 and are shown as replacement characters.
text-preview-encoding-utf16 = Read as UTF-16.
text-preview-encoding-latin1 = Not UTF-8, so it is read as Latin-1 (Windows-1252).
table-preview-view = View
table-preview-table = Table
table-preview-text = Text
table-preview-parsing = Reading the table…
table-preview-content = Table of { $name }
table-preview-delimiter = Separator
table-preview-delimiter-auto = Automatic ({ $detected })
table-preview-delimiter-auto-none = Automatic
table-preview-delimiter-comma = Comma
table-preview-delimiter-semicolon = Semicolon
table-preview-delimiter-tab = Tab
table-preview-delimiter-pipe = Vertical bar
table-preview-delimiter-colon = Colon
table-preview-delimiter-custom = Other…
table-preview-delimiter-custom-label = Characters between fields
table-preview-delimiter-custom-invalid = Use up to 8 characters, without quotation marks or line breaks.
table-preview-header = First row is header
table-preview-wrap = Wrap cells
table-preview-go-to-row = Go to row
table-preview-row = Row
table-preview-row-number = Row number
table-preview-copy-cell = Copy cell
table-preview-copy-row = Copy row
table-preview-copy-all = Copy the selection, or the whole file
table-preview-truncated = Only the first { $count } rows are shown. Download the file to see all of it.
table-preview-columns-dropped = Only the first { $count } columns are shown.
table-preview-refused-not-delimited = No separator splits every line into the same columns, so the file is shown as text.
table-preview-refused-quote = A quoted field from line { $line } is never closed, so the file is shown as text.
table-preview-refused-ragged = { $count ->
    [one] { $count } of { $rows } rows has a different number of columns, so the file is shown as text.
   *[other] { $count } of { $rows } rows have a different number of columns, so the file is shown as text.
  }
file-share = Share link…

# Workspace management
image-pick-type = Pictures must be PNG, JPEG or WebP files.
image-pick-size = That picture is too large (20 MB at most).
image-pick-unreadable = The picture could not be read.
crop-title-avatar = Crop profile picture
crop-title-space = Crop space picture
crop-title-channel = Crop channel picture
crop-title-integration = Crop integration picture
crop-stage = Picture section
crop-help = Drag to move, scroll or pinch to zoom. Keyboard: arrow keys move, + and − zoom, R rotates.
crop-preparing = Preparing the picture…
crop-zoom = Zoom
crop-zoom-value = { $percent } %
crop-zoom-in = Zoom in
crop-zoom-out = Zoom out
crop-rotate = Rotate by 90°
crop-reset = Reset
crop-preview = Preview
crop-preview-profile = Profile
crop-preview-messages = Messages
crop-preview-lists = Lists
crop-preview-settings = Settings
crop-preview-header = Channel header
crop-preview-rail = Space bar
crop-preview-sidebar = Sidebar
crop-apply = Apply
crop-retry = Try again
crop-uploading = Saving…

## Daily-use improvements (docs/ux-backlog.md)
drop-files-here = Drop to attach
drop-files-unreadable = The dropped files couldn't be read. Attach them with the + button instead.
drop-files-left-out = { $count ->
    [one] { $count } file was left out: one drop takes up to 100 files. Drop it separately.
   *[other] { $count } files were left out: one drop takes up to 100 files. Drop them separately.
  }
paste-picture-failed = The picture on the clipboard couldn't be pasted.
paste-files-unreadable = { $count ->
    [one] A copied file couldn't be read. Attach it with the + button instead.
   *[other] { $count } copied files couldn't be read. Attach them with the + button instead.
}
paste-text-failed = The clipboard could not be read

## Window controls of the desktop app's own title bar
# Image lightbox
lightbox-toolbar = File actions
lightbox-position = { $index } of { $count }
lightbox-previous = Previous image
lightbox-next = Next image
lightbox-zoom-in = Zoom in
lightbox-zoom-out = Zoom out
lightbox-zoom-reset = Zoom { $zoom }, fit to window
lightbox-show-all = All images and videos in the conversation
lightbox-save = Download
lightbox-saving = Saving…
lightbox-forward = Forward message
image-reply = Reply to this image
video-reply = Reply to this video
image-forward = Forward this image
video-forward = Forward this video
lightbox-loading = Loading the full file…
lightbox-failed = This file could not be shown.
lightbox-gone = This file is no longer available.
lightbox-too-large = This file is too large to show here. Download it instead.
lightbox-shortcut = { $action } ({ $key })
lightbox-close-tip = Close (Esc)
lightbox-view-tools = View
lightbox-rotate = Rotate
lightbox-zoom = Zoom
lightbox-fit = Fit to window
lightbox-play = Play
lightbox-pause = Pause
lightbox-thread-show = Show thread
lightbox-thread-hide = Hide thread
lightbox-more = More actions
lightbox-view-thread = View thread
lightbox-jump = Jump to message
lightbox-saved-added = Added to Saved
lightbox-saved-removed = Removed from Saved
lightbox-copy-link = Copy link to message
lightbox-link-copied = Link copied
lightbox-link-unavailable = The link is not ready yet. Try again in a moment.
lightbox-share-copied = Share link copied
share-title = Share link
share-active = Active links
share-new = New link
share-expiry = Link lasts
share-expiry-hour = 1 hour
share-expiry-day = 1 day
share-expiry-week = 7 days
share-expiry-month = 30 days
share-limit = Download limit
share-limit-none = No limit
share-password = Password (optional)
share-password-hint = At least { $count } characters; longer is better, a few random words work well. Anyone with the link can try passwords offline, so a short one protects little. The password is not sent to the server; give it to people another way than the link.
share-create = Create link
share-created = Share link created
share-copy = Copy
share-revoke = Revoke
share-revoked = Share link revoked
share-expires = Expires { $when }
share-downloads = { $used } downloads
share-downloads-limited = { $used } of { $max } downloads
share-has-password = Password
lightbox-copy-image = Copy image
lightbox-image-copied = Image copied
lightbox-copy-failed = The image could not be copied.
lightbox-details = File details
lightbox-details-close = Close file details
lightbox-details-name = Name
lightbox-details-type = Type
lightbox-details-size = Size
lightbox-details-dimensions = Dimensions
lightbox-details-dimensions-value = { $width } × { $height } px
lightbox-details-sender = Sent by
lightbox-details-sent = Sent
lightbox-thumbnails = Files in this view
lightbox-thumbnail = Show { $name }
media-open = Open { $name }
media-open-animated-playing = Open { $name }, animated image, playing
media-open-animated-paused = Open { $name }, animated image, paused
media-animation-play = Play animation
media-live-badge = Live
media-live-play = Play Live Photo
media-live-toggle = Play the motion
media-animation-pause = Pause animation
video-play = Play { $name }
video-expand = Open larger
video-play-button = Play
video-pause = Pause
video-seek = Playback position
video-position = { $current } of { $total }
video-mute = Mute
video-unmute = Unmute
video-volume = Volume
video-fullscreen = Full screen
video-exit-fullscreen = Exit full screen
video-speed = Playback speed: { $speed }
video-repeat = Repeat
# A video the app's player can't play (#804); $packages are Linux package names
video-unplayable = This video can't be played here.
video-unplayable-install = This system lacks a video decoder. Install { $packages }, then restart TeamCraft.
video-unplayable-codecs = This system lacks a video decoder. Install your distribution's GStreamer plugins for H.264 and HEVC, then restart TeamCraft.
video-open-externally = Open in video player
# Audio attachments playing in the conversation (#802)
audio-play = Play { $name }
audio-pause = Pause { $name }
audio-loading = Loading { $name }
audio-too-large = Too large to play here
audio-unplayable = This audio format can't be played here.
audio-unavailable = The audio couldn't be loaded.

## Settings: sections, search and rows (#327)
# Files view and setup checklist (issue #301)
files-title = Files
files-filter = Filter files
files-filter-all = All
files-filter-media = Images and videos
files-filter-documents = Documents
files-all-empty = Files and images shared in any of your conversations show up here.
files-space-empty = Files and images shared in this space's channels show up here.
files-filter-starred = Starred
files-scope = Where
files-scope-everywhere = Everywhere
files-sort = Sort
files-sort-newest = Newest first
files-sort-oldest = Oldest first
files-sort-name = Name
files-sort-largest = Largest first
files-sort-loaded = Sorted among the newest files. Scroll down to load more.
files-star = Star
files-unstar = Remove star
files-star-limit = You can star up to { $max } files. Remove a star to add another one.
files-starred-empty-title = No starred files
files-starred-empty = Star a file to find it here again quickly. Your stars follow you to your other devices.

# Downloads list of the desktop app (top bar)
downloads-title = Downloads
downloads-label-active = { $count ->
    [one] Downloads, { $count } running
   *[other] Downloads, { $count } running
}
downloads-recent = Recent downloads
downloads-close = Close
downloads-pause = Pause
downloads-resume = Resume
downloads-cancel = Cancel
downloads-retry = Try again
downloads-reveal = Show in folder
downloads-open = Open
downloads-forget = Remove from list
downloads-speed = { $speed }/s
downloads-left-seconds = { $count ->
    [one] { $count } second left
   *[other] { $count } seconds left
}
downloads-left-minutes = { $count ->
    [one] { $count } minute left
   *[other] { $count } minutes left
}
downloads-left-hours = { $count ->
    [one] { $count } hour left
   *[other] { $count } hours left
}
downloads-paused = Paused
downloads-retrying = Connection lost, retrying…
downloads-done = Done
downloads-opens-when-done = Opens when done
downloads-open-when-done = Open when done
downloads-keep-closed = Don't open when done
downloads-cancelled = Cancelled
downloads-unknown = Not available in this version
downloads-failed-network = Failed: network error
downloads-failed-storage = Failed: file storage unavailable
downloads-failed-missing = Failed: no longer on the server
downloads-failed-corrupted = Failed: the file arrived damaged
downloads-failed-disk = Failed: couldn't be written
downloads-failed-too-large = Failed: file too large

share-into-title = Share to…
share-into-filter = Find a conversation
share-into-recent = Recent
share-into-others = All conversations
share-into-no-match = No conversation matches.
share-into-empty = Conversations you can write in show up here once they have synced.
share-into-from-outside = This came from another app or a website. Check it before you send it.
share-into-left-out = { $count ->
    [one] { $count } file was left out: it is gone or there were too many.
   *[other] { $count } files were left out: they are gone or there were too many.
  }
share-into-waiting-choose = Something you shared waits for a conversation.
share-into-waiting-signed-out = What you shared is kept on this device. Sign in or unlock to choose a conversation.
share-into-choose = Choose
share-into-discard = Discard
share-into-failed = What you shared could not be received. Share it again.
share-into-read-failed = What you shared could not be read. Share it again.
share-into-other-account = Something shared before this sign-in was removed: it was kept for the person signed in before you.

## Editing a picture before it is sent (#1354)
picture-edit-title = Edit picture
picture-edit = Edit { $name }
picture-rotate = Rotate left
picture-reset = Reset
picture-edit-done = Done
picture-edit-failed = This picture can't be edited. It is sent as it is.
picture-crop-area = Crop frame: drag a corner or the frame, or use the arrow keys (Shift resizes)

## Voice messages (#204)
voice-message = Voice message, { $length }
voice-message-label = Voice message
voice-play = Play voice message, { $length }
voice-pause = Pause voice message
voice-loading = Loading voice message
voice-speed = Playback speed { $speed }
voice-unplayed = Not played yet
voice-take-play = Play recording
voice-take-pause = Pause recording
voice-take-unplayable = The recording can't be played here. You can still send it.
voice-record = Record a voice message
voice-busy-elsewhere = A voice message waits in another conversation. Send or discard it first.
voice-in-call = You can't record a voice message during a call.
voice-in-call-playback = Voice messages play after the call.
voice-explain = To record a voice message, TeamCraft needs your microphone. It listens only while you record, and the message is end-to-end encrypted like every file.
voice-explain-continue = Continue
voice-starting = Opening the microphone…
voice-recording = Recording
voice-review = Recording stopped. Listen to it, send it or discard it.
voice-discard = Discard recording
voice-stop = Stop recording
voice-send = Send voice message
voice-hold-hint = Release to send · slide left to discard · slide up to keep recording
voice-stopped-limit = Stopped at the longest length allowed.
voice-stopped-call = Stopped for a call.
voice-stopped-background = Stopped when the app went to the background.
voice-stopped-microphone = Stopped because the microphone stopped working.
voice-stopped-left = Stopped when you left the conversation.
voice-refused-browser = TeamCraft can't use the microphone. Allow it in your browser's site settings (the icon next to the address), then try again.
voice-refused-desktop = TeamCraft can't use the microphone. Check that one is connected and that TeamCraft may use it in your system's privacy settings, then try again.
voice-busy = Another window is recording a voice message.
voice-failed = The recording couldn't start. Try again.
voice-try-again = Try again
voice-send-failed = The voice message couldn't be handed over for sending. It is still here; try again.

# Searching a file list (#2513)
files-search-label = Search files
files-search-placeholder = Name, date, sender or kind
files-search-clear = Clear search
files-search-count = { $count ->
    [one] { $count } file found
   *[other] { $count } files found
  }
files-search-count-more = { $count ->
    [one] More than { $count } file found
   *[other] More than { $count } files found
  }
files-search-empty-title = No files match “{ $text }”
files-search-empty = Check the spelling, or search by date (“november”, “30.11.”), sender or kind (“pdf”, “image”).
# Words the search understands, in lower case, separated by spaces. A typed word may be the start of one.
files-search-today = today
files-search-yesterday = yesterday
# The twelve months from January, separated by semicolons; each with its short forms.
files-search-months = january jan; february feb; march mar; april apr; may; june jun; july jul; august aug; september sep sept; october oct; november nov; december dec
files-search-kind-image = image picture photo
files-search-kind-video = video movie
files-search-kind-audio = audio sound voice
files-search-kind-document = document
