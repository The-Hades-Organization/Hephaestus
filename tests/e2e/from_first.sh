#!/usr/bin/env bash
# Upgrade of an install of 0.1.0 directly to this build, in the order of docs/upgrade.md, on a config like the one of a
# server of that time: no `language`, a peer token with the role `leitor`, a peer, a panel user and a drop-in with
# another MemoryMax. While the versions differ, each panel reads the other daemon. Runs as root on a clean machine,
# before setup.sh, and leaves it as it was.
# Inputs: HEPH_FIRST and HEPH_FIRST_UNIT (binary and unit file of 0.1.0), HEPH_BIN (new binary) and APPS_DIR.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "${HERE}/../.." && pwd)"
# shellcheck source=lib.sh
source "${HERE}/lib.sh"
# shellcheck source=panel.sh
source "${HERE}/panel.sh"
HEPH_FIRST="${HEPH_FIRST:?set HEPH_FIRST to the binary of 0.1.0}"
HEPH_FIRST_UNIT="${HEPH_FIRST_UNIT:?set HEPH_FIRST_UNIT to the unit file of 0.1.0}"
HEPH_BIN="${HEPH_BIN:?set HEPH_BIN to the new binary}"
APPS_DIR="${APPS_DIR:?set APPS_DIR to the test binaries}"
UNIT_FILE=/etc/systemd/system/hephaestus.service
DROP_IN=/etc/systemd/system/hephaestus.service.d
COPY=/root/hephaestus-before-1.1.0
TOKEN_FILE=/etc/hephaestus/other-host.token
OPERATOR_FILE=/etc/hephaestus/operator.token
HASH='$argon2id$v=19$m=4096,t=3,p=1$c2FsdHNhbHRzYWx0cw$Z+4F2B+feZgXTFcRPZx4ZvbX2r1Jl+iqUxOQSpidMag'
trap panel_cleanup EXIT

version_of() { "$1" version | awk '{print $NF}'; }
daemon_version() { hephaestus --json status | jq -r '.daemon.version'; }
daemon_prop() { systemctl show hephaestus.service -p "$1" --value; }
pids() { systemctl show -p MainPID --value hephaestus-first.service hephaestus-second.service; }
role_of() { hephaestus --json grants list | jq -r --arg s "$1" '.assignments[] | select(.subject == $s) | .role'; }
serves() { curl -fsS --max-time 2 "http://127.0.0.1:$1/" | grep -F "$2"; }
# start <version>
start() {
  systemctl daemon-reload
  systemctl start hephaestus.service
  espera_ate 30 hephaestus status || { journalctl -u hephaestus.service --no-pager | tail -20; falha "the daemon did not start"; }
  [[ "$(daemon_version)" == "$1" ]] || falha "the daemon is not $1"
}
# check <name of the reader role>: nothing that the install had changed.
check() {
  [[ "$(pids)" == "${PIDS}" ]] || falha "an app was restarted: before ${PIDS}, now $(pids)"
  http_imediato 19051 "one v2"
  http_imediato 19052 "two v1"
  [[ "$(role_of cli:ana)" == "$1" ]] || falha "role of cli:ana: $(role_of cli:ana)"
  [[ "$(role_of panel:bia)" == admin ]] || falha "role of panel:bia: $(role_of panel:bia)"
  [[ "$(daemon_prop MemoryMax)" == "$((96 * 1024 * 1024))" ]] || falha "the drop-in is not in use: $(daemon_prop MemoryMax)"
  hephaestus peers list | grep other-host >/dev/null || falha "the peer is not in the list"
  hephaestus --json audit verify | jq -e '.ok == true' >/dev/null || falha "the trail does not verify"
  printf 'ok: apps, roles, trail and drop-in as before\n'
}
# cli_reads <binary>: the reads of a peer that need only the role of a reader.
cli_reads() {
  local peer=("$1" --json --host installed --peers-config "${PANEL_DIR}/config.toml")
  "${peer[@]}" apps list | jq -e '.apps | length == 2' >/dev/null || falha "apps list from the peer"
  "${peer[@]}" status | jq -e '.whoami.actor | startswith("peer:other-host/")' >/dev/null || falha "status from the peer"
  "${peer[@]}" health first --range 7d >/dev/null
  "${peer[@]}" events first --since 1h --type deploy -n 5 | jq -e '.events | length > 0' >/dev/null || falha "events from the peer"
  "${peer[@]}" audit list --limit 5 >/dev/null
  "${peer[@]}" releases first | grep v2 >/dev/null || falha "releases from the peer"
  "${1}" --peers-config "${PANEL_DIR}/config.toml" peers status
  printf 'ok: the CLI of %s reads the peer\n' "$(version_of "$1")"
}

# panel_controls <binary>: with the token of an operator, the panel stops, starts and restarts an app of the peer.
panel_controls() {
  local action
  panel_start "$1" "${OPERATOR_FILE}"
  for action in stop start restart; do
    [[ "$(panel_post "/apps/second/${action}" installed)" == 2* ]] || falha "${action} from the panel: $(cat "${PANEL_DIR}/reply")"
  done
  panel_stop
  espera_ate 10 serves 19052 "two v1" || falha "the second app does not answer after the restart"
  PIDS="$(pids)"
  printf 'ok: the panel of %s controls an app of the peer\n' "$(version_of "$1")"
}

[[ "$(id -u)" == 0 ]] || falha "run it as root, on a disposable VM"
[[ ! -e /var/lib/hephaestus && ! -e /srv/apps ]] || falha "there is an install already (invalid test)"
FIRST="$(version_of "${HEPH_FIRST}")"
NEW="$(version_of "${HEPH_BIN}")"
[[ "${FIRST}" == 0.1.0 ]] || falha "the first version is ${FIRST}"

