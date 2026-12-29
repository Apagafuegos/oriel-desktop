//! A site or an app wants a passkey through the system, and the user says which login it is about.

use oriel_services::requests::{AnswerPasskey, RefusePasskey};
use oriel_services::{PasskeyAsk, PasskeyChoice, Secret, ServiceError};
use oriel_ui::gpui::prelude::*;
use oriel_ui::gpui::{
    AnyElement, Context, Entity, EventEmitter, FocusHandle, KeyDownEvent, Role, SharedString,
    Subscription, Toggled, Window, div,
};
use oriel_ui::keymap::GoBack;
use oriel_ui::{
    Button, ButtonKind, InputEvent, InputState, Look, Px, TextField, Typeset, focus_ring, icon,
    masked_input, motion, notice, palette, radius, space, tile, typography, u,
};

use super::eye;
use super::look::tile_for;
use crate::Services;
use crate::texts::{Message, Text, error_text, m, passkey_title, t};

const TILE: Px = Px(32.0);

/// The user has answered.
pub struct Decided;
impl EventEmitter<Decided> for PasskeyPrompt {}

pub struct PasskeyPrompt {
    services: Services,
    ask: PasskeyAsk,
    choice: usize,
    /// Only the master password counts.
    needs_password: bool,
    password: Entity<InputState>,
    is_shown: bool,
    is_busy: bool,
    error: Option<SharedString>,
    refusals: usize,
    focus: FocusHandle,
    _enter: Option<Subscription>,
}

impl PasskeyPrompt {
    pub fn new(
        services: Services,
        ask: PasskeyAsk,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            services,
            needs_password: ask.needs_password,
            ask,
            choice: 0,
            password: masked_input(window, cx),
            is_shown: false,
            is_busy: false,
            error: None,
            refusals: 0,
            focus: cx.focus_handle(),
            _enter: None,
        };
        this.renew(window, cx);
        this
    }

    pub const fn ask(&self) -> &PasskeyAsk {
        &self.ask
    }

    fn wants_password(&self) -> bool {
        let choice = self.ask.choices.get(self.choice);
        self.needs_password || choice.is_some_and(|it| it.needs_password)
    }

    /// What was typed leaves together with its field.
    fn renew(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.password = masked_input(window, cx);
        self.is_shown = false;
        let field = self.password.clone();
        self._enter = Some(
            cx.subscribe_in(&field, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit(window, cx);
                }
            }),
        );
        self.focus_first(window, cx);
        cx.notify();
    }

    fn focus_first(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.wants_password() {
            self.password.update(cx, |it, cx| it.focus(window, cx));
        } else {
            window.focus(&self.focus, cx);
        }
    }

    pub fn choose(&mut self, choice: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_busy {
            self.choice = choice;
            self.focus_first(window, cx);
            cx.notify();
        }
    }

    pub fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy {
            return;
        }
        let password = self.wants_password().then(|| {
            let password = self.password.read(cx).value().to_string();
            Secret::new(password)
        });
        if password.as_ref().is_some_and(|it| it.is_empty()) {
            return self.password.update(cx, |it, cx| it.focus(window, cx));
        }
        self.is_busy = true;
        self.error = None;
        cx.notify();
        let answer = self.services.call(AnswerPasskey {
            id: self.ask.id,
            choice: self.choice,
            password,
        });
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.is_busy = false;
                match answer {
                    // The site may have given up meanwhile.
                    Ok(()) | Err(ServiceError::NotFound) => return cx.emit(Decided),
                    Err(ServiceError::Cancelled) => {}
                    Err(ServiceError::ConfirmationNeeded) => this.needs_password = true,
                    Err(error) => {
                        this.error = Some(error_text(error));
                        if error == ServiceError::AuthenticationFailed {
                            this.refusals += 1;
                        }
                    }
                }
                this.renew(window, cx);
            });
        })
        .detach();
    }

    pub fn refuse(&mut self, cx: &mut Context<Self>) {
        let refusal = self.services.call(RefusePasskey(self.ask.id));
        cx.background_spawn(refusal).detach();
        cx.emit(Decided);
    }

    fn is_new_login(&self, choice: &PasskeyChoice) -> bool {
        self.ask.is_new && choice.item_id.is_none()
    }

    /// The name of the login, and whose it is.
    fn names(&self, choice: &PasskeyChoice) -> (SharedString, Option<SharedString>) {
        if self.is_new_login(choice) {
            return (t(Text::PasskeysNew), None);
        }
        let user = choice.user_name.clone().filter(|it| *it != choice.name);
        (choice.name.clone().into(), user.map(SharedString::from))
    }

    fn row(&self, at: usize, choice: &PasskeyChoice, cx: &Context<Self>) -> AnyElement {
        let it = palette(cx);
        let (name, user) = self.names(choice);
        // One alone is nothing to choose.
        let is_choice = self.ask.choices.len() > 1;
        let is_chosen = is_choice && at == self.choice;
        let says = user
            .as_ref()
            .map_or_else(|| name.clone(), |user| format!("{name}, {user}").into());
        let image = if self.is_new_login(choice) {
            tile(Look::Icon("action.add"), TILE, cx)
        } else {
            tile_for(&choice.name, std::slice::from_ref(&self.ask.site), TILE, cx)
        };
        let row = div()
            .id(("passkey-choice", at))
            .flex()
            .flex_none()
            .items_center()
            .gap(u(space::X3))
            .px(u(space::X3))
            .py(u(space::X2))
            .rounded(u(radius::MD))
            .border_1()
            .child(image)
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
                            .child(name),
                    )
                    .children(user.map(|user| {
                        div()
                            .typeset(&typography::CAPTION)
                            .text_color(it.text_muted)
                            .truncate()
                            .child(user)
                    })),
            );
        if !is_choice {
            return row
                .border_color(it.surface_subtle)
                .bg(it.surface_subtle)
                .into_any_element();
        }
        row.role(Role::RadioButton)
            .aria_label(says)
            .aria_toggled(if is_chosen {
                Toggled::True
            } else {
                Toggled::False
            })
            .border_color(if is_chosen {
                it.primary_bg
            } else {
                it.border_divider
            })
            .tab_index(0)
            .cursor_pointer()
            .hover(move |this| this.bg(it.surface_subtle))
            .focus_visible(move |this| this.shadow(focus_ring(it.focus, it.surface_raised)))
            .on_click(cx.listener(move |this, _, window, cx| this.choose(at, window, cx)))
            .children(is_chosen.then(|| icon("action.confirm", it.text_default)))
            .into_any_element()
    }

    fn choices(&self, cx: &Context<Self>) -> impl IntoElement {
        let label = t(if self.ask.is_new {
            Text::PasskeysWhere
        } else {
            Text::PasskeysWho
        });
        let rows = self.ask.choices.iter().enumerate();
        let rows: Vec<_> = rows.map(|(at, it)| self.row(at, it, cx)).collect();
        div()
            .id("passkey-choices")
            .when(rows.len() > 1, |this| this.role(Role::RadioGroup))
            .aria_label(label.clone())
            .flex()
            .flex_col()
            .flex_shrink(1.0)
            .min_h(u(Px(72.0)))
            .overflow_y_scroll()
            .gap(u(space::X2))
            .when(rows.len() > 1, |this| {
                this.child(
                    div()
                        .flex_none()
                        .typeset(&typography::LABEL)
                        .text_color(palette(cx).text_muted)
                        .child(label),
                )
            })
            .children(rows)
    }

    #[cfg(test)]
    pub fn says(&self) -> (Vec<SharedString>, bool, Option<SharedString>) {
        let choices = self.ask.choices.iter().map(|it| self.names(it).0);
        (choices.collect(), self.wants_password(), self.error.clone())
    }
}

