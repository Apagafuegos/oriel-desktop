//! The open vault: its places, the items of one of them, and one item.

use std::sync::Arc;
use std::time::Duration;

use oriel_services::requests::GetIndex;
use oriel_services::{Index, ItemSummary, Search, ServiceError};
use oriel_ui::gpui::prelude::*;
use oriel_ui::gpui::{
    AnyElement, Context, Entity, EventEmitter, FocusHandle, Role, ScrollStrategy, SharedString,
    Task, UniformListScrollHandle, Window, div, px, uniform_list,
};
use oriel_ui::{
    Button, ButtonKind, InputEvent, InputState, Px, TextField, Typeset, icon, mark, notice,
    palette, radius, space, text_input, typography, u,
};

use super::detail::{Detail, DetailEvent};
use super::nav::{Nav, Place, icon_of};
use crate::Services;
use crate::copying::{Copying, Told};
use crate::texts::{Message, Text, count, error_text, m, t};
use oriel_ui::keymap::{
    CopyCode, CopyPassword, CopyUsername, FocusSearch, GoBack, LockVault, OpenItem, SelectNext,
    SelectPrevious,
};

/// Below this, the rail shows only icons.
const WIDE: f32 = 900.0;
/// Below this, either the list or an item is there.
const TWO_PANES: f32 = 720.0;
const TOLD_FOR: Duration = Duration::from_secs(4);

