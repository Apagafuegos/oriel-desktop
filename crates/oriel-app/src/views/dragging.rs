//! Items that the user drags to a folder or a tag.

use std::rc::Rc;
use std::sync::Arc;

use oriel_services::{Index, ItemSummary};
use oriel_ui::gpui::prelude::*;
use oriel_ui::gpui::{Context, Pixels, Point, SharedString, Window, div};
use oriel_ui::{Px, Typeset, palette, radius, space, typography, u};

use crate::texts::{Text, count};

pub struct Dragged {
    pub index: Arc<Index>,
    /// Positions in the index.
    pub items: Rc<[usize]>,
}

impl Dragged {
    pub fn items(&self) -> impl Iterator<Item = &ItemSummary> {
        self.items.iter().map(|it| &self.index.items[*it])
    }

    pub fn ids(&self) -> Vec<String> {
        self.items().map(|it| it.id.clone()).collect()
    }

    pub fn label(&self) -> SharedString {
        match &*self.items {
            [item] => self.index.items[*item].name.clone().into(),
            items => count(Text::PickCount, items.len()),
        }
    }
}

/// What is under the pointer meanwhile.
pub struct DragChip {
    pub label: SharedString,
    /// Where in the row the user has taken it. The chip is drawn from the corner of the row.
    pub grip: Point<Pixels>,
}

impl Render for DragChip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let it = palette(cx);
        let chip = div()
            .max_w(u(Px(240.0)))
            .px(u(space::X3))
            .py(u(space::X2))
            .rounded(u(radius::MD))
            .shadow_lg()
            .border_1()
            .border_color(it.border_control)
            .bg(it.surface_raised)
            .text_color(it.text_default)
            .typeset(&typography::LABEL)
            .truncate()
            .child(self.label.clone());
        // Beside the pointer, so that the place below stays readable.
        div()
            .pl(self.grip.x)
            .pt(self.grip.y)
            .child(div().pl(u(space::X3)).pt(u(space::X3)).child(chip))
    }
}
