# TeamCraft UI – English (source language)
# Calls: the call screen and pre-join, incoming calls, huddles, screen sharing and effects.

## Compact layout (phones): bottom navigation, back, menus; calls in the browser
calls-browser-title = Calls aren't available here
calls-browser-body = Call from the TeamCraft desktop or mobile app. Your conversations are there too.
calls-browser-download = Get the app
calls-unsupported-title = This browser can't make calls
calls-unsupported-body = Calls need a current Chrome, Edge, Firefox or Safari. Update your browser, switch to one of these, or call from the TeamCraft app.
calls-other-tab-title = Calls run in your other tab
calls-other-tab-body = TeamCraft is open in another tab of this browser, and calls run there. Make and take calls in that tab, or close it and reload this one.

## Calls and huddles
call-start-audio = Start audio call
call-start-video = Start video call
huddle-start = Start a huddle
huddle-join = Join huddle
huddle-leave = Leave huddle
huddle-in-progress = Huddle in progress
huddle-on-other-device = You are in this call on another device
huddle-join-here = Join here too
huddle-move-here = Move call here
huddle-leave-everywhere = Leave on all devices
huddle-bar-label = Huddle
call-bar-in-progress = Call in progress
call-bar-join = Join call
call-bar-leave = Leave call
call-bar-label = Call
call-title-direct = Call with { $name }
call-title-group = Call in { $name }
call-title-huddle = Huddle in { $name }
call-title-unnamed = Call
call-title-huddle-unnamed = Huddle
call-open = Open call
call-in-progress = In a call
call-pill-label = Call in progress
call-controls-label = Call controls
call-leave = Leave
call-leave-options = More ways to leave
call-end-for-everyone = End for everyone…
call-end-title = End the meeting for everyone?
call-end-do = End for everyone
call-minimize = Minimize call
call-add-people = Add people
call-add-chosen = People to add
call-already-in = Already in the call
call-add-hint = The call moves into a new meeting room with everybody in it. The direct messages stay as they are; the people you add don't see them.
call-add = Add to the call
call-meeting-title = Call
call-already-invited = Invited already
call-invite = Invite
call-invite-hint = They are invited to the meeting: they get its chat and can join this call from Meetings.
call-invited = Invited { $names }. They can join from Meetings.
call-share-link-hint = Only the organizer can invite people to this meeting. Share the meeting's link instead: whoever opens it asks to join, and the organizer lets them in.
call-move-offer = { $name } moved the call into a meeting room and added { $added }.
call-move-offer-notetaker = { $name } added the notetaker. The call goes on in a meeting room, where what is said is sent to OpenRouter for a transcript. You move over with everybody else.
call-move-join = Join the meeting room
ws-call-moved = { $by } moved the call into “{ $room }”
ws-call-moved-unnamed = { $by } moved the call into a meeting room
ws-call-moved-open = Open the room
call-effects = Background effects
effects-system-hint = macOS can apply its own video effects (Portrait, background, Studio Light) on top. If one of them is on, choose “None” here so they don't add up.
effects-system-open = Open macOS video effects
call-layout-gallery = Gallery view
call-layout-speaker = Active speaker view
call-hand-raise = Raise hand
call-hand-lower = Lower hand
# The call's reactions button and its picker (#2324). The reactions are emoji; these are their names.
call-reactions = Reactions
call-reaction-thumbs-up = Thumbs up
call-reaction-applause = Applause
call-reaction-laugh = Laughing
call-reaction-heart = Heart
call-reaction-celebrate = Celebrate
call-reaction-surprise = Surprised
call-reaction-other = Reaction
# Said by screen readers: who reacted with what, as listed in call-announce-reacted.
call-reaction-by = { $name } ({ $reaction })
call-participants = { $count ->
    [one] { $count } person
   *[other] { $count } people
  }
call-elapsed = Call time { $time }
call-encrypted = End-to-end encrypted
call-encrypted-detail = Only people in this call can see and hear it. Compare the code to check.
call-verification-code = Code { $code }
call-more-controls = More controls
call-more-controls-unread = { $count ->
    [one] More controls, { $count } unread message in the chat
   *[other] More controls, { $count } unread messages in the chat
  }
