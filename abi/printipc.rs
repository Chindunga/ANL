//! The kernel and the print daemon (`printd`): printing to printers on the network and on USB.
//!
//! `printd` is the sole authority for printing: it keeps the queue, talks to the printers (IPP over
//! HTTP, the `printproto` crate; to those on USB over a channel to their driver) and decides when a job is done, failed or tried again. initd starts it (its
//! `printd` unit); the kernel creates it under its own account (print, uid 909) with the console, memory,
//! messages and network connections only, and refuses to start it for anyone but initd. The kernel keeps the
//! list of printers (`/etc/aura/printers`) and reads the files to print with the asker's rights; `printd` sees
//! no file system.
//!
//! Start-up:
//!   1. The kernel sends `[MSG_START]`.
//!   2. `printd` maps the control block ([`Ctl`]) and the document buffer ([`BUF_BYTES`]) and prints
//!      `printd: ctl <hex address>` once.
//!
//! A request: the kernel writes the document (for a print) into the buffer, then `post_kind`, `post_len` and
//! `post_text`, then `post_seq` (one more than before), and sends `[MSG_POST]`. `printd` copies what it needs
//! and sets `taken_seq` to `post_seq`; the kernel posts nothing new before that. `post_text` is lines:
//!   * [`POST_PRINT`]: the printer's address (`ipp://`, `ipps://`, `ippusb://` or `usb://`), the job's name, the user, the document format, the certificate
//!     trusted for an `ipps://` printer (SHA-256, hex; empty for `ipp://`), what was chosen for the job (`printproto`'s
//!     `Options` as text, such as `copies=2 grey pages=1-3`; empty when nothing was). A document longer than the buffer stays
//!     where it is (`post_long` is 1): the kernel holds its file, as it was then, until the job's number is gone from
//!     `long_jobs`, and brings the parts `printd` wants (`want_*`), one at a time, to addresses in `printd`;
//!   * [`POST_CHECK`]: the printer's address, then the certificate trusted for it if there is one (asks it for its name, state and formats);
//!   * [`POST_CANCEL`]: the job number;
//!   * [`POST_FIND`]: nothing (looks for printers on the network; what it finds goes into `status`).
//!
//! Printers on USB: the kernel keeps `usb` as the USB drivers list them, moves `usb_gen` and sends `[MSG_USB]`. To speak with
//! one, `printd` writes its number into `line_no` and moves `line_seq`; the kernel makes a message channel to the driver of its
//! controller and answers with `printd`'s end in `line_handle`. What the two say is `sysabi::usb::LINE_*`.
//!
//! `printd` writes what it knows as text into `status` (jobs waiting and done, the printers it has heard from,
//! what those can do (`can <address> <printproto's Can as text>`),
//! and those the last search found: `found <n>: <name>  <model>  <address>`,
//! and the certificates `ipps://` printers showed: `certificate <address> <SHA-256, hex>`). `status_gen` is odd while the
//! text is being written and even (two more than before) when it is whole. `printd` logs one line per job (number, printer,
//! result), never the document. A `printd` that takes no request for half a minute is ended.
pub const MSG_START: u8 = 1;
pub const MSG_POST: u8 = 2;
/// The part that was wanted is there.
pub const MSG_PART: u8 = 3;
/// The printers on USB have changed, or the line that was wanted is there.
pub const MSG_USB: u8 = 4;
pub const MAGIC: u32 = 0x5052_4e31; // "PRN1"
pub const VERSION: u32 = 7;

pub const POST_PRINT: u32 = 1;
pub const POST_CHECK: u32 = 2;
pub const POST_CANCEL: u32 = 3;
pub const POST_FIND: u32 = 4;

/// The document buffer: the largest document that a request carries itself.
pub const BUF_BYTES: u64 = 4 << 20;
/// Longer ones come in parts of at most this size, of which `printd` keeps the last few. So long can they be, and so many of
/// them can wait.
pub const PART_BYTES: usize = 256 << 10;
pub const PARTS: usize = 8;
pub const LONG_BYTES: u64 = 512 << 20;
pub const LONG_JOBS: usize = 16;
/// The daemon's heap: the jobs that wait, the one on its way, and the fonts while a text is drawn. The kernel lets it map
/// this, the document buffer and a little more.
pub const HEAP_BYTES: u64 = 32 << 20;
pub const POST_TEXT: usize = 1024;
/// Printers on USB that are listed at most.
pub const USB_PRINTERS: usize = 8;
/// `line_handle` when there is no line: the printer is gone.
pub const NO_LINE: u32 = u32::MAX;
pub const STATUS_BYTES: usize = 16384;

