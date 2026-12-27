//! Demo mode (`panel_demo = true`): the sample apps, audit trail and metrics, in memory. Read-only: nothing
//! here touches the `Manager`, systemd or the database.

use hephaestus_api::tr;
use hephaestus_api::{
    AppView, AuditEntryView, AvailabilityPercent, AvailabilityPoint, AvailabilityRange,
    AvailabilityReport, AvailabilityState, AvailabilitySummaryRow, BackupKind, BackupView,
    CertificateState, CertificateView, CheckResult, CheckView, DatabaseView, DesiredState,
    DomainList, DomainView, EffectView, EventKind, EventSummary, EventSummaryRow, EventView,
    GrantList, GrantSubject, GrantTarget, GrantView, HealthResult, Incident, InstanceView,
    MetricPoint, MetricsRange, MetricsSeries, ObservedState, ProbeKind, RoleAssignmentView,
    VerifyReport, WhoAmI,
};
use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime, Time};

/// Answer to every action in demo mode.
pub fn unavailable() -> &'static str {
    tr(
        "Unavailable in demo mode.",
        "Indisponível no modo demonstração.",
    )
}

fn iso(at: OffsetDateTime) -> String {
    at.format(&Rfc3339).unwrap_or_default()
}

fn today_at(now: OffsetDateTime, hour: u8, minute: u8) -> OffsetDateTime {
    now.replace_time(Time::from_hms(hour, minute, 0).unwrap_or(Time::MIDNIGHT))
}

struct Seed {
    name: &'static str,
    port: u16,
    release: &'static str,
    state: ObservedState,
    mem_mb: u64,
    limit_mb: u32,
    domain: Option<&'static str>,
    since: Since,
    restarts: u32,
    exit: i32,
}

enum Since {
    DaysAgo(i64),
    At(u8, u8),
}

const SEEDS: [Seed; 6] = [
    Seed {
        name: "vps-a",
        port: 8081,
        release: "r17",
        state: ObservedState::Running,
        mem_mb: 41,
        limit_mb: 256,
        domain: Some("vps-a.example.com"),
        since: Since::DaysAgo(3),
        restarts: 0,
        exit: 0,
    },
    Seed {
        name: "assessor",
        port: 8082,
        release: "r9",
        state: ObservedState::Stopped,
        mem_mb: 0,
        limit_mb: 128,
        domain: Some("assessor.example.com"),
        since: Since::DaysAgo(0),
        restarts: 0,
        exit: 0,
    },
    Seed {
        name: "api-rust",
        port: 8083,
        release: "r22",
        state: ObservedState::Failed,
        mem_mb: 0,
        limit_mb: 256,
        domain: Some("api.example.com"),
        since: Since::At(14, 2),
        restarts: 5,
        exit: 101,
    },
    Seed {
        name: "docs",
        port: 8084,
        release: "r4",
        state: ObservedState::Running,
        mem_mb: 9,
        limit_mb: 128,
        domain: Some("docs.example.com"),
        since: Since::DaysAgo(9),
        restarts: 0,
        exit: 0,
    },
    Seed {
        name: "faturas",
        port: 8085,
        release: "r11",
        state: ObservedState::Running,
        mem_mb: 168,
        limit_mb: 256,
        domain: Some("faturas.example.com"),
        since: Since::At(13, 40),
        restarts: 0,
        exit: 0,
    },
    Seed {
        name: "bot-avisos",
        port: 8086,
        release: "r6",
        state: ObservedState::Transitioning,
        mem_mb: 6,
        limit_mb: 64,
        domain: None,
        since: Since::At(14, 6),
        restarts: 1,
        exit: 0,
    },
];

