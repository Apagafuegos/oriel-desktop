//! Opens the vault with what the system knows about the user, such as a fingerprint.
//!
//! The key of the vault is encrypted in a file here. The key to that is with the system, which
//! gives it back only after it has recognized the user. Neither is worth anything alone. A PIN, if
//! the user wants one, encrypts the key of the vault once more.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use oriel_crypto::{DeviceUnlockRecord, KdfParams, MasterPassword, UserKey, WrappingKey};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::files::Files;
use crate::records::Record;
use crate::{ServiceError, now_ms};

const FILE: &str = "biometrics.json";
/// The master password is needed at least this often, so that nobody forgets it.
const VALID_FOR_MS: i64 = 14 * 24 * 60 * 60 * 1000;
/// In a row. Then the master password is needed.
const MAX_FAILURES: u32 = 5;
pub const MIN_PIN: usize = 6;

/// How the locked vault can be opened, besides the master password.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shortcut {
    Off,
    On {
        has_pin: bool,
    },
    /// It works again after the master password.
    Paused,
}

/// All changes happen while [`Accounts`](crate::account::Accounts) is held.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Saved {
    v: u32,
    /// The user has answered whether they want this.
    #[serde(default)]
    pub was_offered: bool,
    #[serde(default)]
    pub key: Option<SavedKey>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct SavedKey {
    /// The name of the key that the system keeps.
    pub id: Uuid,
    pub user_id: Uuid,
    sealed: String,
    pub has_pin: bool,
    /// When the user last entered the master password.
    password_at: i64,
    failures: u32,
}

impl Saved {
    pub fn read(files: &Files) -> Self {
        files.read(FILE).unwrap_or_default()
    }

    pub fn write(&self, files: &Files) -> Result<(), ServiceError> {
        files.write(
            FILE,
            &Self {
                v: 1,
                ..self.clone()
            },
        )
    }

    pub fn shortcut(&self, user_id: Uuid) -> Shortcut {
        match self.key.as_ref().filter(|it| it.user_id == user_id) {
            None => Shortcut::Off,
            Some(key) if key.is_paused(now_ms()) => Shortcut::Paused,
            Some(key) => Shortcut::On {
                has_pin: key.has_pin,
            },
        }
    }
}

impl SavedKey {
    pub fn seal(
        user_id: Uuid,
        user_key: &UserKey,
        with: &WrappingKey,
        id: Uuid,
        pin: Option<&str>,
    ) -> Result<Self, ServiceError> {
        let user = user_id.to_string();
        let sealed = match pin {
            None => record(&user, &id.to_string()).seal(with, user_key.expose())?,
            Some(pin) => {
                let pin = MasterPassword::new(pin).map_err(|_| ServiceError::WeakPassword)?;
                let params = KdfParams::default_profile();
                let inner = DeviceUnlockRecord::seal(&pin, params, &user, &pin_name(id), user_key)
                    .map_err(|_| ServiceError::Damaged)?;
                record(&user, &id.to_string()).seal(with, &inner.to_bytes())?
            }
        };
        Ok(Self {
            id,
            user_id,
            sealed: STANDARD.encode(sealed),
            has_pin: pin.is_some(),
            password_at: now_ms(),
            failures: 0,
        })
    }

    pub fn open(&self, with: &WrappingKey, pin: Option<&str>) -> Result<UserKey, ServiceError> {
        let user = self.user_id.to_string();
        let sealed = STANDARD
            .decode(&self.sealed)
            .map_err(|_| ServiceError::Storage)?;
        let inner = record(&user, &self.id.to_string()).open(with, &sealed)?;
        if !self.has_pin {
            return UserKey::try_from_slice(inner.expose()).map_err(|_| ServiceError::Damaged);
        }
        let wrong = |_| ServiceError::AuthenticationFailed;
        let pin = MasterPassword::new(pin.unwrap_or_default()).map_err(wrong)?;
        DeviceUnlockRecord::from_bytes(inner.expose())
            .map_err(|_| ServiceError::Damaged)?
            .open(&pin, &user, &pin_name(self.id))
            .map_err(wrong)
    }

    const fn is_paused(&self, now: i64) -> bool {
        // A clock that was set back must not make the time longer.
        self.failures >= MAX_FAILURES
            || now < self.password_at
            || now - self.password_at >= VALID_FOR_MS
    }

    pub const fn count_failure(&mut self) {
        self.failures = self.failures.saturating_add(1);
    }

    pub const fn forgive(&mut self) {
        self.failures = 0;
    }

    /// After the master password.
    pub fn renew(&mut self) {
        self.failures = 0;
        self.password_at = now_ms();
    }
}

const fn record<'a>(user_id: &'a str, id: &'a str) -> Record<'a> {
    Record {
        user_id,
        id,
        path: "desktop-biometrics",
    }
}

fn pin_name(id: Uuid) -> String {
    format!("pin/{id}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(pin: Option<&str>) -> (UserKey, WrappingKey, SavedKey) {
        let (user_key, with) = (UserKey::random().unwrap(), WrappingKey::random().unwrap());
        let key = SavedKey::seal(Uuid::new_v4(), &user_key, &with, Uuid::new_v4(), pin).unwrap();
        (user_key, with, key)
    }

    #[test]
    fn needs_the_key_of_the_system() {
        let (user_key, with, key) = saved(None);
        assert!(key.open(&with, None).unwrap() == user_key);
        assert!(key.open(&WrappingKey::random().unwrap(), None).is_err());
        // Nor does it open under another name, or for another user.
        for other in [
            SavedKey {
                id: Uuid::new_v4(),
                ..key.clone()
            },
            SavedKey {
                user_id: Uuid::new_v4(),
                ..key.clone()
            },
            SavedKey {
                has_pin: true,
                ..key.clone()
            },
        ] {
            assert!(other.open(&with, Some("482915")).is_err());
        }
    }

    #[test]
    fn needs_the_pin_as_well() {
        let (user_key, with, key) = saved(Some("482915"));
        assert!(key.open(&with, Some("482915")).unwrap() == user_key);
        for wrong in [None, Some(""), Some("482916")] {
            let error = key.open(&with, wrong).err();
            assert_eq!(error, Some(ServiceError::AuthenticationFailed));
        }
        assert!(
            SavedKey {
                has_pin: false,
                ..key
            }
            .open(&with, None)
            .is_err()
        );
    }

    #[test]
    fn pauses_after_failures_and_after_two_weeks() {
        let (_, _, mut key) = saved(None);
        let start = key.password_at;
        assert!(!key.is_paused(start));
        assert!(!key.is_paused(start + VALID_FOR_MS - 1));
        assert!(key.is_paused(start + VALID_FOR_MS));
        assert!(key.is_paused(start - 1));
        for _ in 0..4 {
            key.count_failure();
        }
        assert!(!key.is_paused(start));
        key.count_failure();
        assert!(key.is_paused(start));
        key.renew();
        assert!(!key.is_paused(now_ms()));
    }
}
