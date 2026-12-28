//! One connection. Any message that is not exactly the next one ends it.

use std::sync::Arc;
use std::time::Duration;

use oriel_ipc_proto::{
    IpcEnvelope, IpcMessage, NoiseTransport, decode_envelope, encode_envelope, responder_finish,
    responder_step,
};
use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::PeerRole;
use crate::agents::{AgentDesk, Violation, attend, violation_of};
use crate::carrier::{FrameSink, FrameSource};
use crate::hub::{Admission, Claim, Hub, Inbox, Order, Paired};

pub const HANDSHAKE: Duration = Duration::from_secs(10);

/// Somebody who never reads must not keep the connection open for ever.
pub async fn write(to: &mut impl FrameSink, frame: &[u8]) -> Option<()> {
    timeout(HANDSHAKE, to.send(frame)).await.ok()?
}

/// The encrypted channel after a handshake.
pub struct Channel<K> {
    pub transport: NoiseTransport,
    /// Read on their own, because giving up in the middle of one would lose its beginning.
    pub frames: mpsc::Receiver<Vec<u8>>,
    pub writer: K,
}
impl<K: FrameSink> Channel<K> {
    async fn send_plain(&mut self, message: &[u8]) -> Option<()> {
        let sealed = self.transport.seal(message).ok()?;
        write(&mut self.writer, &sealed).await
    }

    async fn send(&mut self, message: IpcMessage) -> Option<()> {
        let message = encode_envelope(&IpcEnvelope::v1(message)).ok()?;
        self.send_plain(&message).await
    }

    fn read(&mut self, frame: &[u8]) -> Option<IpcMessage> {
        let plain = self.transport.open(frame).ok()?;
        decode_envelope(&plain).ok().map(|it| it.message)
    }
}

/// How both sides say hello. After a pairing, that also says that the user has compared the words.
enum Greeting {
    Browser,
    Agent(Arc<dyn AgentDesk>),
}

impl Greeting {
    fn of(role: PeerRole, hub: &Hub) -> Option<Self> {
        Some(match role {
            PeerRole::Browser => Self::Browser,
            PeerRole::Agent => Self::Agent(hub.agents.clone()?),
        })
    }

    async fn say(&self, channel: &mut Channel<impl FrameSink>) -> Option<()> {
        match self {
            Self::Browser => {
                let hello = IpcMessage::BridgeHello {
                    client_name: "oriel-desktop".to_owned(),
                    client_version: env!("CARGO_PKG_VERSION").to_owned(),
                };
                channel.send(hello).await
            }
            Self::Agent(desk) => channel.send_plain(&desk.greeting()).await,
        }
    }

    /// `None` if the frame did not come from the other side as it is. Otherwise whether it is a
    /// greeting, and if not, what is wrong with it.
    fn hear(
        &self,
        channel: &mut Channel<impl FrameSink>,
        frame: &[u8],
    ) -> Option<Result<(), Violation>> {
        let message = channel.transport.open(frame).ok()?;
        let is_greeting = match self {
            Self::Browser => {
                let message = decode_envelope(&message).ok()?.message;
                matches!(message, IpcMessage::BridgeHello { .. })
            }
            Self::Agent(desk) => desk.is_greeting(&message),
        };
        Some(if is_greeting {
            Ok(())
        } else {
            Err(violation_of(&message))
        })
    }
}

/// Until either side ends it.
pub async fn run(
    hub: &Arc<Hub>,
    id: u64,
    claim: Claim,
    mut reader: impl FrameSource,
    mut writer: impl FrameSink,
    mut orders: Inbox,
) {
    let handshake = shake_hands(hub, id, &claim, &mut reader, &mut writer);
    let done = tokio::select! {
        done = handshake => done,
        // There is nothing else to be told yet.
        _ = orders.recv() => None,
    };
    let Some((transport, admission)) = done else {
        return;
    };
    let (sender, frames) = mpsc::channel(4);
    let reading = tokio::spawn(async move {
        while let Some(frame) = reader.next().await {
            if sender.send(frame).await.is_err() {
                return;
            }
        }
    });
    let channel = Channel {
        transport,
        frames,
        writer,
    };
    talk(hub, id, claim.role, admission, channel, &mut orders).await;
    reading.abort();
}

