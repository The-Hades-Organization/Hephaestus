#!/usr/bin/env bash
# The health URL follows the app between the two slots of blue/green, and the memory ceiling is named when it turns a
# deploy into a restart. Runs as root, after proofs.sh, with no other app installed.
# Inputs: APPS_DIR (test binaries: ola-v1, ola-v2).
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=lib.sh
source "${HERE}/lib.sh"
APPS_DIR="${APPS_DIR:?set APPS_DIR to the test binaries}"
APP=slots
PORT=19041
HOST=slots.e2e.test
FILLER=filler
CONFIG=/etc/hephaestus/config.toml
WORK="$(mktemp -d)"
trap 'rm -rf "${WORK}"' EXIT

restart_daemon() {
  systemctl restart hephaestus.service
  espera_ate 30 hephaestus status || falha "the daemon did not come back"
}
port_now() { hephaestus --json apps show "${APP}" | jq -r '.port'; }

# probed <kind>: the last check is newer than SINCE and was of that kind, with a good result.
probed() {
  hephaestus --json health "${APP}" | jq -e --arg kind "$1" --argjson since "${SINCE}" '
    .state == "healthy" and .probe == $kind
    and (.last_check_at | sub("\\.[0-9]+"; "") | fromdateiso8601) > $since' >/dev/null
}
# expect_probe <kind> <when>: waits for a check made from now on.
expect_probe() {
  SINCE="$(date +%s)"
  espera_ate 25 probed "$1" || falha "$2: the check is not $1: $(hephaestus --json health "${APP}" | jq -c 'del(.points)')"
  printf 'ok: %s, the check is %s\n' "$2" "$1"
}
# deploy <version> <binary> <strategy>
deploy() {
  local report
  report="$(hephaestus --json deploy "${APP}" "${APPS_DIR}/$2" --version "$1" || true)"
  jq -e --arg version "$1" --arg strategy "$3" \
    '.outcome == "activated" and .health_ok and .current == $version and .strategy == $strategy' <<<"${report}" >/dev/null \
    || falha "deploy of $1: ${report}"
  printf '%s' "${report}" >"${WORK}/report.json"
}

cp -a "${CONFIG}" "${WORK}/config.toml"
printf '\n[health]\ninterval_secs = 5\n' >>"${CONFIG}"
restart_daemon

passo "the health URL follows the app between the slots"
hephaestus apps create "${APP}" --port "${PORT}"
hephaestus deploy "${APP}" "${APPS_DIR}/ola-v1" --version v1
hephaestus domain set "${APP}" "${HOST}"
hephaestus deploy-options "${APP}" --health-url "http://127.0.0.1:${PORT}/ready"
expect_probe http "before any switch"
deploy v2 ola-v2 blue_green
[[ "$(port_now)" != "${PORT}" ]] || falha "the app did not change ports (invalid test)"
expect_probe http "in slot b"
restart_daemon
expect_probe http "in slot b, after the daemon restarted"
journalctl -u "hephaestus-${APP}-b.service" --since "@${SINCE}" -o cat | grep -F 'ola v2 /ready' >/dev/null \
  || falha "the path of the health URL was not requested from the process in slot b"
hephaestus rollback "${APP}"
[[ "$(port_now)" == "${PORT}" ]] || falha "the rollback did not go back to slot a (invalid test)"
expect_probe http "after the rollback, in slot a"

passo "a health URL on a port that is not of the app"
hephaestus deploy-options "${APP}" --health-url "http://127.0.0.1:8787/v1/health"
expect_probe tcp "with the port of another process"
hephaestus deploy-options "${APP}" --health-url "http://127.0.0.1:${PORT}/ready"

passo "without memory for two releases the deploy restarts, in slot b too, and names the setting"
deploy v3 ola-v2 blue_green
[[ "$(port_now)" != "${PORT}" ]] || falha "the app is not in slot b (invalid test)"
hephaestus apps create "${FILLER}" --port 19042 --memory-mb 512
printf 'version = 1\n[app]\nname = "%s"\n' "${APP}" >"${WORK}/app.toml"
out="$(hephaestus plan "${WORK}/app.toml")" || falha "plan failed: ${out}"
[[ "${out}" == *memory_ceiling_mb* ]] || falha "plan does not name the ceiling: ${out}"
deploy v4 ola-v1 restart
jq -e '.notice | contains("memory_ceiling_mb")' "${WORK}/report.json" >/dev/null \
  || falha "the deploy does not name the ceiling: $(cat "${WORK}/report.json")"
http_imediato 18080 "v1" "${HOST}"
expect_probe http "in slot b, after a deploy by restart"
hephaestus apps remove "${FILLER}" --confirm "${FILLER}"
[[ "$(hephaestus plan "${WORK}/app.toml")" != *memory_ceiling_mb* ]] || falha "plan warns with room for two releases"
printf 'ok: plan and deploy name memory_ceiling_mb, and the deploy goes through\n'

hephaestus apps remove "${APP}" --confirm "${APP}"
install -m 0600 "${WORK}/config.toml" "${CONFIG}"
restart_daemon
printf '\nslots complete: %s steps\n' "${TOTAL}"
