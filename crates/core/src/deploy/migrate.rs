//! Migration hook: a command declared in the app's config, run before `current` is switched. No shell (direct
//! argv), with a timeout and captured output with a size limit.

use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;

use crate::error::CoreError;
use hephaestus_api::tr;

/// Limit of what is kept from each stream and of the summary returned to whoever asked for the deploy.
const CAPTURE_CAP: usize = 16 * 1024;
const SUMMARY_CAP: usize = 1024;
/// SQL larger than this is not checked: the text and Eugene count against the daemon's `MemoryMax`.
const SQL_CAP: usize = 1024 * 1024;
/// Eugene needs no more than this to parse the SQL; the whole migration timeout still applies.
const LINT_TIMEOUT: Duration = Duration::from_secs(60);
/// Findings kept from one check; a migration with more than this is read in Eugene itself.
const MAX_FINDINGS: usize = 50;
/// Eugene's hint for a dangerous lock without a timeout. The daemon already sets the timeout.
const HINT_NO_LOCK_TIMEOUT: &str = "E9";
const POLL_INTERVAL: Duration = Duration::from_millis(25);
const POLL_INTERVAL_NS: i64 = 25_000_000;
/// How long to wait for the end of the output after the migration process has finished.
const DRAIN_GRACE: Duration = Duration::from_secs(1);
/// An `env` value shorter than this is not treated as a secret in the output.
const MIN_SECRET_LEN: usize = 6;
/// Lock timeout in milliseconds, for a migration whose driver ignores `PGOPTIONS`.
const ENV_LOCK_TIMEOUT: &str = "HEPHAESTUS_LOCK_TIMEOUT_MS";

pub struct MigrationRun {
    /// A relative `argv[0]` is resolved inside the release; an absolute one is used as it is.
    pub argv: Vec<String>,
    pub release_dir: PathBuf,
    pub env_file: PathBuf,
    pub port: u16,
    pub timeout: Duration,
    /// `(uid, gid)` of the app: the migration runs with the app's account, not the daemon's.
    pub run_as: Option<(u32, u32)>,
    /// How long a statement may wait for a lock before Postgres cancels it.
    pub lock_timeout: Option<Duration>,
}

