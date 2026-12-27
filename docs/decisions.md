# Decisions

Each entry records what was chosen and why. [Architecture](architecture.md) describes what exists; this file
explains how it got that way.

Strig, the authorization and audit library Hephaestus builds on, was called Themis up to version 0.5. Older
commits, issues and pull requests use the old name.

Section numbers are stable: other documents link to them. Where the history produced a repeated number, the
later entry carries a `b` suffix (12b, 15b, 18b).

## 1. Workspace with four crates

`api`, `core`, `daemon` and `cli`, edition 2024, MSRV 1.93 in `rust-toolchain.toml`. The five units that
followed touch different crates and rarely collide. `core` depends on `api` because the view types (app,
audit, grants) are the contract, and duplicating them would make no sense.

## 2. App model and disk layout

App names are validated by a closed regex, versions are typed, and paths are built only from those values and
checked inside the canonical root. This closes path traversal at the source instead of filtering at the edge.
The `env` file is created with mode 0600.

## 3. State in SQLite

`rusqlite` with bundled SQLite, WAL mode, foreign keys on, and migrations versioned inside the binary. One file
and no extra service, which suits a small VPS. Time is stored as an INTEGER in UTC milliseconds, with an
injectable clock (`Clock`) so tests do not depend on wall time.

## 4. Audit

The mechanism is Strig's (level `forensic`, `audit::verify_chain`, `Auditor::resume_chain`), with an
`AuditSink` on top of Hephaestus's SQLite. Grant changes, denials and operations therefore share one trail.

Strig's `AuditAction` has no Hephaestus operations (start, stop, create app). Instead of writing a second
chain, each operation becomes a `decision` record whose meta is
`{interface, op, request_id, params, result, duration_ms}`, and `Operation` in `core::audit` names the
operation. The API and verify expose that field as `operation`. If Strig gains an action of its own for
operations, the change stays local to the sink. Secrets are redacted from the parameters before they are
written. The `Db` is never locked while calling the `Auditor`, because the sink takes the same lock.

## 5. systemd driver behind a trait

`core` defines the trait and generates the unit (dedicated user, `MemoryMax`, `CPUQuota`,
`ProtectSystem=strict`, `NoNewPrivileges`, `PrivateTmp`, `EnvironmentFile`); tests use a fake driver. `daemon`
implements the trait over D-Bus (`zbus`), with one connection per operation and a timeout per call, and reads
memory and CPU from the unit's cgroup. One connection per operation avoids stale state if systemd restarts.

## 6. API on a unix socket and on loopback HTTP

The socket is 0600, and each other uid in `socket_allowed_uids` gets its own entry in a POSIX access list: a group or a
wider mode would let in people that nobody listed. The uid of each connection comes from `SO_PEERCRED`, and only uids
in `socket_allowed_uids` get in. HTTP
listens only on `127.0.0.1`, with a Bearer token whose SHA-256 is in the config; a token never becomes a `cli:`
actor. With no tokens configured, only `/v1/health` answers. Errors use a stable code from an enum in `api`. A
body cap and a timeout apply to every route.

A request timeout does not cancel a `spawn_blocking` that has already started: the operation finishes and is
audited, even if the client already received the timeout error.

The `tokio` runtime has one thread and at most five blocking threads, to keep idle RSS low.

## 7. Typed config

TOML is read once at startup with `deny_unknown_fields`. The whole config is validated before any resource is
opened, and each message names the field and says what to do. An unknown field is an error, so a typo does not
become a silent default.

## 8. The daemon's own unit

It runs as root, because it creates users and installs units. Hardening is whatever fits that:

- `ProtectSystem=strict` with `ReadWritePaths` for what the daemon writes: `/etc` (because `useradd` creates
  lock files and replaces `passwd` and `shadow` by renaming), `/srv/apps`, state and runtime.
- `NoNewPrivileges`, `PrivateTmp`, `MemoryMax=64M` and a restricted set of address families.
- `ProtectControlGroups` stays off, because the daemon reads the units' cgroups.
- There is no `User=root` line. With it, systemd 255 and later start this unit without `CAP_SETUID`, and migrations
  cannot switch to the app's user.

## 9. CI

`ci.yml` runs on pull requests and on pushes to `main`. Without the push, `rust-cache` never has a `main`
cache and every PR builds from scratch. `concurrency` cancels the previous run on the same ref. It has one job:
`fmt --check`, `clippy -D warnings` and `test`, the last two with `--locked`.

