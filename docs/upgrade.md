# Upgrading from 0.1.0 to 0.2.0

The upgrade replaces the binary and the daemon's unit file, and restarts the daemon. The apps keep running: each has
its own systemd unit, and the daemon's restart does not touch it. While the daemon is stopped there is no CLI, panel,
MCP, webhook or health check.

There is no data migration. The database schema and the config file format are the same as in 0.1.0, and roles,
grants, password hashes, env history and the audit trail stay valid. The CI upgrades a 0.1.0 install in every
end-to-end run ([e2e.md](e2e.md)).

## Before you start

- Wait for running deploys, backups and restores to finish.
- The copy below includes the database dumps in `/var/lib/hephaestus/backups`. Check that the disk has room.
- If `state_db`, `key_file` or `backup_dir` point somewhere else in your config, copy those paths too, and restore them
  too if you go back.

## Steps

1. Download the binary for your architecture and `SHA256SUMS` from the
   [0.2.0 release](https://github.com/The-Hades-Organization/Hephaestus/releases/tag/v0.2.0), and check it:

   ```sh
   sha256sum --check --ignore-missing SHA256SUMS
   ```

   Then get the unit file of the same version:

   ```sh
   curl -fsSLO https://raw.githubusercontent.com/The-Hades-Organization/Hephaestus/v0.2.0/packaging/hephaestus.service
   ```

2. Stop the daemon and copy its state, config and binary. Stopping first matters: a copy of a SQLite file in use
   can be incomplete. The copy holds secrets, so keep it readable by root only. If `mkdir` says the directory
   already exists, nothing is copied: rename or delete the earlier copy first, so that two versions do not mix.

   ```sh
   sudo systemctl stop hephaestus.service
   sudo mkdir -m 0700 /root/hephaestus-0.1.0 &&
   sudo cp -a /var/lib/hephaestus /root/hephaestus-0.1.0/state &&
   sudo cp -a /etc/hephaestus /root/hephaestus-0.1.0/config &&
   sudo cp -a /usr/local/bin/hephaestus /root/hephaestus-0.1.0/hephaestus &&
   sudo cp -a /etc/systemd/system/hephaestus.service /root/hephaestus-0.1.0/hephaestus.service
   ```

   Do not go on if any of the copies failed.

3. If you edited the unit file, move your changes to a drop-in with `sudo systemctl edit hephaestus.service` before
   replacing it. The usual case is an extra path in `ReadWritePaths`: without it, a daemon whose `state_db` is
   somewhere else does not start. Leave `User=root` out: on systemd 255 and later (Ubuntu 24.04, for example) that line
   made every deploy of an app with `migrate` fail. To see the differences:

   ```sh
   diff /etc/systemd/system/hephaestus.service hephaestus.service
   ```

   Then install the new binary and unit, and start the daemon. On ARM, use the `aarch64` file.

   ```sh
   sudo install -m 0755 hephaestus-x86_64-unknown-linux-musl /usr/local/bin/hephaestus
   sudo install -m 0644 hephaestus.service /etc/systemd/system/hephaestus.service
   sudo systemctl daemon-reload
   sudo systemctl start hephaestus.service
   ```

4. Check the result:

   ```sh
   sudo hephaestus status         # the daemon block shows 0.2.0
   sudo hephaestus apps list
   sudo hephaestus audit verify
   ```

5. Do the checks in the next section, once.

Panel users have to log in again, because sessions live in memory. Restart any `hephaestus mcp` process that an
agent keeps open, so that it uses the new binary. With several hosts, repeat the steps on each one; the API
between them did not change.

## Security checks

0.2.0 closes the holes, but it cannot undo what happened before it.

### Panel users who should not be admin

In 0.1.0, a panel user whose last role was revoked became `admin` again when the daemon restarted. The upgrade
keeps the roles it finds.

```sh
sudo hephaestus grants list
sudo hephaestus grants remove role panel:<user> admin   # for each user who should not have it
```

In 0.2.0 the revoked role stays revoked. To see everything such a user did, export the whole trail for that actor
(`audit list` shows only the latest 50 records by default):

```sh
sudo hephaestus audit export --format jsonl --actor panel:<user>
```

### Secrets that a migration printed

0.1.0 stored the last 1 KiB or so of the output of each successful migration in the audit trail, which every role can read. The
trail is append-only, so the text stays there. Look for it:

```sh
sudo hephaestus audit export --format jsonl | grep migration_output
```

If a password, token or URL with credentials shows up, change it where it was issued, then store the new value and
restart the app. Exported copies of the trail hold the same text. The command below reads `NAME=new-value` from the
keyboard, so that the value does not stay in the shell history: press Enter after it, then Ctrl-D.

```sh
sudo hephaestus env set <app> --stdin --restart
```

If it is the `DATABASE_URL` of a database that Hephaestus manages, have the daemon issue a new password. The app
cannot open new database connections from the second command until the restart.

```sh
sudo hephaestus env unset <app> DATABASE_URL
sudo hephaestus db provision <app>    # the role exists and the URL does not, so it gets a new password
sudo hephaestus restart <app>
```

### Releases installed by the webhook

This applies only to apps with `webhook_workflow_run = true`. In 0.1.0 a pull request from a fork could choose
which published release was installed. Compare the current release with the one you expect:

```sh
sudo hephaestus releases <app>
sudo hephaestus audit export --format jsonl --actor github:<owner>/<repo>
```

### Databases restored with 0.1.0

A restore ran code from the app's own database as the PostgreSQL superuser. If you restored a database whose app
you do not fully trust, list the superusers:

```sh
sudo psql -U hephaestus -d postgres -c 'SELECT rolname FROM pg_roles WHERE rolsuper'
```

Expect only `postgres`, the daemon's `admin_user` (`hephaestus` by default) and roles you made superuser yourself. An
app's role (`app_<name>`) in this list means the hole was used. A clean list does not prove the opposite: code that ran
as superuser could have changed other databases or run commands as the `postgres` system user.

## What behaves differently

- **Database restore** now connects with a temporary role and a password, so it needs the `scram-sha-256` line of
  `pg_hba.conf` from the [host setup](postgres.md#host-setup-ubuntu-2404). It answers `409` when the database has
  privileges granted by a role that does not own the object; [postgres.md](postgres.md#limitations) says what to do.
- **Webhook.** With `webhook_workflow_run = true`, only runs of the configured repository triggered by `push`,
  `release` or `workflow_dispatch` install a release. A release workflow that runs on a schedule, for example, no
  longer does. See [deploy.md](deploy.md).
- **`apps create --linux-user`** refuses an account that already exists or that starts with `hph-`. Removing an app
  keeps the account chosen this way, so remove it by hand if you no longer need it.
- **Migration output** comes back in the deploy result with the app's env values masked (values shorter than 6
  characters are not), and no longer enters the audit trail. When a migration fails, its output is in the daemon's log:
  `journalctl -u hephaestus.service`.
- **Panel login** limits attempts by user name and by source address: see [panel.md](panel.md#login-limits-and-visibility).

## Going back to 0.1.0

Going back brings the security problems above back too, and drops every change made in Hephaestus since the copy:
roles, audit records, domains, releases and backups. The apps' files under `/srv/apps`, their databases, their systemd
units and the routes in Caddy are not in the copy and stay as they are. The daemon would then disagree with the host, so
go back only if, since the copy, you did not create, remove, deploy, roll back, start or stop an app and did not change
domains, headers, instances, limits or the deploy strategy. Undo what you can with 0.2.0 first; a removal or a deploy
cannot be fully undone.

Environment variables keep their current values, because they live in `/srv/apps`. Only the history loses the versions
made since the copy. If you changed a leaked secret, do not roll the environment back to a version from before the
change.

```sh
sudo test -d /root/hephaestus-0.1.0/state &&
sudo systemctl stop hephaestus.service &&
sudo mv /var/lib/hephaestus /root/hephaestus-0.2.0-state &&
sudo mv /etc/hephaestus /root/hephaestus-0.2.0-config &&
sudo cp -a /root/hephaestus-0.1.0/state /var/lib/hephaestus &&
sudo cp -a /root/hephaestus-0.1.0/config /etc/hephaestus &&
sudo install -m 0755 /root/hephaestus-0.1.0/hephaestus /usr/local/bin/hephaestus &&
sudo systemctl start hephaestus.service
```

The new unit file also works with 0.1.0, so it can stay. Before you upgrade again, rename or delete the copies under
`/root`.

Once 0.2.0 has run well for a while, delete `/root/hephaestus-0.1.0`: it holds secrets.
