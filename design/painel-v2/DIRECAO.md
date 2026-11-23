# Painel v2: diagnóstico e direção (fase 1)

Modo: **Operate**. Método: crítica e auditoria numa só sessão, sem subagentes isolados (⚠️ DEGRADED: single-context;
o harness desta sessão não autoriza spawn). O detector do impeccable sobre `crates/painel/templates` voltou limpo
(`[]`): os problemas abaixo são de produto e de leitura de dados, que o detector não pega. Capturas do painel atual
(modo `panel_demo`, desktop 1440 e celular 390) em `.design-sync-reports/v1/`; dos mocks em `.design-sync-reports/mock-*.png`.

## 1. O que a v1 acerta e o que erra

**Mantém:** identidade figura negra (terracota, verniz, argila), Marcellus/Figtree/Geist Mono, pílulas com forma além da
cor, friso da auditoria, alvos de 44 px, foco visível. É reconhecível e não pesa.

**Erra (ordenado por impacto):**

| # | Sev. | Problema | Evidência |
|---|---|---|---|
| 1 | P1 | A Frota mostra estado e **uma** barra de memória. Sem tendência, sem CPU, sem health, sem domínio, sem banco, sem último deploy. É o que o dono chamou de "dados difíceis de visualizar". | `frota-desk.png` |
| 2 | P1 | O painel cobre 7 de ~25 operações da API. Banco, aliases, criar/remover app, grants, host, recusas do MCP e deploy não têm tela: a sensação de "não tem recurso nenhum". | mapa na seção 2 |
| 3 | P1 | Os gráficos de métricas não têm eixo, valor nem hora: uma linha achatada no fundo do quadro (memória de 41 MB num teto de 256 MB) e uma CPU em serrilhado sem escala. Não respondem "quanto?" nem "quando?". | `metricas-desk.png` |
| 4 | P2 | Valores crus de máquina: `2026-11-22T14:02:00Z` em "Ativo desde" (num app **parado**, onde nem faz sentido), na auditoria e em releases. "Memória indisponível" sem dizer por quê. | `app-falha-desk.png`, `auditoria-cel.png` |
| 5 | P2 | Falha e parada se confundem: a Frota chama de "Parada" uma unidade em `failed`; o foco diz "parou", o estado é falha. O vocabulário muda entre telas. | `frota-desk.png` |
| 6 | P2 | Navegação de 2 itens (Frota, Auditoria) e "Sair" ocupando 1 de 3 abas no celular. A app tem 5 abas, mas Domínio fica escondido sob a Visão e não há "voltar à Frota" além do logo. | `frota-cel.png` |
| 7 | P2 | A tela da app é uma `dl` de 9 linhas sem hierarquia: porta e usuário Linux pesam o mesmo que estado e reinícios. Falta o que importa operar: release, domínio, banco, último deploy. | `app-falha-desk.png` |
| 8 | P3 | Botão destrutivo só com `hx-confirm` do navegador (sem digitar o nome); a API exige `confirm` por nome em remover app e restore. | `app.html`, API |
| 9 | P3 | Host (RAM, disco) só aparece como texto miúdo no cabeçalho do desktop; sem saúde do daemon, Caddy, Postgres. | `frota-desk.png` |

Heurísticas (Nielsen, 10 de 10 aplicáveis): visibilidade do estado 2, correspondência com o real 3, controle 2,
consistência 3, prevenção de erro 2, reconhecimento 2, eficiência 1 (sem filtro de frota, sem atalhos, sem ação em
lote), minimalismo 3, recuperação de erro 3, ajuda 1. **22/40 (aceitável)**. Personas: *Alex* (operador rápido) não
acha nada além de reiniciar; *Sam* (teclado e leitor de tela) está bem servido nos controles, mas os gráficos SVG não
têm nome acessível e "Parada" × "Falhou" só se distingue por texto solto.

## 2. Mapa de cobertura: API × painel hoje

