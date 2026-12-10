//! Which folders the drawn list may replace.
//!
//! Ordinary folders are a drive-letter path (`C:\...`) or a UNC path
//! (`\\server\share\...`). Everything else stays on the Explorer list:
//! shell namespaces, libraries, Recent, This PC, zip and cab, the archives
//! this pane already opens itself, Control Panel, MTP, and `::{GUID}` paths.

use std::borrow::Cow;

/// Which list a pane should show for `path`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ListKind {
    /// Maguro-drawn details view.
    Native,
    /// The embedded Explorer list.
    Shell,
}

/// `native_on` is the Settings switch. Off is always the Explorer list.
pub(crate) fn list_kind(native_on: bool, path: &str) -> ListKind {
    if native_on && ordinary_fs(path) { ListKind::Native } else { ListKind::Shell }
}

/// A plain file-system folder the drawn list can read.
/// This does not touch the disk: a missing folder is still ordinary.
pub(crate) fn ordinary_fs(path: &str) -> bool {
    let path = plain_body(path.trim());
    if path.is_empty() || crate::control_panel_path(&path) {
        return false;
    }
    if path.as_bytes().windows(3).any(|w| w == b"::{") {
        return false;
    }
    if path.len() >= 6 && path.as_bytes()[..6].eq_ignore_ascii_case(b"shell:") {
        return false;
    }
    if path_has_archive(&path) {
        return false;
    }
    drive_path(&path) || unc_path(&path)
}

/// Parent folder of a drive or UNC path. `C:\` and `\\server\share` have none.
pub(crate) fn parent_path(path: &str) -> Option<String> {
    let path = plain_body(path.trim());
    let path = path.trim_end_matches(['\\', '/']);
    if path.is_empty() || path_has_archive(path) || path.as_bytes().windows(3).any(|w| w == b"::{") {
        return None;
    }
    if path.len() >= 6 && path.as_bytes()[..6].eq_ignore_ascii_case(b"shell:") {
        return None;
    }
    if !drive_path(path) && !unc_path(path) {
        return None;
    }
    let bytes = path.as_bytes();
    if drive_path(path) {
        if bytes.len() <= 3 {
            return None;
        }
        let i = path.rfind(['\\', '/'])?;
        if i <= 2 {
            return Some(path[..=2].replace('/', "\\"));
        }
        return Some(path[..i].to_string());
    }
    if unc_path(path) {
        let i = path.rfind(['\\', '/'])?;
        let parent = &path[..i];
        return unc_path(parent).then(|| parent.to_string());
    }
    None
}

fn plain_body(path: &str) -> Cow<'_, str> {
    if let Some(rest) = strip_ignore(path, r"\\?\UNC\") {
        return Cow::Owned(format!(r"\\{rest}"));
    }
    if let Some(rest) = strip_ignore(path, r"\??\UNC\") {
        return Cow::Owned(format!(r"\\{rest}"));
    }
    if let Some(rest) = strip_ignore(path, r"\\?\") {
        return Cow::Borrowed(rest);
    }
    if let Some(rest) = strip_ignore(path, r"\??\") {
        return Cow::Borrowed(rest);
    }
    Cow::Borrowed(path)
}

fn strip_ignore<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    let pb = path.as_bytes();
    let xb = prefix.as_bytes();
    (pb.len() >= xb.len() && pb[..xb.len()].eq_ignore_ascii_case(xb)).then(|| &path[xb.len()..])
}

