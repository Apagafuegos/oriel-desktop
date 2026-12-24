//! What the item view shows. One table decides the order of the fields and which of them are
//! secret, both for showing an item and for reading one value of it.

use std::borrow::Cow;

use oriel_domain::SecretString;
use oriel_domain::models::{CustomFieldKind, Identity, ItemData, ItemKind, UnixMillis, VaultItem};

/// One item without its secrets.
#[derive(Clone, PartialEq, Eq)]
pub struct ItemDetail {
    pub id: String,
    pub kind: ItemKind,
    pub name: String,
    pub folder_id: Option<String>,
    pub favorite: bool,
    pub is_deleted: bool,
    pub updated_at: UnixMillis,
    /// The item asks for the master password before it gives away a secret.
    pub needs_confirmation: bool,
    pub fields: Vec<Field>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Field {
    /// Names the value within the item, such as `password` or `custom/2`. For known fields, the
    /// part before the slash is also the name of the label.
    pub id: String,
    /// What the user calls the field. Only custom fields have one, and it may be empty.
    pub name: Option<String>,
    pub value: FieldValue,
}

#[derive(Clone, PartialEq, Eq)]
pub enum FieldValue {
    Text(String),
    /// A web address.
    Address(String),
    Flag(bool),
    /// Has to be asked for.
    Secret,
    /// A secret of several lines.
    SecretText,
    /// A code that changes all the time.
    Code,
}

impl FieldValue {
    #[must_use]
    pub const fn is_secret(&self) -> bool {
        matches!(self, Self::Secret | Self::SecretText | Self::Code)
    }
}

#[derive(Clone, Copy)]
enum Shape {
    Text,
    Address,
    Flag,
    Secret,
    SecretText,
    Code,
}

/// A field with its value, borrowed from the decrypted item.
struct Entry<'a> {
    id: String,
    name: Option<&'a str>,
    value: Cow<'a, str>,
    shape: Shape,
}

#[derive(Default)]
struct Entries<'a>(Vec<Entry<'a>>);

impl<'a> Entries<'a> {
    fn add(&mut self, id: impl Into<String>, value: Option<&'a str>, shape: Shape) {
        if let Some(value) = value.filter(|it| !it.is_empty()) {
            self.0.push(Entry {
                id: id.into(),
                name: None,
                value: value.into(),
                shape,
            });
        }
    }
    fn text(&mut self, id: &str, value: Option<&'a String>) {
        self.add(id, value.map(String::as_str), Shape::Text);
    }
    fn secret(&mut self, id: &str, value: Option<&'a SecretString>) {
        self.add(id, value.map(SecretString::expose), Shape::Secret);
    }
}

