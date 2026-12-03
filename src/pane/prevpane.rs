//! Right-hand preview of the active pane's focused item.
//!
//! The docked preview uses the same body as Quick Look. Maguro draws text, images,
//! SVG, PDF, and parsed office files. Audio and video play with Media Foundation
//! first. A registered preview handler is used only when that open fails and the
//! file is 10 MB or less. Otherwise a thumbnail or a card remains. Any other
//! registered Windows preview handler gets a child window under the attribute header.
//! The handler lives on its own thread. The UI asks that thread to unload the handler
//! before the host window is destroyed, and waits briefly so a stuck handler
//! cannot block the pane.

use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Condvar, LazyLock, Mutex, Once};

use super::prehost::{
    drive_host, foreground_process, note_handler_failure, reclaim_foreground, release_host_window, remember_handler_pid, should_reclaim, ComUninit, HandlerSession,
    HostCtl, HostDone, HostRun, WM_HOST_UNLOAD,
};

use super::fsize::{cached_stat, classify_ui, is_volume_root, preview_walk, remember_stat};
use super::peek::{bar_hit, bar_layout, bar_rgb, host_handler, image_fit_px, nudge, page_toward, paint_card, scaled, thumb_scroll, zoom_after, zoom_cmd, zoom_factor, zoom_or_fit, BarHit, PeekReq, Pix};
use super::preview::*;
use super::pview::{self, line_no_at, list_row_at, row_h, selected_text, BodyScroll};
use super::status::{dir_totals, DirTotals, DIR_STACK_CAP};
use super::{focus_view, navigate};
use crate::app::*;
use crate::i18n::*;
use crate::imports::*;
use crate::ui::*;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows::Win32::UI::Controls::{IImageList, ILD_NORMAL};
use windows::Win32::UI::Shell::IPreviewHandler;

const PREVIEW_DELAY_MS: u32 = 200;
const WM_PREVIEW_READY: u32 = WM_APP + 70; // wParam = generation; the result sits in READY
const WM_PREVIEW_SIZE: u32 = WM_APP + 71; // thread message: the host window changed size
const WM_PREVIEW_HOSTED: u32 = WM_APP + 72; // wParam = generation, lParam = 1 shown / 0 failed
const WM_PREVIEW_TOTAL: u32 = WM_APP + 73; // wParam = generation; a folder walk finished
const WM_PREVIEW_RECLAIM: u32 = WM_APP + 75; // handler process took the foreground
const CMD_COPY: usize = 1;
const CMD_EDIT: usize = 2;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Idle,
    Opening,
    Handler,
    Shown,
    Empty,
}

#[derive(Clone, Copy, PartialEq)]
enum Total {
    None,
    Pending,
    Ready { bytes: u64, partial: bool },
    Skipped,
}

#[derive(Clone, Copy, PartialEq)]
enum Btn {
    None,
    Copy,
    Edit,
}

#[derive(Clone, Copy, Default)]
struct Hit {
    copy: RECT,
    edit: RECT,
    body: RECT,
    bar: RECT,
    thumb: RECT,
}

struct Slot {
    gen: u64,
    path: String,
    title: String,
    kind: Kind,
    facts: FileFacts,
    body: Option<Body>,
    big: Option<Pix>,
    folder: bool,
    total: Total,
    scroll: BodyScroll,
    sel: Option<(usize, usize)>,
    anchor: usize,
    hot: Btn,
    hit: Hit,
    head_h: i32,
    bar_drag: Option<i32>,
    host: isize, // HWND is not Send; the host thread destroys it after Unload
    ctl: Option<Arc<HostCtl>>,
    tid: u32,
    area_w: i32,
    area_h: i32,
    seq: u64,
    /// Focus was outside this pane when the load started. A handler that takes it is given back.
    /// A click in the pane clears the flag so the handler can keep the keyboard.
    return_focus: bool,
    cancel: Option<Arc<AtomicBool>>,
    /// Stays while the pane is open, including across selection changes. 1.0 is fit.
    zoom: f64,
    /// This generation fell back to a preview handler after Media Foundation failed.
    media_fallback: bool,
}

impl Default for Slot {
    fn default() -> Self {
        Self {
            gen: 0,
            path: String::new(),
            title: String::new(),
            kind: Kind::Idle,
            facts: FileFacts::default(),
            body: None,
            big: None,
            folder: false,
            total: Total::None,
            scroll: BodyScroll::default(),
            sel: None,
            anchor: 0,
            hot: Btn::None,
            hit: Hit::default(),
            head_h: 0,
            bar_drag: None,
            host: 0,
            ctl: None,
            tid: 0,
            area_w: 0,
            area_h: 0,
            seq: 0,
            return_focus: false,
            cancel: None,
            zoom: 1.0,
            media_fallback: false,
        }
    }
}

enum Ready {
    Handler { clsid: GUID, facts: FileFacts },
    Shown { body: Body, facts: FileFacts, big: Option<Pix>, folder: bool },
    Miss,
}

struct Work {
    hwnd: isize,
    gen: u64,
    path: String,
    w: i32,
    h: i32,
    skip_handler: bool,
}

fn slots() -> std::sync::MutexGuard<'static, HashMap<isize, Slot>> {
    SLOTS.lock().unwrap_or_else(|e| e.into_inner())
}

fn jobs() -> std::sync::MutexGuard<'static, HashMap<isize, Work>> {
    JOBS.lock().unwrap_or_else(|e| e.into_inner())
}

fn ready_box() -> std::sync::MutexGuard<'static, HashMap<isize, (u64, Ready)>> {
    READY.lock().unwrap_or_else(|e| e.into_inner())
}

fn totals() -> std::sync::MutexGuard<'static, HashMap<isize, (u64, DirTotals)>> {
    TOTALS.lock().unwrap_or_else(|e| e.into_inner())
}

static SLOTS: LazyLock<Mutex<HashMap<isize, Slot>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static JOBS: LazyLock<Mutex<HashMap<isize, Work>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static READY: LazyLock<Mutex<HashMap<isize, (u64, Ready)>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static TOTALS: LazyLock<Mutex<HashMap<isize, (u64, DirTotals)>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static JOB_CV: Condvar = Condvar::new();
static WORKER: Once = Once::new();

thread_local! {
    static PANE_FACES: RefCell<super::pview::FaceCache> = RefCell::new(None);
}

fn key_of(h: HWND) -> isize {
    h.0 as isize
}

fn idle(slot: &Slot) -> bool {
    slot.kind == Kind::Idle && slot.host == 0 && slot.path.is_empty() && slot.body.is_none() && slot.tid == 0
}

fn cancel_walk(slot: &mut Slot) {
    if let Some(flag) = slot.cancel.take() {
        flag.store(true, Ordering::Relaxed);
    }
}

unsafe fn reset_scroll(scroll: &mut BodyScroll) {
    PANE_FACES.with(|c| pview::clear_faces(&mut c.borrow_mut()));
    *scroll = BodyScroll::default();
}

fn client_size(h: HWND) -> (i32, i32) {
    let mut rc = RECT::default();
    unsafe { _ = GetClientRect(h, &mut rc) };
    ((rc.right - rc.left).max(0), (rc.bottom - rc.top).max(0))
}

/// Keep the first `max_n` header lines. Anything past that is joined onto the last line and ellipsized.
pub(crate) fn cap_lines(mut lines: Vec<String>, max_n: usize, budget: usize) -> Vec<String> {
    if max_n == 0 {
        return Vec::new();
    }
    if lines.len() <= max_n {
        return lines;
    }
    let extra = lines.split_off(max_n - 1);
    let joined = extra.join(" · ");
    lines.push(ellipsize(&joined, budget));
    lines
}

fn band(name: &str, facts: &FileFacts, width: i32, height: i32, dpi: i32, fh: i32) -> (Vec<String>, Vec<String>, i32, i32, i32, i32) {
    let s = |v: i32| v * dpi / 96;
    let pad = s(8).max(4);
    let icon = s(16).max(12);
    let line = (fh + s(2)).max(icon);
    let text_w = (width - pad * 2 - icon - s(6)).max(s(40));
    let budget = header_char_budget(text_w, fh.max(1)).max(8);
    let room = (height - s(32)).max(line);
    let max_rows = (room / line).clamp(1, 6) as usize;
    let rows = cap_lines(header_lines(name, &facts.fields(), budget), max_rows, budget);
    let exif = if facts.exif.is_empty() {
        Vec::new()
    } else {
        let parts: Vec<String> = facts.exif.iter().map(|(k, v)| format!("{k} {v}")).collect();
        let left = max_rows.saturating_sub(rows.len()).max(1).min(3);
        cap_lines(wrap_fields(&parts, budget), left, budget)
    };
    let mut h = pad + line * rows.len() as i32 + pad / 2;
    if !exif.is_empty() {
        h += s(2) + line * exif.len() as i32;
    }
    h = h.min((height - s(28)).max(line + pad));
    (rows, exif, h, line, pad, icon)
}

fn shown_name(slot: &Slot) -> String {
    if !slot.title.is_empty() { slot.title.clone() } else { slot.facts.name.clone() }
}

fn has_text(slot: &Slot) -> bool {
    matches!(slot.body, Some(Body::Text { .. } | Body::Document { .. }))
}

