//! The tools against a fake gateway: what is listed, what each tool asks of the API and when a
//! destructive action is refused.

use std::sync::{Arc, Mutex};

use hephaestus_mcp::{
    ApiReply, ApiRequest, Failure, Gateway, Kind, McpServer, TOOLS, Tool, outcome_to_result,
    run_tool, tool_definitions,
};
use serde_json::{Value, json};

/// Records what it received and always answers the same thing.
struct Fake {
    seen: Mutex<Vec<ApiRequest>>,
    reply: Result<ApiReply, String>,
}

impl Fake {
    fn ok(body: Value) -> Arc<Self> {
        Arc::new(Self {
            seen: Mutex::default(),
            reply: Ok(ApiReply { status: 200, body }),
        })
    }

    fn answering(status: u16, body: Value) -> Arc<Self> {
        Arc::new(Self {
            seen: Mutex::default(),
            reply: Ok(ApiReply { status, body }),
        })
    }

    fn calls(&self) -> Vec<(String, String)> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .map(|request| (request.method.to_string(), request.path.clone()))
            .collect()
    }
}

impl Gateway for Fake {
    async fn call(
        &self,
        _origin: Option<&http::request::Parts>,
        request: ApiRequest,
    ) -> Result<ApiReply, String> {
        self.seen.lock().unwrap().push(request);
        self.reply.clone()
    }
}

async fn run(fake: &Fake, tool: Tool, args: Value) -> Result<Value, Failure> {
    run_tool(fake, None, tool, args).await
}

/// A call that came over HTTP, which is the one with an origin.
async fn run_over_http(fake: &Fake, tool: Tool, args: Value) -> Result<Value, Failure> {
    let (parts, ()) = http::Request::new(()).into_parts();
    run_tool(fake, Some(&parts), tool, args).await
}

#[test]
fn lists_every_tool_with_a_closed_schema() {
    let definitions = tool_definitions();
    assert_eq!(definitions.len(), TOOLS.len());
    let names: Vec<_> = definitions
        .iter()
        .map(|tool| tool.name.to_string())
        .collect();
    for expected in [
        "list_apps",
        "show_app",
        "fleet_status",
        "app_health",
        "list_events",
        "daemon_status",
        "start_app",
        "stop_app",
        "restart_app",
        "list_audit",
        "verify_audit",
        "whoami",
        "set_domain",
        "unset_domain",
        "provision_database",
        "show_database",
        "backup_database",
        "list_backups",
        "restore_database",
        "remove_app",
        "deploy_from_release",
        "list_remote_releases",
        "env_history",
        "env_diff",
        "env_rollback",
        "scale_app",
        "list_headers",
        "set_header",
        "unset_header",
        "deploy_strategy",
        "set_deploy_strategy",
        "deploy_options",
        "set_deploy_options",
        "set_limits",
        "plan_config",
        "apply_config",
        "export_config",
        "list_env",
        "set_env",
        "list_releases",
        "rollback_release",
        "read_logs",
    ] {
        assert!(
            names.iter().any(|name| name == expected),
            "falta {expected}"
        );
    }
    for tool in definitions {
        let schema = Value::Object((*tool.input_schema).clone());
        assert_eq!(schema["type"], "object", "{}", tool.name);
        assert_eq!(schema["additionalProperties"], false, "{}", tool.name);
    }
}

#[tokio::test]
async fn unknown_arguments_are_a_protocol_error() {
    let fake = Fake::ok(json!({}));
    let outcome = run(&fake, Tool::ListApps, json!({"extra": 1})).await;
    assert!(matches!(outcome, Err(Failure::BadArguments(_))));
    assert!(fake.calls().is_empty());
    assert!(outcome_to_result(outcome).is_err());
}

#[tokio::test]
async fn invalid_app_names_never_reach_the_api() {
    let fake = Fake::ok(json!({}));
    for bad in ["../etc", "a/b", "", "a?x=1"] {
        let outcome = run(&fake, Tool::ShowApp, json!({ "app": bad })).await;
        assert!(matches!(outcome, Err(Failure::BadArguments(_))), "{bad:?}");
    }
    assert!(fake.calls().is_empty());
}