/// Every field that has a value, in the order in which it is shown.
fn entries(item: &VaultItem) -> Vec<Entry<'_>> {
    let mut it = Entries::default();
    match &item.data {
        ItemData::Login(login) => {
            it.text("username", login.username.as_ref());
            it.secret("password", login.password.as_ref());
            it.add(
                "totp",
                login.totp.as_ref().map(SecretString::expose),
                Shape::Code,
            );
            for (at, passkey) in login.passkeys.iter().enumerate() {
                let user = passkey.user_name.as_deref().filter(|it| !it.is_empty());
                it.add(
                    format!("passkey/{at}"),
                    user.or(Some(&passkey.rp_id)),
                    Shape::Text,
                );
            }
            for (at, uri) in login.uris.iter().enumerate() {
                it.add(format!("uri/{at}"), Some(&uri.uri), Shape::Address);
            }
        }
        ItemData::ApiKey(key) => {
            it.text("service", key.service.as_ref());
            it.secret("key", key.key.as_ref());
            it.secret("secret", key.secret.as_ref());
            it.text("endpoint", key.endpoint.as_ref());
            for (at, domain) in key.bound_domains.iter().enumerate() {
                it.add(format!("bound_domains/{at}"), Some(domain), Shape::Text);
            }
        }
        ItemData::PaymentCard(card) => {
            it.text("cardholder_name", card.cardholder_name.as_ref());
            it.text("brand", card.brand.as_ref());
            it.secret("number", card.number.as_ref());
            match (&card.exp_month, &card.exp_year) {
                (Some(month), Some(year)) if !month.is_empty() && !year.is_empty() => {
                    it.0.push(Entry {
                        id: "expires".to_owned(),
                        name: None,
                        value: format!("{month:0>2} / {year}").into(),
                        shape: Shape::Text,
                    });
                }
                (month, year) => {
                    it.text("exp_month", month.as_ref());
                    it.text("exp_year", year.as_ref());
                }
            }
            it.secret("security_code", card.security_code.as_ref());
        }
        ItemData::Identity(identity) => add_identity(&mut it, identity),
        ItemData::SshKey(key) => {
            it.text("fingerprint", Some(&key.fingerprint));
            it.text("public_key", Some(&key.public_key));
            it.add(
                "private_key",
                Some(key.private_key.expose()),
                Shape::SecretText,
            );
            it.secret("passphrase", key.passphrase.as_ref());
        }
        ItemData::SecureNote(_) | ItemData::Unknown { .. } => {}
    }
    for (at, field) in item.fields.iter().enumerate() {
        let shape = match field.kind {
            CustomFieldKind::Text => Shape::Text,
            CustomFieldKind::Boolean => Shape::Flag,
            // It has no value of its own.
            CustomFieldKind::Linked => continue,
            CustomFieldKind::Hidden | CustomFieldKind::Other(_) => Shape::Secret,
        };
        if let Some(value) = field.value.as_ref().filter(|it| !it.is_empty()) {
            it.0.push(Entry {
                id: format!("custom/{at}"),
                name: Some(field.name.as_deref().unwrap_or_default()),
                value: value.expose().into(),
                shape,
            });
        }
    }
    it.add(
        "notes",
        item.notes.as_ref().map(SecretString::expose),
        Shape::SecretText,
    );
    it.0
}

fn add_identity<'a>(it: &mut Entries<'a>, identity: &'a Identity) {
    for (id, value) in [
        ("title", &identity.title),
        ("first_name", &identity.first_name),
        ("middle_name", &identity.middle_name),
        ("last_name", &identity.last_name),
        ("username", &identity.username),
        ("company", &identity.company),
        ("email", &identity.email),
        ("phone", &identity.phone),
        ("address1", &identity.address1),
        ("address2", &identity.address2),
        ("address3", &identity.address3),
        ("city", &identity.city),
        ("state", &identity.state),
        ("postal_code", &identity.postal_code),
        ("country", &identity.country),
    ] {
        it.text(id, value.as_ref());
    }
    it.secret("ssn", identity.ssn.as_ref());
    it.secret("passport_number", identity.passport_number.as_ref());
    it.secret("license_number", identity.license_number.as_ref());
}

impl ItemDetail {
    pub(crate) fn new(id: &str, item: &VaultItem, is_deleted: bool, is_confirmed: bool) -> Self {
        let fields = entries(item)
            .into_iter()
            .map(|it| Field {
                id: it.id,
                name: it.name.map(str::to_owned),
                value: match it.shape {
                    Shape::Text => FieldValue::Text(it.value.into_owned()),
                    Shape::Address => FieldValue::Address(it.value.into_owned()),
                    Shape::Flag => FieldValue::Flag(it.value == "true"),
                    Shape::Secret => FieldValue::Secret,
                    Shape::SecretText => FieldValue::SecretText,
                    Shape::Code => FieldValue::Code,
                },
            })
            .collect();
        Self {
            id: id.to_owned(),
            kind: item.data.kind(),
            name: item.name.clone(),
            folder_id: item.folder_id.clone(),
            favorite: item.favorite,
            is_deleted,
            updated_at: item.updated_at,
            needs_confirmation: item.reprompt && !is_confirmed,
            fields,
        }
    }
}

