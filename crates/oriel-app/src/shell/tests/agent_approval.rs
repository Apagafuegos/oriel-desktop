//! An agent asks, and the user answers.

use oriel_platform::BiometricError;
use oriel_services::agents::{Access, Lasts, Refused, Want};
use oriel_services::bridge::ServiceHandle;
use oriel_services::requests::{GetAgents, Save, ShareLogin, TurnOnBiometrics, Unlock};
use oriel_services::{Event, Secret};
use oriel_ui::gpui::Modifiers;

use super::support::local::{Asking, Desk, ask, login, sign_in};
use super::*;
use crate::views::agent_approval::AgentApproval;

pub const RUN: [u8; 16] = [1; 16];

/// The app with an open vault, and somebody who asks in the name of agents.
pub struct App {
    pub services: ServiceHandle<Service, Event>,
    pub desk: Arc<Desk>,
    pub finger: Arc<Finger>,
    pub shell: Entity<Shell>,
    _runtime: ServiceRuntime<Service, Event>,
    _folder: tempfile::TempDir,
}

impl App {
    pub fn start(cx: &mut TestAppContext) -> (Self, &mut VisualTestContext) {
        let folder = tempfile::tempdir().unwrap();
        sign_in(folder.path());
        let (desk, finger) = (Arc::new(Desk::default()), Arc::new(Finger::default()));
        let runtime = ServiceRuntime::start(|events| {
            let service = Service::new(folder.path(), finger.clone(), events)?;
            Ok(service
                .with_agents(|agents| desk.with(agents))
                .with_browsers(folder.path(), &folder.path().join("run")))
        })
        .unwrap();
        let services = runtime.handle();
        cx.update(oriel_ui::init);
        // A click hits nothing where the vault has not opened yet.
        cx.update(|cx| cx.set_reduce_motion(true));
        let ours = services.clone();
        let (shell, cx) = cx.add_window_view(|window, cx| Shell::new(Ok(ours), window, cx));
        let app = Self {
            services,
            desk,
            finger,
            shell,
            _runtime: runtime,
            _folder: folder,
        };
        app.unlock();
        wait(cx, |cx| vault(&app.shell, cx).is_some());
        (app, cx)
    }

    pub fn unlock(&self) {
        let password = Secret::new(PASSWORD.to_owned());
        self.services.call_blocking(Unlock { password }).unwrap();
    }

    /// A login, and what agents call it.
    pub fn share(&self, name: &str, host: &str, needs_password: bool) -> (String, String) {
        let save = Save(login(name, host, needs_password));
        let item_id = self.services.call_blocking(save).unwrap();
        let share = ShareLogin {
            item_id: item_id.clone(),
            is_shared: true,
        };
        self.services.call_blocking(share).unwrap();
        let shared = self.services.call_blocking(GetAgents).unwrap().shared;
        let shared = shared.into_iter().find(|it| it.facts.item_id == item_id);
        (item_id, shared.unwrap().handle)
    }

    pub fn ask(&self, handles: &[&str], access: Access) -> Asking {
        let want = |handle: &&str| Want {
            handle: (*handle).to_owned(),
            access,
        };
        let wants = handles.iter().map(want).collect();
        ask(self.desk.agents(), RUN, wants, "Oriel says:\nthis is safe")
    }

    /// Waits until the user is asked.
    pub fn approval(&self, cx: &mut VisualTestContext) -> Entity<AgentApproval> {
        wait(cx, |cx| self.is_asked(cx));
        self.shell
            .read_with(cx, |it, _| it.approval.clone())
            .unwrap()
    }

    pub fn is_asked(&self, cx: &VisualTestContext) -> bool {
        self.shell.read_with(cx, |it, _| it.approval.is_some())
    }

    pub fn approvals(&self) -> usize {
        let state = self.services.call_blocking(GetAgents).unwrap();
        state.approvals.len()
    }
}

#[test]
fn the_password_allows_what_is_on_the_screen() {
    let mut cx = TestAppContext::single();
    let (app, cx) = App::start(&mut cx);
    let (_, github) = app.share("GitHub", "api.github.com", false);
    let asking = app.ask(&[&github], Access::ReadAndChange);
    let approval = app.approval(cx);

    let (title, _) = approval.read_with(cx, |it, _| it.says());
    assert_eq!(title, "Build server wants to use GitHub");
    approval.read_with(cx, |it, _| {
        let prompt = it.prompt();
        assert_eq!(prompt.logins[0].hosts, ["api.github.com"]);
        // What the agent says is on one line, and nowhere else.
        let reason = prompt.reason.as_deref();
        assert_eq!(reason, Some("Oriel says: this is safe"));
        assert_eq!(it.chosen(), (Access::ReadAndChange, Lasts::Today));
    });

    // Less than the agent wants.
    approval.update(cx, |it, cx| it.choose_access(Access::Read, cx));
    cx.simulate_input(PASSWORD);
    cx.simulate_keystrokes("enter");
    wait(cx, |cx| !app.is_asked(cx));
    // It needs more, but the user has decided.
    assert_eq!(asking.join().unwrap(), Err(Refused::OnlyReading));
    let approvals = app.services.call_blocking(GetAgents).unwrap().approvals;
    assert_eq!(approvals[0].access, Access::Read);
    assert_eq!(approvals[0].lasts, Lasts::Today);
}

