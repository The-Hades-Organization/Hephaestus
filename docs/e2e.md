# End-to-end test

The workflow `.github/workflows/e2e.yml` installs Hephaestus on two runners with systemd and root,
`ubuntu-24.04` (x86_64) and `ubuntu-24.04-arm` (aarch64), and walks through the life cycle of a real app. It runs on `pull_request`, on `push` to `main`, and on demand
(`workflow_dispatch`). The target is to finish in about 15 minutes.

## What it covers

### Clean install

`tests/e2e/clean_install.sh` runs first, on a machine without any Hephaestus file: it takes the install commands and the
`config.toml` from the README, runs them as they are, and deploys an app. Nothing else in the test creates `/srv/apps`
at that point. It also checks that both READMEs download the unit file of the version under test. The download itself is
not part of the test.

### Upgrade from 0.1.0, and panels on different versions

`tests/e2e/from_first.sh` follows [upgrade.md](upgrade.md) from 0.1.0 directly to the build under test, with the unit file of 0.1.0 and
a config of that time: no `language`, a peer token with `role = "leitor"`, a `[[peers]]` entry, a panel user, and a drop-in with
another `MemoryMax`. Two apps keep their processes, and the roles, the trail and the drop-in stay. Before the upgrade, the panel and
the CLI of the new build read the 0.1.0 daemon as a peer; after it, the panel and the CLI of 0.1.0 read the new one. Then it goes back
with the copy, and forward again.

### Upgrade from the stable releases, and back

`tests/e2e/from_stable.sh` runs next, on the same clean machine, from 1.0.1, from 1.0.0 and from 0.3.3. It installs that
release, downloaded and checked against a fixed SHA-256, with an app, an env value and two roles. Then it replaces only the binary with the build under test, deploys, and
puts the old release back without a copy. After each change of version the app keeps its process, the roles and grants are the same
and the trail verifies. At the end, the old release rolls back the release that the new version made.

### Setup

- **Install:** the binary of 0.2.0, downloaded and checked against a fixed SHA-256, then upgraded to the
  build under test (see "Upgrade" below); the unit file of that release (with `MemoryMax=64M`),
  Postgres 16 over a socket only (role `hephaestus` SUPERUSER, `root` mapped by peer), and Caddy with a JSON
  config (admin on `127.0.0.1:2019`, server on `:18080` without TLS, server on `127.0.0.1:18443` with a
  certificate of its internal authority).
- **Test app** (`tests/e2e/app/ola.rs`, standard library only): answers `<MESSAGE> <version>` on `PORT`. The
  version and a wait before the port opens are compiled in. The scripts use `v1`, `v2`, a variant that
  waits 5 s and one that exits at startup. It logs the path of each request.

### Upgrade

`tests/e2e/upgrade.sh` follows [upgrade.md](upgrade.md) on state that the previous release wrote: an app with two
releases, a database with a backup, env history, a role, a grant, a revoked panel user and the audit trail. It checks
that:

- the unit file of 0.2.0 is replaced by the new one, which is then in use;
- the app keeps its process while the daemon is replaced, and the state and the trail survive;
- the revoked role does not come back, and the panel still accepts the old password hash;
- env versions and database backups of the previous release can be restored, and the database password can be changed;
- `--version`, the language (default and `pt-BR`) and a former panel address answer the way the guide says;
- a response header value with braces, stored by the previous release, leaves the Caddy route and is named in the
  journal;
- the previous release refuses the database of the new one;
- restoring the copy brings the previous release back, with the new unit file and with its own.

`run.sh` then runs on the upgraded install.

### Script

`tests/e2e/run.sh` asserts at every step:

1. `apps create`.
2. Deploy of two releases.
3. `env set --restart`.
4. `restart` and deploy with an immediate `curl` to the app's port, returning 200 on the first attempt,
   including on the slow variant.
5. `rollback` (previous, and `--release`).
6. `releases`.
7. `logs --lines 3` within the `[logs] read_timeout_secs` deadline.
8. `db provision/backup/backups/restore`, with and without `--confirm`, checking the data.
9. MCP over the socket: `list_apps` and `restart_app`, with and without `confirm`.
10. `domain set` and `unset`, with `curl` on `:18080`.
11. `audit verify`.

### Scenarios

- **Caddy's admin API.** Without the firewall rule of `packaging/` the app's account reaches it. With the rule it does
  not, while Caddy and the daemon still do: the scenarios below change routes with the rule loaded.
- **Zero downtime.** A second app (`zd`, with a domain and `deploy-strategy blue_green`) receives a `curl`
  loop through Caddy during deploy, `restart` and `rollback`. No request may fail (502 or timeout), and each
  response carries the expected version after every switch.
- **Restore in slot b.** The same app, left in slot `b`, gets a database and a restore: the process of that slot is
  replaced and the other slot stays stopped.
- **Domains during a deploy.** An alias added while a slow deploy runs is refused, and accepted once it ends.
- **Restart burst.** Seven `restart`s in a row, with no pause, go past systemd's start limit (5 in 10 s).
  The next restart must work and the unit must end `active`.
- **Boot.** The app's unit is `enabled` while the app is `running`, and carries `After=`/`Wants=` on
  `postgresql.service` (the app has a database). With the unit stopped by hand and the daemon restarted, the
  app comes back on its own, with `app.start` by the `system` actor in the trail. `stop` disables the unit
  and `start` enables it again.
- **App removal** (`apps remove`):
  - Without a `--confirm` equal to the name, it exits 13 and nothing is removed.
  - With `--confirm`, the unit, the `hph-<app>` user, `/srv/apps/<app>`, the Caddy route and the port go away,
    and the database stays.
  - With `--drop-database` (on a second app, with a domain), the report carries the final backup and the
    database and role disappear from Postgres.
  - The trail has `app.remove` and `audit verify` stays green.
