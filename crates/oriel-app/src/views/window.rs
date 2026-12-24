//! The window of the logo opens into the vault, and closes over it.

use oriel_ui::gpui::prelude::*;
use oriel_ui::gpui::{
    AnyElement, App, Bounds, Div, Hsla, PathBuilder, Pixels, Window, canvas, div, point, px,
};
use oriel_ui::{motion, palette};

use super::door::{MARK, SIDE, WIDE};

/// Where the middle of the logo is, in pixels.
#[derive(Clone, Copy)]
struct Pane {
    left: f32,
    top: f32,
    width: f32,
    height: f32,
}

/// The parts of the logo on its square of 32.
const SQUARE: f32 = 32.0;
const MIDDLE: (f32, f32) = (7.6, 23.6);
const GAP: f32 = 1.9;
const SIDE_WIDTH: f32 = 8.3;
const INNER_HEIGHT: f32 = 22.0;
const OUTER_HEIGHT: f32 = 12.0;

impl Pane {
    /// In the logo on the door.
    fn closed(window: &Window) -> Self {
        let scale = f32::from(window.rem_size()) / 16.0;
        let size = window.viewport_size();
        let (width, height) = (f32::from(size.width), f32::from(size.height));
        let is_wide = width >= WIDE;
        let unit = scale * if is_wide { MARK } else { 56.0 } / SQUARE;
        let center = if is_wide {
            (SIDE * scale / 2.0, height / 2.0)
        } else {
            (width / 2.0, height / 3.0)
        };
        let (width, height) = (MIDDLE.0 * unit, MIDDLE.1 * unit);
        Self {
            left: center.0 - width / 2.0,
            top: center.1 - height / 2.0,
            width,
            height,
        }
    }

    fn open(window: &Window) -> Self {
        let size = window.viewport_size();
        Self {
            left: 0.0,
            top: 0.0,
            width: size.width.into(),
            height: size.height.into(),
        }
    }

    fn between(self, other: Self, at: f32) -> Self {
        let mix = |a: f32, b: f32| a + (b - a) * at;
        Self {
            left: mix(self.left, other.left),
            top: mix(self.top, other.top),
            width: mix(self.width, other.width),
            height: mix(self.height, other.height),
        }
    }

    fn place(self) -> Div {
        div()
            .absolute()
            .left(px(self.left))
            .top(px(self.top))
            .w(px(self.width))
            .h(px(self.height))
    }
}

/// The two panes beside the middle. They keep its height and grow a little wider.
fn sides(pane: Pane, unit: f32, color: Hsla) -> impl IntoElement {
    let draw = move |_: Bounds<Pixels>, (), window: &mut Window, _: &mut App| {
        let middle = pane.top + pane.height / 2.0;
        let inner = pane.height * INNER_HEIGHT / MIDDLE.1 / 2.0;
        let outer = pane.height * OUTER_HEIGHT / MIDDLE.1 / 2.0;
        for (edge, way) in [(pane.left, -1.0), (pane.left + pane.width, 1.0)] {
            let near = edge + way * GAP * unit;
            let far = near + way * SIDE_WIDTH * unit;
            let corners = [
                (near, middle - inner),
                (far, middle - outer),
                (far, middle + outer),
                (near, middle + inner),
            ];
            let mut path = PathBuilder::fill();
            path.add_polygon(&corners.map(|(x, y)| point(px(x), px(y))), true);
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
        }
    };
    canvas(|_, _, _| (), draw).absolute().size_full()
}

/// The slate of the door, from its side to the whole window, with the panes on it.
fn ground(at: f32, pane: Pane, closed: Pane, window: (f32, f32), colors: (Hsla, Hsla)) -> Div {
    let (width, side) = window;
    let spread = motion::part(at, 0.0, 0.4);
    div()
        .absolute()
        .left_0()
        .top_0()
        .h_full()
        .w(px(side + (width - side) * spread))
        .overflow_hidden()
        .bg(colors.0)
        .child(sides(pane, closed.width / MIDDLE.0, colors.1))
}

fn side(window: &Window) -> f32 {
    let width = f32::from(window.viewport_size().width);
    if width >= WIDE {
        SIDE * f32::from(window.rem_size()) / 16.0
    } else {
        0.0
    }
}

/// `vault`, coming out of the logo. `at` goes from 0 to 1.
pub fn opening(vault: impl IntoElement, at: f32, window: &Window, cx: &App) -> AnyElement {
    let it = palette(cx);
    let (closed, open) = (Pane::closed(window), Pane::open(window));
    let pane = closed.between(open, at);
    let whole = Pane {
        left: -pane.left,
        top: -pane.top,
        ..open
    };
    let content = whole
        .place()
        .opacity(motion::part(at, 0.05, 0.45))
        .child(vault);
    div()
        .relative()
        .size_full()
        .overflow_hidden()
        .when(at < 1.0, |this| {
            let place = (open.width, side(window));
            this.child(ground(
                at,
                pane,
                closed,
                place,
                (it.rail_base, it.mark_side),
            ))
        })
        .child(
            pane.place()
                .overflow_hidden()
                .bg(if at < 0.5 {
                    it.mark_middle
                } else {
                    it.surface_base
                })
                .child(content),
        )
        .into_any_element()
}

/// What covers the door while the window closes. Shows nothing of the vault.
pub fn closing(at: f32, window: &Window, cx: &App) -> AnyElement {
    let it = palette(cx);
    let (closed, open) = (Pane::closed(window), Pane::open(window));
    let pane = open.between(closed, at);
    let place = (open.width, side(window));
    let colors = (it.rail_base, it.mark_side);
    div()
        .absolute()
        .inset_0()
        .child(ground(1.0 - at, pane, closed, place, colors))
        .child(
            // In the dark, all of it at once would be a flash.
            pane.place()
                .bg(it.surface_base.blend(it.mark_middle.opacity(at))),
        )
        .into_any_element()
}