/// The check that runs before the migration: `sql` prints the pending SQL and Eugene reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationCheck {
    /// Command that prints the pending SQL, resolved like the migration's `argv`.
    pub sql: Vec<String>,
    pub eugene: PathBuf,
    /// Eugene hint ids that do not count as findings.
    pub ignore: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckOutcome {
    /// Eugene read the SQL. An empty list means that it found nothing.
    Checked(Vec<String>),
    /// The SQL could not be checked, and why.
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationReport {
    pub success: bool,
    /// End of the output (stdout and stderr), at most ~1 KiB, without the values of the app's `env`.
    pub output: String,
    pub reason: Option<String>,
}

/// Behind a trait so that it can be tested without processes.
pub trait MigrationRunner: Send + Sync {
    fn run(&self, run: &MigrationRun) -> Result<MigrationReport, CoreError>;

    /// Checks the pending SQL without running the migration. `run` gives the context (release,
    /// account, `env`, timeout); its `argv` is not used.
    fn check(&self, run: &MigrationRun, check: &MigrationCheck) -> CheckOutcome;
}

pub struct CommandMigration;

impl MigrationRunner for CommandMigration {
    fn run(&self, run: &MigrationRun) -> Result<MigrationReport, CoreError> {
        let env = read_env_file(&run.env_file);
        let mut command = app_command(run, &run.argv, &env)?;
        let (status, streams) =
            execute(&mut command, None, run.timeout, CAPTURE_CAP).map_err(|error| match error {
                ExecError::Spawn(error) => CoreError::Conflict(tr!(
                    "could not start the migration: {error}",
                    "não consegui iniciar a migração: {error}"
                )),
                ExecError::Io(error) => error,
            })?;
        let output = captured_text(&streams, &env);
        let (success, reason) = match status {
            Some(status) if status.success() => (true, None),
            Some(status) => (
                false,
                Some(tr!(
                    "the migration ended with {status}",
                    "a migração saiu com {status}"
                )),
            ),
            None => (
                false,
                Some(tr!(
                    "the migration took more than {}s and was stopped",
                    "a migração passou de {}s e foi encerrada",
                    run.timeout.as_secs()
                )),
            ),
        };
        Ok(MigrationReport {
            success,
            output,
            reason,
        })
    }

    fn check(&self, run: &MigrationRun, check: &MigrationCheck) -> CheckOutcome {
        match pending_sql(run, check).and_then(|sql| lint(run, check, sql)) {
            Ok(findings) => CheckOutcome::Checked(findings),
            Err(reason) => CheckOutcome::Failed(reason),
        }
    }
}

/// Command of the release with the app's account and `env`, and nothing else from the daemon.
fn app_command(
    run: &MigrationRun,
    argv: &[String],
    env: &[(String, String)],
) -> Result<Command, CoreError> {
    let (program, args) = argv.split_first().ok_or_else(|| {
        CoreError::invalid(tr("empty migration command", "comando de migração vazio"))
    })?;
    let mut command = Command::new(resolve_program(&run.release_dir, program));
    command
        .args(args)
        .current_dir(&run.release_dir)
        .env_clear()
        .envs(env.iter().map(|(key, value)| (key, value)))
        .env("PORT", run.port.to_string());
    if let Some(limit) = run.lock_timeout {
        let ms = limit.as_millis();
        // libpq and most drivers read `PGOPTIONS`; the last `-c` of a setting is the one that counts.
        let own = env.iter().rev().find(|(key, _)| key == "PGOPTIONS");
        let own = own.map_or("", |(_, value)| value.as_str());
        let options = format!("{own} -c lock_timeout={ms}");
        command
            .env("PGOPTIONS", options.trim_start())
            .env(ENV_LOCK_TIMEOUT, ms.to_string());
    }
    drop_privileges(&mut command, run.run_as);
    Ok(command)
}

fn drop_privileges(command: &mut Command, run_as: Option<(u32, u32)>) {
    if let Some((uid, gid)) = run_as {
        // `gid` before `uid`: after dropping root the process could no longer change its group.
        command.gid(gid).uid(uid);
    }
}

enum ExecError {
    Spawn(std::io::Error),
    Io(CoreError),
}

/// Runs the command in its own process group and returns the status (`None` is a timeout) and
/// what came out of stdout and stderr, in this order.
fn execute(
    command: &mut Command,
    input: Option<Vec<u8>>,
    timeout: Duration,
    stdout_cap: usize,
) -> Result<(Option<ExitStatus>, Vec<Capture>), ExecError> {
    command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    let mut child = command.spawn().map_err(ExecError::Spawn)?;
    if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
        // In a thread, so that a child that writes before reading does not block the daemon. The
        // write ends with an error when the child exits, so the thread never outlives it.
        thread::spawn(move || {
            if let Err(error) = stdin.write_all(&input) {
                tracing::debug!(error = %error, "the child closed its input early");
            }
        });
    }
    let mut streams: Vec<Capture> = [
        child
            .stdout
            .take()
            .map(|s| Capture::new(s.into(), stdout_cap)),
        child
            .stderr
            .take()
            .map(|s| Capture::new(s.into(), CAPTURE_CAP)),
    ]
    .into_iter()
    .flatten()
    .collect();
    let outcome = supervise(&mut child, &mut streams, timeout);
    if outcome.is_err() {
        // Without this the migration would keep running with the app's lock already released.
        stop(&mut child);
    }
    let status = outcome.map_err(ExecError::Io)?;
    Ok((status, streams))
}

/// What the streams captured, without the values of the app's `env`, cut to the summary size.
fn captured_text(streams: &[Capture], env: &[(String, String)]) -> String {
    let texts: Vec<String> = streams
        .iter()
        .map(|s| redact(&String::from_utf8_lossy(&s.kept), env, s.truncated))
        .collect();
    summarize(&texts.concat())
}

