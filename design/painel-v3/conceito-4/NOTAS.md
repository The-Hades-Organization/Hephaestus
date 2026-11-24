# Conceito 4 · Mapa por host

**Tese.** Cada host é uma pilha: entrada (Caddy), apps (systemd) e dados (Postgres). A Frota mostra essa corrente por app, em três colunas ligadas por linhas. Uma falha aparece como elo quebrado (linha tracejada vermelha com ✕). A tela do App é a mesma corrente em vertical, com uma seção por camada.

**Mapa (dado → lugar).**
| Dado | Onde fica |
|---|---|
| Domínio, TLS, cabeçalhos, aliases | camada Entrada |
| Estado, instâncias, release, env, logs, medidas | camada App |
| Banco, backup, restore | camada Dados |
| RAM, disco, CPU, daemon, uptime | faixa de vitais do host |
| Hosts | mesma pilha, lado a lado |
| Bancos, Auditoria, Acessos, Sistema | header; a auditoria da app entra no incidente |

**Pontos fortes.** O modelo mental bate com a infraestrutura real. Mostra onde a corrente quebrou (rota ok, app caída, banco íntegro). Banco e domínio deixam de ficar longe da app.

**Riscos.** Apps sem banco ou sem domínio deixam lacunas visíveis. Com muitas apps a tela fica longa. No celular a corrente vira coluna vertical (domínio, app, banco).

**Custo.** Médio. Layout em grid e linhas em CSS; sem SVG novo. Exige juntar domínio, app e banco por app numa consulta só.

**Header escuro.** Igual aos anteriores: filete de 1 px, faixa laranja de 6 px e degrau de luminosidade.