#[tokio::test]
async fn show_app_reads_the_app_route() {
    let fake = Fake::ok(json!({"name": "web"}));
    let value = run(&fake, Tool::ShowApp, json!({"app": "web"}))
        .await
        .unwrap();
    assert_eq!(value["name"], "web");
    assert_eq!(
        fake.calls(),
        [("GET".to_string(), "/v1/apps/web".to_string())]
    );
}

#[tokio::test]
async fn app_health_reads_the_availability_route_with_a_range() {
    let fake = Fake::ok(json!({"app": "web", "state": "healthy"}));
    let value = run(&fake, Tool::AppHealth, json!({"app": "web", "range": "7d"}))
        .await
        .unwrap();
    assert_eq!(value["state"], "healthy");
    assert_eq!(
        fake.calls(),
        [(
            "GET".to_string(),
            "/v1/apps/web/availability?range=7d".to_string()
        )]
    );
}

#[tokio::test]
async fn list_events_builds_the_app_and_feed_paths_and_validates_arguments() {
    let fake = Fake::ok(json!({"events": []}));
    run(
        &fake,
        Tool::ListEvents,
        json!({"app": "web", "since": "24h", "types": ["crash", "oom_kill"], "limit": 10}),
    )
    .await
    .unwrap();
    run(&fake, Tool::ListEvents, json!({})).await.unwrap();
    assert_eq!(
        fake.calls(),
        [
            (
                "GET".to_string(),
                "/v1/apps/web/events?limit=10&since=24h&types=crash,oom_kill".to_string()
            ),
            ("GET".to_string(), "/v1/events?limit=50".to_string()),
        ]
    );
    for bad in [
        json!({"limit": 0}),
        json!({"limit": 201}),
        json!({"since": "1d&x=1"}),
        json!({"types": ["a b"]}),
        json!({"nope": 1}),
    ] {
        assert!(run(&fake, Tool::ListEvents, bad).await.is_err());
    }
    assert_eq!(fake.calls().len(), 2, "argumento inválido não chega à API");
}

#[tokio::test]
async fn daemon_status_reads_the_daemon_route_and_checks_the_range() {
    let fake = Fake::ok(json!({"version": "1.0.0"}));
    let value = run(&fake, Tool::DaemonStatus, json!({})).await.unwrap();
    assert_eq!(value["version"], "1.0.0");
    run(&fake, Tool::DaemonStatus, json!({"range": "7d"}))
        .await
        .unwrap();
    let outcome = run(&fake, Tool::DaemonStatus, json!({"range": "1y&x=1"})).await;
    assert!(matches!(outcome, Err(Failure::BadArguments(_))));
    assert_eq!(
        fake.calls(),
        [
            ("GET".to_string(), "/v1/daemon?range=1h".to_string()),
            ("GET".to_string(), "/v1/daemon?range=7d".to_string()),
        ]
    );
}

#[tokio::test]
async fn app_health_defaults_to_a_day_and_rejects_other_ranges() {
    let fake = Fake::ok(json!({}));
    run(&fake, Tool::AppHealth, json!({"app": "web"}))
        .await
        .unwrap();
    assert_eq!(
        fake.calls(),
        [(
            "GET".to_string(),
            "/v1/apps/web/availability?range=24h".to_string()
        )]
    );
    let outcome = run(
        &fake,
        Tool::AppHealth,
        json!({"app": "web", "range": "1y&x=1"}),
    )
    .await;
    assert!(matches!(outcome, Err(Failure::BadArguments(_))));
    assert_eq!(fake.calls().len(), 1);
}

#[tokio::test]
async fn destructive_tool_without_confirm_is_refused_and_recorded() {
    let fake = Fake::ok(json!({}));
    let outcome = run_over_http(&fake, Tool::StopApp, json!({"app": "web"})).await;
    let Err(Failure::Failed(message)) = outcome else {
        panic!("esperava recusa");
    };
    assert!(message.starts_with("refused:"), "{message}");
    assert!(message.contains("confirm: \"web\""), "{message}");
    // The only call is the record of the refusal; nothing stops/restarts the app.
    let calls = fake.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "POST");
    assert_eq!(calls[0].1, "/v1/mcp/refusals");
    assert!(fake.seen.lock().unwrap()[0].body.is_some());
}

