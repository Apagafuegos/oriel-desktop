use oriel_ui::IconButton;

use crate::texts::{Message, m};

pub mod agent_approval;
pub mod agents;
mod detail;
pub mod door;
pub mod dragging;
mod form;
pub mod launcher;
mod look;
pub mod nav;
mod organize;
pub mod passkey;
pub mod permit;
mod picked;
mod settings;
pub mod window;
pub mod workspace;

/// The button that shows what is in a password field, or hides it again.
fn eye(id: &'static str, is_shown: bool) -> IconButton {
    let (image, label) = if is_shown {
        ("action.conceal", Message::ActionConceal)
    } else {
        ("action.reveal", Message::ActionReveal)
    };
    IconButton::new(id, image, m(label))
}
