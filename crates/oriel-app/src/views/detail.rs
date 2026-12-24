//! One item: all its fields, with the secret ones concealed until the user asks for them.

use oriel_services::ItemDetail;
use oriel_services::requests::GetDetail;
use oriel_ui::gpui::prelude::*;
use oriel_ui::gpui::{Context, Entity, EventEmitter, SharedString, Window, div};

use crate::Services;
use crate::copying::Copying;

pub enum DetailEvent {
    Back,
}
impl EventEmitter<DetailEvent> for Detail {}

pub struct Detail {
    services: Services,
    copying: Entity<Copying>,
    item_id: String,
    item: Option<ItemDetail>,
    error: Option<SharedString>,
    /// Shows a button that goes back to the list.
    pub can_go_back: bool,
}

impl Detail {
    pub fn new(
        services: Services,
        copying: Entity<Copying>,
        item_id: String,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            services,
            copying,
            item_id,
            item: None,
            error: None,
            can_go_back: false,
        };
        this.load(cx);
        this
    }

    /// Reads the item again, as after a change of the vault.
    pub fn load(&mut self, cx: &mut Context<Self>) {
        let item = self.services.call(GetDetail(self.item_id.clone()));
        cx.spawn(async move |this, cx| {
            let item = item.await;
            let _ = this.update(cx, |this, cx| {
                this.item = item.ok();
                cx.notify();
            });
        })
        .detach();
    }

    /// Copies the first of these fields that the item has.
    pub fn copy_first(&mut self, _fields: &[&str], _cx: &mut Context<Self>) {}
}

impl Render for Detail {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}
