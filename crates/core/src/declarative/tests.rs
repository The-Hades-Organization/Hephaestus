use std::collections::{BTreeMap, BTreeSet};

use hephaestus_api::{ChangeAction, DeployOption, DeployStrategy};

use super::{AppState, GithubSpec, Spec, Target, diff, env_warnings, export, plan_report};
use crate::app::{AppName, Domain};

const FULL: &str = r#"
version = 1

[app]
name = "vps-a"
port = 3099
memory_max_mb = 256
cpu_quota_percent = 100
workdir_data = true
instances = 2

[deploy]
strategy = "blue_green"
drain_secs = 10
health_url = "http://127.0.0.1:3099/health"

[github]
repo = "acme/vps-a"
asset_pattern = "vps-a-{tag}-{arch}"

[database]
provision = true

[env]
expect = ["SESSION_SECRET", "DATABASE_URL"]

[domains]
primary = "vps-a.example.com"
aliases = ["www.vps-a.example.com"]

[domains.headers."vps-a.example.com"]
x-frame-options = "DENY"
cache-control = false
"#;

fn domain(text: &str) -> Domain {
    Domain::parse(text).unwrap()
}

fn state() -> AppState {
    AppState {
        name: AppName::parse("vps-a").unwrap(),
        port: 3099,
        memory_max_mb: 256,
        cpu_quota_percent: 100,
        workdir_data: true,
        instances: 2,
        strategy: DeployStrategy::BlueGreen,
        strategy_chosen: false,
        drain_secs: 10,
        health_url: Some("http://127.0.0.1:3099/health".to_string()),
        github: Some(GithubSpec {
            repo: "acme/vps-a".to_string(),
            asset_pattern: "vps-a-{tag}-{arch}".to_string(),
            checksums_name: Some("SHA256SUMS".to_string()),
        }),
        database: true,
        env_names: Some(["DATABASE_URL", "SESSION_SECRET"].map(String::from).into()),
        domain: Some(domain("vps-a.example.com")),
        aliases: BTreeSet::from([domain("www.vps-a.example.com")]),
        headers: BTreeMap::from([(
            domain("vps-a.example.com"),
            BTreeMap::from([
                ("x-frame-options".to_string(), Some("DENY".to_string())),
                ("cache-control".to_string(), None),
            ]),
        )]),
    }
}

fn actions(spec: &Spec, state: Option<&AppState>) -> Vec<(String, ChangeAction)> {
    diff(spec, state)
        .unwrap()
        .into_iter()
        .map(|c| (c.view.field, c.view.action))
        .collect()
}

#[test]
fn full_file_parses_every_section() {
    let spec = Spec::parse(FULL).unwrap();
    assert_eq!(spec.name.as_str(), "vps-a");
    assert_eq!(spec.instances, Some(2));
    assert_eq!(spec.strategy, Some(DeployStrategy::BlueGreen));
    assert_eq!(spec.database, Some(true));
    assert_eq!(spec.env_expected.unwrap().len(), 2);
    let headers = spec.headers.unwrap();
    let rules = &headers[&domain("vps-a.example.com")];
    assert_eq!(rules["cache-control"], None);
}

#[test]
fn absent_fields_are_unmanaged() {
    let spec = Spec::parse("version = 1\n[app]\nname = \"vps-a\"\n").unwrap();
    assert_eq!(spec.port, None);
    assert_eq!(spec.instances, None);
    assert_eq!(spec.domain, None);
    assert_eq!(spec.headers, None);
    let rows = actions(&spec, Some(&state()));
    assert_eq!(rows, vec![("app".to_string(), ChangeAction::Unchanged)]);
}

#[test]
fn bad_port_reports_line_and_field() {
    let text = "version = 1\n[app]\nname = \"vps-a\"\nport = 70000\n";
    let error = Spec::parse(text).unwrap_err();
    assert_eq!(error.line, 4);
    assert_eq!(error.field.as_deref(), Some("app.port"));
}

#[test]
fn unknown_field_is_an_error_with_a_line() {
    let text = "version = 1\n[app]\nname = \"vps-a\"\nportt = 1\n";
    let error = Spec::parse(text).unwrap_err();
    assert_eq!(error.line, 4);
    assert!(error.message.contains("portt"));
}

#[test]
fn unsupported_version_is_refused() {
    let error = Spec::parse("version = 2\n[app]\nname = \"vps-a\"\n").unwrap_err();
    assert_eq!(error.field.as_deref(), Some("version"));
    assert_eq!(error.line, 1);
}

#[test]
fn drain_has_the_limit_of_the_deploy_options() {
    assert_eq!(crate::deploy::overrides::MAX_DRAIN_SECS, 300);
    assert!(Spec::parse(&FULL.replace("drain_secs = 10", "drain_secs = 300")).is_ok());
    let error = Spec::parse(&FULL.replace("drain_secs = 10", "drain_secs = 301")).unwrap_err();
    assert_eq!(error.field.as_deref(), Some("deploy.drain_secs"));
}

