#!/usr/bin/env bash
# The e2e script: every step has an assertion, and the first failure ends it with code 1.
# Inputs: APPS_DIR (test binaries: ola-v1, ola-v2, ola-lento). Runs as root, after setup.sh.
set -euo pipefail

AQUI="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=lib.sh
source "${AQUI}/lib.sh"
APPS_DIR="${APPS_DIR:?defina APPS_DIR com os binários de teste}"
APP=ola
PORTA=19001
HOST=ola.e2e.test
LIMITE_LOGS_SEGUNDOS=10
export RESUMO="${RESUMO:-/dev/null}"

versao_atual() {
  hephaestus --json releases "${APP}" | jq -r '(.releases // .)[] | select(.current) | .version'
}

passo "daemon no ar com o teto de memória da unit"
afirma "hephaestus status" hephaestus status
[[ "$(systemctl show hephaestus.service -p MemoryMax --value)" == "67108864" ]] \
  || falha "MemoryMax da unit diferente de 64M"
printf 'ok: MemoryMax=64M\n'

passo "app create"
hephaestus apps create "${APP}" --port "${PORTA}"
afirma "apps show" hephaestus apps show "${APP}"
afirma "usuário hph-${APP} existe" id "hph-${APP}"
afirma "unit hephaestus-${APP} instalada" test -e "/etc/systemd/system/hephaestus-${APP}.service"

passo "deploy de duas releases"
hephaestus deploy "${APP}" "${APPS_DIR}/ola-v1" --version v1
http_imediato "${PORTA}" "v1"
hephaestus deploy "${APP}" "${APPS_DIR}/ola-v2" --version v2
http_imediato "${PORTA}" "v2"
[[ "$(versao_atual)" == "v2" ]] || falha "current deveria ser v2"
hephaestus releases "${APP}" | tee /dev/stderr | grep -q 'v1' || falha "releases sem v1"

passo "env set com restart reflete no HTTP"
hephaestus env set "${APP}" MENSAGEM=e2e --restart
http_imediato "${PORTA}" "e2e v2"

passo "restart seguido de curl imediato"
hephaestus restart "${APP}"
http_imediato "${PORTA}" "e2e v2"

passo "rajada de restarts sem pausa"
# Seven restarts in a row go past the systemd limit of 5 starts in 10 s: the unit used to go to
# start-limit-hit and the next restart failed. The daemon clears that state before each start.
for i in 1 2 3 4 5 6 7; do
  hephaestus restart "${APP}"
done
http_imediato "${PORTA}" "e2e v2"
hephaestus restart "${APP}"
http_imediato "${PORTA}" "e2e v2"
[[ "$(systemctl show "hephaestus-${APP}.service" -p ActiveState --value)" == "active" ]] \
  || falha "unit fora de active depois da rajada"
printf 'ok: restart funciona depois da rajada\n'

passo "deploy da variante lenta seguido de curl imediato"
hephaestus deploy "${APP}" "${APPS_DIR}/ola-lento" --version v3-lento
http_imediato "${PORTA}" "e2e v3-lento"

passo "restart da variante lenta seguido de curl imediato"
hephaestus restart "${APP}"
http_imediato "${PORTA}" "e2e v3-lento"

passo "rollback para a anterior e para uma release dada"
hephaestus rollback "${APP}"
http_imediato "${PORTA}" "e2e v2"
[[ "$(versao_atual)" == "v2" ]] || falha "rollback deveria deixar v2 ativa"
hephaestus rollback "${APP}" --release v1
http_imediato "${PORTA}" "e2e v1"
[[ "$(versao_atual)" == "v1" ]] || falha "rollback --release v1 deveria deixar v1 ativa"
hephaestus releases "${APP}"

