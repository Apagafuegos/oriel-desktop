//! What the user can do with several items at once.

use std::collections::BTreeMap;
use std::sync::Arc;

use oriel_services::requests::ChangeItems;
use oriel_services::{Arrange, Index, ItemSummary};
use oriel_ui::gpui::prelude::*;
use oriel_ui::gpui::{
    AnyElement, App, Context, Div, Entity, EventEmitter, Role, ScrollHandle, SharedString, Window,
    div,
};
use oriel_ui::{
    Button, ButtonKind, Choices, IconButton, InputEvent, InputState, Mark, Px, Scrollbar,
    TextField, Typeset, notice, palette, space, text_input, typography, u,
};

use crate::Services;
use crate::texts::{Message, Text, count, error_text, m, t};

const WIDTH: f32 = 560.0;
/// In the question before they go to the trash.
const MOST_NAMES: usize = 8;

pub enum PickedEvent {
    /// With what to tell the user.
    Done(SharedString),
    Closed,
    /// Back to the list, with everything as it is.
    Back,
}
impl EventEmitter<PickedEvent> for Picked {}

/// How many of the items have something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Share {
    All,
    Some,
    None,
}

impl Share {
    fn of<'a>(
        items: impl IntoIterator<Item = &'a ItemSummary>,
        has: impl Fn(&ItemSummary) -> bool,
    ) -> Self {
        let (mut some, mut all) = (false, true);
        for item in items {
            let has = has(item);
            some |= has;
            all &= has;
        }
        match (some, all) {
            (true, true) => Self::All,
            (true, false) => Self::Some,
            (false, _) => Self::None,
        }
    }

    /// What the next click wants. After a round, everything is as it was.
    const fn next(self, wanted: Option<bool>) -> Option<bool> {
        match (self, wanted) {
            (Self::Some | Self::None, None) => Some(true),
            (Self::Some, Some(true)) | (Self::All, None) => Some(false),
            _ => None,
        }
    }

    const fn mark(self, wanted: Option<bool>) -> Mark {
        match (wanted, self) {
            (Some(true), _) => Mark::Added,
            (Some(false), _) => Mark::Removed,
            (None, Self::All) => Mark::All,
            (None, Self::Some) => Mark::Some,
            (None, Self::None) => Mark::None,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
enum Folder {
    /// By its id, or none.
    Known(Option<String>),
    New(String),
}

pub struct Picked {
    services: Services,
    index: Arc<Index>,
    items: Vec<ItemSummary>,
    /// What the user has chosen here. Nothing changes before they save.
    folder: Option<Folder>,
    tags: BTreeMap<String, bool>,
    favorite: Option<bool>,
    new_folder: Entity<InputState>,
    new_tag: Entity<InputState>,
    is_deleting: bool,
    is_busy: bool,
    error: Option<SharedString>,
    scroll: ScrollHandle,
    /// Where the list is not beside this.
    pub can_go_back: bool,
}

impl Picked {
    pub fn new(
        services: Services,
        index: Arc<Index>,
        items: Vec<ItemSummary>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let new_folder = text_input(window, cx);
        cx.subscribe_in(&new_folder, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.take_folder(window, cx);
            }
            cx.notify();
        })
        .detach();
        let new_tag = text_input(window, cx);
        cx.subscribe_in(&new_tag, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.take_tag(window, cx);
            }
            cx.notify();
        })
        .detach();
        Self {
            services,
            index,
            items,
            folder: None,
            tags: BTreeMap::new(),
            favorite: None,
            new_folder,
            new_tag,
            is_deleting: false,
            is_busy: false,
            error: None,
            scroll: ScrollHandle::new(),
            can_go_back: false,
        }
    }

    /// The user has selected others, or the vault has changed. What they have chosen stays.
    pub fn renew(&mut self, index: Arc<Index>, items: Vec<ItemSummary>, cx: &mut Context<Self>) {
        (self.index, self.items) = (index, items);
        self.is_deleting = false;
        cx.notify();
    }

    fn typed(field: &Entity<InputState>, cx: &App) -> Option<String> {
        let text = field.read(cx).value().trim().to_owned();
        (!text.is_empty()).then_some(text)
    }

    /// What is in the field. A name that is there already means that folder.
    fn typed_folder(&self, cx: &App) -> Option<Folder> {
        let name = Self::typed(&self.new_folder, cx)?;
        let low = name.to_lowercase();
        let mut known = self.index.folders.iter();
        let known = known.find(|it| it.name.to_lowercase() == low);
        Some(known.map_or(Folder::New(name), |it| Folder::Known(Some(it.id.clone()))))
    }

    fn take_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(folder) = self.typed_folder(cx) {
            self.folder = Some(folder);
            self.new_folder
                .update(cx, |it, cx| it.set_value("", window, cx));
        }
    }

    fn typed_tag(&self, cx: &App) -> Option<String> {
        let tag = Self::typed(&self.new_tag, cx)?;
        let low = tag.to_lowercase();
        let mut known = self.known_tags().into_iter();
        Some(known.find(|it| it.to_lowercase() == low).unwrap_or(tag))
    }

    fn take_tag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tag) = self.typed_tag(cx) {
            self.tags.insert(tag, true);
            self.new_tag.update(cx, |it, cx| {
                it.set_value("", window, cx);
                it.focus(window, cx);
            });
        }
    }

    /// Those of the vault, and those that are new here.
    fn known_tags(&self) -> Vec<String> {
        let tags = self.index.tags().into_iter().map(|it| it.0.to_owned());
        let mut tags: Vec<_> = tags.collect();
        let new = self.tags.keys().filter(|it| !tags.contains(it));
        let new: Vec<_> = new.cloned().collect();
        tags.extend(new);
        tags
    }

    fn is_in_trash(&self) -> bool {
        self.items.iter().any(|it| it.deleted_at.is_some())
    }

    fn ids(&self) -> Vec<String> {
        self.items.iter().map(|it| it.id.clone()).collect()
    }

    /// Whether there is anything to save.
    fn is_changed(&self, cx: &App) -> bool {
        let fields = [&self.new_folder, &self.new_tag];
        self.folder.is_some()
            || self.favorite.is_some()
            || !self.tags.is_empty()
            || fields.iter().any(|it| Self::typed(it, cx).is_some())
    }

    /// Also takes what is still in the fields.
    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_in_trash() || self.is_deleting || !self.is_changed(cx) {
            return;
        }
        self.take_folder(window, cx);
        self.take_tag(window, cx);
        let tags = |wanted: bool| {
            let tags = self.tags.iter().filter(|it| *it.1 == wanted);
            tags.map(|it| it.0.clone()).collect()
        };
        let (folder, new_folder) = match self.folder.clone() {
            None => (None, None),
            Some(Folder::Known(id)) => (Some(id), None),
            Some(Folder::New(name)) => (None, Some(name)),
        };
        let change = Arrange {
            add_tags: tags(true),
            remove_tags: tags(false),
            folder,
            favorite: self.favorite,
        };
        let ids = self.ids();
        let request = ChangeItems::Arrange {
            ids,
            change,
            new_folder,
        };
        self.send(request, Text::PickDone, cx);
    }

    fn send(&mut self, request: ChangeItems, done: Text, cx: &mut Context<Self>) {
        if self.is_busy {
            return;
        }
        self.is_busy = true;
        self.error = None;
        cx.notify();
        let answer = self.services.call(request);
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| {
                this.is_busy = false;
                match answer {
                    Ok(changed) => cx.emit(PickedEvent::Done(count(done, changed))),
                    Err(error) => this.error = Some(error_text(error)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    #[cfg(test)]
    pub fn want_tag(&mut self, tag: &str, cx: &mut Context<Self>) {
        self.toggle_tag(tag, cx);
    }

    fn share_of_tag(&self, tag: &str) -> Share {
        Share::of(&self.items, |it| it.tags.iter().any(|it| it == tag))
    }

    fn toggle_tag(&mut self, tag: &str, cx: &mut Context<Self>) {
        let wanted = self.tags.get(tag).copied();
        match self.share_of_tag(tag).next(wanted) {
            Some(wanted) => self.tags.insert(tag.to_owned(), wanted),
            None => self.tags.remove(tag),
        };
        cx.notify();
    }

    fn folders(&self, cx: &mut Context<Self>) -> AnyElement {
        let known = self.index.folders.iter();
        let mut options: Vec<(SharedString, Folder)> =
            vec![(t(Text::EditNoFolder), Folder::Known(None))];
        options.extend(known.map(|it| {
            let folder = Folder::Known(Some(it.id.clone()));
            (it.name.clone().into(), folder)
        }));
        if let Some(Folder::New(name)) = &self.folder {
            options.push((name.clone().into(), Folder::New(name.clone())));
        }
        let mark = |folder: &Folder| {
            let has = |item: &ItemSummary| match folder {
                Folder::Known(None) => {
                    // As its page has it, where a folder that is gone does not show.
                    let mut folders = self.index.folders.iter();
                    !folders.any(|it| Some(&it.id) == item.folder_id.as_ref())
                }
                Folder::Known(id) => item.folder_id == *id,
                Folder::New(_) => false,
            };
            match &self.folder {
                Some(wanted) if wanted == folder => Mark::Added,
                Some(_) => Mark::None,
                None => Share::of(&self.items, has).mark(None),
            }
        };
        let marks: Vec<_> = options.iter().map(|it| mark(&it.1)).collect();
        let now = marks.iter().position(|it| *it == Mark::All);
        let (names, folders): (Vec<_>, Vec<_>) = options.into_iter().unzip();
        let this = cx.entity().downgrade();
        let choose = move |at: usize, _: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |this, cx| {
                let wanted = folders.get(at).cloned();
                // Choosing it again takes the choice back. Where they all are already, there is
                // nothing to choose.
                this.folder =
                    wanted.filter(|it| this.folder.as_ref() != Some(it) && now != Some(at));
                cx.notify();
            });
        };
        let choices = Choices::new(
            ("picked-folder", 0),
            t(Text::EditFolder),
            names,
            None,
            choose,
        )
        .marks(marks);
        let add = self.typed_folder(cx).is_some().then(|| {
            IconButton::new("add-folder", "action.add", t(Text::OrganizeAddFolder)).on_click(
                cx.listener(|this, _, window, cx| {
                    this.take_folder(window, cx);
                    cx.notify();
                }),
            )
        });
        part(
            Some(choices),
            &self.new_folder,
            Text::OrganizeNewFolder,
            add,
        )
    }

    fn tags(&self, cx: &mut Context<Self>) -> AnyElement {
        let known = self.known_tags();
        let mark = |tag: &String| self.share_of_tag(tag).mark(self.tags.get(tag).copied());
        let marks: Vec<_> = known.iter().map(mark).collect();
        let choices = (!known.is_empty()).then(|| {
            let names = known.iter().map(|it| it.clone().into()).collect();
            let this = cx.entity().downgrade();
            let toggle = move |at: usize, _: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this, cx| {
                    if let Some(tag) = known.get(at) {
                        this.toggle_tag(tag, cx);
                    }
                });
            };
            Choices::new(("picked-tag", 0), t(Text::NavTags), names, None, toggle)
                .several(Vec::new())
                .marks(marks)
        });
        let add = self.typed_tag(cx).is_some().then(|| {
            IconButton::new("add-tag", "action.add", t(Text::EditAddTag)).on_click(cx.listener(
                |this, _, window, cx| {
                    this.take_tag(window, cx);
                    cx.notify();
                },
            ))
        });
        part(choices, &self.new_tag, Text::EditNewTag, add)
    }

    fn favorite(&self, cx: &mut Context<Self>) -> AnyElement {
        let before = Share::of(&self.items, |it| it.favorite);
        let this = cx.entity().downgrade();
        let toggle = move |_: usize, _: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |this, cx| {
                this.favorite = before.next(this.favorite);
                cx.notify();
            });
        };
        let (label, names) = (t(Text::NavFavorites), vec![t(Text::EditFavorite)]);
        Choices::new(("picked-favorite", 0), label, names, None, toggle)
            .label_hidden()
            .several(Vec::new())
            .marks(vec![before.mark(self.favorite)])
            .into_any_element()
    }

    fn header(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .items_center()
            .gap(u(space::X3))
            .when(self.can_go_back, |this| {
                this.child(
                    IconButton::new("picked-back", "action.back", t(Text::ItemBack))
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(PickedEvent::Back))),
                )
            })
            .child(
                div()
                    .id("picked-title")
                    .role(Role::Heading)
                    .typeset(&typography::HEADING)
                    .flex_1()
                    .min_w_0()
                    .child(count(Text::PickCount, self.items.len())),
            )
    }

    /// What the user is about to throw away, which may not be in the list just now.
    fn names(&self) -> SharedString {
        let names: Vec<_> = self.items.iter().map(|it| it.name.as_str()).collect();
        let shown = names.len().min(MOST_NAMES);
        let more = names.len() - shown;
        let text = names[..shown].join(", ");
        if more > 0 {
            format!("{text} +{more}").into()
        } else {
            text.into()
        }
    }

    /// The ways out, always at the bottom.
    fn foot(&self, cx: &mut Context<Self>) -> Div {
        let it = palette(cx);
        let row = div().flex().flex_wrap().items_center().gap(u(space::X2));
        let row = if self.is_in_trash() {
            row.child(
                Button::new("picked-restore", t(Text::ItemRestore), ButtonKind::Primary)
                    .disabled(self.is_busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.send(ChangeItems::Restore(this.ids()), Text::PickRestored, cx);
                    })),
            )
        } else if self.is_deleting {
            row.child(
                div()
                    .id("picked-question")
                    .role(Role::Alert)
                    .typeset(&typography::BODY_STRONG)
                    .w_full()
                    .child(t(Text::PickTrashConfirm)),
            )
            .child(div().w_full().text_color(it.text_muted).child(self.names()))
            .child(
                Button::new("picked-trash-yes", t(Text::ItemToTrash), ButtonKind::Danger)
                    .disabled(self.is_busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.send(ChangeItems::Trash(this.ids()), Text::PickTrashed, cx);
                    })),
            )
            .child(
                Button::new(
                    "picked-trash-no",
                    m(Message::ActionCancel),
                    ButtonKind::Quiet,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.is_deleting = false;
                    cx.notify();
                })),
            )
        } else {
            row.child(
                Button::new("picked-save", m(Message::ActionSave), ButtonKind::Primary)
                    .disabled(self.is_busy || !self.is_changed(cx))
                    .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
            )
            .child(
                Button::new("picked-cancel", m(Message::ActionCancel), ButtonKind::Quiet)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(PickedEvent::Closed))),
            )
            .child(div().flex_1())
            .child(
                Button::new("picked-trash", t(Text::ItemToTrash), ButtonKind::Quiet)
                    .icon("vault.trash")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.is_deleting = true;
                        cx.notify();
                    })),
            )
        };
        let content = div()
            .flex()
            .flex_col()
            .gap(u(space::X3))
            .max_w(u(Px(WIDTH)))
            .children(self.error.clone().map(|it| notice("picked-error", it, cx)))
            .child(row);
        div()
            .flex_none()
            .px(u(space::X6))
            .py(u(space::X4))
            .border_t_1()
            .border_color(it.border_divider)
            .bg(it.surface_base)
            .child(content)
    }
}