fn drive_path(path: &str) -> bool {
    let b = path.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

fn unc_path(path: &str) -> bool {
    let b = path.as_bytes();
    if b.len() < 5 || b[0] != b'\\' || b[1] != b'\\' {
        return false;
    }
    let rest = &path[2..];
    let mut parts = rest.split(['\\', '/']).filter(|p| !p.is_empty());
    parts.next().is_some() && parts.next().is_some()
}

pub(crate) fn path_has_archive(path: &str) -> bool {
    path.split(['\\', '/']).filter(|seg| !seg.is_empty()).any(archive_segment)
}

/// A `.zip` or `.cab` file. Explorer browses these as folders. The drawn list
/// must not: Win32 reports them as files, so a double-click would launch them.
/// A path inside the archive (`a.zip\inner`) is not the file itself.
pub(crate) fn shell_archive_file(path: &str) -> bool {
    let path = plain_body(path.trim());
    let name = path.trim_end_matches(['\\', '/']).rsplit(['\\', '/']).next().unwrap_or("");
    ends_ext(name, ".zip") || ends_ext(name, ".cab")
}

fn archive_segment(seg: &str) -> bool {
    if seg.len() == 2 && seg.as_bytes().get(1) == Some(&b':') {
        return false;
    }
    ends_ext(seg, ".zip") || ends_ext(seg, ".cab") || crate::archive::browse_kind(seg).is_some() || crate::archive::disk_kind(seg).is_some()
}

fn ends_ext(name: &str, suffix: &str) -> bool {
    let name = name.as_bytes();
    let suffix = suffix.as_bytes();
    name.len() > suffix.len() && name[name.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switch_off_is_always_the_explorer_list() {
        for path in ["C:\\", r"C:\Windows", r"\\server\share", "shell:Recent", "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}", ""] {
            assert_eq!(list_kind(false, path), ListKind::Shell, "{path}");
        }
    }

    #[test]
    fn ordinary_drive_and_unc_paths_use_the_drawn_list() {
        assert_eq!(list_kind(true, r"C:\"), ListKind::Native);
        assert_eq!(list_kind(true, r"C:\Windows"), ListKind::Native);
        assert_eq!(list_kind(true, r"E:\files\notes.zip.txt"), ListKind::Native);
        assert_eq!(list_kind(true, r"\\server\share"), ListKind::Native);
        assert_eq!(list_kind(true, r"\\server\share\dir"), ListKind::Native);
        assert_eq!(list_kind(true, r"\\?\C:\Windows"), ListKind::Native);
        assert_eq!(list_kind(true, r"\\?\UNC\server\share\dir"), ListKind::Native);
    }

    #[test]
    fn special_folders_stay_on_the_explorer_list() {
        let shell = [
            "",
            "C:",
            "foo\\bar",
            "shell:Recent",
            "shell:Desktop",
            "shell:Libraries",
            "shell:::{679f85cb-0220-4080-b29b-5540cc05aab6}",
            "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
            "::{645FF040-5081-101B-9F08-00AA002F954E}",
            "::{031E4825-7B94-4dc3-B131-E946B44C8DD5}",
            "shell:ControlPanelFolder",
            "::{26EE0668-A00A-44D7-9371-BEB064C98683}",
            r"C:\data\a.zip",
            r"C:\data\a.ZIP\inner",
            r"C:\data\a.cab",
            r"D:\x\foo.cab\sub",
            r"D:\x\foo.7z",
            r"D:\x\foo.7z\sub",
            r"D:\x\notes.tar.gz\inner",
            r"E:\cd.iso",
            r"E:\disk.vhd",
            r"E:\disk.vhdx",
            r"Computer\Pixel",
            r"\\server",
        ];
        for path in shell {
            assert_eq!(list_kind(true, path), ListKind::Shell, "{path}");
        }
    }

    #[test]
    fn parent_of_a_drive_folder_stops_at_the_root() {
        assert_eq!(parent_path(r"C:\Windows\System32").as_deref(), Some(r"C:\Windows"));
        assert_eq!(parent_path(r"C:\Windows").as_deref(), Some(r"C:\"));
        assert_eq!(parent_path(r"C:\"), None);
        assert_eq!(parent_path(r"\\server\share\a\b").as_deref(), Some(r"\\server\share\a"));
        assert_eq!(parent_path(r"\\server\share\a").as_deref(), Some(r"\\server\share"));
        assert_eq!(parent_path(r"\\server\share"), None);
        assert_eq!(parent_path("shell:Recent"), None);
        assert_eq!(parent_path(r"C:\a.zip\inner"), None);
    }

    #[test]
    fn zip_and_cab_files_stay_on_the_explorer_list() {
        assert!(shell_archive_file(r"C:\data\a.zip"));
        assert!(shell_archive_file(r"C:\data\a.CAB"));
        assert!(shell_archive_file(r"\\server\share\notes.zip"));
        assert!(!shell_archive_file(r"C:\data\a.zip\inner"));
        assert!(!shell_archive_file(r"C:\data\notes.txt"));
        assert!(!shell_archive_file(r"C:\data\folder.zip.txt"));
        assert_eq!(list_kind(true, r"C:\data\a.zip"), ListKind::Shell);
        assert_eq!(list_kind(true, r"C:\data\a.cab"), ListKind::Shell);
        assert_eq!(list_kind(true, r"C:\data"), ListKind::Native);
    }
}
