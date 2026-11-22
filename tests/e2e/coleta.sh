#!/usr/bin/env bash
# Reúne o diagnóstico de uma falha do e2e em uma pasta: journal do daemon e das apps, e a trilha.
# Uso: coleta.sh <pasta>. Roda como root; não falha se algo faltar.
set -uo pipefail
DESTINO="${1:?pasta de destino}"
mkdir -p "${DESTINO}"
journalctl -u hephaestus.service --no-pager >"${DESTINO}/daemon.log" 2>&1
journalctl -u caddy-e2e.service --no-pager >"${DESTINO}/caddy.log" 2>&1
journalctl -u 'hephaestus-*.service' --no-pager >"${DESTINO}/apps.log" 2>&1
hephaestus --json audit export --format jsonl >"${DESTINO}/audit.jsonl" 2>&1
systemctl list-units --all 'hephaestus*' --no-pager >"${DESTINO}/units.txt" 2>&1
