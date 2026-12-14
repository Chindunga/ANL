//! Runs the commands against swtpm over TCP and writes a quote for `tpm2_checkquote`:
//! `cargo run --example swtpm -- <port> <out-dir> <nonce-hex>`.
use aurora_tpm2::*;
use std::io::{Read, Write};
use std::net::TcpStream;

struct Tcp(TcpStream);
impl Transport for Tcp {
    fn exec(&mut self, cmd: &[u8]) -> Result<Vec<u8>, Error> {
        self.0.write_all(cmd).map_err(|_| Error::Io("write"))?;
        let mut head = [0u8; 10];
        self.0.read_exact(&mut head).map_err(|_| Error::Io("read"))?;
        let n = u32::from_be_bytes(head[2..6].try_into().unwrap()) as usize;
        let mut rest = vec![0u8; n - 10];
        self.0.read_exact(&mut rest).map_err(|_| Error::Io("read"))?;
        let mut r = head.to_vec(); r.extend(rest); Ok(r)
    }
}
fn hex(b: &[u8]) -> String { b.iter().map(|x| format!("{:02x}", x)).collect() }
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let mut t = Tcp(TcpStream::connect(("127.0.0.1", a[1].parse::<u16>().unwrap())).unwrap());
    let out = std::path::Path::new(&a[2]);
    let nonce: Vec<u8> = (0..a[3].len() / 2).map(|i| u8::from_str_radix(&a[3][i * 2..i * 2 + 2], 16).unwrap()).collect();
    startup(&mut t).unwrap();
    let before = pcr_read(&mut t, &[9]).unwrap();
    pcr_extend(&mut t, 9, &[0x11; 32]).unwrap();
    let after = pcr_read(&mut t, &[0, 1, 2, 3, 4, 5, 6, 7, 9, 10]).unwrap();
    println!("pcr9 before {} after {}", hex(&before[0].1), hex(&after.iter().find(|p| p.0 == 9).unwrap().1));
    let ak = create_ak(&mut t).unwrap();
    let ak2 = create_ak(&mut t).unwrap();
    println!("same key twice: {}", ak.public == ak2.public);
    flush(&mut t, ak2.handle).unwrap();
    let q = quote(&mut t, &ak, &nonce, &[0, 1, 2, 3, 4, 5, 6, 7, 9, 10]).unwrap();
    let at = parse_attest(&q.attest).unwrap();
    println!("quote nonce ok {} pcrs {:?}", at.nonce == nonce, at.pcr_select);
    flush(&mut t, ak.handle).unwrap();
    std::fs::write(out.join("ak.pub"), &ak.public).unwrap();
    std::fs::write(out.join("quote.msg"), &q.attest).unwrap();
    std::fs::write(out.join("quote.sig"), &q.signature).unwrap();
    let mut vals = Vec::new();
    for (_, v) in &after { vals.extend_from_slice(v); }
    std::fs::write(out.join("pcrvals.bin"), &vals).unwrap();
}
