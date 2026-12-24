//! Brings the changes of the server into the store.

use oriel_store::sync::RemoteItemDelta;
use serde::Deserialize;
use uuid::Uuid;

use crate::ServiceError;
use crate::records::{bytes, folder_row};
use crate::vault::Vault;

const PAGE_SIZE: usize = 500;

#[derive(Deserialize)]
pub struct Page {
    items: Vec<Row>,
    folders: Vec<Row>,
    latest_revision: u64,
    has_more: bool,
}

/// What items and folders have in common, which is all that matters here.
#[derive(Deserialize)]
struct Row {
    id: Uuid,
    revision_id: u64,
    #[serde(with = "bytes")]
    envelope: Vec<u8>,
    deleted_at: Option<i64>,
    updated_at: i64,
    #[serde(default)]
    collection_id: Option<Uuid>,
}

impl Row {
    fn into_delta(self, item_id: String) -> RemoteItemDelta {
        RemoteItemDelta {
            item_id,
            collection_id: self.collection_id.map(|it| it.to_string()),
            ciphertext: self.envelope,
            server_revision: self.revision_id,
            // Known once it is decrypted.
            item_version: 0,
            deleted_at: self.deleted_at,
            updated_at: self.updated_at,
            domains: Vec::new(),
        }
    }
}

pub fn path(since: u64) -> String {
    format!("sync?since={since}&limit={PAGE_SIZE}")
}

/// What a page has done.
pub struct Applied {
    pub has_changes: bool,
    /// Where the next page starts, if there is one.
    pub next: Option<u64>,
}

/// Stores one page. `since` is what was asked for.
pub fn apply(
    vault: &Vault,
    user_id: &str,
    since: u64,
    page: Page,
) -> Result<Applied, ServiceError> {
    let has_changes = !page.items.is_empty() || !page.folders.is_empty();
    // Without a newer revision, the same page would come again forever.
    if page.has_more && page.latest_revision <= since {
        return Err(ServiceError::Server);
    }
    let folders = page.folders.into_iter().map(|it| {
        let id = folder_row(&it.id.to_string());
        it.into_delta(id)
    });
    let items = page.items.into_iter().map(|it| {
        let id = it.id.to_string();
        it.into_delta(id)
    });
    let mut changes: Vec<_> = folders.chain(items).collect();
    // The store remembers the highest revision after every change. In this order, a crash in
    // between leaves nothing out.
    changes.sort_by_key(|it| it.server_revision);
    for change in changes {
        vault.apply(user_id, change)?;
    }
    if page.latest_revision > since {
        vault.set_cursor(page.latest_revision)?;
    }
    Ok(Applied {
        has_changes,
        next: page.has_more.then_some(page.latest_revision),
    })
}
