//! Disk usage on the Explorer menu, and the pure rule for when that row is shown.
//!
//! A folder, a drive root, or the background of a folder view. Not an ordinary file.
//! Several selected items stay with Explorer: this row is only for one folder.

use crate::imports::*;

/// Below the archive mount ids (`0x800A`–`0x800C`) and above the WinMerge block (`0x8020`).
pub(crate) const ID_CTX_DISK: u32 = 0x800D;

const _: () = assert!(ID_CTX_DISK > 0x800C && ID_CTX_DISK < 0x8020);

/// Path to scan, or nothing when this click should not offer the command.
pub(crate) fn scan_target_strs(items: &[(&str, bool)], background: bool, folder: &str) -> Option<String> {
    if background {
        return filesystem_folder(folder);
    }
    if items.len() != 1 {
        return None;
    }
    let (path, is_file) = items[0];
    if drive_root(path) {
        return Some(normalize_drive(path));
    }
    if is_file {
        return None;
    }
    filesystem_folder(path)
}

pub(crate) fn scan_target_owned(items: &[(String, bool)], background: bool, folder: &str) -> Option<String> {
    let borrowed: Vec<(&str, bool)> = items.iter().map(|(p, f)| (p.as_str(), *f)).collect();
    scan_target_strs(&borrowed, background, folder)
}

fn filesystem_folder(path: &str) -> Option<String> {
    let path = path.trim();
    if path.is_empty() {
        return None;
    }
    if drive_root(path) {
        return Some(normalize_drive(path));
    }
    crate::is_fs(path).then(|| path.to_string())
}

fn drive_root(path: &str) -> bool {
    let p = path.trim().trim_end_matches('\\');
    p.len() == 2 && p.as_bytes()[1] == b':' && p.as_bytes()[0].is_ascii_alphabetic()
}

fn normalize_drive(path: &str) -> String {
    let p = path.trim().trim_end_matches('\\');
    format!("{p}\\")
}

pub(crate) unsafe fn insert(menu: HMENU, items: &[(String, bool)], background: bool, folder: &str) {
    if !crate::shell::ctxmenu::maguro_shown("disk") {
        return;
    }
    if scan_target_owned(items, background, folder).is_none() {
        return;
    }
    let at = windows::Win32::UI::WindowsAndMessaging::GetMenuItemCount(Some(menu)).max(0) as u32;
    let label = windows::core::HSTRING::from(crate::tr(crate::Key::ShowDiskUsage));
    let _ = InsertMenuW(menu, at, MF_STRING | MF_BYPOSITION, ID_CTX_DISK as usize, &label);
}

pub(crate) fn handles(cmd: i32) -> bool {
    cmd as u32 == ID_CTX_DISK
}

pub(crate) unsafe fn run(owner: HWND, pane: usize, items: &[(String, bool)], background: bool, folder: &str) {
    let Some(path) = scan_target_owned(items, background, folder) else { return };
    super::win::open_root(owner, pane, &path);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_shows_for_a_folder_or_drive_and_not_for_a_file() {
        assert_eq!(scan_target_strs(&[("C:\\Windows", false)], false, ""), Some("C:\\Windows".into()));
        assert_eq!(scan_target_strs(&[("C:\\", false)], false, ""), Some("C:\\".into()));
        assert_eq!(scan_target_strs(&[("D:", false)], false, ""), Some("D:\\".into()));
        assert_eq!(scan_target_strs(&[("C:\\a.txt", true)], false, ""), None);
        assert_eq!(scan_target_strs(&[("C:\\a.txt", true), ("C:\\b", false)], false, ""), None);
        assert_eq!(scan_target_strs(&[], true, "C:\\Users"), Some("C:\\Users".into()));
        assert_eq!(scan_target_strs(&[], true, "\\\\server\\share\\docs"), Some("\\\\server\\share\\docs".into()));
        assert_eq!(scan_target_strs(&[], true, "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"), None);
        assert_eq!(scan_target_strs(&[], true, ""), None);
        assert_eq!(scan_target_strs(&[("C:\\a.txt", true)], true, "C:\\Windows"), Some("C:\\Windows".into()));
    }
}
