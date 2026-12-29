//! How a person wants their desktop to look: kept in `~/.aura-prefs` beside the accessibility choices (`theme`, Settings).
use crate::*;
use aurora_gfx::desktop::look;
use aurora_gfx::keys::{self, written, Own, Stroke, What, ACTIONS};

/// The largest picture that is read for the wallpaper (`mediad` takes no more).
pub const WALLPAPER_MOST: u64 = 32 << 20;

impl<D: BlockDevice, H: Host> Session<D, H> {
    /// See `Provider::keep`.
    pub fn keep_look(&mut self, key: &str, value: &str) -> Result<(), String> {
        if !look::known(key, value) { return Err(String::from("not a choice")); }
        if key == "picture" { self.wallpaper_file(value)?; }
        self.save_pref(key, value);
        Ok(())
    }

    /// See `Provider::keep_windows`: a private file in the person's home, which goes when there is nothing to remember.
    pub fn keep_windows(&mut self, list: &str) -> Result<(), String> {
        let (c, path) = (self.cred(), format!("{}/{}", self.me.home.trim_end_matches('/'), aurora_gfx::desktop::again::FILE));
        let done = if list.is_empty() { self.fs.remove(&c, &path) } else { self.fs.write_file(&c, &path, list.as_bytes(), false) };
        match done { Err(e) if !(list.is_empty() && e == aurafs::FsError::NotFound) => Err(String::from(e.as_str())), _ => Ok(()) }
    }

    /// Whether the signed-in person can have this file as their wallpaper, and how long it is. What has a level above public
    /// cannot be: it would show in every picture of the screen, and to whoever passes by.
    pub fn wallpaper_file(&mut self, path: &str) -> Result<u64, String> {
        if !aurora_gfx::is_picture(path) { return Err(String::from("only PNG, JPEG and BMP pictures can be shown")); }
        let c = self.cred();
        let st = self.fs.stat(&c, path).map_err(|e| String::from(e.as_str()))?;
        let l = self.label_of(path);
        if l > 0 { return Err(format!("it is marked {}, and a wallpaper is seen by whoever is near", mac::name(l))); }
        if st.size > WALLPAPER_MOST { return Err(format!("it is larger than {} MiB", WALLPAPER_MOST >> 20)); }
        Ok(st.size)
    }

    /// `keys`: which keys do what on the desktop. What is chosen is kept for the person (`aurora_gfx::keys`).
    pub(crate) fn keys(&mut self, a: &[&str], r: &mut Run) {
        let path = format!("{}/{}", self.me.home.trim_end_matches('/'), Self::PREFS);
        let c = self.cred();
        let kept = self.fs.read_small(&c, &path, SMALL_MOST).ok().map(|d| String::from_utf8_lossy(&d).into_owned()).unwrap_or_default();
        let mut own = kept.lines().find_map(|l| l.strip_prefix("keys ")).and_then(Own::parse).unwrap_or_default();
        let what = |s: &mut Self, t: &str| What::parse(t).or_else(|| if t.contains('/') { What::parse(&s.abs(t)) } else { None }).ok_or_else(|| format!("no {}: `keys` lists what can have keys, or give the path of an app or a file", t));
        let done = match *a {
            [] => {
                let row = |w: &What| format!("  {:<18} {}{}", w.text(), written(&own.keys(w)), if own.has(w) { "  (your own)" } else { "" });
                r.lines.extend(ACTIONS.iter().enumerate().filter(|(_, x)| x.free).map(|(i, _)| row(&What::Action(i))));
                r.lines.extend(own.opened().map(|p| row(&What::Open(String::from(p)))));
                return;
            }
            ["default"] => { own = Own::default(); Ok(String::from("the standard keys again")) }
            [w, "default"] => what(self, w).map(|w| { own.reset(&w); format!("{}: {}", w.text(), written(&own.keys(&w))) }),
            [w, k] => what(self, w).and_then(|w| {
                let s = Stroke::parse(k).ok_or_else(|| format!("{} is not a shortcut: hold Super or Alt with a key, or take F1 to F12", k))?;
                if let What::Open(p) = &w { self.fs.stat(&c, p).map_err(|e| String::from(e.as_str()))?; }
                if own.is_full() && !own.has(&w) { return Err(format!("{} of your own is the most", keys::MOST)); }
                own.set(w.clone(), s).map_err(|other| match &other { What::Action(i) if !ACTIONS[*i].free => format!("{} is always for the same", s.text()), o => format!("{} is for {} already", s.text(), o.text()) })?;
                Ok(format!("{}: {}", w.text(), s.text()))
            }),
            _ => Err(String::from("usage: keys [<action|app|path> <keys|default> | default]")),
        };
        match done.and_then(|said| self.keep_look("keys", &own.text()).map(|_| said)) {
            Ok(said) => { r.lines.push(format!("{}{}", style::OK, said)); r.effects.push(Effect::Look(String::from("keys"), own.text())); }
            Err(e) => r.lines.push(err("keys", &e)),
        }
    }

