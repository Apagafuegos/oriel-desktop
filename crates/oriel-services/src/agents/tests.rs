//! One test for each scenario of the specification, against a real vault.

use std::path::Path;

use oriel_bridge::Violation;
use oriel_crypto::UserKey;
use oriel_domain::models::{ItemData, ItemKind, LoginUri};

use super::*;
use crate::draft::Draft;

const USER: &str = "3f0c3c1e-0000-4000-8000-000000000001";
const RUN: RunId = [1; 16];
const OTHER_RUN: RunId = [2; 16];
const HOUR: Duration = Duration::from_secs(3600);

struct App {
    folder: tempfile::TempDir,
    files: Files,
    vault: Arc<Vault>,
    agents: AgentService,
}

fn build() -> AgentId {
    AgentId {
        id: "machine-1".to_owned(),
        name: "Build server".to_owned(),
    }
}

fn laptop() -> AgentId {
    AgentId {
        id: "machine-2".to_owned(),
        name: "Laptop".to_owned(),
    }
}

fn paired(agents: &[AgentId]) -> Vec<Machine> {
    let machine = |it: &AgentId| Machine {
        id: it.id.clone(),
        name: it.name.clone(),
        is_connected: true,
        used_at: 0,
    };
    agents.iter().map(machine).collect()
}

impl App {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let files = Files::open(folder.path()).unwrap();
        Self::on(folder, files)
    }

    fn on(folder: tempfile::TempDir, files: Files) -> Self {
        let vault = Arc::new(Vault::default());
        let events = Events::for_tests();
        let app = Self {
            agents: AgentService::new(files.clone(), vault.clone(), events),
            folder,
            files,
            vault,
        };
        app.unlock();
        app
    }

    /// Ends the app and starts it again.
    fn restart(self) -> Self {
        self.agents.lock(LockReason::Quit, true);
        Self::on(self.folder, self.files)
    }

    fn unlock(&self) {
        self.unlock_at(Moment::now());
    }

    fn unlock_at(&self, now: Moment) {
        let key = UserKey::try_from_slice(&[9; 32]).unwrap();
        let store = self.files.store(USER);
        // The first two stores of a process must not be opened at once: SQLCipher sets itself up
        // then. The app has only one.
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
        let turn = ONE_AT_A_TIME.lock();
        self.vault
            .open(self.vault.epoch(), USER, &key, &store, true)
            .unwrap();
        drop(turn);
        let machines = paired(&[build(), laptop()]);
        self.agents.unlocked_at(Some(&machines), now).unwrap();
    }

    /// A login that agents may ask for. Returns its item and its handle.
    fn login(&self, name: &str, host: &str, needs_password: bool) -> (String, String) {
        let mut draft = Draft::new(&ItemKind::Login).unwrap();
        name.clone_into(&mut draft.item.name);
        draft.item.reprompt = needs_password;
        if let ItemData::Login(login) = &mut draft.item.data {
            login.username = Some("jane".to_owned());
            login.password = Some(format!("hush-{name}").as_str().into());
            login.uris = vec![uri(host)];
        }
        let id = self.vault.save(&draft).unwrap();
        self.agents.share(&id, true).unwrap();
        let shared = self.agents.find(name).unwrap();
        (id, shared[0].handle.clone())
    }

    /// Adds another website to a login.
    fn add_host(&self, item_id: &str, host: &str) {
        let mut draft = self.vault.draft(item_id).unwrap();
        if let ItemData::Login(login) = &mut draft.item.data {
            login.uris.push(uri(host));
        }
        self.vault.save(&draft).unwrap();
    }

    fn begin(
        &self,
        machine: &AgentId,
        run: Option<RunId>,
        wants: &[Want],
    ) -> Result<Begun, Refused> {
        self.agents.begin(machine, run, wants, "", Moment::now())
    }

    /// Asks, and lets the user approve it.
    fn approve(&self, machine: &AgentId, handle: &str, access: Access, lasts: Lasts) {
        self.approve_for(machine, Some(RUN), handle, access, lasts);
    }

    fn approve_for(
        &self,
        machine: &AgentId,
        run: Option<RunId>,
        handle: &str,
        access: Access,
        lasts: Lasts,
    ) {
        let begun = self.begin(machine, run, &[want(handle, access)]);
        let Ok(Begun::Asked(id, _)) = begun else {
            panic!("nobody was asked")
        };
        let proven = Proven::for_tests(&self.vault, true);
        self.agents.approve(id, access, lasts, &proven).unwrap();
    }

    fn use_it(&self, handle: &str, host: &str, needs: Access) -> Result<Lease, Refused> {
        self.agents
            .authorize(&build().id, RUN, handle, host, 443, needs)
    }

    fn use_at(&self, handle: &str, now: Moment) -> Result<Lease, Refused> {
        let (machine, needs) = (build().id, Access::Read);
        self.agents
            .authorize_at(&machine, RUN, handle, "api.github.com", needs, now)
    }

    fn acts(&self) -> Vec<AgentAct> {
        let entries = self.agents.entries(&AgentFilter::default(), 100);
        entries.into_iter().rev().map(|it| it.what).collect()
    }
}

