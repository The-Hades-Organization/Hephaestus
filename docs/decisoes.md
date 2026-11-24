# Decisões

Uma por item da fundação. Cada uma diz o que foi escolhido e por quê.

## 1. Workspace com quatro crates
`api`, `core`, `daemon` e `cli`, edition 2024, MSRV 1.93 no `rust-toolchain.toml`. As cinco unidades
seguintes mexem em crates diferentes e quase não colidem. `core` depende de `api` porque os tipos de visão
(app, auditoria, grants) são o contrato e não faz sentido duplicá-los.

## 2. Modelo de app e layout no disco
Nome de app validado por regex fechada, versão tipada, caminhos montados só a partir desses valores e
conferidos dentro da raiz canônica. Isso fecha path traversal na origem em vez de filtrar na borda. O
arquivo `env` nasce 0600.

## 3. Estado em SQLite
`rusqlite` com SQLite embutido, modo WAL, chaves estrangeiras ligadas e migrações versionadas dentro do
binário. Um único arquivo, sem serviço extra, adequado a uma VPS pequena. Tempo guardado como INTEGER em ms
UTC, com relógio injetável (`Clock`) para testar sem depender da hora real.

## 4. Auditoria
O mecanismo é o do Themis (nível `forensic`, `audit::verify_chain`, `Auditor::resume_chain`), com um
`AuditSink` sobre o SQLite do Hephaestus. Assim há uma trilha só, para mudanças de grant, negações e
operações.

O `AuditAction` do Themis não tem ações de operação do Hephaestus (start, stop, criar app). Em vez de
escrever outra cadeia, cada operação vira um registro `decision` com meta `{interface, op, request_id,
params, result, duration_ms}`, e `Operation` em `core::audit` nomeia a operação. A API e o verify expõem
esse campo como `operation`. Se o Themis ganhar uma ação própria para operações, a troca é local ao sink.
Segredos são redigidos dos parâmetros antes de gravar. O `Db` nunca fica travado ao chamar o `Auditor`,
porque o sink usa o mesmo lock.

## 5. Driver systemd atrás de um trait
O `core` define o trait e gera a unit (usuário próprio, `MemoryMax`, `CPUQuota`, `ProtectSystem=strict`,
`NoNewPrivileges`, `PrivateTmp`, `EnvironmentFile`); os testes usam um driver falso. O `daemon`
implementa o trait por D-Bus (`zbus`), com uma conexão por operação e timeout por chamada, e lê memória e
CPU da cgroup da unit. Uma conexão por operação evita estado preso se o systemd reiniciar.

## 6. API em socket unix e HTTP em loopback
Socket 0600, uid pelo `SO_PEERCRED`, só uids em `socket_allowed_uids`. HTTP só em `127.0.0.1`, com Bearer
cujo SHA-256 está na config; token nunca vira ator `cli:`. Sem tokens configurados, só `/v1/health`
responde. Erros usam código estável de enum em `api`. Teto de corpo e timeout valem em todas as rotas. O
timeout da requisição não cancela um `spawn_blocking` que já começou: a operação termina e é auditada,
mesmo que o cliente já tenha recebido o erro de tempo.

Runtime `tokio` de uma thread e no máximo quatro threads de bloqueio, para manter o RSS em repouso baixo.

## 7. Config tipada
TOML lido uma vez na subida, `deny_unknown_fields`, validação completa antes de abrir qualquer recurso e
mensagem que diz o campo e o que fazer. Campo desconhecido é erro, para um erro de digitação não virar
padrão silencioso.

## 8. Unit do próprio daemon
Roda como root, porque cria usuários e instala units. O hardening é o que cabe nisso: `ProtectSystem=strict`
com `ReadWritePaths` para o que o daemon grava (`/etc`, porque o `useradd` cria arquivos de lock e
substitui `passwd` e `shadow` por renomeação, além de `/srv/apps`, estado e runtime), `NoNewPrivileges`, `PrivateTmp`, `MemoryMax=64M` e restrição de famílias de
endereço. `ProtectControlGroups` fica desligado porque o daemon lê a cgroup das units.

## 9. CI
`ci.yml` roda em PR e em push na `main` (sem o push, o `rust-cache` nunca tem cache da `main` e toda PR
compila do zero), com `concurrency` cancelando a rodada anterior da mesma ref. Um job: `fmt --check`,
`clippy -D warnings` e `test`, os dois com `--locked`.

`release.yml` roda em tag `v*` e em `workflow_dispatch`, que gera os binários de qualquer branch sob
demanda. Cada alvo musl compila no runner da sua arquitetura (`ubuntu-latest` e `ubuntu-24.04-arm`) com
`musl-tools`, sem cross-compile, e publica o artefato `hephaestus-<alvo>` com `SHA256SUMS`. Na tag, um
job confere tag = versão do workspace e cria a GitHub release com os binários.

## 10. Docs
`arquitetura.md` descreve o que existe; este arquivo registra por que.

