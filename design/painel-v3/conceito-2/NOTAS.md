# Conceito 2 · Linha do tempo

**Tese.** O tempo é o eixo. A Frota é uma régua de 24 h com uma raia por app, e eventos (deploy, queda, backup, mudança de env) caem na raia certa. A pergunta "por que reiniciou?" vira "o que aconteceu antes desse ponto?". O incidente amplia a janela em volta da queda.

**Mapa (dado → lugar).**
| Dado | Onde fica |
|---|---|
| Health, estado | raia da app, em blocos de tempo |
| Deploy, env, backup, auditoria | marcas na raia e na lista cronológica |
| Memória e CPU | curvas sob a mesma régua |
| Release, env atual, domínio | painel lateral da app, em "agora" |
| Bancos, Acessos, Sistema | header, com a mesma régua onde houver série |
| Hosts | duas réguas alinhadas na mesma janela |

**Pontos fortes.** Causa e efeito ficam lado a lado. Comparar hosts no mesmo intervalo é natural. A auditoria deixa de ser uma tela distante.

**Riscos.** Densidade alta no celular (a régua vira rolagem horizontal ou lista). Estado atual fica menos óbvio que em uma lista de pílulas. Exige retenção de eventos e health por 24 h ou mais, com teto no SQLite.

**Custo.** Médio a alto. SVG da régua gerado no servidor (cabe em `chart.rs`), consulta de eventos por janela e a agregação por app. htmx só para trocar a janela.

**Header escuro.** Igual ao conceito 1: filete de 1 px, faixa laranja e degrau de luminosidade.
