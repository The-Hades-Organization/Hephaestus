#!/usr/bin/env bash
# Prepara o Caddy para o Hephaestus, sem tocar nas portas 80/443 (o nginx segue no ar): instala a config
# base JSON (API admin em 127.0.0.1:2019, servidor srv0 só em :443, sem rotas; o Hephaestus acrescenta
# as rotas pela API), aponta o caddy.service do pacote para ela e confere o [deploy] do config.toml.
# O srv0 escuta só em :443 de propósito: com :80 na lista, o Caddy serve as rotas em HTTP puro. Sem ela, ele
# cria sozinho o servidor da :80 que redireciona para HTTPS e atende o desafio ACME dos hosts das rotas.
# O serviço só sobe no 40-corte.sh, depois que o nginx parar. Idempotente.
# Volta: `rm /etc/caddy/caddy.json /etc/systemd/system/caddy.service.d/hephaestus.conf` e `systemctl daemon-reload`.
# Uso: 35-caddy.sh [--dry-run]
SELF_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "${SELF_DIR}/lib.sh"
parse_common_args "$@"

: "${CADDY_CONFIG:=/etc/caddy/caddy.json}"
: "${CADDY_DROPIN_DIR:=/etc/systemd/system/caddy.service.d}"
: "${HEPHAESTUS_CONFIG:=/etc/hephaestus/config.toml}"
CADDY_BIN="$(command -v caddy || true)"

need_cmd caddy systemctl
[[ "${DRY_RUN}" == 1 ]] || need_root

# [deploy] do Hephaestus: o que não está no arquivo usa o padrão (127.0.0.1:2019, srv0), que é o desta config.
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

# O pacote traz o caddy.service com o Caddyfile padrão. O drop-in troca só o comando. --resume: depois de
# um restart o Caddy volta com as rotas que o Hephaestus acrescentou (autosave), não com a base vazia.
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
# O ensaio mascarou o caddy.service para ele não subir sozinho; na VPS real o unmask é idempotente.
run systemctl unmask caddy.service
run systemctl daemon-reload
log "Caddy pronto (parado até o corte)"
