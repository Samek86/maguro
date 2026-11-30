//! Disk-usage tool window. One top-level window, owned by the main Maguro window.
//!
//! The left side is a drive forest: every drive is listed, unanalyzed folders are dim,
//! and analyzed folders show size against the covering analysis root. Rows are built
//! only for the open branches. The centre is a dense per-extension mosaic of the folder
//! on screen. Layout and the offscreen bitmap run on a worker thread. A leaf of at
//! least 3 px gets a light top/left edge and a dark bottom/right edge. Folder groups
//! are a 1 px darker outline, not a solid fill. The legend sits to the right of the
//! map, or under it when the window is narrow.
//!
//! Click a leaf or a folder frame to select it, expand the left tree to its folder,
//! and dim the rest of the map around that folder. A file click names the file in the status line.
//! Right-click a map item or a tree row to select it the same way, then open a menu with
//! Open in Maguro, Show in Explorer, and copy path, then Explorer file ops and our Recycle Bin
//! delete, then Properties.
//! Double-click a folder to zoom in. Double-click a file to open it. Hover uses the
//! `WM_MOUSEMOVE` lParam. The title and the top-bar path follow `Ui.nav.view`.
//! Refresh or F5 rescans the covering analysis root and keeps the current folder when it still exists.
//! Esc or the close box abandons a scan immediately and destroys the window, without waiting for the worker.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Instant;

use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::ShellExecuteW;

use crate::px;
use super::drives::{self, DriveSeed};
use super::forest::{self, SpaceState};
use super::kind::{self, Group};
use super::menu::scan_target_strs;
use super::model::{self, Live};
use super::scan;
use super::tree::{self, ForestRow, Listing, SpaceInfo};
use super::treemap::{self, Highlight, Mosaic};
use crate::imports::*;

const WM_DISK_DONE: u32 = WM_APP + 120;
const WM_DISK_MAP: u32 = WM_APP + 121;
const WM_DISK_DELETED: u32 = WM_APP + 122;
const WM_DISK_SPACE: u32 = WM_APP + 123;
const WM_DISK_LISTING: u32 = WM_APP + 124;
const ID_DISK_OPEN: usize = 0x8101;
const ID_DISK_DELETE: usize = 0x8102;
const ID_DISK_COPY: usize = 0x8103;
const ID_DISK_EXPLORER: usize = 0x8104;
const TIMER_POLL: usize = 1;
const TIMER_REVEAL: usize = 3;
const TIMER_RENDER: usize = 4;
const TIP_TOOL: usize = 62;
/// While a scan is still walking, don't start a new mosaic on every progress tick.
const RENDER_GAP_MS: u128 = 800;
const SCAN_MAP_GAP_MS: u128 = 1000;
const CLASS: PCWSTR = w!("MaguroDiskUsage");

#[derive(Clone, Copy, PartialEq, Eq)]
enum Btn {
    Back,
    Up,
    Refresh,
    Cancel,
}

#[derive(Clone, Copy, PartialEq)]
enum Hot {
    None,
    Btn(Btn),
    Split,
    Row(u32),
    Expand(u32),
    File { id: u32, rect: RECT, size: u64 },
    Folder { id: u32, rect: RECT, size: u64 },
    Legend(usize),
    Blank,
}

type TreeRow = ForestRow;

#[derive(Clone)]
enum LegendKind {
    Ext(String),
    Group(Group),
}

#[derive(Clone)]
struct LegendItem {
    kind: LegendKind,
    label: String,
    size: u64,
    pct: String,
    color: u32,
    rect: RECT,
}

#[derive(Clone)]
struct Geom {
    back: RECT,
    up: RECT,
    refresh: RECT,
    cancel: RECT,
    path: RECT,
    status: RECT,
    list: RECT,
    head: RECT,
    rows: RECT,
    legend: RECT,
    split: RECT,
    map: RECT,
    row_h: i32,
    indent: i32,
    glyph: i32,
    size_w: i32,
    bar_w: i32,
    legend_items: Vec<LegendItem>,
}

struct MapPic {
    bmp: HBITMAP,
    w: i32,
    h: i32,
    mosaic: Arc<Mosaic>,
    layout_ms: u32,
    paint_ms: u32,
    leaves: u32,
    rects: u32,
}

struct Reveal {
    pane: usize,
    name: String,
    left: u8,
}

#[derive(Clone)]
struct Cache {
    rev: u64,
    view: u32,
    w: i32,
    h: i32,
    expand_gen: u64,
    rows: Vec<TreeRow>,
    view_size: u64,
    root_size: u64,
    files: u64,
    folders: u64,
    bytes: u64,
    partial: bool,
    errors: u32,
    unmeasured: Option<u64>,
    split_q: i32,
    geom: Geom,
}

struct Scan {
    gen: u64,
    cancel: Arc<AtomicBool>,
    live: Arc<RwLock<Live>>,
    started: Instant,
    done: AtomicBool,
    elapsed_ms: AtomicU64,
    files: AtomicU64,
    folders: AtomicU64,
    bytes: AtomicU64,
    partial: AtomicBool,
}

/// Committed analysis the map is showing. Staging scans live in `Ui.scan` until they finish.
struct Active {
    root: String,
    live: Arc<RwLock<Live>>,
}

struct SideInbox {
    spaces: Mutex<Vec<drives::SpaceResult>>,
    listings: Mutex<Vec<(u64, String, Option<Vec<String>>)>>,
}

fn side_inbox() -> &'static SideInbox {
    static SLOT: OnceLock<SideInbox> = OnceLock::new();
    SLOT.get_or_init(|| SideInbox { spaces: Mutex::new(Vec::new()), listings: Mutex::new(Vec::new()) })
}

struct Ui {
    hwnd: HWND,
    pane: usize,
    root: String,
    nav: model::ViewNav,
    expanded: HashSet<u32>,
    expand_gen: u64,
    selected: Option<u32>,
    selected_folder: Option<u32>,
    filter: Option<Highlight>,
    scroll: i32,
    split: f32,
    hot: Hot,
    down: Option<Btn>,
    split_drag: Option<i32>,
    tip: bool,
    track: bool,
    last_pt: Option<(i32, i32)>,
    reveal: Option<Reveal>,
    pending_delete: Option<String>,
    restore: Option<model::Restore>,
    gen: u64,
    scan: Option<Arc<Scan>>,
    active: Option<Active>,
    session: forest::Session,
    lives: HashMap<String, Arc<RwLock<Live>>>,
    drives: Vec<DriveSeed>,
    spaces: HashMap<String, SpaceInfo>,
    listings: HashMap<String, Listing>,
    expanded_paths: HashSet<String>,
    selected_path: Option<String>,
    live_snap: Option<model::LiveSnap>,
    opened_from_menu: Option<String>,
    reading: Arc<Mutex<String>>,
    space_cancel: Arc<AtomicBool>,
    pending_listings: Vec<String>,
    cache: Option<Cache>,
    ticket: Arc<AtomicU64>,
    highlight: Arc<Mutex<Option<Highlight>>>,
    map: Option<MapPic>,
    rendering: bool,
    rev_pending: bool,
    last_submit: Instant,
}

impl Ui {
    fn blank() -> Self {
        Self {
            hwnd: HWND::default(),
            pane: 0,
            root: String::new(),
            nav: model::ViewNav::new(),
            expanded: HashSet::new(),
            expand_gen: 0,
            selected: None,
            selected_folder: None,
            filter: None,
            scroll: 0,
            split: 0.32,
            hot: Hot::None,
            down: None,
            split_drag: None,
            tip: false,
            track: false,
            last_pt: None,
            reveal: None,
            pending_delete: None,
            restore: None,
            gen: 0,
            scan: None,
            active: None,
            session: forest::Session::new(),
            lives: HashMap::new(),
            drives: Vec::new(),
            spaces: HashMap::new(),
            listings: HashMap::new(),
            expanded_paths: HashSet::new(),
            selected_path: None,
            live_snap: None,
            opened_from_menu: None,
            reading: Arc::new(Mutex::new(String::new())),
            space_cancel: Arc::new(AtomicBool::new(false)),
            pending_listings: Vec::new(),
            cache: None,
            ticket: Arc::new(AtomicU64::new(1)),
            highlight: Arc::new(Mutex::new(None)),
            map: None,
            rendering: false,
            rev_pending: false,
            last_submit: Instant::now(),
        }
    }
}

struct Snap {
    cache: Option<Cache>,
    scan: Option<Arc<Scan>>,
    hot: Hot,
    down: Option<Btn>,
    selected: Option<u32>,
    folder: Option<u32>,
    filter: Option<Highlight>,
    path: String,
    scroll: i32,
    no_back: bool,
    no_up: bool,
    can_refresh: bool,
    cancelling: bool,
    reading: String,
    selected_path: Option<String>,
    rendering: bool,
    timings: Option<(u32, u32, u32, u32, i32, i32)>,
}

thread_local! {
    static UI: RefCell<Ui> = RefCell::new(Ui::blank());
}

pub(crate) unsafe fn open_current(owner: HWND) {
    let (pane, path) = crate::app(|a| {
        let i = a.s.active;
        (i, a.s.paths.get(i).cloned().unwrap_or_default())
    });
    open_pane_path(owner, pane, &path);
}

pub(crate) unsafe fn open_pane(owner: HWND, pane: usize) {
    let path = crate::app(|a| a.s.paths.get(pane).cloned().unwrap_or_default());
    open_pane_path(owner, pane, &path);
}

unsafe fn open_pane_path(owner: HWND, pane: usize, path: &str) {
    match scan_target_strs(&[], true, path) {
        Some(path) => open_root(owner, pane, &path),
        None => {
            let text = HSTRING::from(crate::tr(crate::Key::DiskNoPath));
            let _ = MessageBoxW(Some(owner), &text, w!("Maguro"), MB_OK | MB_ICONINFORMATION);
        }
    }
}

