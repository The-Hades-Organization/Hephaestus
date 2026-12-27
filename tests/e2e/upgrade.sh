#!/usr/bin/env bash
# Upgrade of an install of 0.2.0 (binary and unit file) to the new build, in the order of docs/upgrade.md.
# Runs as root, after setup.sh with the old binary and unit; at the end the new ones are installed and the
# test app is gone, so run.sh goes on over a state that came from the old version.
# Inputs: HEPH_ANTIGO, HEPH_NOVO (binaries) and APPS_DIR (ola-v1, ola-v2).
set -euo pipefail

AQUI="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
RAIZ="$(cd "${AQUI}/../.." && pwd)"
# shellcheck source=lib.sh
source "${AQUI}/lib.sh"
HEPH_ANTIGO="${HEPH_ANTIGO:?defina HEPH_ANTIGO com o binário da versão anterior}"
HEPH_NOVO="${HEPH_NOVO:?defina HEPH_NOVO com o binário novo}"
APPS_DIR="${APPS_DIR:?defina APPS_DIR com os binários de teste}"
APP=antiga
PORTA=19010
UNIT="hephaestus-${APP}.service"
COPIA=/root/hephaestus-backup
SEGREDO=valor-que-a-migracao-imprimiu
BANCO="app_${APP}"

UNIT_FILE=/etc/systemd/system/hephaestus.service
daemon_prop() { systemctl show hephaestus.service -p "$1" --value; }
no_ar() { espera_ate 30 hephaestus status || falha "o daemon não respondeu"; }
versao_do() { "$1" version | awk '{print $NF}'; }
pid_do_app() { systemctl show "${UNIT}" -p MainPID --value; }
papeis_de() { hephaestus --json grants list | jq -r --arg s "$1" '.assignments[] | select(.subject == $s) | .role'; }
sql() { psql -U hephaestus -d "${BANCO}" -v ON_ERROR_STOP=1 -qtAc "$1"; }
url_do_app() { grep -m1 '^DATABASE_URL=' "/srv/apps/${APP}/env" | cut -d= -f2- | sed 's/^"//; s/"$//'; }
login() {
  curl -sS --max-time 10 -o /dev/null --write-out '%{http_code}' \
    --data-urlencode user=revogado --data-urlencode "password=$1" http://127.0.0.1:8787/login
}
rota_do_app() { curl -sS --max-time 10 "http://127.0.0.1:2019/id/hephaestus-${APP}"; }
rota_sem_chaves() { rota_do_app | jq -e '.["@id"] and ([.. | strings | select(test("[{}]"))] == [])'; }
trilha_integra() { hephaestus --json audit verify | jq -e '.ok == true' >/dev/null || falha "a trilha não confere"; }

# $1: the name that this version gives to the role of cli:ana.
confere_estado() {
  [[ "$(pid_do_app)" == "${PID}" ]] || falha "o app reiniciou com o daemon"
  http_imediato "${PORTA}" "segunda v2"
  [[ "$(hephaestus --json releases "${APP}" | jq -r '[(.releases // .)[].version] | sort | join(",")')" == "v1,v2" ]] \
    || falha "faltam releases"
  [[ "$(papeis_de cli:ana)" == "$1" ]] || falha "o papel de cli:ana mudou"
  hephaestus --json grants list | jq -e 'any(.grants[]; .id == "bia-antiga")' >/dev/null || falha "o grant sumiu"
  trilha_integra
}

troca_binario() {
  install -m 0755 "$1" /usr/local/bin/hephaestus
  systemctl start hephaestus.service
  no_ar
  [[ "$(hephaestus --json status | jq -r '.daemon.version')" == "$(versao_do "$1")" ]] \
    || falha "o daemon não está na versão instalada"
}

passo "estado criado pela versão anterior ($(versao_do "${HEPH_ANTIGO}"))"
[[ "$(versao_do "${HEPH_ANTIGO}")" != "$(versao_do "${HEPH_NOVO}")" ]] || falha "as duas versões são iguais"
[[ "$(versao_do hephaestus)" == "$(versao_do "${HEPH_ANTIGO}")" ]] || falha "o setup não instalou a versão anterior"
if cmp -s "${UNIT_FILE}" "${RAIZ}/packaging/hephaestus.service"; then falha "the setup did not install the unit file of the previous version"; fi
[[ "$(daemon_prop OOMPolicy)" == stop ]] || falha "the previous unit file should have the default OOMPolicy"
cp -a /etc/hephaestus/config.toml "${APPS_DIR}/config.original"
# The hash is the one of crates/painel/src/state.rs (test password).
cat >>/etc/hephaestus/config.toml <<'TOML'