- **App migration.** An app with `migrate` in the daemon's config is deployed, and the command runs as the app's
  user under the packaged unit.
- **Certificates.** Caddy serves one host with its internal authority and none for the other; `domain list` says
  `untrusted`, with the issuer, and `missing`.
- **Safe migration.** With `migration_lint = "block"`, a real Eugene refuses an index without `CONCURRENTLY` and
  accepts the same index with it, and `migration_lock_timeout_ms` shows up in Postgres as `lock_timeout`.
- **On failure**, the artifact `e2e-diagnostico-<arch>` carries the journal of the daemon, Caddy and the apps, and the
  audit trail (`tests/e2e/coleta.sh`).

### Proofs that need a real host

`tests/e2e/proofs.sh` runs last:

- **Activation by systemd.** Each deploy is a new instance of the unit, running the binary of the new release with the
  app's account. A release that exits at startup is rolled back, and a killed process comes back.
- **Env history.** No value is on disk in the clear, in the database or its journal, with the daemon running or stopped.
  Another key does not open a version, and neither does the content of one version put in the place of another.
- **journald.** `logs` has the lines of that app only, with the order and the times of the journal, `--since` cuts, and a line that another process forged with the
  name of the unit stays out, although `journalctl --unit` shows it. `--follow` delivers new lines, refuses a third stream of one caller and gives the place
  back.
- **TLS.** The app answers over HTTPS with a certificate from Caddy's internal authority, which `curl` checks against
  that authority and refuses without it. `domain list` gives the expiry of the certificate that is served.
- **Database restore.** Rows, a view, indexes, a sequence and the owner come back from a backup. A cut backup file
  fails halfway: the data from right before the restore comes back, and so does the app.
- **MCP.** `tests/e2e/mcp_tools.py` calls every tool over stdio, looks for secret values in every
  answer, and checks that the list matches [mcp.md](mcp.md). The
  two GitHub tools are only called on an app without a source, which they refuse.

### Who can open the socket

`tests/e2e/socket.sh`: with the default config the socket is 0600 without an access list, and two ordinary users cannot
connect. With the uid of one of them in `socket_allowed_uids`, that user connects, the other one does not, not even with
the group of root, and the first one can do only what its role allows. Off the list, it is refused again. With a `socket_path` whose
directory does not belong to root, the daemon does not start and writes nothing.

### Health and memory across the slots

`tests/e2e/slots.sh`: the continuous check stays an HTTP request to the path of the `health_url` in slot b, after a
restart of the daemon there, and back in slot a after a rollback. With the port of another process in the URL, it is a TCP
connection to the app. Then another app takes the memory: `plan` and the deploy name `memory_ceiling_mb`, and the deploy by
restart goes through in slot b.

### Different 1.x versions together

`tests/e2e/mixed_versions.sh` runs the CLI of the new build against the daemons of 1.0.0 and 1.0.1, and the CLI of all three against
the new daemon: the commands over the socket (except the ones that read releases from GitHub), what an operator can ask of a peer, every MCP tool, and the pages of the panel
with the daemon as a peer. None of their requests can be refused for a name that the other side does not know. At the end, a made-up
field and a made-up parameter are.

## Running locally

The setup installs packages, masks services and creates users. **Run it only on a disposable VM** (Ubuntu
24.04 with systemd), never on a work machine.

```sh
cargo build --release --locked -p hephaestus
mkdir -p target/e2e-apps
# Also needed: the binary of 0.2.0 in target/hephaestus-previous, and Eugene 0.8.5 in /usr/local/bin/eugene.
# The workflow has the addresses and the hashes of both.
E2E_VERSAO=v1 rustc --edition 2021 -O tests/e2e/app/ola.rs -o target/e2e-apps/ola-v1
E2E_VERSAO=v2 rustc --edition 2021 -O tests/e2e/app/ola.rs -o target/e2e-apps/ola-v2
E2E_VERSAO=v3-lento E2E_ESPERA_SEGUNDOS=5 rustc --edition 2021 -O tests/e2e/app/ola.rs -o target/e2e-apps/ola-lento
E2E_VERSAO=broken E2E_BROKEN=1 rustc --edition 2021 -O tests/e2e/app/ola.rs -o target/e2e-apps/ola-broken
git show v0.2.0:packaging/hephaestus.service >target/hephaestus-previous.service
# To skip the upgrade, set HEPH_BIN to target/release/hephaestus and leave HEPH_UNIT and upgrade.sh out.
sudo HEPH_BIN="$PWD/target/release/hephaestus" APPS_DIR="$PWD/target/e2e-apps" tests/e2e/clean_install.sh
sudo HEPH_BIN="$PWD/target/hephaestus-previous" HEPH_UNIT="$PWD/target/hephaestus-previous.service" \
  tests/e2e/setup.sh   # the binary and the unit file of 0.2.0
sudo HEPH_ANTIGO="$PWD/target/hephaestus-previous" HEPH_NOVO="$PWD/target/release/hephaestus" \
  APPS_DIR="$PWD/target/e2e-apps" tests/e2e/upgrade.sh
sudo APPS_DIR="$PWD/target/e2e-apps" tests/e2e/run.sh
sudo APPS_DIR="$PWD/target/e2e-apps" tests/e2e/proofs.sh
sudo tests/e2e/socket.sh
sudo APPS_DIR="$PWD/target/e2e-apps" tests/e2e/slots.sh
```

It needs `jq`, `curl` and `python3`. The setup is not idempotent: recreate the VM to run it again.
