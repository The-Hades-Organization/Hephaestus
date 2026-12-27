//! Logs de um app, lidos do journald pela unit dele.
//!
//! A fonte fica atrás de [`LogSource`]: em produção é o `journalctl --output=json` (um processo
//! filho por leitura, encerrado ao soltar o fluxo); nos testes, um fluxo falso. Todo pedido tem
//! teto de linhas, de bytes por mensagem e de tempo.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use hephaestus_api::tr;
use hephaestus_api::{LogLine, LogPage};

use crate::actor::Caller;
use crate::audit::Operation;
use crate::authz::PERM_APP_LOGS;
use crate::error::CoreError;
use crate::iso_utc;
use crate::manager::Manager;
use crate::systemd::app_instance_unit;

pub const DEFAULT_LINES: usize = 100;
pub const MAX_LINES: usize = 1000;
/// Mensagem acima disto é cortada, para uma linha não estourar a memória do daemon.
pub const MAX_MESSAGE_BYTES: usize = 8 * 1024;
/// Teto padrão de tempo de uma leitura sem `follow`, em segundos (`[logs] read_timeout_secs`).
pub const DEFAULT_READ_TIMEOUT_SECS: u64 = 30;
const JOURNALCTL: &str = "journalctl";
const QUEUE_DEPTH: usize = 256;
const MAX_SINCE_SECONDS: u64 = 365 * 86_400;

/// Desde quando ler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Since {
    /// Instante absoluto, em ms desde a época Unix (UTC).
    At(i64),
    /// Janela relativa ao momento do pedido.
    Ago(Duration),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogQuery {
    pub lines: usize,
    pub since: Option<Since>,
    pub follow: bool,
}

/// Uma espera pelo próximo item de um fluxo.
#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    Line(LogLine),
    /// Nada novo dentro do prazo: quem consome aproveita para ver se o cliente ainda está lá.
    Idle,
    /// Fim do fluxo (sem `follow`, acabou o histórico).
    End,
}

/// Fluxo de linhas de log. Soltar o fluxo encerra a leitura e o processo por trás.
pub trait LogStream: Send {
    fn next(&mut self, wait: Duration) -> Result<Next, CoreError>;
}

pub trait LogSource: Send + Sync {
    fn open(
        &self,
        unit: &str,
        query: &LogQuery,
        now_ms: i64,
    ) -> Result<Box<dyn LogStream>, CoreError>;
}

/// Lê o journald pelo `journalctl`.
pub struct JournalctlSource {
    program: String,
}

impl Default for JournalctlSource {
    fn default() -> Self {
        Self {
            program: JOURNALCTL.to_string(),
        }
    }
}

impl JournalctlSource {
    pub fn with_program(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
        }
    }
}

fn since_argument(since: Since, now_ms: i64) -> String {
    let at_ms = match since {
        Since::At(ms) => ms,
        Since::Ago(window) => {
            now_ms.saturating_sub(i64::try_from(window.as_millis()).unwrap_or(i64::MAX))
        }
    };
    let iso = iso_utc(at_ms.max(0));
    // `journalctl --since` não lê o `T` nem o `Z` do RFC 3339: "2023-11-14 22:13:20 UTC" sim.
    let date = iso
        .get(..19)
        .unwrap_or("1970-01-01T00:00:00")
        .replace('T', " ");
    format!("--since={date} UTC")
}

fn journalctl_args(unit: &str, query: &LogQuery, now_ms: i64) -> Vec<String> {
    let mut args = vec![
        "--no-pager".to_string(),
        "--output=json".to_string(),
        // Match de campo: o journald o resolve pelo índice. `--unit` também casa mensagens do PID 1
        // sobre a unit e varre o journal inteiro.
        format!("_SYSTEMD_UNIT={unit}"),
        format!("--lines={}", query.lines),
    ];
    if let Some(since) = query.since {
        args.push(since_argument(since, now_ms));
    }
    if query.follow {
        args.push("--follow".to_string());
    } else {
        // Sem `--reverse` o journalctl varre o journal desde o começo para achar as últimas
        // linhas; com ele, lê do fim e para ao juntar `--lines`. `read_logs` desfaz a inversão.
        args.push("--reverse".to_string());
    }
    args
}

