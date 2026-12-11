use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::Once;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Graphics::Gdi::{
    CreateRectRgn, DeleteObject, ExtSelectClipRgn, GetWindowRgn, GetWindowRgnBox, RedrawWindow, ScreenToClient, SetWindowRgn, GDI_REGION_TYPE, RDW_ALLCHILDREN, RDW_INVALIDATE, RDW_UPDATENOW, RGN_AND,
    RGN_ERROR,
};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{
    InitCommonControlsEx, SetWindowTheme, DRAWITEMSTRUCT, ICC_LINK_CLASS, INITCOMMONCONTROLSEX, LHITTESTINFO, LIF_ITEMINDEX, LIF_STATE, LIS_DEFAULTCOLORS, LIST_ITEM_STATE_FLAGS, LITEM, LM_HITTEST, LM_SETITEM, NMHDR, NM_CLICK, NM_RETURN, WC_LINK, WM_MOUSELEAVE,
};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetFocus, GetKeyState, IsWindowEnabled, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE, VK_RETURN, VK_SHIFT, VK_TAB};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::*;
use crate::tf;

/// Posted to the settings window. Handled only after the menu loop has exited.
const WM_REVEAL: u32 = WM_APP + 87;
static MENU_DEPTH: AtomicI32 = AtomicI32::new(0);
static REVEAL: AtomicBool = AtomicBool::new(false);

pub(crate) fn menu_enter() {
    MENU_DEPTH.fetch_add(1, Ordering::Relaxed);
}

/// The menu loop is done. A settings window opened from that menu can show now.
pub(crate) unsafe fn menu_exit() {
    let prev = MENU_DEPTH.fetch_sub(1, Ordering::Relaxed);
    if prev <= 1 {
        MENU_DEPTH.store(0, Ordering::Relaxed);
        poke_reveal();
    }
}

fn in_menu() -> bool {
    MENU_DEPTH.load(Ordering::Relaxed) > 0
}

fn poke_reveal() {
    if !REVEAL.load(Ordering::Relaxed) {
        return;
    }
    let h = hwnd();
    if h.0.is_null() {
        return;
    }
    unsafe {
        let _ = PostMessageW(Some(h), WM_REVEAL, WPARAM(0), LPARAM(0));
    }
}

fn schedule_reveal() {
    REVEAL.store(true, Ordering::Relaxed);
    // Inside the menu command the restore of the menu bitmap still lies ahead.
    // Showing now paints, then that restore puts white back and the region is
    // already valid, so the body stays white until a hover. `reveal` waits
    // while a menu is open; `menu_exit` posts again once it has closed.
    poke_reveal();
}

unsafe fn reveal(h: HWND) {
    if in_menu() {
        return;
    }
    if !REVEAL.swap(false, Ordering::Relaxed) {
        return;
    }
    style_window(h);
    let _ = ShowWindow(h, SW_SHOWNORMAL);
    let _ = SetForegroundWindow(h);
    let _ = InvalidateRect(Some(h), None, true);
    let _ = UpdateWindow(h);
}

/// Screen origin for a `ww`×`hh` window. Centered on `owner`, then kept inside the
/// top-level window and that monitor's work area. A rect Win32 does not return stays
/// empty, and an empty axis is left alone.
unsafe fn dialog_xy(owner: HWND, ww: i32, hh: i32) -> (i32, i32) {
    let mut orc = RECT::default();
    let _ = GetWindowRect(owner, &mut orc);
    let x = orc.left + (orc.right - orc.left - ww) / 2;
    let y = orc.top + (orc.bottom - orc.top - hh) / 2;
    clamp_dialog_xy(ww, hh, x, y, top_level_rect(owner), monitor_work(owner))
}

unsafe fn top_level_rect(owner: HWND) -> RECT {
    let root = GetAncestor(owner, GA_ROOT);
    let mut rc = RECT::default();
    if root.0.is_null() || GetWindowRect(root, &mut rc).is_err() {
        RECT::default()
    } else {
        rc
    }
}

unsafe fn monitor_work(owner: HWND) -> RECT {
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    if GetMonitorInfoW(MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
        mi.rcWork
    } else {
        RECT::default()
    }
}

/// Moves (`x`, `y`) so a `ww`×`hh` dialog lies inside `root`, then inside `work`.
/// An axis with `right <= left` or `bottom <= top` is left alone. A dialog that does
/// not fit is pinned to that rect's top-left. The arithmetic stays in `i64` so an
/// `i32` size or coordinate cannot wrap.
fn clamp_dialog_xy(ww: i32, hh: i32, x: i32, y: i32, root: RECT, work: RECT) -> (i32, i32) {
    let (x, y) = clamp_into(ww, hh, x, y, root);
    clamp_into(ww, hh, x, y, work)
}

fn clamp_into(ww: i32, hh: i32, x: i32, y: i32, area: RECT) -> (i32, i32) {
    (clamp_axis(x, ww, area.left, area.right), clamp_axis(y, hh, area.top, area.bottom))
}

fn clamp_axis(pos: i32, size: i32, lo: i32, hi: i32) -> i32 {
    if hi <= lo {
        return pos;
    }
    // No extent: keep the point inside the axis. `lo < hi` here, so clamp cannot panic.
    if size <= 0 {
        return pos.clamp(lo, hi);
    }
    let span = (hi as i64) - (lo as i64);
    let size = size as i64;
    if size > span {
        return lo;
    }
    let max_pos = (hi as i64) - size;
    let pos = pos as i64;
    let clamped = if pos < lo as i64 {
        lo as i64
    } else if pos > max_pos {
        max_pos
    } else {
        pos
    };
    clamped as i32
}

pub unsafe fn open(owner: HWND) {
    ensure_class();
    let h = hwnd();
    if !h.0.is_null() && IsWindow(Some(h)).as_bool() {
        crate::winmerge::forget_status();
        crate::folderapp::reload_shown();
        schedule_reveal();
        return;
    }
    let dpi = GetDpiForWindow(owner) as i32;
    let (ww, hh) = (sc(dpi.max(96), 1000), sc(dpi.max(96), 640));
    let (x, y) = dialog_xy(owner, ww, hh);
    // Shown from `reveal`, after the dark caption is set. WS_VISIBLE here is the
    // white first frame: the menu command returns and restores over the client.
    let style = WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN;
    let _ = CreateWindowExW(WINDOW_EX_STYLE(0), w!("MaguroSettings"), w!("Maguro"), style, x, y, ww, hh, Some(owner), None, None, None);
    schedule_reveal();
}

pub unsafe fn close() {
    let h = hwnd();
    if !h.0.is_null() && IsWindow(Some(h)).as_bool() {
        let _ = DestroyWindow(h);
    }
}

pub unsafe fn captures(h: HWND) -> bool {
    let w = hwnd();
    !w.0.is_null() && IsWindow(Some(w)).as_bool() && (h == w || IsChild(w, h).as_bool())
}

pub unsafe fn redraw() {
    let h = hwnd();
    if !h.0.is_null() && IsWindow(Some(h)).as_bool() {
        let _ = InvalidateRect(Some(h), None, false);
        crate::ui::combo::invalidate_in(h);
    }
}

pub unsafe fn refresh() {
    crate::folderapp::reload_shown();
    let h = hwnd();
    if h.0.is_null() || !IsWindow(Some(h)).as_bool() {
        return;
    }
    style_window(h);
    rebuild_fonts();
    let font = ST.with(|s| s.borrow().font);
    each_child(h, |c| {
        SendMessageW(c, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
        theme_ctl(c);
    });
    fill_strings(h);
    let _ = SetWindowTextW(h, &HSTRING::from(tx(TITLE)));
    cue(h, S_SEARCH, tx(FIND));
    cue(h, S_KEYQ, tx(crate::Key::SearchActionsOrKeys));
    cue(h, S_WM, tx(crate::Key::AutoDetect));
    layout(h);
    let _ = InvalidateRect(Some(h), None, true);
    crate::ui::combo::invalidate_in(h);
}

/// The right-click page is open and a menu just learned new item names.
pub(crate) unsafe fn refresh_ctx_labels() {
    let h = hwnd();
    if h.0.is_null() || !IsWindow(Some(h)).as_bool() {
        return;
    }
    if ST.with(|s| s.borrow().page) != CTX_PAGE {
        return;
    }
    layout(h);
    let _ = InvalidateRect(Some(h), None, false);
}

fn ensure_class() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let Ok(m) = GetModuleHandleW(None) else { return };
        let hinst: HINSTANCE = m.into();
        let arrow = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        RegisterClassW(&WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(settings_proc),
            hInstance: hinst,
            hCursor: arrow,
            hIcon: LoadIconW(Some(hinst), PCWSTR(crate::ICON_GROUP_LIGHT as _)).unwrap_or_default(),
            lpszClassName: w!("MaguroSettings"),
            ..Default::default()
        });
    });
}

unsafe fn style_window(h: HWND) {
    // A theme change restyles a window that is already visible. The plain setter
    // leaves the previous caption colour on Windows 10.
    crate::restyle_dialog_caption(h);
}

/// Hints and column titles. The app meta face, or the body face before it exists.
unsafe fn meta_font() -> HFONT {
    if let Some(font) = crate::app_try(|a| a.small_font) {
        if !font.0.is_null() && !font.is_invalid() {
            return font;
        }
    }
    crate::body_font()
}

/// Point the window at the shared faces. The handles belong to the app, so closing Settings does not delete them.
unsafe fn rebuild_fonts() {
    let font = crate::body_font();
    let bold = crate::bold_ui_font();
    let bold = if bold.is_invalid() { font } else { bold };
    let small = meta_font();
    let icon = crate::icon_font();
    ST.with(|s| {
        let mut st = s.borrow_mut();
        st.font = font;
        st.small = small;
        st.bold = bold;
        st.title_font = bold;
        st.mono = font;
        st.icon = icon;
    });
}

unsafe fn theme_ctl(h: HWND) {
    if crate::ui::combo::is_styled(h) {
        crate::ui::combo::clear_theme(h);
        return;
    }
    let dark = crate::DARK_ON.load(Ordering::Relaxed);
    let name = if dark { w!("DarkMode_CFD") } else { w!("CFD") };
    let _ = SetWindowTheme(h, name, PCWSTR::null());
}

fn child_at(parent: HWND, class: PCWSTR, text: &str, style: u32, id: i32, font: HFONT) -> HWND {
    let t = HSTRING::from(text);
    unsafe { crate::child(parent, class, PCWSTR(t.as_ptr()), style, WINDOW_EX_STYLE(0), id, font) }
}

unsafe fn build_children(h: HWND) {
    let font = ST.with(|s| s.borrow().font);
    let tab = 0x00010000u32;
    let dis = 0x08000000u32;
    child_at(h, w!("EDIT"), "", 0x80 | tab, S_SEARCH, font);
    child_at(h, w!("EDIT"), "", 0x80 | tab, S_KEYQ, font);
    let combo = |id, on| {
        let c = child_at(h, w!("COMBOBOX"), "", crate::ui::combo::LIST | tab | if on { 0 } else { dis }, id, font);
        crate::ui::combo::adopt(c, crate::ui::combo::card_face);
        c
    };
    combo(S_LANG, true);
    combo(S_FACE, true);
    combo(S_THEME, true);
    for id in [S_START, S_VIEW, S_DIR, S_DEL, S_NEW, S_DROP, S_LAYOUT, S_SIDE] {
        combo(id, true);
    }
    let btn = |id, label: &str, on| child_at(h, w!("BUTTON"), label, 0xB | tab | if on { 0 } else { dis }, id, font);
    btn(S_CLOSE, tx(CLOSE_L), true);
    btn(S_RESET, tx(crate::Key::ResetAllDefaults), true);
    btn(S_SESS, tx(crate::Key::OpenFolder), true);
    btn(S_ACCENT, tx(crate::Key::Custom2), true);
    btn(S_ADV_OPEN, tx(crate::Key::OpenFolder), true);
    btn(S_ADV_EX, tx(crate::Key::Export), true);
    btn(S_ADV_IM, tx(crate::Key::Import), true);
    btn(S_ADV_RESET, tx(crate::Key::Reset), true);
    btn(S_EV, ev_button_label(), true);
    btn(S_FV_DEF, tx(crate::Key::SetFromThisPane), true);
    btn(S_FV_RESET, tx(crate::Key::Reset2), true);
    btn(S_FV_CLEAR, tx(crate::Key::ClearAll), true);
    btn(S_CTX_RESET, tx(CTX_RESET_L), true);
    btn(S_CTX_REFRESH, tx(CTX_REFRESH_L), true);
    child_at(h, w!("EDIT"), "", 0x80 | tab, S_WM, font);
    btn(S_WM_BROWSE, tx(crate::Key::Browse), true);
    btn(S_UPDATE, update_button_label(), true);
    btn(S_UNINSTALL, tx(crate::Key::Uninstall), true);
    btn(S_FAV_RESTORE, tx(crate::Key::RestoreDefaultFolders), true);
}

fn each_child(h: HWND, mut f: impl FnMut(HWND)) {
    let ids = [S_SEARCH, S_CLOSE, S_KEYQ, S_RESET, S_LANG, S_FACE, S_START, S_THEME, S_VIEW, S_DIR, S_DEL, S_NEW, S_DROP, S_LAYOUT, S_SIDE, S_SESS, S_ACCENT, S_ADV_OPEN, S_ADV_EX, S_ADV_IM, S_ADV_RESET, S_EV, S_FV_DEF, S_FV_RESET, S_FV_CLEAR, S_CTX_RESET, S_CTX_REFRESH, S_WM, S_WM_BROWSE, S_UPDATE, S_UNINSTALL, S_FAV_RESTORE];
    for id in ids {
        let c = unsafe { GetDlgItem(Some(h), id).unwrap_or_default() };
        if !c.0.is_null() {
            f(c);
        }
    }
    let made = FAV_MADE.load(std::sync::atomic::Ordering::Relaxed);
    for base in [S_FAV0, S_REN0] {
        for i in 0..made {
            let c = unsafe { GetDlgItem(Some(h), base + i).unwrap_or_default() };
            if !c.0.is_null() {
                f(c);
            }
        }
    }
}

unsafe fn fill_strings(h: HWND) {
    let options = crate::settings_languages();
    let lang = app(|a| a.s.lang);
    let lang_i = options.iter().position(|(l, _)| *l == lang).unwrap_or(0);
    let labels: Vec<String> = options.iter().map(|(_, name)| name.clone()).collect();
    fill_combo(h, S_LANG, &labels, lang_i);
    fill_face(h);
    let theme = app(|a| a.s.theme) as usize;
    fill_combo(h, S_THEME, &[tx(crate::Key::FollowWindows).into(), tx(crate::Key::Light).into(), tx(crate::Key::Dark).into()], theme.min(2));
    let boot = app(|a| a.s.boot) as usize;
    fill_combo(h, S_START, &[tx(crate::Key::RestoreLastState).into(), tx(crate::Key::OpenSession3).into(), tx(crate::Key::DefaultLayout).into()], boot.min(2));
    let view_labels: Vec<String> = crate::EXPLORER_VIEWS.iter().map(|&(_, _, key)| tr(key).to_string()).collect();
    let view_i = app(|a| {
        let (mode, icon) = a.s.default_view();
        crate::explorer_view_index(mode, icon).unwrap_or(5)
    });
    fill_combo(h, S_VIEW, &view_labels, view_i);
    let start = app(|a| a.s.start_new) as usize;
    fill_combo(h, S_DIR, &[tx(crate::Key::ThisPc).into(), tx(crate::Key::Desktop).into(), tx(crate::Key::ChooseFolder).into()], start.min(2));
    let del = app(|a| a.s.del) as usize;
    fill_combo(h, S_DEL, &[tx(crate::Key::RecycleBin).into(), tx(crate::Key::DeletePermanently).into()], del.min(1));
    let custom = app(|a| a.s.new_name.clone());
    let new_label = if custom.is_empty() { tx(crate::Key::Custom2).to_string() } else { custom };
    let new_i = usize::from(!app(|a| a.s.new_name.is_empty()));
    fill_combo(h, S_NEW, &[tx(crate::Key::NewTextDocumentTxt).into(), new_label], new_i);
    let dropm = app(|a| a.s.dropm) as usize;
    fill_combo(h, S_DROP, &[tx(crate::Key::WindowsRulesSameDriveMove).into(), tx(crate::Key::AlwaysCopy).into(), tx(crate::Key::AlwaysAsk).into()], dropm.min(2));
    let layout_new = app(|a| a.s.layout_new) as usize;
    fill_combo(h, S_LAYOUT, &[tx(crate::Key::TwoPanesSideBySide).into(), tx(crate::Key::TwoPanesTopAndBottom).into(), tx(crate::Key::K22FourPanes).into(), tx(crate::Key::OnePane).into()], layout_new.min(3));
    let side_i = usize::from(!app(|a| a.s.fav_top));
    fill_combo(h, S_SIDE, &[tx(SIDE_FAV).into(), tx(SIDE_TREE).into()], side_i.min(1));
    let labels = [
        (S_CLOSE, tx(CLOSE_L)),
        (S_RESET, tx(crate::Key::ResetAllDefaults)),
        (S_SESS, tx(crate::Key::OpenFolder)),
        (S_ACCENT, tx(crate::Key::Custom2)),
        (S_ADV_OPEN, tx(crate::Key::OpenFolder)),
        (S_ADV_EX, tx(crate::Key::Export)),
        (S_ADV_IM, tx(crate::Key::Import)),
        (S_ADV_RESET, tx(crate::Key::Reset)),
        (S_EV, ev_button_label()),
        (S_FV_DEF, tx(crate::Key::SetFromThisPane)),
        (S_FV_RESET, tx(crate::Key::Reset2)),
        (S_FV_CLEAR, tx(crate::Key::ClearAll)),
        (S_CTX_RESET, tx(CTX_RESET_L)),
        (S_CTX_REFRESH, tx(CTX_REFRESH_L)),
        (S_WM_BROWSE, tx(crate::Key::Browse)),
        (S_UPDATE, update_button_label()),
        (S_UNINSTALL, tx(crate::Key::Uninstall)),
        (S_FAV_RESTORE, tx(crate::Key::RestoreDefaultFolders)),
    ];
    BUSY.with(|b| b.set(true));
    let _ = SetWindowTextW(ctl(h, S_WM), &HSTRING::from(app(|a| a.s.winmerge_path.clone())));
    BUSY.with(|b| b.set(false));
    for (id, label) in labels {
        let _ = SetWindowTextW(ctl(h, id), &HSTRING::from(label));
    }
}

fn ensure_faces() {
    if ST.with(|s| s.borrow().faces.is_some()) {
        return;
    }
    // The family list exists only while this window does. Startup never calls this.
    let list = unsafe { crate::installed_families() };
    ST.with(|s| s.borrow_mut().faces = Some(list));
}

unsafe fn fill_face(h: HWND) {
    ensure_faces();
    let def = format!("{} ({})", tx(crate::Key::Default), crate::ui_face());
    let stored = app(|a| a.s.font_face.clone());
    let mut items = vec![def];
    let mut sel = 0usize;
    ST.with(|s| {
        if let Some(faces) = s.borrow().faces.as_ref() {
            for (i, name) in faces.iter().enumerate() {
                if !stored.is_empty() && crate::same_face(name, &stored) {
                    sel = i + 1;
                }
                items.push(name.clone());
            }
        }
    });
    if sel == 0 && !stored.is_empty() {
        items.push(stored);
        sel = items.len() - 1;
    }
    fill_combo(h, S_FACE, &items, sel);
    let c = ctl(h, S_FACE);
    if !c.0.is_null() {
        let dpi = ST.with(|s| s.borrow().dpi.max(96));
        SendMessageW(c, CB_SETDROPPEDWIDTH, Some(WPARAM(sc(dpi, 320) as usize)), None);
    }
}

