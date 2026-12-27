# Architecture

Hephaestus is a Rust binary (`hephaestus`) that manages Rust apps (an HTTP API plus PostgreSQL) on a small
VPS, without Docker. This page covers the core: what each crate does, the path a mutation takes to the audit
trail, the on-disk layout, and how a new unit adds routes.

## Components

| Crate | Role |
| --- | --- |
| `crates/api` | The HTTP contract types (serde), versioned under `/v1`, and the enum of stable error codes. |
| `crates/core` | Domain and rules: app model, on-disk layout, SQLite state, authorization, audit, the systemd driver behind a trait, and the `Manager` that ties them together. No HTTP framework. |
| `crates/daemon` | axum, config, authentication, router, unix socket and HTTP on `127.0.0.1`, and the systemd driver over D-Bus (`zbus`). |
| `crates/cli` | The `hephaestus` binary: it starts the daemon and has every command. See [cli.md](cli.md). |
| `crates/mcp` | The MCP tools, over stdio and HTTP. See [mcp.md](mcp.md). |
| `crates/painel` | The web panel. See [panel.md](panel.md). |
| `crates/peer` | The HTTPS client for another VPS. See [Multiple hosts](#multiple-hosts). |

`core` depends on `api`, because the view types live in the contract. `daemon` depends on both.

The runtime is a single-threaded `tokio` with at most five blocking threads. The `Manager` is synchronous
and runs inside `spawn_blocking`, because SQLite and systemd block.

Three more pieces sit next to the metrics sampler:

- **Availability check** (`daemon/health_monitor.rs`, rules in `core/availability`). See [health.md](health.md).
- **Event timeline** (`core/events`, table `app_events`, migration 9). It merges what Hephaestus does with
  what the sampler observes. See [events.md](events.md).
- **Self-sampling.** The daemon measures itself and notifies systemd (`sd_notify`). See [daemon.md](daemon.md).

## Entry points

| Entry point | Authentication | Actor |
| --- | --- | --- |
| Unix socket `/run/hephaestus/api.sock`, mode 0600, plus an access list with the other users of `socket_allowed_uids` | The daemon reads the client uid through `SO_PEERCRED` and accepts it only if it is in `socket_allowed_uids` (default: root). | `cli:<OS user>` |
| HTTP on `127.0.0.1:<http_port>` | `Authorization: Bearer`. The config file stores only the SHA-256 of each token, with a name and a kind (`panel`, `mcp` or `peer`; a `peer` token works only under `/peer/v1`). With no tokens configured, only `GET /v1/health` answers. | `panel:<name>` or `mcp:<name>`, never `cli:` |
| GitHub webhook `POST /v1/hooks/github/{app}` | HTTP listener only, outside the Bearer check. The HMAC signature of the body is the authentication. See [deploy.md](deploy.md). | `github:<repo>` |

Every route has a cap on request body size and on request time.

## Flow of a mutation

1. The middleware creates the request context (the id is generated on the server, never taken from the
   client) and authentication resolves the actor.
2. The handler only delegates: it calls the `Manager` with the actor and the already-typed parameters.
3. The `Manager` asks the Strig `Engine` whether the actor may perform the action on the resource, **before**
   loading the resource.
   - A resource outside the actor's scope answers as nonexistent: 404, with a body identical to that of an
     app that does not exist.
   - A denied action on a visible resource answers 403.
   - A decision that cannot be evaluated denies.
4. Once authorized, the `Manager` runs the operation (SQLite, disk, systemd).
5. The result (ok, or an error with a stable code) and the duration go into the audit trail. Denials and
   grant changes go into the same trail, through Strig's `AuditSink` over SQLite.

### Audit trail

The trail is append-only and hash-chained (SHA-256, Strig's `forensic` level).

- `GET /v1/audit/verify` rechecks the chain and reports any altered or removed row.
- `GET /v1/audit` accepts the additive filters `actor`, `operation` and `outcome` (exact match, up to 128
  characters). The filter runs in the SQL query over the record's JSON, so a page comes back full even when
  few rows match.

## Resources and permissions

| Resource | Permissions |
| --- | --- |
| `app:<name>` | read, manage, scale, limits, deploy, env, logs |
| `audit:log` | read, verify |
| `system:hephaestus` | read, create app, read and manage grants |

The initial roles:

| Role | Can |
| --- | --- |
| `admin` | Everything. |
| `operator` | What a reader can, plus manage, scale, deploy and logs. No env, no limits, no new apps, no grants. |
| `reader` | Read apps, the audit trail and the state of the daemon. No logs. |

`cli:root` becomes `admin` when the daemon first starts, once only. Grants and role assignments live in SQLite and change only
through Strig's `Governance`, which prevents the last `admin` from being removed.

## Instances

An app runs on 1 to `max_per_app` instances (`core/manager/instances.rs`). Instance 0 is the original unit;
the others come from the template `hephaestus-<app>@.service`. Extra ports live in `app_instances`
(migration 12) and the event cursor is per instance (migration 13). The app's state is the aggregate of its
instances, and Caddy balances across all of them. See [deploy.md](deploy.md).

## Blue/green deploy

For a single-instance app with a domain, `core/deploy/staged.rs`:

1. starts the new release as a temporary unit (`hephaestus-<app>-b.service`, or the usual one when `b` is active) on a port in the instance
   range;
2. checks its health;
3. switches the Caddy upstream with `PATCH`;
4. drains and stops the old one.

The pure planner (`deploy/blue_green.rs`) chooses between blue/green and a plain restart. The per-app choice
lives in `app_deploy_options` (migration 15). See [deploy.md](deploy.md).

## On-disk layout

```text
/srv/apps/<app>/
  releases/<version>/   one directory per release
  current               symlink to the active release
  env                   the app's variables, mode 0600
  data/                 the app's own files, kept between releases
  (env versions: table `env_versions` in SQLite, values encrypted; see decisions.md §20)
/var/lib/hephaestus/state.db   SQLite in WAL mode, migrations embedded in the binary
/etc/hephaestus/config.toml    config, read once at startup
/run/hephaestus/api.sock       the API socket
/etc/systemd/system/hephaestus-<app>.service   generated unit, one per app (see deploy.md for instances)
```

Every path is built from validated values (a name checked by a closed regex, a typed version) and verified
to sit inside the configured root.

## How a unit adds routes

The extension point is `crates/daemon/src/router.rs`. The module header has the same walkthrough.

1. Create `crates/daemon/src/routes/<unit>.rs` with `pub fn routes() -> Router<AppState>`. Each handler takes
   `Authed(caller)` and delegates to the `Manager`; the handler does not decide access.
2. Declare the module in `routes/mod.rs`.
3. Add a `.merge(routes::<unit>::routes())` line in `authenticated_routes`.
4. Put request and response types in `crates/api`, and new error codes in `ErrorCode`.
5. Add new permissions to the `core` catalog (validated at startup) and the new operation to `Operation` in
   `core::audit`. The enum only grows.

A route registered outside `authenticated_routes` has no authentication, but the `Authed` extractor answers
401 when there is no identity, so a registration mistake fails closed.

## Multiple hosts

`crates/peer` is the HTTPS client for another VPS. It implements the `Backend` trait that the panel and the
CLI use to talk to the local host or to a peer. The daemon serves `/peer/v1/*` to callers with a peer token
(`Actor::Peer`). Decisions and limits are in [decisions.md](decisions.md), section 21.
