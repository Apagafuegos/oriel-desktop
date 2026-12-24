//! The services against a real `oriel-server`.
//!
//! `ORIEL_SERVER_BIN` has to name its binary. Without it, these tests do nothing, except in CI,
//! where they fail.

#![allow(clippy::unwrap_used)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use oriel_crypto::{
    AccountWrap, CipherEnvelope, ClientLoginStarted, EnvelopeContext, HybridLoginConfirmed,
    HybridLoginResponse, KdfId, KdfParams, MasterPassword, UserKey,
};
use oriel_domain::totp::{parse_otp, totp_at};
use oriel_services::bridge::{ServiceHandle, ServiceRuntime};
use oriel_services::requests::{
    Confirm, GetCode, GetDetail, GetIndex, GetState, Lock, Register, Reveal, SecondFactor, SignIn,
    Sync, Unlock,
};
use oriel_services::{
    AccountState, Event, FieldValue, LockReason, Method, Secret, Service, ServiceError, SignInStep,
};
use serde_json::{Value, json};

const EMAIL: &str = "Jane@Example.com";
const PASSWORD: &str = "correct horse battery staple 42";
/// Is in every value of the test vault, so that a search of the disk finds what leaks.
const MARKER: &str = "MARKERMARKER";
/// Of RFC 6238, in base32.
const SEED: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";

struct Server {
    process: Child,
    port: u16,
    folder: tempfile::TempDir,
}

