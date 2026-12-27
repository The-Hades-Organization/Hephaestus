# Managed Postgres database

Each app can have its own database in the machine's PostgreSQL 16: a role and a database named
`app_<name>` (a `-` in the name becomes `_`), with `DATABASE_URL` written into the app's env.

The daemon also takes scheduled and manual backups, applies retention, optionally copies them off the VPS,
and restores with a return to the previous state.

The feature is off by default (`[postgres] enabled = false`). While it is off, the database routes answer
`409`.

## Host setup (Ubuntu 24.04)

1. Install PostgreSQL 16 from the PGDG repository (`postgresql-16`, `postgresql-client-16`).
2. Create the administrative role, a superuser named after the daemon's user:

   ```sql
   CREATE ROLE hephaestus SUPERUSER LOGIN;
   ```

3. In `pg_hba.conf`, above the other `local` lines, let the host's root in as `hephaestus` over the
   socket, and let apps in with a password only:

   ```text
   local   all   hephaestus   peer map=hephaestus-root
   local   all   all          scram-sha-256
   ```

4. In `pg_ident.conf`:

   ```text
   hephaestus-root   root   hephaestus
   ```

5. Turn TCP off: set `listen_addresses = ''` and `log_statement = 'none'` in `postgresql.conf`. An app's
   password travels in provisioning SQL and must not reach the log. Reload the service.

The daemon runs as root and talks to the server over the local socket (`/var/run/postgresql`). Each app's
password goes only through `psql`'s standard input, never through a command-line argument.

## Configuration

The `[postgres]` section of the daemon config file. An unknown field is an error.

| Field | Default | What it does |
| --- | --- | --- |
| `enabled` | `false` | Turns the feature on. The section is validated only when this is on. |
| `admin_user` | `hephaestus` | Administrative role. |
| `socket_dir` | `/var/run/postgresql` | Socket directory. It goes into the apps' `DATABASE_URL`. |
| `bin_dir` | `PATH` | Directory of `psql`, `pg_dump`, and `pg_restore`. |
| `backup_dir` | `/var/lib/hephaestus/backups` | Where dumps live, one subdirectory per app. |
| `backup_hour_utc` | `3` | Hour (0 to 23, UTC) of the scheduled backup. |
| `app_backup_hours` | empty | Per-app hour, replacing the default. |
| `keep_daily` / `keep_weekly` | `7` / `4` | Retention: the last backup of each of the last N days and N weeks. |
| `offsite_command` | unset | Off-site copy command. |
| `offsite_timeout_secs` | `300` | Cap on the off-site copy. |
| `command_timeout_secs` | `3600` | Cap on each `psql`, `pg_dump`, and `pg_restore`. |
| `health_attempts` | `15` | Attempts (1 s apart) to check the app after a restore. |

The daemon's unit already lists `/var/lib/hephaestus` in `ReadWritePaths`, so the default `backup_dir`
works. Any other path means editing the unit.

## Routes

All routes sit under `/v1/apps/{name}/database` and use the same authorization as the other app routes:

- With no role, the app answers `404`.
- Reading needs `app.read`.
- Creating, backing up, and restoring need `app.manage`. A reader gets `403`.

| Route | Effect |
| --- | --- |
| `POST /database` | Creates the role and the database and writes `DATABASE_URL`. `201` if it created anything, `200` if everything was already in place (the password does not change). `409` if the app's role or database is missing and the env has a `DATABASE_URL` of another database: remove it first. |
| `GET /database` | Name, role, size, and last backup. Never returns the password. |
| `GET /database/backups` | The app's backups, newest first. |
| `POST /database/backups` | Manual backup. `201`. |
| `POST /database/restore` | Body `{ "backup": "<id>", "confirm": "<app name>" }`. |

The app's env is rewritten atomically with mode 0600, and the other keys are kept.

## Backups

