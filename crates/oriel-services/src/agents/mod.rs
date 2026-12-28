//! What agents on other machines may do with the logins of the user.
//!
//! An agent sees only the logins that the user shares with agents, and uses only those that the
//! user has approved for its machine. It never gets a secret: whoever makes the requests in its
//! name asks here for every single one, and learns at once when an approval ends.

mod approvals;
pub mod holder;
mod limits;
mod login;
mod record;
pub(crate) mod relay;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use oriel_bridge::{Machine, Pairing, PeerRole, SecurityEvent, plain};
use oriel_crypto::WrappingKey;
use oriel_domain::agent::SecretHandle;
use serde::{Deserialize, Serialize};
use tokio::sync::{oneshot, watch};

use self::approvals::{AgentApprovalStore, Approval, DAY, Moment, SavedApproval};
use self::limits::Limits;
use self::record::AgentRecord;
use crate::bridge::Events;
use crate::files::Files;
use crate::proof::Proven;
use crate::records::{Record, bytes};
use crate::service::{Event, LockReason};
use crate::vault::Vault;
use crate::{Secret, ServiceError};

pub use self::holder::{holder_desk, holder_desk_with_engine};
pub use self::record::{AgentAct, AgentCall, AgentEntry, AgentFilter, CallResult, Named};
pub use oriel_bridge::{AgentDesk, AgentId, AgentLink, NotUnderstood, Serving};

const FILE: &str = "agents.json";
const APPROVALS: &str = "agents-approvals.json";
/// How long a prompt waits for the user.
const ANSWER: Duration = Duration::from_secs(2 * 60);
/// Logins in one prompt.
const MOST_LOGINS: usize = 8;
/// Letters of what an agent says about why it asks.
const MOST_REASON: usize = 300;

/// One start of an agent on its machine.
pub type RunId = [u8; 16];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Access {
    Read,
    ReadAndChange,
}

/// How long the user approves something for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Lasts {
    /// For one run, and a day at most.
    Once,
    /// Until midnight.
    Today,
    Always,
}

/// What everybody may know about a login that agents can use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginFacts {
    pub item_id: String,
    pub name: String,
    /// As the user has called it, for a key of a service.
    pub service: Option<String>,
    /// Where its secret may go, such as `api.github.com` or `git.example.com:8443`.
    pub hosts: Vec<String>,
    /// The user wants to enter the master password for it.
    pub needs_password: bool,
}

/// A login with its secret, for the requests that were approved.
pub struct AgentLogin {
    pub facts: LoginFacts,
    pub username: Option<Secret>,
    pub secret: Secret,
}

impl Clone for AgentLogin {
    fn clone(&self) -> Self {
        Self {
            facts: self.facts.clone(),
            username: self.username.clone(),
            secret: self.secret.clone(),
        }
    }
}

/// A login that agents may ask for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedLogin {
    /// What agents call it. Says nothing about the item.
    pub handle: String,
    pub facts: LoginFacts,
}

/// What an agent asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Want {
    pub handle: String,
    pub access: Access,
}

/// What an agent may use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Granted {
    pub login: SharedLogin,
    /// Of the hosts in `login`, those that the user has approved.
    pub hosts: Vec<String>,
    pub access: Access,
    /// Milliseconds since 1970. `None` until the user ends it.
    pub ends_at: Option<i64>,
}

/// Permission for one request, with what it needs.
pub struct Lease {
    pub login: AgentLogin,
    /// Of the approval. Placeholders must not outlast it.
    pub ends_at: Option<i64>,
    ended: watch::Receiver<()>,
}

impl Lease {
    /// Once this returns, the request has to end, whatever it is doing.
    pub async fn ended(&mut self) {
        while self.ended.changed().await.is_ok() {}
    }

    #[must_use]
    pub fn has_ended(&self) -> bool {
        self.ended.has_changed().is_err()
    }
}

/// Why an agent does not get what it wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "kebab-case")]
pub enum Refused {
    /// Also for a login that does not exist, or that the user does not share.
    #[error("not approved")]
    NotApproved,
    #[error("the user has said no")]
    Denied,
    /// The user has not answered yet, or answers something else first.
    #[error("waiting for the user")]
    Waiting,
    #[error("too many prompts")]
    TooOften,
    #[error("too many logins in one prompt")]
    TooMany,
    /// It would need [`Access::ReadAndChange`].
    #[error("approved for reading only")]
    OnlyReading,
    #[error("the login does not belong to this website")]
    OtherHost,
    #[error("the vault is locked")]
    Locked,
    #[error("the user has stopped all agents")]
    Stopped,
}

