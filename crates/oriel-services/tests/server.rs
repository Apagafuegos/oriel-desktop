//! The services against a real `oriel-server`.

#![allow(clippy::unwrap_used)]

mod support;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use oriel_platform::Nothing;
use oriel_services::bridge::{ServiceHandle, ServiceRuntime};
use oriel_services::models::ItemData;
use oriel_services::requests::{
    CancelImport, Confirm, DeleteFile, GetCode, GetDetail, GetDraft, GetIndex, GetState, Import,
    Lock, ReadImport, Register, Restore, Reveal, Save, SecondFactor, SignIn, Sync, Trash, Unlock,
};
use oriel_services::{
    AccountState, Draft, Event, FieldValue, ItemKind, LockReason, Method, Secret, Service,
    ServiceError, SignInStep,
};
use serde_json::{Value, json};
use support::{EMAIL, OtherDevice, PASSWORD, Server, code_of, id};

/// Is in every value of the test vault, so that a search of the disk finds what leaks.
const MARKER: &str = "MARKERMARKER";
/// Of RFC 6238, in base32.
const SEED: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";

fn login(name: &str, version: u64, reprompt: bool) -> Value {
    json!({
        "schema_version": 1, "item_version": version, "created_at": 1, "updated_at": 2,
        "name": format!("{name} {MARKER}"), "reprompt": reprompt,
        "notes": format!("note {MARKER}"),
        "data": { "login": {
            "username": format!("jane {MARKER}"), "password": format!("p {MARKER} {version}"),
            "totp": SEED, "uris": [{ "uri": format!("https://{MARKER}.example.com") }],
        } },
    })
}

struct Desktop {
    _runtime: ServiceRuntime<Service, Event>,
    handle: ServiceHandle<Service, Event>,
}

impl Desktop {
    fn start(folder: &Path) -> Self {
        let runtime =
            ServiceRuntime::start(|events| Service::new(folder, Arc::new(Nothing), events))
                .unwrap();
        Self {
            handle: runtime.handle(),
            _runtime: runtime,
        }
    }
    fn ask<Q: oriel_services::bridge::Request<Service>>(
        &self,
        request: Q,
    ) -> Result<Q::Reply, ServiceError> {
        self.handle.call_blocking(request)
    }
    fn register(&self, server: &Server) {
        let request = Register {
            server: server.url(),
            email: EMAIL.to_owned(),
            password: secret(PASSWORD),
        };
        assert_eq!(self.ask(request), Ok(SignInStep::Done));
    }
    fn sign_in(&self, server: &Server, password: &str) -> Result<SignInStep, ServiceError> {
        let password = secret(password);
        self.ask(SignIn {
            server: server.url(),
            email: EMAIL.to_owned(),
            password,
        })
    }
    fn unlock(&self, password: &str) -> Result<(), ServiceError> {
        self.ask(Unlock {
            password: secret(password),
        })
    }
    fn reveal(&self, item_id: &str, field: &str) -> Result<String, ServiceError> {
        let request = Reveal {
            item_id: item_id.to_owned(),
            field: field.to_owned(),
        };
        self.ask(request).map(|it| it.to_string())
    }
    /// Adds a login, or changes the password of one.
    fn save(&self, draft: Option<Draft>, name: &str, password: &str) -> String {
        let mut draft = draft.unwrap_or_else(|| Draft::new(&ItemKind::Login).unwrap());
        draft.item.name = name.to_owned();
        let ItemData::Login(login) = &mut draft.item.data else {
            panic!("no login");
        };
        login.password = Some(password.into());
        self.ask(Save(draft)).unwrap()
    }
    fn draft(&self, item_id: &str) -> Draft {
        let draft = self.ask(GetDraft(item_id.to_owned()));
        draft.map_err(|it| it.to_string()).unwrap()
    }
    fn in_trash(&self) -> Vec<String> {
        let index = self.ask(GetIndex).map_err(|it| it.to_string()).unwrap();
        let items = index.items.iter().filter(|it| it.deleted_at.is_some());
        items.map(|it| it.name.clone()).collect()
    }
    fn names(&self) -> Vec<String> {
        let index: Arc<_> = self.ask(GetIndex).map_err(|it| it.to_string()).unwrap();
        index
            .items
            .iter()
            .map(|it| it.name.replace(&format!(" {MARKER}"), ""))
            .collect()
    }
}

fn secret(text: &str) -> Secret {
    Secret::new(text.to_owned())
}