`release.yml` runs on `v*` tags and on `workflow_dispatch`, which builds binaries from any branch on demand.
Each musl target builds on a runner of its own architecture (`ubuntu-latest` and `ubuntu-24.04-arm`) with
`musl-tools`, without cross-compiling, and publishes the `hephaestus-<target>` artifact with `SHA256SUMS`. On a
tag, one job checks that the tag matches the workspace version and creates the GitHub release with the
binaries.

## 10. Docs

- **Two kinds of page.** [Architecture](architecture.md) describes what exists; this file records why.
- **English first.** The repository and `docs/` are written in English. So are the CLI, the panel, the API
  messages and the MCP tools, by default. Both versions of a text sit side by side in the code
  (`crates/api/src/lang.rs`), so a new message cannot exist in one language only. The language belongs to the
  process: the daemon's config or the CLI's option. Logs are in English only. Older code comments are still in
  Portuguese and change when the code around them does.

## 11. Authorization with Strig

There is no engine of our own: the permission model is Strig's. Routes decide through the `Engine` before
loading the resource. A resource out of reach answers as nonexistent, with a body identical to that of an app
that does not exist, so names do not leak. A decision that cannot be evaluated denies.

- **Subjects** are the audit actors. Roles are `admin`, `operator` and `reader` (`operador` and `leitor` up to 0.2; the old names
  are still accepted as input, and migration 18 renames the stored ones). `cli:root`
  becomes `admin` exactly once, recorded in the `bootstrapped` meta.
- **Permissions per route:**
  - `POST /v1/apps` requires `app.create` on `system:hephaestus`.
  - `/v1/audit` requires `audit.read`.
  - `/v1/audit/verify` requires `audit.verify` (admin only: a reader can read the trail but cannot verify it).
  - `GET /v1/grants` requires `system.grants.read`; `POST /v1/grants` requires `system.grants.manage`.
  - `/v1/whoami` only needs authentication, and `/v1/health` needs nothing.
- **Grants and roles** live in SQLite and change only through Strig's `Governance`, which prevents ending up
  with no `admin`.
- **Assigning and revoking a role** go through `Mutation::AssignRole` and `RevokeRole` in the same
  `Governance`, with `CatalogConformance`, `RequirePermission`, `NoLockout` (the last `admin` keeps the role,
  even from themself) and the `role_assign`/`role_revoke` audit records, refusals included.
- **Self-management.** Strig's `NoSelfManagement` also refuses to change any grant that applies to the actor.
  Because `admin` inherits `operator` and `reader`, an admin could not touch those roles' grants. Hephaestus
  uses an invariant of its own, `NoSelfRoleChange`, which refuses only changes to the actor's own roles and
  matches `Mutation` exhaustively: a new variant in Strig breaks the build instead of passing unchecked.
- **Dependency.** Strig comes from the published `strig` crate. Role governance was not tagged yet when it was
  first adopted, so the workspace pinned a commit; the pin is gone now that a release carries it.

## 12. Env and app logs

- **Logs through a `journalctl` subprocess**, not a library. This avoids libsystemd and C code, which would
  break the musl build for aarch64. It reads with `-o json` and caps the lines per request.
- **Follow over SSE, capped at 3 followers** per daemon and 2 per caller (a peer host is one caller), so a forgotten client cannot exhaust processes and
  memory. The subprocess dies when the client disconnects.
- **Env:** `GET` returns only names; `PUT` writes values. The file is rewritten atomically (0600 temp file and
  `rename`) under a `WRITE_LOCK`, and variables Hephaestus does not manage, such as `DATABASE_URL`, are kept.
  The `app.env.set` audit record holds only the names.
- **Audit filters run in the client** over the server's pages, so the API does not grow a query engine. There
  is a cap of 500 pages; when it is hit, the command fails instead of truncating silently.
- **Exit codes** are in [CLI](cli.md). The CLI maps the stable code in the body, and the HTTP status is only a
  fallback.

## 12b. MCP server

Tools for agents that have no path of their own to the `Manager`. Each tool becomes a call to the `/v1`
routes, so authorization, the 404 for hidden apps and auditing are the same as on the other interfaces.

- **Actor.** Over stdio (`hephaestus mcp`) the gateway talks through the unix socket and the actor is the
  socket's (`cli:`). Over HTTP (`/mcp`) the actor is `mcp:<token-name>`; a panel token gets 403 on `/mcp`.
- **Confirmation.** `stop_app` and `restart_app` require `confirm` equal to the app name. Without it,
  the agent gets a tool error. Over HTTP, the MCP also calls `POST /v1/mcp/refusals`, which records the refusal
  with the attempted operation and `result` `invalid_request` (there is no `Operation` of its own for a refusal).
  Over stdio nothing is recorded: that route only takes an `mcp:` actor.
