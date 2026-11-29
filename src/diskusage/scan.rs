//! Parallel directory walk for the disk-usage window.
//!
//! Each directory is listed with `GetFileInformationByHandleEx(FileIdBothDirectoryInfo)`
//! on the directory handle, so every entry already has a file id. A file whose
//! `(volume serial, file id)` was already counted is skipped. File id 0 is not used as
//! a key. Directories are not deduped. If that listing fails, the walk falls back to
//! `FindFirstFileExW` with `FindExInfoBasic` and `FIND_FIRST_EX_LARGE_FETCH` and counts
//! each name. The pool is IO-bound: [`worker_count`] is the machine's parallelism, capped
//! at [`WORKER_CAP`] (8) so a wide tree does not open thousands of searches at once.
//! Reparse points are not entered. Cloud placeholders are not hydrated: their own logical
//! size is counted and their contents are not enumerated. Logical size is `EndOfFile`
//! or `nFileSize`. The walk never joins `..` and refuses a child that would leave the scan root.
//!
//! `--disk-usage-scan` runs this walk and exits before any window. `--mft` opts into
//! the NTFS reader (still a silent fallback when not elevated or not NTFS). `--walk`
//! forces the directory walk. The default is the walk. It does not read `maguro.json`.

use std::collections::{HashSet, VecDeque};
use std::ffi::c_void;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

use windows::Win32::Storage::FileSystem::{
    CreateFileW, FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW, GetFileInformationByHandle,
    GetFileInformationByHandleEx, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
    FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_UNPINNED, FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_BOTH_DIR_INFO,
    FILE_LIST_DIRECTORY, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FIND_FIRST_EX_LARGE_FETCH, FileIdBothDirectoryInfo,
    OPEN_EXISTING, WIN32_FIND_DATAW,
};

use super::model::{Live, Node};
use crate::imports::*;

/// Hard cap on directory workers. Documented so a later change does not unbounded the pool.
pub(crate) const WORKER_CAP: usize = 8;

pub(crate) fn worker_count() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, WORKER_CAP)
}

#[derive(Clone, Debug)]
pub(crate) struct Outcome {
    pub root: Node,
    pub files: u64,
    pub folders: u64,
    pub bytes: u64,
    pub partial: bool,
    pub cancelled: bool,
    pub errors: u32,
    pub elapsed_ms: u64,
    pub used_mft: bool,
}

/// A name from `FindFirstFile` that is safe to join onto a directory.
pub(crate) fn child_name_ok(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['\\', '/', ':'])
}

/// True when every normal component of `child` stays under `root` on the same prefix.
/// `..` that would leave the root makes this false.
pub(crate) fn stays_under(root: &Path, child: &Path) -> bool {
    if prefix_key(root) != prefix_key(child) {
        return false;
    }
    match (normals(root), normals(child)) {
        (Some(root), Some(child)) => child.len() >= root.len() && child[..root.len()] == root[..],
        _ => false,
    }
}

/// Enter this directory? Files, reparse points, and cloud placeholders are leaves.
pub(crate) fn should_descend(attr: u32) -> bool {
    if attr & FILE_ATTRIBUTE_DIRECTORY.0 == 0 {
        return false;
    }
    if attr & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return false;
    }
    if attr & FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0 != 0 {
        return false;
    }
    if attr & FILE_ATTRIBUTE_RECALL_ON_OPEN.0 != 0 {
        return false;
    }
    if attr & FILE_ATTRIBUTE_UNPINNED.0 != 0 {
        return false;
    }
    true
}

pub(crate) fn walk(root: &Path, cancel: &AtomicBool) -> Outcome {
    walk_with(root, cancel, false,  worker_count(), &|_| {})
}

pub(crate) fn walk_with(root: &Path, cancel: &AtomicBool, allow_mft: bool, workers: usize, on_dir: &(dyn Fn(&Path) + Sync)) -> Outcome {
    let started = Instant::now();
    let live = RwLock::new(Live::new(&leaf(root)));
    let used_mft = AtomicBool::new(false);
    fill(&live, root, cancel, allow_mft, workers.max(1), on_dir, &used_mft);
    let g = live.read().unwrap_or_else(|e| e.into_inner());
    Outcome {
        files: g.root_files(),
        folders: g.root_folders(),
        bytes: g.root_size(),
        partial: g.partial,
        cancelled: cancel.load(Ordering::Relaxed),
        errors: g.errors,
        elapsed_ms: started.elapsed().as_millis() as u64,
        used_mft: used_mft.load(Ordering::Relaxed),
        root: g.to_node(0),
    }
}

