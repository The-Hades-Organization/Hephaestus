# Config declarativa

Um arquivo `hephaestus.toml` descreve o estado desejado de **um app**. `plan` mostra o que mudaria,
`apply` converge para o arquivo e `export` gera o arquivo do estado atual. Tudo passa pelas mesmas
operações do núcleo que a API, a CLI e o painel já usam; não existe caminho paralelo.

## Formato

Campo ausente significa "não gerenciado": o `apply` não toca nele. Seção desconhecida ou campo com tipo
errado é recusado com linha e coluna (`invalid_request`).

```toml
version = 1

[app]
name = "notebook"
port = 9010
memory_max_mb = 256
cpu_quota_percent = 100
workdir_data = false
instances = 2

[deploy]
strategy = "blue_green"
drain_secs = 10
health_url = "http://127.0.0.1:9010/saude"

[github]
repo = "exemplo/notebook"
asset_pattern = "notebook-{tag}-{arch}"

[database]
provision = true

[env]
expect = ["SECRET_KEY", "DATABASE_URL"]

[domains]
primary = "notebook.exemplo.com"
aliases = ["www.notebook.exemplo.com"]

[domains.headers."notebook.exemplo.com"]
Cache-Control = "no-store"
X-Frame-Options = false
```

- `[env] expect` lista **nomes**. O arquivo nunca leva valor, e o `plan` só avisa quando um nome declarado
  falta no app. O `export` também só traz nomes.
- Em `[domains.headers.<host>]`, um texto define o cabeçalho e `false` o tira da resposta do app. Só valem os
  nomes da lista fechada de cabeçalhos (ver `docs/deploy.md`). Para cada host listado a lista é exaustiva:
  regra que existe e não está no arquivo é removida.
- `[domains] aliases` é exaustiva da mesma forma.

## Uso

| Onde | Comandos |
|---|---|
| CLI | `hephaestus plan <arquivo>`, `hephaestus apply <arquivo> [--yes]`, `hephaestus export <app>` |
| API | `POST /v1/declarative/plan`, `POST /v1/declarative/apply[?confirm=true]` (corpo `text/plain`), `GET /v1/apps/{nome}/export` |
| MCP | `plan_config`, `apply_config` (`confirm: true`), `export_config` |
| Painel | aba **Config** do app (arquivo atual e download) e `/declarativo` (colar, comparar e aplicar) |

Códigos de saída do `plan` na CLI: 0 sem diferença, 2 com diferença (campo não aplicável conta), 1 para
arquivo local ilegível. O `apply` sai 16 (`apply_incomplete`) se um passo falhou; campo não aplicável é
pulado e o comando sai 0. `plan` e `apply` só falam com o host local.

## Como o `apply` age

1. Lê e valida o arquivo, calcula o plano contra o estado efetivo (SHA-256 do texto vai no relatório).
2. Se o plano tira algo do ar (instância, domínio, alias, cabeçalho) e não há confirmação (`--yes`,
   `?confirm=true`, `confirm: true`, caixa marcada no painel), recusa com `invalid_request`.
3. Executa passo a passo, na ordem segura: criar o app, instâncias, banco, domínio, aliases (os novos antes dos removidos), cabeçalhos (os definidos antes
   dos removidos) e estratégia.
   O primeiro passo que falha para a execução; os demais saem como pulados. O que já foi aplicado fica
   (sem rollback) e rodar de novo converge.
4. Registra `declarative.apply` na trilha depois dos passos, com contagens e nomes de campo, nunca valores.

**Nunca faz deploy de release.** Publicar uma versão segue pelos comandos de deploy.

## Permissões

Sem permissão nova. `plan` exige `app.read` (app existente) ou `app.create` (app novo). `apply` exige,
em cada passo, a permissão da operação que o passo chama (criar, escalar, gerenciar, deploy). Um papel que
só lê recebe `forbidden` no primeiro passo.

## Limites conhecidos

- **Só na criação.** Porta, `memory_max_mb`, `cpu_quota_percent` e `workdir_data` valem quando o `apply` cria
  o app. Num app existente o `plan` os compara, marca `applicable: false` com a razão e o `apply` os pula.
- **Sem operação na API.** `health_url`, `drain_secs` e a fonte GitHub vêm do arquivo de configuração do daemon
  (`[deploy.apps.<app>]`). O `plan` compara e marca `applicable: false`; o `apply` não os muda.
  Mudá-los por declaração depende de operações próprias (limites por app e overrides de deploy), previstas
  para uma unidade posterior.
- **Banco nunca é removido.** `provision = false` num app que já tem banco aparece como aviso, não como remoção.
- **Env só por nome.** O arquivo não cria nem altera variável; use `env set` ou `env import`.
- **Um app por arquivo**, e o nome do app é a chave: renomear é outro app.