fn pending_sql(run: &MigrationRun, check: &MigrationCheck) -> Result<Vec<u8>, String> {
    let env = read_env_file(&run.env_file);
    let mut command = app_command(run, &check.sql, &env).map_err(|error| error.to_string())?;
    let (status, streams) = execute(&mut command, None, run.timeout, SQL_CAP)
        .map_err(|error| exec_reason("migration_sql", &error))?;
    let mut streams = streams.into_iter();
    let sql = streams.next();
    let rest: Vec<Capture> = streams.collect();
    match status {
        Some(status) if status.success() => {}
        Some(status) => {
            // Its stderr stays in the daemon's log, like the output of a failed migration.
            tracing::warn!(output = %captured_text(&rest, &env), "migration_sql failed");
            return Err(tr!(
                "migration_sql ended with {status}",
                "migration_sql saiu com {status}"
            ));
        }
        None => return Err(timed_out("migration_sql", run.timeout)),
    }
    match sql {
        Some(sql) if sql.truncated => Err(tr!(
            "migration_sql printed more than {} MiB",
            "migration_sql imprimiu mais de {} MiB",
            SQL_CAP / 1024 / 1024
        )),
        Some(sql) => Ok(sql.kept),
        None => Ok(Vec::new()),
    }
}

/// Eugene gets the SQL on stdin, with an empty environment: it needs neither the `env` of the app
/// nor the database.
fn lint(run: &MigrationRun, check: &MigrationCheck, sql: Vec<u8>) -> Result<Vec<String>, String> {
    let timeout = LINT_TIMEOUT.min(run.timeout);
    let mut command = Command::new(&check.eugene);
    // With `--accept-failures` a failure status means that Eugene could not read the SQL.
    command.args(["lint", "--accept-failures", "--format", "plain"]);
    for id in &check.ignore {
        command.args(["--ignore", id]);
    }
    if run.lock_timeout.is_some() && !check.ignore.iter().any(|id| id == HINT_NO_LOCK_TIMEOUT) {
        command.args(["--ignore", HINT_NO_LOCK_TIMEOUT]);
    }
    command.arg("-").current_dir("/").env_clear();
    drop_privileges(&mut command, run.run_as);
    let (status, streams) = execute(&mut command, Some(sql), timeout, CAPTURE_CAP)
        .map_err(|error| exec_reason("eugene", &error))?;
    match status {
        Some(status) if status.success() => {}
        Some(status) => {
            // The message can quote the SQL, so it goes only to the log.
            let env = read_env_file(&run.env_file);
            tracing::warn!(output = %captured_text(&streams, &env), "eugene could not read the SQL");
            return Err(tr!(
                "eugene ended with {status}",
                "o eugene saiu com {status}"
            ));
        }
        None => return Err(timed_out("eugene", timeout)),
    }
    Ok(streams.first().map_or_else(Vec::new, |s| {
        findings(&String::from_utf8_lossy(&s.kept), s.truncated)
    }))
}

fn exec_reason(what: &str, error: &ExecError) -> String {
    match error {
        ExecError::Spawn(error) => tr!(
            "could not start {what}: {error}",
            "não consegui iniciar {what}: {error}"
        ),
        ExecError::Io(error) => tr!(
            "could not read {what}: {error}",
            "não consegui ler {what}: {error}"
        ),
    }
}

fn timed_out(what: &str, limit: Duration) -> String {
    tr!(
        "{what} took more than {}s and was stopped",
        "{what} passou de {}s e foi encerrado",
        limit.as_secs()
    )
}

