//! What all connections share: the paired browsers and machines, the pairing that is going on, and
//! the browser that waits for the user.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use oriel_crypto::UserHybridKeypair;
use oriel_domain::agent::{AGENT_GRANT_SIG_CONTEXT, AccessLevel, AgentGrant, AgentOp, SecretPlace};
use oriel_endpoint::{EndpointError, Hello, Listener, Show, Stream, read_message};
use oriel_ipc_proto::{
    AgentFillOutcome, BridgeIdentity, FieldKind, FillPolicy, IpcMessage, TargetTabSelector,
};
use tokio::sync::{Notify, mpsc, oneshot};
use uuid::Uuid;

use crate::agents::{AgentDesk, AgentId, SecurityEvent, Violation};
use crate::carrier::{FrameSink, FrameSource, local};
use crate::connection;
use crate::pairings::{Browser, Machine, Pairings, PeerRole};
use crate::{BridgeError, manifests, plain};

/// How long the user has to start the pairing in the browser, and then to compare the words.
const PAIRING: Duration = Duration::from_secs(2 * 60);
/// The extension gives up after two minutes.
const ANSWER: Duration = Duration::from_secs(115);
const REQUESTS: usize = 3;
const REQUESTS_IN: Duration = Duration::from_secs(60);
/// How long a browser has for opening the page of a login.
const OPEN_FOR: i64 = 60;
pub(crate) const LAST_WORDS: Duration = Duration::from_millis(500);
/// Letters.
const NAME: usize = 40;

