//! What the interface can ask for, and what it is told without asking.

mod agents;
mod passkeys;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use oriel_bridge::{AgentDesk, Bridge, Show};
use oriel_client::{ApiRequest, Sync};
use oriel_platform::{Availability, BiometricVault, PasskeyProvider};
use tokio::sync::Mutex;

use crate::account::{Account, Accounts};
use crate::agents::AgentService;
use crate::agents::relay::Relay;
use crate::biometrics::Shortcut;
use crate::bridge::Events;
use crate::browsers;
use crate::files::Files;
use crate::net::Net;
use crate::passkeys::PasskeyService;
use crate::preferences::{self, Preferences};
use crate::proof::Prover;
use crate::tokens::TokenStore;
use crate::vault::Vault;
use crate::{ServiceError, now_ms};

/// How often to look whether an approval that outlasts the vault is over.
const WIPE_EVERY: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockReason {
    User,
    Idle,
    /// The computer slept, the screen was locked or another user took over.
    System,
    /// A paired browser was locked.
    Browser,
    /// The app ends.
    Quit,
}

impl LockReason {
    const fn name(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Idle => "idle",
            Self::System => "system",
            Self::Browser => "browser",
            Self::Quit => "quit",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Unlocked,
    /// Drop everything that came from the vault.
    Locked(LockReason),
    /// This device was signed out on another one. The vault is locked already.
    SignedOut,
    /// The vault has something new.
    VaultChanged,
    /// The server became reachable, or stopped being so.
    Online(bool),
    /// A browser came, went or was paired, or the pairing went on.
    BrowsersChanged,
    /// A browser wants to be unlocked, and only the user can say whether it may.
    BrowserAsks,
    /// The user has started the app again, or pressed the hotkey.
    Show(Show),
    /// Another state of the hotkey, or other preferences.
    PreferencesChanged,
    /// A machine with agents came or went, or what it may do is another now.
    AgentsChanged,
    /// An agent wants to use a login, and only the user can say whether it may.
    AgentAsks,
    /// Something new is in the record of what agents did.
    AgentsRecorded,
    /// The system wants a passkey, and the user has to open the vault or to choose.
    PasskeyAsks,
    /// A passkey was made. The server does not have it yet.
    PasskeyStored,
    /// The request is over, or the system knows Oriel now, or no longer.
    PasskeysChanged,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountState {
    /// Nobody is signed in. Knows the last account, if there was one.
    SignedOut(Option<(String, String)>),
    /// `retry_at` is when the next password is accepted, if that is not now.
    Locked {
        server: String,
        email: String,
        retry_at: Option<i64>,
        shortcut: Shortcut,
    },
    /// With `needs_sign_in`, the server no longer accepts this device until the user signs in.
    Unlocked {
        server: String,
        email: String,
        needs_sign_in: bool,
    },
}

/// What the user can decide about the fingerprint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BiometricSetup {
    pub availability: Availability,
    pub shortcut: Shortcut,
    /// The user has not said yet whether they want it, and could turn it on right now.
    pub is_offered: bool,
    /// Turning it on needs the master password.
    pub needs_password: bool,
    /// Other programs of the user could get at the key, too. The user has to know that before.
    pub is_weak: bool,
}

pub struct Service {
    files: Files,
    vault: Arc<Vault>,
    tokens: Arc<TokenStore>,
    accounts: Arc<Mutex<Accounts>>,
    biometrics: Arc<dyn BiometricVault>,
    /// The system shows one question at a time.
    asking: Mutex<()>,
    /// One at a time, so that two cannot pull the same pages.
    syncing: Mutex<()>,
    is_online: AtomicBool,
    events: Events<Event>,
    /// `None` where no browser should connect, as in most tests.
    browsers: Option<Bridge>,
    agents: AgentService,
    /// Makes the requests of the agents. `None` if this app does nothing for them.
    desk: Option<Arc<dyn AgentDesk>>,
    /// Brings them here from elsewhere. `None` if none could come.
    relay: Option<Arc<Relay>>,
    /// `None` where the system wants none, as in most tests.
    passkeys: Option<PasskeyService>,
}

impl Service {
    /// `folder` is created if needed. Nothing else may use it.
    pub fn new(
        folder: &Path,
        biometrics: Arc<dyn BiometricVault>,
        events: Events<Event>,
    ) -> Result<Self, ServiceError> {
        let files = Files::open(folder)?;
        let vault = Arc::new(Vault::default());
        let tokens = Arc::new(TokenStore::new(files.clone(), vault.clone()));
        let agents = AgentService::new(files.clone(), vault.clone(), events.clone());
        Ok(Self {
            agents,
            desk: None,
            relay: None,
            passkeys: None,
            accounts: Arc::new(Mutex::new(Accounts::new(
                files.clone(),
                vault.clone(),
                tokens.clone(),
                biometrics.clone(),
            ))),
            biometrics,
            asking: Mutex::new(()),
            files,
            vault,
            tokens,
            syncing: Mutex::new(()),
            is_online: AtomicBool::new(true),
            events,
            browsers: None,
        })
    }

