//! Human output of the commands. Pure functions: they receive the API types and return text.

use hephaestus_api::tr;
use hephaestus_api::{
    AppView, AuditEntryView, AvailabilityReport, AvailabilityState, BackupView, DaemonStatus,
    DatabaseView, DeployOutcome, DeployReport, EffectView, EnvDiffView, EnvHistoryView,
    EnvRollbackView, EnvView, EventPage, GrantList, GrantSubject, Health, LogLine, ObservedState,
    ReleaseView, RemoteReleaseList, RemoveAppReport, RestoreView, VerifyReport, WhoAmI,
};
use serde::Serialize;

/// Name of the enum as it goes on the wire (`running`, `allow`...).
fn label<T: Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| "?".to_string())
}

fn dash(value: Option<&str>) -> &str {
    value.unwrap_or("-")
}

pub fn status(health: &Health, me: &WhoAmI, daemon: Option<&DaemonStatus>) -> String {
    let mut text = tr!(
        "daemon: {} (version {})\n{}",
        "daemon: {} (versão {})\n{}",
        health.status,
        health.version,
        whoami(me)
    );
    if let Some(daemon) = daemon {
        text.push('\n');
        text.push_str(&daemon_block(daemon));
    }
    text
}

fn daemon_block(daemon: &DaemonStatus) -> String {
    let mut lines = vec![tr!(
        "up for: {} (pid {}, since {})",
        "no ar há: {} (pid {}, desde {})",
        uptime(daemon.uptime_secs),
        daemon.pid,
        daemon.started_at
    )];
    if let Some(current) = &daemon.current {
        if let Some(rss) = current.rss_bytes {
            lines.push(tr!(
                "process memory: {}",
                "memória do processo: {}",
                human_size(rss)
            ));
        }
        if let Some(cpu) = current.cpu_percent {
            lines.push(format!("CPU: {cpu:.1}%"));
        }
    }
    let peak = match (daemon.memory_peak_bytes, daemon.memory_limit_bytes) {
        (Some(peak), Some(limit)) => tr!(
            "{} of {} ({:.0}%)",
            "{} de {} ({:.0}%)",
            human_size(peak),
            human_size(limit),
            daemon.peak_ratio.unwrap_or_default() * 100.0
        ),
        (Some(peak), None) => tr!("{} (no limit)", "{} (sem teto)", human_size(peak)),
        _ => "-".to_string(),
    };
    lines.push(tr!(
        "peak memory since startup: {peak}",
        "pico de memória desde a subida: {peak}"
    ));
    if daemon.peak_warning {
        lines.push(
            tr(
                "WARNING: the peak went over 80% of MemoryMax",
                "AVISO: o pico passou de 80% do MemoryMax",
            )
            .to_string(),
        );
    }
    lines.join("\n")
}

fn uptime(secs: u64) -> String {
    let (days, hours, minutes) = (secs / 86_400, secs % 86_400 / 3_600, secs % 3_600 / 60);
    match (days, hours) {
        (0, 0) => format!("{minutes} min"),
        (0, _) => format!("{hours} h {minutes} min"),
        _ => format!("{days} d {hours} h"),
    }
}

pub fn whoami(me: &WhoAmI) -> String {
    let roles = if me.roles.is_empty() {
        "-".to_string()
    } else {
        me.roles.join(", ")
    };
    tr!(
        "actor: {}\ninterface: {}\nroles: {roles}",
        "ator: {}\ninterface: {}\npapéis: {roles}",
        me.actor,
        me.interface
    )
}

pub fn app_table(apps: &[AppView]) -> String {
    if apps.is_empty() {
        return tr("no apps", "nenhum app").to_string();
    }
    let rows: Vec<[String; 6]> = apps
        .iter()
        .map(|app| {
            [
                app.name.clone(),
                label(&app.observed_state),
                label(&app.desired_state),
                instance_ratio(app),
                app.port.to_string(),
                dash(app.current_release.as_deref()).to_string(),
            ]
        })
        .collect();
    table(
        [
            tr("NAME", "NOME"),
            tr("STATE", "ESTADO"),
            tr("DESIRED", "DESEJADO"),
            "INST.",
            tr("PORT", "PORTA"),
            "RELEASE",
        ],
        &rows,
    )
}

/// `n/m`: instances up out of the total. A server without instances in the response counts as one.
fn instance_ratio(app: &AppView) -> String {
    if app.instances.is_empty() {
        let running = usize::from(app.observed_state == ObservedState::Running);
        return format!("{running}/1");
    }
    let running = app
        .instances
        .iter()
        .filter(|instance| instance.observed_state == ObservedState::Running)
        .count();
    format!("{running}/{}", app.instances.len())
}

fn instance_lines(app: &AppView) -> Vec<String> {
    if app.instances.len() < 2 {
        return Vec::new();
    }
    let rows: Vec<[String; 4]> = app
        .instances
        .iter()
        .map(|instance| {
            [
                instance.index.to_string(),
                instance.port.to_string(),
                label(&instance.observed_state),
                instance
                    .memory_bytes
                    .map_or_else(|| "-".to_string(), human_size),
            ]
        })
        .collect();
    let mut lines = vec![tr!("instances: {}", "instâncias: {}", instance_ratio(app))];
    lines.extend(
        table(
            [
                "#",
                tr("PORT", "PORTA"),
                tr("STATE", "ESTADO"),
                tr("MEMORY", "MEMÓRIA"),
            ],
            &rows,
        )
        .lines()
        .map(|line| format!("  {line}")),
    );
    lines
}

