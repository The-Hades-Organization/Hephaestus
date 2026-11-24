# Comparativo dos cinco conceitos

Avaliação de quem desenhou os mocks, sobre dados de exemplo. Notas: ● forte, ◐ médio, ○ fraco.

| | 1 Triagem | 2 Linha do tempo | 3 Por tarefa | 4 Mapa por host | 5 Console denso |
|---|---|---|---|---|---|
| Algo caiu? | ● | ● | ◐ | ● | ◐ |
| Deploy e rollback | ◐ | ◐ | ● | ◐ | ◐ |
| Por que reiniciou? | ◐ | ● | ○ | ◐ | ◐ |
| Mudar env | ◐ | ○ | ● | ◐ | ◐ |
| Ver o banco | ◐ | ○ | ● | ● | ◐ |
| Comparar hosts | ◐ | ● | ● | ● | ● |
| Celular (390 px) | ● | ◐ | ● | ◐ | ○ |
| Identidade | ◐ | ● | ◐ | ● | ◐ |
| Tema escuro | ● | ● | ● | ● | ● |
| Custo | baixo | alto | médio | médio | médio |

O tema escuro tem a mesma base nos cinco (tokens derivados da paleta atual, contraste AA medido), por isso a nota não diferencia.

## Recomendação

Não há escolha aqui; a decisão é do dono. Se fosse combinar:
- **Da Triagem:** a Frota ordenada por urgência e a tela de incidente como estado do app. É o ganho mais barato.
- **Do Mapa por host:** a corrente entrada, app e dados dentro da tela do App, para trazer Banco e Domínio para perto.
- **Da Linha do tempo:** a régua de 24 h só na tela do App e na de incidente, onde responde "por que reiniciou?".
- **Do Console denso:** a tabela com todas as colunas como visão alternativa da Frota, para uso diário.
- **Por tarefa:** os verbos como atalhos (deploy, rollback, env), não como estrutura principal.

## O que não foi avaliado

Desempenho com muitas apps, leitor de tela e uso real; os mocks são estáticos e os atalhos do conceito 5 não funcionam.
