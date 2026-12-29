//! The file dialog: choosing a file to open, or a folder and name to save as. [`FileDialog`] is the model
//! (folders, entries, the choice) and [`FileDialog::build`] lays it out in a [`Ui`]; the SDK's runner shows
//! it in the app's own window, fills it from the file service (`CALL_LIST`, whose rows
//! [`parse_listing`] reads) and hands the app the path that was chosen. The dialog sees only what the app
//! itself may list: an app's permissions and path limits apply to the dialog's listing as to everything else.
use crate::ui::{Action, Column, Rect, Ui, WidgetId, ROW_H};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry { pub name: String, pub dir: bool, pub size: u64 }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Open,
    Save,
    /// A file or a folder (1.13): the Choose button takes what is selected, or the folder shown when nothing is. Enter and a
    /// double press still go into a folder.
    Any,
}

/// What the dialog wants next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Nothing yet.
    Stay,
    /// List this folder (then call [`FileDialog::show`]).
    List(String),
    /// The person chose this path.
    Chosen(String),
    Cancelled,
}

pub const LIST: WidgetId = 0xFF01;
pub const NAME: WidgetId = 0xFF02;
pub const OK: WidgetId = 0xFF03;
pub const CANCEL: WidgetId = 0xFF04;
pub const PATH: WidgetId = 0xFF05;
pub const UP: WidgetId = 0xFF06;

pub struct FileDialog {
    pub mode: Mode,
    pub dir: String,
    entries: Vec<Entry>,
    pub error: Option<String>,
}

/// `CALL_LIST` rows: kind (`d`, `a`, `f`), sphere, owner, size, name, tab-separated, one a line.
pub fn parse_listing(rows: &str) -> Vec<Entry> {
    rows.lines().filter_map(|r| {
        let f: Vec<&str> = r.split('\t').collect();
        (f.len() >= 5 && !f[4].is_empty()).then(|| Entry { name: String::from(f[4]), dir: f[0] == "d", size: f[3].parse().unwrap_or(0) })
    }).collect()
}

pub fn join(dir: &str, name: &str) -> String { if dir.ends_with('/') { format!("{}{}", dir, name) } else { format!("{}/{}", dir, name) } }
pub fn parent(dir: &str) -> String {
    match dir.trim_end_matches('/').rsplit_once('/') { Some(("", _)) | None => String::from("/"), Some((p, _)) => String::from(p) }
}

fn size_text(n: u64) -> String {
    if n < 1024 { format!("{} B", n) } else if n < 1024 * 1024 { format!("{} KiB", n / 1024) } else { format!("{} MiB", n / (1024 * 1024)) }
}

impl FileDialog {
    pub fn new(mode: Mode, dir: &str) -> FileDialog { FileDialog { mode, dir: String::from(dir), entries: Vec::new(), error: None } }

    /// The folder's entries (from [`parse_listing`]), or why it could not be listed. Folders come first,
    /// then files, each by name.
    pub fn show(&mut self, dir: &str, listing: Result<Vec<Entry>, String>, ui: &mut Ui) {
        self.dir = String::from(dir);
        match listing {
            Ok(mut e) => {
                e.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
                self.entries = e;
                self.error = None;
            }
            Err(why) => { self.entries.clear(); self.error = Some(why); }
        }
        ui.set_items(LIST, self.rows());
        ui.set_text(PATH, &match &self.error { Some(e) => ui.tf("{}: {}", &[&self.dir, &ui.tr(e)]), None => self.dir.clone() });
        if !self.entries.is_empty() { ui.select(LIST, Some(0)); }
    }
    pub fn entries(&self) -> &[Entry] { &self.entries }
    pub fn rows(&self) -> Vec<String> {
        self.entries.iter().map(|e| if e.dir { format!("{}/", e.name) } else { format!("{}    {}", e.name, size_text(e.size)) }).collect()
    }