passo "install of ${FIRST}, with its unit file"
install -d -m 0700 /etc/hephaestus /var/lib/hephaestus
install -d -m 0755 /srv/apps "${DROP_IN}"
openssl rand -hex 32 | tr -d '\n' >"${TOKEN_FILE}"
openssl rand -hex 32 | tr -d '\n' >"${OPERATOR_FILE}"
chmod 600 "${TOKEN_FILE}" "${OPERATOR_FILE}"
cat >/etc/hephaestus/config.toml <<TOML
socket_allowed_uids = [0]
http_port = 8787
panel_secure_cookie = false

[[panel_users]]
name = "bia"
password_hash = "${HASH}"

[[tokens]]
name = "other-host"
kind = "peer"
role = "leitor"
sha256 = "$(sha256sum "${TOKEN_FILE}" | cut -d' ' -f1)"

[[tokens]]
name = "operator-host"
kind = "peer"
role = "operador"
sha256 = "$(sha256sum "${OPERATOR_FILE}" | cut -d' ' -f1)"

[[peers]]
name = "other-host"
url = "https://other-host.example.com"
token_file = "${TOKEN_FILE}"
TOML
chmod 600 /etc/hephaestus/config.toml
printf '[Service]\nMemoryMax=96M\n' >"${DROP_IN}/override.conf"
install -m 0755 "${HEPH_FIRST}" /usr/local/bin/hephaestus
install -m 0644 "${HEPH_FIRST_UNIT}" "${UNIT_FILE}"
start "${FIRST}"
hephaestus apps create first --port 19051
hephaestus env set first MENSAGEM=one
hephaestus deploy first "${APPS_DIR}/ola-v1" --version v1
hephaestus deploy first "${APPS_DIR}/ola-v2" --version v2
hephaestus apps create second --port 19052
hephaestus env set second MENSAGEM=two
hephaestus deploy second "${APPS_DIR}/ola-v1" --version v1
espera_ate 10 serves 19051 "one v2" || falha "the first app does not answer"
espera_ate 10 serves 19052 "two v1" || falha "the second app does not answer"
hephaestus grants add role cli:ana leitor
PIDS="$(pids)"
[[ "$(grep -cE '^[1-9][0-9]*$' <<<"${PIDS}")" == 2 ]] || falha "the apps have no process: ${PIDS}"
check leitor

passo "the panel and the CLI of ${NEW} read a host still on ${FIRST}"
panel_start "${HEPH_BIN}" "${TOKEN_FILE}"
panel_page / first
panel_page /apps/first v2
for page in metrics health events; do panel_page "/apps/first/${page}" first; done
panel_page /audit release.deploy
panel_page /system "${FIRST}"
panel_page /hosts installed
# 0.1.0 has no route for the domains: the page says so.
code="$(panel_curl -o /dev/null --write-out '%{http_code}' "${PANEL}/domains")"
[[ "${code}" == 200 || "${code}" == 404 ]] || falha "panel /domains: HTTP ${code}"
printf 'ok: panel /domains answers %s without the data\n' "${code}"
cli_reads "${HEPH_BIN}"
panel_stop
panel_controls "${HEPH_BIN}"

passo "upgrade to ${NEW}, by the steps of the guide"
systemctl stop hephaestus.service
mkdir -m 0700 "${COPY}"
cp -a /var/lib/hephaestus "${COPY}/state"
cp -a /etc/hephaestus "${COPY}/config"
cp -a /usr/local/bin/hephaestus "${COPY}/hephaestus"
cp -a "${UNIT_FILE}" "${COPY}/hephaestus.service"
install -m 0755 "${HEPH_BIN}" /usr/local/bin/hephaestus
install -m 0644 "${ROOT}/packaging/hephaestus.service" "${UNIT_FILE}"
start "${NEW}"
[[ "$(daemon_prop OOMPolicy)" == continue && "$(daemon_prop NeedDaemonReload)" == no ]] || falha "the new unit file is not in use"
check reader
hephaestus --json releases first | jq -e '[.releases[].version] | sort == ["v1", "v2"]' >/dev/null || falha "releases are missing"

passo "the panel and the CLI of ${FIRST} read a host already on ${NEW}"
panel_start "${HEPH_FIRST}" "${TOKEN_FILE}"
panel_page / first
panel_page /apps/first v2
for page in metricas saude eventos; do panel_page "/apps/first/${page}" first; done
panel_page /auditoria release.deploy
panel_page /sistema "${NEW}"
panel_page /hosts installed
cli_reads "${HEPH_FIRST}"
panel_stop
panel_controls "${HEPH_FIRST}"

passo "back to ${FIRST} with the copy, and forward again"
systemctl stop hephaestus.service
rm -rf /var/lib/hephaestus /etc/hephaestus
cp -a "${COPY}/state" /var/lib/hephaestus
cp -a "${COPY}/config" /etc/hephaestus
install -m 0755 "${COPY}/hephaestus" /usr/local/bin/hephaestus
start "${FIRST}"
check leitor
systemctl stop hephaestus.service
install -m 0755 "${HEPH_BIN}" /usr/local/bin/hephaestus
start "${NEW}"
check reader
hephaestus deploy second "${APPS_DIR}/ola-v2" --version v2
espera_ate 10 serves 19052 "two v2" || falha "the deploy after the upgrade does not answer"

hephaestus apps remove first --confirm first
hephaestus apps remove second --confirm second
systemctl stop hephaestus.service
rm -rf /srv/apps /var/lib/hephaestus /etc/hephaestus "${UNIT_FILE}" "${DROP_IN}" "${COPY}" /usr/local/bin/hephaestus
systemctl daemon-reload
printf '\nupgrade from %s complete: %s steps\n' "${FIRST}" "${TOTAL}"
