//! The accessibility tree: what is on the screen, as roles, names, states and positions, for the screen
//! reader and for tests.
//!
//! The desktop builds the tree from its own state ([`crate::desktop::Desktop::a11y_tree`]) whenever it is
//! asked, so it cannot go out of step with what is drawn. Exactly one node carries [`FOCUSED`]: the one
//! keyboard input goes to. The screen reader announces that node whenever it changes.
//!
//! Secrets never enter the tree: a PIN or password field reports how many characters it holds, not what
//! they are, and the terminal's command line reports its length (commands can carry a PIN).
use crate::desktop::Rect;
use crate::sysabi::SURF_ACCESS_MAX;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use intl::{msg, Locale, Msg};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role { Desktop, MenuBar, Toolbar, Button, Window, Search, List, ListItem, Dialog, TextField, Status, Tab, CheckBox, Slider,
    /// In program windows, and the first two in a quick look.
    Label, Image, Menu, MenuItem, Choice }

impl Role {
    /// The role's name in English (tree dumps and tests).
    pub fn id(self) -> &'static str {
        match self {
            Role::Desktop => "desktop", Role::MenuBar => "menubar", Role::Toolbar => "toolbar", Role::Button => "button",
            Role::Window => "window", Role::Search => "search", Role::List => "list", Role::ListItem => "listitem",
            Role::Dialog => "dialog", Role::TextField => "textfield", Role::Status => "status", Role::Tab => "tab",
            Role::CheckBox => "checkbox", Role::Slider => "slider",
            Role::Label => "label", Role::Image => "image", Role::Menu => "menu", Role::MenuItem => "menuitem", Role::Choice => "choice",
        }
    }
    /// The role a program names. The desktop, its windows and its dialogs are none of a program's.
    fn of_program(id: &str) -> Option<Role> {
        use Role::*;
        [Label, Button, CheckBox, TextField, List, ListItem, Choice, Slider, Image, MenuBar, Menu, MenuItem, Tab, Toolbar, Status, Search].into_iter().find(|r| r.id() == id)
    }
    /// The role's name in the locale's language, as the screen reader says it.
    pub fn spoken(self, l: &Locale) -> &'static str {
        match self {
            Role::MenuBar => msg(l, Msg::RoleMenuBar), Role::Toolbar => msg(l, Msg::RoleToolbar), Role::Button => msg(l, Msg::RoleButton), Role::Tab => msg(l, Msg::RoleTab),
            Role::Window => msg(l, Msg::RoleWindow), Role::Search => msg(l, Msg::RoleSearch), Role::List => msg(l, Msg::RoleList),
            Role::ListItem => msg(l, Msg::RoleListItem), Role::Dialog => msg(l, Msg::RoleDialog), Role::TextField => msg(l, Msg::RoleTextField),
            Role::Status => msg(l, Msg::RoleStatus), Role::CheckBox => msg(l, Msg::RoleCheckBox), Role::Slider => msg(l, Msg::RoleSlider),
            Role::Image => msg(l, Msg::RoleImage), Role::Menu => msg(l, Msg::RoleMenu), Role::MenuItem => msg(l, Msg::RoleMenuItem), Role::Choice => msg(l, Msg::RoleChoice),
            Role::Desktop | Role::Label => "",
        }
    }
}

pub const FOCUSED: u8 = 1;
pub const SELECTED: u8 = 2;
pub const MINIMIZED: u8 = 4;
pub const CHECKED: u8 = 8;
pub const UNCHECKED: u8 = 16;
/// It cannot be used now.
pub const DISABLED: u8 = 32;
/// The name, or the value, is the person's content in a program: it is said and shown, never logged.
pub const OWN_NAME: u8 = 64;
pub const OWN_VALUE: u8 = 128;

