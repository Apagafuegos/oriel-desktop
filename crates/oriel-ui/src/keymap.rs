//! What can be done with the keyboard. GPUI wants its actions in a crate that depends on it, so
//! they are here and not in the app.

use gpui::{App, KeyBinding, actions};

actions!(
    oriel,
    [
        LockVault,
        FocusSearch,
        CopyUsername,
        CopyPassword,
        CopyCode,
        SelectNext,
        SelectPrevious,
        OpenItem,
        GoBack
    ]
);

/// The shortcuts, which are those of Bitwarden where it has the same.
pub fn bind_keys(cx: &mut App) {
    let here = Some("Workspace");
    // Text fields use some of these keys as well. While the search has the focus, ours count.
    let search = Some("Workspace > Search > Input");
    let mut keys = vec![
        KeyBinding::new("secondary-l", LockVault, None),
        KeyBinding::new("secondary-f", FocusSearch, here),
        KeyBinding::new("escape", GoBack, here),
    ];
    for context in [here, search] {
        keys.extend([
            KeyBinding::new("secondary-u", CopyUsername, context),
            KeyBinding::new("secondary-p", CopyPassword, context),
            KeyBinding::new("secondary-t", CopyCode, context),
        ]);
    }
    for context in [Some("Workspace > List"), search] {
        keys.extend([
            KeyBinding::new("down", SelectNext, context),
            KeyBinding::new("up", SelectPrevious, context),
            KeyBinding::new("enter", OpenItem, context),
        ]);
    }
    cx.bind_keys(keys);
}
