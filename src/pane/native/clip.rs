//! Clipboard for the drawn list.
//!
//! Ctrl+C and Ctrl+X put the selection on the Windows clipboard as `CF_HDROP`
//! and `Shell IDList Array`, with `Preferred DropEffect` set to copy or move.
//! That is the same pair of formats Explorer's copy verb writes, so paste works
//! in Explorer, in Maguro, and in other apps. The bytes come from the shell
//! data object for these pidls (`IShellFolder::GetUIObjectOf`), then
//! `OleSetClipboard`. A cut is that object plus `DROPEFFECT_MOVE`.
//!
//! Cut rows stay grey while the clipboard still asks for a move of those
//! paths. A later copy, a paste that empties the clipboard, or any other
//! clipboard change clears the grey. The main window already listens for
//! `WM_CLIPBOARDUPDATE`; this module does not add a timer.
//!
//! Names Maguro's own copy or move creates are remembered here. The watch
//! selects them when they show up in the destination folder.

use std::cell::Cell;
use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

use windows::Win32::System::DataExchange::IsClipboardFormatAvailable;
use windows::Win32::System::Ole::{OleFlushClipboard, OleSetClipboard};

use crate::imports::*;

pub(crate) const WM_NATIVE_BORN: u32 = WM_APP + 146;

thread_local! {
    /// Set while this thread is writing the clipboard, so the update that
    /// write causes is not read until the write has finished.
    static PLACING: Cell<bool> = const { Cell::new(false) };
}

struct Born {
    folder: String,
    name: String,
}

static BORN: Mutex<Vec<Born>> = Mutex::new(Vec::new());
static LAST_LIST_US: Mutex<u64> = Mutex::new(0);
static LAST_PLACE_US: Mutex<u64> = Mutex::new(0);

fn cuts() -> &'static Mutex<HashSet<String>> {
    static CUT: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    CUT.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Rows whose cut state changed. Paths are lowercased full paths.
pub(crate) struct CutDiff {
    pub old: HashSet<String>,
    pub new: HashSet<String>,
}

pub(crate) fn begin_place() {
    PLACING.with(|cell| cell.set(true));
}

pub(crate) fn end_place() {
    PLACING.with(|cell| cell.set(false));
}

pub(crate) fn note_times(list_us: u64, place_us: u64) {
    if let Ok(mut slot) = LAST_LIST_US.lock() {
        *slot = list_us;
    }
    if let Ok(mut slot) = LAST_PLACE_US.lock() {
        *slot = place_us;
    }
}

pub(crate) fn last_times() -> (u64, u64) {
    let list = LAST_LIST_US.lock().map(|slot| *slot).unwrap_or(0);
    let place = LAST_PLACE_US.lock().map(|slot| *slot).unwrap_or(0);
    (list, place)
}

fn folder_key(folder: &str) -> String {
    folder.trim_end_matches(['\\', '/']).to_ascii_lowercase()
}

fn file_name(path: &str) -> String {
    path.trim_end_matches(['\\', '/']).rsplit(['\\', '/']).next().unwrap_or(path).to_string()
}

fn split_parent(path: &str) -> Option<(String, String)> {
    let path = path.trim_end_matches(['\\', '/']);
    let (folder, name) = path.rsplit_once(['\\', '/'])?;
    if folder.is_empty() || name.is_empty() {
        return None;
    }
    Some((folder_key(folder), name.to_string()))
}

/// Lowercase full paths currently cut, limited to `folder`.
pub(crate) fn names_in(folder: &str) -> HashSet<String> {
    let prefix = format!("{}\\", folder_key(folder));
    let guard = cuts().lock().unwrap_or_else(|err| err.into_inner());
    guard
        .iter()
        .filter_map(|path| path.strip_prefix(&prefix).map(|name| name.to_string()))
        .collect()
}

/// File names, in sorted order, for the harness.
pub(crate) fn cut_names(folder: &str) -> Vec<String> {
    let mut names: Vec<String> = names_in(folder).into_iter().collect();
    names.sort();
    names
}

/// Remember files this process created. The watch claims them when the name is listed.
pub(crate) fn note_created(paths: &[String]) {
    if paths.is_empty() {
        return;
    }
    let mut guard = BORN.lock().unwrap_or_else(|err| err.into_inner());
    for path in paths {
        let Some((folder, name)) = split_parent(path) else { continue };
        if guard.iter().any(|item| item.folder == folder && item.name.eq_ignore_ascii_case(&name)) {
            continue;
        }
        guard.push(Born { folder, name });
    }
    if guard.len() > 50_000 {
        let drop_n = guard.len() - 50_000;
        guard.drain(0..drop_n);
    }
}