pub(crate) unsafe fn open_root(owner: HWND, pane: usize, path: &str) {
    let owner = main_owner(owner);
    ensure_class();
    let existing = UI.with(|u| u.borrow().hwnd);
    let hwnd = if !existing.0.is_null() && IsWindow(Some(existing)).as_bool() {
        let _ = ShowWindow(existing, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(existing);
        existing
    } else {
        let dpi = if owner.0.is_null() { 96 } else { GetDpiForWindow(owner).max(96) as i32 };
        let (ww, hh) = (px(dpi, 1100), px(dpi, 680));
        let (x, y) = place(owner, ww, hh);
        let style = WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN | WS_VISIBLE;
        let Ok(h) = CreateWindowExW(WINDOW_EX_STYLE(0), CLASS, w!("Maguro"), style, x, y, ww, hh, Some(owner), None, None, None) else {
            return;
        };
        UI.with(|u| {
            *u.borrow_mut() = Ui::blank();
            u.borrow_mut().hwnd = h;
        });
        crate::style_dialog_caption(h);
        crate::note_side(h);
        h
    };
    boot_window(hwnd, pane, path);
}

pub(crate) unsafe fn close() {
    let h = UI.with(|u| u.borrow().hwnd);
    if !h.0.is_null() && IsWindow(Some(h)).as_bool() {
        let _ = DestroyWindow(h);
    }
}

pub(crate) unsafe fn restyle() {
    let h = UI.with(|u| u.borrow().hwnd);
    if h.0.is_null() || !IsWindow(Some(h)).as_bool() {
        return;
    }
    crate::style_dialog_caption(h);
    apply_title();
    request_full(h, false);
    let _ = InvalidateRect(Some(h), None, false);
}

fn main_owner(owner: HWND) -> HWND {
    let main = crate::app(|a| a.main);
    if !main.0.is_null() && unsafe { IsWindow(Some(main)).as_bool() } { main } else { owner }
}

fn title_for(path: &str) -> String {
    crate::tf(crate::Key::DiskUsageTitle, &[("path", show_path(path))])
}

fn set_title(h: HWND, path: &str) {
    let title = title_for(path);
    unsafe { let _ = SetWindowTextW(h, &HSTRING::from(title)); }
}

/// Path of the folder on screen. The scan root stays in `u.root`.
fn view_path(u: &Ui) -> String {
    if let Some(path) = display_path(u) {
        return path;
    }
    u.selected_path.clone().unwrap_or_else(|| u.root.clone())
}

fn display_live(u: &Ui) -> Option<Arc<RwLock<Live>>> {
    if let Some(scan) = u.scan.as_ref() {
        if !scan.cancel.load(Ordering::Relaxed) {
            return Some(scan.live.clone());
        }
    }
    u.active.as_ref().map(|a| a.live.clone())
}

fn display_root(u: &Ui) -> String {
    if let Some(scan) = u.session.scanning.as_ref() {
        if !scan.cancelling {
            return scan.root.clone();
        }
    }
    u.active.as_ref().map(|a| a.root.clone()).unwrap_or_else(|| u.root.clone())
}

fn display_path(u: &Ui) -> Option<String> {
    let live = display_live(u)?;
    let root = display_root(u);
    if root.is_empty() {
        return None;
    }
    let g = read_live(&live)?;
    Some(g.path_in(u.nav.view, &root))
}

fn apply_title() {
    let (h, path) = UI.with(|u| {
        let u = u.borrow();
        (u.hwnd, view_path(&u))
    });
    if h.0.is_null() {
        return;
    }
    set_title(h, &path);
}

/// A posted mouse move arms leave-tracking. A sent `WM_MOUSEMOVE` must not: the cursor
/// is elsewhere, and `WM_MOUSELEAVE` would hide the tip that message just showed.
fn track_leave(from_send: bool) -> bool {
    !from_send
}

fn clear_filter(u: &mut Ui) {
    u.filter = None;
    if let Ok(mut hl) = u.highlight.lock() {
        *hl = None;
    }
}

fn show_path(path: &str) -> &str {
    path.strip_prefix(r"\\?\").unwrap_or(path)
}

fn leaf_name(path: &str) -> String {
    let trimmed = path.trim_end_matches('\\');
    trimmed.rsplit('\\').next().filter(|s| !s.is_empty()).unwrap_or(trimmed).to_string()
}

unsafe fn start_scan(hwnd: HWND, pane: usize, path: &str) {
    start_scan_with(hwnd, pane, path, None);
}

fn start_refresh(h: HWND) {
    let (pane, root, snap) = UI.with(|u| {
        let u = u.borrow();
        let selected = u.selected_path.clone().unwrap_or_else(|| view_path(&u));
        let root = forest::refresh_root(&u.session.analyses, &selected).map(str::to_string);
        let snap = root.as_ref().and_then(|root| {
            let live = u.lives.get(root)?;
            let g = read_live(live)?;
            Some(model::capture_restore(&g, &u.nav, u.selected, u.selected_folder, &u.expanded))
        });
        (u.pane, root, snap)
    });
    let Some(root) = root else { return };
    unsafe { start_scan_with(h, pane, &root, snap); }
}

unsafe fn start_scan_with(hwnd: HWND, pane: usize, path: &str, restore: Option<model::Restore>) {
    let cancel = Arc::new(AtomicBool::new(false));
    let live = Arc::new(RwLock::new(Live::new(&leaf_name(path))));
    let path = forest::canon_path(path);
    let gen = UI.with(|u| {
        let mut u = u.borrow_mut();
        if let Some(old) = u.scan.take() {
            old.cancel.store(true, Ordering::Relaxed);
        }
        let gen = u.session.begin_scan(&path);
        u.gen = gen;
        u.pane = pane;
        u.restore = restore;
        u.reading = Arc::new(Mutex::new(path.clone()));
        u.cache = None;
        drop_map(&mut u);
        u.ticket.fetch_add(1, Ordering::Relaxed);
        u.rendering = false;
        gen
    });
    let scan = Arc::new(Scan {
        gen,
        cancel: cancel.clone(),
        live: live.clone(),
        started: Instant::now(),
        done: AtomicBool::new(false),
        elapsed_ms: AtomicU64::new(0),
        files: AtomicU64::new(0),
        folders: AtomicU64::new(1),
        bytes: AtomicU64::new(0),
        partial: AtomicBool::new(false),
    });
    UI.with(|u| {
        u.borrow_mut().scan = Some(scan.clone());
    });
    apply_title();
    let _ = SetTimer(Some(hwnd), TIMER_POLL, 150, None);
    let path_buf = std::path::PathBuf::from(&path);
    let workers = scan::worker_count();
    let hwnd_bits = hwnd.0 as isize;
    let reading = UI.with(|u| u.borrow().reading.clone());
    std::thread::spawn(move || {
        let started = Instant::now();
        scan::fill(&live, &path_buf, &cancel, workers, &|dir| {
            if let Ok(mut g) = reading.lock() {
                *g = dir.to_string_lossy().into_owned();
            }
            if let Some(g) = model::try_read(&live) {
                scan.files.store(g.root_files(), Ordering::Relaxed);
                scan.folders.store(g.root_folders(), Ordering::Relaxed);
                scan.bytes.store(g.root_size(), Ordering::Relaxed);
                scan.partial.store(g.partial, Ordering::Relaxed);
            }
        });
        let ms = started.elapsed().as_millis() as u64;
        scan.elapsed_ms.store(ms, Ordering::Relaxed);
        scan.done.store(true, Ordering::Relaxed);
        let (files, folders, bytes, partial, errors) = live
            .read()
            .map(|g| (g.root_files(), g.root_folders(), g.root_size(), g.partial, g.errors))
            .unwrap_or_else(|e| {
                let g = e.into_inner();
                (g.root_files(), g.root_folders(), g.root_size(), g.partial, g.errors)
            });
        scan.files.store(files, Ordering::Relaxed);
        scan.folders.store(folders, Ordering::Relaxed);
        scan.bytes.store(bytes, Ordering::Relaxed);
        scan.partial.store(partial, Ordering::Relaxed);
        crate::crash::log(&scan::scan_log_line(
            &path_buf.display().to_string(),
            ms,
            files,
            folders,
            bytes,
            partial,
            cancel.load(Ordering::Relaxed),
            errors,
        ));
        unsafe {
            let hwnd = HWND(hwnd_bits as *mut std::ffi::c_void);
            if IsWindow(Some(hwnd)).as_bool() {
                let _ = PostMessageW(Some(hwnd), WM_DISK_DONE, WPARAM(gen as usize), LPARAM(0));
            }
        }
    });
    let _ = InvalidateRect(Some(hwnd), None, false);
}

fn apply_pending_restore() {
    UI.with(|u| {
        let mut u = u.borrow_mut();
        let Some(snap) = u.restore.take() else { return };
        let Some(live) = u.active.as_ref().map(|a| a.live.clone()) else { return };
        let Some(g) = read_live(&live) else { return };
        let (nav, selected, folder, expanded) = model::apply_restore(&g, &snap);
        u.nav = nav;
        u.selected = selected;
        u.selected_folder = folder;
        u.expanded = expanded;
        u.expand_gen = u.expand_gen.wrapping_add(1);
        u.cache = None;
        bind_selected_path(&mut u);
    });
}

fn bind_selected_path(u: &mut Ui) {
    if let Some(path) = u.selected_path.clone() {
        expand_paths_to(u, &path);
    } else if let Some(id) = u.selected_folder.or(u.selected) {
        if let Some(path) = live_path(u, id) {
            u.selected_path = Some(path);
        }
    }
}

fn live_path(u: &Ui, id: u32) -> Option<String> {
    let live = display_live(u)?;
    let root = display_root(u);
    let g = read_live(&live)?;
    Some(g.path_in(id, &root))
}

fn expand_paths_to(u: &mut Ui, path: &str) {
    for p in tree::expand_chain(path) {
        u.expanded_paths.insert(p);
    }
    u.expand_gen = u.expand_gen.wrapping_add(1);
    u.cache = None;
}


fn boot_window(hwnd: HWND, pane: usize, path: &str) {
    let path = forest::canon_path(path);
    UI.with(|u| {
        let mut u = u.borrow_mut();
        u.pane = pane;
        u.opened_from_menu = Some(path.clone());
        seed_drives(&mut u, &path);
        expand_paths_to(&mut u, &path);
        u.selected_path = Some(path.clone());
    });
    request_spaces(hwnd);
    unsafe { start_scan(hwnd, pane, &path); }
}

fn seed_drives(u: &mut Ui, boot: &str) {
    let mut drives = drives::letter_drives();
    drives::ensure_unc(&mut drives, boot);
    u.drives = drives;
}

fn abandon_scan() {
    UI.with(|u| {
        let mut u = u.borrow_mut();
        let _ = u.session.abandon();
        u.space_cancel.store(true, Ordering::Relaxed);
        if let Some(scan) = u.scan.take() {
            scan.cancel.store(true, Ordering::Relaxed);
        }
        u.cache = None;
    });
}

fn cancel_scan(h: HWND) {
    UI.with(|u| {
        let mut u = u.borrow_mut();
        u.session.request_cancel();
        let _ = u.session.abandon();
        if let Some(scan) = u.scan.take() {
            scan.cancel.store(true, Ordering::Relaxed);
        }
        u.cache = None;
        drop_map(&mut u);
        u.ticket.fetch_add(1, Ordering::Relaxed);
        u.rendering = false;
    });
    ensure_cache(h);
    if UI.with(|u| display_live(&u.borrow()).is_some()) {
        request_full(h, false);
    }
    unsafe { let _ = InvalidateRect(Some(h), None, false); }
}

fn after_tree_click(h: HWND, path: &str, analyzed: bool) {
    if analyzed {
        UI.with(|u| {
            let mut u = u.borrow_mut();
            focus_analyzed(&mut u, path);
        });
        apply_title();
        ensure_cache(h);
        request_full(h, false);
        unsafe { let _ = InvalidateRect(Some(h), None, false); }
        return;
    }
    let needed = UI.with(|u| {
        let u = u.borrow();
        forest::confirm_needed(&u.session.analyses, path, u.opened_from_menu.as_deref())
    });
    if needed && !ask_analyze(h, path) {
        return;
    }
    let pane = UI.with(|u| u.borrow().pane);
    unsafe { start_scan(h, pane, path); }
}

fn focus_analyzed(u: &mut Ui, path: &str) {
    u.selected_path = Some(forest::canon_path(path));
    expand_paths_to(u, path);
    let Some(root) = forest::covering_root(&u.session.analyses, path).map(str::to_string) else {
        return;
    };
    if let Some(live) = u.lives.get(&root).cloned() {
        if u.active.as_ref().is_none_or(|a| !a.root.eq_ignore_ascii_case(&root)) {
            u.active = Some(Active { root: root.clone(), live: live.clone() });
            u.root = root.clone();
            u.nav = model::ViewNav::new();
            clear_filter(u);
            drop_map(u);
            u.ticket.fetch_add(1, Ordering::Relaxed);
        }
        let Some(g) = read_live(&live) else { return };
        if let Some(id) = node_id_for(u, &g, path) {
            drop(g);
            select_node(u, id);
        }
    }
}

fn ask_analyze(h: HWND, path: &str) -> bool {
    let kind = UI.with(|u| {
        let u = u.borrow();
        u.drives.iter().find(|d| forest::path_is_under(path, &d.path)).map(|d| d.kind)
    });
    let detail = forest::analyze_confirm_detail(path, kind, &crate::tr(crate::Key::DiskAnalyzeNetwork));
    let ask = crate::Confirm::ok("Maguro", crate::tr(crate::Key::DiskAnalyzeAsk))
        .detail(detail)
        .default_cancel();
    unsafe { crate::ask_confirm(h, ask) }
}

fn on_scan_done(h: HWND, msg_gen: u64) {
    let cancelled = UI.with(|u| u.borrow().scan.as_ref().is_some_and(|s| s.cancel.load(Ordering::Relaxed)));
    let outcome = UI.with(|u| {
        let mut u = u.borrow_mut();
        let finish = u.session.finish(msg_gen, cancelled);
        match finish {
            forest::Finish::Committed => {
                if let Some(scan) = u.scan.take() {
                    let root = forest::canon_path(&scan_root_of(&u, &scan));
                    let roots = u.session.analyses.clone();
                    u.lives.retain(|k, _| roots.iter().any(|a| a.eq_ignore_ascii_case(k)));
                    u.lives.insert(root.clone(), scan.live.clone());
                    u.active = Some(Active { root: root.clone(), live: scan.live.clone() });
                    u.root = root;
                    u.nav = model::ViewNav::new();
                    u.expanded.insert(0);
                    if u.restore.is_none() {
                        u.selected = Some(0);
                        u.selected_folder = Some(0);
                    }
                    u.cache = None;
                    drop_map(&mut u);
                    u.ticket.fetch_add(1, Ordering::Relaxed);
                    u.rendering = false;
                }
                true
            }
            forest::Finish::Cancelled | forest::Finish::Discarded => {
                if u.scan.as_ref().is_some_and(|s| s.gen == msg_gen) {
                    u.scan = None;
                }
                // Keep cancel_notice after abandon: a stale WM_DISK_DONE is Discarded
                // because gen was bumped, but the user still cancelled. begin_scan clears it.
                u.cache = None;
                false
            }
        }
    });
    if outcome {
        apply_pending_restore();
        UI.with(|u| bind_selected_path(&mut u.borrow_mut()));
    }
    ensure_cache(h);
    UI.with(|u| {
        let mut u = u.borrow_mut();
        if let Some(path) = u.selected_path.clone() {
            reveal_path(&mut u, &path);
        } else if let Some(folder) = u.selected_folder {
            reveal_folder(&mut u, folder);
        }
    });
    if outcome {
        request_full(h, false);
    }
    apply_title();
    unsafe { let _ = InvalidateRect(Some(h), None, false); }
}

fn scan_root_of(u: &Ui, _scan: &Scan) -> String {
    u.session.analyses.last().cloned().unwrap_or_else(|| {
        // finish already pushed the root; if not, use selected path
        u.selected_path.clone().unwrap_or_else(|| u.root.clone())
    })
}

fn on_space_ready(h: HWND) {
    let arrived = side_inbox().spaces.lock().ok().map(|mut g| {
        let v = g.split_off(0);
        v
    }).unwrap_or_default();
    if arrived.is_empty() {
        return;
    }
    UI.with(|u| {
        let mut u = u.borrow_mut();
        for item in arrived {
            u.spaces.insert(item.path.clone(), SpaceInfo::from_query(item.total, item.free, item.media_present, item.state));
        }
        u.expand_gen = u.expand_gen.wrapping_add(1);
        u.cache = None;
    });
    ensure_cache(h);
    unsafe { let _ = InvalidateRect(Some(h), None, false); }
}

fn on_listing_ready(h: HWND) {
    let arrived = side_inbox().listings.lock().ok().map(|mut g| {
        let v = g.split_off(0);
        v
    }).unwrap_or_default();
    if arrived.is_empty() {
        return;
    }
    UI.with(|u| {
        let mut u = u.borrow_mut();
        for (_gen, path, names) in arrived {
            let path = forest::canon_path(&path);
            u.listings.insert(path, match names {
                Some(names) => Listing::Ready(names),
                None => Listing::Failed,
            });
        }
        u.expand_gen = u.expand_gen.wrapping_add(1);
        u.cache = None;
    });
    ensure_cache(h);
    unsafe { let _ = InvalidateRect(Some(h), None, false); }
}

fn request_spaces(h: HWND) {
    let (paths, cancel) = UI.with(|u| {
        let u = u.borrow();
        let paths: Vec<String> = u.drives.iter().filter(|d| {
            !u.spaces.get(&forest::canon_path(&d.path)).is_some_and(|s| s.state != SpaceState::Pending)
        }).map(|d| d.path.clone()).collect();
        (paths, u.space_cancel.clone())
    });
    if paths.is_empty() {
        return;
    }
    let hwnd_bits = h.0 as isize;
    std::thread::spawn(move || {
        for path in paths {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            if let Some(result) = drives::query_space(&path, &cancel) {
                if let Ok(mut g) = side_inbox().spaces.lock() {
                    g.push(result);
                }
                unsafe {
                    let hwnd = HWND(hwnd_bits as *mut std::ffi::c_void);
                    if IsWindow(Some(hwnd)).as_bool() {
                        let _ = PostMessageW(Some(hwnd), WM_DISK_SPACE, WPARAM(0), LPARAM(0));
                    }
                }
            }
        }
    });
}

fn request_listings(h: HWND, paths: Vec<String>) {
    let (paths, cancel) = UI.with(|u| {
        let mut u = u.borrow_mut();
        let mut out = Vec::new();
        for path in paths {
            let path = forest::canon_path(&path);
            match u.listings.get(&path) {
                Some(Listing::Ready(_)) | Some(Listing::Failed) | Some(Listing::Pending) => {}
                None => {
                    u.listings.insert(path.clone(), Listing::Pending);
                    out.push(path);
                }
            }
        }
        (out, u.space_cancel.clone())
    });
    if paths.is_empty() {
        return;
    }
    let hwnd_bits = h.0 as isize;
    std::thread::spawn(move || {
        for path in paths {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let names = drives::list_subdirs(&path, &cancel);
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            if let Ok(mut g) = side_inbox().listings.lock() {
                g.push((0, path, names));
            }
            unsafe {
                let hwnd = HWND(hwnd_bits as *mut std::ffi::c_void);
                if IsWindow(Some(hwnd)).as_bool() {
                    let _ = PostMessageW(Some(hwnd), WM_DISK_LISTING, WPARAM(0), LPARAM(0));
                }
            }
        }
    });
}

fn node_id_for(u: &Ui, live: &Live, path: &str) -> Option<u32> {
    let root = display_root(u);
    if root.is_empty() || !forest::path_is_under(path, &root) {
        return None;
    }
    let path = forest::canon_path(path);
    let root = forest::canon_path(&root);
    let names = if path.eq_ignore_ascii_case(&root) {
        Vec::new()
    } else {
        let mut prefix = root;
        if !prefix.ends_with('\\') {
            prefix.push('\\');
        }
        path[prefix.len()..].split('\\').filter(|s| !s.is_empty()).map(|s| s.to_string()).collect()
    };
    model::find_by_names(live, &names)
}

fn drop_deleted_path(u: &mut Ui, path: &str) -> bool {
    let path = forest::canon_path(path);
    u.listings.remove(&path);
    let is_root = u.session.analyses.iter().any(|a| forest::canon_path(a).eq_ignore_ascii_case(&path));
    if !is_root {
        return false;
    }
    u.session.analyses.retain(|a| !forest::canon_path(a).eq_ignore_ascii_case(&path));
    u.lives.remove(&path);
    if u.active.as_ref().is_some_and(|a| a.root.eq_ignore_ascii_case(&path)) {
        u.active = None;
        u.root.clear();
        u.nav = model::ViewNav::new();
        u.selected = None;
        u.selected_folder = None;
        drop_map(u);
        u.ticket.fetch_add(1, Ordering::Relaxed);
    }
    u.expand_gen = u.expand_gen.wrapping_add(1);
    u.cache = None;
    true
}

fn ensure_class() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let Ok(m) = GetModuleHandleW(None) else { return };
        let hinst: HINSTANCE = m.into();
        let arrow = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        let _ = RegisterClassW(&WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(proc),
            hInstance: hinst,
            hCursor: arrow,
            hIcon: LoadIconW(Some(hinst), PCWSTR(crate::ICON_GROUP_LIGHT as _)).unwrap_or_default(),
            lpszClassName: CLASS,
            ..Default::default()
        });
    });
}