- **Stateless.** The HTTP transport keeps no session (`NeverSessionManager`, JSON responses). Each request is
  independent and authenticated by its Bearer token.
- **`list_audit` filters** (`actor`, `operation`, `outcome`) apply to the returned page; the API only has
  `limit` and `before_id`.
- **Out of scope for this delivery.** `env`, `logs`, `releases`, `rollback`, `deploy` and `restore` did not
  become tools because the matching CLI commands did not exist yet.

## 13. Adjustments from the VPS trial

Measured on a 1 GB x86_64 VPS with a large journal and a slow disk.

- **Logs.** `journalctl --lines=3` took 12 to 20 s (11.8 s even with `--since=-1h`) and blew the 10 s cap.
  Reads without `follow` now use `--reverse --lines=N`: journalctl reads from the end and stops once it has the
  lines, instead of scanning the journal from the start. `read_logs` undoes the reversal, so the page comes
  out in chronological order. The time cap became `[logs] read_timeout_secs` (default 30, range 1 to 120). The
  HTTP request cap rises with it (`max(request_timeout_secs, read_timeout_secs + 5)`); otherwise it would cut
  the read short. The arguments have a unit test (`journalctl_args`). The time gain was reasoned from the
  measurement above and still has to be confirmed on the VPS.
- **Follow** is a single `journalctl --follow --lines=N` per follower: it reads the tail once and then only
  receives what arrives, without rereading the journal. It does not need `--cursor`.
- **Memory in use** shows in KB below 1 MB, in MB with one decimal (comma) below 10 MB, and in whole MB from
  there on, always truncated. The API stays in bytes.
- **Race after deploy and rollback.** `RestartUnit` answers when the job is queued. Until the old process dies,
  the unit stays `active` and the port answers with the old release, so an "ok" health could come from the
  process that was on its way out. Before restarting, the daemon records `ActiveEnterTimestamp`. Afterwards it
  moves on to the health check only when the unit is `active` with a later timestamp (the new instance), capped
  at 30 s. A supervisor that does not report the timestamp keeps the previous behavior. This applies to manual
  and automatic rollback too.

## 14. Second VPS trial round

After the previous round, `hephaestus logs ola --lines 3` still answered "the daemon did not answer in time"
at 10 s, and `restart` and `deploy` still left the app port refusing connections for a moment.

- **Client cap for logs.** The CLI and the MCP gateway cut the read at 10 s and 20 s, before the daemon's
  `[logs] read_timeout_secs` (up to 120 s, plus 5 s of request margin). Log reads without `follow` now wait
  130 s (`get_logs` in the CLI; `ApiRequest::timeout` in the MCP). The value is fixed rather than read from the
  daemon: it is the top of the accepted range, so the error the user sees is the daemon's. Other calls keep
  their earlier deadlines.
- **journalctl filter.** It is now `_SYSTEMD_UNIT=<unit>`, a field match that journald resolves through its
  index, instead of `--unit=`. `--unit` also matches PID 1 messages about the unit (start, stop, failure),
  which forces journalctl to look at more fields and returns lines that do not belong to the app. The effect
  on time still has to be confirmed on the VPS.
- **No default `--since` window.** We do not apply 24 h when only `lines` is requested: an app that has been
  quiet for more than a day would return nothing, which is worse than slow. If the VPS measurement shows the
  field match is not enough, the window comes in as a configurable value in `[logs]`.
- **App port after `restart` and deploy.** The unit is `active` before the app opens its port. After waiting
  for the new instance (`ActiveEnterTimestamp`), `restart` and the health check of deploy and rollback
  without a `health_url` wait for the port to accept a TCP connection on 127.0.0.1, capped at 30 s
  (`Manager::with_port_wait`). On `restart`, hitting the cap answers `systemd_unavailable`; on deploy it
  becomes a health failure and triggers rollback; on automatic rollback it only logs a warning. With a
  `health_url`, health stays the HTTP probe, which already runs only after the new instance is up. A `Manager`
  without `with_port_wait` does not wait (useful in tests); the daemon always turns it on.
- **Operations.** Cap the journal size with `SystemMaxUse=` in `/etc/systemd/journald.conf` (for example
  `SystemMaxUse=200M`) and run `systemctl restart systemd-journald`; then
  `journalctl --vacuum-size=200M` trims what already exists. A smaller journal makes every read faster.

## 15. End-to-end test on GitHub

- **Runner with systemd and root** (`ubuntu-24.04`): the e2e installs the binary, the package unit, and real
  Postgres 16 and Caddy, in place of the manual VPS trial. Details in [E2E](e2e.md).