## 11. Autorização com o Themis
Sem motor próprio: o modelo de permissões é o do Themis. Rotas decidem pelo `Engine` antes de
carregar o recurso; recurso fora do alcance responde como inexistente, com corpo idêntico ao de app que
não existe, para não revelar nomes. Decisão que não pode ser avaliada nega.

- **Sujeitos** são os atores da auditoria; papéis `admin`, `operador` e `leitor`. O `cli:root` vira `admin`
  uma única vez, marcado no meta `bootstrapped`.
- **Permissões por rota:** `POST /v1/apps` exige `app.create` em `system:hephaestus`; `/v1/audit` exige
  `audit.read`; `/v1/audit/verify`, `audit.verify` (só admin; o leitor lê a trilha mas não a verifica);
  `GET /v1/grants`, `system.grants.read`; `POST /v1/grants`, `system.grants.manage`. `/v1/whoami` só pede
  autenticação e `/v1/health` nada.
- **Grants e papéis** moram no SQLite e só mudam pela `Governance` do Themis, que impede ficar sem `admin`.
- **Atribuição e revogação de papel** passam por `Mutation::AssignRole` e `RevokeRole` na mesma
  `Governance`, com `CatalogConformance`, `RequirePermission`, `NoLockout` (o último `admin` não perde o
  papel, nem por si mesmo) e a auditoria `role_assign`/`role_revoke`, recusas incluídas.
- **Autogestão:** o `NoSelfManagement` do Themis também recusa mudar grant que valha para o ator, e como
  `admin` herda `operador` e `leitor`, um admin não conseguiria mexer nos grants desses papéis. O
  Hephaestus usa um invariante próprio, `NoSelfRoleChange`, que recusa só a mudança dos próprios papéis e
  casa `Mutation` de forma exaustiva: uma variante nova no Themis quebra a compilação em vez de passar
  sem checagem.
- **Dependência do Themis fixada por commit** (`rev = "ddc2364"`), porque a governança de papéis está na
  `main` do Themis e ainda não tem tag. Volta para tag na próxima versão publicada.

## 12. Env e logs de apps
- **Logs por `journalctl` em subprocesso**, não por biblioteca: evita libsystemd e código C, que quebraria o
  build musl para aarch64. Leitura com `-o json`, teto de linhas por requisição.
- **Follow por SSE com teto de 2 seguidores** por daemon, para um cliente esquecido não esgotar processos e
  memória. O subprocesso morre quando o cliente desconecta.
- **Env:** `GET` devolve só nomes; `PUT` grava valores. O arquivo é reescrito de forma atômica (temporário
  0600 e `rename`) sob um `WRITE_LOCK`, e as variáveis que o Hephaestus não gerencia, como `DATABASE_URL`,
  são preservadas. A auditoria `app.env.set` guarda só os nomes.
- **Filtros de audit rodam no cliente** sobre as páginas do servidor, para a API não crescer um motor de
  consulta. Há um teto de 500 páginas e, ao estourá-lo, o comando falha em vez de truncar em silêncio.
- **Exit codes** em `docs/cli.md`; a CLI mapeia o código estável do corpo, e o status HTTP só serve de reserva.
## 12. Servidor MCP
Ferramentas para agentes sem caminho próprio até o `Manager`: cada ferramenta vira uma chamada às rotas
`/v1`, então autorização, 404 para app oculta e auditoria são as das outras interfaces.

- **Ator:** no stdio (`hephaestus mcp`) o gateway fala pelo socket unix e o ator é o do socket (`cli:`).
  No HTTP (`/mcp`) o ator é `mcp:<nome-do-token>`; token de painel recebe 403 em `/mcp`.
- **Confirmação:** `stop_app` e `restart_app` exigem `confirm` igual ao nome da app. Sem ele, o MCP chama
  `POST /v1/mcp/refusals`, que grava a recusa com a operação tentada e `result` `invalid_request`
  (não existe `Operation` própria para recusa) e devolve ao agente um erro de ferramenta.
- **Stateless:** o transporte HTTP não guarda sessão (`NeverSessionManager`, resposta em JSON). Cada
  requisição é independente e autenticada pelo Bearer.
- **Filtros de `list_audit`** (`actor`, `operation`, `outcome`) valem sobre a página devolvida; a API só
  tem `limit` e `before_id`.
- **Fora desta entrega:** `env`, `logs`, `releases`, `rollback`, `deploy` e `restore` não viraram
  ferramentas porque os comandos correspondentes da CLI ainda não existem.

## 13. Ajustes do ensaio na VPS
Medidos numa VPS x86_64 de 1 GB com journal grande e disco lento.

