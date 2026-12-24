//! What the user can decide. For now, how the vault opens.

use oriel_services::requests::{TurnOffBiometrics, TurnOnBiometrics};
use oriel_services::{Availability, BiometricSetup, MIN_PIN, Secret, ServiceError, Shortcut};
use oriel_ui::gpui::prelude::*;
use oriel_ui::gpui::{
    AnyElement, Context, Entity, EventEmitter, Role, SharedString, Subscription, Window, div,
};
use oriel_ui::{
    Button, ButtonKind, InputEvent, InputState, Px, TextField, Typeset, icon, masked_input, notice,
    palette, space, typography, u,
};

use crate::Services;
use crate::texts::{Message, Text, count, error_text, m, t};

const WIDTH: f32 = 440.0;

/// The setup is no longer as it was.
pub struct Changed;
impl EventEmitter<Changed> for Settings {}

pub struct Settings {
    services: Services,
    setup: BiometricSetup,
    pin: Entity<InputState>,
    password: Entity<InputState>,
    is_busy: bool,
    error: Option<SharedString>,
    _enter: Vec<Subscription>,
}

impl Settings {
    pub fn new(
        services: Services,
        setup: BiometricSetup,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            services,
            setup,
            pin: masked_input(window, cx),
            password: masked_input(window, cx),
            is_busy: false,
            error: None,
            _enter: Vec::new(),
        };
        this.listen(window, cx);
        this
    }

    pub fn set_setup(&mut self, setup: BiometricSetup, cx: &mut Context<Self>) {
        self.setup = setup;
        cx.notify();
    }

    fn listen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self._enter = [&self.pin, &self.password]
            .map(Entity::clone)
            .into_iter()
            .map(|field| {
                cx.subscribe_in(&field, window, |this, _, event, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        this.turn_on(window, cx);
                    }
                })
            })
            .collect();
    }

    pub fn turn_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy {
            return;
        }
        let text = |field: &Entity<InputState>| {
            let text = Secret::new(field.read(cx).value().to_string());
            (!text.is_empty()).then_some(text)
        };
        let (pin, password) = (text(&self.pin), text(&self.password));
        if self.setup.needs_password && password.is_none() {
            return self.password.update(cx, |it, cx| it.focus(window, cx));
        }
        let answer = self.services.call(TurnOnBiometrics { password, pin });
        self.is_busy = true;
        self.error = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.is_busy = false;
                this.error = match answer {
                    Ok(()) => {
                        this.pin = masked_input(window, cx);
                        None
                    }
                    Err(ServiceError::Cancelled) => None,
                    // Too much time has passed since the password.
                    Err(ServiceError::ConfirmationNeeded) => {
                        this.setup.needs_password = true;
                        None
                    }
                    Err(ServiceError::WeakPassword) => {
                        Some(count(Text::BiometricsPinShort, MIN_PIN))
                    }
                    Err(error) => Some(error_text(error)),
                };
                this.password = masked_input(window, cx);
                this.listen(window, cx);
                cx.emit(Changed);
                cx.notify();
            });
        })
        .detach();
    }

    fn turn_off(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = self.services.call(TurnOffBiometrics);
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| {
                this.error = answer.err().map(error_text);
                cx.emit(Changed);
                cx.notify();
            });
        })
        .detach();
    }

    /// Why the user cannot turn it on.
    fn obstacle(&self) -> Option<SharedString> {
        let text = match self.setup.availability {
            Availability::Ready | Availability::Unsupported => return None,
            Availability::NotEnrolled => Text::BiometricsNotEnrolled,
            Availability::NoReader => Text::BiometricsNoReader,
            Availability::NotInstalled => Text::BiometricsNotInstalled,
            Availability::NoKeyring => Text::BiometricsNoKeyring,
        };
        Some(t(text))
    }

    fn body(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let it = palette(cx);
        let small = |text: SharedString| {
            div()
                .typeset(&typography::BODY)
                .text_color(it.text_muted)
                .child(text)
                .into_any_element()
        };
        if self.setup.shortcut != Shortcut::Off {
            return vec![
                Button::new(
                    "turn-off",
                    t(Text::BiometricsTurnOff),
                    ButtonKind::Secondary,
                )
                .on_click(cx.listener(|this, _, window, cx| this.turn_off(window, cx)))
                .into_any_element(),
            ];
        }
        if let Some(obstacle) = self.obstacle() {
            return vec![small(obstacle)];
        }
        let mut body = Vec::new();
        if self.setup.is_weak {
            body.push(small(t(Text::BiometricsWeak)));
            body.push(
                TextField::new(&self.pin, t(Text::BiometricsPinField))
                    .disabled(self.is_busy)
                    .into_any_element(),
            );
        }
        if self.setup.needs_password {
            body.push(
                TextField::new(&self.password, m(Message::UnlockMasterPassword))
                    .disabled(self.is_busy)
                    .into_any_element(),
            );
        }
        body.extend(
            self.error
                .clone()
                .map(|it| notice("settings-error", it, cx).into_any_element()),
        );
        let label = if self.is_busy {
            t(Text::BiometricsWaiting)
        } else {
            t(Text::BiometricsTurnOn)
        };
        body.push(
            Button::new("turn-on", label, ButtonKind::Primary)
                .disabled(self.is_busy)
                .on_click(cx.listener(|this, _, window, cx| this.turn_on(window, cx)))
                .into_any_element(),
        );
        body
    }
}

impl Render for Settings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let it = palette(cx);
        let state = if self.setup.shortcut == Shortcut::Off {
            t(Text::BiometricsOff)
        } else {
            t(Text::BiometricsOn)
        };
        let section = div()
            .flex()
            .flex_col()
            .w_full()
            .max_w(u(Px(WIDTH)))
            .gap(u(space::X4))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(space::X3))
                    .child(icon("action.biometricFingerprint", it.text_muted))
                    .child(
                        div()
                            .id("fingerprint")
                            .role(Role::Heading)
                            .typeset(&typography::TITLE)
                            .flex_1()
                            .min_w_0()
                            .child(t(Text::BiometricsAction)),
                    )
                    .child(
                        div()
                            .typeset(&typography::LABEL)
                            .text_color(it.text_muted)
                            .child(state),
                    ),
            )
            .children(self.body(cx));
        div()
            .id("settings")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(u(space::X6))
            .p(u(space::X6))
            .child(
                div()
                    .id("settings-title")
                    .role(Role::Heading)
                    .typeset(&typography::HEADING)
                    .child(t(Text::AppSettings)),
            )
            .child(section)
    }
}
