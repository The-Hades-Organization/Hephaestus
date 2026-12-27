#!/usr/bin/env bash
# Copies the old app's data to Hephaestus: dump of the container's Postgres 15 (pg_dump -Fc), app database in
# the managed Postgres 16 (db provision) with restore, row count per table before and after, and files/ with
# rsync and checksum. It can be repeated: the restore rebuilds the database from scratch and rsync only fixes
# the difference. The old app stays up; use --final on cutover day for the copy that counts.
# Undo: `hephaestus apps remove <app> --confirm <app> --drop-database` discards what this step created.
# Usage: 20-dados.sh [--dry-run] [--final]
SELF_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "${SELF_DIR}/lib.sh"
parse_common_args "$@"
FINAL=0
for arg in "${ARGS_REST[@]:-}"; do [[ "${arg}" == "--final" ]] && FINAL=1; done

need_cmd docker rsync sha256sum "${HPH}"
[[ "${DRY_RUN}" == 1 ]] || need_root
ensure_work_dir

DUMP="${WORK_DIR}/${APP}.dump"
BEFORE="${WORK_DIR}/rows-before.txt"
AFTER="${WORK_DIR}/rows-after.txt"
# The container's database user and name come from its own variables, evaluated inside it.
old_exec() { docker exec -i "${PG_CONTAINER}" sh -c "$1"; }
OLD_USER_EXPR='${POSTGRES_USER:-postgres}'
OLD_DB_EXPR='${POSTGRES_DB:-${POSTGRES_USER:-postgres}}'

# The database requires a registered app: create it without starting it.
if ! hph apps show "${APP}" >/dev/null 2>&1; then
  log "criando o app ${APP} (parado) para receber o banco"
  run "${HPH}" apps create "${APP}" --port "${APP_PORT}" --memory-mb 512 --cpu-percent 100 --workdir-data
fi

log "dump lógico do banco do container (formato custom)"
if [[ "${DRY_RUN}" != 1 ]]; then
  old_exec "pg_dump -U \"${OLD_USER_EXPR}\" -Fc --no-owner --no-acl \"${OLD_DB_EXPR}\"" > "${DUMP}"
  chmod 0600 "${DUMP}"
  [[ -s "${DUMP}" ]] || die "dump vazio"
  log "dump: $(stat -c %s "${DUMP}") bytes, sha256 $(sha256sum "${DUMP}" | cut -c1-16)…"
fi

# "table|rows" per user table, sorted. $@ = command that reads SQL from standard input.
rows_of() {
  local gen query
  gen="SELECT string_agg(format('SELECT %L, count(*) FROM %I.%I', schemaname||'.'||tablename, schemaname, tablename), ' UNION ALL ' ORDER BY schemaname, tablename) FROM pg_tables WHERE schemaname NOT IN ('pg_catalog','information_schema');"
  query="$("$@" <<<"${gen}")"
  [[ -n "${query}" ]] || return 0
  "$@" <<<"${query};" | sort
}
old_psql() { old_exec "psql -U \"${OLD_USER_EXPR}\" -d \"${OLD_DB_EXPR}\" -Atq"; }

if [[ "${DRY_RUN}" != 1 ]]; then
  rows_of old_psql > "${BEFORE}"
  log "tabelas contadas no banco antigo: $(wc -l < "${BEFORE}")"
fi

log "provisionando o banco no Postgres 16 gerenciado"
run "${HPH}" db provision "${APP}"

# Restore with the host's client into the managed Postgres 16. The URL comes from the app's env (written by
# `db provision`) and goes to the PG* variables of the process, never to the command line.
if [[ "${DRY_RUN}" != 1 ]]; then
  ENV_FILE="${APPS_DIR}/${APP}/env"
  [[ -r "${ENV_FILE}" ]] || die "env do app não encontrado em ${ENV_FILE}"
  db_url="$(grep -m1 '^DATABASE_URL=' "${ENV_FILE}" | cut -d= -f2- | sed 's/^"//; s/"$//')"
  [[ -n "${db_url}" ]] || die "DATABASE_URL ausente no env do app (db provision falhou?)"
  command -v pg_restore >/dev/null || die "pg_restore (cliente postgresql 16) ausente no host"
  log "restore no Postgres 16 (--clean --if-exists --no-owner)"
  eval "$(pg_env_from_url <<<"${db_url}")"
  unset db_url
  pg_restore --clean --if-exists --no-owner --no-acl --exit-on-error -d "${PGDATABASE}" "${DUMP}"
  new_psql() { psql -Atq; }
  rows_of new_psql > "${AFTER}"
  if diff -u "${BEFORE}" "${AFTER}" > "${WORK_DIR}/rows.diff"; then
    log "contagem de linhas igual em $(wc -l < "${AFTER}") tabelas"
  else
    die "contagem de linhas difere; veja ${WORK_DIR}/rows.diff (só nomes de tabela e números)"
  fi
fi

log "copiando files/ (rsync, checksum)"
DATA_FILES="${APPS_DIR}/${APP}/data/files"
run install -d -m 0750 "${DATA_FILES}"
run rsync -a --checksum --delete --numeric-ids "${COMPOSE_DIR}/files/" "${DATA_FILES}/"
if [[ "${DRY_RUN}" != 1 ]]; then
  APP_USER="hph-${APP}"
  chown -R "${APP_USER}:${APP_USER}" "${APPS_DIR}/${APP}/data"
  # Verification: same counts and same hash manifest on both sides.
  old_sum="$(cd "${COMPOSE_DIR}/files" && find . -type f -print0 | sort -z | xargs -0 -r sha256sum | sha256sum | cut -d' ' -f1)"
  new_sum="$(cd "${DATA_FILES}" && find . -type f -print0 | sort -z | xargs -0 -r sha256sum | sha256sum | cut -d' ' -f1)"
  [[ "${old_sum}" == "${new_sum}" ]] || die "manifesto de checksums de files/ difere"
  log "files/ idêntico ($(find "${DATA_FILES}" -type f | wc -l) arquivos)"
fi
[[ "${FINAL}" == 1 ]] && log "cópia final concluída; o corte (40-corte.sh) pode seguir" || log "cópia de ensaio concluída; repita com --final com o app antigo parado"
