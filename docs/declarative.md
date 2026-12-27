# Declarative config

A `hephaestus.toml` file describes the desired state of **one app**. `plan` shows what would change, `apply`
converges to the file, and `export` writes the file for the current state. Everything goes through the same
core operations that the API, the CLI and the panel already use. There is no parallel path.

## Format

A missing field means "not managed": `apply` does not touch it. An unknown section or a field of the wrong
type is rejected with line and column (`invalid_request`).

```toml
version = 1

[app]
name = "notebook"
port = 9010
memory_max_mb = 256
cpu_quota_percent = 100
workdir_data = false
instances = 2

[deploy]
strategy = "blue_green"
drain_secs = 10
health_url = "http://127.0.0.1:9010/saude"

[github]
repo = "exemplo/notebook"
asset_pattern = "notebook-{tag}-{arch}"

[database]
provision = true

[env]
expect = ["SECRET_KEY", "DATABASE_URL"]

[domains]
primary = "app.example.com"
aliases = ["www.app.example.com"]

[domains.headers."app.example.com"]
Cache-Control = "no-store"
X-Frame-Options = false
```

Rules for specific sections:

- **`[env] expect`** lists **names**. The file never carries a value, and `plan` only warns when a declared
  name is missing from the app. `export` also emits names only. Without the `app.env` permission, `export`
  replaces the `[env]` section with a comment saying it was omitted.
- **`[domains.headers.<host>]`**: a string sets the header, and `false` removes it from the app's response.
  Only names from the closed list of headers are valid (see [deploy.md](deploy.md)). For each listed host the
  list is exhaustive: a rule that exists and is not in the file is removed.
- **`[domains] aliases`** is exhaustive in the same way.

## Usage

| Where | Commands |
|---|---|
| CLI | `hephaestus plan <file>`, `hephaestus apply <file> [--yes]`, `hephaestus export <app>` |
| API | `POST /v1/declarative/plan`, `POST /v1/declarative/apply[?confirm=true]` (body `text/plain`), `GET /v1/apps/{name}/export` |
| MCP | `plan_config`, `apply_config` (`confirm: true`), `export_config` |
| Panel | the app's **Config** tab (current file and download) and `/declarative` (paste, compare and apply) |

### CLI exit codes

| Command | Code | Meaning |
|---|---|---|
| `plan` | 0 | No difference. |
| `plan` | 17 | There is a difference. A non-applicable field counts. |
| `plan` | 1 | The local file is unreadable. |
| `apply` | 16 (`apply_incomplete`) | A step failed, or the audit record of the `apply` was not written (`audit_failed` in the report; the applied steps stand). |
| `apply` | 18 (`apply_skipped`) | No step failed, but some non-applicable field was skipped. |

`plan` and `apply` only talk to the local host.

## How `apply` works

1. It reads and validates the file and computes the plan against the effective state. The SHA-256 of the
   text goes into the report.
2. If the plan takes something offline (an instance, domain, alias or header) and there is no confirmation
   (`--yes`, `?confirm=true`, `confirm: true`, or the checked box in the panel), it refuses with
   `invalid_request`.
3. It runs step by step, in the safe order: create the app, instances, database, domain, aliases (new ones
   before removed ones), headers (set ones before removed ones) and strategy. The first failing step stops
   the run and the rest are reported as skipped. What was already applied stays (there is no rollback), and
   running again converges.
4. It records `declarative.apply` in the audit trail after the steps, with counts, field names and the
   permissions of the steps, never values.

**It never deploys a release.** Publishing a version goes through the deploy commands.

## Permissions

- `plan` requires `app.read` (existing app) or `app.create` (new app).
- `apply` requires, at each step, the permission of the operation that step calls (create, scale, manage,
  deploy).
- Changing `memory_max_mb` or `cpu_quota_percent` of an existing app is the operation `app.limits.set`, with
  the `app.limits` permission (`admin` only).
- Changing `health_url`, `drain_secs` or the GitHub source is `app.deploy`.
- A read-only role gets `forbidden` at the first step.

## Known limits

- **Port and `workdir_data` apply only at creation.** They hold when `apply` creates the app. On an existing
  app, `plan` compares them, marks `applicable: false` with the reason, and `apply` skips them.
- **Limits and deploy options do apply.** `memory_max_mb` and `cpu_quota_percent` go through
  `app.limits.set`, which rewrites the unit and restarts the app through the deploy flow. `health_url`,
  `drain_secs` and the GitHub source are stored per app in SQLite and win over `[deploy.apps.<app>]` in
  `config.toml`. The token, the webhook secret and the minisign key stay in the file only. Setting
  `health_url` this way turns on automatic blue/green.
- **An external database blocks `provision = true`.** With a `DATABASE_URL` of another database in the env, `plan` still
  shows the creation and `apply` stops there with 409. Remove the variable, or set `provision = false`.
- **A database is never removed.** `provision = false` on an app that already has a database shows up as a
  warning, not a removal.
- **Env by name only.** The file does not create or change variables; use `env set` or `env import`.
- **One app per file**, and the app name is the key: renaming is a different app.
