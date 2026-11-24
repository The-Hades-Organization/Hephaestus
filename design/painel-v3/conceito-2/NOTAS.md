# Conceito 2 · Linha do tempo (refinado)

Crítica que originou esta rodada: `CRITICA.md`. Capturas antes e depois: `capturas/` (`*-antes.png` são as da rodada anterior). Gerador: `../_fonte/c2.py`; o mock é `index.html` mais `c2.js`.

**Tese.** O tempo é o eixo. A Frota é uma régua com uma raia por app: a cor da raia diz o estado, os símbolos dizem o que aconteceu. A pergunta "por que reiniciou?" vira "o que mudou antes desse ponto?", e a tela do app responde com estado, memória e CPU na mesma régua.

**O que o olho vê primeiro.**
| Tela | Primeiro | Depois | Por último |
|---|---|---|---|
| Frota | a frase do que exige atenção e a raia vermelha | símbolos de evento, pílulas | histórico; "Agora" e "Próximos" |
| App | pílula, frase da causa e a raia de estado | memória e CPU sob a mesma régua | abas, histórico, caixas laterais |
| Hosts | RAM de cada host com os eventos acima | CPU | fatos do host |
| Incidente | a raia da janela de 15 min | memória e saúde | causa em três passos, logs, ações |

**Mapa (dado → lugar).**
| Dado | Onde fica |
|---|---|
| Estado | faixa da raia: verde fino (no ar), vermelho alto (fora), listrado (reiniciando), cinza fio (parada); fio laranja sob a faixa para memória acima de 80% |
| Deploy, ambiente, backup, parada, alerta, falha, reinício | símbolo desenhado + rótulo na faixa de eventos; detalhe ao passar o mouse, focar ou tocar; agrupados quando a menos de 22 px |
| Memória, CPU, saúde | curvas sob a mesma régua, com linhas verticais na falha e no deploy |
| Versão, ambiente, domínio, banco | aba "Versões e ambiente" e caixas laterais do app |
| Bancos, Acessos, Sistema | header (fora do mock) |
| Hosts | uma régua para os dois; por host: eventos, RAM, CPU, fatos |

**Decisões desta rodada.**
- Verde suave para "no ar" e vermelho cheio para falha, sempre com pílula (palavra e forma) ao lado: a cor não carrega o estado sozinha.
- Três colunas fixas (nome 168 px, régua, estado 132 px, 28 px entre elas). Rótulos, marcas do eixo e grade saem da mesma lista de horas.
- Abas sublinhadas navegam; "Mostrar:" filtra o histórico. Métricas saiu das abas porque está na régua.
- Texto do evento em português simples; o termo técnico fica na linha de detalhe em mono.
- Histórico do app só tem eventos do app.

**Celular: 24 h de verdade.** Escolhi raias empilhadas (nome e estado em cima, régua em largura total) com janela de 6 h por padrão e seletor 6 h / 24 h. Motivo: em 358 px, 24 h dão 15 px por hora, uma falha de 8 minutos mede 2 px e três eventos na mesma hora não se separam. Em 6 h são 60 px por hora e os símbolos se leem. A janela de 24 h continua no celular com marcadores agrupados em contagem. Rolagem horizontal foi descartada: esconde o "agora", que é o ponto mais importante, e briga com a rolagem da página. O detalhe do marcador abre num painel fixo acima da navegação inferior, para não sair da tela.

**Custo de implementar.**
- Cabe em askama + htmx + SVG do servidor, sem JS além de htmx. A régua, as faixas, os símbolos e a grade são HTML/SVG gerado no servidor (`chart.rs` ganha a régua e o agrupamento). O agrupamento por proximidade (22 px) é calculado no servidor com a largura da janela escolhida.
- Troca de janela (6 h / 24 h) e filtro do histórico: htmx `hx-get` trocando o bloco; o mock usa `c2.js` só para simular.
- O detalhe ao passar o mouse funciona em CSS (`:hover`, `:focus-within`). **Exigiria JS** o toque no celular: o mock alterna uma classe ao tocar; sem JS, use `<details>` por marcador (abre com toque, sem fechar os outros) ou um link para o evento no histórico. O painel fixo do celular também depende de a classe aberta.
- A largura da régua em pixels não é conhecida no servidor: as duas larguras (desktop e celular) são entregues como duas variantes com CSS, como no mock; ou, mais barato, uma só variante com o agrupamento calculado para a largura mais estreita.
- Dados: eventos por janela (trilha mais eventos do systemd), saúde e memória por 24 h com retenção explícita no SQLite (série de 10 em 10 min = 144 pontos por app e métrica), sem cache sem teto.

**Riscos.** Densidade com muitas apps (a régua cresce uma raia por app; 5 cabem, 20 pedem agrupar por host). Estado atual depende da pílula e da cor ao mesmo tempo.

**Header escuro.** Igual ao conceito 1: filete de 1 px, faixa laranja e degrau de luminosidade.
