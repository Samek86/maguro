//! Robocopy copy/move with Maguro's own progress and conflict window.
//!
//! Local-to-local stays on IFileOperation unless the user picks Fast paste.
//! The argument builder never emits `/MIR`, `/PURGE`, `/MOV`, or `/MOVE`.
//! A move is a copy followed by deleting the sources only after every step succeeds.
//! A single top-level file of `LARGE_FILE_BYTES` or more goes through `CopyFileExW` so its bytes show while it copies.

use std::collections::HashSet;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::Win32::Storage::FileSystem::{CopyFileExW, COPYFILE_FLAGS, COPYPROGRESSROUTINE_PROGRESS, LPPROGRESS_ROUTINE_CALLBACK_REASON, PROGRESS_CANCEL, PROGRESS_CONTINUE};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Controls::{TTF_ABSOLUTE, TTF_TRACK, TTM_TRACKACTIVATE, TTM_TRACKPOSITION};
use windows::Win32::UI::HiDpi::GetDpiForWindow;

use crate::imports::*;
use crate::i18n::*;

const CREATE_NO_WINDOW: u32 = 0x08000000;
/// Pre-scan yields the progress window this often so a large tree can paint and cancel.
const SCAN_PUMP_EVERY: u32 = 32;
const DONE_MIN_VISIBLE: Duration = Duration::from_millis(500);
const DONE_LINGER: Duration = Duration::from_secs(3);
const NOTE_HOLD: Duration = Duration::from_secs(5);
/// A single file this large is copied with `CopyFileExW` so its bytes show while it copies.
/// Smaller files and folder trees stay on `robocopy /MT:8`.
const LARGE_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// A large-file copy repaints the progress window at most this often (plus at file start and end).
const LIVE_PAINT_EVERY: Duration = Duration::from_millis(500);
/// Win32 `ERROR_REQUEST_ABORTED`, returned by `CopyFileExW` after the progress routine cancels.
const ERROR_REQUEST_ABORTED: u32 = 1235;

fn is_large_file(size: u64) -> bool {
    size >= LARGE_FILE_BYTES
}

/// Throttle for the large-file loop: paint again only after `LIVE_PAINT_EVERY`.
fn live_paint_due(since_last: Duration) -> bool {
    since_last >= LIVE_PAINT_EVERY
}

/// Bytes to show: finished files plus the in-flight part of the current file, capped at its size.
fn live_bytes(done: u64, in_flight: u64, size: u64) -> u64 {
    done.saturating_add(in_flight.min(size))
}

/// The finished window stays at least `DONE_MIN_VISIBLE` from open, then until a click or `DONE_LINGER`.
fn done_should_close(open_for: Duration, done_for: Duration, clicked: bool) -> bool {
    if open_for < DONE_MIN_VISIBLE {
        return false;
    }
    clicked || done_for >= DONE_LINGER
}

/// Flash and beep when some other process is in front. A zero pid means nothing is in front.
fn should_alert(foreground_pid: u32, our_pid: u32) -> bool {
    foreground_pid != our_pid
}

fn progress_title_key(mv: bool, done: bool) -> Key {
    match (mv, done) {
        (false, false) => Key::FastCopy,
        (true, false) => Key::FastMove,
        (false, true) => Key::FastCopyComplete,
        (true, true) => Key::FastMoveComplete,
    }
}

fn progress_action_key(done: bool) -> Key {
    if done { Key::Close } else { Key::Cancel }
}

fn finished_note(mv: bool, files: u64, bytes: u64) -> String {
    let key = if mv { Key::FastMoveFinishedNote } else { Key::FastCopyFinishedNote };
    tf(key, &[("n", &files.to_string()), ("size", &format_bytes(bytes))])
}

/// Fast paste always. Otherwise only when the setting is on and a path is on the network.
pub(crate) fn decide_fast(force: bool, setting: bool, network: bool) -> bool {
    force || (setting && network)
}

/// UNC, a live rclone mount, or a caller-supplied drive type (`Some(4)` is `DRIVE_REMOTE`).
/// A UNC path does not use the drive type.
pub(crate) fn classify_network(path: &str, drive_type: Option<u32>) -> bool {
    classify_network_roots(path, drive_type, &crate::remote::mount_roots())
}

/// Same rule as [`classify_network`], with mount roots supplied by the caller so a test can cover a drive letter that is not `DRIVE_REMOTE`.
pub(crate) fn classify_network_roots(path: &str, drive_type: Option<u32>, roots: &[String]) -> bool {
    if crate::remote::covered_by_mount(path, roots) {
        return true;
    }
    let unc = crate::unc_path(path);
    crate::share_kind(unc, if unc { None } else { drive_type })
}

pub(crate) fn network_transfer(srcs: &[String], dst: &str) -> bool {
    path_network(dst) || srcs.iter().any(|s| path_network(s))
}

fn path_network(path: &str) -> bool {
    unsafe { crate::share_path(path) }
}

/// `robocopy` arguments for one step. `tree` adds `/E`. File steps pass names and omit `/E`.
pub(crate) fn robocopy_args(src: &str, dst: &str, files: &[String], tree: bool, log_name: &str) -> Vec<String> {
    let mut args = vec![clean_dir(src), clean_dir(dst)];
    if !tree {
        args.extend(files.iter().cloned());
    }
    if tree {
        args.push("/E".into());
    }
    args.extend(["/MT:8".into(), "/R:1".into(), "/W:1".into(), "/NP".into(), "/BYTES".into(), "/NDL".into(), "/FP".into(), "/IS".into()]);
    // The log name is a file in the process's working directory, so a spaced temp path is not an argument.
    args.push(format!("/UNILOG:{log_name}"));
    args
}

pub(crate) fn args_forbidden(args: &[String]) -> bool {
    args.iter().any(|a| {
        let flag = a.split(':').next().unwrap_or(a).to_ascii_uppercase();
        matches!(flag.as_str(), "/MIR" | "/PURGE" | "/MOV" | "/MOVE")
    })
}

pub(crate) fn exit_ok(code: i32) -> bool {
    (0..8).contains(&code)
}

/// Windows "Name - Copy" / "Name - Copy (2)" with the last extension kept.
pub(crate) fn copy_name(name: &str, n: u32) -> String {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.contains('\\') && !e.contains('/') => (s, e),
        _ => (name, ""),
    };
    let tag = if n <= 1 { " - Copy".to_string() } else { format!(" - Copy ({n})") };
    if ext.is_empty() {
        format!("{stem}{tag}")
    } else {
        format!("{stem}{tag}.{ext}")
    }
}

/// A file line from a robocopy `/UNILOG`. Header lines have no tab, so they are ignored.
pub(crate) fn parse_log_line(line: &str) -> Option<(String, u64)> {
    if !line.contains('\t') {
        return None;
    }
    let parts: Vec<&str> = line.split('\t').map(str::trim).filter(|s| !s.is_empty()).collect();
    let path = parts.last().copied().filter(|s| s.contains('\\') || s.contains('/'))?;
    let bytes = parts.iter().rev().skip(1).find_map(|s| s.replace(',', "").parse::<u64>().ok()).unwrap_or(0);
    Some((path.to_string(), bytes))
}

pub(crate) fn parse_error_line(line: &str) -> Option<String> {
    let u = line.to_ascii_uppercase();
    if u.contains(" ERROR ") || u.trim_start().starts_with("ERROR ") {
        let t = line.trim();
        (!t.is_empty()).then(|| t.to_string())
    } else {
        None
    }
}

pub(crate) struct FastJob {
    pub(crate) owner: isize,
    pub(crate) accent: u32,
    /// App UI faces, copied on the UI thread. Realized on this worker.
    pub(crate) snap: crate::DialogSnap,
    pub(crate) srcs: Vec<String>,
    pub(crate) dst: String,
    pub(crate) rename: bool,
    pub(crate) mv: bool,
    /// Held for the transfer. Dropped before the completion linger so the status line can leave "copying".
    pub(crate) busy: crate::Busy,
}

fn note_fast_created(items: &[Item], copied: &[(String, bool)]) {
    if copied.is_empty() {
        return;
    }
    let made: Vec<String> = items
        .iter()
        .filter(|item| !item.skip && copied.iter().any(|(path, _)| path.eq_ignore_ascii_case(&item.src)))
        .map(|item| item.dest.clone())
        .collect();
    crate::pane::native::clip::note_created(&made);
}

pub(crate) fn run_fast(job: FastJob) {
    let Some(exe) = robocopy_exe() else {
        complain(job.owner, &tr(Key::RobocopyWasNotFound).to_string());
        return;
    };
    // Kept alive until this function returns, which is after the window closes.
    let fonts = unsafe { crate::realize_dialog_fonts(&job.snap) };
    crate::bind_dialog_fonts(&fonts);
    let mut ui = Progress::open(&job);
    ui.set_scan();
    ui.pump();
    let mut items = plan_items(&job, &mut ui);
    if ui.cancelled() {
        ui.show_cancelled();
        return;
    }
    if !resolve_conflicts(&mut ui, &mut items) {
        ui.show_cancelled();
        return;
    }
    let steps = build_steps(&items);
    let (files, bytes) = tally(&steps, &mut ui);
    ui.set_totals(files, bytes);
    if ui.cancelled() {
        ui.show_cancelled();
        return;
    }
    let dir = match work_dir() {
        Some(d) => d,
        None => {
            ui.close();
            complain(job.owner, &tr(Key::CopyingFailed).to_string());
            return;
        }
    };
    let mut errors = Vec::new();
    let mut copied: Vec<(String, bool)> = Vec::new();
    let mut failed = false;
    for step in &steps {
        if ui.cancelled() {
            break;
        }
        let before = errors.len();
        match run_step(&exe, &dir, step, &mut ui, &mut errors) {
            // Robocopy can exit 0 after `ERROR 5 ... Accessing Destination Directory`: nothing
            // was copied, so the sources are not done (and a move must not delete them).
            StepEnd::Ok if denied_since(&errors, before) => {
                failed = true;
                break;
            }
            StepEnd::Ok => copied.extend(step.sources()),
            StepEnd::Cancel => break,
            StepEnd::Fail(code) => {
                failed = true;
                if errors.is_empty() {
                    errors.push(format!("robocopy {code}"));
                }
                break;
            }
        }
    }
    let cancelled = ui.cancelled();
    if job.mv && !cancelled && !failed {
        for (path, is_dir) in &copied {
            if let Err(code) = delete_source(path, *is_dir) {
                failed = true;
                let sharing = code == 32 || code == 33;
                // Access denied keeps its code so the elevated fallback below can see it.
                let denied = code == 5;
                if sharing || denied || errors.len() < 40 {
                    if sharing || denied {
                        errors.push(format!("ERROR {code} (0x{code:08X}) {path}"));
                    } else {
                        errors.push(path.clone());
                    }
                }
            }
        }
    }
    note_fast_created(&items, &copied);
    let _ = std::fs::remove_dir_all(&dir);
    if !copied.is_empty() || failed {
        notify_dir(&job.dst);
        if job.mv {
            for src in &job.srcs {
                notify_dir(&parent_dir(src));
            }
        }
    }
    if cancelled {
        ui.show_cancelled();
        return;
    }
    if failed || !errors.is_empty() {
        ui.close();
        if errors.iter().any(|line| super::inuse::text_is_in_use(line)) {
            let paths = fast_locked_paths(&job, &errors);
            let retry = unsafe {
                super::inuse::ask_retry(
                    HWND(job.owner as *mut _),
                    if job.mv { super::inuse::OpKind::Move } else { super::inuse::OpKind::Copy },
                    &paths,
                )
            };
            if retry {
                run_fast(job);
            }
            return;
        }
        if elevate_after(&errors) {
            elevated_fallback(&job, &items, &copied);
            return;
        }
        let list = clip_list(&errors, 12);
        let text = tf(Key::NotCopied, &[("list", &list)]);
        complain(job.owner, &text);
        return;
    }
    if job.mv {
        let done: HashSet<&str> = copied.iter().map(|(path, _)| path.as_str()).collect();
        let pairs: Vec<(String, String)> = items.iter().filter(|item| !item.skip && done.contains(item.src.as_str())).map(|item| (item.src.clone(), item.dest.clone())).collect();
        crate::marks::follow::on_fast_moves(&pairs);
    }
    drop(job.busy);
    ui.show_done();
}

