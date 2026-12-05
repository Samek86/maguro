//! Clipboard for the drawn list.
//!
//! Ctrl+C and Ctrl+X put the selection on the Windows clipboard as `CF_HDROP`
//! and `Shell IDList Array`, with `Preferred DropEffect` set to copy or move.
//! That is the same pair of formats Explorer's copy verb writes, so paste works
//! in Explorer, in Maguro, and in other apps. The bytes come from the shell
//! data object for these pidls (`IShellFolder::GetUIObjectOf`), then
//! `OleSetClipboard`. A cut is that object plus `DROPEFFECT_MOVE`.
//!
//! Cut icons stay ghosted while the clipboard still asks for a move of those
//! paths. The name keeps its ordinary colour. A later copy, a paste that
//! empties the clipboard, Esc while this cut is still the clipboard, or any
//! other clipboard change clears the ghost. The main window already listens
//! for `WM_CLIPBOARDUPDATE`; this module does not add a timer.
//!
//! Names Maguro's own copy or move creates are remembered here. The watch
//! selects them when they show up in the destination folder.

use std::cell::{Cell, RefCell};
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
    let guard = cuts().lock().unwrap_or_else(|err| err.into_inner());
    names_under(&guard, folder)
}

/// File names from `cuts` that sit directly in `folder`. Paths outside that
/// folder, including the same file name elsewhere, are left out.
pub(crate) fn names_under(cuts: &HashSet<String>, folder: &str) -> HashSet<String> {
    let prefix = format!("{}\\", folder_key(folder));
    cuts.iter().filter_map(|path| path.strip_prefix(&prefix).map(|name| name.to_string())).collect()
}

/// `name` is one row in the folder `names_under` was built for.
pub(crate) fn row_is_cut(names: &HashSet<String>, name: &str) -> bool {
    !name.is_empty() && names.contains(&name.to_ascii_lowercase())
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
    let next = cut_paths_open();
    let _ = CloseClipboard();
    next
}

unsafe fn effect_open() -> Option<u32> {
    let Ok(handle) = GetClipboardData(RegisterClipboardFormatW(w!("Preferred DropEffect"))) else {
        return None;
    };
    let locked = GlobalLock(HGLOBAL(handle.0)) as *const u32;
    if locked.is_null() {
        return None;
    }
    let effect = *locked;
    let _ = GlobalUnlock(HGLOBAL(handle.0));
    Some(effect)
}

unsafe fn hdrop_raw_open() -> Vec<String> {
    let mut paths = Vec::new();
    let Ok(handle) = GetClipboardData(CF_HDROP.0 as u32) else {
        return paths;
    };
    let drop = HDROP(handle.0);
    for index in 0..DragQueryFileW(drop, u32::MAX, None) {
        let need = DragQueryFileW(drop, index, None) as usize;
        let mut buf = vec![0u16; need + 1];
        let got = DragQueryFileW(drop, index, Some(&mut buf)) as usize;
        paths.push(String::from_utf16_lossy(buf.get(..got).unwrap_or(&[])));
    }
    paths
}

unsafe fn cut_paths_open() -> HashSet<String> {
    cut_paths_of(effect_open(), hdrop_raw_open())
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
    let effect = effect_open();
    let _ = CloseClipboard();
    (hdrop, idlist, effect)
}

/// Paths that count as cut. Only a move (not a copy, and not move-and-copy)
/// ghosts. Paths are trimmed and lowercased. An empty clipboard is an empty set,
/// so a new file that reuses a cut name is not ghosted once the move is gone.
pub(crate) fn cut_paths_of(effect: Option<u32>, paths: impl IntoIterator<Item = impl AsRef<str>>) -> HashSet<String> {
    if crate::clip_act(effect) != crate::ClipAct::Move {
        return HashSet::new();
    }
    let mut out = HashSet::new();
    for path in paths {
        let path = path.as_ref().trim_end_matches(['\\', '/']).to_ascii_lowercase();
        if !path.is_empty() {
            out.insert(path);
        }
    }
    out
}

/// Why plain Esc must leave the cut alone. Each flag is something else that
/// already owns Esc: the rename edit, an OLE or pointer drag, a live
/// type-to-find prefix, the filter edit, or a rubber band.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct EscGate {
    pub rename: bool,
    pub drag: bool,
    pub type_to_find: bool,
    pub filter: bool,
    pub band: bool,
}

/// Plain Esc may clear a cut only when nothing else owns the key.
pub(crate) fn esc_clears_cut(gate: EscGate) -> bool {
    !(gate.rename || gate.drag || gate.type_to_find || gate.filter || gate.band)
}

/// The clipboard still holds this cut: a move of exactly `remembered`.
/// A copy, plain text, a different path set, or an empty cut does not match,
/// so Esc must not empty that clipboard.
pub(crate) fn same_cut(effect: Option<u32>, paths: impl IntoIterator<Item = impl AsRef<str>>, remembered: &HashSet<String>) -> bool {
    !remembered.is_empty() && cut_paths_of(effect, paths) == *remembered
}

