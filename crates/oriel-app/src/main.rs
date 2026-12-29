//! The desktop app of Oriel.

#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

use oriel_app::{App, texts};
use oriel_services::Show;

fn main() -> ExitCode {
    oriel_platform::harden();
    texts::load(oriel_platform::language().as_deref());
    let has = |name: &str| std::env::args().any(|it| it == name);
    if has("--unregister-browsers") {
        // For uninstalling.
        oriel_services::unregister_browsers();
        let _ = oriel_platform::passkey_provider().remove();
        return ExitCode::SUCCESS;
    }
    // For desktops that have shortcuts of their own.
    let first = if has("--launcher") {
        Some(Show::Launcher)
    } else if has("--passkeys") {
        // Windows starts the app for a passkey, and says next what it wants.
        None
    } else {
        Some(Show::Window)
    };
    let Some(app) = App::start(first) else {
        return ExitCode::SUCCESS;
    };
    // Opens a window and closes it again, to find out whether that works on this computer.
    app.run(first, has("--smoke"))
}
