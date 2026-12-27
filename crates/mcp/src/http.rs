//! Streamable HTTP transport. The daemon mounts the service and puts it behind Bearer authentication.

use std::sync::Arc;

use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};

use crate::{Gateway, McpServer};

/// Body cap of an MCP message; the tools only receive small arguments.
const MAX_MESSAGE_BYTES: usize = 64 * 1024;

pub type HttpService<G> = StreamableHttpService<McpServer<G>, NeverSessionManager>;

/// No session and with a JSON answer: each call is independent and carries its own Bearer, so the
/// actor is never tied to a session and the daemon keeps no state per client (low RSS).
///
/// The service only accepts a loopback `Host` (rmcp's default, against DNS rebinding): the daemon
/// listens on 127.0.0.1 and a proxy in front must pass on one of those hosts.
pub fn http_service<G: Gateway>(gateway: Arc<G>) -> HttpService<G> {
    let server = McpServer::new(gateway);
    StreamableHttpService::new(
        move || Ok(server.clone()),
        Arc::new(NeverSessionManager::default()),
        StreamableHttpServerConfig::default()
            .with_legacy_session_mode(false)
            .with_json_response(true)
            .with_max_request_body_bytes(MAX_MESSAGE_BYTES),
    )
}
