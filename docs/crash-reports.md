# Crash reports

Issue #1508. Crashes and errors reach the team without anybody pressing "Report a problem"
([bug-reports.md](bug-reports.md)): panics, uncaught exceptions, JVM and NDK crashes, ANRs, and a
sample of handled errors, with a stack trace, the app version and the platform. Self-hosted only:
no Firebase, no SaaS. The instance's operator decides where reports go, and nothing is sent until an
admin sets that up.

This note states the format, what a report contains and what it never contains, how it is scrubbed,
how sending stays out of the app's way, and how stack traces become readable (symbols).

## Format and backend

- **Wire format: the Sentry envelope protocol** (`POST /api/<project>/envelope/`). It is the
  de-facto open standard; several self-hosted backends accept it, so the backend is replaceable
  (vendor-neutral rule). The app only knows a **DSN** (`https://<public key>@<host>/<project>`), from its server.
- **Default backend: GlitchTip** (decided 2026-11-08): Postgres + Valkey, errors plus uptime checks.
  It has a built-in MCP server and a Sentry-style API, so the developers' tools can read and triage
  issues directly. Bugsink (smaller, errors only) and Sentry self-hosted (heavy) take the same DSN.
- **Who runs it:** by default the publisher of the apps (like Crashlytics for a store app): its DSN
  is built into the server, and every instance's apps report there unless the instance's admin
  sends them to an own backend or turns them off (Settings, below).
