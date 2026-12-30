//! The windows of last time: whoever wants it (`wins reopen on`, Settings > Appearance) finds their windows again when they
//! sign in after a restart, where they were and with what they showed. What is open is kept in the person's home while they
//! work; programs are started again one after another, and never take the keyboard from a window the person uses meanwhile.
use super::place::Spot;
use super::*;

/// Where it is kept, in the person's home.
pub const FILE: &str = ".aura-windows";
/// How long after a change it is written.
const WRITE_MS: u64 = 2_000;
/// How long the window of a program that was started is waited for before the next one is.
const WAIT_MS: u64 = 10_000;
/// Windows kept at most.
const MOST: usize = 24;
/// How much of a window's title bar stays within reach.
const REACH: f32 = 120.0;

#[derive(Clone, Debug, PartialEq)]
enum What { Own(App), Program(String) }

/// A window as it is kept: `r` is where it is, or was before it filled `spot`. `doc`: the folder, file or page it shows.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Row { what: What, doc: String, r: Rect, spot: Option<Spot>, desk: u8, min: bool }

#[derive(Default)]
pub(super) struct Again {
    /// Who signed in here (their windows are kept, not those of whom they became in the Terminal).
    who: String,
    /// Nothing is kept or opened any more: the machine goes off, or the desktop failed (perhaps over one of these windows).
    still: bool,
    /// What was written last, how the windows were then, and when they are to be written again.
    kept: String,
    mark: u64,
    due: Option<u64>,
    /// Programs still to be started, the one whose window is waited for (and until when), and which place from below the
    /// windows had that are back already.
    left: Vec<(usize, Row)>,
    waiting: Option<(usize, Row, u64)>,
    ranks: Vec<(App, usize)>,
}

impl Again {
    fn busy(&self) -> bool { !self.left.is_empty() || self.waiting.is_some() }
}

const SPOTS: [(Spot, char); 7] = [(Spot::Full, 'f'), (Spot::Left, 'l'), (Spot::TopLeft, 'a'), (Spot::BottomLeft, 'b'), (Spot::Right, 'r'), (Spot::TopRight, 'c'), (Spot::BottomRight, 'd')];

/// One line for a window: desktop, `-` if it is minimised, what it fills, its place and size, whose it is, and after a tab
/// what it shows.
fn write(desk: u8, rows: &[Row]) -> String {
    let mut out = format!("desk {}\n", desk);
    for r in rows {
        let spot = r.spot.and_then(|s| SPOTS.iter().find(|x| x.0 == s)).map_or('.', |x| x.1);
        let (kind, name) = match &r.what { What::Own(a) => ("own", a.name()), What::Program(p) => ("app", p.as_str()) };
        out.push_str(&format!("{} {} {} {} {} {} {} {} {}\t{}\n", r.desk, if r.min { '-' } else { '+' }, spot, r.r.x as i32, r.r.y as i32, r.r.w as i32, r.r.h as i32, kind, name, r.doc));
    }
    out
}

/// None if this is no such list. A line that says nothing sensible is left out.
fn read(text: &str) -> Option<(u8, Vec<Row>)> {
    let mut lines = text.lines();
    let desk = lines.next()?.strip_prefix("desk ")?.parse().ok().filter(|d| *d < desks::DESKS)?;
    Some((desk, lines.filter_map(row).take(MOST).collect()))
}
fn row(l: &str) -> Option<Row> {
    let (head, doc) = l.split_once('\t')?;
    let mut f = head.splitn(9, ' ');
    let desk = f.next()?.parse().ok().filter(|d| *d < desks::DESKS)?;
    let min = match f.next()? { "-" => true, "+" => false, _ => return None };
    let spot = match f.next()? { "." => None, s => Some(SPOTS.iter().find(|x| s.len() == 1 && s.starts_with(x.1))?.0) };
    let mut n = || f.next()?.parse::<i32>().ok().filter(|v| (-32768..=32767).contains(v)).map(|v| v as f32);
    let r = Rect::new(n()?, n()?, n()?, n()?);
    if r.w < 1.0 || r.h < 1.0 || doc.contains(char::is_control) { return None; }
    let what = match (f.next()?, f.next()?) {
        ("own", name) => What::Own(App::from_name(name)?),
        ("app", name) if apppkg::valid_name(name) && (doc.is_empty() || doc.starts_with('/')) => What::Program(String::from(name)),
        _ => return None,
    };
    Some(Row { what, doc: String::from(doc), r, spot, desk, min })
}

