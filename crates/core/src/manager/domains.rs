//! Hosts of the apps with the certificate that the proxy serves for each one (`app.read`).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use hephaestus_api::tr;
use hephaestus_api::{CertificateState, DomainList, DomainView};

use super::Manager;
use crate::actor::Caller;
use crate::app::App;
use crate::authz::{PERM_APP_READ, app_resource};
use crate::certificates::without_certificate;
use crate::error::CoreError;

const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
/// Limit for all the hosts of one request; whoever is left is reported as unreachable.
/// A panel that reads a peer waits 5 s by default.
const TOTAL_TIMEOUT: Duration = Duration::from_secs(4);
/// Checks at the same time. Each one holds a thread, and the daemon has few of them.
const MAX_CHECKS: usize = 2;

/// Place of a running check, given back on drop.
struct Slot<'a>(&'a AtomicUsize);

impl<'a> Slot<'a> {
    fn take(running: &'a AtomicUsize) -> Option<Self> {
        let before = running.fetch_add(1, Ordering::AcqRel);
        let slot = Self(running);
        (before < MAX_CHECKS).then_some(slot)
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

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
        let _slot = Slot::take(&self.certificate_checks).ok_or_else(|| {
            CoreError::Conflict(
                tr(
                    "another certificate check is in progress; try again in a moment",
                    "outra checagem de certificados está em andamento; tente de novo em instantes",
                )
                .to_string(),
            )
        })?;
        let deadline = Instant::now() + TOTAL_TIMEOUT;
        // All the hosts live behind the same proxy: when nothing accepts the connection, asking for
        // the others would only add waiting.
        let mut proxy_down = false;
        let mut domains = Vec::new();
        for app in apps {
            for (position, host) in app.domain.iter().chain(&app.aliases).enumerate() {
                let left = deadline.saturating_duration_since(Instant::now());
                let seen = if proxy_down || left.is_zero() {
                    None
                } else {
                    let answer = probe.probe(host, left.min(PROBE_TIMEOUT));
                    proxy_down = answer.is_err();
                    answer.ok()
                };
                let certificate =
                    seen.unwrap_or_else(|| without_certificate(CertificateState::Unreachable));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_check_over_the_limit_is_refused_and_frees_nothing_it_did_not_take() {
        let running = AtomicUsize::new(0);
        let first = Slot::take(&running);
        let second = Slot::take(&running);
        assert!(first.is_some() && second.is_some());
        assert!(Slot::take(&running).is_none());
        assert_eq!(running.load(Ordering::Acquire), 2);
        drop(first);
        assert!(Slot::take(&running).is_some());
    }
}