/// Names in `present` that Maguro created in `folder`. Those leave the queue.
pub(crate) fn claim(folder: &str, present: &[String]) -> Vec<String> {
    let key = folder_key(folder);
    if key.is_empty() {
        return Vec::new();
    }
    let mut guard = BORN.lock().unwrap_or_else(|err| err.into_inner());
    let mut got = Vec::new();
    guard.retain(|item| {
        if item.folder != key {
            return true;
        }
        if present.iter().any(|name| name.eq_ignore_ascii_case(&item.name)) {
            got.push(item.name.clone());
            false
        } else {
            true
        }
    });
    got
}

pub(crate) fn hwnd_bits() -> Vec<isize> {
    crate::app(|app| {
        app.panes
            .iter()
            .flatten()
            .filter(|pane| pane.list.is_native() && !pane.native_hwnd.0.is_null())
            .map(|pane| pane.native_hwnd.0 as isize)
            .collect()
    })
}

pub(crate) fn post_born(hwnds: &[isize]) {
    for bits in hwnds {
        if *bits == 0 {
            continue;
        }
        unsafe {
            let _ = PostMessageW(Some(HWND(*bits as *mut _)), WM_NATIVE_BORN, WPARAM(0), LPARAM(0));
        }
    }
}

/// Posts [`WM_NATIVE_BORN`] when dropped, including when the worker returns
/// early. Captured on the UI thread; the worker only posts.
pub(crate) struct BornLater {
    hwnds: Vec<isize>,
}

impl BornLater {
    pub(crate) fn capture() -> Self {
        Self { hwnds: hwnd_bits() }
    }
}

impl Drop for BornLater {
    fn drop(&mut self) {
        post_born(&self.hwnds);
    }
}

/// Read the clipboard and return the cut-set change. `None` while a place is
/// in progress, when the clipboard cannot be opened, or when nothing changed.
pub(crate) unsafe fn pull() -> Option<CutDiff> {
    if PLACING.with(|cell| cell.get()) {
        return None;
    }
    let next = read_cut_paths();
    let mut guard = cuts().lock().unwrap_or_else(|err| err.into_inner());
    if *guard == next {
        return None;
    }
    let old = std::mem::replace(&mut *guard, next.clone());
    Some(CutDiff { old, new: next })
}

unsafe fn read_cut_paths() -> HashSet<String> {
    if OpenClipboard(None).is_err() {
        return cuts().lock().unwrap_or_else(|err| err.into_inner()).clone();
    }
    let mut effect = None;
    if let Ok(handle) = GetClipboardData(RegisterClipboardFormatW(w!("Preferred DropEffect"))) {
        let locked = GlobalLock(HGLOBAL(handle.0)) as *const u32;
        if !locked.is_null() {
            effect = Some(*locked);
            let _ = GlobalUnlock(HGLOBAL(handle.0));
        }
    }
    let mut paths = HashSet::new();
    if crate::clip_act(effect) == crate::ClipAct::Move {
        if let Ok(handle) = GetClipboardData(CF_HDROP.0 as u32) {
            let drop = HDROP(handle.0);
            for index in 0..DragQueryFileW(drop, u32::MAX, None) {
                let need = DragQueryFileW(drop, index, None) as usize;
                let mut buf = vec![0u16; need + 1];
                let got = DragQueryFileW(drop, index, Some(&mut buf)) as usize;
                let path = String::from_utf16_lossy(buf.get(..got).unwrap_or(&[])).trim_end_matches(['\\', '/']).to_ascii_lowercase();
                if !path.is_empty() {
                    paths.insert(path);
                }
            }
        }
    }
    let _ = CloseClipboard();
    paths
}

/// `CF_HDROP` count, whether `Shell IDList Array` is present, and the drop effect.
pub(crate) unsafe fn snapshot() -> (Option<u32>, bool, Option<u32>) {
    if PLACING.with(|cell| cell.get()) || OpenClipboard(None).is_err() {
        return (None, false, None);
    }
    let hdrop = if let Ok(handle) = GetClipboardData(CF_HDROP.0 as u32) {
        Some(DragQueryFileW(HDROP(handle.0), u32::MAX, None))
    } else {
        Some(0)
    };
    let idlist = IsClipboardFormatAvailable(RegisterClipboardFormatW(w!("Shell IDList Array"))).is_ok();
    let mut effect = None;
    if let Ok(handle) = GetClipboardData(RegisterClipboardFormatW(w!("Preferred DropEffect"))) {
        let locked = GlobalLock(HGLOBAL(handle.0)) as *const u32;
        if !locked.is_null() {
            effect = Some(*locked);
            let _ = GlobalUnlock(HGLOBAL(handle.0));
        }
    }
    let _ = CloseClipboard();
    (hdrop, idlist, effect)
}