unsafe fn combo_lb_text(h: HWND, id: i32, sel: usize) -> String {
    let c = ctl(h, id);
    if c.0.is_null() {
        return String::new();
    }
    let n = SendMessageW(c, CB_GETLBTEXTLEN, Some(WPARAM(sel)), None).0;
    if n <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; n as usize + 1];
    let got = SendMessageW(c, CB_GETLBTEXT, Some(WPARAM(sel)), Some(LPARAM(buf.as_mut_ptr() as isize))).0;
    if got <= 0 {
        return String::new();
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(got as usize).min(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

unsafe fn fill_combo(h: HWND, id: i32, items: &[String], sel: usize) {
    let c = ctl(h, id);
    if c.0.is_null() {
        return;
    }
    BUSY.with(|b| b.set(true));
    SendMessageW(c, CB_RESETCONTENT, None, None);
    for item in items {
        let hs = HSTRING::from(item.as_str());
        SendMessageW(c, CB_ADDSTRING, None, Some(LPARAM(hs.as_ptr() as isize)));
    }
    SendMessageW(c, CB_SETCURSEL, Some(WPARAM(sel)), None);
    SendMessageW(c, CB_SETMINVISIBLE, Some(WPARAM(8)), None);
    BUSY.with(|b| b.set(false));
}

unsafe fn cue(h: HWND, id: i32, text: &str) {
    let c = ctl(h, id);
    let hs = HSTRING::from(text);
    SendMessageW(c, EM_SETCUEBANNER, Some(WPARAM(1)), Some(LPARAM(hs.as_ptr() as isize)));
    let dpi = ST.with(|s| s.borrow().dpi.max(96));
    let m = sc(dpi, 8) as isize;
    SendMessageW(c, 0x00D3, Some(WPARAM(3)), Some(LPARAM(m | (m << 16)))); // EM_SETMARGINS
}

fn ctl(parent: HWND, id: i32) -> HWND {
    unsafe { GetDlgItem(Some(parent), id).unwrap_or_default() }
}

/// Settings lines. 16 is the favourites manager, 61 is preview.
const SETTINGS_TIP: usize = 17;

fn settings_tip_key(anchor: RECT, text: &str) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for b in text.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h ^ (anchor.left as u32 as u64)
        ^ ((anchor.top as u32 as u64) << 16)
        ^ ((anchor.right as u32 as u64) << 32)
        ^ ((anchor.bottom as u32 as u64) << 48)
}

/// Hide the bubble. The tool stays installed for the next truncated line.
unsafe fn hide_settings_tip(h: HWND) {
    if h.0.is_null() || crate::ui::tip_pumping() {
        return;
    }
    let installed = ST.with(|s| s.borrow().tip_on);
    if !installed {
        return;
    }
    let (now, _) = crate::ui::tip_leave(h, SETTINGS_TIP, installed);
    ST.with(|s| s.borrow_mut().tip_on = now);
}

/// The settings window is going away. Take the tool off the shared tooltip.
unsafe fn drop_settings_tip(h: HWND) {
    let on = ST.with(|s| {
        let on = s.borrow().tip_on;
        s.borrow_mut().tip_on = false;
        on
    });
    if on {
        crate::ui::tip_drop(h, SETTINGS_TIP);
    }
}

/// Pointer is over a settings line. The full string shows only when that line's ellipsis is drawn.
unsafe fn settings_tip_at(h: HWND, x: i32, y: i32) {
    if h.0.is_null() || crate::ui::tip_pumping() {
        return;
    }
    let sn = snap();
    let mut rc = RECT::default();
    let _ = GetClientRect(h, &mut rc);
    let g = geo(rc, &sn);
    let lines = settings_tip_lines(&g, sn.page, sn.dpi, card_text);
    let Some(hit) = tip_hit(&lines, x, y, g.content) else {
        hide_settings_tip(h);
        return;
    };
    let font = match hit.line.face {
        TipFace::Body => sn.font,
        TipFace::Small => sn.small,
        TipFace::Title => sn.title_font,
    };
    if font.0.is_null() || font.is_invalid() {
        hide_settings_tip(h);
        return;
    }
    let dc = GetDC(Some(h));
    let px = if dc.is_invalid() { 0 } else { text_w(dc, font, &hit.line.text) };
    if !dc.is_invalid() {
        let _ = ReleaseDC(Some(h), dc);
    }
    let Some(text) = line_tip(hit.line, px) else {
        hide_settings_tip(h);
        return;
    };
    let item = crate::ui::tip_screen_rect(h, hit.anchor);
    let key = settings_tip_key(hit.anchor, text);
    let installed = ST.with(|s| s.borrow().tip_on);
    let (now, _) = crate::ui::tip_enter(h, SETTINGS_TIP, key, text, item, crate::ui::TipSide::Below, installed);
    ST.with(|s| s.borrow_mut().tip_on = now);
}

fn layout(h: HWND) {
    // A scroll, a page change, or a DPI change moves the lines. The next hover measures them again.
    unsafe { hide_settings_tip(h); }
    let mut sn = snap();
    let mut rc = RECT::default();
    unsafe { let _ = GetClientRect(h, &mut rc); }
    let mut g = geo(rc, &sn);
    if sn.scroll > g.scroll_max {
        sn.scroll = g.scroll_max;
        ST.with(|s| s.borrow_mut().scroll = sn.scroll);
        g = geo(rc, &sn);
    }
    ST.with(|s| {
        let mut st = s.borrow_mut();
        st.scroll_max = g.scroll_max;
        st.track = g.track;
        st.thumb_h = g.thumb.bottom - g.thumb.top;
    });
    unsafe { place(h, &g, &sn); }
}

/// One deferred move. Hides keep their position (`SWP_NOMOVE | SWP_NOSIZE`).
struct Spot {
    hwnd: HWND,
    rect: RECT,
    show: bool,
}

/// No per-window redraw and no copied bits: a scroll used to repaint every combo as it moved.
const PLACE_FLAGS: SET_WINDOW_POS_FLAGS = SET_WINDOW_POS_FLAGS(SWP_NOREDRAW.0 | SWP_NOCOPYBITS.0 | SWP_NOZORDER.0 | SWP_NOACTIVATE.0);

fn spot_flags(show: bool) -> SET_WINDOW_POS_FLAGS {
    if show {
        PLACE_FLAGS | SWP_SHOWWINDOW
    } else {
        PLACE_FLAGS | SWP_HIDEWINDOW | SWP_NOMOVE | SWP_NOSIZE
    }
}

fn spot_xywh(s: &Spot) -> (i32, i32, i32, i32) {
    if s.show {
        (s.rect.left, s.rect.top, (s.rect.right - s.rect.left).max(1), (s.rect.bottom - s.rect.top).max(1))
    } else {
        (0, 0, 0, 0)
    }
}

unsafe fn set_spot(s: &Spot) {
    let (x, y, w, ht) = spot_xywh(s);
    let _ = SetWindowPos(s.hwnd, None, x, y, w, ht, spot_flags(s.show));
}

/// Batch the pass. A null `HDWP` from `BeginDeferWindowPos` or `DeferWindowPos` places the rest one by one.
unsafe fn defer_spots(spots: &[Spot]) {
    let live: Vec<&Spot> = spots.iter().filter(|s| !s.hwnd.0.is_null() && (s.show || IsWindowVisible(s.hwnd).as_bool())).collect();
    if live.is_empty() {
        return;
    }
    let Ok(mut dwp) = BeginDeferWindowPos(live.len() as i32) else {
        for s in &live {
            set_spot(s);
        }
        return;
    };
    for (i, s) in live.iter().enumerate() {
        let (x, y, w, ht) = spot_xywh(s);
        match DeferWindowPos(dwp, s.hwnd, None, x, y, w, ht, spot_flags(s.show)) {
            Ok(next) => dwp = next,
            Err(_) => {
                // The previous handle is still the one to finish. Then place whatever was not queued.
                _ = EndDeferWindowPos(dwp);
                for s in &live[i..] {
                    set_spot(s);
                }
                return;
            }
        }
    }
    _ = EndDeferWindowPos(dwp);
}

unsafe fn redraw_scrolled(h: HWND) {
    let _ = RedrawWindow(Some(h), None, None, RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW);
    // Native COMBOBOX children can stay blank/stale for a frame after DeferWindowPos
    // + SWP_NOREDRAW even when the parent was redrawn with RDW_ALLCHILDREN.
    crate::ui::combo::repaint_now_in(h);
}

unsafe fn place(h: HWND, g: &Geo, sn: &Snap) {
    let mut spots: Vec<Spot> = Vec::new();
    let mut clips: Vec<(HWND, RECT)> = Vec::new();
    let mut kept: std::collections::HashSet<i32> = std::collections::HashSet::new();
    // A macro, not a closure: the hide pass below borrows `kept` while queueing.
    macro_rules! put {
        ($id:expr, $hwnd:expr, $rect:expr, $show:expr, $clip:expr) => {{
            let hwnd = $hwnd;
            if !hwnd.0.is_null() {
                let rect = $rect;
                let show = $show;
                kept.insert($id);
                spots.push(Spot { hwnd, rect, show });
                if show && $clip {
                    clips.push((hwnd, rect));
                }
            }
        }};
    }

    let search = ctl(h, S_SEARCH);
    put!(S_SEARCH, search, crate::edit_window_rect(search, inset(g.search, sc(sn.dpi, FIELD_INSET_DIP))), true, false);
    put!(S_CLOSE, ctl(h, S_CLOSE), g.close, true, false);

    // Buttons past the tree are gone. The ones this pass does not place are hidden below, not up front.
    let n = fav_tree_rows().len().min(FAV_MAX as usize) as i32;
    let made = FAV_MADE.load(Ordering::Relaxed);
    for base in [S_FAV0, S_REN0] {
        for i in n..made {
            let c = ctl(h, base + i);
            if !c.0.is_null() {
                let _ = DestroyWindow(c);
            }
        }
    }
    let content = g.content;
    for item in &g.items {
        match item {
            Item::Card(c) => {
                if let Some(id) = ctl_id(c.spec.ctl) {
                    let show = intersects(c.ctl, content);
                    put!(id, ctl(h, id), c.ctl, show, true);
                }
                if c.spec.ctl == Ctl::Adv {
                    let ids = [S_ADV_OPEN, S_ADV_EX, S_ADV_IM];
                    for (i, id) in ids.iter().enumerate() {
                        let show = intersects(c.adv[i], content);
                        put!(*id, ctl(h, *id), c.adv[i], show, true);
                    }
                }
                if matches!(c.spec.ctl, Ctl::AdvReset | Ctl::FolderDefault | Ctl::FolderReset | Ctl::FolderClear) {
                    let id = match c.spec.ctl {
                        Ctl::FolderDefault => S_FV_DEF,
                        Ctl::FolderReset => S_FV_RESET,
                        Ctl::FolderClear => S_FV_CLEAR,
                        _ => S_ADV_RESET,
                    };
                    let show = intersects(c.adv[0], content);
                    put!(id, ctl(h, id), c.adv[0], show, true);
                }
                if c.spec.ctl == Ctl::EvAct {
                    let b = ctl(h, S_EV);
                    let _ = SetWindowTextW(b, &HSTRING::from(ev_button_label()));
                    let _ = EnableWindow(b, !crate::everything::busy());
                    if crate::everything::action().is_some() {
                        let show = intersects(c.ctl, content);
                        put!(S_EV, b, c.ctl, show, true);
                    } else {
                        put!(S_EV, b, c.ctl, false, false);
                    }
                }
                if c.spec.ctl == Ctl::About {
                    let show_u = intersects(c.adv[0], content);
                    put!(S_UNINSTALL, ctl(h, S_UNINSTALL), c.adv[0], show_u, true);
                    let _ = SetWindowTextW(ctl(h, S_UNINSTALL), &HSTRING::from(tx(crate::Key::Uninstall)));
                    sync_update_button(h);
                }
                if c.spec.ctl == Ctl::WmPath {
                    let browse = intersects(c.adv[0], content);
                    put!(S_WM_BROWSE, ctl(h, S_WM_BROWSE), c.adv[0], browse, true);
                    let wm = ctl(h, S_WM);
                    let show = intersects(c.ctl, content);
                    put!(S_WM, wm, crate::edit_window_rect(wm, inset(c.ctl, sc(sn.dpi, FIELD_INSET_DIP))), show, false);
                }
            }
            Item::CtxBar { reset, refresh } => {
                let show_f = intersects(*refresh, content);
                put!(S_CTX_REFRESH, ctl(h, S_CTX_REFRESH), *refresh, show_f, true);
                let show_s = intersects(*reset, content);
                put!(S_CTX_RESET, ctl(h, S_CTX_RESET), *reset, show_s, true);
            }
            Item::KeyBar { edit, reset } => {
                let k = ctl(h, S_KEYQ);
                let show = intersects(*edit, content);
                put!(S_KEYQ, k, crate::edit_window_rect(k, inset(*edit, sc(sn.dpi, FIELD_INSET_DIP))), show, false);
                let show_r = intersects(*reset, content);
                put!(S_RESET, ctl(h, S_RESET), *reset, show_r, true);
            }
            Item::FavRestore(r) => {
                let show = intersects(*r, content);
                put!(S_FAV_RESTORE, ctl(h, S_FAV_RESTORE), *r, show, true);
            }
            Item::FavRow { i, rename, btn, .. } if *i != usize::MAX && *i < FAV_MAX as usize && btn.right > btn.left => {
                let id = S_FAV0 + *i as i32;
                FAV_MADE.fetch_max(*i as i32 + 1, Ordering::Relaxed);
                let mut b = ctl(h, id);
                if b.0.is_null() {
                    b = child_at(h, w!("BUTTON"), tx(crate::Key::Delete), 0xB | 0x00010000, id, sn.font);
                }
                let _ = SetWindowTextW(b, &HSTRING::from(tx(crate::Key::Delete)));
                let show = intersects(*btn, content);
                put!(id, b, *btn, show, true);
                let rid = S_REN0 + *i as i32;
                let mut r = ctl(h, rid);
                if r.0.is_null() {
                    r = child_at(h, w!("BUTTON"), tx(crate::Key::Rename2), 0xB | 0x00010000, rid, sn.font);
                }
                let _ = SetWindowTextW(r, &HSTRING::from(tx(crate::Key::Rename2)));
                let show_r = intersects(*rename, content);
                put!(rid, r, *rename, show_r, true);
            }
            _ => {}
        }
    }
    // Other page, scrolled off without a row, or a favourite button this page did not use.
    for id in [S_KEYQ, S_RESET, S_LANG, S_FACE, S_START, S_THEME, S_VIEW, S_DIR, S_DEL, S_NEW, S_DROP, S_LAYOUT, S_SIDE, S_SESS, S_ACCENT, S_ADV_OPEN, S_ADV_EX, S_ADV_IM, S_ADV_RESET, S_EV, S_FV_DEF, S_FV_RESET, S_FV_CLEAR, S_CTX_RESET, S_CTX_REFRESH, S_WM, S_WM_BROWSE, S_UPDATE, S_UNINSTALL, S_FAV_RESTORE] {
        if !kept.contains(&id) {
            put!(id, ctl(h, id), RECT::default(), false, false);
        }
    }
    let made_now = FAV_MADE.load(Ordering::Relaxed);
    for base in [S_FAV0, S_REN0] {
        for i in 0..made_now.min(n) {
            let id = base + i;
            if !kept.contains(&id) {
                put!(id, ctl(h, id), RECT::default(), false, false);
            }
        }
    }
    defer_spots(&spots);
    for &(hwnd, rect) in &clips {
        move_clip(hwnd, rect, content);
    }
    // `SWP_NOREDRAW` skipped the child paint. Scroll calls `redraw_scrolled`; other layouts only invalidate the parent.
    for s in &spots {
        if s.show && !s.hwnd.0.is_null() {
            let _ = InvalidateRect(Some(s.hwnd), None, false);
        }
    }
}

fn intersects(a: RECT, b: RECT) -> bool {
    a.right > a.left && a.bottom > a.top && a.bottom > b.top && a.top < b.bottom && a.right > b.left && a.left < b.right
}

fn inset(r: RECT, d: i32) -> RECT {
    RECT { left: r.left + d, top: r.top + d, right: (r.right - d).max(r.left + d), bottom: (r.bottom - d).max(r.top + d) }
}

/// Clip a control that `place` already moved. A row only partly in view must not paint over the footer or header.
/// `bRedraw` stays false, and `SetWindowRgn` runs only when `GetWindowRgnBox` differs from the clip we want.
unsafe fn move_clip(h: HWND, r: RECT, content: RECT) {
    if h.0.is_null() {
        return;
    }
    let vis = RECT { left: r.left.max(content.left), top: r.top.max(content.top), right: r.right.min(content.right), bottom: r.bottom.min(content.bottom) };
    let want = if vis == r {
        None
    } else {
        Some(RECT { left: vis.left - r.left, top: vis.top - r.top, right: vis.right - r.left, bottom: vis.bottom - r.top })
    };
    if !clip_changed(h, want) {
        return;
    }
    match want {
        None => {
            let _ = SetWindowRgn(h, None, false);
        }
        Some(c) => {
            let rgn = CreateRectRgn(c.left, c.top, c.right, c.bottom);
            // The system owns the region after a successful call.
            if SetWindowRgn(h, Some(rgn), false) == 0 {
                let _ = DeleteObject(rgn.into());
            }
        }
    }
    // Repaint the parent under the cut-off strip, or stale button pixels stay there.
    if let Ok(parent) = GetParent(h) {
        let _ = InvalidateRect(Some(parent), Some(&r), false);
    }
}

unsafe fn clip_changed(h: HWND, want: Option<RECT>) -> bool {
    let mut cur = RECT::default();
    let kind = GetWindowRgnBox(h, &mut cur);
    match want {
        None => kind != RGN_ERROR,
        Some(r) => kind == RGN_ERROR || cur != r,
    }
}

unsafe fn move_to(h: HWND, r: RECT, show: bool) {
    if h.0.is_null() {
        return;
    }
    if !show {
        let _ = ShowWindow(h, SW_HIDE);
        return;
    }
    let _ = SetWindowPos(h, None, r.left, r.top, (r.right - r.left).max(1), (r.bottom - r.top).max(1), SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW);
}

unsafe fn paint(h: HWND) {
    let sn = snap();
    // Layout reads app state. Do it before BeginPaint: a nested borrow there used
    // to unwind out of the paint, which validated the white client until a hover.
    let mut rc = RECT::default();
    let _ = GetClientRect(h, &mut rc);
    let g = geo(rc, &sn);
    crate::buffered_solid(h, |dc, rc| {
        draw(dc, rc, &g, &sn, h);
    });
}

fn edit_focus(h: HWND, id: i32) -> bool {
    unsafe { GetFocus() == ctl(h, id) }
}

fn over(sn: &Snap, r: RECT) -> bool {
    sn.cursor.is_some_and(|(x, y)| inside(r, x, y))
}

unsafe fn draw(dc: HDC, rc: RECT, g: &Geo, sn: &Snap, h: HWND) {
    let dpi = sn.dpi.max(96);
    let t = crate::ui_tokens();
    // Ground first. A later borrow must not leave the buffer transparent.
    crate::paint_window(dc, rc);
    let accent = chrome();
    crate::fill(dc, RECT { bottom: g.footer.top + 1, top: g.footer.top, ..g.footer }, t.line);
    crate::paint_field(dc, g.search, dpi, edit_focus(h, S_SEARCH));
    if !g.show.iter().any(|s| *s) {
        crate::paint_meta(dc, RECT { left: sc(dpi, 16), top: g.search.bottom + sc(dpi, 12), right: g.nav_w - sc(dpi, 8), bottom: g.search.bottom + sc(dpi, 40) }, tx(NONE), sn.small);
    }
    for i in 0..PAGE_N {
        if !g.show[i] {
            continue;
        }
        let r = g.nav[i];
        let on = i == sn.page;
        if on || sn.hot == Some(i) {
            let fill = if on { t.sel_mist() } else { crate::blend(t.bg, t.text, 0.04) };
            crate::paint_wash(dc, r, dpi, fill, t.bg);
        }
        if on {
            let bar = RECT { left: r.left, top: r.top + sc(dpi, 10), right: r.left + sc(dpi, 3), bottom: r.bottom - sc(dpi, 10) };
            crate::paint_wash(dc, bar, dpi, crate::live_accent(), t.bg);
        }
        crate::paint_label(dc, RECT { left: r.left + sc(dpi, 14), ..r }, tx(PAGES[i]), sn.font);
    }
    crate::paint_meta(dc, g.hint, tx(FOOT), sn.small);
    let _ = SaveDC(dc);
    let _ = IntersectClipRect(dc, g.content.left, g.content.top, g.content.right, g.content.bottom);
    // A miss keeps the user's page but must not paint it. Shortcuts would otherwise
    // show its title and the empty key table while the nav says nothing matched.
    if search_miss(&sn.query) {
        let r = RECT {
            left: g.content.left + sc(dpi, 28),
            top: g.content.top + sc(dpi, 24),
            right: g.content.right - sc(dpi, 28),
            bottom: g.content.top + sc(dpi, 72),
        };
        crate::paint_section_header(dc, r, tx(NO_RESULTS), sn.title_font);
        let _ = RestoreDC(dc, -1);
        return;
    }
    crate::paint_section_header(dc, g.title, tx(PAGES[sn.page]), sn.title_font);
    let fav_rows = if sn.page == 4 { fav_tree_rows() } else { Vec::new() };
    for item in &g.items {
        match item {
            Item::Card(c) => draw_card(dc, c, sn, accent, h),
            Item::Head(r, key) => crate::paint_section_header(dc, *r, tx(*key), sn.font),
            Item::Table(r) => crate::ui::paint_card(dc, *r, dpi),
            Item::FavHead(r) => crate::paint_fav_head(dc, *r, dpi, sn.small),
            Item::FavRow { i, rect, .. } => {
                let empty = *i == usize::MAX;
                let row = if empty { None } else { fav_rows.get(*i) };
                draw_fav_row(dc, row, *rect, sn, empty);
            }
            Item::Note(r, key) => {
                if matches!(*key, crate::Key::TheseItemsAppearInMaguroSRight | crate::Key::CtxWin11Note) {
                    crate::text(dc, *r, tx(*key), sn.small, crate::ui_tokens().sub, DT_LEFT | DT_WORDBREAK | DT_NOPREFIX);
                } else {
                    crate::paint_meta(dc, *r, tx(*key), sn.small);
                }
            }
            Item::Alert(r) => {
                if let Some(note) = crate::cliphot::registration_notice() {
                    crate::paint_label(dc, *r, &note, sn.small);
                }
            }
            Item::CtxSeg { classic, win11 } => {
                let on_win = app(|a| a.s.ctx_win11_view);
                let cells = [
                    crate::SegmentCell { rect: *classic, label: tx(CTX_CLASSIC), disabled: false },
                    crate::SegmentCell { rect: *win11, label: tx(CTX_WIN11), disabled: false },
                ];
                let hot = if over(sn, *classic) { Some(0) } else if over(sn, *win11) { Some(1) } else { None };
                crate::paint_segment_group(dc, &cells, Some(if on_win { 1 } else { 0 }), hot, None, None, dpi, t.bg, crate::FocusRing::Outside);
            }
            Item::CtxBar { .. } => {}
            Item::CtxRow { id, rect, mark, chev, name, detail, raw, tick, chips, packaged, kind, .. } => {
                let simple = *kind != CTX_KIND_CLASSIC || *packaged;
                let open = !simple && sn.ctx_open.iter().any(|x| x == id);
                draw_ctx_row(dc, *rect, *mark, *chev, name, detail, raw, *tick, chips, open, simple, sn);
            }
            Item::CtxSub { rect, mark, bit, tick, .. } => draw_ctx_sub(dc, *rect, *mark, *bit, *tick, sn),
            Item::CtxEmpty(r, key) => crate::paint_meta(dc, *r, tx(*key), sn.small),
            Item::KeyBar { edit, .. } => crate::paint_field(dc, *edit, dpi, edit_focus(h, S_KEYQ)),
            Item::KeyHead(r) => {
                let (a, b) = key_cols(*r);
                crate::paint_meta(dc, a, tx(crate::Key::Category), sn.small);
                crate::paint_meta(dc, RECT { left: a.right, right: b, ..*r }, tx(crate::Key::Action), sn.small);
                crate::paint_meta(dc, RECT { left: b, ..*r }, tx(crate::Key::Shortcut), sn.small);
                crate::fill(dc, RECT { top: r.bottom - 1, ..*r }, t.line);
            }
            Item::KeyRow { i, rect, change, reset } => draw_key_row(dc, *i, *rect, *change, *reset, sn),
            Item::FavRestore(_) => {}
        }
    }
    if sn.fav_end {
        if let Some((left, right, bottom)) = fav_tail(g) {
            let thick = sc(dpi, 2).max(1);
            if bottom + thick > g.content.top && bottom < g.content.bottom {
                crate::fill(
                    dc,
                    RECT { left: left + sc(dpi, 8), top: bottom, right: right - sc(dpi, 8), bottom: bottom + thick },
                    crate::live_accent(),
                );
            }
        }
    }
    if g.has_bar {
        let track = crate::blend(t.bg, t.text, 0.08);
        crate::paint_wash(dc, g.track, dpi, track, t.bg);
        crate::paint_wash(dc, g.thumb, dpi, crate::blend(t.bg, t.text, 0.35), track);
    }
    let _ = RestoreDC(dc, -1);
}

fn key_cols(r: RECT) -> (RECT, i32) {
    let w = r.right - r.left;
    let a = RECT { left: r.left + (w * 2 / 100).max(8), right: r.left + w * 16 / 100, ..r };
    (a, r.left + w * 40 / 100)
}

fn chip_h(dpi: i32) -> i32 {
    sc(dpi, 24)
}

fn chord_gap(dpi: i32) -> i32 {
    sc(dpi, 6)
}

/// Change and Reset, sitting at the right of a shortcut row.
pub(crate) fn key_btn_rects(r: RECT, dpi: i32) -> (RECT, RECT) {
    let h = sc(dpi, 24).min((r.bottom - r.top - sc(dpi, 4)).max(sc(dpi, 18)));
    let top = r.top + ((r.bottom - r.top - h) / 2).max(0);
    let gap = sc(dpi, 6);
    let edge = r.right - sc(dpi, 8);
    let reset = RECT { left: edge - sc(dpi, 72), top, right: edge, bottom: top + h };
    let change = RECT { left: reset.left - gap - sc(dpi, 76), top, right: reset.left - gap, bottom: top + h };
    (change, reset)
}

/// Shortcut column: x where chips start, and the width they must stay inside.
fn chord_box(r: RECT, dpi: i32) -> (i32, i32) {
    let (_, keys_x) = key_cols(r);
    let (change, _) = key_btn_rects(r, dpi);
    (keys_x, (change.left - sc(dpi, 8) - keys_x).max(sc(dpi, 36)))
}

/// Pack chip widths onto lines that stay within `max_w`. A chip wider than the
/// cell is clamped so the row cannot paint past the table's right edge.
fn pack_chords(widths: &[i32], max_w: i32, gap: i32) -> Vec<Vec<i32>> {
    let max_w = max_w.max(1);
    let mut lines: Vec<Vec<i32>> = Vec::new();
    let mut line: Vec<i32> = Vec::new();
    let mut used = 0i32;
    for &raw in widths {
        let w = raw.clamp(1, max_w);
        if !line.is_empty() && used.saturating_add(gap).saturating_add(w) > max_w {
            lines.push(std::mem::take(&mut line));
            used = 0;
        }
        line.push(w);
        used = if line.len() == 1 { w } else { used.saturating_add(gap).saturating_add(w) };
    }
    if !line.is_empty() {
        lines.push(line);
    }
    if lines.is_empty() {
        lines.push(Vec::new());
    }
    lines
}

fn key_row_h_from_lines(n: i32, dpi: i32) -> i32 {
    let n = n.max(1);
    let min_h = sc(dpi, 40);
    if n == 1 {
        return min_h;
    }
    let pad = sc(dpi, 8);
    let gap = sc(dpi, 4);
    (pad * 2 + n * chip_h(dpi) + (n - 1) * gap).max(min_h)
}

unsafe fn chord_widths(dc: HDC, font: HFONT, keys: &[&str], dpi: i32) -> Vec<i32> {
    let pad = sc(dpi, 14);
    keys.iter()
        .map(|k| {
            let tw = if font.is_invalid() || dc.is_invalid() {
                sc(dpi, 8) * k.chars().count() as i32
            } else {
                text_w(dc, font, k)
            };
            (tw + pad).max(pad)
        })
        .collect()
}

unsafe fn key_row_height(dc: HDC, keys: &[&str], row: RECT, dpi: i32, font: HFONT) -> i32 {
    let (_, max_w) = chord_box(row, dpi);
    let lines = pack_chords(&chord_widths(dc, font, keys, dpi), max_w, chord_gap(dpi));
    key_row_h_from_lines(lines.len() as i32, dpi)
}

pub(crate) unsafe fn key_row_heights(labels: &[String], row: RECT, dpi: i32, font: HFONT) -> Vec<i32> {
    if labels.is_empty() {
        return vec![sc(dpi, 40)];
    }
    let dc = GetDC(None);
    let font = if dc.is_invalid() { HFONT::default() } else { font };
    let heights = labels.iter().map(|label| key_row_height(dc, &[label.as_str()], row, dpi, font)).collect();
    if !dc.is_invalid() {
        let _ = ReleaseDC(None, dc);
    }
    heights
}

/// About card lines. Each card line is one row, so a licence with a line break becomes separate rows.
fn about_stack(desc: String, license: &str, repo: String) -> Vec<String> {
    let mut out = vec![desc];
    out.extend(license.split('\n').map(str::trim).filter(|s| !s.is_empty()).map(String::from));
    out.push(repo);
    out
}

/// Strings `draw_card` paints. Live status replaces the description; the card box does not grow.
fn card_text(c: &CardItem) -> CardText {
    let title = tx(c.spec.title).to_string();
    let desc = tx(c.spec.desc).to_string();
    match c.spec.ctl {
        Ctl::About => {
            let copy = live_about();
            CardText {
                title: format!("{} v{}", copy.title, copy.version),
                desc: String::new(),
                more: String::new(),
                stack: about_stack(copy.desc, &copy.license, copy.repo),
            }
        }
        Ctl::WmStatus => {
            let found = crate::winmerge::status_now(&app(|a| a.s.winmerge_path.clone()));
            let (head, detail) = crate::winmerge::status_text(&found);
            CardText { title, desc: head, more: detail, stack: Vec::new() }
        }
        Ctl::EvStatus => CardText { title, desc: ev_status_line(), more: String::new(), stack: Vec::new() },
        Ctl::EvAct => {
            let act = ev_activity_line();
            let text = if !act.is_empty() {
                act
            } else if matches!(crate::everything::shown(), crate::everything::Shown::Ready(crate::everything::Presence::Running { .. })) {
                tx(crate::Key::EverythingIsAlreadyRunning).to_string()
            } else {
                desc
            };
            CardText { title, desc: text, more: String::new(), stack: Vec::new() }
        }
        Ctl::Adv => CardText {
            title,
            desc,
            more: crate::store::settings_path().to_string_lossy().into_owned(),
            stack: Vec::new(),
        },
        Ctl::Toggle(TG_CLIP) => CardText {
            title,
            desc,
            more: crate::cliphot::registration_notice().unwrap_or_default(),
            stack: Vec::new(),
        },
        Ctl::Toggle(TG_FOLDER) => CardText {
            title,
            desc,
            more: tx(crate::Key::TurnOffBeforeUninstall).to_string(),
            stack: Vec::new(),
        },
        _ => CardText { title, desc, more: String::new(), stack: Vec::new() },
    }
}

unsafe fn paint_tip_line(dc: HDC, line: &TipLine, sn: &Snap) {
    let font = match line.face {
        TipFace::Body => sn.font,
        TipFace::Small => sn.small,
        TipFace::Title => sn.title_font,
    };
    match line.ink {
        TipInk::Text => crate::paint_label(dc, line.rect, &line.text, font),
        TipInk::Sub => crate::paint_meta(dc, line.rect, &line.text, font),
    }
}

unsafe fn draw_card(dc: HDC, c: &CardItem, sn: &Snap, accent: u32, h: HWND) {
    let dpi = sn.dpi.max(96);
    let t = crate::ui_tokens();
    // Disabled rows stay on the card; only the label grays.
    crate::ui::paint_card(dc, c.rect, dpi);
    // Same boxes the hover tip hit-tests. Painting from that list keeps the ellipsis and the tip on one rect.
    for line in card_tip_lines(c, dpi, &card_text(c)) {
        paint_tip_line(dc, &line, sn);
    }
    if c.spec.ctl == Ctl::WmPath {
        crate::paint_field_on(dc, c.ctl, dpi, edit_focus(h, S_WM), t.card);
        return;
    }
    match c.spec.ctl {
        Ctl::Toggle(id) => crate::draw_toggle(dc, c.ctl, toggle_on(id), c.spec.live, accent, dpi),
        Ctl::CopyEng => crate::text(dc, c.ctl, "IFileOperation", sn.small, t.sub, DT_RIGHT),
        Ctl::Accent => {
            let colors = crate::pal().accents;
            let cur = app(|a| a.s.accent_now());
            for (i, r) in c.sw.iter().enumerate() {
                let col = colors.get(i).map(|(_, c)| *c).unwrap_or(0);
                let ring = (col == cur).then(|| RECT { left: r.left - sc(dpi, 2), top: r.top - sc(dpi, 2), right: r.right + sc(dpi, 2), bottom: r.bottom + sc(dpi, 2) });
                let outer = ring.unwrap_or(*r);
                let painted = crate::aa_blit(dc, outer, t.card, |mem, scale, ox, oy| unsafe {
                    if let Some(ring) = ring {
                        crate::ellipse(mem, crate::scaled_from(outer, ring, scale, ox, oy), t.text, None);
                    }
                    crate::ellipse(mem, crate::scaled_from(outer, *r, scale, ox, oy), col, None);
                });
                if !painted {
                    if let Some(ring) = ring {
                        crate::ellipse(dc, ring, t.text, None);
                    }
                    crate::ellipse(dc, *r, col, None);
                }
            }
        }
        _ => {}
    }
}

unsafe fn draw_tick(dc: HDC, r: RECT, tick: crate::shell::ctxmenu::Tick, dpi: i32, ground: u32, hot: bool) {
    match tick {
        crate::shell::ctxmenu::Tick::On => crate::paint_check(dc, r, true, hot, dpi, ground),
        crate::shell::ctxmenu::Tick::Off => crate::paint_check(dc, r, false, hot, dpi, ground),
        crate::shell::ctxmenu::Tick::Mixed => crate::draw_tick(dc, r, tick, crate::live_accent(), dpi, crate::icon_font(), ground, hot),
    }
}

unsafe fn draw_ctx_row(dc: HDC, rect: RECT, mark: RECT, chev: RECT, name: &str, detail: &str, raw: &str, tick: crate::shell::ctxmenu::Tick, chips: &[(u8, RECT)], open: bool, packaged: bool, sn: &Snap) {
    let dpi = sn.dpi.max(96);
    let t = crate::ui_tokens();
    crate::ui::paint_card(dc, rect, dpi);
    draw_tick(dc, mark, tick, dpi, t.card, over(sn, mark));
    let text_left = if packaged {
        mark.right + sc(dpi, 8)
    } else {
        let chev_box = RECT { top: mark.top, bottom: mark.bottom, ..chev };
        crate::text(dc, chev_box, if open { "\u{E70D}" } else { "\u{E76C}" }, sn.icon, t.sub, DT_CENTER);
        chev.right
    };
    let name_right = chips.first().map(|(_, r)| r.left - sc(dpi, 8)).unwrap_or(rect.right - sc(dpi, 12));
    let text_r = RECT { left: text_left, right: name_right, ..rect };
    let line = detail;
    if line.is_empty() && raw.is_empty() {
        crate::paint_label(dc, text_r, name, sn.bold);
    } else {
        let title = RECT { top: rect.top + sc(dpi, 6), bottom: rect.top + sc(dpi, 28), ..text_r };
        crate::paint_label(dc, title, name, sn.bold);
        let sub = RECT { top: title.bottom, bottom: rect.bottom - sc(dpi, 4), ..text_r };
        let mut left = sub.left;
        if !line.is_empty() {
            let w = line_width(dc, line, sn.small);
            let shown = RECT { right: (left + w).min(sub.right), ..sub };
            crate::paint_meta(dc, shown, line, sn.small);
            left = shown.right + sc(dpi, 10);
        }
        if !raw.is_empty() && left + sc(dpi, 24) < sub.right {
            crate::text(dc, RECT { left, ..sub }, raw, sn.small, crate::blend(t.sub, t.card, 0.45), DT_LEFT);
        }
    }
    for (bit, r) in chips {
        crate::paint_chip(dc, *r, dpi, t.card);
        crate::text(dc, *r, crate::shell::ctxmenu::target_label(*bit), sn.small, t.sub, DT_CENTER);
    }
}

unsafe fn line_width(dc: HDC, s: &str, font: HFONT) -> i32 {
    if s.is_empty() {
        return 0;
    }
    let mut w: Vec<u16> = s.encode_utf16().collect();
    let mut r = RECT::default();
    let old = SelectObject(dc, font.into());
    DrawTextW(dc, &mut w, &mut r, DT_SINGLELINE | DT_CALCRECT | DT_NOPREFIX);
    SelectObject(dc, old);
    r.right - r.left
}

unsafe fn draw_ctx_sub(dc: HDC, rect: RECT, mark: RECT, bit: u8, tick: crate::shell::ctxmenu::Tick, sn: &Snap) {
    let dpi = sn.dpi.max(96);
    let t = crate::ui_tokens();
    draw_tick(dc, mark, tick, dpi, t.bg, over(sn, mark));
    crate::paint_label(dc, RECT { left: mark.right + sc(dpi, 8), ..rect }, crate::shell::ctxmenu::target_label(bit), sn.font);
}

unsafe fn draw_fav_row(dc: HDC, row: Option<&crate::FavRow>, r: RECT, sn: &Snap, empty: bool) {
    crate::paint_fav_row(dc, row, r, sn.dpi.max(96), sn.font, sn.small, sn.icon, empty, false, true);
}

unsafe fn draw_key_row(dc: HDC, i: usize, r: RECT, change: RECT, reset: RECT, sn: &Snap) {
    let dpi = sn.dpi.max(96);
    let t = crate::ui_tokens();
    if i == usize::MAX || i >= crate::keys::len() {
        crate::text(dc, r, tx(NONE), sn.small, t.sub, DT_CENTER);
        return;
    }
    let capturing = crate::keys::capture_row() == Some(i);
    let row_ground = if capturing {
        let wash = t.sel_mist();
        crate::fill(dc, r, wash);
        wash
    } else {
        t.card
    };
    let (cat_s, act_s, chord) = crate::keys::row(i);
    let shown = if capturing {
        tx(crate::Key::PressKey).to_string()
    } else {
        chord
    };
    let (cat, keys_x) = key_cols(r);
    crate::paint_meta(dc, cat, &cat_s, sn.font);
    crate::paint_label(dc, RECT { left: cat.right, right: keys_x - sc(dpi, 8), ..r }, &act_s, sn.font);
    let (_, max_w) = chord_box(r, dpi);
    let widths = chord_widths(dc, sn.mono, &[&shown], dpi);
    let lines = pack_chords(&widths, max_w, chord_gap(dpi));
    let n = lines.len().max(1) as i32;
    let ch = chip_h(dpi);
    let lg = sc(dpi, 4);
    let stack = n * ch + (n - 1) * lg;
    let y = r.top + (r.bottom - r.top - stack).max(0) / 2;
    let limit = keys_x + max_w;
    let custom = crate::keys::is_custom(i);
    let mut x = keys_x;
    if let Some(line) = lines.first() {
        for &w in line {
            let right = (x + w).min(limit);
            let chip = RECT { left: x, top: y, right, bottom: (y + ch).min(r.bottom - 1) };
            if chip.right > chip.left && chip.bottom > chip.top {
                if custom && !capturing {
                    crate::paint_wash(dc, chip, dpi, t.sel_mist(), row_ground);
                } else {
                    crate::paint_chip(dc, chip, dpi, row_ground);
                }
                crate::text(dc, chip, &shown, sn.mono, t.text, DT_CENTER);
            }
            x = right + chord_gap(dpi);
        }
    }
    let mini = |rect: RECT, label: &str, on: bool, id: u8| {
        if rect.right <= rect.left {
            return;
        }
        let visual = if on {
            let hot = if over(sn, rect) { Some(id) } else { None };
            crate::visual_from_pointer(id, hot, None)
        } else {
            crate::ButtonVisual { state: crate::ButtonState::Disabled, focus: false }
        };
        crate::paint_button(dc, rect, crate::ButtonKind::Secondary, visual, label, sn.small, dpi, row_ground, crate::FocusRing::Outside);
    };
    mini(change, tx(crate::Key::Change), true, 1);
    mini(reset, tx(crate::Key::Reset3), custom, 2);
    crate::fill(dc, RECT { top: r.bottom - 1, ..r }, t.line);
}

pub(super) unsafe fn text_w(dc: HDC, font: HFONT, s: &str) -> i32 {
    if s.is_empty() {
        return 0;
    }
    let mut w: Vec<u16> = s.encode_utf16().collect();
    let mut r = RECT::default();
    let old = SelectObject(dc, font.into());
    let _ = DrawTextW(dc, &mut w, &mut r, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
    SelectObject(dc, old);
    r.right
}

/// Settings footer and in-card buttons. The name prompt, About, and Excel tidy use
/// [`crate::paint_button`] so a theme accent cannot tint them. Close is primary.
/// Reset-all-settings is danger. Everything else is secondary.
pub(crate) unsafe fn draw_btn(d: &DRAWITEMSTRUCT) {
    let id = d.CtlID as i32;
    let dpi = GetDpiForWindow(d.hwndItem).max(96) as i32;
    let stored = ST.with(|s| s.borrow().font);
    let font = if stored.is_invalid() {
        let got = HFONT(SendMessageW(d.hwndItem, WM_GETFONT, None, None).0 as _);
        if got.is_invalid() { crate::body_font() } else { got }
    } else {
        stored
    };
    let bold = crate::bold_ui_font();
    // Prompt Close is also id 2 (S_CLOSE). Only a settings child uses that id as primary;
    // the prompt accents OK, which is id 1.
    let parent = GetParent(d.hwndItem).unwrap_or_default();
    let on_settings = parent.0.is_null() || parent == hwnd();
    let t = crate::ui_tokens();
    let footer = on_settings && (id == S_CLOSE || id == S_RESET);
    let ground = if footer { t.bg } else { t.card };
    let kind = if !on_settings {
        if id == 1 { crate::ButtonKind::Primary } else { crate::ButtonKind::Secondary }
    } else if id == S_CLOSE {
        crate::ButtonKind::Primary
    } else if id == S_ADV_RESET || id == S_UNINSTALL {
        crate::ButtonKind::Danger
    } else {
        crate::ButtonKind::Secondary
    };
    let visual = crate::visual_from_item(d.itemState.0, app(|a| a.hover) == d.hwndItem);
    let face = if kind == crate::ButtonKind::Primary && visual.state != crate::ButtonState::Disabled && !bold.is_invalid() {
        bold
    } else {
        font
    };
    let label = crate::text_of(d.hwndItem);
    crate::paint_button(d.hDC, d.rcItem, kind, visual, &label, face, dpi, ground, crate::FocusRing::Inside);
}

fn update_button_label() -> &'static str {
    if crate::update_busy() { tx(crate::Key::Checking) } else { tx(crate::Key::CheckForUpdates) }
}

unsafe fn sync_update_button(h: HWND) {
    let b = ctl(h, S_UPDATE);
    if b.0.is_null() {
        return;
    }
    let _ = SetWindowTextW(b, &HSTRING::from(update_button_label()));
    let _ = EnableWindow(b, !crate::update_busy());
    let _ = InvalidateRect(Some(b), None, false);
}

/// The About check button follows a check that finished on the main window.
pub(crate) unsafe fn refresh_update_button() {
    let h = super::hwnd();
    if h.0.is_null() || !IsWindow(Some(h)).as_bool() {
        return;
    }
    sync_update_button(h);
    let _ = InvalidateRect(Some(ctl(h, S_UPDATE)), None, false);
}

fn ev_button_label() -> &'static str {
    match crate::everything::action() {
        Some(crate::everything::EvAction::Start) => tx(crate::Key::StartEverything),
        _ => tx(crate::Key::InstallEverything),
    }
}

