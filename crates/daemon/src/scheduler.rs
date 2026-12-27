//! Scheduler of the managed database backups: one tick per minute asks `Manager` for the backups
//! that are due. Stays up until the shutdown signal.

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
                    tracing::warn!(error = ?error, "scheduled backup pass failed");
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
