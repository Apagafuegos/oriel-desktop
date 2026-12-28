//! The look of Oriel and the controls that every view is made of.
//!
//! Views reach GPUI through this crate, so that a new version of it is dealt with in one place.

mod assets;
mod controls;
mod field;
mod form;
pub mod keymap;
mod logos;
pub mod motion;
mod secret;
mod theme;
mod tile;

pub use controls::{Button, ButtonKind, IconButton, focus_ring, icon, mark, notice, tooltip};
pub use field::{TextField, masked_input, text_input};
pub use form::{Checkbox, Choices, Mark, TextArea, check, text_area};
pub use gpui;
pub use gpui_component::Root;
pub use gpui_component::input::{InputEvent, InputState, TextareaState};
pub use gpui_component::scroll::Scrollbar;
pub use logos::{Logo, host_of};
pub use motion::Moves;
pub use oriel_theme::{Px, i18n, radius, space, typography};
pub use secret::{conceal_later, concealed};
pub use theme::{Appearance, MONO, Palette, SANS, Typeset, palette, set_appearance, set_scale, u};
pub use tile::{Look, pill, ring, tile};

use gpui::{App, AppContext};

/// Runs the app until its last window is closed. `setup` opens the first one.
pub fn run(setup: impl FnOnce(&mut App) + 'static) {
    gpui_platform::application()
        .with_assets(assets::Assets)
        .run(move |cx| {
            init(cx);
            setup(cx);
        });
}

/// Has to be done before anything is shown. [`run`] does it, tests have to do it themselves.
pub fn init(cx: &mut App) {
    gpui_component::init(cx);
    assets::load_fonts(cx);
    // Takes a moment, which would otherwise be the first one of the vault.
    cx.background_spawn(async { logos::load() }).detach();
    set_appearance(Appearance::System, cx);
}