unsafe fn place(owner: HWND, ww: i32, hh: i32) -> (i32, i32) {
    if owner.0.is_null() {
        return (80, 80);
    }
    let mut rc = RECT::default();
    let _ = GetWindowRect(owner, &mut rc);
    (rc.left + (rc.right - rc.left - ww) / 2, rc.top + (rc.bottom - rc.top - hh) / 2)
}

fn dpi_of(h: HWND) -> i32 {
    unsafe { GetDpiForWindow(h).max(96) as i32 }
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            crate::buffered(h, |dc, rc| paint(h, dc, rc));
            LRESULT(0)
        }
        WM_SIZE | WM_DPICHANGED => {
            ensure_cache(h);
            let _ = InvalidateRect(Some(h), None, false);
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            let dpi = dpi_of(h);
            let m = &mut *(lp.0 as *mut MINMAXINFO);
            m.ptMinTrackSize.x = px(dpi, 720);
            m.ptMinTrackSize.y = px(dpi, 440);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            // Hit-test this message's client point. Do not call GetCursorPos.
            on_move(h, crate::xy(lp), InSendMessage().as_bool());
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            UI.with(|u| {
                let mut u = u.borrow_mut();
                u.hot = Hot::None;
                u.track = false;
                u.last_pt = None;
            });
            hide_tip(h);
            let _ = InvalidateRect(Some(h), None, false);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            on_down(h, crate::xy(lp));
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            on_up(h, crate::xy(lp));
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            on_double(h, crate::xy(lp));
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            on_right(h, crate::xy(lp));
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = (((wp.0 >> 16) & 0xffff) as u16 as i16 as i32) / 120;
            UI.with(|u| {
                let mut u = u.borrow_mut();
                u.scroll -= delta * px(dpi_of(h), 22) * 3;
            });
            ensure_cache(h);
            let _ = InvalidateRect(Some(h), None, false);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            on_key(h, wp.0 as u16);
            LRESULT(0)
        }
        WM_TIMER if wp.0 == TIMER_POLL => {
            let pt = UI.with(|u| u.borrow().last_pt);
            if let Some(pt) = pt {
                on_move(h, pt, true);
            }
            let _ = InvalidateRect(Some(h), None, false);
            LRESULT(0)
        }
        WM_TIMER if wp.0 == TIMER_REVEAL => {
            on_reveal(h);
            LRESULT(0)
        }
        WM_TIMER if wp.0 == TIMER_RENDER => {
            unsafe { let _ = KillTimer(Some(h), TIMER_RENDER); }
            let ticket = UI.with(|u| u.borrow().ticket.load(Ordering::Relaxed));
            launch_full(h, ticket);
            LRESULT(0)
        }
        WM_DISK_DONE => {
            on_scan_done(h, wp.0 as u64);
            LRESULT(0)
        }
        WM_DISK_SPACE => {
            on_space_ready(h);
            LRESULT(0)
        }
        WM_DISK_LISTING => {
            on_listing_ready(h);
            LRESULT(0)
        }
        WM_DISK_MAP => {
            take_map(h);
            let _ = InvalidateRect(Some(h), None, false);
            LRESULT(0)
        }
        WM_DISK_DELETED => {
            on_deleted(h, wp.0 != 0);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(Some(h), TIMER_POLL);
            let _ = KillTimer(Some(h), TIMER_REVEAL);
            let _ = KillTimer(Some(h), TIMER_RENDER);
            hide_tip(h);
            UI.with(|u| {
                let mut u = u.borrow_mut();
                let _ = u.session.abandon();
                u.space_cancel.store(true, Ordering::Relaxed);
                if let Some(scan) = u.scan.take() {
                    scan.cancel.store(true, Ordering::Relaxed);
                }
                u.ticket.fetch_add(1, Ordering::Relaxed);
                if let Ok(mut slot) = pump().done.lock() {
                    if let Some(old) = slot.take() {
                        drop_bmp(hbmp(old.bmp));
                    }
                }
                u.hwnd = HWND::default();
                u.cache = None;
                drop_map(&mut u);
                u.rendering = false;
            });
            LRESULT(0)
        }
        WM_CLOSE => {
            abandon_scan();
            let _ = DestroyWindow(h);
            LRESULT(0)
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

fn on_key(h: HWND, vk: u16) {
    if vk == VK_ESCAPE.0 as u16 {
        abandon_scan();
        unsafe { let _ = DestroyWindow(h); }
        return;
    }
    if vk == VK_F5.0 as u16 {
        start_refresh(h);
        return;
    }
    let act = UI.with(|u| {
        let mut u = u.borrow_mut();
        let rows = u.cache.as_ref().map(|c| c.rows.len()).unwrap_or(0);
        let pos = u.selected_path.as_ref().and_then(|p| u.cache.as_ref().and_then(|c| c.rows.iter().position(|r| r.path.eq_ignore_ascii_case(p)))).or_else(|| u.selected_folder.and_then(|id| u.cache.as_ref().and_then(|c| c.rows.iter().position(|r| r.id == Some(id)))));
        match vk {
            v if v == VK_DOWN.0 as u16 => {
                let next = pos.map(|i| (i + 1).min(rows.saturating_sub(1))).unwrap_or(0);
                select_row(&mut u, next);
                None
            }
            v if v == VK_UP.0 as u16 => {
                let next = pos.unwrap_or(0).saturating_sub(1);
                select_row(&mut u, next);
                None
            }
            v if v == VK_RIGHT.0 as u16 => {
                if let Some(i) = pos {
                    expand_row(&mut u, i, true);
                }
                None
            }
            v if v == VK_LEFT.0 as u16 => {
                if let Some(i) = pos {
                    collapse_or_parent(&mut u, i);
                }
                None
            }
            v if v == VK_RETURN.0 as u16 => u.selected,
            // unanalyzed rows have no id; Enter is handled after this match.
            v if v == VK_BACK.0 as u16 => {
                if !go_back(&mut u) {
                    let parent = parent_of(&u);
                    let _ = go_up(&mut u, parent);
                }
                None
            }
            _ => None,
        }
    });
    apply_title();
    if let Some(id) = act {
        let is_dir = UI.with(|u| node_is_dir(&u.borrow(), id));
        if is_dir {
            drill(id);
        } else {
            open_selected_file(h, id);
        }
    } else if vk == VK_RETURN.0 as u16 {
        let path = UI.with(|u| u.borrow().selected_path.clone());
        if let Some(path) = path {
            let analyzed = UI.with(|u| forest::is_analyzed(&u.borrow().session.analyses, &path));
            if !analyzed {
                after_tree_click(h, &path, false);
                return;
            }
        }
    }
    ensure_cache(h);
    UI.with(|u| {
        let mut u = u.borrow_mut();
        if let Some(folder) = u.selected_folder {
            reveal_folder(&mut u, folder);
        } else if let Some(path) = u.selected_path.clone() {
            reveal_path(&mut u, &path);
        }
    });
    unsafe { let _ = InvalidateRect(Some(h), None, false); }
}

fn select_row(u: &mut Ui, index: usize) {
    let Some(row) = u.cache.as_ref().and_then(|c| c.rows.get(index).cloned()) else { return };
    if row.placeholder {
        return;
    }
    u.selected_path = Some(row.path.clone());
    if let Some(id) = row.id {
        u.selected = Some(id);
        u.selected_folder = Some(id);
        reveal_folder(u, id);
    } else {
        u.selected = None;
        u.selected_folder = None;
        reveal_path(u, &row.path);
    }
}

fn expand_row(u: &mut Ui, index: usize, open: bool) {
    toggle_tree_open(u, index, Some(open));
}

fn toggle_tree_expand(u: &mut Ui, index: usize) {
    toggle_tree_open(u, index, None);
}

fn toggle_tree_open(u: &mut Ui, index: usize, force: Option<bool>) {
    let Some(row) = u.cache.as_ref().and_then(|c| c.rows.get(index).cloned()) else { return };
    if !row.has_sub || row.placeholder {
        if !row.placeholder {
            u.selected_path = Some(row.path.clone());
        }
        return;
    }
    let should_open = force.unwrap_or(!row.expanded);
    let changed = if should_open { u.expanded_paths.insert(row.path.clone()) } else { u.expanded_paths.remove(&row.path) };
    if let Some(id) = row.id {
        if should_open {
            u.expanded.insert(id);
        } else if id != u.nav.view {
            u.expanded.remove(&id);
        }
        u.selected = Some(id);
        u.selected_folder = Some(id);
    }
    u.selected_path = Some(row.path.clone());
    if changed {
        u.expand_gen = u.expand_gen.wrapping_add(1);
        u.cache = None;
    }
}

fn collapse_or_parent(u: &mut Ui, index: usize) {
    let Some(row) = u.cache.as_ref().and_then(|c| c.rows.get(index).cloned()) else { return };
    if row.expanded && row.has_sub {
        expand_row(u, index, false);
        return;
    }
    let parent = u.cache.as_ref().and_then(|c| c.rows.iter().take(index).rev().find(|r| r.depth < row.depth).map(|r| r.path.clone()));
    if let Some(parent) = parent {
        if let Some(i) = u.cache.as_ref().and_then(|c| c.rows.iter().position(|r| r.path.eq_ignore_ascii_case(&parent))) {
            select_row(u, i);
        }
    }
}

fn reveal_path(u: &mut Ui, path: &str) {
    let Some(cache) = u.cache.as_ref() else { return };
    let Some(index) = cache.rows.iter().position(|r| r.path.eq_ignore_ascii_case(path)) else { return };
    let row_h = cache.geom.row_h.max(1);
    let view_h = (cache.geom.rows.bottom - cache.geom.rows.top).max(0);
    let y = index as i32 * row_h;
    if y < u.scroll {
        u.scroll = y;
    } else if y + row_h > u.scroll + view_h {
        u.scroll = y + row_h - view_h;
    }
}

fn reveal_folder(u: &mut Ui, folder: u32) {
    let Some(cache) = u.cache.as_ref() else { return };
    let Some(index) = cache.rows.iter().position(|r| r.id == Some(folder)) else { return };
    let row_h = cache.geom.row_h.max(1);
    let view_h = (cache.geom.rows.bottom - cache.geom.rows.top).max(0);
    let y = index as i32 * row_h;
    if y < u.scroll {
        u.scroll = y;
    } else if y + row_h > u.scroll + view_h {
        u.scroll = y + row_h - view_h;
    }
}

fn parent_of(u: &Ui) -> Option<u32> {
    let live = display_live(u)?;
    let g = read_live(&live)?;
    g.parent(u.nav.view)
}

fn node_is_dir(u: &Ui, id: u32) -> bool {
    display_live(u).and_then(|s| read_live(&s).and_then(|g| g.get(id).map(|n| n.is_dir))).unwrap_or(false)
}

fn path_of(u: &Ui, id: u32) -> String {
    live_path(u, id).unwrap_or_default()
}

fn node_menu(u: &Ui, id: u32) -> Option<(bool, String, String)> {
    let live = display_live(u)?;
    let g = read_live(&live)?;
    let n = g.get(id)?;
    Some((n.is_dir, g.path_in(id, &display_root(u)), n.name.clone()))
}

fn read_live(live: &RwLock<Live>) -> Option<std::sync::RwLockReadGuard<'_, Live>> {
    // Never block the UI thread on a scan commit. #489 reused one held guard to build
    // the tree. MAG-22's first forest builder took a second read on the same lock while
    // a writer was waiting, which deadlocked a write-preferring RwLock. Status and the
    // last snapshot keep the window painting when try_read fails.
    model::try_read(live)
}

fn select_node(u: &mut Ui, id: u32) {
    let Some(scan) = u.scan.clone() else {
        u.selected = Some(id);
        return;
    };
    let Some(g) = read_live(&scan.live) else {
        u.selected = Some(id);
        return;
    };
    let is_dir = g.get(id).is_some_and(|n| n.is_dir);
    let folder = if is_dir { id } else { g.parent(id).unwrap_or(u.nav.view) };
    u.selected = Some(id);
    u.selected_folder = Some(folder);
    let mut changed = false;
    let mut cur = folder;
    for _ in 0..64 {
        if g.get(cur).is_some_and(|n| n.is_dir) && u.expanded.insert(cur) {
            changed = true;
        }
        if cur == u.nav.view {
            break;
        }
        let Some(p) = g.parent(cur) else { break };
        cur = p;
    }
    drop(g);
    if changed {
        u.expand_gen = u.expand_gen.wrapping_add(1);
        u.cache = None;
    }
}

fn go_back(u: &mut Ui) -> bool {
    if !u.nav.back() {
        return false;
    }
    u.expanded.insert(u.nav.view);
    u.expand_gen = u.expand_gen.wrapping_add(1);
    u.selected = Some(u.nav.view);
    u.selected_folder = Some(u.nav.view);
    u.scroll = 0;
    clear_filter(u);
    u.cache = None;
    true
}

fn go_up(u: &mut Ui, parent: Option<u32>) -> bool {
    if !u.nav.up(parent) {
        return false;
    }
    u.expanded.insert(u.nav.view);
    u.expand_gen = u.expand_gen.wrapping_add(1);
    u.selected = Some(u.nav.view);
    u.selected_folder = Some(u.nav.view);
    u.scroll = 0;
    clear_filter(u);
    u.cache = None;
    true
}

fn drill(id: u32) {
    UI.with(|u| {
        let mut u = u.borrow_mut();
        if !node_is_dir(&u, id) || id == u.nav.view {
            u.selected = Some(id);
            return;
        }
        u.nav.zoom(id);
        u.expanded.insert(id);
        u.expand_gen = u.expand_gen.wrapping_add(1);
        u.selected = Some(id);
        u.selected_folder = Some(id);
        u.scroll = 0;
        clear_filter(&mut u);
        u.cache = None;
    });
    apply_title();
}

fn on_move(h: HWND, pt: (i32, i32), from_send: bool) {
    ensure_cache(h);
    let (hot, tip) = UI.with(|u| {
        let mut u = u.borrow_mut();
        u.last_pt = Some(pt);
        if u.split_drag.is_some() {
            let width = client_width(h).max(1) as f32;
            u.split = (pt.0 as f32 / width).clamp(0.18, 0.5);
            return (Hot::Split, None);
        }
        let hot = hot_at(&u, pt.0, pt.1);
        u.hot = hot;
        let tip = tip_for(&u, hot);
        if track_leave(from_send) && !u.track {
            u.track = true;
            let mut ev = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: h,
                dwHoverTime: 0,
            };
            unsafe { let _ = TrackMouseEvent(&mut ev); }
        }
        (hot, tip)
    });
    if hot == Hot::Split {
        ensure_cache(h);
    }
    unsafe {
        if let Some((text, rect, key)) = tip {
            let screen = crate::tip_screen_rect(h, rect);
            let (now, _) = crate::tip_enter(h, TIP_TOOL, key, &text, screen, crate::TipSide::Right, UI.with(|u| u.borrow().tip));
            UI.with(|u| u.borrow_mut().tip = now);
        } else {
            hide_tip(h);
        }
        let _ = InvalidateRect(Some(h), None, false);
    }
}

