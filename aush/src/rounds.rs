//! Reading all files of the system disk now and then, unasked, while the machine has nothing else to do. A disk loses what
//! nobody looks at for years; when it is found, a backup may still have it.
//!
//! The kernel's main loop decides when there is time ([`Session::round_step`] is a few milliseconds of it). Where a round is, is
//! kept on the disk, so that a machine that is on for an hour a day comes to the end as well.
use crate::*;
use aurafs::Round;

/// Where it is kept how far the round is, and when the last one ended.
const KEPT: &str = "/etc/aura/rounds";
const HEAD: &str = "v1";
/// How often that is written while a round goes on, in seconds.
const SAVE: u64 = 600;
/// How many files a report names.
const NAMED: usize = 64;

#[derive(Default)]
pub struct State {
    read: bool,
    /// It cannot be done on this disk, or not now.
    off: bool,
    /// The days between two rounds; 0: none.
    every: u64,
    /// When the last one ended (or, before the first, when this began to count), and how many damaged files it found.
    last: u64,
    ended: bool,
    damaged: u32,
    round: Option<Round>,
    saved: u64,
}

impl State {
    /// How many damaged files the last round found.
    pub(crate) fn damaged(&self) -> u32 { self.damaged }
}

/// What a round found. Nothing in it names a file.
#[derive(Debug, PartialEq, Eq)]
pub struct Ended {
    pub files: u32,
    pub bytes: u64,
    pub damaged: u32,
    pub healed: u32,
    /// The disk did not give all of them: it is failing.
    pub failing: bool,
    /// The report could not be written.
    pub unsaid: Option<FsError>,
}

impl<D: BlockDevice, H: Host> Session<D, H> {
    /// Whether a round goes on or is due, when there is to be one every so many days.
    pub fn round_due(&mut self, every: u64) -> bool {
        self.rounds.every = every;
        let now = self.host.epoch();
        if self.rounds.off || every == 0 || now == 0 { return false; }
        if !self.rounds.read { self.rounds_read(now); }
        // (A clock that was set back does not put it off.)
        self.rounds.round.is_some() || self.rounds.last > now || now >= self.rounds.last + every * 86_400
    }

    /// A little of it. What it found, when it is over.
    pub fn round_step(&mut self) -> Option<Ended> {
        let now = self.host.epoch();
        let mut r = match self.rounds.round.take() { Some(r) => r, None => { self.rounds.saved = now; Round::default() } };
        match self.fs.root.round_step(&mut r) {
            Ok(false) => {
                let save = now < self.rounds.saved || now >= self.rounds.saved + SAVE;
                self.rounds.round = Some(r);
                if save { self.rounds_keep(now); }
                None
            }
            Ok(true) => Some(self.round_ends(r, now)),
            // Not on this volume, or its disk is gone.
            Err(_) => { self.fs.root.round_stop(&mut r); self.rounds.off = true; None }
        }
    }
    /// Remembers where a round is: the machine is about to be turned off.
    pub fn round_pause(&mut self) { if self.rounds.round.is_some() { let now = self.host.epoch(); self.rounds_keep(now); } }
    fn round_ends(&mut self, mut r: Round, now: u64) -> Ended {
        let mut unsaid = None;
        let bad = self.fs.root.round_ends(&mut r).unwrap_or_default();
        let damaged = bad.len() as u32 + r.more;
        let mut lines: Vec<String> = bad.iter().take(NAMED).map(|b| format!("{}: {}", b.path, b.why.as_str())).collect();
        if r.more > 0 { lines.push(format!("and {} more; `check files` names them", r.more)); }
        if damaged > 0 && self.backup.configured() { lines.push(String::from("a backup may have them as they were: `backup restore <file>`")); }
        if damaged > 0 { lines.push(String::from("`check salvage <file>` makes one readable, with zeros for what is lost")); }
        if damaged > 0 { installed::forget(&mut self.fs.root); }
        if r.healed > 0 { lines.push(format!("{} block(s) had one wrong bit, which is right again", r.healed)); }
        if !lines.is_empty() {
            let when = format!("{}  all files were read, as they are now and then", backup::when(now, self.host.zone()));
            unsaid = mended::report(&mut self.fs.root, &when, &lines, if damaged > 0 { mended::DAMAGED } else { 0 }).err();
        }
        (self.rounds.last, self.rounds.ended, self.rounds.damaged) = (now, true, damaged);
        self.rounds_keep(now);
        Ended { files: r.files, bytes: r.blocks * aurafs::BLOCK as u64, damaged, healed: r.healed, failing: bad.iter().any(|b| b.why == FsError::Io), unsaid }
    }

