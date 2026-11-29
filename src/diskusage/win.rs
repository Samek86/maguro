//! Disk-usage tool window. One top-level window, owned by the main Maguro window.
//!
//! `Ui.root` is the scan root (percent-of-root and the Up button). The title and the
//! top-bar path follow the folder at `Ui.view`. Hover uses the `WM_MOUSEMOVE` lParam.
//!
//! Double-click a folder to open it in the pane that launched the window (or the active
//! pane if that one is gone). Double-click a file to open it with the default app.
//! A single click on a folder drills in after the system double-click time, so the
//! second click of a double-click still opens the folder that was clicked.
//! Esc or the close box cancels the scan and destroys the window.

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
use super::treemap::{self, RectF};
use crate::imports::*;

const WM_DISK_DONE: u32 = WM_APP + 120;
const TIMER_POLL: usize = 1;
const TIMER_DRILL: usize = 2;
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
    Tile(u32),
    Other,
}

#[derive(Clone)]
struct Nest {
    id: u32,
    name: String,
    size: u64,
    is_dir: bool,
    group: Group,
}

#[derive(Clone)]
struct Row {
    id: u32,
    name: String,
    path: String,
    size: u64,
    files: u64,
    folders: u64,
    is_dir: bool,
    group: Group,
    partial: bool,
    nested: Vec<Nest>,
}

#[derive(Clone)]
struct TileHit {
    id: Option<u32>,
    is_dir: bool,
    rect: RECT,
    path: String,
    name: String,
    size: u64,
    files: u64,
    folders: u64,
    partial: bool,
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
    tiles: Vec<TileHit>,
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
    scroll: i32,
    rows: Vec<Row>,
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
    view: u32,
    history: Vec<u32>,
    selected: Option<u32>,
    scroll: i32,
    split: f32,
    hot: Hot,
    down: Option<Btn>,
    split_drag: Option<i32>,
    tip: bool,
    track: bool,
    pending: Option<u32>,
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
            view: 0,
            history: Vec::new(),
            selected: None,
            scroll: 0,
            split: 0.34,
            hot: Hot::None,
            down: None,
            split_drag: None,
            tip: false,
            track: false,
            pending: None,
            reveal: None,
            gen: 0,
            scan: None,
            cache: None,
        }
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
        let (ww, hh) = (px(dpi, 980), px(dpi, 640));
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
    g.path_in(u.view, &u.root)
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
        u.view = 0;
        u.history.clear();
        u.selected = None;
        u.scroll = 0;
        u.pending = None;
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
        scan::fill(&live, &path_buf, &cancel, true, workers, &|_| {}, &used);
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
            m.ptMinTrackSize.x = px(dpi, 640);
            m.ptMinTrackSize.y = px(dpi, 420);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            // Hit-test this message's client point. Do not call GetCursorPos.
            on_move(h, crate::xy(lp), InSendMessage().as_bool());
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            UI.with(|u| u.borrow_mut().hot = Hot::None);
            UI.with(|u| u.borrow_mut().track = false);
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
            let _ = InvalidateRect(Some(h), None, false);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            on_key(h, wp.0 as u16);
            LRESULT(0)
        }
        WM_TIMER if wp.0 == TIMER_POLL || wp.0 == WM_DISK_DONE as usize => {
            let _ = InvalidateRect(Some(h), None, false);
            LRESULT(0)
        }
        WM_TIMER if wp.0 == TIMER_DRILL => {
            let _ = KillTimer(Some(h), TIMER_DRILL);
            let id = UI.with(|u| u.borrow_mut().pending.take());
            if let Some(id) = id {
                drill(id);
                let _ = InvalidateRect(Some(h), None, false);
            }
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
            let _ = KillTimer(Some(h), TIMER_DRILL);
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
        let pos = u.selected.and_then(|id| u.cache.as_ref().and_then(|c| c.rows.iter().position(|r| r.id == id)));
        match vk {
            v if v == VK_DOWN.0 as u16 => {
                let next = pos.map(|i| (i + 1).min(rows.saturating_sub(1))).unwrap_or(0);
                select_index(&mut u, next);
                None
            }
            v if v == VK_UP.0 as u16 => {
                let next = pos.unwrap_or(0).saturating_sub(1);
                select_index(&mut u, next);
                None
            }
            v if v == VK_RETURN.0 as u16 => pos.and_then(|i| u.cache.as_ref().map(|c| c.rows[i].id)),
            v if v == VK_BACK.0 as u16 => {
                if !u.history.is_empty() {
                    u.view = u.history.pop().unwrap_or(u.view);
                    u.selected = None;
                    u.scroll = 0;
                    u.cache = None;
                } else if u.view != 0 {
                    if let Some(p) = parent_of(&u) {
                        u.view = p;
                        u.selected = None;
                        u.scroll = 0;
                        u.cache = None;
                    }
                }
                None
            }
            _ => None,
        }
    });
    apply_title();
    if let Some(id) = act {
        let is_dir = UI.with(|u| u.borrow().cache.as_ref().and_then(|c| c.rows.iter().find(|r| r.id == id).map(|r| r.is_dir)).unwrap_or(false));
        if is_dir {
            drill(id);
        } else {
            open_selected_file(h, id);
        }
    }
    unsafe { let _ = InvalidateRect(Some(h), None, false); }
}

