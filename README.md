<p align="center">
  <img src="assets/banner.svg" alt="Hephaestus: one Rust binary that runs your Rust apps on a small VPS, with no Docker. CLI, MCP server and web panel, one audit trail." width="100%">
</p>

# Hephaestus

[![CI](https://github.com/The-Hades-Organization/Hephaestus/actions/workflows/ci.yml/badge.svg)](https://github.com/The-Hades-Organization/Hephaestus/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Rust 1.93+](https://img.shields.io/badge/rust-1.93%2B-orange.svg)

**English** · [Português (Brasil)](README.pt-BR.md)

Hephaestus is a single Rust binary that manages Rust apps (an HTTP API and a PostgreSQL database each) on a small VPS, without Docker. It creates apps, deploys releases, starts, stops and restarts them, reads their logs and resource use, keeps their environment variables and databases, and records every change in an audit trail you can verify.

It is for one person who runs their own Rust apps on one machine, or a few, and wants to see whether everything is up and fix a failure without opening a terminal. The CLI, an MCP server for AI agents and a web panel all call the same daemon API, so the same permissions hold in all three. The CLI has every operation; the panel and MCP have most of them.

[Website](https://hephaestus-hades.vercel.app) · [Architecture](docs/architecture.md) · [CLI](docs/cli.md) · [Panel](docs/panel.md) · [MCP](docs/mcp.md) · [Changelog](CHANGELOG.md)

> [!NOTE]
> The latest release is [v1.1.0](https://github.com/The-Hades-Organization/Hephaestus/releases/tag/v1.1.0). Coming from an earlier version, follow the [upgrade guide](docs/upgrade.md). Read the [limits](#limits) before you put it on a server that matters.

If this tool is useful to you, consider leaving a ⭐: it helps other people find it.

## What it does

- **Apps.** Each app is a systemd service with its own Linux user and its own limits on memory and CPU. It can run several instances behind Caddy.
- **Deploys.** With one instance, a domain and a health URL, the new release starts next to the old one and gets the visitors only after it passes the health check (blue/green). In the other cases the app restarts on the new release. If the new release does not come up, the previous one returns. The binary comes from your machine or from a GitHub release, which a [webhook](docs/deploy.md#ci-webhook) can trigger, and `rollback` goes back to an earlier one.
- **Database migrations.** A command that you configure runs before the switch. A lock timeout and a check of the pending SQL with [Eugene](https://github.com/kaaveland/eugene), which you install, are optional.
- **PostgreSQL.** One database and one role per app, a daily backup with retention, an optional copy to another place, and a restore that takes a safety backup first. It is off until you [set it up](docs/postgres.md).
- **Domains.** Caddy routes with aliases and response headers, and the state and end date of each TLS certificate.
- **Observability.** Live logs, 7 days of memory and CPU, a health check of each app every 30 seconds by default, with 30 days of history, and a timeline of deploys, crashes and restarts.
- **Environment variables.** Encrypted history, with a return to an earlier version. The API, the audit trail and the panel never show a value.
- **Declarative config.** A `hephaestus.toml` for each app: `plan` compares it with the server, `apply` applies it and `export` writes it. It never deploys a release.
- **Several hosts.** The panel and the CLI can also read [another host](docs/deploy.md#second-vps) that runs Hephaestus and, if you allow it, operate it. Some operations, such as logs, sending a binary, `plan` and `apply`, work only on the host itself.

## Install

You need a Linux host with systemd, a native PostgreSQL if you want managed databases, and Caddy, [set up for it](#set-a-domain), if you want public domains. The daemon runs as root because it creates Linux users and installs systemd units for each app.

The release has two static binaries, for x86_64 and aarch64, and a `SHA256SUMS` file. In an empty directory, download the binary, the checksums and the service file, check the binary and install it. On aarch64, replace `x86_64` with `aarch64`:

```sh
curl -fLO https://github.com/The-Hades-Organization/Hephaestus/releases/download/v1.1.0/hephaestus-x86_64-unknown-linux-musl
curl -fLO https://github.com/The-Hades-Organization/Hephaestus/releases/download/v1.1.0/SHA256SUMS
curl -fL --create-dirs -o packaging/hephaestus.service https://raw.githubusercontent.com/The-Hades-Organization/Hephaestus/v1.1.0/packaging/hephaestus.service
sha256sum --check --ignore-missing SHA256SUMS &&
sudo install -m 0755 hephaestus-x86_64-unknown-linux-musl /usr/local/bin/hephaestus &&
hephaestus --version
```

Then save this as `config.toml` in the same directory. It is enough to start; [daemon.md](docs/daemon.md#paths-and-limits) lists the basic keys and says which page has the others:

```toml
socket_allowed_uids = [0]   # users that can open the API socket, by uid
http_port = 8787            # loopback only
```

Read `packaging/hephaestus.service`, which will run as root, and start the daemon:

```sh
sudo install -d -m 0700 /etc/hephaestus /var/lib/hephaestus
sudo install -m 0600 config.toml /etc/hephaestus/config.toml
sudo install -m 0644 packaging/hephaestus.service /etc/systemd/system/hephaestus.service
sudo systemctl daemon-reload
sudo systemctl enable --now hephaestus.service
```

To build from source, you need Rust 1.93 or newer (`rust-toolchain.toml` pins 1.93.0):

```sh
cargo build --release --locked -p hephaestus   # target/release/hephaestus
```

## Quick start

Run these as root, the only user that the default `socket_allowed_uids` lets in. To let another one in, add its uid and give `cli:<user>` a role: see [daemon.md](docs/daemon.md#who-can-open-the-socket). The CLI talks to the daemon through `/run/hephaestus/api.sock`; `cli:root` is `admin` from the first start.

The example is an app called shop. It has to listen on the port that Hephaestus puts in the `PORT` variable, here 9010. Its other variables go in `shop.env`, one `NAME=value` per line; without any, skip that command. `shop-binary` is a Linux binary built for the processor of the server. An app starts with 128 MB of memory and 50% of one CPU; `--memory-mb` and `--cpu-percent` change that.

```sh
hephaestus status                              # health and identity
hephaestus apps create shop --port 9010        # unit, user and directories for the app
hephaestus env import shop shop.env
hephaestus deploy shop ./shop-binary --version v1
hephaestus logs shop -n 50
hephaestus health shop                         # availability and incidents
hephaestus audit verify                        # checks the hash chain
```

`hephaestus deploy` installs the binary as a release under `/srv/apps/shop/releases/v1/` and points `current` at it. If the first deploy fails, the app stays stopped, because there is no earlier release. Without a health URL, the check is only that the service is running and the port is open, so [set one](docs/deploy.md#health-and-automatic-rollback) on the apps that matter:

```sh
hephaestus deploy-options shop --health-url http://127.0.0.1:9010/health
```

[cli.md](docs/cli.md) lists every command.

### Set a domain

`domain set` adds a route to a running Caddy. Caddy needs its admin API on `127.0.0.1:2019` and a server called `srv0` that listens on `:443` only, as in [caddy-base.json](tools/migracao/caddy-base.json), and has to run with `--resume`, or it loses the routes when it restarts. The Caddyfile that comes with the Caddy package does not do this.

`--resume` prefers the config that Caddy saved last over the file. If Caddy has already run with another one, load this file once with `sudo caddy reload --config caddy-base.json` while it runs. That replaces the whole config of Caddy, so do not do it on a server that already serves other sites.

Then:

```sh
hephaestus domain set shop shop.example.com
```

## Three interfaces

All three call the same `/v1` API. The daemon decides access and writes the audit record, whichever interface was used.

| Interface | How it connects | Actor in the audit trail |
|---|---|---|
| CLI | `hephaestus <command>` over the unix socket | `cli:<OS user>` |
| MCP | `hephaestus mcp` over stdio, or `POST /mcp` on loopback with an `mcp` token | `cli:<OS user>` or `mcp:<token name>` |
| Panel | Web UI on `127.0.0.1`, with a password login | `panel:<user>` |

- **CLI.** Every operation, with `--json` for machine output and `--host` to act on a configured peer host. See [cli.md](docs/cli.md).
- **MCP.** An MCP server for AI agents. Destructive tools require a `confirm` argument, and what an agent does shows up in the same audit trail. An agent on the server can start `hephaestus mcp`, which acts as the Linux user that runs it. By default only root can open the socket, and `cli:root` is `admin` unless you changed its role. To give an agent fewer permissions, use HTTP, with a token and a role: see [mcp.md](docs/mcp.md) and [the example below](#give-an-agent-access-over-http).
- **Panel.** Server-rendered HTML with htmx, embedded in the binary, with no JavaScript build. It lists the fleet and shows per-app state, domains and certificates, logs, metrics, health, events, environment, releases, databases and the audit trail. It is off until you [add a user](docs/panel.md#configuration), and it listens only on loopback; reach it from elsewhere through an SSH tunnel. See [panel.md](docs/panel.md).

### Give an agent access over HTTP

Create a token. The command keeps it in `token.txt` and prints its hash. Delete the file after you give the token to the agent:

```sh
openssl rand -hex 32 | tee token.txt | tr -d '\n' | sha256sum
```

Add it to the end of `/etc/hephaestus/config.toml`:

```toml
[[tokens]]
name = "ci-agent"
kind = "mcp"
sha256 = "paste the hash here, without the dash"
```

Restart the daemon and give the token a role. Without one, every call is denied:

```sh
sudo systemctl restart hephaestus.service
sudo hephaestus grants add role mcp:ci-agent reader
```

The agent then calls `POST /mcp` on `127.0.0.1:8787` with the headers `Authorization: Bearer <token>` and `Accept: application/json, text/event-stream`. MCP clients send the second one by themselves.

## Audit trail

Every mutation is authorized and recorded by [Strig](https://github.com/The-Hades-Organization/Strig), the authorization library from the same organization. The trail is append-only and chained by SHA-256 hashes at Strig's `forensic` level, so a changed or removed record breaks the chain. `hephaestus audit verify` (and `GET /v1/audit/verify`) rechecks it and names the kind of break.

Someone with root can still rewrite the whole trail, hashes included.

| Role | Can |
|---|---|
| `admin` | Everything |
| `operator` | Read, start and stop, scale, deploy, logs, domains and databases. No environment variables, memory and CPU limits, new apps, removal, grants or `audit verify` |
| `reader` | Read the apps, the audit trail and the state of the daemon. No logs |

`grants` also gives or denies one permission, on every app or on a single one. A resource the caller cannot see answers as if it did not exist, and a decision that cannot be evaluated denies. See [architecture.md](docs/architecture.md) and [decisions.md](docs/decisions.md).

## Limits

- **No alerts.** If an app goes down, you find out by looking.
- **Any app on the server can reach Caddy's admin API** and change the routes of the others, until you [install the firewall rule yourself](docs/deploy.md#keep-the-apps-away-from-caddys-admin-api). The end-to-end test checks the rule with Caddy running as root. It was not tested after a reboot, nor with Caddy running as the `caddy` account, so run the check in the guide after you install it and after the next reboot. The other known limits are in [SECURITY.md](SECURITY.md#known-limits).
- **Blue/green needs** a running app with one instance, a domain, a health URL and memory for two releases. That counts the memory limits of all apps against `memory_ceiling_mb`, 640 MB by default, whatever the machine has: with five apps of 128 MB, deploys go back to a restart. `hephaestus plan` and the result of the deploy say so. Raise it under [`[instances]`](docs/deploy.md#multiple-instances) in `config.toml` and restart the daemon. A database migration that already ran is not undone, so it has to work with both releases.
- **During a deploy**, most other changes to that app are refused with a 409 error and change nothing. Repeat them when it ends.
- **An app name cannot end in `-b`**, which is reserved for the second slot of blue/green.
- **Live logs have few places:** 3 `logs --follow` at a time, 2 for one caller, and 4 pages in the panel, 3 for one user.
- **Metrics** go back 7 days.
- **Tested on Ubuntu 24.04**, on x86_64 and aarch64, with PostgreSQL 16 and Caddy: the CI installs Hephaestus there and runs the life cycle of a test app ([e2e.md](docs/e2e.md)). Other distributions were not tested.

## Compatibility

In 1.x, what [compatibility.md](docs/compatibility.md) lists as stable (commands, exit codes, `--json` fields, the `/v1` API, MCP tools, config keys and the layout on disk) is only removed or renamed in a new major version, or when keeping it would be unsafe. The API refuses a field or a query parameter that it does not know, and the error names it, so send only the ones of your version.

## Documentation

| Page | Covers |
|---|---|
| [Architecture](docs/architecture.md) | Crates, request flow, permissions, disk layout |
| [CLI](docs/cli.md) | Every command, flag and exit code |
| [Daemon](docs/daemon.md) | Self-metrics, watchdog, memory peak |
| [Declarative config](docs/declarative.md) | `hephaestus.toml`: `plan`, `apply`, `export` |
| [Deploy](docs/deploy.md) | Releases, blue/green, rollback, domains, GitHub releases, instances, a second VPS |
| [Events](docs/events.md) | Per-app event timeline |
| [MCP](docs/mcp.md) | Transports and tools |
| [Migration](docs/migration.md) | Moving a Docker Compose app to Hephaestus |
| [Panel](docs/panel.md) | Screens, login, sessions |
| [PostgreSQL](docs/postgres.md) | Managed databases and backups |
| [Health](docs/health.md) | Continuous availability checks |
| [Upgrade](docs/upgrade.md) | From 1.0.x, 0.3.x, 0.2.0 and 0.1.0: copy, steps, what to check, going back |
| [Compatibility](docs/compatibility.md) | What stays stable from 1.0 on, former names, what breaks and when |
| [End-to-end test](docs/e2e.md) | The CI run against real systemd |
| [Decisions](docs/decisions.md) | Why the design is the way it is |

The documentation, the CLI, the panel and the MCP tools are in English. The CLI, the panel and MCP also speak Brazilian Portuguese: `language = "pt-BR"` in `config.toml` for the daemon, the panel and MCP over HTTP, `HEPHAESTUS_LANG=pt-BR` or `--lang pt-BR` for the CLI and `hephaestus mcp`.

## Contributing

Issues and pull requests are welcome in English or Brazilian Portuguese. Read [CONTRIBUTING.md](CONTRIBUTING.md) first. CI runs:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

## Security and license

Report vulnerabilities in private, as [SECURITY.md](SECURITY.md) says. Never describe one in a public issue. Only the latest 1.x release receives security fixes.

Hephaestus is released under the [MIT License](LICENSE).