- **Logs.** `journalctl --lines=3` levava 12 a 20 s (11,8 s mesmo com `--since=-1h`) e estourava o teto de
  10 s. A leitura sem `follow` agora usa `--reverse --lines=N`: o journalctl lê do fim e para ao juntar as
  linhas, em vez de varrer o journal desde o começo; `read_logs` desfaz a inversão e a página sai em ordem
  cronológica. O teto de tempo passou a `[logs] read_timeout_secs` (padrão 30, faixa 1 a 120). O teto da
  requisição HTTP sobe junto (`max(request_timeout_secs, read_timeout_secs + 5)`), senão ele cortaria a
  leitura antes. Os argumentos têm teste de unidade (`journalctl_args`); o ganho em tempo foi pensado a
  partir da medição acima e precisa ser conferido na VPS.
- **Follow** é um único `journalctl --follow --lines=N` por seguidor: lê o fim uma vez e depois só recebe
  o que chega, sem reler o journal. Não precisa de `--cursor`.
- **Memória em uso** aparece em KB abaixo de 1 MB, em MB com uma casa (vírgula) abaixo de 10 MB e em MB
  inteiro daí em diante, sempre truncado. A API segue em bytes.
- **Corrida após deploy e rollback.** `RestartUnit` responde quando o job entra na fila; até o processo
  antigo morrer, a unit continua `active` e a porta responde com a release velha, então a saúde "ok"
  podia vir do processo que estava saindo. Antes de reiniciar, o daemon guarda o `ActiveEnterTimestamp`;
  depois, só segue para a checagem de saúde quando a unit está `active` com um timestamp maior (a
  instância nova), com teto de 30 s. Supervisor que não informa o timestamp mantém o comportamento
  anterior. Vale também para o rollback manual e para o automático.

## 14. Segunda rodada do ensaio na VPS
Com a rodada anterior, `hephaestus logs ola --lines 3` ainda respondia "o daemon não respondeu a tempo"
aos 10 s, e `restart` e `deploy` ainda deixavam a porta do app recusando conexão por um instante.

- **Teto do cliente para logs.** A CLI e o gateway MCP cortavam a leitura em 10 s e 20 s, antes do
  `[logs] read_timeout_secs` do daemon (até 120 s, mais 5 s de margem na requisição). Leituras de logs sem
  `follow` agora esperam 130 s (`get_logs` na CLI; `ApiRequest::timeout` no MCP). Valor fixo, e não lido
  do daemon: é o teto da faixa aceita, então o erro que aparece é o do daemon. As demais chamadas mantêm
  os prazos de antes.
- **Filtro do journalctl.** Passa a ser `_SYSTEMD_UNIT=<unit>`, match de campo que o journald resolve pelo
  índice, no lugar de `--unit=`. `--unit` também casa mensagens do PID 1 sobre a unit (start, stop,
  falha), o que obriga o journalctl a olhar mais campos e devolve linhas que não são do app. O efeito em
  tempo precisa ser conferido na VPS.
- **Sem janela `--since` padrão.** Não aplicamos 24 h quando só `lines` é pedido: um app quieto há mais de
  um dia devolveria vazio, o que é pior que lento. Se a medição na VPS mostrar que o match de campo não
  basta, a janela entra como valor configurável em `[logs]`.
- **Porta do app depois de `restart` e de deploy.** A unit fica `active` antes de o app abrir a porta.
  Depois de esperar a instância nova (`ActiveEnterTimestamp`), `restart` e a saúde do deploy e do rollback
  sem `health_url` esperam a porta aceitar conexão TCP em 127.0.0.1, com teto de 30 s
  (`Manager::with_port_wait`). No `restart`, estourar o teto responde `systemd_unavailable`; no deploy,
  vira falha de saúde e dispara o rollback; no rollback automático, só registra aviso. Com `health_url` a
  saúde continua sendo a sonda HTTP, que já só roda depois da instância nova. O `Manager` sem
  `with_port_wait` não espera (útil em teste); o daemon sempre liga.
- **Operação.** Limite o tamanho do journal com `SystemMaxUse=` em `/etc/systemd/journald.conf` (por
  exemplo `SystemMaxUse=200M`) e `systemctl restart systemd-journald`; depois `journalctl --vacuum-size=200M`
  para enxugar o que já existe. Journal menor deixa toda leitura mais rápida.

## 15. Teste ponta a ponta no GitHub
- **Runner com systemd e root** (`ubuntu-24.04`): o e2e instala o binário, a unit do pacote, Postgres 16 e
  Caddy de verdade, no lugar do ensaio manual na VPS. Detalhes em `docs/e2e.md`.
- **Binário gnu nativo** em vez de musl: compila sem `musl-tools` e o ganho de linkagem estática não
  importa num runner descartável.
- **Releases de teste são três binários** do mesmo fonte, com versão e espera compiladas (`E2E_VERSAO`,
  `E2E_ESPERA_SEGUNDOS`): o corpo HTTP prova qual release está no ar, e a variante lenta prova que
  deploy e restart só voltam com a porta aberta.
- **Sem retry no curl** dos passos de restart e deploy: a asserção é "200 na primeira tentativa".