/// Fill `live` for the window. `allow_mft` tries the elevated NTFS reader first.
pub(crate) fn fill(live: &RwLock<Live>, root: &Path, cancel: &AtomicBool, allow_mft: bool, workers: usize, on_dir: &(dyn Fn(&Path) + Sync), used_mft: &AtomicBool) {
    if cancel.load(Ordering::Relaxed) {
        return;
    }
    if allow_mft {
        match super::mft::try_scan(root, cancel) {
            super::mft::MftScan::Done(tree) => {
                let mut g = live.write().unwrap_or_else(|e| e.into_inner());
                *g = tree;
                used_mft.store(true, Ordering::Relaxed);
                return;
            }
            super::mft::MftScan::Cancelled => return,
            super::mft::MftScan::Fallback => {}
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return;
    }
    let queue = Mutex::new(Queue { jobs: VecDeque::from([(0u32, root.to_path_buf())]), inflight: 0, stop: false });
    let cv = Condvar::new();
    let seen = Mutex::new(HashSet::<(u32, u64)>::new());
    let workers = workers.clamp(1, WORKER_CAP);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| worker(&queue, &cv, live, root, cancel, on_dir, &seen));
        }
    });
}

struct Queue {
    jobs: VecDeque<(u32, PathBuf)>,
    inflight: usize,
    stop: bool,
}

fn worker(
    queue: &Mutex<Queue>,
    cv: &Condvar,
    live: &RwLock<Live>,
    root: &Path,
    cancel: &AtomicBool,
    on_dir: &(dyn Fn(&Path) + Sync),
    seen: &Mutex<HashSet<(u32, u64)>>,
) {
    loop {
        let job = {
            let mut guard = queue.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if cancel.load(Ordering::Relaxed) {
                    guard.jobs.clear();
                    guard.stop = true;
                }
                if !guard.stop {
                    if let Some(job) = guard.jobs.pop_front() {
                        guard.inflight += 1;
                        break job;
                    }
                }
                if guard.inflight == 0 {
                    cv.notify_all();
                    return;
                }
                let (next, _) = cv.wait_timeout(guard, Duration::from_millis(50)).unwrap_or_else(|e| e.into_inner());
                guard = next;
            }
        };
        on_dir(&job.1);
        if !cancel.load(Ordering::Relaxed) {
            let listed = list_dir(&job.1);
            commit(live, queue, root, cancel, job.0, &job.1, listed, seen);
        }
        {
            let mut guard = queue.lock().unwrap_or_else(|e| e.into_inner());
            guard.inflight = guard.inflight.saturating_sub(1);
            if cancel.load(Ordering::Relaxed) {
                guard.jobs.clear();
                guard.stop = true;
            }
        }
        cv.notify_all();
    }
}

struct Listed {
    error: bool,
    items: Vec<Item>,
}

struct Item {
    name: String,
    size: u64,
    attr: u32,
    path: PathBuf,
    /// `(volume serial, file id)` when the directory listing provided one.
    /// `None` on the `FindFirstFile` fallback, and when the file id is 0.
    file_key: Option<(u32, u64)>,
}

fn commit(
    live: &RwLock<Live>,
    queue: &Mutex<Queue>,
    root: &Path,
    cancel: &AtomicBool,
    parent: u32,
    dir: &Path,
    listed: Listed,
    seen: &Mutex<HashSet<(u32, u64)>>,
) {
    if listed.error {
        let mut g = live.write().unwrap_or_else(|e| e.into_inner());
        g.mark_unreadable(parent);
    }
    let mut jobs = Vec::new();
    {
        let mut g = live.write().unwrap_or_else(|e| e.into_inner());
        for item in &listed.items {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            if !stays_under(root, &item.path) {
                continue;
            }
            if should_descend(item.attr) {
                let id = g.add_dir(parent, &item.name);
                jobs.push((id, item.path.clone()));
            } else if item.attr & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
                g.add_leaf_dir(parent, &item.name, item.size);
            } else if claim_file(seen, item.file_key) {
                g.add_file(parent, &item.name, item.size);
            }
        }
    }
    if cancel.load(Ordering::Relaxed) || jobs.is_empty() {
        return;
    }
    let mut guard = queue.lock().unwrap_or_else(|e| e.into_inner());
    if guard.stop || cancel.load(Ordering::Relaxed) {
        return;
    }
    guard.jobs.extend(jobs);
    let _ = dir;
}

