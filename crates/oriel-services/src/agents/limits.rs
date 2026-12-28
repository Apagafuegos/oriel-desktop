//! How often a machine may bother the user.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use super::RunId;

const PROMPTS: usize = 3;
const WITHIN: Duration = Duration::from_secs(10 * 60);
/// For a refusal that belongs to no run.
const REFUSED_FOR: Duration = Duration::from_secs(10 * 60);
/// No run is longer. It also keeps the list short.
const FORGET_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

struct Denied {
    machine_id: String,
    run: Option<RunId>,
    item_id: String,
    at: Instant,
}

#[derive(Default)]
pub struct Limits {
    prompts: HashMap<String, Vec<Instant>>,
    denied: Vec<Denied>,
}

impl Limits {
    /// Counts one more prompt of this machine. Returns whether it may appear.
    pub fn may_ask(&mut self, machine_id: &str, now: Instant) -> bool {
        let shown = self.prompts.entry(machine_id.to_owned()).or_default();
        shown.retain(|it| now.saturating_duration_since(*it) < WITHIN);
        if shown.len() >= PROMPTS {
            return false;
        }
        shown.push(now);
        true
    }

    /// The user does not want this machine to have the login.
    pub fn deny(&mut self, machine_id: &str, run: Option<RunId>, item_id: &str, now: Instant) {
        self.denied
            .retain(|it| now.saturating_duration_since(it.at) < FORGET_AFTER);
        self.denied.push(Denied {
            machine_id: machine_id.to_owned(),
            run,
            item_id: item_id.to_owned(),
            at: now,
        });
    }

    /// Whether the user has said no already, in this run or just before.
    pub fn is_denied(
        &self,
        machine_id: &str,
        run: Option<RunId>,
        item_id: &str,
        now: Instant,
    ) -> bool {
        self.denied.iter().any(|it| {
            it.machine_id == machine_id
                && it.item_id == item_id
                && if it.run.is_some() && run.is_some() {
                    it.run == run
                } else {
                    now.saturating_duration_since(it.at) < REFUSED_FOR
                }
        })
    }

    pub fn end_run(&mut self, machine_id: &str, run: RunId) {
        self.denied
            .retain(|it| it.machine_id != machine_id || it.run != Some(run));
    }

    pub fn forget(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_machine_asks_three_times_in_ten_minutes() {
        let mut limits = Limits::default();
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        let shown = (0..20).filter(|it| limits.may_ask("a", at(it * 3))).count();
        assert_eq!(shown, 3);
        // Another machine has its own.
        assert!(limits.may_ask("b", at(60)));
        // The first of the three was ten minutes ago, the second was not.
        assert!(!limits.may_ask("a", at(599)));
        assert!(limits.may_ask("a", at(600)));
        assert!(!limits.may_ask("a", at(602)));
    }

    #[test]
    fn no_means_no_for_the_run() {
        let mut limits = Limits::default();
        let start = Instant::now();
        let hours = |it: u64| start + Duration::from_secs(it * 3600);
        limits.deny("a", Some([1; 16]), "github", start);
        assert!(limits.is_denied("a", Some([1; 16]), "github", hours(5)));
        assert!(!limits.is_denied("a", Some([2; 16]), "github", hours(5)));
        assert!(!limits.is_denied("a", Some([1; 16]), "npm", hours(5)));
        assert!(!limits.is_denied("b", Some([1; 16]), "github", hours(5)));
        limits.end_run("b", [1; 16]);
        assert!(limits.is_denied("a", Some([1; 16]), "github", hours(5)));
        limits.end_run("a", [1; 16]);
        assert!(!limits.is_denied("a", Some([1; 16]), "github", start));
    }

    #[test]
    fn without_a_run_no_means_no_for_ten_minutes() {
        let mut limits = Limits::default();
        let start = Instant::now();
        limits.deny("a", None, "github", start);
        assert!(limits.is_denied("a", None, "github", start + Duration::from_secs(599)));
        assert!(limits.is_denied("a", Some([1; 16]), "github", start));
        assert!(!limits.is_denied("a", None, "github", start + Duration::from_secs(600)));
    }
}