/// Robocopy or `CopyFileExW` said access denied, as a protected folder such as `C:\` does.
/// A held file is handled before this, by Maguro's in-use box.
fn elevate_after(errors: &[String]) -> bool {
    errors.iter().any(|line| super::inuse::text_is_access_denied(line)) && !errors.iter().any(|line| super::inuse::text_is_in_use(line))
}

/// A step added an access-denied line after `before`.
fn denied_since(errors: &[String], before: usize) -> bool {
    errors.iter().skip(before).any(|line| super::inuse::text_is_access_denied(line))
}

/// The items Fast copy did not finish: not skipped, not already copied. Each keeps the
/// destination name the conflict window chose.
fn unfinished(items: &[Item], copied: &[(String, bool)]) -> Vec<(String, String)> {
    items
        .iter()
        .filter(|item| !item.skip && !copied.iter().any(|(path, _)| same_path(path, &item.src)))
        .map(|item| (item.src.clone(), file_name(&item.dest).to_string()))
        .collect()
}

/// Fast copy runs unelevated, so a protected folder fails with access denied. Finish the
/// rest through `IFileOperation` with the Windows administrator prompt, as Explorer does.
/// A move then removes the sources Fast copy already copied, elevated if it has to.
fn elevated_fallback(job: &FastJob, items: &[Item], copied: &[(String, bool)]) {
    let owner = HWND(job.owner as *mut _);
    let rest = unfinished(items, copied);
    let mut result = if rest.is_empty() { Ok(()) } else { unsafe { super::fileop::elevated_transfer(&rest, &job.dst, job.mv, owner) } };
    if result.is_ok() && job.mv {
        let stuck: Vec<String> = copied
            .iter()
            .filter(|(path, _)| Path::new(path).exists())
            .filter(|(path, is_dir)| delete_source(path, *is_dir).is_err())
            .map(|(path, _)| path.clone())
            .collect();
        if !stuck.is_empty() {
            result = unsafe { super::fileop::elevated_remove(&stuck, owner) };
        }
    }
    notify_dir(&job.dst);
    if job.mv {
        for src in &job.srcs {
            notify_dir(&parent_dir(src));
        }
    }
    if let Err(e) = result {
        if !super::inuse::is_cancel(&e) {
            let list = e.message().to_string();
            complain(job.owner, &tf(Key::NotCopied, &[("list", &list)]));
        }
    }
}

/// Sources, the destination folder, and each destination file. Robocopy lines may name the path too.
fn fast_locked_paths(job: &FastJob, errors: &[String]) -> Vec<String> {
    let mut out = job.srcs.clone();
    if !job.dst.is_empty() {
        out.push(job.dst.clone());
    }
    for src in &job.srcs {
        let Some(name) = Path::new(src).file_name() else { continue };
        let name = name.to_string_lossy();
        if name.is_empty() {
            continue;
        }
        let folder = job.dst.trim_end_matches(['\\', '/']);
        out.push(format!("{folder}\\{name}"));
    }
    for line in errors {
        if let Some(idx) = line.find(":\\") {
            let start = idx.saturating_sub(1);
            let path = line[start..].trim().trim_matches('"').to_string();
            if path.len() > 3 {
                out.push(path);
            }
        } else if line.starts_with(r"\\") {
            out.push(line.trim().to_string());
        }
    }
    out
}

fn notify_dir(path: &str) {
    if path.is_empty() {
        return;
    }
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        SHChangeNotify(SHCNE_UPDATEDIR, SHCNF_PATHW, Some(wide.as_ptr() as _), None);
    }
}

fn robocopy_exe() -> Option<std::path::PathBuf> {
    let mut buf = [0u16; 320];
    let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    if n == 0 || n >= buf.len() {
        return None;
    }
    let dir = String::from_utf16_lossy(&buf[..n]);
    let path = Path::new(&dir).join("robocopy.exe");
    path.is_file().then_some(path)
}