/// A printer on USB, laid out as `sysabi::usb::P_*`; `no` is 0 where there is none, and never used twice.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct UsbPrinter {
    pub way: u32,
    pub ids: u32,
    pub tag: u32,
    pub no: u32,
    pub name: [u8; 80],
    pub reads: [u8; 160],
}

#[repr(C)]
pub struct Ctl {
    pub magic: u32,
    pub version: u32,
    /// The document buffer's address in `printd`.
    pub buf_addr: u64,
    /// The request (written by the kernel).
    pub post_seq: u32,
    pub post_kind: u32,
    pub post_len: u32,
    /// 1: the document is not in the buffer.
    pub post_long: u32,
    pub post_text_len: u32,
    pub post_text: [u8; POST_TEXT],
    /// The last request `printd` took.
    pub taken_seq: u32,
    /// Odd while `status` is being written, even when it is whole.
    pub status_gen: u32,
    pub status_len: u32,
    /// Jobs taken, printed (the printer accepted them) and failed, since start.
    pub jobs: u32,
    pub printed: u32,
    pub failed: u32,
    /// `want_len` bytes of the document of job `want_job` are wanted, from `want_at` on, at `want_addr`. The kernel sets
    /// `got_seq` to `want_seq` when they are there, or `got_bad` is 1 because the file cannot be read any more.
    pub want_seq: u32,
    pub want_job: u32,
    pub want_len: u32,
    pub want_at: u64,
    pub want_addr: u64,
    pub got_seq: u32,
    pub got_bad: u32,
    /// The jobs whose files the kernel holds for `printd` (0: none).
    pub long_jobs: [u32; LONG_JOBS],
    /// The printers on USB (written by the kernel); `usb_gen` moves last.
    pub usb_gen: u32,
    /// A line to printer `line_no` is wanted (written by `printd`, `line_seq` last), and the kernel's answer (`line_got` last).
    pub line_seq: u32,
    pub line_no: u32,
    pub line_got: u32,
    pub line_handle: u32,
    pub usb: [UsbPrinter; USB_PRINTERS],
    pub status: [u8; STATUS_BYTES],
}

/// Requests are framed as exact line counts. A filename containing a newline must never
/// be able to replace the owner or the document format fields. `long`: the document stays with the kernel.
pub fn valid_post(kind: u32, text: &str, len: u64, long: bool) -> bool {
    if len > if long { LONG_BYTES } else { BUF_BYTES } || (long && kind != POST_PRINT) || text.len() > POST_TEXT || text.chars().any(|c| c.is_control() && c != '\n') { return false; }
    let mut lines = text.split('\n');
    match kind {
        POST_PRINT => {
            let (Some(uri), Some(name), Some(user), Some(format), Some(_pin), Some(_how)) =
                (lines.next(), lines.next(), lines.next(), lines.next(), lines.next(), lines.next()) else { return false; };
            len != 0 && !uri.is_empty() && !name.is_empty() && !user.is_empty() && !format.is_empty() && lines.next().is_none()
        }
        POST_CHECK => len == 0 && lines.next().is_some_and(|s| !s.is_empty()) && lines.next().is_some() && lines.next().is_none(),
        POST_CANCEL => len == 0 && text.parse::<u32>().is_ok_and(|n| n != 0),
        POST_FIND => len == 0 && text.is_empty(),
        _ => false,
    }
}

/// Parse just the numeric job identifier; trust the kernel's owner table, not the status's user name.
pub fn status_job_no(line: &str) -> Option<u32> {
    let (id, _) = line.strip_prefix("  job ")?.split_once("  ")?;
    id.parse::<u32>().ok().filter(|&n| n != 0)
}

