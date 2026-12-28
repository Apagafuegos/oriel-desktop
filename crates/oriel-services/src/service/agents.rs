//! What the interface can ask for about agents.

use std::sync::Arc;

use oriel_bridge::{Machine, PeerRole};

use super::Service;
use crate::agents::{Access, AgentEntry, AgentFilter, AgentsState, Lasts, LoginFacts};
use crate::bridge::Request;
use crate::proof::Proof;
use crate::{Secret, ServiceError};

/// Entries of the record that anybody would read.
const MOST_ENTRIES: usize = 500;

/// The machines, the logins they may ask for, and what goes on with them.
pub struct GetAgents;
impl Request<Service> for GetAgents {
    type Reply = AgentsState;
    async fn run(self, it: Arc<Service>) -> Result<AgentsState, ServiceError> {
        let bridge = it.browsers.as_ref().map(oriel_bridge::Bridge::state);
        let bridge = bridge.unwrap_or_default();
        Ok(AgentsState {
            is_available: it.desk.is_some(),
            machines: bridge.machines,
            pairing: bridge.machine_pairing,
            link_command: it.relay.as_ref().and_then(|it| it.command()),
            ..it.agents.view()
        })
    }
}

/// Every login that can be shared with agents, by name.
pub struct GetShareable;
impl Request<Service> for GetShareable {
    type Reply = Vec<LoginFacts>;
    async fn run(self, it: Arc<Service>) -> Result<Vec<LoginFacts>, ServiceError> {
        tokio::task::spawn_blocking(move || it.agents.shareable())
            .await
            .map_err(|_| ServiceError::Stopped)?
    }
}

/// Whether agents may see that a login exists, and ask for it.
pub struct ShareLogin {
    pub item_id: String,
    pub is_shared: bool,
}
impl Request<Service> for ShareLogin {
    type Reply = ();
    async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
        it.agents.share(&self.item_id, self.is_shared)
    }
}

/// Allows what an agent asks for. Without a proof of this moment, nothing happens.
pub struct AllowAgent {
    pub prompt: u64,
    pub access: Access,
    pub lasts: Lasts,
    pub proof: Proof,
}
impl Request<Service> for AllowAgent {
    type Reply = ();
    async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
        let proven = it.prover().prove(self.proof).await?;
        it.agents
            .approve(self.prompt, self.access, self.lasts, &proven)
    }
}

pub struct RefuseAgent(pub u64);
impl Request<Service> for RefuseAgent {
    type Reply = ();
    async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
        it.biometrics.cancel().await;
        it.agents.deny(self.0)
    }
}

pub struct EndApproval(pub String);
impl Request<Service> for EndApproval {
    type Reply = ();
    async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
        it.agents.end_approval(&self.0)
    }
}

/// Ends everything that agents do, at once, and every approval. Works while the vault is locked.
pub struct StopAgents;
impl Request<Service> for StopAgents {
    type Reply = ();
    async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
        it.agents.stop(|| {
            if let Some(bridge) = &it.browsers {
                bridge.stop_agents();
            }
        })
    }
}

/// Lets agents ask again after [`StopAgents`]. Brings no approval back.
pub struct ResumeAgents;
impl Request<Service> for ResumeAgents {
    type Reply = ();
    async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
        it.agents.resume()
    }
}

/// What agents have done, the newest first.
pub struct GetAgentRecord(pub AgentFilter);
impl Request<Service> for GetAgentRecord {
    type Reply = Vec<AgentEntry>;
    async fn run(self, it: Arc<Service>) -> Result<Vec<AgentEntry>, ServiceError> {
        Ok(it.agents.entries(&self.0, MOST_ENTRIES))
    }
}

/// Accepts one new machine, on this computer or over the server. The rest comes with
/// [`AgentsChanged`](super::Event::AgentsChanged).
pub struct StartMachinePairing {
    /// What to call a machine that comes over the server, because it does not say so itself. Gets a
    /// number if there is one already.
    pub name: String,
}
impl Request<Service> for StartMachinePairing {
    type Reply = ();
    async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
        let bridge = it.browsers()?;
        bridge.start_pairing(PeerRole::Agent);
        if let Some(relay) = &it.relay {
            relay.meet(free_name(&self.name, &bridge.state().machines))?;
        }
        Ok(())
    }
}

fn free_name(name: &str, machines: &[Machine]) -> String {
    let is_free = |name: &String| machines.iter().all(|it| it.name != *name);
    let numbered = (2..).map(|it| format!("{name} {it}"));
    let mut names = std::iter::once(name.to_owned()).chain(numbered);
    names.find(is_free).unwrap_or_default()
}

/// The command for the machine that is being added, good for half a minute from now on. Fails if
/// the server cannot be reached.
pub struct GetLinkCommand;
impl Request<Service> for GetLinkCommand {
    type Reply = Secret;
    async fn run(self, it: Arc<Service>) -> Result<Secret, ServiceError> {
        let relay = it.relay.as_ref().ok_or(ServiceError::NotFound)?;
        relay.renew_command().await
    }
}

/// The user sees the same words on the machine.
pub struct ConfirmMachinePairing;
impl Request<Service> for ConfirmMachinePairing {
    type Reply = ();
    async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
        it.browsers()?.confirm_pairing(PeerRole::Agent);
        Ok(())
    }
}

pub struct CancelMachinePairing;
impl Request<Service> for CancelMachinePairing {
    type Reply = ();
    async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
        it.browsers()?.cancel_pairing(PeerRole::Agent);
        if let Some(relay) = &it.relay {
            relay.leave();
        }
        Ok(())
    }
}

/// The machine has to be paired again, and its approvals are over.
pub struct RemoveMachine(pub String);
impl Request<Service> for RemoveMachine {
    type Reply = ();
    async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
        // First what it may do. A pairing that cannot be deleted is worth nothing then.
        let ended = it.agents.remove_machine(&self.0);
        it.browsers()?.remove(PeerRole::Agent, &self.0)?;
        ended
    }
}
