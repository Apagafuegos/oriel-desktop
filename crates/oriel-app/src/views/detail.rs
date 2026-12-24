//! One item: all its fields, with the secret ones concealed until the user asks for them.

use std::collections::HashMap;
use std::time::Duration;

use oriel_services::requests::{Confirm, GetCode, GetDetail, Reveal};
use oriel_services::{Field, FieldValue, ItemDetail, Secret, ServiceError};
use oriel_ui::gpui::prelude::*;
use oriel_ui::gpui::{
    AnyElement, Context, Entity, EventEmitter, Role, ScrollHandle, SharedString, Subscription,
    Task, Window, div,
};
use oriel_ui::{
    Button, ButtonKind, IconButton, InputEvent, InputState, Px, Scrollbar, TextField, Typeset,
    conceal_later, concealed, icon, masked_input, notice, palette, space, typography, u,
};

use super::nav::icon_of;
use crate::Services;
use crate::copying::{ConfirmAgain, Copying};
use crate::texts::{Message, Text, error_text, field_label, m, seconds, t};

/// Longer lines are hard to read, and take the buttons far from their values.
const WIDTH: f32 = 720.0;
/// The width of the label column.
const LABEL_WIDTH: f32 = 176.0;
/// As wide as the form that unlocks the vault.
const FORM_WIDTH: f32 = 360.0;

pub enum DetailEvent {
    Back,
    /// Needs the user, so it has to be on the screen.
    Show,
}
impl EventEmitter<DetailEvent> for Detail {}

pub struct Detail {
    services: Services,
    copying: Entity<Copying>,
    item_id: String,
    item: Option<ItemDetail>,
    error: Option<SharedString>,
    /// Shows a button that goes back to the list.
    pub can_go_back: bool,
    /// There is room for the labels beside the values.
    pub is_wide: bool,
    /// The master password, for an item that asks for it.
    password: Entity<InputState>,
    is_password_shown: bool,
    /// Below the password, where the user is looking.
    password_error: Option<SharedString>,
    is_busy: bool,
    scroll: ScrollHandle,
    /// The secrets that are shown right now, each with the task that hides it again.
    revealed: HashMap<String, (Secret, Task<()>)>,
    /// The one-time code of this moment.
    code: Option<Secret>,
    /// The seconds left on it.
    code_left: u64,
    code_error: Option<SharedString>,
    /// Goes up when the item is read, so that an answer to an older read no longer counts.
    visit: u64,
    /// Goes up when everything is concealed, so that a reveal in flight no longer counts.
    hide: u64,
    /// Goes up when the code task is replaced.
    code_visit: u64,
    _enter: Vec<Subscription>,
    _activation: Vec<Subscription>,
}