fn tip_for(u: &Ui, hot: Hot) -> Option<(String, RECT, u64)> {
    let cache = u.cache.as_ref()?;
    match hot {
        Hot::Row(idx) => {
            let row = cache.rows.get(idx as usize)?;
            let rect = row_rect(cache, u.scroll, idx)?;
            Some((tip_row(row, cache), rect, tip_key(idx, row.size)))
        }
        Hot::File { id, rect, size } => {
            let (path, name, is_dir, files, folders, partial) = node_fields(u, id)?;
            let (share, parent) = share_of_node(u, id, size);
            Some((tip_node(&path, &name, size, is_dir, files, folders, partial, share, parent.as_deref()), rect, tip_key(id, size)))
        }
        Hot::Folder { id, rect, size } => {
            let (path, _, _, files, folders, partial) = node_fields(u, id)?;
            let (share, parent) = share_of_node(u, id, size);
            Some((tip_folder(path, size, files, folders, partial, share, parent.as_deref(), false), rect, tip_key(id, size)))
        }
        _ => None,
    }
}

fn share_of_node(u: &Ui, id: u32, fallback: u64) -> (u64, Option<String>) {
    let Some(live) = display_live(u) else {
        return (fallback, None);
    };
    let Some(g) = read_live(&live) else {
        return (fallback, None);
    };
    let share = g.share_base(id);
    let parent = g.parent(id).map(|p| g.path_in(p, &display_root(u)));
    (if share > 0 { share } else { fallback }, parent)
}

fn tip_share_line(size: u64, share: u64, parent_path: Option<&str>) -> String {
    let pct = model::percent_text(size, share);
    if let Some(path) = parent_path.filter(|p| !p.is_empty()) {
        crate::tf(crate::Key::DiskTipRoot, &[("pct", &pct), ("path", show_path(path))])
    } else {
        crate::tf(crate::Key::DiskTipHere, &[("pct", &pct)])
    }
}

fn tip_row(row: &ForestRow, cache: &Cache) -> String {
    let mut lines = vec![row.path.clone()];
    if row.analyzed {
        lines.push(crate::human(row.size));
        if !row.is_drive {
            let share = if row.bar_whole > 0 { row.bar_whole } else { row.size };
            lines.push(tip_share_line(row.size, share, tree::parent_folder(&row.path).as_deref()));
        }
        lines.push(crate::tf(
            crate::Key::DiskProgress,
            &[("files", &row.files.to_string()), ("folders", &row.folders.to_string()), ("size", &crate::human(row.size))],
        ));
        if row.partial {
            lines.push(crate::tr(crate::Key::DiskPartial).to_string());
        }
    } else if let Some(used) = row.drive_used {
        lines.push(crate::human(used));
    }
    if row.is_drive {
        if let (Some(used), Some(total)) = (row.drive_used, row.drive_total) {
            lines.push(tip_share_line(used, total, Some(row.path.as_str())));
        }
        if row.analyzed && cache.errors > 0 {
            lines.push(crate::tf(crate::Key::DiskUnreadFolders, &[("count", &cache.errors.to_string())]));
        }
        if let Some(n) = cache.unmeasured.filter(|_| row.analyzed) {
            lines.push(crate::tf(crate::Key::DiskUnmeasured, &[("size", &crate::human(n))]));
            lines.push(crate::tr(crate::Key::DiskUnmeasuredHint).to_string());
        }
    }
    lines.join("\n")
}

fn node_fields(u: &Ui, id: u32) -> Option<(String, String, bool, u64, u64, bool)> {
    let scan = u.scan.as_ref()?;
    let g = read_live(&scan.live)?;
    let n = g.get(id)?;
    Some((g.path_in(id, &u.root), n.name.clone(), n.is_dir, n.files, n.folders, n.partial))
}

fn tip_key(id: u32, size: u64) -> u64 {
    ((id as u64) << 32) ^ size.max(1)
}

fn tip_node(path: &str, name: &str, size: u64, is_dir: bool, files: u64, folders: u64, partial: bool, share: u64, parent_path: Option<&str>) -> String {
    let _ = name;
    if is_dir {
        tip_folder(path.to_string(), size, files, folders, partial, share, parent_path, false)
    } else {
        let lines = vec![path.to_string(), crate::human(size), tip_share_line(size, share, parent_path)];
        lines.join("\n")
    }
}

fn tip_folder(path: String, size: u64, files: u64, folders: u64, partial: bool, share: u64, parent_path: Option<&str>, hint: bool) -> String {
    let mut lines = vec![path, crate::human(size), tip_share_line(size, share, parent_path)];
    lines.push(crate::tf(
        crate::Key::DiskProgress,
        &[("files", &files.to_string()), ("folders", &folders.to_string()), ("size", &crate::human(size))],
    ));
    if partial {
        lines.push(crate::tr(crate::Key::DiskPartial).to_string());
    }
    if hint {
        lines.push(crate::tr(crate::Key::DiskUnmeasuredHint).to_string());
    }
    lines.join("\n")
}

fn hide_tip(h: HWND) {
    let installed = UI.with(|u| u.borrow().tip);
    if installed {
        unsafe {
            let (now, _) = crate::tip_leave(h, TIP_TOOL, true);
            UI.with(|u| u.borrow_mut().tip = now);
        }
    }
}

fn on_down(h: HWND, pt: (i32, i32)) {
    unsafe { let _ = SetFocus(Some(h)); }
    ensure_cache(h);
    let (capture, hot) = UI.with(|u| {
        let mut u = u.borrow_mut();
        let hot = hot_at(&u, pt.0, pt.1);
        u.hot = hot;
        let capture = match hot {
            Hot::Btn(b) => {
                if button_enabled(&u, b) {
                    u.down = Some(b);
                    true
                } else {
                    false
                }
            }
            Hot::Split => {
                u.split_drag = Some(0);
                true
            }
            Hot::Expand(idx) => {
                toggle_tree_expand(&mut u, idx as usize);
                false
            }
            Hot::Row(idx) => {
                // Confirm and analyze happen on mouse up / after the borrow ends.
                if let Some(row) = u.cache.as_ref().and_then(|c| c.rows.get(idx as usize)).cloned() {
                    if !row.placeholder {
                        u.selected_path = Some(row.path.clone());
                        if let Some(id) = row.id {
                            select_node(&mut u, id);
                        }
                    }
                }
                false
            }
            Hot::File { id, .. } | Hot::Folder { id, .. } => {
                select_node(&mut u, id);
                bind_selected_path(&mut u);
                false
            }
            Hot::Legend(i) => {
                if let Some(item) = u.cache.as_ref().and_then(|c| c.geom.legend_items.get(i).cloned()) {
                    let next = match item.kind {
                        LegendKind::Ext(ext) => Highlight::Ext(ext),
                        LegendKind::Group(group) => Highlight::Group(group),
                    };
                    treemap::toggle_highlight(&mut u.filter, next);
                    if let Ok(mut hl) = u.highlight.lock() {
                        *hl = u.filter.clone();
                    }
                }
                false
            }
            Hot::Blank => {
                clear_filter(&mut u);
                if let Ok(mut hl) = u.highlight.lock() {
                    *hl = None;
                }
                false
            }
            Hot::None => false,
        };
        (capture, hot)
    });
    if matches!(hot, Hot::Legend(_) | Hot::Blank) {
        request_recolor(h);
    }
    if capture {
        unsafe { let _ = SetCapture(h); }
    }
    ensure_cache(h);
    UI.with(|u| {
        let mut u = u.borrow_mut();
        if let Some(folder) = u.selected_folder {
            reveal_folder(&mut u, folder);
        }
    });
    unsafe { let _ = InvalidateRect(Some(h), None, false); }
}

fn on_up(h: HWND, pt: (i32, i32)) {
    ensure_cache(h);
    let (fired, row_path) = UI.with(|u| {
        let mut u = u.borrow_mut();
        let hot = hot_at(&u, pt.0, pt.1);
        let down = u.down.take();
        u.split_drag = None;
        let btn = match (down, hot) {
            (Some(btn), Hot::Btn(hbtn)) if btn == hbtn && button_enabled(&u, btn) => Some(btn),
            _ => None,
        };
        // Expanding a chevron only toggles the branch. Analysis confirm is for a row click.
        let row_path = if btn.is_none() {
            match hot {
                Hot::Row(idx) => u.cache.as_ref().and_then(|c| c.rows.get(idx as usize)).and_then(|r| {
                    if r.placeholder { None } else { Some((r.path.clone(), r.analyzed)) }
                }),
                _ => None,
            }
        } else {
            None
        };
        (btn, row_path)
    });
    unsafe { let _ = ReleaseCapture(); }
    if let Some((path, analyzed)) = row_path {
        after_tree_click(h, &path, analyzed);
    }
    if let Some(btn) = fired {
        match btn {
            Btn::Back => {
                UI.with(|u| {
                    let _ = go_back(&mut u.borrow_mut());
                });
            }
            Btn::Up => {
                let parent = UI.with(|u| parent_of(&u.borrow()));
                UI.with(|u| {
                    let _ = go_up(&mut u.borrow_mut(), parent);
                });
            }
            Btn::Refresh => start_refresh(h),
            Btn::Cancel => cancel_scan(h),
        }
    }
    apply_title();
    unsafe { let _ = InvalidateRect(Some(h), None, false); }
}

fn on_double(h: HWND, pt: (i32, i32)) {
    ensure_cache(h);
    let target = UI.with(|u| {
        let u = u.borrow();
        let hot = hot_at(&u, pt.0, pt.1);
        match hot {
            Hot::Row(idx) | Hot::Expand(idx) => {
                u.cache.as_ref().and_then(|c| c.rows.get(idx as usize)).and_then(|r| {
                    if r.placeholder { None } else { Some((r.id, r.path.clone(), true)) }
                })
            }
            Hot::Folder { id, .. } => Some((Some(id), String::new(), true)),
            Hot::File { id, .. } => Some((Some(id), String::new(), false)),
            _ => None,
        }
    });
    if let Some((id, path, is_dir)) = target {
        if is_dir {
            if let Some(id) = id {
                drill(id);
            } else if !path.is_empty() {
                after_tree_click(h, &path, false);
            }
        } else if let Some(id) = id {
            let path = UI.with(|u| path_of(&u.borrow(), id));
            if !path.is_empty() {
                open_default(h, &path);
            }
        }
    }
    unsafe { let _ = InvalidateRect(Some(h), None, false); }
}

fn on_right(h: HWND, pt: (i32, i32)) {
    unsafe { let _ = SetFocus(Some(h)); }
    ensure_cache(h);
    let target = UI.with(|u| {
        let mut u = u.borrow_mut();
        let hot = hot_at(&u, pt.0, pt.1);
        match hot {
            Hot::Row(idx) | Hot::Expand(idx) => {
                let row = u.cache.as_ref().and_then(|c| c.rows.get(idx as usize)).cloned();
                row.and_then(|r| {
                    if r.placeholder {
                        return None;
                    }
                    let path = r.path.clone();
                    let name = r.name.clone();
                    if let Some(id) = r.id {
                        select_node(&mut u, id);
                    } else {
                        u.selected_path = Some(path.clone());
                    }
                    Some((r.id.unwrap_or(u32::MAX), true, path, name))
                })
            }
            Hot::File { id, .. } | Hot::Folder { id, .. } => {
                select_node(&mut u, id);
                bind_selected_path(&mut u);
                node_menu(&u, id).map(|(is_dir, path, name)| (id, is_dir, path, name))
            }
            _ => None,
        }
    });
    ensure_cache(h);
    UI.with(|u| {
        let mut u = u.borrow_mut();
        if let Some(folder) = u.selected_folder {
            reveal_folder(&mut u, folder);
        }
    });
    unsafe {
        let _ = InvalidateRect(Some(h), None, false);
        let _ = UpdateWindow(h);
    }
    let Some((id, is_dir, path, name)) = target else { return };
    if path.is_empty() {
        return;
    }
    let size = UI.with(|u| {
        u.borrow().scan.as_ref().and_then(|s| read_live(&s.live).and_then(|g| g.get(id).map(|n| n.size))).unwrap_or(0)
    });
    unsafe {
        let mut at = POINT { x: pt.0, y: pt.1 };
        let _ = ClientToScreen(h, &mut at);
        popup_disk_item(h, at, is_dir, &path, &name, id, size);
        let _ = InvalidateRect(Some(h), None, false);
    }
}

fn is_shell_delete_verb(verb: &str) -> bool {
    super::ctxorder::is_shell_delete_verb(verb)
}

unsafe fn strip_shell_delete(menu: HMENU, cm: &IContextMenu) {
    let n = GetMenuItemCount(Some(menu));
    if n <= 0 {
        return;
    }
    for i in (0..n).rev() {
        let id = GetMenuItemID(menu, i);
        if id == 0 || id >= 0x8000 {
            continue;
        }
        let verb = crate::shell::cmd_verb(cm, (id - 1) as usize);
        if is_shell_delete_verb(&verb) {
            let _ = DeleteMenu(menu, i as u32, MF_BYPOSITION);
        }
    }
}

unsafe fn invoke_shell_item(owner: HWND, cm: &IContextMenu, offset: usize) {
    let mut ici = CMINVOKECOMMANDINFOEX {
        cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
        hwnd: owner,
        lpVerb: PCSTR(offset as *const u8),
        lpVerbW: PCWSTR(offset as *const u16),
        nShow: SW_SHOWNORMAL.0 as i32,
        ..Default::default()
    };
    if GetKeyState(VK_SHIFT.0 as i32) < 0 {
        ici.fMask |= CMIC_MASK_SHIFT_DOWN;
    }
    if GetKeyState(VK_CONTROL.0 as i32) < 0 {
        ici.fMask |= CMIC_MASK_CONTROL_DOWN;
    }
    let _ = cm.InvokeCommand(&ici as *const CMINVOKECOMMANDINFOEX as *const CMINVOKECOMMANDINFO);
}

unsafe fn menu_sep(menu: HMENU, pos: u32) -> bool {
    let mut info = MENUITEMINFOW {
        cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
        fMask: MIIM_FTYPE,
        ..Default::default()
    };
    GetMenuItemInfoW(menu, pos, true, &mut info).is_ok() && info.fType.0 & MFT_SEPARATOR.0 != 0
}

struct SavedItem {
    ftype: MENU_ITEM_TYPE,
    fstate: MENU_ITEM_STATE,
    id: u32,
    submenu: HMENU,
    checked: HBITMAP,
    unchecked: HBITMAP,
    data: usize,
    bmp: HBITMAP,
    text: Vec<u16>,
}

unsafe fn snapshot_item(menu: HMENU, pos: u32) -> Option<SavedItem> {
    let mut buf = [0u16; 512];
    let mut info = MENUITEMINFOW {
        cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
        fMask: MIIM_FTYPE | MIIM_STATE | MIIM_ID | MIIM_SUBMENU | MIIM_DATA | MIIM_BITMAP | MIIM_CHECKMARKS | MIIM_STRING,
        dwTypeData: PWSTR(buf.as_mut_ptr()),
        cch: (buf.len() - 1) as u32,
        ..Default::default()
    };
    if GetMenuItemInfoW(menu, pos, true, &mut info).is_err() {
        info.fMask = MIIM_FTYPE | MIIM_STATE | MIIM_ID | MIIM_SUBMENU | MIIM_DATA | MIIM_BITMAP | MIIM_CHECKMARKS;
        info.dwTypeData = PWSTR(std::ptr::null_mut());
        info.cch = 0;
        if GetMenuItemInfoW(menu, pos, true, &mut info).is_err() {
            return None;
        }
    }
    let n = (info.cch as usize).min(buf.len());
    let mut text: Vec<u16> = buf[..n].iter().copied().take_while(|&c| c != 0).collect();
    if info.fMask.0 & MIIM_STRING.0 != 0 && !text.is_empty() {
        text.push(0);
    } else {
        text.clear();
    }
    Some(SavedItem {
        ftype: info.fType,
        fstate: info.fState,
        id: info.wID,
        submenu: info.hSubMenu,
        checked: info.hbmpChecked,
        unchecked: info.hbmpUnchecked,
        data: info.dwItemData,
        bmp: info.hbmpItem,
        text,
    })
}

