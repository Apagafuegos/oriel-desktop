//! The fingerprint of Linux on a bus of its own: a real keyring, and stand-ins for polkit and the
//! reader that answer as they are told.

#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used)]

use std::collections::HashMap;
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use oriel_platform::{Availability, BiometricError, BiometricVault, biometrics};
use zbus::{OwnedObjectPath, OwnedVariant, fdo};

const INSIDE: &str = "ORIEL_TEST_BUS";

#[derive(Clone, Copy, PartialEq)]
enum User {
    Recognized,
    Unknown,
    Cancels,
    /// Looks at the question for ever.
    Waits,
    /// Nobody can show the question.
    Absent,
    /// Is not at the screen, so the answer is no without a question.
    Remote,
    /// An administrator allows everything without asking.
    NeverAsked,
}

struct World {
    user: User,
    has_policy: bool,
    fingers: Option<Vec<String>>,
}
type Shared = Arc<Mutex<World>>;

struct Polkit(Shared, Arc<tokio::sync::Notify>);

type Action = (
    String,
    String,
    String,
    String,
    String,
    String,
    u32,
    u32,
    u32,
    HashMap<String, String>,
);

#[zbus::interface(name = "org.freedesktop.PolicyKit1.Authority")]
impl Polkit {
    fn enumerate_actions(&self, _locale: &str) -> Vec<Action> {
        let id = if self.0.lock().unwrap().has_policy {
            "com.oriel.desktop.unlock"
        } else {
            "com.example.other"
        };
        let text = String::new;
        let action = (
            id.into(),
            text(),
            text(),
            text(),
            text(),
            text(),
            0,
            0,
            3,
            HashMap::new(),
        );
        vec![action]
    }

    async fn check_authorization(
        &self,
        subject: (String, HashMap<String, OwnedVariant>),
        action: &str,
        _details: HashMap<String, String>,
        flags: u32,
        _question: &str,
    ) -> fdo::Result<(bool, bool, HashMap<String, String>)> {
        assert_eq!(subject.0, "system-bus-name");
        assert_eq!(action, "com.oriel.desktop.unlock");
        let nothing = HashMap::new();
        let user = self.0.lock().unwrap().user;
        if user == User::NeverAsked {
            return Ok((true, false, nothing));
        }
        if user == User::Remote {
            return Ok((false, false, nothing));
        }
        if flags == 0 {
            return Ok((false, true, nothing));
        }
        Ok(match user {
            User::Recognized | User::NeverAsked | User::Remote => (true, false, nothing),
            User::Unknown => (false, false, nothing),
            User::Absent => (false, true, nothing),
            User::Cancels => {
                let details = HashMap::from([("polkit.dismissed".into(), "true".into())]);
                (false, false, details)
            }
            User::Waits => {
                self.1.notified().await;
                (
                    false,
                    false,
                    HashMap::from([("polkit.dismissed".into(), "true".into())]),
                )
            }
        })
    }

    fn cancel_check_authorization(&self, _question: &str) {
        self.1.notify_one();
    }
}

struct Manager(Shared);
#[zbus::interface(name = "net.reactivated.Fprint.Manager")]
impl Manager {
    fn get_default_device(&self) -> fdo::Result<OwnedObjectPath> {
        if self.0.lock().unwrap().fingers.is_none() {
            return Err(fdo::Error::Failed("no device".into()));
        }
        Ok(OwnedObjectPath::try_from("/net/reactivated/Fprint/Device/0").unwrap())
    }
}
struct Device(Shared);
#[zbus::interface(name = "net.reactivated.Fprint.Device")]
impl Device {
    fn list_enrolled_fingers(&self, _user: &str) -> fdo::Result<Vec<String>> {
        let fingers = self.0.lock().unwrap().fingers.clone();
        let fingers = fingers.filter(|it| !it.is_empty());
        fingers.ok_or_else(|| fdo::Error::Failed("none".into()))
    }
}

