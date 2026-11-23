//! `domain` e `db` de ponta a ponta: o binário real contra um daemon falso no socket unix, que
//! grava a requisição e devolve a resposta combinada.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::JoinHandle;

const EXIT_CONFIRMATION_REFUSED: i32 = 13;
const EXIT_NOT_FOUND: i32 = 6;
const EXIT_UNREACHABLE: i32 = 3;

static NEXT_SOCKET: AtomicU32 = AtomicU32::new(0);

#[derive(Debug, PartialEq)]
struct Seen {
    method: String,
    path: String,
    body: String,
}

struct FakeDaemon {
    socket: PathBuf,
    served: JoinHandle<Vec<Seen>>,
}

impl FakeDaemon {
    /// Atende uma conexão por resposta de `replies`, em ordem, e devolve o que viu.
    fn start(replies: Vec<(u16, &'static str)>) -> Self {
        let socket = std::env::temp_dir().join(format!(
            "hph-cli-test-{}-{}.sock",
            std::process::id(),
            NEXT_SOCKET.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_file(&socket);
        let listener = UnixListener::bind(&socket).expect("bind");
        let served = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for (status, body) in replies {
                let (stream, _) = listener.accept().expect("accept");
                let mut reader = BufReader::new(stream);
                seen.push(read_request(&mut reader));
                let reply = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                reader
                    .get_mut()
                    .write_all(reply.as_bytes())
                    .expect("write reply");
            }
            seen
        });
        Self { socket, served }
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_hephaestus"))
            .arg("--socket")
            .arg(&self.socket)
            .args(args)
            .output()
            .expect("run hephaestus")
    }

    fn finish(self) -> Vec<Seen> {
        let seen = self.served.join().expect("fake daemon");
        let _ = std::fs::remove_file(&self.socket);
        seen
    }
}

fn read_request(reader: &mut BufReader<std::os::unix::net::UnixStream>) -> Seen {
    let mut line = String::new();
    reader.read_line(&mut line).expect("request line");
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let path = parts.next().unwrap_or_default().to_string();
    let mut length = 0_usize;
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).expect("header");
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().expect("content-length");
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).expect("body");
    Seen {
        method,
        path,
        body: String::from_utf8(body).expect("utf8"),
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

const APP: &str = r#"{"name":"blog","port":8080,"linux_user":"hph-blog","memory_max_mb":128,
"cpu_quota_percent":50,"domain":"blog.exemplo.com","desired_state":"running",
"observed_state":"running","current_release":"1.0.0","created_at":"2026-03-10T10:00:00Z"}"#;
const DATABASE: &str = r#"{"name":"blog","role":"blog","size_bytes":8388608,
"last_backup":{"id":"b1","kind":"manual","created_at":"2026-03-10T10:00:00Z","size_bytes":2048}}"#;
const BACKUP: &str =
    r#"{"id":"b2","kind":"manual","created_at":"2026-03-11T10:00:00Z","size_bytes":4096}"#;

const BACKUP_LIST: &str = r#"{"backups":[{"id":"b2","kind":"manual","created_at":"2026-03-11T10:00:00Z","size_bytes":4096}]}"#;

