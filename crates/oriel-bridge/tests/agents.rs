//! Machines with agents against the bridge. They come over a relay that the test plays, which sees
//! every frame, and one over the real endpoint.
#![allow(clippy::unwrap_used)]

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use oriel_bridge::{
    AgentDesk, AgentLink, Bridge, BridgeState, Desk, FrameSink, FrameSource, NotUnderstood,
    Pairing, PairingProblem, PeerRole, SecurityEvent, Serving, Show, Violation,
};
use oriel_endpoint::{Hello, connect, read_message, write_message};
use oriel_ipc_proto::{
    AgentFillOutcome, BridgeIdentity, FieldKind, FillPolicy, IpcEnvelope, IpcMessage,
    NoiseTransport, PeerIdentityPublic, TargetTabSelector, UnlockKey, encode_envelope,
    initiator_finish, initiator_start,
};
use tokio::sync::mpsc;
use tokio::time::timeout;

const SOON: Duration = Duration::from_secs(5);

/// The vault is open, so whoever got to ask for it would get it.
#[derive(Default)]
struct App {
    sealed: AtomicUsize,
    asked: AtomicUsize,
    locked: AtomicUsize,
    alarms: Mutex<Vec<SecurityEvent>>,
}
impl Desk for App {
    fn seal(&self, _: &[u8]) -> Option<(String, Vec<u8>)> {
        self.sealed.fetch_add(1, Ordering::SeqCst);
        Some(("jane".into(), b"the key of the vault".to_vec()))
    }
    fn lock(&self) {
        self.locked.fetch_add(1, Ordering::SeqCst);
    }
    fn changed(&self) {}
    fn asked(&self) {
        self.asked.fetch_add(1, Ordering::SeqCst);
    }
    fn show(&self, _: Show) {}
    fn alarm(&self, event: SecurityEvent) {
        self.alarms.lock().unwrap().push(event);
    }
}

/// Repeats what an agent says. Knows no message that begins with anything but `say`.
#[derive(Default)]
struct Echo {
    is_serving: Arc<AtomicBool>,
    names: Arc<Mutex<Vec<String>>>,
}
/// Says when the work for an agent is over, however it ends.
struct Working(Arc<AtomicBool>);
impl Drop for Working {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}
impl AgentDesk for Echo {
    fn greeting(&self) -> Vec<u8> {
        b"welcome".to_vec()
    }
    fn is_greeting(&self, message: &[u8]) -> bool {
        message.starts_with(b"hello")
    }
    fn farewell(&self) -> Vec<u8> {
        b"stopped".to_vec()
    }
    fn serve(&self, mut link: AgentLink) -> Serving {
        self.names.lock().unwrap().push(link.agent.name.clone());
        self.is_serving.store(true, Ordering::SeqCst);
        let working = Working(self.is_serving.clone());
        Box::pin(async move {
            let _working = working;
            while let Some(message) = link.incoming.recv().await {
                if message == b"say goodbye" {
                    let _ = link.outgoing.send(b"goodbye".to_vec()).await;
                    return Ok(());
                }
                if !message.starts_with(b"say") {
                    return Err(NotUnderstood);
                }
                let _ = link.outgoing.send(message).await;
            }
            Ok(())
        })
    }
}

/// One direction of the relay.
struct From(mpsc::Receiver<Vec<u8>>);
struct To(mpsc::Sender<Vec<u8>>);
impl FrameSource for From {
    async fn next(&mut self) -> Option<Vec<u8>> {
        self.0.recv().await
    }
}
impl FrameSink for To {
    async fn send(&mut self, frame: &[u8]) -> Option<()> {
        self.0.send(frame.to_vec()).await.ok()
    }
}

struct Setup {
    folder: tempfile::TempDir,
    app: Arc<App>,
    echo: Arc<Echo>,
    bridge: Bridge,
}
impl Setup {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let (app, echo) = (Arc::new(App::default()), Arc::new(Echo::default()));
        let bridge = Bridge::start(
            folder.path(),
            folder.path().join("run"),
            app.clone(),
            Some(echo.clone()),
        );
        Self {
            folder,
            app,
            echo,
            bridge,
        }
    }
    async fn until(&self, is_so: impl Fn(&BridgeState) -> bool) -> BridgeState {
        eventually(|| Some(self.bridge.state()).filter(|it| is_so(it))).await
    }
    async fn alarm(&self) -> SecurityEvent {
        eventually(|| self.app.alarms.lock().unwrap().pop()).await
    }
    /// The agent got nothing, and neither the vault nor the user was bothered.
    fn assert_untouched(&self) {
        assert_eq!(self.app.sealed.load(Ordering::SeqCst), 0);
        assert_eq!(self.app.asked.load(Ordering::SeqCst), 0);
        assert_eq!(self.app.locked.load(Ordering::SeqCst), 0);
        assert_eq!(self.bridge.state().asking, None);
    }
}

