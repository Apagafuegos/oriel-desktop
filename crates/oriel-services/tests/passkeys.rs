//! The system wants passkeys, and the user decides through the requests of the interface.

#![allow(clippy::unwrap_used)]

mod support;

use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use oriel_platform::{NewPasskey, PasskeySignIn, ProviderState, Refusal, Signed};
use oriel_services::bridge::{Request, ServiceHandle, ServiceRuntime};
use oriel_services::requests::{
    AnswerPasskey, GetIndex, GetPasskeyAsk, GetPasskeys, Lock, RefusePasskey, Save,
    TurnOffPasskeys, TurnOnPasskeys, Unlock,
};
use oriel_services::{Event, LockReason, PasskeyAsk, Secret, Service, ServiceError};
use sha2::{Digest, Sha256};
use support::PASSWORD;
use support::finger::Finger;
use support::local::{login, sign_in};
use support::system::{System, new_passkey, sign_in_with};

const SITE: &str = "github.com";
const UV: u8 = 0b100;

struct App {
    services: ServiceHandle<Service, Event>,
    system: Arc<System>,
    _runtime: ServiceRuntime<Service, Event>,
    _folder: tempfile::TempDir,
}

impl App {
    fn start() -> Self {
        let folder = tempfile::tempdir().unwrap();
        sign_in(folder.path());
        let system = Arc::new(System::default());
        let runtime = ServiceRuntime::start(|events| {
            let service = Service::new(folder.path(), Arc::new(Finger::default()), events)?;
            Ok(service.with_passkeys(system.clone()))
        })
        .unwrap();
        let app = Self {
            services: runtime.handle(),
            system,
            _runtime: runtime,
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
    fn lock(&self) {
        self.tell(Lock(LockReason::User)).unwrap();
    }

    fn create(&self, wanted: NewPasskey) -> JoinHandle<Result<Vec<u8>, Refusal>> {
        let (desk, check) = (self.system.desk(), self.system.check.clone());
        std::thread::spawn(move || desk.create(1, wanted, check))
    }
    fn sign_in(&self, wanted: PasskeySignIn) -> JoinHandle<Result<Signed, Refusal>> {
        let (desk, check) = (self.system.desk(), self.system.check.clone());
        std::thread::spawn(move || desk.sign_in(2, wanted, check))
    }

    /// Waits until the user is asked, with choices.
    fn ask(&self) -> PasskeyAsk {
        until(|| {
            let ask = self.tell(GetPasskeyAsk).unwrap();
            ask.filter(|it| !it.choices.is_empty())
        })
    }
    fn answer(&self, choice: usize, password: Option<&str>) -> Result<(), ServiceError> {
        self.tell(AnswerPasskey {
            id: self.ask().id,
            choice,
            password: password.map(|it| Secret::new(it.to_owned())),
        })
    }

    /// Saves a passkey in a new login, and returns its ID.
    fn save(&self) -> Vec<u8> {
        let created = self.create(new_passkey(SITE));
        self.answer(0, None).unwrap();
        id_in(&created.join().unwrap().unwrap())
    }
    fn asked(&self) -> usize {
        self.system.check.asked.lock().unwrap().len()
    }
}

#[track_caller]
fn until<T>(mut look: impl FnMut() -> Option<T>) -> T {
    for _ in 0..600 {
        if let Some(found) = look() {
            return found;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("nothing happened");
}

fn id_in(data: &[u8]) -> Vec<u8> {
    let length = usize::from(u16::from_be_bytes([data[53], data[54]]));
    data[55..55 + length].to_vec()
}

#[test]
fn a_new_passkey_is_stored_and_signs_in() {
    let app = App::start();
    let created = app.create(new_passkey(SITE));
    let ask = app.ask();
    assert_eq!((ask.site.as_str(), ask.is_new), (SITE, true));
    assert_eq!(ask.choices.len(), 1);
    assert_eq!(ask.choices[0].name, "GitHub");
    app.answer(0, None).unwrap();
    let data = created.join().unwrap().unwrap();
    assert_eq!(data[..32], Sha256::digest(SITE)[..]);
    assert_eq!(data[32] & UV, UV);
    let id = id_in(&data);

    let index = app.tell(GetIndex).unwrap();
    assert!(index.items[0].has_passkey);
    // The system can offer it from now on.
    until(|| {
        let shown = app.system.shown.lock().unwrap();
        shown.iter().any(|it| it.id == id).then_some(())
    });

    // Nothing to choose: the user only proves who they are.
    let signed = app.sign_in(sign_in_with(SITE)).join().unwrap().unwrap();
    assert_eq!((signed.passkey_id, signed.user_id), (id, vec![7; 16]));
    assert_eq!(signed.authenticator_data[32] & UV, UV);
    assert_eq!(*app.system.check.asked.lock().unwrap(), ["jane", "jane"]);
    assert_eq!(app.tell(GetPasskeyAsk).unwrap(), None);
}

#[test]
fn opening_the_vault_for_it_is_proof_enough() {
    let app = App::start();
    let id = app.save();
    let asked = app.asked();
    app.lock();
    let signed = app.sign_in(sign_in_with(SITE));
    let ask = until(|| app.tell(GetPasskeyAsk).unwrap());
    assert!(ask.choices.is_empty());
    let answer = AnswerPasskey {
        id: ask.id,
        choice: 0,
        password: None,
    };
    assert_eq!(app.tell(answer), Err(ServiceError::NotFound));
    app.unlock();
    let signed = signed.join().unwrap().unwrap();
    assert_eq!(signed.passkey_id, id);
    assert_eq!(app.asked(), asked);
}

#[test]
fn it_goes_into_the_login_of_the_same_user() {
    let app = App::start();
    let item_id = app.tell(Save(login("Work", SITE, false))).unwrap();
    let mut other = login("Other", SITE, false);
    if let oriel_domain::models::ItemData::Login(login) = &mut other.item.data {
        login.username = Some("john".to_owned());
    }
    app.tell(Save(other)).unwrap();
    let created = app.create(new_passkey(SITE));
    let ask = app.ask();
    let names: Vec<_> = ask.choices.iter().map(|it| it.name.as_str()).collect();
    assert_eq!(names, ["Work", "GitHub", "Other"]);
    app.answer(0, None).unwrap();
    created.join().unwrap().unwrap();
    let index = app.tell(GetIndex).unwrap();
    let with: Vec<_> = index.items.iter().filter(|it| it.has_passkey).collect();
    assert_eq!(with.len(), 1);
    assert_eq!(with[0].id, item_id);
}

#[test]
fn a_protected_login_takes_the_master_password() {
    let app = App::start();
    app.tell(Save(login("Work", SITE, true))).unwrap();
    app.save();
    let asked = app.asked();
    let signed = app.sign_in(sign_in_with(SITE));
    assert!(app.ask().choices[0].needs_password);
    assert_eq!(app.answer(0, None), Err(ServiceError::ConfirmationNeeded));
    let wrong = app.answer(0, Some("wrong"));
    assert_eq!(wrong, Err(ServiceError::AuthenticationFailed));
    app.answer(0, Some(PASSWORD)).unwrap();
    let signed = signed.join().unwrap().unwrap();
    assert_eq!(signed.authenticator_data[32] & UV, UV);
    assert_eq!(app.asked(), asked);
}

#[test]
fn without_a_face_or_a_pin_the_master_password_counts() {
    let app = App::start();
    app.save();
    *app.system.check.fails.lock().unwrap() = Some(Refusal::Failed);
    let signed = app.sign_in(sign_in_with(SITE));
    until(|| {
        app.tell(GetPasskeyAsk)
            .unwrap()
            .filter(|it| it.needs_password)
    });
    assert_eq!(app.answer(0, None), Err(ServiceError::ConfirmationNeeded));
    app.answer(0, Some(PASSWORD)).unwrap();
    signed.join().unwrap().unwrap();

    // The user said no to the system.
    *app.system.check.fails.lock().unwrap() = Some(Refusal::Cancelled);
    let signed = app.sign_in(sign_in_with(SITE));
    assert_eq!(signed.join().unwrap(), Err(Refusal::Cancelled));
}

#[test]
fn without_verification_the_site_hears_of_none() {
    let app = App::start();
    let mut wanted = new_passkey(SITE);
    wanted.needs_verification = false;
    let created = app.create(wanted);
    app.answer(0, None).unwrap();
    assert_eq!(created.join().unwrap().unwrap()[32] & UV, 0);
    assert_eq!(app.asked(), 0);
}

#[test]
fn several_accounts_are_a_question() {
    let app = App::start();
    let first = app.save();
    let mut other = new_passkey(SITE);
    (other.user_id, other.user_name) = (vec![8; 16], Some("john".to_owned()));
    let created = app.create(other);
    let new = app.ask().choices.iter().position(|it| it.item_id.is_none());
    app.answer(new.unwrap(), None).unwrap();
    let second = id_in(&created.join().unwrap().unwrap());

    let signed = app.sign_in(sign_in_with(SITE));
    let choices = app.ask().choices;
    assert_eq!(choices.len(), 2);
    let john = choices
        .iter()
        .position(|it| it.user_name.as_deref() == Some("john"));
    app.answer(john.unwrap(), None).unwrap();
    assert_eq!(signed.join().unwrap().unwrap().passkey_id, second);

    // Unless the site names one.
    let mut wanted = sign_in_with(SITE);
    wanted.allowed = vec![first.clone()];
    let signed = app.sign_in(wanted).join().unwrap().unwrap();
    assert_eq!(signed.passkey_id, first);
}

#[test]
fn what_cannot_be_is_refused() {
    let app = App::start();
    let id = app.save();
    let mut again = new_passkey(SITE);
    again.known = vec![id];
    assert_eq!(app.create(again).join().unwrap(), Err(Refusal::Exists));
    let mut strange = new_passkey(SITE);
    strange.algorithms = vec![-257];
    let strange = app.create(strange).join().unwrap();
    assert_eq!(strange, Err(Refusal::Unsupported));
    let elsewhere = app.sign_in(sign_in_with("gitlab.com")).join().unwrap();
    assert_eq!(elsewhere, Err(Refusal::NotFound));
    // Part of the same name, but another site.
    let part = app.sign_in(sign_in_with("login.github.com"));
    assert_eq!(part.join().unwrap(), Err(Refusal::NotFound));
}

#[test]
fn the_user_the_system_and_the_lock_end_it() {
    let app = App::start();
    let created = app.create(new_passkey(SITE));
    let id = app.ask().id;
    // One at a time.
    let second = app.sign_in(sign_in_with(SITE)).join().unwrap();
    assert_eq!(second, Err(Refusal::Busy));
    app.tell(RefusePasskey(id)).unwrap();
    assert_eq!(created.join().unwrap(), Err(Refusal::Cancelled));

    let created = app.create(new_passkey(SITE));
    app.ask();
    app.system.desk().cancel(99);
    assert!(app.tell(GetPasskeyAsk).unwrap().is_some());
    app.system.desk().cancel(1);
    assert_eq!(created.join().unwrap(), Err(Refusal::Cancelled));

    let created = app.create(new_passkey(SITE));
    app.ask();
    app.lock();
    assert_eq!(created.join().unwrap(), Err(Refusal::Cancelled));
    app.unlock();
    assert!(app.tell(GetIndex).unwrap().items.is_empty());
}

#[test]
fn the_user_turns_it_on_and_off() {
    let app = App::start();
    app.save();
    app.tell(TurnOffPasskeys).unwrap();
    assert_eq!(app.tell(GetPasskeys).unwrap(), ProviderState::Unknown);
    assert!(app.system.shown.lock().unwrap().is_empty());
    app.tell(TurnOnPasskeys).unwrap();
    assert_eq!(app.tell(GetPasskeys).unwrap(), ProviderState::Off);
    let model = app.system.model.lock().unwrap().unwrap();
    assert_eq!(model, oriel_domain::webauthn::ORIEL_AAGUID);
    assert_eq!(app.system.shown.lock().unwrap().len(), 1);
}
