//! Lets machines come here over the relay of the server, wherever they are.
//!
//! The relay carries what the machine and this app have sealed for each other, and learns nothing
//! but sizes and times. Whatever arrives here is worth nothing until the [`Bridge`] knows the keys
//! behind it.

use std::sync::{Arc, Mutex as StdMutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use oriel_bridge::{Bridge, FrameSink, FrameSource, Pairing};
use oriel_client::ApiRequest;
use oriel_crypto::WrappingKey;
use serde::Deserialize;
use tokio::sync::{Mutex, watch};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, timeout};
use tokio_tungstenite::tungstenite::{Bytes, Message};

use super::AgentService;
use crate::account::{Account, Accounts};
use crate::bridge::Events;
use crate::files::Files;
use crate::net::{Net, Socket};
use crate::service::{Event, signed_out};
use crate::tokens::TokenStore;
use crate::{Secret, ServiceError};

/// How often to show the relay, and every router on the way, that this app is still there.
const PING: Duration = Duration::from_secs(20);
/// Without even an answer to that, the connection is gone.
const SILENCE: Duration = Duration::from_secs(50);
const LAST_WORDS: Duration = Duration::from_secs(1);
/// After the first failure, and twice as long after each further one.
const FIRST_WAIT: Duration = Duration::from_secs(1);
const LONGEST_WAIT: Duration = Duration::from_secs(30);
/// A connection that has lasted this long did not fail.
const STEADY: Duration = Duration::from_secs(30);
/// What lets a machine reach the relay is only good for half a minute.
const RENEW: Duration = Duration::from_secs(20);
const RETRY: Duration = Duration::from_secs(3);
/// Without letters and digits that look alike.
const LETTERS: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
const CODE_LETTERS: usize = 12;
/// Between machines, nobody sees it: a paired one has the name from its pairing.
const NAMELESS: &str = "relay";

/// One WebSocket to the relay, for one machine after the other.
struct Line {
    stream: Arc<Mutex<SplitStream<Socket>>>,
    sink: Arc<Mutex<SplitSink<Socket, Message>>>,
    /// What arrived last, unless the connection has ended.
    last: Arc<StdMutex<Option<Bytes>>>,
    wanted: watch::Receiver<bool>,
    /// Ends with the line.
    _pings: JoinSet<()>,
}

/// Until nobody wants the connection any more.
async fn unwanted(wanted: &mut watch::Receiver<bool>) {
    let _ = wanted.wait_for(|it| !*it).await;
}

impl Line {
    /// Ends soon after `wanted` does.
    fn new(socket: Socket, wanted: watch::Receiver<bool>) -> Self {
        let (sink, stream) = socket.split();
        let sink = Arc::new(Mutex::new(sink));
        let mut pings = JoinSet::new();
        let theirs = sink.clone();
        pings.spawn(async move {
            loop {
                sleep(PING).await;
                // If this fails, nothing arrives any more either.
                let _ = theirs.lock().await.send(Message::Ping(Bytes::new())).await;
            }
        });
        Self {
            stream: Arc::new(Mutex::new(stream)),
            sink,
            last: Arc::default(),
            wanted,
            _pings: pings,
        }
    }

    fn source(&self, first: Option<Bytes>) -> Source {
        Source {
            first,
            stream: self.stream.clone(),
            last: self.last.clone(),
            wanted: self.wanted.clone(),
        }
    }

    /// The first message of a machine, which may take days to come.
    async fn first(&self) -> Option<Bytes> {
        self.source(None).read().await
    }

    /// Lets the bridge talk to the machine that has sent `first`.
    async fn serve(&self, bridge: &Bridge, name: &str, first: Bytes) -> bool {
        let to = Sink(self.sink.clone());
        bridge
            .accept_agent(name, self.source(Some(first)), to)
            .await
    }

    /// The relay does not say when one machine leaves and the next one comes. So the bridge finds a
    /// message that the last machine did not seal, and ends. It may be how the next one begins. If
    /// it is anything else, the bridge does not accept it.
    fn next(&self) -> Option<Bytes> {
        if !*self.wanted.borrow() {
            return None;
        }
        lock(&self.last).take()
    }

    async fn close(self) {
        let mut sink = self.sink.lock().await;
        let _ = timeout(LAST_WORDS, sink.send(Message::Close(None))).await;
    }
}

struct Source {
    first: Option<Bytes>,
    stream: Arc<Mutex<SplitStream<Socket>>>,
    last: Arc<StdMutex<Option<Bytes>>>,
    wanted: watch::Receiver<bool>,
}

