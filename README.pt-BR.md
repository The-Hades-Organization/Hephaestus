<p align="center">
  <img src="assets/banner.svg" alt="Hephaestus: um binário Rust que gerencia seus apps Rust numa VPS pequena, sem Docker. CLI, servidor MCP e painel web, uma só trilha de auditoria." width="100%">
</p>

# Hephaestus

[![CI](https://github.com/The-Hades-Organization/Hephaestus/actions/workflows/ci.yml/badge.svg)](https://github.com/The-Hades-Organization/Hephaestus/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Rust 1.93+](https://img.shields.io/badge/rust-1.93%2B-orange.svg)

[English](README.md) · **Português (Brasil)**

O Hephaestus é um único binário Rust que gerencia apps Rust (uma API HTTP e um banco PostgreSQL cada) numa VPS pequena, sem Docker. Ele cria apps, faz deploy de releases, inicia, para e reinicia os apps, lê os logs e o uso de recursos, cuida das variáveis de ambiente e dos bancos e registra toda mudança numa trilha de auditoria que dá para verificar.

É para quem opera sozinho os próprios apps Rust numa máquina, ou em poucas, e quer saber em segundos se tudo está de pé e resolver uma falha sem abrir um terminal. A CLI, um servidor MCP para agentes de IA e um painel web chamam a mesma API do daemon, então as permissões são as mesmas nas três. A CLI tem todas as operações; o painel e o MCP têm a maioria.

[Site](https://hephaestus-hades.vercel.app/pt-br/) · [Arquitetura](docs/architecture.md) · [CLI](docs/cli.md) · [Painel](docs/panel.md) · [MCP](docs/mcp.md) · [Changelog](CHANGELOG.md)

> [!NOTE]
> A release estável é a [v0.3.2](https://github.com/The-Hades-Organization/Hephaestus/releases/tag/v0.3.2). A [v1.0.0-rc.1](https://github.com/The-Hades-Organization/Hephaestus/releases/tag/v1.0.0-rc.1) é uma candidata, para testar antes da 1.0.0. A API é estável a partir da 1.0.0, e o [compatibility.md](docs/compatibility.md) diz o que isso cobre. Quem vem de uma versão anterior segue o [guia de atualização](docs/upgrade.md).
>
> - **Funciona hoje, com testes:** apps num host, ou em vários hosts a partir de um painel, com systemd, Caddy e um PostgreSQL nativo; a trilha de auditoria; a config declarativa por app; o deploy azul/verde; a checagem do SQL pendente antes de uma migração, com o [Eugene](https://github.com/kaaveland/eugene); os domínios com o estado do certificado TLS de cada um; a checagem contínua de saúde; a linha do tempo de eventos. O CI também roda um teste ponta a ponta em x86_64 e aarch64, com systemd, PostgreSQL e Caddy de verdade.
> - **Em aberto:** métricas além dos 7 dias de amostras que o daemon guarda.

## Instalação

Você precisa de um host Linux com systemd, de um PostgreSQL nativo se quiser bancos gerenciados e do Caddy se quiser domínios públicos. O daemon roda como root porque cria usuários Linux e instala units do systemd para cada app.

O [workflow de release](.github/workflows/release.yml) gera dois binários musl estáticos, `hephaestus-x86_64-unknown-linux-musl` e `hephaestus-aarch64-unknown-linux-musl`, com um arquivo `SHA256SUMS`. Uma tag `v*` também cria a release no GitHub, com os dois arquivos.

```sh
# Baixe o binário da sua arquitetura e o SHA256SUMS da última release, e então:
sha256sum --check --ignore-missing SHA256SUMS
sudo install -m 0755 hephaestus-x86_64-unknown-linux-musl /usr/local/bin/hephaestus
```

Para compilar do código-fonte, você precisa do Rust 1.93 ou mais novo (o `rust-toolchain.toml` fixa a 1.93.0):

```sh
cargo build --release --locked -p hephaestus
```

Configure o daemon:

```sh
# Fora de um clone deste repositório, baixe antes o arquivo da unit da sua versão:
# curl -fsSL --create-dirs -o packaging/hephaestus.service https://raw.githubusercontent.com/The-Hades-Organization/Hephaestus/v0.3.2/packaging/hephaestus.service
# ou, para a versão candidata:
# curl -fsSL --create-dirs -o packaging/hephaestus.service https://raw.githubusercontent.com/The-Hades-Organization/Hephaestus/v1.0.0-rc.1/packaging/hephaestus.service
sudo install -d -m 0700 /etc/hephaestus /var/lib/hephaestus
sudo install -m 0600 config.toml /etc/hephaestus/config.toml
sudo install -m 0644 packaging/hephaestus.service /etc/systemd/system/hephaestus.service
sudo systemctl daemon-reload
sudo systemctl enable --now hephaestus.service
```

Um `config.toml` mínimo; o [daemon.md](docs/daemon.md#paths-and-limits) lista as chaves básicas e diz em que página estão as outras:

```toml
socket_allowed_uids = [0]   # quem pode usar o socket unix (padrão: root)
http_port = 8787            # só em loopback
```

## Primeiros passos

Rode como root, o que o `socket_allowed_uids` padrão permite. A CLI fala com o daemon pelo `/run/hephaestus/api.sock`; o `cli:root` é `admin` desde a primeira subida.

```sh
hephaestus status                              # saúde e identidade
hephaestus apps create loja --port 9010        # unit, usuário e diretórios do app
hephaestus deploy loja ./loja-binario --version v1
hephaestus env set loja --stdin < loja.env --restart
hephaestus logs loja -n 50
hephaestus health loja                         # disponibilidade e incidentes
hephaestus audit verify                        # confere a cadeia de hashes
```

O `hephaestus deploy` instala o binário como uma release em `/srv/apps/loja/releases/v1/` e aponta o `current` para ela. Com uma URL de saúde configurada, uma release que falha volta sozinha. Outros comandos: `rollback`, `releases`, `domain`, `db`, `scale`, `events`, `plan`, `apply`, `export`, `grants` e `peers`; o [cli.md](docs/cli.md) lista todos.

## Três interfaces

As três chamam a mesma API `/v1`. O daemon decide o acesso e grava o registro de auditoria, seja qual for a interface usada.

| Interface | Como conecta | Ator na trilha de auditoria |
|---|---|---|
| CLI | `hephaestus <comando>` pelo socket unix | `cli:<usuário do SO>` |
| MCP | `hephaestus mcp` por stdio, ou `POST /mcp` em loopback com um token `mcp` | `cli:<usuário do SO>` ou `mcp:<nome do token>` |
| Painel | Interface web em `127.0.0.1`, com login por senha | `panel:<usuário>` |

- **CLI.** Todas as operações, com `--json` para saída de máquina e `--host` para agir num par configurado. Veja [cli.md](docs/cli.md).
- **MCP.** Um servidor MCP para agentes de IA. As ferramentas destrutivas exigem o argumento `confirm`, e o que o agente faz aparece na mesma trilha de auditoria. Veja [mcp.md](docs/mcp.md).
- **Painel.** HTML renderizado no servidor com htmx, embutido no binário, sem build de JavaScript. Lista a frota e mostra, por app, estado, domínios e certificados, logs, métricas, saúde, eventos, ambiente, releases, bancos e a trilha de auditoria. Escuta só em loopback; de fora, o acesso é por túnel SSH. Veja [panel.md](docs/panel.md).

## Trilha de auditoria

Toda mudança é autorizada e registrada pela [Strig](https://github.com/The-Hades-Organization/Strig), a biblioteca de autorização da mesma organização. A trilha só cresce e é encadeada por hashes SHA-256 no nível `forensic` da Strig, então um registro alterado ou removido quebra a cadeia. O `hephaestus audit verify` (e o `GET /v1/audit/verify`) reconfere a cadeia e diz o tipo de quebra.

Os papéis são `admin`, `operator` (operador) e `reader` (leitor). Um recurso que o chamador não pode ver responde como se não existisse, e uma decisão que não pode ser avaliada nega. Os valores das variáveis de ambiente nunca aparecem na API, na trilha nem no painel. Veja [architecture.md](docs/architecture.md) e [decisions.md](docs/decisions.md).

## Documentação

| Página | Trata de |
|---|---|
| [Arquitetura](docs/architecture.md) | Crates, fluxo de uma requisição, permissões, layout no disco |
| [CLI](docs/cli.md) | Todo comando, flag e código de saída |
| [Daemon](docs/daemon.md) | Autométricas, watchdog, pico de memória |
| [Config declarativa](docs/declarative.md) | `hephaestus.toml`: `plan`, `apply`, `export` |
| [Deploy](docs/deploy.md) | Releases, azul/verde, rollback, domínios, releases do GitHub, instâncias, segunda VPS |
| [Eventos](docs/events.md) | Linha do tempo de eventos por app |
| [MCP](docs/mcp.md) | Transportes e ferramentas |
| [Migração](docs/migration.md) | Levar um app de Docker Compose para o Hephaestus |
| [Painel](docs/panel.md) | Telas, login, sessões |
| [PostgreSQL](docs/postgres.md) | Bancos gerenciados e backups |
| [Saúde](docs/health.md) | Checagens contínuas de disponibilidade |
| [Atualização](docs/upgrade.md) | Da 0.3.x e da 0.2.0: cópia, passos, o que conferir, como voltar |
| [Compatibilidade](docs/compatibility.md) | O que fica estável a partir da 1.0, nomes antigos, o que quebra e quando |
| [Teste ponta a ponta](docs/e2e.md) | A execução do CI com systemd de verdade |
| [Decisões](docs/decisions.md) | Por que o desenho é como é |

A documentação em `docs/` está em inglês. A CLI, o painel e o MCP falam inglês por padrão e português do Brasil se você escolher: `language = "pt-BR"` no `config.toml` para o daemon, o painel e o MCP por HTTP, `HEPHAESTUS_LANG=pt-BR` ou `--lang pt-BR` para a CLI e o `hephaestus mcp`.

## Contribuindo

Issues e pull requests são bem-vindos em português ou inglês. Leia antes o [CONTRIBUTING.md](CONTRIBUTING.md). O CI roda:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

## Segurança e licença

Reporte vulnerabilidades de forma privada pelos GitHub Security Advisories, nunca em issue pública. Veja [SECURITY.md](SECURITY.md).

O Hephaestus é distribuído sob a [licença MIT](LICENSE).
