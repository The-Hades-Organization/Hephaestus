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
  `confirm`); `domain set` e `unset` com `curl` em `:18080`; `audit verify`.
- **Zero downtime:** um segundo app (`zd`, com domínio e `deploy-strategy blue_green`) recebe um laço de `curl` pelo Caddy
  durante deploy, `restart` e `rollback`; nenhum pedido pode falhar (502 ou timeout) e cada resposta traz a versão esperada
  depois de cada troca.
- **Rajada de restarts:** sete `restart` seguidos, sem pausa, passam do limite de início do systemd (5 em 10 s);
  o restart seguinte tem de funcionar e a unit ficar `active`.
- **Boot:** a unit do app fica `enabled` com o app em `running` e traz `After=`/`Wants=` de `postgresql.service` (o app tem
  banco); com a unit parada à mão e o daemon reiniciado, o app volta sozinho, com `app.start` do ator `system` na
  trilha; `stop` desabilita a unit e `start` a habilita de novo.
- **Remoção de app** (`apps remove`): sem `--confirm` igual ao nome sai com 13 e nada some; com `--confirm`
  somem a unit, o usuário `hph-<app>`, `/srv/apps/<app>`, a rota do Caddy e a porta, e o banco fica; com
  `--drop-database` (numa segunda app, com domínio) o relatório traz o backup final e banco e papel somem do
  Postgres. A trilha tem `app.remove` e `audit verify` segue verde.
- **Em falha**, o artefato `e2e-diagnostico` traz o journal do daemon, do Caddy e das apps e a trilha de
  auditoria (`tests/e2e/coleta.sh`).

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
