<p align="center">
  <img src="assets/brand/mark.svg" alt="" width="112"><br>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/wordmark-dark.svg">
    <img src="assets/brand/wordmark.svg" alt="TeamCraft" width="300">
  </picture>
</p>

# TeamCraft

Self-hosted, end-to-end encrypted business team chat with calls, meetings and an AI phone hotline,
written in Rust. License: AGPL-3.0-or-later.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/readme-channel-dark.webp">
    <img src="docs/images/readme-channel-light.webp" alt="A channel with a thread open beside it" width="860">
  </picture>
</p>
<p align="center">
  <img src="docs/images/readme-call-dark.webp" alt="A video call with screen sharing" width="560">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/readme-phone-dark.webp">
    <img src="docs/images/readme-phone-light.webp" alt="A channel on a phone" width="162">
  </picture>
</p>

- Architecture, threat model and data model: [ARCHITECTURE.md](ARCHITECTURE.md)
- Feature catalog and roadmap: [PLAN.md](PLAN.md)
- User and administrator guide: [docs/guide/index.md](docs/guide/index.md)
- Run your own server: [Zeitgleich/teamcraft-deploy](https://github.com/Zeitgleich/teamcraft-deploy)
  (Ansible playbook, rootless Podman) and [docs/operations.md](docs/operations.md)
- Download the apps: the [package site](https://zeitgleich.github.io/TeamCraft/) or the
  [releases](https://github.com/Zeitgleich/TeamCraft/releases) (Windows x64 and arm64; macOS 14 or newer
  for Apple silicon or Intel; Linux x86_64 and aarch64; Android)
- Releases and changes: [GitHub Releases](https://github.com/Zeitgleich/TeamCraft/releases), [docs/release.md](docs/release.md)
- Rules for contributors and coding agents: [AGENTS.md](AGENTS.md)

## Development setup

Requirements: current stable Rust (`rust-toolchain.toml`), Docker with Compose, and `python3` (only
for the token helper). For changing SQL you also need
`cargo install sqlx-cli --no-default-features --features rustls,postgres`.

### 1. Start the dev stack

```sh
docker compose -f docker-compose.dev.yml up -d
./dev/init-garage.sh        # Garage layout, bucket and access key (idempotent)
```

| Service  | Image                      | Address                                       |
|----------|----------------------------|-----------------------------------------------|
| Postgres | `postgres:19.0-alpine3.24` | `127.0.0.1:5432`                              |
| Keycloak | `keycloak/keycloak:26.8.1` | `http://127.0.0.1:8080`                       |
| Garage   | `dxflrs/garage:v2.4.1`     | S3 `http://127.0.0.1:3900`, admin API `:3903` |

All ports are bound to loopback on both IPv4 and IPv6 (`127.0.0.1` and `[::1]`). **Every credential below is public and for development only.**
`docker compose -f docker-compose.dev.yml down -v` throws away all dev state.

| Service  | Credentials                                                                  |
|----------|------------------------------------------------------------------------------|
| Postgres | user `teamcraft`, password `teamcraft-dev-only`, database `teamcraft`        |
| Keycloak | admin console `admin` / `admin-dev-only`                                     |
| Garage   | region `garage`, bucket `teamcraft-dev`, access key `GKdeadbeef0000000000000000`, secret key `deadbeef` repeated 8 times; admin token `teamcraft-dev-admin-token` |

**Keycloak** imports [dev/keycloak/teamcraft-dev-realm.json](dev/keycloak/teamcraft-dev-realm.json)
when the container is created (ARCHITECTURE.md §5.1.1):

| What                | Value                                                                     |
|---------------------|---------------------------------------------------------------------------|
| Realm               | `teamcraft-dev`, issuer `http://127.0.0.1:8080/realms/teamcraft-dev`       |
| Public client       | `teamcraft`: authorization code + PKCE (S256)                              |
| Redirect URIs       | `http://127.0.0.1/callback` (any port, RFC 8252), `http://[::1]/callback`, `http://localhost:8082/*`, `http://127.0.0.1:8082/*`, `com.example.teamcraft:/oauth/callback` |
| Confidential client | `teamcraft-server` with service account, secret `teamcraft-server-dev-secret` |
| Client roles        | `owner`, `admin`, `member`, `guest` on `teamcraft`                         |

| User    | Password         | Role in TeamCraft                                  |
|---------|------------------|----------------------------------------------------|
| `alice` | `alice-dev-pass` | owner                                              |
| `bob`   | `bob-dev-pass`   | admin                                              |
| `carol` | `carol-dev-pass` | member, through the Keycloak group `/project-a`    |
| `dave`  | `dave-dev-pass`  | guest                                              |
| `erin`  | `erin-dev-pass`  | guest and member roles: the highest wins (member)  |
| `frank` | `frank-dev-pass` | no TeamCraft role: the server rejects his tokens   |

**Changing the realm.** Keycloak imports the realm file only when the realm doesn't exist yet, so after
editing `dev/keycloak/teamcraft-dev-realm.json` recreate the container (all Keycloak dev state is reset, the
realm is imported again):

```sh
docker compose -f docker-compose.dev.yml up -d --force-recreate keycloak
```

Users who were created in TeamCraft before get new Keycloak IDs then; use a fresh database or let them be
deactivated by the sync. `./dev/verify-realm.py` checks the identity key attestation setup: the app client's
tokens work with the account API (audience `account`), a user can write the profile attribute `tc_identity_key`
(visible to admins, not editable by the service account) and gets it back as an ID token claim
(`./dev/dev-token.py alice id`).

**Postgres.** The container's settings (`max_connections`, `shm_size`, the image) are fixed when it is
created. After a change in `docker-compose.dev.yml`, `docker compose -f docker-compose.dev.yml up -d postgres`
recreates it and keeps the data, with one exception: a new Postgres major version. The image keeps its data
in `/var/lib/postgresql/<major>/docker` and refuses to start on the data of another major version (exit 1,
"there appears to be PostgreSQL data in: /var/lib/postgresql/18/docker"). The stack is one for all
checkouts and worktrees (project `teamcraft-dev`, volume `teamcraft-dev_postgres-data`), so recreate it once,
when no test or dev server is running. The `teamcraft` database holds the dev server's data only; the
databases of the tests are throwaway.

```sh
# Keep the dev server's data: dump it, replace the container and the volume, restore it.
docker compose -f docker-compose.dev.yml exec -T postgres pg_dump -U teamcraft -Fc teamcraft > teamcraft-dev.dump
docker compose -f docker-compose.dev.yml rm -sf postgres
docker volume rm teamcraft-dev_postgres-data
docker compose -f docker-compose.dev.yml up -d postgres
# wait until `docker compose -f docker-compose.dev.yml exec postgres pg_isready` answers, then:
docker compose -f docker-compose.dev.yml exec -T postgres pg_restore -U teamcraft -d teamcraft --no-owner < teamcraft-dev.dump
```

Without the dump and the last command the dev server starts on an empty database and migrates it. Check the
result: `docker compose -f docker-compose.dev.yml exec postgres df -h /dev/shm` shows 512 MB, and
`... exec postgres psql -U teamcraft -d teamcraft -Atc 'select version()'` the new version. Keycloak and
Garage are not touched. Settings made by hand with `ALTER SYSTEM` live in the volume and are gone with it.

**Shared memory.** Docker gives a container 64 MB of `/dev/shm`, and since Postgres 15 the statistics of every
database live in dynamic shared memory there. Hundreds of test databases fill it, and queries fail with
"could not resize shared memory segment ... No space left on device". So the service sets `shm_size: 512mb`,
and the integration tests clean up after themselves: each test drops its database at the end
(`teamcraft_db::testing`), and the first test of a run also drops the databases a killed run left behind
(`tc_test_t<creation time>_...`, older than 6 hours and without a connection). If the error comes back,
look at what is there and drop the old ones (this also drops the databases of tests that are running now, so stop them first):

```sh
docker compose -f docker-compose.dev.yml exec -T postgres psql -U teamcraft -d postgres -Atc "select count(*), pg_size_pretty(sum(pg_database_size(datname))) from pg_database where datname like 'tc\_test\_%'"
for db in $(docker compose -f docker-compose.dev.yml exec -T postgres psql -U teamcraft -d postgres -Atc "select datname from pg_database where datname like 'tc\_test\_%'"); do
  docker compose -f docker-compose.dev.yml exec -T postgres psql -U teamcraft -d postgres -qc "drop database \"$db\" with (force)"
done
```

### 2. Run the server

```sh
cp teamcraft.example.toml teamcraft.toml     # the defaults match the dev stack
# Keycloak already uses port 8080 on loopback, so the dev server listens on 8081 (dual stack).
TEAMCRAFT_SERVER__LISTEN_ADDR="[::]:8081" cargo run -p teamcraft-server -- --config teamcraft.toml
```

The server applies the migrations, creates the monthly message partitions and listens on
port 8081 on both IPv4 and IPv6 (the default `listen_addr` is `[::]:8080`). Try it:

```sh
curl http://127.0.0.1:8081/healthz
curl http://[::1]:8081/healthz
curl -H "Authorization: Bearer $(./dev/dev-token.py alice)" http://127.0.0.1:8081/api/v1/me
```

`dev/dev-token.py` runs the real authorization-code + PKCE flow for a dev user and prints the
access token. [teamcraft.example.toml](teamcraft.example.toml) documents every option; each can be
overridden by a `TEAMCRAFT_<SECTION>__<KEY>` environment variable.

### API

REST under `/api/v1` (OpenAPI document at `/api/v1/openapi.json`, generated from the handlers) and the realtime
WebSocket `/api/v1/gateway` ([docs/gateway.md](docs/gateway.md)). Messages are opaque ciphertext blobs the
server stores and fans out; it never sees plaintext. Permissions are decided in one place,
`teamcraft_proto::is_allowed` (PLAN.md §13).

E2EE support (milestone 2): identity keys with OIDC attestation, device certificates, MLS key packages
(atomic claiming), the MLS delivery queue with first-commit-wins epochs, versioned key bag storage, push
registration, the device-linking relay and presigned attachment upload/download. The server stores and
orders opaque bytes; it makes no trust decisions. Attachments need the `[storage]` section (the dev
Garage from `./dev/init-garage.sh` works as configured in `teamcraft.example.toml`).

Deprovisioning: Keycloak ends sessions through back-channel logout (`POST /api/v1/auth/backchannel-logout`,
registered at the `teamcraft` client in the dev realm; Keycloak reaches the host as `host.docker.internal:8081`),
and `[oidc.sync]` polls the admin API with the service account (disabled users, role changes). Enable it with
`TEAMCRAFT_OIDC__SYNC__IS_ENABLED=true TEAMCRAFT_OIDC__SYNC__CLIENT_SECRET=teamcraft-server-dev-secret`.

Push: messages wake devices with an encrypted payload sealed with the device's push key (e2ee.md §7). Web Push
(VAPID, RFC 8291) needs `[push] vapid_private_key`; APNs (`[push.apns]`), FCM (`[push.fcm]`) and UnifiedPush are implemented
behind the same trait and on once configured (docs/operations.md). Routing honours mute, mentions, do-not-disturb and active devices.

### Tests against the whole stack

`scripts/e2e.sh` starts the dev stack, builds the server, SFU and bridge and runs the end-to-end suite
(real clients, calls, meetings with mail, the web client in headless Chromium): see
[tests/e2e/README.md](tests/e2e/README.md).

### 3. Checks before committing

```sh
cargo fmt --all
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo deny check
```

`--all-features` includes the `integration` tests of `teamcraft-db` and `teamcraft-server` (REST and gateway
against the real router). They create throwaway databases on the server named by `DATABASE_URL` and skip
without it:

```sh
export DATABASE_URL=postgres://teamcraft:teamcraft-dev-only@127.0.0.1:5432/teamcraft
```

Plain `cargo test --workspace` runs without any services.

### Changing SQL

SQL lives only in `crates/teamcraft-db` and is checked at compile time. The offline query data in
`.sqlx/` is committed, so builds work without a database. After changing a query or adding a
migration (migrations are forward-only and never edited after merge):

```sh
export DATABASE_URL=postgres://teamcraft:teamcraft-dev-only@127.0.0.1:5432/teamcraft
sqlx migrate run --source crates/teamcraft-db/migrations
cargo sqlx prepare --workspace -- -p teamcraft-db -p teamcraft-server --all-targets --all-features
```

## License

TeamCraft is licensed under the GNU Affero General Public License v3.0 or later, see
[LICENSE](LICENSE). Third-party material is listed in [NOTICE](NOTICE). Security reports:
[SECURITY.md](SECURITY.md). Contributing: [CONTRIBUTING.md](CONTRIBUTING.md), [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md).