## 16. Remoção de app e limite de inicialização
- **Remoção em quatro camadas** (API, core, CLI, MCP; o painel fica de fora). `DELETE /v1/apps/{nome}` exige
  `confirm` igual ao nome, como o restore do banco, e passa pelo Themis e pela auditoria
  (`app.remove`). A CLI recusa sem `--confirm` antes de falar com o daemon.
- **Permissão `app.create`, não `app.manage`.** O operador tem `app.manage` (start/stop/restart) e não deve
  apagar apps; criar e remover são o mesmo ciclo de vida e ficam com o admin, sem permissão nova que
  exigiria regrava dos grants semeados em instalações existentes.
- **Banco não sai por padrão.** Apagar dados é outra decisão que apagar o serviço: só `drop_database` remove
  banco e papel, e antes disso o daemon faz um backup final (a cópia externa falhando só avisa). Sem o
  serviço de banco, o pedido com `drop_database` falha antes de tirar qualquer coisa do ar.
- **Linha do app por último.** A ordem de remoção deixa o registro no SQLite para o fim: se algo parar no
  meio, o app continua listado e a mesma chamada termina o serviço. Cada passo tolera "já removido".
- **Grants `app:<nome>` saem com o app.** A tabela de grants não tem chave para a tabela de apps, então
  sem isso quem recriasse um app com o mesmo nome herdaria permissões antigas. A remoção apaga esses grants
  um a um pela Governance (ator system, registrado na trilha), de forma idempotente e antes da linha do app.
  Papéis de pessoas e grants globais não são tocados. Decisão do dono, sob a permissão `app.create`.
- **Com `drop_database`, a app para antes do banco cair.** A ordem é parar a unit (esperando o fim), backup
  final e drop do banco, e só então remover a unit. Unit que já saiu do systemd conta como parada, o que
  deixa a remoção repetível.
- **`reset-failed` antes de start/restart do Hephaestus.** Uma rajada de restarts deixa a unit em
  `start-limit-hit`; sem limpar, o restart seguinte falhava e a mensagem dizia "daemon não respondeu". Agora
  o daemon limpa o contador antes, e, se o systemd recusar mesmo assim, devolve `start_limit_hit` (409,
  código 14 na CLI), distinto do timeout.
- **`StartLimitIntervalSec=10` e `StartLimitBurst=5` explícitos nas units geradas.** São os padrões do
  systemd; escrevê-los tira a dependência do `DefaultStartLimit*` do host, que varia entre distribuições.
  Não afrouxamos o limite: ele protege o host de um app em loop de crash. Units já instaladas só ganham as
  linhas quando são regeradas (próximo deploy ou mudança de configuração); até lá valem os padrões do host.
- **`env set --restart` usa a mesma espera de `restart` e de deploy** (instância nova mais porta aberta,
  mesmo teto), em vez de voltar assim que o systemd aceita o job.

## 15. Migração de um app em Docker Compose
Lacunas do produto que impediam trazer o app da VPS vps-b; o roteiro está em `docs/migracao.md`.

- **glibc dinâmico.** O deploy confere só o cabeçalho ELF (classe, endianness, tipo, máquina), então um binário
  dinâmico com glibc passa. A unit não restringe o carregador nem `/usr`: `ProtectSystem=strict` deixa o
  sistema legível. Binário de Debian 12 (glibc 2.36, símbolos até `GLIBC_2.34`) roda no Ubuntu 24.04 (2.39),
  porque a glibc é compatível para cima. O `30-app.sh` compara o maior `GLIBC_x.y` do binário com o do host e
  recusa se o host for mais velho.
- **Aliases.** Tabela `app_aliases` (migração 5, `domain` único) em vez de lista no campo `domain`, para o banco
  garantir a unicidade. A unicidade contra os domínios principais é conferida no código, com um trigger que
  barra alias igual a um principal. A rota do Caddy continua uma por app, com todos os hosts em `match.host`;
  `CaddyAdmin::set_route` passou a receber a lista (o primeiro é o principal). Alias exige o principal (sem
  ele não há rota); `domain unset` remove os dois; teto de 8. Operações auditadas: `app.alias_add` e `app.alias_remove`.
- **Cabeçalhos de resposta por domínio.** Tabela `domain_headers` (migração 14, chave `(app, host, name)`) em vez
  de JSON no app: o banco garante a unicidade e a poda ao sair o host (`replace_hosts`). A lista de nomes é fechada
  no código (`headers.rs`), porque cabeçalho de segurança errado numa rota pública vale mais que flexibilidade;
  ampliar a lista é mudança de código revisada. A rota continua uma por app: `route_json` põe um `subroute` de
  `headers` por host antes do `reverse_proxy`, então o balanceamento da escala não muda. Erros novos
  `header_not_allowed` e `header_value_invalid` (400). Operações auditadas: `app.header_set` e `app.header_unset`.
- **Dados persistentes.** `<app>/data`, 0750, dono `hph-<app>` (`UserProvisioner::own_dir`, com padrão que não
  faz nada para os dublês), fora de `releases/`. A unit ganha `ReadWritePaths`, `HEPHAESTUS_DATA_DIR` e `HOME`
  (o `HOME` do usuário de sistema não existe e `ProtectHome` o esconderia; Go, por exemplo, precisa de um para o
  cache). Valores do `EnvironmentFile` prevalecem sobre `Environment=`, então o app pode trocá-los.
