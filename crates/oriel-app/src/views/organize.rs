//! The folders and tags themselves: new ones, other names, and none.

use std::sync::Arc;

use oriel_services::{Index, Organize};
use oriel_ui::gpui::prelude::*;
use oriel_ui::gpui::{
    AnyElement, Context, Div, Entity, EventEmitter, Role, ScrollHandle, SharedString, Window, div,
};
use oriel_ui::{
    Button, ButtonKind, IconButton, InputEvent, InputState, Px, Scrollbar, TextField, Typeset,
    focus_ring, icon, notice, palette, radius, space, text_input, typography, u,
};

use super::nav::{FOLDER, Place, TAG};
use crate::Services;
use crate::texts::{Message, Text, error_text, m, merging, named, t};

const WIDTH: f32 = 560.0;

/// The user wants to see what is in there.
pub struct GoTo(pub Place);
impl EventEmitter<GoTo> for Organizer {}

#[derive(Clone, PartialEq, Eq)]
enum Target {
    /// By its id.
    Folder(String),
    Tag(String),
}

struct Row {
    target: Target,
    name: String,
    count: usize,
}

enum Doing {
    Nothing,
    Renaming(Target, Entity<InputState>),
    Deleting(Target),
}

pub struct Organizer {
    services: Services,
    index: Arc<Index>,
    doing: Doing,
    new_folder: Entity<InputState>,
    is_busy: bool,
    error: Option<SharedString>,
    scroll: ScrollHandle,
}

