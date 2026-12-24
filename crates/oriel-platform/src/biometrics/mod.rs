//! Keeps one key that the system gives back only after it has recognized the user. The answer
//! "it is them" alone is worth nothing: without the key, nothing opens.

#[cfg(target_os = "linux")]
mod linux;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use zeroize::Zeroizing;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    Ready,
    /// The reader knows no finger of this user.
    NotEnrolled,
    NoReader,
    /// The file that describes the question to the system is missing or not in force.
    NotInstalled,
    /// Nothing on this computer keeps keys.
    NoKeyring,
    /// This version cannot do it on this system.
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BiometricError {
    #[error("cancelled")]
    Cancelled,
    #[error("not recognized")]
    Failed,
    #[error("not available")]
    Unavailable,
    #[error("the key is gone")]
    Gone,
}

pub type Answer<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait BiometricVault: Send + Sync {
    fn availability(&self) -> Answer<'_, Availability>;
    /// Whether other programs of the same user could get at the key, too.
    fn is_weak(&self) -> bool;
    /// Asks for the user, then keeps the key. The system shows its own window meanwhile.
    fn store<'a>(&'a self, id: &'a str, key: &'a [u8]) -> Answer<'a, Result<(), BiometricError>>;
    /// Asks for the user, then gives the key.
    fn release<'a>(&'a self, id: &'a str)
    -> Answer<'a, Result<Zeroizing<Vec<u8>>, BiometricError>>;
    /// Without asking.
    fn remove<'a>(&'a self, id: &'a str) -> Answer<'a, Result<(), BiometricError>>;
    /// Closes the window of the system, if it is open.
    fn cancel(&self) -> Answer<'_, ()>;
}

/// What this system has.
#[must_use]
pub fn biometrics() -> Arc<dyn BiometricVault> {
    #[cfg(target_os = "linux")]
    return Arc::new(linux::Linux::default());
    #[cfg(not(target_os = "linux"))]
    Arc::new(Nothing)
}

/// For systems that this version does not know how to ask.
pub struct Nothing;

impl BiometricVault for Nothing {
    fn availability(&self) -> Answer<'_, Availability> {
        Box::pin(async { Availability::Unsupported })
    }
    fn is_weak(&self) -> bool {
        false
    }
    fn store<'a>(&'a self, _: &'a str, _: &'a [u8]) -> Answer<'a, Result<(), BiometricError>> {
        Box::pin(async { Err(BiometricError::Unavailable) })
    }
    fn release<'a>(&'a self, _: &'a str) -> Answer<'a, Result<Zeroizing<Vec<u8>>, BiometricError>> {
        Box::pin(async { Err(BiometricError::Unavailable) })
    }
    fn remove<'a>(&'a self, _: &'a str) -> Answer<'a, Result<(), BiometricError>> {
        Box::pin(async { Ok(()) })
    }
    fn cancel(&self) -> Answer<'_, ()> {
        Box::pin(async {})
    }
}
