#!/usr/bin/env bash
# Functions shared by the migration steps. Use with `source`. No step prints the value of a .env variable.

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
# Variables of the compose .env that do NOT go into the new app (whole name, extended egrep).
: "${ENV_EXCLUDE_REGEX:=DATABASE_URL|POSTGRES_[A-Z_]*}"

# ENV_EXCLUDE_REGEX (above): the old database is a container; DATABASE_URL and POSTGRES_* come from `db
# provision`.
# Extras written after the import (NAME=value); ENV_EXTRAS_MORE adds more, separated by spaces.
# The app turns TLS on by default for the database (DATABASE_TLS, rust-server/src/routes/mod.rs); there is no
# TLS over the local socket. APP_PORT came from the compose file, not from the .env.
ENV_EXTRAS=("APP_PORT=${APP_PORT}" "DATABASE_TLS=off")
if [[ -n "${ENV_EXTRAS_MORE:-}" ]]; then
  read -r -a more <<<"${ENV_EXTRAS_MORE}"
  ENV_EXTRAS+=("${more[@]}")
fi

DRY_RUN=0
ASSUME_YES=0

# Parses the common options and returns the rest in ARGS_REST.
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

# Runs a command, or only shows it with --dry-run. The arguments must NEVER contain a secret.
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

# Names of the processes that listen on the TCP port, one per line and without repeats. Free port: empty
# output and exit code 0 (a grep without a match and pipefail must not end the script).
port_owners() {
  local port="$1"
  { ss -Hltnp "sport = :${port}" 2>/dev/null || true; } |
    { grep -o 'users:(("[^"]*"' || true; } |
    sed 's/users:(("//; s/"$//' | sort -u
}

# PIDs that listen on the TCP port and do not belong to the unit (the process cgroup does not name the unit).
# Empty if the port is free or only the unit itself uses it. PROC_DIR exists for the tests.
port_pids_outside_unit() {
  local port="$1" unit="$2" pid
  { ss -Hltnp "sport = :${port}" 2>/dev/null || true; } |
    { grep -o 'pid=[0-9]\+' || true; } | cut -d= -f2 | sort -un |
    while read -r pid; do
      grep -qF "${unit}" "${PROC_DIR:-/proc}/${pid}/cgroup" 2>/dev/null || printf '%s\n' "${pid}"
    done
}

# Private work directory (dump, extracted binary, copied .env): 0700 and outside the repository.
ensure_work_dir() {
  [[ "${DRY_RUN}" == 1 ]] && return 0
  install -d -m 0700 "${WORK_DIR}"
}

# Asks "type <word> to continue"; with --yes, does not ask.
confirm() {
  local word="$1"
  [[ "${ASSUME_YES}" == 1 ]] && return 0
  [[ "${DRY_RUN}" == 1 ]] && return 0
  local answer
  read -r -p "Digite '${word}' para continuar: " answer
  [[ "${answer}" == "${word}" ]] || die "cancelado"
}

# Checks a sha256 against the expected one; fails with the difference (only hashes, no content).
check_sha256() {
  local file="$1" expected="$2" actual
  actual="$(sha256sum "${file}" | cut -d' ' -f1)"
  [[ "${actual}" == "${expected}" ]] || die "sha256 de ${file} difere: esperado ${expected}, obtido ${actual}"
}

# Rows per table of the container database, "schema.table<TAB>count", sorted. $1 = psql command.
count_rows_sql() {
  cat <<'SQL'
SELECT format('SELECT %L, count(*) FROM %I.%I', schemaname || '.' || tablename, schemaname, tablename)
FROM pg_tables WHERE schemaname NOT IN ('pg_catalog','information_schema') ORDER BY 1
SQL
}

hph() { "${HPH}" "$@"; }

# Reads a postgres URL from standard input and prints `export PG...=` (already quoted) for the caller's
# `eval`. The password goes to the process environment, never to the command line (`ps`).
pg_env_from_url() {
  python3 -I -c '
import shlex, sys
from urllib.parse import urlsplit, unquote, parse_qs
u = urlsplit(sys.stdin.read().strip())
# Host: the ?host= of the query (old form, socket) wins over the one in the authority; the authority can carry the
# encoded socket directory (%2F...). Without this the client would go over TCP to another server. netloc keeps
# the case; u.hostname lowercases it.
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

# Copies the .env without the ENV_EXCLUDE_REGEX variables, to a 0600 file. $1 = source, $2 = destination.
filter_env_file() {
  ( umask 077; grep -vE "^[[:space:]]*(export[[:space:]]+)?(${ENV_EXCLUDE_REGEX})=" "$1" > "$2" || true )
}

# Removes the ENV_EXCLUDE_REGEX variables from the app's env, without printing values. DATABASE_URL stays only
# if it is the one from `db provision` (encoded socket, `@%2F`); the old one (container) is removed and
# provision writes the new one. `env get` shows `NAME=***`: only the names are read. $1 = app.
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

# Builds the new app's env from the compose .env (values are never printed): imports it without the old
# database variables, cleans up leftovers of earlier runs and writes the runtime variables and the extras.
# $1 = app, $2 = source .env. Variables: RUNTIMES_DIR, ENV_EXTRAS (array NAME=value), WORK_DIR.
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
  # PATH, WASMTIME_PATH, GO_PATH and ZIG_PATH of the old .env pointed to /usr/local and /root: rewritten.
  printf '%s\n' \
    "PATH=${RUNTIMES_DIR}/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin" \
    "WASMTIME_PATH=${RUNTIMES_DIR}/bin/wasmtime" \
    "GO_PATH=${RUNTIMES_DIR}/bin/go" \
    "ZIG_PATH=${RUNTIMES_DIR}/bin/zig" \
    "${ENV_EXTRAS[@]}" |
    "${HPH}" env set "${app}" --stdin >/dev/null
  log "env do app montado (importado sem as variáveis do banco antigo, runtime e extras gravados)"
}