fn total_line(total: Total) -> String {
    match total {
        Total::None => String::new(),
        Total::Pending => tf(crate::Key::FolderTotal, &[("size", "…")]),
        Total::Ready { bytes, partial: false } => tf(crate::Key::FolderTotal, &[("size", &crate::human(bytes))]),
        Total::Ready { bytes, partial: true } => tf(crate::Key::FolderTotalPartial, &[("size", &crate::human(bytes))]),
        Total::Skipped => tr(crate::Key::FolderTotalSkipped).to_string(),
    }
}

fn shown_folder(slot: &Slot) -> bool {
    slot.kind == Kind::Shown && slot.folder
}

fn list_head<'a>(slot: &'a Slot) -> &'a str {
    match &slot.body {
        Some(Body::List { head, .. }) => head.as_str(),
        _ => "",
    }
}

/// Facts for the one folder block: attribute fields, the listing summary, and the async total.
fn folder_block_facts(slot: &Slot) -> FolderFacts {
    let total = total_line(slot.total);
    folder_fact_lines(&shown_name(slot), &slot.facts.fields(), list_head(slot), &total)
}

/// Header height. A shown folder is the single block. A file keeps the attribute band.
fn slot_head_height(slot: &Slot, width: i32, pane_h: i32, dpi: i32, fh: i32) -> i32 {
    if shown_folder(slot) {
        folder_chrome(folder_block_facts(slot).lines.len(), pane_h, dpi, fh).height
    } else {
        let name = shown_name(slot);
        let (_, _, head, ..) = band(&name, &slot.facts, width, pane_h, dpi, fh);
        head
    }
}

fn join_child(root: &str, name: &str) -> Option<String> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['\\', '/']) {
        return None;
    }
    Some(if root.ends_with(['\\', '/']) { format!("{root}{name}") } else { format!("{root}\\{name}") })
}

fn in_rect(r: RECT, x: i32, y: i32) -> bool {
    r.right > r.left && r.bottom > r.top && x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

unsafe fn focused_file(i: usize) -> (String, String) {
    if super::native::showing(i) {
        return super::native::focused_names(i).unwrap_or_default();
    }
    let Some(fv) = super::filelist::rows_at(i) else { return (String::new(), String::new()) };
    let idx = fv.focused().unwrap_or(-1);
    if idx < 0 {
        return (String::new(), String::new());
    }
    let Ok(it) = fv.item_at(idx) else { return (String::new(), String::new()) };
    let name = it.GetDisplayName(SIGDN_NORMALDISPLAY).ok().map(|p| pwstr(p)).unwrap_or_default();
    let path = it.GetDisplayName(SIGDN_FILESYSPATH).ok().map(|p| pwstr(p)).unwrap_or_default();
    let title = if name.is_empty() { path.rsplit(['\\', '/']).next().unwrap_or("").to_string() } else { name };
    (path, title)
}

/// Selection moved, or the active pane changed. The timer is reset, so a held arrow
/// does not start a handler until the highlight rests.
pub(crate) unsafe fn note_preview(i: usize) {
    let (on, active, main) = app(|a| (a.s.preview_on, a.s.active, a.main));
    if !on || i != active || main.0.is_null() {
        return;
    }
    SetTimer(Some(main), TIMER_PREVIEW, PREVIEW_DELAY_MS, None);
}

/// The pane just became visible and has nothing loaded. Arm the same short delay.
pub(crate) unsafe fn arm_preview() {
    let (on, i, h) = app(|a| (a.s.preview_on, a.s.active, a.preview_hwnd));
    if !on || h.0.is_null() {
        return;
    }
    let idle_now = slots().get(&key_of(h)).is_none_or(idle);
    if idle_now {
        note_preview(i);
    }
}

/// Status-timer backup for a selection change the shell did not report, and a late
/// focus grab by a handler the user has not clicked.
pub(crate) unsafe fn poll_preview() {
    let (on, i, h) = app(|a| (a.s.preview_on, a.s.active, a.preview_hwnd));
    if !on || h.0.is_null() {
        return;
    }
    give_back(h);
    let (path, _) = focused_file(i);
    let same = slots().get(&key_of(h)).is_some_and(|s| s.path == path);
    if !same {
        note_preview(i);
    }
}

pub(crate) unsafe fn run_preview(force: bool) {
    let (on, i, h, main) = app(|a| (a.s.preview_on, a.s.active, a.preview_hwnd, a.main));
    if !on || h.0.is_null() {
        return;
    }
    _ = KillTimer(Some(main), TIMER_PREVIEW);
    let (bw, bh) = client_size(h);
    // A zero-size plate must not be recorded as Opening: the next poll would then skip it.
    if bw < 8 || bh < 8 {
        return;
    }
    let (path, title) = focused_file(i);
    let key = key_of(h);
    if !force {
        let skip = slots().get(&key).is_some_and(|s| {
            s.path == path && matches!(s.kind, Kind::Opening | Kind::Handler | Kind::Shown | Kind::Empty)
        });
        if skip {
            return;
        }
    }
    let focus = GetFocus();
    let inside = focus == h || IsChild(h, focus).as_bool();
    let gen = {
        let mut map = slots();
        let slot = map.entry(key).or_default();
        cancel_walk(slot);
        reset_scroll(&mut slot.scroll);
        slot.gen = slot.gen.wrapping_add(1).max(1);
        slot.path = path.clone();
        slot.title = title;
        slot.facts = FileFacts::default();
        slot.body = None;
        slot.big = None;
        slot.folder = false;
        slot.total = Total::None;
        slot.sel = None;
        slot.anchor = 0;
        slot.hot = Btn::None;
        slot.hit = Hit::default();
        slot.bar_drag = None;
        slot.return_focus = !inside;
        slot.kind = if path.is_empty() { Kind::Empty } else { Kind::Opening };
        slot.media_fallback = false;
        slot.gen
    };
    drop_host(key);
    if path.is_empty() {
        super::media::close(h);
        _ = InvalidateRect(Some(h), None, false);
        return;
    }
    // Show the picture under the current header before MFPlay binds the renderer.
    // Waiting for the preview job left the child hidden and this rect solid black.
    // Audio and video always try the player first. A handler starts only if that open fails.
    place_head(h);
    if media_playback_for(&path, false) {
        super::media::open_bound(h, &path, Some(pane_video_dest(h)), gen);
        follow_media_failure(h, gen);
    } else {
        super::media::close(h);
    }
    enqueue(Work { hwnd: key, gen, path, w: bw, h: bh, skip_handler: false });
    _ = InvalidateRect(Some(h), None, false);
}

/// Path the preview pane is showing. Empty when the pane is hidden or has no item.
pub(crate) fn preview_path() -> String {
    let (on, h) = app(|a| (a.s.preview_on, a.preview_hwnd));
    if !on || h.0.is_null() {
        return String::new();
    }
    slots().get(&key_of(h)).map(|slot| slot.path.clone()).unwrap_or_default()
}

/// `off`, `idle`, `opening`, `handler`, `shown`, or `empty`.
pub(crate) fn preview_phase() -> &'static str {
    let (on, h) = app(|a| (a.s.preview_on, a.preview_hwnd));
    if !on || h.0.is_null() {
        return "off";
    }
    match slots().get(&key_of(h)).map(|slot| slot.kind) {
        Some(Kind::Idle) => "idle",
        Some(Kind::Opening) => "opening",
        Some(Kind::Handler) => "handler",
        Some(Kind::Shown) => "shown",
        Some(Kind::Empty) => "empty",
        None => "idle",
    }
}

pub(crate) unsafe fn preview_clear() {
    let (h, main) = app(|a| (a.preview_hwnd, a.main));
    if !main.0.is_null() {
        _ = KillTimer(Some(main), TIMER_PREVIEW);
    }
    if h.0.is_null() {
        return;
    }
    super::media::close(h);
    let key = key_of(h);
    let stop = {
        let mut map = slots();
        let Some(slot) = map.get_mut(&key) else { return };
        if idle(slot) {
            return;
        }
        cancel_walk(slot);
        reset_scroll(&mut slot.scroll);
        slot.gen = slot.gen.wrapping_add(1).max(1);
        slot.kind = Kind::Idle;
        slot.path.clear();
        slot.title.clear();
        slot.facts = FileFacts::default();
        slot.body = None;
        slot.big = None;
        slot.folder = false;
        slot.total = Total::None;
        slot.sel = None;
        slot.anchor = 0;
        slot.return_focus = false;
        slot.tid = 0;
        slot.zoom = 1.0;
        true
    };
    if stop {
        jobs().remove(&key);
        drop_host(key);
        super::media::close(h);
        _ = InvalidateRect(Some(h), None, false);
    }
}

/// Theme changed under a live handler. Drawn bodies pick the palette up on the next paint.
/// A handler was started with the old colours, so it is opened again.
pub(crate) unsafe fn retint_preview() {
    let h = app(|a| a.preview_hwnd);
    if h.0.is_null() || !IsWindow(Some(h)).as_bool() {
        return;
    }
    let dark = DARK_ON.load(Ordering::Relaxed);
    super::theme_hwnd(h, dark);
    let host = slots().get(&key_of(h)).map(|s| s.host).unwrap_or(0);
    if host != 0 {
        super::theme_hwnd(HWND(host as _), dark);
    }
    super::media::sync_theme(h);
    let handler = slots().get(&key_of(h)).is_some_and(|s| s.kind == Kind::Handler);
    if handler {
        run_preview(true);
    } else {
        _ = InvalidateRect(Some(h), None, true);
    }
}

fn enqueue(job: Work) {
    WORKER.call_once(|| {
        let _ = std::thread::Builder::new().name("maguro-preview".into()).spawn(|| worker_loop());
    });
    jobs().insert(job.hwnd, job);
    JOB_CV.notify_one();
}