- **Native gnu binary** instead of musl. It builds without `musl-tools`, and static linking buys nothing on a
  throwaway runner.
- **Test releases are three binaries** from the same source, with the version and a delay compiled in
  (`E2E_VERSAO`, `E2E_ESPERA_SEGUNDOS`). The HTTP body proves which release is live, and the slow variant
  proves that deploy and restart only return once the port is open.
- **No curl retry** in the restart and deploy steps: the assertion is "200 on the first attempt".

## 16. App removal and start limit

- **Removal in four layers** (API, core, CLI, MCP; the panel is left out). `DELETE /v1/apps/{name}` requires
  `confirm` equal to the name, like the database restore, and goes through Strig and the audit trail
  (`app.remove`). The CLI refuses without `--confirm` before talking to the daemon.
- **Permission `app.create`, not `app.manage`.** The operator has `app.manage` (start/stop/restart) and should
  not delete apps. Creating and removing are the same lifecycle and stay with the admin. A new permission would
  have forced a rewrite of the grants seeded in existing installations.
- **The database does not go by default.** Deleting data is a different decision from deleting the service.
  Only `drop_database` removes the database and its role, and before that the daemon takes a final backup (if
  the external copy fails, it only warns). Without the database service, a request with `drop_database` fails
  before taking anything down.
- **App row last.** The removal order leaves the SQLite record for the end. If something stops midway, the app
  is still listed and the same call finishes the job. Each step tolerates "already removed".
- **`app:<name>` grants leave with the app.** The grants table has no key to the apps table, so without this
  anyone recreating an app with the same name would inherit old permissions. Removal deletes those grants one
  by one through Governance (actor `system`, recorded in the trail), idempotently and before the app row.
  People's roles and global grants are untouched. This was the owner's decision, under the `app.create`
  permission.
- **With `drop_database`, the app stops before the database drops.** The order is: stop the unit (waiting for
  it to finish), final backup, drop the database, and only then remove the unit. A unit that has already left
  systemd counts as stopped, which makes removal repeatable.
- **`reset-failed` before start/restart.** A burst of restarts leaves the unit in `start-limit-hit`; without
  clearing it, the next restart failed and the message said "the daemon did not answer". The daemon now clears
  the counter first and, if systemd still refuses, returns `start_limit_hit` (409, code 14 in the CLI),
  distinct from the timeout.
- **`StartLimitIntervalSec=10` and `StartLimitBurst=5` written into generated units.** They are systemd's
  defaults; writing them out removes the dependency on the host's `DefaultStartLimit*`, which varies between
  distributions. We did not loosen the limit: it protects the host from an app in a crash loop. Units already
  installed get the lines only when regenerated (next deploy or config change); until then the host defaults
  apply.
- **`env set --restart` uses the same wait as `restart` and deploy** (new instance plus open port, same cap),
  instead of returning as soon as systemd accepts the job.

## 15b. Migrating a Docker Compose app

Product gaps that blocked moving the app off the `vps-b` VPS. The walkthrough is in [Migration](migration.md).

- **Dynamic glibc.** Deploy checks only the ELF header (class, endianness, type, machine), so a dynamic glibc
  binary passes. The unit restricts neither the loader nor `/usr`: `ProtectSystem=strict` leaves the system
  readable. A Debian 12 binary (glibc 2.36, symbols up to `GLIBC_2.34`) runs on Ubuntu 24.04 (2.39), because
  glibc is forward compatible. `30-app.sh` compares the binary's highest `GLIBC_x.y` with the host's and
  refuses if the host is older.
- **Aliases.** An `app_aliases` table (migration 5, unique `domain`) instead of a list in the `domain` field,
  so the database guarantees uniqueness. Uniqueness against primary domains is checked in code, with a trigger
  that rejects an alias equal to a primary. The Caddy route stays one per app, with every host in
  `match.host`; `CaddyAdmin::set_route` now takes the list (the first is the primary). An alias requires the
  primary (without it there is no route); `domain unset` removes both; the cap is 8. Audited operations:
  `app.alias_add` and `app.alias_remove`.
- **Response headers per domain.** A `domain_headers` table (migration 14, key `(app, host, name)`) instead of
  JSON on the app: the database guarantees uniqueness and prunes when a host leaves (`replace_hosts`). The list
  of names is closed in code (`headers.rs`), because a wrong security header on a public route costs more than
  flexibility is worth; widening the list is a reviewed code change. The route stays one per app: `route_json`
  puts a `headers` `subroute` per host before the `reverse_proxy`, so scale balancing does not change. New
  errors `header_not_allowed` and `header_value_invalid` (400). Audited operations: `app.header_set` and
  `app.header_unset`.