pub fn apps() -> Vec<AppView> {
    let now = OffsetDateTime::now_utc();
    SEEDS
        .iter()
        .map(|seed| {
            let since = match seed.since {
                Since::DaysAgo(days) => now - Duration::days(days) - Duration::hours(2),
                Since::At(hour, minute) => today_at(now, hour, minute),
            };
            AppView {
                name: seed.name.to_string(),
                port: seed.port,
                linux_user: format!("hph-{}", seed.name),
                memory_max_mb: seed.limit_mb,
                cpu_quota_percent: 100,
                domain: seed.domain.map(str::to_string),
                aliases: Vec::new(),
                desired_state: if seed.state == ObservedState::Stopped {
                    DesiredState::Stopped
                } else {
                    DesiredState::Running
                },
                observed_state: seed.state,
                current_release: Some(seed.release.to_string()),
                created_at: iso(now - Duration::days(30)),
                memory_bytes: (seed.mem_mb > 0).then_some(seed.mem_mb * 1024 * 1024),
                cpu_usage_usec: None,
                restarts: Some(seed.restarts),
                exit_code: Some(seed.exit),
                active_since: Some(iso(since)),
                instances: demo_instances(seed),
            }
        })
        .collect()
}

/// `docs` runs in two instances and `faturas` in three; the others in one.
fn demo_instances(seed: &Seed) -> Vec<InstanceView> {
    let count: u8 = match seed.name {
        "docs" => 2,
        "faturas" => 3,
        _ => return Vec::new(),
    };
    (0..count)
        .map(|index| InstanceView {
            index,
            port: if index == 0 {
                seed.port
            } else {
                20_000 + u16::from(index)
            },
            observed_state: seed.state,
            memory_bytes: (seed.mem_mb > 0).then_some(seed.mem_mb * 1024 * 1024 / u64::from(count)),
            cpu_usage_usec: None,
            restarts: Some(seed.restarts),
        })
        .collect()
}

/// Sample headers: allow CORS, deny framing and remove the `Cache-Control` that the app sends.
pub fn headers(name: &str) -> hephaestus_api::HeaderList {
    let rule = |host: &str, name: &str, value: Option<&str>| hephaestus_api::HeaderView {
        host: host.to_string(),
        name: name.to_string(),
        value: value.map(str::to_string),
    };
    let headers = match name {
        "vps-a" => vec![
            rule(
                "vps-a.example.com",
                "access-control-allow-origin",
                Some("*"),
            ),
            rule("vps-a.example.com", "x-frame-options", Some("DENY")),
            rule("vps-a.example.com", "cache-control", None),
        ],
        _ => Vec::new(),
    };
    hephaestus_api::HeaderList { headers }
}

pub fn app(name: &str) -> Option<AppView> {
    apps().into_iter().find(|app| app.name == name)
}

/// id, hour, minute, actor, action, object, outcome, operation.
type DemoRow = (
    i64,
    u8,
    u8,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
);

/// Sample records #000410 to #000415, from newest to oldest.
pub fn audit() -> Vec<AuditEntryView> {
    let now = OffsetDateTime::now_utc();
    let rows: [DemoRow; 6] = [
        (
            415,
            14,
            7,
            "mcp:agente-claude",
            "logs",
            "api-rust",
            "allowed",
            "app.logs",
        ),
        (
            414,
            14,
            5,
            "panel:ana",
            "restart",
            "api-rust",
            "rejected",
            "app.restart",
        ),
        (
            413,
            14,
            2,
            "system",
            "unit_failed",
            "api-rust",
            "applied",
            "app.state",
        ),
        (
            412,
            13,
            40,
            "cli:root",
            "deploy",
            "faturas r11",
            "applied",
            "app.deploy",
        ),
        (
            411,
            13,
            12,
            "cli:root",
            "env",
            tr("faturas, 2 keys", "faturas, 2 chaves"),
            "applied",
            "app.env",
        ),
        (
            410,
            12,
            58,
            "panel:ana",
            "grant",
            "operator to ci",
            "applied",
            "grant.change",
        ),
    ];
    rows.iter()
        .map(
            |&(id, hour, minute, actor, action, object, outcome, operation)| AuditEntryView {
                id,
                at: iso(today_at(now, hour, minute)),
                actor: actor.to_string(),
                action: action.to_string(),
                object: object.to_string(),
                outcome: outcome.to_string(),
                interface: actor.split(':').next().map(str::to_string),
                operation: Some(operation.to_string()),
                request_id: Some(format!("demo-{id:06}")),
                result: Some(
                    if matches!(id, 413 | 414) {
                        "failed"
                    } else {
                        "ok"
                    }
                    .to_string(),
                ),
                duration_ms: Some(12),
                params: None,
                hash: format!("{id:064x}"),
            },
        )
        .collect()
}