    /// Lets machines with agents be paired. `desk` gets every connection, and decides nothing
    /// without the [`AgentService`]. Comes before [`with_browsers`](Self::with_browsers).
    #[must_use]
    pub fn with_agents(mut self, desk: impl FnOnce(AgentService) -> Arc<dyn AgentDesk>) -> Self {
        self.desk = Some(desk(self.agents.clone()));
        self
    }

    /// Lets paired browsers connect. `folder` is that of the app, and `endpoint` where they do.
    #[must_use]
    pub fn with_browsers(mut self, folder: &Path, endpoint: &Path) -> Self {
        let (vault, events) = (self.vault.clone(), self.events.clone());
        let (agents, desk) = (self.agents.clone(), self.desk.clone());
        let bridge = browsers::start(
            folder,
            endpoint,
            vault,
            agents.clone(),
            desk.clone(),
            events.clone(),
        );
        if let Some(desk) = &desk {
            desk.attach_bridge(bridge.clone());
            let relay = Arc::new(Relay::new(
                self.files.clone(),
                self.tokens.clone(),
                self.accounts.clone(),
                self.agents.clone(),
                self.events.clone(),
                bridge.clone(),
            ));
            tokio::spawn(relay.clone().hold());
            self.relay = Some(relay);
        }
        // Whatever has locked the vault, the browsers hear of it.
        let (theirs, mut heard) = (bridge.clone(), events.stream());
        tokio::spawn(async move {
            while let Some(event) = heard.next().await {
                match event {
                    Event::Locked(reason) => theirs.locked(reason.name()),
                    Event::SignedOut => theirs.locked("signed-out"),
                    _ => {}
                }
            }
        });
        #[cfg(unix)]
        tokio::spawn(end_with_the_session(agents, bridge.clone()));
        self.browsers = Some(bridge);
        self
    }

    /// Gives the system passkeys, if it wants some.
    #[must_use]
    pub fn with_passkeys(mut self, provider: Arc<dyn PasskeyProvider>) -> Self {
        self.passkeys = Some(PasskeyService::start(
            provider,
            self.vault.clone(),
            self.accounts.clone(),
            self.files.clone(),
            self.events.clone(),
        ));
        self
    }

    fn browsers(&self) -> Result<&Bridge, ServiceError> {
        self.browsers.as_ref().ok_or(ServiceError::NotFound)
    }

    fn account(&self) -> Result<Account, ServiceError> {
        Accounts::read(&self.files)
            .filter(|it| !it.is_signed_out())
            .ok_or(ServiceError::SignInNeeded)
    }

    fn set_online(&self, is_online: bool) {
        if self.is_online.swap(is_online, Ordering::SeqCst) != is_online {
            self.events.emit(Event::Online(is_online));
        }
    }

    fn lock(&self, reason: LockReason) {
        let preferences: Preferences = self.files.read(preferences::FILE).unwrap_or_default();
        if self.agents.lock(reason, preferences.agents_outlast_lock) {
            self.events.emit(Event::Locked(reason));
            let agents = self.agents.clone();
            tokio::spawn(async move {
                while agents.wipe_what_is_over() {
                    tokio::time::sleep(WIPE_EVERY).await;
                }
            });
        }
    }

    /// The vault was opened just now.
    fn unlocked(&self) {
        let machines = self.browsers.as_ref().map(|it| it.state().machines);
        // The vault is open, whatever is wrong with the files of the agents.
        let _ = self.agents.unlocked(machines.as_deref());
        self.events.emit(Event::Unlocked);
    }

