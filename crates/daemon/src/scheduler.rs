//! Agendador dos backups do banco gerenciado: um tick por minuto pede ao `Manager` os backups que
//! venceram. Fica de pé até o sinal de desligamento.

use std::time::Duration;

use tokio::sync::watch;

use crate::state::AppState;

const TICK: Duration = Duration::from_secs(60);

pub async fn run(state: AppState, mut stopped: watch::Receiver<bool>) {
    let mut ticker = tokio::time::interval(TICK);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = ticker.tick() => {
                if let Err(error) = state.blocking(|manager| manager.run_scheduled_backups()).await {
                    tracing::warn!(error = ?error, "passada de backups agendados falhou");
                }
            }
            changed = stopped.changed() => {
                if changed.is_err() || *stopped.borrow() {
                    return;
                }
            }
        }
    }
}