pub fn plan_report(report: &hephaestus_api::PlanReport) -> String {
    let mut lines = vec![format!(
        "app {} ({})",
        report.app,
        if report.app_exists {
            tr("exists", "existe")
        } else {
            tr("will be created", "será criado")
        }
    )];
    let rows: Vec<[String; 4]> = report
        .changes
        .iter()
        .filter(|change| change.action.is_pending())
        .map(|change| {
            [
                change.action.as_str().to_string(),
                change.field.clone(),
                change.from.clone().unwrap_or_else(|| "-".to_string()),
                change.to.clone().unwrap_or_else(|| "-".to_string()),
            ]
        })
        .collect();
    if rows.is_empty() {
        lines.push(tr("no change", "sem mudança").to_string());
    } else {
        lines.push(table(
            [
                tr("ACTION", "AÇÃO"),
                tr("FIELD", "CAMPO"),
                tr("FROM", "DE"),
                tr("TO", "PARA"),
            ],
            &rows,
        ));
        lines.push(tr!(
            "{} to apply, {} out of the API's reach, {} take something offline",
            "{} a aplicar, {} fora do alcance da API, {} tiram algo do ar",
            report.pending,
            report.not_applicable,
            report.removals
        ));
    }
    for change in report.changes.iter().filter(|c| !c.applicable) {
        if let Some(note) = &change.note {
            lines.push(tr!(
                "not applicable: {}: {note}",
                "não aplicável: {}: {note}",
                change.field
            ));
        }
    }
    for warning in &report.warnings {
        lines.push(tr!("warning: {warning}", "aviso: {warning}"));
    }
    lines.join("\n")
}

pub fn apply_report(report: &hephaestus_api::ApplyReport) -> String {
    let mut lines = Vec::new();
    for step in &report.steps {
        let status = match step.status {
            hephaestus_api::StepStatus::Applied => tr("applied", "aplicado"),
            hephaestus_api::StepStatus::Skipped => tr("skipped", "pulado"),
            hephaestus_api::StepStatus::Failed => tr("failed", "falhou"),
            _ => tr("unknown", "desconhecido"),
        };
        lines.push(match &step.detail {
            Some(detail) => format!("{status:<9} {}: {detail}", step.field),
            None => format!("{status:<9} {}", step.field),
        });
    }
    if lines.is_empty() {
        lines.push(tr("nothing to apply", "nada a aplicar").to_string());
    }
    for warning in &report.plan.warnings {
        lines.push(tr!("warning: {warning}", "aviso: {warning}"));
    }
    lines.join("\n")
}

pub fn header_list(list: &hephaestus_api::HeaderList) -> String {
    if list.headers.is_empty() {
        return tr("no headers", "nenhum cabeçalho").to_string();
    }
    let rows: Vec<[String; 3]> = list
        .headers
        .iter()
        .map(|header| {
            [
                header.host.clone(),
                header.name.clone(),
                match &header.value {
                    Some(value) if header.is_ignored() => {
                        tr!("{value} (not applied)", "{value} (não aplicado)")
                    }
                    Some(value) => value.clone(),
                    None => tr("(removed from the response)", "(removido da resposta)").to_string(),
                },
            ]
        })
        .collect();
    table(
        ["HOST", tr("HEADER", "CABEÇALHO"), tr("VALUE", "VALOR")],
        &rows,
    )
}

pub fn domain_list(list: &hephaestus_api::DomainList) -> String {
    if list.domains.is_empty() {
        return tr("no domains", "nenhum domínio").to_string();
    }
    let rows: Vec<[String; 5]> = list
        .domains
        .iter()
        .map(|domain| {
            let certificate = &domain.certificate;
            [
                domain.host.clone(),
                domain.app.clone(),
                certificate.state.as_str().to_string(),
                dash(certificate.not_after.as_deref()).to_string(),
                dash(certificate.issuer.as_deref()).to_string(),
            ]
        })
        .collect();
    table(
        [
            "HOST",
            "APP",
            tr("CERTIFICATE", "CERTIFICADO"),
            tr("VALID UNTIL", "VÁLIDO ATÉ"),
            tr("ISSUER", "EMISSOR"),
        ],
        &rows,
    )
}

