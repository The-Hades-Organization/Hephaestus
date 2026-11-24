# Servidor MCP

O Hephaestus expõe suas operações a agentes pelo Model Context Protocol, em dois transportes. As
ferramentas chamam a API `/v1`; quem decide acesso e grava auditoria é sempre o daemon.

## Transportes

- **stdio:** `hephaestus mcp` serve MCP em stdin/stdout e fala com o daemon pelo socket unix. O ator na
  trilha é o do socket (`cli:<usuário>`).
- **HTTP:** `POST /mcp` no listener de loopback, com `Authorization: Bearer <token>` de um token do tipo
  `mcp`. O ator na trilha é `mcp:<nome-do-token>`. Token de painel recebe 403; Bearer inválido, 401. O
  servidor é stateless e responde em JSON; o cliente manda `Accept: application/json, text/event-stream`.

O token precisa de papel (`admin`, `operador` ou `leitor`) atribuído ao sujeito `mcp:<nome>`; sem papel, as
chamadas são negadas e a negação fica na trilha.

## Ferramentas

| Ferramenta | Tipo | Argumentos | Faz |
|---|---|---|---|
| `list_apps` | leitura | nenhum | lista as apps visíveis |
| `show_app` | leitura | `app` | detalhe de uma app (inclui `aliases`) |
| `fleet_status` | leitura | nenhum | contagem de apps por estado |
| `start_app` | escrita | `app` | inicia a app |
| `stop_app` | destrutiva | `app`, `confirm` | para a app |
| `restart_app` | destrutiva | `app`, `confirm` | reinicia a app |
| `list_audit` | leitura | `limit`, `before_id`, `actor`, `operation`, `outcome` | página da trilha; `actor`, `operation` e `outcome` filtram na consulta SQL (igualdade exata), então a página sai cheia |
| `verify_audit` | leitura | nenhum | verifica a cadeia de hashes |
| `whoami` | leitura | nenhum | identidade e papéis do chamador |
| `set_domain` | escrita | `app`, `domain` | define o domínio da app |
| `unset_domain` | destrutiva | `app`, `confirm` | remove o domínio da app |
| `provision_database` | escrita | `app` | cria o banco da app, se não existir |
| `show_database` | leitura | `app` | nome, papel, tamanho e último backup |
| `backup_database` | escrita | `app` | backup manual do banco |
| `list_backups` | leitura | `app` | backups do banco, do mais novo ao mais antigo |
| `restore_database` | destrutiva | `app`, `backup`, `confirm` | restaura o banco a partir de um backup |
| `app_health` | leitura | `app`, `range` (opcional: `24h`, `7d`, `30d`; padrão `24h`) | disponibilidade da app: estado, porcentagens, incidentes e últimas checagens |
| `list_events` | leitura | `app` (opcional), `since`, `types`, `limit` (1 a 200), `before_id` | eventos da linha do tempo de uma app ou de todas; ver `docs/eventos.md` |
| `daemon_status` | leitura | `range` (opcional: `1h`, `24h`, `7d`; padrão `1h`) | o próprio daemon: uptime, versão, memória, picos, CPU e série de amostras |
| `remove_app` | destrutiva | `app`, `confirm`, `drop_database` (opcional, padrão `false`) | remove a app do servidor (unit, rota, releases, env, diretórios, usuário); com `drop_database`, faz um backup final e remove banco e papel |
| `env_history` | leitura | `app` | versões do env (instante, ator, interface, origem e nomes alterados), sem valores |
| `env_diff` | leitura | `app`, `from`, `to` (opcional) | diferença de nomes entre duas versões; sem `to`, a mais recente |
| `env_rollback` | destrutiva | `app`, `version`, `confirm`, `restart` (opcional, padrão `false`) | volta o env a uma versão, gravando uma versão nova |
| `deploy_from_release` | escrita | `app`, `release` (opcional: tag ou `latest`; padrão `latest`) | deploy de uma release do GitHub configurada para a app: baixa, confere sha256 e assinatura e segue o fluxo normal (saúde, rollback); ver `docs/deploy.md` |
| `scale_app` | escrita | `app`, `instances`, `confirm` (obrigatório ao reduzir) | muda quantas instâncias a app roda; subir espera a saúde antes de entrar no balanceador, reduzir tira do balanceador primeiro; o daemon confere o `confirm` e o teto de instâncias e de memória |
| `deploy_strategy` | leitura | `app` | estratégia de deploy que vale no próximo deploy (`blue_green` ou `restart`), a origem (`chosen`, `config`, `default`), o que vale de fato (`effective`) e por que difere (`reason`) |
| `deploy_options` | leitura | `app` | `health_url`, `drain_secs` e fonte GitHub da app, cada um com a origem (`chosen` ou `config`) |
| `set_deploy_options` | escrita | `app`, `health_url`, `drain_secs`, `github` (`repo`, `asset_pattern`, `checksums_name`), `clear` | guarda as opções por cima do arquivo do daemon; campo ausente não muda, `clear` apaga a escolha |
| `set_limits` | destrutiva | `app`, `memory_max_mb`, `cpu_quota_percent`, `confirm` | reescreve a unit e reinicia a app; exige `confirm` igual ao nome e a permissão `app.limits` (só admin) |
| `set_deploy_strategy` | escrita | `app`, `strategy` (`blue_green`, `restart` ou `null` para voltar ao padrão) | escolhe a estratégia do app; o resultado de `deploy`, `rollback` e `restart_app` traz `strategy`, a `drain` (conexões, tempo, cortadas) e, quando cai no reinício, `notice` |
| `list_headers` | leitura | `app` | cabeçalhos de resposta definidos ou removidos na rota de cada domínio da app |
| `set_header` | escrita | `app`, `domain`, `name`, `value` (opcional) | define um cabeçalho de resposta no domínio; sem `value`, remove o que a app enviar. Só nomes da lista fechada e valor ASCII de uma linha até 1024 bytes; o daemon recusa com `header_not_allowed` ou `header_value_invalid` |
| `unset_header` | escrita | `app`, `domain`, `name` | tira a regra; a resposta volta a sair como a app a envia |
| `list_env` | leitura | `app` | nomes das variáveis de env; o valor sai sempre como `***` |
| `set_env` | escrita | `app`, `set` (nome para valor), `unset` (nomes), `restart` (opcional) | grava e remove variáveis de env; os valores viajam nos argumentos da chamada e a trilha os omite; ao menos uma variável em `set` ou `unset` |
| `list_releases` | leitura | `app` | releases instaladas, com a atual marcada |
| `rollback_release` | destrutiva | `app`, `release` (opcional; padrão a anterior), `confirm` | volta para a release dada ou para a anterior, com a checagem de saúde do fluxo normal |
| `read_logs` | leitura | `app`, `lines` (1 a 1000, padrão 100), `since` (RFC 3339 ou `90s`, `10m`, `2h`, `1d`) | últimas linhas do journal da unit, sem acompanhamento |
| `plan_config` | leitura | `config` (texto do `hephaestus.toml`) | compara o arquivo com o estado atual, sem mudar nada; ver [declarativo.md](declarativo.md) |
| `apply_config` | destrutiva | `config`, `confirm` (`true` para o que tira algo do ar) | aplica o arquivo passo a passo, cada passo com a permissão da operação; sem `confirm: true` o daemon recusa um plano que remove algo; nunca faz deploy de release |
| `export_config` | leitura | `app` | o `hephaestus.toml` do estado atual, com env só por nome |
| `list_remote_releases` | leitura | `app` | últimas releases publicadas no repositório GitHub da app |

