//! Brings the passwords of another password manager here.

use std::path::PathBuf;

use oriel_services::requests::{CancelImport, DeleteFile, Import, ReadImport};
use oriel_services::{Found, Secret, ServiceError};
use oriel_ui::gpui::prelude::*;
use oriel_ui::gpui::{
    AnyElement, Context, Entity, ExternalPaths, PathPromptOptions, Role, SharedString,
    Subscription, Window, div,
};
use oriel_ui::{
    Button, ButtonKind, InputEvent, InputState, TextField, Typeset, masked_input, notice, palette,
    space, typography, u,
};

use super::{card, heading};
use crate::Services;
use crate::texts::{Message, Text, error_text, imported, m, t};
use crate::views::eye;
use crate::views::nav::kind_name;

#[derive(Clone)]
enum Step {
    Choose,
    /// The file was exported with a password.
    Password,
    Preview(Found),
    /// How many items are new. Whether anybody can read the file.
    Done(usize, bool),
    Deleted(usize),
}

pub struct ImportCard {
    services: Services,
    step: Step,
    path: PathBuf,
    password: Entity<InputState>,
    is_shown: bool,
    is_busy: bool,
    has_password: bool,
    error: Option<SharedString>,
    _enter: Subscription,
}

impl ImportCard {
    pub fn new(services: Services, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Who leaves without importing does not leave the passwords in memory.
        cx.on_release(|this, _| {
            if matches!(this.step, Step::Preview(_)) && !this.is_busy {
                drop(this.services.call(CancelImport));
            }
        })
        .detach();
        let password = masked_input(window, cx);
        Self {
            _enter: Self::listen(&password, window, cx),
            services,
            step: Step::Choose,
            path: PathBuf::new(),
            password,
            is_shown: false,
            is_busy: false,
            has_password: false,
            error: None,
        }
    }

