use alloc::format;
use crate::http::{self, Answer};
use crate::ipp::{self, Response, Value};
use crate::uri::PrinterUri;
use alloc::vec::Vec;

fn attr(out: &mut Vec<u8>, tag: u8, name: &str, v: &[u8]) {
    out.push(tag);
    out.extend_from_slice(&(name.len() as u16).to_be_bytes());
    out.extend_from_slice(name.as_bytes());
    out.extend_from_slice(&(v.len() as u16).to_be_bytes());
    out.extend_from_slice(v);
}

/// RFC 8010 appendix A.2's Print-Job Response (successful), byte for byte as the RFC lists it.
#[test]
fn reads_the_rfc_8010_print_job_response() {
    let mut b = alloc::vec![0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x01];
    attr(&mut b, 0x47, "attributes-charset", b"us-ascii");
    attr(&mut b, 0x48, "attributes-natural-language", b"en-us");
    attr(&mut b, 0x41, "status-message", b"successful-ok");
    b.push(0x02);
    attr(&mut b, 0x21, "job-id", &147i32.to_be_bytes());
    attr(&mut b, 0x45, "job-uri", b"ipp://printer.example.com/ipp/print/147");
    attr(&mut b, 0x23, "job-state", &3i32.to_be_bytes());
    b.push(0x03);
    let r = Response::parse(&b).expect("parses");
    assert_eq!((r.version, r.status, r.id), ((1, 1), 0, 1));
    assert!(r.ok());
    assert_eq!(r.int("job-id"), Some(147));
    assert_eq!(r.int("job-state"), Some(3));
    assert_eq!(ipp::job_state(3), "pending");
    assert_eq!(r.text("job-uri"), Some("ipp://printer.example.com/ipp/print/147"));
    assert_eq!(r.get("job-id").unwrap().group, ipp::TAG_JOB);
    assert_eq!(r.text("status-message"), Some("successful-ok"));
}

#[test]
fn print_job_request_is_laid_out_as_rfc_8010_says() {
    let doc = b"hello\n";
    let b = ipp::print_job(7, "ipp://10.0.2.2:47631/ipp/print", "alice", "notes.txt", "text/plain", doc);
    let mut want = alloc::vec![0x01, 0x01, 0x00, 0x02, 0, 0, 0, 7, 0x01];
    attr(&mut want, 0x47, "attributes-charset", b"utf-8");
    attr(&mut want, 0x48, "attributes-natural-language", b"en");
    attr(&mut want, 0x45, "printer-uri", b"ipp://10.0.2.2:47631/ipp/print");
    attr(&mut want, 0x42, "requesting-user-name", b"alice");
    attr(&mut want, 0x42, "job-name", b"notes.txt");
    attr(&mut want, 0x49, "document-format", b"text/plain");
    want.push(0x03);
    want.extend_from_slice(doc);
    assert_eq!(b, want);
}

#[test]
fn get_printer_attributes_asks_for_several_values_of_one_attribute() {
    let b = ipp::get_printer_attributes(2, "ipp://p/ipp/print", "print");
    assert_eq!(&b[2..4], &[0x00, 0x0B]);
    // Read back with the response reader (the layout of a request and a response is the same after the header).
    let r = Response::parse(&b).unwrap();
    let a = r.get("requested-attributes").unwrap();
    assert_eq!(a.values.len(), 6);
    assert_eq!(a.values[1], Value::Text("printer-state".into()));
    assert_eq!(*b.last().unwrap(), ipp::TAG_END);
}

#[test]
fn a_printer_answer_with_several_formats_and_a_state() {
    let mut b = alloc::vec![0x01, 0x01, 0x00, 0x00, 0, 0, 0, 2, 0x01];
    attr(&mut b, 0x47, "attributes-charset", b"utf-8");
    b.push(0x04);
    attr(&mut b, 0x42, "printer-name", b"Test Printer");
    attr(&mut b, 0x23, "printer-state", &3i32.to_be_bytes());
    attr(&mut b, 0x22, "printer-is-accepting-jobs", &[1]);
    attr(&mut b, 0x49, "document-format-supported", b"text/plain");
    attr(&mut b, 0x49, "", b"application/pdf");
    attr(&mut b, 0x49, "", b"application/octet-stream");
    b.push(0x03);
    let r = Response::parse(&b).unwrap();
    assert_eq!(r.text("printer-name"), Some("Test Printer"));
    assert_eq!(ipp::printer_state(r.int("printer-state").unwrap()), "idle");
    assert_eq!(r.texts("document-format-supported"), ["text/plain", "application/pdf", "application/octet-stream"]);
    assert_eq!(r.get("printer-is-accepting-jobs").unwrap().values[0], Value::Bool(true));
}

