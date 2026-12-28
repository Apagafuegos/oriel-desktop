//! What the paired browsers may do with the vault.

use std::path::Path;
use std::sync::Arc;

use oriel_bridge::{AgentDesk, Bridge, BridgeError, Desk, SecurityEvent, Show};

use crate::ServiceError;
use crate::agents::AgentService;
use crate::bridge::Events;
use crate::service::{Event, LockReason};
use crate::vault::Vault;

/// The vault as the bridge sees it.
struct OpenVault {
    vault: Arc<Vault>,
    agents: AgentService,
    events: Events<Event>,
}

impl Desk for OpenVault {
    fn seal(&self, response_key: &[u8]) -> Option<(String, Vec<u8>)> {
        self.vault.seal_session(response_key).ok()
    }
    fn lock(&self) {
        if self.agents.lock(LockReason::Browser, false) {
            self.events.emit(Event::Locked(LockReason::Browser));
        }
    }
    fn changed(&self) {
        self.events.emit(Event::BrowsersChanged);
        self.agents.changed();
    }
    fn asked(&self) {
        self.events.emit(Event::BrowserAsks);
    }
    fn show(&self, what: Show) {
        self.events.emit(Event::Show(what));
    }
    fn alarm(&self, event: SecurityEvent) {
        self.agents.alarm(event);
    }
}

/// Without `desk`, no machine with agents can connect.
pub fn start(
    folder: &Path,
    endpoint: &Path,
    vault: Arc<Vault>,
    agents: AgentService,
    desk: Option<Arc<dyn AgentDesk>>,
    events: Events<Event>,
) -> Bridge {
    let open = OpenVault {
        vault,
        agents,
        events,
    };
    Bridge::start(folder, endpoint.to_owned(), Arc::new(open), desk)
}

impl From<BridgeError> for ServiceError {
    fn from(error: BridgeError) -> Self {
        match error {
            BridgeError::Storage => Self::Storage,
            BridgeError::NotFound => Self::NotFound,
        }
    }
}
