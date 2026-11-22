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
| `show_app` | leitura | `app` | detalhe de uma app |
| `fleet_status` | leitura | nenhum | contagem de apps por estado |
| `start_app` | escrita | `app` | inicia a app |
| `stop_app` | destrutiva | `app`, `confirm` | para a app |
| `restart_app` | destrutiva | `app`, `confirm` | reinicia a app |
| `list_audit` | leitura | `limit`, `before_id`, `actor`, `operation`, `outcome` | página da trilha |
| `verify_audit` | leitura | nenhum | verifica a cadeia de hashes |
| `whoami` | leitura | nenhum | identidade e papéis do chamador |

Os esquemas de entrada são fechados (`additionalProperties: false`): argumento desconhecido é erro de
protocolo. Nome de app fora de `[A-Za-z0-9_-]{1,64}` é rejeitado antes de chegar à API.

## Ações destrutivas

`stop_app` e `restart_app` só agem com `confirm` igual ao nome da app. Sem ele (ou com valor diferente), a
ferramenta devolve um erro de ferramenta pedindo o reenvio e a recusa é auditada com a operação tentada e
`result` `invalid_request`. Falha da operação (404, negação, erro do daemon) volta como erro de
ferramenta com `codigo: mensagem`.

## Limites conhecidos

- `list_audit` filtra sobre a página, não na consulta.
- Não há ferramentas para env, logs, releases, rollback, deploy e restore (a CLI ainda não os tem).
