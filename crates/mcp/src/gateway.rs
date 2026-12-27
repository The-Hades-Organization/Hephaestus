//! The door between the tools and the daemon: each tool becomes a call to the `/v1` API, which
//! decides access and writes the audit. The MCP server never touches `Manager` or the disk.

use std::future::Future;

use serde_json::Value;

/// One call to the daemon's API. The path is built only by the tools, with names already validated.
#[derive(Debug, Clone)]
pub struct ApiRequest {
    pub method: http::Method,
    pub path: String,
    pub body: Option<Value>,
}

/// App removal: the daemon waits for the unit to stop (up to 30 s) and may make a final database backup.
pub const REMOVE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(130);

/// Log read: the daemon accepts up to 120 s plus 5 s of slack; the gateway waits a little longer.
pub const LOGS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(130);

impl ApiRequest {
    /// The call's own deadline, when the transport's default does not fit.
    pub fn timeout(&self) -> Option<std::time::Duration> {
        let reads_logs = self.method == http::Method::GET
            && self
                .path
                .split('?')
                .next()
                .is_some_and(|path| path.ends_with("/logs"));
        if reads_logs {
            return Some(LOGS_TIMEOUT);
        }
        let removes_app = self.method == http::Method::DELETE
            && self
                .path
                .strip_prefix("/v1/apps/")
                .is_some_and(|rest| !rest.is_empty() && !rest.contains('/'));
        removes_app.then_some(REMOVE_TIMEOUT)
    }

    /// Body as it goes on the wire: a `Value::String` goes raw (text, the `hephaestus.toml`); any
    /// other value goes as JSON.
    pub fn wire_body(&self) -> Option<String> {
        self.body.as_ref().map(|body| match body {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        })
    }

    pub fn content_type(&self) -> &'static str {
        match self.body {
            Some(Value::String(_)) => "text/plain; charset=utf-8",
            _ => "application/json",
        }
    }

    /// POST with a raw text body, without going through JSON.
    pub fn post_text(path: impl Into<String>, text: impl Into<String>) -> Self {
        Self::post(path, Some(Value::String(text.into())))
    }

    pub fn get(path: impl Into<String>) -> Self {
        Self {
            method: http::Method::GET,
            path: path.into(),
            body: None,
        }
    }

    pub fn post(path: impl Into<String>, body: Option<Value>) -> Self {
        Self {
            method: http::Method::POST,
            path: path.into(),
            body,
        }
    }
}

impl ApiRequest {
    pub fn put(path: impl Into<String>, body: Option<Value>) -> Self {
        Self {
            method: http::Method::PUT,
            path: path.into(),
            body,
        }
    }

    pub fn delete(path: impl Into<String>) -> Self {
        Self::delete_with(path, None)
    }

    pub fn delete_with(path: impl Into<String>, body: Option<Value>) -> Self {
        Self {
            method: http::Method::DELETE,
            path: path.into(),
            body,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ApiReply {
    pub status: u16,
    pub body: Value,
}

/// A transport failure (the daemon did not answer) comes as `Err(text)`; an application error comes
/// back as [`ApiReply`] with the status and the API's error body.
pub trait Gateway: Send + Sync + 'static {
    /// `origin` holds the parts of the HTTP request that brought the MCP call, when there is one
    /// (in the HTTP transport the already authenticated actor comes from it).
    fn call(
        &self,
        origin: Option<&http::request::Parts>,
        request: ApiRequest,
    ) -> impl Future<Output = Result<ApiReply, String>> + Send;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_log_reads_get_the_long_deadline() {
        assert_eq!(
            ApiRequest::get("/v1/apps/ola/logs?lines=3").timeout(),
            Some(LOGS_TIMEOUT)
        );
        assert_eq!(ApiRequest::get("/v1/apps/ola").timeout(), None);
        assert_eq!(ApiRequest::post("/v1/apps/ola/logs", None).timeout(), None);
    }

    #[test]
    fn text_bodies_go_raw_and_json_bodies_stay_json() {
        let text = ApiRequest::post_text("/v1/declarative/plan", "version = 1\n");
        assert_eq!(text.wire_body().as_deref(), Some("version = 1\n"));
        assert_eq!(text.content_type(), "text/plain; charset=utf-8");
        let json = ApiRequest::post("/v1/x", Some(serde_json::json!({"a": 1})));
        assert_eq!(json.wire_body().as_deref(), Some(r#"{"a":1}"#));
        assert_eq!(json.content_type(), "application/json");
        assert_eq!(ApiRequest::get("/v1/x").wire_body(), None);
    }

    #[test]
    fn only_app_removal_gets_the_remove_deadline() {
        assert_eq!(
            ApiRequest::delete_with("/v1/apps/ola", None).timeout(),
            Some(REMOVE_TIMEOUT)
        );
        assert_eq!(ApiRequest::delete("/v1/apps/ola/domain").timeout(), None);
        assert_eq!(ApiRequest::get("/v1/apps/ola").timeout(), None);
    }
}
