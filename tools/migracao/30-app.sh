#!/usr/bin/env bash
# Creates the app in Hephaestus, imports the compose .env, extracts the binary from the image, checks
# glibc, deploys and checks health. Idempotent: an existing app and env are updated, not recreated.
# The app runs with data/ as its working directory (relative ./files and ./logs, as in the container).
# Undo: `hephaestus apps remove <app> --confirm <app>` (the database stays, unless --drop-database).
# Usage: 30-app.sh [--dry-run] [--version <tag>]   (default version: UTC date)
SELF_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "${SELF_DIR}/lib.sh"
parse_common_args "$@"
VERSION="$(date -u +%Y%m%d-%H%M)"
for ((i = 0; i < ${#ARGS_REST[@]}; i++)); do
  [[ "${ARGS_REST[i]}" == "--version" ]] && VERSION="${ARGS_REST[i + 1]:?--version pede um valor}"
done

need_cmd docker "${HPH}" python3 getconf ss
# This step's health check looks at APP_PORT: with the old container still on it, its answer would
# pass for the new app's. Only the app's unit may be on the port (running the step again is normal).
if [[ "${DRY_RUN}" != 1 ]]; then
  foreign="$(port_pids_outside_unit "${APP_PORT}" "hephaestus-${APP}.service" | tr '\n' ' ')"
  [[ -z "${foreign// /}" ]] ||
    die "a porta ${APP_PORT} está ocupada por outro processo ($(port_owners "${APP_PORT}" | tr '\n' ' ')): pare o container antigo (docker compose stop) ou use outra APP_PORT"
fi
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

log "montando o env do app a partir do .env do compose (valores não são impressos)"
# Runtimes in /opt (10-runtimes.sh): the app runs user code with go, zig and wasmtime on the PATH.
apply_app_env "${APP}" "${ENV_SRC}"

log "extraindo o binário da imagem ${APP_IMAGE}"
if [[ "${DRY_RUN}" != 1 ]]; then
  cid="$(docker create "${APP_IMAGE}")"
  trap 'docker rm -f "${cid}" >/dev/null 2>&1 || true' EXIT
  docker cp "${cid}:/app/app" "${BIN}"
  docker rm -f "${cid}" >/dev/null
  trap - EXIT
  chmod 0700 "${BIN}"
  log "binário: $(stat -c %s "${BIN}") bytes, sha256 $(sha256sum "${BIN}" | cut -c1-16)…"
  # glibc: the binary must not ask for a symbol newer than the host's.
  host_glibc="$(getconf GNU_LIBC_VERSION | cut -d' ' -f2)"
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