The dump (`pg_dump`, custom format) is written to a partial file and becomes a backup only by rename, so an
interrupted dump never shows up in the listing. The off-site copy and retention follow.

Retention never deletes the backup it just made. A failed off-site copy does not undo the local backup. It
is recorded separately in the audit trail as `database.offsite`.

### Scheduler

The scheduler runs inside the daemon and checks every minute. It backs up an app when today's scheduled
time (UTC) has passed and there is no backup (scheduled or manual) since that time. If an attempt fails, it
waits an hour before trying again.

The audit trail records these backups with the actor `system`, and the Strig decision appears as a named
override, `hephaestus-scheduler`.

### Off-site copy with rclone

`offsite_command` is a command run without a shell. It takes the placeholders `{file}` (required,
the dump file), `{app}`, and `{name}` (the backup file's name):

```toml
[postgres]
enabled = true
offsite_command = "rclone copyto {file} offsite:hephaestus/{app}/{name}"
```

Set up the `offsite` remote with `rclone config`, as the daemon's user.

## Restore, step by step

1. `GET /database/backups` and pick the id.
2. `POST /database/restore` with the id and a `confirm` equal to the app's name. Any other `confirm` gives
   `400`, changes nothing, and is recorded in the audit trail.
3. The daemon then, in order: stops the app and waits for its process to end, takes a safety dump
   (`pre-restore`), restores the chosen backup, starts the app, and waits for it to answer on `127.0.0.1:<port>`.
4. If the restore or the health check fails, the daemon restores the safety dump and starts the app again.
   The response is `409` and the previous state stays in the database. If the rollback itself fails, the
   response is `500`, the app stays stopped, and the safety dump stays in `backup_dir` for a manual restore.
5. On success the response has the restored backup, the safety dump, and `healthy`. An app that was
   stopped stays stopped, and nobody checks it. One that keeps crashing counts as running: it is started and checked, and if it still
   does not answer, the database goes back. To restore without that check, run `hephaestus stop <app>` first.

`pg_restore` does not connect as the administrative superuser, because a dump can carry code the app wrote. Each
restore creates the role `restore_<app role>` with a random password and no privilege beyond membership in the
app's role, connects over the socket with it, and removes it at the end. Anything the role created goes to the
app's role. This needs the `scram-sha-256` line of
`pg_hba.conf` from the host setup. If the role is left owning something in the database, it stays without login
and goes away with the database.

Only one database operation per app runs at a time. A concurrent one gets `409`. A restore also gets `409` during a
deploy of the app, and holds the app's lock until it ends ([deploy.md](deploy.md#one-operation-at-a-time)).

## Limitations

- The HTTP request has a 15 s cap, but a long dump or restore is not cancelled by it. The operation keeps
  running on the server, finishes, and is audited as usual, even if the client already got a timeout. Do not
  repeat a restore that timed out: wait for its `database.restore` record in `hephaestus audit list`. The
  real limit is `command_timeout_secs`.
- A restore overwrites the current database. The safety dump is the only safety net.
- The API tests use a fake `PgAdmin`. Only the e2e run talks to a real PostgreSQL.
- A restore answers `409`, before stopping the app, when the database has privileges granted by a role that does
  not own the object (`GRANT ... WITH GRANT OPTION` passed on by a third role). Only a superuser could recreate
  them. Revoke those grants before the backup. The check looks at the current database, not at the chosen
  backup: a backup made while the grants existed fails even after the revoke, and the app goes back to the
  safety dump. Restore such a backup by hand, as a superuser, and only if you trust its content.
- `pg_restore --clean --if-exists` removes only objects that are in the dump. Tables created after the
  backup stay in the database. The restore runs in a single transaction, so a failure does not leave the
  database half-restored.
- Stopping the daemon during a long dump or restore does not wait for the operation to finish.
- Retention counts `pre-restore` and manual dumps in the same daily and weekly buckets as scheduled ones.
- An off-site copy command that leaves a child process holding the pipe open can keep the app busy.