fn worker_loop() {
    loop {
        let job = {
            let mut q = jobs();
            while q.is_empty() {
                q = JOB_CV.wait(q).unwrap_or_else(|e| e.into_inner());
            }
            let key = *q.keys().next().unwrap();
            q.remove(&key).unwrap()
        };
        if !current(job.hwnd, job.gen) {
            continue;
        }
        let ready = std::panic::catch_unwind(AssertUnwindSafe(|| produce(&job))).unwrap_or(Ready::Miss);
        if !current(job.hwnd, job.gen) {
            continue;
        }
        deliver(job.hwnd, job.gen, ready);
    }
}

fn current(hwnd: isize, gen: u64) -> bool {
    slots().get(&hwnd).is_some_and(|s| s.gen == gen)
}

fn deliver(hwnd: isize, gen: u64, ready: Ready) {
    ready_box().insert(hwnd, (gen, ready));
    unsafe { _ = PostMessageW(Some(HWND(hwnd as _)), WM_PREVIEW_READY, WPARAM(gen as usize), LPARAM(0)) };
}

fn produce(job: &Work) -> Ready {
    let meta_fs = match std::fs::metadata(&job.path) {
        Ok(m) => m,
        Err(_) => return Ready::Miss,
    };
    let is_dir = meta_fs.is_dir();
    let len = meta_fs.len();
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let started = com.is_ok();
    let ready = std::panic::catch_unwind(AssertUnwindSafe(|| unsafe { produce_com(job, is_dir, len) })).unwrap_or(Ready::Miss);
    if started {
        unsafe { CoUninitialize() };
    }
    ready
}

unsafe fn produce_com(job: &Work, is_dir: bool, _len: u64) -> Ready {
    // `content` chooses Maguro's renderer or any registered preview handler. `plain` is set
    // once a handler has already failed, so this does not ask the shell twice.
    let req = PeekReq {
        path: job.path.clone(),
        w: job.w.max(1),
        h: job.h.max(1),
        hwnd: 0,
        plain: job.skip_handler,
    };
    let body = content(&req);
    if let Body::Handler(clsid) = body {
        let facts = meta(&job.path, None);
        return Ready::Handler { clsid, facts };
    }
    let facts = meta(&job.path, Some(&body));
    // A UNC icon factory can stall on a dead share. The header still has the small system icon.
    let big = if is_dir && !job.path.starts_with(r"\\") { shell_pic(&job.path, 96, 96, SIIGBF_ICONONLY) } else { None };
    Ready::Shown { body, facts, big, folder: is_dir }
}

fn take_ready(hwnd: isize, gen: u64) -> Option<Ready> {
    let mut box_ = ready_box();
    match box_.get(&hwnd) {
        Some((g, _)) if *g == gen => box_.remove(&hwnd).map(|(_, r)| r),
        _ => None,
    }
}

fn publish_total(hwnd: isize, gen: u64, stat: DirTotals) {
    let mut box_ = totals();
    match box_.get(&hwnd) {
        Some((g, _)) if *g > gen => {}
        _ => {
            box_.insert(hwnd, (gen, stat));
        }
    }
}

unsafe fn arm_total(h: HWND, gen: u64) {
    let key = key_of(h);
    let path = {
        let map = slots();
        let Some(slot) = map.get(&key) else { return };
        if !slot.folder || slot.gen != gen {
            return;
        }
        slot.path.clone()
    };
    if path.is_empty() {
        return;
    }
    let root = is_volume_root(&path);
    let place = classify_ui(&path);
    let network = app(|a| a.s.folder_sizes_network);
    if !preview_walk(root, place, network) {
        if let Some(slot) = slots().get_mut(&key) {
            if slot.gen == gen {
                slot.total = Total::Skipped;
            }
        }
        return;
    }
    if let Some(st) = cached_stat(&path) {
        if let Some(slot) = slots().get_mut(&key) {
            if slot.gen == gen {
                slot.total = Total::Ready { bytes: st.bytes, partial: st.partial };
            }
        }
        return;
    }
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut map = slots();
        let Some(slot) = map.get_mut(&key) else { return };
        if slot.gen != gen {
            return;
        }
        if let Some(old) = slot.cancel.replace(cancel.clone()) {
            old.store(true, Ordering::Relaxed);
        }
        slot.total = Total::Pending;
    }
    let hwnd = h.0 as isize;
    let path2 = path;
    let _ = std::thread::Builder::new().name("maguro-preview-size".into()).spawn(move || {
        let stop = || cancel.load(Ordering::Relaxed);
        let paused = || crate::COPYING.load(Ordering::Relaxed) > 0;
        let mut tick = |_: u64, _: bool| {};
        let got = dir_totals(Path::new(&path2), &stop, &paused, &mut tick, DIR_STACK_CAP);
        if stop() {
            return;
        }
        let Some(t) = got else { return };
        if stop() {
            return;
        }
        remember_stat(&path2, t.bytes, t.files, t.folders, t.partial);
        publish_total(key, gen, t);
        _ = PostMessageW(Some(HWND(hwnd as _)), WM_PREVIEW_TOTAL, WPARAM(gen as usize), LPARAM(0));
    });
}

unsafe fn on_total(h: HWND, gen: u64) {
    let key = key_of(h);
    let stat = {
        let box_ = totals();
        box_.get(&key).and_then(|(g, t)| (*g == gen).then_some(*t))
    };
    let Some(stat) = stat else { return };
    if let Some(slot) = slots().get_mut(&key) {
        if slot.gen == gen && slot.folder {
            slot.total = Total::Ready { bytes: stat.bytes, partial: stat.partial };
        }
    }
    _ = InvalidateRect(Some(h), None, false);
}

static DROP_BUSY: AtomicBool = AtomicBool::new(false);

unsafe fn drop_host(key: isize) {
    if DROP_BUSY.swap(true, Ordering::SeqCst) {
        let (tid, ctl) = {
            let map = slots();
            match map.get(&key) {
                Some(slot) => (slot.tid, slot.ctl.clone()),
                None => (0, None),
            }
        };
        if let Some(ctl) = ctl {
            ctl.unload.store(true, Ordering::Release);
            if tid != 0 {
                _ = PostThreadMessageW(tid, WM_HOST_UNLOAD, WPARAM(0), LPARAM(0));
            }
        }
        return;
    }
    let (host, tid, ctl) = {
        let mut map = slots();
        let Some(slot) = map.get_mut(&key) else {
            DROP_BUSY.store(false, Ordering::SeqCst);
            return;
        };
        let host = slot.host;
        let tid = slot.tid;
        slot.tid = 0;
        slot.host = 0;
        let ctl = slot.ctl.take();
        (host, tid, ctl)
    };
    release_host_window(ctl, HWND(host as _), tid);
    DROP_BUSY.store(false, Ordering::SeqCst);
}

unsafe fn give_back(h: HWND) {
    let want = slots().get(&key_of(h)).is_some_and(|s| s.return_focus);
    if !want {
        return;
    }
    let f = GetFocus();
    if f == h || IsChild(h, f).as_bool() {
        let i = app(|a| a.s.active);
        focus_view(i);
    }
}

unsafe fn place_head(h: HWND) {
    let (dpi, fh) = app(|a| (a.dpi, a.fh));
    let (w, ht) = client_size(h);
    let key = key_of(h);
    if let Some(slot) = slots().get_mut(&key) {
        slot.head_h = slot_head_height(slot, w, ht, dpi, fh);
    }
}

unsafe fn body_rect(h: HWND) -> RECT {
    let mut rc = RECT::default();
    _ = GetClientRect(h, &mut rc);
    let head = slots().get(&key_of(h)).map(|s| s.head_h).unwrap_or(0).min((rc.bottom - rc.top).max(0));
    rc.top += head;
    rc
}

unsafe fn on_ready(h: HWND, gen: u64) {
    let key = key_of(h);
    if !current(key, gen) {
        return;
    }
    let Some(ready) = take_ready(key, gen) else { return };
    match ready {
        Ready::Handler { clsid, facts } => {
            let path = {
                let mut map = slots();
                let Some(slot) = map.get_mut(&key) else { return };
                if slot.gen != gen {
                    return;
                }
                slot.facts = facts;
                slot.body = None;
                slot.folder = false;
                slot.path.clone()
            };
            if path.is_empty() || !current(key, gen) {
                return;
            }
            // The handler fills the plate. Stop a player opened on the early guess.
            super::media::close(h);
            place_head(h);
            start_host(h, gen, clsid, path);
        }
        Ready::Shown { body, facts, big, folder } => {
            let keep_handler = slots().get(&key).is_some_and(|s| s.gen == gen && s.media_fallback);
            if keep_handler {
                // The handler fallback already owns this file. Refresh the attribute
                // header and leave the host window where it is.
                if let Some(slot) = slots().get_mut(&key) {
                    if slot.gen == gen {
                        slot.facts = facts;
                        slot.big = big;
                        slot.folder = false;
                    }
                }
                place_head(h);
                sync_host(h);
                _ = InvalidateRect(Some(h), None, false);
                return;
            }
            {
                let mut map = slots();
                if let Some(slot) = map.get_mut(&key) {
                    if slot.gen == gen {
                        cancel_walk(slot);
                        reset_scroll(&mut slot.scroll);
                        slot.kind = Kind::Shown;
                        slot.body = Some(body);
                        slot.facts = facts;
                        slot.big = big;
                        slot.folder = folder;
                        slot.total = Total::None;
                        slot.sel = None;
                        slot.anchor = 0;
                    }
                }
            }
            drop_host(key);
            if folder {
                arm_total(h, gen);
            }
            // The total line is part of the folder block, so measure after it is armed.
            place_head(h);
            give_back(h);
            // Facts make the header taller. Move the picture before the paint, or the
            // child still covers the new lines and WS_CLIPCHILDREN never draws them.
            // The worker declined a handler. If the early guess did not start playback, start it now.
            if super::media::covers(h) {
                place_media(h);
            } else {
                let again = slots().get(&key).map(|s| s.path.clone()).unwrap_or_default();
                if !again.is_empty() && media_playback_for(&again, false) {
                    super::media::open_bound(h, &again, Some(pane_video_dest(h)), gen);
                    follow_media_failure(h, gen);
                }
            }
            _ = InvalidateRect(Some(h), None, false);
        }
        Ready::Miss => on_ready_miss(h, gen),
    }
}

