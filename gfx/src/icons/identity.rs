//! Layered app tiles and file silhouettes, using the native rasterizer.
use super::{folder, magnifier, people, sliders};
use crate::canvas::{mix, sd_rrect, Canvas, Color};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppIcon { Files, Terminal, Find, Settings, Notes, Player, Public, Program, TaskManager, Software, System }

impl AppIcon {
    pub fn builtin(name: &str) -> Option<Self> {
        [(Self::Files, "Files"), (Self::Terminal, "Terminal"), (Self::Find, "Find"),
         (Self::Settings, "Settings"), (Self::Notes, "Notes"), (Self::Player, "Player"),
         (Self::Public, "Public"), (Self::TaskManager, "Task Manager"), (Self::Software, "Software")]
            .into_iter().find_map(|(icon, label)| name.eq_ignore_ascii_case(label).then_some(icon))
    }

    pub fn launcher(name: &str) -> Option<Self> {
        let (name, ext) = name.rsplit_once('.')?;
        ext.eq_ignore_ascii_case("app").then(|| Self::builtin(name)).flatten()
    }
}

pub(super) fn tile(cv: &mut Canvas, cx: f32, cy: f32, d: f32, top: Color, bottom: Color) {
    let (x, y, r) = (cx - d * 0.5, cy - d * 0.5, d * 0.28);
    if d >= 24.0 { cv.shadow(x, y + d * 0.05, d, d, r, d * 0.10, 0x101426, 0.34); }
    cv.shape((x, y, x + d, y + d), |px, py| sd_rrect(px, py, x, y, d, d, r),
        |px, py| mix(top, bottom, (0.24 * (px - x) + 0.76 * (py - y)) / d), 1.0);
    cv.stroke_rrect(x, y, d, d, r, (d * 0.032).max(0.72), 0xFFFFFF, 0.34);
    cv.fill_rrect(x + d * 0.24, y + d * 0.075, d * 0.52, (d * 0.034).max(0.7), 1.0, 0xFFFFFF, 0.29);
}

/// The app's own hue: the mid-point of its tile gradient.
pub fn hue(which: AppIcon) -> Color {
    let (top, bot) = tile_colors(which);
    mix(top, bot, 0.45)
}

fn tile_colors(which: AppIcon) -> (Color, Color) {
    match which {
        AppIcon::Files => (0x69E8D5, 0x147680),
        AppIcon::Terminal => (0x486076, 0x1B2537),
        AppIcon::Find => (0xBEA9FC, 0x5540BA),
        AppIcon::Settings => (0xADC5DC, 0x4B607D),
        AppIcon::Notes => (0xFFDC96, 0xCF7C33),
        AppIcon::Player => (0xFFAF97, 0xAC356D),
        AppIcon::Public => (0xA6ECA9, 0x2F7F61),
        AppIcon::Program => (0x91BEFB, 0x435DA7),
        AppIcon::TaskManager => (0x9399FF, 0x5041A4),
        AppIcon::Software => (0x86EFAC, 0x0F766E),
        AppIcon::System => (0x34405C, 0x121829),
    }
}

