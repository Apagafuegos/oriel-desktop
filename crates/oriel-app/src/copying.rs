//! Copies values of items, and removes the secret ones from the clipboard again.

use std::sync::Arc;
use std::time::Duration;

use oriel_platform::{Cleared, Clipboard};
use oriel_services::requests::Reveal;
use oriel_ui::gpui::{App, AppContext, Context, EventEmitter, SharedString, Task};

use crate::Services;
use crate::texts::{Message, copied, error_text, m, seconds};

const CLEAR_AFTER: Duration = Duration::from_secs(30);

/// Something to tell the user for a moment.
#[derive(Clone)]
pub struct Told(pub SharedString);

pub struct Copying {
    services: Services,
    clipboard: Arc<Clipboard>,
    /// Clears the clipboard later. Copying again starts anew.
    clearing: Option<Task<()>>,
}
impl EventEmitter<Told> for Copying {}

impl Copying {
    pub fn new(services: Services, cx: &mut Context<Self>) -> Self {
        cx.on_app_quit(|this, cx| this.clear(cx)).detach();
        Self {
            services,
            clipboard: Arc::default(),
            clearing: None,
        }
    }

    pub fn copy(
        &mut self,
        item_id: &str,
        field: &str,
        label: SharedString,
        is_secret: bool,
        cx: &mut Context<Self>,
    ) {
        let value = self.services.call(Reveal {
            item_id: item_id.to_owned(),
            field: field.to_owned(),
        });
        let clipboard = self.clipboard.clone();
        cx.spawn(async move |this, cx| {
            let text = match value.await {
                Ok(text) => {
                    let copy = move || clipboard.copy(&text, is_secret);
                    match cx.background_spawn(async move { copy() }).await {
                        Ok(()) if is_secret => {
                            let clears = seconds(Message::ClipboardClearsIn, CLEAR_AFTER.as_secs());
                            format!("{}. {clears}", copied(&label)).into()
                        }
                        Ok(()) => copied(&label),
                        Err(_) => error_text(oriel_services::ServiceError::Stopped),
                    }
                }
                Err(error) => error_text(error),
            };
            let _ = this.update(cx, |this, cx| {
                this.clearing = is_secret.then(|| {
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(CLEAR_AFTER).await;
                        let Ok(clear) = this.update(cx, |this, cx| this.clear(cx)) else {
                            return;
                        };
                        clear.await;
                    })
                });
                cx.emit(Told(text));
            });
        })
        .detach();
    }

    /// Clears at once, as when the vault is locked.
    pub fn clear(&mut self, cx: &mut Context<Self>) -> Task<()> {
        let clipboard = self.clipboard.clone();
        let cleared = cx.background_spawn(async move { clipboard.clear() });
        cx.spawn(async move |this, cx| {
            let text = match cleared.await {
                Cleared::Done => m(Message::ClipboardCleared),
                Cleared::Unknown => m(Message::ClipboardNotCleared),
                Cleared::Nothing | Cleared::Replaced => return,
            };
            let _ = this.update(cx, |_, cx| cx.emit(Told(text)));
        })
    }
}

/// How a shortcut is written on this system.
pub fn keys(key: &str, _: &App) -> SharedString {
    if cfg!(target_os = "macos") {
        format!("⌘{key}").into()
    } else {
        format!("Ctrl+{key}").into()
    }
}
