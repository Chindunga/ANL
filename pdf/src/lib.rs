//! PDF documents, drawn and read on this computer (docs/adr/0014-pdf-documents.md).
#![no_std]
extern crate alloc;
pub mod canvas;
pub mod device;
pub mod image;
pub mod raster;
pub mod text;
pub mod ways;

use canvas::Layer;
use device::{Canvas, Shared};
use hayro_interpret::util::TransformExt;
use hayro_interpret::{interpret_page, Context, InterpreterCache, InterpreterSettings};
pub use hayro_interpret;
pub use hayro_syntax::{DecryptionError, LoadPdfError, Pdf, PdfData};
use hayro_syntax::page::Page;
use kurbo::{Affine, Rect};
use text::{Letter, Words};
use alloc::string::String;
use alloc::vec::Vec;
pub use raster::Area;

/// A document that is open, with what its pages have in common.
pub struct Doc<'a> { pdf: &'a Pdf, cache: InterpreterCache<'a>, shared: Shared, settings: InterpreterSettings }

impl<'a> Doc<'a> {
    pub fn new(pdf: &'a Pdf) -> Self { Doc { pdf, cache: InterpreterCache::new(), shared: Shared::default(), settings: InterpreterSettings::default() } }
    pub fn pages(&self) -> usize { self.pdf.pages().len() }
    fn page(&self, n: usize) -> Option<&'a Page<'a>> { self.pdf.pages().get(n) }
    /// The width and height of a page as it is seen, in points (72 of them are an inch).
    pub fn size(&self, n: usize) -> Option<(f32, f32)> { self.page(n).map(|p| p.render_dimensions()) }

    /// Draws a part of a page on white: `area` of the picture that the page has with so many pixels for each point.
    /// None if there is no such page, or `stop` said to stop.
    pub fn draw(&self, n: usize, sx: f64, sy: f64, area: Area, stop: &dyn Fn() -> bool) -> Option<Layer> {
        let page = self.page(n)?;
        let t = Affine::scale_non_uniform(sx, sy) * page.initial_transform(true).to_kurbo();
        let mut canvas = Canvas::new(&self.shared, stop, area, [255; 4]);
        let all = Rect::new(area.x0 as f64, area.y0 as f64, area.x1 as f64, area.y1 as f64);
        let mut cx = Context::new(t, all, &self.cache, page.xref(), self.settings.clone());
        interpret_page(page, &mut cx, &mut canvas);
        (!canvas.stopped()).then(|| canvas.done())
    }

    /// The words of a page. Empty if it has none (a page that was scanned is only a picture).
    pub fn text(&self, n: usize) -> Vec<Letter> {
        let Some(page) = self.page(n) else { return Vec::new() };
        let (w, h) = page.render_dimensions();
        let all = Rect::new(0.0, 0.0, w as f64, h as f64);
        let mut words = Words::new(all);
        let mut cx = Context::new(page.initial_transform(true).to_kurbo(), all, &self.cache, page.xref(), self.settings.clone());
        interpret_page(page, &mut cx, &mut words);
        words.done()
    }

    /// What the document says it is called, if it does.
    pub fn title(&self) -> Option<String> {
        let t = text::plain(self.pdf.metadata().title.as_deref()?);
        let t: String = t.trim().chars().map(|c| if c.is_control() { ' ' } else { c }).take(200).collect();
        (!t.is_empty()).then_some(t)
    }
}
