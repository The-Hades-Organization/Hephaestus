//! Version and language of the real binary.

use std::process::{Command, Output};

fn run(args: &[&str], variable: Option<&str>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hephaestus"));
    command.args(args).env_remove("HEPHAESTUS_LANG");
    if let Some(value) = variable {
        command.env("HEPHAESTUS_LANG", value);
    }
    command.output().expect("run hephaestus")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn the_version_comes_from_the_flag_and_from_the_command() {
    let expected = format!("hephaestus {}\n", env!("CARGO_PKG_VERSION"));
    for args in [["--version"], ["-V"], ["version"]] {
        let output = run(&args, None);
        assert!(output.status.success(), "{args:?}");
        assert_eq!(stdout(&output), expected, "{args:?}");
    }
}

#[test]
fn the_help_is_in_english_unless_portuguese_is_chosen() {
    assert!(stdout(&run(&["--help"], None)).contains("Audit trail"));
    for output in [
        run(&["--lang", "pt-BR", "--help"], None),
        run(&["--help"], Some("pt-BR")),
    ] {
        assert!(stdout(&output).contains("Trilha de auditoria"));
    }
}

#[test]
fn errors_follow_the_language_and_keep_the_code() {
    let args = ["--socket", "/nonexistent/api.sock", "status"];
    let english = run(&args, None);
    let portuguese = run(&args, Some("pt-BR"));
    assert_eq!(english.status.code(), portuguese.status.code());
    assert!(String::from_utf8_lossy(&english.stderr).starts_with("error: "));
    assert!(String::from_utf8_lossy(&portuguese.stderr).starts_with("erro: "));
}
