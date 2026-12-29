use alloc::format;
use crate::http::{self, Answer};
use crate::ipp::{self, Response, Value};
use crate::options::{self, Can, Kinds, Options, Raster, Sides};
use crate::raster::{self, Back};
use crate::uri::PrinterUri;
use alloc::string::String;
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
    let b = ipp::print_job(7, "ipp://10.0.2.2:47631/ipp/print", "alice", "notes.txt", "text/plain", &Options::default(), doc);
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

/// What was chosen comes in the job's group, after the operation's (RFC 8011 §4.2.1).
#[test]
fn what_a_person_chose_is_in_the_request() {
    let how = Options { copies: 3, sides: Some(Sides::Long), grey: true, paper: "iso_a4_210x297mm".into(), pages: alloc::vec![(1, 3), (5, 5)] };
    let b = ipp::print_job(7, "ipp://h/x", "alice", "a.pdf", "application/pdf", &how, b"%PDF");
    let mut want = alloc::vec![0x02];
    attr(&mut want, 0x21, "copies", &3i32.to_be_bytes());
    attr(&mut want, 0x44, "sides", b"two-sided-long-edge");
    attr(&mut want, 0x44, "print-color-mode", b"monochrome");
    attr(&mut want, 0x44, "media", b"iso_a4_210x297mm");
    attr(&mut want, 0x33, "page-ranges", &[0, 0, 0, 1, 0, 0, 0, 3]);
    attr(&mut want, 0x33, "", &[0, 0, 0, 5, 0, 0, 0, 5]);
    want.extend_from_slice(b"\x03%PDF");
    assert!(b.ends_with(&want));
    let r = Response::parse(&b).unwrap();
    assert_eq!((r.int("copies"), r.get("copies").unwrap().group, r.get("document-format").unwrap().group), (Some(3), ipp::TAG_JOB, ipp::TAG_OPERATION));
    assert_eq!(r.get("page-ranges").unwrap().values, [Value::Range(1, 3), Value::Range(5, 5)]);
    // As a line of text and back.
    assert_eq!(how.text(), "copies=3 sides=two-sided-long-edge grey paper=iso_a4_210x297mm pages=1-3,5");
    assert_eq!((Options::parse(&how.text()), Options::parse("")), (Some(how), Some(Options::default())));
    for bad in ["copies=0", "copies=100", "copies=x", "sides=both", "paper=A4!", "paper=", "pages=3-1", "pages=2,2", "colour", "x=y"] { assert_eq!(Options::parse(bad), None, "{bad}"); }
}

#[test]
fn pages_and_papers_as_people_write_them() {
    assert_eq!(options::pages(" 1-3, 5,8- "), Ok(alloc::vec![(1, 3), (5, 5), (8, 9999)]));
    assert_eq!((options::pages(""), options::pages("  ")), (Ok(Vec::new()), Ok(Vec::new())));
    assert_eq!(options::pages_text(&options::pages("1-3,5,8-").unwrap()), "1-3,5,8-");
    for bad in ["0", "1-0", "-3", "a", "1,,2", "3,1", "1-5,5", "1-2-3", "10000", "4294967297"] { assert!(options::pages(bad).is_err(), "{bad}"); }
    assert!(options::pages(&(1..40).map(|n| format!("{n}")).collect::<Vec<_>>().join(",")).is_err());
    assert_eq!(options::paper("A4").as_deref(), Some("iso_a4_210x297mm"));
    assert_eq!(options::paper("no. 10 envelope").as_deref(), Some("na_number-10_4.125x9.5in"));
    assert_eq!(options::paper("om_small-photo_100x150mm").as_deref(), Some("om_small-photo_100x150mm"));
    assert_eq!([options::paper_size("iso_a4_210x297mm"), options::paper_size("na_number-10_4.125x9.5in"), options::paper_size("na_letter_8.5x11in")], [Some((21000, 29700)), Some((10477, 24130)), Some((21590, 27940))]);
    for bad in ["iso_a4", "a_b_c", "x_1x1mm", "x_9999x10mm", "x_210x297", "x_-5x10in", "x_1.2345x10in", "x_.5x3in", "x_1e3x5in", ""] { assert_eq!(options::paper_size(bad), None, "{bad}"); }
    assert_eq!((options::paper("a9"), options::paper("a b_c")), (None, None));
    assert_eq!(options::paper_name("om_small-photo_100x150mm"), "small photo (100 x 150 mm)");
    assert_eq!((options::paper_name("na_letter_8.5x11in"), options::paper_name("odd"), options::paper_name("a_b_c")), ("Letter".into(), "odd".into(), "a_b_c".into()));
}