/// What there is to choose from, and a field for what is not there yet.
fn part(
    choices: Option<Choices>,
    field: &Entity<InputState>,
    label: Text,
    add: Option<IconButton>,
) -> AnyElement {
    let field = TextField::new(field, t(label));
    let field = match add {
        Some(add) => field.trailing(add),
        None => field,
    };
    div()
        .flex()
        .flex_col()
        .gap(u(space::X3))
        .children(choices)
        .child(field)
        .into_any_element()
}

impl Render for Picked {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let it = palette(cx);
        let content = div()
            .flex()
            .flex_col()
            .w_full()
            .max_w(u(Px(WIDTH)))
            .gap(u(space::X6))
            .child(self.header(cx))
            .when(!self.is_in_trash() && !self.is_deleting, |this| {
                this.child(self.folders(cx))
                    .child(self.tags(cx))
                    .child(self.favorite(cx))
            });
        div()
            .key_context("Form")
            .flex()
            .flex_col()
            .size_full()
            .bg(it.surface_base)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("picked")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .p(u(space::X6))
                            .child(content),
                    )
                    .child(Scrollbar::vertical(&self.scroll).viewport_from_layout()),
            )
            .child(self.foot(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::{Mark, Share};

    #[test]
    fn clicking_goes_round() {
        for (share, round) in [
            (Share::All, vec![Mark::Removed, Mark::All]),
            (Share::None, vec![Mark::Added, Mark::None]),
            (Share::Some, vec![Mark::Added, Mark::Removed, Mark::Some]),
        ] {
            let mut wanted = None;
            for expected in round {
                wanted = share.next(wanted);
                assert_eq!(share.mark(wanted), expected);
            }
        }
    }
}
