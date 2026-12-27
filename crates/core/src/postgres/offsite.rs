//! Copy of the dump outside the VPS: a configured command, with placeholders, run without a shell.
//! The text is split into arguments before the substitution, so a value with a space or `;` never
//! becomes another argument or another command.

use std::path::Path;
use std::time::Duration;

use crate::app::AppName;
use crate::error::CoreError;
use hephaestus_api::tr;

use super::backups::BackupId;
use super::runner::{CommandRunner, CommandSpec, RunError};

const PLACEHOLDER_FILE: &str = "{file}";
const PLACEHOLDER_APP: &str = "{app}";
const PLACEHOLDER_NAME: &str = "{name}";
/// Names used up to 0.2, still accepted in a config: old name, current name.
const OLD_PLACEHOLDERS: [(&str, &str); 2] = [
    ("{arquivo}", PLACEHOLDER_FILE),
    ("{nome}", PLACEHOLDER_NAME),
];
const KNOWN_PLACEHOLDERS: [&str; 3] = [PLACEHOLDER_FILE, PLACEHOLDER_APP, PLACEHOLDER_NAME];

/// Copy command already validated: `{file}` (path of the dump), `{app}` and `{name}` (name of the
/// file at the destination).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OffsiteCommand {
    program: String,
    args: Vec<String>,
}

/// Result of copying a backup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OffsiteOutcome {
    /// No destination configured.
    Skipped,
    Copied,
    Failed(OffsiteFailure),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OffsiteFailure {
    TimedOut,
    Rejected,
    NotStarted,
}

impl OffsiteCommand {
    pub fn parse(template: &str) -> Result<Self, CoreError> {
        let template = OLD_PLACEHOLDERS
            .iter()
            .fold(template.to_string(), |text, (old, new)| {
                text.replace(old, new)
            });
        let mut tokens = template.split_whitespace().map(str::to_string);
        let program = tokens.next().ok_or_else(|| {
            CoreError::invalid(tr("offsite_command is empty", "offsite_command está vazio"))
        })?;
        let args: Vec<String> = tokens.collect();
        if program.contains('{') {
            return Err(CoreError::invalid(tr(
                "offsite_command: the program cannot have a placeholder",
                "offsite_command: o programa não pode ter placeholder",
            )));
        }
        for token in &args {
            let mut rest = token.as_str();
            while let Some(start) = rest.find('{') {
                let tail = &rest[start..];
                let end = tail.find('}').ok_or_else(|| {
                    CoreError::invalid(tr(
                        "offsite_command: unclosed brace",
                        "offsite_command: chave aberta sem fechar",
                    ))
                })?;
                if !KNOWN_PLACEHOLDERS.contains(&&tail[..=end]) {
                    return Err(CoreError::invalid(tr!(
                        "offsite_command: unknown placeholder {}",
                        "offsite_command: placeholder desconhecido {}",
                        &tail[..=end]
                    )));
                }
                rest = &tail[end + 1..];
            }
        }
        if !args.iter().any(|a| a.contains(PLACEHOLDER_FILE)) {
            return Err(CoreError::invalid(tr(
                "offsite_command: missing placeholder {file}",
                "offsite_command: falta o placeholder {file}",
            )));
        }
        Ok(Self { program, args })
    }

    /// Program and arguments with the placeholders replaced.
    pub fn render(&self, file: &Path, app: &AppName, id: BackupId) -> (String, Vec<String>) {
        let file = file.to_string_lossy();
        let name = format!("{id}.dump");
        let args = self
            .args
            .iter()
            .map(|arg| {
                arg.replace(PLACEHOLDER_FILE, &file)
                    .replace(PLACEHOLDER_APP, app.as_str())
                    .replace(PLACEHOLDER_NAME, &name)
            })
            .collect();
        (self.program.clone(), args)
    }

