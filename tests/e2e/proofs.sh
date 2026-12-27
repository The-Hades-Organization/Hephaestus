#!/usr/bin/env bash
# What only a real host can prove: activation by systemd, the encrypted env history, journald, TLS from
# Caddy's internal authority, a database restore and every MCP tool. Runs as root, after run.sh.
# Inputs: APPS_DIR (test binaries: ola-v1, ola-v2, ola-broken).
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=lib.sh
source "${HERE}/lib.sh"
APPS_DIR="${APPS_DIR:?set APPS_DIR to the test binaries}"
APP=proof
PORT=19020
UNIT="hephaestus-${APP}.service"
OTHER=neighbor
OTHER_PORT=19021
DB="app_${APP}"
STATE=/var/lib/hephaestus
KEY="${STATE}/env-history.key"
TLS_HOST=cert.e2e.test
TLS_PORT=18443
WORK="$(mktemp -d)"
FOLLOWS=()
cleanup() {
  [[ "${#FOLLOWS[@]}" == 0 ]] || kill "${FOLLOWS[@]}" 2>/dev/null || true
  rm -rf "${WORK}"
}
trap cleanup EXIT

prop() { systemctl show "${UNIT}" -p "$1" --value; }
running_file() { readlink "/proc/$(prop MainPID)/exe"; }
answers() { curl -fsS --max-time 2 "http://127.0.0.1:$1/" | grep "$2"; }
start_daemon() {
  systemctl "${1:-start}" hephaestus.service
  espera_ate 30 hephaestus status || falha "the daemon did not come back"
}

passo "systemd activates each release"
hephaestus apps create "${APP}" --port "${PORT}"
hephaestus deploy "${APP}" "${APPS_DIR}/ola-v1" --version v1
[[ "$(running_file)" == "/srv/apps/${APP}/releases/v1/"* ]] || falha "the process is not release v1: $(running_file)"
[[ "$(stat -c %U "/proc/$(prop MainPID)")" == "hph-${APP}" ]] || falha "the process does not run as hph-${APP}"
invocation="$(prop InvocationID)"
hephaestus deploy "${APP}" "${APPS_DIR}/ola-v2" --version v2
[[ -n "${invocation}" && "$(prop InvocationID)" != "${invocation}" ]] || falha "systemd did not start a new instance"
[[ "$(running_file)" == "/srv/apps/${APP}/releases/v2/"* ]] || falha "the process is not release v2: $(running_file)"
printf 'ok: each deploy is a new instance of the unit, from the new release and with the app account\n'
# The exit code does not matter here: the report tells what happened.
report="$(hephaestus --json deploy "${APP}" "${APPS_DIR}/ola-broken" --version v3 || true)"
jq -e '.outcome == "rolled_back" and .current == "v2" and .health_ok == false' <<<"${report}" >/dev/null \
  || falha "a release that exits at once was not rolled back: ${report}"
http_imediato "${PORT}" "v2"
[[ "$(running_file)" == "/srv/apps/${APP}/releases/v2/"* && "$(prop ActiveState)" == active ]] \
  || falha "release v2 is not back"
printf 'ok: a release that does not start is rolled back\n'
pid="$(prop MainPID)"
kill -9 "${pid}"
espera_ate 20 answers "${PORT}" v2 || falha "systemd did not start the app again after a crash"
[[ "$(prop MainPID)" != "${pid}" ]] || falha "the process is the same after the crash"
printf 'ok: a crash brings the same release back\n'

