//! `plan`, `apply` and `export` of the declarative config over a real `Manager` (fake test services, Caddy
//! and database). The pure diff has its own tests in `declarative/tests.rs`.

use std::sync::Arc;

use hephaestus_api::{ApplyReport, ControlAction, GrantChange, StepStatus};
use sha2::{Digest, Sha256};

use super::github::NoReleaseSource;
use super::ops_tests::{Fixture, caller, fixture_full, operations, root, settings, trail};
use crate::authz::ROLE_READER;
use crate::error::CoreError;

fn fixture() -> Fixture {
    fixture_full(settings(), 8080, Arc::new(NoReleaseSource))
}

fn start_loja(fx: &Fixture) {
    fx.manager
        .control_app(&root(), "loja", ControlAction::Start)
        .unwrap();
}

fn apply(fx: &Fixture, text: &str, confirm: bool) -> Result<ApplyReport, CoreError> {
    fx.manager.apply_config(&root(), text, confirm)
}

fn status_of(report: &ApplyReport, status: StepStatus) -> usize {
    report
        .steps
        .iter()
        .filter(|step| step.status == status)
        .count()
}

fn give_reader(fx: &Fixture, subject: &str) {
    fx.manager
        .change_grants(
            &root(),
            &GrantChange::AssignRole {
                subject: subject.to_string(),
                role: ROLE_READER.to_string(),
            },
        )
        .unwrap();
}

const NEW_APP: &str = r#"
version = 1

[app]
name = "diario"
port = 8090
memory_max_mb = 128
cpu_quota_percent = 50
"#;

const LOJA_WITH_HEADER: &str = r#"
version = 1

[app]
name = "loja"

[domains]
primary = "loja.exemplo.com"

[domains.headers."loja.exemplo.com"]
x-frame-options = "DENY"
"#;

#[test]
fn given_a_new_app_when_applied_then_it_is_created_and_the_apply_is_audited() {
    let fx = fixture();
    let report = apply(&fx, NEW_APP, false).unwrap();
    assert!(report.complete, "{report:?}");
    assert!(!report.plan.app_exists);
    let view = fx.manager.get_app(&root(), "diario").unwrap();
    assert_eq!(view.name, "diario");
    let operations = operations(&fx);
    assert!(operations.contains(&"app.create".to_string()));
    assert!(operations.contains(&"declarative.apply".to_string()));
}

#[test]
fn given_a_running_app_when_the_file_asks_for_more_instances_then_it_scales_up() {
    let fx = fixture();
    start_loja(&fx);
    let text = "version = 1\n[app]\nname = \"loja\"\ninstances = 2\n";
    let report = apply(&fx, text, false).unwrap();
    assert!(report.complete, "{report:?}");
    assert_eq!(
        fx.manager.get_app(&root(), "loja").unwrap().instances.len(),
        2
    );
}

#[test]
fn given_a_domain_and_a_header_when_applied_then_both_are_set_in_order() {
    let fx = fixture();
    let report = apply(&fx, LOJA_WITH_HEADER, false).unwrap();
    assert!(report.complete, "{report:?}");
    let app = fx.manager.get_app(&root(), "loja").unwrap();
    assert_eq!(app.domain.as_deref(), Some("loja.exemplo.com"));
    let headers = fx.manager.list_headers(&root(), "loja").unwrap().headers;
    assert_eq!(headers.len(), 1);
    assert_eq!(headers[0].name, "x-frame-options");
    let fields: Vec<&str> = report.steps.iter().map(|s| s.field.as_str()).collect();
    let domain_at = fields.iter().position(|f| f.starts_with("domains.primary"));
    let header_at = fields.iter().position(|f| f.starts_with("domains.headers"));
    assert!(domain_at < header_at, "{fields:?}");
}

#[test]
fn given_a_removal_when_applied_without_confirm_then_it_is_refused_and_nothing_changes() {
    let fx = fixture();
    apply(&fx, LOJA_WITH_HEADER, false).unwrap();
    let removing = LOJA_WITH_HEADER.replace("x-frame-options = \"DENY\"\n", "");
    let refused = apply(&fx, &removing, false).unwrap_err();
    assert!(matches!(refused, CoreError::Invalid(_)), "{refused:?}");
    assert_eq!(
        fx.manager
            .list_headers(&root(), "loja")
            .unwrap()
            .headers
            .len(),
        1
    );
    let report = apply(&fx, &removing, true).unwrap();
    assert!(report.complete, "{report:?}");
    assert!(
        fx.manager
            .list_headers(&root(), "loja")
            .unwrap()
            .headers
            .is_empty()
    );
}

