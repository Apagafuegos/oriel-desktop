//! Asks whether an agent on another machine may use a login. What Oriel knows is apart from what
//! the agent says, and nothing is allowed before the user has proved who they are.

use oriel_services::agents::{Access, AgentPrompt, AskedLogin, Lasts};
use oriel_services::requests::{AllowAgent, GetBiometrics, RefuseAgent};
use oriel_services::{Proof, Secret, ServiceError, Shortcut};
use oriel_ui::gpui::prelude::*;
use oriel_ui::gpui::{
    AnyElement, App, Context, Entity, EventEmitter, Role, SharedString, Subscription, Window, div,
    px,
};
use oriel_ui::keymap::GoBack;
use oriel_ui::{
    Button, ButtonKind, Choices, InputEvent, InputState, Px, TextField, Typeset, icon,
    masked_input, motion, notice, palette, radius, space, typography, u,
};

use super::eye;
use super::look::tile_for;
use crate::Services;
use crate::texts::{Message, Text, count, error_text, m, t, wants};

/// The user has answered.
pub struct Decided;
impl EventEmitter<Decided> for AgentApproval {}

const ACCESS: [Access; 2] = [Access::Read, Access::ReadAndChange];
const LASTS: [Lasts; 3] = [Lasts::Once, Lasts::Today, Lasts::Always];
/// Below this height, a window is low.
const LOW: f32 = 600.0;

pub fn access_name(access: Access) -> SharedString {
    t(match access {
        Access::Read => Text::AgentsRead,
        Access::ReadAndChange => Text::AgentsChange,
    })
}

pub fn lasts_name(lasts: Lasts) -> SharedString {
    t(match lasts {
        Lasts::Once => Text::AgentsOnce,
        Lasts::Today => Text::AgentsToday,
        Lasts::Always => Text::AgentsAlways,
    })
}

pub struct AgentApproval {
    services: Services,
    prompt: AgentPrompt,
    /// The master password, or the PIN that goes with the fingerprint.
    secret: Entity<InputState>,
    is_shown: bool,
    shortcut: Shortcut,
    /// The user has chosen the fingerprint, which wants its PIN first.
    wants_pin: bool,
    access: Access,
    lasts: Lasts,
    is_busy: bool,
    error: Option<SharedString>,
    refusals: usize,
    _enter: Option<Subscription>,
}

impl AgentApproval {
    pub fn new(
        services: Services,
        prompt: AgentPrompt,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // For a login that asks for the master password, nothing else counts.
        if !prompt.needs_password {
            let setup = services.call(GetBiometrics);
            cx.spawn(async move |this, cx| {
                let Ok(setup) = setup.await else { return };
                let _ = this.update(cx, |this, cx| {
                    this.shortcut = setup.shortcut;
                    cx.notify();
                });
            })
            .detach();
        }
        let mut this = Self {
            services,
            access: prompt.access(),
            prompt,
            secret: masked_input(window, cx),
            is_shown: false,
            shortcut: Shortcut::Off,
            wants_pin: false,
            lasts: Lasts::Today,
            is_busy: false,
            error: None,
            refusals: 0,
            _enter: None,
        };
        this.renew(window, cx);
        this
    }

    pub const fn prompt(&self) -> &AgentPrompt {
        &self.prompt
    }