impl Source {
    async fn read(&mut self) -> Option<Bytes> {
        let mut stream = self.stream.lock().await;
        let read = async {
            loop {
                match timeout(SILENCE, stream.next()).await.ok()?? {
                    Ok(Message::Binary(frame)) => return Some(frame),
                    Ok(Message::Ping(_) | Message::Pong(_)) => {}
                    _ => return None,
                }
            }
        };
        tokio::select! {
            biased;
            () = unwanted(&mut self.wanted) => None,
            frame = read => frame,
        }
    }
}

impl FrameSource for Source {
    async fn next(&mut self) -> Option<Vec<u8>> {
        let frame = match self.first.take() {
            Some(first) => Some(first),
            None => self.read().await,
        };
        lock(&self.last).clone_from(&frame);
        frame.map(Into::into)
    }
}

struct Sink(Arc<Mutex<SplitSink<Socket, Message>>>);

impl FrameSink for Sink {
    async fn send(&mut self, frame: &[u8]) -> Option<()> {
        let frame = Message::Binary(Bytes::copy_from_slice(frame));
        self.0.lock().await.send(frame).await.ok()
    }
}

fn lock<T>(it: &StdMutex<T>) -> MutexGuard<'_, T> {
    it.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A machine that the user adds.
struct Meeting {
    /// The machine says the same one, so that the relay brings the two together.
    code: String,
    command: Option<String>,
    /// Whether this app waits at the relay. A machine that comes before that would not be heard.
    is_there: bool,
    /// Dropping it ends the connection.
    wanted: watch::Sender<bool>,
}

pub(crate) struct Relay {
    files: Files,
    tokens: Arc<TokenStore>,
    accounts: Arc<Mutex<Accounts>>,
    agents: AgentService,
    events: Events<Event>,
    bridge: Bridge,
    meeting: StdMutex<Option<Meeting>>,
}

impl Relay {
    pub fn new(
        files: Files,
        tokens: Arc<TokenStore>,
        accounts: Arc<Mutex<Accounts>>,
        agents: AgentService,
        events: Events<Event>,
        bridge: Bridge,
    ) -> Self {
        Self {
            files,
            tokens,
            accounts,
            agents,
            events,
            bridge,
            meeting: StdMutex::default(),
        }
    }

    fn account(&self) -> Result<Account, ServiceError> {
        Accounts::read(&self.files)
            .filter(|it| !it.is_signed_out())
            .ok_or(ServiceError::SignInNeeded)
    }

    /// Lets somebody reach the relay once, within half a minute. Must run to its end, because of
    /// the tokens.
    async fn ticket(
        &self,
        account: &Account,
        key: &WrappingKey,
        net: &Net,
    ) -> Result<String, ServiceError> {
        #[derive(Deserialize)]
        struct Reply {
            ticket: String,
        }
        let request = ApiRequest {
            method: "POST",
            path: "/api/v1/relay/ticket".to_owned(),
            body: None,
        };
        let user_id = account.user_id.to_string();
        let answer = self.tokens.carry(&user_id, key, net, &request).await;
        if answer == Err(ServiceError::SignedOut) {
            // Nobody else would hear of it, because the tokens are gone now.
            signed_out(&self.agents, &self.accounts, &self.events).await?;
        }
        let (status, body) = answer?;
        if status != 200 {
            return Err(ServiceError::Server);
        }
        let reply: Reply = serde_json::from_str(&body).map_err(|_| ServiceError::Server)?;
        // The user pastes it into a shell, so the server must not be able to put a command there.
        let is_plain = |it: u8| it.is_ascii_alphanumeric() || matches!(it, b'-' | b'_' | b'.');
        if reply.ticket.is_empty() || !reply.ticket.bytes().all(is_plain) {
            return Err(ServiceError::Server);
        }
        Ok(reply.ticket)
    }

    async fn connect(
        &self,
        key: &WrappingKey,
        place: impl FnOnce(&str) -> String,
        mut wanted: watch::Receiver<bool>,
    ) -> Result<Line, ServiceError> {
        let account = self.account()?;
        let net = Net::new(&account.server)?;
        let ticket = self.ticket(&account, key, &net).await?;
        let path = format!("/api/v1/relay/{}", place(&ticket));
        let socket = tokio::select! {
            biased;
            () = unwanted(&mut wanted) => return Err(ServiceError::Cancelled),
            socket = net.open_socket(&path) => socket?,
        };
        Ok(Line::new(socket, wanted))
    }