fn select_index(u: &mut Ui, index: usize) {
    let Some(cache) = u.cache.as_ref() else { return };
    let Some(row) = cache.rows.get(index) else { return };
    u.selected = Some(row.id);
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
    g.parent(u.view)
}

fn node_is_dir(u: &Ui, id: u32) -> bool {
    u.scan
        .as_ref()
        .and_then(|s| s.live.lock().ok().and_then(|g| g.get(id).map(|n| n.is_dir)))
        .unwrap_or(false)
}

fn drill(id: u32) {
    UI.with(|u| {
        let mut u = u.borrow_mut();
        if !node_is_dir(&u, id) {
            u.selected = Some(id);
            return;
        }
        let prev = u.view;
        u.history.push(prev);
        u.view = id;
        u.selected = None;
        u.scroll = 0;
        u.cache = None;
    });
    apply_title();
}

fn on_move(h: HWND, pt: (i32, i32), from_send: bool) {
    ensure_cache(h);
    let (hot, tip) = UI.with(|u| {
        let mut u = u.borrow_mut();
        if u.split_drag.is_some() {
            let width = client_width(h).max(1) as f32;
            u.split = (pt.0 as f32 / width).clamp(0.22, 0.55);
            u.cache = None;
            return (Hot::Split, None);
        }
        let hot = u.cache.as_ref().map(|c| hit(&c.geom, &c.rows, u.scroll, pt.0, pt.1)).unwrap_or(Hot::None);
        if u.down.is_some() {
            // Keep the pressed button; hover still tracks so release-outside cancels.
        }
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
            let rect = row_rect(cache, row.id)?;
            Some((tip_text(row, cache.view_size, cache.root_size, &u.root), rect, id as u64 + 1))
        }
        Hot::Tile(id) => {
            let tile = cache.geom.tiles.iter().find(|t| t.id == Some(id))?;
            let row = Row {
                id,
                name: tile.name.clone(),
                path: tile.path.clone(),
                size: tile.size,
                files: tile.files,
                folders: tile.folders,
                is_dir: tile.is_dir,
                group: Group::Other,
                partial: tile.partial,
                nested: Vec::new(),
            };
            Some((tip_text(&row, cache.view_size, cache.root_size, &u.root), tile.rect, id as u64 + 1))
        }
        Hot::Other => {
            let tile = cache.geom.tiles.iter().find(|t| t.id.is_none())?;
            let text = format!("{}\n{}", crate::tr(crate::Key::DiskOther), crate::human(tile.size));
            Some((text, tile.rect, u64::MAX))
        }
        _ => None,
    }
}