fn files_of(folder: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(folder)
        .unwrap()
        .map(|it| it.unwrap().path())
        .collect()
}

#[test]
fn an_account_from_creation_to_offline_use() {
    let Some(server) = Server::start() else {
        return;
    };
    let folder = tempfile::tempdir().unwrap();
    let desktop = Desktop::start(folder.path());
    assert_eq!(desktop.ask(GetState), Ok(AccountState::SignedOut(None)));
    desktop.register(&server);

    let other = OtherDevice::sign_in(&server);
    let (work, first, second) = (id(), id(), id());
    other.put_folder(&work, "Work");
    other.put_item(&first, 0, &login("Zebra", 1, false));
    other.put_item(&second, 0, &login("apple", 1, true));
    desktop.ask(Sync).unwrap();
    assert_eq!(desktop.names(), ["apple", "Zebra"]);
    let index = desktop.ask(GetIndex).map_err(|it| it.to_string()).unwrap();
    assert_eq!(
        index
            .folders
            .iter()
            .map(|it| it.name.as_str())
            .collect::<Vec<_>>(),
        ["Work"]
    );
    assert_eq!(index.damaged, 0);

    let detail = desktop
        .ask(GetDetail(first.clone()))
        .map_err(|it| it.to_string())
        .unwrap();
    assert!(
        detail
            .fields
            .iter()
            .any(|it| it.id == "password" && it.value == FieldValue::Secret)
    );
    assert_eq!(
        desktop.reveal(&first, "password"),
        Ok(format!("p {MARKER} 1"))
    );
    let code = desktop
        .ask(GetCode(first.clone()))
        .map_err(|it| it.to_string())
        .unwrap();
    assert_eq!(code.text.len(), 6);
    assert!((1..=30).contains(&code.remaining_secs));

    // An item that asks for the password first.
    assert_eq!(
        desktop.reveal(&second, "password"),
        Err(ServiceError::ConfirmationNeeded)
    );
    assert_eq!(
        desktop.reveal(&second, "totp"),
        Err(ServiceError::ConfirmationNeeded)
    );
    assert_eq!(
        desktop.reveal(&second, "username"),
        Ok(format!("jane {MARKER}"))
    );
    let confirm = |password: &str| Confirm {
        item_id: second.clone(),
        password: secret(password),
    };
    assert_eq!(
        desktop.ask(confirm("wrong")),
        Err(ServiceError::AuthenticationFailed)
    );
    assert_eq!(desktop.ask(confirm(PASSWORD)), Ok(()));
    assert_eq!(
        desktop.reveal(&second, "password"),
        Ok(format!("p {MARKER} 1"))
    );

    // Nothing gets through the locked vault, whatever was allowed before.
    desktop.ask(Lock(LockReason::User)).unwrap();
    assert_eq!(
        desktop.reveal(&first, "password"),
        Err(ServiceError::VaultLocked)
    );
    assert_eq!(desktop.ask(GetIndex).err(), Some(ServiceError::VaultLocked));
    assert_eq!(desktop.ask(Sync), Err(ServiceError::VaultLocked));
    assert_eq!(
        desktop.ask(confirm(PASSWORD)),
        Err(ServiceError::VaultLocked)
    );
    assert!(matches!(
        desktop.ask(GetState),
        Ok(AccountState::Locked { .. })
    ));

    for path in files_of(folder.path()) {
        let content = std::fs::read(&path).unwrap();
        for text in [MARKER, "Work", SEED, PASSWORD] {
            let is_there = content.windows(text.len()).any(|it| it == text.as_bytes());
            assert!(!is_there, "{text} in {}", path.display());
        }
    }

    // The next start, without the server.
    drop(desktop);
    drop(server);
    let desktop = Desktop::start(folder.path());
    assert_eq!(
        desktop.unlock("wrong"),
        Err(ServiceError::AuthenticationFailed)
    );
    assert_eq!(desktop.unlock(PASSWORD), Ok(()));
    assert_eq!(desktop.names(), ["apple", "Zebra"]);
    assert_eq!(
        desktop.reveal(&second, "password"),
        Err(ServiceError::ConfirmationNeeded)
    );
    assert_eq!(desktop.ask(Sync), Err(ServiceError::Offline));
}

