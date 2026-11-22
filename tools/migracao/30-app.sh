#!/usr/bin/env bash
# Cria o app no Hephaestus, importa o .env do compose, extrai o binário da imagem, confere a glibc,
# faz o deploy e confere a saúde. Idempotente: app e env já existentes são atualizados, não recriados.
# O app roda com data/ como diretório de trabalho (./files e ./logs relativos, como no container).
# Volta: `hephaestus apps remove <app> --confirm <app>` (o banco fica, salvo --drop-database).
# Uso: 30-app.sh [--dry-run] [--version <tag>]   (padrão da versão: data UTC)
SELF_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "${SELF_DIR}/lib.sh"
parse_common_args "$@"
VERSION="$(date -u +%Y%m%d-%H%M)"
for ((i = 0; i < ${#ARGS_REST[@]}; i++)); do
  [[ "${ARGS_REST[i]}" == "--version" ]] && VERSION="${ARGS_REST[i + 1]:?--version pede um valor}"
done

need_cmd docker "${HPH}" python3 ldd
[[ "${DRY_RUN}" == 1 ]] || need_root
ensure_work_dir
BIN="${WORK_DIR}/${APP}.bin"
ENV_SRC="${COMPOSE_DIR}/.env"
[[ -f "${ENV_SRC}" ]] || die "${ENV_SRC} não existe"

if ! hph apps show "${APP}" >/dev/null 2>&1; then
  log "criando o app ${APP}"
  run "${HPH}" apps create "${APP}" --port "${APP_PORT}" --memory-mb 512 --cpu-percent 100 --workdir-data
else
  log "app ${APP} já existe"
fi

log "importando o .env do compose (valores não são impressos)"
run "${HPH}" env import "${APP}" "${ENV_SRC}"
# Runtimes de /opt (10-runtimes.sh): o app executa código de usuário com go, zig e wasmtime no PATH.
# PATH, WASMTIME_PATH, GO_PATH e ZIG_PATH do .env antigo apontavam para /usr/local e /root: reescritos.
if [[ "${DRY_RUN}" == 1 ]]; then
  log "dry-run: env set PATH/WASMTIME_PATH/GO_PATH/ZIG_PATH para ${RUNTIMES_DIR}/bin"
else
  printf '%s\n' \
    "PATH=${RUNTIMES_DIR}/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin" \
    "WASMTIME_PATH=${RUNTIMES_DIR}/bin/wasmtime" \
    "GO_PATH=${RUNTIMES_DIR}/bin/go" \
    "ZIG_PATH=${RUNTIMES_DIR}/bin/zig" |
    "${HPH}" env set "${APP}" --stdin >/dev/null
  log "variáveis de runtime gravadas"
fi

log "extraindo o binário da imagem ${APP_IMAGE}"
if [[ "${DRY_RUN}" != 1 ]]; then
  cid="$(docker create "${APP_IMAGE}")"
  trap 'docker rm -f "${cid}" >/dev/null 2>&1 || true' EXIT
  docker cp "${cid}:/app/app" "${BIN}"
  docker rm -f "${cid}" >/dev/null
  trap - EXIT
  chmod 0700 "${BIN}"
  log "binário: $(stat -c %s "${BIN}") bytes, sha256 $(sha256sum "${BIN}" | cut -c1-16)…"
  # glibc: o binário não pode pedir símbolo mais novo que o do host.
  host_glibc="$(ldd --version | head -1 | grep -o '[0-9]\+\.[0-9]\+$')"
  need_glibc="$(strings -a "${BIN}" 2>/dev/null | grep -o 'GLIBC_[0-9]\+\.[0-9]\+' | sed 's/GLIBC_//' | sort -V | tail -1 || true)"
  if [[ -n "${need_glibc}" ]]; then
    [[ "$(printf '%s\n%s\n' "${need_glibc}" "${host_glibc}" | sort -V | tail -1)" == "${host_glibc}" ]] ||
      die "o binário pede GLIBC_${need_glibc} e o host tem ${host_glibc}"
    log "glibc: binário pede até ${need_glibc}, host ${host_glibc}"
  else
    log "aviso: sem símbolos GLIBC_* (binário estático?)"
  fi
fi

log "deploy da versão ${VERSION}"
run "${HPH}" deploy "${APP}" "${BIN}" --version "${VERSION}"
run rm -f "${BIN}"

if [[ "${DRY_RUN}" != 1 ]]; then
  "${HPH}" start "${APP}" >/dev/null 2>&1 || true
  ok=0
  for _ in $(seq 1 30); do
    if curl -fsS -o /dev/null --max-time 3 "http://127.0.0.1:${APP_PORT}/" 2>/dev/null ||
       [[ "$(curl -s -o /dev/null -w '%{http_code}' --max-time 3 "http://127.0.0.1:${APP_PORT}/")" =~ ^[234] ]]; then
      ok=1; break
    fi
    sleep 1
  done
  [[ "${ok}" == 1 ]] || die "o app não respondeu em 127.0.0.1:${APP_PORT} (veja: hephaestus logs ${APP} -n 50)"
  log "app respondeu em 127.0.0.1:${APP_PORT}"
  "${HPH}" apps show "${APP}"
fi
