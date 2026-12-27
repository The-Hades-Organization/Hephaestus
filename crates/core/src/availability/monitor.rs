//! A checagem de um app: sonda (HTTP no `health_url` ou TCP na porta), resultado resumido e
//! gravação. A sonda fica atrás de uma trait para testar sem rede e sem relógio de verdade.

use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use hephaestus_api::tr;
use hephaestus_api::{CheckResult, DesiredState, ObservedState, ProbeKind};

use super::{CheckOutcome, StateChange};
use crate::app::App;
use crate::deploy::http::{LoopbackUrl, exchange};
use crate::error::CoreError;
use crate::store::Db;
use crate::systemd::{ServiceManager, app_instance_unit, observed_from};

/// Para onde a sonda aponta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeTarget {
    pub port: u16,
    pub url: Option<LoopbackUrl>,
}

impl ProbeTarget {
    /// `url` só vale se apontar para a porta do app: a checagem nunca sai do app que vigia.
    /// O segundo valor diz que a URL foi descartada por outra porta (o chamador avisa uma vez).
    pub fn new(port: u16, url: Option<LoopbackUrl>) -> (Self, bool) {
        match url {
            Some(url) if url.addr().port() == port => (
                Self {
                    port,
                    url: Some(url),
                },
                false,
            ),
            Some(_) => (Self { port, url: None }, true),
            None => (Self { port, url: None }, false),
        }
    }
}

/// Uma checagem de rede. Devolve sempre um resultado: falha de rede é dado, não erro.
pub trait AvailabilityProbe: Send + Sync {
    fn check(&self, target: &ProbeTarget, timeout: Duration) -> CheckOutcome;
}

/// A sonda de verdade: GET HTTP sem redirect ou conexão TCP, só em loopback.
pub struct NetworkProbe;

impl AvailabilityProbe for NetworkProbe {
    fn check(&self, target: &ProbeTarget, timeout: Duration) -> CheckOutcome {
        let started = Instant::now();
        match &target.url {
            Some(url) => {
                let result = exchange(url, "GET", None, timeout);
                let latency = elapsed_ms(started);
                match result {
                    Ok(reply) if (200..300).contains(&reply.status) => outcome(
                        CheckResult::Ok,
                        ProbeKind::Http,
                        Some(latency),
                        Some(reply.status),
                        None,
                    ),
                    Ok(reply) => outcome(
                        CheckResult::Failed,
                        ProbeKind::Http,
                        Some(latency),
                        Some(reply.status),
                        Some(format!("status {}", reply.status)),
                    ),
                    Err(error) => failure(ProbeKind::Http, &error, latency),
                }
            }
            None => {
                let addr = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), target.port);
                match TcpStream::connect_timeout(&addr, timeout) {
                    Ok(_) => outcome(
                        CheckResult::Ok,
                        ProbeKind::Tcp,
                        Some(elapsed_ms(started)),
                        None,
                        None,
                    ),
                    Err(error) => failure(ProbeKind::Tcp, &error, elapsed_ms(started)),
                }
            }
        }
    }
}

fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn outcome(
    result: CheckResult,
    probe: ProbeKind,
    latency_ms: Option<u64>,
    http_status: Option<u16>,
    detail: Option<String>,
) -> CheckOutcome {
    CheckOutcome {
        result,
        probe,
        latency_ms,
        http_status,
        detail,
    }
}

/// Falha de rede: sem latência quando foi tempo esgotado (a latência seria o próprio timeout).
fn failure(probe: ProbeKind, error: &std::io::Error, latency: u64) -> CheckOutcome {
    let timed_out = matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock);
    let detail = if timed_out {
        tr("timed out", tr("timed out", "tempo esgotado")).to_string()
    } else {
        tr!("no answer ({})", "sem resposta ({})", error.kind())
    };
    outcome(
        CheckResult::Failed,
        probe,
        (!timed_out).then_some(latency),
        None,
        Some(detail),
    )
}

/// Parâmetros de uma rodada.
#[derive(Debug, Clone, Copy)]
pub struct CheckSettings {
    pub timeout: Duration,
    pub failure_threshold: u32,
}

/// Quem quer saber das mudanças de estado (alerta, linha do tempo). O monitor chama depois de
/// gravar; implementação não pode bloquear.
pub trait TransitionObserver: Send + Sync {
    fn on_change(&self, change: &StateChange);
}

/// Checa um app e grava o resultado. App com estado desejado `stopped` não é sondado; unit que não
/// está de pé conta como falha sem tocar a rede. Com várias instâncias o app está disponível
/// enquanto ao menos uma responde (é o que o balanceador entrega ao usuário); com parte fora, o
/// detalhe diz quantas estão saudáveis.
pub fn check_app(
    db: &Db,
    services: &dyn ServiceManager,
    probe: &dyn AvailabilityProbe,
    app: &App,
    target: &ProbeTarget,
    now_ms: i64,
    settings: CheckSettings,
) -> Result<Option<StateChange>, CoreError> {
    let result = if app.desired == DesiredState::Stopped {
        CheckOutcome::stopped()
    } else {
        check_instances(services, probe, app, target, settings)
    };
    db.record_check(&app.name, now_ms, &result, settings.failure_threshold)
}

fn check_instances(
    services: &dyn ServiceManager,
    probe: &dyn AvailabilityProbe,
    app: &App,
    target: &ProbeTarget,
    settings: CheckSettings,
) -> CheckOutcome {
    let mut outcomes: Vec<CheckOutcome> = app
        .ports()
        .into_iter()
        .enumerate()
        .map(|(index, port)| {
            let unit = app_instance_unit(app, index);
            match services.status(&unit) {
                Ok(status) if observed_from(&status) == ObservedState::Running => {
                    let instance_target = ProbeTarget {
                        port,
                        url: target.url.as_ref().map(|url| url.with_port(port)),
                    };
                    probe.check(&instance_target, settings.timeout)
                }
                Ok(_) | Err(_) => CheckOutcome::unit_inactive(),
            }
        })
        .collect();
    if outcomes.len() == 1 {
        return outcomes.remove(0);
    }
    let total = outcomes.len();
    let healthy = outcomes
        .iter()
        .filter(|outcome| outcome.result == CheckResult::Ok)
        .count();
    let mut chosen = match outcomes
        .iter()
        .position(|outcome| outcome.result == CheckResult::Ok)
    {
        Some(position) => outcomes.swap_remove(position),
        None => outcomes.swap_remove(0),
    };
    if healthy > 0 && healthy < total {
        chosen.detail = Some(tr!(
            "{healthy}/{total} healthy instances",
            "{healthy}/{total} instâncias saudáveis"
        ));
    }
    chosen
}