#[test]
fn a_server_cannot_bring_back_an_old_version_or_swap_items() {
    let Some(server) = Server::start() else {
        return;
    };
    let folder = tempfile::tempdir().unwrap();
    let desktop = Desktop::start(folder.path());
    desktop.register(&server);
    let other = OtherDevice::sign_in(&server);
    let (item, swapped) = (id(), id());
    let old = other.seal(&item, "item", &login("Bank", 1, false));
    let revision = other.put("items", &item, 0, &old);
    let revision = other.put_item(&item, revision, &login("Bank", 2, false));
    desktop.ask(Sync).unwrap();
    assert_eq!(
        desktop.reveal(&item, "password"),
        Ok(format!("p {MARKER} 2"))
    );

    other.put("items", &item, revision, &old);
    other.put("items", &swapped, 0, &old);
    desktop.ask(Sync).unwrap();
    assert_eq!(
        desktop.reveal(&item, "password"),
        Ok(format!("p {MARKER} 2"))
    );
    assert_eq!(
        desktop.reveal(&swapped, "password"),
        Err(ServiceError::Damaged)
    );
    let index = desktop.ask(GetIndex).map_err(|it| it.to_string()).unwrap();
    assert_eq!((index.items.len(), index.damaged), (1, 1));
}

#[test]
fn wrong_passwords_have_to_wait() {
    let Some(server) = Server::start() else {
        return;
    };
    let folder = tempfile::tempdir().unwrap();
    let desktop = Desktop::start(folder.path());
    desktop.register(&server);
    desktop.ask(Lock(LockReason::Idle)).unwrap();
    for _ in 0..3 {
        assert_eq!(
            desktop.unlock("wrong"),
            Err(ServiceError::AuthenticationFailed)
        );
    }
    // Also after starting again, and also for the right one.
    drop(desktop);
    let desktop = Desktop::start(folder.path());
    let refused = desktop.unlock(PASSWORD);
    assert!(matches!(
        refused,
        Err(ServiceError::TooManyAttempts { retry_at: Some(_) })
    ));
    std::thread::sleep(Duration::from_millis(1100));
    assert_eq!(desktop.unlock(PASSWORD), Ok(()));
}

#[test]
fn refuses_weak_passwords_known_accounts_and_wrong_ones() {
    let Some(server) = Server::start() else {
        return;
    };
    let folder = tempfile::tempdir().unwrap();
    let desktop = Desktop::start(folder.path());
    let register = |password: &str| Register {
        server: server.url(),
        email: EMAIL.to_owned(),
        password: secret(password),
    };
    assert_eq!(
        desktop.ask(register("jane1234")),
        Err(ServiceError::WeakPassword)
    );
    desktop.register(&server);
    let another = tempfile::tempdir().unwrap();
    let another = Desktop::start(another.path());
    assert_eq!(
        another.ask(register(PASSWORD)),
        Err(ServiceError::AccountExists)
    );
    assert_eq!(
        another.sign_in(&server, "wrong"),
        Err(ServiceError::AuthenticationFailed)
    );
    assert_eq!(another.ask(GetState), Ok(AccountState::SignedOut(None)));
}

#[test]
fn a_new_device_needs_the_second_factor() {
    let Some(mut server) = Server::start() else {
        return;
    };
    let folder = tempfile::tempdir().unwrap();
    Desktop::start(folder.path()).register(&server);
    let other = OtherDevice::sign_in(&server);
    let item = id();
    other.put_item(&item, 0, &login("Bank", 1, false));
    let (seed, recovery_code) = other.turn_on_two_step();
    server.restart();

    let folder = tempfile::tempdir().unwrap();
    let desktop = Desktop::start(folder.path());
    let signed_in = desktop.sign_in(&server, PASSWORD);
    assert_eq!(signed_in, Ok(SignInStep::SecondFactor));
    assert_eq!(desktop.ask(GetState), Ok(AccountState::SignedOut(None)));
    assert_eq!(desktop.ask(GetIndex).err(), Some(ServiceError::VaultLocked));
    let answer = |method, code: &str| SecondFactor {
        method,
        code: secret(code),
    };
    let wrong = if code_of(&seed) == "000000" {
        "111111"
    } else {
        "000000"
    };
    let wrong = desktop.ask(answer(Method::App, wrong));
    assert_eq!(wrong, Err(ServiceError::AuthenticationFailed));
    // The code of the app has been used up by turning it on.
    let right = answer(Method::RecoveryCode, &format!(" {recovery_code} "));
    assert_eq!(desktop.ask(right), Ok(()));
    desktop.ask(Sync).unwrap();
    assert_eq!(desktop.names(), ["Bank"]);
}

