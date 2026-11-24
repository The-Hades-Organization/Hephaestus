# Linha do tempo de eventos

Cada app tem uma linha do tempo: o que aconteceu, quando e quem fez. Está nas três interfaces, sobre a mesma
API: `GET /v1/apps/{nome}/events` e `GET /v1/events` (feed), `hephaestus events`, a ferramenta MCP
`list_events` e as telas do painel. A leitura exige `app.read` (admin, operador e leitor) no app; não há
permissão nova no catálogo e ler não gera registro na trilha.

## Tipos

| Tipo | Quando | Origem |
| --- | --- | --- |
| `deploy` | release nova ativa | ação do Hephaestus |
| `deploy_failed` | release recusada ou revertida sozinha | ação do Hephaestus |
| `deploy_staged` | azul/verde: a release nova subiu no slot parado e passou na saúde | ação do Hephaestus |
| `deploy_switched` | azul/verde: a rota do Caddy passou a apontar para a release nova | ação do Hephaestus |
| `deploy_drained` | azul/verde: a release antiga recebeu `SIGTERM`, foi drenada e parada (detalhe: conexões ao começar, tempo, cortadas) | ação do Hephaestus |
| `rollback` | volta para uma release anterior, manual ou automática | ação do Hephaestus |
| `start`, `stop`, `restart` | controle do app (o `restart` e o `env set --restart` também emitem `deploy_staged`, `deploy_switched` e `deploy_drained` quando trocam de slot) | ação do Hephaestus |
| `env_changed` | variáveis alteradas (só os nomes no detalhe) | ação do Hephaestus |
| `crash` | a unit falhou ou o systemd a reiniciou depois de uma falha | amostrador |
| `restart_burst` | 3 ou mais reinícios do systemd entre duas amostras | amostrador |
| `oom_kill` | o contador `oom_kill` de `memory.events` da cgroup cresceu | amostrador |
| `health_down`, `health_up` | a checagem de disponibilidade passou a falhar ou voltou a responder | saúde contínua |

Eventos que vêm de ações nascem no mesmo ponto que grava o registro de auditoria e guardam o id dele
(`audit_id`). Os observados vêm do amostrador, que roda a cada minuto. Cada evento tem app, tipo, instante UTC,
ator (quando há), detalhe curto sem segredo e a release envolvida. A gravação é idempotente por app, tipo e
instante ou referência: reprocessar não duplica.

## Leitura

- `GET /v1/apps/{nome}/events?since=&types=&limit=&before_id=`. `since` aceita uma janela (`90s`, `10m`, `2h`,
  `1d`) ou um instante RFC 3339; `types` é uma lista separada por vírgula. `limit` vai de 1 a 200 (padrão 50).
  A resposta vem do mais novo para o mais antigo; `next_before_id` aponta a página seguinte.
- `GET /v1/events`: o mesmo, para todos os apps que o chamador lê.
- `GET /v1/events/summary`: o último evento relevante de cada app (deploy, falha de deploy, rollback, queda,
  falta de memória, mudança de saúde e reinícios em sequência). Alimenta a Frota.
- `hephaestus events [<app>] [--since] [--type a,b] [-n N] [--json]`.
- MCP: `list_events` com `app`, `since`, `types`, `limit` e `before_id`.

## No painel

- Abas Métricas e Saúde: uma faixa de marcadores sob os gráficos, na mesma janela. Cada tipo tem forma própria
  (triângulo, losango, círculo, quadrado, cruz) e contorno cheio ou vazado; a cor só reforça. A faixa tem
  rótulo acessível com a contagem, cada marcador leva "rótulo · hora" no `<title>` e a legenda lista só os
  tipos presentes. O detalhe nunca entra no SVG.
- Visão do app: os 10 últimos eventos, com link para a aba Eventos (lista completa, paginada).
- Frota: "Último evento" por app, com o rótulo e a hora.

## Retenção

Os eventos ficam 30 dias. A poda roda a cada amostra. Para mudar:

```toml
[events]
retention_days = 30   # 1 a 365
```

A seção é opcional. Sem passo manual na VPS.

## Limites conhecidos

- `crash` vem do estado `Failed` da unit e do contador `NRestarts` do systemd. Uma queda que o systemd
  reinicia e que a unit esconde entre duas amostras só aparece pelo contador.
- `oom_kill` depende de `memory.events` legível na cgroup do app; sem ele o evento não existe.
- A primeira amostra de um app só grava a linha de base: o que aconteceu antes dela não vira evento.
- Se o daemon ficar fora do ar entre duas amostras, o evento observado nesse intervalo se perde (os eventos
  de ações não: nascem na hora da ação).
- Os marcadores têm teto de 200 por gráfico; acima disso aparecem os mais novos.
