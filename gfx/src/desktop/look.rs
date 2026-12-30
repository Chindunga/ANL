//! How the desktop looks: light or dark, the wallpaper (one the desktop draws, or a picture of the person's) and the accent
//! colour. What a person chooses is kept in their `~/.aura-prefs`.
//!
//! A picture is read outside the desktop: the kernel has `mediad` decode it (`Provider::backdrop`), and its pixels come later,
//! in the primary output's size. The sign-in screen never shows it: it is behind a person's PIN like their files.
use super::*;
use crate::theme::OWN_WALL;

/// Which values the look's settings have, for `~/.aura-prefs` and the shell's `theme`.
pub fn known(key: &str, value: &str) -> bool {
    match key {
        "mode" => matches!(value, "light" | "dark"),
        "wallpaper" => value == "own" || wallpaper(value).is_some(),
        "accent" => value == "auto" || accent(value).is_some(),
        "keys" => crate::keys::Own::parse(value).is_some(),
        "volume" => crate::volume::parse(value).is_some(),
        "shelf" => shelf::known(value),
        "files" => filelist::View::parse(value).is_some(),
        "bell" | "reopen" => matches!(value, "on" | "off"),
        "scale" => value == "auto" || value.parse().ok().and_then(Scale::from_percent).is_some(),
        "picture" => value.starts_with('/') && !value.contains(char::is_control),
        _ => false,
    }
}
/// The built-in wallpaper or the accent colour with this name, however it is written.
pub fn wallpaper(name: &str) -> Option<usize> { WALLPAPERS.iter().position(|w| w.eq_ignore_ascii_case(name)) }
pub fn accent(name: &str) -> Option<usize> { PRISM.iter().position(|p| p.0.eq_ignore_ascii_case(name)) }
fn wallpaper_name(kind: usize) -> String { WALLPAPERS.get(kind).map_or(String::from("own"), |w| w.to_lowercase()) }
fn accent_name(a: Option<usize>) -> String { a.and_then(|a| PRISM.get(a)).map_or(String::from("auto"), |c| c.0.to_lowercase()) }
fn file_name(path: &str) -> &str { path.rsplit('/').next().unwrap_or(path) }

impl Desktop {
    /// The wallpaper across every output: the primary's beside the same picture made at each extended
    /// output's size, in its canvas column (below an output's height, the canvas is never shown).
    pub(super) fn make_wall_full(&mut self) {
        if self.parts.is_empty() { self.wall_full = None; return; }
        let ((w, h), s) = (self.screen, self.scale);
        let mut full = Canvas::of_pixels(self.comp.back.pw, h, s, 0);
        let mut put = |cx: usize, pic: &Canvas| for y in 0..h {
            let row = y * full.pw + cx;
            full.px[row..row + pic.pw].copy_from_slice(&pic.px[y * pic.pw..(y + 1) * pic.pw]);
        };
        put(0, &self.wall);
        let mut cx = w;
        for o in &self.outs_px {
            put(cx, &if self.wall_kind == OWN_WALL { chrome::fit(&self.wall, o.w, h, s) } else { chrome::wallpaper_kind(self.wall_kind, o.w, h, s) });
            cx += o.w;
        }
        self.wall_full = Some(full);
    }

    /// What is behind the sign-in screen: the wallpaper, out of focus, but never a picture of the person's.
    pub(super) fn lock_backdrop(&self) -> Canvas {
        if self.wall_kind != OWN_WALL { return lock::backdrop(&self.wall); }
        let mut wall = chrome::wallpaper_kind(0, self.screen.0, self.screen.1, self.scale);
        (wall.flat, wall.no_shadows) = (self.wall.flat, self.wall.no_shadows);
        lock::backdrop(&wall)
    }

    pub fn set_theme(&mut self, dark: bool) {
        self.dark = dark;
        for w in &mut self.wins { w.dirty = true; }
        self.dirty_all();
        self.trace.push(format!("theme: {}", if dark { "dark" } else { "light" }));
    }

