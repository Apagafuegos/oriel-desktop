use gpui::prelude::*;
use gpui::{
    App, BoxShadow, ClickEvent, Div, ElementId, Hsla, Role, SharedString, StyleRefinement, Svg,
    Window, div, point, px, svg,
};
use gpui_component::tooltip::Tooltip;
use oriel_theme::{Px, radius, space, typography};

use crate::{Typeset, palette, u};

type OnClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// One of the icons of `oriel-theme`, such as `item.login`, in the color of the text.
#[must_use]
pub fn icon(name: &'static str, color: Hsla) -> Svg {
    svg()
        .path(name)
        .flex_none()
        .size(u(space::X5))
        .text_color(color)
}

/// The logo. `sides` and `middle` depend on what it stands on.
#[must_use]
pub fn mark(size: Px, sides: Hsla, middle: Hsla) -> Div {
    let part = |path: &'static str, color| {
        svg()
            .path(path)
            .absolute()
            .inset_0()
            .size_full()
            .text_color(color)
    };
    div()
        .relative()
        .flex_none()
        .size(u(size))
        .child(part("mark/sides", sides))
        .child(part("mark/middle", middle))
}

/// A ring with a gap of the color behind it, so that it shows on every ground.
#[must_use]
pub fn focus_ring(ring: Hsla, ground: Hsla) -> Vec<BoxShadow> {
    [(ring, 4.0), (ground, 2.0)]
        .into_iter()
        .map(|(color, spread)| BoxShadow {
            color,
            offset: point(px(0.0), px(0.0)),
            blur_radius: px(0.0),
            spread_radius: px(spread),
            inset: false,
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    /// The one thing that most people want on this screen.
    Primary,
    Secondary,
    /// Looks like a link.
    Quiet,
    /// Takes something away.
    Danger,
}

/// A button with text.
#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    label: SharedString,
    icon: Option<&'static str>,
    kind: ButtonKind,
    is_wide: bool,
    is_disabled: bool,
    on_click: Option<OnClick>,
}

impl Button {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, kind: ButtonKind) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon: None,
            kind,
            is_wide: false,
            is_disabled: false,
            on_click: None,
        }
    }
    /// Before the label.
    #[must_use]
    pub fn icon(mut self, name: &'static str) -> Self {
        self.icon = Some(name);
        self
    }
    /// As wide as what it is in.
    #[must_use]
    pub fn wide(mut self) -> Self {
        self.is_wide = true;
        self
    }
    #[must_use]
    pub fn disabled(mut self, is_disabled: bool) -> Self {
        self.is_disabled = is_disabled;
        self
    }
    #[must_use]
    pub fn on_click(mut self, run: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Box::new(run));
        self
    }
}

impl RenderOnce for Button {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let it = palette(cx);
        let kind = self.kind;
        let name = self.id.clone();
        div()
            .id(self.id)
            // For tests, which can only click where they know something is.
            .debug_selector(move || name.to_string())
            .role(Role::Button)
            .aria_label(self.label.clone())
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .min_h(u(Px(40.0)))
            .px(u(space::X4))
            .py(u(space::X2))
            .rounded(u(radius::MD))
            .border_1()
            .border_color(gpui::transparent_black())
            .typeset(&typography::LABEL)
            .text_center()
            .when(self.is_wide, Styled::w_full)
            .map(|this| match kind {
                ButtonKind::Primary => this.bg(it.primary_bg).text_color(it.primary_fg),
                ButtonKind::Secondary => this
                    .bg(it.surface_raised)
                    .border_color(it.border_control)
                    .text_color(it.text_default),
                ButtonKind::Quiet => this.text_color(it.text_brand),
                ButtonKind::Danger => this
                    .bg(it.surface_raised)
                    .border_color(it.danger)
                    .text_color(it.danger),
            })
            .when(self.is_disabled, |this| this.opacity(0.6))
            .when(!self.is_disabled, |this| {
                this.tab_index(0)
                    .cursor_pointer()
                    .hover(move |this| match kind {
                        ButtonKind::Primary => this.bg(it.primary_hover),
                        _ => this.bg(it.surface_subtle),
                    })
                    .active(move |this| match kind {
                        ButtonKind::Primary => this.bg(it.primary_pressed),
                        _ => this.bg(it.surface_selected),
                    })
                    .focus_visible(move |this| this.shadow(focus_ring(it.focus, it.surface_base)))
                    .when_some(self.on_click, |this, run| this.on_click(run))
            })
            .gap(u(space::X2))
            .children(self.icon.map(|name| {
                let color = match kind {
                    ButtonKind::Primary => it.primary_fg,
                    ButtonKind::Secondary => it.text_default,
                    ButtonKind::Quiet => it.text_brand,
                    ButtonKind::Danger => it.danger,
                };
                icon(name, color).size(u(Px(18.0)))
            }))
            .child(self.label)
    }
}