    fn prover(&self) -> Prover<'_> {
        Prover {
            accounts: &self.accounts,
            asking: &self.asking,
            biometrics: &*self.biometrics,
            files: &self.files,
            vault: &self.vault,
        }
    }

    /// Asks the server in the name of the user. Needs the open vault.
    async fn ask(
        &self,
        user_id: &str,
        net: &Net,
        request: &ApiRequest,
    ) -> Result<(u16, String), ServiceError> {
        let key = self.tokens.key(user_id).await?;
        let answer = self.tokens.carry(user_id, &key, net, request).await;
        match answer {
            Ok(_) | Err(ServiceError::Server) => self.set_online(true),
            Err(ServiceError::Offline) => self.set_online(false),
            Err(_) => {}
        }
        answer
    }

    /// Sends what was changed here, then brings what was changed elsewhere.
    async fn sync(&self) -> Result<(), ServiceError> {
        let _turn = self.syncing.lock().await;
        let account = self.account()?;
        let user_id = account.user_id.to_string();
        let net = Net::new(&account.server)?;
        let epoch = self.vault.epoch();
        let mut sync = Sync::new();
        let result = loop {
            let request = match self.vault.next_request(epoch, &mut sync) {
                Ok(Some(request)) => request,
                Ok(None) => break Ok(()),
                Err(error) => break Err(error),
            };
            let answer = match self.ask(&user_id, &net, &request).await {
                Ok((status, body)) => self.vault.take_answer(epoch, &mut sync, status, &body),
                Err(error) => Err(error),
            };
            if let Err(error) = answer {
                break Err(error);
            }
        };
        if sync.has_news() {
            self.events.emit(Event::VaultChanged);
        }
        match result {
            Err(ServiceError::Offline) => self.set_online(false),
            Err(ServiceError::SignedOut) => {
                signed_out(&self.agents, &self.accounts, &self.events).await?;
            }
            _ => {}
        }
        result
    }

    /// After a change on this device. It is stored already, so nobody waits for the server.
    fn changed(self: Arc<Self>) {
        self.events.emit(Event::VaultChanged);
        tokio::spawn(async move { self.sync().await });
    }
}

/// The server says that the user has signed this device out. Nothing of the account stays open.
pub(crate) async fn signed_out(
    agents: &AgentService,
    accounts: &Mutex<Accounts>,
    events: &Events<Event>,
) -> Result<(), ServiceError> {
    let forgotten = agents.forget();
    accounts.lock().await.forget().await?;
    forgotten?;
    events.emit(Event::SignedOut);
    Ok(())
}

/// The computer is about to shut down, or the user signs out of it.
#[cfg(unix)]
async fn end_with_the_session(agents: AgentService, browsers: Bridge) {
    use tokio::signal::unix::{SignalKind, signal};
    let Ok(mut end) = signal(SignalKind::terminate()) else {
        return;
    };
    end.recv().await;
    agents.lock(LockReason::Quit, false);
    browsers.locked(LockReason::Quit.name());
    browsers.stop().await;
    std::process::exit(0);
}

/// What the interface can ask for. The answers hold no secrets, except for those of
/// [`Reveal`](requests::Reveal), [`GetCode`](requests::GetCode) and
/// [`GetDraft`](requests::GetDraft).
pub mod requests {
    pub use super::agents::*;
    pub use super::passkeys::*;
    use std::path::PathBuf;

    use oriel_bridge::manifests::{self, Installed};
    use oriel_bridge::{BridgeState, PeerRole};
    use oriel_client::Arrange;
    use oriel_crypto::WrappingKey;
    use uuid::Uuid;

    use super::{
        AccountState, Accounts, Arc, Availability, BiometricSetup, LockReason, Service,
        ServiceError, Shortcut, now_ms,
    };
    use crate::Secret;
    use crate::account::{Method, SignInStep, is_pin_too_short};
    use crate::biometrics::Saved;
    use crate::bridge::Request;
    use crate::detail::ItemDetail;
    use crate::draft::Draft;
    use crate::preferences::{self, Preferences};
    use crate::proof::Proof;
    use crate::vault::{Code, Found, Index, Organize};

    /// Bytes. The export of a very large vault has a few million.
    const MAX_IMPORT: u64 = 64 << 20;