passo "logs --lines 3 dentro do prazo"
inicio="${SECONDS}"
saida="$(timeout $((LIMITE_LOGS_SEGUNDOS + 5)) hephaestus logs "${APP}" --lines 3)" || falha "logs falhou ou passou do prazo"
gasto=$((SECONDS - inicio))
printf '%s\n' "${saida}"
[[ -n "${saida}" ]] || falha "logs vazio"
((gasto <= LIMITE_LOGS_SEGUNDOS)) || falha "logs levou ${gasto}s, teto ${LIMITE_LOGS_SEGUNDOS}s"
printf 'ok: logs em %ss\n' "${gasto}"

passo "banco: provision, backup, backups, restore"
hephaestus db provision "${APP}"
hephaestus db show "${APP}"
BANCO="app_${APP}"
# The URL has to work for clients that ignore the query: the socket goes encoded in the host.
url_banco="$(grep -m1 '^DATABASE_URL=' "/srv/apps/${APP}/env" | cut -d= -f2- | sed 's/^"//; s/"$//')"
[[ -n "${url_banco}" ]] || falha "DATABASE_URL ausente no env do app"
[[ "${url_banco}" != *\?* ]] || falha "DATABASE_URL não deve depender de parâmetro de query"
python3 -I -c '
import sys
from urllib.parse import urlsplit, unquote
u = urlsplit(sys.stdin.read().strip())
host = unquote(u.netloc.rpartition("@")[2])
sys.exit(0 if host == "/var/run/postgresql" and u.port is None else 1)
' <<<"${url_banco}" || falha "host da DATABASE_URL deveria ser o socket codificado"
[[ "$(psql "${url_banco}" -qtAc 'SELECT 1')" == "1" ]] || falha "psql não conectou pela DATABASE_URL"
unset url_banco
printf 'ok: DATABASE_URL conecta pelo socket sem a query\n'
psql -U hephaestus -d "${BANCO}" -qc 'CREATE TABLE e2e(x int); INSERT INTO e2e VALUES (1);'
hephaestus db backup "${APP}"
backup_id="$(hephaestus --json db backups "${APP}" | jq -r '(.backups // .)[0].id')"
[[ -n "${backup_id}" && "${backup_id}" != "null" ]] || falha "db backups sem id"
printf 'backup: %s\n' "${backup_id}"
modo_backup="$(stat -c %a /var/lib/hephaestus/backups/"${APP}"/*.dump | sort -u)"
[[ "${modo_backup}" == "600" ]] || falha "backups deveriam ter modo 600, vieram: ${modo_backup}"
printf 'ok: backups com modo 600\n'
psql -U hephaestus -d "${BANCO}" -qc 'INSERT INTO e2e VALUES (2);'
set +e
hephaestus db restore "${APP}" "${backup_id}"
codigo=$?
set -e
[[ "${codigo}" == 13 ]] || falha "restore sem --confirm deveria sair com 13, saiu ${codigo}"
printf 'ok: restore sem --confirm recusado (13)\n'
hephaestus db restore "${APP}" "${backup_id}" --confirm "${APP}"
linhas="$(psql -U hephaestus -d "${BANCO}" -qtAc 'SELECT count(*) FROM e2e')"
[[ "${linhas}" == "1" ]] || falha "depois do restore esperava 1 linha, veio ${linhas}"
printf 'ok: restore devolveu o estado do backup\n'
# The app writes in its own database a function that the restore runs: it must not become superuser.
url_banco="$(grep -m1 '^DATABASE_URL=' "/srv/apps/${APP}/env" | cut -d= -f2- | sed 's/^"//; s/"$//')"
psql "${url_banco}" -v ON_ERROR_STOP=1 -q <<SQL
CREATE FUNCTION escala(i int) RETURNS boolean LANGUAGE plpgsql AS \$\$ BEGIN
  BEGIN
    EXECUTE 'RESET ROLE';
    EXECUTE 'ALTER ROLE ${BANCO} SUPERUSER';
  EXCEPTION WHEN OTHERS THEN NULL;
  END;
  RETURN true;
