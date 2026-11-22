#!/usr/bin/env bash
# Corte: para o nginx, sobe o Caddy com os domínios do app e confere o HTTPS. É o único passo com
# indisponibilidade (alvo: minutos). `--voltar` religa o nginx e para o Caddy. Idempotente.
# Antes: 20-dados.sh --final com o app antigo parado, 30-app.sh feito e o app novo respondendo.
# Uso: 40-corte.sh [--dry-run] [--yes] | 40-corte.sh --voltar [--dry-run]
SELF_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "${SELF_DIR}/lib.sh"
parse_common_args "$@"
BACK=0
for arg in "${ARGS_REST[@]:-}"; do [[ "${arg}" == "--voltar" ]] && BACK=1; done
read -r -a HOSTS <<<"${DOMAINS}"
PRIMARY="${HOSTS[0]}"

need_cmd systemctl curl "${HPH}"
[[ "${DRY_RUN}" == 1 ]] || need_root
MARK="${WORK_DIR}/corte.em"

if [[ "${BACK}" == 1 ]]; then
  log "voltando: Caddy para, nginx religa"
  run systemctl stop caddy
  run systemctl start nginx
  if [[ "${DRY_RUN}" != 1 ]]; then
    systemctl is-active --quiet nginx || die "nginx não subiu (systemctl status nginx)"
    rm -f "${MARK}"
    log "nginx de volta; o container antigo segue as portas (docker compose up -d no ${COMPOSE_DIR}, se foi parado)"
  fi
  exit 0
fi

# Pré-condições: o app novo responde e os dois domínios têm DNS apontando para esta VPS.
if [[ "${DRY_RUN}" != 1 ]]; then
  curl -s -o /dev/null --max-time 5 "http://127.0.0.1:${APP_PORT}/" || die "o app novo não responde em ${APP_PORT}"
  for host in "${HOSTS[@]}"; do
    getent hosts "${host}" >/dev/null || die "sem DNS para ${host}"
  done
fi
confirm corte

start_epoch="$(date +%s)"
log "parando o nginx (início da indisponibilidade)"
run systemctl stop nginx
run systemctl disable nginx

log "rotas do app: ${HOSTS[*]}"
run "${HPH}" domain set "${APP}" "${PRIMARY}"
for host in "${HOSTS[@]:1}"; do
  run "${HPH}" domain alias-add "${APP}" "${host}"
done
run systemctl enable --now caddy

if [[ "${DRY_RUN}" != 1 ]]; then
  # O Caddy obtém os certificados na primeira requisição por host (ACME): dá tempo, com teto.
  for host in "${HOSTS[@]}"; do
    ok=0
    for _ in $(seq 1 60); do
      code="$(curl -s -o /dev/null -w '%{http_code}' --max-time 5 "https://${host}/" || true)"
      if [[ "${code}" =~ ^[234] ]]; then ok=1; break; fi
      sleep 2
    done
    if [[ "${ok}" != 1 ]]; then
      log "HTTPS de ${host} não respondeu: voltando ao nginx"
      "${BASH_SOURCE[0]}" --voltar || true
      die "corte desfeito (HTTPS de ${host} falhou)"
    fi
    log "https://${host}/ respondeu ${code}"
  done
  date -u +%FT%TZ > "${MARK}"
  log "indisponibilidade medida: $(( $(date +%s) - start_epoch )) s"
fi
log "corte concluído; 50-limpeza.sh só depois de alguns dias"