unsafe fn start_host(h: HWND, gen: u64, clsid: GUID, path: String) {
    let key = key_of(h);
    if !current(key, gen) {
        return;
    }
    drop_host(key);
    let body = body_rect(h);
    let w = (body.right - body.left).max(1);
    let ht = (body.bottom - body.top).max(1);
    let style = WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN;
    let Ok(win) = CreateWindowExW(WINDOW_EX_STYLE(0), w!("MaguroPreviewHost"), w!(""), style, body.left, body.top, w, ht, Some(h), None, None, None) else {
        clear_media_fallback(key, gen);
        enqueue(Work { hwnd: key, gen, path, w, h: ht, skip_handler: true });
        return;
    };
    let ctl = HostCtl::fresh();
    {
        let mut map = slots();
        let Some(slot) = map.get_mut(&key) else {
            drop(map);
            _ = DestroyWindow(win);
            clear_media_fallback(key, gen);
            return;
        };
        if slot.gen != gen {
            drop(map);
            _ = DestroyWindow(win);
            clear_media_fallback(key, gen);
            return;
        }
        slot.host = win.0 as isize;
        slot.ctl = Some(ctl.clone());
        slot.area_w = w;
        slot.area_h = ht;
        slot.seq = slot.seq.wrapping_add(1);
    }
    let (hwnd, popup, area) = (win.0 as isize, h.0 as isize, RECT { left: 0, top: 0, right: w, bottom: ht });
    let again = path.clone();
    if std::thread::Builder::new().name("maguro-preview-host".into()).spawn(move || host_thread(gen, clsid, path, hwnd, popup, area, ctl)).is_err() {
        if let Some(slot) = slots().get_mut(&key) {
            if let Some(ctl) = slot.ctl.take() {
                ctl.done.store(true, Ordering::Release);
            }
        }
        drop_host(key);
        clear_media_fallback(key, gen);
        enqueue(Work { hwnd: key, gen, path: again, w, h: ht, skip_handler: true });
    }
}

fn clear_media_fallback(key: isize, gen: u64) {
    if let Some(slot) = slots().get_mut(&key) {
        if slot.gen == gen {
            slot.media_fallback = false;
        }
    }
}

/// Media Foundation refused this file. Start the registered handler, or leave the info view.
/// A generation that is no longer current is ignored.
unsafe fn follow_media_failure(h: HWND, view_gen: u64) {
    let Some(fail) = super::media::take_open_failure(h) else { return };
    let key = key_of(h);
    if !current(key, view_gen) {
        return;
    }
    match media_failure_follow(&fail.path, fail.view_gen, view_gen) {
        MediaFollow::Handler(clsid) => {
            if let Some(slot) = slots().get_mut(&key) {
                if slot.gen == view_gen {
                    slot.media_fallback = true;
                }
            }
            start_host(h, view_gen, clsid, fail.path);
        }
        MediaFollow::Info | MediaFollow::Ignore => {}
    }
}

unsafe fn host_thread(gen: u64, clsid: GUID, path: String, hwnd: isize, popup: isize, area: RECT, ctl: Arc<HostCtl>) {
    let _done = HostDone(ctl.clone());
    let tid = GetCurrentThreadId();
    let key = popup;
    {
        let mut map = slots();
        if let Some(slot) = map.get_mut(&key) {
            if slot.gen == gen {
                slot.tid = tid;
            }
        }
    }
    let _com = ComUninit(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() });
    let h = HWND(hwnd as _);
    let mut session = HandlerSession { ph: None, host: h };
    let mut keep = || current(key, gen) && !ctl.unload.load(Ordering::Acquire);
    // Posted after Unload so the UI never waits on this thread from inside the thread's SendMessage.
    let mut tell_fail = false;
    unsafe {
        let mut prime = MSG::default();
        // The queue has to exist before DoPreview, or a size posted during startup is lost.
        _ = PeekMessageW(&mut prime, None, WM_PREVIEW_SIZE, WM_PREVIEW_SIZE, PM_NOREMOVE);
        if !keep() {
            return;
        }
        let popup_hwnd = HWND(popup as _);
        match host_handler(h, &clsid, &path, area) {
            Ok(ph) => {
                session.ph = Some(ph);
                if keep() {
                    let pid = remember_handler_pid(h, &ctl);
                    let fg = foreground_process();
                    if should_reclaim(fg, pid, GetCurrentProcessId()) {
                        _ = PostMessageW(Some(popup_hwnd), WM_PREVIEW_RECLAIM, WPARAM(gen as usize), LPARAM(0));
                    }
                    _ = PostMessageW(Some(popup_hwnd), WM_PREVIEW_HOSTED, WPARAM(gen as usize), LPARAM(1));
                    let mut seen = 0u64;
                    let ph = session.ph.as_ref().unwrap();
                    let end = drive_host(ph, h, WM_PREVIEW_SIZE, &mut keep, |ph| apply_host_rect(ph, key, gen, &mut seen));
                    if end == HostRun::Failed && keep() {
                        tell_fail = true;
                    }
                }
            }
            Err(_) => {
                if keep() {
                    tell_fail = true;
                }
            }
        }
    }
    drop(session);
    if tell_fail {
        note_handler_failure(&path);
        unsafe { _ = PostMessageW(Some(HWND(popup as _)), WM_PREVIEW_HOSTED, WPARAM(gen as usize), LPARAM(0)) };
    }
    {
        let mut map = slots();
        if let Some(slot) = map.get_mut(&key) {
            if slot.tid == tid {
                slot.tid = 0;
            }
        }
    }
}

unsafe fn apply_host_rect(ph: &IPreviewHandler, key: isize, gen: u64, seen: &mut u64) -> Result<()> {
    let Some((seq, w, ht)) = ({
        let map = slots();
        map.get(&key).and_then(|s| (s.gen == gen && s.area_w > 0 && s.area_h > 0).then_some((s.seq, s.area_w, s.area_h)))
    }) else {
        return Ok(());
    };
    if seq == *seen {
        return Ok(());
    }
    *seen = seq;
    let area = RECT { left: 0, top: 0, right: w, bottom: ht };
    ph.SetRect(&area)
}

unsafe fn sync_host(h: HWND) {
    let key = key_of(h);
    let (host, gen) = {
        let map = slots();
        let Some(slot) = map.get(&key) else { return };
        (slot.host, slot.gen)
    };
    let host = HWND(host as _);
    if host.0.is_null() || !IsWindow(Some(host)).as_bool() {
        return;
    }
    place_head(h);
    let body = body_rect(h);
    let w = (body.right - body.left).max(1);
    let ht = (body.bottom - body.top).max(1);
    _ = SetWindowPos(host, None, body.left, body.top, w, ht, SWP_NOZORDER | SWP_NOACTIVATE);
    let tid = {
        let mut map = slots();
        let Some(slot) = map.get_mut(&key) else { return };
        if slot.gen != gen {
            return;
        }
        slot.area_w = w;
        slot.area_h = ht;
        slot.seq = slot.seq.wrapping_add(1);
        slot.tid
    };
    if tid != 0 {
        _ = PostThreadMessageW(tid, WM_PREVIEW_SIZE, WPARAM(gen as usize), LPARAM(0));
    }
}

unsafe fn on_hosted(h: HWND, gen: u64, ok: bool) {
    let key = key_of(h);
    if !current(key, gen) {
        return;
    }
    if ok {
        if let Some(slot) = slots().get_mut(&key) {
            if slot.gen == gen {
                slot.kind = Kind::Handler;
                if let Some(ctl) = slot.ctl.clone() {
                    ctl.loading.store(false, Ordering::Release);
                }
            }
        }
        let host = slots().get(&key).map(|s| s.host).unwrap_or(0);
        if let Some(ctl) = slots().get(&key).and_then(|s| s.ctl.clone()) {
            if host != 0 {
                _ = remember_handler_pid(HWND(host as _), &ctl);
            }
            let fg = foreground_process();
            if should_reclaim(fg, ctl.handler_pid.load(Ordering::Acquire), GetCurrentProcessId()) {
                let main = app(|a| a.main);
                if !main.0.is_null() {
                    reclaim_foreground(main);
                }
            }
        }
        give_back(h);
        _ = InvalidateRect(Some(h), None, false);
        return;
    }
    if DROP_BUSY.load(Ordering::SeqCst) {
        return;
    }
    if let Some(path) = slots().get(&key).map(|s| s.path.clone()) {
        note_handler_failure(&path);
    }
    drop_host(key);
    let (path, w, ht) = {
        let map = slots();
        let Some(slot) = map.get(&key) else { return };
        (slot.path.clone(), slot.area_w.max(1), slot.area_h.max(1))
    };
    if path.is_empty() {
        on_ready_miss(h, gen);
        return;
    }
    // The handler failed. For audio and video, Media Foundation was already tried,
    // so the information view is what remains. Other types fall back to Maguro's own preview.
    place_head(h);
    clear_media_fallback(key, gen);
    if let Some(slot) = slots().get_mut(&key) {
        if slot.gen == gen {
            slot.kind = Kind::Opening;
        }
    }
    enqueue(Work { hwnd: key, gen, path, w, h: ht, skip_handler: true });
}

