//! The open vault: its keys and the encrypted store. Whatever needs either goes through here, so
//! that locking takes both away from everybody at once.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use oriel_crypto::{SecretVec, UserKey, UserSubkeys};
use oriel_domain::models::{Folder, ItemData, ItemSummary, VaultItem};
use oriel_domain::totp::{parse_otp, totp_at};
use oriel_store::sync::{RemoteItemDelta, SyncOutcome};
use oriel_store::{StoredItem, VaultStore};
use zeroize::Zeroizing;

use crate::detail::{ItemDetail, value};
use crate::records::{Record, folder_id};
use crate::{Secret, ServiceError, now_ms};

/// Decrypted at once. Locking has to wait no longer than for one of these.
const CHUNK: usize = 200;
/// How long the master password counts for an item that asks for it.
const CONFIRMED_FOR: Duration = Duration::from_secs(5 * 60);

/// Names, user names and addresses of everything in the vault. Nothing secret, but still private:
/// drop it when the vault is locked.
#[derive(Clone, Default)]
pub struct Index {
    /// By name. Includes the trash.
    pub items: Vec<ItemSummary>,
    /// By name.
    pub folders: Vec<FolderName>,
    /// Items that cannot be read.
    pub damaged: usize,
}

#[derive(Clone, PartialEq, Eq)]
pub struct FolderName {
    pub id: String,
    pub name: String,
}

/// A one-time code.
pub struct Code {
    pub text: Secret,
    pub remaining_secs: u64,
    pub period_secs: u64,
}

struct Open {
    user_id: String,
    subkeys: UserSubkeys,
    store: VaultStore,
    /// When the user has entered the master password for an item.
    confirmed: HashMap<String, Instant>,
    /// Right after the master password, the user can turn on the fingerprint without entering it
    /// again. Until [`CONFIRMED_FOR`] has passed.
    fresh_key: Option<(UserKey, Instant)>,
}

#[derive(Default)]
pub struct Vault {
    open: Mutex<Option<Box<Open>>>,
    /// Goes up when the vault is locked, so that nothing begun before can open it after.
    epoch: AtomicU64,
}

