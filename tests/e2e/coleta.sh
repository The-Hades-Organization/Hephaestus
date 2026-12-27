#!/usr/bin/env bash
# Gathers the diagnostics of an e2e failure in a directory: the journal of the daemon and of the apps, and the trail.
# Usage: coleta.sh <directory>. Runs as root; does not fail if something is missing.
set -uo pipefail
DESTINO="${1:?pasta de destino}"
mkdir -p "${DESTINO}"
journalctl -u hephaestus.service --no-pager >"${DESTINO}/daemon.log" 2>&1
journalctl -u caddy-e2e.service --no-pager >"${DESTINO}/caddy.log" 2>&1
journalctl -u 'hephaestus-*.service' --no-pager >"${DESTINO}/apps.log" 2>&1
hephaestus --json audit export --format jsonl >"${DESTINO}/audit.jsonl" 2>&1
systemctl list-units --all 'hephaestus*' --no-pager >"${DESTINO}/units.txt" 2>&1