fn ev_status_line() -> String {
    use crate::everything::{Presence, Shown};
    match crate::everything::shown() {
        Shown::Unknown => tx(crate::Key::Checking).to_string(),
        Shown::Ready(Presence::NotInstalled) => tx(crate::Key::NotInstalled).to_string(),
        Shown::Ready(Presence::InstalledStopped) => tx(crate::Key::InstalledButNotRunning).to_string(),
        Shown::Ready(Presence::Running { version }) => {
            let base = tx(crate::Key::InstalledAndRunning);
            match version {
                Some(v) => format!("{base} · {}", v.label()),
                None => base.to_string(),
            }
        }
    }
}

fn ev_activity_line() -> String {
    use crate::everything::Activity;
    match crate::everything::activity() {
        Activity::Idle | Activity::Checking => String::new(),
        Activity::Starting => tx(crate::Key::StartingEverything).to_string(),
        Activity::Installing => tx(crate::Key::InstallingEverything).to_string(),
        Activity::Winget(line) => line,
        Activity::Started => tx(crate::Key::EverythingIsRunning).to_string(),
        Activity::Installed => tx(crate::Key::EverythingWasInstalled).to_string(),
        Activity::StartFailed => tx(crate::Key::EverythingDidNotStart).to_string(),
        Activity::InstallFailed(code) => format!("{} ({code})", tx(crate::Key::InstallFailed)),
        Activity::OpenedPage => tx(crate::Key::OpenedDownloadPage).to_string(),
    }
}

