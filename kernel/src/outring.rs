//! What of a program's output is handed on (no dependencies, so it is host-tested on its own with `rustc --test`).

/// How many bytes of `b`, all that a program has written and nobody has taken yet, go on now. A line that is not
/// finished waits: the program may be about to write the rest, above all when the room for its output is `full`. It
/// goes on after all once nothing came for a while or the program ended (`done`), or if it fills the room alone.
pub fn ready(b: &[u8], full: bool, done: bool) -> usize {
    if done { return b.len(); }
    match b.iter().rposition(|c| *c == b'\n') {
        Some(i) => i + 1,
        // Not through a character.
        None if full => match core::str::from_utf8(b) { Err(e) if e.error_len().is_none() && e.valid_up_to() > 0 => e.valid_up_to(), _ => b.len() },
        None => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_go_on_whole() {
        assert_eq!(ready(b"one\ntwo\nthr", false, false), 8);
        assert_eq!(ready(b"one\ntwo\nthr", true, false), 8);
        assert_eq!(ready(b"one\ntwo\n", false, false), 8);
        assert_eq!(ready(b"name: ", false, false), 0);
        assert_eq!(ready(b"name: ", false, true), 6);
        assert_eq!(ready(b"", false, true), 0);
        assert_eq!(ready("aaé".as_bytes(), true, false), 4);
        assert_eq!(ready(&"aaé".as_bytes()[..3], true, false), 2);
        assert_eq!(ready(b"\xff\xff", true, false), 2);
    }

    /// A program that writes `text` in pieces into a room of `size`, which is emptied whenever it is full.
    #[test]
    fn nothing_is_cut_or_lost() {
        let text: String = (0..500).map(|i| format!("line {} {}\n", i, "é".repeat(i % 40))).collect();
        for size in [100, 128, 1000] {
            let (mut room, mut lines) = (Vec::new(), Vec::new());
            for (i, c) in text.bytes().enumerate() {
                room.push(c);
                if room.len() < size && i % 77 != 0 { continue; }
                let n = ready(&room, room.len() == size, false);
                lines.extend(core::str::from_utf8(&room[..n]).unwrap().lines().map(String::from));
                room.drain(..n);
            }
            lines.extend(String::from_utf8(room).unwrap().lines().map(String::from));
            assert!(lines.iter().map(String::as_str).eq(text.lines()), "{size}");
        }
    }
}
