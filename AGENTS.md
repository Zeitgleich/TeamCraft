# AGENTS.md

Guidance for humans and coding agents working in the TeamCraft repository.

## Project overview

TeamCraft is a self-hosted business team chat (Slack / Mattermost / Teams style) with calls, meetings
and an AI phone hotline, written in Rust. Everything is end-to-end encrypted; the server runs on an
untrusted VPS.

Read before changing behaviour:

| Document                                                 | Content                                                       |
|----------------------------------------------------------|---------------------------------------------------------------|
| [ARCHITECTURE.md](ARCHITECTURE.md)                       | Components, threat model, data model, Keycloak, calls         |
| [PLAN.md](PLAN.md)                                       | Feature catalog with priorities, roadmap                      |
| [docs/e2ee.md](docs/e2ee.md)                             | Encryption, devices, backup, push, search, compliance         |
| [docs/admin.md](docs/admin.md)                           | Roles, admin actions without content access                   |
| [docs/provisioning.md](docs/provisioning.md)             | Joiners and leavers from the identity provider                |
| [docs/telephony.md](docs/telephony.md)                   | SIP trunk, AI hotline, agents                                 |
| [docs/notifications.md](docs/notifications.md)           | Threads, unread counts, notifications, urgent                 |
| [docs/unread-model.md](docs/unread-model.md)             | Unread counts, read positions, badges: audit and target model |
| [docs/bridge.md](docs/bridge.md)                         | Integration bridge: webhooks and logs into encrypted channels |
| [docs/webhooks.md](docs/webhooks.md)                     | Outgoing webhooks: signed metadata events to external systems |
| [docs/meetings.md](docs/meetings.md)                     | Meetings, invitations, guests and lobby                       |
| [docs/scheduled-messages.md](docs/scheduled-messages.md) | Send later: client-held, what the server learns               |
| [docs/reminders.md](docs/reminders.md)                   | Reminders: account data, local alarms, what the server learns |
| [docs/calendar.md](docs/calendar.md)                     | Calendar: personal and team calendars, encryption, CalDAV     |
| [docs/data-export.md](docs/data-export.md)               | Export my data: archive format, GDPR mapping, compliance gap  |
| [docs/bug-reports.md](docs/bug-reports.md)               | Report a problem: encrypted delivery, redacted debug log      |
| [docs/crash-reports.md](docs/crash-reports.md)           | Crash reports: Sentry envelopes, scrubbing, queue, symbols    |
| [docs/tracing.md](docs/tracing.md)                       | Tracing: spans from FFI, store, HTTP to the server            |
| [docs/push-gateway.md](docs/push-gateway.md)             | Push gateway for store apps (own repo): server side, contract |
| [docs/accessibility.md](docs/accessibility.md)           | Accessibility: target, test matrix, audit, open findings      |
| [docs/app-links.md](docs/app-links.md)                   | Links that open the installed app, per platform               |
| [docs/operations.md](docs/operations.md)                 | Running an instance; deployment: Zeitgleich/teamcraft-deploy  |
| [docs/release.md](docs/release.md)                       | Versions and the release procedure                            |
| [docs/updates.md](docs/updates.md)                       | Desktop self-update, package repositories, update policy      |
| [docs/import-synology.md](docs/import-synology.md)       | Importing history from Synology Chat (runbook)                |
| [docs/import-slack.md](docs/import-slack.md)             | Importing history from Slack (runbook)                        |
| [docs/import-mattermost.md](docs/import-mattermost.md)   | Importing history from Mattermost (runbook)                   |

## Repository layout