/// Whether something is said for itself, not only when the keyboard comes to it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Live {
    #[default] No,
    /// Its value goes on changing (a clock, a load): it is not said again for that.
    Quiet,
    /// It is said when it appears or changes, wherever the keyboard is in its window: what came of something.
    Said,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub role: Role,
    pub name: String,
    pub value: String,
    pub states: u8,
    pub bounds: Rect,
    /// (position, count) within its group, 1-based.
    pub pos: Option<(u32, u32)>,
    pub live: Live,
    pub children: Vec<Node>,
}

impl Node {
    pub fn new(role: Role, name: impl Into<String>, bounds: Rect) -> Node {
        Node { role, name: name.into(), value: String::new(), states: 0, bounds, pos: None, live: Live::No, children: Vec::new() }
    }
    pub fn value(mut self, v: impl Into<String>) -> Node { self.value = v.into(); self }
    pub fn states(mut self, s: u8) -> Node { self.states |= s; self }
    pub fn pos(mut self, i: usize, n: usize) -> Node { self.pos = Some((i as u32 + 1, n as u32)); self }
    pub fn live(mut self, l: Live) -> Node { self.live = l; self }
    pub fn child(mut self, c: Node) -> Node { self.children.push(c); self }

    /// The focused node (depth first; the deepest wins).
    pub fn focused(&self) -> Option<&Node> {
        for c in &self.children { if let Some(f) = c.focused() { return Some(f); } }
        (self.states & FOCUSED != 0).then_some(self)
    }

    /// The windows and dialogs the focused node is in, the outermost first, and the tab of them that is open: what a person
    /// hears before it when they come there.
    pub fn way(&self) -> Vec<&Node> {
        fn go<'a>(n: &'a Node, out: &mut Vec<&'a Node>) -> bool {
            let Some(next) = n.children.iter().find(|c| c.count_focused() > 0) else { return n.states & FOCUSED != 0 };
            if matches!(n.role, Role::Window | Role::Dialog) {
                out.push(n);
                if next.role != Role::Tab { out.extend(n.children.iter().find(|c| c.role == Role::Tab && c.states & SELECTED != 0)); }
            }
            go(next, out)
        }
        let mut out = Vec::new();
        if go(self, &mut out) { out } else { Vec::new() }
    }

    /// What is said for itself in it.
    pub fn messages(&self) -> Vec<&Node> {
        let mut v: Vec<&Node> = self.children.iter().flat_map(|c| c.messages()).collect();
        if self.live == Live::Said && !self.name.is_empty() { v.insert(0, self); }
        v
    }

    pub fn count_focused(&self) -> usize { (self.states & FOCUSED != 0) as usize + self.children.iter().map(|c| c.count_focused()).sum::<usize>() }

    /// Where a text control's caret is, in that control: a label that says nothing.
    pub fn caret(bounds: Rect) -> Node { Node::new(Role::Label, "", bounds) }
    pub fn is_caret(&self) -> bool { self.role == Role::Label && self.name.is_empty() && self.value.is_empty() && self.children.is_empty() }

    pub fn find(&self, role: Role, name: &str) -> Option<&Node> {
        if self.role == role && self.name == name { return Some(self); }
        self.children.iter().find_map(|c| c.find(role, name))
    }

    /// One line per node, indented by depth: `role "name" value [states] (i/n)`.
    pub fn lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        self.walk(0, &mut out);
        out
    }
    fn walk(&self, depth: usize, out: &mut Vec<String>) {
        let mut l = format!("{:w$}{} \"{}\"", "", self.role.id(), if self.states & OWN_NAME != 0 { HIDDEN } else { &self.name }, w = depth * 2);
        if !self.value.is_empty() { l.push_str(&format!(" = \"{}\"", if self.states & OWN_VALUE != 0 { HIDDEN } else { &self.value })); }
        let mut st = Vec::new();
        if self.states & FOCUSED != 0 { st.push("focused"); }
        if self.states & SELECTED != 0 { st.push("selected"); }
        if self.states & MINIMIZED != 0 { st.push("minimized"); }
        if self.states & CHECKED != 0 { st.push("checked"); }
        if self.states & UNCHECKED != 0 { st.push("unchecked"); }
        if self.states & DISABLED != 0 { st.push("disabled"); }
        if !st.is_empty() { l.push_str(&format!(" [{}]", st.join(", "))); }
        if let Some((i, n)) = self.pos { l.push_str(&format!(" ({}/{})", i, n)); }
        out.push(l);
        for c in &self.children { c.walk(depth + 1, out); }
    }

    /// What the screen reader says for this node: name, role, value, state, position.
    pub fn announce(&self, l: &Locale) -> String { self.said(l, 0) }
    /// The same for the log: without what is the person's content.
    pub fn announce_logged(&self, l: &Locale) -> String { self.said(l, self.states) }
    /// The same as far as it is compared with what was said last: a value that goes on changing does not count.
    pub fn announce_same(&self, l: &Locale) -> String { self.said(l, if self.live == Live::Quiet { OWN_VALUE } else { 0 }) }
    /// A message, without its role.
    pub fn announce_message(&self) -> String { if self.value.is_empty() { self.name.clone() } else { format!("{}: {}", self.name, self.value) } }
    fn said(&self, l: &Locale, without: u8) -> String {
        let mut parts: Vec<String> = Vec::new();
        if !self.name.is_empty() && without & OWN_NAME == 0 { parts.push(self.name.clone()); }
        let role = self.role.spoken(l);
        if !role.is_empty() { parts.push(String::from(role)); }
        if !self.value.is_empty() && without & OWN_VALUE == 0 { parts.push(self.value.clone()); }
        if self.states & SELECTED != 0 { parts.push(String::from(msg(l, Msg::Selected))); }
        if self.states & CHECKED != 0 { parts.push(String::from(msg(l, Msg::Checked))); }
        if self.states & UNCHECKED != 0 { parts.push(String::from(msg(l, Msg::Unchecked))); }
        if self.states & DISABLED != 0 { parts.push(String::from(msg(l, Msg::Disabled))); }
        if let Some((i, n)) = self.pos { parts.push(intl::position(l, i as u64, n as u64)); }
        parts.join(", ")
    }
}

