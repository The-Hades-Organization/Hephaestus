# CLI

`hephaestus` fala com o daemon pelo socket unix (`--socket`, padrão `/run/hephaestus/api.sock`). Toda
decisão de acesso é do daemon; a CLI só formata. `hephaestus serve` sobe o daemon (`--config`).

## Comandos

| Comando | O que faz |
|---|---|
| `status` | Saúde do daemon, identidade de quem pergunta e, com `system.read`, o bloco `daemon` (uptime, memória, pico). Sem a permissão (403) o bloco é omitido. `--json` traz o campo `daemon`. |
| `whoami` | Ator, interface e papéis que o daemon enxerga. |
| `version` | Versão da CLI. |
| `plan <arquivo>` | Compara um `hephaestus.toml` com o estado atual, sem mudar nada. Sai 0 sem diferença e 17 com diferença. Só no host local. Ver [declarativo.md](declarativo.md). |
| `apply <arquivo> [--yes]` | Aplica o arquivo na ordem segura; `--yes` confirma o que tira algo do ar. Sai 16 se um passo falhou. Nunca faz deploy de release. |
| `export <app>` | Imprime o `hephaestus.toml` do estado atual (env só com nomes). |
| `apps list` / `apps show <nome>` | Apps que você pode ver. |
| `apps create <nome> --port --memory-mb --cpu-percent [--workdir-data] ...` | Cria um app. Padrões: 128 MB, 50% de CPU, usuário `hph-<nome>`. `--workdir-data` roda o processo com `data/` como diretório de trabalho (cria `data/files` e `data/logs`), para apps que gravam em caminhos relativos. |
| `apps remove <nome> --confirm <nome> [--drop-database]` | Remove o app: para e remove a unit, a rota do Caddy, as releases, o env, os diretórios e o usuário `hph-<nome>`. O banco fica, salvo com `--drop-database`, que faz um backup final e então remove banco e papel (o relatório diz o id do backup). Sem `--confirm` igual ao nome, a CLI recusa sem falar com o daemon (código 13). Pode ser repetido se uma remoção foi interrompida. Exige `app.create` (só o admin). |
| `apps scale <nome> <n> [--confirm <nome>]` | Muda quantas instâncias o app roda. Subir espera a saúde antes de entrar no balanceador; reduzir exige `--confirm` igual ao nome, tira do Caddy e depois para. `apps list` mostra `INST.` (`n/m` no ar) e `apps show` a tabela de instâncias. Permissão `app.scale` (operador e admin). |
| `apps limits <app> [--memory-mb N] [--cpu-percent N]` | Muda o teto de memória e a quota de CPU do app: reescreve a unit e reinicia o app. Ao menos uma flag. Permissão `app.limits` (só `admin`); auditado como `app.limits.set`. |
| `deploy-options <app> [--health-url URL] [--drain-secs N] [--github-repo R --asset-pattern P [--checksums-name N]] [--clear health_url\|drain_secs\|github]` | Sem flag, mostra `health_url`, `drain_secs` e a fonte GitHub com a origem de cada um (`escolhida` ou `do arquivo de configuração`); com flag, guarda por cima do `config.toml` do daemon (o SQLite vence; token, segredo e chave minisign seguem no arquivo). `--clear` apaga a escolha. `health_url` em loopback liga o azul/verde. Permissão `app.read` para ler e `app.deploy` para mudar; auditado como `deploy.options_set`. |
| `deploy-strategy <app> [blue_green\|restart\|default]` | Sem valor, mostra a estratégia de deploy que vale no próximo deploy e de onde ela vem (`escolhida`, `do arquivo de configuração` ou `padrão`); com valor, escolhe (`default` apaga a escolha). Sem valor mostra também `vale agora:` e o motivo quando difere. `deploy`, `rollback`, `restart` e `env set --restart` mostram `estratégia:`, a linha `drenagem:` e, quando o azul/verde não pôde rodar, `aviso:`. Permissão `app.read` para ler e `app.deploy` para mudar. |
| `start` / `stop` / `restart <nome>` | Controla a unit do app. O daemon limpa o estado `failed` (`reset-failed`) antes de iniciar; `restart` e `env set --restart` só voltam com a porta do app aberta (até o teto de `restart`). |
| `deploy <nome> <binário> --version <v>` | Calcula o sha256 e a arquitetura (pelo cabeçalho ELF), envia em fluxo e ativa. Espera migração e checagem de saúde (até 5 min); se a release não sobe, o servidor volta para a anterior e o resultado diz `rolled_back`. |
| `deploy <nome> --from-release <tag\|latest>` | O daemon baixa a release do GitHub configurada para o app, confere sha256 (e a assinatura minisign, se há chave) e ativa pelo mesmo fluxo. Sem binário nem `--version`; a versão é a tag. Divergência de checksum ou assinatura sai com 15. Ver [deploy.md](deploy.md). |
| `rollback <nome> [--release <v>]` | Volta para a release dada ou para a anterior. |
| `releases <nome> [--remote]` | Releases instaladas; `*` marca a atual. Com `--remote`, as publicadas no GitHub (repositório, tag, data, asset e se já está instalada). |
| `env list <nome>` | Nomes das variáveis. Os valores nunca saem pela API. |
| `env set <nome> NOME=valor ... [--stdin] [--restart]` | Grava variáveis. `--stdin` lê um par por linha. |
| `env unset <nome> NOME ... [--restart]` | Remove variáveis. |
| `env import <nome> <arquivo> [--restart]` | Grava as variáveis de um `.env` (`NOME=valor`, `export`, aspas simples ou duplas, `#`). Sem interpolação de `$`; valor em várias linhas é recusado. Os erros dizem a linha e o motivo, nunca o conteúdo; os valores não saem na saída. Envia em lotes de 100. |
| `env history <nome>` | Versões do env, da mais nova à mais antiga: número, instante UTC, ator, interface, origem (`baseline`, `set`, `unset`, `import`, `rollback`, `provision`) e os nomes adicionados, removidos e alterados. Nunca mostra valor. Exige `app.env`. |
| `env diff <nome> <v1> [<v2>]` | Diferença de nomes entre duas versões; sem `<v2>`, compara com a mais recente. "Alterada" sai da comparação de impressões HMAC dos valores. |
| `env rollback <nome> <versão> --confirm <nome> [--restart]` | Grava de novo o env daquela versão como uma versão nova (`rollback`), sem reescrever o histórico. Exige `app.env`, é auditado (`app.env.rollback`) e emite `env_changed`. Sem `--confirm` igual ao nome, a CLI recusa sem falar com o daemon (código 13). |
| `domain set <nome> <host>` / `domain unset <nome>` | Define ou remove o domínio público do app (o `unset` remove os aliases junto). Mostra o app depois da mudança. |
| `domain alias-add <nome> <host>` / `domain alias-remove <nome> <host>` | Acrescenta ou remove um alias: outro host para o mesmo app. Exige o domínio principal; até 8 aliases. |
| `domain header set <nome> <host> <Nome> <valor>` / `domain header strip <nome> <host> <Nome>` | Define um cabeçalho na resposta do domínio (principal ou alias), ou manda removê-lo da resposta que o app devolve. Só nomes da lista permitida e valor de uma linha ASCII até 1024 bytes; recusa sai com código 4 e `header_not_allowed` ou `header_value_invalid` no `--json`. Exige `app.manage` e é auditado. |
| `domain header unset <nome> <host> <Nome>` / `domain header list <nome>` | Tira a regra (o cabeçalho volta a vir do app) ou lista as regras de todos os domínios do app. |
| `db provision <nome>` | Cria o banco Postgres do app e o papel dele; se já existe, só mostra. A senha nunca sai pela API. |
| `db show <nome>` | Nome, papel, tamanho e último backup. |
| `db backup <nome>` / `db backups <nome>` | Faz um backup agora / lista os backups, do mais novo para o mais antigo. |
| `db restore <nome> <backup> --confirm <nome>` | Restaura o banco a partir de um backup da listagem. Sobrescreve o banco: sem `--confirm` igual ao nome do app, a CLI recusa sem falar com o daemon (código 13). O daemon guarda um backup de segurança antes e o relatório diz o id dele e se o app voltou saudável. |
| `logs <nome> [-n 100] [--since] [-f]` | Journal da unit. `--since` aceita RFC 3339 ou `90s`, `10m`, `2h`, `1d`. `-f` acompanha até Ctrl+C. Sem `-f` a leitura vai do fim do journal e tem teto de `[logs] read_timeout_secs` (padrão 30 s, 1 a 120); a CLI espera até 130 s pela resposta. |
| `health <nome> [--range 24h\|7d\|30d]` | Disponibilidade do app: estado atual (`saudável`, `fora do ar`, `parada`, `sem checagem`), última checagem, disponibilidade de 24 h, 7 d e 30 d e os incidentes da janela. Sai com 0 qualquer que seja o estado do app: o estado é dado, não erro (use `--json` e leia `state`). Ver [saude.md](saude.md). |
| `audit list` | Registros, do mais novo para o mais antigo (`--limit`, padrão 50). |
| `audit export --format jsonl\|csv` | Trilha em ordem cronológica. |
| `audit verify` | Confere a cadeia de hashes. |
| `events [<app>] [--since 1d] [--type crash,deploy] [-n 50] [--json]` | Linha do tempo de eventos (sem `<app>`, o feed de todos). Ver [eventos.md](eventos.md). |
| `grants list` | Grants e papéis. |
| `grants add grant <id> <subject> <permissão> [--on global\|app\|app:<nome>] [--deny]` | Acrescenta grant. |
| `grants add role <ator> <papel>` / `grants remove grant <id>` / `grants remove role <ator> <papel>` | Papéis e remoção. |