/// Job visibility comes from the trusted owner lookup. Unknown or malformed job rows are hidden.
pub fn status_visible(line: &str, uid: u32, admin: bool, owner: Option<u32>) -> bool {
    admin || !line.starts_with("  job ") || (status_job_no(line).is_some() && owner == Some(uid))
}

/// What a job's line says of it, behind the printer's address.
fn how(line: &str) -> Option<&str> { Some(line.rsplit_once("  -> ")?.1.split_once("  ")?.1) }

/// What the printer of a job that is being sent needs somebody for (paper, say), if it does.
pub fn waiting_for(line: &str) -> Option<&str> { Some(how(line)?.strip_prefix("sending (")?.split_once("): ")?.1) }

/// A job can be waiting, drawing its page or sending. Only explicit terminal states finish it.
pub fn terminal_status(line: &str) -> Option<(bool, &str)> {
    let how = how(line)?;
    if how == "printed" || how.starts_with("printed (") { Some((true, how)) }
    else if how == "canceled" { Some((false, how)) }
    else { how.strip_prefix("failed: ").map(|why| (false, why)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn posts_have_exact_fields() {
        assert!(valid_post(POST_PRINT, "ipp://office/x\nfile.txt\nalice\ntext/plain\n\n", 10, false));
        assert!(!valid_post(POST_PRINT, "ipp://office/x\nfile\nforged-owner\nalice\ntext/plain\n\n", 10, false));
        assert!(!valid_post(POST_PRINT, "ipp://office/x\nfile.txt\nalice\ntext/plain\n\n", 0, false));
        assert!(!valid_post(POST_FIND, "", 1, false));
        // A document that stays with the kernel may be longer, and only one to print can.
        let post = "ipp://office/x\nfilm.pdf\nalice\napplication/pdf\n\n";
        assert!(!valid_post(POST_PRINT, post, BUF_BYTES + 1, false) && valid_post(POST_PRINT, post, BUF_BYTES + 1, true));
        assert!(!valid_post(POST_PRINT, post, LONG_BYTES + 1, true) && !valid_post(POST_CANCEL, "12", 0, true));
        assert!(valid_post(POST_CHECK, "ipp://office/x\n", 0, false));
        assert!(valid_post(POST_CANCEL, "12", 0, false));
        assert!(!valid_post(POST_CANCEL, "0", 0, false));
    }
    #[test]
    fn status_requires_a_trusted_owner() {
        let row = "  job 17  private-file.txt  alice  -> ipp://office/x  waiting";
        assert!(status_visible(row, 1000, false, Some(1000)));
        assert!(!status_visible(row, 1001, false, Some(1000)));
        assert!(!status_visible(row, 1000, false, None));
        assert!(status_visible(row, 0, true, None));
        assert!(!status_visible("  job bogus  private-file.txt", 1000, false, Some(1000)));
        assert!(status_visible("  printer office: idle", 1000, false, None));
    }
    #[test]
    fn only_terminal_states_finish_jobs() {
        assert_eq!(status_job_no("  job 17  report  alice  -> ipp://office/x  waiting"), Some(17));
        assert_eq!(terminal_status("  job 17  report  alice  -> ipp://office/x  drawing its page"), None);
        assert_eq!(terminal_status("  job 17  report  alice  -> ipp://office/x  waiting (try 1 of 4)"), None);
        assert_eq!(terminal_status("  job 17  report  alice  -> ipp://office/x  sending (20 bytes)"), None);
        assert_eq!(waiting_for("  job 17  report  alice  -> ipp://office/x  sending (20 bytes, try 1 of 4)"), None);
        assert_eq!(waiting_for("  job 17  report  alice  -> ipp://office/x  sending (20 bytes, try 1 of 4): it is out of paper"), Some("it is out of paper"));
        assert_eq!(terminal_status("  job 17  report  -> draft  alice  -> ipp://office/x  printed (20 bytes)"), Some((true, "printed (20 bytes)")));
        assert_eq!(terminal_status("  job 17  report  alice  -> ipp://office/x  failed: offline"), Some((false, "offline")));
        assert_eq!(terminal_status("  job 17  report  alice  -> ipp://office/x  canceled"), Some((false, "canceled")));
    }
}
