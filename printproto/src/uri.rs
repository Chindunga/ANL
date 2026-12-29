//! Printer addresses: `ipp://host[:port]/path`, and `ipps://` for IPP over TLS (RFC 7472). A printer on USB has one too, made
//! of its vendor, its product and a number for its serial number, if it has one: `ippusb://03f0-1234-9ab1/ipp/print` speaks
//! IPP, `usb://04f9-0042` prints what it is sent.
use alloc::format;
use alloc::string::String;

/// The port IPP uses when the address names none.
pub const IPP_PORT: u16 = 631;
/// Where a printer that speaks IPP over USB is on itself.
const USB_PATH: &str = "/ipp/print";

/// How a printer is spoken to: IPP over TCP, over TLS, over USB; or it prints what it is sent over USB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way { Ipp, Ipps, IppUsb, Usb }

impl Way {
    const ALL: [(Way, &'static str); 4] = [(Way::Ipp, "ipp://"), (Way::Ipps, "ipps://"), (Way::IppUsb, "ippusb://"), (Way::Usb, "usb://")];
    pub fn usb(self) -> bool { matches!(self, Way::IppUsb | Way::Usb) }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrinterUri {
    pub way: Way,
    /// On USB: vendor, product and the number for the serial number, in hex.
    pub host: String,
    /// 0 on USB.
    pub port: u16,
    /// Starts with `/`; empty for a printer that prints what it is sent.
    pub path: String,
}

impl PrinterUri {
    /// Reads `ipp://host[:port][/path]` or one of the others. The host is a name or IPv4 address (letters, digits, `.` and
    /// `-`); the path is printable ASCII without spaces. No user part, query or fragment.
    pub fn parse(s: &str) -> Option<PrinterUri> {
        let (way, rest) = Way::ALL.iter().find_map(|w| Some((w.0, s.strip_prefix(w.1)?)))?;
        let (hostport, path) = match rest.find('/') { Some(i) => (&rest[..i], &rest[i..]), None => (rest, "") };
        let (host, port) = match hostport.rsplit_once(':') {
            _ if way.usb() => (hostport, 0),
            Some((h, p)) => (h, p.parse::<u16>().ok().filter(|&p| p != 0)?),
            None => (hostport, IPP_PORT),
        };
        let host_ok = if way.usb() {
            let four = |p: &str| p.len() == 4 && p.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c));
            (2..=3).contains(&host.split('-').count()) && host.split('-').all(four)
        } else { !host.is_empty() && host.len() <= 253 && host.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b'-') };
        let path = match (way, path) { (Way::Usb, "" | "/") => "", (Way::Usb, _) => return None, (Way::IppUsb, "" | "/") => USB_PATH, (_, "") => "/", (_, p) => p };
        let path_ok = path.len() <= 200 && path.bytes().all(|c| (0x21..0x7F).contains(&c) && c != b'?' && c != b'#');
        (host_ok && path_ok).then(|| PrinterUri { way, host: host.into(), port, path: path.into() })
    }

    /// The address of a printer on USB; `tag` is 0 for one without a serial number.
    pub fn on_usb(ipp: bool, vendor: u16, product: u16, tag: u16) -> PrinterUri {
        let host = if tag == 0 { format!("{vendor:04x}-{product:04x}") } else { format!("{vendor:04x}-{product:04x}-{tag:04x}") };
        PrinterUri { way: if ipp { Way::IppUsb } else { Way::Usb }, host, port: 0, path: String::from(if ipp { USB_PATH } else { "" }) }
    }

    pub fn tls(&self) -> bool { self.way == Way::Ipps }

    /// The address as text, the port written only when it is not 631.
    pub fn text(&self) -> String {
        let scheme = Way::ALL[self.way as usize].1;
        if self.way.usb() || self.port == IPP_PORT { format!("{}{}{}", scheme, self.host, self.path) } else { format!("{}{}:{}{}", scheme, self.host, self.port, self.path) }
    }

    /// What a request calls the printer. Over USB there are no names of machines: it is asked for as the machine itself.
    pub fn asked(&self) -> String { if self.way == Way::IppUsb { format!("ipp://localhost{}", self.path) } else { self.text() } }

    /// The machine a request goes to, for its head: name and port (0: over USB).
    pub fn site(&self) -> (&str, u16) { if self.way == Way::IppUsb { ("localhost", 0) } else { (&self.host, self.port) } }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_schemes_read_back() {
        for t in ["ipp://h/x", "ipps://h/x", "ipps://10.0.0.6:8631/ipp/print", "ippusb://03f0-1234-9ab1/ipp/print", "ippusb://03f0-1234/other", "usb://04f9-0042", "usb://04f9-0042-0001"] {
            let u = PrinterUri::parse(t).unwrap();
            assert_eq!((u.text().as_str(), u.tls(), u.way.usb()), (t, t.starts_with("ipps"), t.contains("usb")));
        }
        assert_eq!(PrinterUri::parse("ipps://h:631/x").unwrap().text(), "ipps://h/x");
        assert_eq!(PrinterUri::parse("ippusb://03f0-1234"), Some(PrinterUri::on_usb(true, 0x3f0, 0x1234, 0)));
        assert_eq!(PrinterUri::parse("usb://04f9-0042-00ff/"), Some(PrinterUri::on_usb(false, 0x4f9, 0x42, 0xff)));
        for t in ["ippss://h/x", "ipps:/h", "ipps://", "https://h/", "usb://h", "usb://04f9", "usb://04f9-0042:9", "usb://04F9-0042", "usb://04f9-0042-0001-0002", "usb://04f9-0042/x", "ippusb:///x"] { assert_eq!(PrinterUri::parse(t), None, "{t}"); }
        let u = PrinterUri::on_usb(true, 1, 2, 3);
        assert_eq!((u.asked().as_str(), u.site()), ("ipp://localhost/ipp/print", ("localhost", 0)));
        let u = PrinterUri::parse("ipp://h:8631/x").unwrap();
        assert_eq!((u.asked().as_str(), u.site()), ("ipp://h:8631/x", ("h", 8631)));
    }
}