impl Detail {
    pub fn new(
        services: Services,
        copying: Entity<Copying>,
        item_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            services,
            copying,
            item_id,
            item: None,
            error: None,
            can_go_back: false,
            is_wide: true,
            password: masked_input(window, cx),
            is_password_shown: false,
            password_error: None,
            is_busy: false,
            scroll: ScrollHandle::new(),
            revealed: HashMap::new(),
            code: None,
            code_left: 0,
            code_error: None,
            visit: 0,
            hide: 0,
            code_visit: 0,
            _enter: Vec::new(),
            _activation: Vec::new(),
        };
        this.listen(window, cx);
        this.load(cx);
        cx.subscribe(&this.copying, |this, _, _: &ConfirmAgain, cx| this.load(cx))
            .detach();
        this._activation = vec![cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.conceal_all(cx);
            }
        })];
        this
    }

    /// The enter key in the password field confirms the item.
    fn listen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = self.password.clone();
        self._enter = vec![
            cx.subscribe_in(&field, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.confirm(window, cx);
                }
            }),
        ];
    }

    /// Reads the item again, as after a change of the vault.
    pub fn load(&mut self, cx: &mut Context<Self>) {
        self.visit += 1;
        self.hide += 1;
        self.revealed.clear();
        self.code = None;
        self.code_left = 0;
        self.code_error = None;
        self.error = None;
        self.password_error = None;
        let item = self.services.call(GetDetail(self.item_id.clone()));
        let visit = self.visit;
        cx.spawn(async move |this, cx| {
            let item = item.await;
            let _ = this.update(cx, |this, cx| {
                if this.visit != visit {
                    return;
                }
                match item {
                    Ok(item) => {
                        let has_code = item.fields.iter().any(|it| it.value == FieldValue::Code);
                        let is_open = !item.needs_confirmation;
                        this.item = Some(item);
                        if has_code && is_open {
                            this.start_code(cx);
                        }
                    }
                    // The shell is about to show the door.
                    Err(ServiceError::VaultLocked) => {}
                    Err(error) => {
                        this.item = None;
                        this.error = Some(error_text(error));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Asks for the code now, and again whenever it has run out.
    fn start_code(&mut self, cx: &mut Context<Self>) {
        self.code_visit += 1;
        let (visit, code_visit) = (self.visit, self.code_visit);
        let item_id = self.item_id.clone();
        let services = self.services.clone();
        cx.spawn(async move |this, cx| {
            let mut left = 0;
            loop {
                if left == 0 {
                    let answer = services.call(GetCode(item_id.clone())).await;
                    let state = this.update(cx, |this, cx| {
                        if this.visit != visit || this.code_visit != code_visit {
                            return None;
                        }
                        cx.notify();
                        match answer {
                            Ok(code) => {
                                this.code_left = code.remaining_secs;
                                this.code = Some(code.text);
                                this.code_error = None;
                                Some(this.code_left)
                            }
                            Err(error) => {
                                this.code = None;
                                this.code_error = Some(error_text(error));
                                None
                            }
                        }
                    });
                    match state {
                        Ok(Some(it)) => left = it,
                        _ => return,
                    }
                }
                cx.background_executor().timer(Duration::from_secs(1)).await;
                left = left.saturating_sub(1);
                let state = this.update(cx, |this, cx| {
                    if this.visit != visit || this.code_visit != code_visit {
                        return false;
                    }
                    this.code_left = left;
                    cx.notify();
                    true
                });
                if !matches!(state, Ok(true)) {
                    return;
                }
            }
        })
        .detach();
    }

    /// Proves the master password of an item that asks for it.
    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy {
            return;
        }
        let password = Secret::new(self.password.read(cx).value().to_string());
        let answer = self.services.call(Confirm {
            item_id: self.item_id.clone(),
            password,
        });
        self.is_busy = true;
        self.password_error = None;
        let visit = self.visit;
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.is_busy = false;
                // The password does not stay for another try.
                this.password = masked_input(window, cx);
                this.is_password_shown = false;
                this.listen(window, cx);
                if this.visit == visit {
                    match answer {
                        Ok(()) => this.load(cx),
                        Err(ServiceError::AuthenticationFailed) => {
                            this.password_error = Some(m(Message::UnlockWrongPassword));
                            this.password.update(cx, |it, cx| it.focus(window, cx));
                        }
                        Err(error) => this.password_error = Some(error_text(error)),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Shows the secret of a field, or hides it again if it is already shown.
    fn toggle(&mut self, field: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.revealed.remove(field).is_some() {
            cx.notify();
            return;
        }
        let answer = self.services.call(Reveal {
            item_id: self.item_id.clone(),
            field: field.to_owned(),
        });
        let (visit, hide) = (self.visit, self.hide);
        let field = field.to_owned();
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let _ = this.update_in(cx, |this, _, cx| {
                if this.visit != visit || this.hide != hide {
                    return;
                }
                let secret = match answer {
                    Ok(secret) => secret,
                    // The last confirmation no longer counts, so the item asks again.
                    Err(ServiceError::ConfirmationNeeded) => return this.load(cx),
                    Err(error) => {
                        this.error = Some(error_text(error));
                        return cx.notify();
                    }
                };
                // The secret hides itself again after a while.
                let id = field.clone();
                let task = conceal_later(cx, move |this, cx| {
                    this.revealed.remove(&id);
                    cx.notify();
                });
                this.revealed.insert(field, (secret, task));
                cx.notify();
            });
        })
        .detach();
    }

    /// Hides every secret at once, as when the window goes to the back.
    fn conceal_all(&mut self, cx: &mut Context<Self>) {
        // Also without any, because one may be on its way.
        self.hide += 1;
        self.revealed.clear();
        cx.notify();
    }

    /// Copies one field.
    fn copy(&self, field_id: String, label: SharedString, is_secret: bool, cx: &mut Context<Self>) {
        let item_id = self.item_id.clone();
        self.copying.update(cx, |it, cx| {
            it.copy(&item_id, &field_id, label, is_secret, cx);
        });
    }

    /// Copies the first of these fields that the item has.
    pub fn copy_first(&mut self, fields: &[&str], window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = &self.item else {
            return;
        };
        let found = fields
            .iter()
            .find_map(|name| item.fields.iter().find(|it| it.id == *name));
        let Some(field) = found else {
            return;
        };
        if item.needs_confirmation && field.value.is_secret() {
            cx.emit(DetailEvent::Show);
            return self.password.update(cx, |it, cx| it.focus(window, cx));
        }
        let label = label_of(field);
        let (field_id, is_secret) = (field.id.clone(), field.value.is_secret());
        self.copy(field_id, label, is_secret, cx);
    }

    /// The name of the item, and the way back.
    fn header(&self, cx: &mut Context<Self>) -> AnyElement {
        let it = palette(cx);
        let Some(item) = &self.item else {
            return div().into_any_element();
        };
        let mut header = div()
            .flex()
            .items_center()
            .gap(u(space::X3))
            .pb(u(space::X4));
        if self.can_go_back {
            header = header.child(
                IconButton::new("back", "action.back", t(Text::ItemBack))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DetailEvent::Back))),
            );
        }
        header
            .child(icon(icon_of(&item.kind), it.text_muted))
            .child(
                div()
                    .id("detail-name")
                    .role(Role::Heading)
                    .typeset(&typography::HEADING)
                    .min_w_0()
                    .child(item.name.clone()),
            )
            .when(item.favorite, |this| {
                this.child(
                    div()
                        .id("favorite")
                        .role(Role::Image)
                        .aria_label(t(Text::NavFavorites))
                        .flex_none()
                        .child(icon("vault.favorites/filled", it.text_muted).size(u(Px(16.0)))),
                )
            })
            .into_any_element()
    }

    /// The master password, for an item that asks for it.
    fn confirm_form(&self, cx: &mut Context<Self>) -> AnyElement {
        let is_shown = self.is_password_shown;
        let (image, label) = if is_shown {
            ("action.conceal", Message::ActionConceal)
        } else {
            ("action.reveal", Message::ActionReveal)
        };
        let show = IconButton::new("show-password", image, m(label)).on_click(cx.listener(
            move |this, _, window, cx| {
                this.is_password_shown = !is_shown;
                let field = &this.password;
                field.update(cx, |it, cx| it.set_masked(is_shown, window, cx));
                cx.notify();
            },
        ));
        div()
            .flex()
            .flex_col()
            .max_w(u(Px(FORM_WIDTH)))
            .gap(u(space::X3))
            .pt(u(space::X5))
            .child(
                TextField::new(&self.password, m(Message::UnlockMasterPassword))
                    .disabled(self.is_busy)
                    .trailing(show),
            )
            .children(
                self.password_error
                    .clone()
                    .map(|text| notice("confirm-error", text, cx)),
            )
            .child(
                Button::new("confirm", m(Message::UnlockAction), ButtonKind::Primary)
                    .disabled(self.is_busy)
                    .on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx))),
            )
            .into_any_element()
    }

    /// One field, with its label, its value and its buttons.
    fn row(&self, at: usize, field: &Field, is_wide: bool, cx: &mut Context<Self>) -> AnyElement {
        let it = palette(cx);
        let (value, actions) = self.value(at, field, cx);
        let label = div()
            .typeset(&typography::LABEL)
            .text_color(it.text_muted)
            .when(is_wide, |this| this.py(u(Px(6.0))))
            .child(label_of(field));
        // As high as the buttons, so that one line of text is level with them.
        let is_large = field.value == FieldValue::Code;
        let value = div()
            .flex_1()
            .min_w_0()
            .when(!is_large, |this| this.py(u(Px(5.0))))
            .child(value);
        let buttons = div().flex().flex_none().gap(u(space::X1)).children(actions);
        let body = if is_wide {
            div()
                .flex()
                .items_start()
                .gap(u(space::X3))
                .child(label.w(u(Px(LABEL_WIDTH))).flex_none())
                .child(value)
                .child(buttons)
        } else {
            div()
                .flex()
                .flex_col()
                .gap(u(space::X1))
                .child(label)
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(u(space::X2))
                        .child(value)
                        .child(buttons),
                )
        };
        body.py(u(space::X2)).into_any_element()
    }

    /// What a field shows, and the buttons that go with it.
    fn value(
        &self,
        at: usize,
        field: &Field,
        cx: &mut Context<Self>,
    ) -> (AnyElement, Vec<AnyElement>) {
        let it = palette(cx);
        let mut actions = Vec::new();
        let text = |text: String| {
            div()
                .typeset(&typography::BODY)
                .text_color(it.text_default)
                .child(text)
                .into_any_element()
        };
        let value = match &field.value {
            // Letters that look alike matter in these.
            FieldValue::Text(value) if matches!(&*field.id, "fingerprint" | "public_key") => div()
                .typeset(&typography::SECRET)
                .text_color(it.text_default)
                .child(value.clone())
                .into_any_element(),
            FieldValue::Text(value) => text(value.clone()),
            FieldValue::Address(value) => text(display_address(value)),
            FieldValue::Flag(is_set) => {
                let text = if *is_set {
                    t(Text::ValueYes)
                } else {
                    t(Text::ValueNo)
                };
                div()
                    .typeset(&typography::BODY)
                    .child(text)
                    .into_any_element()
            }
            FieldValue::Secret | FieldValue::SecretText => {
                actions.push(self.reveal_button(at, field, cx));
                self.secret_text(field, cx)
            }
            FieldValue::Code => self.code_text(cx),
        };
        if !matches!(field.value, FieldValue::Flag(_)) {
            actions.push(self.copy_button(at, field, cx));
        }
        (value, actions)
    }

    fn reveal_button(&self, at: usize, field: &Field, cx: &mut Context<Self>) -> AnyElement {
        let (image, label) = if self.revealed.contains_key(&field.id) {
            ("action.conceal", m(Message::ActionConceal))
        } else {
            ("action.reveal", m(Message::ActionReveal))
        };
        let id = field.id.clone();
        IconButton::new(("reveal", at), image, label)
            .on_click(cx.listener(move |this, _, window, cx| this.toggle(&id, window, cx)))
            .into_any_element()
    }

    fn copy_button(&self, at: usize, field: &Field, cx: &mut Context<Self>) -> AnyElement {
        let id = field.id.clone();
        let target = label_of(field);
        let is_secret = field.value.is_secret();
        let label = format!("{}: {}", m(Message::ActionCopy), target);
        IconButton::new(("copy", at), "action.copy", label)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.copy(id.clone(), target.clone(), is_secret, cx)
            }))
            .into_any_element()
    }

    fn secret_text(&self, field: &Field, cx: &mut Context<Self>) -> AnyElement {
        let it = palette(cx);
        match self.revealed.get(&field.id) {
            Some((secret, _)) => div()
                .typeset(&typography::SECRET)
                .child(secret.as_str().to_owned())
                .into_any_element(),
            None => div()
                .typeset(&typography::BODY)
                .text_color(it.text_muted)
                .child(concealed())
                .into_any_element(),
        }
    }

    fn code_text(&self, cx: &mut Context<Self>) -> AnyElement {
        let it = palette(cx);
        match (&self.code, &self.code_error) {
            (Some(code), _) => div()
                .flex()
                .items_center()
                .gap(u(space::X2))
                .child(
                    div()
                        .typeset(&typography::SECRET_LARGE)
                        .child(spaced(code.as_str())),
                )
                .child(
                    div()
                        .typeset(&typography::CAPTION)
                        .text_color(it.text_muted)
                        .child(seconds(Message::TotpExpiresIn, self.code_left)),
                )
                .into_any_element(),
            (None, Some(error)) => div()
                .typeset(&typography::BODY)
                .text_color(it.danger)
                .child(error.clone())
                .into_any_element(),
            (None, None) => div()
                .typeset(&typography::BODY)
                .text_color(it.text_muted)
                .child(concealed())
                .into_any_element(),
        }
    }
}