/// Gear → View and Settings → Appearance share this switch. Off by default.
/// The tab strip moves at once: every window shows the active tab, then lays out again.
pub(crate) unsafe fn toggle_vertical_tabs() {
    app(|a| a.s.vertical_tabs ^= true);
    crate::save_session();
    crate::across_windows(|| {
        crate::show_active_tab();
        crate::relayout();
        crate::redraw_all();
    });
    redraw();
}

/// User turned "use as default folder app" on or off.
/// Settings and the gear menu both call this, so the registry write, the warning, and the settings redraw stay the same.
pub(crate) unsafe fn toggle_default_folder_app(owner: HWND) {
    let want = !crate::folderapp::shown_on();
    crate::folderapp::set_registered(want);
    if crate::folderapp::shown_on() != want {
        let q = tx(crate::Key::CouldNotChangeDefaultFolderApp);
        let _ = MessageBoxW(Some(owner), &HSTRING::from(q), w!("Maguro"), MB_ICONWARNING);
    }
    redraw();
}

fn flip(id: u8) {
    match id {
        TG_SINGLE => app(|a| a.s.single ^= true),
        TG_ONE => app(|a| a.s.one_window ^= true),
        TG_DBLUP => app(|a| a.s.dblup ^= true),
        TG_ARCHIVES => app(|a| a.s.open_archives ^= true),
        TG_HIDDEN => {
            unsafe { crate::toggle_hidden() };
            return;
        }
        TG_BAR => {
            app(|a| a.s.bar ^= true);
            unsafe {
                crate::save_session();
                // Every window shares the switch. Lay each one out, or a window that was not
                // current would keep the icons while its tabs already took that width.
                crate::across_windows(|| {
                    crate::relayout();
                    crate::redraw_all();
                });
                redraw();
            }
            return;
        }
        TG_VTABS => {
            unsafe { toggle_vertical_tabs() };
            return;
        }
        TG_DRIVES => {
            app(|a| a.s.drive_buttons ^= true);
            unsafe {
                crate::save_session();
                // Every window shares the switch. Lay each one out, or a window that was not
                // current would keep the letters while its tabs already took that width.
                crate::across_windows(|| {
                    crate::relayout();
                    crate::redraw_all();
                });
                redraw();
            }
            return;
        }
        TG_EXT => {
            let on = app(|a| {
                a.s.ext ^= true;
                a.s.ext
            });
            unsafe {
                crate::apply_ext(on);
                crate::save_session();
                redraw();
            }
            return;
        }
        TG_TREE => {
            unsafe { crate::toggle_tree() };
            return;
        }
        TG_SIDE_FAV | TG_SIDE_TREE => {
            let fav = id == TG_SIDE_FAV;
            let on = app(|a| if fav { a.s.show_fav() } else { a.s.show_tree() });
            unsafe { crate::set_side_half(fav, !on) };
            return;
        }
        TG_PREVIEW => {
            unsafe { crate::toggle_preview() };
            return;
        }
        TG_EDGE => app(|a| a.s.edge ^= true),
        TG_CONFIRM => app(|a| a.s.confirm ^= true),
        TG_FAST => app(|a| a.s.fast_copy ^= true),
        TG_DIALOG => {
            app(|a| a.s.dialog_jump ^= true);
            unsafe {
                crate::save_session();
                crate::dialogjump::sync();
                redraw();
            }
            return;
        }
        TG_CLIP => {
            app(|a| a.s.clip_hotkey ^= true);
            unsafe {
                crate::publish_shared();
                crate::save_session();
                crate::cliphot::apply(true);
                refresh();
            }
            return;
        }
        TG_AUTOSAVE => app(|a| a.s.autosave ^= true),
        TG_UPDATE => app(|a| a.s.update_check ^= true),
        TG_EV => {
            app(|a| a.s.use_everything ^= true);
            unsafe {
                crate::save_session();
                redraw();
            }
            return;
        }
        TG_SPACE => app(|a| a.s.space_preview ^= true),
        TG_WHEEL => app(|a| a.s.peek_wheel_nav ^= true),
        TG_FSIZE => {
            app(|a| a.s.folder_sizes ^= true);
            let (show, net) = app(|a| (a.s.folder_sizes, a.s.folder_sizes_network));
            if crate::set_opts(show, net) {
                let paths = app(|a| a.s.paths.clone());
                for (i, p) in paths.iter().enumerate() {
                    crate::pane_here(i, p, crate::classify_ui(p));
                }
            }
            if !show {
                crate::clear_pending();
            }
            app(|a| a.status_key.clear());
        }
        TG_FSIZE_NET => {
            app(|a| a.s.folder_sizes_network ^= true);
            let (show, net) = app(|a| (a.s.folder_sizes, a.s.folder_sizes_network));
            crate::set_opts(show, net);
            crate::clear_pending();
            app(|a| a.status_key.clear());
        }
        TG_REMEMBER => {
            app(|a| a.s.remember_views ^= true);
            let on = app(|a| a.s.remember_views);
            unsafe {
                // Other windows read the flag from the shared session. Arm or capture before they poll.
                crate::publish_shared();
                crate::across_windows(|| {
                    if on {
                        crate::arm_folder_watches();
                    } else {
                        // Each pane keeps the view on screen as its own, now that folders no longer override it.
                        let n = app(|a| a.s.panes());
                        for i in 0..n {
                            crate::save_view(i);
                        }
                    }
                });
                crate::save_session();
                redraw();
            }
            return;
        }
        TG_DOT => {
            app(|a| a.s.dot ^= true);
            unsafe {
                crate::save_session();
                crate::check_dirty();
                redraw();
            }
            return;
        }
        TG_CTX_LOG => {
            let on = app(|a| {
                a.s.ctx_timing ^= true;
                a.s.ctx_timing
            });
            crate::shell::ctxlog::set_enabled(on);
            crate::shell::openlog::set_enabled(on);
            crate::publish_shared();
        }
        // Saved only. The file list does not read this until a later phase.
        TG_NATIVE => app(|a| a.s.native_list ^= true),
        TG_FOLDER => {
            unsafe { toggle_default_folder_app(hwnd()) };
            return;
        }
        // Off hides the future star overlay. The marks in marks.json stay.
        TG_MARKS => {
            app(|a| a.s.show_mark_stars ^= true);
            crate::publish_shared();
            unsafe { crate::pane::marks_overlay::on_setting() };
        }
        _ => return,
    }
    unsafe {
        crate::save_session();
        crate::relayout();
        crate::redraw_all();
        redraw();
    }
}

/// Add default places that are missing, refresh both favourites surfaces, and save.
unsafe fn restore_default_favs(h: HWND) {
    let added = app(|a| crate::restore_default_favorites(&mut a.s));
    if added > 0 {
        crate::commit_favs();
    }
    let text = if added == 0 {
        tx(crate::Key::RestoreDefaultsNone).to_string()
    } else {
        tf(crate::Key::RestoreDefaultsAdded, &[("n", &added.to_string())])
    };
    let _ = MessageBoxW(Some(h), &HSTRING::from(text), w!("Maguro"), MB_OK | MB_ICONINFORMATION);
}

unsafe fn fav_page_menu(h: HWND, lp: LPARAM) {
    let mut pt = POINT { x: (lp.0 & 0xffff) as i16 as i32, y: ((lp.0 >> 16) & 0xffff) as i16 as i32 };
    if pt.x == -1 && pt.y == -1 {
        return;
    }
    let _ = ScreenToClient(h, &mut pt);
    let sn = snap();
    let mut rc = RECT::default();
    let _ = GetClientRect(h, &mut rc);
    let g = geo(rc, &sn);
    let row = g.items.iter().find_map(|it| match it {
        Item::FavRow { i, rect, .. } if *i != usize::MAX && inside(*rect, pt.x, pt.y) => Some(*i),
        _ => None,
    });
    let on_list = row.is_some()
        || g.items.iter().any(|it| match it {
            Item::FavHead(r) | Item::Table(r) if inside(*r, pt.x, pt.y) => true,
            _ => false,
        });
    if !on_list {
        return;
    }
    let leaf = row.and_then(fav_node).filter(|r| !r.group);
    let server = leaf.as_ref().is_some_and(|r| app(|a| crate::node_ref(&a.s.tree, &r.id).is_some_and(|n| n.server.is_some())));
    let Ok(menu) = CreatePopupMenu() else { return };
    let _ = AppendMenuW(menu, MF_STRING, 1, &HSTRING::from(tx(crate::Key::AddItem)));
    if leaf.is_some() && !server {
        let _ = AppendMenuW(menu, MF_STRING, 2, &HSTRING::from(tx(crate::Key::EditItem)));
    }
    let mut screen = pt;
    let _ = ClientToScreen(h, &mut screen);
    let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_TOPALIGN, screen.x, screen.y, None, h, None).0;
    let _ = DestroyMenu(menu);
    let parent = if let Some(row) = row.and_then(fav_node) {
        if row.group { row.id } else { row.id[..row.id.len().saturating_sub(1)].to_vec() }
    } else {
        Vec::new()
    };
    match cmd {
        1 => crate::open_item_dialog(h, &parent, None),
        2 => {
            if let Some(row) = leaf {
                crate::open_item_dialog(h, &[], Some(&row.id));
            }
        }
        _ => {}
    }
}

unsafe fn delete_fav(k: usize) {
    let Some(id) = fav_node(k).map(|r| r.id) else { return };
    let links = crate::servers_at(&id);
    let hosts = crate::fav_rdp_hosts(&id);
    app(|a| {
        a.s.ensure_fav_tree();
        crate::delete_at(&mut a.s.tree, &id);
        a.s.sync_favs();
        a.fav_hot = None;
    });
    crate::release_servers(links);
    crate::forget_hosts(&hosts);
    crate::commit_favs();
}

