//! Password for an encrypted 7z. Owned by the main window, themed, and DPI aware.
//!
//! The edit is masked. OK hands the text to the extract thread and stays open so a
//! wrong password can be shown in the dialog. Cancel leaves the pane where it was.
//! The password is not written here.

use std::cell::{Cell, RefCell};

use super::button::{paint_button, visual_from_item, ButtonKind, FocusRing};
use super::tokens::{px, ui_tokens, BTN_GAP, BTN_H_FOOTER, BTN_MIN_W, BTN_PAD_X, PAD_BODY_X, PAD_BODY_Y};
use crate::imports::*;

const ID_OK: i32 = 1;
const ID_CANCEL: i32 = 2;
const ID_EDIT: i32 = 3;
const DLG_W_DIP: i32 = 380;
const FIELD_H_DIP: i32 = 28;

struct Live {
    hwnd: HWND,
    prompt: String,
    error: String,
    ok: String,
    cancel: String,
    busy: bool,
    prompt_h: i32,
    error_h: i32,
}

thread_local! {
    static LIVE: RefCell<Option<Live>> = const { RefCell::new(None) };
    static OPEN: Cell<bool> = const { Cell::new(false) };
}

struct Lay {
    prompt: RECT,
    field: RECT,
    edit: RECT,
    error: RECT,
    rule: RECT,
    cancel: RECT,
    ok: RECT,
    client_h: i32,
}

fn layout(client_w: i32, dpi: i32, prompt_h: i32, error_h: i32, cancel_w: i32, ok_w: i32) -> Lay {
    let pad_x = px(dpi, PAD_BODY_X);
    let pad_y = px(dpi, PAD_BODY_Y);
    let left = pad_x;
    let right = (client_w - pad_x).max(left + 1);
    let mut y = pad_y;
    let prompt = RECT { left, top: y, right, bottom: y + prompt_h.max(px(dpi, 18)) };
    y = prompt.bottom + px(dpi, 8);
    let field_h = px(dpi, FIELD_H_DIP);
    let field = RECT { left, top: y, right, bottom: y + field_h };
    let inset = px(dpi, 8);
    let edit = RECT {
        left: field.left + inset,
        top: field.top + px(dpi, 4),
        right: field.right - inset,
        bottom: field.bottom - px(dpi, 3),
    };
    y = field.bottom;
    let error = if error_h > 0 {
        y += px(dpi, 6);
        let r = RECT { left, top: y, right, bottom: y + error_h };
        y = r.bottom;
        r
    } else {
        RECT { left, top: y, right: left, bottom: y }
    };
    y += px(dpi, 12);
    let rule = RECT { left, top: y, right, bottom: y + px(dpi, 1).max(1) };
    y = rule.bottom + px(dpi, 12);
    let btn_h = px(dpi, BTN_H_FOOTER);
    let ok_w = ok_w.max(px(dpi, BTN_MIN_W));
    let cancel_w = cancel_w.max(px(dpi, BTN_MIN_W));
    let ok = RECT { left: (right - ok_w).max(left), top: y, right, bottom: y + btn_h };
    let cancel_right = (ok.left - px(dpi, BTN_GAP)).max(left);
    let cancel = RECT { left: (cancel_right - cancel_w).max(left), top: y, right: cancel_right, bottom: y + btn_h };
    Lay { prompt, field, edit, error, rule, cancel, ok, client_h: ok.bottom + pad_y }
}

fn ensure_class() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let Ok(m) = GetModuleHandleW(None) else { return };
        let _ = RegisterClassW(&WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(proc),
            hInstance: m.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: LoadIconW(Some(m.into()), PCWSTR(crate::window_icon_group(false) as _)).unwrap_or_default(),
            lpszClassName: w!("MaguroPass"),
            ..Default::default()
        });
    });
}

unsafe fn ctl(h: HWND, id: i32) -> HWND {
    GetDlgItem(Some(h), id).unwrap_or_default()
}

unsafe fn text_px(dc: HDC, font: HFONT, s: &str, dpi: i32) -> i32 {
    let min_w = px(dpi, BTN_MIN_W);
    if s.is_empty() {
        return min_w;
    }
    let old = SelectObject(dc, font.into());
    let w: Vec<u16> = s.encode_utf16().collect();
    let mut sz = SIZE::default();
    let _ = GetTextExtentPoint32W(dc, &w, &mut sz);
    SelectObject(dc, old);
    (sz.cx + px(dpi, BTN_PAD_X) * 2).max(min_w)
}

