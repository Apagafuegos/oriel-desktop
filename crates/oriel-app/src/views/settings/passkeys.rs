//! Whether Windows offers Oriel for passkeys, to every browser and app.

use oriel_services::requests::{GetPasskeys, TurnOffPasskeys, TurnOnPasskeys};
use oriel_services::{Event, ProviderState};
use oriel_ui::gpui::prelude::*;
use oriel_ui::gpui::{AnyElement, Context, Role, SharedString, Subscription, Window, div};
use oriel_ui::{Button, ButtonKind, Typeset, notice, palette, space, typography, u};

use super::{card, heading};
use crate::Services;
use crate::texts::{Message, Text, error_text, m, t};

pub struct PasskeysCard {
    services: Services,
    state: ProviderState,
    is_busy: bool,
    error: Option<SharedString>,
    _activation: Subscription,
}

impl PasskeysCard {
    pub fn new(services: Services, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut events = services.events();
        cx.spawn(async move |this, cx| {
            while let Some(event) = events.next().await {
                if event == Event::PasskeysChanged
                    && this.update(cx, |this, cx| this.load(cx)).is_err()
                {
                    return;
                }
            }
        })
        .detach();
        let this = Self {
            services,
            state: ProviderState::Unsupported,
            is_busy: false,
            error: None,
            // The user comes back from the settings of Windows.
            _activation: cx.observe_window_activation(window, |this, _, cx| this.load(cx)),
        };
        this.load(cx);
        this
    }

    fn load(&self, cx: &mut Context<Self>) {
        let state = self.services.call(GetPasskeys);
        cx.spawn(async move |this, cx| {
            let Ok(state) = state.await else { return };
            let _ = this.update(cx, |this, cx| {
                this.state = state;
                cx.notify();
            });
        })
        .detach();
    }

    fn turn(&mut self, is_on: bool, cx: &mut Context<Self>) {
        self.is_busy = true;
        self.error = None;
        cx.notify();
        let services = self.services.clone();
        cx.spawn(async move |this, cx| {
            let answer = if is_on {
                services.call(TurnOnPasskeys).await
            } else {
                services.call(TurnOffPasskeys).await
            };
            let _ = this.update(cx, |this, cx| {
                this.is_busy = false;
                this.error = answer.err().map(error_text);
                this.load(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn body(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let on = |id: &'static str, text: Text| {
            Button::new(id, t(text), ButtonKind::Primary)
                .disabled(self.is_busy)
                .on_click(cx.listener(|this, _, _, cx| this.turn(true, cx)))
        };
        let (text, on) = match self.state {
            ProviderState::Unsupported => return Vec::new(),
            ProviderState::Unknown => (
                Some(Text::PasskeysSees),
                Some(on("passkeys-on", Text::BiometricsTurnOn)),
            ),
            ProviderState::Off => (
                Some(Text::PasskeysAllow),
                Some(on("passkeys-allow", Text::PasskeysOpen)),
            ),
            ProviderState::On => (None, None),
        };
        let off = (self.state != ProviderState::Unknown).then(|| {
            let (label, kind) = if self.state == ProviderState::On {
                (t(Text::BiometricsTurnOff), ButtonKind::Secondary)
            } else {
                (m(Message::ActionCancel), ButtonKind::Quiet)
            };
            Button::new("passkeys-off", label, kind)
                .disabled(self.is_busy)
                .on_click(cx.listener(|this, _, _, cx| this.turn(false, cx)))
        });
        let buttons = div().flex().flex_wrap().gap(u(space::X2));
        let text = text.map(|it| {
            div()
                .typeset(&typography::CAPTION)
                .text_color(palette(cx).text_muted)
                .child(t(it))
                .into_any_element()
        });
        let buttons = buttons.children(on).children(off).into_any_element();
        text.into_iter().chain([buttons]).collect()
    }
}

impl Render for PasskeysCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.state == ProviderState::Unsupported {
            return div().into_any_element();
        }
        let state = if self.state == ProviderState::On {
            Text::PasskeysOn
        } else {
            Text::BiometricsOff
        };
        card(cx)
            .id("passkeys")
            .role(Role::Group)
            .child(heading(
                "passkeys-title",
                "item.passkey",
                t(Text::PasskeysTitle),
                Some(t(state)),
                cx,
            ))
            .children(self.body(cx))
            .children(
                self.error
                    .clone()
                    .map(|it| notice("passkeys-error", it, cx)),
            )
            .into_any_element()
    }
}