    pub struct GetState;
    impl Request<Service> for GetState {
        type Reply = AccountState;
        async fn run(self, it: Arc<Service>) -> Result<AccountState, ServiceError> {
            let Some(account) = Accounts::read(&it.files) else {
                return Ok(AccountState::SignedOut(None));
            };
            let is_signed_out = account.is_signed_out();
            let (server, email) = (account.server, account.email);
            Ok(if is_signed_out {
                AccountState::SignedOut(Some((server, email)))
            } else if it.vault.is_open() {
                AccountState::Unlocked {
                    server,
                    email,
                    needs_sign_in: !it.tokens.exist(),
                }
            } else {
                AccountState::Locked {
                    server,
                    email,
                    retry_at: Accounts::retry_at(&it.files),
                    shortcut: Saved::read(&it.files).shortcut(account.user_id),
                }
            })
        }
    }

    /// Creates an account and signs in.
    pub struct Register {
        pub server: String,
        pub email: String,
        pub password: Secret,
    }
    impl Request<Service> for Register {
        type Reply = SignInStep;
        async fn run(self, it: Arc<Service>) -> Result<SignInStep, ServiceError> {
            let mut accounts = it.accounts.lock().await;
            let step = accounts
                .register(&self.server, &self.email, &self.password)
                .await?;
            if step == SignInStep::Done {
                it.unlocked();
            }
            Ok(step)
        }
    }

    pub struct SignIn {
        pub server: String,
        pub email: String,
        pub password: Secret,
    }
    impl Request<Service> for SignIn {
        type Reply = SignInStep;
        async fn run(self, it: Arc<Service>) -> Result<SignInStep, ServiceError> {
            let mut accounts = it.accounts.lock().await;
            let step = accounts
                .sign_in(&self.server, &self.email, &self.password)
                .await?;
            if step == SignInStep::Done {
                it.unlocked();
            }
            Ok(step)
        }
    }

