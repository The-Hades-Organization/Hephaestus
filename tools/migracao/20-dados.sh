#!/usr/bin/env bash
# Copia os dados do app antigo para o Hephaestus: dump do Postgres 15 do container (pg_dump -Fc), banco
# do app no Postgres 16 gerenciado (db provision) com restore, contagem de linhas por tabela antes e
# depois, e files/ com rsync e checksum. Pode ser repetido: o restore refaz o banco do zero e o rsync só
# acerta a diferença. O app antigo continua no ar; use --final no dia do corte para a cópia que vale.
# Volta: `hephaestus apps remove <app> --confirm <app> --drop-database` descarta o que este passo criou.
# Uso: 20-dados.sh [--dry-run] [--final]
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
# Usuário e banco do container saem das variáveis dele, avaliadas lá dentro.
old_exec() { docker exec -i "${PG_CONTAINER}" sh -c "$1"; }
OLD_USER_EXPR='${POSTGRES_USER:-postgres}'
OLD_DB_EXPR='${POSTGRES_DB:-${POSTGRES_USER:-postgres}}'

# O banco exige o app cadastrado: cria sem iniciar.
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

# "tabela|linhas" por tabela de usuário, ordenado. $@ = comando que lê SQL da entrada padrão.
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

# Restore pelo cliente do host no Postgres 16 gerenciado. A URL vem do env do app (gravado pelo
# `db provision`) e vai para as variáveis PG* do processo, nunca para a linha de comando.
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
  # Verificação: mesmas contagens e mesmo manifesto de hashes dos dois lados.
  old_sum="$(cd "${COMPOSE_DIR}/files" && find . -type f -print0 | sort -z | xargs -0 -r sha256sum | sha256sum | cut -d' ' -f1)"
  new_sum="$(cd "${DATA_FILES}" && find . -type f -print0 | sort -z | xargs -0 -r sha256sum | sha256sum | cut -d' ' -f1)"
  [[ "${old_sum}" == "${new_sum}" ]] || die "manifesto de checksums de files/ difere"
  log "files/ idêntico ($(find "${DATA_FILES}" -type f | wc -l) arquivos)"
fi
[[ "${FINAL}" == 1 ]] && log "cópia final concluída; o corte (40-corte.sh) pode seguir" || log "cópia de ensaio concluída; repita com --final com o app antigo parado"