    pub fn copy(
        &self,
        runner: &dyn CommandRunner,
        timeout: Duration,
        file: &Path,
        app: &AppName,
        id: BackupId,
    ) -> OffsiteOutcome {
        let (program, args) = self.render(file, app, id);
        let spec = CommandSpec {
            program,
            args,
            stdin: None,
            pg_password: None,
            timeout,
        };
        match runner.run(&spec) {
            Ok(output) if output.success => OffsiteOutcome::Copied,
            Ok(output) => {
                tracing::warn!(app = %app, backup = %id, code = ?output.code, "off-site copy refused");
                OffsiteOutcome::Failed(OffsiteFailure::Rejected)
            }
            Err(RunError::TimedOut) => {
                tracing::warn!(app = %app, backup = %id, "off-site copy ran out of time");
                OffsiteOutcome::Failed(OffsiteFailure::TimedOut)
            }
            Err(RunError::Spawn(detail)) => {
                tracing::warn!(app = %app, backup = %id, detail = %detail, "off-site copy did not start");
                OffsiteOutcome::Failed(OffsiteFailure::NotStarted)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use hephaestus_api::BackupKind;

    use super::super::runner::ProcessRunner;
    use super::*;

    const RCLONE: &str = "rclone copyto {file} remoto:hephaestus/{app}/{name}";

    fn app() -> AppName {
        AppName::parse("loja").unwrap()
    }

    fn id() -> BackupId {
        BackupId::new(1_700_000_000_000, BackupKind::Manual)
    }

    #[test]
    fn placeholders_are_replaced_in_each_argument() {
        let command = OffsiteCommand::parse(RCLONE).unwrap();
        let (program, args) = command.render(Path::new("/var/b/loja/x.dump"), &app(), id());
        assert_eq!(program, "rclone");
        assert_eq!(
            args,
            [
                "copyto",
                "/var/b/loja/x.dump",
                "remoto:hephaestus/loja/20231114T221320Z-manual.dump"
            ]
        );
    }

    #[test]
    fn the_placeholder_names_of_older_configs_still_work() {
        let old = "rclone copyto {arquivo} remoto:hephaestus/{app}/{nome}";
        assert_eq!(
            OffsiteCommand::parse(old).unwrap(),
            OffsiteCommand::parse(RCLONE).unwrap()
        );
    }

    #[test]
    fn a_value_with_spaces_or_shell_syntax_stays_one_argument() {
        let command = OffsiteCommand::parse(RCLONE).unwrap();
        let (_, args) = command.render(Path::new("/var/b/a b; rm -rf x.dump"), &app(), id());
        assert_eq!(args.len(), 3);
        assert_eq!(args[1], "/var/b/a b; rm -rf x.dump");
    }

    #[test]
    fn invalid_templates_are_refused_with_the_reason() {
        for (template, fragment) in [
            ("", "empty"),
            ("rclone copyto remoto:x", "{file}"),
            ("rclone copyto {file} {destino}", "{destino}"),
            ("{file} copyto", "program"),
            ("rclone copyto {file", "brace"),
        ] {
            let error = OffsiteCommand::parse(template).unwrap_err().to_string();
            assert!(error.contains(fragment), "{template}: {error}");
        }
    }

    #[test]
    fn a_successful_command_is_copied_and_a_failing_one_is_reported() {
        let ok = OffsiteCommand::parse("test -e {file}").unwrap();
        let present = PathBuf::from("/");
        let outcome = ok.copy(
            &ProcessRunner,
            Duration::from_secs(5),
            &present,
            &app(),
            id(),
        );
        assert_eq!(outcome, OffsiteOutcome::Copied);
        let missing = PathBuf::from("/hephaestus/nao/existe");
        let outcome = ok.copy(
            &ProcessRunner,
            Duration::from_secs(5),
            &missing,
            &app(),
            id(),
        );
        assert_eq!(outcome, OffsiteOutcome::Failed(OffsiteFailure::Rejected));
    }

    #[test]
    fn a_command_that_hangs_times_out_and_the_missing_program_is_reported() {
        let slow = OffsiteCommand::parse("sleep {file}").unwrap();
        let outcome = slow.copy(
            &ProcessRunner,
            Duration::from_millis(200),
            Path::new("30"),
            &app(),
            id(),
        );
        assert_eq!(outcome, OffsiteOutcome::Failed(OffsiteFailure::TimedOut));
        let none = OffsiteCommand::parse("hephaestus-nao-existe {file}").unwrap();
        let outcome = none.copy(
            &ProcessRunner,
            Duration::from_secs(1),
            Path::new("x"),
            &app(),
            id(),
        );
        assert_eq!(outcome, OffsiteOutcome::Failed(OffsiteFailure::NotStarted));
    }
}
