#!/usr/bin/env bash
# Helpers do roteiro: cada passo imprime o nome e falha alto com a saída do comando.
# shellcheck shell=bash

TOTAL=0

passo() {
  TOTAL=$((TOTAL + 1))
  printf '\n== %02d. %s\n' "${TOTAL}" "$*"
}

falha() {
  printf 'FALHOU: %s\n' "$*" >&2
  exit 1
}

# afirma <descrição> <comando...>: o comando tem de sair com 0.
afirma() {
  local descricao="$1"
  shift
  if "$@" >/dev/null 2>&1; then
    printf 'ok: %s\n' "${descricao}"
  else
    falha "${descricao} (comando: $*)"
  fi
}

# afirma_nao <descrição> <comando...>: o comando tem de sair diferente de 0.
afirma_nao() {
  local descricao="$1"
  shift
  if "$@" >/dev/null 2>&1; then
    falha "${descricao} (esperava falha de: $*)"
  fi
  printf 'ok: %s\n' "${descricao}"
}

# http_imediato <porta> <trecho esperado> [host]: UMA tentativa, sem retry, com 200 e o trecho no corpo.
http_imediato() {
  local porta="$1" trecho="$2" host="${3:-}" corpo codigo saida
  local -a opcoes=(--silent --show-error --max-time 3 --write-out '\n%{http_code}')
  [[ -n "${host}" ]] && opcoes+=(--header "Host: ${host}")
  saida="$(curl "${opcoes[@]}" "http://127.0.0.1:${porta}/")" || falha "curl na porta ${porta} falhou na primeira tentativa"
  codigo="${saida##*$'\n'}"
  corpo="${saida%$'\n'*}"
  [[ "${codigo}" == "200" ]] || falha "porta ${porta}: HTTP ${codigo}, esperava 200 (corpo: ${corpo})"
  [[ "${corpo}" == *"${trecho}"* ]] || falha "porta ${porta}: corpo '${corpo}' sem '${trecho}'"
  printf 'ok: HTTP 200 em %s com "%s"\n' "${porta}" "${trecho}"
}

# espera_ate <segundos> <comando...>: repete a cada 0,5 s até o comando passar (só para estados assíncronos do SO).
espera_ate() {
  local limite="$1"
  shift
  local fim=$((SECONDS + limite))
  until "$@" >/dev/null 2>&1; do
    ((SECONDS < fim)) || return 1
    sleep 0.5
  done
}