    /// `volume`: how loud it is; what is set is kept for the person.
    pub(crate) fn volume(&mut self, a: &[&str], r: &mut Run) {
        use aurora_gfx::volume::{kept, text, STEP};
        let Some((n, muted)) = self.host.volume() else { r.lines.push(err("volume", "nothing here has a volume that can be set")); return };
        let v = match *a {
            [] => { r.lines.push(format!("volume: {}%{}", n, if muted { ", muted" } else { "" })); return; }
            ["up"] => (n.saturating_add(STEP).min(100), false),
            ["down"] => (n.saturating_sub(STEP), muted),
            ["mute"] => (n, true),
            ["unmute"] => (n, false),
            [t] => match aurora_gfx::volume::parse(t.trim_end_matches('%')) { Some(v) => v, None => { r.lines.push(err("volume", "usage: volume [0..100 | up | down | mute | unmute]")); return } },
            _ => { r.lines.push(err("volume", "usage: volume [0..100 | up | down | mute | unmute]")); return }
        };
        self.host.set_volume(v.0, v.1);
        if let Err(e) = self.keep_look("volume", &kept(v)) { r.lines.push(err("volume", &e)); }
        r.lines.push(format!("{}volume: {}", style::OK, text(Some(v))));
        r.effects.push(Effect::Look(String::from("volume"), kept(v)));
    }

    /// `theme` but for its effects. What it says is the desktop's, which has the answer when the picture was read.
    pub(crate) fn theme(&mut self, a: &[&str], r: &mut Run) {
        let set: Result<Vec<(&str, String)>, String> = match *a {
            [mode @ ("light" | "dark")] => Ok(alloc::vec![("mode", String::from(mode))]),
            ["accent", v] if look::known("accent", &v.to_lowercase()) => Ok(alloc::vec![("accent", v.to_lowercase())]),
            ["accent", ..] => Err(format!("accents: auto, {}", aurora_gfx::theme::PRISM.map(|p| p.0.to_lowercase()).join(", "))),
            ["wallpaper", v] if look::known("wallpaper", &v.to_lowercase()) => Ok(alloc::vec![("wallpaper", v.to_lowercase())]),
            ["wallpaper", file] => { let path = self.abs(file); self.wallpaper_file(&path).map(|_| alloc::vec![("picture", path), ("wallpaper", String::from("own"))]) }
            ["wallpaper", ..] => Err(format!("wallpapers: {}, own, or a picture's file", aurora_gfx::theme::WALLPAPERS.map(str::to_lowercase).join(", "))),
            _ => Err(String::from("use light or dark, wallpaper, accent or effects")),
        };
        match set {
            Ok(set) => for (k, v) in set {
                if let Err(e) = self.keep_look(k, &v) { r.lines.push(err("theme", &e)); return; }
                r.effects.push(Effect::Look(String::from(k), v));
            },
            Err(e) => r.lines.push(err("theme", &e)),
        }
    }
}