- **Diretório de trabalho por app.** O app migrado abre `./files` e `./logs` relativos ao cwd e não tem variável
  de caminho. Em vez de symlinks dentro de cada release, `workdir_data` (coluna da migração 6, `--workdir-data`)
  troca o `WorkingDirectory` de `current/` para `data/` e cria `data/files` e `data/logs`; o `ExecStart` fica
  absoluto na release. O padrão não muda.
- **PATH e runtimes.** Sem recurso novo no produto: `PATH` e as variáveis de caminho dos runtimes entram pelo
  env do app (`env import`/`env set`). Os runtimes ficam em `/opt/hephaestus-runtimes`, legível sob
  `ProtectSystem=strict`; o `/root/.wasmtime` do container não serviria, porque `ProtectHome=true` esconde `/root`.
- **`env import`.** Lê o arquivo na CLI e usa o `PUT /env` existente, em lotes de 100 (o daemon aceita 128 por
  pedido). Sem endpoint novo, sem contrato novo. A edição pelo painel segue para `env-painel`.

## 18. Observabilidade do daemon

- **Permissão própria.** `system.read` (admin, operador, leitor); revisão 2 do seed, que sobe sozinha em instalações existentes.
- **Série própria.** `daemon_samples`, uma por minuto, retenção de 7 dias, separada de `metric_samples`.
- **Watchdog sem crate.** `sd_notify` escrito à mão no socket datagrama: são três mensagens e evita uma dependência.
- **Pico.** A causa era o argon2 do painel (hash fictício na subida e logins simultâneos); agora um hash por vez e sem fictício. Detalhes em `docs/daemon.md`.

## 17. Saúde contínua dos apps

- **Subsistema próprio.** A checagem de disponibilidade não mexe no amostrador de métricas (`metric_samples`,
  health por minuto da aba Métricas). Ela tem tabelas `health_*` (migração 7, reversível, `down` perde o
  histórico) e um laço próprio no daemon.
- **Agregado horário.** Cada checagem atualiza um agregado por hora (`health_hourly`) e as checagens brutas
  ficam 48 h; agregados e transições ficam 30 d. A disponibilidade é `ok / checagens` dos agregados, então a
  resolução é de 1 h e a janela é alinhada à hora. O custo em disco não cresce com o tempo.
- **Limiar de falhas.** O app só vira `unhealthy` depois de `failure_threshold` falhas seguidas (padrão 2); um
  sucesso volta a `healthy` na hora. Uma falha isolada não gera incidente.
- **App parado não é queda.** Estado desejado parado vira `stopped`: não é checado e não entra na porcentagem.
- **Só leitura, sem permissão nova.** As rotas reusam `app.read`; não mutam estado, então não geram auditoria.
- **Sonda.** HTTP GET no `health_url` do deploy (2xx = ok); sem `health_url`, conexão TCP na porta do app.

## 18. Linha do tempo de eventos

- **Tabela própria.** `app_events` (migração 9, reversível; `down` perde o histórico) e `event_cursors`, com a
  última leitura de cada app, para o amostrador comparar estado, `NRestarts` e `oom_kill` entre amostras.
- **Dois pontos de nascimento.** Eventos de ações nascem onde a ação é auditada e guardam o `audit_id`; os
  observados nascem no amostrador. Idempotente por (app, tipo, instante/ref).
- **Retenção explícita.** 30 dias, configurável em `[events] retention_days` (1 a 365); poda a cada amostra.
- **Só leitura, sem permissão nova.** As rotas reusam `app.read`; o feed e o resumo só trazem apps legíveis.
- **Forma, não só cor.** No painel cada tipo tem forma, glifo e rótulo; o detalhe livre só aparece em listas
  HTML escapadas, nunca no SVG.
- **Contrato aditivo.** O enum de tipos só cresce (`non_exhaustive`).
- **Pico de memória.** `hephaestus status` mostrava um pico menor que o uso atual; o pico agora nunca fica
  abaixo da leitura atual (`docs/daemon.md`).

## 19. Deploy puxado do GitHub Releases

- **TLS de saída: rustls.** O projeto não tinha cliente de saída. `ureq` com `rustls` (sem OpenSSL) compila
  estático em musl e é síncrono, como o resto do núcleo. Redirect é seguido à mão, até 3 vezes e só para a lista
  de hosts permitida; o cliente nunca segue sozinho.
- **Assinatura: `minisign-verify`.** Crate pequena, só verifica (sem gerar chave), formato que o `minisign`
  e o `rsign2` produzem. A chave é opcional por app; com ela, assinatura ausente ou errada recusa o deploy.
- **Webhook: `hmac` + `subtle`.** HMAC-SHA256 sobre o corpo cru e comparação em tempo constante. O segredo é
  por app, em arquivo 0600.