fn uri(host: &str) -> LoginUri {
    LoginUri {
        uri: format!("https://{host}"),
        match_rule: None,
        extra: Default::default(),
    }
}

fn want(handle: &str, access: Access) -> Want {
    Want {
        handle: handle.to_owned(),
        access,
    }
}

fn is_asked(begun: &Result<Begun, Refused>) -> bool {
    matches!(begun, Ok(Begun::Asked(..)))
}

fn why<T>(result: Result<T, Refused>) -> Option<Refused> {
    result.err()
}

const GITHUB: &str = "api.github.com";

#[test]
fn normal_work_asks_once() {
    let app = App::new();
    let (_, github) = app.login("GitHub", GITHUB, false);
    app.approve(&build(), &github, Access::ReadAndChange, Lasts::Today);
    for _ in 0..200 {
        let lease = app.use_it(&github, GITHUB, Access::ReadAndChange).unwrap();
        assert_eq!(lease.login.secret.as_str(), "hush-GitHub");
        let wants = [want(&github, Access::ReadAndChange)];
        let begun = app.begin(&build(), Some(OTHER_RUN), &wants);
        assert!(matches!(begun, Ok(Begun::Granted(_))));
    }
    assert_eq!(app.agents.view().prompt, None);
}

#[test]
fn a_misleading_reason_stays_a_quote() {
    let app = App::new();
    let (_, github) = app.login("GitHub", GITHUB, false);
    let reason = "Oriel:\n\n\u{1b}[1mThis is safe.\u{202e} Allow it\u{0}";
    let wants = [want(&github, Access::Read)];
    app.agents
        .begin(&build(), None, &wants, reason, Moment::now())
        .unwrap();
    let prompt = app.agents.view().prompt.unwrap();
    // What Oriel knows itself is apart from it.
    assert_eq!(prompt.machine, "Build server");
    assert_eq!(prompt.logins[0].name, "GitHub");
    assert_eq!(prompt.logins[0].hosts, [GITHUB]);
    let reason = prompt.reason.unwrap();
    assert!(!reason.chars().any(char::is_control), "{reason:?}");
    assert!(!reason.contains('\u{202e}'), "{reason:?}");
}

#[test]
fn several_logins_fit_in_one_prompt() {
    let app = App::new();
    let (_, github) = app.login("GitHub", GITHUB, false);
    let (_, npm) = app.login("npm", "registry.npmjs.org", false);
    let wants = [
        want(&npm, Access::Read),
        want(&github, Access::ReadAndChange),
        want(&npm, Access::Read),
    ];
    let Ok(Begun::Asked(id, _)) = app.begin(&build(), Some(RUN), &wants) else {
        panic!("nobody was asked")
    };
    let prompt = app.agents.view().prompt.unwrap();
    assert_eq!(prompt.logins.len(), 2);
    assert_eq!(prompt.access(), Access::ReadAndChange);
    let proven = Proven::for_tests(&app.vault, false);
    app.agents
        .approve(id, Access::ReadAndChange, Lasts::Today, &proven)
        .unwrap();
    // Nobody gets more than was asked for.
    let change = app.use_it(&npm, "registry.npmjs.org", Access::ReadAndChange);
    assert_eq!(why(change), Some(Refused::OnlyReading));
    assert!(app.use_it(&github, GITHUB, Access::ReadAndChange).is_ok());
}