pub fn app_detail(app: &AppView) -> String {
    let mut lines = vec![
        tr!("name: {}", "nome: {}", app.name),
        tr!(
            "state: {} (desired: {})",
            "estado: {} (desejado: {})",
            label(&app.observed_state),
            label(&app.desired_state)
        ),
        tr!("port: {}", "porta: {}", app.port),
        tr!("user: {}", "usuário: {}", app.linux_user),
        tr!(
            "max memory: {} MB",
            "memória máx.: {} MB",
            app.memory_max_mb
        ),
        tr!("max CPU: {}%", "CPU máx.: {}%", app.cpu_quota_percent),
        tr!("domain: {}", "domínio: {}", dash(app.domain.as_deref())),
        format!(
            "aliases: {}",
            dash(
                (!app.aliases.is_empty())
                    .then(|| app.aliases.join(", "))
                    .as_deref()
            )
        ),
        format!("release: {}", dash(app.current_release.as_deref())),
        tr!("created at: {}", "criado em: {}", app.created_at),
    ];
    if let Some(bytes) = app.memory_bytes {
        lines.push(tr!(
            "memory in use: {}",
            "memória em uso: {}",
            human_size(bytes)
        ));
    }
    lines.extend(instance_lines(app));
    lines.join("\n")
}

pub fn env_view(view: &EnvView) -> String {
    if view.vars.is_empty() {
        return tr("no variables", "nenhuma variável").to_string();
    }
    view.vars
        .iter()
        .map(|var| format!("{}={}", var.name, var.value))
        .collect::<Vec<_>>()
        .join("\n")
}

fn name_list(label: &str, names: &[String]) -> Option<String> {
    (!names.is_empty()).then(|| format!("{label} {}", names.join(", ")))
}

fn name_changes(added: &[String], removed: &[String], changed: &[String]) -> Vec<String> {
    [
        name_list("+", added),
        name_list("-", removed),
        name_list("~", changed),
    ]
    .into_iter()
    .flatten()
    .collect()
}

pub fn env_history(view: &EnvHistoryView) -> String {
    if view.versions.is_empty() {
        return tr("no versions", "nenhuma versão").to_string();
    }
    let mut lines = vec![
        tr(
            "VERSION  WHEN  WHO  VIA  ORIGIN  NAMES",
            "VERSÃO  QUANDO  QUEM  VIA  ORIGEM  NOMES",
        )
        .to_string(),
    ];
    for version in &view.versions {
        let origin = match version.restored_from {
            Some(from) => format!("{} (v{from})", version.origin.as_str()),
            None => version.origin.as_str().to_string(),
        };
        let names = name_changes(&version.added, &version.removed, &version.changed).join("; ");
        lines.push(format!(
            "{}  {}  {}  {}  {}  {}",
            version.version,
            version.at,
            version.actor,
            version.interface,
            origin,
            dash(Some(names.as_str()).filter(|names| !names.is_empty())),
        ));
    }
    lines.push(tr!(
        "retention: last {} versions",
        "retenção: últimas {} versões",
        view.retention
    ));
    lines.join("\n")
}

pub fn env_diff(view: &EnvDiffView) -> String {
    let changes = name_changes(&view.added, &view.removed, &view.changed);
    let head = format!("v{} → v{}", view.from, view.to);
    if changes.is_empty() {
        return tr!(
            "{head}: no difference in names or values",
            "{head}: sem diferença de nomes ou valores"
        );
    }
    format!("{head}\n{}", changes.join("\n"))
}

pub fn env_rollback(view: &EnvRollbackView) -> String {
    let changes = name_changes(&view.added, &view.removed, &view.changed);
    let mut text = tr!(
        "env restored from version {}; new version {}",
        "env restaurado da versão {}; nova versão {}",
        view.restored_from,
        view.version
    );
    if !changes.is_empty() {
        text.push('\n');
        text.push_str(&changes.join("\n"));
    }
    text
}

pub fn release_table(releases: &[ReleaseView]) -> String {
    if releases.is_empty() {
        return tr("no releases", "nenhuma release").to_string();
    }
    let mut lines = vec![
        tr(
            "CURRENT  VERSION  ARCH  SIZE  CREATED AT  BY",
            "ATUAL  VERSÃO  ARQ  TAMANHO  CRIADA EM  POR",
        )
        .to_string(),
    ];
    for release in releases {
        lines.push(format!(
            "{}  {}  {}  {} MB  {}  {}",
            if release.current { "*" } else { " " },
            release.version,
            release.arch,
            release.size_bytes / (1024 * 1024),
            release.created_at,
            dash(release.published_by.as_deref()),
        ));
    }
    lines.join("\n")
}

pub fn remote_release_table(list: &RemoteReleaseList) -> String {
    if list.releases.is_empty() {
        return tr!("no releases in {}", "nenhuma release em {}", list.repo);
    }
    let mut lines = vec![tr!(
        "{}\nTAG  PUBLISHED  ASSET  INSTALLED",
        "{}\nTAG  PUBLICADA  ASSET  INSTALADA",
        list.repo
    )];
    for release in &list.releases {
        let tag = if release.prerelease {
            tr!("{} (pre)", "{} (pré)", release.tag)
        } else {
            release.tag.clone()
        };
        lines.push(format!(
            "{}  {}  {}  {}",
            tag,
            dash(release.published_at.as_deref()),
            release
                .asset
                .as_deref()
                .unwrap_or(tr("no asset for this host", "sem asset para este host")),
            if release.installed {
                tr("yes", "sim")
            } else {
                tr("no", "não")
            },
        ));
    }
    lines.join("\n")
}

