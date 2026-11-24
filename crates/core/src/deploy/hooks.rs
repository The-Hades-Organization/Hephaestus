//! Webhook do GitHub: a configuração por app, a deduplicação das entregas no SQLite e o deploy
//! disparado por elas. A assinatura HMAC é conferida pela rota; o acesso vale só para o `app.deploy`
//! da app cujo segredo assinou o corpo (o segredo é a credencial, o repo configurado é o escopo).

use hephaestus_api::DeployReport;
use rusqlite::params;
use themis::{Decision, Effect, Reason};

use super::github::Secret;
use crate::actor::{Actor, Caller};
use crate::app::AppName;
use crate::authz::{PERM_APP_DEPLOY, app_resource};
use crate::error::CoreError;
use crate::manager::{Manager, now_ms};

const HOOK_OVERRIDE: &str = "hephaestus-github-webhook";
const DELIVERY_MAX: usize = 64;
const DELIVERY_RETENTION_MS: i64 = 7 * 24 * 3600 * 1000;
/// Teto de linhas guardadas: a mais antiga sai primeiro, mesmo dentro da janela.
const DELIVERY_ROWS_MAX: i64 = 5000;

/// O que a rota precisa para autenticar e filtrar uma entrega.
#[derive(Debug, Clone)]
pub struct WebhookConfig {
    pub secret: Secret,
    pub repo: String,
    pub workflow_run: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// Primeira vez (ou reentrega de uma que falhou): pode disparar o deploy.
    Fresh,
    /// Já vista e ainda em andamento ou concluída: não dispara de novo.
    Duplicate,
}

impl Manager {
    /// Configuração do webhook da app; `None` se a app não tem fonte github com segredo.
    pub fn webhook_config(&self, app: &str) -> Option<WebhookConfig> {
        let name = crate::app::AppName::parse(app).ok()?;
        let github = self.deploy_config_lenient(&name)?.github?;
        Some(WebhookConfig {
            secret: github.webhook_secret.clone()?,
            repo: github.repo.clone(),
            workflow_run: github.webhook_workflow_run,
        })
    }

    /// `true` se alguma app configurou webhook: só então a rota existe.
    pub fn has_webhooks(&self) -> bool {
        self.deploy.as_ref().is_some_and(|runtime| {
            runtime.settings.apps.values().any(|app| {
                app.github
                    .as_ref()
                    .is_some_and(|g| g.webhook_secret.is_some())
            })
        })
    }

    /// Registra o id de entrega; repetido (e não falho) é [`Delivery::Duplicate`].
    pub fn begin_delivery(&self, app: &str, delivery: &str) -> Result<Delivery, CoreError> {
        let valid = !delivery.is_empty()
            && delivery.len() <= DELIVERY_MAX
            && delivery
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-');
        if !valid {
            return Err(CoreError::invalid("X-GitHub-Delivery inválido"));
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

    /// Deploy disparado por uma entrega já autenticada: ator `github:<repo>` na trilha.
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
        explanation.decision = Decision {
            effect: Effect::Allow,
            reason: Reason::Override {
                name: HOOK_OVERRIDE.to_string(),
            },
            matched: Vec::new(),
            warnings: Vec::new(),
        };
        self.pull_authorized(&caller, &explanation, &name, tag)
    }
}
