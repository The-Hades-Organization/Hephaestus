# Conceito 1 · Triagem

**Tese.** A Frota responde primeiro "preciso fazer algo?". As apps se agrupam por urgência (Precisa de você, Em movimento, Atenção, Tudo certo), não por nome. A tela do App abre em "Agora" e deixa Dados e Mudar em abas à parte. O incidente é a mesma triagem com uma app só.

**Mapa (dado → lugar).**
| Dado | Onde fica |
|---|---|
| Estado, alerta, último evento | faixa de urgência da Frota e aba Agora do App |
| Logs, health, memória, CPU | aba Agora (curto) e tela de incidente (completo) |
| Release, env, domínio, cabeçalhos, escala | aba Mudar |
| Banco, backup, auditoria da app | aba Dados |
| Bancos, Auditoria, Acessos, Sistema | seguem no header; cada app aponta para a fatia dela |
| Hosts | cartão por host com resumo de atenção |

**Pontos fortes.** Responde "algo caiu?" sem abrir nada. Três abas no lugar de nove. Incidente nasce da mesma estrutura.

**Riscos.** Frota perde a visão alfabética estável (a ordem muda com o estado). Quem só quer navegar precisa de um atalho para a lista simples.

**Custo (askama + htmx + CSS, SVG no servidor).** Baixo a médio. Os dados já existem; falta a regra de classificação de urgência no servidor e uma rota de incidente. Sem JS novo além das abas por htmx.

**Header escuro.** Separa-se por filete de 1 px, pela faixa laranja de 6 px e por ser um degrau mais claro que o fundo (#1E1512 sobre #110C0A).