pub fn deploy_report(report: &DeployReport) -> String {
    let mut lines = vec![match report.outcome {
        DeployOutcome::Activated => tr!(
            "release {} active",
            "release {} ativa",
            report.release.version
        ),
        DeployOutcome::RolledBack => tr!(
            "release {} did not come up; running: {}",
            "release {} não subiu; no ar: {}",
            report.release.version,
            dash(report.current.as_deref())
        ),
        _ => tr!(
            "release {}: unknown outcome",
            "release {}: resultado desconhecido",
            report.release.version
        ),
    }];
    lines.push(tr!(
        "health: {}",
        "saúde: {}",
        if report.health_ok {
            "ok"
        } else {
            tr("failed", "falhou")
        }
    ));
    if let Some(strategy) = report.strategy {
        lines.push(tr!("strategy: {}", "estratégia: {}", strategy.as_str()));
    }
    if let Some(notice) = &report.notice {
        lines.push(tr!("notice: {notice}", "aviso: {notice}"));
    }
    if let Some(reason) = &report.reason {
        lines.push(tr!("reason: {reason}", "motivo: {reason}"));
    }
    if let Some(drain) = &report.drain {
        lines.push(drain_line(drain));
    }
    if let Some(warning) = &report.migration_warning {
        lines.push(tr!(
            "migration warning: {warning}",
            "aviso de migração: {warning}"
        ));
    }
    if !report.migration_check.is_empty() {
        lines.push(tr!(
            "migration check:\n{}",
            "checagem da migração:\n{}",
            report.migration_check.join("\n")
        ));
    }
    if let Some(output) = &report.migration_output {
        lines.push(tr!("migration:\n{output}", "migração:\n{output}"));
    }
    lines.join("\n")
}

/// One line with the drain measurements; `?` where the connection count could not be read.
pub fn drain_line(drain: &hephaestus_api::DrainReport) -> String {
    let count = |value: Option<u32>| value.map_or_else(|| "?".to_string(), |n| n.to_string());
    tr!(
        "drain: {} connections at the start, {} ms (limit {} ms), {} cut by the limit",
        "drenagem: {} conexões no início, {} ms (prazo {} ms), {} cortadas pelo prazo",
        count(drain.connections_at_start),
        drain.drained_ms,
        drain.deadline_ms,
        count(drain.connections_cut)
    )
}

pub fn strategy_view(view: &hephaestus_api::DeployStrategyView) -> String {
    use hephaestus_api::StrategySource;
    let source = match view.source {
        StrategySource::Chosen => tr("chosen", "escolhida"),
        StrategySource::Config => tr("from the configuration file", "do arquivo de configuração"),
        StrategySource::Default => tr("default", "padrão"),
        _ => tr("unknown", "desconhecida"),
    };
    let mut text = tr!(
        "deploy strategy: {} ({source})",
        "estratégia de deploy: {} ({source})",
        view.strategy.as_str()
    );
    if let Some(effective) = view
        .effective
        .filter(|effective| *effective != view.strategy)
    {
        text.push_str(&tr!(
            "\nin effect today: {}, because {}",
            "\nvale hoje: {}, porque {}",
            effective.as_str(),
            view.reason
                .as_deref()
                .unwrap_or(tr("one condition does not hold", "uma condição não vale"))
        ));
    }
    text
}

pub fn deploy_options_view(view: &hephaestus_api::DeployOptionsView) -> String {
    use hephaestus_api::StrategySource;
    let source = |source: StrategySource| match source {
        StrategySource::Chosen => tr("chosen", "escolhida"),
        StrategySource::Config => tr("from the configuration file", "do arquivo de configuração"),
        StrategySource::Default => tr("default", "padrão"),
        _ => tr("unknown", "desconhecida"),
    };
    let github = match &view.github.value {
        Some(github) => format!(
            "{} ({}, checksums {})",
            github.repo,
            github.asset_pattern,
            github.checksums_name.as_deref().unwrap_or("SHA256SUMS")
        ),
        None => tr("not set", "não definida").to_string(),
    };
    [
        format!(
            "health_url: {} ({})",
            view.health_url
                .value
                .as_deref()
                .unwrap_or(tr("not set", "não definida")),
            source(view.health_url.source)
        ),
        format!(
            "drain_secs: {} ({})",
            view.drain_secs
                .value
                .map_or(tr("not set", "não definida").to_string(), |secs| secs
                    .to_string()),
            source(view.drain_secs.source)
        ),
        tr!(
            "GitHub source: {github} ({})",
            "fonte GitHub: {github} ({})",
            source(view.github.source)
        ),
    ]
    .join("\n")
}

pub fn log_line(line: &LogLine) -> String {
    format!("{} {}", line.at, line.message)
}

pub fn audit_table(entries: &[AuditEntryView]) -> String {
    if entries.is_empty() {
        return tr("no records", "nenhum registro").to_string();
    }
    let rows: Vec<[String; 6]> = entries
        .iter()
        .map(|entry| {
            [
                entry.id.to_string(),
                entry.at.clone(),
                entry.actor.clone(),
                dash(entry.operation.as_deref().or(Some(entry.action.as_str()))).to_string(),
                entry.object.clone(),
                dash(entry.result.as_deref().or(Some(entry.outcome.as_str()))).to_string(),
            ]
        })
        .collect();
    table(
        [
            "ID",
            tr("WHEN", "QUANDO"),
            tr("ACTOR", "ATOR"),
            tr("OPERATION", "OPERAÇÃO"),
            tr("OBJECT", "OBJETO"),
            tr("RESULT", "RESULTADO"),
        ],
        &rows,
    )
}

