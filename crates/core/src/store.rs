//! State in SQLite (WAL mode) with versioned migrations embedded in the binary.
//!
//! Instants are `INTEGER` in UTC milliseconds (`iso_utc` formats them for the edge). Every query
//! uses parameters. `Db` serializes access with a mutex: whoever calls Strig's `Auditor` never
//! holds that lock, because the audit sink uses the same `Db`.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use hephaestus_api::DeployStrategy;
use hephaestus_api::tr;
use rusqlite::{Connection, OptionalExtension, params};

use crate::Clock;
use crate::app::{
    App, AppName, Domain, Limits, LinuxUser, NewApp, Release, Slot, desired_parse, desired_str,
};
use crate::app::{Arch, DesiredState, Sha256Hex, Version};
use crate::error::CoreError;
use crate::headers::{MAX_HEADERS_PER_APP, ResponseHeader};

const BUSY_TIMEOUT: Duration = Duration::from_millis(5000);

/// rusqlite 0.41 does not bind `usize` to a column: the instance index becomes an `i64` or the
/// operation fails.
pub(crate) fn instance_column(index: usize) -> Result<i64, CoreError> {
    i64::try_from(index).map_err(|_| {
        CoreError::Invalid(
            tr(
                "instance index out of range",
                "índice de instância fora do limite",
            )
            .into(),
        )
    })
}

/// A migration. `down` is the text on how to go back and whether data is lost: an applied migration is
/// never edited and the previous code keeps running on the new schema (only add now, remove later).
pub struct Migration {
    pub version: i64,
    pub name: &'static str,
    pub up: &'static str,
    pub down: &'static str,
}

pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "apps_e_releases",
        up: "
            CREATE TABLE apps (
                name TEXT PRIMARY KEY,
                port INTEGER NOT NULL UNIQUE CHECK (port BETWEEN 1024 AND 65535),
                linux_user TEXT NOT NULL,
                memory_max_mb INTEGER NOT NULL CHECK (memory_max_mb BETWEEN 16 AND 4096),
                cpu_quota_percent INTEGER NOT NULL CHECK (cpu_quota_percent BETWEEN 5 AND 400),
                domain TEXT UNIQUE,
                desired_state TEXT NOT NULL CHECK (desired_state IN ('running', 'stopped')),
                created_at_ms INTEGER NOT NULL
            ) STRICT;
            CREATE TABLE releases (
                app TEXT NOT NULL REFERENCES apps(name) ON DELETE CASCADE,
                version TEXT NOT NULL,
                sha256 TEXT NOT NULL CHECK (length(sha256) = 64),
                arch TEXT NOT NULL CHECK (arch IN ('x86_64', 'aarch64')),
                created_at_ms INTEGER NOT NULL,
                PRIMARY KEY (app, version)
            ) STRICT;
        ",
        down: "DROP TABLE releases; DROP TABLE apps; loses every registered app and release.",
    },
    Migration {
        version: 2,
        name: "audit_log_append_only",
        up: "
            CREATE TABLE audit_log (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                at_ms INTEGER NOT NULL,
                hash TEXT NOT NULL UNIQUE,
                record TEXT NOT NULL
            ) STRICT;
            CREATE TRIGGER audit_log_no_update BEFORE UPDATE ON audit_log
            BEGIN SELECT RAISE(ABORT, 'audit_log é append-only'); END;
            CREATE TRIGGER audit_log_no_delete BEFORE DELETE ON audit_log
            BEGIN SELECT RAISE(ABORT, 'audit_log é append-only'); END;
        ",
        down: "DROP TABLE audit_log (the triggers go with it); loses the whole audit trail.",
    },
    Migration {
        version: 3,
        name: "grants_e_papeis",
        up: "
            CREATE TABLE grants (
                id TEXT PRIMARY KEY,
                grant_json TEXT NOT NULL,
                created_at_ms INTEGER NOT NULL
            ) STRICT;
            CREATE TABLE role_assignments (
                subject TEXT NOT NULL,
                role TEXT NOT NULL,
                PRIMARY KEY (subject, role)
            ) STRICT;
            CREATE TABLE meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            ) STRICT;
        ",
        down: "DROP TABLE meta; DROP TABLE role_assignments; DROP TABLE grants; loses every \
         permission and role assignment (the bootstrap recreates the initial ones).",
    },
    Migration {
        version: 4,
        name: "metricas",
        up: "
            CREATE TABLE metric_samples (
                app TEXT NOT NULL REFERENCES apps(name) ON DELETE CASCADE,
                at_ms INTEGER NOT NULL,
                cpu_usage_usec INTEGER,
                memory_bytes INTEGER,
                health TEXT NOT NULL CHECK (health IN ('healthy', 'unhealthy', 'not_running')),
                PRIMARY KEY (app, at_ms)
            ) STRICT, WITHOUT ROWID;
            CREATE INDEX metric_samples_by_time ON metric_samples (at_ms);
        ",
        down: "DROP TABLE metric_samples; loses the metrics history (the samples start again).",
    },
    Migration {
        version: 5,
        name: "aliases_de_dominio",
        up: "
            CREATE TABLE app_aliases (
                domain TEXT PRIMARY KEY,
                app TEXT NOT NULL REFERENCES apps(name) ON DELETE CASCADE,
                created_at_ms INTEGER NOT NULL
            ) STRICT;
            CREATE INDEX app_aliases_by_app ON app_aliases (app);
            CREATE TRIGGER app_aliases_not_a_primary BEFORE INSERT ON app_aliases
            WHEN EXISTS (SELECT 1 FROM apps WHERE domain = NEW.domain)
            BEGIN SELECT RAISE(ABORT, 'domínio já é o principal de um app'); END;
        ",
        down: "DROP TABLE app_aliases (the trigger goes with it); loses the domain aliases, \
         and the previous code only routes the primary domain.",
    },
    Migration {
        version: 6,
        name: "workdir_data",
        up: "ALTER TABLE apps ADD COLUMN workdir_data INTEGER NOT NULL DEFAULT 0 \
             CHECK (workdir_data IN (0, 1));",
        down: "ALTER TABLE apps DROP COLUMN workdir_data; the app runs in current/ again \
               (loses only the choice; data/ on the disk stays).",
    },
    Migration {
        version: 7,
        name: "disponibilidade",
        up: "
            CREATE TABLE health_state (
                app TEXT PRIMARY KEY REFERENCES apps(name) ON DELETE CASCADE,
                state TEXT NOT NULL CHECK (state IN ('healthy', 'unhealthy', 'stopped', 'unknown')),
                since_ms INTEGER NOT NULL,
                last_check_ms INTEGER NOT NULL,
                probe TEXT NOT NULL CHECK (probe IN ('http', 'tcp', 'unit')),
                latency_ms INTEGER,
                http_status INTEGER,
                detail TEXT,
                consecutive_failures INTEGER NOT NULL CHECK (consecutive_failures >= 0)
            ) STRICT;
            CREATE TABLE health_checks (
                app TEXT NOT NULL REFERENCES apps(name) ON DELETE CASCADE,
                at_ms INTEGER NOT NULL,
                result TEXT NOT NULL CHECK (result IN ('ok', 'failed', 'stopped')),
                probe TEXT NOT NULL CHECK (probe IN ('http', 'tcp', 'unit')),
                latency_ms INTEGER,
                http_status INTEGER,
                detail TEXT,
                PRIMARY KEY (app, at_ms)
            ) STRICT, WITHOUT ROWID;
            CREATE INDEX health_checks_by_time ON health_checks (at_ms);
            CREATE TABLE health_hourly (
                app TEXT NOT NULL REFERENCES apps(name) ON DELETE CASCADE,
                hour_ms INTEGER NOT NULL,
                checks INTEGER NOT NULL,
                ok_checks INTEGER NOT NULL,
                latency_sum_ms INTEGER NOT NULL,
                latency_samples INTEGER NOT NULL,
                latency_max_ms INTEGER NOT NULL,
                PRIMARY KEY (app, hour_ms)
            ) STRICT, WITHOUT ROWID;
            CREATE INDEX health_hourly_by_time ON health_hourly (hour_ms);
            CREATE TABLE health_transitions (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                app TEXT NOT NULL REFERENCES apps(name) ON DELETE CASCADE,
                at_ms INTEGER NOT NULL,
                from_state TEXT,
                to_state TEXT NOT NULL CHECK (to_state IN ('healthy', 'unhealthy', 'stopped')),
                detail TEXT
            ) STRICT;
            CREATE INDEX health_transitions_by_app ON health_transitions (app, at_ms);
            CREATE INDEX health_transitions_by_time ON health_transitions (at_ms);
        ",
        down: "DROP TABLE of health_transitions, health_hourly, health_checks and \
         health_state; loses the availability history and the incidents (the monitor \
         starts again from zero).",
    },
    Migration {
        version: 8,
        name: "amostras_do_daemon",
        up: "
            CREATE TABLE daemon_samples (
                at_ms INTEGER PRIMARY KEY,
                rss_bytes INTEGER,
                cpu_usage_usec INTEGER,
                threads INTEGER,
                open_fds INTEGER,
                db_bytes INTEGER,
                audit_entries INTEGER,
                cgroup_memory_bytes INTEGER,
                cgroup_peak_bytes INTEGER,
                cgroup_swap_bytes INTEGER,
                memory_limit_bytes INTEGER
            ) STRICT;
        ",
        down: "DROP TABLE daemon_samples; loses the daemon's usage history (the sampler starts \
         again from zero).",
    },
    Migration {
        version: 9,
        name: "linha_do_tempo_de_eventos",
        up: "
            CREATE TABLE app_events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                app TEXT NOT NULL REFERENCES apps(name) ON DELETE CASCADE,
                kind TEXT NOT NULL CHECK (length(kind) > 0),
                at_ms INTEGER NOT NULL,
                actor TEXT,
                detail TEXT,
                audit_id INTEGER,
                release TEXT,
                dedup TEXT NOT NULL,
                UNIQUE (app, kind, dedup)
            ) STRICT;
            CREATE INDEX app_events_by_app ON app_events (app, at_ms);
            CREATE INDEX app_events_by_time ON app_events (at_ms);
            CREATE TABLE event_cursors (
                app TEXT PRIMARY KEY REFERENCES apps(name) ON DELETE CASCADE,
                observed TEXT,
                restarts INTEGER,
                oom_kills INTEGER
            ) STRICT;
        ",
        down: "DROP TABLE of event_cursors and app_events; loses the event timeline (the \
         sampler records only what happens from then on).",
    },
    Migration {
        version: 10,
        name: "entregas_de_webhook",
        up: "
            CREATE TABLE webhook_deliveries (
                delivery TEXT PRIMARY KEY CHECK (length(delivery) BETWEEN 1 AND 64),
                app TEXT NOT NULL,
                received_at_ms INTEGER NOT NULL,
                state TEXT NOT NULL CHECK (state IN ('running', 'done', 'failed'))
            ) STRICT;
            CREATE INDEX webhook_deliveries_by_time ON webhook_deliveries (received_at_ms);
        ",
        down: "DROP TABLE webhook_deliveries; loses the deduplication of deliveries already \
         seen (an old redelivery would trigger the deploy again).",
    },
    Migration {
        version: 11,
        name: "historico_de_env",
        up: "
            CREATE TABLE env_versions (
                app TEXT NOT NULL REFERENCES apps(name) ON DELETE CASCADE,
                version INTEGER NOT NULL CHECK (version >= 1),
                at_ms INTEGER NOT NULL,
                actor TEXT NOT NULL,
                interface TEXT NOT NULL,
                origin TEXT NOT NULL,
                restored_from INTEGER,
                added TEXT NOT NULL,
                removed TEXT NOT NULL,
                changed TEXT NOT NULL,
                fingerprints TEXT NOT NULL,
                nonce BLOB NOT NULL CHECK (length(nonce) = 24),
                sealed BLOB NOT NULL,
                PRIMARY KEY (app, version)
            ) STRICT, WITHOUT ROWID;
        ",
        down: "DROP TABLE env_versions; loses the history of env versions (the `env` file of \
         each app, which is the value in use, does not change; the next startup creates \
         a new baseline version).",
    },
    Migration {
        version: 12,
        name: "instancias_por_app",
        up: "
            CREATE TABLE app_instances (
                app TEXT NOT NULL REFERENCES apps(name) ON DELETE CASCADE,
                idx INTEGER NOT NULL CHECK (idx >= 1),
                port INTEGER NOT NULL UNIQUE CHECK (port BETWEEN 1024 AND 65535),
                PRIMARY KEY (app, idx)
            ) STRICT, WITHOUT ROWID;
        ",
        down: "DROP TABLE app_instances; the app goes back to instance 0 only (the port in \
         `apps.port`); the other instances, if running, are left without a record and \
         must be stopped by hand (`systemctl stop 'hephaestus-<app>@*'`).",
    },
    Migration {
        version: 13,
        name: "cursor_de_evento_por_instancia",
        up: "
            CREATE TABLE event_cursors_by_instance (
                app TEXT NOT NULL REFERENCES apps(name) ON DELETE CASCADE,
                idx INTEGER NOT NULL DEFAULT 0 CHECK (idx >= 0),
                observed TEXT,
                restarts INTEGER,
                oom_kills INTEGER,
                PRIMARY KEY (app, idx)
            ) STRICT, WITHOUT ROWID;
            INSERT INTO event_cursors_by_instance (app, idx, observed, restarts, oom_kills)
                SELECT app, 0, observed, restarts, oom_kills FROM event_cursors;
            DROP TABLE event_cursors;
        ",
        down: "Recreates event_cursors with instance 0 only and drops the cursors of the \
         others; the sampler rebuilds the baseline on the next round, without losing \
         events already written.",
    },
    Migration {
        version: 14,
        name: "cabecalhos_de_resposta",
        up: "
            CREATE TABLE domain_headers (
                app TEXT NOT NULL REFERENCES apps(name) ON DELETE CASCADE,
                host TEXT NOT NULL,
                name TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 64),
                value TEXT CHECK (value IS NULL OR length(value) BETWEEN 1 AND 1024),
                created_at_ms INTEGER NOT NULL,
                PRIMARY KEY (app, host, name)
            ) STRICT, WITHOUT ROWID;
        ",
        down: "DROP TABLE domain_headers; loses the response headers per domain (the Caddy \
         route has only the reverse_proxy the next time it is rebuilt).",
    },
    Migration {
        version: 15,
        name: "estrategia_de_deploy",
        up: "
            CREATE TABLE app_deploy_options (
                app TEXT PRIMARY KEY REFERENCES apps(name) ON DELETE CASCADE,
                strategy TEXT NOT NULL CHECK (strategy IN ('blue_green', 'restart'))
            ) STRICT, WITHOUT ROWID;
        ",
        down: "DROP TABLE app_deploy_options; loses the deploy strategy chosen per app (each \
         app goes back to the configuration or the default: blue/green with \
         `health_url`, otherwise restart).",
    },
    Migration {
        version: 16,
        name: "slots_de_deploy",
        up: "
            CREATE TABLE app_slots (
                app TEXT PRIMARY KEY REFERENCES apps(name) ON DELETE CASCADE,
                active TEXT NOT NULL CHECK (active IN ('a', 'b')),
                standby_port INTEGER NOT NULL UNIQUE
            ) STRICT, WITHOUT ROWID;
        ",
        down: "DROP TABLE app_slots; loses the active slot and the port of the stopped slot. \
         Before going back, leave the app in slot a (`apps.port` is the port of the \
         active slot) or restart the original unit.",
    },
    Migration {
        version: 17,
        name: "opcoes_de_deploy_por_app",
        up: "
            CREATE TABLE app_deploy_overrides (
                app TEXT PRIMARY KEY REFERENCES apps(name) ON DELETE CASCADE,
                health_url TEXT CHECK (health_url IS NULL OR length(health_url) BETWEEN 1 AND 512),
                drain_secs INTEGER CHECK (drain_secs IS NULL OR drain_secs BETWEEN 0 AND 300),
                github_repo TEXT,
                github_asset_pattern TEXT,
                github_checksums_name TEXT,
                CHECK ((github_repo IS NULL) = (github_asset_pattern IS NULL))
            ) STRICT, WITHOUT ROWID;
        ",
        down: "DROP TABLE app_deploy_overrides; loses the health_url, the drain_secs and the \
         GitHub source set through the API (each app goes back to `[deploy.apps.<app>]` \
         in the daemon's file).",
    },
    Migration {
        version: 18,
        name: "role_names_in_english",
        up: "
            UPDATE OR REPLACE role_assignments SET role = 'operator' WHERE role = 'operador';
            UPDATE OR REPLACE role_assignments SET role = 'reader' WHERE role = 'leitor';
            UPDATE grants SET grant_json = json_set(grant_json, '$.subject.id', 'operator')
                WHERE json_extract(grant_json, '$.subject.kind') = 'role'
                  AND json_extract(grant_json, '$.subject.id') = 'operador';
            UPDATE grants SET grant_json = json_set(grant_json, '$.subject.id', 'reader')
                WHERE json_extract(grant_json, '$.subject.kind') = 'role'
                  AND json_extract(grant_json, '$.subject.id') = 'leitor';
            UPDATE OR IGNORE grants SET id = 'seed-operator-' || substr(id, 15)
                WHERE id GLOB 'seed-operador-*';
            UPDATE OR IGNORE grants SET id = 'seed-reader-' || substr(id, 13)
                WHERE id GLOB 'seed-leitor-*';
            UPDATE grants SET grant_json = json_set(grant_json, '$.id', id)
                WHERE json_extract(grant_json, '$.id') <> id;
        ",
        down: "The same updates the other way round: 'operator' to 'operador' and 'reader' to 'leitor', in \
               role_assignments, in the subject of the grants and in the ids that start with 'seed-'.",
    },
];