fn tip_text(row: &Row, view_size: u64, root_size: u64, root: &str) -> String {
    let mut lines = vec![row.path.clone(), crate::human(row.size)];
    lines.push(crate::tf(crate::Key::DiskTipHere, &[("pct", &model::percent_text(row.size, view_size))]));
    if view_size != root_size {
        lines.push(crate::tf(crate::Key::DiskTipRoot, &[("pct", &model::percent_text(row.size, root_size)), ("path", show_path(root))]));
    }
    if row.is_dir {
        lines.push(crate::tf(
            crate::Key::DiskProgress,
            &[("files", &row.files.to_string()), ("folders", &row.folders.to_string()), ("size", &crate::human(row.size))],
        ));
    }
    if row.partial {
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
            Hot::Row(id) | Hot::Tile(id) => {
                u.selected = Some(id);
                u.pending = Some(id);
                false
            }
            _ => false,
        }
    });
    if capture {
        unsafe { let _ = SetCapture(h); }
    } else {
        unsafe {
            let _ = KillTimer(Some(h), TIMER_DRILL);
            let _ = SetTimer(Some(h), TIMER_DRILL, GetDoubleClickTime(), None);
        }
    }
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
            Btn::Back => UI.with(|u| {
                let mut u = u.borrow_mut();
                if let Some(prev) = u.history.pop() {
                    u.view = prev;
                    u.selected = None;
                    u.scroll = 0;
                    u.cache = None;
                }
            }),
            Btn::Up => UI.with(|u| {
                let mut u = u.borrow_mut();
                if let Some(p) = parent_of(&u) {
                    let prev = u.view;
                    u.history.push(prev);
                    u.view = p;
                    u.selected = None;
                    u.scroll = 0;
                    u.cache = None;
                }
            }),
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
    unsafe { let _ = KillTimer(Some(h), TIMER_DRILL); }
    UI.with(|u| u.borrow_mut().pending = None);
    ensure_cache(h);
    let target = UI.with(|u| {
        let u = u.borrow();
        let hot = u.cache.as_ref().map(|c| hit(&c.geom, &c.rows, u.scroll, pt.0, pt.1)).unwrap_or(Hot::None);
        match hot {
            Hot::Row(id) | Hot::Tile(id) => u.cache.as_ref().and_then(|c| c.rows.iter().find(|r| r.id == id).map(|r| (r.id, r.is_dir, r.path.clone()))).or_else(|| {
                u.cache.as_ref().and_then(|c| {
                    c.geom.tiles.iter().find(|t| t.id == Some(id)).map(|t| (id, t.is_dir, t.path.clone()))
                })
            }),
            _ => None,
        }
    });
    if let Some((id, is_dir, path)) = target {
        UI.with(|u| u.borrow_mut().selected = Some(id));
        if is_dir {
            open_folder(h, &path);
        } else {
            open_default(h, &path);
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
            Hot::Row(id) | Hot::Tile(id) => {
                u.selected = Some(id);
                u.cache.as_ref().and_then(|c| {
                    c.rows.iter().find(|r| r.id == id).map(|r| (r.is_dir, r.path.clone(), r.name.clone())).or_else(|| {
                        // nested tile
                        None
                    })
                }).or_else(|| {
                    u.cache.as_ref().and_then(|c| c.geom.tiles.iter().find(|t| t.id == Some(id)).map(|t| (t.is_dir, t.path.clone(), t.name.clone())))
                })
            }
            _ => None,
        };
        found
    });
    let Some((is_dir, path, name)) = target else { return };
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
        Btn::Back => !u.history.is_empty(),
        Btn::Up => u.view != 0,
        Btn::Cancel => u.scan.as_ref().is_some_and(|s| !s.done.load(Ordering::Relaxed)),
    }
}

fn open_selected_file(h: HWND, id: u32) {
    let path = UI.with(|u| u.borrow().cache.as_ref().and_then(|c| c.rows.iter().find(|r| r.id == id).map(|r| r.path.clone())));
    if let Some(path) = path {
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
    });
}

