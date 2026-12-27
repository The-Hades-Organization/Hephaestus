#!/usr/bin/env python3
"""Calls every tool of `hephaestus mcp` against the real daemon.

Usage: mcp_tools.py <app> <docs/mcp.md>. HEPH_CLI is the binary that serves MCP (default: the installed one). The app is on release v2 (v1 is installed too), has a
database, and is removed at the end. Exits with 1 at the first failed assertion, or if the server
has a tool that was not called.
"""
import json
import os
import re
import subprocess
import sys

app, docs = sys.argv[1:]
HOST = "mcp.e2e.test"
SECRET = "value-that-must-not-come-back"
server = subprocess.Popen([os.environ.get("HEPH_CLI", "hephaestus"), "mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
last_id = 0
# What no answer may have. The password of the database joins it below.
secrets = {SECRET}
called: set[str] = set()


def fail(message: str) -> None:
    server.kill()
    raise SystemExit(f"FALHOU: {message}")


def send(message: dict) -> None:
    server.stdin.write(json.dumps({"jsonrpc": "2.0", **message}) + "\n")
    server.stdin.flush()


def request(method: str, params: dict) -> dict:
    global last_id
    last_id += 1
    send({"id": last_id, "method": method, "params": params})
    for line in server.stdout:
        reply = json.loads(line)
        if reply.get("id") == last_id:
            return reply
    fail(f"the server ended without an answer to {method}")


def call(tool: str, arguments: dict) -> tuple[bool, str]:
    """(succeeded, text) of a tool call."""
    called.add(tool)
    reply = request("tools/call", {"name": tool, "arguments": arguments})
    if "error" in reply:
        fail(f"{tool} gave a protocol error: {reply['error']}")
    result = reply["result"]
    text = "".join(part.get("text", "") for part in result.get("content", []))
    if any(secret in text for secret in secrets):
        fail(f"{tool} answered with a secret value")
    return not result.get("isError", False), text


def ok(tool: str, expected: str = "", **arguments):
    """The tool works and its answer has `expected`. Gives the answer, parsed."""
    done, text = call(tool, arguments)
    if not done or expected not in text:
        fail(f"{tool} {arguments}: expected '{expected}', got {text[:600]}")
    print(f"ok: {tool}")
    return json.loads(text)


def refused(tool: str, expected: str, **arguments) -> None:
    done, text = call(tool, arguments)
    if done or expected not in text:
        fail(f"{tool} {arguments} should be refused with '{expected}', got {text[:600]}")
    print(f"ok: {tool} refused")


def expect_state(state: str) -> None:
    observed = ok("show_app", app=app)["observed_state"]
    if observed != state:
        fail(f"the app should be {state}, it is {observed}")


with open(f"/srv/apps/{app}/env", encoding="utf-8") as text:
    password = re.search(r"^DATABASE_URL=\"?postgres(?:ql)?://[^:]+:([^@]+)@", text.read(), re.M)
if password is None:
    fail("the app has no password in DATABASE_URL")
secrets.add(password.group(1))

request(
    "initialize",
    {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "e2e", "version": "0"}},
)
send({"method": "notifications/initialized"})
listed = {tool["name"] for tool in request("tools/list", {})["result"]["tools"]}
with open(docs, encoding="utf-8") as text:
    documented = set(re.findall(r"^\| `(\w+)` \| (?:read|write|destructive) \|", text.read(), re.M))
if listed != documented:
    fail(f"docs/mcp.md and tools/list differ: {sorted(listed ^ documented)}")
print(f"ok: {len(listed)} tools, the documented ones")

# Fleet, identity and trail.
ok("list_apps", app)
ok("fleet_status")
ok("whoami", "cli:root")
ok("daemon_status", "version", range="1h")
ok("app_health", app=app, range="24h")
ok("list_events", app, app=app, limit=5)
ok("list_audit", app, limit=20)
ok("verify_audit", '"ok":true')

# Env and its history. `call` checks that no answer has a secret value.
ok("set_env", app=app, set={"MCP_TOKEN": SECRET}, restart=True)
ok("list_env", "MCP_TOKEN", app=app)
newest, previous = (version["version"] for version in ok("env_history", "MCP_TOKEN", app=app)["versions"][:2])
ok("env_diff", "MCP_TOKEN", **{"app": app, "from": previous, "to": newest})
ok("list_audit", "app.env", limit=20)
ok("read_logs", "ola", app=app, lines=10, since="1h")
refused("env_rollback", "confirm", app=app, version=previous, confirm="other")
ok("env_rollback", "MCP_TOKEN", app=app, version=previous, confirm=app, restart=True)
# Back in the env, so that the checks of the next answers have something to find.
ok("set_env", app=app, set={"MCP_TOKEN": SECRET})

# Control and limits.
refused("stop_app", "confirm", app=app)
expect_state("running")
ok("stop_app", app=app, confirm=app)
expect_state("stopped")
ok("start_app", app=app)
ok("restart_app", app=app, confirm=app)
expect_state("running")
refused("set_limits", "confirm", app=app, memory_max_mb=96)
ok("set_limits", app=app, memory_max_mb=96, confirm=app)
if ok("show_app", app=app)["memory_max_mb"] != 96:
    fail("set_limits did not change the memory limit")
ok("scale_app", app=app, instances=2)
refused("scale_app", "confirm", app=app, instances=1)
if len(ok("show_app", app=app)["instances"]) != 2:
    fail("the app should have 2 instances")
ok("scale_app", app=app, instances=1, confirm=app)

# Domains.
ok("set_domain", app=app, domain=HOST)
ok("set_header", app=app, domain=HOST, name="Cache-Control", value="no-store")
ok("list_headers", "no-store", app=app)
ok("unset_header", app=app, domain=HOST, name="Cache-Control")
if "no-store" in json.dumps(ok("list_headers", app=app)):
    fail("unset_header did not remove the rule")
refused("unset_domain", "confirm", app=app, confirm="other")
ok("show_app", HOST, app=app)
ok("unset_domain", app=app, confirm=app)
if ok("show_app", app=app)["domain"] is not None:
    fail("unset_domain did not remove the domain")

# Releases and deploy options.
releases = ok("list_releases", app=app)["releases"]
if [release["version"] for release in releases if release["current"]] != ["v2"]:
    fail(f"v2 should be the current release: {releases}")
refused("rollback_release", "confirm", app=app, release="v1")
ok("rollback_release", '"current":"v1"', app=app, release="v1", confirm=app)
ok("deploy_strategy", "effective", app=app)
ok("set_deploy_strategy", "restart", app=app, strategy="restart")
ok("set_deploy_options", app=app, drain_secs=7)
if ok("deploy_options", app=app)["drain_secs"]["value"] != 7:
    fail("set_deploy_options did not change drain_secs")
ok("set_deploy_options", app=app, clear=["drain_secs"])
# The app has no GitHub source, and both tools have to say so.
refused("list_remote_releases", "github", app=app)
refused("deploy_from_release", "github", app=app)

# Database.
ok("provision_database", app=app)
ok("show_database", f"app_{app}", app=app)
ok("backup_database", app=app)
backup = ok("list_backups", app=app)["backups"][0]["id"]
refused("restore_database", "confirm", app=app, backup=backup)
ok("restore_database", '"healthy":true', app=app, backup=backup, confirm=app)

# Declarative config, from the file that describes the current state.
config = ok("export_config", app=app)["toml"]
config, changes = re.subn(r"(?m)^memory_max_mb = 96$", "memory_max_mb = 112", config)
if changes != 1:
    fail(f"the exported file does not have the memory limit: {config}")
ok("plan_config", "112", config=config)
ok("apply_config", config=config, confirm=True)
if ok("show_app", app=app)["memory_max_mb"] != 112:
    fail("apply_config did not change the memory limit")

refused("remove_app", "confirm", app=app, confirm="other")
ok("remove_app", '"database_dropped":true', app=app, confirm=app, drop_database=True)
ok("verify_audit", '"ok":true')

if listed != called:
    fail(f"tools that were not called: {sorted(listed ^ called)}")
server.stdin.close()
if server.wait(timeout=30) != 0:
    fail("the server did not end well when its input closed")
print(f"ok: all {len(called)} tools called")