unsafe fn on_command(h: HWND, id: i32, code: u32) {
    if BUSY.with(|b| b.get()) {
        return;
    }
    if (code == EN_SETFOCUS || code == EN_KILLFOCUS) && matches!(id, S_SEARCH | S_KEYQ | S_WM) {
        let _ = InvalidateRect(Some(h), None, false);
        return;
    }
    if code == EN_CHANGE && id == S_SEARCH {
        let q = crate::text_of(ctl(h, S_SEARCH));
        let (anchor, page) = ST.with(|s| {
            let st = s.borrow();
            (st.anchor, st.page)
        });
        let (anchor, page) = commit_search(anchor, page, &q);
        ST.with(|s| {
            let mut st = s.borrow_mut();
            st.query = q;
            st.anchor = anchor;
            st.page = page;
            st.scroll = 0;
        });
        layout(h);
        let _ = InvalidateRect(Some(h), None, false);
        return;
    }
    if code == EN_CHANGE && id == S_WM {
        let path = crate::text_of(ctl(h, S_WM));
        app(|a| a.s.winmerge_path = path);
        crate::winmerge::forget_status();
        crate::save_session();
        let _ = InvalidateRect(Some(h), None, false);
        return;
    }
    if code == EN_CHANGE && id == S_KEYQ {
        let q = crate::text_of(ctl(h, S_KEYQ));
        ST.with(|s| {
            let mut st = s.borrow_mut();
            st.keyq = q;
            st.scroll = 0;
        });
        layout(h);
        let _ = InvalidateRect(Some(h), None, false);
        return;
    }
    if code == CBN_SELCHANGE && id == S_LANG {
        let sel = SendMessageW(ctl(h, S_LANG), 0x0147, None, None).0 as usize;
        let lang = crate::settings_languages().get(sel).map(|(l, _)| *l).unwrap_or(Lang::Auto);
        if app(|a| a.s.lang) != lang {
            crate::set_language(lang);
        }
        return;
    }
    if code == CBN_SELCHANGE {
        let sel = SendMessageW(ctl(h, id), 0x0147, None, None).0 as usize;
        if combo_pick(h, id, sel) {
            return;
        }
    }
    if code != 0 {
        return;
    }
    match id {
        S_CLOSE => close(),
        S_RESET => reset_keys(h),
        S_SESS => {
            let d = crate::sessions_dir();
            let _ = std::fs::create_dir_all(&d);
            let p = HSTRING::from(d.to_string_lossy().as_ref());
            ShellExecuteW(Some(h), w!("open"), &p, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
        }
        S_ACCENT => {
            crate::pick_accent();
            crate::save_session();
            redraw();
        }
        S_ADV_OPEN => {
            let d = crate::store::config_dir();
            let _ = std::fs::create_dir_all(&d);
            let p = HSTRING::from(d.to_string_lossy().as_ref());
            ShellExecuteW(Some(h), w!("open"), &p, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
        }
        S_ADV_EX => export_settings(h),
        S_ADV_IM => import_settings(h),
        S_ADV_RESET => reset_ini(h),
        S_FV_DEF => crate::set_default_folder_view(),
        S_FV_RESET => crate::reset_active_folder_view(),
        S_CTX_RESET => {
            app(|a| {
                let s = &mut a.s;
                crate::shell::ctxmenu::reset_menu(&mut s.ctx_off, &mut s.ctx_on);
                s.ctx_builtin_off.clear();
                s.ctx_maguro_off.clear();
                crate::shell::ctxpack::enable_all(&mut s.ctx_packaged_on);
            });
            crate::save_session();
            layout(h);
            let _ = InvalidateRect(Some(h), None, false);
        }
        S_CTX_REFRESH => {
            crate::shell::ctxmenu::invalidate();
            layout(h);
            let _ = InvalidateRect(Some(h), None, false);
        }
        S_FV_CLEAR => {
            let q = tx(crate::Key::ForgetSavedViewOfEveryFolderDefault);
            if confirm_box(h, q) {
                crate::clear_remembered_folder_views();
            }
        }
        S_EV => {
            if crate::everything::busy() {
                return;
            }
            match crate::everything::action() {
                Some(crate::everything::EvAction::Start) => crate::everything::start_async(),
                Some(crate::everything::EvAction::Install) => crate::everything::install_async(),
                None => {}
            }
        }
        S_UPDATE => {
            let owner = GetWindow(h, GW_OWNER).unwrap_or_default();
            let target = if owner.0.is_null() { h } else { owner };
            crate::check_now(target);
            sync_update_button(h);
        }
        S_UNINSTALL => crate::uninstall::from_settings(h),
        S_WM_BROWSE => {
            let cur = app(|a| a.s.winmerge_path.clone());
            let Some(path) = crate::winmerge::pick_exe(h, &cur) else { return };
            app(|a| a.s.winmerge_path = path.clone());
            crate::winmerge::forget_status();
            BUSY.with(|b| b.set(true));
            let _ = SetWindowTextW(ctl(h, S_WM), &HSTRING::from(&path));
            BUSY.with(|b| b.set(false));
            crate::save_session();
            let _ = InvalidateRect(Some(h), None, false);
        }
        S_FAV_RESTORE => restore_default_favs(h),
        id if (S_FAV0..S_REN0).contains(&id) => delete_fav((id - S_FAV0) as usize),
        id if (S_REN0..S_REN0 + FAV_MAX).contains(&id) => rename_fav(h, (id - S_REN0) as usize),
        _ => {}
    }
}

fn combo_pick(h: HWND, id: i32, sel: usize) -> bool {
    match id {
        S_THEME => {
            app(|a| a.s.theme = sel.min(2) as u8);
            unsafe {
                crate::apply_theme();
                crate::save_session();
            }
        }
        S_FACE => {
            let name = if sel == 0 { String::new() } else { unsafe { combo_lb_text(h, S_FACE, sel) } };
            if sel != 0 && name.is_empty() {
                return true;
            }
            let changed = app(|a| {
                if a.s.font_face == name {
                    false
                } else {
                    a.s.font_face = name;
                    true
                }
            });
            if changed {
                unsafe {
                    crate::publish_shared();
                    crate::apply_font_all();
                    crate::save_session();
                    refresh();
                }
            }
        }
        S_VIEW => {
            let sel = sel.min(crate::EXPLORER_VIEWS.len() - 1);
            let (mode, icon, ..) = crate::EXPLORER_VIEWS[sel];
            app(|a| {
                a.s.view_new = mode;
                a.s.view_icon = crate::stored_view_icon(mode, icon);
            });
            unsafe { crate::save_session(); }
        }
        S_DIR => {
            if sel == 2 {
                let path = unsafe { crate::pick_folder(h) };
                match path {
                    Some(p) => app(|a| {
                        a.s.start_new = 2;
                        a.s.start_path = p;
                    }),
                    None => {
                        unsafe { refresh() };
                        return true;
                    }
                }
            } else {
                app(|a| a.s.start_new = sel.min(1) as u8);
            }
            unsafe { crate::save_session() };
        }
        S_DEL => {
            app(|a| a.s.del = if sel == 1 { 1 } else { 0 });
            unsafe { crate::save_session() };
        }
        S_NEW => {
            if sel == 0 {
                app(|a| a.s.new_name.clear());
            } else {
                let cur = app(|a| if a.s.new_name.is_empty() { crate::default_new_name() } else { a.s.new_name.clone() });
                match unsafe { ask(h, tx(crate::Key::NewFileName), &cur) } {
                    Some(name) if !name.trim().is_empty() => app(|a| a.s.new_name = name),
                    _ => {
                        unsafe { refresh() };
                        return true;
                    }
                }
            }
            unsafe {
                crate::save_session();
                refresh();
            }
        }
        S_DROP => {
            app(|a| a.s.dropm = sel.min(2) as u8);
            unsafe { crate::save_session() };
        }
        S_LAYOUT => {
            app(|a| a.s.layout_new = sel.min(3) as u8);
            unsafe { crate::save_session() };
        }
        S_SIDE => {
            let fav_top = sel != 1;
            let changed = app(|a| {
                if a.s.fav_top == fav_top {
                    false
                } else {
                    a.s.fav_top = fav_top;
                    true
                }
            });
            if changed {
                unsafe {
                    crate::publish_shared();
                    crate::save_session();
                    crate::across_windows(|| {
                        crate::relayout();
                        crate::redraw_all();
                    });
                    redraw();
                }
            }
        }
        S_START => {
            if sel == 1 {
                match unsafe { crate::pick_session(h, crate::tr(crate::Key::SessionOpenOnStartup)) } {
                    Some(p) => app(|a| {
                        a.s.boot = 1;
                        a.s.boot_file = p.to_string_lossy().into_owned();
                    }),
                    None => {
                        unsafe { refresh() };
                        return true;
                    }
                }
            } else {
                app(|a| a.s.boot = if sel >= 2 { 2 } else { 0 });
            }
            unsafe { crate::save_session() };
        }
        _ => return false,
    }
    true
}

unsafe fn export_settings(h: HWND) {
    let Some(path) = crate::pick_settings(h, true) else { return };
    crate::save_session();
    let text = crate::store::current_text();
    if crate::store::write_atomic(std::path::Path::new(&path), text.as_bytes()).is_err() {
        let _ = MessageBoxW(Some(h), &HSTRING::from(tx(crate::Key::CouldNotExportSettingsFile)), w!("Maguro"), MB_ICONWARNING);
    }
}

unsafe fn import_settings(h: HWND) {
    let Some(path) = crate::pick_settings(h, false) else { return };
    let Ok(text) = std::fs::read_to_string(&path) else {
        let _ = MessageBoxW(Some(h), &HSTRING::from(tx(crate::Key::CouldNotReadThatFile)), w!("Maguro"), MB_ICONWARNING);
        return;
    };
    let q = tx(crate::Key::ReplaceCurrentSettingsWithThisFile);
    if !crate::ask_confirm(h, crate::Confirm::ok("Maguro", q)) {
        return;
    }
    if !crate::import_settings(&text) {
        let _ = MessageBoxW(Some(h), &HSTRING::from(tx(crate::Key::ThatFileIsNotValidSettingsJson)), w!("Maguro"), MB_ICONWARNING);
    }
}

unsafe fn reset_ini(h: HWND) {
    let q = tx(crate::Key::ResetEveryPreferenceItsDefaultLayoutFold);
    if !crate::ask_confirm(h, crate::Confirm::danger("Maguro", q).affirm_label(tx(crate::Key::Reset3))) {
        return;
    }
    crate::reset_prefs();
}

unsafe fn rename_fav(h: HWND, k: usize) {
    let Some(row) = fav_node(k) else { return };
    let Some(name) = ask(h, tx(crate::Key::Rename2), &row.name) else { return };
    let name = name.trim().to_string();
    if name.is_empty() {
        return;
    }
    let key = (row.name.clone(), row.path.clone(), row.group);
    let done = app(|a| {
        a.s.ensure_fav_tree();
        let Some(id) = crate::locate(&a.s.tree, &row.id, &key) else { return false };
        crate::rename_at(&mut a.s.tree, &id, &name);
        a.s.sync_favs();
        true
    });
    if done {
        crate::commit_favs();
    }
}

unsafe fn reset_keys(h: HWND) {
    let q = tx(crate::Key::ResetEveryShortcutItsDefault);
    if !crate::ask_confirm(h, crate::Confirm::danger("Maguro", q).affirm_label(tx(crate::Key::Reset3))) {
        return;
    }
    crate::keys::reset_all();
    crate::apply_hotkey(true);
    crate::save_session();
    crate::across_windows(|| crate::refresh_tab_list_tip());
    refresh();
}

unsafe fn reset_one(i: usize) {
    let Some(chord) = crate::keys::default_chord(i) else { return };
    if crate::keys::same(i, &chord) {
        return;
    }
    if let Some(other) = crate::keys::conflict(i, chord) {
        if !confirm_swap(&crate::keys::format_chord(&chord), &crate::keys::action(other)) {
            return;
        }
    }
    crate::keys::rebind(i, chord);
    crate::apply_hotkey(true);
    crate::save_session();
    crate::across_windows(|| crate::refresh_tab_list_tip());
    refresh();
}

/// Parent-painted hit that should repaint on enter or leave. Nav uses `St.hot`.
fn hover_tag(g: &Geo, x: i32, y: i32) -> i32 {
    for item in &g.items {
        match item {
            Item::CtxSeg { classic, win11 } => {
                if inside(*classic, x, y) {
                    return 1;
                }
                if inside(*win11, x, y) {
                    return 2;
                }
            }
            Item::KeyRow { i, change, reset, .. } if *i != usize::MAX => {
                if inside(*change, x, y) {
                    return 1000 + *i as i32;
                }
                if inside(*reset, x, y) {
                    return 2000 + *i as i32;
                }
            }
            Item::CtxRow { mark, rect, .. } if inside(*mark, x, y) => return 3000 + rect.top,
            Item::CtxSub { mark, rect, .. } if inside(*mark, x, y) => return 4000 + rect.top,
            _ => {}
        }
    }
    0
}

fn key_click(g: &Geo, x: i32, y: i32) -> Option<(usize, u8)> {
    for item in &g.items {
        if let Item::KeyRow { i, rect, change, reset } = item {
            if *i == usize::MAX || !inside(*rect, x, y) {
                continue;
            }
            if inside(*change, x, y) {
                return Some((*i, 1));
            }
            if inside(*reset, x, y) {
                return Some((*i, 2));
            }
            return Some((*i, 0));
        }
    }
    None
}

/// Start waiting for a chord and drop global hotkeys so the keys reach this window.
unsafe fn arm_capture(i: usize) {
    crate::keys::begin(i);
    crate::suspend_global_hotkeys();
}

pub(crate) unsafe fn confirm_swap(chord: &str, other: &str) -> bool {
    let q = tf(crate::Key::ShortcutSwap, &[("other", other), ("chord", chord)]);
    confirm_box(hwnd(), &q)
}

unsafe fn confirm_box(owner: HWND, q: &str) -> bool {
    crate::ask_confirm(owner, crate::Confirm::ok("Maguro", q))
}

unsafe fn on_click(h: HWND, x: i32, y: i32) {
    let sn = snap();
    let mut rc = RECT::default();
    let _ = GetClientRect(h, &mut rc);
    let g = geo(rc, &sn);
    if let Some((i, kind)) = key_click(&g, x, y) {
        if kind == 1 {
            arm_capture(i);
            let _ = InvalidateRect(Some(h), None, false);
            return;
        }
        if kind == 2 {
            reset_one(i);
            return;
        }
    }
    for i in 0..PAGE_N {
        if g.show[i] && inside(g.nav[i], x, y) {
            if i == CTX_PAGE {
                crate::shell::ctxmenu::invalidate();
            }
            ST.with(|s| {
                let mut st = s.borrow_mut();
                st.page = i;
                st.anchor = i;
                st.scroll = 0;
            });
            layout(h);
            let _ = InvalidateRect(Some(h), None, false);
            return;
        }
    }
    for item in &g.items {
        if let Item::FavRow { i, rect, rename, btn } = item {
            if *i != usize::MAX && inside(*rect, x, y) && !inside(*rename, x, y) && !inside(*btn, x, y) {
                if let Some(row) = fav_node(*i) {
                    ST.with(|s| s.borrow_mut().fav_drag = Some(row.id));
                    let _ = SetCapture(h);
                }
                return;
            }
        }
        if let Item::CtxSeg { classic, win11 } = item {
            let next = if inside(*classic, x, y) {
                Some(false)
            } else if inside(*win11, x, y) {
                Some(true)
            } else {
                None
            };
            if let Some(win) = next {
                let changed = app(|a| {
                    if a.s.ctx_win11_view == win {
                        false
                    } else {
                        a.s.ctx_win11_view = win;
                        true
                    }
                });
                if changed {
                    crate::save_session();
                    ST.with(|s| s.borrow_mut().scroll = 0);
                    layout(h);
                    let _ = InvalidateRect(Some(h), None, false);
                }
                return;
            }
        }
        if let Item::CtxRow { id, ids, scopes, rect, mark, kind, .. } = item {
            if inside(*rect, x, y) {
                if *kind == CTX_KIND_PACK {
                    let id = id.clone();
                    app(|a| crate::shell::ctxpack::toggle(&mut a.s.ctx_packaged_on, &id));
                    crate::save_session();
                    layout(h);
                    let _ = InvalidateRect(Some(h), None, false);
                    return;
                }
                if *kind == CTX_KIND_BUILTIN || *kind == CTX_KIND_MAGURO {
                    let id = id.clone();
                    let kind = *kind;
                    app(|a| {
                        let set = if kind == CTX_KIND_BUILTIN { &mut a.s.ctx_builtin_off } else { &mut a.s.ctx_maguro_off };
                        crate::shell::ctxmenu::toggle_member(set, &id);
                    });
                    crate::save_session();
                    layout(h);
                    let _ = InvalidateRect(Some(h), None, false);
                    return;
                }
                if inside(*mark, x, y) {
                    let ids = ids.clone();
                    let scopes = scopes.clone();
                    app(|a| {
                        let s = &mut a.s;
                        crate::shell::ctxmenu::toggle_ids_master(&mut s.ctx_off, &mut s.ctx_on, &ids, &scopes);
                    });
                    crate::save_session();
                } else {
                    let id = id.clone();
                    ST.with(|s| {
                        let mut st = s.borrow_mut();
                        if let Some(at) = st.ctx_open.iter().position(|x| x == &id) {
                            st.ctx_open.remove(at);
                        } else {
                            st.ctx_open.push(id);
                        }
                    });
                }
                layout(h);
                let _ = InvalidateRect(Some(h), None, false);
                return;
            }
        }
        if let Item::CtxSub { ids, scopes, bit, rect, .. } = item {
            if inside(*rect, x, y) {
                let ids = ids.clone();
                let scopes = scopes.clone();
                let bit = *bit;
                app(|a| {
                    let s = &mut a.s;
                    crate::shell::ctxmenu::toggle_ids_target(&mut s.ctx_off, &mut s.ctx_on, &ids, &scopes, bit);
                });
                crate::save_session();
                layout(h);
                let _ = InvalidateRect(Some(h), None, false);
                return;
            }
        }
        if let Item::Card(c) = item {
            if let Ctl::Toggle(id) = c.spec.ctl {
                if c.spec.live && inside(c.ctl, x, y) {
                    flip(id);
                    return;
                }
            }
            if c.spec.ctl == Ctl::Accent {
                let colors = crate::pal().accents;
                for (i, r) in c.sw.iter().enumerate() {
                    if inside(*r, x, y) {
                        if let Some((_, col)) = colors.get(i) {
                            crate::set_accent(*col);
                            crate::save_session();
                        }
                        return;
                    }
                }
            }
        }
    }
    if g.has_bar && inside(g.track, x, y) {
        if inside(g.thumb, x, y) {
            ST.with(|s| s.borrow_mut().drag = Some(y - g.thumb.top));
            let _ = SetCapture(h);
        } else {
            let page = (g.content.bottom - g.content.top).max(1);
            let dir = if y < g.thumb.top { -1 } else { 1 };
            let max = g.scroll_max;
            ST.with(|s| {
                let mut st = s.borrow_mut();
                st.scroll = (st.scroll + dir * page).clamp(0, max);
            });
            layout(h);
            redraw_scrolled(h);
        }
    }
}

/// Under the last favourites row, inside the table and the scrolling page.
/// That is the root-end gap and any empty page below a short list.
fn fav_settings_end(x: i32, y: i32, g: &Geo) -> bool {
    let Some((left, right, bottom)) = fav_tail(g) else { return false };
    x >= left && x < right && y >= bottom && y < g.content.bottom
}

extern "system" fn settings_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    crate::crash::catch_wnd(std::panic::AssertUnwindSafe(|| settings_proc_inner(h, msg, wp, lp)))
}
fn settings_proc_inner(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_CREATE => {
                let dpi = GetDpiForWindow(h) as i32;
                ST.with(|s| {
                    let mut st = s.borrow_mut();
                    *st = St::default();
                    st.hwnd = h;
                    st.dpi = dpi.max(96);
                });
                rebuild_fonts();
                build_children(h);
                crate::note_side(h);
                crate::everything::bind_settings(h.0 as isize);
                crate::everything::probe_async();
                crate::winmerge::forget_status();
                refresh();
                return LRESULT(0);
            }
            WM_SIZE => {
                layout(h);
                let _ = InvalidateRect(Some(h), None, false);
            }
            WM_DPICHANGED => {
                let dpi = (wp.0 & 0xffff) as i32;
                ST.with(|s| s.borrow_mut().dpi = dpi.max(96));
                let r = &*(lp.0 as *const RECT);
                let _ = SetWindowPos(h, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                refresh();
            }
            WM_GETMINMAXINFO => {
                let dpi = ST.with(|s| s.borrow().dpi.max(96));
                let m = &mut *(lp.0 as *mut MINMAXINFO);
                m.ptMinTrackSize.x = sc(dpi, 780);
                m.ptMinTrackSize.y = sc(dpi, 520);
                return LRESULT(0);
            }
            WM_PAINT => paint(h),
            // The class brush is null. Claiming the erase without filling leaves
            // COLOR_WINDOW, which is white, under the first dark frame.
            WM_ERASEBKGND => {
                let mut rc = RECT::default();
                let _ = GetClientRect(h, &mut rc);
                crate::paint_window(HDC(wp.0 as _), rc);
                return LRESULT(1);
            }
            WM_REVEAL => reveal(h),
            WM_DRAWITEM => {
                let d = &*(lp.0 as *const DRAWITEMSTRUCT);
                // BUTTON has CS_PARENTDC: its DC ignores the window region `move_clip`
                // sets, so clip the paint to that region here.
                let saved = SaveDC(d.hDC);
                let rgn = CreateRectRgn(0, 0, 0, 0);
                if GetWindowRgn(d.hwndItem, rgn) != GDI_REGION_TYPE(0) {
                    let _ = ExtSelectClipRgn(d.hDC, Some(rgn), RGN_AND);
                }
                let _ = DeleteObject(rgn.into());
                draw_btn(d);
                let _ = RestoreDC(d.hDC, saved);
                return LRESULT(1);
            }
            WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX | WM_CTLCOLORSTATIC => {
                let dc = HDC(wp.0 as _);
                let hw = HWND(lp.0 as _);
                let off = !IsWindowEnabled(hw).as_bool();
                if off {
                    let t = crate::ui_tokens();
                    return crate::color_field_ink(dc, crate::blend(t.field_bg, t.text, 0.55));
                }
                return crate::color_field_edit(dc);
            }
            WM_COMMAND => on_command(h, (wp.0 & 0xffff) as i32, ((wp.0 >> 16) & 0xffff) as u32),
            WM_CONTEXTMENU => fav_page_menu(h, lp),
            WM_LBUTTONDOWN => {
                hide_settings_tip(h);
                let x = (lp.0 & 0xffff) as i16 as i32;
                let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
                on_click(h, x, y);
            }
            WM_LBUTTONDBLCLK => {
                let x = (lp.0 & 0xffff) as i16 as i32;
                let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
                let sn = snap();
                let mut rc = RECT::default();
                let _ = GetClientRect(h, &mut rc);
                let g = geo(rc, &sn);
                if let Some((i, 0)) = key_click(&g, x, y) {
                    arm_capture(i);
                    let _ = InvalidateRect(Some(h), None, false);
                }
            }
            WM_MOUSEMOVE => {
                let x = (lp.0 & 0xffff) as i16 as i32;
                let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
                if let Some(from) = ST.with(|s| s.borrow().fav_drag.clone()) {
                    let sn = snap();
                    let mut rc = RECT::default();
                    let _ = GetClientRect(h, &mut rc);
                    let g = geo(rc, &sn);
                    let hit = g.items.iter().find_map(|it| match it {
                        Item::FavRow { i, rect, .. } if *i != usize::MAX && y >= rect.top && y < rect.bottom => Some((*i, *rect)),
                        _ => None,
                    });
                    if let Some((to_i, rect)) = hit {
                        let cleared = ST.with(|s| {
                            let mut st = s.borrow_mut();
                            let cleared = st.fav_end;
                            st.fav_end = false;
                            cleared
                        });
                        let moved = app(|a| {
                            a.s.ensure_fav_tree();
                            let target = crate::tree_rows(&a.s.tree).get(to_i).map(|r| (r.id.clone(), r.group));
                            let Some((tid, group)) = target else { return None };
                            if tid == from {
                                return None;
                            }
                            let zone = crate::drop_zone(group, y - rect.top, (rect.bottom - rect.top).max(1));
                            let new_id = crate::apply_drop(&mut a.s.tree, &from, &tid, zone)?;
                            if new_id == from {
                                return None;
                            }
                            a.s.sync_favs();
                            Some(new_id)
                        });
                        if let Some(new_id) = moved {
                            ST.with(|s| s.borrow_mut().fav_drag = Some(new_id));
                            layout(h);
                            let _ = InvalidateRect(Some(h), None, false);
                        } else if cleared {
                            let _ = InvalidateRect(Some(h), None, false);
                        }
                    } else if fav_settings_end(x, y, &g) {
                        let moved = app(|a| {
                            a.s.ensure_fav_tree();
                            let new_id = crate::move_dropped(&mut a.s.tree, &from, &crate::DropSpot::End)?;
                            if new_id == from {
                                return None;
                            }
                            a.s.sync_favs();
                            Some(new_id)
                        });
                        let paint = ST.with(|s| {
                            let mut st = s.borrow_mut();
                            let paint = !st.fav_end || moved.is_some();
                            st.fav_end = true;
                            if let Some(new_id) = moved.clone() {
                                st.fav_drag = Some(new_id);
                            }
                            paint
                        });
                        if moved.is_some() {
                            layout(h);
                        }
                        if paint {
                            let _ = InvalidateRect(Some(h), None, false);
                        }
                    } else {
                        let cleared = ST.with(|s| {
                            let mut st = s.borrow_mut();
                            let cleared = st.fav_end;
                            st.fav_end = false;
                            cleared
                        });
                        if cleared {
                            let _ = InvalidateRect(Some(h), None, false);
                        }
                    }
                    return LRESULT(0);
                }
                if let Some(off) = ST.with(|s| s.borrow().drag) {
                    let (track, thumb_h, max) = ST.with(|s| {
                        let st = s.borrow();
                        (st.track, st.thumb_h, st.scroll_max)
                    });
                    let span = (track.bottom - track.top - thumb_h).max(1);
                    let top = (y - off).clamp(track.top, track.bottom - thumb_h);
                    let scroll = if max == 0 { 0 } else { (top - track.top) * max / span };
                    ST.with(|s| s.borrow_mut().scroll = scroll.clamp(0, max));
                    layout(h);
                    redraw_scrolled(h);
                } else {
                    let sn = snap();
                    let mut rc = RECT::default();
                    let _ = GetClientRect(h, &mut rc);
                    let g = geo(rc, &sn);
                    let hot = (0..PAGE_N).find(|&i| g.show[i] && inside(g.nav[i], x, y));
                    let tag = hover_tag(&g, x, y);
                    let changed = ST.with(|s| {
                        let mut st = s.borrow_mut();
                        let changed = st.hot != hot || st.hover != tag;
                        st.hot = hot;
                        st.hover = tag;
                        st.cursor = Some((x, y));
                        changed
                    });
                    if changed {
                        let _ = InvalidateRect(Some(h), None, false);
                    }
                    let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
                    let _ = TrackMouseEvent(&mut t);
                    settings_tip_at(h, x, y);
                }
            }
            WM_LBUTTONUP => {
                let fav = ST.with(|s| {
                    let mut st = s.borrow_mut();
                    st.fav_end = false;
                    st.fav_drag.take()
                });
                if ST.with(|s| s.borrow().drag.is_some()) || fav.is_some() {
                    ST.with(|s| s.borrow_mut().drag = None);
                    let _ = ReleaseCapture();
                }
                if fav.is_some() {
                    crate::commit_favs();
                }
            }
            WM_CAPTURECHANGED => {
                // Capture taken away mid-drag (Alt+Tab, a popup): end the drag as a button-up would.
                // A normal button-up has already cleared both, so this does nothing then.
                let fav = ST.with(|s| {
                    let mut st = s.borrow_mut();
                    st.fav_end = false;
                    st.fav_drag.take()
                });
                ST.with(|s| s.borrow_mut().drag = None);
                if fav.is_some() {
                    crate::commit_favs();
                    let _ = InvalidateRect(Some(h), None, false);
                }
            }
            WM_MOUSEWHEEL => {
                let delta = ((wp.0 >> 16) as i16 as i32) / 120;
                if delta != 0 {
                    let dpi = ST.with(|s| s.borrow().dpi.max(96));
                    let (scroll, max) = ST.with(|s| {
                        let st = s.borrow();
                        (st.scroll, st.scroll_max)
                    });
                    let next = (scroll - delta * sc(dpi, 48)).clamp(0, max);
                    if next != scroll {
                        ST.with(|s| s.borrow_mut().scroll = next);
                        layout(h);
                        redraw_scrolled(h);
                    }
                }
            }
            WM_MOUSELEAVE => {
                hide_settings_tip(h);
                ST.with(|s| {
                    let mut st = s.borrow_mut();
                    st.hot = None;
                    st.hover = 0;
                    st.cursor = None;
                });
                let _ = InvalidateRect(Some(h), None, false);
            }
            crate::WM_EV => {
                layout(h);
                let _ = InvalidateRect(Some(h), None, false);
            }
            crate::WM_FAV_ICON => {
                crate::clear_icon_refresh();
                if ST.with(|s| s.borrow().page) == 4 {
                    let _ = InvalidateRect(Some(h), None, false);
                }
            }
            WM_CLOSE => {
                let _ = DestroyWindow(h);
            }
            WM_DESTROY => {
                drop_settings_tip(h);
                crate::drop_side(h);
                crate::everything::bind_settings(0);
                crate::keys::cancel();
                // Capture may have dropped Win+Shift+E. Put it back when the window goes away.
                crate::resume_global_hotkeys();
                // Shared faces belong to the app. Dropping the struct only releases the family list.
                ST.with(|s| *s.borrow_mut() = St::default());
            }
            _ => return DefWindowProcW(h, msg, wp, lp),
        }
        LRESULT(0)
    }
}

thread_local! {
    static ASK_EDIT: Cell<HWND> = Cell::new(HWND(std::ptr::null_mut()));
    static ASK_FONT: Cell<HFONT> = Cell::new(HFONT::default());
    static ASK_OUT: RefCell<Option<Option<String>>> = const { RefCell::new(None) };
    static ABOUT_DONE: Cell<bool> = const { Cell::new(false) };
}

/// Visible repo address. The link opens [`ABOUT_REPO_URL`].
pub(crate) const ABOUT_REPO_LABEL: &str = "github.com/Samek86/maguro";
/// Browser target for the About repo link.
pub(crate) const ABOUT_REPO_URL: &str = "https://github.com/Samek86/maguro";

pub(crate) struct AboutCopy {
    pub title: String,
    pub version: String,
    pub desc: String,
    pub license: String,
    /// Shown address, without a scheme. The SysLink opens [`ABOUT_REPO_URL`].
    pub repo: String,
    /// Short fork note with the upstream address. Plain text, not a link.
    pub fork: String,
}

/// `<A>` markup for the repo SysLink. The visible run is [`ABOUT_REPO_LABEL`].
pub(crate) fn about_link_markup() -> String {
    format!("<A HREF=\"{ABOUT_REPO_URL}\">{ABOUT_REPO_LABEL}</A>")
}

/// Body of the About window: product name, version, description, license, repo address, and a short fork line.
pub(crate) fn about_copy(version: &str, desc: &str, license: &str, fork: &str) -> AboutCopy {
    AboutCopy {
        title: "Maguro".into(),
        version: version.into(),
        desc: desc.into(),
        license: license.into(),
        repo: ABOUT_REPO_LABEL.into(),
        fork: fork.into(),
    }
}

pub(crate) fn about_body(c: &AboutCopy) -> String {
    format!("{}\n{}\n{}\n{}\n{}\n{}", c.title, c.version, c.desc, c.license, c.repo, c.fork)
}

/// Painted About logo. Light is group 3 and dark is group 2. Both embed `assets/Maguro.ico`,
/// the same mark as `assets/maguro-icon.svg`, and match the title bar.
pub(crate) fn about_icon_group(dark: bool) -> usize {
    crate::window_icon_group(dark)
}