pub fn chain() -> VerifyReport {
    VerifyReport {
        ok: true,
        checked: 415,
        first_bad_id: None,
        reason: None,
    }
}

/// A smooth series of 60 points; the app `api-rust` ends stopped and `assessor` is stopped throughout.
pub fn series(name: &str, range: MetricsRange) -> MetricsSeries {
    let now = OffsetDateTime::now_utc();
    let step = range.duration_secs() / 60;
    let base: u64 = SEEDS
        .iter()
        .find(|seed| seed.name == name)
        .map_or(10, |seed| seed.mem_mb.max(4));
    let failed = name == "api-rust";
    let parked = name == "assessor";
    let points = (0..60_u64)
        .map(|index| {
            let wave = (index * 7 % 11) as f64;
            let stopped = parked || (failed && index >= 52);
            let seconds = i64::try_from((59 - index) * step).unwrap_or(0);
            MetricPoint {
                at: iso(now - Duration::seconds(seconds)),
                cpu_percent: (!stopped).then_some(2.0 + wave * 0.9),
                memory_bytes: (!stopped).then_some((base * 1024 * 1024) + (index % 9) * 200_000),
                health: if stopped {
                    HealthResult::NotRunning
                } else {
                    HealthResult::Healthy
                },
            }
        })
        .collect();
    MetricsSeries {
        app: name.to_string(),
        range,
        step_secs: step,
        points,
    }
}

/// Sample databases: app, size in bytes, last backup (ISO instant and size).
pub fn databases() -> Vec<(String, DatabaseView)> {
    let now = OffsetDateTime::now_utc();
    let backup = |hours: i64, bytes: u64| BackupView {
        id: format!("demo-{hours}"),
        kind: BackupKind::Scheduled,
        created_at: iso(now - Duration::hours(hours)),
        size_bytes: bytes,
    };
    [
        (
            "vps-a",
            148 * 1024 * 1024,
            Some(backup(7, 31 * 1024 * 1024)),
        ),
        (
            "faturas",
            62 * 1024 * 1024,
            Some(backup(31, 12 * 1024 * 1024)),
        ),
        ("api-rust", 9 * 1024 * 1024, None),
    ]
    .into_iter()
    .map(|(app, size_bytes, last_backup)| {
        (
            app.to_string(),
            DatabaseView {
                name: format!("hph_{}", app.replace('-', "_")),
                role: format!("hph_{}", app.replace('-', "_")),
                size_bytes,
                last_backup,
            },
        )
    })
    .collect()
}

/// Sample backups of a database: the last one, a scheduled one a day earlier and a manual one two days
/// earlier.
pub fn backups(database: &DatabaseView) -> Vec<BackupView> {
    let now = OffsetDateTime::now_utc();
    let Some(last) = database.last_backup.clone() else {
        return Vec::new();
    };
    let size_bytes = last.size_bytes;
    let older = |days: i64, kind: BackupKind| BackupView {
        id: format!("demo-{days}d-{}", kind.as_str()),
        kind,
        created_at: iso(now - Duration::days(days) - Duration::hours(7)),
        size_bytes,
    };
    vec![
        last,
        older(1, BackupKind::Scheduled),
        older(2, BackupKind::Manual),
    ]
}