control-mic-mute = Mute microphone
control-mic-unmute = Unmute microphone
control-camera-off = Turn camera off
control-camera-on = Turn camera on
control-camera-flip = Switch camera
control-camera-choose = Choose camera
call-camera-fallback = { $failed } couldn't be opened, so { $used } is used instead.
control-audio-choose = Choose microphone and speaker
call-audio-system-default = System default ({ $device })
call-audio-communications = Communications device ({ $device })
call-audio-offer = { $device } is connected.
call-audio-use = Use it
call-audio-gone = { $gone } was disconnected, so { $used } is used instead.
call-audio-gone-none = { $gone } was disconnected.
call-audio-returned = Using { $device } again
call-audio-undo = Undo
call-audio-not-connected = { $device } isn't connected. Using { $used }.
call-audio-not-responding = { $device } isn't responding, so { $used } is used instead.
call-audio-chosen-microphone = The chosen microphone
call-audio-chosen-speaker = The chosen speaker
call-audio-default-moved = Now using { $device } (system default)
call-microphone-default-moved = Microphone: now { $device } (system default)
call-speakers-default-moved = Speaker: now { $device } (system default)
call-audio-communications-moved = Now using { $device } (communications device)
call-microphone-communications-moved = Microphone: now { $device } (communications device)
call-speakers-communications-moved = Speaker: now { $device } (communications device)
share-start = Share screen
share-stop = Stop sharing
share-options = Share your screen
share-sound = Share sound
share-sound-hint = What your computer plays, such as a video. The sound of this call is left out.
share-motion = Prioritize smooth motion
share-motion-hint = For video, games and scrolling: 60 frames per second at up to 1080p. Off: sharpest text, up to 1440p at 30 frames per second.
share-uhd = Share in 4K
share-uhd-hint = Up to 4K at 30 frames per second (1440p with smooth motion), for large screens. Needs a fast connection: up to 16 Mbit/s instead of 8.
share-choose = Choose what to share
share-sound-on = With sound
share-sound-unavailable = Sound can't be shared on this system
share-banner-self = You are sharing your screen
share-banner-remote = { $name } is sharing their screen
share-screen-label = Screen shared by { $name }
share-waiting = Waiting for the screen of { $name }
share-taken-over = { $name } is now sharing their screen, so your share ended.
share-taken-over-unnamed = Someone else is now sharing their screen, so your share ended.
share-preview-label = Preview of your shared screen
share-preview-caption = What others see
share-preview-hidden = Preview hidden
share-preview-hide = Hide preview
share-preview-show = Show preview
share-preview-unavailable = Others see your screen. There is no preview here.
share-preview-starting = Waiting for the first picture
share-preview-no-picture = No picture from the capture
tile-you = You
tile-muted = muted
tile-hand = hand raised
tile-speaking = speaking
tile-reconnecting = reconnecting
tile-unverified = not verified, gets no audio or video
tile-notetaker = Notetaker – transcribing
tile-host = Host
tile-co-host = Co-host
video-stalled = Video frozen
video-undecodable = Unsupported video format
video-paused-by-publisher = Video paused (weak connection)
video-held-for-voice = Video paused (weak connection)

## Video quality (#967): how sharp another person's video comes, like a video player's menu
video-quality = Video quality
video-quality-for = Video quality: { $name }
video-quality-auto = Auto
video-quality-auto-now = Auto ({ $lines }p)
video-quality-lines = { $lines }p
video-quality-hint = Auto picks the sharpest picture the connection and the tile allow. A fixed choice stays below what is sent and what the connection carries.