/// In a `reader:` line of the desktop's trace: what follows is said in place of what is before, and is not logged.
pub const UNLOGGED: char = '\u{1f}';

/// In place of the person's content where it could be logged.
const HIDDEN: &str = "\u{2026}";

/// What of a program's description counts: controls, how deep they are, and characters of a name or value.
const NODES_MAX: usize = 128;
const DEPTH_MAX: usize = 4;
const TEXT_MAX: usize = 160;

/// At most [`TEXT_MAX`] characters, on one line.
fn plain(s: &str) -> String { s.chars().take(TEXT_MAX).map(|c| if c.is_control() { ' ' } else { c }).collect() }

/// A program's controls as `SURF_ACCESS` takes them (the format is in `abi/syscall.rs`). When there are too many, the
/// last ones are left out, but not the one with the keyboard or what it is in.
pub fn encode(nodes: &[Node]) -> String {
    fn put(n: &Node, depth: usize, out: &mut Vec<(bool, String)>) -> bool {
        let at = out.len();
        let (b, (i, k)) = (n.bounds, n.pos.unwrap_or((0, 0)));
        out.push((false, format!("{} {} {} {} {} {} {} {} {}\t{}\t{}\n", depth, n.role.id(), n.states, b.x as i32, b.y as i32, b.w as i32, b.h as i32, i, k, plain(&n.name), plain(&n.value))));
        let mut needed = n.states & FOCUSED != 0;
        if depth + 1 < DEPTH_MAX { for c in &n.children { needed |= put(c, depth + 1, out); } }
        out[at].0 = needed;
        needed
    }
    let mut lines = Vec::new();
    for n in nodes { put(n, 0, &mut lines); }
    let (mut size, mut many) = (lines.iter().map(|l| l.1.len()).sum::<usize>(), lines.len());
    // From the end, so that what a control is in goes after it.
    for l in lines.iter_mut().rev() {
        if size <= SURF_ACCESS_MAX && many <= NODES_MAX { break; }
        if !l.0 { size -= l.1.len(); many -= 1; l.1.clear(); }
    }
    lines.into_iter().map(|l| l.1).collect()
}

