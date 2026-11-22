#!/usr/bin/env bash
# Funções comuns dos passos da migração. Use com `source`. Nenhum passo imprime valor de variável do .env.

set -euo pipefail

: "${APP:=notebook}"
: "${APP_PORT:=3099}"
: "${COMPOSE_DIR:=/home/ubuntu/docs/rust-server}"
: "${APP_CONTAINER:=rust-server}"
: "${PG_CONTAINER:=db_postgres}"
: "${APP_IMAGE:=alice/notebook-api:latest}"
: "${DOMAINS:=app.example.com app.example.com}"
: "${WORK_DIR:=/var/tmp/hephaestus-migracao}"
: "${RUNTIMES_DIR:=/opt/hephaestus-runtimes}"
: "${HPH:=hephaestus}"
: "${APPS_DIR:=/srv/apps}"




DRY_RUN=0
ASSUME_YES=0

# Interpreta as opções comuns e devolve o restante em ARGS_REST.
parse_common_args() {
  ARGS_REST=()
  local arg
  for arg in "$@"; do
    case "${arg}" in
      --dry-run) DRY_RUN=1 ;;
      --yes) ASSUME_YES=1 ;;
      *) ARGS_REST+=("${arg}") ;;
    esac
  done
}

log() { printf '[%s] %s\n' "$(date -u +%H:%M:%SZ)" "$*"; }
die() { log "ERRO: $*" >&2; exit 1; }

# Executa um comando, ou só o mostra com --dry-run. Os argumentos NUNCA devem conter segredo.
run() {
  if [[ "${DRY_RUN}" == 1 ]]; then
    log "dry-run: $*"
    return 0
  fi
  "$@"
}

need_root() {
  [[ "${EUID}" -eq 0 ]] || die "rode como root (sudo)"
}

need_cmd() {
  local cmd
  for cmd in "$@"; do
    command -v "${cmd}" >/dev/null 2>&1 || die "comando ausente: ${cmd}"
  done
}

# Diretório de trabalho privado (dump, binário extraído, .env copiado): 0700 e fora do repositório.
ensure_work_dir() {
  [[ "${DRY_RUN}" == 1 ]] && return 0
  install -d -m 0700 "${WORK_DIR}"
}

# Pergunta "digite <palavra> para continuar"; com --yes, não pergunta.
confirm() {
  local word="$1"
  [[ "${ASSUME_YES}" == 1 ]] && return 0
  [[ "${DRY_RUN}" == 1 ]] && return 0
  local answer
  read -r -p "Digite '${word}' para continuar: " answer
  [[ "${answer}" == "${word}" ]] || die "cancelado"
}

# Confere um sha256 contra o esperado; falha com a diferença (só hashes, sem conteúdo).
check_sha256() {
  local file="$1" expected="$2" actual
  actual="$(sha256sum "${file}" | cut -d' ' -f1)"
  [[ "${actual}" == "${expected}" ]] || die "sha256 de ${file} difere: esperado ${expected}, obtido ${actual}"
}

# Linhas por tabela do banco do container, "schema.tabela<TAB>contagem", ordenado. $1 = comando psql.
count_rows_sql() {
  cat <<'SQL'
SELECT format('SELECT %L, count(*) FROM %I.%I', schemaname || '.' || tablename, schemaname, tablename)
FROM pg_tables WHERE schemaname NOT IN ('pg_catalog','information_schema') ORDER BY 1
SQL
}

hph() { "${HPH}" "$@"; }

# Lê uma URL postgres da entrada padrão e imprime `export PG...=` (já com aspas) para o `eval` do
# chamador. A senha vai para o ambiente do processo, nunca para a linha de comando (`ps`).
pg_env_from_url() {
  python3 -I -c '
import shlex, sys
from urllib.parse import urlsplit, unquote
u = urlsplit(sys.stdin.read().strip())
pairs = {"PGHOST": u.hostname or "", "PGPORT": str(u.port or 5432), "PGUSER": unquote(u.username or ""),
         "PGPASSWORD": unquote(u.password or ""), "PGDATABASE": (u.path or "/")[1:]}
for key, value in pairs.items():
    print("export %s=%s" % (key, shlex.quote(value)))
'
}
