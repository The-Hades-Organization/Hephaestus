//! The `host` parameter of the read tools: the same tool runs against a peer's API.
//!
//! The server picks the gateway before running the tool, so no tool knows about peers. Only reads
//! go through here; the one that decides access and audits is the peer's daemon, with the role of
//! the configured peer token.

use std::sync::Arc;

use hephaestus_api::ErrorBody;
use hephaestus_api::tr;
use hephaestus_peer::{PeerClient, PeerError, Peers};
use serde_json::Value;

use crate::gateway::{ApiReply, ApiRequest, Gateway};

/// Name of the argument that picks the host of a read tool.
pub const HOST_ARGUMENT: &str = "host";

/// The peers known to this server and the user that the peer's trail records as the origin.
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

    /// Gateway that talks to the peer `name`; a name outside the configuration is an argument error.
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

/// One read call to the peer. The client (token, certificate) is built on each call, inside a
/// blocking thread: the token file is read on the spot and nothing stays in memory between calls.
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

/// Takes `host` out of the arguments (the tools' inputs refuse unknown fields) and returns it.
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

/// Resolves the gateway of an already named peer.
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
