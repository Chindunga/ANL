//! `words <file.pdf> <page, from 1>`: the text of a page, its links, and the document's table of contents.
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let pdf = pdf::Pdf::new_with_password(std::fs::read(&a[0]).unwrap(), a.get(2).map_or("", |s| s)).unwrap();
    let doc = pdf::Doc::new(&pdf);
    let n = a[1].parse::<usize>().unwrap() - 1;
    println!("{}", doc.text(n).iter().map(|l| l.c).collect::<String>());
    let ways = pdf::ways::Ways::new(&pdf);
    for l in ways.links(n) { eprintln!("{l:?}"); }
    for e in ways.contents() { eprintln!("{e:?}"); }
    eprintln!("title: {:?}", doc.title());
}