/// Single connection, shared between threads.
#[derive(Clone)]
pub struct Db(Arc<Mutex<Connection>>);

impl Db {
    /// Opens (or creates) the file, turns on WAL and foreign keys and applies the pending migrations.
    pub fn open(path: &Path, clock: &Clock) -> Result<Self, CoreError> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        Self::prepare(conn, clock)
    }

    pub fn open_in_memory(clock: &Clock) -> Result<Self, CoreError> {
        Self::prepare(Connection::open_in_memory()?, clock)
    }

    fn prepare(mut conn: Connection, clock: &Clock) -> Result<Self, CoreError> {
        conn.busy_timeout(BUSY_TIMEOUT)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        migrate(&mut conn, clock)?;
        Ok(Self(Arc::new(Mutex::new(conn))))
    }

    /// Runs `f` with the connection. Keep it short: no network, no calls to `Auditor`.
    pub fn with<R>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<R, CoreError>,
    ) -> Result<R, CoreError> {
        let mut guard = self.lock();
        f(&mut guard)
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn insert_app(
        &self,
        app: &NewApp,
        desired: DesiredState,
        created_at_ms: i64,
    ) -> Result<(), CoreError> {
        self.with(|conn| {
            conn.execute(
                "INSERT INTO apps (name, port, linux_user, memory_max_mb, cpu_quota_percent, domain, \
                 desired_state, created_at_ms, workdir_data) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    app.name.as_str(),
                    app.port,
                    app.linux_user.as_str(),
                    app.limits.memory_max_mb,
                    app.limits.cpu_quota_percent,
                    app.domain.as_ref().map(Domain::as_str),
                    desired_str(desired),
                    created_at_ms,
                    app.workdir_data,
                ],
            )?;
            Ok(())
        })
    }

    /// Undoes a registration whose installation failed.
    pub fn delete_app(&self, name: &AppName) -> Result<(), CoreError> {
        self.with(|conn| {
            conn.execute("DELETE FROM apps WHERE name = ?1", params![name.as_str()])?;
            Ok(())
        })
    }

    pub fn get_app(&self, name: &AppName) -> Result<Option<App>, CoreError> {
        self.with(|conn| {
            let row = conn
                .query_row(
                    &format!("{APP_SELECT} WHERE name = ?1"),
                    params![name.as_str()],
                    read_app,
                )
                .optional()?;
            row.map(|row| {
                let aliases = aliases_of(conn, name.as_str())?;
                let extra = extra_ports_of(conn, name.as_str())?;
                let slot = slot_of(conn, name.as_str())?;
                App::try_from_row(row, aliases, extra, slot)
            })
            .transpose()
        })
    }

    pub fn list_apps(&self) -> Result<Vec<App>, CoreError> {
        self.with(|conn| {
            let mut statement = conn.prepare(&format!("{APP_SELECT} ORDER BY name"))?;
            let rows = statement
                .query_map([], read_app)?
                .collect::<Result<Vec<_>, _>>()?;
            rows.into_iter()
                .map(|row| {
                    let aliases = aliases_of(conn, &row.name)?;
                    let extra = extra_ports_of(conn, &row.name)?;
                    let slot = slot_of(conn, &row.name)?;
                    App::try_from_row(row, aliases, extra, slot)
                })
                .collect()
        })
    }

    /// Port of the stopped slot, if the app already had a deploy without downtime.
    pub fn standby_port(&self, app: &AppName) -> Result<Option<u16>, CoreError> {
        self.with(|conn| {
            Ok(conn
                .query_row(
                    "SELECT standby_port FROM app_slots WHERE app = ?1",
                    params![app.as_str()],
                    |row| row.get(0),
                )
                .optional()?)
        })
    }

    /// The ports of the app's two slots: the one it listens on and, once it had a deploy without downtime, the one of
    /// the stopped slot. A slot switch swaps the two in one transaction, so the set does not change with it.
    pub fn slot_ports(&self, app: &AppName) -> Result<Vec<u16>, CoreError> {
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT port FROM apps WHERE name = ?1 \
                 UNION ALL SELECT standby_port FROM app_slots WHERE app = ?1",
            )?;
            let rows = statement.query_map(params![app.as_str()], |row| row.get(0))?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    /// Stores the port of the stopped slot (the active slot is still `a`). Only takes effect once per app.
    pub fn reserve_standby_port(&self, app: &AppName, port: u16) -> Result<(), CoreError> {
        self.with(|conn| {
            conn.execute(
                "INSERT INTO app_slots (app, active, standby_port) VALUES (?1, 'a', ?2) \
                 ON CONFLICT(app) DO NOTHING",
                params![app.as_str(), port],
            )?;
            Ok(())
        })
    }

    /// Confirms the slot switch in a transaction: `apps.port` becomes that of the slot that came in
    /// and the slot that went out keeps the old port. Fails if there is no reserved port or if the
    /// active slot is not the expected one (another switch ran in between).
    pub fn swap_slot(&self, app: &AppName, from: Slot, to: Slot) -> Result<(), CoreError> {
        self.with(|conn| {
            let tx = conn.transaction()?;
            let (active, standby): (String, u16) = tx
                .query_row(
                    "SELECT active, standby_port FROM app_slots WHERE app = ?1",
                    params![app.as_str()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?
                .ok_or(CoreError::NotFound)?;
            if active != from.as_str() {
                return Err(CoreError::Conflict(
                    tr("the active slot changed", "o slot ativo mudou").to_string(),
                ));
            }
            let current: u16 = tx.query_row(
                "SELECT port FROM apps WHERE name = ?1",
                params![app.as_str()],
                |row| row.get(0),
            )?;
            // The UNIQUE of `standby_port` and the key of `apps.port` do not accept both ports at
            // the same time: free the stopped slot's before writing the active one's.
            tx.execute(
                "UPDATE app_slots SET standby_port = -1 WHERE app = ?1",
                params![app.as_str()],
            )?;
            tx.execute(
                "UPDATE apps SET port = ?2 WHERE name = ?1",
                params![app.as_str(), standby],
            )?;
            tx.execute(
                "UPDATE app_slots SET active = ?2, standby_port = ?3 WHERE app = ?1",
                params![app.as_str(), to.as_str(), current],
            )?;
            tx.commit()?;
            Ok(())
        })
    }

    /// Every registered port: that of instance 0 of each app and those of the other instances.
    pub fn used_ports(&self) -> Result<Vec<u16>, CoreError> {
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT port FROM apps UNION ALL SELECT port FROM app_instances \
                 UNION ALL SELECT standby_port FROM app_slots",
            )?;
            let rows = statement.query_map([], |row| row.get(0))?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    /// Replaces, in a transaction, the ports of the app's instances 1.. (the position in the list
    /// is the index minus one). `NotFound` if the app does not exist; a port already used by
    /// another is a conflict.
    pub fn replace_extra_ports(&self, name: &AppName, ports: &[u16]) -> Result<(), CoreError> {
        self.with(|conn| {
            let tx = conn.transaction()?;
            let exists: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM apps WHERE name = ?1)",
                params![name.as_str()],
                |row| row.get(0),
            )?;
            if !exists {
                return Err(CoreError::NotFound);
            }
            tx.execute(
                "DELETE FROM app_instances WHERE app = ?1",
                params![name.as_str()],
            )?;
            for (position, port) in ports.iter().enumerate() {
                let taken: bool = tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM apps WHERE port = ?1)",
                    params![port],
                    |row| row.get(0),
                )?;
                if taken {
                    return Err(CoreError::Conflict(
                        tr(
                            "port already used by another app",
                            "porta já usada por outro app",
                        )
                        .into(),
                    ));
                }
                tx.execute(
                    "INSERT INTO app_instances (app, idx, port) VALUES (?1, ?2, ?3)",
                    params![name.as_str(), instance_column(position + 1)?, port],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
    }

    /// Writes, in a transaction, the app's main domain and aliases (replaces the previous ones).
    /// `NotFound` if the app does not exist.
    pub fn replace_hosts(
        &self,
        name: &AppName,
        primary: Option<&Domain>,
        aliases: &[Domain],
        at_ms: i64,
    ) -> Result<(), CoreError> {
        self.with(|conn| {
            let tx = conn.transaction()?;
            tx.execute(
                "DELETE FROM app_aliases WHERE app = ?1",
                params![name.as_str()],
            )?;
            let changed = tx.execute(
                "UPDATE apps SET domain = ?2 WHERE name = ?1",
                params![name.as_str(), primary.map(Domain::as_str)],
            )?;
            if changed != 1 {
                return Err(CoreError::NotFound);
            }
            for alias in aliases {
                tx.execute(
                    "INSERT INTO app_aliases (domain, app, created_at_ms) VALUES (?1, ?2, ?3)",
                    params![alias.as_str(), name.as_str(), at_ms],
                )?;
            }
            // A header of a host that left the route does not survive: bringing the host back does
            // not revive it.
            tx.execute(
                "DELETE FROM domain_headers WHERE app = ?1 AND host NOT IN \
                 (SELECT domain FROM apps WHERE name = ?1 AND domain IS NOT NULL \
                  UNION SELECT domain FROM app_aliases WHERE app = ?1)",
                params![name.as_str()],
            )?;
            tx.commit()?;
            Ok(())
        })
    }

    /// Deploy strategy chosen for the app; `None` if nobody chose one.
    pub fn get_deploy_strategy(&self, app: &AppName) -> Result<Option<DeployStrategy>, CoreError> {
        let text: Option<String> = self.with(|conn| {
            Ok(conn
                .query_row(
                    "SELECT strategy FROM app_deploy_options WHERE app = ?1",
                    params![app.as_str()],
                    |row| row.get(0),
                )
                .optional()?)
        })?;
        text.map(|text| {
            DeployStrategy::parse(&text).ok_or_else(|| {
                CoreError::Internal(tr!(
                    "unknown deploy strategy in the database: {text}",
                    "estratégia de deploy desconhecida no banco: {text}"
                ))
            })
        })
        .transpose()
    }

    /// Writes the choice (`Some`) or goes back to the configuration and the default (`None`).
    pub fn set_deploy_strategy(
        &self,
        app: &AppName,
        strategy: Option<DeployStrategy>,
    ) -> Result<(), CoreError> {
        self.with(|conn| {
            let exists: bool = conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM apps WHERE name = ?1)",
                params![app.as_str()],
                |row| row.get(0),
            )?;
            if !exists {
                return Err(CoreError::NotFound);
            }
            match strategy {
                Some(strategy) => conn.execute(
                    "INSERT INTO app_deploy_options (app, strategy) VALUES (?1, ?2) \
                     ON CONFLICT (app) DO UPDATE SET strategy = excluded.strategy",
                    params![app.as_str(), strategy.as_str()],
                )?,
                None => conn.execute(
                    "DELETE FROM app_deploy_options WHERE app = ?1",
                    params![app.as_str()],
                )?,
            };
            Ok(())
        })
    }

    /// Response headers of the app, by host and name.
    pub fn list_headers(&self, app: &AppName) -> Result<Vec<ResponseHeader>, CoreError> {
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT host, name, value FROM domain_headers WHERE app = ?1 ORDER BY host, name",
            )?;
            let rows = statement
                .query_map(params![app.as_str()], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            rows.into_iter()
                .map(|(host, name, value)| {
                    Ok(ResponseHeader {
                        host: Domain::parse(&host).map_err(corrupt)?,
                        name,
                        value,
                    })
                })
                .collect()
        })
    }

    /// Sets (or replaces) a header; refuses to go over `MAX_HEADERS_PER_APP` rules.
    pub fn put_header(
        &self,
        app: &AppName,
        header: &ResponseHeader,
        at_ms: i64,
    ) -> Result<(), CoreError> {
        self.with(|conn| {
            let tx = conn.transaction()?;
            let known: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM domain_headers WHERE app = ?1 AND host = ?2 AND name = ?3)",
                params![app.as_str(), header.host.as_str(), header.name],
                |row| row.get(0),
            )?;
            let count: i64 = tx.query_row(
                "SELECT COUNT(*) FROM domain_headers WHERE app = ?1",
                params![app.as_str()],
                |row| row.get(0),
            )?;
            if !known && usize::try_from(count).unwrap_or(usize::MAX) >= MAX_HEADERS_PER_APP {
                return Err(CoreError::invalid(tr("too many headers for this app", "cabeçalhos demais para este app")));
            }
            tx.execute(
                "INSERT INTO domain_headers (app, host, name, value, created_at_ms) \
                 VALUES (?1, ?2, ?3, ?4, ?5) \
                 ON CONFLICT (app, host, name) DO UPDATE SET value = excluded.value",
                params![app.as_str(), header.host.as_str(), header.name, header.value, at_ms],
            )?;
            tx.commit()?;
            Ok(())
        })
    }

    /// `false` if the rule did not exist.
    pub fn delete_header(
        &self,
        app: &AppName,
        host: &Domain,
        name: &str,
    ) -> Result<bool, CoreError> {
        self.with(|conn| {
            let removed = conn.execute(
                "DELETE FROM domain_headers WHERE app = ?1 AND host = ?2 AND name = ?3",
                params![app.as_str(), host.as_str(), name],
            )?;
            Ok(removed > 0)
        })
    }

    /// Replaces all of the app's headers (used to undo).
    pub fn replace_headers(
        &self,
        app: &AppName,
        headers: &[ResponseHeader],
        at_ms: i64,
    ) -> Result<(), CoreError> {
        self.with(|conn| {
            let tx = conn.transaction()?;
            tx.execute(
                "DELETE FROM domain_headers WHERE app = ?1",
                params![app.as_str()],
            )?;
            for header in headers {
                tx.execute(
                    "INSERT INTO domain_headers (app, host, name, value, created_at_ms) \
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        app.as_str(),
                        header.host.as_str(),
                        header.name,
                        header.value,
                        at_ms
                    ],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
    }

    /// The host is the main domain or an alias of another app.
    pub fn host_taken_by_other(&self, name: &AppName, host: &Domain) -> Result<bool, CoreError> {
        self.with(|conn| {
            let taken: bool = conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM apps WHERE domain = ?1 AND name != ?2) \
                 OR EXISTS (SELECT 1 FROM app_aliases WHERE domain = ?1 AND app != ?2)",
                params![host.as_str(), name.as_str()],
                |row| row.get(0),
            )?;
            Ok(taken)
        })
    }

    /// `false` if the app does not exist.
    pub fn set_desired(&self, name: &AppName, desired: DesiredState) -> Result<bool, CoreError> {
        self.with(|conn| {
            let changed = conn.execute(
                "UPDATE apps SET desired_state = ?2 WHERE name = ?1",
                params![name.as_str(), desired_str(desired)],
            )?;
            Ok(changed == 1)
        })
    }

    /// Writes the unit's resource limits. `false` if the app does not exist.
    pub fn set_limits(&self, name: &AppName, limits: Limits) -> Result<bool, CoreError> {
        self.with(|conn| {
            let changed = conn.execute(
                "UPDATE apps SET memory_max_mb = ?2, cpu_quota_percent = ?3 WHERE name = ?1",
                params![
                    name.as_str(),
                    limits.memory_max_mb,
                    limits.cpu_quota_percent
                ],
            )?;
            Ok(changed == 1)
        })
    }

    pub fn insert_release(&self, app: &AppName, release: &Release) -> Result<(), CoreError> {
        self.with(|conn| {
            conn.execute(
                "INSERT INTO releases (app, version, sha256, arch, created_at_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    app.as_str(),
                    release.version.as_str(),
                    release.sha256.as_str(),
                    release.arch.as_str(),
                    release.created_at_ms,
                ],
            )?;
            Ok(())
        })
    }

    pub fn list_releases(&self, app: &AppName) -> Result<Vec<Release>, CoreError> {
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT version, sha256, arch, created_at_ms FROM releases WHERE app = ?1 \
                 ORDER BY created_at_ms DESC, version DESC",
            )?;
            let rows = statement
                .query_map(params![app.as_str()], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            rows.into_iter()
                .map(|(version, sha256, arch, created_at_ms)| {
                    Ok(Release {
                        version: Version::parse(&version).map_err(corrupt)?,
                        sha256: Sha256Hex::parse(&sha256).map_err(corrupt)?,
                        arch: Arch::parse(&arch).map_err(corrupt)?,
                        created_at_ms,
                    })
                })
                .collect()
        })
    }
}