/// What a program says is in its window of `w` x `h` pixels, at (0, 0). Nothing in it is trusted: None when a line is not
/// in the format; at most one control has the keyboard.
pub fn decode(text: &str, w: usize, h: usize) -> Option<Vec<Node>> {
    if text.len() > SURF_ACCESS_MAX || text.lines().count() > NODES_MAX { return None; }
    // The controls being filled, one per depth.
    let mut open: Vec<Node> = Vec::new();
    let mut out: Vec<Node> = Vec::new();
    fn close(open: &mut Vec<Node>, out: &mut Vec<Node>, to: usize) {
        while open.len() > to {
            let Some(n) = open.pop() else { return };
            match open.last_mut() { Some(p) => p.children.push(n), None => out.push(n) }
        }
    }
    let mut focused = false;
    for line in text.lines() {
        let mut parts = line.splitn(3, '\t');
        let mut f = parts.next()?.split(' ');
        let (name, value) = (parts.next()?, parts.next()?);
        let depth: usize = f.next()?.parse().ok()?;
        let role = Role::of_program(f.next()?)?;
        let mut states: u8 = f.next()?.parse().ok()?;
        let mut n = [0i32; 6];
        for v in &mut n { *v = f.next()?.parse().ok()?; }
        if f.next().is_some() || depth >= DEPTH_MAX || depth > open.len() { return None; }
        close(&mut open, &mut out, depth);
        if states & FOCUSED != 0 && core::mem::replace(&mut focused, true) { states &= !FOCUSED; }
        let side = |a: i32, len: i32, most: usize| { let a0 = a.clamp(0, most as i32); (a0 as f32, (a.saturating_add(len.max(0)).clamp(a0, most as i32) - a0) as f32) };
        let ((x, bw), (y, bh)) = (side(n[0], n[2], w), side(n[1], n[3], h));
        let mut node = Node::new(role, plain(name), Rect::new(x, y, bw, bh)).value(plain(value)).states(states & !MINIMIZED);
        if n[4] > 0 && n[4] <= n[5] { node.pos = Some((n[4] as u32, n[5] as u32)); }
        open.push(node);
    }
    close(&mut open, &mut out, 0);
    Some(out)
}

/// A secret field's value: how many characters, never the characters.
pub fn secret_value(chars: usize) -> String { format!("{} character{}", chars, if chars == 1 { "" } else { "s" }) }

#[cfg(test)]
mod tests {
    use super::*;

    fn r() -> Rect { Rect::new(0.0, 0.0, 10.0, 10.0) }

