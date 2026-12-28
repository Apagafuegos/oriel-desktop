//! What takes sealed frames from one side to the other: the socket on this computer, or the relay of
//! the server. Whoever carries them learns their sizes and times, and nothing else.

use std::future::Future;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use oriel_endpoint::{Stream, read_message, write_message};
use serde::{Deserialize, Serialize};
use tokio::io::{ReadHalf, WriteHalf};

/// Where frames come from. One frame is one message of the handshake, or one sealed message.
pub trait FrameSource: Send + 'static {
    /// `None` once the other side has ended, or has sent something that is no frame.
    fn next(&mut self) -> impl Future<Output = Option<Vec<u8>>> + Send;
}

/// Where frames go to, in this order.
pub trait FrameSink: Send + 'static {
    /// `None` if the other side has ended.
    fn send(&mut self, frame: &[u8]) -> impl Future<Output = Option<()>> + Send;
}

/// How a frame is packed on this computer.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Frame {
    v: u8,
    data: String,
}

pub struct LocalSource(ReadHalf<Stream>);
pub struct LocalSink(WriteHalf<Stream>);

pub fn local(stream: Stream) -> (LocalSource, LocalSink) {
    let (from, to) = tokio::io::split(stream);
    (LocalSource(from), LocalSink(to))
}

impl FrameSource for LocalSource {
    async fn next(&mut self) -> Option<Vec<u8>> {
        let message = read_message(&mut self.0).await.ok()??;
        let frame: Frame = serde_json::from_slice(&message).ok()?;
        (frame.v == 1).then(|| STANDARD.decode(frame.data).ok())?
    }
}

impl FrameSink for LocalSink {
    async fn send(&mut self, frame: &[u8]) -> Option<()> {
        let data = STANDARD.encode(frame);
        let frame = serde_json::to_vec(&Frame { v: 1, data }).ok()?;
        write_message(&mut self.0, &frame).await.ok()
    }
}