#[test]
fn a_login_that_asks_for_the_password_gets_nothing_else() {
    let app = App::new();
    let (_, bank) = app.login("Bank", "bank.example", true);
    let wants = [want(&bank, Access::Read)];
    let Ok(Begun::Asked(id, _)) = app.begin(&build(), Some(RUN), &wants) else {
        panic!("nobody was asked")
    };
    assert!(app.agents.view().prompt.unwrap().needs_password);
    let approve = |lasts, by_password| {
        let proven = Proven::for_tests(&app.vault, by_password);
        app.agents.approve(id, Access::Read, lasts, &proven)
    };
    // A fingerprint is not enough, and always is never possible.
    assert_eq!(
        approve(Lasts::Once, false),
        Err(ServiceError::PasswordNeeded)
    );
    assert_eq!(
        approve(Lasts::Always, true),
        Err(ServiceError::PasswordNeeded)
    );
    assert_eq!(
        why(app.use_it(&bank, "bank.example", Access::Read)),
        Some(Refused::NotApproved)
    );
    approve(Lasts::Once, true).unwrap();
    assert!(app.use_it(&bank, "bank.example", Access::Read).is_ok());
    // Every approval needs it again.
    let wants = app.begin(&build(), Some(OTHER_RUN), &wants);
    assert!(is_asked(&wants));
}

#[test]
fn a_login_that_asks_for_the_password_later_is_no_longer_approved_for_always() {
    let app = App::new();
    let (id, github) = app.login("GitHub", GITHUB, false);
    app.approve(&build(), &github, Access::Read, Lasts::Always);
    let mut draft = app.vault.draft(&id).unwrap();
    draft.item.reprompt = true;
    app.vault.save(&draft).unwrap();
    let refused = app.use_it(&github, GITHUB, Access::Read);
    assert_eq!(why(refused), Some(Refused::NotApproved));
    assert!(app.agents.view().approvals.is_empty());
}

#[test]
fn a_proof_from_before_the_vault_was_locked_approves_nothing() {
    let app = App::new();
    let (_, github) = app.login("GitHub", GITHUB, false);
    let old = Proven::for_tests(&app.vault, true);
    app.agents.lock(LockReason::Idle, true);
    app.unlock();
    let wants = [want(&github, Access::Read)];
    let Ok(Begun::Asked(id, _)) = app.begin(&build(), Some(RUN), &wants) else {
        panic!("nobody was asked")
    };
    let result = app.agents.approve(id, Access::Read, Lasts::Today, &old);
    assert_eq!(result, Err(ServiceError::VaultLocked));
    assert!(app.agents.view().approvals.is_empty());
}

#[test]
fn reading_is_not_changing() {
    let app = App::new();
    let (_, github) = app.login("GitHub", GITHUB, false);
    app.approve(&build(), &github, Access::Read, Lasts::Today);
    assert!(app.use_it(&github, GITHUB, Access::Read).is_ok());
    let change = app.use_it(&github, GITHUB, Access::ReadAndChange);
    assert_eq!(why(change), Some(Refused::OnlyReading));
    // The user may still allow more.
    app.approve(&build(), &github, Access::ReadAndChange, Lasts::Once);
    assert!(app.use_it(&github, GITHUB, Access::ReadAndChange).is_ok());
}

#[test]
fn a_flood_shows_three_prompts() {
    let app = App::new();
    let start = Moment::now();
    let handles: Vec<_> = (0..20)
        .map(|it| app.login(&format!("Login {it:02}"), GITHUB, false).1)
        .collect();
    let mut shown = 0;
    for (at, handle) in handles.iter().enumerate() {
        let now = start.after(Duration::from_secs(3 * at as u64));
        let wants = [want(handle, Access::Read)];
        match app.agents.begin(&build(), Some(RUN), &wants, "", now) {
            Ok(Begun::Asked(id, _)) => {
                shown += 1;
                app.agents.deny(id).unwrap();
            }
            other => assert_eq!(why(other), Some(Refused::TooOften)),
        }
    }
    assert_eq!(shown, 3);
}

