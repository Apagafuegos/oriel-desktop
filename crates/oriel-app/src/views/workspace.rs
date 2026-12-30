//! The open vault: its places, the items of one of them, and one item.

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use oriel_services::requests::{
    ChangeItems, DeclineBiometrics, GetBiometrics, GetIndex, TurnOnBiometrics,
};
use oriel_services::{
    Arrange, BiometricSetup, Draft, Index, ItemKind, ItemSummary, Search, ServiceError,
};
use oriel_ui::gpui::prelude::*;
use oriel_ui::gpui::{
    AnyElement, App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Role, ScrollHandle,
    ScrollStrategy, SharedString, Task, Toggled, UniformListScrollHandle, Window, div, point, px,
    uniform_list,
};
use oriel_ui::{
    Button, ButtonKind, IconButton, InputEvent, InputState, Moves, Px, Scrollbar, TextField,
    Typeset, check, icon, mark, notice, palette, radius, space, text_input, typography, u,
};

use super::agents::AgentsPage;
use super::detail::{Detail, DetailEvent};
use super::dragging::{DragChip, Dragged};
use super::form::{FormEvent, ItemForm};
use super::look::{copy_label, main_field, short_labels, signs, tile_of};
use super::nav::{KINDS, NARROW_RAIL, Nav, Place, RAIL, icon_of, type_name};
use super::organize::{GoTo, Organizer};
use super::picked::{Picked, PickedEvent};
use super::settings::{Changed, Settings};
use crate::Services;
use crate::copying::{Copying, LookAt, Told, keys};
use crate::shared::{Agents, Shared};
use crate::texts::{Message, Text, count, error_text, field_label, m, named, t};
use oriel_ui::keymap::{
    CopyCode, CopyPassword, CopyUsername, EditItem, FocusSearch, GoBack, LockVault, NewItem,
    OpenItem, PickAll, PickItem, SaveItem, SelectNext, SelectPrevious,
};

/// Below this, the rail shows only icons.
const WIDE: f32 = 1000.0;
/// Below this, either the list or an item is there.
const TWO_PANES: f32 = 720.0;
const LIST: f32 = 344.0;
const ROW: f32 = 60.0;
/// Below this, the labels of an item are above their values.
const DETAIL_WIDE: f32 = 480.0;
const TOLD_FOR: Duration = Duration::from_secs(4);

/// Asks the shell to sign in again.
pub struct SignInAgain;
impl EventEmitter<SignInAgain> for Workspace {}

/// What is in the place of the item.
enum Adding {
    No,
    /// The user chooses what to add.
    Kind,
    /// Also for changing an item.
    Form(Entity<ItemForm>),
}

/// What takes the place of the items.
#[derive(Clone)]
enum Page {
    Agents(Entity<AgentsPage>),
    Settings(Entity<Settings>),
}

pub struct Workspace {
    services: Services,
    copying: Entity<Copying>,
    index: Arc<Index>,
    search: Search,
    is_loaded: bool,
    error: Option<ServiceError>,
    place: Place,
    query: Entity<InputState>,
    /// Positions in the index.
    rows: Vec<usize>,
    selected: Option<String>,
    detail: Option<Entity<Detail>>,
    adding: Adding,
    /// An item that was just saved, to be shown once the list has it.
    wanted: Option<String>,
    /// Matters only where there is room for one pane.
    is_item_open: bool,
    focus: FocusHandle,
    list_focus: FocusHandle,
    scroll: UniformListScrollHandle,
    /// Of the rail.
    places: ScrollHandle,
    is_online: bool,
    needs_sign_in: bool,
    told: Option<(SharedString, Task<()>)>,
    /// How many messages there have been, and how often the list has started anew.
    messages: usize,
    lists: usize,
    /// `None` until the services have answered.
    setup: Option<BiometricSetup>,
    page: Option<Page>,
    agents: Entity<Agents>,
    organizer: Option<Entity<Organizer>>,
    /// Items that the user wants to change together. They stay while the user searches for more.
    picked: HashSet<String>,
    /// Every row has a box, also while nothing is picked yet.
    is_picking: bool,
    /// Where a selection of several in a row begins.
    anchor: Option<String>,
    /// There while something is picked.
    picking: Option<Entity<Picked>>,
}

