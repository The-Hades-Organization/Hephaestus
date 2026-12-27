# Security policy

**English** · [Português (Brasil)](#política-de-segurança)

Hephaestus runs as root on your server, decides who may operate your apps and records what they did, so a bug that grants access it should not, or that hides a change, is a security issue.

## Reporting a vulnerability

Report it privately through GitHub Security Advisories: **Security → Report a vulnerability** on this repository
([direct link](https://github.com/The-Hades-Organization/Hephaestus/security/advisories/new)). Please do not describe the
problem in a public issue, a pull request or a discussion.

If GitHub does not show you that form, open a [public issue](https://github.com/The-Hades-Organization/Hephaestus/issues/new)
that says only that you have a security report for Hephaestus. If GitHub asks for a template, choose the blank issue.
Leave out the affected part, the version and every other detail. The maintainer then opens a draft advisory, which is
private, and invites you to it. The details go there.

In the private report, include the version (`hephaestus version`), the interface involved (CLI, MCP or panel), the steps that reproduce the problem, what happened and what you expected. Remove real tokens, password hashes and environment values.

What to expect:

- **Acknowledgement** within 7 days.
- **Assessment** (accepted, declined with a reason, or more information needed) within 14 days of the acknowledgement.
- **Fix and advisory**: we agree a fix and a release date with you, aim to release within 90 days of the report
  (sooner for an access bypass), and publish a GitHub Security Advisory, with a CVE when it applies, crediting you
  unless you prefer not to be named. Please keep the report private until then.

## Supported versions

The latest 1.x release receives security fixes, and only that one: a fix comes out as a new 1.x version. 0.3.x and the release candidates no longer receive any. The way out of 0.3.x is the latest 1.x, with the same database and config ([upgrade guide](docs/upgrade.md)). A fix can come with a breaking change when keeping the old behavior would be unsafe; the release notes say so.

## What is in scope

- **The daemon and its API**: a request that skips authentication, runs an operation the caller's role does not allow, reaches a resource outside the caller's scope (an out-of-scope app must answer as if it did not exist), or gets past the body size and time limits. This includes the unix socket check on the client's uid, the bearer tokens, the peer endpoints under `/peer/v1` and the GitHub webhook signature.
- **The panel**: a login, session, CSRF or login rate limit bypass; script injection into a page; a state change without the permission the operation requires; an environment variable value that appears anywhere.
- **MCP**: a tool that skips the permission check, runs a destructive operation without `confirm`, or lets a token of the wrong kind in.
- **The audit trail**: a record that can be altered, dropped or reordered without `audit verify` noticing, a mutation or denial that leaves no record, or a secret that lands in a record.
- **Deploys and files**: a path, release name or app name that escapes the app directories, command injection through a migration or a systemd unit, a release pulled from GitHub that is accepted despite a checksum mismatch or, with a minisign key configured, a missing or invalid signature.
- **Memory-safety or denial-of-service** bugs reachable from untrusted input.

## What is not in scope

- An overly permissive setup: a grant, role, token or `socket_allowed_uids` you configured, a panel exposed beyond loopback without a tunnel, or a Caddy route you wrote.
- The behavior of the apps you deploy, and of PostgreSQL, Caddy and systemd themselves.
- Findings that need root or write access to the machine, the state database, `/etc/hephaestus` or the unit files.
- A user who already has `app.deploy` running code as the app's account: deploying a binary is what that permission is for.
- Vulnerabilities in a dependency with no way to reach them through Hephaestus: report these upstream.

## Known limits

- **An app can reach Caddy's admin API**, which listens on loopback and has no login. Code that runs as one app, from whoever has `app.deploy` on it or from whoever broke into it, can change the routes of every app, and the audit trail does not show it. Hephaestus does not close this by itself: [install the firewall rule](docs/deploy.md#keep-the-apps-away-from-caddys-admin-api) that leaves the API to root and Caddy, above all if someone deploys to only some of the apps.
- **An operator can take a host that Caddy serves for something else.** Hephaestus refuses a domain that another of its apps uses, but it does not look at the routes you wrote in Caddy yourself. Someone with `app.manage` on one app can give it a domain such as the panel's own public host, and Caddy may then answer it from that app. Give `operator` only to people you would let change those hosts, and check `hephaestus domain list`.
- **Live logs have few places**: 4 pages in the panel, at most 3 for one user, and 3 `logs --follow` in the API, at most 2 for one caller. Callers with `app.logs` who keep reading can hold them.

## Verifying a release

Every GitHub release carries the binaries for x86_64 and aarch64 musl and a `SHA256SUMS` file that lists both.

```sh
sha256sum --check --ignore-missing SHA256SUMS
```

The checksums only detect a corrupted download. Download from the releases page of this repository and from no other place.

---

# Política de segurança

O Hephaestus roda como root no seu servidor, decide quem pode operar os seus apps e registra o que foi feito, então um bug que libera acesso indevido, ou que esconde uma mudança, é um problema de segurança.

## Reportando uma vulnerabilidade

Reporte de forma privada pelos GitHub Security Advisories: **Security → Report a vulnerability** neste repositório
([link direto](https://github.com/The-Hades-Organization/Hephaestus/security/advisories/new)). Não descreva o problema em
issue, pull request nem discussão pública.

Se o GitHub não mostrar esse formulário, abra uma [issue pública](https://github.com/The-Hades-Organization/Hephaestus/issues/new)
que diga só que você tem um relato de segurança do Hephaestus. Se o GitHub pedir um modelo, escolha a issue em branco.
Não diga a parte afetada, a versão nem outro detalhe. Quem mantém abre então um rascunho de advisory, que é privado, e
convida você. Os detalhes vão lá.

No relato privado, inclua a versão (`hephaestus version`), a interface envolvida (CLI, MCP ou painel), os passos que reproduzem o problema, o que aconteceu e o que era esperado. Tire tokens reais, hashes de senha e valores de ambiente.

O que esperar:

- **Confirmação de recebimento** em até 7 dias.
- **Avaliação** (aceito, recusado com motivo ou pedido de mais informação) em até 14 dias após a confirmação.
- **Correção e aviso**: combinamos a correção e a data da release com você, buscamos publicar em até 90 dias do reporte
  (antes, se for um bypass de acesso) e publicamos um GitHub Security Advisory, com CVE quando couber, dando o crédito
  a você, salvo se preferir não ser citado. Mantenha o reporte privado até lá.

## Versões suportadas

A última release 1.x recebe correções de segurança, e só ela: a correção sai numa versão 1.x nova. A 0.3.x e as versões candidatas não recebem mais. A saída da 0.3.x é a última 1.x, com o mesmo banco e a mesma config ([guia de atualização](docs/upgrade.md)). Uma correção pode vir com uma quebra de compatibilidade quando manter o comportamento antigo for inseguro; as notas da release dizem.

## O que está no escopo

- **O daemon e a API**: requisição que pula a autenticação, executa uma operação que o papel do chamador não permite, alcança um recurso fora do escopo do chamador (um app fora do escopo deve responder como se não existisse) ou passa dos limites de tamanho de corpo e de tempo. Inclui a checagem do uid do cliente no socket unix, os tokens bearer, os endpoints de par em `/peer/v1` e a assinatura do webhook do GitHub.
- **O painel**: bypass de login, sessão, CSRF ou do limite de tentativas de login; injeção de script numa página; mudança de estado sem a permissão que a operação exige; valor de variável de ambiente que apareça em qualquer lugar.
- **MCP**: ferramenta que pula a checagem de permissão, executa operação destrutiva sem `confirm` ou aceita um token do tipo errado.
- **A trilha de auditoria**: registro que pode ser alterado, descartado ou reordenado sem que o `audit verify` perceba, mudança ou negação que não deixa registro, ou segredo que vai parar num registro.
- **Deploys e arquivos**: caminho, nome de release ou nome de app que escapa dos diretórios dos apps, injeção de comando por migração ou por unit do systemd, release puxada do GitHub que é aceita apesar de checksum divergente ou, com chave minisign configurada, de assinatura ausente ou inválida.
- **Falha de memória ou negação de serviço** alcançável por entrada não confiável.

## O que fica fora do escopo

- Configuração permissiva demais: grant, papel, token ou `socket_allowed_uids` que você configurou, painel exposto além do loopback sem túnel, ou uma rota do Caddy que você escreveu.
- O comportamento dos apps que você publica, e do PostgreSQL, do Caddy e do systemd em si.
- Achados que exigem root ou escrita na máquina, no banco de estado, em `/etc/hephaestus` ou nas units.
- Quem já tem `app.deploy` executando código com a conta do app: publicar um binário é para isso que a permissão serve.
- Vulnerabilidades numa dependência sem caminho de alcance pelo Hephaestus: reporte ao projeto de origem.

## Limites conhecidos

- **Um app alcança a API de administração do Caddy**, que escuta no loopback e não tem login. Código que roda como um app, de quem tem `app.deploy` nele ou de quem o invadiu, pode mudar as rotas de todos os apps, e a trilha de auditoria não mostra. O Hephaestus não fecha isso sozinho: [instale a regra de firewall](docs/deploy.md#keep-the-apps-away-from-caddys-admin-api) que deixa a API só para o root e o Caddy, principalmente se alguém publica só em alguns dos apps.
- **Um operator pode tomar um host que o Caddy serve para outra coisa.** O Hephaestus recusa um domínio que outro app dele usa, mas não olha as rotas que você mesmo escreveu no Caddy. Quem tem `app.manage` num app pode dar a ele um domínio como o host público do próprio painel, e o Caddy pode passar a responder por esse app. Dê `operator` só a quem você deixaria mudar esses hosts, e confira o `hephaestus domain list`.
- **Os logs ao vivo têm poucas vagas**: 4 telas no painel, no máximo 3 por usuário, e 3 `logs --follow` na API, no máximo 2 por quem chama. Quem tem `app.logs` e continua lendo pode ocupá-las.

## Verificando uma release

Toda release no GitHub traz os binários musl para x86_64 e aarch64 e um arquivo `SHA256SUMS` que lista os dois.

```sh
sha256sum --check --ignore-missing SHA256SUMS
```

O checksum só detecta download corrompido. Baixe da página de releases deste repositório e de nenhum outro lugar.