/// Empty the clipboard when it still holds the cut this process is showing.
/// Returns false without writing when the clipboard is anything else.
pub(crate) unsafe fn release_same_cut() -> bool {
    let remembered = cuts().lock().unwrap_or_else(|err| err.into_inner()).clone();
    if remembered.is_empty() || OpenClipboard(None).is_err() {
        return false;
    }
    let holds = same_cut(effect_open(), hdrop_raw_open(), &remembered);
    let cleared = if holds { EmptyClipboard().is_ok() } else { false };
    let _ = CloseClipboard();
    cleared
}

/// Shell data object for `paths`, which are children of `folder`. The same
/// object copy and cut put on the clipboard. Properties keeps it alive for
/// the combined sheet. This does not stat the paths.
pub(crate) struct ShellData {
    pub data: IDataObject,
    pidls: Vec<*mut ITEMIDLIST>,
}

impl Drop for ShellData {
    fn drop(&mut self) {
        for pidl in self.pidls.drain(..) {
            unsafe { CoTaskMemFree(Some(pidl as _)) };
        }
    }
}

thread_local! {
    /// Combined property sheets outlive the key that opened them. A handful
    /// of data objects stay on this thread so the shell can keep using them.
    static SHEET_DATA: RefCell<Vec<ShellData>> = RefCell::new(Vec::new());
}

pub(crate) fn keep_for_sheet(data: ShellData) {
    SHEET_DATA.with(|slot| {
        let mut kept = slot.borrow_mut();
        kept.push(data);
        if kept.len() > 4 {
            kept.remove(0);
        }
    });
}

/// `IShellFolder::GetUIObjectOf` for these child names. `None` when a name
/// does not parse. Callers do not check attributes first.
pub(crate) unsafe fn shell_data(folder: &str, paths: &[String], owner: HWND) -> Option<ShellData> {
    if paths.is_empty() || folder.is_empty() {
        return None;
    }
    let wide = HSTRING::from(folder);
    let item: IShellItem = SHCreateItemFromParsingName(&wide, None).ok()?;
    let shell_folder = item.BindToHandler::<_, IShellFolder>(None, &BHID_SFObject).ok()?;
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
        return None;
    }
    let refs: Vec<*const ITEMIDLIST> = pidls.iter().copied().map(|pidl| pidl as *const ITEMIDLIST).collect();
    let data = match shell_folder.GetUIObjectOf::<IDataObject>(owner, &refs, None) {
        Ok(data) => data,
        Err(_) => {
            for pidl in pidls {
                CoTaskMemFree(Some(pidl as _));
            }
            return None;
        }
    };
    Some(ShellData { data, pidls })
}

