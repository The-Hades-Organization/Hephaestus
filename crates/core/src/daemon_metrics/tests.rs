use std::sync::Arc;

use hephaestus_api::{MetricsRange, PEAK_WARNING_RATIO};

use super::{DaemonInfo, DaemonSample, daemon_status};
use crate::Clock;
use crate::metrics::{RETENTION_SECS, SAMPLE_INTERVAL_SECS};
use crate::store::{Db, MIGRATIONS};

const NOW_MS: i64 = 1_700_000_000_000;
const MIB: u64 = 1024 * 1024;

fn db() -> Db {
    let clock: Clock = Arc::new(|| 1_700_000_000_000);
    Db::open_in_memory(&clock).unwrap()
}

fn info(started_at_ms: i64) -> DaemonInfo {
    DaemonInfo {
        version: "9.9.9".into(),
        pid: 42,
        started_at_ms,
    }
}

fn sample(at_ms: i64) -> DaemonSample {
    DaemonSample {
        at_ms,
        rss_bytes: Some(10 * MIB),
        cpu_usage_usec: Some(0),
        threads: Some(4),
        open_fds: Some(12),
        db_bytes: Some(MIB),
        audit_entries: Some(7),
        cgroup_memory_bytes: Some(20 * MIB),
        cgroup_peak_bytes: Some(30 * MIB),
        cgroup_swap_bytes: Some(0),
        memory_limit_bytes: Some(100 * MIB),
    }
}

fn minute_ms() -> i64 {
    i64::try_from(SAMPLE_INTERVAL_SECS * 1_000).unwrap()
}

#[test]
fn a_sample_survives_a_round_trip_including_missing_fields() {
    let db = db();
    let full = sample(NOW_MS);
    let sparse = DaemonSample {
        at_ms: NOW_MS + minute_ms(),
        rss_bytes: Some(MIB),
        ..DaemonSample::default()
    };
    db.insert_daemon_sample(&full).unwrap();
    db.insert_daemon_sample(&sparse).unwrap();
    assert_eq!(db.daemon_samples_since(0).unwrap(), vec![full, sparse]);
}

#[test]
fn pruning_keeps_the_sample_exactly_on_the_retention_edge() {
    let db = db();
    let retention_ms = i64::try_from(RETENTION_SECS * 1_000).unwrap();
    let edge = NOW_MS - retention_ms;
    db.insert_daemon_sample(&sample(edge - 1)).unwrap();
    db.insert_daemon_sample(&sample(edge)).unwrap();
    db.insert_daemon_sample(&sample(NOW_MS)).unwrap();
    assert_eq!(db.prune_daemon_samples(NOW_MS).unwrap(), 1);
    let left: Vec<i64> = db
        .daemon_samples_since(0)
        .unwrap()
        .iter()
        .map(|s| s.at_ms)
        .collect();
    assert_eq!(left, vec![edge, NOW_MS]);
}

#[test]
fn status_reports_peak_ratio_and_warns_only_above_the_threshold() {
    let db = db();
    let mut calm = sample(NOW_MS);
    calm.cgroup_peak_bytes = Some(80 * MIB);
    db.insert_daemon_sample(&calm).unwrap();
    let status = daemon_status(&db, &info(NOW_MS - 1_000), MetricsRange::Hour, NOW_MS).unwrap();
    assert_eq!(status.memory_peak_bytes, Some(80 * MIB));
    assert!((status.peak_ratio.unwrap() - PEAK_WARNING_RATIO).abs() < 1e-9);
    assert!(!status.peak_warning, "exatamente 80% ainda não avisa");

    let mut hot = sample(NOW_MS + minute_ms());
    hot.cgroup_peak_bytes = Some(81 * MIB);
    db.insert_daemon_sample(&hot).unwrap();
    let status = daemon_status(
        &db,
        &info(NOW_MS - 1_000),
        MetricsRange::Hour,
        NOW_MS + minute_ms(),
    )
    .unwrap();
    assert!(status.peak_warning);
    assert_eq!(status.version, "9.9.9");
    assert_eq!(status.pid, 42);
}