pub(crate) struct AboutLay {
    pub icon: RECT,
    pub title: RECT,
    pub version: RECT,
    pub desc: RECT,
    pub license: RECT,
    pub repo: RECT,
    pub fork: RECT,
    pub ok: RECT,
}

const ABOUT_W_DIP: i32 = 440;
const ABOUT_ICON_DIP: i32 = 48;
const ABOUT_BTN_W_DIP: i32 = 88;
/// OK. Id 1, so Enter on the button still posts the command the loop already used.
const ABOUT_OK: i32 = 1;
/// Repo SysLink. Not a closing command.
const ABOUT_LINK: i32 = 2;
const ABOUT_LINK_SUB: usize = 7;

/// Client height for the stacked About body. Heights are already in pixels.
pub(crate) fn about_client_h(dpi: i32, desc_h: i32, lic_h: i32, repo_h: i32, fork_h: i32) -> i32 {
    let dpi = dpi.max(96);
    let m = sc(dpi, 16);
    sc(dpi, ABOUT_ICON_DIP)
        + desc_h
        + lic_h
        + repo_h
        + fork_h
        + sc(dpi, crate::BTN_H_FOOTER)
        + m * 2
        + sc(dpi, 16)
        + sc(dpi, 8)
        + sc(dpi, 4)
        + sc(dpi, 4)
        + sc(dpi, 16)
}

pub(crate) fn about_lay(client_w: i32, client_h: i32, dpi: i32, desc_h: i32, lic_h: i32, repo_h: i32, fork_h: i32) -> AboutLay {
    let dpi = dpi.max(96);
    let s = |v: i32| sc(dpi, v);
    let m = s(16);
    let cw = client_w.max(1);
    let ch = client_h.max(1);
    let icon_s = s(ABOUT_ICON_DIP);
    let icon = RECT { left: m, top: m, right: m + icon_s, bottom: m + icon_s };
    let text_l = icon.right + s(12);
    let text_r = (cw - m).max(text_l + 1);
    let title_h = s(22);
    let ver_h = s(18);
    let title = RECT { left: text_l, top: m, right: text_r, bottom: m + title_h };
    let version = RECT { left: text_l, top: title.bottom + s(4), right: text_r, bottom: title.bottom + s(4) + ver_h };
    let desc_top = icon.bottom + s(16);
    let desc = RECT { left: m, top: desc_top, right: text_r, bottom: desc_top + desc_h.max(1) };
    let lic_top = desc.bottom + s(8);
    let license = RECT { left: m, top: lic_top, right: text_r, bottom: lic_top + lic_h.max(1) };
    let repo_top = license.bottom + s(4);
    let repo = RECT { left: m, top: repo_top, right: text_r, bottom: repo_top + repo_h.max(1) };
    let fork_top = repo.bottom + s(4);
    let fork = RECT { left: m, top: fork_top, right: text_r, bottom: fork_top + fork_h.max(1) };
    let btn_h = s(crate::BTN_H_FOOTER);
    let btn_w = s(ABOUT_BTN_W_DIP).min((cw - 2 * m).max(1));
    let ok_top = fork.bottom + s(16);
    let ok = RECT { left: (cw - m - btn_w).max(0), top: ok_top, right: (cw - m).max(1), bottom: ok_top + btn_h };
    let _ = ch;
    AboutLay { icon, title, version, desc, license, repo, fork, ok }
}

fn about_version_label() -> String {
    let base = env!("CARGO_PKG_VERSION");
    let hash = env!("MAGURO_GIT_HASH");
    // Debug + portable builds only: makes a stale test exe obvious in About.
    let show = cfg!(debug_assertions) || crate::settings::store::exe_dir().join("portable.txt").is_file();
    if show && !hash.is_empty() {
        format!("{base} ({hash})")
    } else {
        base.into()
    }
}

fn live_about() -> AboutCopy {
    with_icon_credit(about_copy(
        &about_version_label(),
        tx(crate::Key::FastMultiPaneFileManagerForWindows),
        tx(crate::Key::MitLicense2026Efww),
        tx(crate::Key::MaguroIsForkOfEfwwGridsBy2),
    ))
}

/// Appends the IconMCP credit under the product licence. The window measures this text, so the row grows.
/// Reading the catalog here keeps the enumerable icon list in the shipping binary.
pub(crate) fn with_icon_credit(mut copy: AboutCopy) -> AboutCopy {
    let catalog = crate::ui::icon_catalog::icons();
    let gear = crate::ui::icon_catalog::icon_by_key("gear");
    if catalog.len() < 99 || gear.is_none_or(|e| e.name_ko.is_empty() || e.kind != crate::LineIcon::Gear) {
        return copy;
    }
    if !copy.license.contains(crate::ICON_CREDIT) {
        if !copy.license.is_empty() {
            copy.license.push('\n');
        }
        copy.license.push_str(crate::ICON_CREDIT);
    }
    copy
}

unsafe fn about_line_h(text: &str, width: i32, font: HFONT, dpi: i32) -> i32 {
    let min = sc(dpi.max(96), 18);
    if text.is_empty() || font.is_invalid() || width < 1 {
        return min;
    }
    let dc = GetDC(None);
    if dc.is_invalid() {
        return min;
    }
    let (_, h) = crate::wrap_text(dc, RECT { right: width, ..Default::default() }, text, font, 0, true);
    let _ = ReleaseDC(None, dc);
    h.max(min)
}

unsafe fn about_metrics(cw: i32, ch: i32, dpi: i32) -> AboutLay {
    let dpi = dpi.max(96);
    let font = ask_font();
    let inner = (cw - 2 * sc(dpi, 16)).max(1);
    let copy = live_about();
    let desc_h = about_line_h(&copy.desc, inner, font, dpi);
    let lic_h = about_line_h(&copy.license, inner, font, dpi);
    let repo_h = about_line_h(&copy.repo, inner, font, dpi);
    let fork_h = about_line_h(&copy.fork, inner, font, dpi);
    about_lay(cw, ch, dpi, desc_h, lic_h, repo_h, fork_h)
}

unsafe fn draw_about_btn(d: &DRAWITEMSTRUCT) {
    let parent = GetParent(d.hwndItem).unwrap_or(d.hwndItem);
    let dpi = GetDpiForWindow(parent).max(96) as i32;
    let font = ask_font();
    let visual = crate::visual_from_item(d.itemState.0, app(|a| a.hover) == d.hwndItem);
    crate::paint_button(d.hDC, d.rcItem, crate::ButtonKind::Primary, visual, &crate::text_of(d.hwndItem), font, dpi, crate::ui_tokens().bg, crate::FocusRing::Inside);
}

unsafe fn paint_about(h: HWND) {
    let dpi = GetDpiForWindow(h).max(96) as i32;
    let copy = live_about();
    crate::buffered_solid(h, |dc, rc| {
        let cw = rc.right - rc.left;
        let ch = rc.bottom - rc.top;
        crate::paint_window(dc, rc);
        let lay = about_metrics(cw, ch, dpi);
        let font = ask_font();
        let small = app(|a| a.small_font);
        let small = if small.is_invalid() { font } else { small };
        let bold = crate::bold_ui_font();
        let bold = if bold.is_invalid() { font } else { bold };
        let dark = crate::DARK_ON.load(Ordering::Relaxed);
        let t = crate::ui_tokens();
        crate::draw_app_icon(dc, lay.icon, about_icon_group(dark));
        crate::paint_label(dc, lay.title, &copy.title, bold);
        crate::paint_meta(dc, lay.version, &copy.version, small);
        crate::wrap_text(dc, lay.desc, &copy.desc, font, t.text, false);
        crate::wrap_text(dc, lay.license, &copy.license, small, t.sub, false);
        // The repo address is the SysLink child. Paint it only when that control is missing.
        let link = ctl(h, ABOUT_LINK);
        if link.0.is_null() || !IsWindow(Some(link)).as_bool() {
            crate::wrap_text(dc, lay.repo, &copy.repo, small, crate::about_link_ink(dark), false);
        }
        crate::wrap_text(dc, lay.fork, &copy.fork, small, t.sub, false);
    });
}

unsafe fn layout_about(h: HWND) {
    let dpi = GetDpiForWindow(h).max(96) as i32;
    let mut rc = RECT::default();
    let _ = GetClientRect(h, &mut rc);
    let lay = about_metrics(rc.right - rc.left, rc.bottom - rc.top, dpi);
    move_to(ctl(h, ABOUT_OK), lay.ok, true);
    move_to(ctl(h, ABOUT_LINK), lay.repo, true);
    let _ = InvalidateRect(Some(h), None, false);
}

/// Enter closes unless the repo link is focused, so the link can open the browser.
/// Escape always closes. Tab is left to the dialog manager.
fn about_key_closes(vk: u16, link_focused: bool) -> bool {
    vk == VK_ESCAPE.0 || (vk == VK_RETURN.0 && !link_focused)
}

fn ensure_link_class() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let icc = INITCOMMONCONTROLSEX { dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_LINK_CLASS };
        let _ = InitCommonControlsEx(&icc);
    });
}

unsafe fn about_meta_font() -> HFONT {
    let small = app(|a| a.small_font);
    if small.is_invalid() { ask_font() } else { small }
}

/// True when the pointer is on the anchor, not the empty part of the row.
unsafe fn link_anchor_hot(h: HWND) -> bool {
    let mut pt = POINT::default();
    if GetCursorPos(&mut pt).is_err() || !ScreenToClient(h, &mut pt).as_bool() {
        return false;
    }
    let mut info = LHITTESTINFO { pt, item: LITEM::default() };
    let hit = SendMessageW(h, LM_HITTEST, Some(WPARAM(0)), Some(LPARAM(&mut info as *mut LHITTESTINFO as isize)));
    hit.0 >= 0
}

unsafe extern "system" fn about_link_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    if msg == WM_SETCURSOR && link_anchor_hot(h) {
        let _ = SetCursor(LoadCursorW(None, IDC_HAND).ok());
        return LRESULT(1);
    }
    DefSubclassProc(h, msg, wp, lp)
}

unsafe fn open_about_repo() {
    let url = HSTRING::from(ABOUT_REPO_URL);
    let _ = ShellExecuteW(None, w!("open"), &url, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
}

/// Drop the theme colours so [`color_about_link`] supplies the ink on both themes.
unsafe fn prepare_about_link(link: HWND) {
    if link.0.is_null() {
        return;
    }
    let _ = SetWindowTheme(link, w!(""), w!(""));
    let mut item = LITEM {
        mask: LIF_ITEMINDEX | LIF_STATE,
        iLink: 0,
        state: LIST_ITEM_STATE_FLAGS(0),
        stateMask: LIS_DEFAULTCOLORS,
        ..Default::default()
    };
    let _ = SendMessageW(link, LM_SETITEM, Some(WPARAM(0)), Some(LPARAM(&mut item as *mut LITEM as isize)));
    let _ = SetWindowSubclass(link, Some(about_link_proc), ABOUT_LINK_SUB, 0);
}

unsafe fn create_about_link(parent: HWND, font: HFONT) -> HWND {
    ensure_link_class();
    let link = child_at(parent, WC_LINK, &about_link_markup(), WS_TABSTOP.0, ABOUT_LINK, font);
    prepare_about_link(link);
    link
}

unsafe extern "system" fn about_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    crate::crash::catch_wnd(std::panic::AssertUnwindSafe(|| unsafe { about_proc_inner(h, msg, wp, lp) }))
}

unsafe fn about_proc_inner(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint_about(h);
            return LRESULT(0);
        }
        WM_ERASEBKGND => {
            // Null class brush: fill here so the first frame is not blank/white (#292 parity).
            let mut rc = RECT::default();
            let _ = GetClientRect(h, &mut rc);
            crate::paint_window(HDC(wp.0 as _), rc);
            return LRESULT(1);
        }
        WM_DRAWITEM => {
            draw_about_btn(&*(lp.0 as *const DRAWITEMSTRUCT));
            return LRESULT(1);
        }
        WM_CTLCOLORSTATIC => {
            if HWND(lp.0 as _) == ctl(h, ABOUT_LINK) {
                return crate::color_about_link(HDC(wp.0 as _));
            }
        }
        WM_NOTIFY => {
            let hdr = &*(lp.0 as *const NMHDR);
            if hdr.idFrom == ABOUT_LINK as usize && (hdr.code == NM_CLICK || hdr.code == NM_RETURN) {
                open_about_repo();
                return LRESULT(0);
            }
        }
        WM_COMMAND => {
            let id = (wp.0 & 0xffff) as i32;
            if id == ABOUT_OK {
                let _ = DestroyWindow(h);
                return LRESULT(0);
            }
        }
        WM_CLOSE => {
            let _ = DestroyWindow(h);
            return LRESULT(0);
        }
        WM_DESTROY => {
            ABOUT_DONE.with(|d| d.set(true));
            return LRESULT(0);
        }
        WM_DPICHANGED => {
            let r = &*(lp.0 as *const RECT);
            let _ = SetWindowPos(h, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            let font = ask_font();
            if !font.is_invalid() {
                SendMessageW(ctl(h, ABOUT_OK), WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
            }
            let meta = about_meta_font();
            if !meta.is_invalid() {
                SendMessageW(ctl(h, ABOUT_LINK), WM_SETFONT, Some(WPARAM(meta.0 as usize)), Some(LPARAM(1)));
            }
            layout_about(h);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(h, msg, wp, lp)
}

fn ensure_about_class() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let Ok(m) = GetModuleHandleW(None) else { return };
        let hinst: HINSTANCE = m.into();
        let _ = RegisterClassW(&WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(about_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: LoadIconW(Some(hinst), PCWSTR(crate::ICON_GROUP_LIGHT as _)).unwrap_or_default(),
            lpszClassName: w!("MaguroAbout"),
            ..Default::default()
        });
    });
}

/// About Maguro. OK closes the window. The repo address opens in the browser. The fork line stays plain text.
pub(crate) unsafe fn show_about(owner: HWND) {
    ensure_about_class();
    ABOUT_DONE.with(|d| d.set(false));
    let dpi = GetDpiForWindow(owner).max(96) as i32;
    let client_w = sc(dpi, ABOUT_W_DIP);
    let font = ask_font();
    let copy = live_about();
    let inner = (client_w - 2 * sc(dpi, 16)).max(1);
    let desc_h = about_line_h(&copy.desc, inner, font, dpi);
    let lic_h = about_line_h(&copy.license, inner, font, dpi);
    let repo_h = about_line_h(&copy.repo, inner, font, dpi);
    let fork_h = about_line_h(&copy.fork, inner, font, dpi);
    let client_h = about_client_h(dpi, desc_h, lic_h, repo_h, fork_h);
    let mut r = RECT { left: 0, top: 0, right: client_w, bottom: client_h };
    let (ww, hh) = if AdjustWindowRectExForDpi(&mut r, ask_style(), false, WS_EX_DLGMODALFRAME, dpi as u32).is_ok() {
        ((r.right - r.left).max(client_w), (r.bottom - r.top).max(client_h))
    } else {
        (client_w, client_h + sc(dpi, 48))
    };
    let (x, y) = dialog_xy(owner, ww, hh);
    let title = {
        let base = tx(crate::Key::AboutMaguro);
        let hash = env!("MAGURO_GIT_HASH");
        let show = cfg!(debug_assertions) || crate::settings::store::exe_dir().join("portable.txt").is_file();
        if show && !hash.is_empty() {
            HSTRING::from(format!("{base} · {hash}"))
        } else {
            HSTRING::from(base)
        }
    };
    let h = CreateWindowExW(WS_EX_DLGMODALFRAME, w!("MaguroAbout"), &title, ask_style(), x, y, ww, hh, Some(owner), None, None, None).unwrap_or_default();
    if h.0.is_null() {
        return;
    }
    style_window(h);
    let _ = create_about_link(h, about_meta_font());
    let _ = child_at(h, w!("BUTTON"), tx(crate::Key::Ok), 0xB | 0x00010000, ABOUT_OK, font);
    layout_about(h);
    let _ = ShowWindow(h, SW_SHOW);
    crate::keys::set_modal(true);
    let _ = EnableWindow(owner, false);
    let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(ctl(h, ABOUT_OK)));
    let mut msg = MSG::default();
    while !ABOUT_DONE.with(|d| d.get()) {
        if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
            ABOUT_DONE.with(|d| d.set(true));
            PostQuitMessage(0);
            break;
        }
        let mine = msg.hwnd == h || IsChild(h, msg.hwnd).as_bool();
        if msg.message == WM_MOUSEMOVE {
            crate::set_hover(if crate::is_icon_button(msg.hwnd) { msg.hwnd } else { HWND::default() });
        } else if msg.message == WM_MOUSELEAVE && app(|a| a.hover) == msg.hwnd {
            crate::set_hover(HWND::default());
        }
        if msg.message == WM_KEYDOWN && mine {
            let vk = msg.wParam.0 as u16;
            if vk == VK_TAB.0 {
                // Tab between the link and OK. Enter stays with the key check below.
                if !IsDialogMessageW(h, &msg).as_bool() {
                    let cur = GetFocus();
                    let cur = if cur.0.is_null() { None } else { Some(cur) };
                    if let Ok(next) = GetNextDlgTabItem(h, cur, GetKeyState(VK_SHIFT.0 as i32) < 0) {
                        let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(next));
                    }
                }
                continue;
            } else if about_key_closes(vk, GetFocus() == ctl(h, ABOUT_LINK)) {
                let _ = SendMessageW(h, WM_COMMAND, Some(WPARAM(ABOUT_OK as usize)), Some(LPARAM(0)));
                continue;
            }
        }
        if crate::eat_for_capture(&msg, mine) {
            continue;
        }
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    crate::set_hover(HWND::default());
    crate::keys::set_modal(false);
    let _ = EnableWindow(owner, true);
    let _ = SetForegroundWindow(owner);
}

unsafe extern "system" fn ask_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    crate::crash::catch_wnd(std::panic::AssertUnwindSafe(|| unsafe { ask_proc_inner(h, msg, wp, lp) }))
}
unsafe fn ask_proc_inner(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint_ask(h);
            return LRESULT(0);
        }
        WM_ERASEBKGND => {
            // Null class brush: fill here so the first frame is not blank/white (#292 parity).
            let mut rc = RECT::default();
            let _ = GetClientRect(h, &mut rc);
            crate::paint_window(HDC(wp.0 as _), rc);
            return LRESULT(1);
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
            let dc = HDC(wp.0 as _);
            return crate::color_field_edit(dc);
        }
        WM_DRAWITEM => {
            draw_ask_btn(&*(lp.0 as *const DRAWITEMSTRUCT));
            return LRESULT(1);
        }
        WM_COMMAND => {
            let id = (wp.0 & 0xffff) as i32;
            let code = ((wp.0 >> 16) & 0xffff) as u32;
            if id == ASK_EDIT_ID && (code == EN_SETFOCUS || code == EN_KILLFOCUS) {
                let _ = InvalidateRect(Some(h), None, false);
                return LRESULT(0);
            }
            if id == ASK_OK {
                let text = crate::text_of(ASK_EDIT.with(|e| e.get()));
                ASK_OUT.with(|o| *o.borrow_mut() = Some(Some(text)));
                let _ = DestroyWindow(h);
                return LRESULT(0);
            }
            if id == ASK_CANCEL {
                ASK_OUT.with(|o| *o.borrow_mut() = Some(None));
                let _ = DestroyWindow(h);
                return LRESULT(0);
            }
        }
        WM_CLOSE => {
            ASK_OUT.with(|o| *o.borrow_mut() = Some(None));
            let _ = DestroyWindow(h);
            return LRESULT(0);
        }
        WM_DPICHANGED => {
            let dpi = ((wp.0 & 0xffff) as i32).max(96);
            let (ww, hh) = ask_outer(dpi);
            let r = &*(lp.0 as *const RECT);
            let _ = SetWindowPos(h, None, r.left, r.top, ww, hh, SWP_NOZORDER | SWP_NOACTIVATE);
            let _ = apply_ask_font(h, dpi);
            layout_ask(h);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(h, msg, wp, lp)
}

fn ask_font() -> HFONT {
    unsafe { crate::body_font() }
}

fn ask_style() -> WINDOW_STYLE {
    WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN
}

/// Mockup window (B) is 360px wide. The caption is the non-client strip of that same width.
const ASK_W_DIP: i32 = 360;
/// 12px label at the body line-height.
const ASK_LABEL_H_DIP: i32 = 16;
/// Space under the label. The mockup's label margin is 6px, between the 4 and 8 tokens.
const ASK_LABEL_GAP_DIP: i32 = 6;
const ASK_OK: i32 = 1;
const ASK_CANCEL: i32 = 2;
const ASK_EDIT_ID: i32 = 10;

