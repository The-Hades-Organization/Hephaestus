//! O próprio daemon como série: uma amostra por minuto de RSS, CPU, threads, descritores, tamanho
//! do SQLite e da trilha, e da cgroup (`memory.current`, `memory.peak`, swap), com retenção de
//! 7 dias. Mesmo desenho das métricas de app: o contador de CPU é gravado como veio e a
//! porcentagem sai da diferença entre amostras vizinhas, na leitura.

mod probe;

use std::collections::BTreeMap;

use hephaestus_api::tr;
use hephaestus_api::{DaemonSampleView, DaemonStatus, MetricsRange, PEAK_WARNING_RATIO};
use rusqlite::{OptionalExtension, Row, params};

use crate::error::CoreError;
use crate::iso_utc;
use crate::metrics::{RETENTION_SECS, SAMPLE_INTERVAL_SECS, cpu_percent_between, step_secs};
use crate::store::Db;

pub use probe::{CgroupReading, ProcessReading, SelfProbe};

const MS_PER_SEC: i64 = 1_000;

/// Uma leitura do daemon num instante.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DaemonSample {
    pub at_ms: i64,
    pub rss_bytes: Option<u64>,
    /// Tempo de CPU acumulado do processo, em microssegundos.
    pub cpu_usage_usec: Option<u64>,
    pub threads: Option<u64>,
    pub open_fds: Option<u64>,
    pub db_bytes: Option<u64>,
    pub audit_entries: Option<u64>,
    pub cgroup_memory_bytes: Option<u64>,
    pub cgroup_peak_bytes: Option<u64>,
    pub cgroup_swap_bytes: Option<u64>,
    pub memory_limit_bytes: Option<u64>,
}

/// Quem é este processo, para o estado que a API devolve.
#[derive(Debug, Clone)]
pub struct DaemonInfo {
    pub version: String,
    pub pid: u32,
    pub started_at_ms: i64,
}

fn to_i64(value: Option<u64>) -> Result<Option<i64>, CoreError> {
    value
        .map(|v| {
            i64::try_from(v).map_err(|_| {
                CoreError::Internal(
                    tr(
                        "daemon sample value out of range",
                        "valor de amostra do daemon fora da faixa",
                    )
                    .into(),
                )
            })
        })
        .transpose()
}

fn to_u64(value: Option<i64>) -> Option<u64> {
    value.and_then(|v| u64::try_from(v).ok())
}

const COLUMNS: &str = "at_ms, rss_bytes, cpu_usage_usec, threads, open_fds, db_bytes, \
    audit_entries, cgroup_memory_bytes, cgroup_peak_bytes, cgroup_swap_bytes, memory_limit_bytes";

fn read_sample(row: &Row<'_>) -> rusqlite::Result<DaemonSample> {
    let number = |index: usize| row.get::<_, Option<i64>>(index).map(to_u64);
    Ok(DaemonSample {
        at_ms: row.get(0)?,
        rss_bytes: number(1)?,
        cpu_usage_usec: number(2)?,
        threads: number(3)?,
        open_fds: number(4)?,
        db_bytes: number(5)?,
        audit_entries: number(6)?,
        cgroup_memory_bytes: number(7)?,
        cgroup_peak_bytes: number(8)?,
        cgroup_swap_bytes: number(9)?,
        memory_limit_bytes: number(10)?,
    })
}

impl Db {
    pub fn insert_daemon_sample(&self, sample: &DaemonSample) -> Result<(), CoreError> {
        let values = [
            to_i64(sample.rss_bytes)?,
            to_i64(sample.cpu_usage_usec)?,
            to_i64(sample.threads)?,
            to_i64(sample.open_fds)?,
            to_i64(sample.db_bytes)?,
            to_i64(sample.audit_entries)?,
            to_i64(sample.cgroup_memory_bytes)?,
            to_i64(sample.cgroup_peak_bytes)?,
            to_i64(sample.cgroup_swap_bytes)?,
            to_i64(sample.memory_limit_bytes)?,
        ];
        self.with(|conn| {
            conn.execute(
                &format!(
                    "INSERT OR REPLACE INTO daemon_samples ({COLUMNS}) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)"
                ),
                params![
                    sample.at_ms,
                    values[0],
                    values[1],
                    values[2],
                    values[3],
                    values[4],
                    values[5],
                    values[6],
                    values[7],
                    values[8],
                    values[9]
                ],
            )?;
            Ok(())
        })
    }