    /// What was typed leaves together with its field.
    fn renew(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.secret = masked_input(window, cx);
        self.is_shown = false;
        self.secret.update(cx, |it, cx| it.focus(window, cx));
        let field = self.secret.clone();
        self._enter = Some(
            cx.subscribe_in(&field, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit(window, cx);
                }
            }),
        );
        cx.notify();
    }

    fn can_last(&self, lasts: Lasts) -> bool {
        lasts != Lasts::Always || !self.prompt.needs_password
    }

    pub fn choose_lasts(&mut self, lasts: Lasts, cx: &mut Context<Self>) {
        if self.can_last(lasts) {
            self.lasts = lasts;
            cx.notify();
        }
    }

    pub fn choose_access(&mut self, access: Access, cx: &mut Context<Self>) {
        self.access = access;
        cx.notify();
    }

    fn has_touch(&self) -> bool {
        !self.wants_pin && matches!(self.shortcut, Shortcut::On { .. })
    }

    pub fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let secret = Secret::new(self.secret.read(cx).value().to_string());
        if secret.is_empty() {
            return self.secret.update(cx, |it, cx| it.focus(window, cx));
        }
        let proof = if self.wants_pin {
            Proof::Fingerprint { pin: Some(secret) }
        } else {
            Proof::Password(secret)
        };
        self.allow(proof, window, cx);
    }

    pub fn touch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shortcut == (Shortcut::On { has_pin: true }) {
            self.wants_pin = true;
            self.error = None;
            return self.renew(window, cx);
        }
        self.allow(Proof::Fingerprint { pin: None }, window, cx);
    }

    fn allow(&mut self, proof: Proof, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy {
            return;
        }
        self.is_busy = true;
        self.error = None;
        cx.notify();
        let answer = self.services.call(AllowAgent {
            prompt: self.prompt.id,
            access: self.access,
            lasts: self.lasts,
            proof,
        });
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.is_busy = false;
                let error = match answer {
                    // The agent may have given up meanwhile.
                    Ok(()) | Err(ServiceError::NotFound) => return cx.emit(Decided),
                    Err(ServiceError::Cancelled) => return cx.notify(),
                    Err(error) => error,
                };
                this.error = Some(match error {
                    ServiceError::AuthenticationFailed if this.wants_pin => {
                        t(Text::BiometricsWrongPin)
                    }
                    error => error_text(error),
                });
                if error == ServiceError::AuthenticationFailed {
                    this.refusals += 1;
                }
                if matches!(
                    error,
                    ServiceError::PasswordNeeded | ServiceError::NoBiometrics
                ) {
                    this.wants_pin = false;
                    this.shortcut = Shortcut::Paused;
                }
                this.renew(window, cx);
            });
        })
        .detach();
    }

    pub fn refuse(&mut self, cx: &mut Context<Self>) {
        let refusal = self.services.call(RefuseAgent(self.prompt.id));
        cx.background_spawn(refusal).detach();
        cx.emit(Decided);
    }

    fn title(&self) -> SharedString {
        match self.prompt.logins.as_slice() {
            [login] => wants(&self.prompt.machine, &login.name),
            logins => count(Text::AgentsWantsMany, logins.len())
                .replace("{machine}", &self.prompt.machine)
                .into(),
        }
    }

    /// What Oriel knows about a login: its name, where it may go, and what for.
    fn login(&self, login: &AskedLogin, cx: &App) -> AnyElement {
        let it = palette(cx);
        let is_several = self.prompt.logins.len() > 1;
        let only_reads = login.access < self.prompt.access();
        div()
            .flex()
            .gap(u(space::X3))
            .child(tile_for(&login.name, &login.hosts, Px(38.0), cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .typeset(&typography::BODY_STRONG)
                            .child(login.name.clone()),
                    )
                    // Every one of them, because the user approves them all.
                    .children(login.hosts.iter().map(|host| {
                        div()
                            .typeset(&typography::BODY)
                            .text_color(it.text_muted)
                            .child(host.clone())
                    })),
            )
            .when(is_several && only_reads, |this| {
                this.child(
                    div()
                        .flex_none()
                        .typeset(&typography::CAPTION)
                        .text_color(it.text_muted)
                        .child(access_name(login.access)),
                )
            })
            .into_any_element()
    }

    /// What the agent says. It could be a lie, so it looks like nothing that Oriel says itself.
    fn quote(&self, cx: &App) -> Option<AnyElement> {
        let reason = self.prompt.reason.clone()?;
        let it = palette(cx);
        let quote = div()
            .id("agent-reason")
            .role(Role::Blockquote)
            .flex()
            .flex_col()
            .gap(u(space::X1))
            .pl(u(space::X3))
            .border_l_2()
            .border_color(it.border_control)
            .text_color(it.text_muted)
            .child(
                div()
                    .typeset(&typography::CAPTION)
                    .child(t(Text::AgentsSays)),
            )
            .child(
                div()
                    .typeset(&typography::BODY)
                    .italic()
                    .child(format!("“{reason}”")),
            );
        Some(quote.into_any_element())
    }

    fn choices(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let this = cx.entity().downgrade();
        let access = if self.prompt.access() == Access::Read {
            // There is nothing to choose, but the user has to see it.
            let color = palette(cx).text_muted;
            div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .typeset(&typography::LABEL)
                        .text_color(color)
                        .child(t(Text::AgentsAccess)),
                )
                .child(access_name(Access::Read))
                .into_any_element()
        } else {
            let this = this.clone();
            Choices::new(
                ("agent-access", 0),
                t(Text::AgentsAccess),
                ACCESS.map(access_name).to_vec(),
                ACCESS.iter().position(|it| *it == self.access),
                move |at, _, cx| {
                    let _ = this.update(cx, |this, cx| this.choose_access(ACCESS[at], cx));
                },
            )
            .into_any_element()
        };
        let lasts = Choices::new(
            ("agent-lasts", 0),
            t(Text::AgentsLasts),
            LASTS.map(lasts_name).to_vec(),
            LASTS.iter().position(|it| *it == self.lasts),
            move |at, _, cx| {
                let _ = this.update(cx, |this, cx| this.choose_lasts(LASTS[at], cx));
            },
        )
        .disabled(
            (0..LASTS.len())
                .filter(|it| !self.can_last(LASTS[*it]))
                .collect(),
        );
        vec![access, lasts.into_any_element()]
    }

    #[cfg(test)]
    pub fn chosen(&self) -> (Access, Lasts) {
        (self.access, self.lasts)
    }
    #[cfg(test)]
    pub fn offers_fingerprint(&self) -> bool {
        self.has_touch()
    }
    #[cfg(test)]
    pub fn says(&self) -> (SharedString, Option<SharedString>) {
        (self.title(), self.error.clone())
    }
}

