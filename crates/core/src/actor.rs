use std::fmt;

use crate::error::CoreError;
use hephaestus_api::tr;

const MAX_LABEL: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interface {
    Cli,
    Panel,
    Mcp,
    /// Panel of another host, through the peer route.
    Peer,
    /// GitHub webhook, authenticated by HMAC.
    Webhook,
    System,
}

impl Interface {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cli => "cli",
            Self::Panel => "panel",
            Self::Mcp => "mcp",
            Self::Peer => "peer",
            Self::Webhook => "webhook",
            Self::System => "system",
        }
    }
}

/// Who acts, in the audit format: `cli:<OS user>`, `panel:<user>`, `mcp:<token name>` or `system`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Actor {
    Cli(String),
    Panel(String),
    Mcp(String),
    /// `peer:<origin host>/<panel user>`. The host is the name of the peer token (decided by the server); the
    /// user is what the origin panel declares. The role comes from the token, never from SQLite, and never
    /// goes above `operator`.
    Peer {
        host: String,
        user: String,
        role: PeerRole,
    },
    /// `github:<owner>/<repo>`: the repository that signed the webhook.
    Github(String),
    System,
}

/// Role that the peer token grants. There is no `Admin`: a peer never manages grants or env.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PeerRole {
    #[default]
    Reader,
    Operator,
}

impl PeerRole {
    /// The name of the role in the Strig catalog.
    pub const fn role_name(self) -> &'static str {
        match self {
            Self::Reader => crate::authz::ROLE_READER,
            Self::Operator => crate::authz::ROLE_OPERATOR,
        }
    }
}

fn valid_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= MAX_LABEL
        && label
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

impl Actor {
    pub fn cli(user: &str) -> Result<Self, CoreError> {
        Self::labeled(user).map(Self::Cli)
    }

    pub fn panel(user: &str) -> Result<Self, CoreError> {
        Self::labeled(user).map(Self::Panel)
    }

    pub fn mcp(token_name: &str) -> Result<Self, CoreError> {
        Self::labeled(token_name).map(Self::Mcp)
    }

    pub fn peer(host: &str, user: &str, role: PeerRole) -> Result<Self, CoreError> {
        Ok(Self::Peer {
            host: Self::labeled(host)?,
            user: Self::labeled(user)?,
            role,
        })
    }

    pub fn github(repo: &str) -> Result<Self, CoreError> {
        if crate::deploy::github::valid_repo(repo) {
            Ok(Self::Github(repo.to_string()))
        } else {
            Err(CoreError::invalid(tr(
                "invalid repository name",
                "nome de repositório inválido",
            )))
        }
    }

    fn labeled(label: &str) -> Result<String, CoreError> {
        if valid_label(label) {
            Ok(label.to_string())
        } else {
            Err(CoreError::invalid(tr(
                "invalid actor name",
                "nome de ator inválido",
            )))
        }
    }

    pub fn parse(text: &str) -> Result<Self, CoreError> {
        match text.split_once(':') {
            Some(("cli", name)) => Self::cli(name),
            Some(("panel", name)) => Self::panel(name),
            Some(("mcp", name)) => Self::mcp(name),
            Some(("github", repo)) => Self::github(repo),
            None if text == "system" => Ok(Self::System),
            _ => Err(CoreError::invalid(tr("unknown actor", "ator desconhecido"))),
        }
    }

    pub fn interface(&self) -> Interface {
        match self {
            Self::Cli(_) => Interface::Cli,
            Self::Panel(_) => Interface::Panel,
            Self::Mcp(_) => Interface::Mcp,
            Self::Peer { .. } => Interface::Peer,
            Self::Github(_) => Interface::Webhook,
            Self::System => Interface::System,
        }
    }
}

impl fmt::Display for Actor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cli(name) => write!(f, "cli:{name}"),
            Self::Panel(name) => write!(f, "panel:{name}"),
            Self::Mcp(name) => write!(f, "mcp:{name}"),
            Self::Peer { host, user, .. } => write!(f, "peer:{host}/{user}"),
            Self::Github(repo) => write!(f, "github:{repo}"),
            Self::System => f.write_str("system"),
        }
    }
}

/// Who calls and in which request, for the audit trail and the logs.
#[derive(Debug, Clone)]
pub struct Caller {
    pub actor: Actor,
    pub request_id: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_round_trips_each_kind() {
        for text in [
            "cli:alice",
            "panel:bob",
            "mcp:ci-token",
            "github:acme/loja",
            "system",
        ] {
            assert_eq!(Actor::parse(text).unwrap().to_string(), text);
        }
    }

    #[test]
    fn parse_rejects_unknown_kind_and_bad_label() {
        for text in [
            "",
            "root",
            "http:x",
            "cli:",
            "cli:a b",
            "cli:a/../b",
            "system:x",
        ] {
            assert!(Actor::parse(text).is_err(), "{text:?} deveria falhar");
        }
    }

    #[test]
    fn peer_actor_names_origin_host_and_user() {
        let actor = Actor::peer("vps-b", "alice", PeerRole::Reader).unwrap();
        assert_eq!(actor.to_string(), "peer:vps-b/alice");
        assert_eq!(actor.interface(), Interface::Peer);
    }

    #[test]
    fn peer_actor_rejects_bad_labels_and_is_not_parseable() {
        assert!(Actor::peer("a/b", "u", PeerRole::Reader).is_err());
        assert!(Actor::peer("h", "", PeerRole::Reader).is_err());
        // No way to assign grants or roles to a peer.
        assert!(Actor::parse("peer:vps-b/alice").is_err());
    }

    #[test]
    fn label_has_a_length_cap() {
        assert!(Actor::cli(&"a".repeat(MAX_LABEL)).is_ok());
        assert!(Actor::cli(&"a".repeat(MAX_LABEL + 1)).is_err());
    }
}
