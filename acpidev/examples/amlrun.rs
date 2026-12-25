//! Runs methods of an AML table and prints what they answer, one line each, for `scripts/aml-compare.py`:
//! `amlrun TABLE METHOD...`. Memory (address space 0) and the embedded controller (3) are there, and start as zeros.
use acpidev::aml::{Aml, Hardware, Name, Value, ROOT};
use std::collections::BTreeMap;

#[derive(Default)]
struct Plain(BTreeMap<(u8, u64), u8>);
impl Hardware for Plain {
    fn read(&mut self, s: u8, at: u64, bits: u32) -> Option<u64> { Some((0..bits as u64 / 8).rev().fold(0, |a, i| a << 8 | *self.0.get(&(s, at + i)).unwrap_or(&0) as u64)) }
    fn write(&mut self, s: u8, at: u64, bits: u32, v: u64) -> Option<()> { for i in 0..bits as u64 / 8 { self.0.insert((s, at + i), (v >> (i * 8)) as u8); } Some(()) }
}

fn show(v: &Value) -> String {
    match v {
        Value::Int(n) => format!("{:X}", n),
        Value::Str(_) => format!("{:?}", v.as_str().unwrap()),
        Value::Buf(b) => format!("<{}>", b.borrow().iter().map(|b| format!("{:02X}", b)).collect::<Vec<_>>().join(" ")),
        Value::Pkg(_) => format!("({})", v.items().unwrap().iter().map(show).collect::<Vec<_>>().join(", ")),
        Value::None => "none".into(),
        _ => "ref".into(),
    }
}

fn main() {
    let mut a = std::env::args().skip(1);
    let t = std::fs::read(a.next().expect("table")).expect("read");
    let mut aml = Aml::new(Plain::default());
    aml.refill(10_000_000);
    let r = aml.load(t[8], true, &t[36..]);
    eprintln!("load: {:?} {:?}", r, aml.notes);
    for m in a {
        aml.refill(1_000_000);
        let r = aml.find(ROOT, &Name::new(&m)).map(|id| aml.eval(id, &[]));
        println!("{} {}", m, match r { Some(Ok(v)) => show(&v), Some(Err(e)) => format!("error {:?}", e), None => "missing".into() });
    }
}