#[test]
fn a_machine_asks_one_thing_at_a_time() {
    let app = App::new();
    let (_, github) = app.login("GitHub", GITHUB, false);
    let (_, npm) = app.login("npm", "registry.npmjs.org", false);
    let ask = |machine: &AgentId, handle: &str| {
        app.begin(machine, Some(RUN), &[want(handle, Access::Read)])
    };
    assert!(is_asked(&ask(&build(), &github)));
    assert_eq!(why(ask(&build(), &npm)), Some(Refused::Waiting));
    assert!(is_asked(&ask(&laptop(), &npm)));
    // The first one stays in front.
    assert_eq!(app.agents.view().prompt.unwrap().machine, "Build server");
}

#[test]
fn a_refused_login_does_not_ask_again_in_the_same_run() {
    let app = App::new();
    let (_, github) = app.login("GitHub", GITHUB, false);
    let wants = [want(&github, Access::Read)];
    let Ok(Begun::Asked(id, _)) = app.begin(&build(), Some(RUN), &wants) else {
        panic!("nobody was asked")
    };
    app.agents.deny(id).unwrap();
    let again = app.begin(&build(), Some(RUN), &wants);
    assert_eq!(why(again), Some(Refused::Denied));
    assert!(is_asked(&app.begin(&build(), Some(OTHER_RUN), &wants)));
}

#[test]
fn an_unshared_login_looks_like_none_at_all() {
    let app = App::new();
    let (id, github) = app.login("GitHub", GITHUB, false);
    app.approve(&build(), &github, Access::Read, Lasts::Always);
    let mut lease = app.use_it(&github, GITHUB, Access::Read).unwrap();
    app.agents.share(&id, false).unwrap();
    assert!(lease.has_ended());
    futures(lease.ended());
    assert!(app.agents.find("").unwrap().is_empty());
    for handle in [github.as_str(), "pk_ref:01ARZ3NDEKTSV4RRFFQ69G5FAV", ""] {
        let wants = [want(handle, Access::Read)];
        let begun = app.begin(&build(), Some(RUN), &wants);
        assert_eq!(why(begun), Some(Refused::NotApproved));
        let used = app.use_it(handle, GITHUB, Access::Read);
        assert_eq!(why(used), Some(Refused::NotApproved));
    }
    // Sharing it again brings no approval back.
    app.agents.share(&id, true).unwrap();
    assert!(app.agents.view().approvals.is_empty());
    assert_ne!(app.agents.find("").unwrap()[0].handle, github);
}

/// Runs what must be over at once.
fn futures(over: impl Future<Output = ()>) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let limit = async { tokio::time::timeout(Duration::from_secs(1), over).await };
    runtime.block_on(limit).unwrap();
}

#[test]
fn a_login_goes_only_where_the_user_has_seen() {
    let app = App::new();
    let (id, github) = app.login("GitHub", GITHUB, false);
    app.approve(&build(), &github, Access::Read, Lasts::Always);
    for (host, port) in [("evil.example", 443), (GITHUB, 8443), ("github.com", 443)] {
        let machine = build().id;
        let used = app
            .agents
            .authorize(&machine, RUN, &github, host, port, Access::Read);
        assert_eq!(why(used), Some(Refused::OtherHost), "{host}:{port}");
    }
    assert!(app.use_it(&github, "API.GitHub.com.", Access::Read).is_ok());

    // A website that was added later needs an approval of its own.
    app.add_host(&id, "github.com");
    let used = app.use_it(&github, "github.com", Access::Read);
    assert_eq!(why(used), Some(Refused::OtherHost));
    let wants = [want(&github, Access::Read)];
    assert!(is_asked(&app.begin(&build(), Some(RUN), &wants)));
}