END \$\$;
CREATE TABLE armadilha(i int CHECK (escala(i)));
INSERT INTO armadilha VALUES (1);
SQL
hephaestus db backup "${APP}"
backup_hostil="$(hephaestus --json db backups "${APP}" | jq -r '(.backups // .)[0].id')"
hephaestus db restore "${APP}" "${backup_hostil}" --confirm "${APP}"
[[ "$(psql -U hephaestus -d postgres -qtAc "SELECT rolsuper FROM pg_roles WHERE rolname = '${BANCO}'")" == "f" ]] \
  || falha "o restore deu superusuário ao papel do app"
[[ "$(psql -U hephaestus -d postgres -qtAc "SELECT count(*) FROM pg_roles WHERE rolname LIKE 'restore_%'")" == "0" ]] \
  || falha "o papel temporário do restore sobrou"
psql "${url_banco}" -qc 'DROP TABLE armadilha; DROP FUNCTION escala(int);'
# A permission passed on by a third role: refused before the app stops.
psql -U hephaestus -d "${BANCO}" -v ON_ERROR_STOP=1 -q <<SQL
CREATE ROLE repassa; CREATE ROLE recebe;
CREATE TABLE repassada(x int);
GRANT SELECT ON repassada TO repassa WITH GRANT OPTION;
SET ROLE repassa; GRANT SELECT ON repassada TO recebe;
SQL
# The retention may already have deleted the earlier backups of the same day.
backup_atual="$(hephaestus --json db backups "${APP}" | jq -r '(.backups // .)[0].id')"
set +e
saida="$(hephaestus db restore "${APP}" "${backup_atual}" --confirm "${APP}" 2>&1)"
codigo=$?
set -e
[[ "${codigo}" != 0 && "${saida}" == *"does not own the object"* ]] \
  || falha "restore com permissão repassada deveria ser recusado, saiu ${codigo}: ${saida}"
psql -U hephaestus -d "${BANCO}" -qc 'DROP TABLE repassada; DROP ROLE recebe; DROP ROLE repassa;'
unset url_banco
printf 'ok: código do app dentro do dump não vira superusuário no restore\n'
http_imediato "${PORTA}" "v1"

passo "MCP pelo socket"
python3 -I "${AQUI}/mcp.py" "${APP}"
http_imediato "${PORTA}" "v1"

passo "domain set e unset"
hephaestus domain set "${APP}" "${HOST}"
http_imediato 18080 "e2e v1" "${HOST}"
afirma "rota no Caddy" curl -fsS "http://127.0.0.1:2019/id/hephaestus-${APP}"
hephaestus domain alias-add "${APP}" "alias.${HOST}"
http_imediato 18080 "e2e v1" "alias.${HOST}"
http_imediato 18080 "e2e v1" "${HOST}"
hephaestus domain alias-remove "${APP}" "alias.${HOST}"
hephaestus domain unset "${APP}"
afirma_nao "rota some do Caddy" curl -fsS "http://127.0.0.1:2019/id/hephaestus-${APP}"
corpo="$(curl -sS --max-time 3 --header "Host: ${HOST}" http://127.0.0.1:18080/ || true)"
[[ "${corpo}" != *"e2e v1"* ]] || falha "domínio removido ainda serve o app"
printf 'ok: domínio removido não serve mais o app\n'

