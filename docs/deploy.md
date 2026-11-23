# Deploy

Esta página descreve o ciclo de deploy: enviar um binário, instalá-lo como release, trocar o `current`,
conferir a saúde, voltar sozinho se a release nova não sobe, voltar à mão para outra release e ligar um
domínio. As operações são métodos do `Manager` (`crates/core/src/deploy/ops.rs`); as rotas só traduzem
HTTP (`crates/daemon/src/routes/deploy.rs`).

## Rotas

| Rota | Permissão | Resposta |
| --- | --- | --- |
| `GET /v1/apps/{nome}/releases` | `app.read` | `ReleaseList`, da mais nova para a mais antiga, com `current` marcado, tamanho e quem publicou. |
| `POST /v1/apps/{nome}/releases` | `app.deploy` | `201` com `DeployReport`. |
| `POST /v1/apps/{nome}/releases/pull` | `app.deploy` | `201` com `DeployReport`. Corpo `{ "release": "<tag>" }` ou `"latest"`. Ver [Deploy puxado do GitHub](#deploy-puxado-do-github-releases). |
| `GET /v1/apps/{nome}/releases/remote` | `app.deploy` | `RemoteReleaseList`: as últimas releases do repositório, com o asset que serve a esta máquina e `installed`. |
| `POST /v1/hooks/github/{nome}` | assinatura HMAC | Webhook de CI; só existe com segredo configurado e só no listener HTTP. |
| `POST /v1/apps/{nome}/rollback` | `app.deploy` | `200` com `DeployReport`. Corpo `{ "release": "<versão>" }`; `null` volta para a anterior. |
| `PUT /v1/apps/{nome}/domain` | `app.manage` | `AppView`. Corpo `{ "domain": "<host>" }`. |
| `DELETE /v1/apps/{nome}/domain` | `app.manage` | `AppView`. Remove também os aliases. |
| `POST /v1/apps/{nome}/aliases` | `app.manage` | `AppView`. Corpo `{ "domain": "<host>" }`. |
| `DELETE /v1/apps/{nome}/aliases/{host}` | `app.manage` | `AppView`. |
| `GET /v1/apps/{nome}/headers` | `app.read` | `HeaderList`: `{ host, name, value }` por regra; `value: null` manda remover o cabeçalho da resposta. |
| `PUT /v1/apps/{nome}/headers` | `app.manage` | `HeaderList`. Corpo `{ "host", "name", "value" }`; sem `value`, remove o cabeçalho da resposta. Repetir `host` e `name` troca o valor. |
| `DELETE /v1/apps/{nome}/headers/{host}/{nome}` | `app.manage` | `HeaderList`. Tira a regra; remover uma que não existe não muda nada. |

Quem não enxerga a app recebe 404; quem a enxerga mas não tem a permissão recebe 403. O papel `leitor` só
lista; `operador` e `admin` fazem o resto.

## Fluxo do upload

O corpo da requisição é o binário, sem JSON nem multipart. Os metadados vão em cabeçalhos:

| Cabeçalho | Conteúdo |
| --- | --- |
| `x-hephaestus-version` | Nome da release. Vira nome de diretório: sem separador e sem começar por ponto. |
| `x-hephaestus-sha256` | SHA-256 do corpo, em hexadecimal minúsculo. |
| `x-hephaestus-arch` | `x86_64` ou `aarch64`. Tem de ser a arquitetura da máquina. |

A ordem importa:

1. **Antes de ler o corpo**: o `Manager` decide o acesso, valida os cabeçalhos, recusa arquitetura diferente
   da da máquina e versão já publicada (409) e pega a trava da app. Uma app tem um deploy ou rollback por vez;
   o segundo pedido recebe 409.
2. **Teto**: se `Content-Length` passa de `max_release_bytes`, a resposta é 413 sem ler nada. Sem
   `Content-Length`, ou com um valor mentiroso, o corpo é cortado no teto e também responde 413. Nada do
   binário fica em memória: os pedaços vão por um canal curto até uma tarefa que grava em
   `.incoming/<versão>.part` (0600) e calcula o SHA-256 no caminho.
3. **Conferência**: o SHA-256 calculado tem de ser o informado, e o cabeçalho ELF tem de ser de 64 bits,
   little-endian e da arquitetura declarada. Falhou: 400 e nada fica instalado.
4. **Instalação**: o binário vai para `releases/<versão>/<app>` (0755), junto de `release.json`, e a
   release entra na tabela `releases`.
5. **Migração**, se a app declara uma (veja a config): roda antes da troca. Falhou ou estourou o tempo: a
   release nova é removida e a resposta é 409. O `current` não muda.
6. **Troca**: `previous` passa a apontar para o antigo `current`, e `current` para a release nova, cada link
   por rename atômico.
7. **Saúde**: o daemon reinicia a unit e confere a saúde (próxima seção).
8. **Retenção**: com a release ativada, as mais antigas além de `retain_releases` são apagadas. A `current`
   e a `previous` nunca saem.

Se a conexão cai ou o teto estoura no meio do corpo, o arquivo parcial é apagado e a recusa fica na
auditoria.

## Deploy azul/verde

App de uma instância com domínio no Caddy troca de release sem janela de erro. Cada passo vira um evento
na linha do tempo do app:

1. A release nova sobe como unit temporária `hephaestus-<app>-next.service`, com os mesmos limites e hardening
   da unit do app, numa porta temporária da faixa `[instances]`. A unit não tem `[Install]`: não sobe no boot.
2. Roda a migração (se declarada) e a checagem de saúde na porta temporária. Passou: evento `deploy_staged`.
3. O Caddy troca o upstream da rota (`PATCH` no `@id`, nunca remover-e-criar) para a porta temporária.
   O daemon vigia a candidata por `switch_watch_secs`; se a saúde cai, a rota volta para a release antiga, que
   segue viva, e a resposta é `rolled_back`. Evento `deploy_switched` quando a troca fica.
4. A release antiga é drenada por `drain_secs` (padrão 10 s). O `current` aponta para a release nova, a unit
   oficial reinicia nela e a rota volta para a porta oficial; passada a drenagem, a candidata para.
   Evento `deploy_drained`.

A porta oficial do app (`apps.port`) não muda: quem depende dela (outro serviço, firewall, `health_url`)
continua achando o app onde sempre achou. O custo é uma segunda drenagem e um reinício a mais da unit oficial,
descritos em `decisoes.md` §23.

Falha antes da troca (candidata não sobe, migração ou saúde falham, Caddy recusa): a unit temporária é
removida, o usuário não vê nada e a resposta é `rolled_back` com o motivo e evento `deploy_failed`.

**Estratégia por app.** `deploy.strategy` é `blue_green` ou `restart`. Padrão: `blue_green` quando o app tem
`health_url`, senão `restart`. A ordem de decisão é: escolha feita pela API, CLI, MCP ou painel
(`hephaestus deploy-strategy <app> [blue_green|restart|default]`; `GET`/`PUT /v1/apps/{app}/deploy-strategy`;
ferramentas `deploy_strategy` e `set_deploy_strategy`), depois `[deploy.apps.<app>] strategy`, depois o padrão.
`default` apaga a escolha. Ler pede `app.read`; mudar pede `app.deploy`.

**Quando o daemon cai no reinício.** Azul/verde exige uma instância, domínio com Caddy, uma release em
execução e memória para duas versões: durante a janela somam-se dois `MemoryMax`, e o daemon recusa o modo se
isso passa de `[instances] memory_ceiling_mb`. Nesses casos o deploy segue pelo reinício e o resultado traz
`notice` dizendo o porquê (o aviso só aparece se a estratégia foi pedida ou se a memória não comporta). O
resultado traz também `strategy`, a que de fato rodou.

## Saúde e rollback automático

Sem `health_url` na app, a saúde é a unit estar `active` e a porta da app aceitar conexão TCP em 127.0.0.1 depois do reinício (até 30 s). Com `health_url`, é um `GET`
nessa URL, que tem de responder 2xx. O daemon tenta até `health_attempts` vezes, esperando
`health_interval_secs` entre as tentativas, com `health_timeout_secs` em cada uma.

Se nenhuma tentativa passa, a release nova não fica no ar:

- Havia `current` antes: os links voltam ao que eram, a unit reinicia e a resposta é `201` com
  `outcome: "rolled_back"`, `health_ok: false`, `current` com a versão restaurada e `reason` com o motivo.
  A release rejeitada continua instalada e listada, para investigação.
- Era o primeiro deploy: não há para onde voltar. O `current` fica sem existir, a unit é parada e o estado
  desejado vira `stopped`. `current` na resposta é `null`.

Se restaurar os links ou reiniciar a unit também falha, a resposta é um erro, não `rolled_back`: o estado
precisa de olho humano.

## Rollback manual

`POST .../rollback` troca para a release pedida, ou para a `previous` se `release` é `null`. Responde 409
se a pedida já é a atual ou se não há anterior, e 404 se a versão não existe. Diferente do deploy, o
rollback manual **não desfaz** a troca quando a saúde falha: devolve `health_ok: false` e `reason`, e quem
pediu decide o que fazer.

## Domínios

`PUT .../domain` grava o domínio no banco e cria a rota no Caddy pela API admin. O host tem de estar em
minúsculas, sem esquema nem porta, com rótulos DNS válidos. Domínio já usado por outra app responde 409.
Se o Caddy recusa, o banco volta ao valor anterior e a resposta é 503. `DELETE` remove a rota e limpa o campo.

**Aliases.** Um app pode atender outros hosts além do principal (até 8): `POST .../aliases` acrescenta e
`DELETE .../aliases/{host}` remove. O alias exige o domínio principal e entra na mesma rota do Caddy (`match.host`
com todos os hosts). Repetir um alias, ou remover um que não existe, não muda nada. O host é único entre
principais e aliases de todos os apps (409). `DELETE .../domain` apaga a rota inteira, aliases incluídos.

**Cabeçalhos de resposta.** Cada domínio (principal ou alias) pode definir (`set`) ou remover (`delete`) cabeçalhos na
resposta da app. As regras ficam na tabela `domain_headers` (migração 14) e a rota do Caddy ganha um handler
`subroute` com um handler `headers` por host, antes do `reverse_proxy` (vale também com várias instâncias).
O motivo típico é `Access-Control-Allow-Origin: *` na mídia. Só passam:
`Access-Control-Allow-*`, `Cache-Control`, `Content-Security-Policy`, `Permissions-Policy`, `Referrer-Policy`,
`Strict-Transport-Security`, `X-Content-Type-Options` e `X-Frame-Options`; outro nome responde 400
`header_not_allowed`. O valor é ASCII imprimível de uma linha, de 1 a 1024 bytes (senão 400 `header_value_invalid`).
Cada mudança grava no banco, aplica no Caddy (PATCH antes de POST, como na escala) e desfaz o banco se o Caddy
recusa (503). Ao reiniciar o daemon a rota é recriada com as regras. Auditoria: `app.header_set` e
`app.header_unset`, com host, nome e valor (cabeçalho de resposta não é segredo).

Limites conhecidos: lista de nomes fixa no código; até 32 regras por app; uma regra por host e nome; sem regra por
caminho nem CORS dinâmico (a origem da requisição não é refletida); quando um alias ou o domínio sai, as regras
daquele host são apagadas junto; o painel mostra e edita as regras só no host local.

## Depois do reinício

`deploy` e `rollback` só respondem "saúde: ok" quando a unit reiniciada é outra instância: o daemon espera
o `ActiveEnterTimestamp` da unit mudar (até 30 s) antes de checar a saúde. Assim a checagem não acerta o
processo antigo, que ainda serve enquanto o systemd o encerra. Sem `health_url`, o daemon ainda espera a
porta da app aceitar conexão (até 30 s), porque a unit fica `active` antes de o app abri-la; `restart` faz
o mesmo e responde `systemd_unavailable` se a porta não abrir. `env set --restart` usa a mesma espera.

Antes de cada start ou restart o daemon roda `reset-failed` na unit. Se o systemd ainda assim recusar por
limite de inicialização (5 starts em 10 s), a resposta é `start_limit_hit` (HTTP 409, código 14 na CLI),
nunca o timeout genérico.

## Unit com watchdog

A unit é `Type=notify` com `NotifyAccess=main`, `WatchdogSec=30` e `TimeoutStartSec=60` (ver `docs/daemon.md`). Depois de
instalar a unit nova: `systemctl daemon-reload && systemctl restart hephaestus`.

## Subir com a máquina

A unit `hephaestus-<app>.service` tem `WantedBy=multi-user.target`, mas só entra no boot se estiver habilitada.
O daemon a mantém de acordo com o estado desejado: `start`, `restart` e deploy com sucesso fazem `enable`;
`stop`, o rollback do primeiro deploy e a remoção do app fazem `disable`.

Quando o daemon sobe, ele reconcilia: app com desejado `running` e unit parada ou falhada é iniciado, e a unit
é habilitada (cobre app criado antes desta regra). Cada início sai no log (`app com estado desejado running
estava parado; iniciado`) e na trilha como `app.start` do ator `system`. Falha de um app não derruba o
daemon.

App com banco gerenciado (`db provision`) ganha `After=postgresql.service` e `Wants=postgresql.service` na
unit: a `postgresql.service` do pacote Debian/Ubuntu é a guarda-chuva dos clusters, e cada
`postgresql@<versão>-<cluster>.service` declara `Before=` nela, então o nome do cluster não precisa ser fixado.
O `db provision` regrava a unit com essas linhas (sem reiniciar o app), inclusive num banco já existente.

## Remover um app

`DELETE /v1/apps/{nome}` com `{"confirm": "<nome>", "drop_database": false}` (`app.create`, só o admin). A ordem é:
parada da unit (esperando o fim), backup final e remoção do banco (só com `drop_database`), remoção da unit
(`daemon-reload`), rota do Caddy, diretório do app (releases, env, rollback), usuário `hph-<nome>`, grants
`app:<nome>` e, por último, a linha no banco de estado; por isso uma remoção interrompida volta a aparecer e
pode ser repetida. `drop_database` sem o banco gerenciado configurado responde conflito antes de tocar em
qualquer coisa. Fica na trilha como `app.remove`.

## Configuração

Tudo em `[deploy]` é opcional. Os valores abaixo são os padrões, com a faixa aceita; a subida do daemon
falha com mensagem se algo sai da faixa.

```toml
[deploy]
max_release_bytes = 134217728   # 1024 até 2 GiB
retain_releases = 5             # 2 até 100
health_timeout_secs = 5         # 1 até 60, por tentativa
health_attempts = 10            # 1 até 120
health_interval_secs = 1        # 1 até 30
migration_timeout_secs = 120    # 1 até 3600
caddy_admin_url = "http://127.0.0.1:2019"   # só loopback
caddy_server = "srv0"
caddy_timeout_secs = 5          # 1 até 60
drain_secs = 10                 # drenagem da release antiga no azul/verde; faixa validada na subida
switch_watch_secs = 5           # vigia da candidata depois da troca da rota

# Por app; o nome tem de ser um nome de app válido.
[deploy.apps.loja]
health_url = "http://127.0.0.1:8080/saude"  # só http em loopback
health_timeout_secs = 3
health_attempts = 20
strategy = "blue_green"         # ou "restart"; sem isso, blue_green com health_url
drain_secs = 10                 # sobrepõe [deploy] drain_secs neste app
migrate = ["./migrar", "up"]    # argv, sem shell; não pode ser vazio
migration_timeout_secs = 300
```

A migração roda com o diretório da release como diretório de trabalho, ambiente limpo, o arquivo `env` da
app e `PORT`. O argv não passa por shell. Um caminho relativo é resolvido dentro da release. A saída
(stdout e stderr, até cerca de 1 KiB do fim) volta em `migration_output`.

## Deploy puxado do GitHub Releases

Em vez de enviar o binário, o daemon pode buscá-lo numa release do GitHub. O caminho reaproveita todo o
fluxo do upload (ELF e arquitetura, migração, saúde, rollback automático, auditoria, eventos); só muda de
onde o binário vem. A versão instalada é a tag da release.

### O que o repositório do app publica

Em cada release, na mesma tag que vira a versão:

1. O binário, com o nome que o `asset_pattern` produz (`{tag}`, `{arch}` = `x86_64`/`aarch64`, `{target}` =
   `x86_64-unknown-linux-musl`/`aarch64-unknown-linux-musl`). Ex.: `loja-{tag}-{arch}`.
2. `SHA256SUMS` (nome configurável), no formato de `sha256sum`: `<hex>  <nome do asset>` por linha. Obrigatório.
3. Com chave minisign configurada: `<asset>.minisig`, assinando o binário. A assinatura passa a ser exigida.

```sh
sha256sum loja-v1.2.0-x86_64 loja-v1.2.0-aarch64 > SHA256SUMS
minisign -Sm loja-v1.2.0-x86_64 loja-v1.2.0-aarch64      # opcional, gera os .minisig
gh release create v1.2.0 loja-v1.2.0-* SHA256SUMS loja-v1.2.0-*.minisig
```

### Configuração

```toml
[deploy]
github_api_timeout_secs = 15        # 1 até 120, por chamada à API
github_download_timeout_secs = 300  # 10 até 3600, por download

[deploy.apps.loja.github]
repo = "acme/loja"
asset_pattern = "loja-{tag}-{arch}"
checksums_name = "SHA256SUMS"            # padrão
minisign_public_key = "RWQf6LRC..."      # opcional; com ela a assinatura é exigida
token_file = "/etc/hephaestus/loja.gh-token"            # opcional, repositório privado
webhook_secret_file = "/etc/hephaestus/loja.gh-webhook" # opcional; liga o webhook
webhook_workflow_run = false             # aceita também workflow_run concluído
```

`token_file` e `webhook_secret_file` são arquivos com modo `0600` (dono do daemon); o daemon recusa subir se
o arquivo tiver qualquer acesso de grupo ou outros. Os segredos nunca ficam no TOML e nunca aparecem em log, auditoria ou resposta.

### Chamadas e limites

- `hephaestus deploy loja --from-release v1.2.0` (ou `latest`), `hephaestus releases loja --remote`, a ferramenta
  MCP `deploy_from_release`/`list_remote_releases` e a aba Releases do painel usam a mesma rota.
- A saída é só HTTPS e só para `api.github.com`, `github.com`, `objects.githubusercontent.com` e
  `release-assets.githubusercontent.com`. O redirect (até 3) só segue para esses hosts.
- O binário respeita `max_release_bytes`; o `SHA256SUMS` e a assinatura têm tetos próprios (1 MiB e 4 KiB).
- Divergência recusa sem instalar nada e deixa registro na trilha: `checksum_mismatch` e `signature_invalid`
  (422, CLI sai com 15), `release_not_found` (404), `upstream_unavailable` (502, falha de rede ou da API).
- A release já instalada com a mesma tag responde 409.

### Webhook de CI

`POST /v1/hooks/github/{app}` dispara o mesmo deploy quando o repositório publica uma release. A
autenticação é a assinatura `X-Hub-Signature-256` (HMAC-SHA256 do corpo com o segredo da app, comparação em
tempo constante); sem assinatura válida a resposta é 401 e nada roda.

- Eventos: `release` com `action: published` (rascunho e pré-release são ignorados) e, se
  `webhook_workflow_run = true`, `workflow_run` concluído com sucesso numa branch/tag que seja uma versão.
  `ping` responde `pong`.
- `repository.full_name` tem de ser o `repo` configurado; outro repositório recebe 403.
- Idempotente por `X-GitHub-Delivery`, guardado no SQLite (7 dias, até 5000 linhas). Uma entrega repetida
  responde `duplicate`; uma que falhou pode ser reentregue.
- Responde 202 na hora; o deploy roda em segundo plano, com o ator `github:<repo>` na trilha.
- Corpo até 1 MiB e 60 pedidos por minuto por app, contando os de assinatura inválida.
- App inexistente e app sem webhook respondem 404 igual.

No repositório: Settings → Webhooks, URL `https://<host>/v1/hooks/github/<app>`, `application/json`, o mesmo
segredo do arquivo, evento "Releases".

### Expor só o webhook pelo Caddy

O painel e a API ficam em loopback. Para o GitHub alcançar só o webhook, o host público do Caddy encaminha
apenas esse prefixo:

```
hooks.exemplo.com {
    @hook path /v1/hooks/github/*
    reverse_proxy @hook 127.0.0.1:8787
    respond 404
}
```

A rota só existe no listener HTTP e só se alguma app configurou `webhook_secret_file`.

## Histórico do env

Cada mudança do `env` de um app (`env set`, `unset`, `import`, rollback do histórico e o banco provisionado
que injeta `DATABASE_URL`) vira uma versão numerada. Os valores de cada versão ficam cifrados no SQLite
(XChaCha20-Poly1305); a tela, a CLI e a API mostram só nomes.

```toml
[env_history]
key_file = "/var/lib/hephaestus/env-history.key"   # caminho absoluto; modo 0600
retention_versions = 50                             # 1 a 500, por app
```

Tudo é opcional. O daemon cria a chave na primeira subida, com modo 0600, e inicia o histórico de cada app com
uma versão `baseline` do `env` atual. Não há passo manual na VPS.

Limites, sem rodeio:

- **Perder a chave é perder os valores do histórico**, não o env atual: o arquivo `env` do app não depende
  dela. Se o arquivo some, o daemon cria uma chave nova na subida e as versões antigas ficam ilegíveis: o `env rollback` para elas falha (conflito, "a chave do histórico mudou"); nomes e diff continuam vindo. Arquivo com permissão aberta ou mal formado impede a subida.
  Faça backup do `key_file` junto com o `state.db`; um sem o outro não restaura valores.
- **Quem lê a chave e o `state.db` lê os valores antigos.** Os dois ficam sob o usuário do daemon, 0600.
- **Remover o app apaga o histórico** dele.
- **Só as últimas `retention_versions` ficam**; as mais antigas são podadas a cada gravação.
- **Mudança feita direto no arquivo `env`**, fora do Hephaestus, não cria versão; ela aparece como alteração
  na próxima versão que o Hephaestus gravar.

## Layout no disco

```
<apps>/<app>/
  current -> releases/<versão>      # release no ar
  previous -> releases/<versão>     # a anterior, destino do rollback sem alvo
  releases/<versão>/<app>           # o binário (0755)
  releases/<versão>/release.json    # { "size_bytes": ..., "published_by": ... }
  .incoming/<versão>.part           # upload em andamento (0700 no diretório)
  env                               # variáveis da app (0600)
  data/                             # dados persistentes (0750, dono hph-<app>), fora de releases/
```

`data/` não é tocado por deploy nem por rollback. A unit o libera para escrita (`ReadWritePaths`), exporta
`HEPHAESTUS_DATA_DIR` e `HOME` apontando para ele e, com `apps create --workdir-data`, usa-o como
`WorkingDirectory` (padrão: `current/`), criando `data/files` e `data/logs`. O `ExecStart` segue sendo o
binário da release. `apps remove` apaga o diretório do app, `data/` incluído. Só apps criados depois desta
versão têm a unit com essas linhas: a unit é escrita no `create`.

`release.json` guarda o tamanho e o ator que publicou, porque a tabela `releases` não tem essas colunas. A
listagem lê de lá; se o arquivo falta, usa o tamanho do binário no disco e deixa o autor vazio.

## Auditoria

Cada operação entra na trilha, com o resultado e a duração:

| Operação | Quando |
| --- | --- |
| `deploy.release` | Todo upload que passou da autorização, ok ou recusado (cabeçalho, teto, SHA, ELF, migração). Os parâmetros trazem app, versão, SHA-256, arquitetura, tamanho e o resultado da saúde. |
| `deploy.auto_rollback` | A release nova não ficou no ar e a anterior foi restaurada. Traz a versão restaurada e o motivo. |
| `deploy.rollback` | Rollback manual, com `from` e `to`. |
| `deploy.release` (puxada) | Mesma operação, com `source` `{ kind: github, repo, release }` nos parâmetros; o ator é quem chamou, ou `github:<repo>` no webhook. |
| `app.domain_set` | Domínio ligado. |
| `app.domain_clear` | Domínio removido. |

## Várias instâncias

`hephaestus apps scale <app> <n>` (API `POST /v1/apps/{app}/scale`, ferramenta MCP `scale_app`, formulário
na tela do app) muda quantas instâncias o app roda, de 1 ao teto `[instances] max_per_app`.

- **Instância 0 não muda.** É a unit `hephaestus-<app>.service` de sempre, na porta `apps.port`. As demais são
  `hephaestus-<app>@<i>.service`, do template `hephaestus-<app>@.service` (mesmos limites de recurso e
  hardening por instância), com `PORT` em `/srv/apps/<app>/instances/<i>.env`. App com 1 instância não troca de
  unit: a migração é transparente e o notebook da vps-b segue como está. O daemon grava o template na primeira
  escala (nenhum passo manual na VPS além de reiniciar o daemon na atualização).
- **Portas** vêm da faixa `[instances] port_start`..`port_end` (padrão 20000-20999), registradas na tabela
  `app_instances` e sem colisão com as portas dos apps.
- **Subir:** inicia as novas, espera a porta de cada uma e só então atualiza o Caddy. **Reduzir:**
  exige `--confirm <app>`, tira do Caddy primeiro e depois para as instâncias.
- **Teto de memória:** o daemon recusa (409) escalar se a soma de instâncias x `MemoryMax` de todos os apps
  passa de `[instances] memory_ceiling_mb` (padrão 640, para a VPS de 1 GB).
- **Caddy:** a rota do domínio vira um `reverse_proxy` para todas as instâncias, com `lb_policy`
  (`[deploy.apps.<app>] lb_policy`: `round_robin` padrão, `least_conn`, `random`, `ip_hash`, `first`), saúde ativa
  no caminho do `health_url` (quando há) e passiva (instância que falha repetidamente sai da rotação). A rota
  existente é trocada no lugar (`PATCH` no `@id`) e só criada se não existe: não há janela sem rota.
- **start/stop/restart/deploy/rollback** agem em todas as instâncias; restart e deploy vão em sequência, uma
  de cada vez, esperando a saúde de cada.

```toml
[instances]
max_per_app = 8
port_start = 20000
port_end = 20999
memory_ceiling_mb = 640
```

## Limites conhecidos

- **Timeout da requisição.** `request_timeout_secs` vale para toda rota e tem teto de 120 s. Upload,
  migração e checagem de saúde de um deploy podem passar disso. Nesse caso a requisição responde 408, mas a
  tarefa continua até o fim e audita o resultado. Para deploys longos, suba `request_timeout_secs` (padrão
  15 s) no arquivo de config. Um timeout próprio por rota fica para uma mudança no middleware.
- **Um deploy por vez por app.** O segundo pedido recebe 409; não há fila.
- **Release puxada ocupa a requisição.** O download entra no tempo da requisição: com alguma app com fonte github, o
  timeout efetivo da requisição (de todas as rotas) é no mínimo `github_download_timeout_secs` + 60 s. O webhook responde antes e não sofre com isso.
- **Só binários ELF.** O cabeçalho é conferido, mas o conteúdo não é inspecionado além disso.
- **Migração roda como o usuário do daemon**, não como o usuário da app. O binário enviado pode ser o próprio
  comando de migração, então quem tem `app.deploy` executa código com a conta do daemon. Declare `migrate`
  só em apps cujos deployers são confiáveis; baixar para o uid da app fica para uma mudança própria.
- **Sem `health_url`, a saúde é instantânea.** A unit `active` logo após o reinício conta como saudável; um
  binário que cai meio segundo depois não dispara o rollback automático. Declare `health_url` nas apps que
  importam.
- **Troca de domínio do mesmo app é atômica.** `set_route` troca a rota no lugar (`PATCH` no `@id`): a nova
  existe antes de a antiga sair, e se o Caddy recusa o banco volta ao valor anterior. Mover um domínio
  *entre* apps segue 409 (pediria permissão nos dois).
- **Azul/verde só com uma instância.** App com várias instâncias usa o deploy em sequência. Sem domínio, sem
  Caddy ou sem release em execução, o deploy é o reinício.
- **Rollback manual é por reinício.** Depois de um azul/verde bem-sucedido, `rollback` volta a release pelo
  caminho do reinício (janela curta), não pelo azul/verde.
- **Candidata que fica viva.** Se a unit oficial não volta, ou o Caddy recusa a volta da rota à porta oficial,
  depois da troca, a release nova segue servindo pela porta temporária e `reason` diz isso. A porta temporária
  não é gravada no banco; o próximo deploy limpa a unit `-next`.
- **Memória.** A janela do azul/verde soma dois `MemoryMax`; o `memory_ceiling_mb` é conferido antes.
- **Instâncias: histórico só do agregado.** A série de métricas e a disponibilidade são do app (soma de
  CPU e memória; app no ar se ao menos uma instância responde, com "k/n instâncias saudáveis" no detalhe). O
  estado por instância só existe ao vivo (`AppView.instances`); eventos levam "instância N" no detalhe. Logs ao
  vivo são só da instância 0. Restore de banco é recusado com mais de uma instância.
- **Upload parado segura a trava da app** até o timeout da requisição.

## Segunda VPS

Um painel ou CLI pode ler (e, com `role = "operador"`, operar) outra VPS. Nada disso liga sozinho: sem
`[[peers]]` no host local e sem token de par no outro, nada muda.

No **par** (a VPS consultada):

1. Gere o token e o hash: `openssl rand -hex 32 | tee token.txt | tr -d '\n' | sha256sum`.
2. Acrescente ao config do daemon:
   ```toml
   [[tokens]]
   name = "vps-b-painel"
   kind = "peer"
   role = "leitor"        # ou "operador"; par nunca é admin
   sha256 = "<hash>"
   ```
3. No Caddy, exponha só `/peer/*` e feche o resto:
   ```
   handle /peer/* { reverse_proxy 127.0.0.1:8787 }
   respond 404
   ```
   Sem strip do prefixo. Reinicie o daemon.

No **host local**:

1. Grave o token em um arquivo com modo 0600.
2. Declare o par:
   ```toml
   [[peers]]
   name = "vps-b"
   url = "https://vps-b.example.com"
   token_file = "/etc/hephaestus/peer-vps-b.token"
   timeout_secs = 5       # 1 a 60
   ca_file = "/etc/hephaestus/vps-b-ca.pem"   # opcional: confia só nesse PEM
   ```
3. Teste com `hephaestus peers status` (sai com 3 se algum par não responde).

Limites no par: `peer_rate_per_minute` (padrão 600) e `peer_max_body_bytes` (padrão 64 KiB). Veja
[decisoes.md](decisoes.md), seção 21.