impl LogSource for JournalctlSource {
    fn open(
        &self,
        unit: &str,
        query: &LogQuery,
        now_ms: i64,
    ) -> Result<Box<dyn LogStream>, CoreError> {
        let mut child = Command::new(&self.program)
            .args(journalctl_args(unit, query, now_ms))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| CoreError::Unavailable(format!("journalctl: {error}")))?;
        let Some(stdout) = child.stdout.take() else {
            return Err(CoreError::Internal(
                tr("journalctl without stdout", "journalctl sem stdout").to_string(),
            ));
        };
        let (sender, receiver) = mpsc::sync_channel(QUEUE_DEPTH);
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(text) = line else { break };
                if let Some(parsed) = parse_entry(&text)
                    && sender.send(parsed).is_err()
                {
                    break;
                }
            }
        });
        Ok(Box::new(ChildStream { child, receiver }))
    }
}

struct ChildStream {
    child: Child,
    receiver: Receiver<LogLine>,
}

impl LogStream for ChildStream {
    fn next(&mut self, wait: Duration) -> Result<Next, CoreError> {
        match self.receiver.recv_timeout(wait) {
            Ok(line) => Ok(Next::Line(line)),
            Err(RecvTimeoutError::Timeout) => Ok(Next::Idle),
            Err(RecvTimeoutError::Disconnected) => Ok(Next::End),
        }
    }
}

impl Drop for ChildStream {
    fn drop(&mut self) {
        // O processo pode já ter saído; o que importa é não deixar zumbi nem leitor preso.
        if let Err(error) = self.child.kill()
            && error.kind() != std::io::ErrorKind::InvalidInput
        {
            tracing::warn!(error = %error, "could not stop journalctl");
        }
        if let Err(error) = self.child.wait() {
            tracing::warn!(error = %error, "journalctl without an exit status");
        }
    }
}

/// Uma linha do `--output=json`: `__REALTIME_TIMESTAMP` (µs, texto) e `MESSAGE` (texto, ou lista de
/// bytes quando não é UTF-8). Linha sem os dois campos é descartada.
pub fn parse_entry(text: &str) -> Option<LogLine> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let micros: i64 = value.get("__REALTIME_TIMESTAMP")?.as_str()?.parse().ok()?;
    let message = match value.get("MESSAGE")? {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Array(bytes) => {
            let raw: Vec<u8> = bytes
                .iter()
                .filter_map(|b| b.as_u64().and_then(|n| u8::try_from(n).ok()))
                .collect();
            String::from_utf8_lossy(&raw).into_owned()
        }
        _ => return None,
    };
    Some(LogLine {
        at: iso_utc(micros / 1000),
        message: truncate(message),
    })
}

fn truncate(mut message: String) -> String {
    if message.len() > MAX_MESSAGE_BYTES {
        let mut cut = MAX_MESSAGE_BYTES;
        while !message.is_char_boundary(cut) {
            cut -= 1;
        }
        message.truncate(cut);
        message.push('…');
    }
    message
}

/// Valida `lines`: ausente vale o padrão; zero ou acima do teto é recusado, não encurtado.
pub fn check_lines(requested: Option<usize>) -> Result<usize, CoreError> {
    let lines = requested.unwrap_or(DEFAULT_LINES);
    if (1..=MAX_LINES).contains(&lines) {
        Ok(lines)
    } else {
        Err(CoreError::invalid(tr!(
            "lines must be between 1 and {MAX_LINES}",
            "lines deve estar entre 1 e {MAX_LINES}"
        )))
    }
}

/// `since` aceita instante RFC 3339 (`2026-01-02T03:04:05Z`) ou janela (`90s`, `10m`, `2h`, `1d`).
pub fn parse_since(text: &str) -> Result<Since, CoreError> {
    let bad = || {
        CoreError::invalid(tr(
            "since must be an RFC 3339 instant or a window such as 90s, 10m, 2h, 1d",
            "since deve ser um instante RFC 3339 ou uma janela como 90s, 10m, 2h, 1d",
        ))
    };
    let multiplier = match text.chars().last() {
        Some('s') => Some(1),
        Some('m') => Some(60),
        Some('h') => Some(3600),
        Some('d') => Some(86_400),
        _ => None,
    };
    if let Some(multiplier) = multiplier {
        let digits = &text[..text.len() - 1];
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(bad());
        }
        let amount: u64 = digits.parse().map_err(|_| bad())?;
        let total = amount.checked_mul(multiplier).ok_or_else(bad)?;
        if total == 0 || total > MAX_SINCE_SECONDS {
            return Err(bad());
        }
        return Ok(Since::Ago(Duration::from_secs(total)));
    }
    let parsed = time::OffsetDateTime::parse(text, &time::format_description::well_known::Rfc3339)
        .map_err(|_| bad())?;
    let ms = i64::try_from(parsed.unix_timestamp_nanos() / 1_000_000).map_err(|_| bad())?;
    Ok(Since::At(ms))
}

