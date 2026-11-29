//! Disk-usage tool window. One top-level window, owned by the main Maguro window.
//!
//! The left side is a folder tree. Each row is a folder, with its size and a bar of
//! that folder's size against the scan root (not the folder on screen). Rows are built
//! only for the open branches. The centre is a nested treemap of the folder on screen:
//! every visible file is a leaf, and a folder is the frame around its children.
//! A 1 px light edge and a 1 px dark edge fake a cushion; there is no per-pixel ridge.
//! The legend sits to the right of the map, or under it when the window is narrow.
//!
//! Click a leaf or a folder frame to select it and reveal its folder in the tree.
//! Double-click a folder to zoom in. Double-click a file to open it. Hover uses the
//! `WM_MOUSEMOVE` lParam. The title and the top-bar path follow `Ui.nav.view`.
//! Esc or the close box cancels the scan and destroys the window.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::ShellExecuteW;

use crate::px;
use super::kind::{self, Group};
use super::menu::scan_target_strs;
use super::model::{self, Live};
use super::scan;
use super::treemap::{self, ChildIn, DirSource, Highlight, LeafKind, RectF};
use crate::imports::*;

const WM_DISK_DONE: u32 = WM_APP + 120;
const TIMER_POLL: usize = 1;
const TIMER_REVEAL: usize = 3;
const TIP_TOOL: usize = 62;
const CLASS: PCWSTR = w!("MaguroDiskUsage");

#[derive(Clone, Copy, PartialEq, Eq)]
enum Btn {
    Back,
    Up,
    Cancel,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hot {
    None,
    Btn(Btn),
    Split,
    Row(u32),
    Expand(u32),
    Tile(u32),
    Small(u32),
    Legend(usize),
    Blank,
}

#[derive(Clone)]
struct TreeRow {
    id: u32,
    depth: u16,
    name: String,
    path: String,
    size: u64,
    files: u64,
    folders: u64,
    partial: bool,
    has_sub: bool,
    expanded: bool,
}

#[derive(Clone)]
struct TileHit {
    id: u32,
    is_dir: bool,
    is_small: bool,
    rect: RECT,
    name: String,
    path: String,
    size: u64,
    ext: String,
    group: Group,
    files: u64,
    folders: u64,
    partial: bool,
}

#[derive(Clone)]
struct FrameHit {
    id: u32,
    depth: u32,
    rect: RECT,
    name: String,
    path: String,
    size: u64,
    files: u64,
    folders: u64,
    partial: bool,
}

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
    tiles: Vec<TileHit>,
    frames: Vec<FrameHit>,
    legend_items: Vec<LegendItem>,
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
    geom: Geom,
}

struct Scan {
    cancel: Arc<AtomicBool>,
    live: Arc<Mutex<Live>>,
    started: Instant,
    used_mft: AtomicBool,
    done: AtomicBool,
    elapsed_ms: AtomicU64,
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
    gen: u64,
    scan: Option<Arc<Scan>>,
    cache: Option<Cache>,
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
            gen: 0,
            scan: None,
            cache: None,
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
}

struct LiveSrc<'a>(&'a Live);

impl DirSource for LiveSrc<'_> {
    fn size(&self, id: u32) -> u64 {
        self.0.get(id).map(|n| n.size).unwrap_or(0)
    }
    fn files(&self, id: u32) -> u64 {
        self.0.get(id).map(|n| n.files).unwrap_or(0)
    }
    fn children(&self, id: u32, limit: usize) -> (Vec<ChildIn>, u64) {
        self.0.child_batch(id, limit)
    }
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
    start_scan(hwnd, pane, path);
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
    let Some(scan) = u.scan.as_ref() else {
        return u.root.clone();
    };
    let g = scan.live.lock().unwrap_or_else(|e| e.into_inner());
    g.path_in(u.nav.view, &u.root)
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