Filtros de `audit`: `--app`, `--actor` (`cli:alice`), `--op` (`app.create`), `--since`, `--until`.

Valor de variável na linha de comando aparece no `ps` de qualquer usuário. Prefira
`printf 'DATABASE_URL=...\n' | hephaestus env set meuapp --stdin`.

## Saída

Sem `--json`, texto para humanos. Com `--json`, um objeto JSON por comando; em `logs -f`, um por linha.

Erro com `--json` vai para stderr:

```json
{"error":{"code":"not_found","message":"app não encontrado","exit_code":6}}
```

## Códigos de saída

Estáveis: o significado não muda, só ganham valores novos.

| Código | Causa |
|---|---|
| 0 | Sucesso. |
| 1 | Arquivo local ilegível (`plan`, `apply`): ausente, grande demais ou fora de UTF-8; nada foi enviado ao daemon. |
| 2 | Uso inválido. |
| 3 | Daemon inalcançável (socket ausente, sem permissão, caiu no meio). |
| 4 | Requisição inválida ou grande demais (`invalid_request`, `payload_too_large`). |
| 5 | Negado (`unauthorized`, `forbidden`). |
| 6 | Não encontrado, inclusive app que você não pode ver. |
| 7 | Conflito (`conflict`, `grant_rejected`). |
| 8 | Indisponível (`timeout`, `systemd_unavailable`). |
| 9 | Erro interno do daemon. |
| 10 | Resposta fora do contrato. |
| 11 | `audit verify` achou a trilha adulterada. |
| 12 | `deploy` ou `rollback` terminou, mas a release pedida não ficou ativa (rollback automático). O relatório sai normalmente. |
| 13 | `db restore` ou `apps remove` sem `--confirm` igual ao nome do app (`confirmation_refused`); nada foi enviado ao daemon. |
| 14 | O systemd recusou iniciar a unit por limite de inicialização (`start_limit_hit`: rajada de starts em poucos segundos). O daemon já tentou `reset-failed`; espere alguns segundos e repita, ou veja `systemctl status hephaestus-<nome>`. |
| 15 | A release puxada não confere com o checksum ou a assinatura (`checksum_mismatch`, `signature_invalid`). |
| 16 | `apply` parou num passo que falhou, ou a auditoria dele não foi gravada (`apply_incomplete`); o relatório sai normalmente e rodar de novo converge. |
| 17 | `plan`: o arquivo difere do estado atual (a saída traz o diff, sem mensagem de erro). Não é falha. |
| 18 | `apply` terminou sem falha, mas pulou campo que não se aplica a um app existente (`apply_skipped`); o relatório lista os passos pulados. |

Código de erro desconhecido (daemon mais novo que a CLI) cai no código do status HTTP.

## Vários hosts

`--host <nome>` aponta o comando para um par de `[[peers]]`; `--peers-config <arquivo>` troca o arquivo
lido. `hephaestus peers list` mostra os pares configurados e `hephaestus peers status` consulta cada um
(sai com 3 se algum não responde). `deploy` (upload), `logs` e os comandos em fluxo recusam `--host` com
mensagem de uso. Ver [deploy.md](deploy.md#segunda-vps).
