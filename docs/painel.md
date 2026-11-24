# Painel web

O painel é o crate `crates/painel`: axum, templates askama e htmx, tudo embutido no binário do
daemon (CSS, htmx, a extensão SSE e as fontes Marcellus, Figtree e Geist Mono). Ele não tem processo próprio. O daemon
monta o roteador no listener HTTP de loopback quando há ao menos um usuário configurado; sem
usuário, as rotas do painel dão 404.

## Configuração

No arquivo de configuração do daemon:

```toml
panel_secure_cookie = true      # false só atrás de HTTP puro em loopback
panel_session_ttl_secs = 28800  # 8 horas
panel_demo = false              # true serve dados fictícios, só leitura (veja Modo demonstração)

[[panel_users]]
name = "ana"                    # vira o ator panel:ana
password_hash = "$argon2id$..." # hash PHC, nunca a senha
```

Gerar o hash: `argon2` da linha de comando (`echo -n 'senha' | argon2 "$(openssl rand -hex 8)" -id -e`)
ou qualquer ferramenta que emita uma string PHC argon2id. Um hash inválido ou um nome que não serve
como ator derruba a subida do daemon.

## Acesso e sessão

- O ator na auditoria é `panel:<usuário>`. Os papéis e as permissões são os do ator no Themis, como
  para o CLI e o MCP; o painel não tem permissão própria.
- Na subida, todo usuário do painel que não tem papel nenhum recebe `admin`, pela Governance do Themis
  (`AssignRole`, ator `system`, auditado). Quem já tem papel não muda; a atribuição roda uma vez por
  usuário. Para tirar poder de alguém, troque o papel pelo CLI: o daemon não devolve `admin` a quem
  tem outro papel.
- A sessão é um cookie `HttpOnly`, `SameSite=Strict`, com `Secure` configurável e expiração.
  As sessões ficam em memória: reiniciar o daemon desloga todo mundo.
- Toda requisição que muda estado exige o cabeçalho `x-csrf-token` com o token da sessão (o htmx o
  envia em todas as chamadas). O login não leva token CSRF; o `SameSite=Strict` cobre.
- Login e logout são auditados. Cinco falhas em 60 s para o mesmo nome bloqueiam novas tentativas
  (429 com `Retry-After`); a chave é o nome digitado, não o IP, porque o painel só atende loopback
  atrás de proxy.
- App que o usuário não pode ler responde 404, igual a app inexistente, em todas as telas.

## Telas