    /// Lays the dialog out in `ui` (cleared first), `w` x `h`.
    pub fn build(&self, ui: &mut Ui, w: u32, h: u32) {
        ui.clear();
        let [up, path, list, name, cancel, ok] = self.places(w, h);
        ui.button(UP, up, ui.tr("Up"));
        ui.label(PATH, path, &self.dir);
        ui.list(LIST, list, self.rows());
        let save = self.mode == Mode::Save;
        if save { ui.text_field(NAME, name, ui.tr("File name")); }
        ui.button(CANCEL, cancel, ui.tr("Cancel"));
        ui.button(OK, ok, ui.tr(match self.mode { Mode::Open => "Open", Mode::Save => "Save", Mode::Any => "Choose" }));
        ui.focus(Some(if save { NAME } else { LIST }));
    }

    /// Fits the dialog to a window that has another size now (1.4); what was typed and chosen stays.
    pub fn fit(&self, ui: &mut Ui, w: u32, h: u32) {
        ui.resize(w, h);
        for (id, r) in [UP, PATH, LIST, NAME, CANCEL, OK].into_iter().zip(self.places(w, h)) { ui.set_rect(id, r); }
    }

    /// Where Up, the path, the list, the name, Cancel and the button that chooses go.
    fn places(&self, w: u32, h: u32) -> [Rect; 6] {
        let (w, h) = (w as i32, h as i32);
        let mut c = Column::new(12, 10, w - 24, 8);
        let top = c.row(26, 4);
        let path = Rect::new(top[1].x, top[1].y, w - 24 - top[0].w - 8, 26);
        let rows = ((h - c.y - 2 * (28 + 8) - 10) / ROW_H).max(2);
        let list = c.next(rows * ROW_H);
        let name = if self.mode == Mode::Save { c.next(28) } else { list };
        let b = c.row(28, 2);
        [top[0], path, list, name, b[0], b[1]]
    }

    /// An action from the dialog's controls.
    pub fn act(&mut self, a: &Action, ui: &Ui) -> Step {
        match a {
            Action::Pressed(CANCEL) => Step::Cancelled,
            Action::Pressed(UP) => Step::List(parent(&self.dir)),
            Action::Activated(LIST, i) => self.pick(*i, ui),
            Action::Pressed(OK) if self.mode == Mode::Any => match ui.selected(LIST).and_then(|i| self.entries.get(i)) {
                Some(e) => Step::Chosen(join(&self.dir, &e.name)),
                None if self.error.is_none() => Step::Chosen(self.dir.clone()),
                None => Step::Stay,
            },
            Action::Pressed(OK) | Action::Submitted(NAME) => {
                if self.mode == Mode::Save {
                    let name = ui.text(NAME).trim();
                    if !name.is_empty() && !name.contains('/') && name != "." && name != ".." { return Step::Chosen(join(&self.dir, name)); }
                    // An empty name and a folder selected: go into it.
                    return match ui.selected(LIST) { Some(i) if self.entries.get(i).is_some_and(|e| e.dir) => self.pick(i, ui), _ => Step::Stay };
                }
                match ui.selected(LIST) { Some(i) => self.pick(i, ui), None => Step::Stay }
            }
            _ => Step::Stay,
        }
    }

