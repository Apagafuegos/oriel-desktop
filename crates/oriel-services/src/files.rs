//! The files next to the encrypted store. None of them holds anything of the vault.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::ServiceError;

/// The folder of this application. Only the user can read it.
#[derive(Clone)]
pub struct Files {
    folder: PathBuf,
    /// Held for as long as the app runs. Two of them would use up each other's tokens, which the
    /// server takes for theft.
    _lock: Arc<fs::File>,
}

impl Files {
    pub fn open(folder: &Path) -> Result<Self, ServiceError> {
        fs::create_dir_all(folder).map_err(|_| ServiceError::Storage)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(folder, fs::Permissions::from_mode(0o700))
                .map_err(|_| ServiceError::Storage)?;
        }
        let lock = fs::File::create(folder.join("lock")).map_err(|_| ServiceError::Storage)?;
        lock.try_lock().map_err(|error| match error {
            fs::TryLockError::WouldBlock => ServiceError::AlreadyRunning,
            fs::TryLockError::Error(_) => ServiceError::Storage,
        })?;
        Ok(Self {
            folder: folder.to_owned(),
            _lock: Arc::new(lock),
        })
    }

    /// The encrypted store of one user. Accounts never share one.
    pub fn store(&self, user_id: &str) -> PathBuf {
        self.folder.join(format!("vault-{user_id}-2.db"))
    }

    /// Deletes the store from before `oriel-core` 0.6. Opening it now would empty it but keep its
    /// place in the changes of the server, so nothing would ever come back. It only had copies of
    /// what the server has.
    pub fn remove_old_store(&self, user_id: &str) -> Result<(), ServiceError> {
        Self::remove_store(&self.folder.join(format!("vault-{user_id}.db")))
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
        serde_json::from_slice(&fs::read(self.folder.join(name)).ok()?).ok()
    }

    /// Replaces the file in one step, so that a crash leaves the old or the new one.
    pub fn write(&self, name: &str, value: &impl Serialize) -> Result<(), ServiceError> {
        let content = serde_json::to_vec(value).map_err(|_| ServiceError::Storage)?;
        self.replace(name, &content)
    }

    fn replace(&self, name: &str, content: &[u8]) -> Result<(), ServiceError> {
        let write = || -> std::io::Result<()> {
            // Other users cannot read temporary files either.
            let mut file = tempfile::NamedTempFile::new_in(&self.folder)?;
            file.write_all(content)?;
            file.as_file().sync_all()?;
            file.persist(self.folder.join(name))?;
            Ok(())
        };
        write().map_err(|_| ServiceError::Storage)
    }

    /// The lines of a file that grows with [`append`](Self::append). Empty if there is none.
    pub fn lines(&self, name: &str) -> Vec<String> {
        let content = fs::read(self.folder.join(name)).unwrap_or_default();
        let text = String::from_utf8_lossy(&content);
        let lines = text.lines().filter(|it| !it.is_empty());
        lines.map(str::to_owned).collect()
    }

    /// Adds lines at the end of a file, or creates it. After a crash, the last one can be
    /// incomplete.
    pub fn append(&self, name: &str, lines: &[String]) -> Result<(), ServiceError> {
        let mut options = fs::OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let write = || -> std::io::Result<()> {
            options
                .open(self.folder.join(name))?
                .write_all(joined(lines).as_bytes())
        };
        write().map_err(|_| ServiceError::Storage)
    }

    /// Replaces all lines of such a file.
    pub fn write_lines(&self, name: &str, lines: &[String]) -> Result<(), ServiceError> {
        self.replace(name, joined(lines).as_bytes())
    }

    pub fn remove(&self, name: &str) -> Result<(), ServiceError> {
        Self::remove_path(&self.folder.join(name))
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

/// Every line begins with its own break, so that an incomplete one ends there.
fn joined(lines: &[String]) -> String {
    lines.iter().flat_map(|it| ["\n", it]).collect()
}
