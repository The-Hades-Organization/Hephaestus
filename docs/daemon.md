# The daemon itself

The daemon measures itself and shows the result in three interfaces: `GET /v1/daemon`, `hephaestus status`
(the `daemon` block), the MCP tool `daemon_status`, and the panel's `/system` screen. It requires the
`system.read` permission (admin, operator and reader). Reading writes nothing to the audit trail.

## Paths and limits

Top-level keys of `/etc/hephaestus/config.toml`, all optional. The other pages describe the rest: tokens, peers, deploys,
instances and `[env_history]` in [deploy.md](deploy.md), the panel in [panel.md](panel.md), `[postgres]` in [postgres.md](postgres.md), `[health]`
in [health.md](health.md) and `[events]` in [events.md](events.md).

| Key | Default | What it is |
|---|---|---|
| `apps_root` | `/srv/apps` | Directory of the apps. |
| `state_db` | `/var/lib/hephaestus/state.db` | State database. |
| `socket_path` | `/run/hephaestus/api.sock` | Unix socket of the API. The CLI needs `--socket` if you change it. |
| `socket_allowed_uids` | `[0]` | Users that the socket accepts, by uid. |
| `http_port` | `8787` | HTTP port, on `127.0.0.1` only. |
| `systemd_unit_dir` | `/etc/systemd/system` | Where the units of the apps go. |
| `request_timeout_secs` | `15` | Limit of an ordinary request. |
| `systemd_timeout_secs` | `10` | Limit of a call to systemd. |
| `max_body_bytes` | `65536` | Largest body of a request, uploads aside. |
| `[logs] read_timeout_secs` | `30` | Limit of a log reading without `--follow`. |

A path outside the defaults also has to be in `ReadWritePaths` of the unit file.

## Samples

One sample per minute goes into the `daemon_samples` table (migration 8, reversible; its `down` deletes the
history). Retention is 7 days, the same as the app metrics, and pruning runs on every sample.

Each sample holds:

- RSS, threads and open file descriptors of the process, read from `/proc/self`;
- the process's cumulative CPU. The percentage is computed between neighboring samples (USER_HZ = 100);
- the size of the SQLite file;
- the number of audit-trail records (`sqlite_sequence`), not bytes;
- `memory.current`, `memory.peak` and swap of the unit's cgroup, when readable.

## Response of `/v1/daemon`

The response carries:

- version, pid, start time and uptime;
- the cgroup's `MemoryMax`, the peak, `peak_ratio` and `peak_warning`;
- the latest reading;
- the series for the requested `range` (`1h`, `24h` or `7d`; default `1h`).

`peak_warning` turns on when the peak passes 80% of the ceiling. Fields that depend on the cgroup are absent
when it is not readable.

## Panel

`/system` shows uptime, version, pid, peaks, the 80% warning and two SVG charts rendered on the server:
memory (with the `MemoryMax` line) and CPU. A user without `system.read` does not see the daemon section.

## Watchdog

The unit is `Type=notify` with `NotifyAccess=main` and `WatchdogSec=30`. The daemon speaks the `sd_notify`
protocol directly on the `NOTIFY_SOCKET` socket, with no crate:

- `READY=1` once the unix socket and the HTTP port are up;
- `WATCHDOG=1` every half of `WATCHDOG_USEC` (15 s), from a runtime task. If the runtime hangs, the messages
  stop and systemd restarts the daemon;
- `STOPPING=1` when shutdown begins.

Outside systemd (no `NOTIFY_SOCKET`), none of this does anything.

## Memory peak at startup

Measured on the `vps-b` host: `MemoryPeak` equal to `MemoryMax` (64 MB) right after a restart. The cause was
the panel's password hash: argon2 allocates the whole hash memory at once, and a dummy hash computed at
startup plus simultaneous logins added up past the ceiling.

Now there is no dummy hash at startup, and only one password verification runs at a time.

## Observed events

On each sample the daemon also compares each app's state with the previous reading and records the observed
events (a crash, consecutive restarts, running out of memory). Retention is `[events] retention_days` (1 to
365, default 30), pruned on every sample. See [events.md](events.md).

## Known limits

- `memory.peak` needs kernel 5.19 or newer. Without it, the peak is the largest `memory.current` sampled,
  which misses peaks between samples.
- CPU uses `USER_HZ = 100` and is a per-minute average, not an instant.
- The audit trail is measured in records, not bytes.
- No alerts about the daemon itself.
