//! File-type colours for the disk-usage treemap.
//!
//! Extensions are grouped into a small fixed palette. Light and dark each have
//! their own RGB so a swatch stays readable on the tool-window card. Folders
//! ignore the extension and use the folder swatch.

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

/// Gray used for the merged small-files block. It is not the "Other" extension colour.
pub(crate) fn small_color(dark: bool) -> u32 {
    if dark { 0x6A7078 } else { 0xC5C8CE }
}

/// `0xRRGGBB` for this group on the current theme ground.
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
}