#[test]
fn what_a_printer_can_do() {
    let mut b = alloc::vec![0x01, 0x01, 0x00, 0x00, 0, 0, 0, 2, 0x04];
    attr(&mut b, 0x33, "copies-supported", &[0, 0, 0, 1, 0, 0, 3, 0xE7]);
    attr(&mut b, 0x44, "sides-supported", b"one-sided");
    attr(&mut b, 0x44, "", b"two-sided-long-edge");
    attr(&mut b, 0x44, "sides-default", b"two-sided-long-edge");
    attr(&mut b, 0x44, "print-color-mode-supported", b"color");
    attr(&mut b, 0x44, "", b"monochrome");
    attr(&mut b, 0x22, "page-ranges-supported", &[1]);
    attr(&mut b, 0x44, "media-supported", b"na_letter_8.5x11in");
    for m in ["custom_max_216x356mm", "iso_a5_148x210mm", "iso_a4_210x297mm", "roc_16k_7.75x10.75in", "BAD NAME"] { attr(&mut b, 0x44, "", m.as_bytes()); }
    attr(&mut b, 0x44, "media-default", b"iso_a4_210x297mm");
    attr(&mut b, 0x44, "media-ready", b"iso_a4_210x297mm");
    attr(&mut b, 0x44, "", b"om_card_54x86mm");
    b.push(0x03);
    let can = Can::of(&Response::parse(&b).unwrap());
    assert_eq!(can.text(), "copies=99 sides=two-sided-long-edge grey pages papers=iso_a4_210x297mm,om_card_54x86mm,na_letter_8.5x11in,iso_a5_148x210mm");
    assert_eq!((Can::parse(&can.text()).as_ref(), can.about()), (Some(&can), "both sides, colour, A4, card (54 x 86 mm), Letter, A5".into()));
    // How it takes documents: this one no text, but pages that are drawn for it.
    assert_eq!((can.text, can.raster, can.drawn("text/plain")), (false, None, false));
    b.pop();
    attr(&mut b, 0x49, "document-format-supported", b"application/pdf");
    attr(&mut b, 0x49, "", b"image/pwg-raster");
    let most = Can::of(&Response::parse(&[&b[..], &[3]].concat()).unwrap());
    assert_eq!(most.raster, Some(Raster { dpi: 300, back: Back::Normal, kinds: Kinds::Grey, apple: false }), "what the standard asks of every one");
    let dots = |x: i32, y: i32, unit: u8| [&x.to_be_bytes()[..], &y.to_be_bytes(), &[unit]].concat();
    attr(&mut b, 0x32, "pwg-raster-document-resolution-supported", &dots(120, 120, 4));
    for d in [dots(1200, 1200, 3), dots(600, 600, 3), dots(300, 600, 3), dots(200, 200, 3)] { attr(&mut b, 0x32, "", &d); }
    attr(&mut b, 0x44, "pwg-raster-document-type-supported", b"srgb_8");
    attr(&mut b, 0x44, "pwg-raster-document-sheet-back", b"rotated");
    let odd = Can::of(&Response::parse(&[&b[..], &[3]].concat()).unwrap());
    assert_eq!(odd.raster, Some(Raster { dpi: 600, back: Back::Rotated, kinds: Kinds::Colour, apple: false }));
    assert!(odd.text().ends_with(" pdf raster=600/rotated/srgb") && Can::parse(&odd.text()).as_ref() == Some(&odd));
    assert!(odd.drawn("text/plain") && odd.pdf && !odd.drawn("application/pdf"));
    let plain = Can { pdf: false, ..odd.clone() };
    assert!(plain.drawn("application/pdf") && plain.with("application/pdf").pages && options::drawable("application/pdf") && !options::drawable("image/gif"));
    // Of those any pages can be printed, any number of times, whatever the printer can.
    let few = Can { copies: 1, pages: false, ..odd.clone() };
    assert_eq!((few.clone().with("text/plain").copies, few.clone().with("text/plain").pages, few.clone().with("application/pdf")), (99, true, few));
    // Apple raster if there is no other. What it takes it says in words of its own.
    for (words, formats, want) in [
        (&["V1.4", "CP99", "W8", "SRGB24", "ADOBERGB24-48", "DM3", "RS300-600", "PQ3-4-5"][..], &["image/urf"][..], Some("urf=300/rotated/both")),
        (&["W8-16", "RS600", "DM1"], &["image/urf", "image/jpeg"], Some("urf=600/normal")),
        (&["SRGB24", "RS203", "DM2"], &["image/urf"], Some("urf=203/flipped/srgb")),
        (&["W8", "RS300"], &["image/pwg-raster", "image/urf"], Some("raster=300/normal")),
        (&["CMYK32", "RS300"], &["image/urf"], None), (&["W8"], &["image/urf"], None), (&["W8", "RS300"], &["image/jpeg"], None),
    ] {
        let mut b = alloc::vec![0x01, 0x01, 0x00, 0x00, 0, 0, 0, 2, 0x04];
        for (name, tag, all) in [("urf-supported", 0x44, words), ("document-format-supported", 0x49, formats)] { for (i, w) in all.iter().enumerate() { attr(&mut b, tag, if i == 0 { name } else { "" }, w.as_bytes()); } }
        b.push(0x03);
        let can = Can::of(&Response::parse(&b).unwrap());
        assert_eq!(can.text().split(' ').find(|w| w.starts_with("urf") || w.starts_with("raster")), want, "{words:?}");
        assert_eq!(Can::parse(&can.text()), Some(can));
    }
    for (kinds, takes) in [(&b"black_1"[..], None), (b"sgray_8", Some(300))] {
        let mut b = alloc::vec![0x01, 0x01, 0x00, 0x00, 0, 0, 0, 2, 0x04];
        attr(&mut b, 0x49, "document-format-supported", b"Text/Plain; charset=utf-8");
        attr(&mut b, 0x49, "", b"image/pwg-raster");
        attr(&mut b, 0x44, "pwg-raster-document-type-supported", kinds);
        b.push(3);
        let c = Can::of(&Response::parse(&b).unwrap());
        assert_eq!((c.text, c.raster.map(|r| r.dpi), c.drawn("text/plain")), (true, takes, false));
    }
    // Pictures: those it does not take itself are drawn too, one page each; in colour if it takes that.
    let mut b2 = alloc::vec![0x01, 0x01, 0x00, 0x00, 0, 0, 0, 2, 0x04];
    for (k, f) in ["image/jpeg", "image/pwg-raster", "text/plain"].into_iter().enumerate() { attr(&mut b2, 0x49, if k == 0 { "document-format-supported" } else { "" }, f.as_bytes()); }
    for (k, f) in ["srgb_8", "sgray_8"].into_iter().enumerate() { attr(&mut b2, 0x44, if k == 0 { "pwg-raster-document-type-supported" } else { "" }, f.as_bytes()); }
    b2.push(3);
    let c = Can::of(&Response::parse(&b2).unwrap());
    assert_eq!((c.text().as_str(), Can::parse(&c.text()).as_ref()), ("copies=1 text jpeg raster=300/normal/both", Some(&c)));
    assert_eq!(["image/jpeg", "image/png", "image/bmp", "image/gif"].map(|f| c.drawn(f)), [false, true, true, false]);
    let one = c.with("image/png");
    assert_eq!((one.copies, one.pages, options::format_of("a.PNG"), options::format_of("b.bmp")), (99, false, "image/png", "image/bmp"));
    for bad in ["raster=300", "raster=300/up", "raster=100/normal", "raster=300/normal/x", "raster=300/normal/srgb/x"] { assert_eq!(Can::parse(bad), None, "{bad}"); }
    // One that says nothing of it.
    let old = Can::of(&Response::parse(&[1, 1, 0, 0, 0, 0, 0, 2, 4, 3]).unwrap());
    assert_eq!((old.text(), Can::parse("copies=1")), ("copies=1".into(), Some(old.clone())));
    let o = |t: &str| Options::parse(t).unwrap();
    assert_eq!(o("copies=2 sides=two-sided-short-edge pages=1 paper=iso_a5_148x210mm grey").refused_by(&can), None);
    assert_eq!(o("paper=iso_a3_297x420mm").refused_by(&can).as_deref(), Some("it has no A3"));
    for (t, why) in [("copies=2", "it prints one copy at a time"), ("sides=two-sided-long-edge", "it prints on one side only"), ("pages=2", "it prints whole documents only")] {
        assert_eq!(o(t).refused_by(&old).as_deref(), Some(why));
    }
    assert_eq!((o("sides=one-sided").refused_by(&old), o("paper=iso_a3_297x420mm").refused_by(&old)), (None, None));
    for bad in ["copies=0", "sides=x", "what", "a=b"] { assert_eq!(Can::parse(bad), None, "{bad}"); }
    // What a printer went on without.
    let mut b = alloc::vec![0x01, 0x01, 0x00, 0x01, 0, 0, 0, 2, 0x01];
    attr(&mut b, 0x47, "attributes-charset", b"utf-8");
    b.push(0x05);
    attr(&mut b, 0x44, "sides", b"two-sided-long-edge");
    b.push(0x02);
    attr(&mut b, 0x21, "job-id", &9i32.to_be_bytes());
    b.push(0x03);
    let r = Response::parse(&b).unwrap();
    assert_eq!((r.ok(), r.ignored(), r.int("job-id")), (true, alloc::vec!["sides"], Some(9)));
    assert_eq!(options::left_out(&["sides", "x-evil\nline", "media", "other", "sides"]), "the sides, something else, the paper");
    assert_eq!(options::left_out(&[]), "");
}

