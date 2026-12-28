//! That it is really the user, and not a program that clicks for them.

use oriel_platform::BiometricVault;
use tokio::sync::Mutex;

use crate::account::Accounts;
use crate::files::Files;
use crate::vault::Vault;
use crate::{Secret, ServiceError};

/// What the interface has to show for a question that only the user may answer.
pub enum Proof {
    /// The user has opened the vault for this question just now.
    Unlocked,
    Password(Secret),
    Fingerprint {
        pin: Option<Secret>,
    },
}

/// The user has just proved who they are. Only [`Prover::prove`] makes one, so whatever asks for
/// it cannot happen without the password or the fingerprint.
#[must_use]
pub struct Proven {
    by_password: bool,
    /// Of the vault, from before the proof.
    epoch: u64,
}

impl Proven {
    pub const fn is_by_password(&self) -> bool {
        self.by_password
    }

    /// Whether the vault is still the one that was open before the proof.
    pub fn is_current(&self, vault: &Vault) -> bool {
        self.epoch == vault.epoch() && vault.is_open()
    }

    #[cfg(test)]
    pub fn for_tests(vault: &Vault, by_password: bool) -> Self {
        Self {
            by_password,
            epoch: vault.epoch(),
        }
    }
}

/// Whatever is needed to check a [`Proof`].
pub struct Prover<'a> {
    pub accounts: &'a Mutex<Accounts>,
    pub asking: &'a Mutex<()>,
    pub biometrics: &'a dyn BiometricVault,
    pub files: &'a Files,
    pub vault: &'a Vault,
}

impl Prover<'_> {
    /// Fails with [`ServiceError::ConfirmationNeeded`] for [`Proof::Unlocked`], which proves
    /// nothing about this moment.
    pub async fn prove(&self, proof: Proof) -> Result<Proven, ServiceError> {
        let epoch = self.vault.epoch();
        let by_password = match proof {
            Proof::Unlocked => return Err(ServiceError::ConfirmationNeeded),
            Proof::Password(password) => {
                self.accounts.lock().await.check(&password).await?;
                true
            }
            Proof::Fingerprint { pin } => {
                let _turn = self
                    .asking
                    .try_lock()
                    .map_err(|_| ServiceError::Cancelled)?;
                let id = Accounts::biometric_key(self.files)?;
                let answer = self.biometrics.release(&id.to_string()).await;
                let accounts = self.accounts.lock().await;
                accounts.biometrics_answered(id, answer, pin).await?;
                false
            }
        };
        Ok(Proven { by_password, epoch })
    }
}