/// Asking the system for one could give two tests the same.
fn free_port() -> u16 {
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let first = 20_000 + u16::try_from(std::process::id() % 10_000).unwrap();
    loop {
        let port = first + NEXT.fetch_add(1, Ordering::SeqCst);
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

fn run_server(binary: &std::ffi::OsStr, folder: &Path, port: u16) -> Child {
    let mut process = Command::new(binary)
        .env("ORIEL_LISTEN_ADDR", format!("127.0.0.1:{port}"))
        .env("ORIEL_DATA_DIR", folder)
        .env(
            "ORIEL_DATABASE_URL",
            format!("sqlite://{}/server.db?mode=rwc", folder.display()),
        )
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    for _ in 0..200 {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return process;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = process.kill();
    panic!("the server did not start");
}

impl Server {
    fn start() -> Option<Self> {
        let Some(binary) = std::env::var_os("ORIEL_SERVER_BIN") else {
            assert!(
                std::env::var_os("CI").is_none(),
                "ORIEL_SERVER_BIN is not set"
            );
            return None;
        };
        let folder = tempfile::tempdir().unwrap();
        let port = free_port();
        Some(Self {
            process: run_server(&binary, folder.path(), port),
            port,
            folder,
        })
    }

    /// Starts again with the same data. It then no longer knows how often somebody has tried to
    /// sign in, of which it allows only a few a minute.
    fn restart(&mut self) {
        let binary = std::env::var_os("ORIEL_SERVER_BIN").unwrap();
        self.process.kill().unwrap();
        self.process.wait().unwrap();
        self.process = run_server(&binary, self.folder.path(), self.port);
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// One request, without any client of ours.
    fn send(&self, method: &str, path: &str, token: Option<&str>, body: &Value) -> Value {
        let body = body.to_string();
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        let token = token
            .map(|it| format!("authorization: Bearer {it}\r\n"))
            .unwrap_or_default();
        write!(
            stream,
            "{method} /api/v1/{path} HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\
             content-type: application/json\r\ncontent-length: {}\r\n{token}\r\n{body}",
            body.len(),
        )
        .unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("HTTP/1.1 2"), "{method} {path}: {answer}");
        serde_json::from_str(body).unwrap()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// Another client of the same account, such as the browser extension.
struct OtherDevice<'a> {
    server: &'a Server,
    user_id: String,
    user_key: UserKey,
    token: String,
}

fn bytes(value: &Value) -> Vec<u8> {
    STANDARD.decode(value.as_str().unwrap()).unwrap()
}

impl<'a> OtherDevice<'a> {
    fn sign_in(server: &'a Server) -> Self {
        let email = EMAIL.to_lowercase();
        let password = MasterPassword::new(PASSWORD).unwrap();
        let params = server.send("POST", "auth/kdf-params", None, &json!({ "email": email }));
        let params = KdfParams::from_bytes(&bytes(&params["kdf_params"])).unwrap();
        let (state, message) = ClientLoginStarted::start(&email, &password, params).unwrap();
        let body = json!({
            "email": email, "message": STANDARD.encode(message.to_bytes()),
            "device_id": uuid::Uuid::new_v4(), "device_name": "other", "device_platform": "test",
        });
        let reply = server.send("POST", "auth/login/start", None, &body);
        let response = HybridLoginResponse::from_bytes(&bytes(&reply["message"])).unwrap();
        let (state, message) = state.finish(&password, &response).unwrap();
        let body = json!({
            "login_id": reply["login_id"], "message": STANDARD.encode(message.to_bytes()),
        });
        let reply = server.send("POST", "auth/login/finish", None, &body);
        let confirmed = bytes(&reply["confirmed_message"]);
        let confirmed = HybridLoginConfirmed::from_bytes(&confirmed).unwrap();
        let (_, export_key) = state.confirm(&confirmed).unwrap().into_parts();
        let wrap = AccountWrap::from_bytes(&bytes(&reply["account_wrap"])).unwrap();
        Self {
            server,
            user_id: reply["user_id"].as_str().unwrap().to_owned(),
            user_key: wrap.open(&export_key, &email).unwrap(),
            token: reply["access_token"].as_str().unwrap().to_owned(),
        }
    }

    /// Returns the seed and a recovery code.
    fn turn_on_two_step(&self) -> (String, String) {
        let ask = |path: &str, body: &Value| {
            let path = format!("account/{path}");
            self.server.send("POST", &path, Some(&self.token), body)
        };
        let email = EMAIL.to_lowercase();
        let password = MasterPassword::new(PASSWORD).unwrap();
        let account = self
            .server
            .send("GET", "account", Some(&self.token), &json!({}));
        let params = KdfParams::from_bytes(&bytes(&account["kdf_params"])).unwrap();
        let (state, message) = ClientLoginStarted::start(&email, &password, params).unwrap();
        let message = STANDARD.encode(message.to_bytes());
        let reply = ask("reauth/start", &json!({ "message": message }));
        let response = HybridLoginResponse::from_bytes(&bytes(&reply["message"])).unwrap();
        let (_, message) = state.finish(&password, &response).unwrap();
        let message = STANDARD.encode(message.to_bytes());
        let body = json!({ "login_id": reply["login_id"], "message": message });
        let proof = ask("reauth/finish", &body)["proof"].clone();
        let seed = ask("mfa/totp/setup", &json!({ "proof": proof }))["secret"].clone();
        let seed = seed.as_str().unwrap().to_owned();
        let body = json!({ "proof": proof, "secret": seed, "code": code_of(&seed) });
        let codes = ask("mfa/totp/enable", &body);
        let code = codes["recovery_codes"][0].as_str().unwrap().to_owned();
        (seed, code)
    }

    fn seal(&self, id: &str, path: &str, json: &Value) -> String {
        let context = EnvelopeContext {
            tenant_id: &self.user_id,
            item_id: id,
            field_path: path,
        };
        let subkeys = self.user_key.derive_subkeys().unwrap();
        let key = subkeys.item_wrap_key().as_wrapping_key();
        let json = json.to_string();
        let envelope = CipherEnvelope::seal(key, KdfId::None, context, json.as_bytes()).unwrap();
        STANDARD.encode(envelope.to_bytes())
    }

    /// Returns the new revision.
    fn put(&self, kind: &str, id: &str, revision: u64, envelope: &str) -> u64 {
        let body = json!({
            "expected_revision": revision, "schema_version": 1, "envelope": envelope,
        });
        let reply = self.server.send(
            "PUT",
            &format!("vault/{kind}/{id}"),
            Some(&self.token),
            &body,
        );
        reply["revision_id"].as_u64().unwrap()
    }

    fn put_item(&self, id: &str, revision: u64, json: &Value) -> u64 {
        self.put("items", id, revision, &self.seal(id, "item", json))
    }

    fn put_folder(&self, id: &str, name: &str) {
        let json = json!({
            "schema_version": 1, "item_version": 1, "created_at": 1, "updated_at": 1, "name": name,
        });
        self.put("folders", id, 0, &self.seal(id, "folder", &json));
    }
}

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
        let runtime = ServiceRuntime::start(|events| Service::new(folder, events)).unwrap();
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
fn code_of(seed: &str) -> String {
    let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs();
    let code = totp_at(&parse_otp(seed).unwrap(), now).unwrap();
    code.code.expose().to_owned()
}
fn id() -> String {
    uuid::Uuid::new_v4().to_string()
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
