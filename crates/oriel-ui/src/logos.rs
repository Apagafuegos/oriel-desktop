//! The logos of websites. They come with the app, because asking for them would tell somebody which
//! sites are in the vault. `scripts/logos.py` of the Android app makes the file.

use std::collections::HashMap;
use std::sync::LazyLock;

use gpui::{Hsla, SharedString, rgb};
use url::Url;

static LOGOS: LazyLock<HashMap<&str, (u32, &str)>> = LazyLock::new(|| {
    let mut logos = HashMap::new();
    for line in include_str!("../assets/logos.tsv").lines() {
        let mut parts = line.split('\t');
        if let (Some(domains), Some(color), Some(outline)) =
            (parts.next(), parts.next(), parts.next())
        {
            let color = u32::from_str_radix(color, 16).unwrap_or_default();
            for domain in domains.split(',') {
                logos.insert(domain, (color, outline));
            }
        }
    }
    logos
});

/// Reads them all, so that nothing has to wait for it later.
pub fn load() {
    LazyLock::force(&LOGOS);
}

/// How a website is known.
#[derive(Clone)]
pub struct Logo {
    pub color: Hsla,
    /// Shows on `color`.
    pub ink: Hsla,
    /// For `svg()`. Without it, only the color is known.
    pub image: Option<SharedString>,
}

impl Logo {
    /// Of the first address that has one. Only a domain that belongs to the brand does, so that a
    /// false site never gets its logo.
    pub fn of<'a>(addresses: impl IntoIterator<Item = &'a str>) -> Option<Self> {
        addresses.into_iter().find_map(|it| {
            let host = host_of(it)?;
            let mut domain = host.as_str();
            loop {
                if let Some((color, outline)) = LOGOS.get(domain) {
                    let is_known = !outline.is_empty();
                    return Some(Self {
                        color: rgb(*color).into(),
                        ink: ink_on(*color),
                        image: is_known.then(|| format!("{PREFIX}{domain}").into()),
                    });
                }
                domain = domain.split_once('.')?.1;
            }
        })
    }
}

const PREFIX: &str = "logo/";

/// The image that [`Logo::image`] names.
pub fn image(path: &str) -> Option<String> {
    let (_, outline) = LOGOS.get(path.strip_prefix(PREFIX)?)?;
    Some(format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="{outline}"/></svg>"#
    ))
}

/// Of a web address, also without its scheme.
#[must_use]
pub fn host_of(address: &str) -> Option<String> {
    let url = if address.contains("://") {
        Url::parse(address)
    } else {
        Url::parse(&format!("https://{address}"))
    };
    let url = url
        .ok()
        .filter(|it| matches!(it.scheme(), "https" | "http"))?;
    url.host_str().map(str::to_owned)
}

fn ink_on(color: u32) -> Hsla {
    let part = |shift: u32| {
        let it = f32::from(u8::try_from(color >> shift & 0xff).unwrap_or_default()) / 255.0;
        if it <= 0.04045 {
            it / 12.92
        } else {
            ((it + 0.055) / 1.055).powf(2.4)
        }
    };
    let luminance = 0.2126 * part(16) + 0.7152 * part(8) + 0.0722 * part(0);
    rgb(if luminance > 0.45 {
        0x0d_2230
    } else {
        0xff_ffff
    })
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_brand_itself_has_its_logo() {
        let has = |address: &str| Logo::of([address]).is_some_and(|it| it.image.is_some());
        assert!(has("https://github.com/login"));
        assert!(has("gist.github.com"));
        for address in [
            "https://github.com.example.org",
            "https://mygithub.com",
            "https://example.org/github.com",
            "androidapp://github.com",
            "github",
            "",
        ] {
            assert!(!has(address), "{address}");
        }
    }

    #[test]
    fn every_line_can_be_read() {
        assert!(LOGOS.len() > 1900);
        assert!(LOGOS.values().all(|(color, _)| *color <= 0xff_ffff));
        assert!(image("logo/github.com").is_some_and(|it| it.contains("d=\"M")));
        assert!(image("logo/nothing.example").is_none());
    }
}
