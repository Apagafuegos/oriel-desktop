//! What agents have done with the logins. Every line is encrypted, because it names logins and
//! websites.

use std::collections::VecDeque;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use oriel_bridge::{Violation, plain};
use oriel_crypto::WrappingKey;
use serde::{Deserialize, Serialize};

use super::{Access, Lasts, Refused};
use crate::ServiceError;
use crate::files::Files;
use crate::records::Record;

pub const FILE: &str = "agents-record";
/// How many entries are kept.
const MOST: usize = 5000;
/// While nobody can encrypt them.
const MOST_WAITING: usize = 500;

/// One thing that happened. Never has a secret, a header or a body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentEntry {
    /// Milliseconds since 1970.
    pub at: i64,
    /// `None` for what is about all of them.
    pub machine: Option<Named>,
    pub login: Option<Named>,
    pub what: AgentAct,
}

/// The name is the one of that moment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Named {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentAct {
    Request {
        method: String,
        host: String,
        /// Without its query.
        path: String,
        result: CallResult,
        /// How often the secret was removed from the answer.
        removed: u32,
    },
    Approved {
        access: Access,
        lasts: Lasts,
    },
    /// The user did not want it.
    Denied,
    /// The user has ended an approval.
    Ended,
    /// The user has stopped all agents.
    Stopped,
    /// The machine has sent something that agents may not send, and was cut off.
    CutOff,
}

/// What came of a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CallResult {
    /// The website has answered, with this status.
    Answered(u16),
    /// The holder did not make the request.
    Refused(Refused),
    /// The holder did not make the request, for a reason that is no decision of the user.
    Blocked,
    /// The website could not be reached.
    Failed,
}

/// A request of an agent, as the holder reports it.
pub struct AgentCall<'a> {
    pub machine_id: &'a str,
    /// `None` if the request had no placeholder that is worth anything.
    pub handle: Option<&'a str>,
    pub method: &'a str,
    pub host: &'a str,
    pub path: &'a str,
    pub result: CallResult,
    pub removed: u32,
}

impl AgentAct {
    /// Leaves out everything that could hold a secret or draw something else than it is.
    pub fn of(call: &AgentCall<'_>) -> Self {
        let path = call.path.split(['?', '#']).next().unwrap_or_default();
        Self::Request {
            method: plain(call.method, 16).to_uppercase(),
            host: plain(call.host, 253).to_lowercase(),
            path: plain(path, 300),
            result: call.result,
            removed: call.removed,
        }
    }

    /// Requests that changed nothing. They go first when there are too many entries, so that no
    /// agent can push out what matters by asking for something harmless a few thousand times.
    fn is_routine(&self) -> bool {
        match self {
            Self::Request { method, result, .. } => {
                matches!(result, CallResult::Refused(_) | CallResult::Blocked)
                    || matches!(method.as_str(), "GET" | "HEAD" | "OPTIONS")
            }
            _ => false,
        }
    }
}

impl From<Violation> for AgentAct {
    fn from(_: Violation) -> Self {
        Self::CutOff
    }
}

struct Pen {
    user_id: String,
    key: WrappingKey,
}

/// The entries, the oldest first.
pub struct AgentRecord {
    files: Files,
    /// Only while the vault is open.
    entries: VecDeque<AgentEntry>,
    /// Since there was no key.
    waiting: Vec<AgentEntry>,
    pen: Option<Pen>,
    /// In the file.
    lines: usize,
    is_open: bool,
}

impl AgentRecord {
    pub fn new(files: Files) -> Self {
        Self {
            files,
            entries: VecDeque::new(),
            waiting: Vec::new(),
            pen: None,
            lines: 0,
            is_open: false,
        }
    }

    /// After the vault was opened. Writes down what has happened meanwhile.
    pub fn open(&mut self, user_id: &str, key: WrappingKey) -> Result<(), ServiceError> {
        let pen = Pen {
            user_id: user_id.to_owned(),
            key,
        };
        let lines = self.files.lines(FILE);
        self.lines = lines.len();
        // Another program could have damaged a line. The others still count.
        self.entries = lines.iter().filter_map(|it| pen.read(it)).collect();
        trim(&mut self.entries);
        self.pen = Some(pen);
        self.is_open = true;
        for entry in std::mem::take(&mut self.waiting) {
            self.push(entry)?;
        }
        Ok(())
    }

