//! Per-app deploy options stored in SQLite: `health_url`, `drain_secs` and the GitHub source. They take
//! precedence over the `[deploy.apps.<app>]` of the daemon's file (like the deploy strategy).

use std::time::Duration;

use hephaestus_api::tr;
use hephaestus_api::{DeployOption, DeployOptionsRequest, GithubOptions};
use rusqlite::{OptionalExtension, params};

use super::AppDeployConfig;
use super::github::GithubSource;
use super::http::LoopbackUrl;
use crate::app::AppName;
use crate::error::CoreError;
use crate::store::Db;

/// Limit of the drain time, the same as in the daemon's configuration file.
pub const MAX_DRAIN_SECS: u64 = 300;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeployOverrides {
    pub health_url: Option<String>,
    pub drain_secs: Option<u64>,
    pub github: Option<GithubOptions>,
}

impl DeployOverrides {
    pub fn is_empty(&self) -> bool {
        self.health_url.is_none() && self.drain_secs.is_none() && self.github.is_none()
    }

    /// Validates the request and applies it: first what it deletes, then what it sets.
    pub fn apply(&mut self, request: &DeployOptionsRequest) -> Result<(), CoreError> {
        let sets = |option: DeployOption| match option {
            DeployOption::HealthUrl => request.health_url.is_some(),
            DeployOption::DrainSecs => request.drain_secs.is_some(),
            DeployOption::Github => request.github.is_some(),
        };
        if request.clear.iter().any(|option| sets(*option)) {
            return Err(CoreError::invalid(tr(
                "a field cannot be set and cleared in the same request",
                "um campo não pode ser definido e apagado no mesmo pedido",
            )));
        }
        if let Some(url) = &request.health_url {
            LoopbackUrl::parse(url)?;
        }
        if request.drain_secs.is_some_and(|secs| secs > MAX_DRAIN_SECS) {
            return Err(CoreError::invalid(tr(
                "drain_secs out of 0..=300",
                "drain_secs fora de 0..=300",
            )));
        }
        if let Some(github) = &request.github {
            GithubSource::new(
                &github.repo,
                &github.asset_pattern,
                github.checksums_name.as_deref(),
            )?;
        }
        for option in &request.clear {
            match option {
                DeployOption::HealthUrl => self.health_url = None,
                DeployOption::DrainSecs => self.drain_secs = None,
                DeployOption::Github => self.github = None,
            }
        }
        if let Some(url) = &request.health_url {
            self.health_url = Some(url.clone());
        }
        if let Some(secs) = request.drain_secs {
            self.drain_secs = Some(secs);
        }
        if let Some(github) = &request.github {
            self.github = Some(github.clone());
        }
        Ok(())
    }

    /// The file's config with what the API stored on top. The stored GitHub source replaces repo, pattern and
    /// checksums and keeps the webhook secret and minisign key from the file. The token too, but only for the
    /// repository that the file names: whoever can change the options must not choose where it is sent.
    pub fn over(&self, mut file: AppDeployConfig) -> Result<AppDeployConfig, CoreError> {
        if let Some(url) = &self.health_url {
            file.health_url = Some(LoopbackUrl::parse(url)?);
        }
        if let Some(secs) = self.drain_secs {
            file.drain = Some(Duration::from_secs(secs));
        }
        if let Some(chosen) = &self.github {
            let mut source = GithubSource::new(
                &chosen.repo,
                &chosen.asset_pattern,
                chosen.checksums_name.as_deref(),
            )?;
            if let Some(base) = file.github.take() {
                source.minisign_key = base.minisign_key;
                if base.repo.eq_ignore_ascii_case(&source.repo) {
                    source.token = base.token;
                }
                source.webhook_secret = base.webhook_secret;
                source.webhook_workflow_run = base.webhook_workflow_run;
            }
            file.github = Some(source);
        }
        Ok(file)
    }
}

impl Db {
    pub fn get_deploy_overrides(&self, app: &AppName) -> Result<DeployOverrides, CoreError> {
        self.with(|conn| {
            let row = conn
                .query_row(
                    "SELECT health_url, drain_secs, github_repo, github_asset_pattern, \
                     github_checksums_name FROM app_deploy_overrides WHERE app = ?1",
                    params![app.as_str()],
                    |row| {
                        Ok((
                            row.get::<_, Option<String>>(0)?,
                            row.get::<_, Option<i64>>(1)?,
                            row.get::<_, Option<String>>(2)?,
                            row.get::<_, Option<String>>(3)?,
                            row.get::<_, Option<String>>(4)?,
                        ))
                    },
                )
                .optional()?;
            let Some((health_url, drain_secs, repo, pattern, checksums_name)) = row else {
                return Ok(DeployOverrides::default());
            };
            let drain_secs = drain_secs.map(u64::try_from).transpose().map_err(|_| {
                CoreError::Internal(
                    tr(
                        "negative drain_secs in the database",
                        "drain_secs negativo no banco",
                    )
                    .to_string(),
                )
            })?;
            Ok(DeployOverrides {
                health_url,
                drain_secs,
                github: repo
                    .zip(pattern)
                    .map(|(repo, asset_pattern)| GithubOptions {
                        repo,
                        asset_pattern,
                        checksums_name,
                    }),
            })
        })
    }