impl Workspace {
    pub fn new(
        services: Services,
        copying: Entity<Copying>,
        needs_sign_in: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = text_input(window, cx);
        query.update(cx, |it, cx| {
            it.set_placeholder(t(Text::SearchLabel), window, cx);
            it.focus(window, cx);
        });
        cx.subscribe_in(&query, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::Change) {
                this.selected = None;
                // It searches the whole vault, whatever was on the screen before. Only the trash
                // stays apart.
                let is_searching = !this.query.read(cx).value().is_empty();
                if is_searching && this.place != Place::Trash {
                    this.place = Place::All;
                }
                this.fill(window, cx);
            }
        })
        .detach();
        cx.subscribe(&copying, |this, _, Told(text), cx| {
            this.tell(text.clone(), cx)
        })
        .detach();
        cx.subscribe_in(&copying, window, |this, _, LookAt(id), window, cx| {
            this.unpick(cx);
            if this.selected.as_ref() != Some(id) {
                this.select(Some(id.clone()), window, cx);
            }
            this.is_item_open = true;
            cx.notify();
        })
        .detach();
        cx.observe(&copying, |_, _, cx| cx.notify()).detach();
        // What had the focus may be gone, such as a password field. Without a focus here, no
        // shortcut would work.
        cx.on_focus_lost(window, |this, window, cx| this.rest(window, cx))
            .detach();
        let agents = Shared::of(&services, cx).agents;
        cx.observe(&agents, |_, _, cx| cx.notify()).detach();
        let index = Arc::new(Index::default());
        let mut this = Self {
            services,
            copying,
            search: Search::new(index.clone()),
            index,
            is_loaded: false,
            error: None,
            place: Place::All,
            query,
            rows: Vec::new(),
            selected: None,
            detail: None,
            adding: Adding::No,
            wanted: None,
            is_item_open: false,
            focus: cx.focus_handle(),
            list_focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            places: ScrollHandle::new(),
            is_online: true,
            needs_sign_in,
            told: None,
            messages: 0,
            lists: 0,
            setup: None,
            page: None,
            agents,
            organizer: None,
            picked: HashSet::new(),
            is_picking: false,
            anchor: None,
            picking: None,
        };
        this.load(window, cx);
        this.load_setup(cx);
        this
    }

    pub fn set_online(&mut self, is_online: bool, cx: &mut Context<Self>) {
        self.is_online = is_online;
        cx.notify();
    }

    fn tell(&mut self, text: SharedString, cx: &mut Context<Self>) {
        let hide = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TOLD_FOR).await;
            let _ = this.update(cx, |this, cx| {
                this.told = None;
                cx.notify();
            });
        });
        self.told = Some((text, hide));
        self.messages += 1;
        cx.notify();
    }

    /// Shows one item, or does so once the list has it.
    pub fn look_at(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.leave(window, cx, move |this, window, cx| {
            this.page = None;
            this.organizer = None;
            this.unpick(cx);
            this.wanted = Some(id.clone());
            this.show_wanted(window, cx);
            this.rest(window, cx);
        });
    }

    /// Asks what the user can decide about the fingerprint.
    fn load_setup(&mut self, cx: &mut Context<Self>) {
        let setup = self.services.call(GetBiometrics);
        cx.spawn(async move |this, cx| {
            let Ok(setup) = setup.await else { return };
            let _ = this.update(cx, |this, cx| {
                this.setup = Some(setup);
                if let Some(Page::Settings(settings)) = &this.page {
                    settings.update(cx, |it, cx| it.set_setup(setup, cx));
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The answer to the offer. Where the user has to know something before, the settings say it.
    pub fn accept_offer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(setup) = &mut self.setup else { return };
        if setup.is_weak {
            self.go(Place::Settings, window, cx);
            if let Some(Page::Settings(settings)) = &self.page {
                settings.update(cx, |it, cx| it.start(window, cx));
            }
            return;
        }
        setup.is_offered = false;
        cx.notify();
        let answer = self.services.call(TurnOnBiometrics {
            password: None,
            pin: None,
        });
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| {
                match answer {
                    Ok(()) | Err(ServiceError::Cancelled) => {}
                    Err(error) => this.tell(error_text(error), cx),
                }
                this.load_setup(cx);
            });
        })
        .detach();
    }

    fn decline_offer(&mut self, cx: &mut Context<Self>) {
        if let Some(setup) = &mut self.setup {
            setup.is_offered = false;
        }
        let answer = self.services.call(DeclineBiometrics);
        cx.background_spawn(answer).detach();
        cx.notify();
    }

    fn offer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.setup.filter(|it| it.is_offered)?;
        let it = palette(cx);
        let offer = div()
            .id("offer")
            .role(Role::Group)
            .flex()
            .flex_col()
            .flex_none()
            .gap(u(space::X3))
            .m(u(space::X3))
            .p(u(space::X4))
            .rounded(u(radius::LG))
            .border_1()
            .border_color(it.border_divider)
            .bg(it.surface_raised)
            .child(
                div()
                    .flex()
                    .gap(u(space::X3))
                    .child(icon("action.biometricFingerprint", it.text_muted))
                    .child(
                        div()
                            .typeset(&typography::BODY_STRONG)
                            .flex_1()
                            .min_w_0()
                            .child(t(Text::BiometricsOffer)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(u(space::X2))
                    .child(
                        Button::new("accept", t(Text::BiometricsTurnOn), ButtonKind::Primary)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.accept_offer(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("decline", t(Text::BiometricsNotNow), ButtonKind::Quiet)
                            .on_click(cx.listener(|this, _, _, cx| this.decline_offer(cx))),
                    ),
            );
        Some(offer.into_any_element())
    }

    /// Reads the vault again.
    pub fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.services.call(GetIndex);
        cx.spawn_in(window, async move |this, cx| {
            let index = index.await;
            let _ = this.update_in(cx, |this, window, cx| {
                match index {
                    Ok(index) => {
                        // It may be about what has just changed.
                        let told = this.told.take();
                        let (place, before) = (this.place.clone(), this.shown_ids());
                        this.search = Search::new(index.clone());
                        this.index = index;
                        this.is_loaded = true;
                        this.error = None;
                        if !this.place.is_in(&this.index) {
                            this.place = Place::All;
                        }
                        this.show_wanted(window, cx);
                        if this.place == place {
                            this.refill(&before, window, cx);
                        } else {
                            this.fill(window, cx);
                        }
                        this.told = told.or(this.told.take());
                        this.renew_picked(window, cx);
                        if let Some(organizer) = &this.organizer {
                            let index = this.index.clone();
                            organizer.update(cx, |it, cx| it.set_index(index, cx));
                        }
                        if let Adding::Form(form) = &this.adding {
                            let index = this.index.clone();
                            form.update(cx, |it, cx| it.set_index(index, cx));
                        }
                        let selected = this.selected.as_deref();
                        if let (Some(detail), Some(item)) =
                            (&this.detail, selected.and_then(|it| this.item(it)))
                        {
                            let (item, index) = (item.clone(), this.index.clone());
                            detail.update(cx, |it, cx| it.renew(item, index, cx));
                        }
                    }
                    // The shell is about to show the door.
                    Err(ServiceError::VaultLocked) => {}
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn shown_ids(&self) -> Vec<String> {
        let rows = self.rows.iter();
        rows.map(|it| self.index.items[*it].id.clone()).collect()
    }

    /// Finds the rows again after a change of the vault. The user stays where they are in the list,
    /// also when the open item or rows above have gone. `before` is what the list had.
    fn refill(&mut self, before: &[String], window: &mut Window, cx: &mut Context<Self>) {
        self.find(cx);
        let now = self.shown_ids();
        let height = u(Px(ROW)).to_pixels(window.rem_size());
        let handle = self.scroll.0.borrow().base_handle.clone();
        let offset = handle.offset();
        let top = (-offset.y / height).max(0.0);
        // At the very top, what is new there comes into view.
        if top > 0.0
            && let Some((from, to)) = moved(before, &now, top as usize)
        {
            let by = height * (to as f32 - from as f32);
            handle.set_offset(point(offset.x, (offset.y - by).min(px(0.0))));
        }
        let selected = self.selected.as_ref();
        if !now.iter().any(|it| Some(it) == selected) {
            let at = before.iter().position(|it| Some(it) == selected);
            let next = at.and_then(|at| nearest(before, &now, at));
            let next = next.or_else(|| now.first()).cloned();
            // A form stays, whatever happens to the list beside it.
            self.is_item_open &= matches!(self.adding, Adding::Form(_));
            self.select(next, window, cx);
        }
        cx.notify();
    }

    /// Finds the rows for the place and the query.
    fn find(&mut self, cx: &App) {
        let query = self.query.read(cx).value();
        let found = self.search.find(&query);
        let has = |at: &usize| {
            let item = self.index.items.get(*at);
            item.is_some_and(|it| self.place.has(it))
        };
        self.rows = found.into_iter().filter(has).collect();
    }

    /// Shows the rows of another place or query, and keeps the selection if it is among them.
    fn fill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find(cx);
        let selected = self.selected.as_ref();
        if !self
            .rows
            .iter()
            .any(|it| Some(&self.index.items[*it].id) == selected)
        {
            let first = self.rows.first().map(|it| self.index.items[*it].id.clone());
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
            // A form stays, whatever happens to the list beside it.
            self.is_item_open &= matches!(self.adding, Adding::Form(_));
            self.select(first, window, cx);
        }
        cx.notify();
    }

    /// Goes to the item that was just saved.
    fn show_wanted(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_loaded {
            return;
        }
        let Some(id) = self.wanted.take() else { return };
        let Some(item) = self.item(&id) else { return };
        if !self.place.has(item) {
            self.place = Place::All;
        }
        // A search that finds it stays.
        self.find(cx);
        if !self.rows.iter().any(|it| self.index.items[*it].id == id) {
            self.query.update(cx, |it, cx| it.set_value("", window, cx));
        }
        self.select(Some(id.clone()), window, cx);
        self.fill(window, cx);
        self.is_item_open = true;
        let mut rows = self.rows.iter();
        if let Some(at) = rows.position(|it| self.index.items[*it].id == id) {
            self.scroll.scroll_to_item(at, ScrollStrategy::Nearest);
        }
    }

    /// Does something that takes the place of the form. Asks first if that loses changes.
    fn leave(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let Adding::Form(form) = &self.adding else {
            self.adding = Adding::No;
            return then(self, window, cx);
        };
        let this = cx.entity().downgrade();
        let then = Rc::new(move |window: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |this, cx| then(this, window, cx));
        });
        form.update(cx, |it, cx| it.leave(then, window, cx));
        self.is_item_open = true;
        cx.notify();
    }

    fn open_form(&mut self, draft: Draft, window: &mut Window, cx: &mut Context<Self>) {
        self.unpick(cx);
        let (services, index) = (self.services.clone(), self.index.clone());
        let form = cx.new(|cx| ItemForm::new(services, index, draft, window, cx));
        cx.subscribe_in(&form, window, |this, _, event, window, cx| {
            this.adding = Adding::No;
            this.rest(window, cx);
            match event {
                FormEvent::Saved(id) => {
                    this.wanted = Some(id.clone());
                    this.load(window, cx);
                }
                // In a narrow window, there may be no item behind the form.
                FormEvent::Closed => this.is_item_open &= this.detail.is_some(),
            }
            cx.notify();
        })
        .detach();
        self.adding = Adding::Form(form);
        self.is_item_open = true;
        cx.notify();
    }

    /// Adds an item. In a place of one kind, it is of that kind.
    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave(window, cx, |this, window, cx| {
            this.unpick(cx);
            if this.has_page() {
                this.go(Place::All, window, cx);
            }
            if let Place::Kind(kind) = this.place.clone() {
                return this.add_kind(&kind, window, cx);
            }
            this.adding = Adding::Kind;
            this.is_item_open = true;
            window.focus(&this.focus, cx);
            cx.notify();
        });
    }

    fn add_kind(&mut self, kind: &ItemKind, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut draft) = Draft::new(kind) else {
            return;
        };
        if let Place::Folder(id) = &self.place {
            draft.item.folder_id = Some(id.clone());
        }
        self.open_form(draft, window, cx);
    }

    /// What the user can add.
    fn kinds(&self, cx: &mut Context<Self>) -> AnyElement {
        let it = palette(cx);
        let kinds = KINDS.iter().enumerate().map(|(at, (kind, ..))| {
            div()
                .id(("add", at))
                .role(Role::Button)
                .aria_label(type_name(kind))
                .flex()
                .items_center()
                .gap(u(space::X3))
                .w(u(Px(200.0)))
                .p(u(space::X4))
                .rounded(u(radius::LG))
                .border_1()
                .border_color(it.border_divider)
                .bg(it.surface_raised)
                .typeset(&typography::BODY_STRONG)
                .tab_index(0)
                .cursor_pointer()
                .hover(move |this| this.bg(it.surface_subtle))
                .focus_visible(move |this| {
                    this.shadow(oriel_ui::focus_ring(it.focus, it.surface_base))
                })
                .child(icon(icon_of(kind), it.text_muted))
                .child(div().flex_1().min_w_0().child(type_name(kind)))
                .on_click(cx.listener(move |this, _, window, cx| this.add_kind(kind, window, cx)))
        });
        let title = div()
            .flex()
            .items_center()
            .gap(u(space::X3))
            .child(
                div()
                    .id("add-title")
                    .role(Role::Heading)
                    .typeset(&typography::HEADING)
                    .flex_1()
                    .child(t(Text::ItemNew)),
            )
            .child(
                IconButton::new("add-close", "action.close", m(Message::ActionCancel))
                    .on_click(cx.listener(|this, _, window, cx| this.go_back(window, cx))),
            );
        div()
            .id("kinds")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(u(space::X5))
            .p(u(space::X6))
            .child(title)
            .child(div().flex().flex_wrap().gap(u(space::X3)).children(kinds))
            .into_any_element()
    }

    fn item(&self, id: &str) -> Option<&ItemSummary> {
        self.index.items.iter().find(|it| it.id == id)
    }

    fn select(&mut self, item_id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected == item_id && self.detail.is_some() == item_id.is_some() {
            return;
        }
        let item = item_id.as_deref().and_then(|it| self.item(it)).cloned();
        self.detail = item.map(|item| {
            let (services, copying) = (self.services.clone(), self.copying.clone());
            let index = self.index.clone();
            let detail = cx.new(|cx| Detail::new(services, copying, item, index, window, cx));
            cx.subscribe_in(&detail, window, |this, _, event, window, cx| match event {
                DetailEvent::Back => this.go_back(window, cx),
                DetailEvent::Edit(draft) => this.open_form((**draft).clone(), window, cx),
                DetailEvent::Show => {
                    this.is_item_open = true;
                    cx.notify();
                }
            })
            .detach();
            detail
        });
        self.selected = item_id;
        // It was about the other item.
        self.told = None;
        cx.notify();
    }

    /// Whether something other than items is on the screen.
    const fn has_page(&self) -> bool {
        self.page.is_some() || self.organizer.is_some()
    }

    fn unpick(&mut self, cx: &mut Context<Self>) {
        self.picked.clear();
        self.is_picking = false;
        (self.anchor, self.picking) = (None, None);
        cx.notify();
    }

    /// Shows what can be done with what is picked now, if that is anything.
    fn renew_picked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_trash = self.place == Place::Trash;
        let items = self.index.items.iter();
        let items: Vec<_> = items
            .filter(|it| self.picked.contains(&it.id) && it.deleted_at.is_some() == is_trash)
            .cloned()
            .collect();
        self.picked = items.iter().map(|it| it.id.clone()).collect();
        if items.is_empty() {
            // In a narrow window, the list has to come back.
            self.is_item_open &= self.picking.is_none();
            self.picking = None;
            return cx.notify();
        }
        let index = self.index.clone();
        if let Some(picking) = &self.picking {
            return picking.update(cx, |it, cx| it.renew(index, items, cx));
        }
        self.is_item_open = false;
        let services = self.services.clone();
        let picking = cx.new(|cx| Picked::new(services, index, items, window, cx));
        cx.subscribe_in(&picking, window, |this, _, event, window, cx| {
            this.is_item_open = false;
            match event {
                PickedEvent::Back => {}
                PickedEvent::Closed => this.unpick(cx),
                PickedEvent::Done(text) => {
                    this.tell(text.clone(), cx);
                    this.unpick(cx);
                }
            }
            cx.notify();
            this.rest(window, cx);
        })
        .detach();
        self.picking = Some(picking);
        cx.notify();
    }

    fn toggle_picking(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_picking {
            return self.unpick(cx);
        }
        self.leave(window, cx, |this, _, cx| {
            this.is_picking = true;
            cx.notify();
        });
    }

    /// Picks an item, or no longer.
    pub fn pick(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let id = id.to_owned();
        self.leave(window, cx, move |this, window, cx| {
            if !this.picked.remove(&id) {
                this.picked.insert(id.clone());
            }
            this.is_picking = true;
            this.anchor = Some(id.clone());
            this.renew_picked(window, cx);
            this.rest(window, cx);
        });
    }

    /// Picks everything from the last one to this one.
    fn pick_to(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let id = id.to_owned();
        self.leave(window, cx, move |this, window, cx| {
            let ids: Vec<_> = this
                .rows
                .iter()
                .map(|it| &this.index.items[*it].id)
                .collect();
            let from = this.anchor.as_ref().or(this.selected.as_ref());
            let at = |id: Option<&String>| ids.iter().position(|it| Some(*it) == id);
            let Some(to) = at(Some(&id)) else { return };
            let from = at(from).unwrap_or(to);
            let range = from.min(to)..=from.max(to);
            let added: Vec<_> = ids[range].iter().map(|it| (*it).clone()).collect();
            this.anchor.get_or_insert_with(|| ids[from].clone());
            this.is_picking = true;
            this.picked.extend(added);
            this.renew_picked(window, cx);
            this.rest(window, cx);
        });
    }

    /// Picks everything that the list shows.
    pub fn pick_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave(window, cx, |this, window, cx| {
            let rows = this.rows.iter();
            let ids: Vec<_> = rows.map(|it| this.index.items[*it].id.clone()).collect();
            this.is_picking = true;
            this.picked.extend(ids);
            this.renew_picked(window, cx);
        });
    }

    fn click(
        &mut self,
        id: String,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keys = event.modifiers();
        if keys.shift {
            return self.pick_to(&id, window, cx);
        }
        if keys.secondary(cx) || self.is_picking {
            return self.pick(&id, window, cx);
        }
        self.leave(window, cx, move |this, window, cx| {
            this.is_item_open = true;
            this.select(Some(id.clone()), window, cx);
            this.rest(window, cx);
            cx.notify();
        });
    }

    /// Puts items into a folder, or adds a tag to them.
    pub fn drop_on(
        &mut self,
        place: Place,
        ids: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.leave(window, cx, move |this, _, cx| {
            let mut change = Arrange::default();
            match &place {
                Place::Folder(id) => change.folder = Some(Some(id.clone())),
                Place::NoFolder => change.folder = Some(None),
                Place::Tag(tag) => change.add_tags.push(tag.clone()),
                _ => return,
            }
            let answer = this.services.call(ChangeItems::Arrange {
                ids: ids.clone(),
                change,
                new_folder: None,
            });
            let ids = ids.clone();
            cx.spawn(async move |this, cx| {
                let answer = answer.await;
                let _ = this.update(cx, |this, cx| match answer {
                    Ok(changed) => {
                        // Others may have been picked meanwhile.
                        if ids.len() == this.picked.len()
                            && ids.iter().all(|it| this.picked.contains(it))
                        {
                            this.unpick(cx);
                        }
                        this.tell(count(Text::PickDone, changed), cx);
                    }
                    Err(error) => this.tell(error_text(error), cx),
                });
            })
            .detach();
            cx.notify();
        });
    }

    /// Positions in the index of what is picked.
    fn picked_rows(&self) -> Rc<[usize]> {
        if self.picked.is_empty() {
            return Rc::default();
        }
        let items = self.index.items.iter().enumerate();
        let picked = items.filter(|(_, it)| self.picked.contains(&it.id));
        picked.map(|(at, _)| at).collect()
    }

    /// How many are picked, below the list so that no row moves.
    fn pick_bar(&self, has_two_panes: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.is_picking {
            return None;
        }
        let it = palette(cx);
        let is_all = self
            .rows
            .iter()
            .all(|it| self.picked.contains(&self.index.items[*it].id));
        let bar = div()
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap(u(space::X1))
            .pl(u(space::X5))
            .pr(u(space::X3))
            .py(u(space::X2))
            .border_t_1()
            .border_color(it.border_divider)
            .child(
                div()
                    .id("pick-count")
                    .role(Role::Status)
                    .flex_1()
                    .typeset(&typography::LABEL)
                    .child(count(Text::PickCount, self.picked.len())),
            )
            .when(!is_all, |this| {
                this.child(
                    Button::new("pick-all", t(Text::PickAll), ButtonKind::Quiet)
                        .on_click(cx.listener(|this, _, window, cx| this.pick_all(window, cx))),
                )
            })
            .when(!has_two_panes && !self.picked.is_empty(), |this| {
                this.child(
                    Button::new("pick-change", t(Text::PickChange), ButtonKind::Primary).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.is_item_open = true;
                            cx.notify();
                        }),
                    ),
                )
            })
            .child(
                IconButton::new("pick-none", "action.close", m(Message::ActionCancel))
                    .on_click(cx.listener(|this, _, _, cx| this.unpick(cx))),
            );
        Some(bar.into_any_element())
    }

    fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.selected.as_ref();
        let rows = self.rows.iter();
        let now = rows
            .map(|it| Some(&self.index.items[*it].id))
            .position(|it| it == selected);
        let next = now.map_or(0, |it| it.saturating_add_signed(by));
        let next = next.min(self.rows.len().saturating_sub(1));
        if let Some(at) = self.rows.get(next) {
            let id = self.index.items[*at].id.clone();
            self.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
            self.leave(window, cx, move |this, window, cx| {
                this.select(Some(id.clone()), window, cx);
            });
        }
    }

    pub fn go(&mut self, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        self.page = None;
        self.organizer = None;
        self.unpick(cx);
        if place == Place::Agents {
            let services = self.services.clone();
            let page = cx.new(|cx| AgentsPage::new(services, window, cx));
            self.page = Some(Page::Agents(page));
            window.focus(&self.focus, cx);
        }
        if place == Place::Organize {
            let (services, index) = (self.services.clone(), self.index.clone());
            let organizer = cx.new(|cx| Organizer::new(services, index, window, cx));
            cx.subscribe_in(&organizer, window, |this, _, GoTo(place), window, cx| {
                this.go(place.clone(), window, cx);
                this.rest(window, cx);
            })
            .detach();
            self.organizer = Some(organizer);
            window.focus(&self.focus, cx);
        }
        if place == Place::Settings
            && let Some(setup) = self.setup
        {
            let services = self.services.clone();
            let settings = cx.new(|cx| Settings::new(services, setup, window, cx));
            cx.subscribe(&settings, |this, _, _: &Changed, cx| this.load_setup(cx))
                .detach();
            self.page = Some(Page::Settings(settings));
            // Otherwise the hidden search would keep the focus, and no shortcut would work.
            window.focus(&self.focus, cx);
            // Something may have changed since, such as the fingers that the computer knows.
            self.load_setup(cx);
        }
        self.place = place;
        self.lists += 1;
        self.selected = None;
        self.query.update(cx, |it, cx| it.set_value("", window, cx));
        self.fill(window, cx);
    }

    fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.adding {
            Adding::No => {}
            Adding::Form(_) => return self.leave(window, cx, |_, _, _| ()),
            Adding::Kind => {
                self.adding = Adding::No;
                self.is_item_open = false;
                self.rest(window, cx);
                return cx.notify();
            }
        }
        if self.is_picking {
            // In a narrow window, first back to the list with what is picked.
            if self.is_item_open && window.viewport_size().width < px(TWO_PANES) {
                self.is_item_open = false;
            } else if !self.query.read(cx).value().is_empty() {
                // What is picked stays for the next search.
                self.query.update(cx, |it, cx| {
                    it.set_value("", window, cx);
                    it.focus(window, cx);
                });
                self.fill(window, cx);
                return;
            } else {
                self.unpick(cx);
            }
            self.rest(window, cx);
            return cx.notify();
        }
        if let Some(organizer) = &self.organizer
            && organizer.update(cx, Organizer::cancel)
        {
            return window.focus(&self.focus, cx);
        }
        if self.has_page() {
            self.go(Place::All, window, cx);
        }
        if self.is_item_open {
            self.is_item_open = false;
        } else {
            self.query.update(cx, |it, cx| it.set_value("", window, cx));
            self.fill(window, cx);
        }
        self.query.update(cx, |it, cx| it.focus(window, cx));
        cx.notify();
    }

    #[cfg(test)]
    pub fn form(&self) -> Option<Entity<ItemForm>> {
        match &self.adding {
            Adding::Form(form) => Some(form.clone()),
            _ => None,
        }
    }

    #[cfg(test)]
    pub fn is_offering(&self) -> bool {
        self.setup.is_some_and(|it| it.is_offered)
    }
    #[cfg(test)]
    pub fn has_form(&self) -> bool {
        matches!(self.adding, Adding::Form(_))
    }
    #[cfg(test)]
    pub fn selected(&self) -> Option<Entity<Detail>> {
        self.detail.clone()
    }
    #[cfg(test)]
    pub fn settings(&self) -> Option<Entity<Settings>> {
        match &self.page {
            Some(Page::Settings(settings)) => Some(settings.clone()),
            _ => None,
        }
    }
    #[cfg(test)]
    pub fn agents(&self) -> Option<Entity<AgentsPage>> {
        match &self.page {
            Some(Page::Agents(page)) => Some(page.clone()),
            _ => None,
        }
    }

    #[cfg(test)]
    pub fn tags(&self) -> Vec<(String, usize)> {
        let tags = self.index.tags().into_iter();
        tags.map(|(tag, count)| (tag.to_owned(), count)).collect()
    }
    #[cfg(test)]
    pub fn organizer(&self) -> Option<Entity<Organizer>> {
        self.organizer.clone()
    }
    #[cfg(test)]
    pub fn picking(&self) -> Option<Entity<Picked>> {
        self.picking.clone()
    }

    #[cfg(test)]
    pub fn shown(&self) -> Vec<String> {
        let rows = self.rows.iter();
        rows.map(|it| self.index.items[*it].name.clone()).collect()
    }

    /// Puts the focus where the keys for the list work.
    pub fn rest(&self, window: &mut Window, cx: &mut Context<Self>) {
        // The list may not be there, as in a narrow window.
        let is_list_shown = !self.has_page()
            && (!self.is_item_open || window.viewport_size().width >= px(TWO_PANES));
        let place = if is_list_shown {
            &self.list_focus
        } else {
            &self.focus
        };
        window.focus(place, cx);
    }

    fn copy(&self, fields: &[&str], window: &mut Window, cx: &mut Context<Self>) {
        if let (Some(detail), Adding::No, None) = (&self.detail, &self.adding, &self.picking) {
            detail.update(cx, |it, cx| it.copy_first(fields, window, cx));
        }
    }

    fn row(
        &self,
        at: usize,
        picked: &Rc<[usize]>,
        has_keys: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let position = *self.rows.get(at)?;
        let item: &ItemSummary = self.index.items.get(position)?;
        let it = palette(cx);
        let is_adding = match &self.adding {
            Adding::No => false,
            Adding::Kind => true,
            Adding::Form(form) => form.read(cx).is_new(),
        };
        let is_open = !is_adding && self.selected.as_ref() == Some(&item.id);
        let is_picked = self.picked.contains(&item.id);
        let is_selected = if self.is_picking { is_picked } else { is_open };
        let id = item.id.clone();
        let subtitle = item.subtitle.clone().filter(|it| !it.is_empty());
        let is_copyable = main_field(&item.kind).is_some() && item.deleted_at.is_none();
        let labels = short_labels(item, &self.index, cx).map(|it| {
            it.max_w(u(Px(112.0)))
                // The button takes their place.
                .when(is_copyable, |this| {
                    this.group_hover("row", Styled::invisible)
                })
        });
        let row = div()
            .id(at)
            .group("row")
            .relative()
            .role(Role::ListBoxOption)
            .aria_label(item.name.clone())
            .aria_selected(is_selected)
            .aria_position_in_set(at + 1)
            .aria_size_of_set(self.rows.len())
            .flex()
            .items_center()
            .gap(u(space::X3))
            .w_full()
            .h(u(Px(ROW)))
            .px(u(space::X3))
            .rounded(u(radius::LG))
            .border_2()
            .border_color(oriel_ui::gpui::transparent_black())
            .when(is_open && has_keys, |this| this.border_color(it.focus))
            .cursor_pointer()
            .when(is_selected, |this| this.bg(it.surface_selected))
            .when(!is_selected, |this| {
                this.hover(move |this| this.bg(it.surface_subtle))
            })
            .child(
                // Its own ground would be the one of the row.
                self.row_tile(at, item, is_picked, cx),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(u(Px(2.0)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(u(space::X1))
                            .typeset(&typography::BODY_STRONG)
                            .child(div().min_w_0().truncate().child(item.name.clone()))
                            .children(signs(item, cx)),
                    )
                    .children(subtitle.map(|text| {
                        div()
                            .typeset(&typography::CAPTION)
                            .text_color(it.text_muted)
                            .truncate()
                            .child(text)
                    })),
            )
            .children(labels)
            .children(self.row_copy(at, item, cx))
            .on_click(cx.listener(move |this, event, window, cx| {
                this.click(id.clone(), event, window, cx);
            }))
            .when(item.deleted_at.is_none(), |this| {
                // All that is picked goes along with it, if it is picked, too.
                let items = if is_picked {
                    picked.clone()
                } else {
                    Rc::new([position])
                };
                let index = self.index.clone();
                this.on_drag(Dragged { index, items }, |dragged, grip, _, cx| {
                    let label = dragged.label();
                    cx.new(|_| DragChip { label, grip })
                })
            });
        Some(row.into_any_element())
    }

    /// What the item is recognized by. Under the pointer and while the user picks, it is a box.
    fn row_tile(
        &self,
        at: usize,
        item: &ItemSummary,
        is_picked: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = item.id.clone();
        let pick = div()
            .id(("row-pick", at))
            .role(Role::CheckBox)
            .aria_label(named(Text::PickItem, &item.name))
            .aria_toggled(if is_picked {
                Toggled::True
            } else {
                Toggled::False
            })
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .when(!self.is_picking, |this| {
                this.invisible().group_hover("row", Styled::visible)
            })
            .child(check(is_picked, cx))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                cx.stop_propagation();
                if event.modifiers().shift {
                    this.pick_to(&id, window, cx);
                } else {
                    this.pick(&id, window, cx);
                }
            }));
        let tile = div()
            .when(self.is_picking, Styled::invisible)
            .group_hover("row", Styled::invisible)
            .child(tile_of(item, Px(38.0), cx));
        div()
            .relative()
            .flex_none()
            .child(tile)
            .child(pick)
            .into_any_element()
    }

    /// Copies what the item is mostly for. Appears under the pointer.
    fn row_copy(&self, at: usize, item: &ItemSummary, cx: &Context<Self>) -> Option<AnyElement> {
        let field = main_field(&item.kind).filter(|_| item.deleted_at.is_none())?;
        let is_done = self.copying.read(cx).is_done(&item.id, field);
        let image = if is_done {
            "action.copied"
        } else {
            "action.copy"
        };
        let label = copy_label(field);
        let id = item.id.clone();
        let button = IconButton::new(("row-copy", at), image, label).on_click(cx.listener(
            move |this, _, _, cx| {
                cx.stop_propagation();
                this.copying.update(cx, |it, cx| {
                    it.copy(&id, field, field_label(field), field != "public_key", cx);
                });
            },
        ));
        let place = div()
            .absolute()
            .right(u(space::X2))
            .top_0()
            .bottom_0()
            .flex()
            .items_center()
            .when(!is_done, |this| {
                this.invisible().group_hover("row", Styled::visible)
            });
        Some(place.child(button).into_any_element())
    }

    fn list(&self, cx: &mut Context<Self>) -> AnyElement {
        let it = palette(cx);
        let is_searching = !self.query.read(cx).value().is_empty();
        let nothing = match (self.is_loaded, self.rows.is_empty(), is_searching) {
            (false, ..) | (_, false, _) => None,
            (_, _, true) => Some(t(Text::SearchNone)),
            (_, _, false) if self.index.items.is_empty() => Some(t(Text::SearchEmpty)),
            _ => Some(t(Text::ListNone)),
        };
        let is_empty = self.is_loaded && self.index.items.is_empty() && !is_searching;
        let import = is_empty.then(|| {
            let label = t(Text::ImportTitle);
            let button = Button::new("import-first", label, ButtonKind::Secondary);
            button.on_click(cx.listener(|this, _, window, cx| {
                this.go(Place::Settings, window, cx);
            }))
        });
        let label = count(Text::SearchResults, self.rows.len());
        let rows = uniform_list(
            "items",
            self.rows.len(),
            cx.processor(|this, range: std::ops::Range<usize>, window, cx| {
                // Keys move the selection, so that is where the focus shows.
                let has_keys =
                    this.list_focus.is_focused(window) && window.last_input_was_keyboard();
                let picked = this.picked_rows();
                range
                    .filter_map(|at| this.row(at, &picked, has_keys, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();
        div()
            .id("list")
            .key_context("List")
            .role(Role::ListBox)
            .aria_label(label)
            .track_focus(&self.list_focus)
            .tab_index(0)
            .relative()
            .flex_1()
            .min_h_0()
            .p(u(space::X2))
            .map(|this| match nothing {
                Some(text) => {
                    let import = import.map(|it| div().flex().px(u(space::X3)).child(it));
                    this.child(div().p(u(space::X3)).text_color(it.text_muted).child(text))
                        .children(import)
                }
                None => this
                    .child(
                        div()
                            .size_full()
                            .child(rows)
                            .enters(("rows", self.lists), space::X2),
                    )
                    .child(Scrollbar::vertical(&self.scroll).viewport_from_layout()),
            })
            .into_any_element()
    }

    /// The message of the moment, at the bottom of a pane.
    fn message(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let it = palette(cx);
        let (text, _) = self.told.as_ref()?;
        let message = div()
            .id("told")
            .role(Role::Status)
            .aria_label(text.clone())
            .max_w(u(Px(440.0)))
            .px(u(space::X4))
            .py(u(space::X3))
            .rounded(u(radius::LG))
            .shadow_lg()
            .bg(it.primary_bg)
            .text_color(it.primary_fg)
            .typeset(&typography::LABEL)
            .child(text.clone())
            .enters(("told", self.messages), space::X5);
        let place = div()
            .absolute()
            .bottom(u(space::X5))
            .left_0()
            .right_0()
            .px(u(space::X3))
            .flex()
            .justify_center();
        Some(place.child(message).into_any_element())
    }

    /// What the user should know about the vault as a whole.
    fn states(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let it = palette(cx);
        let line = |image, text: SharedString| {
            div()
                .flex()
                .flex_none()
                .gap(u(space::X2))
                .px(u(space::X5))
                .pb(u(space::X3))
                .typeset(&typography::CAPTION)
                .text_color(it.text_muted)
                .child(icon(image, it.text_muted).size(u(Px(16.0))))
                .child(div().flex_1().min_w_0().child(text))
        };
        let mut states = Vec::new();
        if self.needs_sign_in {
            states.push(
                line("state.warning", m(Message::ErrorSessionExpired))
                    .items_center()
                    .child(
                        Button::new("sign-in-again", t(Text::SetupSignIn), ButtonKind::Quiet)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(SignInAgain))),
                    )
                    .into_any_element(),
            );
        } else if !self.is_online {
            states.push(line("state.offline", m(Message::VaultOffline)).into_any_element());
        }
        if self.index.damaged > 0 {
            let text = count(Text::ListUnreadable, self.index.damaged);
            states.push(line("state.warning", text).into_any_element());
        }
        if let Some(error) = self.error {
            let error = notice("load-error", error_text(error), cx);
            states.push(error.p(u(space::X4)).into_any_element());
        }
        states
    }
}

/// Of the rows from the one at `at` on, the first that is still there, or else the last before it.
fn nearest<'a>(before: &'a [String], now: &[String], at: usize) -> Option<&'a String> {
    let now: HashSet<_> = now.iter().collect();
    let (above, below) = before.split_at(at.min(before.len()));
    let mut all = below.iter().chain(above.iter().rev());
    all.find(|it| now.contains(it))
}