/// `true` when this name should be added. A repeated `(volume, file id)` is a hard link.
fn claim_file(seen: &Mutex<HashSet<(u32, u64)>>, key: Option<(u32, u64)>) -> bool {
    let Some(key) = key else { return true };
    let mut seen = seen.lock().unwrap_or_else(|e| e.into_inner());
    seen.insert(key)
}

fn file_key(serial: u32, id: u64) -> Option<(u32, u64)> {
    (id != 0).then_some((serial, id))
}

fn list_dir(dir: &Path) -> Listed {
    if let Some(items) = list_dir_ids(dir) {
        return Listed { error: false, items };
    }
    list_dir_find(dir)
}

fn list_dir_find(dir: &Path) -> Listed {
    let pattern = dir_pattern(dir);
    let mut data = WIN32_FIND_DATAW::default();
    let handle = unsafe {
        FindFirstFileExW(
            &HSTRING::from(pattern),
            FindExInfoBasic,
            &mut data as *mut WIN32_FIND_DATAW as *mut c_void,
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_LARGE_FETCH,
        )
    };
    let Ok(handle) = handle else {
        return Listed { error: true, items: Vec::new() };
    };
    let _close = FindGuard(handle);
    let mut items = Vec::new();
    loop {
        let name = file_name(&data);
        if child_name_ok(&name) {
            items.push(Item {
                path: dir.join(&name),
                size: logical_size(&data),
                attr: data.dwFileAttributes,
                name,
                file_key: None,
            });
        }
        if unsafe { FindNextFileW(handle, &mut data) }.is_err() {
            break;
        }
    }
    Listed { error: false, items }
}

struct FindGuard(HANDLE);

impl Drop for FindGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe { let _ = FindClose(self.0); }
        }
    }
}

fn dir_pattern(dir: &Path) -> String {
    let mut text = dir.to_string_lossy().trim_end_matches('\\').to_string();
    if text.ends_with(':') {
        text.push('\\');
    }
    text.push_str("\\*");
    crate::winpath::win_long_path(&text)
}

fn file_name(data: &WIN32_FIND_DATAW) -> String {
    let len = data.cFileName.iter().position(|&c| c == 0).unwrap_or(data.cFileName.len());
    String::from_utf16_lossy(&data.cFileName[..len])
}

fn logical_size(data: &WIN32_FIND_DATAW) -> u64 {
    ((data.nFileSizeHigh as u64) << 32) | data.nFileSizeLow as u64
}

fn leaf(path: &Path) -> String {
    path.file_name().map(|s| s.to_string_lossy().into_owned()).filter(|s| !s.is_empty()).unwrap_or_else(|| path.to_string_lossy().into_owned())
}

fn prefix_key(path: &Path) -> String {
    for c in path.components() {
        if let Component::Prefix(p) = c {
            return p.as_os_str().to_string_lossy().to_ascii_lowercase();
        }
    }
    String::new()
}

fn normals(path: &Path) -> Option<Vec<std::ffi::OsString>> {
    let mut stack = Vec::new();
    for c in path.components() {
        match c {
            Component::Normal(s) => stack.push(s.to_os_string()),
            Component::ParentDir => {
                if stack.pop().is_none() {
                    return None;
                }
            }
            Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
        }
    }
    Some(stack)
}

struct DirGuard(HANDLE);

impl Drop for DirGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe { let _ = CloseHandle(self.0); }
        }
    }
}