/// One value of an item.
pub(crate) struct Value<'a> {
    pub text: Cow<'a, str>,
    pub is_secret: bool,
    /// `text` is what the codes are made from. It is never shown.
    pub is_code: bool,
}

pub(crate) fn value<'a>(item: &'a VaultItem, field: &str) -> Option<Value<'a>> {
    let entry = entries(item).into_iter().find(|it| it.id == field)?;
    Some(Value {
        text: entry.value,
        is_secret: matches!(entry.shape, Shape::Secret | Shape::SecretText | Shape::Code),
        is_code: matches!(entry.shape, Shape::Code),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(json: serde_json::Value) -> VaultItem {
        let mut whole = serde_json::json!({
            "schema_version": 1, "item_version": 1, "created_at": 1, "updated_at": 2, "name": "x",
        });
        whole
            .as_object_mut()
            .unwrap()
            .extend(json.as_object().unwrap().clone());
        VaultItem::from_json(whole.to_string().as_bytes()).unwrap()
    }

    #[test]
    fn a_detail_never_holds_a_secret() {
        let item = item(serde_json::json!({
            "notes": "SECRET-notes",
            "fields": [
                { "name": "pin", "kind": "hidden", "value": "SECRET-pin" },
                { "name": "new", "kind": "of-a-newer-version", "value": "SECRET-new" },
                { "name": "shop", "kind": "text", "value": "north" },
            ],
            "data": { "login": {
                "username": "jane", "password": "SECRET-password", "totp": "SECRETTOTP",
                "uris": [{ "uri": "https://example.com" }],
            } },
        }));
        let detail = ItemDetail::new("1", &item, false, false);
        let ids: Vec<_> = detail.fields.iter().map(|it| it.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "username", "password", "totp", "uri/0", "custom/0", "custom/1", "custom/2",
                "notes"
            ]
        );
        for field in &detail.fields {
            if let FieldValue::Text(text) | FieldValue::Address(text) = &field.value {
                assert!(!text.contains("SECRET"), "{}", field.id);
            }
        }
        assert_eq!(
            value(&item, "custom/0").map(|it| (it.text.into_owned(), it.is_secret)),
            Some(("SECRET-pin".to_owned(), true))
        );
        assert!(value(&item, "totp").is_some_and(|it| it.is_code));
        assert!(value(&item, "nothing").is_none());
    }

    #[test]
    fn a_card_expires_on_one_day() {
        let card = |data| item(serde_json::json!({ "data": { "payment_card": data } }));
        let whole = card(serde_json::json!({ "exp_month": "4", "exp_year": "2029" }));
        assert_eq!(value(&whole, "expires").unwrap().text, "04 / 2029");
        let half = card(serde_json::json!({ "exp_month": "", "exp_year": "2029" }));
        assert!(value(&half, "expires").is_none());
        assert_eq!(value(&half, "exp_year").unwrap().text, "2029");
    }

    #[test]
    fn every_secret_of_the_other_kinds_is_concealed() {
        for data in [
            serde_json::json!({ "payment_card": { "number": "SECRET", "security_code": "SECRET", "brand": "Visa" } }),
            serde_json::json!({ "api_key": { "key": "SECRET", "secret": "SECRET", "service": "s" } }),
            serde_json::json!({ "identity": { "ssn": "SECRET", "passport_number": "SECRET", "license_number": "SECRET" } }),
            serde_json::json!({ "ssh_key": { "algorithm": "ed25519", "private_key": "SECRET", "passphrase": "SECRET", "public_key": "p", "fingerprint": "f" } }),
        ] {
            let item = item(serde_json::json!({ "data": data }));
            let detail = ItemDetail::new("1", &item, false, true);
            assert!(!detail.fields.is_empty());
            for field in &detail.fields {
                let is_secret = value(&item, &field.id).unwrap().text == "SECRET";
                assert_eq!(field.value.is_secret(), is_secret, "{}", field.id);
            }
        }
    }
}