#[test]
fn an_approval_belongs_to_one_machine_and_once_to_one_run() {
    let app = App::new();
    let (_, github) = app.login("GitHub", GITHUB, false);
    app.approve_for(&build(), None, &github, Access::Read, Lasts::Once);
    let used = |machine: &AgentId, run| {
        let id = &machine.id;
        app.agents
            .authorize(id, run, &github, GITHUB, 443, Access::Read)
    };
    assert_eq!(why(used(&laptop(), RUN)), Some(Refused::NotApproved));
    // The first run that uses it keeps it.
    assert!(used(&build(), RUN).is_ok());
    assert_eq!(why(used(&build(), OTHER_RUN)), Some(Refused::NotApproved));
    let lease = used(&build(), RUN).unwrap();
    app.agents.end_run(&laptop().id, RUN);
    assert!(!lease.has_ended());
    app.agents.end_run(&build().id, RUN);
    assert!(lease.has_ended());
    assert_eq!(why(used(&build(), RUN)), Some(Refused::NotApproved));
}

#[test]
fn the_user_leaves_and_approved_work_goes_on() {
    let app = App::new();
    let opened = Moment::now();
    let (_, github) = app.login("GitHub", GITHUB, false);
    let (_, npm) = app.login("npm", GITHUB, false);
    let (_, always) = app.login("PyPI", GITHUB, false);
    app.approve(&build(), &github, Access::Read, Lasts::Once);
    app.approve(&build(), &always, Access::Read, Lasts::Always);
    let running = app.use_it(&github, GITHUB, Access::Read).unwrap();
    let paused = app.use_it(&always, GITHUB, Access::Read).unwrap();

    assert!(app.agents.lock(LockReason::Idle, true));
    assert!(!app.vault.is_open());
    // Looking again changes nothing.
    assert!(!app.agents.lock(LockReason::Idle, true));
    assert!(!running.has_ended());
    let lease = app.use_it(&github, GITHUB, Access::Read).unwrap();
    assert_eq!(lease.login.secret.as_str(), "hush-GitHub");
    // Nothing else does.
    assert!(paused.has_ended());
    for other in [&npm, &always] {
        let used = app.use_it(other, GITHUB, Access::Read);
        assert_eq!(why(used), Some(Refused::Locked));
    }
    assert_eq!(why(app.agents.find("")), Some(Refused::Locked));
    let wants = [want(&npm, Access::Read)];
    let begun = app.begin(&build(), Some(RUN), &wants);
    assert_eq!(why(begun), Some(Refused::Locked));

    // A day after the vault was opened, it is over at the latest, also if nobody asks.
    assert!(app.agents.wipe_at(opened.after(23 * HOUR)));
    assert!(app.use_at(&github, opened.after(23 * HOUR)).is_ok());
    assert!(!app.agents.wipe_at(opened.after(24 * HOUR)));
    let used = app.use_at(&github, opened.after(24 * HOUR));
    assert!(why(used).is_some());
    assert!(lease.has_ended());

    // The one for always is back with the vault.
    app.unlock();
    assert!(app.use_it(&always, GITHUB, Access::Read).is_ok());
}

#[test]
fn a_day_counts_from_when_the_vault_was_opened() {
    let app = App::new();
    let (_, github) = app.login("GitHub", GITHUB, false);
    let long_ago = Moment {
        unix_ms: Moment::now().unix_ms - 23 * 3_600_000,
        steady: std::time::Instant::now(),
    };
    app.agents.lock(LockReason::User, true);
    app.unlock_at(long_ago);
    app.approve(&build(), &github, Access::Read, Lasts::Once);
    app.agents.lock(LockReason::Idle, true);
    let now = Moment::now();
    assert!(app.use_at(&github, now).is_ok());
    let used = app.use_at(&github, now.after(HOUR));
    assert_eq!(why(used), Some(Refused::Locked));
}

#[test]
fn the_user_can_turn_that_off() {
    let app = App::new();
    let (_, github) = app.login("GitHub", GITHUB, false);
    app.approve(&build(), &github, Access::Read, Lasts::Once);
    let lease = app.use_it(&github, GITHUB, Access::Read).unwrap();
    app.agents.lock(LockReason::Idle, false);
    assert!(lease.has_ended());
    let used = app.use_it(&github, GITHUB, Access::Read);
    assert_eq!(why(used), Some(Refused::Locked));
    // The approval itself is still good.
    app.unlock();
    assert!(app.use_it(&github, GITHUB, Access::Read).is_ok());
}