/// A login in a prompt. Everything here comes from the vault, not from the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskedLogin {
    pub item_id: String,
    pub name: String,
    pub hosts: Vec<String>,
    pub access: Access,
}

/// What an agent wants and only the user can decide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentPrompt {
    pub id: u64,
    pub machine: String,
    pub logins: Vec<AskedLogin>,
    /// What the agent says about it. Could be a lie.
    pub reason: Option<String>,
    /// Only the master password counts, and nothing is approved for always.
    pub needs_password: bool,
}

impl AgentPrompt {
    /// The most that any of the logins is needed for.
    #[must_use]
    pub fn access(&self) -> Access {
        let all = self.logins.iter().map(|it| it.access);
        all.max().unwrap_or(Access::Read)
    }
}

/// An approval, for the user to see.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveApproval {
    pub id: String,
    pub machine: Named,
    pub login: Named,
    pub hosts: Vec<String>,
    pub access: Access,
    pub lasts: Lasts,
    pub ends_at: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentsState {
    /// Whether this app can do anything for agents.
    pub is_available: bool,
    /// The user has stopped them. Nothing works until the user lets them go on.
    pub is_stopped: bool,
    pub machines: Vec<Machine>,
    pub pairing: Option<Pairing>,
    /// What the user runs on the machine while the pairing waits for it. `None` if the server
    /// cannot bring the machine here.
    pub link_command: Option<String>,
    /// By name.
    pub shared: Vec<SharedLogin>,
    pub approvals: Vec<ActiveApproval>,
    /// The first one, if there are more.
    pub prompt: Option<AgentPrompt>,
}

/// Next to the vault. Whatever says something about it is encrypted.
#[derive(Default, Serialize, Deserialize)]
struct Saved {
    v: u32,
    is_stopped: bool,
    /// Milliseconds since 1970. No approval from before counts.
    stopped_at: Option<i64>,
    #[serde(with = "bytes")]
    shares: Vec<u8>,
    #[serde(with = "bytes")]
    record_key: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
struct SealedApprovals {
    v: u32,
    #[serde(with = "bytes")]
    approvals: Vec<u8>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Share {
    item_id: String,
    handle: String,
}

struct OpenPrompt {
    prompt: AgentPrompt,
    machine: AgentId,
    run: Option<RunId>,
    answer: Option<oneshot::Sender<Result<(), Refused>>>,
}

struct State {
    /// Whose logins these are. `None` until the vault was open once.
    user_id: Option<String>,
    saved: Saved,
    shares: Vec<Share>,
    approvals: AgentApprovalStore,
    prompts: Vec<OpenPrompt>,
    next_prompt: u64,
    limits: Limits,
    record: AgentRecord,
    opened_at: Option<Moment>,
}

struct Inner {
    files: Files,
    vault: Arc<Vault>,
    events: Events<Event>,
    state: Mutex<State>,
    /// Whether the app has been told since it last looked. An agent could cause events as fast as
    /// it likes, and they must not push out the ones that matter, such as that of locking.
    is_change_told: AtomicBool,
    is_record_told: AtomicBool,
    /// Something has changed that may matter to the [`relay`]. Never skips anything.
    moved: watch::Sender<()>,
}

/// Decides about everything that agents want. Whoever has a clone sees the same.
#[derive(Clone)]
pub struct AgentService(Arc<Inner>);

impl AgentService {
    pub(crate) fn new(files: Files, vault: Arc<Vault>, events: Events<Event>) -> Self {
        let state = State {
            user_id: None,
            saved: files.read(FILE).unwrap_or_default(),
            shares: Vec::new(),
            approvals: AgentApprovalStore::default(),
            prompts: Vec::new(),
            next_prompt: 1,
            limits: Limits::default(),
            record: AgentRecord::new(files.clone()),
            opened_at: None,
        };
        Self(Arc::new(Inner {
            files,
            vault,
            events,
            state: Mutex::new(state),
            is_change_told: AtomicBool::new(false),
            is_record_told: AtomicBool::new(false),
            moved: watch::Sender::new(()),
        }))
    }

    /// A panic elsewhere must not keep agents from being stopped.
    fn state(&self) -> MutexGuard<'_, State> {
        let state = self.0.state.lock();
        state.unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn changed(&self) {
        self.0.moved.send_replace(());
        if !self.0.is_change_told.swap(true, Ordering::SeqCst) {
            self.0.events.emit(Event::AgentsChanged);
        }
    }

    /// Hears of every change, unlike the app, which hears of the next one only once it has looked.
    pub(crate) fn moves(&self) -> watch::Receiver<()> {
        self.0.moved.subscribe()
    }

