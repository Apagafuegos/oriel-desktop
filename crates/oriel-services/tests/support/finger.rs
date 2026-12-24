//! Stands for the system that knows the fingers of the user.

use std::collections::HashMap;
use std::sync::Mutex;

use oriel_platform::{Answer, Availability, BiometricError, BiometricVault};
use tokio::sync::Notify;
use zeroize::Zeroizing;

pub struct Finger {
    pub keys: Mutex<HashMap<String, Vec<u8>>>,
    /// What comes instead of a yes.
    pub fails: Mutex<Option<BiometricError>>,
    /// Asks until somebody cancels.
    pub waits: Mutex<bool>,
    cancelled: Notify,
}

impl Default for Finger {
    fn default() -> Self {
        Self {
            keys: Mutex::default(),
            fails: Mutex::default(),
            waits: Mutex::default(),
            cancelled: Notify::new(),
        }
    }
}

impl Finger {
    pub fn fail(&self, error: Option<BiometricError>) {
        *self.fails.lock().unwrap() = error;
    }
    pub fn count(&self) -> usize {
        self.keys.lock().unwrap().len()
    }
    async fn ask(&self) -> Result<(), BiometricError> {
        let waits = *self.waits.lock().unwrap();
        if waits {
            self.cancelled.notified().await;
            return Err(BiometricError::Cancelled);
        }
        let error = *self.fails.lock().unwrap();
        error.map_or(Ok(()), Err)
    }
}

impl BiometricVault for Finger {
    fn availability(&self) -> Answer<'_, Availability> {
        Box::pin(async { Availability::Ready })
    }
    fn is_weak(&self) -> bool {
        true
    }
    fn store<'a>(&'a self, id: &'a str, key: &'a [u8]) -> Answer<'a, Result<(), BiometricError>> {
        Box::pin(async move {
            self.ask().await?;
            let mut keys = self.keys.lock().unwrap();
            keys.insert(id.to_owned(), key.to_vec());
            Ok(())
        })
    }
    fn release<'a>(
        &'a self,
        id: &'a str,
    ) -> Answer<'a, Result<Zeroizing<Vec<u8>>, BiometricError>> {
        Box::pin(async move {
            self.ask().await?;
            let key = self.keys.lock().unwrap().get(id).cloned();
            key.map(Zeroizing::new).ok_or(BiometricError::Gone)
        })
    }
    fn remove<'a>(&'a self, id: &'a str) -> Answer<'a, Result<(), BiometricError>> {
        Box::pin(async move {
            self.keys.lock().unwrap().remove(id);
            Ok(())
        })
    }
    fn cancel(&self) -> Answer<'_, ()> {
        Box::pin(async {
            if *self.waits.lock().unwrap() {
                self.cancelled.notify_one();
            }
        })
    }
}