fn rebuild(u: &mut Ui, h: HWND, rc: RECT) {
    let w = rc.right - rc.left;
    let hgt = rc.bottom - rc.top;
    if let Some(scan) = u.scan.clone() {
        let rev = scan.live.lock().map(|g| g.rev()).unwrap_or(0);
        if u.cache.as_ref().is_some_and(|c| c.rev == rev && c.view == u.view && c.w == w && c.h == hgt && c.scroll == u.scroll) {
            return;
        }
    }
    let scan = u.scan.clone();
    let Some(scan) = scan else {
        u.cache = None;
        return;
    };
    let (rows, view_size, root_size, files, folders, bytes, partial, rev) = {
        let g = scan.live.lock().unwrap_or_else(|e| e.into_inner());
        if u.view as usize >= g.len() {
            u.view = 0;
        }
        let (rows, view_size, root_size) = rows_of(&g, u.view, &u.root);
        (rows, view_size, root_size, g.root_files(), g.root_folders(), g.root_size(), g.partial, g.rev())
    };
    let max_scroll = {
        let dpi = dpi_of(h);
        let row_h = px(dpi, 22).max(1);
        let legend = px(dpi, 48);
        let head = px(dpi, 22);
        // rough until geom exists; clamped again below
        let _ = (legend, head, row_h);
        0
    };
    let _ = max_scroll;
    let geom = layout_geom(h, rc, u, &rows);
    let row_h = geom.row_h.max(1);
    let view_h = (geom.rows.bottom - geom.rows.top).max(0);
    let content = rows.len() as i32 * row_h;
    let max_scroll = (content - view_h).max(0);
    u.scroll = u.scroll.clamp(0, max_scroll);
    let fresh = geom_with_scroll(h, rc, u, &rows);
    u.cache = Some(Cache {
        rev,
        view: u.view,
        w,
        h: hgt,
        scroll: u.scroll,
        rows,
        view_size,
        root_size,
        files,
        folders,
        bytes,
        partial,
        geom: fresh,
    });
}

fn rows_of(live: &Live, view: u32, root: &str) -> (Vec<Row>, u64, u64) {
    let view_size = live.get(view).map(|n| n.size).unwrap_or(0);
    let root_size = live.root_size();
    let mut rows = Vec::new();
    for id in live.sorted_children(view) {
        let Some(n) = live.get(id) else { continue };
        let mut nested = Vec::new();
        if n.is_dir && n.children.len() <= 48 {
            for cid in live.sorted_children(id).into_iter().take(8) {
                let Some(c) = live.get(cid) else { continue };
                if c.size == 0 {
                    continue;
                }
                nested.push(Nest { id: cid, name: c.name.clone(), size: c.size, is_dir: c.is_dir, group: c.group });
            }
        }
        rows.push(Row {
            id,
            name: n.name.clone(),
            path: live.path_in(id, root),
            size: n.size,
            files: n.files,
            folders: n.folders,
            is_dir: n.is_dir,
            group: n.group,
            partial: n.partial,
            nested,
        });
    }
    (rows, view_size, root_size)
}

fn layout_geom(h: HWND, rc: RECT, u: &Ui, rows: &[Row]) -> Geom {
    geom_with_scroll(h, rc, u, rows)
}

