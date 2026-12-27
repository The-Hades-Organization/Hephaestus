//! Banco Postgres gerenciado: um papel e um banco por app, backups com retenção e restauração.
//!
//! - [`secret`], [`envfile`]: senha gerada e `DATABASE_URL` gravada no env do app.
//! - [`backups`], [`offsite`]: arquivos de dump, retenção e cópia para fora da VPS.
//! - [`runner`]: execução de comandos externos sem shell.
//! - Este módulo: configuração, o acesso administrativo ([`PgAdmin`]) e a sonda de saúde.

pub mod backups;
pub mod envfile;
pub mod offsite;
pub mod runner;
pub mod secret;
pub mod service;

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::app::AppName;
use crate::error::CoreError;
use hephaestus_api::tr;

use self::backups::RetentionPolicy;
use self::runner::{CommandRunner, CommandSpec, RunError};
use self::secret::{OsRandom, Password, scrub};

const HOURS_PER_DAY: u8 = 24;
const HEALTH_RETRY_INTERVAL: Duration = Duration::from_secs(1);
const HEALTH_CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
const ADMIN_DATABASE: &str = "postgres";
const PG_DUMP_COMPRESSION: &str = "6";

/// Configuração do Postgres gerenciado (seção `[postgres]` do daemon, já convertida).
#[derive(Debug, Clone)]
pub struct PostgresSettings {
    /// Papel administrativo com que o daemon entra (`peer` pelo socket local).
    pub admin_user: String,
    pub socket_dir: PathBuf,
    /// Pasta dos binários (`psql`, `pg_dump`, `pg_restore`); `None` usa o `PATH`.
    pub bin_dir: Option<PathBuf>,
    pub backup_dir: PathBuf,
    pub default_backup_hour_utc: u8,
    pub app_backup_hours: BTreeMap<String, u8>,
    pub retention: RetentionPolicy,
    pub offsite_command: Option<String>,
    pub offsite_timeout: Duration,
    pub command_timeout: Duration,
    /// Tentativas (de 1 s) da conferência de saúde depois de subir a app.
    pub health_attempts: u32,
}

impl PostgresSettings {
    pub fn validate(&self) -> Result<(), CoreError> {
        if self.admin_user.is_empty() || !self.admin_user.chars().all(is_identifier_char) {
            return Err(CoreError::Invalid(
                tr(
                    "invalid postgres.admin_user",
                    "postgres.admin_user inválido",
                )
                .into(),
            ));
        }
        if self.default_backup_hour_utc >= HOURS_PER_DAY {
            return Err(CoreError::Invalid(
                tr(
                    "postgres.default_backup_hour_utc must be between 0 and 23",
                    "postgres.default_backup_hour_utc deve estar entre 0 e 23",
                )
                .into(),
            ));
        }
        if let Some((app, _)) = self
            .app_backup_hours
            .iter()
            .find(|(_, hour)| **hour >= HOURS_PER_DAY)
        {
            return Err(CoreError::Invalid(tr!(
                "postgres.app_backup_hours: invalid hour for {app}",
                "postgres.app_backup_hours: hora inválida para {app}"
            )));
        }
        if self.retention.daily == 0 && self.retention.weekly == 0 {
            return Err(CoreError::Invalid(
                tr(
                    "postgres.retention must keep at least one backup",
                    "postgres.retention precisa guardar ao menos um backup",
                )
                .into(),
            ));
        }
        if self.health_attempts == 0 {
            return Err(CoreError::Invalid(
                tr(
                    "postgres.health_attempts must be greater than zero",
                    "postgres.health_attempts deve ser maior que zero",
                )
                .into(),
            ));
        }
        if let Some(template) = &self.offsite_command {
            offsite::OffsiteCommand::parse(template)?;
        }
        Ok(())
    }

