//! Drive letters and one-folder directory lists for the disk-usage tree.
//! Space queries and listings run on a worker; the UI thread only starts them.

use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives};

/// Win32 GetDriveTypeW results. The windows crate on this repo does not export the names.
const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;
const DRIVE_REMOTE: u32 = 4;
const DRIVE_CDROM: u32 = 5;
const DRIVE_RAMDISK: u32 = 6;
use windows::core::HSTRING;

use super::forest::{self, DriveKind, SpaceState};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DriveSeed {
    pub path: String,
    pub letter: Option<u8>,
    pub kind: DriveKind,
}

pub fn kind_from_win32(kind: u32) -> DriveKind {
    match kind {
        x if x == DRIVE_REMOVABLE => DriveKind::Removable,
        x if x == DRIVE_FIXED => DriveKind::Fixed,
        x if x == DRIVE_REMOTE => DriveKind::Remote,
        x if x == DRIVE_CDROM => DriveKind::Cdrom,
        x if x == DRIVE_RAMDISK => DriveKind::Fixed,
        _ => DriveKind::Other,
    }
}

/// Fixed, removable, network, and CD letters. Media is not probed here (it can block).
pub fn letter_drives() -> Vec<DriveSeed> {
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for i in 0..26u8 {
        if mask >> i & 1 == 0 {
            continue;
        }
        let letter = b'A' + i;
        let path = format!("{}:\\", letter as char);
        let kind = unsafe { GetDriveTypeW(&HSTRING::from(&path)) };
        out.push(DriveSeed { path, letter: Some(letter), kind: kind_from_win32(kind) });
    }
    out
}

/// Add a UNC share root when the window was opened on a network path with no drive letter.
pub fn ensure_unc(drives: &mut Vec<DriveSeed>, path: &str) {
    let path = forest::canon_path(path);
    if !path.starts_with(r"\\") {
        return;
    }
    let share = unc_share_root(&path);
    if drives.iter().any(|d| forest::path_is_under(&share, &d.path) || forest::canon_path(&d.path).eq_ignore_ascii_case(&share)) {
        return;
    }
    drives.push(DriveSeed { path: share, letter: None, kind: DriveKind::Remote });
}

/// `\\server\share` from a UNC path. A share root has no parent folder we can open.
pub fn unc_share_root(path: &str) -> String {
    let p = forest::canon_path(path);
    let rest = p.trim_start_matches('\\');
    let mut parts = rest.split('\\').filter(|s| !s.is_empty());
    match (parts.next(), parts.next()) {
        (Some(server), Some(share)) => format!(r"\\{server}\{share}"),
        _ => p,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpaceResult {
    pub path: String,
    pub state: SpaceState,
    pub total: u64,
    pub free: u64,
    pub media_present: bool,
}

/// `GetDiskFreeSpaceExW` can block on a dead share. Call this off the UI thread.
pub fn query_space(path: &str, cancel: &AtomicBool) -> Option<SpaceResult> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let mut free = 0u64;
    let mut total = 0u64;
    let root = HSTRING::from(path);
    let ok = unsafe { GetDiskFreeSpaceExW(&root, None, Some(&mut total), Some(&mut free)) }.is_ok();
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    Some(SpaceResult {
        path: forest::canon_path(path),
        state: if ok { SpaceState::Ready } else { SpaceState::Unavailable },
        total,
        free,
        media_present: ok,
    })
}

/// Immediate subdirectories, names only, no reparse points. Can block on a network folder.
pub fn list_subdirs(path: &str, cancel: &AtomicBool) -> Option<Vec<String>> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let rd = std::fs::read_dir(path).ok()?;
    let mut names = Vec::new();
    for ent in rd {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let ent = match ent {
            Ok(e) => e,
            Err(_) => continue,
        };
        let ft = match ent.file_type() {
            Ok(t) => t,
            Err(_) => continue,
        };
        if ft.is_symlink() || !ft.is_dir() {
            continue;
        }
        names.push(ent.file_name().to_string_lossy().into_owned());
    }
    names.sort_by(|a, b| a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase()).then_with(|| a.cmp(b)));
    Some(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unc_share_root_stops_at_the_share() {
        assert_eq!(unc_share_root(r"\\server\share\dir\file"), r"\\server\share");
        assert_eq!(unc_share_root(r"\\server\share"), r"\\server\share");
        assert_eq!(unc_share_root(r"\\?\UNC\server\share\dir"), r"\\server\share");
    }

    #[test]
    fn ensure_unc_adds_a_share_once() {
        let mut drives = Vec::new();
        ensure_unc(&mut drives, r"\\server\share\docs");
        ensure_unc(&mut drives, r"\\server\share\other");
        assert_eq!(drives.len(), 1);
        assert_eq!(drives[0].path, r"\\server\share");
        assert_eq!(drives[0].kind, DriveKind::Remote);
        let mut local = vec![DriveSeed { path: r"C:\".into(), letter: Some(b'C'), kind: DriveKind::Fixed }];
        ensure_unc(&mut local, r"C:\Windows");
        assert_eq!(local.len(), 1);
    }

    #[test]
    fn kind_from_win32_maps_the_volume_types() {
        assert_eq!(kind_from_win32(DRIVE_FIXED), DriveKind::Fixed);
        assert_eq!(kind_from_win32(DRIVE_REMOTE), DriveKind::Remote);
        assert_eq!(kind_from_win32(DRIVE_REMOVABLE), DriveKind::Removable);
        assert_eq!(kind_from_win32(DRIVE_CDROM), DriveKind::Cdrom);
        assert_eq!(kind_from_win32(DRIVE_RAMDISK), DriveKind::Fixed);
    }
}
