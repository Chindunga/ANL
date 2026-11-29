//! UDSP — Universal Directory Search Protocol.
//!
//! Every query is evaluated *for a user*. An entry is returned only if that
//! user may see it: their own private files, public directories, system
//! items (apps, settings), or everything for the single admin account.
#![no_std]
extern crate alloc;

use alloc::string::{String, ToString};
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind { Folder, Document, App, Setting }

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Visibility {
    /// Visible only to the owning user (and the admin).
    Private(String),
    /// Visible to every signed-in user.
    Public,
    /// Apps and settings: visible to everyone, read-only.
    System,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub path: String,
    pub kind: Kind,
    pub vis: Visibility,
}

#[derive(Clone, Debug)]
pub struct User { pub name: String, pub admin: bool }

impl User {
    pub fn new(name: &str, admin: bool) -> Self { Self { name: name.to_string(), admin } }
}

pub fn can_see(user: &User, e: &Entry) -> bool {
    if user.admin { return true; }
    match &e.vis {
        Visibility::Private(owner) => *owner == user.name,
        Visibility::Public | Visibility::System => true,
    }
}

#[derive(Default)]
pub struct Index { entries: Vec<Entry> }

pub struct Hit<'a> { pub entry: &'a Entry, pub score: u32 }

fn lower(s: &str) -> String { s.chars().map(|c| c.to_ascii_lowercase()).collect() }

impl Index {
    pub fn new() -> Self { Self::default() }
    pub fn len(&self) -> usize { self.entries.len() }
    pub fn is_empty(&self) -> bool { self.entries.is_empty() }

    pub fn add(&mut self, name: &str, path: &str, kind: Kind, vis: Visibility) {
        self.entries.push(Entry { name: name.to_string(), path: path.to_string(), kind, vis });
    }

    /// Every entry under `prefix` that `user` is authorised to see.
    pub fn list_under<'a>(&'a self, user: &User, prefix: &str) -> Vec<&'a Entry> {
        self.entries.iter().filter(|e| can_see(user, e) && e.path.starts_with(prefix)).collect()
    }

    /// Ranked search. Authorization is applied *before* matching, so hidden
    /// entries never influence results, ordering or counts.
    pub fn query<'a>(&'a self, user: &User, q: &str, limit: usize) -> Vec<Hit<'a>> {
        let q = lower(q.trim());
        if q.is_empty() { return Vec::new(); }
        let mut hits: Vec<Hit<'a>> = self.entries.iter()
            .filter(|e| can_see(user, e))
            .filter_map(|e| {
                let name = lower(&e.name);
                let mut score = if name.starts_with(&q) { 300 }
                    else if name.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w.starts_with(&q)) { 200 }
                    else if name.contains(&q) { 100 }
                    else if lower(&e.path).contains(&q) { 40 }
                    else { return None };
                if matches!(e.kind, Kind::App) { score += 50; }
                if matches!(e.vis, Visibility::Private(_)) { score += 10; }
                Some(Hit { entry: e, score })
            })
            .collect();
        hits.sort_by(|a, b| b.score.cmp(&a.score).then(a.entry.name.cmp(&b.entry.name)));
        hits.truncate(limit);
        hits
    }
}

