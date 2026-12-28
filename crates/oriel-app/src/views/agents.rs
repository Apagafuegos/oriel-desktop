//! What agents on other machines may do, what they have done, and how to stop them.

use std::time::Duration;

use oriel_services::agents::{
    ActiveApproval, AgentAct, AgentEntry, AgentFilter, CallResult, LoginFacts,
};
use oriel_services::requests::{
    CancelMachinePairing, ConfirmMachinePairing, EndApproval, GetAgentRecord, GetLinkCommand,
    GetShareable, RemoveMachine, ResumeAgents, ShareLogin, StartMachinePairing, StopAgents,
};
use oriel_services::{Event, Machine, Pairing, PairingProblem, Secret, ServiceError};
use oriel_ui::gpui::prelude::*;
use oriel_ui::gpui::{AnyElement, App, Context, Div, Entity, Role, SharedString, Window, div};
use oriel_ui::{
    Button, ButtonKind, Checkbox, Choices, InputEvent, InputState, MONO, Px, TextField, Typeset,
    icon, notice, palette, radius, space, text_input, typography, u,
};

use super::agent_approval::{access_name, lasts_name};
use super::look::tile_for;
use super::settings::{card, heading};
use crate::Services;
use crate::copying::Copying;
use crate::shared::{Agents, Shared};
use crate::texts::{Message, Text, count, date, error_text, m, moment, named, t};
use crate::windows::windows;

const WIDTH: f32 = 640.0;
/// Logins that are there without a search.
const MOST_LOGINS: usize = 8;
/// Entries at a time.
const MOST_ENTRIES: usize = 30;
/// An agent can be faster than anybody reads.
const SETTLE: Duration = Duration::from_millis(400);
/// What the user runs on the machine, if the server cannot bring the two together.
const COMMAND: &str = "oriel link";

/// For the button that has just copied the command.
const COPIED: (&str, &str) = ("agents", "link");

pub struct AgentsPage {
    services: Services,
    agents: Entity<Agents>,
    copying: Entity<Copying>,
    /// Those that can be shared, the shared ones first. The order stays while the user goes
    /// through them.
    logins: Vec<LoginFacts>,
    query: Entity<InputState>,
    /// The machine that the user wants to disconnect.
    removing: Option<String>,
    filter: AgentFilter,
    entries: Vec<AgentEntry>,
    shown: usize,
    error: Option<SharedString>,
}

