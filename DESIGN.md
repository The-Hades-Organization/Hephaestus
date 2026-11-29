# Design do painel Hephaestus

Derivado do painel construído (`crates/painel/assets/input.css` e `crates/painel/templates/`), não das intenções.
Direção: figura negra (cerâmica grega de figuras negras). Contrato em
`.impeccable/surfaces/crates-painel-templates-frota-html.md`; esboços em `design/frota-desktop.html` e
`design/frota-celular.html`.

## Tese

A frota é uma lista de figuras negras sobre barro. A trilha de auditoria corre como um meandro grego contínuo e só se
interrompe onde a cadeia de hash quebra. Sem cartões, sem tema escuro, sem verde como cor de marca.

## Cores

| Token | Valor | Uso |
|---|---|---|
| `terracota` | `#C25B32` | cabeçalho, linha de cima de cada evento do friso |
| `verniz` | `#17110E` | texto, pílula de estado, botão primário, friso, filete do cabeçalho |
| `argila` | `#ECD3BA` | chão da página |
| `barro` | `#7A4A2C` | texto secundário, rótulos de `dl`, sublinhado de link |
| `regua` | `#CFAF90` | réguas finas entre linhas, pílula "parado" |
| `verde` | `#2F6B4F` | ponto da pílula "ativa", marcador de cadeia íntegra |
| `erro` | `#9E1F14` | pílula de falha, avisos, botão destrutivo |

Fora da paleta, no friso: `#C9AE93` (texto apagado sobre verniz) e `#FFB3A8` (evento com falha, com losango).
Erro nunca vai sozinho: leva losango e palavra (`[role="alert"]::before`, pílula `.pill-err`). Estado não depende de
cor. Foco de teclado: contorno de 3 px em verniz.

## Tipografia

Mesma família do painel do Hades, embutida no binário (woff2, `/assets/fonts/`), sem CDN: **Marcellus** (títulos, marca e
números de destaque, como o código da página de erro), **Figtree** no corpo e **Geist Mono** no código e nos logs. Marcellus tem
um peso só (400): a hierarquia vem do tamanho, da caixa alta e do espaçamento, não de peso 800. Marca em 22 px com `.16em`,
caixa alta; título de página 34 px (24 px no celular); títulos de seção 22 px; só o título do friso fica em caixa alta
(`.06em`). Rótulos (colunas da lista, faixa do host, `dt`) vão em caixa normal, 13 px, em barro. Corpo 14 a 16 px em
Figtree, texto miúdo nunca abaixo de 12 px (exceção: a etiqueta "dados de exemplo" no celular, 11 px); peso 600 para
nomes de app, botões e o item ativo, 500 para valores, rótulos e pílulas, 400 para texto corrido; números tabulares nas
listas e no friso.

## Forma e espaço

- Pílulas, botões, abas e campos são totalmente arredondados. Alvos de toque com no mínimo 44 px (`min-h-11`).
- Listas usam régua de 1 px em `regua`; a lista da Frota, os hosts, o painel de foco e o estado vazio abrem com régua
  de 1 px em verniz. Nada de caixas, fundos ou barras laterais ao redor de linha, aviso ou bloco.
- Nenhum bloco de conteúdo tem fundo próprio. `argila-2` só marca o item ativo de filtro, aba e janela de tempo e o
  `hover` do botão secundário.
- Preto cheio (verniz) fica para a ação principal da tela e a pílula de falha é a única pílula cheia.
- Conteúdo com 16 px de margem no celular e 40 px a partir de `sm`, largura máxima de 100 rem.
- O friso fica sempre no fim da página (corpo em coluna, `main` cresce), de borda a borda.

## Componentes

- **Cabeçalho** (`.cab`): fundo verniz de 64 px (56 px no celular), filete terracota de 3 px, marca com vaso,
  navegação em texto `claro` com alvos de 44 px; a ativa (`aria-current`) ganha fundo translúcido e texto argila, sem
  laranja cheio. A linha do host some quando a página já mostra a faixa do host (`body:has(.strip)`). No modo demo,
  a etiqueta "dados de exemplo" fica no cabeçalho, ao lado da marca (sob ela no celular). Abaixo de 720 px a navegação
  vira barra inferior fixa de 64 px com ícones de traço único.
- **Pílula de estado** (`.pill`): só a falha é cheia (erro, losango branco, palavra). Ativa é ponto verde e palavra,
  parada é quadrado vazado em barro, reiniciando é anel vazado em verniz, todas sem fundo. Estado sempre com forma e
  palavra, nunca só cor.
- **Linha de app** (`.app`): nome, release, estado com o "desde quando" logo abaixo da pílula, memória, CPU, saúde e
  domínio. "Saudável" e o glifo de saúde só aparecem quando a saúde não está ok (nas linhas saudáveis ficam para leitor
  de tela). "Último evento" só aparece em linha com problema e sem alerta. Sparkline de CPU em barro, limite em
  tracejado `claro`; vermelho fica para erro. No celular vira nome e estado na primeira linha, release e memória na
  segunda.
