//! Passkeys that the system wants from Oriel, one request at a time. The thread of the system waits
//! here while the user opens the vault, chooses, and proves who they are.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use oriel_domain::webauthn::ORIEL_AAGUID;
use oriel_platform::{
    NewPasskey, PasskeyDesk, PasskeyProvider, PasskeySignIn, ProviderState, Refusal, RequestId,
    ShownPasskey, Signed, UserCheck,
};
use tokio::sync::Mutex as AsyncMutex;

use crate::account::Accounts;
use crate::bridge::Events;
use crate::files::Files;
use crate::service::Event;
use crate::vault::{PasskeyChoice, Vault};
use crate::{Secret, ServiceError, Show};

/// No site waits longer.
const PATIENCE: Duration = Duration::from_secs(5 * 60);
/// COSE numbers of what Oriel can sign with: ES256 and `EdDSA`.
const ALGORITHMS: [i64; 2] = [-7, -8];

/// What the user is asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasskeyAsk {
    pub id: RequestId,
    pub site: String,
    /// The site wants to save a passkey, not to use one.
    pub is_new: bool,
    /// The likeliest first. Empty while the vault is locked.
    pub choices: Vec<PasskeyChoice>,
    /// The system could not verify the user, so that only the master password can.
    pub needs_password: bool,
}

#[derive(Clone)]
enum Wanted {
    New(NewPasskey),
    SignIn(PasskeySignIn),
}

impl Wanted {
    fn site(&self) -> &str {
        match self {
            Self::New(it) => &it.site,
            Self::SignIn(it) => &it.site,
        }
    }
    const fn needs_verification(&self) -> bool {
        match self {
            Self::New(it) => it.needs_verification,
            Self::SignIn(it) => it.needs_verification,
        }
    }
}

enum Done {
    Created(Vec<u8>),
    Signed(Signed),
}

enum News {
    Unlocked,
    Over(Result<Done, Refusal>),
}

#[derive(Clone)]
struct Pending {
    ask: PasskeyAsk,
    wanted: Wanted,
    check: Arc<dyn UserCheck>,
    /// The user has opened the vault for this, or will. That proves who they are.
    was_locked: bool,
    /// Of the vault. Another one means that it was locked since.
    epoch: u64,
    tell: Sender<News>,
}

struct Inner {
    vault: Arc<Vault>,
    accounts: Arc<AsyncMutex<Accounts>>,
    files: Files,
    events: Events<Event>,
    provider: Arc<dyn PasskeyProvider>,
    pending: Mutex<Option<Pending>>,
    /// What the system knows. `None` if that is unknown.
    shown: Mutex<Option<Vec<ShownPasskey>>>,
}

#[derive(Clone)]
pub struct PasskeyService(Arc<Inner>);

const fn refusal(error: ServiceError) -> Refusal {
    match error {
        ServiceError::NotFound => Refusal::NotFound,
        ServiceError::Cancelled | ServiceError::VaultLocked => Refusal::Cancelled,
        _ => Refusal::Failed,
    }
}

fn guard<T>(it: &Mutex<T>) -> MutexGuard<'_, T> {
    it.lock().unwrap_or_else(PoisonError::into_inner)
}

impl PasskeyService {
    /// Takes the requests of the system from now on.
    pub fn start(
        provider: Arc<dyn PasskeyProvider>,
        vault: Arc<Vault>,
        accounts: Arc<AsyncMutex<Accounts>>,
        files: Files,
        events: Events<Event>,
    ) -> Self {
        let it = Self(Arc::new(Inner {
            vault,
            accounts,
            files,
            provider,
            pending: Mutex::default(),
            shown: Mutex::default(),
            events,
        }));
        if it.state() != ProviderState::Unsupported {
            // Without it, the system says that Oriel does not answer.
            let _ = it.0.provider.serve(Arc::new(it.clone()));
            let mut heard = it.0.events.stream();
            let service = it.clone();
            tokio::spawn(async move {
                while let Some(event) = heard.next().await {
                    let service = service.clone();
                    // The system may take its time.
                    let _ = tokio::task::spawn_blocking(move || service.hear(event)).await;
                }
            });
        }
        it
    }

    fn hear(&self, event: Event) {
        match event {
            Event::Unlocked => {
                self.tell(News::Unlocked);
                self.show(&mut guard(&self.0.shown));
            }
            Event::VaultChanged => self.show(&mut guard(&self.0.shown)),
            Event::Locked(_) => self.end_older(),
            Event::SignedOut => {
                self.tell(News::Over(Err(Refusal::Cancelled)));
                self.hide();
            }
            _ => {}
        }
    }

    fn tell(&self, news: News) {
        if let Some(pending) = &*guard(&self.0.pending) {
            let _ = pending.tell.send(news);
        }
    }

    /// The vault was locked. The news of it may come after a request that found it locked already.
    fn end_older(&self) {
        let epoch = self.0.vault.epoch();
        if let Some(pending) = guard(&self.0.pending)
            .as_ref()
            .filter(|it| it.epoch != epoch)
        {
            let _ = pending.tell.send(News::Over(Err(Refusal::Cancelled)));
        }
    }