const APP_SELECT: &str = "SELECT name, port, linux_user, memory_max_mb, cpu_quota_percent, domain, \
                          desired_state, created_at_ms, workdir_data FROM apps";

struct AppRow {
    name: String,
    port: u16,
    linux_user: String,
    memory_max_mb: u32,
    cpu_quota_percent: u32,
    domain: Option<String>,
    desired_state: String,
    created_at_ms: i64,
    workdir_data: bool,
}

fn read_app(row: &rusqlite::Row<'_>) -> rusqlite::Result<AppRow> {
    Ok(AppRow {
        name: row.get(0)?,
        port: row.get(1)?,
        linux_user: row.get(2)?,
        memory_max_mb: row.get(3)?,
        cpu_quota_percent: row.get(4)?,
        domain: row.get(5)?,
        desired_state: row.get(6)?,
        created_at_ms: row.get(7)?,
        workdir_data: row.get(8)?,
    })
}

fn aliases_of(conn: &rusqlite::Connection, app: &str) -> Result<Vec<String>, CoreError> {
    let mut statement = conn
        .prepare("SELECT domain FROM app_aliases WHERE app = ?1 ORDER BY created_at_ms, domain")?;
    let rows = statement.query_map(params![app], |row| row.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn slot_of(conn: &rusqlite::Connection, app: &str) -> Result<Slot, CoreError> {
    let text: Option<String> = conn
        .query_row(
            "SELECT active FROM app_slots WHERE app = ?1",
            params![app],
            |row| row.get(0),
        )
        .optional()?;
    text.map_or(Ok(Slot::A), |text| {
        Slot::parse(&text).ok_or_else(|| {
            CoreError::Internal(tr!(
                "unknown slot in the database: {text}",
                "slot desconhecido no banco: {text}"
            ))
        })
    })
}

fn extra_ports_of(conn: &rusqlite::Connection, app: &str) -> Result<Vec<u16>, CoreError> {
    let mut statement =
        conn.prepare("SELECT port FROM app_instances WHERE app = ?1 ORDER BY idx")?;
    let rows = statement.query_map(params![app], |row| row.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// A database row that no longer passes validation: corrupted data is an internal error, not a default.
fn corrupt(error: CoreError) -> CoreError {
    CoreError::Internal(tr!(
        "invalid data in the database: {error}",
        "dado inválido no banco: {error}"
    ))
}

impl App {
    fn try_from_row(
        row: AppRow,
        aliases: Vec<String>,
        extra_ports: Vec<u16>,
        active_slot: Slot,
    ) -> Result<Self, CoreError> {
        Ok(Self {
            name: AppName::parse(&row.name).map_err(corrupt)?,
            port: row.port,
            linux_user: LinuxUser::parse(&row.linux_user).map_err(corrupt)?,
            limits: Limits::new(row.memory_max_mb, row.cpu_quota_percent).map_err(corrupt)?,
            domain: row
                .domain
                .as_deref()
                .map(Domain::parse)
                .transpose()
                .map_err(corrupt)?,
            aliases: aliases
                .iter()
                .map(|alias| Domain::parse(alias).map_err(corrupt))
                .collect::<Result<_, _>>()?,
            workdir_data: row.workdir_data,
            extra_ports,
            active_slot,
            desired: desired_parse(&row.desired_state)?,
            created_at_ms: row.created_at_ms,
        })
    }
}

fn migrate(conn: &mut Connection, clock: &Clock) -> Result<(), CoreError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            applied_at_ms INTEGER NOT NULL
        ) STRICT;",
    )?;
    let applied: i64 = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
        [],
        |row| row.get(0),
    )?;
    let known = MIGRATIONS.last().map_or(0, |m| m.version);
    if applied > known {
        return Err(CoreError::Internal(tr!(
            "the database is at migration {applied}, newer than this binary ({known})",
            "o banco está na migração {applied}, mais nova que este binário ({known})"
        )));
    }
    let now = i64::try_from((clock)()).map_err(|_| {
        CoreError::Internal(tr("clock out of range", "relógio fora da faixa").to_string())
    })?;
    for migration in MIGRATIONS.iter().filter(|m| m.version > applied) {
        let tx = conn.transaction()?;
        tx.execute_batch(migration.up)?;
        tx.execute(
            "INSERT INTO schema_migrations (version, name, applied_at_ms) VALUES (?1, ?2, ?3)",
            params![migration.version, migration.name, now],
        )?;
        tx.commit()?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::Arc;

    pub(crate) fn fixed_clock() -> Clock {
        Arc::new(|| 1_700_000_000_000)
    }

    pub(crate) fn memory_db() -> Db {
        Db::open_in_memory(&fixed_clock()).unwrap()
    }

    fn new_app(name: &str, port: u16) -> NewApp {
        let name = AppName::parse(name).unwrap();
        NewApp {
            linux_user: LinuxUser::default_for(&name).unwrap(),
            name,
            port,
            limits: Limits::new(64, 50).unwrap(),
            domain: None,
            workdir_data: false,
        }
    }

    #[test]
    fn migrations_are_numbered_without_gaps() {
        for (index, migration) in MIGRATIONS.iter().enumerate() {
            assert_eq!(migration.version, i64::try_from(index + 1).unwrap());
            assert!(!migration.down.is_empty());
        }
    }

    #[test]
    fn reopening_applies_nothing_twice() {
        let dir = std::env::temp_dir().join(format!("hph-store-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.db");
        let clock = fixed_clock();
        Db::open(&path, &clock).unwrap();
        let db = Db::open(&path, &clock).unwrap();
        let count: i64 = db
            .with(|conn| {
                Ok(conn.query_row("SELECT COUNT(*) FROM schema_migrations", [], |r| r.get(0))?)
            })
            .unwrap();
        assert_eq!(count, i64::try_from(MIGRATIONS.len()).unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn roles_saved_by_an_older_version_get_the_current_names() {
        let mut conn = Connection::open_in_memory().unwrap();
        for migration in MIGRATIONS.iter().filter(|m| m.version < 18) {
            conn.execute_batch(migration.up).unwrap();
        }
        let grant = |id: &str, kind: &str, subject: &str| {
            format!(
                r#"INSERT INTO grants VALUES ('{id}', '{{"id":"{id}","subject":{{"kind":"{kind}","id":"{subject}"}}}}', 0);"#
            )
        };
        conn.execute_batch(&format!(
            "INSERT INTO role_assignments VALUES ('cli:ana', 'leitor'), ('cli:bia', 'operador'),
                 ('cli:root', 'admin');
             {}{}{}{}",
            grant("seed-leitor-app.read", "role", "leitor"),
            grant("seed-operador-app.manage", "role", "operador"),
            grant("mine", "role", "leitor"),
            grant("person", "user", "leitor"),
        ))
        .unwrap();
        conn.execute_batch(
            "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, name TEXT NOT NULL,
                 applied_at_ms INTEGER NOT NULL) STRICT;
             INSERT INTO schema_migrations VALUES (17, 'x', 0);",
        )
        .unwrap();
        migrate(&mut conn, &fixed_clock()).unwrap();

        let rows = |sql: &str| -> Vec<String> {
            let mut statement = conn.prepare(sql).unwrap();
            let rows = statement.query_map([], |row| row.get(0)).unwrap();
            rows.map(Result::unwrap).collect()
        };
        assert_eq!(
            rows("SELECT subject || ' ' || role FROM role_assignments ORDER BY subject"),
            ["cli:ana reader", "cli:bia operator", "cli:root admin"]
        );
        assert_eq!(
            rows(
                "SELECT id || ' ' || json_extract(grant_json, '$.id') || ' ' \
                 || json_extract(grant_json, '$.subject.id') FROM grants ORDER BY rowid"
            ),
            [
                "seed-reader-app.read seed-reader-app.read reader",
                "seed-operator-app.manage seed-operator-app.manage operator",
                "mine mine reader",
                "person person leitor",
            ]
        );
    }

    #[test]
    fn database_newer_than_binary_is_refused() {
        let db = memory_db();
        let newer = MIGRATIONS.len() as i64 + 1;
        let error = db
            .with(|conn| {
                conn.execute(
                    "INSERT INTO schema_migrations (version, name, applied_at_ms) VALUES (?1, 'x', 0)",
                    params![newer],
                )?;
                migrate(conn, &fixed_clock())
            })
            .unwrap_err();
        assert!(matches!(error, CoreError::Internal(_)));
    }

    #[test]
    fn app_round_trips_with_desired_state() {
        let db = memory_db();
        db.insert_app(&new_app("loja", 8080), DesiredState::Stopped, 5)
            .unwrap();
        let name = AppName::parse("loja").unwrap();
        let app = db.get_app(&name).unwrap().unwrap();
        assert_eq!(app.port, 8080);
        assert_eq!(app.desired, DesiredState::Stopped);
        assert_eq!(app.created_at_ms, 5);
        assert!(db.set_desired(&name, DesiredState::Running).unwrap());
        assert_eq!(
            db.get_app(&name).unwrap().unwrap().desired,
            DesiredState::Running
        );
    }

    fn host(text: &str) -> Domain {
        Domain::parse(text).unwrap()
    }

    #[test]
    fn deploy_strategy_is_stored_replaced_and_cleared() {
        let db = memory_db();
        db.insert_app(&new_app("loja", 8080), DesiredState::Stopped, 1)
            .unwrap();
        let name = AppName::parse("loja").unwrap();
        assert_eq!(db.get_deploy_strategy(&name).unwrap(), None);
        db.set_deploy_strategy(&name, Some(DeployStrategy::Restart))
            .unwrap();
        assert_eq!(
            db.get_deploy_strategy(&name).unwrap(),
            Some(DeployStrategy::Restart)
        );
        db.set_deploy_strategy(&name, Some(DeployStrategy::BlueGreen))
            .unwrap();
        assert_eq!(
            db.get_deploy_strategy(&name).unwrap(),
            Some(DeployStrategy::BlueGreen)
        );
        db.set_deploy_strategy(&name, None).unwrap();
        assert_eq!(db.get_deploy_strategy(&name).unwrap(), None);
    }

    #[test]
    fn deploy_strategy_of_a_missing_app_is_not_found() {
        let db = memory_db();
        let name = AppName::parse("fantasma").unwrap();
        assert!(matches!(
            db.set_deploy_strategy(&name, Some(DeployStrategy::Restart)),
            Err(CoreError::NotFound)
        ));
        assert!(matches!(
            db.set_deploy_strategy(&name, None),
            Err(CoreError::NotFound)
        ));
    }

    #[test]
    fn deleting_an_app_drops_its_deploy_strategy() {
        let db = memory_db();
        db.insert_app(&new_app("loja", 8080), DesiredState::Stopped, 1)
            .unwrap();
        let name = AppName::parse("loja").unwrap();
        db.set_deploy_strategy(&name, Some(DeployStrategy::Restart))
            .unwrap();
        db.delete_app(&name).unwrap();
        assert_eq!(db.get_deploy_strategy(&name).unwrap(), None);
    }

    #[test]
    fn workdir_data_is_stored_and_defaults_to_false() {
        let db = memory_db();
        let mut data_app = new_app("vps-a", 8081);
        data_app.workdir_data = true;
        db.insert_app(&data_app, DesiredState::Stopped, 1).unwrap();
        db.insert_app(&new_app("loja", 8080), DesiredState::Stopped, 1)
            .unwrap();
        let get = |n: &str| db.get_app(&AppName::parse(n).unwrap()).unwrap().unwrap();
        assert!(get("vps-a").workdir_data);
        assert!(!get("loja").workdir_data);
    }

    #[test]
    fn replace_hosts_stores_primary_and_aliases_and_replaces_them() {
        let db = memory_db();
        db.insert_app(&new_app("loja", 8080), DesiredState::Stopped, 5)
            .unwrap();
        let name = AppName::parse("loja").unwrap();
        db.replace_hosts(
            &name,
            Some(&host("a.exemplo.com")),
            &[host("b.exemplo.com")],
            9,
        )
        .unwrap();
        let app = db.get_app(&name).unwrap().unwrap();
        assert_eq!(app.domain, Some(host("a.exemplo.com")));
        assert_eq!(app.aliases, vec![host("b.exemplo.com")]);
        db.replace_hosts(&name, None, &[], 10).unwrap();
        let app = db.list_apps().unwrap().remove(0);
        assert_eq!((app.domain, app.aliases), (None, vec![]));
    }

    fn rule(host_name: &str, name: &str, value: Option<&str>) -> crate::headers::ResponseHeader {
        crate::headers::ResponseHeader::parse(host(host_name), name, value).unwrap()
    }

    #[test]
    fn put_header_replaces_the_value_of_the_same_host_and_name() {
        let db = memory_db();
        db.insert_app(&new_app("loja", 8080), DesiredState::Stopped, 5)
            .unwrap();
        let name = AppName::parse("loja").unwrap();
        let first = rule("a.exemplo.com", "Cache-Control", Some("no-store"));
        db.put_header(&name, &first, 6).unwrap();
        let second = rule("a.exemplo.com", "cache-control", Some("max-age=60"));
        db.put_header(&name, &second, 7).unwrap();
        assert_eq!(db.list_headers(&name).unwrap(), vec![second]);
    }

    #[test]
    fn put_header_refuses_a_new_rule_past_the_per_app_limit() {
        let db = memory_db();
        db.insert_app(&new_app("loja", 8080), DesiredState::Stopped, 5)
            .unwrap();
        let name = AppName::parse("loja").unwrap();
        for index in 0..crate::headers::MAX_HEADERS_PER_APP {
            let header = format!("Access-Control-Allow-X{index}");
            db.put_header(&name, &rule("a.exemplo.com", &header, Some("1")), 6)
                .unwrap();
        }
        let extra = rule("a.exemplo.com", "Cache-Control", Some("no-store"));
        assert!(db.put_header(&name, &extra, 7).is_err());
        let known = rule("a.exemplo.com", "Access-Control-Allow-X0", Some("2"));
        db.put_header(&name, &known, 8).unwrap();
    }

    #[test]
    fn replace_hosts_drops_the_rules_of_a_host_that_left() {
        let db = memory_db();
        db.insert_app(&new_app("loja", 8080), DesiredState::Stopped, 5)
            .unwrap();
        let name = AppName::parse("loja").unwrap();
        db.replace_hosts(
            &name,
            Some(&host("a.exemplo.com")),
            &[host("b.exemplo.com")],
            6,
        )
        .unwrap();
        let on_primary = rule("a.exemplo.com", "Cache-Control", Some("no-store"));
        let on_alias = rule("b.exemplo.com", "X-Frame-Options", Some("DENY"));
        db.put_header(&name, &on_primary, 7).unwrap();
        db.put_header(&name, &on_alias, 7).unwrap();
        db.replace_hosts(&name, Some(&host("a.exemplo.com")), &[], 8)
            .unwrap();
        assert_eq!(db.list_headers(&name).unwrap(), vec![on_primary]);
        db.replace_hosts(&name, None, &[], 9).unwrap();
        assert!(db.list_headers(&name).unwrap().is_empty());
    }

    #[test]
    fn an_alias_cannot_repeat_a_primary_or_another_alias() {
        let db = memory_db();
        db.insert_app(&new_app("loja", 8080), DesiredState::Stopped, 5)
            .unwrap();
        db.insert_app(&new_app("blog", 8081), DesiredState::Stopped, 5)
            .unwrap();
        let loja = AppName::parse("loja").unwrap();
        let blog = AppName::parse("blog").unwrap();
        db.replace_hosts(
            &loja,
            Some(&host("a.exemplo.com")),
            &[host("b.exemplo.com")],
            1,
        )
        .unwrap();
        assert!(
            db.host_taken_by_other(&blog, &host("a.exemplo.com"))
                .unwrap()
        );
        assert!(
            db.host_taken_by_other(&blog, &host("b.exemplo.com"))
                .unwrap()
        );
        assert!(
            !db.host_taken_by_other(&loja, &host("b.exemplo.com"))
                .unwrap()
        );
        assert!(
            db.replace_hosts(
                &blog,
                Some(&host("c.exemplo.com")),
                &[host("b.exemplo.com")],
                2
            )
            .is_err()
        );
        assert!(
            db.replace_hosts(&blog, None, &[host("a.exemplo.com")], 2)
                .is_err()
        );
    }

    #[test]
    fn missing_app_is_none_and_set_desired_reports_false() {
        let db = memory_db();
        let name = AppName::parse("nada").unwrap();
        assert!(db.get_app(&name).unwrap().is_none());
        assert!(!db.set_desired(&name, DesiredState::Running).unwrap());
    }

    #[test]
    fn duplicate_name_or_port_is_a_conflict() {
        let db = memory_db();
        db.insert_app(&new_app("loja", 8080), DesiredState::Stopped, 0)
            .unwrap();
        for dup in [new_app("loja", 8081), new_app("outra", 8080)] {
            let error = db.insert_app(&dup, DesiredState::Stopped, 0).unwrap_err();
            assert!(matches!(error, CoreError::Conflict(_)), "{error:?}");
        }
    }

    #[test]
    fn list_is_sorted_by_name() {
        let db = memory_db();
        db.insert_app(&new_app("zeta", 8082), DesiredState::Stopped, 0)
            .unwrap();
        db.insert_app(&new_app("alfa", 8081), DesiredState::Stopped, 0)
            .unwrap();
        let names: Vec<_> = db
            .list_apps()
            .unwrap()
            .iter()
            .map(|a| a.name.to_string())
            .collect();
        assert_eq!(names, ["alfa", "zeta"]);
    }

    #[test]
    fn deleting_an_app_removes_its_releases() {
        let db = memory_db();
        db.insert_app(&new_app("loja", 8080), DesiredState::Stopped, 0)
            .unwrap();
        let name = AppName::parse("loja").unwrap();
        let release = Release {
            version: Version::parse("1.0.0").unwrap(),
            sha256: Sha256Hex::parse(&"a".repeat(64)).unwrap(),
            arch: Arch::X86_64,
            created_at_ms: 1,
        };
        db.insert_release(&name, &release).unwrap();
        assert_eq!(db.list_releases(&name).unwrap(), vec![release]);
        db.delete_app(&name).unwrap();
        assert!(db.list_releases(&name).unwrap().is_empty());
    }

    #[test]
    fn audit_log_rejects_update_and_delete() {
        let db = memory_db();
        db.with(|conn| {
            conn.execute(
                "INSERT INTO audit_log (at_ms, hash, record) VALUES (1, 'h', '{}')",
                [],
            )?;
            Ok(())
        })
        .unwrap();
        for sql in ["UPDATE audit_log SET record = 'x'", "DELETE FROM audit_log"] {
            let result = db.with(|conn| Ok(conn.execute(sql, [])?));
            assert!(result.is_err(), "{sql} deveria falhar");
        }
    }

    fn app_with_standby(db: &Db) -> AppName {
        db.insert_app(&new_app("loja", 8080), DesiredState::Stopped, 1)
            .unwrap();
        let name = AppName::parse("loja").unwrap();
        db.reserve_standby_port(&name, 20001).unwrap();
        name
    }

    #[test]
    fn a_new_app_starts_on_slot_a_without_a_standby_port() {
        let db = memory_db();
        db.insert_app(&new_app("loja", 8080), DesiredState::Stopped, 1)
            .unwrap();
        let name = AppName::parse("loja").unwrap();
        assert_eq!(db.get_app(&name).unwrap().unwrap().active_slot, Slot::A);
        assert_eq!(db.standby_port(&name).unwrap(), None);
    }

    #[test]
    fn swapping_slots_exchanges_the_app_port_and_the_standby_port() {
        let db = memory_db();
        let name = app_with_standby(&db);
        db.swap_slot(&name, Slot::A, Slot::B).unwrap();
        let app = db.get_app(&name).unwrap().unwrap();
        assert_eq!((app.port, app.active_slot), (20001, Slot::B));
        assert_eq!(db.standby_port(&name).unwrap(), Some(8080));
        db.swap_slot(&name, Slot::B, Slot::A).unwrap();
        let app = db.get_app(&name).unwrap().unwrap();
        assert_eq!((app.port, app.active_slot), (8080, Slot::A));
        assert_eq!(db.standby_port(&name).unwrap(), Some(20001));
    }

    #[test]
    fn swapping_from_a_slot_that_is_not_active_is_a_conflict() {
        let db = memory_db();
        let name = app_with_standby(&db);
        let error = db.swap_slot(&name, Slot::B, Slot::A).unwrap_err();
        assert!(matches!(error, CoreError::Conflict(_)), "{error:?}");
        assert_eq!(db.get_app(&name).unwrap().unwrap().port, 8080);
    }

    #[test]
    fn swapping_without_a_reserved_standby_port_is_not_found() {
        let db = memory_db();
        db.insert_app(&new_app("loja", 8080), DesiredState::Stopped, 1)
            .unwrap();
        let name = AppName::parse("loja").unwrap();
        let error = db.swap_slot(&name, Slot::A, Slot::B).unwrap_err();
        assert!(matches!(error, CoreError::NotFound), "{error:?}");
    }

    #[test]
    fn the_slot_ports_are_the_same_before_and_after_a_switch() {
        let db = memory_db();
        let name = app_with_standby(&db);
        let sorted = || {
            let mut ports = db.slot_ports(&name).unwrap();
            ports.sort_unstable();
            ports
        };
        assert_eq!(sorted(), [8080, 20001]);
        db.swap_slot(&name, Slot::A, Slot::B).unwrap();
        assert_eq!(sorted(), [8080, 20001]);
    }

    #[test]
    fn the_standby_port_counts_as_used() {
        let db = memory_db();
        app_with_standby(&db);
        let used = db.used_ports().unwrap();
        assert!(used.contains(&20001) && used.contains(&8080), "{used:?}");
    }
}
