//! The other end of the Oriel extension: pairs with it, unlocks and locks together with it, and
//! asks it to open and fill a login. Machines with agents come in here as well, as another kind of
//! peer.
//!
//! What arrives here could come from any program of the user. Only a handshake with the keys of a
//! paired peer makes it count, and the user pairs one by comparing five words.

mod agents;
mod carrier;
mod connection;
mod hub;
pub mod manifests;
mod pairings;
mod plain;

pub use agents::{AgentDesk, AgentId, AgentLink, NotUnderstood, SecurityEvent, Serving, Violation};
pub use carrier::{FrameSink, FrameSource};
pub use hub::{Asking, Bridge, BridgeState, Desk, Pairing, PairingProblem};
pub use oriel_endpoint::{EndpointError, Show, folder as endpoint, show};
pub use pairings::{Browser, Machine, PeerRole};
pub use plain::plain;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BridgeError {
    #[error("the file system refused")]
    Storage,
    #[error("no such peer")]
    NotFound,
}
