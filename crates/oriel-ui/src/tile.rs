//! What an item is recognized by, and the small things that say more about it.

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, Div, Hsla, PathBuilder, Pixels, SharedString, canvas, div, point, px,
    svg,
};
use oriel_theme::{Px, radius, space, typography};

use crate::logos::Logo;
use crate::{Typeset, icon, palette, u};

/// What a [`tile`] shows.
#[derive(Clone)]
pub enum Look {
    Logo(Logo, SharedString),
    /// The first letter of a site without a logo.
    Letter(SharedString),
    Icon(&'static str),
}

/// A square with the logo of a website, its first letter, or the icon of a kind of item.
#[must_use]
pub fn tile(look: Look, size: Px, cx: &App) -> Div {
    let it = palette(cx);
    let square = div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(u(size))
        .rounded(u(Px(size.0 * 0.26)));
    let letter = |letter: SharedString, color: Hsla| {
        div()
            .typeset(&typography::HEADING)
            .text_size(u(Px(size.0 * 0.46)))
            .line_height(u(size))
            .text_color(color)
            .child(letter)
    };
    // Some brands are as light or as dark as the window.
    let edge = it.text_default.opacity(0.12);
    match look {
        Look::Logo(logo, name) => {
            square
                .bg(logo.color)
                .border_1()
                .border_color(edge)
                .child(match logo.image {
                    Some(image) => svg()
                        .path(image)
                        .size(u(Px(size.0 * 0.56)))
                        .text_color(logo.ink)
                        .into_any_element(),
                    None => letter(name, logo.ink).into_any_element(),
                })
        }
        Look::Letter(name) => square
            .bg(it.brand_active)
            .child(letter(name, it.mark_middle)),
        Look::Icon(name) => square
            .bg(it.surface_selected)
            .child(icon(name, it.text_brand).size(u(Px(size.0 * 0.54)))),
    }
}

/// A small label with an icon, such as a tag.
#[must_use]
pub fn pill(image: &'static str, text: impl Into<SharedString>, cx: &App) -> Div {
    let it = palette(cx);
    div()
        .flex()
        .items_center()
        .min_w_0()
        .gap(u(space::X1))
        .px(u(Px(6.0)))
        .py(u(Px(2.0)))
        .rounded(u(radius::SM))
        .bg(it.surface_subtle)
        .typeset(&typography::CAPTION)
        .text_color(it.text_muted)
        .child(icon(image, it.text_muted).size(u(Px(12.0))))
        .child(div().min_w_0().truncate().child(text.into()))
}

/// A ring of which `left` from 0 to 1 is still there. It has to be in something with a size.
#[must_use]
pub fn ring(left: f32, color: Hsla, ground: Hsla) -> AnyElement {
    let draw = move |bounds: Bounds<Pixels>, (), window: &mut gpui::Window, _: &mut App| {
        let width = f32::from(bounds.size.width) * 0.1;
        let length = (f32::from(bounds.size.width) - width) / 2.0;
        let center = bounds.center();
        let at = |turn: f32| {
            let (sin, cos) = (turn * std::f32::consts::TAU).sin_cos();
            point(center.x + px(length * sin), center.y - px(length * cos))
        };
        for (part, color) in [(1.0, ground), (left, color)] {
            if part <= 0.0 {
                continue;
            }
            let mut path = PathBuilder::stroke(px(width));
            path.move_to(at(0.0));
            // Short enough to look round.
            for step in 1..=60_u8 {
                path.line_to(at(part * f32::from(step) / 60.0));
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
        }
    };
    canvas(|_, _, _| (), draw)
        .absolute()
        .size_full()
        .into_any_element()
}