#[test]
fn header_outside_the_allowed_list_is_refused() {
    let text = "version = 1\n[app]\nname = \"vps-a\"\n[domains]\nprimary = \"a.example.com\"\n\
                [domains.headers.\"a.example.com\"]\nset-cookie = \"x=1\"\n";
    let error = Spec::parse(text).unwrap_err();
    assert_eq!(
        error.field.as_deref(),
        Some("domains.headers.a.example.com.set-cookie")
    );
}

#[test]
fn header_for_a_host_the_file_does_not_declare_is_refused() {
    let text = "version = 1\n[app]\nname = \"vps-a\"\n[domains]\nprimary = \"a.example.com\"\n\
                [domains.headers.\"b.example.com\"]\ncache-control = \"no-store\"\n";
    assert!(Spec::parse(text).is_err());
}

#[test]
fn env_expect_takes_names_only() {
    let text = "version = 1\n[app]\nname = \"vps-a\"\n[env]\nexpect = [\"A=1\"]\n";
    let error = Spec::parse(text).unwrap_err();
    assert_eq!(error.field.as_deref(), Some("env.expect"));
}

#[test]
fn oversized_file_is_refused_before_parsing() {
    let text = format!("version = 1\n# {}\n", "x".repeat(super::MAX_SPEC_BYTES));
    assert!(Spec::parse(&text).is_err());
}

#[test]
fn export_then_plan_is_no_change() {
    let state = state();
    let spec = Spec::parse(&export(&state)).unwrap();
    let rows = diff(&spec, Some(&state)).unwrap();
    assert!(
        rows.iter()
            .all(|c| c.view.action == ChangeAction::Unchanged),
        "{rows:?}"
    );
    let report = plan_report(&spec, Some(&state), &rows, String::new());
    assert!(!report.has_changes());
    assert!(report.warnings.is_empty());
}

#[test]
fn export_without_domain_or_github_still_round_trips() {
    let mut state = state();
    state.domain = None;
    state.aliases.clear();
    state.headers.clear();
    state.github = None;
    state.health_url = None;
    state.database = false;
    state.instances = 1;
    let spec = Spec::parse(&export(&state)).unwrap();
    let rows = diff(&spec, Some(&state)).unwrap();
    assert!(
        rows.iter()
            .all(|c| c.view.action == ChangeAction::Unchanged),
        "{rows:?}"
    );
}

#[test]
fn export_keeps_aliases_and_headers_of_an_app_without_primary_domain() {
    let mut state = state();
    state.domain = None;
    // The daemon prunes the headers to the declared hosts (`replace_hosts`): without the primary,
    // only the rules on the alias are left.
    let rules = state.headers.remove(&domain("vps-a.example.com")).unwrap();
    state.headers.insert(domain("www.vps-a.example.com"), rules);
    let text = export(&state);
    assert!(text.contains("www.vps-a.example.com"), "{text}");
    assert!(text.contains("[domains.headers."), "{text}");
    let spec = Spec::parse(&text).unwrap();
    let rows = diff(&spec, Some(&state)).unwrap();
    assert!(
        rows.iter()
            .all(|c| c.view.action == ChangeAction::Unchanged),
        "{rows:?}"
    );
}

#[test]
fn export_says_when_env_names_were_left_out() {
    let mut state = state();
    state.env_names = None;
    let text = export(&state);
    assert!(text.contains("# [env] left out"), "{text}");
    assert!(Spec::parse(&text).is_ok());
}

#[test]
fn export_quotes_header_names_outside_the_bare_key_alphabet() {
    assert_eq!(super::export::key("x-frame_1"), "x-frame_1");
    assert_eq!(super::export::key("a.b c"), "\"a.b c\"");
}

#[test]
fn missing_app_is_created_and_needs_the_creation_fields() {
    let spec = Spec::parse(FULL).unwrap();
    let rows = actions(&spec, None);
    assert_eq!(rows[0], ("app".to_string(), ChangeAction::Create));
    let bare = Spec::parse("version = 1\n[app]\nname = \"vps-a\"\n").unwrap();
    let error = diff(&bare, None).unwrap_err();
    assert!(error.to_string().contains("app.port"));
}

#[test]
fn reducing_instances_and_dropping_a_domain_are_removals() {
    let mut current = state();
    current.instances = 3;
    current.aliases.insert(domain("old.example.com"));
    let spec = Spec::parse(FULL).unwrap();
    let rows = diff(&spec, Some(&current)).unwrap();
    let removals: Vec<&str> = rows
        .iter()
        .filter(|c| c.view.action == ChangeAction::Remove)
        .map(|c| c.view.field.as_str())
        .collect();
    assert_eq!(
        removals,
        ["app.instances", "domains.aliases.old.example.com"]
    );
    let report = plan_report(&spec, Some(&current), &rows, String::new());
    assert_eq!(report.removals, 2);
}

