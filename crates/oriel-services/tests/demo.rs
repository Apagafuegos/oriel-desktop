//! A server with a filled vault, to try the app or to take pictures of it:
//!
//! ```text
//! ORIEL_SERVER_BIN=… cargo test -p oriel-services --test demo -- --ignored --nocapture
//! ```
//!
//! Prints what to sign in with, and runs until it is stopped.

#![allow(clippy::unwrap_used, clippy::print_stdout)]

mod support;

use std::sync::Arc;

use oriel_platform::Nothing;
use oriel_services::bridge::ServiceRuntime;
use oriel_services::requests::Register;
use oriel_services::{Secret, Service};
use serde_json::{Value, json};
use support::{EMAIL, OtherDevice, PASSWORD, Server, id};

const SEED: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";

fn item(name: &str, data: &Value) -> Value {
    json!({
        "schema_version": 1, "item_version": 1, "created_at": 1_750_000_000_000_i64,
        "updated_at": 1_760_000_000_000_i64, "name": name, "data": data,
    })
}

fn login(name: &str, user: &str, host: &str) -> Value {
    item(
        name,
        &json!({ "login": {
            "username": user, "password": "vK7#mQ0lO1-Ibex-42",
            "uris": [{ "uri": format!("https://{host}") }],
        } }),
    )
}

fn with(mut item: Value, more: Value) -> Value {
    let more = more.as_object().unwrap().clone();
    item.as_object_mut().unwrap().extend(more);
    item
}

#[test]
#[ignore = "runs until it is stopped"]
fn demo() {
    let server = Server::start().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let runtime =
        ServiceRuntime::start(|events| Service::new(folder.path(), Arc::new(Nothing), events))
            .unwrap();
    let request = Register {
        server: server.url(),
        email: EMAIL.to_owned(),
        password: Secret::new(PASSWORD.to_owned()),
    };
    runtime.handle().call_blocking(request).unwrap();
    drop(runtime);
    let other = OtherDevice::sign_in(&server);
    let (family, work) = (id(), id());
    other.put_folder(&family, "Family");
    other.put_folder(&work, "Work");
    let mut items = vec![
        with(
            login("City Library", "jane.doe", "library.example"),
            json!({ "folder_id": family }),
        ),
        with(
            item(
                "Harbor Books",
                &json!({ "login": {
                    "username": "jane@example.com", "password": "vK7#mQ0lO1-Ibex-42", "totp": SEED,
                    "uris": [
                        { "uri": "https://harbor-books.example" },
                        { "uri": "https://account.harbor-books.example/sign-in" },
                    ],
                } }),
            ),
            json!({
                "favorite": true, "folder_id": family, "tags": ["shopping"],
                "notes": "Member since 2019.\nThe shop at the harbor gives 10 % off.",
                "fields": [
                    { "name": "Member number", "kind": "text", "value": "HB-204518" },
                    { "name": "Gift card PIN", "kind": "hidden", "value": "8841" },
                    { "name": "Newsletter", "kind": "boolean", "value": "false" },
                ],
            }),
        ),
        with(
            login("North Bank", "jdoe-4471", "north-bank.example"),
            json!({ "reprompt": true, "favorite": true }),
        ),
        with(
            login("Tram tickets", "jane@example.com", "tram.example"),
            json!({ "folder_id": work }),
        ),
        login("Weather station", "admin", "192.168.1.20:8080"),
        with(
            login("Old forum", "jane84", "forum.example"),
            json!({ "deleted_at": 1_760_000_000_000_i64 }),
        ),
        item(
            "Blue credit card",
            &json!({ "payment_card": {
                "cardholder_name": "Jane Doe", "brand": "Visa", "number": "4111111111111111",
                "exp_month": "04", "exp_year": "2029", "security_code": "123",
            } }),
        ),
        item(
            "Jane Doe",
            &json!({ "identity": {
                "first_name": "Jane", "last_name": "Doe", "email": "jane@example.com",
                "phone": "+1 555 0100", "address1": "12 Quay Street", "city": "Harbor Town",
                "postal_code": "01234", "country": "US", "passport_number": "X1234567",
            } }),
        ),
        with(
            item("Alarm at the office", &json!({ "secure_note": {} })),
            json!({ "folder_id": work, "notes": "Code 4711, then the hash key.\nTurn left." }),
        ),
        with(
            item(
                "Build server",
                &json!({ "ssh_key": {
                    "algorithm": "ed25519",
                    "private_key": "-----BEGIN OPENSSH PRIVATE KEY-----\nZXhhbXBsZQ==\n-----END OPENSSH PRIVATE KEY-----",
                    "public_key": "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIExampleExampleExampleExampleExample jane@laptop",
                    "fingerprint": "SHA256:4m0d1Example7hQ2Example9sExampleExampleKkE",
                } }),
            ),
            json!({ "folder_id": work }),
        ),
        item(
            "Map service",
            &json!({ "api_key": {
                "service": "Maps", "key": "mk_live_0O1lI", "secret": "sk_live_example",
                "endpoint": "https://api.maps.example/v2", "bound_domains": ["maps.example"],
            } }),
        ),
    ];
    for (name, user, host, more) in [
        (
            "GitHub",
            "jane84",
            "github.com",
            json!({ "folder_id": work, "tags": ["dev", "work"], "favorite": true }),
        ),
        (
            "GitLab",
            "jane84",
            "gitlab.com",
            json!({ "folder_id": work, "tags": ["dev"] }),
        ),
        (
            "Netflix",
            "jane@example.com",
            "netflix.com",
            json!({ "folder_id": family, "tags": ["streaming", "shared"] }),
        ),
        (
            "Spotify",
            "jane@example.com",
            "open.spotify.com",
            json!({ "tags": ["streaming"] }),
        ),
        (
            "PayPal",
            "jane@example.com",
            "paypal.com",
            json!({ "tags": ["money"] }),
        ),
        (
            "Amazon",
            "jane@example.com",
            "amazon.com",
            json!({ "tags": ["Imported September 29 2025 23:50:24"] }),
        ),
        ("Discord", "jane84", "discord.com", json!({})),
        ("Reddit", "jane84", "reddit.com", json!({})),
        (
            "Airbnb",
            "jane@example.com",
            "airbnb.com",
            json!({ "folder_id": family, "tags": ["travel"] }),
        ),
        (
            "Booking.com",
            "jane@example.com",
            "booking.com",
            json!({
                "folder_id": family,
                "tags": ["Imported September 29 2025 23:50:24", "travel", "shared"],
            }),
        ),
        (
            "Figma",
            "jane@example.com",
            "figma.com",
            json!({ "folder_id": work, "tags": ["work"] }),
        ),
    ] {
        items.push(with(login(name, user, host), more));
    }
    let many = std::env::var("ORIEL_DEMO_ITEMS")
        .ok()
        .and_then(|it| it.parse().ok());
    for at in 0..many.unwrap_or(0) {
        let name = ["Garden shop", "Train club", "Photo prints", "Bike rental"][at % 4];
        let host = format!("shop{at}.example");
        items.push(login(
            &format!("{name} {}", at + 1),
            "jane@example.com",
            &host,
        ));
    }
    for item in &items {
        other.put_item(&id(), 0, item);
    }
    println!("{} {EMAIL} {PASSWORD}", server.url());
    loop {
        std::thread::park();
    }
}