unsafe fn append_saved(menu: HMENU, item: &SavedItem) {
    let string_item = item.ftype.0 & (MFT_SEPARATOR.0 | MFT_OWNERDRAW.0 | MFT_BITMAP.0) == 0;
    let mut text = if item.text.is_empty() { vec![0u16] } else { item.text.clone() };
    let mut mask = MIIM_FTYPE | MIIM_STATE | MIIM_ID | MIIM_DATA | MIIM_BITMAP | MIIM_CHECKMARKS;
    if !item.submenu.0.is_null() {
        mask |= MIIM_SUBMENU;
    }
    if string_item || item.text.len() > 1 {
        mask |= MIIM_STRING;
    }
    let info = MENUITEMINFOW {
        cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
        fMask: mask,
        fType: item.ftype,
        fState: item.fstate,
        wID: item.id,
        hSubMenu: item.submenu,
        hbmpChecked: item.checked,
        hbmpUnchecked: item.unchecked,
        dwItemData: item.data,
        dwTypeData: PWSTR(text.as_mut_ptr()),
        cch: text.len().saturating_sub(1) as u32,
        hbmpItem: item.bmp,
    };
    let pos = GetMenuItemCount(Some(menu)).max(0) as u32;
    let _ = InsertMenuItemW(menu, pos, true, &info);
}

fn shell_verb_at(menu: HMENU, pos: i32, cm: Option<&IContextMenu>) -> String {
    let Some(cm) = cm else { return String::new() };
    let id = unsafe { GetMenuItemID(menu, pos) };
    if id == 0 || id == u32::MAX || id >= 0x8000 {
        return String::new();
    }
    unsafe { crate::shell::cmd_verb(cm, (id - 1) as usize) }
}

/// Rebuild the popup: app open/show/copy-path, then Explorer file ops plus leftover
/// shell items and our Recycle Bin delete, then Properties. Shell items are found by
/// verb, not by the position QueryContextMenu happened to use.
unsafe fn arrange_disk_ctx_menu(menu: HMENU, cm: Option<&IContextMenu>) {
    use super::ctxorder::{order_disk_ctx, classify_shell_item, ShellKind, Row};
    let n = GetMenuItemCount(Some(menu)).max(0);
    let mut kinds = Vec::new();
    let mut items = Vec::new();
    for i in 0..n {
        if menu_sep(menu, i as u32) {
            continue;
        }
        let Some(item) = snapshot_item(menu, i as u32) else { continue };
        let label = String::from_utf16_lossy(&item.text).trim_end_matches('\0').to_string();
        let kind = classify_shell_item(&shell_verb_at(menu, i, cm), &label);
        if kind == ShellKind::Delete {
            continue;
        }
        kinds.push(kind);
        items.push(item);
    }
    for i in (0..n).rev() {
        let _ = RemoveMenu(menu, i as u32, MF_BYPOSITION);
    }
    for row in order_disk_ctx(&kinds) {
        match row {
            Row::OpenInMaguro => {
                let _ = AppendMenuW(menu, MF_STRING, ID_DISK_OPEN, &HSTRING::from(crate::tr(crate::Key::DiskOpenInMaguro)));
            }
            Row::ShowInExplorer => {
                let _ = AppendMenuW(menu, MF_STRING, ID_DISK_EXPLORER, &HSTRING::from(crate::tr(crate::Key::DiskShowInExplorer)));
            }
            Row::CopyPath => {
                let _ = AppendMenuW(menu, MF_STRING, ID_DISK_COPY, &HSTRING::from(crate::tr(crate::Key::ToolbarCopyPath)));
            }
            Row::Delete => {
                let _ = AppendMenuW(menu, MF_STRING, ID_DISK_DELETE, &HSTRING::from(crate::tr(crate::Key::Delete)));
            }
            Row::Sep => {
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            }
            Row::SendTo | Row::Cut | Row::Copy | Row::Shortcut | Row::Properties => {
                let want = match row {
                    Row::SendTo => ShellKind::SendTo,
                    Row::Cut => ShellKind::Cut,
                    Row::Copy => ShellKind::Copy,
                    Row::Shortcut => ShellKind::Shortcut,
                    Row::Properties => ShellKind::Properties,
                    _ => unreachable!(),
                };
                if let Some(i) = kinds.iter().position(|k| *k == want) {
                    append_saved(menu, &items[i]);
                }
            }
            Row::Other(i) => {
                if let Some(item) = items.get(i) {
                    append_saved(menu, item);
                }
            }
        }
    }
}

unsafe fn popup_disk_item(h: HWND, at: POINT, is_dir: bool, path: &str, name: &str, _id: u32, size: u64) {
    let Ok(menu) = CreatePopupMenu() else { return };
    let cm = crate::shell::menu_for_paths(&[path.to_string()]);
    if let Some(cm) = cm.as_ref() {
        let mut flags = CMF_EXPLORE | CMF_ITEMMENU;
        if GetKeyState(VK_SHIFT.0 as i32) < 0 {
            flags |= CMF_EXTENDEDVERBS;
        }
        let hr = cm.QueryContextMenu(menu, 0, 1, 0x7FFF, flags);
        if hr.is_ok() {
            strip_shell_delete(menu, cm);
            crate::shell::ctxmenu::normalize_menu(menu);
        }
    }
    arrange_disk_ctx_menu(menu, cm.as_ref());
    let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_TOPALIGN, at.x, at.y, None, h, None).0;
    match cmd {
        c if c == ID_DISK_OPEN as i32 => {
            if is_dir {
                open_folder(h, path);
            } else {
                open_file_in_pane(h, path, name);
            }
        }
        c if c == ID_DISK_DELETE as i32 => confirm_and_delete(h, path, size),
        c if c == ID_DISK_COPY as i32 => copy_path_text(h, path),
        c if c == ID_DISK_EXPLORER as i32 => show_explorer(path, is_dir),
        c if c > 0 && (c as u32) < 0x8000 => {
            if let Some(cm) = cm.as_ref() {
                let offset = (c as u32 - 1) as usize;
                let verb = crate::shell::cmd_verb(cm, offset);
                if !is_shell_delete_verb(&verb) {
                    invoke_shell_item(h, cm, offset);
                }
            }
        }
        _ => {}
    }
    let _ = DestroyMenu(menu);
}

fn confirm_and_delete(h: HWND, path: &str, size: u64) {
    let busy = UI.with(|u| u.borrow().pending_delete.is_some());
    if busy {
        unsafe { let _ = MessageBeep(MB_ICONWARNING); }
        return;
    }
    let message = format!("{path}\n{}", crate::human(size));
    let ask = crate::Confirm::danger("Maguro", message)
        .detail(crate::tr(crate::Key::ItWillGoRecycleBin))
        .affirm_label(crate::tr(crate::Key::Delete))
        .default_cancel();
    if !unsafe { crate::ask_confirm(h, ask) } {
        return;
    }
    UI.with(|u| u.borrow_mut().pending_delete = Some(path.to_string()));
    let started = unsafe { crate::shell::start_delete_notify(vec![path.to_string()], false, 0, h, WM_DISK_DELETED) };
    if !started {
        UI.with(|u| u.borrow_mut().pending_delete = None);
        unsafe { let _ = MessageBeep(MB_ICONWARNING); }
    }
}

fn copy_path_text(owner: HWND, path: &str) {
    let text: Vec<u16> = path.encode_utf16().chain([0]).collect();
    let mut ok = false;
    unsafe {
        if let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, text.len() * 2) {
            let p = GlobalLock(mem) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(text.as_ptr(), p, text.len());
                let _ = GlobalUnlock(mem);
                if OpenClipboard(Some(owner)).is_ok() {
                    ok = EmptyClipboard().is_ok() && SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(mem.0))).is_ok();
                    let _ = CloseClipboard();
                }
            }
            if !ok {
                let _ = GlobalFree(Some(mem));
            }
        }
        if !ok {
            let _ = MessageBeep(MB_ICONWARNING);
        }
    }
}

fn raise_main() {
    let main = crate::app(|a| a.main);
    unsafe { crate::activate_main(main); }
}

fn on_deleted(h: HWND, ok: bool) {
    let path = UI.with(|u| u.borrow_mut().pending_delete.take());
    if !ok {
        unsafe { let _ = InvalidateRect(Some(h), None, false); }
        return;
    }
    let Some(path) = path else { return };
    let dropped_root = UI.with(|u| {
        let mut u = u.borrow_mut();
        drop_deleted_path(&mut u, &path)
    });
    if dropped_root {
        ensure_cache(h);
        request_full(h, false);
        apply_title();
        unsafe { let _ = InvalidateRect(Some(h), None, false); }
        return;
    }
    let id = UI.with(|u| {
        let u = u.borrow();
        display_live(&u).and_then(|live| {
            let g = read_live(&live)?;
            node_id_for(&u, &g, &path)
        })
    });
    if id == Some(0) {
        UI.with(|u| {
            drop_deleted_path(&mut u.borrow_mut(), &path);
        });
        ensure_cache(h);
        request_full(h, false);
        apply_title();
        unsafe { let _ = InvalidateRect(Some(h), None, false); }
        return;
    }
    let Some(id) = id else { return };
    UI.with(|u| {
        let mut u = u.borrow_mut();
        let Some(live) = display_live(&u) else { return };
        let Ok(mut g) = live.try_write() else { return };
        model::retreat_from_removed(&mut u.nav, &g, id);
        let parent = g.parent(id);
        let drop_sel = u.selected.is_some_and(|s| model::is_node_under(&g, s, id));
        let drop_folder = u.selected_folder.is_some_and(|s| model::is_node_under(&g, s, id));
        let _ = g.remove_node(id);
        drop(g);
        if drop_sel {
            u.selected = parent;
        }
        if drop_folder {
            u.selected_folder = parent.or(Some(u.nav.view));
        }
        let view = u.nav.view;
        u.expanded.insert(view);
        u.expand_gen = u.expand_gen.wrapping_add(1);
        u.cache = None;
    });
    ensure_cache(h);
    UI.with(|u| {
        let mut u = u.borrow_mut();
        if let Some(folder) = u.selected_folder {
            reveal_folder(&mut u, folder);
        }
    });
    request_full(h, false);
    unsafe { let _ = InvalidateRect(Some(h), None, false); }
}

fn button_enabled(u: &Ui, btn: Btn) -> bool {
    match btn {
        Btn::Back => !u.nav.history.is_empty(),
        Btn::Up => u.nav.view != 0,
        Btn::Refresh => forest::refresh_root(&u.session.analyses, &u.selected_path.clone().unwrap_or_else(|| view_path(u))).is_some(),
        Btn::Cancel => u.session.scanning.is_some(),
    }
}

fn open_selected_file(h: HWND, id: u32) {
    let path = UI.with(|u| path_of(&u.borrow(), id));
    if !path.is_empty() {
        open_default(h, &path);
    }
}

fn open_default(owner: HWND, path: &str) {
    let file = HSTRING::from(path);
    unsafe { let _ = ShellExecuteW(Some(owner), w!("open"), &file, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL); }
}

fn open_folder(owner: HWND, path: &str) {
    let pane = UI.with(|u| u.borrow().pane);
    let i = resolve_pane(pane);
    unsafe {
        crate::set_active(i);
        if crate::navigate(i, path) {
            crate::focus_view(i);
            raise_main();
        } else {
            let _ = MessageBeep(MB_ICONWARNING);
        }
    }
    let _ = owner;
}

