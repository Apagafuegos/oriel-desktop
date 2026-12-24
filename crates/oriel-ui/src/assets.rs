use std::borrow::Cow;

use gpui::{App, AssetSource, Result, SharedString};

const SIDES: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><path fill="currentColor" d="M2 10 10.3 5v22L2 22zM30 10 21.7 5v22l8.3-5z"/></svg>"#;
const MIDDLE: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><path fill="currentColor" d="M12.2 4.2h7.6v23.6h-7.6z"/></svg>"#;

/// The icons of `oriel-theme` by their names, the two parts of our logo, and those of websites.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        // The icons are lines. A filled one shows a state, such as being a favorite.
        if let Some(name) = path.strip_suffix("/filled") {
            let svg = oriel_theme::icon(name);
            let fill = |it: &str| it.replacen("fill=\"none\"", "fill=\"currentColor\"", 1);
            return Ok(svg.map(|it| Cow::Owned(fill(it).into_bytes())));
        }
        if let Some(logo) = crate::logos::image(path) {
            return Ok(Some(Cow::Owned(logo.into_bytes())));
        }
        let svg = match path {
            "mark/sides" => Some(SIDES),
            "mark/middle" => Some(MIDDLE),
            name => oriel_theme::icon(name),
        };
        Ok(svg.map(|it| Cow::Borrowed(it.as_bytes())))
    }

    fn list(&self, _: &str) -> Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

pub fn load_fonts(cx: &App) {
    let fonts: [&[u8]; 6] = [
        include_bytes!("../fonts/AlbertSans-Regular.ttf"),
        include_bytes!("../fonts/AlbertSans-Medium.ttf"),
        include_bytes!("../fonts/AlbertSans-SemiBold.ttf"),
        include_bytes!("../fonts/AlbertSans-Bold.ttf"),
        include_bytes!("../fonts/JetBrainsMono-Regular.ttf"),
        include_bytes!("../fonts/JetBrainsMono-Medium.ttf"),
    ];
    // Without them, the text appears in a font of the system.
    let _ = cx
        .text_system()
        .add_fonts(fonts.into_iter().map(Cow::Borrowed).collect());
}
