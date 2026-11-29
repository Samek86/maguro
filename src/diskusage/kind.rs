//! File-type colours for the disk-usage treemap.
//!
//! The map paints one colour per extension. The top extensions in the current
//! view take distinct slots in an original hue palette; every other extension
//! cycles that palette by a stable hash of its name. The type groups below are
//! only the short key under the legend.

/// One colour group. The order is the legend order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Group {
    Folder,
    Image,
    Video,
    Audio,
    Document,
    Archive,
    Code,
    Executable,
    System,
    Other,
}

pub(crate) const GROUPS: [Group; 10] = [
    Group::Folder,
    Group::Image,
    Group::Video,
    Group::Audio,
    Group::Document,
    Group::Archive,
    Group::Code,
    Group::Executable,
    Group::System,
    Group::Other,
];

/// Language key for the legend label.
pub(crate) fn label_key(group: Group) -> crate::Key {
    match group {
        Group::Folder => crate::Key::DiskGroupFolder,
        Group::Image => crate::Key::DiskGroupImage,
        Group::Video => crate::Key::DiskGroupVideo,
        Group::Audio => crate::Key::DiskGroupAudio,
        Group::Document => crate::Key::DiskGroupDocument,
        Group::Archive => crate::Key::DiskGroupArchive,
        Group::Code => crate::Key::DiskGroupCode,
        Group::Executable => crate::Key::DiskGroupExecutable,
        Group::System => crate::Key::DiskGroupSystem,
        Group::Other => crate::Key::DiskOther,
    }
}

/// How many extensions in the current view get a private palette slot.
pub(crate) const EXT_PALETTE: usize = 24;

/// `0xRRGGBB` for palette slot `slot`. Slots are spread by the golden angle so
/// neighbours stay apart. Light and dark each shift lightness.
pub(crate) fn palette_rgb(slot: usize, dark: bool) -> u32 {
    let i = slot % EXT_PALETTE;
    let hue = (i as f64) * 137.50776405003785 % 360.0;
    let (s, l) = if dark {
        (0.54 + (i % 3) as f64 * 0.10, 0.54 + (i % 4) as f64 * 0.04)
    } else {
        (0.62 + (i % 3) as f64 * 0.08, 0.38 + (i % 4) as f64 * 0.035)
    };
    hsl_rgb(hue, s.min(0.86), l.clamp(0.34, 0.70))
}

fn hash_ext(name: &str) -> u32 {
    let mut h: u32 = 2_166_136_261;
    for b in name.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(1_677_7619);
    }
    h
}

fn hsl_rgb(h: f64, s: f64, l: f64) -> u32 {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = (h % 360.0) / 60.0;
    let x = c * (1.0 - ((hp % 2.0) - 1.0).abs());
    let (r, g, b) = if hp < 1.0 {
        (c, x, 0.0)
    } else if hp < 2.0 {
        (x, c, 0.0)
    } else if hp < 3.0 {
        (0.0, c, x)
    } else if hp < 4.0 {
        (0.0, x, c)
    } else if hp < 5.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    let m = l - c / 2.0;
    let ch = |v: f64| ((v + m).clamp(0.0, 1.0) * 255.0).round() as u32;
    (ch(r) << 16) | (ch(g) << 8) | ch(b)
}

/// Colours for one view. `top` is the largest extensions, in any order.
/// The first [`EXT_PALETTE`] names, sorted, each receive a distinct slot.
/// Assignment follows the name, so a size reshuffle inside that set does not
/// repaint them. Any other name cycles the same palette.
pub(crate) struct ExtPaint {
    slots: Vec<(String, usize)>,
    dark: bool,
}