async fn eventually<T>(mut get: impl FnMut() -> Option<T>) -> T {
    timeout(SOON, async {
        loop {
            if let Some(it) = get() {
                return it;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

struct Agent {
    identity: BridgeIdentity,
    holder: Option<PeerIdentityPublic>,
}
struct Channel {
    to: mpsc::Sender<Vec<u8>>,
    from: mpsc::Receiver<Vec<u8>>,
    transport: NoiseTransport,
}

impl Agent {
    fn new() -> Self {
        Self {
            identity: BridgeIdentity::generate().unwrap(),
            holder: None,
        }
    }
    async fn connect(&self, setup: &Setup, name: &str) -> Option<Channel> {
        let (to, theirs) = mpsc::channel(8);
        let (ours, mut from) = mpsc::channel(8);
        let (bridge, name) = (setup.bridge.clone(), name.to_owned());
        tokio::spawn(async move { bridge.accept_agent(&name, From(theirs), To(ours)).await });
        let (state, first) = initiator_start(&self.identity).unwrap();
        to.send(first).await.ok()?;
        let second = from.recv().await?;
        let (transport, third) =
            initiator_finish(state, &self.identity, &second, self.holder.as_ref()).unwrap();
        to.send(third).await.ok()?;
        Some(Channel {
            to,
            from,
            transport,
        })
    }
    /// Pairs, and the user says yes on both sides.
    async fn pair(&mut self, setup: &Setup, name: &str) -> Channel {
        setup.bridge.start_pairing(PeerRole::Agent);
        let mut channel = self.connect(setup, name).await.unwrap();
        let shown = Pairing::Comparing {
            words: channel.transport.fingerprint(),
            name: name.into(),
            is_confirmed: false,
        };
        setup
            .until(|it| it.machine_pairing.as_ref() == Some(&shown))
            .await;
        channel.say(b"hello").await;
        setup.bridge.confirm_pairing(PeerRole::Agent);
        assert_eq!(channel.hear().await.unwrap(), b"welcome");
        self.holder = Some(channel.transport.peer_id().clone());
        setup
            .until(|it| it.machine_pairing.is_none() && it.machines[0].is_connected)
            .await;
        channel
    }
    async fn meet(&self, setup: &Setup, name: &str) -> Channel {
        let mut channel = self.connect(setup, name).await.unwrap();
        channel.say(b"hello").await;
        assert_eq!(channel.hear().await.unwrap(), b"welcome");
        channel
    }
}

impl Channel {
    async fn say(&mut self, message: &[u8]) {
        let sealed = self.transport.seal(message).unwrap();
        // The app may have closed already, which the next read finds.
        let _ = self.to.send(sealed).await;
    }
    async fn say_as_browser(&mut self, message: IpcMessage) {
        let message = encode_envelope(&IpcEnvelope::v1(message)).unwrap();
        self.say(&message).await;
    }
    async fn hear(&mut self) -> Option<Vec<u8>> {
        let frame = timeout(SOON, self.from.recv()).await.unwrap()?;
        Some(self.transport.open(&frame).unwrap())
    }
}

fn unlock_request() -> IpcMessage {
    IpcMessage::UnlockRequest {
        request_id: "1".into(),
        reason: "unlock".into(),
        response_key: UnlockKey::generate().unwrap().public_key(),
    }
}

#[tokio::test]
async fn a_paired_agent_that_asks_to_unlock_is_cut_off_and_gets_nothing() {
    let setup = Setup::new();
    let mut agent = Agent::new();
    let mut channel = agent.pair(&setup, "build-server").await;
    let id = setup.bridge.state().machines[0].id.clone();
    channel.say_as_browser(unlock_request()).await;
    // Not even a refusal.
    assert_eq!(channel.hear().await, None);
    let expected = SecurityEvent {
        id,
        name: "build-server".into(),
        role: PeerRole::Agent,
        violation: Violation::BrowserMessage("unlock/request"),
    };
    assert_eq!(setup.alarm().await, expected);
    setup.until(|it| !it.machines[0].is_connected).await;
    setup.assert_untouched();
    assert!(!setup.echo.is_serving.load(Ordering::SeqCst));

    // Nor instead of the greeting.
    let mut channel = agent.connect(&setup, "build-server").await.unwrap();
    channel.say_as_browser(unlock_request()).await;
    assert_eq!(channel.hear().await.unwrap(), b"welcome");
    assert_eq!(channel.hear().await, None);
    assert_eq!(setup.alarm().await, expected);
    setup.assert_untouched();
}

#[tokio::test]
async fn an_agent_is_refused_every_message_of_browsers() {
    let setup = Setup::new();
    let mut agent = Agent::new();
    drop(agent.pair(&setup, "build-server").await);
    let named = [
        (
            "bridge/hello",
            IpcMessage::BridgeHello {
                client_name: "oriel-extension".into(),
                client_version: "1".into(),
            },
        ),
        (
            "unlock/response",
            IpcMessage::UnlockResponse {
                request_id: "1".into(),
                account_id: None,
                sealed_session_blob: None,
            },
        ),
        (
            "fill/open",
            IpcMessage::FillOpen {
                request_id: "1".into(),
                item_id: "item".into(),
                uri: "https://example.com".into(),
                expires_at: 1,
            },
        ),
        (
            "agent/fill",
            IpcMessage::AgentFillRequest {
                request_id: "1".into(),
                pk_ref: "pk_ref:01ARZ3NDEKTSV4RRFFQ69G5FAV".into(),
                item_id: "item".into(),
                fields: vec![FieldKind::Password],
                target_tab_selector: TargetTabSelector::Active,
                policy: FillPolicy::FillOnly,
                grant_cbor: vec![1],
                grant_signature: vec![2],
            },
        ),
    ];
    for (name, message) in named {
        let mut channel = agent.meet(&setup, "build-server").await;
        channel.say_as_browser(message).await;
        assert_eq!(channel.hear().await, None, "{name}");
        let alarm = setup.alarm().await;
        assert_eq!(alarm.violation, Violation::BrowserMessage(name));
    }
    // These are too short to be told from a message of an agent, so the desk refuses them.
    let short = [
        IpcMessage::LockBroadcast {
            reason: "user".into(),
        },
        IpcMessage::VaultChanged { revision_id: 1 },
        IpcMessage::AgentFillResult(AgentFillOutcome::Err {
            code: oriel_ipc_proto::AgentFillErrorCode::GrantExpired,
        }),
    ];
    for message in short {
        let mut channel = agent.meet(&setup, "build-server").await;
        channel.say_as_browser(message).await;
        assert_eq!(channel.hear().await, None);
        assert_eq!(setup.alarm().await.violation, Violation::NotUnderstood);
    }
    setup.assert_untouched();
}

#[tokio::test]
async fn an_agent_cannot_come_in_as_a_browser() {
    let setup = Setup::new();
    let mut agent = Agent::new();
    drop(agent.pair(&setup, "build-server").await);
    // While the user pairs a browser, so that its handshake is answered.
    setup.bridge.start_pairing(PeerRole::Browser);
    let endpoint = setup.folder.path().join("run");
    while connect(&endpoint).await.is_err() {
        tokio::task::yield_now().await;
    }
    let mut stream = connect(&endpoint).await.unwrap();
    let hello = Hello::Browser {
        name: "Firefox".into(),
    };
    let hello = serde_json::to_vec(&hello).unwrap();
    write_message(&mut stream, &hello).await.unwrap();
    let pack = |it: &[u8]| format!(r#"{{"v":1,"data":"{}"}}"#, STANDARD.encode(it)).into_bytes();
    let (state, first) = initiator_start(&agent.identity).unwrap();
    write_message(&mut stream, &pack(&first)).await.unwrap();
    let second = read_message(&mut stream).await.unwrap().unwrap();
    let second: serde_json::Value = serde_json::from_slice(&second).unwrap();
    let second = STANDARD.decode(second["data"].as_str().unwrap()).unwrap();
    let (_, third) = initiator_finish(state, &agent.identity, &second, None).unwrap();
    write_message(&mut stream, &pack(&third)).await.unwrap();
    assert!(matches!(read_message(&mut stream).await, Ok(None) | Err(_)));
    let alarm = setup.alarm().await;
    assert_eq!(alarm.violation, Violation::WrongRole);
    assert_eq!(alarm.name, "build-server");
    // The browser can still be paired, and the agent is no browser now.
    let state = setup.bridge.state();
    assert_eq!(state.pairing, Some(Pairing::Waiting));
    assert!(state.browsers.is_empty());
    setup.assert_untouched();
}

#[tokio::test]
async fn an_agent_on_this_computer_uses_the_same_endpoint() {
    let setup = Setup::new();
    setup.bridge.start_pairing(PeerRole::Agent);
    let endpoint = setup.folder.path().join("run");
    while connect(&endpoint).await.is_err() {
        tokio::task::yield_now().await;
    }
    let mut stream = connect(&endpoint).await.unwrap();
    write_message(&mut stream, br#"{"agent":{"name":"laptop"}}"#)
        .await
        .unwrap();
    let agent = Agent::new();
    let pack = |it: &[u8]| format!(r#"{{"v":1,"data":"{}"}}"#, STANDARD.encode(it)).into_bytes();
    let (state, first) = initiator_start(&agent.identity).unwrap();
    write_message(&mut stream, &pack(&first)).await.unwrap();
    let second = read_message(&mut stream).await.unwrap().unwrap();
    let second: serde_json::Value = serde_json::from_slice(&second).unwrap();
    let second = STANDARD.decode(second["data"].as_str().unwrap()).unwrap();
    let (transport, third) = initiator_finish(state, &agent.identity, &second, None).unwrap();
    write_message(&mut stream, &pack(&third)).await.unwrap();
    let shown = Pairing::Comparing {
        words: transport.fingerprint(),
        name: "laptop".into(),
        is_confirmed: false,
    };
    setup
        .until(|it| it.machine_pairing.as_ref() == Some(&shown))
        .await;
}

#[tokio::test]
async fn the_name_of_a_machine_stays_that_of_the_pairing() {
    let setup = Setup::new();
    let mut agent = Agent::new();
    drop(agent.pair(&setup, "build-server").await);
    agent.meet(&setup, "Jane’s laptop").await;
    setup
        .until(|it| it.machines[0].name == "build-server")
        .await;
    assert_eq!(
        *setup.echo.names.lock().unwrap(),
        ["build-server", "build-server"]
    );
    // Another machine that takes the same name can still be told apart.
    setup.bridge.start_pairing(PeerRole::Agent);
    let mut other = Agent::new()
        .connect(&setup, "Build-\u{200b}server\n")
        .await
        .unwrap();
    other.say(b"hello").await;
    setup
        .until(|it| matches!(it.machine_pairing, Some(Pairing::Comparing { .. })))
        .await;
    setup.bridge.confirm_pairing(PeerRole::Agent);
    let state = setup.until(|it| it.machines.len() == 2).await;
    let mut names: Vec<_> = state.machines.iter().map(|it| it.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["Build-server 2", "build-server"]);
}

#[tokio::test]
async fn pairing_allows_one_handshake_and_only_the_user_starts_another() {
    let setup = Setup::new();
    assert!(Agent::new().connect(&setup, "a").await.is_none());

    setup.bridge.start_pairing(PeerRole::Agent);
    let first = Agent::new().connect(&setup, "a").await.unwrap();
    let is_comparing =
        |it: &BridgeState| matches!(it.machine_pairing, Some(Pairing::Comparing { .. }));
    let before = setup.until(is_comparing).await.machine_pairing;
    assert!(Agent::new().connect(&setup, "b").await.is_none());
    assert_eq!(setup.bridge.state().machine_pairing, before);

    // The words are different.
    setup.bridge.cancel_pairing(PeerRole::Agent);
    let mut first = first;
    assert_eq!(first.hear().await, None);
    assert_eq!(setup.bridge.state(), BridgeState::default());
    assert!(Agent::new().connect(&setup, "a").await.is_none());

    // Somebody who gives up in the middle has used the try up.
    setup.bridge.start_pairing(PeerRole::Agent);
    drop(Agent::new().connect(&setup, "a").await.unwrap());
    let failed = Some(Pairing::Ended(PairingProblem::Failed));
    setup.until(|it| it.machine_pairing == failed).await;
    assert!(Agent::new().connect(&setup, "a").await.is_none());
    assert!(setup.bridge.state().machines.is_empty());
}

#[tokio::test]
async fn a_yes_for_a_browser_is_none_for_a_machine() {
    let setup = Setup::new();
    setup.bridge.start_pairing(PeerRole::Agent);
    let mut agent = Agent::new().connect(&setup, "a").await.unwrap();
    agent.say(b"hello").await;
    let is_comparing =
        |it: &BridgeState| matches!(it.machine_pairing, Some(Pairing::Comparing { .. }));
    setup.until(is_comparing).await;
    setup.bridge.confirm_pairing(PeerRole::Browser);
    setup.bridge.cancel_pairing(PeerRole::Browser);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let state = setup.bridge.state();
    assert!(is_comparing(&state) && state.machines.is_empty());
    assert_eq!(state.pairing, None);
}

#[tokio::test(start_paused = true)]
async fn pairing_is_over_after_two_minutes_whatever_has_happened() {
    let setup = Setup::new();
    setup.bridge.start_pairing(PeerRole::Agent);
    tokio::time::sleep(Duration::from_secs(100)).await;
    let mut agent = Agent::new().connect(&setup, "a").await.unwrap();
    agent.say(b"hello").await;
    tokio::time::sleep(Duration::from_secs(19)).await;
    let state = setup.bridge.state();
    assert!(matches!(
        state.machine_pairing,
        Some(Pairing::Comparing { .. })
    ));
    tokio::time::sleep(Duration::from_secs(2)).await;
    let expired = Some(Pairing::Ended(PairingProblem::Expired));
    assert_eq!(setup.bridge.state().machine_pairing, expired);
    setup.bridge.confirm_pairing(PeerRole::Agent);
    assert!(agent.from.recv().await.is_none());
    assert!(setup.bridge.state().machines.is_empty());
}

#[tokio::test]
async fn messages_go_both_ways_until_the_user_stops_the_agents() {
    let setup = Setup::new();
    let mut agent = Agent::new();
    let mut channel = agent.pair(&setup, "a").await;
    for at in 0..20 {
        let message = format!("say {at}");
        channel.say(message.as_bytes()).await;
        assert_eq!(channel.hear().await.unwrap(), message.as_bytes());
    }
    let begun = std::time::Instant::now();
    setup.bridge.stop_agents();
    assert_eq!(channel.hear().await.unwrap(), b"stopped");
    assert_eq!(channel.hear().await, None);
    assert!(!setup.echo.is_serving.load(Ordering::SeqCst));
    assert!(begun.elapsed() < Duration::from_secs(1));

    // The pairing stays, and its last words arrive.
    let mut channel = agent.meet(&setup, "a").await;
    channel.say(b"say goodbye").await;
    assert_eq!(channel.hear().await.unwrap(), b"goodbye");
    assert_eq!(channel.hear().await, None);
}

#[tokio::test]
async fn stopping_does_not_wait_for_an_agent_that_never_reads() {
    let setup = Setup::new();
    let mut agent = Agent::new();
    let mut channel = agent.pair(&setup, "a").await;
    for _ in 0..64 {
        let sealed = channel.transport.seal(b"say").unwrap();
        if timeout(Duration::from_millis(50), channel.to.send(sealed))
            .await
            .is_err()
        {
            break;
        }
    }
    let begun = std::time::Instant::now();
    setup.bridge.stop_agents();
    setup.until(|it| !it.machines[0].is_connected).await;
    assert!(begun.elapsed() < Duration::from_secs(1));
    assert!(!setup.echo.is_serving.load(Ordering::SeqCst));
}

#[tokio::test]
async fn a_removed_machine_is_cut_off_at_once() {
    let setup = Setup::new();
    let mut agent = Agent::new();
    let mut channel = agent.pair(&setup, "a").await;
    let id = setup.bridge.state().machines[0].id.clone();
    // Not as a browser.
    setup.bridge.remove(PeerRole::Browser, &id).unwrap();
    assert_eq!(setup.bridge.state().machines.len(), 1);
    setup.bridge.remove(PeerRole::Agent, &id).unwrap();
    assert_eq!(channel.hear().await, None);
    assert!(agent.connect(&setup, "a").await.is_none());
}

#[tokio::test]
async fn a_relay_that_changes_or_repeats_a_frame_ends_the_connection() {
    let setup = Setup::new();
    let mut agent = Agent::new();
    let mut channel = agent.pair(&setup, "a").await;
    let frame = channel.transport.seal(b"say once").unwrap();
    channel.to.send(frame.clone()).await.unwrap();
    assert_eq!(channel.hear().await.unwrap(), b"say once");
    channel.to.send(frame).await.unwrap();
    assert_eq!(channel.hear().await, None);

    let mut channel = agent.meet(&setup, "a").await;
    let mut frame = channel.transport.seal(b"say it").unwrap();
    frame[0] ^= 1;
    channel.to.send(frame).await.unwrap();
    assert_eq!(channel.hear().await, None);
}