    /// Whether an agent could get anything: the user has not stopped them, and the vault is open or
    /// approved logins outlast it.
    pub(crate) fn is_serving(&self) -> bool {
        let state = self.state();
        state.user_id.is_some()
            && state.is_allowed().is_ok()
            && (self.0.vault.is_open() || state.approvals.is_holding())
    }

    fn recorded(&self) {
        if !self.0.is_record_told.swap(true, Ordering::SeqCst) {
            self.0.events.emit(Event::AgentsRecorded);
        }
    }

    // For whoever makes the requests in the name of the agents.

    /// The shared logins whose name or website contains `text`. All of them if it is empty.
    pub fn find(&self, text: &str) -> Result<Vec<SharedLogin>, Refused> {
        let state = self.state();
        state.is_allowed()?;
        if !self.0.vault.is_open() {
            return Err(Refused::Locked);
        }
        let text = text.trim().to_lowercase();
        let mut found = state.shared(&self.0.vault);
        found.retain(|it| {
            it.facts.name.to_lowercase().contains(&text)
                || it.facts.hosts.iter().any(|it| it.contains(&text))
        });
        Ok(found)
    }

    /// Asks the user for whatever is not approved yet, and waits for the answer. Dropping the
    /// future takes the prompt away.
    pub async fn ask(
        &self,
        machine: &AgentId,
        run: Option<RunId>,
        wants: &[Want],
        reason: &str,
    ) -> Result<Vec<Granted>, Refused> {
        let (id, answer) = match self.begin(machine, run, wants, reason, Moment::now())? {
            Begun::Granted(granted) => return Ok(granted),
            Begun::Asked(id, answer) => (id, answer),
        };
        self.0.events.emit(Event::AgentAsks);
        let _gone = Withdraw(self, id);
        match tokio::time::timeout(ANSWER, answer).await {
            Ok(Ok(answer)) => answer?,
            _ => return Err(Refused::Waiting),
        }
        self.granted(machine, run, wants)
    }

    fn begin(
        &self,
        machine: &AgentId,
        run: Option<RunId>,
        wants: &[Want],
        reason: &str,
        now: Moment,
    ) -> Result<Begun, Refused> {
        let mut state = self.state();
        state.is_allowed()?;
        state.approvals.tidy(now);
        if wants.is_empty() || wants.len() > MOST_LOGINS {
            return Err(Refused::TooMany);
        }
        let vault = &self.0.vault;
        let is_open = vault.is_open();
        // Another website of a login is something new that only the user can approve.
        let is_enough = |it: &Granted| !is_open || it.hosts.len() == it.login.facts.hosts.len();
        if let Ok(granted) = state.granted(vault, machine, run, wants)
            && granted.iter().all(is_enough)
        {
            return Ok(Begun::Granted(granted));
        }
        if !is_open {
            return Err(Refused::Locked);
        }
        let mut logins: Vec<AskedLogin> = Vec::new();
        let mut needs_password = false;
        for want in wants {
            let item_id = state.item_of(&want.handle)?.to_owned();
            if state
                .grant(vault, machine, run, want)
                .is_ok_and(|it| is_enough(&it))
            {
                continue;
            }
            let login = vault.agent_login(&item_id);
            let facts = login.map_err(|_| Refused::NotApproved)?.facts;
            if state
                .limits
                .is_denied(&machine.id, run, &item_id, now.steady)
            {
                return Err(Refused::Denied);
            }
            needs_password |= facts.needs_password;
            match logins.iter_mut().find(|it| it.item_id == item_id) {
                Some(asked) => asked.access = asked.access.max(want.access),
                None => logins.push(AskedLogin {
                    item_id,
                    name: facts.name,
                    hosts: facts.hosts,
                    access: want.access,
                }),
            }
        }
        // One at a time. The user would not know which of two they answer.
        if state.prompts.iter().any(|it| it.machine.id == machine.id) {
            return Err(Refused::Waiting);
        }
        if !state.limits.may_ask(&machine.id, now.steady) {
            return Err(Refused::TooOften);
        }
        let id = state.next_prompt;
        state.next_prompt += 1;
        let (answer, answered) = oneshot::channel();
        state.prompts.push(OpenPrompt {
            prompt: AgentPrompt {
                id,
                machine: machine.name.clone(),
                logins,
                reason: Some(plain(reason, MOST_REASON)).filter(|it| !it.is_empty()),
                needs_password,
            },
            machine: machine.clone(),
            run,
            answer: Some(answer),
        });
        Ok(Begun::Asked(id, answered))
    }

