//! What a printer sends back (any machine on the network can be one): HTTP answers, cut at every fuzzer-chosen
//! place as the network cuts them, the IPP answer inside, and printer addresses typed or found.
#![no_main]
use libfuzzer_sys::fuzz_target;
use printproto::{http, ipp, options::{self, Can, Options}, uri};

fuzz_target!(|data: &[u8]| {
    let Some((&cut, data)) = data.split_first() else { return };
    let part = &data[..data.len() * cut as usize / 255];
    let early = http::answer(part, false);
    match http::answer(data, true) {
        http::Answer::Done(code, body) => {
            assert!((100..600).contains(&code) && body.len() <= http::BODY_MAX);
            let _ = ipp::Response::parse(&body);
        }
        // Whatever ends in an error cannot have been whole earlier, unless what came after was not read.
        http::Answer::Partial => panic!("a closed connection has no more to wait for ({early:?})"),
        http::Answer::Bad => {}
    }
    if let Some(r) = ipp::Response::parse(data) {
        let _ = (r.ok(), r.int("job-id"), r.texts("document-format-supported").len(), r.text("printer-info"));
        let _ = (ipp::status_text(r.status), options::left_out(&r.ignored()));
        // What it can do goes on as a line of text, which reads back as the same.
        let can = Can::of(&r);
        assert_eq!(Can::parse(&can.text()).as_ref(), Some(&can));
        let _ = can.about();
    }
    if let Ok(t) = core::str::from_utf8(data) {
        if let Some(o) = Options::parse(t) {
            assert_eq!(Options::parse(&o.text()).as_ref(), Some(&o));
            if let Some(c) = Can::parse(t) { let _ = o.refused_by(&c); }
        }
        if let Some(u) = uri::PrinterUri::parse(t) { assert!(uri::PrinterUri::parse(&u.text()).is_some(), "{t:?} -> {:?}", u.text()); }
    }
});