passo "the env history is encrypted on disk"
first="first-$(openssl rand -hex 12)"
second="second-$(openssl rand -hex 12)"
version_now() { hephaestus --json env history "${APP}" | jq -r '.versions[0].version'; }
hephaestus env set "${APP}" PROOF_TOKEN="${first}"
version_first="$(version_now)"
hephaestus env set "${APP}" PROOF_TOKEN="${second}"
version_second="$(version_now)"
[[ "$(stat -c '%a %U' "${KEY}")" == "600 root" ]] || falha "the history key is readable by others"
holds() { grep -raqF -- "$1" "${STATE}"; }
holds PROOF_TOKEN || falha "the search does not find the name of the variable (invalid test)"
clear_text() { holds "${first}" || holds "${second}"; }
if clear_text; then falha "a value of the env history is on disk in the clear"; fi
systemctl stop hephaestus.service
if clear_text; then falha "a value is on disk in the clear after the daemon stopped"; fi
printf 'ok: names are readable, values are not\n'
# With another key the old versions do not open; with the first one back, they do.
cp -a "${KEY}" "${WORK}/key"
rm "${KEY}"
start_daemon
rollback_to() { hephaestus env rollback "${APP}" "$1" --confirm "${APP}"; }
current_token() { grep '^PROOF_TOKEN=' "/srv/apps/${APP}/env"; }
if out="$(rollback_to "${version_first}" 2>&1)"; then falha "another key opened the history"; fi
[[ "${out}" == *"could not decrypt"* ]] || falha "the rollback failed for another reason: ${out}"
[[ "$(current_token)" == *"${second}"* ]] || falha "a refused rollback changed the env"
systemctl stop hephaestus.service
cp -a "${WORK}/key" "${KEY}"
# The content of one version put in the place of another must not open either.
seal() {
  python3 -I - "${STATE}/state.db" "${APP}" "$@" <<'PY'
import sqlite3
import sys

path, app, action, version, *source = sys.argv[1:]
db = sqlite3.connect(path)
where = "WHERE app = ? AND version = ?"
if action == "copy":
    db.execute("CREATE TABLE e2e_saved AS SELECT * FROM env_versions " + where, (app, version))
    row = db.execute("SELECT nonce, sealed FROM env_versions " + where, (app, source[0])).fetchone()
else:
    row = db.execute("SELECT nonce, sealed FROM e2e_saved").fetchone()
    db.execute("DROP TABLE e2e_saved")
done = db.execute("UPDATE env_versions SET nonce = ?, sealed = ? " + where, (*row, app, version)).rowcount
db.commit()
sys.exit(0 if done == 1 else 1)
PY
}
seal copy "${version_first}" "${version_second}"
start_daemon
if out="$(rollback_to "${version_first}" 2>&1)"; then falha "the content of another version was accepted"; fi
[[ "${out}" == *"could not decrypt"* ]] || falha "the rollback failed for another reason: ${out}"
systemctl stop hephaestus.service
seal restore "${version_first}"
start_daemon
rollback_to "${version_first}"
[[ "$(current_token)" == *"${first}"* ]] || falha "the rollback did not bring the first value"
unset first second out
printf 'ok: only the right key opens a version, and only in its own place\n'

passo "logs come from journald, for the right unit"
hephaestus apps create "${OTHER}" --port "${OTHER_PORT}"
hephaestus deploy "${OTHER}" "${APPS_DIR}/ola-v1" --version v1
mark="mark-$(openssl rand -hex 6)"
visit() { curl -fsS --max-time 3 -o /dev/null "http://127.0.0.1:$1/$2"; }
# shows <app> <text> [options]: into a variable, because a `grep` that stops early would cut the CLI off.
shows() {
  local out
  out="$(hephaestus logs "$1" "${@:3}")" && [[ "${out}" == *"$2"* ]]
}
# lacks <app> <text> [options]: the reading works, and the text is not there.
lacks() {
  local out
  out="$(hephaestus logs "$1" "${@:3}")" && [[ "${out}" != *"$2"* ]]
}
visit "${PORT}" "${mark}"
espera_ate 10 shows "${APP}" "${mark}" || falha "the request is not in the logs"
# Close lines, so that the order shows. The journal says what the order and the times are. Times are compared as
# numbers: the CLI drops the final zeros (`.18Z`, then `.183Z`), so as text they do not sort.
for ((i = 0; i < 60; i++)); do visit "${PORT}" "${mark}-${i}"; done
espera_ate 10 shows "${APP}" "${mark}-59" -n 100 || falha "the last of the 60 requests is not in the logs"
journalctl --sync
hephaestus --json logs "${APP}" -n 100 >"${WORK}/cli.json"
journalctl --no-pager --output=json "_SYSTEMD_UNIT=${UNIT}" --lines=100 >"${WORK}/journal.json"
python3 -I - "${mark}-" "${WORK}/cli.json" "${WORK}/journal.json" <<'PY' || falha "the lines or their order differ from the journal"
import json
import sys
from datetime import datetime

mark, cli_path, journal_path = sys.argv[1:]


def millis(text):
    return round(datetime.fromisoformat(text.replace("Z", "+00:00")).timestamp() * 1000)


with open(cli_path, encoding="utf-8") as file:
    cli = [(millis(line["at"]), line["message"]) for line in json.load(file)["lines"]]
with open(journal_path, encoding="utf-8") as file:
    entries = [json.loads(line) for line in file]