#[tokio::test]
async fn wrong_confirm_is_refused_too() {
    let fake = Fake::ok(json!({}));
    let outcome = run_over_http(
        &fake,
        Tool::RestartApp,
        json!({"app": "web", "confirm": "outra"}),
    )
    .await;
    assert!(matches!(outcome, Err(Failure::Failed(_))));
    assert_eq!(fake.calls()[0].1, "/v1/mcp/refusals");
}

/// Over stdio the daemon refuses the record (the actor is not `mcp:`), and its error used to hide the
/// request for `confirm`.
#[tokio::test]
async fn over_stdio_the_refusal_asks_for_confirm_without_calling_the_daemon() {
    let fake = Fake::answering(403, json!({"code": "forbidden", "message": "no"}));
    for (tool, args) in [
        (Tool::StopApp, json!({"app": "web"})),
        (Tool::RestartApp, json!({"app": "web", "confirm": "other"})),
    ] {
        let Err(Failure::Failed(message)) = run(&fake, tool, args).await else {
            panic!("expected a refusal");
        };
        assert!(message.starts_with("refused:"), "{message}");
        assert!(message.contains("confirm: \"web\""), "{message}");
    }
    assert!(fake.calls().is_empty());
}

#[tokio::test]
async fn matching_confirm_runs_the_action() {
    let fake = Fake::ok(json!({"ok": true}));
    run(
        &fake,
        Tool::StopApp,
        json!({"app": "web", "confirm": "web"}),
    )
    .await
    .unwrap();
    assert_eq!(
        fake.calls(),
        [("POST".to_string(), "/v1/apps/web/stop".to_string())]
    );
}

#[tokio::test]
async fn api_errors_surface_code_and_message() {
    let fake = Fake::answering(
        404,
        json!({"code": "not_found", "message": "app inexistente"}),
    );
    let outcome = run(&fake, Tool::ShowApp, json!({"app": "web"})).await;
    let Err(Failure::Failed(message)) = &outcome else {
        panic!("esperava falha");
    };
    assert_eq!(message, "not_found: app inexistente");
    // A failure of the operation is a tool error, not a protocol one.
    assert!(
        outcome_to_result(outcome)
            .unwrap()
            .is_error
            .unwrap_or(false)
    );
}

#[tokio::test]
async fn fleet_status_summarizes_the_app_list() {
    let fake = Fake::ok(json!({"apps": [
        {"name": "a", "observed_state": "running"},
        {"name": "b", "observed_state": "failed"},
    ]}));
    let value = run(&fake, Tool::FleetStatus, json!({})).await.unwrap();
    assert_eq!(value["total"], 2);
    assert_eq!(value["running"], 1);
}

fn calls_with_bodies(fake: &Fake) -> Vec<(String, String, Option<Value>)> {
    fake.seen
        .lock()
        .unwrap()
        .iter()
        .map(|request| {
            (
                request.method.to_string(),
                request.path.clone(),
                request.body.clone(),
            )
        })
        .collect()
}

#[tokio::test]
async fn set_domain_puts_the_domain_in_the_body() {
    let fake = Fake::ok(json!({"name": "web"}));
    run(
        &fake,
        Tool::SetDomain,
        json!({"app": "web", "domain": "web.exemplo.com"}),
    )
    .await
    .unwrap();
    assert_eq!(
        calls_with_bodies(&fake),
        [(
            "PUT".to_string(),
            "/v1/apps/web/domain".to_string(),
            Some(json!({"domain": "web.exemplo.com"}))
        )]
    );
}

#[tokio::test]
async fn unset_domain_needs_a_matching_confirm_and_calls_nothing_without_it() {
    let fake = Fake::ok(json!({}));
    for args in [json!({"app": "web"}), json!({"app": "web", "confirm": "x"})] {
        let Err(Failure::Failed(message)) = run(&fake, Tool::UnsetDomain, args).await else {
            panic!("esperava recusa");
        };
        assert!(message.starts_with("refused:"), "{message}");
    }
    assert!(fake.calls().is_empty());
    run(
        &fake,
        Tool::UnsetDomain,
        json!({"app": "web", "confirm": "web"}),
    )
    .await
    .unwrap();
    assert_eq!(
        fake.calls(),
        [("DELETE".to_string(), "/v1/apps/web/domain".to_string())]
    );
}