impl Render for PasskeyPrompt {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let it = palette(cx);
        let title = passkey_title(&self.ask);
        let is_shown = self.is_shown;
        let field = self.wants_password().then(|| {
            let show =
                eye("show-passkey", is_shown).on_click(cx.listener(move |this, _, window, cx| {
                    this.is_shown = !is_shown;
                    this.password
                        .update(cx, |it, cx| it.set_masked(is_shown, window, cx));
                    cx.notify();
                }));
            let field = div().id("passkey-field").w_full().child(
                TextField::new(&self.password, m(Message::UnlockMasterPassword))
                    .disabled(self.is_busy)
                    .trailing(show),
            );
            div()
                .flex_none()
                .child(motion::shaken(field, self.refusals))
        });
        let choices = self.choices(cx);
        let action = if self.ask.is_new {
            m(Message::ActionSave)
        } else {
            t(Text::SetupSignIn)
        };
        let card = div()
            .id("passkey")
            .role(Role::Dialog)
            .aria_label(title.clone())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                // A button that has the focus does what it says itself.
                if event.keystroke.key == "enter" && this.focus.is_focused(window) {
                    this.submit(window, cx);
                }
            }))
            .occlude()
            .flex()
            .flex_col()
            .w_full()
            .max_w(u(Px(400.0)))
            .max_h_full()
            .gap(u(space::X4))
            .p(u(space::X6))
            .rounded(u(radius::XL))
            .border_1()
            .border_color(it.border_divider)
            .bg(it.surface_raised)
            .shadow_lg()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .gap(u(space::X3))
                    .child(icon("item.passkey", it.text_muted).mt(u(space::X1)))
                    .child(
                        div()
                            .id("passkey-title")
                            .role(Role::Heading)
                            .typeset(&typography::HEADING)
                            .flex_1()
                            .min_w_0()
                            .child(title),
                    ),
            )
            .child(choices)
            .children(field)
            .children(self.error.clone().map(|it| notice("passkey-error", it, cx)))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .flex_wrap()
                    .gap(u(space::X2))
                    .child(
                        Button::new("allow-passkey", action, ButtonKind::Primary)
                            .disabled(self.is_busy)
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    )
                    .child(
                        Button::new(
                            "refuse-passkey",
                            m(Message::ActionCancel),
                            ButtonKind::Quiet,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.refuse(cx))),
                    ),
            );
        div()
            .key_context("Workspace")
            .on_action(cx.listener(|this, _: &GoBack, _, cx| this.refuse(cx)))
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .p(u(space::X4))
            .bg(it.rail_base.opacity(0.5))
            .child(card)
    }
}