- **Deployment:** an optional service of [teamcraft-deploy](https://github.com/Zeitgleich/teamcraft-deploy)
  (`glitchtip_enabled`, also on a host of its own). Create an organization and a project in
  GlitchTip; the project's DSN (Settings → Client Keys) goes into the build variable (publisher)
  or into Administration → Crash reports (own backend).

### Who builds the reports

| Platform          | Builds and sends                                                    | Why                                                   |
|-------------------|---------------------------------------------------------------------|-------------------------------------------------------|
| Desktop, server   | `teamcraft_client_api::crash_reporting` (Rust panics)               | One scrubber for every Rust process; no SDK defaults  |
| Web (wasm + page) | The same module, from the wasm panic hook and `window.onerror`       | No browser SDK: no JS bundle, no download size        |
| Android           | sentry-android (JVM, NDK, ANR) + the core module for Rust panics    | NDK and ANR capture need the platform SDK             |
| iOS               | sentry-cocoa (crashes, app hangs, MetricKit)                        | Same reason                                           |

The Rust `sentry` crate was not taken: its defaults collect what this note forbids (host name,
loaded modules, environment variables, `SENTRY_*` overrides) and it has no browser transport, so the
web would still need its own path. The envelope is three JSON lines; building it in the shared
module keeps one code path, one scrubber and one set of tests for desktop, server and web, and adds
no dependency (`serde_json` and `url` are already there). A browser SDK (`@sentry/browser`, tens of
KB gzipped) would also break the web download budget (robustness.md) for no gain.

## What a report contains

| Field                | Content                                                                             |
|----------------------|-------------------------------------------------------------------------------------|
| Event ID             | 16 random bytes                                                                     |
| Time                 | When it happened (device clock; only for display, never for ordering)               |
| Level                | `fatal` (crash), `error` or `warning` (handled, sampled)                            |
| Error                | Type (`panic`, `TypeError`, …) and the **scrubbed** message, at most 512 characters  |
| Stack trace          | Function names, source files inside their crate (`teamcraft-core/src/runner.rs`),   |
|                      | line and column, whether the frame is TeamCraft's own; at most 100 frames           |
| Breadcrumbs          | The last 50 lines of the redacted debug log ring (bug-reports.md, "The debug log")  |
| Release, environment | `teamcraft@<version>` and the admin's environment name (`production`)                |
| Platform             | desktop, web, android, ios or server; OS name and version                          |
| Installation ID      | A random ID per installation, so a crash's reach can be counted (below)             |

The platform SDKs add what they need for their crashes: device model and OS version, ANR and app
hang thread dumps, NDK registers and the loaded libraries' debug IDs, MetricKit diagnostics on iOS,
and the core's log lines as breadcrumbs, scrubbed (below).

## What is never sent

- Message content, drafts, file names, conversation or channel names, people's names, e-mail
  addresses, keys, tokens, passwords, push payloads, URLs with their query or fragment.
- A user ID, account, workspace name, device name, host name, IP address (the backend sees the
  sender's address as any web server does; GlitchTip doesn't store it unless configured to).
- Screenshots, view hierarchy, session replay, network bodies, UI text, environment variables.

The report type has **no field** for any of these (no `user` beyond the installation ID, no
`server_name`, `request`, `extra` or free-form context), so a caller can't add them by accident.

## Scrubbing

Every report passes `crash_reporting::scrub` before it is queued, on top of security.md (nothing
logs content) and the debug log's own redaction:

- **Quoted text goes whole:** `"…"` becomes `"[redacted]"`. That is where a `Debug` struct or a
  `{:?}` puts its values (`Person { name: "…" }`), whatever they look like. Two shapes that are
  plainly code stay, as a panic of `Location` or `expect_context` quotes them (TEAMCRAFT-3S): a
  relative path to a Rust source file of a source tree (`"crates/teamcraft-ui/src/state.rs"`:
  under `crates/` or `src/`, or with a `src/` directory; only path characters, no `..`; a bare
  `"budget.rs"` or `"notes/plan.rs"` may be the user's and goes) and a Rust type path (`"teamcraft_ui::state::AppState"`, identifiers joined
  by `::` with generic arguments of the same shape, no spaces). Absolute paths, names, URLs and
  everything else quoted still go. The mobile ports (`CrashScrubber` on Android and iOS) still
  blank every quoted value.
- **Then the debug log's redaction by shape** (bug-reports.md, "Redaction"): URLs keep scheme,
  host and path, query and fragment go; bearer tokens, JWTs, secret `key=value` pairs and long hex
  or base64 runs go; e-mail addresses and paths become `[email]` and `[path]`.
- **Source paths lose the build machine:** a frame keeps the path inside its crate, Cargo package
  or the standard library (`/home/<user>/…/crates/x/src/a.rs` becomes `x/src/a.rs`), anything else
  only its file name; a script URL only its path. An error the browser raises itself
  (`window.onerror` without a stack or a line, such as "ResizeObserver loop completed with
  undelivered notifications") has no frame: its "file" is the page's address (`dm/<id>`), which
  split one error into an issue per conversation. That one error is harmless (the notification
  comes in the next frame) and isn't reported at all: the page counts it
  (`crash_reporting::BrowserNoiseCount`, #1760).
- **Lengths are cut:** message 512, type 128, function 256 and breadcrumb 512 characters; 100
  frames (the innermost), 50 breadcrumbs (the newest).
- Breadcrumbs run through the same steps again, though the ring redacted them already.

A test builds a report from a session full of secrets (message text, a person's name, a file name,
a JWT, a password, key material, an e-mail address, a home directory, presigned and share URLs) and
asserts that the envelope contains none of them (`scrub.rs`,
`a_report_from_a_session_with_secrets_contains_none_of_them`).

**Residual risk:** a panic message built with `format!` from a bare, unquoted value
(`panic!("no member {name}")`) can't be told from the developer's words. Such messages are a bug
under security.md already (no content in logs or errors); reviews look for them.

### The Android SDK

sentry-android (`sentry-android-core` and `sentry-android-ndk`, flavor `full` only; the `libre`
build carries no SDK and shows no switch) captures JVM crashes, ANRs and NDK crashes. Auto-init is
off in the manifest and its start-up providers are removed; `crash/CrashReports.kt` starts it with
`SentryAndroid.init` only while the signed-in server's `crash_reports` is set and the user didn't
opt out (or the instance makes reports mandatory), and closes it when that ends.

- **Where the setting comes from:** after every sign-in and on every return to the foreground (at
  most once a minute), the app fetches `GET /api/v1/server-info` of its server and hands it to the
  FFI's `crash_reports_config`, which checks it with `CrashReportingConfig::from_info` (an
  unusable DSN or environment means off). Offline, or an answer that isn't a `200`, keeps the last
  known setting. The setting is cached in app-private preferences (never backed up), so a crash
  early in the next start is reported; changing the server forgets it.
- **Options:** release `teamcraft@<version>`, the instance's environment, no personal data
  (`dataCollection`: no user info, cookies, headers, query parameters, bodies or file paths), no
  screenshot, view hierarchy, threads, session replay, profiling or sessions, tracing only at the
  trace rate ("Performance data"), and no
  automatic breadcrumbs (activity, app and system events, network, user interaction, app
  components); `beforeBreadcrumb` drops whatever else would add one. NDK and ANR capture are on.
- **`beforeSend`** (`SentryEventScrub`): handled errors are sampled with the instance's rate
  (crashes and ANRs always go; the SDK's own `sampleRate` is unset because it would sample crashes
  too); `request`, `server_name`, `extra` and `logger` go; `user` is only the installation ID
  (also set on the scope, which the NDK side syncs); exception values and the message pass
  `CrashScrubber`, a port of the rules above (quoted text, then the debug log's redaction by
  shape); the breadcrumbs are the last 50 lines of the core's redacted ring (`recent_log_lines`),
  scrubbed again. A JVM test builds an event from a session full of secrets and asserts that the
  serialized event contains none of them (`SentryEventScrubTest`).
- **Symbols:** with `-Pteamcraft.proguardUuid=<uuid>` the `fullRelease` variant gets a generated
  asset `sentry-debug-meta.properties` (`io.sentry.ProguardUuids=<uuid>`); without it nothing is
  generated. See "Symbols" for the upload.

### iOS

sentry-cocoa (Swift Package Manager, product `Sentry`, the app target only; the notification and
share extensions report nothing) is wired the same way: `TeamCraft/Model/CrashReports.swift` starts
it with `SentrySDK.start` from the app delegate (the last known setting) and after every sign-in
and return to the foreground (`server-info` through the same FFI check), and closes it when
reports go off. Options: `sendDefaultPii`, `attachScreenshot`, `attachViewHierarchy`,
`enableAutoBreadcrumbTracking`, `enableNetworkBreadcrumbs`, `enableCaptureFailedRequests`,
and `enableAutoSessionTracking` off; tracing (app start, screen loads, frames) only at the trace
rate, without network, file or Core Data spans ("Performance data"); no profiling or replay;
`enableAppHangTracking`, `swiftAsyncStacktraces` (a hang in an async function shows the functions
that awaited, not only the runtime's frames) and `enableMetricKit` on. sentry-cocoa's MetricKit
integration sends CPU, disk-write and hang diagnostics but no `MXCrashDiagnostic`, so kills by the
system that no in-process handler sees (SIGKILL: 0xdead10cc, the watchdog's 0x8badf00d) are
forwarded by `SystemKillReports.swift` once MetricKit delivers them on a later launch (#2179): a
fatal event with the termination reason's namespace and code parsed out, never its free text,
through the same `beforeSend`. The message list counts frames itself (`FrameWatch`, a display link
that runs only while `feed.scroll_back` or `feed.jump_bottom` is measured): numbers only, no
content and no IDs. `beforeSend`
(`CrashEventScrub`) and `CrashScrubber.swift` do what the Android side does, with the same test
cases (`CrashScrubberTests`). The settings and the notice are the same as on Android.

#### Launch steps

A hang or a watchdog kill during the start is reported at the *next* start, when this run's log
says nothing about it. So the app notes where a start stands as breadcrumbs of category `launch`
(`LaunchSteps.swift`): fixed step names only (`bootstrap`, `store_opening`, `store_open`,
`store_open_failed`, `account_state`, `sync_lock_waiting`, `sync_lock_taken`, `sync_started`,
`ready`), never anything about the account, its content or the server. `beforeBreadcrumb` lets
only these through; sentry-cocoa stores them with a fatal report on the device. `beforeSend` keeps
them, and adds the core's log lines only to a report of the running process: a report whose
timestamp is before the SDK started (a crash or fatal hang of the run before) gets no log lines
of this run. The same names are in the system log (category `Launch`).

## Installation ID

A random 128-bit ID, made on first use and stored on the device. It is the report's `user.id`, so
the backend counts "installations affected" and crash-free rates; it is never derived from the
account, the device or the instance, and it is rotated when the user turns reports off and on again.

## Settings

- **Where reports go (admin):** Administration → Crash reports → "Crash reports go to":
  - **The publisher's service** (default): the backend of whoever built the apps and the server,
    like the push gateway. The release workflow builds its DSN into the server image (repository
    variable `TEAMCRAFT_CRASH_REPORTS_DSN`); the console names its host. A build without one (a
    fork, a build from source) sends nothing in this mode.
  - **An own backend:** the instance's own DSN (GlitchTip or any Sentry-protocol backend).
  - **Nowhere:** crash reports are off.

  Plus the sample rate for handled errors (crashes are always sent), the problem reports per call
  ("Call problems") and the environment name.
  Stored as an instance setting in the database (`settings.crash_reports`) and served to the apps
  in `GET /api/v1/server-info` (`crash_reports`, absent while nothing is sent), so store apps work
  for every instance without a rebuild. Nothing to send: nothing is captured, and queued reports
  are dropped.
- **Mandatory or optional (admin):** "People may turn crash reports off" (on by default). Off:
  reports are mandatory on this instance; the privacy switch stays on, disabled, and says that the
  organization requires them. The operator then needs a legal basis of its own (for example
  legitimate interest under GDPR art. 6(1)(f)) and tells people in its privacy policy; reports
  carry no personal content either way (above).
- **Notice (admin):** "Tell people on the first start" (on by default). On: the first start after
  the admin enabled reports shows a short notice once. Off for an operator who informs people
  another way (privacy policy, onboarding). Four texts, by who receives the reports and whether
  people may opt out: the server says the recipient in `crash_reports.recipient` (`publisher` for
  the publisher's service, `organization` for an own backend; absent from an older server or a
  value a client doesn't know: `organization`, the conservative reading). The notice names "the
  app developer" or "your organization"; where opting out is allowed it says so and offers a
  button to the settings, otherwise it only says that the reports hold no personal information and
  never chat content. The settings hint names the same recipient. The notice closes by itself after
  30 seconds (`NOTICE_TIMEOUT`, one value for all apps) and then counts as seen. It pauses while
  held (web toast: pointer or focus), Android uses the system's "time to take action", and iOS
  keeps it until dismissed while VoiceOver runs (WCAG 2.2.1); the Settings page keeps the switch.
- **User:** Settings → Privacy → "Send crash reports" (on by default when the admin enabled them,
  unless the instance makes them mandatory), with a link to this page. Turning it off drops the
  queued reports at once and rotates the installation ID when turned on again.

## Sending and robustness

- **Queued first.** A report is built and queued at once (a panic hook can't wait for the
  network); the shell stores the queue (desktop: a file next to the store, written in the hook;
  mobile and web: the local store) and sends it later.
- **Through the app's own server.** The Rust apps post envelopes to
  `POST /api/v1/crash-reports` of their TeamCraft server, which forwards them to the DSN in the
  instance settings (8 s timeout, public https addresses only, at most 256 KiB, the public rate
  limit). The web client's content security policy allows only its own origin, the desktop page
  only the shell; the backend sees the server's address instead of every user's; and the apps need
  no second origin through proxies and captive portals. The server learns nothing new: reports are
  scrubbed on the device. Off: `404 crash_reports_off`, and the app drops its queue. The backend's
  `429` comes back as `429` with its `Retry-After`; a backend that is down or fails is a `503` with
  `Retry-After`; a backend's refusal is a `400` and the report is dropped. sentry-android and
  sentry-cocoa send their reports to the DSN directly (no CSP there), with their own offline cache.
- **Bounded.** At most 20 reports and 512 KiB; the oldest drop out. A report older than 7 days or
  failed 8 times is dropped.
- **A dead backend never slows the app.** Sends run in the background with a 10 s timeout
  (`SEND_TIMEOUT`). A flush stops at the first failure, so an unreachable backend gets one request
  per flush, never a storm. Failed reports back off from 30 s, doubling, up to 6 h. A `429` (or
  `503` with `Retry-After`) pauses all sends for the time the backend asks. Other `4xx` drop the
  report.
- **No idle traffic.** There are no timers: the shells flush on start, after a capture and when the
  connection comes back. An app that doesn't crash sends nothing.
- **Sampling.** Fatal reports are always sent; handled errors are sent with the admin's sample rate.

### Lost sign-ins

A sign-in that the user didn't end and that the app loses is reported as a handled warning of type
`LostSignIn` (desktop and web page, `auth::report_lost_sign_in`), so "I have to sign in all the
time" shows up without a bug report. The message is one of a few fixed texts naming the path: the
provider refused the stored or refresh token (`invalid_grant`), the web page was signed in before
and has no saved sign-in any more, its saved sign-in can't be read (IndexedDB failed after
retries), or the DPoP key of the sign-in is gone. For the web page's missing sign-in the text says
which (#2592, e2ee.md §9.1): never saved (the last write failed), not saved because the page ended
right after the sign-in, removed by the app, saved and gone (cleared or evicted by the browser),
sealed under a key that can't be read now, not openable, another account's, or lost before 1.0.50,
which first kept track (no mark at all). The web page reports a missing sign-in once, not on every
start until the user signs in again: the hint that this browser was signed in outlives the loss. The
breadcrumbs name what the vault held (`vault_state`), what happened to it last (`mark_state`) and
whether the browser keeps the site's storage persistently.
The breadcrumbs (the redacted debug log) show what led there. At most three per page life, sampled
like other handled errors; it is queued before the page goes to the identity provider and sent on
the next start.

A web sign-in that can't be saved for the next page load is reported once per page load as
`SignInNotSaved` (the session goes on in memory; the IndexedDB failure has its own report).

### Waits on the UI thread

A blocking call of the mobile apps that runs on the main thread (#2184; the token bridge, the
process lock, the HTTP bridge of the sign-in) fails at once in debug builds and, in release builds,
is reported once per call site and process as a warning `ui-thread-wait: <call site>`, fingerprinted
by the call site, with the call site as tag `call_site`. The call site is a fixed function name;
nothing of what the call worked on goes along (`UiThreadGuard` on iOS and Android).

### Storage failures

Every IndexedDB failure of the page (`teamcraft_core::store::IdbFailureHook`) is a handled warning
of type `IndexedDbError` with the operation and the `DOMException` name (`request: UnknownError`),
never the exception's message, which may name a database or a key. `VersionError` (a newer app
upgraded the database) and `ConstraintError` (a key another page stored first) are expected and
not reported. At most five per page life; the service worker reports none.

### Call failures

A call action other than the join that fails on the web page (a camera or a screen share that
couldn't start for a reason that isn't the user's) is a handled warning of type `CallFailed`,
besides the toast that says why: its message is the failure's wire text, with runs of six or more
digits (device, call and user IDs) as `[id]`, so one cause is one issue. Only failures the user
can't fix are sent: the call's own (a browser API that failed) and a browser that lacks what calls
need; a refused or missing microphone or camera is not. At most five per page life. A join that
fails and a call that ends with an error are call problems (below), with the call's state. The
call module is a wasm instance of its own with its own log ring: every report of the page carries
both logs as breadcrumbs, merged by time, so a script error of the call module or a failed call
shows what the call did before (GlitchTip TEAMCRAFT-23, the guest of 2026-11-11 whose join ended
silently twelve times).

### Call problems

Issue #1762. What goes wrong in a call, with the call's state when it happened, so a report from
the field can be read without asking for logs. Web and desktop; the mobile apps don't report them
yet.

**How.** The media drivers keep a `CallTelemetry` per call (`teamcraft_media::call_telemetry`):
it hears the engine's events (joins, rekeys, reconnects, the transport, the SFU's refusals; never
audio or video frames), samples the video stats every 3 s while in a call (the report "stats for
nerds" shows, `VideoStatsReport`) and sees the call's end. Problems become `CallReport`s
(`crash_reporting::call`), which ride to the page with the call snapshot (`call_reports`, at most
16 waiting; they leave the call state once the page has them, so later snapshots don't carry them);
the page lets each through its `CallReportGate` once and captures it like any handled error:
sampled with the instance's rate, scrubbed, queued. Nothing runs on the media path: no per-frame or
per-packet work, one stats read every 3 s during a call, nothing outside one.

| Type                    | Level   | When                                                                                                                                 | Fingerprint after `call`, kind |
|-------------------------|---------|--------------------------------------------------------------------------------------------------------------------------------------|--------------------------------|
| `CallEncryptionFailed`  | error   | DAVE couldn't take this device in: the SFU refused it, or nothing secured it in time                                                 | `refused` or `setup_timeout`   |
| `CallMemberRefused`     | error   | Another member's key binding didn't verify: it was kept out of the group (#1763)                                                     | –                              |
| `CallResumeFailed`      | either  | The DAVE group held across a reconnect wasn't resumed (warning) or held a member off the roster (error), #1763                       | the cause                      |
| `CallUnverifiedMember`  | error   | A member's key didn't check out, a retired key came back, or the roster or authenticator was missing                                 | the cause                      |
| `VideoEncodingFailed`   | error   | An own track's encoder gave up (#1766): codec, encoder (WebCodecs, hardware, software), lines and top layer last sent                | kind, codec, encoder           |
| `CallReconnectChurn`    | warning | More than 3 reconnects within 5 minutes                                                                                              | –                              |
| `CallVideoFreeze`       | warning | A subscribed track showed no new picture for 6 s (not while reconnecting); whether its packets still arrived                         | kind, `arriving` or `silent`   |
| `CallFailed`            | error   | The join failed, or the call ended with an error, by the error's variant (`connection_lost`, `browser_webtransport_connect`, `dave`) | the code, `join` or `in_call`  |
| `CallTransportFallback` | warning | The call runs on the WebSocket fallback                                                                                              | –                              |
| `CallSfuRejected`       | warning | The SFU refused a request, by its `error_code`                                                                                       | the code                       |
| `CallJoinStalled`       | either  | A join without secured media: no `joined` within 15 s, or 15 s with others in the call (warning); left unsecured after 5 s (error)   | the stage, `waiting` or `left` |
| `CallProtocolError`     | error   | `CallEngineError::Protocol` (and a sequence gap): the violation's name from the code                                                 | the name                       |
| `PoorCall`              | warning | At the end of a call of 30 s or more: 15 s frozen, 3 reconnects or 10 lossy samples (5 % or more downlink loss)                      | –                              |
| `CaptureStalled`        | error   | An own capture got buffers it couldn't use (5 or more in 5 s, more than pictures): counts by outcome over the window (#1805)          | kind, the most frequent reason |
| `CallAudioCodecRebuilt` | warning | WebCodecs closed an audio encoder or decoder after an error; the call built it anew and went on (#2460), once per call                | `encoder` or `decoder`         |

A stalled join (#2419) is judged by the telemetry from the engine's steps into the call's
encryption (`CallEngineEvent::JoinStep`): `sfu_join` (no `joined`), `external_sender`,
`key_binding` (the browser's binding is still being signed), `welcome` (key package sent, nobody
committed it), `roster` (a DAVE change waits for the call's devices), `founder_commit`,
`transition` (welcome processed, the key switch didn't come) or `encryption_failed`. The wait
counts from when others were in the call: alone, nobody can take the device in. One report per
call, and none once the media was secured; the trail has each step with its time. A user who
leaves an unsecured join after 5 s or more is reported as `left`: before, the only report of
such a join was `CallEncryptionFailed` after 60 s, which users who leave and join again never
reach. The same steps are in the debug log as `call join: …` lines (connected with the transport,
audio devices open, joined, key package sent, welcome processed, media secured), with the
connect and device times in milliseconds on the desktop.

A stalled capture (#1805) is judged on the desktop's PipeWire capture, which counts every buffer
its source hands over by what became of it (`capture_health`): a picture, the cursor only,
corrupted, a DMA-BUF it can't map, or unreadable (out of its memory, a format it can't convert).
A still screen hands over nothing or cursor moves only, so it never stalls; a moving screen whose
buffers can't be used showed the others one still picture for minutes before (#1805). The sharer
sees "The others see only a still picture" in the call until pictures come again or the track
stops. Desktop cameras don't count their buffers yet.

The report's context holds counters only: the outcomes over the window, `frames_encoded`, the
rates `capture_fps` (new pictures) and `encode_fps` per second over the window, and
`since_picture_s`, the seconds since the last new picture (`null`: none since the track was
first judged).

The browser's capture hands over no buffers: the page takes a picture from a playing `<video>`
at the track's frame rate. It counts its takes (`taken`, `not_ready` when the capture had no
picture, `unreadable` when the take failed) and, where the browser tells, the frames its capture
delivered (`pictures`, from the track's `stats.deliveredFrames` in Chrome, else
`getVideoPlaybackQuality().totalVideoFrames`) and dropped before they reached the page
(`discarded`, Chrome's `stats.discardedFrames`). It stalls when failed or empty takes outnumber
good ones (5 or more), or when the capture dropped 5 or more frames in 5 s and delivered none. A
still tab hands over nothing and drops nothing, so it never stalls; a capture the browser stops
feeding looks just like it and isn't caught yet (#1805's follow-up measures what browsers show).

While its capture stalls, the sender sets a bit in each frame's header (e2ee.md §8, "A stalled
capture"). Viewers then show "X's video isn't updating", count the flagged frames as no new
picture (so `CallVideoFreeze` fires with `arriving` after 6 s, where a still slide's repeats
don't), and a viewer's `ScreenShareChoppy` names the cause `sender's capture stalled` when the
flagged time reaches the freeze threshold.

The message names the kind and its stable parts only (`camera picture froze (vp9, packets still
arriving)`); the numbers are in the event's `call` context. Each kind goes once per call (freezes
three times, SFU refusals once per code), the page sends at most the instance's cap per call
(below) and 30 per page life, and a report older than 5 minutes when the page sees it (a page that
was frozen in the background) is not sent.

**What a call report adds** to a handled event:

| Field             | Content                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
|-------------------|------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| `fingerprint`     | `call`, the kind and its stable parts (table above), never a number                                                                                                                                                                                                                                                                                                                                                                                              |
| Tags              | `call.problem`, `call.transport` (`quic`, `fallback`), `call.devices` (`1`, `2`, `3-5`, `6-10`, `11+`), `call.codec_sent`, `call.codec_received`, `call.encoder`, `call.reconnected`; on the web page `browser` (`Firefox 133`) and `browser.name`                                                                                                                                                                                                               |
| Context `call`    | `call_ref` (8 random bytes per call and device), `seq`, `problem`, `problem_details` (its numbers), transport, `since_join_s`, `reconnects`, DAVE epoch, devices, own tracks (kind, codec, encoder, top lines, layers; a camera held below its plan: planned and actual frame rate, top layers off), received tracks (kind, codec, lines arriving, layer, highest asked for; at most 8), uplink estimate and loss, downlink loss, round trip, the highest jitter |
| Context `browser` | Family and major version only, from the user agent (web page)                                                                                                                                                                                                                                                                                                                                                                                                    |
| Breadcrumbs       | The logs as before, then the call's trail: up to 20 lines `call +12.3 s reconnecting`, times since the join, what happened, never who                                                                                                                                                                                                                                                                                                                            |

**Privacy by construction.** `CallReport` has no field for a user, device, conversation or call
ID, a name, a key, a key binding, a privacy code or media: counts, enums and words from the code.
The call is named by a random `call_ref` that only groups one call's reports on one device; it can't
be joined with another device's reports of the same call or with the call on the server. Error
codes and violation names pass `identifier` (lowercase letters, digits, `_ . : -`, at most 64;
anything else becomes `other`), a codec or track kind the code doesn't know too. The tests build
reports with a name, an e-mail address, a JWT and a home directory in every string field and
assert that the envelope holds none of them (`call.rs`, `a_report_carrying_secrets_in_its_strings_loses_them`),
and that the telemetry's reports hold no device ID or privacy code (`call_telemetry.rs`).

**Settings:** "Problem reports per call" (Administration → Crash reports, `call_reports_per_call`,
8 by default, 0: none), sampled with the handled errors' rate. An older server's `server-info`
without it: 8.

### The SFU's incidents

The SFU counts what goes wrong in its calls (`SfuCallIncidents`: DAVE groups started over because
no member committed in time, strikes and refusals of joiners that stalled them, DAVE transitions run
before every member was ready, participants dropped because their signaling queue overflowed) and
sends the counts with its roster report, beside the sessions per transport. The server reports them
through its own path to the backend in force (`sfu_incidents.rs`): handled warnings
`SfuDaveRestart`, `SfuDaveRefusal`, `SfuDaveLateTransition`, `SfuSignalingOverflow`, and
`SfuFallbackShare` when 30 % or more of at least 20 sessions joined on the WebSocket fallback. Each
kind at most once in 30 minutes (the counts in between summed into its breadcrumb), 100 per server
process, sampled with the handled errors' rate. Counts only: no call, device or address. Platform
`server`.

## Processes without a page

- **Desktop shell** (the core, calls, the shell's own code): its panic hook writes the panic
  (message, location, backtrace, the shell's redacted log lines) to `crash-reports-pending.json` in
  the app's data directory, at most five, synchronously (the process aborts right after). The page
  takes them on its next start (`crash_reports_take_native`) and reports them like its own, with the
  instance's setting and the user's choice, which the shell doesn't know.
- **Desktop page** (the wasm UI in the webview): wasm has no backtrace, so the panic hook takes
  the script stack (`new Error().stack`: the wasm functions that led there, by index while the
  shipped module has no names, and the page's glue) and puts the panic's location after it as the
  innermost frame; the web page does the same. On desktop the page's own log is short (the
  shell's core and media do the work), and the shell's log is a call away, which a dying page
  can't wait for: the hook keeps the panic in `localStorage` (`teamcraft.crash_reports.page_panics`,
  at most five, unscrubbed like the shell's pending file, on the device only), and the next start
  adds the shell's log lines up to the panic's second (`core_recent_log`; the shell lives on while
  the page reloads) and reports it (TEAMCRAFT-3S came with no breadcrumbs at all).
- **The server** reports its own panics straight to the backend in force (publisher's or own):
  built and scrubbed in the hook, sent from a thread of its own (a panicking request never waits
  for the backend), at most 20 per process and one per place in the code. No breadcrumbs: the
  server keeps no debug log ring. Platform `server`, a random installation ID per start.
- **Mobile core:** a Rust panic in the FFI reaches Kotlin or Swift as an exception, which the
  platform SDK reports (with its `beforeSend` scrubbing).

## Performance data

Issue #1521. Since #1640 the steps of every measure, and transactions of their own for slow or
failed work, come from one `tracing` layer: see [tracing.md](tracing.md).

How long the operations people wait for take on their devices, as Sentry
`transaction` items to the same backend as crash reports (GlitchTip → Performance), so the
budgets in robustness.md ("Performance and resources") are checked against real use, per platform
and release. Where to read them: [performance.md](performance.md), "Numbers from real use".

### What is measured, and what each measure answers

A duration alone doesn't find a bug; each measure carries the steps and tags that say why it was
slow. The yardstick is #1466 (a chat open waited seconds behind forty chat list reads on the read
thread) and the Android fixes #1431, #1428 and #1375: each of them must be visible in the data.

| Transaction             | From → to                                                                   | Apps                       | Answers                                                                                                                         |
|-------------------------|-----------------------------------------------------------------------------|----------------------------|---------------------------------------------------------------------------------------------------------------------------------|
| `start.channel_list`    | Process start (cold) or activity create (warm) / page navigation → chat list shows the core's rows on a drawn frame | All                        | How long a start takes, by `start` (cold, warm) and `entry` (launcher, notification, share, link); `first_frame` step and `start_cache` (hit, miss) say whether the first frame showed the cached list (#1431, #1428); `activities` counts copies of the activity (#1375); status `internal_error` when the chat list couldn't be read |
| `channel.switch`        | Opening a conversation → its first read is shown (rows or empty state); on iOS once the list has laid out and positioned its rows (#2180) | All                        | Where a slow open spent its time: `source` (seed, memory, store) and the core's jobs as steps (below)                           |
| `conversation.catch_up` | Opening a conversation, or the app back in the foreground, while it is behind → the newest server message is stored and shown | All | "The push came, the chat lacks it", even when the switch was fast from the seed; `source` (push, open, foreground), `gap_fill`, `resync` |
| `history.older_page`    | A page of older history asked for from the server while the reader scrolls back → its rows show | All | Whether scrolling back waits on the server (`core.action load_older_history`, the core's `older_history_page` step) or stalls the list: web and desktop add the refresh that reads the rows (`ui.refresh`) and the frame that shows them (`ui.render`, measurement `render_ms`) |
| `feed.scroll_back`      | The reader's first scroll up in a conversation → scrolling rests (at least a screen back) | Web, desktop, iOS | Whether scrolling back is smooth: `longest_frame_ms`, `frames_over_50ms` (iOS also `frames`), and how often the list made up for rows above the reader in the top spacer (`spacer_corrections`) or by moving the scroll position under them (`scroll_corrections`, what ended a wheel's smooth scrolling in #1595; on iOS a row that got its real height above the reader, #2180) |
| `feed.jump_bottom`      | A tap on "jump to the newest message" → the list rests at the bottom        | iOS | Whether one tap lands (#2180): `settle_passes` (layouts it took to land exactly, 0–6), `screens` (how far it went), `frames`, `longest_frame_ms`, `frames_over_50ms` |
| `message.send`          | Sending a plain message → the server's message replaced the pending row     | All                        | Send latency, with the engine's jobs as steps                                                                                   |
| `sync.reconnect`        | The core connecting again → connected                                       | All                        | How long reconnects take; `link` = `slow`                                                                                       |
| `file.download`         | An attachment's download and decryption                                     | Web, desktop               | Download speed per `rendition`, `bytes`                                                                                         |
| `call.setup`            | Joining a call → its media secured                                          | Web, desktop               | Call setup time                                                                                                                 |
| `call.screen_share`     | A screen share seen in the call → it ended (sent by the sharer and by each viewer) | Web, desktop        | Why a share was choppy: the sharer's encoder, its uplink, or a viewer's losses ("Screen shares" below, #1733)                     |
| SDK: app start, `ui.load` | Process start → first frame; a screen until displayed; slow/frozen frames | Android, iOS               | The platform's view of the same start                                                                                           |

**The core's jobs as steps (mobile).** Everything the apps ask of the core runs on two serial
queues: the read thread (local store) and the engine thread (network, sync, sending). The FFI
records every job (`perf_jobs.rs`): its function's name in the code (`conversations`, `messages`,
`send_message`), when it was queued, started and done, and how many jobs were queued with it.
The local store adds its waits for another thread's group of writes (`store.lock_wait`) and how long
a group of writes held it (`store.write_group`, `timing.rs`). When a measure ends, the jobs that
overlapped it become its steps: `queue.wait` (queued → started, with `teamcraft.queue_depth`) and
the run (`core.read`, `core.engine`, `store.lock_wait`, `store.write_group`), at most 24, the longest.
So #1466 reads in GlitchTip as: `channel.switch` 6.4 s, of which `queue.wait messages` 6.2 s at
queue depth 41, next to forty `core.read conversations` steps. A test reproduces it
(`reads.rs`, `a_chat_open_behind_a_flood_names_what_it_waited_for`).

**Slow jobs as warnings.** A job that *runs* longer than the instance's threshold
(Administration → Crash reports → `slow_job_ms`, 1000 ms by default, 0: never) is sent as a warning
event `Slow core job: <name>`, grouped per job. A job that only *waited* that long is not slow itself
(#1759): one event `Read lane blocked: <lane>/<blocker>` (`Engine lane blocked: <blocker>` for the
engine thread) names the job that held the thread meanwhile, grouped by it, with the tags `blocker`,
`blocker_run_ms` and `waiters` (jobs queued behind it). `<lane>` is
the read thread it held: `main` (chat list, snapshot), `query` (the open chat), `act` (actions) or
`cache` (cache writes); before, `Read lane blocked: unknown` lumped the four together
(docs/unread-model.md §4.8). Both are tagged with `job`, `queue`, `wait_ms`, `run_ms`,
`cpu_ms` and `queue_depth`, sampled like handled errors; at most one per job a minute and 20 per
process (the blocked report is limited per blocker). It shows slow jobs that no measure was open for (a background sync holding the read thread).
`cpu_ms` is the CPU time the job's thread used while it ran (Android; #1634): far below `run_ms`,
the job waited (a lock), about `run_ms`, it worked.

**What a slow job waited for (#2530).** The tag `inside` names the one part a slow job, or the
blocker, spent at least half of its time in: a step (`upkeep_calendars`), a wait (`store_lock`,
`purge_hold`) or one call of the local store (`store.put`), the innermost that explains the ones
around it. The threads share the store's writing connection a call at a time, and a wait for
another thread's single call had no name before (an action ran 3,967 ms with 2 ms of CPU time and
nothing said why): it now reads `store.get behind store.put`. Without a `behind`, no other thread
of the app was in a call: the disk or the log purge took that long. A call of 250 ms or more also
leaves the line `long store call` in the log. A blocking `sync_loop` names its part in the issue
itself (`Engine lane blocked: sync_loop/upkeep_calendars`; each part of the upkeep has a name).

`unknown` is gone. All work of the engine thread is timed: the jobs nobody waits for
(`run_dispatched`, `report_activity`, `end_drain`, …) and the tasks beside the jobs
(`push_registration`, `segment_prefetch`, …) are named like the rest. A wait of which no job took
half is `many_jobs` when the lane's jobs together did, and `no_job` when its thread ran next to
nothing, that is when the OS didn't schedule it; `inside` then names the longest of what ran.

**Frozen is not slow (#2146).** The OS freezes a backgrounded app (Doze, the cached-app freezer, iOS
suspension) in the middle of a job, and the wall time then counts minutes of nothing (an Android
job with `run_ms=298101 cpu_ms=2`). A job's wait or run is *frozen*, and neither reported as slow
nor as blocked, nor does it count as the blocker of the jobs behind it, when the app was in the
background at some time during it (the lifecycle the apps already pass in `report_activity`), or the
wall clock ran at least a second ahead of the monotonic clock over it (the device slept), *and* the
thread used under a tenth of the period as CPU time. Where the system tells no CPU time (iOS, macOS,
Windows) the suspension alone decides, so a slow job that overlapped the background is not reported
there. A lock wait in the foreground is no suspension and is reported as before, its low `cpu_ms`
saying that it waited. A job that ran in the background from start to end is reported only when it
used the threshold as *CPU* time, where that is told (#2530): the OS gives a background process a
fraction of a slow core (2,122 ms for 367 ms of work), and nobody waits for it. It still counts as
the blocker of a job the user waits for after coming back. The query reports (`query_<kind>`) only know the app is in the background
when the query ends. The app's queries all run as the job `query`; each is also kept as a step
named after its kind (`query_feed_extras`), and reported as `Slow core job: query_<kind>` when slow.

**Named steps inside the core (all platforms).** `teamcraft_core::timing::step("name")` (a span of
the trace layer, [tracing.md](tracing.md)) times the
rest of a function; about seventy places carry one, among them: store open and catalog build
(`store_open`, `catalog_build`), client open and MLS state (`client_open`, `mls_storage_load`,
`mls_group_load`, `mls_storage_save`), the chat list and snapshot (`chat_list_build`,
`to_conversation`, `entry_counts`, `flush_entry_tallies`, `account_data_read`,
`snapshot_read_full`, `conversation_view`), the gateway and sync (`gateway_connect`,
`gateway_fresh_sync`, `full_sync`, `read_ahead_fresh`, `resync_marked`), catch-up
(`catch_up_conversations`, `catch_up_conversation`, `catch_up_read_first_pages`, `mls_catch_up`,
`mls_process`, `mls_decrypt_batch`, `catch_up_messages`, `history_gap_fill`, `join_welcomes`),
sending and groups (`send_entry`, `seal_message`, `commit_change`, `post_commit`), files
(`file_upload`, `file_download_decrypt`, `file_encrypt`, `thumbnail_make`, the Files view's page
`files_page`), push
(`push_notification`, `push_preview`, `push_catch_up`) and upkeep. Steps under 5 ms are not kept;
until a measure asks, a step costs one atomic load. Mobile gets them through the FFI with the queue
jobs; the web page reads its own core's ring; the desktop shell times each request of the page
(named by its method, `messages`) and hands its ring to the page (`perf_core_steps`), which keeps a
name only if it looks like code (`[a-z0-9_]`, at most 48 characters).

**The page's thread (web, desktop; #2397, #2530).** A task of 0.5 s or more on the page's thread is
the handled warning `main_thread_blocked`, at most three per page load
(`main_thread_watch.rs`). Its message says how long, in steps (over 0.5 s, 2 s, 10 s), and what held
the thread (`main_thread_cause.rs`), so one cause is one issue: the innermost step of our own that
covered at least half of the task (`snapshot_update`), or `layout` when style, layout and paint
did, then the longest script of the frame as the browser's `long-animation-frame` entry has it (`in
event-listener onclick`). `nothing named` is left where the browser only has `longtask` entries
(Safari, Firefox) and no step ran. A page hidden when the report is made says `in the background`:
browsers throttle it. The browser's texts can carry a URL or an element's ID; only the kind, the
event's name and function names that look like code are taken.

Not yet measured: uploads and MLS commits as transactions of their own (they show as steps). A start that showed a sign-in page first is not a signed-in
start and is not measured. A measure the user moved on from is dropped, not sent as slow.

**Starts and screen loads nobody saw (Android, #1641).** An activity created while not visible
(screen off, locked, started or restored in the background) draws its first frame only when it is
shown, minutes or hours later; timed, that reads as a start of 746 s, not as a slow start, and such
outliers made the averages of `start.channel_list` and the SDK's `ui.load` meaningless. The rule
(`StartVisibility` in `Perf.kt`):

- A first frame more than 10 s after the activity was created was not watched: the
  `start.channel_list` measure is dropped, and so is the SDK's `ui.load` transaction whose
  `ui.load.initial_display` took longer than that (`SentryTransactionScrub.isUnseenScreenLoad`, in
  `beforeSendTransaction`). A main thread blocked that long is an ANR, which is reported as one.
- `start.channel_list` ends when the chat list shows the core's rows *and* a frame was drawn: rows
  read before the first frame (the activity not visible yet) end the start with that frame.
- The process's first activity is a cold start, timed from the process start, only when it is
  created within 30 s of it; a process started for a push and opened later makes a warm start from
  the activity's creation.

### Screen shares

Issue #1733 (a share that was choppy for its viewers, and nothing to tell why). While this device
shares its screen or receives another's, the page reads the media layer's video report every 2 s
(the report "stats for nerds" shows, `VideoStatsReport`; on the web from the call module, on desktop
from the shell's `call_video_stats`). When a share ends (its track is gone from the report, the call
ended, or nothing is shared any more) the sharer and each viewer send a `call.screen_share`
transaction (`share_quality.rs`). Rates cover the time between the first and the last report; counts
are since the share started. A codec switch (#565) publishes a new stream and so ends one
transaction and starts the next. A share still running when the page closes is not sent.

- **Sharer** (tag `role` = `sender`): tags `codec` (`av1`, `h264`, `vp9`), `encoder` (`browser`
  for WebCodecs, `hardware`, `software`), `top_layer` (lines of the highest layer that sent:
  `1440p` means at least 1440), `held_back`, `choppy`; measurements `captured_fps`, `sent_fps` (top
  layer), `skipped_percent` (frames the layers' encoders had no room for, `skipped_queue_full`,
  web only), `keyframes` (top layer), `bitrate_kbps` (all layers), `uplink_min_kbps`,
  `uplink_loss_max_percent`, `held_back_ms` (how long the uplink carried only lower layers); the
  step `media` / `screen_share_sent` adds capture and top layer size, frames captured, given to the
  encoders and skipped, pictures dropped, the average uplink estimate and the longest round trip.
- **Viewer** (`role` = `viewer`): tags `codec`, `layer` (`top`, `lower`: the layer arriving at the
  end against the highest offered), `size`, `choppy`; measurements `decoded_fps`,
  `discarded_percent` (complete frames the decoder couldn't use: a reference went missing),
  `lost_percent` (packets), `jitter_max_ms`, `keyframe_requests`, `longest_freeze_ms` (the longest
  time between two frames handed to the decoder; a new subscription starts over), `below_asked_percent`
  (reports at which a lower layer arrived than was asked for and offered), `bitrate_kbps`; the step
  `media` / `screen_share_received` adds the frames, the lost packets, the size and announced frame
  rate of the layer arriving, and the layers arriving, asked for and offered.

**`ScreenShareChoppy`:** a handled warning, sampled like the others, besides the transaction (which
follows the trace rate). Its message names the side, the cause and the codec only, so one cause is
one issue (`sender: encoder skipped frames (av1, browser encoder, 1440p)`, `viewer: frames
discarded (av1, 1440p)`, `viewer: picture froze (h264, 1080p)`); the numbers are in the log line
before it, which the breadcrumbs carry. Choppy is, over at least 10 s: the sharer's encoders
skipped more than 10 % of the frames; a viewer discarded more than 10 % of the complete frames it
got (its decoded rate far below what arrived), or its picture stood still for 2 s or longer. A
viewer's decoded rate is not held against the announced frame rate: a still screen shared from
the desktop app sends about one picture a second.

**Cost:** nothing while no screen is shared. During a share one report every 2 s (a few kilobytes
of JSON from the call module or the shell). In the media layer a few counters, none per packet:
keyframes per layer when a picture goes out, the time between used frames when one goes to the
decoder, keyframe requests that go out, and the time the uplink holds the top layer back, looked at
with each uplink feedback. At most 20 transactions and 3 warnings per page life, 8 shares at once.
Mobile apps don't measure shares yet.

### What a transaction contains

- Its name (above), the protocol's `op`, start and end time, status (`ok`, `internal_error`,
  `cancelled`, `deadline_exceeded`, `unavailable`).
- Steps (spans, at most 32; the core's jobs at most 24): an operation and a description from the
  code (`app.start` / `store-read`, `db.query` / `core_messages`, `queue.wait` / `conversations`),
  their times and status; on mobile the queue depth and queue name as span data, nothing else.
- Tags (at most 8) and measurements (at most 8) from the code: `source`, `account`, `start`,
  `entry`, `start_cache`, `gap_fill`, `resync`, `rendition`, `link`; `bytes`, `activities`.
- Release, environment, the platform tag, the OS name and the installation ID, as in a report.

**Privacy by construction:** in `crash_reporting::Transaction`, the name is an enum, and span
operations and descriptions, tag names and values and measurement names are `&'static str`: there
is no field a caller could fill with text at run time, so a transaction can't carry a message, a
name, a file name, an ID or a URL. The page keeps measures that start and end in different places
by a local key (a conversation's or a pending message's ID), which never leaves the page. No
breadcrumbs. The tests check the shape and the bounds (`transaction.rs`) and that the relay
forwards transactions and nothing else besides events.

On Android and iOS the SDKs build transactions; their `beforeSendTransaction` (Android:
`SentryTransactionScrub`) or `beforeSend` (iOS: `CrashEventScrub.prepareTransaction`) drops the
request, server name, extras and breadcrumbs, keeps only the installation ID as user, scrubs tag
values, and on Android scrubs span descriptions ([CrashScrubber]: a URL keeps scheme, host and
path) and drops span tags and span data (full URLs, queries, file paths) except the core jobs'
queue depth and queue name. iOS turns network, file and Core Data tracing
off, so no span names a URL or a file; Android has no HTTP integration (the app's HTTP runs in the
core). The Android measures of its own (`Perf.kt`) take their names from the core
(`perf_measure_name`), so every platform reports the same transaction names.

### Sampling and sending

- **Trace rate (admin):** Administration → Crash reports → "Share of measured operations sent as
  performance data", `trace_percent` in the setting and in `server-info`. **100 % by default for
  now**: the instance has a handful of users and the team needs the data; meant to be lowered as
  instances grow, without a rebuild. An older server's `server-info` has no `trace_percent`: no
  performance data. Only where crash reports are on and the user didn't opt out (or reports are
  mandatory).
- **Decided at the start** of an operation (`CrashReporter::should_trace`): an unmeasured
  operation costs a random number.
- **A buffer of its own:** at most 50 transactions and 256 KiB, 3 tries, 2 days; the oldest drop
  out. Crash reports have their own queue, so performance data never pushes one out, and a flush
  sends crash reports first.
- **No timers, no idle traffic:** transactions go with the crash reports' flushes (start, after a
  capture, back online) and when 5 are queued; at most 5 per flush, one request each (the protocol
  takes one transaction per envelope), so the relay's per-address rate limit
  (`public_requests_per_minute`, 30 by default) keeps room for crash reports. A `429` pauses both
  queues. The page keeps the buffer in memory and stores it in `localStorage` when hidden or
  closed.
- **Relay:** `POST /api/v1/crash-reports` checks each item's type and forwards `event` and
  `transaction` items only (attachments, sessions, replays: `400`), same size limit.

## Symbols: readable stack traces

| Platform         | What the report carries                          | Symbol upload (release workflow)                 |
|------------------|--------------------------------------------------|--------------------------------------------------|
| Desktop          | Frames resolved on the device (stripped: none)   | Debug files by build ID; not used by reports yet |
| Server           | Function names, resolved on the device           | None needed for names; see below for lines       |
| Web (wasm)       | Function index, module and offset (no names)     | Names map per build, bucket only (#2228)         |
| Android (Kotlin) | Obfuscated names (R8)                            | R8 `mapping.txt` under the build's ProGuard UUID |
| Android (NDK)    | Addresses and debug IDs of `libteamcraft_ffi.so` | The unstripped `.so` (ELF debug files)           |
| iOS              | Addresses and debug IDs (GlitchTip 7 resolves)   | dSYMs from the Xcode archive (#1515)             |

- **Rust on the server** resolves frames in the process (`std::backtrace`): its release build keeps
  the symbol table, so function names are there; file and line would need debug info in the
  binary and are left out for now.
- **Rust on desktop** resolves frames the same way, but the shipped desktop binaries are stripped,
  so a panic report has its message and location and no function names. Each release keeps its
  debug files privately by build ID (release.md, "Debug symbols"), which GlitchTip (from 7.0) uses
  for frames that carry `instruction_addr` and the image's debug ID in `debug_meta.images`. Sending
  those from the desktop panic hook (the `sentry` crate's debug-image code, or the loaded
  executable's build ID and load address) is the missing piece; until then, symbolize a report's
  addresses by hand as in the release.md runbook.
- **wasm**: the shipped files have no name section (download size), so a browser names a frame
  by its function index (`wasm-function[1234]`), and each split file has its own index space.
  Uncaught script errors and rejected promises carry the thrown `Error`'s `stack`, wasm panics
  `new Error().stack`, read in the Safari/Firefox (`name@url:line:column`) and Chrome
  (`at name (url:line:column)`) shapes (`frames_from_script_stack`); frames from the page's origin
  and every wasm frame are in-app, and script URLs are scrubbed to their path like any other frame.
  A wasm frame keeps its function index as `function_id` and, where the browser gives it, the byte
  offset in its module as `instruction_addr`, with the module's file as `filename`. GlitchTip
  doesn't symbolicate wasm; `scripts/symbolicate-web.py` names the frames with the build's names
  map (see "Reading a page report").
- **Android:** the release workflow (`release.yml`, job `android`) gives the full release a fresh
  ProGuard UUID (`-Pteamcraft.proguardUuid`, written to the app's `sentry-debug-meta.properties`)
  and uploads `mapping.txt` under it (`sentry-cli upload-proguard`) and the unstripped libraries
  of `merged_native_libs/fullRelease`, built with line tables (`scripts/debug-files.sh store`:
  `sentry-cli debug-files upload`, and the private bucket of release.md, "Debug symbols", when
  configured). `sentry-cli` is pinned by version and SHA-256 in `scripts/debug-files.sh`. GlitchTip takes both through its Sentry-compatible debug file API; older
  GlitchTip versions failed to apply mappings uploaded without a `kind` (GlitchTip backend issue
  504), so check the first deobfuscated crash.
- **iOS:** the release workflow (`ios-release.yml`) stores the archive's dSYMs (the app, which
  links the Rust core with line tables, and its three extensions) with `scripts/debug-files.sh
  store`: to the backend with `sentry-cli debug-files upload --wait`, and to the private bucket
  under `macho/<UUID>/` when it is configured. After the upload the script lists the backend's
  debug files and warns for each one it didn't keep (GlitchTip 6.2.6 kept the two small
  extension dSYMs of 1.0.39 and dropped the app's and the notification extension's, though
  `sentry-cli` printed them as uploaded; restored after the upgrade to GlitchTip 7). See "Reading
  an iOS report".
  The upload is tried three times (a release's 1.0.43 upload died once on the API request, and
  that build's crashes stayed addresses only, #2438); the check follows all pages of the backend's
  list, which holds one row per upload. Reports that arrive before their build's dSYM is stored,
  and those of builds without one, keep their addresses: resolve them as in "Reading an iOS
  report".
- **Upload is optional.** The workflow uploads when the secrets `CRASH_REPORTS_URL`,
  `CRASH_REPORTS_ORG`, `CRASH_REPORTS_PROJECT` and `CRASH_REPORTS_AUTH_TOKEN` exist and skips the
  steps otherwise, so forks and other publishers build without them. A failed upload warns; the
  release goes on.

### Reading a page report

The release build (`teamcraft-web-bundle --names-out`, from `scripts/build-app.sh`) keeps the
names: wasm-bindgen and wasm-opt (`-g`) run with the name section, and the bundle tool then takes
it out of every finished file, touching nothing else, into `teamcraft-ui-names-<build>.json.gz`
(per file: the defined functions in index order, each with its name and the byte range of its
body). The shipped files are what the page runs: indices and offsets match the map by
construction. The map lives outside `dist` (never served, never in the desktop app, never a
workflow artifact); `desktop-release.yml` keeps it in the private bucket
(`scripts/debug-files.sh store-web-names`, `web-names/<build>.json.gz`). Measured on a release
build: the 49 split files are byte for byte the files built without names; the main file has the
same size and its types in another order (gzip 145 bytes smaller); the map is 2.7 MB gzipped.

1. Get the map of the report's build: the 16 hex digits in its files' names
   (`teamcraft-ui-<build>.js` in a glue frame), then
   `scripts/debug-files.sh fetch-web-names <build>`.
2. Run `scripts/symbolicate-web.py --names ~/.cache/teamcraft-debug/web-names <GlitchTip issue ID>`
   (with `GLITCHTIP_URL` and `GLITCHTIP_TOKEN`) or `… event.json`. It prints the frames innermost
   first, wasm frames with their function's name.

How exact a frame is depends on the browser:

| Browser                           | A wasm frame says                                      | Resolved                                                                                               |
|-----------------------------------|--------------------------------------------------------|--------------------------------------------------------------------------------------------------------|
| Chrome, Firefox (file fetched)    | file, index, offset (`…_bg.wasm:wasm-function[N]:0x…`) | exactly                                                                                                |
| Chrome, Firefox (from the pack)   | index and offset; `wasm://wasm/<hash>` or the loader   | the files whose function N holds the offset; usually one                                               |
| Safari, WebKitGTK (Linux desktop) | index only (`<?>.wasm-function[N]@[wasm code]`)        | the files with a function N: large indices are the main file's alone, small ones list their candidates |

The WebKit limit is the browser's: it prints neither module nor offset for a module without a
name section. Naming each shipped file in a name section of its own (a module name only, some 20
bytes a file) would make WebKit print `<module>.wasm-function[N]` and settle the candidates, at a
few kB against the download budget for all users; not done (#2228).

### Reading an iOS report

GlitchTip 7 symbolicates iOS frames itself from the stored dSYMs, by the images' debug IDs in an
event's `debug_meta` (checked with a test event against the 1.0.39 dSYM: function, file and line).
Events stored by GlitchTip 6 carry no `debug_meta` (6.x dropped it, and `threads` with it) and stay
addresses only; neither version has an API to download a stored debug file. For such an event, or
when the backend misses a dSYM, resolve the frames on Linux with the release's dSYMs:

1. Get the dSYMs of the report's release (`release` tag, `app_build` in the app context):
   - from the private bucket, when configured: `scripts/debug-files.sh index ios/<version>/aarch64-apple-ios`
     lists their UUIDs, `scripts/debug-files.sh fetch-dsym <UUID>` unpacks one to
     `~/.cache/teamcraft-debug/dsym/<UUID>/`;
   - otherwise from App Store Connect (the TestFlight upload carries them): on a Mac, Xcode →
     Organizer → Archives or the build in App Store Connect → "Download Debug Symbols"; copy the
     `.dSYM` bundles to the Linux machine.
2. Run `scripts/symbolicate-ios.sh --dsyms DIR <GlitchTip issue ID>` (with `GLITCHTIP_URL` and an
   API token with event read access in `GLITCHTIP_TOKEN`) or `… --dsyms DIR event.json`. It prints
   every frame innermost first with function, file and line (Swift and the Rust core alike,
   inlined calls marked), and the address and offset of frames it has no dSYM for.

Without `debug_meta` the script matches images by name: a dSYM of another build gives wrong
names, so take the dSYMs of exactly the report's build. It needs `llvm-symbolizer`,
`llvm-objdump`, `llvm-dwarfdump` and `python3`. The address looked up is `instruction_addr -
image_addr +` the image's `__TEXT` vmaddr, minus one for return addresses (every frame but the
innermost), as `atos -l` does.

## Store declarations

- **Play data safety** (apps/android/README.md, "Google Play"): "Crash logs" and "Diagnostics"
  collected, optional, not shared, not linked to the user, not used for tracking.
- **App Store privacy label** (with the iOS wiring): "Crash Data" and "Other Diagnostic Data", not
  linked to the user, not used for tracking.

## Status

| Part                                                         | State                               |
|--------------------------------------------------------------|-------------------------------------|
| This design, the core module (config, scrub, queue, panic)   | Done (first pull request)           |
| Web and desktop page: wasm panics, script errors             | Done (third pull request)           |
| Panic hooks of the desktop shell and the server              | Done (fourth pull request)          |
| Admin setting, served in `GET /api/v1/server-info`, relay    | Done (second pull request)          |
| User opt-out, first-start notice (web and desktop page)      | Done (third pull request)           |
| Android SDK, symbol upload in the release workflow           | Done (fifth pull request)           |
| iOS (sentry-cocoa), settings and notice                      | Written; Mac build: #1515           |
| iOS dSYM upload, device test                                 | Upload checked; runbook (#1515)     |
| GlitchTip in teamcraft-deploy                                | teamcraft-deploy                    |
| Performance data: web, desktop, Android, iOS SDK (#1521)     | Done; iOS untested (#1515)          |
| Screen-share quality, web and desktop (#1733)                | Done; real-hardware codec test open |
| Core job steps, slow-job warnings, catch-up (#1521 review)   | Done; iOS built in CI only          |
| Call problems (web, desktop) and the SFU's incidents (#1762) | Done; mobile apps not yet           |
| Named core steps on every platform                           | Done                                |
| Uploads and MLS commits as transactions of their own         | Next                                |