impl Desktop {
    // ------------------------------------------------------------ keeping

    /// What the window shows, if that can be shown again.
    fn shows(&self, app: App) -> String {
        match app {
            App::Files => self.files.path.clone(),
            App::Notes => self.notes.path.clone(),
            App::Settings => format!("{}", self.settings.page),
            App::Client(slot) => self.clients.iter().find(|c| c.slot == slot).map(|c| c.doc.clone()).unwrap_or_default(),
            _ => String::new(),
        }
    }

    /// The windows as they are, the lowest first. Not the Player: what it played would start to play again, or be missing.
    fn again_rows(&self) -> Vec<Row> {
        let mut v: Vec<Row> = Vec::new();
        for w in &self.wins {
            let what = match w.app {
                App::Player => continue,
                App::Client(slot) => match self.clients.iter().find(|c| c.slot == slot) { Some(c) if !c.prog.is_empty() => What::Program(c.prog.clone()), _ => continue },
                a => What::Own(a),
            };
            let doc = self.shows(w.app);
            // A program with several windows and no file of its own in them is started once.
            if doc.is_empty() && v.iter().any(|r| r.what == what && r.doc.is_empty()) { continue; }
            if doc.contains(char::is_control) { continue; }
            let (r, spot) = w.placed.map_or((w.r, None), |(r, s)| (r, Some(s)));
            v.push(Row { what, doc, r, spot, desk: w.desk, min: if w.desk == self.desk { w.min } else { w.min_there } });
        }
        let n = v.len();
        v.split_off(n.saturating_sub(MOST))
    }

    /// A number for how the windows are: another one means that something about them changed. (Asked after every event, so
    /// nothing is allocated for it.)
    fn again_mark(&self) -> u64 {
        let mut h = 0xCBF2_9CE4_8422_2325u64;
        let mut add = |b: &[u8]| for x in b { h = (h ^ *x as u64).wrapping_mul(0x100_0000_01B3); };
        add(&[self.desk]);
        for w in &self.wins {
            let r = w.placed.map_or(w.r, |p| p.0);
            for v in [r.x, r.y, r.w, r.h] { add(&(v as i32).to_le_bytes()); }
            add(&[w.desk, w.min as u8, w.min_there as u8, w.placed.map_or(0, |p| 1 + p.1 as u8)]);
            match w.app {
                App::Client(slot) => if let Some(c) = self.clients.iter().find(|c| c.slot == slot) { add(c.prog.as_bytes()); add(&[0]); add(c.doc.as_bytes()); },
                a => add(a.name().as_bytes()),
            }
            add(&[0xFF]);
        }
        add(self.files.path.as_bytes()); add(&[0]); add(self.notes.path.as_bytes()); add(&[self.settings.page as u8]);
        h
    }

    fn again_keeps(&self) -> bool { self.settings.look.again && !self.again.still && self.again.who == self.user && self.locked.is_none() && !self.again.busy() }

    /// When there is something to do: a program to start, or windows to write down.
    pub(super) fn again_due(&mut self) -> Option<u64> {
        if self.locked.is_some() || self.again.still { return None; }
        if let Some(w) = &self.again.waiting { return Some(w.2); }
        if self.again.busy() { return Some(0); }
        if !self.again_keeps() { return None; }
        if self.again.due.is_none() && self.again_mark() != self.again.mark { self.again.due = Some(self.now + WRITE_MS); }
        self.again.due
    }

    /// Writes down which windows are open, if that is wanted and something changed.
    pub(super) fn again_keep(&mut self, p: &mut dyn Provider) {
        if !self.again_keeps() { return; }
        (self.again.due, self.again.mark) = (None, self.again_mark());
        let rows = self.again_rows();
        let text = write(self.desk, &rows);
        if text == self.again.kept { return; }
        match p.keep_windows(&text) {
            Ok(()) => { self.trace.push(format!("windows: {} kept for the next sign-in", rows.len())); self.again.kept = text; }
            Err(e) => self.trace.push(format!("windows: not kept: {}", e)),
        }
    }

    /// The machine goes off or starts again: this is what was open, whatever ends from now on.
    pub fn leaving(&mut self, p: &mut dyn Provider) {
        self.again_keep(p);
        self.again.still = true;
    }

    /// The desktop failed and this is a new one: nothing opens by itself, and what is kept stays for the next start.
    pub(super) fn again_never(&mut self) { self.again.still = true; }

