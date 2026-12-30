//! The app with the keyboard only, against a real server. Without `ORIEL_SERVER_BIN`, that does
//! nothing. What agents want needs no server.

#![allow(clippy::unwrap_used)]

#[path = "../../../oriel-services/tests/support/mod.rs"]
mod support;

mod agent_approval;
mod agents;
mod passkey;

use std::sync::Arc;
use std::time::Duration;

use oriel_services::Service;
use oriel_services::bridge::ServiceRuntime;
use oriel_ui::gpui::{TestAppContext, VisualTestContext};
use support::finger::Finger;
use support::{OtherDevice, PASSWORD, Server, id};

use super::*;
use crate::views::nav::Place;

/// Lets the services work until it is so.
#[track_caller]
fn wait(cx: &mut VisualTestContext, mut is_so: impl FnMut(&mut VisualTestContext) -> bool) {
    for _ in 0..1200 {
        cx.run_until_parked();
        if is_so(cx) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("nothing happened");
}

fn vault(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<Entity<Workspace>> {
    shell.read_with(cx, |it, _| match &it.screen {
        Screen::Vault(vault) => Some(vault.clone()),
        _ => None,
    })
}
fn is_locked(shell: &Entity<Shell>, cx: &VisualTestContext) -> bool {
    shell.read_with(cx, |it, _| matches!(it.screen, Screen::Door(_)))
}

fn secondary(key: &str) -> String {
    format!(
        "{}-{key}",
        if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "ctrl"
        }
    )
}

#[test]
fn from_a_new_account_to_a_locked_vault() {
    let Some(server) = Server::start() else {
        return;
    };
    let folder = tempfile::tempdir().unwrap();
    let finger = Arc::new(Finger::default());
    let runtime =
        ServiceRuntime::start(|events| Service::new(folder.path(), finger.clone(), events))
            .unwrap();
    let services = runtime.handle();

    let mut cx = TestAppContext::single();
    cx.update(oriel_ui::init);
    let (shell, cx) = cx.add_window_view(|window, cx| Shell::new(Ok(services), window, cx));
    wait(cx, |cx| is_locked(&shell, cx));

    let door = shell.read_with(cx, |it, _| match &it.screen {
        Screen::Door(door) => door.clone(),
        _ => unreachable!(),
    });
    door.update_in(cx, |it, window, cx| it.go_register(window, cx));
    drop(door);
    for text in [&server.url(), "jane@example.com", PASSWORD, PASSWORD] {
        cx.simulate_input(text);
        cx.simulate_keystrokes("enter");
    }
    wait(cx, |cx| vault(&shell, cx).is_some());

    // Another device adds something.
    let other = OtherDevice::sign_in(&server);
    for name in ["Harbor Books", "City Library"] {
        let item = serde_json::json!({
            "schema_version": 1, "item_version": 1, "created_at": 1, "updated_at": 1, "name": name,
            "data": { "login": { "username": "jane", "password": "p" } },
        });
        other.put_item(&id(), 0, &item);
    }
    let watch = shell.read_with(cx, |it, _| it.shared.clone().unwrap().watch);
    watch.update(cx, |it, cx| it.sync(cx));
    let names = |cx: &VisualTestContext| {
        let vault = vault(&shell, cx);
        vault.map_or_else(Vec::new, |it| it.read_with(cx, |it, _| it.shown()))
    };
    wait(cx, |cx| names(cx) == ["City Library", "Harbor Books"]);
    cx.simulate_input("harbr");
    assert_eq!(names(cx), ["Harbor Books"]);
    cx.simulate_keystrokes("escape");
    assert_eq!(names(cx).len(), 2);

    // A search finds everything, also from a place that does not have it.
    let open = vault(&shell, cx).unwrap();
    open.update_in(cx, |it, window, cx| it.go(Place::Favorites, window, cx));
    drop(open);
    assert!(names(cx).is_empty());
    cx.simulate_keystrokes(&secondary("f"));
    cx.simulate_input("libr");
    assert_eq!(names(cx), ["City Library"]);

    // The user adds something, in the place of the logins.
    let open = vault(&shell, cx).unwrap();
    let logins = Place::Kind(oriel_services::ItemKind::Login);
    open.update_in(cx, |it, window, cx| it.go(logins, window, cx));
    cx.simulate_keystrokes(&secondary("n"));
    let has_form = |cx: &VisualTestContext| open.read_with(cx, |it, _| it.has_form());
    assert!(has_form(cx));
    cx.simulate_keystrokes(&secondary("s"));
    cx.run_until_parked();
    assert!(has_form(cx), "it needs a name");
    cx.simulate_input("Bakery");
    // What the generator shows is what is saved.
    let form = open.read_with(cx, |it, _| it.form()).unwrap();
    form.update_in(cx, |it, window, cx| it.toggle_generator(window, cx));
    drop(form);
    cx.simulate_keystrokes(&secondary("s"));
    wait(cx, |cx| !has_form(cx) && names(cx).len() == 3);
    let is_loaded = |cx: &VisualTestContext| {
        open.read_with(cx, |it, cx| {
            it.selected().is_some_and(|it| it.read(cx).is_loaded())
        })
    };
    wait(cx, |cx| is_loaded(cx));

    let password = |cx: &mut VisualTestContext| {
        let id = open.read_with(cx, |it, cx| it.selected().unwrap().read(cx).id().to_owned());
        let draft = runtime
            .handle()
            .call(oriel_services::requests::GetDraft(id));
        cx.executor().allow_parking();
        let mut draft = cx.foreground_executor().block_test(draft).unwrap();
        draft.text("password").as_str().to_owned()
    };
    assert_eq!(password(cx).len(), 20);

    // Changes are not lost by accident.
    cx.simulate_keystrokes(&secondary("e"));
    wait(cx, |cx| has_form(cx));
    // A password that is there stays until the user takes the new one.
    let form = open.read_with(cx, |it, _| it.form()).unwrap();
    form.update_in(cx, |it, window, cx| it.toggle_generator(window, cx));
    form.update(cx, |it, cx| assert!(!it.is_changed(cx)));
    form.update_in(cx, |it, window, cx| it.use_generated(window, cx));
    form.update(cx, |it, cx| assert!(it.is_changed(cx)));
    drop(form);
    cx.simulate_input(" of Jane");
    cx.simulate_keystrokes("escape");
    assert!(has_form(cx));
    cx.simulate_keystrokes("enter");
    wait(cx, |cx| {
        !has_form(cx) && names(cx) == ["Bakery of Jane", "City Library", "Harbor Books"]
    });
    wait(cx, |cx| is_loaded(cx));
    // Without changes, nobody is asked.
    cx.simulate_keystrokes(&secondary("e"));
    wait(cx, |cx| has_form(cx));
    cx.simulate_keystrokes("escape");
    assert!(!has_form(cx));

    let detail = open.read_with(cx, |it, _| it.selected()).unwrap();
    detail.update(cx, |it, cx| it.move_item(cx));
    drop(detail);
    wait(cx, |cx| names(cx) == ["City Library", "Harbor Books"]);
    drop(open);

    // Nothing of the vault is left in the interface.
    let weak = vault(&shell, cx).unwrap().downgrade();
    cx.simulate_keystrokes(&secondary("l"));
    wait(cx, |cx| is_locked(&shell, cx));
    assert!(weak.upgrade().is_none());

    cx.simulate_input("wrong");
    cx.simulate_keystrokes("enter");
    std::thread::sleep(Duration::from_secs(3));
    cx.run_until_parked();
    assert!(is_locked(&shell, cx));
    cx.simulate_input(PASSWORD);
    cx.simulate_keystrokes("enter");
    wait(cx, |cx| vault(&shell, cx).is_some());

    // Also when the user has gone.
    watch.update(cx, |it, cx| {
        it.last_seen_long_ago();
        it.check(Duration::ZERO, false, cx);
    });
    wait(cx, |cx| is_locked(&shell, cx));

    // The offer leads to the settings, because the user has to know something first.
    cx.simulate_input(PASSWORD);
    cx.simulate_keystrokes("enter");
    wait(cx, |cx| {
        vault(&shell, cx).is_some_and(|it| it.read_with(cx, |it, _| it.is_offering()))
    });
    let open = vault(&shell, cx).unwrap();
    open.update_in(cx, |it, window, cx| it.accept_offer(window, cx));
    let settings = open.read_with(cx, |it, _| it.settings()).unwrap();
    assert_eq!(finger.count(), 0);
    settings.update_in(cx, |it, window, cx| it.turn_on(window, cx));
    wait(cx, |_| finger.count() == 1);
    wait(cx, |cx| !open.read_with(cx, |it, _| it.is_offering()));
    drop((open, settings));

    // The passwords from somewhere else.
    let open = vault(&shell, cx).unwrap();
    let before = open.read_with(cx, |it, _| it.settings()).unwrap();
    let import = before.read_with(cx, |it, _| it.import().clone());
    let file = folder.path().join("export.csv");
    std::fs::write(&file, "url,username,password\nhttps://zoo.example,jane,x\n").unwrap();
    import.update_in(cx, |it, window, cx| it.open(file, window, cx));
    wait(cx, |cx| import.read_with(cx, |it, _| it.found().is_some()));
    import.update(cx, |it, cx| it.import(cx));
    open.update_in(cx, |it, window, cx| it.go(Place::All, window, cx));
    wait(cx, |cx| names(cx).contains(&"zoo.example".to_owned()));
    drop((before, import));

    // Many items at once, found with two searches.
    let tags = |cx: &VisualTestContext| open.read_with(cx, |it, _| it.tags());
    for word in ["zoo", "library"] {
        cx.simulate_keystrokes(&secondary("f"));
        cx.simulate_input(word);
        assert_eq!(names(cx).len(), 1);
        open.update_in(cx, |it, window, cx| it.pick_all(window, cx));
        // Clears the search and keeps what is picked.
        cx.simulate_keystrokes("escape");
        assert!(names(cx).len() > 1);
    }
    let picking = open.read_with(cx, |it, _| it.picking()).unwrap();
    picking.update(cx, |it, cx| it.want_tag("fun", cx));
    drop(picking);
    cx.simulate_keystrokes(&secondary("s"));
    wait(cx, |cx| tags(cx) == [("fun".to_owned(), 2)]);
    assert!(open.read_with(cx, |it, _| it.picking()).is_none());

    open.update_in(cx, |it, window, cx| it.go(Place::Organize, window, cx));
    let organizer = open.read_with(cx, |it, _| it.organizer()).unwrap();
    organizer.update_in(cx, |it, window, cx| {
        it.rename_tag_to("fun", "Free time", window, cx);
    });
    drop(organizer);
    wait(cx, |cx| tags(cx) == [("Free time".to_owned(), 2)]);
    // Back to the items, and nothing is picked any more.
    cx.simulate_keystrokes("escape");
    assert!(open.read_with(cx, |it, _| it.organizer()).is_none());
    // Dropping items on a tag is the same as choosing it.
    let ids = open.read_with(cx, |it, _| it.shown_ids());
    let tag = Place::Tag("Free time".to_owned());
    let all = ids.len();
    open.update_in(cx, |it, window, cx| it.drop_on(tag, ids, window, cx));
    wait(cx, |cx| tags(cx) == [("Free time".to_owned(), all)]);
    drop(open);

    cx.simulate_keystrokes(&secondary("l"));
    wait(cx, |cx| is_locked(&shell, cx));
    // Nobody is asked right after locking.
    assert!(is_locked(&shell, cx));
    let door = shell.read_with(cx, |it, _| match &it.screen {
        Screen::Door(door) => door.clone(),
        _ => unreachable!(),
    });
    door.update_in(cx, |it, window, cx| it.touch(window, cx));
    drop(door);
    wait(cx, |cx| vault(&shell, cx).is_some());
}