fn list_dir_ids(dir: &Path) -> Option<Vec<Item>> {
    let text = crate::winpath::win_long_path(&dir.to_string_lossy());
    let handle = unsafe {
        CreateFileW(
            &HSTRING::from(&text),
            FILE_LIST_DIRECTORY.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
        .ok()?
    };
    let _guard = DirGuard(handle);
    let serial = volume_serial(handle);
    let mut cap = 64 * 1024usize;
    let mut buf = aligned_buf(cap);
    let mut items = Vec::new();
    loop {
        let status = unsafe {
            GetFileInformationByHandleEx(handle, FileIdBothDirectoryInfo, buf.as_mut_ptr() as *mut c_void, (buf.len() * 8) as u32)
        };
        match status {
            Ok(()) => {
                if !append_id_entries(&buf, dir, serial, &mut items) {
                    return None;
                }
            }
            Err(e) if is_win32(&e, ERROR_NO_MORE_FILES.0) => break,
            Err(e) if is_win32(&e, ERROR_MORE_DATA.0) && cap < 1024 * 1024 => {
                cap *= 2;
                buf = aligned_buf(cap);
            }
            Err(_) => return None,
        }
    }
    Some(items)
}

fn volume_serial(handle: HANDLE) -> u32 {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(handle, &mut info) }.is_ok() {
        info.dwVolumeSerialNumber
    } else {
        0
    }
}

fn aligned_buf(len: usize) -> Vec<u64> {
    vec![0u64; len.div_ceil(8)]
}

fn append_id_entries(buf: &[u64], dir: &Path, serial: u32, items: &mut Vec<Item>) -> bool {
    let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, buf.len() * 8) };
    let mut offset = 0usize;
    let header = std::mem::size_of::<FILE_ID_BOTH_DIR_INFO>();
    let align = std::mem::align_of::<FILE_ID_BOTH_DIR_INFO>();
    for _ in 0..100_000 {
        if offset.saturating_add(header) > bytes.len() || offset % align != 0 {
            return offset == 0 && bytes.is_empty();
        }
        let info = unsafe { &*(bytes.as_ptr().add(offset) as *const FILE_ID_BOTH_DIR_INFO) };
        let next = info.NextEntryOffset as usize;
        let entry_end = if next == 0 { bytes.len() } else { offset.saturating_add(next) };
        if entry_end > bytes.len() || (next != 0 && next < header) {
            return false;
        }
        match item_from_id(bytes, offset, entry_end, info, dir, serial) {
            Ok(Some(item)) => items.push(item),
            Ok(None) => {}
            Err(()) => return false,
        }
        if next == 0 {
            return true;
        }
        offset = entry_end;
    }
    false
}

fn item_from_id(bytes: &[u8], offset: usize, entry_end: usize, info: &FILE_ID_BOTH_DIR_INFO, dir: &Path, serial: u32) -> std::result::Result<Option<Item>, ()> {
    let name_off = offset + std::mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
    let name_len = info.FileNameLength as usize;
    if name_len % 2 != 0 || name_off.saturating_add(name_len) > entry_end {
        return Err(());
    }
    let mut units = Vec::with_capacity(name_len / 2);
    for chunk in bytes[name_off..name_off + name_len].chunks_exact(2) {
        units.push(u16::from_le_bytes([chunk[0], chunk[1]]));
    }
    let name = String::from_utf16_lossy(&units);
    if !child_name_ok(&name) {
        return Ok(None);
    }
    let size = if info.EndOfFile > 0 { info.EndOfFile as u64 } else { 0 };
    // FileId is a 64-bit file reference. The high bit can be set; only all-zero means "no id".
    let id = info.FileId as u64;
    Ok(Some(Item {
        path: dir.join(&name),
        size,
        attr: info.FileAttributes,
        file_key: file_key(serial, id),
        name,
    }))
}

fn is_win32(err: &windows::core::Error, code: u32) -> bool {
    err.code() == HRESULT::from_win32(code)
}