#[tokio::test]
async fn strategy_tools_map_to_the_strategy_route() {
    let fake = Fake::ok(json!({}));
    run(&fake, Tool::DeployStrategy, json!({"app": "web"}))
        .await
        .unwrap();
    run(
        &fake,
        Tool::SetDeployStrategy,
        json!({"app": "web", "strategy": "restart"}),
    )
    .await
    .unwrap();
    run(&fake, Tool::SetDeployStrategy, json!({"app": "web"}))
        .await
        .unwrap();
    let bad = run(
        &fake,
        Tool::SetDeployStrategy,
        json!({"app": "web", "strategy": "canario"}),
    )
    .await;
    assert!(matches!(bad, Err(Failure::BadArguments(_))));
    let calls = calls_with_bodies(&fake);
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[0].0, "GET");
    assert_eq!(calls[0].1, "/v1/apps/web/deploy-strategy");
    assert_eq!(calls[1].0, "PUT");
    assert_eq!(calls[1].2, Some(json!({"strategy": "restart"})));
    assert_eq!(calls[2].2, Some(json!({"strategy": null})));
}

#[tokio::test]
async fn deploy_options_tools_map_to_the_options_route() {
    let fake = Fake::ok(json!({}));
    run(&fake, Tool::DeployOptions, json!({"app": "web"}))
        .await
        .unwrap();
    run(
        &fake,
        Tool::SetDeployOptions,
        json!({"app": "web", "drain_secs": 5, "clear": ["health_url"]}),
    )
    .await
    .unwrap();
    let bad = run(
        &fake,
        Tool::SetDeployOptions,
        json!({"app": "web", "clear": ["porta"]}),
    )
    .await;
    assert!(matches!(bad, Err(Failure::BadArguments(_))));
    let calls = calls_with_bodies(&fake);
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].1, "/v1/apps/web/deploy-options");
    assert_eq!(calls[1].0, "PUT");
    assert_eq!(
        calls[1].2,
        Some(json!({
            "health_url": null,
            "drain_secs": 5,
            "github": null,
            "clear": ["health_url"],
        }))
    );
}

#[tokio::test]
async fn set_limits_without_confirm_is_refused_without_calling_the_api() {
    let fake = Fake::ok(json!({}));
    let outcome = run(
        &fake,
        Tool::SetLimits,
        json!({"app": "web", "memory_max_mb": 128}),
    )
    .await;
    let Err(Failure::Failed(message)) = outcome else {
        panic!("esperava recusa");
    };
    assert!(message.starts_with("refused:"), "{message}");
    assert!(fake.calls().is_empty(), "a recusa não chama a API");
}

#[tokio::test]
async fn set_limits_with_confirm_puts_the_limits() {
    let fake = Fake::ok(json!({}));
    run(
        &fake,
        Tool::SetLimits,
        json!({"app": "web", "memory_max_mb": 128, "confirm": "web"}),
    )
    .await
    .unwrap();
    let calls = calls_with_bodies(&fake);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "PUT");
    assert_eq!(calls[0].1, "/v1/apps/web/limits");
    assert_eq!(
        calls[0].2,
        Some(json!({"memory_max_mb": 128, "cpu_quota_percent": null}))
    );
}

#[tokio::test]
async fn header_tools_map_to_the_header_routes() {
    let fake = Fake::ok(json!({}));
    run(&fake, Tool::ListHeaders, json!({"app": "web"}))
        .await
        .unwrap();
    run(
        &fake,
        Tool::SetHeader,
        json!({"app": "web", "domain": "media.exemplo.com", "name": "Access-Control-Allow-Origin", "value": "*"}),
    )
    .await
    .unwrap();
    run(
        &fake,
        Tool::UnsetHeader,
        json!({"app": "web", "domain": "media.exemplo.com", "name": "Cache-Control"}),
    )
    .await
    .unwrap();
    let calls = calls_with_bodies(&fake);
    assert_eq!(calls[0].0, "GET");
    assert_eq!(calls[0].1, "/v1/apps/web/headers");
    assert_eq!(calls[1].0, "PUT");
    assert_eq!(calls[1].1, "/v1/apps/web/headers");
    assert_eq!(
        calls[1].2,
        Some(
            json!({"host": "media.exemplo.com", "name": "Access-Control-Allow-Origin", "value": "*"})
        )
    );
    assert_eq!(calls[2].0, "DELETE");
    assert_eq!(
        calls[2].1,
        "/v1/apps/web/headers/media.exemplo.com/Cache-Control"
    );
}