    /// Applies a wallpaper and accent (None follows the wallpaper) and redraws everything. A picture of the person's stays
    /// where it is, if that is the wallpaper; otherwise it comes with `backdrop`.
    pub fn set_look(&mut self, wall: usize, accent: Option<usize>) {
        let wall = if wall < WALLPAPERS.len() { wall } else { self.wall_kind };
        if self.wall_kind != wall { self.show_wall(chrome::wallpaper_kind(wall, self.screen.0, self.screen.1, self.scale), wall); }
        self.settings.look.wall = wall;
        self.settings.look.accent = accent.filter(|&a| a < PRISM.len());
        self.accent = match self.settings.look.accent { Some(a) => PRISM[a].1, None => chrome::accent_from(&self.wall) };
        if self.access.contrast { self.accent = crate::theme::CONTRAST_ACCENT; }
        self.restyle_sprite();
        for w in &mut self.wins { w.dirty = true; }
        self.dirty_all();
        self.mark(App::Settings);
        self.trace.push(format!("look: {} wallpaper, accent {}", WALLPAPERS.get(wall).unwrap_or(&"own"), accent.and_then(|a| PRISM.get(a)).map(|c| c.0).unwrap_or("auto")));
    }
    fn show_wall(&mut self, wall: Canvas, kind: usize) {
        self.wall = wall;
        self.wall_kind = kind;
        if kind != OWN_WALL { self.own_shown.clear(); }
        self.make_wall_full();
        self.apply_fx();
        self.lock_bg = None;
    }

    /// Builds the wallpaper thumbnails when Appearance is shown the first time, or with another scale.
    pub(super) fn ensure_thumbs(&mut self) {
        if self.settings.look.thumbs.len() == WALLPAPERS.len() { return; }
        let mut v = Vec::new();
        for k in 0..WALLPAPERS.len() {
            let full = if k == self.wall_kind { None } else { Some(chrome::wallpaper_kind(k, self.screen.0, self.screen.1, self.scale)) };
            v.push(self.thumb(full.as_ref().unwrap_or(&self.wall)));
        }
        self.settings.look.thumbs = v;
    }
    pub(super) fn thumb(&self, wall: &Canvas) -> Canvas { chrome::thumbnail(wall, sysui::THUMB_W as usize, sysui::THUMB_H as usize) }

    // ------------------------------------------------------------ choosing

    /// Mode, wallpaper and accent choices on the Appearance page.
    pub(super) fn look_click(&mut self, lx: f32, ly: f32, w: f32, p: &mut dyn Provider) {
        if let Some(i) = (0..2).find(|&i| sysui::mode_rect(i).contains(lx, ly)) { self.choose_mode(i == 1, p); }
        else if sysui::scale_rect(w).contains(lx, ly) { self.settings.look.sel = 1; let r = sysui::scale_rect(w); self.choose_scale(if lx < r.x + r.w * 0.5 { -1 } else { 1 }, p); }
        else if let Some(i) = (0..=WALLPAPERS.len()).find(|&i| sysui::wall_rect(w, i).contains(lx, ly)) { self.choose_wall(i, p); }
        else if let Some(i) = (0..=PRISM.len()).find(|&i| sysui::swatch_rect(i).contains(lx, ly)) { self.choose_accent(i.checked_sub(1), p); }
        else if sysui::again_rect(w).contains(lx, ly) { self.choose_again(p); }
    }

    /// Appearance from the keyboard: Up and Down choose mode, size, wallpaper, accent or the windows of last time; Left and Right change it.
    pub(super) fn look_key(&mut self, k: Key, p: &mut dyn Provider) -> Redraw {
        let sel = self.settings.look.sel;
        let step: i32 = match k {
            Key::Up => { self.settings.look.sel = sel.saturating_sub(1); 0 }
            Key::Down => { self.settings.look.sel = (sel + 1).min(4); 0 }
            Key::Left => -1,
            Key::Right | Key::Enter | Key::Char(' ') => 1,
            _ => return Redraw::None,
        };
        if step != 0 {
            let look = &self.settings.look;
            match sel {
                0 => self.choose_mode(!self.dark, p),
                1 => self.choose_scale(step, p),
                2 => {
                    // The person's own picture is one of them once there is one.
                    let n = WALLPAPERS.len() as i32 + !look.own.is_empty() as i32;
                    self.choose_wall((look.wall as i32 + step).rem_euclid(n) as usize, p);
                }
                4 => self.choose_again(p),
                _ => {
                    let cur = look.accent.map_or(0, |a| a as i32 + 1);
                    self.choose_accent(((cur + step).rem_euclid(PRISM.len() as i32 + 1) as usize).checked_sub(1), p);
                }
            }
        } else {
            self.trace.push(format!("settings: appearance row {}", ["mode", "size", "wallpaper", "accent", "windows"][self.settings.look.sel]));
        }
        self.mark(App::Settings);
        Redraw::Full
    }