unsafe fn on_ready_miss(h: HWND, gen: u64) {
    let key = key_of(h);
    if let Some(slot) = slots().get_mut(&key) {
        if slot.gen == gen {
            slot.kind = Kind::Empty;
            slot.body = None;
            slot.big = None;
        }
    }
    drop_host(key);
    give_back(h);
    _ = InvalidateRect(Some(h), None, false);
}

fn copy_source(slot: &Slot) -> Option<String> {
    match &slot.body {
        Some(Body::Text { text, .. }) => {
            let lines = slot.scroll.layout.as_ref().map(|l| l.2.as_slice()).unwrap_or(&[]);
            Some(selected_text(text, lines, slot.sel))
        }
        Some(Body::Document { text, .. }) => Some(text.clone()),
        _ => None,
    }
}

fn pane_zoom(h: HWND) -> f64 {
    slots().get(&key_of(h)).map(|s| s.zoom).unwrap_or(1.0)
}

fn pane_zoomable(slot: &Slot) -> bool {
    matches!(slot.body, Some(Body::Text { .. } | Body::Document { .. } | Body::Table { .. } | Body::List { .. } | Body::Pic(_) | Body::Pages { .. }))
}

unsafe fn nudge_pane_zoom(h: HWND, new_z: f64) {
    let key = key_of(h);
    let changed = {
        let mut map = slots();
        let Some(slot) = map.get_mut(&key) else { return };
        if !pane_zoomable(slot) {
            return;
        }
        let old = zoom_or_fit(slot.zoom);
        let new_z = zoom_or_fit(new_z);
        if (old - new_z).abs() < 1e-12 {
            return;
        }
        let factor = new_z / old;
        slot.zoom = new_z;
        slot.scroll.y = ((slot.scroll.y as f64) * factor).round().max(0.0) as i32;
        slot.scroll.x = ((slot.scroll.x as f64) * factor).round().max(0.0) as i32;
        slot.scroll.layout = None;
        true
    };
    if changed {
        _ = InvalidateRect(Some(h), None, false);
    }
}

unsafe fn select_all_preview(h: HWND) {
    let changed = {
        let mut map = slots();
        let Some(slot) = map.get_mut(&key_of(h)) else { return };
        if !matches!(slot.body, Some(Body::Text { .. })) {
            return;
        }
        slot.sel = Some((1, usize::MAX));
        true
    };
    if changed {
        _ = InvalidateRect(Some(h), None, false);
    }
}

unsafe fn copy_preview(h: HWND) {
    let text = slots().get(&key_of(h)).and_then(copy_source);
    let Some(text) = text else {
        _ = MessageBeep(MB_ICONWARNING);
        return;
    };
    if text.is_empty() || !crate::copy_plain(&text) {
        _ = MessageBeep(MB_ICONWARNING);
    }
}

unsafe fn open_editor(path: &str) {
    if path.is_empty() {
        _ = MessageBeep(MB_ICONWARNING);
        return;
    }
    let file = HSTRING::from(path);
    let edit = ShellExecuteW(None, w!("edit"), &file, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
    if edit.0 as isize <= 32 {
        let open = ShellExecuteW(None, w!("open"), &file, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
        if open.0 as isize <= 32 {
            _ = MessageBeep(MB_ICONWARNING);
        }
    }
}

unsafe fn edit_preview(h: HWND) {
    let path = slots().get(&key_of(h)).map(|s| s.path.clone()).unwrap_or_default();
    open_editor(&path);
}

fn menu_point(h: HWND, lp: LPARAM) -> POINT {
    if lp.0 != -1 {
        return POINT { x: (lp.0 & 0xffff) as i16 as i32, y: ((lp.0 >> 16) & 0xffff) as i16 as i32 };
    }
    let mut rc = RECT::default();
    if unsafe { GetWindowRect(h, &mut rc) }.is_ok() {
        POINT { x: (rc.left + rc.right) / 2, y: (rc.top + rc.bottom) / 2 }
    } else {
        let mut pt = POINT::default();
        _ = unsafe { GetCursorPos(&mut pt) };
        pt
    }
}

unsafe fn preview_menu(h: HWND, lp: LPARAM) {
    let (path, text) = {
        let map = slots();
        let Some(slot) = map.get(&key_of(h)) else { return };
        if !has_text(slot) {
            return;
        }
        (slot.path.clone(), copy_source(slot))
    };
    let Ok(menu) = CreatePopupMenu() else { return };
    _ = AppendMenuW(menu, MF_STRING, CMD_COPY, &HSTRING::from(tr(crate::Key::CopyText)));
    _ = AppendMenuW(menu, MF_STRING, CMD_EDIT, &HSTRING::from(tr(crate::Key::OpenInEditor)));
    let pt = menu_point(h, lp);
    let pick = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_LEFTALIGN | TPM_TOPALIGN, pt.x, pt.y, None, h, None).0 as usize;
    _ = PostMessageW(Some(h), WM_NULL, WPARAM(0), LPARAM(0));
    _ = DestroyMenu(menu);
    match pick {
        CMD_COPY => {
            if text.as_ref().is_none_or(|t| t.is_empty()) || !crate::copy_plain(text.as_deref().unwrap_or("")) {
                _ = MessageBeep(MB_ICONWARNING);
            }
        }
        CMD_EDIT => open_editor(&path),
        _ => {}
    }
}

unsafe fn open_row(h: HWND, x: i32, y: i32) {
    let (dpi, fh) = app(|a| (a.dpi, a.fh));
    let jump = {
        let map = slots();
        let Some(slot) = map.get(&key_of(h)) else { return };
        if !slot.folder || in_rect(slot.hit.copy, x, y) || in_rect(slot.hit.edit, x, y) {
            return;
        }
        let Some(Body::List { rows, .. }) = slot.body.as_ref() else { return };
        let rh = row_h(fh, dpi);
        let Some(i) = list_row_at(slot.scroll.y, slot.hit.body.top, y, rh, rows.len()) else { return };
        let name = rows[i].name.clone();
        join_child(&slot.path, &name)
    };
    let Some(path) = jump else { return };
    let i = app(|a| a.s.active);
    if navigate(i, &path) {
        focus_view(i);
    } else {
        _ = MessageBeep(MB_ICONWARNING);
    }
}

fn line_at(slot: &Slot, y: i32) -> Option<usize> {
    if !matches!(slot.body, Some(Body::Text { .. })) {
        return None;
    }
    if y < slot.hit.body.top || y >= slot.hit.body.bottom {
        return None;
    }
    let lines = &slot.scroll.layout.as_ref()?.2;
    line_no_at(lines, slot.scroll.y, slot.hit.body.top, y)
}

unsafe fn scroll_by(h: HWND, dy: i32, dx: i32) {
    if let Some(slot) = slots().get_mut(&key_of(h)) {
        slot.scroll.y = nudge(slot.scroll.y, slot.scroll.max_y, dy);
        slot.scroll.x = slot.scroll.x.saturating_add(dx).max(0);
    }
    _ = InvalidateRect(Some(h), None, false);
}

unsafe fn press_bar(h: HWND, x: i32, y: i32) -> bool {
    let key = key_of(h);
    let mut map = slots();
    let Some(slot) = map.get_mut(&key) else { return false };
    if !in_rect(slot.hit.bar, x, y) && !in_rect(slot.hit.thumb, x, y) {
        return false;
    }
    match bar_hit(slot.hit.bar, slot.hit.thumb, x, y) {
        BarHit::Thumb => {
            slot.bar_drag = Some(y - slot.hit.thumb.top);
            drop(map);
            _ = SetCapture(h);
            true
        }
        BarHit::Track => {
            let page = slot.scroll.page_h.max(1);
            slot.scroll.y = page_toward(slot.scroll.y, slot.scroll.max_y, slot.hit.thumb.top, slot.hit.thumb.bottom - slot.hit.thumb.top, y, page);
            drop(map);
            _ = InvalidateRect(Some(h), None, false);
            true
        }
        BarHit::None => false,
    }
}

unsafe fn drag_bar(h: HWND, y: i32) {
    let key = key_of(h);
    let mut map = slots();
    let Some(slot) = map.get_mut(&key) else { return };
    let Some(off) = slot.bar_drag else { return };
    let travel = (slot.hit.bar.bottom - slot.hit.bar.top - (slot.hit.thumb.bottom - slot.hit.thumb.top)).max(0);
    if travel <= 0 {
        return;
    }
    let top = (y - off).clamp(slot.hit.bar.top, slot.hit.bar.bottom - (slot.hit.thumb.bottom - slot.hit.thumb.top));
    slot.scroll.y = thumb_scroll(top - slot.hit.bar.top, travel, slot.scroll.max_y);
    drop(map);
    _ = InvalidateRect(Some(h), None, false);
}

pub(crate) extern "system" fn preview_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    crate::crash::catch_wnd(AssertUnwindSafe(|| preview_proc_inner(h, msg, wp, lp)))
}

