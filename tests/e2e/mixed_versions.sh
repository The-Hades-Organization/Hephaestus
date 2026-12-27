#!/usr/bin/env bash
# Clients and daemons of different 1.x versions together: the commands of the CLI (except the ones that read
# releases from GitHub), every MCP tool, the peer calls and the panel. The API refuses what it does not know, and this shows that no version sends such a thing.
# Runs as root, last, with no app installed, and leaves this build installed.
# Inputs: HEPH_OLDER (binaries of other 1.x versions, separated by spaces), HEPH_BIN (this build) and APPS_DIR.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=lib.sh
source "${HERE}/lib.sh"
# shellcheck source=panel.sh
source "${HERE}/panel.sh"
HEPH_BIN="${HEPH_BIN:?set HEPH_BIN to this build}"
APPS_DIR="${APPS_DIR:?set APPS_DIR to the test binaries}"
read -ra OLDER <<<"${HEPH_OLDER:?set HEPH_OLDER to the binaries of other versions}"
CONFIG=/etc/hephaestus/config.toml
SOCKET=/run/hephaestus/api.sock
APP=mixed
PORT=19061
HOST=mixed.e2e.test
ALIAS=alias.mixed.e2e.test
WORK="$(mktemp -d)"
TOKEN_FILE="${WORK}/peer.token"
cleanup() {
  panel_cleanup
  rm -rf "${WORK}"
}
trap cleanup EXIT

version_of() { "$1" --version | cut -d' ' -f2; }
daemon_is() {
  systemctl stop hephaestus.service
  install -m 0755 "$1" /usr/local/bin/hephaestus
  systemctl start hephaestus.service
  espera_ate 30 hephaestus status || falha "the daemon of $(version_of "$1") did not start"
  [[ "$(hephaestus --json status | jq -r '.daemon.version')" == "$(version_of "$1")" ]] || falha "wrong version of the daemon"
}
serves() { curl -fsS --max-time 2 "http://127.0.0.1:${PORT}/"; }

# all_of <what> <function> <client>: every command inside has to succeed. The function runs in its own shell, out of any
# `||` or `if`, where bash would ignore `set -e`.
all_of() {
  local what="$1" code
  shift
  set +e
  (
    set -eE
    trap 'printf "failed: %s\n" "${BASH_COMMAND}"' ERR
    "$@"
  ) >"${WORK}/out" 2>&1
  code=$?
  set -e
  [[ "${code}" == 0 ]] || falha "${what} (exit ${code}): $(tail -8 "${WORK}/out")"
}

