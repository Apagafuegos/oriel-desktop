//! Stands for the system that wants passkeys, and that verifies the user.

use std::sync::{Arc, Mutex};

use oriel_platform::{
    NewPasskey, PasskeyDesk, PasskeyProvider, PasskeySignIn, ProviderError, ProviderState, Refusal,
    ShownPasskey, UserCheck,
};

pub struct System {
    pub state: Mutex<ProviderState>,
    pub desk: Mutex<Option<Arc<dyn PasskeyDesk>>>,
    pub shown: Mutex<Vec<ShownPasskey>>,
    pub model: Mutex<Option<[u8; 16]>>,
    pub check: Arc<Hello>,
}

/// Says yes, or what is in here. Remembers whom it was asked for.
#[derive(Default)]
pub struct Hello {
    pub fails: Mutex<Option<Refusal>>,
    pub asked: Mutex<Vec<String>>,
}

impl UserCheck for Hello {
    fn verify(&self, user_name: &str) -> Result<(), Refusal> {
        self.asked.lock().unwrap().push(user_name.to_owned());
        let fails = *self.fails.lock().unwrap();
        fails.map_or(Ok(()), Err)
    }
}

impl Default for System {
    fn default() -> Self {
        Self {
            state: Mutex::new(ProviderState::On),
            desk: Mutex::default(),
            shown: Mutex::default(),
            model: Mutex::default(),
            check: Arc::default(),
        }
    }
}

impl System {
    pub fn desk(&self) -> Arc<dyn PasskeyDesk> {
        self.desk.lock().unwrap().clone().unwrap()
    }
}

impl PasskeyProvider for System {
    fn state(&self) -> ProviderState {
        *self.state.lock().unwrap()
    }
    fn serve(&self, desk: Arc<dyn PasskeyDesk>) -> Result<(), ProviderError> {
        *self.desk.lock().unwrap() = Some(desk);
        Ok(())
    }
    fn add(&self, model: &[u8; 16]) -> Result<(), ProviderError> {
        *self.model.lock().unwrap() = Some(*model);
        *self.state.lock().unwrap() = ProviderState::Off;
        Ok(())
    }
    fn remove(&self) -> Result<(), ProviderError> {
        self.shown.lock().unwrap().clear();
        *self.state.lock().unwrap() = ProviderState::Unknown;
        Ok(())
    }
    fn show(&self, passkeys: &[ShownPasskey]) -> Result<(), ProviderError> {
        *self.shown.lock().unwrap() = passkeys.to_vec();
        Ok(())
    }
    fn open_settings(&self) {}
}

pub fn new_passkey(site: &str) -> NewPasskey {
    NewPasskey {
        site: site.to_owned(),
        site_name: Some("GitHub".to_owned()),
        user_id: vec![7; 16],
        user_name: Some("jane".to_owned()),
        user_display_name: Some("Jane".to_owned()),
        algorithms: vec![-7, -257],
        known: Vec::new(),
        client_data_hash: [3; 32],
        needs_verification: true,
    }
}

pub fn sign_in_with(site: &str) -> PasskeySignIn {
    PasskeySignIn {
        site: site.to_owned(),
        allowed: Vec::new(),
        client_data_hash: [4; 32],
        needs_verification: true,
    }
}