fn geom_with_scroll(h: HWND, rc: RECT, u: &Ui, rows: &[Row]) -> Geom {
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
    let list_w = ((body_w as f32) * u.split).round() as i32;
    let list_w = list_w.clamp(px(dpi, 180), (body_w - px(dpi, 180)).max(px(dpi, 180)));
    let list = RECT { left: rc.left + pad, top: body_top, right: rc.left + pad + list_w, bottom: body_top + body_h };
    let split = RECT { left: list.right, top: body_top, right: list.right + px(dpi, 6), bottom: list.bottom };
    let map = RECT { left: split.right, top: body_top, right: rc.right - pad, bottom: list.bottom };
    let legend_h = px(dpi, 46);
    let head_h = px(dpi, 22);
    let head = RECT { left: list.left, top: list.top, right: list.right, bottom: list.top + head_h };
    let legend = RECT { left: list.left, top: list.bottom - legend_h, right: list.right, bottom: list.bottom };
    let rows_rc = RECT { left: list.left, top: head.bottom, right: list.right, bottom: legend.top };
    let row_h = px(dpi, 22).max(1);
    let tiles = place_tiles(rows, map, u.selected);
    let _ = body_h;
    Geom { back, up, cancel, path, status, list, head, rows: rows_rc, legend, split, map, row_h, tiles }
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

fn place_tiles(rows: &[Row], map: RECT, _selected: Option<u32>) -> Vec<TileHit> {
    let w = (map.right - map.left).max(0) as f64;
    let h = (map.bottom - map.top).max(0) as f64;
    if w < 1.0 || h < 1.0 {
        return Vec::new();
    }
    let weights: Vec<u64> = rows.iter().map(|r| r.size).collect();
    let tiles = treemap::layout(&weights, RectF::new(map.left as f64, map.top as f64, w, h), 4.0);
    let mut hits = Vec::new();
    for tile in tiles {
        let Some(index) = tile.index else {
            hits.push(TileHit {
                id: None,
                is_dir: false,
                rect: to_rect(tile.rect),
                path: String::new(),
                name: String::new(),
                size: 0,
                files: 0,
                folders: 0,
                partial: false,
            });
            continue;
        };
        let Some(row) = rows.get(index) else { continue };
        let rect = to_rect(tile.rect);
        let rw = rect.right - rect.left;
        let rh = rect.bottom - rect.top;
        hits.push(TileHit {
            id: Some(row.id),
            is_dir: row.is_dir,
            rect,
            path: row.path.clone(),
            name: row.name.clone(),
            size: row.size,
            files: row.files,
            folders: row.folders,
            partial: row.partial,
        });
        if row.is_dir && rw > 72 && rh > 56 && !row.nested.is_empty() {
            let inner = RECT { left: rect.left + 3, top: rect.top + 16, right: rect.right - 3, bottom: rect.bottom - 3 };
            if inner.right > inner.left && inner.bottom > inner.top {
                let weights: Vec<u64> = row.nested.iter().map(|n| n.size).collect();
                let nested = treemap::layout(
                    &weights,
                    RectF::new(inner.left as f64, inner.top as f64, (inner.right - inner.left) as f64, (inner.bottom - inner.top) as f64),
                    3.0,
                );
                for nt in nested {
                    let Some(i) = nt.index else { continue };
                    let Some(n) = row.nested.get(i) else { continue };
                    hits.push(TileHit {
                        id: Some(n.id),
                        is_dir: n.is_dir,
                        rect: to_rect(nt.rect),
                        path: format!("{}\\{}", row.path.trim_end_matches('\\'), n.name),
                        name: n.name.clone(),
                        size: n.size,
                        files: 0,
                        folders: 0,
                        partial: false,
                    });
                }
            }
        }
    }
    hits
}

fn to_rect(r: RectF) -> RECT {
    RECT {
        left: r.x.floor() as i32,
        top: r.y.floor() as i32,
        right: (r.x + r.w).ceil() as i32,
        bottom: (r.y + r.h).ceil() as i32,
    }
}

fn hit(g: &Geom, rows: &[Row], scroll: i32, x: i32, y: i32) -> Hot {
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
                return Hot::Row(row.id);
            }
        }
    }
    if inside(g.map, x, y) {
        for tile in g.tiles.iter().rev() {
            if inside(tile.rect, x, y) {
                return if let Some(id) = tile.id { Hot::Tile(id) } else { Hot::Other };
            }
        }
    }
    Hot::None
}

