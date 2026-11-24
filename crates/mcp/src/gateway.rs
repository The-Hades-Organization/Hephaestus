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

/// Remoção de app: o daemon espera a unit parar (até 30 s) e pode fazer um backup final do banco.
pub const REMOVE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(130);

/// Leitura de logs: o daemon aceita até 120 s e mais 5 s de margem; o gateway espera um pouco além.
pub const LOGS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(130);

impl ApiRequest {
    /// Prazo próprio da chamada, quando o padrão do transporte não serve.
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

    /// Corpo como vai ao fio: um `Value::String` segue cru (texto, o `hephaestus.toml`); qualquer
    /// outro valor segue como JSON.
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

    /// POST com corpo de texto cru, sem passar por JSON.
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