    pub(super) fn choose_mode(&mut self, dark: bool, p: &mut dyn Provider) {
        self.set_theme(dark);
        self.mark(App::Settings);
        self.keep("mode", if dark { "dark" } else { "light" }, p);
    }
    /// The next size of everything, or the one before: what suits the screen, and those it has room for.
    fn choose_scale(&mut self, step: i32, p: &mut dyn Provider) {
        let all: Vec<Option<Scale>> = core::iter::once(None).chain(self.scales().into_iter().map(Some)).collect();
        // (One that was chosen on a larger screen may be more than this one has room for.)
        let now = self.settings.look.scale.map(|_| self.scale);
        let i = all.iter().position(|s| *s == now).unwrap_or(0) as i32;
        let to = all[(i + step).rem_euclid(all.len() as i32) as usize].map(Scale::percent);
        self.set_scale(to);
        self.keep("scale", &to.map_or(String::from("auto"), |s| format!("{s}")), p);
        self.mark(App::Settings);
    }
    fn choose_again(&mut self, p: &mut dyn Provider) {
        let on = !self.settings.look.again;
        self.keep("reopen", if on { "on" } else { "off" }, p);
        self.again_set(on, p);
        self.trace.push(format!("settings: windows {} at the next sign-in", if on { "opened again" } else { "not opened again" }));
    }
    fn choose_accent(&mut self, accent: Option<usize>, p: &mut dyn Provider) {
        self.set_look(self.settings.look.wall, accent);
        self.keep("accent", &accent_name(accent), p);
    }
    fn choose_wall(&mut self, kind: usize, p: &mut dyn Provider) {
        if kind < WALLPAPERS.len() {
            self.own_asked = None;
            self.set_look(kind, self.settings.look.accent);
            self.keep("wallpaper", &wallpaper_name(kind), p);
        } else if self.settings.look.own.is_empty() {
            // None yet: where pictures are, and what to do there.
            let folder = Self::join(&self.home, "Pictures");
            let folder = if p.list(&folder).is_ok() { folder } else { self.home.clone() };
            self.navigate(&folder, p);
            self.ensure_open(App::Files, p);
            self.hint(tr("Choose a picture"), tr("Right-click it and choose Use as Wallpaper."));
        } else if self.wall_kind != OWN_WALL {
            let path = self.settings.look.own.clone();
            self.own_wall(&path, p);
        }
    }

    /// Shows a picture of the person's as the wallpaper, and keeps it so if it can be shown.
    pub(super) fn own_wall(&mut self, path: &str, p: &mut dyn Provider) {
        if let Err(e) = self.ask_picture(path, true, p) { self.no_picture(path, &e); }
    }
    fn ask_picture(&mut self, path: &str, keep: bool, p: &mut dyn Provider) -> Result<(), String> {
        self.own_asked = None;
        let (w, h) = self.screen;
        p.backdrop(path, w as u32, h as u32)?;
        self.trace.push(format!("look: a picture is being read for {}x{}", w, h));
        self.own_asked = Some((String::from(path), keep));
        Ok(())
    }
    fn no_picture(&mut self, path: &str, why: &str) { self.news("The wallpaper cannot be shown", &format!("{}: {}", file_name(path), why), true, Vec::new()); }

    /// The picture that was asked for, `w` x `h` pixels, or why there is none.
    pub fn backdrop(&mut self, pic: Result<(&[u32], usize, usize), String>, p: &mut dyn Provider) -> Redraw {
        let Some((path, keep)) = self.own_asked.take() else { return Redraw::None };
        let (px, w, h) = match pic {
            Ok(x) if x.0.len() == x.1 * x.2 => x,
            Ok(_) => { self.no_picture(&path, "it came incomplete"); return Redraw::Full; }
            Err(e) => { self.no_picture(&path, &e); return Redraw::Full; }
        };
        // Into the old wallpaper's place: two at once are much memory for a large screen.
        let mut wall = core::mem::replace(&mut self.wall, Canvas::new(0, 0, 0));
        if (w, h) == (wall.pw, wall.ph) { wall.px.copy_from_slice(px); }
        else {
            // The screen changed its size meanwhile.
            let mut other = Canvas::new(w, h, 0);
            other.px.copy_from_slice(px);
            wall = chrome::fit(&other, self.screen.0, self.screen.1, self.scale);
        }
        self.settings.look.own_thumb = Some(self.thumb(&wall));
        self.show_wall(wall, OWN_WALL);
        self.own_shown = path.clone();
        self.settings.look.own = path;
        self.set_look(OWN_WALL, self.settings.look.accent);
        if keep {
            let path = self.settings.look.own.clone();
            self.keep("picture", &path, p);
            self.keep("wallpaper", "own", p);
        }
        Redraw::Full
    }