fn preview_proc_inner(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        bind_hwnd(h);
        match msg {
            WM_NCHITTEST if crate::nchit_passes_to_splitter(h, lp) => return LRESULT(HTTRANSPARENT as isize),
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => paint_preview(h),
            WM_SIZE => {
                sync_host(h);
                place_media(h);
            }
            WM_TIMER if wp.0 == super::media::TIMER_MEDIA => {
                super::media::tick(h);
                if super::media::take_relayout(h) {
                    place_media(h);
                    super::media::repaint_header(h);
                }
            }
            super::media::WM_MEDIA => {
                super::media::on_posted(h);
                let gen = slots().get(&key_of(h)).map(|s| s.gen).unwrap_or(0);
                follow_media_failure(h, gen);
                if super::media::take_relayout(h) {
                    place_media(h);
                    super::media::repaint_header(h);
                }
            }
            WM_MOUSEACTIVATE => {
                if let Some(slot) = slots().get_mut(&key_of(h)) {
                    slot.return_focus = false;
                }
                return DefWindowProcW(h, msg, wp, lp);
            }
            WM_LBUTTONDOWN => {
                let (x, y) = lp_xy(lp);
                if super::media::pointer_down(h, x, y) || press_at(h, x, y) {
                    return LRESULT(0);
                }
            }
            WM_MOUSEMOVE => {
                let (x, y) = lp_xy(lp);
                if super::media::pointer_move(h, x, y) {
                    // Seek or volume drag owns the pointer.
                } else if slots().get(&key_of(h)).is_some_and(|s| s.bar_drag.is_some()) {
                    drag_bar(h, y);
                } else {
                    drag_sel(h, y);
                    hover_btn(h, x, y);
                }
            }
            WM_LBUTTONUP | WM_CAPTURECHANGED => {
                if msg == WM_CAPTURECHANGED {
                    super::media::pointer_cancel(h);
                }
                let media = msg == WM_LBUTTONUP && super::media::pointer_up(h);
                if let Some(slot) = slots().get_mut(&key_of(h)) {
                    slot.bar_drag = None;
                }
                if media {
                    return LRESULT(0);
                }
                if msg == WM_LBUTTONUP && GetCapture() == h {
                    _ = ReleaseCapture();
                }
            }
            WM_LBUTTONDBLCLK => {
                let (x, y) = lp_xy(lp);
                open_row(h, x, y);
            }
            WM_MOUSEWHEEL => {
                let raw = (wp.0 >> 16) as i16 as i32;
                let ctrl = (wp.0 & 0xffff) as u32 & MK_CONTROL.0 != 0;
                if ctrl && !super::media::covers(h) {
                    nudge_pane_zoom(h, zoom_factor(pane_zoom(h), raw));
                } else if !ctrl {
                    let px = app(|a| -raw * a.fh * 3 / 120);
                    let shift = (wp.0 & 0xffff) as u32 & MK_SHIFT.0 != 0;
                    if shift { scroll_by(h, 0, -px) } else { scroll_by(h, px, 0) };
                }
            }
            WM_KEYDOWN => {
                let k = VIRTUAL_KEY(wp.0 as u16);
                let repeat = lp.0 & (1 << 30) != 0;
                let ctrl = GetAsyncKeyState(VK_CONTROL.0 as i32) < 0;
                let shift = GetAsyncKeyState(VK_SHIFT.0 as i32) < 0;
                let alt = GetAsyncKeyState(VK_MENU.0 as i32) < 0;
                // Space is free here, so it pauses. Plain arrows still scroll the card.
                // Zoom and select stay available once the player is not covering the pane.
                if super::media::covers(h) {
                    if let Some(cmd) = super::media::media_key(k.0, shift, ctrl, alt, false) {
                        super::media::command(h, cmd, repeat);
                        return LRESULT(0);
                    }
                }
                let page = slots().get(&key_of(h)).map(|s| s.scroll.page_h.max(1)).unwrap_or(1);
                let line = app(|a| a.fh.max(1) * 3);
                if !super::media::covers(h) && ctrl && !alt && zoom_cmd(k.0).is_some_and(|cmd| {
                    nudge_pane_zoom(h, zoom_after(pane_zoom(h), cmd));
                    true
                }) {
                } else if !super::media::covers(h) && ctrl && k == VIRTUAL_KEY(b'A' as u16) {
                    select_all_preview(h);
                } else if !super::media::covers(h) && ctrl && k == VIRTUAL_KEY(b'C' as u16) {
                    copy_preview(h);
                } else {
                    match k {
                        VK_NEXT => scroll_by(h, page, 0),
                        VK_PRIOR => scroll_by(h, -page, 0),
                        VK_HOME => scroll_by(h, i32::MIN, 0),
                        VK_END => scroll_by(h, i32::MAX, 0),
                        VK_DOWN => scroll_by(h, line, 0),
                        VK_UP => scroll_by(h, -line, 0),
                        VK_RIGHT => scroll_by(h, 0, line),
                        VK_LEFT => scroll_by(h, 0, -line),
                        _ => return DefWindowProcW(h, msg, wp, lp),
                    }
                }
            }
            WM_CONTEXTMENU => preview_menu(h, lp),
            WM_PREVIEW_READY => on_ready(h, wp.0 as u64),
            WM_PREVIEW_HOSTED => on_hosted(h, wp.0 as u64, lp.0 != 0),
            WM_PREVIEW_RECLAIM => {
                let main = app(|a| a.main);
                if !main.0.is_null() {
                    reclaim_foreground(main);
                }
                give_back(h);
            }
            WM_PREVIEW_TOTAL => on_total(h, wp.0 as u64),
            WM_DESTROY => preview_clear(),
            _ => return DefWindowProcW(h, msg, wp, lp),
        }
        LRESULT(0)
    }
}

fn lp_xy(lp: LPARAM) -> (i32, i32) {
    ((lp.0 & 0xffff) as i16 as i32, ((lp.0 >> 16) & 0xffff) as i16 as i32)
}

unsafe fn press_at(h: HWND, x: i32, y: i32) -> bool {
    if press_bar(h, x, y) {
        return true;
    }
    let act = {
        let map = slots();
        let Some(slot) = map.get(&key_of(h)) else { return false };
        if in_rect(slot.hit.copy, x, y) {
            Btn::Copy
        } else if in_rect(slot.hit.edit, x, y) {
            Btn::Edit
        } else if line_at(slot, y).is_some() {
            Btn::None
        } else {
            return false;
        }
    };
    match act {
        Btn::Copy => {
            copy_preview(h);
            true
        }
        Btn::Edit => {
            edit_preview(h);
            true
        }
        Btn::None => {
            if let Some(slot) = slots().get_mut(&key_of(h)) {
                if let Some(no) = line_at(slot, y) {
                    slot.anchor = no;
                    slot.sel = None;
                    drop(slot);
                    _ = SetCapture(h);
                    return true;
                }
            }
            false
        }
    }
}

unsafe fn drag_sel(h: HWND, y: i32) {
    if GetCapture() != h {
        return;
    }
    let changed = {
        let mut map = slots();
        let Some(slot) = map.get_mut(&key_of(h)) else { return };
        if slot.anchor == 0 || slot.bar_drag.is_some() {
            return;
        }
        let Some(no) = line_at(slot, y) else { return };
        let next = (no != slot.anchor).then_some((slot.anchor, no));
        let changed = next != slot.sel;
        slot.sel = next;
        changed
    };
    if changed {
        _ = InvalidateRect(Some(h), None, false);
    }
}

unsafe fn hover_btn(h: HWND, x: i32, y: i32) {
    let next = {
        let map = slots();
        let Some(slot) = map.get(&key_of(h)) else { return };
        if in_rect(slot.hit.copy, x, y) {
            Btn::Copy
        } else if in_rect(slot.hit.edit, x, y) {
            Btn::Edit
        } else {
            Btn::None
        }
    };
    let changed = {
        let mut map = slots();
        let Some(slot) = map.get_mut(&key_of(h)) else { return };
        let changed = slot.hot != next;
        slot.hot = next;
        changed
    };
    if changed {
        _ = InvalidateRect(Some(h), None, false);
    }
}

