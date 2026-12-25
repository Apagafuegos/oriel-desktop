//! An item while the user edits it.

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use oriel_domain::SecretString;
use oriel_domain::models::{
    ApiKey, Identity, ItemData, ItemKind, Login, PaymentCard, SecureNote, SshKey, SshKeyAlgorithm,
    UnixMillis, VaultItem,
};
use sha2::{Digest, Sha256};

use crate::{Secret, now_ms};

/// Has all secrets of the item, except for the keys of its passkeys, which saving puts back.
#[derive(Clone)]
pub struct Draft {
    /// `None` for a new item.
    pub(crate) id: Option<String>,
    pub(crate) revision: u64,
    /// The version that the user began with.
    pub(crate) from: (u64, UnixMillis),
    pub item: VaultItem,
}

impl Draft {
    /// A new item, or `None` for a kind that this version does not know.
    #[must_use]
    pub fn new(kind: &ItemKind) -> Option<Self> {
        let data = match kind {
            ItemKind::Login => ItemData::Login(Login::default()),
            ItemKind::PaymentCard => ItemData::PaymentCard(PaymentCard::default()),
            ItemKind::Identity => ItemData::Identity(Identity::default()),
            ItemKind::SecureNote => ItemData::SecureNote(SecureNote::default()),
            ItemKind::ApiKey => ItemData::ApiKey(ApiKey::default()),
            ItemKind::SshKey => ItemData::SshKey(SshKey {
                algorithm: SshKeyAlgorithm::Ed25519,
                private_key: SecretString::default(),
                passphrase: None,
                public_key: String::new(),
                fingerprint: String::new(),
                allowed_hosts: Vec::new(),
                extra: Default::default(),
            }),
            ItemKind::Other(_) => return None,
        };
        let now = UnixMillis(now_ms());
        Some(Self {
            id: None,
            revision: 0,
            from: (0, now),
            item: VaultItem::new(String::new(), data, now),
        })
    }

    #[must_use]
    pub const fn is_new(&self) -> bool {
        self.id.is_none()
    }

    #[must_use]
    pub fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }
}

/// How a value is entered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputKind {
    Line,
    /// A line that is concealed.
    Secret,
    Lines,
    SecretLines,
}

/// Where a value is in the item.
enum Slot<'a> {
    Text(&'a mut Option<String>),
    Secret(&'a mut Option<SecretString>),
    /// These are never missing, only empty.
    Whole(&'a mut String),
    WholeSecret(&'a mut SecretString),
    /// One on each line.
    List(&'a mut Vec<String>),
}

fn slot<'a>(item: &'a mut VaultItem, name: &str) -> Option<Slot<'a>> {
    use Slot::{List, Secret, Text, Whole, WholeSecret};
    if name == "notes" {
        return Some(Secret(&mut item.notes));
    }
    Some(match &mut item.data {
        ItemData::Login(it) => match name {
            "username" => Text(&mut it.username),
            "password" => Secret(&mut it.password),
            "totp" => Secret(&mut it.totp),
            _ => return None,
        },
        ItemData::PaymentCard(it) => match name {
            "cardholder_name" => Text(&mut it.cardholder_name),
            "brand" => Text(&mut it.brand),
            "number" => Secret(&mut it.number),
            "exp_month" => Text(&mut it.exp_month),
            "exp_year" => Text(&mut it.exp_year),
            "security_code" => Secret(&mut it.security_code),
            _ => return None,
        },
        ItemData::Identity(it) => match name {
            "title" => Text(&mut it.title),
            "first_name" => Text(&mut it.first_name),
            "middle_name" => Text(&mut it.middle_name),
            "last_name" => Text(&mut it.last_name),
            "username" => Text(&mut it.username),
            "company" => Text(&mut it.company),
            "email" => Text(&mut it.email),
            "phone" => Text(&mut it.phone),
            "address1" => Text(&mut it.address1),
            "address2" => Text(&mut it.address2),
            "address3" => Text(&mut it.address3),
            "city" => Text(&mut it.city),
            "state" => Text(&mut it.state),
            "postal_code" => Text(&mut it.postal_code),
            "country" => Text(&mut it.country),
            "ssn" => Secret(&mut it.ssn),
            "passport_number" => Secret(&mut it.passport_number),
            "license_number" => Secret(&mut it.license_number),
            _ => return None,
        },
        ItemData::ApiKey(it) => match name {
            "service" => Text(&mut it.service),
            "key" => Secret(&mut it.key),
            "secret" => Secret(&mut it.secret),
            "endpoint" => Text(&mut it.endpoint),
            "bound_domains" => List(&mut it.bound_domains),
            _ => return None,
        },
        ItemData::SshKey(it) => match name {
            "private_key" => WholeSecret(&mut it.private_key),
            "public_key" => Whole(&mut it.public_key),
            "passphrase" => Secret(&mut it.passphrase),
            _ => return None,
        },
        ItemData::SecureNote(_) | ItemData::Unknown { .. } => return None,
    })
}

impl Draft {
    /// The values of this kind of item, in the order in which people enter them.
    #[must_use]
    pub const fn inputs(&self) -> &'static [(&'static str, InputKind)] {
        use InputKind::{Line, Lines, Secret, SecretLines};
        match &self.item.data {
            ItemData::Login(_) => &[("username", Line), ("password", Secret), ("totp", Secret)],
            ItemData::PaymentCard(_) => &[
                ("number", Secret),
                ("exp_month", Line),
                ("exp_year", Line),
                ("security_code", Secret),
                ("cardholder_name", Line),
                ("brand", Line),
            ],
            ItemData::Identity(_) => &[
                ("title", Line),
                ("first_name", Line),
                ("middle_name", Line),
                ("last_name", Line),
                ("username", Line),
                ("company", Line),
                ("email", Line),
                ("phone", Line),
                ("address1", Line),
                ("address2", Line),
                ("address3", Line),
                ("city", Line),
                ("state", Line),
                ("postal_code", Line),
                ("country", Line),
                ("ssn", Secret),
                ("passport_number", Secret),
                ("license_number", Secret),
            ],
            ItemData::ApiKey(_) => &[
                ("service", Line),
                ("key", Secret),
                ("secret", Secret),
                ("endpoint", Line),
                ("bound_domains", Lines),
            ],
            ItemData::SshKey(_) => &[
                ("private_key", SecretLines),
                ("passphrase", Secret),
                ("public_key", Lines),
            ],
            ItemData::SecureNote(_) | ItemData::Unknown { .. } => &[],
        }
    }

    /// A value by its name in [`Self::inputs`], or `notes`. Empty if there is none.
    pub fn text(&mut self, name: &str) -> Secret {
        let text = match slot(&mut self.item, name) {
            Some(Slot::Text(it)) => it.clone().unwrap_or_default(),
            Some(Slot::Secret(it)) => it.as_ref().map(|it| it.expose()).unwrap_or_default().into(),
            Some(Slot::Whole(it)) => it.clone(),
            Some(Slot::WholeSecret(it)) => it.expose().to_owned(),
            Some(Slot::List(it)) => it.join("\n"),
            None => String::new(),
        };
        Secret::new(text)
    }

    /// Leaves everything as it is if the text is the same.
    pub fn set_text(&mut self, name: &str, text: &str) {
        if self.text(name).as_str() == text {
            return;
        }
        let some = !text.is_empty();
        match slot(&mut self.item, name) {
            Some(Slot::Text(it)) => *it = some.then(|| text.to_owned()),
            Some(Slot::Secret(it)) => *it = some.then(|| text.into()),
            Some(Slot::Whole(it)) => text.clone_into(it),
            Some(Slot::WholeSecret(it)) => *it = text.into(),
            Some(Slot::List(it)) => {
                let lines = text.lines().map(str::trim).filter(|it| !it.is_empty());
                *it = lines.map(str::to_owned).collect();
            }
            None => {}
        }
        if let ItemData::SshKey(key) = &mut self.item.data
            && name == "public_key"
            && let Some(public) = PublicKey::read(&key.public_key)
        {
            (key.algorithm, key.fingerprint) = (public.algorithm, public.fingerprint);
        }
    }
}

