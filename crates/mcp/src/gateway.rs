//! A porta entre as ferramentas e o daemon: cada ferramenta vira uma chamada à API `/v1`, que decide
//! o acesso e grava a auditoria. O servidor MCP nunca toca o `Manager` nem o disco.

use std::future::Future;

use serde_json::Value;

/// Uma chamada à API do daemon. O caminho é montado só pelas ferramentas, com nomes já validados.
#[derive(Debug, Clone)]
pub struct ApiRequest {
    pub method: http::Method,
    pub path: String,
    pub body: Option<Value>,
}

impl ApiRequest {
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
        Self {
            method: http::Method::DELETE,
            path: path.into(),
            body: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ApiReply {
    pub status: u16,
    pub body: Value,
}

/// Falha de transporte (o daemon não respondeu) vem como `Err(texto)`; erro de aplicação volta como
/// [`ApiReply`] com o status e o corpo de erro da API.
pub trait Gateway: Send + Sync + 'static {
    /// `origin` são as partes da requisição HTTP que trouxe a chamada MCP, quando houver (no
    /// transporte HTTP é de onde sai o ator já autenticado).
    fn call(
        &self,
        origin: Option<&http::request::Parts>,
        request: ApiRequest,
    ) -> impl Future<Output = Result<ApiReply, String>> + Send;
}
