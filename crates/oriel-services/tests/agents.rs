//! What the user decides about agents, through the requests of the interface.

#![allow(clippy::unwrap_used)]

mod support;

use std::sync::Arc;
use std::time::Duration;

use oriel_platform::BiometricError;
use oriel_services::agents::{
    Access, AgentAct, AgentFilter, AgentId, AgentService, AgentsState, Granted, Lasts, Refused,
    Want,
};
use oriel_services::bridge::{Request, ServiceHandle, ServiceRuntime};
use oriel_services::requests::{
    AllowAgent, GetAgentRecord, GetAgents, GetShareable, Lock, RefuseAgent, ResumeAgents, Save,
    ShareLogin, StopAgents, TurnOnBiometrics, Unlock,
};
use oriel_services::{Event, LockReason, Preferences, Proof, Secret, Service, ServiceError};
use support::PASSWORD;
use support::finger::Finger;
use support::local::{Desk, login, sign_in};

const GITHUB: &str = "api.github.com";
const RUN: [u8; 16] = [1; 16];

struct App {
    runtime: ServiceRuntime<Service, Event>,
    services: ServiceHandle<Service, Event>,
    desk: Arc<Desk>,
    finger: Arc<Finger>,
    _folder: tempfile::TempDir,
}

fn machine() -> AgentId {
    AgentId {
        id: "machine-1".to_owned(),
        name: "Build server".to_owned(),
    }
}

fn password(text: &str) -> Proof {
    Proof::Password(Secret::new(text.to_owned()))
}

impl App {
    fn start() -> Self {
        let folder = tempfile::tempdir().unwrap();
        sign_in(folder.path());
        let (desk, finger) = (Arc::new(Desk::default()), Arc::new(Finger::default()));
        let runtime = ServiceRuntime::start(|events| {
            let service = Service::new(folder.path(), finger.clone(), events)?;
            Ok(service.with_agents(|agents| desk.with(agents)))
        })
        .unwrap();
        let app = Self {
            services: runtime.handle(),
            runtime,
            desk,
            finger,
            _folder: folder,
        };
        app.unlock();
        app
    }

    fn tell<Q: Request<Service>>(&self, request: Q) -> Result<Q::Reply, ServiceError> {
        self.services.call_blocking(request)
    }

    fn unlock(&self) {
        let password = Secret::new(PASSWORD.to_owned());
        self.tell(Unlock { password }).unwrap();
    }

    fn agents(&self) -> AgentService {
        self.desk.agents()
    }

    fn state(&self) -> AgentsState {
        self.tell(GetAgents).unwrap()
    }

    /// A login that agents may ask for. Returns what they call it.
    fn share(&self, name: &str, needs_password: bool) -> String {
        let item_id = self
            .tell(Save(login(name, GITHUB, needs_password)))
            .unwrap();
        let is_shared = true;
        self.tell(ShareLogin { item_id, is_shared }).unwrap();
        let shared = self.state().shared.into_iter();
        let mut shared = shared.filter(|it| it.facts.name == name);
        shared.next().unwrap().handle
    }

