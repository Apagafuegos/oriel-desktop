//! The places of the vault, in the rail on the left.

use oriel_services::{Index, ItemKind, ItemSummary};
use oriel_ui::gpui::prelude::*;
use oriel_ui::gpui::{
    AnyElement, App, ClickEvent, ElementId, Hsla, Role, ScrollHandle, SharedString, Window, canvas,
    div, fill, linear_color_stop, linear_gradient,
};
use oriel_ui::{Moves, Px, Typeset, icon, mark, palette, radius, space, tooltip, typography, u};

use super::dragging::Dragged;
use crate::copying::keys;
use crate::texts::{Message, Text, m, t};

pub const RAIL: f32 = 208.0;
pub const NARROW_RAIL: f32 = 52.0;

#[derive(Clone, PartialEq, Eq)]
pub enum Place {
    All,
    Favorites,
    Kind(ItemKind),
    /// By its id.
    Folder(String),
    NoFolder,
    Tag(String),
    Trash,
    /// These are no places of items.
    Agents,
    Organize,
    Settings,
}

pub const FOLDER: &str = "item.folder";
pub const TAG: &str = "vault.tags";
pub const KINDS: [(ItemKind, &str, Text); 6] = [
    (ItemKind::Login, "item.login", Text::NavLogin),
    (
        ItemKind::PaymentCard,
        "item.paymentCard",
        Text::NavPaymentCard,
    ),
    (ItemKind::Identity, "item.identity", Text::NavIdentity),
    (ItemKind::SecureNote, "item.secureNote", Text::NavSecureNote),
    (ItemKind::SshKey, "item.sshKey", Text::NavSshKey),
    (ItemKind::ApiKey, "item.apiKey", Text::NavApiKey),
];

pub fn icon_of(kind: &ItemKind) -> &'static str {
    let known = KINDS.iter().find(|it| it.0 == *kind);
    known.map_or("item.customField", |it| it.1)
}

/// What one item of a kind is called.
pub fn type_name(kind: &ItemKind) -> SharedString {
    m(match kind {
        ItemKind::Login => Message::ItemTypeLogin,
        ItemKind::PaymentCard => Message::ItemTypePaymentCard,
        ItemKind::Identity => Message::ItemTypeIdentity,
        ItemKind::SecureNote => Message::ItemTypeSecureNote,
        ItemKind::SshKey => Message::ItemTypeSshKey,
        ItemKind::ApiKey => Message::ItemTypeApiKey,
        ItemKind::Other(_) => Message::ItemTypeCustomField,
    })
}

/// What many items of a kind are called.
pub fn kind_name(kind: &ItemKind) -> SharedString {
    let it = KINDS.iter().find(|it| it.0 == *kind);
    it.map_or_else(|| type_name(kind), |it| t(it.2))
}

impl Place {
    pub fn has(&self, item: &ItemSummary) -> bool {
        if item.deleted_at.is_some() {
            return *self == Self::Trash;
        }
        match self {
            Self::All => true,
            Self::Favorites => item.favorite,
            Self::Kind(kind) => item.kind == *kind,
            Self::Folder(id) => item.folder_id.as_ref() == Some(id),
            Self::NoFolder => item.folder_id.is_none(),
            Self::Tag(tag) => item.tags.contains(tag),
            Self::Trash | Self::Agents | Self::Organize | Self::Settings => false,
        }
    }

    pub fn name(&self, index: &Index) -> SharedString {
        match self {
            Self::All => t(Text::NavAll),
            Self::Favorites => t(Text::NavFavorites),
            Self::Kind(kind) => kind_name(kind),
            Self::Folder(id) => index
                .folders
                .iter()
                .find(|it| it.id == *id)
                .map_or_else(SharedString::default, |it| it.name.clone().into()),
            Self::NoFolder => t(Text::EditNoFolder),
            Self::Tag(tag) => tag.clone().into(),
            Self::Trash => t(Text::NavTrash),
            Self::Agents => t(Text::AgentsTitle),
            Self::Organize => t(Text::OrganizeTitle),
            Self::Settings => t(Text::AppSettings),
        }
    }