#[test]
fn given_a_failing_step_when_applied_then_it_stops_and_a_rerun_converges() {
    let fx = fixture();
    // Without PostgreSQL on the test host, provisioning the database fails; the domain comes later in the
    // order.
    let broken = format!("{LOJA_WITH_HEADER}\n[database]\nprovision = true\n");
    let report = apply(&fx, &broken, false).unwrap();
    assert!(!report.complete);
    assert_eq!(status_of(&report, StepStatus::Failed), 1);
    assert!(status_of(&report, StepStatus::Skipped) >= 1, "{report:?}");
    assert_eq!(
        fx.manager.get_app(&root(), "loja").unwrap().domain,
        None,
        "o passo depois da falha não pode ter rodado"
    );
    let converged = apply(&fx, LOJA_WITH_HEADER, false).unwrap();
    assert!(converged.complete, "{converged:?}");
    assert_eq!(
        fx.manager
            .get_app(&root(), "loja")
            .unwrap()
            .domain
            .as_deref(),
        Some("loja.exemplo.com")
    );
}

#[test]
fn given_an_apply_when_audited_then_the_record_has_the_file_hash_and_no_values() {
    let fx = fixture();
    apply(&fx, LOJA_WITH_HEADER, false).unwrap();
    let entry = trail(&fx)
        .into_iter()
        .find(|entry| entry.operation.as_deref() == Some("declarative.apply"))
        .unwrap();
    let params = entry.params.unwrap();
    let expected: String = Sha256::digest(LOJA_WITH_HEADER.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(params["file_sha256"], expected.as_str());
    assert_eq!(params["app"], "loja");
    assert!(!params.to_string().contains("DENY"), "{params}");
}

#[test]
fn given_a_plan_when_run_then_nothing_is_written_to_the_audit_trail() {
    let fx = fixture();
    let before = trail(&fx).len();
    let plan = fx.manager.plan_config(&root(), LOJA_WITH_HEADER).unwrap();
    assert!(plan.has_changes());
    assert_eq!(trail(&fx).len(), before);
    assert!(
        fx.manager
            .get_app(&root(), "loja")
            .unwrap()
            .domain
            .is_none()
    );
}

#[test]
fn given_an_exported_file_when_planned_then_there_is_no_change() {
    let fx = fixture();
    apply(&fx, LOJA_WITH_HEADER, false).unwrap();
    let exported = fx.manager.export_config(&root(), "loja").unwrap().toml;
    let plan = fx.manager.plan_config(&root(), &exported).unwrap();
    assert!(!plan.has_changes(), "{plan:?}\n{exported}");
}

#[test]
fn given_a_reader_without_app_env_when_planning_env_names_then_it_is_warned_not_checked() {
    let fx = fixture();
    give_reader(&fx, "panel:leitora");
    let text = "version = 1\n[app]\nname = \"loja\"\n[env]\nexpect = [\"SESSION_SECRET\"]\n";
    let plan = fx
        .manager
        .plan_config(&caller("panel:leitora"), text)
        .unwrap();
    assert_eq!(plan.warnings.len(), 1, "{plan:?}");
    assert!(plan.warnings[0].contains("app.env"), "{plan:?}");
}

#[test]
fn given_no_access_when_planning_then_a_hidden_app_looks_the_same_as_a_missing_one() {
    let fx = fixture();
    let plan = |name: &str| {
        let text = format!("version = 1\n[app]\nname = \"{name}\"\nport = 8099\n");
        fx.manager
            .plan_config(&caller("panel:estranho"), &text)
            .unwrap_err()
    };
    let (hidden, missing) = (plan("loja"), plan("nao-existe"));
    assert!(matches!(hidden, CoreError::NotFound), "{hidden:?}");
    assert!(matches!(missing, CoreError::NotFound), "{missing:?}");
}

#[test]
fn given_a_reader_when_applying_then_the_first_operation_is_denied() {
    let fx = fixture();
    give_reader(&fx, "panel:leitora");
    let report = fx
        .manager
        .apply_config(&caller("panel:leitora"), LOJA_WITH_HEADER, false)
        .unwrap();
    assert!(!report.complete);
    assert_eq!(status_of(&report, StepStatus::Failed), 1, "{report:?}");
    assert!(
        fx.manager
            .get_app(&root(), "loja")
            .unwrap()
            .domain
            .is_none()
    );
}

#[test]
fn given_a_malformed_file_when_planned_then_the_error_names_line_and_field() {
    let fx = fixture();
    let text = "version = 1\n[app]\nname = \"loja\"\nport = \"oito\"\n";
    let error = fx.manager.plan_config(&root(), text).unwrap_err();
    let CoreError::Invalid(message) = error else {
        panic!("esperava Invalid");
    };
    assert!(message.contains("line"), "{message}");
    assert!(message.contains("port"), "{message}");
}

const LOJA_WITH_LIMITS_AND_OPTIONS: &str = r#"
version = 1

[app]
name = "loja"
memory_max_mb = 192
cpu_quota_percent = 70

[deploy]
drain_secs = 7
health_url = "http://127.0.0.1:8080/saude"
"#;

#[test]
fn given_new_limits_and_options_when_applied_then_both_are_stored_and_audited() {
    let fx = fixture();
    let report = apply(&fx, LOJA_WITH_LIMITS_AND_OPTIONS, false).unwrap();
    assert!(report.complete, "{report:?}");
    assert_eq!(status_of(&report, StepStatus::Failed), 0, "{report:?}");
    let app = fx.manager.get_app(&root(), "loja").unwrap();
    assert_eq!(app.memory_max_mb, 192);
    assert_eq!(app.cpu_quota_percent, 70);
    let options = fx.manager.deploy_options(&root(), "loja").unwrap();
    assert_eq!(options.drain_secs.value, Some(7));
    assert_eq!(
        options.health_url.value.as_deref(),
        Some("http://127.0.0.1:8080/saude")
    );
    let operations = operations(&fx);
    assert!(
        operations.iter().any(|op| op == "app.limits.set"),
        "{operations:?}"
    );
    assert!(
        operations.iter().any(|op| op == "deploy.options_set"),
        "{operations:?}"
    );
}

#[test]
fn given_limits_and_options_already_applied_when_planned_again_then_there_is_no_change() {
    let fx = fixture();
    apply(&fx, LOJA_WITH_LIMITS_AND_OPTIONS, false).unwrap();
    let plan = fx
        .manager
        .plan_config(&root(), LOJA_WITH_LIMITS_AND_OPTIONS)
        .unwrap();
    assert!(!plan.has_changes(), "{plan:?}");
    assert_eq!(plan.not_applicable, 0, "{plan:?}");
}

#[test]
fn given_an_operator_when_applying_new_limits_then_the_step_is_denied_and_nothing_changes() {
    let fx = fixture();
    fx.manager
        .change_grants(
            &root(),
            &GrantChange::AssignRole {
                subject: "panel:operadora".to_string(),
                role: crate::authz::ROLE_OPERATOR.to_string(),
            },
        )
        .unwrap();
    let before = fx.manager.get_app(&root(), "loja").unwrap().memory_max_mb;
    let report = fx
        .manager
        .apply_config(
            &caller("panel:operadora"),
            LOJA_WITH_LIMITS_AND_OPTIONS,
            false,
        )
        .unwrap();
    assert!(!report.complete, "{report:?}");
    assert!(status_of(&report, StepStatus::Failed) >= 1, "{report:?}");
    let after = fx.manager.get_app(&root(), "loja").unwrap().memory_max_mb;
    assert_eq!(before, after);
}

#[test]
fn given_a_non_loopback_health_url_when_applied_then_it_is_refused_without_storing_it() {
    let fx = fixture();
    let text = "version = 1\n[app]\nname = \"loja\"\n[deploy]\nhealth_url = \"http://exemplo.com/saude\"\n";
    let error = apply(&fx, text, false).unwrap_err();
    assert!(matches!(error, CoreError::Invalid(_)), "{error:?}");
    let options = fx.manager.deploy_options(&root(), "loja").unwrap();
    assert_ne!(
        options.health_url.source,
        hephaestus_api::StrategySource::Chosen
    );
}

#[test]
fn given_no_memory_for_two_releases_when_planned_then_the_plan_names_the_ceiling() {
    let fx = fixture();
    let filler = NEW_APP.replace("memory_max_mb = 128", "memory_max_mb = 530");
    let warnings =
        |fx: &Fixture, text: &str| fx.manager.plan_config(&root(), text).unwrap().warnings;
    // `loja` has a health URL and 64 MB, and the file gives it a domain: blue/green, with room so far.
    assert!(warnings(&fx, LOJA_WITH_HEADER).is_empty());
    apply(&fx, &filler, false).unwrap();
    let after = warnings(&fx, LOJA_WITH_HEADER);
    assert_eq!(after.len(), 1, "{after:?}");
    assert!(after[0].contains("memory_ceiling_mb"), "{after:?}");
    // Without a domain the deploy is a restart anyway: nothing to warn about.
    let no_domain = "version = 1\n[app]\nname = \"loja\"\n";
    assert!(warnings(&fx, no_domain).is_empty());
}
