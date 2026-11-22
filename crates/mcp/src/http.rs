//! Transporte HTTP streamable. O daemon monta o serviço e o põe atrás da autenticação Bearer.

use std::sync::Arc;

use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};

use crate::{Gateway, McpServer};

/// Teto do corpo de uma mensagem MCP; as ferramentas só recebem argumentos pequenos.
const MAX_MESSAGE_BYTES: usize = 64 * 1024;

pub type HttpService<G> = StreamableHttpService<McpServer<G>, NeverSessionManager>;

/// Sem sessão e com resposta JSON: cada chamada é independente e leva o próprio Bearer, então o ator
/// nunca fica preso a uma sessão e o daemon não guarda estado por cliente (RSS baixo).
///
/// O serviço aceita só `Host` de loopback (padrão do rmcp, contra DNS rebinding): o daemon escuta
/// em 127.0.0.1 e um proxy na frente precisa repassar um desses hosts.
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