#[test]
fn the_peak_ignores_samples_from_before_this_boot() {
    let db = db();
    let mut old = sample(NOW_MS - 10 * minute_ms());
    old.cgroup_peak_bytes = Some(99 * MIB);
    db.insert_daemon_sample(&old).unwrap();
    db.insert_daemon_sample(&sample(NOW_MS)).unwrap();
    let status =
        daemon_status(&db, &info(NOW_MS - minute_ms()), MetricsRange::Hour, NOW_MS).unwrap();
    assert_eq!(status.memory_peak_bytes, Some(30 * MIB));
}

#[test]
fn the_peak_is_never_below_the_process_memory_shown_as_current() {
    let db = db();
    let mut low_cgroup = sample(NOW_MS);
    low_cgroup.rss_bytes = Some(6 * MIB);
    low_cgroup.cgroup_memory_bytes = Some(2 * MIB);
    low_cgroup.cgroup_peak_bytes = Some(2 * MIB);
    db.insert_daemon_sample(&low_cgroup).unwrap();
    let status =
        daemon_status(&db, &info(NOW_MS - minute_ms()), MetricsRange::Hour, NOW_MS).unwrap();
    let current = status.current.unwrap().rss_bytes.unwrap();
    assert_eq!(status.memory_peak_bytes, Some(6 * MIB));
    assert!(status.memory_peak_bytes.unwrap() >= current);
}

#[test]
fn without_a_ceiling_or_samples_there_is_no_ratio_and_no_warning() {
    let db = db();
    let status = daemon_status(&db, &info(NOW_MS), MetricsRange::Hour, NOW_MS).unwrap();
    assert!(status.current.is_none() && status.points.is_empty());
    assert_eq!(status.peak_ratio, None);
    assert!(!status.peak_warning);

    let mut unlimited = sample(NOW_MS);
    unlimited.memory_limit_bytes = None;
    db.insert_daemon_sample(&unlimited).unwrap();
    let status = daemon_status(&db, &info(NOW_MS - 1_000), MetricsRange::Hour, NOW_MS).unwrap();
    assert_eq!(status.peak_ratio, None);
    assert!(!status.peak_warning);
}

#[test]
fn points_are_bucketed_with_cpu_from_neighbouring_samples() {
    let db = db();
    // 1 s de CPU em 60 s => 1,67% de um núcleo.
    let mut first = sample(NOW_MS - minute_ms());
    first.cpu_usage_usec = Some(0);
    let mut second = sample(NOW_MS);
    second.cpu_usage_usec = Some(1_000_000);
    db.insert_daemon_sample(&first).unwrap();
    db.insert_daemon_sample(&second).unwrap();
    let status = daemon_status(
        &db,
        &info(NOW_MS - 2 * minute_ms()),
        MetricsRange::Hour,
        NOW_MS,
    )
    .unwrap();
    assert!(!status.points.is_empty());
    let cpu = status.current.unwrap().cpu_percent.unwrap();
    assert!((cpu - 100.0 / 60.0).abs() < 0.01, "{cpu}");
    assert_eq!(status.points.last().unwrap().audit_entries, Some(7));
}

#[test]
fn the_migration_is_listed_and_says_what_it_loses() {
    let migration = MIGRATIONS
        .iter()
        .find(|m| m.down.contains("daemon_samples"))
        .expect("migração das amostras do daemon");
    assert!(migration.down.contains("perde"));
}

#[test]
fn audit_entry_count_follows_the_trail() {
    let db = db();
    let before = db.audit_entry_count().unwrap();
    assert!(db.size_bytes().unwrap() > 0);
    assert_eq!(before, db.audit_entry_count().unwrap());
}