#[test]
fn a_cut_or_malformed_response_is_refused() {
    let mut b = alloc::vec![0x01, 0x01, 0x00, 0x00, 0, 0, 0, 2, 0x01];
    attr(&mut b, 0x21, "job-id", &5i32.to_be_bytes());
    b.push(0x03);
    for n in 0..b.len() { assert!(Response::parse(&b[..n]).is_none(), "cut at {}", n); }
    assert!(Response::parse(&b).is_some());
    // An integer of the wrong length, a value before any group, another value with nothing before it.
    let mut bad = alloc::vec![0x01, 0x01, 0, 0, 0, 0, 0, 2, 0x01];
    attr(&mut bad, 0x21, "job-id", &[0, 5]);
    bad.push(3);
    assert!(Response::parse(&bad).is_none());
    let mut bad = alloc::vec![0x01, 0x01, 0, 0, 0, 0, 0, 2];
    attr(&mut bad, 0x41, "x", b"y");
    bad.push(3);
    assert!(Response::parse(&bad).is_none());
    let mut bad = alloc::vec![0x01, 0x01, 0, 0, 0, 0, 0, 2, 0x01];
    attr(&mut bad, 0x41, "", b"y");
    bad.push(3);
    assert!(Response::parse(&bad).is_none());
}

#[test]
fn error_statuses_read_as_words() {
    assert_eq!(ipp::status_text(0x040A), "the printer does not take that document format");
    assert_eq!(ipp::status_text(0x0507), "the printer is busy");
    assert_eq!(ipp::status_text(0x0999), "the printer answered status 0x0999");
}

#[test]
fn printer_addresses() {
    let u = PrinterUri::parse("ipp://10.0.2.2:47631/ipp/print").unwrap();
    assert_eq!((u.host.as_str(), u.port, u.path.as_str()), ("10.0.2.2", 47631, "/ipp/print"));
    assert_eq!(u.text(), "ipp://10.0.2.2:47631/ipp/print");
    let u = PrinterUri::parse("ipp://printer.local").unwrap();
    assert_eq!((u.port, u.path.as_str()), (631, "/"));
    assert_eq!(u.text(), "ipp://printer.local/");
    for bad in ["http://x/ipp", "ipp://", "ipp://:631/x", "ipp://h:0/x", "ipp://h:99999/x", "ipp://a b/x", "ipp://h/x y", "ipp://h/x?q", "ipp://u@h/x"] {
        assert!(PrinterUri::parse(bad).is_none(), "{}", bad);
    }
}

#[test]
fn http_post_and_answers() {
    let p = http::post("10.0.2.2", 47631, "/ipp/print", b"abc");
    let t = core::str::from_utf8(&p).unwrap();
    assert!(t.starts_with("POST /ipp/print HTTP/1.1\r\nHost: 10.0.2.2:47631\r\nContent-Type: application/ipp\r\nContent-Length: 3\r\n"));
    assert!(t.ends_with("\r\n\r\nabc"));

    let a = b"HTTP/1.1 200 OK\r\nContent-Type: application/ipp\r\nContent-Length: 5\r\n\r\nhello";
    assert_eq!(http::answer(a, false), Answer::Done(200, b"hello".to_vec()));
    assert_eq!(http::answer(&a[..a.len() - 1], false), Answer::Partial);
    assert_eq!(http::answer(&a[..a.len() - 1], true), Answer::Bad);
    assert_eq!(http::answer(&a[..20], false), Answer::Partial);

    let c = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nhel\r\n2;x=1\r\nlo\r\n0\r\n\r\n";
    assert_eq!(http::answer(c, false), Answer::Done(200, b"hello".to_vec()));
    assert_eq!(http::answer(&c[..c.len() - 8], false), Answer::Partial);

    let close = b"HTTP/1.0 200 OK\r\nServer: x\r\n\r\nall of it";
    assert_eq!(http::answer(close, false), Answer::Partial);
    assert_eq!(http::answer(close, true), Answer::Done(200, b"all of it".to_vec()));

    let cont = b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 426 Upgrade Required\r\nContent-Length: 0\r\n\r\n";
    assert_eq!(http::answer(cont, false), Answer::Done(426, Vec::new()));

    for bad in [&b"SMTP 220 hi\r\n\r\n"[..], b"HTTP/1.1 abc OK\r\n\r\n", b"HTTP/1.1 200 OK\r\nContent-Length: 99999999\r\n\r\n", b"HTTP/1.1 200 OK\r\nnocolon\r\n\r\n",
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n"] {
        assert_eq!(http::answer(bad, false), Answer::Bad, "{:?}", core::str::from_utf8(bad));
    }
}

/// A printer is any machine on the network: its answer may be made to break the reader.
#[test]
fn http_answers_made_to_break_the_reader() {
    // A chunk size whose sum with what is already there wraps (it passed the limit and then cut a slice backwards).
    for size in ["ffffffffffffffff", "fffffffffffffffe", "7fffffffffffffff", "100001"] {
        let a = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n{size}\r\nx\r\n");
        assert_eq!(http::answer(a.as_bytes(), false), Answer::Bad, "{size}");
    }
    // Interim answers: a few are skipped, an endless row of them is refused (it went one call deeper for each).
    let real = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
    let interim = "HTTP/1.1 100 Continue\r\n\r\n";
    assert_eq!(http::answer(format!("{}{real}", interim.repeat(3)).as_bytes(), false), Answer::Done(200, b"ok".to_vec()));
    assert_eq!(http::answer(format!("{}{real}", interim.repeat(70_000)).as_bytes(), false), Answer::Bad);
    // An answer without an end.
    let mut a = b"HTTP/1.1 200 OK\r\n\r\n".to_vec();
    assert_eq!(http::answer(&a, false), Answer::Partial);
    a.resize(http::ANSWER_MAX + 1, b'x');
    assert_eq!(http::answer(&a, false), Answer::Bad);
}