    /// Reads, changes and writes in one transaction. When no option is left, the row is deleted.
    pub fn update_deploy_overrides(
        &self,
        app: &AppName,
        change: impl FnOnce(&mut DeployOverrides) -> Result<(), CoreError>,
    ) -> Result<DeployOverrides, CoreError> {
        let mut current = self.get_deploy_overrides(app)?;
        change(&mut current)?;
        self.with(|conn| {
            let tx = conn.transaction()?;
            let exists: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM apps WHERE name = ?1)",
                params![app.as_str()],
                |row| row.get(0),
            )?;
            if !exists {
                return Err(CoreError::NotFound);
            }
            if current.is_empty() {
                tx.execute(
                    "DELETE FROM app_deploy_overrides WHERE app = ?1",
                    params![app.as_str()],
                )?;
            } else {
                let drain = current
                    .drain_secs
                    .map(i64::try_from)
                    .transpose()
                    .map_err(|_| {
                        CoreError::invalid(tr(
                            "drain_secs out of 0..=300",
                            "drain_secs fora de 0..=300",
                        ))
                    })?;
                let github = current.github.as_ref();
                tx.execute(
                    "INSERT INTO app_deploy_overrides (app, health_url, drain_secs, github_repo, \
                     github_asset_pattern, github_checksums_name) VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
                     ON CONFLICT (app) DO UPDATE SET health_url = excluded.health_url, \
                     drain_secs = excluded.drain_secs, github_repo = excluded.github_repo, \
                     github_asset_pattern = excluded.github_asset_pattern, \
                     github_checksums_name = excluded.github_checksums_name",
                    params![
                        app.as_str(),
                        current.health_url,
                        drain,
                        github.map(|g| g.repo.as_str()),
                        github.map(|g| g.asset_pattern.as_str()),
                        github.and_then(|g| g.checksums_name.as_deref()),
                    ],
                )?;
            }
            tx.commit()?;
            Ok(())
        })?;
        Ok(current)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deploy::github::{GithubSource, Secret};

    fn request() -> DeployOptionsRequest {
        DeployOptionsRequest::default()
    }

    #[test]
    fn apply_sets_validates_and_clears() {
        let mut overrides = DeployOverrides::default();
        overrides
            .apply(&DeployOptionsRequest {
                health_url: Some("http://127.0.0.1:8080/saude".to_string()),
                drain_secs: Some(0),
                ..request()
            })
            .unwrap();
        assert_eq!(overrides.drain_secs, Some(0));
        overrides
            .apply(&DeployOptionsRequest {
                clear: vec![DeployOption::HealthUrl],
                ..request()
            })
            .unwrap();
        assert_eq!(overrides.health_url, None);
        assert_eq!(overrides.drain_secs, Some(0));
    }

    #[test]
    fn apply_rejects_bad_values_and_leaves_state_untouched() {
        let mut overrides = DeployOverrides::default();
        for bad in [
            DeployOptionsRequest {
                health_url: Some("http://example.com/saude".to_string()),
                ..request()
            },
            DeployOptionsRequest {
                drain_secs: Some(301),
                ..request()
            },
            DeployOptionsRequest {
                github: Some(GithubOptions {
                    repo: "sem-barra".to_string(),
                    asset_pattern: "app-{arch}".to_string(),
                    checksums_name: None,
                }),
                ..request()
            },
            DeployOptionsRequest {
                drain_secs: Some(5),
                clear: vec![DeployOption::DrainSecs],
                ..request()
            },
        ] {
            assert!(matches!(overrides.apply(&bad), Err(CoreError::Invalid(_))));
        }
        assert!(overrides.is_empty());
    }

    #[test]
    fn github_override_keeps_the_secrets_of_the_file() {
        let mut base = GithubSource::new("a/b", "x-{arch}", None).unwrap();
        base.webhook_workflow_run = true;
        base.token = Some(Secret::new("token".to_string()));
        let file = AppDeployConfig {
            github: Some(base),
            ..AppDeployConfig::default()
        };
        let overrides = DeployOverrides {
            drain_secs: Some(3),
            github: Some(GithubOptions {
                repo: "c/d".to_string(),
                asset_pattern: "y-{arch}".to_string(),
                checksums_name: None,
            }),
            ..DeployOverrides::default()
        };
        let merged = overrides.over(file).unwrap();
        let github = merged.github.unwrap();
        assert_eq!(github.repo, "c/d");
        assert!(github.webhook_workflow_run);
        assert!(github.token.is_none(), "the token is for a/b only");
        assert_eq!(merged.drain, Some(Duration::from_secs(3)));
    }

    #[test]
    fn a_stored_source_of_the_same_repository_keeps_the_token() {
        let mut base = GithubSource::new("a/b", "x-{arch}", None).unwrap();
        base.token = Some(Secret::new("token".to_string()));
        let file = AppDeployConfig {
            github: Some(base),
            ..AppDeployConfig::default()
        };
        let overrides = DeployOverrides {
            github: Some(GithubOptions {
                repo: "A/B".to_string(),
                asset_pattern: "y-{arch}".to_string(),
                checksums_name: None,
            }),
            ..DeployOverrides::default()
        };
        let github = overrides.over(file).unwrap().github.unwrap();
        assert!(github.token.is_some());
    }
}