/// One host per app with a domain, plus an alias: enough states to see the screen.
pub fn domains() -> DomainList {
    let now = OffsetDateTime::now_utc();
    let certificate = |state: CertificateState, days: Option<i64>| CertificateView {
        state,
        not_after: days.map(|days| iso(now + Duration::days(days))),
        issuer: days.map(|_| "Let's Encrypt, R11".to_string()),
    };
    let entry = |app: &str, host: &str, primary: bool, certificate: CertificateView| DomainView {
        app: app.to_string(),
        host: host.to_string(),
        primary,
        certificate,
    };
    let mut domains = Vec::new();
    for seed in &SEEDS {
        let Some(host) = seed.domain else { continue };
        let view = match seed.name {
            "docs" => certificate(CertificateState::Expiring, Some(6)),
            "assessor" => certificate(CertificateState::Missing, None),
            _ => certificate(CertificateState::Valid, Some(61)),
        };
        domains.push(entry(seed.name, host, true, view));
        if seed.name == "vps-a" {
            let view = certificate(CertificateState::Valid, Some(61));
            domains.push(entry(seed.name, "www.example.com", false, view));
        }
    }
    DomainList { domains }
}

pub fn whoami() -> WhoAmI {
    WhoAmI {
        actor: "panel:demo".to_string(),
        interface: "panel".to_string(),
        roles: vec!["admin".to_string()],
    }
}

pub fn grants() -> GrantList {
    GrantList {
        grants: vec![GrantView {
            id: "g-1".to_string(),
            subject: GrantSubject::Role {
                id: "operator".to_string(),
            },
            permission: "app.restart".to_string(),
            target: GrantTarget {
                kind: "app".to_string(),
                id: Some("assessor".to_string()),
            },
            effect: EffectView::Allow,
        }],
        assignments: vec![
            RoleAssignmentView {
                subject: "panel:demo".to_string(),
                role: "admin".to_string(),
            },
            RoleAssignmentView {
                subject: "cli:alice".to_string(),
                role: "admin".to_string(),
            },
            RoleAssignmentView {
                subject: "mcp:assistente".to_string(),
                role: "operator".to_string(),
            },
        ],
    }
}

/// Sample availability state: `api-rust` went down recently, `assessor` is stopped.
fn demo_state(name: &str) -> AvailabilityState {
    match name {
        "api-rust" => AvailabilityState::Unhealthy,
        "assessor" => AvailabilityState::Stopped,
        _ => AvailabilityState::Healthy,
    }
}

fn demo_percent(name: &str) -> AvailabilityPercent {
    match name {
        "api-rust" => AvailabilityPercent {
            last_24h: Some(91.7),
            last_7d: Some(98.2),
            last_30d: Some(99.1),
        },
        "assessor" => AvailabilityPercent::default(),
        _ => AvailabilityPercent {
            last_24h: Some(100.0),
            last_7d: Some(99.97),
            last_30d: Some(99.9),
        },
    }
}

pub fn availability_summary() -> Vec<AvailabilitySummaryRow> {
    let now = OffsetDateTime::now_utc();
    apps()
        .iter()
        .map(|app| AvailabilitySummaryRow {
            app: app.name.clone(),
            state: demo_state(&app.name),
            since: Some(iso(now - Duration::hours(2))),
            last_check_at: Some(iso(now - Duration::seconds(20))),
            latency_ms: Some(18),
            detail: None,
            availability: demo_percent(&app.name),
        })
        .collect()
}