/// Fluxo aberto e já autorizado, para o daemon consumir (SSE).
pub struct OpenedLogs {
    stream: Box<dyn LogStream>,
}

impl OpenedLogs {
    pub fn new(stream: Box<dyn LogStream>) -> Self {
        Self { stream }
    }

    pub fn next(&mut self, wait: Duration) -> Result<Next, CoreError> {
        self.stream.next(wait)
    }
}

impl Manager {
    /// Troca a fonte de logs (os testes usam uma falsa).
    #[must_use]
    pub fn with_log_source(mut self, source: std::sync::Arc<dyn LogSource>) -> Self {
        self.logs = source;
        self
    }

    /// Teto de tempo de uma leitura de logs sem `follow`.
    #[must_use]
    pub const fn with_log_read_timeout(mut self, timeout: Duration) -> Self {
        self.log_read_timeout = timeout;
        self
    }

    fn open_logs(
        &self,
        caller: &Caller,
        name: &str,
        query: &LogQuery,
    ) -> Result<OpenedLogs, CoreError> {
        let (name, allowed) = self.guard_app(caller, name, PERM_APP_LOGS)?;
        let unit = app_instance_unit(&self.load_app(&name)?, 0);
        let params = serde_json::json!({
            "app": name.as_str(),
            "lines": query.lines,
            "follow": query.follow,
        });
        let now_ms = i64::try_from((self.clock)()).unwrap_or(i64::MAX);
        self.run_mutation(
            caller,
            &allowed.explanation,
            Operation::AppLogs,
            params,
            || {
                self.logs
                    .open(&unit, query, now_ms)
                    .map(|stream| OpenedLogs { stream })
            },
        )
    }

    /// Últimas linhas do app. Exige `app.logs`; a leitura entra na trilha.
    pub fn read_logs(
        &self,
        caller: &Caller,
        name: &str,
        query: &LogQuery,
    ) -> Result<LogPage, CoreError> {
        let opened = self.open_logs(caller, name, query)?;
        self.collect_page(opened, query.lines)
    }

    /// Continuação de uma sessão de leitura já registrada (o stream do painel): confere
    /// `app.logs` em toda chamada, mas não grava na trilha, para o poll não encher a auditoria.
    pub fn poll_logs(
        &self,
        caller: &Caller,
        name: &str,
        query: &LogQuery,
    ) -> Result<LogPage, CoreError> {
        let (name, _) = self.guard_app(caller, name, PERM_APP_LOGS)?;
        let unit = app_instance_unit(&self.load_app(&name)?, 0);
        if query.lines == 0 {
            return Ok(LogPage { lines: Vec::new() });
        }
        let now_ms = i64::try_from((self.clock)()).unwrap_or(i64::MAX);
        let stream = self.logs.open(&unit, query, now_ms)?;
        let page = self.collect_page(OpenedLogs { stream }, query.lines)?;
        // The reading can take as long as `log_read_timeout`: access is checked again after it.
        self.check_logs_access(caller, name.as_str())?;
        Ok(page)
    }

    /// Whether the caller may (still) read the logs of the app. Writes to the trail only a denial.
    pub fn check_logs_access(&self, caller: &Caller, name: &str) -> Result<(), CoreError> {
        self.guard_app(caller, name, PERM_APP_LOGS).map(|_| ())
    }

    /// Abre o fluxo de `follow`. Exige `app.logs`; a abertura entra na trilha.
    pub fn follow_logs(
        &self,
        caller: &Caller,
        name: &str,
        query: &LogQuery,
    ) -> Result<OpenedLogs, CoreError> {
        self.open_logs(caller, name, query)
    }

    /// Lê até `lines` linhas do fluxo, no prazo configurado. A leitura veio da mais nova para a
    /// mais antiga (`--reverse`); a página é cronológica.
    fn collect_page(&self, mut opened: OpenedLogs, lines: usize) -> Result<LogPage, CoreError> {
        let deadline = Instant::now() + self.log_read_timeout;
        let mut out = Vec::new();
        while out.len() < lines {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(CoreError::Unavailable(
                    tr(
                        "journald did not answer in time",
                        "journald não respondeu a tempo",
                    )
                    .into(),
                ));
            }
            match opened.next(left)? {
                Next::Line(line) => out.push(line),
                Next::Idle => {}
                Next::End => break,
            }
        }
        out.reverse();
        Ok(LogPage { lines: out })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_parses_text_and_binary_messages() {
        let text = r#"{"__REALTIME_TIMESTAMP":"1700000000123456","MESSAGE":"olá"}"#;
        let line = parse_entry(text).unwrap();
        assert_eq!(line.at, "2023-11-14T22:13:20.123Z");
        assert_eq!(line.message, "olá");
        let binary = r#"{"__REALTIME_TIMESTAMP":"0","MESSAGE":[104,105]}"#;
        assert_eq!(parse_entry(binary).unwrap().message, "hi");
    }