- **Painel de foco** (`.foco`): a app com problema, resumo, `dl` de fatos e ações (Reiniciar primária, Ver logs,
  Releases), sem fundo, abrindo com régua de verniz. No celular vem antes da lista.
- **Friso** (`.friso`): faixa de verniz com o meandro (SVG repetido, 16 px, traço em `terracota-2`) e os seis últimos
  registros numerados, cada um ligado ao detalhe, sem filete por registro. Cadeia quebrada: o meandro é cortado por
  máscara no ponto da quebra (`.meandro-quebrado`, `--corte`) e o evento com falha ganha losango e a cor de erro. No
  celular fica só o último registro, no fim da página (não é mais fixo sobre a lista).
- **Filtros, abas e janelas de tempo** (`.filtros`, `.tabs`, `.ranges`): texto em barro sem contorno; o ativo ganha
  fundo `argila-2`, texto verniz e peso 600.
- **Botões** (`.btn`): contorno de 1 px; `.btn-pri` em verniz cheio, um por tela. Na visão de uma app que falhou,
  Reiniciar é o primário e Iniciar o secundário. Na Frota, "Nova app" é secundário.
- **Visão da app**: resumo e ações no topo, eventos logo depois, e a configuração (Escala, Estratégia de deploy, Opções
  de deploy, Limites, Domínio e aliases, Cabeçalhos de resposta, Zona de perigo) em dobras `<details class="dobra">`
  fechadas, cada uma com o valor atual no `summary`. A Zona de perigo leva o título em erro.
- **Avisos** (`.notice`, `.banner`): texto sem caixa, fundo nem barra lateral, até 75ch; o banner mantém losango e
  palavra. **Mensagem de erro do htmx** (`#msg`, região `aria-live`).
- **Login e erro** (`.cartao`): coluna de 400 px sem cartão nem fundo; o código da página de erro em Marcellus 56 px,
  em barro.
- **Hosts**: o host já em uso diz "Em uso neste painel" no lugar do botão "Usar".
- **Gráficos** de métricas (SVG gerado no servidor, `.chart`; CPU em `terracota-2`, limite em tracejado de barro),
  **caixa de logs** (`.log-box`, verniz sobre argila, SSE pelo htmx).

## Estados cobertos

Tudo de pé; app parada (reinícios, código de saída); reiniciando; sem apps (primeiro uso); systemd inalcançável
(`.banner`); cadeia de auditoria quebrada; unidade sem systemd e funções ainda não ligadas ("indisponível nesta
versão"). Login com erro, bloqueio por excesso de tentativas e sessão expirada voltam à tela de entrada.

## Interação

HTML no servidor com htmx; nenhum JavaScript de aplicação. Login é formulário comum (303 para `/`). Ações de estado
mandam `x-csrf-token` pelo `hx-headers` do corpo; erros caem em `#msg`. Reiniciar pede confirmação. Sem animação:
Operate, e o contraste ao sol manda.

## Ajustes de revisão (24/11/2026)

A folha em uso tem a paleta `#FF5B14` (terracota), `#1E1512` (verniz), `#FBF8F4` (argila), `#6A4535` (barro),
`#C4161C` (erro) e `#0A7A51` (verde, escurecido para dar 4,5:1 nos glifos); a tabela de cores acima é do esboço
original. Campos e `select` seguem a mesma forma (pílula, 1 px em barro, 44 px, placeholder em barro); o seletor de host
é pílula de 40 px com contorno translúcido sobre o cabeçalho. As abas por app ficam numa linha com
rolagem horizontal. A barra inferior do celular divide o espaço pelo número de itens (cinco ou seis com Hosts).
Tela de Hosts mostra o estado em pílula (Alcançável, Indisponível), como a Frota.

## Decisões abertas

- Tema escuro noturno: não decidido; o claro fica pelo contraste ao ar livre.
- Host com RAM e disco no cabeçalho (esboço): o painel ainda não recebe esses dados do núcleo, então o cabeçalho
  mostra só "Sair".
- Ícones: conjunto próprio em traço único ainda por desenhar; hoje há dois (Frota, Auditoria) na barra do celular.
- Telas de Deploys, Logs e Acessos do esboço: Logs e Releases existem por app; a visão global fica para depois.
- Meandro quebrado: o motivo (`tampered`, `broken_link`, `gap`...) aparece no texto do friso, sem desenho próprio para o
  elo partido.

## Proveniência

Nenhum raster no painel: marca e meandro são SVG embutido no CSS e no template; fontes são woff2 de Marcellus, Figtree e Geist Mono
(OFL, as mesmas do painel do Hades) servidas pelo binário.
