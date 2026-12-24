//! polkit asks for the user, and the Secret Service keeps the key.
//!
//! polkit only answers yes or no, and does not protect the key itself. Another program of the same
//! user can read an open keyring. The setup screen says so.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use oo7::dbus::{Collection, Item, Service};
use zbus::{Connection, OwnedObjectPath, Variant};
use zeroize::Zeroizing;

use super::{Answer, Availability, BiometricError, BiometricVault};

/// Described in `packaging/linux/com.oriel.desktop.policy`.
const ACTION: &str = "com.oriel.desktop.unlock";
const LABEL: &str = "Oriel";

const MAY_ASK: u32 = 1;

/// As polkit sends it: allowed, somebody would have to be asked first, and details.
type Authorization = (bool, bool, HashMap<String, String>);
/// Everything that polkit says about an action. The first one is its name.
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

#[derive(Default)]
pub struct Linux {
    /// The question that is on the screen, with the connection that has asked it.
    asking: Mutex<Option<(Connection, String)>>,
    asked: AtomicU64,
}

async fn polkit(system: &Connection) -> zbus::Result<zbus::Proxy<'static>> {
    zbus::Proxy::new(
        system,
        "org.freedesktop.PolicyKit1",
        "/org/freedesktop/PolicyKit1/Authority",
        "org.freedesktop.PolicyKit1.Authority",
    )
    .await
}

async fn check(system: &Connection, flags: u32, question: &str) -> zbus::Result<Authorization> {
    // The bus knows which process is behind the name. A process number could be reused.
    let name = system.unique_name().map(ToString::to_string);
    let name = name.unwrap_or_default();
    let subject = (
        "system-bus-name",
        HashMap::from([("name", Variant::from(name))]),
    );
    let details: HashMap<&str, &str> = HashMap::new();
    let body = (subject, ACTION, details, flags, question);
    polkit(system)
        .await?
        .call("CheckAuthorization", &body)
        .await
}

/// Whether polkit knows the action and asks a person about it. Some computers allow everything to
/// some users without asking, and then an answer would mean nothing.
async fn is_asked(system: &Connection) -> zbus::Result<bool> {
    let actions: Vec<Action> = polkit(system)
        .await?
        .call("EnumerateActions", &("",))
        .await?;
    if !actions.iter().any(|it| it.0 == ACTION) {
        return Ok(false);
    }
    // It also says no without asking, as to somebody who is not at the screen.
    let (is_allowed, would_ask, _) = check(system, 0, "").await?;
    Ok(!is_allowed && would_ask)
}

enum Fingers {
    Some,
    None,
    NoReader,
}

async fn fingers(system: &Connection) -> Fingers {
    let name = "net.reactivated.Fprint";
    let find = async {
        let path = "/net/reactivated/Fprint/Manager";
        let manager =
            zbus::Proxy::new(system, name, path, "net.reactivated.Fprint.Manager").await?;
        let device: OwnedObjectPath = manager.call("GetDefaultDevice", &()).await?;
        zbus::Proxy::new(system, name, device, "net.reactivated.Fprint.Device").await
    };
    let device: zbus::Result<zbus::Proxy<'_>> = find.await;
    let Ok(device) = device else {
        return Fingers::NoReader;
    };
    // The empty name stands for whoever asks.
    let enrolled: zbus::Result<Vec<String>> = device.call("ListEnrolledFingers", &("",)).await;
    if enrolled.is_ok_and(|it| !it.is_empty()) {
        Fingers::Some
    } else {
        Fingers::None
    }
}

fn unavailable<E>(_: E) -> BiometricError {
    BiometricError::Unavailable
}

fn keyring_error(error: oo7::dbus::Error) -> BiometricError {
    match error {
        oo7::dbus::Error::Dismissed => BiometricError::Cancelled,
        _ => BiometricError::Unavailable,
    }
}

async fn keyring() -> Result<Collection, BiometricError> {
    let service = Service::encrypted().await.map_err(keyring_error)?;
    let keyring = service.default_collection().await.map_err(keyring_error)?;
    if keyring.is_locked().await.map_err(keyring_error)? {
        keyring.unlock(None).await.map_err(keyring_error)?;
    }
    Ok(keyring)
}

