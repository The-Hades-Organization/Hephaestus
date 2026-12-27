# Contributing to Hephaestus

**English** · [Português (Brasil)](#contribuindo-com-o-hephaestus)

Thanks for your interest. Issues and pull requests are welcome in English or Brazilian Portuguese.

## Before you start

- For a bug, open an issue with the command or request you ran, what you got, what you expected, and the output of `hephaestus --version`. Remove tokens, password hashes and environment values first.
- For a new feature or a behavior change, open an issue first so we can agree on the design before you write code.
- Security problems go through [SECURITY.md](SECURITY.md), never through a public issue.

## Development

You need Rust 1.93 or newer; `rust-toolchain.toml` pins 1.93.0 and installs `rustfmt` and `clippy`. The commands CI runs:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

The workspace has these crates under `crates/`: `api` (the HTTP contract), `core` (domain, SQLite state, authorization, audit, systemd driver), `daemon` (axum, config, authentication), `cli` (the `hephaestus` binary), `painel` (the web panel), `mcp` (the MCP server) and `peer` (the client for another host). [docs/architecture.md](docs/architecture.md) explains how they fit together and how to add a route.

### End-to-end test

The [e2e workflow](.github/workflows/e2e.yml) installs the binary on a runner with systemd, PostgreSQL and Caddy and runs `tests/e2e/run.sh`. It needs root and changes the machine, so run it on a throwaway host or let CI do it. See [docs/e2e.md](docs/e2e.md).

### Release binaries

The [release workflow](.github/workflows/release.yml) builds static musl binaries for x86_64 and aarch64. You can run it on any branch from the Actions tab or with `gh workflow run release.yml --ref <branch>`.

## Releases

A release is its own pull request, made by a maintainer:

1. Move `Unreleased` in `CHANGELOG.md` to `## [x.y.z] - YYYY-MM-DD` and leave an empty `Unreleased`.
2. Set the version under `[workspace.package]` in `Cargo.toml` and in `Cargo.lock`.
3. After the pull request is merged, tag `vx.y.z` on `main`. The release workflow checks that the tag equals the workspace version, builds both binaries with `SHA256SUMS` and creates the GitHub release, with the changelog section as its notes. A version with a `-` (`1.0.0-rc.1`) becomes a pre-release. The workflow never changes the files of a published version: release a new one instead.

## Pull requests

- Keep each pull request to one change, with tests for the behavior it adds or fixes.
- A change that can open access where it was closed before (a permission, a role, a token check, the panel login) needs a test showing the deny case still denies.
- Documentation lives in `docs/` in English. Update it, and both READMEs (`README.md` and `README.pt-BR.md`), when you change something they describe. Add a line to `CHANGELOG.md` under `Unreleased`.
- Code, comments and logs are in English; older comments are still in Brazilian Portuguese. A text that a user reads (CLI, panel, API messages, MCP) goes through `tr`, with the English and the Portuguese version side by side.
- Commit messages follow `<type>(<scope>): <description>`, with `type` one of `feat`, `fix`, `refactor`, `test`, `docs`, `chore`, `ci` or `perf`.

By contributing you agree that your contribution is licensed under the [MIT License](LICENSE).

---

# Contribuindo com o Hephaestus

Issues e pull requests são bem-vindos em português ou inglês.

- **Bug:** abra uma issue com o comando ou a requisição que você rodou, o que saiu, o que era esperado e a saída de `hephaestus --version`. Tire antes tokens, hashes de senha e valores de ambiente.
- **Funcionalidade nova ou mudança de comportamento:** abra uma issue antes, para combinarmos o desenho antes do código.
- **Segurança:** pelo [SECURITY.md](SECURITY.md), nunca por issue pública.
- **Desenvolvimento:** Rust 1.93 ou mais novo. Os comandos que o CI roda estão na seção em inglês acima. O [docs/architecture.md](docs/architecture.md) explica os crates e como acrescentar uma rota.
- **Teste ponta a ponta:** o workflow `e2e` instala o binário num runner com systemd, PostgreSQL e Caddy. Ele exige root e muda a máquina: rode num host descartável ou deixe o CI fazer. Veja [docs/e2e.md](docs/e2e.md).
- **Release:** uma PR só dela, feita por quem mantém: `Unreleased` do `CHANGELOG.md` vira `## [x.y.z] - AAAA-MM-DD`, a versão sobe no `Cargo.toml` do workspace e no `Cargo.lock`, e depois do merge se cria a tag `vx.y.z` na `main`, que dispara o workflow de release. As notas vêm da seção do changelog, uma versão com `-` (`1.0.0-rc.1`) sai como pré-release e o workflow nunca troca os arquivos de uma versão publicada: lance outra versão.
- **Pull request:** uma mudança por PR, com testes. Mudança que pode abrir acesso antes fechado (permissão, papel, checagem de token, login do painel) precisa de teste mostrando que a negação continua negando. A documentação em `docs/` é em inglês; atualize-a e os dois READMEs quando mexer no que eles descrevem, e acrescente uma linha ao `CHANGELOG.md` em `Unreleased`. Código, comentários e logs são em inglês; comentários antigos ainda estão em português. Um texto que o usuário lê (CLI, painel, mensagens da API, MCP) passa por `tr`, com a versão em inglês e a em português lado a lado.
- **Commits:** `<tipo>(<escopo>): <descrição>`, com tipo `feat`, `fix`, `refactor`, `test`, `docs`, `chore`, `ci` ou `perf`.

Ao contribuir, você concorda que sua contribuição fica sob a [licença MIT](LICENSE).
