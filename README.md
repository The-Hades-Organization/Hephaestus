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
- Unit do daemon: [packaging/hephaestus.service](packaging/hephaestus.service)

Desenvolvimento: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` e
`cargo test --workspace`.
