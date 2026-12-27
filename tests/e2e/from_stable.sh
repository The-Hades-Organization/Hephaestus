#!/usr/bin/env bash
# Upgrade of an install of the latest stable release to the new build, and the way back, by docs/upgrade.md: only the
# binary changes. Runs as root, before setup.sh, and leaves the machine as it was.
# Inputs: HEPH_STABLE (binary of the stable release), HEPH_BIN (new binary) and APPS_DIR (test binaries).
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "${HERE}/../.." && pwd)"
# shellcheck source=lib.sh
source "${HERE}/lib.sh"
HEPH_STABLE="${HEPH_STABLE:?set HEPH_STABLE to the binary of the stable release}"
HEPH_BIN="${HEPH_BIN:?set HEPH_BIN to the new binary}"
APPS_DIR="${APPS_DIR:?set APPS_DIR to the test binaries}"
APP=stable
PORT=19031

version_of() { "$1" --version | cut -d' ' -f2; }
running() { hephaestus status | grep -F "$1"; }
app_pid() { systemctl show -p MainPID --value "hephaestus-${APP}.service"; }

# replace <binary>: the steps of the guide. The unit file stays.
replace() {
  install -m 0755 "$1" /usr/local/bin/hephaestus
  systemctl restart hephaestus.service
  espera_ate 10 running "$(version_of "$1")" || {
    journalctl -u hephaestus.service --no-pager | tail -20
    falha "the daemon did not come back as $(version_of "$1")"
  }
}

# check <release>: what the install had before the change of version is still there.
check() {
  local grants
  [[ "$(app_pid)" == "${pid}" ]] || falha "the app was restarted by the change of version"
  http_imediato "${PORT}" "$1"
  grants="$(hephaestus grants list --json)"
  [[ "${grants}" == "${grants_before}" ]] || falha "roles or grants changed: ${grants}"
  hephaestus audit verify
}

[[ "$(id -u)" == 0 ]] || falha "run it as root, on a disposable VM"
[[ ! -e /var/lib/hephaestus && ! -e /srv/apps ]] || falha "there is an install already (invalid test)"
[[ "$(version_of "${HEPH_STABLE}")" != "$(version_of "${HEPH_BIN}")" ]] || falha "the two binaries have the same version"

passo "install of $(version_of "${HEPH_STABLE}")"
install -d -m 0700 /etc/hephaestus /var/lib/hephaestus
printf 'socket_allowed_uids = [0]\nhttp_port = 8787\n' >/etc/hephaestus/config.toml
install -m 0755 "${HEPH_STABLE}" /usr/local/bin/hephaestus
install -m 0644 "${ROOT}/packaging/hephaestus.service" /etc/systemd/system/hephaestus.service
systemctl daemon-reload
systemctl start hephaestus.service
espera_ate 10 running "$(version_of "${HEPH_STABLE}")" || falha "the stable release did not start"
hephaestus apps create "${APP}" --port "${PORT}"
hephaestus env set "${APP}" MENSAGEM=before
hephaestus deploy "${APP}" "${APPS_DIR}/ola-v1" --version v1
espera_ate 10 curl -fsS --max-time 2 "http://127.0.0.1:${PORT}/" || falha "the app does not answer"
hephaestus grants add role cli:ana reader
hephaestus grants add role cli:bia operator
grants_before="$(hephaestus grants list --json)"
pid="$(app_pid)"
[[ "${pid}" != 0 ]] || falha "the app has no process"

passo "upgrade to $(version_of "${HEPH_BIN}")"
replace "${HEPH_BIN}"
check "before v1"
hephaestus deploy "${APP}" "${APPS_DIR}/ola-v2" --version v2
espera_ate 10 curl -fsS --max-time 2 "http://127.0.0.1:${PORT}/" || falha "the app does not answer after the deploy"
pid="$(app_pid)"
printf 'ok: the new version runs on the state of the stable one\n'

passo "back to $(version_of "${HEPH_STABLE}"), without a copy"
replace "${HEPH_STABLE}"
check "before v2"
hephaestus releases "${APP}" | grep v2 >/dev/null || falha "the release made by the new version is missing"
hephaestus rollback "${APP}"
espera_ate 10 curl -fsS --max-time 2 "http://127.0.0.1:${PORT}/" || falha "the app does not answer after the rollback"
http_imediato "${PORT}" "before v1"
hephaestus audit verify
printf 'ok: the stable version runs on the state of the new one\n'

hephaestus apps remove "${APP}" --confirm "${APP}"
systemctl stop hephaestus.service
rm -rf /srv/apps /var/lib/hephaestus /etc/hephaestus /etc/systemd/system/hephaestus.service /usr/local/bin/hephaestus
systemctl daemon-reload
