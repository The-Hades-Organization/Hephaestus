//! App screens and actions that talk directly to the `Manager`: Database tab (provision, backup, restore),
//! domain aliases, create app and remove app. The `Manager` decides the access and audits; the panel
//! validates the format, asks for the confirmation by name and redirects.

use askama::Template;
use axum::extract::{Form, Path, State};
use axum::response::{Html, IntoResponse, Redirect, Response};
use hephaestus_api::tr;
use hephaestus_api::{
    BackupKind, BackupView, CreateAppRequest, DatabaseView, DomainRequest, HeaderRequest,
    RemoveAppRequest, RestoreRequest, ScaleRequest,
};
use hephaestus_core::CoreError;
use serde::Deserialize;

use crate::auth::Session;
use crate::demo;
use crate::error::PanelError;
use crate::global_screens::{size_text, when_text};
use crate::state::{Chrome, PanelState};

const MAX_NAME_LEN: usize = 63;
const MAX_DOMAIN_LEN: usize = 253;
const MAX_BACKUP_ID_LEN: usize = 128;
const MIN_PORT: u16 = 1024;
const MEMORY_RANGE_MB: std::ops::RangeInclusive<u32> = 16..=16384;
const CPU_RANGE_PERCENT: std::ops::RangeInclusive<u32> = 5..=800;
const DEFAULT_MEMORY_MB: u32 = 256;
const DEFAULT_CPU_PERCENT: u32 = 100;

fn render<T: Template>(page: &T) -> Result<Html<String>, PanelError> {
    page.render().map(Html).map_err(|error| {
        tracing::error!(%error, "could not render the template");
        PanelError::Internal
    })
}

fn redirect(path: String) -> Response {
    ([("hx-redirect", path.clone())], Redirect::to(&path)).into_response()
}

/// Mutation: demo mode is read-only.
fn writable(state: &PanelState) -> Result<(), PanelError> {
    if state.demo {
        return Err(PanelError::Demo);
    }
    Ok(())
}

// ---- Database tab ----

pub struct BackupRow {
    pub id: String,
    pub kind: &'static str,
    pub created_at: String,
    pub size: String,
}

fn kind_label(kind: BackupKind) -> &'static str {
    match kind {
        BackupKind::Scheduled => tr("scheduled", "agendado"),
        BackupKind::Manual => "manual",
        BackupKind::PreRestore => tr("before a restore", "antes de restaurar"),
        // The type is `non_exhaustive`: a new kind appears with its wire name until it gets a label.
        other => other.as_str(),
    }
}

fn backup_row(backup: BackupView) -> BackupRow {
    BackupRow {
        kind: kind_label(backup.kind),
        size: size_text(backup.size_bytes),
        id: backup.id,
        created_at: when_text(&backup.created_at),
    }
}

pub struct DatabaseFacts {
    pub name: String,
    pub role: String,
    pub size: String,
}

#[derive(Template)]
#[template(path = "database.html")]
struct DatabasePage {
    chrome: Chrome,
    name: String,
    tab: &'static str,
    /// `false`: managed Postgres is not available on this host.
    available: bool,
    /// `None` with `available`: the app has no database yet.
    database: Option<DatabaseFacts>,
    backups: Vec<BackupRow>,
    /// The selected host is a peer: the screen only reads, the database actions belong to the local host.
    remote: bool,
}

fn facts(view: &DatabaseView) -> DatabaseFacts {
    DatabaseFacts {
        name: view.name.clone(),
        role: view.role.clone(),
        size: size_text(view.size_bytes),
    }
}

