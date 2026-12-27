//! Monitor de disponibilidade: a cada `interval` checa cada app (GET no `health_url` ou TCP na
//! porta) e grava o resultado no SQLite.
//!
//! Uma rodada nunca sobrepõe a seguinte: o laço espera a rodada inteira antes do próximo tick, e
//! um tick atrasado é descartado. Dentro da rodada, no máximo `concurrency` apps são checados ao
//! mesmo tempo, cada um em `spawn_blocking` (systemd e SQLite são síncronos).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hephaestus_core::Clock;
use hephaestus_core::availability::{
    AvailabilityProbe, CheckSettings, NetworkProbe, ProbeTarget, TransitionObserver, check_app,
};
use hephaestus_core::deploy::http::LoopbackUrl;
use hephaestus_core::store::Db;
use hephaestus_core::systemd::ServiceManager;
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;

use crate::config::HealthConfig;

/// A poda roda de hora em hora.
const PRUNE_EVERY_SECS: u64 = 3600;

/// Quantas rodadas cabem em 1 h com este intervalo (mínimo 1).
fn prune_every_rounds(interval_secs: u64) -> u64 {
    (PRUNE_EVERY_SECS / interval_secs.max(1)).max(1)
}

/// Tudo que o monitor precisa, já montado.
pub struct Monitor {
    pub db: Db,
    pub services: Arc<dyn ServiceManager>,
    pub probe: Arc<dyn AvailabilityProbe>,
    pub clock: Clock,
    pub config: HealthConfig,
    /// `health_url` declarado por app (de `[deploy.apps.<app>]`).
    pub health_urls: HashMap<String, LoopbackUrl>,
    /// Quem quer saber das mudanças de estado (a linha do tempo, os alertas). Vazio por ora.
    pub observers: Vec<Arc<dyn TransitionObserver>>,
}

impl Monitor {
    pub fn network(
        db: Db,
        services: Arc<dyn ServiceManager>,
        clock: Clock,
        config: HealthConfig,
        health_urls: HashMap<String, LoopbackUrl>,
    ) -> Self {
        Self {
            db,
            services,
            probe: Arc::new(NetworkProbe),
            clock,
            config,
            health_urls,
            observers: Vec::new(),
        }
    }

    fn settings(&self) -> CheckSettings {
        CheckSettings {
            timeout: Duration::from_secs(self.config.timeout_secs),
            failure_threshold: self.config.failure_threshold,
        }
    }

    fn now_ms(&self) -> i64 {
        i64::try_from((self.clock)()).unwrap_or(i64::MAX)
    }
}

/// Uma rodada: checa todos os apps e devolve quantas checagens foram gravadas.
pub async fn run_round(monitor: &Arc<Monitor>, warned: &Arc<Mutex<HashSet<String>>>) -> usize {
    let db = monitor.db.clone();
    let apps = match tokio::task::spawn_blocking(move || db.list_apps()).await {
        Ok(Ok(apps)) => apps,
        Ok(Err(error)) => {
            tracing::warn!(error = %error, "health: could not list the apps");
            return 0;
        }
        Err(error) => {
            tracing::error!(error = %error, "health: the listing ended without a result");
            return 0;
        }
    };
    let permits = Arc::new(Semaphore::new(monitor.config.concurrency));
    let mut tasks = JoinSet::new();
    for app in apps {
        let (monitor, warned, permits) = (
            Arc::clone(monitor),
            Arc::clone(warned),
            Arc::clone(&permits),
        );
        tasks.spawn(async move {
            let Ok(_permit) = permits.acquire_owned().await else {
                return false;
            };
            tokio::task::spawn_blocking(move || check_one(&monitor, &warned, &app))
                .await
                .unwrap_or(false)
        });
    }
    let mut written = 0;
    while let Some(done) = tasks.join_next().await {
        if done.unwrap_or(false) {
            written += 1;
        }
    }
    written
}

