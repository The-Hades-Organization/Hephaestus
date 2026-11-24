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
| `verde-claro` | `#6FBF8F` | só o ponto da pílula "ativa" |
| `verde` | `#2F6B4F` | só o marcador de cadeia íntegra |
| `erro` | `#9E1F14` | pílula de falha, avisos, botão destrutivo |

Fora da paleta, no friso: `#C9AE93` (texto apagado sobre verniz), `#E0554A` e `#FFB3A8` (evento com falha).
Erro nunca vai sozinho: leva losango e palavra (`[role="alert"]::before`, pílula `.pill-err`). Estado não depende de
cor. Foco de teclado: contorno de 3 px em verniz.

## Tipografia

Mesma família do painel do Hades, embutida no binário (woff2, `/assets/fonts/`), sem CDN: **Marcellus** (títulos, marca e
números de destaque, como o código da página de erro), **Figtree** no corpo e **Geist Mono** no código e nos logs. Marcellus tem
um peso só (400): a hierarquia vem do tamanho, da caixa alta e do espaçamento, não de peso 800. Marca em 26 px com `.16em`,
caixa alta; título de página 34 px (24 px no celular); títulos de seção 22 px; o friso e as colunas do celular em caixa alta
com `.06em`/`.12em`. Corpo 14 a 16 px em Figtree; peso 700 para nomes de app e botões, 600 para links e valores, 400 para
texto corrido; números tabulares nas listas e no friso.

## Forma e espaço

- Pílulas, botões, abas e campos são totalmente arredondados. Alvos de toque com no mínimo 44 px (`min-h-11`).
- Listas usam régua de 1 px em `regua`; a lista da Frota abre com régua de 2 px em verniz. Nada de caixas ao redor.
- O painel de foco é o único bloco com fundo próprio (`regua` a 40%).
- Conteúdo com 16 px de margem no celular e 40 px a partir de `sm`, largura máxima de 100 rem.
- O friso fica sempre no fim da página (corpo em coluna, `main` cresce), de borda a borda.

## Componentes

- **Cabeçalho** (`.cab`): fundo terracota, filete de verniz de 6 px, marca com vaso, navegação em pílulas (a ativa em
  verniz, via `aria-current`). Abaixo de 40 rem a navegação vira barra inferior fixa de 64 px com ícones de traço único.
- **Pílula de estado** (`.pill`): ativa (verniz, ponto verde), falha (erro, losango branco), reiniciando (contorno de
  verniz, anel vazio), parado (`regua`, ponto de barro).
- **Linha de app** (`.app-row`): nome, release, pílula, detalhe (barra de memória em escala comum + valor). No celular
  vira nome e pílula na primeira linha, release e detalhe na segunda.
- **Painel de foco** (`.foco`): a app com problema, resumo, `dl` de fatos e ações (Reiniciar primária, Ver logs,
  Releases). No celular vem antes da lista.
- **Friso** (`.friso`): faixa de verniz com o meandro (SVG repetido) e os seis últimos registros numerados, cada um
  ligado ao detalhe. Cadeia quebrada: o meandro é cortado por máscara no ponto da quebra (`.meandro-quebrado`,
  `--corte`) e o evento com falha ganha a cor de erro. No celular fica só o último registro.
- **Abas por app** (`.tabs`), **gráficos** de métricas (SVG gerado no servidor, `.chart`), **caixa de logs**
  (`.log-box`, verniz sobre argila, SSE pelo htmx), **avisos** (`.notice`, `.banner`), **mensagem de erro do htmx**
  (`#msg`, região `aria-live`).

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
`#C4161C` (erro) e `#0C8458` (verde); a tabela de cores acima é do esboço original. Campos e `select` seguem a mesma
forma (pílula, 2 px, 46 px); o seletor de host é pílula de 44 px sobre o cabeçalho. As abas por app ficam numa linha com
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