| Recurso (rota) | Painel v1 | Painel v2 |
|---|---|---|
| Listar apps `GET /v1/apps` | Frota (estado, release, memória) | Frota com tendências, health, domínio, banco |
| Criar app `POST /v1/apps` | não | **Nova app** (nome, porta, memória, CPU) |
| Remover app `DELETE /v1/apps/{n}` (confirm por nome) | não | Aba **Perigo**, confirmação por nome |
| Ver app `GET /v1/apps/{n}` | Visão (`dl` crua) | Visão com resumo e atalhos |
| Start/stop/restart `POST .../{action}` | sim | sim, no cabeçalho da app e no foco da Frota |
| Logs `GET .../logs` (+ follow) | sim (SSE) | sim, com filtro por nível/texto na página carregada |
| Métricas `GET .../metrics` | gráficos sem escala | gráficos com eixo, valor atual, pico e limite; sparklines na Frota |
| Releases `GET .../releases` | lista | lista + **upload de binário** (deploy) |
| Rollback `POST .../rollback` | sim | sim, com confirmação por versão |
| Env `GET/PUT .../env` | sim | sim, mantém "valor nunca volta" |
| Domínio `PUT/DELETE .../domain` | campo na Visão | aba **Domínio** (certificado/Caddy quando houver dado) |
| Aliases `POST/DELETE .../aliases` | não | aba **Domínio** |
| Banco `GET/POST .../database` | não | aba **Banco**: provisionar, tamanho, último backup |
| Backups `GET/POST .../database/backups` | não | aba **Banco**: lista e "Fazer backup agora" |
| Restore `POST .../database/restore` (confirm) | não | aba **Banco**: diálogo, digitar o nome do app |
| Auditoria `GET /v1/audit` | sim (filtro só na página) | sim, com filtro de ator/ação e traço por origem (CLI, MCP, painel) |
| Verificar cadeia `GET /v1/audit/verify` | selo | selo + motivo + ponto da quebra no friso |
| Grants/papéis `GET/POST /v1/grants` | não | tela **Acessos** (leitura; mudança por governança) |
| Quem sou `GET /v1/whoami` | não | cabeçalho e **Acessos** |
| Saúde `GET /v1/health` | não | faixa **Sistema** na Frota e tela **Sistema** |
| Recusas do MCP `POST /v1/mcp/refusals` | só dentro da auditoria | filtro "recusas do MCP" em **Acessos** (sem rota de leitura nova: vêm da auditoria) |
| Host, runtimes, data dir | só texto de RAM/disco | tela **Sistema** |

Leitura que falta na API e que a v2 pede (aditivo, com teste e docs, fase 2): (a) resumo de métricas de **todas** as apps
em uma chamada, ao invés de N; (b) saúde do host (CPU, carga, uptime, runtimes e data dir) para a tela Sistema; (c) estado
do Caddy e do Postgres; (d) data do último deploy por app (hoje sai de `releases`, N consultas).

## 3. Arquitetura de informação

Global (cabeçalho, 5 itens; no celular, barra inferior de 5 com ícone e rótulo, "Sair" sobe para o cabeçalho):
**Frota** · **Bancos** (todos os bancos e backups numa lista) · **Auditoria** · **Acessos** (quem sou, papéis, grants,
recusas do MCP) · **Sistema** (host, daemon, Caddy, Postgres, runtimes, data dir, deploy global).

Por app (abas, rolagem horizontal no celular): **Visão** · **Logs** · **Releases** (e deploy) · **Ambiente** · **Domínio**
· **Banco** · **Perigo** (remover). Migalha `Frota / app` em toda tela de app. Mesmas palavras da CLI e do MCP.

Regra de estado (vale em toda tela): *Ativa*, *Reiniciando*, *Parada* (desejada) e *Falhou* (inesperada) são quatro
estados com forma própria; `failed` nunca aparece como "Parada".

## 4. Frota redesenhada

Mock: `frota-desktop.html` e `frota-celular.html`. De cima para baixo: título com a contagem do que importa ("1 falhou ·
1 reiniciando · 1 perto do limite") e **Nova app**; faixa de saúde (host, RAM, disco com barra, daemon, Caddy/Postgres,
cadeia); filtros (Todas, Com problema, Paradas); uma linha por app com estado, release e quando entrou, **sparkline de
memória** (24 h, com o limite tracejado e o valor "41 MB de 256"), **sparkline de CPU**, **tira de health** (24 marcas,
verde/vermelho/cinza, com o tempo no ar ou o horário da queda), domínio e banco. App com problema ganha filete lateral
e a frase do que houve, com o link para os logs. Sem painel de foco no desktop (a linha já diz o que houve); no celular o
foco volta no topo com a ação primária. Sparklines e tiras são SVG gerado no servidor (`chart.rs`), com `role="img"` e
`aria-label` com o valor atual; sem JavaScript. Ordem: falha, reiniciando, perto do limite, ativas, paradas.

Segundo mock, `app-banco.html`: a aba **Banco** com tamanho, último e próximo backup, retenção, lista de backups e o
diálogo de restore que só habilita com o nome do app (o mesmo `confirm` da API). Ele fixa o padrão de ação destrutiva
da v2 (remover app, restore, rollback).

## 5. Restrições e custo

askama + htmx + CSS à mão; sem build de Node nem biblioteca de gráfico. Folha atual de 14 KB deve ficar abaixo de 30 KB.
Resumo de métricas com teto: 24 h × 1 ponto por 48 min = 30 pontos por app, calculado sob demanda, sem cache em memória.
O daemon segue em `MemoryMax=64M`. Tema escuro continua fora (contraste ao ar livre).

## 6. Fase 2, em ordem

1. Cabeçalho e navegação novos; estados *Falhou* × *Parada*; datas legíveis.
2. Frota nova + resumo de métricas de todas as apps (API aditiva).
3. Aba Banco (provisionar, backup, restore) e Domínio/aliases.
4. Nova app, Perigo (remover), upload de deploy.
5. Sistema e Acessos.
6. Estados vazio, carregando, erro e sem permissão por tela; capturas finais de cada tela.