    pub struct SecondFactor {
        pub method: Method,
        pub code: Secret,
    }
    impl Request<Service> for SecondFactor {
        type Reply = ();
        async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
            it.accounts
                .lock()
                .await
                .second_factor(self.method, &self.code)
                .await?;
            it.unlocked();
            Ok(())
        }
    }

    /// Forgets a sign-in that still needs its second factor.
    pub struct CancelSignIn;
    impl Request<Service> for CancelSignIn {
        type Reply = ();
        async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
            it.accounts.lock().await.cancel();
            Ok(())
        }
    }

    pub struct Unlock {
        pub password: Secret,
    }
    impl Request<Service> for Unlock {
        type Reply = ();
        async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
            it.accounts.lock().await.unlock(&self.password).await?;
            it.biometrics.cancel().await;
            it.unlocked();
            Ok(())
        }
    }

    /// Opens the vault after the system has recognized the user. It shows its own window
    /// meanwhile. The master password works at the same time.
    pub struct UnlockWithBiometrics {
        pub pin: Option<Secret>,
    }
    impl Request<Service> for UnlockWithBiometrics {
        type Reply = ();
        async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
            let _turn = it.asking.try_lock().map_err(|_| ServiceError::Cancelled)?;
            let epoch = it.vault.epoch();
            let id = Accounts::biometric_key(&it.files)?;
            let answer = it.biometrics.release(&id.to_string()).await;
            let accounts = it.accounts.lock().await;
            let was_open = it.vault.is_open();
            let result = accounts
                .unlock_with_biometrics(epoch, id, answer, self.pin)
                .await;
            if result.is_err() {
                // That may have been the last attempt.
                Accounts::biometric_key(&it.files)?;
            }
            result?;
            if !was_open {
                it.unlocked();
            }
            Ok(())
        }
    }

    /// Closes the window of the system.
    pub struct CancelBiometrics;
    impl Request<Service> for CancelBiometrics {
        type Reply = ();
        async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
            it.biometrics.cancel().await;
            Ok(())
        }
    }

    pub struct GetBiometrics;
    impl Request<Service> for GetBiometrics {
        type Reply = BiometricSetup;
        async fn run(self, it: Arc<Service>) -> Result<BiometricSetup, ServiceError> {
            let account = it.account()?;
            let availability = it.biometrics.availability().await;
            let saved = Saved::read(&it.files);
            let shortcut = saved.shortcut(account.user_id);
            let needs_password = it.vault.fresh_key()?.is_none();
            Ok(BiometricSetup {
                availability,
                shortcut,
                is_offered: availability == Availability::Ready
                    && shortcut == Shortcut::Off
                    && !saved.was_offered
                    && !needs_password,
                needs_password,
                is_weak: it.biometrics.is_weak(),
            })
        }
    }

    /// Lets the system ask for the user once, and from then on opens the vault that way too.
    /// Fails with [`ServiceError::ConfirmationNeeded`] if it needs the master password.
    pub struct TurnOnBiometrics {
        pub password: Option<Secret>,
        pub pin: Option<Secret>,
    }
    impl Request<Service> for TurnOnBiometrics {
        type Reply = ();
        async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
            if self.pin.as_ref().is_some_and(|it| is_pin_too_short(it)) {
                return Err(ServiceError::WeakPassword);
            }
            let _turn = it.asking.try_lock().map_err(|_| ServiceError::Cancelled)?;
            let epoch = it.vault.epoch();
            let password = self.password.as_ref().map(|it| it.as_str());
            let key = it
                .accounts
                .lock()
                .await
                .key_for_biometrics(password)
                .await?;
            let with = WrappingKey::random().map_err(|_| ServiceError::Damaged)?;
            let id = Uuid::new_v4();
            it.biometrics.store(&id.to_string(), with.expose()).await?;
            let accounts = it.accounts.lock().await;
            let result = accounts
                .turn_on_biometrics(epoch, key, with, id, self.pin)
                .await;
            if result.is_err() {
                let _ = it.biometrics.remove(&id.to_string()).await;
            }
            result
        }
    }

    pub struct TurnOffBiometrics;
    impl Request<Service> for TurnOffBiometrics {
        type Reply = ();
        async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
            it.accounts.lock().await.turn_off_biometrics()
        }
    }

    /// Never offers it again.
    pub struct DeclineBiometrics;
    impl Request<Service> for DeclineBiometrics {
        type Reply = ();
        async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
            it.accounts.lock().await.decline_biometrics()
        }
    }

    pub struct Lock(pub LockReason);
    impl Request<Service> for Lock {
        type Reply = ();
        async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
            it.lock(self.0);
            Ok(())
        }
    }

    /// The names of everything in the vault.
    pub struct GetIndex;
    impl Request<Service> for GetIndex {
        type Reply = Arc<Index>;
        async fn run(self, it: Arc<Service>) -> Result<Arc<Index>, ServiceError> {
            tokio::task::spawn_blocking(move || it.vault.index().map(Arc::new))
                .await
                .map_err(|_| ServiceError::Stopped)?
        }
    }

    /// One item without its secrets.
    pub struct GetDetail(pub String);
    impl Request<Service> for GetDetail {
        type Reply = ItemDetail;
        async fn run(self, it: Arc<Service>) -> Result<ItemDetail, ServiceError> {
            it.vault.detail(&self.0)
        }
    }

    /// One value of an item, secret or not. For a one-time code, the code of this moment.
    pub struct Reveal {
        pub item_id: String,
        pub field: String,
    }
    impl Request<Service> for Reveal {
        type Reply = Secret;
        async fn run(self, it: Arc<Service>) -> Result<Secret, ServiceError> {
            it.vault.reveal(&self.item_id, &self.field)
        }
    }

    /// One item with its secrets, for editing.
    pub struct GetDraft(pub String);
    impl Request<Service> for GetDraft {
        type Reply = Draft;
        async fn run(self, it: Arc<Service>) -> Result<Draft, ServiceError> {
            it.vault.draft(&self.0)
        }
    }

    /// Stores a new or an edited item and returns its ID. The server gets it as soon as it can be
    /// reached.
    pub struct Save(pub Draft);
    impl Request<Service> for Save {
        type Reply = String;
        async fn run(self, it: Arc<Service>) -> Result<String, ServiceError> {
            let id = it.vault.save(&self.0)?;
            it.changed();
            Ok(id)
        }
    }

    /// Moves an item to the trash.
    pub struct Trash(pub String);
    impl Request<Service> for Trash {
        type Reply = ();
        async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
            it.vault.trash(&self.0)?;
            it.changed();
            Ok(())
        }
    }

    /// Takes an item out of the trash.
    pub struct Restore(pub String);
    impl Request<Service> for Restore {
        type Reply = ();
        async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
            it.vault.restore(&self.0)?;
            it.changed();
            Ok(())
        }
    }

    /// The same for many items at once. The answer is how many have changed.
    pub enum ChangeItems {
        /// See [`Vault::arrange`](crate::vault::Vault::arrange).
        Arrange {
            ids: Vec<String>,
            change: Arrange,
            new_folder: Option<String>,
        },
        Trash(Vec<String>),
        Restore(Vec<String>),
    }
    impl Request<Service> for ChangeItems {
        type Reply = usize;
        async fn run(self, it: Arc<Service>) -> Result<usize, ServiceError> {
            let service = it.clone();
            let change = tokio::task::spawn_blocking(move || match self {
                Self::Arrange {
                    ids,
                    change,
                    new_folder,
                } => service.vault.arrange(&ids, change, new_folder.as_deref()),
                Self::Trash(ids) => service.vault.trash_all(&ids),
                Self::Restore(ids) => service.vault.restore_all(&ids),
            });
            let count = change.await.map_err(|_| ServiceError::Stopped)?;
            // Some of them may have changed before it failed.
            it.changed();
            count
        }
    }

    impl Request<Service> for Organize {
        type Reply = ();
        async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
            let service = it.clone();
            let change = tokio::task::spawn_blocking(move || service.vault.organize(&self));
            change.await.map_err(|_| ServiceError::Stopped)??;
            it.changed();
            Ok(())
        }
    }

    /// Reads the export of another password manager, and stores nothing yet. `password` is the
    /// one that the file was exported with.
    pub struct ReadImport {
        pub path: PathBuf,
        pub password: Option<Secret>,
    }
    impl Request<Service> for ReadImport {
        type Reply = Found;
        async fn run(self, it: Arc<Service>) -> Result<Found, ServiceError> {
            // Reading and the key of the file both take a while.
            let read = tokio::task::spawn_blocking(move || {
                let size = std::fs::metadata(&self.path).map_err(|_| ServiceError::Storage)?;
                if size.len() > MAX_IMPORT {
                    return Err(ServiceError::UnknownFile);
                }
                let file = std::fs::read(&self.path).map_err(|_| ServiceError::Storage)?;
                let file = zeroize::Zeroizing::new(file);
                let text = std::str::from_utf8(&file).map_err(|_| ServiceError::UnknownFile)?;
                it.vault
                    .read_import(text, self.password.as_ref().map(|it| it.as_str()))
            });
            read.await.map_err(|_| ServiceError::Stopped)?
        }
    }

    /// Stores what [`ReadImport`] has found, all of it or nothing. Returns the number of new items.
    pub struct Import;
    impl Request<Service> for Import {
        type Reply = usize;
        async fn run(self, it: Arc<Service>) -> Result<usize, ServiceError> {
            let service = it.clone();
            let import = tokio::task::spawn_blocking(move || service.vault.import());
            let count = import.await.map_err(|_| ServiceError::Stopped)??;
            it.changed();
            Ok(count)
        }
    }

    pub struct CancelImport;
    impl Request<Service> for CancelImport {
        type Reply = ();
        async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
            it.vault.cancel_import()
        }
    }

    /// Deletes a file that was imported.
    pub struct DeleteFile(pub PathBuf);
    impl Request<Service> for DeleteFile {
        type Reply = ();
        async fn run(self, _: Arc<Service>) -> Result<(), ServiceError> {
            std::fs::remove_file(&self.0).map_err(|_| ServiceError::Storage)
        }
    }

    pub struct GetCode(pub String);
    impl Request<Service> for GetCode {
        type Reply = Code;
        async fn run(self, it: Arc<Service>) -> Result<Code, ServiceError> {
            it.vault.code(&self.0)
        }
    }

    /// Proves the master password for an item that asks for it. Counts for a few minutes.
    pub struct Confirm {
        pub item_id: String,
        pub password: Secret,
    }
    impl Request<Service> for Confirm {
        type Reply = ();
        async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
            it.accounts
                .lock()
                .await
                .confirm(&self.password, &self.item_id)
                .await
        }
    }

    /// Sends our changes and brings those of the server. Emits [`Event::VaultChanged`] if there were any.
    pub struct Sync;
    impl Request<Service> for Sync {
        type Reply = ();
        async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
            it.sync().await
        }
    }

    /// The paired browsers, and what goes on with them.
    pub struct GetBrowsers;
    impl Request<Service> for GetBrowsers {
        type Reply = BridgeState;
        async fn run(self, it: Arc<Service>) -> Result<BridgeState, ServiceError> {
            Ok(it.browsers()?.state())
        }
    }

    /// The browsers on this computer.
    pub struct GetInstalled;
    impl Request<Service> for GetInstalled {
        type Reply = Vec<Installed>;
        async fn run(self, _: Arc<Service>) -> Result<Vec<Installed>, ServiceError> {
            tokio::task::spawn_blocking(manifests::installed)
                .await
                .map_err(|_| ServiceError::Stopped)
        }
    }

    /// Lets the browsers find this app, and accepts one new one. The rest comes with
    /// [`Event::BrowsersChanged`].
    pub struct StartPairing;
    impl Request<Service> for StartPairing {
        type Reply = ();
        async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
            tokio::task::spawn_blocking(manifests::register)
                .await
                .map_err(|_| ServiceError::Stopped)??;
            it.browsers()?.start_pairing(PeerRole::Browser);
            Ok(())
        }
    }

    /// The user sees the same words in the browser.
    pub struct ConfirmPairing;
    impl Request<Service> for ConfirmPairing {
        type Reply = ();
        async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
            it.browsers()?.confirm_pairing(PeerRole::Browser);
            Ok(())
        }
    }

    pub struct CancelPairing;
    impl Request<Service> for CancelPairing {
        type Reply = ();
        async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
            it.browsers()?.cancel_pairing(PeerRole::Browser);
            Ok(())
        }
    }

    pub struct RemoveBrowser(pub String);
    impl Request<Service> for RemoveBrowser {
        type Reply = ();
        async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
            Ok(it.browsers()?.remove(PeerRole::Browser, &self.0)?)
        }
    }

    /// Whether a browser opens without a question while the vault is open here.
    pub struct TrustBrowser {
        pub id: String,
        pub is_trusted: bool,
    }
    impl Request<Service> for TrustBrowser {
        type Reply = ();
        async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
            Ok(it.browsers()?.trust(&self.id, self.is_trusted)?)
        }
    }

    /// Unlocks the browser that asks. `trusts` is for the next times.
    pub struct AllowBrowser {
        /// Of the question, not of the browser.
        pub asking: String,
        pub proof: Proof,
        pub trusts: bool,
    }
    impl Request<Service> for AllowBrowser {
        type Reply = ();
        async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
            match self.proof {
                Proof::Unlocked => {}
                proof => drop(it.prover().prove(proof).await?),
            }
            let browsers = it.browsers()?;
            let browser = browsers.answer(&self.asking, true)?;
            if self.trusts {
                browsers.trust(&browser, true)?;
            }
            Ok(())
        }
    }

    pub struct RefuseBrowser(pub String);
    impl Request<Service> for RefuseBrowser {
        type Reply = ();
        async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
            it.biometrics.cancel().await;
            it.browsers()?.answer(&self.0, false)?;
            Ok(())
        }
    }

    /// Opens the website of a login in the browser used last, which fills it in. Returns the name
    /// of the browser, or `None` if none is connected.
    pub struct OpenAndFill {
        pub item_id: String,
        pub uri: String,
    }
    impl Request<Service> for OpenAndFill {
        type Reply = Option<String>;
        async fn run(self, it: Arc<Service>) -> Result<Option<String>, ServiceError> {
            Ok(it.browsers()?.open_and_fill(&self.item_id, &self.uri))
        }
    }

    pub struct GetPreferences;
    impl Request<Service> for GetPreferences {
        type Reply = Preferences;
        async fn run(self, it: Arc<Service>) -> Result<Preferences, ServiceError> {
            Ok(it.files.read(preferences::FILE).unwrap_or_default())
        }
    }

    pub struct SetPreferences(pub Preferences);
    impl Request<Service> for SetPreferences {
        type Reply = ();
        async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
            it.files.write(preferences::FILE, &self.0)
        }
    }

    /// Before the app ends. Takes at most half a second.
    pub struct Quit;
    impl Request<Service> for Quit {
        type Reply = ();
        async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
            it.agents.lock(LockReason::Quit, false);
            if let Some(browsers) = &it.browsers {
                browsers.locked(LockReason::Quit.name());
                browsers.stop().await;
            }
            Ok(())
        }
    }

    /// Seconds until the next password is accepted.
    #[must_use]
    pub fn seconds_until(retry_at: i64) -> u64 {
        u64::try_from((retry_at - now_ms() + 999) / 1000).unwrap_or_default()
    }
}
