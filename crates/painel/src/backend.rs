//! De onde o painel lê: o `Manager` deste host ou o daemon de um par.
//!
//! A trait cobre só o que o par expõe pela rota `/peer/v1`: leituras (inclusive a do banco) e
//! `control_app`. Telas que precisam de mais (env, logs, releases) e as ações destrutivas de banco
//! seguem no host local e dizem isso quando o host selecionado é um par. Quem decide o acesso é sempre o daemon dono dos dados.

use hephaestus_api::tr;
use hephaestus_api::{
    AppList, AppView, AuditPage, AvailabilityRange, AvailabilityReport, AvailabilitySummary,
    BackupList, ControlAction, DaemonStatus, DatabaseView, DomainList, ErrorCode, EventPage,
    EventSummary, MetricsRange, MetricsSeries, MetricsSummary, ObservedState, VerifyReport, WhoAmI,
};
use hephaestus_core::CoreError;
use hephaestus_core::actor::Caller;
use hephaestus_core::logs::Since;
use hephaestus_core::manager::EventsQuery;
use hephaestus_core::manager::Manager;
use hephaestus_peer::{PeerClient, PeerConfig, PeerError};

pub trait Backend: Send + Sync {
    fn list_apps(&self, caller: &Caller) -> Result<Vec<AppView>, CoreError>;
    fn get_app(&self, caller: &Caller, name: &str) -> Result<AppView, CoreError>;
    fn metrics_summary(&self, caller: &Caller) -> Result<MetricsSummary, CoreError>;
    fn app_metrics(
        &self,
        caller: &Caller,
        name: &str,
        range: MetricsRange,
    ) -> Result<MetricsSeries, CoreError>;
    fn availability_summary(&self, caller: &Caller) -> Result<AvailabilitySummary, CoreError>;
    fn app_availability(
        &self,
        caller: &Caller,
        name: &str,
        range: AvailabilityRange,
    ) -> Result<AvailabilityReport, CoreError>;
    fn audit_page(
        &self,
        caller: &Caller,
        before_id: Option<i64>,
        limit: usize,
    ) -> Result<AuditPage, CoreError>;
    fn audit_verify(&self, caller: &Caller) -> Result<VerifyReport, CoreError>;
    fn events_summary(&self, caller: &Caller) -> Result<EventSummary, CoreError>;
    fn app_events(
        &self,
        caller: &Caller,
        name: &str,
        query: &EventsQuery,
    ) -> Result<EventPage, CoreError>;
    fn whoami(&self, caller: &Caller) -> Result<WhoAmI, CoreError>;
    fn daemon_status(
        &self,
        caller: &Caller,
        range: MetricsRange,
    ) -> Result<DaemonStatus, CoreError>;
    fn control_app(
        &self,
        caller: &Caller,
        name: &str,
        action: ControlAction,
    ) -> Result<AppView, CoreError>;
    fn host_services(
        &self,
        caller: &Caller,
    ) -> Result<Vec<(&'static str, ObservedState)>, CoreError>;
    fn get_database(&self, caller: &Caller, name: &str) -> Result<DatabaseView, CoreError>;
    fn list_backups(&self, caller: &Caller, name: &str) -> Result<BackupList, CoreError>;
    fn list_domains(&self, caller: &Caller) -> Result<DomainList, CoreError>;
    fn app_domains(&self, caller: &Caller, name: &str) -> Result<DomainList, CoreError>;
}

impl Backend for Manager {
    fn list_apps(&self, caller: &Caller) -> Result<Vec<AppView>, CoreError> {
        Manager::list_apps(self, caller)
    }
    fn get_app(&self, caller: &Caller, name: &str) -> Result<AppView, CoreError> {
        Manager::get_app(self, caller, name)
    }
    fn metrics_summary(&self, caller: &Caller) -> Result<MetricsSummary, CoreError> {
        Manager::metrics_summary(self, caller)
    }
    fn app_metrics(
        &self,
        caller: &Caller,
        name: &str,
        range: MetricsRange,
    ) -> Result<MetricsSeries, CoreError> {
        Manager::app_metrics(self, caller, name, range)
    }
    fn availability_summary(&self, caller: &Caller) -> Result<AvailabilitySummary, CoreError> {
        Manager::availability_summary(self, caller)
    }
    fn app_availability(
        &self,
        caller: &Caller,
        name: &str,
        range: AvailabilityRange,
    ) -> Result<AvailabilityReport, CoreError> {
        Manager::app_availability(self, caller, name, range)
    }
    fn audit_page(
        &self,
        caller: &Caller,
        before_id: Option<i64>,
        limit: usize,
    ) -> Result<AuditPage, CoreError> {
        Manager::audit_page(self, caller, before_id, limit)
    }
    fn audit_verify(&self, caller: &Caller) -> Result<VerifyReport, CoreError> {
        Manager::audit_verify(self, caller)
    }
    fn events_summary(&self, caller: &Caller) -> Result<EventSummary, CoreError> {
        Manager::events_summary(self, caller)
    }
    fn app_events(
        &self,
        caller: &Caller,
        name: &str,
        query: &EventsQuery,
    ) -> Result<EventPage, CoreError> {
        Manager::app_events(self, caller, name, query)
    }
    fn whoami(&self, caller: &Caller) -> Result<WhoAmI, CoreError> {
        Manager::whoami(self, caller)
    }
    fn daemon_status(
        &self,
        caller: &Caller,
        range: MetricsRange,
    ) -> Result<DaemonStatus, CoreError> {
        Manager::daemon_status(self, caller, range)
    }
    fn control_app(
        &self,
        caller: &Caller,
        name: &str,
        action: ControlAction,
    ) -> Result<AppView, CoreError> {
        Manager::control_app(self, caller, name, action)
    }
    fn host_services(
        &self,
        caller: &Caller,
    ) -> Result<Vec<(&'static str, ObservedState)>, CoreError> {
        Manager::host_services(self, caller)
    }
    fn get_database(&self, caller: &Caller, name: &str) -> Result<DatabaseView, CoreError> {
        Manager::get_database(self, caller, name)
    }
    fn list_backups(&self, caller: &Caller, name: &str) -> Result<BackupList, CoreError> {
        Manager::list_backups(self, caller, name)
    }
    fn list_domains(&self, caller: &Caller) -> Result<DomainList, CoreError> {
        Manager::list_domains(self, caller)
    }
    fn app_domains(&self, caller: &Caller, name: &str) -> Result<DomainList, CoreError> {
        Manager::app_domains(self, caller, name)
    }
}

/// Um par visto como `Backend`. Cada chamada monta o cliente com o usuário do painel que age
/// (vai no cabeçalho de origem e entra no ator da trilha do par) e relê o arquivo do token.
pub struct PeerBackend {
    config: PeerConfig,
}

impl PeerBackend {
    pub const fn new(config: PeerConfig) -> Self {
        Self { config }
    }

