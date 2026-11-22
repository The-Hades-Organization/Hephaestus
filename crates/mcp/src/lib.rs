//! Servidor MCP do Hephaestus. As ferramentas espelham a CLI e chamam a API `/v1` do daemon por um
//! [`Gateway`]: no transporte stdio o gateway fala pelo socket unix; no HTTP, o daemon o implementa
//! em processo. Autorização e auditoria são sempre as do daemon.

mod gateway;
mod http;
mod tools;
mod unix;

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
pub use tools::{ALL as TOOLS, Failure, Kind, Tool, run as run_tool, valid_app_name};
pub use unix::UnixGateway;

pub const SERVER_NAME: &str = "hephaestus";
const INSTRUCTIONS: &str = "Opera apps numa VPS pelo Hephaestus. Ações destrutivas (stop, restart) \
    pedem confirm igual ao nome da app; toda chamada é auditada com o ator deste servidor.";

/// O servidor MCP, genérico no gateway.
pub struct McpServer<G> {
    gateway: Arc<G>,
}

impl<G> Clone for McpServer<G> {
    fn clone(&self) -> Self {
        Self {
            gateway: Arc::clone(&self.gateway),
        }
    }
}

impl<G: Gateway> McpServer<G> {
    pub fn new(gateway: Arc<G>) -> Self {
        Self { gateway }
    }
}

/// As definições das ferramentas, como o cliente as lista.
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
    McpTool::new(tool.name(), tool.description(), tool.input_schema()).annotate(annotations)
}

/// Resultado de ferramenta: falha da operação volta como erro de ferramenta (o agente lê a
/// mensagem); argumento fora do esquema é erro de protocolo.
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
            .with_instructions(INSTRUCTIONS);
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
        let tool = Tool::parse(&request.name)
            .ok_or_else(|| McpError::invalid_params("ferramenta desconhecida", None))?;
        let args = Value::Object(request.arguments.unwrap_or_default());
        let origin = context.extensions.get::<::http::request::Parts>();
        let outcome = tools::run(self.gateway.as_ref(), origin, tool, args).await;
        outcome_to_result(outcome).map(CallToolResponse::from)
    }
}

/// Sobe um runtime de uma thread e serve o MCP em stdin/stdout até o cliente fechar. É o que
/// `hephaestus mcp` chama.
pub fn run_stdio(socket: impl Into<std::path::PathBuf>) -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("não consegui criar o runtime: {error}"))?;
    runtime.block_on(serve_stdio(socket))
}

pub async fn serve_stdio(socket: impl Into<std::path::PathBuf>) -> Result<(), String> {
    use rmcp::ServiceExt;
    let server = McpServer::new(Arc::new(UnixGateway::new(socket)));
    let running = server
        .serve(rmcp::transport::stdio())
        .await
        .map_err(|error| format!("falha ao iniciar o servidor MCP: {error}"))?;
    running
        .waiting()
        .await
        .map(|_| ())
        .map_err(|error| format!("o servidor MCP terminou com erro: {error}"))
}
