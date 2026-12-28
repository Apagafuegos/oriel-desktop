//! Machines with agents. They are paired like browsers, but are another kind of peer: nothing that a
//! browser may ask for can be reached from their connection.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use oriel_ipc_proto::{IpcMessage, NoiseTransport, decode_envelope};
use tokio::sync::mpsc;

use crate::PeerRole;
use crate::carrier::FrameSink;
use crate::connection::{Channel, write};
use crate::hub::{Inbox, LAST_WORDS, Order};

/// Messages that wait on either side of a link.
const QUEUE: usize = 4;

/// Who is on the other side of a connection. Both come from the pairing, whatever the machine says
/// about itself later.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentId {
    pub id: String,
    pub name: String,
}

/// A connection to the machine of an agent, after the handshake and the greetings. Messages are
/// opened, complete and in order. Dropping either end closes it.
pub struct AgentLink {
    pub agent: AgentId,
    pub incoming: mpsc::Receiver<Vec<u8>>,
    /// Sealed and sent in this order.
    pub outgoing: mpsc::Sender<Vec<u8>>,
}

/// The agent has sent something that does not belong to its protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotUnderstood;

pub type Serving = Pin<Box<dyn Future<Output = Result<(), NotUnderstood>> + Send>>;

/// What speaks the protocol of the agents. The bridge only knows its first and its last message.
pub trait AgentDesk: Send + Sync + 'static {
    /// What this side says first. While pairing, it says that the user has compared the words.
    fn greeting(&self) -> Vec<u8>;
    /// The same from the other side.
    fn is_greeting(&self, message: &[u8]) -> bool;
    /// Tells the agent that the user has stopped it.
    fn farewell(&self) -> Vec<u8>;
    /// Called once the local browser bridge is running so the holder can route
    /// approved `ToHolder::BrowserFill` requests to the paired browser extension.
    fn attach_bridge(&self, _bridge: crate::Bridge) {}
    /// Runs until one side ends. The future is dropped when the user stops the agents or removes
    /// this one, and everything that it does has to end with it.
    fn serve(&self, link: AgentLink) -> Serving;
}

/// Somebody has tried what their pairing does not allow. The connection is closed already.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityEvent {
    /// Of the pairing.
    pub id: String,
    pub name: String,
    pub role: PeerRole,
    pub violation: Violation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Violation {
    /// An agent has sent this message, which only a browser may send.
    BrowserMessage(&'static str),
    /// Paired as one kind of peer, and connects as the other.
    WrongRole,
    /// Not a message of the protocol.
    NotUnderstood,
}

/// The name of a message that only browsers and this app say to each other.
///
/// The protocol of the agents has messages of its own, and `postcard` does not say which of the two
/// one belongs to. The three that are `None` here could be a short message of an agent as well. They
/// ask for nothing, so they go on to the desk, which does not know them.
fn browser_message(message: &[u8]) -> Option<&'static str> {
    match decode_envelope(message).ok()?.message {
        IpcMessage::BridgeHello { .. } => Some("bridge/hello"),
        IpcMessage::UnlockRequest { .. } => Some("unlock/request"),
        IpcMessage::UnlockResponse { .. } => Some("unlock/response"),
        IpcMessage::FillOpen { .. } => Some("fill/open"),
        IpcMessage::AgentFillRequest { .. } => Some("agent/fill"),
        IpcMessage::LockBroadcast { .. }
        | IpcMessage::VaultChanged { .. }
        | IpcMessage::AgentFillResult(_) => None,
    }
}

/// What is wrong with a message that an agent may not send.
pub fn violation_of(message: &[u8]) -> Violation {
    browser_message(message).map_or(Violation::NotUnderstood, Violation::BrowserMessage)
}

enum End {
    Ordered(Option<Order>),
    /// The desk has nothing more to do, but its last messages may still wait.
    Served,
    Violated(Violation),
    Broken,
}

/// Carries messages between an agent and the desk until one of them ends, or the user does. Returns
/// what the agent has done wrong.
pub async fn attend(
    agent: AgentId,
    desk: &Arc<dyn AgentDesk>,
    channel: Channel<impl FrameSink>,
    orders: &mut Inbox,
) -> Option<Violation> {
    let Channel {
        transport,
        mut frames,
        mut writer,
    } = channel;
    let transport = Mutex::new(transport);
    let seal = |message: &[u8]| with(&transport, |it| it.seal(message).ok());
    let end = {
        let (to_desk, incoming) = mpsc::channel(QUEUE);
        let (outgoing, mut from_desk) = mpsc::channel::<Vec<u8>>(QUEUE);
        let read = async {
            while let Some(frame) = frames.recv().await {
                // Altered, repeated or out of order.
                let Some(message) = with(&transport, |it| it.open(&frame).ok()) else {
                    return End::Broken;
                };
                if let Some(name) = browser_message(&message) {
                    return End::Violated(Violation::BrowserMessage(name));
                }
                if to_desk.send(message).await.is_err() {
                    // It has ended, and says so itself.
                    return std::future::pending().await;
                }
            }
            End::Broken
        };
        let written = async {
            while let Some(message) = from_desk.recv().await {
                let Some(frame) = seal(&message) else { return };
                if write(&mut writer, &frame).await.is_none() {
                    return;
                }
            }
        };
        tokio::pin!(read, written);
        let mut serving = desk.serve(AgentLink {
            agent,
            incoming,
            outgoing,
        });
        let end = tokio::select! {
            biased;
            order = orders.recv() => End::Ordered(order),
            served = &mut serving => match served {
                Ok(()) => End::Served,
                Err(NotUnderstood) => End::Violated(Violation::NotUnderstood),
            },
            end = &mut read => end,
            () = &mut written => End::Broken,
        };
        drop(serving);
        if matches!(end, End::Served) {
            let _ = tokio::time::timeout(LAST_WORDS, written).await;
        }
        end
    };
    match end {
        End::Violated(violation) => Some(violation),
        End::Ordered(Some(Order::Stop)) => {
            if let Some(frame) = seal(&desk.farewell()) {
                let _ = tokio::time::timeout(LAST_WORDS, writer.send(&frame)).await;
            }
            None
        }
        End::Ordered(_) | End::Served | End::Broken => None,
    }
}

fn with<R>(transport: &Mutex<NoiseTransport>, run: impl FnOnce(&mut NoiseTransport) -> R) -> R {
    run(&mut transport.lock().unwrap_or_else(PoisonError::into_inner))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use oriel_ipc_proto::{IpcEnvelope, encode_envelope};

    use super::*;

    #[test]
    fn what_asks_for_something_is_known_and_the_rest_is_left_to_the_desk() {
        let encode = |it| encode_envelope(&IpcEnvelope::v1(it)).unwrap();
        let unlock = encode(IpcMessage::UnlockRequest {
            request_id: "1".into(),
            reason: "unlock".into(),
            response_key: vec![7; 1216],
        });
        assert_eq!(browser_message(&unlock), Some("unlock/request"));
        // The second message of the agents with an empty search and the number 4.
        assert_eq!(browser_message(&[1, 4, 0]), None);
        assert_eq!(browser_message(b"anything else"), None);
    }
}
