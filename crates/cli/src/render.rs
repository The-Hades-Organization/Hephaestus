//! Saída humana dos comandos. Funções puras: recebem os tipos da API e devolvem texto.

use hephaestus_api::{
    AppView, AuditEntryView, BackupView, DatabaseView, DeployOutcome, DeployReport, EffectView,
    EnvView, GrantList, GrantSubject, Health, LogLine, ReleaseView, RemoveAppReport, RestoreView,
    VerifyReport, WhoAmI,
};
use serde::Serialize;

/// Nome do enum como ele vai no fio (`running`, `allow`...).
fn label<T: Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| "?".to_string())
}

fn dash(value: Option<&str>) -> &str {
    value.unwrap_or("-")
}

pub fn status(health: &Health, me: &WhoAmI) -> String {
    format!(
        "daemon: {} (versão {})\n{}",
        health.status,
        health.version,
        whoami(me)
    )
}

pub fn whoami(me: &WhoAmI) -> String {
    let roles = if me.roles.is_empty() {
        "-".to_string()
    } else {
        me.roles.join(", ")
    };
    format!(
        "ator: {}\ninterface: {}\npapéis: {roles}",
        me.actor, me.interface
    )
}

pub fn app_table(apps: &[AppView]) -> String {
    if apps.is_empty() {
        return "nenhum app".to_string();
    }
    let rows: Vec<[String; 5]> = apps
        .iter()
        .map(|app| {
            [
                app.name.clone(),
                label(&app.observed_state),
                label(&app.desired_state),
                app.port.to_string(),
                dash(app.current_release.as_deref()).to_string(),
            ]
        })
        .collect();
    table(["NOME", "ESTADO", "DESEJADO", "PORTA", "RELEASE"], &rows)
}

pub fn app_detail(app: &AppView) -> String {
    let mut lines = vec![
        format!("nome: {}", app.name),
        format!(
            "estado: {} (desejado: {})",
            label(&app.observed_state),
            label(&app.desired_state)
        ),
        format!("porta: {}", app.port),
        format!("usuário: {}", app.linux_user),
        format!("memória máx.: {} MB", app.memory_max_mb),
        format!("CPU máx.: {}%", app.cpu_quota_percent),
        format!("domínio: {}", dash(app.domain.as_deref())),
        format!(
            "aliases: {}",
            dash(
                (!app.aliases.is_empty())
                    .then(|| app.aliases.join(", "))
                    .as_deref()
            )
        ),
        format!("release: {}", dash(app.current_release.as_deref())),
        format!("criado em: {}", app.created_at),
    ];
    if let Some(bytes) = app.memory_bytes {
        lines.push(format!("memória em uso: {}", human_size(bytes)));
    }
    lines.join("\n")
}

