//! The only file that uses the network. It talks to the server of the user and to nobody else.

use std::time::Duration;

use oriel_client::ApiRequest;
use reqwest::header::{
    CONNECTION, CONTENT_TYPE, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY, SEC_WEBSOCKET_VERSION,
    UPGRADE,
};
use reqwest::{ClientBuilder, Method, RequestBuilder, StatusCode, Upgraded, redirect};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::handshake::{client::generate_key, derive_accept_key};
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};
use zeroize::Zeroize;

use crate::ServiceError;

const TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// More than the largest page of a sync.
const MAX_ANSWER: usize = 64 * 1024 * 1024;
/// What the relay of the server takes at most.
const MAX_FRAME: usize = 128 * 1024;

pub type Socket = WebSocketStream<Upgraded>;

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
        let client = Self::client().timeout(TIMEOUT).build();
        let client = client.map_err(|_| ServiceError::Server)?;
        Ok(Self {
            client,
            server: server.to_owned(),
        })
    }

    fn client() -> ClientBuilder {
        reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            // A redirect would hand the token and the message to another address.
            .redirect(redirect::Policy::none())
            .referer(false)
            .user_agent("Oriel desktop")
    }

    /// Opens a WebSocket, which trusts the same servers as every other request. `path` holds what
    /// lets us in.
    pub async fn open_socket(&self, path: &str) -> Result<Socket, NetError> {
        // HTTP/2 has no upgrades like this one.
        let client = Self::client().http1_only().build();
        let client = client.map_err(|_| NetError::Unexpected)?;
        let key = generate_key();
        let request = client
            .get(format!("{}{path}", self.server))
            .header(CONNECTION, "Upgrade")
            .header(UPGRADE, "websocket")
            .header(SEC_WEBSOCKET_VERSION, "13")
            .header(SEC_WEBSOCKET_KEY, &key);
        // The client has no time limit, because that would also be the one of the socket.
        let response = tokio::time::timeout(TIMEOUT, request.send()).await;
        let response = response.map_err(|_| NetError::Offline)?;
        let response = response.map_err(|_| NetError::Offline)?;
        if response.status() != StatusCode::SWITCHING_PROTOCOLS {
            return Err(NetError::Refused(response.status().as_u16(), None));
        }
        let accept = response.headers().get(SEC_WEBSOCKET_ACCEPT);
        if accept.is_none_or(|it| it.as_bytes() != derive_accept_key(key.as_bytes()).as_bytes()) {
            return Err(NetError::Unexpected);
        }
        let connection = response.upgrade().await;
        let connection = connection.map_err(|_| NetError::Unexpected)?;
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_FRAME))
            .max_frame_size(Some(MAX_FRAME));
        Ok(WebSocketStream::from_raw_socket(connection, Role::Client, Some(config)).await)
    }

    pub async fn post<R: DeserializeOwned>(
        &self,
        path: &str,
        body: &impl Serialize,
        token: Option<&str>,
    ) -> Result<R, NetError> {
        let url = format!("{}/api/v1/{path}", self.server);
        let mut request = self.client.post(url).json(body);
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let (status, mut bytes) = Self::send(request).await?;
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

    /// Carries a request of `oriel-client`, which also reads the answer, whatever it is.
    pub async fn carry(&self, it: &ApiRequest, token: &str) -> Result<(u16, String), NetError> {
        let method = Method::from_bytes(it.method.as_bytes()).map_err(|_| NetError::Unexpected)?;
        let url = format!("{}{}", self.server, it.path);
        let mut request = self.client.request(method, url).bearer_auth(token);
        if let Some(body) = &it.body {
            request = request
                .header(CONTENT_TYPE, "application/json")
                .body(body.clone());
        }
        let (status, bytes) = Self::send(request).await?;
        let body = String::from_utf8(bytes).map_err(|_| NetError::Unexpected)?;
        Ok((status.as_u16(), body))
    }

    async fn send(request: RequestBuilder) -> Result<(StatusCode, Vec<u8>), NetError> {
        let mut response = request.send().await.map_err(|_| NetError::Offline)?;
        let status = response.status();
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| NetError::Offline)? {
            if bytes.len() + chunk.len() > MAX_ANSWER {
                return Err(NetError::Unexpected);
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok((status, bytes))
    }
}
