//! Pares: outros hosts Hephaestus que este painel, esta CLI ou este MCP consultam e operam.
//!
//! Cada host continua com o próprio daemon, que decide acesso e audita. Aqui só existe o lado que
//! chama: a configuração (`[[peers]]`), o token lido de um arquivo 0600 e o cliente HTTPS da rota
//! `/peer/v1/...`. Toda chamada tem timeout explícito, teto de resposta e erro curto, sem o token.

mod client;
mod config;
mod error;

pub use client::{PeerClient, PeerStatus};
pub use config::{PeerConfig, Peers};
pub use error::PeerError;

/// Prefixo da rota de par no daemon remoto.
pub const PEER_PREFIX: &str = "/peer";
/// Cabeçalho que diz ao par qual usuário do painel de origem agiu.
pub const ORIGIN_USER_HEADER: &str = "x-hephaestus-origin-user";
