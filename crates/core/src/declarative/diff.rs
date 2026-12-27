//! Diff puro entre o arquivo e o estado atual. Sem E/S: o `plan` e o `apply` usam o mesmo
//! resultado, então o que o plano mostra é o que o `apply` tenta.

use std::collections::BTreeSet;

use hephaestus_api::tr;
use hephaestus_api::{ChangeAction, DeployOption, DeployStrategy, FieldChange, PlanReport};

use super::{AppState, Spec};
use crate::app::Domain;
use crate::authz::{
    PERM_APP_CREATE, PERM_APP_DEPLOY, PERM_APP_LIMITS, PERM_APP_MANAGE, PERM_APP_SCALE,
};
use crate::error::CoreError;

fn note_create_only() -> &'static str {
    tr(
        "only set when the app is created; there is no operation yet to change it on an \
     existing app",
        "só se define na criação do app; ainda não há operação para mudar num app existente",
    )
}

/// A operação que o `apply` chama para uma mudança. A ordem das variantes é a ordem segura do
/// `apply` (app → instâncias → banco → domínio → aliases → cabeçalhos → estratégia): ele ordena
/// as mudanças por `Target::rank`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    CreateApp,
    /// Campo que só se define na criação e vai junto com ela (porta, limites, workdir).
    WithCreate,
    Instances(u8),
    Database,
    Domain(Option<Domain>),
    AliasAdd(Domain),
    AliasRemove(Domain),
    HeaderSet {
        host: Domain,
        name: String,
        value: Option<String>,
    },
    HeaderUnset {
        host: Domain,
        name: String,
    },
    Strategy(DeployStrategy),
    /// Memória e CPU de um app existente (`app.limits.set`); o passo lê os dois valores do arquivo.
    Limits,
    /// `health_url`, `drain_secs` ou fonte GitHub (`deploy.options_set`); o passo lê o campo do
    /// arquivo (a fonte GitHub inteira, de uma vez).
    Options(DeployOption),
    /// Campo que a API não muda: o plano o mostra, o `apply` o salta.
    NotApplicable,
}

