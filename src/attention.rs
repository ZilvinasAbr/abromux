//! The "Needs attention" tray: a panel stuck to the bottom of the sidebar
//! listing the terminals waiting on you (an agent's question or permission
//! prompt, a failed program, an unread notification), across workspaces.
//!
//! Each row is a copy: the workspace keeps its place in the list, so nothing
//! moves under the pointer when something starts or stops needing you.
//! Clicking a row goes to that terminal, which reads it and takes it off
//! the tray (a blocked agent comes back once you look away while it still
//! waits). The terminal on screen is never listed: you're already there.
//!
//! What's listed is worked out here from the same state the Activity view
//! and the unread dots use; `activity.rs` draws it.

use crate::activity::{Entry, State};
use std::collections::HashSet;
use std::hash::Hash;
use std::time::SystemTime;

/// Rows shown before "N more".
pub const FOLDED_ROWS: usize = 3;

/// Why a terminal is on the tray, most urgent first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Why {
    /// An agent or program waiting for an answer.
    Blocked,
    /// A program that failed, not yet looked at.
    Failed,
    /// A notification not yet read, or a tab marked unread.
    Unread,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item<K> {
    pub surface: K,
    pub why: Why,
    /// What it asked, or the notification's text; None says the default
    /// for `why`.
    pub text: Option<String>,
    pub since: SystemTime,
}

/// A newest-first unread notification: its terminal, text and time.
pub type Note<K> = (K, String, SystemTime);

/// What the tray lists: one item per terminal, the most urgent reason
/// first, then newest first. `activity` is every terminal's reported state;
/// `notes` the unread notifications newest first; `manual` the tabs marked
/// unread by hand; `listed` says whether a terminal belongs on the tray at
/// all (it's in a workspace, and not the one on screen).
pub fn items<'a, K: Copy + Eq + Hash + 'a>(
    activity: impl IntoIterator<Item = (K, &'a Entry)>,
    notes: impl IntoIterator<Item = Note<K>>,
    manual: impl IntoIterator<Item = K>,
    listed: impl Fn(K) -> bool,
) -> Vec<Item<K>> {
    let mut seen = HashSet::new();
    let mut out = vec![];
    let mut failed = HashSet::new();
    for (s, e) in activity {
        if !listed(s) {
            continue;
        }
        if e.state == State::Blocked {
            seen.insert(s);
            out.push(Item {
                surface: s,
                why: Why::Blocked,
                text: e.asked.clone(),
                since: e.since,
            });
        } else if e.failed {
            failed.insert(s);
        }
    }
    for (s, text, at) in notes {
        if !listed(s) || !seen.insert(s) {
            continue;
        }
        out.push(Item {
            surface: s,
            why: if failed.contains(&s) {
                Why::Failed
            } else {
                Why::Unread
            },
            text: Some(text).filter(|t| !t.trim().is_empty()),
            since: at,
        });
    }
    for s in manual {
        if !listed(s) || !seen.insert(s) {
            continue;
        }
        out.push(Item {
            surface: s,
            why: Why::Unread,
            text: None,
            since: SystemTime::UNIX_EPOCH,
        });
    }
    out.sort_by(|a, b| a.why.cmp(&b.why).then(b.since.cmp(&a.since)));
    out
}

impl Why {
    /// What a row says when there's nothing more specific.
    pub fn default_text(self) -> &'static str {
        match self {
            Why::Blocked => "Needs input",
            Why::Failed => "Failed",
            Why::Unread => "Unread",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn entry(state: State, failed: bool, asked: Option<&str>, secs: u64) -> Entry {
        Entry {
            who: "Claude".into(),
            state,
            since: SystemTime::UNIX_EPOCH + Duration::from_secs(secs),
            doing: None,
            asked: asked.map(String::from),
            program: false,
            failed,
        }
    }

    fn at(secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
    }

    #[test]
    fn blocked_first_then_newest() {
        let a = entry(State::Blocked, false, Some("Allow rm?"), 10);
        let b = entry(State::Working, false, None, 50);
        let activity = vec![(1, &a), (2, &b)];
        let notes = vec![
            (3, "Build done".to_string(), at(40)),
            (4, "Hi".into(), at(30)),
        ];
        let got = items(activity, notes, [], |_| true);
        let order: Vec<_> = got.iter().map(|i| (i.surface, i.why)).collect();
        assert_eq!(
            order,
            vec![(1, Why::Blocked), (3, Why::Unread), (4, Why::Unread)]
        );
        assert_eq!(got[0].text.as_deref(), Some("Allow rm?"));
    }

    #[test]
    fn one_row_per_terminal() {
        // Blocked and with an unread notification: listed once, as blocked.
        let a = entry(State::Blocked, false, None, 10);
        let notes = vec![(1, "newer".to_string(), at(20)), (1, "older".into(), at(5))];
        let got = items(vec![(1, &a)], notes, [1], |_| true);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].why, Why::Blocked);
    }

    #[test]
    fn only_the_newest_note_per_terminal() {
        let notes = vec![(7, "newer".to_string(), at(20)), (7, "older".into(), at(5))];
        let got = items(std::iter::empty::<(i32, &Entry)>(), notes, [], |_| true);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].text.as_deref(), Some("newer"));
    }

    #[test]
    fn failed_needs_an_unread_note() {
        let f = entry(State::Done, true, None, 10);
        // Read already: nothing to show.
        assert!(items(vec![(1, &f)], vec![], [], |_| true).is_empty());
        let got = items(
            vec![(1, &f)],
            vec![(1, "exit 1".into(), at(11))],
            [],
            |_| true,
        );
        assert_eq!(got[0].why, Why::Failed);
    }

    #[test]
    fn failed_ranks_above_unread() {
        let f = entry(State::Done, true, None, 10);
        let notes = vec![
            (2, "newer".to_string(), at(99)),
            (1, "exit 1".into(), at(11)),
        ];
        let got = items(vec![(1, &f)], notes, [], |_| true);
        assert_eq!(got[0].surface, 1);
        assert_eq!(got[1].surface, 2);
    }

    #[test]
    fn manual_unread_without_a_note() {
        let got = items(std::iter::empty::<(i32, &Entry)>(), vec![], [5], |_| true);
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].why, got[0].text.clone()), (Why::Unread, None));
    }

    #[test]
    fn skips_what_is_not_listed() {
        let a = entry(State::Blocked, false, None, 10);
        let notes = vec![(2, "x".to_string(), at(1))];
        let got = items(vec![(1, &a)], notes, [3], |s| s == 2);
        assert_eq!(got.iter().map(|i| i.surface).collect::<Vec<_>>(), vec![2]);
    }

    #[test]
    fn blank_text_falls_back() {
        let got = items(
            std::iter::empty::<(i32, &Entry)>(),
            vec![(1, "  ".to_string(), at(1))],
            [],
            |_| true,
        );
        assert_eq!(got[0].text, None);
    }
}