#[test]
fn locking_during_an_unlock_wins() {
    let Some(server) = Server::start() else {
        return;
    };
    let folder = tempfile::tempdir().unwrap();
    let desktop = Desktop::start(folder.path());
    desktop.register(&server);
    desktop.ask(Lock(LockReason::User)).unwrap();
    let unlocking = desktop.handle.call(Unlock {
        password: secret(PASSWORD),
    });
    std::thread::sleep(Duration::from_millis(20));
    desktop.ask(Lock(LockReason::System)).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    assert_eq!(runtime.block_on(unlocking), Err(ServiceError::VaultLocked));
    assert!(matches!(
        desktop.ask(GetState),
        Ok(AccountState::Locked { .. })
    ));
}

#[test]
fn a_device_that_was_signed_out_forgets_the_vault() {
    let Some(server) = Server::start() else {
        return;
    };
    let folder = tempfile::tempdir().unwrap();
    let desktop = Desktop::start(folder.path());
    desktop.register(&server);
    let other = OtherDevice::sign_in(&server);
    let devices = server.send("GET", "account/devices", Some(&other.token), &json!({}));
    let devices = devices["devices"].as_array().unwrap();
    let ours = devices.iter().find(|it| it["current"] == false).unwrap()["id"]
        .as_str()
        .unwrap();
    server.send(
        "DELETE",
        &format!("account/devices/{ours}"),
        Some(&other.token),
        &json!({}),
    );

    assert_eq!(desktop.ask(Sync), Err(ServiceError::SignedOut));
    assert!(matches!(
        desktop.ask(GetState),
        Ok(AccountState::SignedOut(Some(_)))
    ));
    assert_eq!(desktop.unlock(PASSWORD), Err(ServiceError::SignInNeeded));
    let is_store = |it: &PathBuf| it.to_string_lossy().contains("vault-");
    assert!(!files_of(folder.path()).iter().any(is_store));
}

#[test]
fn a_second_factor_that_nobody_asked_for_opens_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let desktop = Desktop::start(folder.path());
    let request = SecondFactor {
        method: Method::App,
        code: secret("123456"),
    };
    assert_eq!(desktop.ask(request), Err(ServiceError::SignInNeeded));
}

#[test]
fn what_is_added_and_changed_here_gets_everywhere() {
    let Some(server) = Server::start() else {
        return;
    };
    let folder = tempfile::tempdir().unwrap();
    let desktop = Desktop::start(folder.path());
    desktop.register(&server);
    let another = tempfile::tempdir().unwrap();
    let another = Desktop::start(another.path());
    assert_eq!(another.sign_in(&server, PASSWORD), Ok(SignInStep::Done));

    // Edited again while the server takes the first version. That is no conflict.
    let item = desktop.save(None, "Bank", "one");
    let draft = desktop.draft(&item);
    desktop.ask(Sync).unwrap();
    assert_eq!(desktop.save(Some(draft), "Bank", "two"), item);
    desktop.ask(Sync).unwrap();
    another.ask(Sync).unwrap();
    assert_eq!(another.names(), ["Bank"]);
    assert_eq!(another.reveal(&item, "password").unwrap(), "two");

    // Both change it. Nobody loses anything.
    let (ours, theirs) = (desktop.draft(&item), another.draft(&item));
    another.save(Some(theirs), "Bank", "theirs");
    another.ask(Sync).unwrap();
    desktop.ask(Sync).unwrap();
    let copy = desktop.save(Some(ours), "Bank", "ours");
    assert_eq!(copy, item);
    desktop.ask(Sync).unwrap();
    assert_eq!(desktop.names(), ["Bank", "Bank (conflict copy)"]);
    assert_eq!(desktop.reveal(&item, "password").unwrap(), "theirs");

    desktop.ask(Trash(item.clone())).unwrap();
    assert_eq!(desktop.in_trash(), ["Bank"]);
    assert_eq!(
        desktop.reveal(&item, "password"),
        Err(ServiceError::NotFound)
    );
    desktop.ask(Sync).unwrap();
    another.ask(Sync).unwrap();
    assert_eq!(another.in_trash(), ["Bank"]);
    another.ask(Restore(item.clone())).unwrap();
    another.ask(Sync).unwrap();
    desktop.ask(Sync).unwrap();
    assert!(desktop.in_trash().is_empty());
    assert_eq!(desktop.reveal(&item, "password").unwrap(), "theirs");
}

