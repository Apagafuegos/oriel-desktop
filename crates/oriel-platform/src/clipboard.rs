//! Copies secrets so that they do not stay around: out of the clipboard history where the system
//! allows that, and gone from the clipboard again later.

use std::hash::{BuildHasher, RandomState};
use std::sync::{Mutex, MutexGuard, PoisonError};

use zeroize::Zeroizing;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the clipboard cannot be used")]
pub struct ClipboardError;

/// What became of the secret in the clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cleared {
    /// There was none of ours.
    Nothing,
    Done,
    /// The user has copied something else since then, which stays.
    Replaced,
    /// The system does not say what is in there, so it stays. The user has to know.
    Unknown,
}

/// The part of the system that this needs.
trait Board: Send {
    fn set(&mut self, text: &str, is_secret: bool) -> Result<(), ClipboardError>;
    /// `None` if there is something else than text.
    fn get(&mut self) -> Result<Option<Zeroizing<String>>, ClipboardError>;
    fn clear(&mut self) -> Result<(), ClipboardError>;
}

struct State {
    board: Option<Box<dyn Board>>,
    /// Tells the secret that was copied last. Its text is not kept.
    secret: Option<u64>,
}

/// May wait for other programs, so do not use it on the thread of the interface.
pub struct Clipboard {
    /// The same for as long as the app runs, and different every time.
    hasher: RandomState,
    state: Mutex<State>,
}

impl Default for Clipboard {
    fn default() -> Self {
        Self::with(None)
    }
}

impl Clipboard {
    fn with(board: Option<Box<dyn Board>>) -> Self {
        Self {
            hasher: RandomState::new(),
            state: Mutex::new(State {
                board,
                secret: None,
            }),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn copy(&self, text: &str, is_secret: bool) -> Result<(), ClipboardError> {
        let mut state = self.state();
        if state.board.is_none() {
            state.board = Some(Box::new(System::new()?));
        }
        let board = state.board.as_mut().ok_or(ClipboardError)?;
        board.set(text, is_secret)?;
        state.secret = is_secret.then(|| self.hasher.hash_one(text));
        Ok(())
    }

    /// Removes the secret that was copied last, if it is still there.
    pub fn clear(&self) -> Cleared {
        let mut state = self.state();
        let State { board, secret } = &mut *state;
        let (Some(board), Some(ours)) = (board, secret.take()) else {
            return Cleared::Nothing;
        };
        match board.get() {
            Ok(Some(text)) if self.hasher.hash_one(text.as_str()) == ours => match board.clear() {
                Ok(()) => Cleared::Done,
                Err(_) => Cleared::Unknown,
            },
            Ok(_) => Cleared::Replaced,
            Err(_) => Cleared::Unknown,
        }
    }
}

struct System(arboard::Clipboard);

impl System {
    fn new() -> Result<Self, ClipboardError> {
        arboard::Clipboard::new()
            .map(Self)
            .map_err(|_| ClipboardError)
    }
}

impl Board for System {
    fn set(&mut self, text: &str, is_secret: bool) -> Result<(), ClipboardError> {
        let set = self.0.set();
        let set = if is_secret { private(set) } else { set };
        set.text(text).map_err(|_| ClipboardError)
    }

    fn get(&mut self) -> Result<Option<Zeroizing<String>>, ClipboardError> {
        match self.0.get_text() {
            Ok(text) => Ok(Some(Zeroizing::new(text))),
            Err(arboard::Error::ContentNotAvailable) => Ok(None),
            Err(_) => Err(ClipboardError),
        }
    }

    fn clear(&mut self) -> Result<(), ClipboardError> {
        self.0.clear().map_err(|_| ClipboardError)
    }
}

/// Asks clipboard histories, and what copies the clipboard to other computers, to leave it out.
fn private(set: arboard::Set<'_>) -> arboard::Set<'_> {
    #[cfg(target_os = "linux")]
    {
        arboard::SetExtLinux::exclude_from_history(set)
    }
    #[cfg(target_os = "macos")]
    {
        arboard::SetExtApple::exclude_from_history(set)
    }
    #[cfg(windows)]
    {
        use arboard::SetExtWindows;
        set.exclude_from_monitoring()
            .exclude_from_cloud()
            .exclude_from_history()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::Arc;

    use super::*;

    type Content = Result<Option<String>, ClipboardError>;

    #[derive(Clone)]
    struct Fake(Arc<Mutex<Content>>);

    impl Board for Fake {
        fn set(&mut self, text: &str, _: bool) -> Result<(), ClipboardError> {
            *self.0.lock().unwrap() = Ok(Some(text.to_owned()));
            Ok(())
        }
        fn get(&mut self) -> Result<Option<Zeroizing<String>>, ClipboardError> {
            let content = self.0.lock().unwrap().clone();
            content.map(|it| it.map(Zeroizing::new))
        }
        fn clear(&mut self) -> Result<(), ClipboardError> {
            *self.0.lock().unwrap() = Ok(None);
            Ok(())
        }
    }

    fn start() -> (Fake, Clipboard) {
        let fake = Fake(Arc::new(Mutex::new(Ok(None))));
        let clipboard = Clipboard::with(Some(Box::new(fake.clone())));
        (fake, clipboard)
    }

    #[test]
    fn clears_a_secret_once() {
        let (fake, clipboard) = start();
        clipboard.copy("secret", true).unwrap();
        assert_eq!(clipboard.clear(), Cleared::Done);
        assert_eq!(*fake.0.lock().unwrap(), Ok(None));
        assert_eq!(clipboard.clear(), Cleared::Nothing);
    }

    #[test]
    fn leaves_everything_else_alone() {
        let (fake, clipboard) = start();
        clipboard.copy("secret", true).unwrap();
        let newer = Ok(Some("newer".to_owned()));
        *fake.0.lock().unwrap() = newer.clone();
        assert_eq!(clipboard.clear(), Cleared::Replaced);
        assert_eq!(*fake.0.lock().unwrap(), newer);

        clipboard.copy("secret", true).unwrap();
        clipboard.copy("jane", false).unwrap();
        assert_eq!(clipboard.clear(), Cleared::Nothing);
        assert_eq!(*fake.0.lock().unwrap(), Ok(Some("jane".to_owned())));

        clipboard.copy("secret", true).unwrap();
        *fake.0.lock().unwrap() = Err(ClipboardError);
        assert_eq!(clipboard.clear(), Cleared::Unknown);
    }
}