    pub fn state(&self) -> ProviderState {
        self.0.provider.state()
    }

    /// Tells the system which passkeys there are, so that it offers Oriel only where it has one.
    /// Whoever has `shown` is the only one who talks to the system.
    fn show(&self, shown: &mut Option<Vec<ShownPasskey>>) {
        if !matches!(self.state(), ProviderState::Off | ProviderState::On) {
            return;
        }
        let Ok(now) = self.0.vault.shown_passkeys() else {
            return;
        };
        if shown.as_ref() != Some(&now) {
            *shown = self.0.provider.show(&now).is_ok().then_some(now);
        }
    }

    fn hide(&self) {
        let mut shown = guard(&self.0.shown);
        if matches!(self.state(), ProviderState::Off | ProviderState::On) {
            *shown = self.0.provider.show(&[]).is_ok().then(Vec::new);
        }
    }

    /// The user still has to allow it in the settings of the system, which open.
    pub fn turn_on(&self) -> Result<(), ServiceError> {
        if self.state() == ProviderState::Unknown {
            let mut shown = guard(&self.0.shown);
            let added = self.0.provider.add(&ORIEL_AAGUID);
            added.map_err(|_| ServiceError::Storage)?;
            *shown = None;
            self.show(&mut shown);
        }
        self.0.provider.open_settings();
        self.0.events.emit(Event::PasskeysChanged);
        Ok(())
    }

    pub fn turn_off(&self) -> Result<(), ServiceError> {
        let removed = {
            let mut shown = guard(&self.0.shown);
            *shown = None;
            self.0.provider.remove()
        };
        self.0.events.emit(Event::PasskeysChanged);
        removed.map_err(|_| ServiceError::Storage)
    }

    pub fn ask(&self) -> Option<PasskeyAsk> {
        guard(&self.0.pending).as_ref().map(|it| it.ask.clone())
    }

    fn pending(&self, id: RequestId) -> Option<Pending> {
        let pending = guard(&self.0.pending);
        pending.as_ref().filter(|it| it.ask.id == id).cloned()
    }

    /// Ends the request, unless it is over already.
    pub fn refuse(&self, id: RequestId) {
        if let Some(pending) = self.pending(id) {
            let _ = pending.tell.send(News::Over(Err(Refusal::Cancelled)));
        }
    }

    /// The user has chosen. Fails with [`ServiceError::ConfirmationNeeded`] if that takes the
    /// master password.
    pub async fn answer(
        &self,
        id: RequestId,
        choice: usize,
        password: Option<Secret>,
    ) -> Result<(), ServiceError> {
        let pending = self.pending(id).ok_or(ServiceError::NotFound)?;
        let choice = pending.ask.choices.get(choice).cloned();
        let choice = choice.ok_or(ServiceError::NotFound)?;
        let mut is_verified = pending.was_locked;
        if let Some(password) = password {
            self.0.accounts.lock().await.check(&password).await?;
            is_verified = true;
        } else if choice.needs_password || (pending.ask.needs_password && !is_verified) {
            return Err(ServiceError::ConfirmationNeeded);
        }
        let service = self.clone();
        let answer = tokio::task::spawn_blocking(move || {
            if !is_verified && pending.wanted.needs_verification() {
                service.verify(&pending, &choice)?;
                is_verified = true;
            }
            // The user or the system may have given up meanwhile.
            if service.pending(id).is_none() || service.0.vault.epoch() != pending.epoch {
                return Err(ServiceError::NotFound);
            }
            let done = service.finish(&pending.wanted, &choice, is_verified)?;
            let _ = pending.tell.send(News::Over(Ok(done)));
            Ok(())
        });
        answer.await.map_err(|_| ServiceError::Stopped)?
    }

    /// Lets the system verify the user. If it cannot, only the master password counts from now on.
    fn verify(&self, pending: &Pending, choice: &PasskeyChoice) -> Result<(), ServiceError> {
        let name = choice.user_name.as_deref().unwrap_or(&choice.name);
        match pending.check.verify(name) {
            Ok(()) => Ok(()),
            Err(Refusal::Cancelled) => Err(ServiceError::Cancelled),
            Err(_) => {
                let mut current = guard(&self.0.pending);
                if let Some(it) = current.as_mut().filter(|it| it.ask.id == pending.ask.id) {
                    it.ask.needs_password = pending.wanted.needs_verification();
                }
                Err(ServiceError::ConfirmationNeeded)
            }
        }
    }

    fn finish(
        &self,
        wanted: &Wanted,
        choice: &PasskeyChoice,
        is_verified: bool,
    ) -> Result<Done, ServiceError> {
        let vault = &self.0.vault;
        match wanted {
            Wanted::New(it) => {
                let data = vault.create_passkey(it, choice.item_id.as_deref(), is_verified)?;
                self.0.events.emit(Event::VaultChanged);
                self.0.events.emit(Event::PasskeyStored);
                Ok(Done::Created(data))
            }
            Wanted::SignIn(it) => Ok(Done::Signed(vault.use_passkey(it, choice, is_verified)?)),
        }
    }

