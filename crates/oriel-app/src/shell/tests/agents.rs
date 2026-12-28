//! The page about agents.

use oriel_services::agents::{
    Access, AgentAct, AgentCall, AgentFilter, CallResult, Lasts, Refused,
};
use oriel_services::requests::{GetAgents, Lock};

use super::agent_approval::{App, RUN};
use super::support::local::machine;
use super::*;
use crate::views::agents::{AgentsPage, describe};

/// Goes there with the rail.
fn open(app: &App, cx: &mut VisualTestContext) -> Entity<AgentsPage> {
    let vault = vault(&app.shell, cx).unwrap();
    vault.update_in(cx, |it, window, cx| it.go(Place::Agents, window, cx));
    vault.read_with(cx, |it, _| it.agents()).unwrap()
}

/// Lets the user approve one login for reading.
fn approve(app: &App, handle: &str, lasts: Lasts, cx: &mut VisualTestContext) {
    let asking = app.ask(&[handle], Access::Read);
    let approval = app.approval(cx);
    approval.update(cx, |it, cx| it.choose_lasts(lasts, cx));
    cx.simulate_input(PASSWORD);
    cx.simulate_keystrokes("enter");
    wait(cx, |cx| !app.is_asked(cx));
    asking.join().unwrap().unwrap();
}

fn request(app: &App, handle: &str, path: &str) {
    let call = AgentCall {
        machine_id: "machine-1",
        handle: Some(handle),
        method: "GET",
        host: "api.github.com",
        path,
        result: CallResult::Answered(200),
        removed: 1,
    };
    app.desk.agents().record(&machine(), &call);
}

fn can_use(app: &App, handle: &str) -> Result<(), Refused> {
    let agents = app.desk.agents();
    let lease = agents.authorize(
        "machine-1",
        RUN,
        handle,
        "api.github.com",
        443,
        Access::Read,
    );
    lease.map(drop)
}

#[test]
fn the_user_shares_logins_and_takes_them_back() {
    let mut cx = TestAppContext::single();
    let (app, cx) = App::start(&mut cx);
    let (github, _) = app.share("GitHub", "api.github.com", false);
    for at in 0..12 {
        let login = support::local::login(&format!("Shop {at:02}"), "shop.example", false);
        let save = oriel_services::requests::Save(login);
        app.services.call_blocking(save).unwrap();
    }
    let page = open(&app, cx);
    let names = |cx: &VisualTestContext| {
        page.read_with(cx, |it, cx| {
            let names = it.choices(cx).into_iter().map(|it| it.name.clone());
            names.collect::<Vec<_>>()
        })
    };
    wait(cx, |cx| names(cx).len() == 8);
    // The shared ones come first.
    assert_eq!(names(cx)[..2], ["GitHub", "Shop 00"]);
    let query = page.read_with(cx, |it, _| it.query().clone());
    query.update_in(cx, |it, window, cx| it.set_value("shop 1", window, cx));
    cx.run_until_parked();
    assert_eq!(names(cx), ["Shop 10", "Shop 11"]);

    page.update(cx, |it, cx| it.share(github.clone(), false, cx));
    let shared = || app.services.call_blocking(GetAgents).unwrap().shared.len();
    wait(cx, |_| shared() == 0);
    page.update(cx, |it, cx| it.share(github.clone(), true, cx));
    wait(cx, |_| shared() == 1);
}

#[test]
fn a_machine_can_be_added_without_the_server() {
    let mut cx = TestAppContext::single();
    let (app, cx) = App::start(&mut cx);
    let page = open(&app, cx);
    cx.run_until_parked();
    let click = |id: &'static str, cx: &mut VisualTestContext| {
        wait(cx, |cx| cx.debug_bounds(id).is_some());
        let at = cx.debug_bounds(id).unwrap().center();
        cx.simulate_click(at, Default::default());
    };
    click("add-machine", cx);
    // Nobody has signed in to the server, so there is only what works on this computer.
    wait(cx, |cx| cx.debug_bounds("copy-command").is_some());
    let command = page.read_with(cx, |it, cx| it.command(cx));
    assert_eq!(command, "oriel link");
    click("cancel-machine", cx);
    wait(cx, |cx| cx.debug_bounds("add-machine").is_some());
    let state = app.services.call_blocking(GetAgents).unwrap();
    assert_eq!(state.pairing, None);
}

#[test]
fn stopping_agents_takes_one_click() {
    let mut cx = TestAppContext::single();
    let (app, cx) = App::start(&mut cx);
    let (_, github) = app.share("GitHub", "api.github.com", false);
    approve(&app, &github, Lasts::Always, cx);
    assert_eq!(can_use(&app, &github), Ok(()));
    let page = open(&app, cx);
    cx.run_until_parked();
    let stop = cx.debug_bounds("stop-agents").unwrap();
    cx.simulate_click(stop.center(), Default::default());
    wait(cx, |_| can_use(&app, &github) == Err(Refused::Stopped));
    wait(cx, |cx| cx.debug_bounds("resume-agents").is_some());
    assert_eq!(app.approvals(), 0);
    page.update(cx, |it, cx| it.resume(cx));
    // Nothing comes back by itself.
    wait(cx, |_| can_use(&app, &github) == Err(Refused::NotApproved));
}