unsafe fn block_h(dc: HDC, font: HFONT, s: &str, width: i32) -> i32 {
    if s.is_empty() || width <= 0 {
        return 0;
    }
    let (_, h) = crate::wrap_text(dc, RECT { left: 0, top: 0, right: width, bottom: 0 }, s, font, 0, true);
    h.max(0)
}

unsafe fn relayout(h: HWND) {
    let dpi = GetDpiForWindow(h).max(96) as i32;
    let dc = GetDC(Some(h));
    let (prompt, error, ok, cancel, font, small) = LIVE.with(|s| {
        let live = s.borrow();
        let Some(live) = live.as_ref() else { return (String::new(), String::new(), String::new(), String::new(), HFONT::default(), HFONT::default()) };
        (live.prompt.clone(), live.error.clone(), live.ok.clone(), live.cancel.clone(), crate::body_font(), crate::meta_font())
    });
    let client_w = px(dpi, DLG_W_DIP);
    let inner = (client_w - px(dpi, PAD_BODY_X) * 2).max(1);
    let prompt_h = block_h(dc, font, &prompt, inner).max(px(dpi, 18));
    let error_h = block_h(dc, small, &error, inner);
    let ok_w = text_px(dc, font, &ok, dpi);
    let cancel_w = text_px(dc, font, &cancel, dpi);
    let _ = ReleaseDC(Some(h), dc);
    LIVE.with(|s| {
        if let Some(live) = s.borrow_mut().as_mut() {
            live.prompt_h = prompt_h;
            live.error_h = error_h;
        }
    });
    let lay = layout(client_w, dpi, prompt_h, error_h, cancel_w, ok_w);
    let mut outer = RECT { left: 0, top: 0, right: client_w, bottom: lay.client_h };
    let _ = super::style_dialog_caption(h);
    if windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi(&mut outer, WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN, false, WS_EX_DLGMODALFRAME, dpi as u32).is_err() {
        outer.bottom += px(dpi, 32);
    }
    let ww = outer.right - outer.left;
    let hh = outer.bottom - outer.top;
    let owner = GetWindow(h, GW_OWNER).unwrap_or_default();
    let (x, y) = center_on(owner, ww, hh);
    let _ = SetWindowPos(h, None, x, y, ww, hh, SWP_NOZORDER | SWP_NOACTIVATE);
    let mut rc = RECT::default();
    let _ = GetClientRect(h, &mut rc);
    let lay = layout(rc.right - rc.left, dpi, prompt_h, error_h, cancel_w, ok_w);
    move_ctl(h, ID_EDIT, lay.edit);
    move_ctl(h, ID_CANCEL, lay.cancel);
    move_ctl(h, ID_OK, lay.ok);
    let _ = InvalidateRect(Some(h), None, false);
}

unsafe fn move_ctl(h: HWND, id: i32, r: RECT) {
    let _ = SetWindowPos(ctl(h, id), None, r.left, r.top, (r.right - r.left).max(1), (r.bottom - r.top).max(1), SWP_NOZORDER | SWP_NOACTIVATE);
}

fn center_on(owner: HWND, ww: i32, hh: i32) -> (i32, i32) {
    unsafe {
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let mon = if owner.0.is_null() { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) } else { MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST) };
        let work = if GetMonitorInfoW(mon, &mut mi).as_bool() { mi.rcWork } else { RECT { left: 0, top: 0, right: 1280, bottom: 800 } };
        let (x0, y0) = if owner.0.is_null() {
            (work.left + (work.right - work.left - ww) / 2, work.top + (work.bottom - work.top - hh) / 2)
        } else {
            let mut orc = RECT::default();
            let _ = GetWindowRect(owner, &mut orc);
            (orc.left + (orc.right - orc.left - ww) / 2, orc.top + (orc.bottom - orc.top - hh) / 2)
        };
        (x0.clamp(work.left, (work.right - ww).max(work.left)), y0.clamp(work.top, (work.bottom - hh).max(work.top)))
    }
}

unsafe fn paint(h: HWND) {
    let dpi = GetDpiForWindow(h).max(96) as i32;
    let t = ui_tokens();
    crate::buffered(h, |dc, rc| {
        super::paint_window(dc, rc);
        let snap = LIVE.with(|s| s.borrow().as_ref().map(|live| (live.prompt.clone(), live.error.clone(), live.prompt_h, live.error_h)));
        let Some((prompt, error, prompt_h, error_h)) = snap else { return };
        let lay = layout(rc.right - rc.left, dpi, prompt_h, error_h, 0, 0);
        let body = crate::body_font();
        let small = crate::meta_font();
        if !prompt.is_empty() {
            crate::wrap_text(dc, lay.prompt, &prompt, body, t.text, false);
        }
        let focus = GetFocus();
        super::paint_field(dc, lay.field, dpi, focus == ctl(h, ID_EDIT));
        if !error.is_empty() {
            crate::wrap_text(dc, lay.error, &error, small, t.danger, false);
        }
        crate::fill(dc, lay.rule, t.line);
    });
}

