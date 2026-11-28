# Migrating the production app to Hephaestus

This guide moves the app that runs today under Docker Compose with nginx (the `vps-b` VPS) to Hephaestus. The result is a systemd unit with its own user, a managed PostgreSQL 16 database, and Caddy with TLS.

The scripts live in `tools/migracao/`. They accept `--dry-run`, never print values from `.env`, and can be run again safely.

## Configuration

Scripts read these environment variables. The defaults are in `lib.sh`.

| Variable | Meaning |
| --- | --- |
| `APP` | App name in Hephaestus. |
| `APP_PORT` | App port (default 3099). |
| `COMPOSE_DIR` | Directory of the existing Compose project. |
| `APP_CONTAINER`, `PG_CONTAINER` | Names of the old app and Postgres containers. |
| `APP_IMAGE` | Image the app binary is extracted from. |
| `DOMAINS` | Hosts to serve. Default `app.example.com`, no alias. |
| `WORK_DIR` | Scratch directory, mode 0700 (default `/var/tmp/hephaestus-migracao`). |

`DOMAINS` accepts only hosts that resolve to the VPS: `40-corte.sh` refuses a host without DNS. Aliases stay a product feature (`domain alias-add`). To serve more hosts, list them in `DOMAINS`.

**Owner decision: the domain `app.example.com` is dropped.** The `rust-notebook` nginx site (`/etc/nginx/sites-enabled/rust-notebook`) and its certbot certificate stop being used at cutover. `50-limpeza.sh` lists both without removing them. Deleting the certificate (`certbot delete --cert-name <name>`) is a manual decision.

## Prerequisite: remove the rehearsal

Before the real migration, clean up what the rehearsal left on the VPS:

- `caddy-ensaio`. It holds the admin API on port 2019, and the Hephaestus Caddy does not start while that port is taken.
- The root user's `/caddy/autosave.json`.
- The `ola` app: `hephaestus apps remove ola --confirm ola`.

`00-preflight.sh` fails if port 2019, 80, or 443 has an owner other than nginx. It also warns about apps that already exist in Hephaestus besides `APP`.

## Order of steps

| # | Step | Touches production? | Downtime |
| --- | --- | --- | --- |
| 0 | `00-preflight.sh` | No (read-only) | None |
| 1 | `10-runtimes.sh` | Only installs into `/opt/hephaestus-runtimes` | None |
| 2 | `20-dados.sh` (rehearsal) | Creates the stopped app and the database; reads the old Postgres | None |
| 3 | `30-app.sh` | Starts the new app on `APP_PORT` | None\* |
| 4 | `20-dados.sh --final` | Final copy, with the old app stopped | Starts here |
| 5 | `35-caddy.sh` | Installs the base Caddy config; starts nothing | None |
| 6 | `40-corte.sh` | Stops nginx; Caddy takes over 80/443 | Ends here |
| 7 | 24 h of observation | — | — |
| 8 | `50-limpeza.sh --dias N` | Removes what the cutover retired | None |

\* The old and new apps both use port 3099. In the rehearsal on the VPS, run the new app on another port (`APP_PORT=3199`). In the real window, stop the old container before `30-app.sh`, or do step 4 first.

**Estimated downtime (target: minutes, only inside the window).** Downtime runs from the old app's `docker stop` until HTTPS answers through Caddy. It is made of the database dump and restore (`pg_dump -Fc`, proportional to size; the database is small today), the `rsync` of `files/` (nearly empty today), and Caddy issuing the certificates. `40-corte.sh` prints the measured time.

## Step by step

### 1. Preflight

The script checks:

- Disk space (≥ 2 GB), available memory (≥ 300 MB), and x86_64.
- The Hephaestus daemon is answering.
- `caddy`, `rsync`, `curl`, and python3 are installed.
- The containers and the `.env` exist.
- Nothing listens on 80/443 except nginx.

It measures the container's database with `-d "${POSTGRES_DB}"`. It warns, without blocking, if TCP port 5432 belongs to another process such as `docs-db-1`. The new `DATABASE_URL` goes through the socket and does not depend on that port.

### 2. Runtimes

The script installs go 1.22.0, zig 0.15.2, and wasmtime 47.0.3 under `/opt/hephaestus-runtimes/<name>-<version>/`, linked from `/opt/hephaestus-runtimes/bin`.

It requires `GO_SHA256`, `ZIG_SHA256`, and `WASMTIME_SHA256`, the checksums each project publishes. Without them the step refuses to run. At the end it runs each runtime to prove its version.

### 3. Data (rehearsal)