/// Asks the shell to sign in again.
pub struct SignInAgain;
impl EventEmitter<SignInAgain> for Workspace {}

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
    /// Matters only where there is room for one pane.
    is_item_open: bool,
    list_focus: FocusHandle,
    scroll: UniformListScrollHandle,
    is_online: bool,
    needs_sign_in: bool,
    told: Option<(SharedString, Task<()>)>,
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
                this.fill(window, cx);
            }
        })
        .detach();
        cx.subscribe(&copying, |this, _, Told(text), cx| {
            this.tell(text.clone(), cx)
        })
        .detach();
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
            is_item_open: false,
            list_focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            is_online: true,
            needs_sign_in,
            told: None,
        };
        this.load(window, cx);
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
        cx.notify();
    }

    /// Reads the vault again.
    pub fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.services.call(GetIndex);
        cx.spawn_in(window, async move |this, cx| {
            let index = index.await;
            let _ = this.update_in(cx, |this, window, cx| {
                match index {
                    Ok(index) => {
                        this.search = Search::new(index.clone());
                        this.index = index;
                        this.is_loaded = true;
                        this.error = None;
                        if !this.place.is_in(&this.index) {
                            this.place = Place::All;
                        }
                        this.fill(window, cx);
                        if let Some(detail) = &this.detail {
                            detail.update(cx, |it, cx| it.load(cx));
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

    /// Finds the rows for the place and the query, and keeps the selection where it is still there.
    fn fill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.query.read(cx).value();
        let found = self.search.find(&query);
        let has = |at: &usize| {
            let item = self.index.items.get(*at);
            item.is_some_and(|it| self.place.has(it))
        };
        self.rows = found.into_iter().filter(has).collect();
        let selected = self.selected.as_ref();
        if !self
            .rows
            .iter()
            .any(|it| Some(&self.index.items[*it].id) == selected)
        {
            let first = self.rows.first().map(|it| self.index.items[*it].id.clone());
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
            self.is_item_open = false;
            self.select(first, window, cx);
        }
        cx.notify();
    }

    fn select(&mut self, item_id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected == item_id && self.detail.is_some() == item_id.is_some() {
            return;
        }
        self.detail = item_id.clone().map(|id| {
            let (services, copying) = (self.services.clone(), self.copying.clone());
            let detail = cx.new(|cx| Detail::new(services, copying, id, window, cx));
            cx.subscribe_in(&detail, window, |this, _, event, window, cx| match event {
                DetailEvent::Back => this.go_back(window, cx),
            })
            .detach();
            detail
        });
        self.selected = item_id;
        cx.notify();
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
            self.select(Some(id), window, cx);
        }
    }

    fn go(&mut self, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        self.place = place;
        self.selected = None;
        self.query.update(cx, |it, cx| it.set_value("", window, cx));
        self.fill(window, cx);
    }

    fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_item_open {
            self.is_item_open = false;
        } else {
            self.query.update(cx, |it, cx| it.set_value("", window, cx));
            self.fill(window, cx);
        }
        self.query.update(cx, |it, cx| it.focus(window, cx));
        cx.notify();
    }

    fn copy(&self, fields: &[&str], cx: &mut Context<Self>) {
        if let Some(detail) = &self.detail {
            detail.update(cx, |it, cx| it.copy_first(fields, cx));
        }
    }

    fn row(&self, at: usize, cx: &Context<Self>) -> Option<AnyElement> {
        let item: &ItemSummary = self.index.items.get(*self.rows.get(at)?)?;
        let it = palette(cx);
        let is_selected = self.selected.as_ref() == Some(&item.id);
        let id = item.id.clone();
        let subtitle = item.subtitle.clone().filter(|it| !it.is_empty());
        let row = div()
            .id(at)
            .role(Role::ListBoxOption)
            .aria_label(item.name.clone())
            .aria_selected(is_selected)
            .aria_position_in_set(at + 1)
            .aria_size_of_set(self.rows.len())
            .flex()
            .items_center()
            .gap(u(space::X3))
            .h(u(Px(56.0)))
            .px(u(space::X3))
            .rounded(u(radius::LG))
            .cursor_pointer()
            .when(is_selected, |this| this.bg(it.surface_selected))
            .when(!is_selected, |this| {
                this.hover(move |this| this.bg(it.surface_subtle))
            })
            .child(icon(icon_of(&item.kind), it.text_muted))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .typeset(&typography::BODY_STRONG)
                            .truncate()
                            .child(item.name.clone()),
                    )
                    .children(subtitle.map(|text| {
                        div()
                            .typeset(&typography::CAPTION)
                            .text_color(it.text_muted)
                            .truncate()
                            .child(text)
                    })),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.is_item_open = true;
                this.select(Some(id.clone()), window, cx);
                cx.notify();
            }));
        Some(row.into_any_element())
    }

    fn list(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let it = palette(cx);
        let is_searching = !self.query.read(cx).value().is_empty();
        let nothing = match (self.is_loaded, self.rows.is_empty(), is_searching) {
            (false, ..) | (_, false, _) => None,
            (_, _, true) => Some(t(Text::SearchNone)),
            (_, _, false) if self.index.items.is_empty() => Some(t(Text::SearchEmpty)),
            _ => Some(t(Text::ListNone)),
        };
        let is_focused = self.list_focus.is_focused(window);
        let label = count(Text::SearchResults, self.rows.len());
        let rows = uniform_list(
            "items",
            self.rows.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range.filter_map(|at| this.row(at, cx)).collect::<Vec<_>>()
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
            .flex_1()
            .min_h_0()
            .p(u(space::X2))
            .rounded(u(radius::LG))
            .border_2()
            .border_color(oriel_ui::gpui::transparent_black())
            .when(is_focused, |this| this.border_color(it.focus))
            .map(|this| match nothing {
                Some(text) => {
                    this.child(div().p(u(space::X3)).text_color(it.text_muted).child(text))
                }
                None => this.child(rows),
            })
            .into_any_element()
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

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let it = palette(cx);
        let width = window.viewport_size().width;
        let has_two_panes = width >= px(TWO_PANES);
        let this = cx.entity().downgrade();
        let nav = Nav::new(
            self.index.clone(),
            self.place.clone(),
            width < px(WIDE),
            move |place, window, cx| {
                let _ = this.update(cx, |this, cx| this.go(place, window, cx));
            },
            |_, window, cx| window.dispatch_action(Box::new(LockVault), cx),
        )
        .render(cx);
        let states = self.states(cx);
        let list = div()
            .flex()
            .flex_col()
            .h_full()
            .min_w_0()
            .map(|this| {
                if has_two_panes {
                    this.w(u(Px(320.0))).flex_none().border_r_1()
                } else {
                    this.flex_1()
                }
            })
            .border_color(it.border_divider)
            .child(
                div()
                    .key_context("Search")
                    .flex_none()
                    .p(u(space::X3))
                    .pb(u(space::X1))
                    .child(
                        TextField::new(&self.query, t(Text::SearchLabel))
                            .label_hidden()
                            .leading(icon("action.search", it.text_muted)),
                    ),
            )
            .child(self.list(window, cx))
            .children(states);
        let detail = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .map(|this| match &self.detail {
                Some(detail) => {
                    detail.update(cx, |it, _| it.can_go_back = !has_two_panes);
                    this.child(detail.clone())
                }
                None => this.flex().items_center().justify_center().child(mark(
                    Px(96.0),
                    it.border_divider,
                    it.border_divider,
                )),
            });
        div()
            .key_context("Workspace")
            .relative()
            .flex()
            .size_full()
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                this.is_item_open = false;
                this.query.update(cx, |it, cx| it.focus(window, cx));
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &GoBack, window, cx| this.go_back(window, cx)))
            .on_action(cx.listener(|this, _: &SelectNext, window, cx| this.step(1, window, cx)))
            .on_action(
                cx.listener(|this, _: &SelectPrevious, window, cx| this.step(-1, window, cx)),
            )
            .on_action(cx.listener(|this, _: &OpenItem, _, cx| {
                this.is_item_open = this.detail.is_some();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &CopyUsername, _, cx| {
                this.copy(&["username", "email", "cardholder_name"], cx);
            }))
            .on_action(cx.listener(|this, _: &CopyPassword, _, cx| {
                this.copy(&["password", "key", "number", "private_key"], cx);
            }))
            .on_action(cx.listener(|this, _: &CopyCode, _, cx| this.copy(&["totp"], cx)))
            .child(nav)
            .when(has_two_panes || !self.is_item_open, |this| this.child(list))
            .when(has_two_panes || self.is_item_open, |this| {
                this.child(detail)
            })
            .children(self.told.as_ref().map(|(text, _)| {
                div()
                    .absolute()
                    .bottom(u(space::X5))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
                        div()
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
                            .child(text.clone()),
                    )
            }))
    }
}
