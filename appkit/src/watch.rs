//! What the system says about changes to files (1.14): a notice for each, which [`Notices`] turns into a [`Change`]. The part
//! that asks the system for them is `aurora_sdk::fs::Watch`.
use alloc::string::String;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum What {
    /// It is new there.
    Made,
    /// It has other contents.
    Changed,
    /// It is not there any more. It may have been moved to a place that is not watched.
    Gone,
    /// It has another name, or is in another folder that is watched too; this is where it was.
    Moved { from: String },
    /// Its owner, who may read it, or its tags are others.
    Properties,
    /// More happened than could be told: look at everything again.
    Missed,
}
/// One change: to what (its path, from the root).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change { pub path: String, pub what: What }

/// The notices of one watch, in their order. A move is told in two halves, which belong together.
#[derive(Default)]
pub struct Notices { half: Option<(u32, String)>, ready: Option<Change> }

impl Notices {
    /// The next notice; the change that it completes, if it does. (After that [`Notices::rest`] may have another.)
    pub fn take(&mut self, notice: &[u8]) -> Option<Change> {
        let (&kind, cookie, path) = (notice.first()?, notice.get(4..8)?, notice.get(8..)?);
        let cookie = u32::from_le_bytes([cookie[0], cookie[1], cookie[2], cookie[3]]);
        let path = String::from_utf8_lossy(path).into_owned();
        let half = self.half.take();
        let what = match kind {
            1 => What::Made,
            2 => What::Changed,
            3 => What::Gone,
            4 => { self.half = Some((cookie, path)); return half.map(gone); }
            5 => match half {
                Some((c, from)) if c == cookie => return Some(Change { path, what: What::Moved { from } }),
                // It came from where nothing is watched.
                _ => { let c = Change { path, what: What::Made }; return Some(match half { Some(h) => { self.ready = Some(c); gone(h) } None => c }); }
            },
            6 => What::Properties,
            0x80 => What::Missed,
            _ => return half.map(gone),
        };
        let c = Change { path, what };
        Some(match half { Some(h) => { self.ready = Some(c); gone(h) } None => c })
    }
    /// A change that waits behind the last one. With `over`, no more notices are coming for now: then the half of a move whose
    /// other half did not come is a change too.
    pub fn rest(&mut self, over: bool) -> Option<Change> {
        self.ready.take().or_else(|| if over { self.half.take().map(gone) } else { None })
    }
}
fn gone((_, path): (u32, String)) -> Change { Change { path, what: What::Gone } }

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn notice(kind: u8, cookie: u32, path: &str) -> Vec<u8> { [&[kind, 0, 0, 0][..], &cookie.to_le_bytes(), path.as_bytes()].concat() }
    fn told(n: &[(u8, u32, &str)]) -> Vec<(String, What)> {
        let (mut w, mut out) = (Notices::default(), Vec::new());
        for (k, c, p) in n { out.extend(w.take(&notice(*k, *c, p))); while let Some(c) = w.rest(false) { out.push(c); } }
        while let Some(c) = w.rest(true) { out.push(c); }
        out.into_iter().map(|c| (c.path, c.what)).collect()
    }

    #[test]
    fn every_kind_of_change() {
        assert_eq!(told(&[(1, 0, "/a"), (2, 0, "/a"), (6, 0, "/a"), (3, 0, "/a"), (0x80, 0, "/")]),
            [("/a".into(), What::Made), ("/a".into(), What::Changed), ("/a".into(), What::Properties), ("/a".into(), What::Gone), ("/".into(), What::Missed)]);
    }
    #[test]
    fn halves_of_a_move() {
        assert_eq!(told(&[(4, 7, "/a"), (5, 7, "/b")]), [("/b".into(), What::Moved { from: "/a".into() })]);
        // Only one half is in what is watched.
        assert_eq!(told(&[(4, 7, "/a")]), [("/a".into(), What::Gone)]);
        assert_eq!(told(&[(5, 7, "/b")]), [("/b".into(), What::Made)]);
        // Halves of different moves, and something else between: nothing is lost, and the order stays.
        assert_eq!(told(&[(4, 7, "/a"), (5, 8, "/b")]), [("/a".into(), What::Gone), ("/b".into(), What::Made)]);
        assert_eq!(told(&[(4, 7, "/a"), (4, 8, "/b"), (5, 8, "/c")]), [("/a".into(), What::Gone), ("/c".into(), What::Moved { from: "/b".into() })]);
        assert_eq!(told(&[(4, 7, "/a"), (2, 0, "/b")]), [("/a".into(), What::Gone), ("/b".into(), What::Changed)]);
    }
    #[test]
    fn notices_that_make_no_sense() {
        let mut w = Notices::default();
        for n in [&[][..], &[1], &[1, 0, 0, 0, 0, 0, 0], &[9, 0, 0, 0, 0, 0, 0, 0, b'/']] { assert_eq!(w.take(n), None); }
        assert_eq!(w.take(&[1, 0, 0, 0, 0, 0, 0, 0, 0xFF]).unwrap().path, "\u{FFFD}");
    }
}