    /// Amostras com `at_ms >= since_ms`, da mais antiga para a mais nova.
    pub fn daemon_samples_since(&self, since_ms: i64) -> Result<Vec<DaemonSample>, CoreError> {
        self.with(|conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {COLUMNS} FROM daemon_samples WHERE at_ms >= ?1 ORDER BY at_ms"
            ))?;
            let rows = statement
                .query_map(params![since_ms], read_sample)?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
    }

    /// Apaga amostras mais velhas que a retenção. Devolve quantas.
    pub fn prune_daemon_samples(&self, now_ms: i64) -> Result<usize, CoreError> {
        let limit = i64::try_from(RETENTION_SECS * 1_000).map_err(|_| {
            CoreError::Internal(tr("retention out of range", "retenção fora da faixa").into())
        })?;
        self.with(|conn| {
            Ok(conn.execute(
                "DELETE FROM daemon_samples WHERE at_ms < ?1",
                params![now_ms.saturating_sub(limit)],
            )?)
        })
    }

    /// O maior valor de memória desde `since_ms`: o maior entre `memory.peak` da cgroup (ou, sem ele,
    /// o `memory.current` amostrado) e o RSS do processo. O RSS entra porque conta páginas
    /// mapeadas que a cgroup pode não cobrar; sem ele o pico saía menor que a "memória do
    /// processo" exibida ao lado.
    pub fn daemon_peak_since(&self, since_ms: i64) -> Result<Option<u64>, CoreError> {
        self.with(|conn| {
            let peak: Option<i64> = conn.query_row(
                "SELECT MAX(MAX(COALESCE(cgroup_peak_bytes, cgroup_memory_bytes, 0), \
                                COALESCE(rss_bytes, 0))) \
                 FROM daemon_samples WHERE at_ms >= ?1",
                params![since_ms],
                |row| row.get(0),
            )?;
            Ok(to_u64(peak))
        })
    }

    /// Tamanho lógico do banco: páginas × tamanho da página (o WAL fica de fora).
    pub fn size_bytes(&self) -> Result<u64, CoreError> {
        self.with(|conn| {
            let pages: i64 = conn.query_row("PRAGMA page_count", [], |row| row.get(0))?;
            let page_size: i64 = conn.query_row("PRAGMA page_size", [], |row| row.get(0))?;
            Ok(u64::try_from(pages.saturating_mul(page_size)).unwrap_or(0))
        })
    }

    /// Registros já gravados na trilha. Lê o contador do `AUTOINCREMENT`, sem varrer a tabela.
    pub fn audit_entry_count(&self) -> Result<u64, CoreError> {
        self.with(|conn| {
            let seq: Option<i64> = conn
                .query_row(
                    "SELECT seq FROM sqlite_sequence WHERE name = 'audit_log'",
                    [],
                    |row| row.get(0),
                )
                .optional()?;
            Ok(to_u64(seq).unwrap_or(0))
        })
    }
}

/// Lê o processo e a cgroup e monta a amostra. Uma fonte do banco que falha vira campo vazio e log:
/// o amostrador não para por causa de um número.
pub fn take_sample(db: &Db, probe: &SelfProbe, at_ms: i64) -> DaemonSample {
    let process = probe.process();
    let cgroup = probe.cgroup();
    DaemonSample {
        at_ms,
        rss_bytes: process.rss_bytes,
        cpu_usage_usec: process.cpu_usage_usec,
        threads: process.threads,
        open_fds: process.open_fds,
        db_bytes: db
            .size_bytes()
            .inspect_err(
                |error| tracing::warn!(error = %error, "could not read the size of the database"),
            )
            .ok(),
        audit_entries: db
            .audit_entry_count()
            .inspect_err(|error| tracing::warn!(error = %error, "could not count the trail"))
            .ok(),
        cgroup_memory_bytes: cgroup.memory_bytes,
        cgroup_peak_bytes: cgroup.peak_bytes,
        cgroup_swap_bytes: cgroup.swap_bytes,
        memory_limit_bytes: cgroup.limit_bytes,
    }
}

/// Lê e grava uma amostra.
pub fn record_sample(db: &Db, probe: &SelfProbe, at_ms: i64) -> Result<(), CoreError> {
    db.insert_daemon_sample(&take_sample(db, probe, at_ms))
}

#[derive(Default)]
struct Bucket {
    cpu: Vec<f64>,
    rss: Option<u64>,
    threads: Option<u64>,
    fds: Option<u64>,
    db: Option<u64>,
    audit: Option<u64>,
    memory: Option<u64>,
    peak: Option<u64>,
    swap: Option<u64>,
}

