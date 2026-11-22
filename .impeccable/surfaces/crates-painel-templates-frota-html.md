---
version: 1
slug: "crates-painel-templates-frota-html"
primary_target: "crates/painel/templates/frota.html"
related_targets: []
---

# Painel · Frota

## Escopo e modo

Tela inicial do painel web do Hephaestus (rota `/`, Frota), e por extensão o casco de todas as telas do painel
(navegação, cabeçalho, friso). Modo: Operate. Desktop pelo túnel SSH e celular, com o mesmo peso.

## Tarefa

O dono abre o painel para saber em segundos o que está de pé e o que caiu, e resolver sem terminal: reiniciar, ver
logs, voltar para a release anterior. A auditoria precisa estar à vista, não escondida numa aba.

Estados que a tela precisa mostrar: tudo de pé; uma app parada (com reinícios e código de saída); uma app reiniciando;
nenhuma app ainda (primeiro uso); daemon inalcançável; cadeia de auditoria quebrada (verificação com falha).

Restrições: HTML no servidor (askama + htmx), sem JavaScript de aplicação além do htmx; fontes
servidas pelo próprio binário (sem Google Fonts em produção); funciona em 360 px de largura.

## Direction contract

THESIS: A mitologia da organização em argila e verniz negro: a frota é uma lista de figuras negras sobre barro, e a
trilha de auditoria corre como um meandro grego contínuo, que só se interrompe onde a cadeia de hash quebra. Recusa o
painel escuro de cartões com status verde que a categoria entrega.

OWN-WORLD: Cabeçalho terracota #C25B32 com filete de verniz #17110E de 6 px; chão de argila #ECD3BA; verniz negro para
texto, pílulas de estado e o friso; barro #7A4A2C para texto secundário; verde #2F6B4F/#6FBF8F só como ponto de "ativa";
erro #9E1F14, sempre com ícone e palavra. Pílulas e botões totalmente arredondados; listas com régua fina #CFAF90, sem
cartões. Marcellus (títulos, marca, números de destaque; peso único, hierarquia por tamanho e caixa alta), Figtree no corpo, Geist Mono no código, como no Hades.

STORY: Ver o estado da frota, entender a falha pelo painel de foco, agir (reiniciar, logs, voltar release), e confiar
porque cada ação aparece no friso logo depois.

FIRST VIEWPORT: Desktop: cabeçalho terracota com marca, navegação em pílulas e o host com RAM e disco; à esquerda,
título Frota, resumo de estado e a lista de apps (nome, release, pílula de estado, memória em barra de escala comum,
desde); à direita, o painel de foco da app com problema, com a ação primária Reiniciar; embaixo, o friso negro com o
meandro e os seis últimos registros numerados. Celular: cabeçalho compacto, painel de foco primeiro, lista depois,
friso como faixa no fim e navegação inferior.

FORM: Figura negra (cerâmica grega de figuras negras), posição 4 da lista ordenada; seed:6019ee54119aea35.

FINISH: unreviewed and undocumented is unfinished; this build ends with the finish review, the verdict, DESIGN.md, and every shipping raster carrying its provenance

## Referências

- Esboço escolhido (desktop): `design/frota-desktop.html`
- Esboço de celular: `design/frota-celular.html`

## Em aberto

- O meandro interrompido: desenho exato do elo quebrado e o texto que acompanha (motivo: tampered, broken_link, gap...).
- Tema escuro para uso noturno: não decidido; o contraste ao sol manda no claro.
- Ícones: conjunto próprio em traço único ainda por desenhar.