| Rota | O que mostra |
| --- | --- |
| `/` | Frota: lista (com o estado de disponibilidade de cada app: glifo, rótulo e % de 24 h), painel de foco do app com problema, friso da auditoria |
| `/apps/{nome}` | Estado, ações start/stop/restart, domínio, aliases e cabeçalhos de resposta por domínio (definir, remover da resposta ou tirar a regra), zona de perigo (remover app: digitar o nome; banco só sai com a caixa marcada) |
| `/apps/{nome}/scale` | `POST` do formulário Escala da tela do app (instâncias; digitar o nome para reduzir). A Frota mostra `n/m saudáveis` e a tela do app a tabela de instâncias. O par não serve esta rota; no modo demonstração é só leitura |
| `/apps/{nome}/deploy-options` e `/apps/{nome}/limites` | `POST` dos formulários "Opções de deploy" (URL de saúde, drenagem, fonte GitHub; campo vazio apaga a escolha e volta ao arquivo do daemon; pede `app.deploy`) e "Limites" (memória e CPU; reinicia o app; pede `app.limits`, só admin) na aba Visão. Somem em host remoto e no modo demonstração |
| `/apps/{nome}/deploy-strategy` | `POST` do formulário "Estratégia de deploy" na aba Visão (azul/verde, reinício ou padrão do daemon; mostra a escolhida, a origem, o que vale agora e o motivo quando o azul/verde não vai rodar; o resultado de deploy, rollback e reinício mostra a drenagem). Pede `app.deploy`. O par não serve esta rota e a seção some em host remoto; no modo demonstração a seção aparece e a gravação responde 501 |
| `/apps/nova` | Criar app (nome, porta ≥ 1024, memória 16–16384 MB, CPU 5–800 %, domínio opcional); admin |
| `/apps/{nome}/banco` | Banco da app: criar, backup agora, backups e restore (digitar o nome da app) |
| `/bancos`, `/acessos` | Bancos de todas as apps, quem sou e grants (leitura) |
| `/sistema?range=1h\|24h\|7d` | Host e serviços; com `system.read`, o daemon: uptime, versão, picos, aviso quando o pico passa de 80% do `MemoryMax` e gráficos SVG de memória (com a linha do teto) e CPU |
| `/apps/{nome}/logs` | Logs ao vivo por SSE |
| `/apps/{nome}/metricas?range=1h\|24h\|7d` | Gráficos SVG de memória, CPU e health |
| `/apps/{nome}/saude?range=24h\|7d\|30d` | Disponibilidade: estado com rótulo e glifo, porcentagens de 24 h/7 d/30 d, barras por hora, latência média, incidentes e últimas checagens |
| `/apps/{nome}/eventos` | Linha do tempo do app (paginada). A Visão mostra os 10 últimos; as abas Métricas e Saúde têm a faixa de marcadores e a Frota o último evento relevante. Ver [eventos.md](eventos.md) |
| `/apps/{nome}/releases` | Releases e rollback. O envio do binário não é feito no navegador: segue pelo CLI ou por `POST /v1/apps/{nome}/releases` (o painel tem teto de corpo de 16 KB) |
| `/apps/{nome}/env` | Variáveis (valores sempre redigidos) e a seção Versões: lista com instante, ator, origem e nomes alterados |
| `/apps/{nome}/env/versoes/{n}` | Diferença de nomes da versão `n` contra a atual e o botão Voltar; `POST /apps/{nome}/env/voltar` só segue com o nome do app digitado e `app.env`. No modo demonstração é só leitura (501) |
| `/apps/{nome}/config` | Aba Config: o `hephaestus.toml` do estado atual (env só com nomes) e o download em `/apps/{nome}/config/hephaestus.toml`. No modo demonstração mostra um arquivo de exemplo |
| `/declarativo` | Cola um `hephaestus.toml`, compara (`POST /declarativo/plan`) e aplica (`POST /declarativo/aplicar`, com a caixa de confirmação para o que tira algo do ar). O corpo aceito nestas duas rotas é de até 64 mil caracteres; no modo demonstração o `POST` responde 501. Ver [declarativo.md](declarativo.md) |
| `/auditoria` | Registros, filtro, selo da cadeia; `/auditoria/{id}` e `/auditoria/exportar` |

O filtro da auditoria age sobre a página carregada (50 registros). Filtrar no servidor exige mudar a
paginação do núcleo.

## Operações de outras unidades

Env, logs, releases, rollback e domínio são das unidades `cli` e `deploy`. O painel as consome pelo
trait `AppOps` (`crates/painel/src/ops.rs`), que tem corpo padrão "indisponível nesta versão". Sem
implementação ligada (`PanelState::with_ops`), as telas mostram esse estado e as ações respondem 501.
O daemon liga `ManagerOps` (`crates/painel/src/manager_ops.rs`): releases (`app.read`), rollback
(`app.deploy`) e domínio (`app.manage`) chamam o `Manager`, que decide o acesso e audita com o ator
`panel:<usuário>`. A aba Releases lista também as releases publicadas no GitHub (`list_remote_releases`) e tem o botão
"Fazer deploy" (`POST /apps/{nome}/releases/pull`, `app.deploy`); a seção só aparece se o app tem fonte
configurada, e falha de rede vira aviso na própria aba. No modo demonstração a lista é de exemplo e o botão
responde 501.
Env e logs seguem "indisponível nesta versão" até a unidade `cli` entrar.