```
teamcraft/
├── crates/
│   ├── teamcraft-proto/            # Wire types: API, gateway, SFU signaling (wasm-compatible)
│   ├── teamcraft-client-api/       # Model and rules shared by all apps (wasm-compatible)
│   ├── teamcraft-crypto/           # All cryptography: MLS, keys, key bag, rendezvous (wasm-compatible)
│   ├── teamcraft-media/            # RTP, jitter buffer, codecs, DAVE, video effects shaders
│   ├── teamcraft-net/              # Retry policy, Happy Eyeballs, DSCP marking
│   ├── teamcraft-core/             # Client logic shared by desktop, web and mobile
│   ├── teamcraft-ui/               # Leptos UI of desktop and web
│   ├── teamcraft-ffi/              # UniFFI bindings for Android and iOS
│   ├── teamcraft-uniffi-bindgen/   # Generates the Kotlin/Swift bindings
│   ├── teamcraft-desktop-native/   # The only crate with `unsafe`: native OS calls of the desktop shell
│   ├── teamcraft-server/           # REST API + gateway (binary)
│   ├── teamcraft-db/               # Postgres access, the only crate with SQL
│   ├── teamcraft-sfu/              # Media forwarding (binary)
│   ├── teamcraft-ops/              # Health probe and shutdown of the server binaries
│   ├── teamcraft-bridge/           # Webhooks and logs into encrypted channels (binary)
│   ├── teamcraft-import/           # Imports another chat system's history (binary)
│   ├── teamcraft-notetaker/        # Call participant that transcribes (binary)
│   ├── teamcraft-recorder/         # Call participant that records (binary)
│   ├── teamcraft-bot-runtime/      # What the call bots share
│   ├── teamcraft-web-bundle/       # Splits the web app into chunks (build step)
│   ├── teamcraft-web-calls/        # The web client's calls, loaded after sign-in
│   ├── teamcraft-web-voice/        # Browser voice decoder with FEC (worker)
│   ├── teamcraft-web-segmentation/ # Browser background-effect segmentation (worker)
│   ├── teamcraft-web-sqlite/       # SQLite for the browser store
│   ├── teamcraft-web-sw/           # Service worker (Web Push)
│   ├── teamcraft-push-sql/         # Service worker push code with SQLite
│   └── vendor/                     # Patched third-party crates (VENDORED.md in each)
├── apps/                    # desktop (Tauri), android (Kotlin), ios (Swift)
├── docs/                    # Design documents
└── .claude/rules/           # Detailed rules (code style, testing, API, security)
```

Planned crates (ARCHITECTURE.md §8) are added when their milestone starts, not before.

## Rules (summary)

Details: [.claude/rules/](.claude/rules/). The short version:

- **Clean, typed, reusable.** Newtypes for IDs, enums instead of strings and bools, no
  `Option<Option<T>>`, no stringly-typed state. Shared logic goes into a library crate, not copied.
- **Errors:** `thiserror` enums in libraries, `anyhow` only at the top of binaries. No `unwrap()` /
  `expect()` outside tests (except for documented invariants with a reason).
- **No `unsafe`** (`unsafe_code = "forbid"` workspace-wide). One exception: `teamcraft-desktop-native`
  holds the few OS calls with no safe crate API, behind a safe API (code-style.md, "Native FFI").
- **Logging:** `tracing` macros only, never `println!` / `eprintln!` / `dbg!` outside tests.
  **Never log plaintext message content, keys, tokens or passwords.**
- **Crypto lives only in `teamcraft-crypto`.** No hand-rolled primitives; use audited crates.
- **Database access lives only in the DB crate** (from M1: `teamcraft-db`), using compile-time checked
  `sqlx::query!` / `query_as!`.
- **Formatting:** `cargo fmt` (two-space indent, see `rustfmt.toml`). Lints: workspace lints in
  `Cargo.toml`, CI runs clippy with `-D warnings`.
- **File layout:** top-to-bottom reading order – constants, primary type, supporting types, impls;
  constructors, public methods, then private helpers below their callers.
- **Configurable by default:** policies and limits are settings with a sensible default, not
  hard-coded behaviour (see PLAN.md).
- **Robust beyond the happy path:** every feature plan and PR review goes through
  [robustness.md](.claude/rules/robustness.md) – network loss and change, offline queues, app
  lifecycle, hostile networks, multi-device, server restarts, large data, clock skew. Known gaps are
  tracked in [docs/robustness-audit.md](docs/robustness-audit.md).