impl AgentsPage {
    pub fn new(services: Services, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let Shared {
            agents, copying, ..
        } = Shared::of(&services, cx);
        cx.observe(&agents, |_, _, cx| cx.notify()).detach();
        cx.observe(&copying, |_, _, cx| cx.notify()).detach();
        let query = text_input(window, cx);
        query.update(cx, |it, cx| {
            it.set_placeholder(t(Text::SearchLabel), window, cx);
        });
        cx.subscribe(&query, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        let mut events = services.events();
        cx.spawn(async move |this, cx| {
            while let Some(event) = events.next().await {
                let heard = match event {
                    Event::VaultChanged => this.update(cx, Self::load_logins),
                    Event::AgentsRecorded => {
                        cx.background_executor().timer(SETTLE).await;
                        this.update(cx, Self::load_entries)
                    }
                    _ => Ok(()),
                };
                if heard.is_err() {
                    return;
                }
            }
        })
        .detach();
        let mut this = Self {
            services,
            agents,
            copying,
            logins: Vec::new(),
            query,
            removing: None,
            filter: AgentFilter::default(),
            entries: Vec::new(),
            shown: MOST_ENTRIES,
            error: None,
        };
        this.load_logins(cx);
        this.load_entries(cx);
        this
    }

    fn load_logins(&mut self, cx: &mut Context<Self>) {
        let logins = self.services.call(GetShareable);
        cx.spawn(async move |this, cx| {
            let Ok(mut logins) = logins.await else { return };
            let _ = this.update(cx, |this, cx| {
                logins.sort_by_key(|it| !this.is_shared(&it.item_id, cx));
                this.logins = logins;
                cx.notify();
            });
        })
        .detach();
    }

    fn load_entries(&mut self, cx: &mut Context<Self>) {
        let filter = self.filter.clone();
        let entries = self.services.call(GetAgentRecord(filter.clone()));
        cx.spawn(async move |this, cx| {
            let Ok(entries) = entries.await else { return };
            let _ = this.update(cx, |this, cx| {
                // The user may have chosen something else meanwhile.
                if this.filter == filter {
                    this.entries = entries;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn is_shared(&self, item_id: &str, cx: &App) -> bool {
        let shared = &self.agents.read(cx).state.shared;
        shared.iter().any(|it| it.facts.item_id == item_id)
    }

    /// Asks, and shows what went wrong. The rest comes as a new state.
    fn ask<T: 'static>(
        &mut self,
        answer: impl Future<Output = Result<T, ServiceError>> + 'static,
        cx: &mut Context<Self>,
    ) {
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let Err(error) = answer.await else { return };
            let _ = this.update(cx, |this, cx| {
                this.error = Some(error_text(error));
                cx.notify();
            });
        })
        .detach();
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        let answer = self.services.call(StopAgents);
        self.ask(answer, cx);
    }

    pub fn resume(&mut self, cx: &mut Context<Self>) {
        let answer = self.services.call(ResumeAgents);
        self.ask(answer, cx);
    }

    pub fn share(&mut self, item_id: String, is_shared: bool, cx: &mut Context<Self>) {
        let answer = self.services.call(ShareLogin { item_id, is_shared });
        self.ask(answer, cx);
    }

    pub fn end(&mut self, approval: String, cx: &mut Context<Self>) {
        let answer = self.services.call(EndApproval(approval));
        self.ask(answer, cx);
    }

    pub fn filter(&mut self, filter: AgentFilter, cx: &mut Context<Self>) {
        self.filter = filter;
        self.shown = MOST_ENTRIES;
        self.load_entries(cx);
        cx.notify();
    }

    /// The logins to choose from: those that match, or else the shared ones and a few more.
    pub fn choices(&self, cx: &App) -> Vec<&LoginFacts> {
        let query = self.query.read(cx).value().trim().to_lowercase();
        let has = |text: &str| text.to_lowercase().contains(&query);
        let found = self
            .logins
            .iter()
            .filter(|it| has(&it.name) || it.hosts.iter().any(|it| has(it)));
        let shared = self.agents.read(cx).state.shared.len();
        let most = if query.is_empty() {
            MOST_LOGINS.max(shared)
        } else {
            MOST_LOGINS
        };
        found.take(most).collect()
    }

    fn title(&self, cx: &Context<Self>) -> AnyElement {
        let is_stopped = self.agents.read(cx).state.is_stopped;
        let title = div()
            .id("agents-title")
            .role(Role::Heading)
            .typeset(&typography::HEADING)
            .flex_1()
            .min_w_0()
            .child(t(Text::AgentsTitle));
        let stop = Button::new("stop-agents", t(Text::AgentsStop), ButtonKind::Danger)
            .icon("action.stopAgent")
            .on_click(cx.listener(|this, _, _, cx| this.stop(cx)));
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(u(space::X3))
            .w_full()
            .max_w(u(Px(WIDTH)))
            .min_h(u(Px(40.0)))
            .child(title)
            .when(!is_stopped, |this| this.child(stop))
            .into_any_element()
    }

    fn stopped(&self, cx: &Context<Self>) -> AnyElement {
        let it = palette(cx);
        let resume = Button::new(
            "resume-agents",
            t(Text::AgentsResume),
            ButtonKind::Secondary,
        )
        .on_click(cx.listener(|this, _, _, cx| this.resume(cx)));
        wide_card(cx)
            .id("agents-stopped")
            .role(Role::Status)
            .border_color(it.danger)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(space::X3))
                    .child(icon("action.stopAgent", it.danger))
                    .child(
                        div()
                            .typeset(&typography::TITLE)
                            .flex_1()
                            .min_w_0()
                            .child(t(Text::AgentsStopped)),
                    ),
            )
            .child(div().flex().child(resume))
            .into_any_element()
    }

    fn machine(&self, at: usize, machine: &Machine, cx: &Context<Self>) -> AnyElement {
        let state = if machine.is_connected {
            t(Text::BrowsersConnected)
        } else {
            named(Text::BrowsersLastUsed, &date(machine.used_at))
        };
        let is_removing = self.removing.as_ref() == Some(&machine.id);
        let id = machine.id.clone();
        let text = two_lines(machine.name.clone(), state, cx);
        if !is_removing {
            let label = t(Text::BrowsersDisconnect);
            let button = Button::new(("remove-machine", at), label, ButtonKind::Quiet);
            let button = button.on_click(cx.listener(move |this, _, _, cx| {
                this.removing = Some(id.clone());
                cx.notify();
            }));
            return line().child(text).child(button).into_any_element();
        }
        let remove = named(Text::BrowsersRemove, &machine.name);
        let buttons = div()
            .flex()
            .flex_wrap()
            .gap(u(space::X2))
            .child(
                Button::new(("really-remove", at), remove, ButtonKind::Danger).on_click(
                    cx.listener(move |this, _, _, cx| {
                        let answer = this.services.call(RemoveMachine(id.clone()));
                        this.removing = None;
                        this.ask(answer, cx);
                    }),
                ),
            )
            .child(
                Button::new(
                    ("keep-machine", at),
                    m(Message::ActionCancel),
                    ButtonKind::Quiet,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.removing = None;
                    cx.notify();
                })),
            );
        div()
            .flex()
            .flex_col()
            .gap(u(space::X2))
            .child(line().child(text))
            .child(buttons)
            .into_any_element()
    }

