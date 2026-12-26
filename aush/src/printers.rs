//! The printers the machine knows: `/etc/aura/printers`, one `name<TAB>ipp://address` per line, the first the
//! default. An `ipps://` printer has a third field once an admin trusts it: its certificate's SHA-256, in hex. The file is the system's (only an admin changes it); `printd` sends the jobs.
use alloc::string::String;
use alloc::vec::Vec;
use printproto::options::{Can, Options, Sides};

pub const FILE: &str = "/etc/aura/printers";
pub const MAX: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Printer {
    pub name: String,
    pub uri: String,
    /// The certificate trusted for an `ipps://` printer; empty while none is, and for `ipp://`.
    pub pin: String,
}

impl Printer {
    pub fn tls(&self) -> bool { self.uri.starts_with("ipps://") }
}

fn is_pin(p: &str) -> bool { p.len() == 64 && p.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)) }

/// A name a new printer can have: one that reads, and not a word `print` came to use since.
pub fn valid_name(n: &str) -> bool { reads(n) && n != "default" }

/// A printer's name: letters, digits, `-`, `_` and `.`, at most 32; not a word `print` uses itself.
fn reads(n: &str) -> bool {
    !n.is_empty() && n.len() <= 32 && n.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_' || c == b'.')
        && !matches!(n, "lpt" | "add" | "remove" | "printers" | "status" | "check" | "cancel" | "on" | "find" | "found" | "trust")
}

/// Reads the file; lines that do not read are left out.
pub fn parse(text: &str) -> Vec<Printer> {
    let mut v: Vec<Printer> = Vec::new();
    for l in text.lines() {
        let Some((n, u)) = l.split_once('\t') else { continue };
        let (u, pin) = u.split_once('\t').unwrap_or((u, ""));
        let (u, pin) = (u.trim(), pin.trim());
        if reads(n) && printproto::uri::PrinterUri::parse(u).is_some() && !v.iter().any(|p| p.name == n) && v.len() < MAX {
            // A pin that does not read is no pin: the printer must be trusted again.
            let pin = if u.starts_with("ipps://") && is_pin(pin) { String::from(pin) } else { String::new() };
            v.push(Printer { name: String::from(n), uri: String::from(u), pin });
        }
    }
    v
}

pub fn text(list: &[Printer]) -> String {
    let mut t = String::new();
    for p in list {
        t.push_str(&p.name); t.push('\t'); t.push_str(&p.uri);
        if !p.pin.is_empty() { t.push('\t'); t.push_str(&p.pin); }
        t.push('\n');
    }
    t
}

/// The address written the way `printd` will use it (port 631 left out), or why it is not one.
pub fn address(u: &str) -> Result<String, &'static str> {
    printproto::uri::PrinterUri::parse(u).map(|p| p.text()).ok_or("not a printer address (ipp:// or ipps://host[:port]/path)")
}

/// One a search found, as people are shown it: (name, model, address).
pub fn found_rows(status: &[String]) -> Vec<(String, String, String)> {
    status.iter().filter_map(|l| {
        let (_, rest) = l.strip_prefix("  found ")?.split_once(": ")?;
        let (what, uri) = rest.rsplit_once("  ")?;
        let (name, model) = what.rsplit_once("  (").and_then(|(n, m)| m.strip_suffix(')').map(|m| (n, m))).unwrap_or((what, ""));
        Some((String::from(name), String::from(model), address(uri).ok()?))
    }).collect()
}

/// What the printer at `uri` said of itself when it was last asked, and what it can do.
pub fn heard(status: &[String], uri: &str) -> (String, Option<Can>) {
    let after = |head: &str, end: &str| status.iter().find_map(|l| l.strip_prefix(head)?.strip_prefix(uri)?.strip_prefix(end)).map(String::from);
    (after("  printer ", ": ").unwrap_or_default(), after("  can ", " ").and_then(|t| Can::parse(&t)))
}