#[test]
fn one_approval_ends_and_the_others_go_on() {
    let mut cx = TestAppContext::single();
    let (app, cx) = App::start(&mut cx);
    let (_, github) = app.share("GitHub", "api.github.com", false);
    let (_, other) = app.share("Other", "api.github.com", false);
    approve(&app, &github, Lasts::Today, cx);
    approve(&app, &other, Lasts::Today, cx);
    let page = open(&app, cx);
    let approvals = app.services.call_blocking(GetAgents).unwrap().approvals;
    assert_eq!(approvals[0].login.name, "GitHub");
    page.update(cx, |it, cx| it.end(approvals[0].id.clone(), cx));
    wait(cx, |_| can_use(&app, &github) == Err(Refused::NotApproved));
    assert_eq!(can_use(&app, &other), Ok(()));
}

#[test]
fn the_record_shows_what_agents_did() {
    let mut cx = TestAppContext::single();
    let (app, cx) = App::start(&mut cx);
    let (_, github) = app.share("GitHub", "api.github.com", false);
    let (other_id, other) = app.share("Other", "api.github.com", false);
    approve(&app, &github, Lasts::Today, cx);
    request(&app, &github, "/repos/jane/app/issues?token=hush");
    let page = open(&app, cx);
    let count = |cx: &VisualTestContext| page.read_with(cx, |it, _| it.entries().len());
    wait(cx, |cx| count(cx) == 2);
    // Something new comes by itself.
    request(&app, &other, "/user");
    wait(cx, |cx| {
        cx.executor().advance_clock(Duration::from_secs(1));
        count(cx) == 3
    });
    let texts: Vec<_> = page.read_with(cx, |it, _| {
        let texts = it.entries().iter().map(|it| describe(it).0.to_string());
        texts.collect()
    });
    assert_eq!(
        texts,
        [
            "GET api.github.com/user",
            "GET api.github.com/repos/jane/app/issues",
            "Approved: Read, Today",
        ]
    );
    let filter = AgentFilter {
        item_id: Some(other_id),
        ..AgentFilter::default()
    };
    page.update(cx, |it, cx| it.filter(filter, cx));
    wait(cx, |cx| count(cx) == 1);
}

#[test]
fn agents_can_be_stopped_without_the_password() {
    let mut cx = TestAppContext::single();
    let (app, cx) = App::start(&mut cx);
    let (_, github) = app.share("GitHub", "api.github.com", false);
    let stop = |cx: &mut VisualTestContext| cx.debug_bounds("stop-agents");
    app.services.call_blocking(Lock(LockReason::Idle)).unwrap();
    wait(cx, |cx| is_locked(&app.shell, cx));
    // Nothing goes on, so there is nothing to stop.
    assert!(stop(cx).is_none());
    app.unlock();
    wait(cx, |cx| vault(&app.shell, cx).is_some());
    approve(&app, &github, Lasts::Today, cx);
    app.services.call_blocking(Lock(LockReason::Idle)).unwrap();
    wait(cx, |cx| is_locked(&app.shell, cx) && stop(cx).is_some());
    assert_eq!(can_use(&app, &github), Ok(()));
    let at = stop(cx).unwrap().center();
    cx.simulate_click(at, Default::default());
    wait(cx, |_| can_use(&app, &github) == Err(Refused::Stopped));
}

#[test]
fn sleep_ends_what_outlasts_the_vault() {
    let mut cx = TestAppContext::single();
    let (app, cx) = App::start(&mut cx);
    let (_, github) = app.share("GitHub", "api.github.com", false);
    approve(&app, &github, Lasts::Today, cx);
    let watch = app
        .shell
        .read_with(cx, |it, _| it.shared.clone().unwrap().watch);
    watch.update(cx, |it, cx| {
        it.last_seen_long_ago();
        it.check(Duration::ZERO, false, cx);
    });
    wait(cx, |cx| is_locked(&app.shell, cx));
    assert_eq!(can_use(&app, &github), Ok(()));
    watch.update(cx, |it, cx| it.check(Duration::from_secs(3600), false, cx));
    wait(cx, |_| can_use(&app, &github) == Err(Refused::Locked));
}

#[test]
fn the_app_has_no_agents_without_anybody_to_serve_them() {
    let folder = tempfile::tempdir().unwrap();
    support::local::sign_in(folder.path());
    let finger = Arc::new(Finger::default());
    let runtime =
        ServiceRuntime::start(|events| Service::new(folder.path(), finger, events)).unwrap();
    let state = runtime.handle().call_blocking(GetAgents).unwrap();
    assert!(!state.is_available);
}

#[test]
fn every_act_of_agents_has_a_text() {
    let entry = |what| oriel_services::agents::AgentEntry {
        at: 0,
        machine: None,
        login: None,
        what,
    };
    for act in [
        AgentAct::Denied,
        AgentAct::Ended,
        AgentAct::Stopped,
        AgentAct::CutOff,
    ] {
        let (text, result) = describe(&entry(act));
        assert!(!text.contains("agents."), "{text}");
        assert!(result.is_none());
    }
}
