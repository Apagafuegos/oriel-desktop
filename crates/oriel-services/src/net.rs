//! The only file that uses the network. It talks to the server of the user and to nobody else.

use std::time::Duration;

use reqwest::{Method, redirect};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use zeroize::Zeroize;

use crate::ServiceError;

const TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// More than the largest page of a sync.
const MAX_ANSWER: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetError {
    /// No answer, or not one of this server.
    Offline,
    /// The status, and the reason if the server gave one.
    Refused(u16, Option<String>),
    /// An answer that does not fit the question.
    Unexpected,
}

impl NetError {
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Refused(_, reason) => reason.as_deref(),
            _ => None,
        }
    }
}

impl From<NetError> for ServiceError {
    fn from(error: NetError) -> Self {
        match (error.reason(), &error) {
            (Some("account_already_exists"), _) => Self::AccountExists,
            (Some("registration_closed"), _) => Self::RegistrationClosed,
            (_, NetError::Offline) => Self::Offline,
            (_, NetError::Refused(401, _)) => Self::AuthenticationFailed,
            (_, NetError::Refused(404, _)) => Self::NotFound,
            (_, NetError::Refused(429, _)) => Self::TooManyAttempts { retry_at: None },
            _ => Self::Server,
        }
    }
}

/// A connection to one server.
#[derive(Clone)]
pub struct Net {
    client: reqwest::Client,
    /// From `parse_server_url`.
    server: String,
}

impl Net {
    pub fn new(server: &str) -> Result<Self, ServiceError> {
        let client = reqwest::Client::builder()
            .timeout(TIMEOUT)
            .connect_timeout(CONNECT_TIMEOUT)
            // A redirect would hand the token and the message to another address.
            .redirect(redirect::Policy::none())
            .referer(false)
            .user_agent("Oriel desktop")
            .build()
            .map_err(|_| ServiceError::Server)?;
        Ok(Self {
            client,
            server: server.to_owned(),
        })
    }

    pub async fn get<R: DeserializeOwned>(&self, path: &str, token: &str) -> Result<R, NetError> {
        self.send(Method::GET, path, None::<&()>, Some(token)).await
    }

    pub async fn post<R: DeserializeOwned>(
        &self,
        path: &str,
        body: &impl Serialize,
        token: Option<&str>,
    ) -> Result<R, NetError> {
        self.send(Method::POST, path, Some(body), token).await
    }

    async fn send<R: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&impl Serialize>,
        token: Option<&str>,
    ) -> Result<R, NetError> {
        let mut request = self
            .client
            .request(method, format!("{}/api/v1/{path}", self.server));
        if let Some(body) = body {
            request = request.json(body);
        }
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let mut response = request.send().await.map_err(|_| NetError::Offline)?;
        let status = response.status();
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| NetError::Offline)? {
            if bytes.len() + chunk.len() > MAX_ANSWER {
                return Err(NetError::Unexpected);
            }
            bytes.extend_from_slice(&chunk);
        }
        let result = if status.is_success() {
            serde_json::from_slice(&bytes).map_err(|_| NetError::Unexpected)
        } else {
            // Maybe the page of a proxy in front of the server, which gives no reason.
            let reason = serde_json::from_slice::<Value>(&bytes).ok().and_then(|it| {
                let reason = it.pointer("/error/details/reason")?;
                reason.as_str().map(str::to_owned)
            });
            Err(NetError::Refused(status.as_u16(), reason))
        };
        // May hold tokens.
        bytes.zeroize();
        result
    }
}
