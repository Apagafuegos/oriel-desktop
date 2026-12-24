//! What differs between Linux, macOS and Windows.

mod biometrics;
mod clipboard;
mod hardening;
mod language;

use std::path::PathBuf;

pub use biometrics::{Answer, Availability, BiometricError, BiometricVault, Nothing, biometrics};
pub use clipboard::{Cleared, Clipboard, ClipboardError};
pub use hardening::harden;
pub use language::language;

/// Where the app keeps its files. `ORIEL_DATA_DIR` moves it, for a second account or a test.
#[must_use]
pub fn data_folder() -> Option<PathBuf> {
    match std::env::var_os("ORIEL_DATA_DIR") {
        Some(folder) if !folder.is_empty() => Some(folder.into()),
        _ => dirs::data_local_dir().map(|it| it.join("oriel")),
    }
}
