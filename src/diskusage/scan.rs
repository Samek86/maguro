//! Parallel directory walk for the disk-usage window.
//!
//! `FindFirstFileExW` with `FindExInfoBasic` and `FIND_FIRST_EX_LARGE_FETCH` lists each
//! directory. The pool is IO-bound: [`worker_count`] is the machine's parallelism, capped
//! at [`WORKER_CAP`] (8) so a wide tree does not open thousands of searches at once.
//! Reparse points are not entered. Cloud placeholders are not hydrated: their own logical
//! size is counted and their contents are not enumerated. Logical size is `nFileSize`.
//! The walk never joins `..` and refuses a child that would leave the scan root.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Storage::FileSystem::{
    FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_ATTRIBUTE_UNPINNED, FIND_FIRST_EX_LARGE_FETCH, WIN32_FIND_DATAW,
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
    let live = Mutex::new(Live::new(&leaf(root)));
    let used_mft = AtomicBool::new(false);
    fill(&live, root, cancel, allow_mft, workers.max(1), on_dir, &used_mft);
    let g = live.lock().unwrap_or_else(|e| e.into_inner());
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
pub(crate) fn fill(live: &Mutex<Live>, root: &Path, cancel: &AtomicBool, allow_mft: bool, workers: usize, on_dir: &(dyn Fn(&Path) + Sync), used_mft: &AtomicBool) {
    if cancel.load(Ordering::Relaxed) {
        return;
    }
    if allow_mft {
        match super::mft::try_scan(root, cancel) {
            super::mft::MftScan::Done(tree) => {
                let mut g = live.lock().unwrap_or_else(|e| e.into_inner());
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
    let workers = workers.clamp(1, WORKER_CAP);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| worker(&queue, &cv, live, root, cancel, on_dir));
        }
    });
}

struct Queue {
    jobs: VecDeque<(u32, PathBuf)>,
    inflight: usize,
    stop: bool,
}

fn worker(queue: &Mutex<Queue>, cv: &Condvar, live: &Mutex<Live>, root: &Path, cancel: &AtomicBool, on_dir: &(dyn Fn(&Path) + Sync)) {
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
            commit(live, queue, root, cancel, job.0, &job.1, listed);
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
}

fn commit(live: &Mutex<Live>, queue: &Mutex<Queue>, root: &Path, cancel: &AtomicBool, parent: u32, dir: &Path, listed: Listed) {
    if listed.error {
        let mut g = live.lock().unwrap_or_else(|e| e.into_inner());
        g.mark_unreadable(parent);
    }
    let mut jobs = Vec::new();
    {
        let mut g = live.lock().unwrap_or_else(|e| e.into_inner());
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
            } else {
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

fn list_dir(dir: &Path) -> Listed {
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
}
