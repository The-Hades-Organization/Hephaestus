//! Métricas históricas por app: amostras brutas de um minuto em SQLite, retenção de 7 dias e a
//! montagem da série (baldes) que a API devolve.
//!
//! A CPU não é gravada como porcentagem: o contador acumulado da cgroup é gravado como veio e a
//! porcentagem sai da diferença entre amostras vizinhas, na leitura. Assim uma pausa do daemon ou
//! um reinício do contador viram um buraco (`None`), nunca um pico inventado.

mod series;

use hephaestus_api::tr;
use hephaestus_api::{HealthResult, MetricsRange, MetricsSeries};
use rusqlite::params;

use crate::app::AppName;
use crate::error::CoreError;
use crate::store::Db;

pub use series::{
    SUMMARY_STEP_SECS, build_series, build_series_with_step, cpu_percent_between, step_secs,
};

/// Intervalo entre amostras do daemon.
pub const SAMPLE_INTERVAL_SECS: u64 = 60;
/// Quanto tempo uma amostra fica no banco.
pub const RETENTION_SECS: u64 = 7 * 24 * 3_600;

/// Uma leitura de um app num instante.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sample {
    pub at_ms: i64,
    /// Tempo de CPU acumulado da cgroup, em microssegundos.
    pub cpu_usage_usec: Option<u64>,
    pub memory_bytes: Option<u64>,
    pub health: HealthResult,
}

pub(crate) const fn health_str(health: HealthResult) -> &'static str {
    match health {
        HealthResult::Healthy => "healthy",
        HealthResult::Unhealthy => "unhealthy",
        HealthResult::NotRunning => "not_running",
        // `HealthResult` é `non_exhaustive`: variante futura sem texto aqui é bug de quem a criou.
        _ => "unhealthy",
    }
}

fn health_parse(text: &str) -> Result<HealthResult, CoreError> {
    match text {
        "healthy" => Ok(HealthResult::Healthy),
        "unhealthy" => Ok(HealthResult::Unhealthy),
        "not_running" => Ok(HealthResult::NotRunning),
        other => Err(CoreError::Internal(tr!(
            "invalid health in the database: {other}",
            "health inválido no banco: {other}"
        ))),
    }
}

fn to_i64(value: u64) -> Result<i64, CoreError> {
    i64::try_from(value).map_err(|_| {
        CoreError::Internal(
            tr(
                "metric value out of range",
                "valor de métrica fora da faixa",
            )
            .into(),
        )
    })
}

impl Db {
    pub fn insert_sample(&self, app: &AppName, sample: &Sample) -> Result<(), CoreError> {
        let cpu = sample.cpu_usage_usec.map(to_i64).transpose()?;
        let memory = sample.memory_bytes.map(to_i64).transpose()?;
        self.with(|conn| {
            conn.execute(
                "INSERT OR REPLACE INTO metric_samples \
                 (app, at_ms, cpu_usage_usec, memory_bytes, health) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    app.as_str(),
                    sample.at_ms,
                    cpu,
                    memory,
                    health_str(sample.health)
                ],
            )?;
            Ok(())
        })
    }

    /// Amostras com `at_ms >= since_ms`, da mais antiga para a mais nova.
    pub fn samples_since(&self, app: &AppName, since_ms: i64) -> Result<Vec<Sample>, CoreError> {
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT at_ms, cpu_usage_usec, memory_bytes, health FROM metric_samples \
                 WHERE app = ?1 AND at_ms >= ?2 ORDER BY at_ms",
            )?;
            let rows = statement
                .query_map(params![app.as_str(), since_ms], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, Option<i64>>(1)?,
                        row.get::<_, Option<i64>>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            rows.into_iter()
                .map(|(at_ms, cpu, memory, health)| {
                    Ok(Sample {
                        at_ms,
                        cpu_usage_usec: cpu.and_then(|v| u64::try_from(v).ok()),
                        memory_bytes: memory.and_then(|v| u64::try_from(v).ok()),
                        health: health_parse(&health)?,
                    })
                })
                .collect()
        })
    }

    /// Apaga amostras mais velhas que a retenção. Devolve quantas.
    pub fn prune_samples(&self, now_ms: i64) -> Result<usize, CoreError> {
        let limit = i64::try_from(RETENTION_SECS * 1_000).map_err(|_| {
            CoreError::Internal(tr("retention out of range", "retenção fora da faixa").into())
        })?;
        self.with(|conn| {
            Ok(conn.execute(
                "DELETE FROM metric_samples WHERE at_ms < ?1",
                params![now_ms.saturating_sub(limit)],
            )?)
        })
    }
}