#[tokio::test]
async fn header_tools_refuse_host_and_name_that_escape_the_path() {
    let fake = Fake::ok(json!({}));
    for (host, name) in [
        ("a/b", "X-Frame-Options"),
        ("exemplo.com", "a/b"),
        ("..?x", "Cache-Control"),
    ] {
        let args = json!({"app": "web", "domain": host, "name": name});
        let outcome = run(&fake, Tool::UnsetHeader, args).await;
        assert!(
            matches!(outcome, Err(Failure::BadArguments(_))),
            "{host} {name}"
        );
    }
    assert!(fake.calls().is_empty());
}

#[tokio::test]
async fn database_tools_map_to_the_database_routes() {
    let cases = [
        (Tool::ProvisionDatabase, "POST", "/v1/apps/web/database"),
        (Tool::ShowDatabase, "GET", "/v1/apps/web/database"),
        (
            Tool::BackupDatabase,
            "POST",
            "/v1/apps/web/database/backups",
        ),
        (Tool::ListBackups, "GET", "/v1/apps/web/database/backups"),
    ];
    for (tool, method, path) in cases {
        let fake = Fake::ok(json!({}));
        run(&fake, tool, json!({"app": "web"})).await.unwrap();
        assert_eq!(fake.calls(), [(method.to_string(), path.to_string())]);
    }
}

#[tokio::test]
async fn restore_without_a_matching_confirm_never_reaches_the_api() {
    let fake = Fake::ok(json!({}));
    for args in [
        json!({"app": "web", "backup": "b1"}),
        json!({"app": "web", "backup": "b1", "confirm": "outra"}),
    ] {
        let outcome = run(&fake, Tool::RestoreDatabase, args).await;
        assert!(matches!(outcome, Err(Failure::Failed(_))));
    }
    assert!(fake.calls().is_empty());
}

#[tokio::test]
async fn restore_sends_backup_and_confirm() {
    let fake = Fake::ok(json!({"healthy": true}));
    run(
        &fake,
        Tool::RestoreDatabase,
        json!({"app": "web", "backup": "b1", "confirm": "web"}),
    )
    .await
    .unwrap();
    assert_eq!(
        calls_with_bodies(&fake),
        [(
            "POST".to_string(),
            "/v1/apps/web/database/restore".to_string(),
            Some(json!({"backup": "b1", "confirm": "web"}))
        )]
    );
}

#[tokio::test]
async fn env_history_and_diff_read_the_env_routes() {
    let fake = Fake::ok(json!({}));
    run(&fake, Tool::EnvHistory, json!({"app": "web"}))
        .await
        .unwrap();
    run(&fake, Tool::EnvDiff, json!({"app": "web", "from": 2}))
        .await
        .unwrap();
    run(
        &fake,
        Tool::EnvDiff,
        json!({"app": "web", "from": 2, "to": 4}),
    )
    .await
    .unwrap();
    let paths: Vec<String> = fake.calls().into_iter().map(|(_, path)| path).collect();
    assert_eq!(
        paths,
        [
            "/v1/apps/web/env/history",
            "/v1/apps/web/env/diff?from=2",
            "/v1/apps/web/env/diff?from=2&to=4",
        ]
    );
}

#[tokio::test]
async fn env_rollback_without_a_matching_confirm_never_reaches_the_api() {
    let fake = Fake::ok(json!({}));
    for args in [
        json!({"app": "web", "version": 1}),
        json!({"app": "web", "version": 1, "confirm": "outra"}),
    ] {
        let outcome = run(&fake, Tool::EnvRollback, args).await;
        assert!(matches!(outcome, Err(Failure::Failed(_))));
    }
    assert!(fake.calls().is_empty());
}