/// One line, same shape as the window's scan log.
pub(crate) fn scan_log_line(path: &str, ms: u64, files: u64, folders: u64, bytes: u64, partial: bool, cancelled: bool, mft: bool) -> String {
    format!("disk-usage {path} {ms} ms files={files} folders={folders} bytes={bytes} partial={partial} cancelled={cancelled} mft={mft}")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScanJob {
    pub path: PathBuf,
    pub allow_mft: bool,
}

/// `Ok(None)` when `args` are not this helper.
/// `Err` when they start with `--disk-usage-scan` but the path is missing or not an absolute directory.
pub(crate) fn parse_scan_helper(args: &[String]) -> std::result::Result<Option<ScanJob>, &'static str> {
    if args.first().map(String::as_str) != Some("--disk-usage-scan") {
        return Ok(None);
    }
    let mut mode: Option<bool> = None;
    let mut raw: Option<&str> = None;
    for arg in &args[1..] {
        match arg.as_str() {
            "--walk" | "--mft" => {
                if mode.is_some() || raw.is_some() {
                    return Err("expected a path");
                }
                mode = Some(arg == "--mft");
            }
            other => {
                if raw.is_some() {
                    return Err("expected a path");
                }
                raw = Some(other);
            }
        }
    }
    let Some(raw) = raw else {
        return Err("expected a path");
    };
    // Default is the directory walk. `--mft` opts in. `--walk` is the explicit walk.
    Ok(Some(ScanJob { path: validate_scan_dir(raw)?, allow_mft: mode.unwrap_or(false) }))
}

fn validate_scan_dir(raw: &str) -> std::result::Result<PathBuf, &'static str> {
    if raw.is_empty() || raw.chars().all(char::is_whitespace) {
        return Err("empty path");
    }
    let path = PathBuf::from(raw);
    if !path.is_absolute() {
        return Err("not absolute");
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("parent segment");
    }
    match std::fs::metadata(&path) {
        Ok(meta) if meta.is_dir() => Ok(path),
        _ => Err("not a directory"),
    }
}

/// Runs before any window. Prints one result line and exits. Does not touch settings.
/// Returns false when the arguments are not this helper.
pub(crate) fn scan_helper(args: &[String]) -> bool {
    match parse_scan_helper(args) {
        Ok(None) => false,
        Ok(Some(job)) => {
            let cancel = AtomicBool::new(false);
            let out = walk_with(&job.path, &cancel, job.allow_mft, worker_count(), &|_| {});
            let line = scan_log_line(
                &job.path.display().to_string(),
                out.elapsed_ms,
                out.files,
                out.folders,
                out.bytes,
                out.partial,
                out.cancelled,
                out.used_mft,
            );
            emit_scan_line(&line);
            crate::crash::log(&line);
            std::process::exit(0);
        }
        Err(msg) => {
            let _ = writeln!(std::io::stderr(), "disk-usage-scan: {msg}");
            std::process::exit(2);
        }
    }
}

fn emit_scan_line(line: &str) {
    let mut out = std::io::stdout();
    if writeln!(out, "{line}").is_ok() && out.flush().is_ok() {
        return;
    }
    // Windows-subsystem process: stdout is invalid unless the parent redirected it.
    unsafe { write_parent_console(line) };
}

