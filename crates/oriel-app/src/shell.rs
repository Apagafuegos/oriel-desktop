//! The window: shows the door or the vault, and locks when nobody is there.

use std::time::{Duration, Instant, SystemTime};

use oriel_services::requests::{GetState, Lock, Sync};
use oriel_services::{AccountState, Event, LockReason};
use oriel_ui::gpui::prelude::*;
use oriel_ui::gpui::{AnyElement, Context, Entity, SharedString, Window, div};
use oriel_ui::keymap::{LockVault, bind_keys};
use oriel_ui::motion::{self, Film};
use oriel_ui::{Appearance, Typeset, palette, set_appearance, space, typography, u};

use crate::Services;
use crate::copying::Copying;
use crate::texts::{Text, error_text, t};
use crate::views::door::{Door, Start};
use crate::views::window::{closing, opening};
use crate::views::workspace::{SignInAgain, Workspace};

const LOCK_AFTER: Duration = Duration::from_secs(15 * 60);
const TICK: Duration = Duration::from_secs(5);
/// How often the vault asks the server for changes.
const SYNC_EVERY: Duration = Duration::from_secs(60);

enum Screen {
    /// For the moment until the services have answered.
    Empty,
    Broken(SharedString),
    Door(Entity<Door>),
    Vault(Entity<Workspace>),
}

pub struct Shell {
    services: Option<Services>,
    copying: Option<Entity<Copying>>,
    screen: Screen,
    /// The app was just started, so the user is there.
    is_new: bool,
    /// When the user last did something here.
    active_at: Instant,
    /// The window that opens into the vault, or closes over it.
    film: Option<Film>,
}

impl Shell {
    pub fn new(
        services: Result<Services, SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        bind_keys(cx);
        cx.observe_window_appearance(window, |_, _, cx| set_appearance(Appearance::System, cx))
            .detach();
        let services = match services {
            Ok(services) => services,
            Err(problem) => {
                return Self {
                    services: None,
                    copying: None,
                    is_new: false,
                    screen: Screen::Broken(problem),
                    active_at: Instant::now(),
                    film: None,
                };
            }
        };
        let copying = cx.new(|cx| Copying::new(services.clone(), cx));
        let mut events = services.events();
        cx.spawn_in(window, async move |this, cx| {
            while let Some(event) = events.next().await {
                let heard = this.update_in(cx, |this, window, cx| this.hear(event, window, cx));
                if heard.is_err() {
                    return;
                }
            }
        })
        .detach();
        cx.observe_keystrokes(|this, _, _, _| this.active_at = Instant::now())
            .detach();
        let mut this = Self {
            services: Some(services),
            copying: Some(copying),
            screen: Screen::Empty,
            is_new: true,
            active_at: Instant::now(),
            film: None,
        };
        this.watch(cx);
        this.show(None, window, cx);
        this
    }