#[test]
fn get_printer_attributes_asks_for_several_values_of_one_attribute() {
    let b = ipp::get_printer_attributes(2, "ipp://p/ipp/print", "print");
    assert_eq!(&b[2..4], &[0x00, 0x0B]);
    // Read back with the response reader (the layout of a request and a response is the same after the header).
    let r = Response::parse(&b).unwrap();
    let a = r.get("requested-attributes").unwrap();
    assert_eq!(a.values.len(), 19);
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
    assert_eq!(p, [http::post_start("10.0.2.2", 47631, "/ipp/print", 3), b"abc".to_vec()].concat());
    let t = core::str::from_utf8(&p).unwrap();
    assert!(t.starts_with("POST /ipp/print HTTP/1.1\r\nHost: 10.0.2.2:47631\r\nContent-Type: application/ipp\r\nContent-Length: 3\r\n"));
    assert!(t.ends_with("\r\n\r\nabc") && t.contains("\r\nConnection: close\r\n"));
    let t = String::from_utf8(http::post("localhost", 0, "/ipp/print", b"abc")).unwrap();
    assert!(t.starts_with("POST /ipp/print HTTP/1.1\r\nHost: localhost\r\n") && !t.contains("Connection"));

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

/// Reads rows as the standard describes them.
fn rows(mut b: &[u8], width: usize, px: usize, height: usize) -> (Vec<Vec<u8>>, &[u8]) {
    let mut v: Vec<Vec<u8>> = Vec::new();
    while v.len() < height {
        let n = b[0] as usize + 1;
        b = &b[1..];
        let mut row = Vec::new();
        while row.len() < width * px {
            let c = b[0] as usize;
            assert_ne!(c, 128);
            let k = if c < 128 { px } else { (257 - c) * px };
            let one = &b[1..1 + k];
            for _ in 0..if c < 128 { c + 1 } else { 1 } { row.extend_from_slice(one); }
            b = &b[1 + k..];
        }
        assert_eq!(row.len(), width * px);
        for _ in 0..n { v.push(row.clone()); }
    }
    assert_eq!(v.len(), height);
    (v, b)
}

#[test]
fn rows_of_a_page_come_back() {
    let mut seed = 7u32;
    let mut next = |n: u32| { seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345); (seed >> 16) % n };
    for (width, colour) in [(1u32, false), (2, true), (127, false), (128, true), (129, false), (700, false), (700, true)] {
        let page = raster::Page { dpi: 300, width, height: 0, paper: "iso_a4_210x297mm", size: (21000, 29700), colour, duplex: false, short: false, turned: (false, false), pages: 1, apple: false };
        let mut want: Vec<Vec<u8>> = Vec::new();
        let (mut w, mut out) = (raster::Rows::new(&page), Vec::new());
        for k in 0..60 {
            // Runs of all lengths, single pixels, and the same row often enough to go over what one byte can say.
            let mut row = Vec::new();
            while row.len() < page.row_bytes() {
                let p: Vec<u8> = (0..page.pixel()).map(|_| next(3) as u8 * 100).collect();
                for _ in 0..[1, 1, 2, 3, 130, 300][next(6) as usize] { if row.len() < page.row_bytes() { row.extend_from_slice(&p); } }
            }
            let n = [1, 1, 2, 256, 257, 600][k % 6];
            w.push(&row, n, &mut out);
            for _ in 0..n { want.push(row.clone()); }
        }
        w.flush(&mut out);
        let (got, rest) = rows(&out, width as usize, page.pixel(), want.len());
        assert!(got == want && rest.is_empty(), "{width} {colour}");
        assert!(out.len() < 60 * (page.row_bytes() + page.row_bytes() / 60 + 8) + 60 * 3 * 700, "{}", out.len());
    }
    // A white page takes next to nothing.
    let page = raster::Page { dpi: 300, width: 2480, height: 3508, paper: "iso_a4_210x297mm", size: (21000, 29700), colour: false, duplex: true, short: false, turned: Back::Rotated.turned(false), pages: 2, apple: false };
    let (mut w, mut out) = (raster::Rows::new(&page), Vec::new());
    page.head(&mut out);
    assert_eq!((out.len(), &out[..9], &out[456..464], &out[452..456]), (raster::HEAD, &b"PwgRaster"[..], &[255; 8][..], &[0, 0, 0, 2][..]));
    w.push(&alloc::vec![255; 2480], 3508, &mut out);
    w.flush(&mut out);
    assert_eq!(out.len(), raster::HEAD + 14 * (1 + 2 * 20));
}

