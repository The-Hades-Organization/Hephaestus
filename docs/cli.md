# CLI

`hephaestus` talks to the daemon over a unix socket (`--socket`, default `/run/hephaestus/api.sock`).
The daemon makes every access decision; the CLI only formats the result.

Messages and `--help` are in English. For Brazilian Portuguese, use `--lang pt-BR` or set `HEPHAESTUS_LANG=pt-BR`; the option wins. `sudo` usually drops the variable, so write `sudo HEPHAESTUS_LANG=pt-BR hephaestus status` or `sudo hephaestus --lang pt-BR status`. A few words that the argument parser writes itself ("Usage", "Options") stay in English. Error codes, exit codes and `--json` fields are the same in both languages. A message that comes from the daemon follows the `language` of the daemon's config, and the details of events and the reasons in the audit trail keep the language of the moment they were recorded.

## Global options

| Option | Effect |
|---|---|
| `--socket <path>` | Unix socket of the daemon. |
| `--json` | One JSON object per command (one per line for `logs -f`). |
| `--host <name>` | Send the command to a `[[peers]]` entry instead of this host. See [Multiple hosts](#multiple-hosts). |
| `--peers-config <file>` | Config file that holds the `[[peers]]`. |
| `--lang <en\|pt-BR>` | Language of the texts. Without it, `HEPHAESTUS_LANG`, then English. |

## Commands

### Daemon and identity

| Command | What it does |
|---|---|
| `daemon [--config <file>]` | Starts the daemon and returns only when it exits. |
| `mcp` | Serves MCP on stdin/stdout, talking to the daemon over the unix socket. See [mcp.md](mcp.md). |
| `status` | Daemon health, the caller's identity and, with `system.read`, the `daemon` block (uptime, memory, peak). Without the permission (403) the block is omitted. `--json` carries the `daemon` field. |
| `whoami` | Actor, interface and roles as the daemon sees them. |
| `version`, or `--version` | Version of the installed binary. |

### Declarative config

| Command | What it does |
|---|---|
| `plan <file>` | Compares a `hephaestus.toml` with the current state and changes nothing. Exits 0 with no difference and 17 with a difference. Local host only. See [declarative.md](declarative.md). |
| `apply <file> [--yes]` | Applies the file in a safe order. `--yes` confirms anything that takes something offline. Exits 16 if a step failed. Never deploys a release. |
| `export <app>` | Prints the `hephaestus.toml` of the current state (env as names only). |

### Apps

| Command | What it does |
|---|---|
| `apps list` / `apps show <name>` | The apps you can see. |
| `apps create <name> --port <n> [--memory-mb] [--cpu-percent] [--domain] [--workdir-data] [--linux-user]` | Creates an app. Defaults: 128 MB, 50% CPU, user `hph-<name>`. `--workdir-data` runs the process with `data/` as its working directory (creates `data/files` and `data/logs`), for apps that write to relative paths. `--linux-user` must name an account that does not exist yet and does not start with `hph-`; it stays on the system when the app is removed. |
| `apps remove <name> --confirm <name> [--drop-database]` | Removes the app: stops and removes the unit, the Caddy route, the releases, the env, the directories and the `hph-<name>` user (an account chosen with `--linux-user` stays). The database stays unless you pass `--drop-database`, which takes a final backup and then removes the database and its role (the report gives the backup id). Without a `--confirm` equal to the name, the CLI refuses without contacting the daemon (code 13). Safe to repeat if a removal was interrupted. Needs `app.create` (admin only). |
| `apps scale <name> <n> [--confirm <name>]` | Changes how many instances the app runs. Scaling up waits for health before an instance joins the load balancer. Scaling down needs `--confirm` equal to the name; the instance leaves Caddy first and is stopped afterwards. `apps list` shows `INST.` (`n/m` up) and `apps show` shows the instance table. Permission `app.scale` (operator and admin). |
| `apps limits <app> [--memory-mb N] [--cpu-percent N]` | Changes the memory ceiling and CPU quota: rewrites the unit and restarts the app. At least one flag. Permission `app.limits` (`admin` only); audited as `app.limits.set`. |
| `start` / `stop` / `restart <name>` | Controls the app's unit. During a deploy they are refused ([deploy.md](deploy.md#one-operation-at-a-time)). The daemon clears the `failed` state (`reset-failed`) before starting. `restart` and `env set --restart` return only once the app's port is open (up to the `restart` ceiling). |

### Deploy

| Command | What it does |
|---|---|
| `deploy <name> <binary> --version <v>` | Computes the sha256 and the architecture (from the ELF header), streams the binary up and activates it. Waits for migration and the health check (up to 10 min). If the release does not come up, the server goes back to the previous one and the result says `rolled_back`. |
| `deploy <name> --from-release <tag\|latest>` | The daemon downloads the release from the GitHub repository configured for the app, checks the sha256 (and the minisign signature, if a key is set) and activates it through the same flow. No binary and no `--version`; the version is the tag. A checksum or signature mismatch exits 15. See [deploy.md](deploy.md). |
| `rollback <name> [--release <v>]` | Goes back to the given release, or to the previous one. |
| `releases <name> [--remote]` | Installed releases; `*` marks the current one. With `--remote`, the releases published on GitHub (repository, tag, date, asset and whether it is already installed). |
| `deploy-strategy <app> [blue_green\|restart\|default]` | Without a value, shows the strategy that applies to the next deploy and where it comes from (chosen, from the configuration file, or default). With a value, sets it (`default` clears the choice). Without a value it also shows what applies right now, and the reason, when that differs. `deploy`, `rollback`, `restart` and `env set --restart` print the strategy, a drain line and, when blue/green could not run, a notice. Permission `app.read` to read, `app.deploy` to change. |
| `deploy-options <app> [--health-url URL] [--drain-secs N] [--github-repo R --asset-pattern P [--checksums-name N]] [--clear health_url\|drain_secs\|github]` | Without flags, shows `health_url`, `drain_secs` and the GitHub source, with the origin of each (chosen, or from the configuration file). With flags, stores them over the daemon's `config.toml`: SQLite wins, while the token, secret and minisign key stay in the file. `--clear` erases the choice. A loopback `health_url` turns on blue/green. Permission `app.read` to read, `app.deploy` to change; audited as `deploy.options_set`. |

### Environment variables

| Command | What it does |
|---|---|
| `env get <name>` | Variable names. Values never leave through the API. |
| `env set <name> NAME=value ... [--stdin] [--restart]` | Writes variables. `--stdin` reads one pair per line. |
| `env unset <name> NAME ... [--restart]` | Removes variables. |
| `env import <name> <file> [--restart]` | Writes the variables of a `.env` file (`NAME=value`, `export`, single or double quotes, `#`). No `$` interpolation; a multi-line value is refused. Errors give the line and the reason, never the content, and values do not appear in the output. Sends in batches of 100. |
| `env history <name>` | Env versions, newest first: number, UTC time, actor, interface, source (`baseline`, `set`, `unset`, `import`, `rollback`, `provision`) and the names added, removed and changed. Never shows a value. Needs `app.env`. |
| `env diff <name> <v1> [<v2>]` | Name differences between two versions; without `<v2>`, compares with the latest. "Changed" comes from comparing HMAC fingerprints of the values. |
| `env rollback <name> <version> --confirm <name> [--restart]` | Writes that version's env again as a new version (`rollback`), without rewriting history. Needs `app.env`, is audited (`app.env.rollback`) and emits `env_changed`. Without a `--confirm` equal to the name, the CLI refuses without contacting the daemon (code 13). |

A variable value on the command line shows up in `ps` for every user. Prefer:

```sh
printf 'DATABASE_URL=...\n' | hephaestus env set myapp --stdin
```

### Domains

| Command | What it does |
|---|---|
| `domain set <name> <host>` / `domain unset <name>` | Sets or removes the app's public domain (`unset` removes the aliases too). Shows the app after the change. |
| `domain alias-add <name> <host>` / `domain alias-remove <name> <host>` | Adds or removes an alias: another host for the same app. Needs the primary domain; up to 8 aliases. |
| `domain list [name]` | Hosts of every app (or of one) with the TLS certificate that Caddy serves: state, end of validity and issuer. The states are in [deploy.md](deploy.md). |
| `domain header set <name> <host> <Name> <value>` / `domain header strip <name> <host> <Name>` | Sets a header on the domain's response (primary or alias), or strips it from the response the app returns. Only names on the allowed list and a one-line ASCII value up to 1024 bytes. A refusal exits 4, with `header_not_allowed` or `header_value_invalid` in `--json`. Needs `app.manage`; audited. |
| `domain header unset <name> <host> <Name>` / `domain header list <name>` | Drops the rule (the header comes from the app again), or lists the rules of every domain of the app. |

### Database

| Command | What it does |
|---|---|
| `db provision <name>` | Creates the app's Postgres database and role; if they exist, only shows them. The password never leaves through the API. |
| `db show <name>` | Name, role, size and last backup. |
| `db backup <name>` / `db backups <name>` | Takes a backup now / lists backups, newest first. |
| `db restore <name> <backup> --confirm <name>` | Restores the database from a backup in the list. It overwrites the database: without a `--confirm` equal to the app name, the CLI refuses without contacting the daemon (code 13). The daemon keeps a safety backup first; the report gives its id and whether the app came back healthy. |

### Observability

| Command | What it does |
|---|---|
| `logs <name> [-n 100] [--since] [-f]` | The unit's journal. `--since` accepts RFC 3339 or `90s`, `10m`, `2h`, `1d`. `-f` follows until Ctrl+C: at most 3 follows at a time, 2 for one caller (a peer host counts as one). A client that is behind and takes fewer than 64 lines in 10 s loses the stream, and the CLI says that it ended. Without `-f` the read starts from the end of the journal and is capped by `[logs] read_timeout_secs` (default 30 s, 1 to 120); the CLI waits up to 130 s for the reply. |
| `health <name> [--range 24h\|7d\|30d]` | App availability: current state (healthy, down, stopped or no checks), last check, 24 h, 7 d and 30 d availability, and the incidents in the window. Exits 0 whatever the app's state: the state is data, not an error (use `--json` and read `state`). See [health.md](health.md). |
| `events [<app>] [--since 1d] [--type crash,deploy] [-n 50] [--json]` | Event timeline (without `<app>`, the feed for all apps). See [events.md](events.md). |

### Audit and grants

| Command | What it does |
|---|---|
| `audit list` | Records, newest first (`--limit`, default 50). |
| `audit export --format jsonl\|csv` | The trail in chronological order. |
| `audit verify` | Checks the hash chain. |
| `grants list` | Grants and roles. |
| `grants add grant <id> <subject> <permission> [--on global\|app\|app:<name>] [--deny]` | Adds a grant. |
| `grants add role <actor> <role>` / `grants remove grant <id>` / `grants remove role <actor> <role>` | Roles and removal. |

`audit` filters: `--app`, `--actor` (`cli:alice`), `--op` (`app.create`), `--since`, `--until`.

## Output

Without `--json`, the output is text for humans. With `--json`, each command prints one JSON object; `logs -f` prints one per line. Times are RFC 3339 in UTC and leave out the final zeros of the fraction (`08.18Z`, then `08.183Z`): compare them as instants, not as text.

With `--json`, errors go to stderr. The `message` changes with the language and between versions; branch on `code` and `exit_code`:

```json
{"error":{"code":"not_found","message":"app not found","exit_code":6}}
```

## Exit codes

Exit codes are stable: a code's meaning never changes, and new codes are only added.

| Code | Cause |
|---|---|
| 0 | Success. |
| 1 | Unreadable local file (`plan`, `apply`): missing, too large or not UTF-8. Nothing was sent to the daemon. |
| 2 | Invalid usage. |
| 3 | Daemon unreachable (socket missing, no permission, dropped midway). |
| 4 | Invalid or too-large request (`invalid_request`, `payload_too_large`, `header_not_allowed`, `header_value_invalid`). |
| 5 | Denied (`unauthorized`, `forbidden`). |
| 6 | Not found (`not_found`, `release_not_found`), including an app you cannot see. |
| 7 | Conflict (`conflict`, `grant_rejected`). |
| 8 | Unavailable (`timeout`, `systemd_unavailable`, `upstream_unavailable`, `rate_limited`). |
| 9 | Internal daemon error. |
| 10 | Response outside the contract. |
| 11 | `audit verify` found the trail tampered with. |
| 12 | `deploy` or `rollback` finished, but the requested release did not stay active (automatic rollback). The report prints as usual. |
| 13 | `db restore` or `apps remove` without a `--confirm` equal to the app name (`confirmation_refused`). Nothing was sent to the daemon. |
| 14 | systemd refused to start the unit because of the start limit (`start_limit_hit`: a burst of starts within a few seconds). The daemon already tried `reset-failed`; wait a few seconds and retry, or check `systemctl status hephaestus-<name>`. |
| 15 | The pulled release does not match its checksum or signature (`checksum_mismatch`, `signature_invalid`). |
| 16 | `apply` stopped at a failed step, or its audit record was not written (`apply_incomplete`). The report prints as usual and running it again converges. |
| 17 | `plan`: the file differs from the current state (the output carries the diff, with no error message). Not a failure. |
| 18 | `apply` finished without failure but skipped a field that does not apply to an existing app (`apply_skipped`). The report lists the skipped steps. |

An unknown error code (a daemon newer than the CLI) falls back to the exit code for the HTTP status.

## Multiple hosts

`--host <name>` points the command at a `[[peers]]` entry, and `--peers-config <file>` changes the file it reads.

Two commands manage the peers:

- `hephaestus peers list` shows the configured peers.
- `hephaestus peers status` queries each one and exits 3 if any does not answer.

`deploy` (upload), `logs` and the streaming commands refuse `--host` with a usage message. See [deploy.md](deploy.md#second-vps).