/// Where the row at `top` was and is. If it has gone, the same for the nearest one.
fn moved(before: &[String], now: &[String], top: usize) -> Option<(usize, usize)> {
    let id = nearest(before, now, top)?;
    let at = |ids: &[String]| ids.iter().position(|it| it == id);
    // Those that take the place of `top` move up to it.
    let from = at(before)?;
    let gone = from.saturating_sub(top);
    Some((from - gone, at(now)?))
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let it = palette(cx);
        let width = window.viewport_size().width;
        let has_two_panes = width >= px(TWO_PANES);
        let is_narrow = width < px(WIDE);
        let this = cx.entity().downgrade();
        let nav = Nav::new(
            self.index.clone(),
            self.place.clone(),
            is_narrow,
            self.setup.is_some(),
            self.places.clone(),
            move |place, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.leave(window, cx, move |this, window, cx| {
                        this.go(place.clone(), window, cx);
                    });
                });
            },
            |_, window, cx| window.dispatch_action(Box::new(LockVault), cx),
        )
        .on_drop({
            let this = cx.entity().downgrade();
            move |place, ids, window, cx| {
                let _ = this.update(cx, |this, cx| this.drop_on(place, ids, window, cx));
            }
        })
        .agents(self.agents.read(cx).state.is_available)
        .render(cx);
        let states = self.states(cx);
        let is_detail_shown = has_two_panes || self.is_item_open;
        let place = self.place.name(&self.index);
        let list = div()
            .relative()
            .flex()
            .flex_col()
            .h_full()
            .min_w_0()
            .map(|this| {
                if has_two_panes {
                    this.w(u(Px(LIST))).flex_none().border_r_1()
                } else {
                    this.flex_1()
                }
            })
            .border_color(it.border_divider)
            // The rail shows only icons then.
            .when(is_narrow, |this| {
                this.child(
                    div()
                        .id("place")
                        .role(Role::Heading)
                        .flex_none()
                        .px(u(space::X5))
                        .pt(u(space::X4))
                        .typeset(&typography::TITLE)
                        .truncate()
                        .child(place),
                )
            })
            .child(
                div()
                    .key_context("Search")
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(u(space::X2))
                    .p(u(space::X3))
                    .pb(u(space::X1))
                    .child(
                        TextField::new(&self.query, t(Text::SearchLabel))
                            .label_hidden()
                            .leading(icon("action.search", it.text_muted)),
                    )
                    .when(!self.rows.is_empty() || self.is_picking, |this| {
                        let pick = IconButton::new("pick", "state.success", t(Text::PickSeveral));
                        this.child(
                            pick.size(u(Px(40.0)))
                                .border_1()
                                .border_color(it.border_control)
                                .bg(if self.is_picking {
                                    it.surface_selected
                                } else {
                                    it.surface_raised
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.toggle_picking(window, cx);
                                })),
                        )
                    })
                    .child(
                        IconButton::new("new-item", "action.add", t(Text::ItemNew))
                            .keys(keys("N", cx))
                            .size(u(Px(40.0)))
                            .border_1()
                            .border_color(it.border_control)
                            .bg(it.surface_raised)
                            .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
                    ),
            )
            .child(self.list(cx))
            .children(self.pick_bar(has_two_panes, cx))
            .children(states)
            .children(self.offer(cx))
            .when(!is_detail_shown, |this| this.children(self.message(cx)));
        let detail = div()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .map(|this| match (&self.adding, &self.detail) {
                (Adding::No, _) if self.picking.is_some() => {
                    this.children(self.picking.clone().inspect(|picking| {
                        picking.update(cx, |it, _| it.can_go_back = !has_two_panes);
                    }))
                }
                (Adding::Form(form), _) => this.child(form.clone()),
                (Adding::Kind, _) => this.child(self.kinds(cx)),
                (Adding::No, Some(detail)) => {
                    detail.update(cx, |it, _| it.can_go_back = !has_two_panes);
                    // At a larger scale, the panes beside it take more of the window.
                    let scale = f32::from(window.rem_size()) / 16.0;
                    let rail = if is_narrow { NARROW_RAIL } else { RAIL };
                    let list = if has_two_panes { LIST } else { 0.0 };
                    let width = f32::from(width) / scale - rail - list;
                    detail.update(cx, |it, _| it.is_wide = width >= DETAIL_WIDE);
                    this.child(detail.clone())
                }
                (Adding::No, None) => this.flex().items_center().justify_center().child(mark(
                    Px(96.0),
                    it.border_divider,
                    it.border_divider,
                )),
            })
            .children(self.message(cx));
        div()
            .key_context("Workspace")
            .track_focus(&self.focus)
            .relative()
            .flex()
            .size_full()
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                if this.has_page() {
                    this.go(Place::All, window, cx);
                }
                // In a narrow window, the form would vanish with its changes.
                if matches!(this.adding, Adding::Form(_))
                    && window.viewport_size().width < px(TWO_PANES)
                {
                    return;
                }
                this.is_item_open = false;
                this.query.update(cx, |it, cx| it.focus(window, cx));
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &GoBack, window, cx| this.go_back(window, cx)))
            .on_action(cx.listener(|this, _: &SelectNext, window, cx| this.step(1, window, cx)))
            .on_action(
                cx.listener(|this, _: &SelectPrevious, window, cx| this.step(-1, window, cx)),
            )
            .on_action(cx.listener(|this, _: &OpenItem, window, cx| {
                if this.detail.is_some() || this.picking.is_some() {
                    this.is_item_open = true;
                    this.rest(window, cx);
                }
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &NewItem, window, cx| this.add(window, cx)))
            .on_action(cx.listener(|this, _: &PickAll, window, cx| this.pick_all(window, cx)))
            .on_action(cx.listener(|this, _: &PickItem, window, cx| {
                if let Some(id) = this.selected.clone() {
                    this.pick(&id, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &EditItem, window, cx| {
                if let (Some(detail), Adding::No, None) =
                    (&this.detail, &this.adding, &this.picking)
                {
                    detail.update(cx, |it, cx| it.edit(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &SaveItem, window, cx| {
                if let Adding::Form(form) = &this.adding {
                    form.update(cx, |it, cx| it.save(window, cx));
                } else if let Some(picking) = &this.picking {
                    picking.update(cx, |it, cx| it.save(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &CopyUsername, window, cx| {
                this.copy(&["username", "email", "cardholder_name"], window, cx);
            }))
            .on_action(cx.listener(|this, _: &CopyPassword, window, cx| {
                this.copy(&["password", "key", "number", "private_key"], window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &CopyCode, window, cx| this.copy(&["totp"], window, cx)),
            )
            .child(nav)
            .map(|this| match (&self.page, &self.organizer) {
                (Some(page), _) => {
                    let page = match page.clone() {
                        Page::Agents(page) => page.into_any_element(),
                        Page::Settings(settings) => settings.into_any_element(),
                    };
                    this.child(div().flex_1().min_w_0().h_full().child(page))
                }
                (_, Some(organizer)) => {
                    this.child(div().flex_1().min_w_0().h_full().child(organizer.clone()))
                }
                _ => this
                    .when(has_two_panes || !self.is_item_open, |this| this.child(list))
                    .when(is_detail_shown, |this| this.child(detail)),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{moved, nearest};

    fn ids(text: &str) -> Vec<String> {
        text.chars().map(String::from).collect()
    }

    #[test]
    fn what_follows_takes_the_place_of_what_has_gone() {
        let before = ids("abcdef");
        let next = |now: &str, at| nearest(&before, &ids(now), at).cloned();
        assert_eq!(next("abcdef", 2).as_deref(), Some("c"));
        assert_eq!(next("abef", 2).as_deref(), Some("e"));
        assert_eq!(next("ab", 4).as_deref(), Some("b"));
        assert_eq!(next("", 0), None);
    }

    #[test]
    fn the_list_moves_with_its_first_visible_row() {
        let before = ids("abcdef");
        // One above has gone.
        assert_eq!(moved(&before, &ids("bcdef"), 3), Some((3, 2)));
        // The first visible one has gone, and the next is in its place.
        assert_eq!(moved(&before, &ids("abcef"), 3), Some((3, 3)));
        // Below, nothing matters.
        assert_eq!(moved(&before, &ids("abcd"), 1), Some((1, 1)));
        // There is a new one above.
        assert_eq!(moved(&before, &ids("xabcdef"), 1), Some((1, 2)));
    }
}
