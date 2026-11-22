# Banco Postgres gerenciado

Cada app pode ter um banco próprio no PostgreSQL 16 da máquina: um papel e um banco `app_<nome>` (o `-`
do nome vira `_`), com `DATABASE_URL` gravada no env do app. O daemon também faz backup agendado e
manual, aplica retenção, copia para fora da VPS (opcional) e restaura com volta ao estado anterior.
O recurso vem desligado: `[postgres] enabled = false`. Sem ele, as rotas de banco respondem `409`.

## Instalação no host (Ubuntu 24.04)

1. Instale o PostgreSQL 16 do repositório PGDG (`postgresql-16`, `postgresql-client-16`).
2. Crie o papel administrativo, superusuário, com o nome do usuário do daemon:

   ```sql
   CREATE ROLE hephaestus SUPERUSER LOGIN;
   ```

3. Em `pg_hba.conf`, antes das outras linhas `local`, deixe o root do host entrar como `hephaestus` pelo
   socket, e os apps só com senha:

   ```
   local   all   hephaestus   peer map=hephaestus-root
   local   all   all          scram-sha-256
   ```

4. Em `pg_ident.conf`:

   ```
   hephaestus-root   root   hephaestus
   ```

5. Sem TCP: `listen_addresses = ''` e `log_statement = 'none'` em `postgresql.conf` (a senha de um app
   viaja em SQL de provisão e não pode ir para o log). Recarregue o serviço.

O daemon roda como root e fala com o servidor pelo socket local (`/var/run/postgresql`). A senha de cada
app só passa pela entrada padrão do `psql`, nunca por argumento de linha de comando.

## Configuração

Seção `[postgres]` do arquivo de config do daemon. Campo desconhecido é erro.

| Campo | Padrão | O que faz |
| --- | --- | --- |
| `enabled` | `false` | Liga o recurso. Só quando ligado a seção é validada. |
| `admin_user` | `hephaestus` | Papel administrativo. |
| `socket_dir` | `/var/run/postgresql` | Pasta do socket; entra na `DATABASE_URL` dos apps. |
| `bin_dir` | `PATH` | Pasta de `psql`, `pg_dump` e `pg_restore`. |
| `backup_dir` | `/var/lib/hephaestus/backups` | Onde ficam os dumps, um subdiretório por app. |
| `backup_hour_utc` | `3` | Hora (0 a 23, UTC) do backup agendado. |
| `app_backup_hours` | vazio | Hora por app, no lugar da padrão. |
| `keep_daily` / `keep_weekly` | `7` / `4` | Retenção: o último backup de cada um dos N dias e das N semanas. |
| `offsite_command` | ausente | Comando de cópia externa. |
| `offsite_timeout_secs` | `300` | Teto da cópia externa. |
| `command_timeout_secs` | `3600` | Teto de cada `psql`, `pg_dump` e `pg_restore`. |
| `health_attempts` | `15` | Tentativas (1 s cada) de conferir o app depois de um restore. |

A unit do daemon já tem `/var/lib/hephaestus` em `ReadWritePaths`, então o `backup_dir` padrão funciona.
Outro caminho exige ajustar a unit.

## Rotas

Todas sob `/v1/apps/{nome}/database`, com a mesma autorização das demais rotas de app: sem papel o app é
`404`; ler exige `app.read`; criar, fazer backup e restaurar exigem `app.manage` (leitor recebe `403`).

| Rota | Efeito |
| --- | --- |
| `POST /database` | Cria papel e banco e grava `DATABASE_URL`. `201` se criou algo, `200` se já estava tudo no lugar (a senha não muda). |
| `GET /database` | Nome, papel, tamanho e último backup. Nunca devolve a senha. |
| `GET /database/backups` | Backups do app, do mais novo para o mais antigo. |
| `POST /database/backups` | Backup manual. `201`. |
| `POST /database/restore` | Corpo `{ "backup": "<id>", "confirm": "<nome do app>" }`. |

O env do app é regravado de forma atômica, modo 0600, preservando as outras chaves.

## Backup

O dump (`pg_dump`, formato custom) é escrito num arquivo parcial e só vira backup por renomeação, então
um dump interrompido não aparece na listagem. Depois vêm a cópia externa e a retenção. A retenção nunca
apaga o backup recém-criado. Falha na cópia externa não desfaz o backup local: ela é registrada à parte
na auditoria como `database.offsite`.

O agendador roda no daemon, com checagem a cada minuto. Ele faz o backup do app quando o horário de
hoje (UTC) já passou e não há backup (agendado ou manual) desde esse horário. Se a tentativa falha,
espera uma hora antes de tentar de novo. A trilha registra esses backups com o ator `system`, e a decisão do Themis aparece como override
nomeado `hephaestus-scheduler`.

### Cópia externa com rclone

`offsite_command` é um comando sem shell, com os placeholders `{arquivo}` (obrigatório), `{app}` e
`{nome}` (nome do arquivo de backup):

```toml
[postgres]
enabled = true
offsite_command = "rclone copyto {arquivo} offsite:hephaestus/{app}/{nome}"
```

Configure o remoto `offsite` com `rclone config` como o usuário do daemon.

## Restore, passo a passo

1. `GET /database/backups` e escolha o id.
2. `POST /database/restore` com o id e `confirm` igual ao nome do app. Qualquer outro `confirm` dá `400`,
   não muda nada e fica na auditoria.
3. O daemon, em ordem: para o app (se estava rodando), faz um dump de segurança (`pre-restore`),
   restaura o backup escolhido, sobe o app e espera ele responder em `127.0.0.1:<porta>`.
4. Se o restore ou a conferência de saúde falham, o daemon restaura o dump de segurança e sobe o app de
   novo. A resposta é `409` e o estado anterior fica no banco. Se a própria volta falha, a resposta é
   `500` e o dump de segurança continua em `backup_dir` para restauração manual.
5. Sucesso devolve o backup restaurado, o dump de segurança e `healthy`. App que estava parado continua
   parado.

Só uma operação de banco por app roda por vez; outra concorrente recebe `409`.

## Limitações

- A requisição HTTP tem teto de 15 s, mas um dump ou restore longo não é cancelado por ele: a operação
  continua no servidor e termina e é auditada normalmente, mesmo que o cliente já tenha recebido
  timeout. O limite real é `command_timeout_secs`.
- O restore sobrescreve o banco atual; o dump de segurança é a única rede.
- Os testes de API usam `PgAdmin` falso. Nenhum teste fala com um PostgreSQL real.
- `pg_restore --clean --if-exists` só remove objetos que estão no dump: tabelas criadas depois do backup
  continuam no banco. O restore roda numa transação única, então uma falha não deixa o banco pela metade.
- Parar o daemon durante um dump ou restore longo não espera a operação terminar.
- A retenção conta os dumps `pre-restore` e os manuais nos mesmos baldes diários e semanais dos agendados.
- Um comando de cópia externa que deixa processo filho com o pipe aberto pode segurar o app ocupado.