    /// What this machine may use of `wants`, without asking anybody. Fails if it is not all.
    pub fn granted(
        &self,
        machine: &AgentId,
        run: Option<RunId>,
        wants: &[Want],
    ) -> Result<Vec<Granted>, Refused> {
        let mut state = self.state();
        state.is_allowed()?;
        state.approvals.tidy(Moment::now());
        state.granted(&self.0.vault, machine, run, wants)
    }

    /// Everything that a run on this machine may use.
    pub fn all_granted(&self, machine: &AgentId, run: Option<RunId>) -> Vec<Granted> {
        let mut state = self.state();
        if state.is_allowed().is_err() {
            return Vec::new();
        }
        state.approvals.tidy(Moment::now());
        let shares = state.shares.iter().map(|it| Want {
            handle: it.handle.clone(),
            access: Access::Read,
        });
        let grant = |it: Want| state.grant(&self.0.vault, machine, run, &it).ok();
        shares.filter_map(grant).collect()
    }

    /// Asked before every single request, with the website that it really goes to and the access
    /// that it really needs. Records nothing: tell [`record`](Self::record) what came of it.
    pub fn authorize(
        &self,
        machine_id: &str,
        run: RunId,
        handle: &str,
        host: &str,
        port: u16,
        needs: Access,
    ) -> Result<Lease, Refused> {
        let site = site(host, port);
        self.authorize_at(machine_id, run, handle, &site, needs, Moment::now())
    }

    fn authorize_at(
        &self,
        machine_id: &str,
        run: RunId,
        handle: &str,
        site: &str,
        needs: Access,
        now: Moment,
    ) -> Result<Lease, Refused> {
        let mut state = self.state();
        state.is_allowed()?;
        state.approvals.tidy(now);
        let item_id = state.item_of(handle)?.to_owned();
        let login = state.login(&self.0.vault, &item_id)?;
        let usable: Vec<_> = state
            .approvals
            .of(machine_id, Some(run), &item_id)
            .filter(|it| state.is_usable(&self.0.vault, it, &login))
            .collect();
        if usable.is_empty() {
            return Err(Refused::NotApproved);
        }
        let is_here = |hosts: &[String]| hosts.iter().any(|it| it == site);
        if !is_here(&login.facts.hosts) || !usable.iter().any(|it| is_here(&it.hosts)) {
            return Err(Refused::OtherHost);
        }
        let mut fitting = usable.iter().filter(|it| is_here(&it.hosts));
        let approval = fitting.find(|it| it.access >= needs);
        let approval = approval.ok_or(Refused::OnlyReading)?;
        let lease = Lease {
            login,
            ends_at: approval.until.map(|it| it.unix_ms),
            ended: approval.ended(),
        };
        let id = approval.id.clone();
        state.approvals.bind(&id, run);
        Ok(lease)
    }

    /// The agent has ended, or its machine is gone.
    pub fn end_run(&self, machine_id: &str, run: RunId) {
        let mut state = self.state();
        state.approvals.end_run(machine_id, run);
        state.limits.end_run(machine_id, run);
        drop(state);
        self.changed();
    }

    /// Every request, also those that were refused.
    pub fn record(&self, machine: &AgentId, call: &AgentCall<'_>) {
        let mut state = self.state();
        let item = call.handle.and_then(|it| state.item_of(it).ok());
        let item = item.map(str::to_owned);
        let login = item.map(|id| state.named(&self.0.vault, id));
        state.write(Some(machine), login, AgentAct::of(call));
        drop(state);
        self.recorded();
    }

    // For the app.

    /// Whether a login can be shared: it has a secret, and a website where that belongs.
    pub(crate) fn shareable(&self) -> Result<Vec<LoginFacts>, ServiceError> {
        self.0.vault.agent_logins()
    }

    pub(crate) fn share(&self, item_id: &str, is_shared: bool) -> Result<(), ServiceError> {
        let mut state = self.state();
        let mut shares = state.shares.clone();
        shares.retain(|it| it.item_id != item_id);
        if is_shared {
            self.0.vault.agent_login(item_id)?;
            if shares.len() < state.shares.len() {
                return Ok(());
            }
            let now = u64::try_from(Moment::now().unix_ms).unwrap_or_default();
            let handle = SecretHandle::generate(now).map_err(|_| ServiceError::Damaged)?;
            shares.push(Share {
                item_id: item_id.to_owned(),
                handle: handle.as_str().to_owned(),
            });
        }
        let user_id = state.user_id.clone().ok_or(ServiceError::VaultLocked)?;
        let text = serde_json::to_vec(&shares).map_err(|_| ServiceError::Damaged)?;
        state.saved.shares = self.0.vault.seal(Record::agent_logins(&user_id), &text)?;
        self.0.files.write(FILE, &state.saved)?;
        state.shares = shares;
        let result = if is_shared {
            Ok(())
        } else {
            self.end_where(&mut state, |it| it.item_id == item_id)
        };
        drop(state);
        self.changed();
        result
    }

