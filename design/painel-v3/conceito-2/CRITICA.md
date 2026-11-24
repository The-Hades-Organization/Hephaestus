# Crítica do conceito 2 (Linha do tempo)

Modo: Operate (o dono confere o estado e age). Base: PRODUCT.md e DESIGN.md. Alvo: `conceito-2/index.html` na versão de `5f782dd`, avaliado nas capturas `*-antes` desta pasta. A avaliação do dono: "várias coisas desalinhadas, de difícil leitura e de difícil entendimento".

Veredito: a tese (tempo como eixo) serve ao produto, mas a execução esconde a resposta. O olho vê cinco barras pretas iguais, a única coisa vermelha tem 8 px, e os marcadores só se entendem com a legenda. A ordem de severidade abaixo.

## Achados

Cada achado cita a tela, a captura e a correção aplicada no mock novo. Capturas: `capturas/<tela>-<dispositivo>-<tema>-antes.png`.

### Críticos (impedem ler o estado)

| # | Achado | Tela · captura | Correção |
|---|---|---|---|
| 1 | **Preto quer dizer "desligado", e é a cor de "no ar".** Cinco raias de mesma cor e altura; a falha é um quadrado de 14 px. Sem a legenda não dá para saber o que é bom e o que é ruim. | Frota · `frota-desk-claro-antes` | "No ar" vira verde suave e fino (12 px). Falha é vermelho cheio e mais alto (24 px) e a raia inteira ganha fundo avermelhado. Reiniciando é faixa listrada com contorno. Parada é um fio cinza. Estado nunca depende só da cor: a pílula à direita traz a palavra e a forma. |
| 2 | **"Reiniciando" só existe como um quadradinho de contorno** no fim da raia da relay. | Frota · `frota-desk-claro-antes` | Faixa listrada própria, mais a frase "reiniciando há 20 s" no subtítulo do nome. |
| 3 | **Marcadores D, B, E, P** são letras itálicas de 8 a 10 px sobre a barra. Não se leem e não se entende o que são. | Frota, App · `*-desk-claro-antes` | Formas desenhadas (triângulo deploy, anel backup, quadrado ambiente, quadrado cheio parada, losango falha) com rótulo de 12 px ao lado quando cabe. Detalhe ao passar o mouse, focar ou tocar. Marcadores a menos de 30 px se agrupam num marcador com contagem. |
| 4 | **Texto dos eventos em jargão**: "azul/verde caiu para reinício: sem URL de saúde", "pool do Postgres recusou conexão", "saída 101". | Frota, App, Incidente | A frase principal diz o que aconteceu e o que importa; o termo técnico vai para a linha de detalhe em mono, menor. |
| 5 | **A lista de eventos do cutebook mostra eventos de relay, assessor e ledger.** A tela do app não é do app. | App · `app-desk-claro-antes` | Só entram eventos em que a app participa (o backup que cobre cutebook entra com os três nomes). |

### Altos (alinhamento e estrutura)

| # | Achado | Tela · captura | Correção |
|---|---|---|---|
| 6 | **Eixo das horas desalinhado com as divisões.** A grade é de 4 em 4 h a partir da esquerda e os rótulos caem em outras posições (a janela termina às 14:10). | Frota, App · `*-desk-claro-antes` | Rótulos, marcas do eixo e linhas da grade vêm da mesma lista de instantes, em horas cheias; a meia-noite ganha a palavra "hoje". |
| 7 | **A linha vermelha de "agora" encosta nas pílulas** e as pílulas têm larguras diferentes, fora de coluna. | Frota · `frota-desk-claro-antes` | Três colunas fixas (nome 168 px, régua, estado 132 px) com 28 px entre elas; a pílula ocupa a coluna inteira. |
| 8 | **O rótulo "app" fica solto acima dos nomes.** | Frota, App | Removido; a coluna do nome já diz o que é. |
| 9 | **Na tela do app a raia repete "cutebook"** (título, breadcrumb e coluna de nome). | App · `app-desk-claro-antes` | A raia do app não tem coluna de nome; o rótulo da coluna passa a nomear a série (estado, memória, CPU). |
| 10 | **Duas fileiras de chips parecidas**: "Tudo / Métricas / Logs / Estado atual" e "Tudo / Estado / Deploys / Ambiente / Banco". Não se sabe o que navega e o que filtra. | App · `app-desk-claro-antes` | Navegação vira abas sublinhadas (Histórico, Logs, Versões e ambiente). O filtro vira uma linha discreta "Mostrar:" dentro do Histórico, com outro desenho. Métricas saiu das abas: está na régua. |
| 11 | **Falta a causa: memória e CPU junto da raia.** A pergunta "por que reiniciou?" precisa ver a memória subir antes da queda. | App, Incidente | Duas réguas sob o estado, na mesma escala de tempo, com linhas verticais nos deploys e na falha. |
| 12 | **Placeholders "#—"** na lista. | App · `app-desk-claro-antes` | Todo evento da trilha tem número; o que vem do systemd e não tem entrada na trilha não mostra número. |
| 13 | **Legenda mistura cores e letras** em uma linha só. | Frota | Duas linhas rotuladas: "Estado" com amostras das faixas, "Eventos" com os mesmos símbolos desenhados do mapa. |

### Médios

| # | Achado | Correção |
|---|---|---|
| 14 | **"Agora" e "Próximos" competem com a linha do tempo** (mesmo peso de título e filete de 3 px). | Frota: a régua vem primeiro, com a frase do que exige atenção; "Agora" e "Próximos" ficam numa coluna secundária com título pequeno e filete fino. App: o olho vai para o estado e para a memória; as caixas laterais ficam abaixo na ordem de leitura. |
| 15 | **Mesmo marcador, formas diferentes**: o histórico usa círculos e a régua usa letras. | O histórico usa os mesmos símbolos da régua. |
| 16 | **Hosts**: as réguas dos hosts não têm eventos; a barra de 100 % não diz nada. | Um eixo só no topo; por host, uma linha de eventos, RAM e CPU na mesma régua. |
| 17 | **Incidente**: as quatro marcas numeradas e o "health" não se explicam. | Marcas de reinício com número e detalhe, linha de saúde a cada minuto, causa em três passos com frase simples e o termo técnico em detalhe. |

### Celular

| # | Achado | Correção |
|---|---|---|
| 18 | **A régua só encolhe**: 24 h em 358 px dão 15 px por hora, uma falha de 8 minutos mede 2 px e os rótulos se sobrepõem. A captura `frota-cel-claro-antes` mostra a falha invisível. | Decisão: raias empilhadas (nome e estado em cima, régua em largura total embaixo) e janela de 6 h por padrão (60 px por hora), com seletor 6 h / 24 h. A de 24 h no celular mostra o panorama com marcadores agrupados. Justificativa em NOTAS.md. |
| 19 | **Alvos de toque** abaixo de 44 px nas letras dos marcadores. | O botão do marcador tem 28 px de altura e o detalhe abre num painel fixo acima da navegação inferior. |

## O que já funciona e fica

Tese do tempo como eixo; ordem de severidade das raias; pílula com palavra e forma; cabeçalho e tokens de v2; feed cronológico com data; ações do app no topo.

## Pontos que dependem do dono

- Janela padrão no celular (6 h) é decisão de design; ver `questions.md`.
