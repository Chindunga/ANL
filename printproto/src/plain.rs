//! Printers that print what they are sent, as those on USB do that speak no IPP. Such a printer names the languages it reads in
//! its IEEE 1284 device ID. A PDF document or raster goes to one that reads it as it is, and pages that are drawn here as
//! PWG raster, PCL (`pcl`) or Apple raster, whichever it reads, in this order. What the languages have no words for is said in PJL, HP's language for what is around a job.
use crate::options::{Can, Kinds, Options, Raster, Sides, COPIES_MAX};
use crate::pcl;
use crate::raster::Back;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// "What comes next is PJL": before and after each job.
const UEL: &str = "\x1b%-12345X";

pub struct Plain { pub can: Can, /// Pages that are drawn go to it as PCL.
    pub pcl: bool, postscript: bool, raster: bool, pjl: bool }

impl Plain {
    /// From the languages it names, with commas between them.
    pub fn of(reads: &str) -> Plain {
        let has = |f: fn(&str) -> bool| reads.split(',').any(|l| f(&l.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_lowercase()).collect::<String>()));
        // (PCL XL, which is also called PCL 6, is another language, and so is that of printers whose driver does the work.)
        let pcl = has(|l| matches!(l, "pcl" | "pcl3" | "pcl5" | "pcl5e" | "pcl5c"));
        let raster = has(|l| l.starts_with("pwg"));
        // (Its fineness it does not say: every one that takes it takes 300 or 600, and most both.)
        let apple = !raster && !pcl && has(|l| l == "urf");
        let (pjl, pdf) = (has(|l| l == "pjl"), has(|l| l.starts_with("pdf")));
        let drawn = (pcl || raster || apple).then_some(Raster { dpi: pcl::DPI, back: Back::Normal, kinds: Kinds::Grey, apple });
        // It does not say whether it can print on both sides, nor what paper it has: one that cannot prints on one side.
        let papers = if drawn.is_some() || pdf { pcl::PAPERS.iter().map(|p| String::from(p.0)).collect() } else { Vec::new() };
        Plain { can: Can { copies: if pjl { COPIES_MAX } else { 1 }, two_sided: pjl || pcl, papers, pdf, raster: drawn, ..Can::default() }, pcl: pcl && !raster, postscript: has(|l| l.starts_with("postscript") || l == "ps"), raster, pjl }
    }

    /// What goes before a document of this type, sent as it is, and what after it. None: it does not read that, and would print
    /// it as pages of signs.
    pub fn around(&self, format: &str, how: &Options) -> Option<(Vec<u8>, Vec<u8>)> {
        let language = match format {
            "application/pdf" if self.can.pdf => "PDF",
            "application/postscript" if self.postscript => "POSTSCRIPT",
            "image/pwg-raster" if self.raster => "",
            "image/urf" if self.can.raster.is_some_and(|r| r.apple) => "",
            "application/vnd.hp-pcl" if self.pcl => "PCL",
            _ => return None,
        };
        Some(self.wrap(language, how))
    }

    /// The same for pages that are drawn here.
    pub fn around_pages(&self) -> (Vec<u8>, Vec<u8>) { self.wrap(if self.pcl { "PCL" } else { "" }, &Options::default()) }

    fn wrap(&self, language: &str, how: &Options) -> (Vec<u8>, Vec<u8>) {
        // (PJL has no word that all printers know for raster; they recognise it.)
        if !self.pjl || language.is_empty() { return (Vec::new(), Vec::new()); }
        let mut t = format!("{UEL}@PJL\r\n");
        if how.copies > 1 { t.push_str(&format!("@PJL SET COPIES={}\r\n", how.copies)); }
        if let Some(s) = how.sides {
            t.push_str(if s == Sides::One { "@PJL SET DUPLEX=OFF\r\n" } else { "@PJL SET DUPLEX=ON\r\n" });
            if s != Sides::One { t.push_str(if s == Sides::Long { "@PJL SET BINDING=LONGEDGE\r\n" } else { "@PJL SET BINDING=SHORTEDGE\r\n" }); }
        }
        if let Some(p) = pcl::paper(&how.paper) { t.push_str(&format!("@PJL SET PAPER={}\r\n", p.2)); }
        if how.grey { t.push_str("@PJL SET RENDERMODE=GRAYSCALE\r\n"); }
        if language == "PCL" { t.push_str(&format!("@PJL SET RESOLUTION={}\r\n", pcl::DPI)); }
        t.push_str(&format!("@PJL ENTER LANGUAGE={language}\r\n"));
        (t.into_bytes(), Vec::from(UEL))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_printer_reads() {
        let of = |t: &str| { let p = Plain::of(t); (p.can.pdf, p.can.raster.is_some(), p.pcl, p.postscript, p.pjl) };
        assert_eq!(of("PJL,PML,PCL,POSTSCRIPT,PDF"), (true, true, true, true, true));
        assert_eq!(of("PCL5e, PCLXL"), (false, true, true, false, false));
        assert_eq!(of("PWG_RASTER,PCL"), (false, true, false, false, false));
        for t in ["", "PCLXL,PCL6", "PCL3GUI,DW-PCL", "ESCPL2,BDC,D4"] { assert_eq!(of(t), (false, false, false, false, false), "{t}"); }
        // What it can do goes on as text, and a text file is drawn for it.
        let p = Plain::of("PCL");
        assert_eq!(Can::parse(&p.can.text()), Some(p.can.clone()));
        assert!(p.can.drawn("text/plain") && p.can.drawn("application/pdf") && !Plain::of("PDF,PJL").can.drawn("application/pdf"));
    }

    #[test]
    fn what_is_around_a_document() {
        let p = Plain::of("PJL,PDF,PCL");
        let how = Options { copies: 2, sides: Some(Sides::Short), paper: String::from("na_letter_8.5x11in"), ..Options::default() };
        let (a, b) = p.around("application/pdf", &how).unwrap();
        assert_eq!(core::str::from_utf8(&a).unwrap(), "\x1b%-12345X@PJL\r\n@PJL SET COPIES=2\r\n@PJL SET DUPLEX=ON\r\n@PJL SET BINDING=SHORTEDGE\r\n@PJL SET PAPER=LETTER\r\n@PJL ENTER LANGUAGE=PDF\r\n");
        assert_eq!(b, b"\x1b%-12345X");
        assert!(p.around("application/octet-stream", &how).is_none() && p.around("application/postscript", &how).is_none());
        assert_eq!(p.around_pages().0, b"\x1b%-12345X@PJL\r\n@PJL SET RESOLUTION=300\r\n@PJL ENTER LANGUAGE=PCL\r\n");
        assert_eq!(Plain::of("PDF").around("application/pdf", &Options::default()), Some((Vec::new(), Vec::new())));
    }
}