Os esquemas de entrada são fechados (`additionalProperties: false`): argumento desconhecido é erro de
protocolo. Nome de app fora de `[A-Za-z0-9_-]{1,64}` é rejeitado antes de chegar à API.

## Ações destrutivas

`stop_app`, `restart_app`, `unset_domain`, `restore_database`, `env_rollback`, `rollback_release`, `set_limits` e `remove_app` só agem com `confirm` igual ao nome da app. Sem ele (ou com valor diferente), a
ferramenta devolve um erro de ferramenta pedindo o reenvio. Em `stop_app` e `restart_app` a recusa é
auditada com a operação tentada e `result` `invalid_request`; em `unset_domain`, `restore_database`, `env_rollback`, `rollback_release`, `set_limits` e `remove_app` ela
só é recusada no servidor MCP, sem chamada ao daemon e sem registro na trilha (o endpoint de recusas só
conhece as ações de controle). Falha da operação (404, negação, erro do daemon) volta como erro de
ferramenta com `codigo: mensagem`. `remove_app` é irreversível: sem `drop_database` o banco fica e a remoção
pode ser repetida; o daemon espera a unit parar (até 30 s) e o servidor MCP aguarda até 130 s pela resposta.

## Limites conhecidos

- Não há ferramenta para enviar o binário de uma release (upload): use a CLI, ou `deploy_from_release` quando a app tem fonte GitHub. Logs só em leitura pontual; o acompanhamento (`-f`) fica na CLI.
- `host` (nome de um `[[peers]]`) existe só nas ferramentas de leitura do MCP por stdio; o ator de origem é
  `mcp-<usuário>`. O MCP HTTP do daemon não tem pares: lá `host` responde "par desconhecido".
