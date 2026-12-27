//! The check of an app: probe (HTTP on `health_url` or TCP on the port), summarized result and
//! write. The probe sits behind a trait to test without a network and without a real clock.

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

/// Where the probe points to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeTarget {
    pub port: u16,
    pub url: Option<LoopbackUrl>,
}

impl ProbeTarget {
    /// `port` is where the app listens now and `slot_ports` are the ones of its two slots. The URL names one of
    /// them, and a slot switch moves the app to the other: the check goes to `port` with the host and the path of the
    /// URL. With a port that is not of the app the URL is discarded, because the check never leaves the app it
    /// watches; the second value says so (the caller warns once).
    pub fn new(port: u16, slot_ports: &[u16], url: Option<LoopbackUrl>) -> (Self, bool) {
        match url {
            Some(url) if url.addr().port() == port || slot_ports.contains(&url.addr().port()) => (
                Self {
                    port,
                    url: Some(url.with_port(port)),
                },
                false,
            ),
            Some(_) => (Self { port, url: None }, true),
            None => (Self { port, url: None }, false),
        }
    }
}

/// One network check. Always returns a result: a network failure is data, not an error.
pub trait AvailabilityProbe: Send + Sync {
    fn check(&self, target: &ProbeTarget, timeout: Duration) -> CheckOutcome;
}

/// The real probe: HTTP GET without redirects or a TCP connection, only on loopback.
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

/// Network failure: no latency when it timed out (the latency would be the timeout itself).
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

/// Parameters of a round.
#[derive(Debug, Clone, Copy)]
pub struct CheckSettings {
    pub timeout: Duration,
    pub failure_threshold: u32,
}

/// Whoever wants to know about state changes (alert, timeline). The monitor calls it after writing;
/// an implementation must not block.
pub trait TransitionObserver: Send + Sync {
    fn on_change(&self, change: &StateChange);
}

/// Checks an app and writes the result. An app whose desired state is `stopped` is not probed; a
/// unit that is not up counts as a failure without touching the network. With several instances the
/// app is available while at least one answers (that is what the load balancer delivers to the
/// user); with some of them out, the detail says how many are healthy.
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
