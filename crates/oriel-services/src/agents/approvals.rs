//! What the user has approved, and until when it counts.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use jiff::Timestamp;
use jiff::tz::TimeZone;
use oriel_bridge::AgentId;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use uuid::Uuid;

use super::{Access, AgentLogin, Lasts, RunId};
use crate::now_ms;

/// No approval with an end lasts longer, and no value outlasts the vault for longer.
pub const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// A moment on both clocks. The one of the system can be moved, the other one cannot.
#[derive(Debug, Clone, Copy)]
pub struct Moment {
    pub unix_ms: i64,
    pub steady: Instant,
}

impl Moment {
    pub fn now() -> Self {
        Self {
            unix_ms: now_ms(),
            steady: Instant::now(),
        }
    }

    pub fn after(self, time: Duration) -> Self {
        Self {
            unix_ms: self
                .unix_ms
                .saturating_add(i64::try_from(time.as_millis()).unwrap_or(i64::MAX)),
            steady: self.steady + time,
        }
    }

    /// On either clock.
    pub fn has_come(self, now: Self) -> bool {
        now.unix_ms >= self.unix_ms || now.steady >= self.steady
    }

    /// The end of the day where the user is.
    fn midnight(self) -> Self {
        let next = Timestamp::from_millisecond(self.unix_ms).and_then(|it| {
            let day = it.to_zoned_datetime(TimeZone::system());
            Ok(day.tomorrow()?.start_of_day()?.timestamp())
        });
        let left = next.map_or(0, |it| it.as_millisecond() - self.unix_ms);
        // Some days are longer than others.
        self.after(Duration::from_millis(u64::try_from(left).unwrap_or(0)).min(DAY))
    }
}

pub struct Approval {
    pub id: String,
    pub machine: AgentId,
    pub item_id: String,
    pub login_name: String,
    /// Those that the user has seen, whatever is added to the login later.
    pub hosts: Vec<String>,
    pub access: Access,
    pub lasts: Lasts,
    /// The only one that may use it, for [`Lasts::Once`]. `None` until there is one.
    run: Option<RunId>,
    pub given_at: i64,
    /// `None` for always.
    pub until: Option<Moment>,
    /// Requests watch it. Once it is dropped, they end.
    alive: watch::Sender<()>,
}

/// An approval for always, as it is stored.
#[derive(Serialize, Deserialize)]
pub struct SavedApproval {
    id: String,
    machine_id: String,
    machine_name: String,
    item_id: String,
    login_name: String,
    hosts: Vec<String>,
    access: Access,
    given_at: i64,
}

impl Approval {
    pub fn new(
        machine: AgentId,
        login: &super::AskedLogin,
        access: Access,
        lasts: Lasts,
        run: Option<RunId>,
        now: Moment,
    ) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            machine,
            item_id: login.item_id.clone(),
            login_name: login.name.clone(),
            hosts: login.hosts.clone(),
            access,
            lasts,
            run: run.filter(|_| lasts == Lasts::Once),
            given_at: now.unix_ms,
            until: match lasts {
                Lasts::Once => Some(now.after(DAY)),
                Lasts::Today => Some(now.midnight()),
                Lasts::Always => None,
            },
            alive: watch::Sender::new(()),
        }
    }

    fn is_over(&self, now: Moment) -> bool {
        self.until.is_some_and(|it| it.has_come(now))
    }

    fn is_for(&self, machine_id: &str, run: RunId, item_id: &str) -> bool {
        self.machine.id == machine_id
            && self.item_id == item_id
            && self.run.is_none_or(|it| it == run)
    }

    pub fn ended(&self) -> watch::Receiver<()> {
        self.alive.subscribe()
    }

    /// Ends the requests of this moment, but not the approval.
    fn interrupt(&mut self) {
        self.alive = watch::Sender::new(());
    }

    fn save(&self) -> SavedApproval {
        SavedApproval {
            id: self.id.clone(),
            machine_id: self.machine.id.clone(),
            machine_name: self.machine.name.clone(),
            item_id: self.item_id.clone(),
            login_name: self.login_name.clone(),
            hosts: self.hosts.clone(),
            access: self.access,
            given_at: self.given_at,
        }
    }
}

impl From<SavedApproval> for Approval {
    fn from(saved: SavedApproval) -> Self {
        Self {
            id: saved.id,
            machine: AgentId {
                id: saved.machine_id,
                name: saved.machine_name,
            },
            item_id: saved.item_id,
            login_name: saved.login_name,
            hosts: saved.hosts,
            access: saved.access,
            lasts: Lasts::Always,
            run: None,
            given_at: saved.given_at,
            until: None,
            alive: watch::Sender::new(()),
        }
    }
}

/// The approvals, and the logins that go on working while the vault is locked.
#[derive(Default)]
pub struct AgentApprovalStore {
    approvals: Vec<Approval>,
    /// By item. Apart from the vault, which is closed.
    held: HashMap<String, AgentLogin>,
    held_until: Option<Moment>,
}

