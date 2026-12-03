# Calls and meetings

## Calls

Start an audio or video call from a direct message, a group message or a channel.

- **1:1 and group calls:** DMs and group DMs ring for up to 30 seconds (default) or until somebody
  else joins. Others see an **incoming call** card and can accept or decline. A call nobody picks up
  leaves a **missed call** entry in the conversation.
- **Huddles:** a call in a channel that people join and leave freely. A huddle bar shows who is in
  it; while you are in another view a pill in the sidebar brings you back.
- **Pre-join screen:** choose camera, microphone and speaker, watch the microphone meter, test the
  speaker, pick a background effect and mirror your self-view.
- **In the call:** mute, deafen, camera (up to 720p with several quality layers), screen share,
  raise hand, **push-to-talk**; layouts *gallery*, *active speaker* and *shared screen*.
- **Backgrounds:** blur (light or strong), four built-in scenes and, with the latest desktop,
  **your own pictures**. Own pictures are scaled and stripped of metadata on your device, encrypted,
  and synced to your other devices; nobody else can read them.

Calls are end-to-end encrypted; the media server only forwards packets. Video is H.264, using your
graphics hardware where the system offers it.

### Status

| Part                                              | Status                                               |
|---------------------------------------------------|------------------------------------------------------|
| Desktop calls, camera, screen share, push-to-talk | Works; needs the admin to run the media server (SFU) |
| Android calls (system call UI, Android Auto)      | Works; screen share on Android 8 and later           |
| Browser calls, camera, screen share               | Works in current Chrome, Edge, Firefox and Safari (26.4 or later, also on iPhone and iPad) |
| Background blur and scenes                        | Works on desktop and in the browser (also before joining) |
| iOS calls                                         | In preparation                                       |
| Reactions in calls, recording, live captions      | Coming soon                                          |

### Calls in the browser

The web app calls like the desktop app: audio and video, 1:1 and group calls, huddles and screen
sharing, end-to-end encrypted the same way. The browser asks for the microphone when you join and for
the camera only when you turn it on, so the phone button never asks for the camera. If you blocked
either, the app says so: allow it with the icon in the address bar and try again.

- **One tab:** calls run in the tab where TeamCraft opened first. A second tab of the same browser
  says so instead of calling.
- **Ringing:** an incoming call rings in that tab and shows a notification. Browsers play sound only
  after you clicked or typed in the tab once since it loaded.
- **Background effects:** blur, the photo and drawn scenes and your own and your organization's
  pictures, picked before joining (the self-view shows it) or in the call. The first effect of a
  session downloads the person detection (about 2 MB) once, and a photo scene its picture (at most
  0.4 MB) when you pick it. Without an effect, nothing is downloaded.
- **Not in the browser yet:** sharing your computer's sound with the screen.
- **Older browsers** without WebTransport can't call; the call buttons explain this.
- **Networks that block UDP** (some companies, hotels and guest networks): the call still connects,
  over a slower path, if your administrator has set it up. It says "Limited network, call quality may
  be lower".
### Sharing your screen

| Platform          | How                                                       | Sound                                                                         |
|-------------------|-----------------------------------------------------------|-------------------------------------------------------------------------------|
| Windows and Linux | **Share screen** in the call, pick a screen or window     | Optional: the computer's sound, without the call itself                       |
| macOS             | **Share screen**, pick in the system's picker             | Optional: the sound of what you picked                                        |
| Browser           | **Share screen**, the browser asks what                   | Not yet                                                                       |
| Android           | **More options** → **Share screen**, then the system asks | Other apps' sound goes along on Android 10 and later, where the app allows it |
| iOS               | Not yet                                                   | –                                                                             |

On Android, a bar above the call's controls says "You're sharing your screen" with **Stop sharing**;
the system's own indicator stops it too. Android 14 and later asks again for every share and can
share a single app instead of the whole screen. Turning the phone turns the share with it. The
share stops when the call ends. Apps that protect their screen (banking apps, TeamCraft itself with
"Secure screen" on) show black to the others.

If calls fail to start with *service unavailable*, the admin has not configured the call service
([Admin: calls and SFU](../admin/calls-sfu.md)).

## Meetings

Open **Meetings** in the sidebar.

- **Start now** (or `/meet`) creates an instant meeting and a link to share.
- **Schedule** asks for title, time and length, description, members to invite, external invitees
  by e-mail, recurrence and whether guests wait in a **lobby**. Invitees get a calendar e-mail
  (when the admin configured mail) and members see the meeting in the list.
- **RSVP:** invited members answer in the app, e-mail invitees answer by replying to the invitation.
- **Send from your own mail:** tick "I send the invitations from my own mail program" when you
  schedule, then use **Send by e-mail…** on the meeting: your mail program opens with the
  invitation (the `.ics` file and the meeting's link), so replies land in your mailbox. TeamCraft
  then mails those people nothing; send changes and a cancellation the same way.
  The organizer sees a summary: accepted, maybe, declined, waiting.
- **Join** opens the meeting's own chat and the pre-join screen. The chat is encrypted like any other.
- **Hosts** (organizer, chat admins) see the **lobby**: people waiting, with *Let in* and *Turn away*,
  and **Host controls**: *Mute everyone*, *Lock meeting* (nobody new gets in), *Remove* a person and
  *End for everyone*.
- **Invite a guest:** a host creates a personal one-time link for a person without an account.
- While a meeting is on your calendar you show as **In a meeting** if your admin connected the calendar.

Meeting title, time, description and the invitee list are *not* end-to-end encrypted: they live in
the calendar and the invitation e-mails too.

Not available yet: editing a scheduled meeting and handling single occurrences of a recurring
meeting. Guests who join in the browser can wait in the lobby and get admitted, but audio and video
in the browser are coming soon. See [Guests](guests.md).