    /// Whether the place is still there after a change of the vault.
    pub fn is_in(&self, index: &Index) -> bool {
        match self {
            Self::Folder(id) => index.folders.iter().any(|it| it.id == *id),
            // Without folders, it would be the same as everything.
            Self::NoFolder => {
                !index.folders.is_empty() && index.items.iter().any(|it| self.has(it))
            }
            Self::Tag(_) => index.items.iter().any(|it| self.has(it)),
            _ => true,
        }
    }
}

/// Lets the last places fade away while there are more of them below.
fn more_below(scroll: ScrollHandle, ground: Hsla) -> impl IntoElement {
    let draw = move |bounds, (), window: &mut Window, _: &mut App| {
        let left = f32::from(scroll.max_offset().y + scroll.offset().y);
        if left > 1.0 {
            let (from, to) = (ground.opacity(0.0), ground);
            let fade = linear_gradient(
                180.0,
                linear_color_stop(from, 0.0),
                linear_color_stop(to, 1.0),
            );
            window.paint_quad(fill(bounds, fade));
        }
    };
    canvas(|_, _, _| (), draw)
        .absolute()
        .left_0()
        .bottom_0()
        .w_full()
        .h(u(Px(36.0)))
}

type OnGo = std::rc::Rc<dyn Fn(Place, &mut Window, &mut App)>;
type OnDrop = std::rc::Rc<dyn Fn(Place, Vec<String>, &mut Window, &mut App)>;
type OnLock = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// The rail. Shows only icons where there is little room.
pub struct Nav {
    index: std::sync::Arc<Index>,
    place: Place,
    is_narrow: bool,
    has_agents: bool,
    has_settings: bool,
    scroll: ScrollHandle,
    on_go: OnGo,
    on_lock: OnLock,
    on_drop: Option<OnDrop>,
}