pub fn availability(name: &str, range: AvailabilityRange) -> Option<AvailabilityReport> {
    app(name)?;
    let now = OffsetDateTime::now_utc();
    let state = demo_state(name);
    let hours = range.hours();
    let points = (0..hours)
        .map(|index| {
            let ago = i64::try_from(hours - 1 - index).unwrap_or(0);
            let down = name == "api-rust" && ago < 2;
            AvailabilityPoint {
                at: iso(now - Duration::hours(ago)),
                checks: if state == AvailabilityState::Stopped {
                    0
                } else {
                    120
                },
                availability_percent: match state {
                    AvailabilityState::Stopped => None,
                    _ if down => Some(40.0),
                    _ => Some(100.0),
                },
                latency_avg_ms: (state != AvailabilityState::Stopped)
                    .then_some(14.0 + (index * 5 % 9) as f64),
                latency_max_ms: Some(40),
            }
        })
        .collect();
    let incidents = if name == "api-rust" {
        vec![Incident {
            started_at: iso(now - Duration::hours(2)),
            ended_at: None,
            duration_secs: 7200,
            detail: Some(
                tr(
                    "no answer (ConnectionRefused)",
                    "sem resposta (ConnectionRefused)",
                )
                .into(),
            ),
        }]
    } else {
        Vec::new()
    };
    let recent_checks = (0..5_i64)
        .map(|index| CheckView {
            at: iso(now - Duration::seconds(30 * index)),
            result: if state == AvailabilityState::Unhealthy {
                CheckResult::Failed
            } else {
                CheckResult::Ok
            },
            probe: ProbeKind::Http,
            latency_ms: (state == AvailabilityState::Healthy).then_some(18),
            http_status: (state == AvailabilityState::Healthy).then_some(200),
            detail: (state == AvailabilityState::Unhealthy).then(|| {
                tr(
                    "no answer (ConnectionRefused)",
                    "sem resposta (ConnectionRefused)",
                )
                .to_string()
            }),
        })
        .collect();
    Some(AvailabilityReport {
        app: name.to_string(),
        state,
        since: Some(iso(now - Duration::hours(2))),
        last_check_at: Some(iso(now - Duration::seconds(20))),
        probe: Some(ProbeKind::Http),
        latency_ms: Some(18),
        http_status: Some(200),
        detail: None,
        availability: demo_percent(name),
        range,
        step_secs: 3600,
        points,
        incidents,
        transitions: Vec::new(),
        recent_checks,
    })
}

/// The sample daemon: 60 points, peak near 40% of the 64 MB limit (no warning).
pub fn daemon(range: MetricsRange) -> hephaestus_api::DaemonStatus {
    use hephaestus_api::{DaemonSampleView, DaemonStatus};
    const MIB: u64 = 1024 * 1024;
    let now = OffsetDateTime::now_utc();
    let step = range.duration_secs() / 60;
    let points: Vec<DaemonSampleView> = (0..60_u64)
        .map(|index| {
            let wave = index * 5 % 7;
            let seconds = i64::try_from((59 - index) * step).unwrap_or(0);
            DaemonSampleView {
                at: iso(now - Duration::seconds(seconds)),
                rss_bytes: Some(9 * MIB + wave * 200_000),
                cpu_percent: Some(0.4 + wave as f64 * 0.15),
                threads: Some(6),
                open_fds: Some(24),
                db_bytes: Some(3 * MIB),
                audit_entries: Some(415),
                cgroup_memory_bytes: Some(18 * MIB + wave * 400_000),
                cgroup_peak_bytes: Some(24 * MIB),
                cgroup_swap_bytes: Some(0),
            }
        })
        .collect();
    DaemonStatus {
        version: env!("CARGO_PKG_VERSION").to_string(),
        pid: 1,
        started_at: iso(now - Duration::seconds(5 * 86_400 + 3 * 3_600)),
        uptime_secs: 5 * 86_400 + 3 * 3_600,
        memory_limit_bytes: Some(64 * MIB),
        memory_peak_bytes: Some(26 * MIB),
        peak_ratio: Some(26.0 / 64.0),
        peak_warning: false,
        current: points.last().cloned(),
        range,
        step_secs: step,
        points,
    }
}