    /// The user allows what a prompt asks for. `access` is the most that they allow.
    pub(crate) fn approve(
        &self,
        prompt_id: u64,
        access: Access,
        lasts: Lasts,
        proven: &Proven,
    ) -> Result<(), ServiceError> {
        self.approve_at(prompt_id, access, lasts, proven, Moment::now())
    }

    fn approve_at(
        &self,
        prompt_id: u64,
        access: Access,
        lasts: Lasts,
        proven: &Proven,
        now: Moment,
    ) -> Result<(), ServiceError> {
        let mut state = self.state();
        let at = state
            .prompts
            .iter()
            .position(|it| it.prompt.id == prompt_id);
        let at = at.ok_or(ServiceError::NotFound)?;
        if !proven.is_current(&self.0.vault) {
            return Err(ServiceError::VaultLocked);
        }
        let asked = &state.prompts[at];
        let mut needs_password = asked.prompt.needs_password;
        for login in &asked.prompt.logins {
            // The user may have changed the login since.
            needs_password |= self
                .0
                .vault
                .agent_login(&login.item_id)?
                .facts
                .needs_password;
        }
        if needs_password && (!proven.is_by_password() || lasts == Lasts::Always) {
            return Err(ServiceError::PasswordNeeded);
        }
        let mut asked = state.prompts.remove(at);
        for login in &asked.prompt.logins {
            let access = access.min(login.access);
            let machine = asked.machine.clone();
            let approval = Approval::new(machine, login, access, lasts, asked.run, now);
            state.approvals.add(approval);
        }
        // Without the file, it still counts until the app ends.
        let result = if lasts == Lasts::Always {
            self.save_approvals(&state)
        } else {
            Ok(())
        };
        for login in &asked.prompt.logins {
            let access = access.min(login.access);
            let act = AgentAct::Approved { access, lasts };
            state.write(Some(&asked.machine), Some(login.into()), act);
        }
        if let Some(answer) = asked.answer.take() {
            let _ = answer.send(Ok(()));
        }
        drop(state);
        self.changed();
        result
    }

    /// The user does not allow it. The same run does not ask again.
    pub(crate) fn deny(&self, prompt_id: u64) -> Result<(), ServiceError> {
        let mut state = self.state();
        let at = state
            .prompts
            .iter()
            .position(|it| it.prompt.id == prompt_id);
        let mut asked = state.prompts.remove(at.ok_or(ServiceError::NotFound)?);
        let now = Moment::now();
        for login in &asked.prompt.logins {
            state
                .limits
                .deny(&asked.machine.id, asked.run, &login.item_id, now.steady);
            state.write(Some(&asked.machine), Some(login.into()), AgentAct::Denied);
        }
        if let Some(answer) = asked.answer.take() {
            let _ = answer.send(Err(Refused::Denied));
        }
        drop(state);
        self.changed();
        Ok(())
    }

    /// The user ends one approval.
    pub(crate) fn end_approval(&self, id: &str) -> Result<(), ServiceError> {
        let mut state = self.state();
        let result = self.end_where(&mut state, |it| it.id == id);
        drop(state);
        self.changed();
        result
    }

    /// The machine is no longer paired.
    pub(crate) fn remove_machine(&self, machine_id: &str) -> Result<(), ServiceError> {
        let mut state = self.state();
        state.close_prompts(Refused::NotApproved, |it| it.machine.id == machine_id);
        let result = self.end_where(&mut state, |it| it.machine.id == machine_id);
        drop(state);
        self.changed();
        result
    }

    fn end_where(
        &self,
        state: &mut State,
        is_ended: impl Fn(&Approval) -> bool,
    ) -> Result<(), ServiceError> {
        let ended = state.approvals.end(is_ended);
        let has_saved = ended.iter().any(|it| it.lasts == Lasts::Always);
        for approval in ended {
            let login = Named {
                id: approval.item_id,
                name: approval.login_name,
            };
            state.write(Some(&approval.machine), Some(login), AgentAct::Ended);
        }
        if has_saved {
            self.save_approvals(state)?;
        }
        Ok(())
    }