/// What comes after the file in `print <file> ...`: the printer (`lpt`: the parallel port) and what is chosen, in any order.
pub fn job(words: &[&str]) -> Result<(Option<String>, Options), String> {
    let (mut on, mut how) = (None, Options::default());
    let mut w = words.iter().copied();
    while let Some(k) = w.next() {
        let mut next = |what: &str| w.next().ok_or(alloc::format!("{} needs {}", k, what));
        match k {
            "on" => on = Some(String::from(next("a printer")?)),
            "copies" => how.copies = next("a number")?.parse().ok().filter(|n| (1..=printproto::options::COPIES_MAX).contains(n)).ok_or("copies are a number from 1 to 99")?,
            "pages" => how.pages = printproto::options::pages(next("pages, like 1-3,5")?)?,
            "paper" => how.paper = printproto::options::paper(next("a size, like a4 or letter")?).ok_or("that is no size of paper (a4, letter, a5, a3, legal, a6, b5, tabloid, dl, c5, no10, 4x6, 5x7)")?,
            "one-sided" => how.sides = Some(Sides::One),
            "two-sided" => how.sides = Some(Sides::Long),
            "two-sided-short" => how.sides = Some(Sides::Short),
            "grey" | "gray" => how.grey = true,
            _ => return Err(alloc::format!("{} is not known here: on <printer>|lpt, copies <n>, pages 1-3,5, two-sided, two-sided-short, one-sided, grey, paper <size>", k)),
        }
    }
    Ok((on, how))
}

/// The printers a search found, as the print service lists them (`  found <n>: <name>  <address>`): the number and
/// the address, which ends the line.
pub fn found(status: &[String]) -> Vec<(usize, String)> {
    status.iter().filter_map(|l| {
        let (n, rest) = l.strip_prefix("  found ")?.split_once(": ")?;
        Some((n.parse().ok()?, address(rest.rsplit(' ').next()?).ok()?))
    }).collect()
}

/// The certificate the printer at `uri` showed when it was last asked, from the print service's status
/// (`  certificate <address> <SHA-256>`).
pub fn certificate(status: &[String], uri: &str) -> Option<String> {
    status.iter().find_map(|l| {
        let (u, c) = l.strip_prefix("  certificate ")?.split_once(' ')?;
        (u == uri && is_pin(c)).then(|| String::from(c))
    })
}

/// A fingerprint in groups of four, to compare by eye.
pub fn grouped(pin: &str) -> String {
    let mut t = String::new();
    for (i, c) in pin.chars().enumerate() { if i > 0 && i % 4 == 0 { t.push(' '); } t.push(c); }
    t
}

/// Whether what was typed (colons and capitals allowed) is the start of `pin`: at least 16 digits of it.
pub fn confirms(typed: &str, pin: &str) -> bool {
    let t: String = typed.chars().filter(|&c| c != ':').map(|c| c.to_ascii_lowercase()).collect();
    t.len() >= 16 && pin.starts_with(&t)
}

