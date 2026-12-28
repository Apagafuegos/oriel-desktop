//! The tokens that the server accepts instead of the password.
//!
//! They are encrypted with a key of their own, which only the unlocked vault can read. Whoever
//! holds that key can still store new tokens when the vault gets locked during a request. That
//! matters, because the server refuses the old ones from then on.

use std::sync::Arc;

use oriel_client::ApiRequest;
use oriel_crypto::WrappingKey;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::files::Files;
use crate::net::{Net, NetError};
use crate::records::{Record, bytes};
use crate::vault::Vault;
use crate::{Secret, ServiceError, now_ms};

const FILE: &str = "tokens.json";
/// A token that expires on its way to the server is of no use.
const MARGIN_MS: i64 = 30_000;

#[derive(Serialize, Deserialize)]
struct Stored {
    v: u32,
    /// Encrypted by the vault.
    #[serde(with = "bytes")]
    key: Vec<u8>,
    /// Encrypted with `key`.
    #[serde(with = "bytes")]
    tokens: Vec<u8>,
}

#[derive(Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct Tokens {
    access: String,
    refresh: String,
    /// Milliseconds since 1970.
    expires_at: i64,
}

/// As the server sends them.
#[derive(Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct TokenReply {
    access_token: String,
    refresh_token: String,
    expires_in_secs: u32,
}

impl From<TokenReply> for Tokens {
    fn from(mut reply: TokenReply) -> Self {
        Self {
            access: std::mem::take(&mut reply.access_token),
            refresh: std::mem::take(&mut reply.refresh_token),
            expires_at: now_ms().saturating_add(i64::from(reply.expires_in_secs) * 1000),
        }
    }
}

pub struct TokenStore {
    files: Files,
    vault: Arc<Vault>,
    /// One at a time. Using a refresh token twice ends the session of this device.
    turn: Mutex<()>,
}

impl TokenStore {
    pub fn new(files: Files, vault: Arc<Vault>) -> Self {
        Self {
            files,
            vault,
            turn: Mutex::new(()),
        }
    }

    pub fn exist(&self) -> bool {
        self.files.read::<Stored>(FILE).is_some()
    }

    /// After signing in. The vault has to be open.
    pub async fn replace(&self, user_id: &str, tokens: &Tokens) -> Result<(), ServiceError> {
        let _turn = self.turn.lock().await;
        let key = WrappingKey::random().map_err(|_| ServiceError::Damaged)?;
        let sealed = self.vault.seal(Record::token_key(user_id), key.expose())?;
        self.store(user_id, sealed, &key, tokens)
    }

    pub async fn clear(&self) -> Result<(), ServiceError> {
        let _turn = self.turn.lock().await;
        self.files.remove(FILE)
    }

    /// What opens the tokens. Needs the open vault. Whoever keeps it can ask the server for as long
    /// as they do, also while the vault is locked.
    pub async fn key(&self, user_id: &str) -> Result<WrappingKey, ServiceError> {
        let _turn = self.turn.lock().await;
        let stored: Stored = self.files.read(FILE).ok_or(ServiceError::SignInNeeded)?;
        let raw = self
            .vault
            .open_record(Record::token_key(user_id), &stored.key)?;
        WrappingKey::try_from_slice(raw.expose()).map_err(|_| ServiceError::Damaged)
    }

    /// Asks the server in the name of the user. Must run to its end, or new tokens get lost.
    pub async fn carry(
        &self,
        user_id: &str,
        key: &WrappingKey,
        net: &Net,
        request: &ApiRequest,
    ) -> Result<(u16, String), ServiceError> {
        let token = self.access(user_id, key, net, None).await?;
        let answer = match net.carry(request, &token).await {
            Ok((401, _)) => {
                let renewed = self.access(user_id, key, net, Some(&token)).await?;
                net.carry(request, &renewed).await
            }
            answer => answer,
        };
        Ok(answer?)
    }

    /// An access token, a new one if needed. `refused` is one that the server did not accept,
    /// although it looked valid.
    async fn access(
        &self,
        user_id: &str,
        key: &WrappingKey,
        net: &Net,
        refused: Option<&str>,
    ) -> Result<Secret, ServiceError> {
        let _turn = self.turn.lock().await;
        let stored: Stored = self.files.read(FILE).ok_or(ServiceError::SignInNeeded)?;
        let text = Record::tokens(user_id).open(key, &stored.tokens)?;
        let tokens: Tokens =
            serde_json::from_slice(text.expose()).map_err(|_| ServiceError::Damaged)?;
        if refused != Some(tokens.access.as_str()) && tokens.expires_at - MARGIN_MS > now_ms() {
            return Ok(Zeroizing::new(tokens.access.clone()));
        }

        #[derive(Serialize)]
        struct Body<'a> {
            refresh_token: &'a str,
        }
        let body = Body {
            refresh_token: &tokens.refresh,
        };
        match net
            .post::<TokenReply>("auth/token/refresh", &body, None)
            .await
        {
            Ok(reply) => {
                let next = Tokens::from(reply);
                self.store(user_id, stored.key, key, &next)?;
                Ok(Zeroizing::new(next.access.clone()))
            }
            Err(error @ NetError::Refused(401, _)) => {
                self.files.remove(FILE)?;
                Err(match error.reason() {
                    Some("device_revoked") => ServiceError::SignedOut,
                    _ => ServiceError::SignInNeeded,
                })
            }
            Err(error) => Err(error.into()),
        }
    }

    fn store(
        &self,
        user_id: &str,
        sealed_key: Vec<u8>,
        key: &WrappingKey,
        tokens: &Tokens,
    ) -> Result<(), ServiceError> {
        let text = serde_json::to_vec(tokens).map_err(|_| ServiceError::Damaged)?;
        let text = Zeroizing::new(text);
        let tokens = Record::tokens(user_id).seal(key, &text)?;
        self.files.write(
            FILE,
            &Stored {
                v: 1,
                key: sealed_key,
                tokens,
            },
        )
    }
}