    fn pick(&self, i: usize, _ui: &Ui) -> Step {
        match self.entries.get(i) {
            Some(e) if e.dir => Step::List(join(&self.dir, &e.name)),
            // Saving: a file chosen in the list is the name to save over.
            Some(e) => Step::Chosen(join(&self.dir, &e.name)),
            None => Step::Stay,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Event, Key};
    use crate::theme::Theme;
    use alloc::vec;

    const ROWS: &str = "f\tuser\tava\t2048\tnotes.txt\nd\tuser\tava\t0\tPictures\nf\tuser\tava\t5\tapple.txt\nbad row\n";

    #[test]
    fn listings_and_paths() {
        let e = parse_listing(ROWS);
        assert_eq!(e.len(), 3);
        assert_eq!(e[1], Entry { name: "Pictures".into(), dir: true, size: 0 });
        assert_eq!(join("/home/ava", "x"), "/home/ava/x");
        assert_eq!(join("/", "x"), "/x");
        assert_eq!(parent("/home/ava"), "/home");
        assert_eq!(parent("/home"), "/");
        assert_eq!(parent("/"), "/");
    }

    #[test]
    fn open_a_file_through_a_folder() {
        let mut ui = Ui::new(360, 300, Theme::default());
        let mut d = FileDialog::new(Mode::Open, "/home/ava");
        d.build(&mut ui, 360, 300);
        d.show("/home/ava", Ok(parse_listing(ROWS)), &mut ui);
        assert_eq!(d.rows(), vec!["Pictures/", "apple.txt    5 B", "notes.txt    2 KiB"], "folders first, then by name");
        assert_eq!(ui.focused(), Some(LIST));
        // Enter on the selected folder lists it.
        let a = ui.event(&Event::Key(Key::Enter));
        assert_eq!(d.act(&a[0], &ui), Step::List("/home/ava/Pictures".into()));
        d.show("/home/ava/Pictures", Err("permission denied".into()), &mut ui);
        assert_eq!(ui.text(PATH), "/home/ava/Pictures: permission denied");
        assert_eq!(d.act(&Action::Pressed(UP), &ui), Step::List("/home/ava".into()));
        d.show("/home/ava", Ok(parse_listing(ROWS)), &mut ui);
        ui.event(&Event::Key(Key::Down));
        ui.event(&Event::Key(Key::Down));
        assert_eq!(d.act(&Action::Pressed(OK), &ui), Step::Chosen("/home/ava/notes.txt".into()));
        assert_eq!(d.act(&Action::Pressed(CANCEL), &ui), Step::Cancelled);
    }

    #[test]
    fn a_file_or_a_folder() {
        let mut ui = Ui::new(360, 300, Theme::default());
        let mut d = FileDialog::new(Mode::Any, "/home/ava");
        d.build(&mut ui, 360, 300);
        d.show("/home/ava", Ok(parse_listing(ROWS)), &mut ui);
        let a = ui.event(&Event::Key(Key::Enter));
        assert_eq!(d.act(&a[0], &ui), Step::List("/home/ava/Pictures".into()), "Enter goes in");
        assert_eq!(d.act(&Action::Pressed(OK), &ui), Step::Chosen("/home/ava/Pictures".into()));
        for c in "notes".chars() { ui.event(&Event::Key(Key::Char(c))); }
        assert_eq!(d.act(&Action::Pressed(OK), &ui), Step::Chosen("/home/ava/notes.txt".into()));
        // An empty folder is chosen itself; one that cannot be read is not.
        d.show("/home/ava/Pictures", Ok(Vec::new()), &mut ui);
        assert_eq!(d.act(&Action::Pressed(OK), &ui), Step::Chosen("/home/ava/Pictures".into()));
        d.show("/root", Err("access denied".into()), &mut ui);
        assert_eq!(d.act(&Action::Pressed(OK), &ui), Step::Stay);
    }

    #[test]
    fn save_with_a_name() {
        let mut ui = Ui::new(360, 300, Theme::default());
        let mut d = FileDialog::new(Mode::Save, "/home/ava");
        d.build(&mut ui, 360, 300);
        d.show("/home/ava", Ok(parse_listing(ROWS)), &mut ui);
        assert_eq!(ui.focused(), Some(NAME));
        assert_eq!(d.act(&Action::Pressed(OK), &ui), Step::List("/home/ava/Pictures".into()), "no name yet: into the folder");
        for c in "../x".chars() { ui.event(&Event::Key(Key::Char(c))); }
        assert_eq!(d.act(&Action::Submitted(NAME), &ui), Step::List("/home/ava/Pictures".into()), "a name with a slash is not taken");
        ui.set_text(NAME, "today.txt");
        assert_eq!(d.act(&Action::Submitted(NAME), &ui), Step::Chosen("/home/ava/today.txt".into()));
    }
}