#[tokio::test]
async fn env_rollback_sends_version_confirm_and_restart() {
    let fake = Fake::ok(json!({}));
    run(
        &fake,
        Tool::EnvRollback,
        json!({"app": "web", "version": 3, "confirm": "web", "restart": true}),
    )
    .await
    .unwrap();
    assert_eq!(
        calls_with_bodies(&fake),
        [(
            "POST".to_string(),
            "/v1/apps/web/env/rollback".to_string(),
            Some(json!({"version": 3, "confirm": "web", "restart": true}))
        )]
    );
}

#[tokio::test]
async fn rollback_release_without_a_matching_confirm_never_reaches_the_api() {
    let fake = Fake::ok(json!({}));
    for args in [
        json!({"app": "web"}),
        json!({"app": "web", "release": "v1", "confirm": "outra"}),
    ] {
        let outcome = run(&fake, Tool::RollbackRelease, args).await;
        assert!(matches!(outcome, Err(Failure::Failed(_))));
    }
    assert!(fake.calls().is_empty());
}

#[tokio::test]
async fn rollback_release_posts_the_release_or_null_for_the_previous() {
    let fake = Fake::ok(json!({}));
    run(
        &fake,
        Tool::RollbackRelease,
        json!({"app": "web", "release": "v1", "confirm": "web"}),
    )
    .await
    .unwrap();
    run(
        &fake,
        Tool::RollbackRelease,
        json!({"app": "web", "confirm": "web"}),
    )
    .await
    .unwrap();
    assert_eq!(
        calls_with_bodies(&fake),
        [
            (
                "POST".to_string(),
                "/v1/apps/web/rollback".to_string(),
                Some(json!({"release": "v1"}))
            ),
            (
                "POST".to_string(),
                "/v1/apps/web/rollback".to_string(),
                Some(json!({"release": null}))
            ),
        ]
    );
}

#[tokio::test]
async fn set_env_without_any_variable_is_refused_before_the_api() {
    let fake = Fake::ok(json!({}));
    let outcome = run(&fake, Tool::SetEnv, json!({"app": "web"})).await;
    assert!(matches!(outcome, Err(Failure::BadArguments(_))));
    assert!(fake.calls().is_empty());
}

#[tokio::test]
async fn set_env_puts_set_unset_and_restart() {
    let fake = Fake::ok(json!({"vars": []}));
    run(
        &fake,
        Tool::SetEnv,
        json!({"app": "web", "set": {"A": "1"}, "unset": ["B"], "restart": true}),
    )
    .await
    .unwrap();
    assert_eq!(
        calls_with_bodies(&fake),
        [(
            "PUT".to_string(),
            "/v1/apps/web/env".to_string(),
            Some(json!({"set": {"A": "1"}, "unset": ["B"], "restart": true}))
        )]
    );
}

#[tokio::test]
async fn list_env_list_releases_and_read_logs_read_their_routes() {
    let fake = Fake::ok(json!({}));
    run(&fake, Tool::ListEnv, json!({"app": "web"}))
        .await
        .unwrap();
    run(&fake, Tool::ListReleases, json!({"app": "web"}))
        .await
        .unwrap();
    run(&fake, Tool::ReadLogs, json!({"app": "web"}))
        .await
        .unwrap();
    run(
        &fake,
        Tool::ReadLogs,
        json!({"app": "web", "lines": 20, "since": "10m"}),
    )
    .await
    .unwrap();
    let paths: Vec<String> = fake.calls().into_iter().map(|(_, path)| path).collect();
    assert_eq!(
        paths,
        [
            "/v1/apps/web/env",
            "/v1/apps/web/releases",
            "/v1/apps/web/logs",
            "/v1/apps/web/logs?lines=20&since=10m",
        ]
    );
}

#[tokio::test]
async fn read_logs_refuses_a_since_that_could_escape_the_query() {
    let fake = Fake::ok(json!({}));
    let outcome = run(
        &fake,
        Tool::ReadLogs,
        json!({"app": "web", "since": "1h&follow=true"}),
    )
    .await;
    assert!(matches!(outcome, Err(Failure::BadArguments(_))));
    assert!(fake.calls().is_empty());
}

