# Deploy

This page covers the deploy cycle: upload a binary, install it as a release, switch `current`, check health,
roll back on its own if the new release does not come up, roll back by hand to another release, and attach a
domain. The operations are methods of the `Manager` (`crates/core/src/deploy/ops.rs`); the routes only
translate HTTP (`crates/daemon/src/routes/deploy.rs`).

## Routes

| Route | Permission | Response |
| --- | --- | --- |
| `GET /v1/apps/{name}/releases` | `app.read` | `ReleaseList`, newest first, with `current` marked, plus size and publisher. |
| `POST /v1/apps/{name}/releases` | `app.deploy` | `201` with `DeployReport`. |
| `POST /v1/apps/{name}/releases/pull` | `app.deploy` | `201` with `DeployReport`. Body `{ "release": "<tag>" }` or `"latest"`. See [Deploy pulled from GitHub Releases](#deploy-pulled-from-github-releases). |
| `GET /v1/apps/{name}/releases/remote` | `app.deploy` | `RemoteReleaseList`: the repository's latest releases, with the asset that fits this machine and `installed`. |
| `POST /v1/hooks/github/{name}` | HMAC signature | CI webhook. Exists only with a secret configured, and only on the HTTP listener. |
| `POST /v1/apps/{name}/rollback` | `app.deploy` | `200` with `DeployReport`. Body `{ "release": "<version>" }`; `null` goes back to the previous one. |
| `PUT /v1/apps/{name}/domain` | `app.manage` | `AppView`. Body `{ "domain": "<host>" }`. |
| `DELETE /v1/apps/{name}/domain` | `app.manage` | `AppView`. Also removes the aliases. |
| `POST /v1/apps/{name}/aliases` | `app.manage` | `AppView`. Body `{ "domain": "<host>" }`. |
| `DELETE /v1/apps/{name}/aliases/{host}` | `app.manage` | `AppView`. |
| `GET /v1/apps/{name}/headers` | `app.read` | `HeaderList`: `{ host, name, value }` per rule; `value: null` means the response header is removed. |
| `PUT /v1/apps/{name}/headers` | `app.manage` | `HeaderList`. Body `{ "host", "name", "value" }`; without `value`, it removes the response header. Repeating `host` and `name` replaces the value. |
| `DELETE /v1/apps/{name}/headers/{host}/{name}` | `app.manage` | `HeaderList`. Drops the rule; removing one that does not exist changes nothing. |

Callers who cannot see the app get 404. Callers who can see it but lack the permission get 403. The `reader`
role can only list; `operator` and `admin` do everything else.

## Upload flow

The request body is the binary, with no JSON or multipart. Metadata travels in headers:

| Header | Content |
| --- | --- |
| `x-hephaestus-version` | Release name. It becomes a directory name: no separator, and it cannot start with a dot. |
| `x-hephaestus-sha256` | SHA-256 of the body, lowercase hexadecimal. |
| `x-hephaestus-arch` | `x86_64` or `aarch64`. Must match the machine's architecture. |

Order matters:

1. **Before reading the body.** The `Manager` decides access, validates the headers, refuses an architecture
   that differs from the machine's and a version already published (409), and takes the app's lock. An app has
   one deploy or rollback at a time. The next one waits in the app's queue (FIFO) for up to `queue_wait_secs`
   (default 60 s), with at most `queue_max` (default 4) waiting. A full queue or an expired wait is 409 with
   the position in the message. The position is logged (`deploy queued`).
2. **Cap.** If `Content-Length` exceeds `max_release_bytes`, the response is 413 without reading anything. With
   no `Content-Length`, or a lying one, the body is cut at the cap and also answers 413. Nothing of the binary
   stays in memory: chunks go through a short channel to a task that writes `.incoming/<version>.part` (0600)
   and computes the SHA-256 on the way.
3. **Check.** The computed SHA-256 must match the one sent, and the ELF header must be 64-bit, little-endian
   and of the declared architecture. If it fails, the answer is 400 and nothing is installed.
4. **Install.** The binary goes to `releases/<version>/<app>` (0755), next to `release.json`, and the release
   enters the `releases` table.
5. **Migration**, if the app declares one (see the config). It runs before the switch. If it fails or times
   out, the new release is removed and the response is 409. `current` does not change.
6. **Switch.** `previous` points to the old `current`, and `current` to the new release, each link by atomic
   rename.
7. **Health.** The daemon restarts the unit and checks health (next section).
8. **Retention.** With the release activated, releases older than `retain_releases` are deleted. `current` and
   `previous` never go.

If the connection drops or the cap is exceeded midway through the body, the partial file is deleted and the
refusal stays in the audit trail.

## Blue/green deploy (slots)

An app with one instance and a domain in Caddy switches releases with no error window. The same switch applies
to `deploy`, `rollback`, `restart`, `env set --restart` and a restart from the panel or MCP. Only the target
release changes: the new one on deploy, the previous one on rollback, the current one on restart and env.

### Slots

The app has two alternating slots:

- `a` is `hephaestus-<app>.service`.
- `b` is `hephaestus-<app>-b.service`, on the standby port (`standby_port`, from the `[instances]` range).

`apps.port` is the active slot's port, and the Caddy route points to it. Each switch starts the target release
on the stopped slot and makes it the active one; the previous active slot becomes the stopped one. There is no
second restart, and the new release never moves back to a fixed "official" port.

For that reason no new app may have a name ending in `-b`: `api-b` would collide with the unit of `api`'s slot
`b`. An existing app with such a name must be recreated under another name before using blue/green.

### Stages

Each stage becomes an event and a row in `stages` in the audit trail (`params["stages"]`):

1. The stopped slot's unit is rebuilt pinned to the target release, with the same limits and hardening as the
   app's unit, `KillSignal=SIGTERM` and `TimeoutStopSec` = `drain_secs` + 2 s, and it starts.
2. The migration runs (if declared, and only on deploy), and then the health check on the slot's port. If it
   passes: `deploy_staged`.
3. Caddy swaps the route's upstream (`PATCH` on the `@id`, a single swap, never remove-and-create). The daemon
   watches the new slot for `switch_watch_secs`. If health drops, the route returns to the old slot, which is
   still alive, and the response is `rolled_back`. If it holds: `deploy_switched`.
4. Confirmation. Only now do `current` and the links change, the new slot becomes the active one in the
   database (`app_slots`, migration 16), the new unit is enabled and the old one disabled.
5. Draining. The old unit is rebuilt with the deadline and receives `SIGTERM`. The daemon counts established
   connections on its port (`/proc/net/tcp` and `tcp6`, with no extra process and no Caddy metrics), waits for
   the process to exit or for the deadline (`drain_secs`, default 10 s), and measures. Event `deploy_drained`.

The result carries `drain`: the deadline, connections at the start, time spent, and connections cut by the
deadline (`?` when it could not be measured; the CLI shows it on the `drenagem:` line).

A failure at any stage before confirmation (the new slot does not start, migration or health fails, Caddy
refuses) leaves the route, `current`, the active slot and the old unit intact. The new slot is stopped, and the
response is `rolled_back` with the reason and a `deploy_failed` event.

### Contract with the app: long-lived connections

The app receives `SIGTERM` when it stops being the active one. To honor draining, it should stop accepting new
connections, tell whoever is connected, and exit on its own within the deadline.

- **WebSocket:** close with code `1001` (going away). The client reconnects and lands on the new slot.
- **SSE:** send a final event (for example `event: reconnect`) and close. The client reopens the connection.

An app that does not exit in time gets `SIGKILL`, and the connection counts as cut. Raise `drain_secs` if the
app's sessions are long.

### Known limit

Draining runs inside the call that holds the app's lock, so there is no "immediate rollback with the old one
alive". The next rollback is a new slot cycle (also with no downtime), requested after the drain.

### Apps with more than one instance

Blue/green does not apply (the sequential restart already keeps instances up). Risk table:

| Situation | What happens | Risk |
| --- | --- | --- |
| 1 instance, domain, `health_url` | blue/green, no window | memory peak of two versions |
| 1 instance, no domain | restart | short window with no response |
| 2+ instances | sequential restart | reduced capacity during the switch, no total window |
| memory cannot hold two versions | restart, with `notice` | short window |

### Strategy per app

`deploy.strategy` is `blue_green` or `restart`. The default (still automatic) is `blue_green` when the app has
a `health_url`, otherwise `restart`.

The decision order is:

1. The choice made through the API, CLI, MCP or panel:
   - `hephaestus deploy-strategy <app> [blue_green|restart|default]`
   - `GET`/`PUT /v1/apps/{app}/deploy-strategy`
   - the `deploy_strategy` and `set_deploy_strategy` tools
2. `[deploy.apps.<app>] strategy`.
3. The default.

`default` erases the choice. `deploy-strategy <app> restart` turns blue/green off for the app. Reading needs
`app.read`; changing needs `app.deploy`. The read returns `effective` and `reason`: what the next deploy will
actually do, and why it differs from the chosen value.

### When the daemon falls back to restart

Blue/green requires one instance, a domain in Caddy, a running release, and memory for two versions. During the
window two `MemoryMax` values add up, and the daemon refuses the mode if that exceeds
`[instances] memory_ceiling_mb`. In those cases the operation proceeds as a restart, and the result of a deploy or
a rollback carries a `notice` saying why, if you chose blue/green or if the memory is the reason. It also carries
`strategy`, the one that actually ran.

The memory is the case that comes up as you add apps. The sum has the limits of **all** apps, running or not, plus
one more of the app being deployed. With the default ceiling of 640 MiB, four apps of 128 MiB have room and a fifth
one does not: 6 × 128 = 768. The notice has the numbers and the name of the key, `hephaestus plan` warns before the
deploy, and `hephaestus deploy-strategy <app>` gives the reason. If the machine has the memory, raise the key in
`config.toml` and restart the daemon. The default stays low because the ceiling is also what keeps `scale` from
reserving more than a 1 GB server has.

### Expanding and contracting

Going from 1 to N instances takes the app out of blue/green (sequential restart). Going back to 1, the active
slot becomes the app's unit and the other stays stopped.

### Steps on the VPS (trial on `vps-a`)

1. Declare the app's `health_url` (`[deploy.apps.<app>] health_url`) and restart the daemon. Confirm with
   `hephaestus deploy-strategy <app>` (`effective: blue_green`).
2. Do a `restart` while running a `curl` loop against the app's domain. No 502 may appear.
3. Measure the memory peak during the switch (`hephaestus status` and `systemctl show -p MemoryCurrent`) and
   check `memory_ceiling_mb`.
4. Read `deploy_drained` (the CLI's `drenagem:` line). If the cut-connections count is not zero, raise
   `drain_secs` or change the app to exit on `SIGTERM`.
5. Only then turn it on for production apps.

## Health and automatic rollback

Without a `health_url`, health means the unit is `active` and the app's port accepts a TCP connection on
127.0.0.1 after the restart (up to 30 s). With a `health_url`, it is a `GET` on that URL, which must answer
2xx. If its port is the one of a slot of the app, the request goes to the slot in use. The daemon tries up to `health_attempts` times, waiting `health_interval_secs` between attempts, with
`health_timeout_secs` on each.

If no attempt passes, the new release does not stay up:

- **There was a `current` before.** The links return to what they were, the unit restarts, and the response is
  `201` with `outcome: "rolled_back"`, `health_ok: false`, `current` set to the restored version, and `reason`
  with the cause. The rejected release stays installed and listed, for investigation.
- **It was the first deploy.** There is nowhere to go back to. `current` ends up nonexistent, the unit is
  stopped, and the desired state becomes `stopped`. `current` in the response is `null`.

If restoring the links or restarting the unit also fails, the response is an error, not `rolled_back`: the
state needs a human.

## Manual rollback

`POST .../rollback` switches to the requested release, or to `previous` if `release` is `null`. It answers 409
if the requested one is already current or there is no previous one, and 404 if the version does not exist.

Unlike deploy, manual rollback **does not undo** the switch when health fails. It returns `health_ok: false`
and `reason`, and the caller decides what to do.

## One operation at a time

A deploy or a rollback of a busy app waits in the queue. The other operations that touch the app's units or its route do
not wait: they answer 409, change nothing, and can be repeated when the deploy ends. They are start, stop and restart,
limits, scaling, `env` with a restart, domains, aliases, response headers, deploy options, creating the database, a
restore, and removing the app. An `env` change without a restart is accepted at any time.

The lock covers the whole deploy, from the upload to the drain, and the time limit of the deploy routes ends an upload
that stalls. To stop an app at once without waiting, stop its units on the host, with the extra instances:

```sh
sudo systemctl stop hephaestus-<app>.service hephaestus-<app>-b.service 'hephaestus-<app>@*.service'
```

The deploy in progress can still start its new release: when it ends, run `hephaestus stop <app>`.

## Domains

`PUT .../domain` writes the domain to the database and creates the route in Caddy through the admin API. The
host must be lowercase, with no scheme or port, and made of valid DNS labels. A domain already used by another
app answers 409. If Caddy refuses, the database returns to its previous value and the response is 503.
`DELETE` removes the route and clears the field.

### Aliases

An app can serve hosts besides the primary one (up to 8). `POST .../aliases` adds one and
`DELETE .../aliases/{host}` removes one.

- An alias requires the primary domain and joins the same Caddy route (`match.host` with all hosts).
- Repeating an alias, or removing one that does not exist, changes nothing.
- A host is unique across the primaries and aliases of all apps (409).
- `DELETE .../domain` deletes the whole route, aliases included.

### TLS certificates

Caddy issues and renews the certificates. `GET /v1/domains` (every app that the caller can read) and
`GET .../domains` (one app) say what it serves for each host, and so do `hephaestus domain list [app]` and the
Domains page of the panel. The admin API of Caddy does not list certificates, so on each request the daemon does
a TLS handshake with `caddy_tls_addr` per host and reads the certificate that comes back. It sends nothing else,
keeps nothing, and spends at most 4 s in total.

| State | Meaning |
|---|---|
| `valid` | From a public authority, for the host, in date |
| `expiring` | In date, with less than a fifth of its lifetime left. Caddy renews when a third is left, so the renewal is late |
| `expired` | Out of date |
| `not_yet_valid` | Its validity starts in the future, so the clock of the server is probably behind |
| `missing` | Caddy has no certificate for the host. The usual causes are DNS that does not point to the server and closed ports 80 and 443 |
| `wrong_host` | Caddy answered with the certificate of another host, whatever else is wrong with it |
| `untrusted` | From an authority that browsers do not know, such as the internal one of Caddy or a CDN's origin certificate |
| `unreachable` | Nothing answered TLS at `caddy_tls_addr`, or the time ran out |

The check goes from the server to itself: it does not prove that the host is reachable from outside.

### Response headers

Each domain (primary or alias) can set (`set`) or remove (`delete`) headers on the app's response. The rules
live in the `domain_headers` table (migration 14), and the Caddy route gains a `subroute` handler with one
`headers` handler per host, before the `reverse_proxy` (this also holds with several instances). The typical
reason is `Access-Control-Allow-Origin: *` on media.

- **Allowed names:** `Access-Control-Allow-*`, `Cache-Control`, `Content-Security-Policy`,
  `Permissions-Policy`, `Referrer-Policy`, `Strict-Transport-Security`, `X-Content-Type-Options` and
  `X-Frame-Options`. Any other name answers 400 `header_not_allowed`.
- **Value:** printable ASCII on one line, 1 to 1024 bytes, without `{` or `}` (otherwise 400
  `header_value_invalid`): Caddy replaces `{...}` in a header value with data of its own process, such as an
  environment variable or a file. A value stored before 0.3.1 that has them stays in the list, marked as not applied,
  and never reaches Caddy.
- **Applying a change:** it is written to the database, applied in Caddy (PATCH before POST, as in scaling),
  and the database change is undone if Caddy refuses (503). Restarting the daemon does not send the
  routes again, except those of apps with a value that is not applied.
- **Audit:** `app.header_set` and `app.header_unset`, with host, name and value (a response header is not a
  secret).

Known limits:

- The list of names is fixed in code.
- There are at most 32 rules per app, and one rule per host and name.
- There is no per-path rule and no dynamic CORS (the request's origin is not reflected).
- When an alias or the domain leaves, that host's rules are deleted with it.
- The panel shows and edits the rules only on the local host.

## After the restart

`deploy` and `rollback` answer "health: ok" only when the restarted unit is a different instance. The daemon
waits for the unit's `ActiveEnterTimestamp` to change (up to 30 s) before checking health, so the check does
not hit the old process, which keeps serving while systemd shuts it down.

Without a `health_url`, the daemon also waits for the app's port to accept a connection (up to 30 s), because
the unit is `active` before the app opens it. `restart` does the same and answers `systemd_unavailable` if the
port does not open. `env set --restart` uses the same wait.

Before every start or restart, the daemon runs `reset-failed` on the unit. If systemd still refuses because of
the start limit (5 starts in 10 s), the response is `start_limit_hit` (HTTP 409, code 14 in the CLI), never
the generic timeout.

## Unit with watchdog

The unit is `Type=notify` with `NotifyAccess=main`, `WatchdogSec=30` and `TimeoutStartSec=60` (see
[Daemon](daemon.md)). After installing the new unit, run:

```sh
systemctl daemon-reload && systemctl restart hephaestus
```

On a new machine the unit comes up on its own:

- `StateDirectory=hephaestus` creates `/var/lib/hephaestus`. With `StateDirectoryMode=0700` it holds
  `state.db`, the env-history key and the backups, so only root gets in.
- `ExecStartPre=+/usr/bin/install -d -m 0755 /srv/apps` creates `/srv/apps` (the `+` lets it write outside
  the sandbox).
- `ReadWritePaths` has `-/srv/apps`. The `-` accepts that the directory does not exist yet when systemd
  prepares `ExecStartPre`.

Without the `-`, which 0.3.1 and earlier do not have, systemd refuses the unit with `226/NAMESPACE` on a machine
without `/srv/apps`. The [end-to-end test](e2e.md) installs on a clean machine by the README. On an existing
installation the directories are already there, and swapping the unit changes nothing in them.

## Starting with the machine

The `hephaestus-<app>.service` unit has `WantedBy=multi-user.target`, but it enters the boot only if enabled.
The daemon keeps it in line with the desired state: `start`, `restart` and a successful deploy run `enable`;
`stop`, the first deploy's rollback and app removal run `disable`.

When the daemon starts, it reconciles. An app whose desired state is `running` but whose unit is stopped or
failed is started, and the unit is enabled (which covers apps created before this rule). Each start goes to
the log (`app com estado desejado running estava parado; iniciado`) and to the trail as `app.start` by the
`system` actor. One app's failure does not bring the daemon down.

An app with a managed database (`db provision`) gets `After=postgresql.service` and
`Wants=postgresql.service` in its unit. The Debian/Ubuntu package's `postgresql.service` is the umbrella for
the clusters, and each `postgresql@<version>-<cluster>.service` declares `Before=` on it, so the cluster name
does not need to be fixed. `db provision` rewrites the unit with those lines (without restarting the app),
including on an existing database.

## Removing an app

`DELETE /v1/apps/{name}` with `{"confirm": "<name>", "drop_database": false}` (`app.create`, admin only). The
order is:

1. Stop the unit (waiting for it to finish).
2. Final backup and database removal (only with `drop_database`).
3. Remove the unit (`daemon-reload`).
4. Remove the Caddy route.
5. Remove the app directory (releases, env, rollback).
6. Remove the `hph-<name>` user.
7. Remove the `app:<name>` grants.
8. Remove the row in the state database.

The row goes last, so an interrupted removal shows up again and can be repeated. `drop_database` without the
managed database configured answers a conflict before touching anything. The removal is recorded in the trail
as `app.remove`.

## Configuration

Everything under `[deploy]` is optional. The values below are the defaults, with the accepted range; daemon
startup fails with a message if anything is out of range.

```toml
[deploy]
max_release_bytes = 134217728   # 1024 to 2 GiB
retain_releases = 5             # 2 to 100
health_timeout_secs = 5         # 1 to 60, per attempt
health_attempts = 10            # 1 to 120
health_interval_secs = 1        # 1 to 30
migration_timeout_secs = 120    # 1 to 3600
migration_lock_timeout_ms = 0   # 0 to 600000; 0 sets no lock_timeout
eugene_path = "/usr/local/bin/eugene"   # used only by apps with migration_sql
queue_wait_secs = 60            # 0 to 600; 0 turns the queue off (immediate 409)
queue_max = 4                   # 0 to 16 deploys waiting per app
caddy_admin_url = "http://127.0.0.1:2019"   # loopback only
caddy_server = "srv0"
caddy_timeout_secs = 5          # 1 to 60
caddy_tls_addr = "127.0.0.1:443"   # loopback only; where to read the certificates
drain_secs = 10                 # draining of the old release in blue/green; range checked at startup
switch_watch_secs = 5           # watch on the candidate after the route switch

# Per app; the name must be a valid app name.
[deploy.apps.loja]
health_url = "http://127.0.0.1:8080/saude"  # http on loopback only
health_timeout_secs = 3
health_attempts = 20
strategy = "blue_green"         # or "restart"; without it, blue_green with a health_url
drain_secs = 10                 # overrides [deploy] drain_secs for this app
migrate = ["./migrar", "up"]    # argv, no shell; cannot be empty
migration_timeout_secs = 300
migration_lock_timeout_ms = 2000            # overrides [deploy]; 0 turns it off for this app
migration_sql = ["./migrar", "--print"]     # prints the pending SQL, for Eugene to check
migration_lint = "block"                    # or "warn", the default with migration_sql
migration_lint_ignore = ["W12"]             # Eugene hint ids
```

An app's `health_url`, `drain_secs` and GitHub source can also be chosen at runtime:

- `hephaestus deploy-options`
- `PUT /v1/apps/<app>/deploy-options`
- the MCP tool `set_deploy_options`
- the app's section in the panel
- `apply` of the declarative file

The chosen value is kept in SQLite and wins over `[deploy.apps.<app>]` above; `--clear` returns to the file.
Memory and CPU of an existing app change through `hephaestus apps limits` (`PUT /v1/apps/<app>/limits`,
permission `app.limits`, `admin` only), which rewrites the unit and restarts through the usual flow.

### Migration

The migration runs with the release directory as the working directory, a clean environment, the app's `env`
file and `PORT`. The argv does not go through a shell. A relative path is resolved inside the release. The
output (stdout and stderr, up to about the last 1 KiB) comes back in `migration_output`, with the values of the
app's `env` file replaced by `***` (values shorter than 6 characters stay). It does not enter the audit trail.
When the migration itself fails there is no deploy report, and the output goes to the daemon's log.

Once the migration's process exits, the daemon waits at most 1 s for the rest of the output. A background
process that the migration leaves behind does not hold the deploy, and loses its stdout and stderr.

#### Lock timeout

A schema change that waits for a lock also holds up every query that arrives after it. With
`migration_lock_timeout_ms`, Postgres cancels the statement that waits longer than that, the migration fails and
the deploy is refused with the old release still in the air. The daemon passes the limit in two variables:

- `PGOPTIONS`, with `-c lock_timeout=<ms>` after whatever the app's `env` already has there. `psql` and the
  clients based on libpq read it. An `options=` inside `DATABASE_URL` replaces it.
- `HEPHAESTUS_LOCK_TIMEOUT_MS`, for a migration whose driver ignores `PGOPTIONS`. In that case the migration has
  to run `SET lock_timeout` itself.

The limit is off by default, because a connection pooler can refuse a client that sends startup options.

#### Check with Eugene

[Eugene](https://github.com/kaaveland/eugene) reads SQL and points out statements that block a table in
production, such as an index created without `CONCURRENTLY`. Install its binary at `eugene_path`; the daemon does
not download it. The tests use version 0.8.5.

A release is one binary, so the daemon cannot see the SQL inside it. `migration_sql` is a command that prints the
SQL that `migrate` is about to run. It runs before the migration, with the same account, `env`, directory and
timeout, and must not change anything. Its output is limited to 1 MiB. Printing nothing means that no migration
is pending, and there is nothing to check. Eugene receives that SQL on stdin, with the
account of the app and an empty environment.

| `migration_lint` | A finding | A check that could not run |
|---|---|---|
| `warn` (default) | The deploy goes on; the finding comes back in `migration_check` | The same, with the reason |
| `block` | The deploy is refused before the migration | The deploy is refused before the migration |

A check that could not run is a missing Eugene, a command that failed, or SQL that Eugene could not parse. The
details of the last two are in the daemon's log. Eugene reads every `${name}` in the SQL as a placeholder and fails
when it finds one.

To accept a hint, list it in `migration_lint_ignore`. A comment such as `-- eugene: ignore E6` in the SQL also works,
but it applies to all the pending SQL, not to one statement, and Eugene reads only the first of these comments. A
comment in one migration can therefore hide a finding in another one that runs in the same deploy.

With a lock timeout configured, hint E9 (dangerous lock without a timeout) is ignored. Make sure that your migration
tool honors the timeout, as explained above. A lock timeout can also cancel `CREATE INDEX CONCURRENTLY` and leave an
invalid index behind: drop it before you run the migration again, because `IF NOT EXISTS` would keep it.

Eugene does not know the size of the tables and reads the SQL without a database. No findings does not mean that
the migration is safe.

## Deploy pulled from GitHub Releases

Instead of uploading the binary, the daemon can fetch it from a GitHub release. The path reuses the whole
upload flow (ELF and architecture, migration, health, automatic rollback, audit, events); only the source of
the binary changes. The installed version is the release's tag.

### What the app's repository publishes

On each release, under the same tag that becomes the version:

1. The binary, named as `asset_pattern` produces it (`{tag}`, `{arch}` = `x86_64`/`aarch64`, `{target}` =
   `x86_64-unknown-linux-musl`/`aarch64-unknown-linux-musl`). Example: `loja-{tag}-{arch}`.
2. `SHA256SUMS` (the name is configurable), in `sha256sum` format: `<hex>  <asset name>` per line. Required.
3. With a minisign key configured: `SHA256SUMS.minisig`, the signature of the checksums file. It then becomes
   required.

```sh
sha256sum loja-v1.2.0-x86_64 loja-v1.2.0-aarch64 > SHA256SUMS
minisign -Sm SHA256SUMS      # optional, produces SHA256SUMS.minisig
gh release create v1.2.0 loja-v1.2.0-* SHA256SUMS*
```

### Source configuration

```toml
[deploy]
github_api_timeout_secs = 15        # 1 to 120, per API call
github_download_timeout_secs = 300  # 10 to 3600, per download

[deploy.apps.loja.github]
repo = "acme/loja"
asset_pattern = "loja-{tag}-{arch}"
checksums_name = "SHA256SUMS"            # default
minisign_public_key = "RWQf6LRC..."      # optional; with it the signature is required
token_file = "/etc/hephaestus/loja.gh-token"            # optional, private repository
webhook_secret_file = "/etc/hephaestus/loja.gh-webhook" # optional; turns the webhook on
webhook_workflow_run = false             # also accepts a completed workflow_run
```

`token_file` and `webhook_secret_file` are files with mode `0600` (owned by the daemon's user). The daemon
refuses to start if the file has any group or other access. Secrets never go in the TOML and never appear in a
log, the audit trail or a response.

A repository, pattern or checksums name stored through the API (`hephaestus deploy-options`, `apply` or the MCP server) wins over the file, for
pulls, for the list of releases and for the webhook. The minisign key and the webhook secret always come from the file.
The token does too, but it goes only to the repository that the file names: to pull from another private repository,
change the file.

### Calls and limits

- `hephaestus deploy loja --from-release v1.2.0` (or `latest`), `hephaestus releases loja --remote`, the MCP
  tools `deploy_from_release` and `list_remote_releases`, and the panel's Releases tab all use the same route.
- Outbound traffic is HTTPS only, and only to `api.github.com`, `github.com`, `objects.githubusercontent.com`
  and `release-assets.githubusercontent.com`. A redirect (up to 3) is followed only to those hosts.
- The binary respects `max_release_bytes`; `SHA256SUMS` and the signature have caps of their own (1 MiB and
  4 KiB).
- A mismatch refuses without installing anything and leaves a record in the trail: `checksum_mismatch` and
  `signature_invalid` (422, the CLI exits 15), `release_not_found` (404), `upstream_unavailable` (502, a
  network or API failure).
- A release already installed under the same tag answers 409.

### CI webhook

`POST /v1/hooks/github/{app}` triggers the same deploy when the repository publishes a release.
Authentication is the `X-Hub-Signature-256` signature (HMAC-SHA256 of the body with the app's secret, compared
in constant time). Without a valid signature the response is 401 and nothing runs.

- **Events:** `release` with `action: published` (drafts and pre-releases are ignored) and, if
  `webhook_workflow_run = true`, a `workflow_run` completed successfully on a branch or tag that is a version. The
  run must come from the configured repository itself and be triggered by `push`, `release` or
  `workflow_dispatch`: runs of pull requests, including those from forks, are ignored. A run does not say whether its
  release is a pre-release, so the daemon asks GitHub and refuses it then, with a record in the trail. To deploy a
  pre-release, ask for it with `hephaestus deploy <app> --from-release <tag>`.
  `ping` answers `pong`.
- **Repository:** `repository.full_name` must be the configured `repo`; any other repository gets 403.
- **Idempotency:** by `X-GitHub-Delivery`, stored in SQLite (7 days, up to 5000 rows). A repeated delivery
  answers `duplicate`; one that failed, or that a restart of the daemon cut, can be redelivered. If the cut came after the release was installed, the redelivery answers 409 in the trail:
  check `hephaestus releases <app>` and use `rollback` to go to it. A rollback runs no
  migration: if the app has one, check that it finished first, or publish the release under a new tag.
- **Response:** 202 immediately. The deploy runs in the background, with the actor `github:<repo>` in the
  trail.
- **Limits:** body up to 1 MiB, and 60 deliveries with a valid signature per minute per app. The daemon reads at
  most 16 bodies at a time, 4 per source address (an IPv6 counts as its /64), and each must arrive within 4 s.
  A delivery waits up to 5 s for its turn and then gets 429.
- **Unknown app:** an app that does not exist and one without a webhook both answer 404, identically.

In the repository, go to Settings → Webhooks and set the URL `https://<host>/v1/hooks/github/<app>`, the
content type `application/json`, the same secret as the file, and the "Releases" event.

### Exposing only the webhook through Caddy

The panel and the API stay on loopback. For GitHub to reach only the webhook, Caddy's public host forwards
just that prefix:

```caddyfile
hooks.example.com {
    @hook path /v1/hooks/github/*
    reverse_proxy @hook 127.0.0.1:8787
    respond 404
}
```

The route exists only on the HTTP listener, and only if some app configured `webhook_secret_file`.

## Env history

Every change to an app's `env` (`env set`, `unset`, `import`, a history rollback, and the provisioned database
that injects `DATABASE_URL`) becomes a numbered version. Each version's values are stored encrypted in SQLite
(XChaCha20-Poly1305); the screen, the CLI and the API show only names.

```toml
[env_history]
key_file = "/var/lib/hephaestus/env-history.key"   # absolute path; mode 0600
retention_versions = 50                             # 1 to 500, per app
```

Everything is optional. The daemon creates the key on first startup, with mode 0600, and starts each app's
history with a `baseline` version of the current `env`. There is no manual step on the VPS.

Limits, plainly:

- **Losing the key means losing the history's values**, not the current env: the app's `env` file does not
  depend on it. If the file disappears, the daemon creates a new key at startup and the old versions become
  unreadable. `env rollback` to them fails (a conflict, "the history key changed"); names and diff still come
  back. A file with open permissions or a malformed one blocks startup. Back up `key_file` together with
  `state.db`: one without the other does not restore values.
- **Whoever reads the key and `state.db` reads the old values.** Both stay under the daemon's user, 0600.
- **Removing the app deletes its history.**
- **Only the last `retention_versions` are kept**; older ones are pruned on every write.
- **A change made directly in the `env` file**, outside Hephaestus, creates no version. It shows up as a
  change in the next version Hephaestus writes.

## Disk layout

```text
<apps>/<app>/
  current -> releases/<version>      # release in service
  previous -> releases/<version>     # the one before, target of a rollback with no target
  releases/<version>/<app>           # the binary (0755)
  releases/<version>/release.json    # { "size_bytes": ..., "published_by": ... }
  .incoming/<version>.part           # upload in progress (0700 on the directory)
  env                                # the app's variables (0600)
  data/                              # persistent data (0750, owned by hph-<app>), outside releases/
```

`data/` is untouched by deploy and rollback. The unit makes it writable (`ReadWritePaths`), exports
`HEPHAESTUS_DATA_DIR` and `HOME` pointing to it and, with `apps create --workdir-data`, uses it as the
`WorkingDirectory` (default: `current/`), creating `data/files` and `data/logs`. `ExecStart` remains the
release's binary. `apps remove` deletes the app directory, `data/` included. Only apps created after this
version have the unit with those lines: the unit is written at `create`.

`release.json` stores the size and the publishing actor, because the `releases` table has no such columns. The
listing reads from it; if the file is missing, it uses the binary's size on disk and leaves the author empty.

## Audit

Every operation enters the trail, with its result and duration:

| Operation | When |
| --- | --- |
| `deploy.release` | Every upload that got past authorization, accepted or refused (header, cap, SHA, ELF, migration). The parameters carry app, version, SHA-256, architecture, size and the health result. |
| `deploy.auto_rollback` | The new release did not stay up and the previous one was restored. Carries the restored version and the reason. |
| `deploy.rollback` | Manual rollback, with `from` and `to`. |
| `deploy.release` (pulled) | The same operation, with `source` `{ kind: github, repo, release }` in the parameters. The actor is the caller, or `github:<repo>` on the webhook. |
| `app.domain_set` | Domain attached. |
| `app.domain_clear` | Domain removed. |

## Multiple instances

`hephaestus apps scale <app> <n>` (API `POST /v1/apps/{app}/scale`, MCP tool `scale_app`, the form on the
app's screen) changes how many instances the app runs, from 1 up to the `[instances] max_per_app` cap.

- **Instance 0 does not change.** It is the usual `hephaestus-<app>.service` unit on port `apps.port`. The
  others are `hephaestus-<app>@<i>.service`, from the `hephaestus-<app>@.service` template (the same resource
  limits and hardening per instance), with `PORT` in `/srv/apps/<app>/instances/<i>.env`. An app with 1
  instance keeps its unit: the migration is transparent, and the `vps-a` host stays as it is. The daemon
  writes the template on the first scale (no manual step on the VPS beyond restarting the daemon on upgrade).
- **Ports** come from the `[instances] port_start`..`port_end` range (default 20000-20999), recorded in the
  `app_instances` table and never colliding with the apps' ports.
- **Scaling up:** starts the new ones, waits for each one's port, and only then updates Caddy.
- **Scaling down:** requires `--confirm <app>`, removes them from Caddy first, and then stops the instances.
- **Memory ceiling:** the daemon refuses (409) to scale if instances × `MemoryMax` summed over all apps exceeds
  `[instances] memory_ceiling_mb` (default 640, for the 1 GB VPS).
- **Caddy:** the domain's route becomes a `reverse_proxy` to all instances, with `lb_policy`
  (`[deploy.apps.<app>] lb_policy`: `round_robin` by default, `least_conn`, `random`, `ip_hash`, `first`),
  active health on the `health_url` path (when there is one) and passive health (an instance that fails
  repeatedly leaves the rotation). The existing route is swapped in place (`PATCH` on the `@id`) and only
  created if it does not exist: there is no window without a route.
- **start/stop/restart/deploy/rollback** act on all instances. Restart and deploy go in sequence, one at a
  time, waiting for each one's health.

```toml
[instances]
max_per_app = 8
port_start = 20000
port_end = 20999
memory_ceiling_mb = 640
```

## Known limits

- **Request timeout.** `request_timeout_secs` (default 15 s, cap 120 s) applies to ordinary routes. Release
  upload, pull and rollback use `deploy_request_timeout_secs` (default 120 s, up to 3600 s), which is never
  below the first. When it runs out, the request answers 408, but the task continues to the end and audits the
  result. The wait in the deploy queue counts toward this time.
- **Short deploy queue.** Each app accepts `queue_max` waiting for up to `queue_wait_secs`. The queue lives in
  the daemon's memory and disappears if it restarts (the client repeats the request).
- **A pulled release occupies the request.** The download counts toward the request time: with any app that
  has a GitHub source, the effective timeout of the deploy routes is at least `github_download_timeout_secs` +
  60 s. The webhook answers first and does not suffer from this.
- **ELF binaries only.** The header is checked, but the content is not inspected beyond that.
- **The migration runs as the app's user.** The daemon reads the app's uid and gid from passwd and starts the
  command with them (the daemon needs the privilege to switch accounts, like the unit's root). Whoever holds
  `app.deploy` runs code as the app's account, not the daemon's. The app's env is read by the daemon and
  handed to the process; the release is world-readable (0755).
- **Without a `health_url`, health is instantaneous.** A unit that is `active` right after the restart counts
  as healthy; a binary that dies half a second later does not trigger the automatic rollback. Declare a
  `health_url` on the apps that matter.
- **A domain swap on the same app is atomic.** `set_route` swaps the route in place (`PATCH` on the `@id`):
  the new one exists before the old one leaves, and if Caddy refuses, the database returns to its previous
  value. Moving a domain *between* apps still answers 409 (it would need permission on both).
- **Blue/green only with one instance.** An app with several instances uses the sequential deploy. Without a
  domain, without Caddy or without a running release, the operation is a restart.
- **Rollback, restart and env use the slots.** The same flow as deploy, with the right target release. Draining
  is synchronous, so the next rollback is a new slot cycle ([Decisions](decisions.md) §25).
- **Memory.** The blue/green window adds up two `MemoryMax` values; `memory_ceiling_mb` is checked first.
- **Instances: history only for the aggregate.** The metrics series and availability belong to the app (summed
  CPU and memory; the app is up if at least one instance answers, with "k/n healthy instances" in the
  detail). Per-instance state exists only live (`AppView.instances`); events carry "instance N" in the
  detail. Live logs cover instance 0 only. A database restore is refused with more than one instance.
- **A stalled upload holds the app's lock** until the request timeout.

## Keep the apps away from Caddy's admin API

Caddy's admin API has no login, and any process of the machine can open a connection to it, apps included. With it, one
app can change the routes of the others. This nftables rule refuses the port to every account but root, which the daemon
runs as, and `caddy`. It needs the `nft` command (package `nftables`). It goes in a table of its own and does not touch
the rest of the firewall.

Get [the rule](../packaging/hephaestus-caddy-admin.nft) and [the unit that loads it at boot](../packaging/hephaestus-caddy-admin.service).
Check the port and the account in the rule, and that `nft` is at `/usr/sbin/nft`. Then:

```sh
sudo install -m 0644 hephaestus-caddy-admin.nft /etc/hephaestus/caddy-admin.nft
sudo install -m 0644 hephaestus-caddy-admin.service /etc/systemd/system/hephaestus-caddy-admin.service
sudo systemctl daemon-reload
sudo systemctl enable --now hephaestus-caddy-admin.service
```

Check it. The first command must fail to connect, and the second must print the server's routes:

```sh
sudo -u nobody curl -sS http://127.0.0.1:2019/config/
sudo curl -sS http://127.0.0.1:2019/config/apps/http/servers/srv0/routes
```

Repeat the check after the next reboot. Whoever runs `caddy reload` or `curl` against the API then needs `sudo`. To undo it, run
`sudo systemctl disable --now hephaestus-caddy-admin.service`. Something that empties the whole firewall, such as
`nft flush ruleset` or a reload of `nftables.service` with the stock `/etc/nftables.conf`, removes the rule too: load it
again with `sudo systemctl reload hephaestus-caddy-admin.service`.

## Second VPS

A panel or CLI can read another VPS (and, with `role = "operator"`, operate it). None of this turns on by
itself: without `[[peers]]` on the local host and without a peer token on the other, nothing changes.

On the **peer** (the VPS being queried):

1. Generate the token and its hash:

   ```sh
   openssl rand -hex 32 | tee token.txt | tr -d '\n' | sha256sum
   ```

2. Add to the daemon's config:

   ```toml
   [[tokens]]
   name = "vps-b-panel"
   kind = "peer"
   role = "reader"        # or "operator"; a peer is never admin
   sha256 = "<hash>"
   ```

   A peer on 0.2 or older only knows the former names, `leitor` and `operador`.

3. In Caddy, expose only `/peer/*` and close the rest, without stripping the prefix, then restart the daemon:

   ```caddyfile
   handle /peer/* { reverse_proxy 127.0.0.1:8787 }
   respond 404
   ```

On the **local host**:

1. Save the token in a file with mode 0600.
2. Declare the peer:

   ```toml
   [[peers]]
   name = "vps-b"
   url = "https://vps-b.example.com"
   token_file = "/etc/hephaestus/peer-vps-b.token"
   timeout_secs = 5       # 1 to 60
   ca_file = "/etc/hephaestus/vps-b-ca.pem"   # optional: trusts only this PEM
   ```

3. Test with `hephaestus peers status` (exits 3 if any peer does not answer).

Limits on the peer: `peer_rate_per_minute` (default 600) and `peer_max_body_bytes` (default 64 KiB). See
[Decisions](decisions.md), section 21.
