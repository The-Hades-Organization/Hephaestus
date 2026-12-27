#!/usr/bin/env bash
# A second daemon of any version, only for its panel, that reads the installed one as a peer. Sourced after lib.sh.
# shellcheck shell=bash

PANEL="http://127.0.0.1:8790"
PANEL_DIR=""
PANEL_PID=""
PANEL_CSRF=""

panel_curl() { curl -sS --max-time 20 -b "${PANEL_DIR}/jar" -c "${PANEL_DIR}/jar" "$@"; }

# panel_start <binary> <peer token file>: logs in and selects the installed daemon as the host.
panel_start() {
  local code
  PANEL_DIR="$(mktemp -d)"
  PANEL_SINCE="$(date +%s)"
  mkdir "${PANEL_DIR}/apps" "${PANEL_DIR}/units"
  # The hash is the one of crates/painel/src/state.rs (test password).
  cat >"${PANEL_DIR}/config.toml" <<TOML
apps_root = "${PANEL_DIR}/apps"
state_db = "${PANEL_DIR}/state/state.db"
socket_path = "${PANEL_DIR}/run/api.sock"
systemd_unit_dir = "${PANEL_DIR}/units"
http_port = 8790
panel_secure_cookie = false

[env_history]
key_file = "${PANEL_DIR}/state/env-history.key"

[health]
enabled = false

[[panel_users]]
name = "ana"
password_hash = "\$argon2id\$v=19\$m=4096,t=3,p=1\$c2FsdHNhbHRzYWx0cw\$Z+4F2B+feZgXTFcRPZx4ZvbX2r1Jl+iqUxOQSpidMag"

[[peers]]
name = "installed"
url = "http://127.0.0.1:8787"
token_file = "$2"
TOML
  "$1" daemon --config "${PANEL_DIR}/config.toml" >"${PANEL_DIR}/log" 2>&1 &
  PANEL_PID=$!
  espera_ate 30 curl -fsS --max-time 2 -o /dev/null "${PANEL}/login" \
    || falha "the panel of $("$1" version) did not start: $(tail -5 "${PANEL_DIR}/log")"
  code="$(panel_curl -o /dev/null --write-out '%{http_code}' --data-urlencode user=ana --data-urlencode password=password "${PANEL}/login")"
  [[ "${code}" == 303 ]] || falha "login in the panel: HTTP ${code}"
  PANEL_CSRF="$(panel_curl "${PANEL}/" | grep -o '"x-csrf-token": "[^"]*"' | head -1 | cut -d'"' -f4)"
  code="$(panel_post /host "" --data-urlencode host=installed)"
  [[ "${code}" == 204 ]] || falha "the panel did not take the peer: HTTP ${code}"
}

# panel_post <path> <host shown> [curl options]: prints the status.
panel_post() {
  local path="$1" shown="$2"
  shift 2
  panel_curl -o "${PANEL_DIR}/reply" --write-out '%{http_code}' -X POST -H 'hx-request: true' \
    -H "x-csrf-token: ${PANEL_CSRF}" -H "x-host: ${shown}" "$@" "${PANEL}${path}"
}

# panel_page <path> <expected text>
panel_page() {
  local code
  code="$(panel_curl -o "${PANEL_DIR}/page" --write-out '%{http_code}' "${PANEL}$1")"
  [[ "${code}" == 200 ]] || falha "panel $1: HTTP ${code}: $(tail -5 "${PANEL_DIR}/log")"
  grep -F -- "$2" "${PANEL_DIR}/page" >/dev/null || falha "panel $1 without '$2': $(sed 's/<[^>]*>/ /g' "${PANEL_DIR}/page" | tr -s ' \n' ' ' | tail -c 600)"
  printf 'ok: panel %s\n' "$1"
}

# panel_stop: the pages hide a part that the peer did not give, so the journal of the installed daemon has the last word.
panel_stop() {
  local refused
  kill "${PANEL_PID}"
  wait "${PANEL_PID}" || true
  PANEL_PID=""
  refused="$(journalctl -u hephaestus.service --since "@${PANEL_SINCE}" -o cat \
    | jq -cR 'fromjson? | select(.fields.status == 400) | [.spans[]? | .path // empty]')"
  [[ -z "${refused}" ]] || falha "the installed daemon refused requests of the panel: ${refused}"
  journalctl -u hephaestus.service --since "@${PANEL_SINCE}" -o cat \
    | jq -R 'fromjson? | select(.fields.status == 200)' | grep '/peer/v1/' >/dev/null \
    || falha "the panel did not call the installed daemon (invalid test)"
  rm -rf "${PANEL_DIR}"
}

panel_cleanup() { [[ -z "${PANEL_PID}" ]] || kill "${PANEL_PID}" 2>/dev/null || true; }