impl Render for AgentApproval {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A low window has less air, so that the logins keep their place.
        let is_low = window.viewport_size().height < px(LOW);
        let (gap, padding, around) = if is_low {
            (space::X2, space::X4, space::X2)
        } else {
            (space::X4, space::X6, space::X4)
        };
        let it = palette(cx);
        let title = self.title();
        let is_shown = self.is_shown;
        let show =
            eye("show-approval", is_shown).on_click(cx.listener(move |this, _, window, cx| {
                this.is_shown = !is_shown;
                this.secret
                    .update(cx, |it, cx| it.set_masked(is_shown, window, cx));
                cx.notify();
            }));
        let label = if self.wants_pin {
            t(Text::BiometricsPin)
        } else {
            m(Message::UnlockMasterPassword)
        };
        let field = div().id("approval-field").w_full().child(
            TextField::new(&self.secret, label)
                .disabled(self.is_busy)
                .trailing(show),
        );
        let logins: Vec<_> = self
            .prompt
            .logins
            .iter()
            .map(|it| self.login(it, cx))
            .collect();
        let facts = div()
            .id("approval-logins")
            .role(Role::Group)
            .flex()
            .flex_col()
            .gap(u(space::X3))
            .p(u(space::X3))
            .rounded(u(radius::LG))
            .bg(it.surface_subtle)
            .children(logins);
        let head = div()
            .flex()
            .flex_none()
            .gap(u(space::X3))
            // In the middle of the first line, however many the title has.
            .child(icon("state.agentActive", it.text_muted).mt(u(space::X1)))
            .child(
                div()
                    .id("approval-title")
                    .role(Role::Heading)
                    .typeset(&typography::HEADING)
                    .flex_1()
                    .min_w_0()
                    .child(title.clone()),
            );
        // In a small window, this part scrolls. What the answer says yes to stays in sight.
        let body = div()
            .id("approval-body")
            .flex()
            .flex_col()
            .flex_shrink(1.0)
            .min_h(u(Px(64.0)))
            .overflow_y_scroll()
            .gap(u(space::X4))
            .child(facts)
            .children(self.quote(cx));
        let answer = div()
            .flex()
            .flex_none()
            .flex_wrap()
            .gap(u(space::X2))
            .child(
                Button::new("allow-agent", t(Text::AgentsAllow), ButtonKind::Primary)
                    .disabled(self.is_busy)
                    .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
            )
            .children(self.has_touch().then(|| {
                let label = t(Text::AgentsFingerprint);
                Button::new("touch-agent", label, ButtonKind::Secondary)
                    .disabled(self.is_busy)
                    .on_click(cx.listener(|this, _, window, cx| this.touch(window, cx)))
            }))
            .child(
                Button::new("refuse-agent", t(Text::AgentsRefuse), ButtonKind::Quiet)
                    .on_click(cx.listener(|this, _, _, cx| this.refuse(cx))),
            );
        let card = div()
            .id("agent-approval")
            .role(Role::Dialog)
            .aria_label(title)
            .occlude()
            .flex()
            .flex_col()
            .w_full()
            .max_w(u(Px(440.0)))
            .max_h_full()
            .overflow_y_scroll()
            .gap(u(gap))
            .p(u(padding))
            .rounded(u(radius::XL))
            .border_1()
            .border_color(it.border_divider)
            .bg(it.surface_raised)
            .shadow_lg()
            .child(head)
            .child(body)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .flex_col()
                    .gap(u(gap))
                    .children(self.choices(cx)),
            )
            .child(
                div()
                    .flex_none()
                    .child(motion::shaken(field, self.refusals)),
            )
            .children(
                self.error
                    .clone()
                    .map(|it| notice("approval-error", it, cx)),
            )
            .child(answer);
        div()
            .key_context("Workspace")
            .on_action(cx.listener(|this, _: &GoBack, _, cx| this.refuse(cx)))
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .p(u(around))
            .bg(it.rail_base.opacity(0.5))
            .child(card)
    }
}