- **Persistent data.** `<app>/data`, 0750, owned by `hph-<app>` (`UserProvisioner::own_dir`, with a default that
  does nothing for the test doubles), outside `releases/`. The unit gains `ReadWritePaths`,
  `HEPHAESTUS_DATA_DIR` and `HOME` (the system user's `HOME` does not exist and `ProtectHome` would hide it; Go,
  for one, needs a home for its cache). `EnvironmentFile` values win over `Environment=`, so the app can
  override them.
- **Working directory per app.** The migrated app opens `./files` and `./logs` relative to the cwd and has no
  path variable. Instead of symlinks inside each release, `workdir_data` (a migration 6 column,
  `--workdir-data`) switches `WorkingDirectory` from `current/` to `data/` and creates `data/files` and
  `data/logs`; `ExecStart` stays absolute into the release. The default does not change.
- **PATH and runtimes.** No new product feature: `PATH` and the runtimes' path variables go in through the
  app's env (`env import`/`env set`). Runtimes live in `/opt/hephaestus-runtimes`, readable under
  `ProtectSystem=strict`; the container's `/root/.wasmtime` would not work, because `ProtectHome=true` hides
  `/root`.
- **`env import`.** Reads the file in the CLI and uses the existing `PUT /env`, in batches of 100 (the daemon
  accepts 128 per request). No new endpoint and no new contract. Editing from the panel is left for
  `env-painel`.

## 17. Continuous app health

- **A subsystem of its own.** The availability check does not touch the metrics sampler (`metric_samples`, the
  per-minute health of the Metrics tab). It has `health_*` tables (migration 7, reversible; `down` loses the
  history) and its own loop in the daemon.
- **Hourly aggregate.** Each check updates one aggregate per hour (`health_hourly`). Raw checks are kept 48 h;
  aggregates and transitions are kept 30 d. Availability is `ok / checks` over the aggregates, so resolution
  is 1 h and the window is aligned to the hour. Disk cost does not grow over time.
- **Failure threshold.** An app becomes `unhealthy` only after `failure_threshold` consecutive failures
  (default 2); one success returns it to `healthy` immediately. A single failure creates no incident.
- **A stopped app is not an outage.** A desired state of stopped becomes `stopped`: it is not checked and does
  not count toward the percentage.
- **Read-only, no new permission.** The routes reuse `app.read`; they change no state, so they produce no
  audit records.
- **Probe.** HTTP GET on the deploy's `health_url` (2xx = ok); without a `health_url`, a TCP connection to the
  app's port. A URL on the port of either slot follows the app to the slot in use. One on any other port is not
  probed: the answer of another process would count as the app's.

## 18. Daemon observability

- **Its own permission.** `system.read` (admin, operator, reader); seed revision 2, which applies by itself on
  existing installations.
- **Its own series.** `daemon_samples`, one per minute, 7-day retention, separate from `metric_samples`.
- **Watchdog without a crate.** `sd_notify` written by hand on the datagram socket: it is three messages, and
  it avoids a dependency.
- **Spike.** The cause was the panel's argon2 (a dummy hash at startup and simultaneous logins). It now hashes
  one at a time and uses no dummy. Details in [Daemon](daemon.md).

## 18b. Event timeline

- **Its own tables.** `app_events` (migration 9, reversible; `down` loses the history) and `event_cursors`,
  holding each app's last read, so the sampler can compare state, `NRestarts` and `oom_kill` between samples.
- **Two points of origin.** Events from actions are born where the action is audited and keep the `audit_id`;
  observed ones are born in the sampler. Idempotent by (app, type, instant/ref).
- **Explicit retention.** 30 days, configurable in `[events] retention_days` (1 to 365); pruned on every
  sample.
- **Read-only, no new permission.** The routes reuse `app.read`; the feed and the summary return only apps the
  caller can read.
- **Shape, not only color.** In the panel each type has a shape, a glyph and a label. Free-form detail appears
  only in escaped HTML lists, never in the SVG.
- **Additive contract.** The type enum only grows (`non_exhaustive`).
- **Memory peak.** `hephaestus status` showed a peak lower than current use. The peak now never falls below
  the current reading ([Daemon](daemon.md)).

## 19. Deploy pulled from GitHub Releases

- **Outbound TLS: rustls.** The project had no outbound client. `ureq` with `rustls` (no OpenSSL) builds
  statically on musl and is synchronous, like the rest of the core. Redirects are followed by hand, up to 3
  times and only to the allowed hosts; the client never follows on its own.
- **Signature: `minisign-verify`.** A small crate that only verifies (it cannot generate keys), in the format
  `minisign` and `rsign2` produce. The key is optional per app; with it, a missing or wrong signature refuses
  the deploy.
