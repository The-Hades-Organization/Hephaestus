#!/usr/bin/env bash
# Test of the app env in tools/migracao (apply_app_env) against the REAL hephaestus: a real daemon and test
# app. Runs as root, after setup.sh. No value of a variable is printed.
set -euo pipefail

AQUI="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
RAIZ="$(cd "${AQUI}/../.." && pwd)"
TMP="$(mktemp -d)"
APP=migenv
PORTA=19003
URL_ANTIGA='postgresql://postgres:antiga@db:5432/notebook'
falha() { printf 'FALHOU: %s\n' "$*" >&2; exit 1; }
limpa() {
  hephaestus apps remove "${APP}" --confirm "${APP}" --drop-database >/dev/null 2>&1 || true
  rm -rf "${TMP}"
}
trap limpa EXIT

# The APPS_DIR of the e2e script is another one (test binaries): here it is the apps directory of the daemon.
export APPS_DIR=/srv/apps WORK_DIR="${TMP}/work" APP APP_PORT="${PORTA}" HPH=hephaestus
mkdir -p "${WORK_DIR}"
# shellcheck source=../../tools/migracao/lib.sh
source "${RAIZ}/tools/migracao/lib.sh"

tem_var() { hephaestus env get "${APP}" | cut -d= -f1 | grep -qx "$1"; }
url_do_env() { grep -m1 '^DATABASE_URL=' "${APPS_DIR}/${APP}/env"; }
url_e_do_provision() { url_do_env | grep -q '@%2[Ff]var%2[Ff]run%2[Ff]postgresql/app_'"${APP}"'$' && ! url_do_env | grep -q 'antiga'; }

hephaestus apps create "${APP}" --port "${PORTA}" >/dev/null
hephaestus db provision "${APP}" >/dev/null

cat >"${TMP}/compose.env" <<EOF2
JWT_SECRET=segredo
POSTGRES_USER=postgres
POSTGRES_PASSWORD=antiga
POSTGRES_DB=notebook
DATABASE_URL=${URL_ANTIGA}
EOF2

echo "passo: apply_app_env com .env que traz DATABASE_URL e POSTGRES_*"
apply_app_env "${APP}" "${TMP}/compose.env"
tem_var JWT_SECRET || falha "JWT_SECRET do .env deveria entrar"
tem_var DATABASE_TLS || falha "DATABASE_TLS deveria existir"
tem_var APP_PORT || falha "APP_PORT deveria existir"
tem_var PATH || falha "PATH de runtime deveria existir"
for nome in POSTGRES_USER POSTGRES_PASSWORD POSTGRES_DB; do
  ! tem_var "${nome}" || falha "${nome} do .env não deveria entrar"
done
url_e_do_provision || falha "DATABASE_URL deveria ser a do provision (socket)"
grep -qx 'DATABASE_TLS=off' "${APPS_DIR}/${APP}/env" || falha "DATABASE_TLS deveria valer off"
grep -qx "APP_PORT=${PORTA}" "${APPS_DIR}/${APP}/env" || falha "APP_PORT deveria valer ${PORTA}"
printf 'ok: extras gravados e variáveis do banco antigo fora\n'

echo "passo: DATABASE_URL antiga plantada sai e a do provision volta"
printf 'DATABASE_URL=%s\nPOSTGRES_DB=notebook\n' "${URL_ANTIGA}" | hephaestus env set "${APP}" --stdin >/dev/null
url_e_do_provision && falha "o plantio da URL antiga não pegou (teste inválido)"
apply_app_env "${APP}" "${TMP}/compose.env"
url_e_do_provision || falha "depois do apply_app_env a DATABASE_URL deveria ser a do provision"
! tem_var POSTGRES_DB || falha "POSTGRES_DB plantado deveria ter saído"
tem_var DATABASE_TLS && tem_var APP_PORT || falha "extras deveriam continuar"
[[ "$(psql "$(url_do_env | cut -d= -f2-)" -qtAc 'SELECT 1')" == "1" ]] || falha "a URL regravada não conecta"
printf 'ok: sobra removida, URL do provision de volta e conectando\n'

echo "ok: env do app (hephaestus real)"
