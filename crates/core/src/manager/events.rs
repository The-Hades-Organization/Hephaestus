//! Reading of the timeline and writing of the events that come from audited operations.

use hephaestus_api::tr;
use hephaestus_api::{
    DEFAULT_EVENTS_PAGE, ErrorCode, EventKind, EventPage, EventSummary, EventSummaryRow,
    MAX_EVENTS_PAGE,
};

use super::{Manager, now_ms};
use crate::actor::Caller;
use crate::app::AppName;
use crate::audit::{self, Operation};
use crate::authz::{PERM_APP_READ, app_resource};
use crate::error::CoreError;
use crate::events::EventFilter;
use crate::events::derive::{Audited, from_operation};
use crate::logs::Since;

/// Read request already typed by the edge (instant in UTC ms, kinds of the enum).
#[derive(Debug, Clone, Default)]
pub struct EventsQuery {
    pub since: Option<Since>,
    pub kinds: Vec<EventKind>,
    pub before_id: Option<i64>,
    /// When absent, [`DEFAULT_EVENTS_PAGE`]; above [`MAX_EVENTS_PAGE`] it is refused.
    pub limit: Option<usize>,
}

impl EventsQuery {
    fn page_size(&self) -> Result<usize, CoreError> {
        match self.limit {
            None => Ok(DEFAULT_EVENTS_PAGE),
            Some(limit) if (1..=MAX_EVENTS_PAGE).contains(&limit) => Ok(limit),
            Some(_) => Err(CoreError::invalid(tr(
                "limit out of 1..=200",
                "limit fora de 1..=200",
            ))),
        }
    }
}

impl Manager {
    /// Events of an app (`app.read`; without visibility it answers as if the app did not exist).
    pub fn app_events(
        &self,
        caller: &Caller,
        name: &str,
        query: &EventsQuery,
    ) -> Result<EventPage, CoreError> {
        let limit = query.page_size()?;
        let (name, _) = self.guard_app(caller, name, PERM_APP_READ)?;
        self.load_app(&name)?;
        self.page_of(vec![name], query, limit)
    }

    /// Global feed: events of all the apps that the caller can read.
    pub fn events_feed(
        &self,
        caller: &Caller,
        query: &EventsQuery,
    ) -> Result<EventPage, CoreError> {
        let limit = query.page_size()?;
        let apps = self.readable_apps(caller)?;
        self.page_of(apps, query, limit)
    }

    /// The last notable event of each app that the caller can read (the Fleet).
    pub fn events_summary(&self, caller: &Caller) -> Result<EventSummary, CoreError> {
        let apps = self.readable_apps(caller)?;
        let apps = self
            .db
            .last_notable_events(&apps)?
            .into_iter()
            .map(|last| EventSummaryRow {
                app: last.app.clone(),
                last,
            })
            .collect();
        Ok(EventSummary { apps })
    }

    fn readable_apps(&self, caller: &Caller) -> Result<Vec<AppName>, CoreError> {
        let access = self.access_for(caller)?;
        Ok(self
            .db
            .list_apps()?
            .into_iter()
            .filter(|app| access.allows(PERM_APP_READ, &app_resource(app.name.as_str())))
            .map(|app| app.name)
            .collect())
    }

    fn page_of(
        &self,
        apps: Vec<AppName>,
        query: &EventsQuery,
        limit: usize,
    ) -> Result<EventPage, CoreError> {
        let since_ms = match query.since {
            None => None,
            Some(Since::At(ms)) => Some(ms),
            Some(Since::Ago(window)) => {
                let window = i64::try_from(window.as_millis()).unwrap_or(i64::MAX);
                Some(now_ms(&self.clock)?.saturating_sub(window))
            }
        };
        let filter = EventFilter {
            apps,
            since_ms,
            kinds: query.kinds.clone(),
            before_id: query.before_id,
        };
        let mut events = self.db.events_page(&filter, limit)?;
        let has_more = events.len() > limit;
        events.truncate(limit);
        let next_before_id = has_more
            .then(|| events.last().map(|event| event.id))
            .flatten();
        Ok(EventPage {
            events,
            next_before_id,
        })
    }

    /// Stores the event of an operation that has just entered the trail. The trail is the truth and the event
    /// is derived from it: a failure here becomes a log line, never an error for whoever asked for the
    /// operation.
    pub(super) fn record_event_of(
        &self,
        caller: &Caller,
        operation: Operation,
        params: &serde_json::Value,
        result: Result<(), ErrorCode>,
        audit_hash: Option<&str>,
    ) {
        let Ok(at_ms) = now_ms(&self.clock) else {
            return;
        };
        let audit_id = audit_hash.and_then(|hash| {
            audit::id_of_hash(&self.db, hash)
                .inspect_err(|error| tracing::warn!(error = %error, "events: could not find the trail record"))
                .ok()
                .flatten()
        });
        let audited = Audited {
            operation,
            params,
            result,
            actor: caller.actor.to_string(),
            at_ms,
            audit_id,
        };
        let Some(event) = from_operation(&audited) else {
            return;
        };
        if let Err(error) = self.db.insert_event(&event) {
            tracing::warn!(
                request_id = %caller.request_id,
                operation = operation.as_str(),
                error = %error,
                "events: could not write the operation's event"
            );
        }
    }
}
