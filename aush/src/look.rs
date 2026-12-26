//! How a person wants their desktop to look: kept in `~/.aura-prefs` beside the accessibility choices (`theme`, Settings).
use crate::*;
use aurora_gfx::desktop::look;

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
