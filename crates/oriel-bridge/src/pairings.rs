//! The browsers and the machines with agents that the user has paired, and the keys of this app
//! towards them.
//!
//! The keys have to work while the vault is locked, so only the permissions of the file protect
//! them. With them, somebody could pretend to be this app. They open nothing of the vault.

use std::io::Write;
use std::path::PathBuf;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use oriel_ipc_proto::BridgeIdentity;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

use crate::BridgeError;

/// One paired browser, as the user sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Browser {
    pub id: String,
    /// Such as `Firefox`, or `Firefox 2` for another profile.
    pub name: String,
    pub is_connected: bool,
    /// Seconds since 1970.
    pub used_at: i64,
    /// Opens without a question while the vault is open here.
    pub is_trusted: bool,
}

/// One paired machine with agents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Machine {
    pub id: String,
    /// From the pairing. Whatever the machine calls itself later, this one stays.
    pub name: String,
    pub is_connected: bool,
    /// Seconds since 1970.
    pub used_at: i64,
}

/// What a peer was paired as. It cannot change without a new pairing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PeerRole {
    /// Everybody from before there were agents.
    #[default]
    Browser,
    Agent,
}

impl PeerRole {
    // The signature is that of serde.
    #[allow(clippy::trivially_copy_pass_by_ref)]
    fn is_browser(&self) -> bool {
        *self == Self::Browser
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Pairing {
    pub id: String,
    pub name: String,
    /// An older version of this app does not know this field, and then refuses the whole file
    /// instead of taking an agent for a browser.
    #[serde(default, skip_serializing_if = "PeerRole::is_browser")]
    pub role: PeerRole,
    /// Its public keys. Nobody else is this peer.
    peer: String,
    pub used_at: i64,
    pub is_trusted: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    v: u8,
    seeds: String,
    /// Also the machines with agents.
    browsers: Vec<Pairing>,
}

impl Drop for Saved {
    fn drop(&mut self) {
        self.seeds.zeroize();
    }
}

pub(crate) struct Pairings {
    file: PathBuf,
    saved: Option<Saved>,
}

impl Pairings {
    /// The folder of the file belongs to the user alone.
    pub fn open(file: PathBuf) -> Self {
        let saved = std::fs::read(&file).ok().map(Zeroizing::new);
        let saved = saved.and_then(|it| serde_json::from_slice::<Saved>(&it).ok());
        Self {
            file,
            saved: saved.filter(|it| it.v == 1),
        }
    }

    fn all(&self) -> &[Pairing] {
        self.saved.as_ref().map_or(&[], |it| &it.browsers)
    }

    pub fn of(&self, role: PeerRole) -> impl Iterator<Item = &Pairing> {
        self.all().iter().filter(move |it| it.role == role)
    }

    pub fn find(&self, role: PeerRole, id: &str) -> Option<&Pairing> {
        self.of(role).find(|it| it.id == id)
    }

    /// Whose public keys these are.
    pub fn whose(&self, peer: &[u8]) -> Option<&Pairing> {
        let peer = STANDARD.encode(peer);
        self.all().iter().find(|it| it.peer == peer)
    }

    /// The keys of this app. The first pairing makes them.
    pub fn identity(&mut self) -> Result<BridgeIdentity, BridgeError> {
        if let Some(saved) = &self.saved {
            let seeds = STANDARD.decode(saved.seeds.as_bytes()).map(Zeroizing::new);
            let identity = seeds
                .ok()
                .and_then(|it| BridgeIdentity::from_seed_bytes(&it).ok());
            if let Some(identity) = identity {
                return Ok(identity);
            }
        }
        // Without the old keys, no browser would accept this app anyway.
        let identity = BridgeIdentity::generate().map_err(|_| BridgeError::Storage)?;
        self.saved = Some(Saved {
            v: 1,
            seeds: STANDARD.encode(identity.to_seed_bytes().expose()),
            browsers: Vec::new(),
        });
        self.write()?;
        Ok(identity)
    }

    /// Nobody gets the name of somebody else, so that the user can tell them apart.
    pub fn add(
        &mut self,
        role: PeerRole,
        name: &str,
        peer: &[u8],
        now: i64,
    ) -> Result<Pairing, BridgeError> {
        let names: Vec<_> = self.all().iter().map(|it| it.name.to_lowercase()).collect();
        let numbered = (2..).map(|it| format!("{name} {it}"));
        let name = std::iter::once(name.to_owned())
            .chain(numbered)
            .find(|it| !names.contains(&it.to_lowercase()));
        let pairing = Pairing {
            id: Uuid::new_v4().to_string(),
            name: name.unwrap_or_default(),
            role,
            peer: STANDARD.encode(peer),
            used_at: now,
            is_trusted: false,
        };
        self.change(|it| it.push(pairing.clone()))?;
        Ok(pairing)
    }

    pub fn remove(&mut self, role: PeerRole, id: &str) -> Result<(), BridgeError> {
        self.change(|it| it.retain(|it| it.role != role || it.id != id))
    }

    /// Only a browser can be trusted with the vault.
    pub fn trust(&mut self, id: &str, is_trusted: bool) -> Result<(), BridgeError> {
        self.edit(PeerRole::Browser, id, |it| it.is_trusted = is_trusted)
    }

    pub fn used(&mut self, role: PeerRole, id: &str, now: i64) -> Result<(), BridgeError> {
        self.edit(role, id, |it| it.used_at = now)
    }

    fn edit(
        &mut self,
        role: PeerRole,
        id: &str,
        edit: impl FnOnce(&mut Pairing),
    ) -> Result<(), BridgeError> {
        self.find(role, id).ok_or(BridgeError::NotFound)?;
        self.change(|all| {
            if let Some(pairing) = all.iter_mut().find(|it| it.id == id) {
                edit(pairing);
            }
        })
    }

    /// Nothing changes if it cannot be stored.
    fn change(&mut self, change: impl FnOnce(&mut Vec<Pairing>)) -> Result<(), BridgeError> {
        let saved = self.saved.as_mut().ok_or(BridgeError::NotFound)?;
        let before = saved.browsers.clone();
        change(&mut saved.browsers);
        self.write().inspect_err(|_| {
            if let Some(saved) = &mut self.saved {
                saved.browsers = before;
            }
        })
    }

    fn write(&self) -> Result<(), BridgeError> {
        let write = || -> std::io::Result<()> {
            let folder = self.file.parent().unwrap_or(&self.file);
            // Other users cannot read temporary files either.
            let mut file = tempfile::NamedTempFile::new_in(folder)?;
            file.write_all(&Zeroizing::new(serde_json::to_vec(&self.saved)?))?;
            file.as_file().sync_all()?;
            file.persist(&self.file)?;
            Ok(())
        };
        write().map_err(|_| BridgeError::Storage)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn browsers_and_keys_survive_a_restart() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("browsers.json");
        let mut it = Pairings::open(file.clone());
        let identity = it.identity().unwrap().public();
        let first = it.add(PeerRole::Browser, "Firefox", &[1], 10).unwrap();
        let second = it.add(PeerRole::Browser, "Firefox", &[2], 20).unwrap();
        it.trust(&second.id, true).unwrap();
        it.used(PeerRole::Browser, &first.id, 30).unwrap();

        let mut it = Pairings::open(file);
        assert_eq!(it.identity().unwrap().public(), identity);
        let first = it.whose(&[1]).unwrap().clone();
        assert_eq!((first.name.as_str(), first.used_at), ("Firefox", 30));
        assert_eq!(it.whose(&[2]).unwrap().name, "Firefox 2");
        assert!(it.whose(&[2]).unwrap().is_trusted);
        it.remove(PeerRole::Browser, &first.id).unwrap();
        assert!(it.whose(&[1]).is_none());
        assert_eq!(it.trust(&first.id, true), Err(BridgeError::NotFound));
    }

    #[test]
    fn pairings_from_before_there_were_agents_are_browsers() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("browsers.json");
        let mut it = Pairings::open(file.clone());
        it.identity().unwrap();
        it.add(PeerRole::Browser, "Firefox", &[1], 10).unwrap();
        // Nothing has changed for them in the file, so an older version reads it as well.
        assert!(!std::fs::read_to_string(&file).unwrap().contains("role"));
        let it = Pairings::open(file);
        assert_eq!(it.whose(&[1]).unwrap().role, PeerRole::Browser);
    }

    #[test]
    fn an_agent_stays_an_agent() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("browsers.json");
        let mut it = Pairings::open(file.clone());
        it.identity().unwrap();
        let browser = it.add(PeerRole::Browser, "Build", &[1], 10).unwrap();
        // With another name than the browser, whatever it says.
        let agent = it.add(PeerRole::Agent, "BUILD", &[2], 10).unwrap();
        assert_eq!(agent.name, "BUILD 2");

        let mut it = Pairings::open(file);
        assert_eq!(it.whose(&[2]).unwrap().role, PeerRole::Agent);
        assert!(it.find(PeerRole::Browser, &agent.id).is_none());
        assert_eq!(it.trust(&agent.id, true), Err(BridgeError::NotFound));
        // Neither can be removed as the other.
        it.remove(PeerRole::Browser, &agent.id).unwrap();
        it.remove(PeerRole::Agent, &browser.id).unwrap();
        assert_eq!(it.all().len(), 2);
    }
}
