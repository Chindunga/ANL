//! The printers the machine knows: `/etc/aura/printers`, one `name<TAB>ipp://address` per line, the first the
//! default. An `ipps://` printer has a third field once an admin trusts it: its certificate's SHA-256, in hex. The file is the system's (only an admin changes it); `printd` sends the jobs.
use alloc::string::String;
use alloc::vec::Vec;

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

/// A printer's name: letters, digits, `-`, `_` and `.`, at most 32; not a word `print` uses itself.
pub fn valid_name(n: &str) -> bool {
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
        if valid_name(n) && printproto::uri::PrinterUri::parse(u).is_some() && !v.iter().any(|p| p.name == n) && v.len() < MAX {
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
    fn formats_and_addresses() {
        assert_eq!(format_of("/home/a/Notes.TXT"), "text/plain");
        assert_eq!(format_of("report.pdf"), "application/pdf");
        assert_eq!(format_of("photo"), "application/octet-stream");
        assert_eq!(address("ipp://h:631/x").as_deref(), Ok("ipp://h/x"));
        assert!(address("ipp://h x/").is_err());
        assert!(!valid_name("status") && valid_name("office-2"));
    }
}
