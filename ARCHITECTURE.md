# TeamCraft – Architecture

Self-hosted team chat with voice calls and meetings, written in Rust.
Target: one company plus external guests, hosted on an untrusted VPS. ~10 people today; no fixed user
limit – see §1.1 for scale targets.

> Status: design draft. Nothing here is implemented yet.

## 1. Goals and non-goals

**Goals**

- **End-to-end encryption for all message content, attachments, search indexes and calls.** The VPS
  operator (and anyone who compromises it) must not be able to read messages or listen to calls.
- **E2EE that users don't notice** (WhatsApp/Threema-level usability)
- Spaces (projects) with channels, DMs, group DMs, threads
- Presence and status (online, away, DND, in a call, in a meeting, out of office, custom status)
- 1:1 calls, group calls, scheduled meetings with e-mail invitations (iMIP), and calendars
  ([docs/calendar.md](docs/calendar.md))
- Login via OIDC (reference setup: Keycloak); optional local accounts
- External guests who only see the spaces/channels they were invited to and cannot search the directory
- Clients: Windows, macOS, Linux, web, iOS, Android
- Optional: AI phone hotline on SIP trunks with handover to staff (docs/telephony.md)

### 1.1 Scale targets

Team size is not the hard part; **channel size** is. Channels that receive log or bot output grow to
several GB. The design must handle:

| Dimension                     | Target                                                                                   |
|-------------------------------|------------------------------------------------------------------------------------------|
| Users per instance            | hundreds (no hard limit in the design)                                                   |
| Messages per channel          | tens of millions, multi-GB channels (log/bot channels)                                   |
| Message rate into one channel | sustained bot traffic (hundreds per minute) without slowing other channels               |
| Call participants             | 50+ in one call (SFU forwards top-N speakers and simulcast layers, so cost grows slowly) |
| Group DM / channel members    | hundreds (MLS TreeKEM scales logarithmically)                                            |

Consequences:

- Clients never load a whole channel: history is paged, index segments are fetched on demand, phones
  don't prefetch huge channels.
- Postgres `messages` is partitioned by time; deleting old data (retention) drops/prunes partitions
  instead of row-by-row deletes.
- Per-channel **retention** (keep last N days or last N messages) is a v1 feature (PLAN.md §1).
- Bot/log channels can be marked as **integration channels** (§4.5).

### 1.2 Network requirements

- **Dual stack (IPv4 + IPv6) everywhere facing the outside:** API/gateway, SFU (QUIC), share-link
  downloads, SIP trunk signalling and RTP, push providers, S3, OIDC provider. Listening sockets bind
  `[::]` as dual-stack sockets (IPv4-mapped) or both families explicitly; clients use Happy Eyeballs
  (RFC 8305) when connecting.
- Internal loopback-only services may stay IPv4-only.
- Address handling never assumes IPv4: store and log addresses as `IpAddr`, format URLs with brackets
  for IPv6, ICE-free QUIC needs no NAT64 special-casing.

**Non-goals (for now)**

- Federation
- Server-side recording (E2EE; recording is client-side only)
- General file sharing (use a dedicated file service; TeamCraft only offers per-file share links)
- Plugin system / marketplace
- Public communities

## 2. Threat model

The server is **honest-but-curious, possibly compromised**:

| Server can see                                                                  | Server cannot see                           |
|---------------------------------------------------------------------------------|---------------------------------------------|
| Who exists, who is in which channel/call, when messages are sent, message sizes | Message text, attachments, reactions, edits |
| Encrypted blobs, RTP headers, audio levels (for speaker detection)              | Audio/video frames                          |
| Meeting records, invitation e-mails, calendars made server-readable for CalDAV  | Encrypted calendars (docs/calendar.md §5.3) |

A malicious server could try to inject its own device keys for a user (MITM). Mitigation:
device cross-signing by the user's identity key, identity-key change warnings and optional
verification codes (see [docs/e2ee.md](docs/e2ee.md) §3).
Key transparency is a later option.

