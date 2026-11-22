#!/usr/bin/env bash
# Funções comuns dos passos da migração. Use com `source`. Nenhum passo imprime valor de variável do .env.

set -euo pipefail

: "${APP:=notebook}"
: "${APP_PORT:=3099}"
: "${COMPOSE_DIR:=/home/ubuntu/docs/rust-server}"
: "${APP_CONTAINER:=rust-server}"
: "${PG_CONTAINER:=db_postgres}"
: "${APP_IMAGE:=alice/notebook-api:latest}"
: "${DOMAINS:=app.example.com}"
: "${WORK_DIR:=/var/tmp/hephaestus-migracao}"
: "${RUNTIMES_DIR:=/opt/hephaestus-runtimes}"
: "${HPH:=hephaestus}"
: "${APPS_DIR:=/srv/apps}"
# Variáveis do .env do compose que NÃO entram no app novo (nome inteiro, egrep estendido).
: "${ENV_EXCLUDE_REGEX:=DATABASE_URL|POSTGRES_[A-Z_]*}"

# ENV_EXCLUDE_REGEX (acima): o banco antigo é de container; DATABASE_URL e POSTGRES_* vêm do `db provision`.
# Extras gravados depois do import (NOME=valor); ENV_EXTRAS_MORE acrescenta mais, separados por espaço.
# O app liga TLS por padrão no banco (DATABASE_TLS, rust-server/src/routes/mod.rs); pela socket local não há
# TLS. APP_PORT vinha do compose, não do .env.
ENV_EXTRAS=("APP_PORT=${APP_PORT}" "DATABASE_TLS=off")
if [[ -n "${ENV_EXTRAS_MORE:-}" ]]; then
  read -r -a more <<<"${ENV_EXTRAS_MORE}"
  ENV_EXTRAS+=("${more[@]}")
fi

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

# Nomes dos processos que escutam em TCP na porta, um por linha e sem repetição. Porta livre: saída vazia e
# código 0 (o grep sem casamento e o pipefail não podem encerrar o script).
port_owners() {
  local port="$1"
  { ss -Hltnp "sport = :${port}" 2>/dev/null || true; } |
    { grep -o 'users:(("[^"]*"' || true; } |
    sed 's/users:(("//; s/"$//' | sort -u
}

# PIDs que escutam em TCP na porta e não pertencem à unit (o cgroup do processo não cita a unit). Vazio se a
# porta está livre ou só a própria unit a usa. PROC_DIR existe para os testes.
port_pids_outside_unit() {
  local port="$1" unit="$2" pid
  { ss -Hltnp "sport = :${port}" 2>/dev/null || true; } |
    { grep -o 'pid=[0-9]\+' || true; } | cut -d= -f2 | sort -un |
    while read -r pid; do
      grep -qF "${unit}" "${PROC_DIR:-/proc}/${pid}/cgroup" 2>/dev/null || printf '%s\n' "${pid}"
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
from urllib.parse import urlsplit, unquote, parse_qs
u = urlsplit(sys.stdin.read().strip())
# Host: o ?host= da query (forma antiga, socket) vence o da autoridade; a autoridade pode trazer o
# diretório do socket codificado (%2F...). Sem isso o cliente iria por TCP a outro servidor.
# netloc preserva a caixa; u.hostname a minusculiza.
qhost = parse_qs(u.query).get("host", [""])[0]
authority = u.netloc.rpartition("@")[2]
if u.port:
    authority = authority.rpartition(":")[0]
host = qhost or unquote(authority)
pairs = {"PGHOST": host, "PGPORT": str(u.port or 5432), "PGUSER": unquote(u.username or ""),
         "PGPASSWORD": unquote(u.password or ""), "PGDATABASE": unquote((u.path or "/")[1:])}
for key, value in pairs.items():
    print("export %s=%s" % (key, shlex.quote(value)))
'
}

# Copia o .env sem as variáveis de ENV_EXCLUDE_REGEX, em arquivo 0600. $1 = origem, $2 = destino.
filter_env_file() {
  ( umask 077; grep -vE "^[[:space:]]*(export[[:space:]]+)?(${ENV_EXCLUDE_REGEX})=" "$1" > "$2" || true )
}

# Tira do env do app as variáveis de ENV_EXCLUDE_REGEX, sem imprimir valores. A DATABASE_URL fica só se
# for a do `db provision` (socket codificado, `@%2F`); a antiga (container) sai e o provision regrava a nova.
# `env get` mostra `NOME=***`: só os nomes são lidos. $1 = app.
purge_stale_env() {
  local app="$1" listing name stale=() env_file="${APPS_DIR}/${1}/env" drop_url=0
  listing="$("${HPH}" env get "${app}")"
  while IFS= read -r name; do
    [[ -n "${name}" ]] || continue
    if [[ "${name}" == DATABASE_URL ]]; then
      grep -q '^DATABASE_URL=.*@%2[Ff]' "${env_file}" && continue
      drop_url=1
    fi
    stale+=("${name}")
  done < <(cut -d= -f1 <<<"${listing}" | { grep -xE "${ENV_EXCLUDE_REGEX}" || true; })
  [[ "${#stale[@]}" -gt 0 ]] || return 0
  log "removendo do env de ${app} variáveis do banco antigo: ${stale[*]}"
  "${HPH}" env unset "${app}" "${stale[@]}" >/dev/null
  if [[ "${drop_url}" == 1 ]]; then
    "${HPH}" db provision "${app}" >/dev/null
  fi
}

# Monta o env do app novo a partir do .env do compose (valores nunca são impressos): importa sem as variáveis
# do banco antigo, limpa sobras de execuções anteriores e grava as variáveis de runtime e os extras.
# $1 = app, $2 = .env de origem. Variáveis: RUNTIMES_DIR, ENV_EXTRAS (array NOME=valor), WORK_DIR.
apply_app_env() {
  local app="$1" source_env="$2" filtered="${WORK_DIR}/env.importar"
  if [[ "${DRY_RUN}" == 1 ]]; then
    log "dry-run: env import filtrado; env set PATH/WASMTIME_PATH/GO_PATH/ZIG_PATH e extras (${ENV_EXTRAS[*]%%=*})"
    return 0
  fi
  filter_env_file "${source_env}" "${filtered}"
  "${HPH}" env import "${app}" "${filtered}" >/dev/null
  rm -f "${filtered}"
  purge_stale_env "${app}"
  # PATH, WASMTIME_PATH, GO_PATH e ZIG_PATH do .env antigo apontavam para /usr/local e /root: reescritos.
  printf '%s\n' \
    "PATH=${RUNTIMES_DIR}/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin" \
    "WASMTIME_PATH=${RUNTIMES_DIR}/bin/wasmtime" \
    "GO_PATH=${RUNTIMES_DIR}/bin/go" \
    "ZIG_PATH=${RUNTIMES_DIR}/bin/zig" \
    "${ENV_EXTRAS[@]}" |
    "${HPH}" env set "${app}" --stdin >/dev/null
  log "env do app montado (importado sem as variáveis do banco antigo, runtime e extras gravados)"
}