fn show_path(path: &str) -> &str {
    path.strip_prefix(r"\\?\").unwrap_or(path)
}

fn leaf_name(path: &str) -> String {
    let trimmed = path.trim_end_matches('\\');
    trimmed.rsplit('\\').next().filter(|s| !s.is_empty()).unwrap_or(trimmed).to_string()
}

unsafe fn start_scan(hwnd: HWND, pane: usize, path: &str) {
    // Off unless the user opted in. No UAC prompt; an unelevated process falls back to the walk.
    let allow_mft = crate::app(|a| a.s.disk_usage_mft);
    let cancel = Arc::new(AtomicBool::new(false));
    let live = Arc::new(Mutex::new(Live::new(&leaf_name(path))));
    let scan = Arc::new(Scan {
        cancel: cancel.clone(),
        live: live.clone(),
        started: Instant::now(),
        used_mft: AtomicBool::new(false),
        done: AtomicBool::new(false),
        elapsed_ms: AtomicU64::new(0),
    });
    let gen = UI.with(|u| {
        let mut u = u.borrow_mut();
        if let Some(old) = u.scan.take() {
            old.cancel.store(true, Ordering::Relaxed);
        }
        u.gen = u.gen.wrapping_add(1);
        u.pane = pane;
        u.root = path.to_string();
        u.nav = model::ViewNav::new();
        u.expanded.clear();
        u.expanded.insert(0);
        u.expand_gen = u.expand_gen.wrapping_add(1);
        u.selected = None;
        u.selected_folder = None;
        u.filter = None;
        u.scroll = 0;
        u.cache = None;
        u.scan = Some(scan.clone());
        u.gen
    });
    apply_title();
    let _ = SetTimer(Some(hwnd), TIMER_POLL, 150, None);
    let path_buf = std::path::PathBuf::from(path);
    let workers = scan::worker_count();
    let hwnd_bits = hwnd.0 as isize;
    std::thread::spawn(move || {
        let started = Instant::now();
        let used = AtomicBool::new(false);
        scan::fill(&live, &path_buf, &cancel, allow_mft, workers, &|_| {}, &used);
        let ms = started.elapsed().as_millis() as u64;
        scan.used_mft.store(used.load(Ordering::Relaxed), Ordering::Relaxed);
        scan.elapsed_ms.store(ms, Ordering::Relaxed);
        scan.done.store(true, Ordering::Relaxed);
        let (files, folders, bytes, partial) = live
            .lock()
            .map(|g| (g.root_files(), g.root_folders(), g.root_size(), g.partial))
            .unwrap_or((0, 0, 0, true));
        crate::crash::log(&scan::scan_log_line(
            &path_buf.display().to_string(),
            ms,
            files,
            folders,
            bytes,
            partial,
            cancel.load(Ordering::Relaxed),
            used.load(Ordering::Relaxed),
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
        WM_DISK_DONE => {
            let _ = InvalidateRect(Some(h), None, false);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(Some(h), TIMER_POLL);
            let _ = KillTimer(Some(h), TIMER_REVEAL);
            hide_tip(h);
            UI.with(|u| {
                let mut u = u.borrow_mut();
                if let Some(scan) = u.scan.take() {
                    scan.cancel.store(true, Ordering::Relaxed);
                }
                u.hwnd = HWND::default();
                u.cache = None;
            });
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(h);
            LRESULT(0)
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

fn on_key(h: HWND, vk: u16) {
    if vk == VK_ESCAPE.0 as u16 {
        unsafe { let _ = DestroyWindow(h); }
        return;
    }
    let act = UI.with(|u| {
        let mut u = u.borrow_mut();
        let rows = u.cache.as_ref().map(|c| c.rows.len()).unwrap_or(0);
        let pos = u.selected_folder.and_then(|id| u.cache.as_ref().and_then(|c| c.rows.iter().position(|r| r.id == id)));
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

fn select_row(u: &mut Ui, index: usize) {
    let Some(id) = u.cache.as_ref().and_then(|c| c.rows.get(index).map(|r| r.id)) else { return };
    u.selected = Some(id);
    u.selected_folder = Some(id);
    reveal_folder(u, id);
}

fn expand_row(u: &mut Ui, index: usize, open: bool) {
    let Some(row) = u.cache.as_ref().and_then(|c| c.rows.get(index).cloned()) else { return };
    if !row.has_sub {
        return;
    }
    let changed = if open { u.expanded.insert(row.id) } else { u.expanded.remove(&row.id) };
    if changed {
        u.expand_gen = u.expand_gen.wrapping_add(1);
        u.cache = None;
    }
    u.selected = Some(row.id);
    u.selected_folder = Some(row.id);
}

fn collapse_or_parent(u: &mut Ui, index: usize) {
    let Some(row) = u.cache.as_ref().and_then(|c| c.rows.get(index).cloned()) else { return };
    if row.expanded && row.has_sub && row.id != u.nav.view {
        expand_row(u, index, false);
        return;
    }
    let parent = u.cache.as_ref().and_then(|c| c.rows.iter().take(index).rev().find(|r| r.depth < row.depth).map(|r| r.id));
    if let Some(parent) = parent {
        if let Some(i) = u.cache.as_ref().and_then(|c| c.rows.iter().position(|r| r.id == parent)) {
            select_row(u, i);
        }
    }
}

fn reveal_folder(u: &mut Ui, folder: u32) {
    let Some(cache) = u.cache.as_ref() else { return };
    let Some(index) = cache.rows.iter().position(|r| r.id == folder) else { return };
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
    let scan = u.scan.as_ref()?;
    let g = scan.live.lock().unwrap_or_else(|e| e.into_inner());
    g.parent(u.nav.view)
}

fn node_is_dir(u: &Ui, id: u32) -> bool {
    u.scan.as_ref().and_then(|s| s.live.lock().ok().and_then(|g| g.get(id).map(|n| n.is_dir))).unwrap_or(false)
}

fn path_of(u: &Ui, id: u32) -> String {
    u.scan.as_ref().and_then(|s| s.live.lock().ok().map(|g| g.path_in(id, &u.root))).unwrap_or_default()
}

fn select_node(u: &mut Ui, id: u32) {
    let Some(scan) = u.scan.clone() else {
        u.selected = Some(id);
        return;
    };
    let g = scan.live.lock().unwrap_or_else(|e| e.into_inner());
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
    u.filter = None;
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
    u.filter = None;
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
        u.filter = None;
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
            u.cache = None;
            return (Hot::Split, None);
        }
        let hot = u.cache.as_ref().map(|c| hit(&c.geom, &c.rows, u.scroll, pt.0, pt.1)).unwrap_or(Hot::None);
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
    let _ = hot;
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
        Hot::Row(id) => {
            let row = cache.rows.iter().find(|r| r.id == id)?;
            let rect = row_rect(cache, u.scroll, row.id)?;
            Some((tip_folder(row.path.clone(), row.size, row.files, row.folders, row.partial, cache.view_size, cache.root_size, &u.root), rect, tip_key(id, row.size)))
        }
        Hot::Tile(id) => {
            if let Some(tile) = cache.geom.tiles.iter().find(|t| t.id == id && !t.is_small) {
                return Some((tip_node(&tile.path, &tile.name, tile.size, tile.is_dir, tile.files, tile.folders, tile.partial, cache.view_size, cache.root_size, &u.root), tile.rect, tip_key(id, tile.size)));
            }
            let frame = cache.geom.frames.iter().find(|f| f.id == id)?;
            Some((tip_folder(frame.path.clone(), frame.size, frame.files, frame.folders, frame.partial, cache.view_size, cache.root_size, &u.root), frame.rect, tip_key(id, frame.size)))
        }
        Hot::Small(id) => {
            let tile = cache.geom.tiles.iter().find(|t| t.is_small && t.id == id)?;
            let mut lines = vec![crate::tr(crate::Key::DiskSmallFiles).to_string(), tile.path.clone(), crate::human(tile.size)];
            lines.push(crate::tf(crate::Key::DiskTipHere, &[("pct", &model::percent_text(tile.size, cache.view_size))]));
            Some((lines.join("\n"), tile.rect, tip_key(id, tile.size) ^ 0x4000_0000))
        }
        _ => None,
    }
}

fn tip_key(id: u32, size: u64) -> u64 {
    ((id as u64) << 32) ^ size.max(1)
}

fn tip_node(path: &str, name: &str, size: u64, is_dir: bool, files: u64, folders: u64, partial: bool, view_size: u64, root_size: u64, root: &str) -> String {
    let _ = name;
    if is_dir {
        tip_folder(path.to_string(), size, files, folders, partial, view_size, root_size, root)
    } else {
        let mut lines = vec![path.to_string(), crate::human(size)];
        lines.push(crate::tf(crate::Key::DiskTipHere, &[("pct", &model::percent_text(size, view_size))]));
        if view_size != root_size {
            lines.push(crate::tf(crate::Key::DiskTipRoot, &[("pct", &model::percent_text(size, root_size)), ("path", show_path(root))]));
        }
        lines.join("\n")
    }
}

fn tip_folder(path: String, size: u64, files: u64, folders: u64, partial: bool, view_size: u64, root_size: u64, root: &str) -> String {
    let mut lines = vec![path, crate::human(size)];
    lines.push(crate::tf(crate::Key::DiskTipHere, &[("pct", &model::percent_text(size, view_size))]));
    if view_size != root_size {
        lines.push(crate::tf(crate::Key::DiskTipRoot, &[("pct", &model::percent_text(size, root_size)), ("path", show_path(root))]));
    }
    lines.push(crate::tf(
        crate::Key::DiskProgress,
        &[("files", &files.to_string()), ("folders", &folders.to_string()), ("size", &crate::human(size))],
    ));
    if partial {
        lines.push(crate::tr(crate::Key::DiskPartial).to_string());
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
    let capture = UI.with(|u| {
        let mut u = u.borrow_mut();
        let hot = u.cache.as_ref().map(|c| hit(&c.geom, &c.rows, u.scroll, pt.0, pt.1)).unwrap_or(Hot::None);
        u.hot = hot;
        match hot {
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
            Hot::Expand(id) => {
                let changed = if u.expanded.contains(&id) {
                    if id == u.nav.view { false } else { u.expanded.remove(&id) }
                } else {
                    u.expanded.insert(id)
                };
                if changed {
                    u.expand_gen = u.expand_gen.wrapping_add(1);
                    u.cache = None;
                }
                u.selected = Some(id);
                u.selected_folder = Some(id);
                false
            }
            Hot::Row(id) | Hot::Tile(id) | Hot::Small(id) => {
                select_node(&mut u, id);
                false
            }
            Hot::Legend(i) => {
                if let Some(item) = u.cache.as_ref().and_then(|c| c.geom.legend_items.get(i).cloned()) {
                    let next = match item.kind {
                        LegendKind::Ext(ext) => Highlight::Ext(ext),
                        LegendKind::Group(group) => Highlight::Group(group),
                    };
                    treemap::toggle_highlight(&mut u.filter, next);
                }
                false
            }
            Hot::Blank => {
                u.filter = None;
                false
            }
            Hot::None => false,
        }
    });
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
    let fired = UI.with(|u| {
        let mut u = u.borrow_mut();
        let hot = u.cache.as_ref().map(|c| hit(&c.geom, &c.rows, u.scroll, pt.0, pt.1)).unwrap_or(Hot::None);
        let down = u.down.take();
        u.split_drag = None;
        match (down, hot) {
            (Some(btn), Hot::Btn(hbtn)) if btn == hbtn && button_enabled(&u, btn) => Some(btn),
            _ => None,
        }
    });
    unsafe { let _ = ReleaseCapture(); }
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
            Btn::Cancel => {
                UI.with(|u| {
                    if let Some(scan) = u.borrow().scan.clone() {
                        scan.cancel.store(true, Ordering::Relaxed);
                    }
                });
            }
        }
    }
    apply_title();
    unsafe { let _ = InvalidateRect(Some(h), None, false); }
}

fn on_double(h: HWND, pt: (i32, i32)) {
    ensure_cache(h);
    let target = UI.with(|u| {
        let u = u.borrow();
        let hot = u.cache.as_ref().map(|c| hit(&c.geom, &c.rows, u.scroll, pt.0, pt.1)).unwrap_or(Hot::None);
        match hot {
            Hot::Row(id) | Hot::Expand(id) => Some((id, true, String::new())),
            Hot::Tile(id) => u.cache.as_ref().and_then(|c| {
                c.geom.tiles.iter().find(|t| t.id == id && !t.is_small).map(|t| (id, t.is_dir, t.path.clone())).or_else(|| {
                    c.geom.frames.iter().find(|f| f.id == id).map(|f| (id, true, f.path.clone()))
                })
            }),
            Hot::Small(id) => Some((id, true, String::new())),
            _ => None,
        }
    });
    if let Some((id, is_dir, path)) = target {
        if is_dir {
            drill(id);
        } else if !path.is_empty() {
            open_default(h, &path);
        } else {
            let path = UI.with(|u| path_of(&u.borrow(), id));
            if !path.is_empty() {
                open_default(h, &path);
            }
        }
    }
    unsafe { let _ = InvalidateRect(Some(h), None, false); }
}

fn on_right(h: HWND, pt: (i32, i32)) {
    ensure_cache(h);
    let target = UI.with(|u| {
        let mut u = u.borrow_mut();
        let hot = u.cache.as_ref().map(|c| hit(&c.geom, &c.rows, u.scroll, pt.0, pt.1)).unwrap_or(Hot::None);
        let found = match hot {
            Hot::Row(id) | Hot::Expand(id) => {
                select_node(&mut u, id);
                u.cache.as_ref().and_then(|c| c.rows.iter().find(|r| r.id == id).map(|r| (true, r.path.clone(), r.name.clone())))
            }
            Hot::Tile(id) => {
                select_node(&mut u, id);
                u.cache.as_ref().and_then(|c| {
                    c.geom.tiles.iter().find(|t| t.id == id && !t.is_small).map(|t| (t.is_dir, t.path.clone(), t.name.clone())).or_else(|| {
                        c.geom.frames.iter().find(|f| f.id == id).map(|f| (true, f.path.clone(), f.name.clone()))
                    })
                })
            }
            Hot::Small(id) => {
                select_node(&mut u, id);
                u.cache.as_ref().and_then(|c| c.geom.frames.iter().find(|f| f.id == id).map(|f| (true, f.path.clone(), f.name.clone())))
            }
            _ => None,
        };
        found
    });
    let Some((is_dir, path, name)) = target else { return };
    if path.is_empty() {
        return;
    }
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let _ = AppendMenuW(menu, MF_STRING, 1, &HSTRING::from(crate::tr(crate::Key::DiskOpenInPane)));
        let _ = AppendMenuW(menu, MF_STRING, 2, &HSTRING::from(crate::tr(crate::Key::DiskShowInExplorer)));
        let mut at = POINT { x: pt.0, y: pt.1 };
        let _ = ClientToScreen(h, &mut at);
        let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_TOPALIGN, at.x, at.y, None, h, None).0;
        let _ = DestroyMenu(menu);
        match cmd {
            1 if is_dir => open_folder(h, &path),
            1 => open_file_in_pane(h, &path, &name),
            2 => show_explorer(&path, is_dir),
            _ => {}
        }
        let _ = InvalidateRect(Some(h), None, false);
    }
}

fn button_enabled(u: &Ui, btn: Btn) -> bool {
    match btn {
        Btn::Back => !u.nav.history.is_empty(),
        Btn::Up => u.nav.view != 0,
        Btn::Cancel => u.scan.as_ref().is_some_and(|s| !s.done.load(Ordering::Relaxed)),
    }
}

fn open_selected_file(h: HWND, id: u32) {
    let path = UI.with(|u| {
        let u = u.borrow();
        u.cache.as_ref().and_then(|c| c.geom.tiles.iter().find(|t| t.id == id && !t.is_small).map(|t| t.path.clone())).filter(|p| !p.is_empty()).unwrap_or_else(|| path_of(&u, id))
    });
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
    UI.with(|u| {
        let mut u = u.borrow_mut();
        rebuild(&mut u, h, rc);
        clamp_scroll(&mut u);
    });
}

fn clamp_scroll(u: &mut Ui) {
    let Some(cache) = u.cache.as_ref() else { return };
    let row_h = cache.geom.row_h.max(1);
    let view_h = (cache.geom.rows.bottom - cache.geom.rows.top).max(0);
    let max_scroll = (cache.rows.len() as i32 * row_h - view_h).max(0);
    u.scroll = u.scroll.clamp(0, max_scroll);
}

fn rebuild(u: &mut Ui, h: HWND, rc: RECT) {
    let w = rc.right - rc.left;
    let hgt = rc.bottom - rc.top;
    let rev = u.scan.as_ref().and_then(|s| s.live.lock().ok().map(|g| g.rev())).unwrap_or(0);
    if u.cache.as_ref().is_some_and(|c| c.rev == rev && c.view == u.nav.view && c.w == w && c.h == hgt && c.expand_gen == u.expand_gen) {
        return;
    }
    let Some(scan) = u.scan.clone() else {
        u.cache = None;
        return;
    };
    let g = scan.live.lock().unwrap_or_else(|e| e.into_inner());
    if (u.nav.view as usize) >= g.len() || g.get(u.nav.view).is_none_or(|n| !n.is_dir) {
        u.nav.view = 0;
    }
    let view = u.nav.view;
    let root = u.root.clone();
    let rows = tree_rows(&g, view, &root, &u.expanded);
    let view_size = g.get(view).map(|n| n.size).unwrap_or(0);
    let root_size = g.root_size();
    let exts = g.extension_totals(view);
    let geom = assemble_geom(h, rc, u.split, &g, view, &root, &rows, &exts, view_size);
    u.cache = Some(Cache {
        rev: g.rev(),
        view,
        w,
        h: hgt,
        expand_gen: u.expand_gen,
        rows,
        view_size,
        root_size,
        files: g.root_files(),
        folders: g.root_folders(),
        bytes: root_size,
        partial: g.partial,
        geom,
    });
}

fn tree_rows(live: &Live, view: u32, root: &str, expanded: &HashSet<u32>) -> Vec<TreeRow> {
    model::folder_rows(live, view, expanded)
        .into_iter()
        .filter_map(|row| {
            let n = live.get(row.id)?;
            Some(TreeRow {
                id: row.id,
                depth: row.depth,
                name: n.name.clone(),
                path: live.path_in(row.id, root),
                size: n.size,
                files: n.files,
                folders: n.folders,
                partial: n.partial,
                has_sub: row.has_sub,
                expanded: expanded.contains(&row.id),
            })
        })
        .collect()
}

fn assemble_geom(h: HWND, rc: RECT, split: f32, live: &Live, view: u32, root: &str, rows: &[TreeRow], exts: &[(String, u64)], view_size: u64) -> Geom {
    let mut geom = shell_geom(h, rc, split);
    let dark = crate::DARK_ON.load(Ordering::Relaxed);
    let dpi = dpi_of(h);
    let (tiles, frames) = place_map(live, view, root, geom.map);
    geom.tiles = tiles;
    geom.frames = frames;
    geom.legend_items = place_legend(geom.legend, exts, view_size, dark, dpi);
    let _ = rows;
    geom
}

fn shell_geom(h: HWND, rc: RECT, split: f32) -> Geom {
    let dpi = dpi_of(h);
    let pad = px(dpi, 8);
    let gap = px(dpi, 6);
    let btn_h = px(dpi, 24);
    let back_w = button_w(h, dpi, &crate::tr(crate::Key::Back));
    let up_w = button_w(h, dpi, &crate::tr(crate::Key::DiskUp));
    let cancel_w = button_w(h, dpi, &crate::tr(crate::Key::Cancel));
    let top = rc.top + pad;
    let back = RECT { left: rc.left + pad, top, right: rc.left + pad + back_w, bottom: top + btn_h };
    let up = RECT { left: back.right + gap, top, right: back.right + gap + up_w, bottom: top + btn_h };
    let cancel = RECT { left: rc.right - pad - cancel_w, top, right: rc.right - pad, bottom: top + btn_h };
    let path = RECT { left: up.right + gap, top, right: cancel.left - gap, bottom: top + btn_h };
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
        tiles: Vec::new(),
        frames: Vec::new(),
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

fn place_map(live: &Live, view: u32, root: &str, map: RECT) -> (Vec<TileHit>, Vec<FrameHit>) {
    let w = (map.right - map.left).max(0) as f64;
    let h = (map.bottom - map.top).max(0) as f64;
    if w < 1.0 || h < 1.0 {
        return (Vec::new(), Vec::new());
    }
    let src = LiveSrc(live);
    let laid = treemap::layout_tree(&src, view, RectF::new(map.left as f64, map.top as f64, w, h), treemap::LayoutOpts::default());
    let frames = laid
        .frames
        .into_iter()
        .filter_map(|frame| {
            let n = live.get(frame.id)?;
            Some(FrameHit {
                id: frame.id,
                depth: frame.depth,
                rect: to_rect(frame.rect),
                name: n.name.clone(),
                path: live.path_in(frame.id, root),
                size: n.size,
                files: n.files,
                folders: n.folders,
                partial: n.partial,
            })
        })
        .collect();
    let tiles = laid
        .leaves
        .into_iter()
        .filter_map(|leaf| {
            let (id, is_small) = match leaf.kind {
                LeafKind::File(id) => (id, false),
                LeafKind::Small { parent } => (parent, true),
            };
            let n = live.get(id)?;
            let (name, path, ext, group, is_dir) = if is_small {
                (String::new(), live.path_in(id, root), String::new(), Group::Other, true)
            } else {
                (n.name.clone(), live.path_in(id, root), model::file_extension(&n.name), n.group, n.is_dir)
            };
            Some(TileHit {
                id,
                is_dir,
                is_small,
                rect: to_rect(leaf.rect),
                name,
                path,
                size: leaf.size,
                ext,
                group,
                files: n.files,
                folders: n.folders,
                partial: n.partial,
            })
        })
        .collect();
    (tiles, frames)
}

fn to_rect(r: RectF) -> RECT {
    RECT {
        left: r.x.floor() as i32,
        top: r.y.floor() as i32,
        right: (r.x + r.w).ceil() as i32,
        bottom: (r.y + r.h).ceil() as i32,
    }
}

fn place_legend(rect: RECT, exts: &[(String, u64)], view_size: u64, dark: bool, dpi: i32) -> Vec<LegendItem> {
    let mut items = Vec::new();
    if rect.bottom <= rect.top || rect.right <= rect.left {
        return items;
    }
    let row_h = px(dpi, 18).max(1);
    // Ten type swatches, two columns. Kept below the extension rows.
    let groups_h = row_h * 5;
    let header = row_h;
    let gap = px(dpi, 8);
    let room = rect.bottom - rect.top - header - groups_h - gap - px(dpi, 8);
    let n = (room / row_h).clamp(0, 12).min(exts.len() as i32) as usize;
    let mut y = rect.top + px(dpi, 4) + header;
    for (ext, size) in exts.iter().take(n) {
        let group = if ext.is_empty() { Group::Other } else { kind::classify(&format!("f.{ext}"), false) };
        let label = if ext.is_empty() { "—".to_string() } else { ext.clone() };
        items.push(LegendItem {
            kind: LegendKind::Ext(ext.clone()),
            label,
            size: *size,
            pct: model::percent_text(*size, view_size),
            color: kind::color(group, dark),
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

fn hit(g: &Geom, rows: &[TreeRow], scroll: i32, x: i32, y: i32) -> Hot {
    if inside(g.back, x, y) {
        return Hot::Btn(Btn::Back);
    }
    if inside(g.up, x, y) {
        return Hot::Btn(Btn::Up);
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
                    return Hot::Expand(row.id);
                }
                return Hot::Row(row.id);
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
        let mut border: Option<(u32, u32)> = None;
        for frame in &g.frames {
            if near_border(frame.rect, x, y, 3) && border.map(|(_, d)| frame.depth >= d).unwrap_or(true) {
                border = Some((frame.id, frame.depth));
            }
        }
        if let Some((id, _)) = border {
            return Hot::Tile(id);
        }
        for tile in g.tiles.iter().rev() {
            if inside(tile.rect, x, y) {
                return if tile.is_small { Hot::Small(tile.id) } else { Hot::Tile(tile.id) };
            }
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

fn near_border(r: RECT, x: i32, y: i32, slop: i32) -> bool {
    if x < r.left || y < r.top || x >= r.right || y >= r.bottom {
        return false;
    }
    let inner_l = r.left + slop;
    let inner_t = r.top + slop;
    let inner_r = r.right - slop;
    let inner_b = r.bottom - slop;
    if inner_r <= inner_l || inner_b <= inner_t {
        return true;
    }
    x < inner_l || y < inner_t || x >= inner_r || y >= inner_b
}

fn row_rect(cache: &Cache, scroll: i32, id: u32) -> Option<RECT> {
    let idx = cache.rows.iter().position(|r| r.id == id)?;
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
        let scan_status = status_line(&snap.scan, cache.files, cache.folders, cache.bytes, cache.partial);
        let status = hover_line(cache, snap.hot, &scan_status, cache.view_size);
        crate::text_path(dc, cache.geom.status, &status, small, p.sub, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        paint_tree(dc, cache, snap.folder, snap.scroll, font, small, p, dark);
        paint_map(dc, cache, snap.selected, snap.folder, snap.filter.as_ref(), snap.hot, font, p, dark);
        paint_legend(dc, cache, snap.filter.as_ref(), small, p, dark);
    }
    let _ = h;
}

fn hover_line(cache: &Cache, hot: Hot, fallback: &str, view_size: u64) -> String {
    let pair = match hot {
        Hot::Row(id) => cache.rows.iter().find(|r| r.id == id).map(|r| (r.path.clone(), r.size)),
        Hot::Tile(id) => cache
            .geom
            .tiles
            .iter()
            .find(|t| t.id == id && !t.is_small)
            .map(|t| (t.path.clone(), t.size))
            .or_else(|| cache.geom.frames.iter().find(|f| f.id == id).map(|f| (f.path.clone(), f.size))),
        Hot::Small(id) => cache.geom.tiles.iter().find(|t| t.is_small && t.id == id).map(|t| {
            (format!("{}  {}", crate::tr(crate::Key::DiskSmallFiles), t.path), t.size)
        }),
        _ => None,
    };
    match pair {
        Some((path, size)) => format!("{path}   {}   {}", crate::human(size), model::percent_text(size, view_size)),
        None => fallback.to_string(),
    }
}

fn status_line(scan: &Option<Arc<Scan>>, files: u64, folders: u64, bytes: u64, partial: bool) -> String {
    let (done, cancelled, elapsed) = scan
        .as_ref()
        .map(|s| {
            let done = s.done.load(Ordering::Relaxed);
            let elapsed = if done { s.elapsed_ms.load(Ordering::Relaxed) } else { s.started.elapsed().as_millis() as u64 };
            (done, s.cancel.load(Ordering::Relaxed), elapsed)
        })
        .unwrap_or((false, false, 0));
    let state = if !done {
        crate::tr(crate::Key::Scanning)
    } else if cancelled {
        crate::tr(crate::Key::Cancelled)
    } else if partial {
        crate::tr(crate::Key::DiskPartial)
    } else {
        crate::tr(crate::Key::ToolbarDone)
    };
    let progress = crate::tf(
        crate::Key::DiskProgress,
        &[("files", &files.to_string()), ("folders", &folders.to_string()), ("size", &crate::human(bytes))],
    );
    format!("{state}  {progress}  {}", model::elapsed_text(elapsed))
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
    let cancel_on = snap.scan.as_ref().is_some_and(|s| !s.done.load(Ordering::Relaxed));
    draw(cache.geom.cancel, Btn::Cancel, crate::tr(crate::Key::Cancel), cancel_on);
}

unsafe fn paint_tree(dc: HDC, cache: &Cache, folder: Option<u32>, scroll: i32, font: HFONT, small: HFONT, p: &crate::Palette, dark: bool) {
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
        if folder == Some(row.id) {
            crate::fill(dc, rect, crate::blend(p.card, crate::live_accent(), if dark { 0.35 } else { 0.18 }));
        }
        let glyph = glyph_at(g, row.depth, rect);
        if row.has_sub {
            crate::text(dc, glyph, if row.expanded { "−" } else { "+" }, small, p.text, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        }
        let name_r = RECT { left: glyph.right + 4, right: rect.right - g.size_w - g.bar_w, ..rect };
        crate::text(dc, name_r, &row.name, font, p.text, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        crate::text(dc, RECT { left: rect.right - g.size_w - g.bar_w, right: rect.right - g.bar_w - 4, ..rect }, &crate::human(row.size), small, p.sub, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
        let bar = RECT { left: rect.right - g.bar_w, top: rect.top + 6, right: rect.right - 8, bottom: rect.bottom - 6 };
        if bar.right > bar.left && bar.bottom > bar.top {
            crate::fill(dc, bar, p.pill);
            let span = bar.right - bar.left;
            let whole = cache.root_size;
            let w = if whole == 0 { 0 } else { ((row.size as f64 / whole as f64) * span as f64).round() as i32 };
            if w > 0 {
                crate::fill(dc, RECT { right: bar.left + w.min(span), ..bar }, crate::live_accent());
            }
        }
    }
    if saved != 0 {
        let _ = RestoreDC(dc, saved);
    }
}

unsafe fn paint_map(dc: HDC, cache: &Cache, selected: Option<u32>, folder: Option<u32>, filter: Option<&Highlight>, hot: Hot, font: HFONT, p: &crate::Palette, dark: bool) {
    for tile in &cache.geom.tiles {
        let base = if tile.is_small { kind::small_color(dark) } else { kind::color(tile.group, dark) };
        let lit = if tile.is_small {
            treemap::tile_lit(filter, None, None)
        } else {
            treemap::tile_lit(filter, Some(&tile.ext), Some(tile.group))
        };
        let color = if lit { base } else { crate::blend(base, p.card, 0.78) };
        let rect = inset(tile.rect, 1);
        paint_cushion(dc, rect, color);
        let rw = rect.right - rect.left;
        let rh = rect.bottom - rect.top;
        if rw > 52 && rh > 16 {
            let label = if tile.is_small { crate::tr(crate::Key::DiskSmallFiles).to_string() } else { tile.name.clone() };
            if !label.is_empty() {
                crate::text(dc, RECT { left: rect.left + 3, right: rect.right - 3, bottom: rect.top + 16, ..rect }, &label, font, crate::on_color(color), DT_LEFT | DT_VCENTER | DT_SINGLELINE);
            }
        }
    }
    for frame in &cache.geom.frames {
        if frame.rect.right - frame.rect.left < 3 || frame.rect.bottom - frame.rect.top < 3 {
            continue;
        }
        crate::frame(dc, frame.rect, 1, p.line);
    }
    let accent = crate::live_accent();
    if let Some(folder) = folder {
        if selected == Some(folder) {
            if let Some(frame) = cache.geom.frames.iter().find(|f| f.id == folder) {
                crate::frame(dc, frame.rect, 2, accent);
            }
        }
    }
    if let Some(id) = selected {
        if let Some(tile) = cache.geom.tiles.iter().find(|t| !t.is_small && t.id == id) {
            crate::frame(dc, inset(tile.rect, 1), 2, accent);
        }
    }
    let hover = match hot {
        Hot::Tile(id) => cache.geom.tiles.iter().find(|t| t.id == id && !t.is_small).map(|t| t.rect).or_else(|| cache.geom.frames.iter().find(|f| f.id == id).map(|f| f.rect)),
        Hot::Small(id) => cache.geom.tiles.iter().find(|t| t.is_small && t.id == id).map(|t| t.rect),
        _ => None,
    };
    if let Some(rect) = hover {
        if selected.is_none_or(|id| match hot {
            Hot::Tile(h) | Hot::Small(h) => h != id,
            _ => true,
        }) {
            crate::frame(dc, rect, 1, p.text);
        }
    }
}

/// One-pixel light edge on the top and left, dark edge on the bottom and right.
unsafe fn paint_cushion(dc: HDC, rect: RECT, color: u32) {
    if rect.right <= rect.left || rect.bottom <= rect.top {
        return;
    }
    crate::fill(dc, rect, color);
    if rect.right - rect.left < 4 || rect.bottom - rect.top < 4 {
        return;
    }
    let hi = crate::blend(color, 0xFFFFFF, 0.45);
    let lo = crate::blend(color, 0x000000, 0.40);
    crate::fill(dc, RECT { bottom: rect.top + 1, ..rect }, hi);
    crate::fill(dc, RECT { right: rect.left + 1, ..rect }, hi);
    crate::fill(dc, RECT { top: rect.bottom - 1, ..rect }, lo);
    crate::fill(dc, RECT { left: rect.right - 1, ..rect }, lo);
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

fn inset(r: RECT, d: i32) -> RECT {
    RECT { left: r.left + d, top: r.top + d, right: (r.right - d).max(r.left), bottom: (r.bottom - d).max(r.top) }
}

unsafe fn meta_font() -> HFONT {
    if let Some(font) = crate::app_try(|a| a.small_font) {
        if !font.0.is_null() && !font.is_invalid() {
            return font;
        }
    }
    crate::body_font()
}

#[cfg(test)]
mod tests {
    use super::*;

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
