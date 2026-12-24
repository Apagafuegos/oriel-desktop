# Oriel for the desktop

The desktop app of Oriel, a password manager for your own server. It is written in Rust with [GPUI](https://gpui.rs) and runs on Linux, macOS and Windows.

## Try it

```bash
cargo run -p oriel-app
```

On Debian or Ubuntu, building needs `libfontconfig-dev libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libx11-xcb-dev`, and running needs a Vulkan driver.

| Variable | What it does |
|---|---|
| `ORIEL_DATA_DIR` | Keeps the files in this folder, for a second account or a test |
| `ORIEL_LANG` | Uses this language, such as `de` |
| `ORIEL_APPEARANCE` | `light`, `dark` or `contrast` instead of what the system says |

## Fingerprint on Linux

Unlocking with a fingerprint needs a reader with an enrolled finger (`fprintd`), a keyring such as GNOME Keyring or KDE Wallet, and the question that Oriel lets polkit ask. When running from source, install the question first:

```bash
sudo install -m644 packaging/linux/com.oriel.desktop.policy /usr/share/polkit-1/actions/
```

## Shortcuts

| Keys (⌘ on macOS) | What they do |
|---|---|
| `Ctrl+F` | Search |
| `↑` `↓` `Enter` | Choose and open an item, also while typing in the search |
| `Ctrl+U` `Ctrl+P` `Ctrl+T` | Copy the user name, the password, the one-time code |
| `Ctrl+N` `Ctrl+E` `Ctrl+S` | Add an item, edit the one that is open, save it |
| `Ctrl+L` | Lock |
| `Esc` | Go back, or clear the search |

## Crates

| Crate | What is in it |
|---|---|
| `oriel-app` | The window and its views |
| `oriel-ui` | The look, the controls and the shortcuts. The only crate that depends on GPUI |
| `oriel-services` | Account, vault, search and synchronization, on threads of their own |
| `oriel-platform` | What differs between the systems: clipboard, crash dumps, folders, fingerprint |

Cryptography and the encrypted store come from [oriel-core](https://github.com/Apagafuegos/oriel-core), the look from [oriel-design](https://github.com/Apagafuegos/oriel-design).

The logos of websites come with the app, so that no server learns which sites are in a vault. `crates/oriel-ui/assets/logos.tsv` is the same file as in [oriel-mobile-android](https://github.com/Apagafuegos/oriel-mobile-android), whose `scripts/logos.py` makes it from [Simple Icons](https://simpleicons.org) (CC0).

What to keep in mind when changing something:

- The interface asks the services with a `Request` and never waits for the answer. Nothing blocks its thread.
- A view never holds a secret that nobody has asked to see. Locking drops the whole vault view.
- Text comes from `locales/`, which has the same keys in every language, or from `oriel-theme`.

## Tests

```bash
export ORIEL_SERVER_BIN=../oriel-server/target/debug/oriel-server
cargo test --workspace
```

Without `ORIEL_SERVER_BIN`, the tests that need a server do nothing. On Linux, the test of the fingerprint needs `dbus-run-session` and `gnome-keyring-daemon`; it uses a bus and a keyring of its own.

A server with a filled vault to look at, which prints how to sign in:

```bash
cargo test -p oriel-services --test demo -- --ignored --nocapture
```
