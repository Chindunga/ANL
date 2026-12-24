//! Printer addresses: `ipp://host[:port]/path`.
use alloc::string::String;

/// The port IPP uses when the address names none.
pub const IPP_PORT: u16 = 631;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrinterUri {
    pub host: String,
    pub port: u16,
    /// Starts with `/`.
    pub path: String,
}

impl PrinterUri {
    /// Reads `ipp://host[:port][/path]`. The host is a name or IPv4 address (letters, digits, `.` and `-`);
    /// the path is printable ASCII without spaces. No user part, query or fragment.
    pub fn parse(s: &str) -> Option<PrinterUri> {
        let rest = s.strip_prefix("ipp://")?;
        let (hostport, path) = match rest.find('/') { Some(i) => (&rest[..i], &rest[i..]), None => (rest, "/") };
        let (host, port) = match hostport.rsplit_once(':') {
            Some((h, p)) => (h, p.parse::<u16>().ok().filter(|&p| p != 0)?),
            None => (hostport, IPP_PORT),
        };
        let host_ok = !host.is_empty() && host.len() <= 253 && host.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b'-');
        let path_ok = path.len() <= 200 && path.bytes().all(|c| (0x21..0x7F).contains(&c) && c != b'?' && c != b'#');
        (host_ok && path_ok).then(|| PrinterUri { host: host.into(), port, path: path.into() })
    }

    /// The address as text, the port written only when it is not 631.
    pub fn text(&self) -> String {
        if self.port == IPP_PORT { alloc::format!("ipp://{}{}", self.host, self.path) } else { alloc::format!("ipp://{}:{}{}", self.host, self.port, self.path) }
    }
}