    fn cancel(id: &'static str, label: SharedString, cx: &Context<Self>) -> Button {
        Button::new(id, label, ButtonKind::Quiet).on_click(cx.listener(|this, _, _, cx| {
            let answer = this.services.call(CancelMachinePairing);
            this.ask(answer, cx);
        }))
    }

    fn add(cx: &Context<Self>) -> AnyElement {
        let button = Button::new("add-machine", t(Text::AgentsAdd), ButtonKind::Secondary)
            .on_click(cx.listener(|this, _, _, cx| {
                let name = t(Text::AgentsMachine).to_string();
                let answer = this.services.call(StartMachinePairing { name });
                this.ask(answer, cx);
            }));
        div().flex().child(button).into_any_element()
    }

    /// What the user runs on the machine.
    pub fn command(&self, cx: &App) -> SharedString {
        let command = self.agents.read(cx).state.link_command.clone();
        command.map_or(COMMAND.into(), Into::into)
    }

    fn copy_command(&self, cx: &mut Context<Self>) {
        // It is only good for half a minute, so the user gets a new one. The one on the screen may
        // still do, if there is no other.
        let shown = Secret::new(self.command(cx).to_string());
        let is_secret = self.agents.read(cx).state.link_command.is_some();
        let fresh = self.services.call(GetLinkCommand);
        let command = async move { Ok(fresh.await.unwrap_or(shown)) };
        self.copying.update(cx, |it, cx| {
            it.copy_answer(COPIED, COMMAND.into(), is_secret, command, cx);
        });
    }

    fn waiting(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let it = palette(cx);
        let command = div()
            .id("link-command")
            .w_full()
            .min_w_0()
            .px(u(space::X3))
            .py(u(space::X2))
            .rounded(u(radius::MD))
            .bg(it.surface_subtle)
            .font_family(MONO)
            .child(self.command(cx));
        let is_done = self.copying.read(cx).is_done(COPIED.0, COPIED.1);
        let image = if is_done {
            "action.copied"
        } else {
            "action.copy"
        };
        let copy = Button::new(
            "copy-command",
            m(Message::ActionCopy),
            ButtonKind::Secondary,
        )
        .icon(image)
        .on_click(cx.listener(|this, _, _, cx| this.copy_command(cx)));
        let buttons = div()
            .flex()
            .flex_wrap()
            .gap(u(space::X2))
            .child(copy)
            .child(Self::cancel("cancel-machine", m(Message::ActionCancel), cx));
        vec![
            div().child(t(Text::AgentsWaiting)).into_any_element(),
            command.into_any_element(),
            buttons.into_any_element(),
        ]
    }