fn inside(r: RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn row_rect(cache: &Cache, id: u32) -> Option<RECT> {
    let idx = cache.rows.iter().position(|r| r.id == id)?;
    let y = cache.geom.rows.top + idx as i32 * cache.geom.row_h - cache.scroll;
    Some(RECT { left: cache.geom.rows.left, top: y, right: cache.geom.rows.right, bottom: y + cache.geom.row_h })
}

fn paint(h: HWND, dc: HDC, rc: RECT) {
    ensure_cache(h);
    let snap = UI.with(|u| {
        let u = u.borrow();
        let scan = u.scan.clone();
        (u.cache.clone(), scan, u.hot, u.down, u.selected, view_path(&u), u.scroll, u.history.is_empty(), u.view == 0)
    });
    let Some(ref cache) = snap.0 else {
        unsafe { crate::fill(dc, rc, crate::pal().bg); }
        return;
    };
    // cache was built before scroll clamp painted; rebuild is already stored.
    let p = crate::pal();
    let dark = crate::DARK_ON.load(Ordering::Relaxed);
    unsafe {
        crate::fill(dc, rc, p.bg);
        crate::fill(dc, cache.geom.list, p.card);
        crate::fill(dc, cache.geom.map, p.card);
        let font = crate::body_font();
        let small = meta_font();
        paint_buttons(dc, h, &cache, &snap, font);
        crate::text_path(dc, cache.geom.path, show_path(&snap.5), font, p.text, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        let status = status_line(&snap.1, cache.files, cache.folders, cache.bytes, cache.partial);
        crate::text(dc, cache.geom.status, &status, small, p.sub, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        paint_list(dc, &cache, snap.4, font, small, p, dark);
        paint_map(dc, &cache, snap.4, font, p, dark);
        paint_legend(dc, cache.geom.legend, small, dark, p);
    }
    let _ = h;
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

unsafe fn paint_buttons(dc: HDC, h: HWND, cache: &Cache, snap: &(Option<Cache>, Option<Arc<Scan>>, Hot, Option<Btn>, Option<u32>, String, i32, bool, bool), font: HFONT) {
    let dpi = dpi_of(h);
    let ground = crate::pal().bg;
    let draw = |rect, btn: Btn, label, enabled| {
        let hot = match snap.2 {
            Hot::Btn(b) if b == btn => Some(btn),
            _ => None,
        };
        let down = snap.3.filter(|b| *b == btn);
        let mut vis = if enabled { crate::visual_from_pointer(btn, hot, down) } else { crate::ButtonVisual { state: crate::ButtonState::Disabled, focus: false } };
        vis.focus = false;
        crate::paint_button(dc, rect, crate::ButtonKind::Secondary, vis, label, font, dpi, ground, crate::FocusRing::Outside);
    };
    draw(cache.geom.back, Btn::Back, crate::tr(crate::Key::Back), !snap.7);
    draw(cache.geom.up, Btn::Up, crate::tr(crate::Key::DiskUp), !snap.8);
    let cancel_on = snap.1.as_ref().is_some_and(|s| !s.done.load(Ordering::Relaxed));
    draw(cache.geom.cancel, Btn::Cancel, crate::tr(crate::Key::Cancel), cancel_on);
}

unsafe fn paint_list(dc: HDC, cache: &Cache, selected: Option<u32>, font: HFONT, small: HFONT, p: &crate::Palette, dark: bool) {
    let head = cache.geom.head;
    crate::text(dc, RECT { right: head.right - px_of(head, 120), ..head }, crate::tr(crate::Key::Name), small, p.sub, DT_LEFT | DT_VCENTER);
    let size_r = RECT { left: head.right - px_of(head, 120), right: head.right - px_of(head, 52), ..head };
    let pct_r = RECT { left: head.right - px_of(head, 52), right: head.right - 6, ..head };
    crate::text(dc, size_r, crate::tr(crate::Key::Size), small, p.sub, DT_RIGHT | DT_VCENTER);
    crate::text(dc, pct_r, "%", small, p.sub, DT_RIGHT | DT_VCENTER);
    let saved = SaveDC(dc);
    IntersectClipRect(dc, cache.geom.rows.left, cache.geom.rows.top, cache.geom.rows.right, cache.geom.rows.bottom);
    for (i, row) in cache.rows.iter().enumerate() {
        let y = cache.geom.rows.top + i as i32 * cache.geom.row_h - cache.scroll;
        if y + cache.geom.row_h < cache.geom.rows.top || y > cache.geom.rows.bottom {
            continue;
        }
        let rect = RECT { left: cache.geom.rows.left, top: y, right: cache.geom.rows.right, bottom: y + cache.geom.row_h };
        if selected == Some(row.id) {
            crate::fill(dc, rect, crate::blend(p.card, crate::live_accent(), if dark { 0.35 } else { 0.18 }));
        }
        let sw = RECT { left: rect.left + 6, top: rect.top + (cache.geom.row_h - 10) / 2, right: rect.left + 16, bottom: rect.top + (cache.geom.row_h - 10) / 2 + 10 };
        crate::fill(dc, sw, kind::color(row.group, dark));
        let name_r = RECT { left: sw.right + 6, right: rect.right - px_of(rect, 120), ..rect };
        crate::text(dc, name_r, &row.name, font, p.text, DT_LEFT | DT_VCENTER | DT_END_ELLIPSIS);
        crate::text(dc, RECT { left: rect.right - px_of(rect, 120), right: rect.right - px_of(rect, 52), ..rect }, &crate::human(row.size), small, p.sub, DT_RIGHT | DT_VCENTER);
        crate::text(
            dc,
            RECT { left: rect.right - px_of(rect, 52), right: rect.right - 6, ..rect },
            &model::percent_text(row.size, cache.view_size),
            small,
            p.sub,
            DT_RIGHT | DT_VCENTER,
        );
    }
    if saved != 0 {
        let _ = RestoreDC(dc, saved);
    }
}

fn px_of(r: RECT, dip_guess: i32) -> i32 {
    // `dip_guess` is already in pixels here: callers pass a pixel column width.
    let _ = r;
    dip_guess
}

unsafe fn paint_map(dc: HDC, cache: &Cache, selected: Option<u32>, font: HFONT, p: &crate::Palette, dark: bool) {
    for tile in &cache.geom.tiles {
        let color = match tile.id {
            Some(id) => {
                let group = cache.rows.iter().find(|r| r.id == id).map(|r| r.group).unwrap_or_else(|| {
                    // Nested slices keep their own group on the parent row.
                    cache.rows.iter().flat_map(|r| r.nested.iter()).find(|n| n.id == id).map(|n| n.group).unwrap_or(Group::Other)
                });
                kind::color(group, dark)
            }
            None => kind::color(Group::Other, dark),
        };
        let rect = inset(tile.rect, 1);
        crate::fill(dc, rect, color);
        if tile.id.is_some() && tile.id == selected {
            crate::frame(dc, rect, 2, crate::live_accent());
        }
        let rw = rect.right - rect.left;
        let rh = rect.bottom - rect.top;
        if rw > 48 && rh > 16 {
            let label = if tile.id.is_none() { crate::tr(crate::Key::DiskOther).to_string() } else { tile.name.clone() };
            if !label.is_empty() {
                crate::text(dc, RECT { left: rect.left + 4, right: rect.right - 4, bottom: rect.top + 16, ..rect }, &label, font, crate::on_color(color), DT_LEFT | DT_VCENTER | DT_END_ELLIPSIS);
            }
        }
    }
    let _ = p;
}

unsafe fn paint_legend(dc: HDC, rect: RECT, font: HFONT, dark: bool, p: &crate::Palette) {
    let groups = kind::GROUPS;
    let col_w = ((rect.right - rect.left) / 5).max(1);
    let row_h = ((rect.bottom - rect.top) / 2).max(1);
    for (i, group) in groups.iter().enumerate() {
        let col = (i % 5) as i32;
        let row = (i / 5) as i32;
        let x = rect.left + col * col_w + 4;
        let y = rect.top + row * row_h;
        let sw = RECT { left: x, top: y + (row_h - 10) / 2, right: x + 10, bottom: y + (row_h - 10) / 2 + 10 };
        crate::fill(dc, sw, kind::color(*group, dark));
        let label = crate::tr(kind::label_key(*group));
        crate::text(dc, RECT { left: sw.right + 4, top: y, right: x + col_w - 2, bottom: y + row_h }, label, font, p.sub, DT_LEFT | DT_VCENTER | DT_END_ELLIPSIS);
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