## Stats for nerds (#938): an overlay with technical details on every video of the call
stats-title = Stats for nerds
stats-copy = Copy stats
stats-copied = Stats copied
stats-sent-camera = Your camera, sent
stats-sent-screen = Your screen, sent
stats-received = Received video (stream { $stream })
stats-resolution = Resolution
stats-frame-rate = Frame rate
stats-bitrate = Bitrate
stats-codec = Codec
stats-encoder = Encoder
stats-layers = Simulcast layers
stats-layer = Simulcast layer
stats-loss = Packet loss
stats-network = Network
stats-frames = Frames
stats-probe = Measured at the start
stats-connection = Your connection
stats-uplink-estimate = Uplink estimate
stats-probe-uplink = Uplink probe
stats-probe-downlink = Downlink probe
stats-encoder-hardware = { $name } (hardware)
stats-encoder-software = { $name } (software)
stats-encoder-browser = { $name } (chosen by the browser)
stats-value-sent-resolution = { $sent } (capture { $capture })
stats-value-sent-frame-rate = { $fps } fps (capture { $capture })
stats-value-received-frame-rate = { $fps } fps (drawn { $drawn })
stats-value-sent-bitrate = { $rate } (estimate { $estimate })
stats-value-sent-layers = { $active } (target { $target })
stats-value-received-layer = { $layer } of { $offered } (asked ≤ { $max })
stats-value-uplink-loss = { $loss } (uplink)
stats-value-network = RTT { $rtt } · jitter { $jitter }
stats-media-path = Media path
stats-value-path-direct = Direct · RTT { $rtt }
stats-value-path-relay = Through the server
stats-value-frames = dropped { $dropped } · black { $black }
stats-limits = Held back
stats-value-limits-none = none
stats-value-limits-load = encoders overloaded ({ $reason }): { $fps } of { $planned } fps, top layers off { $off }
stats-value-limits-layer = layer { $layer } over its bitrate: { $rate } at { $fps } fps
stats-overload-skipped = frames skipped
stats-overload-queued = frames queued
stats-overload-slow = slow encoding
stats-value-probe = { $capacity } · { $loss } lost
stats-decoding = Decoding
stats-value-decoding = queue { $queue }
stats-value-decoding-limited = queue { $queue } · limited by this device ({ $reason }): layer ≤ { $layer }
stats-decode-queued = frames queued
stats-decode-late = frames late
stats-share-policy = Share policy
stats-value-share = top { $codec } { $size } at { $fps } of { $planned } fps · middle layer { $middle } · encoders AV1 { $av1 }, VP9 { $vp9 }
stats-value-share-uplink = uplink: { $steps } of { $sizes } sizes smaller
stats-share-base-only = 480p base only
stats-value-share-step = encoders overloaded ({ $reason }): step { $level } of { $levels }
stats-share-middle-on = on
stats-share-middle-off = off
stats-encoder-kind-hardware = hardware
stats-encoder-kind-software = software
stats-encoder-kind-none = none
stats-waiting = Waiting for the first numbers…
# The chat next to the video (#936)
call-chat = Chat
call-chat-label = Chat of the call
call-chat-show = Show chat
call-chat-hide = Hide chat
call-chat-show-unread = { $count ->
    [one] Show chat, { $count } unread message
   *[other] Show chat, { $count } unread messages
  }
call-chat-toast-open = New message from { $name }. Show chat
call-chat-toast-files = Sent files

## Pre-join screen
prejoin-direct-hint = Check your devices before you start the call.
prejoin-nobody = Nobody has joined yet.
prejoin-people-in-call = { $count ->
    [one] { $count } person is in the call.
   *[other] { $count } people are in the call.
  }
