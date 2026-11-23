//! Amostrador de métricas: a cada minuto lê CPU, memória e saúde de cada app e grava no SQLite.
//!
//! Roda fora do laço de eventos (`spawn_blocking`): systemd e SQLite são síncronos. Uma falha ao
//! ler um app vira log e a rodada segue com o próximo; nunca derruba o daemon.

use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use hephaestus_api::{HealthResult, ObservedState};
use hephaestus_core::Clock;
use hephaestus_core::app::App;
use hephaestus_core::daemon_metrics::{self, SelfProbe};
use hephaestus_core::events;
use hephaestus_core::metrics::{SAMPLE_INTERVAL_SECS, Sample};
use hephaestus_core::store::Db;
use hephaestus_core::systemd::{ServiceManager, instance_unit_name, observed_from};
use tokio::sync::watch;

const PROBE_TIMEOUT: Duration = Duration::from_millis(500);
const PRUNE_EVERY_ROUNDS: u64 = 60;

/// Uma rodada: uma amostra por app. Devolve quantas foram gravadas.
pub fn sample_round(db: &Db, services: &dyn ServiceManager, now_ms: i64) -> usize {
    let apps = match db.list_apps() {
        Ok(apps) => apps,
        Err(error) => {
            tracing::warn!(error = %error, "amostrador: não consegui listar os apps");
            return 0;
        }
    };
    let mut written = 0;
    for app in apps {
        let sample = sample_app(services, &app, now_ms);
        // Eventos observados (queda, falta de memória, reinício do systemd) saem da mesma rodada.
        if let Err(error) = events::observe::record_observation(
            db,
            services,
            &app.name,
            app.instance_count(),
            now_ms,
        ) {
            tracing::warn!(app = %app.name, error = %error, "amostrador: não gravei eventos");
        }
        match db.insert_sample(&app.name, &sample) {
            Ok(()) => written += 1,
            Err(error) => {
                tracing::warn!(app = %app.name, error = %error, "amostrador: não gravei a amostra");
            }
        }
    }
    written
}

/// Amostra do app: memória e CPU somam as instâncias em execução; a saúde é a pior entre elas
/// (uma instância fora já aparece como indisponível), e `NotRunning` só se nenhuma roda.
fn sample_app(services: &dyn ServiceManager, app: &App, now_ms: i64) -> Sample {
    let mut sample = Sample {
        at_ms: now_ms,
        cpu_usage_usec: None,
        memory_bytes: None,
        health: HealthResult::NotRunning,
    };
    for (index, port) in app.ports().into_iter().enumerate() {
        let unit = instance_unit_name(&app.name, index);
        let running = services
            .status(&unit)
            .is_ok_and(|status| observed_from(&status) == ObservedState::Running);
        if !running {
            continue;
        }
        let usage = services.usage(&unit);
        sample.cpu_usage_usec = sum_optional(sample.cpu_usage_usec, usage.cpu_usage_usec);
        sample.memory_bytes = sum_optional(sample.memory_bytes, usage.memory_bytes);
        sample.health = worst_health(sample.health, probe(port));
    }
    sample
}

fn sum_optional(total: Option<u64>, part: Option<u64>) -> Option<u64> {
    match (total, part) {
        (Some(total), Some(part)) => Some(total.saturating_add(part)),
        (total, part) => total.or(part),
    }
}

/// `NotRunning` cede a qualquer leitura de instância viva; `Unhealthy` vence `Healthy`.
fn worst_health(current: HealthResult, next: HealthResult) -> HealthResult {
    match (current, next) {
        (HealthResult::NotRunning, other) | (other, HealthResult::NotRunning) => other,
        (HealthResult::Unhealthy, _) | (_, HealthResult::Unhealthy) => HealthResult::Unhealthy,
        (HealthResult::Healthy, HealthResult::Healthy) => HealthResult::Healthy,
        (_, other) => other,
    }
}

fn probe(port: u16) -> HealthResult {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    match TcpStream::connect_timeout(&addr, PROBE_TIMEOUT) {
        Ok(_) => HealthResult::Healthy,
        Err(_) => HealthResult::Unhealthy,
    }
}