# every_command <client>: leaves the app installed, on v2, for the peer, the panel and the MCP tools, which remove it.
every_command() {
  local c="$1" first backup code
  "${c}" status
  "${c}" whoami
  "${c}" apps create "${APP}" --port "${PORT}" --memory-mb 64 --cpu-percent 60 --workdir-data
  "${c}" deploy "${APP}" "${APPS_DIR}/ola-v1" --version v1
  "${c}" deploy "${APP}" "${APPS_DIR}/ola-v2" --version v2
  "${c}" env set "${APP}" MENSAGEM=mixed OTHER=1 --restart
  printf 'IMPORTED=1\n' >"${WORK}/import.env"
  "${c}" env import "${APP}" "${WORK}/import.env" --restart
  "${c}" env unset "${APP}" IMPORTED OTHER
  "${c}" env get "${APP}"
  first="$("${c}" --json env history "${APP}" | jq -r '.versions[-1].version')"
  "${c}" env diff "${APP}" "${first}"
  "${c}" env diff "${APP}" "${first}" "$((first + 1))"
  "${c}" env rollback "${APP}" "$((first + 1))" --confirm "${APP}" --restart
  "${c}" apps limits "${APP}" --memory-mb 80 --cpu-percent 50
  "${c}" apps scale "${APP}" 2
  "${c}" apps scale "${APP}" 1 --confirm "${APP}"
  "${c}" rollback "${APP}"
  "${c}" rollback "${APP}" --release v2
  "${c}" releases "${APP}"
  "${c}" deploy-options "${APP}" --health-url "http://127.0.0.1:${PORT}/" --drain-secs 5 \
    --github-repo acme/mixed --asset-pattern 'mixed-{tag}-{arch}' --checksums-name SUMS
  "${c}" deploy-options "${APP}"
  "${c}" deploy-options "${APP}" --clear health_url --clear drain_secs --clear github
  "${c}" deploy-strategy "${APP}" restart
  "${c}" deploy-strategy "${APP}" default
  "${c}" deploy-strategy "${APP}"
  "${c}" domain set "${APP}" "${HOST}"
  "${c}" domain alias-add "${APP}" "${ALIAS}"
  "${c}" domain header set "${APP}" "${HOST}" Cache-Control no-store
  "${c}" domain header strip "${APP}" "${ALIAS}" X-Frame-Options
  "${c}" domain header list "${APP}"
  "${c}" domain header unset "${APP}" "${HOST}" Cache-Control
  "${c}" domain header unset "${APP}" "${ALIAS}" X-Frame-Options
  "${c}" domain list
  "${c}" domain list "${APP}"
  "${c}" export "${APP}" >"${WORK}/app.toml"
  "${c}" plan "${WORK}/app.toml"
  "${c}" apply "${WORK}/app.toml" --yes
  "${c}" domain alias-remove "${APP}" "${ALIAS}"
  "${c}" domain unset "${APP}"
  "${c}" db provision "${APP}"
  "${c}" db show "${APP}"
  "${c}" db backup "${APP}"
  backup="$("${c}" --json db backups "${APP}" | jq -r '.backups[0].id')"
  "${c}" db restore "${APP}" "${backup}" --confirm "${APP}"
  "${c}" stop "${APP}"
  "${c}" start "${APP}"
  "${c}" restart "${APP}"
  "${c}" logs "${APP}" -n 5 --since 1h
  code=0
  timeout 3 "${c}" logs "${APP}" -n 5 --follow >/dev/null || code=$?
  [[ "${code}" == 124 ]] || falha "logs --follow ended with ${code}"
  "${c}" health "${APP}" --range 7d
  "${c}" events "${APP}" --since 1h --type deploy,start -n 5
  "${c}" events
  "${c}" apps show "${APP}"
  "${c}" apps list
  "${c}" grants add grant mixed-user user:cli:zoe app.read --on "app:${APP}" --deny
  "${c}" grants add grant mixed-role role:reader app.logs --on "app:${APP}"
  "${c}" grants add role cli:zoe reader
  "${c}" grants list
  "${c}" grants remove role cli:zoe reader
  "${c}" grants remove grant mixed-role
  "${c}" grants remove grant mixed-user
  "${c}" apps create mixed-gone --port 19062
  "${c}" apps remove mixed-gone --confirm mixed-gone
  "${c}" audit list --limit 5 --app "${APP}" --actor cli:root --op app.create --since 1h
  "${c}" audit export --format jsonl
  "${c}" audit verify
}

# peer_commands <client>: what an operator can ask of a peer.
peer_commands() {
  local c=("$1" --host installed --peers-config "${WORK}/peers.toml")
  "$1" --peers-config "${WORK}/peers.toml" peers status
  "${c[@]}" whoami
  "${c[@]}" apps list
  "${c[@]}" apps show "${APP}"
  "${c[@]}" stop "${APP}"
  "${c[@]}" start "${APP}"
  "${c[@]}" restart "${APP}"
  "${c[@]}" apps scale "${APP}" 2
  "${c[@]}" apps scale "${APP}" 1 --confirm "${APP}"
  "${c[@]}" rollback "${APP}" --release v1
  "${c[@]}" rollback "${APP}"
  "${c[@]}" domain set "${APP}" "${HOST}"
  "${c[@]}" domain header set "${APP}" "${HOST}" Cache-Control no-store
  "${c[@]}" domain list "${APP}"
  "${c[@]}" domain unset "${APP}"
  "${c[@]}" deploy-strategy "${APP}" restart
  "${c[@]}" deploy-strategy "${APP}" default
  "${c[@]}" deploy-options "${APP}" --drain-secs 5
  "${c[@]}" deploy-options "${APP}" --clear drain_secs
  "${c[@]}" db show "${APP}"
  "${c[@]}" db backup "${APP}"
  "${c[@]}" db backups "${APP}"
  "${c[@]}" export "${APP}"
  "${c[@]}" releases "${APP}"
  "${c[@]}" health "${APP}" --range 24h
  "${c[@]}" events "${APP}" --since 1h --type deploy -n 5
  "${c[@]}" audit list --limit 5
}

