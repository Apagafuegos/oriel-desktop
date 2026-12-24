use std::sync::Arc;

use gpui::{
    App, FontFeatures, FontWeight, Global, Hsla, Rems, Rgba, Styled, Window, WindowAppearance, px,
    relative, rems,
};
use gpui_component::Theme as ComponentTheme;
use oriel_theme::{DARK, HIGH_CONTRAST, LIGHT, Px, Rgba8, TextStyle, Theme};

pub const SANS: &str = "Albert Sans";
pub const MONO: &str = "JetBrains Mono";
const REM: f32 = 16.0;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Appearance {
    /// Light or dark, as the system is.
    #[default]
    System,
    Light,
    Dark,
    HighContrast,
}

/// The colors of the current appearance. They are described in `oriel_theme::Theme`.
#[derive(Clone, Copy)]
pub struct Palette {
    pub surface_base: Hsla,
    pub surface_raised: Hsla,
    pub surface_subtle: Hsla,
    pub surface_selected: Hsla,
    pub text_default: Hsla,
    pub text_muted: Hsla,
    pub text_brand: Hsla,
    pub primary_bg: Hsla,
    pub primary_fg: Hsla,
    pub primary_hover: Hsla,
    pub primary_pressed: Hsla,
    pub border_control: Hsla,
    pub border_divider: Hsla,
    pub danger: Hsla,
    pub warning: Hsla,
    pub focus: Hsla,
    pub mark_side: Hsla,
    pub mark_middle: Hsla,
    /// The slate of the app icon and a lighter one. The same in every appearance.
    pub brand: Hsla,
    pub brand_active: Hsla,
    pub rail_base: Hsla,
    pub rail_active: Hsla,
    pub rail_fg: Hsla,
    pub rail_muted: Hsla,
}
impl Global for Palette {}

fn color(it: Rgba8) -> Hsla {
    let part = |it: u8| f32::from(it) / 255.0;
    Rgba {
        r: part(it.r),
        g: part(it.g),
        b: part(it.b),
        a: part(it.a),
    }
    .into()
}

impl Palette {
    fn new(it: &Theme) -> Self {
        Self {
            surface_base: color(it.surface_base),
            surface_raised: color(it.surface_raised),
            surface_subtle: color(it.surface_subtle),
            surface_selected: color(it.surface_selected),
            text_default: color(it.text_default),
            text_muted: color(it.text_muted),
            text_brand: color(it.text_brand),
            primary_bg: color(it.action_primary_bg),
            primary_fg: color(it.action_primary_fg),
            primary_hover: color(it.action_primary_hover),
            primary_pressed: color(it.action_primary_pressed),
            border_control: color(it.border_control),
            border_divider: color(it.border_divider),
            danger: color(it.status_danger_fg),
            warning: color(it.status_warning_fg),
            focus: color(it.focus_indicator),
            mark_side: color(it.brand_pane),
            mark_middle: color(it.brand_light),
            brand: color(it.brand_anchor),
            brand_active: color(LIGHT.rail_active),
            rail_base: color(it.rail_base),
            rail_active: color(it.rail_active),
            rail_fg: color(it.rail_fg),
            rail_muted: color(it.rail_muted),
        }
    }
}

#[must_use]
pub fn palette(cx: &App) -> Palette {
    *cx.global::<Palette>()
}

/// Also call this with [`Appearance::System`] when the system changes.
///
/// `ORIEL_APPEARANCE` stands above it, to try out the others.
pub fn set_appearance(appearance: Appearance, cx: &mut App) {
    let is_dark = matches!(
        cx.window_appearance(),
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    );
    let appearance = match std::env::var("ORIEL_APPEARANCE").as_deref() {
        Ok("light") => Appearance::Light,
        Ok("dark") => Appearance::Dark,
        Ok("contrast") => Appearance::HighContrast,
        _ => appearance,
    };
    let theme = match appearance {
        Appearance::HighContrast => &HIGH_CONTRAST,
        Appearance::Dark => &DARK,
        Appearance::System if is_dark => &DARK,
        Appearance::Light | Appearance::System => &LIGHT,
    };
    let it = Palette::new(theme);
    cx.set_global(it);

    // For what comes from gpui-component: the text inputs and the tooltips.
    let theme = ComponentTheme::global_mut(cx);
    theme.font_family = SANS.into();
    theme.mono_font_family = MONO.into();
    theme.colors.background = it.surface_base;
    theme.colors.foreground = it.text_default;
    theme.colors.muted_foreground = it.text_muted;
    theme.colors.caret = it.text_brand;
    theme.colors.selection = it.focus.opacity(0.3);
    theme.colors.popover = it.surface_raised;
    theme.colors.popover_foreground = it.text_default;
    theme.colors.border = it.border_divider;
    // Tooltips take their ground from here.
    theme.tokens.popover = it.surface_raised.into();
    cx.refresh_windows();
}

/// 1.0 is the normal size. Every length that comes from [`u`] follows.
pub fn set_scale(scale: f32, window: &mut Window) {
    window.set_rem_size(px(REM * scale.clamp(0.8, 2.0)));
}

/// A length of the design at the scale that the user has chosen.
#[must_use]
pub fn u(length: Px) -> Rems {
    rems(length.0 / REM)
}

pub trait Typeset: Styled + Sized {
    #[must_use]
    fn typeset(self, style: &TextStyle) -> Self {
        let is_mono = style.font_family.first() == Some(&MONO);
        let mut it = self
            .font_family(if is_mono { MONO } else { SANS })
            .text_size(u(style.font_size))
            .font_weight(FontWeight(f32::from(style.font_weight)))
            .line_height(relative(style.line_height));
        if !style.font_features.is_empty() {
            let features = style.font_features.iter();
            let features = features.map(|(tag, on)| ((*tag).to_owned(), *on)).collect();
            it = it.font_features(FontFeatures(Arc::new(features)));
        }
        it
    }
}
impl<T: Styled> Typeset for T {}