/// One finding per line, `stdin:<line> <id> <text> <url>` in Eugene and `line <line>: ...` here.
/// `cut` says that the start of the output was lost, so its first line is only part of one.
fn findings(plain: &str, cut: bool) -> Vec<String> {
    let mut lines = plain
        .lines()
        .skip(usize::from(cut))
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| match line.strip_prefix("stdin:") {
            Some(rest) => match rest.split_once(' ') {
                Some((number, text)) => tr!("line {number}: {text}", "linha {number}: {text}"),
                None => rest.to_string(),
            },
            None => line.to_string(),
        });
    let mut found: Vec<String> = lines.by_ref().take(MAX_FINDINGS).collect();
    let more = lines.count();
    if more > 0 {
        found.push(tr!("and {more} more", "e mais {more}"));
    }
    if cut {
        found.insert(
            0,
            tr(
                "the first findings were too many to keep",
                "os primeiros achados não couberam",
            )
            .to_string(),
        );
    }
    found
}

/// Reads the output until the process finishes or the deadline passes; `None` means the deadline passed.
fn supervise(
    child: &mut Child,
    streams: &mut [Capture],
    timeout: Duration,
) -> Result<Option<ExitStatus>, CoreError> {
    let deadline = Instant::now() + timeout;
    let mut status = None;
    // A grandchild that left the group (`setsid`) can hold the pipe forever: after the process finishes,
    // reading has a short deadline, and closing the pipe releases the app's lock.
    let mut stop_reading_at: Option<Instant> = None;
    loop {
        pump(streams)?;
        let now = Instant::now();
        match stop_reading_at {
            Some(at) if now >= at || streams.iter().all(|s| !s.open) => break,
            Some(_) => {}
            None => {
                if let Some(exited) = child.try_wait()? {
                    status = Some(exited);
                    stop_reading_at = Some(now + DRAIN_GRACE);
                } else if now >= deadline {
                    stop(child);
                    stop_reading_at = Some(now + DRAIN_GRACE);
                }
            }
        }
    }
    Ok(status)
}

/// Kills the migration and its group and reaps the process.
fn stop(child: &mut Child) {
    kill_group(child.id());
    if let Err(error) = child.kill().and_then(|()| child.wait()) {
        tracing::warn!(error = %error, "could not stop the migration");
    }
}

/// Kills the migration's process group, so that grandchildren do not hold the pipes and block the read.
fn kill_group(pid: u32) {
    let target = format!("-{pid}");
    if let Err(error) = Command::new("kill").args(["-KILL", "--", &target]).status() {
        tracing::warn!(error = %error, "could not kill the migration's process group");
    }
}

fn resolve_program(release_dir: &Path, program: &str) -> PathBuf {
    let path = Path::new(program);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        release_dir.join(path)
    }
}

/// One stream of the migration and the end of what it has output so far.
struct Capture {
    stream: File,
    kept: Vec<u8>,
    open: bool,
    /// Has the start of the output already been discarded?
    truncated: bool,
    /// How many bytes to keep, from the end.
    cap: usize,
}

impl Capture {
    fn new(fd: OwnedFd, cap: usize) -> Self {
        Self {
            stream: File::from(fd),
            kept: Vec::new(),
            open: true,
            truncated: false,
            cap,
        }
    }

    /// One read; only called when the stream is ready, so it does not block.
    fn read_ready(&mut self) {
        let mut chunk = [0_u8; 8192];
        match self.stream.read(&mut chunk) {
            Ok(0) => self.open = false,
            Ok(n) => {
                self.kept.extend_from_slice(&chunk[..n]);
                // Keeps the end of the output: that is where the migration error usually appears.
                let excess = self.kept.len().saturating_sub(self.cap);
                self.truncated |= excess > 0;
                self.kept.drain(..excess);
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(_) => self.open = false,
        }
    }
}

/// Waits up to `POLL_INTERVAL` for output on the open streams and reads what arrived.
fn pump(streams: &mut [Capture]) -> Result<(), CoreError> {
    let mut open: Vec<&mut Capture> = streams.iter_mut().filter(|s| s.open).collect();
    if open.is_empty() {
        thread::sleep(POLL_INTERVAL);
        return Ok(());
    }
    let timeout = Timespec {
        tv_sec: 0,
        tv_nsec: POLL_INTERVAL_NS,
    };
    let ready: Vec<bool> = {
        let mut fds: Vec<PollFd<'_>> = open
            .iter()
            .map(|s| PollFd::new(&s.stream, PollFlags::IN))
            .collect();
        match poll(&mut fds, Some(&timeout)) {
            Ok(_) | Err(Errno::INTR) => {}
            Err(error) => return Err(std::io::Error::from(error).into()),
        }
        fds.iter().map(|fd| !fd.revents().is_empty()).collect()
    };
    for (stream, _) in open.iter_mut().zip(ready).filter(|(_, ready)| *ready) {
        stream.read_ready();
    }
    Ok(())
}

/// Last `SUMMARY_CAP` bytes, in valid UTF-8, without line breaks at the ends.
fn summarize(text: &str) -> String {
    let mut start = text.len().saturating_sub(SUMMARY_CAP);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].trim().to_string()
}

