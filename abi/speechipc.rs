//! The kernel and the speech daemon (`speechd`): the screen reader's voice.
//!
//! `speechd` is the sole authority for speech. initd starts it (its `speechd` unit); the kernel creates it
//! under its own account (speech, uid 908) with the console, memory and messages only, and refuses to start
//! it for anyone but initd. It turns text into sound with the `speech` crate and plays it as a stream of its own
//! (`abi/soundipc.rs`); what else plays is quieter meanwhile.
//!
//! The kernel first sends `[MSG_START, test image: 0 or 1]` (test images have one line in the log for each time that everything
//! was said). Then, for each thing to say, it sends `[MSG_SAY, text...]` (UTF-8, at most [`TEXT_MAX`] bytes), which replaces
//! whatever is still being said. What is longer goes on in `[MSG_MORE, text...]`, up to [`PARTS`] messages in all.
//!
//! `speechd` makes no decision about what is said: the kernel passes on the screen reader's announcements.
pub const MSG_START: u8 = 1;
pub const MSG_SAY: u8 = 2;
pub const MSG_MORE: u8 = 3;
/// Longest text in one message (`MSG_MAX`, less the kind), and most messages for one thing to say: a mailbox holds four.
pub const TEXT_MAX: usize = 119;
pub const PARTS: usize = 3;

/// Cuts a text into messages, between words where that is possible. What does not fit is left out.
pub fn parts(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text;
    (0..PARTS).map_while(move |_| {
        if rest.is_empty() { return None; }
        let mut end = rest.len().min(TEXT_MAX);
        while !rest.is_char_boundary(end) { end -= 1; }
        if end < rest.len() { if let Some(i) = rest[..end].rfind(' ').filter(|i| *i > 0) { end = i + 1; } }
        let (part, more) = rest.split_at(end);
        rest = more;
        Some(part)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_long_text_is_cut_between_words() {
        assert_eq!(parts("").count(), 0);
        assert_eq!(parts("Files").collect::<std::vec::Vec<_>>(), ["Files"]);
        let long = "wort ".repeat(60);
        let p: std::vec::Vec<_> = parts(&long).collect();
        assert_eq!((p.len(), p.concat().len()), (3, 300));
        assert!(p.iter().all(|t| t.len() <= TEXT_MAX && t.ends_with(' ')));
        // One word that does not fit is cut between two letters.
        let long = "é".repeat(400);
        let p: std::vec::Vec<_> = parts(&long).collect();
        assert_eq!(p.iter().map(|t| t.len()).collect::<std::vec::Vec<_>>(), [118, 118, 118]);
    }
}