impl Organizer {
    pub fn new(
        services: Services,
        index: Arc<Index>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let new_folder = text_input(window, cx);
        cx.subscribe_in(&new_folder, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.create(window, cx);
            }
            cx.notify();
        })
        .detach();
        Self {
            services,
            index,
            doing: Doing::Nothing,
            new_folder,
            is_busy: false,
            error: None,
            scroll: ScrollHandle::new(),
        }
    }

    pub fn set_index(&mut self, index: Arc<Index>, cx: &mut Context<Self>) {
        self.index = index;
        cx.notify();
    }

    /// Ends what the user has begun here. Returns whether there was anything.
    pub fn cancel(&mut self, cx: &mut Context<Self>) -> bool {
        self.error = None;
        cx.notify();
        !matches!(
            std::mem::replace(&mut self.doing, Doing::Nothing),
            Doing::Nothing
        )
    }

    fn folders(&self) -> Vec<Row> {
        let folders = self.index.folders.iter().map(|folder| {
            let target = Place::Folder(folder.id.clone());
            Row {
                target: Target::Folder(folder.id.clone()),
                name: folder.name.clone(),
                count: self.index.items.iter().filter(|it| target.has(it)).count(),
            }
        });
        folders.collect()
    }

    fn tags(&self) -> Vec<Row> {
        let tags = self.index.tags().into_iter().map(|(tag, count)| Row {
            target: Target::Tag(tag.to_owned()),
            name: tag.to_owned(),
            count,
        });
        tags.collect()
    }

    fn send(&mut self, change: Organize, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy {
            return;
        }
        self.is_busy = true;
        self.error = None;
        cx.notify();
        let is_new = matches!(change, Organize::CreateFolder(_));
        let answer = self.services.call(change);
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.is_busy = false;
                match answer {
                    Ok(()) if is_new => {
                        this.new_folder
                            .update(cx, |it, cx| it.set_value("", window, cx));
                    }
                    Ok(()) => this.doing = Doing::Nothing,
                    Err(error) => this.error = Some(error_text(error)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.new_folder.read(cx).value().trim().to_owned();
        if !name.is_empty() {
            self.send(Organize::CreateFolder(name), window, cx);
        }
    }

    fn start_renaming(&mut self, row: &Row, window: &mut Window, cx: &mut Context<Self>) {
        let field = text_input(window, cx);
        field.update(cx, |it, cx| {
            it.set_value(row.name.clone(), window, cx);
            it.focus(window, cx);
        });
        cx.subscribe_in(&field, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.rename(window, cx);
            }
            cx.notify();
        })
        .detach();
        self.error = None;
        self.doing = Doing::Renaming(row.target.clone(), field);
        cx.notify();
    }

    fn rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Doing::Renaming(target, field) = &self.doing else {
            return;
        };
        let name = field.read(cx).value().trim().to_owned();
        if name.is_empty() {
            return;
        }
        let change = match target.clone() {
            Target::Folder(id) => Organize::RenameFolder { id, name },
            Target::Tag(tag) => Organize::RenameTag { tag, name },
        };
        self.send(change, window, cx);
    }

    fn delete(&mut self, target: &Target, window: &mut Window, cx: &mut Context<Self>) {
        let change = match target.clone() {
            Target::Folder(id) => Organize::DeleteFolder(id),
            Target::Tag(tag) => Organize::DeleteTag(tag),
        };
        self.send(change, window, cx);
    }

    #[cfg(test)]
    pub fn rename_tag_to(
        &mut self,
        tag: &str,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut rows = self.tags().into_iter();
        let row = rows.find(|it| it.name == tag).unwrap();
        self.start_renaming(&row, window, cx);
        if let Doing::Renaming(_, field) = &self.doing {
            field.update(cx, |it, cx| it.set_value(name.to_owned(), window, cx));
        }
        self.rename(window, cx);
    }

    /// Another one that has the name already, with which this one would become one.
    fn twin(&self, target: &Target, name: &str) -> Option<String> {
        let low = name.trim().to_lowercase();
        let rows = match target {
            Target::Folder(_) => self.folders(),
            Target::Tag(_) => self.tags(),
        };
        let mut rows = rows.into_iter();
        let twin = rows.find(|it| it.target != *target && it.name.to_lowercase() == low);
        twin.map(|it| it.name)
    }

    fn renaming(&self, target: &Target, field: &Entity<InputState>, cx: &mut Context<Self>) -> Div {
        let twin = self.twin(target, &field.read(cx).value());
        let from = match target {
            Target::Folder(id) => {
                let mut folders = self.index.folders.iter();
                folders.find(|it| it.id == *id).map(|it| it.name.as_str())
            }
            Target::Tag(tag) => Some(tag.as_str()),
        };
        let from = from.unwrap_or_default();
        let label = if twin.is_some() {
            t(Text::OrganizeMerge)
        } else {
            m(Message::ActionSave)
        };
        let row = div()
            .flex()
            .items_center()
            .gap(u(space::X2))
            .child(
                div().flex_1().min_w_0().child(
                    TextField::new(field, t(Text::EditName))
                        .label_hidden()
                        .disabled(self.is_busy),
                ),
            )
            .child(
                Button::new("rename-save", label, ButtonKind::Primary)
                    .disabled(self.is_busy)
                    .on_click(cx.listener(|this, _, window, cx| this.rename(window, cx))),
            )
            .child(self.no(cx));
        div()
            .flex()
            .flex_col()
            .gap(u(space::X2))
            .p(u(space::X2))
            .child(row)
            .children(twin.map(|name| {
                div()
                    .id("twin")
                    .role(Role::Status)
                    .typeset(&typography::BODY)
                    .child(merging(from, &name))
            }))
    }

    fn no(&self, cx: &mut Context<Self>) -> Button {
        Button::new("organize-no", m(Message::ActionCancel), ButtonKind::Quiet).on_click(
            cx.listener(|this, _, _, cx| {
                this.cancel(cx);
            }),
        )
    }

    fn deleting(&self, row: Row, cx: &mut Context<Self>) -> Div {
        let question = match row.target {
            Target::Folder(_) => Text::OrganizeDeleteFolder,
            Target::Tag(_) => Text::OrganizeDeleteTag,
        };
        div()
            .flex()
            .flex_col()
            .gap(u(space::X3))
            .px(u(space::X2))
            .py(u(space::X3))
            .child(
                div()
                    .id("organize-question")
                    .role(Role::Alert)
                    .typeset(&typography::BODY_STRONG)
                    .child(named(question, &row.name)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(u(space::X2))
                    .child(
                        Button::new("organize-yes", t(Text::OrganizeDelete), ButtonKind::Danger)
                            .disabled(self.is_busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.delete(&row.target, window, cx);
                            })),
                    )
                    .child(self.no(cx)),
            )
    }

    fn row(&self, id: &'static str, at: usize, row: Row, cx: &mut Context<Self>) -> Div {
        match &self.doing {
            Doing::Renaming(target, field) if *target == row.target => {
                return self.renaming(target, field, cx);
            }
            Doing::Deleting(target) if *target == row.target => return self.deleting(row, cx),
            _ => {}
        }
        let it = palette(cx);
        let (image, place) = match &row.target {
            Target::Folder(id) => (FOLDER, Place::Folder(id.clone())),
            Target::Tag(tag) => (TAG, Place::Tag(tag.clone())),
        };
        let name = div()
            .id((id, at))
            .role(Role::Button)
            .aria_label(row.name.clone())
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(u(space::X3))
            .min_h(u(Px(40.0)))
            .px(u(space::X2))
            .rounded(u(radius::MD))
            .tab_index(0)
            .cursor_pointer()
            .hover(move |this| this.bg(it.surface_subtle))
            .focus_visible(move |this| this.shadow(focus_ring(it.focus, it.surface_raised)))
            .child(icon(image, it.text_muted))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .typeset(&typography::BODY)
                    .child(row.name.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .typeset(&typography::CAPTION)
                    .text_color(it.text_muted)
                    .child(row.count.to_string()),
            )
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(GoTo(place.clone()))));
        let label = |text| format!("{}: {}", t(text), row.name);
        let (rename, delete) = (label(Text::OrganizeRename), label(Text::OrganizeDelete));
        let target = row.target.clone();
        let is_empty = row.count == 0;
        let keys = match id {
            "folder-row" => ("folder-rename", "folder-delete"),
            _ => ("tag-rename", "tag-delete"),
        };
        div()
            .flex()
            .items_center()
            .gap(u(space::X1))
            .child(name)
            .child(
                IconButton::new((keys.0, at), "action.edit", rename)
                    .tip(t(Text::OrganizeRename))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.start_renaming(&row, window, cx);
                    })),
            )
            .child(
                IconButton::new((keys.1, at), "vault.trash", delete)
                    .tip(t(Text::OrganizeDelete))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        // Nothing would change for any item.
                        if is_empty {
                            return this.delete(&target, window, cx);
                        }
                        this.error = None;
                        this.doing = Doing::Deleting(target.clone());
                        cx.notify();
                    })),
            )
    }

    fn card(&self, title: Text, rows: Vec<AnyElement>, cx: &Context<Self>) -> Div {
        let it = palette(cx);
        div()
            .flex()
            .flex_col()
            .w_full()
            .max_w(u(Px(WIDTH)))
            .p(u(space::X4))
            .rounded(u(radius::XL))
            .border_1()
            .border_color(it.border_divider)
            .bg(it.surface_raised)
            .child(
                div()
                    .id(title as usize)
                    .role(Role::Heading)
                    .typeset(&typography::TITLE)
                    .px(u(space::X2))
                    .pb(u(space::X2))
                    .child(t(title)),
            )
            .children(rows)
    }
}