- **Webhook: `hmac` + `subtle`.** HMAC-SHA256 over the raw body and a constant-time comparison. The secret is
  per app, in a 0600 file.
- **The webhook decides access with an Override, not a Strig grant.** The signed secret is the credential and
  the configured repo is the scope. The `Manager` builds an `Allow` decision with the
  `hephaestus-github-webhook` override for `app.deploy` on that app, and the trail records the actor
  `github:<repo>`. Creating a role per repository just for this would spread state around for no gain.
- **No new permission.** Pulling and listing remote releases reuse `app.deploy` (the `reader` can do neither).
- **Idempotency in SQLite.** `webhook_deliveries` (migration 10, reversible) keeps the delivery id for 7 days
  and up to 5000 rows; a delivery that failed can be redelivered.
- **Timeouts.** `github_api_timeout_secs` applies per API call and `github_download_timeout_secs` per
  download. With a GitHub source configured, the effective request timeout rises to at least the download
  timeout plus 60 s (only on the deploy routes, which have `deploy_request_timeout_secs`; the configured value
  counts only if it is larger).

## 20. Env history

- **One version per change.** `set`, `unset`, `import`, `rollback` and `provision` (the database that injects
  `DATABASE_URL`) each write a row to `env_versions` (migration 11, reversible; `down` loses the history, not
  the `env` in use). Each row has a UTC instant, actor, interface, source and a names-only diff. At startup,
  every app without history gets a `baseline` version from the current `env`; repeating it does nothing.
- **"Changed" without showing the value.** Each version stores, per name, an HMAC-SHA256 fingerprint of the
  value, and the diff compares fingerprints. Same value under the same name is not a change.
- **Cipher: `chacha20poly1305` (XChaCha20-Poly1305).** A RustCrypto crate, small and `no_std`, with a
  published external review. The 192-bit nonce is drawn at random per version with no practical collision
  risk; AES-GCM, with 96 bits, would need a counter. We rejected AES-GCM for that reason and because we do not
  want to depend on a CPU instruction. The same master key yields, by HMAC with distinct labels, the cipher
  subkey and the fingerprint subkey.
- **Key in a 0600 file**, at `[env_history] key_file` (default `/var/lib/hephaestus/env-history.key`), created
  on first startup. A file with the wrong mode or odd contents makes the daemon refuse to start. The key does
  not leave through the API, the log or the audit trail.
- **Explicit retention:** `[env_history] retention_versions` (1 to 500, default 50 per app). Pruning runs on
  write; removing the app deletes its history (cascading foreign key).
- **Rolling back does not rewrite.** Rollback reads the target version's values and writes a new version with
  source `rollback` (carrying `restored_from`). It uses `app.env`, is audited (`app.env.rollback`), emits
  `env_changed` and, with `--restart`, restarts. No new permission.
- **A failure writing the file undoes the version** (`discard`): history does not record what did not happen.
- **Additive contract:** three new routes (`/env/history`, `/env/diff`, `/env/rollback`), three MCP tools and
  the Versions section of the Environment tab.

## 21. Multiple VPSs

- **Transport: HTTPS through Caddy, route `/peer/*`.** The peer VPS's Caddy forwards `/peer/*` to
  `127.0.0.1:<http_port>` without stripping the prefix. The daemon serves `/peer/v1/*` with the same API as the
  authenticated `/v1` routes. SSH was left out: it needs an extra process and key, has no rate limit and no
  per-peer named token, and adds moving parts to a 1 GB VPS.
- **Its own token, never admin.** The route accepts only `[[tokens]]` with `kind = "peer"`, stored as `sha256`,
  with `role` `reader` (default) or `operator`. A panel or MCP token does not open `/peer/*`, and a peer token
  does not open `/v1`. With no peer token, the route does not exist.
- **Actor `peer:<token>/<user>`.** The user comes from the `x-hephaestus-origin-user` header and only adds to
  the actor in the audit trail; it grants nothing.
- **Limits on the peer.**
  - `peer_rate_per_minute` (default 600, 1 to 100000) is the bucket for whoever authenticated.
  - `peer_max_body_bytes` (default 64 KiB, 1 KiB to 1 MiB) caps the body.
  - A missing or invalid token has a bucket of its own, per source IP: 20 responses of 401 per minute, then
    the IP gets 429 (even with the right token) until the window turns over. A request holds a slot
    until its token is accepted, so a parallel burst does not get past the limit.
  - The IP is the socket's; when it comes from loopback (Caddy), the last `X-Forwarded-For` value counts.
  - Every excess returns 429 with `Retry-After`.
  - The guard remembers up to 4096 addresses; when full, the oldest window gives way. An IPv6 counts as its /64.
