# Teste ponta a ponta

O workflow `.github/workflows/e2e.yml` instala o Hephaestus num runner `ubuntu-24.04` (systemd e root) e
percorre o ciclo de um app de verdade. Roda em `pull_request`, em `push` na `main` e sob demanda
(`workflow_dispatch`). A meta é terminar em cerca de 8 minutos.

## O que cobre

- **Instalação:** binário release, a unit de `packaging/hephaestus.service` (com `MemoryMax=64M`),
  Postgres 16 só por socket (papel `hephaestus` SUPERUSER, `root` mapeado por peer) e Caddy com config
  JSON (admin em `127.0.0.1:2019`, servidor em `:18080`, sem TLS).
- **App de teste** (`tests/e2e/app/ola.rs`, só biblioteca padrão): responde `<MENSAGEM> <versão>` na
  `PORT`. A versão e uma espera antes de abrir a porta entram na compilação; o roteiro usa `v1`, `v2` e
  uma variante que espera 5 s.
- **Roteiro** (`tests/e2e/run.sh`), com asserção em cada passo: `apps create`; deploy de duas releases;
  `env set --restart`; `restart` e deploy com `curl` imediato à porta do app, com 200 na primeira
  tentativa, inclusive na variante lenta; `rollback` (anterior e `--release`); `releases`;
  `logs --lines 3` dentro do prazo de `[logs] read_timeout_secs`; `db provision/backup/backups/restore`
  (com e sem `--confirm`, conferindo os dados); MCP pelo socket (`list_apps` e `restart_app` com e sem
  `confirm`); `domain set` e `unset` com `curl` em `:18080`; `audit verify`; remoção do app.
- **Em falha**, o artefato `e2e-diagnostico` traz o journal do daemon, do Caddy e das apps e a trilha de
  auditoria (`tests/e2e/coleta.sh`).

## Lacunas conhecidas

- A CLI não tem `apps remove`. O passo de remoção só roda se o comando existir; do contrário o roteiro
  avisa e segue.

## Rodar localmente

O setup instala pacotes, mascara serviços e cria usuários: **rode só numa VM descartável** (Ubuntu 24.04
com systemd), nunca na máquina de trabalho.

```sh
cargo build --release --locked -p hephaestus
mkdir -p target/e2e-apps
E2E_VERSAO=v1 rustc --edition 2021 -O tests/e2e/app/ola.rs -o target/e2e-apps/ola-v1
E2E_VERSAO=v2 rustc --edition 2021 -O tests/e2e/app/ola.rs -o target/e2e-apps/ola-v2
E2E_VERSAO=v3-lento E2E_ESPERA_SEGUNDOS=5 rustc --edition 2021 -O tests/e2e/app/ola.rs -o target/e2e-apps/ola-lento
sudo HEPH_BIN="$PWD/target/release/hephaestus" tests/e2e/setup.sh
sudo APPS_DIR="$PWD/target/e2e-apps" tests/e2e/run.sh
```

Precisa de `jq`, `curl` e `python3`. O setup não é idempotente: recrie a VM para repetir.
