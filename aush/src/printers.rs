//! The printers the machine knows: `/etc/aura/printers`, one `name<TAB>ipp://address` per line, the first the
//! default. The file is the system's (only an admin changes it); `printd` sends the jobs.
use alloc::string::String;
use alloc::vec::Vec;

pub const FILE: &str = "/etc/aura/printers";
pub const MAX: usize = 16;

/// A printer's name: letters, digits, `-`, `_` and `.`, at most 32; not a word `print` uses itself.
pub fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 32 && n.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_' || c == b'.')
        && !matches!(n, "lpt" | "add" | "remove" | "printers" | "status" | "check" | "cancel" | "on" | "find" | "found")
}

/// Reads the file; lines that do not read are left out.
pub fn parse(text: &str) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = Vec::new();
    for l in text.lines() {
        let Some((n, u)) = l.split_once('\t') else { continue };
        let u = u.trim();
        if valid_name(n) && printproto::uri::PrinterUri::parse(u).is_some() && !v.iter().any(|p| p.0 == n) && v.len() < MAX {
            v.push((String::from(n), String::from(u)));
        }
    }
    v
}

pub fn text(list: &[(String, String)]) -> String {
    let mut t = String::new();
    for (n, u) in list { t.push_str(n); t.push('\t'); t.push_str(u); t.push('\n'); }
    t
}

/// The address written the way `printd` will use it (port 631 left out), or why it is not one.
pub fn address(u: &str) -> Result<String, &'static str> {
    printproto::uri::PrinterUri::parse(u).map(|p| p.text()).ok_or("not a printer address (ipp://host[:port]/path)")
}

/// The printers a search found, as the print service lists them (`  found <n>: <name>  <address>`): the number and
/// the address, which ends the line.
pub fn found(status: &[String]) -> Vec<(usize, String)> {
    status.iter().filter_map(|l| {
        let (n, rest) = l.strip_prefix("  found ")?.split_once(": ")?;
        Some((n.parse().ok()?, address(rest.rsplit(' ').next()?).ok()?))
    }).collect()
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
        assert_eq!(v, [(String::from("office"), String::from("ipp://10.0.2.2:47631/ipp/print")), (String::from("lab"), String::from("ipp://lab.local"))]);
        assert_eq!(parse(&text(&v)), v);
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
