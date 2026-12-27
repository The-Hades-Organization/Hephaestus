//! `plan`, `apply` and `export` end to end: the real binary against a fake daemon on the unix socket, which
//! records the request and returns the agreed response.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::JoinHandle;

const EXIT_FILE: i32 = 1;
const EXIT_PLAN_DIFFERS: i32 = 17;
const EXIT_APPLY_SKIPPED: i32 = 18;
const EXIT_APPLY_INCOMPLETE: i32 = 16;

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
    /// Serves one connection per response in `replies`, in order, and returns what it saw.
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

const TOML: &str = "version = 1\n[app]\nname = \"blog\"\ninstances = 2\n";

const PLAN_SAME: &str = r#"{"version":1,"app":"blog","app_exists":true,"file_sha256":"ab",
"changes":[{"field":"app.instances","action":"unchanged","from":"2","to":"2","applicable":true}],
"pending":0,"not_applicable":0,"removals":0,"warnings":[]}"#;
const PLAN_DIFF: &str = r#"{"version":1,"app":"blog","app_exists":true,"file_sha256":"ab",
"changes":[{"field":"app.instances","action":"change","from":"1","to":"2","applicable":true}],
"pending":1,"not_applicable":0,"removals":0,"warnings":[]}"#;
const APPLY_FAILED: &str = r#"{"plan":{"version":1,"app":"blog","app_exists":true,
"file_sha256":"ab","changes":[{"field":"app.instances","action":"change","from":"1","to":"2",
"applicable":true}],"pending":1,"not_applicable":0,"removals":0,"warnings":[]},
"steps":[{"field":"app.instances","status":"failed","detail":"limit: sem memória"}],
"complete":false}"#;
const APPLY_SKIPPED: &str = r#"{"plan":{"version":1,"app":"blog","app_exists":true,
"file_sha256":"ab","changes":[{"field":"app.port","action":"change","from":"8080","to":"9090",
"applicable":false,"note":"só na criação"}],"pending":0,"not_applicable":1,"removals":0,
"warnings":[]},"steps":[{"field":"app.port","status":"skipped","detail":"só na criação"}],
"complete":false}"#;
const APPLY_DONE: &str = r#"{"plan":{"version":1,"app":"blog","app_exists":true,
"file_sha256":"ab","changes":[],"pending":0,"not_applicable":0,"removals":0,"warnings":[]},
"steps":[],"complete":true}"#;

fn config_file(name: &str, text: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "hph-cli-decl-{}-{}-{name}.toml",
        std::process::id(),
        NEXT_SOCKET.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&path, text).expect("write config");
    path
}

#[test]
fn plan_without_differences_exits_zero_and_posts_the_text() {
    let file = config_file("same", TOML);
    let daemon = FakeDaemon::start(vec![(200, PLAN_SAME)]);
    let output = daemon.run(&["plan", file.to_str().expect("path")]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        daemon.finish(),
        [Seen {
            method: "POST".into(),
            path: "/v1/declarative/plan".into(),
            body: TOML.into(),
        }]
    );
    let _ = std::fs::remove_file(file);
}

#[test]
fn plan_with_differences_exits_seventeen_and_prints_the_diff() {
    let file = config_file("diff", TOML);
    let daemon = FakeDaemon::start(vec![(200, PLAN_DIFF)]);
    let output = daemon.run(&["plan", file.to_str().expect("path")]);
    assert_eq!(output.status.code(), Some(EXIT_PLAN_DIFFERS));
    assert!(stdout(&output).contains("app.instances"));
    assert!(stderr(&output).is_empty(), "{}", stderr(&output));
    daemon.finish();
    let _ = std::fs::remove_file(file);
}

#[test]
fn plan_with_a_missing_file_exits_one_without_calling_the_daemon() {
    let daemon = FakeDaemon::start(vec![]);
    let output = daemon.run(&["plan", "/nao/existe/hephaestus.toml"]);
    assert_eq!(output.status.code(), Some(EXIT_FILE));
    assert!(stderr(&output).contains("could not open"));
    assert!(daemon.finish().is_empty());
}

#[test]
fn apply_confirms_only_with_yes() {
    let file = config_file("apply", TOML);
    let path = file.to_str().expect("path");
    let daemon = FakeDaemon::start(vec![(200, APPLY_DONE), (200, APPLY_DONE)]);
    assert!(daemon.run(&["apply", path]).status.success());
    assert!(daemon.run(&["apply", path, "--yes"]).status.success());
    let seen = daemon.finish();
    assert_eq!(seen[0].path, "/v1/declarative/apply");
    assert_eq!(seen[1].path, "/v1/declarative/apply?confirm=true");
    assert_eq!(seen[1].body, TOML);
    let _ = std::fs::remove_file(file);
}

#[test]
fn apply_exits_eighteen_when_a_field_was_skipped() {
    let file = config_file("skipped", TOML);
    let daemon = FakeDaemon::start(vec![(200, APPLY_SKIPPED)]);
    let output = daemon.run(&["apply", file.to_str().expect("path"), "--yes"]);
    assert_eq!(output.status.code(), Some(EXIT_APPLY_SKIPPED));
    assert!(stderr(&output).contains("skipped a field"));
    daemon.finish();
    let _ = std::fs::remove_file(file);
}

#[test]
fn apply_exits_sixteen_when_a_step_failed() {
    let file = config_file("failed", TOML);
    let daemon = FakeDaemon::start(vec![(200, APPLY_FAILED)]);
    let output = daemon.run(&["apply", file.to_str().expect("path"), "--yes"]);
    assert_eq!(output.status.code(), Some(EXIT_APPLY_INCOMPLETE));
    assert!(stderr(&output).contains("step that failed"));
    daemon.finish();
    let _ = std::fs::remove_file(file);
}

#[test]
fn export_prints_the_toml() {
    let daemon = FakeDaemon::start(vec![(200, r#"{"toml":"version = 1\n"}"#)]);
    let output = daemon.run(&["export", "blog"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output).trim_end(), "version = 1");
    assert_eq!(
        daemon.finish(),
        [Seen {
            method: "GET".into(),
            path: "/v1/apps/blog/export".into(),
            body: String::new(),
        }]
    );
}