/// The rest of the app, as the browsers need it.
pub trait Desk: Send + Sync + 'static {
    /// The open vault, sealed to the key of a request, and the ID of its account. `None` while it
    /// is locked.
    fn seal(&self, response_key: &[u8]) -> Option<(String, Vec<u8>)>;
    /// A browser was locked, and this app with it.
    fn lock(&self);
    /// The state is another one.
    fn changed(&self);
    /// A browser wants to be unlocked, and the user has to say whether it may.
    fn asked(&self);
    /// The user has started the app a second time.
    fn show(&self, what: Show);
    /// A paired peer has tried what it may not do, and is cut off already.
    fn alarm(&self, event: SecurityEvent);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingProblem {
    /// Nobody did anything for two minutes.
    Expired,
    /// The connection broke, or somebody else tried to use it.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pairing {
    /// For the user to start it in the browser, or on the machine.
    Waiting,
    /// The user has to compare these with the ones on the other side.
    Comparing {
        words: [&'static str; 5],
        /// What the other side calls itself.
        name: String,
        /// Here. The other yes is still missing.
        is_confirmed: bool,
    },
    Ended(PairingProblem),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asking {
    pub id: String,
    pub browser: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BridgeState {
    /// Why no browser can connect.
    pub problem: Option<EndpointError>,
    /// The one used last comes first.
    pub browsers: Vec<Browser>,
    pub pairing: Option<Pairing>,
    /// The browser that wants to be unlocked.
    pub asking: Option<Asking>,
    /// The machines with agents. The one used last comes first.
    pub machines: Vec<Machine>,
    /// Of a machine. There is only one pairing at a time, of either kind.
    pub machine_pairing: Option<Pairing>,
}

/// What a connection is told to do.
pub(crate) enum Order {
    Send(IpcMessage),
    /// The user says that the words are the same.
    Confirm,
    /// Like [`Self::Close`], but tells an agent why.
    Stop,
    Close,
}

pub(crate) type Inbox = mpsc::UnboundedReceiver<Order>;

/// What somebody says about themselves before the handshake. It opens nothing.
pub(crate) struct Claim {
    pub role: PeerRole,
    pub name: String,
}

impl Claim {
    fn new(role: PeerRole, name: &str) -> Self {
        // Shown to people, so it has to be a name.
        let name = plain(name, NAME);
        Self { role, name }
    }
}

struct Connection {
    /// From the pairing, once both sides have said hello.
    peer: Option<(PeerRole, String)>,
    orders: mpsc::UnboundedSender<Order>,
    active_at: Instant,
}

struct Question {
    id: String,
    connection: u64,
    browser: String,
    request_id: String,
    response_key: Vec<u8>,
}

#[derive(Default)]
enum Step {
    #[default]
    None,
    Waiting(PeerRole),
    /// A connection shakes hands. Only one may, because every try is a guess at the words.
    Taken(PeerRole, u64),
    Comparing {
        role: PeerRole,
        connection: u64,
        words: [&'static str; 5],
        name: String,
        is_confirmed: bool,
    },
    Ended(PeerRole, PairingProblem),
}

impl Step {
    const fn role(&self) -> Option<PeerRole> {
        match self {
            Self::None => None,
            Self::Waiting(role)
            | Self::Taken(role, _)
            | Self::Comparing { role, .. }
            | Self::Ended(role, _) => Some(*role),
        }
    }

    /// The connection that has the one try.
    const fn connection(&self) -> Option<u64> {
        match self {
            Self::Taken(_, it) | Self::Comparing { connection: it, .. } => Some(*it),
            _ => None,
        }
    }
}

struct State {
    problem: Option<EndpointError>,
    pairings: Pairings,
    connections: HashMap<u64, Connection>,
    last_connection: u64,
    step: Step,
    /// Goes up with every pairing, so that the end of an older one is not taken for this one's.
    round: u64,
    question: Option<Question>,
    /// When each browser has asked.
    asked: HashMap<String, VecDeque<Instant>>,
    /// Single in-flight `agent/fill` request waiting for `AgentFillResult` from the browser.
    agent_fill_waiter: Option<oneshot::Sender<AgentFillOutcome>>,
}

pub(crate) struct Hub {
    state: Mutex<State>,
    desk: Arc<dyn Desk>,
    /// `None` where no agent can connect.
    pub agents: Option<Arc<dyn AgentDesk>>,
    /// The step of the pairing has changed, or a connection has ended.
    moved: Notify,
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |it| i64::try_from(it.as_secs()).unwrap_or(i64::MAX))
}

/// Who somebody is, by their pairing.
pub(crate) enum Paired {
    /// By its ID.
    Browser(String),
    Agent(AgentId),
}

impl From<crate::pairings::Pairing> for Paired {
    fn from(it: crate::pairings::Pairing) -> Self {
        match it.role {
            PeerRole::Browser => Self::Browser(it.id),
            PeerRole::Agent => Self::Agent(AgentId {
                id: it.id,
                name: it.name,
            }),
        }
    }
}

/// Whether a connection may go on after its handshake, and as whom.
pub(crate) enum Admission {
    Known(Paired),
    /// The user has to compare the words.
    Pairing,
}

impl Hub {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn moved(&self) {
        self.moved.notify_waiters();
        self.desk.changed();
    }

    pub fn alarm(&self, id: String, name: String, role: PeerRole, violation: Violation) {
        self.desk.alarm(SecurityEvent {
            id,
            name,
            role,
            violation,
        });
    }

    /// Deliver an `AgentFillResult` sent back by a connected browser extension.
    pub fn deliver_agent_fill(&self, outcome: AgentFillOutcome) {
        if let Some(tx) = self.state().agent_fill_waiter.take() {
            let _ = tx.send(outcome);
        }
    }

    /// `None` while another connection has the one try of the pairing.
    fn turn(&self, connection: u64, role: PeerRole) -> Option<Option<(BridgeIdentity, bool)>> {
        let mut state = self.state();
        let has_try = match state.step {
            Step::Taken(..) => return None,
            // The user is pairing one kind. The other one cannot take the try.
            Step::Waiting(it) => it == role,
            _ => false,
        };
        if !has_try && state.pairings.of(role).next().is_none() {
            return Some(None);
        }
        let identity = state.pairings.identity().ok();
        if has_try && identity.is_some() {
            state.step = Step::Taken(role, connection);
        }
        Some(identity.map(|it| (it, has_try)))
    }

    /// Before the first message of a handshake is answered. `None` if nobody could be on the other
    /// side who matters. Whether this connection is the one try of the pairing comes with the keys.
    pub async fn begin(&self, connection: u64, role: PeerRole) -> Option<(BridgeIdentity, bool)> {
        let wait = async {
            loop {
                let moved = self.moved.notified();
                tokio::pin!(moved);
                moved.as_mut().enable();
                if let Some(turn) = self.turn(connection, role) {
                    return turn;
                }
                // Paired browsers connect whenever they like. They have to wait, because nobody
                // knows who it is before the end of a handshake.
                moved.await;
            }
        };
        tokio::time::timeout(connection::HANDSHAKE, wait)
            .await
            .ok()?
    }

    /// After a handshake that has proved these keys.
    pub fn admit(
        self: &Arc<Self>,
        connection: u64,
        peer: &[u8],
        words: [&'static str; 5],
        claim: &Claim,
    ) -> Option<Admission> {
        let mut state = self.state();
        let has_try = matches!(state.step, Step::Taken(_, it) if it == connection);
        let known = state.pairings.whose(peer).cloned();
        let mut impostor = None;
        let admission = match known {
            Some(pairing) => {
                if has_try {
                    state.step = Step::Waiting(claim.role);
                }
                if pairing.role == claim.role {
                    Some(Admission::Known(pairing.into()))
                } else {
                    impostor = Some(pairing);
                    None
                }
            }
            None if has_try => {
                state.step = Step::Comparing {
                    role: claim.role,
                    connection,
                    words,
                    name: claim.name.clone(),
                    is_confirmed: false,
                };
                // The user may have looked for the settings of the browser first. A machine with
                // agents gets two minutes for all of it.
                if claim.role == PeerRole::Browser {
                    state.round += 1;
                    self.expire(state.round);
                }
                Some(Admission::Pairing)
            }
            None => None,
        };
        drop(state);
        if let Some(it) = impostor {
            self.alarm(it.id, it.name, it.role, Violation::WrongRole);
        }
        self.moved();
        admission
    }

    /// Both users have said yes.
    pub fn pair(&self, connection: u64, peer: &[u8]) -> Option<Paired> {
        let mut state = self.state();
        let Step::Comparing {
            role,
            connection: owner,
            name,
            is_confirmed: true,
            ..
        } = &state.step
        else {
            return None;
        };
        if *owner != connection {
            return None;
        }
        let (role, name) = (*role, name.clone());
        let added = state.pairings.add(role, &name, peer, now());
        state.step = match added {
            Ok(_) => Step::None,
            Err(_) => Step::Ended(role, PairingProblem::Failed),
        };
        added.ok().map(Into::into)
    }

    /// Both sides have said hello.
    pub fn opened(&self, connection: u64, role: PeerRole, id: &str) {
        let mut state = self.state();
        // The user may have removed it meanwhile.
        if state.pairings.used(role, id, now()) == Err(BridgeError::NotFound) {
            state.close(Some(connection));
        } else if let Some(it) = state.connections.get_mut(&connection) {
            it.peer = Some((role, id.to_owned()));
            it.active_at = Instant::now();
        }
        drop(state);
        self.moved();
    }

    /// Whether it was somebody who is paired.
    fn ended(&self, connection: u64) -> bool {
        let mut state = self.state();
        let ended = state.connections.remove(&connection);
        if state.step.connection() == Some(connection)
            && let Some(role) = state.step.role()
        {
            state.step = Step::Ended(role, PairingProblem::Failed);
        }
        state.question.take_if(|it| it.connection == connection);
        drop(state);
        self.moved();
        ended.is_some_and(|it| it.peer.is_some())
    }

    /// Whatever step this pairing is in then, it has taken too long.
    fn expire(self: &Arc<Self>, round: u64) {
        let hub = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(PAIRING).await;
            let mut state = hub.state();
            if state.round != round {
                return;
            }
            if matches!(state.step, Step::Ended(..)) {
                return;
            }
            let Some(role) = state.step.role() else {
                return;
            };
            let connection = state.step.connection();
            state.step = Step::Ended(role, PairingProblem::Expired);
            state.close(connection);
            drop(state);
            hub.moved();
        });
    }

    /// Answers at once, or asks the user first.
    pub fn unlock(self: &Arc<Self>, connection: u64, request_id: String, response_key: Vec<u8>) {
        let mut state = self.state();
        let Some(browser) = state.active(connection) else {
            return;
        };
        let paired = state.pairings.find(PeerRole::Browser, &browser);
        let paired = paired.map(|it| (it.name.clone(), it.is_trusted));
        let Some((name, is_trusted)) = paired else {
            return;
        };
        let is_too_much = state.is_too_much(&browser);
        if is_too_much || state.question.is_some() {
            return state.refuse(connection, request_id);
        }
        if is_trusted && let Some(session) = self.desk.seal(&response_key) {
            return state.open(connection, request_id, session);
        }
        let id = Uuid::new_v4().to_string();
        state.question = Some(Question {
            id: id.clone(),
            connection,
            browser: name,
            request_id,
            response_key,
        });
        drop(state);
        self.desk.asked();
        self.moved();
        let hub = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(ANSWER).await;
            let _ = hub.answer(&id, false);
        });
    }

    fn answer(&self, id: &str, is_allowed: bool) -> Result<String, BridgeError> {
        let mut state = self.state();
        let question = state.question.as_ref().filter(|it| it.id == id);
        let question = question.ok_or(BridgeError::NotFound)?;
        let session = is_allowed.then(|| self.desk.seal(&question.response_key));
        // Still locked, so the user can try again.
        if session.as_ref().is_some_and(Option::is_none) {
            return Err(BridgeError::NotFound);
        }
        let question = state.question.take().ok_or(BridgeError::NotFound)?;
        let browser = state.active(question.connection).unwrap_or_default();
        match session.flatten() {
            Some(session) => state.open(question.connection, question.request_id, session),
            None => state.refuse(question.connection, question.request_id),
        }
        drop(state);
        self.moved();
        Ok(browser)
    }

    /// A browser says that it has locked.
    pub fn locked_by(&self, connection: u64) {
        self.state().active(connection);
        self.desk.lock();
    }
}