    /// Hora (UTC) do backup agendado do app.
    pub fn hour_for(&self, app: &str) -> u8 {
        self.app_backup_hours
            .get(app)
            .copied()
            .unwrap_or(self.default_backup_hour_utc)
    }

    fn binary(&self, name: &str) -> String {
        match &self.bin_dir {
            Some(dir) => dir.join(name).to_string_lossy().into_owned(),
            None => name.to_string(),
        }
    }
}

fn is_identifier_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Papel e banco de um app (mesmo nome): `app_<nome com - trocado por _>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbIdent {
    name: String,
}

impl DbIdent {
    pub fn for_app(app: &AppName) -> Self {
        Self {
            name: format!("app_{}", app.as_str().replace('-', "_")),
        }
    }

    pub fn role(&self) -> &str {
        &self.name
    }

    pub fn database(&self) -> &str {
        &self.name
    }

    /// Papel temporário da restauração. O prefixo não colide: todo papel de app começa por `app_`.
    pub fn restore_role(&self) -> String {
        format!("restore_{}", self.name)
    }
}

/// O que existe hoje no servidor para o app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DbStatus {
    pub role_exists: bool,
    /// `None` quando o banco não existe.
    pub size_bytes: Option<u64>,
}

impl DbStatus {
    pub fn database_exists(&self) -> bool {
        self.size_bytes.is_some()
    }
}

/// Operações administrativas no servidor. Atrás de um trait para os testes usarem um falso.
pub trait PgAdmin: Send + Sync {
    fn status(&self, ident: &DbIdent) -> Result<DbStatus, CoreError>;
    /// Cria o papel (ou troca a senha), cria o banco se faltar e fecha o acesso de `PUBLIC`.
    fn provision(
        &self,
        ident: &DbIdent,
        status: &DbStatus,
        password: &Password,
    ) -> Result<(), CoreError>;
    fn dump(&self, ident: &DbIdent, dest: &Path) -> Result<(), CoreError>;
    fn restore(&self, ident: &DbIdent, src: &Path) -> Result<(), CoreError>;
    /// O banco de hoje pode ser restaurado depois? Chamado antes de parar o app: se não pode, nem o
    /// dump de segurança voltaria. Implementação padrão (dublês de teste): sim.
    fn check_restorable(&self, _ident: &DbIdent) -> Result<(), CoreError> {
        Ok(())
    }
    /// Encerra as conexões e remove o banco e o papel. Idempotente: o que já não existe passa.
    fn drop_database(&self, ident: &DbIdent) -> Result<(), CoreError>;
}

/// [`PgAdmin`] sobre `psql`, `pg_dump` e `pg_restore`. A senha só viaja pela entrada padrão.
pub struct CliPgAdmin {
    settings: PostgresSettings,
    runner: Arc<dyn CommandRunner>,
}

impl CliPgAdmin {
    pub fn new(settings: PostgresSettings, runner: Arc<dyn CommandRunner>) -> Self {
        Self { settings, runner }
    }

    fn connection_args(&self, database: &str) -> Vec<String> {
        self.connection_args_as(&self.settings.admin_user, database)
    }

    fn connection_args_as(&self, user: &str, database: &str) -> Vec<String> {
        vec![
            "-h".into(),
            self.settings.socket_dir.to_string_lossy().into_owned(),
            "-U".into(),
            user.into(),
            "-d".into(),
            database.into(),
        ]
    }

    fn psql(&self, sql: String, password: Option<&Password>) -> Result<String, CoreError> {
        self.psql_as(self.connection_args(ADMIN_DATABASE), None, sql, password)
    }

    /// `login` é a senha da conexão; `hide`, a que aparece no SQL e não pode sair na mensagem.
    fn psql_as(
        &self,
        connection: Vec<String>,
        login: Option<&Arc<Password>>,
        sql: String,
        hide: Option<&Password>,
    ) -> Result<String, CoreError> {
        let mut args: Vec<String> = ["-X", "-q", "-t", "-A", "-v", "ON_ERROR_STOP=1"]
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        args.extend(connection);
        let spec = CommandSpec {
            program: self.settings.binary("psql"),
            args,
            stdin: Some(sql),
            pg_password: login.map(Arc::clone),
            timeout: self.settings.command_timeout,
        };
        self.exec(&spec, hide, "psql")
    }

    fn exec(
        &self,
        spec: &CommandSpec,
        password: Option<&Password>,
        what: &str,
    ) -> Result<String, CoreError> {
        match self.runner.run(spec) {
            Ok(output) if output.success => Ok(output.stdout),
            Ok(output) => {
                let stderr = match password {
                    Some(p) => scrub(&output.stderr, p),
                    None => output.stderr,
                };
                Err(CoreError::Internal(tr!(
                    "{what} failed (code {:?}): {}",
                    "{what} falhou (código {:?}): {}",
                    output.code,
                    stderr.trim()
                )))
            }
            Err(RunError::TimedOut) => Err(CoreError::Internal(tr!(
                "{what} ran out of time",
                "{what} passou do tempo"
            ))),
            Err(RunError::Spawn(detail)) => Err(CoreError::Internal(tr!(
                "{what} did not start: {detail}",
                "{what} não iniciou: {detail}"
            ))),
        }
    }
}

/// Literal SQL entre aspas simples.
fn sql_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// Identificador SQL entre aspas duplas.
fn sql_ident(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

impl PgAdmin for CliPgAdmin {
    fn status(&self, ident: &DbIdent) -> Result<DbStatus, CoreError> {
        let sql = format!(
            "SELECT (SELECT count(*) FROM pg_roles WHERE rolname = {role}), \
             (SELECT pg_database_size(datname) FROM pg_database WHERE datname = {db});\n",
            role = sql_literal(ident.role()),
            db = sql_literal(ident.database()),
        );
        let out = self.psql(sql, None)?;
        let line = out.lines().next().unwrap_or_default();
        let (role, size) = line.split_once('|').unwrap_or((line, ""));
        Ok(DbStatus {
            role_exists: role.trim() != "0" && !role.trim().is_empty(),
            size_bytes: size.trim().parse().ok(),
        })
    }

    fn provision(
        &self,
        ident: &DbIdent,
        status: &DbStatus,
        password: &Password,
    ) -> Result<(), CoreError> {
        let role = sql_ident(ident.role());
        let db = sql_ident(ident.database());
        let verb = if status.role_exists {
            "ALTER"
        } else {
            "CREATE"
        };
        let mut sql = format!(
            "{verb} ROLE {role} LOGIN PASSWORD {};\n",
            sql_literal(password.expose())
        );
        if !status.database_exists() {
            sql.push_str(&format!("CREATE DATABASE {db} OWNER {role};\n"));
        }
        sql.push_str(&format!("REVOKE ALL ON DATABASE {db} FROM PUBLIC;\n"));
        self.psql(sql, Some(password)).map(|_| ())
    }

    fn dump(&self, ident: &DbIdent, dest: &Path) -> Result<(), CoreError> {
        let mut args = vec![
            "-Fc".to_string(),
            "-Z".into(),
            PG_DUMP_COMPRESSION.into(),
            "-f".into(),
            dest.to_string_lossy().into_owned(),
        ];
        args.extend(self.connection_args(ident.database()));
        let spec = CommandSpec {
            program: self.settings.binary("pg_dump"),
            args,
            stdin: None,
            pg_password: None,
            timeout: self.settings.command_timeout,
        };
        self.exec(&spec, None, "pg_dump").map(|_| ())
    }

    fn drop_database(&self, ident: &DbIdent) -> Result<(), CoreError> {
        let sql = format!(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity \
             WHERE datname = {literal} AND pid <> pg_backend_pid();\n\
             DROP DATABASE IF EXISTS {db};\n\
             DROP ROLE IF EXISTS {temp};\n\
             DROP ROLE IF EXISTS {role};\n",
            temp = sql_ident(&ident.restore_role()),
            literal = sql_literal(ident.database()),
            db = sql_ident(ident.database()),
            role = sql_ident(ident.role()),
        );
        self.psql(sql, None).map(|_| ())
    }

    /// O dump vem do banco da app, então roda código dela: uma função num `CHECK` executa durante a
    /// cópia e pode desfazer o `SET ROLE` do `--role`. Por isso a conexão é de um papel temporário
    /// sem privilégio próprio, só membro do papel da app, e não do superusuário.
    fn restore(&self, ident: &DbIdent, src: &Path) -> Result<(), CoreError> {
        self.as_restore_role(ident, |password| {
            self.restore_as_member(ident, src, password)
        })
    }

    fn check_restorable(&self, ident: &DbIdent) -> Result<(), CoreError> {
        let chained = self.as_restore_role(ident, |password| {
            self.psql_as(
                self.connection_args_as(&ident.restore_role(), ident.database()),
                Some(password),
                CHAINED_GRANTS_SQL.to_string(),
                Some(password),
            )
        })?;
        if chained.trim() == "0" {
            return Ok(());
        }
        Err(CoreError::Conflict(
            tr(
                "the database has permissions granted by a role that does not own the object, \
             and the restore cannot recreate them; see docs/postgres.md",
                "o banco tem permissões concedidas por um papel que não é o dono do objeto, e a \
             restauração não consegue recriá-las; veja docs/postgres.md",
            )
            .to_string(),
        ))
    }
}

/// Permissões dadas por quem não é dono do objeto (`WITH GRANT OPTION`). O `pg_restore` as recria
/// com `SET SESSION AUTHORIZATION`, que só um superusuário executa.
const CHAINED_GRANTS_SQL: &str = "\
SELECT count(*) FROM (\
SELECT relowner, relacl FROM pg_catalog.pg_class \
UNION ALL SELECT nspowner, nspacl FROM pg_catalog.pg_namespace \
UNION ALL SELECT proowner, proacl FROM pg_catalog.pg_proc \
UNION ALL SELECT typowner, typacl FROM pg_catalog.pg_type \
UNION ALL SELECT lomowner, lomacl FROM pg_catalog.pg_largeobject_metadata \
UNION ALL SELECT c.relowner, a.attacl FROM pg_catalog.pg_attribute a \
JOIN pg_catalog.pg_class c ON c.oid = a.attrelid\
) x(owner, acl), LATERAL pg_catalog.aclexplode(x.acl) g WHERE g.grantor <> x.owner;\n";

impl CliPgAdmin {
    /// Roda `work` com o papel temporário aberto e o desfaz no fim, com ou sem erro.
    fn as_restore_role<T>(
        &self,
        ident: &DbIdent,
        work: impl FnOnce(&Arc<Password>) -> Result<T, CoreError>,
    ) -> Result<T, CoreError> {
        let password = Arc::new(Password::generate(&OsRandom)?);
        self.open_restore_role(ident, &password)?;
        let result = work(&password);
        self.close_restore_role(ident, &password);
        result
    }

    /// Código do dump pode ter mudado a senha, as configurações e os objetos do papel, e ele pode
    /// ter sobrado de uma restauração interrompida: tudo volta ao começo aqui.
    fn open_restore_role(&self, ident: &DbIdent, password: &Password) -> Result<(), CoreError> {
        let sql = format!(
            "DO $do$ BEGIN IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = {literal}) \
             THEN CREATE ROLE {temp}; END IF; END $do$;\n\
             ALTER ROLE {temp} RESET ALL;\n\
             ALTER ROLE {temp} IN DATABASE {db} RESET ALL;\n\
             ALTER ROLE {temp} NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS \
             LOGIN PASSWORD {password};\n\
             GRANT {role} TO {temp};\n",
            literal = sql_literal(&ident.restore_role()),
            temp = sql_ident(&ident.restore_role()),
            db = sql_ident(ident.database()),
            role = sql_ident(ident.role()),
            password = sql_literal(password.expose()),
        );
        self.psql(sql, Some(password)).map(|_| ())
    }

    fn restore_as_member(
        &self,
        ident: &DbIdent,
        src: &Path,
        password: &Arc<Password>,
    ) -> Result<(), CoreError> {
        let mut args: Vec<String> = [
            "--clean",
            "--if-exists",
            "--exit-on-error",
            "--single-transaction",
            "--no-owner",
            "--no-password",
            "--role",
        ]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
        args.push(ident.role().into());
        args.extend(self.connection_args_as(&ident.restore_role(), ident.database()));
        args.push(src.to_string_lossy().into_owned());
        let spec = CommandSpec {
            program: self.settings.binary("pg_restore"),
            args,
            stdin: None,
            pg_password: Some(Arc::clone(password)),
            timeout: self.settings.command_timeout,
        };
        self.exec(&spec, Some(password), "pg_restore").map(|_| ())
    }

    /// Passa ao app o que o papel tiver criado, tranca o papel e o apaga. Se algo falhar, ele fica
    /// sem login; a próxima restauração o reaproveita, e remover o banco o apaga.
    fn close_restore_role(&self, ident: &DbIdent, password: &Arc<Password>) {
        let temp = sql_ident(&ident.restore_role());
        let warn = |result: Result<(), CoreError>| {
            if let Err(error) = result {
                tracing::warn!(%error, "could not undo the temporary role of the restore");
            }
        };
        warn(self.open_restore_role(ident, password));
        // No banco do app, então com o papel temporário, nunca com o superusuário.
        let hand_over = format!(
            "REASSIGN OWNED BY {temp} TO {role};\nDROP OWNED BY {temp};\n",
            role = sql_ident(ident.role()),
        );
        let connection = self.connection_args_as(&ident.restore_role(), ident.database());
        warn(
            self.psql_as(connection, Some(password), hand_over, Some(password))
                .map(|_| ()),
        );
        for sql in [
            format!("ALTER ROLE {temp} NOLOGIN PASSWORD NULL;\n"),
            format!("DROP ROLE {temp};\n"),
        ] {
            warn(self.psql(sql, None).map(|_| ()));
        }
    }
}

/// Confere se a app voltou a aceitar conexões depois de subir.
pub trait HealthProbe: Send + Sync {
    fn wait_healthy(&self, port: u16, attempts: u32) -> bool;
}

/// Sonda TCP em `127.0.0.1:<porta>`, uma tentativa por segundo.
pub struct TcpHealth;

impl HealthProbe for TcpHealth {
    fn wait_healthy(&self, port: u16, attempts: u32) -> bool {
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        for attempt in 0..attempts {
            if TcpStream::connect_timeout(&addr, HEALTH_CONNECT_TIMEOUT).is_ok() {
                return true;
            }
            if attempt + 1 < attempts {
                std::thread::sleep(HEALTH_RETRY_INTERVAL);
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> PostgresSettings {
        PostgresSettings {
            admin_user: "hephaestus".into(),
            socket_dir: "/var/run/postgresql".into(),
            bin_dir: None,
            backup_dir: "/var/lib/hephaestus/backups".into(),
            default_backup_hour_utc: 3,
            app_backup_hours: BTreeMap::from([("loja".to_string(), 5)]),
            retention: RetentionPolicy::default(),
            offsite_command: None,
            offsite_timeout: Duration::from_secs(60),
            command_timeout: Duration::from_secs(60),
            health_attempts: 10,
        }
    }

    #[test]
    fn hour_for_prefers_the_app_override() {
        let s = settings();
        assert_eq!(s.hour_for("loja"), 5);
        assert_eq!(s.hour_for("outra"), 3);
    }

    #[test]
    fn validate_rejects_bad_values() {
        assert!(settings().validate().is_ok());
        let mut s = settings();
        s.default_backup_hour_utc = 24;
        assert!(s.validate().is_err());
        let mut s = settings();
        s.app_backup_hours.insert("x".into(), 30);
        assert!(s.validate().is_err());
        let mut s = settings();
        s.admin_user = "a b".into();
        assert!(s.validate().is_err());
        let mut s = settings();
        s.health_attempts = 0;
        assert!(s.validate().is_err());
        let mut s = settings();
        s.retention = RetentionPolicy {
            daily: 0,
            weekly: 0,
        };
        assert!(s.validate().is_err());
    }

    #[test]
    fn ident_maps_dashes_to_underscores() {
        let app = AppName::parse("minha-loja").expect("nome válido");
        let ident = DbIdent::for_app(&app);
        assert_eq!(ident.role(), "app_minha_loja");
        assert_eq!(ident.database(), "app_minha_loja");
    }

    #[test]
    fn sql_quoting_escapes_quotes() {
        assert_eq!(sql_literal("a'b"), "'a''b'");
        assert_eq!(sql_ident("a\"b"), "\"a\"\"b\"");
    }

    #[derive(Default)]
    struct Recorder {
        specs: std::sync::Mutex<Vec<CommandSpec>>,
        fail: Option<&'static str>,
    }

    impl CommandRunner for Recorder {
        fn run(&self, spec: &CommandSpec) -> Result<runner::CommandOutput, RunError> {
            self.specs.lock().unwrap().push(spec.clone());
            let secret = spec.pg_password.as_ref().map(|p| p.expose().to_string());
            Ok(runner::CommandOutput {
                success: self.fail != Some(spec.program.as_str()),
                code: Some(1),
                stdout: String::new(),
                stderr: secret.unwrap_or_default(),
            })
        }
    }

    fn restore_with(fail: Option<&'static str>) -> (Result<(), CoreError>, Vec<CommandSpec>) {
        let recorder = Arc::new(Recorder {
            fail,
            ..Recorder::default()
        });
        let admin = CliPgAdmin::new(settings(), recorder.clone());
        let ident = DbIdent::for_app(&AppName::parse("minha-loja").unwrap());
        let result = admin.restore(&ident, Path::new("/b/x.dump"));
        let specs = recorder.specs.lock().unwrap().clone();
        (result, specs)
    }

    #[test]
    fn restore_connects_as_a_temporary_member_and_never_as_the_superuser() {
        let (result, specs) = restore_with(None);
        result.unwrap();
        let restore = specs.iter().find(|s| s.program == "pg_restore").unwrap();
        let after = |flag: &str| {
            let at = restore.args.iter().position(|a| a == flag).unwrap();
            restore.args[at + 1].as_str()
        };
        assert_eq!(after("-U"), "restore_app_minha_loja");
        assert_eq!(after("--role"), "app_minha_loja");
        let password = restore.pg_password.as_ref().unwrap().expose();
        assert!(
            specs
                .iter()
                .all(|s| s.args.iter().all(|a| !a.contains(password)))
        );
        let last = specs.last().unwrap().stdin.as_deref().unwrap();
        assert_eq!(last, "DROP ROLE \"restore_app_minha_loja\";\n");
    }

    #[test]
    fn a_failed_restore_still_locks_the_temporary_role_and_hides_its_password() {
        let (result, specs) = restore_with(Some("pg_restore"));
        let error = result.unwrap_err().to_string();
        let restore = specs.iter().find(|s| s.program == "pg_restore").unwrap();
        assert!(!error.contains(restore.pg_password.as_ref().unwrap().expose()));
        assert!(specs.iter().any(|s| {
            s.stdin
                .as_deref()
                .is_some_and(|sql| sql.contains("NOLOGIN PASSWORD NULL"))
        }));
    }
}