/// Seed index used until the VFS feeds UDSP directly.
pub fn demo_index() -> Index {
    use Kind::*;
    let mut i = Index::new();
    let alice = || Visibility::Private("alice".into());
    let bob = || Visibility::Private("bob".into());
    let admin = || Visibility::Private("admin".into());
    i.add("Documents", "/home/alice/Documents", Folder, alice());
    i.add("report.txt", "/home/alice/Documents/report.txt", Document, alice());
    i.add("Q3 report draft.md", "/home/alice/Documents/Q3 report draft.md", Document, alice());
    i.add("notes.md", "/home/alice/notes.md", Document, alice());
    i.add("budget.csv", "/home/alice/budget.csv", Document, alice());
    i.add("private.txt", "/home/alice/private.txt", Document, alice());
    i.add("aurora-os", "/home/alice/Projects/aurora-os", Folder, alice());
    i.add("Downloads", "/home/alice/Downloads", Folder, alice());
    i.add("Pictures", "/home/alice/Pictures", Folder, alice());
    i.add("todo.txt", "/home/alice/todo.txt", Document, alice());
    i.add("report-final.txt", "/home/bob/report-final.txt", Document, bob());
    i.add("diary.txt", "/home/bob/diary.txt", Document, bob());
    i.add("Pictures", "/home/bob/Pictures", Folder, bob());
    i.add("audit report.txt", "/root/audit report.txt", Document, admin());
    i.add("welcome.txt", "/public/welcome.txt", Document, Visibility::Public);
    i.add("Annual report 2026.pdf", "/public/Reports/Annual report 2026.pdf", Document, Visibility::Public);
    i.add("Reports", "/public/Reports", Folder, Visibility::Public);
    i.add("roadmap.md", "/public/Team/roadmap.md", Document, Visibility::Public);
    for app in ["Files", "Terminal", "Find", "Settings", "Notes"] {
        let mut p = String::from("/apps/"); p.push_str(app);
        i.add(app, &p, App, Visibility::System);
    }
    for s in ["Display", "Keyboard", "Users & Privacy", "Network", "Reports & Diagnostics"] {
        let mut p = String::from("settings://"); p.push_str(s);
        i.add(s, &p, Setting, Visibility::System);
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;
    fn paths(i: &Index, u: &User, q: &str) -> Vec<String> {
        i.query(u, q, 50).iter().map(|h| h.entry.path.clone()).collect()
    }
    #[test]
    fn alice_sees_own_and_public_only() {
        let i = demo_index();
        let p = paths(&i, &User::new("alice", false), "report");
        assert!(p.iter().any(|x| x == "/home/alice/Documents/report.txt"));
        assert!(p.iter().any(|x| x == "/public/Reports/Annual report 2026.pdf"));
        assert!(!p.iter().any(|x| x.starts_with("/home/bob")));
        assert!(!p.iter().any(|x| x.starts_with("/root")));
    }
    #[test]
    fn bob_cannot_see_alice() {
        let i = demo_index();
        let p = paths(&i, &User::new("bob", false), "report");
        assert!(p.iter().any(|x| x == "/home/bob/report-final.txt"));
        assert!(!p.iter().any(|x| x.starts_with("/home/alice")));
    }
    #[test]
    fn admin_sees_everything() {
        let i = demo_index();
        let p = paths(&i, &User::new("admin", true), "report");
        assert!(p.iter().any(|x| x.starts_with("/home/alice")));
        assert!(p.iter().any(|x| x.starts_with("/home/bob")));
        assert!(p.iter().any(|x| x.starts_with("/root")));
    }
    #[test]
    fn unknown_user_sees_only_public_and_system() {
        let i = demo_index();
        let u = User::new("mallory", false);
        assert!(i.query(&u, "txt", 50).iter().all(|h| !matches!(h.entry.vis, Visibility::Private(_))));
    }
    #[test]
    fn listing_respects_isolation() {
        let i = demo_index();
        assert!(i.list_under(&User::new("bob", false), "/home/alice").is_empty());
        assert!(!i.list_under(&User::new("alice", false), "/home/alice").is_empty());
        assert!(!i.list_under(&User::new("admin", true), "/home/alice").is_empty());
    }
    #[test]
    fn empty_query_returns_nothing() {
        assert!(demo_index().query(&User::new("alice", false), "  ", 10).is_empty());
    }
    #[test]
    fn prefix_ranks_first() {
        let i = demo_index();
        let h = i.query(&User::new("alice", false), "report", 10);
        assert_eq!(h[0].entry.name, "report.txt");
    }
}
