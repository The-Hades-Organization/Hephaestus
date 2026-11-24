# Conceito 5 · Console denso

**Tese.** Para quem opera todo dia: uma tabela mestre-detalhe com todas as colunas (estado, release, instâncias, memória, CPU, sparklines, health, porta, domínio, banco, desde), uma barra de comando (`/` filtra, `j`/`k` navega, `Enter` abre) e uma gaveta lateral com abas (Resumo, Logs, Env, Releases, Domínio, Banco, Auditoria). O incidente vira "modo crise": faixa vermelha com as ações e a gaveta aberta.

**Mapa (dado → lugar).**
| Dado | Onde fica |
|---|---|
| Tudo de uma app em uma linha | tabela mestre |
| Detalhe e ações | gaveta, por aba |
| Hosts | tabela comparativa (uma linha por host) |
| Auditoria | aba da gaveta e tabela do incidente |
| Bancos, Acessos, Sistema | header |

**Pontos fortes.** Mais informação por tela e menos cliques. Atalhos de teclado aceleram o uso diário. Troca de app sem perder o contexto.

**Riscos.** Densidade ruim para leitura casual e para o celular (as colunas secundárias somem; o detalhe vira empilhado). Os atalhos são só desenhados no mock, não funcionam. Pede cuidado com foco e leitor de tela.

**Custo.** Médio. Tabela e gaveta em askama; abas por htmx; atalhos exigem um pouco de JS (a v2 evita JS próprio, então é uma decisão a tomar). Fonte Geist Mono já é servida.

**Header escuro.** Igual aos anteriores: filete de 1 px, faixa laranja de 6 px e degrau de luminosidade.