fn work_dir() -> Option<std::path::PathBuf> {
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("maguro-fast-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

fn complain(owner: isize, text: &str) {
    let owner = HWND(owner as *mut _);
    unsafe {
        let _ = MessageBoxW(Some(owner), &HSTRING::from(text), w!("Maguro"), MB_ICONWARNING);
    }
}

fn clip_list(errors: &[String], n: usize) -> String {
    let mut lines: Vec<&str> = errors.iter().take(n).map(String::as_str).collect();
    if errors.len() > n {
        lines.push("…");
    }
    lines.join("\n")
}

#[derive(Clone)]
struct Item {
    src: String,
    dest: String,
    is_dir: bool,
    /// File length from planning; 0 for folders.
    size: u64,
    skip: bool,
}

fn plan_items(job: &FastJob, ui: &mut Progress) -> Vec<Item> {
    let mut taken = HashSet::new();
    let mut out = Vec::new();
    let mut seen = 0u32;
    for src in &job.srcs {
        if !scan_tick(ui, &mut seen) {
            break;
        }
        let name = file_name(src);
        if name.is_empty() {
            continue;
        }
        let meta = std::fs::metadata(src).ok();
        let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
        let size = meta.as_ref().filter(|m| m.is_file()).map_or(0, |m| m.len());
        let dest_name = if job.rename { unique_name(&job.dst, name, &mut taken) } else { name.to_string() };
        if !job.rename {
            taken.insert(dest_name.to_lowercase());
        }
        let dest = join_path(&job.dst, &dest_name);
        out.push(Item { src: src.clone(), dest, is_dir, size, skip: false });
    }
    out
}

fn unique_name(dir: &str, name: &str, taken: &mut HashSet<String>) -> String {
    let mut n = 1u32;
    loop {
        let cand = copy_name(name, n);
        let key = cand.to_lowercase();
        let full = join_path(dir, &cand);
        if !taken.contains(&key) && !Path::new(&full).exists() {
            taken.insert(key);
            return cand;
        }
        n += 1;
        if n > 9999 {
            return cand;
        }
    }
}

fn resolve_conflicts(ui: &mut Progress, items: &mut [Item]) -> bool {
    let mut policy: Option<u8> = None;
    for item in items.iter_mut() {
        // Each exists() can block on a share, so cancel and paint run between them.
        ui.pump();
        if ui.cancelled() {
            return false;
        }
        if same_path(&item.src, &item.dest) || contains_path(&item.src, &item.dest) {
            item.skip = true;
            continue;
        }
        if !Path::new(&item.dest).exists() {
            continue;
        }
        let act = if let Some(p) = policy {
            p
        } else {
            let name = file_name(&item.dest).to_string();
            let ans = ui.ask(&name);
            if ans.is_none() {
                return false;
            }
            let (act, all) = ans.unwrap();
            if all {
                policy = Some(act);
            }
            act
        };
        match act {
            1 => {}
            2 => item.skip = true,
            _ => return false,
        }
    }
    true
}

enum Step {
    Files { from: String, to: String, names: Vec<String>, sources: Vec<String> },
    Tree { from: String, to: String, source: String },
    AsName { from: String, file: String, dest: String, source: String },
    /// One large top-level file copied straight to `dest` with `CopyFileExW`.
    Large { source: String, dest: String, size: u64 },
}

impl Step {
    fn sources(&self) -> Vec<(String, bool)> {
        match self {
            Step::Files { sources, .. } => sources.iter().cloned().map(|s| (s, false)).collect(),
            Step::Tree { source, .. } => vec![(source.clone(), true)],
            Step::AsName { source, .. } | Step::Large { source, .. } => vec![(source.clone(), false)],
        }
    }
}

fn build_steps(items: &[Item]) -> Vec<Step> {
    let mut steps = Vec::new();
    let mut batch: Option<Step> = None;
    let flush = |steps: &mut Vec<Step>, batch: &mut Option<Step>| {
        if let Some(step) = batch.take() {
            steps.push(step);
        }
    };
    for item in items.iter().filter(|i| !i.skip) {
        let src_name = file_name(&item.src).to_string();
        let dest_name = file_name(&item.dest).to_string();
        let to = parent_dir(&item.dest);
        if item.is_dir {
            flush(&mut steps, &mut batch);
            steps.push(Step::Tree { from: item.src.clone(), to: item.dest.clone(), source: item.src.clone() });
            continue;
        }
        if is_large_file(item.size) {
            flush(&mut steps, &mut batch);
            steps.push(Step::Large { source: item.src.clone(), dest: item.dest.clone(), size: item.size });
            continue;
        }
        if src_name != dest_name {
            flush(&mut steps, &mut batch);
            steps.push(Step::AsName { from: parent_dir(&item.src), file: src_name, dest: item.dest.clone(), source: item.src.clone() });
            continue;
        }
        let from = parent_dir(&item.src);
        let extend = match &batch {
            Some(Step::Files { from: f, to: t, names, .. }) => f == &from && t == &to && names.len() < 64 && joined_len(names) + src_name.len() < 24_000,
            _ => false,
        };
        if extend {
            if let Some(Step::Files { names, sources, .. }) = &mut batch {
                names.push(src_name);
                sources.push(item.src.clone());
            }
        } else {
            flush(&mut steps, &mut batch);
            batch = Some(Step::Files { from, to, names: vec![src_name], sources: vec![item.src.clone()] });
        }
    }
    flush(&mut steps, &mut batch);
    steps
}

fn joined_len(names: &[String]) -> usize {
    names.iter().map(String::len).sum::<usize>() + names.len()
}

fn tally(steps: &[Step], ui: &mut Progress) -> (u64, u64) {
    let mut files = 0u64;
    let mut bytes = 0u64;
    let mut seen = 0u32;
    for step in steps {
        if ui.cancelled() {
            break;
        }
        match step {
            Step::Files { sources, .. } => {
                for s in sources {
                    if !scan_tick(ui, &mut seen) {
                        return (files, bytes);
                    }
                    add_file(Path::new(s), &mut files, &mut bytes);
                }
            }
            Step::AsName { source, .. } | Step::Large { source, .. } => {
                if !scan_tick(ui, &mut seen) {
                    return (files, bytes);
                }
                add_file(Path::new(source), &mut files, &mut bytes);
            }
            Step::Tree { from, .. } => walk(Path::new(from), &mut files, &mut bytes, ui, &mut seen, 0),
        }
    }
    (files, bytes)
}

fn add_file(path: &Path, files: &mut u64, bytes: &mut u64) {
    if let Ok(m) = path.metadata() {
        if m.is_file() {
            *files += 1;
            *bytes += m.len();
        }
    }
}

fn walk(path: &Path, files: &mut u64, bytes: &mut u64, ui: &mut Progress, seen: &mut u32, depth: u32) {
    if ui.cancelled() || depth > 40 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(path) else { return };
    for ent in rd.flatten() {
        if !scan_tick(ui, seen) {
            return;
        }
        let p = ent.path();
        let Ok(ft) = ent.file_type() else { continue };
        if ft.is_dir() {
            walk(&p, files, bytes, ui, seen, depth + 1);
            if ui.cancelled() {
                return;
            }
        } else {
            add_file(&p, files, bytes);
        }
    }
}

fn scan_tick(ui: &mut Progress, seen: &mut u32) -> bool {
    *seen = seen.saturating_add(1);
    if *seen == 1 || *seen % SCAN_PUMP_EVERY == 0 {
        ui.pump();
    }
    !ui.cancelled()
}

enum StepEnd {
    Ok,
    Cancel,
    Fail(i32),
}

fn run_step(exe: &Path, dir: &Path, step: &Step, ui: &mut Progress, errors: &mut Vec<String>) -> StepEnd {
    match step {
        Step::Files { from, to, names, .. } => run_robocopy(exe, dir, from, to, names, false, ui, errors),
        Step::Tree { from, to, .. } => run_robocopy(exe, dir, from, to, &[], true, ui, errors),
        Step::Large { source, dest, size } => run_large(source, dest, *size, ui, errors),
        Step::AsName { from, file, dest, .. } => {
            let stage = dir.join("stage");
            let _ = std::fs::remove_dir_all(&stage);
            if std::fs::create_dir_all(&stage).is_err() {
                return StepEnd::Fail(16);
            }
            let end = run_robocopy(exe, dir, from, &stage.to_string_lossy(), &[file.clone()], false, ui, errors);
            if !matches!(end, StepEnd::Ok) {
                return end;
            }
            let staged = stage.join(file);
            if move_file(&staged, Path::new(dest)) {
                StepEnd::Ok
            } else {
                errors.push(dest.clone());
                StepEnd::Fail(16)
            }
        }
    }
}

fn move_file(from: &Path, to: &Path) -> bool {
    if let Some(parent) = to.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::rename(from, to).is_ok() {
        return true;
    }
    if std::fs::copy(from, to).is_ok() {
        let _ = std::fs::remove_file(from);
        return true;
    }
    false
}

fn delete_source(path: &str, is_dir: bool) -> std::result::Result<(), i32> {
    let result = if is_dir { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
    result.map_err(|e| e.raw_os_error().unwrap_or(0))
}

fn run_robocopy(exe: &Path, dir: &Path, src: &str, dst: &str, files: &[String], tree: bool, ui: &mut Progress, errors: &mut Vec<String>) -> StepEnd {
    let log_name = format!("step-{}.log", ui.step_no);
    ui.step_no += 1;
    let log_path = dir.join(&log_name);
    let _ = std::fs::remove_file(&log_path);
    let args = robocopy_args(src, dst, files, tree, &log_name);
    if args_forbidden(&args) {
        return StepEnd::Fail(16);
    }
    let mut child = match Command::new(exe)
        .args(&args)
        .current_dir(dir)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => return StepEnd::Fail(16),
    };
    let mut reader = LogRead::default();
    let mut pending: Option<(String, u64)> = None;
    loop {
        ui.pump();
        if ui.cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            return StepEnd::Cancel;
        }
        for line in reader.poll(&log_path) {
            if let Some(err) = parse_error_line(&line) {
                if errors.len() < 40 {
                    errors.push(err);
                }
                continue;
            }
            if let Some(hit) = parse_log_line(&line) {
                if let Some(prev) = pending.take() {
                    ui.add_done(prev.1);
                }
                ui.set_current(hit.0.clone());
                pending = Some(hit);
            }
        }
        ui.paint_if_due();
        match child.try_wait() {
            Ok(Some(status)) => {
                for line in reader.poll(&log_path) {
                    if let Some(err) = parse_error_line(&line) {
                        if errors.len() < 40 {
                            errors.push(err);
                        }
                    } else if let Some(hit) = parse_log_line(&line) {
                        if let Some(prev) = pending.take() {
                            ui.add_done(prev.1);
                        }
                        ui.set_current(hit.0.clone());
                        pending = Some(hit);
                    }
                }
                let code = status.code().unwrap_or(16);
                if ui.cancelled() {
                    return StepEnd::Cancel;
                }
                if exit_ok(code) {
                    if let Some(prev) = pending.take() {
                        ui.add_done(prev.1);
                    }
                    return StepEnd::Ok;
                }
                return StepEnd::Fail(code);
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(30)),
            Err(_) => return StepEnd::Fail(16),
        }
    }
}

/// Shared with the `CopyFileExW` progress routine. The routine only stores and reads atomics.
struct LiveCopy {
    transferred: AtomicU64,
    cancel: Arc<AtomicBool>,
}

unsafe extern "system" fn large_copy_progress(
    _total: i64,
    transferred: i64,
    _stream_size: i64,
    _stream_done: i64,
    _stream_no: u32,
    _reason: LPPROGRESS_ROUTINE_CALLBACK_REASON,
    _src: HANDLE,
    _dst: HANDLE,
    data: *const core::ffi::c_void,
) -> COPYPROGRESSROUTINE_PROGRESS {
    let live = unsafe { &*(data as *const LiveCopy) };
    live.transferred.store(transferred.max(0) as u64, Ordering::Relaxed);
    if live.cancel.load(Ordering::Relaxed) { PROGRESS_CANCEL } else { PROGRESS_CONTINUE }
}

/// `\\?\` form for a long absolute path so `CopyFileExW` is not held to MAX_PATH.
fn long_path(path: &str) -> String {
    if path.len() < 248 || path.starts_with(r"\\?\") {
        return path.to_string();
    }
    if let Some(rest) = path.strip_prefix(r"\\") {
        return format!(r"\\?\UNC\{rest}");
    }
    if path.as_bytes().get(1) == Some(&b':') {
        return format!(r"\\?\{path}");
    }
    path.to_string()
}

/// Win32 error code from a `windows::core::Error` (HRESULT_FROM_WIN32 unwrapped).
fn win32_code(e: &windows::core::Error) -> u32 {
    let hr = e.code().0 as u32;
    if hr & 0xFFFF_0000 == 0x8007_0000 { hr & 0xFFFF } else { hr }
}

/// Copy one large file on a worker thread. This thread pumps, checks cancel, and repaints
/// every `LIVE_PAINT_EVERY`. A cancelled `CopyFileExW` removes its partial destination.
fn run_large(src: &str, dest: &str, size: u64, ui: &mut Progress, errors: &mut Vec<String>) -> StepEnd {
    ui.set_current(src.to_string());
    ui.set_in_flight(0);
    ui.refresh_text();
    ui.pump();
    if let Ok(m) = std::fs::metadata(dest) {
        // The user chose to overwrite; robocopy replaces a read-only target, so do the same.
        let mut perm = m.permissions();
        if m.is_file() && perm.readonly() {
            perm.set_readonly(false);
            let _ = std::fs::set_permissions(dest, perm);
        }
    }
    if let Some(parent) = Path::new(dest).parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let live = Arc::new(LiveCopy { transferred: AtomicU64::new(0), cancel: ui.cancel.clone() });
    let worker = {
        let live = live.clone();
        let from = long_path(src);
        let to = long_path(dest);
        std::thread::spawn(move || -> std::result::Result<(), u32> {
            let data = Arc::as_ptr(&live) as *const core::ffi::c_void;
            let result = unsafe { CopyFileExW(&HSTRING::from(from.as_str()), &HSTRING::from(to.as_str()), Some(large_copy_progress), Some(data), None, COPYFILE_FLAGS(0)) };
            result.map_err(|e| win32_code(&e))
        })
    };
    let mut last_paint = Instant::now();
    while !worker.is_finished() {
        ui.pump();
        if live_paint_due(last_paint.elapsed()) {
            ui.set_in_flight(live.transferred.load(Ordering::Relaxed).min(size));
            ui.refresh_text();
            last_paint = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    let result = worker.join().unwrap_or(Err(16));
    ui.set_in_flight(0);
    match result {
        Ok(()) if !ui.cancelled() => {
            ui.add_done(size);
            ui.refresh_text();
            ui.pump();
            StepEnd::Ok
        }
        Ok(()) => StepEnd::Ok,
        Err(_) if ui.cancelled() => {
            // CopyFileExW deletes a partial target after PROGRESS_CANCEL; make sure of it.
            if Path::new(dest).is_file() && std::fs::metadata(dest).map_or(false, |m| m.len() < size) {
                let _ = std::fs::remove_file(dest);
            }
            StepEnd::Cancel
        }
        Err(code) => {
            let code = if code == ERROR_REQUEST_ABORTED { 16 } else { code };
            if errors.len() < 40 {
                errors.push(format!("ERROR {code} (0x{code:08X}) Copying File {src}"));
            }
            StepEnd::Fail(code as i32)
        }
    }
}

#[derive(Default)]
struct LogRead {
    off: usize,
    partial: String,
}

impl LogRead {
    fn poll(&mut self, path: &Path) -> Vec<String> {
        let chunk = read_new(path, &mut self.off);
        if chunk.is_empty() {
            return Vec::new();
        }
        self.partial.push_str(&chunk);
        let mut lines = Vec::new();
        while let Some(i) = self.partial.find('\n') {
            let mut line: String = self.partial.drain(..=i).collect();
            if line.ends_with('\n') {
                line.pop();
            }
            if line.ends_with('\r') {
                line.pop();
            }
            lines.push(line);
        }
        lines
    }
}

fn read_new(path: &Path, off: &mut usize) -> String {
    let Ok(bytes) = std::fs::read(path) else { return String::new() };
    if bytes.len() < *off + 2 {
        return String::new();
    }
    let mut end = bytes.len();
    if (end - *off) % 2 == 1 {
        end -= 1;
    }
    let start = if *off == 0 && bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE { 2 } else { *off };
    if start >= end {
        return String::new();
    }
    let wide: Vec<u16> = bytes[start..end].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    *off = end;
    String::from_utf16_lossy(&wide)
}

fn clean_dir(path: &str) -> String {
    let t = path.trim().trim_end_matches(['\\', '/']);
    if t.len() == 2 && t.as_bytes().get(1) == Some(&b':') {
        format!("{t}\\")
    } else if t.is_empty() {
        path.to_string()
    } else {
        t.to_string()
    }
}

fn join_path(dir: &str, name: &str) -> String {
    let d = clean_dir(dir);
    if d.ends_with('\\') {
        format!("{d}{name}")
    } else {
        format!("{d}\\{name}")
    }
}

fn parent_dir(path: &str) -> String {
    let p = path.trim_end_matches(['\\', '/']);
    match p.rsplit_once(['\\', '/']) {
        Some((dir, _)) if dir.ends_with(':') => format!("{dir}\\"),
        Some((dir, _)) if !dir.is_empty() => dir.to_string(),
        _ => p.to_string(),
    }
}

fn file_name(path: &str) -> &str {
    path.trim_end_matches(['\\', '/']).rsplit(['\\', '/']).next().unwrap_or(path)
}

fn norm_path(path: &str) -> String {
    clean_dir(path).replace('/', "\\").to_lowercase()
}

fn same_path(a: &str, b: &str) -> bool {
    norm_path(a) == norm_path(b)
}

fn contains_path(root: &str, child: &str) -> bool {
    let r = norm_path(root);
    let c = norm_path(child);
    c == r || c.starts_with(&format!("{r}\\"))
}

fn format_bytes(n: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let n = n as f64;
    if n >= GB {
        format!("{:.1} GB", n / GB)
    } else if n >= MB {
        format!("{:.1} MB", n / MB)
    } else if n >= KB {
        format!("{:.1} KB", n / KB)
    } else {
        format!("{} B", n as u64)
    }
}

/// `{n} second` / `{m} minutes {s} seconds`, then wrapped by AboutTimeLeft.
fn remain_time(secs: u64) -> String {
    let secs = secs.max(1);
    let n = |k: u64| k.to_string();
    if secs < 60 {
        let key = if secs == 1 { Key::TimeSecond } else { Key::TimeSeconds };
        return tf(key, &[("n", &n(secs))]);
    }
    let mins = secs / 60;
    let rem = secs % 60;
    if rem == 0 {
        let key = if mins == 1 { Key::TimeMinute } else { Key::TimeMinutes };
        return tf(key, &[("n", &n(mins))]);
    }
    let key = match (mins == 1, rem == 1) {
        (true, true) => Key::TimeMinuteSecond,
        (true, false) => Key::TimeMinuteSeconds,
        (false, true) => Key::TimeMinutesSecond,
        (false, false) => Key::TimeMinutesSeconds,
    };
    tf(key, &[("m", &n(mins)), ("s", &n(rem))])
}

const ETA_MIN_BYTES: u64 = 256 * 1024;
const ETA_MIN_ELAPSED_MS: u128 = 1_000;
const ETA_MAX_SECS: u64 = 24 * 60 * 60;

/// Same-unit `(done, total)` for the ETA. Bytes only after a real slice has moved; otherwise file counts.
fn eta_basis(bytes_done: u64, bytes_total: u64, files_done: u64, files_total: u64) -> Option<(u64, u64)> {
    if bytes_eta_ready(bytes_done, bytes_total) {
        return Some((bytes_done, bytes_total));
    }
    if files_total > 0 && files_done > 0 && files_done < files_total {
        return Some((files_done, files_total));
    }
    None
}

fn bytes_eta_ready(done: u64, total: u64) -> bool {
    done > 0 && total > 0 && (done >= ETA_MIN_BYTES || done.saturating_mul(100) >= total)
}

fn eta_text(done: u64, total: u64, started: Instant) -> String {
    eta_from(done, total, started.elapsed().as_millis())
}

fn eta_from(done: u64, total: u64, elapsed_ms: u128) -> String {
    match eta_remain_secs(done, total, elapsed_ms) {
        Some(secs) => tf(Key::AboutTimeLeft, &[("time", &remain_time(secs))]),
        None => String::new(),
    }
}

/// Remaining seconds, or `None` when the rate is missing, too fresh, or longer than a day.
fn eta_remain_secs(done: u64, total: u64, elapsed_ms: u128) -> Option<u64> {
    if done == 0 || total <= done || elapsed_ms < ETA_MIN_ELAPSED_MS {
        return None;
    }
    let remain_ms = elapsed_ms.saturating_mul((total - done) as u128) / done as u128;
    let secs = u64::try_from(remain_ms / 1000).unwrap_or(u64::MAX).max(1);
    (secs <= ETA_MAX_SECS).then_some(secs)
}

/// Keep the head and tail of `text` and fold the middle into `…` until `measure` fits `width`.
fn middle_ellipsis(text: &str, width: i32, measure: impl Fn(&str) -> i32) -> String {
    if text.is_empty() || width <= 0 {
        return String::new();
    }
    if measure(text) <= width {
        return text.to_string();
    }
    if measure("…") > width {
        return String::new();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut best = "…".to_string();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo <= hi {
        let keep = (lo + hi) / 2;
        let left_n = keep / 2;
        let right_n = keep - left_n;
        if left_n + right_n >= chars.len() {
            if keep == 0 {
                break;
            }
            hi = keep - 1;
            continue;
        }
        let mut s = String::new();
        s.extend(chars.iter().take(left_n));
        s.push('…');
        s.extend(chars.iter().skip(chars.len() - right_n));
        if measure(&s) <= width {
            best = s;
            lo = keep + 1;
        } else if keep == 0 {
            break;
        } else {
            hi = keep - 1;
        }
    }
    best
}

/// DIP layout. Cancel shares the ETA row, so the window ends one pad under that row.
struct ProgGeom {
    w: i32,
    h: i32,
    pad: i32,
    title_y: i32,
    stats_y: i32,
    bar_y: i32,
    file_y: i32,
    row_y: i32,
    line: i32,
    bar_h: i32,
    btn_w: i32,
    btn_h: i32,
}

fn progress_geom(dpi: i32) -> ProgGeom {
    let pad = crate::px(dpi, crate::PAD_BODY_X);
    let gap = crate::px(dpi, crate::SPACE_8);
    let line = crate::px(dpi, 16);
    let bar_h = crate::px(dpi, crate::SPACE_8);
    let btn_w = crate::px(dpi, 96);
    let btn_h = crate::px(dpi, crate::BTN_H_FOOTER);
    let title_y = pad;
    let stats_y = title_y + line + gap;
    let bar_y = stats_y + line + gap;
    let file_y = bar_y + bar_h + gap;
    let row_y = file_y + line + gap;
    let h = row_y + btn_h + pad;
    ProgGeom { w: crate::px(dpi, 480), h, pad, title_y, stats_y, bar_y, file_y, row_y, line, bar_h, btn_w, btn_h }
}

struct Progress {
    hwnd: HWND,
    owner: HWND,
    cancel: Arc<AtomicBool>,
    finish: Arc<AtomicBool>,
    mv: bool,
    opened: Instant,
    force_full: bool,
    files_done: u64,
    files_total: u64,
    bytes_done: u64,
    /// Bytes of the large file now copying; not yet in `bytes_done`.
    in_flight: u64,
    bytes_total: u64,
    current: String,
    started: Instant,
    step_no: u32,
    dirty: bool,
}

impl Progress {
    fn open(job: &FastJob) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let finish = Arc::new(AtomicBool::new(false));
        let owner = HWND(job.owner as *mut _);
        let hwnd = open_progress(owner, job.accent, job.mv, cancel.clone(), finish.clone());
        let now = Instant::now();
        Self {
            hwnd,
            owner,
            cancel,
            finish,
            mv: job.mv,
            opened: now,
            force_full: false,
            files_done: 0,
            files_total: 0,
            bytes_done: 0,
            in_flight: 0,
            bytes_total: 0,
            current: String::new(),
            started: now,
            step_no: 0,
            dirty: true,
        }
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn pump(&mut self) {
        pump_messages();
        self.dirty = true;
    }

    fn set_scan(&mut self) {
        if let Some(v) = view(self.hwnd) {
            unsafe {
                (*v).stats = tr(Key::Scanning).to_string();
                (*v).frac = 0.0;
            }
        }
        self.invalidate();
    }

    fn set_totals(&mut self, files: u64, bytes: u64) {
        self.files_total = files;
        self.bytes_total = bytes;
        self.started = Instant::now();
        self.refresh_text();
    }

    fn add_done(&mut self, bytes: u64) {
        self.files_done += 1;
        self.bytes_done += bytes;
        self.dirty = true;
    }

    fn set_in_flight(&mut self, bytes: u64) {
        self.in_flight = bytes;
        self.dirty = true;
    }

    fn shown_bytes(&self) -> u64 {
        live_bytes(self.bytes_done, self.in_flight, self.bytes_total.saturating_sub(self.bytes_done))
    }

    fn set_current(&mut self, path: String) {
        self.current = path;
        self.dirty = true;
    }

    fn paint_if_due(&mut self) {
        if self.dirty {
            self.refresh_text();
            self.dirty = false;
        }
        self.pump();
    }

    fn refresh_text(&mut self) {
        let Some(v) = view(self.hwnd) else { return };
        let bytes_done = self.shown_bytes();
        let frac = if self.force_full {
            1.0
        } else if self.bytes_total > 0 {
            (bytes_done as f32 / self.bytes_total as f32).clamp(0.0, 1.0)
        } else if self.files_total > 0 {
            (self.files_done as f32 / self.files_total as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let stats = tf(
            Key::DoneTotalFiles,
            &[
                ("done", &self.files_done.to_string()),
                ("total", &self.files_total.to_string()),
                ("bdone", &format_bytes(bytes_done)),
                ("btotal", &format_bytes(self.bytes_total)),
            ],
        );
        let eta = if self.force_full {
            String::new()
        } else {
            match eta_basis(bytes_done, self.bytes_total, self.files_done, self.files_total) {
                Some((done, total)) => eta_text(done, total, self.started),
                None => String::new(),
            }
        };
        unsafe {
            (*v).stats = stats;
            (*v).current = self.current.clone();
            (*v).eta = eta;
            (*v).frac = frac;
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn invalidate(&self) {
        unsafe {
            if !self.hwnd.0.is_null() {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    fn ask(&mut self, name: &str) -> Option<(u8, bool)> {
        self.pump();
        let choice = Arc::new(AtomicU8::new(0));
        let all = Arc::new(AtomicBool::new(false));
        let hwnd = open_ask(self.owner, self.hwnd, name, choice.clone(), all.clone());
        if hwnd.0.is_null() {
            return None;
        }
        unsafe { let _ = EnableWindow(self.hwnd, false); }
        while unsafe { IsWindow(Some(hwnd)).as_bool() } {
            pump_messages();
            if self.cancelled() {
                unsafe { let _ = DestroyWindow(hwnd); }
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
        unsafe { let _ = EnableWindow(self.hwnd, true); }
        let act = choice.load(Ordering::Relaxed);
        if act == 0 || self.cancelled() {
            None
        } else {
            Some((act, all.load(Ordering::Relaxed)))
        }
    }

    fn show_cancelled(&mut self) {
        if let Some(v) = view(self.hwnd) {
            unsafe {
                (*v).title = tr(Key::FastCopyWasCancelled).to_string();
                (*v).stats = tr(Key::Cancelled).to_string();
                let _ = SetWindowTextW(self.hwnd, &HSTRING::from(&(*v).title));
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
        let start = Instant::now();
        while start.elapsed() < std::time::Duration::from_millis(700) {
            pump_messages();
            std::thread::sleep(std::time::Duration::from_millis(16));
            if self.hwnd.0.is_null() || unsafe { !IsWindow(Some(self.hwnd)).as_bool() } {
                return;
            }
        }
        self.close();
    }

    fn show_done(&mut self) {
        self.force_full = true;
        self.current.clear();
        let title = tr(progress_title_key(self.mv, true)).to_string();
        if let Some(v) = view(self.hwnd) {
            unsafe {
                (*v).done = true;
                (*v).title = title.clone();
                let _ = SetWindowTextW(self.hwnd, &HSTRING::from(&title));
            }
        }
        self.refresh_text();
        if !self.hwnd.0.is_null() {
            raise(self.hwnd);
            pump_messages();
        }
        alert_owner(self.owner);
        queue_finished_note(self.owner, finished_note(self.mv, self.files_done, self.bytes_done));
        let shown = Instant::now();
        loop {
            if self.hwnd.0.is_null() || unsafe { !IsWindow(Some(self.hwnd)).as_bool() } {
                break;
            }
            pump_messages();
            let clicked = self.finish.load(Ordering::Relaxed);
            if done_should_close(self.opened.elapsed(), shown.elapsed(), clicked) {
                break;
            }
            std::thread::sleep(Duration::from_millis(16));
        }
        self.close();
    }

    fn close(&mut self) {
        unsafe {
            if !self.hwnd.0.is_null() && IsWindow(Some(self.hwnd)).as_bool() {
                let _ = DestroyWindow(self.hwnd);
            }
        }
        self.hwnd = HWND::default();
        pump_messages();
    }
}

struct View {
    hwnd: HWND,
    dpi: i32,
    accent: u32,
    title: String,
    stats: String,
    current: String,
    eta: String,
    frac: f32,
    cancel_rect: RECT,
    file_rect: RECT,
    hot: bool,
    down: bool,
    tip: HWND,
    tip_on: bool,
    cancel: Arc<AtomicBool>,
    finish: Arc<AtomicBool>,
    done: bool,
}

fn view(hwnd: HWND) -> Option<*mut View> {
    if hwnd.0.is_null() {
        return None;
    }
    let p = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut View;
    if p.is_null() {
        None
    } else {
        Some(p)
    }
}

fn open_progress(owner: HWND, accent: u32, mv: bool, cancel: Arc<AtomicBool>, finish: Arc<AtomicBool>) -> HWND {
    ensure_class(w!("MaguroFastCopy"), Some(progress_proc));
    let dpi = dpi_of(owner);
    let geom = progress_geom(dpi);
    let (w, h) = (geom.w, geom.h);
    let (x, y) = center_on(owner, w, h);
    let title = tr(progress_title_key(mv, false));
    let view = Box::new(View {
        hwnd: HWND::default(),
        dpi,
        accent,
        title: title.to_string(),
        stats: String::new(),
        current: String::new(),
        eta: String::new(),
        frac: 0.0,
        cancel_rect: RECT::default(),
        file_rect: RECT::default(),
        hot: false,
        down: false,
        tip: HWND::default(),
        tip_on: false,
        cancel,
        finish,
        done: false,
    });
    let ptr = Box::into_raw(view);
    // No owner yet: an owner passed to CreateWindowEx suppresses the taskbar button.
    // WS_EX_APPWINDOW puts the button on the taskbar and in Alt+Tab. The owner is applied next.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_APPWINDOW,
            w!("MaguroFastCopy"),
            &HSTRING::from(title),
            WS_POPUP | WS_CLIPCHILDREN | WS_VISIBLE,
            x,
            y,
            w,
            h,
            None,
            None,
            None,
            None,
        )
    };
    let Ok(hwnd) = hwnd else {
        drop(unsafe { Box::from_raw(ptr) });
        return HWND::default();
    };
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);
        (*ptr).hwnd = hwnd;
        (*ptr).tip = make_tip(hwnd);
        style_fast_window(hwnd);
        bind_owner(hwnd, owner);
        raise(hwnd);
    }
    hwnd
}

struct AskView {
    dpi: i32,
    name: String,
    all: bool,
    hot: i32,
    down: i32,
    rects: [RECT; 4],
    name_rect: RECT,
    choice: Arc<AtomicU8>,
    all_flag: Arc<AtomicBool>,
    tip: HWND,
    tip_on: bool,
}

fn open_ask(owner: HWND, center: HWND, name: &str, choice: Arc<AtomicU8>, all_flag: Arc<AtomicBool>) -> HWND {
    ensure_class(w!("MaguroFastAsk"), Some(ask_proc));
    let anchor = if center.0.is_null() { owner } else { center };
    let dpi = dpi_of(anchor);
    let (w, h) = (crate::px(dpi, 480), crate::px(dpi, 176));
    let (x, y) = center_on(anchor, w, h);
    let view = Box::new(AskView {
        dpi,
        name: name.to_string(),
        all: false,
        hot: -1,
        down: -1,
        rects: [RECT::default(); 4],
        name_rect: RECT::default(),
        choice,
        all_flag,
        tip: HWND::default(),
        tip_on: false,
    });
    let ptr = Box::into_raw(view);
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("MaguroFastAsk"),
            w!("Maguro"),
            WS_POPUP | WS_CLIPCHILDREN | WS_VISIBLE,
            x,
            y,
            w,
            h,
            owner_arg(owner),
            None,
            None,
            None,
        )
    };
    let Ok(hwnd) = hwnd else {
        drop(unsafe { Box::from_raw(ptr) });
        return HWND::default();
    };
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);
        (*ptr).tip = make_tip(hwnd);
        style_fast_window(hwnd);
        raise(hwnd);
    }
    hwnd
}

fn ensure_class(name: PCWSTR, proc: WNDPROC) {
    unsafe {
        let Ok(m) = GetModuleHandleW(None) else { return };
        let hinst: HINSTANCE = m.into();
        let mut existing = WNDCLASSW::default();
        if GetClassInfoW(Some(hinst), name, &mut existing).is_ok() {
            return;
        }
        let arrow = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        let _ = RegisterClassW(&WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW | CS_DROPSHADOW,
            lpfnWndProc: proc,
            hInstance: hinst,
            hCursor: arrow,
            hIcon: LoadIconW(Some(hinst), PCWSTR(crate::ICON_GROUP_LIGHT as _)).unwrap_or_default(),
            lpszClassName: name,
            ..Default::default()
        });
    }
}

fn dpi_of(owner: HWND) -> i32 {
    let dpi = unsafe { GetDpiForWindow(owner) as i32 };
    if dpi > 0 { dpi } else { 96 }
}

fn center_on(owner: HWND, w: i32, h: i32) -> (i32, i32) {
    let mut r = RECT::default();
    unsafe {
        if GetWindowRect(owner, &mut r).is_ok() && r.right > r.left {
            return ((r.left + r.right - w) / 2, (r.top + r.bottom - h) / 2);
        }
    }
    (80, 80)
}

fn owner_arg(owner: HWND) -> Option<HWND> {
    if owner.0.is_null() { None } else { Some(owner) }
}

/// Owned by the main window so the popup stays above Maguro. Applied after creation so the taskbar button remains.
fn bind_owner(hwnd: HWND, owner: HWND) {
    if hwnd.0.is_null() || owner.0.is_null() {
        return;
    }
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, owner.0 as isize);
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, (ex | WS_EX_APPWINDOW.0) as isize);
        let _ = SetWindowPos(hwnd, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED);
    }
}

unsafe fn style_fast_window(hwnd: HWND) {
    // Caption colours follow the theme. The popup frame is last so its token border stays.
    crate::style_dialog_caption(hwnd);
    crate::style_popup_chrome(hwnd);
}

fn foreground_pid() -> u32 {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return 0;
        }
        let mut pid = 0u32;
        let _ = GetWindowThreadProcessId(fg, Some(&mut pid));
        pid
    }
}

fn alert_owner(owner: HWND) {
    if !should_alert(foreground_pid(), std::process::id()) {
        return;
    }
    unsafe {
        if !owner.0.is_null() {
            let info = FLASHWINFO {
                cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
                hwnd: owner,
                dwFlags: FLASHW_TRAY | FLASHW_TIMERNOFG,
                uCount: 0,
                dwTimeout: 0,
            };
            let _ = FlashWindowEx(&info);
        }
        let _ = MessageBeep(MB_OK);
    }
}

static FINISHED_NOTE: Mutex<Option<String>> = Mutex::new(None);

fn queue_finished_note(owner: HWND, text: String) {
    if owner.0.is_null() {
        return;
    }
    *FINISHED_NOTE.lock().unwrap_or_else(|e| e.into_inner()) = Some(text);
    let posted = unsafe { PostMessageW(Some(owner), crate::WM_FAST_NOTE, WPARAM(0), LPARAM(0)) };
    if posted.is_err() {
        FINISHED_NOTE.lock().unwrap_or_else(|e| e.into_inner()).take();
    }
}

/// UI thread. The worker posted `WM_FAST_NOTE` after queueing the text.
pub(crate) fn apply_fast_note() {
    let Some(text) = FINISHED_NOTE.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
    crate::app(|a| {
        a.note = Some((text, Instant::now() + NOTE_HOLD));
    });
    unsafe { crate::update_status() };
}

/// The worker thread does not own the foreground, so attach to it long enough to show the window.
fn raise(hwnd: HWND) {
    unsafe {
        let fore = GetForegroundWindow();
        let tid = GetCurrentThreadId();
        let fore_tid = GetWindowThreadProcessId(fore, None);
        let attached = fore_tid != 0 && fore_tid != tid && AttachThreadInput(fore_tid, tid, true).as_bool();
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetWindowPos(hwnd, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
        let _ = SetForegroundWindow(hwnd);
        if attached {
            let _ = AttachThreadInput(fore_tid, tid, false);
        }
    }
}

fn make_tip(owner: HWND) -> HWND {
    let style = WS_POPUP | WINDOW_STYLE(0x01 | 0x02);
    let tip = unsafe { CreateWindowExW(WS_EX_TOPMOST, TOOLTIPS_CLASSW, None, style, 0, 0, 0, 0, Some(owner), None, None, None).unwrap_or_default() };
    unsafe { crate::set_tip_font(tip) };
    tip
}

fn pump_messages() {
    unsafe {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

unsafe extern "system" fn progress_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_CLOSE | WM_DESTROY => {
            if msg == WM_CLOSE {
                if let Some(v) = view(h) {
                    if (*v).done {
                        (*v).finish.store(true, Ordering::Relaxed);
                    } else {
                        (*v).cancel.store(true, Ordering::Relaxed);
                    }
                }
                return LRESULT(0);
            }
            drop_view(h);
            LRESULT(0)
        }
        WM_PAINT => {
            paint_progress(h);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            hit_progress(h, lp, false, false);
            arm_leave(h);
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if let Some(v) = view(h) {
                (*v).hot = false;
                let _ = InvalidateRect(Some(h), None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            hit_progress(h, lp, true, false);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            hit_progress(h, lp, false, true);
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            if let Some(v) = view(h) {
                if (*v).down {
                    (*v).down = false;
                    (*v).hot = false;
                    let _ = InvalidateRect(Some(h), None, false);
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN if wp.0 == VK_ESCAPE.0 as usize => {
            if let Some(v) = view(h) {
                if (*v).done {
                    (*v).finish.store(true, Ordering::Relaxed);
                } else {
                    (*v).cancel.store(true, Ordering::Relaxed);
                }
            }
            LRESULT(0)
        }
        WM_NCHITTEST => {
            let hit = DefWindowProcW(h, msg, wp, lp);
            if hit.0 == HTCLIENT as isize {
                let (x, y) = lp_point(lp);
                let mut r = RECT::default();
                let _ = GetClientRect(h, &mut r);
                if let Some(v) = view(h) {
                    if y < crate::px((*v).dpi, crate::PAD_BODY_X) + crate::px((*v).dpi, 16) && !inside((*v).cancel_rect, x, y) {
                        return LRESULT(HTCAPTION as isize);
                    }
                }
            }
            hit
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

unsafe fn paint_progress(h: HWND) {
    let Some(v) = view(h) else {
        let _ = ValidateRect(Some(h), None);
        return;
    };
    let v = &mut *v;
    style_fast_window(h);
    crate::buffered(h, |dc, rc| {
        let dpi = v.dpi;
        let g = progress_geom(dpi);
        let body = crate::body_font();
        let bold = crate::bold_ui_font();
        let meta = crate::meta_font();
        crate::paint_window(dc, rc);
        let pad = g.pad;
        let title_r = RECT { left: pad, top: g.title_y, right: rc.right - pad, bottom: g.title_y + g.line };
        crate::paint_label(dc, title_r, &v.title, bold);
        let stats_r = RECT { left: pad, top: g.stats_y, right: rc.right - pad, bottom: g.stats_y + g.line };
        crate::paint_meta(dc, stats_r, &v.stats, meta);
        let bar = RECT { left: pad, top: g.bar_y, right: rc.right - pad, bottom: g.bar_y + g.bar_h };
        crate::paint_meter(dc, bar, v.frac, dpi, v.accent);
        v.file_rect = RECT { left: pad, top: g.file_y, right: rc.right - pad, bottom: g.file_y + g.line };
        let avail = (v.file_rect.right - v.file_rect.left).saturating_sub(2).max(0);
        let shown = middle_ellipsis(&v.current, avail, |s| unsafe { measure_dc(dc, meta, s) });
        crate::paint_label(dc, v.file_rect, &shown, meta);
        v.cancel_rect = RECT {
            left: rc.right - pad - g.btn_w,
            top: g.row_y,
            right: rc.right - pad,
            bottom: g.row_y + g.btn_h,
        };
        let eta_r = RECT { left: pad, top: g.row_y, right: v.cancel_rect.left - crate::px(dpi, crate::SPACE_8), bottom: g.row_y + g.btn_h };
        crate::paint_meta(dc, eta_r, &v.eta, meta);
        let hot = v.hot.then_some(1u8);
        let down = v.down.then_some(1u8);
        let visual = crate::visual_from_pointer(1u8, hot, down);
        let action = tr(progress_action_key(v.done));
        crate::paint_button(dc, v.cancel_rect, crate::ButtonKind::Secondary, visual, action, body, dpi, crate::ui_tokens().bg, crate::FocusRing::Outside);
    });
}

fn hit_progress(h: HWND, lp: LPARAM, down: bool, up: bool) {
    let (x, y) = lp_point(lp);
    let Some(v) = view(h) else { return };
    unsafe {
        let on = inside((*v).cancel_rect, x, y);
        (*v).hot = on;
        if down {
            (*v).down = on;
            if on {
                let _ = SetCapture(h);
            }
        }
        if up {
            let fire = (*v).down && on;
            (*v).down = false;
            let _ = ReleaseCapture();
            if fire {
                if (*v).done {
                    (*v).finish.store(true, Ordering::Relaxed);
                } else {
                    (*v).cancel.store(true, Ordering::Relaxed);
                }
            }
        }
        track_tip((*v).tip, h, &mut (*v).tip_on, (*v).file_rect, &(*v).current, x, y);
        let _ = InvalidateRect(Some(h), None, false);
    }
}

unsafe extern "system" fn ask_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_CLOSE => {
            finish_ask(h, 3);
            LRESULT(0)
        }
        WM_DESTROY => {
            drop_ask(h);
            LRESULT(0)
        }
        WM_PAINT => {
            paint_ask(h);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            hit_ask(h, lp, false, false);
            arm_leave(h);
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if let Some(v) = ask_view(h) {
                (*v).hot = -1;
                let _ = InvalidateRect(Some(h), None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            hit_ask(h, lp, true, false);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            hit_ask(h, lp, false, true);
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            if let Some(v) = ask_view(h) {
                if (*v).down >= 0 {
                    (*v).down = -1;
                    (*v).hot = -1;
                    let _ = InvalidateRect(Some(h), None, false);
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN if wp.0 == VK_ESCAPE.0 as usize => {
            finish_ask(h, 3);
            LRESULT(0)
        }
        WM_KEYDOWN if wp.0 == VK_RETURN.0 as usize => {
            finish_ask(h, 1);
            LRESULT(0)
        }
        WM_NCHITTEST => {
            let hit = DefWindowProcW(h, msg, wp, lp);
            if hit.0 == HTCLIENT as isize {
                let (_x, y) = lp_point(lp);
                if let Some(v) = ask_view(h) {
                    if y < crate::px((*v).dpi, 32) {
                        return LRESULT(HTCAPTION as isize);
                    }
                }
            }
            hit
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

fn ask_view(hwnd: HWND) -> Option<*mut AskView> {
    let p = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut AskView;
    if p.is_null() { None } else { Some(p) }
}

unsafe fn paint_ask(h: HWND) {
    let Some(v) = ask_view(h) else { return };
    let v = &mut *v;
    style_fast_window(h);
    crate::buffered(h, |dc, rc| {
        let dpi = v.dpi;
        let pad = crate::px(dpi, crate::PAD_BODY_X);
        let gap = crate::px(dpi, crate::SPACE_8);
        let line = crate::px(dpi, 16);
        let body_font = crate::body_font();
        let ground = crate::ui_tokens().bg;
        crate::paint_window(dc, rc);
        let mut y = pad;
        let title = RECT { left: pad, top: y, right: rc.right - pad, bottom: y + line };
        crate::paint_label(dc, title, tr(Key::FastCopy), crate::bold_ui_font());
        y += line + gap;
        v.name_rect = RECT { left: pad, top: y, right: rc.right - pad, bottom: y + crate::px(dpi, 32) };
        let body = tf(Key::NameAlreadyInThisFolder, &[("name", &v.name)]);
        crate::wrap_text(dc, v.name_rect, &body, body_font, crate::ui_tokens().text, false);
        y += crate::px(dpi, 32) + gap;
        let tick = crate::px(dpi, 16);
        v.rects[3] = RECT { left: pad, top: y, right: rc.right - pad, bottom: y + tick };
        let mark = RECT { left: pad, top: y, right: pad + tick, bottom: y + tick };
        crate::paint_check(dc, mark, v.all, v.hot == 3, dpi, ground);
        let label = RECT { left: mark.right + gap, top: y, right: rc.right - pad, bottom: y + tick };
        crate::paint_label(dc, label, tr(Key::ApplyToAll), body_font);
        let bw = (rc.right - pad * 2 - crate::px(dpi, crate::BTN_GAP) * 2) / 3;
        let bh = crate::px(dpi, crate::BTN_H_FOOTER);
        let top = rc.bottom - pad - bh;
        let labels = [tr(Key::Overwrite), tr(Key::Skip), tr(Key::Cancel)];
        let hot = (v.hot >= 0).then_some(v.hot);
        let down = (v.down >= 0).then_some(v.down);
        for i in 0..3 {
            let left = pad + i as i32 * (bw + crate::px(dpi, crate::BTN_GAP));
            v.rects[i] = RECT { left, top, right: left + bw, bottom: top + bh };
            let kind = if i == 0 { crate::ButtonKind::Primary } else { crate::ButtonKind::Secondary };
            let visual = crate::visual_from_pointer(i as i32, hot, down);
            crate::paint_button(dc, v.rects[i], kind, visual, labels[i], body_font, dpi, ground, crate::FocusRing::Outside);
        }
    });
}

fn hit_ask(h: HWND, lp: LPARAM, down: bool, up: bool) {
    let (x, y) = lp_point(lp);
    let Some(v) = ask_view(h) else { return };
    unsafe {
        let hot = (0..4).find(|&i| inside((*v).rects[i], x, y)).map(|i| i as i32).unwrap_or(-1);
        (*v).hot = hot;
        if down {
            (*v).down = hot;
            if hot >= 0 {
                let _ = SetCapture(h);
            }
        }
        if up {
            let fire = (*v).down;
            (*v).down = -1;
            let _ = ReleaseCapture();
            if fire == hot && hot == 3 {
                (*v).all = !(*v).all;
            } else if fire == hot && (0..=2).contains(&hot) {
                // rect 0 overwrite, 1 skip, 2 cancel → act 1, 2, 3
                finish_ask(h, (hot + 1) as u8);
                return;
            }
        }
        let body = tf(Key::NameAlreadyInThisFolder, &[("name", &(*v).name)]);
        track_tip((*v).tip, h, &mut (*v).tip_on, (*v).name_rect, &body, x, y);
        let _ = InvalidateRect(Some(h), None, false);
    }
}

fn finish_ask(h: HWND, act: u8) {
    if let Some(v) = ask_view(h) {
        unsafe {
            (*v).choice.store(act, Ordering::Relaxed);
            (*v).all_flag.store((*v).all, Ordering::Relaxed);
            let _ = DestroyWindow(h);
        }
    }
}

unsafe fn drop_view(h: HWND) {
    let p = GetWindowLongPtrW(h, GWLP_USERDATA) as *mut View;
    if p.is_null() {
        return;
    }
    SetWindowLongPtrW(h, GWLP_USERDATA, 0);
    drop(Box::from_raw(p));
}

unsafe fn drop_ask(h: HWND) {
    let p = GetWindowLongPtrW(h, GWLP_USERDATA) as *mut AskView;
    if p.is_null() {
        return;
    }
    SetWindowLongPtrW(h, GWLP_USERDATA, 0);
    drop(Box::from_raw(p));
}

unsafe fn arm_leave(h: HWND) {
    let mut t = TRACKMOUSEEVENT {
        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: h,
        dwHoverTime: 0,
    };
    let _ = TrackMouseEvent(&mut t);
}

fn inside(r: RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn lp_point(lp: LPARAM) -> (i32, i32) {
    let x = (lp.0 as i16) as i32;
    let y = ((lp.0 >> 16) as i16) as i32;
    (x, y)
}

unsafe fn track_tip(tip: HWND, owner: HWND, on: &mut bool, item: RECT, text: &str, x: i32, y: i32) {
    if tip.0.is_null() || text.is_empty() || !inside(item, x, y) {
        hide_tip(tip, owner, on);
        return;
    }
    let wide = text_px(owner, text) > (item.right - item.left);
    if !wide {
        hide_tip(tip, owner, on);
        return;
    }
    let label = HSTRING::from(text);
    let info = TTTOOLINFOW {
        cbSize: std::mem::size_of::<TTTOOLINFOW>() as u32,
        uFlags: TTF_TRACK | TTF_ABSOLUTE,
        hwnd: owner,
        uId: 1,
        lpszText: PWSTR(label.as_ptr() as *mut u16),
        ..Default::default()
    };
    let lp = LPARAM(&info as *const _ as isize);
    if !*on {
        SendMessageW(tip, TTM_ADDTOOLW, None, Some(lp));
        *on = true;
    }
    SendMessageW(tip, TTM_UPDATETIPTEXTW, None, Some(lp));
    let mut pt = POINT { x: item.left, y: item.bottom + 4 };
    let _ = ClientToScreen(owner, &mut pt);
    SendMessageW(tip, TTM_TRACKPOSITION, None, Some(LPARAM(((pt.y as u16 as u32) << 16 | (pt.x as u16 as u32)) as isize)));
    SendMessageW(tip, TTM_TRACKACTIVATE, Some(WPARAM(1)), Some(lp));
}

unsafe fn hide_tip(tip: HWND, owner: HWND, on: &mut bool) {
    if !*on || tip.0.is_null() {
        return;
    }
    let label = HSTRING::from("");
    let info = TTTOOLINFOW {
        cbSize: std::mem::size_of::<TTTOOLINFOW>() as u32,
        uFlags: TTF_TRACK | TTF_ABSOLUTE,
        hwnd: owner,
        uId: 1,
        lpszText: PWSTR(label.as_ptr() as *mut u16),
        ..Default::default()
    };
    let lp = LPARAM(&info as *const _ as isize);
    SendMessageW(tip, TTM_TRACKACTIVATE, Some(WPARAM(0)), Some(lp));
    *on = false;
}

unsafe fn text_px(owner: HWND, text: &str) -> i32 {
    let mut buf = [0u16; 64];
    let n = GetClassNameW(owner, &mut buf) as usize;
    let class = String::from_utf16_lossy(&buf[..n]);
    if class == "MaguroFastAsk" {
        if ask_view(owner).is_none() {
            return i32::MAX;
        }
        return measure(owner, text, crate::body_font());
    }
    if view(owner).is_none() {
        return i32::MAX;
    }
    measure(owner, text, crate::meta_font())
}

unsafe fn measure(owner: HWND, text: &str, font: HFONT) -> i32 {
    let dc = GetDC(Some(owner));
    if dc.is_invalid() {
        return i32::MAX;
    }
    let w = measure_dc(dc, font, text);
    let _ = ReleaseDC(Some(owner), dc);
    w
}

unsafe fn measure_dc(dc: HDC, font: HFONT, text: &str) -> i32 {
    if text.is_empty() || dc.is_invalid() {
        return 0;
    }
    let mut r = RECT { left: 0, top: 0, right: 1, bottom: 1 };
    let mut w: Vec<u16> = text.encode_utf16().collect();
    let old = SelectObject(dc, font.into());
    DrawTextW(dc, &mut w, &mut r, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
    SelectObject(dc, old);
    (r.right - r.left).max(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file_item(src: &str, dest: &str, size: u64) -> Item {
        Item { src: src.into(), dest: dest.into(), is_dir: false, size, skip: false }
    }

    #[test]
    fn large_files_get_their_own_copyfileex_step_and_the_rest_stay_on_robocopy() {
        assert!(!is_large_file(LARGE_FILE_BYTES - 1));
        assert!(is_large_file(LARGE_FILE_BYTES));
        let items = vec![
            file_item(r"C:\s\a.txt", r"D:\d\a.txt", 10),
            file_item(r"C:\s\big.iso", r"D:\d\big.iso", LARGE_FILE_BYTES),
            file_item(r"C:\s\b.txt", r"D:\d\b.txt", LARGE_FILE_BYTES - 1),
            file_item(r"C:\s\c.txt", r"D:\d\c.txt", 5),
            file_item(r"C:\s\big2.iso", r"D:\d\big2 - Copy.iso", 1 << 32),
            Item { src: r"C:\s\tree".into(), dest: r"D:\d\tree".into(), is_dir: true, size: 0, skip: false },
            Item { skip: true, ..file_item(r"C:\s\skip.iso", r"D:\d\skip.iso", 1 << 30) },
        ];
        let steps = build_steps(&items);
        assert_eq!(steps.len(), 5);
        assert!(matches!(&steps[0], Step::Files { names, .. } if names == &["a.txt".to_string()]));
        assert!(matches!(&steps[1], Step::Large { source, dest, size } if source == r"C:\s\big.iso" && dest == r"D:\d\big.iso" && *size == LARGE_FILE_BYTES));
        assert!(matches!(&steps[2], Step::Files { names, .. } if names == &["b.txt".to_string(), "c.txt".to_string()]));
        // A large renamed copy goes straight to its new name with no staging folder.
        assert!(matches!(&steps[3], Step::Large { dest, .. } if dest == r"D:\d\big2 - Copy.iso"));
        // Folder trees stay on robocopy even when they hold large files.
        assert!(matches!(&steps[4], Step::Tree { .. }));
        assert_eq!(steps[1].sources(), vec![(r"C:\s\big.iso".to_string(), false)]);
    }

    #[test]
    fn in_flight_bytes_show_live_and_never_double_count() {
        let mut done = 100u64;
        let size = 1_000u64;
        assert_eq!(live_bytes(done, 0, size), 100);
        assert_eq!(live_bytes(done, 400, size), 500);
        // A stale or overshooting callback value is capped at the file size.
        assert_eq!(live_bytes(done, 5_000, size), 1_100);
        // At the end the in-flight part is cleared and the whole file joins `done` once.
        done += size;
        assert_eq!(live_bytes(done, 0, size), 1_100);
        assert_eq!(live_bytes(u64::MAX - 1, 10, size), u64::MAX);
    }

    #[test]
    fn large_copy_repaints_at_most_every_half_second() {
        assert_eq!(LIVE_PAINT_EVERY, Duration::from_millis(500));
        assert!(!live_paint_due(Duration::ZERO));
        assert!(!live_paint_due(Duration::from_millis(499)));
        assert!(live_paint_due(Duration::from_millis(500)));
        assert!(live_paint_due(Duration::from_secs(3)));
    }

    #[test]
    fn long_paths_get_the_extended_prefix() {
        assert_eq!(long_path(r"C:\a\b.iso"), r"C:\a\b.iso");
        let deep = format!(r"C:\{}\f.iso", "d".repeat(260));
        assert_eq!(long_path(&deep), format!(r"\\?\{deep}"));
        let unc = format!(r"\\srv\share\{}", "d".repeat(260));
        assert!(long_path(&unc).starts_with(r"\\?\UNC\srv\share\"));
    }

    #[test]
    fn fast_only_when_forced_or_network_setting() {
        assert!(!decide_fast(false, false, false));
        assert!(!decide_fast(false, false, true));
        assert!(!decide_fast(false, true, false));
        assert!(decide_fast(false, true, true));
        assert!(decide_fast(true, false, false));
        assert!(decide_fast(true, true, false));
    }

    #[test]
    fn network_class_uses_unc_or_remote_drive() {
        assert!(classify_network(r"\\server\share\a", None));
        assert!(classify_network(r"\\?\UNC\server\share\a", Some(3)));
        assert!(!classify_network(r"C:\work\a", Some(3)));
        assert!(classify_network(r"Z:\docs", Some(4)));
        assert!(!classify_network(r"\\?\C:\work", Some(3)));
        assert!(network_transfer(&[r"\\server\share\a".into()], r"C:\dst"));
        assert!(classify_network_roots(r"Z:\pgtest\marker.txt", Some(3), &[r"Z:\".into()]));
        assert!(classify_network_roots(r"\\localhost\C$\WORK\pgtest\data\a.txt", None, &[]));
        assert!(!classify_network_roots(r"C:\WORK\pgtest\data\a.txt", Some(3), &[r"Z:\".into()]));
    }

    #[test]
    fn robocopy_args_copy_trees_and_never_delete() {
        let files = robocopy_args(r"C:\src", r"D:\dst", &["a.txt".into(), "b.txt".into()], false, "fast.log");
        assert!(files.contains(&"/MT:8".into()));
        assert!(files.contains(&"/R:1".into()));
        assert!(files.contains(&"/W:1".into()));
        assert!(files.contains(&"/BYTES".into()));
        assert!(files.contains(&"/UNILOG:fast.log".into()));
        assert!(!files.iter().any(|a| a == "/E"));
        assert_eq!(files[2], "a.txt");
        assert!(!args_forbidden(&files), "{files:?}");

        let tree = robocopy_args(r"C:\src\dir\", r"D:\dst\dir\", &[], true, "fast.log");
        assert!(tree.contains(&"/E".into()));
        assert_eq!(tree[0], r"C:\src\dir");
        assert!(!args_forbidden(&tree), "{tree:?}");
        assert!(!tree.iter().any(|a| a.to_ascii_uppercase().contains("MIR") || a.to_ascii_uppercase().contains("PURGE")));
    }

    #[test]
    fn exit_codes_below_eight_are_success() {
        for c in 0..8 {
            assert!(exit_ok(c));
        }
        assert!(!exit_ok(8));
        assert!(!exit_ok(9));
        assert!(!exit_ok(16));
    }

    #[test]
    fn copy_names_follow_windows() {
        assert_eq!(copy_name("notes.txt", 1), "notes - Copy.txt");
        assert_eq!(copy_name("notes.txt", 2), "notes - Copy (2).txt");
        assert_eq!(copy_name("folder", 1), "folder - Copy");
        assert_eq!(copy_name("a.tar.gz", 1), "a.tar - Copy.gz");
    }

    #[test]
    fn remain_time_uses_localized_units() {
        assert_eq!(remain_time(1), "1 second");
        assert_eq!(remain_time(2), "2 seconds");
        assert_eq!(remain_time(60), "1 minute");
        assert_eq!(remain_time(90), "1 minute 30 seconds");
        assert_eq!(remain_time(61), "1 minute 1 second");
        assert_eq!(remain_time(121), "2 minutes 1 second");
        assert_eq!(remain_time(150), "2 minutes 30 seconds");
        assert_eq!(tf(Key::AboutTimeLeft, &[("time", &remain_time(1))]), "About 1 second left");

        crate::UI.store(1, Ordering::Relaxed);
        assert_eq!(remain_time(1), "1초");
        assert_eq!(remain_time(150), "2분 30초");
        assert_eq!(tf(Key::AboutTimeLeft, &[("time", &remain_time(1))]), "약 1초 남음");

        crate::UI.store(2, Ordering::Relaxed);
        assert_eq!(remain_time(1), "1秒");
        assert_eq!(remain_time(150), "2分30秒");
        assert_eq!(tf(Key::AboutTimeLeft, &[("time", &remain_time(150))]), "残り約 2分30秒");
        crate::UI.store(0, Ordering::Relaxed);

        let fr = include_str!("../../lang/lang.fr.ini");
        let de = include_str!("../../lang/lang.de.ini");
        let ru = include_str!("../../lang/lang.ru.ini");
        assert!(fr.contains("time_second = {n} seconde"));
        assert!(fr.contains("time_seconds = {n} secondes"));
        assert!(fr.contains("time_minutes_seconds = {m} minutes {s} secondes"));
        assert!(de.contains("time_second = {n} Sekunde"));
        assert!(de.contains("time_minutes_seconds = {m} Minuten {s} Sekunden"));
        assert!(ru.contains("time_second = {n} секунда"));
        assert!(ru.contains("time_seconds = {n} сек."));
        assert!(ru.contains("time_minutes_seconds = {m} мин. {s} сек."));
    }

    #[test]
    fn middle_ellipsis_keeps_both_ends() {
        let text = r"\\localhost\C$\WORK\pgtest\data\fastcopy\very-long-folder-name\file.txt";
        let width = |s: &str| s.chars().count() as i32;
        let out = middle_ellipsis(text, 24, width);
        assert!(out.contains('…'), "{out}");
        assert!(out.starts_with(r"\\local"), "{out}");
        assert!(out.ends_with("file.txt"), "{out}");
        assert!(width(&out) <= 24, "{out}");
        assert_eq!(middle_ellipsis("short", 24, width), "short");
        assert_eq!(middle_ellipsis("abc", 0, width), "");
    }

    #[test]
    fn progress_window_packs_cancel_on_the_eta_row() {
        let g = progress_geom(96);
        assert_eq!((g.w, g.h), (480, 148));
        assert!(g.h < 184);
        assert_eq!(g.row_y + g.btn_h + g.pad, g.h);
        assert_eq!(g.file_y + g.line + 8, g.row_y);
        let (fill, edge) = crate::meter_colors(0xF3F1EC, 0x7C776F);
        let dist = |a: u32, b: u32| {
            let ch = |s: u32| (a >> s & 0xFF).abs_diff(b >> s & 0xFF) as u32;
            ch(16) + ch(8) + ch(0)
        };
        assert!(dist(fill, 0xF3F1EC) > 60, "{fill:06X}");
        assert_ne!(fill, edge);
        let (dark, dark_edge) = crate::meter_colors(0x1C1D20, 0x9AA0A8);
        assert!(dist(dark, 0x1C1D20) > 40, "{dark:06X}");
        assert_ne!(dark, dark_edge);
    }

    #[test]
    fn log_lines_pick_the_file_and_errors() {
        let line = "\t    New File  \t\t       4\tC:\\WORK\\pgtest\\data\\src\\hello.txt";
        let (path, bytes) = parse_log_line(line).unwrap();
        assert_eq!(bytes, 4);
        assert!(path.ends_with("hello.txt"));
        assert!(parse_log_line("   Source : C:\\src\\").is_none());
        assert!(parse_error_line("2026/10/30 12:00:00 ERROR 32 (0x00000020) Copying File C:\\a.txt").is_some());
        assert!(parse_error_line("   Bytes :         4         4         0").is_none());
    }

    #[test]
    fn format_bytes_and_log_lines_keep_multi_gigabyte_totals() {
        assert_eq!(format_bytes(9_933), "9.7 KB");
        assert_eq!(format_bytes(4_509_715_661), "4.2 GB");
        assert_eq!(format_bytes(12_345_678_901), "11.5 GB");

        let plain = "\t    New File  \t\t  12345678901\tD:\\data\\big.bin";
        assert_eq!(parse_log_line(plain).unwrap(), ("D:\\data\\big.bin".to_string(), 12_345_678_901));
        let commas = "\t    New File  \t\t  4,509,715,661\tD:\\data\\huge.bin";
        assert_eq!(parse_log_line(commas).unwrap(), ("D:\\data\\huge.bin".to_string(), 4_509_715_661));
        assert_eq!(parse_log_line("\t    New File  \t\t       4\tC:\\src\\hello.txt").unwrap().1, 4);
    }

    #[test]
    fn eta_basis_uses_files_for_a_tiny_early_slice_of_a_large_total() {
        // 3 / 14 files, 9.7 KB / 4.2 GB. Byte rate here is not a useful ETA.
        let basis = eta_basis(9_933, 4_509_715_661, 3, 14).unwrap();
        assert_eq!(basis, (3, 14));
        let secs = eta_remain_secs(basis.0, basis.1, 20_000).unwrap();
        assert!(secs < 600, "{secs}");
        assert!(eta_remain_secs(9_933, 4_509_715_661, 20_000).is_none());
    }

    #[test]
    fn eta_basis_does_not_mix_file_counts_with_byte_totals() {
        let basis = eta_basis(0, 4_500_000_000, 3, 14).unwrap();
        assert_eq!(basis, (3, 14));
        assert_ne!(basis, (3, 4_500_000_000));
        assert!(eta_remain_secs(basis.0, basis.1, 20_000).unwrap() < 600);
    }

    #[test]
    fn eta_basis_uses_bytes_once_progress_is_meaningful() {
        let total = 4_509_715_661u64;
        let half = total / 2;
        assert_eq!(eta_basis(half, total, 7, 14), Some((half, total)));
        let secs = eta_remain_secs(half, total, 10_000).unwrap();
        assert!(secs <= 11, "{secs}");

        let chunk = 256 * 1024;
        assert_eq!(eta_basis(chunk, total, 1, 14), Some((chunk, total)));

        // Under 256 KiB, but at least 1% of a smaller total.
        let small = 10 * 1024 * 1024;
        let one_pct = small / 100 + 1;
        assert!(one_pct < 256 * 1024);
        assert_eq!(eta_basis(one_pct, small, 2, 10), Some((one_pct, small)));
        assert_eq!(eta_basis(100_000, small, 2, 10), Some((2, 10)));
    }

    #[test]
    fn eta_hides_when_there_is_no_basis_or_the_guess_is_too_long() {
        assert_eq!(eta_basis(0, 4_500_000_000, 0, 14), None);
        assert_eq!(eta_basis(0, 0, 0, 0), None);
        assert_eq!(eta_remain_secs(3, 14, 999), None);
        assert_eq!(eta_remain_secs(1, 2, 86_400_000), Some(86_400));
        assert_eq!(eta_remain_secs(1, 2, 86_401_000), None);
        assert_eq!(eta_from(3, 14, 20_000).is_empty(), false);
        assert!(eta_from(9_933, 4_509_715_661, 20_000).is_empty());
    }

    #[test]
    fn done_window_respects_the_minimum_and_the_linger() {
        assert!(!done_should_close(Duration::from_millis(499), Duration::from_secs(3), false));
        assert!(!done_should_close(Duration::from_millis(200), Duration::from_millis(200), true));
        assert!(done_should_close(Duration::from_millis(500), Duration::from_millis(1), true));
        assert!(!done_should_close(Duration::from_secs(4), Duration::from_millis(2_999), false));
        assert!(done_should_close(Duration::from_secs(4), Duration::from_secs(3), false));
    }

    #[test]
    fn finished_copy_names_the_count_and_alerts_only_in_the_background() {
        // The active language is process-global. Check the pieces every translation keeps.
        let note = finished_note(false, 3, 4_509_715_661);
        assert!(note.contains('3') && note.contains("4.2 GB"), "{note}");
        let moved = finished_note(true, 1, 0);
        assert!(moved.contains('1') && moved.contains("0 B"), "{moved}");
        assert_eq!(
            crate::langkey::EN[Key::FastCopyFinishedNote as usize].replace("{n}", "3").replace("{size}", "4.2 GB"),
            "3 copied (4.2 GB)"
        );
        assert_eq!(crate::langkey::EN[Key::FastCopyComplete as usize], "Fast copy complete");
        assert_eq!(crate::langkey::EN[Key::FastMoveComplete as usize], "Fast move complete");
        assert_eq!(crate::langkey::EN[Key::FastCopyFinishedNote as usize], "{n} copied ({size})");
        assert_eq!(crate::langkey::EN[Key::FastMoveFinishedNote as usize], "{n} moved ({size})");
        assert_eq!(progress_title_key(false, false), Key::FastCopy);
        assert_eq!(progress_title_key(true, false), Key::FastMove);
        assert_eq!(progress_title_key(false, true), Key::FastCopyComplete);
        assert_eq!(progress_title_key(true, true), Key::FastMoveComplete);
        assert_eq!(progress_action_key(false), Key::Cancel);
        assert_eq!(progress_action_key(true), Key::Close);
        assert!(!should_alert(40, 40));
        assert!(should_alert(7, 40));
        assert!(should_alert(0, 40));
    }

    /// None when this process can create a file in `C:\` (elevated): a probe would write there.
    fn protected_root_probe(tag: &str) -> Option<std::path::PathBuf> {
        let target = std::path::Path::new(r"C:\").join(format!("maguro-uac-{tag}-{}.txt", std::process::id()));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&target) {
            Ok(f) => {
                drop(f);
                let _ = std::fs::remove_file(&target);
                eprintln!("C:\\ is writable here (elevated?); skipping the protected-root probe");
                None
            }
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Some(target),
            Err(e) => {
                eprintln!("C:\\ probe skipped: {e}");
                None
            }
        }
    }

    #[test]
    fn access_denied_falls_back_to_elevation_but_a_held_file_does_not() {
        assert!(elevate_after(&["2026/11/27 17:00:00 ERROR 5 (0x00000005) Copying File C:\\src\\a.txt".into()]));
        assert!(elevate_after(&["ERROR 5 (0x00000005) Copying File C:\\src\\big.bin".into()]));
        assert!(elevate_after(&["2026/11/27 17:00:00 ERROR 5 (0x00000005) Creating Destination Directory C:\\x\\".into()]));
        assert!(!elevate_after(&["ERROR 32 (0x00000020) Copying File C:\\a.txt".into()]));
        assert!(!elevate_after(&["ERROR 5 (0x00000005) C:\\a.txt".into(), "ERROR 32 (0x00000020) C:\\b.txt".into()]));
        assert!(!elevate_after(&["ERROR 53 (0x00000035) Accessing Destination Directory \\\\nas\\x\\".into()]));
        assert!(!elevate_after(&["robocopy 16".into()]));
        assert!(!elevate_after(&[]));
        let errors: Vec<String> = vec!["ERROR 32 (0x00000020) C:\\a.txt".into(), "ERROR 5 (0x00000005) Accessing Destination Directory C:\\".into()];
        assert!(denied_since(&errors, 0) && denied_since(&errors, 1) && !denied_since(&errors, 2));
        assert!(!denied_since(&errors[..1], 0));
    }

    #[test]
    fn elevated_fallback_redoes_only_unfinished_unskipped_items_with_their_chosen_names() {
        let mut items = vec![
            Item { src: r"D:\s\a.txt".into(), dest: r"C:\a.txt".into(), is_dir: false, size: 1, skip: false },
            Item { src: r"D:\s\b.txt".into(), dest: r"C:\b - Copy.txt".into(), is_dir: false, size: 1, skip: false },
            Item { src: r"D:\s\c.txt".into(), dest: r"C:\c.txt".into(), is_dir: false, size: 1, skip: true },
            Item { src: r"D:\s\dir".into(), dest: r"C:\dir".into(), is_dir: true, size: 0, skip: false },
        ];
        let copied = vec![(r"d:\S\A.txt".to_string(), false)];
        assert_eq!(
            unfinished(&items, &copied),
            vec![(r"D:\s\b.txt".to_string(), "b - Copy.txt".to_string()), (r"D:\s\dir".to_string(), "dir".to_string())]
        );
        items.iter_mut().for_each(|i| i.skip = true);
        assert!(unfinished(&items, &[]).is_empty());
    }

    #[test]
    fn fast_copy_into_protected_root_reports_access_denied() {
        let Some(target) = protected_root_probe("fast") else { return };
        let dir = std::env::temp_dir().join(format!("maguro-uac-fast-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let name = target.file_name().unwrap().to_string_lossy().into_owned();
        let src = dir.join(&name);
        std::fs::write(&src, b"probe").unwrap();
        // CopyFileExW, as a large file takes.
        let result = unsafe { CopyFileExW(&HSTRING::from(src.to_string_lossy().as_ref()), &HSTRING::from(target.to_string_lossy().as_ref()), None, None, None, COPYFILE_FLAGS(0)) };
        let code = result.as_ref().err().map(win32_code);
        eprintln!("UAC probe: CopyFileExW into C:\\ -> {code:?}");
        assert!(!target.exists() || std::fs::remove_file(&target).is_err(), "CopyFileExW wrote into C:\\ unelevated");
        let code = code.expect("CopyFileExW into C:\\ should fail unelevated");
        let line = format!("ERROR {code} (0x{code:08X}) Copying File {}", src.display());
        assert!(elevate_after(&[line.clone()]), "{line}");
        // robocopy, as small files and folders take.
        if let Some(exe) = robocopy_exe() {
            let args = robocopy_args(&dir.to_string_lossy(), r"C:\", &[name.clone()], false, "probe.log");
            let status = Command::new(&exe).args(&args).current_dir(&dir).creation_flags(CREATE_NO_WINDOW).stdout(Stdio::null()).stderr(Stdio::null()).status().unwrap();
            let mut off = 0;
            let log = read_new(&dir.join("probe.log"), &mut off);
            let errors: Vec<String> = log.lines().filter_map(parse_error_line).collect();
            eprintln!("UAC probe: robocopy into C:\\ -> exit {:?}, errors {errors:?}", status.code());
            if target.exists() {
                let _ = std::fs::remove_file(&target);
                panic!("robocopy wrote into C:\\ unelevated");
            }
            // Robocopy may still exit 0 here; the step counts as failed because of the line.
            assert!(denied_since(&errors, 0), "{errors:?}");
            assert!(elevate_after(&errors), "{errors:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

}