unsafe fn paint_preview(h: HWND) {
    // Move or hide the video child before BeginPaint. WS_CLIPCHILDREN would otherwise
    // skip header lines the child still covers, and SWP_NOREDRAW would not ask for another paint.
    place_media(h);
    let key = key_of(h);
    let (font, dpi, fh, accent, ilist) = app(|a| (a.font, a.dpi, a.fh, a.s.accent_now(), a.ilist.clone()));
    let mut sync = false;
    buffered(h, |dc, rc| {
        let mut map = slots();
        let Some(slot) = map.get_mut(&key) else {
            fill(dc, rc, pal().bg);
            text(dc, rc, tr(crate::Key::NoPreview), font, pal().sub, DT_CENTER);
            return;
        };
        let s = |v: i32| v * dpi / 96;
        fill(dc, rc, pal().bg);
        // A folder is one block (large icon, name once, each fact once). A file keeps the attribute band.
        let (mut y, pad) = if shown_folder(slot) {
            paint_folder_head(dc, rc, slot, font, dpi, fh, ilist.as_ref())
        } else {
            let name = shown_name(slot);
            let (rows, exif, head, line, pad, icon) = band(&name, &slot.facts, rc.right - rc.left, rc.bottom - rc.top, dpi, fh);
            if head != slot.head_h {
                slot.head_h = head;
                sync = slot.kind == Kind::Handler && slot.host != 0;
            }
            let bar = RECT { left: rc.left, top: rc.top, right: rc.right, bottom: (rc.top + head).min(rc.bottom) };
            fill(dc, bar, pal().card);
            if let Some(il) = &ilist {
                if slot.facts.icon >= 0 {
                    if let Ok(ico) = il.GetIcon(slot.facts.icon, ILD_NORMAL.0) {
                        let y = bar.top + pad + (line - icon) / 2;
                        _ = DrawIconEx(dc, bar.left + pad, y, ico, icon, icon, 0, None, DI_NORMAL);
                        _ = DestroyIcon(ico);
                    }
                }
            }
            let faces = PANE_FACES.with(|c| pview::fonts(&mut c.borrow_mut(), dpi, font));
            let text_left = bar.left + pad + icon + s(6);
            for (i, row) in rows.iter().enumerate() {
                let top = bar.top + pad + i as i32 * line;
                let r = RECT { left: text_left, top, right: bar.right - pad, bottom: top + line };
                let face = if i == 0 { faces[1] } else { font };
                let ink = if i == 0 { pal().text } else { pal().sub };
                text(dc, r, row, face, ink, DT_LEFT | DT_VCENTER);
            }
            if !exif.is_empty() {
                let top0 = bar.top + pad + rows.len() as i32 * line + s(2);
                for (i, row) in exif.iter().enumerate() {
                    let top = top0 + i as i32 * line;
                    let r = RECT { left: text_left, top, right: bar.right - pad, bottom: top + line };
                    text(dc, r, row, font, accent, DT_LEFT | DT_VCENTER);
                }
            }
            fill(dc, RECT { top: bar.bottom.saturating_sub(1), bottom: bar.bottom, ..bar }, pal().line);
            (bar.bottom, pad)
        };
        slot.hit.copy = RECT::default();
        slot.hit.edit = RECT::default();
        if slot.kind == Kind::Shown && has_text(slot) {
            let bh = s(22).max(fh);
            let gap = s(6);
            let copy_lbl = tr(crate::Key::CopyText);
            let edit_lbl = tr(crate::Key::OpenInEditor);
            let copy_w = pview::text_w(dc, copy_lbl, font) + s(16);
            let edit_w = pview::text_w(dc, edit_lbl, font) + s(16);
            let row = RECT { left: rc.left + pad, top: y + s(4), right: rc.right - pad, bottom: y + s(4) + bh };
            let stack = copy_w + gap + edit_w > row.right - row.left;
            let (c, e) = if stack {
                let c = RECT { right: (row.left + copy_w).min(row.right), bottom: row.top + bh, ..row };
                let e = RECT { top: c.bottom + s(4), bottom: c.bottom + s(4) + bh, right: (row.left + edit_w).min(row.right), ..row };
                (c, e)
            } else {
                let c = RECT { right: row.left + copy_w, ..row };
                let e = RECT { left: c.right + gap, right: c.right + gap + edit_w, ..row };
                (c, e)
            };
            paint_btn(dc, c, copy_lbl, font, slot.hot == Btn::Copy, accent);
            paint_btn(dc, e, edit_lbl, font, slot.hot == Btn::Edit, accent);
            slot.hit.copy = c;
            slot.hit.edit = e;
            y = e.bottom + s(4);
        }
        let gutter = s(12);
        let body = RECT { left: rc.left + pad, top: y, right: (rc.right - gutter).max(rc.left + pad), bottom: rc.bottom };
        slot.hit.body = body;
        if super::media::covers(h) && slot.kind != Kind::Handler {
            let area = RECT { left: rc.left, top: y, right: rc.right, bottom: rc.bottom };
            let (content, bar) = super::media::split_content(area, dpi);
            if super::media::has_video(h) {
                fill(dc, content, pal().bg);
                // Same rect place_media published before BeginPaint. A taller header
                // moves the child; it is not kept hidden until the preview job finishes.
                let dest = super::media::video_dest(RECT { bottom: rc.bottom, top: rc.top, ..rc }, y, dpi);
                super::media::queue_place(h, dest);
            } else {
                match slot.body.as_ref() {
                    Some(Body::Card { icon, rows }) => paint_card(dc, content, icon.as_ref(), rows, font, dpi),
                    _ => text(dc, content, tr(crate::Key::OpeningPreview), font, pal().sub, DT_CENTER),
                }
            }
            super::media::paint_transport(dc, h, bar, font, dpi, accent);
        } else {
        match slot.kind {
            Kind::Handler => fill(dc, RECT { top: y, ..rc }, pal().card),
            Kind::Opening => text(dc, body, tr(crate::Key::OpeningPreview), font, pal().sub, DT_CENTER),
            Kind::Empty | Kind::Idle => text(dc, body, tr(crate::Key::NoPreview), font, pal().sub, DT_CENTER),
            Kind::Shown => {
                let gen = slot.gen as usize;
                let sel = slot.sel;
                let zoom = zoom_or_fit(slot.zoom);
                let (zfont, zowned) = pview::font_at_zoom(font, zoom);
                PANE_FACES.with(|c| {
                    let faces = &mut *c.borrow_mut();
                    match slot.body.as_ref() {
                    Some(Body::Text { text: t, kind, cut }) => {
                        pview::paint_text(&mut slot.scroll, dc, body, gen, t, *kind, *cut, zfont, dpi, None, sel, accent, faces);
                    }
                    Some(Body::Document { pic, text: t, cut }) => {
                        pview::paint_text(&mut slot.scroll, dc, body, gen, t, TextKind::Document, *cut, zfont, dpi, pic.as_ref(), None, 0, faces);
                    }
                    Some(Body::Table { rows, cut }) => pview::paint_table(&mut slot.scroll, dc, body, rows, *cut, zfont, dpi, faces),
                    Some(Body::List { rows, .. }) => pview::paint_list(&mut slot.scroll, dc, body, rows, zfont, dpi),
                    Some(Body::Pic(p)) => paint_fit(dc, body, p, zoom, &mut slot.scroll),
                    Some(Body::Pages { pages, total }) => paint_pages(&mut slot.scroll, dc, body, pages, *total, zfont, dpi, zoom),
                    Some(Body::Card { icon, rows }) => {
                        paint_card(dc, body, icon.as_ref(), rows, font, dpi);
                    }
                    Some(Body::Handler(_)) | None => text(dc, body, tr(crate::Key::NoPreview), font, pal().sub, DT_CENTER),
                    }
                });
                if zowned {
                    delete_font(zfont);
                }
                paint_bar(dc, rc, body, slot, dpi, accent);
            }
        }
        }
    });
    super::media::apply_place(h);
    if sync {
        sync_host(h);
    }
}

/// Video child follows the area under the attribute header. Called on size, and before a paint.
/// The child is shown as soon as that rect has area, including while the header is still
/// only the file name. Hiding it until the preview job finished left a solid black fill.
unsafe fn place_media(h: HWND) {
    if !super::media::has_video(h) {
        return;
    }
    place_head(h);
    let dest = pane_video_dest(h);
    if !super::media::reveal_video(dest) {
        super::media::hide_video(h);
        return;
    }
    super::media::queue_place(h, dest);
    super::media::apply_place(h);
}

unsafe fn pane_video_dest(h: HWND) -> RECT {
    let mut rc = RECT::default();
    let _ = GetClientRect(h, &mut rc);
    let dpi = app(|a| a.dpi);
    let head = slots().get(&key_of(h)).map(|s| s.head_h).unwrap_or(0);
    super::media::video_dest(rc, head, dpi)
}

unsafe fn paint_btn(dc: HDC, r: RECT, label: &str, font: HFONT, hot: bool, accent: u32) {
    fill(dc, r, if hot { blend(pal().card, accent, 0.22) } else { pal().card });
    frame(dc, r, 1, if hot { accent } else { pal().line });
    text(dc, r, label, font, pal().text, DT_CENTER | DT_VCENTER);
}

/// One folder block. The large icon, the name, and each fact are drawn once.
/// The returned bottom is `head_h` below the top, which is where the file list and `body_rect` start.
/// A missing jumbo icon falls back to the system icon so a UNC folder still has a mark.
unsafe fn paint_folder_head(dc: HDC, rc: RECT, slot: &mut Slot, font: HFONT, dpi: i32, fh: i32, ilist: Option<&IImageList>) -> (i32, i32) {
    let facts = folder_block_facts(slot);
    let pane_h = (rc.bottom - rc.top).max(0);
    let chrome = folder_chrome(facts.lines.len(), pane_h, dpi, fh);
    slot.head_h = chrome.height;
    let pad = chrome.pad;
    let bottom = (rc.top + chrome.height).min(rc.bottom);
    if bottom <= rc.top {
        return (rc.top, pad);
    }
    let band = RECT { left: rc.left, top: rc.top, right: rc.right, bottom };
    fill(dc, band, blend(pal().card, pal().bg, 0.35));
    let s = |v: i32| v * dpi / 96;
    let icon_top = rc.top + pad;
    let side = chrome.icon.min((bottom - icon_top).max(0));
    if side > 0 {
        if let Some(p) = &slot.big {
            let k = (side as f32 / p.w.max(1) as f32).min(side as f32 / p.h.max(1) as f32).min(1.0);
            let (w, h) = ((p.w as f32 * k) as i32, (p.h as f32 * k) as i32);
            if w > 0 && h > 0 {
                let x = rc.left + pad + (side - w) / 2;
                let y = icon_top + (side - h) / 2;
                blit_bgra(dc, RECT { left: x, top: y, right: x + w, bottom: y + h }, p.w, p.h, &p.bgra);
            }
        } else if let Some(il) = ilist {
            if slot.facts.icon >= 0 {
                if let Ok(ico) = il.GetIcon(slot.facts.icon, ILD_NORMAL.0) {
                    _ = DrawIconEx(dc, rc.left + pad, icon_top, ico, side, side, 0, None, DI_NORMAL);
                    _ = DestroyIcon(ico);
                }
            }
        }
    }
    let bold = PANE_FACES.with(|c| pview::fonts(&mut c.borrow_mut(), dpi, font)[1]);
    let left = rc.left + pad + side + s(8).max(4);
    let right = rc.right - pad;
    let mut y = rc.top + pad;
    if y + chrome.line <= bottom {
        let name = shown_name(slot);
        text(dc, RECT { left, top: y, right, bottom: y + chrome.line }, &name, bold, pal().text, DT_LEFT | DT_VCENTER);
        y += chrome.line;
    }
    for (i, line) in facts.lines.iter().enumerate() {
        if y + chrome.line > bottom {
            break;
        }
        let ink = if facts.total_at == Some(i) { pal().text } else { pal().sub };
        text(dc, RECT { left, top: y, right, bottom: y + chrome.line }, line, font, ink, DT_LEFT | DT_VCENTER);
        y += chrome.line;
    }
    fill(dc, RECT { top: bottom.saturating_sub(1), bottom, ..band }, pal().line);
    (bottom, pad)
}

