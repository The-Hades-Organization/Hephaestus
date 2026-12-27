//! O caminho de volta: gera o `hephaestus.toml` do estado atual de um app. Nunca leva valor de
//! env nem token; só nomes de variáveis.

use std::fmt::Write;

use hephaestus_api::DECLARATIVE_FORMAT_VERSION;
use hephaestus_api::tr;

use super::AppState;

/// Texto TOML entre aspas, com escape.
fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Chave TOML: sem aspas só com `A-Za-z0-9_-` (a regra das chaves simples do TOML), com aspas no resto.
pub(super) fn key(text: &str) -> String {
    let bare = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if bare { text.to_string() } else { quote(text) }
}

fn list<T: AsRef<str>>(items: impl IntoIterator<Item = T>) -> String {
    let quoted: Vec<String> = items.into_iter().map(|i| quote(i.as_ref())).collect();
    format!("[{}]", quoted.join(", "))
}

/// O arquivo do estado atual: `plan` sobre ele dá "sem mudança".
pub fn export(state: &AppState) -> String {
    // `write!` em `String` não falha; o resultado é descartado de propósito.
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{}",
        tr!(
            "# hephaestus.toml: state of {} (secrets are left out)",
            "# hephaestus.toml: estado de {} (segredos ficam fora)",
            state.name
        )
    );
    let _ = writeln!(out, "version = {DECLARATIVE_FORMAT_VERSION}\n");
    let _ = writeln!(out, "[app]\nname = {}", quote(state.name.as_str()));
    let _ = writeln!(out, "port = {}", state.port);
    let _ = writeln!(out, "memory_max_mb = {}", state.memory_max_mb);
    let _ = writeln!(out, "cpu_quota_percent = {}", state.cpu_quota_percent);
    let _ = writeln!(out, "workdir_data = {}", state.workdir_data);
    let _ = writeln!(out, "instances = {}\n", state.instances);
    let _ = writeln!(
        out,
        "[deploy]\nstrategy = {}",
        quote(state.strategy.as_str())
    );
    let _ = writeln!(out, "drain_secs = {}", state.drain_secs);
    if let Some(url) = &state.health_url {
        let _ = writeln!(out, "health_url = {}", quote(url));
    }
    if let Some(github) = &state.github {
        let _ = writeln!(out, "\n[github]\nrepo = {}", quote(&github.repo));
        let _ = writeln!(out, "asset_pattern = {}", quote(&github.asset_pattern));
        if let Some(name) = &github.checksums_name {
            let _ = writeln!(out, "checksums_name = {}", quote(name));
        }
    }
    let _ = writeln!(out, "\n[database]\nprovision = {}", state.database);
    match &state.env_names {
        Some(names) => {
            let _ = writeln!(out, "\n[env]\nexpect = {}", list(names));
        }
        None => {
            let _ = writeln!(
                out,
                "{}",
                tr!(
                    "\n# [env] left out: the token does not have the app.env permission",
                    "\n# [env] omitido: o token não tem a permissão app.env"
                )
            );
        }
    }
    if state.domain.is_some() || !state.aliases.is_empty() || !state.headers.is_empty() {
        let _ = writeln!(out, "\n[domains]");
        if let Some(domain) = &state.domain {
            let _ = writeln!(out, "primary = {}", quote(domain.as_str()));
        }
        let _ = writeln!(
            out,
            "aliases = {}",
            list(state.aliases.iter().map(|a| a.as_str()))
        );
        for (host, rules) in &state.headers {
            let _ = writeln!(out, "\n[domains.headers.{}]", quote(host.as_str()));
            for (name, value) in rules {
                match value {
                    Some(value) => {
                        let _ = writeln!(out, "{} = {}", key(name), quote(value));
                    }
                    None => {
                        let _ = writeln!(out, "{} = false", key(name));
                    }
                }
            }
        }
    }
    out
}