**Server entry and token relay.** The native apps take the server address from the user (or the
device's management) and the sign-in settings from that server (docs/operations.md "Server address
in the apps"). A server the user is lured to (a typo domain) can announce a real instance's issuer
and client ID; with a live SSO session the identity provider then hands an access token for the real
instance to the app, which sends it to the lookalike, and the lookalike can replay it at the real
server (bearer tokens are not bound to a client). Mitigations today: the confirmation screen shows
the identity provider's host and warns when it lies outside the server's domain, tokens are stored
per server origin and issuer, and E2EE keeps message content out of reach (the relayed token gives
API access, not keys). The real fix is sender-constrained tokens with DPoP (RFC 9449, issue #120):
the server checks proofs against its own public origins (e2ee.md §3.1.2); clients don't send them yet.

Push goes through APNs/FCM, optionally via a **push gateway** operated by the publisher of the store
apps. Wake-ups are sealed to the device's push key before they leave the server, so neither Apple,
Google nor a gateway can read or forge them; a malicious gateway can only drop, delay or replay
(e2ee.md §7.1).

## 3. System overview

```
                         OIDC provider (separate server)
                                  ▲
┌──────────────┐  HTTPS / WSS  ┌──┴─────────────────┐  CalDAV (/dav/, server-readable
│ Desktop      │──────────────▶│  teamcraft-server  │◀──────── calendars, calendar tools)
│ (Tauri)      │               │  REST API, gateway │
├──────────────┤               │  auth, permissions │  SMTP
│ Web (WASM)   │               │  MLS delivery, push│─────────▶ e-mail (iMIP invites)
├──────────────┤               └──┬──────────┬──────┘
│ iOS, Android │                  │          │ call roster, join tokens
└──────┬───────┘                  ▼          ▼
       │                      Postgres   ┌────────────────────┐
       │  WebTransport / QUIC            │   teamcraft-sfu    │  (one or more nodes)
       └────────────────────────────────▶│                    │
          RTP in QUIC datagrams          └────────────────────┘

Clients ⇄ S3 (any provider) via presigned URLs: encrypted attachments, key bags, index segments
```

Binaries:

- **`teamcraft-server`** – REST API, real-time gateway (WebSocket), auth, permissions, MLS delivery service, calendars and CalDAV access, SMTP integration. Starts as a single process (no Redis/NATS); stateless enough to run several instances behind a load balancer later.
- **`teamcraft-bridge`** – optional, runs next to log/webhook sources: encrypts their output into integration channels.
- **`teamcraft-recorder`** – optional recorder bot, runs on a host the organization trusts: a call participant (bot account and device) that records the calls of the conversations it is a member of and posts the recordings, encrypted, into them. Off by default, owner-signed policy, visible to everyone in the call (e2ee.md §8.3, #2273).
- **`teamcraft-notetaker`** – optional AI notetaker, runs on a host the organization trusts: a call participant (bot account and device) that people ask into a call; it sends the call's audio to OpenRouter for transcription and posts a summary. Off by default, owner-signed policy, visible to everyone in the call (e2ee.md §8.2).
- **`teamcraft-pbx`** – optional telephony module: AI hotline on any SIP trunk (`rsipstack`), pluggable voice agent providers (first: ElevenLabs), queues, handover to agents in the app. No Asterisk.
- **`teamcraft-sfu`** – selective forwarding unit for calls. Separate so it can run on a box with good network and be restarted without dropping chat. Registers with the server using a registration token.
- **`teamcraft-push-gateway`** – its own repository ([Zeitgleich/teamcraft-push-gateway](https://github.com/Zeitgleich/teamcraft-push-gateway)): holds the APNs and FCM credentials of the published store apps and forwards the sealed wake-ups of any server to them, so self-hosted servers work with the store apps. Run by the app's publisher on a separate host; sees device tokens and ciphertext only ([docs/push-gateway.md](docs/push-gateway.md)).
- **`teamcraft-vault`** – optional, runs on company hardware (e.g. a NAS or on-prem server): compliance archive, file text extraction.

## 4. Chat

Feature scope (threads, status, notifications, files, search …): [PLAN.md](PLAN.md).

### 4.1 Data model (server, Postgres)

- `users` (id, oidc_sub or local credentials, display name, kind: `member` | `guest`)
- `identity_keys`, `devices` (public keys + cross-signatures, push token + push key, last_seen)
- `spaces` (id, name, icon, join policy) and `space_members` (space_id, user_id, role)
- `conversations` (id, space_id (null for DMs), kind: `dm` | `group` | `channel`, category, visibility, history policy)
- `memberships` (conversation_id, user_id, role, notification level, read position)
- `messages` (id, conversation_id, thread_id, sender device, content_key_id, mentioned user IDs, ciphertext)
- `mls_messages` (conversation_id, epoch, commits / welcomes / application messages for key distribution)
- `key_packages` (device_id, MLS KeyPackage)
- `key_bags` (user_id, encrypted key bag, wrapped backup keys)
- `attachments` (id, size, S3 key) – encrypted blobs; key lives inside the message
- `index_segments` (conversation_id, time range, S3 key, size) – encrypted search index segments
- `presence`, `custom_status`, `threads_followed`, `user_groups`, `audit_log`
- IDs: Snowflake-style, time-sortable, assigned by the server (total order per conversation)

### 4.2 Storage

- **Postgres** for metadata and message ciphertext. `messages` is partitioned by month, so retention and
  huge channels stay cheap; ciphertext above a size threshold goes to S3 with only a reference in the row.
- **S3** for attachments, avatars, key bag blobs and search index segments. Any S3-compatible provider works (Hetzner Object
  Storage, Backblaze B2, AWS, or self-hosted Garage). Since everything is encrypted client-side, the
  S3 provider is untrusted like the VPS. Uploads/downloads go directly client ↔ S3 with presigned URLs,
  so large files don't pass through the server.

### 4.3 Encryption

Summary; full design in [docs/e2ee.md](docs/e2ee.md):

- MLS (`openmls`) distributes keys; per-conversation symmetric content keys encrypt messages, so every
  device and every new member can read history from the server.
- Identity key per user cross-signs all devices → no "unverified session" prompts.
- New devices are approved from an existing device (prompt or QR code) or recovered with a passkey
  (WebAuthn PRF); optional organization recovery with two admins.
- Threema-style encrypted push: Apple/Google see nothing; the app (iOS Notification Service Extension)
  fetches and decrypts the message itself.

### 4.4 Consequences of E2EE

- **Search:** full history on every device via encrypted, shared `tantivy` index segments per
  conversation, synced through S3 and searched locally (e2ee.md §10).
- **Link previews:** generated by the sender's client; domain list enforced by clients (e2ee.md §12).
- **Compliance archive:** designed into the protocol, off by default (e2ee.md §11).
- **Admins cannot read channels** (except via the optional org recovery, see e2ee.md §6.3).
- **Bots** must be MLS members, so they run as clients on trusted machines.

### 4.5 Integration channels

Channels that receive machine output (logs, monitoring, CI, the hotline bot). They are **E2EE like
every other channel** – the VPS is untrusted no matter where the content comes from.

**Integration bridge (`teamcraft-bridge`)**

- A small headless TeamCraft client (container or single binary) that runs **where the data comes
  from** – next to the service producing logs, on a NAS or on-prem server, on the hotline host – never
  on the VPS.
- It is a bot device and member of the integration channels it serves; it holds their content keys.
- It exposes a **local** incoming-webhook endpoint compatible with the Slack/Mattermost webhook JSON
  format, plus a plain-text/NDJSON endpoint for logs, so existing tools (Grafana, Uptime Kuma, CI,
  scripts, `journalctl | curl`) work unchanged.
- It encrypts and sends. For high volume it **batches** lines into one message (e.g. per second or
  per 64 KB) and can rate-limit or drop noisy sources.
- Because it already has the plaintext, it **builds the search index segments** for its channels
  itself (e2ee.md §10) – no member client has to index gigabytes of logs.
- One bridge can serve many channels; each channel can also have its own bridge.

**Integration channel behaviour**

- Retention defaults suited to logs (e.g. 30 days), set per channel.
- No push notifications by default; alerts can still @mention people (e.g. monitoring "down" events).
- Compact log view (monospace, collapsible batches, level colouring), "follow" mode like `tail -f`.
- Phones never prefetch their history or index segments.

**Optional: server-readable mode**

For sources where running a bridge isn't possible, an admin can allow channels whose messages are
stored server-readable (webhooks post straight to the server, server-side search). Off by default,
clearly marked "Not end-to-end encrypted", only admins can create them, and an E2EE channel can never be
switched to it.

## 5. Identity, auth, permissions

### 5.1 Accounts

- **Members and guests:** both come from the company's OIDC provider (reference setup: one Keycloak
  realm on a separate server). Whether someone is a member or a guest in TeamCraft is a **client
  role**, not a separate realm.
- **Local accounts (optional):** for externals who shouldn't get a Keycloak account (Argon2id password +
  TOTP or passkey, created from an invitation link). Can reuse CalCraft's auth code.
- **Meeting-only guests:** no account; signed one-time join token from the invitation e-mail.
- Login only proves account ownership. Reading anything requires device keys (e2ee.md §3).

### 5.1.1 Keycloak setup

| Client             | Type                              | Used by                    | Purpose                                                                                                                                           |
|--------------------|-----------------------------------|----------------------------|---------------------------------------------------------------------------------------------------------------------------------------------------|
| `teamcraft`        | public, authorization code + PKCE | desktop, web, iOS, Android | User login. Redirects: web origin, desktop loopback `http://127.0.0.1:<port>/callback` (RFC 8252), mobile `com.example.teamcraft:/oauth/callback` |
| `teamcraft-server` | confidential, service account     | `teamcraft-server`         | Admin API access (read users, groups, roles, enabled state), OIDC back-channel logout endpoint                                                    |

**Client roles on `teamcraft`** (assigned to users or, better, to Keycloak groups):

| Role     | Meaning in TeamCraft                                        |
|----------|-------------------------------------------------------------|
| `owner`  | instance owner                                              |
| `admin`  | server admin                                                |
| `member` | employee                                                    |
| `guest`  | external person: only invited spaces/channels, no directory |

Client IDs and role names are configurable, so existing names work (example: client `chat`, role
`external` for guests):

```toml
[oidc]
issuer        = "https://auth.example.com/realms/company"
client_id     = "chat"                 # public client
server_client = "chat-server"          # confidential client (service account)

[oidc.roles]                           # TeamCraft role = Keycloak client role
owner  = "owner"
admin  = "admin"
member = "member"
guest  = "external"
```

- A user with several roles gets the highest one (owner > admin > member > guest); admin and owner
  include everything a member can do.
- Users of the realm **without** any of these roles can't use TeamCraft – the server rejects their tokens,
  so the rest of the realm (e.g. customers of other apps using the same realm) stays out.
- Mappers on `teamcraft`: client roles → `resource_access.teamcraft.roles`, in the access token **and in
  the ID token** (e2ee.md §3.1.3), group membership → `groups` (optional: Keycloak groups like `/project-a`
  → automatic membership in space "Project A"), user attribute `tc_identity_key` → ID token claim (e2ee.md
  §3.1).
- User profile attribute `tc_identity_key`: editable by the user (written by the client through the
  account API at enrollment), viewable by admins, not editable by the TeamCraft service account.
- **Deprovisioning:** Keycloak calls `teamcraft-server` via OIDC back-channel logout when sessions end
  (a logout token with `sid` ends that device's session only, so the user's other devices stay signed in).
  The service account additionally polls for disabled users and role changes (every 5 minutes by
  default). The poll is on as soon as its secret is configured and is required for production
  (docs/admin.md §3.2.3). It reads the whole realm before it changes anything, so a provider that
  fails halfway changes nothing; a safety brake holds back a run that would deactivate too many users
  at once (default: more than 10 % of the active users, at least 2, never everybody), until an admin
  confirms or the provider is fixed. A deactivation suspends the account; it does **not** take the
  user out of the MLS groups, which only an admin's device can sign (docs/admin.md §3.2.1, docs/e2ee.md
  §4.6.4). An owner's or admin's app signs that removal on its own after a grace set in the signed
  policy (docs/provisioning.md §3); the console shows how many removals are pending.
- **Roles and the admin roster:** Keycloak roles decide who is admin; the cryptographic admin roster
  (docs/admin.md §2.3) follows by itself – an owner's app verifies each person's ID token against Keycloak
  and signs (e2ee.md §3.1.3). A compromised VPS can't promote anyone without a matching Keycloak-signed
  token. Whoever controls Keycloak can appoint admins; a signed policy can require an owner's hand instead.

### 5.2 Permissions

- Instance roles: `owner`, `admin`, `member`, `guest`.
- Space roles: `space_admin`, `member`, `guest`; channel permissions inherit from the space.
- Server admins manage all rooms without reading them: signed admin actions, MLS external proposals,
  admin roster rooted in the owner's identity key ([docs/admin.md](docs/admin.md)).
- Permission schemes at instance, space and channel scope (Mattermost model): a channel can only
  restrict permissions, never grant new ones. Permission list: PLAN.md §13.
- Guests:
  - see only conversations they are members of
  - directory search returns only people they share a conversation with
  - cannot create channels; start no DM or group DM on their own by default (policy `guests.dm_start`: `nobody`, `shared`, `anyone`); members, admins and owners can always message them, and guests can answer
  - cannot invite others
- The server enforces visibility; MLS enforces it cryptographically as well, because a guest's devices
  are only ever in the groups of their conversations.

### 5.3 Presence

- Each device reports `active` / `idle` over the gateway (desktop and web also report *attention*:
  focused, recent input, not idle, unlocked; on change and every 30 s, e2ee.md §7); the server
  aggregates per user
  (online > away > offline) and merges manual states (busy, DND, be right back, away, appear offline,
  each optionally until a time) and what the server knows (in a call, in a meeting: busy while the
  user is automatic). An automatic away (idle device, workspace away timeout) ends with the next
  activity; a manual status stays until its end or until the user picks another one
  (docs/gateway.md, "Presence").
- "In a meeting" comes from meeting records (busy records of the calendars later,
  [docs/calendar.md](docs/calendar.md) §6.3); "in a call" from the SFU roster.
- Presence also drives push routing (no phone push while the desktop is active).
- **Last seen**: the server stores when a user's devices last stopped being active (`users.last_seen_at`)
  and returns it in `GET /presence` only while the user is offline, never for somebody who appears
  offline or chose `nobody` (`PUT /me/privacy`), and never when the signed policy has
  `presence.is_last_seen_enabled = false`. It is one timestamp of metadata the server has anyway.

## 6. Calls and meetings

### 6.1 Transport: no WebRTC

The same approach Fluxer announced for its new voice system (see https://fluxer.app/blog/roadmap-2026) and Discord's native clients use:

- **QUIC via WebTransport (HTTP/3)**, crate `wtransport` (built on `quinn`). Native clients use the same protocol, so the SFU has a single endpoint.
- **RTP packets inside QUIC unreliable datagrams.** QUIC handles the transport encryption and connection setup (no ICE/DTLS/SDP).
- Signaling (join, leave, subscribe, layer selection) on a reliable QUIC stream of the same session.
- Browser: WebTransport + **WebCodecs** for encoding/decoding; `getUserMedia` for capture (gives the browser's echo cancellation).
  The calls (call state, ringtone, engine) are a wasm module of their own (`teamcraft-web-calls`)
  that the page imports in the background after sign-in, so it isn't part of the app's first
  download; the page keeps the client core and the device key, forwards the gateway's call events,
  and signs and verifies the call key bindings for it (`teamcraft_client_api::page_calls`). Calls run in the
  tab that runs the client core (e2ee.md §9.4). Background effects run in the page too (#439):
  WebGL2 compositing (WebGPU in Safari, #1336), the segmentation in a worker of its own that loads
  with the first effect of the session (the model as NNEF, read without tract's ONNX parser,
  #1295, and with tract's unused core operators left out by a vendored tract-nnef, #1336). The desktop
  app embeds the web build without the call module and the segmentation worker
  (`apps/desktop/build/frontend.rs`): its calls run in the shell.
- Desktop: `cpal` for audio I/O (on Linux through PipeWire, else PulseAudio, else ALSA; devices,
  defaults and hotplug from PipeWire's registry, #1072), `opus`, **`webrtc-audio-processing`** (AEC, noise suppression, AGC) – the only WebRTC component used.
  On Linux with PipeWire the echo canceller's far-end signal is the monitor of the sink the call
  plays on, so other apps' sound on the same speakers is cancelled too; it stays on the device,
  never sent or stored. Without a monitor the call's own playback is the reference (#2697).
  The media runs in the shell; for each tile on screen the shell sends the decrypted track to the
  webview over a Tauri channel (`call_watch_video`: H.264 that WebCodecs decodes, or JPEG images
  where the webview can't decode H.264), and the own camera as sent (with effects) as small JPEG
  images (`call_watch_camera`). The UI draws both with the same `LiveVideo` as the browser.
  Before a join, the pre-join screen's check opens the camera and microphone on the device only:
  the camera through the same effects into the self view, the microphone into a level meter
  (`call_watch_level`; in the browser the call module's `preview_level`). In the browser the call
  module's `EffectsPreview` runs the check's camera through the effects into a canvas whose
  `captureStream()` is the self view (#1295); without an effect the self view is the camera itself,
  and the segmentation worker only starts once one is chosen. Nothing is encoded or sent; leaving or
  hiding the screen releases both, and the join takes them over: the camera with the chosen
  background, the check's effects showing it until the call's have taken over.
- Browser support (MDN browser-compat-data, checked 2026-10): WebTransport incl. datagrams in Chrome 97,
  Firefox 114, **Safari / iOS Safari 26.4**; WebCodecs `VideoEncoder`/`VideoDecoder` in Chrome 94,
  Firefox 130, Safari 16.4; `AudioEncoder`/`AudioDecoder` in Safari 26. No WebRTC fallback planned;
  networks that block UDP fall back to a WebSocket (§6.6). Calls need WebCodecs audio and the
  `AudioWorklet` (`web_api::missing_for_calls`, checked by the page and the call module alike);
  a browser without WebTransport (Safari 26.0 to 26.3) calls over that WebSocket from the start, on
  an instance that offers it (#1227).
- `MediaStreamTrackProcessor` (raw frames from the camera/mic track) is missing in Firefox: fall back to
  an `AudioWorklet` for audio and `<video>` → `VideoFrame` for video there. Codec availability (e.g.
  Opus in `AudioEncoder`) is checked at runtime with `isConfigSupported()`; fallback is a WASM Opus
  encoder.
- The call's audio graph runs at Opus' 48 kHz. Firefox before 148 connects a microphone only to an
  `AudioContext` at its default device's rate (`NotSupportedError` otherwise, Mozilla bug 1674892),
  so with a 44.1 kHz headset the join failed there (#1721); the graph then runs at the browser's
  rate, and the call module resamples the capture to 48 kHz and the mix back (`GraphRate`).
- Firefox (140 to 159 at least) takes a second `configure()` of a running `AudioEncoder` without an
  error and keeps the first configuration's Opus bitrate and packet length, so the voice steps
  (#1893) and the FEC loss percentage never changed there; the call module resets the encoder
  before it configures it again (#1721). Without `navigator.serviceWorker` (Firefox with service
  workers turned off, as Tor Browser has it) the page runs without a worker rather than not at all.

### 6.2 E2EE: DAVE

- Discord's **DAVE** protocol (MLS-based group key agreement + per-frame encryption, reviewed by Trail of Bits).
- Rust implementation: crate **`davey`** (built on `openmls`, so it shares the MLS stack with chat). Reference: Discord's `libdave` (C++, MIT).
- Same code runs natively and compiled to WASM in the browser.
- No unencrypted fallback. Verification codes per call and per participant.
- The SFU sees RTP headers and an unencrypted audio-level header extension, never media payload.
- **Transitions (#1541, `davey` 0.2.0):** a commit or welcome doesn't switch keys by itself. Each
  member installs the new epoch's decryption keys, answers `dave_transition_ready` with the
  commit's `transition_id`, and switches its encryption key on the SFU's `dave_execute_transition`,
  which the SFU sends once every member is ready or gone, or before the next commit (Discord's
  opcodes 29/30, 23, 22). So no
  receiver misses frames at an epoch change. A client that hears no execution switches by itself
  5 s after the oldest transition it still waits for; the founding commit and clients from before (`join` without
  `dave_transition_mode: coordinated`) switch at once. There is no downgrade (opcode 21): the
  protocol version stays 1. Details and what the SFU can and can't do: e2ee.md §8, "Transitions".

### 6.3 SFU

- Forwards encrypted frames, never decodes.
- **Audio:** forward the 3–5 loudest speakers based on the audio-level header extension; in large calls nobody receives dozens of audio streams.
- **Voices on thin downlinks** (#1893 step 3, `sfu/src/audio_layers.rs`): with DAVE the SFU can't
  re-encode a voice for a receiver on a thin link, so a sender may send its voice twice: layer 0 as
  its own voice step says, and layer 1 at the thinnest step (12 kbit/s in 60 ms packets, about
  25 kbit/s on the wire instead of about 70). The SFU follows each receiver's downlink (estimate or
  fallback drain rate, and whether its voice is being lost): below 200 kbit/s, or with its voice
  lost, it takes the thin copies; back to the full voices once it stayed above 300 kbit/s for 5 s.
  While some receiver takes them, the SFU tells everyone (`thin_voice_wanted`), and senders whose
  own voice is full, whose uplink has room and whose others play long packets run a second Opus
  encoder on the same processed samples (`CallEngineEvent::ThinVoice`); without such a receiver the
  copy costs nothing. Each receiver gets one layer of each sender, the thin one only while it
  flows. Receivers order a voice by its RTP sequence number alone, and the layers count on their
  own, so the SFU renumbers each sender's voice per receiver: a switch goes on from the last number
  it got, gaps within a layer stay gaps (DAVE covers only the payload). Their jitter buffers already
  take packets of any length. The thin copy counts for neither the speaker selection nor the
  sender's upload voice check. A receiver whose downlink is thin (the probe at its join said so,
  or its estimate stayed below 200 kbit/s for 10 s) gets no video ("video paused for your
  connection") and no padding at all: probe bursts and video queued in front of its voices. Its
  voices are the probe instead: once they arrived without loss or delay for 3 s of speech it gets
  the full voices, once those did for another 3 s its downlink counts as recovered and video and
  the usual probing come back (seconds after the link came back). Lost voice on the way goes back
  to the thin voices, and each failed trial (or a relapse within a minute) doubles the wait for the
  next trial, up to 24 s. A recovered link that carried 500 kbit/s for 2 s with its voices clean
  proved its recovery: a later collapse is a new one and starts at the usual holds again (#2139). A web sender whose thin copy's encoder fails starts it again a second later.
- **Video:** simulcast (up to 4 layers) from each sender; the SFU picks the layer per receiver from its bandwidth estimate and viewport size ("last-N" for gallery view).
- **Layer limit (#978):** the SFU says in `joined` how many layers per track it takes
  (`maybe_max_simulcast_layers`, 4). SFUs from before say nothing and take 3: a client then plans
  its tracks within 3 (a 1080p camera sends 1080p, 720p and 360p, as before), and a publication
  planned before the SFU's answer goes out without its top layers, whose encoders pause. Clients
  from before read no limit, publish at most 3 layers and receive 4-layer tracks like any other
  (layers are chosen by size).
- **Keyframes:** the SFU asks the publisher for one when a receiver switches layers, (re)subscribes,
  or sends `request_keyframe` because it can't decode until the next one (a lost fragment, a frame
  that didn't decrypt, a failed decoder). Requests are rate-limited per receiver and track (1 s) and
  per track and layer (500 ms, `KeyframeRequestConfig`); a switch waiting for its keyframe asks
  again only after 2 s (a 1440p keyframe takes longer to encode and arrive on a slow machine, and
  every request meanwhile cost another one of 500 KB). A sender whose capture delivers nothing
  (a still screen) answers a keyframe request with its last picture after 150 ms, and screen
  shares send their last picture again about once a second while the screen doesn't change
  (`VideoSendConfig::maybe_idle_refresh`).
- **Lost video packets (#1762):** the SFU keeps the video datagrams it forwarded for about a second
  (per track and layer, bounded in count) and resends those a receiver names in a `nack`, to that
  receiver only, still DAVE encrypted and restamped for its bandwidth estimation. A receiver asks
  as soon as a gap in a layer's RTP sequence numbers (or a frame's fragment index) shows a packet
  missing, again after about one and a half round trips (measured on the answers), at most three
  times; complete frames behind a missing packet wait for it so the decoder gets them in order. A
  packet given up on is a loss as before: a keyframe is asked for. The SFU announces its window in
  `joined` (`retransmit_window_ms`); clients ask only SFUs that do, and older clients never ask.
  Resent bytes come out of a per-receiver budget (30 % of its downlink estimate, bursts of 64 KiB)
  and count in its estimate like any others, so a lossy receiver can't make the SFU flood its link.
  Audio isn't resent: Opus conceals losses and carries FEC, and a late frame couldn't be played.
- **Lost uplink packets (#2189):** a packet lost between a publisher and the SFU is lost for every
  viewer, and a still screen sends almost nothing after a slide change: one lost packet of the
  change held the old slide until a viewer's NACKs ran out and its keyframe request came back
  through the same uplink. The SFU follows the RTP sequence numbers of each layer someone receives
  (or is switching to) and asks the publisher at once for what a gap shows missing
  (`retransmit_requested`), with a viewer's rules: again after about one and a half of the
  publisher's round trips, at most three times. The publisher keeps what it sent for the window of
  `joined` and sends those packets once more, as they went out (still DAVE encrypted, numbered anew
  for its uplink estimate, within 30 % of it); the SFU forwards them like any, so every viewer gets
  them within a round trip of the uplink. A packet still missing after 300 ms (screen) or 500 ms
  (camera) is given up: the SFU asks the publisher for a keyframe of the layer, at most once a
  second per layer from this path and merged with viewers' requests (500 ms per layer), so a lossy
  uplink doesn't loop on keyframes. Settings: docs/operations.md.
- **Probe at the start (#1762):** right after a join or rejoin (and after a move to another path)
  the client sends a few short trains of padding to the SFU, and the SFU to the client (three
  trains of five 1000-byte datagrams, 150 ms apart, `TEAMCRAFT_SFU_PROBE_BYTES`). The spread of
  each train in the transport feedback is the narrowest link's rate (packet-train dispersion); the
  median of the trains, if at least 80 % of a train arrived, seeds the estimate at 95 % of it (as
  WebRTC does) and ends its fast start. A 1 Mbit/s mobile link is no longer overshot to almost
  3 Mbit/s before its first loss, and a fast one has its layers within a second instead of four.
  A new track that measures afresh ramps up from the start value as before (lower on a link the
  probe showed narrower), keeping of the probed estimate only what traffic carried: jumping to the
  probed rate sent a new share's keyframes of every layer into the link's queue at once. Nothing waits for it: audio and the first layers start as before. The
  SFU announces the bytes it takes in `joined` (`probe_bytes`); clients probe only such SFUs, older
  clients still get (and report) the SFU's trains. WebRTC probes with paced clusters at 3× and 6×
  the start rate instead; trains sent back to back need no pacer and answer in one round trip.
- **Probe before the call (#1959):** the web client measures its link already on the pre-join
  screen, and while a guest waits in a meeting's lobby, so the call starts on the voice step and
  video layers the link carries (#1893). It needs a **link probe ticket** (`POST
  /api/v1/calls/probe-ticket`): a JWT signed with the join tokens' key under its own audience
  (`teamcraft-sfu-probe`) and kind, bound to one device, with an id, at most 60 s long. A member
  gets one for any own active device; a guest only while waiting in, or let into, a meeting that is
  on and hasn't removed them. It names no call and creates no call state. A connection whose first
  message is `probe` with such a ticket gets the join's probe both ways and nothing else: no room,
  no roster, nobody is told; each ticket opens one session, which ends after at most 10 s. The
  result goes to the next join while it is at most 2 min old (a browser can't tell networks apart:
  the age alone decides) and replaces the probe at the join; otherwise, and on any failure, the
  join probes as before. Nothing waits for it. Native apps: #1969.
- **Layers that are sent (#921):** a publisher's uplink budget pauses its top layers; it tells the
  SFU which layers it carries (`uplink_layers`), and the SFU allocates no higher one. A layer that
  stops arriving while a lower one keeps coming (an older publisher, a failing encoder) is
  replaced for its receivers by the best lower layer that flows (`layer_stalled_after`, 1.5 s),
  until it is back. A publisher back from a lost connection hears `layers_needed` again, and
  sends every layer its new uplink carries until then. A viewer's tile whose video got no new
  picture for 3 s says so ("Video paused: weak connection").
- **Screen share:** separate session/stream, so a heavy share cannot degrade the call.
- **One screen share at a time:** a call has one screen share; cameras are not limited. The SFU
  decides, as it decides all media routing: when a device publishes a screen track, the SFU ends
  every other device's share (and its sound) under the room's lock, so of two shares started at
  about the same moment the request that reaches it last wins. The replaced device hears
  `screen_share_taken_over` (stream and who took over) before everyone sees its share unpublished;
  its client stops capturing and says "Bob is now sharing their screen, so your share ended".
  Viewers simply switch to the new share. A device that was away when it happened (reconnecting,
  or back without its slot) finds the takeover in its next `joined` and does not publish that share
  again, which would take it back; the SFU keeps the last takeover per device for the call. A
  device's own new share (another codec) replaces its earlier one without a takeover. Not kept
  across an SFU restart: a device that missed its takeover and then rejoins a restarted SFU
  publishes its share again, and the later of the two shares wins. Older clients read the event as
  unknown but still see their share unpublished, and their engine stops sending it.
- **Screen share quality** (`teamcraft_media::video::ScreenProfile`): two content modes, chosen per
  share (remembered): *detail* (default) keeps text sharp, up to 1440p at 30 fps; *motion* keeps
  smooth video, up to 1080p at 60 fps. The top layer's bitrate follows the pixel rate (about 0.06
  bit per pixel, 2 to 8 Mbit/s: 1080p30 about 4, 1440p30 about 6.6). A smaller source is never
  enlarged. Hardware encoders and the screen-content tuning of the encoders apply as for cameras.
  **4K** (#565) is a choice per share where the workspace policy allows it
  (`screen_share.max_resolution`, docs/admin.md §3.6): detail up to 4K at 30 fps, motion up to
  1440p at 60 fps, the top layer at up to 16 Mbit/s. The bandwidth estimator grows past its
  10 Mbit/s ceiling only up to what the sender (uplink) or the SFU (a viewer's downlink) declares
  it needs, at most 25 Mbit/s. Budgets: docs/performance.md.
- **Screen share policy** (#1733, `teamcraft_media::share_policy`): meetings share text, not games,
  so a detail share keeps its **resolution before its frame rate**. Its layers:
  - a **base** layer at about 480p (an integer fraction of the top, so a scrolled page moves by
    whole pixels: 480 lines of 1440p, 540 of 1080p and 2160p; 15 fps for detail) in H.264, which every device decodes, sent
    throughout;
  - a **middle** layer at half the picture where that is clearly larger than the base (from
    1440p), in the top's codec where every viewer decodes it, else H.264;
  - the **top** layer at the full picture, in the best codec the sender encodes well and some
    viewer decodes: AV1 or VP9 from a hardware encoder (WebCodecs `isConfigSupported` with
    `prefer-hardware` and `MediaCapabilities.encodingInfo`'s `powerEfficient`), AV1 from a
    software encoder only up to about 1080p and at 15 fps, else H.264. H.264 is a codec of its
    own, not a fallback: a device without a good AV1 or VP9 encoder sends its full picture
    (720p, 1080p, 1440p) in H.264, at the bitrate H.264 needs; AV1 layers get 60 % and VP9
    layers 80 % of it for the same picture (docs/performance.md). Software VP9 is never used
    (Chrome's mis-tagged the colour range, below).

  The capture track and the encoders carry `contentHint: "text"` for detail. Under **CPU
  pressure** (frames queued or skipped at the encoders, encode time against the frame interval:
  the encoder-load controller shared with cameras) a share steps down in this order: the top
  layer's frame rate (30, 20, 15, 10, 5 fps), the middle layer off, a top layer in software AV1 to
  H.264 at the same size, then the top layer's size step by step (2160, 1440, 1080, 900, 720
  lines in the capture's aspect, the longer side a multiple of 16), each at 5 fps, and only last
  the base layer alone: the 480p base is the floor for weak viewers, never the next step after the
  full picture. After a calm period it steps back up in reverse (size first, then the frame
  rate), waiting longer after each step up that didn't hold. A motion share drops its middle
  layer and size first and keeps its rate longest. On a **limited uplink** a share whose encoders
  follow the allocation sends its top layer at a share of its bitrate with the frame rate lowered
  in step (down to about 5 fps); where the uplink can't carry the top layer even so, the top
  steps to the next smaller size (one size per 2 s held), and back one size at a time once the
  uplink carried it whole for 10 s. While the encoders are overloaded, a held top layer doesn't step the size
  (#1846): a starved encoder's bursts read as a narrow link, and the CPU's steps already lower what
  is sent; stepping on both flapped the size every few seconds on a clean uplink. A change of size, codec or layer count publishes the share
  anew (viewers switch with a keyframe); a frame rate change reconfigures the encoders in place.
  The overlay's "Share policy" row says why the layers are what they are. The desktop's own
  encoders plan the same layers in H.264 and send them whole or not at all: each rate change
  rebuilds them with a keyframe, and a share's keyframe per step into a congested uplink lost
  slides (`screen_uplink_bursts`). A CPU ladder for them is a follow-up (#1777).
- **Layer codecs** (#1733): a layer may name a codec other than its track's
  (`VideoLayerInfo::maybe_codec`); the track's codec is its lowest layer's. Clients whose engine
  reads layer codecs say so with `join` (`MediaCapabilities::video_features`: `layer_codecs`;
  every engine with video decoders does); the SFU forwards a receiver only the lowest layers in
  codecs it decodes and, without that feature, only those in the track's codec. The per-viewer
  layer choice stays the bandwidth and viewport allocation: a viewer with AV1 and bandwidth gets
  the AV1 top, a constrained one or one without AV1 (a phone, an older client) the H.264 base,
  with no renegotiation. A receiver's decoder opens anew for the other codec at the switch's
  keyframe. `decodable_video_codecs` also names the codecs at least one viewer that reads layer
  codecs decodes (`decodable_by_some`); a sender encodes an AV1 layer only when someone does, and
  publishes the share's new layers in place of the old ones when its layers' codecs change (the
  same stream goes on, #2417: `PublishVideo` names the stream it `replaces`; receivers hear
  `video_published` for a stream they know and keep its tile). An SFU from before sends no
  `decodable_by_some`: the share then goes out in one codec, as below.
- **A browser that can't encode H.264** (#1793): `isConfigSupported` isn't trusted alone; a web
  client test-encodes one small frame per codec once per page (Firefox on Linux says yes to
  H.264 and then refuses every frame). Without H.264 it announces AV1 and VP9 (software VP9 only
  here) as its encoders, and its camera and its share's base layer go out in the first of AV1
  and VP9 that every viewer decodes, with the same layers. Where some viewer decodes only H.264
  (a phone, an older client), the track goes out in a codec some others decode: the sender is
  told once per call that not everyone sees its video, and a receiver that can't decode a track
  doesn't watch it, and its tile says why (`RemoteVideoTrack::is_undecodable`). Desktop apps
  decode H.264 and AV1 (where their page does), phones H.264 only.
- **Screen share on Android** (#1667): MediaProjection behind the system's consent dialog (per
  share; Android 14+ asks every time), taken by the ongoing-call foreground service as
  `mediaProjection`. A virtual display mirrors the screen into an `ImageReader` (RGBA) at the size
  `CallSession::start_screen_share` returns: the screen as it is turned, a detail share within the
  standard size turned upright (a portrait screen fits 1440x2560, not 1440 lines of height), at up
  to 15 fps and two layers, H.264 through MediaCodec. The core converts the pictures to I420; a
  still screen sends nothing new and the call repeats its last picture. Turning the screen restarts
  the share at the new shape on the same projection. Other apps' sound goes along through
  `AudioPlaybackCapture` (Android 10+; never the call's own playback, which uses the
  voice-communication usage, nor apps that opt out). The share ends with the projection (the
  system's indicator, the lock screen, another app's projection), the call, a move of the call or
  the process; a track the engine ends by itself turns `is_sharing_screen` off and the app stops
  capturing. Phones never ask for 4K. Screens with `FLAG_SECURE` (the app's own call screen with
  "Secure screen" on, banking apps) show black.
- **Screen share sound** (opt-in): the computer's playback without the call itself, as a second
  Opus stream per device (music mode, 64 kbit/s). The SFU forwards it to everyone regardless of
  the speaker selection. It is encrypted with the device's DAVE audio key, like the microphone.
  Capture: PipeWire on Linux (other applications' playback streams linked into our capture,
  ours and those of processes we started, like the WebView's helpers, left out), WASAPI process
  loopback excluding our process tree on Windows, and ScreenCaptureKit with
  `excludesCurrentProcessAudio` on macOS. The call's own sound never plays in the WebView; video and
  audio attachments (voice messages too) do (`media-src 'self' blob:`, e2ee.md §4.5), and on Linux and Windows the
  process-tree exclusion leaves those out of the share too. On macOS WebKit plays them in a helper
  process of its own, which `excludesCurrentProcessAudio` may not cover (not measured, #200). The Flatpak
  needs the PipeWire socket for this; apps/desktop/packaging/linux/README.md explains what that
  grants. "Mute all" by a meeting host also stops everyone's shared sound, at the SFU. The sender's echo canceller also
  gets the shared sound as far-end signal, so the microphone doesn't send it a second time.
- **Video effects** (background blur, background images, light correction) run on the sending device
  before encoding – the SFU only ever sees encrypted frames. Pipeline per platform: [PLAN.md](PLAN.md) §8.
- Bandwidth estimation: transport-wide feedback over the signaling stream + QUIC congestion signals.
- Codecs: Opus (audio, 48 kHz, DTX, in-band FEC planned for the measured uplink loss, §6.5); video H.264 everywhere, AV1 for detail screen shares where sender and every viewer support it (negotiated, see "Video codecs" above).
- The server tells the SFU directly who may join which call (roster + short-lived join tokens); clients never decide that.

### 6.4 Meetings

1. User schedules a meeting in TeamCraft's calendar editor; the meeting record (call, chat, invitees) and the calendar event are linked ([docs/calendar.md](docs/calendar.md) §6).
2. The apps show it in the organizer's and the invitees' calendars; the server writes no calendar of its own.
3. Invitations go out by e-mail as iMIP (RFC 6047): `text/calendar; method=REQUEST` + `.ics` attachment + join link. SMTP via `lettre`.
4. External invitees get a signed join token in their link → browser client → lobby → host admits → joins the DAVE group as "unverified guest".
5. RSVPs (`method=REPLY`) are processed by an inbox handler and shown in TeamCraft.

The meeting title, time and invitee list are **not** E2EE (they are in the e-mails; the apps mark meeting events as not E2EE). Meeting chat is.

### 6.5 Mobile networks and lost connections

A call must survive a phone moving from Wi-Fi to LTE, a laptop changing networks and the
short outages of a train ride. Two layers do that; the call only ends when both fail.

**1. Connection migration (native clients).** The client's UDP socket is bound to the wildcard
address, so after a network change its packets leave through the new route; quinn clients don't
pin a source address. On a reported network change (below) the client also moves the connection
to a fresh wildcard socket of the same family (`Endpoint::rebind`; IPv6 sockets are dual-stack):
quinn switches to a new connection ID and probes at once, which covers sockets the old network
took with it (an OS that invalidates them with their interface, a VPN coming up). `wtransport`
0.7.2 has no client rebind, so it is vendored with one (`crates/vendor/wtransport/VENDORED.md`).
The SFU allows migration (`allow_migration`) and validates the new path (QUIC `PATH_CHALLENGE`),
then sends there. The QUIC connection, the DAVE group, the RTP numbering and the jitter buffers
carry on; the call loses what was in flight during the switch. When the new network can't reach
the SFU at all from this connection, layer 2 takes over.

**Noticing a dead path.** Clients and the SFU send QUIC keep-alives every 2 s (mobile carriers drop
idle UDP NAT mappings after about 30 s, some after 20 s), with a 10 s idle timeout. The native
client watches the connection's received packet count (keep-alive answers count, so quiet calls
are covered): nothing for 5 s, or nothing within 2 s after a network change, means the path is
dead. Network changes come from the same signal the gateway reconnects on (the core's
`NetworkChanges`, one listener per platform): Android's default-network `NetworkCallback`, iOS's
`NWPathMonitor`, the desktop's resume from suspend and the webview's `online`/visibility events.
The desktop driver also looks up the local address the system would use toward the SFU once a
second, which catches a network switch without a wake-up.

**2. Rejoin.** The client opens a new connection with a fresh join token from `teamcraft-server`
and joins again. The SFU tells a lost connection (idle timeout, reset) from a deliberate close (the
client leaving, a host control) and keeps a lost participant's slot – audio stream id, published
tracks, subscriptions – for a grace period (default 30 s, `TEAMCRAFT_SFU_RECONNECT_GRACE_SECS`,
announced to clients in `joined`). Meanwhile the others see `participant_reconnecting`, not "left",
and the server's roster (and ringing) doesn't change. A join of the same device takes the slot back
(`participant_reconnected`), also over a connection the SFU still thinks alive, which is told
`connection_replaced` and closed. Each connection has its own session id, so the cleanup of an old
connection never touches the slot a newer one took over. DAVE re-keys: the group removes the lost
device at once and adds it again with a new key package (e2ee.md §8). The client keeps its RTP
numbering, own tracks, subscriptions and mute state, and reconciles everything else with the new
`joined`. After the grace period the slot is released as a normal leave and the client ends the
call ("connection lost"). Refused joins, removal or end by the host and `connection_replaced` are
final: they are never answered with a rejoin. A locked meeting still lets a device of its roster
back in.

**Several devices of one account.** A call's participants are devices, not users: the SFU's slots,
the server's roster and the DAVE group (one leaf per device, e2ee.md §8) are keyed by device, so a
phone can join while the laptop is in the call and leaving on one keeps the other in. Each device
has its own key package and call key binding, so no media key is shared between devices. A device
doesn't play the microphone of another device of its own account (the user is in the room with
it; playing it would echo), and a second device joins muted by default ("Join here too"). "Move
call here" joins and then sends `move_here`: the SFU closes the account's *other* devices in that
call with `connection_replaced`, which they treat as a final leave; it never touches another
user's device. The server's ringing already stops for everybody once any device of a callee joins.
A callee who declines ends it too: in a DM for everybody, in a group DM once everybody who was rung
declined; `call_update` says why (`ring_end`: answered, declined, busy, timed out), so the caller
hears and reads it (docs/notifications.md, "Declining").

**Mute indicator.** A device reports its microphone state with `set_muted` (after joining if it
starts muted, on every change, and again after a rejoin whenever it could differ); the SFU keeps it
per device and tells the others with `participant_muted`, and sends one for each muted device right
after `joined`. It is metadata for the tiles only: the SFU forwards audio exactly as before (a muted
client sends none). A person shows as muted when all their devices in the call are. Older clients
ignore the new messages.

Rejoin attempts back off exponentially (250 ms doubling to 2 s) with jitter (each pause between
half and all of its interval), so clients that lost the SFU together don't come back in lockstep.

**SFU restarts.** Rooms live in the SFU's memory. On SIGTERM (a restart, a rolling deploy) the SFU
ends every WebTransport session with a `CLOSE_WEBTRANSPORT_SESSION` capsule carrying
`SFU_GOING_AWAY_CLOSE_CODE` (what a browser reads as `closeCode`), then closes the QUIC connection
with the same application code, and exits after a
short drain (`TEAMCRAFT_SFU_SHUTDOWN_DRAIN_SECS`, default 2 s). Unlike its other closes, clients
answer this one with a rejoin, the first attempt after a random part of a second, then with the
back-off above within the grace period they learnt. The restarted SFU (at the same address)
creates the room again on the first join, and DAVE founds a new group as the others join. While
going away the SFU reports no leaves, so `teamcraft-server` keeps the call, its roster and its
ringing state; the new SFU's join reports change nothing there. A crash sends nothing: clients
notice the dead path after the stall timeout (5 s) and rejoin the same way. Host controls kept in
the SFU (locks, removals) start fresh; the server's meeting admission still applies to every join
ticket.

**Roster reconciliation** (#684). Join and leave reports alone can leave a device in the server's
roster for good: a report given up, a leave never sent while going away by a client that didn't
come back. So the SFU also reports its whole roster (`POST /api/internal/v1/calls/roster`) at
start, every `TEAMCRAFT_SFU_ROSTER_INTERVAL_SECS` (30 s) and right after a call moved between a
user's devices, in the same ordered queue as the join and leave reports. The server drops the
devices it lacks – at once, or, while the SFU has run for less than `[calls] roster_grace_secs`
(60 s, so it is fresh from a restart and its devices are rejoining), once they were missing that
long – ends calls left with nobody, and takes devices it never heard join as joins. Once an SFU has
sent a roster, none for `roster_timeout_secs` (120 s) ends every call. A restart of
`teamcraft-server` loses its in-memory calls but not the calls themselves: join tokens carry the
conversation id (signed), the SFU names it per call in its roster, and the server takes over the
calls it doesn't know – at start it reads the roster from the SFU (`GET
{sfu_control_url}/internal/v1/calls/roster`) before it serves, otherwise from the next pushed
roster. Nothing rings again, and the history entry written at the call's start is the one closed at
its end. Calls that ended here within `roster_grace_secs` are not taken over again. A failed read
at start is retried in the background (1, 2, 4, 8, 15, 30 s, until a roster came in), and the
first join token of a conversation without a call asks the SFU first (at most 1 s). Should a
token still name a new call id for a conversation the SFU runs a call for, the SFU puts the
device into the running room (one conversation, one room); its `joined` event names the call id
it is in, and the reports tell the server. A user can also clear their
own devices from a call at once ("Leave on all devices", `POST
/api/v1/conversations/{id}/call/leave`): the SFU closes them with `connection_replaced`, so they
don't rejoin, and the server drops them whatever the SFU answered.

**The roster on the clients** (#976). Clients keep the running calls of the user's conversations
from the `call_start`, `call_update` and `call_end` events; the call bar of a conversation ("Call
in progress", or "You are in this call on another device") shows while that roster lists its call.
Events can be lost for good: a gateway session the server forgot (a restart, the resume window
passed) starts afresh without the events in between, and a call the server lost in a restart ends
without any. So after every gateway connection, once caught up, and when the user comes back to the
app (its attention report turns attentive), the client reads the calls running in its
conversations (`GET /api/v1/calls`) and hands its call handling a `call_end` for each call the list
no longer has and a `call_update` for each one whose roster it missed. The roster is kept per
device: "on another device" shows only when another device of the user is in the call, not for
this device's own entry still listed for a moment after it left (a device knows its entry once it
joined a call; before that the user being listed counts).

**A 1:1 call ends for both** (#997). In a direct message, a call between the two people ends as
soon as one side is gone: hung up, the app closed, or dropped by the roster reconciliation above
(the SFU reports a lost device only after its reconnect grace period, so a short drop that
reconnects ends nothing). The server decides it, so every client behaves the same: when a leave
leaves one person in a DM call that had both in it (and didn't move into a meeting), it ends the
call, closes its history entry and sends `call_end` with `cause: one_side_left` to all devices of
both. Devices still in the call leave by themselves, play the hang-up tone (a synthesized status
cue, three beeps of the busy tone, following the user's call status sounds setting) and show
"Call ended" for a moment before the chat. The side that hangs up plays the same tone: the join
token says whether the call ends that way (`ends_when_one_side_leaves`), and a leave that ends it
(the other person in the call, none of the user's other devices) leaves the SFU at once and then
plays the tone. Five seconds after the end the server tells the SFU to disconnect devices still
left behind (an older app, one that missed the event), so its roster can't bring the call back. A
call taken over after a server restart learns its conversation's kind from the database and ends
the same way. The instance setting `one_to_one_call_ends_for_both` (admin.md §6.3, default on)
turns it off; group DMs, channel huddles and meetings run until the last person leaves, and so
does a DM call once it moved into a meeting.

**Browsers** can't migrate a WebTransport session to another network; when it closes, the
browser driver rejoins as above, spreading the first attempt when the session's close code
(`closed`'s `closeCode`) is `SFU_GOING_AWAY_CLOSE_CODE`. Where the browser reports the session's
received packets (`getStats()`), the SFU's keep-alives (every 2 s) prove the path alive. The page
can't see those keep-alives itself, and Safari's counts stay zero, so in every browser the
datagrams and signaling frames the page reads count too, and a session nothing arrived on for a
second sends `ping`, which the SFU answers with `pong` (outside the event numbering; older SFUs
ignore it, and a session whose SFU never answered is watched by counts only, so a quiet call isn't
taken for dead). Media alone never decides: a muted microphone, a camera that is off or a still
screen share are quiet, the answers keep them alive. Silence for the stall timeout, or no fresh
proof (a count after the baseline, an answer to a ping sent after the change) for 3 s after the
page reported a network change (the core's `online` / `visibilitychange` / `pageshow` signal),
counts as lost without waiting for QUIC's idle timeout; silence the page slept through (a timer
gap of 2 s or more) doesn't count. A network change while rejoining makes the next attempt due at
once. Closing or reloading the
tab closes the sessions in the `pagehide` handler: a leave, not a lost connection.

Every rejoin connects with what its own fresh join ticket names: the SFU's URL and, for a
self-signed certificate, its SHA-256s (`[calls] sfu_certificate_sha256`), so an SFU that restarts
with a new certificate is reached again once the server names it.

**Status sounds.** The user hears the state, like in phone calls: while this device rejoins, a soft
falling two-tone "du-dun" repeats every two seconds; a short rising two-tone says it is back, three
falling tones that the call was lost; a quieter "du-dun" plays once when someone else drops into
"reconnecting". The tones are synthesized in `teamcraft-media` (`call_cues`, no sound file, so the
same sound everywhere and nothing to license), peak at about −18 dBFS, below speech, and are mixed
into the call's own playback after the jitter buffers: they are never sent, they play even when
muted or deafened, and they take the call's audio route on every platform (Android: the call's
output stream and Telecom route – earpiece, speaker, Bluetooth; iOS: the active `playAndRecord`
session; desktop: the selected speakers; browsers: the call's AudioWorklet). The echo canceller gets
them as far-end signal, so the microphone doesn't pick them up. A device setting chooses all
sounds, only the own connection's, or none (desktop and web: Settings → Calls; Android and iOS:
Settings → Chats).

**Media on bad links.**

- Audio first: own video layers follow the uplink estimate (screen shares before cameras), keeping
  48 kbit/s for the microphone (more while the screen's sound is shared); a layer comes back with a
  15 % margin. The start estimate is a guess, so limits apply only after the estimator cut the rate.
  A new own track (a camera turned on mid-call) starts the same way: the uplink is measured afresh
  from at least the start estimate, as an estimate made while only sound went out says nothing
  about video (#935: one lossy moment had cut it below every camera layer, and nothing was sent).
  A track whose layers are all held back still proves its encoder with one unsent picture, so the
  start check doesn't take held-back pictures for a failing encoder.
- Estimates start fast: from the start value (and after measuring afresh) they triple per second
  until the first overuse or loss, then grow 8 %/s. The SFU measures a receiver's downlink afresh
  when it subscribes to a new track, so a viewer of a share started after a call of sound only gets
  the sharp layer within about five seconds instead of minutes (#941). A still screen sends little
  but keyframe bursts: while a sender sends less than half its estimate, the queue of its own
  burst doesn't end the fast start, and a screen share keeps its layers through a dip shorter
  than three seconds, at the SFU and on the presenter's uplink.
- Cameras on limited and changing links (#939): the ladder and its rules below, the same estimator
  on the uplink (client) and on each viewer's downlink (SFU).

  | Camera layer | Desktop, browser: 1080p camera | 720p camera (or capped at 720p) | Phones (2 layers, 800 kbit/s) |
  |--------------|--------------------------------|---------------------------------|-------------------------------|
  | 0            | 320×180, 94 kbit/s             | 320×180, 94 kbit/s              | half size, 200 kbit/s         |
  | 1            | 640×360, 375 kbit/s            | 640×360, 375 kbit/s             | full size, 800 kbit/s         |
  | 2            | 1280×720, 1.5 Mbit/s           | 1280×720, 1.5 Mbit/s            | –                             |
  | 3            | 1920×1080, 3 Mbit/s            | –                               | –                             |

  Bitrates are the encoders' targets; a busy camera picture comes out at about 80 % of them, and
  every layer keeps the camera's frame rate (resolution goes before frame rate). Desktop and
  browser cameras send 1080p where the camera has it (`video::camera_layers`, #967), at 30 fps;
  the user can cap what is sent at 1080p, 720p or 360p. A 1080p camera's fourth layer, 180p
  (#978), keeps a viewer whose link can't carry 360p in the picture: with three layers (360p the
  lowest) such a viewer got only the SFU's resume probes, about 15 frames every 5 s. The layers are planned for the first
  frame the camera delivers. VideoToolbox encodes cameras at a constant bitrate (browsers where
  WebCodecs has one): at an average bitrate it stopped spending bits on a calm picture, and a
  720p layer sent 155 to 306 kbit/s of its 1.5 Mbit/s. Screen layers keep the average bitrate (a
  still screen sends next to nothing), but VideoToolbox then encodes at a fixed quality and
  ignores the bitrate: a governor (`video_gstreamer::QualityGovernor`, #979) rebuilds a screen
  layer's encoder at a lower quality while it sends more than its bitrate (scrolled text) and at
  the full one again when the screen calms.

  *Estimator* (`teamcraft_media::bwe`): a queue building up (delay trend) cuts the estimate a
  step, to 85 % of itself; a queue that lasts 500 ms (the window the delivered rate is measured
  over) while more is sent than gets through cuts it to 85 % of what got through, as does loss
  above 10 % (to what got through less half the loss; only loss of packets sent after the last
  such cut counts, and the next such cut may follow 400 ms later: a link that lost its room is
  cut to it within a second, #1792); loss of 2–10 % holds it. Loss counts once the window reported
  30 datagrams, and the hold starts 2 % above the link's own loss (learned over 10 s, at most 5 %):
  hotel or train Wi-Fi loses 1–3 % in bursts, and a still screen's sparse second read one burst
  as more than 10 %, while the hold at 2 % stopped every regrowth (#2192). An
  application-limited sender whose path queues less than 150 ms over its fastest is cut from its
  estimate instead (by the loss, at most to half): what got through of it is its own rate, and a
  still screen's 3.5 Mbit/s fell to 190 kbit/s at one burst; with a queue (its estimate above the
  link's rate) it is cut to what got through, as any sender. GCC cuts to what got through at once, but a camera
  doesn't fill its estimate (layers in steps, keyframes): the queue of one keyframe cut it below
  its top layer. A burst's queue can last as long (a still screen's keyframe read by a slow
  machine), but nothing more is sent meanwhile: cut to what got through of it, a CI runner's
  screen share viewer stayed on the half-size layer (#946's test). During the fast start only such
  a lasting backlog (or loss) ends it, for every sender: the keyframes a new subscription starts
  with are sent far above the start estimate, and a slow receiver queues them. Growth is 8 %/s,
  and 50 %/s once the path showed no congestion for 2 s: simulcast grows in steps, so the next
  step is the probe. A probe that meets congestion doubles that wait (up to 4 s: at 32 s, a
  mobile link that swings every few seconds kept the estimate creeping at 8 %/s through a minute
  with room, #1792); once 10 % more than at the last congestion gets through, it is 2 s again. Before, a camera cut to its middle
  layer by a 500 kbit/s limit needed about 20 s back to 720p once the limit was gone.

  *Sender* (`uplink_layers`, cameras the call encodes itself: desktop and phones): after 48 kbit/s
  for the microphone, the top sent layer may be encoded at 50, 70 or 100 % of its bitrate; lower
  layers keep theirs (other viewers on weak links take them). A layer stops only when even half
  its bitrate doesn't fit, and the next lower one becomes the top one, at once. A lower share
  waits 1 s, a higher one 2 s (each change rebuilds the layer's encoder, which starts with a
  keyframe), and the way back up goes one step at a time, with a 15 % margin until the estimate
  covers everything. The estimate may grow to 1.15 × 1.1 times what everything takes (as at the
  SFU): capped at exactly that, every step cut (a keyframe's queue) took a screen share's sharp
  layer away once regrowing took longer than its 3 s hold. A step up undone within 4 s was a probe
  the uplink didn't carry: the next one waits 2 s, doubling up to 4 s, and 2 s again after a step
  that held (the estimate grows back within seconds after a cut, and every probe costs a keyframe
  and a moment of congestion; at up to 32 s a mobile link's minute of room was half over, #1792).
  Before, the top layer stopped as soon as its whole bitrate didn't fit: a 500 kbit/s uplink
  carried 320×180 at about 80 kbit/s, a 2 Mbit/s one 640×360 at 300 kbit/s. Where the encoders
  change their rate in place (the browser's WebCodecs, cameras and screen shares, and the iOS
  camera's VideoToolbox encoder, #1989, told through `EncodedVideoListener::on_camera_bitrate`,
  which also stops its encoding while none of it goes out), a lower share follows at once and a
  higher one after 0.25 s: a change costs no keyframe. A screen share's 3 s
  hold doesn't apply when the estimate is below 80 % of what its layers need: a keyframe's queue
  cuts it a step, to 85 %, while a link that lost its room cuts it further.

  *Uplink probes* (#1792, `teamcraft_media::rate_probe`): while the sender holds layers (or
  shares of them) back, it pads its uplink as the SFU pads a viewer's downlink (below), at most
  1.5 times what gets through now (1.25 after a cluster that fell short, 2 after two in a row that
  got through), every 1–2 s while they
  fall short and back to back while they get through. One that gets through lifts the estimate
  to its rate at once and the layers follow with the next feedback; one that falls short holds the
  estimate, so its own queue cuts nothing. Only towards SFUs that take padding (`probe_bytes`),
  never during the estimate's fast start or the probe at the start. Simulated on the test setup's
  LTE link (`ltevary.sh`: 1.2–2.1 Mbit/s swinging every 2–4 s, 10 Mbit/s for a minute, `tbf` with
  a 32 kB bucket and 150 ms of queue) with a 1440p share in the browser: its top layer 2.0 s after
  the room appeared, whole after 3.2 s, and back within the link 0.5 s after it went
  (`rate_probe::tests::uplink_on_lte`; before: see the pull request of #1792). On seeded links
  that fluctuate as a user's do (a walk around 1.7 Mbit/s, dips to 40 % for 1–2 s, handovers
  holding everything for 200–500 ms, 30–60 s of 9–18 Mbit/s every 60–90 s): the top layer within
  4 s of room appearing, sending within the link within 1 s of every dip, no video gap over
  200 ms outside handovers.

  *SFU* (`layers`): per viewer, its downlink estimate less 120 kbit/s for sound is the budget;
  the layer is the highest whose bitrate fits, at most the one the viewer asks for: the smallest
  that covers its tile (#927; the desktop too since #967), or the quality picked in the video's
  quality menu (#967). Down at
  once, up one layer at a time once the budget covered it with 15 % headroom for 2 s (0.5 s while
  the estimate is in its fast start: it only grows then, and the hold validates nothing; a screen
  share's viewer got the sharp layer 2 s after the estimate covered it). A camera drops to its
  lowest layer at once but is paused only once the budget stays below that for 2 s; a paused
  camera is tried again at its lowest layer 2 s later, then 4 and 8 s apart (it was every 5 s:
  a CI runner's viewer saw no picture for 5.3 s after its link's estimate collapsed). Other
  viewers of the same camera are not affected.

  Before a step up the SFU checks that the viewer's downlink carries it (`rate_probe`, #994,
  #1792): the estimate grows while the link isn't full, and switching to the next layer to find
  out stalled the picture of a viewer whose link couldn't take it (a 250 kbit/s viewer of a 1080p
  camera: gaps of 2.6–5.2 s every few seconds). The SFU sends a cluster of three trains of padding
  datagrams (1000 bytes each) on a stream it never assigns, one per 100 ms timer tick, sized so
  that what it forwards anyway plus the padding is the rate in question; receivers report their
  arrival like any datagram's and drop them (every client does, also those from before). A link
  that carries the rate drains each train before the next; one that doesn't queues the excess, so
  the last train waits longer than the first (more than 25 ms: short), and lost padding is short
  too. Until #1792 a single burst's spread was the measure: a token bucket in front of the link
  (Linux `tbf`, an LTE cell's grant) lets tens of kilobytes through at once, and a 3 Mbit/s link
  with a 32 kB bucket showed five times its rate. A cluster probes at most 1.5 times what the
  viewer gets now (1.25 after one that fell short, 2 after two in a row that got through; the
  estimate of a viewer whose layers don't
  fill it says nothing about the link): a cluster at the whole step of a 1440p share from 2 Mbit/s
  overflowed a mobile link's buffer and took video with it. One that gets through lets the step
  follow 0.5 s after the estimate covers it, and after the fast start raises the estimate to its
  rate (during it, jumping ahead switched a screen share's viewer to the sharp layer before the
  presenter's own uplink carried it), and the next cluster follows at once; one that falls short
  holds the estimate at most at its rate (never below what keeps the current layers), forgets
  what earlier ones showed, and the next one waits 1 s, then 2 s. Clusters also go out before
  the estimate covers a step, so a link that got better is found within seconds. Their queue and
  loss don't count as congestion. A cluster may lose a tenth of its datagrams, the link's own loss
  (#2191): an overflowing link loses its whole excess, and on hotel Wi-Fi one lost datagram made
  every cluster fall short. Receivers that send no feedback switch up as before. After
  (`weak_downlink`, laptop): every frame 180p, longest gap 150–200 ms (8 runs in parallel). On
  the simulated LTE link of `ltevary.sh` (2–3.5 Mbit/s swinging, 25 Mbit/s for a minute) a 1440p
  share's viewer gets the top layer 3.1 s after the room appears and is back on 720p 0.6 s after
  it goes (`a_viewer_on_lte_follows_the_link_within_seconds`); on seeded fluctuating downlinks
  (around 2.8 Mbit/s, 15–30 Mbit/s windows) within 2.9 s and 1.2 s
  (`a_viewer_follows_a_fluctuating_downlink_within_seconds`).

  Measured (`bandwidth_limits` in the SFU's test suite: real SFU, a 720p camera with sensor noise,
  a bottleneck with a 250 ms queue; OpenH264, laptop, release build):

  | Scenario                              | Before (3 runs)                           | After (6 runs)                     |
  |---------------------------------------|-------------------------------------------|------------------------------------|
  | Uplink 500 kbit/s                     | 320×180, ~75 kbit/s, 33.8 dB              | 640×360, 200–350 kbit/s, 35.8 dB   |
  | Uplink 2 Mbit/s, after 500 kbit/s     | 320×180 or 640×360, at most 300 kbit/s    | 720p 2–9 s after the step          |
  | Uplink limit lifted                   | 720p 6 s later, or not within 10 s        | 720p already                       |
  | Uplink drops to 500 kbit/s            | longest stall 0.2–0.3 s                   | longest stall 0.3–1.0 s            |
  | Viewer's downlink drops to 500 kbit/s | longest stall 2.2–3.4 s, then 320×180     | 0.6–1.0 s, then 320×180 or 640×360 |
  | Viewer's downlink limit lifted        | 640×360 after 1–2 s, 720p not within 14 s | 720p after 2–9 s                   |
  | The other viewer                      | 720p throughout                           | 720p throughout                    |

  (dB: luma PSNR of the picture as a large tile shows it, a lower layer scaled up to 720p.) A
  sudden drop stalls a little longer than before: the top layer keeps its share for the hold
  until the estimator's cut to what got through. While a limit stays, the next layer is tried
  now and then (the probe: 2 s apart at first, then up to 4 s; padding first where the SFU takes
  it), which can hold the picture up for up to a second. Not yet: browsers' cameras don't adapt their bitrate (WebCodecs would need
  a reconfigured encoder per change); the shares aren't told to the SFU, which allocates by the
  layers' full bitrates.

  *Send queue* (#1218, `teamcraft_media::send_queue`, client uplinks and the SFU's link to each
  receiver): QUIC keeps what its congestion window doesn't let out in its datagram buffer, oldest
  first, and sends it whatever comes after. After a sudden drop that buffer (quinn's 1 MiB,
  seconds at the new rate) could fill with the old layer, and the lower layer's keyframe went out
  behind it. Now QUIC gets a datagram only while what it holds takes it less than 50 ms at its
  current rate (congestion window per round trip), at least 4 KiB (`quic_send`): a keyframe's
  burst on a fast link goes to QUIC at once as before, a collapsed window on a narrow link holds a
  few packets. The rest waits in a queue in front of it: audio first; a frame whose start waited
  250 ms is dropped whole, a frame that started is sent to its end (a narrow link's keyframe takes
  longer); a keyframe drops what waits of its chain before it (its layer on the uplink, its whole
  stream on a receiver's downlink, where the SFU switches layers); 1 MiB at most. A drop leaves a
  gap in the transport sequence numbers like a loss. A fixed small QUIC buffer instead (4 KiB),
  or 20 ms, starved a 1440p share's 450 KB keyframes on a loaded machine: handed over a few
  packets at a time, they looked like a queue to the presenter's estimator, which cut the share's
  sharp layer. A client's engine also paces its own video onto the uplink at twice its estimate,
  at most 200 ms behind (`uplink_pacer`, #2465): handed to QUIC at once, a still screen's slide
  or sharp keyframe (100–180 KB) lost its tail in a home router's 250 ms queue on an uplink with
  room for the share, and the voice next to it, which held the video for the voice. Packets are
  numbered for the estimator when they leave the pacer, so its wait is no delay or gap on the
  path. Voice, probe padding and the direct path go unpaced.
  How old the limited viewer's picture gets after the drop to 500 kbit/s, until the lower layer
  shows (`bandwidth_limits`, eight runs in parallel on a laptop, 14 to 16 drops each; medians in
  brackets):

  | Build and link    | Before             | After              |
  |-------------------|--------------------|--------------------|
  | Release, uplink   | 0.9–1.8 s (1.1 s)  | 0.95–1.9 s (1.1 s) |
  | Release, downlink | 0.85–1.7 s (1.1 s) | 0.85–1.7 s (1.0 s) |
  | Debug, both       | 0.8–2.1 s (1.2 s)  | 0.9–1.7 s (1.0 s)  |

  On these links QUIC's window mostly keeps up and the bottleneck (the test's 250 ms queue) holds
  the old layer instead, so the queue changes little here; it bounds what QUIC holds where the
  window collapses below the link (loss on a real path), as the deterministic model in its tests
  shows (the lower layer 0.12 s after the switch instead of 1.3 s). What is left:
  about half a second until the estimator cuts, then the bottleneck's queue, which the old layer
  filled (QUIC's window still has the old rate for a few round trips). The lower layer's first
  keyframe waits behind it or is lost there, and the next one comes up to a second later (the
  keyframe request intervals). Asking again at once after a switch doesn't help: the queue
  hasn't drained yet, and the interval is used up (tried: up to 2.2 s). On the uplink the layers
  after the cut take about 90 % of the link, so its queue drains slowly.
- Large frames: a frame of more than 255 fragments (a 1440p keyframe of text is about 450 KB)
  carries the fragment extension's long form (16-bit index and count, up to 4096 fragments); the
  short form stays for every other frame. Before, such keyframes could not be sent, and the top
  layer of a text-heavy share never arrived (#941).
- Screen content in OpenH264 uses timestamp-based rate control planned for 5 pictures a second: a
  screen changes a few times a second, and planned for 30, keyframes of text starved the pictures
  after them.
- Opus in-band FEC is planned for the measured uplink loss (5 % floor, 30 % cap; the native encoder
  and WebCodecs' `packetlossperc`). Native receivers recover a lost packet from the next packet's FEC
  data; WebCodecs can't, browsers conceal.
- Jitter buffer: an outage drains it and it re-buffers to its target depth; a backlog that arrives
  in a burst after a handover is skipped down to the target once it persists for half a second,
  instead of adding its length as latency for the rest of the call.

| Platform | Network change                             | Migration | Rejoin            | UI while rejoining               |
|----------|--------------------------------------------|-----------|-------------------|----------------------------------|
| Android  | core signal (`NetworkCallback`)            | yes       | yes, engine token | "Connection lost, reconnecting…" |
| iOS      | core signal (`NWPathMonitor`)              | yes       | yes, engine token | "Connection lost, reconnecting…" |
| Desktop  | core signal (wake, webview) + route lookup | yes       | yes, core token   | header status, tiles dimmed      |
| Browser  | core signal (`online`, visibility) + stats | no        | yes, page's token | header status, tiles dimmed      |

Tests: deterministic ones drive the SFU's rooms and real call engines in memory (lost connection,
grace expiry, takeover, a lossy uplink) and the native client over loopback through a UDP relay
that changes its address (migration) or drops everything (rejoin). Real radios:
[docs/manual-tests/call-handover.md](docs/manual-tests/call-handover.md).

### 6.6 Networks that block UDP

Calls prefer UDP to the SFU's QUIC port (default 3478: the STUN/TURN port Teams, Zoom and WebRTC
services use, so restrictive networks often allow it already; 443/udp is taken by the proxy's
HTTP/3). Some corporate, hotel and guest networks block UDP or everything but 80/443 over TCP. There
the call runs on a **WebSocket fallback**: one TLS connection on 443 (and a second one for the own
voice, below), through the same kind of reverse proxy as the gateway. Setup and what an existing deployment has to change: docs/operations.md.

**Why a WebSocket.** Decided on these findings (2026-11):

| Option                   | Finding                                                                                                                                                                                                                                                                                                                                                                                                                                                                                               | Verdict    |
|--------------------------|-------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|------------|
| WebTransport over HTTP/2 | `wtransport` 0.7 has no HTTP/2 at all, and no maintained Rust server does. The draft is still a draft (draft-ietf-webtrans-http2-15, July 2026). MDN's data list `WebTransport.supportsReliableOnly` only from Chrome 157 and Firefox 158, which says the API exists, not that the session works, and older browsers would be left out. **Reliable-only sessions have no datagrams**, so media would need our own framing on a stream anyway. Reverse proxies don't pass its extended CONNECT either. | No         |
| TLS over raw TCP         | Browsers can't open raw TCP, so the web client would stay without calls                                                                                                                                                                                                                                                                                                                                                                                                                               | No         |
| TURN over TCP/TLS        | Needs ICE, i.e. WebRTC – ruled out by §6.1                                                                                                                                                                                                                                                                                                                                                                                                                                                            | No         |
| WebSocket                | Every browser and every proxy that carries the gateway; `tokio-tungstenite` is already in the tree; native clients and the browser share one path and one framing. Costs TCP's head-of-line blocking, handled below                                                                                                                                                                                                                                                                                   | **Chosen** |

**How it works.**

- **Framing** (`teamcraft_proto::FallbackFrame`): each WebSocket message is a kind byte and what QUIC
  would carry: a JSON signaling message, or a media datagram as is, or a close with QUIC's close code.
  The engine and DAVE don't know the difference. The SFU reads the same datagram and RTP headers, so
  it **still never sees media payload**. Nothing of DAVE or the key handling changed.
- **The SFU** (`crates/teamcraft-sfu/src/fallback.rs`) serves plain HTTP on a TCP listener of its own
  (`TEAMCRAFT_SFU_FALLBACK_BIND`: `127.0.0.1:8082` by default, for a proxy on the same machine,
  and `[::]:8082`, dual stack, in the container image, whose proxy is another container); TLS
  terminates at the proxy. A
  session on it is a participant in the same `Room`, behind the same `ParticipantLink` trait.
- **First-frame auth is the same code**: both paths call `server::admit`. The first frame has to be
  `join` with a join token, verified against the server's key, under the same join timeout and
  per-address pre-join limit. The SFU has no DPoP on either path: a DPoP-bound sign-in token (#1184,
  #1195) is checked by the server's REST API when it issues the join token, which is short-lived and
  names the call and the device; gateway and rendezvous relay check their proofs because they take
  the sign-in token itself in their first frame. The join token never travels in a URL.
- **The token in the upgrade, too** (#1297): clients offer `Sec-WebSocket-Protocol: teamcraft-call,
  teamcraft-join.<token as base64url>` (the one header a browser's `WebSocket` can set), the SFU
  verifies the token before it upgrades and answers with `teamcraft-call` alone, so the token isn't
  echoed. An invalid token gets `401` and no upgrade; the `join` that follows has to carry the same
  token, and goes through `admit` as before. Clients from before #1297 send no header and are still
  let in, under a shorter limit (below).
- **Choosing the path** (`call_resilience::connect_preferring_quic`): QUIC starts first. Only if it
  hasn't connected after `ResilienceConfig::fallback_after` (3 s) or failed does the fallback start
  next to it, and whichever connects first wins; nothing is sent before that. So a network where
  QUIC works never opens a socket and joins as fast as before, and a slow QUIC isn't punished. The
  choice lasts one call. A rejoin within a call that is on the fallback starts both at once; a new
  call always tries QUIC first.
- **Back to QUIC** (#1309): a network that blocks UDP now may not later (the VPN went away), and a
  call on the fallback moves back without a rejoin, which would re-key DAVE twice and count against
  the join pace. Every `joined` carries a random secret of its session (`switch_secret`, 32 bytes),
  which goes out only over that session's own connection. While on the fallback and in the call,
  native clients, and browsers that have WebTransport (#1338), try QUIC about every 60 s (±20 %,
  doubling up to 5 min after failed tries, `ResilienceConfig::quic_retry_interval`). A QUIC
  connection that opens sends `switch` with the secret instead of `join`. It goes through the same
  pre-join limits and timeout as a join, but its token isn't checked again and it takes no turn of
  the join pace; the SFU finds the session by the secret's first 8 bytes and compares the whole
  secret in constant time (`sfu/src/switch.rs`), and a secret works once and only while its session
  runs. `Room::switch_link` then swaps the participant's connection: slot, tracks, subscriptions and
  DAVE leaf stay, nobody hears of it, and the old connection's end is no leave and no loss any more.
  The session's signaling queue and its event numbering move along (`signaling::SignalQueue`): the
  old connection sends what was queued before the move, closes with `SFU_SWITCHED_CLOSE_CODE`, and
  hands the queue to the new one, which numbers on. The SFU answers `switched` (not an event) first
  on the new connection, and reads the old one up to 5 s more for what the client sent before it
  knew. The client sends everything on QUIC from `switched` on, reads the fallback up to its close
  and only then the new connection, so the engine's event sequence has no gap; then it closes the
  fallback, its jitter buffers go back to QUIC's, and the uplink is measured afresh. No `switched`
  within 2 s, a refusal, or an SFU from before (it answers anything but `join` with "expected join",
  after which the client stops trying for the call) leave the call on the fallback. A fallback that
  breaks before its close is a loss as any other, and the call rejoins. A QUIC connection the SFU
  may have moved the session to in that moment (a try still under way, or one whose answer is late)
  is kept open like the lost one until the rejoin is back in the call: closing it would read as a
  leave, and the rejoin would be a fresh join (#1338). Moving from QUIC to the fallback without a
  rejoin is not done: a broken QUIC path rejoins. In the browser (`call_web/switch_back.rs`) a try's
  session carries a generation of its own, which isn't current: after `switched` its datagrams go to
  the engine at once, while its signals and its end wait for the fallback's close; then it becomes
  the current session without `rejoin`. A late `switched`, or the fallback's close before it, still
  moves the call.
- **Head-of-line blocking** (`fallback_queue::MediaQueue`): a lost TCP segment holds up all that
  follows. In front of each socket, on the SFU and in the native clients, a queue bounded in bytes
  (1 MiB) and age (300 ms) drops the oldest video first and audio last; audio overtakes video. A
  dropped datagram leaves a gap in the transport sequence numbers, so the bandwidth estimators react as
  to a lost QUIC datagram. The SFU's socket buffer is small (128 KiB, and at most 16 KiB of it not
  yet sent, `TCP_NOTSENT_LOWAT`), since what is inside can't be dropped; a browser can't drop what it
  buffered, so it stops adding at 64 KiB of video or 256 KiB of audio (`bufferedAmount`). Video is
  dropped by frames (#1845): a dropped datagram takes the rest of its layer with it up to the next
  keyframe, queued or still to come, and the SFU asks the publisher for that keyframe; a frame
  missing a fragment, and every delta after it, can't be shown anyway.
- **The own voice on a connection of its own** (#1979): the queues above order what waits in front of
  a socket, but not what TCP holds once it is written. With a camera on, a lost segment of its video
  held up the voice behind it until TCP resent it: voice reached the SFU in bursts 250–750 ms late,
  and listeners heard it concealed. So right after the join the SFU hands a fallback session a random
  secret (`audio_socket`, 32 bytes, not an event, only over that session's connection). The client
  opens a second WebSocket to the same address, with the same join token in the upgrade, whose first
  frame is `attach_audio` with the secret, and sends its own audio datagrams there from then on; its
  voice waits only for its own losses. The SFU finds the session as it finds a switch's
  (`sfu/src/audio_socket.rs`: the first 8 bytes pick the entry, the whole secret is compared in
  constant time), and a token shown at the upgrade must be the same device's in the same call. The
  secret stays good while the session runs on its connection, so an audio connection that broke can
  attach again, and a later one ends the earlier one. On the SFU the audio connection is no session:
  no slot, no DAVE leaf, no events. It carries datagrams to its session's task and nothing else
  (anything else ends it), holds a place among the call's connections (`max_connections`; when none
  is left, the voice stays on the session's connection), and ends with its session, its move to
  QUIC included. The client sends audio there only while it is up and, in the browser, while it holds
  under half a second of audio (`bufferedAmount`); otherwise, and with an SFU from before (which sends
  no secret), the audio goes on the session's connection as before. The upload pacer then counts only
  what goes on the session's connection. The SFU's audio toward the client stays on the session's
  connection, ahead of video in its queue and paced around it.
- **The voice connection is marked for the voice queue** (#1989): the native apps mark the packets
  of the audio connection DSCP Expedited Forwarding (`teamcraft-net` `traffic.rs`, `IP_TOS` /
  `IPV6_TCLASS`), the session's connection stays unmarked (it carries video, RFC 8837). A home
  router's Wi-Fi (WMM) and many office switches serve it first; the Internet beyond mostly clears
  the mark, and the TLS proxy in front of the SFU starts a connection of its own, so only the hops up
  to the proxy see it. Browsers have no API for it.
- **QUIC's voice gets a connection of its own, marked too** (#2141): one QUIC packet may bundle
  voice and video, and quinn marks nothing per datagram; worse, quinn-udp 0.5 hands every
  datagram's TOS / traffic class byte to the kernel in a control message (`IP_TOS` /
  `IPV6_TCLASS`) that holds only the ECN codepoint and takes the place of any DSCP set on the
  socket. So a QUIC session gets an `audio_socket` secret after its join (and after a switch from
  the fallback) as the fallback's does, and the native apps open a second QUIC connection to the
  same SFU address that starts with `attach_audio`; the own audio datagrams go there while it is
  up. Its socket (`teamcraft-media` `marked_udp_socket.rs`, behind the vendored wtransport's
  `Endpoint::client_with_socket`) sends with plain `sendto` after setting the socket's byte to EF
  above the ECN codepoint quinn chose for that datagram (`TrafficClass::tos_byte`), so ECN keeps
  working; receiving stays quinn-udp's. Both families: `IP_TOS` for IPv4 and IPv4-mapped peers,
  `IPV6_TCLASS` for IPv6 (not on iOS, where socket2 has no option: unmarked). Unix only (Linux,
  Android, macOS, iOS); Windows ignores `IP_TOS` from applications, so there the voice stays on the
  session's connection. Browsers ignore the secret. On the SFU the connection is no session either:
  once attached it gives up its pre-join slot (one per session; a later attach ends the earlier one)
  and ends with its session. A network change moves it to a fresh marked socket together with the
  session's connection; when it breaks it reconnects with backoff while the audio goes on the
  session's connection; a close by the SFU (session ended, refused, replaced, going away) ends it,
  and the session's next connection brings a new secret. Considered and not taken: a wrapping
  socket on the session's own connection (it would mark video too) and per-datagram marks in
  quinn (no API; it would mean patching quinn-udp).
- **An upload that collapses** (#1889, `voice_congestion.rs`, `quic_send.rs`): 5 Mbit/s to
  120 kbit/s fills the bottleneck's queue with the video sent for the old rate. The voice
  connection's window never falls below 24 KiB (Cubic above it), enough for a full voice across a
  round trip of seconds, and its datagram buffer holds about 200 ms of voice, oldest dropped first:
  with Cubic alone its window fell to two packets per two-second round trip, and the voice waited
  in QUIC after the queue had drained. The session connection's queue hands QUIC only what QUIC
  drains while it holds a backlog, not what its stale window per round trip suggests. Once the
  voice guard calls it a collapse (voice stuck in a queue, or lost for a second), the camera stops
  at once (not after its 5 s pause hold), what waits of it in the queue is dropped, no lost video
  is resent, and the voice goes to its thinnest step: the bottleneck drains at what the link
  carries less what is still sent.
- **Pacing to the drain rate** (`fallback_pacer`, #1810): behind the SFU's socket sit the kernel's and
  a reverse proxy's buffers, megabytes that TCP fills as fast as it is given media; on a link that
  dips to 1.5 Mbit/s that was seconds of video with the voice and pings behind it, until the
  client's silence watch gave the session up. The SFU writes video no faster than the connection
  drains, measured end to end with a ping every 250 ms: the bytes written between two pings over
  the time between their answers, and the round trip above its smallest as what waits on the way
  (over 120 ms: the rate drops below what got through; under 60 ms: it grows by 12 % per answer).
  A run of up to three late answers between answers in time is a stall, not a backlog, and its cuts
  are undone (#1845): on a link with 1–2 % loss, TCP recovers a lost segment by its retransmission
  timer at a low rate (too few segments in flight for a fast retransmit), about once a second, and
  each such stall had ratcheted the rate down to its 300 kbit/s floor on a link of several Mbit/s.
  Audio, signaling and pings aren't held back, but video waits for what they took. The same rate
  is the connection's downlink for the layer allocation (`Forwarder::set_link_capacity`), so the
  layers step down within a second of a dip and back up within seconds after it. The transport
  feedback's estimate doesn't cap it there: over TCP the queue's drops look like loss and the
  bursts like a growing delay, and no probe runs (draining is the proof). Audio jitter buffers go from 60 ms to 160 ms on this path
  (`JitterBufferConfig::for_fallback`).
- **Bounds and hostile peers:** a limit on connections in a call, the message size limit, a write
  timeout that drops a peer that stopped reading, the idle timeout, and everything rooms enforce. A
  lost connection gives up its slot at once, and only its place in the call waits for the reconnect
  grace period. Frames from the network go through a parser with hostile-input tests and a fuzz
  target (`call_fallback_frame`).
- **Before the join**, anybody can connect, so those connections get limits that can't touch anything
  else: a cap of their own (128), 3 s for the upgrade, 16 per address (an IPv6 /64 counts as one)
  in a limiter apart from QUIC's. A connection whose upgrade showed a valid token leaves these at
  once: it takes its place among the connections in a call and counts against its device (2 unjoined
  per device), with the join timeout for its `join`. One without a token has 3 s for its `join`
  (`TEAMCRAFT_SFU_FALLBACK_FIRST_FRAME_TIMEOUT_MILLIS`) instead of the join timeout. `X-Forwarded-For` counts only from the listed trusted proxies. A
  flood costs new fallback joins while it lasts, not a running call or a QUIC session. A client
  turned away after the upgrade counts that as a failed attempt: it retries with backoff and jitter
  until the grace period ends, so a full SFU isn't hammered and the call doesn't end. Someone with
  many addresses but no token can still fill the 128, each for at most 3 s of upgrade plus 3 s to
  the `join`; with `TEAMCRAFT_SFU_FALLBACK_REQUIRE_UPGRADE_TOKEN=1` (once every client sends the
  header) for the 3 s of the upgrade alone. That still blocks new fallback joins while it lasts, not
  a running call or a QUIC session: what is left is a slow-request flood on the HTTP upgrade, which
  the reverse proxy in front is the place to limit.
- **Rejoin loops re-key.** A member with a valid token who connects, joins and drops in a loop would
  make the group re-key each time, on QUIC as here. The SFU paces joins per call and device in one
  place for both transports (`server::admit`, `rejoin.rs`; e2ee.md §8, "Joining too often"), and
  clients pace their own rejoins when the network keeps dropping (`RejoinPacer`) (#1227).
- **Residual risk of TLS:** the socket verifies the SFU with the platform's trust store (or the
  browser's). `sfu_certificate_sha256` applies to QUIC only, since a browser's WebSocket can't pin,
  so an explicit `sfu_fallback_url` on an SFU pinned by hash loses that pin. A TLS-intercepting
  middlebox with a trusted root (a company's, typically) can read the join token, the signaling and
  the RTP headers on this path, and replay the token until it expires, within 60 s by default. That
  gets it into the call's signaling, not into the media: DAVE keys are bound to device identities,
  so media stays protected and an unknown device shows as such. QUIC has the same exposure unless
  pinned.
- **Liveness:** the SFU pings each second, which keeps proxies from closing a quiet call. Native
  clients count frames as they count QUIC packets, and browsers use the pings they use on Safari.
  A TCP connection can't migrate: after a network change it goes silent and the call rejoins.
- **Round trip** (the video stats' `maybe_rtt_ms`): a WebSocket doesn't measure one, so native
  clients number their own WebSocket pings, which the SFU's WebSocket answers, and time the answers;
  browsers can't send WebSocket pings, so on this path the page sends its signaling ping every
  `ResilienceConfig::round_trip_interval` (2 s) and times the SFU's answer. Both smooth it as TCP
  does (`RoundTripTimer`). It includes waiting behind what TCP still has to send, which is what the
  call feels.

The UI says "Limited network, call quality may be lower" for as long as the call is on the fallback.

**Measured** on a shaped loopback with two native clients and the SFU, 30 s, 192 kbit/s of test video
and Opus audio (`scripts/sfu-no-udp-test.sh -- quality::`). Audio is frames reaching the engine, not
played; latency is the video frame's, from the sender's engine to the viewer's, one way:

| Link (per direction) | Path     | Audio arrived | Video arrived | Latency p50 | Latency p95 |
|----------------------|----------|---------------|---------------|-------------|-------------|
| Loopback             | Fallback | 99.7 %        | 96 %          | 5 ms        | 19 ms       |
| Loopback             | QUIC     | 99.7 %        | 97 %          | 1 ms        | 1 ms        |
| 40 ± 10 ms, 1 % loss | Fallback | 98.5 %        | 95 %          | 136 ms      | 228 ms      |
| 40 ± 10 ms, 1 % loss | QUIC     | 96.6 %        | 14 %          | 87 ms       | 120 ms      |
| 60 ± 20 ms, 3 % loss | Fallback | 97.6 %        | 94 %          | 212 ms      | 517 ms      |
| 60 ± 20 ms, 3 % loss | QUIC     | 92.9 %        | 1 %           | 243 ms      | 261 ms      |
| 40 ms, 1 Mbit/s      | Fallback | 98.0 %        | 95 %          | 257 ms      | 355 ms      |
| 40 ms, 1 Mbit/s      | QUIC     | 98.4 %        | 95 %          | 98 ms       | 100 ms      |

So: about 50 to 250 ms more latency, more on loss, as TCP's nature would have it. The fallback's video
counts look better than QUIC's on a lossy link only because the SFU's QUIC path reacts to loss by
pausing this test's unadaptive video; real encoders adapt, so don't read this as the fallback being
better. A call through a real reverse proxy (nginx, without TLS, on loopback) works with the same
numbers; on a poor link the proxy's own buffers come on top, which isn't measured.

### 6.7 Direct media for 1:1 calls (#127)

A call between two devices can carry its media on a direct path between them instead of through
the SFU: less latency (one hop instead of two, often within one city or one office) and no SFU
bandwidth. The SFU stays in the call the whole time: it carries the signaling and the DAVE group,
and it is the relay the media falls back to at once when the direct path fails. The design follows
Tailscale's NAT traversal ("How NAT traversal works"), with the SFU in the role of DERP: endpoint
discovery through our own servers, simultaneous open, optional port mapping, and the relay as the
path that always works. No hosted coordination service, no STUN or TURN server of a third party.

**Who may.** Direct media shows each side's IP addresses to the other (e2ee.md §8.4), so it is a
signed workspace policy (`direct_media`, admin.md §3.16) and a setting of each user:

| Policy (`direct_media.mode`)  | Direct media between                                           |
|-------------------------------|----------------------------------------------------------------|
| `off`                         | nobody: every call goes through the SFU, as before             |
| `same_organization` (default) | two members of this instance; guests and external people never |
| `everyone`                    | any two participants, guests included                          |

Each user can turn it off for themselves ("Connect directly in calls", Settings → Calls, synced
setting `calls.direct_connections`, on by default). Each device decides for itself from the policy
it verified, its own user's setting and the standing of the other side (a member is somebody whose
DAVE key binding verifies against an identity this device pinned as a member of the instance; a
meeting guest's binding is a guest link's identity and never counts as a member). A device that
doesn't allow it sends no offer and ignores the other side's: one "no" is enough. The server can't
turn it on for anybody: it can only drop offers, which leaves the call on the SFU.

**When.** Only while the call has exactly two devices, both on a native app (desktop, Android,
iOS). Browsers can't: WebTransport only connects to a server, and there is no WebRTC (§6.1), so a
call with a browser stays on the SFU. A third device joining ends the direct path (media goes back
to the SFU before the new device gets its welcome); when it leaves again, the two may go direct
once more. Calls on the WebSocket fallback (§6.6) try too: their direct path is UDP of its own, and
where UDP is blocked it simply never connects.

**Endpoint discovery.** Each device opens one more UDP socket for the direct path (dual stack,
`[::]`), and a QUIC endpoint on it that is client and server at once. Its candidates:

- *host*: the addresses of its interfaces (IPv4 and IPv6; not loopback, not link-local, not
  multicast), with the socket's port;
- *reflexive*: the address the SFU sees: the endpoint makes a short QUIC connection to the SFU from
  the same socket (`reflect`, with the session's secret as for `attach_audio`), and the SFU answers
  with the address it came from. Behind a NAT with endpoint-independent mapping (most home routers,
  many carrier NATs) that is also the address the peer can reach;
- *mapped* (desktop): a port the router maps on request. When the socket opens, the device asks its
  default gateway with PCP and NAT-PMP and searches for a UPnP-IGD router, all at once; the first
  mapping granted is the candidate (`teamcraft_media::port_mapping`). It is asked for 20 minutes,
  renewed at half its lifetime and removed when the socket closes, so a crash leaves it behind for
  at most that long. A router's answer is untrusted: only the exact answer to the request counts,
  and an external address the other device couldn't reach (private, carrier-grade NAT, loopback)
  is never offered. Where no router answers, the next try waits a minute, doubling up to 15. It
  runs only while the direct path does, so "Connect directly in calls" covers it;
- *IPv6 pinhole*: IPv6 needs no mapping, but a router's stateful firewall drops what nobody inside
  asked for. When the socket's IPv6 address is global, the device asks the IPv6 default router of
  that address's interface with PCP for a pinhole to the socket (a MAP request with the own
  address as the client, RFC 6887 §11.1), renewed, retried and removed like the mapping. The
  pinhole is for the host candidate already in the offer; a router that translates the address
  (NPTv6) names its outside address, which is offered as a mapped candidate. An answer must name a
  global unicast IPv6 address (2000::/3). Once the other device's offer is in, the pinhole is
  narrowed to its IPv6 candidates with PCP FILTER options (RFC 6887 §13.3), replaced in one
  request when its offer changes; a router that refuses them keeps the open pinhole (e2ee.md,
  "What a hostile router can do").

At most 8 candidates, deduplicated, IPv6 first (no NAT in the way, usually).

**Hard NATs.** A NAT with endpoint-dependent mapping gives the socket a new public port for every
destination, so the reflexive candidate (the port toward the SFU) is useless to the other device.
Where the SFU has a second port that only reflects (`TEAMCRAFT_SFU_REFLECT_BIND`, told to each
session with its `audio_socket` secret as `reflect_port`), the device reflects on both ports from
the same socket: the same address twice is an *easy* NAT (or none), two different ones a *hard*
NAT. The offer says which (`nat`) and carries a random probe token (`probe_token`). When exactly
one of the two devices is behind a hard NAT, neither has a mapped port, and the easy side has an
IPv4 reflexive address, they probe as Tailscale's "How NAT traversal works" describes (birthday
paradox): the hard side opens 256 extra sockets, each sending small punches (12 bytes) to the easy
side's reflexive address, so its NAT maps 256 ports toward the easy side; the easy side sends probes with the hard side's token from its direct path socket to random
ports of the hard side's address, 200 a second, at most 2048 per round (≈ 99.97 % to hit one of
the 256). The first probe that arrives tells the hard side which socket its NAT opened toward the
easy side: its QUIC endpoint moves to that socket and dials the probe's source, which the easy
side's own probes opened. The punches go at the start and a second later with a TTL of 3, enough
for the own NAT and a carrier NAT behind it but not to reach the easy side's NAT: a punch that
arrived there first would hold the port pair, and a Linux NAT without a firewall in front (many
routers run Linux) then sends the easy side's probe to that very port from another port, which the
hard NAT drops, and keeps that other port for every later probe. A third punch at 4 s goes with the
system's TTL, for hard NATs further away (company networks). A connection stops the round; a round without a hit ends after 12 s and
the next waits 30 s, doubling up to 5 minutes, at most 3 rounds in a call (only the device's own
network change starts over, never the other device's offers). Probes and punches go only to the
address the SFU itself sees the other device's call connection come from: the SFU adds it to each
relayed `direct_offer` (`observed_ip`), and a device takes part only when the offer's reflexive
address is that one, so a member can't aim the other device's probing at somebody else's host. Two hard NATs, a device that can't tell its NAT, or an
SFU without the second port: the call stays on the SFU.

**Offers.** A device sends its candidates in a `direct_offer` to the other device through the SFU.
The offer is end-to-end encrypted and authenticated (e2ee.md §8.4): XChaCha20-Poly1305 under a key
the DAVE group exports for the direct path (label `TeamCraft-v1 direct path`, the epoch's exporter,
so only the two members of that epoch can read or write it), with the call, epoch and both device IDs
as associated data. Inside: the candidates, the SHA-256 hash of the endpoint's ephemeral self-signed
certificate, and a counter that orders offers of one epoch. The SFU only relays: it passes an offer
on only while the room has exactly two devices and only to the other one, bounded in size
(`MAX_DIRECT_OFFER_BYTES`, 2 KiB) and rate (`direct_offer_burst`, `direct_offers_per_second`). A
device sends a new offer after each DAVE epoch change (the key changed), each network change and
each new reflexive address.

**Simultaneous open.** With both offers in hand, each device dials every pair of its own socket
and the peer's candidates (IPv6 pairs first, a new pair every 50 ms) and accepts at the same
time. A QUIC Initial going out is also what opens the own NAT for the answer, so whichever side's
packets get through first opens the path for both. Before it dials the other device's reflexive and
mapped IPv4 candidates, a round sends each a 4-byte *opening punch* with a TTL of 3 (past the own
NAT and a carrier NAT, never as far as the other NAT) and dials them 500 ms later: a Linux NAT
without a firewall of its own keeps a connection-tracking entry for a packet from outside that
arrives before its device sent anything there, and gives the device's own packets to that address
another port, which the other NAT drops. With the punch the own NAT's entry is there first. Where
the socket's TTL can't be set, no punch goes out (a full-TTL one would cause the very entry) and the
round dials at once; NATs with endpoint-dependent mapping ("hard"
NATs) don't let either through, which is what birthday probing is for (above). Each side checks the other's certificate against the hash in its offer
(mutual pinning), so a path to anybody who didn't send the offer is refused. When both directions
connect, the connection the device with the lower device ID accepted wins; the other is closed (the
device whose accepted connection would lose keeps dialing after it, so both end on the same one).
A round starts over when the other device's offer brings new addresses (its reflexive address
usually comes a moment after its first offer). The dialing ends after 5 s without a connection, and starts again after a network change or a new offer,
with a backoff (2 s, doubling, up to 60 s) after paths that failed.

**Switching paths.** The direct path proves itself before it takes media: pings every 200 ms on
its connection, and it is *up* once it answered for 1 s without a loss. Then the device sends its
media there and tells the SFU (`direct_path` with `is_active: true`); the SFU stops forwarding the
peer's media to a device only while *both* say so, so neither side can cut the other off. Any sign of
trouble goes back at once: three lost pings in a row, 600 ms without anything from the peer, an
error on the connection, a network change. The device then sends to the SFU again (the SFU forwards
the moment either side says `is_active: false`) and, for a second, on both paths, so the receiver
misses nothing during the switch: its jitter buffer drops the copies by RTP sequence number. Media
on the direct path is the very datagram the SFU would have received, DAVE encrypted the same way:
the path never changes what is encrypted or how. QUIC migration keeps the direct connection across
a change of the device's address where the peer can still reach it; otherwise the device falls back,
sends a new offer, and the pair upgrades again when the new path is up.

**Video.** One layer per track on the direct path, the one the receiver takes and the direct
connection carries. The receiver tells the sender, on the direct connection, which of its tracks it
takes up to which layer (`wants`: the same as its subscription at the SFU, sent on a change and
again every second, since datagrams may be lost); the sender puts each wanted track on the best
of those layers that fits its budget for the direct connection (a screen share first) and makes a
keyframe on it whenever the layer changes. The budget falls at once when the connection shows
congestion (loss above 5 % of what was sent, a round trip 150 ms over its shortest, or the video's
send queue dropping what waited too long) and grows by 8 % a second while it keeps up, which also
tries the next layer up; after a congestion it holds for 2 s, doubling with each one in a row (up to
30 s). The direct layer goes through a send queue of its own (`QuicSender`, §6.2), so the voice on
the same connection waits behind at most 50 ms of video in QUIC. A receiver's keyframe asks for a
track the direct path brings go to the sender there too (`keyframe`, at most one every 500 ms per
track at the sender), and so do its NACKs (`nack`): the sender keeps what it sent of the direct
layer for the retransmission window, as for the SFU, and sends what is still kept once more
within the same kind of budget, so a lost packet costs a round trip of the direct connection, not a
keyframe. Control messages on the direct connection (pings, `wants`, `keyframe`, `nack`) are QUIC
datagrams whose first byte has the datagram version 3, which no media datagram
has; they come only from the other device of the call (the connection is pinned to its
certificate) and are still checked for size and count.

**Status.** The call's connection details show "Direct" or "Through the server" (no badge on the
call screen itself: the path is an implementation detail, the privacy choice is the setting).

**What goes where.** The direct path carries the voice and the shared screen's sound (layer 0,
without the transport sequence number, whose numbers would mix with the SFU's in the receiver's
feedback) and the video's direct layers (made without a transport sequence number, so the SFU's
uplink estimate never counts them). The audio also keeps going to the SFU: its speaker selection
and voice guard watch it, and it is forwarded again the moment either device reports its path
down, without waiting for the sender. While both devices report the direct path up, the SFU
forwards neither one's audio to the other (`direct_path`, `Forwarder::is_direct_pair`); while both
report that it carries the video as well (`media: audio_and_video`), it forwards none of their video
to each other either, leaves the other device out of each publisher's `layers_needed` (so a track
only the other device watched isn't sent to the SFU at all) and out of its downlink allocation.
When either says otherwise, the SFU switches the two back to their layers at keyframes it asks
for. A third device, a lost connection or a rejoin makes it forward again until the devices report
anew. A receiver drops the SFU's copy of a voice while the direct path brought that voice in the
last 100 ms (the SFU renumbers voices per receiver, so the copies can't be told apart by number),
and of a video track while the direct path brought it in the last 2 s (the copies may be different
layers, which mustn't mix in one decoder).

**Across an SFU reconnect.** A lost SFU connection (a network change, an SFU restart, a rolling
deploy) doesn't take the direct path down with it. While the device holds its DAVE group for a
resume (e2ee.md §8, "Short reconnects"; at most 30 s after the loss), the pair, the socket and the
direct connection stay, and as long as the path's own pings pass, the voice goes on over it both
ways: encrypted in the held group, sent on the direct path alone, and played only when it came the
direct way (`CallEngine::is_direct_bridge_open`), only to the device the held group was shared with,
and only while the trusted devices, fetched again every 5 s meanwhile, still have it. Video pauses
until the resume (keyframes are
asked for then). After the resume both devices tell the SFU again that their path carries the media
(the SFU forgot the reports with the suspension) and offer again, so an offer that went out while
either was away isn't lost, and a path that died meanwhile is dialed at once. When the group isn't
resumed (the SFU restarted, or the device was away too long), the path ends with it and comes back
with the new group's offers.

**Devices added mid-call.** A device that joins the call but isn't in the call's roster (added to
the conversation during the call) makes the app fetch the conversation's verified devices again
(e2ee.md §8.2); the same fetch brings the verified policy and the standing of each device afresh
(`teamcraft_core::Client::refresh_call_trust`), by the same route as at the start, so the new device
may go direct in this call. A device the fresh view doesn't place stays an outsider.

**State of the implementation.** In place: the policy and the user setting, the encrypted offer
(`teamcraft_crypto::direct_path`, the exporter in the vendored `davey`), the wire messages, the
SFU's relay with its limits, `reflect` and the `direct_path` rule for audio and video, the client's
decision, path-switching, layer and budget logic (`teamcraft_media::direct_path`, sans I/O), and the
native call engine's direct path (`teamcraft_media::call_native::direct`: the socket, the dual-role
QUIC endpoint with mutually pinned certificates, the reflection over the same endpoint, offers,
dialing rounds, pings, the switch of the audio, the video's layers and queue), port mapping (PCP,
NAT-PMP, UPnP-IGD; desktop, Android and iOS, where UPnP's multicast search needs an entitlement the
app doesn't have, so PCP and NAT-PMP ask), PCP firewall pinholes for IPv6, the opening punches,
the SFU's second reflection port, hard NAT detection and birthday probing. The desktop, Android and iOS apps pass the verified policy, the user's setting
and the standing of the call's devices (`teamcraft_core::workspace::call_peer_standing`); the
phones have the setting in Settings → Chats, and iOS declares its local network use. The connection
details ("Stats for nerds") show the media's path. Measurements: docs/performance.md, "Direct
media" and "Direct media through NATs" (the success rate per NAT type).

### 6.8 Which microphone and speakers a call uses (#986, #2706, #2708)

The user picks a microphone and speakers, or "System default" (the default for everyone), before a
call, in it or in Settings; the pick is **remembered** on this machine (a device preference with
the device's id and name, not synced). What the call **uses** follows from the remembered choice
and what is connected and working right now, the same way on the desktop (macOS, Linux, Windows)
and in the browser, as Zoom's "Same as System" and Meet do:

| Situation                                                   | The call uses                     | The user sees                                                     |
|-------------------------------------------------------------|-----------------------------------|-------------------------------------------------------------------|
| Remembered "System default"                                 | The system's default at open time | "System default (AirPods)" selected                               |
| Remembered device connected                                 | That device                       | It selected                                                       |
| Remembered device not connected (off, away)                 | The system default                | "System default (…)" selected; "AirPods isn't connected. Using …" |
| Remembered device listed but silent (with another computer) | The system default, after ~7 s    | "AirPods isn't responding, so … is used instead."                 |
| The device in use disconnects mid-call                      | The system default, at once       | "AirPods was disconnected, so … is used instead."                 |
| The remembered device comes back (also mid-call)            | That device again                 | "Using AirPods again" [Undo]                                      |
| Another device comes mid-call                               | Unchanged (or the new default)    | "Jabra is connected. [Use it]", or "Now using … (system default)" |

- A device that isn't there or doesn't work never makes a join fail or stay silent, and the
  user never has to leave and join again. The remembered choice is kept (Settings shows "AirPods
  (not connected)") and used again when the device is back, as the operating systems do with a
  headset; only a pick changes it (Undo on "Using AirPods again" picks what the call used
  before). A new device is never switched to over an explicit choice, only offered.
- One implementation, in the shared UI (`teamcraft_ui::calls`): `audio_in_use` decides from the
  current listing; `CallState::follow_audio_devices` puts the call on it and keeps the remembered
  id and name up to date; `audio_device_change` names what a new listing means (returned, gone,
  default moved, appeared). The member's app runs it on every listing and preference change, the
  pre-join screen also for a guest's page. A listing that names nothing yet (a browser before
  permission) keeps the remembered id.
- Devices are matched by id, then by exact name (a Bluetooth headset may come back under another
  id; a browser's "Default - …" stand-in never matches): cpal's device id on the desktop
  (CoreAudio's device UID, PipeWire's node name, the WASAPI endpoint id) and
  `MediaDeviceInfo.deviceId` in the browser (stable per origin).
- The system default is resolved when a stream opens, never from a stored list: cpal asks the
  platform for its default device then, the browser opens `getUserMedia` without a device id. The
  pre-join screen lists the devices when it opens and when the window gets the focus back; during
  a call the desktop lists them on PipeWire's word or every few seconds, the browser on
  `devicechange`. A call on the default follows the system's default changes (#986).
- **Windows' communications device** (#2708). Windows keeps a second default, the device it uses
  for calls (the `eCommunications` role; headsets often set themselves as it). On Windows the
  desktop and Chrome both list it under the id `communications`, and the menus offer it after
  the system default as "Communications device (Jabra Evolve)". It works like "System default":
  remembered as the role, resolved when a stream opens (the desktop asks Windows through
  `teamcraft-desktop-native`, as cpal knows only the default role), and followed when Windows
  moves the role mid-call (the listing names another device: the call opens it again). Elsewhere
  it isn't listed, so a remembered one stands in with the system default. "System default"
  stays the default choice for new users on Windows too.
- **A listed device that doesn't work.** macOS keeps listing a Bluetooth headset that is off or
  connected to another computer or phone, and opening it succeeds but no sound ever comes. The
  desktop's audio supervisor (`audio_supervisor`) reopens a stream that stalls or breaks; on a
  chosen device, after two failures in a row (about seven seconds for a device that never
  delivers) it opens the system default instead and reports `AudioDeviceStandIn`. The UI marks the
  device as not responding for this session (until it leaves the listing and comes back, the
  system makes it its default, or it is picked again) and says so. The macOS voice-processing
  unit stands in the same way.
- **macOS automatic switching** (AirPods moving between the iPhone and the Mac) stays the
  system's job: when the AirPods come to the Mac, macOS makes them its default, and a call on
  "System default" follows (#986); a call with the AirPods chosen uses them again then, also
  after they were marked as not responding. When they leave for the phone, the call goes on the
  default (gone from the listing: at once; still listed but silent: after about seven seconds).
- Below the UI the media layer is also the safety net for a listing that is behind: a chosen
  device it can't find opens the system default instead (`audio_device::open_or_default`, for the
  call and the pre-join level meter; `NotFoundError`/`OverconstrainedError` in the browser, which
  asks again without a device id).

## 7. Clients

| Platform              | Shell                                           | Notes                                                                                                                                                                                                                                                         |
|-----------------------|-------------------------------------------------|---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| Windows, macOS, Linux | Tauri 2 + Leptos                                | Media engine and crypto in the Rust core, not the webview (WebKitGTK media on Linux is unreliable). Windows runs on WebView2 with Credential Manager, Media Foundation / Windows Graphics Capture and WASAPI (docs: apps/desktop/packaging/windows/README.md) |
| Web                   | Leptos → WASM, served by `teamcraft-server`     | Members and guests; WebTransport + WebCodecs                                                                                                                                                                                                                  |
| Android               | Kotlin (Jetpack Compose) + Rust core via UniFFI | FCM or UnifiedPush; Jetpack Telecom for calls → Android Auto calling + messaging                                                                                                                                                                              |
| iOS                   | Swift (SwiftUI) + Rust core via UniFFI          | Notification Service Extension, CallKit (→ CarPlay), shared App Group keychain                                                                                                                                                                                |

All logic (sync, crypto, storage, search, media) lives in the shared Rust core. Mobile uses native shells
instead of Tauri mobile because the Notification Service Extension, CallKit and Android's Telecom /
Car App integration need native targets.

**Several accounts** (#214, desktop first). The desktop app holds accounts on several servers, one per
server origin, and isolates them by that origin: tokens, DPoP key and the database and backup keys
in the sealed file of local secrets are items named by it, and each server's store, media cache and
upload staging live in a directory of their own. One account is active and runs the core; the
others keep their session and are asked for their unread counts (`GET /unread`) for a badge.
Switching reloads the webview, so no state of one account stays in its memory. Removing an account
deletes its items and directory and re-keys the sealed file. A `lock_server` policy allows one
account, on the managed server (docs/operations.md, "The lock with several accounts"). Web, Android
and iOS still hold one account.

## 8. Repository layout

Monorepo. Deployment configuration lives in a separate private `teamcraft-deploy` repository.
Third-party code patched into the dependency graph is in `crates/vendor/`. Planned, not built yet:
`teamcraft-vault` (optional trusted vault node: compliance archive, file text extraction) and
`teamcraft-pbx` (telephony and AI hotline, [docs/telephony.md](docs/telephony.md)).

| Path                                | Kind   | WASM | Purpose                                                                                                                                      |
|-------------------------------------|--------|------|----------------------------------------------------------------------------------------------------------------------------------------------|
| `crates/teamcraft-proto`            | lib    | yes  | API, gateway and SFU signaling types (serde)                                                                                                 |
| `crates/teamcraft-client-api`       | lib    | yes  | The shared model and rules of all apps: view models, backend traits and pure rules on them (grouping, notices, links); the core builds on it |
| `crates/teamcraft-crypto`           | lib    | yes  | MLS (openmls), identity/device keys, content keys, key bag, rendezvous, attachment crypto                                                    |
| `crates/teamcraft-media`            | lib    | yes  | RTP packetization, jitter buffer, DAVE (davey), simulcast layer logic                                                                        |
| `crates/teamcraft-net`              | lib    | yes  | Network helpers of clients and server: the retry policy, Happy Eyeballs, DSCP marking                                                        |
| `crates/teamcraft-db`               | lib    | no   | Postgres access (sqlx, compile-time checked queries), migrations                                                                             |
| `crates/teamcraft-ops`              | lib    | no   | Helpers of the server binaries: container health probe (`healthcheck` subcommand), graceful shutdown signal                                  |
| `crates/teamcraft-core`             | lib    | yes  | Client state, sync, local store (SQLCipher), search (tantivy + shared encrypted segments), notification rules                                |
| `crates/teamcraft-ffi`              | lib    | no   | UniFFI bindings of `teamcraft-core` for Swift and Kotlin                                                                                     |
| `crates/teamcraft-uniffi-bindgen`   | bin    | no   | Generates the Kotlin and Swift bindings from the built `teamcraft-ffi`                                                                       |
| `crates/teamcraft-desktop-native`   | lib    | no   | The desktop shell's native OS calls that need `unsafe`, behind a safe API                                                                    |
| `crates/teamcraft-server`           | bin    | no   | REST API, gateway, auth, permissions, presence, MLS delivery, push, calendars, CalDAV, SMTP                                                  |
| `crates/teamcraft-sfu`              | bin    | no   | WebTransport SFU                                                                                                                             |
| `crates/teamcraft-bridge`           | bin    | no   | Integration bridge: local webhooks/log ingestion → E2EE messages, builds index segments                                                      |
| `crates/teamcraft-import`           | bin    | no   | Imports the history of another chat system, end-to-end encrypted ([docs/import-slack.md](docs/import-slack.md) and siblings)                 |
| `crates/teamcraft-notetaker`        | bin    | no   | AI notetaker: a call participant that transcribes through OpenRouter and posts a summary ([docs/e2ee.md](docs/e2ee.md) §8.2)                 |
| `crates/teamcraft-recorder`         | bin    | no   | Recorder bot: a call participant that records its conversations' calls ([docs/e2ee.md](docs/e2ee.md) §8.3)                                   |
| `crates/teamcraft-bot-runtime`      | lib    | no   | What the bots share: configuration, enrollment, join tickets, gateway, liveness, texts                                                       |
| `crates/teamcraft-ui`               | lib    | yes  | Leptos UI (desktop + web)                                                                                                                    |
| `crates/teamcraft-web-bundle`       | bin    | no   | Build step of the web client: splits the app's wasm into lazily loaded chunks                                                                |
| `crates/teamcraft-web-calls`        | lib    | yes  | The web client's calls, a module loaded after sign-in                                                                                        |
| `crates/teamcraft-web-voice`        | lib    | yes  | Browser voice decoder with Opus FEC, in a worker                                                                                             |
| `crates/teamcraft-web-segmentation` | lib    | yes  | Browser person segmentation for background effects, in a worker                                                                              |
| `crates/teamcraft-web-sqlite`       | lib    | yes  | SQLite for the browser store: the crates `teamcraft-core` uses on wasm32                                                                     |
| `crates/teamcraft-web-sw`           | lib    | yes  | The Rust half of the web client's service worker (Web Push)                                                                                  |
| `crates/teamcraft-push-sql`         | lib    | yes  | The service worker's push code with SQLite, loaded for a store that moved to SQLite                                                          |
| `apps/desktop`                      | Tauri  | no   | Windows, macOS + Linux shell, native audio                                                                                                   |
| `apps/ios`                          | Xcode  | no   | App + Notification Service Extension                                                                                                         |
| `apps/android`                      | Gradle | no   | App                                                                                                                                          |

## 9. Milestones

See [PLAN.md](PLAN.md#roadmap).

## 10. Decisions and open questions

Decided:

- Business chat in the Mattermost / Slack / Teams mould; no federation
- License AGPL-3.0-or-later (as CalCraft and Fluxer); reuse of AGPL code (e.g. Threema's
  AGPL-3.0-only rendezvous protocol) is allowed
- S3-compatible storage for blobs; Postgres for metadata and ciphertext
- Desktop for Windows, macOS and Linux; iOS and Android are part of v1
- Search via encrypted shared index segments (e2ee.md §10)
- OIDC provider on a separate server attests identity keys (e2ee.md §3.1)
- Telephony directly on SIP trunks of any provider; no Asterisk, no Twilio
- Monorepo + separate private deploy repository
- Browser calls without WebRTC: WebTransport + WebCodecs are available in all current browsers incl.
  Safari 26.4 (§6.1)

Open:

- Further E2EE questions: [docs/e2ee.md](docs/e2ee.md) §14
