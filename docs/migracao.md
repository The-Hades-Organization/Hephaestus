# Migração do app de produção para o Hephaestus

Leva o app que hoje roda em Docker Compose com nginx (VPS vps-b) para o Hephaestus: unit systemd com usuário próprio,
Postgres 16 gerenciado e Caddy com TLS. Os scripts ficam em `tools/migracao/`, aceitam `--dry-run`, não imprimem
valores do `.env` e podem ser repetidos.

Configuração por variável de ambiente (padrões em `lib.sh`): `APP` (nome no Hephaestus), `APP_PORT` (3099),
`COMPOSE_DIR`, `APP_CONTAINER`, `PG_CONTAINER`, `APP_IMAGE`, `DOMAINS`, `WORK_DIR` (`/var/tmp/hephaestus-migracao`, 0700).
`DOMAINS` (padrão `app.example.com`, sem alias) aceita só hosts que resolvem para a VPS: o `40-corte.sh`
recusa host sem DNS. Aliases seguem no produto (`domain alias-add`); basta listar mais hosts em `DOMAINS`.

**Decisão do dono: o domínio `app.example.com` sai.** O site nginx `rust-notebook`
(`/etc/nginx/sites-enabled/rust-notebook`) e o certificado do certbot dele deixam de ser usados no corte. O
`50-limpeza.sh` lista os dois, sem removê-los; apagar o certificado (`certbot delete --cert-name <nome>`) é decisão
manual.

## Pré-requisito: remover o ensaio

Antes da migração real, tire o que o ensaio deixou na VPS: o `caddy-ensaio` (ocupa a API admin na 2019; o Caddy do
Hephaestus não sobe com ela ocupada), o `/caddy/autosave.json` do root e o app `ola` (`hephaestus apps remove ola
--confirm ola`). O `00-preflight.sh` falha se a 2019 ou a 80/443 têm outro dono que não o nginx e avisa dos apps que
já existem no Hephaestus além de `APP`.

## Ordem

| # | Passo | Mexe em produção? | Indisponibilidade |
|---|---|---|---|
| 0 | `00-preflight.sh` | Não (só lê) | Nenhuma |
| 1 | `10-runtimes.sh` | Só instala em `/opt/hephaestus-runtimes` | Nenhuma |
| 2 | `20-dados.sh` (ensaio) | Cria o app parado e o banco; lê o Postgres antigo | Nenhuma |
| 3 | `30-app.sh` | Sobe o app novo em `APP_PORT` | Nenhuma* |
| 4 | `20-dados.sh --final` | Cópia final, com o app antigo parado | Começa aqui |
| 5 | `35-caddy.sh` | Instala a config base do Caddy; não sobe nada | Nenhuma |
| 6 | `40-corte.sh` | Para o nginx, Caddy assume 80/443 | Termina aqui |
| 7 | 24 h de observação | — | — |
| 8 | `50-limpeza.sh --dias N` | Remove o que o corte aposentou | Nenhuma |

\* O app antigo e o novo usam a porta 3099: no ensaio na VPS, rode o app novo em outra porta (`APP_PORT=3199`); na
janela, pare o container antigo antes do `30-app.sh`, ou faça o passo 4 antes dele.

**Indisponibilidade estimada (alvo: minutos, só na janela):** do `docker stop` do app antigo até o HTTPS responder no
Caddy. Estimativa: dump e restore do banco (`pg_dump -Fc`; proporcional ao tamanho, hoje o banco é pequeno), rsync de
`files/` (hoje quase vazio) e a emissão dos certificados pelo Caddy. O `40-corte.sh` imprime o tempo medido.

## Passo a passo

1. **Preflight.** Espaço (≥ 2 GB), memória disponível (≥ 300 MB), x86_64, daemon do Hephaestus respondendo, `caddy`,
   `rsync`, `curl`, python3, containers e `.env` existentes, e nada escutando em 80/443 além do nginx. Mede o banco do
   container com `-d "${POSTGRES_DB}"` e avisa (sem bloquear) se a porta 5432 TCP é de outro processo, como o
   `docs-db-1`: a `DATABASE_URL` nova vai pela socket e não depende dela.
2. **Runtimes.** go 1.22.0, zig 0.15.2 e wasmtime 47.0.3 em `/opt/hephaestus-runtimes/<nome>-<versão>/`, ligados em
   `/opt/hephaestus-runtimes/bin`. Exige `GO_SHA256`, `ZIG_SHA256` e `WASMTIME_SHA256` (os checksums publicados
   por cada projeto); sem eles o passo recusa. Cada runtime é executado ao fim para provar a versão.
3. **Dados (ensaio).** `pg_dump -Fc` do Postgres 15 do container, `hephaestus db provision`, `pg_restore` no 16, contagem
   de linhas por tabela dos dois lados (diferença interrompe e grava `rows.diff` só com nomes e números) e `files/`
   com `rsync --checksum` e manifesto de hashes. A `files/` de produção é área de compilação e está quase vazia; o
   app recria o conteúdo. Pode ser repetido quantas vezes quiser.
