#!/usr/bin/env python3
"""Minimal MCP client of the e2e: `hephaestus mcp` over stdio, one read tool and two writes.

Usage: mcp.py <app>. Exits with 1 at the first assertion that fails. mcp_tools.py calls every tool.
"""
import json
import subprocess
import sys

TIMEOUT_SEGUNDOS = 30


def main() -> int:
    app = sys.argv[1]
    processo = subprocess.Popen(
        ["hephaestus", "mcp"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=sys.stderr,
        text=True,
    )
    proximo_id = 0

    def enviar(metodo: str, params: dict | None = None, resposta: bool = True) -> dict | None:
        nonlocal proximo_id
        mensagem = {"jsonrpc": "2.0", "method": metodo}
        if params is not None:
            mensagem["params"] = params
        if resposta:
            proximo_id += 1
            mensagem["id"] = proximo_id
        processo.stdin.write(json.dumps(mensagem) + "\n")
        processo.stdin.flush()
        if not resposta:
            return None
        while True:
            linha = processo.stdout.readline()
            if not linha:
                raise SystemExit("FALHOU: servidor MCP encerrou sem responder")
            retorno = json.loads(linha)
            if retorno.get("id") == proximo_id:
                return retorno

    def ferramenta(nome: str, argumentos: dict) -> dict:
        retorno = enviar("tools/call", {"name": nome, "arguments": argumentos})
        if "error" in retorno:
            raise SystemExit(f"FALHOU: {nome} voltou erro de protocolo: {retorno['error']}")
        return retorno["result"]

    def texto(resultado: dict) -> str:
        return "".join(parte.get("text", "") for parte in resultado.get("content", []))

    enviar(
        "initialize",
        {
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": {"name": "e2e", "version": "0"},
        },
    )
    enviar("notifications/initialized", resposta=False)

    leitura = ferramenta("list_apps", {})
    if leitura.get("isError") or app not in texto(leitura):
        raise SystemExit(f"FALHOU: list_apps não trouxe {app}: {leitura}")
    print(f"ok: MCP list_apps lista {app}")

    recusa = ferramenta("restart_app", {"app": app, "confirm": "outro-nome"})
    if not recusa.get("isError"):
        raise SystemExit(f"FALHOU: restart_app com confirm errado deveria recusar: {recusa}")
    print("ok: MCP restart_app com confirm errado recusado")

    reinicio = ferramenta("restart_app", {"app": app, "confirm": app})
    if reinicio.get("isError"):
        raise SystemExit(f"FALHOU: restart_app com confirm: {reinicio}")
    print("ok: MCP restart_app com confirm executou")

    processo.stdin.close()
    try:
        processo.wait(timeout=TIMEOUT_SEGUNDOS)
    except subprocess.TimeoutExpired:
        processo.kill()
        raise SystemExit("FALHOU: servidor MCP não encerrou ao fechar a entrada")
    return 0


if __name__ == "__main__":
    sys.exit(main())