pub fn env_view(view: &EnvView) -> String {
    if view.vars.is_empty() {
        return "nenhuma variável".to_string();
    }
    view.vars
        .iter()
        .map(|var| format!("{}={}", var.name, var.value))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn release_table(releases: &[ReleaseView]) -> String {
    if releases.is_empty() {
        return "nenhuma release".to_string();
    }
    let mut lines = vec!["ATUAL  VERSÃO  ARQ  TAMANHO  CRIADA EM  POR".to_string()];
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

pub fn deploy_report(report: &DeployReport) -> String {
    let mut lines = vec![match report.outcome {
        DeployOutcome::Activated => format!("release {} ativa", report.release.version),
        DeployOutcome::RolledBack => format!(
            "release {} não subiu; no ar: {}",
            report.release.version,
            dash(report.current.as_deref())
        ),
        _ => format!("release {}: resultado desconhecido", report.release.version),
    }];
    lines.push(format!(
        "saúde: {}",
        if report.health_ok { "ok" } else { "falhou" }
    ));
    if let Some(reason) = &report.reason {
        lines.push(format!("motivo: {reason}"));
    }
    if let Some(output) = &report.migration_output {
        lines.push(format!("migração:\n{output}"));
    }
    lines.join("\n")
}

pub fn log_line(line: &LogLine) -> String {
    format!("{} {}", line.at, line.message)
}

pub fn audit_table(entries: &[AuditEntryView]) -> String {
    if entries.is_empty() {
        return "nenhum registro".to_string();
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
        ["ID", "QUANDO", "ATOR", "OPERAÇÃO", "OBJETO", "RESULTADO"],
        &rows,
    )
}

pub fn verify(report: &VerifyReport) -> String {
    if report.ok {
        return format!("trilha íntegra: {} registros conferidos", report.checked);
    }
    format!(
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
        lines.push("  nenhum".to_string());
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
        lines.push(format!(
            "  {}  {effect}  {}  {}  em {target}",
            grant.id,
            subject(&grant.subject),
            grant.permission
        ));
    }
    lines.push("PAPÉIS".to_string());
    if list.assignments.is_empty() {
        lines.push("  nenhum".to_string());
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

/// Tabela de colunas alinhadas à esquerda, separadas por dois espaços.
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
        format!("banco: {}", view.name),
        format!("papel: {}", view.role),
        format!("tamanho: {}", human_size(view.size_bytes)),
        format!("último backup: {last_backup}"),
    ]
    .join("\n")
}

pub fn backup_view(backup: &BackupView) -> String {
    format!(
        "backup {} ({}, {}) em {}",
        backup.id,
        label(&backup.kind),
        human_size(backup.size_bytes),
        backup.created_at
    )
}

pub fn backup_table(backups: &[BackupView]) -> String {
    if backups.is_empty() {
        return "nenhum backup".to_string();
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
    table(["ID", "TIPO", "TAMANHO", "CRIADO EM"], &rows)
}

pub fn remove_report(report: &RemoveAppReport) -> String {
    let mut lines = vec![format!("removido: {}", report.name)];
    if report.database_dropped {
        lines.push("banco: removido".to_string());
        if let Some(backup) = &report.final_backup {
            lines.push(format!("backup final: {backup}"));
        }
    } else {
        lines.push("banco: mantido".to_string());
    }
    lines.join("\n")
}

pub fn restore_view(view: &RestoreView) -> String {
    [
        format!("restaurado: {}", view.restored_backup),
        format!("backup de segurança: {}", view.safety_backup),
        format!("saúde: {}", if view.healthy { "ok" } else { "falhou" }),
    ]
    .join("\n")
}

/// Tamanho com unidade legível: bytes abaixo de 1 KB, KB abaixo de 1 MB, MB com uma casa abaixo
/// de 10 MB e MB inteiro daí em diante (truncado, sem arredondar para cima).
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
        return format!("{},{} MB", tenths / 10, tenths % 10);
    }
    format!("{} MB", bytes / MB)
}

#[cfg(test)]
mod tests {
    use hephaestus_api::{DesiredState, EnvVarView, ObservedState};

    use super::*;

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
        }
    }

    #[test]
    fn app_table_aligns_columns_and_marks_missing_release() {
        let text = app_table(&[app("blog", Some("1.2.0")), app("api-gateway", None)]);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "NOME         ESTADO  DESEJADO  PORTA  RELEASE");
        assert_eq!(lines[1], "blog         failed  running   8080   1.2.0");
        assert_eq!(lines[2], "api-gateway  failed  running   8080   -");
    }

    #[test]
    fn empty_collections_say_so() {
        assert_eq!(app_table(&[]), "nenhum app");
        assert_eq!(audit_table(&[]), "nenhum registro");
        assert_eq!(env_view(&EnvView { vars: vec![] }), "nenhuma variável");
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
        assert_eq!(verify(&ok), "trilha íntegra: 12 registros conferidos");
        let bad = VerifyReport {
            ok: false,
            checked: 3,
            first_bad_id: Some(4),
            reason: Some("tampered".to_string()),
        };
        assert_eq!(
            verify(&bad),
            "trilha com problema: tampered no registro 4 (3 conferidos antes)"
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
            text.contains("g1  deny  role:operator  app.manage  em app:blog"),
            "{text}"
        );
        assert!(text.ends_with("PAPÉIS\n  nenhum"), "{text}");
    }

    #[test]
    fn size_picks_a_unit_that_does_not_round_to_zero() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(1024), "1 KB");
        assert_eq!(human_size(266_240), "260 KB");
        assert_eq!(human_size(1024 * 1024 - 1), "1023 KB");
        assert_eq!(human_size(1024 * 1024), "1,0 MB");
        assert_eq!(human_size(3 * 1024 * 1024 + 600 * 1024), "3,5 MB");
        assert_eq!(human_size(10 * 1024 * 1024 - 1), "9,9 MB");
        assert_eq!(human_size(10 * 1024 * 1024), "10 MB");
        assert_eq!(human_size(300 * 1024 * 1024), "300 MB");
    }
}