## Auditoria dos logs ao vivo

Uma sessão de leitura grava uma linha `app.logs` (ator `panel:<usuário>`): a do backlog que abre o
stream SSE. Os polls seguintes do mesmo stream e a sonda da página de logs usam `AppOps::poll_logs`,
que confere `app.logs` em toda chamada sem gravar; revogar o papel corta o stream no poll seguinte.
`logs --follow` da CLI e o `follow=true` da API abrem uma vez (uma linha por abertura). O MCP não tem
ferramenta de logs.

## Modo demonstração

`panel_demo = true` serve as apps, a auditoria e as métricas do esboço a partir de dados fictícios em
memória, com a marca "dados de exemplo" no cabeçalho. É só leitura: as ações respondem "indisponível
no modo demonstração". Serve para mostrar o painel sem apps de verdade; deixe desligado em produção.

## CSS

`crates/painel/assets/painel.css` é escrito à mão e versionado: parte do CSS de `design/frota-desktop.html` e
`design/frota-celular.html` (tokens, classes, medidas) e os une por media query (celular abaixo de 720 px). Não há
Tailwind nem etapa de build; o arquivo entra no binário por `include_bytes!`.

## Páginas de erro

Erro numa página inteira (403, 404, 500...) usa o layout do painel. Com sessão válida o cabeçalho é o logado (aba ativa,
Sair); sem sessão, o anônimo. Pedidos do htmx recebem só o texto da mensagem.

## Resumo de métricas da frota

`GET /v1/metrics/summary` (aditivo, `/v1`) devolve numa chamada só a série de 24 h de cada app que o chamador
pode ler (`app.read`; o que ele não lê não aparece, nem como erro). Cada série tem 30 pontos de 48 min
(`step_secs = 2880`): CPU média, pico de memória e o pior health do balde, calculados sob demanda a partir das
amostras do SQLite, sem cache em memória. Resposta: `{ "step_secs": 2880, "apps": [MetricsSeries...] }`; a série
de um app é a mesma de `GET /v1/apps/{nome}/metrics`. A Frota da v2 usa isto para as sparklines em vez de uma
consulta por app.

## Várias VPS

Com `[[peers]]` configurados, a barra ganha um seletor de host e a rota `/hosts` mostra a Frota: saúde e apps
de cada host. A sessão é por host (o seletor fica no cookie) e as respostas do par saem com o cabeçalho
`x-host`. Sem dados de um host, a faixa de saúde diz isso em vez de mostrar zeros.

Bancos (a lista e a aba Banco de um app) leem pelo par: o daemon remoto decide pelo papel do token de par
(`leitor` só vê). Com um par selecionado a aba mostra "Host remoto: só leitura" e não oferece backup, restauração
nem criação do banco; essas ações ficam no painel do próprio host.

Só valem no host local, e devolvem 501 quando um par está selecionado: acessos, logs, env, releases, domínio,
remover, nova app e as ações de banco (criar, backup, restaurar). `/hosts` não usa cache: cada abertura consulta os pares (quatro por vez). Ver
[deploy.md](deploy.md#segunda-vps).

Toda ação que muda estado (POST, PUT, DELETE) exige dois cabeçalhos que o htmx acrescenta sozinho:
`x-csrf` (token da sessão) e `x-host` (o host que a página mostrava). Sem JavaScript o painel só lê: um
formulário enviado sem htmx recebe 403, no host local e com par selecionado. Isso vale desde antes dos
pares; `x-host` só impede que uma aba antiga aja no host novo depois de a sessão trocar de host.

## Capturas de demonstração

`cargo run -p hephaestus-painel --example serve_demo` sobe o painel com dados de exemplo em 127.0.0.1:8799 (`demo` / `demo-senha-1`).
`DEMO_PEERS=1` liga dois pares inalcançáveis, para ver o seletor de host e a tela Hosts. O painel não tem tema escuro.
