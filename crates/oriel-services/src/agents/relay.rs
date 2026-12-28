//! Blind WebSocket relay carrier (`FrameSource` + `FrameSink`) connecting
//! `oriel-desktop` to `oriel-server`'s `/api/v1/relay/ws` and `/api/v1/relay/pair/ws`.
//!
//! Only opaque Noise handshake and ciphertext frames cross this module.

use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use oriel_bridge::{Bridge, FrameSink, FrameSource};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Reads binary WebSocket frames from `oriel-server`'s blind relay.
pub struct WsFrameSource(SplitStream<WsStream>);

/// Writes binary WebSocket frames to `oriel-server`'s blind relay.
pub struct WsFrameSink(SplitSink<WsStream, Message>);

impl FrameSource for WsFrameSource {
    async fn next(&mut self) -> Option<Vec<u8>> {
        while let Some(item) = self.0.next().await {
            match item {
                Ok(Message::Binary(bytes)) => return Some(bytes.to_vec()),
                Ok(Message::Ping(_) | Message::Pong(_)) => {}
                _ => return None,
            }
        }
        None
    }
}

impl FrameSink for WsFrameSink {
    async fn send(&mut self, frame: &[u8]) -> Option<()> {
        self.0
            .send(Message::Binary(frame.to_vec().into()))
            .await
            .ok()
    }
}

/// Split an established relay WebSocket into a `(FrameSource, FrameSink)` pair
/// ready for [`Bridge::accept_agent`].
#[must_use]
pub fn ws_frames(ws: WsStream) -> (WsFrameSource, WsFrameSink) {
    let (sink, stream) = ws.split();
    (WsFrameSource(stream), WsFrameSink(sink))
}

/// Connect to a relay WebSocket URL (`wss://.../api/v1/relay/ws?ticket=...&role=holder&kind=desktop`
/// or `/api/v1/relay/pair/ws`) and hand the connection directly to [`Bridge::accept_agent`].
pub async fn connect_relay(ws_url: &str, bridge: &Bridge, peer_label: &str) -> bool {
    let Ok((ws, _)) = connect_async(ws_url).await else {
        return false;
    };
    let (from, to) = ws_frames(ws);
    bridge.accept_agent(peer_label, from, to).await;
    true
}