    fn pairing(&self, pairing: &Pairing, cx: &Context<Self>) -> Vec<AnyElement> {
        let it = palette(cx);
        let mono = |text: &'static str| {
            div()
                .px(u(space::X3))
                .py(u(space::X1))
                .rounded(u(radius::MD))
                .bg(it.surface_subtle)
                .font_family(MONO)
                .child(text)
        };
        let cancel = |cx: &Context<Self>| {
            let button = Self::cancel("cancel-machine", m(Message::ActionCancel), cx);
            div().flex().child(button).into_any_element()
        };
        match pairing {
            Pairing::Waiting => self.waiting(cx),
            Pairing::Comparing {
                words,
                name,
                is_confirmed,
            } => {
                let words = div()
                    .id("machine-words")
                    .flex()
                    .flex_wrap()
                    .gap(u(space::X2))
                    .children(words.iter().map(|it| mono(it)))
                    .into_any_element();
                if *is_confirmed {
                    let other = named(Text::BrowsersOther, name);
                    let other = div().child(other).into_any_element();
                    return vec![words, other, cancel(cx)];
                }
                let same = Button::new("same-words", t(Text::BrowsersSame), ButtonKind::Primary)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let answer = this.services.call(ConfirmMachinePairing);
                        this.ask(answer, cx);
                    }));
                let buttons = div()
                    .flex()
                    .flex_wrap()
                    .gap(u(space::X2))
                    .child(same)
                    .child(Self::cancel(
                        "different-words",
                        t(Text::BrowsersDifferent),
                        cx,
                    ));
                let question = named(Text::BrowsersCompare, name);
                vec![
                    div().child(question).into_any_element(),
                    words,
                    buttons.into_any_element(),
                ]
            }
            Pairing::Ended(problem) => {
                let text = t(match problem {
                    PairingProblem::Expired => Text::BrowsersExpired,
                    PairingProblem::Failed => Text::BrowsersFailed,
                });
                vec![
                    notice("machine-ended", text, cx).into_any_element(),
                    Self::add(cx),
                ]
            }
        }
    }

    fn machines(&self, cx: &Context<Self>) -> AnyElement {
        let state = &self.agents.read(cx).state;
        let machines: Vec<_> = state
            .machines
            .iter()
            .enumerate()
            .map(|(at, it)| self.machine(at, it, cx))
            .collect();
        let rest = match &state.pairing {
            Some(pairing) => self.pairing(pairing, cx),
            None => vec![Self::add(cx)],
        };
        let title = t(Text::AgentsMachines);
        wide_card(cx)
            .id("agent-machines")
            .role(Role::Group)
            .child(heading(
                "machines-title",
                "state.agentActive",
                title,
                None,
                cx,
            ))
            .children(machines)
            .children(rest)
            .into_any_element()
    }

    fn approval(at: usize, approval: &ActiveApproval, cx: &Context<Self>) -> AnyElement {
        let says = joined([
            approval.machine.name.clone().into(),
            access_name(approval.access),
            lasts_name(approval.lasts),
        ]);
        let id = approval.id.clone();
        let end = Button::new(("end-approval", at), t(Text::AgentsEnd), ButtonKind::Quiet)
            .on_click(cx.listener(move |this, _, _, cx| this.end(id.clone(), cx)));
        line()
            .child(tile_for(&approval.login.name, &approval.hosts, TILE, cx))
            .child(two_lines(approval.login.name.clone(), says, cx))
            .child(end)
            .into_any_element()
    }

    fn approvals(&self, cx: &Context<Self>) -> AnyElement {
        let approvals: Vec<_> = self
            .agents
            .read(cx)
            .state
            .approvals
            .iter()
            .enumerate()
            .map(|(at, it)| Self::approval(at, it, cx))
            .collect();
        let nothing = approvals.is_empty().then(|| {
            div()
                .text_color(palette(cx).text_muted)
                .child(t(Text::AgentsNothing))
        });
        // The windows keep the preferences.
        let outlast = windows(cx).map(|windows| {
            let they_do = windows.read(cx).preferences.agents_outlast_lock;
            let this = cx.entity().downgrade();
            Checkbox::new(
                "outlast-lock",
                t(Text::AgentsOutlast),
                they_do,
                move |they_do, _, cx| {
                    windows.update(cx, |it, _| it.set_agents_outlast_lock(they_do));
                    let _ = this.update(cx, |_, cx| cx.notify());
                },
            )
        });
        let title = t(Text::AgentsApprovals);
        wide_card(cx)
            .id("agent-approvals")
            .role(Role::Group)
            .child(heading("approvals-title", "state.secure", title, None, cx))
            .children(approvals)
            .children(nothing)
            .children(outlast)
            .into_any_element()
    }

    fn login(&self, at: usize, login: &LoginFacts, cx: &Context<Self>) -> AnyElement {
        let this = cx.entity().downgrade();
        let id = login.item_id.clone();
        let share = Checkbox::new(
            ("share-login", at),
            login.name.clone(),
            self.is_shared(&login.item_id, cx),
            move |is_shared, _, cx| {
                let _ = this.update(cx, |this, cx| this.share(id.clone(), is_shared, cx));
            },
        );
        line()
            .child(tile_for(&login.name, &login.hosts, TILE, cx))
            .child(div().flex_1().min_w_0().child(share))
            .child(
                div()
                    .max_w(u(Px(220.0)))
                    .truncate()
                    .typeset(&typography::CAPTION)
                    .text_color(palette(cx).text_muted)
                    .child(login.hosts.join(", ")),
            )
            .into_any_element()
    }

    fn shared(&self, cx: &Context<Self>) -> AnyElement {
        let choices = self.choices(cx);
        let nothing = (choices.is_empty() && !self.logins.is_empty()).then(|| {
            div()
                .text_color(palette(cx).text_muted)
                .child(t(Text::SearchNone))
        });
        let choices: Vec<_> = choices
            .into_iter()
            .enumerate()
            .map(|(at, it)| self.login(at, it, cx))
            .collect();
        let search = (self.logins.len() > MOST_LOGINS).then(|| {
            TextField::new(&self.query, t(Text::SearchLabel))
                .label_hidden()
                .leading(icon("action.search", palette(cx).text_muted))
        });
        let title = t(Text::AgentsShared);
        wide_card(cx)
            .id("agent-logins")
            .role(Role::Group)
            .child(heading("logins-title", "item.login", title, None, cx))
            .children(search)
            .children(nothing)
            .child(div().flex().flex_col().gap(u(space::X2)).children(choices))
            .into_any_element()
    }

    /// One row of what the record can show: everything, or one of `all`, which are IDs with names.
    fn filter_by(
        &self,
        id: &'static str,
        label: Text,
        all: &[(String, SharedString)],
        chosen: Option<&String>,
        set: impl Fn(&mut AgentFilter, Option<String>) + 'static,
        cx: &Context<Self>,
    ) -> Option<Choices> {
        // With only one, there is nothing to choose.
        if all.len() < 2 && chosen.is_none() {
            return None;
        }
        let at = chosen.and_then(|chosen| all.iter().position(|it| it.0 == *chosen));
        let names = std::iter::once(t(Text::AgentsAll)).chain(all.iter().map(|it| it.1.clone()));
        let ids: Vec<_> = all.iter().map(|it| it.0.clone()).collect();
        let this = cx.entity().downgrade();
        Some(Choices::new(
            (id, 0),
            t(label),
            names.collect(),
            Some(at.map_or(0, |it| it + 1)),
            move |at, _, cx| {
                let chosen = at.checked_sub(1).and_then(|it| ids.get(it).cloned());
                let _ = this.update(cx, |this, cx| {
                    let mut filter = this.filter.clone();
                    set(&mut filter, chosen);
                    this.filter(filter, cx);
                });
            },
        ))
    }

    fn entry(entry: &AgentEntry, cx: &App) -> AnyElement {
        let it = palette(cx);
        let (what, result) = describe(entry);
        let mut says = vec![moment(entry.at)];
        says.extend(entry.machine.iter().map(|it| it.name.clone().into()));
        says.extend(entry.login.iter().map(|it| it.name.clone().into()));
        if let AgentAct::Request { removed, .. } = entry.what
            && removed > 0
        {
            says.push(count(Text::AgentsRemoved, removed as usize));
        }
        let is_request = matches!(entry.what, AgentAct::Request { .. });
        line()
            .items_start()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .typeset(if is_request {
                                &typography::BODY
                            } else {
                                &typography::BODY_STRONG
                            })
                            .child(what),
                    )
                    .child(
                        div()
                            .typeset(&typography::CAPTION)
                            .text_color(it.text_muted)
                            .child(joined(says)),
                    ),
            )
            .children(result.map(|(text, is_bad)| {
                div()
                    .flex_none()
                    .typeset(&typography::LABEL)
                    .text_color(if is_bad { it.danger } else { it.text_muted })
                    .child(text)
            }))
            .into_any_element()
    }

    fn record(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let is_filtered = self.filter != AgentFilter::default();
        if self.entries.is_empty() && !is_filtered {
            return None;
        }
        let state = &self.agents.read(cx).state;
        let machines: Vec<_> = state
            .machines
            .iter()
            .map(|it| (it.id.clone(), it.name.clone().into()))
            .collect();
        let logins: Vec<_> = state
            .shared
            .iter()
            .map(|it| (it.facts.item_id.clone(), it.facts.name.clone().into()))
            .collect();
        let by_machine = self.filter_by(
            "record-machine",
            Text::AgentsMachine,
            &machines,
            self.filter.machine_id.as_ref(),
            |filter, it| filter.machine_id = it,
            cx,
        );
        let by_login = self.filter_by(
            "record-login",
            Text::AgentsLogin,
            &logins,
            self.filter.item_id.as_ref(),
            |filter, it| filter.item_id = it,
            cx,
        );
        let entries = self.entries.iter().take(self.shown);
        let entries: Vec<_> = entries.map(|it| Self::entry(it, cx)).collect();
        let more = (self.entries.len() > self.shown).then(|| {
            let button = Button::new("more-entries", t(Text::AgentsMore), ButtonKind::Quiet);
            div()
                .flex()
                .child(button.on_click(cx.listener(|this, _, _, cx| {
                    this.shown += MOST_ENTRIES;
                    cx.notify();
                })))
        });
        let title = t(Text::AgentsRecord);
        let record = wide_card(cx)
            .id("agent-record")
            .role(Role::Group)
            .child(heading("record-title", "action.history", title, None, cx))
            .children(by_machine)
            .children(by_login)
            .children(entries)
            .children(more);
        Some(record.into_any_element())
    }

    #[cfg(test)]
    pub fn entries(&self) -> &[AgentEntry] {
        &self.entries
    }
    #[cfg(test)]
    pub const fn query(&self) -> &Entity<InputState> {
        &self.query
    }
}