    /// An agent asks. Returns the number of its prompt, and what it gets in the end.
    fn ask(&self, handle: &str) -> (u64, std::thread::JoinHandle<Result<Vec<Granted>, Refused>>) {
        let (agents, handle) = (self.agents(), handle.to_owned());
        let asking = std::thread::spawn(move || {
            let access = Access::ReadAndChange;
            let wants = [Want { handle, access }];
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(agents.ask(&machine(), Some(RUN), &wants, "To open an issue"))
        });
        for _ in 0..500 {
            if let Some(prompt) = self.state().prompt {
                return (prompt.id, asking);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("nobody was asked");
    }

    fn allow(&self, prompt: u64, lasts: Lasts, proof: Proof) -> Result<(), ServiceError> {
        self.tell(AllowAgent {
            prompt,
            access: Access::ReadAndChange,
            lasts,
            proof,
        })
    }

    fn can_use(&self, handle: &str) -> Result<(), Refused> {
        let id = machine().id;
        let agents = self.agents();
        let lease = agents.authorize(&id, RUN, handle, GITHUB, 443, Access::ReadAndChange);
        lease.map(|it| assert_eq!(it.login.secret.as_str(), "hush"))
    }
}

#[test]
fn agents_get_nothing_from_a_click_alone() {
    let app = App::start();
    let github = app.share("GitHub", false);
    let (prompt, asking) = app.ask(&github);
    // The vault is open, and a program clicks. That proves nothing.
    assert_eq!(
        app.allow(prompt, Lasts::Today, Proof::Unlocked),
        Err(ServiceError::ConfirmationNeeded)
    );
    assert_eq!(
        app.allow(prompt, Lasts::Today, password("wrong")),
        Err(ServiceError::AuthenticationFailed)
    );
    let touch = || Proof::Fingerprint { pin: None };
    // Nobody has set it up.
    assert_eq!(
        app.allow(prompt, Lasts::Today, touch()),
        Err(ServiceError::NoBiometrics)
    );
    assert!(!asking.is_finished());
    assert_eq!(app.can_use(&github), Err(Refused::NotApproved));

    app.allow(prompt, Lasts::Today, password(PASSWORD)).unwrap();
    let granted = asking.join().unwrap().unwrap();
    assert_eq!(granted[0].hosts, [GITHUB]);
    assert_eq!(app.can_use(&github), Ok(()));
    assert_eq!(app.state().approvals.len(), 1);
}

#[test]
fn a_fingerprint_lets_agents_in_but_not_where_the_password_is_needed() {
    let app = App::start();
    let (github, bank) = (app.share("GitHub", false), app.share("Bank", true));
    app.tell(TurnOnBiometrics {
        password: Some(Secret::new(PASSWORD.to_owned())),
        pin: None,
    })
    .unwrap();
    let touch = || Proof::Fingerprint { pin: None };
    let (prompt, asking) = app.ask(&github);
    app.finger.fail(Some(BiometricError::Failed));
    assert_eq!(
        app.allow(prompt, Lasts::Always, touch()),
        Err(ServiceError::NotRecognized)
    );
    app.finger.fail(None);
    app.allow(prompt, Lasts::Always, touch()).unwrap();
    assert!(asking.join().unwrap().is_ok());

    let (prompt, asking) = app.ask(&bank);
    assert_eq!(
        app.allow(prompt, Lasts::Today, touch()),
        Err(ServiceError::PasswordNeeded)
    );
    app.tell(RefuseAgent(prompt)).unwrap();
    assert_eq!(asking.join().unwrap(), Err(Refused::Denied));
    assert_eq!(app.can_use(&bank), Err(Refused::NotApproved));
}

#[test]
fn agents_go_on_or_not_whoever_locks_the_vault() {
    let app = App::start();
    let github = app.share("GitHub", false);
    let approve = || {
        let (prompt, asking) = app.ask(&github);
        app.allow(prompt, Lasts::Once, password(PASSWORD)).unwrap();
        asking.join().unwrap().unwrap();
    };
    approve();
    app.tell(Lock(LockReason::Idle)).unwrap();
    assert_eq!(app.can_use(&github), Ok(()));
    app.tell(Lock(LockReason::System)).unwrap();
    assert_eq!(app.can_use(&github), Err(Refused::Locked));
    app.unlock();
    assert_eq!(app.can_use(&github), Ok(()));
    app.tell(Lock(LockReason::User)).unwrap();
    app.unlock();
    assert_eq!(app.can_use(&github), Err(Refused::NotApproved));

    // The user wants everything to end with the vault.
    approve();
    let preferences = Preferences {
        agents_outlast_lock: false,
        ..Preferences::default()
    };
    app.tell(oriel_services::requests::SetPreferences(preferences))
        .unwrap();
    app.tell(Lock(LockReason::Idle)).unwrap();
    assert_eq!(app.can_use(&github), Err(Refused::Locked));
}

#[test]
fn stopping_agents_ends_a_request_within_a_second() {
    let app = App::start();
    let github = app.share("GitHub", false);
    let (prompt, asking) = app.ask(&github);
    app.allow(prompt, Lasts::Always, password(PASSWORD))
        .unwrap();
    asking.join().unwrap().unwrap();
    let lease = app.agents().authorize(
        &machine().id,
        RUN,
        &github,
        GITHUB,
        443,
        Access::ReadAndChange,
    );
    let mut lease = lease.unwrap();
    let request = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let limit = Duration::from_secs(1);
        runtime.block_on(async { tokio::time::timeout(limit, lease.ended()).await.is_ok() })
    });
    app.tell(StopAgents).unwrap();
    assert!(request.join().unwrap());
    let state = app.state();
    assert!(state.is_stopped && state.approvals.is_empty());
    assert_eq!(app.can_use(&github), Err(Refused::Stopped));
    app.tell(ResumeAgents).unwrap();
    assert_eq!(app.can_use(&github), Err(Refused::NotApproved));
    let entries = app.tell(GetAgentRecord(AgentFilter::default())).unwrap();
    assert_eq!(entries[0].what, AgentAct::Stopped);
}

#[test]
fn agents_can_only_be_given_logins_that_belong_somewhere() {
    let app = App::start();
    let mut nowhere = login("Nowhere", GITHUB, false);
    let id = app.tell(Save(login("GitHub", GITHUB, false))).unwrap();
    if let oriel_domain::models::ItemData::Login(login) = &mut nowhere.item.data {
        login.uris.clear();
    }
    let nowhere = app.tell(Save(nowhere)).unwrap();
    let names: Vec<_> = app.tell(GetShareable).unwrap();
    let names: Vec<_> = names.iter().map(|it| it.item_id.as_str()).collect();
    assert_eq!(names, [id.as_str()]);
    let shared = app.tell(ShareLogin {
        item_id: nowhere,
        is_shared: true,
    });
    assert_eq!(shared, Err(ServiceError::NotFound));
    let state = app.state();
    assert!(state.is_available && state.shared.is_empty());
    drop(app.runtime);
}