prejoin-camera = Camera
prejoin-microphone = Microphone
prejoin-speaker = Speaker
prejoin-mic-level = Microphone level
prejoin-test-speaker = Test speaker
prejoin-testing-speaker = Playing…
prejoin-effects = Background
prejoin-effects-hint = Effects are applied on your device before your video is sent.
prejoin-mirror = Mirror my video
prejoin-join = Join now
prejoin-camera-off = Camera off
prejoin-camera-at-join = Your camera turns on when you join
prejoin-camera-starting = Starting camera…
prejoin-camera-failed = Camera unavailable
prejoin-camera-in-use = Camera in use by another app
prejoin-camera-missing = No camera found
prejoin-camera-denied = Camera access denied
prejoin-camera-unsupported = Camera format not supported
prejoin-camera-no-picture = Camera sends no picture
prejoin-no-camera = No camera found
prejoin-no-microphone = No microphone found
prejoin-camera-blocked = Camera blocked
prejoin-microphone-blocked = Microphone blocked
prejoin-no-camera-hint = Connect a camera to turn it on.
prejoin-no-microphone-hint = Connect a microphone to turn it on.
prejoin-camera-blocked-hint = Allow the camera for this site in the browser (the icon in the address bar).
prejoin-microphone-blocked-hint = Allow the microphone for this site in the browser (the icon in the address bar).
prejoin-choose = Choose your video and audio options
prejoin-video-options = Video options
prejoin-video-settings = Video settings
prejoin-audio = Audio
prejoin-audio-device = Device audio
prejoin-audio-none = Don't use audio
prejoin-audio-none-hint = You won't hear the others, and they won't hear you. You can turn audio on in the call.
prejoin-mic-on = Microphone on
prejoin-access-title = Use your camera and microphone?
prejoin-access-intro = See how you look and sound before you join. Your browser asks whether this page may use them; you can turn each off at any time.
prejoin-access-allow = Turn on
prejoin-access-skip = Continue without
prejoin-blocked-title = Camera or microphone blocked.
prejoin-blocked = Allow them for this site in your browser (the icon in the address bar), then try again.
prejoin-retry = Try again
effect-none = None
effect-blur-light = Light blur
effect-blur-strong = Strong blur
effect-group-photos = Photos
effect-meeting-room = Meeting room
effect-open-plan-office = Open-plan office
effect-home-office = Home office
effect-minimal-office = Minimal office
effect-living-room = Living room
effect-bright-room = Bright room
effect-library-shelves = Library shelves
effect-loft = Loft
effect-sofa-beige = Beige sofa
effect-white-panels = White panels
effect-lounge = Lounge
effect-grey-lounge = Grey lounge
effect-orange-wall = Orange wall
effect-library-aisle = Library aisle
effect-empty-room = Empty room
effect-lake-morning = Lake in the morning
effect-group-illustrations = Illustrations
effect-office = Office
effect-bookshelf = Bookshelf
effect-sunrise = Sunrise
effect-forest = Forest
effect-more = More backgrounds
effect-fewer = Fewer backgrounds
effect-upload = Upload image
effect-upload-too-large = This picture is larger than { $limit }.
effect-upload-unreadable = The picture could not be read.
effect-delete = Delete background { $name }

## Incoming calls
incoming-title = Incoming call
incoming-audio = { $name } is calling you
incoming-video = { $name } is video calling you
incoming-decline = Decline
incoming-accept-audio = Accept with audio
incoming-accept-video = Accept with video
incoming-shortcuts = Answer with { $accept }, decline with { $decline }.
incoming-shortcuts-video = Answer with { $accept }, answer with video with { $video }, decline with { $decline }.

## Settings: display, sidebar, language, privacy, devices, calls
calls-devices = Default devices
calls-devices-hint = Used when you join a call. You can still change them before joining.
calls-audio-system = Sound goes through { $system }.
calls-system-default = System default
calls-communications-device = Communications device
calls-device-not-connected = Chosen device (not connected)
calls-named-device-not-connected = { $device } (not connected)
calls-joining = When joining
calls-start-muted = Join with the microphone off
calls-start-camera-off = Join with the camera off
calls-audio = Audio
calls-noise = Noise suppression
calls-echo = Echo cancellation
calls-ptt = Push to talk
calls-ptt-hint = Hold a key to talk instead of an open microphone.
calls-direct = Connect directly in calls
calls-direct-hint = In a call between two people, send audio and video straight to the other side when possible: less delay. Calls stay end-to-end encrypted, but the other side sees your IP addresses. Off: your calls always go through the server.
calls-status-sounds = Call status sounds
calls-status-sounds-hint = A soft tone repeats while your connection is lost, and short tones tell when it is back or the call ended. Only you hear them.
calls-status-sounds-all = Mine and others' connections
calls-status-sounds-own-only = Only my connection
calls-status-sounds-off = Off
calls-presence-sounds = Join and leave sounds
calls-presence-sounds-hint = Short, quiet sounds when people come and go in calls and meetings. Your own other devices and the recorder or notetaker make none. Only you hear them.
calls-presence-answered = Call answered
calls-presence-answered-hint = When the person you call picks up.
calls-presence-joined = Someone joins
calls-presence-left = Someone leaves
calls-presence-lobby = Someone waits in the lobby
calls-presence-lobby-hint = In meetings you host.
calls-presence-volume = Volume
calls-presence-limit = Join and leave sounds in big calls
calls-presence-limit-hint = Bigger calls stay quiet.
calls-presence-limit-option = { $count ->
    [one] Up to { $count } person
   *[other] Up to { $count } people
  }