/// Point the prompt at the shared UI face. The handle belongs to the app.
unsafe fn apply_ask_font(h: HWND, _dpi: i32) -> HFONT {
    let font = crate::body_font();
    ASK_FONT.with(|f| f.set(font));
    if !font.is_invalid() {
        for id in [ASK_OK, ASK_CANCEL, ASK_EDIT_ID] {
            let c = ctl(h, id);
            if !c.0.is_null() {
                SendMessageW(c, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
            }
        }
    }
    font
}

fn drop_ask_font() {
    ASK_FONT.with(|f| f.set(HFONT::default()));
}

fn ask_button_kind(id: i32) -> crate::ButtonKind {
    if id == ASK_OK { crate::ButtonKind::Primary } else { crate::ButtonKind::Secondary }
}

/// Label width plus the token pad, and at least the token minimum.
pub(super) fn ask_btn_w(text_px: i32, dpi: i32) -> i32 {
    let dpi = dpi.max(96);
    (text_px.max(0) + 2 * sc(dpi, crate::BTN_PAD_X)).max(sc(dpi, crate::BTN_MIN_W))
}

/// Drawn width of `label` in `font`, or `None` when that font cannot be selected.
/// `font` is already the dialog face for the current DPI. This does not call [`crate::body_font`].
pub(super) unsafe fn label_px(font: HFONT, label: &str) -> Option<i32> {
    if label.is_empty() || font.0.is_null() || font.is_invalid() {
        return None;
    }
    let dc = GetDC(None);
    if dc.0.is_null() || dc.is_invalid() {
        return None;
    }
    let px = text_w(dc, font, label);
    let _ = ReleaseDC(None, dc);
    if px <= 0 { None } else { Some(px) }
}

/// Settings text-button width. Same pad and minimum as [`ask_btn_w`].
/// An unusable font uses the coarse [`ink_w`] estimate with that same pad and minimum,
/// so layout tests stay stable when no window font exists.
pub(super) fn ctx_btn_w(font: HFONT, dpi: i32, label: &str) -> i32 {
    let dpi = dpi.max(96);
    let text_px = unsafe { label_px(font, label) }.unwrap_or_else(|| ink_w(label, dpi));
    ask_btn_w(text_px, dpi)
}

/// Client height: body pad, label, field, footer rule, footer buttons, body pad.
fn ask_client_h(dpi: i32) -> i32 {
    let dpi = dpi.max(96);
    let s = |v: i32| sc(dpi, v);
    s(crate::PAD_BODY_Y) + s(ASK_LABEL_H_DIP) + s(ASK_LABEL_GAP_DIP) + s(crate::FIELD_H)
        + s(crate::SPACE_12) + 1 + s(crate::SPACE_12) + s(crate::BTN_H_FOOTER) + s(crate::PAD_BODY_Y)
}

/// Outer size. Both axes include the dialog frame so the client stays `ASK_W_DIP` by `ask_client_h`.
fn ask_outer(dpi: i32) -> (i32, i32) {
    let dpi = dpi.max(96);
    let client_w = sc(dpi, ASK_W_DIP);
    let client_h = ask_client_h(dpi);
    let mut r = RECT { left: 0, top: 0, right: client_w, bottom: client_h };
    unsafe {
        if AdjustWindowRectExForDpi(&mut r, ask_style(), false, WS_EX_DLGMODALFRAME, dpi as u32).is_ok() {
            ((r.right - r.left).max(client_w), (r.bottom - r.top).max(client_h))
        } else {
            (client_w, client_h + sc(dpi, 48))
        }
    }
}

struct AskLay {
    label: RECT,
    field: RECT,
    edit: RECT,
    rule: RECT,
    ok: RECT,
    cancel: RECT,
}

/// Label, token field, footer rule, and right-aligned buttons. Content is top-aligned;
/// the caller sizes the client with [`ask_client_h`].
/// Cancel sits left of Save. `ok_w` and `cancel_w` are already in px; a pair that
/// cannot fit the content row is shrunk so the two still share `BTN_GAP`.
/// The edit slot is the field inset by 2 DIP. `place_edit` centres the line in that slot.
fn ask_lay(client_w: i32, dpi: i32, ok_w: i32, cancel_w: i32) -> AskLay {
    let dpi = dpi.max(96);
    let s = |v: i32| sc(dpi, v);
    let cw = client_w.max(1);
    let margin_x = s(crate::PAD_BODY_X);
    let left = margin_x.min(cw / 2);
    let right = (cw - margin_x).max(left + 1);
    let mut y = s(crate::PAD_BODY_Y);
    let label = RECT { left, top: y, right, bottom: y + s(ASK_LABEL_H_DIP) };
    y = label.bottom + s(ASK_LABEL_GAP_DIP);
    let field_h = s(crate::FIELD_H).max(1);
    let field = RECT { left, top: y, right, bottom: y + field_h };
    y = field.bottom + s(crate::SPACE_12);
    let rule = RECT { left, top: y, right, bottom: y + 1 };
    y = rule.bottom + s(crate::SPACE_12);
    let btn_h = s(crate::BTN_H_FOOTER);
    let gap = s(crate::BTN_GAP);
    let mut ok_w = ok_w.max(1);
    let mut cancel_w = cancel_w.max(1);
    let content = (right - left).max(1);
    if ok_w + cancel_w + gap > content {
        let room = (content - gap).max(2);
        let sum = ok_w + cancel_w;
        ok_w = (ok_w * room / sum).clamp(1, room - 1);
        cancel_w = room - ok_w;
    }
    let ok = RECT { left: right - ok_w, top: y, right, bottom: y + btn_h };
    let cancel_right = ok.left - gap;
    let cancel = RECT { left: cancel_right - cancel_w, top: y, right: cancel_right, bottom: y + btn_h };
    let edit = inset(field, s(FIELD_INSET_DIP).min(field_h / 2));
    AskLay { label, field, edit, rule, ok, cancel }
}

unsafe fn ask_button_widths(font: HFONT, dpi: i32) -> (i32, i32) {
    let dc = GetDC(None);
    if dc.is_invalid() {
        let w = sc(dpi, crate::BTN_MIN_W);
        return (w, w);
    }
    let ok = ask_btn_w(text_w(dc, font, tx(crate::Key::Save)), dpi);
    let cancel = ask_btn_w(text_w(dc, font, tx(crate::Key::Cancel)), dpi);
    let _ = ReleaseDC(None, dc);
    (ok, cancel)
}

unsafe fn paint_ask(h: HWND) {
    let dpi = GetDpiForWindow(h).max(96) as i32;
    let font = ASK_FONT.with(|f| f.get());
    let font = if font.is_invalid() { ask_font() } else { font };
    let focused = GetFocus() == ASK_EDIT.with(|e| e.get());
    crate::buffered_solid(h, |dc, rc| {
        crate::paint_window(dc, rc);
        let (ok_w, cancel_w) = ask_button_widths(font, dpi);
        let lay = ask_lay(rc.right - rc.left, dpi, ok_w, cancel_w);
        crate::paint_section_header(dc, lay.label, tx(crate::Key::Name), font);
        crate::paint_field(dc, lay.field, dpi, focused);
        crate::fill(dc, lay.rule, crate::ui_tokens().line);
    });
}

/// Place the borderless edit in the token field, and the footer buttons under the rule.
unsafe fn layout_ask(h: HWND) {
    let dpi = GetDpiForWindow(h).max(96) as i32;
    let mut rc = RECT::default();
    let _ = GetClientRect(h, &mut rc);
    let font = ASK_FONT.with(|f| f.get());
    let font = if font.is_invalid() { ask_font() } else { font };
    let (ok_w, cancel_w) = ask_button_widths(font, dpi);
    let lay = ask_lay(rc.right - rc.left, dpi, ok_w, cancel_w);
    let edit = ASK_EDIT.with(|e| e.get());
    let m = sc(dpi, crate::FIELD_PAD_X) as isize;
    SendMessageW(edit, 0x00D3, Some(WPARAM(3)), Some(LPARAM(m | (m << 16)))); // EM_SETMARGINS
    crate::place_edit(edit, lay.edit, true);
    move_to(ctl(h, ASK_OK), lay.ok, true);
    move_to(ctl(h, ASK_CANCEL), lay.cancel, true);
    let _ = InvalidateRect(Some(h), None, false);
}

/// Owner-draw footer button. Hover comes from the shared hover window, the same way the
/// session list does. Pressed wins, and the face is cerulean or secondary — never the theme accent.
unsafe fn draw_ask_btn(d: &DRAWITEMSTRUCT) {
    let dpi = GetDpiForWindow(d.hwndItem).max(96) as i32;
    let font = ASK_FONT.with(|f| f.get());
    let font = if font.is_invalid() {
        HFONT(SendMessageW(d.hwndItem, WM_GETFONT, None, None).0 as _)
    } else {
        font
    };
    let visual = crate::visual_from_item(d.itemState.0, app(|a| a.hover) == d.hwndItem);
    let kind = ask_button_kind(d.CtlID as i32);
    crate::paint_button(d.hDC, d.rcItem, kind, visual, &crate::text_of(d.hwndItem), font, dpi, crate::ui_tokens().bg, crate::FocusRing::Inside);
}

/// One-line prompt. None means cancel. The caret opens at the end of `initial`.
pub(crate) unsafe fn ask(owner: HWND, title: &str, initial: &str) -> Option<String> {
    ask_with(owner, title, initial)
}

/// Like [`ask`]. Kept for the file-rename caller. Open still places the caret at the end.
pub(crate) unsafe fn ask_stem(owner: HWND, title: &str, initial: &str) -> Option<String> {
    ask_with(owner, title, initial)
}

/// UTF-16 code units in `text`. `EM_SETSEL` counts those, not Unicode scalar values.
fn ask_utf16_len(text: &str) -> isize {
    text.encode_utf16().count() as isize
}

/// `EM_SETSEL` range on MaguroAsk open: caret at the end, nothing highlighted.
/// `(0, -1)` would select all. `(0, 0)` on a non-empty name would leave the caret at the start.
fn ask_open_sel(initial: &str) -> (isize, isize) {
    let len = ask_utf16_len(initial);
    (len, len)
}

/// One-line prompt. None means cancel. The caret opens at the UTF-16 end of `initial`.
unsafe fn ask_with(owner: HWND, title: &str, initial: &str) -> Option<String> {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let Ok(m) = GetModuleHandleW(None) else { return };
        let _ = RegisterClassW(&WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(ask_proc),
            hInstance: m.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("MaguroAsk"),
            ..Default::default()
        });
    });
    ASK_OUT.with(|o| *o.borrow_mut() = None);
    let dpi = GetDpiForWindow(owner).max(96) as i32;
    let (ww, hh) = ask_outer(dpi);
    let (x, y) = dialog_xy(owner, ww, hh);
    // Shown only after the dark caption attributes are set, or the first frame stays light.
    let h = CreateWindowExW(WS_EX_DLGMODALFRAME, w!("MaguroAsk"), &HSTRING::from(title), ask_style(), x, y, ww, hh, Some(owner), None, None, None).unwrap_or_default();
    if h.0.is_null() {
        return None;
    }
    style_window(h);
    // Mockup B is a square dialog, same as the other Maguro popups. About keeps style_window as it is.
    let square = DWMWCP_DONOTROUND;
    let _ = DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, &square as *const _ as _, 4);
    let font = apply_ask_font(h, dpi);
    let edit = child_at(h, w!("EDIT"), initial, 0x80 | 0x00010000, ASK_EDIT_ID, font);
    theme_ctl(edit);
    ASK_EDIT.with(|e| e.set(edit));
    // Mockup B: secondary 취소, then primary 저장, both on the right.
    let _ = child_at(h, w!("BUTTON"), tx(crate::Key::Save), 0xB | 0x00010000, ASK_OK, font);
    let _ = child_at(h, w!("BUTTON"), tx(crate::Key::Cancel), 0xB | 0x00010000, ASK_CANCEL, font);
    layout_ask(h);
    let _ = ShowWindow(h, SW_SHOW);
    // Opened right after TrackPopupMenu: paint frame + children now instead of waiting for hover.
    let _ = windows::Win32::Graphics::Gdi::RedrawWindow(Some(h), None, None, windows::Win32::Graphics::Gdi::RDW_INVALIDATE | windows::Win32::Graphics::Gdi::RDW_ERASE | windows::Win32::Graphics::Gdi::RDW_ALLCHILDREN | windows::Win32::Graphics::Gdi::RDW_UPDATENOW);
    crate::keys::set_modal(true);
    let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(owner, false);
    let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(edit));
    // ask() and ask_stem() both land here. Open always ends the caret; stem highlight is not used.
    // EM_SETSEL = 0xB1. A collapsed range (len, len) places the caret and selects nothing.
    let (sel_start, sel_end) = ask_open_sel(initial);
    let _ = SendMessageW(edit, 0xB1, Some(WPARAM(sel_start as usize)), Some(LPARAM(sel_end)));
    let mut msg = MSG::default();
    while ASK_OUT.with(|o| o.borrow().is_none()) {
        if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
            PostQuitMessage(0);
            break;
        }
        // No dialog manager: Enter and Esc never become IDOK / IDCANCEL on their own.
        let mine = msg.hwnd == h || IsChild(h, msg.hwnd).as_bool();
        if msg.message == WM_KEYDOWN && mine {
            let cmd: usize = if msg.wParam.0 == VK_RETURN.0 as usize {
                ASK_OK as usize
            } else if msg.wParam.0 == VK_ESCAPE.0 as usize {
                ASK_CANCEL as usize
            } else {
                0
            };
            if cmd != 0 {
                let _ = SendMessageW(h, WM_COMMAND, Some(WPARAM(cmd)), Some(LPARAM(0)));
                continue;
            }
        }
        if crate::eat_for_capture(&msg, mine) {
            continue;
        }
        // Owner-draw buttons have no hot state. Track the pointer the way the session list does.
        if msg.message == WM_MOUSEMOVE || msg.message == WM_MOUSELEAVE {
            let on = msg.message == WM_MOUSEMOVE
                && crate::is_icon_button(msg.hwnd)
                && GetParent(msg.hwnd).unwrap_or_default() == h;
            crate::set_hover(if on { msg.hwnd } else { HWND::default() });
        }
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    crate::set_hover(HWND::default());
    drop_ask_font();
    crate::keys::set_modal(false);
    let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(owner, true);
    let _ = SetForegroundWindow(owner);
    ASK_OUT.with(|o| o.borrow_mut().take().flatten())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn about_body_lists_the_repo_and_the_link_opens_the_https_url() {
        let copy = about_copy(
            "0.1.77",
            "Fast multi-pane file manager for Windows",
            "MIT License · © 2026 efww, Samek86",
            "Fork of github.com/efww/grids",
        );
        let body = about_body(&copy);
        assert_eq!(copy.title, "Maguro");
        assert_eq!(copy.repo, ABOUT_REPO_LABEL);
        assert_eq!(copy.repo, "github.com/Samek86/maguro");
        assert_eq!(copy.fork, "Fork of github.com/efww/grids");
        assert!(body.starts_with("Maguro\n0.1.77\n"));
        assert!(body.contains("Fast multi-pane file manager for Windows"));
        assert!(body.contains("MIT License · © 2026 efww, Samek86"));
        assert!(body.contains("github.com/Samek86/maguro"));
        assert!(body.contains("Fork of github.com/efww/grids"));
        // The visible lines stay a bare address. The browser opens the https URL.
        assert!(!body.contains("http"));
        assert!(!body.contains("https"));
        assert!(!body.contains('?'));
        assert_eq!(ABOUT_REPO_URL, "https://github.com/Samek86/maguro");
        let markup = about_link_markup();
        assert_eq!(markup, "<A HREF=\"https://github.com/Samek86/maguro\">github.com/Samek86/maguro</A>");
        assert!(!markup.contains("efww"));
        assert!(markup.contains(copy.repo.as_str()));
        assert_eq!(crate::ICON_GROUP_EXE, 1);
        assert_eq!(crate::ICON_GROUP_DARK, 2);
        assert_eq!(crate::ICON_GROUP_LIGHT, 3);
        assert!(crate::ICON_GROUP_DARK > crate::ICON_GROUP_EXE);
        assert!(crate::ICON_GROUP_LIGHT > crate::ICON_GROUP_EXE);
        assert_eq!(about_icon_group(false), crate::ICON_GROUP_LIGHT);
        assert_eq!(about_icon_group(true), crate::ICON_GROUP_DARK);
        assert_eq!(crate::window_icon_group(false), about_icon_group(false));
        assert_eq!(crate::window_icon_group(true), about_icon_group(true));
    }

    #[test]
    fn about_stack_puts_the_icon_credit_on_its_own_row() {
        let rows = about_stack("d".into(), "MIT License · © 2026 efww, Samek86\nLine icons redrawn", "r".into());
        assert_eq!(rows, vec!["d", "MIT License · © 2026 efww, Samek86", "Line icons redrawn", "r"]);
    }

    #[test]
    fn about_license_names_the_icon_pack() {
        let copy = with_icon_credit(about_copy(
            "0.3.0",
            "Fast multi-pane file manager for Windows",
            "MIT License · © 2026 efww, Samek86",
            "Fork of github.com/efww/grids",
        ));
        let body = about_body(&copy);
        assert!(body.contains(crate::ICON_CREDIT));
        assert!(body.contains("Copyright (c) 2026 UI8"));
        assert!(copy.license.ends_with(crate::ICON_CREDIT));
        assert!(!body.contains("http"));
        assert!(!body.contains('?'));
        let again = with_icon_credit(copy);
        assert_eq!(again.license.matches(crate::ICON_CREDIT).count(), 1);
    }

    #[test]
    fn about_paint_draws_the_icon_group() {
        let src = include_str!("win.rs");
        let start = src.find("fn paint_about(").expect("paint_about");
        let tail = &src[start..];
        let end = tail.find("\nunsafe fn layout_about").expect("layout_about follows paint_about");
        let paint = &tail[..end];
        assert!(!paint.contains(&["lock", "up"].concat()));
        assert!(paint.contains("draw_app_icon"));
        assert!(paint.contains("about_icon_group"));
    }

    #[test]
    fn about_layout_stacks_the_ok_button_under_the_text() {
        for dpi in [96, 144, 192] {
            let cw = sc(dpi, ABOUT_W_DIP);
            let desc_h = sc(dpi, 20);
            let lic_h = sc(dpi, 18);
            let repo_h = sc(dpi, 18);
            let fork_h = sc(dpi, 18);
            let ch = about_client_h(dpi, desc_h, lic_h, repo_h, fork_h);
            let lay = about_lay(cw, ch, dpi, desc_h, lic_h, repo_h, fork_h);
            let m = sc(dpi, 16);
            assert_eq!(lay.icon.left, m);
            assert_eq!(lay.icon.top, m);
            assert_eq!(lay.icon.right - lay.icon.left, sc(dpi, ABOUT_ICON_DIP));
            assert_eq!(lay.icon.bottom - lay.icon.top, sc(dpi, ABOUT_ICON_DIP));
            assert!(lay.title.left >= lay.icon.right);
            assert_eq!(lay.title.top, lay.icon.top);
            assert!(lay.version.top >= lay.title.bottom);
            assert!(lay.version.bottom <= lay.icon.bottom);
            assert_eq!(lay.desc.top, lay.icon.bottom + m);
            assert_eq!(lay.desc.bottom - lay.desc.top, desc_h);
            assert_eq!(lay.license.top, lay.desc.bottom + sc(dpi, 8));
            assert_eq!(lay.repo.top, lay.license.bottom + sc(dpi, 4));
            assert_eq!(lay.repo.bottom - lay.repo.top, repo_h);
            assert_eq!(lay.fork.top, lay.repo.bottom + sc(dpi, 4));
            assert_eq!(lay.fork.bottom - lay.fork.top, fork_h);
            assert_eq!(lay.ok.top, lay.fork.bottom + m);
            assert_eq!(lay.ok.right, cw - m);
            assert_eq!(ch - lay.ok.bottom, m);
            assert_eq!(lay.ok.bottom - lay.ok.top, sc(dpi, crate::BTN_H_FOOTER));
            assert_eq!(lay.ok.right - lay.ok.left, sc(dpi, ABOUT_BTN_W_DIP));
            assert!(lay.desc.left == m && lay.license.left == m && lay.repo.left == m && lay.fork.left == m);
            assert!(lay.ok.top >= lay.fork.bottom);
            assert!(lay.repo.right > lay.repo.left && lay.repo.bottom > lay.repo.top);
            assert!(lay.repo.bottom <= lay.ok.top);
            assert!(!rects_overlap(lay.repo, lay.ok));
            assert!(!rects_overlap(lay.fork, lay.ok));
        }
    }

    fn rects_overlap(a: RECT, b: RECT) -> bool {
        a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
    }

    fn contrast(a: u32, b: u32) -> f32 {
        let chan = |c: u32| {
            let f = c as f32 / 255.0;
            if f <= 0.04045 { f / 12.92 } else { ((f + 0.055) / 1.055).powf(2.4) }
        };
        let rel = |rgb: u32| 0.2126 * chan(rgb >> 16) + 0.7152 * chan(rgb >> 8 & 0xFF) + 0.0722 * chan(rgb & 0xFF);
        let (x, y) = (rel(a), rel(b));
        let (hi, lo) = if x > y { (x, y) } else { (y, x) };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn about_repo_row_is_the_link_slot_and_stays_clear_of_ok() {
        for dpi in [96, 120, 144, 192] {
            let cw = sc(dpi, ABOUT_W_DIP);
            let desc_h = sc(dpi, 36);
            let lic_h = sc(dpi, 18);
            let repo_h = sc(dpi, 18);
            let fork_h = sc(dpi, 32);
            let ch = about_client_h(dpi, desc_h, lic_h, repo_h, fork_h);
            let lay = about_lay(cw, ch, dpi, desc_h, lic_h, repo_h, fork_h);
            let link = lay.repo;
            assert!(link.right - link.left > sc(dpi, 120), "the address has a row of its own");
            assert_eq!(link.bottom - link.top, repo_h);
            assert_eq!(link.left, sc(dpi, 16));
            assert!(link.bottom <= lay.fork.top);
            assert!(lay.ok.top >= lay.fork.bottom);
            assert!(lay.ok.top - link.bottom >= sc(dpi, 16));
            assert!(!rects_overlap(link, lay.ok));
            assert!(lay.ok.bottom <= ch);
        }
    }

    #[test]
    fn about_enter_on_the_link_stays_open_and_escape_still_closes() {
        assert!(about_key_closes(VK_RETURN.0, false));
        assert!(!about_key_closes(VK_RETURN.0, true));
        assert!(about_key_closes(VK_ESCAPE.0, false));
        assert!(about_key_closes(VK_ESCAPE.0, true));
        assert!(!about_key_closes(VK_TAB.0, false));
        assert!(!about_key_closes(VK_TAB.0, true));
    }

    #[test]
    fn about_link_ink_stays_off_the_ground_in_both_themes() {
        let light = crate::about_link_ink(false);
        let dark = crate::about_link_ink(true);
        assert_eq!(light, crate::ACCENT);
        assert_eq!(dark, crate::ACCENT_HOVER_DARK);
        assert_eq!(
            crate::button_colors(crate::ButtonKind::Link, crate::ButtonState::Normal, false, crate::BG_LIGHT).ink,
            light
        );
        assert_ne!(light, crate::BG_LIGHT);
        assert_ne!(light, crate::SUB_LIGHT);
        assert_ne!(dark, crate::BG_DARK);
        assert_ne!(dark, crate::SUB_DARK);
        assert!(contrast(dark, crate::BG_DARK) >= 4.5, "dark link {:#08X}", dark);
        assert!(contrast(light, crate::BG_LIGHT) > 2.0, "light link {:#08X}", light);
        let lum = |c: u32| 0.2126 * (c >> 16 & 0xFF) as f32 + 0.7152 * (c >> 8 & 0xFF) as f32 + 0.0722 * (c & 0xFF) as f32;
        assert!(lum(dark) > lum(light));
    }

    #[test]
    fn about_link_uses_the_hand_over_the_anchor() {
        let src = include_str!("win.rs");
        let start = src.find("fn link_anchor_hot(").expect("link_anchor_hot");
        let tail = &src[start..];
        let end = tail.find("\nunsafe fn open_about_repo").expect("open_about_repo follows");
        let proc = &tail[..end];
        assert!(proc.contains("IDC_HAND"));
        assert!(proc.contains("LM_HITTEST"));
        assert!(proc.contains("WM_SETCURSOR"));
    }
    

    fn span(line: &[i32], gap: i32) -> i32 {
        if line.is_empty() {
            0
        } else {
            line.iter().sum::<i32>() + gap * (line.len() as i32 - 1)
        }
    }

    fn column_w(client: i32, bar: bool) -> i32 {
        let nav = sc(96, 220);
        let pad = sc(96, 28);
        let right_pad = if bar { sc(96, 18) } else { 0 };
        let row = RECT { left: nav + pad, top: 0, right: client - pad - right_pad, bottom: 0 };
        chord_box(row, 96).1
    }

    #[test]
    fn shortcut_chords_wrap_inside_the_cell() {
        let gap = chord_gap(96);
        // Four Alt+Shift arrow chips, about 110px each in Consolas 12.
        let arrows = [110, 110, 110, 110];
        for (client, bar) in [(1000, false), (1000, true), (780, true)] {
            let max_w = column_w(client, bar);
            let lines = pack_chords(&arrows, max_w, gap);
            assert!(lines.len() >= 2, "client {client} bar {bar} max {max_w} stayed one line");
            assert_eq!(lines.iter().map(|l| l.len()).sum::<usize>(), 4);
            for line in &lines {
                assert!(span(line, gap) <= max_w, "line {line:?} exceeds {max_w}");
            }
            assert!(key_row_h_from_lines(lines.len() as i32, 96) > sc(96, 40));
        }
        // A chord wider than the cell is clamped to the cell.
        assert_eq!(pack_chords(&[900], 200, gap), vec![vec![200]]);
        // Short chords stay on one line and keep the 40px row.
        assert_eq!(pack_chords(&[70, 60, 40], column_w(1000, false), gap).len(), 1);
        assert_eq!(key_row_h_from_lines(1, 96), sc(96, 40));
        assert!(key_row_h_from_lines(2, 96) > key_row_h_from_lines(1, 96));
    }

    #[test]
    fn ask_prompt_matches_the_name_field_mockup() {
        assert_eq!(crate::BG_LIGHT, 0xF3F1EC);
        assert_eq!(crate::BG_DARK, 0x1C1D20);
        assert_eq!(crate::FIELD_LIGHT, 0xFFFFFF);
        assert_eq!(crate::FIELD_DARK, 0x1A1B1E);
        assert_eq!(crate::ACCENT, 0x0A9BD6);
        assert_ne!(crate::ACCENT, 0x2EC4A6);
        let ground = crate::BG_LIGHT;
        let rest = crate::button_colors(ask_button_kind(ASK_OK), crate::ButtonState::Normal, false, ground);
        let hot = crate::button_colors(ask_button_kind(ASK_OK), crate::ButtonState::Hover, false, ground);
        let down = crate::button_colors(ask_button_kind(ASK_OK), crate::ButtonState::Pressed, false, ground);
        assert_eq!(ask_button_kind(ASK_OK), crate::ButtonKind::Primary);
        assert_eq!(ask_button_kind(ASK_CANCEL), crate::ButtonKind::Secondary);
        assert_eq!(rest.fill, Some(crate::ACCENT));
        assert_eq!(rest.ink, 0xFFFFFF);
        assert_eq!(hot.fill, Some(crate::ACCENT_HOVER_LIGHT));
        assert_eq!(down.fill, Some(crate::ACCENT_PRESSED));
        assert_ne!(hot.fill, down.fill);
        let sec = crate::button_colors(ask_button_kind(ASK_CANCEL), crate::ButtonState::Normal, false, ground);
        assert_eq!(sec.fill, Some(crate::CARD_LIGHT));
        assert_eq!(sec.ink, crate::TEXT_LIGHT);
        let dark_ground = crate::BG_DARK;
        let dark_hot = crate::button_colors(ask_button_kind(ASK_OK), crate::ButtonState::Hover, true, dark_ground);
        let dark_down = crate::button_colors(ask_button_kind(ASK_OK), crate::ButtonState::Pressed, true, dark_ground);
        assert_eq!(dark_hot.fill, Some(crate::ACCENT_HOVER_DARK));
        assert_eq!(dark_down.fill, Some(crate::ACCENT_PRESSED));
        assert_ne!(dark_hot.fill, Some(crate::ACCENT));
        let dark_sec = crate::button_colors(ask_button_kind(ASK_CANCEL), crate::ButtonState::Normal, true, dark_ground);
        assert_eq!(dark_sec.fill, Some(crate::CARD_DARK));
        assert_eq!(dark_sec.ink, crate::TEXT_DARK);
        for c in [rest.fill, hot.fill, down.fill, dark_hot.fill, dark_down.fill].into_iter().flatten() {
            assert_ne!(c, 0x2EC4A6);
        }
        assert_eq!(ask_btn_w(10, 96), sc(96, crate::BTN_MIN_W));
        assert_eq!(ask_btn_w(80, 96), 80 + 2 * sc(96, crate::BTN_PAD_X));
        for dpi in [96, 120, 144, 192] {
            let cw = sc(dpi, ASK_W_DIP);
            let ch = ask_client_h(dpi);
            let ok_w = sc(dpi, 80);
            let cancel_w = sc(dpi, 96);
            let lay = ask_lay(cw, dpi, ok_w, cancel_w);
            let mx = sc(dpi, crate::PAD_BODY_X);
            let my = sc(dpi, crate::PAD_BODY_Y);
            let inset_d = sc(dpi, FIELD_INSET_DIP);
            assert_eq!(lay.label.top, my);
            assert_eq!(lay.label.left, mx);
            assert_eq!(cw - lay.field.right, mx);
            assert_eq!(lay.label.bottom - lay.label.top, sc(dpi, ASK_LABEL_H_DIP));
            assert_eq!(lay.field.top - lay.label.bottom, sc(dpi, ASK_LABEL_GAP_DIP));
            assert_eq!(lay.field.bottom - lay.field.top, sc(dpi, crate::FIELD_H));
            assert_eq!(lay.field.left, mx);
            assert_eq!(lay.edit.top, lay.field.top + inset_d);
            assert_eq!(lay.edit.bottom, lay.field.bottom - inset_d);
            assert_eq!((lay.edit.left, lay.edit.right), (lay.field.left + inset_d, lay.field.right - inset_d));
            assert_eq!(lay.rule.top, lay.field.bottom + sc(dpi, crate::SPACE_12));
            assert_eq!(lay.rule.bottom - lay.rule.top, 1);
            assert_eq!(lay.rule.left, mx);
            assert_eq!(lay.ok.top, lay.rule.bottom + sc(dpi, crate::SPACE_12));
            assert_eq!(lay.ok.bottom - lay.ok.top, sc(dpi, crate::BTN_H_FOOTER));
            assert_eq!(lay.cancel.bottom - lay.cancel.top, sc(dpi, crate::BTN_H_FOOTER));
            assert_eq!(lay.cancel.top, lay.ok.top);
            assert_eq!(lay.ok.right, lay.field.right);
            assert_eq!(lay.ok.right - lay.ok.left, ok_w);
            assert_eq!(lay.cancel.right - lay.cancel.left, cancel_w);
            assert_eq!(lay.ok.left - lay.cancel.right, sc(dpi, crate::BTN_GAP));
            assert_eq!(ch - lay.ok.bottom, my);
            assert!(lay.cancel.left >= mx);
            assert!(lay.ok.top >= lay.field.bottom);
            for px in [15, 16, 19] {
                let line = (px * dpi / 96).max(1);
                let text = crate::centered_edit_rect(lay.edit, line);
                let slot_h = lay.edit.bottom - lay.edit.top;
                let used = line.min(slot_h);
                assert_eq!(text.bottom - text.top, used);
                assert_eq!(text.top, lay.edit.top + (slot_h - used) / 2);
                assert!(text.top >= lay.field.top && text.bottom <= lay.field.bottom);
                assert!(text.bottom - text.top < lay.field.bottom - lay.field.top);
            }
        }
        // A pair wider than the row still shares the gap and stays inside the pads.
        let narrow = ask_lay(sc(96, 160), 96, 200, 200);
        let mx = sc(96, crate::PAD_BODY_X);
        assert!(narrow.cancel.left >= mx);
        assert_eq!(narrow.ok.right, sc(96, 160) - mx);
        assert_eq!(narrow.ok.left - narrow.cancel.right, sc(96, crate::BTN_GAP));
        assert!(narrow.ok.right > narrow.cancel.right);
    }

    fn point_in_capsule(x: f32, y: f32, w: f32, h: f32) -> bool {
        let rad = h / 2.0;
        if y < 0.0 || y > h {
            return false;
        }
        if x >= rad && x <= w - rad {
            return true;
        }
        let cx = if x < rad { rad } else { w - rad };
        let (dx, dy) = (x - cx, y - rad);
        dx * dx + dy * dy <= rad * rad + 0.01
    }

    #[test]
    fn toggle_knob_stays_inside_the_capsule_at_96_120_144() {
        for dpi in [96, 120, 144] {
            let w = sc(dpi, 40);
            let h = sc(dpi, 20);
            let r = RECT { left: 0, top: 0, right: w, bottom: h };
            for on in [false, true] {
                let k = crate::toggle_knob_rect(r, on, dpi);
                assert_eq!(k.right - k.left, sc(dpi, 12));
                assert_eq!(k.bottom - k.top, sc(dpi, 12));
                assert!(k.left >= r.left && k.right <= r.right && k.top >= r.top && k.bottom <= r.bottom);
                for (x, y) in [(k.left, k.top), (k.right - 1, k.top), (k.left, k.bottom - 1), (k.right - 1, k.bottom - 1)] {
                    assert!(point_in_capsule(x as f32 + 0.5, y as f32 + 0.5, w as f32, h as f32), "dpi {dpi} on {on} at {x},{y}");
                }
            }
            // The blit pad stays on the card (16 DIP) and inside the segment gap (8 DIP).
            assert!(crate::AA_PAD < sc(dpi, 16));
            assert!(crate::AA_PAD * 2 < sc(dpi, 8));
        }
    }

    #[test]
    fn box_down_keeps_a_flat_fill_and_blends_an_edge() {
        let scale = 3usize;
        let (sw, sh) = (6usize, 3usize);
        let mut src = vec![0u8; sw * sh * 4];
        for y in 0..sh {
            for x in 0..sw {
                let i = (y * sw + x) * 4;
                if x < 3 {
                    src[i + 2] = 255;
                } else {
                    src[i] = 255;
                }
                src[i + 3] = 255;
            }
        }
        let mut dst = vec![0u8; 8];
        crate::box_down(&src, sw, &mut dst, 2, 1, scale);
        assert_eq!(&dst[0..4], &[0, 0, 255, 255]);
        assert_eq!(&dst[4..8], &[255, 0, 0, 255]);
        for y in 0..sh {
            let i = (y * sw + 3) * 4;
            src[i] = 0;
            src[i + 2] = 255;
        }
        crate::box_down(&src, sw, &mut dst, 2, 1, scale);
        assert_eq!(dst[4], (255u32 * 6 / 9) as u8);
        assert_eq!(dst[5], 0);
        assert_eq!(dst[6], (255u32 * 3 / 9) as u8);
        assert_eq!(dst[7], 255);
    }

    #[test]
    fn ask_open_sel_is_the_utf16_end_not_select_all_or_the_start() {
        // Empty text has nowhere else to put the caret.
        assert_eq!(ask_utf16_len(""), 0);
        assert_eq!(ask_open_sel(""), (0, 0));

        let name = "report.pdf";
        let len = ask_utf16_len(name);
        assert_eq!(len, 10);
        let sel = ask_open_sel(name);
        assert_eq!(sel, (len, len));
        assert_ne!(sel, (0, -1)); // select-all
        assert_ne!(sel, (0, 0)); // caret at the start

        // Hangul: one UTF-16 unit per scalar.
        assert_eq!(ask_open_sel("즐겨찾기"), (4, 4));

        // Emoji is a surrogate pair. EM_SETSEL counts UTF-16 units, not chars.
        let marked = "a😀b";
        assert_eq!(marked.chars().count(), 3);
        assert_eq!(ask_utf16_len(marked), 4);
        assert_eq!(ask_open_sel(marked), (4, 4));

        // File rename used to highlight the stem. Open is still a caret at the end.
        let file = "notes.tar.gz";
        let file_len = ask_utf16_len(file);
        assert_eq!(ask_open_sel(file), (file_len, file_len));
        assert_ne!(ask_open_sel(file).0, 0);
    }

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT { left, top, right, bottom }
    }

    /// The old placement: the center of the owner, with no clamp.
    fn owner_center(owner: RECT, ww: i32, hh: i32) -> (i32, i32) {
        (owner.left + (owner.right - owner.left - ww) / 2, owner.top + (owner.bottom - owner.top - hh) / 2)
    }

    fn fits(x: i32, y: i32, ww: i32, hh: i32, area: RECT) -> bool {
        x as i64 >= area.left as i64
            && y as i64 >= area.top as i64
            && x as i64 + ww as i64 <= area.right as i64
            && y as i64 + hh as i64 <= area.bottom as i64
    }

    #[test]
    fn clamp_dialog_pulls_a_narrow_left_panel_inside_the_root() {
        // Favorites rename: owner is a thin left strip, dialog is 360 DIP wide.
        let owner = rect(0, 0, 200, 1080);
        let root = rect(0, 0, 1920, 1080);
        let work = root;
        let (ww, hh) = (360, 200);
        let (x0, y0) = owner_center(owner, ww, hh);
        assert!(x0 < 0, "unclamped center is the bug, x={x0}");
        let (x, y) = clamp_dialog_xy(ww, hh, x0, y0, root, work);
        assert!(fits(x, y, ww, hh, root));
        assert!(fits(x, y, ww, hh, work));
        assert_eq!(x, root.left);
        assert_eq!(y, y0);
    }

    #[test]
    fn clamp_dialog_keeps_a_center_that_already_fits() {
        let owner = rect(100, 80, 1400, 900);
        let root = owner;
        let work = rect(0, 0, 1920, 1040);
        let (ww, hh) = (360, 200);
        let (x0, y0) = owner_center(owner, ww, hh);
        assert!(fits(x0, y0, ww, hh, root));
        assert!(fits(x0, y0, ww, hh, work));
        assert_eq!(clamp_dialog_xy(ww, hh, x0, y0, root, work), (x0, y0));
    }

    #[test]
    fn clamp_dialog_pins_an_oversized_dialog_to_the_top_left() {
        let root = rect(40, 50, 200, 180);
        let work = rect(0, 0, 1920, 1080);
        let (ww, hh) = (360, 200);
        // Larger than the app window, still inside the work area at the window's corner.
        assert_eq!(clamp_dialog_xy(ww, hh, 80, 90, root, work), (root.left, root.top));
        // Larger than the work area too: pin to the work area's corner, not the center.
        let tight = rect(10, 20, 100, 80);
        assert_eq!(clamp_dialog_xy(ww, hh, 80, 90, root, tight), (tight.left, tight.top));
        // Root corner sits outside the work area, and the dialog does fit in the work area.
        let off = rect(-100, -100, 50, 50);
        assert_eq!(clamp_dialog_xy(ww, hh, 0, 0, off, work), (work.left, work.top));
    }

    #[test]
    fn clamp_dialog_pulls_the_right_and_bottom_edges_inside() {
        let root = rect(0, 0, 1920, 1080);
        let work = root;
        let (ww, hh) = (360, 200);
        let owner = rect(1800, 980, 1920, 1080);
        let (x0, y0) = owner_center(owner, ww, hh);
        assert!(x0 as i64 + ww as i64 > root.right as i64);
        assert!(y0 as i64 + hh as i64 > root.bottom as i64);
        let (x, y) = clamp_dialog_xy(ww, hh, x0, y0, root, work);
        assert_eq!((x, y), (root.right - ww, root.bottom - hh));
        assert!(fits(x, y, ww, hh, root));
    }

    #[test]
    fn clamp_dialog_does_not_pull_a_second_monitor_back_to_zero() {
        let (ww, hh) = (360, 200);
        let root = rect(1920, 0, 3840, 1080);
        let work = root;
        let (x0, y0) = owner_center(rect(1920, 0, 2120, 1080), ww, hh);
        assert!(x0 < root.left);
        let (x, y) = clamp_dialog_xy(ww, hh, x0, y0, root, work);
        assert_eq!(x, 1920);
        assert_eq!(y, y0);
        assert!(fits(x, y, ww, hh, work));

        let (cx, cy) = owner_center(root, ww, hh);
        assert_eq!(clamp_dialog_xy(ww, hh, cx, cy, root, work), (cx, cy));
        assert!(cx > 1920);

        let neg = rect(-1920, 0, 0, 1080);
        let (nx, ny) = owner_center(rect(-1920, 0, -1720, 1080), ww, hh);
        assert!(nx < neg.left);
        let (x, y) = clamp_dialog_xy(ww, hh, nx, ny, neg, neg);
        assert_eq!(x, -1920);
        assert_eq!(y, ny);
        assert!(fits(x, y, ww, hh, neg));
    }

    #[test]
    fn clamp_dialog_stays_above_the_taskbar_after_the_root_clamp() {
        let root = rect(0, 0, 1920, 1080);
        let work = rect(0, 0, 1920, 1040);
        let (ww, hh) = (360, 200);
        let (x0, y0) = owner_center(rect(0, 900, 1920, 1080), ww, hh);
        let (x, y) = clamp_dialog_xy(ww, hh, x0, y0, root, work);
        assert!(fits(x, y, ww, hh, work));
        assert_eq!(y + hh, work.bottom);
        assert!(y + hh < root.bottom);

        // Root is applied before work. A point inside the work area is still
        // moved onto the app window, then pulled back if that misses the work area.
        let narrow = rect(2000, 0, 2500, 1080);
        let wide = rect(0, 0, 1920, 1080);
        assert_eq!(clamp_dialog_xy(ww, hh, 100, 100, narrow, wide), (wide.right - ww, 100));
    }

    #[test]
    fn clamp_dialog_skips_empty_rects_and_does_not_overflow() {
        assert_eq!(clamp_dialog_xy(360, 200, -80, 440, RECT::default(), RECT::default()), (-80, 440));
        let flipped = rect(100, 80, 40, 10);
        assert_eq!(clamp_dialog_xy(360, 200, -80, 440, flipped, RECT::default()), (-80, 440));
        // Only the rect that was actually fetched is applied.
        let work = rect(0, 0, 1920, 1040);
        let (x, y) = clamp_dialog_xy(360, 200, -80, 900, RECT::default(), work);
        assert_eq!(x, 0);
        assert!(fits(x, y, 360, 200, work));

        let huge = rect(5, 6, 50, 60);
        assert_eq!(clamp_dialog_xy(i32::MAX, i32::MAX, i32::MAX, i32::MAX, huge, RECT::default()), (5, 6));
        assert_eq!(clamp_dialog_xy(i32::MAX, i32::MAX, i32::MIN, i32::MIN, RECT::default(), RECT::default()), (i32::MIN, i32::MIN));

        let edge = rect(i32::MAX - 10, i32::MAX - 10, i32::MAX, i32::MAX);
        assert_eq!(clamp_dialog_xy(4, 4, i32::MAX, i32::MAX, edge, RECT::default()), (i32::MAX - 4, i32::MAX - 4));

        let (x, y) = clamp_dialog_xy(i32::MIN, -5, -1000, 5_000, rect(0, 0, 100, 80), RECT::default());
        assert_eq!((x, y), (0, 80));
        // No extent: the point is clamped on each valid axis. The work rect's width is empty, so x is left alone.
        let (x, y) = clamp_dialog_xy(0, 0, 40, -3, rect(0, 0, 100, 80), rect(10, 10, 10, 90));
        assert_eq!((x, y), (40, 10));
    }
}