#[test]
fn a_document_in_pieces() {
    let mut b = http::post_in_pieces("p.local", 631, "/ipp/print");
    assert!(b.starts_with(b"POST /ipp/print HTTP/1.1\r\nHost: p.local:631\r\n") && b.ends_with(b"\r\n\r\n"));
    assert!(!String::from_utf8_lossy(&b).contains("Content-Length") && String::from_utf8_lossy(&b).contains("\r\nTransfer-Encoding: chunked\r\n"));
    b.clear();
    for p in [&[7u8; 300][..], b"x", b""] { b.extend_from_slice(&http::chunk(p)); }
    assert_eq!((&b[..5], b.len(), &b[b.len() - 11..]), (&b"12c\r\n"[..], 5 + 302 + 3 + 3 + 5, &b"1\r\nx\r\n0\r\n\r\n"[..]));
    // Read back as an answer's chunks are.
    let all = [&b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n"[..], &b].concat();
    assert_eq!(http::answer(&all, false), Answer::Done(200, [&[7u8; 300][..], b"x"].concat()));
}

#[test]
fn apple_raster() {
    let page = raster::Page { dpi: 300, width: 2480, height: 3507, paper: "iso_a4_210x297mm", size: (21000, 29700), colour: true, duplex: true, short: false, turned: (true, true), pages: 258, apple: true };
    let mut b = Vec::new();
    page.begin(&mut b);
    page.head(&mut b);
    assert_eq!((&b[..12], b.len()), (&b"UNIRAST\0\0\0\x01\x02"[..], 12 + raster::APPLE_HEAD));
    assert_eq!(b[12..], [24, 1, 3, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x09, 0xB0, 0, 0, 0x0D, 0xB3, 0, 0, 1, 0x2C, 0, 0, 0, 0, 0, 0, 0, 0]);
    let kind = |p: raster::Page| { let mut b = Vec::new(); p.head(&mut b); [b[0], b[1], b[2]] };
    assert_eq!([kind(raster::Page { colour: false, duplex: false, ..page.clone() }), kind(raster::Page { short: true, ..page })], [[8, 0, 1], [24, 1, 2]]);
}

/// The header CUPS 2.4.7 writes for this page (`cupsRasterInitPWGHeader`, written with `CUPS_RASTER_WRITE_PWG`), the words
/// in it that are not 0.
#[test]
fn a_page_header_is_the_one_cups_writes() {
    let page = raster::Page { dpi: 300, width: 2480, height: 3507, paper: "iso_a4_210x297mm", size: (21000, 29700), colour: false, duplex: true, short: true, turned: Back::Flipped.turned(true), pages: 2, apple: false };
    let mut h = Vec::new();
    page.head(&mut h);
    let words: Vec<(usize, u32)> = (64..1732).step_by(4).map(|i| (i, u32::from_be_bytes(h[i..i + 4].try_into().unwrap()))).filter(|w| w.1 != 0).collect();
    assert_eq!(words, [(272, 1), (276, 300), (280, 300), (292, 595), (296, 841), (340, 1), (352, 595), (356, 841), (368, 1), (372, 2480), (376, 3507), (384, 8), (388, 8), (392, 2480), (400, 18), (420, 1),
        (452, 2), (456, u32::MAX), (460, 1), (480, 0xFF_FFFF)]);
    let text = |at: usize| core::str::from_utf8(&h[at..at + 64]).unwrap().trim_end_matches('\0');
    assert_eq!((text(0), text(1732), h.len()), ("PwgRaster", "iso_a4_210x297mm", raster::HEAD));
}