    /// Ends everything that agents do and may do, at once. Nothing works until
    /// [`resume`](Self::resume), and then every login has to be approved again. `tell` lets the
    /// agents know why, before anybody hangs up on them.
    pub(crate) fn stop(&self, tell: impl FnOnce()) -> Result<(), ServiceError> {
        let mut state = self.state();
        let now = Moment::now();
        // First what cannot fail.
        state.approvals.clear();
        state.close_prompts(Refused::Stopped, |_| true);
        state.saved.is_stopped = true;
        state.saved.stopped_at = Some(now.unix_ms);
        let act = AgentAct::Stopped;
        state.write_at(now.unix_ms, None, None, act);
        let removed = self.0.files.remove(APPROVALS);
        let written = self.0.files.write(FILE, &state.saved);
        drop(state);
        tell();
        self.changed();
        removed.and(written)
    }

    /// Agents may ask again.
    pub(crate) fn resume(&self) -> Result<(), ServiceError> {
        let mut state = self.state();
        state.saved.is_stopped = false;
        let result = self.0.files.write(FILE, &state.saved);
        drop(state);
        self.changed();
        result
    }

    /// A paired machine has done something that no agent does. The bridge has cut it off.
    pub(crate) fn alarm(&self, event: SecurityEvent) {
        if event.role != PeerRole::Agent {
            return;
        }
        let machine = AgentId {
            id: event.id,
            name: event.name,
        };
        let mut state = self.state();
        state.write(Some(&machine), None, event.violation.into());
        drop(state);
        self.recorded();
    }

    /// Locks the vault, and decides what goes on without it. Returns whether the vault was open.
    ///
    /// `goes_on` is whether the user lets approved logins outlast a vault that locks itself.
    pub(crate) fn lock(&self, reason: LockReason, goes_on: bool) -> bool {
        self.lock_at(reason, goes_on, Moment::now())
    }

    fn lock_at(&self, reason: LockReason, goes_on: bool, now: Moment) -> bool {
        let vault = &self.0.vault;
        let mut state = self.state();
        state.approvals.tidy(now);
        let was_open = vault.is_open();
        match reason {
            // It is locked already, and what goes on is known.
            LockReason::Idle if !was_open => return false,
            LockReason::Idle if goes_on => {
                let until = state.opened_at.unwrap_or(now).after(DAY);
                let mut held = HashMap::new();
                for approval in state.approvals.all() {
                    if approval.until.is_some()
                        && let Ok(login) = vault.agent_login(&approval.item_id)
                    {
                        held.insert(approval.item_id.clone(), login);
                    }
                }
                state.approvals.hold(held, until);
                state.approvals.tidy(now);
            }
            LockReason::Idle | LockReason::System => state.approvals.release(),
            // What is approved for always comes back with the vault.
            LockReason::User | LockReason::Browser | LockReason::Quit => state.approvals.clear(),
        }
        let is_holding = state.approvals.is_holding();
        state.record.close(is_holding);
        state.close_prompts(Refused::Locked, |_| true);
        vault.lock();
        drop(state);
        self.changed();
        was_open
    }

    /// Wipes the values that outlast the vault as soon as nobody may use them. Returns whether
    /// there are any left, so whoever has locked the vault calls it again until there are none.
    pub(crate) fn wipe_what_is_over(&self) -> bool {
        self.wipe_at(Moment::now())
    }

    fn wipe_at(&self, now: Moment) -> bool {
        let mut state = self.state();
        state.approvals.tidy(now);
        let is_holding = state.approvals.is_holding();
        if !is_holding && !self.0.vault.is_open() {
            state.record.close(false);
            drop(state);
            self.0.moved.send_replace(());
        }
        is_holding
    }

    /// The vault was opened. `machines` are those that are paired, if anybody knows.
    pub(crate) fn unlocked(&self, machines: Option<&[Machine]>) -> Result<(), ServiceError> {
        self.unlocked_at(machines, Moment::now())
    }

    fn unlocked_at(&self, machines: Option<&[Machine]>, now: Moment) -> Result<(), ServiceError> {
        let vault = &self.0.vault;
        let user_id = vault.user_id()?;
        let mut state = self.state();
        if state.user_id.as_ref().is_some_and(|it| *it != user_id) {
            state.approvals.clear();
        }
        state.user_id = Some(user_id.clone());
        state.opened_at = Some(now);
        state.approvals.tidy(now);
        state.approvals.opened();

        let open = |record: Record<'_>, sealed: &[u8]| vault.open_record(record, sealed).ok();
        let shares = open(Record::agent_logins(&user_id), &state.saved.shares);
        state.shares = shares
            .and_then(|it| serde_json::from_slice(it.expose()).ok())
            .unwrap_or_default();

        let sealed: Option<SealedApprovals> = self.0.files.read(APPROVALS);
        let sealed = sealed.filter(|_| !state.saved.is_stopped);
        let saved = sealed.and_then(|it| open(Record::agent_approvals(&user_id), &it.approvals));
        let saved: Vec<SavedApproval> = saved
            .and_then(|it| serde_json::from_slice(it.expose()).ok())
            .unwrap_or_default();
        state.approvals.end(|it| it.until.is_none());
        let stopped_at = state.saved.stopped_at.unwrap_or(i64::MIN);
        for approval in saved.into_iter().map(Approval::from) {
            let is_paired =
                machines.is_none_or(|it| it.iter().any(|it| it.id == approval.machine.id));
            let is_shared = state.shares.iter().any(|it| it.item_id == approval.item_id);
            if approval.given_at > stopped_at && is_paired && is_shared {
                state.approvals.add(approval);
            }
        }

        let result = self.open_record(&mut state, &user_id);
        drop(state);
        self.changed();
        result
    }

