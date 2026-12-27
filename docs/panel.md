# Web panel

The panel is the `crates/painel` crate: axum, askama templates, and htmx, all embedded in the daemon binary (CSS, htmx, the SSE extension, and the Marcellus, Figtree, and Geist Mono fonts). It has no process of its own.

The daemon mounts the panel router on the loopback HTTP listener when at least one user is configured. With no user, the panel routes return 404.

## Configuration

Set these in the daemon's configuration file:

```toml
panel_secure_cookie = true      # false only behind plain HTTP on loopback
panel_session_ttl_secs = 28800  # 8 hours
panel_demo = false              # true serves fake, read-only data (see Demo mode)
language = "en"                 # or "pt-BR"; also the language of the API messages and of MCP over HTTP

[[panel_users]]
name = "ana"                    # becomes the actor panel:ana
password_hash = "$argon2id$..." # PHC hash, never the password
```

To generate the hash, use the `argon2` command-line tool or any tool that emits a PHC argon2id string:

```sh
echo -n 'password' | argon2 "$(openssl rand -hex 8)" -id -e
```

An invalid hash, or a name that cannot serve as an actor, stops the daemon from starting.

## Access and session

### Identity and roles

- The actor in the audit trail is `panel:<user>`. Roles and permissions are the actor's in Strig, as for the CLI and MCP. The panel has no permissions of its own.
- At startup, every panel user who has never had a role gets `admin` through Strig's Governance (`AssignRole`, actor `system`, audited). Users who already have a role keep it, and the assignment runs once per user.
- To take power away from someone, change or revoke their role through the CLI. The daemon does not give `admin` back to a user who has another role, nor to one whose last role was revoked: the audit trail tells the two apart from a new user. To restore access, assign a role through the CLI.

### Session and CSRF

- The session is a cookie: `HttpOnly`, `SameSite=Strict`, with a configurable `Secure` flag and an expiry. Sessions live in memory, so restarting the daemon logs everyone out.
- Every request that changes state needs the `x-csrf-token` header carrying the session token. htmx sends it on every call. Login carries no CSRF token; `SameSite=Strict` covers it.

### Login limits and visibility

- Login and logout are audited.
- Attempts are limited per 60 s (429 with `Retry-After`): 5 from one address against the same name, 20 against the same name from any address, and 20 from one address against any name. An attempt counts before the password is checked, and a successful login gives it back.
- The address is the socket's; when it comes from loopback (Caddy), the last `X-Forwarded-For` value counts. An IPv6 counts as its /64. A request with no address beyond loopback, such as one through an SSH tunnel, is limited by name only.
- An app the user cannot read returns 404, the same as a nonexistent app, on every screen.

## Screens

Addresses are in English in both languages. Up to 0.2 some of them were in Portuguese (`/auditoria`, `/apps/{name}/saude`): opening an old one redirects to the new one.

### Fleet and apps

