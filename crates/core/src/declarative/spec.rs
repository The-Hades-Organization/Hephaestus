//! `hephaestus.toml`: reading and validation. Absent field = not managed (`None`); what is in the
//! file is validated here, at the boundary, with line and field in the error.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use hephaestus_api::tr;
use hephaestus_api::{DECLARATIVE_FORMAT_VERSION, DeployStrategy};
use serde::Deserialize;
use toml::Spanned;

use crate::app::{AppName, CPU_QUOTA_PERCENT_RANGE, Domain, MEMORY_MAX_MB_RANGE};
use crate::deploy::github::{GithubSource, valid_repo};
use crate::deploy::overrides::MAX_DRAIN_SECS;
use crate::env::valid_key;
use crate::error::CoreError;
use crate::headers::{parse_name, parse_value};

/// Cap of the file: the body comes from outside (API, MCP, panel) and is read whole.
pub const MAX_SPEC_BYTES: usize = 64 * 1024;
const MAX_ENV_NAMES: usize = 256;
const MAX_ALIASES: usize = 8;

/// Error reading the file, with the position of what caused it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecError {
    pub line: usize,
    pub column: usize,
    /// Field in the format of the file (`app.port`), when known.
    pub field: Option<String>,
    pub message: String,
}

impl std::fmt::Display for SpecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}",
            tr!(
                "line {}, column {}",
                "linha {}, coluna {}",
                self.line,
                self.column
            )
        )?;
        if let Some(field) = &self.field {
            write!(f, "{}", tr!(", field `{field}`", ", campo `{field}`"))?;
        }
        write!(f, ": {}", self.message)
    }
}

impl From<SpecError> for CoreError {
    fn from(error: SpecError) -> Self {
        Self::Invalid(error.to_string())
    }
}

/// GitHub release source declared in the file (no token and no key: secrets do not go in).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GithubSpec {
    pub repo: String,
    pub asset_pattern: String,
    pub checksums_name: Option<String>,
}