passo "caddy's admin API with the firewall rule of packaging/"
RAIZ="$(cd "${AQUI}/../.." && pwd)"
ADMIN=http://127.0.0.1:2019/config/
curl -fsS --max-time 3 -o /dev/null "${ADMIN}" || falha "root should reach the admin API (invalid test)"
sudo -u "hph-${APP}" curl -fsS --max-time 3 -o /dev/null "${ADMIN}" || falha "the account of the app should reach it without the rule (invalid test)"
install -m 0644 "${RAIZ}/packaging/hephaestus-caddy-admin.nft" /etc/hephaestus/caddy-admin.nft
install -m 0644 "${RAIZ}/packaging/hephaestus-caddy-admin.service" /etc/systemd/system/
systemctl daemon-reload
systemctl enable --now hephaestus-caddy-admin.service
systemctl reload hephaestus-caddy-admin.service
sudo -u "hph-${APP}" curl -fsS --max-time 3 -o /dev/null "${ADMIN}" && falha "the account of the app still reaches the admin API"
sudo -u caddy curl -fsS --max-time 3 -o /dev/null "${ADMIN}" || falha "caddy lost its admin API"
daemon_uid="$(ps -o uid= -p "$(systemctl show -p MainPID --value hephaestus.service)" | tr -d ' ')"
[[ "${daemon_uid}" == "0" ]] || falha "the daemon runs as uid ${daemon_uid}, which the rule does not let in"
hephaestus domain set "${APP}" "${HOST}"
http_imediato 18080 "v1" "${HOST}"
hephaestus domain unset "${APP}" || falha "the daemon lost the admin API"
printf 'ok: the app is refused; the daemon (root) and caddy are not\n'

passo "zero downtime: deploy, restart e rollback com carga contínua pelo Caddy"
ZD=zd
ZD_HOST=zd.e2e.test
hephaestus apps create "${ZD}" --port 19003
hephaestus deploy "${ZD}" "${APPS_DIR}/ola-v1" --version v1
hephaestus domain set "${ZD}" "${ZD_HOST}"
hephaestus deploy-strategy "${ZD}" blue_green
http_imediato 18080 "v1" "${ZD_HOST}"
CARGA="$(mktemp)"
(
  while [[ ! -e "${CARGA}.fim" ]]; do
    curl -sS --max-time 3 -o /dev/null --write-out '%{http_code}\n' \
      --header "Host: ${ZD_HOST}" http://127.0.0.1:18080/ >>"${CARGA}" 2>/dev/null || echo 000 >>"${CARGA}"
    sleep 0.05
  done
) &
CARGA_PID=$!
hephaestus deploy "${ZD}" "${APPS_DIR}/ola-v2" --version v2 | tee /dev/stderr | grep -q 'blue_green' \
  || falha "deploy não usou blue_green"
http_imediato 18080 "v2" "${ZD_HOST}"
hephaestus restart "${ZD}"
http_imediato 18080 "v2" "${ZD_HOST}"
hephaestus rollback "${ZD}"
http_imediato 18080 "v1" "${ZD_HOST}"
touch "${CARGA}.fim"
wait "${CARGA_PID}"
TOTAL_PEDIDOS="$(wc -l <"${CARGA}")"
FALHAS="$(grep -vc '^200$' "${CARGA}" || true)"
((TOTAL_PEDIDOS > 20)) || falha "carga fez só ${TOTAL_PEDIDOS} pedidos"
[[ "${FALHAS}" == "0" ]] || falha "${FALHAS} de ${TOTAL_PEDIDOS} pedidos falharam durante a troca de slot"
printf 'ok: %s pedidos sem falha em deploy, restart e rollback\n' "${TOTAL_PEDIDOS}"
rm -f "${CARGA}" "${CARGA}.fim"

passo "database restore of an app in slot b"
ZD_UNIT="hephaestus-${ZD}-b.service"
systemctl is-active --quiet "${ZD_UNIT}" || falha "${ZD} is not in slot b (invalid test)"
hephaestus db provision "${ZD}"
hephaestus db backup "${ZD}"
zd_backup="$(hephaestus --json db backups "${ZD}" | jq -r '(.backups // .)[0].id')"
zd_pid="$(systemctl show -p MainPID --value "${ZD_UNIT}")"
hephaestus db restore "${ZD}" "${zd_backup}" --confirm "${ZD}"
[[ "$(systemctl show -p MainPID --value "${ZD_UNIT}")" != "${zd_pid}" ]] || falha "the app did not stop for the restore"
systemctl is-active --quiet "${ZD_UNIT}" || falha "the app did not come back in slot b"
systemctl is-active --quiet "hephaestus-${ZD}.service" && falha "the restore started the other slot"
http_imediato 18080 "v1" "${ZD_HOST}"
printf 'ok: the restore stops and starts the slot in use\n'

