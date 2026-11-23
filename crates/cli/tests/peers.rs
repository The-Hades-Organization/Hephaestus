//! `peers list`, `peers status` e `--host` de ponta a ponta: o binário real contra um config
//! temporário. Nenhum par real: o par em loopback não tem ninguém escutando.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

const EXIT_USAGE: i32 = 2;
const EXIT_UNREACHABLE: i32 = 3;

static NEXT_DIR: AtomicU32 = AtomicU32::new(0);

struct Workdir(PathBuf);

impl Workdir {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "hph-cli-peers-{}-{}",
            std::process::id(),
            NEXT_DIR.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).expect("dir");
        Self(dir)
    }

    /// Config com um par `oracle` em loopback sem ninguém escutando, e o token 0600.
    fn config_with_dead_peer(&self) -> PathBuf {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let url = format!("http://{}", listener.local_addr().expect("addr"));
        drop(listener);
        let token = self.0.join("oracle.token");
        std::fs::write(&token, "segredo-do-par\n").expect("token");
        std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o600)).expect("modo");
        let config = self.0.join("config.toml");
        std::fs::write(
            &config,
            format!(
                "[[peers]]\nname = \"oracle\"\nurl = \"{url}\"\ntoken_file = \"{}\"\ntimeout_secs = 1\n",
                token.display()
            ),
        )
        .expect("config");
        config
    }

    fn run(&self, config: &PathBuf, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_hephaestus"))
            .arg("--socket")
            .arg(self.0.join("sem-daemon.sock"))
            .arg("--peers-config")
            .arg(config)
            .args(args)
            .output()
            .expect("run hephaestus")
    }
}

impl Drop for Workdir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

#[test]
fn peers_list_prints_name_and_url_and_never_the_token() {
    let work = Workdir::new();
    let config = work.config_with_dead_peer();
    let output = work.run(&config, &["--json", "peers", "list"]);
    assert_eq!(output.status.code(), Some(0));
    let text = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value = serde_json::from_str(text.trim()).expect("json");
    assert_eq!(parsed["peers"][0]["name"], "oracle");
    assert!(!text.contains("segredo-do-par"));
}

#[test]
fn peers_status_exits_unreachable_when_a_peer_is_down() {
    let work = Workdir::new();
    let config = work.config_with_dead_peer();
    let output = work.run(&config, &["--json", "peers", "status"]);
    assert_eq!(output.status.code(), Some(EXIT_UNREACHABLE));
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("\"reachable\":false"), "{text}");
}

#[test]
fn host_naming_an_unknown_peer_is_a_usage_error() {
    let work = Workdir::new();
    let config = work.config_with_dead_peer();
    let output = work.run(&config, &["--host", "nada", "apps", "list"]);
    assert_eq!(output.status.code(), Some(EXIT_USAGE));
}