fn attributes(id: &str) -> HashMap<&str, &str> {
    HashMap::from([("application", "com.oriel.desktop"), ("key", id)])
}

async fn find(keyring: &Collection, id: &str) -> Result<Vec<Item>, BiometricError> {
    keyring
        .search_items(&attributes(id))
        .await
        .map_err(keyring_error)
}

impl Linux {
    /// Lets polkit ask for the user.
    async fn ask(&self) -> Result<(), BiometricError> {
        let system = Connection::system().await.map_err(unavailable)?;
        if !is_asked(&system).await.map_err(unavailable)? {
            return Err(BiometricError::Unavailable);
        }
        let question = format!("oriel-{}", self.asked.fetch_add(1, Ordering::SeqCst));
        self.set_asking(Some((system.clone(), question.clone())));
        let answer = check(&system, MAY_ASK, &question).await;
        self.set_asking(None);
        match answer {
            Ok((true, _, _)) => Ok(()),
            // There is nobody who could show the question.
            Ok((false, true, _)) => Err(BiometricError::Unavailable),
            Ok((false, false, details)) if details.contains_key("polkit.dismissed") => {
                Err(BiometricError::Cancelled)
            }
            Ok((false, false, _)) => Err(BiometricError::Failed),
            Err(zbus::Error::MethodError(name, _, _)) if name.as_str().ends_with(".Cancelled") => {
                Err(BiometricError::Cancelled)
            }
            Err(_) => Err(BiometricError::Unavailable),
        }
    }

    fn set_asking(&self, asking: Option<(Connection, String)>) {
        *self.asking.lock().unwrap_or_else(PoisonError::into_inner) = asking;
    }
}

impl BiometricVault for Linux {
    fn availability(&self) -> Answer<'_, Availability> {
        Box::pin(async {
            let Ok(system) = Connection::system().await else {
                return Availability::NoReader;
            };
            match fingers(&system).await {
                Fingers::NoReader => return Availability::NoReader,
                Fingers::None => return Availability::NotEnrolled,
                Fingers::Some => {}
            }
            if !is_asked(&system).await.unwrap_or(false) {
                return Availability::NotInstalled;
            }
            if Service::encrypted().await.is_err() {
                return Availability::NoKeyring;
            }
            Availability::Ready
        })
    }

    fn is_weak(&self) -> bool {
        true
    }

    fn store<'a>(&'a self, id: &'a str, key: &'a [u8]) -> Answer<'a, Result<(), BiometricError>> {
        Box::pin(async move {
            self.ask().await?;
            let secret = oo7::Secret::blob(key);
            let item = keyring()
                .await?
                .create_item(LABEL, &attributes(id), secret, true, None)
                .await
                .map_err(keyring_error)?;
            // Proves that it comes back, before anybody relies on it.
            let kept = item.secret().await.map_err(keyring_error)?;
            if kept.as_bytes() == key {
                Ok(())
            } else {
                Err(BiometricError::Unavailable)
            }
        })
    }

    fn release<'a>(
        &'a self,
        id: &'a str,
    ) -> Answer<'a, Result<Zeroizing<Vec<u8>>, BiometricError>> {
        Box::pin(async move {
            self.ask().await?;
            let items = find(&keyring().await?, id).await?;
            let item = items.first().ok_or(BiometricError::Gone)?;
            let secret = item.secret().await.map_err(keyring_error)?;
            Ok(Zeroizing::new(secret.as_bytes().to_vec()))
        })
    }

    fn remove<'a>(&'a self, id: &'a str) -> Answer<'a, Result<(), BiometricError>> {
        Box::pin(async move {
            for item in find(&keyring().await?, id).await? {
                item.delete(None).await.map_err(keyring_error)?;
            }
            Ok(())
        })
    }

    fn cancel(&self) -> Answer<'_, ()> {
        let asking = {
            let mut asking = self.asking.lock().unwrap_or_else(PoisonError::into_inner);
            asking.take()
        };
        Box::pin(async move {
            if let Some((system, question)) = asking
                && let Ok(polkit) = polkit(&system).await
            {
                // It may have been answered meanwhile.
                let _: zbus::Result<()> = polkit
                    .call("CancelCheckAuthorization", &(question.as_str(),))
                    .await;
            }
        })
    }
}