    fn choices(&self, wanted: &Wanted) -> Result<Vec<PasskeyChoice>, Refusal> {
        let vault = &self.0.vault;
        match wanted {
            Wanted::New(it) if vault.has_passkey_of(it).map_err(refusal)? => Err(Refusal::Exists),
            Wanted::New(it) => vault.passkey_homes(it).map_err(refusal),
            Wanted::SignIn(it) => {
                let choices = vault.passkeys(it).map_err(refusal)?;
                if choices.is_empty() {
                    return Err(Refusal::NotFound);
                }
                Ok(choices)
            }
        }
    }

    /// The vault is open. Ends the request if there is nothing to choose: the user has picked Oriel
    /// in the window of the system, and only proves now who they are. Otherwise they are asked.
    fn settle(&self, id: RequestId) -> Option<Result<Done, Refusal>> {
        let mut pending = self.pending(id)?;
        pending.ask.choices = match self.choices(&pending.wanted) {
            Ok(choices) => choices,
            Err(refusal) => return Some(Err(refusal)),
        };
        if let Some(it) = &mut *guard(&self.0.pending) {
            it.ask = pending.ask.clone();
        }
        if let (false, [only]) = (pending.ask.is_new, pending.ask.choices.as_slice())
            && !only.needs_password
        {
            let verified = if pending.was_locked {
                Ok(())
            } else {
                self.verify(&pending, only)
            };
            match verified {
                Ok(()) => {
                    let done = self.finish(&pending.wanted, only, true);
                    return Some(done.map_err(refusal));
                }
                Err(ServiceError::Cancelled) => return Some(Err(Refusal::Cancelled)),
                Err(_) => {}
            }
        }
        self.0.events.emit(Event::PasskeyAsks);
        None
    }

    fn wait(&self, id: RequestId, news: &Receiver<News>) -> Result<Done, Refusal> {
        let until = Instant::now() + PATIENCE;
        let mut is_settled = false;
        if !self.0.vault.is_open() {
            // The user has to open it first.
            self.0.events.emit(Event::PasskeyAsks);
        }
        loop {
            if !is_settled && self.0.vault.is_open() {
                is_settled = true;
                if let Some(result) = self.settle(id) {
                    // Nobody gets anything after they gave up.
                    let refused = news.try_iter().find_map(|it| match it {
                        News::Over(Err(refusal)) => Some(refusal),
                        _ => None,
                    });
                    return refused.map_or(result, Err);
                }
            }
            match news.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(News::Unlocked) => {}
                Ok(News::Over(result)) => return result,
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                    return Err(Refusal::Cancelled);
                }
            }
        }
    }

    fn run(
        &self,
        id: RequestId,
        wanted: Wanted,
        check: Arc<dyn UserCheck>,
    ) -> Result<Done, Refusal> {
        if Accounts::read(&self.0.files).is_none_or(|it| it.is_signed_out()) {
            self.0.events.emit(Event::Show(Show::Window));
            return Err(Refusal::Cancelled);
        }
        let (tell, news) = channel();
        let epoch = self.0.vault.epoch();
        {
            let mut pending = guard(&self.0.pending);
            if pending.is_some() {
                return Err(Refusal::Busy);
            }
            *pending = Some(Pending {
                ask: PasskeyAsk {
                    id,
                    site: wanted.site().to_owned(),
                    is_new: matches!(wanted, Wanted::New(_)),
                    choices: Vec::new(),
                    needs_password: false,
                },
                wanted,
                check,
                was_locked: !self.0.vault.is_open(),
                epoch,
                tell,
            });
        }
        let result = self.wait(id, &news);
        *guard(&self.0.pending) = None;
        self.0.events.emit(Event::PasskeysChanged);
        result
    }
}

impl PasskeyDesk for PasskeyService {
    fn create(
        &self,
        id: RequestId,
        wanted: NewPasskey,
        check: Arc<dyn UserCheck>,
    ) -> Result<Vec<u8>, Refusal> {
        // A site that names none takes ES256.
        let known = |it: &i64| ALGORITHMS.contains(it);
        if !wanted.algorithms.is_empty() && !wanted.algorithms.iter().any(known) {
            return Err(Refusal::Unsupported);
        }
        match self.run(id, Wanted::New(wanted), check)? {
            Done::Created(data) => Ok(data),
            Done::Signed(_) => Err(Refusal::Failed),
        }
    }

    fn sign_in(
        &self,
        id: RequestId,
        wanted: PasskeySignIn,
        check: Arc<dyn UserCheck>,
    ) -> Result<Signed, Refusal> {
        match self.run(id, Wanted::SignIn(wanted), check)? {
            Done::Signed(signed) => Ok(signed),
            Done::Created(_) => Err(Refusal::Failed),
        }
    }

    fn cancel(&self, id: RequestId) {
        self.refuse(id);
    }

    fn is_locked(&self) -> bool {
        !self.0.vault.is_open()
    }
}
