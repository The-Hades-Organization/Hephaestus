//! Testes dos scripts de `tools/migracao`: rodam o bash de verdade com `ss`, `docker` e companhia
//! trocados por dublês no `PATH`. Não tocam a máquina (nada de systemd, Docker ou rede).

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

fn tools_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/migracao")
}

/// Pasta temporária com os dublês de comando; apagada no fim.
struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "hph-migracao-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("bin")).unwrap();
        Self { root }
    }

    fn stub(&self, name: &str, body: &str) {
        let path = self.root.join("bin").join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// `ss` que responde `output` para qualquer consulta de porta.
    fn ss_prints(&self, output: &str) {
        self.stub("ss", &format!("cat <<'EOF'\n{output}\nEOF"));
    }

    /// `ss` que só mostra escuta em `port`; as outras portas ficam livres.
    fn ss_listening_on(&self, port: u16, output: &str) {
        self.stub(
            "ss",
            &format!("case \"$*\" in *':{port}'*) cat <<'EOF'\n{output}\nEOF\n;; esac"),
        );
    }

    fn bash(&self, script: &str, envs: &[(&str, &str)]) -> Output {
        let path = format!("{}:/usr/bin:/bin", self.root.join("bin").display());
        Command::new("bash")
            .args(["-c", script])
            .env_clear()
            .env("PATH", path)
            .env("WORK_DIR", self.root.join("work"))
            .envs(envs.iter().copied())
            .output()
            .unwrap()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).ok();
    }
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn listening(name: &str, pid: u32) -> String {
    format!("LISTEN 0 4096 0.0.0.0:3099 0.0.0.0:* users:((\"{name}\",pid={pid},fd=7))")
}

#[test]
fn caddy_base_serves_only_on_443_so_caddy_creates_the_http_redirect() {
    let json = fs::read_to_string(tools_dir().join("caddy-base.json")).unwrap();
    let config: serde_json::Value = serde_json::from_str(&json).unwrap();
    let listen = &config["apps"]["http"]["servers"]["srv0"]["listen"];
    assert_eq!(listen, &serde_json::json!([":443"]), "{json}");
    assert!(
        !json.contains(":80"),
        "a :80 faria o Caddy servir HTTP puro"
    );
}

#[test]
fn port_owners_of_a_free_port_is_empty_and_succeeds_under_strict_mode() {
    let sb = Sandbox::new();
    sb.ss_prints("");
    let lib = tools_dir().join("lib.sh");
    let out = sb.bash(
        &format!("source {}; port_owners 2019; echo rc=$?", lib.display()),
        &[],
    );
    assert_eq!(text(&out), "rc=0\n");
}

#[test]
fn port_owners_names_each_listener_once() {
    let sb = Sandbox::new();
    sb.ss_prints(&format!(
        "{}\n{}\n{}",
        listening("nginx", 10),
        listening("nginx", 11),
        listening("caddy", 12)
    ));
    let lib = tools_dir().join("lib.sh");
    let out = sb.bash(&format!("source {}; port_owners 443", lib.display()), &[]);
    assert_eq!(text(&out), "caddy\nnginx\n");
}

fn preflight_sandbox() -> Sandbox {
    let sb = Sandbox::new();
    sb.stub("df", "printf 'Filesystem 1M-blocks Used Available Use%% Mounted\\n/dev/x 9999 1 9000 1%% /var\\n'");
    sb.stub("free", "printf '              total used free shared buff/cache available\\nMem: 1000 400 100 0 500 600\\n'");
    for tool in ["docker", "caddy", "rsync", "curl", "tar", "sha256sum"] {
        sb.stub(tool, "exit 0");
    }
    sb.stub("hephaestus", "echo hephaestus 0.0.0");
    fs::create_dir_all(sb.root.join("compose/files")).unwrap();
    fs::write(sb.root.join("compose/.env"), "").unwrap();
    sb
}

fn run_preflight(sb: &Sandbox) -> Output {
    let script = tools_dir().join("00-preflight.sh");
    let compose = sb.root.join("compose");
    sb.bash(
        &format!("bash {}", script.display()),
        &[("COMPOSE_DIR", compose.to_str().unwrap())],
    )
}

#[test]
fn preflight_with_free_ports_reaches_the_end_instead_of_dying_silently() {
    let sb = preflight_sandbox();
    sb.ss_prints("");
    let out = run_preflight(&sb);
    let log = text(&out);
    assert!(out.status.success(), "{log}");
    assert!(log.contains("porta 2019: livre"), "{log}");
    assert!(log.contains("preflight completo: sem bloqueio"), "{log}");
}

#[test]
fn preflight_fails_loudly_when_another_process_holds_the_caddy_admin_port() {
    let sb = preflight_sandbox();
    sb.ss_listening_on(2019, &listening("caddy", 20));
    let out = run_preflight(&sb);
    let log = text(&out);
    assert!(!out.status.success(), "{log}");
    assert!(log.contains("porta 2019 usada por: caddy"), "{log}");
}

#[test]
fn app_step_refuses_a_port_still_held_by_the_old_container() {
    let sb = Sandbox::new();
    for tool in ["docker", "hephaestus"] {
        sb.stub(tool, "exit 0");
    }
    sb.ss_listening_on(3099, &listening("docker-proxy", 4242));
    let proc = sb.root.join("proc/4242");
    fs::create_dir_all(&proc).unwrap();
    fs::write(proc.join("cgroup"), "0::/system.slice/docker-abc.scope\n").unwrap();
    let script = tools_dir().join("30-app.sh");
    let out = sb.bash(
        &format!("bash {}", script.display()),
        &[("PROC_DIR", sb.root.join("proc").to_str().unwrap())],
    );
    let log = text(&out);
    assert!(!out.status.success(), "{log}");
    assert!(log.contains("porta 3099 está ocupada"), "{log}");
    assert!(log.contains("docker-proxy"), "{log}");
    assert!(log.contains("pare o container antigo"), "{log}");
}

#[test]
fn port_held_by_the_apps_own_unit_is_not_foreign() {
    let sb = Sandbox::new();
    sb.ss_listening_on(3099, &listening("notebook", 300));
    let proc = sb.root.join("proc/300");
    fs::create_dir_all(&proc).unwrap();
    fs::write(
        proc.join("cgroup"),
        "0::/system.slice/hephaestus-notebook.service\n",
    )
    .unwrap();
    let lib = tools_dir().join("lib.sh");
    let out = sb.bash(
        &format!(
            "source {}; port_pids_outside_unit 3099 hephaestus-notebook.service; echo rc=$?",
            lib.display()
        ),
        &[("PROC_DIR", sb.root.join("proc").to_str().unwrap())],
    );
    assert_eq!(text(&out), "rc=0\n");
}