/// Série de um app na janela pedida, já em baldes.
pub fn series_for(
    db: &Db,
    app: &AppName,
    range: MetricsRange,
    now_ms: i64,
) -> Result<MetricsSeries, CoreError> {
    let window_ms = i64::try_from(range.duration_secs() * 1_000).map_err(|_| {
        CoreError::Internal(tr("window out of range", "janela fora da faixa").into())
    })?;
    // Uma amostra a mais antes da janela, para a CPU do primeiro ponto ter com o que comparar.
    let lead_ms = i64::try_from(SAMPLE_INTERVAL_SECS * 2_000).map_err(|_| {
        CoreError::Internal(tr("interval out of range", "intervalo fora da faixa").into())
    })?;
    let since = now_ms.saturating_sub(window_ms).saturating_sub(lead_ms);
    let samples = db.samples_since(app, since)?;
    Ok(build_series(app.as_str(), range, now_ms, &samples))
}

/// Série de 24 h em 30 pontos de um app, para o resumo da frota.
pub fn summary_for(db: &Db, app: &AppName, now_ms: i64) -> Result<MetricsSeries, CoreError> {
    let range = MetricsRange::Day;
    let window_ms = i64::try_from(range.duration_secs() * 1_000).map_err(|_| {
        CoreError::Internal(tr("window out of range", "janela fora da faixa").into())
    })?;
    let lead_ms = i64::try_from(SAMPLE_INTERVAL_SECS * 2_000).map_err(|_| {
        CoreError::Internal(tr("interval out of range", "intervalo fora da faixa").into())
    })?;
    let samples = db.samples_since(
        app,
        now_ms.saturating_sub(window_ms).saturating_sub(lead_ms),
    )?;
    Ok(build_series_with_step(
        app.as_str(),
        range,
        SUMMARY_STEP_SECS,
        now_ms,
        &samples,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::memory_db;
    use crate::{app::AppName, store};

    fn insert_app(db: &Db, name: &str) -> AppName {
        let app = AppName::parse(name).unwrap();
        db.with(|conn| {
            conn.execute(
                "INSERT INTO apps (name, port, linux_user, memory_max_mb, cpu_quota_percent, \
                 desired_state, created_at_ms) VALUES (?1, 8080, 'hph-x', 64, 50, 'running', 0)",
                params![name],
            )?;
            Ok(())
        })
        .unwrap();
        app
    }

    fn sample(at_ms: i64) -> Sample {
        Sample {
            at_ms,
            cpu_usage_usec: Some(1),
            memory_bytes: Some(2),
            health: HealthResult::Healthy,
        }
    }

    #[test]
    fn samples_round_trip_in_time_order() {
        let db = memory_db();
        let app = insert_app(&db, "api");
        db.insert_sample(&app, &sample(2_000)).unwrap();
        db.insert_sample(&app, &sample(1_000)).unwrap();
        let read = db.samples_since(&app, 0).unwrap();
        assert_eq!(
            read.iter().map(|s| s.at_ms).collect::<Vec<_>>(),
            [1_000, 2_000]
        );
        assert_eq!(read[0], sample(1_000));
    }

    #[test]
    fn summary_has_about_thirty_points_for_a_day() {
        let db = memory_db();
        let app = insert_app(&db, "api");
        let now = 100 * 86_400_000_i64;
        for minute in 0..(24 * 60) {
            db.insert_sample(&app, &sample(now - minute * 60_000))
                .unwrap();
        }
        let series = summary_for(&db, &app, now).unwrap();
        assert_eq!(series.step_secs, SUMMARY_STEP_SECS);
        assert!(
            (29..=31).contains(&series.points.len()),
            "{}",
            series.points.len()
        );
    }

    #[test]
    fn prune_drops_only_samples_past_retention() {
        let db = memory_db();
        let app = insert_app(&db, "api");
        let now = 10 * i64::try_from(RETENTION_SECS).unwrap() * 1_000;
        let edge = now - i64::try_from(RETENTION_SECS).unwrap() * 1_000;
        db.insert_sample(&app, &sample(edge - 1)).unwrap();
        db.insert_sample(&app, &sample(edge)).unwrap();
        assert_eq!(db.prune_samples(now).unwrap(), 1);
        assert_eq!(db.samples_since(&app, 0).unwrap().len(), 1);
    }

    #[test]
    fn deleting_the_app_removes_its_samples() {
        let db = memory_db();
        let app = insert_app(&db, "api");
        db.insert_sample(&app, &sample(1)).unwrap();
        db.delete_app(&app).unwrap();
        assert!(db.samples_since(&app, 0).unwrap().is_empty());
    }

    #[test]
    fn migration_is_registered_with_a_way_back() {
        let migration = store::MIGRATIONS
            .iter()
            .find(|m| m.name == "metricas")
            .unwrap();
        assert!(migration.down.contains("loses"));
    }
}