impl ExtPaint {
    pub(crate) fn build(top: &[String], dark: bool) -> Self {
        let mut names: Vec<&str> = top.iter().take(EXT_PALETTE).map(|s| s.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        let mut used = [false; EXT_PALETTE];
        let mut slots = Vec::with_capacity(names.len());
        for name in names {
            let mut s = (hash_ext(name) as usize) % EXT_PALETTE;
            if used[s] {
                let start = s;
                loop {
                    s = (s + 1) % EXT_PALETTE;
                    if !used[s] || s == start {
                        break;
                    }
                }
            }
            used[s] = true;
            slots.push((name.to_string(), s));
        }
        Self { slots, dark }
    }

    pub(crate) fn rgb(&self, name: &str) -> u32 {
        if let Some((_, slot)) = self.slots.iter().find(|(n, _)| n == name) {
            return palette_rgb(*slot, self.dark);
        }
        palette_rgb((hash_ext(name) as usize) % EXT_PALETTE, self.dark)
    }
}

/// `0xRRGGBB` for this group on the current theme ground. The map does not use
/// these for file leaves. The legend's type key does.
pub(crate) fn color(group: Group, dark: bool) -> u32 {
    if dark {
        match group {
            Group::Folder => 0x8A7D68,
            Group::Image => 0x5FCB8A,
            Group::Video => 0xE07A9A,
            Group::Audio => 0xB39CFF,
            Group::Document => 0x7EB0F0,
            Group::Archive => 0xE0A45A,
            Group::Code => 0x5FCFCF,
            Group::Executable => 0xF07167,
            Group::System => 0x9AA0A8,
            Group::Other => 0xB0A8B8,
        }
    } else {
        match group {
            Group::Folder => 0xC4B59A,
            Group::Image => 0x2E8B57,
            Group::Video => 0xC4527A,
            Group::Audio => 0x6E4AD4,
            Group::Document => 0x2F6FBE,
            Group::Archive => 0xC47A28,
            Group::Code => 0x1E8A8A,
            Group::Executable => 0xC43B3B,
            Group::System => 0x6E6A64,
            Group::Other => 0x8A8490,
        }
    }
}

/// Folder, or the extension group of a file name. Comparison is ASCII case-fold.
pub(crate) fn classify(name: &str, is_dir: bool) -> Group {
    if is_dir {
        return Group::Folder;
    }
    let base = name.rsplit(['\\', '/']).next().unwrap_or(name);
    let Some((stem, ext)) = base.rsplit_once('.') else {
        return Group::Other;
    };
    if stem.is_empty() || ext.is_empty() || ext.len() > 16 || !ext.is_ascii() {
        return Group::Other;
    }
    let mut buf = [0u8; 16];
    for (i, b) in ext.bytes().enumerate() {
        buf[i] = b.to_ascii_lowercase();
    }
    let ext = std::str::from_utf8(&buf[..ext.len()]).unwrap_or("");
    match ext {
        "jpg" | "jpeg" | "png" | "gif" | "bmp" | "webp" | "tif" | "tiff" | "heic" | "heif" | "svg" | "ico" | "psd" | "raw" | "cr2" | "nef" => Group::Image,
        "mp4" | "mkv" | "avi" | "mov" | "wmv" | "webm" | "m4v" | "mpg" | "mpeg" | "flv" => Group::Video,
        "mp3" | "wav" | "flac" | "aac" | "m4a" | "ogg" | "wma" | "aiff" => Group::Audio,
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "txt" | "rtf" | "odt" | "ods" | "odp" | "csv" | "md" => Group::Document,
        "zip" | "7z" | "rar" | "tar" | "gz" | "bz2" | "xz" | "iso" | "cab" | "tgz" => Group::Archive,
        "rs" | "py" | "js" | "ts" | "jsx" | "tsx" | "c" | "cpp" | "h" | "hpp" | "cs" | "java" | "go" | "rb" | "php" | "html" | "css" | "json" | "xml" | "yml" | "yaml" | "toml" => {
            Group::Code
        }
        "exe" | "dll" | "msi" | "bat" | "cmd" | "ps1" | "com" | "scr" => Group::Executable,
        "sys" | "drv" | "inf" | "cat" | "ocx" | "mui" => Group::System,
        _ => Group::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn extension_groups_and_folders() {
        assert_eq!(classify("Photos", true), Group::Folder);
        assert_eq!(classify("a.JPG", false), Group::Image);
        assert_eq!(classify("clip.mp4", false), Group::Video);
        assert_eq!(classify("song.MP3", false), Group::Audio);
        assert_eq!(classify("notes.pdf", false), Group::Document);
        assert_eq!(classify("pack.7z", false), Group::Archive);
        assert_eq!(classify("main.rs", false), Group::Code);
        assert_eq!(classify("app.exe", false), Group::Executable);
        assert_eq!(classify("driver.sys", false), Group::System);
        assert_eq!(classify("blob.bin", false), Group::Other);
        assert_eq!(classify("noext", false), Group::Other);
        assert_eq!(classify(".gitignore", false), Group::Other);
        assert_eq!(classify("archive.tar.gz", false), Group::Archive);
    }

    #[test]
    fn each_group_has_its_own_colour_in_both_themes() {
        for dark in [false, true] {
            let colors: Vec<u32> = GROUPS.iter().map(|g| color(*g, dark)).collect();
            let set: HashSet<u32> = colors.iter().copied().collect();
            assert_eq!(set.len(), GROUPS.len());
        }
        assert_ne!(color(Group::Image, false), color(Group::Image, true));
        assert_ne!(color(Group::Folder, false), color(Group::Other, false));
    }

    #[test]
    fn top_extensions_get_distinct_stable_hues() {
        let mut top = Vec::new();
        for i in 0..EXT_PALETTE {
            top.push(format!("e{i}"));
        }
        for dark in [false, true] {
            let mut seen = HashSet::new();
            for slot in 0..EXT_PALETTE {
                assert!(seen.insert(palette_rgb(slot, dark)), "slot {slot} collided");
            }
            let paint = ExtPaint::build(&top, dark);
            let mut used = HashSet::new();
            for name in &top {
                assert!(used.insert(paint.rgb(name)), "{name} shared a colour");
            }
            let again = ExtPaint::build(&top, dark);
            for name in &top {
                assert_eq!(paint.rgb(name), again.rgb(name));
            }
            // Size order does not reshuffle a name that stays in the top set.
            let mut flipped = top.clone();
            flipped.reverse();
            let rev = ExtPaint::build(&flipped, dark);
            for name in &top {
                assert_eq!(paint.rgb(name), rev.rgb(name));
            }
            let tail = paint.rgb("not-in-the-top-set");
            assert_eq!(tail, paint.rgb("not-in-the-top-set"));
            assert_eq!(tail, palette_rgb((hash_ext("not-in-the-top-set") as usize) % EXT_PALETTE, dark));
        }
    }
}
