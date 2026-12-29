# Oriel for the desktop

The desktop app of Oriel, a password manager for your own server. It is written in Rust with [GPUI](https://gpui.rs) and runs on Linux, macOS and Windows.

## Install

Each [release](https://github.com/Apagafuegos/oriel-desktop/releases) has a `.deb` for Debian and Ubuntu, a `.dmg` for macOS and an installer for Windows. The programs are not signed by Apple or Microsoft, so these systems ask before they open them for the first time.

## Connect a browser

The browser needs the [Oriel extension](https://github.com/Apagafuegos/oriel-extension).

1. In Oriel, open Settings and choose “Connect a browser”.
2. In the settings of the extension, choose “Connect the desktop app”.
3. Compare the five words that both of them show, and confirm them on both sides.

From then on, the desktop app unlocks and locks the browser, and “Open and fill” opens the website of a login with the form already filled in. Browsers from Snap or Flatpak are kept apart from other programs, so use the ones from the website of the browser.

## Passkeys in Windows

Windows 11 can offer Oriel wherever a site or an app asks for a passkey, in every browser.

1. In the installer, leave “Use Oriel for passkeys in Windows” ticked. An administrator has to allow it once, because Windows then trusts the certificate that Oriel is signed with.
2. In Oriel, open Settings and choose “Turn on” under “Passkeys in Windows”.
3. In the settings of Windows that open, turn on Oriel.

From then on, Windows can see the site and the user name of each passkey, also while the vault is locked. The passkeys themselves stay in the vault. This needs Windows 11 with the updates since November 2025.

## Import passwords

1. Export your passwords in the other password manager: JSON or CSV from Bitwarden, CSV from Chrome, Edge, Firefox, Safari, 1Password, LastPass, Proton Pass or KeePassXC. Bitwarden can protect the file with a password.
2. In Oriel, open Settings and choose the file under “Import passwords”. It shows what is new, what you already have and what cannot be imported.
3. Choose “Import”, then delete the file if it is not protected.

Folders become tags.

## Folders and tags

To change many items at once, press the button with the tick next to the search and tick them, or use `Ctrl`+click and `Shift`+click (`⌘` on macOS). Then choose their folder and tags, or move them to the trash. The selection stays while you search for more.

The pencil next to “Folders” and “Tags” opens the page that renames, merges and deletes them. Items stay when their folder or tag is deleted.

## Quick search

`Ctrl+Shift+Space` (`⌘⇧Space` on macOS) opens a search over every other window. `Enter` opens the login in the browser and fills it in. The keys can be changed in Settings. On a desktop that lets no program choose keys, make a shortcut there that runs `oriel-desktop --launcher`.

Oriel keeps running for this when its window is closed. Settings has a switch for it.

## Run it from source

```bash
cargo build -p oriel-nm-host   # what browsers start to reach the app
cargo run -p oriel-app
```

On Debian or Ubuntu, building needs `libfontconfig-dev libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libx11-xcb-dev`, and running needs a Vulkan driver.

| Variable | What it does |
|---|---|
| `ORIEL_DATA_DIR` | Keeps the files in this folder, for a second account or a test |
| `ORIEL_RUNTIME_DIR` | Keeps the socket for browsers in this folder. Its path has to be short |
| `ORIEL_LANG` | Uses this language, such as `de` |
| `ORIEL_APPEARANCE` | `light`, `dark` or `contrast` instead of what the system says |

## Fingerprint on Linux

Unlocking with a fingerprint needs a reader with an enrolled finger (`fprintd`), a keyring such as GNOME Keyring or KDE Wallet, and the question that Oriel lets polkit ask. When running from source, install the question first:

```bash
sudo install -m644 packaging/linux/com.oriel.desktop.policy /usr/share/polkit-1/actions/
```

## Packages

```bash
scripts/package.sh
```

This puts the package for the system it runs on into `dist`. A tag such as `v0.1.0` builds all of them and publishes a release.

The package that Windows needs for passkeys is signed with a key of our own, whose certificate is `packaging/windows/oriel.cer`. Only a release has that key. Everything else is signed with one that is thrown away, so do not install it over a release.

## Shortcuts

| Keys (⌘ on macOS) | What they do |
|---|---|
| `Ctrl+F` | Search |
| `↑` `↓` `Enter` | Choose and open an item, also while typing in the search |
| `Ctrl+U` `Ctrl+P` `Ctrl+T` | Copy the user name, the password, the one-time code |
| `Ctrl+N` `Ctrl+E` `Ctrl+S` | Add an item, edit the one that is open, save it |
| `Space` `Ctrl+A` | In the list: select an item, select all of them |
| `Ctrl+L` | Lock |
| `Esc` | Go back, clear the search, or end the selection |

## Crates

| Crate | What is in it |
|---|---|
| `oriel-app` | The window and its views |
| `oriel-ui` | The look, the controls and the shortcuts. The only crate that depends on GPUI |
| `oriel-services` | Account, vault, search and synchronization, on threads of their own. Also decides what agents may do with logins, and keeps the record of it |
| `oriel-bridge` | The other end of the extension: pairing, unlocking together, open and fill. Also pairs machines with agents, which can do none of that |
| `oriel-nm-host` | The small program that browsers start, which passes messages between the extension and the app |
| `oriel-endpoint` | The socket or pipe between that program and the app |
| `oriel-platform` | What differs between the systems: clipboard, crash dumps, folders, fingerprint, the keys for quick search, passkeys for Windows |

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