- **Conservative client.** No redirects; `timeout_secs` from 1 to 60 (default 5); a response of at most 8 MiB;
  and a token file with mode 0600 owned by the process user or root (uid by syscall; fails closed). The pin is
  `ca_file`: the client trusts only that PEM. `http` is valid only on loopback.
- **No cache and no replication.** Each screen queries the peer on the spot. `/hosts` queries peers with
  `Semaphore(4)`, and a peer that is down shows as unavailable without taking the page down.
- **Additive contract.** The `peer` crate, `Actor::Peer` in core, `RateLimited` in the API, a host selector in
  the panel, `--host` and `peers list|status` in the CLI, and a `host` argument on the MCP stdio reads.

## 22. Instances

- **Instance 0 untouched, template only for the extras.** An app with one instance keeps its unit; the
  migration to the template happens per extra instance, without taking down what is running.
- **Safe ordering.** Scale up: start, wait for the port, then Caddy. Scale down: Caddy, then stop. A route
  swapped with `PATCH` before `POST`.
- **Total memory ceiling** (`memory_ceiling_mb`) refuses to scale beyond what fits on the VPS.
- **Aggregated metrics series.** Keeping history per instance would multiply SQLite; the detail is live only.
- **Additive contract.** `instances` in `AppView`, the `scale` route, the `app.scale` permission and the
  `scale_app` tool.

## 23. Deploy without downtime

