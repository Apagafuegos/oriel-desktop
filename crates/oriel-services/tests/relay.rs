//! Machines that come over the relay of a real `oriel-server`, and when the app is there for them.
#![allow(clippy::unwrap_used)]

mod support;

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use oriel_ipc_proto::{
    BridgeIdentity, NoiseTransport, PeerIdentityPublic, initiator_finish, initiator_start,
};
use oriel_platform::Nothing;
use oriel_services::agents::{Access, AgentsState, Lasts, Want};
use oriel_services::bridge::{Request, ServiceHandle, ServiceRuntime};
use oriel_services::requests::{
    AllowAgent, CancelMachinePairing, ConfirmMachinePairing, GetAgents, GetLinkCommand, GetState,
    Lock, Register, RemoveMachine, ResumeAgents, Save, ShareLogin, StartMachinePairing, StopAgents,
    Unlock,
};
use oriel_services::{
    AccountState, Event, LockReason, Pairing, Proof, Secret, Service, ServiceError,
};
use serde_json::json;
use support::local::{Desk, ask, login};
use support::{EMAIL, OtherDevice, PASSWORD, Server};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

const SOON: Duration = Duration::from_secs(20);
/// Longer than any answer on this computer takes.
const NEVER: Duration = Duration::from_secs(2);

struct Desktop {
    services: ServiceHandle<Service, Event>,
    desk: Arc<Desk>,
    _runtime: ServiceRuntime<Service, Event>,
    _folder: tempfile::TempDir,
}

impl Desktop {
    fn register(server: &Server) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let desk = Arc::new(Desk::default());
        let runtime = ServiceRuntime::start(|events| {
            let service = Service::new(folder.path(), Arc::new(Nothing), events)?;
            Ok(service
                .with_agents(|agents| desk.with(agents))
                .with_browsers(folder.path(), &folder.path().join("run")))
        })
        .unwrap();
        let desktop = Self {
            services: runtime.handle(),
            desk,
            _runtime: runtime,
            _folder: folder,
        };
        desktop.tell(Register {
            server: server.url(),
            email: EMAIL.to_owned(),
            password: Secret::new(PASSWORD.to_owned()),
        });
        desktop
    }

    fn tell<Q: Request<Service>>(&self, request: Q) -> Q::Reply {
        let answer = self.services.call_blocking(request);
        answer.unwrap_or_else(|error| panic!("{error}"))
    }

    fn unlock(&self) {
        let password = Secret::new(PASSWORD.to_owned());
        self.tell(Unlock { password });
    }

    #[track_caller]
    fn until(&self, is_so: impl Fn(&AgentsState) -> bool) -> AgentsState {
        eventually(|| Some(self.tell(GetAgents)).filter(|it| is_so(it)))
    }

    /// Returns the command that the user runs on the machine.
    #[track_caller]
    fn start_pairing(&self) -> String {
        let name = "Machine".to_owned();
        self.tell(StartMachinePairing { name });
        let state = self.until(|it| it.link_command.is_some());
        assert_eq!(state.pairing, Some(Pairing::Waiting));
        state.link_command.unwrap()
    }

    #[track_caller]
    fn pair(&self, server: &Server, machine: &mut Agent) {
        let link = Link::read(&self.start_pairing(), server);
        let mut channel = machine.connect(&link.address(server)).unwrap();
        let state = self.until(|it| matches!(it.pairing, Some(Pairing::Comparing { .. })));
        let words = channel.transport.fingerprint();
        let is_confirmed = false;
        assert_eq!(
            state.pairing,
            Some(Pairing::Comparing {
                words,
                name: state.pairing.as_ref().map(name_of).unwrap(),
                is_confirmed
            })
        );
        // Nobody else can use it any more.
        assert_eq!(state.link_command, None);
        channel.say(b"hello");
        self.tell(ConfirmMachinePairing);
        assert_eq!(channel.hear().unwrap(), b"hello");
        machine.holder = Some(channel.transport.peer_id().clone());
        self.until(|it| it.pairing.is_none() && !it.machines.is_empty());
    }

    /// An approval that outlasts a vault that locks itself.
    fn approve(&self) {
        let host = "api.github.com";
        let item_id = self.tell(Save(login("GitHub", host, false)));
        let is_shared = true;
        self.tell(ShareLogin { item_id, is_shared });
        let handle = self.tell(GetAgents).shared[0].handle.clone();
        let access = Access::Read;
        let asking = ask(
            self.desk.agents(),
            [1; 16],
            vec![Want { handle, access }],
            "",
        );
        let prompt = self.until(|it| it.prompt.is_some()).prompt.unwrap().id;
        self.tell(AllowAgent {
            prompt,
            access,
            lasts: Lasts::Today,
            proof: Proof::Password(Secret::new(PASSWORD.to_owned())),
        });
        asking.join().unwrap().unwrap();
    }
}

fn name_of(pairing: &Pairing) -> String {
    match pairing {
        Pairing::Comparing { name, .. } => name.clone(),
        _ => String::new(),
    }
}