async fn shake_hands(
    hub: &Arc<Hub>,
    id: u64,
    claim: &Claim,
    reader: &mut impl FrameSource,
    writer: &mut impl FrameSink,
) -> Option<(NoiseTransport, Admission)> {
    let first = timeout(HANDSHAKE, reader.next()).await.ok()??;
    let (identity, has_try) = hub.begin(id, claim.role).await?;
    let (state, second) = responder_step(&identity, &first).ok()?;
    write(writer, &second).await?;
    let third = timeout(HANDSHAKE, reader.next()).await.ok()??;
    // Whose keys these are is checked right after.
    let transport = responder_finish(state, &identity, &third, None).ok()?;
    let peer = transport.peer_id().to_bytes().ok()?;
    let admission = hub.admit(id, &peer, transport.fingerprint(), claim)?;
    debug_assert!(has_try || matches!(admission, Admission::Known(_)));
    Some((transport, admission))
}

async fn talk(
    hub: &Arc<Hub>,
    id: u64,
    role: PeerRole,
    admission: Admission,
    mut channel: Channel<impl FrameSink>,
    orders: &mut Inbox,
) -> Option<()> {
    let greeting = Greeting::of(role, hub)?;
    let paired = match admission {
        Admission::Known(paired) => {
            let greet = async {
                greeting.say(&mut channel).await?;
                let first = timeout(HANDSHAKE, channel.frames.recv()).await.ok()??;
                greeting.hear(&mut channel, &first)
            };
            let greeted = tokio::select! {
                done = greet => done?,
                // It was removed before it has said anything.
                _ = orders.recv() => return None,
            };
            if let (Err(violation), Paired::Agent(it)) = (greeted, &paired) {
                hub.alarm(it.id.clone(), it.name.clone(), role, violation);
            }
            greeted.ok()?;
            paired
        }
        Admission::Pairing => compare(hub, id, &greeting, &mut channel, orders).await?,
    };
    // Whoever this is was decided by the pairing. From here on, the two have nothing in common.
    match (paired, greeting) {
        (Paired::Browser(browser), Greeting::Browser) => {
            hub.opened(id, PeerRole::Browser, &browser);
            serve_browser(hub, id, &mut channel, orders).await
        }
        (Paired::Agent(agent), Greeting::Agent(desk)) => {
            hub.opened(id, PeerRole::Agent, &agent.id);
            let violation = attend(agent.clone(), &desk, channel, orders).await;
            if let Some(violation) = violation {
                hub.alarm(agent.id, agent.name, PeerRole::Agent, violation);
            }
            None
        }
        _ => None,
    }
}

async fn serve_browser(
    hub: &Arc<Hub>,
    id: u64,
    channel: &mut Channel<impl FrameSink>,
    orders: &mut Inbox,
) -> Option<()> {
    loop {
        tokio::select! {
            // What was asked for before the end is still sent.
            biased;
            order = orders.recv() => match order? {
                Order::Send(message) => channel.send(message).await?,
                Order::Confirm => {}
                Order::Stop | Order::Close => return None,
            },
            frame = channel.frames.recv() => match channel.read(&frame?)? {
                IpcMessage::UnlockRequest { request_id, response_key, .. } => {
                    hub.unlock(id, request_id, response_key);
                }
                IpcMessage::LockBroadcast { .. } => hub.locked_by(id),
                // Agents cannot ask this app to fill anything yet, so nobody waits for it.
                IpcMessage::AgentFillResult(_) => {}
                _ => return None,
            },
        }
    }
}

/// Waits until both users have said that the words are the same. Returns the new peer. The hub
/// closes the connection when it takes too long.
async fn compare(
    hub: &Arc<Hub>,
    id: u64,
    greeting: &Greeting,
    channel: &mut Channel<impl FrameSink>,
    orders: &mut Inbox,
) -> Option<Paired> {
    let (mut is_confirmed, mut has_hello) = (false, false);
    while !(is_confirmed && has_hello) {
        tokio::select! {
            biased;
            order = orders.recv() => match order? {
                Order::Confirm if !is_confirmed => {
                    is_confirmed = true;
                    greeting.say(channel).await?;
                }
                _ => return None,
            },
            frame = channel.frames.recv() => {
                if has_hello {
                    return None;
                }
                greeting.hear(channel, &frame?)?.ok()?;
                has_hello = true;
            }
        }
    }
    let peer = channel.transport.peer_id().to_bytes().ok()?;
    hub.pair(id, &peer)
}
