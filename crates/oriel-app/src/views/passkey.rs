//! A site or an app wants a passkey through the system, and the user says which login it is about.

use oriel_services::requests::{AnswerPasskey, RefusePasskey};
use oriel_services::{PasskeyAsk, PasskeyChoice, Secret, ServiceError};
use oriel_ui::gpui::prelude::*;
use oriel_ui::gpui::{
    Context, Entity, EventEmitter, FocusHandle, KeyDownEvent, Role, SharedString, Subscription,
    Window, div,
};
use oriel_ui::keymap::GoBack;
use oriel_ui::{
    Button, ButtonKind, Choices, InputEvent, InputState, Px, TextField, Typeset, icon,
    masked_input, motion, notice, palette, radius, space, typography, u,
};

use super::eye;
use crate::Services;
use crate::texts::{Message, Text, error_text, m, passkey_title, t};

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

    fn label(&self, choice: &PasskeyChoice) -> SharedString {
        if self.ask.is_new && choice.item_id.is_none() {
            return t(Text::PasskeysNew);
        }
        match &choice.user_name {
            Some(user) if *user != choice.name => format!("{} · {user}", choice.name).into(),
            _ => choice.name.clone().into(),
        }
    }

    fn choices(&self, cx: &Context<Self>) -> Choices {
        let this = cx.entity().downgrade();
        let label = if self.ask.is_new {
            Text::PasskeysWhere
        } else {
            Text::PasskeysWho
        };
        Choices::new(
            ("passkey-choice", 0),
            t(label),
            self.ask.choices.iter().map(|it| self.label(it)).collect(),
            Some(self.choice),
            move |at, window, cx| {
                let _ = this.update(cx, |this, cx| this.choose(at, window, cx));
            },
        )
    }

    #[cfg(test)]
    pub fn says(&self) -> (Vec<SharedString>, bool, Option<SharedString>) {
        let choices = self.ask.choices.iter().map(|it| self.label(it));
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
        let choices = div()
            .id("passkey-choices")
            .flex_shrink(1.0)
            .min_h(u(Px(56.0)))
            .overflow_y_scroll()
            .child(self.choices(cx));
        let action = if self.ask.is_new {
            Message::ActionSave
        } else {
            Message::ActionContinue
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
                        Button::new("allow-passkey", m(action), ButtonKind::Primary)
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