    fn client(&self, caller: &Caller) -> Result<PeerClient, CoreError> {
        let user = caller.actor.to_string();
        // `panel:ana` → `ana`; o par monta `peer:<token>/ana`.
        let user = user.strip_prefix("panel:").unwrap_or(&user).to_string();
        PeerClient::new(&self.config, &user).map_err(peer_error)
    }

    pub fn name(&self) -> &str {
        &self.config.name
    }

    /// Teto de uma sonda mais a listagem: duas chamadas, cada uma com o timeout do config.
    pub fn round_trip_budget(&self) -> std::time::Duration {
        self.config.timeout() * 2 + std::time::Duration::from_secs(1)
    }

    /// Sonda e, se o par respondeu, lista os apps visíveis ao token. Erro vira `PeerStatus`.
    pub fn survey(&self, caller: &Caller) -> (hephaestus_peer::PeerStatus, Vec<AppView>) {
        let client = match self.client(caller) {
            Ok(client) => client,
            Err(error) => {
                let status = hephaestus_peer::PeerStatus {
                    name: self.config.name.clone(),
                    reachable: false,
                    latency_ms: 0,
                    version: None,
                    error: Some(error.to_string()),
                };
                return (status, Vec::new());
            }
        };
        let mut status = client.probe();
        if !status.reachable {
            return (status, Vec::new());
        }
        match client.get::<AppList>("/v1/apps") {
            Ok(list) => (status, list.apps),
            Err(error) => {
                status.reachable = false;
                status.error = Some(error.short());
                (status, Vec::new())
            }
        }
    }