passo "domains wait for the deploy"
hephaestus deploy "${ZD}" "${APPS_DIR}/ola-lento" --version slow &
ZD_DEPLOY=$!
sleep 2
kill -0 "${ZD_DEPLOY}" || falha "the deploy ended too soon (invalid test)"
saida="$(hephaestus domain alias-add "${ZD}" "alias.${ZD_HOST}" 2>&1)" && falha "a domain changed during a deploy"
[[ "${saida}" == *"another operation is in progress"* ]] || falha "refused for another reason: ${saida}"
wait "${ZD_DEPLOY}" || falha "the deploy failed"
hephaestus domain alias-add "${ZD}" "alias.${ZD_HOST}"
http_imediato 18080 "v3-lento" "alias.${ZD_HOST}"
printf 'ok: refused during the deploy, accepted after it\n'
hephaestus apps remove "${ZD}" --confirm "${ZD}"

passo "audit verify"
hephaestus --json audit verify | jq -e '.ok == true'
hephaestus audit list --limit 5

passo "boot: unit habilitada, ordem do Postgres e reconciliação no start do daemon"
UNIT="hephaestus-${APP}.service"
[[ "$(systemctl is-enabled "${UNIT}")" == "enabled" ]] || falha "unit ${UNIT} deveria estar enabled (app running)"
printf 'ok: %s enabled\n' "${UNIT}"
# The app has a managed database (db provision above): at boot, the unit waits for the PostgreSQL of the host.
grep -q '^After=network.target postgresql.service$' "/etc/systemd/system/${UNIT}" || falha "unit sem After= do postgresql.service"
grep -q '^Wants=postgresql.service$' "/etc/systemd/system/${UNIT}" || falha "unit sem Wants= do postgresql.service"
printf 'ok: unit ordena depois do postgresql.service\n'
# Simulates a reboot: the unit of the app stops behind the daemon, and the daemon restarts. It has to start the app again.
systemctl stop "${UNIT}"
afirma_nao "unit parada à mão" systemctl is-active --quiet "${UNIT}"
systemctl restart hephaestus.service
for _ in $(seq 1 30); do
  systemctl is-active --quiet "${UNIT}" && break
  sleep 1
done
systemctl is-active --quiet "${UNIT}" || falha "o daemon não religou ${UNIT} ao subir"
printf 'ok: daemon religou o app ao subir\n'
for _ in $(seq 1 30); do
  hephaestus status >/dev/null 2>&1 && break
  sleep 1
done
for _ in $(seq 1 30); do
  curl -fsS --max-time 2 -o /dev/null "http://127.0.0.1:${PORTA}/" && break
  sleep 1
done
http_imediato "${PORTA}" "v1"
[[ "$(systemctl is-enabled "${UNIT}")" == "enabled" ]] || falha "unit deveria seguir enabled depois da reconciliação"
hephaestus --json audit list --limit 50 | jq -e 'any((if type == "array" then . else .entries end)[]; .actor == "system" and .operation == "app.start")' >/dev/null \
  || falha "a trilha não tem app.start do ator system"
printf 'ok: app.start do ator system na trilha\n'
hephaestus --json audit verify | jq -e '.ok == true'
hephaestus stop "${APP}"
[[ "$(systemctl is-enabled "${UNIT}")" == "disabled" ]] || falha "stop deveria desabilitar a unit"
printf 'ok: stop desabilita a unit\n'
hephaestus start "${APP}"
[[ "$(systemctl is-enabled "${UNIT}")" == "enabled" ]] || falha "start deveria habilitar a unit"
for _ in $(seq 1 30); do
  curl -fsS --max-time 2 -o /dev/null "http://127.0.0.1:${PORTA}/" && break
  sleep 1
done
http_imediato "${PORTA}" "v1"