[deploy.apps.antiga]
migrate = ["/bin/sh", "-c", "echo $SEGREDO"]

[[panel_users]]
name = "revogado"
password_hash = "$argon2id$v=19$m=4096,t=3,p=1$c2FsdHNhbHRzYWx0cw$Z+4F2B+feZgXTFcRPZx4ZvbX2r1Jl+iqUxOQSpidMag"
TOML
systemctl restart hephaestus.service
no_ar
hephaestus apps create "${APP}" --port "${PORTA}"
hephaestus db provision "${APP}"
sql 'CREATE TABLE e2e(x int); INSERT INTO e2e VALUES (1);'
hephaestus db backup "${APP}"
backup_antigo="$(hephaestus --json db backups "${APP}" | jq -r '(.backups // .)[0].id')"
hephaestus env set "${APP}" MENSAGEM=primeira SEGREDO="${SEGREDO}"
versao_env="$(hephaestus --json env history "${APP}" | jq -r '.versions[0].version')"
hephaestus deploy "${APP}" "${APPS_DIR}/ola-v1" --version v1
hephaestus deploy "${APP}" "${APPS_DIR}/ola-v2" --version v2
hephaestus env set "${APP}" MENSAGEM=segunda --restart
http_imediato "${PORTA}" "segunda v2"
# A header value that the new version no longer applies: the route in Caddy still has it.
hephaestus domain set "${APP}" antiga.e2e.test
hephaestus domain header set "${APP}" antiga.e2e.test Cache-Control '{http.request.host}'
rota_do_app | grep '{http.request.host}' >/dev/null || falha "the previous version did not send the value to Caddy"
hephaestus grants add role cli:ana leitor
hephaestus grants add grant bia-antiga user:cli:bia app.read --on "app:${APP}"
[[ "$(papeis_de panel:revogado)" == "admin" ]] || falha "o usuário do painel deveria ter nascido admin"
hephaestus grants remove role panel:revogado admin
trilha_integra
PID="$(pid_do_app)"

passo "cópia com o daemon parado e troca do binário"
systemctl stop hephaestus.service
http_imediato "${PORTA}" "segunda v2"
mkdir -m 0700 "${COPIA}"
cp -a /var/lib/hephaestus "${COPIA}/state"
cp -a /etc/hephaestus "${COPIA}/config"
cp -a /usr/local/bin/hephaestus "${COPIA}/hephaestus"
cp -a "${UNIT_FILE}" "${COPIA}/hephaestus.service"
install -m 0644 "${RAIZ}/packaging/hephaestus.service" "${UNIT_FILE}"
systemctl daemon-reload
troca_binario "${HEPH_NOVO}"
[[ "$(daemon_prop OOMPolicy)" == continue && "$(daemon_prop NeedDaemonReload)" == no ]] || falha "the new unit file is not in use"
printf 'ok: new unit file in use\n'
confere_estado reader
espera_ate 30 rota_sem_chaves || falha "the route still has the value"
hephaestus domain header list "${APP}" | grep 'not applied' >/dev/null || falha "the list does not mark the value"
journalctl -u hephaestus.service --no-pager | grep 'antiga.e2e.test: cache-control' >/dev/null \
  || falha "the journal does not name the domain"
printf 'ok: header value out of the route\n'
[[ -z "$(papeis_de panel:revogado)" ]] || falha "o papel revogado na versão anterior voltou"
printf 'ok: papel revogado não voltou\n'
hephaestus --json grants list | jq -e '[.grants[] | tostring | select(test("leitor|operador"))] == []' >/dev/null \
  || falha "a grant still has a former role name"
hephaestus grants add role cli:caio operador
[[ "$(papeis_de cli:caio)" == "operator" ]] || falha "the former name of the role was not accepted"
hephaestus grants remove role cli:caio operador
printf 'ok: role names\n'