1. `pg_dump -Fc` of the container's Postgres 15.
2. `hephaestus db provision`.
3. `pg_restore` into Postgres 16.
4. A row count per table on both sides. A difference stops the run and writes `rows.diff`, containing only names and numbers.
5. `files/` is copied with `rsync --checksum` and a hash manifest.

Production's `files/` is a build area and is nearly empty; the app recreates its content. You can repeat this step as often as you like.

### 4. App

`30-app.sh` does the following:

- `apps create --workdir-data`. The app opens `./files` and `./logs` relative to its working directory, which becomes `data/`.
- `env import` of the Compose `.env` without the old database variables (see "Findings from the rehearsal"). Leftovers from a previous run also leave the env, and a `DATABASE_URL` that is not the one from `provision` is rewritten by it.
- Rewrites `PATH`, `WASMTIME_PATH`, `GO_PATH`, and `ZIG_PATH` to point to `/opt/hephaestus-runtimes`.
- Extracts the binary from the image (`docker create` + `docker cp`).
- Checks glibc (`getconf GNU_LIBC_VERSION`; `ldd --version | head -1` died of SIGPIPE under `pipefail`).
- Runs `deploy` and checks health on `127.0.0.1:<port>`.

`FRONTEND_URL` and the OAuth redirects do not change, because the domains stay the same.

### 5. Caddy (before the window)

`35-caddy.sh`:

- Validates and installs `/etc/caddy/caddy.json`: admin API on `127.0.0.1:2019`, server `srv0` on `:443` only, no routes. Caddy creates the `:80` server itself, which redirects to HTTPS and answers ACME.
- Points the package's `caddy.service` at that file through a drop-in (`--resume`, so routes survive a restart).
- Runs `systemctl unmask caddy`.
- Checks the `[deploy]` section of `/etc/hephaestus/config.toml` (`caddy_admin_url`, `caddy_server`).

It does not start Caddy, because nginx still holds the ports.

### 6. Window

1. Stop the old container: `docker compose stop rust-server`.
2. Run `20-dados.sh --final`, the copy that counts.
3. Run `40-corte.sh`. It stops and disables nginx, starts Caddy, waits for the admin API, runs `domain set` and `domain alias-add` for the hosts in `DOMAINS` (one today), and waits for HTTPS on each.

If a host does not answer within 2 minutes, the script itself goes back to nginx. The order matters: Hephaestus writes routes through the Caddy admin API, so `domain set` fails when Caddy is not running.

### 7. Cleanup

Run it at least 3 days later. `50-limpeza.sh --dias N` checks the cutover marker, the new database's backup, and that the app is running. It asks for confirmation, then removes:

- `rust-server`, `db_postgres`, `docs-db-1`, and `api_rust`
- the `rust-server_postgres_data` volume
- `rust-notebook.service`

## Success criteria

- `00-preflight.sh` reports no failures.
- Row counts match in every table, and the `files/` manifest is identical.
- `hephaestus apps show <app>` shows `running` and the current release. `hephaestus logs <app>` shows no startup error.
- Every host in `DOMAINS` answers over HTTPS with a valid certificate (`curl -I https://<host>/`).
- Login (JWT/OAuth), email sending, and a code execution in each runtime (go, zig, wasmtime, python) work.
- Measured downtime is within the target.

## Rolling back

| How far it went | How to go back |
| --- | --- |
| Preflight, runtimes | Nothing to undo. `rm -rf /opt/hephaestus-runtimes` removes the runtimes. |
| Data and new app | `hephaestus apps remove <app> --confirm <app> --drop-database`. The old app was never touched. |
| Cutover | `40-corte.sh --voltar` (Caddy stops and is disabled; nginx comes back and is re-enabled), then `docker compose up -d` in `COMPOSE_DIR`. The old database is intact. Writes made in the new app after the cutover do not come back on their own: if they matter, export them from the new database first. |
| Cleanup | No way back. That is why it waits days and requires a checked backup (`hephaestus db backups <app>`). |

## What to check 24 hours later

- `hephaestus apps show <app>`: no new restarts (`restarts`), memory stable below the ceiling (512 MB).
- `hephaestus logs <app> --since 24h`: no repeated errors.
- `hephaestus db show <app>` and one daily backup taken. `hephaestus audit verify` reports no tampering.
- Certificate renewal is scheduled in Caddy (`journalctl -u caddy`).
- VPS memory (956 MB): the old app and old Postgres still use about 150 MB until cleanup.
- Nothing listens on 0.0.0.0:5432 after `docs-db-1` is cleaned up.

## Real run (Nov 22)

