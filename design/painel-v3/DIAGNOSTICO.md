# Diagnóstico do painel atual

Base: `crates/painel/templates/` (fleet, app, app_tabs, hosts), `docs/painel.md`.

## O que cada tela mostra hoje

| Tela | Dados | Agrupamento |
|---|---|---|
| Frota (`fleet.html`) | estado de cada app, sparklines, foco de falha, trilha de auditoria recente | uma lista de apps com estado e séries; a auditoria vem num friso embaixo |
| App (`app.html`) | instâncias, escala, estratégia e opções de deploy, limites, eventos, domínio e aliases, cabeçalhos, zona de perigo | uma página longa por seções |
| Abas da app (`app_tabs.html`) | Visão, Logs, Métricas, Saúde, Eventos, Releases, Banco, Ambiente, Config | nove abas, cada uma uma rota |
| Hosts (`hosts.html`) | por host: alcance, RAM, disco, CPU, versão, Caddy e Postgres | um cartão por host |
| Bancos, Auditoria, Acessos, Sistema | lista de bancos, trilha, papéis, estado do daemon | telas à parte no header |

## Tarefas reais do dono

1. Algo caiu? 2. Fazer deploy ou rollback. 3. Ver por que reiniciou. 4. Mudar uma variável de ambiente. 5. Ver o banco do cutebook. 6. Comparar hosts. 7. Saber quem mexeu em quê.

## Onde o agrupamento atrapalha

- **Nove abas misturam três coisas:** operar (Visão, Logs), mudar (Releases, Env, Config) e entender (Métricas, Saúde, Eventos). Para "por que reiniciou?" o dono passa por Logs, Eventos e Saúde.
- **A Frota só tem estado e sparklines.** Não diz o que mudou, nem onde a corrente quebrou (domínio, app, banco).
- **Banco, Auditoria, Acessos e Sistema ficam longe do contexto da app.** Ver o banco do cutebook leva a outra tela e a outra lista.
- **O incidente não tem tela própria.** Uma app caída aparece como mais uma linha vermelha; o que importa (quando, após qual deploy, o que fazer) está espalhado em três abas.
- **Comparar hosts** é ler dois cartões separados, sem a mesma régua.
- **Identidade:** a hierarquia visual é plana (pílulas e cartões do mesmo peso), então o que é urgente não se destaca.