#[track_caller]
fn eventually<T>(mut get: impl FnMut() -> Option<T>) -> T {
    let began = Instant::now();
    while began.elapsed() < SOON {
        if let Some(it) = get() {
            return it;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("nothing has happened");
}

/// What `oriel link` gets from the command.
#[derive(Debug, PartialEq, Eq)]
struct Link {
    code: String,
    ticket: String,
}

impl Link {
    fn read(command: &str, server: &Server) -> Self {
        let words: Vec<_> = command.split(' ').collect();
        let url = server.url();
        let [
            "oriel",
            "link",
            "--server",
            origin,
            "--code",
            code,
            "--ticket",
            ticket,
        ] = words[..]
        else {
            panic!("{command}");
        };
        assert_eq!(origin, url);
        assert!(code.len() >= 12 && !ticket.starts_with('-'));
        Self {
            code: code.to_owned(),
            ticket: ticket.to_owned(),
        }
    }

    fn address(&self, server: &Server) -> String {
        let (code, ticket) = (&self.code, &self.ticket);
        let place = format!("pair/ws?ticket={ticket}&code={code}&role=agent");
        relay(server, &place)
    }
}

fn relay(server: &Server, place: &str) -> String {
    let server = server.url().replacen("http", "ws", 1);
    format!("{server}/api/v1/relay/{place}")
}

/// Does what `oriel` does on a machine.
struct Agent {
    identity: BridgeIdentity,
    holder: Option<PeerIdentityPublic>,
    runtime: Arc<tokio::runtime::Runtime>,
}

struct Channel {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    transport: NoiseTransport,
    runtime: Arc<tokio::runtime::Runtime>,
}

impl Agent {
    fn new() -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build();
        Self {
            identity: BridgeIdentity::generate().unwrap(),
            holder: None,
            runtime: Arc::new(runtime.unwrap()),
        }
    }

    /// `None` if nobody is there.
    fn connect(&self, address: &str) -> Option<Channel> {
        self.runtime.block_on(async {
            let (mut socket, _) = connect_async(address).await.unwrap();
            let (state, first) = initiator_start(&self.identity).unwrap();
            socket.send(Message::Binary(first.into())).await.ok()?;
            let second = receive(&mut socket).await?;
            let finished = initiator_finish(state, &self.identity, &second, self.holder.as_ref());
            let (transport, third) = finished.unwrap();
            socket.send(Message::Binary(third.into())).await.ok()?;
            Some(Channel {
                socket,
                transport,
                runtime: self.runtime.clone(),
            })
        })
    }

    /// Reaches the desktop if that is there right now.
    fn try_to_meet(&self, server: &Server, token: &str) -> Option<Channel> {
        let ticket = server.send("POST", "relay/ticket", Some(token), &json!({}));
        let ticket = ticket["ticket"].as_str().unwrap();
        let address = relay(server, &format!("ws?ticket={ticket}&role=agent"));
        let mut channel = self.connect(&address)?;
        channel.say(b"hello");
        (channel.hear()? == b"hello").then_some(channel)
    }

    #[track_caller]
    fn meet(&self, server: &Server, token: &str) -> Channel {
        eventually(|| self.try_to_meet(server, token))
    }

    #[track_caller]
    fn assert_alone(&self, server: &Server, token: &str) {
        eventually(|| self.try_to_meet(server, token).is_none().then_some(()));
        std::thread::sleep(NEVER);
        assert!(self.try_to_meet(server, token).is_none());
    }
}

async fn receive(socket: &mut WebSocketStream<MaybeTlsStream<TcpStream>>) -> Option<Vec<u8>> {
    loop {
        match tokio::time::timeout(NEVER, socket.next()).await.ok()?? {
            Ok(Message::Binary(frame)) => return Some(frame.into()),
            Ok(Message::Ping(_) | Message::Pong(_)) => {}
            _ => return None,
        }
    }
}

impl Channel {
    fn say(&mut self, message: &[u8]) {
        let sealed = self.transport.seal(message).unwrap();
        self.say_as_it_is(sealed);
    }
    fn say_as_it_is(&mut self, frame: Vec<u8>) {
        let sent = self.socket.send(Message::Binary(frame.into()));
        let _ = self.runtime.block_on(sent);
    }
    fn hear(&mut self) -> Option<Vec<u8>> {
        let frame = self.runtime.block_on(receive(&mut self.socket))?;
        Some(self.transport.open(&frame).unwrap())
    }
}

#[test]
fn a_machine_reaches_the_app_whenever_agents_may_work() {
    let Some(server) = Server::start() else {
        return;
    };
    let desktop = Desktop::register(&server);
    let other = OtherDevice::sign_in(&server);
    let token = other.token.as_str();
    let mut machine = Agent::new();
    // Whoever knows no machine leaves them to the phone.
    machine.assert_alone(&server, token);
    desktop.pair(&server, &mut machine);
    assert_eq!(desktop.tell(GetAgents).machines[0].name, "Machine");

    // One after the other. The relay says nothing when one leaves, and none of them is lost.
    drop(machine.meet(&server, token));
    for _ in 0..3 {
        std::thread::sleep(Duration::from_millis(100));
        assert!(machine.try_to_meet(&server, token).is_some());
    }

    let mut channel = machine.meet(&server, token);
    // The app greets first, and only then hears who it is.
    std::thread::sleep(Duration::from_millis(300));
    desktop.tell(StopAgents);
    assert_eq!(channel.hear().unwrap(), b"stopped");
    // The relay keeps a machine whose app has left, and gives it to the next one that comes.
    drop(channel);
    machine.assert_alone(&server, token);
    desktop.tell(ResumeAgents);
    drop(machine.meet(&server, token));

    desktop.tell(Lock(LockReason::Idle));
    machine.assert_alone(&server, token);
    desktop.unlock();
    desktop.approve();
    // The approval outlasts the vault, so the app stays, and can even come back.
    desktop.tell(Lock(LockReason::Idle));
    let mut channel = machine.meet(&server, token);
    channel.say_as_it_is(b"nothing that anybody has sealed".to_vec());
    assert_eq!(channel.hear(), None);
    drop(channel);
    drop(machine.meet(&server, token));
    desktop.tell(Lock(LockReason::System));
    machine.assert_alone(&server, token);
    desktop.unlock();
    drop(machine.meet(&server, token));
    desktop.tell(Lock(LockReason::User));
    machine.assert_alone(&server, token);

    desktop.unlock();
    drop(machine.meet(&server, token));
    let id = desktop.tell(GetAgents).machines[0].id.clone();
    desktop.tell(RemoveMachine(id));
    machine.assert_alone(&server, token);
}

#[test]
fn the_app_comes_back_after_the_server_and_leaves_when_it_is_signed_out() {
    let Some(mut server) = Server::start() else {
        return;
    };
    let desktop = Desktop::register(&server);
    let mut machine = Agent::new();
    desktop.pair(&server, &mut machine);
    server.restart();
    let token = OtherDevice::sign_in(&server).token;
    drop(machine.meet(&server, &token));

    let list = server.send("GET", "account/devices", Some(&token), &json!({}));
    let mut devices = list["devices"].as_array().unwrap().iter();
    let ours = devices.find(|it| it["current"] == false).unwrap();
    let path = format!("account/devices/{}", ours["id"].as_str().unwrap());
    server.send("DELETE", &path, Some(&token), &json!({}));
    // Nobody syncs here, so it is the relay that finds out, once it has to connect again.
    let mut channel = machine.meet(&server, &token);
    channel.say_as_it_is(b"nothing that anybody has sealed".to_vec());
    drop(channel);
    eventually(|| matches!(desktop.tell(GetState), AccountState::SignedOut(_)).then_some(()));
    machine.assert_alone(&server, &token);
}

#[test]
fn the_command_is_renewed_until_the_user_cancels() {
    let Some(server) = Server::start() else {
        return;
    };
    let desktop = Desktop::register(&server);
    let command = desktop.start_pairing();
    let first = Link::read(&command, &server);
    // For copying, with the whole time left.
    let fresh = Link::read(&desktop.tell(GetLinkCommand), &server);
    assert_eq!(first.code, fresh.code);
    assert_ne!(first.ticket, fresh.ticket);
    let mut events = desktop.services.events();
    std::thread::sleep(Duration::from_secs(19));
    let next = desktop.until(|it| it.link_command.as_ref() != Some(&command));
    let next = Link::read(&next.link_command.unwrap(), &server);
    assert_eq!(first.code, next.code);
    assert_ne!(first.ticket, next.ticket);
    let runtime = tokio::runtime::Builder::new_current_thread().build();
    let heard = runtime.unwrap().block_on(events.next());
    assert_eq!(heard, Some(Event::AgentsChanged));

    desktop.tell(CancelMachinePairing);
    let state = desktop.tell(GetAgents);
    assert_eq!((state.pairing, state.link_command), (None, None));
    let fresh = desktop.services.call_blocking(GetLinkCommand);
    assert_eq!(fresh.err(), Some(ServiceError::NotFound));
    // The app is gone from the relay, too.
    let machine = Agent::new();
    assert!(machine.connect(&next.address(&server)).is_none());
}

#[test]
fn without_the_server_a_machine_can_still_be_added_here() {
    let Some(mut server) = Server::start() else {
        return;
    };
    let desktop = Desktop::register(&server);
    server.stop();
    let name = "Machine".to_owned();
    desktop.tell(StartMachinePairing { name });
    std::thread::sleep(NEVER);
    let state = desktop.tell(GetAgents);
    assert_eq!(state.pairing, Some(Pairing::Waiting));
    assert_eq!(state.link_command, None);
    let fresh = desktop.services.call_blocking(GetLinkCommand);
    assert_eq!(fresh.err(), Some(ServiceError::Offline));
}