The run took place on Nov 22, 17:09 to 17:13 UTC, on `main` at `52b0b9c`. It worked: the new app took over the domains through Caddy, and the old container stayed stopped.

### Timings

| Stage | Duration |
| --- | --- |
| Part 1: stop the container, `20-dados.sh --final`, `30-app.sh` | 25 s |
| Cutover (`40-corte.sh`) | 13 s |
| Total downtime | ≈ 40 s |

### Fixes made by hand on the VPS

All of these are already fixed in the repository.

1. **The app did not start at boot.** The unit was not enabled (`systemctl is-enabled` returned `disabled`), and the daemon did not bring apps back up on start. On the VPS the fix was `systemctl enable hephaestus-notebook`, plus a drop-in with `After=postgresql@16-main.service hephaestus.service` and `Wants=postgresql@16-main.service`.

   Now the daemon enables the unit when the app becomes `running`, disables it when the app becomes `stopped`, and reconciles on start. The unit of an app with a managed database waits for `postgresql.service` (see [deploy.md](deploy.md), "Starting with the machine"). The manual drop-in can go once the app is recreated or a `db provision` rewrites the unit.
2. **Caddy had no HTTP-to-HTTPS redirect.** `caddy-base.json` put `srv0` on `[":80", ":443"]`, and Caddy served the routes over plain HTTP. On the VPS, `srv0` was left on `[":443"]` only: Caddy creates the `:80` server, which redirects and answers ACME. The file and `35-caddy.sh` now say so. Anyone who installed the old version must run `35-caddy.sh` again and restart Caddy.
3. **`00-preflight.sh` died silently when a port was free.** A `grep -o` with no match, under `pipefail` and `set -e`, ended the script without a message when 2019 was free. Reading the ports now lives in `port_owners` (`lib.sh`).
4. **`30-app.sh` with the port taken.** If the old container still held `APP_PORT`, the step's health check passed with its answer. The step now refuses, before any change, if the port belongs to a process other than the app's unit, and tells you to stop the old container or use another port.

### Left for `50-limpeza.sh`

- The `certbot` timer, which renews through nginx, now stopped.
- The nginx sites.
- `rust-server` with restart policy `no`.
- `db_postgres`, `api_rust`, `docs-db-1`.
- `rust-notebook.service`.
- The old certificates.

## Findings from the rehearsal (Nov 22, app `notebook-ensaio` on port 13099)

Steps 00, 10, 20, and 30 ran for real. Step 40 ran only with `--dry-run`.

### Database and backups

- **`DATABASE_URL` through the socket.** `db provision` used to write `postgresql://<role>:<password>@localhost/<database>?host=...`. Clients that ignore the query string (the app's tokio_postgres/deadpool, the scripts' `pg_env_from_url`) went over TCP to `localhost:5432`, which on vps-b belongs to another Postgres (`docs-db-1`).

  The URL is now `postgresql://<role>:<password>@%2Fvar%2Frun%2Fpostgresql/<database>`, which psql/libpq and tokio_postgres read the same way. For an app provisioned with the old form, run `hephaestus db provision <app>` again: it rewrites the URL in the env with the same password and recreates nothing. Then restart the app (`hephaestus restart <app>`). `pg_env_from_url` accepts both forms, and `?host=` wins.
- **Backups are 0600.** The `.dump` files in `/var/lib/hephaestus/backups/<app>/` were 0644; they are now 0600.
- **`20-dados.sh`:** `pg_restore` needs `-d "${PGDATABASE}"` and refuses without it.

### Environment variables

- **`.env` variables that are left out.** `DATABASE_URL` and `POSTGRES_*` point to the container database and overwrote the URL from `db provision`. `30-app.sh` imports a filtered file (0600, in `WORK_DIR`, deleted right after). The filter is `ENV_EXCLUDE_REGEX` (default `DATABASE_URL|POSTGRES_[A-Z_]*`).
- **Extra variables.** `APP_PORT` (it came from Compose, not from `.env`) and `DATABASE_TLS=off`: the app turns on TLS to the database by default (`rust-server/src/routes/mod.rs`), and there is no TLS on the local socket. `ENV_EXTRAS_MORE="NAME=value ..."` adds others.

### Caddy

The package's `caddy.service` starts with the default Caddyfile, not the one Hephaestus expects, and `domain set` before Caddy is up fails. That is why `35-caddy.sh` exists and why `40-corte.sh` has its new order.

### Measurements

| Item | Result |
| --- | --- |
| Step 10 | 1 min 10 s |
| Step 20 | 6 s (3 MB dump, 26 tables equal) |
| Step 30 | 10 s |
| App memory under Hephaestus | 18–35 MB, against 133 MB in the container |
