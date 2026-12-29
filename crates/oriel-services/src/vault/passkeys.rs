//! Passkeys for the system, which makes the client data itself and gives only its hash.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use oriel_domain::models::ItemData;
use oriel_platform::{NewPasskey, PasskeySignIn, ShownPasskey, Signed};
use serde::Deserialize;
use serde_json::json;

use super::{Open, Vault};
use crate::{ServiceError, now_ms};

/// A login that gets a passkey, or a passkey that can sign in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasskeyChoice {
    /// `None` makes a new login.
    pub item_id: Option<String>,
    /// Empty for a new passkey.
    pub passkey_id: String,
    pub name: String,
    pub user_name: Option<String>,
    /// The login asks for the master password before anybody uses it.
    pub needs_password: bool,
}

#[derive(Deserialize)]
struct Created {
    authenticator_data: String,
}

#[derive(Deserialize)]
struct Used {
    credential_id: String,
    authenticator_data: String,
    signature: String,
    user_handle: Option<String>,
}

fn encode(bytes: impl AsRef<[u8]>) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

fn decode(text: &str) -> Result<Vec<u8>, ServiceError> {
    URL_SAFE_NO_PAD
        .decode(text)
        .map_err(|_| ServiceError::Damaged)
}

fn read<'a, T: Deserialize<'a>>(json: &'a str) -> Result<T, ServiceError> {
    serde_json::from_str(json).map_err(|_| ServiceError::Damaged)
}

/// The system has checked already who may ask for this site.
fn origin(site: &str) -> String {
    let scheme = if site == "localhost" { "http" } else { "https" };
    format!("{scheme}://{site}")
}

impl Open {
    fn passkeys_of(
        &self,
        site: &str,
        allowed: &[Vec<u8>],
    ) -> Result<Vec<PasskeyChoice>, ServiceError> {
        let allowed: Vec<_> = allowed.iter().map(encode).collect();
        let found = self.vault.passkeys(site, &allowed)?;
        let choice = |it: oriel_client::ListedPasskey| {
            Ok(PasskeyChoice {
                needs_password: self.item(&it.item_id)?.reprompt,
                item_id: Some(it.item_id),
                passkey_id: it.credential_id,
                name: it.item_name,
                user_name: it.user_name.or(it.user_display_name),
            })
        };
        found.into_iter().map(choice).collect()
    }
}

impl Vault {
    /// The passkeys that the site takes.
    pub fn passkeys(&self, wanted: &PasskeySignIn) -> Result<Vec<PasskeyChoice>, ServiceError> {
        self.with(|open| open.passkeys_of(&wanted.site, &wanted.allowed))
    }

    pub fn has_passkey_of(&self, wanted: &NewPasskey) -> Result<bool, ServiceError> {
        if wanted.known.is_empty() {
            return Ok(false);
        }
        self.with(|open| Ok(!open.passkeys_of(&wanted.site, &wanted.known)?.is_empty()))
    }

    /// Where a new passkey can go. The likeliest place comes first.
    pub fn passkey_homes(&self, wanted: &NewPasskey) -> Result<Vec<PasskeyChoice>, ServiceError> {
        self.with(|open| {
            let logins = open.vault.matches(&origin(&wanted.site))?;
            let logins = logins.into_iter().map(|it| it.item.summary);
            let mut homes: Vec<_> = logins
                .map(|it| PasskeyChoice {
                    item_id: Some(it.id),
                    passkey_id: String::new(),
                    name: it.name,
                    user_name: it.subtitle,
                    // It only gets something new, and shows nothing.
                    needs_password: false,
                })
                .collect();
            let is_same = |it: &PasskeyChoice| match (&it.user_name, &wanted.user_name) {
                (Some(ours), Some(theirs)) => ours.eq_ignore_ascii_case(theirs),
                _ => false,
            };
            homes.sort_by_key(|it| !is_same(it));
            let new = PasskeyChoice {
                item_id: None,
                passkey_id: String::new(),
                name: wanted
                    .site_name
                    .clone()
                    .unwrap_or_else(|| wanted.site.clone()),
                user_name: wanted.user_name.clone(),
                needs_password: false,
            };
            // Another account of the same site is no place for it.
            let at = homes.iter().take_while(|it| is_same(it)).count();
            homes.insert(at, new);
            Ok(homes)
        })
    }