pub fn verify(report: &VerifyReport) -> String {
    if report.ok {
        return tr!(
            "intact trail: {} records checked",
            "trilha íntegra: {} registros conferidos",
            report.checked
        );
    }
    tr!(
        "trail with a problem: {} at record {} ({} checked before it)",
        "trilha com problema: {} no registro {} ({} conferidos antes)",
        dash(report.reason.as_deref()),
        report
            .first_bad_id
            .map_or_else(|| "?".to_string(), |id| id.to_string()),
        report.checked
    )
}

pub fn grants(list: &GrantList) -> String {
    let mut lines = vec!["GRANTS".to_string()];
    if list.grants.is_empty() {
        lines.push(tr("  none", "  nenhum").to_string());
    }
    for grant in &list.grants {
        let target = match &grant.target.id {
            Some(id) => format!("{}:{id}", grant.target.kind),
            None => grant.target.kind.clone(),
        };
        let effect = match grant.effect {
            EffectView::Allow => "allow",
            EffectView::Deny => "deny",
        };
        lines.push(tr!(
            "  {}  {effect}  {}  {}  on {target}",
            "  {}  {effect}  {}  {}  em {target}",
            grant.id,
            subject(&grant.subject),
            grant.permission
        ));
    }
    lines.push(tr("ROLES", "PAPÉIS").to_string());
    if list.assignments.is_empty() {
        lines.push(tr("  none", "  nenhum").to_string());
    }
    for assignment in &list.assignments {
        lines.push(format!("  {}  {}", assignment.subject, assignment.role));
    }
    lines.join("\n")
}

fn subject(subject: &GrantSubject) -> String {
    match subject {
        GrantSubject::User { id } => format!("user:{id}"),
        GrantSubject::Role { id } => format!("role:{id}"),
        GrantSubject::Any => "any".to_string(),
    }
}

/// Table of left-aligned columns, separated by two spaces.
fn table<const N: usize>(header: [&str; N], rows: &[[String; N]]) -> String {
    let mut widths = header.map(|cell| cell.chars().count());
    for row in rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.chars().count());
        }
    }
    let format_row = |cells: [&str; N]| {
        cells
            .iter()
            .zip(widths)
            .map(|(cell, width)| format!("{cell:<width$}"))
            .collect::<Vec<_>>()
            .join("  ")
            .trim_end()
            .to_string()
    };
    let mut lines = vec![format_row(header)];
    lines.extend(
        rows.iter()
            .map(|row| format_row(row.each_ref().map(String::as_str))),
    );
    lines.join("\n")
}

pub fn database_view(view: &DatabaseView) -> String {
    let last_backup = view.last_backup.as_ref().map_or_else(
        || "-".to_string(),
        |backup| format!("{} ({})", backup.id, backup.created_at),
    );
    [
        tr!("database: {}", "banco: {}", view.name),
        tr!("role: {}", "papel: {}", view.role),
        tr!("size: {}", "tamanho: {}", human_size(view.size_bytes)),
        tr!("last backup: {last_backup}", "último backup: {last_backup}"),
    ]
    .join("\n")
}

pub fn backup_view(backup: &BackupView) -> String {
    tr!(
        "backup {} ({}, {}) at {}",
        "backup {} ({}, {}) em {}",
        backup.id,
        label(&backup.kind),
        human_size(backup.size_bytes),
        backup.created_at
    )
}

pub fn backup_table(backups: &[BackupView]) -> String {
    if backups.is_empty() {
        return tr("no backups", "nenhum backup").to_string();
    }
    let rows: Vec<[String; 4]> = backups
        .iter()
        .map(|backup| {
            [
                backup.id.clone(),
                label(&backup.kind),
                human_size(backup.size_bytes),
                backup.created_at.clone(),
            ]
        })
        .collect();
    table(
        [
            "ID",
            tr("KIND", "TIPO"),
            tr("SIZE", "TAMANHO"),
            tr("CREATED AT", "CRIADO EM"),
        ],
        &rows,
    )
}

pub fn remove_report(report: &RemoveAppReport) -> String {
    let mut lines = vec![tr!("removed: {}", "removido: {}", report.name)];
    if report.database_dropped {
        lines.push(tr("database: removed", "banco: removido").to_string());
        if let Some(backup) = &report.final_backup {
            lines.push(tr!("final backup: {backup}", "backup final: {backup}"));
        }
    } else {
        lines.push(tr("database: kept", "banco: mantido").to_string());
    }
    lines.join("\n")
}

pub fn restore_view(view: &RestoreView) -> String {
    [
        tr!("restored: {}", "restaurado: {}", view.restored_backup),
        tr!(
            "safety backup: {}",
            "backup de segurança: {}",
            view.safety_backup
        ),
        tr!(
            "health: {}",
            "saúde: {}",
            if view.healthy {
                "ok"
            } else {
                tr("failed", "falhou")
            }
        ),
    ]
    .join("\n")
}

