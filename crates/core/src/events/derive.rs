//! Pure rules that turn a fact into an event: an audited operation or a health change. No database
//! and no clock: the caller writes it.

use hephaestus_api::tr;
use hephaestus_api::{AvailabilityState, DeployOutcome, ErrorCode, EventKind};

use super::{NewEvent, shorten};
use crate::app::AppName;
use crate::audit::Operation;
use crate::availability::StateChange;

/// The audited operation that became an event: who, when and the record in the trail.
pub struct Audited<'a> {
    pub operation: Operation,
    pub params: &'a serde_json::Value,
    pub result: Result<(), ErrorCode>,
    pub actor: String,
    pub at_ms: i64,
    pub audit_id: Option<i64>,
}

fn text<'a>(params: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    params.get(key).and_then(serde_json::Value::as_str)
}

fn names(params: &serde_json::Value, key: &str) -> Vec<String> {
    params
        .get(key)
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// Detail of `env_changed`: only the names of the variables, never the values.
fn env_detail(params: &serde_json::Value) -> Option<String> {
    let (set, unset) = (names(params, "set"), names(params, "unset"));
    let mut parts = Vec::new();
    if !set.is_empty() {
        parts.push(tr!("set: {}", "definidas: {}", set.join(", ")));
    }
    if !unset.is_empty() {
        parts.push(tr!("removed: {}", "removidas: {}", unset.join(", ")));
    }
    (!parts.is_empty()).then(|| parts.join("; "))
}

fn rollback_env_detail(params: &serde_json::Value) -> Option<String> {
    let version = params.get("to_version")?.as_u64()?;
    let mut text = tr!("version {version} restored", "versão {version} restaurada");
    if let Some(rest) = env_detail(params) {
        text.push_str("; ");
        text.push_str(&rest);
    }
    Some(text)
}

/// The event of an audited operation, if it produces one. A failed operation only produces an event
/// where the failure is what matters (refused deploy).
pub fn from_operation(audited: &Audited<'_>) -> Option<NewEvent> {
    let app = AppName::parse(text(audited.params, "app")?).ok()?;
    let version = text(audited.params, "version").map(str::to_string);
    let (kind, detail, release) = match (audited.operation, audited.result) {
        (Operation::AppStart, Ok(())) => (EventKind::Start, reconcile_detail(audited.params), None),
        (Operation::AppStop, Ok(())) => (EventKind::Stop, None, None),
        (Operation::AppRestart, Ok(())) => (EventKind::Restart, None, None),
        (Operation::AppEnvSet, Ok(())) => (EventKind::EnvChanged, env_detail(audited.params), None),
        (Operation::AppEnvRollback, Ok(())) => (
            EventKind::EnvChanged,
            rollback_env_detail(audited.params),
            None,
        ),
        (Operation::DeployRelease, Ok(())) => deploy_outcome(audited.params, version),
        (Operation::DeployRelease, Err(code)) => (
            EventKind::DeployFailed,
            Some(tr!("refused ({})", "recusado ({})", code.as_str())),
            version,
        ),
        (Operation::DeployRollback, Ok(())) => (
            EventKind::Rollback,
            rollback_detail(audited.params),
            text(audited.params, "to").map(str::to_string),
        ),
        (Operation::DeployAutoRollback, Ok(())) => (
            EventKind::Rollback,
            Some(automatic_detail(audited.params)),
            text(audited.params, "restored").map(str::to_string),
        ),
        _ => return None,
    };
    Some(NewEvent {
        app,
        kind,
        at_ms: audited.at_ms,
        actor: Some(audited.actor.clone()),
        detail: detail.map(|text| shorten(&text)),
        audit_id: audited.audit_id,
        release,
        dedup: audited.audit_id.map_or_else(
            || format!("op:{}", audited.at_ms),
            |id| format!("audit:{id}"),
        ),
    })
}

fn reconcile_detail(params: &serde_json::Value) -> Option<String> {
    (text(params, "reason") == Some("reconcile")).then(|| {
        tr(
            "started again when the daemon came up",
            "religado na subida do daemon",
        )
        .to_string()
    })
}

fn deploy_outcome(
    params: &serde_json::Value,
    version: Option<String>,
) -> (EventKind, Option<String>, Option<String>) {
    let rolled_back = params
        .get("outcome")
        .and_then(|value| serde_json::from_value::<DeployOutcome>(value.clone()).ok())
        == Some(DeployOutcome::RolledBack);
    if rolled_back {
        let reason = text(params, "reason").unwrap_or(tr(
            "the new release did not come up",
            "a release nova não subiu",
        ));
        return (EventKind::DeployFailed, Some(reason.to_string()), version);
    }
    let detail = (params.get("health_ok").and_then(serde_json::Value::as_bool) == Some(false))
        .then(|| {
            tr(
                "activated, but the health check did not answer",
                "ativada, mas a checagem de saúde não respondeu",
            )
            .to_string()
        });
    (EventKind::Deploy, detail, version)
}

fn rollback_detail(params: &serde_json::Value) -> Option<String> {
    match (text(params, "from"), text(params, "to")) {
        (Some(from), Some(to)) => Some(tr!("from {from} to {to}", "de {from} para {to}")),
        (None, Some(to)) => Some(tr!("to {to}", "para {to}")),
        _ => None,
    }
}

fn automatic_detail(params: &serde_json::Value) -> String {
    match text(params, "reason") {
        Some(reason) => tr!("automatic: {reason}", "automático: {reason}"),
        None => tr(
            "automatic: the new release did not come up",
            "automático: a release nova não subiu",
        )
        .to_string(),
    }
}

/// `health_down` when the app becomes `unhealthy`; `health_up` when it comes back from `unhealthy`.
pub fn from_state_change(change: &StateChange) -> Option<NewEvent> {
    let app = AppName::parse(&change.app).ok()?;
    let kind = match (change.from, change.to) {
        (_, AvailabilityState::Unhealthy) => EventKind::HealthDown,
        (Some(AvailabilityState::Unhealthy), AvailabilityState::Healthy) => EventKind::HealthUp,
        _ => return None,
    };
    Some(NewEvent {
        dedup: format!("health:{}", change.at_ms),
        ..NewEvent::observed(&app, kind, change.at_ms, change.detail.clone())
    })
}
