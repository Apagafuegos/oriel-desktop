//! What the interface can ask for about passkeys that the system wants.

use std::sync::Arc;

use oriel_platform::{ProviderState, RequestId};

use super::Service;
use crate::bridge::Request;
use crate::passkeys::PasskeyAsk;
use crate::{Secret, ServiceError};

/// Whether the system offers Oriel for passkeys.
pub struct GetPasskeys;
impl Request<Service> for GetPasskeys {
    type Reply = ProviderState;
    async fn run(self, it: Arc<Service>) -> Result<ProviderState, ServiceError> {
        let Some(passkeys) = it.passkeys.clone() else {
            return Ok(ProviderState::Unsupported);
        };
        tokio::task::spawn_blocking(move || passkeys.state())
            .await
            .map_err(|_| ServiceError::Stopped)
    }
}

/// Lets the system know Oriel, and opens its settings, where the user allows it.
pub struct TurnOnPasskeys;
impl Request<Service> for TurnOnPasskeys {
    type Reply = ();
    async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
        let passkeys = it.passkeys.clone().ok_or(ServiceError::NotFound)?;
        tokio::task::spawn_blocking(move || passkeys.turn_on())
            .await
            .map_err(|_| ServiceError::Stopped)?
    }
}

/// The system forgets Oriel, and which passkeys there are.
pub struct TurnOffPasskeys;
impl Request<Service> for TurnOffPasskeys {
    type Reply = ();
    async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
        let passkeys = it.passkeys.clone().ok_or(ServiceError::NotFound)?;
        tokio::task::spawn_blocking(move || passkeys.turn_off())
            .await
            .map_err(|_| ServiceError::Stopped)?
    }
}

/// What the user is asked right now.
pub struct GetPasskeyAsk;
impl Request<Service> for GetPasskeyAsk {
    type Reply = Option<PasskeyAsk>;
    async fn run(self, it: Arc<Service>) -> Result<Option<PasskeyAsk>, ServiceError> {
        Ok(it.passkeys.as_ref().and_then(|it| it.ask()))
    }
}

/// Saves the passkey, or signs in with it. The system may ask for a face, a finger or a PIN first.
/// Fails with [`ServiceError::ConfirmationNeeded`] if only the master password counts.
pub struct AnswerPasskey {
    pub id: RequestId,
    /// One of the choices.
    pub choice: usize,
    pub password: Option<Secret>,
}
impl Request<Service> for AnswerPasskey {
    type Reply = ();
    async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
        let passkeys = it.passkeys.clone().ok_or(ServiceError::NotFound)?;
        passkeys.answer(self.id, self.choice, self.password).await
    }
}

pub struct RefusePasskey(pub RequestId);
impl Request<Service> for RefusePasskey {
    type Reply = ();
    async fn run(self, it: Arc<Service>) -> Result<(), ServiceError> {
        if let Some(passkeys) = &it.passkeys {
            passkeys.refuse(self.0);
        }
        Ok(())
    }
}