    /// What opens the tokens, while the vault is open.
    async fn key(&self) -> Result<WrappingKey, ServiceError> {
        let user_id = self.account()?.user_id.to_string();
        self.tokens.key(&user_id).await
    }

    // Paired machines

    /// Stays connected for as long as an agent could get anything here. While this app is away, the
    /// relay leaves them to the phone.
    pub async fn hold(self: Arc<Self>) {
        let (sender, mut wanted) = watch::channel(false);
        tokio::spawn(self.clone().judge(sender));
        // Approved logins may outlast the vault, and then the next machine still has to get here.
        let mut key = None;
        let mut wait = FIRST_WAIT;
        loop {
            let is_wanted = *wanted.borrow();
            if !is_wanted {
                key = None;
                wait = FIRST_WAIT;
                if wanted.wait_for(|it| *it).await.is_err() {
                    return;
                }
            }
            let began = Instant::now();
            if self.hold_once(&mut key, &wanted).await {
                wait = FIRST_WAIT;
                continue;
            }
            if began.elapsed() >= STEADY {
                wait = FIRST_WAIT;
            }
            tokio::select! {
                () = sleep(wait) => {}
                () = unwanted(&mut wanted) => {}
            }
            wait = (wait * 2).min(LONGEST_WAIT);
        }
    }

    /// Decides whether to be connected, after everything that could matter.
    async fn judge(self: Arc<Self>, wanted: watch::Sender<bool>) {
        let mut moves = self.agents.moves();
        loop {
            // Whoever has no machine must not take agents away from the phone that knows them.
            let is_wanted = self.agents.is_serving() && !self.bridge.state().machines.is_empty();
            wanted.send_if_modified(|it| std::mem::replace(it, is_wanted) != is_wanted);
            if moves.changed().await.is_err() {
                return;
            }
        }
    }

    /// One connection. Returns whether a paired machine was there.
    async fn hold_once(
        &self,
        key: &mut Option<WrappingKey>,
        wanted: &watch::Receiver<bool>,
    ) -> bool {
        if let Ok(it) = self.key().await {
            *key = Some(it);
        }
        let Some(key) = key else { return false };
        let place = |ticket: &str| format!("ws?ticket={ticket}&role=holder&kind=desktop");
        let Ok(line) = self.connect(key, place, wanted.clone()).await else {
            return false;
        };
        let mut was_there = false;
        let mut first = line.first().await;
        while let Some(frame) = first {
            if !line.serve(&self.bridge, NAMELESS, frame).await {
                break;
            }
            was_there = true;
            first = line.next();
        }
        line.close().await;
        was_there
    }

    // A new machine

    /// Lets the machine that the user adds come over the relay, for as long as the pairing of the
    /// bridge waits for it.
    pub fn meet(self: &Arc<Self>, name: String) -> Result<(), ServiceError> {
        if self.account().is_err() {
            return Ok(());
        }
        let code = new_code()?;
        let (sender, wanted) = watch::channel(true);
        *lock(&self.meeting) = Some(Meeting {
            code: code.clone(),
            command: None,
            is_there: false,
            wanted: sender,
        });
        let commands = self.clone().keep_command(code.clone());
        tokio::spawn(commands);
        tokio::spawn(self.clone().wait_for_machine(name, code, wanted));
        Ok(())
    }

    /// The user does not want it any more.
    pub fn leave(&self) {
        if let Some(it) = lock(&self.meeting).take() {
            it.wanted.send_replace(false);
        }
    }

    /// Whether the machine with this code may still come.
    fn is_waiting(&self, code: &str) -> bool {
        lock(&self.meeting)
            .as_ref()
            .is_some_and(|it| it.code == code)
            && self.agents.0.vault.is_open()
            && self.bridge.state().machine_pairing == Some(Pairing::Waiting)
    }

    async fn until_over(&self, code: &str) {
        let mut moves = self.agents.moves();
        while self.is_waiting(code) {
            if moves.changed().await.is_err() {
                return;
            }
        }
    }

    async fn pause(&self, time: Duration, code: &str) {
        tokio::select! {
            () = sleep(time) => {}
            () = self.until_over(code) => {}
        }
    }

