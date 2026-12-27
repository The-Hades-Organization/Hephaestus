//! Hosts of the apps with the certificate that the proxy serves for each one (`app.read`).

use std::time::{Duration, Instant};

use hephaestus_api::{CertificateState, DomainList, DomainView};

use super::Manager;
use crate::actor::Caller;
use crate::app::App;
use crate::authz::{PERM_APP_READ, app_resource};
use crate::certificates::without_certificate;
use crate::error::CoreError;

const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
/// Limit for all the hosts of one request; whoever is left is reported as unreachable.
const TOTAL_TIMEOUT: Duration = Duration::from_secs(8);

impl Manager {
    /// Hosts of every app that the caller can read.
    pub fn list_domains(&self, caller: &Caller) -> Result<DomainList, CoreError> {
        let access = self.access_for(caller)?;
        let apps: Vec<App> = self
            .db
            .list_apps()?
            .into_iter()
            .filter(|app| access.allows(PERM_APP_READ, &app_resource(app.name.as_str())))
            .collect();
        self.probe_hosts(&apps)
    }

    pub fn app_domains(&self, caller: &Caller, name: &str) -> Result<DomainList, CoreError> {
        let (name, _) = self.guard_app(caller, name, PERM_APP_READ)?;
        self.probe_hosts(&[self.load_app(&name)?])
    }

    fn probe_hosts(&self, apps: &[App]) -> Result<DomainList, CoreError> {
        let probe = &self.deploy_runtime()?.certificates;
        let deadline = Instant::now() + TOTAL_TIMEOUT;
        // All the hosts live behind the same proxy: when it does not answer one, asking for the
        // others would only add waiting.
        let mut proxy_down = false;
        let mut domains = Vec::new();
        for app in apps {
            for (position, host) in app.domain.iter().chain(&app.aliases).enumerate() {
                let left = deadline.saturating_duration_since(Instant::now());
                let certificate = if proxy_down || left.is_zero() {
                    without_certificate(CertificateState::Unreachable)
                } else {
                    probe.probe(host, left.min(PROBE_TIMEOUT))
                };
                proxy_down |= certificate.state == CertificateState::Unreachable;
                domains.push(DomainView {
                    app: app.name.to_string(),
                    host: host.to_string(),
                    primary: position == 0,
                    certificate,
                });
            }
        }
        Ok(DomainList { domains })
    }
}