passo "version and language of the installed binary"
[[ "$(hephaestus --version)" == "hephaestus $(versao_do "${HEPH_NOVO}")" ]] || falha "--version differs from the version"
hephaestus --help | grep 'Audit trail' >/dev/null || falha "the help is not in English"
HEPHAESTUS_LANG=pt-BR hephaestus --help | grep 'Trilha de auditoria' >/dev/null || falha "the help is not in Portuguese"
curl -sS --max-time 10 http://127.0.0.1:8787/login | grep '<html lang="en">' >/dev/null || falha "the panel is not in English"
[[ "$(curl -sS --max-time 10 -o /dev/null --write-out '%{redirect_url}' http://127.0.0.1:8787/auditoria)" \
  == http://127.0.0.1:8787/audit ]] || falha "a former address of the panel did not redirect"
printf 'ok: version, language and panel address\n'

passo "o login do painel aceita o hash antigo"
[[ "$(login password)" == 303 ]] || falha "a senha certa não entrou"
[[ "$(login errada)" != 303 ]] || falha "a senha errada entrou"
printf 'ok: login do painel\n'

passo "o histórico de env da versão anterior abre na nova"
hephaestus env rollback "${APP}" "${versao_env}" --confirm "${APP}" --restart
http_imediato "${PORTA}" "primeira v2"
hephaestus env set "${APP}" MENSAGEM=segunda --restart
PID="$(pid_do_app)"

passo "language in the config of the daemon"
sed -i '1i language = "pt-BR"' /etc/hephaestus/config.toml
systemctl restart hephaestus.service
no_ar
curl -sS --max-time 10 http://127.0.0.1:8787/login | grep '<html lang="pt-BR">' >/dev/null || falha "the panel is not in Portuguese"
printf 'ok: panel in Portuguese\n'

passo "volta para a versão anterior com a cópia"
systemctl stop hephaestus.service
# Without the copy there is no way back: the previous version refuses the database of the new one.
recusa="$(timeout 20 "${COPIA}/hephaestus" daemon --config "${COPIA}/config/config.toml" 2>&1)" \
  && falha "the previous version opened the new database"
grep 'mais nova que este binário' <<<"${recusa}" >/dev/null || falha "the previous version failed for another reason: ${recusa}"
printf 'ok: the previous version refuses the new database\n'
rm -rf /var/lib/hephaestus /etc/hephaestus
cp -a "${COPIA}/state" /var/lib/hephaestus
cp -a "${COPIA}/config" /etc/hephaestus
troca_binario "${COPIA}/hephaestus"
confere_estado leitor
printf 'ok: the previous version runs with the new unit file\n'
# The former unit file, from the copy, also has to work: the way back must not depend on the new one.
systemctl stop hephaestus.service
cp -a "${COPIA}/hephaestus.service" "${UNIT_FILE}"
systemctl daemon-reload
troca_binario "${COPIA}/hephaestus"
[[ "$(daemon_prop OOMPolicy)" == stop ]] || falha "the former unit file is not in use"
confere_estado leitor
printf 'ok: the previous version runs with its own unit file\n'

passo "atualiza de novo e limpa"
systemctl stop hephaestus.service
install -m 0644 "${RAIZ}/packaging/hephaestus.service" "${UNIT_FILE}"
systemctl daemon-reload
troca_binario "${HEPH_NOVO}"
confere_estado reader
hephaestus deploy "${APP}" "${APPS_DIR}/ola-v1" --version v3
http_imediato "${PORTA}" "segunda v1"
trilha="$(hephaestus audit export --format jsonl)"
grep 'deploy.release' <<<"${trilha}" >/dev/null || falha "the exported trail has no deploy"
if grep "${SEGREDO}" <<<"${trilha}" >/dev/null; then falha "the trail holds a secret"; fi
unset trilha
# A backup that the previous version made, restored by the new one.
sql 'INSERT INTO e2e VALUES (2);'
hephaestus db restore "${APP}" "${backup_antigo}" --confirm "${APP}"
[[ "$(sql 'SELECT count(*) FROM e2e')" == 1 ]] || falha "o backup da versão anterior não voltou"
# New database password, with the steps of the 0.2.0 guide.
url_velha="$(url_do_app)"
hephaestus env unset "${APP}" DATABASE_URL
hephaestus db provision "${APP}"
hephaestus restart "${APP}"
[[ "$(psql "$(url_do_app)" -qtAc 'SELECT count(*) FROM e2e')" == 1 ]] || falha "a senha nova não conecta"
afirma_nao "a senha antiga do banco não vale mais" psql "${url_velha}" -qtAc 'SELECT 1'
unset url_velha
hephaestus grants remove role cli:ana leitor
hephaestus grants remove grant bia-antiga
hephaestus apps remove "${APP}" --confirm "${APP}" --drop-database
trilha_integra
install -m 0600 "${APPS_DIR}/config.original" /etc/hephaestus/config.toml
rm -rf "${COPIA}" "${APPS_DIR}/config.original"
systemctl restart hephaestus.service
no_ar

printf '\natualização completa: %s passos\n' "${TOTAL}"