    fn open_record(&self, state: &mut State, user_id: &str) -> Result<(), ServiceError> {
        let vault = &self.0.vault;
        let place = Record::agent_record_key(user_id);
        let known = vault.open_record(place, &state.saved.record_key).ok();
        let key = match known.and_then(|it| WrappingKey::try_from_slice(it.expose()).ok()) {
            Some(key) => key,
            None => {
                let key = WrappingKey::random().map_err(|_| ServiceError::Damaged)?;
                state.saved.record_key = vault.seal(place, key.expose())?;
                self.0.files.write(FILE, &state.saved)?;
                key
            }
        };
        state.record.open(user_id, key)?;
        // The app may have ended before anybody could write it down.
        if let Some(at) = state.saved.stopped_at
            && !state.record.has_stop(at)
        {
            state.write_at(at, None, None, AgentAct::Stopped);
        }
        Ok(())
    }

    /// The user signs out.
    pub(crate) fn forget(&self) -> Result<(), ServiceError> {
        let mut state = self.state();
        state.approvals.clear();
        state.shares.clear();
        state.close_prompts(Refused::Locked, |_| true);
        state.limits.forget();
        state.saved = Saved::default();
        state.user_id = None;
        let results = [
            state.record.forget(),
            self.0.files.remove(APPROVALS),
            self.0.files.remove(FILE),
        ];
        drop(state);
        self.changed();
        results.into_iter().collect()
    }

    fn save_approvals(&self, state: &State) -> Result<(), ServiceError> {
        let user_id = state.user_id.as_deref().ok_or(ServiceError::VaultLocked)?;
        let saved = state.approvals.saved();
        let text = serde_json::to_vec(&saved).map_err(|_| ServiceError::Damaged)?;
        let place = Record::agent_approvals(user_id);
        let approvals = self.0.vault.seal(place, &text)?;
        let sealed = SealedApprovals { v: 1, approvals };
        self.0.files.write(APPROVALS, &sealed)
    }

    /// Without the machines, which the bridge knows.
    pub(crate) fn view(&self) -> AgentsState {
        self.0.is_change_told.store(false, Ordering::SeqCst);
        let mut state = self.state();
        state.approvals.tidy(Moment::now());
        let vault = &self.0.vault;
        let mut approvals: Vec<_> = state
            .approvals
            .all()
            .iter()
            .filter(|it| {
                let login = state.login(vault, &it.item_id);
                login.is_ok_and(|login| state.is_usable(vault, it, &login))
            })
            .map(|it| ActiveApproval {
                id: it.id.clone(),
                machine: Named {
                    id: it.machine.id.clone(),
                    name: it.machine.name.clone(),
                },
                login: Named {
                    id: it.item_id.clone(),
                    name: it.login_name.clone(),
                },
                hosts: it.hosts.clone(),
                access: it.access,
                lasts: it.lasts,
                ends_at: it.until.map(|it| it.unix_ms),
            })
            .collect();
        approvals.sort_by_cached_key(|it| (it.machine.name.clone(), it.login.name.clone()));
        AgentsState {
            is_stopped: state.saved.is_stopped,
            shared: state.shared(vault),
            approvals,
            prompt: state.prompts.first().map(|it| it.prompt.clone()),
            ..AgentsState::default()
        }
    }

    pub(crate) fn entries(&self, filter: &AgentFilter, most: usize) -> Vec<AgentEntry> {
        self.0.is_record_told.store(false, Ordering::SeqCst);
        self.state().record.list(filter, most)
    }
}

enum Begun {
    Granted(Vec<Granted>),
    Asked(u64, oneshot::Receiver<Result<(), Refused>>),
}

/// Takes a prompt away that nobody waits for any more.
struct Withdraw<'a>(&'a AgentService, u64);

impl Drop for Withdraw<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state();
        let before = state.prompts.len();
        state.prompts.retain(|it| it.prompt.id != self.1);
        let is_gone = state.prompts.len() < before;
        drop(state);
        if is_gone {
            self.0.changed();
        }
    }
}

