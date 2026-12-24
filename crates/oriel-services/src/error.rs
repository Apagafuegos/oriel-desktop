use oriel_platform::BiometricError;
use oriel_store::StoreError;

/// Why something did not work, as far as the user can do something about it. Never says anything
/// about the content of the vault.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ServiceError {
    #[error("not a server address")]
    InvalidServer,
    #[error("the connection to this server would not be encrypted")]
    InsecureServer,
    #[error("wrong password or code")]
    AuthenticationFailed,
    /// Milliseconds since 1970, or `None` if the server refused.
    #[error("too many attempts")]
    TooManyAttempts { retry_at: Option<i64> },
    #[error("sign in again")]
    SignInNeeded,
    /// Somebody has signed out this device on another one.
    #[error("this device was signed out")]
    SignedOut,
    #[error("the password is too easy to guess")]
    WeakPassword,
    #[error("the account exists already")]
    AccountExists,
    #[error("the server does not accept new accounts")]
    RegistrationClosed,
    #[error("the server cannot be reached")]
    Offline,
    #[error("the server gave an unexpected answer")]
    Server,
    #[error("the vault is locked")]
    VaultLocked,
    #[error("the item does not exist")]
    NotFound,
    /// The item asks for the master password first.
    #[error("confirmation needed")]
    ConfirmationNeeded,
    /// The system did not recognize the user.
    #[error("not recognized")]
    NotRecognized,
    #[error("cancelled")]
    Cancelled,
    /// The system cannot ask for a fingerprint right now, or no longer has the key.
    #[error("no fingerprint right now")]
    NoBiometrics,
    /// Only the master password works now.
    #[error("password needed")]
    PasswordNeeded,
    #[error("the item is damaged")]
    Damaged,
    #[error("the file system refused")]
    Storage,
    #[error("another process uses the folder")]
    AlreadyRunning,
    #[error("the application is closing")]
    Stopped,
}

impl From<BiometricError> for ServiceError {
    fn from(error: BiometricError) -> Self {
        match error {
            BiometricError::Cancelled => Self::Cancelled,
            BiometricError::Failed => Self::NotRecognized,
            BiometricError::Unavailable | BiometricError::Gone => Self::NoBiometrics,
        }
    }
}

impl From<StoreError> for ServiceError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::StoreLocked => Self::VaultLocked,
            _ => Self::Storage,
        }
    }
}