impl State {
    fn send(&self, connection: u64, message: IpcMessage) {
        if let Some(it) = self.connections.get(&connection) {
            let _ = it.orders.send(Order::Send(message));
        }
    }

    fn close(&self, connection: Option<u64>) {
        let connection = connection.and_then(|it| self.connections.get(&it));
        if let Some(it) = connection {
            let _ = it.orders.send(Order::Close);
        }
    }

    /// The browser of a connection, which has just done something for its user. Never an agent.
    fn active(&mut self, connection: u64) -> Option<String> {
        let it = self.connections.get_mut(&connection)?;
        it.active_at = Instant::now();
        match &it.peer {
            Some((PeerRole::Browser, id)) => Some(id.clone()),
            _ => None,
        }
    }

    fn is_too_much(&mut self, browser: &str) -> bool {
        let times = self.asked.entry(browser.to_owned()).or_default();
        while times.front().is_some_and(|it| it.elapsed() >= REQUESTS_IN) {
            times.pop_front();
        }
        if times.len() >= REQUESTS {
            return true;
        }
        times.push_back(Instant::now());
        false
    }

    fn refuse(&self, connection: u64, request_id: String) {
        let answer = IpcMessage::UnlockResponse {
            request_id,
            account_id: None,
            sealed_session_blob: None,
        };
        self.send(connection, answer);
    }