    /// `wins reopen on|off`, and what the person kept.
    pub(super) fn again_set(&mut self, on: bool, p: &mut dyn Provider) {
        self.settings.look.again = on;
        (self.again.mark, self.again.due) = (0, None);
        self.again.kept.clear();
        // Nobody needs to know any longer what was open.
        if !on { if let Err(e) = p.keep_windows("") { self.trace.push(format!("windows: the list stays: {}", e)); } }
        self.mark_content(App::Settings);
    }

    // ------------------------------------------------------------ opening

    /// Somebody signed in here. The first time, the windows they had last come back.
    pub(super) fn again_start(&mut self, p: &mut dyn Provider) {
        if self.again.still || self.again.who == self.user { return; }
        self.again = Again { who: self.user.clone(), ..Again::default() };
        if !self.settings.look.again { return; }
        let Some((desk, rows)) = p.read_text(&Self::join(&self.home, FILE)).ok().and_then(|t| read(&t)) else { return };
        // In place of what a new desktop starts with.
        for a in App::ALL { if self.idx(a).is_some() { self.close(a); } }
        self.go_desk(desk, false);
        self.desk_told = None;
        let mut back = 0;
        for (k, row) in rows.into_iter().enumerate() {
            let app = match &row.what { What::Own(a) => *a, What::Program(_) => { self.again.left.push((k, row)); continue; } };
            match app {
                App::Player => continue,
                App::Files => { if p.list(&row.doc).is_ok() { self.navigate(&row.doc, p); } self.ensure_open(app, p); }
                // (A file that has gone since is not missed here.)
                App::Notes => { if p.is_dir(&row.doc) != Some(false) { continue; } self.open_notes(&row.doc, p); }
                _ => self.ensure_open(app, p),
            }
            if app == App::Settings { self.settings_page(row.doc.parse().ok().filter(|k| *k < sysui::SETTINGS_PAGES.len()).unwrap_or(0), p); }
            self.again_place(app, k, &row);
            back += 1;
        }
        self.trace.push(format!("windows: {} back, {} program(s) to start", back, self.again.left.len()));
        self.dirty_all();
    }

    /// Puts a window where it was, and over and under those it was over and under.
    fn again_place(&mut self, app: App, k: usize, row: &Row) {
        let Some(i) = self.idx(app) else { return };
        let r = self.again_fit(row.r);
        self.wins[i].placed = None;
        match app {
            // It has the size its program gives it, until that says which others it may have.
            App::Client(slot) => {
                let own = self.wins[i].r;
                self.put(i, Rect::new(r.x, r.y, own.w, own.h));
                if let Some(c) = self.clients.iter_mut().find(|c| c.slot == slot) { c.again = Some((r, row.spot)); }
            }
            _ => self.again_size(i, r, row.spot),
        }
        let w = &mut self.wins[i];
        w.desk = row.desk;
        (w.min, w.min_there) = if row.desk == self.desk { (row.min, false) } else { (true, row.min) };
        // Over what was under it, and under what was over it or what the person opened or took since.
        let w = self.wins.remove(i);
        let ranks = &self.again.ranks;
        let rank = |o: &Win| ranks.iter().find(|x| x.0 == o.app).map(|x| x.1);
        // (What does not show is under what does, in an order of its own: another desktop has it when it shows.)
        let over = |o: &Win| if w.min { !o.min || rank(o).is_some_and(|n| n > k) } else { !o.min && rank(o).is_none_or(|n| n > k) };
        let at = self.wins.iter().position(over).unwrap_or(self.wins.len());
        self.wins.insert(at, w);
        self.again.ranks.push((app, k));
        self.dirty_all();
    }

    fn again_size(&mut self, i: usize, r: Rect, spot: Option<Spot>) {
        let (least, most) = self.size_range(self.wins[i].app).unwrap_or(((r.w, r.h), (r.w, r.h)));
        self.put(i, Rect::new(r.x, r.y, r.w.min(most.0).max(least.0), r.h.min(most.1).max(least.1)));
        if let Some(s) = spot { let area = self.room(self.wins[i].r).1; self.fill(i, s, area); }
    }

    /// The same place on the displays there are now, with enough of its title bar in reach.
    fn again_fit(&self, r: Rect) -> Rect {
        let area = self.room(r).1;
        let (w, h) = (r.w.min(area.w), r.h.min(area.h));
        let x = r.x.clamp(area.x + REACH - w.max(REACH), area.x + area.w - REACH);
        Rect::new(x, r.y.clamp(area.y - WINDOW_MARGIN, area.y + area.h - TITLE_H), w, h).snap()
    }