    async fn wait_for_machine(
        self: Arc<Self>,
        name: String,
        code: String,
        wanted: watch::Receiver<bool>,
    ) {
        while self.is_waiting(&code) {
            let place = |ticket: &str| format!("pair/ws?ticket={ticket}&code={code}&role=holder");
            let line = match self.key().await {
                Ok(key) => self.connect(&key, place, wanted.clone()).await,
                Err(error) => Err(error),
            };
            if let Ok(line) = line {
                self.change(&code, |it| it.is_there = true);
                let first = tokio::select! {
                    first = line.first() => first,
                    () = self.until_over(&code) => None,
                };
                self.change(&code, |it| it.is_there = false);
                if let Some(first) = first {
                    // From here on, the bridge decides when it is over.
                    line.serve(&self.bridge, &name, first).await;
                }
                line.close().await;
            }
            self.pause(RETRY, &code).await;
        }
    }

    async fn keep_command(self: Arc<Self>, code: String) {
        let mut moves = self.agents.moves();
        while self.is_waiting(&code) {
            if !self.is_there(&code) {
                if moves.changed().await.is_err() {
                    return;
                }
                continue;
            }
            let command = self.command_for(&code).await.ok();
            let wait = if command.is_some() { RENEW } else { RETRY };
            self.change(&code, |it| it.command = command);
            self.pause(wait, &code).await;
        }
    }

    fn is_there(&self, code: &str) -> bool {
        let meeting = lock(&self.meeting);
        meeting
            .as_ref()
            .is_some_and(|it| it.code == code && it.is_there)
    }

    /// Does nothing if the user adds another machine by now.
    fn change(&self, code: &str, change: impl FnOnce(&mut Meeting)) {
        if let Some(it) = lock(&self.meeting).as_mut().filter(|it| it.code == code) {
            change(it);
        }
        self.agents.changed();
    }

    async fn command_for(&self, code: &str) -> Result<String, ServiceError> {
        let account = self.account()?;
        let net = Net::new(&account.server)?;
        let key = self.key().await?;
        let mut ticket = self.ticket(&account, &key, &net).await?;
        // The machine would take it for an option. One in 64 is like that.
        for _ in 0..3 {
            if ticket.starts_with('-') {
                ticket = self.ticket(&account, &key, &net).await?;
            }
        }
        let server = &account.server;
        Ok(format!(
            "oriel link --server {server} --code {code} --ticket {ticket}"
        ))
    }

    /// What the user runs on the machine, if one is awaited.
    pub fn command(&self) -> Option<String> {
        let meeting = lock(&self.meeting);
        let (code, command) = meeting
            .as_ref()
            .map(|it| (it.code.clone(), it.command.clone()))?;
        drop(meeting);
        command.filter(|_| self.is_waiting(&code) && self.is_there(&code))
    }

    /// The same with the full half minute from now on.
    pub async fn renew_command(&self) -> Result<Secret, ServiceError> {
        let code = lock(&self.meeting).as_ref().map(|it| it.code.clone());
        let code = code.filter(|it| self.is_waiting(it));
        let code = code.ok_or(ServiceError::NotFound)?;
        if !self.is_there(&code) {
            return Err(ServiceError::Offline);
        }
        // Not shown, because the one on the screen is still good as well.
        self.command_for(&code).await.map(Secret::new)
    }
}

/// Such as `K7QM-X2PA-9RTD`. Nobody can guess it within the two minutes.
fn new_code() -> Result<String, ServiceError> {
    // Whatever is above would make some letters more likely than others.
    let most = usize::from(u8::MAX) / LETTERS.len() * LETTERS.len();
    let mut letters = String::new();
    while letters.len() < CODE_LETTERS {
        let random = WrappingKey::random().map_err(|_| ServiceError::Damaged)?;
        let random = random.expose().iter().map(|it| usize::from(*it));
        let random = random.filter(|it| *it < most);
        letters.extend(random.map(|it| char::from(LETTERS[it % LETTERS.len()])));
    }
    let (first, rest) = letters.split_at(4);
    Ok(format!("{first}-{}-{}", &rest[..4], &rest[4..8]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_what_the_relay_takes_and_never_the_same() {
        let codes: Vec<_> = (0..100).filter_map(|_| new_code().ok()).collect();
        for code in &codes {
            let parts: Vec<_> = code.split('-').collect();
            assert_eq!(parts.iter().map(|it| it.len()).collect::<Vec<_>>(), [4; 3]);
            assert!(parts.concat().bytes().all(|it| LETTERS.contains(&it)));
        }
        let different: std::collections::HashSet<_> = codes.iter().collect();
        assert_eq!(different.len(), 100);
    }
}