impl Vault {
    /// A panic elsewhere must not keep the vault from being locked.
    fn guard(&self) -> MutexGuard<'_, Option<Box<Open>>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn with<R>(
        &self,
        run: impl FnOnce(&mut Open) -> Result<R, ServiceError>,
    ) -> Result<R, ServiceError> {
        let mut guard = self.guard();
        let open = guard.as_deref_mut().ok_or(ServiceError::VaultLocked)?;
        // Every synchronization comes through here, so the key does not stay much longer.
        open.fresh_key.take_if(|it| it.1.elapsed() >= CONFIRMED_FOR);
        run(open)
    }

    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }

    pub fn is_open(&self) -> bool {
        self.guard().is_some()
    }

    /// `epoch` is from before the password was checked. If the vault was locked since then, it
    /// stays locked. `by_password` is false after a fingerprint.
    pub fn open(
        &self,
        epoch: u64,
        user_id: &str,
        user_key: &UserKey,
        store: &Path,
        by_password: bool,
    ) -> Result<(), ServiceError> {
        let opened = Box::new(Open {
            user_id: user_id.to_owned(),
            subkeys: user_key
                .derive_subkeys()
                .map_err(|_| ServiceError::Damaged)?,
            store: VaultStore::open(store, user_key)?,
            confirmed: HashMap::new(),
            fresh_key: by_password
                .then(|| copy_of(user_key))
                .transpose()?
                .map(|it| (it, Instant::now())),
        });
        let mut guard = self.guard();
        if self.epoch() != epoch {
            return Err(ServiceError::VaultLocked);
        }
        *guard = Some(opened);
        Ok(())
    }

    /// The key itself, shortly after the master password. `None` later.
    pub fn fresh_key(&self) -> Result<Option<UserKey>, ServiceError> {
        self.with(|it| it.fresh_key.as_ref().map(|it| copy_of(&it.0)).transpose())
    }

    /// Closes the store and erases the keys. Returns whether the vault was open.
    pub fn lock(&self) -> bool {
        self.epoch.fetch_add(1, Ordering::SeqCst);
        let Some(mut open) = self.guard().take() else {
            return false;
        };
        open.store.lock();
        true
    }

    /// Encrypts something that is not an item, with the key of the vault.
    pub fn seal(&self, record: Record<'_>, plaintext: &[u8]) -> Result<Vec<u8>, ServiceError> {
        self.with(|it| record.seal(it.subkeys.item_wrap_key().as_wrapping_key(), plaintext))
    }

    pub fn open_record(
        &self,
        record: Record<'_>,
        envelope: &[u8],
    ) -> Result<SecretVec, ServiceError> {
        self.with(|it| record.open(it.subkeys.item_wrap_key().as_wrapping_key(), envelope))
    }

    pub fn index(&self) -> Result<Index, ServiceError> {
        let rows = self.with(|it| Ok(it.store.list_items()?))?;
        let mut index = Index::default();
        for chunk in rows.chunks(CHUNK) {
            self.with(|open| {
                for row in chunk {
                    match folder_id(&row.item_id) {
                        Some(_) if row.deleted_at.is_some() => {}
                        Some(id) => index.folders.extend(open.folder(id, row)),
                        None => match open.item(row) {
                            Ok(item) => index.items.push(Open::summary(row, &item)),
                            Err(_) => index.damaged += 1,
                        },
                    }
                }
                Ok(())
            })?;
        }
        index.items.sort_by_cached_key(|it| it.name.to_lowercase());
        index
            .folders
            .sort_by_cached_key(|it| it.name.to_lowercase());
        Ok(index)
    }

    pub fn detail(&self, item_id: &str) -> Result<ItemDetail, ServiceError> {
        self.with(|open| {
            let (row, item) = open.find(item_id)?;
            let is_deleted = row.deleted_at.is_some() || item.deleted_at.is_some();
            let is_confirmed = open.is_confirmed(item_id);
            Ok(ItemDetail::new(item_id, &item, is_deleted, is_confirmed))
        })
    }

    /// One value of an item. For a one-time code, the code of this moment.
    pub fn reveal(&self, item_id: &str, field: &str) -> Result<Secret, ServiceError> {
        self.with(|open| {
            let (_, item) = open.find(item_id)?;
            let value = value(&item, field).ok_or(ServiceError::NotFound)?;
            if value.is_secret && item.reprompt && !open.is_confirmed(item_id) {
                return Err(ServiceError::ConfirmationNeeded);
            }
            if value.is_code {
                return code_of(&value.text).map(|it| it.text);
            }
            Ok(Zeroizing::new(value.text.into_owned()))
        })
    }

    pub fn code(&self, item_id: &str) -> Result<Code, ServiceError> {
        self.with(|open| {
            let (_, item) = open.find(item_id)?;
            if item.reprompt && !open.is_confirmed(item_id) {
                return Err(ServiceError::ConfirmationNeeded);
            }
            let value = value(&item, "totp").ok_or(ServiceError::NotFound)?;
            code_of(&value.text)
        })
    }

    /// The user has just entered the master password for this item.
    pub fn confirm(&self, epoch: u64, item_id: &str) -> Result<(), ServiceError> {
        self.with(|open| {
            // Answers from before the vault was locked open nothing after.
            if self.epoch() != epoch {
                return Err(ServiceError::VaultLocked);
            }
            open.confirmed.insert(item_id.to_owned(), Instant::now());
            Ok(())
        })
    }

    /// The revision up to which this device knows everything.
    pub fn cursor(&self) -> Result<u64, ServiceError> {
        self.with(|it| Ok(it.store.get_last_revision_id()?))
    }

    /// Whether the store has changes that the server never got.
    pub fn has_unsent(&self) -> Result<bool, ServiceError> {
        self.with(|it| Ok(it.store.list_items()?.iter().any(|it| it.local_dirty)))
    }

    pub fn set_cursor(&self, revision: u64) -> Result<(), ServiceError> {
        self.with(|it| Ok(it.store.set_last_revision_id(revision)?))
    }

    /// Stores what the server has sent. Refuses a version older than one that was here before.
    pub fn apply(
        &self,
        user_id: &str,
        mut remote: RemoteItemDelta,
    ) -> Result<SyncOutcome, ServiceError> {
        self.with(|open| {
            if open.user_id != user_id {
                return Err(ServiceError::VaultLocked);
            }
            let row = StoredItem {
                item_id: remote.item_id.clone(),
                collection_id: None,
                ciphertext: std::mem::take(&mut remote.ciphertext),
                server_revision: remote.server_revision,
                base_revision: remote.server_revision,
                highest_item_version: 0,
                local_dirty: false,
                conflict_of: None,
                deleted_at: remote.deleted_at,
                updated_at: remote.updated_at,
            };
            // Damaged ones are stored too, or they would come again with every sync. The version
            // of a deleted item counts as well, because the server keeps its last envelope.
            if folder_id(&row.item_id).is_none()
                && let Ok(item) = open.item(&row)
            {
                remote.item_version = item.item_version;
                remote.domains = Open::summary(&row, &item)
                    .uris
                    .into_iter()
                    .map(|it| it.uri)
                    .collect();
            } else if let Some(known) = open.store.get_item(&row.item_id)? {
                remote.item_version = known.highest_item_version;
            }
            remote.ciphertext = row.ciphertext;
            Ok(open.store.apply_remote_delta(&remote, now_ms())?)
        })
    }
}

