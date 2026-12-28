//! An account on this device, for tests that need no server.

use std::path::Path;
use std::sync::{Arc, Mutex};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use oriel_crypto::{DeviceUnlockRecord, KdfParams, MasterPassword, UserKey};
use oriel_domain::models::{ItemData, ItemKind, LoginUri};
use oriel_services::Draft;
use oriel_services::agents::{
    AgentDesk, AgentId, AgentLink, AgentService, Granted, Refused, Serving, Want,
};

use super::PASSWORD;

/// Somebody has signed in here with [`PASSWORD`]. Comes before the services start.
pub fn sign_in(folder: &Path) {
    let (email, device_id) = ("jane@example.com", super::id());
    let record = DeviceUnlockRecord::seal(
        &MasterPassword::new(PASSWORD).unwrap(),
        KdfParams::constrained_profile(),
        email,
        &device_id,
        &UserKey::try_from_slice(&[9; 32]).unwrap(),
    );
    let account = serde_json::json!({
        "v": 1, "server": "https://oriel.example.com", "email": email,
        "user_id": super::id(), "device_id": device_id,
        "unlock_record": STANDARD.encode(record.unwrap().to_bytes()),
    });
    std::fs::write(folder.join("account.json"), account.to_string()).unwrap();
}

/// A login for `requests::Save`.
pub fn login(name: &str, host: &str, needs_password: bool) -> Draft {
    let mut draft = Draft::new(&ItemKind::Login).unwrap();
    name.clone_into(&mut draft.item.name);
    draft.item.reprompt = needs_password;
    if let ItemData::Login(login) = &mut draft.item.data {
        login.username = Some("jane".to_owned());
        login.password = Some("hush".into());
        login.uris = vec![LoginUri {
            uri: format!("https://{host}"),
            match_rule: None,
            extra: Default::default(),
        }];
    }
    draft
}

pub fn machine() -> AgentId {
    AgentId {
        id: "machine-1".to_owned(),
        name: "Build server".to_owned(),
    }
}

pub type Asking = std::thread::JoinHandle<Result<Vec<Granted>, Refused>>;

/// An agent asks, and waits for the user on a thread of its own.
pub fn ask(agents: AgentService, run: [u8; 16], wants: Vec<Want>, reason: &'static str) -> Asking {
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(agents.ask(&machine(), Some(run), &wants, reason))
    })
}

/// Stands for whoever makes the requests of the agents.
#[derive(Default)]
pub struct Desk(Mutex<Option<AgentService>>);

impl Desk {
    pub fn with(self: &Arc<Self>, agents: AgentService) -> Arc<dyn AgentDesk> {
        *self.0.lock().unwrap() = Some(agents);
        self.clone()
    }
    pub fn agents(&self) -> AgentService {
        self.0.lock().unwrap().clone().unwrap()
    }
}

impl AgentDesk for Desk {
    fn greeting(&self) -> Vec<u8> {
        b"hello".to_vec()
    }
    fn is_greeting(&self, message: &[u8]) -> bool {
        message == b"hello"
    }
    fn farewell(&self) -> Vec<u8> {
        b"stopped".to_vec()
    }
    fn serve(&self, link: AgentLink) -> Serving {
        Box::pin(async move {
            let _link = link;
            std::future::pending().await
        })
    }
}