/// What the file describes about an app. Each `None` means "leave it alone".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    pub name: AppName,
    pub port: Option<u16>,
    pub memory_max_mb: Option<u32>,
    pub cpu_quota_percent: Option<u32>,
    pub workdir_data: Option<bool>,
    pub instances: Option<u8>,
    pub strategy: Option<DeployStrategy>,
    pub drain_secs: Option<u64>,
    pub health_url: Option<String>,
    pub github: Option<GithubSpec>,
    pub database: Option<bool>,
    /// Names (never values) of the expected env variables.
    pub env_expected: Option<BTreeSet<String>>,
    pub domain: Option<Domain>,
    pub aliases: Option<BTreeSet<Domain>>,
    /// Host → name → value; `None` removes the header from the app's response.
    pub headers: Option<BTreeMap<Domain, BTreeMap<String, Option<String>>>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    version: Spanned<i64>,
    app: Spanned<RawApp>,
    deploy: Option<RawDeploy>,
    github: Option<Spanned<RawGithub>>,
    database: Option<RawDatabase>,
    env: Option<RawEnv>,
    domains: Option<RawDomains>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawApp {
    name: Spanned<String>,
    port: Option<Spanned<i64>>,
    memory_max_mb: Option<Spanned<i64>>,
    cpu_quota_percent: Option<Spanned<i64>>,
    workdir_data: Option<bool>,
    instances: Option<Spanned<i64>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDeploy {
    strategy: Option<Spanned<String>>,
    drain_secs: Option<Spanned<i64>>,
    health_url: Option<Spanned<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGithub {
    repo: Spanned<String>,
    asset_pattern: Spanned<String>,
    checksums_name: Option<Spanned<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDatabase {
    provision: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEnv {
    expect: Option<Vec<Spanned<String>>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDomains {
    primary: Option<Spanned<String>>,
    aliases: Option<Vec<Spanned<String>>>,
    headers: Option<BTreeMap<String, BTreeMap<String, Spanned<toml::Value>>>>,
}

/// Converts a position in bytes to line and column (base 1).
fn locate(text: &str, offset: usize) -> (usize, usize) {
    let end = offset.min(text.len());
    let head = text.as_bytes().get(..end).unwrap_or_default();
    let line = head.iter().filter(|b| **b == b'\n').count() + 1;
    let column = head.iter().rev().take_while(|b| **b != b'\n').count() + 1;
    (line, column)
}

struct Reader<'a> {
    text: &'a str,
}

impl Reader<'_> {
    fn fail(&self, span: &Range<usize>, field: &str, message: impl Into<String>) -> SpecError {
        let (line, column) = locate(self.text, span.start);
        SpecError {
            line,
            column,
            field: Some(field.to_string()),
            message: message.into(),
        }
    }

    fn number<T: TryFrom<i64>>(
        &self,
        value: &Spanned<i64>,
        field: &str,
        what: &str,
    ) -> Result<T, SpecError> {
        T::try_from(*value.get_ref()).map_err(|_| {
            self.fail(
                &value.span(),
                field,
                tr!("{what} out of range", "{what} fora do intervalo"),
            )
        })
    }

    fn ranged(
        &self,
        value: &Spanned<i64>,
        field: &str,
        range: &RangeInclusive32,
    ) -> Result<u32, SpecError> {
        let number: u32 = self.number(value, field, tr("value", "valor"))?;
        if range.contains(&number) {
            Ok(number)
        } else {
            Err(self.fail(
                &value.span(),
                field,
                tr!(
                    "must be between {} and {}",
                    "deve estar entre {} e {}",
                    range.start(),
                    range.end()
                ),
            ))
        }
    }

    fn core<T>(
        &self,
        result: Result<T, CoreError>,
        span: &Range<usize>,
        field: &str,
    ) -> Result<T, SpecError> {
        result.map_err(|error| self.fail(span, field, error.to_string()))
    }
}

type RangeInclusive32 = std::ops::RangeInclusive<u32>;

impl Spec {
    /// Reads and validates the text. Never writes anything and never queries the server.
    pub fn parse(text: &str) -> Result<Self, SpecError> {
        if text.len() > MAX_SPEC_BYTES {
            return Err(SpecError {
                line: 1,
                column: 1,
                field: None,
                message: tr!(
                    "file larger than {MAX_SPEC_BYTES} bytes",
                    "arquivo maior que {MAX_SPEC_BYTES} bytes"
                ),
            });
        }
        let raw: RawFile = toml::from_str(text).map_err(|error| {
            let (line, column) = error.span().map_or((1, 1), |span| locate(text, span.start));
            // The TOML error does not carry the path; the key on the line gives the field.
            let field = text
                .lines()
                .nth(line - 1)
                .and_then(|row| row.split_once('='))
                .map(|(key, _)| key.trim().to_string())
                .filter(|key| !key.is_empty());
            SpecError {
                line,
                column,
                field,
                message: error.message().to_string(),
            }
        })?;
        Reader { text }.build(raw)
    }
}

impl Reader<'_> {
    fn build(&self, raw: RawFile) -> Result<Spec, SpecError> {
        if *raw.version.get_ref() != i64::from(DECLARATIVE_FORMAT_VERSION) {
            return Err(self.fail(
                &raw.version.span(),
                "version",
                tr!(
                    "only version = {DECLARATIVE_FORMAT_VERSION} is supported",
                    "só entendo version = {DECLARATIVE_FORMAT_VERSION}"
                ),
            ));
        }
        let app = raw.app.into_inner();
        let name = self.core(
            AppName::parse(app.name.get_ref()),
            &app.name.span(),
            "app.name",
        )?;
        let port = match &app.port {
            Some(port) => {
                let value: u16 = self.number(port, "app.port", tr("port", "porta"))?;
                if value == 0 {
                    return Err(self.fail(
                        &port.span(),
                        "app.port",
                        tr("port 0 is not valid", "porta 0 não vale"),
                    ));
                }
                Some(value)
            }
            None => None,
        };
        let memory_max_mb = match &app.memory_max_mb {
            Some(value) => Some(self.ranged(value, "app.memory_max_mb", &MEMORY_MAX_MB_RANGE)?),
            None => None,
        };
        let cpu_quota_percent = match &app.cpu_quota_percent {
            Some(value) => {
                Some(self.ranged(value, "app.cpu_quota_percent", &CPU_QUOTA_PERCENT_RANGE)?)
            }
            None => None,
        };
        let instances = match &app.instances {
            Some(value) => {
                let count: u8 =
                    self.number(value, "app.instances", tr("instances", "instâncias"))?;
                if count == 0 {
                    return Err(self.fail(
                        &value.span(),
                        "app.instances",
                        tr("at least 1", "no mínimo 1"),
                    ));
                }
                Some(count)
            }
            None => None,
        };
        let (strategy, drain_secs, health_url) = self.deploy(raw.deploy)?;
        Ok(Spec {
            name,
            port,
            memory_max_mb,
            cpu_quota_percent,
            workdir_data: app.workdir_data,
            instances,
            strategy,
            drain_secs,
            health_url,
            github: self.github(raw.github)?,
            database: raw.database.and_then(|database| database.provision),
            env_expected: self.env(raw.env)?,
            domain: None,
            aliases: None,
            headers: None,
        })
        .and_then(|spec| self.domains(spec, raw.domains))
    }

    #[allow(clippy::type_complexity)]
    fn deploy(
        &self,
        deploy: Option<RawDeploy>,
    ) -> Result<(Option<DeployStrategy>, Option<u64>, Option<String>), SpecError> {
        let Some(deploy) = deploy else {
            return Ok((None, None, None));
        };
        let strategy = match &deploy.strategy {
            Some(text) => Some(DeployStrategy::parse(text.get_ref()).ok_or_else(|| {
                self.fail(
                    &text.span(),
                    "deploy.strategy",
                    tr(
                        "use \"blue_green\" or \"restart\"",
                        "use \"blue_green\" ou \"restart\"",
                    ),
                )
            })?),
            None => None,
        };
        let drain_secs = match &deploy.drain_secs {
            Some(value) => {
                let secs: u64 =
                    self.number(value, "deploy.drain_secs", tr("seconds", "segundos"))?;
                if secs > MAX_DRAIN_SECS {
                    return Err(self.fail(
                        &value.span(),
                        "deploy.drain_secs",
                        tr!("at most {MAX_DRAIN_SECS}", "no máximo {MAX_DRAIN_SECS}"),
                    ));
                }
                Some(secs)
            }
            None => None,
        };
        let health_url = match &deploy.health_url {
            Some(url) => {
                let parsed = crate::deploy::http::LoopbackUrl::parse(url.get_ref());
                // Normalized (with the final `/`): it is the form that the current state returns.
                Some(
                    self.core(parsed, &url.span(), "deploy.health_url")?
                        .as_text(),
                )
            }
            None => None,
        };
        Ok((strategy, drain_secs, health_url))
    }

    fn github(&self, github: Option<Spanned<RawGithub>>) -> Result<Option<GithubSpec>, SpecError> {
        let Some(github) = github else {
            return Ok(None);
        };
        let span = github.span();
        let github = github.into_inner();
        if !valid_repo(github.repo.get_ref()) {
            return Err(self.fail(
                &github.repo.span(),
                "github.repo",
                tr("use owner/name", "use dono/nome"),
            ));
        }
        let checksums = github.checksums_name.as_ref().map(|c| c.get_ref().as_str());
        let source = GithubSource::new(
            github.repo.get_ref(),
            github.asset_pattern.get_ref(),
            checksums,
        );
        self.core(source, &span, "github")?;
        Ok(Some(GithubSpec {
            repo: github.repo.into_inner(),
            asset_pattern: github.asset_pattern.into_inner(),
            checksums_name: github.checksums_name.map(Spanned::into_inner),
        }))
    }

    fn env(&self, env: Option<RawEnv>) -> Result<Option<BTreeSet<String>>, SpecError> {
        let Some(names) = env.and_then(|env| env.expect) else {
            return Ok(None);
        };
        if names.len() > MAX_ENV_NAMES {
            return Err(SpecError {
                line: 1,
                column: 1,
                field: Some("env.expect".to_string()),
                message: tr!(
                    "at most {MAX_ENV_NAMES} names",
                    "no máximo {MAX_ENV_NAMES} nomes"
                ),
            });
        }
        let mut set = BTreeSet::new();
        for name in &names {
            if !valid_key(name.get_ref()) {
                return Err(self.fail(
                    &name.span(),
                    "env.expect",
                    tr(
                        "invalid variable name (letters, digits and _; no value here)",
                        "nome de variável inválido (letras, dígitos e _; sem valor aqui)",
                    ),
                ));
            }
            set.insert(name.get_ref().clone());
        }
        Ok(Some(set))
    }

    fn domains(&self, mut spec: Spec, domains: Option<RawDomains>) -> Result<Spec, SpecError> {
        let Some(domains) = domains else {
            return Ok(spec);
        };
        if let Some(primary) = &domains.primary {
            let parsed = Domain::parse(primary.get_ref());
            spec.domain = Some(self.core(parsed, &primary.span(), "domains.primary")?);
        }
        if let Some(aliases) = &domains.aliases {
            if aliases.len() > MAX_ALIASES {
                return Err(SpecError {
                    line: 1,
                    column: 1,
                    field: Some("domains.aliases".to_string()),
                    message: tr!(
                        "at most {MAX_ALIASES} aliases",
                        "no máximo {MAX_ALIASES} aliases"
                    ),
                });
            }
            let mut set = BTreeSet::new();
            for alias in aliases {
                let parsed = Domain::parse(alias.get_ref());
                set.insert(self.core(parsed, &alias.span(), "domains.aliases")?);
            }
            spec.aliases = Some(set);
        }
        if let Some(headers) = domains.headers {
            spec.headers = Some(self.headers(headers, &spec)?);
        }
        Ok(spec)
    }

    fn headers(
        &self,
        headers: BTreeMap<String, BTreeMap<String, Spanned<toml::Value>>>,
        spec: &Spec,
    ) -> Result<BTreeMap<Domain, BTreeMap<String, Option<String>>>, SpecError> {
        let mut out = BTreeMap::new();
        for (host, rules) in headers {
            let field = format!("domains.headers.{host}");
            let host = Domain::parse(&host).map_err(|error| SpecError {
                line: 1,
                column: 1,
                field: Some(field.clone()),
                message: error.to_string(),
            })?;
            let known = spec.domain.as_ref() == Some(&host)
                || spec
                    .aliases
                    .as_ref()
                    .is_some_and(|aliases| aliases.contains(&host));
            if !known && (spec.domain.is_some() || spec.aliases.is_some()) {
                return Err(SpecError {
                    line: 1,
                    column: 1,
                    field: Some(field),
                    message: tr(
                        "the host is neither the primary domain nor a declared alias",
                        "o host não é o domínio principal nem um alias declarado",
                    )
                    .to_string(),
                });
            }
            let mut by_name = BTreeMap::new();
            for (name, value) in rules {
                let field = format!("domains.headers.{host}.{name}");
                let normalized = self.core(parse_name(&name), &value.span(), &field)?;
                let value = match value.get_ref() {
                    toml::Value::String(text) => {
                        Some(self.core(parse_value(text), &value.span(), &field)?)
                    }
                    toml::Value::Boolean(false) => None,
                    _ => {
                        return Err(self.fail(
                            &value.span(),
                            &field,
                            tr(
                                "use a text, or false to remove the header from the response",
                                "use um texto, ou false para remover o cabeçalho da resposta",
                            ),
                        ));
                    }
                };
                by_name.insert(normalized, value);
            }
            out.insert(host, by_name);
        }
        Ok(out)
    }
}