- **O webhook decide o acesso com um Override, não com um grant do Themis.** O segredo assinado é a
  credencial e o repo configurado é o escopo; o `Manager` monta a decisão `Allow` com o override
  `hephaestus-github-webhook` para `app.deploy` daquela app e a trilha registra o ator `github:<repo>`.
  Criar um papel por repositório só para isso espalharia estado sem ganho.
- **Sem permissão nova.** Puxar e listar releases remotas reusam `app.deploy` (o `leitor` não faz nenhuma).
- **Idempotência no SQLite.** `webhook_deliveries` (migração 10, reversível) guarda o id de entrega por
  7 dias e até 5000 linhas; entrega que falhou pode ser reenviada.
- **Timeouts.** `github_api_timeout_secs` vale por chamada à API; `github_download_timeout_secs` por
  download. Com fonte github configurada, o timeout efetivo da requisição sobe para no mínimo o download mais
  60 s (só nas rotas de deploy, que têm `deploy_request_timeout_secs`; o configurado só vale se for maior).

## 20. Histórico do env

- **Uma versão por mudança.** `set`, `unset`, `import`, `rollback` e `provision` (o banco que injeta
  `DATABASE_URL`) gravam uma linha em `env_versions` (migração 11, reversível; `down` perde o histórico, não o
  `env` em uso). Cada linha tem instante UTC, ator, interface, origem e o diff só de nomes. Na subida, todo app
  sem histórico ganha uma versão `baseline` a partir do `env` atual; repetir não faz nada.
- **"Alterada" sem mostrar valor.** Cada versão guarda, por nome, uma impressão HMAC-SHA256 do valor; o diff
  compara impressões. Valor igual com nome igual não vira alteração.
- **Cifra: `chacha20poly1305` (XChaCha20-Poly1305).** Crate do RustCrypto, pequena e sem `std`, com revisão
  externa publicada. O nonce de 192 bits é sorteado por versão sem risco prático de colisão; AES-GCM, com 96
  bits, pediria contador. Rejeitamos AES-GCM por esse motivo e porque não queremos depender de instrução de CPU.
  A mesma chave-mestre gera, por HMAC com rótulos distintos, a subchave da cifra e a das impressões.
- **Chave em arquivo 0600**, em `[env_history] key_file` (padrão `/var/lib/hephaestus/env-history.key`), criada
  na primeira subida. Arquivo com modo errado ou conteúdo estranho faz o daemon recusar subir. A chave não sai
  pela API, pelo log nem pela auditoria.
- **Retenção explícita:** `[env_history] retention_versions` (1 a 500, padrão 50 por app). A poda roda na
  gravação; remover o app apaga o histórico (chave estrangeira em cascata).
- **Voltar não reescreve.** O rollback lê os valores da versão alvo e grava uma versão nova de origem
  `rollback` (com `restored_from`). Usa `app.env`, é auditado (`app.env.rollback`), emite `env_changed` e,
  com `--restart`, reinicia. Sem permissão nova.
- **Falha ao gravar o arquivo desfaz a versão** (`discard`): o histórico não registra o que não houve.
- **Contrato aditivo:** três rotas novas (`/env/history`, `/env/diff`, `/env/rollback`), três ferramentas MCP
  e a seção Versões da aba Ambiente.

## 21. Várias VPS

- **Transporte: HTTPS pelo Caddy, rota `/peer/*`.** O Caddy da VPS par repassa `/peer/*` para
  `127.0.0.1:<http_port>` sem remover o prefixo. O daemon serve `/peer/v1/*` com a mesma API das rotas
  autenticadas de `/v1`. SSH ficou de fora: pede processo e chave extras, não tem limite de taxa nem token
  nomeado por par e acrescenta peças numa VPS de 1 GB.
- **Token próprio, nunca admin.** A rota só aceita `[[tokens]]` com `kind = "peer"`, guardado como `sha256`,
  com `role` `leitor` (padrão) ou `operador`. Token de painel ou de MCP não abre `/peer/*` e token de par não
  abre `/v1`. Sem nenhum token de par a rota não existe.
- **Ator `peer:<token>/<usuário>`.** O usuário vem do cabeçalho `x-hephaestus-origin-user` e só complementa o
  ator na auditoria; não concede nada.
- **Limites no par:** `peer_rate_per_minute` (padrão 600, de 1 a 100000) é o balde de quem autenticou, e
  `peer_max_body_bytes` (padrão 64 KiB, de 1 KiB a 1 MiB) o teto do corpo. Token ausente ou inválido tem balde
  próprio, por IP de origem: 20 respostas 401 por minuto e o IP passa a levar 429 (até com token certo) até a
  janela virar. O IP é o do socket; vindo do loopback (o Caddy), vale o último valor de `X-Forwarded-For`. Todo
  excesso devolve 429 com `Retry-After`. O guarda lembra até 4096 IPs; cheio, o IP novo divide um balde de
  transbordo.