panel_pages() {
  local page
  hephaestus domain set "${APP}" "${HOST}"
  panel_start "$1" "${TOKEN_FILE}"
  panel_page / "${APP}"
  for page in "" /metrics /health /events /database; do panel_page "/apps/${APP}${page}" "${APP}"; done
  panel_page "/apps/${APP}/domains" "${HOST}"
  panel_page /audit cli:root
  panel_page "/audit?before_id=99999999" cli:root
  panel_page "/system?range=24h" "$(hephaestus --version | cut -d' ' -f2)"
  panel_page /databases "${APP}"
  panel_page /domains "${HOST}"
  panel_page /hosts ">${APP}</span>"
  [[ "$(panel_post "/apps/${APP}/restart" installed)" == 303 ]] || falha "restart from the panel: $(cat "${PANEL_DIR}/reply")"
  panel_stop
  hephaestus domain unset "${APP}"
}

# together <client> <daemon>
together() {
  local names
  names="client $(version_of "$1"), daemon $(version_of "$2")"
  daemon_is "$2"
  passo "CLI: ${names}"
  all_of "${names}" every_command "$1"
  printf 'ok: every command\n'
  passo "peer: ${names}"
  all_of "${names}" peer_commands "$1"
  printf 'ok: the commands to a peer\n'
  passo "panel: ${names}"
  panel_pages "$1"
  passo "MCP: ${names}"
  espera_ate 20 serves || falha "the app does not answer"
  HEPH_CLI="$1" timeout 300 python3 -I "${HERE}/mcp_tools.py" "${APP}" "${HERE}/../../docs/mcp.md"
}

cp -a "${CONFIG}" "${WORK}/config.toml"
openssl rand -hex 32 | tr -d '\n' >"${TOKEN_FILE}"
chmod 600 "${TOKEN_FILE}"
cat >>"${CONFIG}" <<TOML

[[tokens]]
name = "mixed"
kind = "peer"
role = "operator"
sha256 = "$(sha256sum "${TOKEN_FILE}" | cut -d' ' -f1)"
TOML
printf '[[peers]]\nname = "installed"\nurl = "http://127.0.0.1:8787"\ntoken_file = "%s"\ntimeout_secs = 60\n' \
  "${TOKEN_FILE}" >"${WORK}/peers.toml"

for older in "${OLDER[@]}"; do
  [[ "$(version_of "${older}")" != "$(version_of "${HEPH_BIN}")" ]] || falha "$(version_of "${older}") is this version"
  together "${HEPH_BIN}" "${older}"
done
for client in "${OLDER[@]}" "${HEPH_BIN}"; do together "${client}" "${HEPH_BIN}"; done

passo "a command that fails is seen by this test"
broken() {
  false
  true
}
set +e
(all_of broken broken) >/dev/null 2>&1
code=$?
set -e
[[ "${code}" != 0 ]] || falha "all_of hides a failure (invalid test)"
printf 'ok: it stops the test\n'

passo "an unknown name is refused, over the socket and by a peer"
# refused <expected text> <curl options>
refused() {
  local text="$1" body
  shift
  body="$(curl -sS --max-time 10 --write-out '\n%{http_code}' "$@")"
  [[ "${body##*$'\n'}" == 400 && "${body}" == *'"code":"invalid_request"'* && "${body}" == *"${text}"* ]] \
    || falha "expected a refusal with '${text}': ${body}"
  printf 'ok: %s\n' "${body%$'\n'*}"
}
json=(-H 'content-type: application/json')
refused 'unknown field `memory_mb`' --unix-socket "${SOCKET}" "${json[@]}" -X PUT \
  -d '{"memory_mb": 64}' http://localhost/v1/apps/none/limits
refused 'unknown query parameter `rnge`' --unix-socket "${SOCKET}" 'http://localhost/v1/daemon?rnge=1h'
refused 'unknown field `force`' -H "authorization: Bearer $(cat "${TOKEN_FILE}")" -H 'x-hephaestus-origin-user: ana' \
  "${json[@]}" -d '{"force": true}' http://127.0.0.1:8787/peer/v1/apps/none/restart

install -m 0600 "${WORK}/config.toml" "${CONFIG}"
daemon_is "${HEPH_BIN}"
hephaestus --json audit verify | jq -e '.ok == true' >/dev/null || falha "the trail does not verify"
printf '\nmixed versions complete: %s steps\n' "${TOTAL}"