#[test]
fn domain_set_puts_the_host_and_shows_the_app() {
    let daemon = FakeDaemon::start(vec![(200, APP)]);
    let output = daemon.run(&["domain", "set", "blog", "blog.exemplo.com"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains("domínio: blog.exemplo.com"));
    assert_eq!(
        daemon.finish(),
        [Seen {
            method: "PUT".into(),
            path: "/v1/apps/blog/domain".into(),
            body: r#"{"domain":"blog.exemplo.com"}"#.into(),
        }]
    );
}

#[test]
fn domain_unset_deletes_without_a_body() {
    let daemon = FakeDaemon::start(vec![(200, APP)]);
    let output = daemon.run(&["--json", "domain", "unset", "blog"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let value: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(value["name"], "blog");
    let seen = daemon.finish();
    assert_eq!(seen[0].method, "DELETE");
    assert_eq!(seen[0].path, "/v1/apps/blog/domain");
    assert!(seen[0].body.is_empty());
}

#[test]
fn db_provision_posts_and_prints_the_database() {
    let daemon = FakeDaemon::start(vec![(201, DATABASE)]);
    let output = daemon.run(&["db", "provision", "blog"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("banco: blog"), "{text}");
    assert!(text.contains("tamanho: 8,0 MB"), "{text}");
    assert!(text.contains("último backup: b1"), "{text}");
    let seen = daemon.finish();
    assert_eq!(
        (seen[0].method.as_str(), seen[0].path.as_str()),
        ("POST", "/v1/apps/blog/database")
    );
}

#[test]
fn db_show_reads_the_database_as_json() {
    let daemon = FakeDaemon::start(vec![(200, DATABASE)]);
    let output = daemon.run(&["--json", "db", "show", "blog"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let value: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(value["role"], "blog");
    assert_eq!(value["last_backup"]["id"], "b1");
    assert_eq!(daemon.finish()[0].method, "GET");
}

#[test]
fn db_backup_posts_to_the_backups_route() {
    let daemon = FakeDaemon::start(vec![(201, BACKUP)]);
    let output = daemon.run(&["db", "backup", "blog"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains("backup b2 (manual, 4 KB)"));
    let seen = daemon.finish();
    assert_eq!(
        (seen[0].method.as_str(), seen[0].path.as_str()),
        ("POST", "/v1/apps/blog/database/backups")
    );
}

#[test]
fn db_backups_lists_a_table_and_says_so_when_empty() {
    let daemon = FakeDaemon::start(vec![(200, BACKUP_LIST)]);
    let output = daemon.run(&["db", "backups", "blog"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.starts_with("ID  TIPO    TAMANHO  CRIADO EM"), "{text}");
    assert!(text.contains("b2  manual  4 KB"), "{text}");
    daemon.finish();

    let daemon = FakeDaemon::start(vec![(200, r#"{"backups":[]}"#)]);
    let output = daemon.run(&["db", "backups", "blog"]);
    assert_eq!(stdout(&output).trim(), "nenhum backup");
    daemon.finish();
}

#[test]
fn db_restore_sends_backup_and_confirm() {
    let body = r#"{"restored_backup":"b1","safety_backup":"s1","healthy":true}"#;
    let daemon = FakeDaemon::start(vec![(200, body)]);
    let output = daemon.run(&["db", "restore", "blog", "b1", "--confirm", "blog"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("restaurado: b1"), "{text}");
    assert!(text.contains("backup de segurança: s1"), "{text}");
    assert!(text.contains("saúde: ok"), "{text}");
    let seen = daemon.finish();
    assert_eq!(seen[0].path, "/v1/apps/blog/database/restore");
    assert_eq!(seen[0].body, r#"{"backup":"b1","confirm":"blog"}"#);
}

#[test]
fn db_restore_without_a_matching_confirm_never_reaches_the_daemon() {
    for extra in [&[][..], &["--confirm", "outra"][..]] {
        let daemon = FakeDaemon::start(Vec::new());
        let mut args = vec!["db", "restore", "blog", "b1"];
        args.extend_from_slice(extra);
        let output = daemon.run(&args);
        assert_eq!(output.status.code(), Some(EXIT_CONFIRMATION_REFUSED));
        assert!(
            stderr(&output).contains("--confirm blog"),
            "{}",
            stderr(&output)
        );
        assert!(daemon.finish().is_empty());
    }
}

#[test]
fn json_refusal_carries_the_stable_code() {
    let daemon = FakeDaemon::start(Vec::new());
    let output = daemon.run(&["--json", "db", "restore", "blog", "b1"]);
    assert_eq!(output.status.code(), Some(EXIT_CONFIRMATION_REFUSED));
    let value: serde_json::Value = serde_json::from_str(&stderr(&output)).unwrap();
    assert_eq!(value["error"]["code"], "confirmation_refused");
    assert_eq!(value["error"]["exit_code"], EXIT_CONFIRMATION_REFUSED);
    daemon.finish();
}

#[test]
fn server_errors_keep_the_exit_code_of_their_code() {
    let daemon = FakeDaemon::start(vec![(
        404,
        r#"{"code":"not_found","message":"app não encontrado"}"#,
    )]);
    let output = daemon.run(&["db", "show", "fantasma"]);
    assert_eq!(output.status.code(), Some(EXIT_NOT_FOUND));
    assert!(stderr(&output).contains("app não encontrado"));
    daemon.finish();
}

#[test]
fn without_a_daemon_the_exit_code_is_unreachable() {
    let output = Command::new(env!("CARGO_BIN_EXE_hephaestus"))
        .args(["--socket", "/nonexistent/hph.sock", "db", "show", "blog"])
        .output()
        .expect("run hephaestus");
    assert_eq!(output.status.code(), Some(EXIT_UNREACHABLE));
}

const HEADERS: &str = r#"{"headers":[
{"host":"media.exemplo.com","name":"access-control-allow-origin","value":"*"},
{"host":"media.exemplo.com","name":"cache-control","value":null}]}"#;

#[test]
fn domain_header_set_puts_host_name_and_value() {
    let daemon = FakeDaemon::start(vec![(200, HEADERS)]);
    let output = daemon.run(&[
        "domain",
        "header",
        "set",
        "blog",
        "media.exemplo.com",
        "Access-Control-Allow-Origin",
        "*",
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains("access-control-allow-origin"));
    assert_eq!(
        daemon.finish(),
        [Seen {
            method: "PUT".into(),
            path: "/v1/apps/blog/headers".into(),
            body:
                r#"{"host":"media.exemplo.com","name":"Access-Control-Allow-Origin","value":"*"}"#
                    .into(),
        }]
    );
}

#[test]
fn domain_header_strip_sends_no_value() {
    let daemon = FakeDaemon::start(vec![(200, HEADERS)]);
    let output = daemon.run(&[
        "domain",
        "header",
        "strip",
        "blog",
        "media.exemplo.com",
        "Cache-Control",
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    let seen = daemon.finish();
    let body: serde_json::Value = serde_json::from_str(&seen[0].body).unwrap();
    assert_eq!(body["name"], "Cache-Control");
    assert!(body["value"].is_null());
}

#[test]
fn domain_header_unset_deletes_the_rule_by_path() {
    let daemon = FakeDaemon::start(vec![(200, HEADERS)]);
    let output = daemon.run(&[
        "domain",
        "header",
        "unset",
        "blog",
        "media.exemplo.com",
        "Cache-Control",
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    let seen = daemon.finish();
    assert_eq!(seen[0].method, "DELETE");
    assert_eq!(
        seen[0].path,
        "/v1/apps/blog/headers/media.exemplo.com/Cache-Control"
    );
}

#[test]
fn domain_header_list_prints_a_table_and_marks_stripped_headers() {
    let daemon = FakeDaemon::start(vec![(200, HEADERS)]);
    let output = daemon.run(&["domain", "header", "list", "blog"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.starts_with("HOST"), "{text}");
    assert!(text.contains("(removido da resposta)"), "{text}");
    assert_eq!(daemon.finish()[0].method, "GET");
}

#[test]
fn a_refused_header_exits_with_the_invalid_request_code() {
    const EXIT_INVALID_REQUEST: i32 = 4;
    let body = r#"{"code":"header_not_allowed","message":"cabeçalho fora da lista"}"#;
    let daemon = FakeDaemon::start(vec![(400, body)]);
    let output = daemon.run(&[
        "--json",
        "domain",
        "header",
        "set",
        "blog",
        "media.exemplo.com",
        "Set-Cookie",
        "x=1",
    ]);
    assert_eq!(output.status.code(), Some(EXIT_INVALID_REQUEST));
    let value: serde_json::Value = serde_json::from_str(&stderr(&output)).unwrap();
    assert_eq!(value["error"]["code"], "header_not_allowed");
    daemon.finish();
}