/// What the user calls the field.
fn label_of(field: &Field) -> SharedString {
    match field.name.as_deref() {
        Some(name) if !name.is_empty() => name.to_owned().into(),
        _ => field_label(&field.id),
    }
}

/// A web address without its scheme and its last slash, for showing only.
fn display_address(text: &str) -> String {
    let text = text.strip_prefix("https://").unwrap_or(text);
    text.strip_suffix('/').unwrap_or(text).to_owned()
}

/// A one-time code with one space in the middle, such as `123 456`.
fn spaced(text: &str) -> String {
    let count = text.chars().count();
    if count < 2 {
        return text.to_owned();
    }
    let at = text
        .char_indices()
        .nth(count / 2)
        .map_or(text.len(), |it| it.0);
    let (head, tail) = text.split_at(at);
    format!("{head} {tail}")
}

impl Render for Detail {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let it = palette(cx);
        let mut body: Vec<AnyElement> = Vec::new();
        if let Some(item) = &self.item {
            let is_shown = |it: &&Field| !(item.needs_confirmation && it.value.is_secret());
            let fields: Vec<_> = item.fields.iter().filter(is_shown).collect();
            for (at, field) in fields.iter().enumerate() {
                body.push(self.row(at, field, self.is_wide, cx));
            }
            if item.needs_confirmation {
                body.push(self.confirm_form(cx));
            }
        }
        let content = div()
            .id("detail")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .p(u(space::X6))
            // Room for a message, so that it does not cover the last field.
            .pb(u(Px(80.0)))
            .bg(it.surface_base)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .max_w(u(Px(WIDTH)))
                    .child(self.header(cx))
                    .children(
                        self.error
                            .clone()
                            .map(|text| notice("detail-error", text, cx)),
                    )
                    .children(body),
            );
        div()
            .relative()
            .size_full()
            .child(content)
            .child(Scrollbar::vertical(&self.scroll).viewport_from_layout())
    }
}