/// Size with a readable unit: bytes below 1 KB, KB below 1 MB, MB with one decimal below 10 MB and
/// whole MB from there on (truncated, never rounded up).
fn human_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * KB;
    if bytes < KB {
        return format!("{bytes} B");
    }
    if bytes < MB {
        return format!("{} KB", bytes / KB);
    }
    if bytes < 10 * MB {
        let tenths = bytes * 10 / MB;
        return tr!("{}.{} MB", "{},{} MB", tenths / 10, tenths % 10);
    }
    format!("{} MB", bytes / MB)
}

fn state_label(state: AvailabilityState) -> &'static str {
    match state {
        AvailabilityState::Healthy => tr("healthy", "saudável"),
        AvailabilityState::Unhealthy => tr("down", "fora do ar"),
        AvailabilityState::Stopped => tr("stopped", "parada"),
        _ => tr("no checks", "sem checagem"),
    }
}

fn percent(value: Option<f64>) -> String {
    value.map_or_else(|| "-".to_string(), |value| format!("{value:.2}%"))
}

fn duration(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3_599 => format!("{}min", secs / 60),
        3_600..=86_399 => format!("{}h{:02}min", secs / 3_600, secs % 3_600 / 60),
        _ => format!("{}d{:02}h", secs / 86_400, secs % 86_400 / 3_600),
    }
}

/// Timeline: one event per line, newest first.
pub fn events(page: &EventPage, with_app: bool) -> String {
    if page.events.is_empty() {
        return tr("no events in the period", "nenhum evento no período").to_string();
    }
    let mut out = String::new();
    for event in &page.events {
        out.push_str(&event.at);
        if with_app {
            out.push_str(&format!("  {}", event.app));
        }
        out.push_str(&format!("  {}", event.kind.as_str()));
        if let Some(release) = &event.release {
            out.push_str(&format!("  {release}"));
        }
        if let Some(detail) = &event.detail {
            out.push_str(&format!("  {detail}"));
        }
        if let Some(actor) = &event.actor {
            out.push_str(&format!("  [{actor}]"));
        }
        out.push('\n');
    }
    if let Some(next) = page.next_before_id {
        out.push_str(&tr!(
            "there are more events: use a larger --limit or narrow it with --since (next id: \
             {next})",
            "há mais eventos: use --limit maior ou estreite com --since (próximo id: {next})"
        ));
    }
    out.trim_end().to_string()
}