| Route | What it shows |
| --- | --- |
| `/` | Fleet: the list (with each app's availability state: glyph, label, and 24 h %), a focus panel for the app with a problem, and an audit strip. |
| `/apps/{name}` | State; start/stop/restart actions; domain, aliases, and per-domain response headers (set, remove from the response, or drop the rule); and a danger zone (remove the app by typing its name; the database goes only if its box is checked). |
| `/new-app` | Create an app (name, port ≥ 1024, memory 16–16384 MB, CPU 5–800 %, optional domain). Admin only. |
| `/apps/{name}/scale` | `POST` of the Scale form on the app screen (instances; type the name to scale down). The Fleet shows `n/m healthy` and the app screen shows the instance table. A peer does not serve this route; in demo mode it is read-only. |
| `/apps/{name}/deploy-options` and `/apps/{name}/limits` | `POST` of the "Deploy options" form (health URL, drain, GitHub source; an empty field deletes the choice and falls back to the daemon file; needs `app.deploy`) and the "Limits" form (memory and CPU; restarts the app; needs `app.limits`, admin only) on the Overview tab. Both are hidden on a remote host and in demo mode. |
| `/apps/{name}/deploy-strategy` | `POST` of the "Deploy strategy" form on the Overview tab (blue/green, restart, or the daemon default). It shows the chosen strategy, its origin, what applies now, and the reason when blue/green will not run. The result of a deploy, rollback, or restart shows the drain. Needs `app.deploy`. A peer does not serve this route and the section is hidden on a remote host. In demo mode the section appears and saving returns 501. |

### Data and configuration

| Route | What it shows |
| --- | --- |
| `/apps/{name}/database` | The app's database: create, back up now, backups, and restore (type the app name). |
| `/domains` | Hosts of all apps with the TLS certificate that Caddy serves for each one: state, end of validity, issuer, and what to check when something is wrong. Also read through a peer; a peer older than 0.3.0 shows as unavailable. |
| `/apps/{name}/domains` | The same for one app, as the fragment that the "Domain and aliases" section loads when it is opened. |
| `/databases`, `/access` | Databases of all apps; who I am and grants (read-only). |
| `/apps/{name}/env` | Variables (values always redacted) and a Versions section: a list with time, actor, origin, and changed names. |
| `/apps/{name}/env/versions/{n}` | Name diff of version `n` against the current one, and a button to go back to it. `POST /apps/{name}/env/rollback` proceeds only with the app name typed and `app.env`. Read-only in demo mode (501). |
| `/apps/{name}/config` | Config tab: the `hephaestus.toml` of the current state (env with names only), downloadable at `/apps/{name}/config/hephaestus.toml`. In demo mode it shows a sample file. |
| `/declarative` | Paste a `hephaestus.toml`, compare (`POST /declarative/plan`), and apply (`POST /declarative/apply`, with a confirmation box for anything that takes something offline). Both routes accept a body of up to 64,000 characters. In demo mode the `POST` returns 501. See [declarative.md](declarative.md). |
| `/apps/{name}/releases` | Releases and rollback. The browser does not upload the binary: use the CLI or `POST /v1/apps/{name}/releases` (the panel's body limit is 16 KB). |

### Observability

| Route | What it shows |
| --- | --- |
| `/system?range=1h\|24h\|7d` | Host and services. With `system.read`, the daemon: uptime, version, peaks, a warning when the peak passes 80% of `MemoryMax`, and SVG charts of memory (with the ceiling line) and CPU. |
| `/apps/{name}/logs` | Live logs over SSE. At most 4 pages at a time, 3 for one user. The stream ends with the session, or when the browser does not read for 10 s. |
| `/apps/{name}/metrics?range=1h\|24h\|7d` | SVG charts of memory, CPU, and health. |
| `/apps/{name}/health?range=24h\|7d\|30d` | Availability: state with label and glyph, 24 h/7 d/30 d percentages, hourly bars, mean latency, incidents, and the latest checks. |
| `/apps/{name}/events` | The app's timeline (paginated). The Overview tab shows the last 10; the Metrics and Health tabs have the marker strip, and the Fleet shows the latest relevant event. See [events.md](events.md). |
| `/audit` | Records, filter, and chain seal; also `/audit/{id}` and `/audit/export`. |

The audit filter acts on the loaded page (50 records). Filtering on the server would require changing the core's pagination.

## Operations from other units

Env, logs, releases, rollback, and domain belong to the `cli` and `deploy` units. The panel consumes them through the `AppOps` trait (`crates/painel/src/ops.rs`), whose default body is "unavailable in this version". With no implementation attached (`PanelState::with_ops`), the screens show that state and the actions return 501.

The daemon attaches `ManagerOps` (`crates/painel/src/manager_ops.rs`). Releases (`app.read`), rollback (`app.deploy`), and domain (`app.manage`) call the `Manager`, which decides access and audits with the actor `panel:<user>`.

The Releases tab also lists releases published on GitHub (`list_remote_releases`) and has a "Deploy" button (`POST /apps/{name}/releases/pull`, `app.deploy`). The section appears only if the app has a source configured, and a network failure becomes a notice on the tab itself. In demo mode the list is a sample and the button returns 501.

Env and logs stay "unavailable in this version" until the `cli` unit lands.

## Auditing live logs

A reading session writes one `app.logs` row (actor `panel:<user>`): the one for the backlog that opens the SSE stream. Later polls of the same stream, and the logs page's probe, use `AppOps::poll_logs`. It checks `app.logs` on every call without writing; revoking the role cuts the stream at the next poll.

`logs --follow` in the CLI and `follow=true` in the API open once (one row per opening). MCP has no logs tool.

## Demo mode

`panel_demo = true` serves the sketch's apps, audit, and metrics from fake in-memory data, with a "example data" mark in the header. It is read-only: actions answer "unavailable in demo mode". Use it to show the panel without real apps, and leave it off in production.

To run it locally, see "Demo screenshots" below.

## CSS

`crates/painel/assets/painel.css` is handwritten and versioned. It takes part of the CSS from `design/frota-desktop.html` and `design/frota-celular.html` (tokens, classes, measures) and joins them with a media query (mobile below 720 px). There is no Tailwind and no build step; the file enters the binary through `include_bytes!`.

## Error pages

An error on a whole page (403, 404, 500...) uses the panel layout. With a valid session the header is the logged-in one (active tab, Log out); without a session, the anonymous one. htmx requests receive only the message text.

## Fleet metrics summary

`GET /v1/metrics/summary` (additive, `/v1`) returns, in one call, the 24 h series of every app the caller can read (`app.read`; what they cannot read does not appear, not even as an error).

Each series has 30 points of 48 min (`step_secs = 2880`): mean CPU, memory peak, and the worst health in the bucket. They are computed on demand from the SQLite samples, with no in-memory cache. The response is `{ "step_secs": 2880, "apps": [MetricsSeries...] }`, and an app's series is the same as `GET /v1/apps/{name}/metrics`. The v2 Fleet uses this for its sparklines instead of one query per app.

## Multiple VPSs

### Host selector

With `[[peers]]` configured, the bar gains a host selector and the `/hosts` route shows the Fleet: health and apps of each host. The session is per host (the selector lives in the cookie), and peer responses carry the `x-host` header. When a host has no data, the health strip says so instead of showing zeros.

### Databases through a peer

Databases (the list and an app's Database tab) are read through the peer. The remote daemon decides by the role of the peer token (`reader` can only read). With a peer selected, the tab shows "Remote host: read-only" and offers no backup, restore, or database creation. Those actions stay in the host's own panel.

### Local host only

These routes work only on the local host and return 501 when a peer is selected: grants (`/access`), logs, env, releases, domain, remove, new app, and the database actions (create, backup, restore).

`/hosts` has no cache: each opening queries the peers, four at a time. See the "Second VPS" section of [deploy.md](deploy.md).

### Required headers

Every action that changes state (POST, PUT, DELETE) needs two headers that htmx adds on its own:

- `x-csrf-token`: the session token.
- `x-host`: the host the page was showing.

Without JavaScript the panel is read-only: a form submitted without htmx gets 403, on the local host and with a peer selected. This held before peers existed. `x-host` only stops an old tab from acting on the new host after the session switches hosts.

## Demo screenshots

```sh
cargo run -p hephaestus-painel --example serve_demo
```

This starts the panel with sample data on 127.0.0.1:8799 (`demo` / `demo-senha-1`). `DEMO_PEERS=1` adds two unreachable peers, so you can see the host selector and the Hosts screen. The panel has no dark theme.
