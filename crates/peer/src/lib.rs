//! Peers: other Hephaestus hosts that this panel, this CLI or this MCP query and operate.
//!
//! Each host keeps its own daemon, which decides access and audits. Only the calling side exists
//! here: the configuration (`[[peers]]`), the token read from a 0600 file and the HTTPS client of
//! the `/peer/v1/...` route. Every call has an explicit timeout, a cap on the answer and a short
//! error, without the token.

mod client;
mod config;
mod error;

pub use client::{PeerClient, PeerStatus};
pub use config::{PeerConfig, Peers};
pub use error::PeerError;

/// Prefix of the peer route on the remote daemon.
pub const PEER_PREFIX: &str = "/peer";
/// Header that tells the peer which user of the origin panel acted.
pub const ORIGIN_USER_HEADER: &str = "x-hephaestus-origin-user";