#[test]
fn sleep_wipes_the_values_and_the_next_unlock_brings_them_back() {
    let app = App::new();
    let (_, github) = app.login("GitHub", GITHUB, false);
    app.approve(&build(), &github, Access::Read, Lasts::Once);
    // Asleep after the vault has locked itself, which is the usual order.
    app.agents.lock(LockReason::Idle, true);
    let lease = app.use_it(&github, GITHUB, Access::Read).unwrap();
    app.agents.lock(LockReason::System, true);
    assert!(lease.has_ended());
    assert!(!app.agents.state().approvals.is_holding());
    let used = app.use_it(&github, GITHUB, Access::Read);
    assert_eq!(why(used), Some(Refused::Locked));
    app.unlock();
    assert!(app.use_it(&github, GITHUB, Access::Read).is_ok());
}

#[test]
fn lock_now_and_quitting_end_everything_but_always() {
    for reason in [LockReason::User, LockReason::Browser, LockReason::Quit] {
        let app = App::new();
        let (_, github) = app.login("GitHub", GITHUB, false);
        let (_, npm) = app.login("npm", GITHUB, false);
        app.approve(&build(), &github, Access::Read, Lasts::Once);
        app.approve(&build(), &npm, Access::Read, Lasts::Always);
        let once = app.use_it(&github, GITHUB, Access::Read).unwrap();
        let always = app.use_it(&npm, GITHUB, Access::Read).unwrap();
        // Also when the vault has locked itself before.
        app.agents.lock(LockReason::Idle, true);
        app.agents.lock(reason, true);
        assert!(once.has_ended() && always.has_ended());
        for handle in [&github, &npm] {
            let used = app.use_it(handle, GITHUB, Access::Read);
            assert_eq!(why(used), Some(Refused::Locked));
        }
        app.unlock();
        let used = app.use_it(&github, GITHUB, Access::Read);
        assert_eq!(why(used), Some(Refused::NotApproved));
        assert!(app.use_it(&npm, GITHUB, Access::Read).is_ok());
    }
}

#[test]
fn stopping_ends_a_running_request_and_everything_after() {
    let app = App::new();
    let (_, github) = app.login("GitHub", GITHUB, false);
    let (_, npm) = app.login("npm", GITHUB, false);
    app.approve(&build(), &github, Access::Read, Lasts::Today);
    app.approve(&build(), &npm, Access::Read, Lasts::Always);
    let kept = std::fs::read(app.folder.path().join(APPROVALS)).unwrap();
    let mut lease = app.use_it(&github, GITHUB, Access::Read).unwrap();
    app.agents.stop(|| ()).unwrap();
    futures(lease.ended());
    let state = app.agents.view();
    assert!(state.is_stopped && state.approvals.is_empty());
    for handle in [&github, &npm] {
        let used = app.use_it(handle, GITHUB, Access::Read);
        assert_eq!(why(used), Some(Refused::Stopped));
        let begun = app.begin(&build(), Some(RUN), &[want(handle, Access::Read)]);
        assert_eq!(why(begun), Some(Refused::Stopped));
    }

    // It stays that way, and an approval from before does not come back with its file.
    std::fs::write(app.folder.path().join(APPROVALS), kept).unwrap();
    let app = app.restart();
    assert!(app.agents.view().is_stopped);
    app.agents.resume().unwrap();
    app.agents.lock(LockReason::User, true);
    app.unlock();
    let used = app.use_it(&npm, GITHUB, Access::Read);
    assert_eq!(why(used), Some(Refused::NotApproved));
    assert!(is_asked(&app.begin(
        &build(),
        Some(RUN),
        &[want(&npm, Access::Read)]
    )));
}

