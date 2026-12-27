# Changelog

All notable changes to this project are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and from 1.0.0 on the project follows [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [1.1.0] - 2026-12-27

The API refuses what it does not know, instead of ignoring it. Only the binary changes since 1.0.1: the database, the config file and the unit file are the same, and going back needs no copy. [The upgrade guide](docs/upgrade.md) has the steps, also directly from 0.1.0 and 0.2.0.

**Before the upgrade**, look at the scripts of your own that call the API, and at `socket_path` if you changed it.

### Changed

- **Unknown fields and query parameters.** A request with a field or a parameter that the route does not have now gets a 400 `invalid_request`, and the message names it and the ones that the route accepts. Before, most of them were ignored, so a typo in `memory_max_mb`, for example, changed nothing and gave no error. 1.0.0 announced this ([compatibility](docs/compatibility.md#unknown-fields-and-parameters-in-a-request)). The CLI, the panel and MCP of 1.0.0 and 1.0.1 send nothing that 1.1.0 refuses, and the GitHub webhook still takes extra fields.
- **The directory of the socket.** Every directory in `socket_path` has to belong to root, or to the user of the daemon, without write permission for the group or others. The daemon checks it before it opens anything and does not start otherwise. The message names the directory. The default path is not affected ([daemon.md](docs/daemon.md#the-directory-of-the-socket)).

### Added

- The upgrade guide has one route from 0.1.0 or 0.2.0, and says what works between hosts while their versions differ.
- The end-to-end test upgrades a 0.1.0 install directly, and runs the CLI, MCP, peers and panel of 1.0.0, 1.0.1 and this version against each other.

### Known limits

- The known limits of 1.0.1 still apply, except for the socket: with a directory that the group or others can write to, the daemon no longer starts.

## [1.0.1] - 2026-12-27

Fixes for blue/green and for the API socket. Only the binary changes: the database, the config file and the unit file are the ones of 1.0.0, and going back to 1.0.0 needs no copy. [The upgrade guide](docs/upgrade.md) has the steps.

**Before the upgrade**, look at `socket_allowed_uids` in the daemon's config. A uid other than 0 had no effect until now, and with this version that user can open the API socket, with the roles that `cli:<user>` has.

### Fixed

- **Health checks after a blue/green deploy.** The app moves to the port of the other slot, and `health_url` still has the first one. The continuous check then dropped the URL and only looked at whether the port was open, so an app that answered with errors counted as healthy until the next switch. It now asks the same path on the slot in use, also after a rollback and a restart of the daemon ([#41](https://github.com/The-Hades-Organization/Hephaestus/issues/41)).
- **Deploys by restart after a blue/green deploy.** For the same reason, a deploy that fell back to a restart, or an app changed to the `restart` strategy, was checked on the port of the stopped slot: a good release failed the check and was rolled back.
- **`socket_allowed_uids`.** The users on the list can now open the socket, each one through its own entry in the access list of the file. With the default, only root opens it, as before ([#42](https://github.com/The-Hades-Organization/Hephaestus/issues/42), [who can open the socket](docs/daemon.md#who-can-open-the-socket)).
- **The memory ceiling says its name.** With the default `memory_ceiling_mb` of 640, five apps of 128 MB leave no room for two releases, and a deploy becomes a restart. The notice of the deploy now names the key and says what to do, a rollback has the same notice, and `hephaestus plan` warns before the deploy. The default did not change ([#43](https://github.com/The-Hades-Organization/Hephaestus/issues/43), [when the daemon falls back to restart](docs/deploy.md#when-the-daemon-falls-back-to-restart)).

### Changed

- The READMEs have install commands to copy, a first deploy that sets the variables before the app starts, how to give an agent access over HTTP, what each role can do, and the known limits.

### Known limits

- A `health_url` on a port that is of neither slot of the app is not used by the continuous check, which then only looks at the app's own port. [Health](docs/health.md#what-a-check-does) says why.
- On a file system without POSIX access lists, or with `socket_path` in a directory that others can write to, only root can open the socket. The journal says so when the daemon starts.
- The known limits of 1.0.0 still apply.

## [1.0.0] - 2026-12-27

First stable version. From here on, [what is listed as stable](docs/compatibility.md) only changes in a major version. The code is the one of 1.0.0-rc.2. The database schema, the config file and the unit file did not change since 0.3.2, so coming from there only the binary changes. [The upgrade guide](docs/upgrade.md) has the steps for every version, and the way back.

**Before the upgrade**, check that no app has a name ending in `-b`. Such names are refused since 0.1.0, but one from before shares its unit with the second slot of the app without the `-b`.

**If you ever restored a database** with a version before 0.3.3, or with 1.0.0-rc.1, writes may be missing. The [notes of 0.3.3](https://github.com/The-Hades-Organization/Hephaestus/releases/tag/v0.3.3) say who is affected and what to check.

### What changes since 0.3.3

- [A firewall rule](docs/deploy.md#keep-the-apps-away-from-caddys-admin-api), which you install yourself, keeps the apps away from Caddy's admin API. Without it, one app can change the routes of the others.
- `drain_secs` in an app's declarative file can be at most 300, the limit that the daemon already had. Before, `plan` accepted up to 3600 and `apply` then failed.
- Pulls and the list of releases use the GitHub source stored with `deploy-options` or `apply`. The token of the config file goes only to the repository that the file names.
- The webhook refuses a pre-release that comes from a `workflow_run`, and a delivery cut by a restart can be redelivered.
- `db provision` on an app without its managed role or database does not write over the `DATABASE_URL` of another one: it answers 409.
- Deploys, pulls and rollbacks through a peer host have the time limit of the deploy routes on that host.
- Strig goes from 1.0.2 to 1.1.0. What each role can do is the same.

The sections of [1.0.0-rc.2](https://github.com/The-Hades-Organization/Hephaestus/releases/tag/v1.0.0-rc.2) and [1.0.0-rc.1](https://github.com/The-Hades-Organization/Hephaestus/releases/tag/v1.0.0-rc.1) have the details.

### Known limits

- The end-to-end test shows the firewall rule refusing an app while the daemon still changes routes, with Caddy running as root. The rule was not tested after a reboot, nor with Caddy running as the `caddy` account. After you install it, and after the next reboot, run the check in the guide.
- The API ignores most unknown fields in the body of a request, and some unknown query parameters. [Do not count on that](docs/compatibility.md#not-settled-in-the-http-api): a 1.x version can begin to refuse them.
- 0.3.x and the release candidates no longer receive security fixes. [SECURITY.md](https://github.com/The-Hades-Organization/Hephaestus/blob/v1.0.0/SECURITY.md) has the policy, how to report a flaw in private, and the other known limits.

## [1.0.0-rc.2] - 2026-12-27

Second release candidate for 1.0.0. 0.3.3 is the stable release, and this one has all of its fixes: 1.0.0-rc.1 does not, so upgrade from it before the next database restore. The [notes of 0.3.3](https://github.com/The-Hades-Organization/Hephaestus/releases/tag/v0.3.3) say who is affected and what to check. The database schema, the config file and the unit file did not change since 0.3.2. [The upgrade guide](docs/upgrade.md) has the steps for every version.

### Added

- [A firewall rule](docs/deploy.md#keep-the-apps-away-from-caddys-admin-api) that keeps the apps away from Caddy's admin API, with the systemd unit that loads it at boot. The API has no login, and without the rule one app can change the routes of the others. Hephaestus does not install it by itself: read [the known limits](https://github.com/The-Hades-Organization/Hephaestus/blob/v1.0.0-rc.2/SECURITY.md#known-limits).

### Changed

- `drain_secs` in an app's declarative file goes up to 300, the limit that the daemon already had. Before, `plan` accepted up to 3600 and `apply` then failed.
- The GitHub source stored with `deploy-options` or `apply` is now used by pulls and by the list of releases. Before, only the webhook used it and the others kept to the config file. The token of the file goes only to the repository that the file names.
- The webhook refuses a pre-release that comes from a `workflow_run`, as it already ignored one that came from a `release` event.
- `db provision` on an app without its managed role or database answers 409 when the env has a `DATABASE_URL` of another one. Before, it wrote over it.

### Fixed

- Database restores, and changes made to an app while it deploys: the fixes of 0.3.3.
- A webhook deploy cut by a restart of the daemon can be redelivered. Before, GitHub's redelivery was taken for a duplicate.
- Deploys, pulls and rollbacks through a peer host have the time limit of the deploy routes on that host. Before, they had the shorter default. The calling host still waits only its own `timeout_secs`, 5 s unless you raise it.
- `docs/deploy.md` said to sign each binary with minisign. The daemon checks the signature of the checksums file, `SHA256SUMS.minisig`.

## [1.0.0-rc.1] - 2026-12-27

Release candidate for 1.0.0, to be tested before it. 0.3.2 is still the stable release. Upgrading from 0.3.2 replaces the binary, and going back puts the old one again: the database schema, the config file and the unit file did not change. [The upgrade guide](docs/upgrade.md) has the steps for every version.

From 1.0.0 on, [what is listed as stable](docs/compatibility.md) only changes in a major version. If something there would get in your way, [open an issue](https://github.com/The-Hades-Organization/Hephaestus/issues) before 1.0.0.

### Changed

- [Strig](https://github.com/The-Hades-Organization/Strig), which decides who can do what, goes from 1.0.2 to 1.1.0. What each role can do is the same, and a test now checks it permission by permission.

## [0.3.3] - 2026-12-27

Fixes for database restores and for changes made to an app while it deploys. Upgrade before the next restore. The database schema, the config file and the unit file did not change since 0.3.2. [The upgrade guide](docs/upgrade.md) has the steps, and the [notes of this release](https://github.com/The-Hades-Organization/Hephaestus/releases/tag/v0.3.3) say who is affected and what to check.

### Changed

- During a deploy, whatever touches the app's units or its route answers 409 and changes nothing: start and stop, limits, domains, aliases, response headers, deploy options, creating the database and a restore. Repeat it when the deploy ends. Before, only restart, scaling and the removal did.
- `env set --restart` and `env rollback --restart` during a deploy are refused before they write the file. Before, the file changed and the restart failed.

### Fixed

- Database restore: which units it stops and starts, and when it takes the safety dump.
- A restore or a change of limits that is refused because of another operation is in the audit trail.
- A domain, a header or a deploy option changed during a blue/green deploy could be lost, or leave the route on the wrong port.

## [0.3.2] - 2026-12-27

The daemon now starts on a new machine. Upgrading from 0.3.0 or 0.3.1 replaces the binary and the unit file; the database schema and the config file did not change. [The upgrade guide](docs/upgrade.md) has the steps.

### Added

- [Compatibility](docs/compatibility.md): what stays stable from 1.0 on, the former names that are still accepted, and what breaks and when.

### Changed

- A panel, a CLI or an MCP server that talks to a newer host reads a value it does not know as unknown. Before, one such value made the whole answer fail. `--json` prints it as `unknown` too. Deploy strategies and the subjects and effects of a grant are not covered: 1.x keeps the ones of today.
- The CLI leaves with 8 (unavailable) instead of 9 (internal error) when a host answers `rate_limited`.
- The API accepts 3 `logs --follow` at a time, at most 2 for one caller (a peer host counts as one); before, 2 in total. A client that is behind has to catch up or take 64 lines every 10 seconds to keep the stream.
- `logs --follow` says on stderr when the daemon ends the stream. The exit code is still 0.

### Fixed

- **The daemon did not start on a new machine** (0.3.1 and earlier). Without `/srv/apps`, systemd refused the unit file with `226/NAMESPACE`. The new unit file starts there. An install of 0.3.0 or 0.3.1 that already runs keeps working with the old one.
- MCP over stdio: `stop_app` and `restart_app` without `confirm` ask for it. Before, they answered that the endpoint requires a token of kind `mcp`. The action was refused in both cases.
- Panel: the live log left out some of the lines written in the same second as the last one shown.
- Setting the first domain of an app could fail with `systemd_unavailable` when Caddy closed the connection right after its answer. The answer is used now.
- The message of `systemd_unavailable`, and the one of the panel, blamed systemd for any cause, Caddy included. It now says that the daemon's log has the reason. The code is the same.
- The CLI and the panel said that the default name of the checksums file is `checksums.txt`. It is `SHA256SUMS`.

## [0.3.1] - 2026-12-27

Security release. Upgrade now, above all if someone you do not fully trust has `app.manage` on an app, which the `operator` role includes. The database schema and the config file did not change. [The upgrade guide](docs/upgrade.md) says what to check afterwards.

### Security

- **High. An operator could read secrets of the Caddy process** (0.1.0, 0.2.0 and 0.3.0). The value of a response header went to Caddy as written, and Caddy replaces `{...}` in it: with `app.manage` on a single app, a value such as `{env.NAME}` or `{file.PATH}` put an environment variable or a file that Caddy can read in the public responses of the app. That includes the private keys of its certificates and DNS tokens. The panel, the API, the CLI, MCP, `apply` and a peer token with the `operator` role all accepted such a value. Now `{` and `}` are refused, a stored value that has them is no longer sent to Caddy, and the daemon rebuilds the affected routes when it starts and names the domains in its journal.
- **Medium. Live logs went on after the logout** (0.1.0, 0.2.0 and 0.3.0). A log stream of the panel that was already open kept sending new lines for up to 30 minutes after the session ended. Now it ends with the session.
- **Medium. A client that stops reading could block the logs of everyone else.** In the panel of 0.3.0 four such pages took every place until they disconnected. In the API of 0.1.0, 0.2.0 and 0.3.0 two `logs --follow` did the same, and each held one of the daemon's four worker threads. Now a client that accepts no line for 10 seconds loses the stream, and one panel user can have 3 of the 4 live pages.
- **Low.** Access is checked again after each reading of the logs, so a role revoked in the meantime gets no more lines. The API follow now checks access every 2 seconds; before, it only did when it opened.

### Changed

- The value of a response header cannot have `{` or `}`. `domain header list` and the panel mark a stored one as not applied. `apply` refuses a file that has one, such as a file exported before the upgrade.
- `{` and `}` in the path of a health URL reach Caddy percent-encoded.

### Fixed

- A column title of `domain header list` was in Portuguese in both languages.

## [0.3.0] - 2026-12-27

The interface speaks English, and the panel shows the domains with their certificates. The database schema changed: read [the upgrade guide](docs/upgrade.md) and make the copy first, because 0.2.0 does not open the new schema.

### Added

- `migration_sql` and `migration_lint`: before running an app's migration, the daemon can hand the pending SQL to [Eugene](https://github.com/kaaveland/eugene) and report or refuse the statements that would block a table. Findings come back in `migration_check`.
- Domains page in the panel, and `hephaestus domain list` (`GET /v1/domains`): the state, end of validity and issuer of the TLS certificate that Caddy serves for each host. The address is `caddy_tls_addr`, `127.0.0.1:443` by default.
- `hephaestus --version`, next to the `version` command that already existed.
- `language` in the daemon config, and `--lang` or `HEPHAESTUS_LANG` for the CLI and `hephaestus mcp`: `en` or `pt-BR`.
- `migration_lock_timeout_ms`, for all apps or for one: how long a statement of the migration may wait for a lock. Off by default.

### Changed

- The CLI, the API messages, the panel and the MCP tools are in English by default. To keep them in Brazilian Portuguese, set `language = "pt-BR"` in the daemon config and `HEPHAESTUS_LANG=pt-BR` for the CLI and for `hephaestus mcp` over stdio (with `sudo`, use `--lang pt-BR`, because `sudo` usually drops the variable). Error codes, exit codes and JSON fields are the same in both languages. Logs are always in English.
- The columns of the audit CSV that the panel exports are `id,when,who,action,object,result`, in both languages. They were in Portuguese. The exported files are now `audit.csv` and `audit.json`, instead of `auditoria.csv` and `auditoria.json`.
- A login attempt with a name that is not valid is recorded as `panel:unknown`, instead of `panel:desconhecido`.
- `offsite_command` takes `{file}` and `{name}`. The former `{arquivo}` and `{nome}` are still accepted.
- The packaged unit file has `OOMPolicy=continue`, so that running out of memory in a check started by the daemon does not stop the daemon with it. Replace the unit file when you upgrade.
- The CLI waits up to 10 minutes for a deploy, instead of 5.
- The panel addresses are in English: `/databases`, `/audit`, `/access`, `/system`, `/declarative`, `/new-app` and, for an app, `/database`, `/metrics`, `/health`, `/events`. The former ones redirect.
- The roles `operador` and `leitor` are now `operator` and `reader`. The upgrade renames the stored assignments and grants (schema migration 18). The old names are still accepted in `grants add` and `grants remove`, in the API and in `role` of a peer token. The audit trail keeps the names it was written with. To go back to 0.2.0 you need a copy of the database from before the upgrade: the older binary refuses the new schema.

### Fixed

- The live logs page of the panel. It loads a script that the daemon did not serve, so no line appeared. Up to 4 of these pages can be live at the same time.

## [0.2.0] - 2026-12-27

Security fixes and dependency updates. The database schema and the config file format did not change. Read [the upgrade guide of that version](https://github.com/The-Hades-Organization/Hephaestus/blob/v0.2.0/docs/upgrade.md) first: the unit file changed, and some of the fixes need you to check roles and rotate secrets.

### Added

- Public repository front: `README.md` and `README.pt-BR.md`, `CONTRIBUTING.md`, `SECURITY.md`, this changelog, issue templates and a pull request template.
- Link to the website in both READMEs.
- Upgrade guide (`docs/upgrade.md`), and an end-to-end test that installs 0.1.0, upgrades it to the build under test and goes back.

### Changed

- The documentation under `docs/` is in English, with new file names. The CLI, the panel, the MCP tool descriptions and the code comments stay in Brazilian Portuguese.
- Dependencies: `strig` 1.0, the RustCrypto line (`argon2` 0.6, `chacha20poly1305` 0.11, `hmac` 0.13, `sha2` 0.11), `zbus` 6, `rusqlite` 0.44, `askama` 0.16 and `toml` 1. Authorization keeps its rule (the grant closest to the resource decides), now named in the engine because the default of `strig` 1.0 changed. Stored password hashes, the env history and the audit trail stay valid.
- The panel limits login attempts by name and by source address, so a single address no longer locks a user out for everyone.
- The migration output is no longer stored in the audit trail.
- `apps create --linux-user` refuses an account that already exists or that starts with `hph-`, and removing the app keeps an account chosen this way.

### Fixed

- The packaged unit no longer sets `User=root`. With systemd 255 and later (Ubuntu 24.04, for example), that line left the daemon without `CAP_SETUID`, and every deploy of an app with `migrate` failed with "Operation not permitted". To get the fix, replace the unit file and run `systemctl daemon-reload` before restarting the daemon.

### Security

- A panel user whose last role was revoked no longer gets `admin` back when the daemon starts. Users who lost access before this release and got `admin` back on a restart keep it: check `hephaestus grants list`.
- The webhook ignores a `workflow_run` that does not come from the configured repository or that a pull request triggered. Before, with `webhook_workflow_run` on, a pull request from a fork could choose which published release was installed.
- Restoring a backup no longer runs `pg_restore` as the PostgreSQL superuser. Code in an app's own database could use the restore to become superuser.
- The values of the app's `env` file with 6 characters or more are masked in the migration output. Trails written before this release may hold values that a migration printed: rotate those secrets.
- Login and peer token attempts count before they are checked, so a parallel burst no longer gets past the limit, and filling the limiter's memory no longer turns it off.
- The webhook limits how many bodies it reads at a time and for how long, keeps no state for unknown apps, and does not count invalid signatures, so they do not use up the quota of real deliveries.
- A background process left by a migration no longer holds the app's deploy lock.
- Planning or applying a config file no longer tells a caller without access whether an app name exists.

## [0.1.0] - 2026-11-28

First release. The binary `hephaestus` manages Rust apps on a small VPS, without Docker, through a CLI, an MCP server and a web panel over one daemon API. The workspace is pre-1.0 and the API is not stable.

### Added

- **Core and daemon.** App model, state in SQLite (WAL, migrations embedded in the binary), systemd driver over D-Bus, and the daemon API under `/v1`. The API listens on a unix socket (mode 0600, client uid read with `SO_PEERCRED`) and on HTTP at `127.0.0.1` with bearer tokens stored as SHA-256 hashes. Every request has a body size cap and a time limit.
- **Authorization and audit.** Every operation is authorized by Strig before the resource loads. A resource out of reach answers as if it did not exist, and a decision that cannot be evaluated denies. Roles are `admin`, `operador` and `leitor`. Mutations, denials and grant changes go into an append-only audit trail chained by SHA-256 hashes, which `audit verify` rechecks and which can be listed, filtered and exported (JSON lines and CSV).
- **CLI.** App lifecycle (`apps`, `start`, `stop`, `restart`), `deploy`, `rollback`, `releases`, `env`, `domain`, `db`, `logs`, `health`, `events`, `audit`, `grants`, `peers` and `whoami`, with `--json` output and stable exit codes.
- **MCP server.** `hephaestus mcp` over stdio, and `POST /mcp` on loopback with an `mcp` token. Destructive tools require a `confirm` argument, and what an agent does lands in the same audit trail.
- **Web panel.** Server-rendered with axum, askama and htmx, embedded in the binary: fleet view, per-app state, logs over SSE, metrics, health, events, environment, releases, databases, domains, scale, limits, declarative config, audit trail and a system page for the daemon itself. Login with argon2id password hashes, CSRF protection, session cookies and a login rate limit. A read-only demo mode serves sample data.
- **Deploys.** Upload a release or pull one from GitHub Releases (checksum check, optional minisign signature, webhook), run a migration, check health, and roll back automatically when the new release fails. Blue/green slots with a Caddy upstream switch give zero-downtime deploys for single-instance apps with a domain. Several instances per app are balanced by Caddy.
- **Domains.** Public domain and aliases per app through the Caddy admin API, and response headers per domain.
- **Managed PostgreSQL.** One database and role per app on a native PostgreSQL, with backups and restore.
- **Environment variables.** Stored with mode 0600, never shown by the API, the panel or the audit trail, with a versioned history (encrypted values) that supports diff and rollback.
- **Continuous health.** Periodic checks per app, availability percentages for 24 hours, 7 days and 30 days, and incidents.
- **Event timeline.** Deploys, crashes, restarts, out-of-memory kills and health changes per app.
- **Daemon self-metrics.** Memory, CPU, file descriptors and database size sampled every minute and kept for 7 days. The unit is `Type=notify` with a watchdog.
- **Declarative config.** A `hephaestus.toml` per app, with `plan`, `apply` and `export`, from the CLI, the panel and MCP.
- **Several hosts.** One CLI, panel or MCP can read, and with the operator role operate, another VPS over HTTPS with a peer token.
- **Delivery.** CI (format, clippy and tests), an end-to-end run against real systemd, Postgres and Caddy, a release workflow that builds static musl binaries for x86_64 and aarch64 with `SHA256SUMS`, and migration scripts for moving a Docker Compose app.

[Unreleased]: https://github.com/The-Hades-Organization/Hephaestus/compare/v1.1.0...HEAD
[1.1.0]: https://github.com/The-Hades-Organization/Hephaestus/compare/v1.0.1...v1.1.0
[1.0.1]: https://github.com/The-Hades-Organization/Hephaestus/compare/v1.0.0...v1.0.1
[1.0.0]: https://github.com/The-Hades-Organization/Hephaestus/compare/v1.0.0-rc.2...v1.0.0
[1.0.0-rc.2]: https://github.com/The-Hades-Organization/Hephaestus/compare/v1.0.0-rc.1...v1.0.0-rc.2
[1.0.0-rc.1]: https://github.com/The-Hades-Organization/Hephaestus/compare/v0.3.2...v1.0.0-rc.1
[0.3.3]: https://github.com/The-Hades-Organization/Hephaestus/compare/v0.3.2...v0.3.3
[0.3.2]: https://github.com/The-Hades-Organization/Hephaestus/compare/v0.3.1...v0.3.2
[0.3.1]: https://github.com/The-Hades-Organization/Hephaestus/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/The-Hades-Organization/Hephaestus/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/The-Hades-Organization/Hephaestus/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/The-Hades-Organization/Hephaestus/releases/tag/v0.1.0