    /// A window of program `prog` opened: if it is the one waited for, it goes where it was.
    pub(super) fn again_opened(&mut self, app: App, prog: &str) {
        let Some((k, row, _)) = self.again.waiting.take_if(|w| matches!(&w.1.what, What::Program(n) if n == prog)) else { return };
        self.again_place(app, k, &row);
        self.trace.push(format!("windows: {} is back at {},{}", prog, row.r.x, row.r.y));
        if self.again.left.is_empty() { self.again.ranks.clear(); }
    }

    /// A program said how large its window may be: one that is back takes the size it had.
    pub(super) fn again_sized(&mut self, id: u32) {
        let Some(c) = self.clients.iter_mut().find(|c| c.id == id && c.limits.is_some()) else { return };
        let (Some((r, spot)), slot) = (c.again.take(), c.slot) else { return };
        if let Some(i) = self.idx(App::Client(slot)) { self.again_size(i, r, spot); }
    }

    /// The person used this window: what comes back later stays under it.
    pub(super) fn again_used(&mut self) {
        if !self.again.busy() { return; }
        let f = self.focused();
        self.again.ranks.retain(|r| Some(r.0) != f);
    }

    /// Starts the next program, or writes down what is open, when it is time.
    pub(super) fn again_tick(&mut self, p: &mut dyn Provider) -> bool {
        if self.again_due().is_none_or(|t| self.now < t) { return false; }
        if !self.again.busy() {
            // Not in the middle of a drag.
            if self.button { self.again.due = Some(self.now + WRITE_MS / 4); } else { self.again_keep(p); }
            return false;
        }
        self.again.waiting = None;
        while !self.again.left.is_empty() {
            let (k, row) = self.again.left.remove(0);
            let What::Program(name) = &row.what else { continue };
            if !row.doc.is_empty() && p.is_dir(&row.doc).is_none() { continue; }
            if self.start_app(name, &row.doc, p) { self.again.waiting = Some((k, row, self.now + WAIT_MS)); return true; }
        }
        self.again.ranks.clear();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_reads_back_as_it_was_written() {
        let r = Rect::new(-12.0, 90.0, 640.0, 480.0);
        let mut rows = alloc::vec![Row { what: What::Own(App::Files), doc: "/home/alice/My papers".into(), r, spot: None, desk: 0, min: false },
            Row { what: What::Own(App::TaskManager), doc: String::new(), r, spot: None, desk: 3, min: true },
            Row { what: What::Program("text-editor".into()), doc: "/home/alice/a b  c.txt".into(), r, spot: Some(Spot::TopRight), desk: 1, min: false }];
        assert_eq!(read(&write(2, &rows)), Some((2, rows.clone())));
        assert_eq!(read(&write(0, &[])), Some((0, Vec::new())), "nothing was open");
        for (s, _) in SPOTS { rows[0].spot = Some(s); assert_eq!(read(&write(0, &rows)).unwrap().1, rows); }
    }

    #[test]
    fn what_makes_no_sense_is_left_out() {
        for t in ["", "desk 4\n", "desk -1\n", "desk\n", "0 + . 1 2 3 4 own Files\t/\n"] { assert_eq!(read(t), None, "{t:?}"); }
        let good = "0 + . 1 2 300 400 own Files\t/";
        for l in ["", "0", "4 + . 1 2 300 400 own Files\t/", "0 ? . 1 2 300 400 own Files\t/", "0 + z 1 2 300 400 own Files\t/", "0 + . 1 2 0 400 own Files\t/",
            "0 + . 1 2 300 99999 own Files\t/", "0 + . 1 2 300 400 own Nothing\t/", "0 + . 1 2 300 400 app ../x\t/", "0 + . 1 2 300 400 app \t/", "0 + . 1 2 300 400 app pictures\t-x", "0 + . 1 2 300 400 own Files",
            "0 + . 1 2 300 400 own Files\t/a\u{7}b", "0 + . 1 2 NaN 400 own Files\t/"] {
            assert_eq!(read(&format!("desk 0\n{l}\n{good}\n")).unwrap().1.len(), 1, "{l:?}");
        }
        assert_eq!(read(&format!("desk 0\n{}", format!("{good}\n").repeat(100))).unwrap().1.len(), MOST);
    }
}