/// The document format for a file name, from its extension; anything else goes as
/// `application/octet-stream`, for the printer to recognise.
pub fn format_of(name: &str) -> &'static str {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "txt" | "text" | "md" | "log" | "csv" | "conf" | "toml" | "rs" | "py" | "sh" => "text/plain",
        "pdf" => "application/pdf",
        "ps" => "application/postscript",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "pwg" => "image/pwg-raster",
        "urf" => "image/urf",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_printers_file_reads_back_and_bad_lines_are_left_out() {
        let t = "office\tipp://10.0.2.2:47631/ipp/print\nbad name\tipp://x/\nlpt\tipp://x/\nhome\thttp://x/\nlab\tipp://lab.local\noffice\tipp://dup/\nnotab\n";
        let v = parse(t);
        let p = |n: &str, u: &str, pin: &str| Printer { name: n.into(), uri: u.into(), pin: pin.into() };
        assert_eq!(v, [p("office", "ipp://10.0.2.2:47631/ipp/print", ""), p("lab", "ipp://lab.local", "")]);
        assert_eq!(parse(&text(&v)), v);
    }
    #[test]
    fn trusted_certificates() {
        let pin = "0123456789abcdef".repeat(4);
        let v = parse(&alloc::format!("a\tipps://h/x\t{pin}\nb\tipps://h/y\t{}\nc\tipp://h/z\t{pin}\nd\tipps://h/w\n", &pin[1..]));
        assert_eq!(v.iter().map(|p| (p.name.as_str(), p.pin.as_str(), p.tls())).collect::<Vec<_>>(), [("a", pin.as_str(), true), ("b", "", true), ("c", "", false), ("d", "", true)]);
        assert_eq!(parse(&text(&v)), v);
        let s = [String::from("  certificate ipps://h/x short"), alloc::format!("  certificate ipps://h/x {pin}")];
        assert_eq!(certificate(&s, "ipps://h/x"), Some(pin.clone()));
        assert_eq!(certificate(&s, "ipps://h/"), None);
        assert!(confirms("01:23:45:67:89:AB:CD:EF", &pin) && confirms(&pin, &pin));
        assert!(!confirms("0123456789abcde", &pin) && !confirms("1123456789abcdef", &pin) && !confirms(&alloc::format!("{pin}0"), &pin) && !confirms("", &pin));
        assert_eq!(grouped("0123456789"), "0123 4567 89");
    }
    #[test]
    fn found_printers_are_read_from_the_status() {
        let s = ["Print service (printd)", "  found 1: Office 2: ipp://x/  (Laser)  ipp://p7.local/ipp/print", "  found no printers", "  found 2: Bad  http://x/", "  found 12: B  ipp://10.0.0.9:8631/"].map(String::from);
        assert_eq!(found(&s), [(1, String::from("ipp://p7.local/ipp/print")), (12, String::from("ipp://10.0.0.9:8631/"))]);
    }
    #[test]
    fn what_printers_said_is_read_from_the_status() {
        let s = ["  printer ipp://h/x: Office, idle", "  printer ipp://h/x2: Other", "  can ipp://h/x copies=9 grey", "  can ipp://h/x2 what", "  found 1: Attic (2. floor)  ipp://a.local/x", "  found 2: Lab  (Laser (new))  ipps://l.local/x", "  found 3: no address"].map(String::from);
        assert_eq!(heard(&s, "ipp://h/x"), (String::from("Office, idle"), Can::parse("copies=9 grey")));
        assert_eq!((heard(&s, "ipp://h/x2"), heard(&s, "ipp://h/")), ((String::from("Other"), None), (String::new(), None)));
        let rows = found_rows(&s);
        assert_eq!(rows.iter().map(|r| (r.0.as_str(), r.1.as_str(), r.2.as_str())).collect::<Vec<_>>(), [("Attic (2. floor)", "", "ipp://a.local/x"), ("Lab", "Laser (new)", "ipps://l.local/x")]);
    }
    #[test]
    fn what_is_chosen_for_a_job() {
        let (on, how) = job(&["copies", "2", "on", "office", "pages", "1-3,5", "two-sided", "grey", "paper", "A4"]).unwrap();
        assert_eq!((on.as_deref(), how.text().as_str()), (Some("office"), "copies=2 sides=two-sided-long-edge grey paper=iso_a4_210x297mm pages=1-3,5"));
        assert_eq!(job(&[]), Ok((None, Options::default())));
        for bad in [&["on"][..], &["copies"], &["copies", "0"], &["pages", "5-1"], &["paper", "a9"], &["office"]] { assert!(job(bad).is_err(), "{bad:?}"); }
        // A printer that was called by a word that `print` uses now stays.
        assert!(!valid_name("default") && parse("default\tipp://h/x\n").len() == 1);
    }
    #[test]
    fn formats_and_addresses() {
        assert_eq!(format_of("/home/a/Notes.TXT"), "text/plain");
        assert_eq!(format_of("report.pdf"), "application/pdf");
        assert_eq!(format_of("photo"), "application/octet-stream");
        assert_eq!(address("ipp://h:631/x").as_deref(), Ok("ipp://h/x"));
        assert!(address("ipp://h x/").is_err());
        assert!(!valid_name("status") && valid_name("office-2"));
    }
}