unsafe fn write_parent_console(line: &str) {
    #[link(name = "kernel32")]
    extern "system" {
        fn AttachConsole(dw_process_id: u32) -> i32;
        fn GetStdHandle(n_std_handle: u32) -> isize;
        fn WriteConsoleW(h: isize, buf: *const u16, len: u32, written: *mut u32, reserved: *const c_void) -> i32;
    }
    const ATTACH_PARENT_PROCESS: u32 = 0xFFFF_FFFF;
    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
        return;
    }
    let handle = GetStdHandle(STD_OUTPUT_HANDLE);
    if handle == 0 || handle == -1 {
        return;
    }
    let wide: Vec<u16> = format!("{line}\r\n").encode_utf16().collect();
    let mut written = 0u32;
    let _ = WriteConsoleW(handle, wide.as_ptr(), wide.len() as u32, &mut written, std::ptr::null());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("maguro-disk-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn names_and_parents_cannot_escape_the_root() {
        assert!(child_name_ok("a.txt"));
        assert!(!child_name_ok(".."));
        assert!(!child_name_ok("."));
        assert!(!child_name_ok(r"a\b"));
        assert!(!child_name_ok("a/b"));
        let root = Path::new(r"C:\work\root");
        assert!(stays_under(root, Path::new(r"C:\work\root\a\b")));
        assert!(!stays_under(root, Path::new(r"C:\work\root\a\..\..\outside")));
        assert!(!stays_under(root, Path::new(r"D:\work\root\a")));
    }

    #[test]
    fn descend_skips_reparse_and_placeholders() {
        let dir = FILE_ATTRIBUTE_DIRECTORY.0;
        assert!(should_descend(dir));
        assert!(!should_descend(0));
        assert!(!should_descend(dir | FILE_ATTRIBUTE_REPARSE_POINT.0));
        assert!(!should_descend(dir | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0));
        assert!(!should_descend(dir | FILE_ATTRIBUTE_RECALL_ON_OPEN.0));
        assert!(!should_descend(dir | FILE_ATTRIBUTE_UNPINNED.0));
    }

    #[test]
    fn worker_pool_is_capped() {
        assert_eq!(WORKER_CAP, 8);
        let n = worker_count();
        assert!((1..=WORKER_CAP).contains(&n));
    }

    #[test]
    fn walk_counts_a_small_tree_and_ignores_siblings() {
        let base = temp("tree");
        let root = base.join("root");
        std::fs::create_dir_all(root.join("b")).unwrap();
        std::fs::write(root.join("a.txt"), b"abc").unwrap();
        std::fs::write(root.join("b").join("c.txt"), vec![1u8; 10]).unwrap();
        std::fs::write(root.join("b").join("d.txt"), b"z").unwrap();
        std::fs::write(base.join("outside.bin"), vec![9u8; 50]).unwrap();
        let cancel = AtomicBool::new(false);
        let out = walk(&root, &cancel);
        assert!(!out.cancelled);
        assert!(!out.used_mft);
        assert!(out.elapsed_ms < 60_000);
        assert_eq!(out.bytes, 14);
        assert_eq!(out.files, 3);
        assert_eq!(out.folders, 2);
        assert_eq!(out.root.children[0].name, "b");
        assert_eq!(out.root.children[0].size, 11);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn missing_root_is_partial_and_does_not_panic() {
        let base = temp("missing");
        let cancel = AtomicBool::new(false);
        let out = walk(&base.join("nope"), &cancel);
        assert!(out.partial || out.errors > 0);
        assert_eq!(out.files, 0);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn cancel_before_start_reads_nothing() {
        let base = temp("cancel0");
        let root = base.join("root");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.txt"), vec![1u8; 20]).unwrap();
        let cancel = AtomicBool::new(true);
        let out = walk(&root, &cancel);
        assert!(out.cancelled);
        assert_eq!(out.bytes, 0);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn cancel_stops_before_the_nested_directory() {
        let base = temp("cancel1");
        let root = base.join("root");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("top.bin"), vec![1u8; 5]).unwrap();
        std::fs::write(root.join("sub").join("deep.bin"), vec![2u8; 100]).unwrap();
        let cancel = AtomicBool::new(false);
        let root_buf = root.clone();
        let out = walk_with(&root, &cancel, false, 1, &|path| {
            if path != &root_buf {
                cancel.store(true, Ordering::Relaxed);
            }
        });
        assert!(out.cancelled);
        assert_eq!(out.bytes, 5, "nested bytes must not be added after cancel");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn junction_is_not_followed() {
        let base = temp("junction");
        let root = base.join("root");
        let real = root.join("real");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(real.join("big.bin"), vec![7u8; 1000]).unwrap();
        let link = root.join("link");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J", &link.to_string_lossy(), &real.to_string_lossy()])
            .status();
        if !status.map(|s| s.success()).unwrap_or(false) {
            let _ = std::fs::remove_dir_all(&base);
            return;
        }
        let cancel = AtomicBool::new(false);
        let out = walk(&root, &cancel);
        assert_eq!(out.bytes, 1000, "junction must not double-count {:?}", out.root);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn file_id_zero_is_not_a_dedupe_key() {
        assert_eq!(file_key(0x1111, 0), None);
        assert_eq!(file_key(0x1111, 5), Some((0x1111, 5)));
        assert_eq!(file_key(0, u64::MAX), Some((0, u64::MAX)));
    }

    #[test]
    fn scan_log_line_matches_the_window() {
        assert_eq!(
            scan_log_line(r"C:\Windows\assembly", 12, 3, 4, 5, true, false, true),
            "disk-usage C:\\Windows\\assembly 12 ms files=3 folders=4 bytes=5 partial=true cancelled=false mft=true"
        );
    }

    #[test]
    fn scan_helper_accepts_only_an_absolute_directory() {
        assert!(parse_scan_helper(&[]).unwrap().is_none());
        assert!(parse_scan_helper(&["--crash-watch".into()]).unwrap().is_none());
        let base = temp("scanarg");
        let nested = base.join("folder");
        std::fs::create_dir_all(&nested).unwrap();
        let file = base.join("note.txt");
        std::fs::write(&file, b"x").unwrap();
        let job = parse_scan_helper(&["--disk-usage-scan".into(), nested.display().to_string()]).unwrap().unwrap();
        assert!(!job.allow_mft);
        assert_eq!(job.path, nested);
        let forced = parse_scan_helper(&["--disk-usage-scan".into(), "--walk".into(), nested.display().to_string()]).unwrap().unwrap();
        assert!(!forced.allow_mft);
        assert_eq!(forced.path, nested);
        let mft = parse_scan_helper(&["--disk-usage-scan".into(), "--mft".into(), nested.display().to_string()]).unwrap().unwrap();
        assert!(mft.allow_mft);
        assert_eq!(mft.path, nested);
        assert!(parse_scan_helper(&["--disk-usage-scan".into(), "--mft".into()]).is_err());
        assert!(parse_scan_helper(&["--disk-usage-scan".into(), "--mft".into(), "--walk".into(), nested.display().to_string()]).is_err());
        assert!(parse_scan_helper(&["--disk-usage-scan".into(), nested.display().to_string(), "--mft".into()]).is_err());
        assert!(parse_scan_helper(&["--disk-usage-scan".into()]).is_err());
        assert!(parse_scan_helper(&["--disk-usage-scan".into(), "--walk".into()]).is_err());
        assert!(parse_scan_helper(&["--disk-usage-scan".into(), nested.display().to_string(), "extra".into()]).is_err());
        assert!(parse_scan_helper(&["--disk-usage-scan".into(), "--walk".into(), nested.display().to_string(), "extra".into()]).is_err());
        assert!(parse_scan_helper(&["--disk-usage-scan".into(), file.display().to_string()]).is_err());
        assert!(parse_scan_helper(&["--disk-usage-scan".into(), "--walk".into(), file.display().to_string()]).is_err());
        assert!(parse_scan_helper(&["--disk-usage-scan".into(), "relative".into()]).is_err());
        assert!(parse_scan_helper(&["--disk-usage-scan".into(), "C:".into()]).is_err());
        assert!(parse_scan_helper(&["--disk-usage-scan".into(), r"\not-absolute".into()]).is_err());
        assert!(parse_scan_helper(&["--disk-usage-scan".into(), "".into()]).is_err());
        assert!(parse_scan_helper(&["--disk-usage-scan".into(), "   ".into()]).is_err());
        let dotted = format!(r"{}\..\outside", nested.display());
        assert!(parse_scan_helper(&["--disk-usage-scan".into(), dotted]).is_err());
        let missing = base.join("no-such-dir");
        assert!(parse_scan_helper(&["--disk-usage-scan".into(), missing.display().to_string()]).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// `root\file.bin` (100) has two extra names: `file-link.bin` beside it and
    /// `sub\file-again.bin`. `sub\other.bin` (40) is a different file.
    /// MFT is off. Expected: files=2, folders=2 (root + sub), bytes=140.
    /// The extra names are omitted. 100 and 40 still add.
    #[test]
    fn hard_links_are_counted_once_on_the_walk() {
        let base = temp("hardlink");
        let root = base.join("root");
        let sub = root.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let file = root.join("file.bin");
        std::fs::write(&file, vec![1u8; 100]).unwrap();
        let same = root.join("file-link.bin");
        let again = sub.join("file-again.bin");
        unsafe {
            use windows::Win32::Storage::FileSystem::CreateHardLinkW;
            CreateHardLinkW(&HSTRING::from(same.as_os_str()), &HSTRING::from(file.as_os_str()), None).unwrap();
            CreateHardLinkW(&HSTRING::from(again.as_os_str()), &HSTRING::from(file.as_os_str()), None).unwrap();
        }
        std::fs::write(sub.join("other.bin"), vec![2u8; 40]).unwrap();
        let cancel = AtomicBool::new(false);
        let out = walk(&root, &cancel);
        assert_eq!(
            (out.files, out.folders, out.bytes, out.used_mft, out.partial),
            (2, 2, 140, false, false),
            "hard links must count once; tree={:?}",
            out.root
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