    fn get<T: serde::de::DeserializeOwned>(
        &self,
        caller: &Caller,
        path: &str,
    ) -> Result<T, CoreError> {
        self.client(caller)?.get(path).map_err(peer_error)
    }
}

fn not_via_peer() -> &'static str {
    tr("not available through a peer", "não disponível via par")
}

/// Erro do par vira o `CoreError` de mesmo código; o resto vira falha de origem externa.
/// Os códigos que têm variante própria voltam a ela: um `not_found` do par é "não encontrado"
/// aqui também, e não "par fora do ar".
pub fn peer_error(error: PeerError) -> CoreError {
    match error {
        PeerError::Api {
            code: Some(code),
            message,
            ..
        } => match code {
            ErrorCode::NotFound => CoreError::NotFound,
            ErrorCode::Forbidden => CoreError::Forbidden,
            ErrorCode::Conflict => CoreError::Conflict(message),
            ErrorCode::InvalidRequest => CoreError::Invalid(message),
            ErrorCode::GrantRejected => CoreError::GrantRejected(message),
            code => CoreError::source(code, message),
        },
        other => CoreError::source(ErrorCode::UpstreamUnavailable, other.short()),
    }
}

impl Backend for PeerBackend {
    fn list_apps(&self, caller: &Caller) -> Result<Vec<AppView>, CoreError> {
        Ok(self.get::<AppList>(caller, "/v1/apps")?.apps)
    }
    fn get_app(&self, caller: &Caller, name: &str) -> Result<AppView, CoreError> {
        self.get(caller, &format!("/v1/apps/{}", segment(name)?))
    }
    fn metrics_summary(&self, caller: &Caller) -> Result<MetricsSummary, CoreError> {
        self.get(caller, "/v1/metrics/summary")
    }
    fn app_metrics(
        &self,
        caller: &Caller,
        name: &str,
        range: MetricsRange,
    ) -> Result<MetricsSeries, CoreError> {
        let path = format!(
            "/v1/apps/{}/metrics?range={}",
            segment(name)?,
            range.as_str()
        );
        self.get(caller, &path)
    }
    fn availability_summary(&self, caller: &Caller) -> Result<AvailabilitySummary, CoreError> {
        self.get(caller, "/v1/availability/summary")
    }
    fn app_availability(
        &self,
        caller: &Caller,
        name: &str,
        range: AvailabilityRange,
    ) -> Result<AvailabilityReport, CoreError> {
        let path = format!(
            "/v1/apps/{}/availability?range={}",
            segment(name)?,
            range.as_str()
        );
        self.get(caller, &path)
    }
    fn audit_page(
        &self,
        caller: &Caller,
        before_id: Option<i64>,
        limit: usize,
    ) -> Result<AuditPage, CoreError> {
        let mut path = format!("/v1/audit?limit={limit}");
        if let Some(id) = before_id {
            path.push_str(&format!("&before_id={id}"));
        }
        self.get(caller, &path)
    }
    fn audit_verify(&self, caller: &Caller) -> Result<VerifyReport, CoreError> {
        self.get(caller, "/v1/audit/verify")
    }
    fn events_summary(&self, caller: &Caller) -> Result<EventSummary, CoreError> {
        self.get(caller, "/v1/events/summary")
    }
    fn app_events(
        &self,
        caller: &Caller,
        name: &str,
        query: &EventsQuery,
    ) -> Result<EventPage, CoreError> {
        let mut path = format!("/v1/apps/{}/events?", segment(name)?);
        if let Some(limit) = query.limit {
            path.push_str(&format!("limit={limit}&"));
        }
        if let Some(id) = query.before_id {
            path.push_str(&format!("before_id={id}&"));
        }
        match query.since {
            None => {}
            Some(Since::Ago(window)) => {
                path.push_str(&format!("since={}s&", window.as_secs().max(1)));
            }
            Some(Since::At(_)) => return Err(CoreError::invalid(not_via_peer())),
        }
        if !query.kinds.is_empty() {
            let kinds: Vec<&str> = query.kinds.iter().map(|kind| kind.as_str()).collect();
            path.push_str(&format!("types={}&", kinds.join(",")));
        }
        self.get(caller, path.trim_end_matches(['&', '?']))
    }
    fn whoami(&self, caller: &Caller) -> Result<WhoAmI, CoreError> {
        self.get(caller, "/v1/whoami")
    }
    fn daemon_status(
        &self,
        caller: &Caller,
        range: MetricsRange,
    ) -> Result<DaemonStatus, CoreError> {
        self.get(caller, &format!("/v1/daemon?range={}", range.as_str()))
    }
    fn control_app(
        &self,
        caller: &Caller,
        name: &str,
        action: ControlAction,
    ) -> Result<AppView, CoreError> {
        let verb = match action {
            ControlAction::Start => "start",
            ControlAction::Stop => "stop",
            ControlAction::Restart => "restart",
            _ => return Err(CoreError::invalid(not_via_peer())),
        };
        let path = format!("/v1/apps/{}/{verb}", segment(name)?);
        self.client(caller)?
            .post(&path, &serde_json::json!({}))
            .map_err(peer_error)
    }
    fn host_services(
        &self,
        _caller: &Caller,
    ) -> Result<Vec<(&'static str, ObservedState)>, CoreError> {
        Err(CoreError::invalid(not_via_peer()))
    }
    fn get_database(&self, caller: &Caller, name: &str) -> Result<DatabaseView, CoreError> {
        self.get(caller, &format!("/v1/apps/{}/database", segment(name)?))
    }
    fn list_backups(&self, caller: &Caller, name: &str) -> Result<BackupList, CoreError> {
        self.get(
            caller,
            &format!("/v1/apps/{}/database/backups", segment(name)?),
        )
    }
    fn list_domains(&self, caller: &Caller) -> Result<DomainList, CoreError> {
        self.get(caller, "/v1/domains")
    }
    fn app_domains(&self, caller: &Caller, name: &str) -> Result<DomainList, CoreError> {
        self.get(caller, &format!("/v1/apps/{}/domains", segment(name)?))
    }
}

