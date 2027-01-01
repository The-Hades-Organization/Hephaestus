<p align="center">
  <img src="assets/banner.svg" alt="Hephaestus: um binário Rust que gerencia seus apps Rust numa VPS pequena, sem Docker. CLI, servidor MCP e painel web, uma só trilha de auditoria." width="100%">
</p>

# Hephaestus

[![CI](https://github.com/The-Hades-Organization/Hephaestus/actions/workflows/ci.yml/badge.svg)](https://github.com/The-Hades-Organization/Hephaestus/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Rust 1.93+](https://img.shields.io/badge/rust-1.93%2B-orange.svg)

[English](README.md) · **Português (Brasil)**

O Hephaestus é um único binário Rust que gerencia apps Rust (uma API HTTP e um banco PostgreSQL cada) numa VPS pequena, sem Docker. Ele cria apps, faz deploy de releases, inicia, para e reinicia os apps, lê os logs e o uso de recursos, cuida das variáveis de ambiente e dos bancos e registra toda mudança numa trilha de auditoria que dá para verificar.

É para quem opera sozinho os próprios apps Rust numa máquina, ou em poucas, e quer ver se tudo está no ar e resolver uma falha sem abrir um terminal. A CLI, um servidor MCP para agentes de IA e um painel web chamam a mesma API do daemon, então as permissões são as mesmas nos três. A CLI tem todas as operações; o painel e o MCP têm a maioria.

[Site](https://hephaestus-hades.vercel.app/pt-br/) · [Arquitetura](docs/architecture.md) · [CLI](docs/cli.md) · [Painel](docs/panel.md) · [MCP](docs/mcp.md) · [Changelog](CHANGELOG.md)

> [!NOTE]
> A release mais recente é a [v1.1.0](https://github.com/The-Hades-Organization/Hephaestus/releases/tag/v1.1.0). Quem vem de uma versão anterior segue o [guia de atualização](docs/upgrade.md). Leia os [limites](#limites) antes de pôr o Hephaestus num servidor importante.

Se esta ferramenta foi útil para você, considere deixar uma ⭐: ajuda outras pessoas a encontrá-la.

## O que ele faz

- **Apps.** Cada app é um serviço do systemd com usuário Linux próprio e limites próprios de memória e CPU. Ele pode rodar em várias instâncias atrás do Caddy.
- **Deploy.** Com uma instância, um domínio e uma URL de saúde, a release nova sobe ao lado da antiga e só recebe os visitantes depois de passar na checagem de saúde (azul/verde). Nos outros casos, o app reinicia na release nova. Se a release nova não sobe, a anterior volta. O binário vem da sua máquina ou de uma release do GitHub, que um [webhook](docs/deploy.md#ci-webhook) pode disparar, e o `rollback` volta a uma release anterior.
- **Migrações de banco.** Um comando que você configura roda antes da troca. O limite de espera por lock e a checagem do SQL pendente com o [Eugene](https://github.com/kaaveland/eugene), que você instala, são opcionais.
- **PostgreSQL.** Um banco e um papel do banco por app, backup diário com retenção, cópia opcional para outro lugar e uma restauração que antes guarda uma cópia de segurança. Fica desligado até você [configurar](docs/postgres.md).
- **Domínios.** Rotas do Caddy com aliases e cabeçalhos de resposta, e o estado e o vencimento de cada certificado TLS.
- **Observação.** Logs ao vivo, 7 dias de memória e CPU, uma checagem de saúde de cada app a cada 30 segundos por padrão, com 30 dias de histórico, e uma linha do tempo de deploys, quedas e reinícios.
- **Variáveis de ambiente.** Histórico cifrado, com volta a uma versão anterior. A API, a trilha de auditoria e o painel nunca mostram um valor.
- **Config declarativa.** Um `hephaestus.toml` por app: o `plan` compara com o servidor, o `apply` aplica e o `export` gera o arquivo. Ela nunca faz deploy de uma release.
- **Vários hosts.** O painel e a CLI também leem [outro host](docs/deploy.md#second-vps) com o Hephaestus e, se você permitir, operam nele. Algumas operações, como os logs, o envio de um binário, o `plan` e o `apply`, só funcionam no próprio host.

## Instalação

Você precisa de um host Linux com systemd, de um PostgreSQL nativo se quiser bancos gerenciados e do Caddy, [configurado para isso](#defina-um-domínio), se quiser domínios públicos. O daemon roda como root porque cria usuários Linux e instala units do systemd para cada app.

A release traz dois binários estáticos, para x86_64 e aarch64, e um arquivo `SHA256SUMS`. Num diretório vazio, baixe o binário, os checksums e o arquivo do serviço, confira o binário e instale. Em aarch64, troque `x86_64` por `aarch64`:

```sh
curl -fLO https://github.com/The-Hades-Organization/Hephaestus/releases/download/v1.1.0/hephaestus-x86_64-unknown-linux-musl
curl -fLO https://github.com/The-Hades-Organization/Hephaestus/releases/download/v1.1.0/SHA256SUMS
curl -fL --create-dirs -o packaging/hephaestus.service https://raw.githubusercontent.com/The-Hades-Organization/Hephaestus/v1.1.0/packaging/hephaestus.service
sha256sum --check --ignore-missing SHA256SUMS &&
sudo install -m 0755 hephaestus-x86_64-unknown-linux-musl /usr/local/bin/hephaestus &&
hephaestus --version
```

Depois salve isto como `config.toml` no mesmo diretório. Basta para começar; o [daemon.md](docs/daemon.md#paths-and-limits) lista as chaves básicas e diz em que página estão as outras:

```toml
socket_allowed_uids = [0]   # usuários que podem abrir o socket da API, por uid
http_port = 8787            # só em loopback
```

Leia o `packaging/hephaestus.service`, que vai rodar como root, e inicie o daemon:

```sh
sudo install -d -m 0700 /etc/hephaestus /var/lib/hephaestus
sudo install -m 0600 config.toml /etc/hephaestus/config.toml
sudo install -m 0644 packaging/hephaestus.service /etc/systemd/system/hephaestus.service
sudo systemctl daemon-reload
sudo systemctl enable --now hephaestus.service
```

Para compilar do código-fonte, você precisa do Rust 1.93 ou mais novo (o `rust-toolchain.toml` fixa a 1.93.0):

```sh
cargo build --release --locked -p hephaestus   # target/release/hephaestus
```

## Primeiros passos

Rode como root, o único usuário que o `socket_allowed_uids` padrão deixa entrar. Para deixar outro entrar, acrescente o uid dele e dê um papel ao `cli:<usuário>`: veja [daemon.md](docs/daemon.md#who-can-open-the-socket). A CLI fala com o daemon pelo `/run/hephaestus/api.sock`; o `cli:root` é `admin` desde a primeira subida.

O exemplo é um app chamado loja. Ele precisa escutar na porta que o Hephaestus põe na variável `PORT`, aqui 9010. As outras variáveis vão no `loja.env`, uma `NOME=valor` por linha; se não houver nenhuma, pule esse comando. O `loja-binario` é um binário Linux compilado para o processador do servidor. Um app começa com 128 MB de memória e 50% de uma CPU; mude com `--memory-mb` e `--cpu-percent`.

```sh
hephaestus status                              # saúde e identidade
hephaestus apps create loja --port 9010        # unit, usuário e diretórios do app
hephaestus env import loja loja.env
hephaestus deploy loja ./loja-binario --version v1
hephaestus logs loja -n 50
hephaestus health loja                         # disponibilidade e incidentes
hephaestus audit verify                        # confere a cadeia de hashes
```

O `hephaestus deploy` instala o binário como uma release em `/srv/apps/loja/releases/v1/` e aponta o `current` para ela. Se o primeiro deploy falha, o app fica parado, porque não há release anterior. Sem uma URL de saúde, a checagem só vê se o serviço está rodando e a porta está aberta, então [defina uma](docs/deploy.md#health-and-automatic-rollback) nos apps que importam:

```sh
hephaestus deploy-options loja --health-url http://127.0.0.1:9010/health
```

O [cli.md](docs/cli.md) lista todos os comandos.

### Defina um domínio

O `domain set` acrescenta uma rota a um Caddy em execução. O Caddy precisa da API de administração em `127.0.0.1:2019` e de um servidor chamado `srv0` que escute só em `:443`, como no [caddy-base.json](tools/migracao/caddy-base.json), e tem de rodar com `--resume`, senão perde as rotas ao reiniciar. O Caddyfile que vem no pacote do Caddy não faz isso.

O `--resume` prefere a última configuração que o Caddy salvou ao arquivo. Se o Caddy já rodou com outra, carregue este arquivo uma vez com `sudo caddy reload --config caddy-base.json`, com ele em execução. Isso troca toda a configuração do Caddy, então não faça num servidor que já serve outros sites.

Depois:

```sh
hephaestus domain set loja loja.example.com
```

## Três interfaces

As três chamam a mesma API `/v1`. O daemon decide o acesso e grava o registro de auditoria, seja qual for a interface usada.

| Interface | Como conecta | Ator na trilha de auditoria |
|---|---|---|
| CLI | `hephaestus <comando>` pelo socket unix | `cli:<usuário do SO>` |
| MCP | `hephaestus mcp` por stdio, ou `POST /mcp` em loopback com um token `mcp` | `cli:<usuário do SO>` ou `mcp:<nome do token>` |
| Painel | Interface web em `127.0.0.1`, com login por senha | `panel:<usuário>` |

- **CLI.** Todas as operações, com `--json` para saída de máquina e `--host` para agir num par configurado. Veja [cli.md](docs/cli.md).
- **MCP.** Um servidor MCP para agentes de IA. As ferramentas destrutivas exigem o argumento `confirm`, e o que o agente faz aparece na mesma trilha de auditoria. Um agente no servidor pode iniciar o `hephaestus mcp`, que age como o usuário Linux que o executa. Por padrão, só o root abre o socket, e o `cli:root` é `admin` se você não mudou o papel dele. Para dar menos permissões a um agente, use HTTP, com um token e um papel: veja [mcp.md](docs/mcp.md) e [o exemplo abaixo](#dê-acesso-a-um-agente-por-http).
- **Painel.** HTML renderizado no servidor com htmx, embutido no binário, sem build de JavaScript. Lista a frota e mostra, por app, estado, domínios e certificados, logs, métricas, saúde, eventos, ambiente, releases, bancos e a trilha de auditoria. Fica desligado até você [cadastrar um usuário](docs/panel.md#configuration) e escuta só em loopback; de fora, o acesso é por túnel SSH. Veja [panel.md](docs/panel.md).

### Dê acesso a um agente por HTTP

Crie um token. O comando guarda o token em `token.txt` e imprime o hash dele. Apague o arquivo depois de entregar o token ao agente:

```sh
openssl rand -hex 32 | tee token.txt | tr -d '\n' | sha256sum
```

Acrescente no fim do `/etc/hephaestus/config.toml`:

```toml
[[tokens]]
name = "ci-agent"
kind = "mcp"
sha256 = "cole o hash aqui, sem o traço"
```

Reinicie o daemon e dê um papel ao token. Sem papel, toda chamada é negada:

```sh
sudo systemctl restart hephaestus.service
sudo hephaestus grants add role mcp:ci-agent reader
```

O agente então chama `POST /mcp` em `127.0.0.1:8787` com os cabeçalhos `Authorization: Bearer <token>` e `Accept: application/json, text/event-stream`. Clientes MCP já enviam o segundo.

## Trilha de auditoria

Toda mudança é autorizada e registrada pelo [Strig](https://github.com/The-Hades-Organization/Strig), a biblioteca de autorização da mesma organização. A trilha só cresce e é encadeada por hashes SHA-256 no nível `forensic` do Strig, então um registro alterado ou removido quebra a cadeia. O `hephaestus audit verify` (e o `GET /v1/audit/verify`) reconfere a cadeia e diz o tipo de quebra.

Quem tem root ainda pode reescrever a trilha inteira, com os hashes.

| Papel | Pode |
|---|---|
| `admin` | Tudo |
| `operator` (operador) | Ler, iniciar e parar, escalar, fazer deploy, ver logs, cuidar dos domínios e dos bancos. Não mexe em variáveis de ambiente, limites de memória e CPU, criação e remoção de apps nem em grants, e não roda o `audit verify` |
| `reader` (leitor) | Ler os apps, a trilha de auditoria e o estado do daemon. Não vê logs |

O `grants` também concede ou nega uma permissão só, em todos os apps ou em um. Um recurso que o chamador não pode ver responde como se não existisse, e uma decisão que não pode ser avaliada nega. Veja [architecture.md](docs/architecture.md) e [decisions.md](docs/decisions.md).

## Limites

- **Não há alertas.** Se um app cair, você descobre olhando.
- **Qualquer app do servidor alcança a API de administração do Caddy** e pode mudar as rotas dos outros, até você mesmo [instalar a regra de firewall](docs/deploy.md#keep-the-apps-away-from-caddys-admin-api). O teste ponta a ponta confere a regra com o Caddy rodando como root. Ela não foi testada depois de reiniciar a máquina, nem com o Caddy rodando na conta `caddy`, então faça a checagem do guia depois de instalar e depois do próximo reinício. Os outros limites conhecidos estão no [SECURITY.md](SECURITY.md#limites-conhecidos).
- **O azul/verde exige** um app em execução com uma instância, um domínio, uma URL de saúde e memória para duas releases. A conta soma os limites de memória de todos os apps e compara com o `memory_ceiling_mb`, 640 MB por padrão, tenha a máquina o que tiver: com cinco apps de 128 MB, o deploy volta a ser um reinício. O `hephaestus plan` e o resultado do deploy avisam. Aumente em [`[instances]`](docs/deploy.md#multiple-instances), no `config.toml`, e reinicie o daemon. Uma migração de banco que já rodou não é desfeita, então ela precisa servir às duas releases.
- **Durante um deploy**, quase todas as outras mudanças naquele app são recusadas com um erro 409 e não mudam nada. Repita quando ele terminar.
- **O nome de um app não pode terminar em `-b`**, reservado para o segundo slot do azul/verde.
- **Os logs ao vivo têm poucas vagas:** 3 `logs --follow` ao mesmo tempo, 2 por quem chama, e 4 telas no painel, 3 por usuário.
- **As métricas** voltam até 7 dias.
- **Testado no Ubuntu 24.04**, em x86_64 e aarch64, com PostgreSQL 16 e Caddy: o CI instala o Hephaestus ali e percorre o ciclo de vida de um app de teste ([e2e.md](docs/e2e.md)). Outras distribuições não foram testadas.

## Compatibilidade

Na 1.x, o que o [compatibility.md](docs/compatibility.md) lista como estável (comandos, códigos de saída, campos do `--json`, a API `/v1`, ferramentas MCP, chaves da config e o layout no disco) só sai ou muda de nome numa nova versão principal, ou quando manter seria inseguro. A API recusa um campo ou parâmetro de consulta que não conhece, e o erro diz qual é: envie só os da sua versão.

## Documentação

| Página | Trata de |
|---|---|
| [Arquitetura](docs/architecture.md) | Crates, fluxo de uma requisição, permissões, layout no disco |
| [CLI](docs/cli.md) | Todo comando, flag e código de saída |
| [Daemon](docs/daemon.md) | Métricas do próprio daemon, watchdog, pico de memória |
| [Config declarativa](docs/declarative.md) | `hephaestus.toml`: `plan`, `apply`, `export` |
| [Deploy](docs/deploy.md) | Releases, azul/verde, rollback, domínios, releases do GitHub, instâncias, segunda VPS |
| [Eventos](docs/events.md) | Linha do tempo de eventos por app |
| [MCP](docs/mcp.md) | Transportes e ferramentas |
| [Migração](docs/migration.md) | Levar um app de Docker Compose para o Hephaestus |
| [Painel](docs/panel.md) | Telas, login, sessões |
| [PostgreSQL](docs/postgres.md) | Bancos gerenciados e backups |
| [Saúde](docs/health.md) | Checagens contínuas de disponibilidade |
| [Atualização](docs/upgrade.md) | Da 1.0.x, da 0.3.x, da 0.2.0 e da 0.1.0: cópia, passos, o que conferir, como voltar |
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

Reporte vulnerabilidades de forma privada, como diz o [SECURITY.md](SECURITY.md). Nunca descreva uma em issue pública. Só a última release 1.x recebe correções de segurança.

O Hephaestus é distribuído sob a [licença MIT](LICENSE).