fn max_of(current: Option<u64>, next: Option<u64>) -> Option<u64> {
    match (current, next) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

fn cpu_between(previous: &DaemonSample, current: &DaemonSample) -> Option<f64> {
    cpu_percent_between(
        (previous.at_ms, previous.cpu_usage_usec?),
        (current.at_ms, current.cpu_usage_usec?),
    )
}

fn view(at_ms: i64, cpu_percent: Option<f64>, sample: &DaemonSample) -> DaemonSampleView {
    DaemonSampleView {
        at: iso_utc(at_ms),
        rss_bytes: sample.rss_bytes,
        cpu_percent,
        threads: sample.threads.and_then(|v| u32::try_from(v).ok()),
        open_fds: sample.open_fds.and_then(|v| u32::try_from(v).ok()),
        db_bytes: sample.db_bytes,
        audit_entries: sample.audit_entries,
        cgroup_memory_bytes: sample.cgroup_memory_bytes,
        cgroup_peak_bytes: sample.cgroup_peak_bytes,
        cgroup_swap_bytes: sample.cgroup_swap_bytes,
    }
}

/// Memória, threads e descritores saem como o máximo do balde (o que importa é o pico); CPU como
/// média; tamanho do banco e da trilha como o último valor.
fn build_points(
    range: MetricsRange,
    now_ms: i64,
    samples: &[DaemonSample],
) -> Vec<DaemonSampleView> {
    let step_ms = i64::try_from(step_secs(range)).unwrap_or(i64::MAX) * MS_PER_SEC;
    let window_ms = i64::try_from(range.duration_secs()).unwrap_or(i64::MAX) * MS_PER_SEC;
    let start = now_ms.saturating_sub(window_ms);
    let mut buckets: BTreeMap<i64, Bucket> = BTreeMap::new();
    for (index, sample) in samples.iter().enumerate() {
        if sample.at_ms < start || sample.at_ms > now_ms {
            continue;
        }
        let bucket = buckets.entry(sample.at_ms.div_euclid(step_ms)).or_default();
        if let Some(percent) = index
            .checked_sub(1)
            .and_then(|i| samples.get(i))
            .and_then(|previous| cpu_between(previous, sample))
        {
            bucket.cpu.push(percent);
        }
        bucket.rss = max_of(bucket.rss, sample.rss_bytes);
        bucket.threads = max_of(bucket.threads, sample.threads);
        bucket.fds = max_of(bucket.fds, sample.open_fds);
        bucket.memory = max_of(bucket.memory, sample.cgroup_memory_bytes);
        bucket.peak = max_of(bucket.peak, sample.cgroup_peak_bytes);
        bucket.swap = max_of(bucket.swap, sample.cgroup_swap_bytes);
        bucket.db = sample.db_bytes.or(bucket.db);
        bucket.audit = sample.audit_entries.or(bucket.audit);
    }
    buckets
        .into_iter()
        .map(|(index, bucket)| {
            let carrier = DaemonSample {
                rss_bytes: bucket.rss,
                threads: bucket.threads,
                open_fds: bucket.fds,
                db_bytes: bucket.db,
                audit_entries: bucket.audit,
                cgroup_memory_bytes: bucket.memory,
                cgroup_peak_bytes: bucket.peak,
                cgroup_swap_bytes: bucket.swap,
                ..DaemonSample::default()
            };
            view(index * step_ms, mean(&bucket.cpu), &carrier)
        })
        .collect()
}

fn mean(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    #[allow(clippy::cast_precision_loss)]
    let count = values.len() as f64;
    Some(values.iter().sum::<f64>() / count)
}

/// Razão do pico sobre o teto; `None` sem um dos dois ou com teto zero.
fn peak_ratio(peak: Option<u64>, limit: Option<u64>) -> Option<f64> {
    let (peak, limit) = (peak?, limit.filter(|l| *l > 0)?);
    #[allow(clippy::cast_precision_loss)]
    Some(peak as f64 / limit as f64)
}

/// Estado do daemon e a série da janela pedida.
pub fn daemon_status(
    db: &Db,
    info: &DaemonInfo,
    range: MetricsRange,
    now_ms: i64,
) -> Result<DaemonStatus, CoreError> {
    let window_ms = i64::try_from(range.duration_secs() * 1_000).map_err(|_| {
        CoreError::Internal(tr("window out of range", "janela fora da faixa").into())
    })?;
    // Uma amostra a mais antes da janela, para a CPU do primeiro ponto ter com o que comparar.
    let lead_ms = i64::try_from(SAMPLE_INTERVAL_SECS * 2_000).map_err(|_| {
        CoreError::Internal(tr("interval out of range", "intervalo fora da faixa").into())
    })?;
    let since = now_ms.saturating_sub(window_ms).saturating_sub(lead_ms);
    let samples = db.daemon_samples_since(since)?;
    let latest = samples.last();
    let current = latest.map(|sample| {
        let cpu = samples
            .len()
            .checked_sub(2)
            .and_then(|i| samples.get(i))
            .and_then(|previous| cpu_between(previous, sample));
        view(sample.at_ms, cpu, sample)
    });
    let limit = latest.and_then(|sample| sample.memory_limit_bytes);
    // O pico nunca fica abaixo do que o próprio status mostra como atual.
    let peak = db
        .daemon_peak_since(info.started_at_ms)?
        .filter(|peak| *peak > 0)
        .max(current.as_ref().and_then(|view| view.rss_bytes));
    let ratio = peak_ratio(peak, limit);
    Ok(DaemonStatus {
        version: info.version.clone(),
        pid: info.pid,
        started_at: iso_utc(info.started_at_ms),
        uptime_secs: u64::try_from(now_ms.saturating_sub(info.started_at_ms) / MS_PER_SEC)
            .unwrap_or(0),
        memory_limit_bytes: limit,
        memory_peak_bytes: peak,
        peak_ratio: ratio,
        peak_warning: ratio.is_some_and(|r| r > PEAK_WARNING_RATIO),
        current,
        range,
        step_secs: step_secs(range),
        points: build_points(range, now_ms, &samples),
    })
}

#[cfg(test)]
mod tests;
