# O próprio daemon

O daemon se mede e mostra o resultado nas três interfaces: `GET /v1/daemon`, `hephaestus status` (bloco
`daemon`), a ferramenta MCP `daemon_status` e a tela `/sistema` do painel. Exige a permissão `system.read`
(admin, operador e leitor). Leitura não gera registro na trilha.

## Amostras

Uma amostra por minuto, na tabela `daemon_samples` (migração 8, reversível; o `down` apaga o histórico),
com retenção de 7 dias (a mesma das métricas dos apps; a poda roda a cada amostra). Cada amostra guarda:

- RSS, threads e descritores abertos do processo, lidos de `/proc/self`;
- CPU acumulada do processo; a porcentagem é calculada entre amostras vizinhas (USER_HZ = 100);
- tamanho do arquivo SQLite;
- número de registros da trilha (`sqlite_sequence`), não bytes;
- `memory.current`, `memory.peak` e swap da cgroup da unit, quando legíveis.

## Resposta de `/v1/daemon`

Versão, pid, instante de subida, uptime, `MemoryMax` da cgroup, pico, `peak_ratio`, `peak_warning`, a leitura
mais recente e a série do `range` pedido (`1h`, `24h` ou `7d`; padrão `1h`). `peak_warning` fica ligado
quando o pico passa de 80% do teto. Campos que dependem da cgroup vêm ausentes quando ela não é legível.

## Painel

`/sistema` mostra uptime, versão, pid, picos, o aviso de 80% e dois gráficos SVG gerados no servidor: memória
(com a linha do `MemoryMax`) e CPU. Quem não tem `system.read` não vê a seção do daemon.

## Watchdog

A unit é `Type=notify` com `NotifyAccess=main` e `WatchdogSec=30`. O daemon fala o protocolo `sd_notify`
direto no socket `NOTIFY_SOCKET`, sem crate:

- `READY=1` depois de o socket unix e a porta HTTP estarem de pé;
- `WATCHDOG=1` a cada metade de `WATCHDOG_USEC` (15 s), de uma tarefa do runtime: se o runtime travar, as
  mensagens param e o systemd reinicia o daemon;
- `STOPPING=1` ao começar o desligamento.

Fora do systemd (sem `NOTIFY_SOCKET`), nada disso faz nada.

## Pico de memória na subida

Medido na vps-b: `MemoryPeak` igual ao `MemoryMax` (64 MB) logo depois do restart. A causa era o hash de
senha do painel (argon2 aloca a memória inteira do hash): um hash fictício calculado na subida e logins
simultâneos somavam acima do teto. Agora não há hash fictício na subida e só uma verificação de senha roda
por vez. Antes e depois estão no report da entrega.

## Eventos observados

A cada amostra o daemon também compara o estado de cada app com a leitura anterior e grava os eventos
observados (queda, reinícios em sequência, falta de memória). Retenção em `[events] retention_days`
(1 a 365, padrão 30), podada a cada amostra; ver [eventos.md](eventos.md).

## Limites conhecidos

- `memory.peak` exige kernel 5.19 ou mais novo; sem ele o pico é o maior `memory.current` amostrado
  (perde picos entre amostras).
- A CPU usa `USER_HZ = 100`; é uma média por minuto, não um instante.
- A trilha é medida em registros, não em bytes.
- Sem alertas nem linha do tempo de eventos: ficam para a próxima unidade.