impl Target {
    /// A permissão da operação do core que o passo chama (a mesma que ela confere).
    pub const fn permission(&self) -> Option<&'static str> {
        match self {
            Self::CreateApp => Some(PERM_APP_CREATE),
            Self::Instances(_) => Some(PERM_APP_SCALE),
            Self::Database
            | Self::Domain(_)
            | Self::AliasAdd(_)
            | Self::AliasRemove(_)
            | Self::HeaderSet { .. }
            | Self::HeaderUnset { .. } => Some(PERM_APP_MANAGE),
            Self::Strategy(_) | Self::Options(_) => Some(PERM_APP_DEPLOY),
            Self::Limits => Some(PERM_APP_LIMITS),
            Self::WithCreate | Self::NotApplicable => None,
        }
    }

    /// Posição na ordem segura do `apply`.
    pub const fn rank(&self) -> u8 {
        match self {
            Self::CreateApp | Self::WithCreate => 0,
            Self::Limits => 0,
            Self::Instances(_) => 1,
            Self::Database => 2,
            Self::Domain(_) => 3,
            Self::AliasAdd(_) => 4,
            Self::AliasRemove(_) => 5,
            Self::HeaderSet { .. } => 6,
            Self::HeaderUnset { .. } => 7,
            Self::Strategy(_) | Self::Options(_) => 8,
            Self::NotApplicable => 9,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub view: FieldChange,
    pub target: Target,
}

struct Rows {
    rows: Vec<Change>,
}

impl Rows {
    fn push(
        &mut self,
        field: impl Into<String>,
        action: ChangeAction,
        from: Option<String>,
        to: Option<String>,
        target: Target,
    ) {
        let applicable = target != Target::NotApplicable || action == ChangeAction::Unchanged;
        self.rows.push(Change {
            view: FieldChange {
                field: field.into(),
                action,
                from,
                to,
                applicable,
                note: None,
            },
            target,
        });
    }

    fn note(&mut self, note: &str) {
        if let Some(last) = self.rows.last_mut() {
            last.view.note = Some(note.to_string());
        }
    }

    /// Campo comparável por igualdade, sem operação própria no `apply`.
    fn scalar<T: PartialEq + ToString>(
        &mut self,
        field: &str,
        wanted: Option<T>,
        current: Option<T>,
        target: impl FnOnce(&T) -> Target,
        note: &str,
    ) {
        let Some(wanted) = wanted else { return };
        let to = Some(wanted.to_string());
        let from = current.as_ref().map(ToString::to_string);
        match &current {
            Some(value) if *value == wanted => {
                self.push(
                    field,
                    ChangeAction::Unchanged,
                    from,
                    to,
                    Target::NotApplicable,
                );
            }
            Some(_) => {
                let target = target(&wanted);
                let blocked = target == Target::NotApplicable;
                self.push(field, ChangeAction::Change, from, to, target);
                if blocked {
                    self.note(note);
                }
            }
            None => {
                let target = target(&wanted);
                let blocked = target == Target::NotApplicable;
                self.push(field, ChangeAction::Create, from, to, target);
                if blocked {
                    self.note(note);
                }
            }
        }
    }
}

/// Porta e workdir: num app novo vão junto com a criação; num app existente nada os muda.
fn create_only(current: Option<&AppState>) -> Target {
    if current.is_none() {
        Target::WithCreate
    } else {
        Target::NotApplicable
    }
}

/// Memória e CPU: junto com a criação, ou `app.limits.set` num app existente.
fn limits_target(current: Option<&AppState>) -> Target {
    if current.is_none() {
        Target::WithCreate
    } else {
        Target::Limits
    }
}

/// Compara o arquivo com o estado atual. `state: None` é um app que ainda não existe.
pub fn diff(spec: &Spec, state: Option<&AppState>) -> Result<Vec<Change>, CoreError> {
    let mut rows = Rows { rows: Vec::new() };
    match state {
        None => {
            let missing: Vec<&str> = [
                ("app.port", spec.port.is_none()),
                ("app.memory_max_mb", spec.memory_max_mb.is_none()),
                ("app.cpu_quota_percent", spec.cpu_quota_percent.is_none()),
            ]
            .into_iter()
            .filter_map(|(field, absent)| absent.then_some(field))
            .collect();
            if !missing.is_empty() {
                return Err(CoreError::invalid(tr!(
                    "app {} does not exist; to create it, the file needs {}",
                    "o app {} não existe; para criá-lo o arquivo precisa de {}",
                    spec.name,
                    missing.join(", ")
                )));
            }
            rows.push(
                "app",
                ChangeAction::Create,
                None,
                Some(spec.name.to_string()),
                Target::CreateApp,
            );
        }
        Some(_) => rows.push(
            "app",
            ChangeAction::Unchanged,
            Some(spec.name.to_string()),
            Some(spec.name.to_string()),
            Target::NotApplicable,
        ),
    }
    let current = state;
    rows.scalar(
        "app.port",
        spec.port,
        current.map(|s| s.port),
        |_| create_only(current),
        note_create_only(),
    );
    rows.scalar(
        "app.memory_max_mb",
        spec.memory_max_mb,
        current.map(|s| s.memory_max_mb),
        |_| limits_target(current),
        "",
    );
    rows.scalar(
        "app.cpu_quota_percent",
        spec.cpu_quota_percent,
        current.map(|s| s.cpu_quota_percent),
        |_| limits_target(current),
        "",
    );
    rows.scalar(
        "app.workdir_data",
        spec.workdir_data,
        current.map(|s| s.workdir_data),
        |_| create_only(current),
        note_create_only(),
    );
    instances(&mut rows, spec, current);
    database(&mut rows, spec, current);
    domains(&mut rows, spec, current);
    headers(&mut rows, spec, current);
    if let Some(wanted) = spec.strategy {
        rows.scalar(
            "deploy.strategy",
            Some(wanted.as_str()),
            current.map(|s| s.strategy.as_str()),
            |_| Target::Strategy(wanted),
            "",
        );
    }
    rows.scalar(
        "deploy.drain_secs",
        spec.drain_secs,
        current.map(|s| s.drain_secs),
        |_| Target::Options(DeployOption::DrainSecs),
        "",
    );
    rows.scalar(
        "deploy.health_url",
        spec.health_url.clone(),
        current.and_then(|s| s.health_url.clone()),
        |_| Target::Options(DeployOption::HealthUrl),
        "",
    );
    github(&mut rows, spec, current);
    Ok(rows.rows)
}

fn instances(rows: &mut Rows, spec: &Spec, current: Option<&AppState>) {
    let Some(wanted) = spec.instances else { return };
    let from = current.map(|s| s.instances);
    let action = match from {
        Some(n) if n == wanted => ChangeAction::Unchanged,
        Some(n) if n > wanted => ChangeAction::Remove,
        Some(_) => ChangeAction::Change,
        None if wanted == 1 => ChangeAction::Unchanged,
        None => ChangeAction::Create,
    };
    let target = if action == ChangeAction::Unchanged {
        Target::NotApplicable
    } else {
        Target::Instances(wanted)
    };
    // `Remove` (reduzir) tira instâncias do ar e exige confirmação no `apply`.
    rows.push(
        "app.instances",
        action,
        Some(from.unwrap_or(1).to_string()),
        Some(wanted.to_string()),
        target,
    );
}

fn database(rows: &mut Rows, spec: &Spec, current: Option<&AppState>) {
    let Some(wanted) = spec.database else { return };
    let exists = current.is_some_and(|s| s.database);
    let (action, target) = match (wanted, exists) {
        (true, false) => (ChangeAction::Create, Target::Database),
        _ => (ChangeAction::Unchanged, Target::NotApplicable),
    };
    rows.push(
        "database.provision",
        action,
        Some(exists.to_string()),
        Some(wanted.to_string()),
        target,
    );
    if !wanted && exists {
        rows.note(tr(
            "the database exists and stays: the file never removes a database (use the \
         remove command)",
            "o banco existe e fica: o arquivo nunca remove banco (use o comando de remoção)",
        ));
    }
}

fn domains(rows: &mut Rows, spec: &Spec, current: Option<&AppState>) {
    if let Some(wanted) = &spec.domain {
        let from = current.and_then(|s| s.domain.clone());
        let action = match &from {
            Some(domain) if domain == wanted => ChangeAction::Unchanged,
            Some(_) => ChangeAction::Change,
            None => ChangeAction::Create,
        };
        let target = if action == ChangeAction::Unchanged {
            Target::NotApplicable
        } else {
            Target::Domain(Some(wanted.clone()))
        };
        rows.push(
            "domains.primary",
            action,
            from.map(|d| d.to_string()),
            Some(wanted.to_string()),
            target,
        );
    }
    let Some(wanted) = &spec.aliases else { return };
    let have: BTreeSet<Domain> = current.map(|s| s.aliases.clone()).unwrap_or_default();
    for alias in wanted.difference(&have) {
        rows.push(
            format!("domains.aliases.{alias}"),
            ChangeAction::Create,
            None,
            Some(alias.to_string()),
            Target::AliasAdd(alias.clone()),
        );
    }
    for alias in have.difference(wanted) {
        rows.push(
            format!("domains.aliases.{alias}"),
            ChangeAction::Remove,
            Some(alias.to_string()),
            None,
            Target::AliasRemove(alias.clone()),
        );
    }
    for alias in wanted.intersection(&have) {
        rows.push(
            format!("domains.aliases.{alias}"),
            ChangeAction::Unchanged,
            Some(alias.to_string()),
            Some(alias.to_string()),
            Target::NotApplicable,
        );
    }
}

fn show(value: &Option<String>) -> String {
    value
        .clone()
        .unwrap_or_else(|| tr("(remove from the response)", "(remover da resposta)").to_string())
}

/// Os cabeçalhos de um host listado no arquivo são exaustivos: regra que existe e não está no
/// arquivo sai. Host que o arquivo não lista fica como está.
fn headers(rows: &mut Rows, spec: &Spec, current: Option<&AppState>) {
    let Some(wanted) = &spec.headers else { return };
    for (host, rules) in wanted {
        let have = current.and_then(|s| s.headers.get(host));
        for (name, value) in rules {
            let field = format!("domains.headers.{host}.{name}");
            let from = have.and_then(|h| h.get(name));
            match from {
                Some(existing) if existing == value => rows.push(
                    field,
                    ChangeAction::Unchanged,
                    Some(show(existing)),
                    Some(show(value)),
                    Target::NotApplicable,
                ),
                other => rows.push(
                    field,
                    if other.is_some() {
                        ChangeAction::Change
                    } else {
                        ChangeAction::Create
                    },
                    other.map(show),
                    Some(show(value)),
                    Target::HeaderSet {
                        host: host.clone(),
                        name: name.clone(),
                        value: value.clone(),
                    },
                ),
            }
        }
        for (name, existing) in have.into_iter().flatten() {
            if !rules.contains_key(name) {
                rows.push(
                    format!("domains.headers.{host}.{name}"),
                    ChangeAction::Remove,
                    Some(show(existing)),
                    None,
                    Target::HeaderUnset {
                        host: host.clone(),
                        name: name.clone(),
                    },
                );
            }
        }
    }
}

fn github(rows: &mut Rows, spec: &Spec, current: Option<&AppState>) {
    let Some(wanted) = &spec.github else { return };
    let have = current.and_then(|s| s.github.as_ref());
    let pairs = [
        (
            "github.repo",
            Some(wanted.repo.clone()),
            have.map(|g| g.repo.clone()),
        ),
        (
            "github.asset_pattern",
            Some(wanted.asset_pattern.clone()),
            have.map(|g| g.asset_pattern.clone()),
        ),
        (
            "github.checksums_name",
            wanted.checksums_name.clone(),
            have.and_then(|g| g.checksums_name.clone()),
        ),
    ];
    for (field, wanted, current) in pairs {
        rows.scalar(
            field,
            wanted,
            current,
            |_| Target::Options(DeployOption::Github),
            "",
        );
    }
}

/// Variáveis declaradas em `env.expect` que o app ainda não tem. Só nomes: o valor nunca passa
/// por aqui.
pub fn env_warnings(spec: &Spec, current: Option<&AppState>) -> Vec<String> {
    let Some(expected) = &spec.env_expected else {
        return Vec::new();
    };
    let have = match current {
        Some(state) => {
            match &state.env_names {
                Some(names) => Some(names),
                None => {
                    return vec![
                    tr("without the app.env permission the declared env variables are not checked", "sem a permissão app.env não confiro as variáveis de env declaradas")
                        .to_string(),
                ];
                }
            }
        }
        None => None,
    };
    expected
        .iter()
        .filter(|name| !have.is_some_and(|have| have.contains(*name)))
        .map(|name| {
            tr!(
                "env variable declared and missing: {name}",
                "variável de env declarada e ausente: {name}"
            )
        })
        .collect()
}

/// Monta o relatório do plano a partir do diff.
pub fn plan_report(
    spec: &Spec,
    state: Option<&AppState>,
    changes: &[Change],
    file_sha256: String,
) -> PlanReport {
    let pending = |c: &&Change| c.view.action.is_pending();
    let applicable = changes.iter().filter(pending).filter(|c| c.view.applicable);
    PlanReport {
        version: hephaestus_api::DECLARATIVE_FORMAT_VERSION,
        app: spec.name.to_string(),
        app_exists: state.is_some(),
        file_sha256,
        pending: applicable.clone().count(),
        not_applicable: changes
            .iter()
            .filter(pending)
            .filter(|c| !c.view.applicable)
            .count(),
        removals: applicable
            .filter(|c| {
                // Trocar o domínio primário tira o antigo do ar: pede confirmação como remoção.
                c.view.action == ChangeAction::Remove
                    || (c.view.field == "domains.primary" && c.view.action == ChangeAction::Change)
            })
            .count(),
        changes: changes.iter().map(|c| c.view.clone()).collect(),
        warnings: env_warnings(spec, state),
    }
}