impl AgentApprovalStore {
    /// Drops what is over, with its values.
    pub fn tidy(&mut self, now: Moment) {
        self.approvals.retain(|it| !it.is_over(now));
        if self.held_until.is_some_and(|it| it.has_come(now)) {
            self.release();
        }
        let approvals = &self.approvals;
        self.held.retain(|item_id, _| {
            let mut all = approvals.iter();
            all.any(|it| it.until.is_some() && it.item_id == *item_id)
        });
    }

    pub fn all(&self) -> &[Approval] {
        &self.approvals
    }

    /// Replaces an earlier one of the same kind.
    pub fn add(&mut self, approval: Approval) {
        self.approvals.retain(|it| {
            it.machine.id != approval.machine.id
                || it.item_id != approval.item_id
                || it.lasts != approval.lasts
                || it.lasts == Lasts::Once && it.run != approval.run
        });
        self.approvals.push(approval);
    }

    /// Those that a run could use, the ones for a single run last.
    pub fn of<'a>(
        &'a self,
        machine_id: &'a str,
        run: Option<RunId>,
        item_id: &'a str,
    ) -> impl Iterator<Item = &'a Approval> {
        let is_usable = move |it: &&Approval| match run {
            Some(run) => it.is_for(machine_id, run, item_id),
            None => it.machine.id == machine_id && it.item_id == item_id && it.run.is_none(),
        };
        let (lasting, once): (Vec<_>, Vec<_>) = self
            .approvals
            .iter()
            .filter(is_usable)
            .partition(|it| it.lasts != Lasts::Once);
        lasting.into_iter().chain(once)
    }

    /// From now on, only this run uses it.
    pub fn bind(&mut self, id: &str, run: RunId) {
        let mut all = self.approvals.iter_mut();
        if let Some(it) = all.find(|it| it.id == id && it.lasts == Lasts::Once) {
            it.run = Some(run);
        }
    }

    pub fn end_run(&mut self, machine_id: &str, run: RunId) {
        self.approvals
            .retain(|it| it.machine.id != machine_id || it.run != Some(run));
    }

    /// Ends those that match, together with their requests.
    pub fn end(&mut self, is_ended: impl Fn(&Approval) -> bool) -> Vec<Approval> {
        let (ended, rest) = std::mem::take(&mut self.approvals)
            .into_iter()
            .partition(is_ended);
        self.approvals = rest;
        ended
    }

    /// The vault is about to be locked, but these logins go on until their approval ends, or until
    /// `until` at the latest. Approvals for always wait for the vault.
    pub fn hold(&mut self, logins: HashMap<String, AgentLogin>, until: Moment) {
        let is_held = |it: &Approval| it.until.is_some() && logins.contains_key(&it.item_id);
        for approval in self.approvals.iter_mut().filter(|it| !is_held(it)) {
            approval.interrupt();
        }
        self.held = logins;
        self.held_until = Some(until);
    }

    /// Wipes the values and ends every request. The approvals stay for when the vault is open
    /// again.
    pub fn release(&mut self) {
        self.held.clear();
        self.held_until = None;
        self.approvals.iter_mut().for_each(Approval::interrupt);
    }

    /// The vault is open again, so nobody needs the copies.
    pub fn opened(&mut self) {
        self.held.clear();
        self.held_until = None;
    }

    /// Only while the vault is locked, and only for approvals with an end.
    pub fn held(&self, item_id: &str) -> Option<&AgentLogin> {
        self.held.get(item_id)
    }

    pub fn is_holding(&self) -> bool {
        !self.held.is_empty()
    }

    /// Ends everything at once.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn saved(&self) -> Vec<SavedApproval> {
        let always = self.approvals.iter().filter(|it| it.until.is_none());
        always.map(Approval::save).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn today_ends_at_midnight() {
        let zone = TimeZone::system();
        let noon = Timestamp::now()
            .to_zoned_datetime(zone.clone())
            .date()
            .at(12, 0, 0, 0);
        let noon = noon.to_zoned_datetime(zone.clone()).unwrap().timestamp();
        let now = Moment {
            unix_ms: noon.as_millisecond(),
            steady: Instant::now(),
        };
        let end = Timestamp::from_millisecond(now.midnight().unix_ms).unwrap();
        let end = end.to_zoned_datetime(zone);
        assert_eq!((end.hour(), end.minute()), (0, 0));
        assert!(!now.midnight().has_come(now));
        assert!(now.midnight().has_come(now.after(DAY)));
    }

    #[test]
    fn moving_the_clock_back_makes_nothing_last_longer() {
        let now = Moment::now();
        let end = now.after(Duration::from_secs(60));
        let later = Moment {
            unix_ms: now.unix_ms - 3_600_000,
            steady: now.steady + Duration::from_secs(61),
        };
        assert!(end.has_come(later));
    }
}