impl Open {
    fn is_confirmed(&self, item_id: &str) -> bool {
        self.confirmed
            .get(item_id)
            .is_some_and(|it| it.elapsed() < CONFIRMED_FOR)
    }

    fn find(&self, item_id: &str) -> Result<(StoredItem, VaultItem), ServiceError> {
        // A folder is no item.
        if folder_id(item_id).is_some() {
            return Err(ServiceError::NotFound);
        }
        let row = self
            .store
            .get_item(item_id)?
            .ok_or(ServiceError::NotFound)?;
        let item = self.item(&row)?;
        Ok((row, item))
    }

    fn item(&self, row: &StoredItem) -> Result<VaultItem, ServiceError> {
        let key = self.subkeys.item_wrap_key().as_wrapping_key();
        let json = Record::item(&self.user_id, &row.item_id).open(key, &row.ciphertext)?;
        VaultItem::from_json(json.expose()).map_err(|_| ServiceError::Damaged)
    }

    fn summary(row: &StoredItem, item: &VaultItem) -> ItemSummary {
        let mut summary = ItemSummary::new(&row.item_id, item);
        if let ItemData::SshKey(key) = &item.data {
            summary.subtitle = ssh_name(&key.public_key).map(str::to_owned);
        }
        summary.deleted_at = summary
            .deleted_at
            .or(row.deleted_at.map(oriel_domain::models::UnixMillis));
        summary
    }

    fn folder(&self, id: &str, row: &StoredItem) -> Option<FolderName> {
        let key = self.subkeys.item_wrap_key().as_wrapping_key();
        let json = Record::folder(&self.user_id, id)
            .open(key, &row.ciphertext)
            .ok()?;
        let name = Folder::from_json(json.expose()).ok()?.name;
        Some(FolderName {
            id: id.to_owned(),
            name,
        })
    }
}

fn copy_of(key: &UserKey) -> Result<UserKey, ServiceError> {
    UserKey::try_from_slice(key.expose()).map_err(|_| ServiceError::Damaged)
}

/// What the owner called an SSH key, such as `jane@laptop`, or else its type. Nobody knows a key by
/// its fingerprint.
fn ssh_name(public_key: &str) -> Option<&str> {
    let mut parts = public_key.trim().splitn(3, char::is_whitespace);
    let kind = parts.next().filter(|it| !it.is_empty());
    let comment = parts.nth(1).map(str::trim).filter(|it| !it.is_empty());
    comment.or(kind)
}

fn code_of(saved: &str) -> Result<Code, ServiceError> {
    let config = parse_otp(saved).map_err(|_| ServiceError::Damaged)?;
    let now = u64::try_from(now_ms() / 1000).unwrap_or_default();
    let code = totp_at(&config, now).map_err(|_| ServiceError::Damaged)?;
    Ok(Code {
        text: Zeroizing::new(code.code.expose().to_owned()),
        remaining_secs: code.remaining_secs,
        period_secs: code.period,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ssh_key_goes_by_its_comment() {
        assert_eq!(
            ssh_name("ssh-ed25519 AAAA jane@laptop"),
            Some("jane@laptop")
        );
        assert_eq!(
            ssh_name("ssh-ed25519 AAAA My old key\n"),
            Some("My old key")
        );
        assert_eq!(ssh_name("ssh-ed25519 AAAA "), Some("ssh-ed25519"));
        assert_eq!(ssh_name(""), None);
    }
}
