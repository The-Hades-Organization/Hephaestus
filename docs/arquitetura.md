# Arquitetura

O Hephaestus é um binário Rust (`hephaestus`) que gerencia apps Rust (API HTTP e PostgreSQL) numa VPS
pequena, sem Docker. Esta página descreve o núcleo: o que cada crate faz, o caminho de uma mutação até a
auditoria, o layout no disco e como uma unidade nova acrescenta rotas.

## Componentes

| Crate | Papel |
| --- | --- |
| `crates/api` | Tipos do contrato HTTP (serde), versionado em `/v1`, e o enum de códigos de erro estáveis. |
| `crates/core` | Domínio e regras: modelo de app, layout no disco, estado em SQLite, autorização, auditoria, driver systemd atrás de um trait e o `Manager`, que reúne tudo. Sem framework HTTP. |
| `crates/daemon` | axum, config, autenticação, roteador, socket unix e HTTP em `127.0.0.1`, driver systemd por D-Bus (`zbus`). |
| `crates/cli` | O binário `hephaestus`: `daemon`, `version` e `status`. A CLI completa é de outra unidade. |

A checagem periódica de disponibilidade (`daemon/health_monitor.rs`, regras em `core/availability`) é uma tarefa do daemon ao lado do amostrador de métricas; ver [saude.md](saude.md).

O `core` depende de `api` (os tipos de visão ficam no contrato). O `daemon` depende dos dois. O runtime é
`tokio` de uma thread só, com no máximo quatro threads de bloqueio: o `Manager` é síncrono e roda em
`spawn_blocking`, porque SQLite e systemd bloqueiam.

A linha do tempo de eventos (`core/events`, tabela `app_events`, migração 9) junta o que o Hephaestus faz com o que o amostrador observa; ver [eventos.md](eventos.md).

O daemon também amostra a si mesmo e avisa o systemd (`sd_notify`); ver `docs/daemon.md`.

## Entradas

- **Socket unix** (`/run/hephaestus/api.sock`, modo 0600): o daemon lê o uid do cliente por `SO_PEERCRED`
  e o aceita só se estiver em `socket_allowed_uids` (padrão: root). O ator vira `cli:<usuário do SO>`.
- **HTTP** em `127.0.0.1:<http_port>`: exige `Authorization: Bearer`. O arquivo de config guarda só o
  SHA-256 de cada token, com nome e tipo (`panel` ou `mcp`); o ator vira `panel:<nome>` ou `mcp:<nome>`.
  Nunca vira `cli:`. Sem tokens configurados, só `GET /v1/health` responde.

- **Webhook do GitHub** (`POST /v1/hooks/github/{app}`): só no listener HTTP, fora do Bearer; a autenticação
  é a assinatura HMAC do corpo. O ator vira `github:<repo>`. Ver [deploy.md](deploy.md).

Corpo de requisição e tempo de cada requisição têm teto, em todas as rotas.

## Fluxo de uma mutação

1. O middleware cria o contexto da requisição (id gerado no servidor, nunca vindo do cliente) e a
   autenticação resolve o ator.
2. O handler só delega: chama o `Manager` com o ator e os parâmetros já tipados.
3. O `Manager` pergunta ao `Engine` do Themis se o ator pode a ação sobre o recurso, **antes** de carregar
   o recurso. Recurso fora do alcance responde como inexistente (404, corpo igual ao de app que não
   existe); ação negada sobre recurso visível responde 403. Decisão que não pode ser avaliada nega.
4. Autorizado, o `Manager` executa a operação (SQLite, disco, systemd).
5. O resultado, ok ou erro com código estável, e a duração entram na trilha de auditoria. Negações e
   mudanças de grant entram na mesma trilha, pelo `AuditSink` do Themis sobre o SQLite.

A trilha é append-only e encadeada por hash (SHA-256, nível `forensic` do Themis). `GET /v1/audit/verify`
reconfere a cadeia e acusa linha alterada ou removida. `GET /v1/audit` aceita `actor`, `operation` e
`outcome` (igualdade exata, até 128 caracteres, aditivos): o filtro roda na consulta SQL sobre o JSON do
registro, então a página sai cheia mesmo quando poucas linhas casam.

## Recursos e permissões

Recursos: `app:<nome>` (ler, gerir, deploy, env, logs), `audit:log` (ler, verificar) e `system:hephaestus`
(criar app, ler e gerir grants). Papéis iniciais: `admin`, `operador` (gerir, deploy e logs; sem env nem
grants) e `leitor` (inclui `audit.read`). O primeiro `cli:root` nasce `admin`, uma vez só. Grants e
atribuições de papel moram no SQLite e só mudam pela `Governance` do Themis, que impede ficar sem `admin`.

## Instâncias

Um app roda em 1 a `max_per_app` instâncias (`core/manager/instances.rs`): a 0 é a unit original e as demais vêm do
template `hephaestus-<app>@.service`. Portas extras ficam em `app_instances` (migração 12) e o cursor de eventos é
por instância (migração 13). O estado do app é o agregado das instâncias; o Caddy balanceia entre todas.
Ver [deploy.md](deploy.md).

## Deploy azul/verde

Para app de uma instância com domínio, `core/deploy/staged.rs` sobe a release nova como unit temporária
(`hephaestus-<app>-next.service`) numa porta da faixa de instâncias, confere a saúde, troca o upstream do Caddy
com `PATCH` e só então drena e para a antiga. O planejador puro (`deploy/blue_green.rs`) decide entre azul/verde
e reinício; a escolha por app mora em `app_deploy_options` (migração 15). Ver [deploy.md](deploy.md).

## Layout no disco

```
/srv/apps/<app>/
  releases/<versão>/   um diretório por release
  current              symlink para a release ativa
  env                  variáveis do app, modo 0600
  (versões do env: tabela `env_versions` no SQLite, valores cifrados; ver decisoes.md §20)
/var/lib/hephaestus/state.db   SQLite em modo WAL, migrações embutidas no binário
/etc/hephaestus/config.toml    config, lida uma vez na subida
/run/hephaestus/api.sock       socket da API
/etc/systemd/system/<app>.service   unit gerada por app
```

Todo caminho é montado a partir de valores validados (nome por regex fechada, versão tipada) e conferido
dentro da raiz configurada.

## Como uma unidade adiciona rotas

O ponto de extensão é `crates/daemon/src/router.rs` (o cabeçalho do módulo tem o mesmo passo a passo):

1. Crie `crates/daemon/src/routes/<unidade>.rs` com `pub fn routes() -> Router<AppState>`. Cada handler
   recebe `Authed(caller)` e delega ao `Manager`; o handler não decide acesso.
2. Declare o módulo em `routes/mod.rs`.
3. Acrescente uma linha `.merge(routes::<unidade>::routes())` em `authenticated_routes`.
4. Tipos de requisição e resposta vão em `crates/api`; novos códigos de erro, em `ErrorCode`.
5. Novas permissões entram no catálogo do `core` (validado na subida) e a operação nova em `Operation`,
   em `core::audit` (o enum só cresce).

Rota registrada fora de `authenticated_routes` fica sem autenticação, mas o extrator `Authed` responde 401
sem identidade: o erro de registro falha fechado.

## Vários hosts

O crate `crates/peer` é o cliente HTTPS para outra VPS e implementa o trait `Backend` que o painel e a CLI
usam para falar com o host local ou com um par. O daemon serve `/peer/v1/*` para quem tem token de par
(`Actor::Peer`). Decisões e limites: [decisoes.md](decisoes.md), seção 21.
