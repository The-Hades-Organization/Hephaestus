#!/usr/bin/env bash
# Installs Hephaestus as on the VPS: Postgres 16 over a socket only, Caddy with a JSON config and the unit file.
# Runs as root, on a disposable VM (GitHub runner). Inputs: HEPH_BIN (daemon binary) and, optional,
# HEPH_UNIT (unit file; default: the one in packaging/).
set -euo pipefail

[[ "$(id -u)" == 0 ]] || { echo "rode como root, numa VM descartável" >&2; exit 1; }
AQUI="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
RAIZ="$(cd "${AQUI}/../.." && pwd)"
HEPH_BIN="${HEPH_BIN:?defina HEPH_BIN com o caminho do binário hephaestus}"
HEPH_UNIT="${HEPH_UNIT:-${RAIZ}/packaging/hephaestus.service}"

# 1. Packages, without starting any service: each one starts when its config is ready.
printf '#!/bin/sh\nexit 101\n' >/usr/sbin/policy-rc.d
chmod 755 /usr/sbin/policy-rc.d
trap 'rm -f /usr/sbin/policy-rc.d' EXIT
systemctl stop postgresql 2>/dev/null || true
systemctl mask caddy.service
DEBIAN_FRONTEND=noninteractive apt-get update -q
DEBIAN_FRONTEND=noninteractive apt-get install -y -q postgresql-16 postgresql-client-16 caddy nftables
rm -f /usr/sbin/policy-rc.d

# 2. Postgres over a socket only, admin role by peer of root.
pg_lsclusters | grep -q '^16 *main' || pg_createcluster 16 main
PGC=/etc/postgresql/16/main
sed -i "s/^#\?listen_addresses.*/listen_addresses = ''/" "${PGC}/postgresql.conf"
sed -i "s/^#\?shared_buffers.*/shared_buffers = 32MB/" "${PGC}/postgresql.conf"
sed -i "s/^#\?log_statement.*/log_statement = 'none'/" "${PGC}/postgresql.conf"
sed -i "s/^#\?max_connections.*/max_connections = 20/" "${PGC}/postgresql.conf"
echo 'hephaestus-root   root   hephaestus' >>"${PGC}/pg_ident.conf"
# The order that worked on the VPS: postgres, then the map of hephaestus, then a password for the apps.
cat >"${PGC}/pg_hba.conf" <<'HBA'
local   all   postgres      peer
local   all   hephaestus    peer map=hephaestus-root
local   all   all           scram-sha-256
HBA
systemctl start postgresql@16-main
espera_pg() { sudo -u postgres psql -qtc 'SELECT 1' >/dev/null 2>&1; }
for _ in $(seq 1 30); do espera_pg && break; sleep 1; done
espera_pg || { echo "postgres não subiu" >&2; exit 1; }
sudo -u postgres psql -qc "CREATE ROLE hephaestus SUPERUSER LOGIN;"

# 3. Caddy: admin on loopback, server srv0 on :18080 without TLS, server tls on 127.0.0.1:18443.
mkdir -p /etc/caddy-e2e
install -m 0644 "${AQUI}/caddy.json" /etc/caddy-e2e/caddy.json
cat >/etc/systemd/system/caddy-e2e.service <<'UNIT'
[Unit]
Description=Caddy do e2e do Hephaestus (porta 18080, sem 80/443)
After=network.target
[Service]
ExecStart=/usr/bin/caddy run --config /etc/caddy-e2e/caddy.json
Restart=on-failure
MemoryMax=64M
[Install]
WantedBy=multi-user.target
UNIT

# 4. Hephaestus with its unit file (MemoryMax=64M included).
install -m 0755 "${HEPH_BIN}" /usr/local/bin/hephaestus
# /srv/apps by hand: the unit file of the previous release needs it. clean_install.sh proves the current one.
mkdir -p /etc/hephaestus /srv/apps /var/lib/hephaestus
chmod 700 /etc/hephaestus /var/lib/hephaestus
install -m 0600 "${AQUI}/config.toml" /etc/hephaestus/config.toml
install -m 0644 "${HEPH_UNIT}" /etc/systemd/system/hephaestus.service
systemctl daemon-reload
systemctl start caddy-e2e.service
systemctl start hephaestus.service

for _ in $(seq 1 30); do
  hephaestus status >/dev/null 2>&1 && break
  sleep 1
done
hephaestus status
echo "instalação concluída"