    fn rounds_read(&mut self, now: u64) {
        self.rounds.read = true;
        self.rounds.last = now;
        let text = self.fs.root.read_file(&Cred::KERNEL, KEPT).ok().and_then(|b| String::from_utf8(b).ok());
        let kept = (|| {
            let mut w = text.as_deref()?.trim_end().splitn(5, ' ');
            if w.next()? != HEAD { return None; }
            let (last, ended, damaged) = (w.next()?.parse().ok()?, w.next()? == "1", w.next()?.parse().ok()?);
            Some((last, ended, damaged, w.next().and_then(Round::parse)))
        })();
        match kept {
            Some((last, ended, damaged, round)) => (self.rounds.last, self.rounds.ended, self.rounds.damaged, self.rounds.round) = (last, ended, damaged, round),
            // A new disk, or one that never had this: the first round is one interval from now.
            None => self.rounds_keep(now),
        }
        self.rounds.saved = now;
    }
    fn rounds_keep(&mut self, now: u64) {
        self.rounds.saved = now;
        let s = &self.rounds;
        let text = format!("{HEAD} {} {} {}{}{}\n", s.last, s.ended as u8, s.damaged, if s.round.is_some() { " " } else { "" }, s.round.as_ref().map(Round::text).unwrap_or_default());
        // (Without it the round begins anew after a restart.)
        let _ = mended::put_own(&mut self.fs.root, KEPT, text.as_bytes()).and_then(|()| self.fs.root.sync());
    }