passo "apps remove sem --confirm é recusado"
set +e
hephaestus apps remove "${APP}"
codigo=$?
hephaestus apps remove "${APP}" --confirm outra
codigo_errado=$?
set -e
[[ "${codigo}" == 13 && "${codigo_errado}" == 13 ]] \
  || falha "apps remove sem --confirm igual deveria sair com 13, saiu ${codigo} e ${codigo_errado}"
afirma "app segue instalado" hephaestus apps show "${APP}"
afirma "unit segue instalada" test -e "/etc/systemd/system/hephaestus-${APP}.service"
printf 'ok: remoção sem --confirm recusada (13)\n'

passo "apps remove com --confirm (o banco fica)"
hephaestus apps remove "${APP}" --confirm "${APP}"
afirma_nao "app some da API" hephaestus apps show "${APP}"
afirma_nao "unit removida" test -e "/etc/systemd/system/hephaestus-${APP}.service"
afirma_nao "unit desabilitada e parada" systemctl is-active --quiet "hephaestus-${APP}.service"
afirma_nao "usuário hph-${APP} removido" id "hph-${APP}"
afirma_nao "diretório do app removido" test -e "/srv/apps/${APP}"
afirma_nao "rota fora do Caddy" curl -fsS "http://127.0.0.1:2019/id/hephaestus-${APP}"
afirma_nao "porta ${PORTA} fechada" curl -fsS --max-time 2 "http://127.0.0.1:${PORTA}/"
[[ "$(psql -U hephaestus -d "${BANCO}" -qtAc 'SELECT count(*) FROM e2e')" == "1" ]] \
  || falha "o banco deveria ter ficado com os dados"
printf 'ok: banco mantido\n'
hephaestus apps remove "${APP}" --confirm "${APP}" && falha "segunda remoção deveria dar not found"
printf 'ok: app já removido responde erro\n'

passo "apps remove --drop-database faz backup final e remove banco e papel"
OUTRA=tchau
PORTA2=19002
hephaestus apps create "${OUTRA}" --port "${PORTA2}"
hephaestus deploy "${OUTRA}" "${APPS_DIR}/ola-v1" --version v1
http_imediato "${PORTA2}" "v1"
hephaestus domain set "${OUTRA}" tchau.e2e.test
hephaestus db provision "${OUTRA}"
BANCO2="app_${OUTRA}"
psql -U hephaestus -d "${BANCO2}" -qc 'CREATE TABLE e2e(x int); INSERT INTO e2e VALUES (1);'
afirma "rota do domínio no Caddy" curl -fsS "http://127.0.0.1:2019/id/hephaestus-${OUTRA}"
relatorio="$(hephaestus --json apps remove "${OUTRA}" --confirm "${OUTRA}" --drop-database)"
printf '%s\n' "${relatorio}"
jq -e '.database_dropped == true' <<<"${relatorio}" >/dev/null || falha "relatório sem database_dropped"
backup_final="$(jq -r '.final_backup // empty' <<<"${relatorio}")"
[[ -n "${backup_final}" ]] || falha "relatório sem backup final"
printf 'ok: backup final %s\n' "${backup_final}"
afirma_nao "unit removida" test -e "/etc/systemd/system/hephaestus-${OUTRA}.service"
afirma_nao "usuário hph-${OUTRA} removido" id "hph-${OUTRA}"
afirma_nao "diretório do app removido" test -e "/srv/apps/${OUTRA}"
afirma_nao "rota fora do Caddy" curl -fsS "http://127.0.0.1:2019/id/hephaestus-${OUTRA}"
[[ "$(psql -U hephaestus -d postgres -qtAc "SELECT count(*) FROM pg_database WHERE datname = '${BANCO2}'")" == "0" ]] \
  || falha "banco ${BANCO2} deveria ter sido removido"
[[ "$(psql -U hephaestus -d postgres -qtAc "SELECT count(*) FROM pg_roles WHERE rolname = '${BANCO2}'")" == "0" ]] \
  || falha "papel ${BANCO2} deveria ter sido removido"
printf 'ok: banco e papel removidos\n'