calls-ringback = Ringback tone
calls-ringback-hint = While the other side rings, you hear a soft tone on the call's speakers. It stops as soon as someone answers.
calls-ringback-volume = Ringback volume
calls-ringback-volume-25 = 25 %
calls-ringback-volume-50 = 50 %
calls-ringback-volume-75 = 75 %
calls-ringback-volume-100 = 100 %
calls-video = Video
calls-camera-quality = Highest camera quality sent
calls-camera-quality-hint = Your camera is sent at up to 1080p where it supports it. Pick less to use less data.
calls-camera-quality-auto = Auto (best)
calls-camera-quality-1080 = 1080p
calls-camera-quality-720 = 720p
calls-camera-quality-360 = 360p
calls-background = Default background
calls-background-hint = Applied on your device before your video is sent.

## First-run key setup
# ---- Meetings ----
call-connecting = Connecting…
call-getting-ready = Getting the call ready…
call-retry-join = Try again
call-reconnecting = Connection lost, reconnecting…
call-limited-network = Limited network, call quality may be lower
call-device-busy = Your computer is busy: video quality reduced
call-video-held-for-voice = Weak connection: your video is paused
call-video-yielded-for-voice = Weak connection: incoming video paused
call-capture-stalled = The others see only a still picture of your screen or camera. Stop it and start it again.
call-video-stalled = { $name }'s video is frozen
call-video-stalled-unnamed = A video is frozen
call-microphone-failed = Microphone not working. Reconnecting…
call-speakers-failed = Speakers not working. Reconnecting…
call-encryption-failed = Your device couldn't be added to the call's encryption, so you can't hear or be heard. Others in the call may not be able to verify this device.
call-encryption-retry = Try again
call-encryption-retry-in = { $count ->
    [one] You can try again in { $count } minute.
   *[other] You can try again in { $count } minutes.
  }
call-ended = Call ended
call-no-answer = No answer
call-declined = Declined
call-busy = Busy
control-deafen = Mute the call audio
control-undeafen = Unmute the call audio

## Activity, last seen and call history
calls-title = Calls
calls-filter = Filter calls
calls-all = All calls
calls-missed = Missed
calls-empty = Calls you make, take or miss show up here.
calls-empty-title = No calls yet
calls-space-empty = Calls in this space's channels show up here.
calls-direction-missed = Missed
calls-direction-incoming = Incoming
calls-direction-outgoing = Outgoing
calls-ongoing = Ongoing
calls-call-back = Call back
calls-join = Join

## Key names in keyboard shortcuts (the caps shown on a keyboard)
calls-unavailable = Calls aren't available here. Use your other TeamCraft tab or the TeamCraft app.