    fn open(&self, connection: u64, request_id: String, (account, sealed): (String, Vec<u8>)) {
        let answer = IpcMessage::UnlockResponse {
            request_id,
            account_id: Some(account),
            sealed_session_blob: Some(sealed),
        };
        self.send(connection, answer);
    }

    /// The peers of this kind that are connected, by their last use.
    fn connected(&self, role: PeerRole) -> Vec<(u64, &str)> {
        let mut all: Vec<_> = self
            .connections
            .iter()
            .filter_map(|(id, it)| match &it.peer {
                Some((theirs, peer)) if *theirs == role => Some((*id, peer.as_str(), it.active_at)),
                _ => None,
            })
            .collect();
        all.sort_by_key(|it| std::cmp::Reverse(it.2));
        all.into_iter().map(|it| (it.0, it.1)).collect()
    }

    /// Where a peer comes in the list: the connected ones first, then by their last use.
    fn rank(&self, role: PeerRole, id: &str, used_at: i64) -> (usize, std::cmp::Reverse<i64>) {
        let connected = self.connected(role);
        let place = connected.iter().position(|it| it.1 == id);
        (place.unwrap_or(usize::MAX), std::cmp::Reverse(used_at))
    }

    fn pairing(&self, role: PeerRole) -> Option<Pairing> {
        if self.step.role() != Some(role) {
            return None;
        }
        match &self.step {
            Step::None => None,
            Step::Waiting(_) | Step::Taken(..) => Some(Pairing::Waiting),
            Step::Comparing {
                words,
                name,
                is_confirmed,
                ..
            } => Some(Pairing::Comparing {
                words: *words,
                name: name.clone(),
                is_confirmed: *is_confirmed,
            }),
            Step::Ended(_, problem) => Some(Pairing::Ended(*problem)),
        }
    }
}