4. **App.** `apps create --workdir-data` (o app abre `./files` e `./logs` relativos ao diretório de trabalho, que
   passa a ser `data/`), `env import` do `.env` do compose sem as variáveis do banco antigo (ver abaixo; sobra de execução anterior também sai do env, e uma `DATABASE_URL` que não seja a do provision é regravada por ele), `PATH`/`WASMTIME_PATH`/`GO_PATH`/`ZIG_PATH` reescritos
   para `/opt/hephaestus-runtimes`, binário extraído da imagem (`docker create` + `docker cp`), conferência de
   glibc (`getconf GNU_LIBC_VERSION`; `ldd --version | head -1` morria por SIGPIPE com `pipefail`), `deploy` e saúde em `127.0.0.1:<porta>`. A `FRONTEND_URL` e os redirecionamentos OAuth não mudam, porque os
   domínios são os mesmos.
5. **Caddy (antes da janela).** `35-caddy.sh` valida e instala `/etc/caddy/caddy.json` (API admin em
   `127.0.0.1:2019`, servidor `srv0` só em `:443`, sem rotas; o Caddy cria sozinho o servidor da `:80` que redireciona para HTTPS e atende o ACME), aponta o `caddy.service` do pacote para ela por
   um drop-in (`--resume`, para as rotas sobreviverem a um restart), faz `systemctl unmask caddy` e confere o
   `[deploy]` de `/etc/hephaestus/config.toml` (`caddy_admin_url`, `caddy_server`). Não sobe o Caddy: o nginx
   ainda está nas portas.
6. **Janela.** Pare o container antigo (`docker compose stop rust-server`), rode `20-dados.sh --final` (cópia que
   vale) e `40-corte.sh`: para e desabilita o nginx, sobe o Caddy, espera a API admin, `domain set` +
   `domain alias-add` com os hosts de `DOMAINS` (hoje um só) e espera o HTTPS de cada um. Se um host não responde em 2 min, o próprio
   script volta ao nginx. A ordem importa: o Hephaestus grava as rotas pela API admin e sem Caddy no ar o
   `domain set` falha.
7. **Limpeza**, no mínimo 3 dias depois: `50-limpeza.sh --dias N` confere a marca do corte, o backup do banco novo e o
   app rodando, pede confirmação e remove `rust-server`, `db_postgres`, `docs-db-1`, `api_rust`, o volume
   `rust-server_postgres_data` e `rust-notebook.service`.

## Critérios de sucesso

- `00-preflight.sh` sem falhas.
- Contagem de linhas igual em todas as tabelas e manifesto de `files/` idêntico.
- `hephaestus apps show <app>` com `running` e release atual; `hephaestus logs <app>` sem erro de inicialização.
- Cada host de `DOMAINS` responde por HTTPS com certificado válido (`curl -I https://<host>/`).
- Login (JWT/OAuth), envio de e-mail e uma execução de código em cada runtime (go, zig, wasmtime, python) funcionam.
- Indisponibilidade medida dentro do alvo.

## Como voltar

| Até onde foi | Como volta |
|---|---|
| Preflight, runtimes | Nada a desfazer; `rm -rf /opt/hephaestus-runtimes` remove os runtimes. |
| Dados e app novo | `hephaestus apps remove <app> --confirm <app> --drop-database`. O app antigo nunca foi tocado. |
| Corte | `40-corte.sh --voltar` (Caddy para e é desabilitado, nginx volta e é reabilitado) e `docker compose up -d` no `COMPOSE_DIR`. O banco antigo segue intacto. Escritas feitas no app novo depois do corte não voltam sozinhas: se importam, exporte do banco novo antes. |
| Limpeza | Sem volta. Por isso só depois de dias e com o backup conferido (`hephaestus db backups <app>`). |

## O que conferir 24 horas depois

- `hephaestus apps show <app>`: sem reinícios novos (`restarts`), memória estável abaixo do teto (512 MB).
- `hephaestus logs <app> --since 24h`: sem erros repetidos.
- `hephaestus db show <app>` e um backup diário feito; `hephaestus audit verify` sem adulteração.
- Renovação do certificado agendada no Caddy (`journalctl -u caddy`).
- Memória da VPS (956 MB): o app antigo e o Postgres antigo ainda ocupam ~150 MB até a limpeza.
- Nada mais escuta em 0.0.0.0:5432 depois da limpeza do `docs-db-1`.

## Execução real (22/11)

Rodada em 22/11, das 17:09 às 17:13 UTC, na `main` em `52b0b9c`. Funcionou: o app novo assumiu os domínios pelo
Caddy e o container antigo ficou parado.

**Tempos**

