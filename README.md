# Hephaestus

Um binário Rust que gerencia apps Rust (API HTTP e PostgreSQL) numa VPS pequena, sem Docker.

Esta é a fundação: modelo de app, estado em SQLite, auditoria encadeada por hash, autorização pelo
[Themis](https://github.com/The-Hades-Organization/Themis), driver systemd e a API do daemon.

```
hephaestus daemon [--config /etc/hephaestus/config.toml]   # sobe o serviço
hephaestus status [--socket /run/hephaestus/api.sock]      # saúde e identidade, pelo socket
hephaestus version
```

- Arquitetura: [docs/arquitetura.md](docs/arquitetura.md)
- Decisões: [docs/decisoes.md](docs/decisoes.md)
- Config declarativa: [docs/declarativo.md](docs/declarativo.md)
- Saúde contínua: [docs/saude.md](docs/saude.md)
- Teste ponta a ponta: [docs/e2e.md](docs/e2e.md)
- Unit do daemon: [packaging/hephaestus.service](packaging/hephaestus.service)

Desenvolvimento: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings` e
`cargo test --workspace --locked`.

Binários: o workflow `release.yml` gera `hephaestus-x86_64-unknown-linux-musl` e
`hephaestus-aarch64-unknown-linux-musl` (com `SHA256SUMS`) em qualquer branch:
`gh workflow run release.yml --ref <branch>`. Numa tag `v*` ele também cria a GitHub release.