#[test]
fn changing_the_primary_domain_counts_as_taking_the_old_one_offline() {
    let mut current = state();
    current.domain = Some(domain("antigo.example.com"));
    let spec = Spec::parse(FULL).unwrap();
    let rows = diff(&spec, Some(&current)).unwrap();
    let report = plan_report(&spec, Some(&current), &rows, String::new());
    assert_eq!(report.removals, 1);
}

#[test]
fn listed_host_headers_are_exhaustive() {
    let mut current = state();
    current
        .headers
        .get_mut(&domain("vps-a.example.com"))
        .unwrap()
        .insert(
            "referrer-policy".to_string(),
            Some("no-referrer".to_string()),
        );
    let spec = Spec::parse(FULL).unwrap();
    let rows = diff(&spec, Some(&current)).unwrap();
    let removed = rows
        .iter()
        .find(|c| c.view.action == ChangeAction::Remove)
        .unwrap();
    assert_eq!(
        removed.view.field,
        "domains.headers.vps-a.example.com.referrer-policy"
    );
    assert!(matches!(removed.target, Target::HeaderUnset { .. }));
}

#[test]
fn changed_header_value_shows_from_and_to() {
    let mut current = state();
    current
        .headers
        .get_mut(&domain("vps-a.example.com"))
        .unwrap()
        .insert(
            "x-frame-options".to_string(),
            Some("SAMEORIGIN".to_string()),
        );
    let rows = diff(&Spec::parse(FULL).unwrap(), Some(&current)).unwrap();
    let row = rows
        .iter()
        .find(|c| c.view.field.ends_with("x-frame-options"))
        .unwrap();
    assert_eq!(row.view.action, ChangeAction::Change);
    assert_eq!(row.view.from.as_deref(), Some("SAMEORIGIN"));
    assert_eq!(row.view.to.as_deref(), Some("DENY"));
}

#[test]
fn deploy_option_fields_are_applied_through_option_targets() {
    let mut current = state();
    current.drain_secs = 30;
    current.health_url = None;
    let spec = Spec::parse(FULL).unwrap();
    let rows = diff(&spec, Some(&current)).unwrap();
    let options: Vec<(&str, Target)> = rows
        .iter()
        .filter(|c| {
            matches!(c.target, Target::Options(_)) && c.view.action != ChangeAction::Unchanged
        })
        .map(|c| (c.view.field.as_str(), c.target.clone()))
        .collect();
    assert_eq!(
        options,
        [
            (
                "deploy.drain_secs",
                Target::Options(DeployOption::DrainSecs)
            ),
            (
                "deploy.health_url",
                Target::Options(DeployOption::HealthUrl)
            ),
        ]
    );
    assert!(rows.iter().all(|c| c.view.applicable));
    let report = plan_report(&spec, Some(&current), &rows, String::new());
    assert_eq!((report.pending, report.not_applicable), (2, 0));
}

#[test]
fn memory_and_cpu_of_an_existing_app_go_through_the_limits_target() {
    let mut current = state();
    current.memory_max_mb = 128;
    let spec = Spec::parse(FULL).unwrap();
    let rows = diff(&spec, Some(&current)).unwrap();
    let row = rows
        .iter()
        .find(|c| c.view.field == "app.memory_max_mb")
        .unwrap();
    assert_eq!(row.view.action, ChangeAction::Change);
    assert!(row.view.applicable);
    assert_eq!(row.target, Target::Limits);
}

#[test]
fn missing_env_names_become_warnings_not_changes() {
    let mut current = state();
    current.env_names.as_mut().unwrap().remove("SESSION_SECRET");
    let spec = Spec::parse(FULL).unwrap();
    let warnings = env_warnings(&spec, Some(&current));
    assert_eq!(
        warnings,
        ["env variable declared and missing: SESSION_SECRET"]
    );
    assert!(
        diff(&spec, Some(&current))
            .unwrap()
            .iter()
            .all(|c| !c.view.action.is_pending())
    );
}

#[test]
fn changing_strategy_targets_the_strategy_operation() {
    let mut current = state();
    current.strategy = DeployStrategy::Restart;
    let rows = diff(&Spec::parse(FULL).unwrap(), Some(&current)).unwrap();
    let row = rows
        .iter()
        .find(|c| c.view.field == "deploy.strategy")
        .unwrap();
    assert_eq!(row.target, Target::Strategy(DeployStrategy::BlueGreen));
    assert_eq!(row.view.from.as_deref(), Some("restart"));
}