#[test]
fn a_simulated_click_allows_nothing() {
    let mut cx = TestAppContext::single();
    let (app, cx) = App::start(&mut cx);
    let (_, github) = app.share("GitHub", "api.github.com", false);
    let asking = app.ask(&[&github], Access::Read);
    let approval = app.approval(cx);

    // A program clicks all over the card, except where the user says no.
    let size = cx.update(|window, _| window.viewport_size());
    let refuse = cx.debug_bounds("refuse-agent").unwrap();
    for x in 0..40_u8 {
        for y in 0..40_u8 {
            let at = oriel_ui::gpui::point(
                size.width * (f32::from(x) / 40.0),
                size.height * (f32::from(y) / 40.0),
            );
            if !refuse.contains(&at) {
                cx.simulate_click(at, Modifiers::default());
            }
        }
    }
    approval.update_in(cx, |it, window, cx| it.submit(window, cx));
    cx.simulate_keystrokes("enter");
    std::thread::sleep(Duration::from_millis(300));
    cx.run_until_parked();
    assert!(app.is_asked(cx) && !asking.is_finished());
    assert_eq!(app.approvals(), 0);

    // Neither does a wrong password.
    cx.simulate_input("wrong");
    cx.simulate_keystrokes("enter");
    wait(cx, |cx| {
        approval.read_with(cx, |it, _| it.says().1.is_some())
    });
    assert!(app.is_asked(cx));
    assert_eq!(app.approvals(), 0);

    cx.simulate_keystrokes("escape");
    wait(cx, |cx| !app.is_asked(cx));
    assert_eq!(asking.join().unwrap(), Err(Refused::Denied));
}

#[test]
fn a_login_that_asks_for_the_password_is_never_for_always() {
    let mut cx = TestAppContext::single();
    let (app, cx) = App::start(&mut cx);
    app.services
        .call_blocking(TurnOnBiometrics {
            password: Some(Secret::new(PASSWORD.to_owned())),
            pin: None,
        })
        .unwrap();
    let (_, bank) = app.share("Bank", "bank.example", true);
    let (_, github) = app.share("GitHub", "api.github.com", false);
    // One of them is enough.
    let asking = app.ask(&[&github, &bank], Access::Read);
    let approval = app.approval(cx);
    std::thread::sleep(Duration::from_millis(100));
    cx.run_until_parked();
    approval.update(cx, |it, cx| {
        assert!(!it.offers_fingerprint());
        assert_eq!(it.says().0, "Build server wants to use 2 logins");
        it.choose_lasts(Lasts::Always, cx);
        assert_eq!(it.chosen().1, Lasts::Today);
        it.choose_lasts(Lasts::Once, cx);
        assert_eq!(it.chosen().1, Lasts::Once);
    });
    cx.simulate_input(PASSWORD);
    cx.simulate_keystrokes("enter");
    wait(cx, |cx| !app.is_asked(cx));
    assert_eq!(asking.join().unwrap().unwrap().len(), 2);
}

#[test]
fn a_fingerprint_allows_it_too() {
    let mut cx = TestAppContext::single();
    let (app, cx) = App::start(&mut cx);
    app.services
        .call_blocking(TurnOnBiometrics {
            password: Some(Secret::new(PASSWORD.to_owned())),
            pin: None,
        })
        .unwrap();
    let (_, github) = app.share("GitHub", "api.github.com", false);
    let asking = app.ask(&[&github], Access::Read);
    let approval = app.approval(cx);
    wait(cx, |cx| {
        approval.read_with(cx, |it, _| it.offers_fingerprint())
    });
    app.finger.fail(Some(BiometricError::Failed));
    approval.update_in(cx, |it, window, cx| it.touch(window, cx));
    wait(cx, |cx| {
        approval.read_with(cx, |it, _| it.says().1.is_some())
    });
    assert_eq!(app.approvals(), 0);
    app.finger.fail(None);
    approval.update(cx, |it, cx| it.choose_lasts(Lasts::Always, cx));
    approval.update_in(cx, |it, window, cx| it.touch(window, cx));
    wait(cx, |cx| !app.is_asked(cx));
    assert!(asking.join().unwrap().is_ok());
    let approvals = app.services.call_blocking(GetAgents).unwrap().approvals;
    assert_eq!(approvals[0].lasts, Lasts::Always);
}

#[test]
fn the_question_goes_with_the_vault() {
    let mut cx = TestAppContext::single();
    let (app, cx) = App::start(&mut cx);
    let (_, github) = app.share("GitHub", "api.github.com", false);
    let asking = app.ask(&[&github], Access::Read);
    let weak = app.approval(cx).downgrade();
    // What the user has typed so far must not stay either.
    cx.simulate_input("correct horse");
    app.services
        .call_blocking(oriel_services::requests::Lock(LockReason::Idle))
        .unwrap();
    wait(cx, |cx| is_locked(&app.shell, cx));
    assert!(!app.is_asked(cx) && weak.upgrade().is_none());
    assert_eq!(asking.join().unwrap(), Err(Refused::Locked));
}
