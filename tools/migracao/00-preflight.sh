#!/usr/bin/env bash
# Confere a VPS antes de migrar. Só lê: não muda nada. Termina com código != 0 se algo bloqueia.
# Uso: 00-preflight.sh [--dry-run]
SELF_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "${SELF_DIR}/lib.sh"
parse_common_args "$@"

MIN_FREE_DISK_MB=2048
MIN_AVAILABLE_MEM_MB=300
FAILS=0
fail() { log "FALHA: $*"; FAILS=$((FAILS + 1)); }
ok() { log "ok: $*"; }

need_cmd df free ss awk docker

free_mb="$(df -Pm /var /opt /srv 2>/dev/null | awk 'NR>1 {print $4}' | sort -n | head -1)"
[[ "${free_mb:-0}" -ge "${MIN_FREE_DISK_MB}" ]] && ok "disco livre ${free_mb} MB" || fail "disco livre ${free_mb:-?} MB (< ${MIN_FREE_DISK_MB})"

avail_mb="$(free -m | awk '/^Mem:/ {print $7}')"
[[ "${avail_mb}" -ge "${MIN_AVAILABLE_MEM_MB}" ]] && ok "memória disponível ${avail_mb} MB" || fail "memória disponível ${avail_mb} MB (< ${MIN_AVAILABLE_MEM_MB})"

[[ "$(uname -m)" == "x86_64" ]] && ok "arquitetura x86_64" || fail "arquitetura $(uname -m): os binários e runtimes são x86_64"

if command -v "${HPH}" >/dev/null 2>&1; then
  ok "$(${HPH} version 2>&1 | head -1)"
  "${HPH}" status >/dev/null 2>&1 && ok "daemon do Hephaestus responde" || fail "daemon do Hephaestus não responde"
else
  fail "${HPH} não está instalado"
fi
for tool in caddy rsync curl tar sha256sum; do
  command -v "${tool}" >/dev/null 2>&1 && ok "${tool} presente" || fail "${tool} ausente"
done
command -v python3 >/dev/null 2>&1 && ok "python3 $(python3 -V 2>&1 | cut -d' ' -f2)" || fail "python3 ausente"

docker inspect "${APP_CONTAINER}" >/dev/null 2>&1 && ok "container ${APP_CONTAINER} existe" || fail "container ${APP_CONTAINER} não existe"
docker inspect "${PG_CONTAINER}" >/dev/null 2>&1 && ok "container ${PG_CONTAINER} existe" || fail "container ${PG_CONTAINER} não existe"
[[ -f "${COMPOSE_DIR}/.env" ]] && ok ".env do compose existe" || fail "${COMPOSE_DIR}/.env não existe (o 30-app.sh o importa)"
[[ -d "${COMPOSE_DIR}/files" ]] && ok "files/ existe" || fail "${COMPOSE_DIR}/files não existe"

# Portas 80/443: só o nginx pode estar nelas (o Caddy assume no corte); a 2019 é a API admin do Caddy: com outro
# dono (o caddy do ensaio, por exemplo) o do Hephaestus não sobe; ele precisa sair antes do corte. Mostra quem escuta, sem mais nada.
for port in 80 443 2019; do
  owners="$(ss -Hltnp "sport = :${port}" 2>/dev/null | grep -o 'users:(("[^"]*"' | sed 's/users:(("//; s/"$//' | sort -u | tr '\n' ' ')"
  case "${owners// /}" in
    ""|nginx) ok "porta ${port}: ${owners:-livre}" ;;
    *) fail "porta ${port} usada por: ${owners}" ;;
  esac
done
# A porta do app não pode estar ocupada pelo container se o app novo for subir em paralelo (ensaio isolado usa outra).
ss -Hltn "sport = :${APP_PORT}" 2>/dev/null | grep -q . && log "aviso: porta ${APP_PORT} em uso (esperado: é o container atual; use APP_PORT diferente no ensaio)"

# Porta 5432 TCP: se outro processo a usa (ex.: o container do banco antigo), clientes que caem em
# localhost:5432 falariam com ele. A DATABASE_URL do Hephaestus usa a socket, então só informa.
owners_pg="$(ss -Hltnp "sport = :5432" 2>/dev/null | grep -o 'users:(("[^"]*"' | sed 's/users:(("//; s/"$//' | sort -u | tr '\n' ' ')"
[[ -z "${owners_pg// /}" ]] || log "aviso: porta 5432 TCP em uso por: ${owners_pg}(informativo: o banco novo é só por socket)"

# Apps já existentes no Hephaestus além do da migração (restos de ensaio saem antes do corte).
others="$("${HPH}" apps list 2>/dev/null | grep -oE '^[a-z][a-z0-9-]*' | grep -vxE "${APP}|NAME|name" | tr '\n' ' ' || true)"
[[ -z "${others// /}" ]] || log "aviso: apps já existentes no Hephaestus além de ${APP}: ${others}"

# Postgres gerenciado pelo Hephaestus (16) habilitado?
"${HPH}" db show "${APP}" >/dev/null 2>&1 || log "aviso: banco do app ainda não existe (o 20-dados.sh faz o provision)"

# Espaço para o dump: o banco atual cabe em WORK_DIR?
db_mb="$(docker exec "${PG_CONTAINER}" sh -c 'psql -U "${POSTGRES_USER:-postgres}" -d "${POSTGRES_DB:-postgres}" -Atc "SELECT pg_database_size(current_database())/1048576"' 2>/dev/null | cut -d. -f1 || true)"
[[ -n "${db_mb}" ]] && ok "banco do container tem ~${db_mb} MB" || log "aviso: não consegui medir o tamanho do banco"

if [[ "${FAILS}" -gt 0 ]]; then
  die "${FAILS} verificação(ões) falharam"
fi
log "preflight completo: sem bloqueio"