    /// Before the vault is locked. With `goes_on`, new entries can still be written, but nobody
    /// reads the old ones.
    pub fn close(&mut self, goes_on: bool) {
        self.entries.clear();
        self.is_open = false;
        if !goes_on {
            self.pen = None;
        }
    }

    pub fn push(&mut self, entry: AgentEntry) -> Result<(), ServiceError> {
        let Some(pen) = &self.pen else {
            if self.waiting.len() >= MOST_WAITING {
                self.waiting.remove(0);
            }
            self.waiting.push(entry);
            return Ok(());
        };
        let line = pen.write(&entry)?;
        if self.is_open {
            self.entries.push_back(entry);
            trim(&mut self.entries);
            if self.lines >= 2 * MOST {
                let lines: Result<Vec<_>, _> =
                    self.entries.iter().map(|it| pen.write(it)).collect();
                self.files.write_lines(FILE, &lines?)?;
                self.lines = self.entries.len();
                return Ok(());
            }
        }
        self.files.append(FILE, &[line])?;
        self.lines += 1;
        Ok(())
    }

    /// The newest first, at most `most`. Empty while the vault is locked.
    pub fn list(&self, filter: &AgentFilter, most: usize) -> Vec<AgentEntry> {
        let all = self.entries.iter().rev();
        all.filter(|it| filter.shows(it))
            .take(most)
            .cloned()
            .collect()
    }

    pub fn has_stop(&self, at: i64) -> bool {
        let mut all = self.entries.iter();
        all.any(|it| it.at == at && it.what == AgentAct::Stopped)
    }

    pub fn forget(&mut self) -> Result<(), ServiceError> {
        self.close(false);
        self.waiting.clear();
        self.lines = 0;
        self.files.remove(FILE)
    }
}

fn trim(entries: &mut VecDeque<AgentEntry>) {
    while entries.len() > MOST {
        let routine = entries.iter().position(|it| it.what.is_routine());
        entries.remove(routine.unwrap_or_default());
    }
}

/// Which entries to show. `None` for all of them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentFilter {
    pub machine_id: Option<String>,
    pub item_id: Option<String>,
}

impl AgentFilter {
    fn shows(&self, entry: &AgentEntry) -> bool {
        let is = |wanted: &Option<String>, it: &Option<Named>| match (wanted, it) {
            (Some(wanted), Some(it)) => *wanted == it.id,
            (Some(_), None) => false,
            (None, _) => true,
        };
        // Stopping was about every machine and every login.
        entry.what == AgentAct::Stopped
            || is(&self.machine_id, &entry.machine) && is(&self.item_id, &entry.login)
    }
}

impl Pen {
    fn write(&self, entry: &AgentEntry) -> Result<String, ServiceError> {
        let text = serde_json::to_vec(entry).map_err(|_| ServiceError::Damaged)?;
        let sealed = Record::agent_record(&self.user_id).seal(&self.key, &text)?;
        Ok(STANDARD.encode(sealed))
    }