    /// Locks when the user has gone, and after the computer has slept. Asks for changes meanwhile.
    fn watch(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let mut clock = SystemTime::now();
            let mut synced = Instant::now();
            loop {
                cx.background_executor().timer(TICK).await;
                let passed = clock.elapsed().unwrap_or(Duration::MAX);
                clock = SystemTime::now();
                let is_sync_due = synced.elapsed() >= SYNC_EVERY;
                let updated = this.update(cx, |this, cx| this.check(passed, is_sync_due, cx));
                if updated.is_err() {
                    return;
                }
                if is_sync_due {
                    synced = Instant::now();
                }
            }
        })
        .detach();
    }

    /// `passed` is the time since the last check, which is much longer than usual if the computer
    /// has slept.
    fn check(&mut self, passed: Duration, is_sync_due: bool, cx: &mut Context<Self>) {
        if !matches!(self.screen, Screen::Vault(_)) {
            return;
        }
        if passed > TICK * 6 {
            self.lock(LockReason::System, cx);
        } else if self.active_at.elapsed() >= LOCK_AFTER {
            self.lock(LockReason::Idle, cx);
        } else if is_sync_due {
            self.sync(cx);
        }
    }

    #[cfg(test)]
    fn last_seen_long_ago(&mut self) {
        self.active_at = self
            .active_at
            .checked_sub(LOCK_AFTER)
            .unwrap_or(self.active_at);
    }

    fn sync(&self, cx: &mut Context<Self>) {
        if let Some(services) = &self.services {
            // The events say what came of it.
            cx.background_spawn(services.call(Sync)).detach();
        }
    }

    fn lock(&mut self, reason: LockReason, cx: &mut Context<Self>) {
        if let Some(services) = &self.services {
            // Nothing of the vault stays on the screen while the services lock it.
            self.screen = Screen::Empty;
            cx.background_spawn(services.call(Lock(reason))).detach();
            cx.notify();
        }
    }

    fn hear(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            Event::Unlocked => {
                self.active_at = Instant::now();
                self.show(None, window, cx);
                self.sync(cx);
            }
            Event::Locked(_) | Event::SignedOut => {
                self.screen = Screen::Empty;
                if let Some(copying) = &self.copying {
                    copying.update(cx, |it, cx| it.clear(cx)).detach();
                }
                let why = (event == Event::SignedOut).then(|| t(Text::AccountSignedOut));
                self.show(why, window, cx);
            }
            Event::VaultChanged => {
                if let Screen::Vault(vault) = &self.screen {
                    vault.update(cx, |it, cx| it.load(window, cx));
                }
            }
            Event::Online(is_online) => {
                if let Screen::Vault(vault) = &self.screen {
                    vault.update(cx, |it, cx| it.set_online(is_online, cx));
                }
            }
        }
        cx.notify();
    }

    /// The server no longer accepts this device, although the vault is open.
    fn sign_in_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(services) = self.services.clone() else {
            return;
        };
        let state = services.call(GetState);
        cx.spawn_in(window, async move |this, cx| {
            let Ok(AccountState::Unlocked { server, email, .. }) = state.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                let start = Start::SignIn(Some((server, email)));
                let door = cx.new(|cx| Door::new(services, start, None, window, cx));
                this.screen = Screen::Door(door);
                cx.notify();
            });
        })
        .detach();
    }

    /// Shows what fits the state of the account.
    fn show(&mut self, why: Option<SharedString>, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(services), Some(copying)) = (self.services.clone(), self.copying.clone()) else {
            return;
        };
        let state = services.call(GetState);
        cx.spawn_in(window, async move |this, cx| {
            let state = state.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let start = match state {
                    Ok(AccountState::Unlocked { needs_sign_in, .. }) => {
                        this.is_new = false;
                        let vault = cx
                            .new(|cx| Workspace::new(services, copying, needs_sign_in, window, cx));
                        cx.subscribe_in(&vault, window, |this, _, _: &SignInAgain, window, cx| {
                            this.sign_in_again(window, cx);
                        })
                        .detach();
                        this.screen = Screen::Vault(vault);
                        this.film = Some(Film::new(motion::OPEN));
                        return cx.notify();
                    }
                    Ok(AccountState::Locked {
                        email,
                        retry_at,
                        shortcut,
                        ..
                    }) => Start::Unlock {
                        email,
                        retry_at,
                        shortcut,
                        asks: std::mem::take(&mut this.is_new),
                    },
                    Ok(AccountState::SignedOut(last)) => Start::SignIn(last),
                    Err(error) => {
                        this.screen = Screen::Broken(error_text(error));
                        return cx.notify();
                    }
                };
                // Only after the vault was there.
                this.film = this.film.take().map(|_| Film::new(motion::CLOSE));
                let door = cx.new(|cx| Door::new(services, start, why, window, cx));
                this.screen = Screen::Door(door);
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let it = palette(cx);
        let at = self.film.as_mut().map_or(1.0, |it| it.next(window, cx));
        let screen: AnyElement = match &self.screen {
            Screen::Empty => div().into_any_element(),
            Screen::Broken(problem) => div()
                .flex()
                .size_full()
                .items_center()
                .justify_center()
                .p(u(space::X8))
                .child(problem.clone())
                .into_any_element(),
            Screen::Door(door) => div()
                .relative()
                .size_full()
                .child(door.clone())
                .when(at < 1.0, |this| this.child(closing(at, window, cx)))
                .into_any_element(),
            Screen::Vault(vault) => opening(vault.clone(), at, window, cx),
        };
        div()
            .id("shell")
            .size_full()
            .typeset(&typography::BODY)
            .bg(it.surface_base)
            .text_color(it.text_default)
            .on_mouse_move(cx.listener(|this, _, _, _| this.active_at = Instant::now()))
            .on_scroll(cx.listener(|this, _, _, _| this.active_at = Instant::now()))
            .on_action(cx.listener(|this, _: &LockVault, _, cx| {
                if matches!(this.screen, Screen::Vault(_)) {
                    this.lock(LockReason::User, cx);
                }
            }))
            .child(screen)
    }
}

#[cfg(test)]
mod tests;