/// Sample timeline, from newest to oldest: what each app went through in the last days.
pub fn events(name: &str) -> Vec<EventView> {
    let now = OffsetDateTime::now_utc();
    let ago = |minutes: i64| iso(now - Duration::minutes(minutes));
    let event = |id: i64,
                 kind: EventKind,
                 minutes: i64,
                 actor: Option<&str>,
                 detail: Option<&str>,
                 release: Option<&str>| EventView {
        id,
        app: name.to_string(),
        kind,
        at: ago(minutes),
        actor: actor.map(str::to_string),
        detail: detail.map(str::to_string),
        audit_id: None,
        release: release.map(str::to_string),
    };
    match name {
        "api-rust" => vec![
            event(
                9,
                EventKind::Crash,
                8,
                None,
                Some(tr("exit 101", "saída 101")),
                None,
            ),
            event(
                8,
                EventKind::RestartBurst,
                9,
                None,
                Some(tr("5 restarts in 1 min", "5 reinícios em 1 min")),
                None,
            ),
            event(
                7,
                EventKind::HealthDown,
                12,
                None,
                Some(tr("connection refused", "conexão recusada")),
                None,
            ),
            event(
                6,
                EventKind::OomKill,
                31,
                None,
                Some(tr(
                    "1 process killed for lack of memory",
                    "1 processo morto pela falta de memória",
                )),
                None,
            ),
            event(5, EventKind::Restart, 95, Some("panel:ana"), None, None),
            event(
                4,
                EventKind::DeployFailed,
                190,
                Some("cli:ana"),
                Some(tr(
                    "the health check did not pass",
                    "a checagem de saúde não passou",
                )),
                Some("r8"),
            ),
            event(
                3,
                EventKind::Rollback,
                188,
                None,
                Some(tr("from r8 to r7", "de r8 para r7")),
                Some("r7"),
            ),
        ],
        "assessor" => vec![
            event(
                13,
                EventKind::DeployDrained,
                20,
                Some("cli:ana"),
                Some(tr(
                    "the old release was drained (10s) and stopped",
                    "a release antiga foi drenada (10s) e parada",
                )),
                Some("r10"),
            ),
            event(
                12,
                EventKind::DeploySwitched,
                21,
                Some("cli:ana"),
                Some(tr(
                    "the route moved to the new release",
                    "a rota passou para a release nova",
                )),
                Some("r10"),
            ),
            event(
                11,
                EventKind::DeployStaged,
                22,
                Some("cli:ana"),
                Some(tr(
                    "started on temporary port 8201 and passed the health check",
                    "subiu na porta temporária 8201 e passou na saúde",
                )),
                Some("r10"),
            ),
            event(3, EventKind::Stop, 360, Some("panel:ana"), None, None),
            event(
                2,
                EventKind::Deploy,
                2900,
                Some("cli:ana"),
                None,
                Some("r9"),
            ),
        ],
        _ => vec![
            event(6, EventKind::HealthUp, 41, None, None, None),
            event(
                5,
                EventKind::HealthDown,
                44,
                None,
                Some(tr("timed out", "tempo esgotado")),
                None,
            ),
            event(
                4,
                EventKind::EnvChanged,
                380,
                Some("panel:ana"),
                Some("LOG_LEVEL"),
                None,
            ),
            event(3, EventKind::Restart, 381, Some("panel:ana"), None, None),
            event(
                2,
                EventKind::Deploy,
                4300,
                Some("cli:ana"),
                None,
                Some("r17"),
            ),
        ],
    }
}

/// Last notable event of each sample app.
pub fn events_summary() -> EventSummary {
    let apps = apps()
        .iter()
        .filter_map(|app| {
            let last = events(&app.name)
                .into_iter()
                .find(|event| event.kind.is_notable())?;
            Some(EventSummaryRow {
                app: app.name.clone(),
                last,
            })
        })
        .collect();
    EventSummary { apps }
}

/// The sample variables: only names, as on the real screen.
pub fn env_rows() -> Vec<crate::ops::EnvRow> {
    ["DATABASE_URL", "FATURAS_API_KEY", "PORT", "RUST_LOG"]
        .into_iter()
        .map(|name| crate::ops::EnvRow {
            name: name.to_string(),
            value: crate::ops::ENV_MASK.to_string(),
        })
        .collect()
}