impl Nav {
    pub fn new(
        index: std::sync::Arc<Index>,
        place: Place,
        is_narrow: bool,
        has_settings: bool,
        scroll: ScrollHandle,
        on_go: impl Fn(Place, &mut Window, &mut App) + 'static,
        on_lock: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            index,
            place,
            is_narrow,
            has_agents: false,
            has_settings,
            scroll,
            on_go: std::rc::Rc::new(on_go),
            on_lock: Box::new(on_lock),
            on_drop: None,
        }
    }

    /// Takes the ids of the items that the user drops on a folder or a tag.
    pub fn on_drop(
        mut self,
        on_drop: impl Fn(Place, Vec<String>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_drop = Some(std::rc::Rc::new(on_drop));
        self
    }

    /// Whether there is a place for agents.
    pub const fn agents(mut self, has_agents: bool) -> Self {
        self.has_agents = has_agents;
        self
    }

    fn entry(
        &self,
        id: impl Into<ElementId>,
        image: &'static str,
        label: SharedString,
        count: Option<usize>,
        is_current: bool,
        cx: &App,
    ) -> oriel_ui::gpui::Stateful<oriel_ui::gpui::Div> {
        let it = palette(cx);
        let color = if is_current {
            it.rail_fg
        } else {
            it.rail_muted
        };
        let is_narrow = self.is_narrow;
        // Without their names, all folders and all tags would look the same.
        let is_named = is_narrow && matches!(image, FOLDER | TAG);
        let entry_label = label.clone();
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(label.clone())
            .aria_selected(is_current)
            .relative()
            .tab_index(0)
            .flex()
            .flex_none()
            .items_center()
            .gap(u(space::X3))
            .h(u(Px(if is_named { 42.0 } else { 32.0 })))
            .px(u(Px(if is_named {
                0.0
            } else if is_narrow {
                6.0
            } else {
                10.0
            })))
            .rounded(u(radius::MD))
            .cursor_pointer()
            .typeset(&typography::LABEL)
            .text_color(color)
            .when(is_current, |this| {
                let ground = div().absolute().inset_0().child(
                    div()
                        .size_full()
                        .rounded(u(radius::MD))
                        .bg(it.rail_active)
                        .enters("ground", Px(0.0)),
                );
                this.child(ground)
            })
            .when(!is_current, |this| {
                this.hover(move |this| this.bg(it.rail_active.opacity(0.5)))
            })
            .border_2()
            .border_color(oriel_ui::gpui::transparent_black())
            // Inside, because the scrolling list would cut off a ring around it.
            .focus_visible(move |this| this.border_color(it.rail_fg))
            .map(|this| {
                if is_named {
                    let name = div()
                        .relative()
                        .max_w_full()
                        .truncate()
                        .text_size(u(Px(10.0)))
                        .line_height(u(Px(12.0)))
                        .child(label.clone());
                    this.flex_col()
                        .justify_center()
                        .gap(u(Px(2.0)))
                        .child(icon(image, color).relative().size(u(Px(16.0))))
                        .child(name)
                } else {
                    this.child(icon(image, color).relative())
                }
            })
            .when(!is_narrow, |this| {
                let label = div().relative().flex_1().min_w_0().truncate();
                this.child(label.child(entry_label))
                    .children(count.filter(|it| *it > 0).map(|count| {
                        div()
                            .relative()
                            .flex_none()
                            .typeset(&typography::CAPTION)
                            .text_color(color.opacity(0.8))
                            .child(count.to_string())
                    }))
            })
            .when(is_narrow, |this| this.tooltip(tooltip(label)))
    }

    fn place(
        &self,
        id: impl Into<ElementId>,
        image: &'static str,
        label: SharedString,
        place: Place,
        cx: &App,
    ) -> AnyElement {
        let on_go = self.on_go.clone();
        let count = self.index.items.iter().filter(|it| place.has(it)).count();
        let it = palette(cx);
        let takes = matches!(place, Place::Folder(_) | Place::NoFolder | Place::Tag(_));
        let on_drop = self.on_drop.clone().filter(|_| takes);
        self.entry(id, image, label, Some(count), self.place == place, cx)
            .when_some(on_drop, |this, on_drop| {
                let (to, wants) = (place.clone(), place.clone());
                this.can_drop(move |it, _, _| {
                    // Those that are there already would not change.
                    it.downcast_ref::<Dragged>()
                        .is_some_and(|it| it.items().any(|it| !wants.has(it)))
                })
                .drag_over::<Dragged>(move |style, _, _, _| {
                    style.bg(it.rail_active).border_color(it.rail_fg)
                })
                .on_drop(move |dragged: &Dragged, window, cx| {
                    on_drop(to.clone(), dragged.ids(), window, cx);
                })
            })
            .on_click(move |_, window, cx| on_go(place.clone(), window, cx))
            .into_any_element()
    }
}