    /// Stores a new passkey, and returns the authenticator data for the site.
    pub fn create_passkey(
        &self,
        wanted: &NewPasskey,
        item_id: Option<&str>,
        is_verified: bool,
    ) -> Result<Vec<u8>, ServiceError> {
        let origin = origin(&wanted.site);
        let request = json!({
            "origin": origin,
            "rp_id": wanted.site,
            "rp_name": wanted.site_name,
            "user_handle": encode(&wanted.user_id),
            "user_name": wanted.user_name,
            "user_display_name": wanted.user_display_name,
            "algorithms": wanted.algorithms,
            "challenge": "",
            "client_data_hash": encode(wanted.client_data_hash),
            "cross_origin": false,
            "top_origin": null,
            "user_verified": is_verified,
            "discoverable": true,
        });
        let created = self.with(|open| {
            let request = request.to_string();
            let vault = &mut open.vault;
            Ok(vault.create_passkey(item_id, &origin, &request, now_ms())?)
        })?;
        decode(&read::<Created>(&created)?.authenticator_data)
    }

    /// Signs for the site. Whether the user wants that is decided before.
    pub fn use_passkey(
        &self,
        wanted: &PasskeySignIn,
        choice: &PasskeyChoice,
        is_verified: bool,
    ) -> Result<Signed, ServiceError> {
        let item_id = choice.item_id.as_deref().ok_or(ServiceError::NotFound)?;
        let allowed: Vec<_> = wanted.allowed.iter().map(encode).collect();
        let request = json!({
            "origin": origin(&wanted.site),
            "rp_id": wanted.site,
            "challenge": "",
            "client_data_hash": encode(wanted.client_data_hash),
            "cross_origin": false,
            "top_origin": null,
            "allow_credentials": allowed,
            "user_verified": is_verified,
        });
        let used = self.with(|open| {
            let request = request.to_string();
            Ok(open
                .vault
                .use_passkey(item_id, &choice.passkey_id, &request)?)
        })?;
        let used: Used = read(&used)?;
        Ok(Signed {
            passkey_id: decode(&used.credential_id)?,
            user_id: used.user_handle.as_deref().map_or(Ok(Vec::new()), decode)?,
            authenticator_data: decode(&used.authenticator_data)?,
            signature: decode(&used.signature)?,
        })
    }

    /// Everything that the system can offer by itself, outside the trash.
    pub fn shown_passkeys(&self) -> Result<Vec<ShownPasskey>, ServiceError> {
        self.with(|open| {
            let items = open.vault.list(now_ms())?.items.into_iter();
            let items = items.map(|it| it.summary);
            let mut shown = Vec::new();
            for summary in items.filter(|it| it.has_passkey && it.deleted_at.is_none()) {
                let item = open.item(&summary.id)?;
                let ItemData::Login(login) = item.data else {
                    continue;
                };
                for passkey in login.passkeys.into_iter().filter(|it| it.discoverable) {
                    let user_id = passkey.user_handle.as_deref().map(decode);
                    let (Ok(id), Some(Ok(user_id))) = (decode(&passkey.credential_id), user_id)
                    else {
                        continue;
                    };
                    let user_name = passkey.user_name.unwrap_or_default();
                    shown.push(ShownPasskey {
                        id,
                        site: passkey.rp_id,
                        site_name: passkey.rp_name.unwrap_or_else(|| item.name.clone()),
                        user_id,
                        user_display_name: passkey
                            .user_display_name
                            .unwrap_or_else(|| user_name.clone()),
                        user_name,
                    });
                }
            }
            Ok(shown)
        })
    }
}
