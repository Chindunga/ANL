//! `draw <file.pdf> <page, from 1> <pixels for each inch> <out.ppm>`: a page as a picture, on the computer AuroraOS is built on.
use std::io::Write;
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let t0 = std::time::Instant::now();
    let data = std::fs::read(&a[0]).unwrap();
    let pdf = match pdf::Pdf::new_with_password(data, a.get(4).map_or("", |s| s)) { Ok(p) => p, Err(e) => { eprintln!("{e:?}"); std::process::exit(1) } };
    let doc = pdf::Doc::new(&pdf);
    let n: usize = a[1].parse::<usize>().unwrap() - 1;
    let k = a[2].parse::<f64>().unwrap() / 72.0;
    let Some((w, h)) = doc.size(n) else { eprintln!("no such page"); std::process::exit(2) };
    let area = pdf::Area::new(0, 0, (w as f64 * k).ceil() as i32, (h as f64 * k).ceil() as i32);
    let t1 = std::time::Instant::now();
    let l = doc.draw(n, k, k, area, &|| false).unwrap();
    let t2 = std::time::Instant::now();
    let mut o = format!("P6\n{} {}\n255\n", area.width(), area.height()).into_bytes();
    o.extend(l.px.iter().flat_map(|p| [p[0], p[1], p[2]]));
    std::fs::File::create(&a[3]).unwrap().write_all(&o).unwrap();
    println!("{} pages, page {}: {}x{}, open {:?}, draw {:?}", doc.pages(), n + 1, area.width(), area.height(), t1 - t0, t2 - t1);
}