impl Nav {
    pub fn render(self, cx: &App) -> impl IntoElement + use<> {
        let it = palette(cx);
        let mut places = vec![
            self.place("all", "vault.allItems", t(Text::NavAll), Place::All, cx),
            self.place(
                "favorites",
                "vault.favorites",
                t(Text::NavFavorites),
                Place::Favorites,
                cx,
            ),
        ];
        // Kinds that the user does not have would only be in the way.
        for (at, (kind, image, label)) in KINDS.into_iter().enumerate() {
            let place = Place::Kind(kind);
            if self.place == place || self.index.items.iter().any(|it| place.has(it)) {
                places.push(self.place(("kind", at), image, t(label), place, cx));
            }
        }
        let heading = |id: &'static str, text: Text| {
            let on_go = self.on_go.clone();
            let edit = div()
                .id(id)
                .role(Role::Button)
                .aria_label(t(Text::OrganizeTitle))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(u(Px(24.0)))
                .rounded(u(radius::SM))
                .border_2()
                .border_color(oriel_ui::gpui::transparent_black())
                .tab_index(0)
                .cursor_pointer()
                .hover(move |this| this.bg(it.rail_active))
                .focus_visible(move |this| this.border_color(it.rail_fg))
                .tooltip(tooltip(t(Text::OrganizeTitle)))
                .child(icon("action.edit", it.rail_muted).size(u(Px(14.0))))
                .on_click(move |_, window, cx| on_go(Place::Organize, window, cx));
            div()
                .flex()
                .flex_none()
                .items_center()
                .pt(u(space::X3))
                .pl(u(space::X3))
                .pr(u(space::X1))
                .typeset(&typography::CAPTION)
                .text_color(it.rail_muted)
                .when(!self.is_narrow, |this| {
                    this.child(div().flex_1().min_w_0().child(t(text)))
                        .child(edit)
                })
                .into_any_element()
        };
        // Without folders too, because this is the way to the first one.
        places.push(heading("edit-folders", Text::NavFolders));
        for (at, folder) in self.index.folders.iter().enumerate() {
            let place = Place::Folder(folder.id.clone());
            let name = folder.name.clone().into();
            places.push(self.place(("folder", at), FOLDER, name, place, cx));
        }
        if Place::NoFolder.is_in(&self.index) {
            let name = t(Text::EditNoFolder);
            places.push(self.place("no-folder", FOLDER, name, Place::NoFolder, cx));
        }
        let tags = self.index.tags();
        if !tags.is_empty() {
            places.push(heading("edit-tags", Text::NavTags));
        }
        for (at, (tag, _)) in tags.into_iter().enumerate() {
            let place = Place::Tag(tag.to_owned());
            places.push(self.place(("tag", at), TAG, tag.to_owned().into(), place, cx));
        }
        let trash = self.place("trash", "vault.trash", t(Text::NavTrash), Place::Trash, cx);
        let agents = self.has_agents.then(|| {
            let label = t(Text::AgentsTitle);
            self.place("agents", "state.agentActive", label, Place::Agents, cx)
        });
        // Where there is room, the headings have a button for it.
        let organize = self.is_narrow.then(|| {
            let label = t(Text::OrganizeTitle);
            self.place("organize", "item.collection", label, Place::Organize, cx)
        });
        let settings = self.has_settings.then(|| {
            let label = t(Text::AppSettings);
            self.place("settings", "action.settings", label, Place::Settings, cx)
        });
        let lock = self
            .entry(
                "lock",
                "action.lock",
                m(Message::ActionLock),
                None,
                false,
                cx,
            )
            .aria_keyshortcuts(keys("L", cx));
        div()
            .flex()
            .flex_col()
            .flex_none()
            .h_full()
            .w(u(Px(if self.is_narrow { NARROW_RAIL } else { RAIL })))
            .p(u(space::X2))
            .gap(u(space::X2))
            .bg(it.rail_base)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(u(space::X2))
                    .px(u(if self.is_narrow { space::X1 } else { space::X2 }))
                    .py(u(space::X2))
                    .child(mark(Px(28.0), it.mark_side, it.mark_middle))
                    .when(!self.is_narrow, |this| {
                        this.child(
                            div()
                                .typeset(&typography::TITLE)
                                .text_color(it.rail_fg)
                                .child("Oriel"),
                        )
                    }),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("places")
                            .role(Role::Navigation)
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .gap(u(Px(2.0)))
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .children(places),
                    )
                    .child(more_below(self.scroll, it.rail_base)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap(u(Px(2.0)))
                    .children(organize)
                    .child(trash)
                    .children(agents)
                    .children(settings)
                    .child(lock.on_click(self.on_lock)),
            )
    }
}
