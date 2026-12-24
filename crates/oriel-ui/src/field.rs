use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Entity, Focusable, SharedString, Window, div};
use gpui_component::input::{Input, InputContentType, InputState};
use oriel_theme::{Px, radius, space, typography};

use crate::{Typeset, focus_ring, palette, u};

/// The state of a field for ordinary text.
pub fn text_input<V: 'static>(window: &mut Window, cx: &mut Context<V>) -> Entity<InputState> {
    cx.new(|cx| InputState::new(window, cx))
}

/// The state of a field that shows dots.
pub fn masked_input<V: 'static>(window: &mut Window, cx: &mut Context<V>) -> Entity<InputState> {
    cx.new(|cx| InputState::new(window, cx).masked(true))
}

/// A line of text that the user can change, with its label above.
#[derive(IntoElement)]
pub struct TextField {
    state: Entity<InputState>,
    label: SharedString,
    is_label_hidden: bool,
    is_disabled: bool,
    leading: Option<AnyElement>,
    trailing: Option<AnyElement>,
}

impl TextField {
    pub fn new(state: &Entity<InputState>, label: impl Into<SharedString>) -> Self {
        Self {
            state: state.clone(),
            label: label.into(),
            is_label_hidden: false,
            is_disabled: false,
            leading: None,
            trailing: None,
        }
    }
    /// For a field whose placeholder says it all. Screen readers still get the label.
    #[must_use]
    pub fn label_hidden(mut self) -> Self {
        self.is_label_hidden = true;
        self
    }
    #[must_use]
    pub fn disabled(mut self, is_disabled: bool) -> Self {
        self.is_disabled = is_disabled;
        self
    }
    /// Before the text, such as an icon.
    #[must_use]
    pub fn leading(mut self, it: impl IntoElement) -> Self {
        self.leading = Some(it.into_any_element());
        self
    }
    /// After the text, such as a button that shows a password.
    #[must_use]
    pub fn trailing(mut self, it: impl IntoElement) -> Self {
        self.trailing = Some(it.into_any_element());
        self
    }
}

impl RenderOnce for TextField {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let it = palette(cx);
        let state = self.state.read(cx);
        let is_focused = state.focus_handle(cx).is_focused(window);
        let is_masked = state.presentation().is_masked();
        let input = Input::new(&self.state)
            .appearance(false)
            .aria_label(self.label.clone())
            .disabled(self.is_disabled)
            .px_0()
            .typeset(&typography::BODY)
            .when(is_masked, |this| {
                this.content_type(InputContentType::Password)
            });
        div()
            .flex()
            .flex_col()
            .w_full()
            .gap(u(space::X1))
            .when(!self.is_label_hidden, |this| {
                this.child(
                    div()
                        .typeset(&typography::LABEL)
                        .text_color(it.text_muted)
                        .child(self.label),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(space::X2))
                    .h(u(Px(40.0)))
                    .pl(u(space::X3))
                    .pr(u(if self.trailing.is_some() {
                        space::X1
                    } else {
                        space::X3
                    }))
                    .rounded(u(radius::MD))
                    .border_1()
                    .border_color(it.border_control)
                    .bg(it.surface_raised)
                    .when(is_focused, |this| {
                        this.shadow(focus_ring(it.focus, it.surface_base))
                    })
                    .children(self.leading)
                    .child(div().flex_1().min_w_0().child(input))
                    .children(self.trailing),
            )
    }
}