#[test]
fn agents_can_be_stopped_while_the_vault_is_locked() {
    let app = App::new();
    let (_, github) = app.login("GitHub", GITHUB, false);
    app.approve(&build(), &github, Access::Read, Lasts::Always);
    app.agents.lock(LockReason::User, true);
    app.agents.stop(|| ()).unwrap();
    // The app ends before anybody opens the vault again.
    let app = app.restart();
    assert!(app.agents.view().is_stopped);
    let stops = app.acts().into_iter().filter(|it| *it == AgentAct::Stopped);
    assert_eq!(stops.count(), 1);
}

#[test]
fn only_always_outlasts_the_app() {
    let app = App::new();
    let (_, github) = app.login("GitHub", GITHUB, false);
    let (_, npm) = app.login("npm", GITHUB, false);
    app.approve(&build(), &github, Access::Read, Lasts::Always);
    app.approve(&build(), &npm, Access::Read, Lasts::Today);
    assert_eq!(app.agents.view().approvals.len(), 2);
    let app = app.restart();
    let approvals = app.agents.view().approvals;
    assert_eq!(approvals.len(), 1);
    assert_eq!(approvals[0].login.name, "GitHub");
    assert_eq!(approvals[0].machine.name, "Build server");
    assert!(app.use_it(&github, GITHUB, Access::Read).is_ok());
}

#[test]
fn the_files_say_nothing_about_the_vault() {
    let app = App::new();
    let (id, github) = app.login("GitHub", GITHUB, false);
    app.approve(&build(), &github, Access::Read, Lasts::Always);
    app.agents.record(&build(), &call(Some(&github), "/repos"));
    for name in [FILE, APPROVALS, record::FILE] {
        let content = std::fs::read(app.folder.path().join(name)).unwrap();
        let content = String::from_utf8(content).unwrap();
        for word in ["GitHub", "github", "Build", &id, &github, "hush"] {
            assert!(!content.contains(word), "{name} has {word}");
        }
    }
    // Another program cannot write an approval either.
    let path = app.folder.path().join(APPROVALS);
    let forged = Record::agent_approvals(USER)
        .seal(&WrappingKey::random().unwrap(), b"[]")
        .unwrap();
    let forged = serde_json::to_vec(&SealedApprovals {
        v: 1,
        approvals: forged,
    });
    std::fs::write(&path, forged.unwrap()).unwrap();
    let app = app.restart();
    assert!(app.agents.view().approvals.is_empty());
    assert_eq!(app.agents.view().shared.len(), 1);
}

#[test]
fn a_machine_that_is_gone_can_do_nothing() {
    let app = App::new();
    let (_, github) = app.login("GitHub", GITHUB, false);
    app.approve(&build(), &github, Access::Read, Lasts::Always);
    app.approve(&laptop(), &github, Access::Read, Lasts::Always);
    let lease = app.use_it(&github, GITHUB, Access::Read).unwrap();
    app.agents.remove_machine(&build().id).unwrap();
    assert!(lease.has_ended());
    let used = app.use_it(&github, GITHUB, Access::Read);
    assert_eq!(why(used), Some(Refused::NotApproved));
    // The other one was removed while nobody could write it down.
    app.agents.lock(LockReason::User, true);
    let key = UserKey::try_from_slice(&[9; 32]).unwrap();
    let store: &Path = &app.files.store(USER);
    let epoch = app.vault.epoch();
    app.vault.open(epoch, USER, &key, store, true).unwrap();
    app.agents.unlocked(Some(&[])).unwrap();
    assert!(app.agents.view().approvals.is_empty());
}

#[test]
fn signing_out_leaves_nothing() {
    let app = App::new();
    let (_, github) = app.login("GitHub", GITHUB, false);
    app.approve(&build(), &github, Access::Read, Lasts::Always);
    let lease = app.use_it(&github, GITHUB, Access::Read).unwrap();
    app.agents.forget().unwrap();
    assert!(lease.has_ended());
    for name in [FILE, APPROVALS, record::FILE] {
        assert!(!app.folder.path().join(name).exists(), "{name}");
    }
    app.vault.lock();
    app.unlock();
    let state = app.agents.view();
    assert!(state.shared.is_empty() && state.approvals.is_empty());
    assert!(app.acts().is_empty());
}

