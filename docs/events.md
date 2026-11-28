# Event timeline

Every app has a timeline: what happened, when, and who did it. It is available in all three interfaces on
the same API: `GET /v1/apps/{name}/events` and `GET /v1/events` (the feed), `hephaestus events`, the MCP
tool `list_events`, and the panel pages.

Reading needs `app.read` on the app (admin, operator, and reader roles have it). The catalog has no new
permission, and reading writes nothing to the audit trail.

## Event types

| Type | When | Source |
| --- | --- | --- |
| `deploy` | A new release became active. | Hephaestus action |
| `deploy_failed` | A release was refused or rolled back automatically. | Hephaestus action |
| `deploy_staged` | Blue/green: the new release came up in the idle slot and passed the health check. | Hephaestus action |
| `deploy_switched` | Blue/green: the Caddy route now points at the new release. | Hephaestus action |
| `deploy_drained` | Blue/green: the old release got `SIGTERM`, drained, and stopped. The detail has the connections at the start, the time, and how many were cut. | Hephaestus action |
| `rollback` | Return to an earlier release, manual or automatic. | Hephaestus action |
| `start`, `stop`, `restart` | App control. `restart` and `env set --restart` also emit `deploy_staged`, `deploy_switched`, and `deploy_drained` when they swap slots. | Hephaestus action |
| `env_changed` | Variables changed. The detail has names only. | Hephaestus action |
| `crash` | The unit failed, or systemd restarted it after a failure. | Sampler |
| `restart_burst` | Three or more systemd restarts between two samples. | Sampler |
| `oom_kill` | The `oom_kill` counter in the cgroup's `memory.events` grew. | Sampler |
| `health_down`, `health_up` | The availability check started failing, or started answering again. | Continuous health |

Events from actions are born at the same point that writes the audit record, and they keep its id
(`audit_id`). Observed events come from the sampler, which runs every minute.

Each event has the app, the type, a UTC timestamp, the actor (when there is one), a short detail with no
secrets, and the release involved. Writing is idempotent per app, type, and timestamp or reference, so
reprocessing does not duplicate.

## Reading events

| Where | How |
| --- | --- |
| App events | `GET /v1/apps/{name}/events?since=&types=&limit=&before_id=` |
| Feed | `GET /v1/events`: the same, for every app the caller can read. |
| Summary | `GET /v1/events/summary`: the latest relevant event per app. It feeds the Frota page. |
| CLI | `hephaestus events [<app>] [--since] [--type a,b] [-n N] [--json]` |
| MCP | `list_events` with `app`, `since`, `types`, `limit`, and `before_id`. |

Query parameters:

- `since` takes a window (`90s`, `10m`, `2h`, `1d`) or an RFC 3339 timestamp.
- `types` is a comma-separated list.
- `limit` runs from 1 to 200 (default 50).

The response runs from newest to oldest, and `next_before_id` points at the next page.

The summary covers deploys, deploy failures, rollbacks, crashes, out-of-memory kills, health changes, and
restart bursts.

## In the panel

- **Métricas and Saúde tabs:** a strip of markers under the charts, over the same window. Each type has its
  own shape (triangle, diamond, circle, square, cross) and a filled or hollow outline. Color only
  reinforces. The strip has an accessible label with the count, each marker carries "label · time" in its
  `<title>`, and the legend lists only the types present. Detail never goes into the SVG.
- **App overview:** the 10 latest events, with a link to the Eventos tab (the full, paginated list).
- **Frota:** a "Último evento" column per app, with the label and the time.

## Retention

Events are kept for 30 days, and pruning runs on every sample. To change it:

```toml
[events]
retention_days = 30   # 1 to 365
```

The section is optional. There is no manual step on the VPS.

## Known limits

- `crash` comes from the unit's `Failed` state and systemd's `NRestarts` counter. A crash that systemd
  restarts, and that the unit hides between two samples, shows up only through the counter.
- `oom_kill` needs a readable `memory.events` in the app's cgroup. Without it the event does not exist.
- An app's first sample only records the baseline. Whatever happened before it does not become an event.
- If the daemon is down between two samples, observed events in that gap are lost. Action events are not,
  because they are born at the moment of the action.
- Markers are capped at 200 per chart. Above that, the newest show.
