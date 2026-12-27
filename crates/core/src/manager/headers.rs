//! Response headers per domain: writes to the database and rebuilds the route in Caddy; if Caddy
//! refuses, the database goes back to what it was.

use hephaestus_api::tr;
use hephaestus_api::{HeaderList, HeaderRequest, HeaderView};

use super::{Manager, now_ms};
use crate::actor::Caller;
use crate::app::{App, AppName, Domain};
use crate::audit::Operation;
use crate::authz::{PERM_APP_MANAGE, PERM_APP_READ};
use crate::error::CoreError;
use crate::headers::{ResponseHeader, parse_name};

fn view_of(headers: Vec<ResponseHeader>) -> HeaderList {
    HeaderList {
        headers: headers
            .into_iter()
            .map(|header| HeaderView {
                host: header.host.to_string(),
                name: header.name,
                value: header.value,
            })
            .collect(),
    }
}

/// The host must be the primary or an alias of the app: a header for someone else's host is never
/// applied.
fn owned_host(app: &App, host: &str) -> Result<Domain, CoreError> {
    let host = Domain::parse(host)?;
    if app.domain.as_ref() == Some(&host) || app.aliases.contains(&host) {
        Ok(host)
    } else {
        Err(CoreError::Conflict(
            tr(
                "the host is neither the primary domain nor an alias of this app",
                "o host não é o domínio principal nem um alias deste app",
            )
            .to_string(),
        ))
    }
}

impl Manager {
    pub fn list_headers(&self, caller: &Caller, name: &str) -> Result<HeaderList, CoreError> {
        let (name, _) = self.guard_app(caller, name, PERM_APP_READ)?;
        self.load_app(&name)?;
        Ok(view_of(self.db.list_headers(&name)?))
    }

    /// Sets the header of a host; `value: None` removes it from the app's response.
    pub fn set_header(
        &self,
        caller: &Caller,
        name: &str,
        request: &HeaderRequest,
    ) -> Result<HeaderList, CoreError> {
        let (name, allowed) = self.guard_app(caller, name, PERM_APP_MANAGE)?;
        let params = serde_json::json!({
            "app": name.as_str(),
            "host": request.host,
            "name": request.name,
            "value": request.value,
        });
        self.run_mutation(
            caller,
            &allowed.explanation,
            Operation::DomainHeaderSet,
            params,
            || {
                let _lock = self.lock_app(&name)?;
                let app = self.load_app(&name)?;
                let host = owned_host(&app, &request.host)?;
                let header = ResponseHeader::parse(host, &request.name, request.value.as_deref())?;
                self.change_headers(&app, |now| self.db.put_header(&app.name, &header, now))
            },
        )?;
        self.list_headers(caller, name.as_str())
    }

    /// Removes the rule from the host (the header comes from the app again); one that does not
    /// exist is not an error.
    pub fn unset_header(
        &self,
        caller: &Caller,
        name: &str,
        host: &str,
        header: &str,
    ) -> Result<HeaderList, CoreError> {
        let (name, allowed) = self.guard_app(caller, name, PERM_APP_MANAGE)?;
        let params = serde_json::json!({ "app": name.as_str(), "host": host, "name": header });
        self.run_mutation(
            caller,
            &allowed.explanation,
            Operation::DomainHeaderUnset,
            params,
            || {
                let _lock = self.lock_app(&name)?;
                let app = self.load_app(&name)?;
                let host = owned_host(&app, host)?;
                let header = parse_name(header)?;
                let exists = self
                    .db
                    .list_headers(&app.name)?
                    .iter()
                    .any(|rule| rule.host == host && rule.name == header);
                if !exists {
                    return Ok(());
                }
                self.change_headers(&app, |_| {
                    self.db.delete_header(&app.name, &host, &header).map(|_| ())
                })
            },
        )?;
        self.list_headers(caller, name.as_str())
    }

    /// Apps with stored rules that are no longer applied, each with its `host: header` list.
    pub fn ignored_headers(&self) -> Result<Vec<(AppName, Vec<String>)>, CoreError> {
        let mut found = Vec::new();
        for app in self.db.list_apps()? {
            let rules: Vec<String> = self
                .db
                .list_headers(&app.name)?
                .iter()
                .filter(|rule| rule.is_ignored())
                .map(|rule| format!("{}: {}", rule.host, rule.name))
                .collect();
            if !rules.is_empty() {
                found.push((app.name, rules));
            }
        }
        Ok(found)
    }

    /// Sends the current route of the app to Caddy, which otherwise keeps the one it has. `false`
    /// when there is nothing to send: the app is gone or has no domain, or Caddy is not configured.
    /// `Conflict` while a deploy of the app is running: the deploy may be about to change the route.
    pub fn rebuild_route(&self, name: &AppName) -> Result<bool, CoreError> {
        let _lock = self.lock_app(name)?;
        let has_caddy = self.deploy.as_ref().is_some_and(|d| d.caddy.is_some());
        match self.db.get_app(name)? {
            Some(app) if has_caddy && app.domain.is_some() => self.sync_route(&app).map(|()| true),
            _ => Ok(false),
        }
    }

    /// Applies `write` to the database, rebuilds the route and, if Caddy refuses, restores the
    /// headers. The caller holds the app's lock.
    fn change_headers(
        &self,
        app: &App,
        write: impl FnOnce(i64) -> Result<(), CoreError>,
    ) -> Result<(), CoreError> {
        let runtime = self.deploy_runtime()?;
        if runtime.caddy.is_none() {
            return Err(CoreError::Unavailable(
                tr("Caddy is not configured", "Caddy não configurado").to_string(),
            ));
        }
        let now = now_ms(&self.clock)?;
        let saved = self.db.list_headers(&app.name)?;
        write(now)?;
        if let Err(error) = self.sync_route(app) {
            restore(self, &app.name, &saved, now);
            return Err(error);
        }
        Ok(())
    }
}

fn restore(manager: &Manager, app: &AppName, saved: &[ResponseHeader], now: i64) {
    if let Err(error) = manager.db.replace_headers(app, saved, now) {
        tracing::error!(app = %app, error = %error, "could not undo the headers");
    }
}
