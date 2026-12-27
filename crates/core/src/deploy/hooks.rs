//! GitHub webhook: the per-app configuration, the deduplication of deliveries in SQLite and the
//! deploy they trigger. The HMAC signature is checked by the route; the access covers only
//! `app.deploy` of the app whose secret signed the body (the secret is the credential, the
//! configured repo is the scope).

use hephaestus_api::DeployReport;
use hephaestus_api::tr;
use rusqlite::params;
use strig::Effect;

use super::github::Secret;
use super::pull::Prereleases;
use crate::actor::{Actor, Caller};
use crate::app::AppName;
use crate::authz::{PERM_APP_DEPLOY, app_resource, override_decision};
use crate::error::CoreError;
use crate::manager::{Manager, now_ms};

const HOOK_OVERRIDE: &str = "hephaestus-github-webhook";
const DELIVERY_MAX: usize = 64;
const DELIVERY_RETENTION_MS: i64 = 7 * 24 * 3600 * 1000;
/// Cap on stored rows: the oldest goes first, even inside the window.
const DELIVERY_ROWS_MAX: i64 = 5000;

/// What the route needs to authenticate and filter a delivery.
#[derive(Debug, Clone)]
pub struct WebhookConfig {
    pub secret: Secret,
    pub repo: String,
    pub workflow_run: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// First time (or redelivery of one that failed): may trigger the deploy.
    Fresh,
    /// Already seen and still in progress or finished: does not trigger again.
    Duplicate,
}

impl Manager {
    /// Webhook configuration of the app; `None` if the app has no github source with a secret.
    pub fn webhook_config(&self, app: &str) -> Option<WebhookConfig> {
        let name = crate::app::AppName::parse(app).ok()?;
        let github = self.deploy_config_lenient(&name)?.github?;
        Some(WebhookConfig {
            secret: github.webhook_secret.clone()?,
            repo: github.repo.clone(),
            workflow_run: github.webhook_workflow_run,
        })
    }

    /// `true` if some app configured a webhook: only then does the route exist.
    pub fn has_webhooks(&self) -> bool {
        self.deploy.as_ref().is_some_and(|runtime| {
            runtime.settings.apps.values().any(|app| {
                app.github
                    .as_ref()
                    .is_some_and(|g| g.webhook_secret.is_some())
            })
        })
    }

    /// Records the delivery id; a repeated one (that did not fail) is [`Delivery::Duplicate`].
    pub fn begin_delivery(&self, app: &str, delivery: &str) -> Result<Delivery, CoreError> {
        let valid = !delivery.is_empty()
            && delivery.len() <= DELIVERY_MAX
            && delivery
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-');
        if !valid {
            return Err(CoreError::invalid(tr(
                "invalid X-GitHub-Delivery",
                "X-GitHub-Delivery inválido",
            )));
        }
        let now = now_ms(&self.clock)?;
        self.db.with(|conn| {
            conn.execute(
                "DELETE FROM webhook_deliveries WHERE received_at_ms < ?1 OR delivery IN (
                    SELECT delivery FROM webhook_deliveries
                    ORDER BY received_at_ms DESC LIMIT -1 OFFSET ?2)",
                params![now - DELIVERY_RETENTION_MS, DELIVERY_ROWS_MAX],
            )?;
            let inserted = conn.execute(
                "INSERT OR IGNORE INTO webhook_deliveries (delivery, app, received_at_ms, state)
                 VALUES (?1, ?2, ?3, 'running')",
                params![delivery, app, now],
            )?;
            if inserted == 1 {
                return Ok(Delivery::Fresh);
            }
            let retried = conn.execute(
                "UPDATE webhook_deliveries SET state = 'running', received_at_ms = ?3
                 WHERE delivery = ?1 AND app = ?2 AND state = 'failed'",
                params![delivery, app, now],
            )?;
            Ok(if retried == 1 {
                Delivery::Fresh
            } else {
                Delivery::Duplicate
            })
        })
    }

    /// At startup nothing is running: a delivery still marked as such was cut by the end of the previous process.
    /// As failed, a redelivery from GitHub triggers it again. Returns how many there were.
    pub fn fail_interrupted_deliveries(&self) -> Result<usize, CoreError> {
        self.db.with(|conn| {
            Ok(conn.execute(
                "UPDATE webhook_deliveries SET state = 'failed' WHERE state = 'running'",
                [],
            )?)
        })
    }

    pub fn finish_delivery(&self, delivery: &str, success: bool) -> Result<(), CoreError> {
        let state = if success { "done" } else { "failed" };
        self.db.with(|conn| {
            conn.execute(
                "UPDATE webhook_deliveries SET state = ?2 WHERE delivery = ?1",
                params![delivery, state],
            )?;
            Ok(())
        })
    }

    /// Deploy triggered by an already authenticated delivery: actor `github:<repo>` in the trail.
    pub fn pull_from_hook(
        &self,
        app: &str,
        delivery: &str,
        tag: &str,
    ) -> Result<DeployReport, CoreError> {
        let name = AppName::parse(app)?;
        let config = self
            .webhook_config(name.as_str())
            .ok_or(CoreError::NotFound)?;
        let caller = Caller {
            actor: Actor::github(&config.repo)?,
            request_id: format!("hook-{delivery}"),
        };
        let mut explanation = self
            .access_for(&caller)?
            .explain(PERM_APP_DEPLOY, &app_resource(name.as_str()));
        explanation.decision =
            override_decision(explanation.decision, Effect::Allow, HOOK_OVERRIDE);
        // A `workflow_run` does not say whether the release is a pre-release: the source does.
        self.pull_authorized(&caller, &explanation, &name, tag, Prereleases::Refuse)
    }
}
