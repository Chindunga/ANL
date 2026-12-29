//! Pictures of the screen: the desktop hands them over in pieces, and they go to the person's Pictures. Nothing shows there
//! before the last. A picture has the highest label of anything the session was given to read: what was on the screen
//! came from there, and no picture may take it to a lower level.
use crate::*;

/// Longer ones there are none: a screen of 8K that cannot be packed.
const MOST: usize = 128 << 20;

pub(crate) struct Coming { pub(crate) file: vfs::Coming, who: u32, path: String, len: usize }

impl<D: BlockDevice, H: Host> Session<D, H> {
    /// See `Provider::picture_part`.
    pub fn picture_part(&mut self, at: u32, data: &[u8], last: bool) -> Result<String, String> {
        let c = self.cred();
        if at == 0 {
            if let Some(p) = self.picture.take() { self.fs.abandon(p.file); }
            if data.is_empty() { return Ok(String::new()); }
            self.picture = Some(self.picture_begin(&c)?);
        }
        let mut p = self.picture.take().ok_or("it was given up")?;
        if p.who != c.uid || p.len != at as usize || p.len + data.len() > MOST {
            self.fs.abandon(p.file);
            return Err(String::from("it was given up"));
        }
        // After an error nothing is left of it.
        self.fs.put(&p.file, data).map_err(|e| String::from(e.as_str()))?;
        p.len += data.len();
        if !last { self.picture = Some(p); return Ok(String::new()); }
        self.fs.finish(&c, p.file).map_err(|e| String::from(e.as_str()))?;
        self.index_dirty = true;
        if self.label_of(&p.path) < self.shown {
            if let Err(e) = self.fs.xattr_set(&Cred::KERNEL, &p.path, mac::LABEL, Some(mac::name(self.shown).as_bytes())) {
                let _ = self.fs.remove(&c, &p.path);
                return Err(String::from(e.as_str()));
            }
        }
        Ok(p.path)
    }

    fn picture_begin(&mut self, c: &Cred) -> Result<Coming, String> {
        let dir = self.abs("~/Pictures");
        let clear = self.clearance(c);
        // It could not be opened. (Somebody with a higher clearance had the session before.)
        let level = self.label_of(&dir).max(self.shown);
        if level > clear { return Err(format!("what was on the screen is {}; your clearance is {}", mac::name(level), mac::name(clear))); }
        self.mkdirs(c, &dir).map_err(|e| String::from(e.as_str()))?;
        let now = self.host.epoch() as i64;
        let t = aurora_gfx::intl::zones::civil(now, self.host.zone().offset(now));
        let name = format!("Screenshot {:04}-{:02}-{:02} {:02}.{:02}.{:02}.png", t.year, t.month, t.day, t.hour, t.minute, now.rem_euclid(60));
        let path = self.free_in(c, &dir, &name);
        let file = self.fs.begin(c, &path, 0).map_err(|e| String::from(e.as_str()))?;
        Ok(Coming { file, who: c.uid, path, len: 0 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::tests::{done_well, quick};

    #[test]
    fn a_picture_is_there_when_it_is_whole() {
        let mut s = quick("admin", Access::User(1000));
        for l in ["become alice 1111", "drop ~/Pictures all"] { done_well(&s.exec(l).lines); }
        let there = |s: &mut Session<_, _>| s.fs.list(&Cred::KERNEL, "/home/alice/Pictures").unwrap().into_iter().map(|e| e.name).collect::<Vec<_>>();
        assert_eq!(s.picture_part(0, b"one ", false), Ok(String::new()));
        assert!(there(&mut s).is_empty(), "nothing half there");
        // A piece that is not the next one, and what comes after it.
        assert!(s.picture_part(3, b"x", false).is_err() && s.picture_part(4, b"two", true).is_err());
        assert_eq!(s.picture_part(0, b"one ", false), Ok(String::new()));
        let p = s.picture_part(4, b"two", true).unwrap();
        assert_eq!(p, "/home/alice/Pictures/Screenshot 2027-01-15 08.00.00.png");
        // Again in the same second, in one piece, and one that is given up.
        assert_eq!(s.picture_part(0, b"three", true).unwrap(), "/home/alice/Pictures/Screenshot 2027-01-15 08.00.00 2.png");
        assert_eq!((s.picture_part(0, b"four", false), s.picture_part(0, b"", false)), (Ok(String::new()), Ok(String::new())));
        assert_eq!(there(&mut s).len(), 2);
        assert_eq!(s.fs.read_file(&Cred::KERNEL, &p).unwrap(), b"one two");
        let st = s.fs.stat(&Cred::KERNEL, &p).unwrap();
        assert_eq!((st.owner, st.sphere), (s.me.uid, Sphere::Private));
        // Another person has the session: nothing of it is theirs.
        assert_eq!(s.picture_part(0, b"mine", false), Ok(String::new()));
        done_well(&s.exec("become bob 2222").lines);
        assert!(s.picture_part(4, b"more", true).is_err());
        assert!(s.picture.is_none());
    }

    #[test]
    fn it_has_the_label_of_what_there_was_to_see() {
        let mut s = quick("admin", Access::User(1000));
        for l in ["put /public/plan.txt x", "label /public/plan.txt confidential", "clearance alice confidential", "become alice 1111"] { done_well(&s.exec(l).lines); }
        s.shown = 0;
        let take = |s: &mut Session<_, _>| s.picture_part(0, b"p", true).map(|p| s.label_of(&p));
        done_well(&s.exec("read ~/todo.txt").lines);
        assert_eq!(take(&mut s), Ok(0));
        done_well(&s.exec("read /public/plan.txt").lines);
        assert_eq!(take(&mut s), Ok(2));
        done_well(&s.exec("read ~/todo.txt").lines);
        assert_eq!(take(&mut s), Ok(2), "it may still be there to see");
        // Notes reads another way. What is refused is not shown.
        s.shown = 0;
        assert!(Provider::read_text(&mut s, "/public/plan.txt").is_ok());
        assert_eq!(take(&mut s), Ok(2));
        // Somebody who may not see such a thing cannot keep a picture of it.
        done_well(&s.exec("become bob 2222").lines);
        assert_eq!(take(&mut s), Err("what was on the screen is confidential; your clearance is public".into()));
        s.shown = 0;
        assert!(s.exec("read /public/plan.txt").lines[0].starts_with(style::ERR));
        assert_eq!(take(&mut s), Ok(0));
    }
}
