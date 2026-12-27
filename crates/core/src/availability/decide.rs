//! The transition rule between states, pure: no database, no clock, no network.

use hephaestus_api::{AvailabilityState, CheckResult};

use super::{CheckOutcome, StoredState};

/// What to do with the state after a check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decision {
    pub state: AvailabilityState,
    pub consecutive_failures: u32,
    /// The state changed and the change becomes a recorded transition.
    pub changed: bool,
}

/// A check that passes leads to `healthy` right away. One that fails only leads to `unhealthy`
/// after `failure_threshold` failures in a row: before that the previous state holds (an app that
/// restarts fails once or twice and is not an incident). A stopped app goes to `stopped`.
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
        // `CheckResult` is `non_exhaustive`: a new result without a rule here keeps the state and
        // does not count as a failure, so as not to invent an incident.
        _ => (before, failures_before),
    };
    Decision {
        state,
        consecutive_failures,
        changed: state != before && state != AvailabilityState::Unknown,
    }
}
