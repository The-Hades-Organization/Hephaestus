//! Pure assembly of the series: buckets per window, CPU from the difference between samples and the
//! worst health of each bucket.

use hephaestus_api::{HealthResult, MetricPoint, MetricsRange, MetricsSeries};

use super::Sample;
use crate::iso_utc;

const MS_PER_SEC: i64 = 1_000;
const USEC_PER_MS: f64 = 1_000.0;

/// Width of each bucket: 1 h in 1 min points, 24 h in 10 min, 7 d in 1 h.
pub const fn step_secs(range: MetricsRange) -> u64 {
    match range {
        MetricsRange::Hour => 60,
        MetricsRange::Day => 600,
        MetricsRange::Week => 3_600,
        // `MetricsRange` is `non_exhaustive`: a new window without its own resolution uses the
        // coarsest one.
        _ => 3_600,
    }
}

/// Percentage of one core between two samples. `None` if the counter went backwards (unit restart)
/// or if the clock did not move.
pub fn cpu_percent(previous: &Sample, current: &Sample) -> Option<f64> {
    cpu_percent_between(
        (previous.at_ms, previous.cpu_usage_usec?),
        (current.at_ms, current.cpu_usage_usec?),
    )
}

/// Like [`cpu_percent`] over pairs (time in ms, accumulated CPU in µs), for whoever samples
/// something other than an app unit.
pub fn cpu_percent_between(previous: (i64, u64), current: (i64, u64)) -> Option<f64> {
    let wall_ms = current.0.checked_sub(previous.0)?;
    if wall_ms <= 0 || current.1 < previous.1 {
        return None;
    }
    // The precision of f64 is more than enough for microseconds of CPU in a one-minute window.
    #[allow(clippy::cast_precision_loss)]
    let (used_usec, wall_usec) = (
        (current.1 - previous.1) as f64,
        wall_ms as f64 * USEC_PER_MS,
    );
    Some(used_usec / wall_usec * 100.0)
}

fn worse(a: HealthResult, b: HealthResult) -> HealthResult {
    let rank = |h: HealthResult| match h {
        HealthResult::Healthy => 0,
        HealthResult::NotRunning => 1,
        _ => 2,
    };
    if rank(b) > rank(a) { b } else { a }
}

#[derive(Default)]
struct Bucket {
    cpu: Vec<f64>,
    memory: Vec<u64>,
    health: Option<HealthResult>,
}

pub fn build_series(
    app: &str,
    range: MetricsRange,
    now_ms: i64,
    samples: &[Sample],
) -> MetricsSeries {
    build_series_with_step(app, range, step_secs(range), now_ms, samples)
}

/// Bucket width of the fleet summary: 24 h in 30 points of 48 min.
pub const SUMMARY_STEP_SECS: u64 = 2_880;

/// Like [`build_series`], with the bucket width chosen by the caller.
pub fn build_series_with_step(
    app: &str,
    range: MetricsRange,
    step: u64,
    now_ms: i64,
    samples: &[Sample],
) -> MetricsSeries {
    let step_ms = i64::try_from(step).unwrap_or(i64::MAX) * MS_PER_SEC;
    let window_ms = i64::try_from(range.duration_secs()).unwrap_or(i64::MAX) * MS_PER_SEC;
    let start = now_ms.saturating_sub(window_ms);
    let first_bucket = start.div_euclid(step_ms);

    let mut buckets: std::collections::BTreeMap<i64, Bucket> = std::collections::BTreeMap::new();
    for (index, sample) in samples.iter().enumerate() {
        if sample.at_ms < start || sample.at_ms > now_ms {
            continue;
        }
        let bucket = buckets.entry(sample.at_ms.div_euclid(step_ms)).or_default();
        if let Some(percent) = index
            .checked_sub(1)
            .and_then(|i| samples.get(i))
            .and_then(|previous| cpu_percent(previous, sample))
        {
            bucket.cpu.push(percent);
        }
        if let Some(bytes) = sample.memory_bytes {
            bucket.memory.push(bytes);
        }
        bucket.health = Some(
            bucket
                .health
                .map_or(sample.health, |h| worse(h, sample.health)),
        );
    }

    let points = buckets
        .into_iter()
        .filter(|(index, _)| *index >= first_bucket)
        .filter_map(|(index, bucket)| {
            let health = bucket.health?;
            Some(MetricPoint {
                at: iso_utc(index * step_ms),
                cpu_percent: mean(&bucket.cpu),
                memory_bytes: bucket.memory.iter().copied().max(),
                health,
            })
        })
        .collect();
    MetricsSeries {
        app: app.to_string(),
        range,
        step_secs: step,
        points,
    }
}

