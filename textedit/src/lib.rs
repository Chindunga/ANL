//! Documents of the Text Editor (`userland/sdk/src/bin/edit.rs`): what a file's bytes are as text and how they are
//! written back the way they came, where in a text a place is, and drafts, which keep what was not saved. Plain Rust,
//! tested on the build machine.
#![no_std]
extern crate alloc;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// The largest file it opens.
pub const MOST: usize = 1 << 20;

/// A file as it was read or written last.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Doc {
    /// Where it is; empty for a text that has no file yet.
    pub path: String,
    /// Its text, lines ended by `\n`.
    pub saved: String,
    /// Its lines end in `\r\n`, as files from Windows do.
    crlf: bool,
    /// It starts with a byte order mark.
    mark: bool,
}

/// Why a file cannot be edited.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unfit { NotText, TooLarge }
impl Unfit {
    pub fn text(self) -> &'static str { match self { Unfit::NotText => "This is not a text file", Unfit::TooLarge => "This file is too large (1 MiB at most)" } }
}

/// What became of the file while it was open here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum News {
    /// Nothing, as far as its contents go.
    Same,
    /// It has what the window has, saved by somebody else: this is the document now.
    Agrees(Doc),
    /// It has another text, and nothing here is unsaved: the window can take it.
    Take(Doc),
    /// It has another text, and so has the window: which one counts is for the person to say.
    Asks(Doc),
    /// It has nothing any more that could be edited here.
    Unfit(Unfit),
    Gone,
}

const MARK: &str = "\u{FEFF}";

impl Doc {
    pub fn new(path: &str) -> Doc { Doc { path: path.to_string(), ..Doc::default() } }

    /// The document in a file. Nothing that would come back different is taken: bytes that are no UTF-8, or that no
    /// text has.
    pub fn read(path: &str, bytes: &[u8]) -> Result<Doc, Unfit> {
        if bytes.len() > MOST { return Err(Unfit::TooLarge); }
        let text = core::str::from_utf8(bytes).map_err(|_| Unfit::NotText)?;
        if text.contains('\0') { return Err(Unfit::NotText); }
        let (mark, text) = text.strip_prefix(MARK).map_or((false, text), |t| (true, t));
        // Every line, or else what ends a line stays part of the text.
        let crlf = text.contains('\n') && text.matches('\n').count() == text.matches("\r\n").count() && text.matches('\r').count() == text.matches("\r\n").count();
        let saved = if crlf { text.replace("\r\n", "\n") } else { text.to_string() };
        Ok(Doc { path: path.to_string(), saved, crlf, mark })
    }

    /// The bytes `text` is written as.
    pub fn bytes(&self, text: &str) -> Vec<u8> {
        let mut out = String::new();
        if self.mark { out.push_str(MARK); }
        if self.crlf { out.push_str(&text.replace('\n', "\r\n")); } else { out.push_str(text); }
        out.into_bytes()
    }

    /// The file has these bytes now (None: it is not there), and the window has `text`.
    pub fn news(&self, now: Option<&[u8]>, text: &str) -> News {
        let Some(bytes) = now else { return News::Gone };
        if bytes == self.bytes(&self.saved) { return News::Same; }
        match Doc::read(&self.path, bytes) {
            Err(why) => News::Unfit(why),
            Ok(d) if d.saved == text => News::Agrees(d),
            Ok(d) if text == self.saved => News::Take(d),
            Ok(d) => News::Asks(d),
        }
    }

    /// What it is called: the file's name.
    pub fn name(&self) -> &str { name(&self.path) }
    /// The window's title.
    pub fn title(&self, changed: bool) -> String { format!("{}{}", self.name(), if changed { " (edited)" } else { "" }) }
}

pub fn name(path: &str) -> &str { if path.is_empty() { "Untitled" } else { path.rsplit('/').next().unwrap_or(path) } }

/// The folder a file is in.
pub fn folder(path: &str) -> &str { match path.rsplit_once('/') { Some(("", _)) | None => "/", Some((f, _)) => f } }

/// The line and column (from 1) of the caret, which counts characters, and how many lines there are.
pub fn place(text: &str, caret: usize) -> (usize, usize, usize) {
    let at = text.char_indices().nth(caret).map_or(text.len(), |c| c.0);
    let line = text[..at].rfind('\n').map_or(0, |n| n + 1);
    (text[..at].matches('\n').count() + 1, text[line..at].chars().count() + 1, text.matches('\n').count() + 1)
}

