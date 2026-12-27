# MCP server

Hephaestus exposes its operations to agents through the Model Context Protocol, over two transports. The tools call the `/v1` API; the daemon always decides access and writes the audit record.

## Transports

| Transport | How it is served | Actor in the trail |
|---|---|---|
| **stdio** | `hephaestus mcp` serves MCP on stdin/stdout and talks to the daemon over the unix socket. | The socket's actor (`cli:<user>`). |
| **HTTP** | `POST /mcp` on the loopback listener, with `Authorization: Bearer <token>` from a token of type `mcp`. | `mcp:<token-name>`. |

On HTTP, a panel token gets 403 and an invalid Bearer gets 401. The server is stateless and answers in JSON; the client sends `Accept: application/json, text/event-stream`.

The token needs a role (`admin`, `operator` or `reader`) assigned to the subject `mcp:<name>`. Without a role, calls are denied and the denial is recorded in the trail.

## Language

Tool descriptions and results are in English by default. Over HTTP they follow the `language` of the daemon's config. For the stdio server, set `HEPHAESTUS_LANG=pt-BR` in its environment or start it with `hephaestus --lang pt-BR mcp`. Tool names, arguments and error codes do not change.

## Tools

Tool kinds:

- **read** changes nothing.
- **write** changes state.
- **destructive** needs `confirm` (see [Destructive actions](#destructive-actions)).

### Apps and fleet

| Tool | Kind | Arguments | What it does |
|---|---|---|---|
| `list_apps` | read | none | Lists the visible apps. |
| `show_app` | read | `app` | Detail of one app (includes `aliases`). |
| `fleet_status` | read | none | App count by state. |
| `start_app` | write | `app` | Starts the app. |
| `stop_app` | destructive | `app`, `confirm` | Stops the app. |
| `restart_app` | destructive | `app`, `confirm` | Restarts the app. |
| `remove_app` | destructive | `app`, `confirm`, `drop_database` (optional, default `false`) | Removes the app from the server (unit, route, releases, env, directories, user). With `drop_database`, takes a final backup and removes the database and role. |
| `scale_app` | write | `app`, `instances`, `confirm` (required when scaling down) | Changes how many instances the app runs. Scaling up waits for health before an instance joins the balancer; scaling down takes it out of the balancer first. The daemon checks `confirm` and the instance and memory ceilings. |
| `set_limits` | destructive | `app`, `memory_max_mb`, `cpu_quota_percent`, `confirm` | Rewrites the unit and restarts the app. Needs `confirm` equal to the name and the `app.limits` permission (admin only). |

### Identity, audit and the daemon

| Tool | Kind | Arguments | What it does |
|---|---|---|---|
| `whoami` | read | none | The caller's identity and roles. |
| `list_audit` | read | `limit`, `before_id`, `actor`, `operation`, `outcome` | A page of the trail. `actor`, `operation` and `outcome` filter in the SQL query (exact match), so the page comes back full. |
| `verify_audit` | read | none | Checks the hash chain. |
| `daemon_status` | read | `range` (optional: `1h`, `24h`, `7d`; default `1h`) | The daemon itself: uptime, version, memory, peaks, CPU and the sample series. |
| `app_health` | read | `app`, `range` (optional: `24h`, `7d`, `30d`; default `24h`) | App availability: state, percentages, incidents and the latest checks. See [health.md](health.md). |
| `list_events` | read | `app` (optional), `since`, `types`, `limit` (1 to 200), `before_id` | Timeline events for one app or all of them. See [events.md](events.md). |

### Domains and headers

| Tool | Kind | Arguments | What it does |
|---|---|---|---|
| `set_domain` | write | `app`, `domain` | Sets the app's domain. |
| `unset_domain` | destructive | `app`, `confirm` | Removes the app's domain. |
| `list_headers` | read | `app` | Response headers set or stripped on each of the app's domain routes. |
| `set_header` | write | `app`, `domain`, `name`, `value` (optional) | Sets a response header on the domain; without `value`, strips whatever the app sends. Only names from the closed list and a one-line ASCII value up to 1024 bytes; the daemon refuses with `header_not_allowed` or `header_value_invalid`. |
| `unset_header` | write | `app`, `domain`, `name` | Drops the rule; the response goes out as the app sends it. |

### Database

| Tool | Kind | Arguments | What it does |
|---|---|---|---|
| `provision_database` | write | `app` | Creates the app's database if it does not exist. |
| `show_database` | read | `app` | Name, role, size and last backup. |
| `backup_database` | write | `app` | Manual database backup. |
| `list_backups` | read | `app` | Database backups, newest first. |
| `restore_database` | destructive | `app`, `backup`, `confirm` | Restores the database from a backup. |

### Env, releases and deploy

| Tool | Kind | Arguments | What it does |
|---|---|---|---|
| `list_env` | read | `app` | Env variable names; the value is always `***`. |
| `set_env` | write | `app`, `set` (name to value), `unset` (names), `restart` (optional) | Writes and removes env variables. Values travel in the call's arguments and the trail omits them. At least one variable in `set` or `unset`. |
| `env_history` | read | `app` | Env versions (time, actor, interface, source and changed names), without values. |
| `env_diff` | read | `app`, `from`, `to` (optional) | Name differences between two versions; without `to`, the latest. |
| `env_rollback` | destructive | `app`, `version`, `confirm`, `restart` (optional, default `false`) | Returns the env to a version by writing a new version. |
| `list_releases` | read | `app` | Installed releases, with the current one marked. |
| `list_remote_releases` | read | `app` | Latest releases published in the app's GitHub repository. |
| `deploy_from_release` | write | `app`, `release` (optional: tag or `latest`; default `latest`) | Deploys a release from the GitHub repository configured for the app: downloads it, checks the sha256 and signature, and follows the normal flow (health, rollback). See [deploy.md](deploy.md). |
| `rollback_release` | destructive | `app`, `release` (optional; default the previous one), `confirm` | Goes back to the given release or the previous one, with the normal flow's health check. |
| `deploy_strategy` | read | `app` | The strategy that applies to the next deploy (`blue_green` or `restart`), its origin (`chosen`, `config`, `default`), what holds in practice (`effective`) and why it differs (`reason`). |
| `set_deploy_strategy` | write | `app`, `strategy` (`blue_green`, `restart` or `null` to return to the default) | Sets the app's strategy. The result of `deploy`, `rollback` and `restart_app` carries `strategy`, the `drain` (connections, time, cut) and, when it falls back to a restart, `notice`. |
| `deploy_options` | read | `app` | The app's `health_url`, `drain_secs` and GitHub source, each with its origin (`chosen` or `config`). |
| `set_deploy_options` | write | `app`, `health_url`, `drain_secs`, `github` (`repo`, `asset_pattern`, `checksums_name`), `clear` | Stores the options over the daemon's file. A missing field is unchanged; `clear` erases the choice. |
| `read_logs` | read | `app`, `lines` (1 to 1000, default 100), `since` (RFC 3339 or `90s`, `10m`, `2h`, `1d`) | Last lines of the unit's journal, with no following. |

### Declarative config

| Tool | Kind | Arguments | What it does |
|---|---|---|---|
| `plan_config` | read | `config` (text of the `hephaestus.toml`) | Compares the file with the current state and changes nothing. See [declarative.md](declarative.md). |
| `apply_config` | destructive | `config`, `confirm` (`true` for anything that takes something offline) | Applies the file step by step, each step with its operation's permission. Without `confirm: true` the daemon refuses a plan that removes something. Never deploys a release. |
| `export_config` | read | `app` | The `hephaestus.toml` of the current state, with env by name only. |

## Input schemas

Input schemas are closed (`additionalProperties: false`): an unknown argument is a protocol error. An app name outside `[A-Za-z0-9_-]{1,64}` is rejected before it reaches the API.

## Destructive actions

`stop_app`, `restart_app`, `unset_domain`, `restore_database`, `env_rollback`, `rollback_release`, `set_limits` and `remove_app` act only with a `confirm` equal to the app name. Without it (or with another value), the tool returns a tool error asking for a resend.

How a refusal is recorded depends on the tool and the transport:

| Tools | Refusal |
|---|---|
| `stop_app`, `restart_app` over HTTP | Audited with the attempted operation and `result` `invalid_request`. |
| `stop_app`, `restart_app` over stdio | Refused only in the MCP server, with no call to the daemon and no trail record. |
| `unset_domain`, `restore_database`, `env_rollback`, `rollback_release`, `set_limits`, `remove_app` | Refused only in the MCP server, with no call to the daemon and no trail record (the refusals endpoint knows only the control actions). |

A failed operation (404, denial, daemon error) comes back as a tool error shaped `code: message`.

`remove_app` is irreversible. Without `drop_database` the database stays and the removal can be repeated. The daemon waits for the unit to stop (up to 30 s), and the MCP server waits up to 130 s for the reply.

## Known limits

- **No upload tool.** There is no tool to send a release binary: use the CLI, or `deploy_from_release` when the app has a GitHub source.
- **Logs are one-shot.** Following (`-f`) stays in the CLI.
- **`host` is stdio-only.** The name of a `[[peers]]` entry exists only on the read tools of the stdio MCP, and the originating actor is `mcp-<user>`. The daemon's HTTP MCP has no peers: there, `host` answers that the peer is unknown.