/// Put `paths` on the clipboard. `cut` asks for a move. The shell data object
/// supplies `CF_HDROP` and `Shell IDList Array`.
pub(crate) unsafe fn place(folder: &str, paths: &[String], cut: bool, owner: HWND) -> bool {
    let Some(held) = shell_data(folder, paths, owner) else { return false };
    let effect = if cut { DROPEFFECT_MOVE.0 } else { DROPEFFECT_COPY.0 };
    let _ = crate::set_drop_dword(&held.data, w!("Preferred DropEffect"), effect);
    let set = OleSetClipboard(&held.data).is_ok();
    if set {
        let _ = OleFlushClipboard();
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
        let _clip = clip_test_lock();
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

    #[test]
    fn a_move_ghosts_only_names_in_that_folder_and_a_copy_ghosts_nothing() {
        let move_effect = Some(DROPEFFECT_MOVE.0);
        let cuts = cut_paths_of(move_effect, [r"C:\Box\Keep.txt\", r"C:\Box\Cut.txt", r"D:\Elsewhere\Cut.txt", ""]);
        assert_eq!(cuts.len(), 3);
        let here = names_under(&cuts, r"C:\Box\");
        assert!(row_is_cut(&here, "Cut.txt"));
        assert!(row_is_cut(&here, "KEEP.TXT"));
        assert!(!row_is_cut(&here, "missing.txt"));
        let elsewhere = names_under(&cuts, r"D:\Elsewhere");
        assert!(row_is_cut(&elsewhere, "cut.txt"));
        assert!(!row_is_cut(&elsewhere, "Keep.txt"));
        assert!(cut_paths_of(Some(DROPEFFECT_COPY.0), [r"C:\Box\Cut.txt"]).is_empty());
        assert!(cut_paths_of(None, [r"C:\Box\Cut.txt"]).is_empty());
        assert!(cut_paths_of(Some(DROPEFFECT_MOVE.0 | DROPEFFECT_COPY.0), [r"C:\Box\Cut.txt"]).is_empty());
        let cleared = cut_paths_of(None, std::iter::empty::<String>());
        assert!(!row_is_cut(&names_under(&cleared, r"C:\Box"), "Cut.txt"), "a reused name is not ghosted once the move is gone");
    }

    #[test]
    fn esc_clears_a_cut_only_when_the_key_is_free_and_the_clipboard_is_that_move() {
        assert!(esc_clears_cut(EscGate::default()));
        for gate in [
            EscGate { rename: true, ..EscGate::default() },
            EscGate { drag: true, ..EscGate::default() },
            EscGate { type_to_find: true, ..EscGate::default() },
            EscGate { filter: true, ..EscGate::default() },
            EscGate { band: true, ..EscGate::default() },
        ] {
            assert!(!esc_clears_cut(gate), "{gate:?}");
        }
        let remembered: HashSet<String> = ["c:\\box\\a.txt".into(), "c:\\box\\b.txt".into()].into_iter().collect();
        assert!(same_cut(Some(DROPEFFECT_MOVE.0), [r"C:\Box\A.txt", r"C:\Box\B.txt\"], &remembered));
        assert!(!same_cut(Some(DROPEFFECT_COPY.0), [r"C:\Box\A.txt", r"C:\Box\B.txt"], &remembered));
        assert!(!same_cut(None, [r"C:\Box\A.txt", r"C:\Box\B.txt"], &remembered));
        assert!(!same_cut(Some(DROPEFFECT_MOVE.0), [r"C:\Box\A.txt"], &remembered));
        let empty = HashSet::new();
        assert!(!same_cut(Some(DROPEFFECT_MOVE.0), std::iter::empty::<String>(), &empty));
    }

    #[test]
    fn release_same_cut_empties_our_move_and_leaves_plain_text() {
        let _clip = clip_test_lock();
        let _reset = ClipReset;
        let dir = std::path::PathBuf::from(format!(r"C:\WORK\CARGO_TARGET\native-cut-dim\clip-fmt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("one.txt"), b"one").unwrap();
        let folder = dir.to_string_lossy().to_string();
        let paths = vec![dir.join("one.txt").to_string_lossy().to_string()];
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
        let ole = unsafe { OleInitialize(None).is_ok() };
        begin_place();
        let ok = unsafe { place(&folder, &paths, true, HWND::default()) };
        end_place();
        assert!(ok, "clipboard place failed");
        let diff = unsafe { pull() }.expect("cut set");
        assert_eq!(diff.new.len(), 1);
        // The cut set still remembers the move. Plain text must not be wiped.
        put_text("maguro-cut-dim-keep");
        assert!(!unsafe { release_same_cut() }, "plain text is not our cut");
        assert_eq!(clipboard_text().as_deref(), Some("maguro-cut-dim-keep"));
        let cleared = unsafe { pull() }.expect("text clears the cut");
        assert!(cleared.new.is_empty(), "{:?}", cleared.new);
        begin_place();
        let again = unsafe { place(&folder, &paths, true, HWND::default()) };
        end_place();
        assert!(again);
        assert!(unsafe { pull() }.is_some());
        assert!(unsafe { release_same_cut() });
        let emptied = unsafe { pull() }.expect("esc empties the cut");
        assert!(emptied.new.is_empty(), "{:?}", emptied.new);
        assert!(names_in(&folder).is_empty());
        if ole {
            unsafe { OleUninitialize() };
        }
        if com {
            unsafe { CoUninitialize() };
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn clip_test_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: Mutex<()> = Mutex::new(());
        LOCK.lock().unwrap_or_else(|err| err.into_inner())
    }

    struct ClipReset;

    impl Drop for ClipReset {
        fn drop(&mut self) {
            unsafe {
                if OpenClipboard(None).is_ok() {
                    let _ = EmptyClipboard();
                    let _ = CloseClipboard();
                }
                let _ = pull();
            }
        }
    }

    fn put_text(text: &str) {
        let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
        unsafe {
            let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, units.len() * 2) else { return };
            let locked = GlobalLock(mem) as *mut u16;
            if locked.is_null() {
                return;
            }
            std::ptr::copy_nonoverlapping(units.as_ptr(), locked, units.len());
            let _ = GlobalUnlock(mem);
            if OpenClipboard(None).is_ok() {
                let ok = EmptyClipboard().is_ok() && SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(mem.0))).is_ok();
                let _ = CloseClipboard();
                if ok {
                    return;
                }
            }
        }
    }

    fn clipboard_text() -> Option<String> {
        unsafe {
            if OpenClipboard(None).is_err() {
                return None;
            }
            let text = (|| {
                let handle = GetClipboardData(CF_UNICODETEXT.0 as u32).ok()?;
                let locked = GlobalLock(HGLOBAL(handle.0)) as *const u16;
                if locked.is_null() {
                    return None;
                }
                let mut n = 0usize;
                while n < 256 && *locked.add(n) != 0 {
                    n += 1;
                }
                let text = String::from_utf16_lossy(std::slice::from_raw_parts(locked, n));
                let _ = GlobalUnlock(HGLOBAL(handle.0));
                Some(text)
            })();
            let _ = CloseClipboard();
            text
        }
    }
}