    #[test] fn focus_and_announcement() {
        let t = Node::new(Role::Desktop, "AuroraOS", r())
            .child(Node::new(Role::Toolbar, "Shelf", r())
                .child(Node::new(Role::Button, "Files", r()).pos(0, 6))
                .child(Node::new(Role::Button, "Terminal", r()).pos(1, 6).states(FOCUSED)))
            .child(Node::new(Role::Window, "Files", r()));
        assert_eq!(t.count_focused(), 1);
        let f = t.focused().unwrap();
        assert_eq!(f.name, "Terminal");
        assert_eq!(f.announce(&intl::DEFAULT), "Terminal, button, 2 of 6");
        let de = intl::find("de").unwrap();
        assert_eq!(f.announce(&de), "Terminal, Schaltfläche, 2 von 6");
        let lines = t.lines();
        assert_eq!(lines[3], "    button \"Terminal\" [focused] (2/6)");
        assert!(t.find(Role::Window, "Files").is_some());
    }

    #[test] fn a_program_describes_its_window() {
        let at = |x: f32| Rect::new(x, 2.0, 50.0, 20.0);
        let nodes = [
            Node::new(Role::MenuBar, "", at(0.0)).child(Node::new(Role::Menu, "File", at(0.0)).pos(0, 2)).child(Node::new(Role::Menu, "Edit", at(50.0)).pos(1, 2)),
            Node::new(Role::TextField, "Name", at(10.0)).value("3 characters").states(FOCUSED),
            Node::new(Role::List, "", at(20.0)).child(Node::new(Role::ListItem, "Dear diary", at(20.0)).states(SELECTED | OWN_NAME).pos(4, 9)),
            Node::new(Role::Choice, "Size", at(30.0)).value("Large").states(OWN_VALUE | DISABLED),
        ];
        let text = encode(&nodes);
        assert_eq!(text.lines().nth(3), Some("0 textfield 1 10 2 50 20 0 0\tName\t3 characters"));
        assert_eq!(decode(&text, 400, 300).as_deref(), Some(&nodes[..]));
        // The person's content is said, and is in neither the tree's lines nor the log.
        let item = &nodes[2].children[0];
        assert_eq!(item.announce(&intl::DEFAULT), "Dear diary, list item, selected, 5 of 9");
        assert_eq!(item.announce_logged(&intl::DEFAULT), "list item, selected, 5 of 9");
        assert_eq!(item.lines(), ["listitem \"\u{2026}\" [selected] (5/9)"]);
        assert_eq!(nodes[3].announce(&intl::DEFAULT), "Size, choice, Large, not available");
        assert_eq!(nodes[3].announce_logged(&intl::DEFAULT), "Size, choice, not available");
        // Outside the window, a line break in a name, two with the keyboard: put right.
        let odd = "0 button 1 -10 290 50 50 0 0\tA\u{7}b\t\n0 button 5 0 0 9999 9 3 2\tC\t\n";
        let t = decode(odd, 400, 300).unwrap();
        assert_eq!((t[0].name.as_str(), t[0].bounds, t[0].states), ("A b", Rect::new(0.0, 290.0, 40.0, 10.0), FOCUSED));
        assert_eq!((t[1].states, t[1].pos, t[1].bounds.w), (0, None, 400.0));
        for bad in ["x", "0 window 0 0 0 9 9 0 0\tA\t", "1 button 0 0 0 9 9 0 0\tA\t", "0 button 256 0 0 9 9 0 0\tA\t", "0 button 0 0 0 9 9 0\tA\t", "0 button 0 0 0 9 9 0 0 1\tA\t", "0 button 0 0 0 9 9 0 0\tA"] {
            assert_eq!(decode(bad, 400, 300), None, "{bad:?}");
        }
        // Too much: the last ones go, never the one with the keyboard and its list.
        let many = [Node { children: (0..300).map(|i| Node::new(Role::ListItem, format!("Item {i}"), at(0.0)).states(if i == 290 { FOCUSED } else { 0 })).collect(), ..Node::new(Role::List, "All", at(0.0)) }];
        let text = encode(&many);
        assert!(text.len() <= SURF_ACCESS_MAX && text.lines().count() <= NODES_MAX);
        let back = decode(&text, 400, 300).unwrap();
        assert_eq!((back.len(), back[0].name.as_str(), back[0].focused().map(|n| n.name.as_str())), (1, "All", Some("Item 290")));
        assert_eq!(back[0].children[5].name, "Item 5");
    }

    #[test] fn states_are_spoken() {
        let n = Node::new(Role::CheckBox, "High contrast", r()).states(CHECKED | FOCUSED);
        assert_eq!(n.announce(&intl::DEFAULT), "High contrast, check box, checked");
        let s = Node::new(Role::TextField, "PIN", r()).value(secret_value(4));
        assert_eq!(s.announce(&intl::DEFAULT), "PIN, text field, 4 characters");
    }
}