    /// Remembers a choice for the next time this person signs in.
    pub(super) fn keep(&mut self, key: &str, value: &str, p: &mut dyn Provider) {
        if let Err(e) = p.keep(key, value) { self.trace.push(format!("look: {} is not kept: {}", key, e)); }
    }

    // ------------------------------------------------------------ the shell's `theme`, and what was kept

    /// How `key` is now, as it is kept.
    pub(super) fn look_now(&self, key: &str) -> String {
        match key {
            "mode" => String::from(if self.dark { "dark" } else { "light" }),
            "accent" => accent_name(self.settings.look.accent),
            "picture" => self.settings.look.own.clone(),
            "keys" => self.own_keys.text(),
            "volume" => self.volume_now(),
            "shelf" => self.shelf_kept(),
            "files" => self.files.view.text(),
            "bell" => String::from(if self.bell_on() { "on" } else { "off" }),
            "reopen" => String::from(if self.settings.look.again { "on" } else { "off" }),
            "scale" => self.settings.look.scale.map_or(String::from("auto"), |s| format!("{}", s.percent())),
            _ if self.wall_kind == OWN_WALL && self.own_shown != self.settings.look.own => String::new(),
            _ => wallpaper_name(self.wall_kind),
        }
    }
    /// Applies a kept setting, or one from the shell (which has kept it already); answers with lines for the Terminal.
    pub(super) fn look_command(&mut self, key: &str, value: &str, p: &mut dyn Provider) -> Vec<String> {
        let mut out = Vec::new();
        let ok = crate::provider::style::OK;
        match key {
            "keys" => self.set_own_keys(value),
            "volume" => self.volume_kept(value, p),
            "shelf" => self.shelf_set(value, p),
            "files" => if let Some(v) = filelist::View::parse(value) { self.files_shown(v); },
            "bell" => self.bell_kept(value == "on"),
            "reopen" => { self.again_set(value == "on", p); out.push(format!("{}windows: {} at the next sign-in", ok, if value == "on" { "opened again" } else { "not opened again" })); }
            "mode" => { self.set_theme(value == "dark"); self.mark(App::Settings); out.push(format!("{}appearance: {}", ok, value)); }
            "scale" => {
                // (None: only how it is now.)
                if !value.is_empty() { self.set_scale(value.parse().ok()); self.mark(App::Settings); }
                out.push(format!("{}display: {}", ok, self.scale_said()));
            }
            "accent" => { self.set_look(self.settings.look.wall, accent(value)); out.push(format!("{}accent: {}", ok, value)); }
            // The next line says whether it is shown.
            "picture" => { self.settings.look.own = String::from(value); self.settings.look.own_thumb = None; self.own_shown.clear(); }
            "wallpaper" => match wallpaper(value) {
                Some(kind) => { self.own_asked = None; self.set_look(kind, self.settings.look.accent); out.push(format!("{}wallpaper: {}", ok, WALLPAPERS[kind])); }
                None if self.settings.look.own.is_empty() => out.push(String::from("theme: no picture of your own is chosen yet: theme wallpaper <file>")),
                None if self.own_shown == self.settings.look.own => {}
                None => {
                    let path = self.settings.look.own.clone();
                    match self.ask_picture(&path, false, p) {
                        Ok(()) => out.push(format!("{}wallpaper: {}", ok, file_name(&path))),
                        Err(e) => self.no_picture(&path, &e),
                    }
                }
            },
            _ => {}
        }
        out
    }
    /// Somebody else signed in here: what they see does not start with a picture of the last person's.
    pub(super) fn look_forget(&mut self) {
        self.own_asked = None;
        self.own_keys = Default::default();
        self.shelf_forget();
        self.files_shown(Default::default());
        self.files.small.forget();
        self.settings.look.own.clear();
        self.settings.look.own_thumb = None;
        if self.wall_kind == OWN_WALL { self.set_look(0, self.settings.look.accent); }
    }
}