    fn read(&self, line: &str) -> Option<AgentEntry> {
        let sealed = STANDARD.decode(line).ok()?;
        let text = Record::agent_record(&self.user_id).open(&self.key, &sealed);
        serde_json::from_slice(text.ok()?.expose()).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(at: i64, method: &str, path: &str) -> AgentEntry {
        AgentEntry {
            at,
            machine: Some(Named {
                id: "m".to_owned(),
                name: "build".to_owned(),
            }),
            login: Some(Named {
                id: "github".to_owned(),
                name: "GitHub".to_owned(),
            }),
            what: AgentAct::of(&AgentCall {
                machine_id: "m",
                handle: None,
                method,
                host: "API.GitHub.com",
                path,
                result: CallResult::Answered(200),
                removed: 1,
            }),
        }
    }

    fn path(entry: &AgentEntry) -> &str {
        match &entry.what {
            AgentAct::Request { path, .. } => path,
            _ => "",
        }
    }

    #[test]
    fn a_token_in_an_address_is_left_out() {
        for (sent, kept) in [
            ("/x?token=abc", "/x"),
            ("/x#token=abc", "/x"),
            ("/a\r\n\u{202e}/b?c", "/a /b"),
        ] {
            assert_eq!(path(&entry(0, "get", sent)), kept);
        }
    }

    #[test]
    fn entries_outlast_the_app_and_nobody_else_reads_them() {
        let folder = tempfile::tempdir().unwrap();
        let files = Files::open(folder.path()).unwrap();
        let key = || WrappingKey::try_from_slice(&[7; 32]).unwrap();
        let all = AgentFilter::default();

        let mut record = AgentRecord::new(files.clone());
        // Before the vault is open, for example a refusal.
        record.push(entry(1, "GET", "/one")).unwrap();
        record.open("jane", key()).unwrap();
        record.push(entry(2, "GET", "/two")).unwrap();
        // The vault is closed, but an approved login still works.
        record.close(true);
        record.push(entry(3, "GET", "/three")).unwrap();
        assert!(record.list(&all, 9).is_empty());
        record.close(false);
        record.push(entry(4, "GET", "/four")).unwrap();
        record.open("jane", key()).unwrap();

        let content = std::fs::read(folder.path().join(FILE)).unwrap();
        let content = String::from_utf8(content).unwrap();
        assert!(!content.contains("GitHub"));
        // A crash in the middle of a line, and somebody who adds one.
        std::fs::write(
            folder.path().join(FILE),
            format!("{content}\n{}\nnonsense\nAAAA", &content[1..60]),
        )
        .unwrap();

        let mut record = AgentRecord::new(files.clone());
        record.open("jane", key()).unwrap();
        let list = record.list(&all, 9);
        let paths: Vec<_> = list.iter().map(path).collect();
        assert_eq!(paths, ["/four", "/three", "/two", "/one"]);

        // Another account gets nothing.
        record.open("joe", key()).unwrap();
        assert!(record.list(&all, 9).is_empty());
    }

    #[test]
    fn harmless_requests_do_not_push_out_what_matters() {
        let folder = tempfile::tempdir().unwrap();
        let mut record = AgentRecord::new(Files::open(folder.path()).unwrap());
        record.is_open = true;
        record
            .entries
            .push_back(entry(0, "DELETE", "/repos/jane/app"));
        for at in 1..=(MOST as i64 + 10) {
            record.entries.push_back(entry(at, "GET", "/"));
            trim(&mut record.entries);
        }
        assert_eq!(record.entries.len(), MOST);
        assert_eq!(path(&record.entries[0]), "/repos/jane/app");
        assert_eq!(record.entries[1].at, 12);
    }

    #[test]
    fn the_file_does_not_grow_forever() {
        let folder = tempfile::tempdir().unwrap();
        let files = Files::open(folder.path()).unwrap();
        let mut record = AgentRecord::new(files.clone());
        record
            .open("jane", WrappingKey::try_from_slice(&[7; 32]).unwrap())
            .unwrap();
        record.lines = 2 * MOST;
        record.push(entry(1, "GET", "/one")).unwrap();
        assert_eq!(files.lines(FILE).len(), 1);
        record.push(entry(2, "GET", "/two")).unwrap();
        assert_eq!(files.lines(FILE).len(), 2);
        assert_eq!(record.lines, 2);
    }

    #[test]
    fn the_record_shows_one_machine_or_one_login() {
        let mut one = entry(1, "GET", "/one");
        one.machine = None;
        let filter = |machine: Option<&str>, item: Option<&str>| AgentFilter {
            machine_id: machine.map(str::to_owned),
            item_id: item.map(str::to_owned),
        };
        assert!(filter(None, None).shows(&one));
        assert!(!filter(Some("m"), None).shows(&one));
        assert!(filter(None, Some("github")).shows(&one));
        let two = entry(2, "GET", "/two");
        assert!(filter(Some("m"), Some("github")).shows(&two));
        assert!(!filter(Some("m"), Some("npm")).shows(&two));
        let stop = AgentEntry {
            machine: None,
            login: None,
            what: AgentAct::Stopped,
            at: 3,
        };
        assert!(filter(Some("m"), Some("npm")).shows(&stop));
    }
}