pub fn app(cv: &mut Canvas, which: AppIcon, cx: f32, cy: f32, d: f32) {
    if cv.is_turned() { return cv.upright(cx, 0.0, |cv, cx| app(cv, which, cx, cy, d)); }
    let (top, bot) = tile_colors(which);
    tile(cv, cx, cy, d, top, bot);
    let s = d * 0.58;
    let c = 0xFBFDFF;
    match which {
        AppIcon::Files => folder(cv, cx - s * 0.5, cy - s * 0.54, s, c, 0xAEF0DC),
        AppIcon::Terminal => {
            cv.fill_rrect(cx - s * 0.55, cy - s * 0.38, s * 1.1, s * 0.76, s * 0.15, 0x101925, 0.69);
            mark(cv, FileIcon::Code, cx, cy, s * 0.83, 0x9CF9E0);
        }
        AppIcon::Find => {
            cv.fill_circle(cx - s * 0.08, cy - s * 0.08, s * 0.31, c, 0.21);
            magnifier(cv, cx, cy, s, c, 1.0);
        }
        AppIcon::Settings => {
            cv.fill_rrect(cx - s * 0.53, cy - s * 0.48, s * 1.06, s * 0.96, s * 0.22, 0x172339, 0.26);
            sliders(cv, cx, cy, s * 0.86, c);
        }
        AppIcon::Notes => {
            cv.fill_rrect_vgrad(cx - s * 0.39, cy - s * 0.45, s * 0.78, s * 0.90, s * 0.13, c, 0xFFF0CB, 1.0);
            mark(cv, FileIcon::Text, cx, cy + s * 0.02, s * 0.63, 0x925328);
        }
        AppIcon::Player => {
            cv.fill_circle(cx, cy, s * 0.47, 0x62234A, 0.59);
            play(cv, cx + s * 0.03, cy, s * 0.72, c);
        }
        AppIcon::Public => people(cv, cx, cy, s, c),
        AppIcon::Program => mark(cv, FileIcon::Program, cx, cy, s * 1.3, c),
        AppIcon::System => super::aurora_mark(cv, cx, cy, s * 0.56),
        AppIcon::Software => {
            // An open box with an arrow dropping in.
            cv.fill_rrect(cx - s * 0.5, cy - s * 0.02, s * 1.0, s * 0.5, s * 0.12, c, 1.0);
            cv.fill_rect((cx - s * 0.14) as i32, (cy + s * 0.12) as i32, (s * 0.28).max(1.0) as i32, (s * 0.07).max(1.0) as i32, 0x0F766E, 0.55);
            cv.line(cx, cy - s * 0.52, cx, cy - s * 0.04, (0.12 * s).max(0.9), c, 1.0);
            cv.line(cx - s * 0.2, cy - s * 0.22, cx, cy - s * 0.02, (0.12 * s).max(0.9), c, 1.0);
            cv.line(cx + s * 0.2, cy - s * 0.22, cx, cy - s * 0.02, (0.12 * s).max(0.9), c, 1.0);
        }
        AppIcon::TaskManager => {
            for (x0, y0, x1, y1) in [(-0.46, 0.07, -0.23, 0.07), (-0.23, 0.07, -0.09, -0.31),
                (-0.09, -0.31, 0.12, 0.34), (0.12, 0.34, 0.26, -0.04), (0.26, -0.04, 0.46, -0.04)] {
                cv.line(cx+x0*s, cy+y0*s, cx+x1*s, cy+y1*s, (0.12*s).max(0.9), c, 1.0);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileIcon { Document, Text, Image, Audio, Video, Archive, Table, Code, Settings, Program, Disk, Model }

impl FileIcon {
    /// Presentation only. This does not select an application or validate content.
    pub fn for_name(name: &str, executable_dir: bool) -> (Self, &'static str) {
        use FileIcon::*;
        let ext = name.rsplit_once('.').map_or("", |(_, ext)| ext);
        let one = |choices: &[&str]| choices.iter().any(|e| ext.eq_ignore_ascii_case(e));
        if one(&["app", "exe", "elf", "efi", "adp"]) { (Program, "Application") }
        else if one(&["md", "markdown"]) { (Text, "Markdown") }
        else if one(&["log"]) { (Text, "Log") }
        else if one(&["txt", "rtf"]) { (Text, "Text") }
        else if one(&["pdf"]) { (Document, "PDF") }
        else if one(&["png", "jpeg", "jpg", "bmp", "gif", "webp", "svg", "tiff", "avif", "heic"]) { (Image, "Image") }
        else if one(&["mp3", "wav", "m4a", "aac", "flac", "opus", "ogg"]) { (Audio, "Audio") }
        else if one(&["mp4", "m4v", "mov", "avi", "mkv", "webm", "h264", "264", "h265", "265", "hevc", "ivf"]) { (Video, "Video") }
        else if one(&["gz"]) { (Archive, "Gzip archive") }
        else if one(&["zip", "tar", "xz", "7z", "bz2", "zst", "rar"]) { (Archive, "Archive") }
        else if one(&["csv", "tsv", "ods", "xlsx"]) { (Table, "Spreadsheet") }
        else if one(&["conf", "cfg", "ini", "toml"]) { (Settings, "Settings") }
        else if one(&["json"]) { (Code, "JSON") }
        else if one(&["rs", "c", "h", "cpp", "py", "sh", "js", "yaml", "yml", "xml", "html", "css"]) { (Code, "Code") }
        else if one(&["img", "iso", "vhd", "qcow2", "vmdk"]) { (Disk, "Disk image") }
        else if one(&["stl", "obj", "3mf", "ply", "gltf", "glb", "step", "stp"]) { (Model, "3D model") }
        else if executable_dir && ext.is_empty() { (Program, "Program") }
        else { (Document, "Document") }
    }

    fn ink(self) -> Color {
        use FileIcon::*;
        match self {
            Document => 0x516E98, Text => 0x365DA9, Image => 0xB44F70, Audio => 0x8150A8,
            Video => 0xA44661, Archive => 0x9B6025, Table => 0x27735D, Code => 0x187979,
            Settings => 0x506884, Program => 0x5555A1, Disk => 0x416784, Model => 0x6A7422,
        }
    }
}

pub fn file(cv: &mut Canvas, which: FileIcon, cx: f32, cy: f32, s: f32) {
    if cv.is_turned() { return cv.upright(cx, 0.0, |cv, cx| file(cv, which, cx, cy, s)); }
    let (w, h) = (s * 0.74, s * 0.94);
    let (x, y) = (cx - w * 0.5, cy - h * 0.5);
    let ink = which.ink();
    let fold = s * 0.23;
    // Cut the page corner, then inset a visibly folded flap.
    let page = |px: f32, py: f32| sd_rrect(px, py, x, y, w, h, s * 0.11).max((px - x - w + fold - (py - y)) * 0.707);
    cv.shape((x, y, x + w, y + h), page, |_, py| mix(0xFEFFFF, mix(0xE2EDFB, ink, 0.28), (py - y) / h), 1.0);
    cv.shape((x + w - fold, y, x + w, y + fold), |px, py| {
        let lx = px - (x + w - fold);
        let ly = py - y;
        (-lx).max(ly - fold).max((lx - ly) * 0.707)
    }, |_, _| mix(0xDDE8F8, ink, 0.54), 1.0);
    // A fine edge: without it the upper half of the page is lost on a light window.
    let edge = (s * 0.045).max(0.8);
    cv.shape((x, y, x + w, y + h), |px, py| libm::fabsf(page(px, py) + edge * 0.5) - edge * 0.5, |_, _| mix(0x8FA3BF, ink, 0.45), 0.72);
    mark(cv, which, cx, cy + s * 0.11, s * 0.52, ink);
}

pub fn play(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color) {
    if cv.is_turned() { return cv.upright(cx, 0.0, |cv, cx| play(cv, cx, cy, s, c)); }
    let (l, r, dy) = (cx - s * 0.30, cx + s * 0.40, s * 0.40);
    cv.shape((l - 1.0, cy - dy - 1.0, r + 1.0, cy + dy + 1.0),
        |x, y| (l - x).max((x - r) * 0.5 + libm::fabsf(y - cy) * 0.87), |_, _| c, 1.0);
}

pub(super) fn folder_mark(cv: &mut Canvas, name: &str, x: f32, y: f32, s: f32) {
    let kind = match name {
        "Pictures" | "Photos" => FileIcon::Image, "Music" => FileIcon::Audio,
        "Videos" => FileIcon::Video, "Projects" => FileIcon::Code, _ => FileIcon::Text,
    };
    mark(cv, kind, x, y, s, 0xFFFDF9);
}

fn mark(cv: &mut Canvas, kind: FileIcon, x: f32, y: f32, s: f32, c: Color) {
    use FileIcon::*;
    let line = |cv: &mut Canvas, a: f32, b: f32, d: f32, e: f32| {
        cv.line(x + a*s, y + b*s, x + d*s, y + e*s, (s*0.12).max(0.9), c, 1.0)
    };
    match kind {
        Document | Text => {
            line(cv, -0.35, -0.21, 0.33, -0.21);
            line(cv, -0.35, 0.02, 0.33, 0.02);
            line(cv, -0.35, 0.25, 0.12, 0.25);
        }
        Image => {
            cv.fill_circle(x + s*0.24, y - s*0.20, s*0.12, c, 1.0);
            line(cv, -0.38, 0.22, -0.11, -0.06);
            line(cv, -0.11, -0.06, 0.10, 0.17);
            line(cv, 0.10, 0.17, 0.26, 0.03);
            line(cv, 0.26, 0.03, 0.40, 0.23);
        }
        Audio => {
            line(cv, -0.27, -0.25, -0.27, 0.24);
            line(cv, 0.0, -0.38, 0.0, 0.35);
            line(cv, 0.27, -0.17, 0.27, 0.19);
        }
        Video => play(cv, x, y, s, c),
        Archive => {
            cv.stroke_rrect(x - s*0.34, y - s*0.25, s*0.68, s*0.51, s*0.09, (s*0.1).max(0.8), c, 1.0);
            line(cv, -0.28, -0.10, 0.28, -0.10);
            line(cv, -0.07, 0.08, 0.07, 0.08);
        }
        Table => {
            for a in [-0.30, 0.0, 0.30] { line(cv, a, -0.29, a, 0.29); }
            for a in [-0.29, 0.0, 0.29] { line(cv, -0.30, a, 0.30, a); }
        }
        Code => {
            line(cv, -0.34, -0.19, -0.06, 0.0);
            line(cv, -0.06, 0.0, -0.34, 0.19);
            line(cv, 0.06, 0.22, 0.36, 0.22);
        }
        Settings => sliders(cv, x, y, s * 0.84, c),
        Program => {
            for a in [-0.21, 0.04] {
                for b in [-0.22, 0.03] { cv.fill_rrect(x+a*s, y+b*s, s*0.18, s*0.18, s*0.065, c, 1.0); }
            }
        }
        Disk => super::disk(cv, x, y, s * 0.87, c, 1.0),
        Model => {
            // A cube seen from a corner: its outline, and the three edges that meet in front.
            let six = [(0.0, -0.42), (0.38, -0.20), (0.38, 0.22), (0.0, 0.44), (-0.38, 0.22), (-0.38, -0.20)];
            for i in 0..6 { let (a, b) = (six[i], six[(i + 1) % 6]); line(cv, a.0, a.1, b.0, b.1); }
            for i in [1, 3, 5] { line(cv, 0.0, 0.02, six[i].0, six[i].1); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_assets_without_confusing_launchers_and_documents() {
        assert_eq!(FileIcon::for_name("REPORT.PDF", false), (FileIcon::Document, "PDF"));
        for (name, expected) in [("tap.OPUS", FileIcon::Audio), ("clip.H265", FileIcon::Video),
            ("art.HEIC", FileIcon::Image), ("backup.tar.gz", FileIcon::Archive), ("cells.CSV", FileIcon::Table),
            ("aurora.img", FileIcon::Disk), ("Gear.STL", FileIcon::Model), ("config.toml", FileIcon::Settings), ("main.rs", FileIcon::Code)] {
            assert_eq!(FileIcon::for_name(name, false).0, expected, "{name}");
        }
        assert_eq!(AppIcon::launcher("pLaYeR.APP"), Some(AppIcon::Player));
        assert_eq!(AppIcon::launcher("player.txt"), None);
        assert_eq!(FileIcon::for_name("写真.JPG", false), (FileIcon::Image, "Image"));
        assert_eq!(FileIcon::for_name("notes.JSoN", false), (FileIcon::Code, "JSON"));
        assert_eq!(FileIcon::for_name("aush", true).0, FileIcon::Program);
        assert_eq!(FileIcon::for_name("readme", false).0, FileIcon::Document);
    }

    #[test]
    fn app_tiles_are_distinct_at_small_and_shelf_sizes() {
        for size in [18.0, 44.0] {
            let mut renders = alloc::vec::Vec::new();
            for which in [AppIcon::Files, AppIcon::Terminal, AppIcon::Find, AppIcon::Settings,
                AppIcon::Notes, AppIcon::Player, AppIcon::Public, AppIcon::Program, AppIcon::TaskManager, AppIcon::Software, AppIcon::System] {
                let mut cv = Canvas::new(64, 64, 0x191A20);
                app(&mut cv, which, 32.0, 32.0, size);
                assert_eq!(cv.px[0], 0x191A20);
                assert_ne!(cv.px[32 * 64 + 32], 0x191A20);
                assert!(hue(which) != 0x191A20);
                assert!(!renders.contains(&cv.px));
                renders.push(cv.px);
            }
        }
    }

    #[test]
    fn a_file_icon_has_an_edge_all_round_on_a_white_window() {
        let part = |c: Color, k: u32| (c >> k & 255) as i32;
        for (side, s) in [(32usize, 20.0f32), (64, 40.0)] {
            for which in [FileIcon::Document, FileIcon::Text, FileIcon::Table, FileIcon::Image] {
                let mut cv = Canvas::new(side, side, 0xFFFFFF);
                file(&mut cv, which, side as f32 * 0.5, side as f32 * 0.5, s);
                // From above and from the left the first that is seen of it is clearly darker than the window.
                let dark = |x: usize, y: usize| 255 - part(cv.px[y * side + x], 8);
                let top = (0..side / 2).map(|y| dark(side / 2 - side / 10, y)).take_while(|&d| d < 200).max().unwrap();
                let left = (0..side / 2).map(|x| dark(x, side / 2 - side / 5)).max().unwrap();
                assert!(top > 40 && left > 40, "{which:?} at {side}: {top} {left}");
            }
        }
    }

    #[test]
    fn small_file_icons_draw_inside_their_cells_on_either_theme() {
        for bg in [0xF8FAFC, 0x151D2B] {
            for which in [FileIcon::Document, FileIcon::Text, FileIcon::Image, FileIcon::Audio, FileIcon::Video,
                FileIcon::Archive, FileIcon::Table, FileIcon::Code, FileIcon::Settings, FileIcon::Program, FileIcon::Disk, FileIcon::Model] {
                let mut cv = Canvas::new(32, 32, bg);
                file(&mut cv, which, 16.0, 16.0, 20.0);
                let mut count = 0;
                for (i, color) in cv.px.iter().enumerate() {
                    if *color == bg { continue; }
                    count += 1;
                    assert!((6..26).contains(&(i % 32)) && (5..27).contains(&(i / 32)), "{which:?}");
                }
                assert!(count > 100, "{which:?}");
            }
        }
    }
}