    fn listen(
        password: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.subscribe_in(password, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.try_password(window, cx);
            }
        })
    }

    fn forget_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.password = masked_input(window, cx);
        self._enter = Self::listen(&self.password, window, cx);
        self.is_shown = false;
    }

    fn choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        cx.notify();
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let chosen = chosen.await;
            let _ = this.update_in(cx, |this, window, cx| match chosen {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.into_iter().next() {
                        this.open(path, window, cx);
                    }
                }
                Ok(Ok(None)) => {}
                // Some Linux desktops have no window for this.
                _ => {
                    this.error = Some(t(Text::ImportDrag));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn open(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy {
            return;
        }
        self.path = path;
        self.forget_password(window, cx);
        self.read(None, window, cx);
    }

    fn try_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let password = Secret::new(self.password.read(cx).value().to_string());
        if password.is_empty() || self.is_busy {
            return self.password.update(cx, |it, cx| it.focus(window, cx));
        }
        self.read(Some(password), window, cx);
    }

    fn read(&mut self, password: Option<Secret>, window: &mut Window, cx: &mut Context<Self>) {
        self.is_busy = true;
        self.error = None;
        self.has_password = password.is_some();
        cx.notify();
        let path = self.path.clone();
        let services = self.services.clone();
        let answer = services.call(ReadImport { path, password });
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let shown = this.update_in(cx, |this, window, cx| {
                this.is_busy = false;
                match answer {
                    Ok(found) => {
                        this.forget_password(window, cx);
                        this.step = Step::Preview(found);
                    }
                    Err(
                        error
                        @ (ServiceError::FilePasswordNeeded | ServiceError::WrongFilePassword),
                    ) => {
                        this.forget_password(window, cx);
                        this.step = Step::Password;
                        this.error =
                            (error == ServiceError::WrongFilePassword).then(|| error_text(error));
                        this.password.update(cx, |it, cx| it.focus(window, cx));
                    }
                    Err(error) => {
                        this.step = Step::Choose;
                        this.error = Some(error_text(error));
                    }
                }
                cx.notify();
            });
            if shown.is_err() {
                drop(services.call(CancelImport));
            }
        })
        .detach();
    }

    pub fn import(&mut self, cx: &mut Context<Self>) {
        if self.is_busy {
            return;
        }
        self.is_busy = true;
        self.error = None;
        cx.notify();
        let answer = self.services.call(Import);
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| {
                this.is_busy = false;
                match answer {
                    Ok(count) => this.step = Step::Done(count, !this.has_password),
                    Err(error) => {
                        this.step = Step::Choose;
                        this.error = Some(error_text(error));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.background_spawn(self.services.call(CancelImport))
            .detach();
        self.step = Step::Choose;
        self.error = None;
        self.forget_password(window, cx);
        cx.notify();
    }

    fn delete(&mut self, count: usize, cx: &mut Context<Self>) {
        let answer = self.services.call(DeleteFile(self.path.clone()));
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| {
                match answer {
                    Ok(()) => this.step = Step::Deleted(count),
                    Err(error) => this.error = Some(error_text(error)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    #[cfg(test)]
    pub const fn found(&self) -> Option<&Found> {
        match &self.step {
            Step::Preview(found) => Some(found),
            _ => None,
        }
    }

    fn chooser(&self, cx: &Context<Self>) -> AnyElement {
        let label = t(Text::ImportChoose);
        let button = Button::new("choose-file", label, ButtonKind::Secondary)
            .disabled(self.is_busy)
            .on_click(cx.listener(|this, _, window, cx| this.choose(window, cx)));
        div().flex().child(button).into_any_element()
    }

    fn canceller(&self, cx: &Context<Self>) -> Button {
        let label = m(Message::ActionCancel);
        Button::new("cancel-import", label, ButtonKind::Quiet)
            .disabled(self.is_busy)
            .on_click(cx.listener(|this, _, window, cx| this.cancel(window, cx)))
    }

    fn preview(&self, found: &Found, cx: &Context<Self>) -> Vec<AnyElement> {
        let color = palette(cx).text_muted;
        let row = |label: SharedString, count: usize, is_new: bool| {
            div()
                .flex()
                .justify_between()
                .gap(u(space::X3))
                .typeset(&typography::BODY)
                .when(!is_new, |this| this.text_color(color))
                .child(label)
                .child(count.to_string())
        };
        let kinds = found.kinds.iter();
        let rows = div()
            .id("found")
            .role(Role::Group)
            .flex()
            .flex_col()
            .gap(u(space::X1))
            .children(kinds.map(|(kind, count)| row(kind_name(kind), *count, true)))
            .when(found.known > 0, |this| {
                this.child(row(t(Text::ImportKnown), found.known, false))
            })
            .when(!found.lost.is_empty(), |this| {
                let names = found.lost.iter().map(String::as_str);
                let names: Vec<_> = names.filter(|it| !it.is_empty()).collect();
                this.child(row(t(Text::ImportLost), found.lost.len(), false))
                    .child(
                        div()
                            .typeset(&typography::CAPTION)
                            .text_color(color)
                            .child(names.join(", ")),
                    )
            })
            .into_any_element();
        if found.kinds.is_empty() {
            let nothing = div().child(t(Text::ImportNothing)).into_any_element();
            let shown = if found.lost.is_empty() { nothing } else { rows };
            return vec![shown, self.chooser(cx)];
        }
        let button = Button::new("import", t(Text::ImportAction), ButtonKind::Primary)
            .disabled(self.is_busy)
            .on_click(cx.listener(|this, _, _, cx| this.import(cx)));
        let buttons = div()
            .flex()
            .flex_wrap()
            .gap(u(space::X2))
            .child(button)
            .child(self.canceller(cx));
        vec![rows, buttons.into_any_element()]
    }

    fn body(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        match &self.step {
            Step::Choose => vec![
                div()
                    .typeset(&typography::CAPTION)
                    .text_color(palette(cx).text_muted)
                    .child(t(Text::ImportSources))
                    .into_any_element(),
                self.chooser(cx),
            ],
            Step::Password => {
                let is_shown = self.is_shown;
                let show = eye("show-file-password", is_shown).on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.is_shown = !is_shown;
                        this.password
                            .update(cx, |it, cx| it.set_masked(is_shown, window, cx));
                        cx.notify();
                    },
                ));
                let field = TextField::new(&self.password, t(Text::ImportPassword))
                    .disabled(self.is_busy)
                    .trailing(show);
                let label = m(Message::ActionContinue);
                let next = Button::new("open-file", label, ButtonKind::Primary)
                    .disabled(self.is_busy)
                    .on_click(cx.listener(|this, _, window, cx| this.try_password(window, cx)));
                let buttons = div()
                    .flex()
                    .flex_wrap()
                    .gap(u(space::X2))
                    .child(next)
                    .child(self.canceller(cx));
                vec![field.into_any_element(), buttons.into_any_element()]
            }
            Step::Preview(found) => self.preview(found, cx),
            Step::Done(count, is_readable) => {
                let count = *count;
                let done = div().id("imported").role(Role::Status);
                let mut body = vec![done.child(imported(count)).into_any_element()];
                if *is_readable {
                    let label = t(Text::ImportDelete);
                    let delete = Button::new("delete-file", label, ButtonKind::Danger)
                        .on_click(cx.listener(move |this, _, _, cx| this.delete(count, cx)));
                    body.push(div().child(t(Text::ImportLeft)).into_any_element());
                    body.push(div().flex().child(delete).into_any_element());
                } else {
                    body.push(self.chooser(cx));
                }
                body
            }
            Step::Deleted(count) => vec![
                div().child(imported(*count)).into_any_element(),
                div().child(t(Text::ImportDeleted)).into_any_element(),
                self.chooser(cx),
            ],
        }
    }
}

impl Render for ImportCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = t(Text::ImportTitle);
        card(cx)
            .id("import-card")
            .role(Role::Group)
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                if let Some(path) = paths.paths().first() {
                    this.open(path.clone(), window, cx);
                }
            }))
            .child(heading("import-title", "action.import", title, None, cx))
            .children(self.body(cx))
            .children(self.error.clone().map(|it| notice("import-error", it, cx)))
    }
}