/// Same letterbox as Quick Look ([`image_fit_px`]): up or down, aspect kept. Zoom is a multiple of that fit.
unsafe fn paint_fit(dc: HDC, area: RECT, p: &Pix, zoom: f64, scroll: &mut BodyScroll) {
    let bw = (area.right - area.left).max(1);
    let bh = (area.bottom - area.top).max(1);
    let (fw, fh) = image_fit_px(p.w, p.h, bw, bh);
    let (w, h) = (scaled(fw, zoom), scaled(fh, zoom));
    scroll.page_w = bw;
    scroll.page_h = bh;
    scroll.max_x = w.saturating_sub(bw).max(0);
    scroll.max_y = h.saturating_sub(bh).max(0);
    scroll.x = scroll.x.clamp(0, scroll.max_x);
    scroll.y = scroll.y.clamp(0, scroll.max_y);
    let x = if w <= bw { area.left + (bw - w) / 2 } else { area.left - scroll.x };
    let y = if h <= bh { area.top + (bh - h) / 2 } else { area.top - scroll.y };
    blit_bgra(dc, RECT { left: x, top: y, right: x + w, bottom: y + h }, p.w, p.h, &p.bgra);
}

unsafe fn paint_pages(scroll: &mut BodyScroll, dc: HDC, area: RECT, pages: &[Pix], total: u32, font: HFONT, dpi: i32, zoom: f64) {
    let s = |v: i32| v * dpi / 96;
    let gap = s(12);
    let width = (area.right - area.left).max(1);
    let mut boxes = Vec::with_capacity(pages.len());
    let mut y = s(8);
    for p in pages {
        let k = (width as f32 * 0.92 / p.w.max(1) as f32).min(1.0) * zoom as f32;
        let (w, h) = ((p.w as f32 * k) as i32, (p.h as f32 * k) as i32);
        boxes.push((y, w.max(1), h.max(1)));
        y += h.max(1) + gap;
    }
    let more = (pages.len() as u32) < total;
    if more {
        y += s(28);
    }
    pview::clamp_scroll(scroll, y, (area.bottom - area.top).max(0));
    let widest = boxes.iter().map(|(_, w, _)| *w).max().unwrap_or(0);
    scroll.page_w = width.max(1);
    scroll.max_x = (widest - width).max(0);
    scroll.x = scroll.x.clamp(0, scroll.max_x);
    let sy = scroll.y;
    let sx = scroll.x;
    for (p, (top, w, h)) in pages.iter().zip(boxes.iter().copied()) {
        let top = area.top + top - sy;
        if top + h < area.top || top > area.bottom {
            continue;
        }
        let x = if w <= width { area.left + (width - w) / 2 } else { area.left - sx };
        blit_bgra(dc, RECT { left: x, top, right: x + w, bottom: top + h }, p.w, p.h, &p.bgra);
        frame(dc, RECT { left: x - 1, top: top - 1, right: x + w + 1, bottom: top + h + 1 }, 1, pal().line);
    }
    if more {
        let top = area.top + y - s(28) - sy;
        let label = format!("{} {} / {}", tr(crate::Key::RenderingPages), pages.len(), total);
        text(dc, RECT { left: area.left, top, right: area.right, bottom: top + s(24) }, &label, font, pal().sub, DT_CENTER);
    }
}

unsafe fn paint_bar(dc: HDC, rc: RECT, body: RECT, slot: &mut Slot, dpi: i32, accent: u32) {
    let s = |v: i32| v * dpi / 96;
    slot.hit.bar = RECT::default();
    slot.hit.thumb = RECT::default();
    let content = slot.scroll.max_y.saturating_add(slot.scroll.page_h);
    let view = slot.scroll.page_h;
    let track = RECT { left: rc.right - s(10), top: body.top + s(2), right: rc.right - s(3), bottom: body.bottom - s(2) };
    let span = track.bottom - track.top;
    let Some(lay) = bar_layout(content, view, track.top, span, s(24).max(8), slot.scroll.y) else { return };
    let thumb = RECT { left: track.left, top: lay.thumb_top, right: track.right, bottom: lay.thumb_top + lay.thumb_h };
    let (track_c, thumb_c) = bar_rgb(pal().bg, pal().text, accent, slot.bar_drag.is_some());
    fill(dc, track, track_c);
    fill(dc, thumb, thumb_c);
    slot.hit.bar = track;
    slot.hit.thumb = thumb;
}

pub(crate) extern "system" fn preview_host_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    crate::crash::catch_wnd(AssertUnwindSafe(|| preview_host_proc_inner(h, msg, wp, lp)))
}

fn preview_host_proc_inner(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        bind_hwnd(h);
        match msg {
            WM_NCHITTEST if crate::nchit_passes_to_splitter(h, lp) => return LRESULT(HTTRANSPARENT as isize),
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let font = app(|a| a.font);
                buffered(h, |dc, rc| {
                    fill(dc, rc, pal().card);
                    text(dc, rc, tr(crate::Key::OpeningPreview), font, pal().sub, DT_CENTER);
                });
            }
            _ => return DefWindowProcW(h, msg, wp, lp),
        }
        LRESULT(0)
    }
}

#[cfg(test)]
mod tests {
    use super::{band, cap_lines, folder_block_facts, folder_chrome, slot_head_height, Kind, Slot, Total};
    use crate::pane::preview::{Body, ListItem, TextKind};

    #[test]
    fn header_caps_extra_lines() {
        let lines = vec!["name".into(), "type".into(), "size".into(), "date".into()];
        let out = cap_lines(lines, 2, 40);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0], "name");
        assert!(out[1].contains("type") && out[1].contains("date"));
    }

    #[test]
    fn child_paths_reject_separators() {
        assert_eq!(super::join_child(r"C:\Work", "notes"), Some(r"C:\Work\notes".into()));
        assert_eq!(super::join_child(r"C:\Work\", "notes"), Some(r"C:\Work\notes".into()));
        assert_eq!(super::join_child(r"C:\Work", r"a\b"), None);
        assert_eq!(super::join_child(r"C:\Work", ".."), None);
    }

    #[test]
    fn folder_preview_is_one_block_and_a_file_keeps_its_band() {
        let mut folder = Slot::default();
        folder.kind = Kind::Shown;
        folder.folder = true;
        folder.title = "Photos".into();
        folder.facts.name = "Photos".into();
        folder.facts.type_name = "File folder".into();
        folder.facts.extra = "2 folders, 10 files, 1.2 MB".into();
        folder.facts.modified = "Modified 2026-11-01".into();
        folder.facts.created = "Created 2026-01-01".into();
        folder.body = Some(Body::List { head: "2 folders, 10 files, 1.2 MB".into(), rows: vec![ListItem { name: "a.jpg".into(), size: "1 KB".into(), date: String::new() }] });
        folder.total = Total::Pending;
        let facts = folder_block_facts(&folder);
        assert_eq!(
            facts.lines,
            vec![
                "File folder".to_string(),
                "2 folders, 10 files, 1.2 MB".to_string(),
                "Modified 2026-11-01".to_string(),
                "Created 2026-01-01".to_string(),
                "Total …".to_string(),
            ]
        );
        assert_eq!(facts.total_at, Some(4));
        let height = slot_head_height(&folder, 280, 640, 96, 16);
        assert_eq!(height, folder_chrome(facts.lines.len(), 640, 96, 16).height);

        let mut file = Slot::default();
        file.kind = Kind::Shown;
        file.facts.name = "notes.txt".into();
        file.facts.type_name = "Text Document".into();
        file.facts.size = "4 KB".into();
        file.facts.modified = "Modified 2026-11-01".into();
        file.body = Some(Body::Text { text: "hi".into(), kind: TextKind::Plain, cut: false });
        let file_h = slot_head_height(&file, 280, 640, 96, 16);
        let (_, _, band_h, ..) = band("notes.txt", &file.facts, 280, 640, 96, 16);
        assert_eq!(file_h, band_h);
        assert_ne!(file_h, height);
    }
}