/// Runs for as long as the app. Cheap to clone.
#[derive(Clone)]
pub struct Bridge(Arc<Hub>);

impl Bridge {
    /// `folder` is where the pairings are kept, and `endpoint` where they connect. Without `agents`,
    /// no agent can. Has to be called within a runtime.
    pub fn start(
        folder: &Path,
        endpoint: PathBuf,
        desk: Arc<dyn Desk>,
        agents: Option<Arc<dyn AgentDesk>>,
    ) -> Self {
        let hub = Arc::new(Hub {
            state: Mutex::new(State {
                problem: None,
                pairings: Pairings::open(folder.join("browsers.json")),
                connections: HashMap::new(),
                last_connection: 0,
                step: Step::None,
                round: 0,
                question: None,
                asked: HashMap::new(),
                agent_fill_waiter: None,
            }),
            desk,
            agents,
            moved: Notify::new(),
        });
        // The app may have moved since the browsers were told where the relay is.
        let has_browsers = {
            let state = hub.state();
            state.pairings.of(PeerRole::Browser).next().is_some()
        };
        if has_browsers {
            tokio::task::spawn_blocking(manifests::repair);
        }
        let it = Self(hub);
        tokio::spawn(it.clone().listen(endpoint));
        it
    }

    async fn listen(self, endpoint: PathBuf) {
        let hub = self.0;
        let mut listener = match Listener::bind(&endpoint).await {
            Ok(listener) => listener,
            Err(problem) => {
                hub.state().problem = Some(problem);
                return hub.moved();
            }
        };
        loop {
            match listener.accept().await {
                Ok(stream) => {
                    tokio::spawn(serve(hub.clone(), stream));
                }
                // Such as too many open files.
                Err(_) => tokio::time::sleep(Duration::from_secs(1)).await,
            }
        }
    }

    #[must_use]
    pub fn state(&self) -> BridgeState {
        let state = self.0.state();
        let is_connected = |role, id: &str| state.connected(role).iter().any(|it| it.1 == id);
        let browsers = state.pairings.of(PeerRole::Browser).map(|it| Browser {
            id: it.id.clone(),
            name: it.name.clone(),
            is_connected: is_connected(PeerRole::Browser, &it.id),
            used_at: it.used_at,
            is_trusted: it.is_trusted,
        });
        let mut browsers: Vec<_> = browsers.collect();
        browsers.sort_by_key(|it| state.rank(PeerRole::Browser, &it.id, it.used_at));
        let machines = state.pairings.of(PeerRole::Agent).map(|it| Machine {
            id: it.id.clone(),
            name: it.name.clone(),
            is_connected: is_connected(PeerRole::Agent, &it.id),
            used_at: it.used_at,
        });
        let mut machines: Vec<_> = machines.collect();
        machines.sort_by_key(|it| state.rank(PeerRole::Agent, &it.id, it.used_at));
        BridgeState {
            problem: state.problem,
            browsers,
            pairing: state.pairing(PeerRole::Browser),
            asking: state.question.as_ref().map(|it| Asking {
                id: it.id.clone(),
                browser: it.browser.clone(),
            }),
            machines,
            machine_pairing: state.pairing(PeerRole::Agent),
        }
    }

    /// Accepts one new peer of this kind. Only the user may cause this.
    pub fn start_pairing(&self, role: PeerRole) {
        let mut state = self.0.state();
        let connection = state.step.connection();
        state.close(connection);
        state.step = Step::Waiting(role);
        state.round += 1;
        self.0.expire(state.round);
        drop(state);
        self.0.moved();
    }

    /// The user says that both sides show the same words. Does nothing if another kind of peer is
    /// being paired by now.
    pub fn confirm_pairing(&self, role: PeerRole) {
        let mut state = self.0.state();
        let connection = match &mut state.step {
            Step::Comparing {
                role: theirs,
                connection,
                is_confirmed,
                ..
            } if *theirs == role && !*is_confirmed => {
                *is_confirmed = true;
                *connection
            }
            _ => return,
        };
        if let Some(it) = state.connections.get(&connection) {
            let _ = it.orders.send(Order::Confirm);
        }
        drop(state);
        self.0.moved();
    }