    /// For `disk`: how it stands with that.
    pub(crate) fn rounds_line(&self) -> String {
        let s = &self.rounds;
        let last = if s.ended { format!("last on {}, {}", backup::when(s.last, self.host.zone()), if s.damaged > 0 { format!("{} damaged (`check files`)", s.damaged) } else { String::from("nothing damaged") }) } else { String::from("not yet") };
        if s.off { return String::from("not possible on this disk"); }
        if s.every == 0 { return format!("not unasked (`config set file-check monthly`); {last}"); }
        if let Some(r) = &s.round {
            let u = self.fs.usage();
            return format!("all files are being read, {} % so far", (r.blocks * 100 / (u.blocks - u.free_blocks).max(1)).min(99));
        }
        format!("every {} days while the machine is idle; {last}", s.every)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::tests::{text, Quick};
    use aurafs::RamDisk;

    type Sess = Session<RamDisk, Quick>;
    fn session(now: u64) -> Sess {
        users::set_cost(aurora_crypto::kdf::Cost { m_kib: 64, t: 1, p: 1 });
        let mut fs = AuraFs::format(RamDisk::new(4096), "t", 1, 7).unwrap();
        seed::populate_fixture(&mut fs).unwrap();
        fs.sync().unwrap();
        Session::new(fs, Quick::at(now), "alice")
    }
    fn run(s: &mut Sess, l: &str) -> String { text(&s.exec(l).lines) }
    fn all(s: &mut Sess) -> Ended { for _ in 0..10_000 { if let Some(e) = s.round_step() { return e; } } panic!("it does not end") }
    const DAY: u64 = 86_400;
    const NOW: u64 = 1_798_000_000;

    #[test]
    fn it_is_due_after_so_many_days_and_goes_on_after_a_restart() {
        let mut s = session(0);
        assert!(!s.round_due(30), "without a clock there is no telling");
        s.host.epoch = NOW;
        assert!(!s.round_due(30) && !s.round_due(0));
        s.host.epoch = NOW + 29 * DAY;
        assert!(!s.round_due(30) && s.round_due(7));
        // The next start knows from when to count.
        let again = |s: Sess| { let e = s.host.epoch; Session::new(AuraFs::mount(s.fs.root.into_device(), 1).unwrap(), Quick::at(e), "alice") };
        let mut s = again(s);
        assert!(!s.round_due(30));
        s.host.epoch = NOW + 30 * DAY;
        assert!(s.round_due(30));
        // A few steps, more than ten minutes, a restart: it is not from the start.
        for _ in 0..5 { assert_eq!(s.round_step(), None); }
        s.host.epoch += SAVE;
        for _ in 0..3 { assert_eq!(s.round_step(), None); }
        assert!(s.rounds_line().contains("being read"));
        let mut s = again(s);
        assert!(s.round_due(30));
        assert!(s.rounds.round.as_ref().is_some_and(|r| r.next > 2), "{:?}", s.rounds.round);
        let e = all(&mut s);
        assert!(e.files > 5 && e.bytes > 0 && (e.damaged, e.healed, e.failing) == (0, 0, false), "{e:?}");
        assert!(!s.round_due(30) && s.rounds_line().contains("nothing damaged"));
        assert_eq!(mended::news(&mut s.fs.root), 0);
        assert!(!s.fs.root.exists(&Cred::KERNEL, mended::LOG), "nothing to report");
        // The clock goes back by a year.
        s.host.epoch = NOW - 365 * DAY;
        assert!(s.round_due(30));
        all(&mut s);
        assert!(!s.round_due(30));
        assert!(s.fs.root.check().unwrap().errors.is_empty());
    }

    #[test]
    fn damaged_files_are_reported_to_the_administrator_only() {
        let mut s = session(NOW);
        run(&mut s, "put /public/a.txt some text of a file that will be damaged");
        run(&mut s, "put /public/b.txt some text of a file that has one wrong bit");
        s.fs.sync_all().unwrap();
        assert!(!s.round_due(30));
        for (what, n) in [(&b"a file that will be"[..], 2), (b"a file that has one", 1)] {
            let d = &mut s.fs.root.device().data;
            let at = d.windows(what.len()).position(|w| w == what).unwrap();
            for b in &mut d[at..at + n] { *b ^= if n == 1 { 4 } else { 0x33 }; }
        }
        s.host.epoch += 31 * DAY;
        assert!(s.round_due(30));
        let e = all(&mut s);
        assert_eq!((e.damaged, e.healed, e.failing), (1, 1, false));
        assert_eq!(mended::news(&mut s.fs.root), mended::DAMAGED);
        let log = String::from_utf8(s.fs.root.read_file(&Cred::KERNEL, mended::LOG).unwrap()).unwrap();
        assert!(log.contains("/public/a.txt: damaged") && log.contains("1 block(s) had one wrong bit") && !log.contains("b.txt"), "{log}");
        // Everybody may know how many there are, but not which.
        let l = run(&mut s, "disk");
        assert!(l.contains("1 damaged (`check files`)"), "{l}");
        assert!(run(&mut s, "read /var/log/repair.log").contains("denied"));
        assert!(run(&mut s, "read /etc/aura/rounds").contains("denied"));
        // A repair before that is told as well.
        mended::report(&mut s.fs.root, "now", &[String::from("x")], mended::REPAIRED).unwrap();
        assert_eq!(mended::news(&mut s.fs.root), mended::DAMAGED | mended::REPAIRED);
        mended::told(&mut s.fs.root);
        assert_eq!(mended::news(&mut s.fs.root), 0);
        // Written anew, it is no longer damaged.
        run(&mut s, "put /public/a.txt anew");
        s.host.epoch += 31 * DAY;
        assert!(s.round_due(30));
        assert_eq!(all(&mut s).damaged, 0);
        assert_eq!(mended::news(&mut s.fs.root), 0);
        assert!(run(&mut s, "disk").contains("nothing damaged"));
    }
}
