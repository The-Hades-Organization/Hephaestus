# Saúde contínua

O daemon checa cada app periodicamente, guarda o histórico e responde "o app está no ar, e quanto tempo
ficou?" pela API, pela CLI, pelo MCP e pelo painel.

## Estados

| Estado | Significado |
| --- | --- |
| `healthy` | A última checagem respondeu. |
| `unhealthy` | `failure_threshold` falhas seguidas (a unit inativa de um app que devia rodar conta como falha). |
| `stopped` | O estado desejado é parado: não é checado e não conta como queda. |
| `unknown` | Ainda sem checagem, ou a primeira checagem falhou sem estado anterior. |

## O que é checado

1. App com estado desejado parado: `stopped`, sem sonda.
2. Unit que não está rodando: falha com detalhe "unit inativa".
3. Sonda HTTP: `GET` no `health_url` do app (`deploy.apps.<app>.health_url`, só loopback, sem redirect). Status
   2xx é ok; outro status é falha ("status 503").
4. Sem `health_url`, ou com porta diferente da do app (o daemon avisa uma vez por app): conexão TCP em
   `127.0.0.1:<porta>`.

As rodadas não se sobrepõem. Dentro de uma rodada, no máximo `concurrency` apps são checados ao mesmo tempo.

## Configuração `[health]`

| Chave | Padrão | Faixa |
| --- | --- | --- |
| `enabled` | `true` | |
| `interval_secs` | 30 | 5 a 3600 |
| `timeout_secs` | 3 | 1 a 30 |
| `concurrency` | 2 | 1 a 4 |
| `failure_threshold` | 2 | 1 a 10 |
| `raw_retention_hours` | 48 | 1 a 720 |
| `retention_days` | 30 | 1 a 365 |

Chave desconhecida ou fora da faixa impede o daemon de subir.

## Onde ver

- API: `GET /v1/apps/{nome}/availability?range=24h|7d|30d` e `GET /v1/availability/summary` (permissão `app.read`;
  app invisível responde 404, igual a app inexistente).
- CLI: `hephaestus health <app> [--range]` ([cli.md](cli.md)). MCP: `app_health` ([mcp.md](mcp.md)).
- Painel: aba Saúde do app e o estado na Frota ([painel.md](painel.md)). O estado sempre aparece com rótulo e
  glifo (✓ saudável, ✕ fora do ar, ❚❚ parada, – sem checagem), nunca só com cor.

## Limites conhecidos

- Resolução de 1 h no histórico; a janela é alinhada à hora e a hora em curso entra inteira.
- Checagens brutas só por `raw_retention_hours`; incidentes e agregados por `retention_days`.
- O monitor vive dentro do daemon: se o daemon cair, nada é checado nem registrado, e o buraco aparece como
  "sem checagem", não como queda.
- Não há alertas nem notificações; é leitura de histórico.

## Passos na VPS

Nenhum além de atualizar o binário e reiniciar o daemon. A migração 7 roda sozinha no boot e é reversível
(o `down` apaga o histórico de disponibilidade).