fn open_file_in_pane(owner: HWND, path: &str, name: &str) {
    let parent = std::path::Path::new(path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    if parent.is_empty() {
        return;
    }
    let pane = UI.with(|u| u.borrow().pane);
    let i = resolve_pane(pane);
    unsafe {
        crate::set_active(i);
        if crate::navigate(i, &parent) {
            crate::focus_view(i);
            UI.with(|u| u.borrow_mut().reveal = Some(Reveal { pane: i, name: name.to_string(), left: 25 }));
            let _ = SetTimer(Some(owner), TIMER_REVEAL, 80, None);
            raise_main();
        } else {
            let _ = MessageBeep(MB_ICONWARNING);
        }
    }
}

fn show_explorer(path: &str, is_dir: bool) {
    if is_dir {
        crate::folderapp::open_in_explorer(path);
        return;
    }
    let param = format!("/select,\"{}\"", path.replace('"', ""));
    let param = HSTRING::from(param);
    unsafe { let _ = ShellExecuteW(None, w!("open"), w!("explorer.exe"), &param, PCWSTR::null(), SW_SHOWNORMAL); }
}

fn resolve_pane(origin: usize) -> usize {
    let n = crate::app(|a| a.s.panes());
    if n == 0 {
        return 0;
    }
    if origin < n { origin } else { crate::active_pane().min(n - 1) }
}

fn on_reveal(h: HWND) {
    let job = UI.with(|u| {
        let mut u = u.borrow_mut();
        let reveal = u.reveal.as_mut()?;
        reveal.left = reveal.left.saturating_sub(1);
        Some((reveal.pane, reveal.name.clone(), reveal.left))
    });
    let Some((pane, name, left)) = job else {
        unsafe { let _ = KillTimer(Some(h), TIMER_REVEAL); }
        return;
    };
    let found = unsafe { crate::select_named(pane, &name) };
    if found || left == 0 {
        UI.with(|u| u.borrow_mut().reveal = None);
        unsafe { let _ = KillTimer(Some(h), TIMER_REVEAL); }
    }
}

fn client_width(h: HWND) -> i32 {
    let mut rc = RECT::default();
    unsafe { let _ = GetClientRect(h, &mut rc); }
    rc.right - rc.left
}

fn ensure_cache(h: HWND) {
    let mut rc = RECT::default();
    unsafe { let _ = GetClientRect(h, &mut rc); }
    let (ask, need) = UI.with(|u| {
        let mut u = u.borrow_mut();
        let ask = rebuild(&mut u, h, rc);
        let need = std::mem::take(&mut u.pending_listings);
        clamp_scroll(&mut u);
        (ask, need)
    });
    if !need.is_empty() {
        request_listings(h, need);
    }
    match ask {
        RenderAsk::Now => request_full(h, false),
        RenderAsk::Soon => request_full(h, true),
        RenderAsk::None => {}
    }
}

fn clamp_scroll(u: &mut Ui) {
    let Some(cache) = u.cache.as_ref() else { return };
    let row_h = cache.geom.row_h.max(1);
    let view_h = (cache.geom.rows.bottom - cache.geom.rows.top).max(0);
    let max_scroll = (cache.rows.len() as i32 * row_h - view_h).max(0);
    u.scroll = u.scroll.clamp(0, max_scroll);
}

enum RenderAsk {
    None,
    Now,
    Soon,
}

fn rebuild(u: &mut Ui, h: HWND, rc: RECT) -> RenderAsk {
    let w = rc.right - rc.left;
    let hgt = rc.bottom - rc.top;
    let split_q = (u.split * 10_000.0).round() as i32;
    let live = display_live(u);
    // Snapshot and drop any guard before forest_tree_rows takes its own try_reads.
    let snap = live.as_ref().and_then(|l| model::try_snap(l, u.live_snap.as_ref()));
    if let Some(s) = snap.as_ref() {
        u.live_snap = Some(s.clone());
        if let Some(g) = live.as_ref().and_then(|l| read_live(l)) {
            if (u.nav.view as usize) >= g.len() || g.get(u.nav.view).is_none_or(|n| !n.is_dir) {
                u.nav.view = 0;
            }
        }
    }
    let scanning = u.scan.as_ref().is_some_and(|s| !s.done.load(Ordering::Relaxed) && !s.cancel.load(Ordering::Relaxed));
    let rev = snap.as_ref().map(|s| s.rev).unwrap_or(0);
    if u.cache.as_ref().is_some_and(|c| c.rev == rev && c.view == u.nav.view && c.w == w && c.h == hgt && c.expand_gen == u.expand_gen && c.split_q == split_q) {
        return RenderAsk::None;
    }
    // During a walk, do not rebuild the forest or walk extension totals on every rev tick.
    // Refresh counts from the snapshot so the status line can change without O(n) UI work.
    // A throttled live mosaic (at most once a second, off the UI thread) is requested below.
    if scanning && u.cache.as_ref().is_some_and(|c| c.view == u.nav.view && c.w == w && c.h == hgt && c.expand_gen == u.expand_gen && c.split_q == split_q) {
        if let (Some(s), Some(c)) = (snap.as_ref(), u.cache.as_mut()) {
            c.rev = s.rev;
            c.files = s.files;
            c.folders = s.folders;
            c.bytes = s.bytes;
            c.root_size = s.bytes;
            c.partial = s.partial;
            c.errors = s.errors;
            c.unmeasured = None;
        }
        if scan_map_due(u.rendering, u.map.is_none(), u.last_submit.elapsed().as_millis()) {
            return RenderAsk::Now;
        }
        return RenderAsk::None;
    }
    let prev = u.cache.as_ref().map(|c| (c.view, c.geom.map.right - c.geom.map.left, c.geom.map.bottom - c.geom.map.top, c.rev));
    let view = u.nav.view;
    let (rows, need) = forest_tree_rows(u);
    let (exts, view_size, root_size, files, folders, partial, errors) = if scanning {
        let s = snap.as_ref();
        (Vec::new(), s.map(|s| s.bytes).unwrap_or(0), s.map(|s| s.bytes).unwrap_or(0), s.map(|s| s.files).unwrap_or(0), s.map(|s| s.folders).unwrap_or(0), s.is_some_and(|s| s.partial), s.map(|s| s.errors).unwrap_or(0))
    } else if let Some(g) = live.as_ref().and_then(|l| read_live(l)) {
        (g.extension_totals(view), g.get(view).map(|n| n.size).unwrap_or(0), g.root_size(), g.root_files(), g.root_folders(), g.partial, g.errors)
    } else if let Some(s) = snap.as_ref() {
        (Vec::new(), s.bytes, s.bytes, s.files, s.folders, s.partial, s.errors)
    } else {
        (Vec::new(), 0, 0, 0, 0, false, 0)
    };
    let unmeasured = if scanning {
        None
    } else {
        let used = u.spaces.get(&forest::canon_path(&u.root)).or_else(|| u.spaces.get(&u.root)).and_then(|s| {
            (s.state == SpaceState::Ready).then_some(s.used)
        });
        model::unmeasured_space(forest::is_drive_root(&forest::canon_path(&u.root)), used, root_size)
    };
    let geom = assemble_geom(h, rc, u.split, &exts, view_size);
    let map_w = geom.map.right - geom.map.left;
    let map_h = geom.map.bottom - geom.map.top;
    u.cache = Some(Cache {
        rev,
        view,
        w,
        h: hgt,
        expand_gen: u.expand_gen,
        rows,
        view_size,
        root_size,
        files,
        folders,
        bytes: root_size,
        partial,
        errors,
        unmeasured,
        split_q,
        geom,
    });
    if !need.is_empty() {
        u.pending_listings = need;
    }
    let view_changed = prev.map(|(v, ..)| v != view).unwrap_or(true);
    let size_changed = prev.map(|(_, mw, mh, _)| mw != map_w || mh != map_h).unwrap_or(true);
    let rev_changed = prev.map(|(.., r)| r != rev).unwrap_or(true);
    if live.is_none() && !scanning {
        return RenderAsk::None;
    }
    if scanning {
        if scan_map_due(u.rendering, u.map.is_none(), u.last_submit.elapsed().as_millis()) {
            return RenderAsk::Now;
        }
        return RenderAsk::None;
    }
    if view_changed {
        return RenderAsk::Now;
    }
    if size_changed {
        return RenderAsk::Soon;
    }
    if rev_changed {
        let done = u.scan.as_ref().is_none_or(|s| s.done.load(Ordering::Relaxed));
        if done || (!u.rendering && u.last_submit.elapsed().as_millis() >= RENDER_GAP_MS) {
            return RenderAsk::Now;
        }
        u.rev_pending = true;
    }
    RenderAsk::None
}

fn forest_tree_rows(u: &Ui) -> (Vec<TreeRow>, Vec<String>) {
    let mut guards = Vec::new();
    for (root, live) in &u.lives {
        if let Some(g) = read_live(live) {
            guards.push((root.clone(), g));
        }
    }
    // Committed analyses only. Taking scan.live here while rebuild held the same
    // lock deadlocked the UI when a commit was waiting for write (write-preferring RwLock).
    let analyses: Vec<(&str, &Live)> = guards.iter().map(|(r, g)| (r.as_str(), &**g)).collect();
    tree::forest_rows(tree::ForestInput {
        drives: &u.drives,
        spaces: &u.spaces,
        listings: &u.listings,
        analyses: &analyses,
        expanded: &u.expanded_paths,
    })
}

fn assemble_geom(h: HWND, rc: RECT, split: f32, exts: &[(String, u64)], view_size: u64) -> Geom {
    let mut geom = shell_geom(h, rc, split);
    let dark = crate::DARK_ON.load(Ordering::Relaxed);
    let dpi = dpi_of(h);
    geom.legend_items = place_legend(geom.legend, exts, view_size, dark, dpi);
    geom
}

fn shell_geom(h: HWND, rc: RECT, split: f32) -> Geom {
    let dpi = dpi_of(h);
    let pad = px(dpi, 8);
    let gap = px(dpi, 6);
    let btn_h = px(dpi, 24);
    let back_w = button_w(h, dpi, &crate::tr(crate::Key::Back));
    let up_w = button_w(h, dpi, &crate::tr(crate::Key::DiskUp));
    let refresh_w = button_w(h, dpi, &crate::tr(crate::Key::Refresh));
    let cancel_w = button_w(h, dpi, &crate::tr(crate::Key::Cancel));
    let top = rc.top + pad;
    let back = RECT { left: rc.left + pad, top, right: rc.left + pad + back_w, bottom: top + btn_h };
    let up = RECT { left: back.right + gap, top, right: back.right + gap + up_w, bottom: top + btn_h };
    let refresh = RECT { left: up.right + gap, top, right: up.right + gap + refresh_w, bottom: top + btn_h };
    let cancel = RECT { left: rc.right - pad - cancel_w, top, right: rc.right - pad, bottom: top + btn_h };
    let path = RECT { left: refresh.right + gap, top, right: cancel.left - gap, bottom: top + btn_h };
    let status = RECT { left: rc.left + pad, top: back.bottom + px(dpi, 4), right: rc.right - pad, bottom: back.bottom + px(dpi, 4) + px(dpi, 18) };
    let body_top = status.bottom + pad;
    let body_h = (rc.bottom - pad - body_top).max(0);
    let body_w = (rc.right - rc.left - pad * 2).max(0);
    let list_w = ((body_w as f32) * split).round() as i32;
    let list_w = list_w.clamp(px(dpi, 220), (body_w - px(dpi, 280)).max(px(dpi, 220)));
    let list = RECT { left: rc.left + pad, top: body_top, right: rc.left + pad + list_w, bottom: body_top + body_h };
    let split_rc = RECT { left: list.right, top: body_top, right: list.right + px(dpi, 6), bottom: list.bottom };
    let right = RECT { left: split_rc.right, top: body_top, right: rc.right - pad, bottom: list.bottom };
    let legend_w = px(dpi, 196);
    let min_map = px(dpi, 200);
    let (map, legend) = if right.right - right.left >= legend_w + min_map {
        let legend = RECT { left: right.right - legend_w, top: right.top, right: right.right, bottom: right.bottom };
        let map = RECT { left: right.left, top: right.top, right: legend.left - gap, bottom: right.bottom };
        (map, legend)
    } else {
        let legend_h = px(dpi, 188).min((right.bottom - right.top) / 2).max(px(dpi, 140));
        let legend = RECT { left: right.left, top: right.bottom - legend_h, right: right.right, bottom: right.bottom };
        let map = RECT { left: right.left, top: right.top, right: right.right, bottom: legend.top - gap };
        (map, legend)
    };
    let head_h = px(dpi, 22);
    let head = RECT { left: list.left, top: list.top, right: list.right, bottom: list.top + head_h };
    let rows_rc = RECT { left: list.left, top: head.bottom, right: list.right, bottom: list.bottom };
    Geom {
        back,
        up,
        refresh,
        cancel,
        path,
        status,
        list,
        head,
        rows: rows_rc,
        legend,
        split: split_rc,
        map,
        row_h: px(dpi, 22).max(1),
        indent: px(dpi, 14).max(10),
        glyph: px(dpi, 12).max(10),
        size_w: px(dpi, 72),
        bar_w: px(dpi, 64),
        legend_items: Vec::new(),
    }
}

fn button_w(h: HWND, dpi: i32, label: &str) -> i32 {
    unsafe {
        let dc = GetDC(Some(h));
        let font = crate::body_font();
        let words: Vec<u16> = label.encode_utf16().collect();
        let w = crate::text_width(dc, font, &words);
        let _ = ReleaseDC(Some(h), dc);
        (w + px(dpi, crate::BTN_PAD_X) * 2).max(px(dpi, crate::BTN_MIN_W))
    }
}

fn place_legend(rect: RECT, exts: &[(String, u64)], view_size: u64, dark: bool, dpi: i32) -> Vec<LegendItem> {
    let mut items = Vec::new();
    if rect.bottom <= rect.top || rect.right <= rect.left {
        return items;
    }
    let row_h = px(dpi, 18).max(1);
    // Ten type swatches, two columns, under the extension rows. They do not colour the map.
    let groups_h = row_h * 5;
    let header = row_h;
    let gap = px(dpi, 8);
    let room = rect.bottom - rect.top - header - groups_h - gap - px(dpi, 8);
    let n = (room / row_h).clamp(0, kind::EXT_PALETTE as i32).min(exts.len() as i32) as usize;
    let top: Vec<String> = exts.iter().take(kind::EXT_PALETTE).map(|(name, _)| name.clone()).collect();
    let paint = kind::ExtPaint::build(&top, dark);
    let mut y = rect.top + px(dpi, 4) + header;
    for (ext, size) in exts.iter().take(n) {
        let label = if ext.is_empty() { "—".to_string() } else { ext.clone() };
        items.push(LegendItem {
            kind: LegendKind::Ext(ext.clone()),
            label,
            size: *size,
            pct: model::percent_text(*size, view_size),
            color: paint.rgb(ext),
            rect: RECT { left: rect.left + 4, top: y, right: rect.right - 4, bottom: y + row_h },
        });
        y += row_h;
    }
    let col_w = ((rect.right - rect.left) / 2).max(1);
    let gy = (rect.bottom - px(dpi, 4) - groups_h).max(rect.top);
    for (i, group) in kind::GROUPS.iter().enumerate() {
        let col = (i % 2) as i32;
        let row = (i / 2) as i32;
        let x = rect.left + 4 + col * col_w;
        let top = gy + row * row_h;
        items.push(LegendItem {
            kind: LegendKind::Group(*group),
            label: crate::tr(kind::label_key(*group)).to_string(),
            size: 0,
            pct: String::new(),
            color: kind::color(*group, dark),
            rect: RECT { left: x, top, right: x + col_w - 4, bottom: top + row_h },
        });
    }
    items
}

fn hot_at(u: &Ui, x: i32, y: i32) -> Hot {
    let Some(cache) = u.cache.as_ref() else { return Hot::None };
    let mosaic = u.map.as_ref().map(|m| m.mosaic.as_ref());
    hit(&cache.geom, &cache.rows, u.scroll, mosaic, x, y)
}

fn hit(g: &Geom, rows: &[TreeRow], scroll: i32, map: Option<&Mosaic>, x: i32, y: i32) -> Hot {
    if inside(g.back, x, y) {
        return Hot::Btn(Btn::Back);
    }
    if inside(g.up, x, y) {
        return Hot::Btn(Btn::Up);
    }
    if inside(g.refresh, x, y) {
        return Hot::Btn(Btn::Refresh);
    }
    if inside(g.cancel, x, y) {
        return Hot::Btn(Btn::Cancel);
    }
    if inside(g.split, x, y) {
        return Hot::Split;
    }
    if inside(g.rows, x, y) {
        let rel = y - g.rows.top + scroll;
        let idx = rel / g.row_h.max(1);
        if idx >= 0 {
            if let Some(row) = rows.get(idx as usize) {
                let rect = RECT {
                    left: g.rows.left,
                    top: g.rows.top + idx * g.row_h - scroll,
                    right: g.rows.right,
                    bottom: g.rows.top + (idx + 1) * g.row_h - scroll,
                };
                if row.has_sub && inside(glyph_at(g, row.depth, rect), x, y) {
                    return Hot::Expand(idx as u32);
                }
                return Hot::Row(idx as u32);
            }
        }
    }
    if inside(g.legend, x, y) {
        for (i, item) in g.legend_items.iter().enumerate() {
            if inside(item.rect, x, y) {
                return Hot::Legend(i);
            }
        }
        return Hot::Blank;
    }
    if inside(g.map, x, y) {
        let Some(map) = map else { return Hot::Blank };
        let local_x = x - g.map.left;
        let local_y = y - g.map.top;
        if let Some(hit) = treemap::hit_map(&map.cells, local_x, local_y) {
            let rect = RECT {
                left: g.map.left + hit.x,
                top: g.map.top + hit.y,
                right: g.map.left + hit.x + hit.w,
                bottom: g.map.top + hit.y + hit.h,
            };
            if hit.folder {
                return Hot::Folder { id: hit.node, rect, size: hit.size };
            }
            return Hot::File { id: hit.node, rect, size: hit.size };
        }
        return Hot::Blank;
    }
    Hot::None
}

fn glyph_at(g: &Geom, depth: u16, row: RECT) -> RECT {
    let x = row.left + 4 + depth as i32 * g.indent;
    let top = row.top + (g.row_h - g.glyph) / 2;
    RECT { left: x, top, right: x + g.glyph, bottom: top + g.glyph }
}

fn inside(r: RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn row_rect(cache: &Cache, scroll: i32, idx: u32) -> Option<RECT> {
    let _ = cache.rows.get(idx as usize)?;
    let y = cache.geom.rows.top + idx as i32 * cache.geom.row_h - scroll;
    Some(RECT { left: cache.geom.rows.left, top: y, right: cache.geom.rows.right, bottom: y + cache.geom.row_h })
}

fn paint(h: HWND, dc: HDC, rc: RECT) {
    ensure_cache(h);
    let snap = UI.with(|u| {
        let u = u.borrow();
        Snap {
            cache: u.cache.clone(),
            scan: u.scan.clone(),
            hot: u.hot,
            down: u.down,
            selected: u.selected,
            folder: u.selected_folder,
            filter: u.filter.clone(),
            path: view_path(&u),
            scroll: u.scroll,
            no_back: u.nav.history.is_empty(),
            no_up: u.nav.view == 0,
            can_refresh: forest::refresh_root(&u.session.analyses, &u.selected_path.clone().unwrap_or_else(|| view_path(&u))).is_some(),
            cancelling: u.session.cancel_notice || u.session.scanning.as_ref().is_some_and(|s| s.cancelling),
            reading: u.reading.lock().map(|g| g.clone()).unwrap_or_default(),
            selected_path: u.selected_path.clone(),
            rendering: u.rendering,
            timings: u.map.as_ref().map(|m| (m.layout_ms, m.paint_ms, m.leaves, m.rects, m.w, m.h)),
        }
    });
    let Some(ref cache) = snap.cache else {
        unsafe { crate::fill(dc, rc, crate::pal().bg); }
        return;
    };
    let p = crate::pal();
    let dark = crate::DARK_ON.load(Ordering::Relaxed);
    unsafe {
        crate::fill(dc, rc, p.bg);
        crate::fill(dc, cache.geom.list, p.card);
        crate::fill(dc, cache.geom.map, p.card);
        crate::fill(dc, cache.geom.legend, p.card);
        let font = crate::body_font();
        let small = meta_font();
        paint_buttons(dc, h, cache, &snap, font);
        crate::text_path(dc, cache.geom.path, show_path(&snap.path), font, p.text, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        let scan_status = status_line(&snap, cache);
        let status = hover_line(cache, snap.hot, snap.selected, &scan_status);
        crate::text_path(dc, cache.geom.status, &status, small, p.sub, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
        paint_tree(dc, cache, snap.selected_path.as_deref(), snap.scroll, font, small, p, dark);
        let mid_scan = snap.scan.as_ref().is_some_and(|s| !s.done.load(Ordering::Relaxed) && !s.cancel.load(Ordering::Relaxed));
        if mid_scan && snap.timings.is_none() {
            crate::text_path(dc, cache.geom.map, crate::tr(crate::Key::DiskAnalyzing), font, p.sub, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        } else {
            blit_map(dc, cache.geom.map);
            paint_marks(dc, cache.geom.map, snap.selected, snap.folder, snap.hot, p);
        }
        paint_legend(dc, cache, snap.filter.as_ref(), small, p, dark);
    }
    let _ = h;
}

fn result_extras(cache: &Cache) -> String {
    let mut parts = Vec::new();
    if cache.errors > 0 {
        parts.push(crate::tf(crate::Key::DiskUnreadFolders, &[("count", &cache.errors.to_string())]));
    }
    if let Some(n) = cache.unmeasured {
        parts.push(crate::tf(crate::Key::DiskUnmeasured, &[("size", &crate::human(n))]));
    }
    parts.join("  ")
}

fn with_extras(line: String, cache: &Cache) -> String {
    let extra = result_extras(cache);
    if extra.is_empty() || line.contains(&extra) {
        line
    } else {
        format!("{line}  {extra}")
    }
}

fn hover_line(cache: &Cache, hot: Hot, selected: Option<u32>, fallback: &str) -> String {
    if let Some(line) = path_size_line(cache, hot) {
        return with_extras(line, cache);
    }
    if let Some(id) = selected {
        if let Some((path, size, share)) = UI.with(|u| node_path_share(&u.borrow(), id)) {
            if !path.is_empty() {
                return with_extras(
                    format!("{path}   {}   {}", crate::human(size), model::percent_text(size, share)),
                    cache,
                );
            }
        }
    }
    fallback.to_string()
}

fn path_size_line(cache: &Cache, hot: Hot) -> Option<String> {
    match hot {
        Hot::Row(idx) => {
            let row = cache.rows.get(idx as usize)?;
            Some(row_hover_line(row))
        }
        Hot::File { id, size, .. } | Hot::Folder { id, size, .. } => {
            if let Some(row) = cache.rows.iter().find(|r| r.id == Some(id)) {
                return Some(format!("{}   {}   {}", row.path, crate::human(size), model::percent_text(size, if row.bar_whole > 0 { row.bar_whole } else { size })));
            }
            let (path, share) = UI.with(|u| {
                let u = u.borrow();
                (path_of(&u, id), share_base_of(&u, id).unwrap_or(size))
            });
            if path.is_empty() {
                None
            } else {
                Some(format!("{path}   {}   {}", crate::human(size), model::percent_text(size, share)))
            }
        }
        _ => None,
    }
}

fn row_hover_line(row: &ForestRow) -> String {
    let (shown, part, whole) = if row.is_drive {
        let used = row.drive_used.unwrap_or(row.size);
        (used, used, row.drive_total.unwrap_or(0))
    } else {
        let whole = if row.bar_whole > 0 { row.bar_whole } else { row.size };
        (row.size, row.size, whole)
    };
    if whole > 0 {
        format!("{}   {}   {}", row.path, crate::human(shown), model::percent_text(part, whole))
    } else {
        format!("{}   {}", row.path, crate::human(shown))
    }
}

fn share_base_of(u: &Ui, id: u32) -> Option<u64> {
    let live = display_live(u)?;
    let g = read_live(&live)?;
    Some(g.share_base(id))
}

fn node_path_share(u: &Ui, id: u32) -> Option<(String, u64, u64)> {
    let live = display_live(u)?;
    let g = read_live(&live)?;
    let n = g.get(id)?;
    Some((g.path_in(id, &display_root(u)), n.size, g.share_base(id)))
}

fn status_line(snap: &Snap, cache: &Cache) -> String {
    if snap.cancelling {
        if snap.scan.is_none() {
            return crate::tr(crate::Key::Cancelled).to_string();
        }
        return crate::tr(crate::Key::DiskCanceling).to_string();
    }
    let (done, cancelled, elapsed) = snap
        .scan
        .as_ref()
        .map(|s| {
            let done = s.done.load(Ordering::Relaxed);
            let elapsed = if done { s.elapsed_ms.load(Ordering::Relaxed) } else { s.started.elapsed().as_millis() as u64 };
            (done, s.cancel.load(Ordering::Relaxed), elapsed)
        })
        .unwrap_or((true, false, 0));
    let (files, folders, bytes, partial) = if !done {
        snap.scan
            .as_ref()
            .map(|s| (s.files.load(Ordering::Relaxed), s.folders.load(Ordering::Relaxed), s.bytes.load(Ordering::Relaxed), s.partial.load(Ordering::Relaxed)))
            .unwrap_or((cache.files, cache.folders, cache.bytes, cache.partial))
    } else {
        (cache.files, cache.folders, cache.bytes, cache.partial)
    };
    let state = if !done {
        crate::tr(crate::Key::Scanning).to_string()
    } else if cancelled {
        crate::tr(crate::Key::Cancelled).to_string()
    } else if cache.files == 0 && cache.folders == 0 && snap.scan.is_none() && files == 0 {
        String::new()
    } else if partial {
        crate::tr(crate::Key::DiskPartial).to_string()
    } else {
        crate::tr(crate::Key::ToolbarDone).to_string()
    };
    if state.is_empty() {
        return String::new();
    }
    let progress = crate::tf(
        crate::Key::DiskProgress,
        &[("files", &files.to_string()), ("folders", &folders.to_string()), ("size", &crate::human(bytes))],
    );
    let mut base = format!("{state}  {progress}  {}", model::elapsed_text(elapsed));
    if !done && !snap.reading.is_empty() {
        base = format!("{base}  {}", crate::tf(crate::Key::DiskReading, &[("path", show_path(&snap.reading))]));
    }
    if done && !cancelled {
        let extra = result_extras(cache);
        if !extra.is_empty() {
            base = format!("{base}  {extra}");
        }
    }
    if snap.rendering {
        return format!("{base}  {}", crate::tr(crate::Key::DiskRendering));
    }
    if done {
        if let Some((layout_ms, paint_ms, leaves, rects, w, h)) = snap.timings {
            return format!("{base}  layout {layout_ms} ms  paint {paint_ms} ms  {leaves} leaves  {rects} rects  {w}×{h}");
        }
    }
    base
}

unsafe fn paint_buttons(dc: HDC, h: HWND, cache: &Cache, snap: &Snap, font: HFONT) {
    let dpi = dpi_of(h);
    let ground = crate::pal().bg;
    let draw = |rect, btn: Btn, label, enabled| {
        let hot = match snap.hot {
            Hot::Btn(b) if b == btn => Some(btn),
            _ => None,
        };
        let down = snap.down.filter(|b| *b == btn);
        let mut vis = if enabled { crate::visual_from_pointer(btn, hot, down) } else { crate::ButtonVisual { state: crate::ButtonState::Disabled, focus: false } };
        vis.focus = false;
        crate::paint_button(dc, rect, crate::ButtonKind::Secondary, vis, label, font, dpi, ground, crate::FocusRing::Outside);
    };
    draw(cache.geom.back, Btn::Back, crate::tr(crate::Key::Back), !snap.no_back);
    draw(cache.geom.up, Btn::Up, crate::tr(crate::Key::DiskUp), !snap.no_up);
    draw(cache.geom.refresh, Btn::Refresh, crate::tr(crate::Key::Refresh), snap.can_refresh);
    let cancel_on = snap.scan.as_ref().is_some_and(|s| !s.done.load(Ordering::Relaxed));
    draw(cache.geom.cancel, Btn::Cancel, crate::tr(crate::Key::Cancel), cancel_on);
}

unsafe fn paint_tree(dc: HDC, cache: &Cache, folder_path: Option<&str>, scroll: i32, font: HFONT, small: HFONT, p: &crate::Palette, dark: bool) {
    let g = &cache.geom;
    let head = g.head;
    // The bar is this folder's size divided by the scan root, so zooming does not rescale it.
    crate::text(dc, RECT { right: head.right - g.size_w - g.bar_w, ..head }, crate::tr(crate::Key::Name), small, p.sub, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    crate::text(dc, RECT { left: head.right - g.size_w - g.bar_w, right: head.right - g.bar_w, ..head }, crate::tr(crate::Key::Size), small, p.sub, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
    crate::text(dc, RECT { left: head.right - g.bar_w, right: head.right - 6, ..head }, "%", small, p.sub, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    let saved = SaveDC(dc);
    IntersectClipRect(dc, g.rows.left, g.rows.top, g.rows.right, g.rows.bottom);
    for (i, row) in cache.rows.iter().enumerate() {
        let y = g.rows.top + i as i32 * g.row_h - scroll;
        if y + g.row_h < g.rows.top || y > g.rows.bottom {
            continue;
        }
        let rect = RECT { left: g.rows.left, top: y, right: g.rows.right, bottom: y + g.row_h };
        let selected = folder_path.is_some_and(|p| p.eq_ignore_ascii_case(&row.path));
        if selected {
            crate::fill(dc, rect, crate::blend(p.card, crate::live_accent(), if dark { 0.35 } else { 0.18 }));
        }
        let ink = if row.analyzed { p.text } else { p.sub };
        let glyph = glyph_at(g, row.depth, rect);
        if row.has_sub {
            crate::text(dc, glyph, if row.expanded { "−" } else { "+" }, small, ink, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        }
        let name_r = RECT { left: glyph.right + 4, right: rect.right - g.size_w - g.bar_w, ..rect };
        crate::text(dc, name_r, &row.name, font, ink, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        if row.analyzed {
            crate::text(dc, RECT { left: rect.right - g.size_w - g.bar_w, right: rect.right - g.bar_w - 4, ..rect }, &crate::human(row.size), small, p.sub, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
        }
        let bar = RECT { left: rect.right - g.bar_w, top: rect.top + 6, right: rect.right - 8, bottom: rect.bottom - 6 };
        if bar.right > bar.left && bar.bottom > bar.top {
            let (fill_n, whole) = if row.is_drive {
                (row.drive_used.unwrap_or(0), row.drive_total.unwrap_or(0))
            } else if row.analyzed {
                (row.size, if row.bar_whole == 0 { cache.root_size } else { row.bar_whole })
            } else {
                (0, 0)
            };
            if whole > 0 || row.is_drive {
                crate::fill(dc, bar, p.pill);
                let span = bar.right - bar.left;
                let w = if whole == 0 { 0 } else { ((fill_n as f64 / whole as f64) * span as f64).round() as i32 };
                if w > 0 {
                    let color = if row.analyzed || row.is_drive { crate::live_accent() } else { p.sub };
                    crate::fill(dc, RECT { right: bar.left + w.min(span), ..bar }, color);
                }
            }
        }
    }
    if saved != 0 {
        let _ = RestoreDC(dc, saved);
    }
}

unsafe fn blit_map(dc: HDC, map: RECT) {
    let pic = UI.with(|u| {
        let u = u.borrow();
        u.map.as_ref().map(|m| (m.bmp, m.w, m.h))
    });
    let Some((bmp, w, h)) = pic else { return };
    if bmp.is_invalid() || w < 1 || h < 1 {
        return;
    }
    let mem = CreateCompatibleDC(Some(dc));
    if mem.is_invalid() {
        return;
    }
    let old = SelectObject(mem, bmp.into());
    let _ = BitBlt(dc, map.left, map.top, w.min(map.right - map.left), h.min(map.bottom - map.top), Some(mem), 0, 0, SRCCOPY);
    SelectObject(mem, old);
    let _ = DeleteDC(mem);
}

unsafe fn paint_marks(dc: HDC, map: RECT, selected: Option<u32>, folder: Option<u32>, hot: Hot, p: &crate::Palette) {
    let map_of = |x: i32, y: i32, w: i32, h: i32| RECT {
        left: map.left + x,
        top: map.top + y,
        right: map.left + x + w,
        bottom: map.top + y + h,
    };
    let bounds = |id: u32| -> Option<RECT> {
        UI.with(|u| {
            let u = u.borrow();
            let pic = u.map.as_ref()?;
            let (x, y, w, h) = treemap::bounds_of(&pic.mosaic.cells, id)?;
            Some(map_of(x, y, w, h))
        })
    };
    let file_rect = |id: u32| -> Option<RECT> {
        UI.with(|u| {
            let u = u.borrow();
            let pic = u.map.as_ref()?;
            let cell = pic.mosaic.cells.iter().find(|c| c.node == id && c.kind == treemap::KIND_FILE)?;
            Some(map_of(cell.x, cell.y, cell.w, cell.h))
        })
    };
    // Dim everything around the selected folder so the region is obvious at a glance.
    let region = folder.and_then(bounds).or_else(|| selected.and_then(bounds));
    if let Some(hole) = region {
        dim_outside(dc, map, hole);
        contrast_frame(dc, hole, 3);
    }
    if let Some(id) = selected {
        if folder != Some(id) {
            if let Some(rect) = file_rect(id).or_else(|| bounds(id)) {
                contrast_frame(dc, rect, 2);
            }
        }
    }
    let hover = match hot {
        Hot::File { id, rect, .. } | Hot::Folder { id, rect, .. } if selected != Some(id) => Some(rect),
        _ => None,
    };
    if let Some(rect) = hover {
        crate::frame(dc, rect, 1, p.text);
    }
}

unsafe fn dim_outside(dc: HDC, map: RECT, hole: RECT) {
    let mw = map.right - map.left;
    let mh = map.bottom - map.top;
    if mw < 2 || mh < 2 {
        return;
    }
    let hole = RECT {
        left: hole.left.max(map.left),
        top: hole.top.max(map.top),
        right: hole.right.min(map.right),
        bottom: hole.bottom.min(map.bottom),
    };
    if hole.right - hole.left >= mw && hole.bottom - hole.top >= mh {
        return;
    }
    let saved = SaveDC(dc);
    IntersectClipRect(dc, map.left, map.top, map.right, map.bottom);
    if hole.right > hole.left && hole.bottom > hole.top {
        ExcludeClipRect(dc, hole.left, hole.top, hole.right, hole.bottom);
    }
    // Premultiplied ~55% black veil; the selected region stays full colour.
    crate::blit_bgra(dc, map, 1, 1, &[0, 0, 0, 140]);
    if saved != 0 {
        let _ = RestoreDC(dc, saved);
    }
}

unsafe fn contrast_frame(dc: HDC, rect: RECT, w: i32) {
    let w = w.max(2);
    let outer = RECT {
        left: rect.left - 1,
        top: rect.top - 1,
        right: rect.right + 1,
        bottom: rect.bottom + 1,
    };
    crate::frame(dc, outer, w, 0xFFFFFF);
    crate::frame(dc, rect, w, 0x000000);
}

unsafe fn paint_legend(dc: HDC, cache: &Cache, filter: Option<&Highlight>, font: HFONT, p: &crate::Palette, _dark: bool) {
    let rect = cache.geom.legend;
    crate::text(
        dc,
        RECT { left: rect.left + 8, top: rect.top + 2, right: rect.right - 4, bottom: rect.top + cache.geom.row_h },
        crate::tr(crate::Key::DiskExtensions),
        font,
        p.sub,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );
    for item in &cache.geom.legend_items {
        let on = match (&item.kind, filter) {
            (LegendKind::Ext(ext), Some(Highlight::Ext(want))) => ext == want,
            (LegendKind::Group(group), Some(Highlight::Group(want))) => group == want,
            _ => false,
        };
        if on {
            crate::fill(dc, item.rect, crate::blend(p.card, crate::live_accent(), 0.22));
        }
        let sw = RECT { left: item.rect.left + 2, top: item.rect.top + (item.rect.bottom - item.rect.top - 10) / 2, right: item.rect.left + 12, bottom: item.rect.top + (item.rect.bottom - item.rect.top - 10) / 2 + 10 };
        crate::fill(dc, sw, item.color);
        let pct_w = if item.pct.is_empty() { 0 } else { 40 };
        let size_w = if item.size == 0 { 0 } else { 56 };
        let label_r = RECT { left: sw.right + 4, right: item.rect.right - pct_w - size_w, ..item.rect };
        crate::text(dc, label_r, &item.label, font, p.text, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        if size_w > 0 {
            crate::text(dc, RECT { left: label_r.right, right: item.rect.right - pct_w, ..item.rect }, &crate::human(item.size), font, p.sub, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
        }
        if pct_w > 0 {
            crate::text(dc, RECT { left: item.rect.right - pct_w, ..item.rect }, &item.pct, font, p.sub, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
        }
    }
}

unsafe fn meta_font() -> HFONT {
    if let Some(font) = crate::app_try(|a| a.small_font) {
        if !font.0.is_null() && !font.is_invalid() {
            return font;
        }
    }
    crate::body_font()
}

fn drop_bmp(bmp: HBITMAP) {
    if !bmp.0.is_null() && !bmp.is_invalid() {
        unsafe { let _ = DeleteObject(bmp.into()); }
    }
}

fn drop_map(u: &mut Ui) {
    if let Some(pic) = u.map.take() {
        drop_bmp(pic.bmp);
    }
}

struct DoneMap {
    ticket: u64,
    /// `HBITMAP` bits. The handle type is not `Send`, so the worker passes the pointer as an integer.
    bmp: isize,
    w: i32,
    h: i32,
    mosaic: Arc<Mosaic>,
    layout_ms: u32,
    paint_ms: u32,
    highlight: Option<Highlight>,
}

fn hbmp(bits: isize) -> HBITMAP {
    HBITMAP(bits as *mut core::ffi::c_void)
}

enum Job {
    Full {
        ticket: u64,
        tickets: Arc<AtomicU64>,
        hwnd: isize,
        live: Arc<RwLock<Live>>,
        view: u32,
        w: i32,
        h: i32,
        dark: bool,
        ground: u32,
        highlights: Arc<Mutex<Option<Highlight>>>,
    },
    Recolor {
        ticket: u64,
        tickets: Arc<AtomicU64>,
        hwnd: isize,
        mosaic: Arc<Mosaic>,
        w: i32,
        h: i32,
        ground: u32,
        highlights: Arc<Mutex<Option<Highlight>>>,
    },
}

struct Pump {
    tx: Mutex<Option<mpsc::Sender<()>>>,
    job: Mutex<Option<Job>>,
    done: Mutex<Option<DoneMap>>,
}

fn pump() -> &'static Pump {
    static PUMP: OnceLock<Pump> = OnceLock::new();
    PUMP.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        let _ = std::thread::Builder::new().name("maguro-disk-map".into()).spawn(move || render_loop(rx));
        Pump { tx: Mutex::new(Some(tx)), job: Mutex::new(None), done: Mutex::new(None) }
    })
}

fn submit(job: Job) {
    let pump = pump();
    if let Ok(mut slot) = pump.job.lock() {
        *slot = Some(job);
    }
    if let Ok(tx) = pump.tx.lock() {
        if let Some(tx) = tx.as_ref() {
            let _ = tx.send(());
        }
    }
}

fn render_loop(rx: Receiver<()>) {
    while rx.recv().is_ok() {
        let job = pump().job.lock().ok().and_then(|mut g| g.take());
        if let Some(job) = job {
            run_job(job);
        }
    }
}

fn run_job(job: Job) {
    match job {
        Job::Full { ticket, tickets, hwnd, live, view, w, h, dark, ground, highlights } => {
            if tickets.load(Ordering::Relaxed) != ticket || w < 1 || h < 1 {
                return;
            }
            let t0 = Instant::now();
            let built = {
                let g = live.read().unwrap_or_else(|e| e.into_inner());
                let stop = || tickets.load(Ordering::Relaxed) != ticket;
                if stop() {
                    return;
                }
                let Some(mut mosaic) = treemap::layout_mosaic(&*g, view, w, h, &stop) else { return };
                for cell in &mut mosaic.cells {
                    if cell.kind == treemap::KIND_REST {
                        cell.group = g.group_of_ext(cell.ext) as u8;
                    }
                }
                let names = g.ext_names().to_vec();
                let totals = g.extension_totals(view);
                let top: Vec<String> = totals.iter().take(kind::EXT_PALETTE).map(|(n, _)| n.clone()).collect();
                let paint = kind::ExtPaint::build(&top, dark);
                mosaic.ext_color = names.iter().map(|n| paint.rgb(n)).collect();
                mosaic.ext_names = names;
                mosaic
            };
            let layout_ms = t0.elapsed().as_millis() as u32;
            if tickets.load(Ordering::Relaxed) != ticket {
                return;
            }
            let highlight = highlights.lock().ok().and_then(|g| g.clone());
            let t1 = Instant::now();
            let Some(bmp) = paint_dib(&built, w, h, highlight.as_ref(), ground) else { return };
            let paint_ms = t1.elapsed().as_millis() as u32;
            publish(tickets, ticket, hwnd, bmp, w, h, built, layout_ms, paint_ms, highlight);
        }
        Job::Recolor { ticket, tickets, hwnd, mosaic, w, h, ground, highlights } => {
            if tickets.load(Ordering::Relaxed) != ticket {
                return;
            }
            let highlight = highlights.lock().ok().and_then(|g| g.clone());
            let t1 = Instant::now();
            let Some(bmp) = paint_dib(&mosaic, w, h, highlight.as_ref(), ground) else { return };
            let paint_ms = t1.elapsed().as_millis() as u32;
            if tickets.load(Ordering::Relaxed) != ticket {
                drop_bmp(bmp);
                return;
            }
            publish(tickets, ticket, hwnd, bmp, w, h, (*mosaic).clone(), 0, paint_ms, highlight);
        }
    }
}

fn publish(tickets: Arc<AtomicU64>, ticket: u64, hwnd: isize, bmp: HBITMAP, w: i32, h: i32, mosaic: Mosaic, layout_ms: u32, paint_ms: u32, highlight: Option<Highlight>) {
    if tickets.load(Ordering::Relaxed) != ticket {
        drop_bmp(bmp);
        return;
    }
    let done = DoneMap { ticket, bmp: bmp.0 as isize, w, h, mosaic: Arc::new(mosaic), layout_ms, paint_ms, highlight };
    if let Ok(mut slot) = pump().done.lock() {
        if let Some(old) = slot.take() {
            drop_bmp(hbmp(old.bmp));
        }
        *slot = Some(done);
    }
    unsafe {
        let hwnd = HWND(hwnd as *mut core::ffi::c_void);
        if !IsWindow(Some(hwnd)).as_bool() {
            if let Ok(mut slot) = pump().done.lock() {
                if let Some(old) = slot.take() {
                    drop_bmp(hbmp(old.bmp));
                }
            }
            return;
        }
        let _ = PostMessageW(Some(hwnd), WM_DISK_MAP, WPARAM(ticket as usize), LPARAM(0));
    }
}

fn paint_dib(mosaic: &Mosaic, w: i32, h: i32, highlight: Option<&Highlight>, ground: u32) -> Option<HBITMAP> {
    if w < 1 || h < 1 || w > 8192 || h > 8192 {
        return None;
    }
    unsafe {
        let screen = GetDC(None);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let bmp = CreateDIBSection(Some(screen), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok();
        let _ = ReleaseDC(None, screen);
        let bmp = bmp?;
        if bits.is_null() {
            drop_bmp(bmp);
            return None;
        }
        let len = (w as usize).saturating_mul(h as usize);
        let buf = std::slice::from_raw_parts_mut(bits.cast::<u32>(), len);
        let names = &mosaic.ext_names;
        let colors = &mosaic.ext_color;
        treemap::paint_cells(buf, w, w, h, &mosaic.cells, |cell| {
            let base = colors.get(cell.ext as usize).copied().unwrap_or_else(|| kind::palette_rgb(0, false));
            match highlight {
                None => base,
                Some(Highlight::Ext(want)) => {
                    let lit = names.get(cell.ext as usize).is_some_and(|n| n == want);
                    if lit { crate::blend(base, 0xFFFFFF, 0.30) } else { crate::blend(base, ground, 0.74) }
                }
                Some(Highlight::Group(group)) => {
                    let lit = cell.group == *group as u8;
                    if lit { crate::blend(base, 0xFFFFFF, 0.30) } else { crate::blend(base, ground, 0.74) }
                }
            }
        });
        Some(bmp)
    }
}

fn request_full(h: HWND, debounce: bool) {
    UI.with(|u| {
        let mut u = u.borrow_mut();
        u.ticket.fetch_add(1, Ordering::Relaxed);
        u.rendering = true;
        u.rev_pending = false;
    });
    if debounce {
        unsafe { let _ = SetTimer(Some(h), TIMER_RENDER, 80, None); }
        return;
    }
    unsafe { let _ = KillTimer(Some(h), TIMER_RENDER); }
    let ticket = UI.with(|u| u.borrow().ticket.load(Ordering::Relaxed));
    launch_full(h, ticket);
}

fn launch_full(h: HWND, ticket: u64) {
    let packed = UI.with(|u| {
        let mut u = u.borrow_mut();
        if u.ticket.load(Ordering::Relaxed) != ticket {
            return None;
        }
        let live = display_live(&u);
        let map = u.cache.as_ref().map(|c| c.geom.map);
        let (Some(live), Some(map)) = (live, map) else {
            u.rendering = false;
            return None;
        };
        let w = map.right - map.left;
        let hgt = map.bottom - map.top;
        if w < 1 || hgt < 1 {
            u.rendering = false;
            return None;
        }
        u.last_submit = Instant::now();
        u.rendering = true;
        Some((live, u.nav.view, w, hgt, u.ticket.clone(), u.highlight.clone()))
    });
    let Some((live, view, w, hgt, tickets, highlights)) = packed else { return };
    let dark = crate::DARK_ON.load(Ordering::Relaxed);
    let ground = crate::pal().card;
    submit(Job::Full {
        ticket,
        tickets,
        hwnd: h.0 as isize,
        live,
        view,
        w,
        h: hgt,
        dark,
        ground,
        highlights,
    });
}

fn request_recolor(h: HWND) {
    let packed = UI.with(|u| {
        let u = u.borrow();
        if u.rendering {
            return None;
        }
        let pic = u.map.as_ref()?;
        Some((u.ticket.load(Ordering::Relaxed), u.ticket.clone(), pic.mosaic.clone(), pic.w, pic.h, u.highlight.clone()))
    });
    let Some((ticket, tickets, mosaic, w, hgt, highlights)) = packed else { return };
    let ground = crate::pal().card;
    submit(Job::Recolor { ticket, tickets, hwnd: h.0 as isize, mosaic, w, h: hgt, ground, highlights });
}

fn take_map(h: HWND) {
    let done = pump().done.lock().ok().and_then(|mut g| g.take());
    let Some(done) = done else { return };
    let follow = UI.with(|u| {
        let mut u = u.borrow_mut();
        if done.ticket != u.ticket.load(Ordering::Relaxed) {
            drop_bmp(hbmp(done.bmp));
            return (false, false);
        }
        let leaves = done.mosaic.leaf_count() as u32;
        let rects = done.mosaic.cells.len() as u32;
        let paint_ms = done.paint_ms;
        let w = done.w;
        let hgt = done.h;
        let kept_layout = if done.layout_ms == 0 { u.map.as_ref().map(|m| m.layout_ms).unwrap_or(0) } else { done.layout_ms };
        if let Some(old) = u.map.take() {
            drop_bmp(old.bmp);
        }
        u.map = Some(MapPic { bmp: hbmp(done.bmp), w, h: hgt, mosaic: done.mosaic, layout_ms: kept_layout, paint_ms, leaves, rects });
        u.rendering = false;
        if kept_layout > 0 && done.layout_ms > 0 {
            crate::crash::log(&format!("disk-map layout_ms={kept_layout} paint_ms={paint_ms} leaves={leaves} rects={rects} view={w}x{hgt}"));
        }
        let hl_now = u.highlight.lock().ok().and_then(|g| g.clone());
        let stale_hl = hl_now != done.highlight;
        let scan_done = u.scan.as_ref().is_some_and(|s| s.done.load(Ordering::Relaxed));
        let follow = u.rev_pending && (scan_done || u.last_submit.elapsed().as_millis() >= RENDER_GAP_MS);
        if follow {
            u.rev_pending = false;
        }
        (follow, stale_hl && !follow)
    });
    if follow.0 {
        request_full(h, false);
    } else if follow.1 {
        request_recolor(h);
    }
}

fn scan_map_due(rendering: bool, map_empty: bool, last_submit_ms: u128) -> bool {
    if rendering {
        return false;
    }
    map_empty || last_submit_ms >= SCAN_MAP_GAP_MS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mid_scan_map_is_throttled_to_about_one_second() {
        assert!(!scan_map_due(true, true, 5_000));
        assert!(scan_map_due(false, true, 0));
        assert!(!scan_map_due(false, false, 200));
        assert!(scan_map_due(false, false, 1_000));
    }

    #[test]
    fn title_formatter_receives_the_drilled_path() {
        let prev = crate::UI.load(Ordering::Relaxed);
        crate::UI.store(0, Ordering::Relaxed);
        let drilled = model::current_path(r"C:\Windows", &["assembly"]);
        assert_eq!(drilled, r"C:\Windows\assembly");
        assert_eq!(title_for(&drilled), "Disk usage — C:\\Windows\\assembly");
        let back = model::current_path(r"C:\", &[]);
        assert_eq!(back, r"C:\");
        assert_eq!(title_for(&back), "Disk usage — C:\\");
        crate::UI.store(prev, Ordering::Relaxed);
    }

    #[test]
    fn sent_mouse_move_does_not_arm_leave_tracking() {
        assert!(track_leave(false));
        assert!(!track_leave(true));
    }
}
