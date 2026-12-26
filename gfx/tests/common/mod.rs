//! A desktop to test against: nothing behind it.
use aurora_gfx::provider::{Found, Item, Provider, Run};
use aurora_gfx::{Desktop, Fonts};

#[allow(dead_code)]
pub struct System;
impl Provider for System {
    fn user_name(&self) -> String { "alice".into() }
    fn is_admin(&self) -> bool { false }
    fn home(&self) -> String { "/home/alice".into() }
    fn prompt(&self) -> String { "$".into() }
    fn secret_at(&self, l: &str) -> Option<usize> { l.strip_prefix("become admin ").filter(|r| !r.is_empty()).map(|_| 13) }
    fn list(&mut self, _: &str) -> Result<Vec<Item>, String> { Ok(Vec::new()) }
    fn read_text(&mut self, _: &str) -> Result<String, String> { Err("no".into()) }
    fn is_dir(&mut self, _: &str) -> Option<bool> { None }
    fn search(&mut self, _: &str, _: usize) -> Vec<Found> { Vec::new() }
    fn run(&mut self, _: &str) -> Run { Run::default() }
    fn free_text(&mut self) -> String { String::new() }
    fn sphere_note(&mut self, _: &str) -> String { String::new() }
    fn about(&mut self) -> Vec<(String, String)> { Vec::new() }
    fn complete(&self, _: &str) -> Vec<String> { Vec::new() }
}

#[allow(dead_code)]
pub fn fonts() -> Fonts {
    Fonts::new(include_bytes!("../../../assets/fonts/Inter-Regular-sub.ttf"), include_bytes!("../../../assets/fonts/Inter-SemiBold-sub.ttf"),
        include_bytes!("../../../assets/fonts/JetBrainsMono-Regular-sub.ttf"))
}

#[allow(dead_code)]
pub fn desktop() -> Desktop { Desktop::new(1280, 800, fonts(), &mut System, Vec::new(), "08:30".into()) }
