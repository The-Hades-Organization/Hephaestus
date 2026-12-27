#!/usr/bin/env bash
# Removes what the migration retired: containers and volumes of the old compose, docs-db-1, api_rust and
# rust-notebook.service. Only runs if the cutover was at least N days ago (--dias, minimum 3) and with
# confirmation.
# There is NO way back: the volumes of the old Postgres are gone. Check the backup first (hephaestus db backups).
# Usage: 50-limpeza.sh --dias <N> [--dry-run] [--yes]
SELF_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "${SELF_DIR}/lib.sh"
parse_common_args "$@"
DAYS=0
for ((i = 0; i < ${#ARGS_REST[@]}; i++)); do
  [[ "${ARGS_REST[i]}" == "--dias" ]] && DAYS="${ARGS_REST[i + 1]:-0}"
done
: "${OLD_UNITS:=rust-notebook.service}"
: "${OLD_CONTAINERS:=${APP_CONTAINER} ${PG_CONTAINER} docs-db-1 api_rust}"
: "${OLD_VOLUMES:=rust-server_postgres_data}"
MIN_DAYS=3

[[ "${DAYS}" =~ ^[0-9]+$ && "${DAYS}" -ge "${MIN_DAYS}" ]] || die "informe --dias N (N >= ${MIN_DAYS})"
need_cmd docker systemctl "${HPH}"
[[ "${DRY_RUN}" == 1 ]] || need_root
MARK="${WORK_DIR}/corte.em"
if [[ "${DRY_RUN}" != 1 ]]; then
  [[ -f "${MARK}" ]] || die "sem marca de corte em ${MARK}: o 40-corte.sh não terminou aqui"
  age_days=$(( ($(date +%s) - $(date -d "$(cat "${MARK}")" +%s)) / 86400 ))
  [[ "${age_days}" -ge "${DAYS}" ]] || die "o corte foi há ${age_days} dia(s); pedido: ${DAYS}"
  "${HPH}" db backups "${APP}" | head -3
  "${HPH}" apps show "${APP}" | grep -q 'running' || die "o app novo não está rodando: não limpe"
fi
log "vai remover containers: ${OLD_CONTAINERS}; volumes: ${OLD_VOLUMES}; units: ${OLD_UNITS}"
confirm limpar

for unit in ${OLD_UNITS}; do
  if systemctl list-unit-files "${unit}" 2>/dev/null | grep -q "${unit}"; then
    run systemctl disable --now "${unit}"
  else
    log "${unit} já não existe"
  fi
done
for container in ${OLD_CONTAINERS}; do
  if docker inspect "${container}" >/dev/null 2>&1; then
    run docker rm -f "${container}"
  else
    log "container ${container} já não existe"
  fi
done
for volume in ${OLD_VOLUMES}; do
  if docker volume inspect "${volume}" >/dev/null 2>&1; then
    run docker volume rm "${volume}"
  else
    log "volume ${volume} já não existe"
  fi
done
# Leftovers of nginx: only listed. The certbot certificate and the site only go by your own decision, after
# checking.
: "${OLD_NGINX_SITE:=/etc/nginx/sites-enabled/rust-notebook}"
[[ -e "${OLD_NGINX_SITE}" ]] && log "resíduo (não removido): ${OLD_NGINX_SITE}; o nginx não é mais usado"
if command -v certbot >/dev/null 2>&1; then
  log "certificados do certbot (não removidos; o de app.example.com deixou de ser usado):"
  certbot certificates 2>/dev/null | grep -E 'Certificate Name|Domains' || true
  log "para apagar um: certbot delete --cert-name <nome>"
fi
log "limpeza concluída"
