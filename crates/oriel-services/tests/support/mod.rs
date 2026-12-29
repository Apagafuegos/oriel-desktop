//! A real `oriel-server`, and another client of the same account.
//!
//! `ORIEL_SERVER_BIN` has to name the binary of the server. Without it, the tests do nothing,
//! except in CI, where they fail.

#![allow(dead_code)]

pub mod finger;
pub mod local;
pub mod system;

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use oriel_crypto::{
    AccountWrap, CipherEnvelope, ClientLoginStarted, EnvelopeContext, HybridLoginConfirmed,
    HybridLoginResponse, KdfId, KdfParams, MasterPassword, UserKey,
};
use oriel_domain::totp::{parse_otp, totp_at};
use serde_json::{Value, json};

pub const EMAIL: &str = "Jane@Example.com";
pub const PASSWORD: &str = "correct horse battery staple 42";

pub struct Server {
    process: Child,
    port: u16,
    folder: tempfile::TempDir,
}

/// Asking the system for one could give two tests the same.
pub fn free_port() -> u16 {
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let first = 20_000 + u16::try_from(std::process::id() % 10_000).unwrap();
    loop {
        let port = first + NEXT.fetch_add(1, Ordering::SeqCst);
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

pub fn run_server(binary: &std::ffi::OsStr, folder: &Path, port: u16) -> Child {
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
    let _ = process.wait();
    panic!("the server did not start");
}

impl Server {
    pub fn start() -> Option<Self> {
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
    pub fn restart(&mut self) {
        let binary = std::env::var_os("ORIEL_SERVER_BIN").unwrap();
        self.stop();
        self.process = run_server(&binary, self.folder.path(), self.port);
    }

    pub fn stop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// One request, without any client of ours.
    pub fn send(&self, method: &str, path: &str, token: Option<&str>, body: &Value) -> Value {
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
        self.stop();
    }
}

/// Another client of the same account, such as the browser extension.
pub struct OtherDevice<'a> {
    server: &'a Server,
    user_id: String,
    user_key: UserKey,
    pub token: String,
}

pub fn bytes(value: &Value) -> Vec<u8> {
    STANDARD.decode(value.as_str().unwrap()).unwrap()
}

impl<'a> OtherDevice<'a> {
    pub fn sign_in(server: &'a Server) -> Self {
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
    pub fn turn_on_two_step(&self) -> (String, String) {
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

    pub fn seal(&self, id: &str, path: &str, json: &Value) -> String {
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
    pub fn put(&self, kind: &str, id: &str, revision: u64, envelope: &str) -> u64 {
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

    pub fn put_item(&self, id: &str, revision: u64, json: &Value) -> u64 {
        self.put("items", id, revision, &self.seal(id, "item", json))
    }

    pub fn put_folder(&self, id: &str, name: &str) {
        let json = json!({
            "schema_version": 1, "item_version": 1, "created_at": 1, "updated_at": 1, "name": name,
        });
        self.put("folders", id, 0, &self.seal(id, "folder", &json));
    }
}

pub fn code_of(seed: &str) -> String {
    let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs();
    let code = totp_at(&parse_otp(seed).unwrap(), now).unwrap();
    code.code.expose().to_owned()
}
pub fn id() -> String {
    uuid::Uuid::new_v4().to_string()
}
