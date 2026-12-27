//! O parâmetro `host` das ferramentas de leitura: a mesma ferramenta roda contra a API de um par.
//!
//! O servidor escolhe o gateway antes de executar a ferramenta, então nenhuma ferramenta sabe de
//! pares. Só leitura passa por aqui; quem decide o acesso e audita é o daemon do par, com o papel do
//! token de par configurado.

use std::sync::Arc;

use hephaestus_api::ErrorBody;
use hephaestus_api::tr;
use hephaestus_peer::{PeerClient, PeerError, Peers};
use serde_json::Value;

use crate::gateway::{ApiReply, ApiRequest, Gateway};

/// Nome do argumento que escolhe o host de uma ferramenta de leitura.
pub const HOST_ARGUMENT: &str = "host";

/// Os pares conhecidos por este servidor e o usuário que a trilha do par registra como origem.
#[derive(Debug)]
pub struct PeerHosts {
    peers: Peers,
    origin_user: String,
}

impl PeerHosts {
    pub fn new(peers: Peers, origin_user: impl Into<String>) -> Self {
        Self {
            peers,
            origin_user: origin_user.into(),
        }
    }

    /// Gateway que fala com o par `name`; nome fora da configuração é erro de argumento.
    pub(crate) fn gateway(&self, name: &str) -> Result<PeerGateway, String> {
        let config = self
            .peers
            .get(name)
            .ok_or_else(|| tr!("unknown peer: {name}", "par desconhecido: {name}"))?
            .clone();
        Ok(PeerGateway {
            config,
            origin_user: self.origin_user.clone(),
        })
    }
}

/// Uma chamada de leitura ao par. O cliente (token, certificado) é montado a cada chamada, dentro
/// de uma thread de bloqueio: o arquivo de token é lido na hora e nada fica em memória entre elas.
pub(crate) struct PeerGateway {
    config: hephaestus_peer::PeerConfig,
    origin_user: String,
}

impl Gateway for PeerGateway {
    async fn call(
        &self,
        _origin: Option<&http::request::Parts>,
        request: ApiRequest,
    ) -> Result<ApiReply, String> {
        if request.method != http::Method::GET {
            return Err(tr(
                "only reads go through a peer",
                "só leitura passa por um par",
            )
            .to_string());
        }
        let config = self.config.clone();
        let origin_user = self.origin_user.clone();
        let path = request.path;
        let outcome = tokio::task::spawn_blocking(move || {
            let client = PeerClient::new(&config, &origin_user)?;
            client.get::<Value>(&path)
        })
        .await
        .map_err(|error| {
            tr!(
                "the call to the peer failed: {error}",
                "a chamada ao par falhou: {error}"
            )
        })?;
        match outcome {
            Ok(body) => Ok(ApiReply { status: 200, body }),
            Err(PeerError::Api {
                status,
                code: Some(code),
                message,
            }) => Ok(ApiReply {
                status,
                body: serde_json::to_value(ErrorBody { code, message }).map_err(|error| {
                    tr!(
                        "the peer's error does not serialize: {error}",
                        "erro do par não serializa: {error}"
                    )
                })?,
            }),
            Err(error) => Err(error.short()),
        }
    }
}

/// Tira `host` dos argumentos (as entradas das ferramentas recusam campo desconhecido) e o devolve.
pub(crate) fn take_host(args: &mut Value) -> Result<Option<String>, String> {
    let Some(map) = args.as_object_mut() else {
        return Ok(None);
    };
    match map.remove(HOST_ARGUMENT) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(name)) if !name.is_empty() => Ok(Some(name)),
        Some(_) => Err(tr(
            "host must be the name of a peer, as text",
            "host deve ser o nome de um par, em texto",
        )
        .to_string()),
    }
}

/// Resolve o gateway de um par já nomeado.
pub(crate) fn gateway_for(
    hosts: Option<&Arc<PeerHosts>>,
    name: &str,
) -> Result<PeerGateway, String> {
    hosts
        .ok_or_else(|| tr!("unknown peer: {name}", "par desconhecido: {name}"))?
        .gateway(name)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn host_is_removed_from_the_arguments() {
        let mut args = json!({"app": "ola", "host": "oracle"});
        assert_eq!(take_host(&mut args), Ok(Some("oracle".to_string())));
        assert_eq!(args, json!({"app": "ola"}));
    }

    #[test]
    fn missing_or_null_host_means_local() {
        assert_eq!(take_host(&mut json!({})), Ok(None));
        assert_eq!(take_host(&mut json!({"host": null})), Ok(None));
    }

    #[test]
    fn empty_or_non_text_host_is_refused() {
        assert!(take_host(&mut json!({"host": ""})).is_err());
        assert!(take_host(&mut json!({"host": 3})).is_err());
    }

    #[test]
    fn unknown_peer_is_refused_without_any_configured() {
        assert!(gateway_for(None, "oracle").is_err());
    }
}
