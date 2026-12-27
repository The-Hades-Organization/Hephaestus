#!/usr/bin/env bash
# Prepares Caddy for Hephaestus without touching ports 80/443 (nginx stays up): installs the base JSON
# config (admin API on 127.0.0.1:2019, server srv0 only on :443, no routes; Hephaestus adds the routes
# through the API), points the package's caddy.service at it and checks the [deploy] section of config.toml.
# srv0 listens only on :443 on purpose: with :80 on the list, Caddy serves the routes over plain
# HTTP. Without it, Caddy itself creates the :80 server that redirects to HTTPS and answers the ACME
# challenge for the hosts of the routes.
# The service only starts in 40-corte.sh, after nginx stops. Idempotent.
# Undo: `rm /etc/caddy/caddy.json /etc/systemd/system/caddy.service.d/hephaestus.conf` and
# `systemctl daemon-reload`.
# Usage: 35-caddy.sh [--dry-run]
SELF_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "${SELF_DIR}/lib.sh"
parse_common_args "$@"

: "${CADDY_CONFIG:=/etc/caddy/caddy.json}"
: "${CADDY_DROPIN_DIR:=/etc/systemd/system/caddy.service.d}"
: "${HEPHAESTUS_CONFIG:=/etc/hephaestus/config.toml}"
CADDY_BIN="$(command -v caddy || true)"

need_cmd caddy systemctl
[[ "${DRY_RUN}" == 1 ]] || need_root

# Hephaestus's [deploy]: what is not in the file uses the default (127.0.0.1:2019, srv0), which is
# what this config has.
if [[ -r "${HEPHAESTUS_CONFIG}" ]]; then
  admin_url="$(grep -E '^[[:space:]]*caddy_admin_url[[:space:]]*=' "${HEPHAESTUS_CONFIG}" | tail -1 | cut -d= -f2- | tr -d " \"'" || true)"
  server="$(grep -E '^[[:space:]]*caddy_server[[:space:]]*=' "${HEPHAESTUS_CONFIG}" | tail -1 | cut -d= -f2- | tr -d " \"'" || true)"
  [[ -z "${admin_url}" || "${admin_url}" == "http://127.0.0.1:2019" ]] ||
    die "[deploy] caddy_admin_url = ${admin_url}: o esperado é http://127.0.0.1:2019 (${HEPHAESTUS_CONFIG})"
  [[ -z "${server}" || "${server}" == "srv0" ]] ||
    die "[deploy] caddy_server = ${server}: o esperado é srv0 (${HEPHAESTUS_CONFIG})"
  log "ok: [deploy] do Hephaestus bate com a config base do Caddy"
elif [[ "${DRY_RUN}" != 1 ]]; then
  die "${HEPHAESTUS_CONFIG} ilegível"
fi

log "validando a config base"
run "${CADDY_BIN:-caddy}" validate --config "${SELF_DIR}/caddy-base.json"

log "instalando ${CADDY_CONFIG}"
run install -d -m 0755 "$(dirname "${CADDY_CONFIG}")"
run install -m 0644 "${SELF_DIR}/caddy-base.json" "${CADDY_CONFIG}"

# The package ships caddy.service with the default Caddyfile. The drop-in replaces only the command. --resume:
# after a restart Caddy comes back with the routes that Hephaestus added (autosave), not with the empty base.
log "apontando o caddy.service para a config JSON"
run install -d -m 0755 "${CADDY_DROPIN_DIR}"
if [[ "${DRY_RUN}" == 1 ]]; then
  log "dry-run: gravaria ${CADDY_DROPIN_DIR}/hephaestus.conf"
else
  cat >"${CADDY_DROPIN_DIR}/hephaestus.conf" <<UNIT
[Service]
ExecStart=
ExecStart=${CADDY_BIN} run --environ --resume --config ${CADDY_CONFIG}
ExecReload=
ExecReload=${CADDY_BIN} reload --config ${CADDY_CONFIG} --force
UNIT
fi
# The rehearsal masked caddy.service so that it would not start by itself; on the real VPS the
# unmask is idempotent.
run systemctl unmask caddy.service
run systemctl daemon-reload
log "Caddy pronto (parado até o corte)"