impl Render for Organizer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut rows = |id, rows: Vec<Row>| -> Vec<AnyElement> {
            let rows = rows.into_iter().enumerate();
            rows.map(|(at, row)| self.row(id, at, row, cx).into_any_element())
                .collect()
        };
        let mut folders = rows("folder-row", self.folders());
        let tags = rows("tag-row", self.tags());
        let has_name = !self.new_folder.read(cx).value().trim().is_empty();
        let field = TextField::new(&self.new_folder, t(Text::OrganizeNewFolder));
        let field = if has_name {
            let add = IconButton::new("create-folder", "action.add", t(Text::OrganizeAddFolder));
            field.trailing(add.on_click(cx.listener(|this, _, window, cx| this.create(window, cx))))
        } else {
            field
        };
        let field = div().px(u(space::X2)).pt(u(space::X3)).child(field);
        folders.push(field.into_any_element());
        let title = div()
            .id("organize-title")
            .role(Role::Heading)
            .typeset(&typography::HEADING)
            .child(t(Text::OrganizeTitle));
        div()
            .relative()
            .size_full()
            .child(
                div()
                    .id("organize")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .flex()
                    .flex_col()
                    .gap(u(space::X6))
                    .p(u(space::X6))
                    .child(title)
                    .children(
                        self.error
                            .clone()
                            .map(|it| notice("organize-error", it, cx)),
                    )
                    .child(self.card(Text::NavFolders, folders, cx))
                    .when(!tags.is_empty(), |this| {
                        this.child(self.card(Text::NavTags, tags, cx))
                    }),
            )
            .child(Scrollbar::vertical(&self.scroll).viewport_from_layout())
    }
}
