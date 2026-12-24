//! How the vault names and encrypts its records. Every client has to use the same names, or it
//! cannot read what the others wrote. See `docs/contracts.md` of `oriel-extension`.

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
    pub const fn item(user_id: &'a str, id: &'a str) -> Self {
        Self {
            user_id,
            id,
            path: "item",
        }
    }
    pub const fn folder(user_id: &'a str, id: &'a str) -> Self {
        Self {
            user_id,
            id,
            path: "folder",
        }
    }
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

/// The store has one table. Folders have the same columns as items, so they live there under a
/// name that no item can have, because the IDs of items are UUIDs.
const FOLDER_PREFIX: &str = "folder/";

pub fn folder_row(id: &str) -> String {
    format!("{FOLDER_PREFIX}{id}")
}
/// The ID of the folder in a row, or `None` for an item.
pub fn folder_id(row_id: &str) -> Option<&str> {
    row_id.strip_prefix(FOLDER_PREFIX)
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
