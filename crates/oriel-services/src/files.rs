//! The files next to the encrypted store. None of them holds anything of the vault.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::ServiceError;

/// The folder of this application. Only the user can read it.
#[derive(Clone)]
pub struct Files(PathBuf);

impl Files {
    pub fn open(folder: &Path) -> Result<Self, ServiceError> {
        fs::create_dir_all(folder).map_err(|_| ServiceError::Storage)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(folder, fs::Permissions::from_mode(0o700))
                .map_err(|_| ServiceError::Storage)?;
        }
        Ok(Self(folder.to_owned()))
    }

    /// The encrypted store of one user. Accounts never share one.
    pub fn store(&self, user_id: &str) -> PathBuf {
        self.0.join(format!("vault-{user_id}.db"))
    }

    /// Deletes a store together with the files that SQLite keeps next to it.
    pub fn remove_store(store: &Path) -> Result<(), ServiceError> {
        for suffix in ["", "-wal", "-shm"] {
            let mut path = store.as_os_str().to_owned();
            path.push(suffix);
            Self::remove_path(Path::new(&path))?;
        }
        Ok(())
    }

    /// `None` if there is no such file, or if another version wrote it.
    pub fn read<T: DeserializeOwned>(&self, name: &str) -> Option<T> {
        serde_json::from_slice(&fs::read(self.0.join(name)).ok()?).ok()
    }

    /// Replaces the file in one step, so that a crash leaves the old or the new one.
    pub fn write(&self, name: &str, value: &impl Serialize) -> Result<(), ServiceError> {
        let write = || -> std::io::Result<()> {
            // Other users cannot read temporary files either.
            let mut file = tempfile::NamedTempFile::new_in(&self.0)?;
            file.write_all(&serde_json::to_vec(value)?)?;
            file.as_file().sync_all()?;
            file.persist(self.0.join(name))?;
            Ok(())
        };
        write().map_err(|_| ServiceError::Storage)
    }

    pub fn remove(&self, name: &str) -> Result<(), ServiceError> {
        Self::remove_path(&self.0.join(name))
    }

    fn remove_path(path: &Path) -> Result<(), ServiceError> {
        match fs::remove_file(path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                Err(ServiceError::Storage)
            }
            _ => Ok(()),
        }
    }
}