/// Laço do amostrador; termina quando `stopped` vira `true`.
pub async fn run(
    db: Db,
    services: Arc<dyn ServiceManager>,
    probe: Arc<SelfProbe>,
    clock: Clock,
    events_retention: Duration,
    mut stopped: watch::Receiver<bool>,
) {
    let mut ticker = tokio::time::interval(Duration::from_secs(SAMPLE_INTERVAL_SECS));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut round: u64 = 0;
    loop {
        tokio::select! {
            _ = ticker.tick() => {}
            _ = stopped.changed() => return,
        }
        let now_ms = i64::try_from(clock()).unwrap_or(i64::MAX);
        let (db_round, services_round) = (db.clone(), Arc::clone(&services));
        let probe_round = Arc::clone(&probe);
        let joined = tokio::task::spawn_blocking(move || {
            // O próprio daemon entra na mesma rodada; falha dele não atrasa os apps.
            if let Err(error) = daemon_metrics::record_sample(&db_round, &probe_round, now_ms) {
                tracing::warn!(error = %error, "amostrador: não gravei a amostra do daemon");
            }
            sample_round(&db_round, services_round.as_ref(), now_ms)
        })
        .await;
        if let Err(error) = joined {
            tracing::error!(error = %error, "amostrador: a rodada terminou sem resultado");
        }
        round += 1;
        if round.is_multiple_of(PRUNE_EVERY_ROUNDS) {
            let db_prune = db.clone();
            let pruned = tokio::task::spawn_blocking(move || {
                db_prune.prune_daemon_samples(now_ms)?;
                let retention_ms = i64::try_from(events_retention.as_millis()).unwrap_or(i64::MAX);
                db_prune.prune_events(now_ms, retention_ms)?;
                db_prune.prune_samples(now_ms)
            })
            .await;
            match pruned {
                Ok(Ok(count)) => tracing::debug!(count, "amostrador: amostras antigas apagadas"),
                Ok(Err(error)) => tracing::warn!(error = %error, "amostrador: poda falhou"),
                Err(error) => tracing::error!(error = %error, "amostrador: poda sem resultado"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use hephaestus_core::app::{AppName, DesiredState, Limits, LinuxUser, NewApp};
    use hephaestus_core::error::CoreError;
    use hephaestus_core::systemd::{ResourceUsage, UnitStatus};

    use super::*;

    struct Fake {
        active: bool,
    }

    impl ServiceManager for Fake {
        fn install_unit(&self, _: &str, _: &str) -> Result<(), CoreError> {
            Ok(())
        }
        fn start(&self, _: &str) -> Result<(), CoreError> {
            Ok(())
        }
        fn stop(&self, _: &str) -> Result<(), CoreError> {
            Ok(())
        }
        fn restart(&self, _: &str) -> Result<(), CoreError> {
            Ok(())
        }
        fn status(&self, _: &str) -> Result<UnitStatus, CoreError> {
            Ok(UnitStatus {
                load_state: "loaded".into(),
                active_state: if self.active { "active" } else { "inactive" }.into(),
                sub_state: String::new(),
            })
        }
        fn usage(&self, _: &str) -> ResourceUsage {
            ResourceUsage {
                memory_bytes: Some(1_000),
                cpu_usage_usec: Some(5_000),
            }
        }
    }

    fn db_with_app(port: u16) -> (Db, AppName) {
        let clock: Clock = Arc::new(|| 0);
        let db = Db::open_in_memory(&clock).unwrap();
        let name = AppName::parse("loja").unwrap();
        let app = NewApp {
            linux_user: LinuxUser::default_for(&name).unwrap(),
            name: name.clone(),
            port,
            limits: Limits::new(64, 50).unwrap(),
            domain: None,
            workdir_data: false,
        };
        db.insert_app(&app, DesiredState::Running, 0).unwrap();
        (db, name)
    }

    #[test]
    fn stopped_unit_is_recorded_as_not_running_without_usage() {
        let (db, name) = db_with_app(40_000);
        assert_eq!(sample_round(&db, &Fake { active: false }, 1_000), 1);
        let samples = db.samples_since(&name, 0).unwrap();
        assert_eq!(samples.len(), 1);
        assert_eq!(samples[0].health, HealthResult::NotRunning);
        assert_eq!(samples[0].memory_bytes, None);
    }

    #[test]
    fn running_unit_with_listener_is_healthy_and_keeps_usage() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (db, name) = db_with_app(port);
        sample_round(&db, &Fake { active: true }, 2_000);
        let samples = db.samples_since(&name, 0).unwrap();
        assert_eq!(samples[0].health, HealthResult::Healthy);
        assert_eq!(samples[0].memory_bytes, Some(1_000));
        assert_eq!(samples[0].cpu_usage_usec, Some(5_000));
    }

    #[test]
    fn running_unit_without_listener_is_unhealthy() {
        let port = {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            listener.local_addr().unwrap().port()
        };
        let (db, name) = db_with_app(port);
        sample_round(&db, &Fake { active: true }, 3_000);
        let samples = db.samples_since(&name, 0).unwrap();
        assert_eq!(samples[0].health, HealthResult::Unhealthy);
    }
}