/// Put `paths` on the clipboard. `cut` asks for a move. The shell data object
/// supplies `CF_HDROP` and `Shell IDList Array`.
pub(crate) unsafe fn place(folder: &str, paths: &[String], cut: bool, owner: HWND) -> bool {
    if paths.is_empty() || folder.is_empty() {
        return false;
    }
    let wide = HSTRING::from(folder);
    let item: IShellItem = match SHCreateItemFromParsingName(&wide, None) {
        Ok(item) => item,
        Err(_) => return false,
    };
    let Ok(shell_folder) = item.BindToHandler::<_, IShellFolder>(None, &BHID_SFObject) else { return false };
    let mut pidls = Vec::with_capacity(paths.len());
    for path in paths {
        let name = file_name(path);
        if name.is_empty() {
            continue;
        }
        let mut child = std::ptr::null_mut();
        let child_name = HSTRING::from(&name);
        if shell_folder.ParseDisplayName(HWND::default(), None, &child_name, None, &mut child, std::ptr::null_mut()).is_ok() && !child.is_null() {
            pidls.push(child);
        }
    }
    if pidls.len() != paths.len() {
        for pidl in pidls {
            CoTaskMemFree(Some(pidl as _));
        }
        return false;
    }
    let refs: Vec<*const ITEMIDLIST> = pidls.iter().copied().map(|pidl| pidl as *const ITEMIDLIST).collect();
    let data = shell_folder.GetUIObjectOf::<IDataObject>(owner, &refs, None).ok();
    let Some(data) = data else {
        for pidl in pidls {
            CoTaskMemFree(Some(pidl as _));
        }
        return false;
    };
    let effect = if cut { DROPEFFECT_MOVE.0 } else { DROPEFFECT_COPY.0 };
    let _ = crate::set_drop_dword(&data, w!("Preferred DropEffect"), effect);
    let set = OleSetClipboard(&data).is_ok();
    if set {
        let _ = OleFlushClipboard();
    }
    for pidl in pidls {
        CoTaskMemFree(Some(pidl as _));
    }
    set
}

/// Paths whose membership in the cut set changed.
pub(crate) fn affected(old: &HashSet<String>, new: &HashSet<String>) -> HashSet<String> {
    old.symmetric_difference(new).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claim_keeps_names_that_are_not_listed_yet() {
        let folder = format!(r"C:\maguro-clip-test-{}", std::process::id());
        note_created(&[format!(r"{folder}\a.txt"), format!(r"{folder}\b.txt")]);
        assert!(claim(&folder, &["a.txt".into()]).iter().any(|name| name.eq_ignore_ascii_case("a.txt")));
        let left = claim(&folder, &["b.txt".into()]);
        assert!(left.iter().any(|name| name.eq_ignore_ascii_case("b.txt")));
        assert!(claim(&folder, &["a.txt".into(), "b.txt".into()]).is_empty());
    }

    #[test]
    fn a_cut_change_is_only_the_paths_that_joined_or_left() {
        let old: HashSet<String> = ["c:\\box\\a.txt".into(), "c:\\box\\b.txt".into()].into_iter().collect();
        let new: HashSet<String> = ["c:\\box\\b.txt".into(), "c:\\box\\c.txt".into()].into_iter().collect();
        let diff = affected(&old, &new);
        assert!(diff.contains("c:\\box\\a.txt"));
        assert!(diff.contains("c:\\box\\c.txt"));
        assert!(!diff.contains("c:\\box\\b.txt"));
        assert!(affected(&old, &old).is_empty());
    }

    #[test]
    fn shell_clipboard_matches_hdrop_idlist_and_drop_effect() {
        let dir = std::path::PathBuf::from(format!(r"C:\WORK\CARGO_TARGET\native-clip\clip-fmt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("one.txt"), b"one").unwrap();
        std::fs::write(dir.join("two.txt"), b"two").unwrap();
        let folder = dir.to_string_lossy().to_string();
        let paths = vec![dir.join("one.txt").to_string_lossy().to_string(), dir.join("two.txt").to_string_lossy().to_string()];
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
        let ole = unsafe { OleInitialize(None).is_ok() };
        begin_place();
        let ok = unsafe { place(&folder, &paths, true, HWND::default()) };
        end_place();
        let (count, idlist, effect) = unsafe { snapshot() };
        assert!(ok, "clipboard place failed");
        assert_eq!(count, Some(2));
        assert!(idlist, "Shell IDList Array missing");
        assert_eq!(effect, Some(DROPEFFECT_MOVE.0));
        let diff = unsafe { pull() }.expect("cut set");
        assert_eq!(diff.new.len(), 2);
        assert!(names_in(&folder).contains("one.txt"));
        assert!(names_in(&folder).contains("two.txt"));
        // A copy replaces the move, so the grey set clears.
        begin_place();
        let copied = unsafe { place(&folder, &paths[..1], false, HWND::default()) };
        end_place();
        assert!(copied);
        let cleared = unsafe { pull() }.expect("copy clears the cut");
        assert!(cleared.new.is_empty(), "{:?}", cleared.new);
        if unsafe { OpenClipboard(None) }.is_ok() {
            let _ = unsafe { EmptyClipboard() };
            unsafe { let _ = CloseClipboard(); }
        }
        if ole {
            unsafe { OleUninitialize() };
        }
        if com {
            unsafe { CoUninitialize() };
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