#[test]
fn changes_wait_for_the_server() {
    let Some(mut server) = Server::start() else {
        return;
    };
    let folder = tempfile::tempdir().unwrap();
    let desktop = Desktop::start(folder.path());
    desktop.register(&server);
    server.stop();
    let item = desktop.save(None, "Written on a train", "one");
    assert_eq!(desktop.ask(Sync), Err(ServiceError::Offline));
    assert_eq!(desktop.names(), ["Written on a train"]);

    // Also over a restart.
    drop(desktop);
    let desktop = Desktop::start(folder.path());
    desktop.unlock(PASSWORD).unwrap();
    assert_eq!(desktop.reveal(&item, "password").unwrap(), "one");
    server.restart();
    desktop.ask(Sync).unwrap();
    let another = tempfile::tempdir().unwrap();
    let another = Desktop::start(another.path());
    another.sign_in(&server, PASSWORD).unwrap();
    another.ask(Sync).unwrap();
    assert_eq!(another.names(), ["Written on a train"]);
}

#[test]
fn a_protected_item_asks_before_it_is_edited() {
    let Some(server) = Server::start() else {
        return;
    };
    let folder = tempfile::tempdir().unwrap();
    let desktop = Desktop::start(folder.path());
    desktop.register(&server);
    let mut draft = Draft::new(&ItemKind::SecureNote).unwrap();
    draft.item.name = "Diary".to_owned();
    draft.item.reprompt = true;
    let item = desktop.ask(Save(draft)).unwrap();
    let refused = desktop.ask(GetDraft(item.clone())).err();
    assert_eq!(refused, Some(ServiceError::ConfirmationNeeded));
    let confirm = Confirm {
        item_id: item.clone(),
        password: secret(PASSWORD),
    };
    desktop.ask(confirm).unwrap();
    assert!(!desktop.draft(&item).is_new());
}

/// See `Files::remove_old_store`.
#[test]
fn the_store_of_an_older_version_is_replaced() {
    let Some(server) = Server::start() else {
        return;
    };
    let folder = tempfile::tempdir().unwrap();
    let desktop = Desktop::start(folder.path());
    desktop.register(&server);
    desktop.save(None, "Bank", "one");
    desktop.ask(Sync).unwrap();
    desktop.ask(Lock(LockReason::User)).unwrap();
    let store = files_of(folder.path())
        .into_iter()
        .find(|it| it.to_string_lossy().ends_with("-2.db"))
        .unwrap();
    let old = PathBuf::from(store.to_string_lossy().replace("-2.db", ".db"));
    std::fs::rename(&store, &old).unwrap();
    desktop.unlock(PASSWORD).unwrap();
    assert!(!old.exists());
    desktop.ask(Sync).unwrap();
    assert_eq!(desktop.names(), ["Bank"]);
}

#[test]
fn a_file_of_another_manager_goes_in_after_a_look_at_it() {
    let Some(server) = Server::start() else {
        return;
    };
    let folder = tempfile::tempdir().unwrap();
    let desktop = Desktop::start(&folder.path().join("app"));
    desktop.register(&server);
    let path = folder.path().join("passwords.csv");
    let read = |text: &str| {
        std::fs::write(&path, text).unwrap();
        let path = path.clone();
        desktop.ask(ReadImport {
            path,
            password: None,
        })
    };
    assert_eq!(read("hello").err(), Some(ServiceError::UnknownFile));
    let locked = r#"{"encrypted":true,"passwordProtected":true,"salt":"x","kdfType":0}"#;
    assert_eq!(read(locked).err(), Some(ServiceError::FilePasswordNeeded));

    let file = "name,url,username,password,note\nBakery,https://bakery.example,jane,x,\n";
    let found = read(file).unwrap();
    assert_eq!(found.kinds, [(ItemKind::Login, 1)]);
    // Who leaves here has changed nothing.
    desktop.ask(CancelImport).unwrap();
    assert_eq!(desktop.ask(Import).err(), Some(ServiceError::NotFound));
    read(file).unwrap();
    desktop.ask(Lock(LockReason::User)).unwrap();
    desktop.unlock(PASSWORD).unwrap();
    assert_eq!(desktop.ask(Import).err(), Some(ServiceError::NotFound));
    assert!(desktop.names().is_empty());

    read(file).unwrap();
    assert_eq!(desktop.ask(Import).unwrap(), 1);
    assert_eq!(desktop.names(), ["Bakery"]);
    assert_eq!(read(file).unwrap().known, 1);
    desktop.ask(DeleteFile(path.clone())).unwrap();
    assert!(!path.exists());
}
