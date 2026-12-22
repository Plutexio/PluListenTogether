//! The sessions the user has been in, so they can be entered again with one
//! click. They are kept in the settings, newest first.

use std::fmt;

use serde::{Deserialize, Serialize};

/// How many sessions are kept; also the most one status request may ask about.
pub const MAX_REMEMBERED: usize = plulistentogether_protocol::MAX_STATUS_IDS;
/// How many of the live ones are shown.
pub const MAX_SHOWN: usize = 5;

#[derive(Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RecentSession {
    pub server_url: String,
    pub name: String,
    /// Kept in clear text in the private settings file, like the server key.
    pub password: String,
    pub room_id: String,
}

/// Hides the password and the room id, so they never end up in a log.
impl fmt::Debug for RecentSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecentSession")
            .field("server_url", &self.server_url)
            .field("name", &self.name)
            .field("password", &"…")
            .field("room_id", &"…")
            .finish()
    }
}

/// Session names are case-insensitive, as on the server.
fn is_session(entry: &RecentSession, server_url: &str, name: &str) -> bool {
    entry.server_url.trim() == server_url.trim()
        && entry.name.trim().to_lowercase() == name.trim().to_lowercase()
}

/// Puts `entry` first, replacing what was known about the same session.
pub fn remember(list: &mut Vec<RecentSession>, entry: RecentSession) {
    list.retain(|e| {
        let same_room =
            e.server_url.trim() == entry.server_url.trim() && e.room_id == entry.room_id;
        !same_room && !is_session(e, &entry.server_url, &entry.name)
    });
    list.insert(0, entry);
    list.truncate(MAX_REMEMBERED);
}

/// The id to recreate the session `name` with, so that the others who remember
/// it find it again.
pub fn room_id_for<'a>(list: &'a [RecentSession], server_url: &str, name: &str) -> Option<&'a str> {
    list.iter()
        .find(|e| is_session(e, server_url, name))
        .map(|e| e.room_id.as_str())
}

pub fn forget(list: &mut Vec<RecentSession>, room_id: &str) {
    list.retain(|e| e.room_id != room_id);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(server: &str, name: &str, password: &str, room_id: &str) -> RecentSession {
        RecentSession {
            server_url: server.into(),
            name: name.into(),
            password: password.into(),
            room_id: room_id.into(),
        }
    }

    fn names(list: &[RecentSession]) -> Vec<&str> {
        list.iter().map(|e| e.name.as_str()).collect()
    }

    #[test]
    fn remember_moves_to_front_and_replaces_password() {
        let mut list = Vec::new();
        remember(&mut list, entry("wss://h/ws", "Room", "old-password", "a"));
        remember(&mut list, entry("wss://h/ws", "other", "p", "b"));
        remember(
            &mut list,
            entry(" wss://h/ws ", " room ", "new-password", "c"),
        );
        assert_eq!(names(&list), [" room ", "other"]);
        assert_eq!(list[0].password, "new-password");
    }

    #[test]
    fn remember_replaces_the_same_room_under_another_name() {
        let mut list = Vec::new();
        remember(&mut list, entry("wss://h/ws", "old name", "p", "a"));
        remember(&mut list, entry("wss://h/ws", "new name", "p", "a"));
        assert_eq!(names(&list), ["new name"]);
    }

    #[test]
    fn same_name_on_other_server_is_separate() {
        let mut list = Vec::new();
        remember(&mut list, entry("wss://a/ws", "room", "p", "a"));
        remember(&mut list, entry("wss://b/ws", "room", "p", "a"));
        assert_eq!(list.len(), 2);
    }

    #[test]
    fn remember_keeps_twenty() {
        let mut list = Vec::new();
        for i in 0..25 {
            remember(
                &mut list,
                entry("wss://h/ws", &format!("s{i}"), "p", &i.to_string()),
            );
        }
        assert_eq!(list.len(), MAX_REMEMBERED);
        assert_eq!(list[0].name, "s24");
        assert_eq!(list[MAX_REMEMBERED - 1].name, "s5");
    }

    #[test]
    fn room_id_for_ignores_case() {
        let list = vec![entry("wss://h/ws", "Wieczór", "p", "a")];
        assert_eq!(room_id_for(&list, "wss://h/ws ", " WIECZÓR"), Some("a"));
        assert_eq!(room_id_for(&list, "wss://x/ws", "Wieczór"), None);
        assert_eq!(room_id_for(&list, "wss://h/ws", "noc"), None);
    }

    #[test]
    fn forget_removes_only_that_one() {
        let mut list = vec![
            entry("wss://h/ws", "a", "p", "1"),
            entry("wss://h/ws", "b", "p", "2"),
        ];
        forget(&mut list, "1");
        assert_eq!(names(&list), ["b"]);
    }

    #[test]
    fn debug_hides_secrets() {
        let shown = format!("{:?}", entry("wss://h/ws", "room", "hunter2-pw", "c0ffee"));
        assert!(shown.contains("room"), "{shown}");
        assert!(
            !shown.contains("hunter2-pw") && !shown.contains("c0ffee"),
            "{shown}"
        );
    }
}