journal = [(int(entry["__REALTIME_TIMESTAMP"]) // 1000, entry["MESSAGE"]) for entry in entries]
# Only the requests above: a health check can come between the two readings.
cli = [line for line in cli if mark in line[1]]
journal = [line for line in journal if mark in line[1]]
if len(cli) != 60 or cli != journal or cli != sorted(cli, key=lambda line: line[0]):
    print("CLI:", cli, "journal:", journal, sep="\n")
    sys.exit(1)
PY
afirma "the neighbor has its own logs" shows "${OTHER}" "${OTHER_PORT}"
afirma "the logs of one app do not show another" lacks "${OTHER}" "${mark}"
afirma "--since keeps recent lines" shows "${APP}" "${mark}" --since 10m
sleep 3
afirma "--since drops older lines" lacks "${APP}" "${mark}" --since 1s
# Another process can write any field but the trusted ones, such as _SYSTEMD_UNIT. With OBJECT_SYSTEMD_UNIT,
# `journalctl --unit` shows the line of a root process as if it were of the unit.
forged="forged-$(openssl rand -hex 6)"
printf 'MESSAGE=%s\n_SYSTEMD_UNIT=%s\nOBJECT_SYSTEMD_UNIT=%s\n' "${forged}" "${UNIT}" "${UNIT}" | logger --journald
in_journal() { [[ "$(journalctl --unit "${UNIT}" --since -2min --no-pager)" == *"${forged}"* ]]; }
espera_ate 10 in_journal || falha "the forged line is not in the journal of the unit (invalid test)"
afirma "a line of another process does not enter the logs" lacks "${APP}" "${forged}"

passo "logs --follow"
for name in one two; do
  hephaestus logs "${APP}" -n 1 -f >"${WORK}/${name}" 2>&1 &
  FOLLOWS+=($!)
  espera_ate 10 test -s "${WORK}/${name}" || falha "the follow sent no line"
done
visit "${PORT}" "${mark}-live"
for name in one two; do
  espera_ate 10 grep -F "${mark}-live" "${WORK}/${name}" || falha "the new line did not arrive in follow ${name}"
done
if out="$(timeout 10 hephaestus logs "${APP}" -n 1 -f 2>&1)"; then falha "a third follow of one caller opened"; fi
[[ "${out}" == *"too many log follows"* ]] || falha "the third follow failed for another reason: ${out}"
kill "${FOLLOWS[0]}"
another_follow() {
  local out
  out="$(timeout 3 hephaestus logs "${APP}" -n 1 -f 2>/dev/null || true)"
  [[ -n "${out}" ]]
}
espera_ate 30 another_follow || falha "the place did not come back"
kill "${FOLLOWS[1]}"
FOLLOWS=()
printf 'ok: follow delivers new lines, has a limit per caller and gives the place back\n'

passo "TLS with the internal authority of Caddy"
sed -i 's/^caddy_server = "srv0"$/caddy_server = "tls"/' /etc/hephaestus/config.toml
grep '^caddy_server = "tls"$' /etc/hephaestus/config.toml >/dev/null || falha "the config was not changed"
start_daemon restart
hephaestus domain set "${APP}" "${TLS_HOST}"
hephaestus domain header set "${APP}" "${TLS_HOST}" Cache-Control no-store
curl -fsS --max-time 5 http://127.0.0.1:2019/pki/ca/local | jq -r '.root_certificate' >"${WORK}/ca.pem"
over_tls() { curl -sS --max-time 5 --connect-to "::127.0.0.1:${TLS_PORT}" "$@"; }
out="$(over_tls --cacert "${WORK}/ca.pem" --include "https://${TLS_HOST}/")" || falha "HTTPS with the CA of Caddy failed"
[[ "${out}" == *" 200"* && "${out}" == *v2* && "${out,,}" == *"cache-control: no-store"* ]] \
  || falha "unexpected answer: ${out}"
printf 'ok: the app answers over TLS, with a certificate that the CA of Caddy signed\n'
code=0
over_tls -o /dev/null "https://${TLS_HOST}/" 2>/dev/null || code=$?
[[ "${code}" == 60 ]] || falha "a client without the CA should refuse the certificate (60), curl left with ${code}"
served="$(openssl s_client -connect "127.0.0.1:${TLS_PORT}" -servername "${TLS_HOST}" </dev/null 2>/dev/null \
  | openssl x509 -noout -enddate | cut -d= -f2)"
listed="$(hephaestus --json domain list "${APP}" | jq -r --arg host "${TLS_HOST}" \
  '.domains[] | select(.host == $host) | .certificate | select(.state == "untrusted") | .not_after')"
[[ -n "${listed}" && "$(date -d "${served}" +%s)" == "$(date -d "${listed}" +%s)" ]] \
  || falha "domain list says that the certificate ends at '${listed}', Caddy serves one that ends at '${served}'"
printf 'ok: domain list reads the certificate that is served\n'
hephaestus domain unset "${APP}"
sed -i 's/^caddy_server = "tls"$/caddy_server = "srv0"/' /etc/hephaestus/config.toml
start_daemon restart

passo "database restore from a backup"
hephaestus db provision "${APP}"
url="$(grep -m1 '^DATABASE_URL=' "/srv/apps/${APP}/env" | cut -d= -f2- | sed 's/^"//; s/"$//')"
as_app() { psql "${url}" -v ON_ERROR_STOP=1 -qtA "$@"; }
as_app <<'SQL'
CREATE TABLE customers(id serial PRIMARY KEY, name text UNIQUE NOT NULL, doc jsonb, raw bytea);
CREATE TABLE orders(id bigserial PRIMARY KEY, customer int NOT NULL REFERENCES customers(id),
  cents bigint CHECK (cents > 0));
CREATE INDEX orders_by_customer ON orders(customer);
CREATE VIEW totals AS SELECT c.name, sum(o.cents) AS cents
  FROM customers c JOIN orders o ON o.customer = c.id GROUP BY c.name;
INSERT INTO customers(name, doc, raw)
  SELECT 'João ' || i || E'\n\'";', jsonb_build_object('i', i, 'text', 'ção'), decode(md5(i::text), 'hex')
  FROM generate_series(1, 500) i;
INSERT INTO orders(customer, cents) SELECT 1 + i % 500, i FROM generate_series(1, 5000) i;
SQL
digest() {
  as_app -c "SELECT md5(string_agg(t::text, '|' ORDER BY id)) FROM customers t" \
    -c "SELECT md5(string_agg(t::text, '|' ORDER BY id)) FROM orders t" \
    -c "SELECT md5(string_agg(t::text, '|' ORDER BY name)) FROM totals t" \
    -c "SELECT string_agg(indexdef, '|' ORDER BY indexname) FROM pg_indexes WHERE schemaname = 'public'"
}
newest() { hephaestus --json db backups "${APP}" | jq -r '.backups[0].id'; }
before="$(digest)"
hephaestus db backup "${APP}"
good="$(newest)"
as_app -c 'DROP VIEW totals' -c 'DROP TABLE orders' -c 'DELETE FROM customers WHERE id > 10' \
  -c "UPDATE customers SET name = 'x' || id"
report="$(hephaestus --json db restore "${APP}" "${good}" --confirm "${APP}")"
jq -e '.healthy == true and (.safety_backup | length > 0)' <<<"${report}" >/dev/null || falha "unexpected report: ${report}"
[[ "$(digest)" == "${before}" ]] || falha "the data after the restore differs from the backup"
[[ "$(as_app -c "SELECT count(*) FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
  WHERE n.nspname = 'public' AND pg_get_userbyid(c.relowner) <> '${DB}'")" == 0 ]] || falha "the app does not own its tables"
[[ "$(as_app -c 'INSERT INTO orders(customer, cents) VALUES (1, 1) RETURNING id')" == 5001 ]] \
  || falha "the sequence did not come back"
as_app -c 'DELETE FROM orders WHERE id = 5001'
http_imediato "${PORT}" "v2"
printf 'ok: rows, view, indexes, sequence and owner are back, and the app is up\n'
# A cut backup fails halfway: the data from right before the restore has to come back, not that of a backup.
hephaestus db backup "${APP}"
cut_backup="$(newest)"
file="$(find "${STATE}/backups/${APP}" -name '*.dump' -printf '%T@ %p\n' | sort -n | tail -1 | cut -d' ' -f2-)"
[[ "${file}" == *"${cut_backup}"* ]] || falha "the newest file is not backup ${cut_backup}: ${file}"
truncate -s "$(($(stat -c %s "${file}") / 2))" "${file}"
as_app -c "UPDATE customers SET name = 'after the backup' WHERE id = 1"
[[ "$(digest)" != "${before}" ]] || falha "the data did not change after the backup (invalid test)"
before="$(digest)"
if out="$(hephaestus db restore "${APP}" "${cut_backup}" --confirm "${APP}" 2>&1)"; then falha "a cut backup was restored"; fi
[[ "${out}" == *"the previous state of the database was restored"* ]] || falha "the restore failed for another reason: ${out}"
[[ "$(digest)" == "${before}" ]] || falha "a failed restore changed the data"
espera_ate 20 answers "${PORT}" v2 || falha "the app did not come back after the failed restore"
[[ "$(psql -U hephaestus -d postgres -qtAc "SELECT count(*) FROM pg_roles WHERE rolname LIKE 'restore_%'")" == 0 ]] \
  || falha "the temporary role of the restore stayed"
unset url
printf 'ok: a cut backup changes nothing\n'

passo "every MCP tool over stdio"
timeout 300 python3 -I "${HERE}/mcp_tools.py" "${APP}" "${HERE}/../../docs/mcp.md"
afirma_nao "remove_app removed the app" hephaestus apps show "${APP}"

hephaestus apps remove "${OTHER}" --confirm "${OTHER}"
hephaestus --json audit verify | jq -e '.ok == true' >/dev/null || falha "the trail does not verify"
printf '\nproofs complete: %s steps\n' "${TOTAL}"