/// A button with only an icon. Its label is there for the tooltip and for screen readers.
#[derive(IntoElement)]
pub struct IconButton {
    id: ElementId,
    icon: &'static str,
    label: SharedString,
    tip: Option<SharedString>,
    keys: Option<SharedString>,
    style: StyleRefinement,
    on_click: Option<OnClick>,
}

impl IconButton {
    pub fn new(
        id: impl Into<ElementId>,
        icon: &'static str,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            icon,
            label: label.into(),
            tip: None,
            keys: None,
            style: StyleRefinement::default(),
            on_click: None,
        }
    }
    /// What the tooltip says, where the label would say more than people see already.
    #[must_use]
    pub fn tip(mut self, tip: impl Into<SharedString>) -> Self {
        self.tip = Some(tip.into());
        self
    }
    /// The shortcut that does the same, such as `Ctrl+L`.
    #[must_use]
    pub fn keys(mut self, keys: impl Into<SharedString>) -> Self {
        self.keys = Some(keys.into());
        self
    }
    #[must_use]
    pub fn on_click(mut self, run: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Box::new(run));
        self
    }
}

impl Styled for IconButton {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for IconButton {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let it = palette(cx);
        let tip = self.tip.unwrap_or_else(|| self.label.clone());
        let tip: SharedString = match &self.keys {
            Some(keys) => format!("{tip} ({keys})").into(),
            None => tip,
        };
        // Has a new name when the icon changes, so that a tooltip never says what a click has just
        // done.
        let hover = div()
            .id(self.icon)
            .absolute()
            .inset_0()
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx));
        let mut this = div()
            .id(self.id)
            .role(Role::Button)
            .aria_label(self.label)
            .when_some(self.keys, |this, keys| this.aria_keyshortcuts(keys))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(u(space::X8))
            .rounded(u(radius::MD))
            .tab_index(0)
            .cursor_pointer()
            .hover(move |this| this.bg(it.surface_subtle))
            .active(move |this| this.bg(it.surface_selected))
            .focus_visible(move |this| this.shadow(focus_ring(it.focus, it.surface_base)))
            .relative()
            .when_some(self.on_click, |this, run| this.on_click(run))
            .child(icon(self.icon, it.text_muted))
            .child(hover);
        this.style().refine(&self.style);
        this
    }
}

/// Something that went wrong, next to where it did.
#[must_use]
pub fn notice(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    cx: &App,
) -> gpui::Stateful<Div> {
    let text = text.into();
    let it = palette(cx);
    div()
        .id(id)
        .role(Role::Alert)
        .aria_label(text.clone())
        .flex()
        .gap(u(space::X2))
        .typeset(&typography::LABEL)
        .text_color(it.danger)
        .child(icon("state.error", it.danger).size(u(Px(18.0))))
        .child(div().min_w_0().flex_1().child(text))
}

/// For `.tooltip()` of an element that shows no text itself.
pub fn tooltip(
    text: impl Into<SharedString>,
) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
    let text = text.into();
    move |window, cx| Tooltip::new(text.clone()).build(window, cx)
}