pub async fn database(
    State(state): State<PanelState>,
    session: Session,
    Path(name): Path<String>,
) -> Result<Html<String>, PanelError> {
    let caller = session.caller()?;
    let chrome = state.chrome(&session.info);
    if state.demo {
        let found = demo::databases().into_iter().find(|(app, _)| *app == name);
        let (database, backups) = match found {
            Some((_, view)) => (Some(facts(&view)), demo::backups(&view)),
            None => (None, Vec::new()),
        };
        demo::app(&name).ok_or(PanelError::NotFound)?;
        return render(&DatabasePage {
            chrome,
            name,
            tab: "database",
            available: true,
            database,
            backups: backups.into_iter().map(backup_row).collect(),
            remote: false,
        });
    }
    let remote = session.info.host.is_some();
    let target = name.clone();
    let (available, view, backups) = state
        .read(&session, move |backend| {
            backend.get_app(&caller, &target)?;
            match backend.get_database(&caller, &target) {
                Ok(view) => {
                    let list = backend.list_backups(&caller, &target)?;
                    Ok((true, Some(view), list.backups))
                }
                Err(CoreError::NotFound) => Ok((true, None, Vec::new())),
                // Without Postgres configured the `Manager` answers Conflict; without the service,
                // Unavailable.
                Err(CoreError::Unavailable(_) | CoreError::Conflict(_)) => {
                    Ok((false, None, Vec::new()))
                }
                Err(error) => Err(error),
            }
        })
        .await?;
    render(&DatabasePage {
        chrome,
        name,
        tab: "database",
        available,
        database: view.as_ref().map(facts),
        backups: backups.into_iter().map(backup_row).collect(),
        remote,
    })
}

pub async fn provision(
    State(state): State<PanelState>,
    session: Session,
    Path(name): Path<String>,
) -> Result<Response, PanelError> {
    writable(&state)?;
    let caller = session.caller()?;
    let target = name.clone();
    state
        .blocking(move |manager| manager.provision_database(&caller, &target))
        .await?;
    Ok(redirect(format!("/apps/{name}/database")))
}

