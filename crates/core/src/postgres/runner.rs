//! Execution of external commands (`psql`, `pg_dump`, `pg_restore`, the copy command) without a shell, with a
//! timeout and limited output. Behind a trait so that the tests can use a fake.

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::secret::Password;

const POLL_INTERVAL: Duration = Duration::from_millis(25);
/// Output kept per stream; the rest is read and discarded so that the process does not hang on the pipe.
const OUTPUT_CAP: u64 = 64 * 1024;

#[derive(Debug, Clone)]
pub struct CommandSpec {
    pub program: String,
    pub args: Vec<String>,
    /// Text sent to standard input (SQL with the password, for example: it never goes in an argument).
    pub stdin: Option<String>,
    /// PostgreSQL password, handed to the process in `PGPASSWORD` (never in an argument).
    pub pg_password: Option<Arc<Password>>,
    pub timeout: Duration,
}

#[derive(Debug, Clone)]
pub struct CommandOutput {
    pub success: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunError {
    Spawn(String),
    TimedOut,
}

pub trait CommandRunner: Send + Sync {
    fn run(&self, spec: &CommandSpec) -> Result<CommandOutput, RunError>;
}

pub struct ProcessRunner;

fn drain<R: Read + Send + 'static>(stream: Option<R>) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let Some(stream) = stream else {
            return String::new();
        };
        let mut kept = Vec::new();
        let mut stream = stream;
        if stream
            .by_ref()
            .take(OUTPUT_CAP)
            .read_to_end(&mut kept)
            .is_ok()
        {
            // Discards the excess: the only point of reading it is not to block the process.
            if let Err(error) = std::io::copy(&mut stream, &mut std::io::sink()) {
                tracing::debug!(error = %error, "could not discard the extra output");
            }
        }
        String::from_utf8_lossy(&kept).into_owned()
    })
}

impl CommandRunner for ProcessRunner {
    fn run(&self, spec: &CommandSpec) -> Result<CommandOutput, RunError> {
        let mut command = Command::new(&spec.program);
        if let Some(password) = &spec.pg_password {
            command.env("PGPASSWORD", password.expose());
        }
        let mut child = command
            .args(&spec.args)
            .stdin(if spec.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| RunError::Spawn(format!("{}: {error}", spec.program)))?;
        if let (Some(text), Some(mut stdin)) = (&spec.stdin, child.stdin.take())
            && let Err(error) = stdin.write_all(text.as_bytes())
        {
            tracing::debug!(error = %error, "the process closed its input before the end");
        }
        let stdout = drain(child.stdout.take());
        let stderr = drain(child.stderr.take());
        let deadline = Instant::now() + spec.timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) if Instant::now() >= deadline => break None,
                Ok(None) => std::thread::sleep(POLL_INTERVAL),
                Err(error) => return Err(RunError::Spawn(format!("{}: {error}", spec.program))),
            }
        };
        let Some(status) = status else {
            if let Err(error) = child.kill() {
                tracing::debug!(error = %error, "the process had already ended");
            }
            if let Err(error) = child.wait() {
                tracing::debug!(error = %error, "could not reap the killed process");
            }
            return Err(RunError::TimedOut);
        };
        Ok(CommandOutput {
            success: status.success(),
            code: status.code(),
            stdout: stdout.join().unwrap_or_default(),
            stderr: stderr.join().unwrap_or_default(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(program: &str, args: &[&str], timeout_ms: u64) -> CommandSpec {
        CommandSpec {
            program: program.to_string(),
            args: args.iter().map(ToString::to_string).collect(),
            stdin: None,
            pg_password: None,
            timeout: Duration::from_millis(timeout_ms),
        }
    }

    #[test]
    fn captures_output_and_exit_status() {
        let ok = ProcessRunner.run(&spec("echo", &["oi"], 5_000)).unwrap();
        assert!(ok.success);
        assert_eq!(ok.stdout.trim(), "oi");
        let failed = ProcessRunner.run(&spec("false", &[], 5_000)).unwrap();
        assert!(!failed.success);
        assert_eq!(failed.code, Some(1));
    }

    #[test]
    fn command_that_outlives_the_timeout_is_killed() {
        let started = Instant::now();
        let error = ProcessRunner.run(&spec("sleep", &["30"], 200)).unwrap_err();
        assert_eq!(error, RunError::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn missing_program_is_a_spawn_error() {
        let error = ProcessRunner
            .run(&spec("hephaestus-nao-existe", &[], 1_000))
            .unwrap_err();
        assert!(matches!(error, RunError::Spawn(_)));
    }

    #[test]
    fn stdin_reaches_the_process() {
        let mut cat = spec("cat", &[], 5_000);
        cat.stdin = Some("senha-secreta".to_string());
        assert_eq!(ProcessRunner.run(&cat).unwrap().stdout, "senha-secreta");
    }
}
