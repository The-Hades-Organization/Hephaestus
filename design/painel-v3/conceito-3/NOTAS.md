# Conceito 3 · Por tarefa

**Tese.** A entrada é o verbo, não o substantivo. A Frota vira "O que você quer fazer?" com sete tarefas (saber se está de pé, publicar, voltar versão, mudar env, ver o banco, comparar hosts, ver quem mexeu). Cada uma já traz o contexto necessário e o próximo passo. O incidente é um runbook em ordem.

**Mapa (dado → lugar).**
| Dado | Onde fica |
|---|---|
| Estado das apps | tarefa 1, como chips com pílula |
| Release, estratégia, opções de deploy | tarefa "Publicar" |
| Releases anteriores | tarefa "Voltar uma versão" |
| Env | tarefa "Mudar variável" |
| Banco, backup | tarefa "Ver o banco" |
| Hosts | tarefa "Comparar" |
| Auditoria | tarefa "Ver quem mexeu" |
| Logs, métricas, saúde | na tela da app, depois de escolher a app |

**Pontos fortes.** Bom para quem opera de vez em quando. Ações perigosas ganham confirmação e contexto no mesmo lugar. Casa bem com CLI e MCP, que já são orientados a verbo.

**Riscos.** Esconde a visão de conjunto (a Frota deixa de ser um painel de estado). Cada tarefa nova pede decisão de desenho. Operador diário vai achar mais lento que uma tabela.

**Custo.** Médio. Telas de formulário com htmx e rotas por tarefa; a maior parte reaproveita as ações existentes. Autorização continua por ação, no servidor.

**Header escuro.** Igual aos anteriores: filete, faixa laranja, degrau de luminosidade.