/// What a line such as `ssh-ed25519 AAAA… jane@laptop` says about its key, so that nobody has to
/// type it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicKey {
    pub algorithm: SshKeyAlgorithm,
    /// `SHA256:…`, as `ssh-keygen -l` writes it.
    pub fingerprint: String,
}

impl PublicKey {
    #[must_use]
    pub fn read(line: &str) -> Option<Self> {
        let mut parts = line.split_whitespace();
        let (kind, key) = (parts.next()?, parts.next()?);
        let algorithm = match kind.trim_start_matches("sk-") {
            "ssh-ed25519" | "ssh-ed25519@openssh.com" => SshKeyAlgorithm::Ed25519,
            "ssh-rsa" => SshKeyAlgorithm::Rsa,
            it if it.starts_with("ecdsa-sha2-") => SshKeyAlgorithm::Ecdsa,
            _ => return None,
        };
        let key = STANDARD.decode(key).ok()?;
        // The key repeats its kind, after four bytes with the length of that.
        if key.get(4..)?.get(..kind.len())? != kind.as_bytes() {
            return None;
        }
        let digest = STANDARD_NO_PAD.encode(Sha256::digest(&key));
        Some(Self {
            algorithm,
            fingerprint: format!("SHA256:{digest}"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_input_keeps_what_is_entered() {
        for kind in [
            ItemKind::Login,
            ItemKind::PaymentCard,
            ItemKind::Identity,
            ItemKind::ApiKey,
            ItemKind::SshKey,
            ItemKind::SecureNote,
        ] {
            let mut draft = Draft::new(&kind).unwrap();
            let empty = draft.item.clone();
            let names = draft.inputs().iter().map(|it| it.0).chain(["notes"]);
            let names: Vec<_> = names.collect();
            for name in &names {
                draft.set_text(name, "");
            }
            assert!(draft.item == empty);
            for name in &names {
                draft.set_text(name, name);
            }
            for name in &names {
                assert_eq!(draft.text(name).as_str(), *name);
                draft.set_text(name, "");
            }
            assert!(draft.item == empty);
        }
    }

    #[test]
    fn a_public_key_says_what_it_is() {
        // From `ssh-keygen -t ed25519`, with what `ssh-keygen -l` says about it.
        let line = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFlo6zm0dRti6W79HMzjGDJem92abDATMKRfbcxqkyp+ jane@laptop";
        assert_eq!(
            PublicKey::read(line),
            Some(PublicKey {
                algorithm: SshKeyAlgorithm::Ed25519,
                fingerprint: "SHA256:LGzpMC399eTRRJvkxckJwRK3XrV/VRYeb4TlyZmfy28".to_owned(),
            })
        );
        let other_kind = line.replacen("ssh-ed25519", "ssh-rsa", 1);
        for wrong in [
            "",
            "ssh-ed25519",
            "ssh-ed25519 AAAA",
            "hello world",
            &other_kind,
        ] {
            assert_eq!(PublicKey::read(wrong), None, "{wrong}");
        }
    }
}