/// The env versions that the demo shows: from newest to oldest.
pub fn env_history() -> hephaestus_api::EnvHistoryView {
    use hephaestus_api::{EnvOrigin, EnvVersionView};
    let names = |list: &[&str]| list.iter().map(|name| (*name).to_string()).collect();
    let version = |version,
                   at: &str,
                   actor: &str,
                   interface: &str,
                   origin,
                   restored_from,
                   added: &[&str],
                   removed: &[&str],
                   changed: &[&str]| {
        EnvVersionView {
            version,
            at: at.to_string(),
            actor: actor.to_string(),
            interface: interface.to_string(),
            origin,
            restored_from,
            added: names(added),
            removed: names(removed),
            changed: names(changed),
        }
    };
    hephaestus_api::EnvHistoryView {
        versions: vec![
            version(
                5,
                "2026-11-23T13:12:00Z",
                "panel:ana",
                "panel",
                EnvOrigin::Rollback,
                Some(3),
                &["RUST_LOG"],
                &[],
                &["FATURAS_API_KEY"],
            ),
            version(
                4,
                "2026-11-22T17:45:00Z",
                "mcp:ci",
                "mcp",
                EnvOrigin::Set,
                None,
                &[],
                &["RUST_LOG"],
                &["FATURAS_API_KEY"],
            ),
            version(
                3,
                "2026-11-20T10:03:00Z",
                "cli:root",
                "cli",
                EnvOrigin::Import,
                None,
                &["FATURAS_API_KEY", "RUST_LOG"],
                &[],
                &[],
            ),
            version(
                2,
                "2026-11-18T09:30:00Z",
                "cli:root",
                "cli",
                EnvOrigin::Provision,
                None,
                &["DATABASE_URL"],
                &[],
                &[],
            ),
            version(
                1,
                "2026-11-18T09:00:00Z",
                "daemon",
                "daemon",
                EnvOrigin::Baseline,
                None,
                &["PORT"],
                &[],
                &[],
            ),
        ],
        retention: 50,
    }
}

/// The sample diff between `version` and the latest one (v5), with the latest version. v5 went back to the
/// state of v3, so the two do not differ.
pub fn env_diff(name: &str, version: u32) -> Option<(u32, hephaestus_api::EnvDiffView)> {
    app(name)?;
    let latest = env_history().versions.first()?.version;
    let names = |list: &[&str]| -> Vec<String> { list.iter().map(|n| (*n).to_string()).collect() };
    let (added, removed, changed) = match version {
        5 | 3 => (names(&[]), names(&[]), names(&[])),
        4 => (
            names(&["RUST_LOG"]),
            names(&[]),
            names(&["FATURAS_API_KEY"]),
        ),
        2 => (
            names(&["FATURAS_API_KEY", "RUST_LOG"]),
            names(&[]),
            names(&[]),
        ),
        1 => (
            names(&["DATABASE_URL", "FATURAS_API_KEY", "RUST_LOG"]),
            names(&[]),
            names(&[]),
        ),
        _ => return None,
    };
    let diff = hephaestus_api::EnvDiffView {
        from: version,
        to: latest,
        added,
        removed,
        changed,
    };
    Some((latest, diff))
}

/// The releases that the sample GitHub source would publish.
pub fn remote_releases() -> crate::ops::RemoteReleases {
    use crate::ops::{RemoteReleaseRow, RemoteReleases};
    let row = |tag: &str, published_at: &str, prerelease: bool, installed: bool| RemoteReleaseRow {
        tag: tag.to_string(),
        published_at: published_at.to_string(),
        prerelease,
        asset: Some(format!("vps-a-{tag}-x86_64")),
        installed,
    };
    RemoteReleases {
        repo: "exemplo/vps-a".to_string(),
        rows: vec![
            row("v1.9.0", "2026-11-22T18:40:00Z", false, false),
            row("v1.9.0-rc1", "2026-11-20T11:05:00Z", true, false),
            row("v1.8.2", "2026-11-14T09:30:00Z", false, true),
            row("v1.8.1", "2026-11-03T15:12:00Z", false, true),
        ],
    }
}

/// The `hephaestus.toml` that the demo would export for a sample app.
pub fn export_toml(name: &str) -> String {
    format!("version = 1\n\n[app]\nname = \"{name}\"\ninstances = 1\n\n[domains]\naliases = []\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_demo_fleet_matches_the_sketch() {
        let apps = apps();
        assert_eq!(apps.len(), 6);
        let failed: Vec<_> = apps
            .iter()
            .filter(|app| app.observed_state == ObservedState::Failed)
            .map(|app| app.name.as_str())
            .collect();
        assert_eq!(failed, ["api-rust"]);
        assert_eq!(audit().first().map(|entry| entry.id), Some(415));
        assert!(app("nao-existe").is_none());
        assert_eq!(series("docs", MetricsRange::Hour).points.len(), 60);
    }
}