## Failed actions (an error toast) and the panic overlay
error-call-microphone-denied = The browser blocked the microphone. Allow it for this site (the icon in the address bar), then join again.
error-call-microphone-missing = No microphone was found. Connect one, then join again.
error-call-microphone-in-use = The microphone can't be opened. Close other apps that use it and try again.
error-call-microphone-unavailable = The microphone “{ $device }” can't be opened. Choose another one, or check it in the system's sound settings.
error-call-camera-denied = The browser blocked the camera. Allow it for this site (the icon in the address bar), then turn the camera on again.
error-call-camera-missing = No camera was found. Connect one, then turn the camera on again.
error-call-camera-in-use = Another app is using the camera. Close that app, or choose another camera.
error-call-camera-unsupported = This camera's picture format isn't supported, so your video stays off. Try another camera.
error-call-camera-not-connected = The iPhone camera didn't connect: it was declined on the iPhone, or the iPhone is locked or too far away. Allow it on the iPhone, or choose another camera.
error-call-camera-unavailable = The camera can't be opened. Choose another camera, or try again.
error-call-screen-unavailable = Your screen can't be shared from here.
error-call-screen-needs-wayland = Screen sharing needs a Wayland session. Your desktop runs on X11: sign out, choose the Wayland session on the sign-in screen and sign in again.
error-call-screen-denied = macOS doesn't let TeamCraft share your screen, even if TeamCraft is switched on there. In System Settings → Privacy & Security → Screen & System Audio Recording, select TeamCraft and remove it with −. Then quit and reopen TeamCraft and share again; allow it if macOS asks.
call-screen-settings-open = Open System Settings
error-call-screen-needs-click = Your browser didn't open the screen picker. Select Share screen again, then choose what to share.
error-call-camera-no-picture = Your camera turned on but sends no picture, so your video stays off. Check that no other app uses it, or choose another camera.
error-call-video-not-decodable-by-all = Some people in this call can't see your video: your browser can't send it in a format their app plays. To reach everyone, use another browser.
error-call-video-encoding-failed = Your browser can't send your video in a format this call uses, so your video is off; your sound goes on. Update the browser or use another one.
error-call-camera-stopped = Your camera stopped, so your video is off: it was disconnected, or the system or another app took it. Turn it on again, or choose another camera.
error-call-screen-no-picture = Your screen share started but sends no picture, so it was stopped. Try sharing again, or choose another screen or window.
error-call-camera-black = Your camera sends only black. Check that it isn't covered or closed with a privacy shutter, or choose another camera.
error-call-screen-black = Your screen share shows only black. If you just allowed screen recording, quit and reopen TeamCraft and share again. Protected videos also show black.
error-call-unsupported = This browser can't make calls. Use a current Chrome, Edge, Firefox or Safari, or the TeamCraft app.
error-call-device-limit = Your account is already in this call on as many devices as are allowed. Leave the call on one of them first, then join from this device.
error-call-server-unreachable = The call server can't be reached. The network may block calls (UDP); try another network or ask your admin.
error-call-background-required = Your organization requires a background behind your camera, which can't be added here. Backgrounds need a current Chrome, Edge, Firefox or Safari with graphics acceleration turned on, or the TeamCraft app.
error-call-effects-unavailable = The background effect couldn't start here, so your camera is on without it.
error-call-encryption-pending = This device can't join the call yet: it is still being let into the conversation's encryption. Keep TeamCraft open on another of your devices, or wait for a member to come online, then join again. For a meeting, its organizer may have to open it once first.
error-call-encryption-pending-guest = The host's app hasn't let this device into the call's encryption yet. Ask the host to keep TeamCraft open, then try again.
error-call-move-refused = The call wasn't moved: the meeting room doesn't match what was announced in the conversation. Stay in this call, or join the meeting room from the list if you trust it.
error-call-speakers-unavailable = The chosen speakers can't be used here. The test sound played on the default output.
error-call-speakers-missing = No speakers were found. Connect speakers or headphones and try again.
error-call-video-off-after-crashes = This window crashed several times in a row, so it shows no call video for now. The call goes on. Quit and reopen TeamCraft to get video back.
error-call-sound-blocked = The browser didn't let the page play sound. Click anywhere on the page, then try again.
error-call-server-lost = The call server can't be reached anymore, so the call ended. Try again in a moment.
error-call-connection-lost = The connection broke and the call couldn't be resumed. Check your connection, then call again.
error-call-encryption-failed = The call's encryption couldn't be set up with everyone in it, so you left the call. Join again. If it keeps happening, tell the host.

## Settings: sections, search and rows (#327)
calls-noise-hint = Filters typing, fans and other background noise.
calls-echo-hint = Stops others from hearing themselves through your speakers.

