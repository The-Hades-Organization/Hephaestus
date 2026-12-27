#!/usr/bin/env bash
# First install on a machine that never had Hephaestus: runs the commands of the README as they are written, then
# deploys an app. Runs as root, before setup.sh, and leaves the machine as it was.
# Inputs: HEPH_BIN (daemon binary), APPS_DIR (test binaries) and, optional, HEPH_UNIT (default: the one in packaging/).
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "${HERE}/../.." && pwd)"
# shellcheck source=lib.sh
source "${HERE}/lib.sh"
HEPH_BIN="${HEPH_BIN:?set HEPH_BIN to the hephaestus binary}"
APPS_DIR="${APPS_DIR:?set APPS_DIR to the test binaries}"
HEPH_UNIT="${HEPH_UNIT:-${ROOT}/packaging/hephaestus.service}"
APP=first
PORT=19030
WORK="$(mktemp -d)"
trap 'rm -rf "${WORK}"' EXIT

# block <file> <text>: the code block that has the text, without the fences.
block() {
  awk -v text="$2" '
    /^```/ { if (inside) { if (index(body, text)) { printf "%s", body; found = 1; exit } inside = 0 } else { inside = 1; body = "" } next }
    inside { body = body $0 "\n" }
    END { exit !found }' "$1"
}
commands() { block "$1" 'systemctl enable --now hephaestus.service'; }

[[ "$(id -u)" == 0 ]] || falha "run it as root, on a disposable VM"
passo "first install, by the README"
# With one of these in place the test would prove nothing.
for path in /srv/apps /var/lib/hephaestus /run/hephaestus /etc/hephaestus /etc/systemd/system/hephaestus.service \
  /usr/local/bin/hephaestus; do
  [[ ! -e "${path}" ]] || falha "${path} exists before the install (invalid test)"
done
commands "${ROOT}/README.md" >"${WORK}/install.sh" || falha "the README has no install commands"
block "${ROOT}/README.md" 'socket_allowed_uids' >"${WORK}/config.toml" || falha "the README has no config.toml"
diff <(grep -v '^#' "${WORK}/install.sh") <(commands "${ROOT}/README.pt-BR.md" | grep -v '^#') \
  || falha "the install commands of the two READMEs differ"
install -D -m 0644 "${HEPH_UNIT}" "${WORK}/packaging/hephaestus.service"
install -m 0755 "${HEPH_BIN}" /usr/local/bin/hephaestus
# Outside a clone, the README downloads the unit file: it has to be the one of this version.
version="$(hephaestus --version | cut -d' ' -f2)"
for readme in README.md README.pt-BR.md; do
  grep -F "/Hephaestus/v${version}/packaging/hephaestus.service" "${ROOT}/${readme}" >/dev/null \
    || falha "${readme} does not download the unit file of ${version}"
done
# `systemctl enable --now` can leave with 0 when the unit fails (systemd 255), so what counts is the state.
(cd "${WORK}" && bash -e install.sh) || falha "an install command failed"
if ! espera_ate 10 hephaestus status || ! systemctl is-active --quiet hephaestus.service; then
  journalctl -u hephaestus.service --no-pager | tail -20
  falha "the daemon did not start on a new machine"
fi
[[ "$(systemctl show -p NRestarts --value hephaestus.service)" == 0 ]] || falha "the daemon only started after a failure"
[[ "$(stat -c '%a %U' /srv/apps /var/lib/hephaestus | tr '\n' ' ')" == "755 root 700 root " ]] \
  || falha "wrong mode or owner: $(stat -c '%n %a %U' /srv/apps /var/lib/hephaestus)"
hephaestus apps create "${APP}" --port "${PORT}"
hephaestus deploy "${APP}" "${APPS_DIR}/ola-v1" --version v1
answers() { curl -fsS --max-time 2 "http://127.0.0.1:${PORT}/" | grep v1; }
espera_ate 10 answers || falha "the first app does not answer"
hephaestus audit verify
printf 'ok: the daemon starts on a new machine and runs an app\n'

hephaestus apps remove "${APP}" --confirm "${APP}"
systemctl disable --now hephaestus.service
rm -rf /srv/apps /var/lib/hephaestus /etc/hephaestus /etc/systemd/system/hephaestus.service /usr/local/bin/hephaestus
systemctl daemon-reload