fn submit() {
    let busy = LIVE.with(|s| s.borrow().as_ref().is_some_and(|l| l.busy));
    if busy {
        return;
    }
    let hwnd = LIVE.with(|s| s.borrow().as_ref().map(|l| l.hwnd).unwrap_or_default());
    if hwnd.0.is_null() {
        return;
    }
    LIVE.with(|s| {
        if let Some(live) = s.borrow_mut().as_mut() {
            live.busy = true;
            live.error.clear();
        }
    });
    let text = unsafe { crate::text_of(ctl(hwnd, ID_EDIT)) };
    unsafe { let _ = InvalidateRect(Some(hwnd), None, false); }
    crate::archive::password_submitted(text);
}

fn cancel() {
    crate::archive::password_cancelled();
    close_window();
}

fn close_window() {
    let hwnd = LIVE.with(|s| s.borrow().as_ref().map(|l| l.hwnd).unwrap_or_default());
    if !hwnd.0.is_null() {
        unsafe { let _ = DestroyWindow(hwnd); }
    }
}

pub(crate) fn password_dialog_open() -> bool {
    OPEN.with(|o| o.get())
}

pub(crate) fn password_dialog_wrong() {
    let text = crate::tr(crate::Key::ArchivePasswordWrong).to_string();
    let hwnd = LIVE.with(|s| {
        let mut slot = s.borrow_mut();
        let Some(live) = slot.as_mut() else { return HWND::default() };
        live.error = text;
        live.busy = false;
        live.hwnd
    });
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        relayout(hwnd);
        let edit = ctl(hwnd, ID_EDIT);
        let _ = SetFocus(Some(edit));
        let _ = SendMessageW(edit, crate::EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
    }
}

pub(crate) fn password_dialog_close() {
    close_window();
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    crate::crash::catch_wnd(std::panic::AssertUnwindSafe(|| proc_inner(h, msg, wp, lp)))
}