/// The file a document's draft is kept in, in the editor's own folder: one for each path.
pub fn draft_name(path: &str) -> String {
    if path.is_empty() { return "draft-untitled".to_string(); }
    // FNV-1a. The draft names its path, so two that share a number are told apart.
    let h = path.bytes().fold(0xCBF2_9CE4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01B3));
    format!("draft-{:016x}", h)
}
/// A draft: the document's path, then its text.
pub fn draft(path: &str, text: &str) -> Vec<u8> { format!("{}\n{}", path, text).into_bytes() }
/// The text of a draft, if it is this path's.
pub fn drafted(path: &str, draft: &[u8]) -> Option<String> {
    core::str::from_utf8(draft).ok()?.split_once('\n').filter(|d| d.0 == path).map(|d| d.1.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_come_back_as_they_were() {
        for b in ["", "a", "a\n", "\n\n", "a\r\nb\r\n", "\u{FEFF}a\r\nb", "\u{FEFF}", "a\r\nb\nc", "a\rb", "a\r\r\nb", "tab\tand é"] {
            let d = Doc::read("/x", b.as_bytes()).unwrap();
            assert_eq!(d.bytes(&d.saved), b.as_bytes(), "{b:?}");
        }
        let d = Doc::read("/x", b"a\r\nb\r\n").unwrap();
        assert_eq!((d.saved.as_str(), d.bytes("a\nnew\nb\n")), ("a\nb\n", b"a\r\nnew\r\nb\r\n".to_vec()));
        assert_eq!(Doc::read("/x", b"\xFF\xFEa\0"), Err(Unfit::NotText));
        assert_eq!(Doc::read("/x", b"\x7FELF\0"), Err(Unfit::NotText));
        assert_eq!(Doc::read("/x", &alloc::vec![b'a'; MOST + 1]), Err(Unfit::TooLarge));
        assert_eq!(Doc::new("/a/b.txt").bytes("x\n"), b"x\n");
    }

    #[test]
    fn what_others_do_to_the_file() {
        let d = Doc::read("/x", b"a\r\nb\r\n").unwrap();
        let other = |b: &[u8]| Doc::read("/x", b).unwrap();
        assert_eq!(d.news(Some(b"a\r\nb\r\n"), "mine"), News::Same);
        assert_eq!(d.news(Some(b"new\n"), "a\nb\n"), News::Take(other(b"new\n")));
        assert_eq!(d.news(Some(b"new\n"), "mine\n"), News::Asks(other(b"new\n")));
        assert_eq!(d.news(Some(b"mine\n"), "mine\n"), News::Agrees(other(b"mine\n")));
        // Only its line ends are others: the text is the same, but not what is written.
        assert_eq!(d.news(Some(b"a\nb\n"), "a\nb\n"), News::Agrees(other(b"a\nb\n")));
        assert_eq!((d.news(Some(b"\xFF"), "a\nb\n"), d.news(None, "a\nb\n")), (News::Unfit(Unfit::NotText), News::Gone));
        // A file that is made only now.
        assert_eq!(Doc::new("/y").news(Some(b"t"), ""), News::Take(Doc::read("/y", b"t").unwrap()));
        assert_eq!(Doc::new("/y").news(Some(b""), ""), News::Same);
    }

    #[test]
    fn names_and_places() {
        let d = Doc::new("/home/ada/letter.txt");
        assert_eq!((d.name(), folder(&d.path), folder("/a"), folder("")), ("letter.txt", "/home/ada", "/", "/"));
        assert_eq!((d.title(false).as_str(), Doc::new("").title(true).as_str()), ("letter.txt", "Untitled (edited)"));
        let t = "één\n\ttwo\n";
        assert_eq!([0, 3, 4, 8, 9, 99].map(|c| place(t, c)), [(1, 1, 3), (1, 4, 3), (2, 1, 3), (2, 5, 3), (3, 1, 3), (3, 1, 3)]);
        assert_eq!(place("", 0), (1, 1, 1));
    }

    #[test]
    fn drafts_belong_to_their_document() {
        let (a, b) = ("/home/ada/a.txt", "/home/ada/b.txt");
        assert!(draft_name(a) != draft_name(b) && !draft_name(a).contains('/'));
        assert_eq!(drafted(a, &draft(a, "one\ntwo")), Some("one\ntwo".into()));
        assert_eq!(drafted("", &draft("", "")), Some("".into()));
        assert_eq!((drafted(b, &draft(a, "one")), drafted(a, b"\xFF"), drafted(a, b"")), (None, None, None));
    }
}
