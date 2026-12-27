//! Hephaestus MCP server. The tools mirror the CLI and call the daemon's `/v1` API through a
//! [`Gateway`]: on the stdio transport the gateway talks over the unix socket; over HTTP, the
//! daemon implements it in process. Authorization and audit are always the daemon's.

mod gateway;
mod http;
mod peers;
mod tools;
mod unix;

use hephaestus_api::tr;
use std::sync::Arc;

use rmcp::ErrorData as McpError;
use rmcp::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool as McpTool,
    ToolAnnotations,
};
use rmcp::service::{RequestContext, RoleServer};
use serde_json::Value;

pub use gateway::{ApiReply, ApiRequest, Gateway};
pub use http::{HttpService, http_service};
pub use peers::{HOST_ARGUMENT, PeerHosts};
pub use tools::{ALL as TOOLS, Failure, Kind, Tool, run as run_tool, valid_app_name};
pub use unix::UnixGateway;

pub const SERVER_NAME: &str = "hephaestus";
fn instructions() -> &'static str {
    tr(
        "Operates apps on a VPS through Hephaestus. Destructive actions (stop, restart) \
 ask for confirm equal to the app name; every call is audited with this server's \
 actor.",
        "Opera apps numa VPS pelo Hephaestus. Ações destrutivas (stop, restart) pedem \
 confirm igual ao nome da app; toda chamada é auditada com o ator deste servidor.",
    )
}

/// The MCP server, generic over the gateway.
pub struct McpServer<G> {
    gateway: Arc<G>,
    peers: Option<Arc<PeerHosts>>,
}

impl<G> Clone for McpServer<G> {
    fn clone(&self) -> Self {
        Self {
            gateway: Arc::clone(&self.gateway),
            peers: self.peers.clone(),
        }
    }
}

impl<G: Gateway> McpServer<G> {
    pub fn new(gateway: Arc<G>) -> Self {
        Self {
            gateway,
            peers: None,
        }
    }

    /// Connects the `host` parameter of the read tools to the configured peers.
    #[must_use]
    pub fn with_peers(mut self, peers: Arc<PeerHosts>) -> Self {
        self.peers = Some(peers);
        self
    }

    /// Runs the tool on the local host or, with `host` in the arguments, on the chosen peer. Only
    /// reads cross to a peer; the peer's daemon decides access and audits.
    pub async fn dispatch(
        &self,
        origin: Option<&::http::request::Parts>,
        tool: Tool,
        mut args: Value,
    ) -> Result<Value, Failure> {
        let host = peers::take_host(&mut args).map_err(Failure::BadArguments)?;
        let Some(host) = host else {
            return tools::run(self.gateway.as_ref(), origin, tool, args).await;
        };
        if tool.kind() != Kind::Read {
            return Err(Failure::BadArguments(
                tr(
                    "host is only valid for read tools",
                    "host só vale para ferramentas de leitura",
                )
                .to_string(),
            ));
        }
        let gateway = peers::gateway_for(self.peers.as_ref(), &host).map_err(Failure::Failed)?;
        tools::run(&gateway, origin, tool, args).await
    }
}

/// The definitions of the tools, as the client lists them.
pub fn tool_definitions() -> Vec<McpTool> {
    TOOLS.into_iter().map(definition).collect()
}

fn definition(tool: Tool) -> McpTool {
    let annotations = match tool.kind() {
        Kind::Read => ToolAnnotations::default().read_only(true),
        Kind::Write => ToolAnnotations::default()
            .read_only(false)
            .destructive(false),
        Kind::Destructive => ToolAnnotations::default()
            .read_only(false)
            .destructive(true),
    };
    let mut schema = tool.input_schema();
    if tool.kind() == Kind::Read {
        schema = with_host_property(schema);
    }
    McpTool::new(tool.name(), tool.description(), schema).annotate(annotations)
}

/// Adds the optional `host` argument to the schema of a read tool.
fn with_host_property(
    mut schema: serde_json::Map<String, Value>,
) -> serde_json::Map<String, Value> {
    let host = serde_json::json!({
        "type": "string",
        "description": tr("Name of a configured peer (`hephaestus peers list`); without it, the local host.", "Nome de um par configurado (`hephaestus peers list`); sem ele, o host local.")
    });
    if let Some(Value::Object(properties)) = schema.get_mut("properties") {
        properties.insert(HOST_ARGUMENT.to_string(), host);
    } else {
        schema.insert(
            "properties".to_string(),
            serde_json::json!({ HOST_ARGUMENT: host }),
        );
    }
    schema
}

/// Tool result: a failure of the operation comes back as a tool error (the agent reads the
/// message); an argument outside the schema is a protocol error.
pub fn outcome_to_result(outcome: Result<Value, Failure>) -> Result<CallToolResult, McpError> {
    match outcome {
        Ok(value) => {
            let mut result = CallToolResult::success(vec![ContentBlock::text(value.to_string())]);
            if value.is_object() {
                result.structured_content = Some(value);
            }
            Ok(result)
        }
        Err(Failure::BadArguments(message)) => Err(McpError::invalid_params(message, None)),
        Err(Failure::Failed(message)) => {
            Ok(CallToolResult::error(vec![ContentBlock::text(message)]))
        }
    }
}

impl<G: Gateway> ServerHandler for McpServer<G> {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_instructions(instructions());
        info.server_info = Implementation::new(SERVER_NAME, env!("CARGO_PKG_VERSION"));
        info
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(tool_definitions()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let tool = Tool::parse(&request.name).ok_or_else(|| {
            McpError::invalid_params(tr("unknown tool", "ferramenta desconhecida"), None)
        })?;
        let args = Value::Object(request.arguments.unwrap_or_default());
        let origin = context.extensions.get::<::http::request::Parts>();
        let outcome = self.dispatch(origin, tool, args).await;
        outcome_to_result(outcome).map(CallToolResponse::from)
    }
}

/// Starts a single-thread runtime and serves MCP on stdin/stdout until the client closes. This is
/// what `hephaestus mcp` calls.
pub fn run_stdio(
    socket: impl Into<std::path::PathBuf>,
    peers: Option<Arc<PeerHosts>>,
) -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| {
            tr!(
                "could not create the runtime: {error}",
                "não consegui criar o runtime: {error}"
            )
        })?;
    runtime.block_on(serve_stdio(socket, peers))
}

pub async fn serve_stdio(
    socket: impl Into<std::path::PathBuf>,
    peers: Option<Arc<PeerHosts>>,
) -> Result<(), String> {
    use rmcp::ServiceExt;
    let mut server = McpServer::new(Arc::new(UnixGateway::new(socket)));
    if let Some(peers) = peers {
        server = server.with_peers(peers);
    }
    let running = server
        .serve(rmcp::transport::stdio())
        .await
        .map_err(|error| {
            tr!(
                "could not start the MCP server: {error}",
                "falha ao iniciar o servidor MCP: {error}"
            )
        })?;
    running.waiting().await.map(|_| ()).map_err(|error| {
        tr!(
            "the MCP server ended with an error: {error}",
            "o servidor MCP terminou com erro: {error}"
        )
    })
}