#[tokio::test]
async fn remove_app_without_a_matching_confirm_never_reaches_the_api() {
    let fake = Fake::ok(json!({}));
    for args in [
        json!({"app": "web"}),
        json!({"app": "web", "confirm": "outra"}),
        json!({"app": "web", "confirm": "", "drop_database": true}),
    ] {
        let outcome = run(&fake, Tool::RemoveApp, args).await;
        assert!(matches!(outcome, Err(Failure::Failed(_))));
    }
    assert!(fake.calls().is_empty());
}

#[tokio::test]
async fn remove_app_sends_a_delete_with_confirm_and_the_database_choice() {
    let fake = Fake::ok(json!({"name": "web"}));
    run(
        &fake,
        Tool::RemoveApp,
        json!({"app": "web", "confirm": "web"}),
    )
    .await
    .unwrap();
    run(
        &fake,
        Tool::RemoveApp,
        json!({"app": "web", "confirm": "web", "drop_database": true}),
    )
    .await
    .unwrap();
    assert_eq!(
        calls_with_bodies(&fake),
        [
            (
                "DELETE".to_string(),
                "/v1/apps/web".to_string(),
                Some(json!({"confirm": "web", "drop_database": false}))
            ),
            (
                "DELETE".to_string(),
                "/v1/apps/web".to_string(),
                Some(json!({"confirm": "web", "drop_database": true}))
            ),
        ]
    );
}

#[tokio::test]
async fn database_tools_reject_invalid_app_names() {
    let fake = Fake::ok(json!({}));
    let outcome = run(&fake, Tool::ShowDatabase, json!({"app": "../x"})).await;
    assert!(matches!(outcome, Err(Failure::BadArguments(_))));
    assert!(fake.calls().is_empty());
}

#[tokio::test]
async fn scale_app_posts_the_count_and_forwards_the_confirm() {
    let fake = Fake::ok(json!({"name": "web"}));
    run(&fake, Tool::ScaleApp, json!({"app": "web", "instances": 3}))
        .await
        .unwrap();
    run(
        &fake,
        Tool::ScaleApp,
        json!({"app": "web", "instances": 1, "confirm": "web"}),
    )
    .await
    .unwrap();
    assert_eq!(
        calls_with_bodies(&fake),
        [
            (
                "POST".to_string(),
                "/v1/apps/web/scale".to_string(),
                Some(json!({"instances": 3, "confirm": null}))
            ),
            (
                "POST".to_string(),
                "/v1/apps/web/scale".to_string(),
                Some(json!({"instances": 1, "confirm": "web"}))
            ),
        ]
    );
}

#[tokio::test]
async fn scale_app_rejects_a_bad_count_without_calling_the_api() {
    let fake = Fake::ok(json!({}));
    let outcome = run(
        &fake,
        Tool::ScaleApp,
        json!({"app": "web", "instances": 300}),
    )
    .await;
    assert!(matches!(outcome, Err(Failure::BadArguments(_))));
    assert!(fake.calls().is_empty());
}

#[tokio::test]
async fn deploy_from_release_posts_the_tag_and_defaults_to_latest() {
    let fake = Fake::ok(json!({"version": "v1"}));
    run(
        &fake,
        Tool::DeployFromRelease,
        json!({"app": "web", "release": "v1.2.0"}),
    )
    .await
    .unwrap();
    run(&fake, Tool::DeployFromRelease, json!({"app": "web"}))
        .await
        .unwrap();
    assert_eq!(
        calls_with_bodies(&fake),
        [
            (
                "POST".to_string(),
                "/v1/apps/web/releases/pull".to_string(),
                Some(json!({"release": "v1.2.0"}))
            ),
            (
                "POST".to_string(),
                "/v1/apps/web/releases/pull".to_string(),
                Some(json!({"release": "latest"}))
            ),
        ]
    );
}

