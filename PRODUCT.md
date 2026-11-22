# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

## Stack

Painel renderizado em Rust no próprio binário `hephaestus`: axum + askama (HTML no servidor) + htmx, com uma folha de CSS
escrita à mão (sem etapa de build). Tudo embutido no binário; nada de SPA nem de build JavaScript.

## Users

Uma pessoa: o dono da VPS, que opera sozinho as próprias aplicações Rust (pelo menos cinco) numa máquina pequena. Os
papéis admin, operador e leitor existem no modelo de autorização, mas no dia a dia só ele entra. Abre o painel no
notebook, pelo túnel SSH, e também no celular, para conferir o estado e reiniciar uma app de onde estiver.

## Product Purpose

Gerenciar aplicações Rust numa VPS sem Docker: criar, fazer deploy, iniciar, parar, reiniciar, ver logs e uso de recursos
(systemd + cgroup), cuidar das variáveis de ambiente e do banco de cada app, e ler uma auditoria detalhada de tudo o que
mudou, quem mudou e por qual interface (CLI, MCP ou painel). Sucesso: o dono sabe em segundos se tudo está de pé e
resolve uma falha sem abrir um terminal.

## Positioning

Um único binário Rust que substitui Docker, Portainer e scripts soltos numa VPS de 1 a 2 GB, com três interfaces sobre a
mesma API (CLI, servidor MCP para agentes e painel web) e uma trilha de auditoria encadeada por hash (Themis, nível
forensic) que pode ser verificada. A autorização é a mesma em toda interface, decidida no servidor.

## Operating Context

- O painel só escuta em 127.0.0.1; acesso remoto é sempre por túnel SSH. Não há página pública.
- Cada app vive em `/srv/apps/<app>/releases/<versão>/` com um link `current`; roda como unidade systemd com hardening.
- Logs vêm do journald. Estado e auditoria ficam em SQLite. Proxy reverso pelo Caddy; um Postgres nativo com um banco por app.
- Agentes de IA também operam pelo MCP, e as ações deles aparecem na mesma auditoria.
- A máquina é pequena: o daemon mira menos de 30 MB de RAM em repouso, e o painel não pode pesar.

## Capabilities and Constraints

- Ações por app: criar, deploy de release, start, stop, restart, editar env (0600), ver logs, ver CPU/memória/reinícios.
- Auditoria: lista paginada, filtro, e verificação da cadeia com motivos de quebra (tampered, broken_link, unchained, gap, truncated).
- Concessões (grants) e papéis só mudam pela governança do Themis; nunca deixar o sistema sem admin.
- Termos: app, release, deploy, unidade, grant, papel, trilha de auditoria, verificação.
- Em aberto: domínios e TLS por app no painel; métricas históricas (hoje só o instante atual).

## Brand Commitments

- Nome: Hephaestus (o deus da forja). Repositório na The-Hades-Organization, ao lado de projetos com nomes mitológicos
  (a Themis tem marca própria: "A venda", tema Mármore).
- Em aberto, a pedido do dono: se a identidade segue a família visual da organização ou é independente. Os conceitos
  devem mostrar as duas possibilidades.

## Evidence on Hand

Nenhum dado real de produção ainda: o painel não existe. Conceitos usam apps e números de exemplo e devem marcá-los
como exemplo; não inventar métricas, clientes nem depoimentos.

## Product Principles

1. Estado verdadeiro primeiro: o que está de pé, o que caiu e desde quando, antes de qualquer outra coisa.
2. Toda mudança deixa rastro verificável; a auditoria é parte do produto, não um log escondido.
3. Leve como o binário: nada que pese no servidor ou no celular.
4. Uma pessoa, várias interfaces: CLI, MCP e painel dizem a mesma coisa com as mesmas palavras.

## Accessibility & Inclusion

Uso frequente no celular, inclusive ao ar livre: contraste alto, alvos de toque confortáveis e estados que não dependem
só de cor (texto ou forma junto do verde e do vermelho).
