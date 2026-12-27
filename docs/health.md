# Continuous health

The daemon checks every app on a schedule, keeps the history, and answers "is the app up, and for how
long?" through the API, the CLI, MCP, and the panel.

## States

| State | Meaning |
| --- | --- |
| `healthy` | The last check got a response. |
| `unhealthy` | `failure_threshold` failures in a row. An inactive unit for an app that should be running counts as a failure. |
| `stopped` | The desired state is stopped. The app is not checked and does not count as downtime. |
| `unknown` | No check yet, or the first check failed with no earlier state. |

## What a check does

Each round runs these steps in order for every app:

1. Desired state stopped: the app is `stopped`, with no probe.
2. Unit not running: a failure, with the detail "unit inativa" (inactive unit).
3. HTTP probe: `GET` on the app's `health_url` (`deploy.apps.<app>.health_url`, loopback only, no redirects).
   A 2xx status is ok. Any other status is a failure (for example "status 503").
   After a blue/green switch the app listens on the port of the other slot, and the check follows it there with
   the host and the path of the URL.
4. No `health_url`, or one with a port that is of neither slot of the app: a TCP connection to
   `127.0.0.1:<port>`.

A `health_url` on another port, such as an admin port of the app, is not used here on purpose: whatever answers
there could be another process, and its answer would count as the app's. The daemon warns once per app in the
journal. Deploys do use it: a restart asks that URL as it is, and a blue/green deploy asks its path on the port of
the new slot. Give the URL the port that the app was created with.

Rounds never overlap. Within a round, at most `concurrency` apps are checked at the same time.

## Configuration

The `[health]` section of the daemon config. An unknown key or an out-of-range value stops the daemon from
starting.

| Key | Default | Range |
| --- | --- | --- |
| `enabled` | `true` | |
| `interval_secs` | 30 | 5 to 3600 |
| `timeout_secs` | 3 | 1 to 30 |
| `concurrency` | 2 | 1 to 4 |
| `failure_threshold` | 2 | 1 to 10 |
| `raw_retention_hours` | 48 | 1 to 720 |
| `retention_days` | 30 | 1 to 365 |

## Where to see it

| Interface | How |
| --- | --- |
| API | `GET /v1/apps/{name}/availability?range=24h\|7d\|30d` and `GET /v1/availability/summary`. Needs `app.read`; an app the caller cannot see answers 404, the same as a missing app. |
| CLI | `hephaestus health <app> [--range]` (see [cli.md](cli.md)). |
| MCP | `app_health` (see [mcp.md](mcp.md)). |
| Panel | The app's Health tab, and the state on the Fleet page (see [panel.md](panel.md)). |

The panel always shows the state with a label and a glyph (✓ healthy, ✕ down, ❚❚ stopped, – no check),
never with color alone.

## Known limits

- The history has 1-hour resolution. Windows align to the hour, and the current hour is included whole.
- Raw checks are kept for `raw_retention_hours` only. Incidents and aggregates are kept for `retention_days`.
- The monitor lives inside the daemon. If the daemon goes down, nothing is checked or recorded, and the
  gap shows as "no check", not as downtime.
- There are no alerts or notifications. This is a history reader.

## VPS steps

None beyond updating the binary and restarting the daemon. Migration 7 runs by itself at boot and is
reversible (its `down` deletes the availability history).