/// Availability of an app: the current state, the three windows and the latest incidents.
pub fn availability(report: &AvailabilityReport) -> String {
    let mut out = format!("{}: {}", report.app, state_label(report.state));
    if let Some(since) = &report.since {
        out.push_str(&tr!(" since {since}", " desde {since}"));
    }
    if let Some(detail) = &report.detail {
        out.push_str(&format!(" ({detail})"));
    }
    out.push_str(&tr!(
        "\nlast check: {}",
        "\núltima checagem: {}",
        dash(report.last_check_at.as_deref())
    ));
    if let Some(latency) = report.latency_ms {
        out.push_str(&format!(" ({latency} ms)"));
    }
    out.push_str(&tr!(
        "\navailability: 24h {}  7d {}  30d {}",
        "\ndisponibilidade: 24h {}  7d {}  30d {}",
        percent(report.availability.last_24h),
        percent(report.availability.last_7d),
        percent(report.availability.last_30d)
    ));
    if report.incidents.is_empty() {
        out.push_str(tr("\nincidents: none", "\nincidentes: nenhum"));
    } else {
        out.push_str(tr("\nincidents:", "\nincidentes:"));
        for incident in &report.incidents {
            let end = incident.ended_at.as_deref().map_or_else(
                || tr("ongoing", "em aberto").to_string(),
                |at| tr!("until {at}", "até {at}"),
            );
            out.push_str(&format!(
                "\n  {} {end} ({}) {}",
                incident.started_at,
                duration(incident.duration_secs),
                incident.detail.as_deref().unwrap_or("")
            ));
        }
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use hephaestus_api::{DesiredState, EnvOrigin, EnvVarView, EnvVersionView, ObservedState};

    use super::*;

    #[test]
    fn drain_line_shows_the_measures_and_a_question_mark_when_unmeasured() {
        let measured = hephaestus_api::DrainReport {
            deadline_ms: 30_000,
            connections_at_start: Some(4),
            drained_ms: 1_200,
            connections_cut: Some(0),
        };
        assert_eq!(
            drain_line(&measured),
            "drain: 4 connections at the start, 1200 ms (limit 30000 ms), 0 cut by the limit"
        );
        let unmeasured = hephaestus_api::DrainReport {
            connections_at_start: None,
            connections_cut: None,
            ..measured
        };
        assert!(drain_line(&unmeasured).contains("? connections at the start"));
        assert!(drain_line(&unmeasured).contains("? cut"));
    }

    #[test]
    fn strategy_view_names_the_strategy_and_where_it_came_from() {
        use hephaestus_api::{DeployStrategy, DeployStrategyView, StrategySource};
        let view = |strategy, source| DeployStrategyView {
            strategy,
            source,
            effective: None,
            reason: None,
        };
        assert_eq!(
            strategy_view(&view(DeployStrategy::BlueGreen, StrategySource::Chosen)),
            "deploy strategy: blue_green (chosen)"
        );
        assert_eq!(
            strategy_view(&view(DeployStrategy::Restart, StrategySource::Config)),
            "deploy strategy: restart (from the configuration file)"
        );
        assert_eq!(
            strategy_view(&view(DeployStrategy::Restart, StrategySource::Default)),
            "deploy strategy: restart (default)"
        );
    }

    fn daemon(peak: u64, ratio: f64, warning: bool) -> DaemonStatus {
        DaemonStatus {
            version: "1.0.0".into(),
            pid: 42,
            started_at: "2026-03-10T10:00:00Z".into(),
            uptime_secs: 90_000,
            memory_limit_bytes: Some(64 * 1024 * 1024),
            memory_peak_bytes: Some(peak),
            peak_ratio: Some(ratio),
            peak_warning: warning,
            current: None,
            range: hephaestus_api::MetricsRange::Hour,
            step_secs: 60,
            points: Vec::new(),
        }
    }

    fn health_and_me() -> (Health, WhoAmI) {
        (
            Health {
                status: "ok".into(),
                version: "1.0.0".into(),
            },
            WhoAmI {
                actor: "cli:root".into(),
                interface: "cli".into(),
                roles: vec!["admin".into()],
            },
        )
    }

    #[test]
    fn status_without_the_daemon_block_is_what_it_was() {
        let (health, me) = health_and_me();
        let text = status(&health, &me, None);
        assert!(!text.contains("peak"));
    }

    #[test]
    fn status_shows_uptime_peak_and_the_warning_only_when_set() {
        let (health, me) = health_and_me();
        let calm = status(&health, &me, Some(&daemon(20 * 1024 * 1024, 0.31, false)));
        assert!(calm.contains("up for: 1 d 1 h"), "{calm}");
        assert!(
            calm.contains("peak memory since startup: 20 MB of 64 MB (31%)"),
            "{calm}"
        );
        assert!(!calm.contains("WARNING"));
        let hot = status(&health, &me, Some(&daemon(60 * 1024 * 1024, 0.94, true)));
        assert!(hot.contains("WARNING"), "{hot}");
    }

    fn app(name: &str, release: Option<&str>) -> AppView {
        AppView {
            name: name.to_string(),
            port: 8080,
            linux_user: format!("hph-{name}"),
            memory_max_mb: 128,
            cpu_quota_percent: 50,
            domain: None,
            aliases: Vec::new(),
            desired_state: DesiredState::Running,
            observed_state: ObservedState::Failed,
            current_release: release.map(str::to_string),
            created_at: "2026-03-10T10:00:00Z".to_string(),
            memory_bytes: None,
            cpu_usage_usec: None,
            restarts: None,
            exit_code: None,
            active_since: None,
            instances: Vec::new(),
        }
    }

    #[test]
    fn app_table_aligns_columns_and_marks_missing_release() {
        let text = app_table(&[app("blog", Some("1.2.0")), app("api-gateway", None)]);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[0],
            "NAME         STATE   DESIRED  INST.  PORT  RELEASE"
        );
        assert_eq!(lines[1], "blog         failed  running  0/1    8080  1.2.0");
        assert_eq!(lines[2], "api-gateway  failed  running  0/1    8080  -");
    }

    fn instance(index: u8, state: ObservedState) -> hephaestus_api::InstanceView {
        hephaestus_api::InstanceView {
            index,
            port: 20_000 + u16::from(index),
            observed_state: state,
            memory_bytes: Some(10 * 1024 * 1024),
            cpu_usage_usec: None,
            restarts: None,
        }
    }

    #[test]
    fn app_table_counts_running_instances_over_total() {
        let mut scaled = app("blog", None);
        scaled.instances = vec![
            instance(0, ObservedState::Running),
            instance(1, ObservedState::Running),
            instance(2, ObservedState::Stopped),
        ];
        let text = app_table(&[scaled]);
        assert!(text.lines().nth(1).unwrap().contains("2/3"), "{text}");
    }

    #[test]
    fn app_detail_lists_instances_only_when_there_are_several() {
        let mut scaled = app("blog", None);
        assert!(!app_detail(&scaled).contains("instances"));
        scaled.instances = vec![
            instance(0, ObservedState::Running),
            instance(1, ObservedState::Failed),
        ];
        let text = app_detail(&scaled);
        assert!(text.contains("instances: 1/2"), "{text}");
        assert!(text.contains("20001"), "{text}");
    }

    #[test]
    fn empty_collections_say_so() {
        assert_eq!(app_table(&[]), "no apps");
        assert_eq!(audit_table(&[]), "no records");
        assert_eq!(env_view(&EnvView { vars: vec![] }), "no variables");
    }

    #[test]
    fn env_view_shows_only_redacted_values() {
        let view = EnvView {
            vars: vec![EnvVarView {
                name: "TOKEN".to_string(),
                value: hephaestus_api::ENV_REDACTED.to_string(),
            }],
        };
        assert_eq!(env_view(&view), "TOKEN=***");
    }

    #[test]
    fn verify_reports_the_first_bad_record() {
        let ok = VerifyReport {
            ok: true,
            checked: 12,
            first_bad_id: None,
            reason: None,
        };
        assert_eq!(verify(&ok), "intact trail: 12 records checked");
        let bad = VerifyReport {
            ok: false,
            checked: 3,
            first_bad_id: Some(4),
            reason: Some("tampered".to_string()),
        };
        assert_eq!(
            verify(&bad),
            "trail with a problem: tampered at record 4 (3 checked before it)"
        );
    }

    #[test]
    fn grants_list_shows_subject_target_and_effect() {
        let list = GrantList {
            grants: vec![hephaestus_api::GrantView {
                id: "g1".to_string(),
                subject: GrantSubject::Role {
                    id: "operator".to_string(),
                },
                permission: "app.manage".to_string(),
                target: hephaestus_api::GrantTarget {
                    kind: "app".to_string(),
                    id: Some("blog".to_string()),
                },
                effect: EffectView::Deny,
            }],
            assignments: vec![],
        };
        let text = grants(&list);
        assert!(
            text.contains("g1  deny  role:operator  app.manage  on app:blog"),
            "{text}"
        );
        assert!(text.ends_with("ROLES\n  none"), "{text}");
    }

    #[test]
    fn size_picks_a_unit_that_does_not_round_to_zero() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(1024), "1 KB");
        assert_eq!(human_size(266_240), "260 KB");
        assert_eq!(human_size(1024 * 1024 - 1), "1023 KB");
        assert_eq!(human_size(1024 * 1024), "1.0 MB");
        assert_eq!(human_size(3 * 1024 * 1024 + 600 * 1024), "3.5 MB");
        assert_eq!(human_size(10 * 1024 * 1024 - 1), "9.9 MB");
        assert_eq!(human_size(10 * 1024 * 1024), "10 MB");
        assert_eq!(human_size(300 * 1024 * 1024), "300 MB");
    }

    fn report(state: AvailabilityState) -> AvailabilityReport {
        AvailabilityReport {
            app: "loja".into(),
            state,
            since: Some("2026-03-10T10:00:00Z".into()),
            last_check_at: Some("2026-03-10T10:05:00Z".into()),
            probe: None,
            latency_ms: Some(12),
            http_status: None,
            detail: None,
            availability: hephaestus_api::AvailabilityPercent {
                last_24h: Some(99.5),
                last_7d: None,
                last_30d: Some(100.0),
            },
            range: hephaestus_api::AvailabilityRange::Day,
            step_secs: 3600,
            points: Vec::new(),
            incidents: Vec::new(),
            transitions: Vec::new(),
            recent_checks: Vec::new(),
        }
    }

    #[test]
    fn availability_shows_state_windows_and_no_incidents() {
        let text = availability(&report(AvailabilityState::Healthy));
        assert!(text.starts_with("loja: healthy since 2026-03-10T10:00:00Z"));
        assert!(text.contains("24h 99.50%  7d -  30d 100.00%"));
        assert!(text.contains("(12 ms)"));
        assert!(text.ends_with("incidents: none"));
    }

    #[test]
    fn availability_lists_open_and_closed_incidents() {
        let mut view = report(AvailabilityState::Unhealthy);
        view.incidents = vec![
            hephaestus_api::Incident {
                started_at: "a".into(),
                ended_at: None,
                duration_secs: 90,
                detail: Some("status 503".into()),
            },
            hephaestus_api::Incident {
                started_at: "b".into(),
                ended_at: Some("c".into()),
                duration_secs: 7_300,
                detail: None,
            },
        ];
        let text = availability(&view);
        assert!(text.starts_with("loja: down"));
        assert!(text.contains("a ongoing (1min) status 503"));
        assert!(text.contains("b until c (2h01min)"));
    }

    #[test]
    fn env_history_shows_names_with_signs_and_the_restored_version() {
        let view = EnvHistoryView {
            versions: vec![EnvVersionView {
                version: 4,
                at: "2026-01-02T03:04:05Z".to_string(),
                actor: "root".to_string(),
                interface: "cli".to_string(),
                origin: EnvOrigin::Rollback,
                restored_from: Some(2),
                added: vec!["A".to_string()],
                removed: Vec::new(),
                changed: vec!["B".to_string(), "C".to_string()],
            }],
            retention: 50,
        };
        let text = env_history(&view);
        assert!(text.contains("rollback (v2)"), "{text}");
        assert!(text.contains("+ A; ~ B, C"), "{text}");
        assert!(text.ends_with("retention: last 50 versions"), "{text}");
    }

    #[test]
    fn env_diff_without_differences_says_so() {
        let view = EnvDiffView {
            from: 1,
            to: 2,
            added: Vec::new(),
            removed: Vec::new(),
            changed: Vec::new(),
        };
        assert_eq!(env_diff(&view), "v1 → v2: no difference in names or values");
    }

    #[test]
    fn durations_use_the_largest_fitting_unit() {
        assert_eq!(duration(59), "59s");
        assert_eq!(duration(86_400 + 3_600), "1d01h");
    }
}