impl State {
    fn is_allowed(&self) -> Result<(), Refused> {
        if self.saved.is_stopped {
            return Err(Refused::Stopped);
        }
        Ok(())
    }

    fn item_of(&self, handle: &str) -> Result<&str, Refused> {
        let share = self.shares.iter().find(|it| it.handle == handle);
        share
            .map(|it| it.item_id.as_str())
            .ok_or(Refused::NotApproved)
    }

    /// From the vault, or from what outlasts it.
    fn login(&self, vault: &Vault, item_id: &str) -> Result<AgentLogin, Refused> {
        match vault.agent_login(item_id) {
            Ok(login) => Ok(login),
            Err(ServiceError::VaultLocked) => {
                let held = self.approvals.held(item_id);
                held.cloned().ok_or(Refused::Locked)
            }
            Err(_) => Err(Refused::NotApproved),
        }
    }

    /// Whether an approval counts at this moment, for the login as it is now.
    fn is_usable(&self, vault: &Vault, approval: &Approval, login: &AgentLogin) -> bool {
        match approval.lasts {
            // The user wants to enter the password now. An older approval does not get around it.
            Lasts::Always => vault.is_open() && !login.facts.needs_password,
            Lasts::Once | Lasts::Today => true,
        }
    }

    fn shared(&self, vault: &Vault) -> Vec<SharedLogin> {
        let all = self.shares.iter().filter_map(|it| {
            Some(SharedLogin {
                handle: it.handle.clone(),
                facts: vault.agent_login(&it.item_id).ok()?.facts,
            })
        });
        let mut all: Vec<_> = all.collect();
        all.sort_by_cached_key(|it| it.facts.name.to_lowercase());
        all
    }

    fn grant(
        &self,
        vault: &Vault,
        machine: &AgentId,
        run: Option<RunId>,
        want: &Want,
    ) -> Result<Granted, Refused> {
        let item_id = self.item_of(&want.handle)?;
        let facts = self.login(vault, item_id)?;
        let mut usable = self
            .approvals
            .of(&machine.id, run, item_id)
            .filter(|it| self.is_usable(vault, it, &facts))
            .peekable();
        usable.peek().ok_or(Refused::NotApproved)?;
        let approval = usable.find(|it| it.access >= want.access);
        let approval = approval.ok_or(Refused::OnlyReading)?;
        let mut hosts = approval.hosts.clone();
        hosts.retain(|it| facts.facts.hosts.contains(it));
        Ok(Granted {
            login: SharedLogin {
                handle: want.handle.clone(),
                facts: facts.facts,
            },
            hosts,
            access: approval.access,
            ends_at: approval.until.map(|it| it.unix_ms),
        })
    }

    fn granted(
        &self,
        vault: &Vault,
        machine: &AgentId,
        run: Option<RunId>,
        wants: &[Want],
    ) -> Result<Vec<Granted>, Refused> {
        let all = wants.iter().map(|it| self.grant(vault, machine, run, it));
        all.collect()
    }

    fn close_prompts(&mut self, why: Refused, is_closed: impl Fn(&OpenPrompt) -> bool) {
        for asked in self.prompts.extract_if(.., |it| is_closed(it)) {
            if let Some(answer) = asked.answer {
                let _ = answer.send(Err(why));
            }
        }
    }

    fn named(&self, vault: &Vault, item_id: String) -> Named {
        let login = self.login(vault, &item_id);
        Named {
            name: login.map(|it| it.facts.name).unwrap_or_default(),
            id: item_id,
        }
    }

    fn write(&mut self, machine: Option<&AgentId>, login: Option<Named>, what: AgentAct) {
        self.write_at(Moment::now().unix_ms, machine, login, what);
    }

    /// A record that cannot be written must not keep anybody from stopping agents.
    fn write_at(
        &mut self,
        at: i64,
        machine: Option<&AgentId>,
        login: Option<Named>,
        what: AgentAct,
    ) {
        let _ = self.record.push(AgentEntry {
            at,
            machine: machine.map(|it| Named {
                id: it.id.clone(),
                name: it.name.clone(),
            }),
            login,
            what,
        });
    }
}

impl From<&AskedLogin> for Named {
    fn from(login: &AskedLogin) -> Self {
        Self {
            id: login.item_id.clone(),
            name: login.name.clone(),
        }
    }
}

/// A website the way that logins name it. The port is left out where it is the usual one.
pub fn site(host: &str, port: u16) -> String {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if port == 443 {
        host
    } else {
        format!("{host}:{port}")
    }
}
