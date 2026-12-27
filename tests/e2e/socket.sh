#!/usr/bin/env bash
# Who can open the API socket: only root by default, and the users of `socket_allowed_uids` when the list has them.
# Runs as root, after setup.sh.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=lib.sh
source "${HERE}/lib.sh"
CONFIG=/etc/hephaestus/config.toml
SOCKET=/run/hephaestus/api.sock
LISTED=heph-listed
OTHER=heph-other
WORK="$(mktemp -d)"
trap 'rm -rf "${WORK}"' EXIT

restart_daemon() {
  systemctl restart hephaestus.service
  espera_ate 30 hephaestus status || falha "the daemon did not come back"
}
# connects <user>: whether the kernel lets the user open the socket, before any answer of the daemon.
connects() {
  sudo -u "$1" python3 -I -c '
import socket, sys
try:
    socket.socket(socket.AF_UNIX).connect(sys.argv[1])
except PermissionError:
    sys.exit(3)' "${SOCKET}"
}
refused() {
  local code=0
  connects "$1" || code=$?
  [[ "${code}" == 3 ]] || falha "$1 should not open the socket (exit ${code})"
  printf 'ok: %s cannot open the socket\n' "$1"
}
mode() { stat -c '%a %U %G' "${SOCKET}"; }
has_acl() { python3 -I -c 'import os, sys; sys.exit("system.posix_acl_access" not in os.listxattr(sys.argv[1]))' "${SOCKET}"; }

useradd --system --no-create-home --shell /usr/sbin/nologin "${LISTED}"
useradd --system --no-create-home --shell /usr/sbin/nologin "${OTHER}"
cp -a "${CONFIG}" "${WORK}/config.toml"

passo "by default only root opens the socket"
grep -x 'socket_allowed_uids = \[0\]' "${CONFIG}" >/dev/null || falha "the config does not have the default (invalid test)"
[[ "$(mode)" == "600 root root" ]] || falha "mode of the socket: $(mode)"
if has_acl; then falha "the socket has an access list by default"; fi
refused "${LISTED}"
refused "${OTHER}"

passo "a listed user opens the socket, and nobody else"
sed -i "s/^socket_allowed_uids = .*/socket_allowed_uids = [0, $(id -u "${LISTED}")]/" "${CONFIG}"
restart_daemon
[[ "$(stat -c '%U %G' "${SOCKET}")" == "root root" ]] || falha "owner of the socket: $(mode)"
connects "${LISTED}" || falha "${LISTED} is on the list and cannot open the socket"
refused "${OTHER}"
# The group and the other bits give nothing by themselves: a process in the group of root stays out.
code=0
sudo -u "${OTHER}" -g root python3 -I -c 'import socket, sys
try:
    socket.socket(socket.AF_UNIX).connect(sys.argv[1])
except PermissionError:
    sys.exit(3)' "${SOCKET}" || code=$?
[[ "${code}" == 3 ]] || falha "the group of root opens the socket (exit ${code})"
printf 'ok: the group of the socket does not open it\n'

passo "the list opens the door, and the roles say what the user can do"
as_listed() { sudo -u "${LISTED}" hephaestus "$@"; }
out="$(as_listed --json status)" || falha "a listed user gets no answer"
jq -e --arg actor "cli:${LISTED}" '.whoami.actor == $actor and .daemon == null' <<<"${out}" >/dev/null \
  || falha "a user without a role: ${out}"
hephaestus grants add role "cli:${LISTED}" reader
as_listed --json apps list >/dev/null || falha "a reader cannot list the apps"
code=0
as_listed apps create intruder --port 19051 || code=$?
[[ "${code}" == 5 ]] || falha "a reader creating an app should be denied (5), the CLI left with ${code}"
printf 'ok: the user acts as cli:%s, with its role only\n' "${LISTED}"
hephaestus grants remove role "cli:${LISTED}" reader

passo "the directory of the socket has to belong to root"
MOVED="${WORK}/moved"
sed "s|^socket_allowed_uids|socket_path = \"${MOVED}/deep/api.sock\"\nstate_db = \"${WORK}/moved-state/state.db\"\n&|" \
  "${WORK}/config.toml" >"${WORK}/moved.toml"
mkdir -p "${MOVED}/deep"
# not_started <directory that the message names>
not_started() {
  local code=0
  timeout 20 hephaestus daemon --config "${WORK}/moved.toml" >"${WORK}/moved.log" 2>&1 || code=$?
  [[ "${code}" != 0 && "${code}" != 124 ]] || falha "the daemon started (exit ${code}): $(cat "${WORK}/moved.log")"
  grep -F "socket_path: $1 has to belong to root" "${WORK}/moved.log" >/dev/null || falha "$(cat "${WORK}/moved.log")"
  [[ ! -e "${WORK}/moved-state" && ! -e "${MOVED}/deep/api.sock" ]] || falha "the daemon wrote something before the check"
  printf 'ok: refused, and nothing was written\n'
}
chown "${OTHER}" "${MOVED}"
not_started "${MOVED}"
chown root "${MOVED}"
chmod 0775 "${MOVED}/deep"
not_started "${MOVED}/deep"

passo "taking the user off the list closes the socket again"
install -m 0600 "${WORK}/config.toml" "${CONFIG}"
restart_daemon
[[ "$(mode)" == "600 root root" ]] || falha "mode of the socket: $(mode)"
if has_acl; then falha "the access list stayed"; fi
refused "${LISTED}"

userdel "${LISTED}"
userdel "${OTHER}"
printf '\nsocket complete: %s steps\n' "${TOTAL}"