| Etapa | Duração |
|---|---|
| Parte 1: parar o container, `20-dados.sh --final`, `30-app.sh` | 25 s |
| Corte (`40-corte.sh`) | 13 s |
| Indisponibilidade total | ≈ 40 s |

**Ajustes feitos à mão na VPS** (já corrigidos no repositório):

1. **O app não subia no boot.** A unit não era habilitada (`systemctl is-enabled` = `disabled`) e o daemon não
   religava os apps no start. Na VPS: `systemctl enable hephaestus-notebook`, mais um drop-in com
   `After=postgresql@16-main.service hephaestus.service` e `Wants=postgresql@16-main.service`. Agora o daemon
   habilita a unit quando o app vira `running` e desabilita quando vira `stopped`, reconcilia no start e a unit de
   app com banco gerenciado espera `postgresql.service` (`docs/deploy.md`, "Subir com a máquina"). O drop-in
   manual pode sair depois de o app ser recriado ou de um `db provision` regravar a unit.
2. **Caddy sem redirect HTTP→HTTPS.** `caddy-base.json` punha `srv0` em `[":80", ":443"]` e o Caddy servia as
   rotas em HTTP puro. Na VPS, `srv0` ficou só em `[":443"]`: o Caddy cria o servidor da `:80` que redireciona e
   atende o ACME. O arquivo e o `35-caddy.sh` já dizem isso. Quem instalou a versão antiga precisa rodar o
   `35-caddy.sh` de novo e reiniciar o Caddy.
3. **`00-preflight.sh` morria calado com a porta livre.** O `grep -o` sem casamento, com `pipefail` e `set -e`,
   encerrava o script sem mensagem na 2019 livre. Agora a leitura das portas está em `port_owners` (`lib.sh`).
4. **`30-app.sh` com a porta ocupada.** Se o container antigo ainda estiver na `APP_PORT`, a saúde do passo passava
   com a resposta dele. O passo agora recusa antes de qualquer mudança se a porta estiver com processo que não é a
   unit do app, e manda parar o container antigo ou usar outra porta.

**O que fica para o `50-limpeza.sh`**

- Timer do `certbot`: renova pelo nginx, que está parado.
- Sites do nginx.
- `rust-server` com restart `no`.
- `db_postgres`, `api_rust`, `docs-db-1`.
- `rust-notebook.service`.
- Certificados antigos.

## Achados do ensaio (22/11, app `notebook-ensaio` na porta 13099)

Passos 00, 10, 20 e 30 rodaram de verdade; o 40 só com `--dry-run`.

- **`DATABASE_URL` pela socket.** O `db provision` gravava `postgresql://<papel>:<senha>@localhost/<banco>?host=...`.
  Clientes que ignoram a query (tokio_postgres/deadpool do app, o `pg_env_from_url` dos scripts) iam por TCP em
  `localhost:5432`, que na vps-b é de outro Postgres (`docs-db-1`). Agora a URL é
  `postgresql://<papel>:<senha>@%2Fvar%2Frun%2Fpostgresql/<banco>`, que psql/libpq e tokio_postgres leem do mesmo
  jeito. App já provisionado com a forma antiga: `hephaestus db provision <app>` de novo regrava a URL no env com a
  mesma senha (não recria nada); reinicie o app depois (`hephaestus restart <app>`). O `pg_env_from_url` aceita as
  duas formas, e o `?host=` vence.
- **Backups 0600.** Os `.dump` em `/var/lib/hephaestus/backups/<app>/` saíam 0644; agora 0600.
- **Variáveis do `.env` que não entram.** `DATABASE_URL` e `POSTGRES_*` apontam para o banco de container e
  sobrescreviam a URL do `db provision`. O `30-app.sh` importa um arquivo filtrado (0600, em `WORK_DIR`, apagado
  logo depois). A lista é `ENV_EXCLUDE_REGEX` (padrão `DATABASE_URL|POSTGRES_[A-Z_]*`).
- **Variáveis extras.** `APP_PORT` (vinha do compose, não do `.env`) e `DATABASE_TLS=off`: o app liga TLS no banco por
  padrão (`rust-server/src/routes/mod.rs`) e pela socket local não há TLS. `ENV_EXTRAS_MORE="NOME=valor ..."`
  acrescenta outras.
- **`20-dados.sh`:** `pg_restore` precisa de `-d "${PGDATABASE}"`; sem ele recusa.
- **Caddy:** o `caddy.service` do pacote sobe com o Caddyfile padrão, não com o que o Hephaestus espera, e o
  `domain set` antes do Caddy falha. Daí o `35-caddy.sh` e a nova ordem do `40-corte.sh`.
- **Tempos medidos:** passo 10 = 1 min 10 s; passo 20 = 6 s (dump de 3 MB, 26 tabelas iguais); passo 30 = 10 s.
- **Memória:** o app sob o Hephaestus usou 18–35 MB, contra 133 MB no container.