- **Cliente conservador.** Sem redirect, `timeout_secs` de 1 a 60 (padrão 5), resposta de no máximo 8 MiB e
  arquivo de token com modo 0600 e dono o usuário do processo ou o root (uid pela syscall; falha fechada). O pin é o `ca_file`: o cliente confia só nesse PEM. `http` só vale em
  loopback.
- **Sem cache e sem replicação.** Cada tela consulta o par na hora. `/hosts` consulta os pares com
  `Semaphore(4)`, e um par fora do ar aparece como indisponível sem derrubar a página.
- **Contrato aditivo.** Crate `peer`, `Actor::Peer` no core, `RateLimited` na API, seletor de host no painel,
  `--host` e `peers list|status` na CLI, argumento `host` nas leituras do MCP stdio.

## 22. Instâncias

- **Instância 0 intacta, template só para as extras.** App com uma instância não muda de unit; a migração
  para o template é por instância extra, sem derrubar o que roda.
- **Ordem segura.** Subir: inicia, espera a porta, Caddy. Reduzir: Caddy, depois para. Rota trocada com `PATCH`
  antes de `POST`.
- **Teto de memória total** (`memory_ceiling_mb`) recusa escalar além do que cabe na VPS.
- **Série de métricas agregada.** Guardar histórico por instância multiplicaria o SQLite; o detalhe é ao vivo.
- **Contrato aditivo.** `instances` em `AppView`, rota `scale`, permissão `app.scale`, ferramenta `scale_app`.

## 23. Deploy sem downtime

