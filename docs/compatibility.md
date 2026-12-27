# Compatibility

What stays the same between versions, what can change, and when. These rules apply from 1.0.0 on. A 0.x
version could change anything, and the [changelog](../CHANGELOG.md) says what each one did.

Versions follow [Semantic Versioning](https://semver.org/):

- **Patch** (1.0.1): fixes only.
- **Minor** (1.2.0): adds commands, options, routes, fields, tools and config keys. Nothing listed as stable here goes
  away. The database can change, forward only.
- **Major** (2.0.0): the only kind of version that removes or renames something stable. The changelog of an earlier minor
  version announces it, and [upgrade.md](upgrade.md) says how to move.

**Exception: security.** If keeping a behavior is unsafe, a fix can change it in any version. The release notes say so, as
0.3.1 did when it began to refuse `{` and `}` in the value of a response header.

## What is stable

| Part | Stable | Can change in a minor version |
|---|---|---|
| **Commands** | Names of commands and options, exit codes, the fields of `--json`, and `code` in errors | Text for people: `--help`, tables, messages, stderr. New fields in `--json` |
| **HTTP API** (`/v1`) | Routes, methods, fields, query parameters, error codes, and the way to authenticate. [One exception](#not-settled-in-the-http-api) | New routes, optional fields, error codes, and values of a field with a fixed list, such as the kind of an event: a client has to accept what it does not know. The exceptions are deploy strategies and the subjects and effects of a grant: 1.x keeps the ones of today |
| **MCP** | Names of tools and of their arguments, and which tools need `confirm` | Descriptions, new tools and optional arguments |
| **Daemon config** | The keys that these pages describe, their meaning, and the former names listed below | New keys and default values, which the changelog lists. `cgroup_root` and `passwd_file` exist for tests and are not covered |
| **Declarative config** | Files with `version = 1` | New optional sections and fields. A format that is not compatible gets another `version` |
| **Audit trail** | Operation names, fields of an exported record, and the hash chain: `audit verify` keeps checking old records | New operations and fields |
| **Host layout** | `/srv/apps/<app>/` with `releases/`, `current`, `env` and `data/`; units `hephaestus-<app>*.service`; the default user `hph-<app>`; databases `app_<app>`, with `_` in place of `-` | Contents of the unit files, which the daemon writes |
| **Panel** | Page addresses: an old one redirects | Everything else. The HTML and the form routes are not an API |

Not covered: the Rust crates of this repository, which are not published, the text of the daemon's journal, the scripts in
`tools/`, and the tables of the state database, which only Hephaestus should read.

### Unknown fields and parameters in a request

From 1.1.0 on, the API refuses a field in a JSON body, at any level, and a query parameter that the route does not have. The answer
is 400 with the code `invalid_request`, and the message names what is unknown and what the route accepts:

```json
{"code":"invalid_request","message":"unknown field `memory_mb` in the body; accepted here: `memory_max_mb`, `cpu_quota_percent`"}
```

Nothing is changed by a refused request. Up to 1.0.1 most of these names were ignored, so a typo went unnoticed. Three things stay
open:

- **The GitHub webhook** (`/v1/hooks/github/{app}`) takes any other field: GitHub writes the body.
- **MCP over HTTP** (`/mcp`) follows its own protocol. The arguments of a tool were already checked.
- **An empty object** is accepted by a route without a body, because the CLI and the panel send it to a peer.

### Not settled in the HTTP API

- **`POST /v1/mcp/refusals`.** It is internal: `hephaestus mcp` uses it to record a refusal in the audit trail. It can
  change or go away in any version.

## State database

The daemon keeps its state in SQLite (`state_db`) and brings the schema up to date when it starts. Each version has a list
of numbered migrations, and 1.1.0 is at migration 18, the same as 1.0.x and 0.3.x.

- **Forward:** a new version opens the database of every earlier one, without skipping steps. The end-to-end test starts
  from real 0.1.0 and 0.2.0 installs, which have the same schema.
- **Back:** a version refuses a database with a newer migration and does not start. The way back is a copy made before the
  upgrade, as in [upgrade.md](upgrade.md). A patch version does not add migrations, unless a security fix needs one, and then its release
  notes say so. Read those notes before going back: the older version can have the flaw that the newer one fixes.
- **Env history:** its values open only with the key in `key_file`. Copy the two together.
- **Database backups:** files in the custom format of `pg_dump`. A new version restores the ones that an earlier version
  made, and `pg_restore` reads them without Hephaestus.

## Config from a newer version

The daemon refuses a config key that it does not know, so that a typo does not go unnoticed. A config with a key from a
newer version therefore stops an older daemon from starting. Bring back the config together with the database when you go
back.

## Hosts on different versions

A panel or a CLI can read a peer on another version. From 1.0.0 on, any two 1.x versions can talk, in either
direction:

- a screen or a command that the peer does not have answers that it is not available;
- a value that the reading side does not know shows as unknown, and the rest of the answer is still read;
- a value that the peer does not know in a field of a request is refused;
- a new field in the body of a request is refused by a peer from 1.1.0 on that does not know it. A peer on 1.0.x ignores
  it, so the request can succeed without that option. Upgrade the peer before you use a new option on it.

The end-to-end test runs the commands of the CLI (except the ones that read releases from GitHub), every MCP tool, the calls to a peer and the panel with 1.0.0 and 1.0.1 on one
side and the version under test on the other, in both directions.

Versions before 0.3.2 refuse the whole answer when it has a value that they do not know, so upgrade the host with the
panel first when a peer moves to a later version. No value of that kind was added up to 1.1.0. A host on 0.3.0 or later and one on
0.1.0 or 0.2.0 can read each other, except for the Domains page, which needs 0.3.0 or later on both
([what works](upgrade.md#several-hosts)).

## Former names

0.3.0 changed names from Portuguese to English. The former ones are still accepted **as input**. What Hephaestus prints,
`--json` included, has the current ones, except in audit records and events written before the upgrade: those cannot
change.

| Former name | Current name | Where it is accepted |
|---|---|---|
| `operador`, `leitor` | `operator`, `reader` | `grants add` and `grants remove`, the API, and `role` of a peer token in the config |
| `seed-operador-...`, `seed-leitor-...` | `seed-operator-...`, `seed-reader-...` | The id in `grants remove` and in the API |
| `{arquivo}`, `{nome}` | `{file}`, `{name}` | `offsite_command` in the config |
| `/auditoria`, `/apps/{name}/saude` and the other pages of 0.2 | `/audit`, `/apps/{name}/health` | Panel, as a redirect |
| `/?filtro=problema`, `/?filtro=paradas` | The filter links of the Fleet page | Panel |

They keep working in every 1.x version. The earliest version that can remove them is 2.0.0.

## What breaks, and when

| Version | What stops working | What to do |
|---|---|---|
| 0.3.0 | Scripts that compare the role names in `--json`, or read text output in Portuguese | [What behaves differently](upgrade.md#what-behaves-differently) |
| 0.3.0 | Going back to 0.2.0 without a copy | [Going back](upgrade.md#going-back-to-010-or-020) |
| 0.3.1 | Response headers with `{` or `}` in the value | [Check the response headers](upgrade.md#after-the-upgrade-check-the-response-headers) |
| 0.3.2 | Scripts that expect exit code 9 when a host answers `rate_limited`: it is 8 now | [cli.md](cli.md) |
| 0.3.2 | A `logs --follow` whose client reads too slowly: fewer than 64 lines in 10 s while it is behind | [cli.md](cli.md) |
| 0.3.3 | During a deploy of an app, these answer 409: starting and stopping it, limits, domains, aliases, headers, deploy options, creating its database and a restore | [One operation at a time](deploy.md#one-operation-at-a-time) |
| 1.0.0 | A declarative file with `drain_secs` over 300, which `apply` already refused | Lower it |
| 1.0.0 | Pulling from the repository of the config file when another one is stored with `deploy-options`: the stored one is used, without the token of the file | [deploy.md](deploy.md#deploy-pulled-from-github-releases) |
| 1.0.0 | A webhook with `webhook_workflow_run` that deployed pre-releases | Deploy them with `--from-release` |
| 1.0.0 | `db provision` on an app without its managed role or database, over a `DATABASE_URL` of another one | Remove the variable first |
| 1.0.1 | Nothing. But a uid in `socket_allowed_uids`, which had no effect, now lets that user open the socket | [Look at the list before the upgrade](upgrade.md#from-10x-03x-or-a-release-candidate) |
| 1.1.0 | API requests with a field or a query parameter that the route does not have | [Send only known ones](#unknown-fields-and-parameters-in-a-request) |
| 1.1.0 | A `socket_path` below a directory that does not belong to root or to the user of the daemon, or that the group or others can write to: the daemon does not start | [Paths and limits](daemon.md#the-directory-of-the-socket) |
| 2.0.0, at the earliest | The former names above | Use the current names |
