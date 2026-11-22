# Migração do app de produção para o Hephaestus

Leva o app que hoje roda em Docker Compose com nginx (VPS vps-b) para o Hephaestus: unit systemd com usuário próprio,
Postgres 16 gerenciado e Caddy com TLS. Os scripts ficam em `tools/migracao/`, aceitam `--dry-run`, não imprimem
valores do `.env` e podem ser repetidos.

Configuração por variável de ambiente (padrões em `lib.sh`): `APP` (nome no Hephaestus), `APP_PORT` (3099),
`COMPOSE_DIR`, `APP_CONTAINER`, `PG_CONTAINER`, `APP_IMAGE`, `DOMAINS`, `WORK_DIR` (`/var/tmp/hephaestus-migracao`, 0700).

## Ordem

| # | Passo | Mexe em produção? | Indisponibilidade |
|---|---|---|---|
| 0 | `00-preflight.sh` | Não (só lê) | Nenhuma |
| 1 | `10-runtimes.sh` | Só instala em `/opt/hephaestus-runtimes` | Nenhuma |
| 2 | `20-dados.sh` (ensaio) | Cria o app parado e o banco; lê o Postgres antigo | Nenhuma |
| 3 | `30-app.sh` | Sobe o app novo em `APP_PORT` | Nenhuma* |
| 4 | `20-dados.sh --final` | Cópia final, com o app antigo parado | Começa aqui |
| 5 | `40-corte.sh` | Para o nginx, Caddy assume 80/443 | Termina aqui |
| 6 | 24 h de observação | — | — |
| 7 | `50-limpeza.sh --dias N` | Remove o que o corte aposentou | Nenhuma |

\* O app antigo e o novo usam a porta 3099: no ensaio na VPS, rode o app novo em outra porta (`APP_PORT=3199`); na
janela, pare o container antigo antes do `30-app.sh`, ou faça o passo 4 antes dele.

**Indisponibilidade estimada (alvo: minutos, só na janela):** do `docker stop` do app antigo até o HTTPS responder no
Caddy. Estimativa: dump e restore do banco (`pg_dump -Fc`; proporcional ao tamanho, hoje o banco é pequeno), rsync de
`files/` (hoje quase vazio) e a emissão dos certificados pelo Caddy. O `40-corte.sh` imprime o tempo medido.

## Passo a passo

1. **Preflight.** Espaço (≥ 2 GB), memória disponível (≥ 300 MB), x86_64, daemon do Hephaestus respondendo, `caddy`,
   `rsync`, `curl`, python3, containers e `.env` existentes, e nada escutando em 80/443 além do nginx.
2. **Runtimes.** go 1.22.0, zig 0.15.2 e wasmtime 47.0.3 em `/opt/hephaestus-runtimes/<nome>-<versão>/`, ligados em
   `/opt/hephaestus-runtimes/bin`. Exige `GO_SHA256`, `ZIG_SHA256` e `WASMTIME_SHA256` (os checksums publicados
   por cada projeto); sem eles o passo recusa. Cada runtime é executado ao fim para provar a versão.
3. **Dados (ensaio).** `pg_dump -Fc` do Postgres 15 do container, `hephaestus db provision`, `pg_restore` no 16, contagem
   de linhas por tabela dos dois lados (diferença interrompe e grava `rows.diff` só com nomes e números) e `files/`
   com `rsync --checksum` e manifesto de hashes. A `files/` de produção é área de compilação e está quase vazia; o
   app recria o conteúdo. Pode ser repetido quantas vezes quiser.
4. **App.** `apps create --workdir-data` (o app abre `./files` e `./logs` relativos ao diretório de trabalho, que
   passa a ser `data/`), `env import` do `.env` do compose, `PATH`/`WASMTIME_PATH`/`GO_PATH`/`ZIG_PATH` reescritos
   para `/opt/hephaestus-runtimes`, binário extraído da imagem (`docker create` + `docker cp`), conferência de
   glibc, `deploy` e saúde em `127.0.0.1:<porta>`. A `FRONTEND_URL` e os redirecionamentos OAuth não mudam, porque os
   domínios são os mesmos.
5. **Janela.** Pare o container antigo (`docker compose stop rust-server`), rode `20-dados.sh --final` (cópia que
   vale) e `40-corte.sh`: para e desabilita o nginx, `domain set` + `domain alias-add` com os dois domínios, sobe o
   Caddy e espera o HTTPS de cada host. Se um host não responde em 2 min, o próprio script volta ao nginx.
6. **Limpeza**, no mínimo 3 dias depois: `50-limpeza.sh --dias N` confere a marca do corte, o backup do banco novo e o
   app rodando, pede confirmação e remove `rust-server`, `db_postgres`, `docs-db-1`, `api_rust`, o volume
   `rust-server_postgres_data` e `rust-notebook.service`.

## Critérios de sucesso

- `00-preflight.sh` sem falhas.
- Contagem de linhas igual em todas as tabelas e manifesto de `files/` idêntico.
- `hephaestus apps show <app>` com `running` e release atual; `hephaestus logs <app>` sem erro de inicialização.
- Os dois domínios respondem por HTTPS com certificado válido (`curl -I https://<host>/`).
- Login (JWT/OAuth), envio de e-mail e uma execução de código em cada runtime (go, zig, wasmtime, python) funcionam.
- Indisponibilidade medida dentro do alvo.

## Como voltar

| Até onde foi | Como volta |
|---|---|
| Preflight, runtimes | Nada a desfazer; `rm -rf /opt/hephaestus-runtimes` remove os runtimes. |
| Dados e app novo | `hephaestus apps remove <app> --confirm <app> --drop-database`. O app antigo nunca foi tocado. |
| Corte | `40-corte.sh --voltar` (Caddy para, nginx volta) e `docker compose up -d` no `COMPOSE_DIR`. O banco antigo segue intacto. Escritas feitas no app novo depois do corte não voltam sozinhas: se importam, exporte do banco novo antes. |
| Limpeza | Sem volta. Por isso só depois de dias e com o backup conferido (`hephaestus db backups <app>`). |

## O que conferir 24 horas depois

- `hephaestus apps show <app>`: sem reinícios novos (`restarts`), memória estável abaixo do teto (512 MB).
- `hephaestus logs <app> --since 24h`: sem erros repetidos.
- `hephaestus db show <app>` e um backup diário feito; `hephaestus audit verify` sem adulteração.
- Renovação do certificado agendada no Caddy (`journalctl -u caddy`).
- Memória da VPS (956 MB): o app antigo e o Postgres antigo ainda ocupam ~150 MB até a limpeza.
- Nada mais escuta em 0.0.0.0:5432 depois da limpeza do `docs-db-1`.