# Files view and setup checklist (issue #301)
calls-loading = Loading calls

## Notetaker (e2ee.md §8.2)
call-notetaker-add = Add notetaker
call-notetaker-refused-guest = Add notetaker: guests can't add the notetaker to a call.
call-notetaker-refused-admins = Add notetaker: only workspace admins can add the notetaker to a call.
call-notetaker-remove = Remove notetaker
call-notetaker-room-title = Call with notetaker
call-notetaker-joining = The notetaker is being added. While it is in the call, the audio is sent to OpenRouter for the transcript.
call-notetaker-banner = The notetaker is making a transcript of this call. For this, what is said is sent to OpenRouter ({ $model }), so it is not end-to-end encrypted. The summary and the transcript will be posted in the chat afterwards.
call-notetaker-badge = Notetaker in the call – audio goes to OpenRouter
call-notetaker-badge-detail = While the notetaker is in the call, everything said reaches it and is sent on to OpenRouter and the model's provider for the transcript. It doesn't use video or shared screens.
prejoin-notetaker = The notetaker is in this call: what you say is sent to OpenRouter for a transcript.
prejoin-call-moved = The call moved into “{ $room }”, which is running now.
calls-mute-shortcut = Mute shortcut
calls-mute-shortcut-hint = A key combination that mutes and unmutes your microphone during a call, in any app.
calls-mute-shortcut-key = Shortcut
calls-mute-shortcut-press = Press the keys…
calls-mute-shortcut-taken = Another app already uses this shortcut. Pick a different one.
calls-mute-shortcut-invalid = This is not a shortcut the system understands.
calls-mute-shortcut-unavailable = This desktop doesn't let apps listen for keys in the background, so the shortcut isn't available here.
# The small call window of the desktop app (#2077).
calls-small-window = Small call window
calls-small-window-hint = A small window above all others with mute and hang up, while you're in a call.
calls-small-window-always = Always during a call
calls-small-window-when-away = When TeamCraft is in the background
calls-small-window-never = Never
call-mini-back = Back to the call
call-mini-reconnecting = Reconnecting…
call-mini-label = Call controls

## A call in the timeline (docs/notifications.md, "Calls in the timeline").
call-tile-call = Call
call-tile-huddle = Huddle
call-tile-missed = Missed call
call-tile-ongoing = Ongoing
call-tile-ended = Ended
call-tile-join = Join

# Call recording (#216, e2ee.md §8.3)
call-recording-start = Record
call-recording-stop = Stop recording
call-recording-bot-only = Your organization records calls with its recorder only.
call-recording-own = Recording { $time }
call-recording-by = Recorded by { $names }
call-recording-own-and-by = Recorded by you and { $names }
call-recording-detail = Everybody in the call sees this while the call is being recorded. A recording stays on the recording device until it is posted, encrypted, into the call's conversation.
call-recording-someone = Someone
call-recording-banner-running = This call is being recorded by { $names }.
call-recording-banner-started = { $names } started recording this call.
call-recording-banner-choice = If you don't want to be recorded, leave the call.
call-recording-not-allowed = Your organization's policy doesn't allow this recording.
call-recording-continue = Continue
call-recording-take-title = Call recording
call-recording-take-meta = { $time } · { $size }
call-recording-take-meta-video = Video · { $time } · { $size }
call-recording-take-limit = The recording stopped at the longest length your organization allows.
call-recording-take-hint = Post it to share it, encrypted, with the call's conversation. Until then it is only on this computer.
call-recording-take-memory-limit = The recording stopped at the longest length this browser can keep: it can't store recordings on disk here, so it keeps them in memory.
call-recording-take-hint-browser = Post it to share it, encrypted, with the call's conversation. Until then it is only in this browser tab: closing or reloading the tab, or signing out, deletes it.
call-recording-post = Post to conversation
call-recording-posting = Posting…
call-recording-posted = Recording posted to the conversation
call-recording-delete = Delete
call-recording-delete-confirm = Delete this recording? It can't be restored.
call-recording-save = Save as file…
call-recording-saving = Saving…
call-recording-save-warning = The file is saved unencrypted: anybody who can open it, or who reads the disk or a backup of it, can listen to the call. Keep it somewhere safe and delete it when you no longer need it.
call-recording-save-confirm = Save unencrypted
call-recording-saved = Recording saved as a file
call-recording-take-unfinished-title = A recording from { $time } was not finished
call-recording-take-left-title = A recording from { $time } is waiting
call-recording-take-unfinished = The app was closed while recording. The recording is kept up to shortly before that; the last seconds may be missing.
tile-recording = recording
call-recording-left = { $name } (left the call, may still be listening)
call-recording-unconfirmed = The server hasn't confirmed that the others are told about your recording. They may not see it.