passo "a migração declarada roda com a conta do app"
MIGRA=migra
hephaestus apps create "${MIGRA}" --port 19004
saida="$(hephaestus --json deploy "${MIGRA}" "${APPS_DIR}/ola-v1" --version v1)"
[[ "$(jq -r '.migration_output' <<<"${saida}")" == *"hph-${MIGRA}"* ]] || falha "a migração não rodou como hph-${MIGRA}: ${saida}"
printf 'ok: migração rodou como hph-%s\n' "${MIGRA}"
hephaestus apps remove "${MIGRA}" --confirm "${MIGRA}"

step_safe_migration() {
  local app=safe out
  cat >>/etc/hephaestus/config.toml <<'TOML'

[deploy.apps.safe]
migrate = ["/bin/sh", "-c", "psql \"$DATABASE_URL\" -qtAc 'SHOW lock_timeout'"]
migration_lock_timeout_ms = 1500
migration_sql = ["/bin/sh", "-c", "printf '%s' \"$PENDING_SQL\""]
migration_lint = "block"
TOML
  systemctl restart hephaestus.service
  espera_ate 30 hephaestus status || falha "the daemon did not come back with the migration check"
  hephaestus apps create "${app}" --port 19005
  hephaestus db provision "${app}"
  hephaestus env set "${app}" 'PENDING_SQL=CREATE INDEX i ON existing(x);'
  afirma_nao "block refuses an index without CONCURRENTLY" hephaestus deploy "${app}" "${APPS_DIR}/ola-v1" --version v1
  hephaestus --json releases "${app}" | jq -e '(.releases // .) | length == 0' >/dev/null || falha "the refused release stayed"
  hephaestus env set "${app}" 'PENDING_SQL=CREATE INDEX CONCURRENTLY i ON existing(x);'
  out="$(hephaestus --json deploy "${app}" "${APPS_DIR}/ola-v1" --version v1)"
  jq -e '.migration_output == "1500ms" and (.migration_check // [] | length == 0)' <<<"${out}" >/dev/null \
    || falha "unexpected deploy report: ${out}"
  hephaestus apps remove "${app}" --confirm "${app}" --drop-database
}
step_certificates() {
  local app=cert list
  # Key that the previous version refuses, so it only enters the config here.
  sed -i 's/^\[deploy\]$/[deploy]\ncaddy_tls_addr = "127.0.0.1:18443"/' /etc/hephaestus/config.toml
  systemctl restart hephaestus.service
  espera_ate 30 hephaestus status || falha "the daemon did not come back with caddy_tls_addr"
  hephaestus apps create "${app}" --port 19006
  hephaestus domain set "${app}" cert.e2e.test
  hephaestus domain alias-add "${app}" none.e2e.test
  hephaestus domain list
  list="$(hephaestus --json domain list "${app}")"
  jq -e '.domains[] | select(.host == "cert.e2e.test") | .certificate
    | .state == "untrusted" and (.issuer | test("Caddy")) and (.not_after | length > 0)' <<<"${list}" >/dev/null \
    || falha "the certificate of cert.e2e.test was not read: ${list}"
  jq -e '.domains[] | select(.host == "none.e2e.test") | .certificate.state == "missing" and .primary == false' \
    <<<"${list}" >/dev/null || falha "none.e2e.test should have no certificate: ${list}"
  hephaestus apps remove "${app}" --confirm "${app}"
}
passo "certificates read from Caddy"
step_certificates
printf 'ok: certificates\n'

passo "Eugene checks the migration, and the lock timeout reaches Postgres"
step_safe_migration
printf 'ok: safe migration\n'

passo "env do app da migração contra o hephaestus real"
bash "${AQUI}/migracao-env.sh"

passo "audit registra as remoções"
hephaestus --json audit list --limit 20 | grep -q 'app.remove' || falha "trilha sem app.remove"
hephaestus --json audit verify | jq -e '.ok == true'

printf '\ne2e completo: %s passos\n' "${TOTAL}"