- **English only.** Code, identifiers, comments, logs, error messages, config keys, tool names, docs,
  commit messages and test data are plain English. The only exception are the i18n translation files
  (e.g. `i18n/de.ftl`); every user-facing string goes through i18n.
- **No real names.** No customer, project or company names, internal hostnames or internal API paths
  in code, docs, examples or tests – use neutral placeholders (`Project A`, `example.com`).
- **Vendor-neutral.** Integrations (SIP trunks, voice AI, push, S3, identity provider) go behind
  interfaces/config; a specific vendor is an implementation, never a hard dependency of the design.
- **Design:** all UI work uses the `apple-design` skill, and emoji are never icons (user content
  only) – see [design.md](.claude/rules/design.md).
- **Forms:** errors at their field (`aria-invalid`, `aria-describedby`), a refused submit focuses and
  scrolls to the first one, units visible – see [forms.md](.claude/rules/forms.md).
- **Markdown tables are space-padded** so columns align in plain text.

## Before you commit

```sh
cargo fmt --all
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo deny check
```

While working on one crate, check just the crates you touched instead of the whole workspace
(minutes faster). Per-crate clippy resolves features without the workspace's unification, so run
it on the feature sets the workspace builds the crate with; CI's workspace run stays the full gate:

```sh
scripts/check-feature-combos.sh teamcraft-core teamcraft-ffi   # or no arguments for every crate
```

## Git workflow

- Work on **feature branches** (`feat/…`, `fix/…`, `docs/…`), one feature or milestone step each.
- **Commit every meaningful step** on the branch – a working sub-step, not every line. Each commit
  builds and passes `cargo fmt --check` and `clippy`.
- Pull requests of people with write access get **auto-merge (squash)** on opening
  (`.github/workflows/auto-merge.yml`): they merge once `ci-gate` passes. Turn it off on a PR that must
  wait: `gh pr merge --disable-auto <number>`. A merge by github-actions doesn't close the issues a
  PR names: `close-merged-issues.yml` closes them every 30 minutes, unless auto-merge runs with the
  App token (`AUTOMERGE_APP_ID`), which also starts the push workflows on `main`.
- `main` only receives **squash merges** of reviewed branches; the squash commit message summarizes
  the feature (subject ≤ 72 chars, body explains what and why).
- **Releases are nightly** (dispatched daily at 04:30 Berlin by an external scheduler, `nightly-release.yml`, [docs/release.md](docs/release.md)):
  finished PRs go to `main` as soon as they are done; PR titles become the release highlights, so write them for readers, and label them (`feature`, `bug`, `security`,
  `breaking`) so the release notes group them. Don't bump the version or tag by hand for a patch.
- **Merging:** `main` requires one check, `ci-gate` (`ci.yml`). With the `ci` label it passes only
  when the whole CI passed; without it CI is skipped and it passes in about half a minute. So auto-merge
  (`gh pr merge --auto --squash`) waits for CI exactly when the pull request asked for it. Admins
  bypass the rule (batch merges); the nightly workflow marks its bump commit (docs/release.md).
  A head commit gets one CI run: it starts on `opened`, `synchronize` and `reopened`, not on labels,
  because `ci-gate` is judged across all runs on the head and a cancelled duplicate could leave it
  blocked for hours (#1207). `plan` reads the labels live and, on `opened`, after 15 s, so
  `gh pr create --label ci` needs nothing else. A `ci` label added later re-runs that run
  (`ci-label.yml`; the same for Web size, Android, iOS, Images and mobile CodeQL). Add it at opening
  or with auto-merge off: a pull request without it merges once `ci-gate` passes. `arm` is read when a run
  starts: add it at opening, or re-run CI by hand. A fork's pull request needs that re-run by hand after the `ci` label too. A
  cancelled run reports `ci-gate (cancelled run)`, which isn't the required check, so it shows no red
  and passes nothing: a head whose only run was cancelled by hand stays blocked until it is re-run.
- Commit messages: imperative subject line (≤ 72 chars), body explains *why*. Sign off with
  `git commit -s` (Developer Certificate of Origin, as in CalCraft).
