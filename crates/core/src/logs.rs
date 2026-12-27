//! Logs of an app, read from journald by its unit.
//!
//! The source sits behind [`LogSource`]: in production it is `journalctl --output=json` (one child
//! process per read, ended when the stream is dropped); in the tests, a fake stream. Every request
//! has a cap on lines, on bytes per message and on time.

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
/// A message above this is cut, so that one line does not blow up the daemon's memory.
pub const MAX_MESSAGE_BYTES: usize = 8 * 1024;
/// Default time limit of a read without `follow`, in seconds (`[logs] read_timeout_secs`).
pub const DEFAULT_READ_TIMEOUT_SECS: u64 = 30;
const JOURNALCTL: &str = "journalctl";
const QUEUE_DEPTH: usize = 256;
const MAX_SINCE_SECONDS: u64 = 365 * 86_400;

/// Since when to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Since {
    /// Absolute instant, in ms since the Unix epoch (UTC).
    At(i64),
    /// Window relative to the moment of the request.
    Ago(Duration),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogQuery {
    pub lines: usize,
    pub since: Option<Since>,
    pub follow: bool,
}

/// One wait for the next item of a stream.
#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    Line(LogLine),
    /// Nothing new within the deadline: the consumer uses it to check whether the client is still there.
    Idle,
    /// End of the stream (without `follow`, the history is over).
    End,
}

/// Stream of log lines. Dropping the stream ends the read and the process behind it.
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

/// Reads journald through `journalctl`.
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
    // `journalctl --since` does not read the `T` or the `Z` of RFC 3339; it does read "2023-11-14
    // 22:13:20 UTC".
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
        // Field match: journald resolves it through the index. `--unit` also matches messages from
        // PID 1 about the unit and scans the whole journal.
        format!("_SYSTEMD_UNIT={unit}"),
        format!("--lines={}", query.lines),
    ];
    if let Some(since) = query.since {
        args.push(since_argument(since, now_ms));
    }
    if query.follow {
        args.push("--follow".to_string());
    } else {
        // Without `--reverse`, journalctl scans the journal from the start to find the last lines; with
        // it, it reads from the end and stops once it has `--lines`. `read_logs` undoes the reversal.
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
        // The process may already have exited; what matters is leaving no zombie and no stuck reader.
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

/// One line of `--output=json`: `__REALTIME_TIMESTAMP` (µs, text) and `MESSAGE` (text, or a list of
/// bytes when it is not UTF-8). A line without both fields is discarded.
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

/// Validates `lines`: missing means the default; zero or above the cap is refused, not shortened.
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

/// `since` accepts an RFC 3339 instant (`2026-01-02T03:04:05Z`) or a window (`90s`, `10m`, `2h`, `1d`).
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

/// Open and already authorized stream, for the daemon to consume (SSE).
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
    /// Replaces the log source (the tests use a fake one).
    #[must_use]
    pub fn with_log_source(mut self, source: std::sync::Arc<dyn LogSource>) -> Self {
        self.logs = source;
        self
    }

    /// Time limit of a log read without `follow`.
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

    /// Last lines of the app. Requires `app.logs`; the read goes to the trail.
    pub fn read_logs(
        &self,
        caller: &Caller,
        name: &str,
        query: &LogQuery,
    ) -> Result<LogPage, CoreError> {
        let opened = self.open_logs(caller, name, query)?;
        self.collect_page(opened, query.lines)
    }

    /// Continuation of a read session already recorded (the panel's stream): checks `app.logs` on
    /// every call, but does not write to the trail, so that polling does not flood the audit.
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

    /// Opens the `follow` stream. Requires `app.logs`; the opening goes to the trail.
    pub fn follow_logs(
        &self,
        caller: &Caller,
        name: &str,
        query: &LogQuery,
    ) -> Result<OpenedLogs, CoreError> {
        self.open_logs(caller, name, query)
    }

    /// Reads up to `lines` lines from the stream, within the configured time. The read came newest
    /// first (`--reverse`); the page is chronological.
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