unsafe fn proc_inner(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint(h);
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_CTLCOLOREDIT => {
            return super::color_field_edit(HDC(wp.0 as _));
        }
        WM_CTLCOLORBTN => {
            let dc = HDC(wp.0 as _);
            let ground = crate::cref(ui_tokens().bg);
            SetBkColor(dc, ground);
            SetDCBrushColor(dc, ground);
            return LRESULT(GetStockObject(DC_BRUSH).0 as isize);
        }
        WM_DRAWITEM => {
            let d = &*(lp.0 as *const DRAWITEMSTRUCT);
            let id = d.CtlID as i32;
            let (label, kind, busy) = LIVE.with(|s| {
                let live = s.borrow();
                let Some(live) = live.as_ref() else { return (String::new(), ButtonKind::Secondary, false) };
                if id == ID_OK {
                    (live.ok.clone(), ButtonKind::Primary, live.busy)
                } else {
                    (live.cancel.clone(), ButtonKind::Secondary, false)
                }
            });
            if label.is_empty() {
                return LRESULT(1);
            }
            let hovered = crate::app(|a| a.hover) == d.hwndItem && !busy;
            let mut visual = visual_from_item(d.itemState.0, hovered);
            if busy && id == ID_OK {
                visual.state = super::ButtonState::Disabled;
            }
            let dpi = GetDpiForWindow(h).max(96) as i32;
            paint_button(d.hDC, d.rcItem, kind, visual, &label, crate::body_font(), dpi, ui_tokens().bg, FocusRing::Inside);
            return LRESULT(1);
        }
        WM_COMMAND => {
            if (wp.0 >> 16) & 0xffff != 0 {
                return LRESULT(0);
            }
            match (wp.0 & 0xffff) as i32 {
                ID_OK => submit(),
                ID_CANCEL => cancel(),
                _ => {}
            }
            return LRESULT(0);
        }
        WM_CLOSE => {
            cancel();
            return LRESULT(0);
        }
        WM_DPICHANGED => {
            relayout(h);
            return LRESULT(0);
        }
        WM_DESTROY => {
            OPEN.with(|o| o.set(false));
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(h, msg, wp, lp)
}

/// Blocks on the UI thread until the dialog closes. `wrong` shows the retry line immediately.
/// `false` when the window could not be created. The caller shows a plain error then.
pub(crate) unsafe fn ask_archive_password(owner: HWND, name: &str, wrong: bool) -> bool {
    if OPEN.with(|o| o.get()) {
        if wrong {
            password_dialog_wrong();
        }
        return true;
    }
    ensure_class();
    let modal_was = crate::keys::modal();
    crate::keys::set_modal(true);
    let disabled = !owner.0.is_null() && IsWindow(Some(owner)).as_bool() && IsWindowEnabled(owner).as_bool();
    if disabled {
        let _ = EnableWindow(owner, false);
    }
    let prompt = crate::tf(crate::Key::ArchivePasswordPrompt, &[("name", name)]);
    let error = if wrong { crate::tr(crate::Key::ArchivePasswordWrong).to_string() } else { String::new() };
    LIVE.with(|s| {
        *s.borrow_mut() = Some(Live {
            hwnd: HWND::default(),
            prompt,
            error,
            ok: crate::tr(crate::Key::Ok).to_string(),
            cancel: crate::tr(crate::Key::Cancel).to_string(),
            busy: false,
            prompt_h: 0,
            error_h: 0,
        });
    });
    let title = crate::tr(crate::Key::ArchivePasswordTitle);
    let parent = (!owner.0.is_null()).then_some(owner);
    let h = CreateWindowExW(
        WS_EX_DLGMODALFRAME,
        w!("MaguroPass"),
        &HSTRING::from(title),
        WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN,
        0,
        0,
        100,
        100,
        parent,
        None,
        None,
        None,
    )
    .unwrap_or_default();
    if h.0.is_null() {
        crate::keys::set_modal(modal_was);
        if disabled {
            let _ = EnableWindow(owner, true);
        }
        LIVE.with(|s| *s.borrow_mut() = None);
        return false;
    }
    LIVE.with(|s| {
        if let Some(live) = s.borrow_mut().as_mut() {
            live.hwnd = h;
        }
    });
    OPEN.with(|o| o.set(true));
    let _ = super::style_dialog_caption(h);
    crate::apply_window_icon(h);
    let font = crate::body_font();
    let edit_style = 0x80u32 | 0x20 | 0x0001_0000; // ES_AUTOHSCROLL | ES_PASSWORD | WS_TABSTOP
    let _ = crate::child(h, w!("EDIT"), w!(""), edit_style, WINDOW_EX_STYLE(0), ID_EDIT, font);
    let tab = 0x0001_0000u32;
    let cancel_label = HSTRING::from(crate::tr(crate::Key::Cancel));
    let ok_label = HSTRING::from(crate::tr(crate::Key::Ok));
    let _ = crate::child(h, w!("BUTTON"), PCWSTR(cancel_label.as_ptr()), BS_OWNERDRAW as u32 | tab, WINDOW_EX_STYLE(0), ID_CANCEL, font);
    let _ = crate::child(h, w!("BUTTON"), PCWSTR(ok_label.as_ptr()), BS_OWNERDRAW as u32 | tab, WINDOW_EX_STYLE(0), ID_OK, font);
    relayout(h);
    let _ = ShowWindow(h, SW_SHOW);
    let _ = SetForegroundWindow(h);
    let _ = SetFocus(Some(ctl(h, ID_EDIT)));
    let mut msg = MSG::default();
    while IsWindow(Some(h)).as_bool() {
        if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
            PostQuitMessage(0);
            break;
        }
        let mine = msg.hwnd == h || IsChild(h, msg.hwnd).as_bool();
        if msg.message == WM_MOUSEMOVE {
            crate::set_hover(if crate::is_icon_button(msg.hwnd) { msg.hwnd } else { HWND::default() });
        } else if msg.message == WM_MOUSELEAVE && crate::app(|a| a.hover) == msg.hwnd {
            crate::set_hover(HWND::default());
        }
        if msg.message == WM_KEYDOWN && mine {
            let vk = msg.wParam.0 as u16;
            if vk == VK_ESCAPE.0 {
                cancel();
                continue;
            }
            if vk == VK_RETURN.0 {
                submit();
                continue;
            }
        }
        if crate::eat_for_capture(&msg, mine) {
            continue;
        }
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    LIVE.with(|s| *s.borrow_mut() = None);
    OPEN.with(|o| o.set(false));
    crate::set_hover(HWND::default());
    crate::keys::set_modal(modal_was);
    if disabled && !owner.0.is_null() && IsWindow(Some(owner)).as_bool() {
        let _ = EnableWindow(owner, true);
        let _ = SetForegroundWindow(owner);
    }
    true
}
