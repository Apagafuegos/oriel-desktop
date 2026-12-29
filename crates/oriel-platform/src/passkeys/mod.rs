//! Oriel as a place for passkeys that the system offers itself, next to its own. So far only
//! Windows 11 has that here. The system says which site or app asks, and a [`PasskeyDesk`] decides
//! together with the user.

#[cfg(windows)]
#[allow(unsafe_code)]
mod api;
#[cfg(any(windows, test))]
mod info;
#[cfg(windows)]
#[allow(unsafe_code)]
mod windows;

use std::sync::Arc;

/// Names a request until it is over.
pub type RequestId = u128;

/// A site or an app wants to save a new passkey.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPasskey {
    /// The relying party ID.
    pub site: String,
    pub site_name: Option<String>,
    pub user_id: Vec<u8>,
    pub user_name: Option<String>,
    pub user_display_name: Option<String>,
    /// COSE numbers, the best first.
    pub algorithms: Vec<i64>,
    /// Passkeys that the account has already.
    pub known: Vec<Vec<u8>>,
    pub client_data_hash: [u8; 32],
    pub needs_verification: bool,
}

/// A site or an app wants the user to sign in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasskeySignIn {
    /// The relying party ID.
    pub site: String,
    /// The passkeys that it accepts. Any of its own if there are none.
    pub allowed: Vec<Vec<u8>>,
    pub client_data_hash: [u8; 32],
    pub needs_verification: bool,
}

/// What the site gets for a sign-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signed {
    pub passkey_id: Vec<u8>,
    pub user_id: Vec<u8>,
    pub authenticator_data: Vec<u8>,
    pub signature: Vec<u8>,
}

/// Why the site gets nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The user said no, or the system has given up.
    Cancelled,
    /// The account has a passkey here already.
    Exists,
    NotFound,
    /// Oriel cannot do what the site wants.
    Unsupported,
    /// Oriel is still busy with another request.
    Busy,
    Failed,
}

/// Lets the system verify the user for one request, with a face, a finger or a PIN.
pub trait UserCheck: Send + Sync {
    /// Waits for the user. `user_name` is that of the passkey.
    fn verify(&self, user_name: &str) -> Result<(), Refusal>;
}

/// Decides about the requests. Every call has a thread of its own and waits for the user.
pub trait PasskeyDesk: Send + Sync {
    /// Returns the authenticator data, after the passkey is stored.
    fn create(
        &self,
        id: RequestId,
        wanted: NewPasskey,
        check: Arc<dyn UserCheck>,
    ) -> Result<Vec<u8>, Refusal>;
    fn sign_in(
        &self,
        id: RequestId,
        wanted: PasskeySignIn,
        check: Arc<dyn UserCheck>,
    ) -> Result<Signed, Refusal>;
    /// The system no longer waits for this request.
    fn cancel(&self, id: RequestId);
    fn is_locked(&self) -> bool;
}

/// What the system shows before it asks Oriel. Not secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownPasskey {
    pub id: Vec<u8>,
    pub site: String,
    pub site_name: String,
    pub user_id: Vec<u8>,
    pub user_name: String,
    pub user_display_name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderState {
    /// The system has nothing like it, or Oriel was not installed in the way that this needs.
    Unsupported,
    /// The system does not know Oriel.
    Unknown,
    /// The user still has to allow it in the settings of the system.
    Off,
    On,
}

/// With the code of the system, or 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the system refused ({0:#010x})")]
pub struct ProviderError(pub i32);

/// The part of the system that offers places for passkeys.
pub trait PasskeyProvider: Send + Sync {
    fn state(&self) -> ProviderState;
    /// Takes requests from now on. Only once.
    fn serve(&self, desk: Arc<dyn PasskeyDesk>) -> Result<(), ProviderError>;
    /// Lets the system offer Oriel. `model` is the AAGUID that sites see.
    fn add(&self, model: &[u8; 16]) -> Result<(), ProviderError>;
    /// The system also forgets what it can show.
    fn remove(&self) -> Result<(), ProviderError>;
    /// Replaces what the system can show.
    fn show(&self, passkeys: &[ShownPasskey]) -> Result<(), ProviderError>;
    /// Opens the page where the user allows it.
    fn open_settings(&self);
}

/// For systems without it, and for tests.
pub struct NoProvider;

impl PasskeyProvider for NoProvider {
    fn state(&self) -> ProviderState {
        ProviderState::Unsupported
    }
    fn serve(&self, _: Arc<dyn PasskeyDesk>) -> Result<(), ProviderError> {
        Err(ProviderError(0))
    }
    fn add(&self, _: &[u8; 16]) -> Result<(), ProviderError> {
        Err(ProviderError(0))
    }
    fn remove(&self) -> Result<(), ProviderError> {
        Err(ProviderError(0))
    }
    fn show(&self, _: &[ShownPasskey]) -> Result<(), ProviderError> {
        Err(ProviderError(0))
    }
    fn open_settings(&self) {}
}

/// That of this system.
#[must_use]
pub fn passkey_provider() -> Arc<dyn PasskeyProvider> {
    #[cfg(windows)]
    if let Some(provider) = windows::WindowsPasskeys::new() {
        return Arc::new(provider);
    }
    Arc::new(NoProvider)
}
