//! Hook de migração: comando declarado na config da app, executado antes da troca do `current`.
//! Sem shell (argv direto), com timeout e saída capturada com teto.

use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::CoreError;

/// Teto do que é lido de cada fluxo e do resumo que vai para a auditoria.
const CAPTURE_CAP: usize = 16 * 1024;
const SUMMARY_CAP: usize = 1024;
const POLL_INTERVAL: Duration = Duration::from_millis(25);

pub struct MigrationRun {
    /// `argv[0]` relativo é resolvido dentro da release; absoluto vale como está.
    pub argv: Vec<String>,
    pub release_dir: PathBuf,
    pub env_file: PathBuf,
    pub port: u16,
    pub timeout: Duration,
    /// `(uid, gid)` da app: a migração roda com a conta dela, não com a do daemon.
    pub run_as: Option<(u32, u32)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationReport {
    pub success: bool,
    /// Fim da saída (stdout e stderr), no máximo ~1 KiB.
    pub output: String,
    pub reason: Option<String>,
}

/// Atrás de trait para testar sem processos.
pub trait MigrationRunner: Send + Sync {
    fn run(&self, run: &MigrationRun) -> Result<MigrationReport, CoreError>;
}

pub struct CommandMigration;

impl MigrationRunner for CommandMigration {
    fn run(&self, run: &MigrationRun) -> Result<MigrationReport, CoreError> {
        let (program, args) = run
            .argv
            .split_first()
            .ok_or_else(|| CoreError::invalid("comando de migração vazio"))?;
        let program = resolve_program(&run.release_dir, program);
        let mut command = Command::new(&program);
        command
            .args(args)
            .current_dir(&run.release_dir)
            .env_clear()
            .envs(read_env_file(&run.env_file))
            .env("PORT", run.port.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        if let Some((uid, gid)) = run.run_as {
            // `gid` antes de `uid`: depois de largar o root o processo não poderia mais trocar o grupo.
            command.gid(gid).uid(uid);
        }
        let mut child = command.spawn().map_err(|error| {
            CoreError::Conflict(format!("não consegui iniciar a migração: {error}"))
        })?;
        let readers: Vec<_> = [
            child.stdout.take().map(spawn_reader),
            child.stderr.take().map(spawn_reader),
        ]
        .into_iter()
        .flatten()
        .collect();

        let deadline = Instant::now() + run.timeout;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break Some(status);
            }
            if Instant::now() >= deadline {
                kill_group(child.id());
                if let Err(error) = child.kill() {
                    tracing::warn!(error = %error, "não consegui matar a migração");
                }
                child.wait()?;
                break None;
            }
            thread::sleep(POLL_INTERVAL);
        };
        let mut captured = Vec::new();
        for reader in readers {
            captured.extend(reader.join().unwrap_or_default());
        }
        let output = summarize(&captured);
        let (success, reason) = match status {
            Some(status) if status.success() => (true, None),
            Some(status) => (false, Some(format!("a migração saiu com {status}"))),
            None => (
                false,
                Some(format!(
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
}

/// Mata o grupo de processos da migração, para que netos não segurem os pipes e travem a leitura.
fn kill_group(pid: u32) {
    let target = format!("-{pid}");
    if let Err(error) = Command::new("kill").args(["-KILL", "--", &target]).status() {
        tracing::warn!(error = %error, "não consegui matar o grupo da migração");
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

fn spawn_reader<R: Read + Send + 'static>(mut stream: R) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut kept = Vec::new();
        let mut chunk = [0_u8; 4096];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    kept.extend_from_slice(&chunk[..n]);
                    // Guarda o fim da saída: é nele que o erro da migração costuma aparecer.
                    let excess = kept.len().saturating_sub(CAPTURE_CAP);
                    kept.drain(..excess);
                }
            }
        }
        kept
    })
}

/// Últimos `SUMMARY_CAP` bytes, em UTF-8 válido, sem quebras de linha nas pontas.
fn summarize(bytes: &[u8]) -> String {
    let tail = &bytes[bytes.len().saturating_sub(SUMMARY_CAP)..];
    String::from_utf8_lossy(tail).trim().to_string()
}

/// Lê `CHAVE=valor` por linha; ignora vazias e comentários. O arquivo é do próprio daemon (0600).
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

/// Mesma regra do `EnvironmentFile` do systemd: aspas simples são literais; aspas duplas
/// desfazem `\\`, `\"`, `\n`, `\t`, `\r`; sem aspas o valor vale como está.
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
        assert!(report.reason.unwrap().contains("saiu"));
    }

    #[test]
    fn a_command_over_the_timeout_is_killed() {
        let report = run_with(&["/bin/sh", "-c", "sleep 30"], Duration::from_millis(100));
        assert!(!report.success);
        assert!(report.reason.unwrap().contains("encerrada"));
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