fn mean(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    #[allow(clippy::cast_precision_loss)]
    let count = values.len() as f64;
    Some(values.iter().sum::<f64>() / count)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(minute: i64, cpu: Option<u64>, mem: Option<u64>, health: HealthResult) -> Sample {
        Sample {
            at_ms: minute * 60_000,
            cpu_usage_usec: cpu,
            memory_bytes: mem,
            health,
        }
    }

    #[test]
    fn cpu_percent_is_the_counter_delta_over_wall_time() {
        let a = at(0, Some(0), None, HealthResult::Healthy);
        // 30 s of CPU in 60 s of clock: half a core.
        let b = at(1, Some(30_000_000), None, HealthResult::Healthy);
        let percent = cpu_percent(&a, &b).unwrap();
        assert!((percent - 50.0).abs() < 1e-9);
    }

    #[test]
    fn counter_reset_leaves_a_gap_instead_of_a_spike() {
        let a = at(0, Some(9_000_000), None, HealthResult::Healthy);
        let b = at(1, Some(100), None, HealthResult::Healthy);
        assert_eq!(cpu_percent(&a, &b), None);
    }

    #[test]
    fn missing_counter_gives_no_cpu() {
        let a = at(0, None, None, HealthResult::Healthy);
        let b = at(1, Some(100), None, HealthResult::Healthy);
        assert_eq!(cpu_percent(&a, &b), None);
    }

    #[test]
    fn empty_input_gives_an_empty_series() {
        let series = build_series("api", MetricsRange::Hour, 3_600_000, &[]);
        assert!(series.points.is_empty());
        assert_eq!(series.step_secs, 60);
    }

    #[test]
    fn samples_outside_the_window_are_left_out() {
        let now = 200 * 60_000;
        let old = at(10, None, Some(1), HealthResult::Healthy);
        let fresh = at(199, None, Some(2), HealthResult::Healthy);
        let series = build_series("api", MetricsRange::Hour, now, &[old, fresh]);
        assert_eq!(series.points.len(), 1);
        assert_eq!(series.points[0].memory_bytes, Some(2));
    }

    #[test]
    fn a_bucket_keeps_the_worst_health_and_the_peak_memory() {
        let now = 24 * 3_600_000;
        let samples = [
            at(1_380, Some(0), Some(10), HealthResult::Healthy),
            at(1_381, Some(0), Some(30), HealthResult::Unhealthy),
            at(1_382, Some(0), Some(20), HealthResult::Healthy),
        ];
        let series = build_series("api", MetricsRange::Day, now, &samples);
        assert_eq!(series.points.len(), 1);
        assert_eq!(series.points[0].health, HealthResult::Unhealthy);
        assert_eq!(series.points[0].memory_bytes, Some(30));
    }

    #[test]
    fn not_running_outranks_healthy_but_not_unhealthy() {
        assert_eq!(
            worse(HealthResult::Healthy, HealthResult::NotRunning),
            HealthResult::NotRunning
        );
        assert_eq!(
            worse(HealthResult::Unhealthy, HealthResult::NotRunning),
            HealthResult::Unhealthy
        );
    }
}