/// Runs this same test again on a private bus, with a keyring that belongs to it.
#[test]
fn a_fingerprint_releases_the_key() {
    if std::env::var_os(INSIDE).is_some() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build();
        return runtime.unwrap().block_on(inside());
    }
    let has = |name: &str| Command::new(name).arg("--version").output().is_ok();
    if !has("dbus-run-session") || !has("gnome-keyring-daemon") {
        assert!(std::env::var_os("CI").is_none(), "no keyring to test with");
        return;
    }
    let home = std::env::temp_dir().join(format!("oriel-keyring-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    // Both buses are the same one, so nothing here can reach the real ones.
    let script = r#"export DBUS_SYSTEM_BUS_ADDRESS="$DBUS_SESSION_BUS_ADDRESS"; exec "$0" "$@""#;
    let status = Command::new("dbus-run-session")
        .args(["--", "sh", "-c", script])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", "a_fingerprint_releases_the_key", "--nocapture"])
        .env(INSIDE, "1")
        .env("HOME", &home)
        .env("XDG_DATA_HOME", &home)
        .env("XDG_RUNTIME_DIR", &home)
        .status();
    std::fs::remove_dir_all(&home).unwrap();
    assert!(status.unwrap().success());
}

async fn inside() {
    let mut keyring = Command::new("gnome-keyring-daemon")
        .args(["--foreground", "--unlock", "--components=secrets"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    keyring.stdin.take().unwrap().write_all(b"keyring").unwrap();

    let (world, _services) = stand_in().await;
    let it = biometrics();
    for _ in 0..100 {
        if it.availability().await == Availability::Ready {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let set = |change: &dyn Fn(&mut World)| change(&mut world.lock().unwrap());
    assert_eq!(it.availability().await, Availability::Ready);
    set(&|it| it.fingers = Some(vec![]));
    assert_eq!(it.availability().await, Availability::NotEnrolled);
    set(&|it| it.fingers = None);
    assert_eq!(it.availability().await, Availability::NoReader);
    set(&|it| it.fingers = Some(vec!["left-thumb".into()]));
    set(&|it| it.has_policy = false);
    assert_eq!(it.availability().await, Availability::NotInstalled);
    set(&|it| it.has_policy = true);
    set(&|it| it.user = User::NeverAsked);
    assert_eq!(it.availability().await, Availability::NotInstalled);
    set(&|it| it.user = User::Recognized);

    it.store("one", b"first key").await.unwrap();
    it.store("two", b"second key").await.unwrap();
    assert_eq!(*it.release("one").await.unwrap(), b"first key");
    assert_eq!(*it.release("two").await.unwrap(), b"second key");

    for (user, error) in [
        (User::Unknown, BiometricError::Failed),
        (User::Cancels, BiometricError::Cancelled),
        (User::Absent, BiometricError::Unavailable),
        (User::NeverAsked, BiometricError::Unavailable),
        (User::Remote, BiometricError::Unavailable),
    ] {
        set(&|it| it.user = user);
        assert_eq!(it.release("one").await, Err(error));
        assert_eq!(it.store("three", b"x").await, Err(error));
    }

    set(&|it| it.user = User::Waits);
    let asking = {
        let it: Arc<dyn BiometricVault> = it.clone();
        tokio::spawn(async move { it.release("one").await })
    };
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!asking.is_finished());
    it.cancel().await;
    assert_eq!(asking.await.unwrap(), Err(BiometricError::Cancelled));

    set(&|it| it.user = User::Recognized);
    assert_eq!(it.release("three").await, Err(BiometricError::Gone));
    it.remove("one").await.unwrap();
    assert_eq!(it.release("one").await, Err(BiometricError::Gone));
    assert_eq!(*it.release("two").await.unwrap(), b"second key");
    keyring.kill().unwrap();
    keyring.wait().unwrap();
}

async fn stand_in() -> (Shared, zbus::Connection) {
    let world = Arc::new(Mutex::new(World {
        user: User::Recognized,
        has_policy: true,
        fingers: Some(vec!["right-index-finger".into()]),
    }));
    let cancel = Arc::new(tokio::sync::Notify::new());
    let services = zbus::connection::Builder::session()
        .serve_at(
            "/org/freedesktop/PolicyKit1/Authority",
            Polkit(world.clone(), cancel),
        )
        .serve_at("/net/reactivated/Fprint/Manager", Manager(world.clone()))
        .serve_at("/net/reactivated/Fprint/Device/0", Device(world.clone()))
        .name("org.freedesktop.PolicyKit1")
        .name("net.reactivated.Fprint")
        .build()
        .await
        .unwrap();
    (world, services)
}

/// To try the app by hand, on a bus that `dbus-run-session` has made. The file that
/// `ORIEL_TEST_ANSWER` names says what the user does: `yes`, `no` or `wait`.
#[test]
#[ignore = "runs until it is stopped"]
fn demo() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build();
    runtime.unwrap().block_on(async {
        let (world, _services) = stand_in().await;
        let file = std::env::var("ORIEL_TEST_ANSWER").unwrap();
        loop {
            let answer = std::fs::read_to_string(&file).unwrap_or_default();
            world.lock().unwrap().user = match answer.trim() {
                "no" => User::Unknown,
                "wait" => User::Waits,
                _ => User::Recognized,
            };
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    });
}
