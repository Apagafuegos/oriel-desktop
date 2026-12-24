//! The desktop app of Oriel.

#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

use oriel_app::{App, texts};

fn main() -> ExitCode {
    oriel_platform::harden();
    texts::load(oriel_platform::language().as_deref());
    // Opens a window and closes it again, to find out whether that works on this computer.
    let is_smoke_test = std::env::args().any(|it| it == "--smoke");
    App::start().run(is_smoke_test)
}