/// Replaces with `***` the values of the app's `env` file that the migration printed: the whole value, each
/// of its lines and the password of a connection URL, both as it is and decoded. Values that are too short
/// stay: they are options such as `1` or `on`, and replacing them would spoil the text.
///
/// With the start already discarded (`truncated`), the cut may have split a secret: what is left of it
/// matches nothing, so the first part, as long as the longest secret, is removed too.
fn redact(text: &str, env: &[(String, String)], truncated: bool) -> String {
    let mut secrets: Vec<String> = Vec::new();
    for (_, value) in env {
        secrets.push(value.clone());
        secrets.extend(value.lines().map(|line| line.trim().to_string()));
        for password in url_passwords(value) {
            secrets.push(percent_decode(password));
            secrets.push(password.to_string());
        }
    }
    secrets.retain(|secret| secret.len() >= MIN_SECRET_LEN);
    // Longest first: replacing a piece earlier would leave the rest of the value visible.
    secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
    let unsafe_head = match secrets.first() {
        Some(longest) if truncated => longest.len(),
        _ => 0,
    };
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        if let Some(secret) = secrets.iter().find(|s| text[at..].starts_with(s.as_str())) {
            out.push_str("***");
            at += secret.len();
            continue;
        }
        if at >= unsafe_head {
            out.push(c);
        }
        at += c.len_utf8();
    }
    out
}

/// The password of `scheme://user:password@server/...`, in both possible readings: an `@` can be in the
/// query, and a password written without encoding can have `/`, `?` or `#`.
fn url_passwords(value: &str) -> impl Iterator<Item = &str> {
    let rest = value.split_once("://").map_or("", |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    [authority, rest].into_iter().filter_map(|part| {
        let (userinfo, _) = part.rsplit_once('@')?;
        userinfo.split_once(':').map(|(_, password)| password)
    })
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = bytes
            .get(at + 1..at + 3)
            .filter(|_| bytes[at] == b'%')
            .and_then(|pair| std::str::from_utf8(pair).ok())
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        out.push(hex.unwrap_or(bytes[at]));
        at += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Reads `KEY=value` per line; skips empty lines and comments. The file is the daemon's own (0600).
fn read_env_file(path: &Path) -> Vec<(String, String)> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim().to_string(), unquote_env_value(value.trim())))
        .collect()
}

