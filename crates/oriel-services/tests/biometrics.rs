//! Unlocking with a fingerprint, against a real server and a system that answers as it is told.

#![allow(clippy::unwrap_used)]

mod support;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use oriel_platform::BiometricError;
use oriel_services::bridge::{Request, ServiceHandle, ServiceRuntime};
use oriel_services::requests::*;
use oriel_services::{
    AccountState, BiometricSetup, Event, LockReason, Secret, Service, ServiceError, Shortcut,
};
use support::finger::Finger;
use support::{EMAIL, OtherDevice, PASSWORD, Server};

struct Desktop {
    _runtime: ServiceRuntime<Service, Event>,
    handle: ServiceHandle<Service, Event>,
}

fn secret(text: &str) -> Secret {
    Secret::new(text.to_owned())
}

impl Desktop {
    fn start(folder: &Path, finger: &Arc<Finger>) -> Self {
        let finger = finger.clone();
        let runtime = ServiceRuntime::start(|events| Service::new(folder, finger, events));
        let runtime = runtime.unwrap();
        Self {
            handle: runtime.handle(),
            _runtime: runtime,
        }
    }
    fn ask<Q: Request<Service>>(&self, request: Q) -> Result<Q::Reply, ServiceError> {
        self.handle.call_blocking(request)
    }
    fn register(&self, server: &Server, email: &str) {
        self.ask(Register {
            server: server.url(),
            email: email.to_owned(),
            password: secret(PASSWORD),
        })
        .unwrap();
    }
    fn setup(&self) -> BiometricSetup {
        self.ask(GetBiometrics).unwrap()
    }
    fn turn_on(&self, password: Option<&str>, pin: Option<&str>) -> Result<(), ServiceError> {
        self.ask(TurnOnBiometrics {
            password: password.map(secret),
            pin: pin.map(secret),
        })
    }
    fn lock(&self) {
        self.ask(Lock(LockReason::User)).unwrap();
    }
    fn touch(&self, pin: Option<&str>) -> Result<(), ServiceError> {
        self.ask(UnlockWithBiometrics {
            pin: pin.map(secret),
        })
    }
    fn shortcut(&self) -> Shortcut {
        match self.ask(GetState).unwrap() {
            AccountState::Locked { shortcut, .. } => shortcut,
            _ => panic!("not locked"),
        }
    }
    fn is_open(&self) -> bool {
        self.ask(GetIndex).is_ok()
    }
}

