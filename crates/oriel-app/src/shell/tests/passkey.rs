//! The system wants a passkey, and the user answers.

use std::thread::JoinHandle;

use oriel_platform::{PasskeyDesk, Refusal, Signed};
use oriel_services::bridge::ServiceHandle;
use oriel_services::requests::{GetIndex, Lock, Save, Unlock};
use oriel_services::{Event, Secret};

use super::support::local::{login, sign_in};
use super::support::system::{System, new_passkey, sign_in_with};
use super::*;

const SITE: &str = "github.com";

struct App {
    services: ServiceHandle<Service, Event>,
    system: Arc<System>,
    shell: Entity<Shell>,
    _runtime: ServiceRuntime<Service, Event>,
    _folder: tempfile::TempDir,
}

impl App {
    fn start(cx: &mut TestAppContext) -> (Self, &mut VisualTestContext) {
        let folder = tempfile::tempdir().unwrap();
        sign_in(folder.path());
        let system = Arc::new(System::default());
        let runtime = ServiceRuntime::start(|events| {
            let service = Service::new(folder.path(), Arc::new(Finger::default()), events)?;
            Ok(service.with_passkeys(system.clone()))
        })
        .unwrap();
        let services = runtime.handle();
        cx.update(oriel_ui::init);
        cx.update(|cx| cx.set_reduce_motion(true));
        let ours = services.clone();
        let (shell, cx) = cx.add_window_view(|window, cx| Shell::new(Ok(ours), window, cx));
        let app = Self {
            services,
            system,
            shell,
            _runtime: runtime,
            _folder: folder,
        };
        app.unlock();
        wait(cx, |cx| vault(&app.shell, cx).is_some());
        (app, cx)
    }

    fn unlock(&self) {
        let password = Secret::new(PASSWORD.to_owned());
        self.services.call_blocking(Unlock { password }).unwrap();
    }
    fn desk(&self) -> Arc<dyn PasskeyDesk> {
        self.system.desk()
    }
    fn create(&self) -> JoinHandle<Result<Vec<u8>, Refusal>> {
        let (desk, check) = (self.desk(), self.system.check.clone());
        std::thread::spawn(move || desk.create(1, new_passkey(SITE), check))
    }
    fn sign_in(&self) -> JoinHandle<Result<Signed, Refusal>> {
        let (desk, check) = (self.desk(), self.system.check.clone());
        std::thread::spawn(move || desk.sign_in(2, sign_in_with(SITE), check))
    }
    fn is_asked(&self, cx: &VisualTestContext) -> bool {
        self.shell.read_with(cx, |it, _| it.passkey.is_some())
    }
    fn prompt(&self, cx: &mut VisualTestContext) -> Entity<PasskeyPrompt> {
        wait(cx, |cx| self.is_asked(cx));
        let prompt = self.shell.read_with(cx, |it, _| it.passkey.clone());
        prompt.unwrap()
    }
}

#[test]
fn enter_saves_it_where_it_belongs() {
    let mut cx = TestAppContext::single();
    let (app, cx) = App::start(&mut cx);
    let save = Save(login("GitHub", SITE, false));
    let item_id = app.services.call_blocking(save).unwrap();
    let created = app.create();
    let prompt = app.prompt(cx);
    let (choices, wants_password, _) = prompt.read_with(cx, |it, _| it.says());
    assert_eq!(choices, ["GitHub · jane", "New login"]);
    assert!(!wants_password);
    cx.simulate_keystrokes("enter");
    wait(cx, |cx| !app.is_asked(cx));
    created.join().unwrap().unwrap();
    let index = app.services.call_blocking(GetIndex).unwrap();
    assert_eq!(index.items.len(), 1);
    assert!(index.items[0].id == item_id && index.items[0].has_passkey);
}

#[test]
fn escape_and_the_lock_refuse_it() {
    let mut cx = TestAppContext::single();
    let (app, cx) = App::start(&mut cx);
    let created = app.create();
    app.prompt(cx);
    cx.simulate_keystrokes("escape");
    wait(cx, |cx| !app.is_asked(cx));
    assert_eq!(created.join().unwrap(), Err(Refusal::Cancelled));

    let created = app.create();
    app.prompt(cx);
    app.services.call_blocking(Lock(LockReason::User)).unwrap();
    wait(cx, |cx| is_locked(&app.shell, cx));
    assert!(!app.is_asked(cx));
    assert_eq!(created.join().unwrap(), Err(Refusal::Cancelled));
}

#[test]
fn the_password_counts_when_the_system_cannot_tell_who_it_is() {
    let mut cx = TestAppContext::single();
    let (app, cx) = App::start(&mut cx);
    let created = app.create();
    app.prompt(cx);
    cx.simulate_keystrokes("enter");
    wait(cx, |_| created.is_finished());
    created.join().unwrap().unwrap();
    wait(cx, |cx| !app.is_asked(cx));

    *app.system.check.fails.lock().unwrap() = Some(Refusal::Failed);
    let signed = app.sign_in();
    let prompt = app.prompt(cx);
    assert!(prompt.read_with(cx, |it, _| it.says().1));
    cx.simulate_input("wrong");
    cx.simulate_keystrokes("enter");
    wait(cx, |cx| prompt.read_with(cx, |it, _| it.says().2.is_some()));
    cx.simulate_input(PASSWORD);
    cx.simulate_keystrokes("enter");
    wait(cx, |_| signed.is_finished());
    signed.join().unwrap().unwrap();
    wait(cx, |cx| !app.is_asked(cx));
}

#[test]
fn the_door_says_what_it_is_for() {
    let mut cx = TestAppContext::single();
    let (app, cx) = App::start(&mut cx);
    app.services.call_blocking(Lock(LockReason::User)).unwrap();
    wait(cx, |cx| is_locked(&app.shell, cx));
    let created = app.create();
    let says = |cx: &VisualTestContext| {
        app.shell.read_with(cx, |it, cx| match &it.screen {
            Screen::Door(door) => door.read(cx).passkey().cloned(),
            _ => None,
        })
    };
    wait(cx, |cx| says(cx).is_some());
    assert_eq!(says(cx).unwrap(), "Save a passkey for github.com?");
    app.unlock();
    app.prompt(cx);
    cx.simulate_keystrokes("enter");
    wait(cx, |cx| !app.is_asked(cx));
    created.join().unwrap().unwrap();
    // Opening the vault has shown who it is.
    assert!(app.system.check.asked.lock().unwrap().is_empty());
}
