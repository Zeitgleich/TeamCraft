# TeamCraft – End-to-end encryption design

Goal: **WhatsApp-level usability.** Users never see keys, passphrases or "verify this session" dialogs
during normal use. Everything is encrypted end to end anyway, because the server runs on a VPS we do
not trust.

Status: design draft.

## 1. What users experience

| Situation                         | What the user does                                                              |
|-----------------------------------|---------------------------------------------------------------------------------|
| First login ever                  | Log in (OIDC), then "Create passkey" (Face ID / Windows Hello / fingerprint)    |
| Second device (laptop + phone)    | Log in on the new device → tap **"Approve"** on the old one (or scan a QR code) |
| Lost all devices                  | Log in → unlock with passkey                                                    |
| Lost devices *and* passkey        | Ask IT: they recover the account (§6.3) or reset its encryption (§6.7)          |
| Joining a channel                 | Click "Join"                                                                    |
| Notification on the phone         | Nothing                                                                         |
| Colleague gets a new laptop       | Nothing                                                                         |
| Someone's identity really changes | Sees a banner "Max's security key changed"                                      |

There are no "unverified session" warnings for normal device additions, because every device is
cross-signed by the user's identity key (§3). Comparing verification codes is optional, like in
WhatsApp or Threema.

The changed key shows as a banner in the conversations with that person on desktop and web, and
under Settings > Security on the phones. When an app notices the change, and what accepting it does,
is in §3 ("A changed identity key").

## 2. Keys

| Key                                                | Owner                         | Purpose                                                                |
|----------------------------------------------------|-------------------------------|------------------------------------------------------------------------|
| **Identity key** (Ed25519)                         | user, all their devices       | Signs device keys. Its fingerprint is "the user" for other clients     |
| **Device key** (Ed25519 + X25519)                  | one device                    | MLS credential, signs messages, receives key transfers                 |
| **MLS group state**                                | each device, per conversation | Key distribution (see §4)                                              |
| **Conversation content keys** (XChaCha20-Poly1305) | conversation members          | Encrypt message bodies and history; rotated on member removal          |
| **Index keys**                                     | conversation members          | Encrypt shared search index segments (§10)                             |
| **Key bag**                                        | user                          | Identity key, content and index keys, encrypted with the backup key    |
| **Backup key** (random 256 bit)                    | user                          | Encrypts the key bag; itself wrapped by passkey, devices, org recovery |
| **Push key** (random 256 bit)                      | one device                    | Shared with the server; hides push metadata from Apple/Google          |

Not part of end-to-end encryption, listed so every key is in one place: the server's **settings key**
(`[secrets]`, random 256 bit) encrypts the SMTP and CalDAV passwords admins enter in the console
before the server stores them (XChaCha20-Poly1305 under an HKDF-derived key, the setting's name as
associated data; `teamcraft-crypto::server_secret`). The server holds both key and plaintext; the
key only keeps the passwords out of database dumps and backups ([admin.md](admin.md) §6.2).

## 3. Identity and devices

- On first login the client generates the identity key and one device key, signs the device key with
  the identity key and uploads the public parts.
- The server stores *public* identity and device keys. It cannot add a device on its own: a new device
  key is only trusted by other clients if it carries a valid signature from the user's identity key.
- Other clients pin the identity key (trust on first use). Adding devices never triggers a warning.
  An identity key change does, and that only happens on a full reset (§6.7).
- **The OIDC login proves account ownership to the server, nothing more.** A freshly logged-in device
  has no identity key, so it can't read anything until it is approved (§5) or recovers (§6).
- The identity key signs a **device certificate**: user ID, device ID, identity public key, the device's
  Ed25519 signing key and X25519 agreement key. A device's **MLS credential is a `BasicCredential`
  whose identity is this signed certificate**, and its MLS signature key is the device's Ed25519 key.
  Every member checks every leaf on its own: decode the certificate, verify it against the pinned
  identity key of the claimed user, check that it vouches for the leaf's signature key.
- **Signed device list.** A certificate never expires, so on its own it can't take a lost device
  back. The identity key therefore also signs the user's **device list**: the active devices (ID and
  signing key) and every device revoked so far, with a sequence number that only grows. Each device of
  the user adds itself when it enrolls; revoking a device (from another device of the same user)
  publishes a list without it, then that device signs the device's removal from every group it shares
  with it. Other clients keep the newest list they verified per user and refuse older ones; they add a
  device to a group, accept a commit adding it, or seal an org recovery share to it only if the list
  names it with that key. A device removed from a group by a signed "remove device" never comes back
  into that group, whatever the server serves. Users who never published a list (older clients) are
  accepted as before. The server stores the list without reading it (`GET /users/{id}/device-list`,
  `PUT /me/device-list`, compare-and-swap on the sequence). Clients read a user's identity key and
  device list through `GET /users/{id}/enrollment`, which answers with whichever of the two the user
  has published (neither before their first device is enrolled) instead of a 404; against a server
  without it they fall back to the single endpoints.
- **A changed identity key** is never taken over by itself. An app keeps the pinned key in use and
  tells the user once it sees another one:
  - *When it looks.* Whenever it reads a person's device list, which it does before it lets their
    devices in anywhere: the answer carries the key the server shows now, so the look costs no request
    of its own. A key pinned without an attestation is also compared at its recheck (§3.1). Messages
    and calls ask the server about nobody, also not while a change waits for the user. A key the server
    shows but never uses is noticed at the next such read, not before; until then it lets nobody in.
  - *What it asks first.* Once per new key it reads the encryption resets (§6.7), so a key the admins
    already vouched for is taken by the rules of §6.7.2 and the user is asked nothing. While the resets
    can't be read (offline), the change isn't shown yet; the next look asks again. A key the verified
    roster names for the person is no change either.
  - *When it is over.* If the server shows the pinned key again, the change is dropped.
  - *Accepting it* names the fingerprint the user was shown. If the server shows yet another key by the
    time they accept, the app refuses, keeps the pinned key and shows the current one to compare.
- **Removals need a signer.** A removal the server reports (an admin's "remove from all chats", a
  revoked device) is only a hint; clients don't sign a removal on the server's word. The device that revokes signs
  (above); an admin removes people with a signed change any member commits, also in conversations the
  admin isn't in (admin.md §2.2).
- **Other devices finish a revocation.** If the revoking device is lost after it published the list
  but before it removed the device from every group, the user's other devices finish it. A
  `device_remove` the server reports for a device of the same user only makes them look: after
  `revocation_check_delay` (default 5 minutes, so the revoking device normally finishes first) they
  fetch the user's device list, verify it with the pinned identity key (never older than the one
  they stored), and only if it names the device revoked do they sign its removal from the groups
  they share with it. Without such a list nothing is signed; the check is repeated with the
  removal backoff, `removal_attempts` times, then dropped. A full resync (gateway events missed)
  does the same check once against the groups it holds. The revoked device's leaves carry the
  user's ID, so the removal is the user's own change, as from the revoking device.
- **Verification state in the settings** (issue #409). Settings > Devices marks each of the user's
  devices from what this device verified, never from the server's list alone: *verified* when its
  certificate opens with the user's identity key and the newest signed device list names it with
  that key; *being set up* when the certificate is the user's but the list doesn't name it yet;
  *not verified* when nothing the identity key signed vouches for it (a device the server added on its
  own). Device names are the user's: the server shows them to the user and admins only, colleagues'
  clients get the keys with an empty name.
- MLS ciphersuite: `MLS_128_DHKEMX25519_CHACHA20POLY1305_SHA256_Ed25519` (matches the device keys).
  The device key signs both MLS messages and TeamCraft structures; every TeamCraft signature and AEAD
  input is prefixed with a length-prefixed `TeamCraft-v1 …` label, so it can't collide with MLS's
  `"MLS 1.0 "` labels.

### 3.1 OIDC-attested identity keys

The OIDC provider (reference setup: Keycloak) runs on a separate server, not on the TeamCraft VPS.
That makes it a second, independent trust anchor:

- The client stores `"<TeamCraft user ID>:<identity key fingerprint>"` as a Keycloak user attribute
  (via the Keycloak account API, authenticated by the user's own login) and the next ID token carries
  it as claim `tc_identity_key` (realm setup: docs/operations.md, "Role signing"). **The claim is the
  user's own word:** the attribute is theirs to edit, so anybody with an account in the realm can get
  a genuine token naming another person's user ID and any key. What ties a token to a TeamCraft user
  is its subject (`sub`), and only where the owners signed which account is that person's.
- The app then publishes that signed ID token as the attestation of its identity key, once per key
  (`PUT /api/v1/me/identity-key/attestation`; at enrollment it can come with the key). This runs on
  the upkeep path of every app with a provider session (desktop, web, Android, iOS), for every
  member, role or not, next to role signing (§3.1.3). The server only checks that the token names the
  caller and their current key; it judges nothing.
- Other clients verify the token's signature against Keycloak's JWKS, fetched **directly from
  Keycloak**, not through the VPS (the discovery document's `jwks_uri` must be on the issuer's host),
  and check issuer, audience, that it is an ID token, the claim, and that its subject is the account
  the owners signed for that person: the subject in the roster's provider marks (§3.1.3). Owners'
  apps note it for owners and admins (§3.1.3) and, first come, for every other member whose app
  published a token (§3.1.4). For somebody with no account noted yet a token confirms nothing, and
  their key is pinned on first use. Implemented for RS256, ES256 and EdDSA
  ID tokens (`teamcraft-crypto::attestation`). The token's expiry isn't checked: it attests a key, not
  a session. The web app needs the provider to allow its origin for the JWKS (Keycloak: the client's
  web origins); where it can't fetch them it treats keys as not attested.
- **Which provider counts** is the owners' word, never the server's: the provider pinned in the signed
  policy (`role_signing.provider`, §3.1.3). A deployment can name one in the client settings instead
  (`ClientSettings::maybe_attestation`). Without either, nothing is attested and keys are pinned on
  first use.
- **Optional or required** is the signed policy's `role_signing.key_attestation` (admin console,
  Security; default optional). Optional: a key with a valid attestation by the signed account is
  pinned as attested, one without is pinned on first use and marked as not attested. Required: for a
  person with a signed account, owner, admin or plain member, a key without such an attestation isn't
  pinned. Somebody with no account noted yet (their app never published a token, the roster is full,
  or an owner forgot a wrong one) is pinned on first use in both modes, so requiring it locks nobody
  out; that is the conservative reading of "required" while accounts are noted first come (§3.1.4).
  For owners and admins the key the owners signed in the roster is used anyway; for plain members the
  mode is what decides.
- **Keys pinned before** stay pinned in both modes, so turning this on never locks anybody out. A key
  pinned without an attestation is looked at again when it is next needed, at most once a day
  (`ClientSettings::attestation_recheck`): once a valid attestation of the *same* key is there, it
  counts as attested. A different key is never taken this way, whether the pinned one was attested or
  not; it is a key change the user decides on (§3).
- **What users see:** the contact's verification dialog says whether the identity provider confirmed
  the key, or that the app took it as the server handed it out and comparing the safety number is the
  way to be sure.
- What this protects: a key pinned as attested can only be faked by compromising both the TeamCraft
  VPS and Keycloak (or the person's own account there), for everybody whose account the owners noted
  (§3.1.3, §3.1.4). Accounts are noted first come, so a hostile server together with any account in
  the realm can get in first for somebody whose token no owner's app has seen yet; their own app then
  says so (§3.1.4). It doesn't cover people with no account noted yet, keys
  pinned on first use before the provider attested them, or
  people whose app never publishes an attestation (a realm without the attribute or mapper, local
  accounts, the integration bridge and other service accounts, meeting guests from outside the
  realm): for those, first contact is trust on first use and the safety number is the check. Guests
  in the company realm get the attestation like members.
- **Known limit, old attestations:** an attestation doesn't expire and isn't compared with newer
  ones. After a key reset (a lost or stolen device), a VPS that also holds the old key can still hand
  out the old key with its old, genuine attestation to somebody who never pinned the new one. Whoever
  pinned the new key sees the old one as a key change. A maximum attestation age with republishing is
  a possible follow-up.
- Requires an OIDC provider that lets users write a profile attribute and emits it as a claim
  (Keycloak does).

Later option: a key transparency log (append-only, auditable) so that a malicious server can't show
different identity keys to different users.

### 3.1.1 Sign-in through the server's provider (residual risk)

The apps learn the issuer and client ID from the server they were pointed at
(`GET /api/v1/server-info`). A lookalike server can announce another instance's real settings; an
existing SSO session then yields an access token for the real instance, which the app sends to the
lookalike as a bearer token, and the lookalike can use it at the real server until it expires. It gets
API access as that user (metadata, ciphertext, the ability to post as them), but no device or identity
keys: message content stays end-to-end encrypted, and new devices still need the existing device or
the recovery passphrase (§5, §6).

Mitigated by: showing the identity provider's host on the server confirmation, with a warning when it
is outside the server's domain; discovery documents must match the announced issuer (RFC 8414 §3.3)
and use https; ID tokens must carry the announced issuer and client (iOS, which reads them); refresh
tokens are kept per origin, issuer and client. Fixed by binding tokens to the device with DPoP
(§3.1.2), once clients send proofs and the policy is `required`.

### 3.1.3 Roles follow the identity provider (issue #1276)

Owners and admins never sign roles by hand, and normally don't know that role signing exists. The apps
do it, on evidence the server can't forge. **The owner's decision, not up for debate here:** the identity
provider is the source of truth for owner and admin roles, and whoever controls it can appoint admins.
The server alone can't appoint anybody.

**The evidence.** The same ID token as for attestation (§3.1), read for two more things: the roles and the
time of issue (`iat`). The roles are the client roles (`resource_access.<client>.roles`) unless the signed policy
names another claim (`role_signing.roles_claim`, below). `verify_role_evidence` checks the
signature against the provider's own keys, fetched directly from the issuer, then issuer, audience, `azp`,
that it is an ID token, the claim `"<user id>:<fingerprint>"`, and that it has an `iat`.

**The flow**, on every app's upkeep path (`client/role_signing.rs`, `role_signing.rs`):

1. An app of somebody whose token gives owner or admin, or who is on the roster, writes the
   `tc_identity_key` attribute if the token doesn't name this identity key yet (the account API, with the
   session's own token, also DPoP-bound). The next token names it.
2. If the roster doesn't say what the token says, or nobody noted this person's account yet, the app
   publishes the token (`PUT /me/role-evidence`). The server keeps the newest per person, tells the owners'
   apps (`role_evidence_update`) and shows the list only to owners (`GET /role-evidence`): tokens name
   people, with their e-mail address. While it waits, an app publishes again at most once a day
   (`role_evidence_refresh`), so its token stays recent.
3. An owner's app verifies all of it and signs the next roster, in the background. That goes also for an owner the
   provider no longer calls one, while they are on the roster, as otherwise a handover at the provider would deadlock: only
   their app can sign the successor, and what it signs rests on tokens all the same. A roster it signs names what changed and on what evidence (`automatic`), which is the audit
   line; the server copies it into the audit log. Then it signs the current policy again under the new
   roster (as for every roster, A7).

Everything but the requests in 2 and 3 is a local comparison: a token refresh every few minutes costs no
request while the roster already says what the token says. An owner's app reads the evidence after a gateway
event, once per gateway connection, and when its own role changed. Nothing runs on a timer (robustness.md).

**What a token can do** (`plan_roster`, all pure, all tested):

| Evidence                                                           | Effect                                                       |
|--------------------------------------------------------------------|--------------------------------------------------------------|
| Newer token with owner or admin, of the known account              | On the roster, with the key the token names                  |
| Newer token with neither, of the known account                     | Off the roster, unless that leaves no owner                  |
| Newer token with a lower role                                      | Demoted, unless that leaves no owner                         |
| A token older than or as old as the person's mark                  | Nothing: this is what stops a replay after a demotion        |
| A token that disagrees with an owner's edit by hand                | Nothing, until one agrees                                    |
| A token more than `role_evidence_max_age` (30 days) old            | Changes nothing: puts nobody on, takes nobody off            |
| No role claim at all                                               | Nothing, in either direction: the mapper may just be missing |
| Another account than the one noted for this person                 | Nothing; contradictory, an owner hears of it                 |
| The first token of somebody already on the roster, with their role | Notes their account (one roster write), changes nothing else |
| The first token of somebody off the roster, no account noted       | Notes their account, first come (§3.1.4), no role            |

**Freshness and replay, without anybody's clock.** Each person has a **mark** in the signed roster
(`provider_marks`): their account (`sub`) and the `iat` of the newest token that counted. A token changes
something only if its `iat` is later. Because the marks are signed and in the log, every owner's device has the
same floor, also a new one, and they stay for people no longer listed. "How old" is judged against the newest
token this device itself got from the provider, never against a device's or the server's clock.

**Why the account is noted.** A user's ID and fingerprint are public, so a member can write somebody else's into
their own attribute and get a real token that names them. With a role that token could speak for the other person,
and without one it could demote them. The claim alone is not enough: the token's `sub` has to be the one noted
for that person. Noting takes a token that names the key the roster already has for them, or for somebody not on
the roster the key this device pinned, if it pinned one; one account can't be noted for two people; and a token that
would be the first to speak for somebody can't lower their role. That leaves two things for a hostile server together with
a provider admin, on somebody with no account noted yet. It can put that admin's own key on the roster under the name of
somebody this device never pinned, with a role the admin holds anyway. And it can list that admin's token, naming the
victim's real user ID and key, under somebody on the roster with the same role, which notes the wrong account for them: their
real tokens then read as contradictory, which the owners see, and that admin's later token without the role can remove
them. The window closes for each person only with their first token that counts. Somebody already on the roster when this arrived has
no noted account until then, and until then no token takes their role away.

**Who sets what the tokens mean.** The signed policy has a `role_signing` group: the mode, the role names, the
claim the roles are read from, and the provider (issuer and client ID).

- **Role names** default to `owner` and `admin` and are never taken from the server: a server that could name them
  could call every member's role "admin". An instance whose realm uses other names sets them once in the console
  (Administration → Security), which is a signed policy like any other. Until then its tokens say neither.
- **The roles claim** (issue #1742) is where the tokens name the roles: a path of claim names, `["groups"]` for Dex's
  groups or `["realm_access", "roles"]` for a nested list, entered in the console as `groups` or `realm_access.roles`
  (Administration → Security, the identity provider settings; a claim name with a dot in it can't be entered there).
  Empty, and in every policy signed before, it is the client roles, `resource_access.<client>.roles`. The value there
  may be a list of names or, for a named claim, one name; anything else, or no such claim, is "no role claim" in the
  table above. Like the role names it is the owners' word, never the server's `[oidc] roles_claim`: a server that could
  point the apps at a claim could point them at one a member writes, such as `tc_identity_key`. So a path that starts
  at a claim naming the person (`sub`, `name`, `preferred_username`, `email`, `nickname`, `given_name`, `family_name`,
  `middle_name`, `tc_identity_key`) or has a blank name names no role at all
  (`teamcraft_crypto::attestation::roles_claim_is_usable`); the console says so. Beyond that, the owners choose a claim
  only the provider sets: with an upstream connector (LDAP, GitHub) group names may be somebody else's choice, hence
  distinctive role names (`teamcraft-owner`). The same claim is read from the expired access tokens the server keeps
  (`verify_role_loss`), where no such claim means no role, as for client roles. The server reads its own
  `[oidc] roles_claim` for sign-in; the two should name the same claim, and nothing makes them. A plain OIDC provider
  still has to put `tc_identity_key` into the ID token for any of this (§3.1), as only a token naming the person's key
  is evidence. **Compatibility:** the field is left out of the signed bytes while empty, so every policy signed before
  verifies and reads as before. An owner's app from before this version that signs the policy again drops the field,
  which turns the claim back into the client roles until an owner of this version saves it again: ID tokens then say
  nothing about roles (no role claim) and change nobody, but a kept access token reads as no role, as it does for
  every app from before this version on such a provider. Older apps never read the named claim, so mixed versions
  sign on client roles only. Owners of a provider without client roles should update their apps first.
- **The provider** is pinned in the signed policy by the first round of an owner's app after this version, whether or not
  the realm has the mappers, from the token this device got from its own token endpoint. Every device also remembers the
  issuer it used, so one that announces another before anything is pinned stops it. From then on another issuer stops the
  owners' apps and an owner hears of it. A real move to a new provider is an owner's explicit choice in the console, signed.
- **A provider move** (issue #1282) is that signed choice: a policy that names no provider and has `accepts_new_provider`.
  The next owner's app pins the provider it signs in with and, in the same signed policy, raises `provider_moves`. The
  accounts noted in the marks belong to the provider before, so the roster records which move its marks follow
  (`provider_moves` in the roster). While the policy's count is higher, an owner's app signs a roster that forgets every
  noted account, edits by hand included, and keeps each mark's `iat` floor and `by_hand`; the new provider's tokens then
  note the accounts again under the rules above (a token naming the key the roster has for that person). Without this the
  new provider's `sub` would contradict the old one for everybody, and an edit by hand would keep the old `sub` too.
  What a hostile server can't do with it: the count is only raised in a policy an owner signed that accepts a new provider,
  and an owner's app only forgets accounts when the policy it verified has a higher count than the roster, under a pinned
  provider. A forged or unsigned policy or roster stops the chain like any other; an old signed move replayed into the log
  doesn't verify at another version, and a lower count never forgets anything. A device forgets accounts only as far as
  the verified policy counted moves: a roster that counts more, though owner-signed, forgets nothing beyond that. Every
  device keeps the highest count it settled, as it keeps the marks, so a roster an older owner's app signs without the
  count doesn't bring old accounts back. Signing in at the same issuer again after the reset is no move (accounts belong
  to an issuer): the pinning app compares with the issuer it used before and counts only if it differs or is unknown.
  The kept `iat` floors come from the old provider's clock, deliberately without leeway, which a replay could use: if the
  new provider's clock runs behind, somebody's first token there counts once its `iat` passes their floor (with clocks
  synced as usual, seconds). The cost: until each person's first token from the new provider counts, nobody's account is noted, which is the
  window described under "Why the account is noted", and a role report or a lost-role token takes nobody off meanwhile.

**The first roster.** The first owner's app signs it itself, from its own token, with nobody asked: that owner
alone, then the provider pinned. Everybody else follows from their own tokens. A hostile server can't steer this:
it decides nothing about who is on it, a token that doesn't verify or doesn't say owner starts nothing, and a device
that pinned a root (or whose user's other device did, through the key bag) never starts a new one. A server that hides the log from
a genuine owner who never saw a root gets a second log in that owner's name, which every device that pinned the real root
refuses (`RootChanged`). It never gets anybody appointed whom the provider didn't make an owner.

**Taking a role away.** Three sources, strongest first.

- **What the server saw.** Whoever uses TeamCraft sends the server provider-signed access tokens, and those always carry the
  client roles (nobody could sign in otherwise). When a token shows a lower role than the person had, or none, which the server
  refuses, it keeps that token (the first one; a later one replaces it only a day on, or the person's refreshes would keep
  the evidence from ever expiring) and hands it out **once it has expired**, as it is a credential until then. An app with no role
  left knocks once per token while the roster lists its user, as an idle app sends nothing; one that doesn't is seen at its next request. Owners' apps verify it
  like any other (`verify_role_loss`), and it counts only for the account noted for that person, if newer than their mark and
  not older than `role_evidence_max_age`. It never notes an account itself. This
  needs no mapper and nothing from the person, however unwilling. It is what makes the last client role work: **Keycloak's mapper
  adds no claim when somebody has no role left in that client, and the server refuses their tokens**, so their own app could
  publish nothing even with a claim that says the mapper exists (tried against the dev realm: the ID token has no
  `resource_access`, the access token only `account`'s). The server can withhold this evidence, not forge it.
  It **lapses after 30 days** (`role_evidence_max_age`) if no owner's app was online to act on it; a newer token replaces it while the
  person still sends requests, and otherwise only the server's report or an owner's hand is left. **A provider whose access tokens carry no
  `typ` gives no such evidence** (they are refused, so that nothing else passes for one) and falls back to the person's ID tokens and the
  server's report.
- **The person's own newer ID token,** as in the table, published by their app.
  Kept tokens name people, so they go once a signed roster took them into account, and otherwise after 60 days, from the server's
  housekeeping job.
- **The server's report,** for somebody who never sends a token again: `GET /role-evidence` lists people of the newest roster whose
  account is deactivated or deleted, or whose provider role is neither by the server's records. It is the server's word and is
  limited so that it can't strip anybody quickly:
  - **An owner never goes on a report.** It says "contradictory" to the owners, with no removal: if the last owner's device is lost
    there is no recovery (admin.md §2.3.1).
  - **An admin goes** only after the report has stood `role_report_grace` (7 days) by the provider's clock, and at most one per
    `role_report_interval` (7 days) **per owner's device**: each device keeps its own count, so several owners' devices can each take
    one. Until then the Security section of the console names them, and nothing else does. So a hostile server that reports every
    admin gone takes about one a week per owner's device, seen only by whoever opens that section, and each ended tenure is a stretch on channels that person signed.
    What it costs it is that it keeps a report going for weeks, which an owner can see.
  - **A newer token beats a report,** even while the report goes on. A token from before the report doesn't count. The server can hold
    newer tokens back, so against a hostile server this is a repair only if it lets them through.
  - **A role report doesn't touch** somebody who never had a token counted or whom an owner set by hand. A gone account does.
  - Never the signing owner, never the last owner.

**Edits by hand against the provider.** An owner's edit stands until a token issued after it says the same (`by_hand` in the mark, whose time the edit sets). Removing
somebody by hand holds against their tokens with the role, old or new; when a token first shows no role, the edit is settled and the
provider leads again. Somebody added by hand without the role stays whatever tokens or role reports say, until a token gives them that
role. So an owner's decision is never silently undone, and a realm can disagree with a roster for as long as the owner wants. Rosters
signed before this have no marks: their people count as not noted, so a role report leaves them alone.

What stays, honestly:

- **Somebody who never sends a token again, without `[oidc.sync]`:** the server has nothing to report. They stay on the roster until an
  owner removes them by hand. Their sign-in is dead at the provider either way.
- **An owner who never sends a token again:** stays an owner, whatever is reported, until another owner removes them by hand.
- **Somebody from before tokens counted, with no token noted, who loses their role:** the evidence can't be tied to them, so only a gone
  account's report or an owner's hand removes them.
- **A demotion the server withholds** isn't bounded by freshness, as owners' apps keep re-signing: a hostile server that withholds the
  evidence and doesn't report it keeps a demoted person on the roster for as long as it stays hostile. Withholding is all it can do, and
  it needs that person's device to get any use from it.

**Several owners at once** race on the log's version: one wins, the other gets `version_conflict`, reads the new roster on its
next round and finds nothing left to do. **Admins can't sign** (`not_an_owner`), so an instance with only admins, or no owner
online, waits, quietly, for however long: the evidence stays recent as long as the waiting person's app is in use.

**What a person sees: nothing, normally.** No banner, no dialog. See admin.md §2.3.1 for the rare cases.

**Manual signing.** `role_signing.mode = manual` in the signed policy turns all of this off: an owner signs every
change, as before, and the provider alone can't appoint anybody on such an instance. Re-signing for freshness stays
automatic. Older owners' apps drop what they don't know when they sign a policy again, so a policy that doesn't name
`role_signing` changes nothing: clients keep the last one they verified. Likewise for `provider_marks`.

**What this trusts, and the trade-off.** Before, an owner's look at each change also protected against a compromised
identity provider. Now:

| Who is compromised                    | What they gain                                                                                                                                                                                                                                        |
|---------------------------------------|-------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| The server alone                      | Nobody appointed. It can withhold evidence and report people gone: no owner ever, admins slowly (above), and it can hold back the token that would repair that. Replaying a real dip the provider took back works for at most `role_evidence_max_age`. On the roster: nothing it can sign                                                                                                                 |
| The provider alone                    | It can make anybody an admin or owner **as far as it can get them a token with their real key** (it can sign in as them). Admin rights don't read old content (admin.md): they get management, a visible self-join, an announced removal, and the roster |
| The provider and an account's device  | The same, with that device's keys. As today: such a person could sign as themselves anyway                                                                                                                                                           |
| The server and an old token           | A token of somebody since demoted, replayed on a log the server holds back from a device, works there for at most `role_evidence_max_age`; members' heads expose the fork, as for any withheld entry                                                  |
| Server with the user's access token   | If the access token carries the `account` audience and isn't DPoP-bound, the server could write the attribute (security review, finding 15). It can't get an ID token from that, the person's own app rewrites the attribute and never publishes a token that names another key |

Instances that want the owner's look back set the policy to manual.

**Residual risks.** The pin is trust on first use, like the workspace root. A server that is already hostile before an owner's app of
this version first runs, and gets that owner to sign in on a look-alike provider, gets that provider pinned, and can then appoint anybody.
A fake page accepts any password, so it takes only that owner signing in there (§3.1.1), on a device that has no record of another
issuer. A device that never saw a root has to believe the log it is shown, as before.

**Compatibility.** Older clients keep verifying rosters and policies: signatures cover the bytes, and serde skips what it
doesn't know. They don't understand the marks and can't act on them, and an older owner's app that signs again leaves them out,
which the clients keep through it. Nobody needs to update at the same moment and nothing splits. The new gateway event is unknown to
older apps, which ignore it.

**Mobile.** The logic is in the shared core and runs on the phones' upkeep too. The Android and iOS apps hand over their ID token
(`TeamCraft::note_id_token`, and `take_id_token_request` for a new one), so they publish evidence and sign like desktop and web. Channel
role logs need no token: its upkeep founds them like every other app's (§4.6.1, "Founding at first sight"). The notification extension
leaves upkeep to the app, so it neither gets an ID token nor asks for one, and founding only reads the MLS group, it doesn't change it.

### 3.1.4 Every member's account (issue #1378)

A key attestation (§3.1) counts only against the account the owners signed for the person, and §3.1.3
notes it only for owners and admins. So that plain members' keys are confirmed too, owners' apps note
everybody's account, with the same machinery and nobody asked.

**First come.** Every app with a provider session publishes its ID token (`PUT /me/role-evidence`) while
the roster notes no account for its user, at most once per `role_evidence_refresh` (a day), so it stays
recent. The server keeps it only for somebody whose account the newest roster doesn't note, or notes
as another one than the token's (`for_account` in the table). An owner's app verifies it like role
evidence and notes the token's subject (`sub`) in the person's mark (`AutomaticChangeKind::Noted`,
`plan_roster`'s last step) if:

- the person is not on the roster (role holders follow §3.1.3) and has no account noted;
- the token verifies against the pinned provider and names the person's user ID and the key the server
  lists for them, and the key this owner's device pinned for them, if it pinned one;
- no other person has that account noted (one account, one person);
- it is newer than the mark's floor, if there is one (a provider move or a correction leaves one), and
  not older than `role_evidence_max_age` (30 days) by the provider's clock.

Noting gives no role, and keeps an owner's edit by hand. **A later token of another account** for the
same person changes nothing: the owners' apps report it as a contradiction (`Contradictory`), never
replace a noted account by themselves.

**The person's own app checks.** Every app compares the account noted for its user with the `sub` of
its own ID token (`note_own_account`). If they differ, a server and another realm account got in first
(or the account at the provider changed): the app tells the user (`is_account_mismatched`, a line above
the app: colleagues can't confirm their key) and keeps publishing its token, which shows the owners the
contradiction. Not while a provider move the owners signed waits for its roster.

**Only an owner corrects it** (`Client::forget_provider_account`): a roster that forgets the noted
account and raises the person's floor to the newest token the owner's device got from the provider. So
neither the token that got in first nor any other from before the correction can note an account again;
the person's app publishes a newer one by itself, which is noted as above. The account that got in
first is worth closing at the provider, as it could try again with a fresh token while the server helps.
The console's Security section offers it to owners for each member off the roster in a contradiction
("Forget the noted account", #1880; desktop and web, since workspace administration isn't on the
phones), and the correction takes the person off the console's list at once. The phones show the
member's own alert under Settings > Security.

**Which account is whose** (issue #2241). The roster notes only the subject, which says nothing to an
owner. So the console shows, under each contradicted member and again in the confirmation, the noted
account and the one that signs in for them, each with the provider's `preferred_username`, its `email`
where the token says the provider verified it (`email_verified`), and the subject to look the account
up at the provider. These names are personal data and change, so they never go into the roster, a
policy or anything else signed or sent; an owner's app keeps them in its encrypted local store
(`provider_account_names`), from the tokens its own rounds verified against the pinned provider:

- the noted account's from the token that got it noted, the only one there is (the server keeps no
  token of a noted account), so an owner's app keeps them for every account the roster notes, at most
  one per mark (`max_provider_marks`), and drops them once the roster forgets the account;
- the contradicting account's for as long as the contradiction stands;
- a newer token of the same account renames it; a correction (`forget_provider_account`) drops both;
  an app that is no owner (any more) keeps none.

An owner's device that never verified a token of an account (another owner's app noted it, or the
device was added since) says so ("not seen on this device") instead of guessing. The names decide
nothing: the subject and the rules above do. They are the provider's word for an account, and a person
who may edit their own profile there, or a provider admin, can make an account look like somebody
else's; an address that the provider didn't verify is not shown. That is why the subject is shown
too: the account to close is found at the provider by it.

**Where the marks live, and how many.** In the signed roster, like the role holders' (`provider_marks`):
one chain every client verifies already, with every rule above (marks only move forward on every
device, a roster an older owner's app signs without them changes nothing, a provider move forgets
them). The roster is signed as a roster log entry, so the marks are covered by that signature and its
domain (`WorkspaceLog::Roster`); there is no new signed document. The cost is that every roster carries
every mark, about 100 bytes each, so:

- **Batches.** An owner's app signs a roster only to note accounts once `member_account_batch` (50)
  wait, or one has waited `member_account_wait` (a day, provider's clock), or anything else is signed
  anyway. One roster per member would grow the log by the square of the workspace.
- **Pages.** One roster notes at most `member_accounts_per_roster` (200); the server lists members'
  tokens a page at a time (200, the longest waiting first), apart from the role holders', which they
  never crowd out. A full page makes the next round read the next one. The server wakes the owners'
  apps for the first waiting token and every 50th, not for each.
- **A ceiling.** A roster carries at most `max_provider_marks` (8,000) marks. Past it nobody else's
  account is noted (none is dropped to make room) and their keys stay pinned on first use; the owners'
  apps log it. The server takes rosters up to 1 MiB (policies stay at 64 KiB); a server from before
  this refuses a larger roster, and an owner's app that sees that notes no further members' accounts
  until it starts anew, so role changes still go through. A separate, incremental document for
  workspaces beyond the ceiling is #1881.

**Residual risks.**

- First come is trust on first use, moved from each device to the owners' apps: a server that is
  hostile before a member's first token reaches an owner's app, together with any account in the realm
  (whose user writes the member's user ID into their own attribute), gets that account noted for the
  member. It needs the member's key on the server swapped too, which colleagues who pinned the real one
  see as a key change. The member's own app tells them; until an owner corrects it, that account's key
  counts as attested for them.
- It also closes the window §3.1.3 leaves for role evidence: once a member's account is noted, a first
  role token for them has to come from that account, so a provider admin together with the server can
  no longer have an owner's app take their own token for somebody else's.
- Nobody's account is noted under manual signing (`role_signing.mode = manual`), as nothing is signed
  by itself there; members' apps don't publish then.
- Attestations still don't expire (§3.1, "Known limit, old attestations"); that is a follow-up.

**Compatibility.** Owners' apps from before this note no members' accounts and keep the marks they
didn't write, as for every mark. Members' apps from before don't publish their token, and their keys
stay pinned on first use. A server from before keeps no member's token (it answers as before and
stores nothing). Nothing locks anybody out.

**Mobile.** The logic is in the shared core: Android and iOS hand their ID token over
(`TeamCraft::note_id_token`, issue #1288) and publish and check like desktop and web. The line about a
mismatched account is in the shared web and desktop UI; the phones' own UI doesn't show it yet (#1880).

### 3.1.2 Tokens bound to a device: DPoP (issue #120)

DPoP (RFC 9449) makes a stolen or relayed access token useless without a key that stays on the
device. This protects API access (posting, metadata, admin actions); message content is protected
by E2EE either way. The server and the desktop, web, iOS and Android clients are implemented (see
"Not done yet" for what is left).

**How it works.** The device has an ES256 key pair. At the token endpoint it proves that it holds
the key, and the identity provider puts the key's thumbprint into the access token (`cnf.jkt`). With
every request it sends a *proof*: a JWT signed with that key, naming the method (`htm`), the URL
without query (`htu`), the time (`iat`), a unique ID (`jti`), the hash of the token (`ath`) and the
server's nonce. The app writes `htu` normalized (`DpopProofDraft::new`, with the `url` crate); the
service worker, whose proofs only go to the TeamCraft server, cuts it from the URL as text before
its query or fragment (`DpopProofDraft::new_for_own_server`, #1462), which keeps `url` and `idna`
out of the worker every visitor installs. The server reads `htu` with `url` itself, and a URL read
again from its own serialization is the same URL, so it decides on both alike (tested in
`teamcraft_crypto::dpop`). An identity provider may compare `htu` as text, so proofs for it are
always normalized.

**Why this closes the relay of §3.1.1.** The app signs proofs for the origin it is talking to, so a
look-alike only ever receives proofs naming its own origin. The real server compares `htu` with
*its own public origins*: `security.public_origins`, the brands' host names and the `public_base_url`
settings. It never reads `Host` or a forwarded header for this, because whoever sends the request
controls those. To use the token at the real server the look-alike would need the private key.

**What the server checks** (`teamcraft_crypto::dpop`, `auth/dpop.rs`), after the token itself:

| Check            | Refused unless                                                                     |
|------------------|------------------------------------------------------------------------------------|
| Form             | at most 4 KiB, one proof, `typ` is `dpop+jwt`, `alg` is `ES256`, no `crit`         |
| Key              | a P-256 point on the curve, no private part                                        |
| `cnf.jkt`        | the RFC 7638 thumbprint of the proof's key is the one the token names              |
| `htm`, `htu`     | the request's method and raw path, on one of the server's public origins           |
| `iat`            | at most `proof_max_age_secs` old and not from the future, `proof_leeway_secs` each |
| `ath`            | the hash of the token presented                                                    |
| Signature        | valid for the proof's key                                                          |
| `nonce`          | the server's current or previous nonce, else `use_dpop_nonce`                      |
| `jti`            | not seen before from this key                                                      |

A token with a `cnf` that can't be checked (no `jkt`) is refused, not taken as unbound. Answers are
401 with `WWW-Authenticate: DPoP error=…` (`use_dpop_nonce`, `invalid_dpop_proof`, `invalid_token`)
and the `error_code` values `use_dpop_nonce`, `invalid_dpop_proof`, `dpop_required`. Every answer to
a request with a proof carries `DPoP-Nonce`, so a rotation normally costs no extra round trip. The
nonce challenge doesn't count as a failed sign-in for the rate limits, since everybody meets it after
a restart, and neither does any other refusal of a proof or binding (`AuthError::is_dpop_refusal`): the
token was valid by then, so nothing was guessed, and with a wrong public origin it would block a whole
address, bearer users behind the same NAT included. Those requests stay under the per-address limit, and
guessed tokens still block an address.

**Policy** (admin console, group `token_binding`; default `optional`). The setting is not part of the
signed policy: only the server enforces it, and a server that ignored it could ignore a signature on
it as well. Tokens this server made itself (local accounts, bots, meeting guests) aren't part of it:
they don't come from the identity provider, so they can't be obtained from an SSO session.

| Token of the identity provider  | `off`    | `optional` | `required` |
|---------------------------------|----------|------------|------------|
| Unbound, no proof               | accepted | accepted   | refused    |
| Unbound, valid proof            | accepted | accepted   | refused    |
| Unbound, invalid proof          | accepted | refused    | refused    |
| Bound, no proof or `Bearer`     | accepted | refused    | refused    |
| Bound, valid proof with `DPoP`  | accepted | accepted   | accepted   |

A proof with an unbound token proves nothing about the token, so it doesn't satisfy `required`.
`required` can only be set from a session that just proved its key, and only while the server knows
its public origins, so that the change can't lock out the admin who makes it.

**WebSockets.** A browser can't set headers on a WebSocket upgrade, and the token already travels in
the first frame instead of the URL. The proof sits next to it: `dpop_proof` in `identify`, `resume`
and the rendezvous `join`, for `GET` on `/api/v1/gateway` or `/api/v1/rendezvous`. A proof with an
old nonce gets a `dpop_nonce` frame and `use_dpop_nonce`, then the connection ends and the client
connects again.

**Replay and restart.** Seen proofs of bound tokens are kept in memory for `max_age + 2 × leeway`,
the longest time one can be fresh, as hashes of key and `jti`, **per account**: a proof names the
token it goes with (`ath`) and a bound token its account, so a proof can only be replayed with its own
account's token and is compared with that account's proofs only. Room comes in two tiers, so that no
group of accounts can fill the cache for everybody else:

- **A reserve per account** (`replay_cache_reserved_per_user`, default 256: a burst of 256 requests,
  or more than one a second for the whole window), which another account's flood never takes.
- **A pool shared by all** above their reserves (`replay_cache_max_entries`, default 200 000), up to
  `replay_cache_max_entries_per_user` (default 10 000) for one account. When the pool is full, the
  accounts above their reserve get 429 until their entries expire; everybody within their reserve goes
  on as before.

The reserves together hold at most as many entries as the pool, so the cache stays bounded (some
60 MiB at the defaults). Only when they are full too, which at the defaults takes some 780 accounts
with bound tokens all sending more than a request a second at once, on top of the per-address
limits, does the cache refuse further proofs of bound tokens with 503 rather than forget one that
could still be replayed. Nothing live is ever evicted: that would let exactly those proofs be
replayed. Proofs with unbound tokens are checked but not remembered: a replay could as well leave the
proof out, and anybody with a token could otherwise fill the cache with keys of their own making.
Earlier the cache had a single shared limit, which 20 cooperating accounts at their own limit could
fill for everybody (#120). A nonce-based freshness window wouldn't have helped: a nonce stays good
for two rotations (10 minutes by default), longer than a proof's `iat` window, so `iat` decides how
long an entry lives; an operator who wants it shorter lowers `proof_max_age_secs`. A restart loses the
cache, and that is safe only because it loses the nonces too: every proof needs a nonce, nonces are
random and kept only in memory, so a proof made before the restart gets a challenge, and a new proof
takes the private key. Clients see one extra round trip.

**Settings that can't be read.** A stored policy this version doesn't know (from a newer version)
checks like `optional`, and a row it can't read falls back to the default `optional`, each with an
error in the log. That accepts unbound tokens until an admin looks, but failing closed would lock out
everybody with no way back from inside the app, and bound tokens stay protected either way.

**Clocks.** The client's clock may be off by `proof_leeway_secs` (default 60) in either direction
beyond the proof's age. A client whose clock is off by more is told `invalid_dpop_proof` and can
correct `iat` from the response's `Date` header: it must date proofs by the server's time, which the
next step has to implement. The server's own clock decides, and a clock that steps back only keeps
replay entries longer.

**What it doesn't do.** A compromised TeamCraft server isn't bound by anything here, it can ignore
proofs; this protects the real server's API from whoever holds a token. Under `optional` a client
without DPoP can still have its token relayed: only `required` closes that. With a key that can be
exported (software keys), malware on the device can take it along with the token, which is why the
platforms use hardware-backed keys where they have them. Tokens the server issues itself remain
bearer tokens.

**Clients** (`teamcraft_core::api::dpop`; web: `store/browser/dpop_key.rs`, `auth/browser.rs`;
desktop: `apps/desktop/src/auth`; iOS: `apps/ios/Shared/DeviceProofKey.swift`, `SessionProofs.swift`;
Android: `security/DeviceProofKeys.kt`, `auth/DeviceProofs.kt`; the import tool:
`crates/teamcraft-import/src/proof_key.rs`).

- **Key.** Behind `DpopSigner`: a public key and "sign these bytes", so that a hardware-backed key
  fits. One per device and server. In the browser a non-extractable Web Crypto ES256 key pair in
  its own IndexedDB database (the origin is the server), also for the service worker. Where the
  browser can't keep a `CryptoKey` in IndexedDB (WebKit, #2592; §9.1, "Browsers that can't keep a
  key"), the key pair is made extractable and kept as a private JWK in the same database, and each
  page imports it non-extractable: then script on the origin can copy the key, and a copy of the
  browser's files plus a token makes proofs. A token alone still doesn't. The JWK, once there, is the
  browser's key from then on, so a session bound to it isn't lost when the old key pair reads again.
  On the desktop
  in the sealed secrets file (`SecretVault`), read with it at the start: no keychain access of its own
  at the start or later (#1150), and it is only made when it is needed. It stays after a sign-out,
  because other tabs may be signing with it and it says nothing without a token. On iOS the key is in
  the Secure Enclave (see "iOS" below), on Android in the Keystore (see "Android" below): one per device
  and server, gone with the sign-out, as nothing else signs with it.
- **When a token goes with a proof.** A token that names a key (`cnf.jkt`) goes with `Authorization:
  DPoP` and a proof, on every API request and in the first frames of gateway and relay. Any other token
  stays a `Bearer` token: local accounts, bots, guests and unbound sessions. A proof with an unbound
  token proves nothing (see the policy table), would cost a round trip, and could get the session
  refused for an origin the server has wrong.
- **When a session gets bound.** The token endpoint gets a proof only if the provider advertises
  ES256 in `dpop_signing_alg_values_supported` *and* a fresh `GET /server-info` (`no-store`) carries
  `DPoP-Nonce`, which the server only sends under `optional` and `required`, on a host its public origins
  name. Without the header the session stays unbound as before, so an older server (which refuses
  `typ: DPoP` tokens outright), a proxy that strips the header, or a wrong origin don't lock anybody out.
  A 404 or 421 is a clear answer like a missing header. No answer or another error is not: a desktop sign-in fails with a network error after
  one more try. A refresh of an unbound session goes on unbound and asks again next time.
- **Going without the proof.** Only for a session that isn't bound, and each case logs. A refusal
  (400 or 401, except `invalid_grant`, which is about the token) of a request with a proof is sent once
  more without it, since a provider may advertise
  ES256 and not take proofs for this client, or refuse a date whose correction it hides from the browser.
  Later refreshes in that run skip the proof; a new sign-in tries again. In the browser, a proof-carrying
  request without any answer, twice, is also sent without the proof, because a CORS rule lacking `DPoP`
  looks exactly like that. A bound session never goes without its proof.
- **What that leaves open.** A new sign-in can be made unbound by whoever controls the server's answer or
  makes the provider refuse: a look-alike withholding `DPoP-Nonce` (it needs nothing else), a proxy on a
  TLS-terminating path, a provider's CORS rule, and in a browser a network that drops the first two tries
  of the request (it can't see which one has the proof, but it can drop by size or timing). The token is
  then a bearer token, and can be relayed under `optional`. A device that has a key and signs in unbound
  logs a warning; it shows nothing, since the user can't act on it and it works. Binding is not enforced
  on the client: only `required` on the real server closes this, since it refuses unbound tokens from
  anywhere.
- **A bound session.** Whether the refresh token is bound is read from the access token's `cnf.jkt`
  (browser: kept with the tokens; desktop: note `TokenBinding` in the sealed file, written before the
  token, and a failure to write it stops like a failure to save the token). A bound refresh token
  always gets a proof with that key, whatever the discovery document says by now. If the key is gone,
  nothing goes to the provider: the tokens go, and the user is told "sign in again, this device gets a
  new key" (`DeviceKeyLost`). Only a store that was read and lacks the key means gone: a store that can't
  be read keeps the session and reads as a network problem, retried, with the bound token held back. The
  browser's key database has its own fixed version, so no schema bump locks an older bundle or the service
  worker out. A sign-out sends end-session with a proof and one nonce retry, and if that is refused
  revokes the refresh token (RFC 7009): the reference provider (Keycloak) refuses end-session for a bound
  refresh token even with its proof, and revoking ends the session there.
- **Nonce.** Remembered per party (the server's and the provider's are separate), taken from every
  answer and from `dpop_nonce` frames. A `use_dpop_nonce` is retried once if the answer brought a new
  nonce. Without one (a proxy stripping it) a retry would change nothing and isn't made. On a WebSocket
  the challenge ends the connection, so that is one more connection.
- **Clock.** `iat` is the local time plus the offset to the party's `Date`, kept from every answer of
  that party (not a captive portal's or another host's after a redirect, and not one with an `Age`),
  within 10 years. The provider's prover takes the server's offset at each use until it has read the
  provider's own `Date`, which a browser often can't. A refusal is retried once if the answer's `Date`
  moved the offset by 5 s or more; providers word that refusal differently. Frames have no `Date`, so
  on the gateway a request corrects the clock first.
- **Redirects.** reqwest takes `Authorization` off a redirect to another host and leaves `DPoP` on, so
  native requests with a proof don't follow one to another origin (it reads as a captive portal). In the
  browser the core's `fetch` follows redirects by itself, with no option through reqwest: the proof goes
  along only if the target's CORS rule allows `DPoP`. Only the server or something terminating its TLS can
  send that redirect, and the token stays behind. The service worker's requests (`api::worker`, #1909)
  use the browser's `fetch` directly with `redirect: "error"`: a redirect fails them.
- **Never a loop.** One retry per request or connection. What stays refused is an error: `use_dpop_nonce`
  and `invalid_dpop_proof` are no sign-in problem, since another token wouldn't help. The session
  stays, the app retries with backoff, and the banner names a proxy or the server's address
  (`Interception::ProofRefused`). `dpop_required` asks for a sign-in, with its own wording.
- **Start.** The cached start (§9.8) is unchanged: nothing is signed before the account is confirmed,
  and the request that confirms it is the first signed one. It normally has its nonce already: from
  `server-info` next to the refresh on the desktop and before it in the browser, past the browser's
  cache. A challenge costs **one extra round trip** when that nonce is too old (after a server restart,
  an old `server-info` from a cache on the way, or more than two rotations of idle time), per concurrent
  request. Numbers:
  performance.md, "DPoP".
- **iOS.** The key is in the Secure Enclave, made with `.privateKeyUsage` and nothing else: it signs
  without asking the user, also while the phone is locked after its first unlock. Where there is no
  enclave (the Simulator) or it makes no key, a software key takes its place, as far as a token thief on
  the device goes the same as a desktop's. Both are one keychain item (`dpop-key.<server>`, in the
  shared group, `AfterFirstUnlockThisDeviceOnly`), so neither reaches a restored phone. The app signs
  bytes and the core makes the proofs (`DeviceProofKey`, `ProviderProver`), so RFC 9449 is
  implemented once: `iat`, `ath`, nonce per party, one retry, also for the app's own requests to the
  provider. The rules are the desktop's: a sign-in is bound when the provider advertises ES256 and a
  fresh `server-info` has `DPoP-Nonce`, a session that isn't bound stays usable, and its next refresh **in
  the app** tries to bind it. A session's binding is stored with its tokens (`boundKey`), so the two
  can't disagree.
  The **notification extension** signs for sessions that are bound already, with the same key, and
  refreshes them under the same lock; it never makes a key and never binds a session, which is left to
  the app (no key creation in a process that is killed at 30 s). It remembers no nonce, so each run
  meets the provider's challenge once: one more round trip and signature.
  **A key that can't be used keeps the session.** A keychain that can't be read or an enclave that
  doesn't answer: nothing goes to the provider, the session stays, the core holds the token back
  and retries like a network problem; the token is never `nil`, which would read as signed out. **A key
  that is gone** (read and absent, or another key than the session names): the extension shows the
  plain notification and changes nothing; the app says so in its banner, and on the sign-in screen
  if it's there, and the session stays until the next sign-in replaces it. Nothing retries, and nothing
  goes to the provider: signing in again is the only way out, which gets a new key.
- **Android.** The key is a non-exportable P-256 key in the Android Keystore, in StrongBox where the phone
  has one, else in the TEE, made without user authentication, so it signs for push wake-ups on a locked
  phone too. Alias `teamcraft_dpop.<server>`: one per server, deleted at sign-out, with a refused refresh
  token and at a local-account sign-in. Only where the Keystore refuses to make an EC key a software key
  takes its place, sealed in the app's files with a Keystore AES key (`auth/<server>/device-key.bin`).
  Neither is in a backup or a device transfer. The split is iOS's: the app signs bytes (`DeviceProofKey`),
  the core makes proofs (`ProviderProver`, `TeamCraft::with_device_key`). AppAuth keeps doing the token
  requests and checking the ID token; while one runs with a proof, its POST goes through
  `ProviderProver::token_request` inside AppAuth's connection (`ProofConnectionBuilder`), which adds the
  proof and answers a nonce challenge with one more try, and AppAuth reads the final answer. One token
  request at a time per server, so a proof goes with the request it was made for. The rules are the
  desktop's and iOS's: a sign-in is bound when discovery names ES256 and a fresh `server-info` has
  `DPoP-Nonce`, a refresh of an unbound session in the app tries to bind it, a bound one never goes
  without its proof, and the binding is read from the stored access token (`cnf.jkt`), so it can't
  disagree with the tokens. A Keystore that doesn't answer keeps the session (the stale token goes to
  the core, which holds it back and retries); a key the Keystore reports missing, invalidated or
  corrupted, or another key than the token names, is lost: nothing goes to the provider, the core
  reports `DeviceKeyLost`, and the banner asks for a sign-in, which makes a new key. Clearing the app's
  data or a Keystore reset takes the sealed session along (it is sealed with a Keystore key too), so that
  is a plain new sign-in. Android has a single process for the app and push, so there is no
  extension's view to reconcile.

- **The import tool** (`teamcraft-import`, `proof_key.rs`, `auth.rs`). A software P-256 key in its
  state directory (`dpop.key`, readable by its user only, like the refresh token and the store's key
  next to it: a server has no hardware key store, and whoever reads the directory has the rest
  anyway). `login` binds the sign-in under the apps' rule (discovery names ES256 and a fresh
  `server-info` has `DPoP-Nonce`), with a new key each time; the stored sign-in names the key it is
  bound to, and a refresh sends that key's proof and never goes without it. A missing or different
  key stops the tool with "run `login` again"; nothing goes to the provider. API requests and the
  gateway's first frame carry proofs through the core as in the apps. A sign-in made before this
  version stays unbound until the next `login`.

**Not done yet** (the next steps of issue #120):

- Secure Enclave for the macOS desktop: the key is software in the sealed file for now.

### 3.2 Enrollment order and interruptions

Enrollment is a series of requests, and the network can drop between any two of them. The order is
chosen so that every state the server can be left in is recoverable, and a retry (also after a
restart) finishes the job (`teamcraft-core::client::enroll`):

1. **Device key pair stored locally, then registered** (`POST /devices`). If the response is lost,
   the retry finds the registration by its public key (`GET /users/{id}/devices`) and keeps it. A
   registration certified by an identity that never reached the server (the attempt generated a new
   identity) is revoked, so interrupted attempts leave no orphan devices.
2. **A new identity key and its first key bag in one request** (`PUT /me/identity-key` with
   `key_bag`; the server stores both in one transaction and refuses an identity key without a bag).
   The bag is encrypted with a fresh backup key that is already wrapped with the recovery passphrase.
   So the server never holds an identity nobody can recover: a retry finds the identity and recovers
   it with the passphrase, like any further device. A server older than this protocol ignores the
   bag; the client then stores it with `PUT /me/key-bag` right away.
3. **An organization recovery** switches to a fresh backup key (§6.3.1) before anything is stored
   locally; interrupted, the device recovers again (with the new recovery kit, or a legacy
   client's new passphrase, if the new bag reached the server).
4. **The account is stored locally** only now, marked as unfinished, with the wrapped backup keys
   it uploaded. A meeting guest's device is marked as one in the same group of writes (§9.5).
5. **Key packages and the signed device list** are published; an unfinished account does this
   first on its next sync, then clears the mark. Enrollment counts as done once step 4 is: a cut
   here no longer fails it (enrolling again over the stored account would register a second
   device, #2444). The server picks device IDs, so a device refuses
   an ID that the signed list already gives another key or lists as revoked: signing the list
   would otherwise drop that device.

A device that finds no key bag on the server for an account it already uses refuses to upload one
with no wraps (`KeyBagMissing`): such a bag could never be recovered. The user sets a recovery
passphrase again instead.

**A setup nobody finishes (issue #415).** The key pair of step 1 waits for a retry. When the user
gives up instead, it is dropped (`teamcraft-core::client::abandoned`):

- **On sign-out** before the device is set up, at once, together with the keys of a link (§5).
- **After `unfinished_enrollment_expiry`** (a client setting, default one day from when the key pair
  was stored), checked when the app starts or shows the setup screen while the device is not set
  up. A record of an older version has no time, and a time in the future comes from a clock that
  was wrong: both count from the first check on. The key pair stays while the enrollment can still
  finish: an account is stored, the keys of a link wait to be enrolled (§5), or an enrollment or a
  link runs on this device right now.

In one group of writes (§9.5) the key pair is deleted, and its public key goes on a list of
registrations to revoke together with the identity key that certified it. The SQLite stores then
overwrite their freed pages and log (`purge_freed`), so the private key can't be read back from the
files. IndexedDB can't promise that: the deleted record's sealed blob may stay in the browser's
files until it compacts them, encrypted with the store's key. A crash leaves either the key pair or
the entry on the list, never neither.

The server then revokes the device the key pair registered, if any, so an abandoned setup doesn't
keep a slot of the user's device limit. A registration is revoked only when no enrolled device can
be using it: the identity that certified it isn't the account's (enrollment reuses only a
registration of its own identity, step 1), or the device list the account's identity signed doesn't
name it. The client checks that list against the identity key: its own once enrolled, before that
the server's only where it is the key the entry was certified with. Without a list that verifies,
nothing is revoked. So a copy of the store taken while the setup was unfinished (a restored backup)
never revokes the device the original finished enrolling with the same key pair; and the client
never revokes its own device. Offline, the entry stays and is revoked on the next start, the next
sign-out, or by the upkeep of the client the user enrolls later. A refusal for good gives the entry
up (the device stays in the user's device list, where the user can remove it); one that blocks the
whole list (reading the devices) waits an hour before the next try, doubling up to a day. Sign-out
waits at most a few seconds for the server. The key pair was never trusted anywhere (no signed
device list names it), so a late revocation is housekeeping, not a security boundary.

**The first owner.** The first roster entry makes its signer the workspace root of trust (admin.md
§2.3); an owner who can't recover their identity could never sign the roster or policy again. The
server therefore accepts the genesis roster only from a user who has both an identity key and a key
bag, in addition to the ordering above. The other owners and admins of the genesis come from the
identity provider's roles, which the server reports; the signer's client signs only the people the
signer confirmed one by one with user ID and pinned-key fingerprint (admin.md §2.3, "The first
roster"), so a hostile server can't slip a look-alike owner into the root roster.

**Never without an owner.** Every roster entry, the genesis included, must name at least one owner
with a valid 32-byte identity key. Clients check this before the chain and the signature and refuse
the entry otherwise (`NoOwner`), so a validly signed but ownerless roster can't lock the workspace;
owners' clients don't sign one (`LastOwner`), and the server refuses to store one (`last_owner`) as
a sanity check, not as a trust decision.

## 4. Messages

### 4.1 Why not "MLS only"

MLS (RFC 9420) gives strong forward secrecy, but a new device or a new member cannot read anything sent
before it joined. For a company chat, history on every device and for new channel members is a hard
requirement. So TeamCraft splits the job:

- **MLS (`openmls`) distributes keys.** Every conversation is an MLS group; every device is a member.
- **Content keys encrypt messages.** Each conversation has a chain of symmetric content keys. The
  current key is sent to all members through MLS. Messages are encrypted with it and stored on the
  server as ciphertext.

Result:

- Any device holding a conversation's content keys can download and decrypt its history from the server.
  No need to store everything locally, no history transfer between devices.
- Removing a member: MLS commit removes their devices, then a new content key is distributed. The
  removed person keeps what they already had but sees nothing new.
- Trade-off: history is protected by content keys, not per-message ratchets. A stolen key bag exposes
  that history. This is the same trade-off WhatsApp makes with encrypted backups.

### 4.2 Content key rotation

- Rotate on: member removal, device removal, every N messages or every 7 days.
- After a removal (and after an addition that shares history only from the join on) the new key is
  the **epoch key**: every member derives it from the MLS exporter of the new epoch
  (`export_secret("TeamCraft-v1 epoch content key", conversation ID ‖ epoch, 48)`: 16 bytes key ID,
  32 bytes key) when it merges the commit, and switches to it. Nobody has to send it, so the server
  can't hold it back from some members and leave them on a key the removed person knows; the removed
  device never gets the epoch's secrets. (A member that never receives the removal commit stays in
  the old epoch and keeps using the old key; it can't tell.)
- Content key bundles (MLS application messages) to the whole group carry only a current key: for a
  new member or a further device of a member. History for a new member and the keys a device added
  back missed are sealed to the devices they are for (§4.3, §4.6). A member takes only the current
  key of a bundle sent to the whole group, and takes it as current only if it has none yet, so an
  old or delayed bundle can't switch it back; the one exception is a device that just joined and
  waits for its first one (§4.6).
- Each message header (plaintext) carries `content_key_id`, so clients know which key to use.
- `content_key_id` is a random 128-bit value, not a sequence number: two members may rotate at the same
  time (e.g. both reach the message limit), and random IDs keep both keys usable without coordination.
- Content keys use XChaCha20-Poly1305 with random 192-bit nonces, so devices sharing a key need no nonce
  state.

### 4.3 New channel members

- When a member is added, the adding client (or any online member, if the adder is offline) sends the
  channel's past content keys to the new member through MLS: the current key in a bundle to the
  group, every key of its ring sealed to each of the new member's devices (HPKE to the device's
  certified agreement key, as for a device added back, §4.6; at most `max_missed_keys` keys per
  message). The other members see that keys went to the new member, not which: a member who joined
  from the join on (a guest) never gets earlier history this way, and ignores history keys in a
  bundle sent to the whole group, which clients before this version send; only a device that just
  joined and waits for its first current key takes them, as the new member of such a client, and
  only from the member whose commit made its welcome, in the epoch it joined. A new member on a
  client before this version gets only the current key from an updated adder. A history share
  still waiting to be sent (the adder was offline) goes out only if the adder saw the member stay
  in the group since the addition: after a removal (and maybe an addition from the join on) it is
  dropped. With
  history from the join on, the adder sends only the new epoch key, which the other members derive
  themselves.
- The choice is part of the signed change and settled before signing (guests: always from the join
  on); a client refuses to commit an admin's signed full-history add of a guest. One exception: the
  import device, under the signed import policy, seals the keys of the import of a conversation to
  the guests the import's mapping named there, added from the join on like any guest (§4.10,
  "Guests in imported conversations"). No other device ever shares history with a guest.
- Without an explicit choice the client uses the signed workspace default, never the server's
  per-channel setting, and shares full history only with users the signed roster lists: the server's
  "this user is not a guest" isn't signed, so a user the client can't vouch for gets history from the
  join on. (Signed per-channel history settings and a signed guest list would lift this; until then,
  sharing full history with others takes the explicit choice in the add dialog.)
- The person adding someone chooses **"Share history"** (on/off) in the add dialog:
  - members: default **on** (full history); the default is an admin setting,
  - guests: always `from_join`.
- Admins can additionally lock the choice per space/channel (e.g. "never share history here").
- Server membership change and MLS commit happen in one transaction from the server's point of view;
  if no member is online, the server queues the add and the next member who comes online completes it.
- If the commit's answer is lost, the content keys the new member needs are sent once the commit is
  merged (§4.6, "Lost commit answers"); if sending fails, they are queued and sent later.
- **Nobody to add yet.** A person who hasn't set up the app has no device, so there is nothing to
  put in the group; a person whose devices ran out of key packages can't be added either. The
  conversation (a DM, or a channel the person is added to) is made anyway and the server lists
  them; the adding device keeps a pending addition with the history choice it settled. It costs no
  network while it waits: the person's first device (`device_add`) makes it due; a full sync (at
  start, and after the gateway's resume window expired, when that event may have gone by) asks for
  the device lists of up to 50 waiting people again, at most once per `rejoin_retry`. It is then
  committed like any add (the signed change is made when committed, so it is never stale). Without
  key packages it is retried after `device_add_stagger`, doubling up to `rejoin_retry_max`; when no
  device passes the checks (signed device list, credential) it isn't retried until the person's
  next device. It is dropped once the person is in the group or the server no longer lists them.
  A DM keeps its setup record (§4.6) so that a founding race with the person's first device is
  settled as there: the record counts as done while it only waits for a first device (no repair
  runs), the pending addition then resumes the DM's setup, and a missing key package is the
  setup's own retry. Only the adding device holds the pending addition (robustness audit, F2).
  The conversation shows "X hasn't set up the app yet" (or "… can't be added yet") meanwhile.
  The wait for a first device ends after `pending_addition_expiry` (default 90 days, noted from
  when the adding device began to wait): the pending addition turns into a small marker and the
  conversation says "X never set up the app" instead; a DM's setup record that only waited for the
  device is dropped. The marker costs nothing but a device-list check at a full sync (like any
  waiting addition), and X's first device, should it ever appear, still makes the addition due.
  An account the identity provider sync made before the person's first sign-in
  (provisioning.md §6) is such a person, and the trust model doesn't change: the account and its
  "not yet signed in" mark are the server's word, like any account a sign-in makes, so the server
  gains no power over a group. Its membership on the server is not membership of the group; that
  needs the signed addition of a member allowed to make it, committed by members, or for a public
  channel the person's own signed self-join, and the first device passes the usual checks (pinned
  identity, signed device list).

#### 4.3.1 Key package lifecycle

Others add a device with one of its MLS key packages. Packages expire, so a device that stays enrolled
for months must keep fresh ones on the server:

- **Lifetime.** A package is valid for 83 days from its creation, starting one day before it (a
  creator whose clock runs fast still makes packages others accept). That is the longest range
  openmls accepts. openmls checks lifetimes against the system clock, so they are made from it.
- **Server.** The server checks every uploaded package (encoding, signature, ciphersuite, lifetime)
  and records its expiry. It hands out only packages that stay valid for at least
  `key_package_min_validity_secs` (42 days), so members who process the add weeks later (a device
  that was offline) still accept it, and it deletes the others. Packages that expire within
  `key_package_renewal_window_secs` (56 days) count as "expiring soon", not as available, and an
  expiring last-resort package counts as missing.
- **Device.** A running client checks every 6 hours (and after every full sync) and uploads new
  packages when fewer than its target are available, and a new last-resort package (replacing the
  old one on the server) when it has none that stays valid. So regular packages are replaced after
  about 27 days and the last-resort package rotates on the same schedule.
- **Private parts.** openmls deletes a regular package's private part when a welcome uses it. At
  every check the device also deletes those of packages that expired, and of last-resort packages
  a newer one replaced on the server, each `key_package_retention` (client, 30 days) later, for
  welcomes still on the way (#148). A last-resort package counts as replaced only once the server
  confirmed its successor's upload: after a lost answer the server may still hand out either, and
  both stay. Nothing is deleted before the device read all its welcomes since its gateway last
  connected (also a resumed session: a desktop that slept for weeks may have welcomes waiting) or
  a full sync started, nor while it reads them (asking to be added back tops up the packages
  mid-sync); the 6-hour check reads the welcomes first (#395). A welcome for a package it no
  longer holds makes it ask to be added back (§4.6) instead of losing the conversation, unless the
  server no longer lists the user in the conversation (or refuses its member list): such a welcome
  (replayed, misrouted, or for a conversation left meanwhile) is dropped. A group keeps its own
  leaf key, so deleting the package it was joined with changes nothing there. Lifetimes and these
  times use the system clock openmls checks against.
- **Wiping.** A deleted package's stored bundle (private init and leaf keys) is overwritten in
  memory before it goes, and so is every old copy of the MLS storage in the store's cache. The
  local database zeroes freed pages (SQLite `secure_delete`), and the native stores (SQLCipher on
  the desktop and in the server-side bots, sealed SQLite on mobile, §9.4) truncate their write-ahead log after a
  deletion, and after saves of the MLS storage at most every 30 seconds (a checkpoint costs two or
  three syncs and the MLS storage is saved for every processed message; measured when the storage
  was one record: about 20 ms per save at 64 KiB, 320 ms at 1 MiB; since #424 a save writes only
  the entries that changed, §9.5). Until the truncation, a deleted record's old page is in the log
  and, not yet overwritten by its zeroed version, in the database file. Inside a group of writes
  (§9.5) the purge waits for the commit, and a truncation can only finish once no connection
  holds a snapshot that reads from the log.
  - **In both SQLite stores (issue #1684; the SQLCipher store since storage plan S2,
    docs/unread-model.md §9)** the purge runs on a connection and a thread of its own, never on
    the engine's writing connection: nothing waits for a purge that can't finish. Every connection
    of the store in the process (the writer and the read threads' connections, §9.5) reports when
    its transactions begin and end, and the purge truncates as soon as they are all idle. It
    writes the log back with a passive checkpoint first, beside the writes, so the truncation, which
    holds SQLite's write lock, only has what came since (issue #2530); the bound is the same.
    **The bound:** a deleted record leaves the files at most `max_delay` (default 10 s,
    `LogPurgeLimits`) after its group of writes committed, plus the time the reads open at that
    moment still take and a few checkpoints; a saved MLS storage's old version at most 30 s plus
    that. Past the delay, new groups of writes are held back (reads never are): with no new
    commit, a read that begins after the log was written back reads the database file alone, so
    only the reads that were already open can keep the log, and the truncation follows when they
    end. A write is held at most 5 s (a safety valve against a read that waits for that write; it
    is logged), and a failing disk lets writes go and is retried. Another process's reader (the
    iOS notification extension) can keep the log beyond the bound while it reads; the purge
    retries every half second, and the extension's own store purges the same way.
  - **On mobile: stop, close, crash.** Stopping the engine (the app goes to the background) asks for the purge
    and waits up to a second for it, if one is pending (issue #2609): asked for and not run yet (a
    deletion, a saved MLS storage within its 30 s), or a write since the last purge that freed a
    secret, or a commit of another process since the last look (the iOS notification extension,
    whose marks stay in its memory; SQLite's data version and the commit stamp tell it from this
    process's checkpoints). The store marks a write itself (`Table::freed_on`): a deleted record (of any table
    but identifiers, positions, counts and presence), any write of a table that holds keys, MLS
    state, unsent or decrypted content or access grants (and of every sync record but the
    cursors'), a removed message, and a message whose content or earlier versions were replaced. A
    wake that only received messages frees none of that: every push ends in a stop, and it no longer
    pays a truncation for nothing. Closing the store tries once more, and SQLite checkpoints
    the log again when its last connection closes. A crash (or a kill) before the truncation
    leaves the log on disk: every opening of the store asks for a purge at once, which finishes
    before any read thread is open, so the bound after a crash runs from the next start.
  - **On the desktop and the bots (SQLCipher)** the store has one connection and no read threads
    today, so the purge finishes as soon as the writer's group ends; the bound above holds the
    same. Opening the store asks for a purge at once (a log a crash left), and closing it purges
    what the 30-second interval kept back.
  So old storage records are not left in the files for somebody who later gets the database key
  (#391, #417), beyond the bound above. The first start after #391 rebuilt each
  database once (`VACUUM`), wiping free pages left from before; a rebuild that fails (full disk) is
  tried again on the next start. Copies the file system or the flash controller keep are
  out of reach; the browser's IndexedDB gives no such control. The listing and the wiping rely on
  how `openmls_memory_storage` 0.6 keys bundles; a test fails when a new version changes it.
- **History of a first add-back.** A user whose first device can't open the welcome that added
  them (its package deleted, or opened but not joined) is added back (§4.6). The content keys the
  adder shared for a full-history add went into the group the device never joined, so the member
  that adds it back seals that history to it again, checked against the signed addition it merged
  (§4.6, "Keys a device added back missed", #400). An addition from the join on brings nothing
  from before it, also after an add-back. Losing a welcome needs one that waited past the
  package's lifetime plus `key_package_retention` (about 72 days after the server handed it out),
  or a network error at the exact moment of joining.
- **One bad device.** The adder checks every claimed package (signature, lifetime, credential, the
  user's signed device list, not revoked from this group, the device and user the server claims)
  and leaves out bad ones with a warning, so a revoked or broken device doesn't keep its user's other
  devices out. Adding a user fails only if none of their devices can be added.
- **Joining.** A welcome is accepted without checking the lifetimes of the leaves already in the
  group: a member whose leaf still comes from its key package would otherwise make the group
  unjoinable once that package expired. A lifetime bounds when a package may be *added* (RFC 9420
  §7.3); the committer and every member check that then. Credentials are verified as always.

### 4.4 What the server sees

Plaintext metadata: conversation ID, sender user and device, timestamp, message ID (server Snowflake)
and client message ID, thread ID, `content_key_id`, size, **list of mentioned user IDs** (needed for notifications, §7), the "urgent"
flag, and whether the text addresses the whole conversation (`is_channel_mention`: `@channel`,
`@here` or `@all`, set by the sending device, for members who let those push them; notifications.md,
"Per-conversation filters"). Reactions are encrypted messages, so not even reaction counts are visible.

Encrypted: text, attachments, attachment names, reactions, edits, polls, link previews, drafts, a
channel's shared notes (§4.11), which custom emoji a message or reaction uses (§4.13), which sticker
a message sends (§4.14).

**Group mentions (`@accounting`, issue #206).** The sender's device expands them: from its sealed copy of
the user groups (`GET /user-groups/rosters`, refused to guests like the rest of the groups) it puts the
IDs of the group's members who are in the conversation into `mentioned_user_ids`, and records the handle
in `meta.group_mentions` inside the ciphertext so receivers show `@accounting`. No new plaintext field:
the server sees a list of IDs like for any mention, and doesn't learn that (or which) group was
mentioned. The IDs are the ones at sending: a later change of the group changes nothing about who was
notified, and receivers never look up who is in a group to decide this. Older clients ignore the unknown
field (`MessageMeta` isn't strict) and show `@accounting` as text, with the mention still counted for the
people listed.

What this means for `use_group_mentions`: because the list of IDs is all the server sees, it can't tell a
group mention from people typed one by one, and it can't check that the IDs on the list really came from
the group. Devices honour the permission (no suggestion, no expansion without it); the server enforces
the part it can: a sender without the permission in the conversation may name at most
`[limits] max_mentions_without_group_mentions` (default 10) people per message (`403` above that, also for
scheduled messages at sealing), on top of the limit for everybody and of IDs having to be members. A
modified client without the permission can still name up to that many people, or claim a handle in the
ciphertext for the text it shows, which only changes how that word looks. Anybody a mention names is
visible to the conversation as `mentioned_user_ids` always was, so a group mention shows other members
who of them it named, as any mention does; no more of the group than that, and guests read no groups.
The built-in `@admins` works the same way: the rosters list the active admins and owners as `admin_ids`
(members only, and only while the instance allows `@admins`), and the device expands from that list.

Typing indicators are plaintext metadata too: a `typing` gateway frame tells the server that a user
types in a conversation, and for a reply in which thread (thread IDs are visible metadata anyway), never
what, and it forwards that to the other members (gateway.md). Clients
send at most one every 3 s while there is text in the composer, and none when the user turned "Show
when I'm typing" off (a preference of each device, on by default). Nothing about typing is stored, on
the server or the clients.

Read and delivered positions are plaintext metadata (notifications.md, "Read receipts"). The server
stores how far each member read (`read-position`, for unread counts and push) and, for DMs and group
DMs, how far a device of each member stored the messages: after storing new messages a device sends a
`delivered` gateway frame with the newest message ID it has (issue #598). That reveals nothing the
server didn't already see, since it hands every device its messages (gateway events and history
pages) and knows when. What other members learn is limited on purpose:

- **Delivered is an aggregate.** A member is told one message ID per conversation, "every other
  member has the messages up to here on at least one device" (`delivery_update`, `delivered_up_to`),
  never who has what. In a DM that is the other person's state; in a group DM it doesn't say whose
  device lagged.
- **Reciprocal and per user.** `send_delivery_receipts` (and `send_read_receipts` for read
  positions) is a per-user setting, default the instance's `[notifications] read_receipts_default`.
  Whoever turns it off neither sends nor sees it; while any other member has it off, nobody in that
  conversation sees the aggregate (their state is unknown, so the ticks never claim more than is
  true).
- **Bounded.** One position per membership (`memberships.last_delivered_message_id`), moved forward
  only; nothing grows with the history.
- Channels have no receipts of either kind.

Directory data, not encrypted: the server has to show and route by it, so it holds it in plain text
like the identity provider does. Space names, descriptions, colors and **pictures**; channel names,
topics and **pictures**; people's profiles and avatars. A space or channel picture and a profile
picture are uploaded to the server itself, which refuses SVG and re-encodes PNG, JPEG and WebP uploads
as PNG before storing them (profile pictures also as the middle square, and the identity provider's
pictures the same way, admin.md §3.12), and serves it only to people who may see the space or channel (changing a channel's picture
needs `manage_channel_properties`). Anything put into these fields is visible to the server operator;
content that must stay confidential belongs in messages.

MLS: the commits, welcomes and application messages of each group (opaque), and the newest MLS
`GroupInfo` per group (§4.6, "A further device joins on its own"): the group's public ratchet tree,
i.e. its member devices' certificates, which the server knows anyway, and the epoch's external public
key. It holds no secrets; a joiner still needs a credential every member accepts.

**Scheduled messages** ([scheduled-messages.md](scheduled-messages.md), issue #203). The server holds
a message sealed by the sender's device and releases it at its time. It therefore learns ahead of time
what it otherwise learns at the send: that a ciphertext exists, its conversation, sender and device, due
time, size, mentions and the urgent flag. It compares MLS epochs, not keys, since it doesn't know the
current key: in the epoch of the seal no commit was accepted since, so nobody was removed; once the epoch
moved, the message waits for a device of the sender to seal it again.

**Accepted risk.** A compromised server working with somebody removed before the message's time can hand
them the text, because they hold that key. The epoch check only stops an honest server. Before this
feature, reaching a removed member took withholding a commit from the sender; for a message scheduled
before the removal it doesn't. The product owner accepted this.

**Message IDs.** The sending client generates a random 128-bit **client message ID** before encrypting.
The AEAD associated data binds conversation ID, sender user and device, client message ID and
`content_key_id`, so the server can't move a ciphertext to another conversation, attribute it to another
sender or replay it as a different message. The server still assigns its Snowflake message ID on
receipt; that ID is for ordering, pagination and references, and is not part of the encryption. The
client message ID is stored next to it, unique per conversation; clients drop a second message with an
already seen client message ID (replay or duplicate delivery). Sending needs no extra round trip.

**Sender signatures.** The content key is shared by all members, so on its own it only proves "some
member wrote this". Every message is therefore also signed by the sending device's Ed25519 key over
the associated data, nonce and ciphertext. Receivers check it against the signing key from the
device's verified certificate (recorded from the MLS group members and the user's signed device list);
a message whose device key isn't known yet waits until it is. A device that isn't in the group yet
(a new device of a member) reads the history its key bag opens right away: for each message it can't
verify yet it records that one sending device's key, if the sender's signed device list (identity
signature, never older than one seen before) names the device, and only if the sender is a member
per the server or a device whose leaving time it knows. Every device runs this for messages it can't
verify yet, not only new ones. Every device keeps, per conversation and device, when the device last
left and last came back (the server times of the removal commit and of the commit that added it
back) and refuses what it signed while out: after it left (with the slack) and before it came back.
Only the last absence is kept, so an earlier one is forgotten once the device leaves again. The
message time compared is the server's message timestamp, which the signature doesn't cover (review
A10): a server could re-date a message, but the check stops a removed device on its own. Push
previews apply the same check. These records travel in the account data (§6.4):
every device that processes a removal or a return records it there, shares what it has locally
(also from before this version) at startup, at each full sync and before handing its key bag to a
linked device, and takes the records of the others into its check for all conversations whenever it
loads or merges the account data, before it decrypts anything. A device can't know removals that
none of the user's devices processed (or that only a device not updated yet knows). Edits, deletes and reactions are
messages too, so nobody can change or delete someone else's message. A delete also names the withdrawn
message to the server (`deletes`, its client message ID), which then removes that message's ciphertext,
or keeps it marked and hidden while a legal hold keeps the conversation (data-export.md §4.2); only the
sender's own message counts. The server keeps that the row was such a withdrawal (`is_withdrawal`),
which it learned from the request, so its unread counts leave it out (docs/unread-model.md §4.6). A device that left a conversation
(removed, or its user removed) can't add messages dated after it left and before it was added
back, if it was (five minutes of slack for clocks). Messages from before signatures existed are refused unless the client setting
`accept_unsigned_messages` allows them.

### 4.5 Attachments

Client encrypts each file with a fresh random key (XChaCha20-Poly1305, chunked for streaming), uploads
the blob to S3 via a presigned URL, puts key + hash + file name + thumbnail into the encrypted message.

Files larger than one part (8 MiB) go up as an S3 multipart upload (issue #153): the blob is the same
STREAM of 64 KiB chunks, cut into parts of 128 whole chunks (the header goes into the first), and each
part is encrypted and uploaded on its own through a presigned part URL. Chunk `n` is encrypted with
nonce counter `n` whichever part it is in (`AttachmentSegmentEncryptor`), so the parts join into
exactly the blob the one-shot encryptor would have made, and receivers see no difference. To continue
after a restart, the sender's encrypted local store keeps the file's key, the header (its nonce
prefix), the parts' `ETag`s, the offset and the SHA-256 state over the uploaded ciphertext; the hash
in the message is that state finished after the last part. The server sees the same as for a single
upload: sizes, part numbers and `ETag`s of ciphertext. In the browser, a picked file waiting for its
upload is kept as a `File` in IndexedDB (plaintext, like the mobile staging copy) and deleted once the
upload is done or cancelled; the desktop app stages such files in its data directory the same way.

Saving a file to disk on desktop and mobile streams too (issue #153): the ciphertext arrives piece by
piece into a partial file named after the attachment, in the app's staging directory (ciphertext only,
never plaintext). An interrupted download, also one an app that was killed left behind, continues
with an HTTP `Range` request from where the partial file ends; the presigned download URL is asked for
again each time. Only once the whole blob matches the hash in the message is it decrypted, chunk by
chunk, into the target file, which a failed decryption removes again: no unverified plaintext reaches
the disk, and the client writes at most the largest blob the announced size allows
(`encrypted_len` at the smallest chunk size), so a hostile storage can't fill the disk. The blob
format is unchanged; every attachment ever sent downloads this way. The browser still saves through
memory (up to 256 MiB).

The message list shows the encrypted thumbnail at once. On web and desktop it then loads the full
picture inline (up to 16 MiB, a few at a time), and the lightbox does for any image or video: the
client core downloads the blob, checks its hash and decrypts it in memory (desktop: `core_attachment`,
raw bytes to the webview; web: the core in the page), up to `MAX_VIEWER_BYTES` (128 MiB) on every
platform; bigger files are only saved, except videos, which stream (below). A file is downloaded
once even when the lightbox asks for it while the preview's download runs: both get the same bytes.
While it comes down, the thumbnail carries the upload's progress ring. The page holds the plaintext only as `blob:` URLs in a session
cache bounded by bytes (`teamcraft-ui` `media_cache`), revoked once evicted and no longer shown.
The full file is never written to disk unless the user saves it; only the inline rendition of a still
picture (at most 960 pixels a side) is also kept in the persistent media cache (§9.6), sealed like the
local store. "Copy image" draws that image into a canvas
in the page; "open in a new window" opens a blank window of the page itself (`about:blank`, the only
window the desktop app allows) that shows the same `blob:` URL. Neither creates a URL the server or
anyone else could load.

**Videos.** The sender's browser (the core has no video decoder) takes the poster frame, about a second in,
and the length from the file itself through a `blob:` URL it streams from, so even a large video is not read
into memory; the JPEG goes in as the thumbnail and the length as `duration_ms` of the attachment's details in
the encrypted message (optional; older clients ignore it). The message shows the poster with the length as a
badge. A click plays the video in the row (one at a time, paused when scrolled out of view) when it is at most
64 MiB, as the player gets the whole decrypted file as a `blob:` (`MAX_INLINE_VIDEO_BYTES`); bigger videos
open in the lightbox. The desktop app's CSP allows `media-src 'self' blob:` for this, as the web client's does.
In WebKitGTK (the Linux desktop app) the row plays the video from a stream instead (below), and so does
the lightbox when the file is already in memory: WebKitGTK plays some valid MP4 files from a `blob:` only to
their first frame and stops without an error (a phone's, with the audio track first, an empty edit and a
large free box before the media), and the same file from a stream in full. Nothing more is written to disk
for it.

**Streaming playback** (#200). The lightbox plays a video of any size while it streams, without holding
it in memory: the player reads the file in ranges as from a web server, and the core answers each
range from the encrypted blob (`teamcraft-core` `media_stream`). It asks the storage for just the
chunks the range covers (an HTTP `Range` request on the presigned URL) and decrypts them at their
position (`AttachmentRangeDecryptor`). The blob's hash is not checked first, as it covers the whole
blob; each chunk is authenticated on its own instead: its position and whether it is the last are
part of its nonce, and the file's key is its own. So a chunk the storage swapped, moved, dropped or
took from another file, a blob cut short or made longer (also by a wrong length from the server,
which only decides where the core expects the last chunk) fails to decrypt, and the player gets
nothing the sender didn't encrypt in the place the sender put it. Only video types the webviews
play stream (`streamable_type`), and the player is told that type, never the sender's own.
- A stream is opened per video and named by a random 128-bit token in the player's URL, never the
  file's ID; a few are open at once (`MAX_OPEN_STREAMS`, the oldest closed for a new one), a read
  answers at most 2 MiB, a few reads run at once, and the page closes a stream when it no longer
  shows the video. The presigned URL is asked for again after five minutes or a failed read.
- Desktop: the shell answers `http://127.0.0.1:<port>/<token>` from a loopback server (hyper) that
  starts with the first stream (CSP `media-src http://127.0.0.1:*`). A request needs a token of an
  open stream and the server's own `Host` (against DNS rebinding); the answer to a range is the
  whole range, streamed one read after the other as the player takes it, and stops when the player
  closes the connection. WebKitGTK plays no media from a custom URI scheme and doesn't ask again
  after a short answer, hence the server.
- Web: the service worker answers `/media-stream/<token>` (same origin, `media-src 'self'`) with a
  stream it pulls from the page whose player asked, over a `MessageChannel`; the page's core reads
  and decrypts, and the bytes move to the worker without a copy left in the page. The worker keeps
  nothing. Only the tab that runs the core streams, and only while a worker that streams controls
  it (it answers `/media-stream/ready`); otherwise, and in a follower tab, the file opens whole as
  before, up to `MAX_VIEWER_BYTES`. The storage's CORS rule must allow the `Range` header.
- A stream that loses the network shows "try again" instead of "can't be played"; a player waits
  longer for a streamed video's first frame before it counts as unplayable (30 s instead of 8 s).
- A video counts as unplayable when the webview reports an error, when its length and size don't
  come in time, or when its clock stops while it plays with what comes next at hand (checked every
  8 s, 30 s for a stream; a stream waiting for its bytes is slow, not unplayable). That is remembered
  for the session: the row and the lightbox then say "can't be played here" with "Download" and,
  in the desktop app, "Open in video player", and no player comes back on its own.

The mobile apps (#200) show the poster with the length and the size, and a tap opens the player: Media3 on
Android, AVFoundation on iOS, with the device's decoders. There the core streams the blob into a plaintext file
in the app's private downloads, as it does for every file opened on a phone, so a video of any size stays out of
memory; that folder is trimmed to 1 GiB at start, least recently used first, and wiped with the account. The
player reads that file only: Android through a file data source; iOS refuses an HLS playlist (by extension,
type or first bytes, whatever the sender calls it) and forbids all references in the file
(`AVAssetReferenceRestrictions.forbidAll`), so a hostile video can't make the phone load an address. AirPlay
is off and picture in picture is off while the app lock is on, as both show the video outside the app. Media3's
demuxers parse the untrusted file in the app's process (in Java and Kotlin); the codecs run in the system's
media process. A format the device can't decode says so and offers another app.

**Live Photos and Motion Photos** (#2181). A picture can carry a short video, its motion part: a second
attachment of the same message, encrypted with its own fresh key like any file and named from the picture's
details in the encrypted message (`motion`: the motion's attachment ID, key, hash, name, type, size and
length). It is not one of the message's files of its own, and older clients ignore the field and show the
still picture. The server sees two attachments of a conversation and can't tell that one belongs to the
other. Only the sending phone does media work: iOS asks the picker for the Live Photo's paired video (the
share extension copies the Live Photo's bundle and the app takes the video out of it) and converts it from
HEVC to H.264 MP4; Android cuts the MP4 out of a Motion Photo's JPEG (Google's `MicroVideoOffset` or
`Container:Directory` XMP, Samsung's `MotionPhoto_Data` marker; `teamcraft-core` `motion_photo`, fuzzed),
sends the JPEG without it and converts an HEVC clip to H.264 (Media3 Transformer, without sound: the
motion always plays muted). The clip's metadata goes as the picture's does: Android blanks its `udta`,
`meta` and `uuid` boxes (where cameras write the location) into `free` boxes of the same size
(`motion_photo::strip_metadata`), iOS converts with `AVMetadataItemFilter.forSharing()`. The picture and its motion go up as one send
(one message, one idempotency key): the message waits for both, a motion that fails for good leaves the
picture still and shows the sender the motion as not sent, and cancelling the picture cancels its motion.
The apps send a motion part only while the server's `motion_limits` (`GET /me`, admin.md §3.2.6) allow it
and it is within their size; the user can turn motion off for their own sends on their phone. Receivers
take a motion part only on a picture, as a `video/*` file of at most 64 MiB without a motion of its own;
anything else shows the still picture; web and desktop read at most 64 MiB of it whatever the sender
claims (`viewed_file`), the phones at most what its claimed size allows. The motion is downloaded only when it plays (hover or the badge on
web and desktop, a long press or the badge on the phones; with reduced motion never by itself), and a clip
the device can't decode leaves the picture still, never an error.

**Audio** (#802). An audio file (`audio/*`, or by extension when the type is generic) is a card with the app's
own player. Nothing is downloaded until play is pressed; then the core decrypts the file in memory like a
video, and the app's one `<audio>` element (not part of the page's layout) plays it from a `blob:` URL. One
attachment plays at a time; the URL is revoked when another one plays, the conversation is left or no card
shows the file any more. Files above the user's limit (`AudioLimit`, 16 to 128 MiB, default 64 MiB) are only
saved. The length the sender's browser read from the file's metadata (`duration_ms`) shows before playing.

**Voice messages** (#204). A voice message is an audio attachment like any other; its details in the
encrypted message also carry the sender's `waveform` (one loudness byte per bar, at most 64 written and 128
accepted, `teamcraft-client-api` `voice::Waveform`) and its `duration_ms`. The server sees an attachment
of some size, nothing more (`teamcraft-core` test `voice_messages`); an app that doesn't know voice
messages shows the plain audio file. A receiver drops a waveform outside the bounds and shows the file as
plain audio. The recording is Opus: the desktop app and the phones record with the call's audio input
and libopus into Ogg (`teamcraft-media` `voice_recording`, 24 kbit/s); browsers use `MediaRecorder` with
Ogg or WebM Opus, and Safari's MP4. Recordings in progress live in a private folder of the app that is
emptied at every start; a take to send moves into the upload staging folder, which the core empties once
it is uploaded. Where the platform's player reads neither Ogg nor WebM (iOS, the macOS webview), the app
decodes the decrypted file to a WAV in a private folder that holds it only while it plays
(`voice_decode`; the desktop decodes from memory), no longer than the longest any workspace may
allow (not the current limit, so older messages play whole) and than the file's size can hold, so a
small hostile file can't fill a disk. Sign-out ends a recording and deletes every take and decoded
file; on the desktop, so does a reload of the page that owned them. Nothing about what was said is logged; nothing is sent without
the user's press. The review of a take plays it from that private folder, on this device only.

Which voice messages the user played is personal: it travels in the account data (§6.4,
`voice_played`), not to the server or the sender. The phones play on in the background and on the lock
screen. The system's media controls (lock screen, notification, headset, car, and every app the user
gave notification access) show "Voice message" and the app's name; never the sender, the conversation or
tags from the file, which is another member's content. With app lock on, playback pauses when the app
leaves the screen and the controls go, so nobody plays messages without unlocking the app.

An attachment's file is untrusted content from another member. Only images, videos and known audio types get
a `blob:` of their own media type; everything else is opaque bytes. SVG is a document that can carry scripts,
and a `blob:` URL has the page's origin, so an SVG is never shown as itself: the page decodes it in an
`<img>` that is never attached to the document (no scripts, no network), draws it into a canvas and
shows only the resulting PNG. Thumbnails of SVG are drawn by the sender's browser the same way, or by
`resvg` on native platforms, with no DTD, no resources loaded and limits on size, element count and
`<use>` expansion (`teamcraft-core` `svg_thumbnail`).

A reply to one picture of a message with several (issue #241) names its attachment ID and carries a copy
of its thumbnail and its name, inside the encrypted reply, never the file's key: the quote gives nobody
the file, and it stays when the picture is deleted or expires, as the quoted text of a reply always has.
While the quoted message still has the picture, readers show that message's thumbnail rather than the
copy, so a sender can't put another picture under someone else's name. A forward of one picture carries
that attachment's reference (key and hash) and nothing else of the message, neither the other files nor
the text; like every forward it reuses the blob, encrypted inside a new message for the target.

**Files of drafts** (#1220). A file attached to an unsent draft goes up as it is attached, encrypted like
any attachment with a fresh key, and announced as a draft's file (`is_draft`). The server holds it for the
uploader only (nobody else may download it) and deletes it after `limits.draft_file_retention_days`
(default 30) unless the uploader keeps it (`POST /attachments/{id}/keep`) as the message goes out;
removing it from the draft deletes it (`DELETE /attachments/{id}`). Once up, the file's reference (its
key, hash, name, type, size and a thumbnail of at most 6 KiB) moves into the account data (§6.4), so the
user's other devices show it in the draft and send it without uploading it again; a larger thumbnail
stays on the device that made it. Sending keeps the file first: one the server no longer has (removed on
another device, or held too long) fails, and the message goes without it. Clients count a file as
expired a day before its hold would end by the attaching device's clock: the composer marks it and
won't send until the user removes it, and the device that picked it uploads it again from the file it
still has. Keeping is refused for a conversation the uploader can no longer post in; the file stays
held and is swept. The server learns what it learns of any upload (a size, a conversation, when), and
in addition, through `is_draft`, that a file was attached to a draft and not (yet) sent, and through
the keep when it was sent; not the draft's text, nor which message carried the file. Servers that publish no `draft_file_retention_days`
in `GET /me` hold none: there a draft's files wait on the device and go up with the message.

On phones (Android, iOS) a draft's files don't go up when they are attached (#1585): the app attaches them
with `travel: on_send` (`DraftFileTravel::OnSend` of `AttachDraftFiles`), so they wait on the device like
the files above, survive the app being killed, and go up with the message when the user taps Send; a
picture edited before sending goes up only as edited. Mobile data isn't spent on files the user may still
change or drop, and the server learns of them only as a message's files. The draft's text still travels
in the account data; the files don't show on the user's other devices. Desktop and web attach with
`with_draft`, the default, and keep the behaviour above.

#### 4.5.0 Previews of files

A received `.md`, `.html` or `.pdf` file, or a text file (`.txt`, `.log`, `.json`, `.csv`, `.yaml`, `.toml`,
`.xml`, `.ini`, `.conf`, any `text/*` type; by media type, or by extension when the type is generic), can be
opened as a preview in the app, up to a size the user chooses (`PreviewLimit`, 2 to 50 MiB, default 10 MiB;
a larger file shows its size and the download, and is not loaded). The preview works from the file the client
core already downloaded and decrypted, in memory; nothing leaves the client. The file is untrusted, so each
kind is shown in a way that can't run its code or reach the app:

| Kind     | Shown as                                                                                       |
|----------|------------------------------------------------------------------------------------------------|
| Markdown | the app's own renderer (the message subset: a tree of elements, no HTML string); "show source" |
| HTML     | a sandboxed frame, see below; "show source"                                                    |
| PDF      | the vendored PDF.js, see below                                                                 |
| Text     | plain text in the text viewer, see below                                                       |
| Table    | delimited text (CSV, TSV, …) as a table of text cells, see below                               |

**Text.** Text nodes only (`crates/teamcraft-ui/src/text_preview`): nothing in the file is read as HTML or
Markdown, and addresses in it stay text (no link is made, nothing is fetched). The bytes are read as UTF-8,
UTF-16 or, when clearly text in no Unicode encoding, Windows-1252; a file with NUL bytes or many control
characters is binary and not shown. Terminal escape sequences in logs are never acted on: SGR colours become
one of sixteen colours of the stylesheet, every other sequence (cursor moves, titles, OSC 8 hyperlinks,
device controls) is removed, and an unterminated one hides nothing beyond its line. JSON is formatted only on
request, after `serde_json` accepted it, by re-indenting its tokens, with nesting (128 levels) and the
formatted size (64 MiB) bounded so a small hostile file can't blow up. Only the rows in view
are in the page, at most a million lines are indexed, and finding is capped (10,000 matches), so a large
file can't exhaust the page.

**Table.** Delimited text (`.csv`, `.tsv`, `.tab`, `.psv`, `text/csv`, `text/tab-separated-values`, and a
text file whose lines clearly are one) can be shown as a table (#2341, `teamcraft-core`'s `text_preview/table.rs`). The separator
(`,` `;` tab `|` `:`) and quote character are sniffed from the first 100 records, or picked or typed by the
user; fields follow RFC 4180 leniently. Cells are byte ranges of the decoded text and drawn as text nodes
only, like the text view. The table is parsed in steps, capped at a million rows, two million cells and 256
columns (the view says what it left out), and only the rows in view are in the page. A file that turns out
to be no table (rows of different lengths, a quote never closed) is shown as text with a note. The view's
choices are kept per file extension in local storage; nothing about the file's content is stored.

**Text and tables on Android and iOS** (#2342). A downloaded text or delimited file opens in the app instead of
another app. The decoding, separator sniffing, table parser and find are the code of the desktop and web
viewer, moved to `teamcraft-core` (`text_preview`) and exposed by `teamcraft-ffi` as one `TextPreview` object
per open file. Opening, parsing and finding are `async` exports (the UI thread never waits, #2184); the apps
ask for the few rows on screen, so a large file takes no memory of the apps' own (the text lives once in
the core), and they read at most the first 10 MiB, cut at a line break. A binary file is refused and offered
to another app. The file is shown as text nodes only; nothing in it is read as markup, no link is made.
Match ranges are UTF-16 offsets within a line or cell. The choices (view, separator, header, wrapping) are
kept per file extension in the app's preferences.

**HTML.** An `<iframe sandbox="" srcdoc="…">` with the strictest sandbox (no `allow-scripts`, no
`allow-same-origin`: an opaque origin that reaches nothing of the app, its storage or its tokens; no forms,
popups, top navigation or downloads). The document starts with its own policy,
`default-src 'none'; img-src data: blob:; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'`
(also set as the frame's `csp` attribute): no script, no connection, no remote image or font, so opening a
file tells no one that it was opened. The page's own policy applies to the frame too (`srcdoc` inherits it),
which is stricter still: inline `<style>` blocks are blocked by `style-src 'self'`, so a previewed file shows
with the browser's default styles. Links in the frame do nothing; the file's `http(s)` links are listed under
the preview and open in the system browser (desktop) or a new tab (web), with the address as the label.
The list is read from an inert parsed copy of the file (`DOMParser`).

**PDF.** PDF.js, vendored and pinned (`crates/teamcraft-ui/vendor/pdfjs-<version>`, the npm package's
`pdf.min.mjs`, worker and the decoders' WebAssembly, unmodified, no CDN), loaded as a separate module when the first PDF opens, so the
first-visit bundle is untouched. It runs with `isEvalSupported: false`, no
scripting (the scripting sandbox is not shipped) and no annotation, form or link layer: pages are canvases
plus a text layer for selecting text and searching. Memory stays bounded: only pages near the viewport are
drawn. A document that can't be opened or drawn, or isn't open after 45 s, gives way to a message with the
download, and the preview closes in every state (#835).

#### 4.5.1 Share links for external download

A file shared in a chat can get a link that anyone can open in a browser, without an account:

```
https://chat.example.com/f/<share-id>#<file-key>
```

- The part after `#` (the file key + encrypted file name) never leaves the browser – browsers don't send
  the fragment to the server. The server only serves the ciphertext; a small download page decrypts it
  in the browser (WebCrypto) and saves the file.
- Every file already has its own random key (§4.5), so the link exposes exactly that one file.
- Options: expiry date, max downloads, optional password (key wrapped with Argon2id(password) on top),
  revoke at any time (server stops serving the ciphertext).
- Server sees: that a link exists, for which blob, download count and times, downloader IPs.
- Limitation, stated in the UI: the download page's JavaScript comes from the server. A compromised
  server could serve a page that leaks the key from the fragment. That's the known weakness of all
  browser-based E2EE downloads (e.g. Firefox Send) and acceptable for files people deliberately share
  with outsiders. Mitigation: the page is a small, versioned static bundle with Subresource Integrity,
  and the desktop/mobile app can verify its hash.
- Admin controls: on/off, max expiry, which roles may create links (default: members, not guests).

**Implemented (client side):** the fragment is `version || flags || key material || name nonce ||
encrypted name`, base64url. Without a password the key material is the file key; with one it is
`salt || Argon2id parameters || nonce || XChaCha20-Poly1305(Argon2id(password, salt), file key)`,
using lighter parameters than the backup passphrase (32 MiB, 3 passes) because the download page
runs them in WebAssembly, and refusing parameters outside the backup's limits when opening, so a
hostile link can't make the browser allocate absurd memory. The file name is encrypted with the
file key. The server serves the links (`/api/v1/shares`); the download page is the web app's
`/f/<share-id>#<fragment>` route (`share_download.rs`), which needs no session: it reads the
fragment in the browser, asks `GET /api/v1/shares/{id}` for size and password need, asks for the
password if the link has one (a wrong one is told apart from a damaged link and doesn't count as a
download), counts the download with `POST /api/v1/shares/{id}/download`, and streams the ciphertext
through `AttachmentStreamDecryptor` into a `Blob` it offers to save. Neither the whole ciphertext
nor the whole plaintext is one buffer, the file is only offered once the end of the stream
authenticated, and files above 1 GiB are refused with a hint. The blob is always
`application/octet-stream` (a shared `.html` never renders in the page's origin), and the sender's
file name is shown and saved without bidirectional controls, control characters and path
separators. The signed-in app's chunks are not loaded for the page.

*A failure on the way doesn't burn a limited link.* The server counts when it hands out the URL and
returns a random **grant**; its hash is stored with a deadline (`shares.download_retry_minutes`,
default 10). A retry that presents the grant gets a fresh URL without counting; a second
downloader replaces the stored grant, whose retry then counts again (fail safe). Revoking or
expiry end a grant too. The page keeps the grant in memory only.

*The fragment stays in the address bar* so a reload still works; the trade-off is that it is in
the browser history and in what a person copies from the bar. The page sends no referrer
(`Referrer-Policy: no-referrer`, never cached) and the fragment never reaches the server or the
logs. Revoking links and the options dialog are separate (#501).

**Thumbnails:** the sender's client makes a preview of image attachments (decoding capped at
40 megapixels) and puts it next to the file key inside the encrypted message. It is turned upright
by the photo's EXIF orientation and is at most 640 pixels on its longer side: a JPEG (quality 80),
or a PNG when the picture has transparency. A preview larger than 96 KiB is made smaller or lower
in quality, since it counts against the message's size limit. Receivers read the format from the
bytes; clients before 1.0.2 sent 320-pixel PNGs, which still show. The apps decode AVIF themselves
(#2588; pure Rust: `mp4parse`, `rav1d` without its assembly, `yuv`): the size is read from the
header and checked before decoding, the decoder holds the frames to the same limit, and it runs on
a thread of its own so a panic costs the thumbnail, not the app. HDR pictures (PQ, HLG) are
tone-mapped to sRGB; grids, layered pictures and animated AVIF get no thumbnail. Android before 12,
whose decoder can't read AVIF, draws AVIF pictures from the core's decode too.

**Decrypted files on the device:** downloads are decrypted into the app's private storage, one
folder per account, which doubles as the cache that reopens pictures without downloading them
again. The least recently used files go when the folder grows beyond 1 GiB (checked at start); all
of them are deleted at sign-out.

### 4.6 Who may change a group

Member clients only commit membership changes signed by someone allowed to make them: a member with
`manage_members`, a channel owner, a space admin or a server admin. Roles are anchored in a signed admin
roster rooted in the server owner's identity key, so the server can't add anyone (including itself) on
its own. See [admin.md](admin.md) §2.

- A membership change (add user with history choice, remove user, remove device) carries a random
  128-bit change ID, the conversation ID and the group epoch the signer saw, and is signed by the
  actor's device key; the device certificate travels with it.
- **Freshness.** A change is committed and accepted only in the epoch it was signed for or up to 32
  epochs later, and only if no other signed change about the same user was committed since it was
  signed and the device was already in the group when it was signed. Each device keeps the epoch it
  joined and the recent "user touched in epoch N" entries next to its MLS state. So the server can't
  replay an old "add Mallory" after Mallory's removal, not even to a device that joined later and
  never saw either. An admin who isn't a member signs for the epoch the server reports; if the epoch
  moved on too far before a member commits, the change is dropped and has to be made again.
- **v1: the signed change travels in the authenticated data of the MLS commit**, made by an online
  member (for admins who aren't members: the next member client that comes online, admin.md §2.2).
  Every member merges a commit only if the signed change verifies, the actor is authorized, its change
  ID wasn't applied before, and the commit's add/remove proposals do exactly what the change says.
  MLS external proposals from a registered admin key are a later option; the signed change format
  stays the same.
- **An admin outside the group lets no admin in against the policy** (admin.md §2.4, issue #816).
  The actor whose authority counts is the signer, not the committer. A signer who is in the group
  (and no guest) may add anybody: members' clients see who is in the group, but not who holds
  `manage_members` or owns the channel (channel roles aren't signed yet, issue #380), so that part
  is the server's word. A roster owner or admin who isn't in the group may sign any change for the
  members to commit, except bringing an owner or admin of the roster into a conversation that
  isn't an open public channel (as the conversation's visibility shows): themselves or another one
  alike, only under `admin_self_join = visible`. Clients before 1.0.9 checked only the admin's own
  self-join and still commit another admin's addition of an admin; a member on 1.0.9 or later
  refuses that commit, falls out and is added back into the group with the admin ("Falling out
  and coming back", below). This version never commits what an older one refuses, so the group
  doesn't split either way.
- **An admin's self-join is committed by a member, not by an external commit** (issue #908,
  evaluated, not adopted). Under `admin_self_join = visible` nobody decides, but a member's device
  still has to commit the signed self-add, so with every member offline the admin waits. An MLS
  external commit from the group's `GroupInfo` would let the admin's device join alone. It doesn't
  hold up against the threat model, for four reasons:
  - **No floor for the `GroupInfo`.** A further device refuses a `GroupInfo` older than the last key
    switch its user's devices saw (above). An admin who was never in the group has no such floor, so
    the server could hand out an old `GroupInfo` whose tree still holds a member removed since and
    fork the admin into a group with them. Whatever the admin writes there, the removed member reads,
    and the "joined as a workspace admin" line appears only in the fork. A signed "this is the
    current epoch" from a member would close this, and needs a member online, which is what the
    external commit was meant to avoid.
  - **The refusal must hold.** Members enforce `owner_approval`, `disabled`, a fresh roster and the
    `from_join` share (§4.7) by not committing. An external commit is sequenced by the server before
    any member judged it, and openmls merges it on the joiner's side at once. Members that refuse it
    can't undo it: they fall out of the group, and the only device that merged it is the admin's
    ("Falling out and coming back", below), or in a strict channel they stop at that epoch until an
    admin's rewind (§4.6.2). So a hostile or just outdated admin client could split or pause every
    private channel it is not allowed into. Today a refused self-add changes nothing for the members.
  - **It gains little.** A `from_join` addition switches the content key (§4.2). The joiner can't
    have the current one and must not, so it could write only with a key it made, and read nothing
    until a member's app handled the commit. Every member who writes is online and handles it first,
    so the admin reads from the same moment as with a member's commit. The external commit would only
    let the admin post into a channel nobody reads at that time.
  - **The `GroupInfo` would go to non-members.** The server serves it to the group's members only. For
    an external self-join it would serve it to every instance admin it lists in the channel, under
    every setting (the policy check would be the server's word): the tree's devices and identity
    certificates, which the server knows anyway, and the epoch's external public key, which lets
    anybody with an accepted credential start the join. The server learns nothing new; the admin
    learns the member devices before the members let them in.

  The line every member writes stays unforgeable either way: it comes from the verified commit
  (admin.md §2.4.2), and an external commit would carry the same signed change in its authenticated
  data. Revisit once membership commits are signed per channel (§4.6.2, issue #878) and a member's
  device can publish a signed, fresh epoch statement the joiner checks. Until then the admin's app
  says what happens instead of waiting: "Adding you" while a member is online, "No member is online;
  you are added when one is" when none is (from presence, gateway events), "You are a member" once
  its device is in the group, and after `self_add_retry` without a commit that the request may have
  been refused, with "Request access again" (admin.md §2.4). The request is kept in the device's store
  and posted again on its own, also after a restart or while the admin's device was offline.
- **Deactivation suspends, removal rotates keys** (admin.md §3.2.1). Deactivating an account changes
  no group: the user's devices stay members and new messages are still encrypted to them, so a
  reactivation needs no recovery and no re-adding. The server refuses the account every request
  and sends it no pushes, but it is untrusted: a compromised server could keep delivering that
  ciphertext to a suspended user's devices, which can still decrypt it. That is the residual risk
  of a suspension. "Remove from all chats" closes it: the admin's client signs the user's removal
  from every channel, members commit it and the epoch keys rotate; then the server revokes the
  devices. It is not undone by a reactivation. The automatic removal after
  `remove_deactivated_after_days` is the server's alone and changes no group (A8); those users are
  listed for admins until one removes them. Admins should remove people who left the organization
  rather than only suspend them. §4.6.4 says what a leaver can read at each stage.
- **Exception: further devices of existing members.** A commit may add devices of users who already
  have a device in the group without a signed change, because each device is cross-signed by its
  user's identity key (§3). Removing anything always needs a signed change.
- **Exception: a further device joins on its own.** A new device of a user who already has a device
  in the group joins without waiting for anybody, with an MLS **external commit** from the group's
  `GroupInfo`. Every committer sends the `GroupInfo` of the epoch its commit starts (signed by the
  committer, with ratchet tree and external public key) along with the commit; the server keeps the
  newest one and serves it to members for the current epoch only (or a member publishes it for the
  current epoch when a device asks and none is there). The joiner verifies every leaf of that tree
  against the pinned identities (as for a welcome) and joins only if its user is in the tree and
  the device isn't. That the `GroupInfo` is current is the server's word, so it could hand out an
  old one whose tree still holds a member removed since, and fork the new device into a group with
  that member. The user's devices therefore record in their account data (§6.4) the epoch of every
  content key switch in each conversation (removals, "from join" additions, rejoins); the joiner
  compares the epoch inside the signed `GroupInfo` (not the server's envelope) with that floor and
  refuses an older one. The floor is only as fresh as what the server let the user's devices see:
  a removal commit withheld from all of them isn't in it, and a key bag the server serves (on
  recovery with the passphrase, a passkey or the organization) may be an old one. A device enrolled
  that way therefore never joins by external commit; only a device that got the key bag from
  another device of the user over the link (§5) does. The others wait for a member. Members merge an external commit only if it carries nothing but the
  external init (no removals, no authenticated data), its new leaf's certificate verifies against the
  pinned identity, the user's signed device list names the device (failing closed: a user without a
  verified list can't add devices this way), the user already has a device in the group and the
  device wasn't revoked from it: the rule of an unsigned device addition, stricter on the device
  list, so who may add whom doesn't change. The device's own credential is what authorizes it; nobody else
  can join this way. openmls merges an external commit at once, so the joiner forgets the group if
  the server refuses it; if the answer was lost and the server took it, the next try finds its
  device in the tree and asks to be added back (below). Without a `GroupInfo` (the last commit came
  from an older client, or the device's floor may be stale) the device posts a device-add request
  into the group's queue (`TCDA`, the user ID): members who see it, also later when they come
  online, check that the user's signed device list names the sending device and add it to that
  conversation's group like a colleague's new device. A member handles one device's request once
  per `rejoin_retry` in each conversation; repeats (a device asking too often, a server replaying
  entries) cost it no requests (#187). **The current key of a further device.**
  A further device reads history with what the user's key bag holds, but the bag's current key may
  be one from before a key switch the user's other devices hadn't uploaded yet, which a removed
  member knows. So the device doesn't write with it: when it joins (by external commit or from a
  welcome, unless it was added back) it stops using it (keeping it for reading) and shows that it
  waits, and the key bag can't make it current again. Every member that merges an unsigned addition
  of a further device (an external join, or a member's commit, its own included) queues sending the
  group its current key as a bundle, ranked like an addition (`device_add_stagger` per rank, online
  users first), so normally one member sends; the others drop theirs once a current key arrives, or
  when the group switches keys anyway. A member hands over only a current key it had in the group
  since its own join (derived or received there, see "Keys a device added back missed"). If its
  current key is one only its key bag knows, which may be stale in the same way (and so is every
  current key from before devices recorded this), it makes a fresh random key and hands over that
  one: it is new and reaches only the epoch's members over MLS. It switches to the fresh key only
  once the bundle went out, so a failed send never leaves it writing with a key nobody has. The
  same rule holds for the current key in the history it shares with a new member; a device that
  waits for a key itself makes a fresh one when it shares history (that is safe), never for a
  hand-over. The waiting device takes the first current key a member sends after its join (the
  adder's history share for a new user, the hand-over for a further device; only members of the
  epoch can send it, the server can delay it, not forge it), or the next epoch key it derives
  itself. So any one member decides which key a waiting device writes with; members that handed
  over at the same time each keep their own key, and every member has all of them. Members on clients before this version
  don't send the hand-over: until a member with this version comes online, the device reads but
  doesn't write.
  `GroupInfo` larger than
  `max_group_info_bytes` (client, 256 KiB) is not sent, and the server stores a commit without one
  that exceeds its payload limit; such groups use the request. A further device joins DMs and group
  DMs the same way, but only into a group that already holds every participant the server lists: a
  DM group of one may still lose its founding race (below), and a device that joined it would be
  left in a group nobody uses. Otherwise it asks with the request and waits for a member. A DM this
  device opened itself is finished by its setup. The server can still put a user who isn't in a group into a
  conversation so that the device asks with a signed self-add (as before this change). The app shows "waiting for another device" until
  then. Neither way announces a join: the user was a member all along.
- **Exception: a device added back.** A device that fell out of the group (see below) can ask to be
  added back with a request it signs with its device key: conversation, the group's epoch on the
  server, a random 128-bit request ID and the device. A member commits "remove the device's old leaf,
  add the same device from a fresh key package" with the signed request as the commit's
  authenticated data. Every member merges it only if the request is signed by that very device
  (certificate against the pinned identity, the same signing key as its leaf), is for this group,
  is at most 32 epochs old, wasn't answered before, and the commit removes exactly that device's leaf
  and adds exactly that device. Membership doesn't change, so no admin signature is needed; nobody
  but the device can make it give up its leaf. Every member then switches to the new epoch's content
  key, which the device derives from its welcome. Clients before this version refuse such commits;
  all clients have to be updated.
- **Keys a device added back missed.** Content keys introduced while the device couldn't follow the
  group (a removal, a "from join" addition in between) would otherwise stay unknown to it. The
  member that added it back sends it the keys of the epochs it was a member in, as an MLS
  application message whose keys are sealed to the device alone: HPKE (RFC 9180, base mode,
  X25519, HKDF-SHA256, ChaCha20-Poly1305) to the agreement key in the device's verified certificate,
  with the conversation, the epoch, the sending member and the device in the HPKE info
  (`TeamCraft-v1 sealed content keys`). Other members see that keys went to the device, not which:
  they may not have been members in those epochs (a guest added from the join on). A sealed bundle
  never names a current key; the device opens it only if it is for this device, from that member, in
  that epoch, and only adds its keys to the ring. Which keys: each device notes, per content key,
  the first epoch it had it in the group (derived as the epoch's key, or received from a member in
  an application message of that epoch, which every member of the epoch got too), and, per member
  device, the epoch its leaf was added in, when it saw that. It sends the keys noted for epochs since
  both its own join and the device's addition, newest first, at most `max_missed_keys` (client, 512).
  Keys from the user's key bag or sealed to it have no epoch and are never sent on. **A device a
  full-history addition put in** gets that history instead (#400): every key of the ring, as the
  addition shared it, in bundles of at most `max_missed_keys`, since it may never have opened that
  addition's welcome (§4.3.1). A member sends it only if it merged that addition itself (a signed
  change that shared the full history with the device's user and added the device's current leaf;
  each device notes this per member device and drops it with the leaf), the change wasn't signed
  by the user it added (only a member who chooses to share history adds somebody with it, §4.7),
  the user stayed a member since (as for a history share still pending), and the server doesn't
  show the user as a guest by now (its word can only lower what is shared); when the server
  refuses to say who the user is, the device gets the missed keys only. Nothing else unlocks
  it: the add-back only names the device, so neither the device nor the server can ask for more
  than the merged addition shared, and a replayed or old request (above) at most adds the device
  back again. Whether the device ever opened its welcome can't be told (a device that only reads
  leaves no trace in the group, and the signed request can't say so without older members
  refusing the add-back commit), so a device that did join and fell out later gets that history
  again, which it had. A device the addition didn't put in (a further device of the user, which
  gets the history through the user's key bag), a device added from the join on and a user
  removed since get nothing of it. A member that joined after the addition can't vouch for it and
  sends only the missed keys; the members that saw the addition follow up (below). Members that
  merged the addition on a client before this version noted nothing and send only the missed
  keys. A member that joined after the device fell out lacks the keys before its join; so when a
  member added back a device and the committer joined after this member (it saw the committer's
  leaf added, or the committer added back, which starts its own record afresh), this member
  sends its own keys too, ranked among the members whose record starts before the committer's
  (online users first, then the oldest record, `device_add_stagger` per rank), unless a member
  that joined no later than itself sent them first. Members can't see what a sealed bundle
  holds, so in a group with members on clients before #400 a follow-up with the history of an
  addition is also dropped when such a member sent only the missed keys first; the history then
  waits until somebody adds the user again with it. Every bundle of a sealed share (keys a
  device added back missed, the history of an addition or of a new member, §4.3) goes out only
  while it is still due: a member that has to catch up with other commits while sending (an
  epoch conflict) checks again that the device still has the leaf it had when the share was
  decided and is still owed what is sent, so a removal, maybe followed by a new addition from
  the join on, stops the rest. Each device
  keeps the epochs of at most `max_missed_keys` keys (the newest, and its current key), since no
  more are ever sent. Clients before this version ignore the sealed bundles.
- Commits with other proposal types (PSK, re-init, external init, group context changes), from
  external senders, or whose update changes a member's user or device are rejected.

**Lost commit answers.** A device keeps its commit pending until it knows the outcome. Only an epoch
conflict (another commit won) or a definite refusal discards it. If the answer is lost (timeout,
killed app), the commit and the request that posted it are kept with the MLS state; the next look at
the group's queue merges it when the queue shows the device's own commit with the same bytes,
discards it when another commit took the epoch, and sends the same request again when the server
never got it. No new commit is made while one is pending. So a lost answer no longer leaves the
device an epoch behind its own commit.

**Removal order.** Removing a member, leaving and revoking a device are one recoverable operation,
so a crash or a lost answer can't leave a removed person in the group while the server no longer
lists them:

1. The client asks the server whether the removal is allowed
   (`GET /conversations/{id}/members/{user}/removal`, the same checks as the removal, nothing
   changes), so the group never drops somebody the server then keeps (a moderator removing an admin,
   the last channel admin leaving).
2. The MLS side goes first. A member commits the signed removal; an admin outside the group posts it
   for the members to commit (admin.md §2.2); somebody leaving posts a signed removal of themselves,
   also from a device that isn't in the group (for the user's other devices), which the remaining
   members commit (MLS doesn't let a member commit its own removal; the leaver's own devices skip
   it). A leaving device that is in the group waits until a member's commit removed it (it watches
   its own group, no polling) and posts the request again when it got too old to be committed.
3. Only then is the server's membership dropped (`DELETE …/members/{user}`, idempotent: removing
   somebody who is gone succeeds, so a retry or a second admin finishes instead of failing).

The client records the removal and the step it reached in its pending queue before step 2 and
finishes it on the next round (after a restart, on the next sync), so a lost answer or a killed app
is repaired by the device that started it. If the server refuses step 3 after step 2 (the remover
lost the right meanwhile), the entry stays and is tried again after `removal_retry` (1 hour), twice
as long after each further refusal up to `removal_retry_max` (24 hours). After `removal_attempts`
(6) refusals it shows as failed in the conversation ("removal failed – retry") and waits for the
user; until then a removal or leave on its way shows as pending, also a leave that waits for the
members' commit.

The goodbye of somebody leaving and the announcement of a removal belong to the pending entry, with
the message ID chosen when the entry is recorded: the goodbye goes out before step 2 (the leaver
can't write afterwards, so step 2 waits until it reached the server), the announcement after the
group's key rotation. A second round, a restart or the user leaving again finds the message in the
store and doesn't write it again, and the server deduplicates on the ID: neither is sent twice, and
a removal finished on a later round still announces it.

When the remover commits (a member removing somebody, or the leaver's device that waits for the
commit), every state in between is safe: before step 2 nothing changed; after it the removed devices
have no secret of the new epoch, whose key every member switches to (§4.2), even while the server
still lists the user. Two cases rest on a signed change that a member still has to commit after the
server's membership is gone: an admin outside the group, who can't see the group's queue, and a
leaving device that isn't in the group. An admin outside the group keeps watching its change for
`removal_watch` (30 days from the first signing; signing again doesn't extend it): at growing intervals it learns the group's current epoch from the
epoch-conflict answer to a post for an epoch the group has left (nothing is stored), and signs the
removal again once the group is half as many epochs past it as members accept
(`MAX_CHANGE_AGE_EPOCHS`, see Freshness), at most `removal_attempts` times. Signing again is
harmless when the first change was committed: members find nobody to remove. Once the server lists
the user again (an instance admin may see the member list) it neither signs again nor forgets the
removal: a hostile server could list the user while holding the change back. The removal shows as
unconfirmed in the admin console and the conversation until the admin chooses "remove again" (signed
and sent afresh) or "keep". The same holds for its server step resumed later (after a refusal or a
restart): the admin can't see whether somebody added the user back since, so the step isn't sent on
its own. A leaver's other devices drop the group when the server's removal
reaches them.

A later addition wins over a pending removal: the remover's own addition of the user, or a signed
addition its device sees committed (which Freshness makes newer than the removal), drops the
pending entry, and a server step tried again finds the user back in the remover's group and is
dropped too, so a retry days later never undoes the new membership.

Removals backed by a signed change finish without anybody being asked: the remover's device, an
admin's signed change in the group's queue, or a leaver's signed request is committed in the
background by an authorised member's client, which rotates the keys (steps above). Nothing about
somebody left in the group is ever shown to members (issue #661). A client notes users who are in
the group but missing from its cached member list and whose removal isn't on its way, but the cache
may be stale (a member who joined minutes ago, a missed event), so that is only a suspicion: the
client fetches the member list afresh, drops everybody it lists and keeps the fresh list as its
cache. Only a user missing from two fresh lists in a row counts as left in the group. Such a removal
rests on the server's word alone (its signed change got lost, or the server removed the user
without one, like a deactivated user removed from all chats by the server alone), so no client signs it (security review A8): meeting guests among them leave with their own
signed leaves ("Meeting guests" below); everybody else is logged and listed for admins in the
admin console. There an admin decides (issue #734): "Remove from the group" makes the admin's own
device, a member of that group, sign and commit the removal, which rotates the keys like any member's
removal; the server's word only put the user on the list. Members' clients don't claim key packages
for a user the server lists but who has no device in the group.

Deleting an account (admin.md §3.2.1) follows the same rule: the admin's client signs the removal
from every channel first, then the server deletes. Direct messages with nobody left to talk to (1:1
DMs, group DMs that would keep one other person) are deleted on the server with their ciphertext,
attachments and MLS state; the remaining participants' devices hide them on the gateway's
`conversation_delete` or, offline, on the next full sync (`deleted_conversation_ids`), and their local
history goes after a retention, as for a channel ("Deleting a channel or a space" below). One under a
legal hold, by its ID or through a held person, stays with its ciphertext until the hold is released
(data-export.md §4.2).

**Leaving an archived channel, or as the only listed member** (issue #1130). A channel's leave normally
waits for a member's commit. It doesn't when the device knows the channel as archived (nothing new is
written that the leaver could read) or the server lists nobody else (nobody would commit): the signed
request is posted as always, the server's membership is dropped at once, and the device drops the group
and its MLS secrets with that answer, not with an event the server could withhold. The members' devices
commit the request when they next read the queue, which rotates the keys before anyone writes again.
Waiting was never a protection against a leaver: a dishonest client wouldn't wait either. A hostile
server claiming "archived" or "alone" can only make an honest leaver go earlier.

Nobody watches such a request afterwards. If it is withheld, or ages past `MAX_CHANGE_AGE_EPOCHS` before a
member reads it (the group has to move on that far, which an archived channel doesn't), the user stays in
the group and shows up as left in the group for a workspace admin who is in it (above); the leaver's
honest device no longer has the secrets. An archived channel that lost its last admin has no channel
admin to look at this: it takes a workspace admin who is in the group. The goodbye message is left out in
an archived channel, which takes no messages; the server's own line says who left. Active channels
with other members still wait for the commit.

**Deleting a channel or a space** (issue #1130; `DELETE /conversations/{id}`, `delete_channel`;
`DELETE /spaces/{id}`, `delete_space`; who may: admin.md §3.1.1). The request marks the row, removes the
memberships and records the deletion for the members' devices in one transaction, with one audit row;
background work then clears ciphertext, attachments, pictures and MLS state in batches, and survives a
restart. A deletion needs no key and reaches no content, so an admin gains no access by it.

The last member's leave deletes a private channel that wasn't imported, and only if the client says so
(`delete_if_last`): without it the server answers `last_member` and the client asks, so a stale member list
can't delete anything. Public and imported channels stay without members: anyone could join a public one
and leave to delete it, and imported history can't come back.

**A signed deletion purges at once** (issue #1135). An admin's device signs the deletion of one channel,
and each member's device verifies it against what the device itself verified: `ChannelDeletionDocument`
(the channel, the group's epoch, the signing time), signed by a device key under its own log kind
(`WorkspaceLog::ChannelDeletion`), so it can't be moved to another channel or pass for a role entry. It
travels in the body of `DELETE /conversations/{id}`, the server keeps it with the deletion and hands it out
with the gateway's `conversation_delete` and a sync's `signed_deletions`. It doesn't go through the group's
queue with `post_admin_change`, as the follow-up first thought: the queue goes with the channel, and a
device that was away no longer has a membership to read it. A device purges at once only if all of this
holds:

- **The signer may.** One of:
  - an owner or admin of the verified workspace roster. The newest roster must carry a signing time and be
    fresh (`workspace_max_age`) at this device's time and at the signing time; the later one counts, so one
    of them being ahead can only refuse. Such a person needs no place in the group.
  - an `admin` of the signed snapshot this device accepted last (§4.6.1), verified against the key that
    snapshot names, who is in this device's group, **if that snapshot goes back to a workspace admin's
    entry** (`is_workspace_anchored`): their own founding or a list they looked at (§4.6.1, "What anchors")
    was accepted since the last founding, while this device's newest roster carried a signing time and was fresh at this device's time (not at the entry's,
    which the server sets; an entry that passes for roles without this takes the anchor away, as does one by
    somebody who has left the roster, or a stretch of the log this device can't verify, §4.6.1), and channel
    admins building on it carry it on. Moderators, members, space admins and custom schemes aren't signed
    facts and sign nothing that counts.

  A snapshot that goes back only to a founder's claim doesn't count.
  That claim is trust on first use (§4.6.1): a member and the server together can make one up for a channel
  from before signed roles, or for a device with no role state, which would otherwise purge every member at
  once. The cost: every channel created by somebody who isn't a workspace admin is founder-rooted, so its
  channel admin's real deletion takes the retention on the members' devices, until a workspace admin has looked
  at that channel's roles and confirmed them (§4.6.1, "What anchors"); nothing prompts them to. The owner chose this cost. Their device still signs, in case a verifying device has that entry by then.
- **The device is its user's.** The signing device must be on the signer's signed device list, read then
  from the server (the newer of it and the stored one), failing closed: no list, or none readable, refuses.
  A certificate alone has no expiry and outlives a device's removal. A removal the server withholds from this
  device isn't seen, as anywhere else lists are used.
- **It is for this channel.** The document names the channel's ID and nothing else that a person saw: not its
  name, its members or what the admin was shown (residual, below). This device knows the conversation as a
  channel. `kind` is the server's word and can change, so a device pins a conversation as direct the first
  time it sees it as anything but a channel, also just before a record of it goes while the group stays,
  like the notes to self: no signature purges a direct message, a
  meeting chat or the notes, once it has seen them so. A device told "channel" from the very first look has
  nothing to compare with (residual, below).
- **It isn't old.**
  - The server takes a signed deletion only for the group's current epoch, under the lock a commit needs too
    (`409 epoch_conflict`; the client signs again, at most three times). A device whose group is at a later
    epoch refuses it: a signature held back and replayed after the group moved on, also one for a deletion the
    server refused then. A device without the group can't tell, and judges nothing.
  - The signature is good for `signed_deletion_max_age` (client, 14 days) from `signed_at_ms`, and may be dated
    up to `signed_deletion_clock_skew` (client, an hour) ahead of this device's clock. Past that a real deletion
    takes the retention: a device away for longer loses only the speed, and the limit is what ends the use of a
    signature the server held on to.
  - A member told an epoch by the server signs only for one from its own group's epoch to
    `MAX_CHANGE_AGE_EPOCHS` (32) ahead. Otherwise it sends the deletion unsigned. An admin outside the group has
    nothing to compare with and takes what it is told, as in `post_admin_change`, so for them only the age
    limit bounds it.
  - A channel admin's signature purges at once only if somebody else signed a role entry of the channel this
    device accepted within `channel_roles_max_age` (client, 30 days), counted from that signer's own date and
    never from the server's (§4.6.3, part 3). Otherwise it takes the retention. A workspace admin's ordinary
    entry isn't such a signature (issue #1264, §4.6.1); their reviewed list or founding is. A workspace admin's
    deletion doesn't need this; the roster's window bounds them.
- **Nothing looks wrong.** A channel's role state or the workspace state with an alarm or a member's unexplained
  head (a sign of being shown different logs) purges nothing.
- **The server doesn't list it.** A claim about what the server still lists changes nothing, signed or not.

A device reads the channel's role log first, since the signer's role may be newer than its copy. The
server keeps the log of a channel deleted with a signature, for whoever was told of the deletion, until the
tombstones go (`deleted_conversations_kept_days`), so a device that slept through the deletion gets there
too. If the read fails, or the server leaves entries out, the device judges on the copy it has. A promotion it
missed then refuses, so a real deletion takes the retention; a demotion it missed still accepts (residual,
below). A device that verifies nothing treats the deletion as a claim (below), and a false claim purges nothing. Verifying is idempotent: the mark that lets the
purge finish after a crash is the same as for the user's own deletion, the server listing the conversation
again lifts it, and a replay finds nothing left, without asking the server anything. Verified purges count
towards the mass notice below, since a real signature on many channels is worth telling too.

**A space's deletion** is signed only by a workspace owner or admin, and counts only through the channels'
anchors (§4.6.5, "Signed space deletions", #1727). Which channels are in a space is `maybe_space_id`, the
server's word, so a server could relabel any conversation into the space being deleted and collect a
workspace admin's signature for it. So a channel purges at once only where its own anchor places it in that
space, confirmed; every other channel (no anchor, another space, a move nobody allowed, a name a member set)
stays a claim, **also on the deleter's own device** (issue #1162), which judges its own signature like any
member's: purging what the server lists in the deleted space at once would let it relabel a direct message
or another space's channel in and destroy the deleter's copy. Those channels are hidden with their history
kept for the retention, and count towards the mass notice, where a relabel shows as more than the user
deleted; a conversation the device pinned as direct it leaves alone. Other deletions that stay claims: a
space admin's (and so every channel of a space they delete), one under a custom permission scheme, the last
member's leave with `delete_if_last`, a channel without signed roles deleted by its channel admin, a direct
message deleted with an account, and a deletion from a client or against a server from before signed
deletions. Within 1.x neither side needs the other: a client before this version sends no body and gets the
old deletion from a new server; a new client's body is ignored by an old server (and `signed_deletions` doesn't
come), so the members' devices keep the history for the retention; an old client ignores the new field of the
event and the new list, and treats a signed deletion as a claim. Requiring a signature can't come before those
deleters can sign (a follow-up of #380), so unsigned claims still hide a conversation.

Residual risks:

- A workspace admin whose demotion the server withholds still counts until the roster they know gets too old
  (`workspace_max_age`, 30 days), without being in the group, wherever the demotion is held back. Heads members
  exchange raise the alarm that refuses a purge, if somebody has seen it. A demoted channel admin needs the same
  withholding and to be still in the group, and purges at once only within `channel_roles_max_age` (30 days)
  after somebody else last signed the channel's roles (§4.6.3, D1).
- A workspace admin's routine role entry anchors the whole snapshot it re-signs, so a founder's forged admin it
  carries along counts from then on.
- **The name an admin sees is the server's word.** The signature binds the channel's ID, the epoch and the time,
  not the name or anything else the admin saw. A server can show channel X's ID under the name "old-test", and
  one confirmation purges X on every member's device at once. It takes a real admin's real click, on a list the
  server wrote. Nothing here stops it, and a retention would have. §4.6.5 binds the name in the channel's anchor, and a
  deletion carries the name hash the admin saw (D3, #1725).
- A device that can't read the role log or roster, or that the server shows fewer entries, judges on its copy,
  which may still hold a demoted admin. Failing closed on a failed read wouldn't help: the server can answer
  with fewer entries instead.
- An admin who asked for a deletion has given the server a signature it may use while the group stays at that
  epoch and within the age limit, also after answering with a refusal. An admin outside the group can be told a
  high epoch, which leaves only the age limit.
- A conversation the server calls a channel from a device's first look is one to that device: pinning works
  only from what it has seen. It still takes a real signature on that conversation.
- The server can withhold a signature at any time, which only makes a real deletion take the retention.

**Without a signature that holds, a deletion is the server's statement.** The server can claim one for **any
conversation, all at once**: a channel, a direct message deleted with an account, by the gateway's
`conversation_delete` or a sync's `deleted_conversation_ids`. Clients can't verify who asked. Since the
local copy may be the last copy there is, a claim is not enough to destroy it:

- **What a claim does.** The device hides the conversation, drops its MLS group and secrets as for a
  removal, drops the work waiting for the server, and marks it as claimed deleted. The messages stay on
  the device for `deleted_conversation_retention` (30 days by default), then go with everything else
  kept for it: keys, staged files, drafts, saved messages, read state, search segments. A hostile server
  thus costs availability at once, and history only if nobody reacts within the retention.
- **What it can't do.** A claim decrypts nothing and adds nobody. **Notes to self** are never purged on a
  claim. A claim about a conversation the server still lists to the device, in the same list or when
  asked again after a gateway event, is forged or replayed and changes nothing; a claim for something
  the device doesn't know does nothing; a replay doesn't move the retention. The server listing the
  conversation again lifts the mark.
- **Mass deletions.** More than `suspect_deletion_count` (5) conversations, claimed or purged on a signature, within `suspect_deletion_window` (an
  hour), or more than `suspect_deletion_percent` (50 %) of the user's conversations from two on, are
  logged as suspect and the user is told once. No purge comes earlier for it: what protects the history
  is the retention; the notice is what makes people react within it. What a single claim shows is the
  conversation going away.
- **The user's own deletion.** A channel's deletion the user confirmed on this device purges at once
  there, by a mark set before the request. A space's deletion doesn't by itself: the device judges its own
  signature for each channel as a member's device does, and the rest are claims (above, issue #1162).
  The user's other devices verify its signature like anybody's, and treat it as a claim without one.
- **What it doesn't protect.** Retention runs on the device's clock, so a clock set forward shortens it.
  Local copies are the only thing kept: what a real deletion removed from the server doesn't come back.

A device that reads a commit late (it slept, or caught up after hours) verifies it against identities
pinned before processing: of whom the server lists in the conversation now, and of the user the
commit's signed change adds or removes and its signer, read from the commit's authenticated data
(which MLS doesn't encrypt). Somebody who was added and has left again since is no longer on the
server's list; without their pinned key the add commit was refused and the device fell out of the
group, with every later message unreadable until it was added back (issue #972). Reading the names
first trusts nothing: the change and every added leaf are verified as before. openmls spends the
commit's handshake key while it decrypts, so a refused commit can't be processed again; the
identities have to be pinned before.

A device that joins from a welcome made before somebody's removal pins the identities of everybody
the welcome's tree holds, not only of whom the server lists, and verifies every leaf as before; the
removal commit follows in the queue. openmls spends the device's key package while it decrypts the
welcome, before the tree can be read, so these identities can't be pinned first. If pinning them
fails for a network reason after that, the welcome can't be opened again; the device's leaf is in
the members' tree, so it asks to be added back like a device that fell out (below; signed for the
current epoch, which it learns from the conflict answer without a group), and asks again on a later
sync, after `rejoin_retry` doubled with every request up to `rejoin_retry_max` (24 hours), also
when posting the request failed.

The server refusing a member the group's queue (403/404) is quiet only when that is expected: the
device's own leave waits for the members' commit, or the server says the user is no longer in the
conversation at all (the conversation goes, as on the server's removal event, which the user sees).
Otherwise the group isn't marked caught up, the refusal is logged, and the conversation shows that
the server refuses this device the encrypted group and new messages may be missing: a server can't
make a member stop following a group unnoticed.

A revocation runs in the other order on purpose: the server first, so a lost device loses its
session at once, then the signed device list and the groups, again from the pending queue; a group
whose commit fails doesn't stop the others, and it is tried again.

**Falling out and coming back.** A device can still miss or refuse a commit the others merged (a bug,
a restored backup of the app's store, an old client). It notices when, with every earlier entry of the
queue handled, an entry from a later epoch comes. Then it asks to be added back (above) and keeps its
old group until the welcome arrives; it asks again after `rejoin_retry` (10 minutes) without one,
also when no later entry comes (its group's epoch is still below the server's). The
members queue the request like a new device of a colleague: ranked, so normally one commits. Each
answer costs a commit and a key package of the device, so a member ignores, with a warning, a
request for a device it saw added back less than `rejoin_cooldown` (client, 30 minutes) before
the request, by the server times of the commit and the request (#149); a member that joined after
that commit hasn't seen it and may answer once. A malicious member can thus delay a device's return
by up to one cooldown (30 minutes): an add-back that doesn't work for the device still starts it.
The
cursor stays before the later entries, so nothing after the welcome is lost. A device that joins
from a welcome reads the group's queue from the welcome on, also the entries it passed over while
it had no group (its own requests, others' entries it couldn't read), so a request it posted again
meanwhile doesn't make it skip keys sealed to it before that request. The keys of the epochs
it missed are sealed to it after the commit (above, "Keys a device added back missed"); the user's
key bag may hold them too.

**Asking again for a lost hand-over (issue #1878).** Every way into a group above ends with one
member's device doing one thing: committing an addition it holds, adding a further device, or
handing over the current key. When that one thing is lost (the member's device was offline when the
`device_add` event went by, its queued hand-over was dropped, an app was reinstalled), the waiting
device used to wait for good, with its messages held back unsent. So a device that is a member on
the server but can't write asks again, in two states:

- **In the group, without a current key** (it joined and no hand-over came, "The current key of a
  further device"): it posts a *current-key request* (`TCKR`, no payload) into the group's queue.
  A member's device that reads it checks that the sending device is in its own group's tree at the
  current epoch, and queues the same hand-over it queues for a further device's join, ranked
  (`device_add_stagger` per rank, online users first), so normally one member sends. The bundle
  goes to the group over MLS as before and the first current key a member sends ends the wait.
- **Not in the group** (no welcome came, no rejoin request is under way and it didn't open the DM
  itself, whose setup retries on its own; a channel's self-add doesn't count, since members may
  refuse that while a member holding the user's addition still commits it): it posts the
  device-add request (`TCDA`, its user ID) whether or not its user has another device in the
  group. Members handle it as before when the user has a device in the group (a further device).
  When the user has none, a member's device acts only if it holds that user's **pending addition**
  for this conversation (§4.3, "Nobody to add yet"): the addition it decided on and signs when it
  commits. The request makes it due now, keeping its attempts (so a request never resets the
  backoff of a user whose devices have no key package), at most once per `rejoin_retry` per
  conversation and user, whatever device the request names; it is then committed with the
  usual checks (the server still lists the user, the device passes the pinned identity and the
  signed device list). A member without a pending addition does nothing: a request never makes
  anybody decide to add a user. The adder's device keeps that pending addition also when its own
  commit failed after the server listed the user (an epoch race, a network error, no device that
  passed the checks), so the failed addition is tried again (issue #2718). In a channel, a device
  that can't join by external commit reads the group information the server serves as a hint:
  when the group holds no device of its user, it is no further device and posts the signed
  self-add as well, which the members check as any other (issue #2718: a user with a second
  device used to wait as a further device for good).

When: the device notes the state the first time it sees it, while a message waits in its outbox for
a key or it waits for a current key, and asks once that lasted `key_reask_retry` (client, 2
minutes). Each further request waits twice as long as the one before, up to `key_reask_retry_max`
(client, 1 hour), for as long as the state lasts; a new gateway connection (a reconnect, a resume
from sleep or the background, an app start) asks at once, but never twice within
`key_reask_retry`. The note goes once the device can write (a current key, a group) or is no
longer a member, and with it the backoff. A device outside the group that hasn't written anything
there doesn't ask on its own (a first device may be listed in a hundred imported conversations): it
reads with the key bag, and a pending addition still wakes on `device_add` and full syncs. Neither request is retried on a failed post beyond this
schedule; a post refused for an epoch conflict waits for the next turn too.

Idempotency: a request only ever makes due what a member already has queued or would queue for a
join, and each kind is deduplicated where it lands. A member handles one device's `TCKR` once per
`key_reask_retry` and its `TCDA` once per `rejoin_retry` in each conversation (repeats and replays
cost it no requests, #187), and wakes a user's pending addition once per `rejoin_retry` whatever
device the requests name, since the server can invent device IDs; the hand-over is one queued entry per (conversation, device) and is
dropped once any current key arrives or the group switches keys; the pending addition is one entry
per (conversation, user), gone once the user is in the group, and committed with a fresh signed
change whose freshness rules (above) stop a second commit for the same user. So a member coming
online to a queue full of requests from a device that asked many times sends one hand-over or
commits one addition.

Rate limits: the device's own schedule is the main one (at most one request per conversation per
`key_reask_retry`, then one per hour; a device-add request outside that schedule, from a sync
finding the device outside the group, waits `rejoin_retry` and twice as long after each, up to
`key_reask_retry_max`). The server counts each post against the user's write limit
(`[security]`, per user per minute, 429 beyond it) like any message; the device takes a 429 as a
failed post and keeps to its schedule. The server needs no new endpoint and stores the requests as
proposals in the group's queue, which it already accepts from members of the conversation.

What a hostile server can do with it, and what it can't:

- It can withhold or delay requests and answers, as any queue entry: the device keeps waiting and
  says so (#1882), no worse than before.
- It can replay old requests or forge new ones in a device's name: neither carries a signature,
  since neither asks for anything a member wouldn't do anyway. A forged `TCKR` makes members hand
  the current key to the group's own members over MLS, at most once per device per
  `key_reask_retry`; nobody outside the group learns a key. A forged `TCDA` for a user with a
  device in the group is the existing device-add request: the device is added only if its user's
  signed device list names it (§4.6, "A further device joins on its own"). A forged `TCDA` for a
  user without a device in the group only makes a member commit, sooner, an addition that member
  already decided on, for a device that passes the same checks, at most once per `rejoin_retry`
  per user and without resetting its backoff, so a flood of made-up device IDs costs the member
  one try per window; a member without such a decision ignores it.
- It can't get a device added that no member approved: a request adds nothing on its own, the
  server's member list is never taken as a member's decision, and every addition still carries
  either the user's own signed device list (a further device) or a member's signed change (a new
  user), which members check when they merge.
- It learns that a device can't write in a conversation, which it already saw: no messages from that
  device arrive.

A DM whose adder is still alone in its group (a founded group of one, waiting for the only other
person's first device) doesn't read its queue until the founding is settled (above), so it doesn't
see the request either; there the adder's full sync, which asks again whether waiting people have a
device by now, finds the device.

What it doesn't fix: when the only device holding a pending addition never comes back (the
import device of §4.10 stopped for good, an adder who left), nobody else holds the decision, so
the request goes unanswered. The conversation keeps saying that the device waits to be let in, and
a member can add the person again, which makes a new decision.

**Notes to self.** Every user has a DM with themself (`POST /dms` with their own ID; the server
returns the same conversation every time). Its only participant is the user, so its group holds only
that user's devices: the device that finds none after a sync founds the group like any DM's, and
the user's further devices join it as further devices (#179). Nobody else can be added; the server
never lists it among anyone else's conversations (except the import account's, while it imports the
user's history into it, §4.10). The apps show it as "Notes" pinned above the
direct messages (`ClientSettings::creates_notes_to_self`). Two devices opening it at once still get
one conversation: the DM's participants key is unique, and the request that loses the insert
returns the winner's conversation. A conversation is the notes only when its *participants* (the
people the DM was opened for, kept by the server also once one is deactivated) are the user alone,
never because the user is its only member left: a DM whose other person was deactivated stays that
DM (issue #643). Showing it is display only; the group's membership is unaffected either way.

**Re-founding the notes** (issue #910). The notes' group holds only the user's own devices, so when
all of them are lost (a private window was the only device, and the user recovers, §6), nobody is
left to add the recovered device: it reads the history from the key bag, but new notes would stay
locked for good. "Dead" is decided by the client from signatures, never from the server's word
(last seen, an unsigned revocation, a member list): the device founds the group anew only when

- the conversation is the notes (§ above) and the server lists nobody but the user in it,
- this device has no group for it, and
- the user's newest signed device list (verified with the pinned identity key) names this device
  with its signing key and **no other active device**. Without a list nothing is founded.

While the list still names another device (the lost one was never revoked), the device waits and
asks to be added, like any further device; the banner says that removing the lost devices in the
settings sets the notes up again. Revoking them (§3) makes the next sync check at once.

The new group starts with this device alone. The server keeps one queue per conversation, with
first commit per epoch wins, so the device advances the new group, on its own and unseen,
with empty commits up to the epoch the server's queue is in, then posts one real commit (a self
update with the new group information) for that epoch. No server change is needed. If the server
refuses it with an epoch conflict, a device of the old group committed first and is alive: the
new group is dropped and that device adds this one. Once accepted, the device starts a fresh
content key (the lost devices know the old ones; those stay in the ring and the key bag for the
history), and devices linked later join the new group as usual. A device of the old group that
still runs can't read the new group: it falls out on that commit and asks to be added back
(§4.6, "Falling out and coming back"), which only works if the user's list names it. At most
`max_refound_epoch` (client, default 1 000) epochs are skipped this way, and an attempt that
fails (an epoch conflict, a lost answer) is tried again only after `rejoin_retry`, so a server
can't make a device spin on a made-up epoch. The group, its cursor and the fresh content key are
stored in one group of writes (§9.5): after a crash the device has either no group (and founds
again, one epoch on) or the group with the fresh key, never the group with the old key.

This never applies to a conversation with another person's devices: those are added back by the
other members (§4.6, rejoin), never replaced by one device alone. What a hostile server can still
do: claim a DM is the notes, or withhold a newer device list while the device enrolls, so that a
device founds a group holding only itself. Nothing becomes readable to anyone else that way; the
user's other devices (or the DM's other person) are only split off until added back, the same
denial of service the server can always cause.

**Founding a DM, and finishing it.** A DM or group DM has no creator who must found it: whichever
participant's device first commits at epoch 0 owns the group, and the server keeps only that commit.
The device that opened the DM keeps a setup record until its group holds every participant it asked
for (from the user's own request, never the server's member list), and finishes a setup cut short
(crash, lost network) on the next open, or on a sync at `rejoin_retry` doubled per attempt, up to
`rejoin_retry_max`. It founds only when the server shows no group (epoch 0) and it has none. A group
of one that this device founded and nobody joined is given up only for a welcome that checks out:
every leaf verified against the pinned identities and active by its user's newest signed device
list, the tree holding exactly this user and the DM's other participants, and made by one of those
participants or by another device of this user, which a signed device list must name (fails closed:
a revoked device can't hand out the group). The founded group goes only after the join succeeded. The
server's word alone (an epoch conflict, a later epoch in the queue) never makes it drop the group,
so a server can't make devices drop and found again in a loop; it can only delay the DM. On giving
up, the founding content key stops being current but stays in the ring (and the account's key bag,
which merges by union), and the winner's key becomes current when it arrives. While such a device
waits for the winner's welcome (or for anybody's, when someone else founded), the DM shows "setting
up encryption", and after `dm_welcome_timeout` (default 2 minutes) that the setup failed; "retry"
runs the setup again and, if the welcome is still missing, posts a signed rejoin request so a member
adds this device (§4.6, rejoin), and the wait starts anew. Retrying never founds or gives up a group
by itself; the rules above still decide.

**Meeting chats.** The server creates a meeting's chat together with the meeting (docs/meetings.md),
so no client founded its group. Who gets in is decided by the organizer's and hosts' own actions,
never by the server's member list:

- **Founding.** Only the device that scheduled or started the meeting founds the group, right after
  the server created it (`set_up_meeting_chat`), like a group DM's: a setup record holding the users
  invited in that request (noted before the first request, so a setup cut short by a lost network
  or a closed app is finished on a later sync), founded only when the server shows no group and has
  no group information for it. It publishes the group's information at once (and once more on a sync
  while the group is still at epoch 0, until the server is known to hold it; an archived meeting
  asks no more), so the organizer's other devices join by external commit
  even while the group holds nobody else (an instant meeting). Any other device, the organizer's
  included, only joins: as a further device, from a welcome, or by a device-add request. It never
  founds, so a server that hides a group can't make a second device fork it. While the founder's
  setup is unfinished (an invitee has no device or key package yet) it keeps reading the group's
  queue, unlike a DM's founder: another device of the organizer may have joined its group or asked
  to be added (#796). The queue leaving it at epoch 0 while the server is past that proves nothing:
  commits of a group it isn't in can't be verified, and the epoch is the server's word. It keeps its
  group until the server accepted its join into the other one. The join runs apart from the
  device's MLS state and goes ahead only if the group information opens, every leaf verifies and
  the group's first member is this user (the founder knows from its own founding that it is the
  organizer's device, so here the server's word for the organizer plays no part). Otherwise, or
  without a key bag from a link, it asks to be added and keeps its group, until a welcome replaces
  it. Neither is held to this device's list of invitees: an admitted guest is on nobody's list, and
  the list can differ per device. A device whose own leaf is in the group information (a join
  whose answer was lost) asks to be added back, since members refuse an external commit that
  replaces a leaf.
- **Old meetings.** A meeting made before the server stopped founding these groups has a chat
  without one. The organizer's device founds it the first time the organizer opens or joins the
  meeting (the same `set_up_meeting_chat`, with the attendees as that device knows the meeting; it
  does nothing when the group is there) and publishes the group's information at once. Another
  member's device only gets the usual "not let into the encryption yet" until then. If two of the
  organizer's devices found it at the same moment, the server keeps the first group's information
  at epoch 0 (a second, different one gets `409 epoch_conflict` while the group is still in epoch
  0), and the second device gives its group up and joins the first by external commit; the same
  goes when one device's first commit wins the epoch. Epoch 0 is the only epoch where the first
  information stays.
  Only the organizer's devices may publish a meeting chat's group information at epoch 0 (`403`
  for any other member), so a member can't take the slot the others join from. If the information
  at epoch 0 can't be joined (planted by the server, or not the organizer's group), the organizer's
  device founds the group anew and replaces it (`is_replacement`, allowed to the organizer while
  the group is in epoch 0).
- **Whose group.** The answer for a single meeting chat (`GET /conversations/{id}`) names the
  meeting's organizer. A device that joins the chat's group, from a welcome or by external commit,
  checks that the group's first member (the founder's leaf) is the organizer's device and refuses
  the group otherwise, so a member can't found the group and add the others. After a handover
  (#1720, "Meeting hosts" below) the founder is a former organizer: the group is accepted only if
  the signed host lists, followed from the founder's identity key (as the leaf's certificate
  verified it), hand the meeting to the organizer's key as this device pinned it. Remaining gap:
  the organizer is the server's word, not a signature, so a hostile server can name somebody else
  (a signed organizer in the invitation would close it); an invitee who places the organizer's key
  package at leaf 0 passes the check, which the anchor closes where the group carries one
  (§4.6.5, "Meetings (D10)", #1747: an anchor the invitee signed is refused, one without an
  anchor is judged as before unless the user's devices pinned the chat); and a group whose first
  leaf was reused after the organizer's first device was removed is refused as well.
- **Later invitees.** When the organizer saves a changed invitee list (`PATCH /meetings/{id}`),
  the organizer's device adds the new users to the group with signed adds (`update_meeting_chat_members`,
  from the list the organizer saved, never the server's member list) and removes the users taken
  off the list with a signed removal commit, so they read nothing new. The removals are noted on
  the device first and finished on later syncs if a commit fails; admitted guests and members are
  not on that list and stay.
- **Only invited** (#1726, §4.6.5, "Meetings (D10)"). The core takes a meeting's invitees by where
  each user comes from (`InviteeList`): users the organizer **added** on this device (the create
  request, the users an edit adds: in the request and on neither the list on screen nor the one
  read again before the save) count as they are; users from the **server's list** (a host's Join
  takes the attendees, an edit sends the whole list as the server had it, an edit finished after a
  restart has only the server's) count where they have a device in the group already (they came
  in through signed adds; guests aside), or where the organizer's newest signed invitee list names
  them: the device's pending choice, or else the newest statement verified against the
  organizer's pinned key (whatever its end). A user a verified commit took out of the group stays
  out until a verified commit adds them again or this device's own choice does: no statement lifts
  a removal, whatever its sequence, since statements and commits share no order and the server
  picks which statement a device sees. The device notes removals on every conversation's commits
  (the server's kind for it can't suppress them), keeps at most 1,000 per conversation, and drops
  them with the conversation's other records. A member a host admitted from the lobby is in the
  group, so the organizer's next edit carries them into the signed list. The server's word can only lower the list. Without a signed list (none
  published, a version 1 one, a forged or tampered one, one of another chat or meeting, or an
  older one than this device saw, which it refuses as a rollback) the server's list adds nobody
  beyond the group once the device's `minimum_client_version` reached 1.0.32, and as before until
  then. Anybody left out knocks at the lobby like anybody with the link. Removals need no
  signature: the server's word can only take people out.
- **Admission.** A host's "admit" in the lobby is the host's own decision: the host's device adds the
  devices the admitted user has at that moment, with history from the join on (§4.7), signed like
  any addition. Nothing waits for a device that appears later, unattended, since the server could
  register one of its own. Being made a member by the server alone lets nobody in.
- **Calls.** A call needs the device in the group (§8). Starting one first takes the next step of
  this device's setup, picks up a waiting welcome or joins as a further device; without a group after
  that, the call fails at once with "not let into the encryption yet" and a retry, instead of
  waiting for keys.
- **A call that grows.** A DM or group DM call that somebody adds people to moves into a new meeting
  chat (docs/meetings.md, "A call becomes a meeting"); the DM's group never changes, so the added
  people get none of its history. The adding device founds the meeting chat's group as above, with
  the users who are in the call as the call shows them *and* in the DM's own group (what its members
  agreed on in signed commits: somebody the server lists gets nobody in), plus the users it added.
  Only once the group is founded does it ask the server to move the call, so the others find the
  welcome waiting when they switch over. A retry founds nothing anew and adds only who is missing.
  The server's `call_move` event is only a trigger: the adding device announces the move in the
  DM's group (an encrypted `CallMoved` event naming the room, the added people and the DM call's
  ID), and another device follows only that announcement, decrypted in the DM's group (so its
  sender is a member), and only if it is for the call this device is in now (the call ID of its own
  join token) and the room's group, once this device is in it, holds nobody but the DM's members
  and the named people. Every device in the call follows such an announcement by itself, so the call
  moves together; its call screen says who moved the call and whom they added while it does (a
  flag only the adding device writes into its record leaves that notice out there). A followed
  announcement is deleted. A server that redirects the call, replays an earlier
  move in a later call, or a member who points it at an old room with other people in it, gets
  nobody's audio or video there.

- **Meeting guests** (#446). A guest has no account at the identity provider, but is a user of the
  server (kind `guest`) with a session token for one meeting (docs/meetings.md). Their browser page
  runs a normal client core with an **ephemeral device**:
  - *Identity and credential.* The page enrolls like any device (§3, §3.2): a fresh identity key,
    a device key, the signed device certificate (the MLS `BasicCredential`), key packages and a
    signed device list. The key bag the server requires with a new identity is wrapped with a random
    passphrase that is never shown. It is kept in the device's store only until the account is (so
    a retry after a lost response opens that bag again, §3.2, #2444), and goes with an abandoned
    setup; there is no backup and no recovery, a guest who loses
    the device (cleared site data) loses the guest's place, and the host admits the same link-holder
    again as a new guest. The store is the web client's encrypted store (§9). "Leave the meeting" deletes its
    database (only a guest device accepts that command), and a guest page opened later deletes the
    database an earlier page left behind (closed without leaving), as far as no other tab holds it
    open, unless it is the guest's own address coming back. *Reloading* (meetings.md, "Guests in the
    browser"): after the lobby entry the page seals the session token, the meeting, the chat, the
    guest's user and the organizer's fingerprint with a fresh random key (XChaCha20-Poly1305, label
    `TeamCraft-v1 guest resume`), keeps the ciphertext in the tab's session storage and puts the key
    only into the address fragment (`#r=`), which never reaches a server. A reload of the tab opens
    the session and the device's database again and asks the server for the lobby state; the server
    alone decides whether the token still counts. Session storage goes with the tab, so a stolen
    browser profile or history holds the key at most next to a copy a tab still has open (session
    restore). Leaving, a refusal, any 401 and a turned-away guest forget the copy.
    Otherwise the encrypted data stays in the browser until the next guest page; nothing reuses it,
    and the server deactivates the account when access ends. No push, no search index, no account data sync.
  - *The meeting link* (#987). A meeting has one link for members and guests alike,
    `<base>/meeting/<token>#v=<fingerprint>`, the same in "Copy link", the invitation e-mails and
    the calendar event:
    - The **token** in the path is 192 random bits from the server's operating system random source
      (`teamcraft_crypto::meeting_link`), base64url, 32 characters. It replaces the meeting's
      snowflake ID as its public handle: IDs are short and guessable, the token is not. The server
      stores it and resolves it to the meeting. It is **no secret from the server and carries no
      key**: it only lets its holder knock at the lobby. The organizer can make a new one
      (`POST /meetings/{id}/link`); the old token then resolves to nothing, the meeting's shared
      guest link is revoked with it, and the invitees get updated invitations.
    - The **fragment** holds only `v`, the fingerprint of the organizer's identity key (§3, hex).
      It is public data: nobody can decrypt anything with it. It tells the guest's page which
      device may let it in (below). A member's app copies the link with the fingerprint of the
      organizer's key as that device has it pinned; the e-mails and the calendar carry the
      fingerprint of the key the server holds for the organizer, because the server sends them.
      Browsers never send the fragment to a server.
    - Links of older apps (`#invite=<token>&k=<secret>&o=<fingerprint>`) still work: `o` is read
      as `v`, `k` is ignored. Personal links mailed before this change (`#invite=` alone, under the
      meeting's snowflake ID) work too, but only through the lobby (below).
  - *Knocking with a key of its own.* The guest's page trades the token for a guest session
    (`POST /meetings/join` with the token and a display name; no authentication) and waits in the
    lobby. Meanwhile it enrolls an **ephemeral device** as above: a fresh identity key, device
    key and key packages, whose HPKE init keys are the public keys the guest knocks with. Once
    they are published, the page reports its identity key's fingerprint with the knock
    (`PUT /meetings/{id}/lobby/me/device`; the server checks that the guest has a device, keeps
    the fingerprint with the lobby entry and sends `lobby_join` to the hosts, once). The link
    holds no secret, so nothing in it reaches the member devices: the guest's keys are the
    guest's own, made in the guest's browser.
  - *Admission seals the keys to the guest.* An organizer's device admits, or an admitter's the
    organizer signed (below): on a host's "admit" in the lobby, or by itself when the organizer
    chose "no lobby" **on that device** (a record the device keeps when the meeting is scheduled or
    edited there; on an admitter's device the organizer's signed list; the server's `has_lobby`
    and `is_by_link` never decide it) and the guest knocked with the meeting's token. Each
    admission by itself is shown on that device ("X joined with the meeting link", with "Remove"). The
    device pins the guest's identity key as the server presents it, admits only if it has the
    fingerprint reported with the knock, records the guest as a guest of this meeting with the
    end of their access, and adds the guest's device to the meeting chat's group with a signed
    add (§4.6), always with history from the join on. The commit starts a **new epoch**; the
    welcome is HPKE-encrypted to the init key of the guest's key package (RFC 9420 §12.4.3.1), so
    only the holder of that key can open it. The guest gets the secrets of that epoch and later
    ones, never a content key of an earlier one (no history share, §4.3): what was said before
    the admission stays unreadable. In the call the guest's device joins the meeting call's DAVE
    group like any member's (§8): the commit that adds it is another new epoch, and the frames of
    earlier epochs were encrypted under keys it never gets. A host's "admit" without a device of
    the organizer or of an admitter online makes the guest a member on the server only; the
    guest's page keeps waiting ("waiting for someone in the meeting to let it in") until such a device adds the device. If no app
    of the organizer was seen admitting by this flow (`PUT /meetings/admitter`, sent by apps since
    #987), the guest's page says the organizer's app needs an update: an older app asks for a link
    proof that guests no longer send and never lets them in.
    Members pin the guest's identity key on first use, mark the user "Guest (unverified)" in the
    chat, the member list and the call, and verify the certificate chain (identity key → device
    key → MLS leaf) exactly as for members. An identity key change for a pinned guest is refused
    like for anybody else (the server also refuses `replace` for guests).
  - *Who is a guest, and until when* (#1873; `teamcraft_core::meeting_lobby`, the one rule of
    every client's lobby: web, desktop, Android and iOS). The server's user kind decides neither.
    A member is somebody the owners' signed roster vouches for (`WorkspaceState::vouches_for_member`):
    an owner or admin, or an account the owners' apps noted (§3.1.4) that no owner removed by hand.
    - **On the admitting device** (a host's "admit", or a link arrival let in by itself), somebody
      in the lobby is let in **as a member** (their devices, no key check, no end) only if the
      roster vouches for them. Anybody else is let in **as a guest** whatever the server calls
      them: only with the key their page reported, after the key code was shown, until the end of
      access, and recorded on that device as a guest. Somebody the server calls a member, whom the
      roster doesn't vouch for and who reported no key, can't be admitted from the lobby ("Not
      confirmed as a member yet"; the organizer invites them instead).
    - **On the organizer's devices**, what they sign vouches for nobody by the server's word: the
      admitters (below) and the invitees an edit carries over from the group (§4.6.5, "Meetings
      (D10)") are only users the roster vouches for, the organizer and co-hosts of the host lists
      the device verified, and never a guest it knows of (`Client::vouched_meeting_users`). So a
      guest another device admitted, whom the server calls a member, is neither signed as an
      admitter nor carried over as an invitee.
    - **In the meeting chat, on every device** (#1926; `teamcraft_core::meeting_standing`, one
      rule for every decision a device makes in a meeting chat). A user is a **member** there if
      the signed roster vouches for them (an owner or admin; a noted account only while the roster
      is fresh, `workspace_max_age` at the commit's time) or they are the organizer or a co-host of
      the host lists the device verified. Before it verified any list, the organizer the server
      names counts only with evidence besides that word: the roster vouches for them, or the key
      the device pinned for them is the chat's founder's (§4.6.5). A device's own user named the
      organizer counts for how it judges itself, but not for whether the rule applies at all (see
      below). Somebody neither, but named by the organizer's admitters in force, is an **admitter**:
      they let people in and take guests out, nothing else. Everybody else is a **guest**, whatever
      the server calls them. The server calling somebody a guest, or the device having let them in
      as one, makes a guest of anybody but an owner, an admin or a host. Where a device verified no
      roster and holds no evidence of a host, nothing vouches for anybody and the rule of other
      conversations applies, as the membership rule of meeting chats did before (an instance has a
      roster once its first owner set it up, a server can't take a verified roster away, and an
      older roster replayed is refused). The rule decides:
      - the guests of the member directory that judges commits, so a guest's commit that touches
        anybody else is refused (`GuestOverreach`), also of a guest another device admitted whom
        the server calls a member. Judged over the group's own users as well as the server's list,
        so a guest the server leaves out of the list is judged all the same;
      - who manages others under the membership rule (members) and who only lets people in and
        takes guests out (admitters);
      - whether the device leaves others' changes to the members: a device whose user is a guest
        there commits only changes to its own devices and its own signed leave;
      - what the organizer's device signs: admitters, carried-over invitees (members only) and
        hosts (a co-host or new organizer the roster doesn't vouch for is refused,
        `CoreError::HostNotVouched`);
      - the "Guest" marks the apps show in the chat's member list and messages, and whom the leave
        prompt offers the meeting to.

      Outside meeting chats a device still counts as guests only those the server calls guests and
      those it let in itself. Whether a conversation is a meeting chat is the server's word, but a
      device that verified admitters for it or pinned its founder applies the rule whatever the
      server says now; a device with neither falls back to the rule of other conversations when
      the server relabels the chat (known gap). The apps' "Guest" mark shows no mark where nothing
      can be read (it fails open; display only, every decision above fails closed).
    - **Rollout.** No minimum version gate (the instances run one alpha release). Devices can still
      judge a commit differently while one of them hasn't read a newer roster yet (a member whose
      account was just noted): the same held for the membership rule of meeting chats before, and
      the member's own device judges itself by the roster it read, so it leaves others' changes to
      the members until it read the one that notes them.
    - **Residuals.** A plain member whose account the owners' apps haven't noted yet (first come,
      §3.1.4; never under manual signing) is a guest in meeting chats until it is: they can't be
      let in from the lobby, aren't named in a new admitters statement or as a host, and their
      device leaves others' changes (a colleague's new device, a signed removal) to the members.
      They still read and write in the chat. Admitters an earlier statement named keep working
      while it is in force.
    - **The end of access** the host's app asks for comes from the server's meeting end plus the
      guests' grace. The core caps it at the end of the organizer-signed admitters this device
      verified, read afresh, while it lies ahead, and otherwise at the guests' grace (two hours)
      from the admission (`meeting_lobby::guest_access_end`). A server that lengthens the meeting
      lengthens nobody's access; withholding the statement only shortens it.
    - **The signed end** (#1919; `teamcraft_client_api::meeting_schedule`, the one rule of the
      desktop, web and mobile apps, applied by the core's
      `Client::sync_scheduled_meeting_admitters`). The organizer's device keeps the schedule the
      organizer set on it: written when the meeting is scheduled there (the request's start, end
      and repeat rule) and changed by the edits saved there (only what they change). A meeting
      started there ("Meet now", or a call that grows into a meeting) names no times in its
      request: its record is the server's answer, but ending no later than
      `ClientSettings::max_instant_meeting` (default eight hours, as long as the server keeps
      such a meeting open) after the device's own clock at the start. The admitters' validity is the end of the
      meeting as the server lists it, but never later than that record says, plus the guests'
      grace: a server that lengthens the meeting after it was scheduled on this device gets no
      longer signature. For an occurrence of a series the record gives its length (the first
      occurrence's), from the occurrence's start; that start counts only between the series'
      first start and its `until`, and no further ahead than the upkeep signs (a day), so a server
      that names a far-off occurrence gets no long signature either.
    - **Residuals of the signed end.** A meeting the device has no record of (handed over to this
      user, scheduled on another device of the organizer, or before this record existed) is
      signed until the server's end. The days of a series aren't expanded on clients (that needs
      the instance's time zone): within those bounds the server can present a later occurrence
      than the rule gives, or one past the rule's `count`. A meeting lengthened on another device
      of the organizer keeps this device's shorter record; a statement signed longer stays in
      force (the device never signs a shorter end over a longer one of its own key).
    - **When the records go** (#1939). The device closes a meeting when the organizer cancels the
      whole meeting there, ends a meeting that doesn't repeat there ("End for everyone"), or when
      the meeting chat is purged or forgotten there (the meeting found through the one the app
      named for the chat at its setup). The last two also follow the server's word alone: its
      removal event, a refused queue, an unsigned deletion. Closing drops the lobby record (#987)
      and the schedule record, and first leaves a mark of the meeting (`meeting-closed/<meeting>`,
      its ID and this device's time of the close; the first close counts). The admitters' validity
      never runs past that time again (`meeting_schedule::admitters_until`), whoever brings the
      meeting back: a server that fakes a removal, re-adds the organizer and reports a longer
      meeting gets no longer signature than the meeting had when this device closed it, and a
      cancellation restored by anyone but this device's user is signed no further either. Without
      its lobby record the meeting's link guests wait in the lobby. Marks are kept for good (a few
      dozen bytes per meeting closed, with the two records as they were at the close); dropping
      one would hand the server that lengthening back. Notes of a schedule for a closed meeting
      keep no record.
    - **Restoring here** (#1983). The organizer's own restore of the whole meeting on this device
      (desktop/web and the apps, after the server took it; the server lets only the organizer
      restore) lifts the mark: the core puts the lobby and schedule records kept in it back as
      they were at the close, drops the mark, and the app signs the admitters again. It does so
      only when the restored meeting names this user as its organizer. Nothing new is signed for
      other devices: the mark is this device's own, and members and guests only ever see the
      admitters statement, whose end the organizer's key signs as before. Members' devices take
      the restore's end from that statement, never from the server. The validity follows the
      records kept here, so a server that lengthens the restored meeting gets no longer
      signature; a mark without kept records (closed before anything was recorded here) opens on
      the server's end, as a meeting without a record does. A meeting the server brings back by
      itself (its status, a re-added organizer) and a restore on another device of the organizer
      lift nothing here: it stays capped at the close. Restoring one occurrence touches no mark;
      a series' mark only comes from cancelling the whole series. A restore whose answer is lost,
      or an app that dies between the answer and the lift, leaves the meeting closed here (fails
      closed); cancelling and restoring it again lifts the mark with the records of the first
      close.
    - **Residuals of closing.** "Doesn't repeat", for "End for everyone", is the server's word: a
      server that lists a series as a one-off makes ending one occurrence close the whole series
      on this device. That only shortens: the series' later occurrences are signed no longer than
      until the close (the organizer schedules a new meeting). A cancel on another device of the
      organizer leaves this device's records until the chat goes. Records from before #1747 have
      no note of the chat's meeting and stay. A statement already signed longer stays in force
      until its own end (no shorter end is signed over a longer one of the device's own key).
  - *Comparing codes.* The server relays both the guest's key and the fingerprint reported with
    the knock, so binding one to the other stops a swap by anybody but the server, not by the
    server itself. Two codes close that gap for whoever compares them out of band (a phone call,
    the video once in, a chat elsewhere):
    - the guest's **key code** (the first 64 bits of the identity key fingerprint, as
      `1a2b-3c4d-5e6f-7a8b`): the guest's page shows its own; the host's lobby entry shows the
      code of the key the host's device pinned for that guest, the very key an admission adds;
    - the **organizer's code** (the same 64 bits of the organizer's fingerprint `v`): the guest's
      page shows the code of the `v` it anchors on; the organizer's app shows the code of its own
      key next to the guest links.
    Without the comparison the guest is exactly what the name says: "Guest (unverified)".
  - *How the guest verifies the admission.* The guest's device is marked as a guest device when
    it enrolls, and it accepts a group only from a welcome whose committer is a device of a host
    by the host lists that follow from the key with the fingerprint `v` (that key itself while
    there are none; the organizer after a handover, or a co-host: "Meeting hosts" below), or a
    device of an admitter the statement the current organizer's key signed for the meeting names
    (below). Anybody else's app refuses to let a guest in ("only the organizer's devices, the
    co-hosts and the admitters the organizer named can let guests in"), and
    so does the guest for a welcome from any other device: a **forged admission fails closed**. A guest
    device offered a group by external commit joins nothing. The check is about who added the
    guest, not about who is in the group (a group the server made with devices of its own can
    hold the organizer's published key package) and not about where a leaf sits in the tree, so
    a hostile server can't put keys of its own in for the people the guest talks to. The guest's
    client treats the members' identity keys like a member's client does: attested ones (§3.1;
    the issuer and client come from the server info, the JWKS from the identity provider
    directly) are pinned as attested, the rest on first use. Remaining gap: the guest still pins
    the other members' keys on first use where there is no attestation, and the member path
    (§4.6, "Whose group") still trusts the server's naming of the organizer.
  - *Admitters the organizer signs* (#1103). So that a guest isn't stuck while the organizer is
    away, the organizer's identity key signs who else may let guests in
    (`teamcraft_crypto::meeting_admitters`):
    - *The statement* names the meeting and its chat, the organizer's identity public key (the
      signer, so a guest who knows only `v` can check it), a **sequence** that only grows, an
      **end of validity**, whether admitters let people of the link in by themselves (the
      organizer's "no lobby"), and the admitters: user IDs, each with the identity key that
      certifies that user's devices. From version 2 it also names the meeting's **invitees** (user
      IDs, sorted; #1726, §4.6.5, "Meetings (D10)"), under the same signature, sequence and end.
      The identity key signs it under a label of its own (§2); at most 1,000 admitters, 1,000
      invitees and 64 KiB. Version 1 (no invitees) still verifies and says nothing about who is
      invited.
    - *Who is on it.* An organizer's device lists everybody with a device in the meeting chat's
      group as it sees it (the people the organizer's and hosts' own signed adds brought in) but
      itself and guests ("who counts as a guest", below), and only those it vouches for as
      members: the signed roster's, or hosts by the verified host lists ("Who is a guest, and until
      when" above, #1873), each with the identity key that device pinned. "No lobby" is that device's own record, as for its own admissions; a device without
      one keeps what the organizer's key signed before. It signs anew only when the list or the
      flag changed, or to make the list last until the meeting's access ends (its end plus the
      guest grace, also for a series' next meeting); the sequence is above the server's and the
      last one it saw, and at least the time of signing in milliseconds, so the newest of two
      organizer devices stays ahead. It publishes when the meeting is scheduled or edited and
      keeps the list current for meetings that run or start within a day.
    - *Invitees* (#1726). The organizer's device keeps the invitee list the organizer chose on it
      (the create request; an edit's whole list, see below) as pending, made on the newest verified
      statement with invitees it held, and signs that, or else the newest verified statement's list
      (a newer version 1 statement leaves the list as it was). A statement newer than the one a
      pending choice was made on (another organizer device's later decision, or this device's own
      once signed) replaces the choice, so a choice whose signing failed never overrides what was
      decided since. Users a verified commit took out of the group and nothing let in again are left
      out, so a removal is never signed back in, the device's own included after another device's
      earlier statement replaced its choice. A choice made before every app reads signed invitees is
      neither kept nor signed: it carried the server's list over unchecked. It signs version 2 only
      once the highest `minimum_client_version` it saw reaches
      `meeting_invitees::SIGNED_INVITEES_RELEASE` (1.0.32): an older app can't read version 2 and
      would drop the whole statement, admitters included. A meeting handed over keeps the former
      organizer's list as this device verified it, like "no lobby". A statement that names a user ID
      the device can't use counts as not verifying.
    - *The server* keeps the newest statement per meeting
      (`PUT /conversations/{id}/meeting-admitters`, the meeting's organizer only; a sequence not
      above the stored one gets `409`) and serves it to the chat's members, admitted guests too. It
      checks the shape only (IDs, size, the signature by the key the statement names), never whose
      key that is.
    - *The guest* accepts a welcome from a device the key of `v` didn't certify only if the
      server's statement verifies against `v`, names the chat and the meeting the guest joined, is
      in force by the guest's clock, isn't older than one the guest saw, and lists the sender's
      user with exactly the identity key that certified the sender's device (the leaf as the
      guest's client verified it). Anything else fails closed as before; a failed fetch is retried
      like a failed pin.
    - *Members* check the same against the organizer's identity key as they pinned it (the chat
      only: a member's device doesn't know the meeting's ID, and a chat belongs to one meeting).
      An admitter's device lets a guest in only if the list names its user with its own key; the
      guest would refuse its welcome otherwise. In a meeting chat only the roster's members and
      the organizer sign changes for others ("who counts as a guest", below); a listed admitter
      may besides add people and take guests out. Before a device judges such a commit by
      somebody the roster doesn't vouch for, it reads the list again, and it holds the list's end
      against the commit's server time, so every member decides alike. A device that can't read
      it judges by the list it kept; if it refuses, it falls out and is added back like any device
      that does ("Falling out and coming back").
    - *Lobby on:* a host's "admit" (the organizer or a chat admin) lets the guest in from that
      host's device if the organizer listed the host. *Lobby off:* an admitter's app in the
      meeting's call reads the lobby too (the server shows the members of a meeting without a
      lobby who came with the link, sends them `lobby_join` and lets them admit those) and lets
      them in by itself where the signed list says "no lobby", never on the server's `has_lobby`.
    - *Threat notes.* The list widens whom the guest trusts with its admission from the
      organizer's devices to the listed people's: people of the meeting who are in the group and
      read the chat anyway. A server can't add an admitter, move a list to another chat or meeting,
      or forge one. It can withhold the newest list or serve an older one: a guest or member that
      saw a newer one refuses the older (sequence), but a guest that saw none can be given an older
      list until it ends, and an admitter the organizer has taken off since can then admit that
      guest, with the server's help into a group of their own making. The end of validity (the
      meeting's access end) bounds that; a shorter one would strand guests whenever the
      organizer's app isn't opened before the meeting. Without a list (an organizer app from
      before #1103, nothing published yet) only the organizer's devices admit, as before. Remaining
      gap: the list is as good as the organizer's device's view of who is a guest, so a guest the
      server relabels as a member to it after another admitter let them in could get on the next
      list (the gap noted below).
  - *Meeting hosts* (#1720, docs/meetings.md "Hosts"). The organizer names co-hosts, who let
    people in and make guest links like the organizer, and can hand the meeting over. Both are a
    **host list** the organizer's identity key signs (`teamcraft_crypto::meeting_hosts`), so that a
    co-host's device can let guests in while the organizer is away, and a server can't make
    anybody a host:
    - *The list* names the meeting and its chat, a **sequence** that only grows, the **signer**
      (user and identity key: the organizer until this list), the **organizer from this list on**
      (the signer, or the one the signer hands the meeting to) and the **co-hosts**, each with the
      identity key that certifies their devices. The identity key signs it under a label of its
      own (§2); at most 100 co-hosts and 8 KiB. A list naming another organizer is a
      **handover**; the former organizer stays co-host (the app's choice, which the list carries).
      Since #1864 a list (version 2) also names **`previous`**: the hash of the handover its signer
      took the meeting over with (the newest handover before it in the chain; none in the
      founder's first term). The hash is SHA-256 over
      `labeled("TeamCraft-v1 meeting hosts hash", statement)`, the statement as signed (version
      byte included). The version byte is the first byte of the statement, so a list of version 1
      (no `previous`) decodes and verifies byte for byte as before; an app from before #1864 can't
      read a list of version 2 and passes it over (it keeps the hosts it verified before, or the
      anchor alone hosts).
    - *The chain.* From a handover on only the new organizer's key signs. The server keeps every
      handover and the newest list (at most 32 handovers per meeting) and serves them oldest first
      (`GET /conversations/{id}/meeting-hosts`, members and admitted guests). A checker follows
      them from the key it trusts, the **anchor**: in the order of their sequence a list counts
      only if the organizer the counted list before it named (at first the anchor) signed it, and
      only for this chat (and meeting, where known); a list of version 2 also only if its
      `previous` is the newest handover counted before it (the first list counted from the anchor
      may name any: the chain may have begun before the anchor's term). Since the server keeps
      every handover and the newest list, the lists it serves link up into one chain. Every other
      list is passed over. The newest counted list says who hosts: its organizer (by key) and its
      co-hosts (by user and key); without one the anchor alone hosts, as before. The checker keeps,
      per anchor, the newest sequence and the newest handover it counted (the **head**). A newest
      counted list older than the kept sequence is a rollback; a chain that doesn't count the kept
      head is a **fork** (#1864). Either way the checker keeps the hosts it verified before.
    - *Kept per key* (#1865). A device keeps one record per key a chain was verified from (the
      pinned founder's, a guest link's `v`, its own key, an organizer's key the server named before
      the device had the group; at most 8, the oldest but the founder's go first), each with its
      own sequence and head, so a chain is only ever checked against what was kept from the same
      key: a guest whose link was made after a handover keeps the rollback check of the chain from
      `v` after its device pinned a founder with another key. What counts for the chat in the
      members' rule (the co-hosts and the organizer the lists name) is the pinned founder's record,
      or, before a pin, the record kept last. A record from before #1865 (one per chat) reads as
      the record of the key it names.
    - *Anchors.* A guest's anchor is `v` of its link: a link made before a handover carries the
      former organizer's key and follows the handover to the new one; a link copied afterwards
      carries the new organizer's (a member's app copies the organizer the server names, with the
      key it pinned). A member's anchor is the key of the group's founder, from the founder's leaf
      as this device verified its certificate (the organizer's pinned key before it has the
      group): the founder founded the group as organizer ("Whose group"), so its key is where the
      chain starts.
    - *What hosts may do in the encryption.* A guest accepts a welcome from a host's device by the
      chain from `v`, and from an admitter the current organizer's key signed (the admitters
      statement is checked against that key, so the new organizer's admitters count for a link of
      the former one). A member's device lets a guest in when the server names its user organizer,
      when the chain from the founder lists its user with its own key, or as an admitter. In the
      members' rule for commits in a meeting chat (§4.6.2) co-hosts of the chain this device
      verified may add people and take guests out, like admitters, and the organizer the chain
      names counts like the one the server names (after a handover the conversation record may
      still name the former one). Before judging a commit by somebody the roster doesn't vouch
      for, a device reads the host lists again, like the admitters.
    - *Handover and the new organizer.* The new organizer's device signs the same hosts again with
      its own key as soon as it sees the handover (with the admitters' upkeep), so that guests of
      links with its key find the co-hosts; until then such a guest accepts the new organizer's
      devices only. An organizer's device finds `previous` from the chain that follows from its own
      key (a handover back to it, its own lists), else as the newest handover the server holds that
      names its key as organizer; a wrong one costs only availability (the list is passed over). It also signs the admitters from then on; a "no lobby" it has no record of is
      taken from the admitters the former organizer signed, as this device verified them.
    - *The server* keeps the lists (`PUT /conversations/{id}/meeting-hosts`, the meeting's
      organizer only; a sequence not above the stored one gets `409`), checks their shape (the
      signature by the key the list names, this meeting and chat), that the signer is the caller
      and that everybody named is a person in the meeting chat, and reads the co-hosts and a new
      organizer from them for its own rules (lobby, guest links, host controls, who may change
      the meeting). Whose keys they are, it never checks.
    - *Threat notes.* A co-host is trusted with admissions like the organizer: people of the
      meeting who are in the group and read the chat anyway. A server can't add a host, hand the
      meeting to anybody, or move a list to another chat or meeting: a list somebody else signed
      is passed over, an altered one doesn't verify. It can withhold the newest lists: a guest or
      member that saw a newer one refuses an older one, but a guest that saw none can be shown an
      older chain, so a co-host the organizer took off since (or a former organizer, with lists
      they signed before the handover was published) can then admit that guest, with the server's
      help into a group of their own making. Unlike the admitters there is no end of validity:
      the guest's session ends with the meeting's access, which bounds it, and a member's device
      reads the lists again before it judges a commit. A former organizer can't take the meeting
      back from anybody who saw the handover: their later lists aren't signed by the organizer the
      handover named, and if the server withholds the handover and serves a list the former
      organizer signed after it (a fork, with a sequence above the newest), the chain lacks the
      kept head (#1864). A checker that never saw the handover can be shown such a fork, as it can
      be shown an older chain. Forks within an organizer's own term need no check: only their key
      signs there, and the sequence orders their lists. The founder check after a handover is no
      weaker than before: a server that
      can name the organizer could already name a member who founded a group of their own.

    | Who                         | Can                                                                                                      | Can't                                                                                                    |
    |-----------------------------|----------------------------------------------------------------------------------------------------------|----------------------------------------------------------------------------------------------------------|
    | A co-host                   | Let guests in like the organizer, make guest links, use the host controls                                | Change or cancel the meeting, name hosts, hand it over; be one for anybody without the organizer's list  |
    | A co-host taken off         | With the server, admit a guest who saw no newer list, until the guest's access ends                      | Fool a guest or member who saw the newer list (sequence)                                                 |
    | A former organizer          | Admit as a co-host if the new organizer keeps them; with the server, mislead a guest who saw no handover | Take the meeting back: lists they sign after the handover count for nobody who saw it (fork, #1864)      |
    | A forged or moved host list | –                                                                                                        | Be accepted: signed by the organizer the chain names at that point, for this chat (a guest: and meeting) |
  - *Where `v` comes from.* A link copied in a member's app carries the fingerprint of the
    organizer's key as that device has it pinned; the app waits for it ("Verifying…") and never
    hands out a link with the server's. The **invitation e-mails and the calendar event carry the
    `v` the server writes from its database**, since the server sends them: a guest who has only
    the mail has no authentication of the organizer against the server. A link without `v` (one
    mailed before #987) anchors on the fingerprint the server answers the join with
    (`JoinMeetingResponse.organizer_fingerprint`), which is the same trust. Only comparing the
    organizer's code closes it. Without any fingerprint the guest's device joins nothing.
  - *The page itself.* A guest opening the link for the first time runs the web client the
    server serves: there is no installed app and no earlier service worker to check it against
    (§9.3). A hostile server can serve a page that leaks what the guest sees. That holds for
    every first visit of the web client; the codes don't change it.
  - *Threat model.* "Compared" means the codes were compared out of band.

    | Who                    | Can                                                                                                                                                                                                                                                                                                                                          | Can't                                                                                                                                                                                          |
    |------------------------|----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
    | A malicious server     | Not compared: enroll a device of its own for a waiting guest (or invent a guest), and after the host's "admit" read the chat and the media from then on; with a mailed link, pose as the meeting to a mail-only guest. Without a lobby, the same with no click. Serve a leaking page to a first-visit guest. Withhold knocks and admissions. | Compared: swap the guest's key or the organizer's without the codes differing. Ever: read what was said before an admission; hide that a guest is in (shown "Guest (unverified)" to everybody) |
    | Somebody with the mail | Knock, as the name they type                                                                                                                                                                                                                                                                                                                 | Decrypt anything: there is no key in the link; get past the lobby without a host's click (or, without a lobby, past being listed and announced); use the link after it was made anew           |
    | A forged admission     | –                                                                                                                                                                                                                                                                                                                                            | Be accepted: the welcome's committer must carry a host's key by the chain from `v`, or a listed admitter's                                                                                     |
    | A listed admitter      | Let guests in like the organizer: on a host's click, or by itself where the organizer signed "no lobby"; with the server, put a guest into a group of their own making                                                                                                                                                                       | Be one without the organizer's signature for this chat; stay one for anybody who saw a newer list without them                                                                                 |
    | An admitter taken off  | With the server, until the older list ends: admit a guest who saw no newer list                                                                                                                                                                                                                                                              | Fool a guest or member who saw the newer list (sequence); act after the older list ended                                                                                                       |
    | A swapped list         | –                                                                                                                                                                                                                                                                                                                                            | Be accepted: signed by the key of `v` (guest) or the pinned organizer key (members), for this chat (a guest: and meeting), in force, not older than one seen                                   |
    | A removed guest        | Keep what they saw while in                                                                                                                                                                                                                                                                                                                  | Read anything later: the signed removal commit and the DAVE removal each start an epoch the guest has no keys for; the session token is ended                                                  |
    | Somebody guessing      | –                                                                                                                                                                                                                                                                                                                                            | Find a meeting: 2^192 tokens; unknown tokens count against the per-address limit of failed sign-ins                                                                                            |

    Compared with the link secret this replaces, a hostile server is no longer kept out by
    something it can't know: without a comparison of codes it can put a device of its own in for
    a guest the host lets in, and without a lobby it can let one in with no click (shown and
    announced as a guest). That is the price of links that work from an e-mail the server sends
    anyway; the codes and the lobby are the controls (the lobby is on by default in the schedule
    dialog).
  - *Removal.* A guest's session ends when the guest leaves (`POST /meetings/{id}/leave`, also by
    hanging up), is turned away, the meeting's call ends, the guest stays away (neither in the
    call nor connected) longer than `guest_reconnect_secs`, or the meeting's access ends: the
    server then deactivates the guest and reports the removal (`membership_remove`,
    `device_remove`); docs/meetings.md, "Guests in the browser", step 5. The sweep that ends
    sessions of absent guests and of guests whose meeting is over or cancelled runs on the server
    at least every minute and acts at `ends_at` plus `guest_grace_secs` at the latest, so no guest
    stays a member on the server. Only the server's timing changed: members' devices commit the
    removal on the same report as before. Clients still sign removals
    themselves (§3): a report is only a hint. Every online device of a group member that sees
    `membership_remove` for a user it knows as a guest of that meeting (admitted by a host's
    device, which is recorded in the group's signed adds as the guest's add) commits the signed
    removal of the guest's leaves, ranked as for device removals so normally one commits; a device
    that was offline does it on its next sync, and the device that admitted a guest also removes them when the meeting's access ends by its own
    clock (the end the host's app showed it at the admission), whether or not the server reports
    anything. The guest's
    page removes itself first where it can (a signed leave before wiping the store). Until the
    commit, a guest device that is gone for good stays a leaf and could decrypt what the group sends
    in that time; the commit moves the group to an epoch it has no keys for.
  - *What a guest may commit, and who counts as a guest.* Members merge a commit made by a
    guest's device only if it concerns that guest's own devices, and a guest's signed change is
    authorized only for their own removal. One more commit is merged from a guest: somebody's
    verified signed leave (the signer removes themselves, and only them), so the import account can
    leave somebody's notes or a DM of guests, where nobody else could commit it (#1074). A guest's
    own device leaves every other signed change of somebody else (an admin's removal) to the
    members, and a signed leave too while a member who isn't a guest is in the group: members
    before this version refuse that commit, and the group would split.
    Who is a guest is not the server's word alone: in a
    meeting chat everyone the signed roster doesn't vouch for is treated as a guest for signed
    changes; a device that admitted a guest records it and treats the user as a guest from then
    on; and a roster member or an organizer is never treated as a guest, whatever kind the server
    shows. The admitters the organizer signed (above) are the one exception to the roster rule:
    they may add people and take guests out; a guest on such a list is still a guest. A guest's
    device also leaves adding other users' further devices and answering their rejoin requests to
    the members (#1077): members refuse those commits from a guest, so committing them would split
    the group. Remaining gap: a hostile server that relabels a guest as a member to the devices that
    did not admit them can't give them signed authority (the roster rule), but can let them add
    further devices of users who are already members, which those users' identity keys have
    signed anyway.
  - *Calls.* The guest's call key binding (§8) is signed by the guest's device key; members verify
    it like any other and show the guest as unverified.
  - *Scope.* A guest session token is accepted only on the routes a guest needs (chat, key
    material for the guest's own device, the meeting's lobby state and leave, calls). Everything else
    answers 403, so a guest can't search the directory, open DMs, join spaces or schedule
    meetings, whatever the roles say.

Not covered yet: users invited later by editing the meeting (#475).

**Server time for merge decisions.** Whether every member merges a commit must not depend on its own
clock, or a skewed clock would split the group. The roster freshness (admin.md §2.3) is judged at the
server's time of the commit (its queue ID), and a device's removal time for refusing its later
messages is the removal commit's time, compared with the server's time of each message. A server can
stretch a stale roster's freshness only by back-dating its IDs, which every client also shows as
message times. What a device decides by itself about the roster (its own commits, the admin actions
it offers, an owner's re-signing) and the signing time it puts on a roster or policy use the server's
time as the device knows it (`Client::server_now_ms`, #2478): its clock moved by the offset in the
`Date` of the server's answers, and never before the newest server time it saw (its queue cursors).
Without a `Date` yet, its own clock under that floor. `ROSTER_CLOCK_LEEWAY_MS` (24 hours, well
inside the half of `workspace_max_age` at which owners re-sign) bounds what a `Date` can do: the device
judges at no earlier than its clock minus the leeway, so a server holding its `Date` back stretches a
stale roster's freshness there by a day at most, and it signs at no later than its clock plus the
leeway (`Client::signing_time_ms`; a `Date` held back only makes the roster look older). A roster
signed more than the leeway past the server's time when a device verifies it is never fresh on that
device, until the next roster (`WorkspaceState::refuse_roster_signed_ahead`): otherwise a future
`Date` or an owner's clock far ahead would keep it fresh for years and undo the bound on a withheld
demotion. This is judged once, at verification: a roster judges older commits and entries at their own
times as before. Within these bounds a `Date` gives a hostile server nothing the queue IDs don't.

**Outbox after catch-up.** After every new gateway connection the outbox sends into a conversation
only after its MLS queue was caught up, so an offline message never goes out under a key that a member
removed meanwhile still holds.

**Events and history during the catch-up** (issues #1021, #1423). A group's MLS queue is always read
whole and in order; nothing about a group is applied before it. What arrives live meanwhile is applied
in the server's order, a strict prefix of it, and only while each event concerns a conversation whose
group is caught up (or one nothing moved in since the last sync), or none (`live_catch_up.rs`); a
welcome, a role log, a deletion and anything of a conversation still to come wait for the end, and so
does everything behind them. Messages are another matter: their content keys came through the queue,
so a conversation with many new messages may get its newest page before the rest (the hole is read
in the same catch-up, or by the app's loop right after it, issue #1448; in the browser slowly, a
page every few seconds while the page is in view, or at once where the reader scrolls, issue #1910:
edits, deletions and pins in a hole arrive by that slow reading or when scrolled to;
`history_gaps.rs`). Some
controls in messages depend on their order (pins, bookmarks, channel role entries, §4.6.3): they are
taken again in their order once the hole is read, so the outcome is the one reading in order gives.
The same holds for every page read out of order (older history, a jump to a date and its holes, the
first sync's backfill): one with a pin or bookmarks message takes them again from there on (issue
#1438). A pin or bookmarks message also loses against a newer one already taken, by the server's
message IDs, like edits (issue #1448): one parked for its key and decrypted later can't undo a newer
one either. An own one shows at once and, once sent, counts by the ID the server gave it.

### 4.6.4 What a leaver can still read (issue #210)

A removal from a group can only be made by a member's or admin's device; the server has nothing to commit
with, and a removal only it asserts is no removal to the clients (security review A8). So deactivating an
account, which the identity provider sync does on its own (admin.md §3.2.3), doesn't change any group.

| When                                                         | The leaver's devices can read                                                                                                                                                                     |
|--------------------------------------------------------------|---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| Anything already delivered to a device                       | Forever: it is on the device, decrypted or decryptable with keys the device holds. Nothing the server or anyone does takes it back; retention and message deletion only apply on devices that still sync |
| After the deactivation, honest server                        | Nothing new: every request and the gateway are refused from the commit of the deactivation on, and a push is no longer sent                                                                       |
| After the deactivation, server compromised, or keeping a copy of the ciphertext | New messages of groups the device is still in, as long as the devices stay in the group: ciphertext is still encrypted to them                                                                     |
| After "Remove from all chats" is committed                   | Nothing sent from the new epoch on, also with a compromised server; only what was delivered before, as above                                                                                       |

**How long.** Identity provider to deactivation: at most one sync interval plus the run itself (default 5
minutes; immediately for sessions the provider ends by back-channel logout). A run the safety brake holds
back extends that until an admin decides or the provider is fixed; a held user's provider tokens stop being
renewed anyway. Deactivation to removal: an owner's or admin's app signs "Remove from all chats" on its
own once `leavers.grace_minutes` of the signed policy (default 60) have passed, for people the identity
provider deactivated, and the next member online commits each channel (§4.6); docs/provisioning.md §3. That
needs one such app online, and it removes at most `leavers.max_per_day` people per device and day, never
anybody on the roster: who is a leaver is the server's word, so a hostile server can get members removed
(availability, announced in each channel) but no access. Without such an app online, with the policy set to
`manual`, over the limit and for deactivations by hand, it is listed for admins as pending (admin.md §3.2.3,
`pending_removals`) until an admin removes them; the removal also waits while a channel has no member online.

### 4.6.1 Signed channel roles

A channel's roles (admin = channel owner, moderator, member; admin.md §1) are changed on the server
like any setting, but members don't take the server's word for them (issue #380). Each channel has
an append-only **role log** next to its messages (`/conversations/{id}/role-log`), built like the
workspace roster (admin.md §2.3):

- **Entries.** Each entry is a full snapshot of the channel's admins and moderators (members are
  implicit), with the identity key of each as the signer's device pinned it, the channel's ID, the
  entry's version, the hash of the last entry the signer's device accepted (`prev_hash`, zeros
  before the first) and the signing time. It is signed by a device key like a roster entry, under
  its own log kind (`WorkspaceLog::ChannelRoles`), so it can't be moved to another log, version or
  channel. The server checks who may append (`manage_channel_roles` in an open channel, the
  caller's own active device), that the document names this channel and the next version, and
  orders the entries (`409 version_conflict` for a stale version); it never verifies signatures.
- **Who may sign** follows the role rules of `teamcraft_proto::role_rules` (the code the UI uses;
  the server checks the same rules with `is_allowed`), fed only with signed facts and the built-in
  permission scheme:
  - an owner or admin of the verified workspace roster, fresh at the entry's server time (a date in
    the future counts as this device's now), may sign any snapshot built on this device's head. Only
    a list one of them looked at names no head (`REVIEWED_PREV_HASH`): that **checkpoint** replaces
    whatever a device had and re-anchors it. An ordinary entry on another head is refused, whoever
    signed it, so a signer's device that a junk entry or a fork misled strips nobody. A device a
    workspace admin's ordinary entry doesn't reach this way stays where it is until such a list;
  - somebody who has left that roster since counts for an entry dated inside their time on it, on this
    device's head, and for roles only ("Reading the log late", below);
  - an admin of the snapshot this device accepted last, verified against the key that snapshot
    names for them, may sign the next snapshot built on exactly it;
  - **the founder**: while nothing was accepted yet, an entry whose signer names themselves admin,
    with the identity key this device pinned for them (trust on first use, like the workspace root
    of trust). A channel's creator signs it when creating the channel; a channel from before signed
    roles is founded by the first app the server lists as its admin that sees it ("Founding at
    first sight", below).

  Every change against the accepted snapshot must pass `check_channel_role_change`: nobody changes
  their own role (the founder's claim aside), a snapshot keeps an admin, only `admin` and
  `moderator` are listed. Moderators, members and anybody else sign nothing members accept. Space
  admins and custom permission schemes aren't signed facts, so space admins' and scheme-granted
  role changes stay the server's word: what the server enforces follows them, a decision every
  member must make alike doesn't, and nobody's app signs them on the server's word ("Founding at
  first sight", below).
- **Verifying.** Each device reads the log after its cursor and verifies every entry in version
  order; an entry is accepted or skipped, never fatal. Signers build on the last entry they
  accepted, so a junk entry (a hostile server, a modified client) can't block the log. The cursor
  and the accepted version only move forward: a replayed entry is below the cursor, and moved to a
  new position its signed version doesn't match. The accepted head (version and entry hash) travels
  inside every encrypted text message of the channel; a member with another entry for the same
  version raises an alarm, a newer one makes the device read the log again and raise an alarm if
  it still isn't shown it, as for the roster.
- **Whose key a role names (review of #1286).** A snapshot names an identity key for everybody in it,
  and a channel admin signs and deletes under that key, so it decides as much as the role does. A
  first pin is whatever the server says, so a key is signed only if this device can stand behind it
  (`RoleKeyEvidence`):
  - this user's own, or the verified roster's;
  - the pin of somebody in **this device's MLS group of the channel**, whose credentials verify
    against that pin, so a wrong one wouldn't have let them in;
  - an attested pin (§3.1, where attestation is configured);
  - otherwise the key the accepted snapshot already names for that person. It stays what it was
    whatever the server now says. **Only a channel admin, or on an anchored snapshot.**

  A workspace admin's signature vouches for every key in the entry, the ones it keeps too, and every
  member takes it as such. A snapshot that isn't anchored may be a forged founding: this device takes
  a founding on a first pin from the server (`founder_candidates`), so the pin and the snapshot agree
  and prove nothing. So on an unanchored snapshot a workspace admin's device **signs nothing unless it
  can check every key the entry names or keeps**, against the roster, an attestation or its group, and
  what it finds is the one the snapshot names (`can_check_kept_keys`). That holds whatever authority
  they would sign on. A list they confirm goes by the same rule and may name the checked key instead,
  marked. So nothing is signed that this device can't stand behind, with what remains:

  - a channel admin's ordinary entry repeats the keys of the snapshot it builds on unchecked, as it
    must build on exactly that one. It adds no trust: it carries an anchor on and never makes one;
  - an anchored snapshot is taken at its word, and that goes back to a workspace admin's device that
    could check it, or to an old client;
  - **an old workspace admin's client keeps the original route until it updates:** it signs a first pin
    from the server, and its confirm is a checkpoint new devices accept. What limits that on a new
    device: an entry naming another key than the one it pinned for somebody counts for the role but
    doesn't anchor (`names_another_key_than_pinned`), so it purges nothing on such a key. A new device
    with no pin for that person can't tell, and takes the anchor on such a checkpoint. In the meantime
    a key an old client signed counts as a channel admin's on every new device: it can appoint, strip
    and lock people out with further role entries, not purge, until a workspace admin's list replaces it;
  - an honest key rotation fails closed: a device whose pin is still the old key takes the role under
    the new one but no anchor, and its admin's deletion takes the retention until the pin is updated
    and a list is confirmed.

  **What anchors.** Checking keys says nothing about roles, and the mark is voluntary: a colluding
  member can found a channel from before signed roles unmarked, with the server listing them, or on a
  public channel an account the server made self-joins. A workspace admin's ordinary entry there changes
  one role and every key in it checks. So a device anchors only on (`may_anchor`) a snapshot already
  anchored, which it carries on; a list a workspace admin looked at; or a workspace admin's own founding
  of a channel with nothing signed, which names what they chose. A workspace admin's ordinary entry on
  an unanchored snapshot counts for roles and anchors nothing, on any device.

  **What that means on a member-founded channel until a workspace admin reviews it,** whether it was
  created by somebody who isn't a workspace admin or founded by hand: nobody is asked, and these differ.
  A channel admin's deletion takes the retention on the members' devices instead of purging at once (a
  workspace admin's own deletion still purges). No "Appointed by" line shows, as it claims only what is
  anchored. A stretch ends only with a list, as a workspace admin's ordinary entry no longer does.
  Everything else works: roles, role changes, approving a join under `owner_approval`, chat, and
  integration sources and the notetaker, which read the roster.

  Nobody is pinned from the server for this, and a role change for such a person stands on the server
  alone. The person who changed it is told, if they sign roles here. A key this device has seen differ
  from the snapshot's is marked
  in the workspace admin's look at the roles ("Key changed"); if the group or an attestation vouches
  for the new one it is signed, otherwise the snapshot's stays. A person it can't check is marked
  ("Can't check"), and the list can't be confirmed.

  **A workspace admin outside the channel's group** can sign for people on the roster, people with
  attested keys, and, on an anchored snapshot, people it already names. They can't vouch for anybody
  else, and on an unanchored snapshot they sign nothing unless every key in it is one of the first two.
  Their change stands on the server and they are told so; the look at the roles says why and offers no
  confirm. That includes ending a stretch, where no key is known to be right. For a channel without a
  log, its listed admin's app founds it. Otherwise a workspace admin in the group does it, and they can
  join: under `visible` by themselves, **under `owner_approval` only if an owner approves**, which may be
  what is broken ("Nobody left who can act", below). Attestation isn't wired in the shipped clients yet
  (#1279); once it is, this limit goes.

  **Nobody left who can act.** A private channel under `owner_approval` with no workspace admin in its
  group, on a signed log where the owner's own role doesn't count on this device (a stretch, or the
  orphaned owner of admin.md §2.5, or an owner left out): the owner can't approve, a workspace admin can't
  confirm, and can't join without that approval. The cursor stays where it is even if the server later
  recovers, so this doesn't pass by itself. The repair: a workspace owner temporarily sets
  `admin_self_join` to `visible`, a workspace admin joins, looks at the roles and confirms, and the owner
  sets it back; everybody sees the join. A new device of the owner helps only where the log is clean by
  then. A channel where this device took **nothing but junk** isn't stuck: its listed admin approves, as
  every member may add there, without a signature on the way (`approve_admin_join_sharing`), and the admin
  who got in can then look at the roles. That stops at a device with an alarm or a member's newer head
  (`may_act_as_unsigned`), which knows a real log exists: there it is the repair above too.
- **Using a role.** The role that counts is the signed one, capped by the server's: the server can
  take a role away (it can withhold anything anyway) but never grant one, and an instance guest is
  a member whatever is signed. Apps show the role the server lists, and nobody is ever shown a
  mark or asked to sign (issue #1276). Roles are signed when somebody who may sign changes one in
  the app, at the action. Decisions every member must make alike (issue
  #776, the owner's approval of an admin joining a private channel) use the signed role alone
  (`Client::verified_channel_role`) together with the MLS group's membership.
- **Admin joining under `owner_approval` (issue #776, stage 2 of #380).** An admin of the signed
  roster who is not in a private channel asks its owners (admin.md §2.4.1). The approving owner's
  app reads the role log (`sync_channel_roles`), founds it if there is none and the server lists the
  owner its admin, and approves only if `verified_channel_role` then makes the owner an `admin`;
  otherwise it says in words why members wouldn't accept the admin, and offers Decline only.
  Members' apps judge the commit the same way (`WorkspaceAuthority`): in a private channel whose
  role log has an accepted entry, while the verified policy says `owner_approval`, an
  `AddUser` of a fresh-roster admin is authorized only if the committer is in the signed snapshot as
  `admin`. The committer's signed role comes from the device's own verified state, never from the
  server's member list; the device reads the log before judging a commit under this policy (one
  request per commit, nothing otherwise). Removals, other additions and every other policy are
  unchanged.
- **Migration (compatibility step).** The rule is a stricter merge rule, so it is switched on per
  channel by data, not by version: only a channel with an accepted role entry uses it. A channel
  nobody signed yet keeps "every member may commit" (§4.6), so no approval is refused for lack of
  a signature and clients without this rule in the group keep merging what newer clients merge.
  A channel becomes signed when it is created by this version, or at first sight of an admin it
  lists (below). Residual: an owner of a signed channel whose role is the server's word only (for
  example a co-owner left out of a log founded by hand before #1276, or promoted by a space admin)
  is told so when they approve, and can only decline until a signed admin or a workspace admin sets
  their role again, which is signed at the action. A signed admin's app doesn't do that by itself:
  it would mean the server appoints. An older client that approves anyway makes newer clients refuse
  that one commit; it never gets a wrong view of the group beyond that commit.
- **Founding at first sight (issue #1276).** A channel with an empty log is founded by the first app
  the server lists as its admin: in its upkeep (`found_listed_channels`, at most four per pass, the
  conversations looked through at most once an hour, one wait per channel that fails, doubling up to
  six hours), or on the way when that person approves a join or changes a role. Nobody is asked.
  The entry names this user and everybody the server lists as admin or moderator then, if they are
  in **this device's MLS group** of the channel, are members of the instance (no guest, bot or
  deactivated account), and this device has their identity key, the one it pinned for them, which their
  place in the group is verified against. It carries the signed mark `has_server_listed_roles`.
  An anchored channel (§4.6.5) is never founded this way: its founding is the anchor's, signed only by its founder,
  and a device that holds an anchor or a pin for the channel signs nothing at first sight.

  This trusts the server at first sight, which is a decision and not an oversight: nothing signed
  says who a channel's admins were before there was a log, and the alternative, a co-owner who can
  never approve and no way to repair it but somebody signing by hand, is what the owner ruled out.
  **What a hostile server gets out of it, and what limits that:**

  - *It names a member of the group, or itself through an account in the group, as admin or moderator
    of an old channel, and an honest admin's app signs that.* That person holds a signed role. On an
    unsigned channel every member may commit (above), so under `owner_approval` this gives them what
    they had and takes that power from everybody else; they can sign further role entries, which
    needs the person's own key, so an honest member gains nothing they use and the server alone
    gains nothing it can sign. The role itself is capped by what the server lists anyway.
  - *It names somebody who isn't in the group: a made-up account, an admin who isn't a member.* Left
    out, whatever the list says. The server can't add anybody to an MLS group by itself. A public
    channel can be joined by a signed self-join, so an account the server made up can be in one;
    no decision signed roles make applies there except the purge, below.
  - *It tells an honest plain member that they are the channel's admin.* Their app founds the log with
    them as admin, and whoever else the server lists. Nothing they didn't have by the rule of an
    unsigned channel, on a log where they are named as what the server says.
  - *It leaves a real admin off the list.* That admin had no signed role to lose: nothing signed is
    lowered, and the signed role of anybody who has one can't be touched this way (next point). But
    they can't approve joins under `owner_approval` until they are named, which is denial of service,
    which the server has anyway by refusing requests. A workspace admin repairs it: the look at the
    roles below is offered exactly where the server lists a role the snapshot doesn't have.
  - *It shows a device with a log an empty log, or tries to get its list signed over roles that exist.*
    A device founds only if it has read nothing but an empty log and no member's message showed it
    a head (`is_unfounded`): anything else, also entries it refused, and it signs nothing. An entry with
    the mark is never a checkpoint, so nobody's replayed or new signature can put the server's list in
    place of the roles a device has. **What remains: any device at cursor 0.** That isn't only a new
    device: a device reads a channel's log only on a gateway event, an approval, a deletion or when
    the members section opens, so it covers every device that missed the event, for a long time after
    a channel got its log. The server picks which member by listing them admin, shows them an empty log
    and gets a second founding signed, without a click; that it needs no click is what this adds.
    The limits: that founding is version 1, and on the server's fork only. Only devices at cursor 0 can
    join the fork: one that read the real log refuses it. Nothing on the fork anchors. Roster
    consumers don't read it. Heads travel in every text message of the channel, so a device on the
    other side of the fork that gets such a message sets its alarm (below), and from then on it founds
    nothing and purges nothing.
  - *It wants a purge, which can't be repaired.* The mark **never anchors the channel, whoever
    signed**: not a workspace admin's app that founds it, and not their next role change on that
    snapshot, which carries the mark on (`has_server_listed_roles` in the state; `apply_entry`,
    `next_document`). So a person the server named purges nothing at once; their deletion takes the
    retention, and no "Appointed by" line is shown. Only a list a workspace admin looked at
    (`sign_reviewed_channel_roles`) anchors it and ends the mark. The cost: a channel admin's deletion
    on a migrated channel takes the retention until then, and no prompt asks anybody to look. A
    workspace admin's own deletion purges as before.
  - *An old client.* It doesn't know the mark, so a workspace admin's founding or change anchors the
    snapshot **on that old client**, whose channel admin deletions then purge there. A new device
    takes an old client's ordinary entry for its role, keeps the mark and doesn't anchor: only a
    reviewed list ends the mark. An old client also takes an ordinary workspace admin's entry on another
    head as a checkpoint, as it always did. Those go away as apps update. An old client doesn't found
    by itself, and when its user changes a role it founds as before, with their own role and that
    change; a new client refuses such an entry if it already has a log.

  **Who hears about a contradiction.** A device that sees another member's head for the same version
  with another hash, or a newer head it isn't shown, keeps an alarm (`maybe_alarm`): that device founds
  nothing, purges nothing, and its person reads it in the channel's members section in words, with what
  to do. An alarm doesn't stop role changes on a signed channel: they are still applied and signed. An
  admin of the verified roster gets the same as a line above the app, naming the channel, after any line
  an owner has to act on: the server alone can raise this one by showing a fork, and it must not be able
  to hide those. A workspace admin's look at the roles is always there in the members section, so they
  can act wherever they are in the group. The alarm is per device: it comes from heads in messages, so a
  workspace admin outside the channel only hears of it from a member who tells them, and a server can
  withhold messages as it can withhold anything. So a server can raise the banner to steer a workspace
  admin to the panel; what it can get there is a confirm naming an account in the group, which takes that
  human's click on a row marked "New". **It clears in one way only:** a device applies a list a
  workspace admin looked at, on a fresh roster, naming no key against this device's pins. A later read
  showing the logs agree doesn't clear it, as this device can't tell which one the others hold.

  Nothing else trusts the server's list: after a log's first entry, no app ever signs a role because
  the server lists it. On a channel with a log this device took nothing from (a junk entry is enough),
  or told of one by a head, nobody signs anything here, and the look at the roles offers a workspace
  admin the way out: only their list ends it. Unless this device was told of a log by a head, the admin
  the server lists can still approve a join there, as every member may add while nothing is signed. So a
  server can hold up founding that way, which is
  denial of service, with a repair.

  A workspace admin outside the group can't check the list against the group, so their change on a
  channel without a log stays the server's until an admin of the channel founds it, with that change
  on the list. **Space admins' changes** stay the server's word for the same reason as ever: no signed fact
  says who is a space admin. They count for what the server enforces, and the person is told when they
  try something that needs a signed role. Making space admins signers needs space roles to be signed.
- **Deleting a channel** (issue #1135, §4.6, "A signed deletion purges at once"): members' devices verify
  a signed deletion against the same signed snapshot and the roster.
- **Not yet decided by signed roles.** Other commits still follow §4.6: every member of the group
  may sign membership changes (security review A11), since custom permission schemes and space
  admins are not signed facts and would be locked out. Integration sources still need a workspace
  admin (§13.1). Both are tracked as follow-ups of #380 (restricting commits further, signed
  channel admins as source admins; a withheld demotion is §4.6.3). The design for
  restricting commits is §4.6.2 (issue #878), not implemented.
- **Reading the log late (issue #1260).** A device reads a channel's log only when something asks for it, and
  judges each entry against the roster it has then. If a workspace admin who signed an entry has left the roster
  since, that entry and everything built on it used to be skipped: the device kept the old snapshot and its anchor,
  with nobody hostile involved. A device reading from scratch, a new device or a new member's, had the same problem.
  What read that state:

  | Decision (code)                                                             | Who judges            | A late reader before this                                                                                        | How bad                                                                                 | A late reader now                                                                                                                                                                    |
  |-----------------------------------------------------------------------------|-----------------------|------------------------------------------------------------------------------------------------------------------|-----------------------------------------------------------------------------------------|--------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
  | Purge at once by a channel admin (`signed_deletion`)                        | Each device           | Keeps the anchor, so a demoted admin of the old snapshot purges the channel on it                                | High: destroys history, not undoable                                                    | No anchor: the deletion takes the retention. A workspace admin's signature purges as before                                                                                          |
  | `is_workspace_anchored` itself (`apply_entry`)                              | Each device           | Stays true for a snapshot it can no longer justify                                                               | The root of the purge and the line below                                                | Goes on any entry by somebody who left and on any unverified stretch; only a workspace admin's list on a fresh roster brings it back, and that admin's device won't sign one unseen |
  | Approving an admin's join (`approve_admin_join`, `may_approve_as_owner`)    | The approver's device | The demoted owner may approve; the new owner is told their role isn't signed                                     | Medium: the real owner is locked out, the old one's commit is refused by everybody else | Follows the log; during a stretch nobody approves, with the existing refusal                                                                                                         |
  | Members merging that addition (`member_may`)                                | Every member          | Merges the demoted owner's commit and refuses the new owner's                                                    | Medium: the one decision members must share                                             | Follows the log; during a stretch nobody counts (`Some(empty)`, never the unsigned rule). Devices can still differ here, below                                                       |
  | The next role entry (`apply_entry`, `signing_authorities`)                  | Each device           | Everything built on the skipped entry is skipped for good; the demoted admin's app keeps signing on the old head | Medium: silent, and never heals without a checkpoint                                    | Follows the log; during a stretch only a workspace admin's checkpoint counts or is signed, and only a list they reviewed                                                             |
  | Role display, the appointer line (`channel_member_view`, `appointment_of`)  | Each device           | Shows old roles as signed, with "Appointed by" for them                                                          | Low: a wrong label, capped by the server's list                                         | Follows the log; nothing is named until anchored again                                                                                                                               |
  | Integration sources, notetaker, import                                      | -                     | Nothing: they read the roster, not the role log                                                                  | None today; #1259 would read it                                                         | Unchanged                                                                                                                                                                            |

  **Can a device verify such an entry without trusting the server's time? Not as proof.** `signed_at_ms` is the
  signer's own word, and somebody who left can still sign with any date; naming a roster version in the document
  wouldn't help, as they can name an old one. `created_at` is the server's word. Signed rosters do tell when a tenure
  ended, by an owner's signature, and that bounds what those two claims may say. So:

  - **A roster history.** From the signed roster log each device keeps who held which identity key as owner or admin,
    from which roster to the first roster without them (`WorkspaceState::admin_history`, one tenure per stretch and
    key, so leaving and coming back or a new key is a new tenure, at most 1024). A state from before this replays the
    whole roster log when a role log first has new entries, and takes the result only if it ends on the head it
    verified; one that doesn't is read again only once there is a newer roster.
  - **Entries are judged on the newest roster and its history, or not at all.** If reading the roster or the replay
    fails, the entries stay unread for the next sync, so a network failure can't refuse an entry for good. A pass
    over several channels (the upkeep after a catch-up) reads their role logs first and then the roster once, before
    judging any of them: the roster is read after every entry it judges, so it is at least as new as the one each was
    signed on (#1706). Logs held for that are bounded: once about 2000 entries are held (plus at most one whole
    log read on top), they are judged and the pass goes on with the next part.
  - **An entry by somebody who left counts for roles** if it verifies under the key of an ended tenure, builds on this
    device's head, its `signed_at_ms` lies inside that tenure (`role_tenure_clock_skew`, client setting, ten minutes,
    for the signer's clock), its `created_at` too but with no leeway at the end, and that tenure lasted at least until
    the roster this device held when it last read the log to its end (`maybe_read_at_roster_version`). That last check
    needs no clock: an entry this device didn't see then isn't older than that roster, unless the server held it back.
    The server's date can only take an entry away, and this device's clock isn't read at all.
  - **It never counts for the anchor.** It replaces the snapshot, so the anchor goes, and comes back only with a
    workspace admin's reviewed list on a fresh roster. So a device that catches up shows no appointer line and its purges take
    the retention, without anything else being said: being away for weeks is normal. A device that read the log on
    time keeps its anchor.
  - **A workspace admin's signature doesn't pass it on unseen.** Every member takes a workspace admin's entry as
    vouching for each role it lists, and it anchors them. Normally a device signs its snapshot with one change, so a
    workspace admin whose device holds a snapshot resting on somebody who left, or is in a stretch, would launder what
    it holds into an anchor on every device: an appointee of a demoted admin, or a demoted owner, could then purge. The
    same goes for a device a member told of another entry for its version or a newer one it isn't shown (an alarm, or a
    head not read yet, issue #1264): it may have been shown an old log, a withheld demotion (§4.6.3), and its signature
    would carry the old snapshot's anchor on to every device shown the same. The cost: a member of the group can hold off
    workspace admins' ordinary role signing in a channel with a made-up head, as the alarm it raises is a claim and stays
    until a reviewed list is signed; so can a read that stopped at the page limit with entries left (a false alarm), and
    a head not read yet shows the look for a moment after an honest concurrent change. "Check roles" is the way out. Such
    a device (`must_review_before_vouching`) signs no ordinary entry, in whatever role this user acts: the role select
    doesn't sign, the server's change stands unsigned, and they are told so where they changed it. A workspace admin's
    channel members section says so in a few words and offers "Check roles"; nobody else sees any of it, and nothing asks
    them to do it (issue #1276). It lists every admin and moderator the member list showed when they opened it, by name and
    role, with "Confirm exactly these roles" and Cancel. That list is the server's word and the names its directory's, so
    a role this device's own snapshot doesn't give that person is marked "New", who the list leaves out or lowers is named,
    and a key is marked as in "Whose key a role names"; a person the member list doesn't name, a key this device can't
    check, or a list without an admin, can't be confirmed. A device that knows no roles here says it can't name whom the
    list takes one from. The look is always there for a workspace admin, and says why where this device can't vouch, the
    server lists a role above member the snapshot doesn't have, on an alarm, and on a log this device took nothing from.
    What they see is what is signed; if the list or the log moves while they look, it says so and they look again
    (`sign_reviewed_channel_roles`), and only on the log they saw: if it moved since, or another admin gets there first,
    nothing is signed and the panel says the roles changed and shows them anew. It is a checkpoint on every device: the entry names no head, so the role rules that bind one role change don't bind it, as for any
    checkpoint today. A device nobody is looking at (an import) has nobody to ask: it signs nothing, its server changes
    stand unsigned and it logs that. The Android and iOS apps have the same look in a channel's members (#1262):
    the rows, marks, names and refusals come from the same rule (`teamcraft_client_api::role_review`) over FFI, and
    confirming is the same `sign_reviewed_channel_roles` on the log they saw.
  - **What the server's date says first:** dated outside every tenure, or against a roster that ended the tenure without
    a signing time (which proves no tenure over), the entry is an ordinary junk entry, skipped with no other effect, on
    every device alike. A server that postdates a real entry gains what withholding it gives.
  - **An unverified stretch.** When a signer entitled to sign wrote something this device can't place, it knows it missed
    part of the log, and from that entry on (`maybe_unverified_from`) it doesn't vouch for the snapshot: no anchor,
    `role_of` says member for everybody and `admins()` nobody. That covers an entry the server dates inside a tenure but
    which fails the other checks (a signer's clock far off, a backdated entry, another head, or a state from before this
    that can't say when it last read), a channel admin of this snapshot building on an entry this device refused, an admin
    of this roster whose authority lapsed only by the roster's age, and any key this device already pinned while the
    roster history is incomplete. A member, a stranger, junk, another channel's entry, or a channel admin on a head this
    device was never shown (a fork or a made-up hash) never starts one. The channel counts as signed, also on a device
    that accepted nothing yet: **it does not drop to "unsigned", where every member may act**. Under `owner_approval` an
    admin's addition is then refused on this device whoever commits it (it falls out and is added back, §4.6), and nobody
    here approves or signs but a workspace admin who reviewed. A workspace admin's deletion still purges, and chat isn't
    touched. Only a workspace admin's members section says so, as above, on desktop, web and the phones alike; a
    refused action says why in words. A list a workspace admin looked at, on a fresh roster, ends it and anchors the
    channel; an ordinary entry doesn't, as the stretch took the anchor away. The phones' members section also shows
    every member the line for a channel where this device and a member's see different roles (issue #1262).
  - **After a removal** each device reads every channel's log it knows, a few per upkeep pass, so an entry the server shows
    later can't pass for one from before: it closes the window below for devices online then. A failed read waits five
    minutes, doubling up to six hours, and holds up no other channel. A local read while nothing is due, which is nearly
    always. A removal is noticed by comparing each verified roster with the one before (`admin_departures`), not by the
    history, so a state from before the history queues the reads too (issue #1264). And once after the update, every
    channel whose state has no last-read mark is queued the same way: the read sets the mark, so such a device can place
    entries from then on instead of waiting for the next role change.

  **What a demoted admin can still do.** Appending at all takes `ManageChannelRoles` on the server, which somebody it lists
  as a channel admin keeps after leaving the roster.

  - Alone, after the roster that removed them, with the server dating honestly: nothing, on any device. If the owner's
    clock runs ahead of the server's, the roster says it was signed later than it was, and for that long their entry
    passes as dated inside the tenure. A device that read the log since then can't place it and starts a stretch; one that
    didn't takes it. **Those devices then disagree**, on roles and on merges, until a workspace admin reviews and signs.
    An honest race in that gap does the same. Catching up moves a device to where on-time readers are for entries really
    from inside the tenure, not for these.
  - With a hostile server dating an entry back: on a device whose last read was before they left, the entry counts for
    roles, never for the anchor, and members' heads expose it. This isn't the same as that server keeping the new roster
    from the device: a withheld roster expires after `workspace_max_age` (30 days), and the last read has no such limit.
    The server can hold it low by suppressing the gateway event, failing the read or answering `has_more` for ever, and on
    a device that had read nothing it is 0 (a new device takes it like a founder's claim, trust on first use). See L4. A
    device that read since starts a stretch instead, which is what that server could cost it anyway.
  - **A signed channel admin can start a stretch on purpose:** one entry that devices refuse, then one built on it. Devices
    can't tell that from a real gap, and they can repeat it after a checkpoint for as long as they remain admin. It costs
    the anchor and the signing of roles until a workspace admin signs; the remedy is removing them. A random head no longer
    does it.
  - **Pinned keys:** a device with an incomplete history counts only keys it already pinned, and pins nothing for this. A
    key a hostile server made up earlier for a user this device had never seen (trust on first use, §3) still counts, and
    costs a stretch.
  - **A workspace admin's device shown an old log, or holding a founder's claim (issue #1264).** A founder's claim no longer
    passes on: a workspace admin's ordinary entry on an unanchored snapshot anchors nothing, on any device ("What anchors",
    review of #1286), and a founding on a fork the server shows only this device is on another head, which every device
    that read the real log refuses. A withheld demotion on an anchored snapshot is closed where this device was told of it:
    the entry in the channel's message applies, and a head from a member's message raises the alarm, after which it
    vouches for nothing unseen (above). **What remains** is a server that withholds the entry and every message that would
    tell of it from a workspace admin's device, typically one outside the channel's group, which gets no messages: its
    ordinary entry then carries the old anchor on to the devices shown the same old log. **It is no recent other signer
    for the purge's time limit** (§4.6.3, D1; issue #1264, the owner chose option B): an entry signed by somebody the roster
    names as owner or admin, or who signed as one and has left, keeps no channel admin's purge open, whatever authority it
    passed under (a workspace admin who is also a channel admin, or on a roster too old to vouch for them, alike). A list
    they looked at and their own founding still count: they name what that admin chose, not a snapshot handed to them.
    So the demoted admin's purge on those devices takes the retention, and the part that can't be repaired is closed. No
    format changes; older clients still count such an entry. A state stored before this drops, once, every signer it
    recorded whom the roster names as owner or admin or the admin history holds a tenure of
    (`forget_legacy_recent_signers`, marked by `has_legacy_recent_signers`): it can't tell their ordinary entries from
    their lists, and a reviewed list's signer dropped costs only a purge's speed until the next entry. **Residual:** the old anchor itself carries on there, so the
    appointer line can name an appointment the demotion ended, until a member's head or a reviewed list reaches those
    devices. A workspace admin's own purge is unaffected (it never asked for another signer).
  - **A member's stuck device asks in its messages** (issue #1264, the owner chose option A). A stretch, a snapshot resting
    on somebody who left (the anchor lost on a late read) or an alarm is known only to the device it happened on
    (`ChannelRoleState::needs_review`). Such a device marks the head its text messages already carry (`needs_review: true`
    in `ChannelRolesHead`, left out when false). A newer head not read yet doesn't count: the next read settles it, and an
    honest concurrent change would raise it everywhere for a moment. A device that reads such a head in a member's
    message records the request with the sender and the message's server time (`review_requests`, one per sender, the
    newest, at most 64). A workspace admin's members section then says the roles need a look, in the existing words,
    names who asked ("Asked for by", desktop and web; the phones show the hint without the names for now), and offers
    "Check roles" as before: no new dialog, line or notification (issue #1276). Any reviewed list the device accepts ends
    every request: only a workspace admin's passes, and they looked, whether or not it anchors on this device. A request in
    a message the server dated no later than that list (`maybe_reviewed_at_ms`, the entry's server time) was sent before
    it and stays answered; a later one asks again. The order is the server's, as with the list itself, so it can only
    show or hide the hint. A stuck device whose server keeps the list from it asks again with its next message, though its
    head stays below the list. It is a member's claim and changes nothing else: a member can make a workspace admin's
    panel say "look" for a channel, as any member's head can raise the alarm already, and the panel says who. **Limits:**
    it reaches only workspace admins in the channel's group, since it travels in messages; an admin outside the group, or
    a channel nobody writes in, hears nothing, and the member's own app stays the way to know (it refuses what needs a
    signed role, with words). A device that never accepted an entry sends no head, so it can't ask. **What members
    learn:** the mark is inside every message's ciphertext, so every member's device reads it, and a modified client can
    tell that somebody's device sees a different log than its own; only the UI shows it to workspace admins alone. A
    member's head told as much before (an alarm needs only the version and hash). Older clients neither send nor read the
    mark; their heads compare as before.

  **Compatibility.** No signed format and nothing on the server changes; the new state is local and additive, and a reviewed
  entry is an ordinary checkpoint to older clients. A state from before this looks once more at what it skipped, and since
  it can't say when it last read, it can't place an entry by somebody who left: it fails closed, which also takes away a
  stale anchor it kept. Older clients go on skipping; they already disagree with a device that read on time. Bridges,
  notetakers and imports don't read the role log.

  **The owner's decisions.**

  | No. | Decision                                                      | Recommendation (the code follows it)                                                                                                                                                                                                                                                                                                                            | Alternative                                                                                                                                                                                |
  |-----|---------------------------------------------------------------|-----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|--------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
  | L1  | Whether an entry by somebody who left counts for roles at all | Yes, as above: otherwise every new device of every channel such an admin ever signed in shows "couldn't be verified" and refuses approvals, and merges differ from the members who read on time                                                                                                                                                                 | Fail closed only: simpler, and a demoted admin with a hostile server gets nothing, but a normal departure then needs a workspace admin to re-sign every such channel                       |
  | L2  | Whether it can keep the anchor                                | Never, and a workspace admin's device doesn't pass it on unseen: the dates are claims, and a purge can't be repaired. A device that was away pays with the speed of a purge until a workspace admin reviews and signs                                                                                                                                           | Keep it when the tenure check passes: the purge stays fast on late readers, but a demoted admin with a hostile server could then purge on them                                             |
  | L3  | The merge rule during a stretch                               | Nobody counts: the old snapshot may name a demoted owner. **This protects nothing yet:** until §4.6.2, finding 2 is resolved a member with a modified client adds them all back into its group with the admin in, and the honest device that refused falls out and comes back all the same. It only keeps an honest device from taking a demoted owner's commit | Keep judging by the old snapshot: never falls out for it, and goes on taking a demoted owner's commit                                                                                      |
  | L4  | How far a device's last read may lie back                     | Read each channel's log after a removal, a few per upkeep pass (done, small, one local read per pass while nothing is due). No age limit on the last read: a device that missed one gateway event in a channel in January would then flag an honest entry read in April, showing a line and refusing approvals until a workspace admin signs                    | Also limit the age of the last read like `workspace_max_age`: closes the rest of the residual risk below, at that cost; a device away longer than the window fails closed for such entries |

  **Overlap with the open designs.** Both fit without depending on this. #876 (§4.6.3, PR #1258): a role entry carried in a
  message would go through the same `apply_entry`, with the message's server time as `created_at`; its time limit on a
  purge narrows the anchor further, and its proven alarm is another thing than a stretch: an alarm says members were shown
  different logs, a stretch that this device can't place what it was shown. #879 (§13.1.1, PR #1259): channel admins as
  source admins would read `admins()`, so a stretch takes sources out of force until a checkpoint, as that design asks of a
  skipped entry, and its "Tried" case now ends with Bob a member at version 3 where nothing else changed.
- **Workspace admins and channel admins.** `role_rules` lets a workspace admin of the fresh roster
  sign any snapshot, so a workspace admin can appoint a channel admin who then approves a workspace
  admin's join. This is kept on purpose: orphaned channels need it (admin.md §2.5), and there is no policy switch for it (issue #877). Instead each device records, per accepted snapshot, who signed the entry that set each role and on what authority (`ChannelRoleState::appointments`, local state, not part of the signed document), and the channel's member list shows "Appointed by … (workspace admin)" from it, only where the snapshot is workspace-anchored; the signer and authority are verified, the signer's display name is not.

Residual risks: the founding entry of a channel is trust on first use, so a hostile server, with a
member of a channel from before signed roles or through an honest admin's app ("Founding at first
sight", above), can make somebody in its group a signed admin before a real admin is one (a workspace
admin's checkpoint fixes it). A demotion the server withholds is noticed only through the
heads members exchange and the signed entry its signer sends in the channel; channel roles have no
freshness window like the roster's, and §4.6.3 (issue #876) says why a window can't simply be added and
what is done instead. What a demoted
workspace admin can still do is listed under "Reading the log late", above. The stage 2 rule holds only
against honest clients: a member who
commits an admin's addition anyway is refused by every honest device, and then adds them all back into
its group with the admin in, unannounced (§4.6.2, finding 2).

### 4.6.2 Signed membership commits (issue #878, design for review)

**Status: decided; the rule is implemented in `teamcraft-crypto`, not switched on in the apps.** The
owner decided D1 to D6 (at the end). A review of the design changed details ("Review and implementation
notes", end of this section). `teamcraft-crypto`'s `strict_roles` and `mls` hold the extension, the
signed roles change, both verdicts, the roles commit, the leaf refresh and the welcome's sender check
(#1197, first part). Leaves announce the capability only with the crate's `strict-channels` feature,
which no app turns on yet: a client announces it only once it implements the whole rule, and stopping
at a refused commit, the ready step, the rewind and the settings are the apps' and the server's
(follow-up issues). Until then no channel can turn strict, and every channel follows §4.6.1 and §4.6.
It extends stage 2 (§4.6.1), which restricts only the addition of a workspace admin under
`owner_approval`. Everything else in a channel still follows §4.6: every member of the group may sign
membership changes (security review A11).

**Why stage 2's rule can't simply be widened.** Four things in today's code:

1. **Devices judge from different data.** The rule reads this device's copy of the role log,
   `role_state.is_signed()` being its switch. The log isn't ordered against the group's epochs, and
   the server decides who sees which entry. So the server can make the rule apply on one device and
   not on another, or let one device see a promotion another doesn't. Stage 2 lives with this for
   one rare commit. Applied to every addition and removal, one withheld entry splits the group.
2. **A refusal isn't final.** A device that refuses a commit skips it, sees later entries, falls out
   and asks to be added back; any member's welcome then brings it back, with the refused change in
   its tree (§4.6, "Falling out and coming back"). If every honest member refuses a malicious
   member's commit, that member is the only one left to answer. Everybody returns to a group holding
   the person they refused, and no line tells them, because nobody merged the addition (admin.md
   §2.4). This holds for stage 2 today. Widening the rule as it stands would be worse than no rule:
   today members merge such a commit and at least see who added whom.
3. **The server takes a commit from any member.** `POST …/mls/commit` checks that the caller is a
   member with their own device, not `manage_members`, since a member commits on behalf of admins
   who aren't members (admin.md §2.2). It can't read who signed. So a member with a modified client
   needs no hostile server to place a commit that removes somebody; it takes one only to get a welcome to
   somebody the server doesn't list.
4. **A commit from a group a member founded alone is not an authorization failure.** A member can
   found a new group under the same ID and post its commit for the current epoch (the mechanism of
   "Re-founding the notes"). Members fail on it with a decryption error, fall out, ask, and that
   member answers: a way around any rule that only judges commits it can read.

**What it guarantees.** In a channel that opted in: no honest device rotates keys to, shares keys with
or counts as a member anybody whom a person without the right added, and nobody without the right
takes a person out for honest devices. It doesn't stop a member from passing on what they can read:
no group can. It doesn't help against a real channel admin acting badly or a stolen device of one;
that is who the rule trusts, and the line names them.

**The switch and the roles live in the group context.** MLS makes every member of an epoch agree on
exactly one thing besides the tree: the group context, which goes into the key schedule. So a device
that holds another context than the others can't read the epoch at all. A device can't be in an
epoch and not know the rule, and no server can show two versions of it.

- A private-use **group context extension** (RFC 9420 §17.3, type `0xF7C0`; §4.6.5's anchor is
  `0xF7C1`) holds the format version, the role log's
  version and entry hash, and the channel's admins and moderators, each with their identity key, at
  most `max_strict_roles` (client, 64) since it travels in every welcome and `GroupInfo`.
- The extension present means **strict**, absent means §4.6. Nothing else switches it: not the role
  log, not a server field. A server may get a hint for the UI; no decision reads it.
- The same `required_capabilities` extension names it, so openmls refuses any leaf that doesn't announce
  it: in the commit that turns it on, and in every later addition. That is the answer to older clients
  (below).
- Only channels. A DM, meeting chat or the notes never gets it, and a public channel can't take it
  (§4.7, below).

**Who may do what.** The verdict reads the context, the tree and the signed change, nothing the server
says, so every member decides alike. For a channel role it is a pure function:

| Signer                                         | Add a user | Remove a member | Remove a moderator or admin | Remove another's device | Own removal, own devices |
|------------------------------------------------|------------|-----------------|-----------------------------|-------------------------|--------------------------|
| Channel admin in the tree                      | yes        | yes             | yes                         | yes                     | yes                      |
| Moderator in the tree (D1)                     | no         | yes             | no                          | no                      | yes                      |
| Member, guest, space admin, scheme holder (D2) | no         | no              | no                          | no                      | yes                      |
| Workspace owner or admin, in the group or not  | see below  | yes             | yes                         | yes                     | yes                      |
| A user outside the group                       | no         | no              | no                          | no                      | –                        |

- **A role counts only with a leaf.** The signing device must have a leaf in the tree with the signing
  key in its certificate, and that certificate must verify against the key the context names. So an
  admin who left has no authority, and a revoked device loses it with its leaf, without a look at a
  device list the server could hold back.
- **Workspace signers** keep §4.6: any change for the members to commit, except bringing a workspace
  admin in against `admin_self_join` (#816). This is the one part that isn't in the context, since the
  roster and the policy aren't. A device reads the roster before it judges such a signer (only then,
  one request), so lag costs a read. A failed read holds the entry back and tries again; the entry
  isn't refused for a network error. The commit's authenticated data is readable before anything is
  decrypted, so the handshake key isn't spent. The import account (§4.10) joins as such a signer.
- **Leaving is always allowed.** `RemoveUser` of oneself, signed by any of the user's devices, also one
  that isn't in the group, and `RemoveDevice` of one's own device. Nobody is ever held in a group, the
  last admin included; the honest server's `last_channel_admin` check stays in front of that.
- **A device's further devices don't change.** Unsigned additions, external commits and add-backs of
  a user already in the group stay as in §4.6: they change nobody's membership. Their leaf must announce
  the capability, so an old app of a member can't join and is told to update; the user's other devices
  go on.
- **No self-add.** The public channel exception reads the server's word, so a strict channel doesn't
  have it. Converting to public (§4.7) needs strict turned off first, which is signed.
- **The server's word is out.** The checks that read it (`is_guest`, `for_public_channel`,
  `maybe_vouched_in_meeting`) don't apply in strict channels: guests hold no signed role, and who
  committed a signed change doesn't matter, only who signed it.
- **The server's roles can only refuse more.** An honest server still checks `manage_members` before
  its own step. The app offers an action only if both allow it, so nobody gets an error after the click
  (admin.md §1.1).

**Turning it on.** Off by default, per channel, and only for a private channel.

1. A workspace owner or admin asks (D3), in the channel's settings or the console.
2. Devices of this version answer with a signed "ready" in the group's queue, like a device-add
   request. Nothing changes yet and older clients pass over both. The asker's app lists whoever hasn't answered: "3 devices
   are on an older version or haven't been online", with removing a stale device on offer.
3. Once all have answered, each device refreshes its leaf to announce the capability: an empty commit,
   ranked like any commit (`device_add_stagger`). Today's clients refuse an empty commit
   (`MissingSignedChange`), which is why this can't start before step 2.
4. The asker signs a role entry, with its version and `prev_hash` as in §4.6.1, and any member commits
   it: one group context extensions proposal, with the signed entry in the authenticated data. Every
   member verifies the signer (fresh roster at the commit's server time), that the proposed roles are
   those of the entry, that at least one admin has a leaf, and that the commit does nothing else.

**Role changes while strict.** A change takes effect for commits when it is committed the same way: a
role entry signed by an admin of the context with a leaf, built on the context's hash exactly, or by a
workspace admin with a higher version. The log stays for the UI and the history, but the context wins
for commits. Any member may commit an entry in version order, so an admin outside the group can sign
one. It needs no age limit: a replay has a lower version or the wrong `prev_hash`. Turning strict off is such an entry with no roles, and removes the extension.
In its place the context keeps a record of where the chain stopped (the "off"'s version and chain hash,
type `0xF7C3`), so turning strict on again in that group must take the version after it and name it
as its predecessor (#2481). This closes
the withheld demotion (§4.6.1, residual risks) for strict channels: the server can delay the commit,
but can't let a member follow the group without it.

**A commit that is refused** (D4). A strict channel refuses without coming back:

- A commit a device can't accept under the rule, or at its own epoch can't read at all (finding 4),
  stops that device at the epoch. It records the commit and doesn't ask to be added back. It passes
  over entries of later epochs, which build on what it refused, and takes the next commit for its own
  epoch.
- It keeps writing with its current content key and shows: "A change to this channel's members was
  refused. Messages still reach the people who were in it. An admin has to decide." Its outbox counts
  as caught up. Keys don't rotate and removals wait in the meantime.
- **An admin continues the group from the last good epoch.** A channel admin or workspace admin
  chooses "Remove {name} and continue" or "Continue": a rewind request carries their commit for that
  epoch, and the server drops the queue's entries and the group information from there on, sets the
  epoch back and takes the commit, in one transaction, with an audit row, under
  `manage_channel_roles`. Nothing about it is signed or needs
  to be: the first commit per epoch has always been the server's word, so a rewind gives a server no
  power it hasn't got. Members judge that commit like any other. A device already past that epoch
  ignores it and stops at the next entry it can't read: a hostile server gets a denial of service it
  already has, not a way to take back a real change.
- Whoever followed the refused commit (the committer, somebody it added, a new device that read its
  `GroupInfo`) can't read on after the rewind, and falls out.

A member with a modified client can thus pause a channel's membership changes, also without a hostile
server (finding 3). Messages keep flowing and an admin ends it with one click. That is the price of a
refusal that holds. A later version of the server could refuse such a commit earlier by reading the
signer from the authenticated data.

**Falling out in a strict channel.** A device that missed commits for another reason (a restored
backup, a bug) still asks to be added back, since it has nothing to refuse. Its welcome now has to
come from a channel admin or workspace admin of its newest verified snapshot (the context it knew,
carried forward along the signed roles changes the server keeps, "The chain of roles changes" below),
or it isn't opened: anything else is finding 2 again. Other members answer only after
`strict_rejoin_wait` (client, 7 days), and then the device asks its user: it shows who is in that tree
against its last tree, and joins on their word. It does this at once when its own user is the only
admin it knows of, because nobody else could answer. A welcome without the extension is taken only if
the device saw strict turned off in its group, or a verified chain ends in "off" and the server's hint
says strict is off too. After any add-back the device shows a line for everyone new or gone since its
last tree.

**Expired or lost admins, no admin left** (D5).

- Channel roles have no expiry. An admin who lost all devices has no leaf that signs anything; another
  admin or a workspace admin demotes them. A deactivated account is the server's word and changes
  nothing here until somebody removes it (§4.6, "Deactivation suspends").
- "No admin left" means no admin of the context has a leaf. Then only workspace signers can change
  membership or appoint a new admin (admin.md §2.5), which they do from outside the group; the
  members' clients commit it. Prerequisite: the console's assignment must sign, which it doesn't yet
  (admin.md §2.5).
- With no fresh roster either (all owners lost, admin.md §2.3.1), membership stays frozen. People can
  leave and devices come and go, and chat goes on. The channel never falls back to "every member":
  a rule that a member can trigger by waiting is no rule.

**Older clients.** They can't be in a strict channel, so there is no mixed group to reason about:
capability and rule ship together, and a client announces the capability only if it implements the
rule.

- A channel that didn't opt in behaves exactly as today, with any mix of versions, on every version.
- A client of today refuses the commit that turns strict on (`UnsupportedProposal`), so it must not be
  in the group by then. Steps 2 and 3 and `required_capabilities` make sure of it. A device of this
  version downgraded later stops at the next role commit and falls out.
- Somebody whose only app is older can't be added (`InsufficientCapabilities`, before anything is
  sent); the adder is told that person has to update. Key packages in the server's stock from before
  the update can't be used for this: a device replaces its stock when it updates.
- It can't start in one release. Before anyone can opt in, every device in the channel needs the
  version with the refresh of step 3, so the first opt-in is possible only once a channel's devices have
  updated. Nothing depends on a date: step 2 shows how far a channel is.

**Epoch conflicts and convergence.** Commits are linear: the server takes the first for each epoch, and
each commit is judged against the context of the epoch it is for, which every member holds alike.

| Situation                                          | What happens                                                                                              |
|----------------------------------------------------|-----------------------------------------------------------------------------------------------------------|
| Two admins' changes race                           | One wins, the other discards its commit, catches up and commits again (§4.6, Freshness)                   |
| A demotion races the demoted admin's change        | Their order decides. If the change is first it stands; if not, its commit refuses it locally              |
| A change was signed, then its signer was demoted   | Judged at the commit's epoch: refused, and the admin's app is told                                        |
| Two role entries race                              | The server's `version_conflict`, and the second has the wrong `prev_hash` if it gets through              |
| A device of the committer's user is offline        | Reads the same queue and context later, with the same verdict                                             |
| A device's roster lags behind a workspace signer's | It reads the roster first; if that is withheld it refuses and is brought back like a device that fell out |

Honest clients never commit what they would refuse, since the committer runs the same check first.

**Relation to issue #1171.** Founders aren't anchored: a founder's claim is trust on first use, so a member
and a hostile server can make one up. That must not be able to switch a channel to strict, or the member
would lock the real admins out. So only workspace signers turn it on for an existing channel (D3), and
this doesn't wait for #1171. It helps #1171 in return: once a channel is strict, its context says who is
admin in a way every member verifiably shares, so a channel admin of the context could purge at once
(§4.6, "A signed deletion"). A channel founded with the extension in its very first epoch would have its
founder bound to the group from the start, for the founder half of #1171; it proves the roles were set
before anybody else was in it, not who created the channel. The space half is untouched. #1171 is
decided in §4.6.5: an anchor in its own extension (`0xF7C1`) from epoch 0, and strict from creation as an option
(its D9, #1729).

**Residual risks.**

- A new device or a new member who joins while a refused commit stands, from its `GroupInfo` or the
  committer's welcome, is on the wrong side until the rewind and can't tell. Before opening a welcome,
  it can only check the leaves.
- A hostile server can show different commits for an epoch to different devices. That forks a group
  today too, with or without this design, and shows up as devices falling out.
- Workspace signers depend on each device's roster and policy, so a withheld roster or policy can
  still make one device differ (admin.md §2.3 bounds how long).
- A device that fell out and whose user takes a member's word after the wait can be brought into a
  tree nobody authorized. It shows who is in it first.
- **The chain of roles changes proves signatures, not commits** (#2251). A device that fell out
  verifies that each link was signed by somebody the previous link's roles allowed; it can't tell
  whether the group ever took it. Links aren't tied to commits (the server could show any signed
  change it ever saw), the 32-epoch window isn't checked (the device doesn't know the epochs), and "a
  role counts only with a leaf" needs the tree of the commit's epoch, which the device doesn't have:
  the stand-in is "the signing device is listed and not revoked on its user's newest device list the
  device holds". So these verify although the group never took them:
  - a change the members refused, whose commit the server kept (an admin without a leaf, a change
    made stale by a demotion that came first, a commit stopped at and never rewound);
  - a change signed for a predecessor and then beaten to its epoch, or an outside signer's proposal
    the server kept from the members (its version and `prev_hash` came from the server's hint, so a
    hostile server picks what it continues);
  - a change of an admin whose device was revoked by a device list the server withholds from this
    device;
  - an old signed change shown again in its place: the version and the hash chain only stop it from
    being used anywhere but after its own predecessor.

  A chain also ends wherever the server cuts it. So what the device gets is the end of *a* chain of
  authorized signatures after the roles it knew, not necessarily the group's. Bounds: two changes of
  one version that both continue the chain refuse it, wherever they are (a longer branch isn't
  preferred, so a demoted admin's own branch, signed on from the roles where they still were one,
  only makes the device judge as before), as does a change signed for a predecessor the chain
  doesn't hold; a welcome with the extension still needs an admin of that end (or a workspace
  signer); the end is used for that one welcome and never kept, so it can't spread to the user's
  other devices or hide what a device later sees in its group. The case the design accepted: an
  "off" or new admins the group didn't take become the chain's end, and the device joins a group
  of a member's or the server's making together with a welcome from it (for an "off", only while
  the hint says not strict). With an honest server that takes an admin of the chain's end signing
  it (who, as an admin of the roles the device knew, could bring it into a group of theirs before
  this too), or a change kept with a commit the members refused, until an admin's rewind drops it.
  Anything else takes a hostile server: cutting the chain, hiding a demotion or a revoking device
  list, showing a withheld proposal. The device then holds only the people its tree shows, and the
  lines after the add-back name everybody new or gone; without the chain it would be asked to decide
  after the wait, with the same tree shown. This is weaker than before for exactly these cases.
  Any member can deny the improvement, in the safe direction: a planted change for another
  predecessor, or a second signed change of a version by somebody the previous roles allow (a
  demoted admin included), refuses the chain; links naming more signers than the device reads, or
  a roster the device can't read fresh, leave it unused. A change claiming a workspace signer the
  newest roster doesn't name is passed over (#2485): a demoted workspace admin's genuine change
  then ends the chain before it, or refuses it with a missing link. The device then judges by the roles it knew,
  as before. Closing it fully takes the epoch's tree, i.e. a member's signed `GroupInfo` of that
  epoch (option D of #2251), much larger.

**The owner's decisions.** The owner chose the middle column for all six; the design above assumes it.

| No. | Decision                                                                | Chosen                                                                                                                                                          | Alternatives                                                                                                |
|-----|-------------------------------------------------------------------------|-----------------------------------------------------------------------------------------------------------------------------------------------------------------|-------------------------------------------------------------------------------------------------------------|
| D1  | What moderators may do                                                  | Remove plain members; add nobody. Whether a target is a workspace admin is roster data, which devices can see differently, and adding is what discloses content | The built-in scheme's add and remove (then `owner_approval` can't hold against a moderator); nothing at all |
| D2  | Space admins and holders of a custom scheme                             | No commit rights from those: they aren't signed. Whoever needs them gets a signed channel role. Opting in lists who loses what                                  | Refuse to opt in where a scheme grants `manage_members`; sign the schemes (much larger)                     |
| D3  | Who may turn it on                                                      | Workspace owners and admins only, for now; a channel admin asks them                                                                                            | Channel admins of a workspace-anchored snapshot (per device today, so not alike without #1171)              |
| D4  | A refused commit: stop, or come back                                    | Stop, and an admin continues from the last good epoch. Coming back makes the rule worth little (finding 2); then rather not build it                            | Come back as today, with an alarm: detection only, and no better than today's line                          |
| D5  | No admin left, and no fresh roster                                      | Membership frozen, people can leave                                                                                                                             | Moderators with a leaf may sign the next admin                                                              |
| D6  | One old or stale device blocks opting in, and an old app can't be added | Accept it: a group with an old client has no rule. Removing a stale device is offered                                                                           | None that keeps the guarantee                                                                               |

**What implementing it takes** (`teamcraft-crypto` done in #1197's first part; the rest in follow-up issues):

- `teamcraft-crypto`: the extension and its parser (with a fuzz target), capabilities in key packages,
  group creation and external joins, the role commit, the pure verdict, a separate refusal from an
  unreadable entry.
- `teamcraft-core`: reading the context instead of the log for commits, the ready and refresh steps,
  stopping at a refused commit, the outbox while stopped, the welcome's sender and tree checks.
- `teamcraft-server`: the rewind in one transaction, with its audit row and permission; stock replacement
  of key packages if it isn't there.
- Clients: the setting, the list of who blocks it, the notice, the admin's decision, permission gates,
  and the console's signed assignment, on desktop, web, Android and iOS. Done in #1897 except the
  console: the core keeps a view of each private channel's strict mode in the store (made from the
  group after every commit, stop, held welcome and strict step), and
  `teamcraft_client_api::strict_channel` decides what is offered (`StrictGates`: the context's roles
  or the fresh roster *and* the server's permission) and who loses what (D1, D2). No view is made
  while the build's leaves don't announce the capability, so no app shows the setting or claims the
  protection before `strict-channels` is on. The "has to update" of an older app is the anchor's
  (`MustUpdate`): the group's `required_capabilities` names both extensions.
- Tests: every role and action combination against the pure verdict; malicious commits refused alike on
  all members; a fresh-group commit; older and capable clients in one group; race and rewind convergence.

What the design relies on from openmls 0.9 was tried in a throwaway test against `ConversationGroup`, not
kept in the tree: a required-capabilities proposal fails while a leaf lacks it
(`RequiredExtensionNotSupportedByAllMembers`); after a refresh with `leaf_node_parameters` it works and
both sides hold the same extensions; a joiner's welcome carries them; a package without the capability
can't be added (`InsufficientCapabilities`); an empty extension list turns it off; today's clients refuse
the switch (`UnsupportedProposal`) and an empty commit (`MissingSignedChange`); a commit from a group
founded alone fails on decryption.

**Review and implementation notes** (#1197, first part: `teamcraft-crypto`). Reviewing the design while
writing the code changed or pinned down the following. The review was done by the implementer; an
independent crypto review of these points is still asked for before any app switches the rule on.

- **Encoding.** The extension (`0xF7C0`) holds a format byte and the last `SignedStrictRolesChange`, so it
  verifies on its own like the anchor's last change: the change names the conversation, `version`,
  `prev_hash`, `signed_for_epoch`, `signer_role`, `roster_version`, the mirrored role log entry
  (`role_log_version`, `role_log_hash`: shown, never decided on) and the roles, each with the identity key
  its holder signs under, ascending by user, at most 64. An empty list is "off" and never sits in a
  context. A larger extension than 8 KiB isn't parsed; a newer format or an unknown role is "update the
  app".
- **Domain separation.** The change is signed as a workspace log entry of its own kind (`StrictRoles`, 8)
  under `TeamCraft-v1 workspace log`, with its version. A §4.6.1 role entry, which a founder may have
  signed on trust at first use, never passes for one, nor does a properties change or a roster entry
  (tested). The chain hash is `TeamCraft-v1 strict roles` over the change's TLS encoding without the
  signature, so a re-signed change of the same content chains the same.
- **The signer's role is signed.** `signer_role` says which rule the change claims (a channel admin of
  the context, or a workspace signer at `roster_version`), so one change can't be judged under the other.
- **Every change chains exactly.** The design let a workspace admin sign "a higher version" without the
  context's hash. That lets a workspace admin's entry, signed on an old state and held back, undo later
  admin changes it never saw. Now every change is the current version plus one with the current hash; a
  workspace admin outside the group reads both from the server's hint, and a wrong hint only gets the
  entry refused.
- **A 32-epoch window on every roles change.** The design needed no age limit, since the chain stops
  replays. Turning on had no chain before it, though: an old "on" could be replayed after an "off". So
  every roles change is accepted only from `signed_for_epoch` to 32 epochs after. Since #2481 the
  context records the "off" (below), and an old "on", whose version is at or below the "off"'s, is
  refused inside the window too.
- **Turning on again continues the chain** (#2481). Turning strict off replaces the roles extension
  with a `StrictOff` record (type `0xF7C3`: a format byte, the "off"'s `version` and its chain hash),
  required of every leaf in its place. A turning on in a group whose context holds one must carry
  exactly the next version and name the "off" as its predecessor (`prev_hash` = the record's hash,
  as the chain verifier requires after an "off" too); a rolled-back, replayed or skipped version is
  `WrongVersion`, another predecessor (a first turning on's zero one included) `BrokenChain`, for the
  committer and every member, so a member's buggy or older client can't break the chain the server
  keeps for devices that fell out. A group that was never strict has no record, and its first turning
  on starts at any version with a zero `prev_hash`. A channel's group is founded once, when the
  channel is created (only the notes and DMs are ever founded again, and they are never strict), so
  the record is never lost while the channel exists. Should a future path found a channel's group
  again, the record would be gone with it, and a turning on there would again take any version from
  a zero `prev_hash`: within its 32-epoch window, an old "on" of the workspace signer could then be
  committed again. Every leaf announces `0xF7C3`, with or without the `strict-channels` feature, since
  openmls admits only leaves that announce every context extension and a channel that was strict once
  keeps the record. Leaves of builds from before it can't be added to such a channel, nor can such a
  channel be turned off while one of them has a leaf: strict channels never shipped before it, so no
  group is affected (alpha, no compatibility kept).
- **Roles are judged under the context's keys only.** An admin or moderator counts if the change's
  certificate verifies under the identity key the context names and a leaf of that user and device signs
  with the certificate's key. No directory pin and no device list decide it, so every member decides
  alike. The pinned key is read only for leaving and for workspace signers.
- **Leaving** is a `RemoveUser` of oneself or a `RemoveDevice` of one's own device, by anybody, the last
  admin included. Adding oneself is never allowed (no self-add).
- **Workspace signers** need `workspace_signer` confirmed on the newest roster (`Standing::Confirmed`)
  and the existing `is_authorized` (`admin_self_join`). An unknown roster is `StrictRosterNeeded` (for a
  roles change `RosterUnknown`), which `MlsError::is_strict_retry` marks: hold the commit and read the
  roster, don't stop. Space admins and scheme holders get nothing in a strict channel (D2, tested against
  the same change passing in a channel that isn't strict).
- **The server's word about guests** (`is_guest`) isn't read in a strict channel, for signed changes,
  additions of further devices and rejoins alike.
- **What stops a device** (D4) is the apps' to decide from the error: a strict refusal
  (`StrictRefused`, `StrictRoles`, and any other authorization error in a strict group) stops it; a retry
  doesn't; an entry it can't read at its own epoch (finding 4) comes back as an openmls error, told apart
  from both (tested with a group founded alone).
- **The roles commit** is one group context extensions proposal and nothing else; the new context must
  equal the current one with the roles set (replacing the roles or the "off" record in place, or
  appended) and `0xF7C0` in `required_capabilities` in place of `0xF7C3` (appended, other requirements
  and every other extension byte for byte). "Off" sets the `StrictOff` record the same way, with
  `0xF7C3` required in place of `0xF7C0`. Turning on is refused for a
  meeting chat's anchor; DMs and the notes have none and are the apps' to keep out.
- **The leaf refresh** (step 3) is an empty commit whose path leaf announces this build's capabilities.
  This version takes an empty commit in every group, strict or not; older apps refuse it, as designed.
  `leaves_without_strict` lists the devices that still block turning on (D6).
- **The welcome's sender** (`StagedJoin::check_strict_sender`) is checked against the roles the device
  knew (carried forward along the chain of roles changes, #2251), not the welcome's own context: an
  admin of those with a leaf certified under the named key, or a workspace signer. Bob's modified
  client, having committed a refused addition, can't bring Dave back into its fork (tested).
- **The capability** is announced only with the `strict-channels` feature (always in the crate's own
  tests). An app turns it on once it implements stopping, the ready step and the welcome check.
- **Renames and moves** (§4.6.5, D5, #1924): in a strict channel the properties verdict reads the
  context too. An admin of the context whose signing device has a leaf signs as `channel_admin`,
  judged under the key the context names, so every member decides alike; such an admin also moves the
  channel. Otherwise only a workspace signer of a fresh roster renames or moves it; a roster this
  device can't judge yet is a retry (`PropertiesChangeError::RosterNeeded`, `is_strict_retry`), not a
  refusal, so it doesn't stop the device. A strict channel's plain members, moderators and guests
  rename nothing into the anchor; the server's name is then stale, as for any change the anchor
  doesn't hold. Outside a strict channel nothing changes.
- **The ready answer** (#1924): a device signs `StrictReady` (the conversation, the ask's random ID,
  its own user and device, the strict format it implements) with its device key under `TeamCraft-v1
  strict ready`; `ConversationGroup::verify_strict_ready` checks it against the signature key of that
  device's leaf, so neither the server nor another member answers for a device. The ask (`StrictAsk`)
  is unsigned: it asks for answers only, and apps answer only an asker the roster names (below).

**The app and server part** (#1896, first part; `strict-channels` still off). In `teamcraft-core`
(`client/strict_channels.rs`) and `teamcraft-server`:

- **Stopping** (D4): in a strict group, a commit `process_message` refuses (any error but
  `is_strict_retry`) stops the device at its epoch. The stop (`StrictStop`: epoch, the refused entry,
  its claimed signer, the reason) is written with the group state and the cursor past the entry. While
  the group is still in that epoch: entries of later epochs are passed over (not "behind"), no rejoin
  request goes out, the outbox counts as caught up and keeps the content key, and every commit of the
  device's own is refused before it is posted (`StrictStopped`). The next commit for the epoch that
  merges ends the stop with the epoch.
- **A retry** (`StrictRosterNeeded`, `RosterUnknown`) reads the workspace logs and judges again; a
  failed read holds the entry (the cursor stays). A roster that still doesn't judge the signer makes the
  device behind, so it is brought back like one that fell out (the table above).
- **Continuing**: `continue_strict_channel` commits "Remove {name}" (a signed removal) or an empty
  commit (a leaf refresh) for the stopped epoch and posts it to `POST …/mls/rewind`. The server checks
  membership, a channel, `manage_channel_roles` and the device; in one transaction it drops the commits
  from that epoch on and every entry of later epochs (the epoch's own proposals, key messages and the
  welcomes into it stay), drops newer group information, sets the epoch back, appends the commit and
  writes the audit row `mls_group_rewound`. An epoch the group hasn't reached is an epoch conflict; the
  current one is an ordinary commit. No migration: the audit log is the generic one. The server can't
  tell a strict group from another, so the rewind is bounded: it is refused before anything is read
  unless `[policy] strict_channels` is on (off by default, until the apps turn strict channels on), and
  it goes back at most `MAX_REWIND_EPOCHS` (8) epochs and not past a commit older than
  `MAX_REWIND_AGE_DAYS` (30 days). A refused commit stops every honest device at once, so the last good
  epoch is a few behind at most; further back would take back real changes for devices that are
  offline and drop their queue entries.
- **Roles**: `set_strict_roles` signs the change (a channel admin of the context with a leaf, otherwise
  a workspace signer at the newest roster's version, D3), mirrors the role log head, and commits it
  after reading the roster. Only for a private channel (`NotStrictCapable` for DMs, meeting chats, the
  notes and public channels); a strict channel isn't converted to public before strict is off.
- **The roles a device knew** go to the account data (`strict_roles`; an entry without roles once a
  merged commit turned strict off) after every merged commit, with the roles change's version, and
  merge by the higher epoch, never by version: the first turning on in a group takes any version, so
  an "off" of a high version must not hide roles a later turning on set at a low one. The version only sets the
  next turning on of this user's apps. A device that fell out (it has the group or asked to be added
  back) opens a welcome back only after `check_strict_sender` against them, carried forward along the
  chain for that welcome (below), or one without the extension only if it saw strict turned off.
  Otherwise the welcome is refused and held (`StrictRejoinHold`, with who is new and gone against its
  last tree); `strict_rejoin_prompt` says when the user may decide (`strict_rejoin_wait`, 7 days, or
  at once when the user is the only known admin) and `accept_strict_rejoin` asks again and takes the
  next welcome. A further device of the user, never in the group, joins as before.
- **Answering rejoin requests**: in a strict group, members who are neither its admins nor workspace
  admins answer only after `strict_rejoin_wait`.
- **After a held welcome** (#2483): the device stops asking to be added back. It doesn't ask again
  on its own, also not once what held the welcome is gone (a roster shown again, a chain read that
  passes now): a device that holds every welcome would otherwise make members commit, and spend its
  key packages, after every `rejoin_cooldown`. The way back is the user's word: `accept_strict_rejoin`
  (once `strict_rejoin_prompt` is due) asks again, members answer it past their `rejoin_cooldown`
  since the held add-back (#149; they can't see the hold), and that welcome is judged afresh, the
  chain read again. A welcome from an admin arriving otherwise (an admin adding the device) still
  opens at once.

**The opt-in and the rest** (#1924, `strict-channels` still off). In `teamcraft-core`
(`client/strict_opt_in.rs`) and `teamcraft-server`:

- **The ready step** (step 2): `ask_strict_ready` posts a `StrictAsk` (proposal magic `TCSA`) from a
  workspace owner or admin of a fresh roster (D3) whose device is in the group of a private channel.
  A device of this version takes the ask only if the asker is such an admin on its roster (read again
  once if not) and the asker's signed device list names the device that posted it; the newest ask
  wins and its answers start over. It answers once with a `SignedStrictReady` (`TCSY`), and counts
  every answer that names the newest ask and verifies against the answering device's leaf. Nothing
  answers unless this build's leaves announce strict channels (`announces_strict_roles`), so a device
  that doesn't implement the rule never says it is ready. Older apps pass over both entries.
  `strict_readiness` lists the devices whose leaf lacks the capability and that haven't answered
  (`waiting`, D6), those that answered and haven't refreshed (`refreshing`) and whether every leaf
  announces it (`is_ready`); `remove_strict_blocker` removes a waiting device with a signed
  `RemoveDevice`, judged like any. Only devices in the group read the queue, so the list is a
  member's; a workspace admin outside the group asks, but sees the answers only through a member.
- **The leaf refresh** (step 3): once every device whose leaf lacks the capability answered, each of
  them commits `commit_leaf_refresh`, ranked by device ID among them (`device_add_stagger` apart,
  at most `device_add_max_rank`), so they rarely take the same epoch; one that loses the epoch catches
  up and tries again a stagger later. It is re-judged after every merged commit, so removing a
  waiting device lets the others go on. Never before every such device answered, since older apps
  refuse an empty commit; never while the device is stopped (D4).
- **A workspace signer outside the group**: `set_strict_roles` without a group reads
  `GET …/mls/strict` (the group's epoch and the hint below; members and holders of `manage_members`),
  signs the change as a workspace signer at the newest roster's version on the hint's version and hash
  (turning on: one above the hint's version, the hint's hash as `prev_hash` after an "off", zero
  before any roles change) for the hint's epoch, and posts it as a
  proposal (`TCSP`). Members keep it and commit it after their rank among the group's devices
  (`device_add_stagger`), dropping it once the group holds that version or it is past its 32 epochs; a
  roster to read first or a leaf still lacking the capability keeps it for later. A wrong hint only
  gets the change refused.
- **The hint**: a roles commit carries `strict` (`is_strict`, the change's `version` and chain
  `hash`, and since #2251 the signed `change` itself) in `POST …/mls/commits`; the server stores it on
  the conversation in the commit's transaction (migration `0110`; the change goes into the chain,
  below), shows it as `strict` in the conversation (without the change) and tells the members
  (`ConversationUpdate`). The server refuses to make a channel public while the hint says strict
  (409), as the apps do; a rewind never carries one. Each commit's hint is also kept tied to the
  commit (`mls_strict_hints`, migration `0116`, `ON DELETE CASCADE`); a rewind that drops a commit
  that told one sets the conversation's hint, in its transaction, to the newest one a remaining
  commit told, or back to not strict without version and hash when none is left (#2482), so the
  hint never names a version the chain no longer has. Hints from before `0116` aren't kept: a rewind
  that drops none of the kept ones leaves the hint as it was. Nothing decides on it: the context
  alone switches strict.
- **Key package stock**: a device whose leaves announce strict channels and whose stock on the server
  was made before (or never noted) uploads a whole new stock with `replaces_stock` once; the server
  drops the device's unused regular packages in the same transaction. Packages claimed before stay
  with their claimers. An older server ignores the field.

**Modified clients, convergence and the add-back** (#2251, `strict-channels` still off). In
`teamcraft-core` (`client/strict_channels.rs`, `client/groups/`), `teamcraft-server` and the UI:

- **Tests with a modified client** (`tests/suite/strict_channels.rs`): the core's `test-hooks` feature,
  only ever a dev-dependency of its own suite, gives `Client::commit_unchecked_change`, which commits
  a signed change without the committer's verdict (`teamcraft_crypto::mls::test_hooks::
  set_unchecked_commits`), as a modified client could (finding 3); `FakeServer::withhold_roster` shows
  one reader an older roster. Tested: a plain member's signed removal or addition refused alike by
  every member, "Remove {name} and continue" and "Continue" through the rewind, two admins continuing
  at once, a withheld roster making a device fall out and an admin's welcome bringing it back, and a
  member's welcome held until the user takes it after `strict_rejoin_wait`, and a welcome held for a
  withheld roster not asked for again without the user's word once the roster shows (#2483).
- **Two admins continuing at once.** A rewind names the refused commit it replaces (`replaces`, the
  stop's queue entry). The server rewinds only while that commit still holds the epoch; otherwise it
  answers an epoch conflict, and the second admin catches up: the first one's commit for the stopped
  epoch ends its stop, and its own removal is then done already or an ordinary commit. Before, the
  second rewind dropped the first one's continuation, which its committer and the members who had
  merged it already were past, and the group parted. A rewind without the field (an older app)
  replaces any commit of the epoch, as before.
- **The roster is read before a workspace signer's commit is processed, not after.** openmls spends
  the epoch's handshake secret when it decrypts a commit, so judging the same commit again on the
  same group fails ("deleted to preserve forward secrecy"), and the retry stopped the device instead.
  The app now decides from the authenticated data, which MLS sends unencrypted, whether the commit
  may be judged on the roster (`mls::strict_commit_reads_roster`: a roles change signed as a workspace
  signer, a rename or move, and a membership change by somebody the context doesn't name as an admin,
  except leaving), reads the roster first and processes the commit once, as the design says. A
  roster that still doesn't judge the signer makes the device go past the entry and ask to be added
  back at once. This also closes a stop on an honest server: a removal by a workspace admin promoted
  just before was judged on the device's older roster and refused (`Refused`, not a retry, since a
  membership change names no roster version), and nobody else stopped to continue from.
- **A welcome back is checked also when the device kept its group.** Dropping the group for the
  welcome dropped the record of the rejoin request with it, so the welcome's sender wasn't checked
  and any member's welcome was opened at once. The check now takes the rejoin from its caller.
- **Who is new or gone after an add-back.** When a device that knew the channel strict drops its
  group for a welcome back, it keeps the group's users (until a welcome is opened, also across held
  ones). After it is back, from an admin's welcome or on the user's word, it writes a line for every
  user new in the tree or gone from it (`ConversationEvent::ChangedWhileAway`, derived from the
  welcome it opened; a member's message of that kind stays hidden). A held welcome's `joined` and
  `gone` are against that tree too; before, the dropped group left them against none. Desktop and web
  show the lines (`ws-joined-while-away`, `ws-gone-while-away`); Android and iOS pass over the event
  until they render it (#2464).
- **Not yet**: the server's early refusal from the commit's authenticated data, the lines above on
  Android and iOS (#2464), and the independent crypto review asked for above. Until then the feature
  stays off and no channel turns strict.

**The chain of roles changes** (#2251, the owner's option A; `strict-channels` still off). Before, a
device that knew a channel strict and fell out opened a welcome without the extension only if one of
its user's devices had merged the "off", and judged a welcome with it by the roles it knew. So an
honest "off" while all of the user's devices were away ended in the 7-day wait and a decision the user
couldn't judge, and so did an admin appointed while the device was away. Now the server keeps the signed
changes, and the device verifies them itself. What this does and doesn't prove is under "Residual
risks" above.

- **What the server keeps** (migration `0115`, `mls_strict_changes`): the committer sends the
  `SignedStrictRolesChange` (as in the commit's authenticated data after its marker, at most 8 KiB) as
  the hint's `change`; for a channel, the server stores it under the hint's version in the commit's
  transaction, tied to the commit (`mls_message_id` in the primary key, `ON DELETE CASCADE`). Every
  commit's change is kept, so a version can have several (the one the group took, ones it refused, a
  member's junk): nothing a member stores blocks a roles change. A rewind drops the commits from its
  epoch on, and with them the changes they carried. A hint without the change (an older app) adds no
  link, so the chain has a gap there. The server never decides on the bytes.
- **What it shows**: `GET …/mls/strict?after={version}` adds `changes` (`version`, `commit`,
  `change`), ascending by version and commit from `after + 1`, at most 64 per answer with `has_more`;
  the next page names the last change's version and commit (`after`, `after_commit`). Readable by
  members and holders of `manage_members`, as before. A device that fell out asks to be added back
  with a proposal, which only those may post, and membership is per user, so its user reads the chain
  whether or not its device has a group (the owner's decision 3; no further rule was needed).
- **What the device verifies** (`teamcraft_crypto::strict_roles::ChainVerifier`, pure, one version
  at a time; `verify_chain` at once; fuzz target `strict_chain`): of each version, the changes that
  parse, name this conversation, are stored under their own version and name an end of the chain as
  their predecessor (`prev_hash`; after an "off", that "off"), and whose signer the previous roles
  allow: a channel admin of them, certified by the identity key they name, whose signing device is
  listed and not revoked on that user's newest signed device list, signed by that same key (the
  owner's decision 2: the device-list check, not workspace signers only); or a workspace owner or
  admin of the roster the change names, `Judged::AsNamed`, whom the fresh roster the device reads
  first confirms. The device holds only that newest roster, which can't say whether somebody it
  doesn't name was an admin of an older one; any member can sign a change that claims to be a
  workspace signer's, naming any roster version. So one the newest roster doesn't name, or a roster
  version above it, is refused like any unauthorized signer (#2485), not left to judge later, which
  had kept every fallen-out device retrying. A demoted workspace admin's genuine change is refused
  with it: the chain ends before it, or, when an admin along the chain signed on after it, shows a
  missing link and is refused; either way the device judges by roles it knew, the safe direction. After
  an "off", only turning strict on again continues: a workspace signer, the "off" as `prev_hash`, the next
  version. Changes nobody allowed signed, junk and changes of another conversation are passed over.
  Refused: a change signed for a predecessor the chain doesn't hold (a missing link or a fork), a
  version none of whose changes continues the chain while later ones follow that an admin along
  the chain (under the key those roles named) or a workspace signer as above signed (anybody can
  store a change under any version, so after anyone else's the chain just ends there), two changes of one
  version that both continue it (anywhere: the longer branch isn't preferred), versions past what
  the server stores (`MAX_STRICT_ROLES_VERSION`, also in the group's verdict), and a newer format.
  The server keeps every member's change unverified, so only an authenticated change refuses the
  chain (#2484): a newer format only when its signer is one the previous roles allow (the check
  above; a newer app's change, with a role or signer kind this app doesn't know, is read with those
  fields raw so its signature is checked over the bytes as sent, under both signer kinds when the
  kind is the unknown one), and a change for another predecessor only when it is signed by an admin
  (listed) of any roles along the verified chain, the known ones included, or a workspace signer as
  named: the roles at the end may be a branch the group never took, whose admins needn't be those who
  signed the real next change. A member's (or the server's) change of the next version for another
  predecessor, or with an unknown value, is junk and passed over: it can't block the way back.
  Likewise the signers a step reads device lists of are only admins along the chain whose identity
  key verifies a link of that version (workspace signers' keys come with the roster), so junk
  naming other users can't exhaust the signer limits below. A retry, never a refusal, is only what
  depends on the device's own state: the device list of an admin whose key verified a link
  (`DeviceListUnknown`), or no fresh roster at all (`RosterUnknown`, whoever signed the link). No
  member's link can cause one while the device holds a fresh roster, and the app reads one first;
  each welcome verifies once and holds on a retry, so nothing loops.
- **What the app does with it** (`client/strict_channels.rs`): before judging a welcome back into a
  channel its user's devices knew strict, the device reads the chain after the known version (pages
  must move forward; at most `max_strict_chain_changes`, 1024) and verifies it version by version,
  reading the device lists of the signers a step reaches (and the roster once a workspace signer
  signed one), stopping at the first failure. Device lists are read only under identity keys the
  device holds already (pinned, from the account data, the roster's): links name whom they want,
  so the chain pins nobody on first use, and more than 4 signers of a version or
  `max_strict_chain_signers` (16) in all leave the chain unused. The end judges this welcome only and is never kept. A
  welcome with the extension is judged by `check_strict_sender` against the chain's end, so an admin
  appointed while the device was away brings it back at once. A welcome without it opens if the chain
  ends in "off" and the server's hint, read with the last page, says strict is off as of that change
  or later: the server could cut a chain right after an "off" and hide the turning on again, so this
  takes the server's word that nothing followed (and an older app's turning on, which sends no
  change, shows in the hint). A read that may pass (the network) is retried like a failed pin: the
  device asks to be added back again. A chain that is too long, doesn't move forward, doesn't verify
  or can't be judged yet, or one ending in "off" while the welcome is strict, leaves the judgment by
  the known roles and the hold as before. Turning strict on again signs the version after the "off"
  the group's context records, which the members require (#2481); in a group without one, the version
  after the newest this user's devices saw. Never the hint's, so a hint a member made up can't fail
  the commit; an outside signer, who has only the hint, takes the version after the hint's, and a
  hint a member lowered gets the change refused by every member instead of breaking the chain.
- **Tested**: `strict_roles::tests::chain` (junk and unauthorized changes passed over, a fork
  anywhere refused, a longer branch included, gaps, disorder and replays, every signer, a revoked or unlisted device, a
  device list under another key, a roster that can't be verified beside a valid change, turning on
  again after "off", the highest version, the signers a step needs, a member's change for another
  predecessor or with an unknown value passed over beside the real one, an admin's or workspace
  signer's newer change asking to update, a member's self-signed workspace change, also for a roster
  far ahead, passed over without a retry, a valid rotation, a removed workspace admin's rotation
  passed over, an old rotation replayed, junk mixed with the real chain and past its end); in the core's suite an honest
  "off" while the device was away opening a member's welcome, missed role changes and the new admin's
  welcome opening, off and on again while away, a chain read page by page, junk beside the real
  change, a member's unchained or unknown-valued change not holding the welcome, a member's
  self-signed workspace change (also for a roster far ahead and past the chain's end) not holding it, and the hold kept for a withheld roster, a gapped, forged or forked chain (also at its
  end), a demoted admin's branch one version longer than the real chain, too many signers, an
  "off" the hint contradicts, a chain too long for the setting, pages that never end or end
  early; a lost read asking again; an outside turning on below an "off"'s version (a lowered hint)
  refused by every member; in the crypto suite a turning on again after an "off" at the next
  version taken, and rolled-back, replayed, skipped and tampered versions, another predecessor, a
  channel admin's and a revoked workspace admin's turning on refused by the committer
  and every member (`strict_roles::tests::turning_on_after_off`, `group::tests::strict::turning_on_again`); in the server's suite storing, paging by commit, a planted change blocking nothing, the
  rewind's cascade and who reads it.

### 4.6.3 Noticing a withheld channel role change (issue #876)

**Status: implemented** as decided (D1 to D4, end of this section, decided by the owner on 2026-11-05); "How it
is built" at the end says where, and what the design left to the code. It answers whether channel roles need a
freshness window like the roster's (`workspace_max_age`, admin.md §2.3). The short answer: not as a window on the roles. One decision can use a
time limit, the rest can't, and what helps most is that the entry reaches the members another way.

**The threat.** A hostile server keeps an entry of the role log away from some or all devices, so a demoted
channel admin stays an admin there. It takes the server to do it; a member alone can't. What that gives,
decision by decision:

| Decision (code)                                             | Who judges             | What the withheld demotion gives                                                                                   | Can a time limit help                                         |
|-------------------------------------------------------------|------------------------|--------------------------------------------------------------------------------------------------------------------|---------------------------------------------------------------|
| Purge at once by a channel admin (`signed_deletion`)        | Each device for itself | Destroys the channel's history on every member's device, in a workspace-anchored channel (see below). Not undoable | **Yes**: refusing costs only speed, the retention still holds |
| A channel admin's self-join approval (`approve_admin_join`) | The approver's device  | An honest former owner, who isn't told either, approves in good faith                                              | No: it would only break the owner back from a holiday         |
| Members merging that addition (`member_may`)                | Every member, alike    | A workspace admin gets in, with the line "approved by". No more than any member can do, see below                  | No: see "Why not on commits"                                  |
| The next role entry (`apply_entry`)                         | Each device, in step   | The demoted admin keeps signing, and can make somebody else an admin                                               | No: a quiet channel's admin could never change a role again   |
| Role display, the appointer line (`channel_member_view`)    | Each device            | A wrong label. The server's list caps it, and that server lists the old role anyway                                | No: it could only nag                                         |
| Integration sources, notetaker, import                      | –                      | Nothing: these read the roster, not the role log                                                                   | –                                                             |

The purge isn't in the issue, and it is the only one of these that can't be repaired afterwards. It is open only
on an anchored channel, which is one a workspace admin founded themselves or whose list they looked at (§4.6.1,
"What anchors"). Every other channel, so nearly all that were founded at first sight, already takes the retention
for a channel admin's deletion. The limit below therefore costs and protects less than the row suggests.
The merge rule
matters less than it looks: a member with a modified client and that server already get an admin past
`owner_approval`, unannounced (§4.6.2, finding 2). A former owner has no more power than that; they only get
a line that looks right.

**What noticing is worth today.** Heads in messages (§4.6.1) have three gaps:

- **A quiet channel carries nothing.** Only text messages carry a head (`messaging.rs`). If nobody who saw the
  demotion writes, nobody compares anything, and the person who signed it is often the only one who saw it.
- **An alarm stops little.** A channel's `maybe_alarm` is shown in the members section, to a workspace admin's
  device also above the app (§4.6.1, "Who hears about a contradiction"), and it refuses a purge and a founding.
  On a signed channel `approve_admin_join` doesn't read it.
- **An alarm isn't evidence.** A head is a member's claim, so a modified client can send a made-up one, and only a
  list a workspace admin looked at ends the alarm. Today that costs the speed of a purge and a line that stays. It
  rules out making the alarm stronger as it stands: any member could then block approvals.

A device that is ahead learns nothing from a member's older head (`note_head` ignores it), and it shouldn't
raise an alarm over one: a device doesn't read the role log when it connects, so an honest one that was
offline can really be behind.

**Why not the issue's first option: a "still valid" checkpoint by any channel admin.** The format would be
fine: an entry with an unchanged snapshot is an ordinary entry that today's clients accept, and it keeps the
anchor and the appointments (tried, below). The trouble is who signs it.

- **The person concerned holds a signing key.** The roster's window works because owners sign it and the admins
  it bounds don't. Here the demoted admin is an admin of the very snapshot to be refreshed, and their app,
  shown the old log, signs like any other. The window then bounds nothing.
- **Leaving out their own signature doesn't close it.** A third admin's app, shown the same old log, signs in
  good faith. So can a member the demoted admin just promoted (tried, below).
- **It needs an admin online and costs traffic.** It is a write per channel per half window, and each one has
  every online member's device read the log. That is 300 entries a fortnight for somebody who owns 300 channels,
  against the budget "no network while idle". A channel whose only admin is on holiday just goes stale.

**Why not the second option: an old snapshot counts as unsigned.** Quiet channels are normal, so without
checkpoints nearly every channel goes stale, and with them it inherits all of the above. And "unsigned" means
"every member may commit" in today's rule (`maybe_signed_admins`), so a stale channel would get weaker, not
stronger; it would have to mean "nobody may", which locks out the real owner.

**Why not on commits at all.** Whether a commit is merged must be the same on every member, or the group splits.

- A device's own clock differs between members, so it can't decide this (§4.6, "Server time for merge
  decisions").
- The commit's server time is the word of the very party that withholds: it sets the time just inside the
  window. The roster's freshness lives with that as one check among several; here it would be all the rule
  rests on.
- Older clients have no such rule. They merge what newer ones refuse, and the newer ones fall out and come back.
  That is the split this must not cause.

The answer for commits already exists: in a strict channel (§4.6.2) a role change is in the group context, so the
server can delay the commit but can't let a member follow the group without it. Until then, `owner_approval` in a
channel that isn't strict stays open to a withheld demotion, as it is to a modified client.

**The proposal.** Three parts, none of which changes a signed format.

1. **The entry travels in the channel too (D2).** Whoever signs a role entry and is in the group sends it,
   except for a founding at first sight (below), right after the append, as a hidden encrypted message
   (`MessageContent::ChannelRolesEntry`, a control message like `IntegrationSource`, through the outbox, so it survives going offline). A device verifies it with the same
   `apply_entry` checks, with the message's server time as the entry's:
   - The next version, valid: accepted, also if the log doesn't show it. The demotion holds, not just the alarm.
   - Valid, but the log doesn't show it after a read: a **proven** alarm. Somebody allowed to sign signed it, so no
     member can make one up.
   - Two valid entries for one version: a proven alarm too, and the first one seen stays.
   - A version further on, which this device can't verify yet: treated like a newer head today, read the log.
   - A founding with the mark `has_server_listed_roles`: skipped, without an alarm.
   - Anything else: skipped, without an alarm.

   **Foundings stay out** for two reasons. They aren't role changes: upkeep founds every old channel once, and that
   must not become a message per channel. And a server can get a second founding signed without a click, on a
   device it shows an empty log (§4.6.1, "What remains"), so two of them would be a proven alarm the server made
   itself. A fork of foundings stays what it is today, the alarm from heads.

   This gives nobody new power: a member can only pass on what an entitled signer signed, and replays are below the
   cursor. To hold a demotion back now, the server has to drop that message, and every later message of the signer
   too, since those still carry the head. It can tell which one to drop from the timing, so this isn't proof
   against it: it turns "don't serve one log entry" into "silence a person in the channel", which people notice.
2. **A proven alarm refuses approvals (D3).** It is shown as any alarm is today: the existing line in the
   members section, for everybody there (`channel-roles-alarm`), and the line above the app on a workspace admin's
   device. Nothing is ever shown because of age, and there is no new line and no notification. What it adds:
   `approve_admin_join` refuses while one stands, with its own refusal the UI words at the button. It ends the way
   every alarm does, with a list a workspace admin looked at (§4.6.1), so ending it takes that person's click. An
   ordinary entry doesn't end it. Nobody is asked anything while the channel is in order. The alarm from heads stays
   what it is: the line, and a refused purge, but no refused approval.
3. **A time limit on the purge, and only there (D1).** A channel admin's signature purges at once only if somebody
   **else** signed an entry this device accepted within `channel_roles_max_age` (client setting, default 30 days,
   next to `workspace_max_age`). Otherwise the deletion is a claim: hidden at once, history kept for the retention,
   and undone if the server lists the channel again. That path exists already, so nothing else changes: chat,
   approvals, role changes and the display don't look at the age, and an old snapshot is never called anything.
   A workspace admin's signature stays as it is, under the roster's window.

**Whose clock decides the limit.** Each device for itself, since a purge isn't a decision members must share and
refusing costs only speed.

- **The start** is the entry's `signed_at_ms`, the other signer's clock, capped at this device's clock when it
  accepted the entry, so a signer's clock running ahead buys nothing. Not the entry's `created_at`: the server sets
  that, and a later time would be freshness it made up. `signed_at_ms` is shown only today; this makes it count
  for this one purpose, without touching the document.
- **The end** is the latest of this device's clock, the deletion's `signed_at_ms` and the newest server time this
  device saw (as for imports, §4.10). Each of them being ahead can only refuse; a server that holds its time back
  gains nothing.
- **No extra leeway:** an hour's skew against 30 days decides little, and the wrong side costs a retention, not a
  channel. A device whose clock is behind and which hasn't heard from the server lately accepts for longer, on
  that device only. That is the same reasoning as the signed deletion's own age (§4.6).

**What a false alarm costs.**

| Situation                                  | What happens                                                                                                          |
|--------------------------------------------|-----------------------------------------------------------------------------------------------------------------------|
| No role change for months                  | Nothing shown, nothing refused. A channel admin's deletion takes the retention on members' devices                    |
| The only admin on holiday for weeks        | Chat, members and display as ever. They approve and change roles when back, without re-signing anything               |
| The only admin deletes their quiet channel | Hidden everywhere at once; history stays on members' devices for the retention. A workspace admin's purge still works |
| A member sends a made-up head              | As today: the line stays until a workspace admin looks, and this device's purge takes the retention. No refused approval |
| A server shows a real fork of role entries | Proven alarm: the line, and approvals refused until a workspace admin looks. Refusing requests is open to it anyway  |
| A signer signs two entries for one version | The same. The person who can do this holds a signing key, and it shows                                                |
| A device offline for weeks comes back      | It reads the hidden messages, sees newer versions and reads the log. No alarm unless the log leaves them out          |
| The server drops one message by accident   | The signer's next text message carries the head, as today, and the log has the entry                                  |
| A demoted admin signs on their old head    | Valid against the state before the demotion, so a proven alarm, approvals refused until a workspace admin looks. Can't be told from a real fork; the alarm names both signers' user IDs, so the reviewer sees who caused it |
| The server is restored from a backup       | Role entries after the backup are gone from the log, while devices took them: proven alarms in every channel with a role change since. A workspace admin reviews each (docs/operations.md, "Backup and restore") |

**What stays undetectable.**

- **Holding back everything.** A server that drops the entries and every message of those who know looks like an
  outage or a silent colleague. There is nothing to compare, and no window helps: a member never told of anything
  can't tell. Only talking to each other outside the channel shows it.
- **Lying about time.** The server sets IDs and `created_at`, so nothing here starts from them, and the purge's end
  can only be pushed towards refusing. It can still date a commit as it likes, which is why no commit decision uses
  a limit.
- **Use inside the window.** A demoted admin with that server can purge for up to 30 days after the last signature
  by somebody else. The limit ends this; it doesn't prevent it.
- **Other signers on the same old log.** A second admin's real role change counts as "somebody else" (tried,
  below). Somebody the demoted admin appointed, directly or through people they appointed, doesn't, as this device
  recorded the appointments; but a colluding account another admin appointed, or one whose role somebody else set
  again later, does, and keeps the limit open while it signs. It shows in the member list and leaves entries a
  later head exposes.
- **A demotion by a workspace admin who isn't in the group.** They can't send the message. The first member who
  accepts the entry doesn't send it on, so the gap of today stays for this case until a member writes.
- **`owner_approval` outside strict channels:** merges stay as they are. Noticing is all there is.

**Older clients.** No signed document changes, and the server changes nothing. An older client keeps the hidden
message as unknown (`#[serde(other)]`, hidden, as for §13.1), sends none, and purges as it does today, so a mixed
channel doesn't split: every part of this is one device's own decision, and none of it touches what is merged.
Older signers' entries reach the others through the log and heads as before.

**The owner's decisions.**

| No. | Question                                | Decided (owner, 2026-11-05)                                                                                                                                          | Not chosen                                                                                                                                                                                                                          |
|-----|-----------------------------------------|----------------------------------------------------------------------------------------------------------------------------------------------------------------------|-------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| D1  | A time limit on a channel admin's purge | Yes, without checkpoints. On anchored channels too, nearly every deletion by a channel admin then takes the retention: a narrowing of #1135 that only speed pays for | Add automatic checkpoints by other admins' apps: keeps the speed where two admins are active, at the traffic above and with the third-admin gap. Or no limit: keep the speed, accept the risk until strict channels and #1171       |
| D2  | How the entry reaches members           | The signed entry in a hidden message, foundings excepted: it applies, and its alarm is proof                                                                         | Only the head in a hidden message: smaller, but the alarm stays a claim and D3 can't rest on it. Or nothing: a quiet channel stays blind                                                                                            |
| D3  | What a proven alarm does                | Today's line for everybody in the members section, and approvals refused until a workspace admin's list ends it                                                      | No refusal, only the line: a former owner who was deceived goes on approving. Admins only: a member's device has the same evidence, and they can ask. Or a notification: louder than a rare thing most people can't act on deserves |
| D4  | Commits: a limit?                       | No limit, strict channels answer them. #876 closes once parts 1 to 3 are built                                                                                       | "Stale means nobody may" on the merge rule: it splits from older clients and is judged at a time the server chooses, for very little                                                                                                |

**How it is built.**

- **The message.** `MessageContent::ChannelRolesEntry` carries the entry's version, payload and signature, hidden
  like any control message. Right after a successful append, before reading the log again, the signer's app takes
  the entry it signed as if from a message (so it waits in `unconfirmed` there too) and queues the message in the
  outbox, only from inside the group. What the log shows afterwards, or a failed read, stops neither: a log that
  leaves the entry out raises the proven alarm on the signer's own device as well. It sends none for a founding, meaning any
  entry its device appended while it had accepted nothing signed: the creator's founding and a founding at first
  sight alike, since both are what a server can get signed twice.
- **Receiving** (`ChannelRoleState::take_message_entry`) needs no network: it checks against the stored roster
  and pins, with the message's server time as the entry's. It works on a copy, so an entry that fails changes
  nothing, not even the cursor, and the real entry of that version still applies from the log. A device that
  accepted nothing yet ignores every entry for version 1 (a founding) and takes a later one as a newer head.
  Versions below the cursor are ignored. An accepted entry, and a newer head, queue the channel for the log read
  the upkeep already makes for heads (`check_channel_roles_heads`).
- **Which second entry is valid.** The device keeps the state before its last accepted entry (`before_head`,
  without anything nested), and checks the other entry against it exactly as from the log. Not for a founding:
  a fork whose earlier state accepted nothing is ignored, as a fork of foundings stays the alarm from heads.
- **The log comparison.** Entries taken from messages wait in `unconfirmed` (at most 64, the oldest dropped
  unchecked). The next read starts before the oldest of them (`log_read_from`); the log showing another entry
  at that version, or none in a read to its end, is the proven alarm (`is_alarm_proven` next to `maybe_alarm`).
  A workspace admin's reviewed list clears both. A read that can't get the log (refused, not a member) changes
  nothing.
- **Who signed lately.** `recent_signers` keeps, per signer, the latest start of an accepted entry: its
  `signed_at_ms`, capped at this device's clock when it accepted it (at most 16 signers, the most recent). A
  workspace admin's ordinary entry isn't recorded, only their reviewed list or founding (issue #1264, option B,
  §4.6.1): their device may sit outside the group, shown an old log.
  `verify_signed_deletion` refuses a channel admin's deletion with `NoRecentOtherSigner` unless somebody else,
  whose role doesn't go back to the deleter through the recorded appointments, has a start at or after the end minus `channel_roles_max_age`; the end is the latest of the device's clock,
  the deletion's `signed_at_ms` and the newest server time it saw (`Client::newest_server_ms`). A state from
  before this has no record and takes the retention.
- **The refusal.** `approve_admin_join` reads the log, then refuses with `JoinRequestRefusal::RolesDisputed`
  while a proven alarm stands. The web and desktop app show such a request with a note and Decline only
  (`join-request-roles-disputed`), and word a refusal at the button (`error-channel-roles-disputed`). The mobile
  apps get the standing as "owner role not signed" and the refusal as "not approvable", which also means
  Decline only, until they learn the case.

Tests (`channel_roles.rs` `entries_in_messages`, `signed_deletion.rs` `time_limit`, the suite's
`a_withheld_demotion_reaches_the_former_owner_and_refuses_approvals`) cover this table, with an injected clock
and no sleeping:

| Decision             | Stale snapshot                     | Withheld demotion                                              | Offline admin                        | Clock skew                                                              | Older client                            |
|----------------------|------------------------------------|----------------------------------------------------------------|--------------------------------------|-------------------------------------------------------------------------|-----------------------------------------|
| Purge at once        | Takes the retention past the limit | Own signature, a stale other's: retention; within: purges      | Other admin away: retention          | Each of the three times ahead refuses; a signer's future date is capped | Old state, no record: retention         |
| Approval             | Unaffected by age                  | Proven alarm refuses; a claimed head doesn't                   | Back after weeks: approves unchanged | Not read                                                                | Hidden message from a newer one ignored |
| Merging the addition | Unaffected by age (pins D4)        | Unchanged; an entry from the message applies first             | Unaffected                           | Not read                                                                | New and old merge alike                 |
| Next role entry      | Unaffected by age                  | Fork of two signed entries: proven alarm, first one stays      | Back after weeks: signs unchanged    | Not read                                                                | Older signer through the log            |
| Founding             | Unaffected by age                  | Sends no message; one in a message is skipped, no proven alarm | Unaffected                           | Not read                                                                | Nothing new                             |
| Display              | Nothing shown by age               | The line as today, for either alarm; a list ends it            | Unaffected                           | Not read                                                                | Nothing new shown                       |

**Tried.** In a throwaway test against `ChannelRoleState`, not kept in the tree: with Bob's demotion of Alice shown
only to Bob's device, Carol's device accepts Alice's own entry with the unchanged snapshot, and then a third admin's,
with version up by one and assignments, appointments and anchor unchanged, and Alice still an admin there. It also
accepts Alice promoting Dave, then Dave's entry. Bob's device, given Carol's older head, doesn't change.

### 4.6.5 Anchoring a channel's founder, space and name (issue #1171)

**Status: decided; implemented for channels.** The owner decided D1 to D10 (table at the end) on #1171, and a
crypto review changed the design (end of this section). `teamcraft-crypto`'s `channel_anchor` and `mls` hold the
encoding, the hashes, the signatures, the verdicts, the pin and floor record, anchored founding and the move and
rename commits (#1725, first part). `teamcraft-core` founds channels anchored, checks the anchor against the pin and
floor on every join path, signs moves and renames, binds a deletion to the name (#1740), and takes only the
anchored founding in the role log, with `may_anchor` for it (#1748; "Implementation notes" below), and founds
meeting chats anchored and checks them against the server's meeting and organizer (D10, #1747), and signs space
deletions, which purge a channel only where its anchor places it in the space (D7, #1727). The apps show the anchor
and check names on desktop and web (#1749) and on Android and iOS (#1842). Still open: re-founding with its chain in
the account data:
`AnchorFloor` keeps no re-founding chain yet, so a re-founding is refused as another founding until #1728. The parts
split off before: #1728 (anchoring older channels and re-founding), #1729 (strict
from creation) and #1726 (the meeting invitee list).

**The gap.** Facts that decisions rest on are the server's word, or trust on first use:

- **The founder.** A channel's founding role entry (§4.6.1) is trust on first use: a member and the server can make
  one up for any device at cursor 0. So a snapshot that goes back to a founder never anchors, and a channel admin's
  deletion on a channel a member created takes the retention (§4.6, "A signed deletion purges at once").
- **The space.** `maybe_space_id` is the server's, so a space's deletion is never signed and its channels stay
  claims, on the deleter's device too (#1162).
- **The name.** A signed deletion binds the channel's ID, not the name the admin saw: a server shows channel X as
  "old-test", and one click purges X on every member's device (§4.6, residual risks).
- **Meetings.** The invitee list was unsigned: a host's Join took the server's attendees as the list and added them
  (`meetings_view.rs`, `groups/meeting_chat.rs`), so a hostile server got an uninvited user past "only invited" (closed by #1726,
  "Meetings (D10)" below). And the check
  that a meeting chat's first leaf is the organizer's device (§4.6, "Whose group") is met by an invitee who places
  the organizer's published key package at leaf 0 and signs the group information himself. Everybody in such a
  group is invited, so that is availability, not disclosure.

**The design.** The founder's device signs a **channel anchor** and founds the MLS group with it in the group
context of epoch 0. Every member of an epoch holds the same group context, since it goes into the key schedule
(§4.6.2, "The switch and the roles live in the group context"): a device can't be in the group and see another
anchor, and the server can't show two. Nothing goes into a log the server could withhold. Moves and renames
change the anchor's properties with a signed group context extensions commit.

One rule runs through all of it: **the anchor only grants.** Every decision it enables (a purge at once, a founding
that isn't trust on first use, a space deletion) needs a verified anchor; without one, or with a property that
doesn't verify, a device judges exactly as it does today. So stripping, damaging or replacing the anchor can cost
availability and speed, never more than today's guarantees.

#### What is signed

The anchor is a private-use group context extension (RFC 9420 §17.3) of type **`0xF7C1`** (`channel_anchor`).
TeamCraft's private-use extension types are `0xF7C0` for §4.6.2's strict roles and `0xF7C1` for the anchor; a new
one takes the next number (`0xF7C2` is §4.15's calendar protections, `0xF7C4` its access list of a shared
calendar, `0xF7C3` §4.6.2's record of a strict
"off"). Its content is TLS-encoded (RFC 9420 §2.1 presentation language, `<V>` a variable-length
vector with a varint length) and at most `max_anchor_bytes` (client, 4 KiB):

```
struct {
  uint8  format;                     // 1
  ChannelAnchorFounding founding;
  ChannelProperties founding_properties;   // version 1, byte for byte for ever
  opaque founding_entry<V>;          // SignedLogEntry over founding ‖ founding_properties (below)
  optional<SignedPropertiesChange> last_change;   // none at version 1 (below, "Moves and renames")
} ChannelAnchor;

struct {
  uint64 conversation_id;            // equals the MLS group ID (big-endian conversation ID)
  AnchorKind kind;                   // channel(1) | meeting_chat(2) { uint64 meeting_id; }
  AnchorOrigin origin;               // founded(1) { uint64 founder_user_id; opaque founder_identity_key[32]; }
                                     // reviewed(2) { uint64 reviewer_user_id; opaque reviewer_identity_key[32];
                                     //               uint64 roster_version; uint64 signed_for_epoch;
                                     //               opaque role_log_head[32]; }
                                     // refounded(3) { uint64 signer_user_id; opaque signer_identity_key[32];
                                     //                uint64 roster_version; opaque replaces_founding[32];
                                     //                uint64 replaces_last_epoch; }
  uint64 device_list_version;        // the signer's signed device list that names the signing device
  uint64 signed_at_ms;               // the signer's clock; shown, never decided on
} ChannelAnchorFounding;

struct {
  uint64 version;                    // 1 at the founding, one up per change
  optional<uint64> space_id;         // none: a channel outside any space
  opaque name_hash[32];
  NameSetter name_set_by;            // who signed the current name (below, "A rename")
  opaque prev_hash[32];              // zero at version 1; the properties hash of the previous ChannelProperties
} ChannelProperties;

struct {
  NameAuthority authority;           // founder(1) | channel_admin(2) | workspace(3) | member(4)
  uint64 user_id;
} NameSetter;
```

- **The hashes** are SHA-256 over a label and the TLS encoding, every variable-length field with its length
  prefix, so no two inputs share an encoding:

  | Hash                | Input                                                                                                    |
  |---------------------|----------------------------------------------------------------------------------------------------------|
  | The name hash       | `labeled("TeamCraft-v1 channel name", name<V>)`                                                          |
  | The properties hash | `labeled("TeamCraft-v1 channel properties", ChannelProperties)`, the value `prev_hash` holds             |
  | The founding hash   | `labeled("TeamCraft-v1 channel anchor pin", ChannelAnchorFounding ‖ founding_properties)` (version 1)    |

  The founding hash leaves out the signature and the certificate, so a re-encoded or re-signed founding of the
  same content has the same pin; signatures are verified with `verify_strict` (`ed25519-dalek`) everywhere, so a
  malleated signature can't pass either.

- **The signatures** are the workspace log signatures every log entry uses (`sign_log_entry`): an Ed25519 signature
  by a device key over `labeled("TeamCraft-v1 workspace log", TLS { log, version, payload<V> })`, stored as
  `SignedLogEntry { device certificate, signature }`. The log kind separates them from every other entry: a founding
  can't pass for a role entry, a deletion or a properties change, and the other way round. The device certificate
  binds the device key to the user's identity key (§3), and must verify under the key the founding names.

  | Entry              | Log kind (new)          | Version           | Payload                                                 |
  |--------------------|-------------------------|-------------------|---------------------------------------------------------|
  | The founding       | `ChannelAnchor` (6)     | `format` (1)      | `ChannelAnchorFounding ‖ ChannelProperties` (version 1) |
  | A move or rename   | `ChannelProperties` (7) | the new `version` | `ChannelPropertiesChange` (below)                       |
  | A space's deletion | `SpaceDeletion` (9)     | `signed_at_ms`    | `SpaceDeletionDocument` (below)                         |

  The current properties are the last change's, or `founding_properties` while there is none. The founding entry
  covers `founding_properties`, which stay in the anchor, and the last change carries its own signed document. So
  **the extension verifies on its own**: a device that only ever saw the current epoch (a newcomer's welcome, an
  add-back) checks the founding and the last change without the history of commits.
- **The name hash** is over the UTF-8 bytes of the name exactly as the client sent them in the create or rename
  request; nothing normalizes on the verifying side. Before sending, the client brings the name to NFC and refuses
  bidi controls, other control characters and invisible characters (zero-width, default-ignorable code points) at
  the field, so two names that look alike are rarely two hashes. A modified founder app could sign a name that
  breaks these rules, so **receiving apps check them too**: a name counts for a deletion only if the device holds a
  name (the server's listing) that hashes to the anchor's name hash and keeps the rules; a name that breaks them, or
  that no listed name matches, is stale for deletions and takes the retention. A server that normalizes or
  truncates makes the name stale the same way, which only costs the retention. The server knows names anyway: the hash isn't for secrecy, it
  keeps the context small. Encrypting names later needs a keyed hash (a key of the group) instead: an unkeyed hash
  of a short name is found by trying names.
- **Not in it:** members, roles (that is §4.6.2's extension, kept apart so a channel can be anchored without being
  strict), the topic and the visibility (§4.7: a signed history record is a later step).
- **A newer `format`** a device can't parse grants nothing, and doesn't fall back to founding at first sight either:
  the app says it has to update. An unknown `kind` or `origin` is the same.

#### Founding

The creating device asked the server for the space and the name itself (`create_channel_from`), so it signs what it
asked for, never the server's answer. It signs the founding and the founding role entry (§4.6.1) together, then
creates the group with the anchor (`MlsGroup::builder().with_group_context_extensions`), listing `0xF7C1` in
`required_capabilities` and announcing it in its own leaf. A meeting chat's anchor has kind `meeting_chat` and the
organizer as founder (D10).

**Verifying an anchor.** A device verifies the extension whenever it accepts a group context that carries one: at a
welcome (also an add-back), at an external commit from a `GroupInfo` (§4.6, "a further device joins on its own":
the anchor is in the signed `GroupInfo`'s context, and the joiner checks it before it commits), at a commit that
changes it, and when it creates the group. It checks, in this order:

1. The encoding parses completely, within `max_anchor_bytes`, with a known `format`, `kind` and `origin`.
2. `conversation_id` is the conversation this group belongs to, and the MLS group ID is derived from it; for a
   meeting chat, `meeting_id` is the meeting the server named.
3. The founding entry: the certificate verifies under the founding's identity key, the signature under the
   certificate's device key, over the log kind `ChannelAnchor`. The key is judged as a role entry's (§4.6.1,
   "Whose key a role names"): a pin of this device that names another key for that user refuses it; an unpinned key
   is trust on first use (§3) and attestation (§3.1) closes it. The certificate's device must be on that user's
   signed device list at `device_list_version` (§3); a device the list doesn't name (yet) grants nothing until the
   list is fetched again. Revocation is judged as of the anchoring (below, "Judged as of the anchoring").
4. For `reviewed` and `refounded`: the signer is a workspace owner or admin at `roster_version`, which this device
   can verify. Within the anchoring window (below) that roster must be **fresh**, the same rule as a move (D4): the
   newest roster the device holds is fresh, and no roster it holds newer than `roster_version` demotes or removes
   the signer. For `reviewed`, the commit that adds the anchor is at most 32 epochs after `signed_for_epoch` (§4.6,
   "Freshness"); a device welcomed later checks that `signed_for_epoch` isn't past the epoch it is welcomed into.
   A roster it can't verify grants nothing yet and is fetched again. For `refounded`, see "Re-founding" below.
5. The properties: at version 1, `prev_hash` is zero, `name_set_by` names the founder (`founder`, or `workspace`
   for the reviewer or re-founder), and the founding entry covered them. Above 1, `last_change` is a signed
   `ChannelPropertiesChange` for this conversation and this founding hash whose new values and version are these,
   signed by a device on its user's newest signed device list, and whose signer may (D4, D5, below) as far as this
   device can tell from the current context, tree and roster, judged as of the change (its own 32-epoch window,
   "Implementation notes" below). A signer it can't confirm (a member who has since left, a guest, a revoked
   device, a roster it can't read) makes that property **stale for this device**, not the anchor invalid.
6. The pin and the floor (below): when the device **enters** a group state (a welcome, an add-back, an external
   commit, a re-founding), the context is at or above what this device and its user's other devices have seen of
   this conversation. At a commit inside a group state it already holds, only the founding pin is checked and the
   floor only advances.

**Judged as of the anchoring.** A revocation or a demotion that comes after the anchoring doesn't unanchor the
channel: the signer had to be valid when it signed, not for ever. The anchoring epoch is 0 for `founded` and
`refounded` and `signed_for_epoch` for `reviewed`; the anchoring window is that epoch and the 32 after it. A device
that verifies the anchor within the window (the members present then, newcomers welcomed then) judges checks 3
and 4 on the newest device list and roster it holds: a newer list that revokes the signing device, or a newer roster
that demotes the signer, refuses the anchor. A device that verifies it later (a newcomer welcomed into epoch 40)
judges only the versions the anchor names: the device on `device_list_version`, the signer an admin at
`roster_version`; later versions don't count against it, because the members of the window checked them fresh and
the MLS chain carries their verdict. A device that was compromised before it signed is the one case this doesn't
cover once the window is over: a workspace admin re-founds the channel (below), which also takes back the founder's
authority there. Rejected: rechecking revocations at every welcome, which made the anchors of a founder who later
lost a phone, or an admin who later left the role, decay into unanchored channels for every newcomer.

**The pin and the floor.** Per conversation, a device records the first founding hash it accepts and, from then on,
the highest properties version it accepted with its properties hash and the highest epoch in which it saw the
anchor. Every later context of the conversation must carry the pinned founding; one without an anchor or with
another founding is refused. **On entering** a group state, a context is also refused if it has a lower properties
version, the same version with another hash, or an epoch below the floor; a refused context reads as "Stripping and
replacing" below says. **Inside** a group state the device already holds, the MLS chain guarantees continuity and a
move or rename is checked one version up from the context it replaces (below): there the floor isn't checked, only
raised. The floor is merged across the user's devices, so checking it there would make a lagging device refuse a
legitimate move below a sibling's floor and fall out of a healthy group. The record lives in the account data
(§6.4), next to the group epoch floor, so a new device, a reinstall and a recovery start from what the user's
devices saw, not from trust on first use. It also keeps the **re-founding chain**: each verified re-founding with
the founding hash it replaced and the one it set. Merging keeps the higher version and epoch; when one copy's
founding is reached from the other's through verified re-foundings in that chain, the later founding wins with its
own floor, and the other copy's floor is dropped. Two copies with foundings no chain connects, or the same version
under two hashes, are a fork the user's devices saw both sides of: the device keeps the record it holds, grants
nothing from the anchor in that conversation (deletions take the retention) and shows a workspace admin the channel
as forked in the look at the roles, until a re-founding or a higher version on its side settles it.

A founding that fails checks 1 to 4 means the device treats the group as not anchored, as a channel from before
this, and shows a workspace admin "The channel's founding doesn't verify" in the look at the roles (§4.6.1); it
doesn't leave the group for it. Members are asked nothing (#1276).

**What the founding decides.** In an anchored channel:

- **Only the anchor's founding counts.** A first role entry is the founding only if its signer is the anchor's
  founder, under the anchor's identity key, naming themselves admin; any other first entry is junk. Nobody founds at
  first sight (§4.6.1): a device at cursor 0 that is shown an empty log signs nothing. That closes "any device at
  cursor 0" (§4.6.1, "Founding at first sight") for these channels. A `reviewed` anchor names no founder: its role log
  head is the reviewed list (below), which counts as a workspace admin's list.
- **A snapshot that goes back to the anchored founding is anchored** (`may_anchor`), as a workspace admin's own
  founding is. So a channel admin of a channel a member created purges at once, under §4.6's conditions, §4.6.3's
  time limit included (D8).

The anchor proves who founded *this group*, and that space and name were set before anybody else was in it. It
doesn't prove that this group is the one the server's directory means: a member can found another group under the
same ID (§4.6.2, finding 4). Members of the real group never move; a newcomer welcomed into the other one is in a
fork, which shows as falling out, as today. The fork's anchor doesn't have to name the forger: he can copy the
real founding byte for byte, with any properties version he once saw, and the copy verifies. That is a
**rollback**: channel X was moved from space S to T by a signed change; the forger serves a fork that still says S,
and a signed deletion of S would purge X on a device welcomed into it. The floor refuses that on every device whose
user saw the move; a user who never saw X before is welcomed into the forger's group, whose content is all
the forger's to show anyway, and falls out of it later. The forger can't sign anything as the founder.

#### Moves and renames

A move or rename is one group context extensions proposal that replaces only the anchor's `last_change`. Any member
commits it, like a role commit in §4.6.2 ("Role changes while strict"), with the signed change also in the commit's
authenticated data (after the four bytes `TCAP`), so a device judges it before it merges anything:

```
struct {
  uint64 conversation_id;
  opaque founding_hash[32];          // the anchor's founding hash: a change counts under one founding only
  uint64 signed_for_epoch;           // accepted up to 32 epochs later (§4.6, "Freshness")
  ChannelProperties properties;      // the new version, prev_hash = properties hash of the replaced properties
  uint64 roster_version;             // for a workspace signer: the roster that made them one; 0 otherwise
} ChannelPropertiesChange;

struct {
  ChannelPropertiesChange change;
  opaque entry<V>;                   // SignedLogEntry over change, log kind ChannelProperties, version = properties.version
} SignedPropertiesChange;
```

Every member checks that `format`, `founding`, `founding_properties` and `founding_entry` stay byte for byte,
`founding_hash` is the anchor's, the version is one up, `prev_hash` is the properties hash of the properties it
replaces, the extension's `last_change` is exactly the signed change in the authenticated data, `name_set_by` names the signer with the class the verdict gives them if the name changed and stays
byte for byte if it didn't, the proposal changes no other extension (§4.6.2's strict roles and
`required_capabilities` stay byte for byte; a role commit likewise keeps the anchor), the commit carries nothing
else, and the signer may:

- **A rename** (D5): any member with a leaf, as anybody in the group may add people (§4.6); in a strict channel only
  its admins; workspace owners and admins of a fresh roster, also from outside the group. A workspace signer's
  class is `workspace` even when they are also a member; `founder` is set only by the founding (a founder's later
  rename is a member's or a workspace signer's, or in a strict channel its admin's). A strict channel's admin of the
  context signs as `channel_admin` even when also a workspace signer: the context decides that alike on every
  member, the roster doesn't (#1924). A member's rename counts
  for what the channel is called, and is shown with their name. It doesn't count for a purge: a name lets a
  deletion purge at once only when `name_set_by` is the founder, a strict channel's admin or a workspace signer.
  A name a member set (`member`) is **stale for deletions**, which take the retention; otherwise a member and the
  server could rename an important channel to "old-test" and have an admin purge it. The deletion's confirmation
  names who last renamed the channel.
- **A move** (D4): workspace owners and admins of a fresh roster, and a strict channel's admins. Not any member:
  the space is what lets a space's deletion purge (below), and a member with the server could set up a purge.
- **Anybody else** (a space admin, a custom scheme, a role log admin of a channel that isn't strict, an older
  client) changes the server only. The anchor keeps the old value, and the channel is **stale** in that property:
  server and anchor differ. Stale refuses nothing else; a deletion that relies on that property takes the retention.

The verdict reads only the context, the tree, the roster and the signed change, as in §4.6.2: role log entries
aren't alike on every device, and a commit some members refuse splits the group (§4.6.2, finding 1). Rejected:
letting any member move (D4's alternative) and limiting renames like moves (D5's alternative), which leaves more
names stale and makes more deletions take the retention without stopping a swap. Apps sign at the action and ask
nobody (#1276).

#### Stripping and replacing

| Attack                                                                      | Why it fails                                                                                                                                                                                                |
|-----------------------------------------------------------------------------|-------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| The server drops the extension from what it serves                          | It can't: the context is in the key schedule and in every `GroupInfo` and welcome, which the adder signs. A context without it is another group                                                             |
| A member commits a proposal that removes or changes the founding            | Every honest member refuses it (founding byte for byte). A non-strict channel then falls out and asks to be added back; strict stops at the epoch (§4.6.2, "A commit that is refused")                      |
| An add-back or welcome into a group without the anchor, or with another one | The pin refuses it: the device stays out and shows the channel as unreachable, rather than take a re-founded group. A device that never pinned the channel gets today's guarantees (the anchor only grants) |
| A copy of the real founding with old properties, in a fork                  | The floor refuses a lower version or an older epoch, on every device of a user who saw more, new ones included (§6.4)                                                                                       |
| An external commit from an old `GroupInfo`                                  | The joiner checks the anchor in the signed `GroupInfo` against the pin and floor of its user's account data                                                                                                 |
| A member commits properties nobody authorized                               | Honest members refuse the commit; a device brought back into it by that member's welcome sees a `last_change` it can't confirm, and the property is stale for it                                            |
| The server replays an old properties change                                 | `version` must be one up, `prev_hash` and `founding_hash` must match; `signed_for_epoch` limits it to 32 epochs                                                                                             |
| The server serves an old welcome or `GroupInfo`                             | The device is at an old epoch and can't read the current one: availability. A deletion names an epoch, and a device behind it takes the retention                                                           |
| A held-back re-founding, replayed against a group that is still healthy     | Refused where a floor epoch is above `replaces_last_epoch`; the device stays in the group it holds                                                                                                          |
| A founding from another conversation or meeting                             | `conversation_id` and the group ID, and `meeting_id`, must match; the log kind keeps it from passing for another entry                                                                                      |
| The creating device is told a low `minimum_client_version`                  | The channel is founded unanchored, as today: availability of the new guarantees, nothing below today (D2)                                                                                                   |
| A member founds another group under the channel's ID                        | A fork under his own anchor; members of the real group never read it (§4.6.2, finding 4); a newcomer welcomed into it falls out later                                                                       |

**Re-founding.** A group can be truly lost: every device with its state is gone, or the pins of the users who are
left disagree after a fork. Then a workspace owner or admin of a fresh roster founds the group again with origin
`refounded`, naming in `replaces_founding` the founding hash it replaces (the one the look at the roles shows) and
in `replaces_last_epoch` the last epoch of the old group it replaces (the floor epoch its own user's devices hold).
A device whose pin is that hash and whose floor epoch for the conversation is at most `replaces_last_epoch` accepts
it once check 4 holds: it records the re-founding in its chain (above), moves its pin to the new founding hash and
its floor to the new anchor's version 1 and the new group's epoch, and shows "This channel was founded again by"
the signer. A device whose floor epoch is above `replaces_last_epoch` saw the old group go on after the signer's
view of it: it refuses the re-founding, so a re-founding the server held back can't be replayed against a group
that is still healthy. A device pinned to another founding refuses it as any other founding. A re-founding grants what a `reviewed` anchor
grants: its role log head is the signer's list. Its signer is a workspace signer like any other, and members see
who did it.

#### Who can be in an anchored group

openmls refuses a leaf that doesn't announce every type in `required_capabilities`: in an `Add`
(`InsufficientCapabilities`, valn0502), a welcome (`UnsupportedExtensions`, valn1415) and an update (valn0602), as
openmls 0.9.2's source shows. The implementation (#1725) confirms it in tests before relying on it, for each path:
an `Add` by value and by reference, a welcome, an `Update`, the leaf of an `UpdatePath`, the leaf of an external
commit, and a group context extensions proposal that adds the requirement while some leaf lacks it. So an
app from before this can't join an anchored channel or open its welcome, and the adder is told that person has to
update, before anything is sent. The rollout (D2):

1. Release N: every app announces `0xF7C1` in its key packages and leaves, with the code that verifies it. A device
   replaces its stock of key packages when it updates. Nothing is anchored yet.
2. A device founds anchored once the server's `minimum_client_version` (updates.md §4.4) is at least N. That is the
   server's word and moves only availability. A device keeps the highest `minimum_client_version` it has seen
   (monotonic, in its local store), so a server can't turn anchoring off again for it by reporting a lower one.
   Rejected: anchoring at once with N, which keeps people who haven't updated out of new channels, and a workspace
   policy switch, which is one more setting for the same effect.

Every group context extensions proposal TeamCraft builds keeps the extensions it doesn't change byte for byte,
those it doesn't know included: #1197's strict roles commits too, so neither extension removes the other.

DMs, group DMs and the notes get no anchor: they have no founder authority and no space, and no signature deletes
them. Rejected for D1: the founding only as a signed entry in the role log, which costs no compatibility but stays
withholdable and forkable like today's, and a group ID derived from the anchor, which has the same cost as the
extension and can't carry properties that change.

#### Channels from before this (D6, #1728)

Nothing signed says who created them, and that can't be proven afterwards. They stay as today (founding at first
sight, space and name the server's word, a channel admin's deletion takes the retention unless workspace-anchored)
until a workspace owner or admin **anchors** one:

- The look at the roles (§4.6.1, "Check roles") gains two rows, the space and the name as the server lists them.
  "Confirm exactly these roles" on a channel whose every leaf announces the type also signs an anchor with origin
  `reviewed` (the reviewer, the roster version, the epoch the reviewer saw, the hash of the reviewed role entry) and
  those properties, committed
  as a group context extensions proposal that adds the extension and its `required_capabilities` entry, with the
  reviewed list in the same authenticated data. Members check it as a founding, plus that the reviewed role entry
  is the one in the authenticated data.
- Today's clients refuse any such proposal (`UnsupportedProposal`), so every leaf must be on N. The look says how
  many devices are on an older app and offers to remove a stale one; the "ready" and leaf refresh steps are §4.6.2's
  (steps 2 and 3), built once for both.
- Adding an anchor to a group that has none is the only allowed change of that kind; once there, it is never removed.
- Nobody else is asked or shown a mark (#1276). A workspace admin's look says "Space and name are the server's word
  here" on a channel that isn't anchored, and which value differs on a stale one.

Rejected: never anchoring them, and letting the listed admin's app anchor at first sight, which is the server's word
and couldn't count for a purge.

#### What it makes possible

- **A channel admin's deletion purges at once** on an anchored channel, founded or reviewed, within §4.6.3's time
  limit (D8), and without it on a strict channel whose context names them. A channel where only the founder ever
  signed meets the limit only after a co-admin's or a workspace admin's entry; strict closes that. Rejected for D8:
  starting the time limit at the anchored founding, which proves the founding, not the role today, and would accept
  a withheld demotion for 30 days.
- **Signed space deletions** (D7, #1727). A workspace owner or admin signs a `SpaceDeletionDocument`:

  ```
  struct {
    uint64 space_id;
    uint64 roster_version;
    SpaceDeletionChannel channels<V>;  // every channel the deleter was shown in the space
    uint64 signed_at_ms;
  } SpaceDeletionDocument;

  struct {
    uint64 conversation_id;
    uint64 epoch;                      // the group epoch the server reported
    opaque name_hash[32];              // the name the deleter was shown
  } SpaceDeletionChannel;
  ```

  A member's device purges a channel at once only if all of §4.6's signed deletion holds for it (the signer, the
  device list, no alarm, the age limits, the server no longer lists it, its group not past that epoch), the channel
  is on the signed list, its anchor's space is that space and not stale, and the name hash matches and isn't stale
  for deletions (below). Every
  other channel is a claim, kept for the retention; a direct message is never purged this way, as it has no anchor.
  The deleter's own device does the same (#1162). A space admin's deletion stays a claim: space roles aren't signed,
  and signing them (D7's alternative) is much larger. After the crypto review (#1717) a channel also takes the
  retention when its name was last set by a member (`name_set_by`), when the deletion names no name hash for it
  (a mismatch), when its anchor is below the device's floor, or when its pin marks a fork.
  - *Built* (#1727). The document is JSON like a channel's deletion (`teamcraft_proto::SpaceDeletionDocument`),
    signed with the workspace log signature under the log kind `SpaceDeletion` (9), its version the signing time;
    so it can't pass for a channel's deletion, a role entry or a properties change, nor the other way round.
    Each channel carries an optional `name_hash`; a missing one is a mismatch on an anchored channel. Before the
    confirmation, the deleter's device asks `GET /spaces/{id}/deletion` for the channels the deleter may see with
    their names and current epochs (the server's word), and lists them with who set each name, as the channel's
    verified anchor on this device says (the founder, an admin, or a member, whose name "keeps the history for a
    while"); the desktop, web, Android and iOS confirmations show that list (#1875), and "Delete" waits for it on
    the phones. It signs exactly those channels, with the name shown and the server's epoch, leaving out a channel whose epoch is more than `MAX_CHANGE_AGE_EPOCHS` from its
    own group's, and only if the user is an owner or admin of its verified roster, naming that roster's version.
    `DELETE /spaces/{id}` takes it as an optional body: under the locks of the channels' epochs (taken before the
    conversations, in a commit's order) every listed channel that is in the space must be at the epoch named, or
    `409 epoch_conflict`; the device lists again and signs the channels shown before for their new epochs (up to
    three tries), never a channel or name the server added since. The server keeps the bytes once per space
    (`space_deletion_signatures`, with `space_deletion_channels` naming its channels), hands them out on each
    channel's `conversation_delete` (`signed_space_deletion`) and a sync's `signed_space_deletions`, and drops
    them with the channels' tombstones. A device judges a channel against it (`verify_signed_space_deletion`):
    named once in the document, known as a channel, its group not past the epoch named, the signature at most
    `signed_deletion_max_age` old, no alarm, its verified anchor's space the document's and confirmed with the
    floor granting and the held properties not below the floor, the name counting as for a channel's deletion,
    a roster at least the version named, and the signer an owner or admin of that roster, fresh, on a device its
    signed list names. A channel admin's authority doesn't reach a space's deletion, so the channel's role log isn't
    read or kept for it: a fork alarm of its roles still refuses, a member's newer head merely noted doesn't. The
    device signs only a list it prepared for a confirmation, at most an hour before the request (#1875): a
    deletion without one (an older UI, a list that failed or went stale) is sent unsigned, and its channels take
    the retention everywhere, rather than signing names nobody was shown. The core ships with the UI that shows
    the list, so no app version signs blind.
- **The name at a deletion** (D3, #1725). `ChannelDeletionDocument` gains `optional<opaque name_hash[32]>`,
  the hash of the name the deleter was shown, as each entry of a space's deletion has. A member purges at once only
  if it equals its anchor's name hash and that name isn't stale, for deletions neither (a member set it, "A
  rename"); otherwise the retention. On an anchored channel a deletion without the field counts as a mismatch: an
  older deleter's deletion takes the retention there. A deleter in the group is shown the name its anchor holds and
  who last renamed it; one outside sees the server's, and a swapped name fails on the members' side. Older clients
  ignore the field and judge as before until they update. Rejected: not binding the name (the residual of
  §4.6 stays) and the name in plain text (larger, and in the way of encrypted names).
- **#1197, D3** ("only workspace signers turn strict on, until #1171"). The anchored founder is a fact every member
  shares, so a channel can be **strict from its first epoch**, with its founder as admin in §4.6.2's extension, if
  the founder chooses it at creation (D9, #1729). Turning strict on for a channel that exists still takes a
  workspace signer: an admin after the founding comes from the role log, which members can see differently.
  Rejected: every new channel strict, which puts §4.6.2's costs on all.
- **#879** (§13.1.1, option A, "whoever the group says is admin"). Sources managed by channel admins become possible
  in strict channels, now also those a member created strict. An anchored channel that isn't strict gains nothing
  here: its admins after the founding come from the role log.

#### Meetings (D10)

- **The founder proof** (#1725). A meeting chat's group gets an anchor too, kind `meeting_chat` with the
  meeting's ID, the organizer its founder. A joining member checks it against the organizer the server names (§4.6,
  "Whose group"), besides the first leaf. An invitee can no longer make himself the founder: that takes the
  organizer's device signature. He can still copy the real anchor and the organizer's leaf into a group of his own,
  which the organizer has no keys for; the authority it carries stays the organizer's, so that is a fork and
  availability, as any member's (§4.6.2, finding 4). Which organizer the server names stays its word.
  - *Built* (#1747): the apps hand the meeting's ID to the chat's setup (`set_up_meeting_chat`,
    `update_meeting_chat_members`; the room of a call that grows takes the instant meeting's), and the organizer's
    device founds the group with `ChannelAnchor::found` of kind `meeting_chat { meeting_id }` (`create_anchored`)
    once its highest `minimum_client_version` reaches `anchoring::ANCHORING_RELEASE`, as channels do; without an
    ID from the app it takes the one the server names for the chat. A meeting chat's anchor names no space and an
    empty name: the chat is never renamed or purged through its anchor. `GET /conversations/{id}` names the meeting
    (`meeting_id`) besides the organizer. On entering a group state (welcome, add-back, external commit, the own
    founding), `anchor_expectation` expects `MeetingChat { meeting_id, organizer }` with the server's meeting and
    organizer; after a handover (#1720) the founder counts as organizer if the signed host lists hand the meeting
    from the founder's key to the organizer named now. Unlike a channel's, a meeting chat's anchor that names
    another meeting or conversation, or a founder who isn't the organizer, is refused even without a pin
    (`refuses_meeting_anchor`, `FloorError::NotThisMeeting`): no honest device signs one. Anything else that
    doesn't verify grants nothing, as for channels. Inside a group state (a commit) the anchor names its own meeting
    and founder: the founding can't change there. `is_founded_by_organizer` keeps the first-leaf check besides.
    The admitters (and with them the signed invitees) are verified against the founder of the anchor the device
    pinned, or this user while it holds an unsigned choice of the organizer's: a server that names somebody else as
    organizer counts only if the signed host lists hand the meeting over (#1720); an insider it names gets nothing.
    The anchor never vouches for itself: when the server names no organizer (or no meeting while the anchor names
    one, the anchor's meeting is held to the organizer it names), the anchor grants nothing and nothing is pinned;
    a pin already held still holds. The handover chain is checked against the newest host lists the device kept
    from the founder's key, so a server can't replay a chain that ends at an organizer the meeting was handed on
    from; lists that don't verify hand nothing over (fails closed: the founder stays the organizer). Kept host
    lists record the key they were verified from: once the device pins a meeting chat's anchor, only lists from its
    founder's key are kept or count, and lists kept before from another key (the server's organizer, before the
    device was in the group) are dropped.
    Residual risk: a meeting chat whose group carries no anchor (founded before the release, or by an invitee who
    leaves it out) is judged as before on a device that hasn't pinned the chat. Which organizer the server names
    stays its word at a device's first entry, and the pin then makes it sticky for that user: their devices refuse
    any other founding of the chat.
- **The invitee list** (#1726). The organizer's signed admitters statement (`meeting_admitters`, #1103,
  above) gains the invitees' user IDs, under the same sequence, end of validity and storage. A host's Join adds only
  users the newest statement names and the server still lists (its word can only lower); anybody else knocks at the
  lobby like anybody with the link. It needs no anchor and is built on its own. Rejected: taking meetings out of
  #1171 altogether, which leaves the founder proof unbuilt.
  - *Built* (#1726): statement version 2 appends the sorted invitee IDs to version 1's encoding; version 1 still
    verifies and names none. The organizer's devices sign version 2 once their highest `minimum_client_version`
    reaches 1.0.32 (`meeting_invitees::SIGNED_INVITEES_RELEASE`), the first release that reads it; an older app
    would refuse the statement and with it the admitters. The rules on the device are in §4.6, "Meeting chats"
    ("Only invited"). Residual risks: until the instance's minimum reaches 1.0.32, a device that never verified a
    list (another device of the organizer's, a meeting from before) still takes the server's attendees as before;
    from then on, such a meeting's invitees with a device in the group are carried over, and those not in the group
    yet knock until the organizer adds them again in an edit. Which organizer the server names stays its word
    (above).

#### Threats

| Who              | Tries                                                                       | What they get                                                                                                                          |
|------------------|-----------------------------------------------------------------------------|----------------------------------------------------------------------------------------------------------------------------------------|
| Hostile server   | Putting another founder, space or name into a member's group context        | Nothing: the context is in the key schedule, and a device holding another one can't read the epoch                                     |
| Hostile server   | Listing a channel in another space or under another name                    | Members' apps compare the listed name with the anchor's hash and mark a mismatch; decisions read the anchor, a stale one the retention |
| Hostile server   | Serving a fork with a copy of the real founding and old properties          | The floor refuses it where the user saw more; a user new to the channel is in the forger's group and falls out later                   |
| Hostile server   | Serving an old `GroupInfo` for an external commit                           | Pin and floor from the account data, as for a welcome                                                                                  |
| Hostile server   | Relabelling a DM or another space's channel into a space being deleted      | The admin may sign it; members refuse it (no anchor, another space, or stale) and keep the history for the retention                   |
| Hostile server   | Showing a device at cursor 0 an empty role log of an anchored channel       | Nothing is founded: the founder is in the anchor                                                                                       |
| Hostile server   | Claiming a lower or a higher minimum client version                         | Channels unanchored as today, or old apps kept out of new channels: availability only                                                  |
| Hostile server   | Withholding a move or rename commit                                         | A device behind it holds the older value; a deletion names an epoch, so the device catches up first, or takes the retention            |
| Hostile server   | Withholding a demotion in the role log                                      | Unchanged by this: §4.6.3's time limit; strict channels close it                                                                       |
| Hostile server   | Stripping or replacing the anchor                                           | See "Stripping and replacing": refused where pinned, today's guarantees where not                                                      |
| Malicious member | Founding another group under the channel's ID with himself as founder       | A fork under his own anchor; members of the real group can't read it (finding 4); a newcomer welcomed into it falls out later          |
| Malicious member | Changing the space or the name                                              | Refused unless they may (D4, D5); a member's rename is shown with their name                                                           |
| Malicious member | Renaming an important channel "old-test" so an admin deletes it             | The name is stale for deletions (`name_set_by` a member): the retention; the confirmation names who renamed it                         |
| Demoted admin    | Reviewing or re-founding with an old roster version                         | A fresh roster is required and a newer roster that demotes them refuses it; `signed_for_epoch` limits a held-back review to 32 epochs  |
| Hostile server   | Replaying a held-back re-founding against a healthy group                   | Refused by every device whose floor epoch is above `replaces_last_epoch`, new devices of those users included (§6.4)                   |
| Malicious member | Signing a name that breaks the NFC and invisible-character rules            | Receiving apps check the rules on the listed name that matches the hash; a breaking or unmatched name is stale for deletions           |
| Malicious member | Copying an organizer's anchor and leaf into a meeting group of his own      | No authority; a fork, availability                                                                                                     |
| Stale device     | Judging with an old context                                                 | It judges a deletion only at or after the deletion's epoch, otherwise as a claim                                                       |
| Old app          | Joining an anchored channel                                                 | Refused by openmls before anything is sent; the adder is told to have them update                                                      |
| Replay           | An old move or rename, an old deletion, an anchor from another conversation | Version and hash chain, the 32-epoch freshness, the deletion's epoch and age; the anchor names its conversation, which the group ID is |
| Fork             | The server showing different commits to different devices                   | As today: the group splits and devices fall out; within each side the anchor is alike                                                  |

#### For the crypto review

- **Building blocks.** No new primitive and no new dependency: openmls 0.9 (group context extensions,
  `required_capabilities`, group context extensions proposals, authenticated data), Ed25519 signatures of a device
  key with its certificate under the existing `TeamCraft-v1 workspace log` label and three new log kinds, SHA-256
  (`sha2`) for the name hash, the founding pin and the hash chain, and the organizer's signature of
  `meeting_admitters`.
- **Domain separation.** The label `TeamCraft-v1 workspace log` with the log kind and version in the signed input
  separates the three new entries from each other and from role entries, deletions, roster and policy. Each plain
  hash has its own label (`TeamCraft-v1 channel name`, `TeamCraft-v1 channel properties`, `TeamCraft-v1 channel
  anchor pin`) over a TLS encoding with length prefixes. MLS's own signatures use `"MLS 1.0 "` labels (§3).
- **The review** (on #1717) changed the design as follows; the sections above hold the result.
  - A `reviewed` anchor signed by a demoted admin with an old `roster_version` passed check 4. It now carries
    `signed_for_epoch` (32 epochs) and needs a fresh roster with no newer demotion, the same rule as a move (D4).
  - A member could copy the real founding into a fork with old properties (a rollback of a move, so a space's
    deletion purges a channel that left it). The pin became a monotonic floor (founding, properties version and
    hash, epoch), kept in the account data, and checked on the external commit path too.
  - With D5, a member and the server could rename a channel and have it purged. A member's rename now counts for
    display only; `name_set_by` decides whether a name may purge, and the confirmation names the last renamer.
  - Apps mark a listed name that differs from the anchor's; a deletion without a name hash on an anchored channel
    is a mismatch; a lost group can be re-founded by a workspace signer naming the old founding.
  - Names are NFC and refused with bidi, control or invisible characters at the client; the hashes are labelled
    and length-prefixed; the pin holds no signature bytes and signatures use `verify_strict`;
    `minimum_client_version` is monotonic on a device; group context extensions proposals keep unknown extensions.
- **The verification** (on #1717) changed it once more:
  - The floor is checked only on entering a group state (welcome, add-back, external commit, re-founding); inside
    one it only rises, so a lagging device doesn't refuse a move below a sibling's floor.
  - A re-founding names `replaces_last_epoch`; a device whose floor epoch is above it refuses the re-founding.
  - The account data keeps the re-founding chain, so a verified successor wins the merge instead of marking a fork.
  - Checks 3 and 4 judge revocation and demotion as of the anchoring (the founding names `device_list_version`), so
    anchors don't decay for newcomers when the founder loses a device or an admin leaves the role.
  - Receiving apps check the name rules too; a name that breaks them is stale for deletions.
- **The reviewer's answers.**
  - The founding needn't bind the founder's device key directly: the certificate does, but check 3 must require
    that device on the user's signed device list and not revoked.
  - A properties change names the founding hash: version 1's zero `prev_hash` would otherwise let a change be
    replayed across two foundings of the same conversation.
  - #1725 tests `required_capabilities` on an `Add` (by value and by reference), a welcome, an `Update`, an
    `UpdatePath` leaf, an external commit's leaf, and a group context extensions proposal while some leaf lacks it.
  - A `reviewed` anchor's roster version alone isn't enough when the roster is withheld past it: hence the epoch
    and the fresh roster. A roster withheld from every verifier remains (residual risks), as in §4.6.2.

**Implementation notes** (#1725, first part: `teamcraft-crypto`). Writing the code changed or pinned down:

- **The anchor keeps its version 1.** The design had `properties` and a `properties_entry` holding a
  `SignedLogEntry`. That can't verify on its own: after the first change, the founding entry covers properties
  that are no longer in the anchor, and a `SignedLogEntry` holds only the certificate and signature, not the
  change's `signed_for_epoch` and `roster_version` it signed. So the anchor carries `founding_properties` (byte for
  byte for ever, under the founding entry and the pin) and `optional<SignedPropertiesChange> last_change`, the
  change document with its entry. The current properties are the last change's, else the founding's. Same content,
  no new primitive; one more `ChannelProperties` (about 90 bytes).
- **The last change on its own** (welcome, add-back, external commit): its signature must verify under the signer's
  pinned key, its device must be on the newest signed device list (a change names no list version), and it must
  name this conversation and founding. It is judged as of the change: a change signed for a later epoch than the
  group's is stale; within `signed_for_epoch` and the 32 epochs after it the newest roster decides (a demoted
  admin's change counts for nothing), later the roster version it names, which the members of the window checked
  fresh. A workspace signer confirms space and name. A member with a leaf (never a guest) confirms the name only if
  `name_set_by` is that member, and the space only if it is still the founding's (a member never moves; the
  history in between isn't visible). Anything else makes both properties stale for this device; the anchor still
  verifies. The commit verdict likewise refuses a change from a device that isn't listed, from a guest signer, and
  a properties commit by a guest.
- **The committer's own change.** The pending commit keeps the signed change, so `confirm_commit` returns it and
  the committer raises its floor like every other member. It is stored in the old encoding unless it carries one,
  so older apps keep reading every other pending commit.
- **openmls is stricter than the design assumed.** All seven `required_capabilities` paths refuse an old leaf (tests
  in `mls/group/tests/anchored.rs`); a welcome to an old app can't even be built by an honest adder. openmls also
  refuses a group context whose unknown extension `required_capabilities` doesn't name, so a commit that keeps the
  anchor and drops the requirement isn't built either. Before openmls, `ConversationGroup` refuses a key package
  without the capability with `MustUpdate`, which the clients turn into "has to update".
- **Interfaces.** Check 3 asks `IdentityDirectory::device_listing`, check 4 and the move and rename verdict ask
  `MembershipAuthority::workspace_signer`; both answer `Unknown` by default, which grants nothing. The verdict of a
  commit judges a workspace signer's roster as `Newest` (fresh); a verified anchor's properties are `Confirmed` or
  `Stale` each. `AnchorFloor` is the pin and floor record for the account data (hashes as hex), merged by maximum;
  two foundings or two hashes for one version mark it forked (no grants). Re-founding and its chain are the
  account data's part (#1725, second part) and #1728's.
- **The core's part** (#1740):
  - **When:** `anchoring::ANCHORING_RELEASE` is 1.0.31, the first release whose apps all announce the anchor. A device
    asks `GET /client-compatibility` when it founds a channel and keeps the highest minimum it saw in its store.
  - **Check 3 and 4 on a device:** it holds only the newest verified device list and roster. `Newest` asks that the
    newest list names the device unrevoked and is at least `device_list_version`; `list_version` is only a lower
    bound there, and a properties change's 0 means "any" (`IdentityDirectory::device_listing`). `AsNamed` takes a
    device the newest list still names, and answers `Unknown` for a revoked one, which may have been revoked before
    the version named (the anchor only grants). A workspace signer is an admin of the fresh roster at or above the
    version named; a stale roster or a newer named version is `Unknown`. Only the founder's and the last change's
    signer's device lists are fetched, never every member's.
  - **The pin and floor in practice:** the founder pins at creation; a welcome or add-back is checked once
    completed and deleted if refused; an external commit is checked before it is sent and the group deleted if
    refused. Whether to check never rests on the server's kind for the conversation: a group that carries an
    anchor, or a conversation the user's devices pinned, is checked as a channel, so relisting a pinned channel as
    a DM skips nothing. A pinned conversation whose anchor doesn't verify right now (a device list not fetched,
    which a server can cause) is held to the floor on its own unverified word: the pinned founding, no older
    properties version, no other hash for the same version, no older epoch; it then raises nothing and grants
    nothing. Another founding, none, or anything below the floor is refused, and the device stays out. Every merged
    move or rename raises the floor, the committer's own included (`maybe_properties_change`).
  - **Founding needs the own device list:** once D2 is reached, a device that can't find itself on its own signed
    device list (after fetching it again) creates no channel and says so, rather than found one unanchored.
  - **Moves and renames:** the apps sign them after the server took them, as a workspace signer if the user is an
    admin of the fresh roster, else a rename as a member; a move by anybody else, or a change that can't be signed,
    leaves the property stale. A move without a rename signs the listed name only if it hashes to the anchor's,
    else nothing.
  - **Names:** clients trim the name, bring it to NFC and refuse bidi controls, control characters and
    default-ignorable code points (`teamcraft_proto::channel_name`). The emoji presentation selector after an
    `Extended_Pictographic` character, and the zero-width joiner between them (a skin tone or the selector may
    come before it), stay allowed, so emoji typed with them work; next to anything else (letters, dashes,
    bullets, private-use characters) they are refused. The server stores channel names byte for byte: it trims
    and normalizes nothing, and refuses a name that breaks these rules (`invalid_channel_name`, shown at the
    field) instead of repairing it.
  - **A deletion's name (D3):** `ChannelDeletionDocument.name_hash` is the hash of the name the deleter's device
    lists. A member purges an anchored channel at once only if the anchor verifies, the floor grants, the name
    counts for deletions (`name_set_by` not a member), the deletion names it and the listed name hashes to it and
    keeps the rules. A pinned channel whose anchor doesn't verify takes the retention.
  - **The role log's founding (#1748):** the role verifier (`RoleVerifier::founding`) takes a `RoleFounding` from
    the anchor, asked only while the device accepted no entry yet, as it decides nothing after that:
    `Anchored` with the verified anchor's founder and identity key while the floor grants (no floor recorded yet
    counts as granting, as for a deletion, so a founder whose pin failed to record still reads their own founding);
    `Withheld` for a channel whose group carries an anchor or which is pinned, when the anchor doesn't verify here
    (pin or not: a server that refuses the founder's device list before the first pin must not turn the channel
    back to trust on first use), shows a fork, or names no founder (a review or a re-founding, until #1728);
    `Claimed`, today's trust on first use, only for a channel with neither anchor nor pin. Under `Anchored`, a
    first entry counts only as the founder's, signed under the anchor's key and naming them admin; every other
    first entry, a workspace admin's included, is junk and starts no unverified stretch. The founding anchors the
    snapshot (`is_workspace_anchored`) on the same conditions as a workspace admin's own founding (no
    server-listed mark, no key other than this device pinned).
    **Nothing refused before the founding moves the cursor**, under `Anchored` or `Withheld`: the log is read from
    its start until the founding is accepted, and no such read is marked as at the roster. A server that hides the
    founding and shows what came after can't push a device past it for good; read and refused, it would be lost
    when it shows. Under `Withheld` nothing is read at all. Either way, a read that leaves the founding open (the
    anchor gave no founder, or the log showed entries but no founding this device takes) waits before the next:
    the anchor is asked and the log read again only after five minutes, doubling up to six hours
    (`FoundingWait`; a wait set while the clock was ahead lasts no longer than that), or at once when the pin or
    floor changes. So a server can't have every sync (`ChannelRolesUpdate`) fetch and verify the whole log and the
    anchor's device lists anew. Meanwhile the channel counts as unsigned on that device, as on one that never read
    the log, and a read without new entries isn't marked as at the roster.
    **Who signs the founding:** nobody at first sight on a channel whose group carries an anchor or which is pinned,
    whether in the upkeep (`found_listed_channels`) or with a role change. Only the anchor's founder, under their own
    key (`may_found_roles`): at creation, and again, if it never reached the server, in their upkeep (whatever the
    server lists) or with their next role change, naming themselves admin and that change, nothing the server lists.
    It signs only as founder while the founding is open, never as a workspace admin it may also be: members take no
    other authority then. **The server's part:** the creator's app says the channel is anchored when creating it
    (`CreateChannelRequest::is_anchored`), and the server keeps the creator (`anchored_channel_founders`) and takes
    the role log's version 1 only from them. Nobody else it lets append (a channel admin it lists, a workspace
    admin, an older or modified app) can take the version the founding needs. Members never rely on this.
    What a server gets from showing a founder's other device an empty log: a second founding by the same founder,
    naming only them, on a fork only devices at cursor 0 can join. It reinstates no demoted founder for a purge:
    D8 keeps §4.6.3's time limit, and on such a fork nobody else signed. A channel admin's deletion on a
    member-founded channel purges at once only while somebody else's entry (the founder appointing them, say) is
    younger than `channel_roles_max_age`; the founder alone purges nothing at once.
    Residuals: **a server-side denial of service, permanent until #1728's re-founding.** Any entry at version 1
    that isn't the founder's founding (planted by a malicious server, or appended by anybody a server lets append,
    which an honest server since this change refuses) keeps the founding from ever getting its version: members
    skip the entry, the founder's device stays at cursor 0 and its append gets `409`, and a workspace admin's
    reviewed list doesn't count while the founding is open. The roles then stay the server's word on every
    member's device. A malicious server can do as much by refusing the append. A device outside the channel's group with no pin
    (a workspace admin who never joined) can't tell the channel is anchored and reads its log as before anchors; a
    deletion asks for a group anyway.
- **The name hash's known answer:** `name_hash("general")` is
  `e0c5e1a616c7db0ab0a95802b91233f845bc3d1194ef04a22aebee68280c9174` (SHA-256 of the one-byte label length, the
  label, the varint length 7 and the bytes).

**What implementing it takes.**

- `teamcraft-crypto`: the extension and its parser (with a fuzz target), the capability in key packages and leaves,
  founding with it, the properties commit and its pure verdict (with `name_set_by`), the three documents, the
  labelled hashes and `verify_strict`.
- `teamcraft-core`: founding anchored, the founding entry rule and `may_anchor`, the pin and floor in the account
  data, the check on the welcome and external commit paths, stale properties and names stale for deletions, the
  name hash in deletions, space deletions, anchoring and re-founding in the look, name checks at create and rename,
  the monotonic minimum version, the meeting check and the invitee list.
- `teamcraft-server`: the space deletion's document with the deletion and in `signed_deletions`, the invitees in
  `meeting_admitters`, and storing names byte for byte; property commits are ordinary commits.
- Clients: "has to update" when adding, the look's two rows, the strict choice at creation (D9), on desktop, web,
  Android and iOS. No new prompt.
- Tests: a forged or foreign anchor, a changed or removed founding, an add-back into an unanchored or re-founded
  group, a copied founding with old properties below the floor, an old `GroupInfo` for an external commit, each
  signer and property against the verdict, a member's rename in a deletion, a deletion without a name hash, a
  demoted reviewer, a re-founding, stale properties, replays (also across foundings), an old leaf refused on each
  path above, an unknown format, a relabelled DM in a space's deletion, a swapped name, a copied meeting anchor.

**Residual risks.**

- Channels from before this stay as today until a workspace admin anchors them, and that needs every app in them
  updated.
- The server's directory and the anchor can differ; apps show the server's listing, mark a name that differs from
  the anchor's on an anchored channel, and decisions don't use the listing.
- A workspace admin outside the group can't see the anchor and signs on the server's list; the members' devices
  catch a swap, theirs doesn't.
- A user whose devices never saw a channel can be welcomed into an unanchored fork of it, or one with a copied
  founding and old properties, and gets today's guarantees there; pin and floor protect only what the user's
  devices have seen. A first pin taken in a fork keeps that user out of the real group until a re-founding:
  availability.
- A roster withheld from every device that verifies a `reviewed` or `refounded` anchor lets a demoted admin's one
  count, as in §4.6.2; `workspace_max_age` bounds it.
- A member's rename is shown as the channel's name; it only can't purge.
- Pins are trust on first use where nothing attests them (§3), the founder's key included.
- A device revoked, or an admin demoted, only after the anchoring window keeps the anchor valid for newcomers; a
  revocation withheld from every member during the window, or a device that was compromised when it signed, needs
  a re-founding by a workspace admin to take the anchor back.
- A device offline since before `replaces_last_epoch` accepts a re-founding the server replays later, and a device
  that saw the old group go on refuses a genuine one; the re-founder then founds again naming the later epoch.
  Availability, not a purge: the floor only refuses.
- Founder authority in a channel that isn't strict ends at the founding: later roles come from the role log, with
  §4.6.1's and §4.6.3's limits.
- A refused properties or founding commit costs availability: a non-strict channel falls out and waits for an
  honest add-back, a strict one stops at the epoch until an admin continues it.
- Which organizer a meeting has is the server's word; the anchor proves only that the named organizer founded it.
- `signed_at_ms` is the signer's clock and decides nothing.

**The owner's decisions** (accepted on #1171).

| No. | Decision                                   | Decided                                                                                                                                         |
|-----|--------------------------------------------|-------------------------------------------------------------------------------------------------------------------------------------------------|
| D1  | Where founder, space and name live         | A group context extension from epoch 0: alike for every member, nothing to withhold. Apps from before can't be in anchored channels             |
| D2  | When new channels start anchored           | Once the server's `minimum_client_version` reaches the release that announces the type; its word moves only availability                        |
| D3  | Bind the name                              | Yes, as a hash; a deletion carries the name hash shown, and a mismatch takes the retention                                                      |
| D4  | Who signs a move so it counts              | Workspace owners and admins of a fresh roster, and a strict channel's admins; otherwise stale, and a space's deletion takes the retention there |
| D5  | Who signs a rename so it counts            | Any member with a leaf (strict: its admins), and workspace signers; a member's name can't purge at once (crypto review)                         |
| D6  | Channels from before this                  | Workspace owners and admins anchor them in the look at the roles, with the reviewed list, once every leaf is updated; nobody is prompted        |
| D7  | Signed space deletions                     | Workspace owners and admins; channels purge where the anchor's space matches and isn't stale; space admins' deletions stay claims               |
| D8  | §4.6.3's time limit on an anchored founder | Kept: an anchor proves the founding, not the role today. Strict is the full answer                                                              |
| D9  | Strict from creation (#1197 D3)            | The founder may choose it when creating a channel; existing channels keep D3 (workspace signers)                                                |
| D10 | Meetings                                   | Meeting chats are anchored too; the invitee list goes into the organizer's signed statement, as its own issue that doesn't wait for the anchor  |

### 4.7 Converting a channel between private and public

`PUT /api/v1/conversations/{id}/visibility` (permission `convert_channel_privacy`: channel owners, space
admins and instance admins by default; `PATCH` with `visibility` goes through the same code) turns a channel
public or private. Public channels are listed in the channel browser and any space member (never a guest)
may join them; private ones are invitation-only and invisible to non-members. What it means for the
encryption, and what does and does not hold:

- **The MLS group does not change.** Conversion neither adds nor removes anybody and doesn't rotate keys;
  everybody who is in stays in, in both directions. It only changes who the *server* lets join from now
  on. The server still can't add a device to the group (§3): a member who joined a public channel is
  brought into the group by an existing member's client, like any other addition (§4.3, §4.6), and reads
  nothing until then.
- **History is not signed per channel.** "Public" and the channel's `history_policy` are the server's
  word; no signed record says what a channel's newcomers may read. So clients decide on their own, and
  only ever lower what they share: when a member's client adds somebody **without an explicit choice**
  into a channel the server calls public, it shares history from the join on, whatever the signed
  workspace default says, because the newcomer may have joined by themselves and nobody chose to show
  them the past. **Full history in a public channel needs an explicit choice** by the member who adds
  the person ("share history" in the add dialog). A dishonest server can make a public channel look
  private; then the usual default for roster members applies, which is what a private add would give them.
- **Self-joins** sign `from_join` for themselves, and a member's client refuses to commit a signed self-add
  that asks for more (a modified client can't talk the group into showing it the past). The joiner
  never hears of a refusal: until a member lets it in, its device shows that it is being added (or
  that no member is online, or, after a retry, that the request may have been refused, issue #908)
  and posts the self-add again after `self_add_retry` (30 minutes, doubling up to a day),
  so a self-add refused by one version or policy goes through once the members accept it (issue
  #907).
- **`history_policy` in the conversion request** is therefore a *hint* the server stores and shows (and
  that the add dialog can preselect); it is not what protects the past. What protects it is the rule
  above. Converting to public never gives anyone history they didn't have, and can't take anything back
  from people who already read it.
- **Going private again** keeps everybody who joined while it was public. Removing them is an explicit
  member removal, which rotates the keys (§4.2).
- Guests stay what they were: they can't join public channels on their own and are always `from_join`.
- Integration channels (bridge output) stay private; archived channels are converted after unarchiving.
- Members get a `privacy_changed` system event, the audit log records `conversation_visibility_changed`
  with the old and new value (metadata only). The line members' apps show ("This channel was made
  public") comes from the server's record of the channel, not from a member's message (§4.9).
- *Later:* a signed per-channel history record (like the roster) would let clients trust "this channel
  shares its past with newcomers" without the server's word.

### 4.8 Moving a channel between spaces

`PUT /api/v1/conversations/{id}/space` (`manage_space_properties` in the space the channel leaves and in the
one it enters) changes only the `space_id` and drops the category. Like a conversion (§4.7) it is the
server's word about *where a channel is listed*; **the MLS group, its members and the history stay as they
are**, and nobody is added or removed. Consequences:

- Every member of the channel must already be a member of the new space (guests: not expired);
  otherwise the move is refused (409) and the people have to be added to the space first. Channel
  members are always space members, so leaving the space, being removed from it or a guest's expiry
  still ends the channel membership, and guest restrictions keep following the space role. For
  newcomers of a public channel it is the new space's members who may join.
- The space's permission scheme and its retention defaults apply from the move on; a channel's own
  retention setting stays.
- A move is announced as a `moved` system event (metadata) and, by the client of the person who moved it,
  as an encrypted `moved` group message naming the new space. Members' apps show the line from the
  server's record of the channel; the message only names the mover (§4.9).
- The new space's admins manage the channel from then on (its scheme applies), like any channel of that
  space.

### 4.9 Lines about channel changes (issue #818)

Whether a channel is archived, public or listed in a space is the **server's record**: no MLS commit
carries it, and nothing signs it until channel properties are signed (a follow-up of the signed
channel roles, issues #380, #801). The lines "… archived this channel", "… made this channel
private / public" and "… moved this channel to …" used to come from the encrypted message of whoever
made the change. Its sender is authenticated, its content wasn't checked against anything: a member
could post "Carol archived this channel" without anything happening, and a member who did it could
leave the message out. So the line now comes from where the change is, and says whose word it is:

- **The line is the server's statement.** Every member's device compares the server's record of a
  channel with the one it held whenever it stores a new one: the refetch after a gateway
  `conversation_update`, a sync's conversation list, the server's answer to its own change. Each
  difference in `is_archived`, public or not, and space is a line, in that order, worded as what the
  server says: "This channel was archived", "This channel was moved to Project B" (the space's name
  as this device knows it). Only channels; a record the device sees for the first time tells
  nothing (nothing it saw changed), so a device that joins later, or was away while a change was
  undone again, shows no line for it.
- **Who made it, only when that member says so and it fits.** Whoever makes the change still sends
  the encrypted `archived` / `unarchived` / `made_private` / `made_public` / `moved` message (older
  versions show it). This version keeps every such message hidden; one names who made the change
  ("Carol archived this channel") on the line it matches: the same kind (for a move, the same space
  unless one side doesn't know its name), sent after every message the device held when it saw the
  change, and no later than `change_announcement_window` (10 minutes by default, on the server's
  clock) after the server's newest message then (the sync's head for the conversation, else the
  newest the device held). The earliest line still unnamed takes it, and moves back to the
  message's place if that is earlier (a change caught up after a while away), never later. A second
  member's message that fits a named line leaves it naming nobody: two members claimed the change.
  A user's own change names them on the device that made it ("You archived
  this channel"), whatever others claim, and only for what their request asked for: a difference
  in the server's answer that somebody else made meanwhile names nobody, and the device announces
  only what it changed. A message that matches nothing (a made-up change, a different kind, too
  early or too late) shows nothing at all, rather than a neutral "Carol says …": it would still
  read as a system line, and the change, if there was one, is on the record's line already.
- **Where and how often.** The line is stored like a message, marked as derived from the server's
  record (`server_change`, only ever set by the device itself), with no server ID. It sits after
  everything the device knew of the conversation when it saw the change (the server's newest
  message for a sync, else the newest message held) at the last ID of that millisecond, which no
  message gets unless one server instance hands out 4096 IDs in one millisecond, and a second line
  of the same record at the next millisecond's; once a message names who made it and is older, at
  that message. Its ID comes from that first place. The record and its lines are written in one
  group of writes, so a crash keeps both (the change was told) or neither (the next refetch or sync
  sees it again): refetches, syncs and reconnects tell a change once. An announcement and the name it puts on a
  line reach the disk together too. As for the admin-join line (admin.md §2.4.2) no message
  replaces, edits, deletes or pins it, and a message the server gives the same ID doesn't take its
  row. The time shown is when the device learned of it (at least its place's); once named, the
  message's.
- **Unread** like the admin-join line: like a message at its place, from anybody but the user
  (their own change isn't unread to them); a line newer than every message is read when the user
  reads the conversation on this device.
- **Older versions.** 1.0.8 clients send the same messages, which name them here; this version still
  sends them, so 1.0.8 shows its changes as before. Messages stored before the update are hidden
  after it, and their changes have no line (they happened before this device compared records).

What still rests on the server: whether and when a channel changed, and the space's name, are its
word. A server can report a change that didn't happen or hold one back, and nothing a member sends
makes a line or keeps one away. A name on a line is always a member's own encrypted claim of that
kind of change; a server that numbers messages could at most hand a device such a claim it never
saw before (an older one, re-timed into the window), or drop the real one so that a member's
competing claim is the only one that fits. A member racing the real announcement with their own
only makes the line name nobody. Signed channel properties would close this.

### 4.10 Imported history (issue #402)

History from another chat system (Synology Chat first; Slack, Teams and Mattermost later, #209) comes
in through a client, never through the server: the server can't write into an encrypted
conversation. The **importer** is `teamcraft-import` (`crates/teamcraft-import`), a headless client on
`teamcraft-core` with a device of its own, run by an operator next to the export (admin.md §3.8, runbook
[import-synology.md](import-synology.md)). It signs in as a dedicated **import account**: an ordinary
member of the identity provider with the admin role, so it is a workspace admin of the signed roster
(admin.md §2.3). Bots can't import: they have a guest's rights.

**The import policy.** Who imports is the owners' signed decision, not the server's: the workspace
policy (admin.md §2.3) names the import account and how long it may join conversations
(`import: { importer, joins_until_ms }`, off when absent). Members' clients act on an imported message
or an importer joining only for that account, under the verified policy. Clearing `joins_until_ms`
(or letting it pass) ends the joins; the importer stays named so that what it imported keeps showing
its origin. Naming another account makes the first one's messages show as its own again.

**An imported message** is an ordinary encrypted message of the importer's device: the same content
key, associated data and sender signature (§4.4). What it says about its origin is inside the
ciphertext, in `MessageMeta::imported` (`ImportedOrigin`):

| Field          | Meaning                                                                                                                                                                                  |
|----------------|------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| `source`       | The system it came from (`synology`), forward compatible                                                                                                                                 |
| `source_id`    | The message's ID there (opaque), for idempotence                                                                                                                                         |
| `author`       | `user` (a TeamCraft account the mapping names), `deleted` (unmapped, deleted or left people: shown as "Deleted user") or `named` (a bot or webhook of the old system, by its name there) |
| `sent_at_ms`   | The original time                                                                                                                                                                        |
| `edited_at_ms` | Set when the original was edited                                                                                                                                                         |
| `reactions`    | Emoji with the authors who reacted, as above                                                                                                                                             |
| `missing`      | Names of files the export didn't have                                                                                                                                                    |

- **Whose word it is.** The signature proves the importer's device wrote the message; author and time
  are the importer's statement. Clients show them only when the sender is the policy's import
  account: the author's name and picture (or "Deleted user", or the bot's name with a "bot" mark),
  the original time; the time's tooltip says "Imported from Synology Chat", and one line marks where the imported history ends and the conversation's own messages begin.
  From any other sender `imported` is ignored, so a member can't post in somebody else's name.
  Clients before this version show the message from the import account.
- **Fixed.** The original authors can't edit or delete an imported message, and its reactions can't
  be taken back (they are part of the message); everybody can react anew. Moderators delete it like
  any message. Mentions stay in the text (`@username`), but the server isn't told (no
  `mentioned_user_ids`): nobody is notified of old mentions.
- **IDs.** The client message ID is derived (`SHA-256("TeamCraft-v1 imported message" ‖ conversation ‖
  source ‖ source_id)`, first 16 bytes), so a second run sends the same IDs and the server keeps the
  first (§4.4, deduplication). Threads, reply quotes and pins point at the imported messages as usual.
- **Order.** Server IDs decide the order. The server numbers imported messages (admin.md §3.8) from
  one sequence of its own (a reserved worker number, starting at the epoch), in the order the
  importer sends them: within a conversation oldest first, and below every message of the
  conversation that wasn't imported, so the history goes before what the conversation already
  holds. The ID's time says nothing about an imported message; clients show `sent_at_ms`.
- **No unread, no pushes.** The server counts no imported message as unread and sends no push and no
  `message_create` for it; when a conversation's import is finished it announces a
  `conversation_update` (with `imported_through`). Imported messages lie before everything a client
  holds of the conversation, and the feed shows only what the client holds: a client that holds the
  conversation loads one page of them on that update (or on its next sync when it missed the
  update), then reads the rest in the background, one page per upkeep tick, back to the beginning.
  Where that stands is kept per conversation and import, so it resumes after a restart and a later
  import is read again. The browser keeps no offline copy and reads none of it in the background
  (issue #1910): the top of its feed asks for older history again, and the import comes in there as
  the reader scrolls.
  What the import account sends as an ordinary message while its import period lasts (the
  announcements of people it added, of a channel it archived) is synced the same quiet way: the
  server sends `message_create` but no push for it (issue #1079).
  Clients count no imported message as unread and show none of the import account's lines: not
  its adding people (workspace admins too, "… joined this channel as a workspace admin, added
  by …"), not the changes it announced (a channel archived), not its leaving, nor a member letting
  one of the people it added in once they set up the app: they were in the conversation in the old
  system. The one line that shows is its own joining a channel (as a workspace admin, below).
  Read positions come from the old system (admin.md §3.8).
- **Files** are attachments of the importer's message (§4.5), encrypted with a fresh key each and
  uploaded from the export as a stream (multipart above 8 MiB), with thumbnails for pictures.
  Stickers of the old system are pictures.
- **Search** indexes an imported message under its original month (`sent_at_ms`).

**Into which group.** The importer posts as a member of the conversation's group, under the
conversation's **import key** (below), and leaves once it is done:

- **A new channel**: it creates the channel, posts the history while it is the only member, then adds
  the members with the full history (§4.3) and makes the most active mapped member channel admin
  (§4.6.1) before it leaves. Somebody without a device yet is a pending addition (§4.3, "Nobody to add
  yet"), so the importer keeps running until everybody joined (below).
- **An existing channel**: it joins as a workspace admin (admin.md §2.4: from the join on, and every
  member sees "… joined this channel as a workspace admin"), posts, and leaves. Members are not
  changed; a member added later with the full history gets the imported history with the rest.
  A channel that shares history only from the join on would hide the import from everybody who joined
  after the original dates, so the importer refuses it.
- **A DM, or somebody's notes** (participants: the two people, or the user alone; §4.6, "Notes to
  self"): the server makes the conversation for the participants and lists the import account as a
  member that isn't a participant (admin.md §3.8). Without a group yet the importer founds it and
  adds the participants with the full history; a participant's device joins from that welcome like
  any DM's (the server lists the import account, so its identity is pinned and its leaf verified).
  A participant who wrote in the DM before, while the other had no device yet, holds a group of one
  that was never committed; their device takes the importer's welcome in its place when it comes
  from the import account of the signed policy and the tree holds nobody but that account and the
  DM's participants (a participant without a device yet is added later, by the importer's pending
  addition). Any other welcome still has to hold exactly the participants.
  Into an existing group the importer posts its signed self-addition as a workspace admin (admin.md
  §2.4: from the join on, only under `admin_self_join = visible`), which a participant's device
  commits. Once every participant is in the group, the importer posts its signed leave, a
  participant's device commits it (the keys rotate, §4.2), and the import account leaves the
  conversation on the server without a line. Group DMs of the old system would be handled the same
  way.
- **The import account in a DM is no person of it.** Clients leave the policy's import account out
  of a DM's name and member list, and show no "joined" or "left" line for it there. Whoever is a
  member of a DM or the notes without being a participant is shown: for the import account the
  banner "History is being imported. The import account can read this conversation until the import
  is finished.", for anybody else a warning that somebody who isn't a participant can read it. That
  is the trade-off: until everybody is in, an admin's device can read what the participants write
  there, which the banner says and the signed policy bounds in time.

**Waiting for people.** A person who never signed in has no device: they are listed by the server
(pre-provisioned from the identity provider, admin.md §3.8) and their additions wait on the import
device, which alone holds them (§4.3). The importer therefore keeps running after the import
(`teamcraft-import serve`) with `pending_addition_expiry` off, adds each person's first device with the
full history, and leaves each conversation once nobody is missing. If somebody's first device joins
on its own first (a member committed the device's signed self-add, which shares from the join on),
the importer, which holds that person's pending full-history addition, seals the history to the new
devices like the history of a new member (§4.3). Its report lists who is still missing, where.

**Guests in imported conversations (issue #1074).** A guest gets history from the join on (§4.3),
which would hide the import from a guest of the old system who signs in only afterwards. So the
import device makes one exception: a guest is still added from the join on (the signed change says
`FromJoin`, as for every guest, and the content key rotates to the epoch key, §4.2), and the import
device then seals **the import's keys**, and no other, to the guest's devices. A guest so gets the
imported history and everything from their join on, not what members wrote before the guest's join,
also not during the import.

**The import key (issue #1078).** The import device encrypts imported messages under content keys
of their own, the conversation's **import keys**, which it makes for the import and never makes
anybody's current key: in its own ring they aren't current (it encrypts with a ring that holds the
one key alone), and they reach members only sealed to their devices (§4.6, a share that names no
current key), which never switches them to it. So no member writes a live message under them, also
in a conversation that had members during the import (an existing DM or notes, a channel merged
into, or a new channel somebody joined early). A member on an earlier version takes the sealed key
like any other.

- **Who gets it.** Before each batch, when the import is finished and on every later pass of
  `serve` until it leaves, the import device seals the import keys to each verified device
  in the group that hasn't got it from it yet and whose user may read the import (every import key,
  not only the current one: the device keeps per key whom it sealed it to, so a device that joined
  after the key changed gets the earlier keys too, issue #2263): a guest only when
  the import grant names them; anybody else only when something besides the server names them, the
  import's mapping (the grant, or for a channel merged into the members the mapping names there,
  the *readers*) or the verified roster, and the server doesn't call them a guest. Being in the
  group, or not being a guest, is the server's word and never enough on its own (security review
  A9): a member the mapping doesn't name, like somebody who joined a public channel during the
  import, gets the imported history only from a member who adds them with the full history (§4.3).
  Members added later with the full history get the import keys with the rest of the ring.
- **A new key when the group changed.** When the group is in another epoch than when the current
  import key was made (somebody joined or left, §4.2), the next batch takes a new import key. A
  device that was in the group in between and left keeps the keys it got, but reads nothing
  imported after it left. So does a ring that lost the key (it never replaces one silently).
- **A guest's share.** The import's keys a guest the grant names gets are the import keys, all of
  them, and no other key from before their join.
- **Earlier versions.** History an earlier version imported (or the part of a conversation imported
  before) is under the conversation's ordinary keys, which those versions noted at the end of the
  import, every key of the ring, live ones included. The import device keeps a noted key as one of
  the import's only while no message of another device is under it: it reads the conversation's
  messages from the server once, then on every pass and before it seals the keys to a guest only
  the ones after the newest it checked, and drops a key as soon as a member's message is under it.
  So in a new channel the import device wrote alone until it switched keys, all noted keys stay;
  where members wrote during the import, only keys used for imported batches alone stay. A key it
  can't check (the server refuses the listing) is dropped, with a warning naming the conversation
  and the number of keys. Which messages exist is the server's word here: a server that withholds a
  member's message from the import device and shows it to the guest gets it read, for history
  imported before this version only.

The import device seals the import's keys when it commits the guest's addition, when a waiting
addition of its own finds the guest's device let in by somebody else meanwhile, and to a device of
the guest added back, and only when all of this holds at that moment:

- **The policy.** This account is the import account of the verified workspace policy and the
  policy's `joins_until_ms` hasn't passed; the verified workspace state raised no alarm (a fork or
  withheld entries, admin.md §2.3) and its roster is younger than `workspace_max_age`, so a server
  that withholds an early "End import" can't keep the exception alive for longer than that. Times
  are the later of the import device's own clock and the newest server time it saw (a server that
  holds its clock back gains nothing).
- **The conversation and the person.** The import tool recorded on the import device, from its
  mapping, that the person was a member or participant of the conversation in the old system (the
  *import grant*), for a conversation the import made or took over: a new channel, or the DM or
  notes the server answered for the participants (`POST /admin/import/dms` may hand back an existing
  one, which the import device then founds or joins, §4.10 above; whether it existed is the server's
  word, which only decides which group the import's keys belong to). A channel merged into gets no
  grant: there the import changes no members. The grant names the policy's `joins_until_ms` it was
  recorded under; under another date (also a renewed policy) it counts only once the tool records it
  again.
- **There are import keys.** Only history under the conversation's import keys is shared (see "The
  import key" above).

Nothing on the wire is new: the addition is an ordinary "from the join on" addition, and sealed keys
are an ordinary sealed share (§4.3), which every client version takes. Members' devices never share
history with a guest; only the import device seals the import's keys.

The server keeps the same line for the ciphertext it hands out: a guest lists messages,
attachments and lines from before their join only in a conversation that shares its full history
and only when the import account added them, during the import period, to a conversation whose
import was finished (a membership flag that goes with the membership, admin.md §3.8); everybody
else as before. It can't check the mapping; the import device decides what can be read.

What the exception can and can't give away, with a compromised server:

- The server's word decides who is a guest (§4.3), as before: claiming a guest is a member already
  lifts the rule for any full-history addition. For the import keys it can only do that for
  somebody the mapping or the roster names: a guest of the old system the mapping names as a reader
  of a merged channel, called a member, gets that channel's import. That is the only reliance on
  the server's word the import adds.
- Who may get the keys is the mapping's statement (and the signed roster), kept on the import
  device; the server can't add a name to it. Adding somebody else to the conversation, or letting
  them join, gets them nothing from the import device.
- What they may get is the import's keys of that conversation's group, which the import device
  holds only as a member of it: another conversation's history can't be routed to a guest by
  swapping IDs, and nothing members wrote is under those keys: the import key is nobody's current
  key, so no member's client writes under it, whatever the server says.
- When: only while the owners' signed policy names the account, its date runs and the workspace
  state is fresh; the server can't extend the date. Once the import account left a conversation it
  holds nothing more to share.

The import account leaves with a signed leave that a member commits (§4.10 above). In somebody's
notes or a DM of guests nobody but guests is left to commit it; there a guest's device commits the
signed leave, which members accept from a guest (§4.6, "What a guest may commit").

People made members for the import and switched back to guests afterwards keep what they got: the
keys are in their key bag, a member who becomes a guest isn't removed from a conversation, and no
device re-adds or re-shares because of the switch. A waiting addition of such a person is committed
from the join on once they are a guest, and gets the import's keys if the import grant names them.

### 4.11 A channel's shared notes (issue #1221)

A channel of a space (and, since issue #2361, a DM, a group DM and a meeting's chat, below) has pages of notes (the "Notes" tab of its header: headings, paragraphs,
quotes, code blocks, bulleted and numbered lists, checklists and files of the channel, with bold,
italic, struck-through and inline code text and links) that its members edit together: the first
page, and further pages they add (issue #1456). It is end-to-end
encrypted like the channel's messages, and the server learns nothing it doesn't learn from a
message: every change of the page *is* a message.

**Data model: a Yjs document (`yrs`).** The page is one Yjs document: an array of blocks, each a
map with an ID, a kind, a check mark and its text as a Yjs text
(`teamcraft-client-api::canvas`). An edit is a Yjs update. Any set of updates gives the same page
on every device, in any order and any number of times: concurrent typing in one block merges
character by character, concurrent changes of a block's kind or check mark end with the same one
winning everywhere, a block deleted on one device while another typed into it stays deleted.
Offline edits are updates like any other and merge when they arrive.

**Schema (issue #1456).** The root is `blocks`, a Y.Array of Y.Map. Block keys: `id` (string),
`kind` (string: `paragraph`, `heading`, `heading2`, `heading3`, `bullet`, `numbered`, `check`,
`quote`, `code`, `file`), `checked` (bool), `text` (Y.Text); a `file` block also has
`file_message` and `file_id` (below). Inline formatting is the Y.Text's own
formatting: `bold`, `italic`, `strike`, `code` (`true`) and `link` (the address as a string), the
names Quill and y-prosemirror use. A link is shown only when its address is a web address
(`http://` or `https://`); whatever another member's client stored, no other scheme becomes a link.
Formatting is ordinary Yjs content: concurrent formatting and typing merge like any other edit, and
everything in this section about encryption, snapshots and history holds for it unchanged; the
server still sees only encrypted messages of the same kind.

The schema grows without breaking clients that don't know the new parts:

- A kind a client doesn't know reads as a paragraph and its text stays; a formatting attribute it
  doesn't know is left where it is and the text reads as plain.
- A client that predates inline formatting reads a block's text without it. Its edits are text
  insertions and removals, which leave the formatting of the text around them in place, so it
  can't damage what it doesn't show. It sees a quote or code block as a paragraph: typing into one
  whose text starts with a list or heading prefix (`# `, `- `, …) turns it into that kind on such a
  client, as for any paragraph there, and its Enter and Backspace move text without the formatting.
  The text itself stays, and the version history has the block as it was.
- A later version must keep every block's Y.Text a sequence of characters: no embeds. All clients
  address a block's text by its characters, and an embed would shift those offsets on clients that
  don't know it. An inline object (a mention, a file reference) is text carrying an attribute.

**More pages.** Each further page is a Yjs document of its own, with the same schema except that its
root array is `page_blocks`. Its edits are `canvas` messages like the first page's, encrypted and
signed the same way, whose content names the page: `MessageContent::Canvas { update, is_snapshot,
page }`, `page` a `CanvasPageId` the adding client makes (the document's random client ID and a
counter, lowercase hex and a dash, at most 40 characters). The ID is inside the ciphertext: the
server sees an ordinary message of the channel, as before, and learns neither that a channel has
more pages nor which one an edit belongs to. A receiving device keeps each page's updates as a
record of its own in its encrypted store (`canvas/{conversation}/{page}`); a page ID beyond the
rules (another member's client could send anything) is dropped, never used as a key. Snapshots,
compaction, the version history and who may edit work per page as described below for the page.

The first page's document lists the further pages: a root `pages`, a Y.Array of Y.Map with `id`,
`title` (one line, at most 100 characters) and `deleted` (bool). Adding, renaming and deleting a
page are edits of the first page. A deleted page stays listed as deleted, so a rename or an edit of
it that crosses the deletion can't bring it back; the device keeps its updates (the deletion is the
list's, not the store's). A client from before pages ignores the `page` field and merges a further
page's updates into its first page, where the `page_blocks` root stays out of sight; its snapshot of
the first page then carries them along, which costs size but shows nothing.

Both lists are bounded, so a member can't make every other member's device keep or show an unbounded
number of pages. A channel lists at most 50 further pages (`MAX_LISTED_CANVAS_PAGES`): the first 50
entries that aren't deleted, in the list's order, so every client shows the same ones; a client adds
none at the limit and says why. A member can still put entries at the front and so push others out
of view, which is no more than a member can do by deleting pages.

Which further pages a device keeps updates of follows the list, which the core can't read itself
(it is a Yjs document): whenever the editor reads the first page, it tells the core the pages the
list names and those it names as deleted (`note_canvas_pages`). A listed page's updates are always
kept; a deleted page's go, with its place. Updates of a page the device doesn't know as listed (they
arrived before the list's entry, or no editor on this device has read the list yet) share 50 places
(`MAX_UNLISTED_CANVAS_PAGES`), the least recently edited page going first with its updates. So edits
for thousands of made-up page IDs cost every device a bounded store and never push out a page the
editor knows as listed, and deleted pages, which nobody edits any more, are the first to go. What
stays open: on a device whose editor never read the list, a flood of made-up page IDs can push out a
real page that nobody edited lately; its edits from before then are missing there. The limits are
part of the protocol, not settings, because all members' clients must agree on them.

**Moving a block.** Yjs has no move: a moved block is removed and inserted again at its new place
with its ID, kind (a kind of a newer version too), check mark, text, formatting and file reference.
Typing into the block on another device while it moves is lost (it lands in the removed copy); two
devices moving the same block at once leave two blocks with one ID, of which every client shows the
first and edits the first. The undo log undoes a move as one step.

**Files of the channel.** A `file` block shows a file that was sent in the channel: `file_message` is
the server ID of the message (decimal), `file_id` the server's attachment ID (decimal, at most 20
digits), and the block's text the file's name, which a client from before files shows as a
paragraph. The page holds no key and no copy of the file: a device shows it from the message it was
sent with, decrypted with that message's key as always (§4.5), and only if it holds that message in
this channel. A device that joined after it (history from the join on), or holds no such message,
shows the name and says that the file isn't there; so does every device once the message is
deleted. Nothing new reaches the server: opening the file downloads the attachment like opening it
from the message does.

**Undo and redo** are per editor: yrs's `UndoManager` over the blocks, tracking only this editor's own
transactions (updates from others are applied under an origin it ignores). An undo is an ordinary
update that goes out like any edit, so other members' typing meanwhile stays and the history lists it.
The stack lives as long as the open page.

Three approaches were weighed. Their cost on the web is the code the browser downloads: a release
`wasm32-unknown-unknown` build of a probe that creates, edits, encodes and merges a document
(`opt-level = "z"`, LTO, one codegen unit, `panic = "abort"`, no wasm-opt), compared with the same
probe doing only the `serde_json` part (2026-11-04):

| Approach                                       | Wasm added   | gzip -9 added | Concurrent typing in one block      |
|------------------------------------------------|--------------|---------------|-------------------------------------|
| `yrs` 0.28.0 (Yjs)                             | +219,420 B   | +80,589 B     | merges per character                |
| `automerge` 0.6.1                              | +930,498 B   | +284,962 B    | merges per character                |
| Own op log, last writer wins per block         | a few kB     | a few kB      | one side's typing in the block lost |

Neither CRDT breaks the budget of a signed-in first visit (6.03 MB gzip, docs/performance.md,
"Web bundle size"), and the editor doesn't count towards it anyway (below). `yrs` costs less than a
third of `automerge` and speaks the Yjs format, which has editors and tooling around it. The op
log would cost nothing, but it loses typing exactly where a meeting's notes are written: several
people in the same agenda item. So `yrs`.

**Where the CRDT runs.** Only the page's editor decodes the document. On the web it is a wasm
chunk of its own (`areas::canvas`, chunk `canvas`), loaded when the Notes tab first opens, so the
app's first visit doesn't grow by `yrs`. Measured on the release bundle of this change (CI web-size
job): the `canvas` chunk is 243,842 B (about 104 kB gzip -9), and a signed-in first visit grew by
26.0 kB gzip -9 (the tab, the backend calls and the stylesheet, no CRDT). The client core keeps a channel's updates as opaque bytes
in its encrypted store (`teamcraft-core::canvas`, `canvas/{conversation}` next to the bookmarks)
and never reads them; the editor merges them (`merge_updates_v1`, lossless, also for updates that
still wait for others) and hands the merge back when the list grows beyond 32 updates, which the
core takes only if no update arrived meanwhile. The editor always brings its document up to the
whole set of updates merged into one: applied one by one out of order, yrs 0.28 left some waiting
for predecessors that had arrived and two devices showed different pages (a randomized test in
`canvas.rs` found it; with the merged set they agree).

**Transport: a hidden message.** An edit is a `canvas` message (`MessageContent::Canvas { update,
is_snapshot }`), encrypted with the channel's content key and signed by the sending device like
any message (§4.4), sent through the outbox, delivered live through the gateway. The server sees an
ordinary message of the channel: sender, device, time, size; never urgent, nothing that says it is a
page, and mentions only when the edit mentions somebody (below). Clients don't list it and it counts as nothing unread (like reactions,
pins and bookmarks). The editor applies an edit at once and sends the edits of a burst of typing
as one update: after 600 ms without typing, at most 2 s after the first. An edit not sent yet when
the app is killed in that moment is lost; once handed to the core it is in the outbox and goes out
when the device is back online, and the page shows it after a reload.

**Snapshots.** Every 50th update (counted per device since the last snapshot it saw) the editor
that sends the next edit sends the whole page instead (`is_snapshot`): the document built afresh
from all updates, without the text deleted from it, only when no update it depends on is missing,
only from a device that holds the channel's history back to its start (`older_history` complete),
and only up to 512 KiB (with base64 and encryption below the server's 1 MiB per message). A larger
page sends none until snapshots move to attachments.

**History access.** The updates are messages, so the page follows the history rules of §4.3: a
member added with full history reads every update; a member added from the join on reads the
updates sent after the join, and the page as a whole from the next snapshot on. Decision: the page
is the channel's present, like its topic and bookmarks, so a later member gets its current text
with the next snapshot; text deleted before that never reaches them, because a snapshot carries no
deleted text. Retention deletes old update messages like any others; a device that hadn't read them
then relies on a snapshot sent since.

**A device catching up.** A device holds only the history it read (§9). While the Notes tab is
open, the device reads the channel's older history a page at a time (at most 20 pages per opening),
since the page's updates are in it; the page shows what it has meanwhile and says that earlier
changes are loading.

**Who may edit.** Editing needs the right to post (`create_post`, `Conversation::can_post`; not in
an archived channel): the server refuses the message of anybody else, the editor is read-only for
them, and the core refuses to keep or send an edit for them. A malicious server can't forge or
change edits (it holds no content key, and edits are signed); like any message it could withhold
some, and the page then lacks them until they arrive.

**Version history (issue #1245).** Each device builds the page's history from the updates it
holds; nothing about it reaches the server, which sees the edits as the messages they always were.
With every update the core keeps who sent it and when (`CanvasOrigin`: the sender the message was
decrypted and verified for, the server's time of the message; an own edit has the device's time
until it is sent, then the server's). What an update changed is a Yjs snapshot of its own: per
client the clock it inserted up to, and the items it deleted (`teamcraft-client-api::canvas::history`,
`CanvasMark`). The page as it was at a time is the union of the changes of all updates up to that
time, rendered from a document that keeps deleted items (`skip_gc`) built from all updates. A union
per time, not a snapshot taken when an update arrives, so an older edit the device reads later from
the channel's history still lands in the versions it belongs to. Merging is lossless, so the updates
keep deleted text; a snapshot message has none for what it deleted, so the history is built with the
updates as they were sent first, compactions next and snapshots last (where two cover the same range
the merge keeps the first). The editor shows the versions per author and stretch of editing (edits of
one author at most 5 minutes apart, a version spanning at most 30 minutes), newest first, read-only.
"Restore" makes the current page that version again as one ordinary edit on top: blocks keep their
IDs and only their changed text is replaced, so typing elsewhere meanwhile survives and the restore
is itself a version. When the editor compacts the core's list it hands over the marks of the merged
updates with it (`compact_canvas(…, history)`), coalesced; the core keeps them with the page,
encrypted in its store like the updates, and at most 300 versions (older ones fold into the next:
their changes stay in every later version, only their entry goes). A device has the versions of the
updates it holds: one that joined later or was added from the join on starts at the first update or
snapshot it got; updates kept before this history existed are the base of every version.

**Who has the page open (issue #1456).** While a page is open, the editor says so to the other
members connected at that moment, with where its caret is: a word (`CanvasPresence`: a counter,
the page, open or closed, and the caret as block ID and UTF-16 offsets) that goes out when the page
opens, when the caret moves (at most once a second), every 20 s while the window is visible, at once
when another device appears, and as "closed" when the page is left. The core seals it with the
channel's current content key and signs it with the device key (`teamcraft-crypto::ephemeral`), bound
to conversation, sender user and device like a message (§4.4), under associated-data and signature
labels of its own, so a word never opens as a message nor a message as a word. It travels in a
`canvas_presence` gateway frame that the server relays to the other members connected now, unnumbered
and unbuffered like typing, naming the connection's device as sender, and keeps nothing
(docs/gateway.md). A receiving device opens it with any key of its ring and the sender device's key
from its verified certificate, checks the page ID and block ID against the rules, and keeps it in
memory only; a device it hears nothing from runs out after 50 s.

What the server learns is what typing tells it: that a member's device sends small frames into a
channel, how often and when (a burst of caret moves looks like typing). It learns neither that they
are about notes, nor which page, nor where the caret is; it never sees a page ID or block ID. Who
learns what among members: every member's device connected at the time learns which other members
have which page open and where their caret is, also members who can only read. The setting "Show when
I'm typing" covers it: with it off, a device sends no word (it still shows the others).

What a malicious server can do: withhold words (the page then shows nobody, or somebody for up to
50 s after they left), and replay a word it saw. A replay of a word older than the newest one a
device heard from that sender is dropped (the counter only grows); a word replayed after the
receiver forgot the sender shows them where they were for at most 50 s. It can't forge or change a
word, move it to another channel or attribute it to another device. A malicious member can say
anything about their own device (any page, any block, any offsets: the editor clamps the caret to the
block's text and draws nothing for an unknown block) and nothing in anybody else's name; at most 512
other devices are remembered at once.

The line under the toolbar shows the avatars and names of the others who have the page open, and
names the members whose edits arrived in the last two minutes without having it open (a phone, a
client from before presence) as editing. The carets are thin bars in the hue of each member's
avatar, with their name.

**Mentions (issue #2361).** A mention is an inline object in the sense above: the text `@Name` with
a `mention` attribute holding the user's ID in decimal; a version that doesn't know the attribute
shows the text. A value that is no ID is plain text. The editor's `@` opens a picker of the
channel's members (never the user); the picked one goes in as the mention and a plain space after
it, and Backspace takes the whole mention; on the phones deleting any part of it does. With the next
edit the editor names the people it mentioned with the picker since its last edit and who are still on
the page (`mentions` of the `canvas` message, inside the ciphertext), each once per block for as long
as the page stays open: taking a mention out and picking the same member again in that block, or any
further edit around it, notifies nobody again. The core keeps only channel members other than the user,
each once, up to the mentions a message may name, and the outbox hands them to the server as
`mentioned_user_ids`, which a snapshot never carries (an edit that mentions somebody is never sent as
a snapshot; the snapshot waits for the next edit). The outbox leaves out who is no longer in the
device's member list when the edit goes out, and the server refuses a list with anybody outside the
conversation. An undo, a redo or a restore that brings a mention
back names nobody: it never went through the picker. What the server learns is what it learns of
any message that mentions people: a list of members' IDs on a message of the channel. It still
doesn't learn that the message is a page edit, nor which page or where on it.

Who can notify somebody this way is who can with a message: a member who may post in the conversation,
since a page edit is a message there, and only its other members. A receiving device believes the list
inside the signed ciphertext, never the server's: the edit decrypted with the conversation's key and is
signed by a device of the member it names as its sender. It doesn't check that the mention is on the
page (the core that decides about a notification doesn't read the CRDT), so a changed client can
notify a member with an edit that shows no mention, as it can with a message, and as often as the
server's limit on messages lets it. A page edit
that names the user (not their own, not a snapshot, on a page ID that keeps the rules) notifies as
"Anna mentioned you in the notes" with the conversation as the title: by the push preview on the phones
and the web (`PreviewGap::MentionedInNotes`, never the page's text), and on desktop and web from the
device's record of such edits (`canvas::page_mentions`, the newest 50 in the encrypted store),
under the policy of a message that mentions the user (mutes, quiet hours, do-not-disturb, level). A
tap opens the notes on that page, scrolled to the user's first mention. For everybody else a page
edit stays hidden, as before. It doesn't count towards the channel's unread mentions yet.

The phones show the page without a caret, and take part in presence all the same: while
a page is shown and the app is in the foreground, the app asks the core every 10 s and whenever
something changed (`teamcraft-ffi::canvas`, `canvas_presence`). The core answers who else has the
page open and who edited it lately, the same line as above with avatars and names, and says "open"
when it is due by the editor's rules without the caret (`CanvasPresencePacer`): when the page opens,
every 20 s, and as soon as another device appears, never twice within a second. Leaving the page,
closing the sheet or going to the background says "closed" (`leave_canvas_page`). It is the same
sealed word over the same frame, so nothing about the protocol or what the server learns changes,
and "Show when I'm typing" covers it on the phones too.

**On the phones (issues #1456, #2361).** Android and iOS show a conversation's pages (its menu,
"Notes"): `teamcraft-ffi::canvas` reads the core's updates with the same document (`CanvasDoc`) and
hands the apps the blocks, their formatted runs, numbers of numbered items and file references, and
the list of further pages; the apps carry no CRDT of their own. A link reaches the apps only as a web address, and the apps check
it once more with the rule for messages. A file block opens from the channel's files the device
holds, like the desktop's, or says that the file isn't there. While a page is open the app reads the
channel's older history a page at a time, at most 20 per opening, as the editor does. A phone
doesn't tell its core which pages the list names (`note_canvas_pages`), so there every further
page counts as unlisted and shares the 50 places above: the store stays bounded, and a flood of
made-up page IDs can push out a real page that nobody edited lately, as on a device whose editor
never read the list.

**Editing on the phones (issue #2361).** The phones edit a page with the editor desktop and web run,
not one of their own: the rules every editor follows moved into
`teamcraft-client-api::canvas::PageEditor` (the own edits not sent yet, the edits of a burst of
typing merged into one update after 600 ms without typing and at most 2 s after the first, a
snapshot every 50th update by the rules above, compaction beyond 32 updates with the history of what
it merged, mentions) together with the typing rules (a prefix choosing a paragraph's kind, Enter,
Backspace at a block's start), and the desktop and web editor uses them from there. The app holds a
`CanvasPageEditor` per page it shows and hands it each edit (`teamcraft-ffi::canvas_edit`,
`canvas_edit`): typing in a block, Enter, Backspace at the start, a block's kind or check mark,
adding, moving and removing a block, undo and redo of the editor's own edits, restoring a version.
The editor itself lives on the core's thread for actions (its undo log can't move between
threads); at most 8 are kept, and one the app didn't close sends its waiting edits when it is let
go. The app calls `flush_canvas_edits` once typing paused, when it leaves the page and when it
goes to the background. A phone's text field holds the user's typing while the edit is on its way:
each edit names the text it started from, and the core makes the change from that text on the
block as it is (`CanvasDoc::type_onto`), so another member's typing in the same block meanwhile
stays and the change lands where its place moved to. Where the user may not post (or the
conversation is archived), the phone shows the page read-only and the core makes no edit.

The phones show the version history as desktop and web do (`canvas_versions`,
`canvas_version_page`): the versions this device holds, per author and stretch of editing, a
version read-only, and "Restore this version" as one ordinary edit on top. What the phones send is
what desktop and web send: `canvas` messages through the outbox. Nothing about the protocol or what
the server learns changes. After an `@` the phones offer the conversation's other members with the
composer's search; the app hands the core the picked member's ID and the place of the `@`
(`CanvasEdit::Mention`), and the core checks that they are another member, takes the name from its own
store and puts the mention in, so what goes out is what desktop and web send. Bold, italic,
strikethrough, code and links are the same attributes everywhere: the app names the selection
(`CanvasEdit::ToggleMark`, `SetLink`, `RemoveLink`) or, with only a caret, the formatting picked for
the text typed next (`marks` of `CanvasEdit::Type`), and the rules for both and for the link dialog are
in `teamcraft-client-api::canvas::format`, used by the desktop and web editor too. The core refuses a
link that isn't a web address (`http://`, `https://`) when it is set, not only when it is read. Text
typed right behind a link isn't linked. The phones don't offer adding or renaming pages or adding a
file yet; they keep what others wrote of each.

**DMs, group DMs and meeting chats (issue #2361).** Their notes are the channel's notes in every
respect above: the edits are hidden `canvas` messages of the conversation, encrypted with its
content key and signed like its messages, who may edit is who may post there (in a meeting's chat
that includes guests who may post), and the history rules of §4.3 decide which edits a later member
reads. The server never treated page edits by the conversation's kind (they are ordinary messages
to it), so nothing changes there, nor in what it learns. A mention notifies only members of the
conversation, as before. The notes to self and integration channels (logs) have no pages: nobody
shares the first, and the second is written by machines.

**Not in this step** (issue #2361): renaming the first page, dropping a deleted
page's updates from the store, uploading a file straight into a page, the notetaker writing its summary onto the meeting's page, "Pin to page", search
over pages, page management on the phones, a snapshot when a member joins, stopping the history read at the newest
snapshot, and not waking phones for page edits: today a page edit is a message like a reaction, so
a phone of a member whose level is "all" gets a push for it (docs/notifications.md, "Push routing").

### 4.12 Polls (issue #205)

A poll is a message like any other, and everything about it travels inside the ciphertext. The
server learns what it learns from any message (sender, device, time, size), never the question,
the options, who voted, or for what.

**Wire format.** Three encrypted messages, all signed by their sender's device like every message
(§4.4, "Sender signatures"):

| Message                         | Content                                                                                                                                                                                                         | Shown as                 |
|---------------------------------|-----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|--------------------------|
| The poll                        | a text message whose `meta.poll` holds question, options, `choice` (`single`, `multiple`), `voters` (`shown`, `hidden`), optionally `closes_at` (Unix ms) and `results` (`always`, `after_vote`, `after_close`) | the poll                 |
| `poll_vote { target, choices }` | the sender's choices by option position; none withdraws the vote                                                                                                                                                | hidden (like a reaction) |
| `poll_close { target }`         | ends the poll                                                                                                                                                                                                   | hidden                   |

`choice`, `voters` and `results` are wire enums with a catch-all: a mode of a newer version shows
the results of such a poll but takes no votes, an unknown `voters` names nobody, and an unknown
`results` shows counts only once the poll is closed. The poll never changes:
options are named by position, and an edit of the message replaces only the text versions before
polls show (below).

**Counting.** Every device counts for itself from the messages it holds
(`teamcraft-core::polls`), by the server's order of the messages, so devices that hold the same
messages show the same result whatever order they arrived in:

- each person's newest vote counts; a vote the poll doesn't take (an option it lacks, several for a
  single choice, a repeated option) is skipped and the earlier one stands; a replayed vote changes
  nothing, since only the newest per person counts and a duplicate client message ID is dropped
  (§4.4),
- the first `poll_close` by the poll's sender, or by a moderator or admin of the channel, closes
  it, and votes the server ordered after it don't count, also on devices that read them before the
  close; a close by anybody else changes nothing. "Moderator or admin" is judged by each device
  from the channel's signed role log it verified (§4.6.1, `ChannelRoleState::moderators`), never
  from the server's list of roles: a hostile server can't make somebody a moderator to end polls.
  A channel whose roles nobody signed yet, or whose log this device can't verify, has no
  moderators for this (the sender can still close). The role is the one the device holds when it
  counts, not the one at the close's server time: the log keeps the current snapshot only, so
  demoting a moderator also takes back their earlier closes, and promoting one makes their earlier
  closes count. The apps offer "Close poll" only to the sender and such moderators, and a modified
  client that sends a close anyway changes nothing anywhere,
- with `closes_at`, a vote counts only when the server took it at or before that time: the time in
  the vote's server ID (a Snowflake), so the server's clock decides, never a device's. Every device
  counts the same votes whatever its own clock says. A device shows the poll closed once its own
  clock passed the time or it holds an event of the poll the server took later; a clock running
  behind only lets the user send a vote that then doesn't count anywhere, and the vote's own server
  time closes the poll on that device too. The creator picks the time on their device; senders
  refuse a time that passed or lies more than `max_open_days` (365) ahead,
- a vote still in this device's outbox counts as the newest until the server orders it, unless the
  poll is closed. Votes and closes go through the outbox like reactions, so a vote made offline is
  sent later, once.

**Results after voting.** `results: after_vote` shows the counts to each person once they voted,
`after_close` once the poll is closed; both show them to everybody once it is closed. Until then
the core hands the UI no counts and no names, only how many voted and the user's own choice. Like
hidden voters this is a promise of the clients' display: every member's device holds every vote.

Receivers also bound what they count: a poll with fewer than 2 or more than 32 options, or a
question or option of more than 1000 characters, isn't taken as a poll (its text shows). Senders
keep to tighter limits (`PollLimits`: 12 options, 300 and 100 characters, a closing time at most 365
days ahead), which are instance settings (issue #2120): the admin console's "Limits" (`max_poll_options`,
`max_poll_question_chars`, `max_poll_option_chars`, `max_poll_open_days`; file `[limits]`) cut to what receivers
count (32 options, 1000 characters, 3650 days). The server hands them to the apps in `GET /api/v1/me`
(`poll_limits`), which keep the last ones they read and use the defaults for an older server; a change
reaches an app with its next sync, and a poll sent under the old limits still counts everywhere.

**Who may send a poll.** The channel permission `create_poll` (admin.md, permission scheme) is
granted to guests and members by default, as before it existed; admins can take it from guests
or from members, and a channel can take it away from its members and guests like `create_post`. A server
can't see what a message is, so it can't refuse the poll: the apps don't offer it (the attach menu, `/poll`, the
phone sheets) where the server's `my_permissions` lacks it, and nothing more is enforced. A modified
client of a member without it still sends a poll that others count; receivers ignoring such polls
needs each receiver to know the sender's permissions, which only the server's word gives today.

**What "hidden voters" means, and why it isn't anonymous.** With `voters: hidden` the poll shows
only counts and the user's own choice; the core leaves the names out of what it hands the UI. That
is a promise of the clients' display, not anonymity, and the app says so ("Hide who voted": "It
isn't anonymous: every member's app still receives each vote with its sender"):

| Who                                    | Learns about a hidden poll                                                                                                                                                                                         |
|----------------------------------------|--------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| Any member (its device)                | who voted for what: each vote is a message to the whole conversation, signed by the voter's device. A modified client, a debug export of the local store, or watching the counts change as a vote arrives shows it |
| The poll's creator                     | the same as any member, nothing more                                                                                                                                                                               |
| A member added later with full history | the same, from the history                                                                                                                                                                                         |
| The server                             | that the voter sent some message to the conversation at that time (votes look like any message), not that it is a vote, for which poll, or what                                                                    |
| Someone removed before the vote        | nothing (§4.2)                                                                                                                                                                                                     |

Real anonymity towards other members needs votes that don't carry the voter's identity, while
MLS and the sender signatures authenticate every message by its sender. Anonymous polls (§4.12.1)
take their votes out of MLS for that; the label "anonymous" belongs to them alone.

**Versions before polls.** The poll is a text message, so they show its text: the question, the
options as a list, and "Update TeamCraft to vote in this poll", in the sender's language. They don't
know `poll_vote` and `poll_close`: they keep each as a message of an unknown kind, which they list
as an empty message of its sender, and a notification of such a message (a DM, or a conversation
set to notify on every message) reads like that of a new message. A device that received votes
while on such a version keeps them as unknown after updating and doesn't count them; a device that
loads the history anew does.

**Not done yet:** a reminder before closing, exporting the results as text, receivers ignoring polls
of senders without `create_poll`, and keeping the role history so a moderator's close counts by the
role at its server time.

#### 4.12.1 Anonymous polls (issue #2121)

**What "anonymous" can mean here.** Every frame a device sends reaches the server over its signed-in
connection, so the server always knows which account sent it; and every MLS message names its
sender to every member (the sender's leaf in the MLS sender data, and the sender signature of
§4.4). No encoding of a vote inside an MLS message hides the voter from the other members. An
anonymous poll therefore makes a different trade than a hidden one:

- **Members, the poll's creator included, can't tell who voted for what.** Ballots don't travel
  through MLS: each is sealed under a key only the conversation's members hold and handed to a
  ballot box on the server, which gives members the ballots without their senders.
- **The server learns more than for any other poll:** that this message is an anonymous poll, its
  closing time, and which account handed in a ballot when, but not the choice, which it can't read.
- **The server and a member together can tell** who voted for what while the poll is open: the
  server knows whose ciphertext it is, the member can read it. When the poll closes, the server
  drops the link between ballots and voters, so from then on only its backups and logs could
  still tell.

That is the promise and its limit; the apps say both (below). Blind- or ring-signature schemes that
would hide the voter from the server too are not built (see "Rejected" below).

**Wire format.** The poll is a text message whose `meta.anonymous_poll` holds the poll's fields of
§4.12 (`question`, `options`, `choice`, `closes_at`), `voters: anonymous`, `results: after_close`,
and `ballot_key`: 32 random bytes (base64url) the creator's device draws for this poll alone. It is
deliberately not `meta.poll`: a version that knows polls but not anonymous ones would otherwise
take votes as signed `poll_vote` messages and give the voter away. Such versions, and those before
polls, show the message's text ("Update TeamCraft to vote in this poll"). A device ignores
`voters: anonymous` inside `meta.poll`, and `poll_vote`/`poll_close` messages naming an anonymous
poll: neither counts.

A ballot is `version (1) || nonce (24) || XChaCha20-Poly1305(ballot_key, choices)` with the
associated data `label("TeamCraft-v1 poll ballot") || version || conversation ID || the poll's client
message ID`
(`teamcraft-crypto::poll_ballot`). `choices` is a fixed-size 4-byte bitmap of the chosen option
positions (at most 32 options, §4.12), so every ballot of a poll has the same length whatever it
chooses. Only primitives the crate already uses for messages are involved: a random key, the AEAD,
a random nonce per ballot.

**The ballot box (server).** Keyed by the poll's server message ID:

| Request                                        | Who                                                | What the server does                                                                                                                            |
|------------------------------------------------|----------------------------------------------------|-------------------------------------------------------------------------------------------------------------------------------------------------|
| `PUT …/messages/{id}/ballot-box { closes_at }` | the poll's sender                                  | opens the box once; a second call changes nothing                                                                                               |
| `PUT …/messages/{id}/ballot-box/ballot`        | a member of the conversation                       | keeps this ballot as the caller's one ballot, replacing an earlier one; refused once closed                                                     |
| `DELETE …/messages/{id}/ballot-box/ballot`     | a member                                           | withdraws the caller's ballot while open                                                                                                        |
| `POST …/messages/{id}/ballot-box/close`        | the poll's sender, or who may delete others' posts | closes the box                                                                                                                                  |
| `GET …/messages/{id}/ballot-box`               | a member                                           | the number of ballots, whether closed, the caller's own ballot while open, and every ballot once closed, sorted by their bytes, without senders |

The box closes by itself at `closes_at` by the server's clock, like §4.12. Closing (by either way)
sets the box's `closed_at` and erases the voter of every ballot in the same transaction. Every
change sends the conversation's members a `ballot_box_changed` gateway event with the count and
whether it is closed; a device takes the count from the event and reads the box when the poll
first shows, when the event says it closed, and when the closing time passed on its clock. The
user's own choice made on another of their devices shows after the next read. Ballots are at most 64 bytes, one per account; deleting the conversation or the poll's
message by retention deletes its box.

**Counting (`teamcraft-core::polls`).** While open, a device shows the number of ballots and the
user's own choice (read from the caller's own ballot). Counts show only once the box is closed:
every ballot that opens under the poll's key, with the poll's associated data, and holds a vote
the poll takes (§4.12: options it has, one for a single choice) counts once; byte-identical
ballots count once; anything else is skipped. A ballot sealed for another poll or conversation
fails the associated data and doesn't count.

**Who learns what:**

| Who                               | Learns about an anonymous poll                                                                                             |
|-----------------------------------|----------------------------------------------------------------------------------------------------------------------------|
| Any member, the creator included  | the question, how many voted (and when the count moved), the results once closed; not who chose what                       |
| The server                        | that the message is an anonymous poll, its closing time, which account handed in or withdrew a ballot when; not the choice |
| The server together with a member | who chose what, while the poll is open; after closing only from backups or logs                                            |
| Someone removed before the vote   | nothing new: the server refuses their ballot, and they don't get the ballots of a later poll they can't read               |

**What this does not protect against**, said in the design and in the app's help text:

- *Ballot stuffing with the server's help.* The server enforces one ballot per account. A hostile
  server could keep a member's replaced ballot, or let a removed member vote; members can't tell.
  It can't forge a ballot (it has no key) or change one (the AEAD fails), only keep or drop whole
  ballots, as it can drop any message.
- *Timing.* Members see the count move; in a small group, who was online when it moved suggests
  who voted, though not for what. Counts per option show only after closing, all at once.
- *The result itself.* If everybody chose the same option, everybody knows what each chose; with
  two voters, each knows the other's choice. The app doesn't hide results of small polls.
- *Coercion.* A voter can show their device to someone; nothing is receipt-free.

**What the app promises.** The creator picks "Anonymous" in the poll dialog, with the help text:
"Nobody in the conversation, you included, sees who voted for what. The server knows who voted,
not what. Results show when the poll closes." The poll shows "Anonymous" next to the closing
time. Opening the box, ballots and the close go through the queue of pending actions (issue
#159), not the outbox: made offline, they are kept across a restart and sent once back, the newest
ballot of a poll replacing an older one still waiting; a ballot waits while the poll has no server
ID yet or its box isn't open, and one the server refuses (the poll closed meanwhile) shows as a
toast and the poll shows the server's state again. A ballot is sealed only when it is sent.

**Rejected.**

- *Votes sealed to the creator,* who counts and posts the result: the creator learns every vote,
  members see who voted, and the result rests on the creator's word. Not anonymous.
- *Blind-signature tokens* (one token per member, signed blindly by the creator's device, so a
  ballot proves it is a member's one vote without naming the member) would make stuffing visible
  without trusting the server, but need the creator's device online to issue tokens, still need the
  ballot box to hide senders from members, and a blind signature (RFC 9474) or VOPRF (RFC 9497)
  crate the project has not reviewed; the Rust implementations of RFC 9474 are not audited, and a
  VOPRF token only its issuer can check. A later step if stuffing turns out to matter.
- *Linkable ring signatures* would hide the voter from the server too, but no audited Rust crate
  implements them, and security.md rules out a construction of our own.

### 4.13 Custom emoji (issue #207)

A workspace has its own emoji, small pictures named `:shortcode:` that admins add (admin.md §3.11)
and everybody uses in messages and reactions.

**Decision: workspace assets, not encrypted.** The pictures lie unencrypted in object storage, like
the organization's call backgrounds (§8.1) and space pictures (§4.4), and the server hands download
URLs to signed-in people only. Encrypting them would protect them from the server operator alone:
everybody in the workspace, guests in shared channels too, has to see them, so a key would go to
every account and need a rotation for every leaver, for pictures that are about as sensitive as a
space's picture. The admin console says the operator can see them. An instance setting for
encrypted pictures (`custom_emoji_assets = encrypted`), with a set key shared like the workspace's
other keys, is left for later in #207.

**Integrity: signed by an admin.** What makes a picture count is a signature, not the server:

- An admin's device signs the emoji's document (shortcode, SHA-256 and format of the picture, when it
  was signed, and the version of the verified roster the device held) as an entry of no log, `WorkspaceLog::CustomEmoji` (crypto crate), with its device key
  and certificate, like a channel's signed deletion. A new name is a new document over the same
  picture.
- Every device verifies the server's list against its own verified roster: the signer must be an
  owner or admin of the roster now, or have been one in a tenure of the admin history (§4.6.1) that
  covers the roster version the document names, so a former admin's emoji stay; what they sign
  after their demotion is refused by every device that followed it (below). A document that doesn't verify is left out; the server's copies of the
  name and hash are ignored.
- A picture is kept only when its SHA-256 is the one the verified document names.

**Former admins (issue #2290).** A document's signing time and roster version are the signer's
word. A demoted admin who is still a member keeps a valid device key and can sign a new document
that names a time or roster version inside their old tenure; before #2290 only the server's role
check on the save stopped that. What they can't choose is what each device saw, and when:

- *The ledger.* Each device keeps, locally (never signed, never sent), the documents it accepted, by
  the SHA-256 of their signed payload, one ledger for emoji and one for sticker packs (at most 4096
  each, the oldest go first), and the roster version it had verified when it began keeping them.
- *Admins now count.* A document signed by an owner or admin of the device's verified roster counts
  and is noted in the ledger.
- *Former admins count only for what the device held.* A document that verifies only through a past
  tenure counts if the device held it already, that is, accepted it while the signer was an admin.
  One first seen after a demotion this device followed (the demoting roster is newer than the
  ledger's start) is refused, whatever time or version it names. An admin of the roster now can
  sign it again (a rename does), and it counts.
- *The roster version.* Every app names the roster version it held (`roster_version`); a tenure
  covers it when the roster that began the tenure is at or before it and the demoting roster after
  it. Documents without it (from apps before #2290) are judged by `signed_at_ms` as before. The
  version decides only where the ledger can't: an unmodified app of a demoted admin names a roster
  that no longer lists them, so even a device without a ledger refuses it. `signed_at_ms` is for
  display and for ordering two documents of one name.
- *Tenures from before.* A device's admin history notes the roster version that began each tenure
  from #2290 on; a tenure recorded earlier has only its end.

**What it does not stop.** A device that began its ledger after a demotion (new, or updated to
#2290 after it) has nothing to compare with: it accepts the past-tenure documents the server lists,
judged by the roster version they name or, without one, their signing time, as before. A demoted
admin with a modified app and a compromised server that keeps their save can show such devices new
pictures; devices that followed the demotion don't draw them. A legitimate document a device first
sees only after the demotion (it was offline across the tenure's end) is refused there too, until an
admin signs it again.

The server checks what it can without trusting anybody: the picture (a still PNG or WebP within the
size and side limits, read from its header, the same check the apps run), the name, that the
document names this picture and that its signature claims the caller as signer. Deleting needs no
signature: a server can always withhold an emoji, and a deleted one just leaves the list.

**What the server sees.** Names and pictures of the set, who added them, and when devices fetch
them. Which emoji a message or reaction uses is inside the ciphertext only: the text keeps the
`:shortcode:`, `meta.custom_emoji` names each emoji it uses with its picture's hash (an edit carries
the ones it adds), and a reaction's `emoji` is the `:shortcode:` with the hash in `custom`. Devices
read the whole set when the app first needs it (the picker, the `:` suggestions, a message with a
picture the device lacks), at most once a minute and again after the gateway said the set or the
roster changed, and download all its pictures, a round at a time, never one because a message on
screen uses it. Fetches tell the server when a device needed the set, not which message used which
emoji; the storage host learns that a device read the set.

**Old messages and old apps.** A message shows the picture whose hash it names, as long as the
device holds it: pictures stay on the device after their emoji is renamed or deleted (those of the
set and up to 200 more), so earlier messages look the same. A device without the picture (new, or
the emoji was deleted before it fetched it) shows the `:shortcode:` text, and so do apps that don't
know custom emoji: older versions. The Android and iOS apps show them too: the same core verifies
the set and keeps the pictures (`teamcraft-ffi`'s `custom_emoji`), the apps draw them in message
text and reactions, list them in the reaction menu and the `:` suggestions, and cannot add, rename
or delete emoji (the admin console is on desktop and web).

**Accepted risks.** A compromised server can withhold emoji, serve a renamed emoji's older document
(its old name) or a deleted emoji's last one (it shows again): everything it can show was signed by
an admin of the roster at the time. A server that withholds an admin's demotion lets that admin add
emoji until the roster moves on, as for every admin action (admin.md §2.3, freshness); emoji don't
wait for a fresh roster, since they change no membership and no history.

### 4.14 Stickers (issue #2132)

Sticker packs reuse the custom emoji model (§4.13) for pictures and their integrity, and the poll
model (§4.12) for what a message carries.

**Pictures: workspace assets, not encrypted**, for the reasons of §4.13. They lie unencrypted in
object storage keyed by their SHA-256 (`POST /sticker-pictures`, `GET /sticker-pictures/{sha256}/download`),
and the server hands download URLs to signed-in people only. The server checks each upload as for
emoji: a still PNG or WebP within the size and side limits, read from its header.

**A pack is one signed document.** An admin's device signs the whole pack, `StickerPackDocument`:
the pack's key (16 random bytes chosen by the device that creates it, so the document names its pack
before the server has seen it), a version (1, then one more per change), the name, and per sticker,
in order, a name (unique in the pack), an alt text and the picture's SHA-256 and format, and when it
was signed with the roster version the device held (§4.13, "Bound to a roster version"). It is an
entry of no log, `WorkspaceLog::StickerPack` (crypto crate), signed with the
device key and certificate like an emoji's document; the log kind is part of the signed data, so an
emoji's document can't pass for a pack or the other way round, and the signed version is the
document's own. A rename, reorder, edit or removal is the next version of the whole document, so a
server can't mix stickers of two versions.

- Every device verifies the server's list against its own verified roster, exactly as for emoji:
  the signer must be an owner or admin of the roster now, or have been one in a tenure of the admin
  history (the version the document names, or its signing time without one) that this device's
  ledger admits (§4.13, "Former admins"). A document that doesn't verify, or breaks the document's
  rules (names, alt texts, at most 500 stickers), is left out; the server's copies of name and
  version are ignored.
- Of the versions listed for one pack key, the highest that verifies counts.
- A picture is kept only when its SHA-256 is one a verified document names.

The server checks what it can without trusting anybody: the document's rules within the instance's
limits, that every picture it names is uploaded with that format, that the pack key in the path is
the document's, that the version is higher than the one it holds (`409 sticker_pack_stale`
otherwise; the admin's device reads the packs again and signs its change on top of the newer version
once more), and that the signature claims the caller as signer. Deleting a pack needs no signature:
a server can always withhold one.

**Sending.** A sticker is a text message whose `meta.sticker` names it inside the ciphertext (pack
key, sticker name, alt text and picture hash, as when sent), and whose text is a fallback the
sender's app writes in its language (`[Sticker: alt text]`). Older versions, push previews, search
and devices without the picture show that text; a reply quotes it and a forward carries it (a
forward is the text, not the sticker). Receivers show the picture whose hash the message names, if
they hold it verified; the alt text is its accessible name. A member can send any hash with any alt
text, but a device only ever draws pictures an admin's signed pack named, so a member can't make
others see a picture of their own.

**What the server sees.** The packs' names, stickers and pictures, who saved them and when devices
fetch them. Which sticker a message sends is inside the ciphertext only. Devices read the packs when
the app first needs them (the picker, the sticker sheet, the admin console, a sticker whose picture
the device lacks), at most once a minute and again after the gateway said the packs or the roster
changed, and download every picture of the packs a round at a time, never one because a message on
screen uses it.

**Old messages.** As for emoji, pictures stay on the device by hash after their sticker or pack is
gone (those of the packs and up to 200 more), so earlier messages look the same; a device without
the picture shows the fallback text.

**Accepted risks.** Those of §4.13: a compromised server can withhold packs or stickers, serve an
older version of a pack (renamed or removed stickers again) or a deleted pack's last one, all of it
signed by an admin of the roster at the time; a server withholding an admin's demotion lets them
save packs until the roster moves on.

### 4.15 Calendars (issue #2546)

**Status: crypto and groups implemented** (`teamcraft-crypto`'s `calendar` module, `mls` for the
protection commits, `teamcraft-core`'s `client/space_members.rs`); storage, sync and the apps follow
(#2547 and later). The design and its decisions are [docs/calendar.md](calendar.md) §5; this section is
what the code does.

**Keys.** A personal calendar has its own key ring (`CalendarKeyRing`) in the key bag (plaintext
version 3 adds the calendars' rings next to the conversations'; versions 1 and 2 still open). A rotation
adds a key and re-seals nothing; new objects and edits use the current key. All team calendars of a
space are sealed with the current content key of the space's one **members group**: a conversation of
kind `space_members` whose MLS group is anchored (§4.6.5) with kind `space_members { space_id }`, its
properties naming the space and an empty name. Such a group never turns strict and is never renamed or
moved.

**Objects.** An event, task or occurrence override is padded to a size bucket (a length prefix and zeros
inside the AEAD: powers of two from 256 bytes up to 16 KiB, then steps of 16 KiB) and sealed with
XChaCha20-Poly1305 under a random 192-bit nonce. The associated data (label
`TeamCraft-v1 calendar object`) binds the calendar, the event ID, the occurrence key of an override,
the entry kind (event or task; none for a deletion), live or deleted, the revision the write was based
on, the protection (`encrypted`) and the protection counter the writer saw, the content key ID and the
group epoch (team calendars only), and the writing user and device. The writing device signs
`len(aad) ‖ aad ‖ nonce ‖ ciphertext` (label `TeamCraft-v1 calendar object signature`). A deletion is
the same envelope in the deleted state with an empty body: a signed tombstone.

- *Which revision is bound.* The server numbers a write after it is sealed, so the envelope binds the
  revision the write was based on (the request's `base_revision`). Along one object's history it only
  grows; a device keeps the highest it accepted per object and refuses a lower one (`check_revision`),
  also a live object served again after its tombstone. The server's revision must be above it.
- *Occurrence keys.* An override is stored under its event with an opaque key: base64url of
  HMAC-SHA256 under the series' own secret over the calendar, the event and the `RECURRENCE-ID`
  (label `TeamCraft-v1 calendar occurrence key`). The secret is random per series and sealed inside
  the series object, so it survives key rotations and every reader of the series has it. The override
  carries its `RECURRENCE-ID` sealed; opening checks it derives to the key the server filed it under,
  so an override can't be moved to another event or occurrence. A removed member who kept a series'
  secret can only test whether a guessed occurrence of an event it could already read has an override.
  The secret never rotates: a removed member who kept it can still map future override keys of series
  it knew to their dates (which occurrences were changed), never read them.
- *Sync position.* Besides the base revision the envelope binds how far the writer had synced the
  calendar (its sync token's change number, never below the base). A write's position is the later of
  the two; for a new object (base 0) it is the only sign of when it was written. The server's revision
  must be above it.
- *Writers* (`judge_team_writer`, review 2 of #2544). The key must have been the group's key in the
  epoch the object claims (the epochs the reading device recorded for it), and the writer's device a
  member then (the epochs it noted from the commits it verified): else the object is refused. A write
  at or after the first position sealed under a later key was made after its key was replaced: refused
  from a device removed since, marked `StaleKey` from anybody else. An object this device first sees
  only after the writer's removal is at most `StaleKey`, whatever position it claims. A writer this
  device never saw in the group (one who left before it joined), or a key whose epochs it doesn't
  know, makes the object `UnverifiableAuthor`: shown with "author no longer verifiable", never
  dropped, as the signature still proves which device wrote it. A key the reading device already
  held when it joined (shared with the history) may be older than the join, so it counts from epoch
  0, or a joiner refused everything written in the group's first epochs; but only the key that was
  the group's current key at the join (the first current key the device took: the members' bundle,
  its rejoin's or external commit's epoch key, the founding key; recorded with the key history)
  counts on after the join, up to the next key. Every other key it had at the join was replaced
  before and counts only for epochs before the join. Personal calendars
  (`judge_personal_writer`): a device on the owner's signed device list; an unlisted one is refused, a
  revoked one follows the same rules as a removed member's.

**Protection.** A personal calendar's switch is a record one of the owner's devices signs (label
`TeamCraft-v1 calendar protection switch`): calendar, owner, protection, counter, signing time. Devices
keep the highest counter they saw and refuse a lower one, and the same counter with the other
protection. A team calendar's protection is a group context extension of the members group, type
**`0xF7C2`** (after `0xF7C0` and `0xF7C1`): the sorted list of the space's calendars with their
protection and counter, required of every leaf of a members group. Only a commit with one group context
extensions proposal changes it, carrying a signed change (`TCCP` and the change in the authenticated
data; label `TeamCraft-v1 calendar protection change`) for the next counter, signed for an epoch at most
32 before, naming the workspace policy version the signer judged by, the roster version the signer
held and the signer's clock (shown only). Members accept a switch to `server_readable` from any member
of the group the roster vouches for as no guest at that version (calendar.md §5.1, product decision):
on that roster, or on a newer one that still vouches for them; a newer one that doesn't can't tell, so
the device asks to be added back instead of refusing (no fork). A switch back to `encrypted` takes a
workspace owner or admin of the verified roster at that version (space admins are no signed facts,
§4.6; judged on that roster, or on a newer one by the admin tenures the device recorded, so an admin
demoted a moment ago counts for what they signed before on every member alike), or the member the
context names as having made it readable. The context entry keeps that member and the signed time while
readable, so every member shows who made it readable and when; a member holding an older roster reads
it first. And, for `server_readable`, the policy allows it: judged by a member holding exactly that
version; one holding an older one (or none) reads the policy first; one holding a newer one takes the
signer's judgement, since what goes to the server follows the policy in force anyway. Switching back to
`encrypted` needs no policy. A real refusal leaves the device in its epoch. The app reads the roster and
the policy before it processes such a commit (`calendar_protection_change_of`): a member that still
can't judge it gets `CalendarRosterNeeded` / `CalendarPolicyNeeded`, not a refusal, and asks to be added
back like a strict channel's member that can't judge (§4.6.2), since the commit can't be processed
twice. Plaintext goes to the server only while the context says `server_readable` **and** the policy in
force allows it.

**Whole-team calendars** (calendar.md §4.2a). Kind `workspace`, sealed and signed exactly like team
calendars, in the instance's one members group: a conversation of kind `workspace_members` without a
space, anchored as `AnchorKind::WorkspaceMembers`. Its members are the workspace's non-guest members;
joiners self-add with full history and are committed only for users the signed roster vouches for,
leavers and new guests are removed by owners' and admins' devices in the leaver run. A calendar's
anchor names the scope (`Space(space)` or `Workspace`) instead of only a space; for `Workspace` the
reader requires its signer to be an owner or admin of the verified roster (the roster carries
workspace roles). Protection changes in that group follow the team rules
(workspace owner or admin, policy).

**Shared personal calendars** (calendar.md §5.4, which has the rules and their reasons; #2565). The owner's
device founds one group per shared calendar: a conversation of kind `calendar_share`, anchored as
`AnchorKind::CalendarShare { calendar_id }` with the owner as founder. Its context holds, from epoch 0 and
required of every leaf, the extension **`0xF7C4`** (`ShareAccess`):

- the owner's `SignedShareAccessList` (label `TeamCraft-v1 calendar share access`), verified under the
  identity key the anchor's founding names: conversation, calendar, counter, the epoch it was signed for,
  whether the earlier history is sealed again, the grants (user, identity key, level, first epoch) and the
  former editors (user, first epoch without the right), both sorted;
- the **ended grants**: users whose grant a signed removal ended since, with the epoch.

A new list is a commit with one group context extensions proposal and the list in the authenticated data
(`TCCS`), made by the owner's device that signed it. Members take it only with the next counter, signed
for exactly the current epoch, and only if it is what the current state and its grants lead to
(`ShareAccess::next_list`): starts of new grants, former editors and the sealed history can't be told
otherwise. A signed removal of a person carries a second proposal in the same commit that adds the ended
grant; members compute the context themselves and compare. Everything else that would change the context
is refused, so such a group is never renamed, turned strict or made readable by the server.
`ShareAccess::writer_standing` and `judge_share_writer` decide from this state alone whether an entry's
writer could edit in the epoch it names, on top of `judge_team_writer`.

A calendar offered to everyone in the team uses the same list and rules. That it is offered, at which
level, and who came in through the offer are the owner's records in the account data (§6.4); the server
only passes requests on. An owner's device grants one only to a member the signed roster vouches for and
only while its own record says that the calendar is offered.

**Edit rule** (calendar.md §4.2b, D6). The anchor also carries the calendar's edit rule (`everyone` or
`creator_and_admins`), so changing it is a signed re-anchoring. Every entry names its creator inside the
sealed, signed payload; under `creator_and_admins` a reader refuses a revision whose writer is neither
that creator nor an owner or admin of its verified roster, and one that changes the creator it first
saw.

**Who confirms a switch** (calendar.md §5.1). Only the device that makes it; the others apply it with
a quiet line in the calendar (`CalendarView.protection_notice`: the new state and, for a team calendar,
the signer of the commit). A team calendar follows its epoch. A device applies a personal switch by
itself when the record carries the next counter and verifies against one of the owner's listed
devices; a lower counter stays refused. The highest counter and its state also go into the account
data (`calendar_protections`, merged by the higher counter), so they travel in the key bag of the
device-linking transfer: a linked device starts from the true latest state, device to device, and
refuses an older record the server serves. A device restored from a backup without another device
(`restored_without_link`, recorded at enrollment) only has a key bag the server handed out, possibly an
older one: the first time it sees a personal calendar readable it asks once
(`server_readable_unconfirmed`) and uploads no plaintext until the user keeps it readable.

**Membership.** The server makes the group on first need (`PUT /spaces/{id}/members-group`, also when
a team calendar is created) with every member of the space who isn't a guest, and keeps its list so by
a trigger on the space's members; the device whose request made it founds the encryption group. The
others join with a self-add asking for the full history; members commit it only for users the signed
roster vouches for (owners, admins, and people whose provider account the owners' apps noted, §3.1.4),
so a guest never gets in, and a member whose account isn't noted yet waits for it. Removals: a
workspace owner's or admin's device signs them for leavers (the leaver run lists the members groups
too), for deleted accounts and removals from all chats, and when it removes someone from the space or
makes them a guest; a member leaves on their own. It needs `manage_users` on the server and no place
in the group: from outside, the device posts the signed removal and a member commits it, in the order
of §4.6 (issue #2800). The server's refusals protect the list only; what counts for the keys is that
members commit removals signed by a workspace owner or admin of the roster. The person stays off the
server's list until a real change of their space role or account lists them again, and the server hands
no welcome to somebody off it.
When somebody else (a space admin) takes a person out of the space or makes them a guest, the server
drops their membership and tells the group; every workspace owner's or admin's device in the group
removes them by itself once two fresh member lists agree (the leftover check of §4.6), and lists them as
"removal pending" until then.

**Space-wide meetings** (docs/calendar.md §6.5). A meeting that invites everyone in a space is an
ordinary meeting with its own chat (founded by the organizer's device like any meeting chat), never
the members group. The server refuses it from an organizer who isn't a member of the space or is its
guest. Member devices show it only while the signed roster vouches for the organizer and (where the
device is in the members group) the organizer is a member of that group. The organizer's or a host's
device adds the space's joiners to the chat's group only when the signed roster vouches for them (and,
where it holds the members group, they are in it), never on the server's list alone; every member
device takes an add commit in such a chat only of somebody the roster vouches for, unless a verified
host or a signed admitter lets a guest in from the lobby. Somebody removed from the space or made its
guest is taken off the chat's list on the server, and every workspace owner's or admin's device in
the group removes them once two fresh member lists agree, as in the members group. So an outsider
can't pull a space into a group they control, and no guest gets in as one of the space.

**Founding and re-founding.** The device whose request made the members group founds it and publishes
its group information at once; the server keeps the first group information of epoch 0. A member
device that finds the group on the server with no group information and no commit (its maker crashed
before founding) founds it the same way on its next sync; a device whose own group lost (another's
information came first) drops it and asks to be let into the first. So there is never a second group.

**Team calendar anchor and personal names.** The device that creates a team calendar signs an anchor
right after the server made it (it names the calendar's ID): the calendar, its space, its members group,
the hash of its name and a version, raised with every rename (label `TeamCraft-v1 team calendar
anchor`, name hash `TeamCraft-v1 team calendar name`). Members keep a team calendar only while its
anchor verifies against what the server lists, is signed by a member the roster vouches for, and isn't
below the version they saw: the server can't invent a team calendar, move it to another space or group,
or rename it. A creation whose anchor didn't go up (a crash) is anchored by the creator's device later.
A personal calendar is created with an empty plain name; its name and colour are then sealed under its
own ring (label `TeamCraft-v1 calendar details`, padded like objects, bound to the calendar), so the
server never reads them. Only once the owner shares the calendar with other apps (switched to
server-readable, calendar.md §7.2) does their device also send its name in plain (`dav_name`) for the
calendar apps; it is dropped with the switch back to encrypted. The sealed details carry a version, raised with every change and bound with
the writing device in the associated data, and that device's signature (`TeamCraft-v1 calendar details
signature`): devices take them only from a device of the owner's signed device list (a removed device
that kept the ring key can't rename the calendar) and never at a lower version than they showed (the
server can't roll a rename back).

**Own removals.** A device notes the epochs of the devices its own commits added or removed as it does
for others' commits, so the remover refuses a removed member's late write too.

**Residual risks.** A fresh device can't detect a hidden object or an old revision served first (as for
messages). A space admin who isn't a workspace admin can't switch a team calendar's protection. After
their removals or demotions the person keeps getting the group's new keys until a workspace owner's or
admin's device in the group has seen two member lists without them: in a space with none online, until
one comes. The server's word that somebody left can make those devices remove them (availability, not
access): they come back by self-add once the server lists them again. A team calendar's anchor proves
a vouched member created or renamed it in that space; that the member was a space admin stays the
server's word.

**E-mail reminders (docs/calendar.md §8.2).** An e-mail reminder is sent by the server, because the
user's devices may all be off. For an entry of an end-to-end encrypted calendar the user's device
therefore registers, per reminder and occurrence, the send time and a minimal plain text: the
entry's title, start and end (or the days), place, the calendar's name as the user sees it, the
join link of a meeting, the user's time zone and app language. The server learns exactly that, for
the entries the user chose an e-mail reminder for and for the next occurrences only (30 days ahead,
at most 10 per entry), plus which calendar and event ID it belongs to; the recipient is always the
account's own address. Nothing else of the entry (description, invitees, other reminders) leaves the
device. App reminders stay device-local. The editor says so in one quiet line when "E-mail" is chosen
on an encrypted calendar. The signed policy `calendar_email_reminders` turns the feature off for a
workspace; the server then drops every waiting registration and refuses new ones.

## 5. Adding a device (Threema/WhatsApp style)

Two ways, the user picks whichever is convenient:

1. **Approve prompt:** the new device logs in via OIDC and shows a short code. Every other device of
   that user gets a prompt "New login on Firefox/Linux – code 471 902. Approve?". On approval the old
   device transfers the identity key and the key bag.
2. **QR code:** the device that can't scan shows a QR code, the phone scans it (like WhatsApp Web).
   A new computer shows its code to a signed-in phone; a new phone scans the code a signed-in
   computer shows for it (*Link a phone*). A new phone never shows a QR code (issue #998).

Transport for the transfer, modeled on Threema's connection rendezvous protocol. Threema implements it
in Rust (`libthreema`, module `d2d_rendezvous`, AGPL-3.0, compiled to WASM and exposed via UniFFI –
the same setup we use). Since TeamCraft is AGPL as well, we can reuse or port it:

- The QR code (or approval) carries a random 32-byte authentication key `AK`.
- Both devices run an X25519 handshake, keys derived from `AK` + ECDH (BLAKE2b / HKDF), traffic
  encrypted with ChaCha20-Poly1305, relayed by the server, which only sees ciphertext.
- In the code variant, the short code is checked by the user, so a server injecting itself is detected.

Implemented as (`teamcraft-crypto::rendezvous`, `teamcraft-core` linking):

- The new device draws `AK` and a relay ID and shows both (`tclink2:<id>:<AK>`; the digit is the
  protocol version, and a device refuses a code of another version when it is scanned, before any
  key leaves the existing device). It is the
  *initiator*; the existing device that scans is the *responder*.
- `hello` (responder → initiator): challenge + a commitment `SHA-256(label ‖ ephemeral key)`,
  sealed with `HKDF(AK, "…rendezvous responder auth")`; `auth_hello` (initiator → responder): the
  challenge back, its own challenge and ephemeral X25519 key, sealed with the initiator auth key;
  `auth`: the challenge back and the committed ephemeral key, which the initiator checks. Handshake
  messages carry a random 96-bit nonce, so scanning a code twice never reuses one.
- Low-order keys are refused (the X25519 result must be contributory). Transport keys per direction
  and a 32-byte path hash come from `HKDF(salt = both ephemeral keys, AK ‖ X25519 shared secret)`;
  frames are ChaCha20-Poly1305 with a per-direction counter nonce. The 6-digit short code is the path
  hash mod 10⁶.
- Why the commitment: if `AK` reaches the old device through the server (approval prompt), the
  server can run a handshake with each side. It has to send its key to the old device before that
  device reveals its own, and commit to its key towards the new device before seeing the new device's
  key, so it can't search for keys that make both codes equal; it matches by chance with 10⁻⁶.
- Not a port of libthreema's `d2d_rendezvous`: its path nomination isn't needed with one relay, and
  the construction above uses only primitives already in the crate. It still needs the security
  review security.md asks for.
- **Prompt on every device (the user's choice).** A scanned or typed code never involves the
  server beyond the relay: `AK` stays between the two devices. The new device offers a second way
  next to the QR code, a button "Ask my other devices". Only when the user taps it, the new device
  announces itself (`POST /device-links`, after it joined the relay) with name, platform and `AK`,
  which the server passes to the user's other devices as it would in the approve-prompt variant
  above. **This is the one step that gives the server `AK`**, and the screen says so. The gateway
  sends the request to every connected device of the user (unnumbered, never in the replay buffer,
  because it holds `AK`); a device that connects reads the open ones (`GET /device-links`). Every
  signed-in device (desktop, web, phones) shows a corner prompt. Name and platform are the new
  device's own claim and the prompt says so ("says it is …, not verified"). **The prompt never
  approves and never shows the verification code**: the user takes the request up (*Review*), which
  joins the relay as the responder, and types the code the *new* device shows; the core checks it
  (three wrong codes end the attempt), as for a scanned code. A failed join leaves the request
  listed, so the user can try again. The first device that joins the relay owns the request: the
  server closes it (`device_link_closed`, reason `claimed`) and the other prompts go, so approving on
  one device completes it everywhere. *Deny* closes the request and tells the waiting device
  (`rejected`), which stops. The request ends with the relay (the new device gave up or its
  lifetime, `rendezvous.ttl_secs`, ran out); prompts count the time left from when they arrived, so
  a wrong local clock changes nothing the server enforces. A server that invents a request or
  changes `AK` cannot complete a link: the handshake with the real new device would not produce the
  code the user types. Not yet: a notification on a backgrounded phone (needs a push for the
  request).
- **The code goes on the screen that can't scan (issue #998).** A phone is the device with the
  camera, so a new phone shows no QR code: it offers the prompt on the other devices (above, which
  works from a signed-in phone too) and *Scan code*. For the latter a signed-in computer or browser
  (*Link a new device*) draws `AK` and a relay ID and shows them as `tcjoin2:<id>:<AK>`: same
  payload and version, another prefix. Then the roles in the relay swap: the signed-in device joins
  first and is the *initiator*, the new phone that scans it is the *responder*; the handshake, the
  commitment and the short code are the same. The keys still go from the signed-in device to the new
  one, and the user still types the code the *new* device shows into the signed-in one, which checks
  it as for a scanned code. Each kind of code is refused by the side that must not scan it, before
  anything joins the relay (`LinkCodeForNewDevice` on a signed-in device, `LinkCodeForSignedInDevice`
  on a new one), so two devices never meet that both wait to send, or to receive, the keys. `AK` of
  a `tcjoin` code never reaches the server. A phone without camera access uses the prompt, which
  needs none; a computer that can't show a code to scan types the new computer's code. The server's
  `joined` answer names the relay's lifetime (`expires_in_secs`, absent from servers before 1.0.15);
  the device that shows a code counts it down and offers a fresh code when it ran out. A new phone
  whose wait ran out unasked starts a fresh one by itself and says so.
- **The browser on the same phone (issue #2783).** Somebody signed in to the web client in the
  phone's browser who then installs the app has no second device: the browser can't scan its own
  screen. The new app's link screen therefore offers *Approve in the browser*. It opens
  `https://<instance>/link#tclink2:<id>:<AK>` in the browser: the code it would show as a QR code
  (`LinkOffer::page_url`), the same kind, version, relay and `AK`, with no new protocol. `AK` is
  only in the fragment, which browsers never send to a server, never in a `Referer`; the server
  serves `/link` as any page of the web client. The app opens it in the user's default browser, not
  in a browser view inside the app, which doesn't share the browser's sign-in (Android: a plain
  `https` view intent; iOS: `UIApplication.open`). `/link` is never claimed by the apps' links
  (`/.well-known` files and the Android filter, app-links.md), so the app can't catch its own
  address; another app can't verify a domain it doesn't control, and on current Android an
  unverified https link goes to the default browser. The web client takes the fragment out of the
  address before anything else runs (`history.replaceState`): that fixes the tab's back stack and a
  reload, **not** the browser's global history, which may keep the visited address with its
  fragment (and with Chrome Sync upload it). What bounds that copy is the code itself: it works
  once (the relay closes after the link), for the relay's lifetime only, and only for a device
  signed in as the same user. The web client keeps the code in memory only and reads it as a scanned code (`LinkOffer::from_page_fragment`: only a
  new device's `tclink` code; a `tcjoin` code in a link is refused, since it would make the browser
  the device that receives keys). **Nothing is approved by opening the page:** the link dialog says
  that the app on this device asks (it can't name the app's device or platform: a scanned code
  carries only the relay ID and `AK`, and only the prompt variant tells the server a name; the name
  would be the app's own unverified claim anyway, so the short code is what identifies it), warns to go on only if the user just chose this in the app,
  and joins the relay only on *Continue*. From there it is the scanned-code flow: the user reads the
  short code in the app and types it in the browser, three wrong codes end the attempt, the relay's
  lifetime (`rendezvous.ttl_secs`) and its one-time use are the QR code's (a page opened again from
  a copy finds nobody waiting, `LinkPeerGone`). After the transfer the page offers *Back to the app*
  (`teamcraft://open/<host>/home`, no secret). A browser that isn't signed in drops the code; the
  user signs in there and starts again in the app. The way back into the app never carries a
  secret: the browser's *Open the app* (in *Link a new device*) only opens the app, which then sends
  its own code to the browser as above, because `teamcraft://` can be claimed by any app on Android
  and iOS. On iOS the app holds background time while the browser is in front, renewed each time it goes
  to the background during the link, since a suspended app would leave the browser waiting; a stay
  longer than iOS grants ends in the usual timeout (`LinkTimedOut`) and a fresh try. Residual risk,
  as for a QR code shown by somebody else: a page or message can lead the user to a link page with
  an attacker's code. The dialog's warning and the short code, which only the attacker's device
  shows, are what stop it; the attacker also has to be signed in as the same user for the relay to
  join them (`someone_else_cannot_take_over_the_relay`). A computer needs none of this: the new
  desktop app's code can be pasted into the browser's *Enter a code instead*.
- **Failures are visible, never a silent wait (issue #645).** The relay belongs to whoever joins
  first. A device that scans a code after the new device left its relay (the code's lifetime ran
  out, the new device slept or went offline) would otherwise open an empty relay and wait for nobody.
  So the responder looks at the server's `joined` answer: without the new device present it fails at
  once (`LinkPeerGone`, "show a new code and scan again"). It also gives the new device 30 s to answer
  each handshake step (`LinkTimedOut`). Text that is no link code (another QR code) is
  `LinkCodeInvalid`, and a code of another protocol version is `LinkVersionMismatch` ("update
  TeamCraft"). A new device whose relay ends unused reports `LinkCodeExpired` and offers "Try again"
  with a fresh code. The apps word these as typed failures (`FailureKind::Link`), and the new
  device's screen says to scan in TeamCraft, since the camera app alone can't use the code. Without
  another signed-in device, the screen points to the recovery passphrase or organization recovery
  (§6). None of this changes what crosses the relay or the server.
- The transfer carries the backup key and the encrypted key bag (and the protocol version). The new
  device checks that the bag opens with the backup key and answers with a sealed **receipt**
  (`received` or `rejected`); the existing device reports success only on `received`. After 20
  seconds without a receipt it sends the transfer frame again, at most twice (issue #2445): the
  same bytes under the same counter nonce, so nothing new is encrypted under that nonce, the new
  device opens whichever copy arrives first, and a copy that arrives as well is never read. A
  closed relay, or 60 seconds without a receipt after three sends, fail on the existing device, and
  the new device fails because the transfer never arrives (the relay closes when the existing
  device gives up); both say the keys did not arrive and offer to link again. A lost receipt makes
  the existing device report a failure although the new device has the keys; linking again is
  harmless. The wait for the receipt holds the relay, not the client
  (`LinkReceipt`, issue #415): the apps send the keys from their core loop and wait on a task of
  their own (web, desktop and the mobile engine alike), so syncing, sending and reading go on
  meanwhile, and the user's confirmation call answers with the outcome. Content keys the existing
  device learns in that window (up to 60 s after the key bag was snapshotted for the transfer)
  reach the new device like any other change: through the next key bag upload, which the new device
  merges when it syncs. Closing the dialog cancels the wait (the relay closes; the keys were sent
  already), and so does stopping the app. Before it
  sends `received`, the new device stores the backup key and the encrypted key bag in its local
  store, as a record next to the account protected the same way (§9; on the web the write is issued
  at once instead of after the batching delay). If the
  app stops before the account is stored, the next start finishes the enrollment with them, so the
  existing device's success is never a lie the user has to undo by linking again. The record goes
  with the account write that completes enrollment (one group of writes, §9.5), when the user
  cancels linking or signs out before the device is set up (with the pending device key pair, whose
  registration is then revoked, §3.2), or when it can't work any more (the key bag no longer opens,
  the record is unreadable, another account signed in). While it is there, the pending device key
  pair is never dropped for its age. The new device then enrolls (§3.2) and joins the user's
  groups on its own (§4.6, "A further device joins on its own"); where it can't yet, an existing
  member adds it when it comes online. It reads the history the key bag opens at once.

### 5.1 History on a new device (issue #888)

A new device shows each conversation complete from the start, in the server's order, also where it
can't read messages yet. A message whose content key (or whose sender device's signing key) hasn't
arrived is parked as before and stands in the conversation as a **placeholder**: a row at the
message's place built only from the envelope the server already sees (§4.4): sender user, server
message ID (order and time), client message ID and thread ID. Nothing new leaves the device and
nothing new is asked of the server: no plaintext length, kind or file name. The placeholder is a
local record only this device writes (`StoredMessage::maybe_unreadable`, never part of a message's
plaintext), so no message can make or fake one.

- **Unverified until read.** The sender, time and thread of a placeholder are the server's word.
  A server can put placeholders in a conversation (as it could always send ciphertext nobody can
  open), but never content: the row says only "Waiting for this message". Once the key arrives the
  message is decrypted and its signature checked against the sender device (§4.4); the result
  replaces the row under the same client message ID. Content that fails is never shown.
- **States.** *Waiting*: the key may still come, whenever one of the user's other devices or a
  member comes online; the device can't tell that it never will (the user's own phone may just be
  off), so it keeps waiting for `missing_key_give_up` (3 days). *Not available on this device*: that
  wait ran out (the upkeep decides it from a per-conversation record of the oldest wait, without
  reading messages until one is due), or the message is of a newer version (it stays parked and opens
  after an update). A key that turns up later still fills it in. History this device is not meant
  to get (from-join, guests, "Share history" off) never reaches it: the server doesn't hand it out
  (`sees_all_history`), so it makes no placeholders. *Failed*: the key is there, but the message
  doesn't decrypt or its signature is wrong or names another signer; it is no longer retried.
  Malformed, unsigned (refused by `accept_unsigned_messages`) or misdirected envelopes are dropped
  as before, with no row. The wait is counted on the local clock; a start ahead of now (a clock set
  back) counts as long ago, so a wrong clock never makes a wait endless.
- **Only the message itself.** A failure touches the row and the parked copy only when both are of
  the same server message: garbage the server re-delivers under a waiting message's client ID is
  dropped and doesn't discard the real ciphertext. Controls (edits, deletes, pins) whose target is
  still a placeholder wait like those for a target not here yet and apply once it is decrypted.
- **Not a cursor.** Placeholders don't count for the store's message edges (`edge_server_id`): the
  catch-up cursor, older history, the read position and the notification fallback ignore them, so a
  placeholder dated far ahead by the server can't make the device skip messages.
- **Getting the keys.** No new request protocol: the device asks the members to add it and members
  hand it the current key (§4.6, "A further device joins on its own"), and the user's other devices
  upload their key bags. Parked messages are tried again after every epoch change, every sender key
  learned and now also after a key bag merge, for the conversations whose key ring gained keys in
  it, so a key from the user's other device fills the rows at once. The apps show how far the conversations that had waiting messages have caught up
  ("3 of 5 conversations caught up"); it ends when none waits.
- **How much a new device reads.** The first sync takes the newest page of every conversation, then
  on phones and desktops the last three months in the background (at most 20,000 messages per
  conversation and 100,000 overall, the most recently active conversations first; settings:
  `HistoryBackfill`). The browser stops after the newest page, without the bar: it reads its whole
  store when it opens, and each conversation says "catching up" there. Older messages stay on the server and come a page at a time when the reader scrolls up to them. What the bar under the top
  bar counts is conversations, because the server keeps no message count. Reading ahead asks the
  server for nothing it wouldn't hand out anyway: `sees_all_history` still decides, retention still
  deletes, and a message without its key is a placeholder as above.
- **Elsewhere.** A placeholder may turn out to be a reaction, an edit or a delete (the server can't
  tell kinds apart, by design), so it counts as neither unread, nor a thread reply, nor the
  conversation's latest activity, notifies nothing, has no actions and isn't searched; a month with
  any placeholder isn't published as an index segment by this device. Desktop notifications count a placeholder as unseen, so one that fills in and is
  newer than everything seen notifies then, with its text; older history filling in stays quiet.
  A control decrypted in place of a placeholder makes its row go, as it would have been hidden.
- **Bounded.** A placeholder is one row like any message: the feed pages it like the others, and
  filling it is one write of that row, with no work proportional to the conversation. What the
  server can make a device keep is bounded per conversation (configurable): failed placeholders
  (`max_failed_placeholders`, 200; beyond it such messages are dropped as before) and parked
  messages (`max_parked_per_conversation`, 20 000; beyond it the oldest given up on are no longer
  kept for a retry, their rows stay).
- **Older versions.** A version before this one treats a placeholder row as a known message and
  doesn't replace it; it keeps the parked copy, so an update after a downgrade fills it in.

## 6. Backup and recovery

The **key bag** (identity key, all content keys, settings) is encrypted with a random backup key and
stored on the server. Messages themselves are already on the server as ciphertext, so the key bag is
all that's needed to restore everything.

Every upload carries a sequence number the uploading device picks above any it has seen, and the
AEAD's associated data binds the bag to the user, that sequence and a hash of the wrapped backup keys
stored next to it. Devices keep the highest sequence they saw and refuse older bags, so the server
can't serve an old bag (with keys a removed device left behind, or without newer ones); and it can't
drop or swap a wrap (a passkey, the org wrap) without the bag failing to open. A device takes the
server's wraps only after the bag next to them opened. (A device with no history, such as one being
recovered, can't tell an old bag from the newest; it gets what the server serves.)

The backup key is stored *wrapped* in several ways: by devices (§6.1), passkeys (§6.2), the
organization (§6.3), a recovery kit (§6.5) and, after a rotation, sealed to each of the user's
devices (§6.6).

### 6.1 Wrapped by devices

Each device holds the backup key in the OS keystore (iOS/macOS Keychain, Android Keystore, Linux
Secret Service). This is the everyday path; nobody types anything. The desktop app keeps it in the
keychain next to the database key, so the device can be set up again without the recovery kit
when its local data is lost (§6.5.6).

### 6.2 Wrapped by a passkey (primary recovery, like WhatsApp since 2025)

- The user registers a passkey; the client uses the WebAuthn **PRF extension** to derive a wrapping key.
- The passkey syncs through iCloud Keychain, Google Password Manager, 1Password, etc., so losing a phone
  does not lose the passkey.
- Recovery = log in + unlock with Face ID / fingerprint. No password to remember.
- Fallback for platforms without PRF support: a generated **recovery kit** (§6.5) since issue #738.
  Before that, users invented a recovery passphrase, stretched with Argon2id (128 MiB, ~1 s), with
  rate limiting on the server; existing passphrases keep working (legacy, §6.5.7), and the
  workspace policy decides whether new ones may be set (§6.5.8).
- A passphrase that wraps the backup key has at least 8 bytes (apps may ask for more). Only an
  enrollment with a passphrase creates a new identity: a linked or recovering device that the server
  tells "this account has no identity" stops, instead of creating one the server could unwrap.
- Changing the passphrase replaces only the passphrase wrap; the other wraps stay.

#### 6.2.1 Construction (issue #1965)

A passkey is an additional factor next to the recovery kit, not a replacement for it: it recovers on
any browser the user's passkey provider syncs to, without the kit file. Nothing below is a new
primitive: WebAuthn's PRF extension (HMAC-SHA-256 in the authenticator), HKDF-SHA256 and the
XChaCha20-Poly1305 wrap of §6.5.2 (`teamcraft-crypto::backup::PasskeyPrfWrapper`).

```text
prf_salt   = 32 random bytes, new for every wrap         (WebAuthn prf.eval.first)
prf_output = the authenticator's PRF result for prf_salt  (32 bytes, never leaves the client)
KEK        = HKDF-SHA256(salt = prf_salt, IKM = prf_output, info = "TeamCraft-v1 passkey prf backup key wrap")
parameters = TLS { kdf: u8 = 1, credential_id: <1..1023 bytes>, prf_salt: [u8; 32] }
wrap       = XChaCha20-Poly1305(KEK, random nonce, backup key,
                                AAD = labeled("TeamCraft-v1 backup key wrap", TLS { 1, user ID, method 2, parameters }))
```

- **Ceremonies in the page.** Adding a passkey creates a credential with the PRF extension, then
  asks for it once more with `evalByCredential { id: prf_salt }` to get the output; the core wraps
  the backup key with it and uploads the key bag (`WrapsOnMerge::KeepOwn`, like a new kit). The
  WebAuthn challenge is random and checked by nobody: no server verifies an assertion, only the PRF
  output matters, and only the authenticator holding the credential can compute it.
- **Recovery.** A device without keys reads the passkey wraps' credential IDs and PRF inputs from
  the server's list (`passkey_credentials`), asks the browser for any of them in one prompt, and
  unwraps the wrap that names the credential the user picked (`EnrollmentSecret::Passkey`). A
  wrong output fails the AEAD; a credential no wrap names is `NotEnrolled`.
- **Several passkeys**, at most 10 (`MAX_PASSKEYS`), one wrap each. Adding a credential again
  replaces its wrap; removing one drops it from the list (a server that kept the old list can still
  use it with the passkey, as for every replaced factor; §6.6 ends that).
- **What the server learns:** the credential IDs and PRF inputs (public; useless without the
  authenticator) and how many passkeys protect the backup. An unknown `kdf` is refused
  (`UnsupportedKdf`). The wrap parameters are authenticated, so a server that swaps the PRF input or
  credential ID gets a wrap that doesn't open, not a different key.
- **Where.** Browsers only. The relying party is the web client's own host (the browser's default),
  so a passkey works wherever that web client is opened and the provider syncs it. The desktop
  app's webview has no origin a passkey could belong to, and the phone apps would need the
  server's host in their associated domains (iOS) or asset links (Android), which a self-hosted
  server's host can't be at build time; they don't offer passkeys (follow-up).
- **Strength.** The PRF output is 256 bits from the authenticator: an offline attack on the wrap is
  out of reach. Whoever can use the passkey (the user's unlocked phone or password manager) and
  read the key bag can open the backup, as with the kit file.

### 6.3 Wrapped by the organization recovery key (optional, per workspace)

For a company it is usually unacceptable that an employee's chat history disappears when they lose
their phone and passkey. Optional organization recovery:

- At setup, the workspace generates an **org recovery key pair**. The private key is split
  2-of-N with Shamir's secret sharing among admins and stored on their devices (or hardware keys).
- Each member's backup key is additionally encrypted to the org recovery public key.
- Recovery needs **two admins** to approve. Every recovery is logged and shown to the affected user.
- The VPS never has the org recovery private key.
- Configurable in the admin panel (on/off, separately for members and guests, number of admins
  required, at least two). Default: on for members, off for guests. The policy alone recovers nobody:
  an owner sets the key up once, in *Security policy > Account recovery*.

This means company admins could technically read a user's chats if two of them collude. That's a
policy decision, not a technical one, and it has to be documented for employees. The app says so too:
a member whose backup key is wrapped for the organization reads in *Settings > Security & privacy*
that the organization can restore the account, and the first run promises only that the server can't
read messages.

#### 6.3.1 Construction

All primitives come from audited crates (`hpke-rs`, as used by openmls; `vsss-rs` for secret
sharing); nothing below is a new primitive.

- **Org key.** An owner's client draws a random 32-byte secret `s` and derives the org key pair with
  HPKE `DeriveKeyPair(s)` (RFC 9180 §7.1.3) for DHKEM(X25519, HKDF-SHA256). The public key goes into
  the signed admin roster (`org_recovery_key`, admin.md §2.3), so the server can't swap it.
- **Shares.** `s` is split with Shamir's secret sharing over GF(2⁸) (byte-wise, `vsss-rs`), threshold
  `t` = the policy's `org_recovery.admins_required` (default 2; a policy that says 1 counts as 2), one
  share per admin (at most 255). Each share is sealed with HPKE (base mode, ChaCha20-Poly1305) to the
  X25519 agreement key of every device of that admin; `s` is wiped afterwards. The server keeps the
  sealed shares; an admin's device fetches its own when it needs it and never stores it opened.
- **Setup and renewal** are one operation (`Client::set_up_org_recovery`). The owner's client uploads
  the sealed shares first and then publishes the roster with the new public key, so members never wrap
  to a key nobody holds shares of. When it stops in between, nothing changed for anybody and the owner
  runs it again. Shares belong to the key they were made for: the ones of an earlier key stay on the
  server as long as somebody's backup key is still wrapped to it, so a person who was offline since
  the renewal can still be recovered.
- **Wrapping.** Each member's client seals its backup key with HPKE to the org public key. Info and
  AAD bind the user ID and the wrap method; the org public key is stored next to the ciphertext so a
  later key rotation can tell old wraps apart. The result is one more entry in the user's wrapped
  backup keys (§6), uploaded with the key bag. Every client brings its own wrap in line with what it
  verified (`Client::reconcile_org_recovery`), after each change of the roster or the policy and with
  the account sync: it wraps while the signed policy covers the person (as member or guest), to the
  key the signed roster names, and drops the wrap when either no longer holds. A key only the server
  names is never used. Guest or member comes from the signed roster where the person is on it and
  otherwise from the server, which can so only choose between the policy's two switches.
- **Recovery.** The recovering device creates a one-time X25519 *recovery request key* and registers
  it; the server assigns the request ID. The device shows the key's **fingerprint** (32 hex digits
  from a SHA-256 of the key); the user reads it to an admin by phone or in person, and the combining
  admin's client only seals to a request whose code the admin entered, so a request key the server
  swapped is refused. The request ID and user are bound into every seal of the recovery. `t` admins
  approve (server-side approval and audit log, shown to the user). The admins don't have to be online
  at the same time (see "On the admins' devices" below). Each approving admin seals their share to the combining admin's device for this request
  only (HPKE info binds request ID and key), after checking that the combiner is an admin of the
  signed roster. The combining device combines the shares into `s`, derives the org private key,
  opens the user's org-wrapped backup key, seals it to the confirmed request (bound the same way) and
  wipes `s` and the org key. The recovering device opens it, decrypts the key bag and continues like
  any recovered device.
- **Custodians** are taken from the signed roster: setting up shares for a user who isn't an admin
  there fails, and shares are sealed only to devices in the admin's signed device list (§3). Without
  that list there is no share, neither at setup nor for the combining admin of a recovery: the server
  could otherwise withhold the list and offer a revoked device. Setup then counts the admin as one
  without a share; handing in tries again until the list is there.
- **New backup key.** The admins saw the user's backup key, so the recovered device does not keep
  it: it draws a new backup key, re-encrypts the key bag and wraps it with the key of a new recovery
  kit the user saves and checks during the recovery (§6.5.4; `NewBackupSecret::RecoveryKey`, since
  #1701; `NewBackupSecret::Passphrase` remains for a legacy passphrase) and the current org key. Older wraps (passkeys) are dropped and enrolled again; the user's
  other devices, if any survived, receive the new key in a signed hand-off (§6.6) and keep working.
- **Consequences.** The combining admin learns `s` (Shamir over GF(2⁸) can't do threshold decryption
  without reconstructing it), so an owner rotates the org key after each recovery: new `s`, new
  shares, a new key in the roster. The combining device records that the key was used before it opens
  anything, and so does each approving admin's device before it hands its share over: from then on the
  combining admin can know `s`, whether or not the recovery completes. The server reports the use to
  everybody else. Whoever knows of it is told in the console, and owners also above the app, until the
  key is renewed. A server that keeps quiet can't hide it from the admins who took part, but other
  owners may then not know until an approver tells them. Members' clients notice the changed key on their next sync and
  wrap their backup key to it; the old wrap is dropped. Until the owner rotates, the combining admin
  together with the server could open other members' wraps. Two
  colluding admins can recover anyone, as stated above; one admin alone cannot.
- **Server endpoints** (`/api/v1/org-recovery`). The server stores opaque sealed bytes, counts approvals,
  relays material and writes the audit trail; it never sees a share, the org key or a backup key.

  | Step                             | Call                                   | Who                                      |
  |----------------------------------|----------------------------------------|------------------------------------------|
  | Store the sealed shares of a key | `PUT /shares` (key version only grows) | owner                                    |
  | Fetch the shares of my devices   | `GET /shares/mine`                     | admin                                    |
  | Who holds shares, who is wrapped | `GET /status`                          | admin                                    |
  | Ask for recovery                 | `POST /requests` (request public key)  | the person, new device                   |
  | List / read requests             | `GET /requests`, `GET /requests/{id}`  | admins; the person                       |
  | Approve on a device              | `POST /requests/{id}/approve`          | admin with a share (not the person)      |
  | Hand in a share                  | `PUT /requests/{id}/share`             | approver, sealed to the combining device |
  | Fetch shares and wrapped keys    | `GET /requests/{id}/material`          | combining admin only                     |
  | Deliver the sealed backup key    | `PUT /requests/{id}/result`            | combining admin                          |
  | Fetch it                         | `GET /requests/{id}/result`            | the person                               |
  | Turn down / withdraw             | `POST /requests/{id}/deny`, `DELETE`   | admin; the person                        |

  The approval that reaches the policy's `admins_required` makes that admin's device the combining one;
  the other approvers see it in the request and seal their shares to it. The server computes the
  fingerprint of the request key (shown on the recovering device and compared by the admins). A person
  has one open request, which expires (`limits.org_recovery_request_ttl_secs`). Every step is an audit
  entry that targets the person, so it appears in their security log.
- **On the admins' devices** (console on desktop and web; `client/org_recovery_admin.rs`). The admin
  enters the code the person reads out; the console never shows the code it expects. Before an
  approval the client checks, against what it verified itself: the admin is on a fresh signed roster,
  isn't the person, holds a share of the key the person's backup key is wrapped to, that key is or was
  named by the signed roster, the policy covers the person, and the code fits the request key. It then
  records the approval in its encrypted store (request key, code, org key; no secret) before it tells
  the server, and carries it on by itself: it sends an approval made offline, hands its share in once
  the request names a combiner who is an admin of the signed roster, or combines and delivers when the
  shares are there. Each step compares the request with the record, so a request key or org key the
  server exchanges after the approval is refused. The round runs when a gateway event or a new
  connection asks for it, and every 60 s while an approval is under way. An app restart loses nothing.
- **What the console says.** Setup: not set up, or the admins with a share, how many accounts can be
  recovered, and why the key should be renewed: it was used, too few admins hold shares, an admin has
  none (new admin, new device), a former admin still has one, or the policy's number of approvals
  changed. Renewal is the answer to each. An admin can't approve their own request, so recovering an
  admin takes one admin more than the policy asks for. On a person's page: off, not set up, no key
  stored for them (recovery is impossible), possible, or their open request.
- **What the server can still do.** It counts holders and wraps, stores the sealed shares and relays
  the requests, so it can hide a request, claim shares that don't exist or hand out garbage: recovery
  then fails or a number is wrong. It can't get a key that way.
- **On the recovering device** (phones, desktop and web alike: *Ask my IT department* in the first
  run). It is an explanation first: the IT department decides, and without recovery set up for the
  person (`403`/`409` on `POST /requests`) the device says that only a reset is left. Otherwise it
  shows the code, has the person save and check a new recovery kit while the admins decide, and
  finishes once the sealed key arrived. All clients run the same `OrgRecoveryAttempt` in
  `teamcraft-core` (the phones through teamcraft-ffi, the desktop core and the browser's in-page
  core through `OrgRecoveryFlow`). The request key lives only in the core's memory. A reloaded page
  asks the core first and resumes a request it still holds (on desktop the core outlives the
  webview); a restarted core lost it, so the device asks again with a new key and code and
  withdraws the old request (`DELETE`, only the person's own); web and desktop keep the request ID
  (not secret) in `localStorage` for that. A sign-out before the end, or setting the device up
  another way (kit, link), withdraws the request too. Enrollment switches the account to the new
  kit before it stores the account: when a finish failed after that, the stored key bag opens only
  with the new kit, so a retry with that kit enrolls as a plain recovery kit (and after a restart,
  *Use my recovery kit* with the saved kit does). The device has no device keys yet, so no gateway event reaches
  it: it reads `GET /requests/{id}` every 5 s while the code or the finish step is on screen (and the
  page is visible), not otherwise.

### 6.4 Account data in the key bag (implemented)

Saved items, drafts, saved searches, settings and trust decisions are personal and must follow the user to every device, but
the server must not learn them. They live in the key bag (version 2 adds an `account_data` field
next to the identity and content keys), so they are encrypted with the backup key like the keys and
restored together with them on a new device.

- Devices edit independently and upload the whole key bag with compare-and-swap on its version. On a
  conflict the device downloads the newer bag, merges and retries: content keys are a union; every
  account data entry carries the time of its last change, the newer side wins per entry, and
  removals stay as tombstones (dropped after 90 days) so a removal isn't undone by an older copy.
  Settings have their own rule below, without a clock.
- Other devices pull the key bag when a gateway session starts, and when the `key_bag_update`
  gateway event announces a new version.
- A draft's last edit is the time of its record (`Stamped`), so the "Drafts & sent" view (#1220) adds
  nothing to the format; the sent list is read from the local store. The view asks the server nothing.
- **Files of drafts** (#1220) are entries of their own (`draft_files`, keyed by the file's ID): the
  conversation and thread, when the file was attached, and the file's reference with its key (§4.5).
  Sending or removing a file leaves a tombstone, so another device's older copy doesn't bring it back.
  At most 30 travel (`MAX_DRAFT_FILES`), with thumbnails of at most 6 KiB, and together they take at
  most a quarter of the key bag limit the server publishes in `GET /me` (`max_key_bag_bytes`); a file
  that doesn't fit travels without its thumbnail, or not at all and waits on the device it was picked
  on. Should the server still refuse the key bag as too large (its limit was lowered), the drafts'
  thumbnails are dropped first, so keys, drafts' text and trust decisions sync again. An older app drops the
  field on upload, and the next newer device puts it back (its tombstones too, unless they were dropped
  meanwhile: a file removed then may come back to that device's draft and fail when sent).
- **Played voice messages** (#204): `voice_played` holds `since` and at most 500 message IDs
  (`MAX_PLAYED_VOICES`, about 12 kB). A voice message of somebody else is unplayed when it is newer than
  `since` and not listed. The first device to keep the record starts it at the server's current time, so
  old history and imports count as played. Past the bound the oldest ID falls out and `since` moves to it.
  Merging takes the union and the later `since`: playing only goes one way, so no clock decides. The
  start trusts the server's clock by at most 24 hours ahead of the device's, so a hostile server can't
  end the marks for good. An older app drops the field on upload, and the next newer device puts it back.
- **Reminders** ("Remind me", `/remind`; reminders.md): per reminder the message's IDs or the user's own
  note, its time, and the time a device showed it for. Never a message's text. A dismissed one keeps only
  its key. An upload with such a change sets `should_wake_devices`, so the user's sleeping phones fetch it
  and set their alarms: the server learns that one bit, not the time or the message.
- **What a composer replies to** (#1115) stays out of the key bag: a local record of the device
  (`draft_reply/{conversation}`), sealed like every other record (§9), holding the message's ID and,
  for one picture of an album, the attachment's. The quote is read from the local store when the
  composer comes back, so a target this device no longer has simply isn't restored. It goes when the
  message is sent or the reply is cancelled, with the conversation, and at sign-out with the store.
- The server sees that the key bag changed and its size, not what changed. Drafts make the key bag
  change while typing; clients upload at most once per sync round.
- **Trust decisions travel too.** The identity keys the user's devices pinned and the workspace root
  of trust are account data. A new or linked device starts with them instead of trusting the server
  on first use again: it verifies colleagues' credentials with the inherited pins and refuses a
  forged genesis roster. A key change the user accepted on one device reaches the others: the
  replaced key is noted as retired, and between two pins a key that isn't retired wins against one
  that is, whatever the devices' clocks say. If both or neither are retired, the later pin wins; a
  decision is always stamped later than the pin it replaces, and on a tie every device keeps the
  same one. Two devices that each pinned a different key on first use, before they heard of each
  other, made no decision: there the later one counts. Where a device's pin and the account data
  differ, the account data counts, so every app accepts a change through `accept_identity_change`
  (§6.7.2), never by writing the device's pin alone. The root's fingerprint is available for
  comparing (admin.md §2.3).
- **Group epoch floors.** Per conversation, the newest MLS epoch in which one of the user's devices
  switched the content key; merging keeps the higher one. A new device of the user doesn't join a
  group from information older than that (§4.6).
- **Channel anchor pins and floors** (§4.6.5; re-founding chain not implemented yet, #1728). Per anchored conversation, the founding hash
  first accepted, the highest properties version with its hash, the highest epoch the anchor was seen in, and the
  chain of verified re-foundings (old founding hash, the re-founding, new founding hash). Merging keeps the higher
  version and epoch; a founding reached from the other copy's through that chain wins with its floor; only two
  foundings no chain connects, or two hashes for one version, mark a fork. The floor is checked when a device
  enters a group state, not at commits inside one. A new device or a reinstall doesn't take an anchored channel on
  first use again.
- **Removed senders.** When devices last left conversations and last came back (the removal commit
  and the commit that added them back, server times; only the last absence), so every device of the
  user refuses what they signed while out, by the server's message timestamp (§4.4).
  Merging keeps the later time of each, so a device's clock never decides. Each full sync drops
  records that can't matter any more (#186): absences that ended (the device came back) before
  anything the workspace's retention limit keeps, counted back from the newest server time the
  device saw (its MLS queue cursors) with `removed_sender_retention_leeway` (client, 1 day), and
  only when pinned messages don't survive retention. A device that is still out keeps its record,
  and so does every absence of a conversation the user left: a re-join may share its history
  again, and what a removed device signed while out must still be refused. A dropped record
  leaves a tombstone with its left time for the usual 90 days, so the same absence isn't taken
  back from another device's local records or an older key bag (possibly without its return); a
  later removal of the device counts as before.
- **When the recovery passphrase was last set** (issue #410): the device that sets it (enrollment,
  a change, a recovery) records its clock's time; merging keeps the later one. Settings > Security
  shows it next to the backup's state, which each device reads from what it already knows: whether a
  key bag is stored, uploads still pending, and which wraps exist (passphrase, passkey,
  organization). The server learns nothing new. When the recovery kit was last made is kept the
  same way (`recovery_key_set_at`, §6.5).
- **User settings** (issue #945): language, layout, notification words and the like, under
  `settings`, one entry per setting: `{ value, version, writer }`, with the value opaque JSON to
  everything but the client that reads that key. The server sees neither names nor values. What is
  synced and what stays on the device is listed in `teamcraft-ui/src/settings_sync.rs` (web and
  desktop) and `teamcraft-client-api/src/mobile_settings.rs` (Android and iOS, the same keys and
  values); settings the server enforces (push, do not disturb, conversation and space mutes, read
  receipts) stay with the server and aren't copied here. Light, dark or as the system stays on
  each device, since it follows the room and the screen; the colour theme (#202,
  `display.color_theme`: `brand`, `preset:<id>` or `custom:<four hex colours>`) and the interface
  font (#1494, `display.font`: `system` or a font's id) sync. How each space's channels are
  sorted (#2720, `sidebar.channel_orders`: per space ID the sort and, for the person's own order,
  at most 250 channel IDs) syncs as one entry, so two devices changing different spaces within
  the same sync round settle on one device's whole value, as for any setting.
  An entry an older client wrote for a key no client reads any more (`theme`) stays as an unknown
  key.
  - *Mobile:* the apps sync the list layout and grouping, animated images, sharing typing, the
    mention rules (first name, `@channel`, keywords, the `@channel` confirmation), call status
    sounds, the colour theme, the font and how each space's channels are sorted. The send key, language, wallpaper colours, notification content, media downloads and
    devices stay on the phone. The app hands its values to the core (`sync_settings`) at start,
    when `settings_mark` moved after a store change, and 1.5 s after the user changed one, and
    stores an opaque state (owner and per-setting bases) next to its settings. A phone holds one
    account at a time, so with no owner on record its values count as this account's and are
    offered, except keywords, which stay device-only as on web.
  - *Merge:* per setting the higher `version` wins, then the higher `writer` (the device ID). A
    change takes the version after the one its device holds. No clock is involved, unlike the rest
    of the account data, so a wrong device clock can't decide. The order is total, so every device
    settles on the same value whatever order uploads land in. A key a device doesn't know is an
    entry like any other: kept, merged and uploaded again. An app from before the field drops it
    on upload (as for §6.4's other newer fields), and the next newer device puts it back.
  - *First sync:* a device takes the account's value for a setting only if it never customized it
    (the value is still the default). A customized and different value stays on the device, and
    the account's stays too, until somebody changes that setting on purpose: then the change
    applies everywhere. A customized value the account has nothing for becomes a seed, version 0,
    which never replaces a value another device already has; so two existing installs don't
    overwrite each other, whichever uploads first. Defaults aren't stored. A device starts only
    after it has merged the key bag from the server once, since before that it can't tell an empty
    account from one it hasn't heard of.
  - *Whose settings:* the device records which account its settings belong to. When another account
    opens, before anything shows or applies a setting, the synced ones go back to the defaults. On
    a device with no owner on record (the first run after the update) nothing proves whose the
    values are, since "last open" records only exist for DMs and conversations in a space. So
    private ones (keywords, highlights, favorite order, channel orders) never enter the key bag from there: with
    another account on record they go back to the defaults, otherwise they stay active but
    device-only, edits included, until a change on purpose in the account replaces them or the user
    empties them. Other customized values are offered if this account is the only one on record,
    otherwise they stay on the device until the user changes them.
  - *Running calls:* the account's call settings aren't taken over while a call or pre-join screen
    is open, so another device can't change the running call. They apply once it is over. A
    background or mirror changed in Settings on this device applies at once.
  - *On the device:* the client keeps, next to the settings, what it last agreed on with the account
    per setting (value and stamp), in the same place as the settings themselves. A value
    that differs from that is a local change; so one made offline, or before a restart, goes out
    later. An account's value this build can't read leaves the local one in place and isn't
    overwritten; that includes a value it would only read as something else (an unknown background,
    an enum's catch-all). A failed read of the settings is tried again with a backoff of 5 s to 5
    min.
  - *Broken entries:* an entry that can't be decoded, or nests too deep, never fails the decoding
    of the account data, since keys and pins travel with it. It stays as raw JSON under its key,
    is uploaded again unchanged, and is logged as a count at warn; a readable entry of that key
    replaces it.
  - *Cost and bounds:* writes are debounced by 1.5 s in the UI, and a write of the value the account
    already holds does nothing. Each change that gets through is one key bag upload on the next sync
    round, as for a saved item: the whole bag is encrypted again. The settings add a few KiB to it.
    A device's writes can't take them past 32 KiB (`MAX_SYNCED_SETTINGS_BYTES`); what doesn't fit
    stays on the device and is shown as a failure. A merge never drops entries, so two devices can
    exceed that together; then only writes that shrink them pass, and the server's
    `limits.max_key_bag_bytes` stays the hard limit. A bag the server refuses at that limit (413)
    is shown to the user once per run of the core on web and desktop, since keys aren't being backed
    up then either; retries go on.
  - *Propagation:* the `key_bag_update` gateway event brings a change to the user's other devices,
    which merge and apply it live; there is no polling for it.
- **The activity feed has no read mark of its own** (issue #534): an entry is read when the read
  position of its target (conversation or thread) is at or after it, and those positions sync
  through the server like any other. The older `activity_read` field is still merged (the later one
  wins) so old devices keep working, but nothing reads it any more. The feed itself is computed
  from decrypted messages on each device (notifications.md).

### 6.5 Recovery kit (issue #738, design for review)

Inventing and remembering a recovery passphrase is unfriendly, and the passphrases people invent
are weak or get lost. Like Apple's recovery key or Passbolt's recovery kit, the client instead
**generates** a high-entropy recovery key and hands it to the user as a file to keep (print it, put
it in a password manager or a safe). Nobody has to invent or remember anything; a further device
is linked from an existing one (§5) and never needs the kit.

Nothing here is a new primitive: random bytes, SHA-256, HKDF-SHA256 and the XChaCha20-Poly1305
wrap of §6 (`teamcraft-crypto::recovery_key`, `teamcraft-crypto::backup`).

#### 6.5.1 Key format

```text
secret    = 16 random bytes from the OS RNG                         (128 bit)
checksum  = SHA-256(labeled("TeamCraft-v1 recovery key checksum", 0x01 ‖ secret))[0..4]
key bytes = secret ‖ checksum                                        (20 bytes = 160 bit)
shown     = Crockford Base32(key bytes): 32 characters, 8 groups of 4 joined with "-"
            e.g. 7K2Q-M9XD-4TRB-0HZE-VWAP-36NC-JF8G-1SYK (made up)
machine   = "tcrecovery1:" ‖ the 32 characters (QR code and kit file)
```

- **128 bits** of entropy: a search of the whole space is out of reach, so the key needs no
  stretching (§6.5.2). The issue asked for at least 128 bits; more would only make the key longer
  to type.
- **Crockford Base32** (alphabet `0123456789ABCDEFGHJKMNPQRSTVWXYZ`, most significant bit first, no
  padding): no `I`, `L`, `O`, `U`, so nothing looks alike in print. Reading is forgiving: case is
  ignored, spaces and hyphens are dropped, `O` reads as `0` and `I`/`L` as `1`. Any other character,
  or anything but 32 characters, is refused.
- **Checksum.** 32 bits that are a function of the secret, so a typo is caught locally (with
  probability 1 − 2⁻³²) and the app says "a character is wrong" instead of "the key doesn't open
  your backup" after a server round trip. The format version (`0x01`) is inside the hash, so a
  future version's keys never pass as version 1. The checksum adds no information to the full key;
  for someone holding *part* of a key it filters guesses of the missing characters offline (the
  wrap on the server still has to confirm a guess), which only matters for leaks of most of a key.
- **Versioning.** The machine form names the version (`tcrecovery1`, like `tclink2:` of §5); the
  shown form is recognized by its length and checksum. A future format gets a new version digit, a
  new checksum input and, if it needs one, a new KDF identifier (§6.5.2).
- The secret lives in a zeroizing type with a redacted `Debug` (`RecoveryKey`); its text forms are
  zeroizing strings.

#### 6.5.2 Wrapping the backup key

A new wrap method next to §6.1–6.3, `WrapMethod::RecoveryKey = 5`, in the existing envelope
(`WrappedBackupKey` version 1):

```text
salt       = 16 random bytes, new for every wrap
KEK        = HKDF-SHA256(salt = salt, IKM = secret, info = "TeamCraft-v1 recovery key backup key wrap")   32 bytes
parameters = TLS { kdf: u8 = 1 (HKDF-SHA256), salt: [u8; 16] }
wrap       = XChaCha20-Poly1305(KEK, random 24-byte nonce, backup key,
                                AAD = labeled("TeamCraft-v1 backup key wrap", TLS { 1, user ID, method 5, parameters }))
```

- **HKDF, no Argon2id.** Stretching makes guessing a low-entropy passphrase expensive; a uniformly
  random 128-bit key can't be guessed, so a key derivation that only separates domains is enough.
  It also keeps recovery instant on phones and in the browser.
- The **salt** makes the KEK differ per wrap, so even two wraps made with the same key share no
  KEK. The user binding, the method and the parameters are authenticated in the AAD, as for every
  wrap: a wrap moved to another user or relabelled as another method fails to open.
- **KDF identifier.** An unknown `kdf` value is refused (`UnsupportedKdf`); a later key format or
  KDF gets a new identifier and old wraps keep opening.
- The wrap list next to the key bag holds at most one recovery-key wrap. Making a new kit replaces
  it, so the old kit stops opening the backup (as far as the server serves the new list, see
  §6.5.9).
- The list's own encoding (a count byte, then each wrap as a 32-bit length and its bytes) moves
  from `teamcraft-core` into `teamcraft-crypto::backup`, unchanged on the wire, so the server can
  read which methods a list holds (§6.5.8).

#### 6.5.3 The kit file

A single self-contained **HTML** file (no scripts, no external resources, one printed A4 page),
built in the client and saved through the browser's or the webview's download. It is never sent
to the server: on the web it is a `Blob` in the page, on the desktop it goes from the webview to the
downloads folder. It contains:

- what it is ("TeamCraft recovery kit"), the account (name, e-mail) and the server address it
  belongs to, and the day it was made, so a user with several accounts picks the right one;
- the key in large monospace groups, and the same key as a QR code (inline SVG of the machine
  form) for phones;
- instructions: keep it offline or in a password manager, don't send it by e-mail or chat; it is
  only asked for when setting up a device without another one at hand; TeamCraft (or IT) never
  asks for it otherwise; if it is lost or seen by others, make a new kit in Settings > Security &
  privacy (the old one stops working).

PDF was considered: a PDF writer in the web bundle costs size for no gain the browser's own
"Print / Save as PDF" of the HTML doesn't already give. The app reads the key back from the file
(§6.5.5) by looking for the machine form, so the file stays plain HTML a person can read.

The file name carries the server's host name, never the key (`teamcraft-recovery-kit-<host>.html`).

#### 6.5.4 First sign-in

1. The client generates the key (`RecoveryKey::generate`, in the UI's WebAssembly: the browser
   build and the desktop webview alike) and shows it with **Download recovery kit**.
2. The user must show they kept it before continuing: type one group of the key, chosen at random
   (the key itself is hidden at that step), or open the saved file. This is about not clicking
   through, not a security boundary.
3. Only then the device enrolls (§3.2) with `EnrollmentSecret::RecoveryKey`: the fresh backup key is
   wrapped with the recovery key (and later the org key, §6.3), and the identity and its first key
   bag go to the server in one request as before. If the enrollment is interrupted after that
   request, the account has an identity, and the next start recovers it with the kit the user
   just confirmed.
4. The device records when the kit was made in the account data (`recovery_key_set_at`, merged
   like `recovery_passphrase_set_at`, §6.4).

The screen leads through this as four steps with a step indicator (issue #1701): what the kit is
for → save it → check it → how to keep it, the device's name, finish. A restart mid-way keeps no
secret: the page makes a new key and says that a kit saved before no longer works (only a marker
that a key was shown is kept, per account, in `localStorage`). At first sign-in there is no backup
the key could protect before the enrollment, so this notice is the remedy here; the phone apps show
the same one. An account that already has a backup adds the key first (§6.5.7). An account with keys first chooses
the way (this computer's keychain, another device, the kit); the chosen way survives a restart.

No client offers inventing a passphrase at first sign-in any more; the bridge's bot keeps its
configured passphrase (docs/bridge.md). The phone apps (since #1701) make the same kit through
teamcraft-ffi (`RecoveryKitDraft`: the key stays in the core, the app shows its groups, saves the
page from `teamcraft-client-api::recovery_kit` with the system's file picker and checks a group or
the saved file) and enroll with `enroll_with_recovery_kit`. Their unlock field reads a kit file or a
typed key; a legacy passphrase still works there. The organization recovery on the phones makes a
new kit the same way before it finishes (`finish_org_recovery` takes the draft, §6.3.1).

#### 6.5.5 Recovery (all devices lost)

The setup screen of an account that has keys offers, besides linking (§5):

- **Open recovery kit…**: the client reads the chosen file locally and finds the machine form in it;
- a field **Recovery key or passphrase**: text that reads as a recovery key (32 characters, valid
  checksum) is used as one, anything else as a legacy passphrase. A passphrase can't be mistaken
  for a key: it would have to be exactly 32 Crockford characters with a matching 32-bit checksum.
- the desktop app, if its keychain still holds this account's backup key: **Restore on this
  computer** (§6.5.6).

The core tries the recovery-key wraps of the server's list with the key, then opens the key bag
as for every recovery (identity check, sequence binding, §6). For apps that only have a
passphrase field (the phone apps until they get the kit), the core treats a "passphrase" that
opens no passphrase wrap but reads as a recovery key as that key, so typing the key works there
too. A key that opens none of the account's recovery-kit wraps (the kit was never saved, or the
wrap is another key's) is refused as "recovery key doesn't match the current kit" instead of a wrong
passphrase, at the field in every app, so the user knows to try another device or the passphrase.
Scanning the kit's QR code is a phone feature and comes with the phone apps (follow-up);
desktop and web have no camera scanner and take the file or the typed key.

#### 6.5.6 The OS keychain (desktop)

The desktop app keeps the account's **backup key** next to its database key in the sealed files of
local secrets (§9.7), under the one key that the OS keychain holds: macOS Keychain, Windows
Credential Manager, Linux Secret Service (GNOME Keyring, KWallet), through the maintained `keyring`
crate. This is §6.1's "wrapped by devices": the keychain's key is the wrap, nothing is uploaded.
Normal starts read the keychain once, for that key (§9.7).

- Item: `backup-key@<server URL>|<user ID>`, the same scope as the database key; the value is the
  32-byte backup key, in both files.
- Written when the device is set up (enrolled, linked, recovered) and when a start finds that the
  files' copy is missing or differs (a backup key switched by an org recovery, §6.3.1). A file that
  can't be written fails the call, which is logged, and the next start writes again.
- Until 1.0.21 the key also had its own keychain entry: service
  `de.zeitgleich.teamcraft.backup-key`, account `<server URL>|<user ID>`. It is read where the files
  have no backup key for the account (the setup screen of an install from before 1.0.18) and deleted
  once the files hold one (§9.7, migration; #1223).
- Used when this computer must set up the same account again (the local database was lost, or set
  aside as unreadable, §9.5): the core opens the server's key bag with it as with a recovery key
  and checks the identity. A key that no longer opens the bag (the account's backup key changed)
  fails the restore, and the user takes the kit instead.
- **Fallback.** Without a usable keychain (Linux without a Secret Service, a denied or locked
  keychain) nothing is kept and the failure is logged; setting the device up again needs the kit or
  another device. (The database key itself has no fallback yet: the app doesn't open its store
  without a keychain. "Ask once and keep the store key wrapped by the kit" is a follow-up.)
- Not on the web: the browser has no OS keychain (§9.1); the kit is the only way back there.
- Phones keep their database key in the iOS Keychain / Android Keystore already (§9.2); keeping the
  backup key there and the kit screens are part of the phone follow-up.

What it costs: the key is as strong as the OS account's keychain plus the app's data directory.
Software running as the user that may read both gets the backup key without the database file.
Software that may only read the keychain gets the files' key and nothing it can open: a Flatpak with
Secret Service access can't reach the files, and a Windows profile that roams Credential Manager
entries to other computers carries only that key, no longer the backup key itself. The server's key
bag is still needed to read anything.

#### 6.5.7 Existing users (migration)

- A passphrase wrap keeps working for recovery, Argon2id unchanged, for as long as it exists.
- Settings > Security & privacy offers **Replace passphrase with a recovery kit**: the same kit
  steps as at first sign-in, in two key bag uploads, so that a kit file the user got always opens
  the backup (production incident of 2026-12-04: iOS restarted the web app on the home screen
  while the user saved the file, the key lived only in the page, and the saved kit protected
  nothing):
  1. **Before the key is shown** (`Client::stage_recovery_key`): the new recovery-key wrap of the
     current backup key joins the wrap list; nothing leaves it. The key and its Download button
     appear only once the server took the list; a failure says so and offers to try again. From
     here on, the kit opens the backup whatever happens to the setup.
  2. **After the check** (`Client::set_recovery_key`): the checked kit's wrap stays (it is added
     again if step 1's upload is missing), the passphrase wrap and every other recovery-key wrap
     leave the list, the other factors (org, passkey) stay.

  An **abandoned setup** (a reload, an app restart, Cancel) leaves the old factors and the new kit,
  all of which open the backup. Showing a new key never removes a kit the user may hold: a kit from
  an abandoned setup keeps working until the user finishes a newer kit (step 2), also when further
  setups are abandoned in between. So that abandoned setups don't grow the list without end, step 1
  notes the new wrap as unconfirmed in the account data (`unconfirmed_kit_wraps`: the wraps' public
  parameters, base64, whose random salt names each wrap, oldest first; last change wins when
  merging, §6.4) and keeps at most `MAX_UNCONFIRMED_KITS` (5) of them: past that, the oldest
  unconfirmed wrap leaves the list. Five abandoned setups in a row without finishing one is rare;
  the bound only protects the list (the server takes at most 255 wraps). Two setups started at once
  on two devices, or an older app that drops the field, can leave a wrap outside the list, which the
  next finished kit removes. Step 2 and a backup key rotation (§6.6) empty the list.

  Both steps are compare-and-swap uploads of the key bag: when another device of the user uploaded
  in between, the client merges that bag, takes its wrap list and makes its change again on it (up
  to three times), so neither device's change is lost; on any other failure it puts its own copy
  back, so a change the server never took isn't uploaded later.

  The backup key and the key bag's contents don't change, so the user's other devices carry on
  without noticing (they adopt the new list with the next bag, §6).
- **Make a new recovery kit** (kit lost or seen by others) does the same with a fresh key; the old
  kit stops working only at step 2.
- Changing the passphrase stays possible where the policy allows it (§6.5.8), for users who still
  have one; users with a kit aren't offered a passphrase.
- **Older apps** decode the wrap list strictly and don't know method 5 (nor 2's parameters from
  #1965, nor method 6 of §6.6; the clients are in alpha, so no compatibility is kept for them): an app older than this
  change can't change the passphrase of, or recover with a passphrase into, an account whose list
  holds a recovery-key wrap. The web client is always current, desktop apps update themselves, and
  phone apps of the same release decode the new method; they just don't offer the kit yet.

#### 6.5.8 Admin policy

A new group in the owner-signed workspace policy (admin.md §2.3, §6.3):
`recovery.is_passphrase_allowed`, default `true`, so a workspace that never set it keeps today's
behaviour. With `false`, for members (guests' bags are wrapped with a random secret nobody keeps,
bots' passphrase comes from the bridge's configuration; both are exempt):

- **Clients** (from the policy they verified): Settings offers no passphrase, only the kit, and a
  member who still has only a passphrase sees "Replace with a recovery kit" as the next step. The
  core refuses to set a passphrase (`PassphraseNotAllowed`). Existing passphrase wraps keep opening:
  switching the policy never locks anyone out.
- **Server** (sanity check, as for the rest of the policy): it refuses (403
  `recovery_passphrase_not_allowed`) a member's `PUT /me/identity-key` whose first key bag holds a
  passphrase wrap, and a `PUT /me/key-bag` whose list holds a passphrase wrap that is not
  byte-identical to one in the stored list. Devices that upload a bag with the user's unchanged
  passphrase wrap keep working; only new or changed passphrases are refused. The server reads the
  method byte of each list entry and nothing else; a list it can't split under this policy is
  refused as malformed. This stops older apps and today's phone apps, which only know passphrases,
  from setting new ones; the clients' own check rests on the signed policy.
- Until the phone apps have the kit, a member whose only device is a phone can't set up a new
  account with passphrases switched off (linking and recovering with a typed key work). The admin
  console says so next to the switch.

#### 6.5.9 Threat model notes

- **The key never leaves the client unwrapped.** It is made in the client, saved to a local file,
  and on the desktop crosses only the webview–core IPC of the app itself. The server stores the
  wrap list and the encrypted key bag as before; it never sees the key, the KEK or the backup key.
- **Offline attacks by the server** on a recovery-key wrap need 2¹²⁸ guesses; this is what a
  passphrase wrap can't promise (a weak passphrase falls to Argon2id guessing). It is also why the
  policy can switch passphrases off.
- **The kit is the backup's key.** Whoever has the file and the encrypted key bag (the server, or
  someone who can sign in as the user) can read the user's history. Hence the instructions in the
  kit and the confirmation step. The identity provider's sign-in still stands between a stolen kit
  and the key bag for anyone but the server.
- **Replacing a factor doesn't rotate the backup key.** The server could have kept an older wrap
  list. After *Replace passphrase with a recovery kit* such a server can still attack the old
  passphrase wrap offline (Argon2id-stretched), and after *Make a new recovery kit* whoever holds the
  old kit and an old wrap can still unwrap the backup key. *Replace backup key* (§6.6) stops that:
  the old wraps wrap a key that no longer opens anything new.
- **Phishing.** The app asks for the key only on the setup screen of a device that has no keys,
  and the kit says so. It is never typed into a page of the server's choosing other than the web
  client itself, whose integrity is §9.3's.
- **An unconfirmed kit is a full factor.** Its wrap opens the backup from the moment the key is
  shown (§6.5.7), before the user checked it. It weakens nothing: the key is fresh, made and kept
  in the client like a confirmed kit's, and the server learns only one more wrap of 2¹²⁸ strength.
  The account data's list of unconfirmed wraps names them by public parameters the server already
  stores. Up to five unconfirmed kits (and the confirmed one) can open the backup at once; each is
  such a fresh key, and the user can end them all by finishing a new kit or replacing the backup
  key (§6.6).
- **Keychain** trade-offs: §6.5.6.
- **Passkeys** (WebAuthn PRF) wrap the backup key as a further factor since issue #1965 (§6.2.1).

### 6.6 Replacing the backup key (issue #1965)

After a recovery kit, a legacy passphrase or a passkey was exposed (seen by others, copied, synced
to an account that leaked), replacing the factor alone isn't enough (§6.5.9). Settings > Security & privacy > **Replace backup key** draws a new backup key, encrypts the
key bag with it and uploads it with a new wrap list. The user saves and checks a new kit first, as
in §6.5.4 (`Client::rotate_backup_key_with_kit`). As in §6.5.7, the new kit's wrap of the current
backup key is added before the key is shown, so an abandoned rotation leaves a kit that works.

**The new wrap list:**

- the new kit's recovery-key wrap (§6.5.2);
- the org wrap to the current org key of the verified roster, if the workspace has one (§6.3.1);
- one **hand-off** per other active device of the user (`WrapMethod::DeviceHandoff = 6`,
  `teamcraft-crypto::backup_handoff`):

  ```text
  target     = TLS { device ID, device's X25519 agreement key }
  sealed     = HPKE base mode (DHKEM X25519, HKDF-SHA256, ChaCha20-Poly1305) to the agreement key,
               info = labeled("TeamCraft-v1 backup key handoff", user ID ‖ device ID),
               aad  = labeled("TeamCraft-v1 backup key wrap", TLS { 1, user ID, method 6, target }),
               plaintext = the new backup key
  signature  = identity key over labeled("TeamCraft-v1 backup key handoff signature",
                                         TLS { user ID, target, sealed })
  parameters = TLS { target, signature }
  ```

  The devices are those whose registration certificate verifies against the identity key and that
  the signed device list names (the same rule as §6.3.1's custodians); revoked devices get none.

Passkey and legacy passphrase wraps are dropped: they wrap the old key, and re-making them needs the
user (passkeys are added again). The key bag's contents don't change, so nothing is lost.

**The other devices.** A device whose merge finds a bag its backup key doesn't open looks for a
hand-off addressed to it (its device ID and agreement key), checks the signature against the
identity key **it holds in its own key bag** (never one the server supplies), opens the seal with
its agreement key, and adopts the new key only if the bag then opens and carries its identity. It
takes the server's wrap list with it: a change of its own to the wraps that was waiting for upload
wraps the old key and is dropped (`BackupKeyRotated`; the user makes it again). A device offline for
weeks finds its hand-off whenever it comes back, as long as no later rotation left it out; a device
linked afterwards gets the key by linking (§5). The desktop app writes the new key into its kept
copy (§6.5.6) on its next start.

**Why the signature.** The server knows every device's public agreement key and could seal a key
of its own choosing; a device that adopted it would decrypt a bag the server forged (pins, content
keys). Only holders of the user's identity key can sign a hand-off: the user's devices, and also a
device that was lost or stolen with its data (see below). A replayed
older hand-off gives an older key, which doesn't open the current bag (and older bags are refused
by their sequence, §6), so it is never adopted.

**Interruptions.** The new key and its wrap list are stored in the device's sealed local store
before the upload (`pending_backup_key_rotation`). Every account data sync first finishes such a
rotation: if the server's bag opens with the pending key, the earlier upload landed (its answer was
lost) and the device switches; otherwise it merges the server's newer bag (under the old key, so a
change another device made meanwhile is kept) and uploads again. The kit the user saved stays the
one that counts. Until then the old key and factors keep working; nothing is half-switched on the
server, since the bag and its wraps are one compare-and-swap write.

**Two rotations at once** on two devices: the later upload wins (compare-and-swap, then merge and
retry); the earlier device adopts the winner's key through its hand-off, and its kit stops working.
Settings shows when the kit that counts was made (`recovery_key_set_at`).

**What it protects against, and what not.** Rotation retires an **exposed recovery factor**: whoever
holds the old kit, passphrase or passkey (alone or together with the server's old wrap lists) can no
longer open the backup from then on. It does **not** protect against a **lost or stolen device**
that still has its data: that device holds the identity key and the old backup key. Its holder (with
or without the server) can sign a hand-off of a backup key of their own choosing and build a bag that
carries the identity, so the user's other devices would accept it; and the same identity key lets it
sign device lists and certificates. Rotating the backup key changes none of that, and the
confirmation in Settings doesn't offer it for a lost device.

The remedy for a lost device is to **revoke** it from another device (§3, signed device list): the
server ends its session at once, the signed list drops it, and it is removed from every group, so it
gets no new content keys through a server that follows the list. What it already holds (the identity
key, the old backup key, what it could read) stays with it. Replacing the identity key while keeping
the account's history isn't designed yet (follow-up); only a reset by an admin gives the account a
new identity key (§6.7), and it gives up the history. A server that kept old bags still has them under the old key; their
contents are what the old key's holder could read anyway.

### 6.7 Resetting a person's encryption (issue #2803)

Somebody who lost every device and their kit, and whose backup key was never wrapped for the organization
(§6.3), has nothing left that opens their key bag. An admin's **reset** gives the same account a new identity
key: the account, name, sign-in, spaces and channels stay; the old devices, sessions, identity key, key bag and
wraps go. What only the old keys opened stays lost. Who may do it and what the console shows: admin.md §3.2.7.

**What makes it hard.** A new identity key for an existing person is exactly what a hostile server would invent
to take that person's place. So a reset is never the server's statement. Two separate things have to be shown,
by two different parties:

| Question                        | Shown by                                                                   | Not enough alone, because                          |
|---------------------------------|----------------------------------------------------------------------------|----------------------------------------------------|
| Is the old key really given up? | The **reset notice**, signed by an owner or admin of the signed roster     | It can't name the new key, which doesn't exist yet |
| Is the new key that person's?   | The identity provider's attestation (§3.1), or an admin's **confirmation** | An account at the provider alone resets nobody     |

#### 6.7.1 What is signed

Two documents (JSON), each a workspace log signature (`sign_log_entry`) of an admin's device under its own log
kind, so neither can pass for the other or for any other entry. The "version" is the documents' format, 1.

| Document         | Log kind                    | Names                                                                                                       |
|------------------|-----------------------------|-------------------------------------------------------------------------------------------------------------|
| Reset notice     | `IdentityReset` (12)        | a random 128-bit reset ID, the user, the old identity key, the signer's roster version and the signing time |
| Key confirmation | `IdentityConfirmation` (13) | the reset ID, the user, the old and the new identity key                                                    |

Neither names a channel: colleagues read both and must not learn of private channels.

`GET /identity-resets?after=…` hands out the resets, oldest change first, 100 per page: to members everybody's, to
guests those of people they share a conversation with. The gateway event `identity_reset_update` says that there
is something new.

#### 6.7.2 When a client takes the new key

A device that pinned `K_old` and learns of `K_new` replaces the pin **only if all of this holds**; otherwise it
stays a changed key the user decides on (§3):

1. **A signed document gives up exactly the key pinned here:** the notice, or a confirmation, which names the old
   key too. Its signer is an owner or admin of this device's verified, still fresh roster and isn't the person, and
   the signing device is on the signer's signed device list. If the person was reset twice while this device was
   away, the keys named by the earlier resets count as well.
   **A notice has no effect while the verified roster still names the key it gives up:** no removals, no new key.
   The device judges it again when the roster changes, and a removal that waits (§6.7.4) checks it once more when it
   is due. Only an owner takes somebody off the roster, so an admin can't reset an owner or another admin. A genuine
   reset isn't slowed down, as it signs that roster first (§6.7.3, step 1).
2. `K_new` isn't a key this device already saw retired for this person.
3. **`K_new` is the person's**, by one of:
   - the signed roster names it. As long as the roster names the *old* key, that counts and nothing below does;
   - a valid attestation of `K_new` by the pinned provider for the account **the owners noted** for this person
     (§3.1.3, §3.1.4). Nobody has to do anything;
   - confirmations by as many different admins as the signed policy asks for
     (`encryption_reset.confirmations_required`, default 1), each signer passing 1 (D1). The number is read from this
     device's verified policy, never from the server, and one person counts once.

A signer who has left the roster counts no longer, so a former admin can't sign a back-dated notice. The cost: a
device that was away until after the admin left falls back to the user's own decision.

**What the device then does**, in one group of writes (§9.5): pins `K_new` (attested or confirmed), notes `K_old` as
**retired**, and drops the stored signed device list of the person, as the new identity's list starts again. Retired
keys travel in the account data (§6.4) and are never pinned again by a reset. A device that never pinned the person
takes `K_new` as any first pin (§3.1). The manual way (`accept_identity_change`, with the fingerprint the user
compared, §3) does the same writes.

An app that sees `K_new` before it heard of the reset reads the resets before it tells the user of a change (§3). A
person who enrolled again but whom nobody vouched for yet shows as a changed key; an admin's confirmation ends that by
itself.

**What a retired key still counts for.** In a group that still holds a leaf the retired key certified, it speaks for
the person **in that group only**, until the commit that removes the leaf: what was committed before has to be
judged by the key it was made under. It counts for the devices already in the group and brings no other one in, such
as a stolen one that was revoked before the reset. Afterwards it speaks nowhere, and only `K_new` brings the person back.

#### 6.7.3 The order, and finishing one that was interrupted

The admin's client drives it and the server keeps the state, so **any admin who may reset the person can finish it
from any device**. Every step can be repeated.

| Step | Who            | What happens                                                                                                                                                                                            | Server's state |
|------|----------------|---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|----------------|
| 1    | Owner's client | Only for somebody on the roster: signs a roster without them, as an automatic change that keeps their account mark, so their next token can put them back (§3.1.3)                                      | –              |
| 2    | Admin's client | Signs the notice and starts the reset (`POST /admin/users/{id}/encryption-reset`). In one transaction the server stores it, revokes the devices and drops sessions, push registrations and key packages | `removing`     |
| 3    | Admin's client | Signs the person's removal (§4.6) from every channel and from the `space_members` and `workspace_members` groups; members commit it, the keys rotate. **The server's memberships stay**                 | `removing`     |
| 4    | Admin's client | Finishes (`POST …/{reset_id}/finish`). In one transaction the identity key, key bag with all wraps, signed device list and what only they opened (below) go                                             | `waiting`      |
| 5    | The person     | Signs in anew. The server has no identity for them, so this is a first enrollment (§3.2): a new identity key, a new recovery kit, attested as usual                                                     | `enrolled`     |
| 6    | An admin       | Only where step 5 can't be attested: compares the code and signs the confirmation (D1)                                                                                                                  | `enrolled`     |
| 7    | Members' apps  | Take `K_new` by §6.7.2 and add the person back (§6.7.4)                                                                                                                                                 | `enrolled`     |

- **Access goes first (2), keys last (4).** A lost device may be in somebody's hands, so it is locked out before
  anything slow. The identity goes only once every removal is on its way, because from then on the person can
  enroll, and a removal would take the new device out with the old ones.
- **Cut between 2 and 4:** the console says that the reset was interrupted and offers "Continue" to everybody who
  may reset the person. Until 4 it can be **called off**: identity key and key bag are still there, so a kit found after
  all works again, on a new device.
- **Nothing new is set up while it runs:** the server refuses the person's new device and key while the state is
  `removing` (409 `encryption_reset_running`). Afterwards it takes a sign-in newer than the reset
  (`encryption_reset_sign_in`), or a lost device whose session at the identity provider still runs could take the
  account's new key. Signing out in the app ends that session, so signing in again is enough.
- **What it takes from the provider.** The time of the sign-in is the access token's `auth_time`. Without that claim
  the server has only the token's own time, `iat`, and a token refreshed after the reset passes for a new sign-in:
  the protection against the lost device is off. The server lets the person set up all the same, since refusing would
  lock everybody of such a provider out, and logs a warning. Map `auth_time` into the access token, or end the
  person's sessions at the provider before resetting (admin.md §3.2.7).
- **A lost answer:** the client sends the same reset ID again and gets the same answer.
- **`replace` is gone** from `PUT /me/identity-key`: it let any session of the person swap their identity without an
  admin. A reset is the only way.

#### 6.7.4 Groups

- **Old devices leave** channels and members groups by the admin's signed removal. Members' apps that verified the
  notice also remove what is left by themselves: in a direct conversation at once, as admins sign nothing there, in
  a channel after 5 minutes. This is a member's own signed change and is judged as always.
- **Coming back.** Each member's app remembers the conversations it saw the old devices leave, and adds the person to
  exactly those once it trusts `K_new`; ranked, so normally one commits. The server can't have an app add somebody to
  a conversation they weren't in. The addition is an ordinary one (§4.3) that the others judge as always.
- **Called off:** whoever the reset already removed comes back with the old key, as soon as a device of theirs is
  there again. A removal seen up to an hour after the news still counts as the reset's; later ones mean what they say.
- **History.** In channels the workspace's signed default, guests from the join on. In direct conversations
  **from the join on, always**: otherwise a faked or malicious reset would be a way to read somebody's private
  conversations. The contact keeps their copy; the reset person sees the conversation, empty, and both write on.
  This holds for everything but channels and members groups, and for every way of adding somebody: the return, an
  unfinished setup of a group conversation, a waiting addition, a member's own choice, a device added back, and the
  keys of an import (§4.10). An app applies it to whoever has a retired key in its account data, and to whoever the
  server lists with a reset that wasn't called off, verified or not: that can only lower what is shared. A key
  replaced by hand (§3) counts the same.
- **Members groups** take only people the signed roster vouches for (§4.3), by role or by a noted account, and give
  them the whole history as anybody who joins. Somebody the owners took off by hand stays out.
- **Notes to self.** The new device founds the group anew (§4.6, "Re-founding the notes"). Old notes stay unreadable.
- **A channel where nobody else is left** in the group has no member to let the person in. It stays listed and
  unreadable, and can be deleted. Founding it anew needs the re-founding chain of §4.6.5 (#1728).

#### 6.7.5 Roles

- **Workspace roles.** Step 1 takes the person off the roster, so the old key loses every authority at once, also
  where a stolen device still has it. Their next ID token names `K_new` and the same account, which puts them back on
  by the rules of §3.1.3; under the manual policy an owner adds them by hand. Only another owner resets an owner, so
  the roster never loses its last one.
- **Channel roles** (§4.6.1, §4.6.2). Signed roles name `K_old` and grant `K_new` nothing. The server's role stays, but
  members' apps don't act on it until somebody who may sets the role again. A strict channel whose only channel admin
  was reset needs a workspace admin for that.
- **Channels the person founded** with an anchor (§4.6.5) name `K_old` as the founder's key. Devices already in the
  channel go on; what the founder's key alone would prove to a new one isn't shown for `K_new`.
- **Meetings the person organizes** name their old key as host's. An upcoming one needs a co-host to let people in, or
  is planned again.
- **Organization recovery shares** of a reset admin were sealed to their old devices and are deleted; an owner sets the
  recovery up again (§6.3.1).

#### 6.7.6 What is lost, and what the server deletes

With step 4: identity key, key bag and wraps, signed device list, open recovery requests, scheduled messages (their
sender's device no longer exists), and personal calendars that are encrypted, since no key opens them any more. Kept:
messages and files in channels and direct conversations, calendars set to `server_readable`, profile, picture, status,
groups, share links and the audit log. Saved items, drafts and synced settings were in the key bag and start empty.

A legal hold on the person (admin.md §3.14) refuses nothing here, as no message is deleted; their scheduled messages
and calendars then stay on the server, unreadable.

#### 6.7.7 What people see

- **The person,** once set up again: a line on every page with the code of their new key and what to do with it, on
  desktop, web and phones, until the key is vouched for.
- **Admins:** who waits for a confirmation, and who was interrupted (admin.md §3.2.7).
- **Contacts:** nothing to do. Without a valid reset they see today's "security key changed" warning.

#### 6.7.8 Threats

| Attack                                                              | What happens                                                                                                                                                                                      |
|---------------------------------------------------------------------|---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| The server invents a reset                                          | No document verifies: a changed key the user decides on, as today. In groups the new device is refused                                                                                            |
| The server answers a **real** reset with a key of its own           | It has the notice, but neither an attestation for the person's noted account nor a confirmation: not taken. The code the person reads out doesn't fit it, so the admin's app refuses to sign      |
| It replays an old notice, or an old key with its attestation        | The notice names a key that isn't pinned; the old key is retired                                                                                                                                  |
| It withholds the notice or the confirmation                         | The contact sees an unexplained key change. Availability only                                                                                                                                     |
| It claims that a running reset was called off                       | That isn't signed. Until a member's app took the new key it would let the *old* key's devices back in, which helps only whoever also holds an unlocked old device. An admin sees the reset vanish |
| It leaves a conversation's member list short for the admin's client | The admin signs no removal there; the members' own removal still takes the old devices out                                                                                                        |
| An admin and the server sign and hand out a notice against an owner | While the roster names the key, the notice does nothing (§6.7.2), so members' apps don't throw the owner's devices out                                                                            |
| The server keeps a group conversation's setup open                  | It adds whoever is missing with the history, but never somebody who was reset (§6.7.4)                                                                                                            |
| It deletes the identity without a reset and lets the person enroll  | For everybody else the same as an invented reset. The person sees an ordinary first setup and takes the workspace root on first use again (§3.1.3), so it can't tell                              |
| A thief holds an old device                                         | Locked out at step 2, out of the groups at 3. Its session at the identity provider can't take the new key, if the provider states `auth_time` (§6.7.3)                                            |
| A malicious admin alone                                             | Can lock a member out and destroy their old messages, as deleting the account does; audited. Reads nothing: the new key is the person's                                                           |
| A malicious admin **with** the server or the person's sign-in       | Can take the person's place from then on, and gets no history of direct conversations. This is what D1 is about                                                                                   |
| A malicious identity provider                                       | Can attest a key, but can't sign a notice                                                                                                                                                         |

#### 6.7.9 Robustness

- **Network, restart:** every step is resumable (§6.7.3). Removals and additions are in the existing pending queue.
- **Offline for weeks:** a device reads on from the last revision it knows, whenever it is back. The server keeps
  resets as long as the account.
- **Clocks:** no decision reads a device's clock except the roster's freshness, as everywhere.
- **Large workspaces:** a device reads resets after it connects and when an event says so, never by polling, and keeps
  at most 500 unsettled ones; past that the oldest go, and their keys are compared by hand.
- **Old apps** don't know resets and show a key change; they refuse the new device's leaf until they are updated.

#### 6.7.10 Decision D1: who vouches for the new key where the identity provider can't

Local accounts, guests from outside, realms without the attribute, and members whose account no owner's app has
noted yet have no usable attestation. The new device shows a code of its key (128 bits of its fingerprint, eight
groups of four), and the person reads it to IT by phone or in person. The admin types it; the app never shows what it
expects.

**Decided (owner, 2026-12-22): one admin is enough, and the number is a setting.** It is the same trust the roster
already gives an admin, who can bring anybody into any group visibly. The price: one admin who works with the server
can pose as that person from then on. No old direct message is given away.

- **The setting** is `encryption_reset.confirmations_required` in the signed policy, 1 to 5, default 1. It is apart from
  `org_recovery.admins_required` (§6.3.1), which stays at its default of 2: a recovery opens old messages, a reset
  doesn't. A value below 1 counts as 1, and a policy that doesn't name it means the default.
- **More than one** needs no other protocol. The confirmation names no signer and no time, so all admins sign the
  same statement; the server keeps one signature per admin and hands out all of them, and a client counts the
  different people whose signatures verify. The admin who signed the notice may be one of them.
- **It covers only the confirmation.** Starting a reset takes one admin whatever the number, and a key the
  provider attests needs no confirmation.

Rejected: a fixed two admins, as an instance with one admin on duty could never finish; and each contact accepting on
their own, as every member of a channel needs the new pin before the person can come back.

## 7. Push notifications (Threema model, extended)

Threema's approach (from its cryptography whitepaper): the APNs payload is a secretbox ciphertext with
a key the client chose and sent to the server; Apple can't read it. The app decrypts it, fetches the
actual message from the server, decrypts it and shows a local notification with preview. On Android
the FCM message is empty and only wakes the app.

TeamCraft does the same, per platform:

| Platform                | Mechanism                                                                                                                                                                                                                                                                                                       |
|-------------------------|-----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| **iOS**                 | APNs with `mutable-content`, payload = XChaCha20-Poly1305(push key, {conversation, message ID, sender, the message ciphertext when it fits}). A **Notification Service Extension** decrypts it, takes the message ciphertext from it or fetches it (§7.3), decrypts that with the content key from the shared App Group keychain, rewrites the notification with sender + preview |
| **iOS calls**           | Call offer arrives as a normal encrypted push; the NSE decrypts it and calls `CXProvider.reportNewIncomingVoIPPushPayload` (iOS 14.5+), which wakes the app into CallKit. This is how Threema does it, and it avoids PushKit's rule that every VoIP push must ring                                              |
| **Android (Google)**    | FCM high-priority data message, encrypted payload → app wakes, decrypts the message it carries or fetches it (§7.3), shows local notification                                                                                                                                                                  |
| **Android (no Google)** | **UnifiedPush** (e.g. self-hosted ntfy), or a foreground service that keeps the gateway connection open (Threema's libre build does the latter)                                                                                                                                                                 |
| **Desktop**             | Persistent gateway connection; decrypt locally; native OS notification                                                                                                                                                                                                                                          |
| **Browser**             | Web Push (VAPID, RFC 8291 payload encryption) → service worker fetches + decrypts                                                                                                                                                                                                                               |

Details:

- The NSE only needs content keys (simple symmetric decryption), not MLS state. This avoids the classic
  problem of the extension and the main app both advancing the same MLS ratchet. Incoming MLS
  commits are left for the main app: the NSE never saves MLS state. A push it can't read from the
  store and the one fetched message is caught up on a probe that is thrown away
  (`notification_probe_for_push`, §7.2, §9.4).
- App and NSE still share the local database (App Group container + keychain access group). Like
  Threema's `ProcessCoordinator`, a cross-process lock ensures only one process syncs with the server at
  a time; Darwin notifications tell the other process to reload.
- iOS kills a suspended app that holds a lock on a file in the App Group container (0xdead10cc). The
  app closes the store, every SQLite connection of it (in WAL mode each holds a lock on the `-shm`
  file while open), and lets go of the cross-process lock whenever it may be suspended: after the
  last background job (the scene leaving the foreground, a push, a `BGTask`, a notification action)
  and when the background time expires (FFI `suspend` / `resume`, #2179). Keeping the database
  outside the container instead was considered and not chosen: the NSE reads it (§7.2) and writes
  the push bookkeeping (§9.4), so it would need a second, shared store and a sync between the two,
  and the process lock would still be a file in the container; closing the store covers both.
- A commit in a conversation where the user holds scheduled messages wakes their devices with a sealed,
  content-free push of its own kind, coalesced and rate limited (scheduled-messages.md, "The wake").
  Android: high priority, with `v=0` outside the sealed payload, which only this kind sets: Google learns
  that the device's user holds a scheduled message and that a group of theirs just changed, not which
  (accepted, scheduled-messages.md). iOS: silent, and iOS may defer or drop it.
- So that a phone holds the messages before the user opens it, also those it got no visible push for
  (the user was at the desktop, a channel notifies on mentions only), the server wakes it with a
  silent `sync` wake-up that names nothing, coalesced and at most one per user every five minutes by
  default (notifications.md, "Sync wake-ups"). Apple/Google (and a gateway) learn that a silent push
  went to the device, so roughly when messages arrived for the user while the phone was idle; no
  conversation, sender or count.
- Apple/Google see: that *a* push was sent to *a* device at time T. Nothing else, except the type and
  priority below and that FCM tag. (Through a push
  gateway, the gateway sees the same, plus an opaque ID of the sending server; §7.1.)
- The server decides *whether* to push using metadata it has anyway: membership, mute settings,
  attention (don't push to the phone while the user looks at a desktop), DND, and the mention list
  (§4.4). Details: notifications.md, "Push routing" and "Mobile push delivery".
- **What this shows the server, beyond content-free metadata it had before:**
  - *Attention:* desktop and web sessions tell the server whether the user looks at the app (focused,
    recent input, not idle, screen unlocked; never which window, what input or any content). They
    report transitions only, and "away" only once it lasted a minute, so short glances away never
    reach the server; the gateway heartbeats keep an attentive report alive as a lease. The server
    learns coarse "at the desktop / not at the desktop" periods, held in memory only, never stored or
    logged. Users turn it off in their notification settings ("Use desktop activity to hold phone
    notifications"), admins for the whole instance (`[notifications] is_desktop_attention_enabled`);
    without it a connected, active desktop holds phone pushes back as presence already did.
    Organisations with works councils or employee-monitoring rules should decide on it.
  - *DND:* the weekly schedule, the allow list of people who break through, whether urgent messages
    do, and the IANA time zone (sent only while the schedule has ranges) are stored on the server, so
    that routing works with every device offline. The time zone says roughly where the user is.
  - *Per-conversation filters:* per membership, whether `@channel` notifies (`default`, `notify`,
    `ignore`) and quiet hours (weekly ranges with offset and IANA time zone), so routing honours them
    with every device offline. Together with the `is_channel_mention` bit of a message the server
    learns which messages address everybody; it could tell that from the mention list of a message
    naming everybody before, but now also for messages naming nobody.
  - *Urgent breaks DND* (opt-in): with the option on, an urgent message reaches the user during DND, by
    default only in DMs and group DMs (`urgent_scope: direct`), so not everybody in a big channel can
    wake them; `everywhere` widens it. People on the allow list break through anyway.
- A forged `dismiss` (the server knows the push key) can only remove notifications; it never shows
  anything. The icon badge is the device's own count (docs/unread-model.md §4.6), so no wake-up can
  set it.
- The push key is chosen when the device first registers with a push service and kept while it
  stays with that service: the apps register their token again on every start and whenever the
  service hands it out again (a UnifiedPush distributor re-sends its endpoint after reconnecting),
  under the same key (`register_push_keeping_key`). A fresh key each time made wake-ups sealed in the
  meantime unreadable, and a registration whose answer was lost left server and device with
  different keys, so nothing could be opened until the next start (issue #826). Sign-out deletes the
  key; the next registration chooses a new one.
- Wake-up kinds: `message`, `mention`, `call`, `dismiss` (a notification was read on another device,
  a ring ended, or a meeting's notice was dealt with on another device: remove it; silent, APNs background push / FCM normal priority, never to Web Push),
  `scheduled_seal` (above), `sync` (catch up in the background, silent, names nothing; above) and `test`
  (diagnostics), and `meeting_reminder` and `meeting_start` (a planned meeting's time, docs/meetings.md
  "Starting"; alerts like a message, and a gateway is told `message`). Besides conversation, message,
  sender, thread, call and meeting IDs the sealed wake-up carries the send time,
  a meeting's start and, when it fits, the message's own end-to-end encrypted ciphertext (§7.3); all of
  it is inside the ciphertext. What push services
  and a gateway additionally learn is the push type and priority: that a push was a silent withdrawal
  rather than an alert.
- iOS calls go as mutable alerts on the app's topic, never as VoIP pushes: those need the separate
  PushKit token, and a VoIP push to the alert token is refused as a dead token. Forwarding to CallKit
  from the NSE needs the filtering entitlement below; until it is granted the NSE shows an
  "incoming call" alert instead.
- Keyword notifications ("notify me on 'deploy'") are matched on the client after decryption.
- Browser (implemented): the service worker opens the encrypted local store (§9.1) read-only, opens
  the wake-up with the push key and shows conversation and sender names. The message text appears
  if the store already has the message, or if the app left a still valid access token
  (`PushSession`, in the encrypted store) so the worker can fetch and decrypt it; otherwise the
  notification has names only. Like the NSE, the worker never touches MLS state. The page subscribes
  with the server's VAPID key (`GET /api/v1/push/web-key`), registers the subscription with a fresh push
  key, keeps the access token in the `PushSession` fresh, and tells the worker which database to open
  together with the notification texts in the user's language (`NotificationLabels`: "New message",
  "New message from {name}", "Photo", "Incoming call from {name}", "Mark as read", …), which the
  worker keeps in its cache: it has no translations, and no page may be open when a push arrives.
  These texts are UI strings, not secrets. Title and body follow the native apps' rules
  (`push_text::notification_text`, iOS `NotificationText`); the apps' subtitle (the sender in a
  channel) leads the body, as web notifications have none. A notification never goes out empty:
  when policy, device setting or a failure leaves no names or text, it still says "New message" in
  that language (issue #644). The server sends only the
  sealed wake-up; any "from <site>" line under the notification is the browser naming the app.
  A click on a notification focuses an open window or opens `/?conversation_id=<id>`.
  Browsers rotate or drop subscriptions on their own. The worker handles `pushsubscriptionchange`
  (subscribing again with the old subscription's key where the browser did not) and tells open pages;
  the page that owns the store (§9.4), at every start and on that message, compares
  `pushManager.getSubscription()` with what it registered and registers a changed or new one under
  the same push key (`Client::check_web_push`).
  So that pushes don't go to the old subscription until a page opens, the worker also tells the
  server itself (`POST /api/v1/push/web/subscription-change`, issue #145). It can't use the page's
  credentials (the access token in the `PushSession` has usually expired by then, and no long-lived
  token is kept for it), so the request proves knowledge of the **push key**, which the server holds
  anyway: `HMAC-SHA-256(HKDF(push key, "TeamCraft-v1 push subscription change key"), label ||
  device ID || SHA-256(old subscription) || SHA-256(new subscription))`. The server verifies it in
  constant time and swaps the subscription only if the old one is what it stores (compare-and-swap),
  so a captured request can't be replayed once the subscription moved on, and it can't change the
  provider, the push key or anything else. Every refusal is the same 401, counted by the per-address
  limits like a wrong token. The worker only reads the store (§9.4); the page re-registers as before,
  which is then a no-op on the server. A second rotation before a page opened finds the server
  holding the subscription the worker sent before (409); the worker then retries from the browser's
  `oldSubscription`. Browsers that don't hand one over leave that case to the page.
  *What the push key now also allows:* whoever holds it (the device's store, the server) can point
  the device's Web Push at another endpoint. That redirects wake-ups, which the push key opens anyway
  (conversation, message and sender IDs, never content), and can make the device miss pushes; it
  gives no access to messages, keys or the account.
- iOS caveat: an NSE must show every notification it receives, unless the app has Apple's
  `com.apple.developer.usernotifications.filtering` entitlement. Threema has it (its NSE entitlements
  set it to `true`), so getting it for an E2EE messenger is realistic. We request it; until granted,
  the server pushes only what will definitely be shown (DMs, mentions, followed threads,
  "all messages" channels).

### 7.1 Push gateway

Apple and Google only deliver to the holder of an app's signing identity, so a self-hosted server can't
push to the store apps of its publisher on its own. A **push gateway** ([push-gateway.md](push-gateway.md))
holds the publisher's APNs and FCM credentials and forwards the sealed wake-ups of any server. Every
server uses it the same way, including the publisher's own; servers with their own apps send to
APNs and FCM directly. Web Push and UnifiedPush never go through it.

The wake-up is sealed with the device's push key *before* it leaves the server, so a gateway handles
exactly what Apple and Google handle: a device token and ciphertext. Threat model:

- A **malicious gateway** can drop or delay pushes, refuse a server, replay a wake-up it has seen
  (the device reads or fetches the named message again; the device's record of shown messages
  suppresses the duplicate notification unless the wake-up is urgent) and correlate device
  tokens with servers and timing. It **cannot read** a wake-up (no push key), **cannot forge** one (a
  ciphertext it makes up fails authentication and is discarded by the app), and does not learn user,
  device or conversation IDs. Messages are never lost by a gateway failure: apps catch up when they
  run or reconnect; only the prompt notification is.
- A **malicious server**, or an attacker with a copy of a server's database, **can't use a device token
  through any other server's identity**: the app never gives a server the token, it seals it to a key of
  the gateway together with the one server that may push to it and an expiry (**bound token**, HPKE,
  push-gateway design.md §4). The gateway opens it and refuses it for any other server, after
  expiry, or after the app revoked it (when the user leaves or removes the server). A server can only
  push to the devices of its own users, bounded by gateway-side limits per server and per device
  token, a fixed alert text and topic, and a block list; it learns nothing and can't make the app show
  content. The app takes the gateway's key from the gateway itself, not through the server, and a
  store app uses the gateway it was built for, so a server can't swap in a key of its own.
- The server authenticates to the gateway with an Ed25519 key pair of its own (not related to any
  user, device or MLS key); that key authenticates the *server* only and protects no content.

### 7.2 iOS: catching a conversation up for a notification (issue #839, implemented)

The Android app catches a conversation up itself when a push names a sender the store does not know
(`Client::catch_up_for_push`, §7 above). The iOS notification extension must not do that on the
account's state: catching up advances MLS state (a welcome spends its key package; a commit moves the
epoch), and an extension that is killed by the system at an arbitrary point, next to an app that may
start at any time, could leave the shared store half-advanced or fork it from the app's copy. From
1.0.9 until this change it therefore stopped after fetching and decrypting the one message and showed "New
message" (with the sender's name where known) for the first message of a new conversation, after
every key change the app hadn't processed yet (a member or device removed, a member added "from
joining on", the rotation every 7 days or 10,000 messages) and for a sender's new device.

Since then the extension catches up on a **probe** (`notification_probe_for_push`,
`teamcraft_core::push_probe`) when the store and the fetched message can't show the push:

- **The store is an overlay** (`OverlayStore`) over the sealed store: reads go through, writes stay
  in memory and go with it. It only ever calls the store's reads; groups of writes, purges and the
  write tally stay in the overlay. Welcomes, commits and key bundles are processed there, so the
  welcome's key package stays on disk and on the server, and the cursors stay where they were.
  Written values are wiped when the overlay goes, as the memory store does.
- **The server is read-only** (`ReadOnlyApi`): every method of `ServerApi` is either a read that is
  passed on or a refusal that never leaves the device (commits, proposals and rejoin requests, key
  packages, read positions, messages, the gateway, uploads; also downloads of files and pictures and
  the identity provider's tokens, which a notification doesn't need). A method added to the trait
  doesn't compile until it is sorted into one of them. A refusal is an error that is neither a
  network failure to retry nor a server's 403 or 404, so the catch-up stops there with what it
  learned.
- **Bounded:** the probe follows the conversation's record, members, welcome and MLS backlog first,
  then fetches the one message again; only if that still fails (a sender's new device) does it read
  the messages and the senders' keys. Its writes may take 4 MB (`PROBE_OVERLAY_BYTES`, then they
  fail like a full disk), the whole wake-up 14 s (`PUSH_PROBE_BUDGET`; the system gives the
  extension about 30 s, the wait for the app's lock up to 8), and since everything is thrown away
  it may be cut anywhere: what the overlay holds by then is shown. The extension's own client is
  dropped before the probe's opens, so the MLS state is in memory once. The app calls the probe only
  with 12 MB available (`os_proc_available_memory`), otherwise the preview without it.
- What the notification shows is the same as for any push, and the push bookkeeping is written as
  before (§9.4). The app later processes the same welcomes and commits from the server, as if the
  probe hadn't run. The `PRAGMA data_version` check of the MLS save (§9.5) stays.

Not chosen: letting the extension write again "only while the app isn't running", under a file
lock. iOS ends suspended apps that hold locks on files in the App Group container (0xdead10cc), and
a real second writer would need a generation counter and a targeted reload in the app of MLS state,
sync state, key bag, conversations and device keys whenever it takes the lock.

Neither the push nor the keys in the shared Keychain access group change; the server sees the same
reads a catch-up makes (lists of the conversation's record, members, MLS queue and messages) and none
of its writes.

### 7.3 Message in the wake-up (issue #1670)

A push for a message the device doesn't hold yet used to cost a fetch (`GET
/conversations/{id}/messages`), mostly on a connection that was cold after a pause: radio wake-up, DNS,
TCP, TLS, and before that the wait for an access token. The wake-up now carries the message itself
when it fits, still end-to-end encrypted:

- **What.** `message` (`PushedMessage`) in the sealed wake-up of a `message` or `mention`: the client
  message ID, the sender's device, the content key ID and the ciphertext exactly as the server stores
  them. Conversation, server message ID, sender and thread are the wake-up's own fields. The mention list
  stays out. Only the server's copy of the ciphertext goes in: no plaintext, no key.
- **Size.** Every visible wake-up (`message`, `mention`, `call`, `meeting_reminder`, `meeting_start`,
  `test`) is sealed to exactly **2048 bytes**: the JSON, then spaces up to that size, inside the AEAD
  (`seal_wakeup_padded`; JSON readers skip trailing whitespace, so older apps read it unchanged). That is
  a push gateway's default `max_sealed_bytes`, and 2731 characters base64url, which leaves room under
  the 4 KB of APNs and FCM next to the alert or the data key. A message whose wake-up doesn't fit (a
  ciphertext of more than about 1.2 KB; with signature, nonce and key ID that is a text of more than
  about 1000 bytes of UTF-8, so most chat messages fit) goes without it, padded the same; the server never copies a ciphertext longer than could
  fit (`MAX_PUSHED_CIPHERTEXT_BYTES`). A push service that refuses the padded size anyway (a gateway
  configured below 2048, `413 payload_too_large`) gets the wake-up again without the message and
  unpadded, as before this change; that provider then gets every wake-up that way for an hour, and its
  push health counts the refusals (`too_large_count`). Silent kinds (`dismiss`, `scheduled_seal`, `sync`) carry no message
  and are not padded: their priority tells them apart anyway.
- **On the device.** `push_preview` reads the store first, then the carried message, then fetches.
  The carried message is checked as a fetched one is: it is put together with the wake-up's
  conversation, sender and message ID, so a server that names another conversation, sender or device
  makes it fail to decrypt (they are bound into the message's AEAD data and signature); a sender
  device that had left the conversation is refused; unsigned messages are never shown. Anything that
  doesn't read (no content key yet after a rotation or an added member, a commit the device hasn't
  processed, a sender's new device) is no error: the push goes on exactly as without it, to the fetch
  and the catch-up (Android: the app's client; iOS: the probe, §7.2), after which the carried message
  reads from the same wake-up. The notification extension still never touches MLS state; decrypting
  needs only the content keys of the key bag.
- **No duplicates.** A message is announced by its push only, as before: the device's record of shown
  messages (`push_guard::is_duplicate`) catches the same wake-up delivered twice (a retry, a gateway's
  replay), and the sync that later stores the message shows nothing of its own.
- **Not in the retry queue.** A wake-up waiting in the server's retry queue (notifications.md, "Mobile
  push delivery") is stored without the ciphertext, so no copy of it outlives a retention purge in that
  table; a retried wake-up has the device fetch.
- **Compatibility.** Older apps ignore the field and fetch; older servers don't send it; the push
  gateway's contract is unchanged (it forwards `sealed`, at most 2048 bytes by default).

**What this leaks, and to whom:**

| Party                                   | Before                                                                                               | Now                                                                                                                                                                                                                                                                 |
|-----------------------------------------|------------------------------------------------------------------------------------------------------|---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| Apple, Google, a push gateway           | A sealed wake-up whose length varied by some bytes with the IDs, thread, badge and meeting           | Every visible wake-up has one length: nothing about whether it carries the message, how long the message is, or (unlike before) whether it names a thread. Push type, priority and timing as before                                                                 |
| The same, plus the push key             | Conversation, message and sender IDs, badge, times                                                   | The same, plus the message's ciphertext under the conversation's content key: unreadable without that key, as on the server                                                                                                                                         |
| An on-path network observer             | A push arrived (its timing on the push service's connection); whether a fetch to the server followed | The same; whether a fetch follows now also tells a message of more than about 1 KB from a shorter one (or one the device couldn't read yet): about one bit per message. Accepted: hiding it would take a fake fetch for every push, against the point of the change |
| The same, plus the device's whole store | Could read the IDs; the content needed the server's copy of the message                              | Can read short messages from captured wake-ups without asking the server. Whoever holds a device's store holds its content keys anyway and would read the server's copies with its tokens; the push path adds no new key, only a new place                          |
| The server                              | Holds every ciphertext                                                                               | Nothing new                                                                                                                                                                                                                                                         |
| Retention                               | —                                                                                                    | Apple, Google (and a gateway in transit) may keep an undelivered wake-up for its TTL (`push.ttl_secs`, 1 day by default) after the message was purged on the server: doubly encrypted, as above                                                                     |

Size and cost: a visible push is 2 KB instead of a few hundred bytes, against a fetch saved for most
messages; silent pushes stay small.

## 8. Calls

Calls use DAVE (see ARCHITECTURE.md §6): an MLS group per call (members are devices) and per-frame
encryption of media; the SFU only forwards encrypted frames. The SFU is DAVE's *external sender*: it
proposes adding and removing members, but members create the commits and the SFU never holds media
keys.

**Binding DAVE keys to devices.** DAVE v1 signs MLS with P-256 keys, while device keys are Ed25519
(§2), so a device can't use its device key as DAVE credential key. Instead:

1. For every call a device generates a **fresh P-256 key pair** (never reused across calls) for its
   DAVE MLS leaf.
2. It signs a **call key binding** with its device key: `{ call_id, user_id, device_id, DAVE public
   key, not_after }`, domain-separated with the label `TeamCraft-v1 call key binding` (`not_after`
   10 minutes after signing, by the signer's clock). The binding travels to the SFU with the
   DAVE key package; the SFU hands it to the members together with the proposal to add the device,
   and to a joining device together with the welcome (the bindings of the existing members).
   **Where the device key is.** The device key signs where the client core runs. In a browser
   whose core runs in a dedicated worker (§9.1, #2397) that is not the page that runs the call:
   the call engine then holds its key package back and asks for the binding
   (`CallKeyAuthenticator::signs_later`, `CallEngineEvent::KeyBindingWanted`); the page asks the
   worker (`core_sign_call_key`), which signs with the signer it kept from preparing the call, and
   hands the binding to the engine, which sends the package then. A binding of a key the session no
   longer has (the SFU started the group over meanwhile) is dropped; one that couldn't be signed is
   an encryption failure. The device key never leaves the worker. The worker signs only for the
   call its page prepared last (`core_prepare_call`: that conversation and the call ID of its join
   token) and refuses any other conversation or call ID; the page tells it when that call ended
   or its calls stopped (`core_forget_call_signer`), and nothing is signed until the next
   preparation (`worker_call_signer.rs`). To verify the others' bindings the page gets the call's
   devices from the worker as certificates the worker verified
   (`VerifiedDevice::to_bytes_verified`, and on the page `from_bytes_verified_elsewhere_unchecked`,
   which checks no signature: behind the crypto crate's `device-handoff` feature, which only the
   web UI turns on, and only ever fed from the worker's channel, which only the page's own core
   writes to).
3. Members verify a binding against the device's certificate (§3, the same `VerifiedDevice` as in
   chat) and reject it if it is for another call or another device. **Time.** Only a joining
   device's binding (the one that comes with the proposal) is checked for time, by the verifying
   member's clock against the signer's `not_after`; neither clock is trusted, so both checks
   allow `CALL_KEY_BINDING_CLOCK_LEEWAY_SECS` (one day): a joiner's binding is accepted until
   one day after its `not_after` (so up to 24 h 10 min after signing by a correct clock) and
   refused if its `not_after` is more than 25 h ahead. The day is deliberate: guests bring
   PCs with a wrong time zone (up to 14 h off), Windows reading the hardware clock as local time
   (an hour or two) or no time sync, and a refused binding throws them out of the call. The window
   is not what stops a replay (below). The bindings in a welcome belong to devices already in the
   group, signed when each of them joined, possibly hours ago; the members present then checked
   their time, so a late joiner checks them without it (before, every device that joined more than
   10 minutes after the others was refused and left the call).
   **What a binding vouches for.** A device is added only with its own binding, in the proposal
   that adds it and checked as a joiner's: a key that only came with a welcome, or with an earlier
   proposal, vouches for nobody's addition. After a welcome or a commit each member keeps the
   bound keys of the group's members only. Once a device leaves the call its bound key is retired
   for the rest of the call on every member that saw it leave: a proposal that brings that device
   back with the same key (the SFU replaying its old binding and key package) is refused there
   (`RetiredKey`); a device that really comes back joins
   with a fresh DAVE key and binding. A member that was reconnecting meanwhile retires the keys of
   the devices missing from the participant list of its rejoin. Each engine remembers at most
   `MAX_RETIRED_CALL_KEYS` (4096) retired keys, the oldest evicted first. **Limits:** a device that
   joined after the departure never saw the key and can't retire it; for such a late joiner a
   replayed binding is caught only by the time check, so the SFU can propose the departed device
   to it again within the one-day leeway (a device that shows as present but holds none of the
   group's keys: the member's leaf must still be signed with the bound key, which the departed
   device discarded when it left). Members that saw the departure refuse that proposal, so it is
   never committed while one of them is in the call. Across calls the call id stops a replay. A welcome binding without
   a time check doesn't let the SFU swap or invent a key either: the member's MLS leaf must be
   signed with the bound key, which only that device holds.
   Before committing proposals, and after every epoch change, each member checks that every other
   member's MLS leaf signature key equals the key in that member's verified binding. A mismatch or a
   member without a verified binding stops media for the call (no unencrypted fallback).
   **Overlapping departures** (#2563). The SFU batches a leave that comes while a transition is in
   flight into the next commit, so the commit that removes the first leaver can still have a second
   one, whose key the member already retired when the SFU said it left. After a commit such a
   leftover passes only if its whole leaf (position, signature and encryption key) is the one it had
   before the commit, which was verified when it came in, and its key is the one retired for that
   device. The grace is bounded twice, since the SFU's "left" alone must not let it keep a departed
   or removed device in the group: **one commit**, the first one processed after its leave (any
   later commit that still has it stops media, so the SFU can't carry it through further adds or
   rekeys), and **a deadline** of `DEPARTED_MEMBER_REMOVAL_TIMEOUT` (15 s) from the leave, checked
   on the engine's timer: a device the commit carried that is still in the group then stops media
   (`EncryptionFailed`), and a commit that first carries it after the deadline gets no grace. The
   15 s are what an honest SFU needs: the carrying transition executes (at most
   `DAVE_TRANSITION_TIMEOUT`, 5 s), then the removal is proposed and committed within one commit
   deadline (10 s). Until then the carried device could decrypt at most that one new epoch, which
   the SFU no longer forwards to it, the same exposure as a removal that comes a deadline later
   (below). A proposal that brings it back is still refused. Anything else without a verified key,
   a new or changed leaf included, still stops media at once.
4. Members only accept proposed devices that are on the call roster they trust (from the server,
   verified like chat membership); the SFU's own list of expected members is not trusted.

**Short reconnects** (#1762). A member whose connection drops keeps its DAVE leaf, and its device
keeps its MLS state, for `TEAMCRAFT_SFU_DAVE_RESUME_GRACE_SECS` (default 10). Back within it, the
rejoin's `join` names the epoch the device holds; when the group is still at that epoch and no
change is under way, the SFU answers `dave_resumed` and the device carries on with its keys, so
nobody re-keys. Otherwise (it came back late, somebody joined or left meanwhile, a transition was in
flight) the leaf goes and the device joins with a fresh key package and binding, as before. Before,
every lost connection removed the leaf at once and the rejoin added a new one: two epochs for
everybody per flap, and on a lossy link a member flapping every few seconds kept the whole call
re-keying and left other members without keys for some senders. The trade-off: a device whose
connection dropped can still decrypt, for the grace at most, what the others send meanwhile, which
the SFU doesn't forward to it; it was admitted and nothing about its membership changed. Leaving the
call, being removed by a host, and the end of the grace still take its leaf (and the key) at once.
On a resume the device checks the group's leaves against the bindings it verified before the loss;
a key of a device that left meanwhile stays retired. `0` turns resumes off; the SFU refuses a grace
above 30 s at startup.

What the device checks itself, since the grace is the SFU's word:

- **Nothing flows on the held group until the resume is checked.** From the loss until
  `dave_resumed` (which the SFU sends right after `joined`) the device encrypts and decrypts nothing
  with it and doesn't count as secured. Anything else after `joined` means the group wasn't resumed:
  the device drops it, answers an external sender with a fresh key package, and otherwise joins again
  on a new connection without asking to resume.
- **The signed roster decides, not the SFU's participant list.** A resumed group whose leaves include
  a device off the trusted roster, or one the rejoin's list no longer has (it left meanwhile), is
  dropped the same way and the device joins afresh. That isn't a compromise: an honest SFU would
  never resume such a group, so the device just doesn't carry on in it.
- **The client bounds the window.** The device asks to resume only within 30 s of the loss
  (`MAX_DAVE_RESUME_AFTER`), whatever grace the SFU applies. Within that a hostile SFU can still
  keep a lost device's leaf longer than configured, as it can already delay forwarding a removal; it
  can't extend it past the client's bound, or bring the device back into a group that changed.

This way the SFU can neither add a device of its own choosing nor swap a member's DAVE key: the
calls are verified with no extra prompts, and the DAVE privacy code and per-member verification codes
remain available for out-of-band comparison. Meeting guests without an account get an ephemeral
key and are shown as "Guest (unverified)".

**What a member checks in a welcome and a commit** (`davey` 0.2.0, #1541). A welcome is accepted
only for this call's MLS group (the group ID is the call's), for the device's latest key package,
with this call's external sender, and when every member it names is on the roster the device trusts
plus the device itself (`recognized_user_ids`; without a trusted roster the SFU's participant list,
reported as an untrusted roster, as for proposals). No group may hold two leaves of one device: a
proposal, welcome or commit that would is refused. Proposals must be the external sender's Add or
Remove proposals for the current epoch in plaintext; a commit must be a member's commit for the
current epoch that references queued proposals only. A device accepts a commit from its own leaf
only if it is byte for byte the commit it sent (openmls 0.9 would stage a mismatching one without an
update path; `crates/vendor/davey/VENDORED.md`, change 2).

**Transitions** (#1541). Processing a commit or welcome changes no frame key by itself. The member
*prepares* the transition: it installs the new epoch's decryption keys at once (and keeps the
previous epoch's for 10 s, so frames still under way decrypt) and only then switches its own
encryption key, when the transition is *executed*. The SFU numbers every commit after the founding
one with a transition id (DAVE's `transition_id`, never 0), sent with the commit and the welcome to
each member that joined with `dave_transition_mode: coordinated`. Each of them answers
`dave_transition_ready` once it has the keys; when all of them have (or left), the SFU sends
`dave_execute_transition` and they switch together, so no receiver misses frames at the change.
Without an id (the founding commit, an older SFU, a member from before #1541) the member prepares
and executes at once, as before.

The SFU's say in this is about timing only. It can't make a member encrypt with a key the member
didn't derive from its own MLS state, and executing a transition it never prepared does nothing. It
can delay an execution, but a member that hears none executes by itself 5 s after preparing
(`DAVE_TRANSITION_TIMEOUT`). A transition prepared while another still waits keeps the earlier
one's deadline, so chaining commits (forcing rejoins, say) doesn't push the switch back: at most
5 s after the commit that removes a member (up to one SFU deadline, below, more after it left in
the UI), nobody encrypts with a key it holds. Until then the
departed member could still decrypt media it gets; an honest SFU no longer forwards any to it. The
SFU executes once every member is ready or gone, or when its own deadline passed
(`TEAMCRAFT_SFU_DAVE_TRANSITION_DEADLINE_MS`, default 2 s, checked on the room's 100 ms timer;
#1544), so a member that never says it is ready (a hostile one, one whose welcome waits for a roster
refresh) holds a joiner without keys for 2 s, not for the members' 5 s. It logs how many members
weren't ready, never which. The next proposals wait until the transition in flight was executed,
so the next commit no longer forces an execution before most members are ready (frames lost at the
switch at a busy meeting start); joins and leaves meanwhile are batched into the next transition.
A removal therefore reaches the group up to one deadline later; the SFU stops forwarding media to a
departed member at once. There is no downgrade: TeamCraft has no
counterpart of DAVE's `prepare_transition` to protocol version 0 (opcode 21), and the engine always
prepares version 1, so the SFU can't switch a call to unencrypted media.

**Proposals nobody commits** (#1555). Every member commits the SFU's proposals and the first commit
wins, so they stall only when every committer stays silent: its session is broken, it is hostile,
or it refuses a joiner whose call key binding it can't verify (above). Without a way out no
later join or removal would ever be proposed: joiners would get no keys, and a member that left
would stay in the group with the current epoch's key. Proposals can't be taken back (the members
hold them for the epoch; computing their references at the SFU would need MLS internals), so the
SFU starts the group over when no commit arrived within `TEAMCRAFT_SFU_DAVE_COMMIT_DEADLINE_SECS`
(default 10 s, long enough for a member that first refreshes its roster):

- Every member gets `dave_external_sender` again. The engine takes it as "start over": it drops its
  DAVE session with every key and every change held for it, creates a new one (a new signature
  key, so a new key binding) and answers with a fresh key package. A broken member is repaired by
  that, and the new group holds only those still in the call, so a member that left is out.
- The joiners of the stalled proposals keep their key packages, with a strike. A device with a
  strike never founds the new group while one without can, and is proposed alone, after every
  member that started over came back (or one deadline passed), so a further stall is its own. At
  its second strike it is refused and told so: `dave_refused` with `retry_after_secs`. Strikes and
  refusals belong to the device, not its connection: they last
  `TEAMCRAFT_SFU_DAVE_REFUSAL_WINDOW_SECS` (default 300) after the last stall, reconnects
  included, so a device nobody accepts costs the call two restarts per window, not per reconnect.
  A key package of a refused device within the window is answered with `dave_refused` (the time
  left), and restarts nothing. A joiner that gets in loses its strikes. A call remembers at most
  256 such devices; beyond that the one whose strikes expire first goes.
- A removal that came in the same proposals as a refused joiner (a member left while the joiner
  waited) waits for that restart too: the leaver keeps the epoch's key for up to the commit
  deadline (10 s by default). Members whose engine refused a joiner mark its tile as not verified
  (`MemberRefused`), so nobody takes it for an ordinary participant.
- The refused device stays in the call without media keys, and its user sees why: "Your device
  couldn't be added to the call's encryption", with Leave, and Try again once the window passed
  (web and desktop; the Android app says when calling back may work). An SFU that never says so
  (an older one, a lost message) is covered by the engine's own safety net: with others in the
  call, a key package that brings no secured media within 60 s (`ENCRYPTION_SETUP_TIMEOUT`, above
  the longest wait the SFU allows a joiner with one strike) shows the same failure, with no wait.
  Alone in a call nothing counts: nobody could add the device.
- A commit sent before the restart can't be taken for one of the new group: a member's signaling
  stream is ordered, so it reaches the SFU before that member's new key package, while the member
  isn't a committer of anything.

Each joiner thus costs the call at most two restarts per refusal window, each a gap of a round trip or two in the
members' media; the SFU logs counts only. The SFU learns nothing new and gains no power: it could
always drop media or force rejoins, and the new group is built with the same checks (expected
participants, key bindings, trusted roster) as the first. One hostile member that is the only
committer can keep newcomers out (it can't tell which side is at fault, and keeps the member); it
can't read anything it couldn't before. Clients from before #1555 can't drop an established
session: they stay out of the new group until they rejoin, and hold a waiting joiner up for one
deadline only.

**Nonces.** Every frame's AES-GCM nonce comes from the sender's per-epoch key ratchet and a counter.
Installing the current epoch's key again (a repeated prepare for the same epoch) continues that
counter; before `davey` 0.2.0 it restarted it and so reused nonces under one key. Tests in
`teamcraft-media` (`dave.rs`) and in the vendored crate check that it doesn't. Receivers track
missing nonces (at most 1000) and refuse a nonce that was used. Frames that fail for want of a key,
for an invalid nonce or for authentication are counted by cause (`DaveFrameStats`); the counts go
into the call's statistics and the log line at its end (numbers only).

**Meeting links** (docs/meetings.md, "Links"; §4.6, "Meeting guests"). A meeting's link is
`<base>/meeting/<token>#v=<organizer's key fingerprint>`: the token is random (192 bits) and only
lets its holder knock at the lobby; the fragment is public data. Members already in the meeting
chat are in; any other member knocks. Old links under the snowflake ID (`/meeting/<id>`) still
open the meeting, but always through the lobby, also in meetings without one. Neither kind of link
carries a key: the chat and the call are encrypted to a guest only after an organizer's device
added the guest's own ephemeral device to the chat's group (a new epoch, the welcome sealed with
HPKE to the guest's key package), and the guest's device then joins the call's DAVE group as a new
member, another new epoch. Media of earlier epochs stays out of the guest's reach, and removing the
guest starts an epoch without them in both groups. Guests stay "Guest (unverified)" for everybody.

**Who signs in the browser.** The web client's call engine is a wasm module of its own
(`teamcraft-web-calls`, loaded by the page; `teamcraft_client_api::page_calls`). It never holds the
device key: the page prepares the join with its client core and keeps a `DeviceCallKeyAuthenticator`
(the core's signer and the conversation's verified devices); the module asks the page through
JavaScript callbacks to sign its fresh DAVE key (step 2) and to verify the others' bindings (step 3),
and gets back only the signed binding or the verified DAVE key. Both run in the same page and origin,
so this adds no party: whoever can run script in the page could use the core's signer anyway (§9.3).
A rejoin prepares again, so the trusted roster follows membership changes; so does a device added
to the conversation during the call (§8.2, "Membership"): the module asks the page's `roster`
callback, and the page refreshes its authenticator with the core's devices.

**Calls and browser tabs** (#440). Only the account's active tab runs the core (§9.4), so only it
holds the signer, prepares joins and runs the call module. Inactive tabs show no app, so they have
no call to sign for, and nothing signs for them: the tab channel (`BroadcastChannel`) carries no
call key binding, join token or verified device list in either direction. A relay where an inactive
tab asks the owner to sign its DAVE key was weighed and left out:

- It would turn the owner into a signing service for messages on a channel that every document of
  the origin can post to, with no sender authentication. The owner could only check what a message
  claims (a call of a conversation it knows, a fresh key, a short `not_after`), not that the key
  belongs to a call module the user started in a tab of this account; a binding is enough to put a
  key into the call as this device (step 3).
- The media keys would live in a second page next to the one with the device key, and two pages of
  one device would compete for its single place in a call (a device's new connection replaces its
  old one, "Lost connections" below).
- Since #744 there is nobody to call from: only one tab shows the app.

Calls move with the app instead, without a reload. The tab that takes the app over mounts it afresh
and loads the call module, which prepares and signs with that tab's core. The tab that hands it
away stops the module before its core stops: a running call ends (the takeover waits for the user
to agree to that; a call the user already hung up doesn't count, though the module takes a moment
to end it), a ringtone stops, and the module drops the page's callbacks and its device and
permission listeners. Its keys go with the call: the fresh DAVE key pair, the prepared bindings and
the verified roster are per call and per page, and a later call in either tab prepares anew.

**The SFU's certificate.** Clients reach the SFU over TLS (QUIC). Normally its certificate chains to
a trusted root. For test and development setups with a short-lived self-signed certificate, the
server can hand out its SHA-256 with the join token (`[calls] sfu_certificate_sha256`, several while
one replaces another): browsers pass them as `serverCertificateHashes`, the native clients accept
the same ones. Every rejoin uses the hashes of its own fresh token, so an SFU restarted with a new
certificate is reached again. A compromised server could point clients at an SFU of its choosing this way, but it can do
that through `sfu_url` already, and the SFU only ever sees DAVE-encrypted media and verified
bindings: the hash decides reachability, not confidentiality.

**Lost connections** (ARCHITECTURE.md §6.5). A QUIC connection that migrates to another network
keeps its DAVE state; nothing changes for the keys. A connection the SFU loses (idle timeout) keeps
the device's call slot for a grace period, but not its DAVE leaf: the SFU proposes removing the leaf
at once, so the others move to an epoch the absent device has no keys for (it may be offline for
good, or the loss may be someone cutting it off). When the device rejoins on a new connection, it
discards its DAVE state and joins like a new member: a fresh P-256 key pair (step 1), a new call key
binding (step 2), verification by the others (step 3) and a welcome. The same happens when a
device's new connection replaces one the SFU still had: the old leaf is removed before the new one is
added. Media from and to the device pauses until the welcome; there is no unencrypted interval. RTP
sequence numbers and timestamps continue across the rejoin – they are unencrypted RTP header fields
the SFU sees anyway, and DAVE's per-frame nonces come from the new epoch's ratchets, so nothing
repeats.

**Resent video packets** (#1762). On a lossy downlink a receiver names the video packets it is
missing (`nack`: track, layer and RTP sequence numbers) and the SFU sends them once more, to that
receiver only, from a short history of what it forwarded (`TEAMCRAFT_SFU_RETRANSMIT_WINDOW_MS`,
1 s). The SFU resends the datagrams exactly as it forwarded them: still DAVE encrypted, with the same
RTP header, only restamped with the receiver's transport sequence number like every other datagram.
It decrypts nothing and gets no new information: which packets a receiver lost was visible to it
anyway (the loss of its own QUIC path, and the transport feedback the receiver sends for bandwidth
estimation). A resent frame decrypts like the original, so it can't be used to inject anything; a
duplicate is dropped by the receiver before reassembly, and a frame repeated after it was shown is
too old to be reassembled again. Audio isn't resent (Opus conceals and corrects losses itself, and a
resent frame would be too late to play).

**Repaired uplink packets** (#2189). When a publisher's packet doesn't reach the SFU, the SFU names
it to the publisher (`retransmit_requested`: track, layer and RTP sequence numbers), and the
publisher sends that packet once more from a short history of what it sent, byte for byte as the
first time: the same DAVE ciphertext and nonce, nothing encrypted anew, so no nonce is used for two
plaintexts. The SFU learns that the packet was lost, which the gap in the sequence numbers and the
transport feedback told it already; it decrypts nothing. A hostile SFU could ask for packets again
and again: the publisher answers only within its retransmission budget (a share of its uplink
estimate) and only with packets it sent within the window, and receivers drop the duplicates.
**Probing links at the start** (#1762). The padding trains that measure a link when a device joins
(ARCHITECTURE.md §6.3) carry zeros on a stream nobody publishes; the SFU and the client learn only
how much arrived when, which they see of every datagram anyway.

**A stalled capture** (#1805). A frame's fragment header has a flags byte outside the DAVE
payload: bit 0 marks a keyframe (the SFU needs it to switch layers), bit 1 says the sender's own
capture stalled (it gets buffers from its source it can't use, so the frames it sends repeat one
picture). Viewers use the bit to tell that from a still slide, which sends the same repeats, and
show "X's video isn't updating". The bit is in the clear because the media path has no
member-only channel that older clients would ignore: anything inside the DAVE payload goes to
their decoders.

- **What the SFU learns:** whether a stream's repeats are a stalled capture or a still picture,
  over time. That is new (in the traffic both look the same) but low-sensitivity metadata: it
  says something about the sender's device, nothing about the content, and the SFU sees already
  when a share sends one small frame a second.
- **It is not authenticated:** the server can set or clear it. Viewers take it only from frames
  that decrypted and went to the decoder in order (a resent or forged packet changes nothing),
  and raise the hint once per change, but a hostile SFU can still flip it on genuine frames. So
  the hint and the freeze telemetry are advisory; nothing about keys or membership depends on it.
- **A network observer** learns nothing: the transport is encrypted.
- Older SFUs and clients ignore unknown bits.

**Joining too often** (#1227). Every join re-keys the call twice: the device's leaf is removed when
its connection goes, and added again with its new key package. A member with a valid join token
(60 s) who loops connect, join, drop would make every other device in the call re-key with each
cycle, and leave the SFU a session waiting through the grace period with each one. So the SFU paces
joins per call and device, in the one function both transports admit through (`server::admit`): a
burst of 5 joins, then one more per 10 s (`SfuConfig::rejoin`). A join over that whose turn comes
within 2 s waits for it before it is admitted, holding only its unjoined slot; a later one is refused
with `rate_limited` and `retry_after_secs`, before the room or the DAVE group see it, so a refusal
costs nobody a re-key. A lost session's wait through the grace period ends as soon as its device is
back on a newer one, so a looping device leaves at most one waiting behind. That bounds what one
looping device costs the call to about two commits per 10 s.

**Moving to another connection is no join** (#1309). A call on the WebSocket fallback moves back to
QUIC with `switch` instead of `join` (ARCHITECTURE.md §6.6): the session keeps its slot and its
leaf, so the group doesn't re-key and the move takes no turn of the join pace. What lets a
connection take a session over is a random 32-byte secret of that session, sent only in its own
`joined` over its own TLS connection, compared in constant time, good once and only while the
session runs. It proves the new connection belongs to the client of the old one; it is no key, and
nothing of DAVE or the call key bindings changes. Somebody who could read the old connection (a
TLS-intercepting middlebox, as above) could take the session's place with it, the same as with the
join token on that path: signaling and RTP headers, not media, which stays bound to the device's
DAVE key.

What a legitimately flapping client gets: its own pace first. A client that loses the call within
30 s of rejoining waits before the next rejoin, 1 s and doubling up to 10 s (with up to half of it
again as jitter, never less), which keeps it below the SFU's pace; a stable stretch resets it. If
the SFU still refuses a join (an older client, or several devices of the user coming back at once),
the client takes the refusal as a failed attempt: the call goes on as "reconnecting" and tries again
after `retry_after_secs`, within the reconnect grace period. Only an older client, which ends the
call on any refused join, can lose a call this way, and only after looping more than the burst
within seconds. The limit doesn't weaken anything: it decides when a verified join is admitted,
never whether a device may be in the call.

### 8.1 Call backgrounds

Backgrounds are composited on the sending device before encoding, so the SFU and other participants
only ever see the result. The pictures themselves:

- **Own pictures** (per user): encrypted like attachments (§4.5), with a fresh key each, and stored at
  `/me/backgrounds`. The key, hash, name and size are account data in the key bag (§6.4), so only the
  user's devices can open them, and they sync to those devices; a `key_bag_update` gateway event makes
  the other devices sync right away. Before upload the app re-encodes the picture as a JPEG, which drops
  metadata such as the place a photo was taken.
- **Organization pictures** (admin.md §3.5): stored unencrypted, because they aren't secret from the
  people who would see them in calls, and an organization-wide key would need its own distribution and
  rotation for no gain. Integrity is what matters: the owner-signed workspace policy (§11, admin.md
  §2.3) lists each picture with its SHA-256, and clients use a picture only after its hash matches the
  policy they verified, so a compromised server can't swap a picture for another. The server checks
  that listed pictures exist with the stated size, so owners can't publish one nobody can fetch.
- **Built-in pictures** are drawn by code (`teamcraft-media`), so they need neither files nor downloads.

Old owner clients that re-sign the policy (after a roster change) without knowing `call_backgrounds`
drop the section, which means `free` until an up-to-date owner client signs again; update owner devices
before using organization backgrounds.

### 8.2 Notetaker: a participant that sends call audio out (issue #975)

The notetaker is an AI participant that transcribes a call and posts a summary into the call's
conversation. It **ends end-to-end encryption for the calls it is in, by design**: it can only hear a
call as a member with DAVE keys of its own, and what it hears leaves for a transcription service. The
product decision is to offer it anyway, off by default, and to make every consequence visible. This
section says what it is, what leaves, and what protects participants.

**What it is and where it runs.** `teamcraft-notetaker` is a headless client like the bridge (§13): a
bot account (`POST /api/v1/admin/bots`) with a device of its own, identity key, MLS leaves and
encrypted local store (`teamcraft-core`), and the native call driver (`teamcraft-media`) for calls. It
is a separate process, not part of the server or the SFU, and runs on a host the organization trusts
(next to the bridge, or on a machine of its own). It can run on the server's host, but whoever
controls that host can then read the audio and transcripts the notetaker handles, which is what the
rest of this document keeps the server from. In a call it is an ordinary participant: its device must
be in the conversation's MLS group, its call key binding is verified like everybody's (§8), it gets
the media keys through the normal welcome, and it is in everybody's participant list.

**What leaves, and where to.** The notetaker decrypts each participant's audio frames (the SFU sends
one stream per speaker, so the speaker of every word is known without guessing), decodes them, cuts
each speaker's speech into pieces of at most 30 seconds at pauses, and sends every piece as a 16 kHz
mono WAV over TLS to OpenRouter's transcription endpoint (`POST /api/v1/audio/transcriptions`), which
passes it to the model's provider. At the end the transcript (speaker names, times, text) goes to a
chat model on OpenRouter (`POST /api/v1/chat/completions`) for the summary. Nothing else of the call
leaves: no video, no screen share, no chat. The SFU forwards the three loudest speakers
(ARCHITECTURE.md §6.3), so that is also what the notetaker hears.

- **Audio is not kept.** A piece stays in the notetaker's memory until it is transcribed or given up
  after its retries; it is never written to disk. The transcript so far is kept in the encrypted
  local store, so a restart of the notetaker doesn't lose it, and deleted once the result is posted.
- **Provider data policy.** With `zero_data_retention` (default on) every request carries
  OpenRouter's provider preferences `zdr: true` and `data_collection: "deny"`, so only endpoints that
  keep no data and don't train on it serve it. What OpenRouter and the provider do with the data is
  in the end a contract (admin.md §3.7, data processing).

**Policy (signed).** Everything that decides whether audio leaves and where it goes is a group of the
owner-signed workspace policy (`notetaker`, admin.md §2.3), so a compromised server can neither turn
the notetaker on, nor point it at another model, prompt or account. Clients and the notetaker read it
from the verified policy only.

| Field                 | Default                                 | Meaning                                                                        |
|-----------------------|-----------------------------------------|--------------------------------------------------------------------------------|
| `is_enabled`          | `false`                                 | The notetaker may be asked into calls                                          |
| `bot`                 | none                                    | User ID of the notetaker's bot account; clients show this account as notetaker |
| `inviters`            | `members`                               | Who may ask it in: `members` (not guests) or `admins` (of the verified roster) |
| `can_anyone_stop`     | `true`                                  | Anyone in the conversation, guests included, can send it away                  |
| `transcription_model` | `mistralai/voxtral-mini-transcribe-3-0` | OpenRouter model of the transcription                                          |
| `summary_model`       | `mistralai/mistral-large-2512`          | OpenRouter model of the summary                                                |
| `language`            | `auto`                                  | Language of the transcript and the summary (`auto`, or an ISO 639-1 code)      |
| `prompt`              | built in                                | Instructions for the summary                                                   |
| `zero_data_retention` | `true`                                  | Only zero-data-retention endpoints that don't train on the data                |
| `api_key_sha256`      | none                                    | SHA-256 (hex) of the OpenRouter API key the owner entered                      |

Old owner clients that re-sign the policy without knowing `notetaker` drop the group, which turns the
notetaker off: the failure is the safe one.

**The API key.** An admin enters the OpenRouter key in the console. The server stores it encrypted
with its settings key (admin.md §6.2), never sends it to member clients, and hands it only to the bot
account the policy names, over that account's authenticated connection
(`GET /api/v1/notetaker/credentials`). The owner's client puts the key's SHA-256 into the signed
policy, and the notetaker uses a key only if it matches: a compromised server can't swap in the key of
an account of its own, whose request logs it could read. It can withhold the key, which only stops the
notetaker. The notetaker's configuration may hold the key instead (`openrouter.api_key`); then it
never reaches the server, and its hash in the policy must match all the same.

**Asking it in.** The notetaker never decides on its own to listen. A request is an encrypted control
message in the conversation (`MessageContent::Notetaker`, hidden from the timeline like the bridge's
source announcements, §13.1):

| Request             | Sent when                                               | The notetaker                                                                      |
|---------------------|---------------------------------------------------------|------------------------------------------------------------------------------------|
| `join` `this_call`  | "Add notetaker" in a running call                       | joins the conversation's call running now, or one starting within 10 minutes       |
| `join` `every_call` | a meeting is scheduled with "Notetaker joins the calls" | joins every call of the meeting chat until a `stop`                                |
| `stop`              | "Remove notetaker" in the call                          | leaves the call, transcribes what it heard, posts it; ends a standing `every_call` |

It takes a `join` only from a sender the verified policy allows (`inviters`; the server's account kind
can only take rights away, as for sources), and a `stop` from the member who asked it in, anybody
allowed to ask it in, an admin of the verified roster or, with `can_anyone_stop`, any member of the
conversation. A meeting host's "Remove" (meetings.md, host controls) stops it as well. It also leaves a
call where nobody else has been for a minute, and after `max_call_minutes` (default 240).

**Membership.** The notetaker hears only calls of conversations it is a member of: invited with the
meeting ("Notetaker joins the calls", the first entry of the people to invite), added to a channel
like an integration bot, or added **during the call**. "Add notetaker" in a running call is offered
to whoever the policy lets ask it in, where it is a member or where that user can add it: a channel
of a space where the user manages members (the bot goes in from its join on, into the space as a
guest first where needed, as from the channel's integrations), or a meeting the user organizes (the
bot becomes an invitee, which puts it into the meeting chat's group). In every other call (a DM,
which takes nobody more, a channel whose members somebody else manages, a meeting somebody else
organizes) the call moves into a room with the notetaker ("In every call" below). The button first
adds the bot through that normal member-add path, and sends the `join` only once the addition is
through: the request then goes out after the commit that put the bot into the group, in an epoch
it can read.

Members only accept DAVE keys of devices that are on their trusted roster (§8, step 4), which they
took from the conversation's group when they prepared their join. A device added since (the
notetaker added during the call, a new channel member) brings a key binding the roster doesn't
know: the call engine then holds that DAVE change, asks the client core for the conversation's
verified devices after catching up its group (`Client::refresh_call_devices`, which processes the
commit that added the device), takes them as the new roster and authenticator, and goes on with
what it held. A device that is still unknown then is rejected as before, so the server can't get a
device of its own choosing in this way: only a member-add commit of the group, which members
verify, puts one on the roster. Desktop, web (through the page's `roster` callback,
`teamcraft_client_api::page_calls`) and the mobile apps' core do this; an app from before this
change ends the call when such a device joins, and the notetaker's join notice asks its people to
join again.

**In every call (issues #1271, #1274).** "Add notetaker" is to work in every call, also one that runs
already, for everybody the policy lets ask it in (`inviters`), and the notetaker transcribes from
its join on. Where it is a member, or the user can add it (above), that is how it comes in. The
other calls need a way for the bot into the call of a conversation it isn't in and the user can't
put it into: a 1:1 DM above all, which must not turn into a group, and a group DM. Two ways were
weighed:

| Question                       | (a) The call moves into a room with the notetaker                                                                                   | (b) The bot joins the DM's group for the call                                                                                      |
|--------------------------------|-------------------------------------------------------------------------------------------------------------------------------------|------------------------------------------------------------------------------------------------------------------------------------|
| How                            | "A call becomes a meeting" (meetings.md, step 7): a meeting room whose group holds the people in the call and the bot, `join` there | A member-add commit in the DM's group, a removal commit after the call                                                             |
| The DM                         | Unchanged: no commit, same members and history                                                                                      | A 1:1 is a group for a while; the server refuses a third member in a DM, so it needs an exception to who may change a group (§4.6) |
| What the bot reads             | Only the new room: no history, and only what is written there                                                                       | Everything written in the DM while it is in, more than the audio the policy sends it                                               |
| Afterwards                     | Nothing to undo; the room keeps the summary                                                                                         | A device has to remove it; one that is offline or gone leaves the bot in the DM for good                                           |
| Whose audio it hears           | Of those who moved: every device in the call follows by itself; the banner says where the audio goes, leaving is the way out        | Everybody in the call from the commit on; the banner is the only notice                                                            |
| New trust, protocol and server | None: the move's checks (announced in the DM's group, the room holds nobody else) and endpoints as they are                         | A temporary membership, its removal protocol, a server exception for DMs                                                           |

**(a) it is**: it adds no party, no trust and no server change, and keeps the DM as it is. The
call moves together (#1444): asking everybody to tap split calls in two, so the devices follow by
themselves, and the notice on every call screen, as in a channel call the notetaker joins, says
where the audio goes. A sibling "call notes"
conversation that only receives the summary while the call stays in the DM was no option: the bot
can only hear a call it is a member of (above), so the call has to be where the bot is.

- **The button.** In a DM or group DM call "Add notetaker" shows for whoever the policy lets ask it
  in (guests and bots never), at the start or later. It does what "Add people" does with the
  notetaker's account (`add_people_to_call`): an instant meeting room titled "Call with notetaker"
  whose group the user's device founds with everybody in the call (as far as they are in the DM's
  group) and the bot, then the move. The bot isn't rung (`ring_user_ids` leaves it out: it answers
  requests, not rings). After the move went through, the core sends a `join` `this_call` in the
  room, after the commit that put the bot in, so the bot can read it; under a policy that doesn't
  let the user ask it in, no `join` goes out. Picking the notetaker's account in "Add people" does
  the same.
- **The others.** The move is announced in the DM's group as any move; the call screen of everybody
  else in the call says that the notetaker was added, that the call goes on in a room where what is
  said goes to OpenRouter, and that their audio reaches it only once they join there; their app
  checks the move as always before it follows on their tap. The user's own device follows at once
  and says the notetaker joins in a moment.
- **In the room** it is an ordinary call with the notetaker: banner, badge and tile for everybody,
  and a `stop` from anybody `can_anyone_stop` allows, the requester, inviters and admins (the room's
  host controls too). It transcribes from its join on; the call in the room starts with the move.
- **The summary** goes into the room's chat, whose members are exactly the people of the call and
  the notetaker. The DM shows nothing of it (the move announcement is hidden there).
- **What the bot never sees**: the DM (it is in no commit there) and anything from before its join:
  the room is new. Nothing leaves beyond what the policy already sends: the audio of the room's
  call, as in any call with the notetaker.

**Channels and meetings the user can't add to (#1274).** In a channel whose members somebody else
manages, and in a meeting somebody else organizes, the user can't put the bot into the
conversation either. Two ways were weighed for them:

| Question                    | (a) The call moves into a room with the notetaker, as from a DM                                                                       | (c) Ask who can add it: a channel admin, the meeting's organizer or admitters                                            |
|-----------------------------|---------------------------------------------------------------------------------------------------------------------------------------|--------------------------------------------------------------------------------------------------------------------------|
| Works                       | Always, at once, also mid-call                                                                                                        | Only while somebody who may add it is online; nobody may be, and a meeting's organizer is often not in the call          |
| The conversation            | Unchanged: no commit, the bot reads none of it                                                                                        | The bot becomes a member and reads everything written there from its join on, also after the call                        |
| Whose audio it hears        | Only of those who follow the move with a tap; the others stay in the conversation's call                                              | Everybody in the call, from the commit on                                                                                |
| Who comes later             | Finds the conversation's call (or starts one), not the room: a channel's call is open to every member, the room is not                | Finds the call with the notetaker in it                                                                                  |
| New trust, protocol, server | None beyond the server's move accepting channel and meeting calls (the same checks: the caller is in the call and organizes the room) | A request to a third party's device, a standing rule on that device to add the bot on a valid request, or a person's tap |

**(a) it is** for these too: the owner's requirement is that the notetaker can be added in every
call, at any time, which (c) can't promise, and (a) keeps the conversation as it is, which matters
more in a channel (the bot would stay a member of it) than in a call. The cost is that the call
splits: who doesn't follow, and who comes later, stays in or finds the conversation's call without
the notetaker. That is the same choice everybody in a DM call has, and it is the safer default: the
notetaker hears nobody who didn't tap.

- **The button.** In a channel call or huddle of a user who doesn't manage the channel's members,
  and in the call of a meeting the user doesn't organize, "Add notetaker" shows for whoever the
  policy lets ask it in (guests and bots never), and does what it does in a DM call. The room's
  group holds the people in the call as far as they are in the conversation's group, and the bot;
  a huddle continues as a call in the room. Where the user can add the bot (a channel the user
  manages, a meeting the user organizes) or it is a member already, the call stays where it is.
- **The server.** `POST /conversations/{id}/call/move` accepts the call of any conversation the
  caller is a member of and in the call of, into a meeting the caller organizes and that is a
  different conversation (`400` otherwise). Moving changes nobody's membership, and each device
  checks the announcement in the conversation's group before it follows, as for a DM; a client
  only moves a channel's or meeting's call for the notetaker ("Add people" there adds people to
  the channel or invites them to the meeting, meetings.md step 8).
- **A meeting's guests.** People in the meeting's call who are in its group, guests included, are
  invited to the room as well. A guest whose session can't open the room stays in the meeting's
  call without the notetaker; nothing of theirs reaches it.
- **Too many people.** A call with more people than a meeting may invite (`max_invitees`) can't
  move; the button then says it failed and the call goes on unchanged.
- **The summary** goes into the room's chat, whose members are the people of the call and the
  notetaker, not into the channel or the meeting chat (which the bot can't write to).
- **The guarantees** are those of the DM case: the policy (`inviters`) decides who sees the button
  and whose `join` counts; the banner, badge and tile show for everybody in the room; anybody
  `can_anyone_stop` allows sends it away; the room is new, so the bot reads no history and nothing
  of the channel or meeting chat; nothing leaves beyond the room's audio.

**On mobile.** The Android and iOS call screens have "Add notetaker" for whoever the policy lets
ask it in, and its notice with "Remove notetaker" while it is in the call. Their core reads the
notetaker through `notetaker_in_call` (teamcraft-ffi, the same rules as desktop and web). "Add
notetaker" takes the route desktop and web take (`bring_in_notetaker`, issue #1303, with the route
rule of `teamcraft_client_api::notetaker`): where the notetaker is a member of the conversation the
core asks it in; in a channel whose members the user manages it adds the bot from the channel's
integrations first (`HistoryPolicy::FromJoin`, into the space as a guest where the user may put it
there), in a meeting the user organizes as one of its invitees (the meeting's edit and the meeting
chat's group, as desktop saves it), and asks it in once that went through, so the call stays where
it is. In every other call the apps move the call into a room with the notetaker
(`add_people_to_call` with the notetaker as the added one). Before joining a running call, the
apps read who is in it (`call_participants`, the server's roster, as desktop and web) and say when
the notetaker is: Android in its pre-join dialog, iOS (which joins from the call buttons without
one) in a notice to confirm before joining. Android has the button in the call
screen's "More" menu, iOS among the round controls (in one "+" menu with "Add people" in a DM
call). The others' move banner on mobile says, as on desktop, that the notetaker was added and
where the audio goes. While the notetaker is in the call, the encryption badge says so on mobile
too ("Notetaker in the call – audio goes to OpenRouter").

**Who may not ask it in (issue #1290).** Where the button would be offered but the policy keeps the
user from asking the notetaker in (a guest, or a member while `inviters` is `admins`), every client
shows "Add notetaker" disabled with the reason (`NotetakerInCall::maybe_refusal`), instead of
hiding it. Only the screen changes: the notetaker would drop such a `join` anyway.

**After a move.** The conversation a call moved out of shows the `CallMoved` announcement as a line
("Alice moved the call into 'Call with notetaker'"); for whoever is in the room it links there,
where the summary lands. An app from before this change keeps the announcement hidden.

**Everybody sees it.**

- It is a participant: its tile reads "Notetaker – transcribing", and it counts in the participant
  list, on every client, including clients without this feature, which show the bot account under the
  name the admin gave it.
- While it is in the call, the call screen shows a banner that says where the audio goes and who may
  remove it, to everyone who joins later as well, and the pre-join screen shows it when the running
  call has it. The header's encryption badge changes from "End-to-end encrypted" to "Notetaker in the
  call – audio goes to OpenRouter". Clients derive both from the participant list and the verified
  policy, never from what the notetaker or the server says about itself: the server can't hide them
  while the notetaker is in the call, and can't make an ordinary participant look like it.
- When it joins it posts a message into the conversation: that it transcribes, that the audio goes to
  OpenRouter and to which model, and how to remove it. Clients that don't know the feature (mobile
  apps from before #1274) see that message and the participant.
- The notices bind compliant clients only: anybody in a call can record it by other means (#216).

**The result.** One message in the call's conversation, encrypted for its members like any other: the
summary (short summary, decisions, action items with owners, open questions) as text and the
transcript as a Markdown attachment (§4.5). Everyone in the conversation can read it, which for a
meeting chat is the people of the meeting; retention applies as to any message. Long transcripts are
summarized in parts first, then the parts together.

**What else the notetaker sees.** It is a member device, so it receives the messages of the
conversations it is in, from its join on, and keeps them in its encrypted local store like any client.
Add it to meeting chats and to the channels where it is used, not everywhere.

### 8.3 Call recording (issue #216)

The server can't record a call: it never has the media keys. A recording is therefore made by a
participant's own app, from what that app decrypts anyway, and the design is about making it
**visible and governed**, not about preventing it. This section says who may record, how everybody
in the call learns of it, where the file goes, and what a hostile server or participant can still do.

**Honest limit first.** Anybody in a call can record it covertly: with a screen recorder, a second
device held to the speaker, or a modified app that sends no notice. Nothing in an end-to-end
encrypted call can prevent that, and the notices below don't claim to. What they do: a compliant app
never records without telling everybody, a hostile server can't hide or fake a compliant app's
notice from the people it is for, and the organization decides by signed policy whether compliant
apps record at all. The admin guide (admin.md §3.13) says the same to whoever turns it on.

**Who may record (signed policy).** The workspace policy (§11, admin.md §2.3) has a group
`call_recording`, off by default:

| Field         | Default       | Meaning                                                                                                          |
|---------------|---------------|------------------------------------------------------------------------------------------------------------------|
| `recorders`   | `off`         | Who may record: `off`, `admins` (owners and admins of the verified roster), `members` or `recorder_bot_only`     |
| `max_minutes` | `120`         | The longest recording; it stops by itself then (1 to 480)                                                        |
| `local_files` | `allowed`     | Whether the recorder may save a recording as an unencrypted file (`allowed`, `forbidden`)                        |
| `bot`         | none          | The recorder bot's account ("Recorder bot" below); `recorder_bot_only` needs it                                  |
| `consent`     | `notice_only` | `notice_only` (everybody is told) or `all_consent` (everybody is asked, "Consent" below, #2115)                  |
| `video`       | `audio_only`  | `audio_only` or `audio_and_video`: the desktop app also records a picture of the call ("Video" below, #2250)     |

Guests never record, whatever the policy says, and neither does any bot account but the signed
`bot`. The recording app checks the verified policy and its
user's role before it starts and offers the button only to those allowed (admin.md §1.1); the
desktop shell checks again itself (the verified policy, the verified admin roster and the guest
flag) and clamps the length to the policy, whatever the page asked (in the browser the page and its
call module are one app: the page's check is the check, and the module clamps the length to the
policy's range); every
other app checks the same rule for each recording it is told of and says so when the recorder isn't
allowed ("Your organization's policy doesn't allow this recording"). That check takes the policy
from the signature and the recorder's role from the server's guest flag and admin list: a server
that lies there changes only that note, never whether the recording shows. Like every policy group,
an owner app from before the group re-signs without it, which reads as `off`.

**The notice: signed call state, not a client-only flag.** A recording is announced over the call's
signaling, and the announcement is signed end to end:

- The recording device signs a `RecordingNotice` (`teamcraft-crypto::call_recording`, version 2):
  call id, device id, a sequence number, the **take** (the sequence number of the recording's first
  notice: which recording this is), whether it **asks for consent**, and the state (`recording`,
  `stopped`, or `requesting`: it asks for consent and records nothing yet, #2115), TLS-encoded (99
  bytes) and signed with ECDSA P-256 over `len(label) || label || body` with the label
  `TeamCraft-v1 call recording notice`.
  The key is the device's **DAVE signature key of this call**: the key its call key binding (§8)
  ties to the device certificate, and the one the other members verified before admitting it to the
  DAVE group. No new key and no new trust path: a member that accepts the device's media also knows
  the key its notices must verify with. The label keeps a notice from ever verifying as an MLS
  signature of the same key and the other way round (MLS signs `"MLS 1.0 " + label`).
- It sends the notice to the SFU (`set_recording`), at every start and stop and again after every
  (re)join and every new DAVE session. The notice is **signed, not encrypted**: the SFU can read it
  but not forge or change it. The SFU keeps the latest notice of each device in the call (at most
  256 bytes, at most 5 at once and 1 a second per device), forwards it to the others
  (`recording_notice`), confirms it to the sender (`recording_notice_kept`), hands every device that
  joins later the notices of everybody already in the call right after `joined`, and forgets a
  device's notice when the device leaves.
- The recording app sends a recording notice again every 2 seconds until the SFU confirms it, and
  after 6 seconds without a confirmation it warns its user that the others may not see the
  recording (an SFU from before the notices never confirms). A stop isn't waited for: an
  unconfirmed stop leaves the others with a recording on screen, the safe side.
- Every app verifies a notice against the DAVE leaf key of the device it names, for this call. The
  sequence number must be higher than the last verified one of that device, so an old notice the
  server replays changes nothing.

What each app makes of it (`teamcraft-media::call_recording_notice`):

| What arrives                                               | What the app shows                                                                                                |
|------------------------------------------------------------|-------------------------------------------------------------------------------------------------------------------|
| A `recording` notice that verifies                         | "Recording", with who records                                                                                     |
| A `recording` notice before the sender's DAVE key is known | "Recording" right away, checked once the key is there                                                             |
| A notice that fails the check once the key is known        | Dropped (logged as a warning with the device id, nothing else)                                                    |
| A `stopped` notice that verifies                           | The recording indicator for that device goes away                                                                 |
| A `stopped` notice that doesn't verify (yet)               | Nothing changes: only a signed stop ends a recording on screen                                                    |
| The SFU says the recording device left the call            | "… left the call, may still be listening" until the device is out of the DAVE group, then the indicator goes away |

So a hostile server can't hide a running recording from a member it forwards notices to: a stop
needs the recorder's signature, and saying that the recorder left isn't enough either, since only
the members' own commits take its device out of the DAVE group, and until then it may still hear
the call. Up to 8 notices wait per device for their sender's key, so a forged one can't push the
real one out. The server can't pin a recording on somebody who isn't recording (it fails the check
once the key is known; until then the app errs on the side of showing it). It can still drop the
notices altogether, as it can drop any signaling; the recorder's own app then warns that its notice
isn't confirmed, and the recording still needs the policy. Members of the call who leave the DAVE
group can't be recorded any more by anybody, because they send nothing.

**Everybody sees it, late joiners too.**

- The call screen shows a persistent "Recording" indicator in the header with who records, and the
  recorders' tiles carry a recording mark. It can't be closed while a recording runs.
- When a recording starts, every app says so once: a banner ("Alice started recording this call")
  read out by screen readers, and a short rising tone that plays even when the call's status
  sounds are off (it is a notice, not a status sound). The browser's call engine mixes it into the
  call's playback like the native ones (`call_cues`, shared).
- Who joins while a recording runs gets the SFU's stored notices with the join and sees a banner
  "This call is being recorded by Alice" with "Leave call" next to "Continue". Objecting means
  leaving: whoever leaves is no longer in the DAVE group and can't be recorded from then on.
- Where the policy says `all_consent`, nobody has to leave to stay out of a recording: they are
  asked, and the recording leaves out who doesn't allow it ("Consent" below).

**Consent (`all_consent`, issue #2115).** A recording that must ask records nobody without a
signed "yes", and nobody can claim a "yes" that wasn't given:

- **The ask:** the recording app starts with a `requesting` notice that asks for consent and
  records nothing (no frame of anybody, its own voice included, goes into the file while it asks).
  Every other app that verified the notice against the recorder's DAVE key asks its user: "Alice
  wants to record this call" with "Allow", "Don't allow" and "Leave call". An unchecked claim (the
  recorder's key isn't known here yet) shows, but asks nothing: nobody is asked on the server's
  word.
- **The answer:** a `RecordingConsent` (`teamcraft-crypto::call_recording`): call id, the answering
  device, the recorder's device, the take, a sequence number and the answer (`allow` or
  `decline`), TLS-encoded (106 bytes) and signed with the **answering device's own DAVE key of the
  call**, over `len(label) || label || body` with the label `TeamCraft-v1 call recording consent`.
  It goes to the SFU (`set_recording_consent`), which keeps the latest answer of each device per
  recorder (at most 256 bytes, 4 recorders, sharing the notices' rate limit), forwards it to the
  others (`recording_consent`), confirms it to the sender (`recording_consent_kept`; unconfirmed
  answers are sent again every 2 seconds), hands it to devices that join later, and forgets a
  device's answers when it leaves. The SFU reads the recorder's id in it to keep one per recorder,
  nothing else; it can't forge or change one. After its own rejoin or a new DAVE session an app
  signs its answers again with its new key.
- **Bound to the take:** an answer names the call, the recorder's device and the take. It verifies
  only with the key of the device that gave it, so a recorder can't sign a consent "from" Bob, and
  the server can't move Bob's "yes" to another recording, another recorder or another call. A later
  answer (a higher number) replaces an earlier one: a withdrawn consent can't be replayed back in.
- **What is recorded:** the recording app mixes in only the devices whose verified `allow` for its
  very take it holds, from a separate mix of just their streams (`audio_pipeline::next_frames`;
  in the browser the call module's own mix): who declined, hasn't answered, or whose answer doesn't
  verify (yet) is not in the file, played or not. Its own voice is in it (the recorder consents by
  recording). In a recording with video (#2250) their tiles are blanked by the same rule: the
  recording app never samples the picture of a device it doesn't take in, and the cell carries
  "Not recorded" instead.
- **Starting:** once every other device in the call has answered (allowed or declined), the
  recording starts by itself and announces `recording`. The recorder can start it earlier ("Start
  now"), without those who haven't answered: they stay out until they allow it. A recorder alone
  in the call (as far as its app knows) has nobody to wait for and records its own voice at once;
  whoever it learns of later is asked like a late joiner. The recorder bot
  does that after `consent_wait_secs`. A recording that reaches its length limit and goes on in a
  next part (the bot) keeps its take and its answers.
- **Late joiners and changes:** who joins while it runs is asked as above and is left out until
  they allow it; anybody can change their answer while it runs ("Leave me out" / "Allow"), which
  takes effect from that moment. A device that leaves the call loses its answers (the SFU's word
  only ever takes a voice out); it is asked to answer again only if its app forgot its answer.
- **Shown as such:** every app shows who isn't in a running recording that asked, from the same
  signed answers: "Not recorded" on their tile, "You're not in Alice's recording" for oneself, and
  for the recorder "Not recording Bob". Each app computes it from what it verified; a server that
  withholds answers from a viewer makes that viewer show people as left out, never as recorded
  when they aren't.
- **Policy:** the recording app takes the rule from the verified policy (the desktop shell reads it
  itself; in the browser the page's check is the check, as for recording at all). Every other app
  checks it too: a recording whose notice doesn't ask while the policy says `all_consent` gets the
  note that the policy doesn't allow it. A value from a newer owner app reads as asking.
- **The honest limit stays:** a modified app can ask nobody and record everybody, as it can record
  without any notice. The consents bind compliant apps and make what they record provable; they
  can't stop covert capture.

**What is recorded, and where it goes.** In this version the desktop app (Windows, macOS, Linux)
and the browser (#2114) record; the Android and the iOS app show the notices but don't record yet.

- **Content:** the sound: the mix this device plays (everybody it hears) and its own microphone
  while unmuted, at 48 kHz mono, Opus at 32 kbit/s in an Ogg file (`teamcraft-media::call_recording`,
  about 14 MB per hour). No chat. Where the policy says `audio_and_video`, the desktop app keeps a
  picture of the call too ("Video" below).
- **Video (#2250):** the desktop app composites the tiles its call screen shows into one frame
  (`teamcraft-media::recording_composite`, `call_recording_video`): screen shares first and large,
  then the active speaker large in the speaker layout or a grid in the gallery (the first page, at
  most 16 tiles), its own camera and share as its self views see them, others' tracks decoded from
  the frames the screen watches. 1280x720 at 15 frames a second, H.264 at about 350 kbit/s from the
  hardware encoder where the app has one (VA-API, VideoToolbox), OpenH264 otherwise; with the Opus
  sound in a fragmented MP4 (`fmp4`), about 160 MB per hour. The file is sealed as it is written,
  exactly like the Ogg file (below). A crash keeps it up to its last whole fragment (about two
  seconds, each starting at a keyframe) within the last whole chunk: recovery copies the header and
  every fragment whose `moof` and `mdat` are whole (`fmp4::copy_whole_fragments`). Memory stays
  bounded: received frames wait in a queue of 256, encoded pictures in one of 30, beyond which they
  are dropped and counted (a dropped received frame makes its track wait for its next keyframe, a
  dropped picture makes the next one a keyframe), and each track keeps one decoded picture. Nothing
  is composited while the recording waits for consent. The page draws the "Not recorded" label in
  the user's language and hands the shell its coverage (one byte per pixel); the shell never
  renders text itself. The browser, the phones and the recorder bot record the sound only, whatever
  the policy says; a desktop app without the H.264 codec (not downloaded yet, and the download
  failed) records the sound only too. QuickTime Player doesn't play Opus in MP4 (VLC, mpv,
  browsers and the Windows media player do).
- **While recording, and until it is posted:** the file grows in a private folder of the app
  (`call-recordings` in its cache folder), chunk by chunk, never held in memory whole, and
  **encrypted as it is written** (issue #2129, `teamcraft-crypto::sealed_stream`):
  - The format is the attachment format (§4.5): STREAM over XChaCha20-Poly1305 in 64 KiB chunks
    (about 16 seconds of audio each) with a random 19-byte nonce prefix, every chunk with its own
    tag and the header as associated data, the last chunk marked. A chunk changed, swapped,
    dropped or appended, a file cut short, or a chunk from another file fails to decrypt.
  - The key is 256 random bits per recording, drawn when it starts, held in the memory of the
    app's process (zeroized when dropped, never logged, never in the clear on disk, not in the OS
    keystore) and **kept next to the file sealed under the recording key of the local secrets**
    (#2116, "Crash or quit" below). The writer holds at most one chunk of plaintext (64 KiB),
    overwritten once it is encrypted and when the writer is dropped. Copies of the audio elsewhere
    in the process (the audio pipeline, the buffers of the copy when posting) are not wiped: the
    process's memory is out of scope here, as it holds the call's media anyway.
  - **Posting** decrypts the file, chunk by chunk, into the core's upload staging folder, which
    the core uploads with a fresh attachment key as below and empties once the upload is done (or,
    at start, when no pending upload names the copy). The sealed file is then deleted and its key
    dropped; with the key gone, what may remain of the file on the disk is unreadable, so it isn't
    overwritten first. That staged copy is plaintext for as long as the upload takes, like every
    attachment the user sends (§4.5).
  - **Deleting** the take, a new recording replacing it, and sign-out delete the sealed file and
    drop its key.
  - **Saving as a file** (#2116, where `local_files` allows it) decrypts a copy, chunk by chunk, to
    where the user picks in the system's save dialog, after a warning that the file is then
    unencrypted. The copy is written next to that place first and renamed over it once whole and
    synced, so a full disk or a take that doesn't decrypt leaves no half file and keeps a file the
    user chose to replace. The desktop shell checks the verified policy itself before it writes
    (no verified workspace counts as not allowed). The take stays offered: posting or deleting
    it is still up to the user, and the saved file is theirs (sign-out doesn't touch it).
  - **Crash or quit (#2116):** so that a crash, a kill or a quit before posting doesn't lose the
    recording, its key is kept next to the file (`recording-….key`), sealed with
    `teamcraft-crypto::sealed_stream::SealedStreamKey::wrap` under the **recording key**, a random
    256-bit key of the local secrets (`secrets.sealed`, §9.7, item `call-recording-key@device`,
    made with the first recording, never in the keychain). The kept key's format is
    `version (1) || nonce (24) || XChaCha20-Poly1305(key (32) || note) || tag (16)` with
    `len(label) || label || version` as associated data, label `TeamCraft-v1 sealed stream key
    wrap`; the note (at most 1 KiB, sealed too) holds the conversation and the start time, so the
    disk shows neither the key nor which conversation was recorded. It is written to a temporary
    file, synced and renamed, before the recording starts; a key that can't be written (a full
    disk, local secrets that can't be read) is logged and the recording runs without it, as before.
    - The next start lists the folder before anything is recorded. Without kept keys it deletes
      what is there without touching the local secrets (no keychain dialog for nothing). With
      them, it opens each kept key with the recording key and reads the recording once, chunk by
      chunk, off the main thread, and offers each in turn: "A recording from … was not finished"
      (or "… is waiting" for a take that was finished but not posted), with "Post to
      conversation", "Save as file…" and "Delete", like any take.
    - A finished take decrypts as before. An unfinished one (no final chunk) is read with
      `SealedStreamReader::recovering`: every chunk that verifies, in order, up to the first that
      doesn't or the end of the file; a chunk half written or cut short ends it. The writer writes
      a chunk only once more follows, so what a crash loses is the chunk still in memory, at most
      64 KiB (about 16 seconds). The Ogg stream in it is then cut at its last whole page whose
      checksum matches (`ogg_opus::copy_whole_pages`), and that page is marked as the end, so
      players see a finished file of the length kept.
    - What can't be read is deleted: a recording without a kept key, a kept key that doesn't open
      (another recording key, changed on disk), a key without a recording, a key half written, a
      recording without a page of audio. A file the disk fails to read stays for the next start.
      Local secrets that can't be read at start (a locked keychain) leave the files for the next
      start; no recording key (it went with a sign-out) deletes them.
    - Recovery can cut a recording short unnoticed, never change it: every chunk handed out
      verified at its place, and the user is told it is unfinished. A process of the user that can
      read the local secrets can read a waiting recording, as it could read the database; a disk
      read alone (a backup, a stolen laptop) still gets nothing.
    - **Sign-out** deletes the folder and forgets the recording key, so a kept key a deletion missed
      doesn't open any more; the next recording makes a new one.

  A write that fails (a full disk) ends the recording: the others are told it stopped, and the
  recorder sees the error. What the recording device protects this way is the disk: anybody who
  reads it while the recording waits (a backup, another account, a stolen laptop) gets nothing; a
  compromised app process can read the plaintext anyway, as it has the call's media.
- **In the browser** (`teamcraft-media::call_web::recording`, the call module): the same mix and
  format, from the same parts (`call_recording_parts`: the mix, the length limit, `ogg_opus`); the
  own voice is the samples the call's encoder gets while the microphone is on, not decoded back
  from the Opus frames. WebCodecs encodes (no FEC, no DTX, as on the desktop). The file is sealed
  as it is written in the same format, under a key held only in the page's memory:
  - It grows in the origin private file system (OPFS), in a folder of the page's own, in pieces of
    64 KiB; at most 1 MiB waits for the file and a second of frames for the encoder, beyond which
    frames are dropped rather than queued. A browser without a writable OPFS (Safari before 26, a
    private window) keeps the sealed file in memory instead, at most 32 MiB, and stops the recording
    after two hours (the take says so).
  - Each page holds a Web Lock named after its folder for as long as it lives. A page closed,
    reloaded or discarded while recording (or with a take waiting) loses it: the key died with the
    page. The next call module of the origin deletes the folders whose lock nobody holds; without
    Web Locks it deletes none of other pages, as it can't tell whether they still run.
  - **No recovery in the browser (#2116):** keeping the key for the next page would need a store
    the disk doesn't show, and the browser has none: a key in IndexedDB, even a non-extractable
    WebCrypto key, sits in the same profile folder as the sealed pieces, readable by whoever reads
    that folder, which is exactly what the sealing protects against. The local store's own key
    has the same limit (§9.1). So the browser keeps deleting what a closed page left, and the take
    card tells the user that closing or reloading the tab loses the recording.
  - **Saving as a file** (#2116, where `local_files` allows it) decrypts a copy into the page's
    folder, like a copy for posting, and hands it to the browser as a download, after the same
    warning as on the desktop; the take stays offered. The page's check of the policy is the
    check, as for recording.
  - **Posting** decrypts the take, slice by slice, into a copy next to it, which the page hands the
    client core like a picked file (`FileSource::Picked`); the core keeps its own copy in IndexedDB
    for a reload, as for every picked attachment, and that copy is plaintext like the desktop's
    staged one (§4.5). The sealed file is deleted. Copies for posting stay in the page's folder
    until the user signs out, the app moves to another tab (both delete the folder) or the page
    is gone (the next sweep).
  - Signing out, and the app moving to another tab (the call module stops), cancel a running
    recording and delete the take.
- **Afterwards:** the app offers "Post to the conversation", "Save as file…" (where the policy's
  `local_files` allows it, #2116) or "Delete". Posting sends the file as
  an attachment into the call's conversation (§4.5): encrypted with a fresh key, which goes to the
  conversation's members through MLS like every message; retention applies to it like to any
  message. The local file is deleted once it is posted or discarded (above). A file saved with
  "Save as file…" is plaintext wherever the user put it: the app warns before it writes it, and an
  organization that doesn't want such copies sets `local_files` to `forbidden`. A recording with
  video is posted and saved the same way, as an MP4 file.
- **Limits:** `max_minutes` stops it; the call ending, the recorder leaving, or the app's page
  loading anew stop it too.

**Recorder bot (issue #2273).** For the compliance case, calls are recorded centrally by a bot
account (`teamcraft-recorder`) instead of by people, like the notetaker (§8.2) a headless
participant with a device of its own:

- **Who it is:** the account the owners sign as `call_recording.bot`; the server accepts only an
  active bot account there. Every app derives the recorder's role from the signature first
  (`CallRecordingPolicy::role_of`): the signed bot is the recorder bot whatever the server says
  about the account, and every other bot account is treated as a guest, so a server can neither
  make an account the recorder nor take the role away. It records whenever recording is on (in
  `admins` and `members` next to the people those modes allow); under `recorder_bot_only` nobody
  else may, and people's record buttons say so. An owner app from before the mode keeps it as an
  unknown value, which allows nobody; one from before the field drops the bot (and the mode then
  can't be signed without it).
- **What it holds:** the keys of the conversations it is a member of (the owners add it where
  calls must be recorded), and a call's DAVE keys only for a call it is allowed to record: it
  checks `call_recording_allowance` (the same check the desktop shell makes) before it joins,
  joins only calls people started (it never starts one), and leaves at once when the verified
  policy stops allowing it or it leaves the conversation.
- **The notice:** it records with the same pipeline as the apps (`teamcraft-media::call_recording`,
  the mix of everybody, muted itself) and announces it with the same signed notice of its own DAVE
  key, so every app shows "Recorded by" with the bot's name, verified like any recorder's, and the
  audit log has it. It never records unannounced: when the SFU doesn't confirm its notice for
  `unconfirmed_notice_secs` (30 s), it stops, leaves and tells the conversation. Under
  `all_consent` it asks like any recorder and mixes in only who allowed it, starting without
  those who haven't answered after `consent_wait_secs` (120 s).
- **Its takes:** sealed on its disk as they are written, under a key held only in the process (no
  kept key: there is no user to offer a crashed take to, and a key on the same disk would protect
  nothing), at the policy's `max_minutes` per take, the next take starting at once. Each finished
  take is decrypted into the core's upload staging folder and sent as an attachment of the call's
  conversation (§4.5), encrypted with a fresh key for the conversation's members; the staged copy
  is plaintext on the bot's disk until its upload finished, like a desktop app's (above). A crash
  loses the take in progress; the bot rejoins a call still running and says a part is missing.
- **Where it runs, and what that means:** like the notetaker, it ends end-to-end encryption for
  the calls it records at the machine it runs on: whoever controls that machine can listen. It
  belongs on infrastructure the organization trusts like its people's devices, not on the server's
  untrusted host (operations.md, "Recorder bot"). This is the feature the owners sign, and visible
  to everybody in every call it records.

**What the server learns.** Who records which call, and when: the notice is signed, not encrypted,
so the SFU reads its call, device, take, state and sequence number (a wall-clock timestamp in
milliseconds). Where recordings ask for consent, it also reads who allowed or declined which
recording, and when (the answers are signed, not encrypted). It never sees the recording; a posted recording is an attachment like any other,
whose size it sees.

**Audit log (issue #2117).** The server writes "call recording started" and "call recording
stopped" into the audit log (admin.md §4), from what the SFU reads in the notices it passes on:

- The SFU reports when a device's latest notice turns its recording on or off (a `requesting`
  notice counts as off: the log has a recording from the moment it records)
  (`POST /api/internal/v1/calls/recording`, in the same ordered queue as joins and leaves), with the
  number of devices in the call (at a start; at a stop the most at once while it ran), and a stop
  when a device leaves while its notice says it records. It counts a notice only when it names this
  call and the very device that sent it (the device its join token authenticates), so a device can
  only ever claim something about itself. It doesn't verify the signature (it has no DAVE leaf
  keys); it doesn't need to, for the log records what every app in the call was shown.
- **Why the SFU and not the recording app:** a report from the app is a second statement next to
  the notice that a modified app can leave out or make up, and that could disagree with what the
  others saw. The SFU's report is the notice itself. A device claiming a recording it doesn't make
  only puts an indicator on everybody's screen and an entry about itself into the log; a recording
  without any notice is the covert capture no notice can prevent (above), and in no log either.
- **One entry per recording, across restarts:** the server keeps the running recordings in its
  database. A recording announced again (the recorder rejoined, the call got a new DAVE session, the
  SFU restarted) keeps its start and writes nothing; its stop has the length by the database's
  clock. A recording whose stop is lost ends when its device leaves: the SFU's leave, the SFU's
  roster once it has run long enough for devices to rejoin after a restart and no longer has the
  device, or the SFU sending no roster at all (`ended_by: "left"`). A recording's start lost while
  the server didn't know the call (it answers the SFU's report with 404) is not in the log.
- Metadata only: call, device, actor, conversation, counts and seconds. No file name, no content.

**Logs.** Apps log that a recording started or stopped (call id, duration in seconds) and verification
failures (device id). Never the file's name, path or content.

### 8.4 Direct media and IP addresses (issue #127)

A 1:1 call can carry its media directly between the two devices (ARCHITECTURE.md §6.7). The media
is the same: DAVE frames encrypted with the same keys, whichever path they take, so neither the
path nor a change of path weakens or bypasses the call's encryption. What changes is who learns
which address.

**What each party learns.**

| Party               | On the SFU path (always)              | With a direct path, in addition                                                                                        |
|---------------------|---------------------------------------|------------------------------------------------------------------------------------------------------------------------|
| The SFU and server  | each device's public address and port | nothing: offers are end-to-end encrypted; it sees that the media stopped flowing through it                            |
| The other side      | nothing                               | the device's public address (as its NAT maps it) and the addresses of its interfaces, local network addresses included |
| Networks on the way | the device talks to the SFU           | the two devices talk to each other                                                                                     |

That is why it is a signed policy with members only by default, and a setting each user can turn
off (admin.md §3.16).

**The offer.** Candidates and the direct endpoint's certificate hash travel in a `direct_offer`
that the SFU relays but can't read or forge (`teamcraft_crypto::direct_path`):

- Key: 32 bytes exported from the call's DAVE group for the current epoch (MLS exporter, RFC 9420
  §8.5, label `TeamCraft-v1 direct path`, empty context), expanded with HKDF-SHA256 into an offer
  key (`info` = `offer`). Only members of that epoch hold it; after an epoch change the old key is
  gone and offers are sent again.
- Seal: XChaCha20-Poly1305 with a random 192-bit nonce. Associated data: a version byte, the call
  ID, the epoch, the sender's and the receiver's device IDs, so an offer can't be replayed into
  another call, epoch or direction, nor be redirected to the sender itself.
- Wire format: version (1 byte, `1`) ‖ epoch (8 bytes, big endian) ‖ nonce (24 bytes) ‖ ciphertext.
  The receiver opens only offers of the epoch it currently holds.
- Inside, a counter (per sender and epoch) orders offers: a receiver keeps the highest, so the SFU
  can't replay an older offer of the same epoch to send a device back to stale addresses.

**The direct connection.** QUIC (TLS 1.3) with ephemeral self-signed certificates on both sides,
each pinned by the SHA-256 hash in the other side's offer. Since only a member of the DAVE epoch can
write a valid offer, the direct path connects only to the member it was offered by; the SFU can't
put itself in the middle of it. Were it able to, it would gain nothing it doesn't already have: it
relays the same encrypted frames on the SFU path.

**What a hostile server can do.** Drop or delay offers or `direct_path` reports (the call stays on
or goes back to the SFU path); see that a direct path is in use. It can't make a device offer a
direct path (each device decides from the signed policy and its user's setting), read the addresses
in an offer, or keep a device's media from the SFU path: the SFU stops forwarding a device's media
only while both devices report their direct path up (its video only while both report that the
path carries the video too), and a device that loses it reports so and is served again at once.

**What a hostile peer can do.** Learn the addresses above, which is what the policy and the setting
consent to. Put somebody else's address into its offer: the device then sends QUIC handshakes (at
most 8 candidates, 5 s, with backoff after failures; no media before the pinned handshake completes)
to that address, which bounds any reflection to a few kilobytes. Birthday probing (ARCHITECTURE.md §6.7,
"Hard NATs") can't be aimed elsewhere: a device probes or punches only the address the SFU itself
saw the other device's call connection come from (`observed_ip`, added by the SFU to the relayed
offer), and only when the offer's reflexive address is that one. So a hostile member reaches no
host but its own address (and that of its own NAT). There, per round: at most 2048 probes of
12 bytes (about 82 KB with the IP and UDP headers, over 10 s, 200 a second) from a device behind an
easy NAT, or 256 × 3 punches of 12 bytes (about 31 KB, two of them with a TTL of 3) from one behind
a hard NAT. At most 3 rounds per call, 30 s and then 60 s apart; the other device's offers neither
shorten the wait nor add rounds. Only this device's own network change starts the count over. In
all, at most about 250 KB per call and network to the peer's own address. The SFU could name
another address (it is not a member, but it relays everything anyway): a hostile server could
then direct the same bounded traffic elsewhere, which it can do more cheaply itself. A probe carries no
key: its token (8 random bytes per socket, sealed in the offer) only tells the hard side that a
probe is this call's, and the handshake that follows is pinned like every direct connection.

The video's control messages come from the peer too (ARCHITECTURE.md §6.7, "Video"): `wants` names
at most 8 tracks, each at most once, and the sender takes only its own tracks and layers it
publishes, so a peer can ask for no more than it could watch through the SFU; `keyframe` makes at
most one keyframe per track every 500 ms, so a peer can't keep the encoder making nothing else;
`nack` names at most 256 packets of the layer the path carries, and what is sent again stays within
a budget of the direct connection's rate, so a peer gets no more than it was sent once more.
A malformed control message is dropped whole. Both are as visible to the peer as its subscription
and keyframe requests on the SFU path, and carry no media.

**What a hostile router can do.** Port mapping (PCP, NAT-PMP, UPnP-IGD) asks the default gateway,
and on IPv6 PCP asks the default router for a firewall pinhole; anything on the local network can
answer in its place. A device takes only the exact answer to its request (version, opcode,
protocol, internal port, PCP's nonce, connected socket), and offers the external address only if it
is a global one of the request's family (a public IPv4 address; for a pinhole a global unicast IPv6
address, never link-local, unique local, IPv4-mapped or multicast); UPnP's descriptions and SOAP answers are bounded
in size and their URLs must point at the router that answered. The worst a hostile router does is
offer a wrong address as the mapped candidate, which the other device dials like any other (above);
it learns nothing it doesn't already see as the router. A pinhole opens the router's firewall for
the direct path socket's port only. Until the other device's offer is in, it is open to any remote
address; once it is, the device narrows it to the other device's IPv6 candidates from that sealed
offer: the renewal, sent at once, carries PCP FILTER options (RFC 6887 §13.3), one that clears the
old filters and one per candidate address and port (at most 8, global unicast only), so a changed
offer replaces the set in one request without a moment open to anyone. The device counts it as
narrowed only when the router's answer confirms each filter. A router that refuses the option
(UNSUPP_OPTION, MALFORMED_OPTION, EXCESSIVE_REMOTE_PEERS) is asked for the plain pinhole at once,
and not for filters again until the other device's candidates change; one that ignores them leaves
it open too. A refusal counts only with the request's nonce, so a host that can't observe the
request can't make the device drop the filters. The nonce travels in the clear and stays the same
for the mapping's renewals, so a host on the same link that sees the request (shared Wi-Fi without
client isolation) can race the router with a refusal: the device then asks without filters, which
doesn't widen a pinhole the router already narrowed (filters only go away when a request clears
them), and the next change of candidates asks for filters again. The router itself can always open
its firewall, filters or not. The filters name the other device's candidates as its offer has them:
behind a router that translates its address (NPTv6) without PCP and without an IPv6 reflexive
candidate, its packets come from an address the offer doesn't name and the narrowed pinhole drops
them; the call then has no direct IPv6 path and dials the other candidates, or stays on the SFU. Where the pinhole stays open to anyone,
whoever learns the address and port can reach the socket. What protects it in every case is the
socket itself, which accepts nothing but a QUIC handshake with the pinned certificate of the other
device's offer. It stays open while the call runs and, after a crash, for the lifetime the router
grants (20 minutes requested, accepted up to 24 hours).

**The reflection.** The reflexive candidate comes from the SFU: the direct path socket opens a
short WebTransport connection to the session's SFU, names the session's audio-socket secret
(`reflect`), and the SFU answers with the address it saw (`reflected`). The SFU learns one more
port of an address it already sees, and only for a session that runs; an unknown secret is refused.
An SFU with a second port that only reflects (`reflect_port`) is asked there too, from the same
socket, under the same secret and the same pre-join limit per address; it answers `reflect` only.
The two answers tell the device whether its NAT is a hard one; the SFU learns that much as well.

**The direct connection's certificates.** Each device makes a fresh self-signed certificate for
each direct path socket (a new socket after every network change) and offers its SHA-256. The
endpoint refuses every incoming connection until an offer named the other device's certificate,
then accepts only that one (TLS 1.3 client authentication, verified by hash), and checks the
server's certificate the same way when it dials. Signatures are verified as in any TLS handshake;
only the chain of trust is replaced by the pin. ALPN `teamcraft-direct/1`.

**Across an SFU reconnect.** While the SFU connection is re-established, the device holds its DAVE
group for a resume (§8, "Short reconnects"), and nothing it decrypts with that group is played until
the SFU resumed it and the resume passed its checks (no member off the signed roster, none that the
rejoin's participant list says left). One exception keeps a call's voice going (ARCHITECTURE.md §6.7,
"Across an SFU reconnect"): over a direct connection that already carries the media, the voice is
encrypted with the held group and sent on the direct connection **only**, never to the SFU, and the
other device's voice is played from the held group only when it came over that connection. This
weakens nothing: the epoch's keys are the ones the two used a moment earlier, the direct connection
is pinned to the certificate the other device offered sealed under that very epoch, so only that
member is at the other end, and no new member can have joined the epoch (nothing was committed while
the device was away). It goes only to the device the held group was shared with, while that device
is still the call's only other participant and in the trusted roster: while bridging, the app
fetches the conversation's verified devices again every 5 s (§8.2), so a device removed from the
conversation meanwhile is cut off within that time once the client core knows of the removal, not
only at the resume. It ends when the resume passes (the call goes on in the same group), when the
group is dropped (not resumed, or a member off the roster: the next group's offers start over), when
the rejoin names another device, when the path's pings fail, and at the latest 30 s after the loss.
The SFU can't stretch it: the clock is the device's own. Nor can it make a device offer and dial
without pause by announcing the other device's return over and over: the device answers that at
most every 2 s.

**Devices added mid-call.** The standing of a device that joins during the call comes from the same
verified view that refreshes the call's roster (§8.2): the conversation's verified devices, the signed
workspace roster and the verified policy, fetched again by the client core. The SFU's participant
list never places a device; a device the fresh view doesn't place stays an outsider.

**Logs.** Apps log that a direct path came up or went down (call ID, the reason, the round trip),
never the addresses. The SFU logs relayed offers by count, reports by state, and reflections by
session, never the address it reflected.

### 8.5 Reactions and raised hands (issue #2324)

A participant can float a reaction over everybody's stage (a fixed set: thumbs up, applause,
laughing, heart, celebrate, surprised) and raise or lower a hand. Both are end-to-end encrypted like
the media: the SFU relays them and learns only that a device sent something.

- **Key:** 32 bytes exported from the call's DAVE group for the current epoch (MLS exporter, RFC 9420
  §8.5, label `TeamCraft-v1 call signal`, empty context), expanded with HKDF-SHA256 into a signal key
  (`info` = `TeamCraft-v1 call signal key`). Only members of that epoch hold it; a device that left
  or joined later can't read the epoch's signals (`teamcraft_crypto::call_signal`). It is not the
  direct path's key: another exporter label.
- **Seal:** XChaCha20-Poly1305 with a random 192-bit nonce. Associated data: a version byte, the call
  ID, the epoch and the sender's device ID, so the SFU on its own can't move a signal into another
  call or epoch or pass one device's signal off as another's.
- **Wire format:** version (1 byte, `1`) ‖ epoch (8 bytes, big endian) ‖ nonce (24 bytes) ‖
  ciphertext, in a `sealed_signal` message (at most 512 bytes) that the SFU sends on to every other
  device in the call as `sealed_signal` with the sender's device ID.
- **Inside:** a counter and the signal (`SealedSignalBody`). The counter counts up per sender; a
  receiver drops a signal whose counter isn't above the last one it took from that sender in that
  epoch, so the SFU can't replay an older one (raise a lowered hand again). A reaction is a name from
  the fixed set, never free text: a receiver shows only reactions it knows.
- **Epochs:** a signal sealed for an epoch the receiver doesn't hold yet (the sender switched a moment
  earlier) waits in a small buffer (32 signals) until it does; one of an older epoch is dropped. A
  raised hand is sent again after each new epoch and when another device comes back from a lost
  connection, so devices that joined, or rejoined, see it. Nothing else is queued or replayed:
  reactions lost to a reconnect stay lost.

**What a hostile server can do.** Drop or delay signals (a reaction doesn't show, a hand shows late);
see when and how often a device sends one, and its size. It can't read which reaction or whether a
hand went up or down, forge or alter one, replay one, or show one to a device of another call.

**Not signed.** Every member of the epoch holds the same signal key, and signals carry no signature.
A member working together with a malicious SFU (which sets the `from_device_id` it relays) can seal
a signal under another member's device ID and have the SFU relay it as theirs: a reaction or a raised
hand that looks like someone else's. This is accepted: reactions and hands carry no content and have
low impact. Anything that must be attributable (messages, recording notices) is signed.

**What a hostile member can do.** Send reactions and raise its hand, as everybody can, within the
SFU's limit per sender (`sealed_signal_burst`, `sealed_signals_per_second`, 8 at once and 2 a second
by default) and the app's own pace (5 reactions in 2 s). On its own it can't name another device as
sender: the SFU sets the sender, and the associated data binds it. Together with a malicious SFU it
can (see "Not signed" above).

**Logs.** Neither the apps nor the SFU log a signal's content; the SFU logs dropped ones by count.

### 8.6 Live captions on the device (issue #215)

A participant can turn on captions of what the others say. They are recognized **on this device**,
from the audio it already decrypted to play: no audio and no text goes to the server, to a cloud
service or to the others, and nobody in the call is told (there is nothing to tell: the device
learns nothing it didn't hear). This is the opposite of the notetaker (§8.2), which takes the audio
out of the encryption on purpose.

- **Where:** the desktop app (Linux, macOS, Windows), Android 13+ and iOS. The browser shows no
  captions button yet (a WebAssembly build is its own step of #215).
- **Engine, desktop:** whisper.cpp through `whisper-rs` (`teamcraft_media::captions_whisper`), on the
  CPU, behind the `SpeechRecognizer` trait (a fake in tests). Its log is silenced, never forwarded: a
  debug build of whisper.cpp prints tokens, and recognized text must never reach a log or a crash
  report.
- **Engine, phones:** the system's speech recognizer **in on-device mode only**, behind the same
  trait (`teamcraft-ffi` `call_captions`, the app's `CaptionRecognizer`): Android's
  `SpeechRecognizer.createOnDeviceSpeechRecognizer`, fed the call's audio through a pipe
  (`EXTRA_AUDIO_SOURCE`, Android 13+) instead of the microphone; iOS's `SFSpeechRecognizer` with
  `requiresOnDeviceRecognition`, fed the audio as buffers. A phone whose recognizer can't run on
  the device, or doesn't know the app's language there, shows no captions button or says why:
  recognition in the cloud is never used. The language is the app's; a language pack Android
  supports but hasn't installed is downloaded by Android (its own pack, nothing of the call). The
  apps never log the text. The sentence cutting, the bounded queue and the overload rule are the
  desktop's (`teamcraft_media::captions`); the sentence so far is recognized every 3 s rather than
  2 s, since each piece is a session of the system recognizer.
- **Model (desktop):** whisper.cpp's multilingual base model, quantized (`ggml-base-q5_1.bin`, 57 MiB, MIT),
  not shipped with the app. The first press of "Captions" asks before downloading it (size, and that
  nothing leaves the computer). The download is pinned to a commit of the model repository and checked
  against a pinned SHA-256 (`teamcraft_media::caption_model`) when it is written and again whenever it
  is loaded; a file that fails the check is deleted. Once downloaded, captions work offline. The
  download tells the model host this device's address and that it fetched the model, nothing about
  any call.
- **Audio:** each other participant's microphone stream as the playback mixer decodes it (not shared
  screens' sound, nothing while deafened), downsampled to 16 kHz, cut into sentences at pauses by
  level (`teamcraft_media::captions`). A sentence is recognized once it ends (at the latest after
  10 s), and while it goes on, its part so far every 2 s when the recognizer has time. Speaker names
  come from the call's roster, by device.
- **Text:** kept in memory, the last 12 lines, for the call screen only; gone when captions go off or
  the call ends. It isn't stored, posted or synced. Saving a transcript is a later step of #215 and
  will be an explicit action that writes into the encrypted local store.
- **Budget:** a worker thread with at most two CPU threads for one recognition; the call never waits
  for it (a bounded queue that drops). When it falls behind the speech, captions turn themselves off
  and say why. Numbers: docs/performance.md, "Live captions".

**What a hostile server can do.** Nothing new: it never sees the audio in the clear, and captions add
no message, signal or request during a call.

**What a hostile member can do.** Say things, as always; this device transcribes what it plays.

**Admin policy.** None yet: with nothing leaving the device, captions are like listening closely.
Sharing captions with the others (the speaker's own recognition sent over the call's encrypted
channel) would need a notice to everybody and a policy, and is a separate step of #215.

## 9. Local storage

- Local database: SQLite with SQLCipher; key in the sealed files of local secrets, under the one
  key the OS keystore holds (desktop, §9.7).
- Android: SQLCipher too, with OpenSSL built from source into the app (the NDK ships no
  libcrypto). The database key is random, wrapped by an AES-GCM key in the Android Keystore
  (hardware-backed where available); see §9.2. Earlier versions kept plain SQLite with records
  sealed like the browser store (§9.1); the first start after the update moves that store (§9.2).
- iOS: SQLCipher too, on CommonCrypto, with SQLite's header left in plaintext so iOS knows the
  file as a database (#2528) and the salt derived from the key; the key is in the Keychain group
  the app shares with its notification extension. Earlier versions kept the sealed store (§9.1);
  the first start after the update moves it (§9.2, "iOS").
- Decrypted search index (`tantivy`) stored in the same store, so encrypted with it (§10.1).
- Attachments cached encrypted.
- Pictures shown again and again (avatars, space and channel pictures, inline renditions of image
  attachments) are kept in a persistent media cache, sealed (§9.6).

### 9.1 Browser (implemented)

The browser has neither SQLCipher nor an OS keystore. The web client keeps the same store
(`LocalStore`) in IndexedDB and encrypts it record by record (`teamcraft-crypto::local_store`):

1. **Database key:** 256 random bits. HKDF-SHA256 derives a *lookup key* and a *record key* from it.
2. **Record IDs:** each record is stored under `HKDF-Expand(lookup key, labeled(namespace, name))`, a
   pseudorandom 32-byte ID. Table names, conversation, user and message IDs never appear in
   IndexedDB.
3. **Records:** the plaintext name and value are sealed with XChaCha20-Poly1305 under the record key,
   with the record ID as associated data, so records can't be swapped or moved unnoticed. Opening the
   database with another key fails on the first record.
4. **Catalog (issue #155):** so a record is decrypted when it is read instead of all of them when
   the store opens, the store keeps a catalog, sealed like every other record (entries of a reserved
   table name that versions before skip): per table the keys it holds, and per conversation its
   messages in display order with server ID, thread and a few flags (hidden, media, files, documents,
   web links, unreadable; files and documents since catalog version 3, issue #1509; web links since
   version 4, issue #609), the
   rows of its feed, and its reactions by target, replies by thread and events. The browser's store
   (no tantivy there) also keeps a word index per conversation (issue #1833): for each text and file
   a Bloom filter of the first one to six characters of its words, lowercased, which its search
   reads instead of every message. It is derived from the text and sealed with it, so it adds
   nothing readable without the key; a store without it builds it once (catalog state `has_words`).
   Each is a paged index: a root listing pages of up to 256 entries. Table, conversation and message
   IDs stay inside the sealed plaintext. The catalog is derived from the records: a node that is
   damaged, or disagrees with them, is built again under a new random generation, and never makes
   the store unreadable.

   What this adds for somebody who holds the files without the key: the record count grows by the
   catalog's nodes, about one per 256 messages. Node values are padded to a power of two (at least
   4 KiB), so a node's size tells only roughly how many entries it holds; a large root still hints
   at a long conversation. Somebody who compares copies taken over time sees which records are
   rewritten together: a message record with its conversation's index nodes, so they can group
   message records by conversation, which before only their write times hinted at. Contents, names
   and IDs stay hidden.
   The same goes for a conversation's kept sidebar counts: message count, last activity and unread
   counts as a sealed entry (`entry_tallies`), how far its feed was rewritten as a catalog record, so
   a start doesn't decrypt every message for them. Both say nothing the sealed messages don't, and a
   lost or damaged one means counting again (`core/entry_tally.rs`).
5. **Where the database key lives:** wrapped (AES-256-GCM) by a **non-extractable Web Crypto key**,
   both stored in the same IndexedDB database. The wrapping key's own bytes can never be read by a
   script, but any script of the origin can *use* it: unwrapping the database key is one
   `crypto.subtle.decrypt` call that returns the raw key. The wrapping only protects the key at rest
   (a copy of the IndexedDB files without the browser's key store); it does not hide it from code
   running in the page.

**Why a non-extractable key and not the passkey PRF or a passphrase:** the service worker must open
the store without a user gesture to decrypt a push and show a notification with a preview (§7). A key
derived from the passkey PRF or a passphrase needs the user every time the browser restarts, which
would make push previews impossible and is a poor fit for a chat app that is opened many times a
day.

What this protects, and what it doesn't:

| Attacker                                      | Protected                                                                               |
|-----------------------------------------------|-----------------------------------------------------------------------------------------|
| Copy of the whole browser profile             | No: the browser keeps the wrapping key's bytes in the profile                           |
| Injected script on the origin (XSS)           | No: it can unwrap the database key, copy it with all records and decrypt them offline, for good. Same for the wasm memory (decrypted cache, MLS state, device key) |
| Other origins, extensions without host access | Yes (same-origin policy)                                                                |
| Server                                        | Only as far as the web client's code is trustworthy: the server serves that code (§9.3) |

The store is therefore as strong as the browser profile *and* as the code running in the page. The
mitigations are about keeping foreign script out (§9.3 and the policy below), not about hiding the
key from script that got in. For people who need more, the desktop and mobile apps do not take their
code from the server.

**What keeps script out of the web client:** no `innerHTML` for user content (messages render from a
typed tree, links only for `http(s)`); a Content-Security-Policy without inline scripts or styles
(the loader is an external file and dynamic styles go through the CSSOM) and with `connect-src`
limited to the app's own origin, the identity provider and the SFU, so injected script cannot send
data elsewhere (`teamcraft-server` builds the policy from its configuration and refuses an invalid
one at startup); `frame-ancestors 'none'`, `object-src 'none'`, `base-uri 'none'`. Trusted Types
(`require-trusted-types-for 'script'`) would stop DOM XSS regressions as well, but the UI framework
builds static markup through `innerHTML` and the service worker registers from a string URL, so the
client does not start under it yet; a deployment can add the directive to `web.content_security_policy`
once the client has a policy.

The design leaves room for a stricter mode: `IndexedDbStore::open` takes any 256-bit key, so a
deployment can derive it from the passkey PRF (§6.2) instead, at the cost of push previews. Choosing
that per workspace is a policy setting for later (PLAN.md).

**Records on OPFS (issues #2266, #2363; the store implemented, the app's core in a worker behind a
development switch):**
IndexedDB can't be read synchronously and `LocalStore` is synchronous, so the IndexedDB store reads
every record's ciphertext into memory when it opens. A dedicated worker can read the origin private
file system (OPFS) synchronously, so `OpfsStore` keeps the same sealed records in files there and
reads one when it is asked for. Only the backend under the sealed store changes
(`store/record_log.rs`, `store/browser/opfs.rs`); the database key, its wrapping in IndexedDB
(point 5), the lookup IDs, the sealing and the catalog are exactly as above.

- **Files:** per store a directory `teamcraft-stores/<database name>` with two log slots and an
  index file. A slot is a header (format, generation) and groups of frames: a record put (lookup
  ID, length, the sealed bytes), a record deleted (lookup ID), and a commit frame closing each group
  of writes with its frame count and CRC-32. The index file is a checkpoint of where each record is
  (lookup ID, offset, length) and how much of the log it covers.
- **What the files show** without the key is what IndexedDB showed: lookup IDs, record sizes, which
  records were written together and in what order. The log adds the old versions of rewritten
  records until a compaction drops them (the IndexedDB files keep freed pages for a while too), and
  the group boundaries, which IndexedDB's transactions also had. The CRC finds torn writes only; a
  record moved, swapped or altered fails its seal, whose associated data is its lookup ID, and the
  index file is only a hint: an entry pointing elsewhere gives bytes that don't open.
- **Opening** reads the index file and the log after it (at most a few MiB; a checkpoint is written
  when the tail outgrows the index, and when the owner asks, as the app will when the page is
  hidden), never the records themselves. A
  damaged index costs one scan of the log. A group whose commit frame is missing or doesn't match
  is cut off: what survives a crash is a prefix of the groups in their order (#840), as with
  IndexedDB. Rewrites and deletes leave old frames behind; once the log is twice what it holds it
  is copied into the other slot, whose header (with the next generation) is written last.
- **One owner:** the file handles lock the files for the worker that opened them; a second open is
  refused (`InUse`). The Web Lock of §9.4 decides first which tab's worker that is.
- **Failed writes** (quota) stay in memory, are read from there and written again with the next
  group after a backoff, and the flush reports them: §9.4's semantics, unchanged.
- **From IndexedDB, once:** a store with no log takes IndexedDB's records (same IDs, same sealed
  bytes) as its first group, writes the slot's header after them, and only then empties IndexedDB's
  record store; an interruption before the header repeats the move, one after it only the emptying.
- **The service worker** has no sync access handles, so it reads a copy (`ServiceWorkerStore`,
  `store/browser/service_worker.rs`): through `getFile()`, which takes no lock, it reads the header
  of both slots, then the whole slot that holds the log and the index file, and opens the log over
  those copies in memory. That costs what the IndexedDB store's open costs (every record's
  ciphertext read once per push), not more. The copy never writes: every write is refused
  (`StoreError::ReadOnly`), and a group cut off as incomplete is cut off the copy, never the file. A
  copy taken while the owner writes is the log up to its last complete group, a prefix like after
  a crash; a compaction between the headers and the copy is noticed (the log is no longer in the
  slot copied whole) and the copy is taken again. Where OPFS holds no log of the store (not moved,
  or a move interrupted before the header), the service worker reads IndexedDB as before; once a
  log exists, IndexedDB's records are stale or gone and are never read. Looking for the log creates
  nothing on OPFS. The key comes from IndexedDB either way (point 5).
- **Deleting** a store (a reset of an unreadable store, a guest device's cleanup) removes its OPFS
  directory and its IndexedDB database, from the page as from a worker; a browser without OPFS in
  that context has no log to remove.
- **The core in a worker (#2363, step 1):** a member's core runs in a dedicated worker of the tab
  that holds the lock of §9.4 (`crates/teamcraft-ui/src/core_worker.rs`), on the store's one type
  over both backends (`BrowserStore`). The worker is the page's own code: the page posts its
  compiled wasm module and the URL of its bindings to `core-worker.js`, which instantiates them, so
  nothing is downloaded or trusted beyond what the page already runs (the service worker checks
  `core-worker.js` and the bindings against the signed release like every other file, §9.3); the
  bindings must come from the page's own origin. The page reaches its worker as a follower tab
  reaches the owner tab: the same `core_*` commands and change notices, as JSON over `postMessage`.
  What needs the window stays in the page and crosses the channel: the access and ID tokens (the
  worker reads the non-extractable DPoP key from IndexedDB itself, §3.1.2; the token never leaves
  the origin), visibility and the lifecycle (hidden or closed: the worker saves and flushes; in the
  back/forward cache or frozen: the page ends the worker, below), the request for persistent
  storage, the service worker's messages, background
  failures, and the "store was set up" mark in `localStorage`. Nothing decrypted crosses besides
  what the page's UI reads today (snapshots, messages, a file's bytes for the viewer).
- **Which core runs where.** A member's core runs in the page by default, on the encrypted SQLite
  store's IndexedDB mirror (below). The worker runs when the user turned it on (`localStorage`
  `teamcraft.coreWorker = "1"`, #2397), and always when the store lives on OPFS (its SQL store's
  pool or an older version's record log: `store_home`, below, "One home"). It isn't the default yet
  (#2407; whether it can be is the back/forward cache's, below). A store on OPFS is never opened in
  the page (it can't be): if its worker can't start, the start fails and the user tries again. A
  store that lives in the page falls back to the page when the worker can't start (no module
  workers, no sync access handles). Guests always run the core in the page, on the same mirror
  (store plan S7).
- **The back/forward cache (#2407):** a navigation that keeps the page in the history (a link,
  `location.href`, going to another site) may put it into the browser's back/forward cache, which
  freezes the page and its worker, possibly between two writes through a sync access handle. When
  Chrome later ends the frozen worker (the cache evicts the page, for instance because the next page
  of the app asks for the lock of §9.4), its renderer crashes in the worker's next write
  (`FileSystemAccessRegularFileDelegate::Write`) or hangs with the files locked; asking the worker
  to close its handles doesn't help, the browser freezes it before it reads the message. So the page
  ends the worker itself (`Worker.terminate`, `core_worker::watch_page_lifecycle`) on `pagehide`
  with `persisted` and on `freeze`, which fire before the browser freezes its workers (Firefox fires
  only the first): the worker is then torn down as on a reload, where nothing crashes, and every
  write it made is in the files (SQLite rolls back a transaction it didn't finish, as after a
  crash). The page keeps the lock of §9.4 meanwhile. When it comes back (`pageshow` with
  `persisted`, `resume`), a new worker starts with the same start message (the newest access token,
  which crossed the channel already) and opens the store, waiting for the old worker's handles as a
  handover does, and the core catches up. Calls the old worker had may or may not have run: they
  fail ("try again"); calls made while the page was away (the lifecycle listener runs first, so the
  drafts and Undo toasts the page settles on `pagehide` are among them) wait and go to the new
  worker. Video streams and a call's prepared signer were the old worker's and end with it (a call
  doesn't survive the page leaving anyway). After a panic of the page nothing would end the worker,
  so the panic hook ends it. The app's own navigations that leave nothing to come back to replace
  the page (`location.replace`: the identity provider's sign-in) and cache nothing.
- **Calls** from a page whose core is in the worker: the page runs the call, the worker keeps the
  device key and signs the call key binding (§8, "Where the device key is"), forwards the
  gateway's call events and answers the join, devices, probe tickets and background pictures.
- **What is left** (#2363): streamed videos from such a page (until then they download whole),
  and the service worker asking the owning tab's worker instead of copying the files.

**Encrypted SQLite on OPFS and in the page (store plans S6 and S7, docs/unread-model.md §9; the
store of every web core):** the desktop's `SqlCipherStore` also runs in the core's dedicated
worker, on SQLite3 Multiple Ciphers compiled to wasm (`sqlite-wasm-rs`) and the OPFS `sahpool` VFS
(`store/browser/sql_store.rs`, Cargo feature `web-sqlite`, on in the web app), and in the page (a
member's core by default, a guest's always) on an IndexedDB mirror (below). The sealed records and
their catalog are only read by the move now, and go with S8.

- **Key:** the database key of point 5 (IndexedDB, wrapped by the non-extractable key), from which
  HKDF-SHA256 derives the SQLite key (`LocalStoreKeys::derive_sql_database_key`, info
  `"TeamCraft-v1 local store sql key"`), so the SQLite file and the sealed records of the same
  account never share a key while both exist (the copy). It goes to SQLite as a raw key
  (`PRAGMA key = "x'…'"`, no passphrase derivation) inside wasm; it never passes through
  JavaScript, a log or a URL. A failed keying statement is reported by its SQLite error code only:
  rusqlite's error for a statement it couldn't prepare quotes the SQL, which holds the key (on
  every platform; tested natively and in the browser).
- **Cipher:** SQLite3 Multiple Ciphers' ChaCha20-Poly1305 per page
  ([cipher_chacha20](https://utelle.github.io/SQLite3MultipleCiphers/docs/ciphers/cipher_chacha20/)),
  `PRAGMA cipher = 'chacha20'`, set explicitly so a change of the library's default never changes
  the format. It encrypts only through its own VFS shim (`multipleciphers-<vfs>`); on the bare VFS
  keying fails, so the store can't end up unencrypted by mistake. Each page carries a random
  16-byte nonce and a 16-byte Poly1305 tag; the page's one-time key is derived from the key, the
  nonce and the page number, so a changed byte or a page moved to another place fails its tag
  (`Corrupt`; page 1: the open fails), and a wrong key fails the open (`WrongKey`) — tested in
  `tests/web_sqlite.rs`. Replacing the whole file with an older copy of itself (a rollback) is
  not detected, the same as natively.
- **Raw key:** `PRAGMA key = "x'<64 hex>'"` is SQLite3 Multiple Ciphers' raw-key syntax (as
  SQLCipher's, [configuration](https://utelle.github.io/SQLite3MultipleCiphers/docs/configuration/config_sql_pragmas/)):
  the 256 bits are the ChaCha20 key itself, no PBKDF2 (checked in its source:
  `sqlite3mcExtractRawKey` bypasses `fastpbkdf2_hmac_sha256`). Page 1 starts with the cipher's
  16-byte salt in plaintext, random per database; with a raw key it is written but never used.
- **Journal:** freed pages are zeroed (`secure_delete`). The journal is a write-ahead log as
  natively, held exclusively by the one connection (`locking_mode = EXCLUSIVE`, set before the
  key: the browser's VFSs have no shared memory). The worker has no thread for the log purge of
  §4.3.1, so the connection truncates the log itself (`wal_checkpoint(TRUNCATE)`): at once on
  `purge_freed` (or when the open group of writes ends), at most every 30 s for
  `purge_freed_soon`, and when the store is closed. In the core's worker a commit waits for no sync
  (issue #2768, `inline_purge`): the purge for `purge_freed_soon`, and writing back a log of 500
  pages, wait for a second without writes. The former waits at most 10 s beyond its 30 s, then a
  commit runs it. The idle moment also begins the new log with a write that changes nothing (the
  database's first page as it is). Commits that never pause keep the log at 1,000 pages (8 MiB),
  SQLite's own default: the one that reaches them writes it back. The page being hidden runs what is
  due at once. A tab killed before a purge leaves the log, with the old versions in it, to the next
  start's.
- **In the page** (a member's or a meeting guest's core, whose page has no sync access handles; S7): the same
  store in memory, mirrored to IndexedDB page by page (`relaxed-idb` VFS, vendored in
  `crates/vendor/sqlite-wasm-vfs`, database `teamcraft-sql-page-<database name>`, one object store
  `blocks` keyed by file name and offset): the same encrypted pages, read whole at the open and
  written to IndexedDB after each commit through one ordered queue, a commit's changed pages in one
  IndexedDB transaction (`synchronous = OFF`: SQLite doesn't wait for it). The journal is in memory,
  so the mirror must only see whole commits: `cache_spill = OFF` keeps an open group's pages out of
  the database file until its commit (a group spans `await`s, and the queue may run in between).
  - **Durable flush:** `flush_sql_store_in_page` puts a sync behind everything queued and waits
    for it (the vendored patch: upstream has no such wait); a sync whose transaction fails marks
    its pages changed again, so the next one writes them. The web core's write barrier
    (`HttpServerApi::with_write_barrier`) awaits it before every request that changes server
    state, so a group that wrote MLS state, keys or the outbox is in IndexedDB before the server
    hears of what it led to: a commit is posted, a key package or device uploaded, a message sent
    only from a state on disk. What a crash can lose is what was committed since the last such
    request: messages and state the sync fetches again, and a server answer the next start asks
    for again (idempotency keys). If IndexedDB refuses the writes (quota), the request goes
    out anyway and the store's health shows "changes not saved on this device" (§9.4), as for the
    sealed store. Tested: a page that dies right after a flush has the group on reload, one that
    dies before it doesn't (`tests/web_sqlite_page.rs`); a guest's page crashed right after its
    device was set up keeps the device on reload (e2e `web_guest_store`).
  - **One owner:** the mirror has no lock; two pages writing it would lose each other's pages.
    §9.4's Web Lock decides: a second tab of the same account (member or guest) follows the first
    and never opens the store, and takes it over once the first is gone (e2e `web_guest_store`).
    Two SQLite instances writing pages into one mirror would tear the database, so a page without
    Web Locks refuses to open the store (the start fails); every supported browser has them.
  - **Letting go:** a core that stops (handed over, signed out) flushes the mirror, closes the
    store and only then lets go of the lock (`Core::close`), so no write of its own reaches
    IndexedDB after another tab read it; and its mirror forgets its copy in memory (`forget_db`,
    a vendored patch), so if this page owns the store again later it reads what the other tab wrote
    instead of opening its own older copy and writing its pages over the other tab's. What a flush
    that timed out didn't write is lost as in a crash of the tab (the sync fetches it again).
  - **Durability:** the mirror's transactions use IndexedDB's default durability, which Chromium
    and Firefox treat as relaxed: a tab or browser crash keeps what a flush waited for, an OS crash
    or power loss can lose the last flushes, MLS state among them (messages the sync fetches
    again). `strict` was not chosen without measuring what it adds to every request.
  - **Without the key** IndexedDB shows what the OPFS pool's files show: the database's size and
    which pages each commit rewrote, and when.
  A store only in memory (`open_in_memory`) is not keyed in the browser: SQLite3 Multiple Ciphers
  refuses keys for memory databases, and its pages never leave the wasm memory.
- **Files:** one pool per store, `teamcraft-sql/<database name>/.opaque`: a few files with random
  names, each a 4 KiB header that names the file it holds (`/store.db`, its journal) in plaintext,
  then the encrypted pages. Without the key they show the database's size, which pages a commit
  rewrote and when (the log's frames until a purge); less than the record log, which shows the
  size and grouping of each record.
- **One owner:** the pool holds a sync access handle on each of its files for the worker's life,
  which locks them as the record log's handles do: another worker's open fails with `InUse`, and
  §9.4's Web Lock decides first which tab's worker that is. A handover ends the worker, which
  closes the handles (or, without ending it, `release_sql_store_files`).
- **The move (`store/browser/store_move.rs`):** on a member's first start after the update (in the
  worker: the record log on OPFS, or IndexedDB's records; in the page: IndexedDB's records), and on
  a guest's first start in the page after it (a guest who reloads during a meeting keeps the
  device), the sealed records are copied into the SQL store by the same copy Android's move runs
  (`store::sealed_move`, §9.2): walked in ID order, opened with the sealed store's keys, written
  with `put` and `upsert_message`, 8,192 records per transaction together with how far the walk
  got and the counts per table and conversation, the derived tables left behind and built again,
  every count checked at the end. Neither the browser's pool nor the page's mirror has a rename, so
  the copy is written into the store's own database and its bookkeeping (`sealed_move`) marks it unfinished until the last
  transaction drops it; an open that finds the bookkeeping goes on with the copy, one that finds a
  store with data and no bookkeeping takes it as moved. Only then, and only after the SQL store
  opened again (in the page: and the mirror flushed), the sealed records go: the record log's directory and IndexedDB's records, never
  the IndexedDB database, which wraps the database key (point 5) the SQL key is derived from. A
  copy found wrong (counts, or a key that opens no sealed record) is deleted and the sealed records
  kept; records that don't open are counted and the sealed records then kept (`sealed_kept`) for
  whoever looks, as natively they are set aside. Between batches the worker yields and the page
  shows the progress ("Updating your local data"); a handover to another tab stops the copy and
  that tab's worker goes on where it stopped. While both exist the two stores are keyed apart
  (the sealed records under the database key's HKDF lookup and record keys, the SQL file under
  `derive_sql_database_key`); what the copy adds for someone holding the files without the key is
  nothing either store doesn't show alone.
- **One home:** a member's SQL store lives in one place, the page's mirror or the worker's pool,
  never both (`store_home`, asked at every start before any store opens, looking at names and
  counts only). The mirror comes first: while it holds the database (pages in its object store),
  the store lives there. Else OPFS's files (the pool, or an older record log) make it the worker's.
  A core in the worker that finds the store in the mirror (the member turned the worker on; every
  member once the worker is the default, #2407) moves it into its pool before it opens it: the
  database's encrypted pages read in one IndexedDB transaction (whole commits only), written over
  whatever the pool held (its database and log; a log of an earlier try is never applied), the file
  flushed to OPFS, the store opened with its key, and only then the mirror's pages deleted, in one
  transaction. Until then the mirror is the store, so a move cut short is made again from it,
  never from the pool; a move from the sealed records the page left unfinished goes on in the pool
  (its bookkeeping is in the database). The copy is the same bytes under the same key (the cipher
  binds a page to its number, not to the file it is in): nothing is decrypted, and nobody
  without the key learns more than either place shows. The way back (pool to page, for a member who
  turns the worker off) isn't built: a store on OPFS stays the worker's, as since S6. Safari 17 and
  18 (OS policy), private modes and members who keep the core in the page run on the mirror;
  every supported browser has the IndexedDB database list the start asks (`indexedDB.databases()`),
  and an open that would create a database aborts its upgrade.
- **Writes that fail:** SQLite answers a write at once: a group the pool can't write (quota) rolls
  back whole and its caller gets the error, nothing is retried, and the sync fetches again what it
  held. The store notes the loss; the web core's flush then asks the browser for the origin's room
  (`navigator.storage.estimate()`): with less than 16 MiB left it reports `QuotaExceeded` (the
  "changes not saved on this device" banner of §9.4) and pauses the sync until a group commits again
  or there is room; otherwise it reports the failed group once.
- **Push previews (the service worker):** the worker has no sync access handles either. For an
  account whose store moved it reads a copy from where the store lives (the mirror first, as
  `store_home` does). From the mirror: the database's pages in one read-only transaction, which
  holds whole commits only, since the mirror writes a commit's pages in one; a page missing in
  between is a corrupt copy, and the push shows the generic notification. From the pool: every file
  taken with `getFile()` (no lock) before any is read, the database and its log by the names their
  headers give. Either goes as bytes into SQLite's memory VFS, keyed with the same derived key,
  opened with `query_only`; no key or plaintext leaves wasm. A pool file that changed after it was
  taken fails to read and the copy is taken again, so a copy is the database and log of one moment
  (a commit appended between takes is a prefix SQLite reads as one).
  The copy never writes back; it lives in the worker's memory for the push. A copy that still holds
  the move's bookkeeping isn't the store yet: the sealed records are read. The service worker every
  visitor installs carries no SQLite: the push code with SQLite is a module of its own
  (`teamcraft-push-sql`, its glue inlined into `sw.js` like the first's), a file of the signed
  release marked `on_demand`, so it is fetched and checked against the signed hash only for such an
  account: when a page says the store moved (`push_store_moved`), or within the push otherwise. If
  it can't be loaded, the push shows the generic notification (logged once), as for a store that
  doesn't open. `sw.js` takes the push code with SQLite when OPFS holds the pool or the origin
  lists the mirror's database (`indexedDB.databases()`; where it can't list them, too: that code
  reads the sealed records as well); the plain push code refuses a pool instead of reading the
  emptied sealed records, and doesn't look for the mirror again (the probe stays out of the service
  worker every visitor installs).
- **Deleting** a page store (a guest's "Leave the meeting", or a later guest page cleaning up after
  one closed without leaving; a member's sign-out or reset): the page that has the mirror open
  deletes its pages (the mirror keeps its connection to the database for the page's life), and the
  database key's IndexedDB database goes as before, so what is left can't be opened; the next page
  deletes the empty database.
- **Not yet:** the way back from the pool to the page (above); S8 deletes the sealed store.

**Sign-in tokens across reloads:** the web client keeps its OIDC tokens (access and refresh token)
in a separate IndexedDB database, `teamcraft-session`, sealed with AES-256-GCM under a
non-extractable Web Crypto key in the same way as the database key; nothing token-like is written
to `localStorage` or `sessionStorage`. A reload restores the session with a refresh-token grant
instead of a redirect round trip to the identity provider. The record names the issuer, client and
account (`sub` of the ID token) it belongs to (a provider switch discards it) and is deleted at
sign-out and as soon as the provider refuses the refresh token. When the server answers 401 (the
access token expired, or a back-channel logout ended the session) the record is only marked expired,
so the next start asks the provider, which ends it if the session is over; deleting it there lost
the sign-in whenever the page went before the next refresh (#2592). Tabs refresh one at a time under the Web Lock
`teamcraft-auth-refresh` and take over tokens another tab of the same account got meanwhile, so a
rotated refresh token is never used twice; sign-out deletes under the same lock. Tokens that name
no account are neither saved nor taken over.
The protection is the store's (table above): a copy of the profile or script on the origin can use
the tokens. A server-side session cookie (backend for frontend) was not chosen: it would hand the
refresh token to the server, which the threat model does not trust (§2 of ARCHITECTURE.md), and
needs CSRF protection and server endpoints for a gain the client can have alone.

A save that fails is reported once (`SignInNotSaved`), and the session goes on in memory. Next to
the hint that this browser is signed in, Web Storage holds what happened to the record last
(`teamcraft.sign_in_vault`: saving, saved, unsaved, cleared, loss_reported; no token-like content), so
a start that finds no record reports which it was: the page ended before the first save, never saved,
removed by the app, saved and gone (the browser cleared or evicted it), sealed under a key that can't
be read now, or not openable. It is reported once: `loss_reported` stays until the next sign-in.

**Browsers that can't keep a key (issue #2592).** WebKit wraps a `CryptoKey` with a per-app master
key from the keychain before writing it to IndexedDB. When that fails, `put` throws
`DataCloneError`, and a stored key whose unwrap fails reads back as `null`. Seen on iOS, in the
home-screen web app. A stored key that reads as nothing is read once more after 300 ms (the
keychain may be back); if it still doesn't read, or the browser refused to store it, the vault keeps its wrapping key as 32 random bytes in its own database
(`wrapping_key_bytes`) and imports it non-extractable for each use; records open with either key,
and a record sealed under a key that can't be read now is kept, not deleted, in case it reads again.
The DPoP key does the same with a private JWK (§3.1.2). The database key of §9.1 point 5 is not
changed by this (no such failure has been seen for it).

| Attacker                                      | `CryptoKey` kept (normal)                               | Key kept as bytes (fallback)                    |
|-----------------------------------------------|---------------------------------------------------------|-------------------------------------------------|
| Copy of the browser's files, without keychain | Protected on WebKit (the master key is in the keychain) | No: the key is next to the records              |
| Copy of the whole profile (Chromium)          | No (table above)                                        | No                                              |
| Script on the origin, while it runs           | Can use the key and read the tokens                     | Same                                            |
| Script on the origin, after it's gone         | Has the tokens it read; no DPoP key                     | Has the tokens and may have copied the DPoP key |

What stays: the tokens are never in Web Storage, the fallback is only taken where the browser
refused the key (no downgrade by choice), and the OS's own protection of the app's files (iOS data
protection) is unchanged. What is lost on such a browser is protection against someone holding the
browser's files but not its keychain; the alternative, nothing kept across a reload, would send the
user through the identity provider on every start, and to its login page once the provider's session
ended.

### 9.2 Android and iOS (implemented)

SQLCipher, as on the desktop (`SqlCipherStore`, `<account>.sqlcipher.db`): every page of the file is
AES-256-CBC with an HMAC-SHA512 per page, under the 256-bit database key used as SQLCipher's raw key
(`PRAGMA key = "x'…'"`, no passphrase derivation). OpenSSL is compiled from source into the app
(`bundled-sqlcipher-vendored-openssl`), since the NDK ships no libcrypto; `cargo deny` follows its
advisories. The database key is generated by the app, wrapped with a non-exportable AES-256-GCM key
in the Android Keystore (StrongBox or TEE where the device has one) and stored wrapped in the app's
private files. Unlike the browser, the Keystore key can't be read even with a copy of the app's data
directory: unwrapping needs the device. No user authentication is required for the key, so push
wake-ups (§7) can open the store while the screen is locked; the wrapped key is excluded from
backups, so a restored backup can't be opened elsewhere. The core holds the unwrapped key only as a
`SymmetricKey` (zeroized on drop) and the `PRAGMA key` text in a `Zeroizing` string; neither is
logged.

**The move from the sealed store (store plan S3, docs/unread-model.md §9).** Versions before kept the
same key and the sealed-record construction of §9.1 over plain SQLite (`SealedSqliteStore`,
`<account>.teamcraft.db`). The device's keys, the MLS state, the outbox and the pending actions live
only there, so the first open after the update copies it (`teamcraft_core::store::sealed_move`)
before anything reads the store:

1. The sealed records are walked in ID order, read 4,096 at a time, each opened and written to
   `<account>.sqlcipher.db.tmp` (entries with `put`, messages with `upsert_message`). Left behind:
   the catalog's own nodes, and an explicit list of tables the app builds again from the copied
   records (`DERIVED_TABLES`: the local search index and its queue, §10.1, indexed again from the
   messages, and the chat list's kept counts, counted again); every other table is copied. Every
   32,768 records are one SQLCipher transaction together with the last record ID copied and how
   many entries of each table and messages of each conversation were copied, so a process killed at
   any point goes on after the last commit. While the copy is written, the secondary indexes of the
   message tables are set aside (their definitions kept in the bookkeeping) and built again at the
   end: the records come in random order.
2. At the end the walk must have seen every record the sealed file holds (left-behind records
   count as walked), and every count is checked against the copy (per copied table, per
   conversation, and in total); the bookkeeping goes, the log is written back into the file (the
   store's truncating purge), the file is synced, renamed to `<account>.sqlcipher.db` and the
   folder synced.
3. Once that file has opened, the sealed files are deleted. A copy that fails its check is deleted
   and the sealed store kept, so the next start copies again; a store whose key doesn't open the
   sealed records is the unreadable store of §9.5 (set aside, both files, never deleted).

The same 32-byte key keys both files during the move: it is SQLCipher's raw key and the input of
the sealed store's HKDF, which derives its lookup and record keys from it. One key in two
constructions is accepted here (the desktop's media cache does the same with its key): the sealed
file only lives until the move is done. One move runs at a time (a file lock beside the new file);
records that don't open with the key are counted and the sealed file is then set aside
(`….unreadable-<ms>`) instead of deleted. The sealed file is deleted, not overwritten: it is
ciphertext under a key the new store keeps, and flash keeps old blocks anyway. Until it is deleted it adds nothing a copy of the new file doesn't
already show to someone without the Keystore. What changes for an attacker with the files but not
the Keystore: the sealed store hid the record count only up to its padding, SQLCipher shows the
file's page count; neither shows names, IDs or contents.

**iOS (store plan S4).** The same SQLCipher store and the same move, with two differences: the
crypto provider and the first 32 bytes of the file.

- *Key.* The 256-bit database key is generated by the app (`SecRandomCopyBytes`), one per server and
  account, and kept as a generic-password item in the Keychain access group the app shares with its
  notification extension (`database-key.<server>|<account>`), as for the sealed store before. It is
  `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`: the extension opens the store for a push while
  the phone is locked, and the item never leaves the device (no backup, no migration to another
  phone). Before the first unlock after a reboot the Keychain read fails, so nothing opens: the app
  started in the background never creates a key it can't read (that would lose the store) and waits
  for the foreground, and the extension shows the generic notification (below).
- *Crypto.* libsqlite3-sys builds SQLCipher on CommonCrypto on Apple targets
  (`SQLCIPHER_CRYPTO_CC`, Security.framework), as SQLCipher's own Apple builds do: no OpenSSL in the
  app. Pages are AES-256-CBC with an HMAC-SHA512 each, as on Android. libsqlite3-sys takes OpenSSL
  instead when it finds one in the build's environment (`OPENSSL_DIR`, `OPENSSL_LIB_DIR` and
  `OPENSSL_INCLUDE_DIR`, plain or prefixed with the target), so `build-xcframework.sh` unsets them.
  Every open logs `PRAGMA cipher_provider` and flags one that isn't `commoncrypto` (a debug assertion,
  a warning in release builds).
- *Plaintext header (#2528).* iOS kills an app that is suspended while it holds a lock on a file in
  the shared App Group container (0xdead10cc), unless it sees a SQLite database there. A SQLCipher
  file starts with its random salt and looks like random bytes. So the iOS store sets
  `PRAGMA cipher_plaintext_header_size = 32` (`FileHeader::Plaintext`, `PLAINTEXT_HEADER_BYTES`):
  the first 32 bytes of page 1 are SQLite's own header, neither encrypted nor covered by the page's
  HMAC. They hold only SQLite's format fields: the magic string `SQLite format 3`, the page size,
  the file format versions, the bytes reserved per page (SQLCipher's IV and HMAC, so the file shows
  it is an encrypted SQLite file), three fixed payload fractions, a change counter (in WAL mode
  bumped only by some checkpoints) and the database size in pages (the file's length shows that
  anyway). Nothing of the content, the schema or the key. What someone with the file learns beyond
  what any SQLCipher file shows: that it is a SQLite database of this size, and a rough counter of
  write-backs. Changing those bytes can make the file fail to open, which write access to the file
  allows anyway; it can't change what a page decrypts to.
- *Salt.* SQLCipher keeps its 16-byte salt in those bytes otherwise; it is not secret (plaintext in
  every SQLCipher file) and, with a raw key and no passphrase derivation, only derives the HMAC key
  apart from the encryption key. With the header in plaintext it must come from outside the file.
  It is derived, not stored: `HKDF-SHA256(database key, "TeamCraft-v1 sqlcipher file salt")`, the
  first 16 bytes (`teamcraft_crypto::local_store::sqlcipher_file_salt`), and given with the key
  (`PRAGMA key = "x'<key><salt>'"`). So it lives where the key lives, in the shared Keychain item,
  readable by the app and the extension under the same rule, and can never be lost or replaced
  apart from the key: a stored random salt would be a second item whose loss makes the store
  unreadable. Each key is random per server and account, so each store has its own salt; a store
  set aside and created again under the same key gets the same salt, which is safe for the same
  reason reusing the key is (a random IV per page write).
- *The move.* As on Android (above), with the sealed store at the same name. The move's lock file is
  no database, so on iOS it lives in the app's own container (`Library/Caches`), not in the shared
  one beside the store: holding it there can't get a suspended app killed. The extension never
  takes it (it never moves). iOS gives an app in the
  background seconds, not the minute a large move takes on an old phone, and a move holds its lock
  and the copy: the app pauses moves whenever it isn't in the foreground, also at a launch
  into the background (`set_store_moves_paused`). A move under way stops after the chunk of 4,096
  records it is copying, commits what it copied and lets go of every file; the next start in the
  foreground goes on from there. Only the finish (indexes, check, rename) runs to its end once begun,
  within the background time the app asks for when it leaves the foreground. The notification
  extension never moves the store: while a move is due or under way its open fails before it
  touches a file, and the push shows the generic text, keeping the sealed payload so the app in the
  foreground can open it. The free-space check uses the space the app reports before each open
  (`volumeAvailableCapacityForImportantUsage`, which counts what iOS frees on demand; the file
  system's own free space doesn't), so a move that can't fit asks the user to free the room before it
  starts (`StoreMoveState::NeedsSpace`). A move that still finds the disk full keeps its copy and asks
  the same.

Plaintext outside the sealed store, and how long it lives:

- Files the user opens are decrypted to a folder per account (`downloads/<account>`), so another
  app can open them; they are deleted at sign-out (a file that is gone is shown as not downloaded).
- Files to send are copied out of the picking app into `outgoing/<account>`; the core deletes each
  copy once its upload finished or failed for good, and the folder is wiped at sign-out.
- Notifications show what the workspace policy allows (§7) and are removed at sign-out.
- Android's launcher and share sheet get the names and pictures of the notes, of up to four recent
  conversations and of those with a notification, never a message (`ConversationShortcuts`, #208).
  They follow the notifications' rules: none while the app lock is on or the device's setting or the
  policy hides names. They go when a rule changes, when the conversation leaves this device and at
  every end of a session. One the user pinned to the home screen can't be removed by an app: it loses
  its name and picture and is switched off.
- A file dragged out of the desktop app into another one (#208) is decrypted once the user drags it,
  never before, to `dragged-files` in the app's cache folder (0700 on Unix), under the sender's file
  name made safe (`sanitize_file_name`). The other app gets the address of that copy. The copy goes two
  minutes after a drag that wasn't dropped, an hour after one that was, once no composer attaches it
  any more; at sign-out, at an account switch and when the user quits the app. A crash, or a logout of the
  desktop (SIGTERM), leaves them until the next start.

Sealed outside the store: the chat list as it was shown last (conversation names, unread counts and
each conversation's last line, the same as the notifications show), so the next start shows it in
its first frame instead of waiting for the store to open. It is AES-256-GCM in the app with a random
key that the Keystore key wraps like the database key (`SealedCache`), excluded from backups like the
rest of the app's files, replaced by the real list once that is read, and deleted on every end of a
session (sign-out, an expired refresh token, a server change). Changes the list didn't see (a
message deleted or purged while a conversation was open) make the app read the list again when it
goes to the background, which rewrites the cache; one that arrives while the app isn't running stays
in the sealed cache until the next start reads the list.

The media flow (camera, gallery, editors) keeps its open state for a killed app: the selection, the
caption and the drawn text, sealed the same way (`MediaDraftStore`), deleted when the flow ends, at
every end of a session, and after a week without coming back. Photos and videos taken with the
app's camera wait in the core's staging folder, which sign-out wipes. Neither the draft's files nor
the camera's folder name the conversation or thread (#1377): they are named `d-{group}-{draft}`,
both parts HMAC-SHA256 under a random secret of the device that the Keystore key seals like the
drafts' own keys (`media-flow/names.key`), the group of the conversation and the draft of the
conversation and thread, the way the media cache names its groups (§9.6). A dropped conversation's
drafts are found by their group, without an index; what the names show someone with the files but
without the Keystore is which drafts belong to the same conversation. Drafts and camera folders of
older versions (`draft-{conversation}-{thread}`) are renamed when the app first opens the drafts,
one atomic rename per file, so a kill in between leaves files the next start renames. The camera's
photos and videos are sealed in that folder (#1388, `SealedMedia`): AES-256-GCM in 64 KiB segments,
each with its own tag, under a per-file key `HMAC-SHA256(capture key, label || random salt)`; the
capture key is an HMAC of the naming secret under its own label, so it goes with `names.key` at
sign-out and a Keystore that lost its key loses both. A segment's nonce is its index and whether it
is the last one, and the header (format, segment size, salt) is the associated data of every
segment, so changed, reordered, dropped, appended or cut segments fail to open (the STREAM
construction). A photo is taken into memory (`OnImageCapturedCallback`), not into a file, and sealed
before it is written; its EXIF is replaced by one that holds only the orientation (no camera make,
model or time). The recorder writes a seekable MP4 to a file, so a video is plain while it is
recorded and is sealed as soon as the recording ends, the plain file then deleted (a delete, not a
wipe of the flash). The review, the editors and the thumbnails read the plaintext through the
sealed file (photos decrypted in memory; videos through a decrypting Media3 `DataSource` for
ExoPlayer and a `MediaDataSource` for the frame and length reads). Trimming, muting and scaling a
camera video go through Transformer without a plain file (#1403): it reads the sealed file through
that `DataSource`, and the one read Media3 does with a source of its own (the trim optimization's
sample table) through a `content:` URI of a non-exported provider that decrypts as it is read, a
descriptor from the platform's proxy file system (`StorageManager.openProxyFileDescriptor`) under a
random token that exists for the length of the export; if that read fails, Transformer re-encodes
the whole video instead. The output, for every video the flow edits or packs again, is sealed while
it is muxed (`SealedMedia.SeekableWriter`, version 2 of the format: a muxer goes back to patch sizes,
so a segment can be sealed more than once, and each carries a random nonce, its index and last flag
in the associated data; only the segment being worked on is plaintext, in memory). What leaves that
is what was always plain: the copy to send, decrypted straight into `outgoing/<account>` like every
file to send, or the one the user saves to the gallery. An unedited camera video is decrypted
straight into `outgoing/<account>` the same way. The decoders' and encoders' buffers hold frames in
memory as they would for any video. Unfinished seals and exports a kill left (the exports sealed, in
the cache) go at the next start once they are an hour old. Opening a draft seals camera files of
older versions (or of a recording a kill interrupted) and deletes what the draft doesn't name, such
as a recording a kill cut off. Pictures are drawn again
before they are sent, without their metadata; videos are packed again (no re-encoding unless
edited) with only their orientation, so no location or camera details go along. A video the device
can't pack again, unedited, goes as it is, as a file sent from the file picker does.

**App lock (Android and iOS, optional).** A biometric or device-passcode gate in front of the app, and
the app switcher shows a cover instead of the chats while it is on. It is a gate, not storage
encryption: the database key is protected the same way with or without it (it must open for push wake-ups
while the phone is locked), so it protects against someone holding the unlocked phone, not against
anyone who can read the app's storage. On iOS, while it is on, notifications say only that something
arrived (no sender, no text; calls still ring); Android always shows a generic version on the lock
screen. Switching it off or lengthening its delay asks again (iOS).

On Android 11 and later the unlock is tied to a key operation (#1200): a non-exportable AES key in the
Android Keystore (`AppLockKey`) that may be used only right after the system prompt checked strong
biometrics or the screen lock, once per prompt. The prompt gets a cipher of that key; the app opens
only when that same cipher then encrypts, which the Keystore (outside the app's process) refuses
without the authentication. So a forged "success" callback, the way a hooking tool on a rooted phone
would fake it, no longer opens the app. Weak biometrics (some face unlocks) can't authorize a key, so
there the prompt asks for the screen lock. The key guards no data; it only proves the prompt:

| Situation                               | What happens                                                          |
|-----------------------------------------|-----------------------------------------------------------------------|
| No key yet (first unlock, update)       | Created before the prompt                                             |
| Screen lock removed                     | The device invalidates the key; the app opens and drops it            |
| Screen lock set again or changed        | The invalidated key is replaced before the prompt                     |
| Fingerprint or face added               | The device invalidates the key; replaced before the prompt            |
| Keystore fails to create or use the key | The prompt alone decides (logged), so nobody is locked out            |
| Prompt succeeds but the proof fails     | Lock screen says so; key replaced if broken; after 3, prompt alone    |
| App lock turned off                     | Key deleted                                                           |
| Android 8 to 10                         | The prompt alone decides: it can't combine the screen lock with a key |

"No screen lock" is the device's own answer (`KeyguardManager.isDeviceSecure`), not whether the
prompt is available. What it doesn't protect against: an attacker who already runs code inside the
app's process on a rooted phone can skip the gate in other ways. Making the Keystore throw (a hooked
`Cipher.init` or `KeyStore.getInstance`) or the proof fail three times leads to the prompt-alone
fallback, where a forged success opens the app again; faking "no screen lock" opens it directly; and
such code can call the unlock itself or read what the open app shows. These fallbacks are accepted
so a misbehaving Keystore never locks anyone out of their chats. The database key stays unbound to
the app lock because push wake-ups need it while the phone is locked; binding the store to the
prompt would break notifications. The binding above raises the bar from hooking one callback, it is
not storage encryption.

### 9.3 Web client integrity (implemented)

The server serves the web client's code, so a compromised server could serve a client that leaks
everything (§9.1). Signing the releases narrows this to what the operator controls:

- **Release manifest.** `scripts/sign-web-release.sh` (run on the machine that holds the release key,
  not on the server) writes `release.json`: every file of the bundle with its SHA-256, and an Ed25519
  signature over `teamcraft-web-release-v1\n` + the canonical JSON of `{version, files}` (sorted keys).
  It also pins the release public key into `sw.js`. The files include the Rust half of the service
  worker (`teamcraft-web-sw_bg.wasm`). The release workflow runs it on the published web bundle when
  the secret `TEAMCRAFT_WEB_RELEASE_KEY` exists (release.md); without it the bundle is unsigned and
  the UI says so.
- **Verifying service worker.** On install and on every update `sw.js` fetches `release.json`,
  checks the signature against the pinned key, fetches every listed file, compares the hashes and only
  then stores the files in a versioned cache and activates. Files may come from the browser's HTTP
  cache or, unchanged, from the previous verified version's cache, so an update downloads only what
  changed; the hash check is the same for every source, and a mismatch is fetched once more from the
  network before the update is dropped. Precompressed responses (`.br`/`.gz` next to the files) arrive
  decoded, so the hashes are those of the files as built; the variants are not part of the manifest.
  The app is served from that cache, never from the network. `/api/` is left alone, with one
  exception: the brand's colors (`/api/v1/brand/theme.css`, docs/branding.md), which the page waits
  for before its first paint, answer from the copy of the last start while the fresh one is
  fetched for the next (#1465). They are colors of the same origin, outside the signed release
  as they always were.
- **Parts loaded when first used.** The app is split into wasm chunks that load when their part of
  the app first opens (#334). `release.json` lists them in `lazy` (the wasm files `index.html` and
  `sw.js` don't name, including the signed-in app's, and the UI's texts, one file per language of
  which a page fetches the one it shows, #1437), outside the signature so that older workers
  still verify the manifest. The worker installs without them, and fetches a chunk the first time a
  page asks for it, or in the background about 15 s after a page other than a guest's meeting page
  loaded (so guests never download the signed-in app), checks it against the signed hash in the
  version's verified file list and only then stores and serves it. Files only some people use are
  also listed in `on_demand` (the background effects' segmentation worker and model and the photo
  backgrounds' full pictures, #439; the voice decoder's worker and module, #2140; the interface
  fonts, #1494; the push code with SQLite, which the service worker itself fetches for an account
  whose store moved, §9.1; and the files in the signed-in
  app's pack, below): the
  worker skips them in the background fetch. A server that edits `lazy` or `on_demand` only
  changes when a file is downloaded, never what runs. A chunk that doesn't match its hash isn't
  served, and the pages warn as for a release that doesn't verify.
- **The signed-in app's pack (#1465).** The chunks the signed-in app needs at once are also joined
  into one file of the release (`teamcraft-ui-session-<id>.pack`, in `lazy`), so a start fetches one
  file instead of 866. It is a file like the others: listed in the signed manifest with its SHA-256,
  and checked by the worker before it is stored or served. The chunk loader only cuts the pack at
  the offsets of the release's own loader script, which is signed too; a chunk taken from it is
  the same bytes as the file of that name, and a page whose pack doesn't arrive fetches the files. A page of a release whose chunks
  the server no longer has (a deploy since it loaded, before the background fetch) gets an error
  for that part of the app with a retry and a reload, which brings the new release.
- **Failed updates.** An update that does not verify is dropped: the previous verified version keeps
  running and the pages are told, so the UI warns (and shows the key's fingerprint on the About
  screen). A worker the browser stopped restores what it verified from a cache before answering.
- **Updates.** Opening the app (a new tab, a reload, a meeting link) starts the newest release
  (#2707). Before the app's wasm is fetched, the loading screen (`loader.js`, awaited by `init.js`)
  asks the service worker (`fresh_check`). The worker says at once that it checks (the screen gives
  a worker that has to start 4 s for that), then decides: a newer worker the browser already
  installs or holds waiting (it looks on every navigation) counts as a newer release; otherwise it
  reads `release.json` past every cache, for at most 3 s. When that names another version, the worker has the browser fetch `sw.js`
  (`registration.update()`; every release's `sw.js` carries its version, so it always differs) and
  waits for the new worker's install, which verifies the release exactly as above; the screen says
  "Updating…". Once the new worker waits, verified, it is asked to take over and the page reloads
  into it. `release.json`'s version is only the trigger: a server that lies about it causes an
  install that doesn't verify, and the cached release starts, with the warning as for any failed
  update. Releases only move forward: a fresh open switches only to a strictly newer version
  (semver; what isn't a version is never newer), and a worker whose signed release is older than
  the running verified one fails its install, so neither a fresh open nor the browser's own update
  checks roll back to an old, signed but vulnerable release (the same version, a rebuild signed
  again, may install); a server that replaces `sw.js` itself still defeats this, as it defeats the
  whole check (see Limits). Offline, a slow answer, an install that takes longer than 90 s or a
  takeover that doesn't happen start the cached release as before, and a tab that just switched
  doesn't check again for a minute, so a switch can't loop. A screen that stops waiting tells the
  worker (`fresh_cancel`), which then installs what it found but doesn't ask it to take over: the
  page runs the cached release, and the new one waits for a reload as for any open page (#2748). Pages already open keep their release: a verified update waits
  for them until the user reloads (the page offers "a new version is ready") or every tab closed,
  so nobody loses a page under their typing or in a call. A page too old to keep working switches as
  soon as the user left it alone for 30 seconds and no call runs: one below the server's
  `minimum_client_version`, or one that met data in a format a newer version wrote (a key bag, a
  message, the local database; the core reports `update_required` instead of "unreachable" and never
  calls such data damaged). Until then, or when there is no newer release, the banner says why; such
  a tab switches by itself at most once in ten minutes (`sessionStorage`). Only a release a worker
  verified ever waits, so every switch lands on a signed release. Each
  page is served from the release it was loaded with (the worker remembers the release per page),
  and a release's cache is deleted only once no page uses it, so a page never loads files of two
  releases. Pages call `registration.update()` when they become visible, come back online and
  hourly, at most every 15 minutes, and at once when they learn they are too old, and ask
  `GET /api/v1/client-compatibility`. "Reload now" asks the waiting worker to take over and
  reloads only once it did (`controllerchange`), never under the old worker: the browser activates
  the new worker only after the running one finished its events, so the running worker stops its
  background fetch of lazily loaded files as soon as a newer release waits (#1045). If the switch
  doesn't happen within a minute the banner says so and the button tries again.
- **Call module.** The browser's call engine (`teamcraft-web-calls`, §8) is a separate ES module and
  wasm the page imports after sign-in. Its files are part of the release like any other (listed in
  the manifest, served from the verified cache); the build gives them content-hashed names and writes
  them into `index.html` (`<meta name="teamcraft-calls">`), so a page never imports another build's
  module, also without a service worker.
- **Push code.** The service worker needs Rust for push (§7: open the sealed wake-up, read the store,
  build the notification). A worker cannot verify scripts it loads with `importScripts`, so
  `scripts/finish-sw.sh` (a Trunk hook) inlines the JS glue into `sw.js`, and the worker reads the wasm
  only from the verified cache, where the manifest pins its hash. A build without a pinned key (development)
  loads it from the network and says it is unsigned.
- **Limits.** The browser fetches `sw.js` itself on update checks, outside the worker's control, so a
  server that replaces `sw.js` defeats the check, and so does the very first visit (trust on first
  use). The check protects returning users against a changed or partly replaced bundle, and gives
  auditors a signed list of what a release is. People who need more use the desktop and mobile apps,
  which do not take their code from the server.

**Shares from other apps (#208).** The manifest declares a `share_target` (#1324), a release after the
service workers that handle it, so browsers offer the web app as a share target and POST what was
shared to `/share-target`. A service worker
that knows the path answers that itself and keeps the content in a cache of its own, in the clear like
any picked file, until the user picked a conversation (at most 7 days, at most 5 shares and 4 GiB;
wiped at sign-out, when the account can't stay on the device, and when somebody else signs in after a
session ran out). From there it takes the normal encrypted send.

What this doesn't cover: with no active worker that knows the path (never installed, evicted, or one
from before this handling), the browser sends the POST with the plaintext to the network. The proxy
answers it with `303 /?share-failed` (docs/operations.md) and doesn't buffer the body; without that
line a proxy may buffer it to disk on the VPS before the server answers the same way unread. A
compromised server or proxy could keep it, as it could serve a page that leaks anything else (above).
The worker also can't tell the share sheet from a form on another site: a site can plant a share
(a foreign referrer is refused, but a page can hide its referrer). So shares are capped, and the picker
names the files and sizes and says they came from outside; nothing goes out without the user's send.

### 9.4 One owner per store, durable writes (implemented)

Every store is loaded into memory, worked on there and written back. Two cores on the same store
would each keep their own copy of the MLS state, the outbox and the key packages; whoever writes last
wins per record. MLS epochs fork (messages become undecryptable) and queued messages go out twice.
So exactly one core owns a device's store at a time:

- **Web.** The tab holding the Web Lock `teamcraft-core-<user>` (`navigator.locks`, taken with
  `ifAvailable` before IndexedDB is opened) owns the store, runs the core and is the only tab that
  shows the app (#744). Other tabs of the same account are inactive: they show "TeamCraft is
  already open in another tab" with "Use here", and their few `core_*` calls (the session check)
  go over the `BroadcastChannel` of the same name to the owner. "Use here" asks the owner over that
  channel to hand over and waits for the lock. The owner refuses while the user is in a call (the
  user can then end the call and ask again), but not for a call the user just hung up and the call
  module is still ending; otherwise it has the composers store their drafts, waits for IndexedDB to
  hold everything written (the outbox included, at most 5 s), stops its core, which releases the
  lock, and shows "TeamCraft was opened in another tab". Calls move with the app
  (§8, "Calls and browser tabs"): the new active tab offers them at once. Every inactive tab waits for
  the lock, so when the active tab closes, crashes or is discarded one of them takes over by
  itself: the tab that gets the lock holds a roll call on the channel (150 ms; only live tabs
  answer) and keeps it only if it should run the app — the tab where "Use here" was pressed, else
  the one focused or shown last. Otherwise it passes the lock on and queues again after a short
  jitter; after five passes in a row it keeps it. A reload of the active tab finds its own account
  in the tab's session storage, claims the lock like "Use here" and waits up to 3 s for it instead
  of asking. Browsers without Web Locks run one core per tab, as before. The service worker only reads
  the store (push previews, §7) and opens it without upgrading it (§9.5); on OPFS it reads a copy
  of the files and can't write at all (§9.1). A store on OPFS is opened by the core in the lock
  holder's dedicated worker (§9.1, #2363): the tab holds the lock and the channel, its worker the
  file handles. A handover flushes the worker's store, has it stop its core and drop the store,
  which closes the handles, then ends the worker, and only then lets the lock go: the next owner's
  worker opens the files the moment it has the lock. If the files are still held (a tab that
  crashed, was killed or discarded: the browser lets go of its handles late, reportedly up to 10 s),
  its open tries again with doubling pauses (200 ms up to 2 s) for 20 s, while the start screen says
  it waits for another tab (#2666), then fails with `InUse`, shown as "local data in use" with
  "Try again", which opens it again. A page
  that goes into the back/forward cache ends its worker but keeps the lock and the channel (§9.1):
  a tab that asks for the lock meanwhile gets it once the browser evicts the cached page (Chrome
  evicts a cached page whose lock another page waits for; Firefox 160 didn't cache the app's page
  at all in the e2e test), and a page that comes back starts a new worker on the files.
- **Desktop.** One running instance on every OS (Tauri's single-instance plugin: a named mutex on
  Windows, D-Bus on Linux, a Unix socket on macOS); a second launch shows the first instance's window
  and exits. Behind that, an OS file lock (`<store>.lock`, `StoreLock`) keeps any second process off
  the store, for example on Linux without a session bus. The OS releases it when the process ends.
- **Mobile.** One app process. The iOS notification service extension opens the same store under a
  cross-process lock and never advances the account's state: it opens a push with
  `notification_probe_for_push`, which shows what the store and the one fetched message give and,
  when that isn't enough, catches the conversation up on an overlay of the store in memory through a
  read-only API, both thrown away afterwards (§7.2). It never saves MLS state. It writes only its push
  bookkeeping (received pushes, what it showed). Everything else that comes with opening a store is
  the app's: the extension runs no step of the store's layout (the wipe's `VACUUM` would take memory
  and time it doesn't have, and keep the app out of the store while it starts) and no upkeep, and
  opening the client writes nothing either, not the upload limit, the catch-up marks (the app may be
  catching up next to it), removal records or account data. A store that needs a layout step doesn't
  open in the extension: found on a read-only connection, it shows a generic notification and stays
  as it was for the app's next start (#1198). Marker steps change no table, so a store with only those
  ahead still reads; the extension doesn't set them. Likewise it doesn't move the MLS record of a
  version before 1.0.9 (that takes several times the state in memory, and would keep the app out of the store): it doesn't
  open then, shows a generic notification, and leaves the move to the app. Until 1.0.9 its core did
  catch a conversation up when the app wasn't syncing, writing MLS state next to the app's copy
  (issue #424 review). Should another process save MLS state anyway, the app's next MLS save sees it
  and writes the whole state (§9.5). The app follows the extension's commits without a restart: the store's caches and the message cache above it drop what they hold when `PRAGMA data_version` says another connection committed, the check taken inside the snapshot of the read or once a group of writes holds the write lock, and nothing in a group is ever dropped. The screens' snapshot, built from this process's own write notes, reads everything again once per such commit (§9.5, `TrackedStore::take_changes`).

**Writes that fail (web).** IndexedDB refuses writes when the origin's quota is exhausted. A failed
write is kept and issued again on every flush, until it went through; the flush reports the reason
(quota exceeded, or the database closed for a newer version) and the app shows that changes are not
saved on this device. Without that, memory and disk would diverge silently and the next reload would
roll the MLS state back. One batch of writes runs at a time, and a batch goes with the writes of the
one that failed before it: a later write never commits without an earlier one, so what a page that
dies leaves is always a prefix of the writes (#840). A record that can't be sealed fails its batch
the same way. Failed writes are retried with backoff (1 s, doubled with every batch that fails, up to
30 s), not with every flush: new writes wait with them, and the batch that goes when the backoff ran
out takes everything. As they can be neither dropped nor refused they pile up with a full quota, one
per record written; past 2,000 records waiting for the disk the web core pauses the sync (it reads no
gateway frames and runs no connect, catch-up or upkeep; the server keeps what it holds, the next
connection catches up) until a batch went through. The user still reads and writes meanwhile, and the
storage banner stays up (#1201). A newer version of the app that upgrades the database (`versionchange`) gets
it: the old page closes its connection, stops writing and asks for a reload.
The member's encrypted SQLite store in the worker (§9.1, store plan S6) keeps nothing in memory
for later: a group it can't write rolls back whole and fails for its caller, as natively; the flush
reports it (`QuotaExceeded` while the origin has less than 16 MiB of room, which pauses the sync as
above), and the sync fetches again what the group held.

**Journal (native).** Both SQLite stores write ahead (`journal_mode = WAL`) with
`synchronous = NORMAL`: a commit appends its pages to the log (encrypted with the database key by
SQLCipher, sealed records on mobile) without syncing the disk; the log is synced and written back
at checkpoints. A commit stays atomic and survives a crash of the app; only a power loss or an OS
crash can take back the last commits, and then whole groups of writes (§9.5), never half of one.
The client repairs that like a lost write: the sync reads again what came after its stored cursors,
the outbox sends again under the same client message ID (the server deduplicates), and an own
commit the server took but the device lost shows the device an epoch behind, which asks to be
added back (§4.6). Until 1.0.11 the desktop store used SQLite's rollback journal with full syncs:
every single write cost about four syncs (create and sync the journal, sync the database, delete
the journal), and a catch-up after a long absence spent minutes waiting for the disk (#972). The
log holds old page versions until it is purged (§4.3.1, "Wiping"); a store whose database is set
aside (§9.5) takes its log with it.

**Eviction (web).** The core asks for persistent storage (`navigator.storage.persist()`) when it
opens a member's store, in browsers that decide without asking (Chromium grants it to installed or
often used sites). Firefox turns the request into a permission prompt people can't judge without
context, so there a banner after sign-in explains it first and only its "Continue" starts the
request; "Not now" or the browser's answer is kept per user on the device, so it asks once. A
meeting guest's page never asks. Without it the browser may delete the origin's data under storage pressure, and Safari
deletes it after weeks without a visit. Deleted data can't be restored from the device, but the keys
can: the enrollment screen comes up again, and when this browser had the account set up before (a
marker in local storage), it says that the browser deleted the data and offers the recovery
passphrase or linking from another device. If the browser deleted the marker as well, it looks like a
first visit, which offers the same two ways.

### 9.5 Integrity: groups of writes, layout versions, recovery (implemented)

**Groups of writes.** Records that must agree are written as one group (`LocalStore::begin_writes` /
`end_writes`, `write_group`, `Client::atomically`): after a crash, or when one of the group's writes
fails, the store holds all of them or none. SQLite stores (SQLCipher, sealed SQLite) run a group as
one transaction; IndexedDB never splits a group between two batches, and a batch is one
transaction (§9.4). Groups are synchronous, so none stays open across a network request. Grouped:
a new message and its outbox entry, a sent message and the removal of its outbox entry, the MLS
state after a processed entry, a merged own commit, a joined welcome or a join as a further device
together with the cursor past it, the applied changes and pending commit next to the MLS state, the
key bag and its "upload me" flag, the account with its key bag and the end of a pending enrollment.
If SQLite rolls a group's transaction back by itself (a full disk), the group's later writes are
refused instead of being committed one by one. Where order alone is enough (content keys are written before
the MLS state that consumed the epoch), reprocessing an entry after a crash is idempotent.

**Read connections (issues #1476, #1583).** The mobile and desktop apps (sealed SQLite) read on
connections of their own beside the engine's writing one: a read thread never waits for a group of
writes, and a group never for a long read. Every commit numbers itself in the plaintext table
`commit_stamp` (a counter and a random tag per connection: no content, no IDs). Before it commits,
the writer stages in memory which records and catalog nodes the group changed; a reader that finds a
newer number drops just those from its caches, and drops everything for a number it wasn't told of
(another process, the notification extension). Reads see only committed writes: the notes of a group
(what the UI reads again, the journal of written messages) are published after its commit, and a
reader whose snapshot is older than a note takes a new one first. A read thread's own writes go
through the writer, and its next read sees them; an action's local half (an outbox write, a read
marker) runs on a thread of its own, so the reads don't wait while it waits for the writer's lock
(issue #1756). The read threads write nothing: their caches (the sidebar's counts, the chat list
kept for the next start) are written on the actions' thread (issue #1962). The notification
extension opens no reader. The
write-ahead log is purged on a connection of its own, which counts the connections' open transactions
and truncates when they are idle (§4.3.1, issue #1684). The truncation holds SQLite's write lock through
its syncs, as long as the disk takes; the writer's groups of writes take turns with it in the store (one
that begins meanwhile waits for it there, and no truncation begins while a group is open), so a slow
sync never refuses a write with `database is locked` after SQLite's busy timeout (issue #2651). A truncation moves SQLite's data version on
the other connections; the writer counts it as another process's commit (which drops its caches and
makes the next MLS save write everything) only if the commit number moved too. The same connection
takes over SQLite's automatic checkpoint (issue #1681): the writer turns it off, and a commit that
leaves more than 1000 pages in the log asks the purge's thread for a passive checkpoint, instead of
syncing twice inside the commit under the writer's lock.

The SQLCipher store offers the same (storage plan S2, docs/unread-model.md §9), so the phones can move
to it: reader connections (`open_reader`, `query_only`), the extension's open
(`open_without_building`: a small page cache, no layout step and no commit when it opens, a store that
needs a step refused as `LayoutBehind`), the `commit_stamp` table, the purge thread, and groups of
writes that belong to the thread that began them (another thread's write waits for their end instead
of joining them). Reads never wait: a reader's group of reads is a snapshot, the writer's is nothing. Its readers keep no records in memory, so it needs no journal of what a
commit changed: a reader reads the database, and only the commit numbers order its snapshot against
the published notes. A write outside a group is a transaction of its own, numbered like a group.

**MLS state (issue #424).** The openmls provider storage (every group's tree, context, epoch and
message secrets; key package private keys) is a map from storage key to value; each entry is one
record of the `mls_storage` table (`entry/` and the storage key in base64url). A save writes the
entries that changed since the last save and deletes the ones openmls dropped, as one group of
writes, inside the caller's group where there is one (the cursor past a processed entry, the
applied changes): after a crash the store holds the state before or after the save, never a group
half old, half new (kill-point tests in `store_integrity.rs`). Joining a group or processing a
message writes that group's few changed entries, whatever the number of groups; before, the whole
storage was one record rewritten after every change, which made a catch-up of many new groups
quadratic (0.8 GB written for 300 groups, docs/performance.md). The provider storage notes the keys
it changes (our patch of `openmls_memory_storage`, which stores the same bytes under the same keys),
so a save neither reads the store nor compares the state, and the save keeps no copy of it (#840). What
is left of old secrets in memory: a sealed store's bounded cache holds entries it wrote or read and wipes
them when they leave it, and the provider wipes a value it replaces or removes, but not what openmls
copied to serialize it. The SQLite stores count what may make the disk differ from what they
accepted (`LocalStore::write_tally`): groups of writes rolled back (a full disk), single writes that
failed, and commits of another connection to the same file (`PRAGMA data_version`, another process).
A panic inside a group of writes rolls it back too: half a save, or a save without its cursor, never
reaches a client that reopens after it. After a loss or a failed save, the next save writes every
entry again and deletes every key that may still be on disk, the deletes the disk lost included: the
sealed store's cache keeps a rolled-back group, so it remembers the entries such a group deleted
(`LocalStore::lost_deletes`) until a later group that reached the disk wrote them again. Another
process's commit says nothing about the MLS state, since the notification extension commits on every
run, so every save also bumps a generation record in the `mls_storage` table: the same full save
follows only if that moved. All of this is read inside the save's group, under the database's write
lock, so no commit can slip in between the look and the save. So a second writer, should there be
one, makes the whole state of whoever saves last win, as with the one record, instead of mixing two
epochs of a group per entry; entries only it created go too. A client loaded again on a store that
already lost writes (the mobile engine reopens it after a panic, on the same store) starts with
such a full save. The browser store never loses an accepted write while the page runs and has one
owner (§9.4). A deleted group leaves no entry, the previous epoch's leaf keys included, which
openmls 0.9 leaves behind after a commit that removed the device.

The mobile apps' client opens the storage on demand (issue #1758): a start reads the marker and the
generation, and openmls reads an entry from the store when it first asks for it (the patch's
`ValueSource`), so a group's state is read when the group is first used, in one snapshot of the
store; Android read all 83 groups' state before anything else ran, 4.7 s. A key the provider
deleted, or looked for and didn't find, is never read from the store again, and its delete is a
change the next save writes whether or not the entry was ever read. What it never read is what the
store holds, so a save writes what changed as before. A full save first fills in every entry it
never read (from the store, inside the save's group) and then writes them all: the result is the
state this process knows, as before, the newest copy of each entry it never touched included. What
lists entries of the map directly (the key packages for their upkeep) fills those in first. A store
that still holds the record of a version before 1.0.9 is loaded whole, for the move. A read that
fails fails the openmls operation that needed it, like any other error of the storage.

Versions before 1.0.9 kept the whole storage as one record (`provider`). Opening the store moves it
to entries in one group of writes that puts a marker in the old record's place last: until that
group is on disk the old record is what a start reads. The marker is a length prefix far beyond the
record, so every earlier version (1.0.0 to 1.0.8 read the record the same way) reports the store as
damaged instead of reading no MLS state, which would lose every group and later save a near-empty
record. A store without the marker (set up by this version) gets it when it opens. An old record
next to entries can only come from an older version that wrote after the move: the entries are the
device's groups and stay, the record is set aside (`set_aside/provider-<n>`, never read) and logged.
It holds old MLS secrets, so it is wiped a month after the first start that saw it
(`ClientSettings::mls_set_aside_grace`); a wrong clock only makes that sooner or later.

**Layout versions.** The SQLite stores keep their layout version in `PRAGMA user_version`. Each store
has a list of numbered steps (forward-only, never edited once released); opening runs the missing
ones, each in its own transaction together with setting its version, so a crash or a failed step
leaves the database at the last step that completed. Upkeep that can't run in a transaction (the
one-time wipe of free pages, version 2, issue #391) runs after the earlier steps committed and
counts as done only once it succeeded; a failure (a full disk) is tried again on the next start.
Released 1.0 databases carry version 0 and the layout of version 1. A newer layout is refused
without touching it. Version 3 changes no table but marks the MLS state stored per entry, so
1.0.3 to 1.0.8 refuse the database ("a newer version") before they would read it; 1.0.0 to 1.0.2
check no version and fail on the record's marker instead. The marker never waits for upkeep: a wipe
that failed before it is noted as due (`upkeep_due`), the version moves on, and the wipe runs again
on every open until it succeeds.
IndexedDB versions its object stores itself and refuses a newer database (`VersionError`); version 2
is the same marker. Only a page that owns the store (it holds the Web Lock, §9.4) opens it at its
version and so upgrades it; an older page that still holds the database closes it on
`versionchange` and asks for a reload. The service worker opens it at whatever version it has and
never upgrades it, so a push can't close the store under an older page that goes on running.
Databases
written by every release are kept as fixtures (`crates/teamcraft-core/tests/fixtures/store/`) and
opened by every later version in CI. Records inside the store stay JSON with defaults for new
fields and an `Unknown` catch-all, so newer records are read or skipped, not misread.

**Unreadable data.** A store that is damaged (SQLite's corruption codes; a sealed store whose records
only partly open), whose key no longer opens it (the keystore lost or replaced the key), or whose
layout is newer is not a generic failure: the app says what happened and offers to set the device
up again (recovery passphrase or linking, §5, §6), after a confirmation. The desktop sets the old
file and its journal or log aside (`<user>.db.unreadable-<time>`, never deleted), the mobile apps likewise with their
database and its log (`<account>.teamcraft.db.unreadable-<time>`, issue #414); the browser deletes
the database, because its key wrapping lives in the same database (if another tab doesn't let go
of it within seconds, the reset fails with that reason). Data from a newer version is never reset
in the browser: a newer bundle reads it, so the page offers to reload; an old cached page must not
wipe it. A keystore that is just unavailable (locked, no keyring service) stays a "try again"
failure, since the data is intact.

**Concurrent edits.** Two devices editing the same message converge: the edit with the highest
server ID wins on every device, whatever order the edits arrive in (history loads newest first). An
own edit shows at once and competes with the others once the server numbered it.

### 9.6 Persistent media cache (implemented)

Avatars, space and channel pictures and the inline renditions of image attachments (§4.5) stay on the
device across restarts (issue #749, `teamcraft-core` `media_cache`), so they show at once after a
start and remain visible while the server or its object storage is unavailable.

- **Sealed like the local store, with keys of its own.** HKDF-SHA256 derives a media cache root key
  from the local database key (info `TeamCraft-v1 media cache root key`), and from that root
  `teamcraft-crypto::local_store` derives the lookup and record keys
  (`LocalStoreKeys::derive_media_cache`), so the database key itself is never the HKDF input of
  both the store and the cache. Each entry is sealed (XChaCha20-Poly1305) under the lookup ID of its
  name in the namespace `media_cache`, with that ID as associated data. The name inside
  (`avatar/{user}`, `space_image/{space}`, `channel_image/{channel}`,
  `rendition/{conversation}/{message}/{attachment}/{ciphertext SHA-256}`) is checked again on
  opening, so an entry can't be moved to another picture unnoticed. Neither the pictures nor whose
  they are can be read from the cache: files and records are named by the pseudorandom ID.
  Renditions are end-to-end encrypted content; avatars and space or channel pictures are directory
  data the server holds in plain text (§4.4), but follow the same rule.
- **Grouped by conversation, under pseudorandom names (#1161).** Each entry is stored in a group:
  the lookup ID of `conversation/{conversation}` in the namespace `media_cache_group` for a channel
  picture or a rendition, of one shared name for avatars and space pictures. The desktop keeps a
  folder per group (`{group}/{entry}`), the browser prefixes the record keys with it. The group names
  no conversation; what it shows someone with the files but without the database key is which
  entries belong to the same conversation, how many and how big they are. Entries stored before
  groups are deleted when the cache opens.
- **Renditions are bound to their message.** A cached rendition is only found for the message that
  shows it and the ciphertext hash that message names. A cached picture comes back without
  `fetch_decrypted`'s hash and key check, so a message of someone else that references the same
  attachment ID gets another key, misses, and downloads: the core then checks the file against the
  hash and key of that message.
- **Renditions go with their message.** When a message with pictures is deleted (by its sender or
  locally), the store notes its image attachments (`TrackedStore::take_removed_renditions`,
  bounded) and the host drops their renditions from the cache.
- **A purged conversation leaves no pictures (#1161).** When a conversation's history goes (purge,
  §4.6) or it is no longer listed for the user, the store writes a record `media_purge/{conversation}`
  in the same group of writes (`TrackedStore::take_media_purges`). The host drops the
  conversation's whole group – its channel picture and the renditions of all its messages, sent or
  not, however many – and only then deletes the record, so a purge cut short by a crash or a cache
  that isn't open yet is finished by a later change or the next start. Nothing reads the
  conversation's messages for it. The desktop deletes the folder on a blocking thread. Each record
  is handed out once until the host reports it; one that failed is handed out again after a pause
  that doubles with each failure. For ten minutes after a purge the group takes no new entries, so
  a picture whose download ends after the purge isn't cached again.
- **Desktop:** one sealed file per entry under the app's data directory, a folder per server and
  user beside the encrypted database, with keys derived from the SQLCipher key from the OS keystore.
  The shell opens it together with the store; the webview reads and fills it through the shell,
  which clamps the limits the page passes and refuses pictures larger than an entry. A file larger
  than any entry is deleted without being read.
- **Web:** an IndexedDB database per account (`teamcraft-media-{user}`), apart from the store, with a
  database key of its own wrapped by a non-extractable Web Crypto key exactly like the store's (§9.1).
  Deleting it can't touch the store, and two tabs racing to create its key only lose cached entries.
- **Versions.** An entry holds the version it was made from: a space or channel picture's `version`,
  an avatar's `avatar_version` (absent from older servers: the cached avatar is shown and refreshed
  once per session), or what a rendition was made with. The app shows a cached older version while
  it downloads the one the server names, and keeps showing it when that download fails.
- **Bounded in size and age.** The least recently used entries go once the cache is larger than its
  limit, a setting on the device (200 MB by default, at most 1 GB); one picture is at most 8 MiB. An
  entry is kept at most as long as the age setting says after it was written (30 days by default,
  at most a year), however often it is shown, and entries nobody used for that long are swept with
  the next write.
- **Sign-out deletes it.** Desktop: the caches of every server and user; one that can't be deleted
  now is deleted at the next start (a marker remembers it). Web: the session account's database by
  name, and every `teamcraft-media-*` database the browser lists (`indexedDB.databases()`), also at
  a start while signed out.
- An entry that doesn't open (tampered with, another key) is deleted and counts as missing.
- **Notification pictures (#543).** System notifications show the sender's avatar or the channel's
  or space's picture from this cache, never a rendition. The OS shows them in other processes, so
  they leave the seal there: Linux gets the pixels over D-Bus (`image-data`, no file); Windows and
  macOS get a small PNG (128 px) in the app's cache directory (mode 0600 where the system has modes),
  one per picture on Windows (the toast reads it again from the Action Center) and a copy per
  notification on macOS (the notification center moves it into its own store). These files are
  deleted at sign-out, at start and, on Windows, when the picture is no longer among the last 32
  shown. The browser's service worker reads the cache like the page, with the account's wrapped key,
  and hands the picture to the browser as a `data:` URL. Pictures go only with names: a
  notification the workspace policy or the device setting keeps to "New message" has none
  (notifications.md, "Desktop notifications").
- The mobile apps don't use it: Android keeps avatars and space pictures in its own file caches
  (by user and space, nothing of a conversation) and inline pictures only in memory. Its one file of
  a conversation, an unfinished picture selection with its camera shots (named by keyed group and sealed,
  §9.2), goes with the
  conversation: the core hands the app the same records (`dropped_conversations`), and the app
  reports each back once the files are gone.

### 9.7 Desktop: one keychain item, read once per start (issues #1150, #1223, #1155, implemented)

Every keychain access can raise a password dialog on macOS, and an ad hoc signed build has no
identity the keychain could remember across updates: after an update the app is a stranger to the
entries the build before it made, and macOS asks once per entry it touches. So the desktop app keeps
**one item** in the keychain, reads it **once per start** and doesn't touch the keychain while it
runs. Linux (also in the Flatpak) and Windows use the same code.

- **The files.** `secrets.sealed` in the app's data directory holds refresh tokens, local sessions,
  DPoP keys, the cached account (§9.8) and the database and backup keys, for all servers and
  accounts of this computer. `keys.sealed` next to it holds the database and backup keys again and
  nothing else. Both are sealed with XChaCha20-Poly1305 (`teamcraft_crypto::secret_file`):
  `version (1) || nonce (24) || ciphertext || tag (16)`, a fresh random nonce per write, the version
  bound in as associated data.
- **The key** is random, 256 bits, used for nothing else, and lives in the OS keychain: service
  `de.zeitgleich.teamcraft`, account `secrets-file-key`. It is the app's only keychain item. It is
  read once per run when a secret is first asked for and held in memory (zeroized on drop), like the
  decrypted contents.
- **Tokens and sessions live only in `secrets.sealed`.** A token refresh writes the file and doesn't
  touch the keychain. Sign-out and leaving a server delete them from it; as with the keychain entry
  before, the database and its keys stay, so signing in again finds the local data. They also give
  the files a new key (below) and delete set-aside files and the old token entries, which an older
  version of the app, run after the move, may have written again and which a normal start doesn't
  look at. Deleting an entry that isn't there raises no dialog.
- **New key at sign-out (#1155).** Sign-out and leaving a server seal both files under a new random
  key and write it over `secrets-file-key`: same item, same 32-byte value, so a normal start still
  reads one item once and versions from 1.0.18 still open the files. A copy of either file from
  before the sign-out no longer opens and is set aside like a damaged file, so it brings no token
  back. It is local, so it works the same offline, when the provider never heard of the sign-out.
  The steps never leave the keychain with a key that opens neither file: both files are first
  written, sealed under the new key, to `secrets.sealed.next` and `keys.sealed.next`; then the
  keychain takes the key; then the staged files are renamed over the current ones. A start that
  finds a staged file keeps whichever of the two opens under the keychain's key and deletes the
  other: a crash before the keychain write keeps the old key and files, after it the staged files
  take over. Either way the tokens were already cleared from the file before. A staged file never
  wins over a current file that opens, so one left over or put back can't undo a later sign-in. A
  keychain that refuses the write keeps the old key, the staged files are deleted and the sign-out
  reports the failure; one that reports a failure but stored the key anyway is caught by reading
  the item back once, on that path only. When that read fails too (a Secret Service that hangs),
  the keychain may have either key: the staged files stay, and until the next sign-out or start
  settles it every write seals the file under the old key and its staged copy under the new one,
  so nothing written meanwhile is lost whichever key the keychain has. The key changes before the
  old token entries are deleted, so a keychain that refuses deletes doesn't keep it from changing,
  and before the provider is told of the sign-out, so quitting while that hangs offline doesn't
  skip it.
- **Database and backup keys live in both files.** `secrets.sealed` is rewritten at every token
  refresh; `keys.sealed` only when a key is new or changed, so it is rarely in the middle of a
  write. A new database key is handed out only once both files have it on disk: a database whose
  key is only in memory couldn't be opened after a restart. A start takes the keys `secrets.sealed`
  lost (a damaged file, set aside) from `keys.sealed`, and writes `keys.sealed` again when it is
  damaged or behind. Where both have a usable key, `secrets.sealed` wins: it is written last. So a
  damaged secrets file costs a sign-in, never the database, as the keys' own keychain entries
  ensured until 1.0.21.
- **Writes** go to a temporary file (owner only, `0600` on Unix; the per-user data directory on
  Windows), which is synced and renamed over the file, so a crash leaves the old file or the new one.
  A write that fails stays due: the caller hears of it and the next call writes again, so nothing
  reports success while the disk has the old state. The buffers that hold the plaintext are wiped.
- **One process.** A lock next to the file keeps a second process (the old app during an update, a
  second build) from overwriting rotated tokens with its stale copy. It is a backstop behind the
  app's single instance; a file system that can't lock doesn't stop the app.
- **Damaged file.** One that doesn't open or is over 4 MiB is renamed to `secrets.sealed.damaged`
  (`keys.sealed.damaged`), replacing an earlier one, and never read again; sign-out deletes them. A
  new key for the files is made only when the keychain says twice, two seconds apart, that the
  entry doesn't exist: a service still starting may say so for a moment. Both files are then set
  aside, and with them the tokens and the keys (see "One item to lose" below). A database key that
  neither file has is read from an old keychain entry, if one is still there, and made new
  otherwise; a new key doesn't open an existing database, which the app then reports as unreadable
  and sets aside only when the user confirms (§9.5).
- **Locked, denied or no keychain.** Nothing is wiped and no key is made: the caller gets an error
  (sign-in shows it, the core stays in its "try again" failure, §9.5). The failure stands for 60
  seconds, because the UI asks for the core's status again and again and each attempt would raise
  another dialog. The user pressing "try again", signing in or signing out ends it at once. Nothing
  is kept without a keychain, as before.
- **Migration of tokens (1.0.18).** The old entries (`oidc-refresh-token@<key>`,
  `local-session@<server>`) can't be listed, so each moves the first time it is asked for: the file
  takes the token, the entry is deleted, the file records that it went. A crash in between finds the
  token in the file, whose copy wins, and finishes the deletion. The file remembers moved entries,
  so nothing looks again.
- **Migration of keys (#1223).** Versions 1.0.18 to 1.0.21 kept the database and backup keys in the
  file and in their own entries (services `de.zeitgleich.teamcraft.db` and
  `de.zeitgleich.teamcraft.backup-key`, account `<server URL>|<user ID>`); earlier versions only in
  the entries. When an account's database key is first asked for, a key the files lack is read from
  its entry; once both files have the account's keys on disk, the entries are deleted and the file
  records that they went. A crash in between deletes again. A backup key entry goes only once the
  files hold a backup key for the account, so an entry that is the only copy waits for the setup
  screen to read it. A delete that fails is tried at the next start, never twice in one run and
  never while another failure stands, and after three starts the entry is left in place: it holds a
  key the files have, as before, and still brings it back should both files lose it.
- **Going back.** Versions from 1.0.18 find the keys in `secrets.sealed` under the same names and
  ignore `keys.sealed`, so going back keeps the database, unless `secrets.sealed` was damaged in the
  meantime. Versions before 1.0.18 read only the keychain: they find no database key and make a new
  one, which doesn't open the database (§9.5). Older versions don't know the staged files of a
  key change: going back right after a crash in the middle of a sign-out's key change, before a
  start of this version finished it, makes them set the files aside.

What a start costs in dialogs on macOS after an update with a new ad hoc signature (from the
counting fake keychain; an access to an entry that doesn't exist raises none; whether a delete
raises one depends on the entry's access list and wasn't checked on a Mac):

| Start                                        | Dialogs, at most                                                             |
|----------------------------------------------|------------------------------------------------------------------------------|
| A normal start                               | 1, for `secrets-file-key` (none after "Always Allow", until the next update) |
| The first start after 1.0.18 to 1.0.21, once | 1, and a delete of the database and the backup key entry per account         |
| The first start after an older version, once | each old token and key entry read once and deleted once                      |
| A damaged `secrets.sealed`                   | 1                                                                            |
| Signing out or leaving a server              | 1 per server signed out of or left, for the files' new key                   |

What it costs, and what it gains:

- **One approval reaches everything.** On macOS, one approved dialog for `secrets-file-key` now
  reaches every token, database key and backup key of all accounts and servers on this computer,
  where each approval gave one item before. The prompts were the only per-item boundary against the
  same user's software, and that is the trade this design makes.
- **Longer in memory.** All accounts' secrets and the file's key stay in the process's memory for the
  whole run, not just while one is in use. They are wiped on drop and at replacement, but a process
  of the user that can read this process's memory gets them all at any time.
- **One item to lose (#1223).** The database and backup keys used to have their own entries next
  to the file's copies. Now they are sealed under the files' key, so a keychain that loses that one
  item (deleted by hand, a login keychain made new after a forgotten password) takes them along,
  where it used to cost a sign-in. The database is then set aside once the user confirms, and the
  account is set up again with the recovery kit or another device (§6.5.5). A keychain that loses
  every item cost the database before as well. The two-second recheck keeps a keychain service that
  is still starting from causing this.
- **Rollback and forced sign-in (#1155).** A process running as the user can't read the files
  without the key, but it can write them. A copy from before the last sign-out no longer opens (new
  key at sign-out, above), so a signed-out session's token doesn't come back, even after a sign-out
  while offline. Between two sign-outs the key stays, so an older copy from the same signed-in
  period still opens and brings back an older token of that session; the provider refuses a rotated
  one, and a counter in the keychain per refresh is what this design removes. Putting back a copy
  from before a sign-out, or corrupting or deleting the files, forces a sign-in; putting back or
  deleting both files also takes the database's key, which is no more than deleting the database
  itself, as it can anyway. An older copy of `keys.sealed` brings nothing back: keys are never
  removed from it, an older backup key no longer opens the key bag (§6.5.6), and `secrets.sealed`
  wins where both have a key.
- **Better for the keychain's other readers.** On Linux any application with access to the Secret
  Service can read all its items, including other Flatpak apps with
  `--talk-name=org.freedesktop.secrets`. Tokens and the database and backup keys were readable there
  directly. Now the keychain alone gives the files' key and nothing else: the files are in the app's
  private data directory, which another Flatpak's sandbox can't reach. On Windows, Credential
  Manager entries that roam with a domain profile no longer carry the keys.


### 9.8 Starting from the cached account (issue #778, implemented)

The web and desktop apps open the local data before the network has answered: the core starts for the
account the server confirmed last on this device, and the token refresh and `GET /me` run beside it.

**What it is.** `GetMeResponse` (user ID, name, role), written when the core is ready for an account the
server confirmed. It is sealed next to the session and bound to it, so one account's record can't open
for another account's tokens, even if forgetting it failed:

- **Web:** in the IndexedDB vault of the tokens, with their issuer, client and subject (`sub`). It counts
  only next to saved tokens of the same three. Reading it changes nothing: a stale record says nothing
  against the tokens. A sign-in forgets it before the new tokens are saved. The server isn't trusted
  about the provider: when it names another issuer or client than the saved one, the tokens stay away
  from it, and the start goes through that provider like a new sign-in.
- **Web, local account:** in the tab's session storage, inside its session.
- **Desktop:** in the sealed file of §9.7, per server, with the subject it was confirmed for. Next to the
  refresh token the file holds whose it is. A sign-in clears that before it saves the new token, and a
  failure stops the sign-in, so the record of the previous person can't match. A local session counts by
  a fingerprint of its token. A confirmation is kept only for the user `GET /me` named last for this
  session, so one that arrives after a new sign-in is dropped. Tokens that name nobody (opaque, without
  an ID token) get no cached start.

**What it grants: nothing.** It picks which local data opens, on a device where that data and its key
are there anyway (the store's key handling is unchanged). Nothing is decrypted that couldn't be before.
The role only shapes the UI until the answer is in. Until the session is checked, the local data is
readable offline with a session the server may have ended already, which is what the feature is; it
can't be told from being offline.

**Nothing goes out until the server confirmed the account.** Local reads open at once, but the session's
user may not be the cached one (the server was reset), and what the cached user queued must not go out
under that user's token. So `GET /me` is the only request with the session's token, and the core has no
token: it opens the store, reads, queues, and connects after the answer. The token is held back in one
place per shell (`auth/account_gate.rs` for the UI and the page's core, `AuthService` for the desktop
core). Other requests of the UI wait for the answer for up to 10 s after the start, then fail as without
a network; when the answer doesn't confirm the account, what waited fails too and never goes out under
the other user's token. A request that hangs doesn't hold this up: the check asks again after 10 s (up to
60 s), and at once when the network returns. A device with no network loses nothing: the queue is persisted. To the core this is a network
problem, as during a refresh after a suspend: it shows offline and never reads as signed out.

**What the answers mean**, in `session.rs` (`restore_verdict`, `account_verdict`):

| Answer                                                                                                                                         | What happens                                                                                                                                                                                                                                                                                                                                                                                   |
|------------------------------------------------------------------------------------------------------------------------------------------------|------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| No answer, a 5xx or 429, a page of a proxy or captive portal, also with status 401 or 403                                                      | Nothing, and nothing is deleted. The check tries again (2 s to 30 s, jitter; at once when the network or page returns). The user sees the connection line after 1.5 s.                                                                                                                                                                                                                         |
| The provider answers a refresh with anything but `invalid_grant` (`temporarily_unavailable`, `server_error`)                                   | The same: it says nothing about the session (issue #667).                                                                                                                                                                                                                                                                                                                                      |
| The refresh token is refused (`invalid_grant`)                                                                                                 | Signed out as if the session had ended while the app ran: core stopped, pictures and tokens removed, the sign-in screen says why. On the web, one silent round trip through the provider first, as before, after saving what was just typed. A refusal in its redirect also removes the pictures. The same when the token runs out while waiting for the server's answer and its refresh is refused.                                                                                              |
| `401` with the server's error body, and a new token could help                                                                                 | One new token, one more try; then as the next line.                                                                                                                                                                                                                                                                                                                                            |
| `401`/`403` with the server's error body (`session_ended`, `session_timed_out`, `account_deleted`, `account_deactivated`, `no_teamcraft_role`) | Core stopped, the account's pictures and the cached account removed, the sign-in screen says why in plain words and offers to sign in or out. Tokens: on the web a `401` of the server deletes the saved ones (so no reload brings them back) and a `403` keeps them; on the desktop they stay, as they did at such a start before, and the next start asks the provider and the server again. |
| `200` with the same user                                                                                                                       | Kept for the next start, and the core gets its token and connects. A changed name or role rebuilds the shell, once.                                                                                                                                                                                                                                                                            |
| `200` with another user (server reset, provider maps people differently)                                                                       | The shell goes first, then the core stops, the pictures and the cached account go, and the start continues as a sign-in of that user. Nothing of the cached user's queue has gone out, and never is one account's data shown under another name.                                                                                                                                               |

**The local data can't carry the start** (not set up here any more, unreadable): the check stops, the
cached account is forgotten, and the start goes the long way, as without one.

## 10. Search

Users expect search to be fast and complete on every device right after login – a common weak point
of self-hosted chats. For comparison, Element X (Matrix) only searches a local index that contains messages
received after search was enabled; older history isn't found, and encrypted search on the web is a
prototype.

TeamCraft can do better because the full history is already on the server as ciphertext and every
member has the content keys (§4.1).

### 10.1 Encrypted shared index segments (decided)

- Search uses `tantivy` on the client: ranking, snippets, stemming (de/en), fuzzy matching, filters.
- Index data is built in **segments per conversation and time range** (e.g. one segment per
  conversation per month). Tantivy segments are immutable, which makes them easy to share and sync.
- Any member client that has the messages (usually a desktop) builds the segment, encrypts it with the
  conversation's **index key** (distributed via MLS like content keys) and uploads it to S3.
- Other members' devices – including a fresh phone – download and decrypt the segments of their
  conversations and search them locally. Full history is searchable minutes after login, without
  re-indexing on every device.
- Current month: each client indexes new messages itself; when the month closes, one client publishes
  the segment (first one wins, others reuse it).
- Edits/deletes: tombstones in a small per-conversation delete list; segments are rebuilt when they
  accumulate too many changes.
- Hits are always verified by fetching and decrypting the actual messages, so a manipulated segment
  can't show fake content – at most a wrong hit that disappears.
- Permissions come for free: you can only decrypt segments of conversations you hold keys for. History
  policy applies (a guest with `from_join` gets keys and segments only from their join onward).
- Mobile: segments are prefetched on Wi-Fi/charging, with an optional size cap (oldest conversations
  fetched on demand when a search needs them).

What the server sees: segment sizes and upload times per conversation, and which segments a device
downloads. Not words, not queries, not which messages match.

Implemented (`teamcraft-core::search`, first version):

- Instead of a separate index key per conversation, every segment gets a fresh random key and is
  encrypted and uploaded exactly like an attachment (§4.5). The key, hash and month travel in an
  encrypted, hidden `index_segment` message of the conversation. Access then follows the history
  policy automatically: whoever can read the announcement can read the segment, and a `from_join`
  member never sees announcements from before they joined.
- A segment is a tantivy index (English and German stemming, ASCII folding) exported as a bundle of
  its files. The client publishes closed months it has messages for; when two clients publish the
  same month, readers use the earliest announcement.
- The local index (`teamcraft-core::search_index`, issue #154) is a tantivy index of the messages
  this device decrypted, kept in the local store itself: its files are records of the
  `search_index` table, cut into chunks of 512 KiB, so they are encrypted exactly like the store
  (SQLCipher on the desktop, sealed records on the phones, §9) and never written anywhere else.
  It holds the stemmed words (no positions, no stored text) and what a search filters on
  (conversation, sender, time, file/link/thread); hits are shown from the decrypted messages, as
  before. Nothing of it leaves the device.
- Updates: every write of a text or file message, or of one that turns `Deleted` or is removed,
  is noted in its conversation's record of the `search_queue` table, in the same group of writes
  as the message (`teamcraft-core::search_queue`, #2611): one watermark per conversation (every
  message from that place in the display order on waits), plus the few messages behind it that
  changed (edits, removals, older history; at most 128, past that the watermark moves back), or
  the whole conversation when its messages all go. A new message past the watermark changes
  nothing, so the record is written by the first message after a step, not by every message. The
  upkeep's tick (at most every 10 minutes in the foreground, at once when the app goes to the
  background or a search starts, every tick while a backlog waits; #2608) takes what was noted
  into the indexer's own record for the conversation (one small group that deletes the noted
  record, so a write after it notes anew), indexes a bounded batch (5,000 messages past the
  watermarks, and the ones named behind them) with what the store holds *now*, and saves: a
  step's usual save (new files up to 1 MiB) is one group of writes that also names them in the
  manifest and moves the watermarks on; bigger saves write the new files in small groups first,
  then name them, then move the records on. Segments merge once 12 small ones wait. On the
  phones the steps run on a thread of their own over a read connection of their own (#2534), so
  the sync loop never waits for them. Indexing a message again replaces its document, and a step
  that didn't save leaves its record as it took it: a crash at any point loses nothing. The queue
  of an app before #2611 (a record per message) is moved into these records by the first step,
  once.
- A search reads the saved index for everything except what waits in the queue and indexes what
  waits in memory, so it finds what an index of the whole store would find, whether or not the
  indexer caught up. Of the local matches the 2,000 newest are candidates (before: the 2,000 best
  scored).
- A store from before the index (or one whose index is damaged or of another format) starts over:
  the indexer queues every conversation, and searches read those from the store until they are
  indexed.
- The browser has no tantivy (it doesn't target wasm32) and writes no queue. Its store's catalog
  keeps a word index (§9.1, issue #1833): a search reads each conversation's filters of word
  prefixes and only the messages they let through, then matches the terms as substrings. A term is
  found where it starts a word, not in the middle of one; a conversation without a complete index
  is read whole.
- Finding segments: when a device stores a segment announcement (received, or its own on
  publishing), it also records the announced segment under `conversation/month` in the encrypted
  store's `segment_announcements` table, in the same group of writes as the message; of two
  announcements for one month the earlier one wins. A prefetch reads only that table, so its work
  grows with the number of segments, not of messages (#1636). A store written before the table
  existed is backfilled once by looking through the messages, one conversation at a time with a
  marker each, so a stopped backfill resumes. The server learns nothing new: the record never
  leaves the device. A server segment listing was not needed (the key is inside the announcement
  anyway).
- Prefetch: the mobile core has a setting (`teamcraft_core::prefetch::SegmentPrefetch`: off, unmetered
  networks only (default), any network) in the sealed store, and `Client::fetch_index_segments` does the
  download. The platform decides when it can run: iOS schedules a `BGProcessingTask` (external power and
  network), the app asks the core with the network's metered flag (`TeamCraft.prefetch_segments`); Android
  runs a daily WorkManager job (unmetered, charging) with a size cap. The prefetch runs beside the sync
  (#1634, `SegmentPlan`): it never takes the client, reads the announced segments on a read
  connection of its own, holds no lock while downloading, and writes each segment on its own.

### 10.2 Optional: vault node for compliance and file contents

A **vault node** (`teamcraft-vault`, §11.1) on company hardware (e.g. a NAS or on-prem server) is only needed for the
compliance archive (§11) and, optionally, for extracting text from PDFs/Office files into index
segments. It's not required for normal search.

### 10.3 Rejected: blind index on the server

Keyed search tokens (`HMAC(search_key, term)`) would let the VPS match queries, but it would learn which
messages share words and which match a search; frequency analysis can then reveal common words. With
§10.1 available, this isn't worth the leakage.

## 11. Compliance archive (issue #2134, design for review)

Some organisations must be able to hand conversations to an auditor or a court. The server has no
plaintext and admins hold no keys (admin.md), so the only way to export other people's messages is
a **member that keeps them**: the vault node. This section is the protocol; data-export.md §4.1 is
the product view, §4.2 there is legal hold, which works without the vault.

Three properties hold throughout:

- **Nobody is archived silently.** Archiving is switched on only by the owner-signed policy, which
  every member's app verifies and shows; the server can't switch it on, hide it or fake it.
- **The server can't substitute the archive.** The policy pins the archive account *and its
  identity key*; member apps add only devices certified by that key.
- **No single person exports.** An export needs signatures of at least two admins of the verified
  roster over the same request, verified by the vault itself, not by the server.

### 11.1 The vault node

`teamcraft-vault` is a headless TeamCraft client (the shared `teamcraft-core`, no UI) of a dedicated
**archive account**, running on the organisation's own hardware with its own encrypted store (§9).
It is a member device in every sense: it has an identity key and device certificates like any user
(§3), publishes key packages, joins covered conversations through MLS commits and receives content
keys like any member (§4.3). It holds no other power: it is not an admin, signs no policy and can't
approve an export.

- **Keys under the organisation's control.** The archive account's identity key is created on the
  vault machine and never leaves it except in the vault's own backup (§6.3 org recovery, when the
  organisation enables it). Whoever runs that machine can read the archive; that is the point, and
  why it is not the VPS. Admins, owners and the server operator hold no archive key.
- **Credential.** The vault uses the ordinary certificate-based MLS credential (§3). The reserved
  type `system:archive` stays unused: a credential type is asserted by whoever certifies the
  device, while the pin in the signed policy (§11.2) is the owners' statement, which is what member
  apps need to trust. Other members see the archive as a member of the conversation, by name.
- **Setup.** An owner creates the archive account at the identity provider (a system account, no
  person), signs the vault in, compares the fingerprint the vault shows with the one in the console
  (like a safety number), and signs the policy naming it. Only then does any member app add it.

### 11.2 Archive mode in the signed policy

The `compliance_archive` group of the workspace policy (admin.md §2.3), signed by an owner:

| Field                         | Meaning                                                                                        |
|-------------------------------|------------------------------------------------------------------------------------------------|
| `mode`                        | `off` (default) or `on`                                                                        |
| `archive`                     | `user_id` and `identity_fingerprint` (SHA-256 identity fingerprint, §3) of the archive account |
| `covers`                      | `scope`: `all` (every channel, DM, group and meeting chat) or `spaces` with the space IDs      |
| `exports`                     | `approvals_required` (2 to 10, default 2) and `notify_people` (default on)                     |
| `archive_retention_days`      | how long the vault keeps its copy; unlimited when absent                                       |
| `legal_holds`, `person_holds` | legal hold, data-export.md §4.2                                                                |

- `archive` may be named while `mode` is `off`, so it can be pinned and checked before the switch.
  `on` without `archive` is refused by the owners' apps and the server.
- Under `spaces`, only channels of those spaces are covered; direct messages and groups only under
  `all`.
- **Reading newer values.** A member app that doesn't know a `mode` or `scope` (a newer owner app)
  reads it as the widest one: archived, everything covered. The banner then shows where it might not
  have to; it never hides archiving. The vault reads an unknown mode as *off* and exports nothing:
  each side fails toward telling and against exporting.
- **What the server learns.** The policy is readable by every signed-in user: that archiving is on,
  which account archives and what it covers. The server checks the fields (sizes, ranges, the
  fingerprint length) so no owner publishes a policy apps would refuse; it makes no trust decision.

### 11.3 What members see and do

From the verified policy only (`teamcraft_core::compliance_archive::archive_of_conversation`), in a
covered conversation every member app:

- shows a banner "Messages in this conversation are archived by your organization", like the legal
  hold banner (data-export.md §4.2), on every platform;
- shows a line in the conversation when archiving starts or stops covering it (the policy version
  that changed it), so a switch is never silent;
- adds the archive account's devices whose identity key matches the pinned fingerprint
  (`is_pinned_archive_identity`) through the conversation's normal signed membership change
  (§4.6.2), authorized by the owners' policy signature, and shares history with them (§4.3, as for a
  new device of a member with `HistoryPolicy::Full`);
- refuses to send while no pinned archive device is in the group, after a short grace for the add
  to land (the composer says "Waiting for the archive"), so the archive is complete; drafts and the
  outbox keep the message until it can go;
- tells a guest before joining a covered conversation (meeting lobby, guest invitation), so nobody
  outside the organisation is archived without knowing.

A device of the archive account that the fingerprint doesn't match is refused like any unknown
device and reported (§3.2). Removing a member device that matches is refused while the policy
covers the conversation, except by the owners' policy turning archiving off.

### 11.4 Export requests

An admin asks for an export in the console. The request (`ComplianceExportRequest`, JSON) names:

| Field                     | Meaning                                                                         |
|---------------------------|---------------------------------------------------------------------------------|
| `request_id`              | 16 random bytes from the requester's app; the vault carries out each ID once    |
| `requested_by`            | the requesting admin                                                            |
| `requested_at`            | the requester's clock; the vault refuses requests older than its maximum age    |
| `policy_version`          | the policy the requester saw (shown to approvers; the vault applies its own)    |
| `conversations`, `people` | what to export: conversations, and people in every covered conversation (≤ 500) |
| `from`, `until`           | the period; open ends mean from the start, up to the request                    |
| `reference`               | the case reference, 1 to 64 characters, as for a legal hold                     |
| `recipient_key`           | X25519 public key (HPKE, RFC 9180) the archive is encrypted to                  |

**Signing.** The requester's device signs the request bytes, then each approving admin's device
signs *the same bytes* after their app has shown what they say, with the workspace log signature
(`teamcraft_crypto::workspace`, `WorkspaceLog::ComplianceExport`, version = request format 1). The kind is its
own, so a policy entry, an emoji or any other signed document can never pass for an approval, and an
approval of other bytes (a wider scope, another period) doesn't count for this one. The server
stores the request and the signatures and relays them; it can withhold or delay one, never forge
one. Refusals are not signed: any admin may refuse in the console, which ends the request on the
server and in the audit log; that protects nothing against a hostile server, but the signatures do.

**What the vault checks** (`verify_export_request`), against the roster and policy *it* verified
(admin.md §2.3), before reading a single message:

1. the request parses and keeps the rules above;
2. `mode` is `on` and an archive is named (an unknown mode refuses);
3. `requested_at` is no older than the vault's maximum age (default 14 days) and no more than 5
   minutes ahead of its clock;
4. each signature verifies against the identity key the **current** roster lists for an owner or
   admin; others (members, former admins, unknown keys, the archive account itself, garbage) are
   left out, and each admin counts once;
5. the requester is among them, and they number at least `exports.approvals_required`, never fewer
   than two whatever a policy says;
6. the `request_id` was not carried out before (the vault keeps the IDs of the last maximum age).

An admin demoted between approving and the export no longer counts: the roster at the time of the
export decides.

**The archive.** The vault writes the archive in the format of data-export.md §1.1 (`scope`:
`compliance`, the request and its approvers in `manifest.json`), of the covered conversations it
holds, within the period, encrypted to `recipient_key` with HPKE, and uploads it as an encrypted
blob that the console offers to the requester. The server sees its size, never its content; the
recipient's private key never touches the server or the vault.

**Notifying people.** With `exports.notify_people` on, the server relays the completed request to
the apps of the people named and the members of the conversations named; their apps show which
reference exported what and when, verified from the signed request.

**Audit.** Turning archiving on or off (a policy entry), every request, approval, refusal and
completion are audit log entries (admin.md §4), metadata only: who, the subjects, the period, the
reference, the size.

### 11.5 Retention and legal hold on the vault

The vault applies the workspace retention (the policy's `retention`) to its copy, then
`archive_retention_days` on top; a legal hold (data-export.md §4.2) suspends both for what it holds,
as on the server. Its copy is what protects against a hostile server deleting ciphertext.

### 11.6 Threats

| Threat                                               | Answer                                                                                                     |
|------------------------------------------------------|------------------------------------------------------------------------------------------------------------|
| Server switches archiving on, or names its own vault | Only an owner signature switches it; the pin names account and key fingerprint                             |
| Server hides archiving from some members             | It must withhold the whole newer policy, like any policy update (members compare log heads, admin.md §2.3) |
| One admin exports alone                              | At least two admins' signatures over the same bytes, minimum enforced by the vault                         |
| Server replays an old approved request               | Request ID done once, maximum age, clock leeway                                                            |
| Server widens a request after approval               | Approvals are over the exact bytes; changed bytes have no approvals                                        |
| Approver's demotion ignored                          | The vault judges by its own current verified roster                                                        |
| Vault machine compromised                            | It can read the archive: the organisation's trust in its own hardware, by design                           |
| Server reads the export                              | Encrypted to the recipient's HPKE key; the server sees only the size                                       |

### 11.7 What is built

- The policy fields of §11.2 on the wire, checked by the server and the owners' apps; the server and
  the owners' apps still refuse `mode: on` until member apps do what §11.3 says (a banner with no
  archive behind it, or an archive members can't see, would both be wrong).
- `teamcraft_core::compliance_archive`: which archive covers a conversation, the pinned-identity
  check, signing an export request and the vault's verification (§11.4), with tests.

The rest is tracked in issue #2134: the vault binary, member apps adding the archive and refusing to
send without it, the banner and lines on every platform, the export request API, console and audit
entries, writing and encrypting the archive, and retention on the vault.

## 12. Link previews

- The **sender's client** generates the preview (title, description, image), so pages behind a login
  the sender has access to still get a useful preview. The preview travels encrypted inside the message.
- The **domain allow/block list** is part of the signed workspace policy. The server can't enforce it
  itself, because it can't see the URL inside the ciphertext (and making the domain visible would leak
  which sites people share). So clients enforce it on both sides:
  - the sender's client only generates previews for allowed domains,
  - receiving clients drop previews for disallowed domains before rendering.
- Same effect as server-side filtering, without leaking URLs.

**The policy (#2107).** `link_previews` in the signed policy has a mode and a domain list. The
admin console's security policy offers four choices: off (the default), all sites (`block_list`,
empty list), all except listed sites (`block_list`) and only listed sites (`allow_list`, at least one
entry). The rules live in one place, `teamcraft-proto::link_previews`, used by the console, the
server's check of a published policy and every client:

- An entry is a host name in its stored form: ASCII lower case, international names in punycode
  (the console turns `bücher.example` into `xn--bcher-kva.example`), no trailing dot, no `*.`, no
  scheme, user info, port or path; or an IPv4 address in dotted form. At most 500 entries. The
  server refuses a policy whose list isn't in this form, so all clients read the same list.
- An entry covers its host and every subdomain, on label boundaries: `example.com` covers
  `docs.example.com`, not `evil-example.com` or `example.com.evil.example`. Hosts are compared as
  the URL parser (WHATWG) gives them: lower-cased, IDN-mapped to punycode, trailing dots ignored,
  user info and port not part of the host. An IPv4 entry covers only that address, in any spelling
  (`http://3221225994/` is `192.0.2.10`, and so is `[::ffff:192.0.2.10]`); other IPv6 literals
  can't be listed and never match. There is no public-suffix list: an entry like `com` covers all
  of `.com`, which is the admin's choice.
- Only http(s) links get previews; an unknown mode from a newer console means none.
- **Only public hosts**, whatever the mode and the list: `localhost` and `*.localhost`, and
  loopback, unspecified, private, link-local, shared (100.64.0.0/10), multicast, broadcast and
  reserved addresses, IPv6 ones (`::1`, `fc00::/7`, `fe80::/10`) and IPv4 embedded in IPv6
  (mapped, compatible, NAT64, 6to4) included, never get a preview
  (`teamcraft-proto::is_public_address`). Otherwise a page could point its image or a redirect at
  the sender's intranet (`http://192.168.1.10/x.jpg`) and have the sender's device post what it
  finds there, encrypted, into the conversation.

**Implemented:** the first http(s) link of a message is previewed. The message waits in the outbox
while the sender's client reads the page (5 s timeout, at most 512 KiB of it, 3 redirects), takes
OpenGraph title, description, site name and image (falling back to `<title>` and `description`),
fetches the image (at most 2 MiB) and turns it into a small PNG. The client follows redirects
itself and checks **every hop** against the policy before contacting it, so a listed site can't send
the device on to an unlisted or non-public host; a redirect to a disallowed host, or from https down
to http, ends the preview. The image is fetched only from a host the policy allows too; an image on
an unlisted host (a CDN, say) is left out and the preview has none. Host names are resolved by the
fetcher itself and only to public addresses: a name that resolves only to private ones fails, and
the connection uses the addresses that were checked, so DNS rebinding between check and connect
doesn't reach the intranet. **Limit:** with a system proxy configured (honoured, as for all of the
app's HTTP), the proxy resolves the name, so a public-looking name that resolves to an address
inside the proxy's network can still be reached through it; address literals and `localhost` are
refused before any request. All of it goes into the encrypted message. The fetch comes from the sender's network,
so the linked site sees the sender's IP address, as it would on opening the link. Browsers can't
read cross-origin pages, so the web client sends links without previews.

**While typing (#2073).** The composer shows the preview of the draft's first link before the
message is sent, made the same way by the same device (`teamcraft-core::composer_preview`, which
uses the outbox's `make_link_preview`): after the pause in typing that also stores the draft, for
domains the verified policy allows, checked again after redirects and before it is shown and sent.
Nothing new reaches the server: the fetch goes from the sender's device to the linked site, as
before, only earlier, and where the draft's preview stands (loading, ready, failed, removed) is
kept in the local store of this device only, never in the synced draft. The message carries
exactly what the composer showed: the ready preview of the link it still contains, or none while
the page loads, after a failed fetch or once the user removed it; it never waits in the outbox for a
fetch. The fetch runs in the host beside its loop, so a slow site holds up neither sending nor
syncing; a new link (or none) cancels the fetch of the old one, and a failed fetch is tried again
after 30 s at the earliest. A message sent without a composer's preview
(`OutgoingLinkPreview::MadeOnSend`) is still held in the outbox for its preview, as described
above. The web client shows none.

**Links to messages of the same server** (permalinks `teamcraft:/c/{c}/m/{m}[/t/{t}]` and the app's
own `https://<server>/c/{c}/m/{m}` and `/c/{c}/t/{t}` URLs) get an embedded preview of the linked
message instead. The sender's client embeds nothing but the link. Each **receiving client resolves
it from its own decrypted store**, and only for conversations it is a member of: author, time,
source conversation, the text and the attachment names come from the copy that device already
holds. A viewer who is not a member sees "Message from a conversation you can't see" and learns
nothing, not even whether the message exists; the server is never asked. Edits and deletes show in
the preview as soon as the device has them. Links to other servers stay plain links. The OpenGraph
card of such a URL, if the sender's client made one, is not shown.

## 13. Bots and integrations

E2EE means a bot can only read a channel if it is a member with its own device keys. Bots therefore
run as clients (TeamCraft bot SDK, Rust) on a machine we trust, not on the VPS. Incoming webhooks and
logs are encrypted by `teamcraft-bridge`, which runs next to the source (ARCHITECTURE.md §4.5).

### 13.1 Bridge sources announced in the channel

A workspace admin adds a webhook or log source in the app (docs/bridge.md, "Sources") without
touching the bridge's configuration. The app generates the source token (256 random bits,
`teamcraft-crypto::source_token`), shows the URL once and sends an encrypted control message into
the channel: `MessageContent::IntegrationSource` with a `SourceChange` (`teamcraft-proto`):

| Change            | Carries                                                                                                                                                |
|-------------------|--------------------------------------------------------------------------------------------------------------------------------------------------------|
| `created`         | random source ID, name, kind (`webhook`, `log`), SHA-256 of the token, options (danger attachments alert, alert levels, rate limit, files per message) |
| `renamed`         | source ID, new name                                                                                                                                    |
| `picture_changed` | source ID, the picture (a small PNG), or nothing to take it away                                                                                       |
| `revoked`         | source ID                                                                                                                                              |

The message is hidden from the timeline; older clients that don't know the kind keep it as
`unknown` (also hidden), and unknown changes or kinds are ignored. The token itself never travels;
the bridge hashes the token of each request and compares it with every known hash in constant time.

**Trust rule.** The server sees ciphertext only and can't write in the channel's group, so it can
neither create nor alter a source. Who may manage sources is decided from signed data only: the
verified workspace roster (admin.md §2.3). Channel roles are signed now (§4.6.1), but they don't
count here: every bridge reads a role log late, where a founder's claim is trust on first use
(§13.1.1, issue #879, design). So a server can't promote a channel
member into a source admin. Each member device (the bridge included) keeps a bounded ledger per channel
(`teamcraft-core::integration_sources`):

- **Taking in.** A `created`, `renamed` or `picture_changed` reaches the ledger only from an admin of the verified
  roster, fresh at the message's server time; a `revoked` only from such an admin or from the
  source's creator. Changes from anybody else are dropped before the ledger, so a member (or a
  guest) can't fill its 1024 entries and crowd out later sources.
- **In force.** A source counts only if its creator is, at that moment, an admin of the fresh
  roster and a member of the channel's MLS group (the bridge checks its own group), and not a guest
  or bot (the server's account kind can only take rights away). At most 50 per channel, the oldest.
  A creator who loses the role or leaves the channel takes their sources out of force. A source
  always posts into the channel whose group announced it, never elsewhere.
- A revocation is final: a revoked source never comes back, whatever arrives later or in which
  order. A rename's newest by server order wins. Of two announcements with the same source ID the
  first the server numbered wins.

**A source's identity on a message** (docs/bridge.md, "Source identity"). The bridge writes
`MessageMeta::maybe_source` (source ID, name, SHA-256 of the picture, now and then the picture) into
the encrypted message, so the server learns nothing new, apart from a message about 40 KiB larger once
a day per source with a picture. What a client checks before it shows that name instead of the
sender's (`integration_sources::shown_source`):

1. **The sender's account is a bot** (`UserKind::Bot`). The message is signed by a member device
   (§4.4), so its sender is real; the kind is the server's word. Anything else is ignored and the
   message shows its sender. So a member, or a person's client changed by its owner, can write
   the field and gets nothing.
2. **The name may be shown:** control characters, everything invisible (Unicode's default-ignorable code
   points, format characters, line separators, blank-looking letters) and more than 4 combining marks on a
   letter are removed and whitespace collapses; 1 to 80 characters must be left, with something visible.
   Otherwise the message shows the bot. A message stating a name over 1 KiB loses its source when it
   arrives, from any sender, so nobody fills a device's store through it.
3. **The badge goes with it,** by the same check: everywhere the name shows, the badge or a leading "Bot ·"
   says so, also when a long name is cut off, and the profile behind the name is the bot's account.

A picture a message carries is kept only from a known bot, only if it is the picture the message names
by hash, and only a still PNG (no `acTL`, reduced motion holds) of at most 32 KiB and 256 pixels a side by
its header, checked before anything decodes it, and then the message keeps only the hash. A picture in a `picture_changed` comes under the
taking-in rule above. Pictures are bounded per conversation: 64 from admins and 64 from bots, kept
apart so a bot can't push out what admins set, the longest unnamed going first. A second bot can push
out another bot's copies on devices that never read the announcement; those show the bot's picture until
the source's next daily resend. A picture an admin takes away goes from the device once that change has its server number, unless another
source shows it; older messages then show the bot's. Only that picture: ones the source had before stay
until they are pushed out, so a removal is no way to erase a picture from every device. Everything of a
source goes when its conversation is purged.

A device's own rename or picture waits apart from the newest numbered change, shown over it until it was
sent or refused, so another admin's change arriving meanwhile isn't lost and a refused change (a server's 4xx
included) stands in nobody's way. Display only, as the bridge reads only what was sent.

Deliberately **not** checked: that the source ID is in this device's ledger, or that the name is the
ledger's. A later device has no ledger entry, and a source of the bridge's file has none at all, and they
should still show a name. A message keeps the name it was sent with, which a rename may have changed
since. What that leaves open:

- **A bot can claim any name, in the channels it is in.** Whoever runs a bot could already write
  anything into those channels; the badge says it is a bot. Who adds a bot to a channel decides whom
  this is trusted to. A second bot in a channel can show the first one's source names.
- **A token holder can't.** A producer has no say in the name (`username` stays in the text), so a
  leaked URL gives a sender the source's own name, as it already gave the bot's.
- **A hostile server** could call a member's account a bot. That member's client then gets a source's
  name, with the bot badge. The server can already rename any account (display names are directory
  data), and with the badge this passes as no person, so it gains nothing against a person's name.
  Calling a bot a person shows the bot's account name, without the source's.

**What the server can still do.** It can withhold or drop messages, as for any content: hold back
an announcement (the source doesn't work), or, for a bridge whose database is new, leave a
`revoked` out of the history it serves, so that bridge serves a revoked source again. A bridge that
once read a revocation keeps it in its store; the server can't take it back. Revoke and add a new
source when in doubt, and keep the bridge's database volume (docs/bridge.md, "Container").

The bridge reads the ledgers from its encrypted store once a second and looks back once through older history (bounded) when its database is
new. A bot added after a source was announced can't read the announcement (history from its join
only), so the app offers "Add source" only once a bot is in the channel.

**Files of webhooks** (docs/bridge.md, "Files") are attachments of the bridge's message, encrypted
and uploaded exactly like a client's (§4.5, `teamcraft-core` `direct_uploads`): a fresh key per
file, the key and hash only inside the message. The bridge sends all of a message's files and completes
their uploads only then, all together, before it sends the message: a failed file, or a producer
that hangs up, gives every upload of the message up, so there is neither a message whose files are
missing nor a file without its message (only a failure while completing, a few requests at the end,
can leave completed ciphertext whose key nobody has, until retention removes it). Before their
upload the files wait as plaintext in the bridge's spool directory, on the bridge's own host,
readable by its user only (`0700`, checked at start) and deleted once the request is answered. The
bridge decodes pictures for their thumbnails itself, off its loop and within a pixel limit
(`ClientSettings::makes_thumbnails` off for the core).

#### 13.1.1 Channel admins managing sources (issue #879, design for review)

**Status: design, not implemented.** Nothing below is in the code. The owner chose option A (D1 at the end): #879
waits for #878 and #1171, so D2 and D3 don't apply now. It answers whether signed channel admins can manage sources, as the issue asks, with the bridge reading
role logs and judging at the message's server time. The short answer: not on the role log as it stands. The rule
that is safe leaves out every channel a member created, the rule that covers them lets a hostile server and any
member post as the bot, and the right place for this fact is one that issues #878 and #1171 are building. Worth doing then, not now.

**What it would gain.** A channel admin connects a webhook without asking a workspace admin. Today's friction is
larger than the asking: the workspace admin has to be in the channel's group and stay there, since a creator who
leaves takes their sources out of force. In a private channel that means reading along for as long as the webhook
runs. Against that, adding a source is rare, and it needs a bot in the channel and a bridge that somebody runs
anyway.

**What is at stake.** A source lets whoever holds its token post into the channel as the bot, from anywhere on the
internet, without a device: up to 600 a minute out of the bridge's shared 12000, with files that land in the bridge's
spool and pictures it decodes. People read the bot's messages as what the machine said. App sources have no alert
mentions yet (docs/bridge.md, "Limits"), so nobody gets paged by one. The person is in the group anyway and can post
in their own name; what they gain is the bot's name. Nothing here reads a message or changes who is in the group.
That is a lower stake than a purge (§4.6) or a commit (§4.6.2), and it is why an imperfect rule is thinkable at all.

**Five things in today's code.**

1. **Only the bridge decides.** The ledger on a member's device fills the list in channel settings, and nothing else
   reads it. No merge decision depends on it, so devices that disagree can't split a group, and members don't need to
   read role logs for safety, contrary to what the issue assumes. They need it for the list to be right: a source only
   the bridge counts is one nobody can see or revoke.
2. **Every bridge reads the role log late.** A channel is founded when it is created, and a bot joins later; the app
   offers "Add source" only then. So the bridge meets the log with no state, where a founder's claim is trust on first
   use. A hostile server shows it a founding entry signed by **any member of the channel**, leaves out the real
   log, and that member is a signed admin on the bridge (tried, below). §13.1's rule "a server can't promote a channel
   member into a source admin" would become "not without one member", and the role log's own residual risk (§4.6.1)
   would no longer be limited to channels from before signed roles. A forged founder and a real member's channel look
   alike on the bridge: both are founder-rooted.
3. **A late reader can be behind with nobody hostile.** It judges a workspace admin's old entry by today's roster. If
   that admin has left since, the entry is skipped and so is everything built on it (§4.6.1, residual risks). What
   §4.6.1 doesn't say: the device keeps the older snapshot **and its anchor**. In the test below, with an honest server,
   a member sees Bob demoted and the late reader sees him as a workspace-anchored admin, at version 1 with cursor 3,
   until a workspace admin signs a checkpoint.
4. **A withheld demotion has no end on a bridge.** The roster has `workspace_max_age`, the role log has nothing, and an
   anchor doesn't help (tried, below). The bridge hears a role change only from the gateway event, or for a commit under
   `owner_approval`. It has its own loop and doesn't run `Upkeep`, so it never calls `check_channel_roles_heads`, and it
   doesn't read logs when it connects. A head it does compare gives a log line nobody reads. It can't do more: such an
   alarm is a member's claim (§4.6.3), and any member could switch off a channel's sources with a made-up head.
5. **What is refused is gone.** A change from somebody who isn't a manager is dropped before the ledger, to keep a
   member from filling it. That works for the roster, which every device has. A role entry can come after the
   announcement it justifies, so a new channel admin's source would be dropped for good on a bridge that read the message
   first. Their **revocation** too: a leaked token keeps working, which is the wrong way to fail. The look back through
   history doesn't repair it either, since it runs once and messages already read aren't taken in again.

**Verifying at the message's server time doesn't hold.** The server sets a message's time and ID and a role entry's
`created_at`, so which came first is the server's word, between the two things the withheld demotion is about. It dates
a demoted admin's announcement just before the demotion, and it passes. A device would also have to keep every older
snapshot with its time, to answer a question whose answer the server chooses. The ledger's existing check at the
message's time is only a filter against filling it; what bounds a source is the second check, in force **now**
(`SourceLedger::active`), which no time in a message can move. A rule for channel admins should use that one alone: a
source counts while its creator is an admin of what this device accepted, whenever it was announced. That loses
nothing: somebody promoted later could announce the same source again.

**Older clients.** A client that doesn't know the rule refuses, which is the safe side, and nobody splits.

| Who is older | What happens to a channel admin's announcement                                                                                                                                                                                       |
|--------------|--------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| A bridge     | Dropped before the ledger, so the token is refused with a 404. The app has shown the URL as if all were well and can't tell the bridge's version. After the bridge is updated the announcement stays lost, and has to be added again |
| A member     | Dropped. The source works but isn't in that member's list, and an older workspace admin can't revoke what they can't see. It stays missing after they update                                                                         |

A signed policy (D2) handles the bridge: a workspace admin switches it on once the bridge is updated.

**The options.**

| Option                                    | Who counts                                            | What it delivers                                                                                                                                                  | What it costs                                                                                                  |
|-------------------------------------------|-------------------------------------------------------|-------------------------------------------------------------------------------------------------------------------------------------------------------------------|----------------------------------------------------------------------------------------------------------------|
| A. Wait for the group to say who is admin | Workspace admins now; a strict channel's admins later | Nothing today. Later everything: a role in the group context (§4.6.2) needs no log, no first-use trust, and can't be withheld from a member who follows the group | The workspace admin stays in the channel until then. Depends on #878 and, for channels' first owners, on #1171 |
| B. Channel admins of an anchored snapshot | `is_workspace_anchored`, as for a purge (§4.6)        | One delegation: a workspace admin signs a channel admin once, needn't stay in the group, and can leave afterwards. A channel created by a member still has to ask | A withheld demotion (below). Everything under "What B takes", most of it thrown away once A arrives            |
| C. Any signed channel admin               | The accepted snapshot, founder or not                 | The issue's promise, for every channel                                                                                                                            | Server and any member post as the bot, on every bridge, by finding 2. Not recommended                          |

**If B is built, the rules:**

| Who                                                | Add, rename                               | Revoke    | In force on the bridge |
|----------------------------------------------------|-------------------------------------------|-----------|------------------------|
| Workspace admin of the fresh roster, in the group  | Yes                                       | Any       | Yes, as today          |
| Channel admin, anchored snapshot, in the group     | Yes                                       | Any       | While all of it holds  |
| Channel admin, founder-rooted                      | No: the app says to ask for a signed role | Their own | No                     |
| Moderator, member, space admin, custom scheme      | No                                        | Their own | No                     |
| Guest, bot                                         | No                                        | No        | No                     |
| A channel admin since demoted, or out of the group | No                                        | Their own | No                     |

- **Judged now, by the bridge.** A channel admin counts only if the last entry the bridge looked at is one it accepted
  (`version == cursor`). A skipped entry takes channel admins' sources out of force until a workspace admin's
  checkpoint, closing finding 3 for sources; a workspace admin's sources don't depend on it. The server can force this,
  but it can withhold everything anyway.
- **What a withheld demotion leaves.** A demoted admin who is still in the group, with the server, keeps their sources and
  can add more, on that bridge, with no time limit, until someone removes them from the group. It takes both of them, and
  costs what is under "What is at stake". Honest members see the demotion, so the sources vanish from their list while the bridge
  serves them: the list shows sources this device knows but doesn't count, with Revoke. §4.6.3's hidden entry (#1258, D2)
  makes this much harder if it is built, as the bridge would apply a demotion from the channel; a proven alarm (D3 there)
  could then take channel admins' sources out of force, which an unproven one must not.
- **Claims, not drops.** Changes from a group member who isn't a manager at the moment go into a small separate part of
  the ledger, bounded per sender and per channel, never in force by themselves. So order doesn't matter, and a member still
  can't crowd out anybody's sources. A revocation from somebody who is a manager when it is judged counts, and stays final.
- **Reading.** The bridge reads each of its channels' logs when it connects (one request per channel, from its cursor)
  and on the gateway event, and runs `check_channel_roles_heads` in its loop. Members read theirs when the panel opens, as
  today. A failed read leaves the copy as it is, and sources in force stay so. That is the side a withheld read falls on.

**How this relates to the other designs.**

- **#1258 (§4.6.3)** says integration sources have nothing to lose because they read the roster. That stays true under A.
  B would change that row, and would depend on §4.6.3's D2 for the withheld demotion to be more than a residual risk. This
  section doesn't decide anything there.
- **#878 (§4.6.2)** puts roles into the group context, which is what the bridge wants: it is in the group, so it can't be
  shown a different context and still read the channel. Only workspace signers turn a channel strict for now.
- **#1171** (§4.6.5, decided; #1725) binds a channel's founder to its group from the start. It is what lets a channel created by a member
  count. Together they turn option A's "later" into the issue's whole promise, with a rule simple enough to explain:
  whoever the group says is admin.

**The owner's decisions.** D1 is decided: option A, as recommended. D2 and D3 would apply only if B is chosen later.

| No. | Decision                                   | Recommendation                                                                                                                                                                             | Alternatives                                                                                                       |
|-----|--------------------------------------------|--------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|--------------------------------------------------------------------------------------------------------------------|
| D1  | Which option                               | A: keep #879 open, depending on #878 and #1171. A rare action doesn't justify a bridge reading logs, a second ledger part and a weaker §13.1 for a stopgap                                 | B now, if workspace admins sitting in private channels for a webhook hurts more than it looks. C isn't recommended |
| D2  | If B: switched on how                      | A signed policy `source_managers` (workspace admins by default), an additive field, in the admin console: on once the bridge is updated, and a workspace that doesn't want it never has it | Always on: simpler, and channel admins' tokens are refused without a word on an older bridge                       |
| D3  | If B: accept the withheld demotion for now | Yes, with §4.6.3's D2 as its answer; no time limit, since a quiet channel's webhook would stop working for no reason                                                                       | Build on §4.6.3 first and take the risk not at all                                                                 |

**What B takes** (moderate: several hundred lines and their tests, once decided):

- `teamcraft-core`: claims in the ledger, channel admins in `SourceAuthority`, a per-channel "may this user manage" next
  to the roster's, kept apart from `can_manage_integration_sources`, which the notetaker also reads and stays the roster's.
- `teamcraft-bridge`: reading logs on connect, heads in the loop.
- Clients: the action per channel, the list with sources not in force, the wording, through i18n; only those allowed see it.
- Tests with an injected clock and no sleeping: each row of the table above; a withheld demotion (keeps counting on the
  bridge, is gone from the member's list and revocable there); a member's forged founder (doesn't count); a skipped entry
  (out of force until a checkpoint); an announcement and a revocation read before the role entry; an older bridge's
  behaviour pinned; a restart of the bridge (the ledger, claims and role state come back from the store, and a role change
  missed while it was down is read at connect).

**Tried.** In a throwaway test against `ChannelRoleState`, not kept in the tree: a state with nothing accepted takes a
member's own founding entry, with the real founder's role gone and `is_workspace_anchored` false, exactly as a real member's
channel looks. A log of a workspace admin's entry, a second workspace admin's and a channel admin's demotion of Bob, read
from nothing after the second admin left the roster, skips the last two and ends with Bob an admin, anchored, at version 1
and cursor 3, while a device that was there shows him as a member. With a demotion withheld, an anchored device accepts the
demoted admin's own next entry and stays anchored. Nothing was tried with a bridge or end to end.

## 14. Open questions

- Key transparency: when?
- Segment size and mobile prefetch defaults (per month? size cap on phones?)