/// O `health_url` guardado pela API vence o do `config.toml`; se a leitura ou o valor falham, vale
/// o do arquivo e o motivo vai para o log.
fn health_url_for(monitor: &Monitor, app: &hephaestus_core::app::App) -> Option<LoopbackUrl> {
    let stored = monitor
        .db
        .get_deploy_overrides(&app.name)
        .and_then(|overrides| {
            overrides
                .health_url
                .map(|url| LoopbackUrl::parse(&url))
                .transpose()
        });
    match stored {
        Ok(Some(url)) => Some(url),
        Ok(None) => monitor.health_urls.get(app.name.as_str()).cloned(),
        Err(error) => {
            tracing::warn!(app = %app.name, error = %error, "health: unreadable health_url override; using the one in the file");
            monitor.health_urls.get(app.name.as_str()).cloned()
        }
    }
}

fn check_one(
    monitor: &Monitor,
    warned: &Mutex<HashSet<String>>,
    app: &hephaestus_core::app::App,
) -> bool {
    let (target, dropped) = ProbeTarget::new(app.port, health_url_for(monitor, app));
    if dropped
        && warned
            .lock()
            .is_ok_and(|mut set| set.insert(app.name.to_string()))
    {
        tracing::warn!(
            app = %app.name,
            "health: health_url points to a port other than the app's; checking over TCP on \
             the app's port"
        );
    }
    match check_app(
        &monitor.db,
        monitor.services.as_ref(),
        monitor.probe.as_ref(),
        app,
        &target,
        monitor.now_ms(),
        monitor.settings(),
    ) {
        Ok(change) => {
            if let Some(change) = change {
                tracing::info!(
                    app = %change.app,
                    from = ?change.from,
                    to = ?change.to,
                    detail = change.detail.as_deref().unwrap_or(""),
                    "health: the app's state changed"
                );
                for observer in &monitor.observers {
                    observer.on_change(&change);
                }
            }
            true
        }
        Err(error) => {
            tracing::warn!(app = %app.name, error = %error, "health: could not write the check");
            false
        }
    }
}

fn prune(monitor: &Monitor) {
    let raw = i64::try_from(monitor.config.raw_retention().as_millis()).unwrap_or(i64::MAX);
    let kept = i64::try_from(monitor.config.retention().as_millis()).unwrap_or(i64::MAX);
    match monitor.db.prune_availability(monitor.now_ms(), raw, kept) {
        Ok(pruned) => tracing::debug!(?pruned, "health: old history deleted"),
        Err(error) => tracing::warn!(error = %error, "health: pruning failed"),
    }
}

/// Laço do monitor; termina quando `stopped` vira `true`.
pub async fn run(monitor: Arc<Monitor>, mut stopped: watch::Receiver<bool>) {
    let mut ticker = tokio::time::interval(Duration::from_secs(monitor.config.interval_secs));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let warned = Arc::new(Mutex::new(HashSet::new()));
    let prune_every = prune_every_rounds(monitor.config.interval_secs);
    let mut round: u64 = 0;
    loop {
        tokio::select! {
            _ = ticker.tick() => {}
            _ = stopped.changed() => return,
        }
        run_round(&monitor, &warned).await;
        if round.is_multiple_of(prune_every) {
            let for_prune = Arc::clone(&monitor);
            if let Err(error) = tokio::task::spawn_blocking(move || prune(&for_prune)).await {
                tracing::error!(error = %error, "health: the pruning ended without a result");
            }
        }
        round += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::prune_every_rounds;

    #[test]
    fn prune_happens_about_once_an_hour_whatever_the_interval() {
        assert_eq!(prune_every_rounds(30), 120);
        assert_eq!(prune_every_rounds(5), 720);
        assert_eq!(prune_every_rounds(60), 60);
        assert_eq!(prune_every_rounds(3600), 1);
        assert_eq!(prune_every_rounds(7200), 1);
        assert_eq!(prune_every_rounds(0), 3600);
    }
}
