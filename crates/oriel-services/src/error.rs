use oriel_client::{FileError, SyncError, VaultError};
use oriel_platform::BiometricError;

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
    /// It was exported with a password.
    #[error("the file needs its password")]
    FilePasswordNeeded,
    #[error("wrong password of the file")]
    WrongFilePassword,
    /// Only the account that made the file can open it.
    #[error("the file belongs to another account")]
    FileOfOtherAccount,
    #[error("not a file that can be imported")]
    UnknownFile,
}

impl From<FileError> for ServiceError {
    fn from(error: FileError) -> Self {
        match error {
            FileError::PasswordNeeded => Self::FilePasswordNeeded,
            FileError::WrongPassword => Self::WrongFilePassword,
            FileError::OtherAccount => Self::FileOfOtherAccount,
            FileError::Unknown => Self::UnknownFile,
            FileError::Vault(error) => error.into(),
        }
    }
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

impl From<VaultError> for ServiceError {
    fn from(error: VaultError) -> Self {
        match error {
            VaultError::NotFound => Self::NotFound,
            VaultError::ConfirmationNeeded => Self::ConfirmationNeeded,
            VaultError::Malformed | VaultError::Passkey => Self::Damaged,
            VaultError::Storage => Self::Storage,
        }
    }
}

impl From<SyncError> for ServiceError {
    fn from(error: SyncError) -> Self {
        match error {
            SyncError::Vault(error) => error.into(),
            SyncError::Server(0) => Self::Offline,
            SyncError::Server(401) => Self::AuthenticationFailed,
            SyncError::Server(429) => Self::TooManyAttempts { retry_at: None },
            SyncError::Server(_) => Self::Server,
        }
    }
}