# Consent to a recording (#2115)
call-recording-asking-by = { $names } asks to record
call-recording-waiting = Asking for consent: { $answered } of { $total } answered
call-recording-waiting-for = Waiting for { $names }
call-recording-start-now = Start now
call-recording-start-now-hint = Start recording without those who haven't answered. Their voices stay out of the recording until they allow it.
call-recording-left-out = Not recording { $names }
call-recording-consent-ask = { $name } wants to record this call.
call-recording-consent-ask-running = { $name } is recording this call.
call-recording-consent-explain = Your voice is only recorded if you allow it. You can change your answer at any time.
call-recording-consent-allow = Allow
call-recording-consent-decline = Don't allow
call-recording-consent-allowed = Your voice is in { $name }'s recording.
call-recording-consent-declined = Your voice is not in { $name }'s recording.
call-recording-consent-withdraw = Leave me out
call-recording-tile-label = Not recorded
tile-not-recorded = not recorded

## Call announcements (#2281): said once by the call's live region
call-announce-joined = { $names } joined the call
call-announce-joined-many = { $count } people joined the call
call-announce-left = { $names } left the call
call-announce-left-many = { $count } people left the call
call-announce-waiting = { $names } is waiting in the lobby
call-announce-waiting-many = { $count } people are waiting in the lobby
call-announce-mic-on = Microphone on
call-announce-mic-off = Microphone muted
call-announce-recording-by = { $names } started recording
call-announce-recording-by-many = { $count } people started recording
call-announce-recording-own = You started recording
call-announce-recording-stopped = Recording stopped
call-announce-hand-raised = { $count ->
    [one] { $names } raised their hand
   *[other] { $names } raised their hands
}
call-announce-hand-raised-many = { $count } people raised their hands
call-announce-reacted = { $count ->
    [one] Reaction: { $names }
   *[other] Reactions: { $names }
}
call-announce-reacted-many = { $count } reactions
# The row of participant tiles; focusable so a keyboard can scroll it (#2287).
call-filmstrip = Participants

## Live captions (#215): recognized on this device only.
call-captions = Captions
call-captions-label = Live captions
call-captions-only-here = Captions · only on this device
call-captions-language = Captions language
call-captions-language-auto = Detect language
call-captions-language-en = English
call-captions-language-de = German
call-captions-language-fr = French
call-captions-language-es = Spanish
call-captions-language-it = Italian
call-captions-language-nl = Dutch
call-captions-language-pl = Polish
call-captions-language-pt = Portuguese
call-captions-someone = Someone
call-captions-starting = Starting captions…
call-captions-listening = Captions appear here when someone speaks.
call-captions-downloading = Downloading the speech model… { $percent } %
call-captions-ask-title = Turn on captions?
call-captions-ask-text = Captions need a speech model ({ $size }), downloaded once. The call's audio is turned into text on this computer: neither the audio nor the text leaves it, and nobody else in the call is told.
call-captions-ask-cancel = Not now
call-captions-ask-download = Download and turn on
error-call-captions-overloaded = Captions turned off: this computer is too busy to keep up with the speech. The call goes on.
error-call-caption-model-unavailable = Captions couldn't start: the speech model couldn't be downloaded or loaded. Try again later.
error-call-captions-unsupported = This computer's processor can't run captions.
