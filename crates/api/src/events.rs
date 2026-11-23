//! Linha do tempo de eventos: deploys, reinícios, quedas, falta de memória e mudanças de saúde de
//! cada app. `GET /v1/apps/{nome}/events` e `GET /v1/events` (feed global), permissão `app.read`.

use serde::{Deserialize, Serialize};

/// Teto de itens por página, imposto pelo servidor.
pub const MAX_EVENTS_PAGE: usize = 200;
/// Itens por página quando o pedido não diz.
pub const DEFAULT_EVENTS_PAGE: usize = 50;

/// O que aconteceu. O enum só cresce: o texto vai para o banco e para o fio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum EventKind {
    /// Release nova ativa.
    Deploy,
    /// Release recusada ou revertida sozinha.
    DeployFailed,
    /// Volta para uma release anterior, manual ou automática.
    Rollback,
    Start,
    Stop,
    Restart,
    /// A unit falhou ou o systemd a reiniciou depois de uma falha.
    Crash,
    /// O kernel matou um processo do app por falta de memória (`oom_kill` da cgroup).
    OomKill,
    /// A checagem de disponibilidade passou a falhar.
    HealthDown,
    /// A checagem de disponibilidade voltou a responder.
    HealthUp,
    /// Variáveis de ambiente alteradas (só os nomes vão no detalhe).
    EnvChanged,
    /// O systemd reiniciou o app várias vezes entre duas amostras.
    RestartBurst,
    /// Deploy azul/verde: a release nova subiu na porta temporária e passou na saúde.
    DeployStaged,
    /// Deploy azul/verde: a rota do Caddy passou para a release nova.
    DeploySwitched,
    /// Deploy azul/verde: a release antiga foi drenada e parada; a nova está na porta oficial.
    DeployDrained,
}

impl EventKind {
    /// Todos os tipos, na ordem do enum.
    pub const ALL: [Self; 15] = [
        Self::Deploy,
        Self::DeployFailed,
        Self::Rollback,
        Self::Start,
        Self::Stop,
        Self::Restart,
        Self::Crash,
        Self::OomKill,
        Self::HealthDown,
        Self::HealthUp,
        Self::EnvChanged,
        Self::RestartBurst,
        Self::DeployStaged,
        Self::DeploySwitched,
        Self::DeployDrained,
    ];

    /// Forma textual do fio e do banco.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Deploy => "deploy",
            Self::DeployFailed => "deploy_failed",
            Self::Rollback => "rollback",
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
            Self::Crash => "crash",
            Self::OomKill => "oom_kill",
            Self::HealthDown => "health_down",
            Self::HealthUp => "health_up",
            Self::EnvChanged => "env_changed",
            Self::RestartBurst => "restart_burst",
            Self::DeployStaged => "deploy_staged",
            Self::DeploySwitched => "deploy_switched",
            Self::DeployDrained => "deploy_drained",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == text)
    }

    /// Eventos que merecem aparecer no resumo da Frota: o que mexe com a disponibilidade do app.
    pub const fn is_notable(self) -> bool {
        match self {
            Self::Deploy
            | Self::DeployFailed
            | Self::Rollback
            | Self::Crash
            | Self::OomKill
            | Self::HealthDown
            | Self::HealthUp
            | Self::RestartBurst => true,
            Self::Start
            | Self::Stop
            | Self::Restart
            | Self::EnvChanged
            | Self::DeployStaged
            | Self::DeploySwitched
            | Self::DeployDrained => false,
        }
    }
}

/// Um evento da linha do tempo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventView {
    pub id: i64,
    pub app: String,
    pub kind: EventKind,
    /// Instante, ISO 8601 em UTC.
    pub at: String,
    /// Quem fez (`cli:…`, `panel:…`, `mcp:…`); ausente nos eventos observados.
    #[serde(default)]
    pub actor: Option<String>,
    /// Texto curto, sem segredo.
    #[serde(default)]
    pub detail: Option<String>,
    /// Id do registro na trilha de auditoria, quando o evento nasce de uma ação.
    #[serde(default)]
    pub audit_id: Option<i64>,
    /// Release envolvida (deploy, rollback).
    #[serde(default)]
    pub release: Option<String>,
}

/// Página de eventos, do mais novo para o mais antigo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventPage {
    pub events: Vec<EventView>,
    /// Passe em `before_id` para a página seguinte; ausente na última.
    #[serde(default)]
    pub next_before_id: Option<i64>,
}

/// Último evento relevante de um app, para o resumo da Frota.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventSummaryRow {
    pub app: String,
    pub last: EventView,
}

/// `GET /v1/events/summary`: o último evento relevante de cada app visível ao chamador.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EventSummary {
    pub apps: Vec<EventSummaryRow>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_round_trips_through_its_text() {
        for kind in EventKind::ALL {
            assert_eq!(EventKind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(EventKind::parse("desconhecido"), None);
    }

    #[test]
    fn wire_text_matches_the_serde_name() {
        for kind in EventKind::ALL {
            let json = serde_json::to_string(&kind).unwrap();
            assert_eq!(json, format!("\"{}\"", kind.as_str()));
        }
    }
}