/// Nome de app como segmento de caminho: só o alfabeto de nomes válidos, nada de `/` nem `..`.
fn segment(name: &str) -> Result<&str, CoreError> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
    if ok {
        Ok(name)
    } else {
        Err(CoreError::source(
            ErrorCode::InvalidRequest,
            tr("invalid app name", "nome de app inválido"),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segment_refuses_path_tricks() {
        assert!(segment("vps-a").is_ok());
        for bad in ["", "a/b", "..", "a?x=1", "a b", "a%2f"] {
            assert!(segment(bad).is_err(), "{bad}");
        }
    }

    fn api(code: ErrorCode) -> PeerError {
        PeerError::Api {
            status: 0,
            code: Some(code),
            message: "m".to_string(),
        }
    }

    #[test]
    fn peer_error_keeps_the_meaning_of_contract_codes() {
        assert!(matches!(
            peer_error(api(ErrorCode::NotFound)),
            CoreError::NotFound
        ));
        assert!(matches!(
            peer_error(api(ErrorCode::Forbidden)),
            CoreError::Forbidden
        ));
        assert!(matches!(
            peer_error(api(ErrorCode::Conflict)),
            CoreError::Conflict(_)
        ));
        assert!(matches!(
            peer_error(api(ErrorCode::InvalidRequest)),
            CoreError::Invalid(_)
        ));
        assert!(matches!(
            peer_error(PeerError::Timeout),
            CoreError::Source(ErrorCode::UpstreamUnavailable, _)
        ));
    }
}