    /// Also forgets how the last pairing has ended.
    pub fn cancel_pairing(&self, role: PeerRole) {
        let mut state = self.0.state();
        if state.step.role() != Some(role) {
            return;
        }
        let connection = state.step.connection();
        state.step = Step::None;
        state.close(connection);
        drop(state);
        self.0.moved();
    }

    /// Takes effect at once, also for a peer that is connected.
    pub fn remove(&self, role: PeerRole, id: &str) -> Result<(), BridgeError> {
        let mut state = self.0.state();
        state.pairings.remove(role, id)?;
        let connected = state.connected(role).into_iter();
        let theirs: Vec<_> = connected.filter(|it| it.1 == id).map(|it| it.0).collect();
        state.question.take_if(|it| theirs.contains(&it.connection));
        for id in theirs {
            state.close(Some(id));
            if let Some(it) = state.connections.get_mut(&id) {
                it.peer = None;
            }
        }
        drop(state);
        self.0.moved();
        Ok(())
    }

    /// Whether this browser opens without a question while the vault is open here.
    pub fn trust(&self, browser: &str, is_trusted: bool) -> Result<(), BridgeError> {
        let done = self.0.state().pairings.trust(browser, is_trusted);
        self.0.moved();
        done
    }

    /// The user has decided about [`BridgeState::asking`]. Whoever calls this with `is_allowed` has
    /// made sure that it was the user. Returns the ID of the browser.
    pub fn answer(&self, asking: &str, is_allowed: bool) -> Result<String, BridgeError> {
        self.0.answer(asking, is_allowed)
    }

    /// Tells every browser that the vault was locked here.
    pub fn locked(&self, reason: &str) {
        let state = self.0.state();
        for (id, _) in state.connected(PeerRole::Browser) {
            state.send(
                id,
                IpcMessage::LockBroadcast {
                    reason: reason.to_owned(),
                },
            );
        }
    }

    /// Lets the browser used last open this address and fill the login. It checks both itself.
    /// Returns the name of the browser, or `None` if none is connected.
    #[must_use]
    pub fn open_and_fill(&self, item_id: &str, uri: &str) -> Option<String> {
        let mut state = self.0.state();
        let (connection, browser) = state
            .connected(PeerRole::Browser)
            .first()
            .map(|it| (it.0, it.1.to_owned()))?;
        let name = state.pairings.find(PeerRole::Browser, &browser)?;
        let name = name.name.clone();
        state.active(connection);
        let request = IpcMessage::FillOpen {
            request_id: Uuid::new_v4().to_string(),
            item_id: item_id.to_owned(),
            uri: uri.to_owned(),
            expires_at: u64::try_from(now() + OPEN_FOR).unwrap_or_default(),
        };
        state.send(connection, request);
        Some(name)
    }

    /// Ask the connected paired browser to fill a login for an approved agent,
    /// signing a single-use, 60-second, `ReadWrite` v2 `AgentGrant` with this
    /// bridge's paired `HybridSigningKey` so the extension can verify it.
    pub async fn agent_fill(
        &self,
        machine_id: &str,
        pk_ref: &str,
        item_id: &str,
        origin: &str,
        host: &str,
        fields: Vec<FieldKind>,
    ) -> Result<AgentFillOutcome, &'static str> {
        let rx = {
            let mut state = self.0.state();
            if state.agent_fill_waiter.is_some() {
                return Err("another browser fill is already in progress");
            }
            let Some((connection, _)) = state.connected(PeerRole::Browser).first().copied() else {
                return Err("no paired browser is connected");
            };
            let identity = state
                .pairings
                .identity()
                .map_err(|_| "bridge identity unavailable")?;
            let keypair = UserHybridKeypair::from_seed_bytes(identity.to_seed_bytes().expose())
                .map_err(|_| "bridge signing key unavailable")?;

            let issued_at = u64::try_from(now()).unwrap_or_default();
            let expires_at = issued_at.saturating_add(u64::try_from(OPEN_FOR).unwrap_or(60));
            let grant = AgentGrant {
                grant_id: Uuid::new_v4().to_string(),
                principal_id: machine_id.to_owned(),
                item_ids: vec![item_id.to_owned()],
                tags: Vec::new(),
                allowed_hosts: vec![host.to_ascii_lowercase()],
                allowed_ops: vec![AgentOp::BrowserFill],
                issued_at_unix: issued_at,
                expires_at_unix: expires_at,
                max_uses: Some(1),
                require_user_presence: true,
                access_level: AccessLevel::ReadWrite,
                secret_place: SecretPlace::Bearer,
            };
            let grant_cbor = grant
                .canonical_bytes()
                .map_err(|_| "failed to encode agent grant")?;
            let grant_signature = keypair
                .signing()
                .sign(AGENT_GRANT_SIG_CONTEXT, &grant_cbor)
                .map_err(|_| "failed to sign agent grant")?
                .to_bytes()
                .to_vec();

            let (tx, rx) = oneshot::channel();
            state.agent_fill_waiter = Some(tx);
            state.active(connection);
            state.send(
                connection,
                IpcMessage::AgentFillRequest {
                    request_id: Uuid::new_v4().to_string(),
                    pk_ref: pk_ref.to_owned(),
                    item_id: item_id.to_owned(),
                    fields,
                    target_tab_selector: TargetTabSelector::Origin(origin.to_owned()),
                    policy: FillPolicy::FillAndSubmit,
                    grant_cbor,
                    grant_signature,
                },
            );
            rx
        };

