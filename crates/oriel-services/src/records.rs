//! What only this device encrypts, such as its tokens. Items are the business of `oriel-client`.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use oriel_crypto::{CipherEnvelope, EnvelopeContext, KdfId, SecretVec, WrappingKey};
use serde::{Deserialize, Deserializer, Serializer, de};

use crate::ServiceError;

/// Which record an envelope belongs to.
#[derive(Clone, Copy)]
pub struct Record<'a> {
    pub user_id: &'a str,
    pub id: &'a str,
    pub path: &'a str,
}

impl<'a> Record<'a> {
    /// The key of the tokens. Only this device has one.
    pub const fn token_key(user_id: &'a str) -> Self {
        Self {
            user_id,
            id: "account",
            path: "desktop-token-key",
        }
    }
    pub const fn tokens(user_id: &'a str) -> Self {
        Self {
            user_id,
            id: "account",
            path: "desktop-tokens",
        }
    }

    /// Which logins agents may ask for.
    pub const fn agent_logins(user_id: &'a str) -> Self {
        Self {
            user_id,
            id: "account",
            path: "desktop-agent-logins",
        }
    }
    /// What the user has approved for always.
    pub const fn agent_approvals(user_id: &'a str) -> Self {
        Self {
            user_id,
            id: "account",
            path: "desktop-agent-approvals",
        }
    }
    /// The key of the record of what agents did.
    pub const fn agent_record_key(user_id: &'a str) -> Self {
        Self {
            user_id,
            id: "account",
            path: "desktop-agent-record-key",
        }
    }
    pub const fn agent_record(user_id: &'a str) -> Self {
        Self {
            user_id,
            id: "account",
            path: "desktop-agent-record",
        }
    }

    const fn context(self) -> EnvelopeContext<'a> {
        EnvelopeContext {
            tenant_id: self.user_id,
            item_id: self.id,
            field_path: self.path,
        }
    }

    pub fn seal(self, key: &WrappingKey, plaintext: &[u8]) -> Result<Vec<u8>, ServiceError> {
        CipherEnvelope::seal(key, KdfId::None, self.context(), plaintext)
            .map(|it| it.to_bytes())
            .map_err(|_| ServiceError::Damaged)
    }

    pub fn open(self, key: &WrappingKey, envelope: &[u8]) -> Result<SecretVec, ServiceError> {
        CipherEnvelope::from_bytes(envelope)
            .and_then(|it| it.open(key, self.context()))
            .map_err(|_| ServiceError::Damaged)
    }
}

/// Bytes that travel as base64.
pub mod bytes {
    use super::{Deserialize, Deserializer, Engine, STANDARD, Serializer, de};

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(bytes))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(deserializer)?;
        STANDARD.decode(text).map_err(de::Error::custom)
    }
}