    #[test]
    fn entry_without_the_needed_fields_is_dropped() {
        for bad in [
            "",
            "não é json",
            r#"{"MESSAGE":"x"}"#,
            r#"{"__REALTIME_TIMESTAMP":"1"}"#,
            r#"{"__REALTIME_TIMESTAMP":"x","MESSAGE":"y"}"#,
            r#"{"__REALTIME_TIMESTAMP":"1","MESSAGE":3}"#,
        ] {
            assert!(parse_entry(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn long_messages_are_cut_on_a_char_boundary() {
        let cut = truncate("é".repeat(MAX_MESSAGE_BYTES));
        assert!(cut.ends_with('…'));
        assert!(cut.len() <= MAX_MESSAGE_BYTES + '…'.len_utf8());
    }

    #[test]
    fn lines_have_a_floor_and_a_ceiling() {
        assert_eq!(check_lines(None).unwrap(), DEFAULT_LINES);
        assert_eq!(check_lines(Some(1)).unwrap(), 1);
        assert_eq!(check_lines(Some(MAX_LINES)).unwrap(), MAX_LINES);
        assert!(check_lines(Some(0)).is_err());
        assert!(check_lines(Some(MAX_LINES + 1)).is_err());
    }

    #[test]
    fn since_accepts_windows_and_instants_only() {
        assert_eq!(
            parse_since("90s").unwrap(),
            Since::Ago(Duration::from_secs(90))
        );
        assert_eq!(
            parse_since("2h").unwrap(),
            Since::Ago(Duration::from_secs(7200))
        );
        assert_eq!(
            parse_since("2023-11-14T22:13:20Z").unwrap(),
            Since::At(1_700_000_000_000)
        );
        for bad in [
            "",
            "0m",
            "m",
            "-5m",
            "10x",
            "ontem",
            "2023-11-14",
            "99999999999999d",
            "--output=x",
        ] {
            assert!(parse_since(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn journalctl_gets_the_unit_cap_and_a_utc_since() {
        let query = LogQuery {
            lines: 50,
            since: Some(Since::At(1_700_000_000_000)),
            follow: false,
        };
        let args = journalctl_args("hephaestus-loja.service", &query, 0);
        assert!(args.contains(&"_SYSTEMD_UNIT=hephaestus-loja.service".to_string()));
        assert!(args.contains(&"--lines=50".to_string()));
        assert!(args.contains(&"--reverse".to_string()));
        assert!(!args.contains(&"--follow".to_string()));
        assert!(args.contains(&"--since=2023-11-14 22:13:20 UTC".to_string()));
        let relative = LogQuery {
            lines: 1,
            since: Some(Since::Ago(Duration::from_secs(60))),
            follow: false,
        };
        let args = journalctl_args("u", &relative, 1_700_000_060_000);
        assert!(args.contains(&"--since=2023-11-14 22:13:20 UTC".to_string()));
        assert!(!args.contains(&"--follow".to_string()));
    }

    #[test]
    fn journalctl_filters_by_the_indexed_unit_field_and_never_by_unit_flag() {
        let query = LogQuery {
            lines: 3,
            since: None,
            follow: false,
        };
        let args = journalctl_args("hephaestus-ola.service", &query, 0);
        assert!(args.contains(&"_SYSTEMD_UNIT=hephaestus-ola.service".to_string()));
        assert!(!args.iter().any(|arg| arg.starts_with("--unit")));
    }

    #[test]
    fn follow_tails_from_the_end_without_reverse() {
        let query = LogQuery {
            lines: 20,
            since: None,
            follow: true,
        };
        let args = journalctl_args("u", &query, 0);
        assert!(args.contains(&"--follow".to_string()));
        assert!(args.contains(&"--lines=20".to_string()));
        assert!(!args.contains(&"--reverse".to_string()));
        assert!(!args.iter().any(|arg| arg.starts_with("--since")));
    }
}