#[tokio::test]
async fn list_remote_releases_gets_the_remote_listing_and_checks_the_name() {
    let fake = Fake::ok(json!({"releases": []}));
    run(&fake, Tool::ListRemoteReleases, json!({"app": "web"}))
        .await
        .unwrap();
    assert_eq!(
        calls_with_bodies(&fake),
        [(
            "GET".to_string(),
            "/v1/apps/web/releases/remote".to_string(),
            None
        )]
    );
    let outcome = run(&fake, Tool::ListRemoteReleases, json!({"app": "../x"})).await;
    assert!(matches!(outcome, Err(Failure::BadArguments(_))));
}

#[tokio::test]
async fn host_on_a_write_tool_is_refused_before_any_call() {
    let fake = Fake::ok(json!({}));
    let server = McpServer::new(Arc::clone(&fake));
    let outcome = server
        .dispatch(
            None,
            Tool::StartApp,
            json!({"app": "web", "host": "oracle"}),
        )
        .await;
    assert!(matches!(outcome, Err(Failure::BadArguments(_))));
    assert!(fake.calls().is_empty());
}

#[tokio::test]
async fn host_naming_an_unknown_peer_fails_without_touching_the_local_daemon() {
    let fake = Fake::ok(json!({}));
    let server = McpServer::new(Arc::clone(&fake));
    let outcome = server
        .dispatch(None, Tool::ListApps, json!({"host": "oracle"}))
        .await;
    assert!(matches!(outcome, Err(Failure::Failed(_))));
    assert!(fake.calls().is_empty());
}

#[tokio::test]
async fn without_host_the_read_goes_to_the_local_daemon() {
    let fake = Fake::ok(json!([]));
    let server = McpServer::new(Arc::clone(&fake));
    server
        .dispatch(None, Tool::ListApps, json!({}))
        .await
        .unwrap();
    assert_eq!(
        fake.calls(),
        vec![("GET".to_string(), "/v1/apps".to_string())]
    );
}

#[test]
fn only_read_tools_advertise_the_host_argument() {
    for tool in tool_definitions() {
        let schema = Value::Object((*tool.input_schema).clone());
        let has_host = schema["properties"].get("host").is_some();
        let is_read = Tool::parse(&tool.name).is_some_and(|parsed| parsed.kind() == Kind::Read);
        assert_eq!(has_host, is_read, "{}", tool.name);
    }
}

const CONFIG: &str = "version = 1\n[app]\nname = \"web\"\n";

#[tokio::test]
async fn plan_config_posts_the_text_raw() {
    let fake = Fake::ok(json!({"pending": 0}));
    run(&fake, Tool::PlanConfig, json!({ "config": CONFIG }))
        .await
        .unwrap();
    let seen = fake.seen.lock().unwrap();
    assert_eq!(seen[0].method, http::Method::POST);
    assert_eq!(seen[0].path, "/v1/declarative/plan");
    assert_eq!(seen[0].wire_body().as_deref(), Some(CONFIG));
    assert_eq!(seen[0].content_type(), "text/plain; charset=utf-8");
}

#[tokio::test]
async fn apply_config_confirms_only_with_confirm_true() {
    let fake = Fake::ok(json!({"complete": true}));
    run(&fake, Tool::ApplyConfig, json!({ "config": CONFIG }))
        .await
        .unwrap();
    run(
        &fake,
        Tool::ApplyConfig,
        json!({ "config": CONFIG, "confirm": true }),
    )
    .await
    .unwrap();
    assert_eq!(
        fake.calls(),
        [
            ("POST".to_string(), "/v1/declarative/apply".to_string()),
            (
                "POST".to_string(),
                "/v1/declarative/apply?confirm=true".to_string()
            ),
        ]
    );
    assert_eq!(Tool::ApplyConfig.kind(), Kind::Destructive);
    assert_eq!(Tool::PlanConfig.kind(), Kind::Read);
}

#[tokio::test]
async fn export_config_reads_the_export_route() {
    let fake = Fake::ok(json!({"toml": "version = 1\n"}));
    run(&fake, Tool::ExportConfig, json!({"app": "web"}))
        .await
        .unwrap();
    assert_eq!(
        fake.calls(),
        [("GET".to_string(), "/v1/apps/web/export".to_string())]
    );
}
