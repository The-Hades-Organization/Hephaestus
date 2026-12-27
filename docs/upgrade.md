# Upgrading to 1.1.0

What each version changes is in the [changelog](../CHANGELOG.md).

- [From 1.0.x, 0.3.x or a release candidate](#from-10x-03x-or-a-release-candidate): replace the binary, and the
  unit file too if you come from 0.3.0 or 0.3.1.
- [From 0.1.0 or 0.2.0](#from-010-or-020): copy the state first, because the database changes. One upgrade is enough: do not
  stop at a version in between.

Coming from 0.3.0 or earlier, read [what to check](#after-the-upgrade-check-the-response-headers) after the upgrade: 0.3.1
was a security release. If you restored a database with any version before 0.3.3, or with 1.0.0-rc.1, the
[notes of 0.3.3](https://github.com/The-Hades-Organization/Hephaestus/releases/tag/v0.3.3) say what to check.

## From 1.0.x, 0.3.x or a release candidate

Before you start:

- **Programs of your own that call the API** (scripts with `curl`, for example). From 1.1.0 on, the API answers 400 to a field
  or a query parameter that it does not know, instead of ignoring it. The answer names it. The CLI, the panel, MCP and
  peers on another version keep working, and so does the GitHub webhook.
- **`socket_path`**, only if you changed it in `/etc/hephaestus/config.toml`. Every directory of the path has to belong to root,
  without write permission for the group or others, or the daemon does not start. `namei -l /your/path/api.sock` shows the owner and the
  mode of each one. The default, `/run/hephaestus/api.sock`, needs nothing.
- **`socket_allowed_uids`**, only if you come from 1.0.0 or earlier. Up to then, a uid there other than 0 had no effect. From
  1.0.1 on, that user can open the API socket, as `cli:<user>` and with the roles that you gave to that name: see them with
  `hephaestus grants list`. Remove the uids that you do not want.

Coming from 0.3.x or a release candidate, also look at the names of your apps with `hephaestus apps list`. No app can be created with a name that ends
in `-b` since 0.1.0, but if you have one from before that, such as `shop-b`, it has the same unit as the second slot of
an app named `shop`. If you have both, recreate `shop-b` under another name before `shop` deploys without downtime.

The database and the config file are the same in every 0.3.x, in the release candidates, in 1.0.x and in 1.1.0. The
unit file is the one of 0.3.2.

1. In an empty directory, because the files have the same names in every release, download the binary and `SHA256SUMS`
   from the [1.1.0 release](https://github.com/The-Hades-Organization/Hephaestus/releases/tag/v1.1.0), and check
   the binary. On ARM, use the `aarch64` file here and below. Go on only if the answer is `OK`:

   ```sh
   sha256sum --check --ignore-missing SHA256SUMS
   ```

2. Only from 0.3.0 or 0.3.1: get the unit file and compare it with yours.

   ```sh
   curl -fsSLO https://raw.githubusercontent.com/The-Hades-Organization/Hephaestus/v1.1.0/packaging/hephaestus.service
   diff /etc/systemd/system/hephaestus.service hephaestus.service
   ```

   Only the comment about `/srv/apps` and the `ReadWritePaths` line differ, unless you edited the file. If you did, move
   your changes to a drop-in first (`sudo systemctl edit hephaestus.service`). Then replace it:

   ```sh
   sudo install -m 0644 hephaestus.service /etc/systemd/system/hephaestus.service
   sudo systemctl daemon-reload
   ```

3. Replace the binary and restart the daemon. The apps keep running.

   ```sh
   sudo install -m 0755 hephaestus-x86_64-unknown-linux-musl /usr/local/bin/hephaestus
   hephaestus --version          # hephaestus 1.1.0
   sudo systemctl restart hephaestus.service
   sudo hephaestus status         # the daemon block shows 1.1.0
   sudo hephaestus audit verify
   ```

Panel users have to log in again. Restart any `hephaestus mcp` process that an agent keeps open. With several hosts, repeat
the steps on each one, the host with the panel first. Coming from 0.3.0 or 0.3.1, if a script uses `logs --follow` or the
exit code 9, read [what breaks, and when](compatibility.md#what-breaks-and-when).

Then consider the [firewall rule for Caddy's admin API](deploy.md#keep-the-apps-away-from-caddys-admin-api), above all if
someone deploys to only some of the apps.

### Going back to 1.0.1, 1.0.0 or 0.3.3

No copy is needed: they open the state of 1.1.0, with the changes you made since. Download the binary of the
[1.0.1](https://github.com/The-Hades-Organization/Hephaestus/releases/tag/v1.0.1) or of the
[1.0.0 release](https://github.com/The-Hades-Organization/Hephaestus/releases/tag/v1.0.0); for 0.3.3, the one of the
[0.3.3 release](https://github.com/The-Hades-Organization/Hephaestus/releases/tag/v0.3.3) into another empty directory,
check it as in step 1, and repeat step 3 with it: `--version` and `status` then show that version. The unit file stays.
The CI goes from each of the three to the new version and back in every end-to-end run ([e2e.md](e2e.md)).

0.3.3 no longer receives security fixes ([SECURITY.md](../SECURITY.md#supported-versions)), so come back to 1.x when you
can. Even if you came from an earlier version, do not go further back than 0.3.3: 0.3.0 has the flaws that 0.3.1 fixed,
and every version before 0.3.3, 1.0.0-rc.1 included, can lose data in a database restore.

## After the upgrade: check the response headers

Up to 0.3.0, someone with `app.manage` on one app (the `operator` role has it) could make Caddy publish its own secrets
in a response header, with a value such as `{env.NAME}` or `{file.PATH}`. 0.3.1 stops applying those values.

1. See which domains have one now. The daemon names them when it starts, and sends their routes to Caddy again:

   ```sh
   sudo journalctl _SYSTEMD_INVOCATION_ID="$(systemctl show -p InvocationID --value hephaestus.service)" |
     grep -E 'not applied|rebuilt|rebuild'
   ```

   No line means that no stored value has `{` or `}`. A line with "could not rebuild the route yet" means that Caddy did
   not answer; the daemon tries again every 30 seconds. For each domain named, set the header again without braces
   (`hephaestus domain header set`), or remove the rule (`hephaestus domain header unset`).

2. See whether one was ever set, and by whom. The audit trail keeps the values. In the last column, `ok` means that the
   value was applied. Each host has its own trail, so repeat this on every host:

   ```sh
   sudo hephaestus audit export --format jsonl | jq -r 'select(.operation == "app.header_set"
     and (.params.value // "" | test("[{}]"))) | [.at, .actor, .params.host, .params.name, .params.value, .result] | @tsv'
   ```

3. If a value there reads a file or a variable, or if you gave `operator` to someone you do not trust, treat what Caddy
   can read as known to others: the variables of the Caddy service, the files that its user can read, and its data
   directory, with the private keys of the certificates, the key of the ACME account and the key of the internal CA
   (`tls internal`). Replace it in this order:

   1. Create new DNS and API tokens, put them in the Caddy service, and delete the old ones.
   2. Stop Caddy, move `certificates`, `acme` and `pki` out of its data directory to a directory that only root reads,
      and start it again. Deleting the files with Caddy running is not enough, because it keeps the certificates in
      memory. Caddy then asks for new certificates with new keys. Look at the weekly limits of your certificate
      authority first if you have many domains.
   3. Check in the Domains page, or with `hephaestus domain list`, that each domain has a new certificate.
   4. Revoke the old certificates with the files you moved, for example with
      `certbot revoke --cert-path <file.crt> --key-path <file.key> --reason keycompromise`.
   5. Delete the files you moved. Clients that trusted the old internal CA have to trust the new one.

## From 0.1.0 or 0.2.0

The upgrade replaces the binary and the daemon's unit file, and restarts the daemon. The apps keep running: each has
its own systemd unit, and the daemon's restart does not touch it. While the daemon is stopped there is no CLI, panel,
MCP, webhook or health check.

On its first start, 1.1.0 changes the database (schema migration 18, which renames two roles). **0.1.0 and 0.2.0 refuse to
open the changed database, so the copy in step 2 is the only way back.** The config file works as it is, `role = "leitor"` or
`"operador"` of a peer token included. The CI upgrades an install of each of the two, and goes back with the copy, in every
end-to-end run ([e2e.md](e2e.md)).

### Before you start

- Wait for running deploys, backups and restores to finish.
- The copy below includes the database dumps in `/var/lib/hephaestus/backups`. Check that the disk has room.
- If `state_db`, `key_file` or `backup_dir` point somewhere else in your config, copy those paths too, and restore them
  too if you go back.
- Look at `socket_allowed_uids` in the config. A uid there other than 0 had no effect, and now that user can open the API
  socket, with the roles that `cli:<user>` has. Remove the uids that you do not want.
- If you changed `socket_path`, every directory of the path has to belong to root, without write permission for the group or others
  (`namei -l /your/path/api.sock`), or the daemon does not start.
- If you have an app whose name ends in `-b`, such as `shop-b`, it has the same unit as the second slot of an app named `shop`.
  If you have both, recreate `shop-b` under another name before `shop` deploys without downtime.
- If a script reads the text output of the CLI or calls the API, see [What behaves differently](#what-behaves-differently): the
  default language is now English, and the API refuses what it does not know.

### Steps

1. Download the binary for your architecture and `SHA256SUMS` from the
   [1.1.0 release](https://github.com/The-Hades-Organization/Hephaestus/releases/tag/v1.1.0), and check it:

   ```sh
   sha256sum --check --ignore-missing SHA256SUMS
   ```

   Then get the unit file of the same version:

   ```sh
   curl -fsSLO https://raw.githubusercontent.com/The-Hades-Organization/Hephaestus/v1.1.0/packaging/hephaestus.service
   ```

2. Stop the daemon and copy its state, config and binary. Stopping first matters: a copy of a SQLite file in use
   can be incomplete. The copy holds secrets, so keep it readable by root only. If `mkdir` says the directory
   already exists, nothing is copied: rename or delete the earlier copy first, so that two copies do not mix.

   ```sh
   sudo systemctl stop hephaestus.service
   sudo mkdir -m 0700 /root/hephaestus-before-1.1.0 &&
   sudo cp -a /var/lib/hephaestus /root/hephaestus-before-1.1.0/state &&
   sudo cp -a /etc/hephaestus /root/hephaestus-before-1.1.0/config &&
   sudo cp -a /usr/local/bin/hephaestus /root/hephaestus-before-1.1.0/hephaestus &&
   sudo cp -a /etc/systemd/system/hephaestus.service /root/hephaestus-before-1.1.0/hephaestus.service
   ```

   Do not go on if any of the copies failed.

3. If you edited the unit file, move your changes to a drop-in with `sudo systemctl edit hephaestus.service` before
   replacing it. The usual case is an extra path in `ReadWritePaths`: without it, a daemon whose `state_db` is
   somewhere else does not start. Leave `User=root` out: the unit file of 0.1.0 has that line, and on systemd 255 and later
   it makes every deploy of an app with `migrate` fail. To see the differences:

   ```sh
   diff /etc/systemd/system/hephaestus.service hephaestus.service
   ```

   A drop-in that you already have, such as one with `MemoryMax`, stays as it is and still wins over the unit file: see
   [Memory of the daemon](#memory-of-the-daemon).

   Then install the new binary and unit. On ARM, use the `aarch64` file.

   ```sh
   sudo install -m 0755 hephaestus-x86_64-unknown-linux-musl /usr/local/bin/hephaestus
   sudo install -m 0644 hephaestus.service /etc/systemd/system/hephaestus.service
   hephaestus --version          # hephaestus 1.1.0
   ```

   `--version` is new: an answer with "unexpected argument" means that the old binary is still the installed one.

4. To keep the API messages, the panel and MCP over HTTP in Brazilian Portuguese, add this line to
   `/etc/hephaestus/config.toml`, above the first `[section]`:

   ```toml
   language = "pt-BR"
   ```

   The CLI and an agent that starts `hephaestus mcp` have their own choice: `HEPHAESTUS_LANG=pt-BR` in the environment,
   or `--lang pt-BR`, as in `hephaestus --lang pt-BR mcp`. `sudo` usually drops the variable, so use
   `sudo hephaestus --lang pt-BR status`, or `sudo HEPHAESTUS_LANG=pt-BR hephaestus status`.

5. Start the daemon and check the result:

   ```sh
   sudo systemctl daemon-reload
   sudo systemctl start hephaestus.service
   sudo hephaestus status         # the daemon block shows 1.1.0
   sudo hephaestus apps list
   sudo hephaestus grants list    # the roles are admin, operator and reader
   sudo hephaestus audit verify
   ```

Then do these checks, once:

- the [response headers](#after-the-upgrade-check-the-response-headers);
- only from 0.1.0, the
  [security checks of 0.2.0](https://github.com/The-Hades-Organization/Hephaestus/blob/v0.2.0/docs/upgrade.md#security-checks):
  panel users who got `admin` back, secrets that a migration printed in the audit trail, releases that the webhook installed,
  and restored databases. The commands there work in 1.1.0 too.

Panel users have to log in again, because sessions live in memory. Restart any `hephaestus mcp` process that an
agent keeps open, so that it uses the new binary.

### Several hosts

Repeat the steps on each host, in any order. Peer tokens and `[[peers]]` do not change. While the versions differ:

| | Works | Does not work |
|---|---|---|
| Panel or CLI of 1.1.0 with a host on 0.1.0 or 0.2.0 | Fleet, apps, metrics, health, events, audit, databases, and start, stop and restart with an operator token. In the panel, also the System page | Domains, which the older host does not have: the page says so |
| Panel or CLI of 0.1.0 or 0.2.0 with a host on 1.1.0 | The same pages | Domains, which the older panel does not have |

The requests of the older versions have no field or parameter that 1.1.0 refuses. The CI tests both directions between 0.1.0 and
1.1.0, except for the Databases page.

### Memory of the daemon

The unit file still has `MemoryMax=64M`, for the daemon alone: each app has its own limit. With a drop-in that sets another
value, that one keeps counting, and the upgrade needs no more than before. See what is in use, and the peak since the
start:

```sh
systemctl show hephaestus.service -p MemoryMax -p MemoryPeak -p DropInPaths
```

On a server with 1 GB of RAM, keep the sum in mind: the limit of the daemon, the limits of the apps, PostgreSQL and Caddy. The
default `memory_ceiling_mb` of 640 is for a server of that size. It counts the limits of all apps plus the second release
during a deploy without downtime, so with five apps of 128 MB deploys go back to a restart
([deploy.md](deploy.md#when-the-daemon-falls-back-to-restart)). Do not raise it there without room for the sum.

### What behaves differently

- **Language.** The CLI, the API messages, the panel and the MCP tools are in English by default; step 4 says how to
  keep Portuguese. Error codes and the fields of `--json` did not change, and exit codes changed in one case (next
  item), so read those in scripts instead of the text. Events and audit records written before the upgrade keep their words.
- **API.** A field or a query parameter that the API does not know gets a 400 that names it, instead of being ignored.
- **Exit code.** The CLI leaves with 8 instead of 9 when a host answers `rate_limited`.
- **Live logs.** `logs --follow` ends for a client that stays behind and reads fewer than 64 lines in 10 seconds. The API
  accepts 3 at a time, at most 2 for one caller.
- **Logs.** The daemon's journal is in English, also with `language = "pt-BR"`. Update an alert that matches its text.
- **Roles.** `operador` is now `operator` and `leitor` is now `reader`, and the ids of the initial grants follow
  (`seed-leitor-app.read` is now `seed-reader-app.read`). The old names still work where you type them: `grants add`,
  `grants remove`, the API, and `role` of a peer token in the config. What Hephaestus prints, `--json` included, has the
  new names: update a script that compares them. A host still on 0.1.0 or 0.2.0 only knows the old names in its config.
- **Panel addresses** are in English, such as `/audit` instead of `/auditoria`. The old ones redirect.
- **Audit.** The CSV that the panel exports has the columns `id,when,who,action,object,result`, which were in
  Portuguese. The files are now `audit.csv` and `audit.json`, instead of `auditoria.csv` and `auditoria.json`. A login
  attempt with an invalid name is now recorded as `panel:unknown`, instead of `panel:desconhecido`.
- **Off-site copy.** The placeholders of `offsite_command` are now `{file}` and `{name}`. `{arquivo}` and `{nome}` still
  work.
- **Memory.** The new unit file has `OOMPolicy=continue`: when a check or a migration that the daemon started runs out
  of memory, systemd no longer stops the whole daemon because of it.
- **Deploy.** The CLI waits up to 10 minutes for a deploy, instead of 5.

Only from 0.1.0:

- **Database restore** connects with a temporary role and a password, so it needs the `scram-sha-256` line of `pg_hba.conf`
  from the [host setup](postgres.md#host-setup-ubuntu-2404). It answers 409 when the database has privileges granted by a role
  that does not own the object ([postgres.md](postgres.md#limitations)).
- **Webhook.** With `webhook_workflow_run = true`, only runs of the configured repository triggered by `push`, `release` or
  `workflow_dispatch` install a release. A release workflow that runs on a schedule, for example, no longer does.
- **`apps create --linux-user`** refuses an account that already exists or that starts with `hph-`, and removing an app keeps the
  account chosen this way.
- **Migration output** comes back in the result of the deploy with the app's env values masked (those shorter than 6
  characters are not), and no longer enters the audit trail. When a migration fails, its output is in the daemon's journal.
- **Panel login** limits attempts by user name and by source address ([panel.md](panel.md#login-limits-and-visibility)).

New and off until you configure them: the check of the pending SQL before a migration and the lock timeout
([deploy.md](deploy.md)). The Domains page of the panel and `hephaestus domain list` read the certificates from Caddy at
`127.0.0.1:443`; set `caddy_tls_addr` if yours listens somewhere else.

### Going back to 0.1.0 or 0.2.0

Both have the flaws that 0.3.1 fixed, and 0.1.0 also the ones that 0.2.0 fixed. The copy brings back the header values from before: remove those with `{` or
`}` before the upgrade, or right after going back.

Going back drops every change made in Hephaestus since the copy: roles, audit records, domains, releases and backups.
The apps' files under `/srv/apps`, their databases, their systemd units and the routes in Caddy are not in the copy and
stay as they are. The daemon would then disagree with the host, so go back only if, since the copy, you did not create,
remove, deploy (by the GitHub webhook too), roll back, start or stop an app and did not
change domains, headers, instances, limits or the deploy strategy. Undo what you can with 1.1.0 first; a removal or a
deploy cannot be fully undone.

Environment variables keep their current values, because they live in `/srv/apps`. Only the history loses the versions
made since the copy.

```sh
sudo test -d /root/hephaestus-before-1.1.0/state &&
sudo systemctl stop hephaestus.service &&
sudo mv /var/lib/hephaestus /root/hephaestus-1.1.0-state &&
sudo mv /etc/hephaestus /root/hephaestus-1.1.0-config &&
sudo cp -a /root/hephaestus-before-1.1.0/state /var/lib/hephaestus &&
sudo cp -a /root/hephaestus-before-1.1.0/config /etc/hephaestus &&
sudo install -m 0755 /root/hephaestus-before-1.1.0/hephaestus /usr/local/bin/hephaestus &&
sudo systemctl start hephaestus.service
```

The new unit file also works with both, so it can stay. The config comes back too, because they refuse keys that they
do not know, such as `language`. Before you upgrade again, rename or delete the copies under `/root`.

Once 1.1.0 has run well for a while, delete `/root/hephaestus-before-1.1.0`: it holds secrets.