        match tokio::time::timeout(Duration::from_secs(30), rx).await {
            Ok(Ok(outcome)) => Ok(outcome),
            Ok(Err(_)) => Err("browser disconnected before replying"),
            Err(_) => {
                self.0.state().agent_fill_waiter = None;
                Err("browser fill timed out")
            }
        }
    }

    /// Ends everything that agents are doing. They stay paired, and may connect again.
    pub fn stop_agents(&self) {
        let state = self.0.state();
        for (id, _) in state.connected(PeerRole::Agent) {
            if let Some(it) = state.connections.get(&id) {
                let _ = it.orders.send(Order::Stop);
            }
        }
    }

    /// Talks to a machine with agents that comes from elsewhere, such as over the relay of the
    /// server. Only an agent can come this way. `name` is what it calls itself, which counts only
    /// while it is paired. Runs until one side ends, and must not be dropped before: ending `from`
    /// is enough. Returns whether it was a machine that is paired.
    pub async fn accept_agent(
        &self,
        name: &str,
        from: impl FrameSource,
        to: impl FrameSink,
    ) -> bool {
        let claim = Claim::new(PeerRole::Agent, name);
        connect(self.0.clone(), claim, from, to).await
    }

    /// Closes all connections, after what was said last has arrived.
    pub async fn stop(&self) {
        {
            let state = self.0.state();
            for id in state.connections.keys() {
                state.close(Some(*id));
            }
        }
        let empty = async {
            loop {
                let moved = self.0.moved.notified();
                tokio::pin!(moved);
                moved.as_mut().enable();
                if self.0.state().connections.is_empty() {
                    return;
                }
                moved.await;
            }
        };
        let _ = tokio::time::timeout(LAST_WORDS, empty).await;
    }
}

/// One connection on this computer from its first to its last message.
async fn serve(hub: Arc<Hub>, mut stream: Stream) {
    let hello = tokio::time::timeout(connection::HANDSHAKE, read_message(&mut stream)).await;
    let Ok(Ok(Some(hello))) = hello else { return };
    let claim = match serde_json::from_slice(&hello) {
        Ok(Hello::Show(what)) => return hub.desk.show(what),
        Ok(Hello::Browser { name }) => Claim::new(PeerRole::Browser, &name),
        Ok(Hello::Agent { name }) => Claim::new(PeerRole::Agent, &name),
        Err(_) => return,
    };
    let (from, to) = local(stream);
    connect(hub, claim, from, to).await;
}

async fn connect(hub: Arc<Hub>, claim: Claim, from: impl FrameSource, to: impl FrameSink) -> bool {
    // Without a name, nobody could tell what they are asked about.
    if claim.role == PeerRole::Agent && (hub.agents.is_none() || claim.name.is_empty()) {
        return false;
    }
    let (orders, inbox) = mpsc::unbounded_channel();
    let id = {
        let mut state = hub.state();
        state.last_connection += 1;
        let id = state.last_connection;
        let connection = Connection {
            peer: None,
            orders,
            active_at: Instant::now(),
        };
        state.connections.insert(id, connection);
        id
    };
    connection::run(&hub, id, claim, from, to, inbox).await;
    hub.ended(id)
}