- **Blue/green only with one instance.** With several, the sequential deploy (#27) already keeps instances up.
- **Return to the official port (superseded by §25).** The new release starts on a temporary port and takes
  the route; then the official unit restarts onto it, the route goes back to `apps.port`, and the candidate
  stops. Rejected alternative: leaving the app on the temporary port, which changes the port for anything that
  depends on it (firewall, `health_url`, other services). The cost of the choice: two drains and one more
  restart, all while the user is served by the release that is still up.
- **Atomic swap with `PATCH` on the `@id`.** Never remove and create: there is no instant without a route. The
  same applies to `domain set`: the new route exists before the old one leaves, and the database returns to the
  previous value if Caddy refuses.
- **Memory checked first.** The window adds up two `MemoryMax` values. If `memory_ceiling_mb` cannot hold
  them, the deploy falls back to a restart and the result says why (`notice`), with the key. The default stays at
  640 MiB: the same ceiling limits `scale`, and a higher one would let a 1 GB server reserve more than it has.
- **Strategy per app, no new permission.** `deploy.strategy` gains a choice through the API, CLI, MCP and
  panel (table `app_deploy_options`, migration 15), with `app.read` to read and `app.deploy` to change. The
  default is `blue_green` with a `health_url`, otherwise `restart`.
- **Additive contract.** `strategy` and `notice` in the deploy result, three event types (`deploy_staged`,
  `deploy_switched`, `deploy_drained`), and the `deploy-strategy` route.

## 24. Declarative config

- **One file per app; an absent field is unmanaged.** `hephaestus.toml` does not try to own the whole host:
  `apply` touches only what the file says. Rejected alternative: a file with several apps, which mixes
  permissions and lets one error stop the fleet.
- **No parallel path.** `plan` and `apply` reuse the core operations (create, scale, domain, aliases, headers,
  strategy). The permission is the operation's, step by step, and there is no `app.apply`: a role that cannot
  scale cannot scale through a file either.
- **Stop at the first error, no rollback.** What was applied stays, and running again converges. Undoing midway
  would leave the app in a state nobody asked for.
- **Confirmation for what takes something down.** Removed instances, domains, aliases and headers require
  `--yes`/`confirm`. The database is never removed by file.
- **A field with no operation is visible, not hidden.** `plan` lists it with `applicable: false` and the
  reason; `apply` skips it and says so. Per-app limits, `health_url`, `drain_secs` and the GitHub source are
  left for a unit of their own, with audited operations.
- **CLI contract.** `plan` exits **17** when there is a difference. It was 2, which collides with clap's
  "invalid usage"; 3, which the orchestrator suggested, is already "daemon unreachable", and a code never
  changes meaning. `plan` prints no error message. A local file error exits 1; an incomplete `apply` exits 16;
  an `apply` that skipped a non-applicable field exits **18**. Decided with the owner. The full table is in
  [CLI](cli.md).
- **Audit of an `apply` that fails.** The report comes back with `audit_failed: true` and the applied steps,
  instead of an error that hides them; each step was already audited by its own operation.
  `declarative.apply` cites the steps' permissions in `permissions`.
- **Never a secret in the file.** Env goes by name only, in `plan` and `export`; the trail keeps counts and
  field names.

## 25. Full zero downtime (slots)

- **Alternating slots `a`/`b`, no second restart.** The new release starts on the stopped slot, the route
  switches to it, and it becomes the active one (`apps.port` follows). Rejected alternative (§23): moving the
  new release back to the official port with an extra restart, which cut streams again and added two drains.
  The cost of the choice: the app's port changes on every switch, so anything that depends on it should use the
  domain (the route) or read `apps.port`.
- **Table `app_slots`** (migration 16): active slot and `standby_port`. Slot `a` is the app's unit; `b` is
  `-b`.
- **`current` changes only on confirmation**, after the route switch and the watch. A failure before that
  leaves the route, `current`, the slot and the old unit intact (a nit from the review of #29).
- **Same flow in deploy, rollback, restart and env.** Only the target release changes. The default stays
  automatic (`blue_green` with a `health_url`, otherwise `restart`), unlike what issue #20 proposed; the
  owner's decision.
- **Draining by `SIGTERM` and a deadline.** `TimeoutStopSec` = `drain_secs` + 2 s, `KillSignal=SIGTERM`.
  Connections are counted in `/proc/net/tcp{,6}` by port, with no Caddy metrics and no extra process. Cut
  connections = the last sample if the deadline passed. WebSocket closes with 1001 and SSE announces and
  closes: that is the app's contract, in [Deploy](deploy.md).
- **Accepted limit: synchronous draining.** It runs under the app's lock, so there is no "immediate rollback
  with the old one alive". The next rollback is another slot cycle. Rejected alternative: draining in a
  detached task, which would require releasing the lock and handling two concurrent switches.
- **Audit per stage** (`params["stages"]`) and `effective`/`reason` on the strategy, both additive.

## Limits and deploy options by declaration (ev10, part 3)

- **Permission `app.limits`, `admin` only** (Strig seed 4). Changing `MemoryMax` and `CPUQuota` rewrites the
  unit and restarts the app, and the memory ceiling protects the 1 GB VPS. `operator` scales and restarts but
  does not raise the ceiling.
- **`app.limits.set` restarts through the deploy flow** (blue/green when it applies), not through a direct
  `systemctl restart`.
- **Override in SQLite** (migration 17, `app_deploy_overrides`): `health_url`, `drain_secs` and the GitHub
  source's repo, pattern and checksums. SQLite wins over `config.toml`, like the strategy. The token, the
  webhook secret and the minisign key never enter the database: the override swaps only the source and
  inherits the secrets from the file. The token is inherited only for the repository that the file names, because
  whoever can change the options must not choose where it is sent.
- **A stored `health_url` turns on blue/green**, and the health monitor consults it before the file.
- **`DeployOption` is exhaustive** (no `#[non_exhaustive]`): a new field breaks the build of whoever handles
  it, instead of falling into a generic arm.

## Wave 5 debts (ev10, parts 5c and 6)

- **Per-app deploy queue, in the daemon's memory.** FIFO with tickets, a wait of `queue_wait_secs` (default 60)
  and `queue_max` waiting (default 4). Only upload, pull and rollback wait. Removing an app and changing
  instances still ask for the lock with no queue and get 409 (also when a queue already exists: whoever
  arrived first goes first). A full queue or an expired wait is 409 with the position in the message.
  Restarting the daemon empties the queue: the client retries.
- **A timeout of its own for deploy routes** (`deploy_request_timeout_secs`, default 120) instead of raising
  the one for all routes; the GitHub download margin applies only to them. It lives in the middleware, not in
  Caddy: Caddy does not cut the daemon's request.
- **Migration with the app's account.** The daemon reads uid and gid from passwd and calls `setgid` and
  `setuid` in the child. Failing to resolve the user discards the new release, like a migration failure.
- **The wait after the route switch is the watch, not a blind sleep.** Within `switch_watch_secs` the daemon
  probes the new slot's health at every step and undoes the switch on the first failure;
  `switch_watch_secs = 0` turns the wait off. The old slot's `SIGTERM` goes out only after confirmation, with
  no extra pause.
- **`connections_cut` comes from the deadline's last sample.** Sampling shortens the step so that one sample
  lands 100 ms before the end; after the unit stops, the count would always be zero.
- **The actor on rollback and restart events** comes from the `Caller`, as in deploy; before, it was `None`.
- **New instance ports under the same lock as the stopped slot.** `scale_up` holds `staging_ports` from
  reading the ports in use until it writes them, so another app's blue/green does not reserve the same one.
