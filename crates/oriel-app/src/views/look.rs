//! What an item looks like in the list and on its own page.

use oriel_services::{Index, ItemKind, ItemSummary};
use oriel_ui::gpui::prelude::*;
use oriel_ui::gpui::{AnyElement, App, Div, Role, SharedString, div};
use oriel_ui::{Logo, Look, Px, Typeset, icon, palette, pill, space, tile, tooltip, typography, u};

use super::nav::{FOLDER, TAG, icon_of};
use crate::texts::{Message, Text, m, t};

/// The field that people open an item for.
pub fn main_field(kind: &ItemKind) -> Option<&'static str> {
    match kind {
        ItemKind::Login => Some("password"),
        ItemKind::PaymentCard => Some("number"),
        ItemKind::ApiKey => Some("key"),
        ItemKind::SshKey => Some("public_key"),
        _ => None,
    }
}

/// Says what a button does that copies the main field.
pub fn copy_label(field: &str) -> SharedString {
    t(match field {
        "number" => Text::CopyNumber,
        "key" => Text::CopyKey,
        "public_key" => Text::CopyPublicKey,
        _ => Text::CopyPassword,
    })
}

pub fn tile_of(item: &ItemSummary, size: Px, cx: &App) -> Div {
    let letter = item.name.chars().find(|it| it.is_alphanumeric());
    let letter = letter.map(|it| SharedString::from(it.to_uppercase().to_string()));
    let logo = Logo::of(item.uris.iter().map(|it| it.uri.as_str()));
    let look = match (&item.kind, logo, letter) {
        (ItemKind::Login, Some(logo), letter) => Look::Logo(logo, letter.unwrap_or_default()),
        (ItemKind::Login, None, Some(letter)) => Look::Letter(letter),
        (kind, ..) => Look::Icon(icon_of(kind)),
    };
    tile(look, size, cx)
}

/// The same for a login of which only the name and the websites are known.
pub fn tile_for(name: &str, hosts: &[String], size: Px, cx: &App) -> Div {
    let letter = name.chars().find(|it| it.is_alphanumeric());
    let letter = letter.map(|it| SharedString::from(it.to_uppercase().to_string()));
    let look = match (Logo::of(hosts.iter().map(String::as_str)), letter) {
        (Some(logo), letter) => Look::Logo(logo, letter.unwrap_or_default()),
        (None, Some(letter)) => Look::Letter(letter),
        (None, None) => Look::Icon("item.login"),
    };
    tile(look, size, cx)
}

/// What there is to know about an item without opening it.
pub fn signs(item: &ItemSummary, cx: &App) -> Vec<AnyElement> {
    let color = palette(cx).text_muted;
    let all = [
        (
            item.favorite,
            "vault.favorites/filled",
            t(Text::NavFavorites),
        ),
        (item.has_totp, "action.oneTimeCode", m(Message::TotpCode)),
        (
            item.has_passkey,
            "item.passkey",
            m(Message::ItemTypePasskey),
        ),
        (item.reprompt, "state.locked", t(Text::ItemProtected)),
    ];
    let shown = all.into_iter().filter(|it| it.0);
    shown
        .map(|(_, image, label)| {
            div()
                .id(image)
                .role(Role::Image)
                .aria_label(label.clone())
                .flex_none()
                .tooltip(tooltip(label))
                .child(icon(image, color).size(u(Px(14.0))))
                .into_any_element()
        })
        .collect()
}

fn folder_of(item: &ItemSummary, index: &Index, cx: &App) -> Option<Div> {
    let id = item.folder_id.as_ref()?;
    let folder = index.folders.iter().find(|it| it.id == *id)?;
    Some(pill(FOLDER, folder.name.clone(), cx))
}

/// The folder and all tags.
pub fn labels(item: &ItemSummary, index: &Index, cx: &App) -> Option<Div> {
    let tags = item.tags.iter().map(|it| pill(TAG, it.clone(), cx));
    let all: Vec<_> = folder_of(item, index, cx).into_iter().chain(tags).collect();
    (!all.is_empty()).then(|| div().flex().flex_wrap().gap(u(space::X1)).children(all))
}

/// The same in little room: a tag above the folder, and how many more tags there are.
pub fn short_labels(item: &ItemSummary, index: &Index, cx: &App) -> Option<Div> {
    let folder = folder_of(item, index, cx);
    // Without a folder, there is room for another one.
    let most = if folder.is_some() { 1 } else { 2 };
    let more = item.tags.len().saturating_sub(most);
    let mut lines: Vec<_> = item
        .tags
        .iter()
        .take(most)
        .map(|it| pill(TAG, it.clone(), cx))
        .collect();
    if more > 0
        && let Some(last) = lines.pop()
    {
        let count = div().flex_none().typeset(&typography::CAPTION);
        let count = count
            .text_color(palette(cx).text_muted)
            .child(format!("+{more}"));
        let line = div().flex().items_center().gap(u(space::X1));
        lines.push(line.child(last).child(count));
    }
    lines.extend(folder);
    let stack = div()
        .flex()
        .flex_col()
        .flex_none()
        .items_end()
        .gap(u(Px(3.0)));
    // At the end of the stack, a long name would otherwise reach over what is before it.
    let lines: Vec<_> = lines.into_iter().map(Styled::max_w_full).collect();
    (!lines.is_empty()).then(|| stack.children(lines))
}