const TILE: Px = Px(32.0);

/// What happened, and for a request what came of it, with whether that is bad.
pub fn describe(entry: &AgentEntry) -> (SharedString, Option<(SharedString, bool)>) {
    let text = match &entry.what {
        AgentAct::Request {
            method,
            host,
            path,
            result,
            ..
        } => {
            let result = match result {
                CallResult::Answered(status) => (status.to_string().into(), *status >= 400),
                CallResult::Refused(_) | CallResult::Blocked => (t(Text::AgentsRefused), true),
                CallResult::Failed => (t(Text::AgentsFailed), true),
            };
            return (format!("{method} {host}{path}").into(), Some(result));
        }
        AgentAct::Approved { access, lasts } => t(Text::AgentsDidApprove)
            .replace("{access}", &access_name(*access))
            .replace("{lasts}", &lasts_name(*lasts))
            .into(),
        AgentAct::Denied => t(Text::AgentsDidDeny),
        AgentAct::Ended => t(Text::AgentsDidEnd),
        AgentAct::Stopped => t(Text::AgentsDidStop),
        AgentAct::CutOff => t(Text::AgentsDidCutOff),
    };
    (text, None)
}

fn joined(parts: impl IntoIterator<Item = SharedString>) -> SharedString {
    let parts: Vec<_> = parts.into_iter().collect();
    parts.join(" · ").into()
}

fn wide_card(cx: &App) -> Div {
    card(cx).flex_none().max_w(u(Px(WIDTH)))
}

fn line() -> Div {
    div().flex().items_center().gap(u(space::X3))
}

/// What something is called, and below it how it is with it.
fn two_lines(name: String, says: SharedString, cx: &App) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .child(div().typeset(&typography::BODY_STRONG).child(name))
        .child(
            div()
                .typeset(&typography::CAPTION)
                .text_color(palette(cx).text_muted)
                .child(says),
        )
}

impl Render for AgentsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_stopped = self.agents.read(cx).state.is_stopped;
        div()
            .id("agents")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(u(space::X6))
            .p(u(space::X6))
            .child(self.title(cx))
            .children(self.error.clone().map(|it| notice("agents-error", it, cx)))
            .when(is_stopped, |this| this.child(self.stopped(cx)))
            .child(self.machines(cx))
            .child(self.approvals(cx))
            .child(self.shared(cx))
            .children(self.record(cx))
    }
}
