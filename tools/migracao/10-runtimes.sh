#!/usr/bin/env bash
# Instala go, zig e wasmtime em /opt/hephaestus-runtimes/<nome>-<versão>/ com checksum, e liga
# /opt/hephaestus-runtimes/bin/* aos executáveis. Idempotente: o que já está na versão não baixa de novo.
# Volta: remova /opt/hephaestus-runtimes (nada mais é tocado).
# Uso: 10-runtimes.sh [--dry-run]
#
# Os sha256 abaixo precisam ser preenchidos com os publicados por cada projeto antes do ensaio
# (go.dev/dl, ziglang.org/download/index.json, página de release do wasmtime). Sem hash, o passo recusa.
SELF_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "${SELF_DIR}/lib.sh"
parse_common_args "$@"

GO_VERSION=1.22.0
ZIG_VERSION=0.15.2
WASMTIME_VERSION=47.0.3
: "${GO_SHA256:=}"
: "${ZIG_SHA256:=}"
: "${WASMTIME_SHA256:=}"

GO_URL="https://go.dev/dl/go${GO_VERSION}.linux-amd64.tar.gz"
ZIG_URL="https://ziglang.org/download/${ZIG_VERSION}/zig-x86_64-linux-${ZIG_VERSION}.tar.xz"
WASMTIME_URL="https://github.com/bytecodealliance/wasmtime/releases/download/v${WASMTIME_VERSION}/wasmtime-v${WASMTIME_VERSION}-x86_64-linux.tar.xz"

need_cmd curl tar sha256sum
[[ "${DRY_RUN}" == 1 ]] || need_root

# install_runtime <nome> <versão> <url> <sha256> <caminho do executável dentro do diretório>
install_runtime() {
  local name="$1" version="$2" url="$3" sha="$4" exe="$5"
  local dest="${RUNTIMES_DIR}/${name}-${version}"
  if [[ -x "${dest}/${exe}" ]]; then
    log "${name} ${version} já instalado"
  else
    [[ -n "${sha}" ]] || die "informe ${name^^}_SHA256 (checksum publicado pelo projeto) para ${name} ${version}"
    local tmp="${WORK_DIR}/${name}-${version}.tar"
    ensure_work_dir
    log "baixando ${name} ${version}"
    run curl -fsSL --proto '=https' --tlsv1.2 --max-time 300 -o "${tmp}" "${url}"
    [[ "${DRY_RUN}" == 1 ]] || check_sha256 "${tmp}" "${sha}"
    run install -d -m 0755 "${dest}"
    run tar -xf "${tmp}" -C "${dest}" --strip-components=1
    run rm -f "${tmp}"
  fi
  run install -d -m 0755 "${RUNTIMES_DIR}/bin"
  run ln -sfn "${dest}/${exe}" "${RUNTIMES_DIR}/bin/$(basename "${exe}")"
}

install_runtime go "${GO_VERSION}" "${GO_URL}" "${GO_SHA256}" bin/go
install_runtime zig "${ZIG_VERSION}" "${ZIG_URL}" "${ZIG_SHA256}" zig
install_runtime wasmtime "${WASMTIME_VERSION}" "${WASMTIME_URL}" "${WASMTIME_SHA256}" wasmtime
# O gofmt acompanha o go; o app chama os dois.
run ln -sfn "${RUNTIMES_DIR}/go-${GO_VERSION}/bin/gofmt" "${RUNTIMES_DIR}/bin/gofmt"

if [[ "${DRY_RUN}" != 1 ]]; then
  # Verificação: cada runtime responde na versão pedida, com o PATH que o app vai usar.
  PATH="${RUNTIMES_DIR}/bin:${PATH}"
  go version | grep -q "go${GO_VERSION}" || die "go não está em ${GO_VERSION}"
  [[ "$(zig version)" == "${ZIG_VERSION}" ]] || die "zig não está em ${ZIG_VERSION}"
  wasmtime --version | grep -q "${WASMTIME_VERSION}" || die "wasmtime não está em ${WASMTIME_VERSION}"
  log "runtimes ok: PATH do app deve começar por ${RUNTIMES_DIR}/bin (o 30-app.sh grava isso no env)"
fi