- **Azul/verde só com uma instância.** Com várias, o deploy em sequência (#27) já mantém instâncias no ar.
- **Volta à porta oficial (substituída pela §25).** A release nova sobe numa porta temporária e leva a rota; depois a unit oficial
  reinicia nela, a rota volta para `apps.port` e a candidata para. Alternativa descartada: deixar o app na porta
  temporária, o que muda a porta de quem depende dela (firewall, `health_url`, outros serviços). Custo da
  escolha: duas drenagens e um reinício a mais, tudo com o usuário atendido pela release que está de pé.
- **Troca atômica com `PATCH` no `@id`.** Nunca remover e criar: não há instante sem rota. O mesmo vale para
  `domain set`: a rota nova existe antes de a antiga sair e o banco volta ao valor anterior se o Caddy recusa.
- **Memória conferida antes.** A janela soma dois `MemoryMax`; se `memory_ceiling_mb` não comporta, o deploy cai
  no reinício e o resultado diz por quê (`notice`).
- **Estratégia por app, sem permissão nova.** `deploy.strategy` ganha a escolha por API, CLI, MCP e painel
  (tabela `app_deploy_options`, migração 15), com `app.read` para ler e `app.deploy` para mudar; o padrão é
  `blue_green` com `health_url`, senão `restart`.
- **Contrato aditivo.** `strategy` e `notice` no resultado do deploy, três tipos de evento
  (`deploy_staged`, `deploy_switched`, `deploy_drained`), rota `deploy-strategy`.

## 24. Config declarativa

- **Um arquivo por app, campo ausente é não gerenciado.** `hephaestus.toml` não tenta ser o dono do host
  inteiro: o `apply` só toca no que o arquivo diz. Alternativa descartada: arquivo com vários apps, que
  mistura permissões e faz um erro parar a frota.
- **Sem caminho paralelo.** `plan` e `apply` reusam as operações do núcleo (criar, escalar, domínio, aliases,
  cabeçalhos, estratégia). A permissão é a da operação, passo a passo, e não existe `app.apply`: um papel que
  não pode escalar também não escala por arquivo.
- **Parar no primeiro erro, sem rollback.** O que foi aplicado fica e rodar de novo converge; desfazer no meio
  deixaria o app num estado que ninguém pediu.
- **Confirmação para o que tira algo do ar.** Instância, domínio, alias e cabeçalho removidos exigem
  `--yes`/`confirm`. O banco nunca é removido por arquivo.
- **Campo sem operação é visível, não escondido.** O `plan` lista com `applicable: false` e a razão; o
  `apply` pula e diz. Limites por app, `health_url`, `drain_secs` e a fonte GitHub ficam para uma unidade
  própria, com operações auditadas.
- **Contrato da CLI.** `plan` sai **17** quando há diferença (era 2, que colide com "uso inválido" do clap; 3, que
  o orquestrador sugeriu, já é "daemon inalcançável" e o código nunca muda de significado). No `plan` não há mensagem
  de erro. Erro de arquivo local sai 1; `apply` incompleto, 16; `apply` que pulou campo não aplicável, **18**.
  Decidido com o dono. A tabela completa está em `docs/cli.md`.
- **Auditoria do `apply` que falha.** O relatório volta com `audit_failed: true` e os passos aplicados, em vez de
  um erro que os esconde; cada passo já foi auditado pela própria operação. `declarative.apply` cita em
  `permissions` as permissões dos passos.
- **Segredo nunca no arquivo.** Env só por nome, no `plan` e no `export`; a trilha guarda contagens e nomes de
  campo.

## 25. Zero downtime completo (slots)

- **Slots alternados `a`/`b`, sem segundo reinício.** A release nova sobe no slot parado, a rota passa a apontar para
  ele e ele vira o ativo (`apps.port` acompanha). Alternativa descartada (§23): voltar a release nova para a porta
  oficial com um reinício extra, que derrubava streams de novo e somava duas drenagens. Custo da escolha: a porta do app
  muda a cada troca; quem depende dela deve usar o domínio (a rota) ou ler `apps.port`.
- **Tabela `app_slots`** (migração 16): slot ativo e `standby_port`. O slot `a` é a unit do app; o `b` é `-b`.
- **`current` só muda na confirmação**, depois da troca de rota e do vigia. Falha antes: rota, `current`, slot e unit
  antiga intactos (nit do review da #29).
- **Mesmo fluxo em deploy, rollback, restart e env.** Só a release alvo muda. O padrão continua automático
  (`blue_green` com `health_url`, senão `restart`), diferente do que a issue #20 propunha; decisão do dono.
- **Drenagem por `SIGTERM` e prazo.** `TimeoutStopSec` = `drain_secs` + 2 s, `KillSignal=SIGTERM`. Conexões contadas em
  `/proc/net/tcp{,6}` por porta, sem métricas do Caddy e sem processo extra; cortadas = última amostra se o prazo
  venceu. WebSocket fecha com 1001 e SSE avisa e fecha: contrato do app, em `deploy.md`.
- **Limite aceito: drenagem síncrona.** Roda sob a trava do app, então não há "rollback imediato com a antiga viva".
  O rollback seguinte é outro ciclo de slot. Alternativa descartada: drenar em tarefa solta, que exigiria liberar a
  trava e tratar duas trocas concorrentes.
- **Auditoria por etapa** (`params["stages"]`) e `effective`/`reason` na estratégia, ambos aditivos.

## Limites e opções de deploy por declaração (ev10, parte 3)

- **Permissão `app.limits`, só `admin`** (seed 4 do Themis). Mudar `MemoryMax` e `CPUQuota` reescreve a unit e
  reinicia o app, e o teto de memória protege a VPS de 1 GB; `operador` escala e reinicia, mas não eleva o teto.
- **`app.limits.set` reinicia pelo fluxo do deploy** (azul/verde quando vale), não por `systemctl restart` direto.
- **Override no SQLite** (migração 17, `app_deploy_overrides`): `health_url`, `drain_secs` e repo/padrão/checksums da
  fonte GitHub. O SQLite vence o `config.toml`, como a estratégia. Token, segredo do webhook e chave minisign nunca
  entram no banco: o override troca só a fonte e herda o segredo do arquivo.
- **`health_url` guardado liga o azul/verde** e o monitor de saúde o consulta antes do arquivo.
- **`DeployOption` é exaustivo** (sem `#[non_exhaustive]`): campo novo quebra a compilação de quem o trata em vez de
  cair num braço genérico.

## Dívidas da Onda 5 (ev10, partes 5c e 6)

- **Fila de deploy por app, na memória do daemon.** FIFO com bilhetes, espera de `queue_wait_secs` (padrão 60) e
  `queue_max` esperando (padrão 4). Só upload, pull e rollback esperam; remover app e mexer em instâncias seguem
  pedindo a trava sem fila e recebem 409 (também quando já há fila: quem chegou antes passa na frente). Fila cheia ou
  espera esgotada é 409 com a posição na mensagem. Reiniciar o daemon esvazia a fila: o cliente repete.
- **Timeout próprio das rotas de deploy** (`deploy_request_timeout_secs`, padrão 120) em vez de subir o de todas as
  rotas; a margem do download do GitHub só vale para elas. Vive no middleware, não no Caddy: o Caddy não corta a
  requisição do daemon.
- **Migração com a conta da app.** O daemon lê uid e gid no passwd e usa `setgid` e `setuid` no filho. Falha ao
  resolver o usuário descarta a release nova, como falha de migração.
- **A espera depois da troca da rota é o vigia, não um sleep às cegas.** Dentro de `switch_watch_secs` o daemon sonda a
  saúde do slot novo a cada passo e desfaz a troca na primeira falha; `switch_watch_secs = 0` desliga a espera. O
  `SIGTERM` do slot antigo só sai depois da confirmação, sem pausa extra.
- **`connections_cut` vem da última amostra do prazo.** A amostragem encurta o passo para que uma amostra caia a
  100 ms do fim; depois da parada da unit a contagem seria sempre zero.
- **Ator nos eventos de rollback e de reinício** sai do `Caller`, como no deploy; antes ficava `None`.
- **Portas novas de instância sob a mesma trava do slot parado.** `scale_up` segura `staging_ports` da leitura das
  portas usadas até gravá-las, para o azul/verde de outra app não reservar a mesma.
