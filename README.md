<p align="center">
  <img src="assets/banner.svg" alt="Hephaestus: one Rust binary that runs your Rust apps on a small VPS, with no Docker. CLI, MCP server and web panel, one audit trail." width="100%">
</p>

# Hephaestus

[![CI](https://github.com/The-Hades-Organization/Hephaestus/actions/workflows/ci.yml/badge.svg)](https://github.com/The-Hades-Organization/Hephaestus/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Rust 1.93+](https://img.shields.io/badge/rust-1.93%2B-orange.svg)

**English** · [Português (Brasil)](README.pt-BR.md)

Hephaestus is a single Rust binary that manages Rust apps (an HTTP API and a PostgreSQL database each) on a small VPS, without Docker. It creates apps, deploys releases, starts, stops and restarts them, reads their logs and resource use, keeps their environment variables and databases, and records every change in an audit trail you can verify.

It is for one person who runs their own Rust apps on one machine, or a few, and wants to know within seconds whether everything is up and to fix a failure without opening a terminal. The CLI, an MCP server for AI agents and a web panel all call the same daemon API, so the same permissions hold in all three. The CLI has every operation; the panel and MCP have most of them.

[Website](https://hephaestus-hades.vercel.app) · [Architecture](docs/architecture.md) · [CLI](docs/cli.md) · [Panel](docs/panel.md) · [MCP](docs/mcp.md) · [Changelog](CHANGELOG.md)

> [!NOTE]
> The stable release is [v0.3.3](https://github.com/The-Hades-Organization/Hephaestus/releases/tag/v0.3.3). [v1.0.0-rc.2](https://github.com/The-Hades-Organization/Hephaestus/releases/tag/v1.0.0-rc.2) is a release candidate, to try before 1.0.0. The API is stable from 1.0.0 on, and [compatibility.md](docs/compatibility.md) says what that covers. Coming from an earlier version, follow the [upgrade guide](docs/upgrade.md).
>
> - **Works today, with tests:** apps on one host, or on several hosts from one panel, with systemd, Caddy and a native PostgreSQL; the audit trail; per-app declarative config; blue/green deploys; a check of the pending SQL before a migration, with [Eugene](https://github.com/kaaveland/eugene); domains with the state of their TLS certificates; continuous health checks; the event timeline. CI also runs an end-to-end test on x86_64 and aarch64, against real systemd, PostgreSQL and Caddy.
> - **Still open:** metrics beyond the 7 days of samples that the daemon keeps.

## Install

You need a Linux host with systemd, a native PostgreSQL if you want managed databases, and Caddy if you want public domains. The daemon runs as root because it creates Linux users and installs systemd units for each app.

The [release workflow](.github/workflows/release.yml) builds two static musl binaries, `hephaestus-x86_64-unknown-linux-musl` and `hephaestus-aarch64-unknown-linux-musl`, with a `SHA256SUMS` file. A `v*` tag also creates the GitHub release, which carries both files.

```sh
# Download the binary for your architecture and SHA256SUMS from the latest release, then:
sha256sum --check --ignore-missing SHA256SUMS
sudo install -m 0755 hephaestus-x86_64-unknown-linux-musl /usr/local/bin/hephaestus
```

To build from source, you need Rust 1.93 or newer (`rust-toolchain.toml` pins 1.93.0):

```sh
cargo build --release --locked -p hephaestus
```

Set up the daemon:

```sh
# Outside a clone of this repository, get the unit file of your version first:
# curl -fsSL --create-dirs -o packaging/hephaestus.service https://raw.githubusercontent.com/The-Hades-Organization/Hephaestus/v0.3.3/packaging/hephaestus.service
# or, for the release candidate:
# curl -fsSL --create-dirs -o packaging/hephaestus.service https://raw.githubusercontent.com/The-Hades-Organization/Hephaestus/v1.0.0-rc.2/packaging/hephaestus.service
sudo install -d -m 0700 /etc/hephaestus /var/lib/hephaestus
sudo install -m 0600 config.toml /etc/hephaestus/config.toml
sudo install -m 0644 packaging/hephaestus.service /etc/systemd/system/hephaestus.service
sudo systemctl daemon-reload
sudo systemctl enable --now hephaestus.service
```

A minimal `config.toml`; [daemon.md](docs/daemon.md#paths-and-limits) lists the basic keys and says which page has the others:

```toml
socket_allowed_uids = [0]   # who may use the unix socket (default: root)
http_port = 8787            # loopback only
```

## Quick start

Run these as root, which the default `socket_allowed_uids` allows. The CLI talks to the daemon through `/run/hephaestus/api.sock`; `cli:root` is `admin` from the first start.

```sh
hephaestus status                              # health and identity
hephaestus apps create shop --port 9010        # unit, user and directories for the app
hephaestus deploy shop ./shop-binary --version v1
hephaestus env set shop --stdin < shop.env --restart
hephaestus logs shop -n 50
hephaestus health shop                         # availability and incidents
hephaestus audit verify                        # checks the hash chain
```

`hephaestus deploy` installs the binary as a release under `/srv/apps/shop/releases/v1/` and points `current` at it. With a health URL configured, a failed release rolls back by itself. Other commands include `rollback`, `releases`, `domain`, `db`, `scale`, `events`, `plan`, `apply`, `export`, `grants` and `peers`; [cli.md](docs/cli.md) lists them all.

## Three interfaces

All three call the same `/v1` API. The daemon decides access and writes the audit record, whichever interface was used.

| Interface | How it connects | Actor in the audit trail |
|---|---|---|
| CLI | `hephaestus <command>` over the unix socket | `cli:<OS user>` |
| MCP | `hephaestus mcp` over stdio, or `POST /mcp` on loopback with an `mcp` token | `cli:<OS user>` or `mcp:<token name>` |
| Panel | Web UI on `127.0.0.1`, with a password login | `panel:<user>` |

- **CLI.** Every operation, with `--json` for machine output and `--host` to act on a configured peer host. See [cli.md](docs/cli.md).
- **MCP.** An MCP server for AI agents. Destructive tools require a `confirm` argument, and what an agent does shows up in the same audit trail. See [mcp.md](docs/mcp.md).
- **Panel.** Server-rendered HTML with htmx, embedded in the binary, with no JavaScript build. It lists the fleet and shows per-app state, domains and certificates, logs, metrics, health, events, environment, releases, databases and the audit trail. It listens only on loopback; reach it from elsewhere through an SSH tunnel. See [panel.md](docs/panel.md).

## Audit trail

Every mutation is authorized and recorded by [Strig](https://github.com/The-Hades-Organization/Strig), the authorization library from the same organization. The trail is append-only and chained by SHA-256 hashes at Strig's `forensic` level, so a changed or removed record breaks the chain. `hephaestus audit verify` (and `GET /v1/audit/verify`) rechecks it and names the kind of break.

Roles are `admin`, `operator` and `reader`. A resource the caller cannot see answers as if it did not exist, and a decision that cannot be evaluated denies. The API, the audit trail and the panel never show the value of an environment variable. See [architecture.md](docs/architecture.md) and [decisions.md](docs/decisions.md).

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
| [Upgrade](docs/upgrade.md) | From 0.3.x and from 0.2.0: copy, steps, what to check, going back |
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

Report vulnerabilities privately through GitHub Security Advisories, never in a public issue. See [SECURITY.md](SECURITY.md).

Hephaestus is released under the [MIT License](LICENSE).