/// The system forgets a key in the background.
fn wait_for(finger: &Finger, count: usize) {
    for _ in 0..100 {
        if finger.count() == count {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("{} keys instead of {count}", finger.count());
}

#[test]
fn a_fingerprint_opens_the_vault_after_the_password() {
    let Some(server) = Server::start() else {
        return;
    };
    let folder = tempfile::tempdir().unwrap();
    let finger = Arc::new(Finger::default());
    let desktop = Desktop::start(folder.path(), &finger);
    desktop.register(&server, EMAIL);
    let setup = desktop.setup();
    assert!(setup.is_offered && !setup.needs_password);
    assert_eq!(setup.shortcut, Shortcut::Off);

    // Not before the user has agreed and the system has recognized them.
    finger.fail(Some(BiometricError::Failed));
    assert_eq!(
        desktop.turn_on(None, None),
        Err(ServiceError::NotRecognized)
    );
    assert_eq!(finger.count(), 0);
    finger.fail(None);
    desktop.lock();
    assert_eq!(desktop.touch(None), Err(ServiceError::NoBiometrics));
    assert_eq!(desktop.turn_on(None, None), Err(ServiceError::VaultLocked));
    desktop
        .ask(Unlock {
            password: secret(PASSWORD),
        })
        .unwrap();
    assert_eq!(desktop.turn_on(None, None), Ok(()));
    assert!(!desktop.setup().is_offered);

    // Neither key is in the files.
    let keys: Vec<_> = finger.keys.lock().unwrap().values().cloned().collect();
    for file in std::fs::read_dir(folder.path()).unwrap() {
        let content = std::fs::read(file.unwrap().path()).unwrap();
        assert!(!content.windows(32).any(|it| it == keys[0]));
    }

    desktop.lock();
    assert_eq!(desktop.shortcut(), Shortcut::On { has_pin: false });
    assert_eq!(desktop.touch(None), Ok(()));
    assert!(desktop.is_open());
    // The fingerprint does not stand for the password.
    assert!(desktop.setup().needs_password);
    assert_eq!(
        desktop.turn_on(None, None),
        Err(ServiceError::ConfirmationNeeded)
    );
    assert_eq!(
        desktop.turn_on(Some("wrong"), None),
        Err(ServiceError::AuthenticationFailed)
    );

    // After a restart too, and without the server.
    drop(desktop);
    drop(server);
    let desktop = Desktop::start(folder.path(), &finger);
    for error in [BiometricError::Cancelled, BiometricError::Unavailable] {
        finger.fail(Some(error));
        for _ in 0..6 {
            assert!(desktop.touch(None).is_err());
        }
        assert!(!desktop.is_open());
    }
    finger.fail(None);
    assert_eq!(desktop.touch(None), Ok(()));

    desktop.ask(TurnOffBiometrics).unwrap();
    wait_for(&finger, 0);
    desktop.lock();
    assert_eq!(desktop.shortcut(), Shortcut::Off);
    assert_eq!(desktop.touch(None), Err(ServiceError::NoBiometrics));
}

#[test]
fn five_failures_need_the_password() {
    let Some(server) = Server::start() else {
        return;
    };
    let folder = tempfile::tempdir().unwrap();
    let finger = Arc::new(Finger::default());
    let desktop = Desktop::start(folder.path(), &finger);
    desktop.register(&server, EMAIL);
    desktop.turn_on(None, None).unwrap();
    desktop.lock();
    finger.fail(Some(BiometricError::Failed));
    for _ in 0..4 {
        assert_eq!(desktop.touch(None), Err(ServiceError::NotRecognized));
    }
    assert_eq!(desktop.touch(None), Err(ServiceError::PasswordNeeded));
    finger.fail(None);
    assert_eq!(desktop.touch(None), Err(ServiceError::PasswordNeeded));
    // Starting again does not help.
    drop(desktop);
    let desktop = Desktop::start(folder.path(), &finger);
    assert_eq!(desktop.shortcut(), Shortcut::Paused);
    assert_eq!(desktop.touch(None), Err(ServiceError::PasswordNeeded));
    desktop
        .ask(Unlock {
            password: secret(PASSWORD),
        })
        .unwrap();
    desktop.lock();
    assert_eq!(desktop.touch(None), Ok(()));

    // With a PIN, wrong ones count as well.
    assert_eq!(
        desktop.turn_on(Some(PASSWORD), Some("1234")),
        Err(ServiceError::WeakPassword)
    );
    desktop.turn_on(Some(PASSWORD), Some("482915")).unwrap();
    wait_for(&finger, 1);
    desktop.lock();
    assert_eq!(desktop.shortcut(), Shortcut::On { has_pin: true });
    assert_eq!(desktop.touch(None), Err(ServiceError::AuthenticationFailed));
    assert_eq!(desktop.touch(Some("482915")), Ok(()));
    desktop.lock();
    for _ in 0..4 {
        let result = desktop.touch(Some("482916"));
        assert_eq!(result, Err(ServiceError::AuthenticationFailed));
    }
    assert_eq!(
        desktop.touch(Some("482916")),
        Err(ServiceError::PasswordNeeded)
    );
    assert_eq!(
        desktop.touch(Some("482915")),
        Err(ServiceError::PasswordNeeded)
    );
    assert!(!desktop.is_open());
}

#[test]
fn the_password_works_while_the_system_asks() {
    let Some(server) = Server::start() else {
        return;
    };
    let folder = tempfile::tempdir().unwrap();
    let finger = Arc::new(Finger::default());
    let desktop = Desktop::start(folder.path(), &finger);
    desktop.register(&server, EMAIL);
    desktop.ask(DeclineBiometrics).unwrap();
    assert!(!desktop.setup().is_offered);
    desktop.turn_on(None, None).unwrap();
    desktop.lock();

    *finger.waits.lock().unwrap() = true;
    let handle = desktop.handle.clone();
    let asking =
        std::thread::spawn(move || handle.call_blocking(UnlockWithBiometrics { pin: None }));
    std::thread::sleep(Duration::from_millis(300));
    // One question at a time.
    assert_eq!(desktop.touch(None), Err(ServiceError::Cancelled));
    desktop
        .ask(Unlock {
            password: secret(PASSWORD),
        })
        .unwrap();
    // The open vault makes the question pointless.
    asking.join().unwrap().unwrap();
    assert!(desktop.is_open());
    *finger.waits.lock().unwrap() = false;

    // Another account on this device does not inherit it.
    desktop.register(&server, "sam@example.com");
    wait_for(&finger, 0);
    desktop.lock();
    assert_eq!(desktop.shortcut(), Shortcut::Off);
}

#[test]
fn signing_out_takes_the_fingerprint_along() {
    let Some(server) = Server::start() else {
        return;
    };
    let folder = tempfile::tempdir().unwrap();
    let finger = Arc::new(Finger::default());
    let desktop = Desktop::start(folder.path(), &finger);
    desktop.register(&server, EMAIL);
    desktop.turn_on(None, None).unwrap();
    let other = OtherDevice::sign_in(&server);
    let nothing = serde_json::json!({});
    let devices = server.send("GET", "account/devices", Some(&other.token), &nothing);
    let devices = devices["devices"].as_array().unwrap();
    let ours = devices.iter().find(|it| it["current"] == false).unwrap();
    let path = format!("account/devices/{}", ours["id"].as_str().unwrap());
    server.send("DELETE", &path, Some(&other.token), &nothing);
    assert_eq!(desktop.ask(Sync), Err(ServiceError::SignedOut));
    wait_for(&finger, 0);
    assert_eq!(desktop.touch(None), Err(ServiceError::SignInNeeded));
    let saved = std::fs::read_to_string(folder.path().join("biometrics.json")).unwrap();
    assert!(!saved.contains("sealed"));
}
