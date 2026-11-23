//! A regra de transição entre estados, pura: sem banco, sem relógio, sem rede.

use hephaestus_api::{AvailabilityState, CheckResult};

use super::{CheckOutcome, StoredState};

/// O que fazer com o estado depois de uma checagem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decision {
    pub state: AvailabilityState,
    pub consecutive_failures: u32,
    /// O estado mudou e a mudança vira uma transição registrada.
    pub changed: bool,
}

/// Uma checagem que passa leva a `healthy` de imediato. Uma que falha só leva a `unhealthy` depois
/// de `failure_threshold` falhas seguidas: antes disso o estado anterior se mantém (um app que
/// reinicia falha uma ou duas vezes e não é incidente). App parado vai a `stopped`.
pub fn decide(
    previous: Option<&StoredState>,
    outcome: &CheckOutcome,
    failure_threshold: u32,
) -> Decision {
    let before = previous.map_or(AvailabilityState::Unknown, |prev| prev.state);
    let failures_before = previous.map_or(0, |prev| prev.consecutive_failures);
    let (state, consecutive_failures) = match outcome.result {
        CheckResult::Ok => (AvailabilityState::Healthy, 0),
        CheckResult::Stopped => (AvailabilityState::Stopped, 0),
        CheckResult::Failed => {
            let failures = failures_before.saturating_add(1);
            if failures >= failure_threshold.max(1) {
                (AvailabilityState::Unhealthy, failures)
            } else {
                (before, failures)
            }
        }
        // `CheckResult` é `non_exhaustive`: resultado novo sem regra aqui mantém o estado e
        // não conta como falha, para não inventar um incidente.
        _ => (before, failures_before),
    };
    Decision {
        state,
        consecutive_failures,
        changed: state != before && state != AvailabilityState::Unknown,
    }
}