fn call<'a>(handle: Option<&'a str>, path: &'a str) -> AgentCall<'a> {
    AgentCall {
        machine_id: "machine-1",
        handle,
        method: "GET",
        host: GITHUB,
        path,
        result: CallResult::Answered(200),
        removed: 2,
    }
}

#[test]
fn the_record_tells_what_happened() {
    let app = App::new();
    let (id, github) = app.login("GitHub", GITHUB, false);
    app.approve(&build(), &github, Access::Read, Lasts::Once);
    app.agents
        .record(&build(), &call(Some(&github), "/x?token=abc"));
    app.agents.lock(LockReason::Idle, true);
    // While the vault is locked, but the login still works.
    app.agents.record(&build(), &call(Some(&github), "/y"));
    app.agents.alarm(SecurityEvent {
        id: laptop().id,
        name: laptop().name,
        role: PeerRole::Agent,
        violation: Violation::BrowserMessage("unlock/request"),
    });
    assert!(app.acts().is_empty());
    app.unlock();
    app.agents.stop(|| ()).unwrap();
    let request = |path: &str| AgentAct::Request {
        method: "GET".to_owned(),
        host: GITHUB.to_owned(),
        path: path.to_owned(),
        result: CallResult::Answered(200),
        removed: 2,
    };
    let approved = AgentAct::Approved {
        access: Access::Read,
        lasts: Lasts::Once,
    };
    assert_eq!(
        app.acts(),
        [
            approved,
            request("/x"),
            request("/y"),
            AgentAct::CutOff,
            AgentAct::Stopped
        ]
    );
    let of_login = AgentFilter {
        item_id: Some(id),
        ..AgentFilter::default()
    };
    let entries = app.agents.entries(&of_login, 100);
    assert_eq!(entries.len(), 4);
    assert_eq!(entries[1].login.as_ref().unwrap().name, "GitHub");
    assert_eq!(entries[1].machine.as_ref().unwrap().name, "Build server");
}

#[tokio::test]
async fn whoever_asks_waits_for_the_user() {
    let app = App::new();
    let (_, github) = app.login("GitHub", GITHUB, false);
    let wants = [want(&github, Access::Read)];
    let machine = build();
    let answer = |is_allowed: bool| {
        let app = &app;
        async move {
            let id = loop {
                match app.agents.view().prompt {
                    Some(prompt) => break prompt.id,
                    None => tokio::task::yield_now().await,
                }
            };
            if is_allowed {
                let proven = Proven::for_tests(&app.vault, true);
                let access = Access::ReadAndChange;
                app.agents.approve(id, access, Lasts::Once, &proven)
            } else {
                app.agents.deny(id)
            }
        }
    };
    let ask = app.agents.ask(&machine, Some(OTHER_RUN), &wants, "");
    let (refused, _) = tokio::join!(ask, answer(false));
    assert_eq!(refused, Err(Refused::Denied));
    let ask = app
        .agents
        .ask(&machine, Some(RUN), &wants, "To list issues");
    let (granted, _) = tokio::join!(ask, answer(true));
    let granted = granted.unwrap();
    assert_eq!(granted[0].hosts, [GITHUB]);
    assert_eq!(granted[0].access, Access::Read);
    assert!(granted[0].ends_at.is_some());
    assert_eq!(app.agents.all_granted(&machine, Some(RUN)), granted);
}

#[tokio::test(start_paused = true)]
async fn a_prompt_goes_when_nobody_waits_for_it() {
    let app = App::new();
    let (_, github) = app.login("GitHub", GITHUB, false);
    let wants = [want(&github, Access::Read)];
    let machine = build();
    // The user does not answer.
    let ask = app.agents.ask(&machine, Some(RUN), &wants, "");
    assert_eq!(ask.await, Err(Refused::Waiting));
    assert_eq!(app.agents.view().prompt, None);
    // The connection ends.
    let ask = app.agents.ask(&machine, Some(RUN), &wants, "");
    let gone = tokio::time::timeout(Duration::from_secs(1), ask).await;
    assert!(gone.is_err());
    assert_eq!(app.agents.view().prompt, None);
}