pub async fn backup(
    State(state): State<PanelState>,
    session: Session,
    Path(name): Path<String>,
) -> Result<Response, PanelError> {
    writable(&state)?;
    let caller = session.caller()?;
    let target = name.clone();
    state
        .blocking(move |manager| manager.create_backup(&caller, &target))
        .await?;
    Ok(redirect(format!("/apps/{name}/database")))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreForm {
    backup: String,
    #[serde(default)]
    confirm: String,
}

/// The restore overwrites the database: the panel only passes it on if the typed name is the app's (the
/// `Manager` checks it again). An empty or too long backup id is refused at the edge.
pub async fn restore(
    State(state): State<PanelState>,
    session: Session,
    Path(name): Path<String>,
    Form(form): Form<RestoreForm>,
) -> Result<Response, PanelError> {
    if form.backup.is_empty() || form.backup.len() > MAX_BACKUP_ID_LEN || form.confirm != name {
        return Err(PanelError::Invalid);
    }
    writable(&state)?;
    let caller = session.caller()?;
    let target = name.clone();
    let request = RestoreRequest {
        backup: form.backup,
        confirm: form.confirm,
    };
    state
        .blocking(move |manager| manager.restore_database(&caller, &target, &request))
        .await?;
    Ok(redirect(format!("/apps/{name}/database")))
}

// ---- aliases ----

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AliasForm {
    #[serde(default)]
    host: String,
}

fn alias_host(form: AliasForm) -> Result<String, PanelError> {
    let host = form.host.trim().to_lowercase();
    if host.len() > MAX_DOMAIN_LEN || !crate::ops::valid_domain(&host) {
        return Err(PanelError::Invalid);
    }
    Ok(host)
}

pub async fn alias_add(
    State(state): State<PanelState>,
    session: Session,
    Path(name): Path<String>,
    Form(form): Form<AliasForm>,
) -> Result<Response, PanelError> {
    let host = alias_host(form)?;
    writable(&state)?;
    let caller = session.caller()?;
    let target = name.clone();
    state
        .blocking(move |manager| {
            manager.add_alias(&caller, &target, &DomainRequest { domain: host })
        })
        .await?;
    Ok(redirect(format!("/apps/{name}")))
}

pub async fn alias_remove(
    State(state): State<PanelState>,
    session: Session,
    Path(name): Path<String>,
    Form(form): Form<AliasForm>,
) -> Result<Response, PanelError> {
    let host = alias_host(form)?;
    writable(&state)?;
    let caller = session.caller()?;
    let target = name.clone();
    state
        .blocking(move |manager| manager.remove_alias(&caller, &target, &host))
        .await?;
    Ok(redirect(format!("/apps/{name}")))
}

// ---- response headers ----

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeaderForm {
    #[serde(default)]
    host: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    value: String,
    /// Checked: the header is removed from the app's response instead of getting a value.
    #[serde(default)]
    strip: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeaderRemoveForm {
    #[serde(default)]
    host: String,
    #[serde(default)]
    name: String,
}

pub async fn header_set(
    State(state): State<PanelState>,
    session: Session,
    Path(name): Path<String>,
    Form(form): Form<HeaderForm>,
) -> Result<Response, PanelError> {
    let host = form.host.trim().to_lowercase();
    if host.len() > MAX_DOMAIN_LEN || !crate::ops::valid_domain(&host) {
        return Err(PanelError::Invalid);
    }
    writable(&state)?;
    let caller = session.caller()?;
    let target = name.clone();
    // Name and value arrive as the operator typed them: the `Manager` validates the closed list and the value
    // format, and refuses with a stable code.
    let request = HeaderRequest {
        host,
        name: form.name.trim().to_string(),
        value: form.strip.is_none().then_some(form.value),
    };
    state
        .blocking(move |manager| manager.set_header(&caller, &target, &request))
        .await?;
    Ok(redirect(format!("/apps/{name}")))
}

pub async fn header_remove(
    State(state): State<PanelState>,
    session: Session,
    Path(name): Path<String>,
    Form(form): Form<HeaderRemoveForm>,
) -> Result<Response, PanelError> {
    let host = form.host.trim().to_lowercase();
    if host.len() > MAX_DOMAIN_LEN || !crate::ops::valid_domain(&host) {
        return Err(PanelError::Invalid);
    }
    writable(&state)?;
    let caller = session.caller()?;
    let target = name.clone();
    let header = form.name.trim().to_string();
    state
        .blocking(move |manager| manager.unset_header(&caller, &target, &host, &header))
        .await?;
    Ok(redirect(format!("/apps/{name}")))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrategyForm {
    #[serde(default)]
    strategy: String,
}

pub async fn strategy_set(
    State(state): State<PanelState>,
    session: Session,
    Path(name): Path<String>,
    Form(form): Form<StrategyForm>,
) -> Result<Response, PanelError> {
    let strategy = match form.strategy.as_str() {
        "default" => None,
        other => Some(hephaestus_api::DeployStrategy::parse(other).ok_or(PanelError::Invalid)?),
    };
    writable(&state)?;
    let caller = session.caller()?;
    let target = name.clone();
    let request = hephaestus_api::DeployStrategyRequest { strategy };
    state
        .blocking(move |manager| manager.set_deploy_strategy(&caller, &target, &request))
        .await?;
    Ok(redirect(format!("/apps/{name}")))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OptionsForm {
    #[serde(default)]
    health_url: String,
    #[serde(default)]
    drain_secs: String,
    #[serde(default)]
    github_repo: String,
    #[serde(default)]
    github_asset_pattern: String,
    #[serde(default)]
    github_checksums_name: String,
}

impl OptionsForm {
    /// An empty field deletes the stored choice and goes back to the daemon's file.
    fn request(&self) -> Result<hephaestus_api::DeployOptionsRequest, PanelError> {
        use hephaestus_api::DeployOption;
        let mut request = hephaestus_api::DeployOptionsRequest::default();
        match self.health_url.trim() {
            "" => request.clear.push(DeployOption::HealthUrl),
            url => request.health_url = Some(url.to_string()),
        }
        match self.drain_secs.trim() {
            "" => request.clear.push(DeployOption::DrainSecs),
            secs => request.drain_secs = Some(secs.parse().map_err(|_| PanelError::Invalid)?),
        }
        match (self.github_repo.trim(), self.github_asset_pattern.trim()) {
            ("", "") => request.clear.push(DeployOption::Github),
            ("", _) | (_, "") => return Err(PanelError::Invalid),
            (repo, pattern) => {
                request.github = Some(hephaestus_api::GithubOptions {
                    repo: repo.to_string(),
                    asset_pattern: pattern.to_string(),
                    checksums_name: Some(self.github_checksums_name.trim().to_string())
                        .filter(|name| !name.is_empty()),
                });
            }
        }
        Ok(request)
    }
}

pub async fn options_set(
    State(state): State<PanelState>,
    session: Session,
    Path(name): Path<String>,
    Form(form): Form<OptionsForm>,
) -> Result<Response, PanelError> {
    let request = form.request()?;
    writable(&state)?;
    let caller = session.caller()?;
    let target = name.clone();
    state
        .blocking(move |manager| manager.set_deploy_options(&caller, &target, &request))
        .await?;
    Ok(redirect(format!("/apps/{name}")))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LimitsForm {
    memory_max_mb: u32,
    cpu_quota_percent: u32,
}

pub async fn limits_set(
    State(state): State<PanelState>,
    session: Session,
    Path(name): Path<String>,
    Form(form): Form<LimitsForm>,
) -> Result<Response, PanelError> {
    writable(&state)?;
    let caller = session.caller()?;
    let target = name.clone();
    let request = hephaestus_api::LimitsRequest {
        memory_max_mb: Some(form.memory_max_mb),
        cpu_quota_percent: Some(form.cpu_quota_percent),
    };
    state
        .blocking(move |manager| manager.set_limits(&caller, &target, &request))
        .await?;
    Ok(redirect(format!("/apps/{name}")))
}

// ---- new app ----

#[derive(Template)]
#[template(path = "new_app.html")]
struct NewAppPage {
    chrome: Chrome,
    default_memory: u32,
    default_cpu: u32,
}

pub async fn new_app_form(
    State(state): State<PanelState>,
    session: Session,
) -> Result<Html<String>, PanelError> {
    render(&NewAppPage {
        chrome: state.chrome(&session.info),
        default_memory: DEFAULT_MEMORY_MB,
        default_cpu: DEFAULT_CPU_PERCENT,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewAppForm {
    name: String,
    port: u16,
    memory_max_mb: u32,
    cpu_quota_percent: u32,
    #[serde(default)]
    domain: String,
    #[serde(default)]
    workdir_data: Option<String>,
}

/// Validates the format at the edge; name and port in use, user and the other rules belong to the `Manager`.
fn parse_new_app(form: NewAppForm) -> Result<CreateAppRequest, PanelError> {
    let name = form.name.trim().to_string();
    let domain = form.domain.trim().to_lowercase();
    let domain = (!domain.is_empty()).then_some(domain);
    let bad_name = name.is_empty() || name.len() > MAX_NAME_LEN;
    let bad_domain = domain
        .as_deref()
        .is_some_and(|value| value.len() > MAX_DOMAIN_LEN || !crate::ops::valid_domain(value));
    if bad_name
        || bad_domain
        || form.port < MIN_PORT
        || !MEMORY_RANGE_MB.contains(&form.memory_max_mb)
        || !CPU_RANGE_PERCENT.contains(&form.cpu_quota_percent)
    {
        return Err(PanelError::Invalid);
    }
    Ok(CreateAppRequest {
        name,
        port: form.port,
        linux_user: None,
        memory_max_mb: form.memory_max_mb,
        cpu_quota_percent: form.cpu_quota_percent,
        domain,
        workdir_data: form.workdir_data.is_some(),
    })
}

pub async fn new_app(
    State(state): State<PanelState>,
    session: Session,
    Form(form): Form<NewAppForm>,
) -> Result<Response, PanelError> {
    let request = parse_new_app(form)?;
    writable(&state)?;
    let caller = session.caller()?;
    let name = request.name.clone();
    state
        .blocking(move |manager| manager.create_app(&caller, &request))
        .await?;
    Ok(redirect(format!("/apps/{name}")))
}

// ---- scale ----

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScaleForm {
    instances: u8,
    #[serde(default)]
    confirm: String,
}

/// The `Manager` checks the limit, the memory and the `confirm` when scaling down; this only builds the
/// request.
pub async fn scale(
    State(state): State<PanelState>,
    session: Session,
    Path(name): Path<String>,
    Form(form): Form<ScaleForm>,
) -> Result<Response, PanelError> {
    writable(&state)?;
    let caller = session.caller()?;
    let confirm = form.confirm.trim();
    let request = ScaleRequest {
        instances: form.instances,
        confirm: (!confirm.is_empty()).then(|| confirm.to_string()),
    };
    let target = name.clone();
    state
        .blocking(move |manager| manager.scale_app(&caller, &target, &request))
        .await?;
    Ok(redirect(format!("/apps/{name}")))
}

// ---- remove app ----

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoveForm {
    #[serde(default)]
    confirm: String,
    #[serde(default)]
    drop_database: Option<String>,
}

/// The removal deletes releases, env and the unit: it requires the typed name. The database is only removed
/// with the box checked.
pub async fn remove_app(
    State(state): State<PanelState>,
    session: Session,
    Path(name): Path<String>,
    Form(form): Form<RemoveForm>,
) -> Result<Response, PanelError> {
    if form.confirm != name {
        return Err(PanelError::Invalid);
    }
    writable(&state)?;
    let caller = session.caller()?;
    let request = RemoveAppRequest {
        confirm: form.confirm,
        drop_database: form.drop_database.is_some(),
    };
    state
        .blocking(move |manager| manager.remove_app(&caller, &name, &request))
        .await?;
    Ok(redirect("/".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(name: &str, port: u16) -> NewAppForm {
        NewAppForm {
            name: name.into(),
            port,
            memory_max_mb: 256,
            cpu_quota_percent: 100,
            domain: String::new(),
            workdir_data: None,
        }
    }

    #[test]
    fn a_well_formed_new_app_passes_with_no_domain() {
        let request = parse_new_app(form("notas", 4100)).unwrap();
        assert_eq!(request.domain, None);
        assert!(!request.workdir_data);
    }

    #[test]
    fn new_app_rejects_privileged_ports_and_empty_names() {
        assert!(parse_new_app(form("notas", 80)).is_err());
        assert!(parse_new_app(form("  ", 4100)).is_err());
        assert!(parse_new_app(form(&"a".repeat(MAX_NAME_LEN + 1), 4100)).is_err());
    }

    #[test]
    fn new_app_rejects_limits_outside_the_range_and_bad_domains() {
        let mut low_memory = form("notas", 4100);
        low_memory.memory_max_mb = 1;
        assert!(parse_new_app(low_memory).is_err());
        let mut zero_cpu = form("notas", 4100);
        zero_cpu.cpu_quota_percent = 0;
        assert!(parse_new_app(zero_cpu).is_err());
        let mut bad_domain = form("notas", 4100);
        bad_domain.domain = "https://a.com".into();
        assert!(parse_new_app(bad_domain).is_err());
    }

    #[test]
    fn alias_hosts_are_normalized_and_validated() {
        let host = |text: &str| alias_host(AliasForm { host: text.into() });
        assert_eq!(host(" App.Exemplo.com ").unwrap(), "app.exemplo.com");
        assert!(host("").is_err());
        assert!(host("a.com/x").is_err());
    }

    #[test]
    fn backup_kinds_have_portuguese_labels() {
        assert_eq!(kind_label(BackupKind::PreRestore), "before a restore");
        assert_eq!(kind_label(BackupKind::Manual), "manual");
    }
}