/// Same rule as systemd's `EnvironmentFile`: single quotes are literal; double quotes unescape `\\`, `\"`,
/// `\n`, `\t`, `\r`; without quotes the value is used as it is.
fn unquote_env_value(value: &str) -> String {
    if let Some(inner) = value
        .strip_prefix('\'')
        .and_then(|rest| rest.strip_suffix('\''))
    {
        return inner.to_string();
    }
    let Some(inner) = value
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    else {
        return value.to_string();
    };
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_with(argv: &[&str], timeout: Duration) -> MigrationReport {
        let dir = std::env::temp_dir();
        let run = MigrationRun {
            argv: argv.iter().map(ToString::to_string).collect(),
            release_dir: dir.clone(),
            env_file: dir.join("hph-migrate-inexistente.env"),
            port: 4100,
            timeout,
            run_as: None,
            lock_timeout: None,
        };
        CommandMigration.run(&run).unwrap()
    }

    #[test]
    fn a_successful_command_reports_its_output() {
        let report = run_with(&["/bin/sh", "-c", "echo ok $PORT"], Duration::from_secs(5));
        assert!(report.success);
        assert_eq!(report.output, "ok 4100");
    }

    #[test]
    fn a_failing_command_is_reported_with_its_stderr() {
        let report = run_with(
            &["/bin/sh", "-c", "echo falhou >&2; exit 3"],
            Duration::from_secs(5),
        );
        assert!(!report.success);
        assert!(report.output.contains("falhou"));
        assert!(report.reason.unwrap().contains("ended"));
    }

    #[test]
    fn a_command_over_the_timeout_is_killed() {
        let report = run_with(&["/bin/sh", "-c", "sleep 30"], Duration::from_millis(100));
        assert!(!report.success);
        assert!(report.reason.unwrap().contains("was stopped"));
    }

    #[test]
    fn a_detached_grandchild_holding_the_pipe_does_not_hold_the_deploy() {
        let started = Instant::now();
        let report = run_with(
            &["/bin/sh", "-c", "setsid sleep 8 & echo pronto"],
            Duration::from_secs(20),
        );
        assert!(report.success);
        assert_eq!(report.output, "pronto");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn output_never_carries_the_values_of_the_env_file() {
        let env_file = std::env::temp_dir().join(format!("hph-redact-{}", std::process::id()));
        std::fs::write(
            &env_file,
            "DATABASE_URL=postgres://app:s3nh4-longa@/app\nTOKEN=abcdef123456\nMODO=on\n",
        )
        .unwrap();
        let run = MigrationRun {
            argv: [
                "/bin/sh",
                "-c",
                "echo url=$DATABASE_URL t=$TOKEN so=s3nh4-longa modo=$MODO",
            ]
            .map(ToString::to_string)
            .to_vec(),
            release_dir: std::env::temp_dir(),
            env_file: env_file.clone(),
            port: 4100,
            timeout: Duration::from_secs(5),
            run_as: None,
            lock_timeout: None,
        };
        let report = CommandMigration.run(&run).unwrap();
        std::fs::remove_file(&env_file).ok();
        assert_eq!(report.output, "url=*** t=*** so=*** modo=on");
    }

    #[test]
    fn redaction_covers_decoded_passwords_and_an_at_sign_after_the_host() {
        let env = |value: &str| vec![("URL".to_string(), value.to_string())];
        let encoded = env("postgres://app:p%40ss-longa@db/app?email=a@b.com");
        assert_eq!(redact("x p@ss-longa y", &encoded, false), "x *** y");
        assert_eq!(redact("x p%40ss-longa y", &encoded, false), "x *** y");
        let raw = env("postgres://app:Ab#cd-longa9@db/app");
        assert_eq!(redact("x Ab#cd-longa9 y", &raw, false), "x *** y");
    }

    #[test]
    fn a_secret_cut_by_the_capture_limit_does_not_leak_its_tail() {
        let token: String = (0..240)
            .map(|n| char::from(b'a' + (n % 23) as u8))
            .collect();
        let env = [("TOKEN".to_string(), token.clone())];
        let cut = format!("{} {token} fim", &token[100..]);
        let out = redact(&cut, &env, true);
        assert!(out.ends_with("*** fim"), "{out}");
        assert!(!out.contains(&token[200..]), "{out}");
    }

    #[test]
    fn output_is_capped_to_the_summary_size() {
        let report = run_with(
            &["/bin/sh", "-c", "yes x | head -c 100000"],
            Duration::from_secs(5),
        );
        assert!(report.output.len() <= SUMMARY_CAP);
    }

    #[test]
    fn the_command_runs_with_the_given_uid_and_gid() {
        use std::os::unix::fs::MetadataExt;
        let own = std::fs::metadata("/proc/self").unwrap();
        let run = MigrationRun {
            argv: ["/bin/sh", "-c", "echo $(id -u):$(id -g)"]
                .map(ToString::to_string)
                .to_vec(),
            release_dir: std::env::temp_dir(),
            env_file: PathBuf::from("/nonexistent"),
            port: 4100,
            timeout: Duration::from_secs(5),
            run_as: Some((own.uid(), own.gid())),
            lock_timeout: None,
        };
        let report = CommandMigration.run(&run).unwrap();
        assert_eq!(report.output.trim(), format!("{}:{}", own.uid(), own.gid()));
    }

    #[test]
    fn a_missing_binary_is_a_conflict_not_a_panic() {
        let run = MigrationRun {
            argv: vec!["./nao-existe".into()],
            release_dir: std::env::temp_dir(),
            env_file: PathBuf::from("/nonexistent"),
            port: 4100,
            timeout: Duration::from_secs(1),
            run_as: None,
            lock_timeout: None,
        };
        assert!(matches!(
            CommandMigration.run(&run),
            Err(CoreError::Conflict(_))
        ));
    }

    #[test]
    fn output_keeps_the_end_of_a_long_stream() {
        let report = run_with(
            &["/bin/sh", "-c", "yes x | head -c 100000; echo FIM-DA-SAIDA"],
            Duration::from_secs(5),
        );
        assert!(report.output.ends_with("FIM-DA-SAIDA"));
    }

    /// Runs the check with a script in the place of Eugene; it gets the same arguments and stdin.
    fn check_with(
        sql: &str,
        eugene: &str,
        lock_timeout: Option<Duration>,
        ignore: &[&str],
    ) -> CheckOutcome {
        use std::os::unix::fs::PermissionsExt;
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "hph-check-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let sql_file = dir.join("pending.sql");
        std::fs::write(&sql_file, sql).unwrap();
        let script = dir.join("eugene.sh");
        std::fs::write(&script, eugene).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let run = MigrationRun {
            argv: Vec::new(),
            release_dir: dir.clone(),
            env_file: dir.join("env"),
            port: 4100,
            timeout: Duration::from_secs(10),
            run_as: None,
            lock_timeout,
        };
        let check = MigrationCheck {
            sql: vec!["/bin/cat".into(), "pending.sql".into()],
            eugene: script,
            ignore: ignore.iter().map(ToString::to_string).collect(),
        };
        let outcome = CommandMigration.check(&run, &check);
        std::fs::remove_dir_all(&dir).ok();
        outcome
    }

    #[test]
    fn the_check_feeds_the_pending_sql_to_eugene_and_lists_its_findings() {
        let outcome = check_with(
            "select 1;\n",
            "#!/bin/sh\nread sql\necho \"stdin:3 E6 $sql\"\necho \"stdin:4 E9 args $*\"\n",
            None,
            &["E4"],
        );
        assert_eq!(
            outcome,
            CheckOutcome::Checked(vec![
                "line 3: E6 select 1;".to_string(),
                "line 4: E9 args lint --accept-failures --format plain --ignore E4 -".to_string(),
            ])
        );
    }

    #[test]
    fn a_configured_lock_timeout_silences_the_hint_about_it() {
        let outcome = check_with(
            "select 1;\n",
            "#!/bin/sh\ncat >/dev/null\necho \"stdin:1 X $*\"\n",
            Some(Duration::from_secs(5)),
            &[],
        );
        let CheckOutcome::Checked(found) = outcome else {
            panic!("{outcome:?}")
        };
        assert!(found[0].contains("--ignore E9"), "{found:?}");
    }

    #[test]
    fn a_check_that_cannot_run_is_a_failure_and_never_a_pass() {
        let failing = check_with("x\n", "#!/bin/sh\ncat >/dev/null\nexit 1\n", None, &[]);
        assert!(matches!(failing, CheckOutcome::Failed(_)), "{failing:?}");
        let run = MigrationRun {
            argv: Vec::new(),
            release_dir: std::env::temp_dir(),
            env_file: PathBuf::from("/nonexistent"),
            port: 4100,
            timeout: Duration::from_secs(5),
            run_as: None,
            lock_timeout: None,
        };
        let check = |sql: &[&str], eugene: &str| {
            CommandMigration.check(
                &run,
                &MigrationCheck {
                    sql: sql.iter().map(ToString::to_string).collect(),
                    eugene: PathBuf::from(eugene),
                    ignore: Vec::new(),
                },
            )
        };
        for outcome in [
            check(&["/bin/echo", "select 1"], "/nonexistent/eugene"),
            check(&["./missing"], "/bin/true"),
            check(&["/bin/sh", "-c", "echo 'select 1'; exit 3"], "/bin/true"),
            check(&["/bin/sh", "-c", "yes x | head -c 5000000"], "/bin/true"),
        ] {
            assert!(matches!(outcome, CheckOutcome::Failed(_)), "{outcome:?}");
        }
        // Eugene that exits without reading a large input does not hang the check.
        let outcome = check(&["/bin/sh", "-c", "yes x | head -c 1000000"], "/bin/true");
        assert_eq!(outcome, CheckOutcome::Checked(Vec::new()));
    }

    #[test]
    fn a_long_list_of_findings_is_cut() {
        let plain: String = (0..MAX_FINDINGS + 3)
            .map(|n| format!("stdin:{n} E6 text\n"))
            .collect();
        let found = findings(&plain, false);
        assert_eq!(found.len(), MAX_FINDINGS + 1);
        assert_eq!(found.last().map(String::as_str), Some("and 3 more"));
    }

    #[test]
    fn the_lock_timeout_reaches_the_migration_after_the_options_of_the_app() {
        let env_file = std::env::temp_dir().join(format!("hph-lock-{}", std::process::id()));
        std::fs::write(&env_file, "PGOPTIONS=-c lock_timeout=0\n").unwrap();
        let mut run = MigrationRun {
            argv: [
                "/bin/sh",
                "-c",
                "echo \"o=$PGOPTIONS ms=$HEPHAESTUS_LOCK_TIMEOUT_MS\"",
            ]
            .map(ToString::to_string)
            .to_vec(),
            release_dir: std::env::temp_dir(),
            env_file: PathBuf::from("/nonexistent"),
            port: 4100,
            timeout: Duration::from_secs(5),
            run_as: None,
            lock_timeout: Some(Duration::from_millis(1500)),
        };
        let alone = CommandMigration.run(&run).unwrap().output;
        assert_eq!(alone, "o=-c lock_timeout=1500 ms=1500");
        // The value of the app's `env` is masked in the output, and ours comes after it.
        run.env_file.clone_from(&env_file);
        let merged = CommandMigration.run(&run).unwrap().output;
        assert_eq!(merged, "o=*** -c lock_timeout=1500 ms=1500");
        run.lock_timeout = None;
        let none = CommandMigration.run(&run).unwrap().output;
        std::fs::remove_file(&env_file).ok();
        assert_eq!(none, "o=*** ms=");
    }

    #[test]
    fn env_values_lose_their_quotes_and_escapes() {
        assert_eq!(unquote_env_value("'a b\\n'"), "a b\\n");
        assert_eq!(unquote_env_value("\"a \\\"b\\\" c\\nd\""), "a \"b\" c\nd");
        assert_eq!(unquote_env_value("plain"), "plain");
        assert_eq!(unquote_env_value("\"aberta"), "\"aberta");
    }

    #[test]
    fn env_file_parsing_skips_comments_and_blanks() {
        let path = std::env::temp_dir().join(format!("hph-envparse-{}", std::process::id()));
        std::fs::write(&path, "# c\n\nA=1\nB = two\nsem-igual\n").unwrap();
        assert_eq!(
            read_env_file(&path),
            vec![("A".into(), "1".into()), ("B".into(), "two".into())]
        );
        std::fs::remove_file(&path).ok();
    }
}
