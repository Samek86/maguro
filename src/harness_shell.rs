//! Explorer-mode answers for the harness.
//!
//! The drawn list already reports selection, view, focus, and click points.
//! The hosted Shell list uses the same command names, so one E2E matrix can
//! run in both `native_list = false` and `native_list = true`.

use serde_json::{json, Value};
use windows::Win32::UI::Controls::{LIST_VIEW_GROUP_STATE_FLAGS, LVGROUP, LVGROUP_MASK};

use crate::imports::*;
use crate::pane::native::grid;

const LVM_GETHEADER: u32 = 0x101F;
const LVM_GETITEMRECT: u32 = 0x100E;
const LVM_ENSUREVISIBLE: u32 = 0x1013;
const LVM_GETTOPINDEX: u32 = 0x1027;
const LVM_GETCOLUMNWIDTH: u32 = 0x101D;
const LVM_GETGROUPCOUNT: u32 = 0x1098;
const LVM_GETGROUPINFOBYINDEX: u32 = 0x1099;
const LVM_GETGROUPRECT: u32 = 0x1062;
const LVM_GETEDITCONTROL: u32 = 0x1018;
const LVIR_BOUNDS: i32 = 0;
const LVIR_SELECTBOUNDS: i32 = 3;
const LVGGR_HEADER: i32 = 1;
const LVGS_COLLAPSED: u32 = 0x0000_0001;
const LVGF_HEADER: u32 = 0x0000_0001;
const LVGF_STATE: u32 = 0x0000_0004;
const LVGF_GROUPID: u32 = 0x0000_0010;

/// Shell view mode name used by `view`, `info`, and `state`.
pub(crate) fn view_name(mode: i32, icon: i32) -> &'static str {
    grid::from_shell(mode, icon).map(|mode| mode.name()).unwrap_or("details")
}

/// Sort column id the harness already accepts: name, date, type, size.
pub(crate) fn sort_id(key: PROPERTYKEY) -> &'static str {
    if same_key(key, crate::folderview::PKEY_DateModified) {
        "date"
    } else if same_key(key, crate::folderview::PKEY_Size) {
        "size"
    } else if same_key(key, crate::folderview::PKEY_ItemTypeText) {
        "type"
    } else {
        "name"
    }
}

/// Group key from `guid/pid=dir`, or `none` when grouping is off.
pub(crate) fn group_name(text: &str) -> String {
    let text = text.trim();
    if text.is_empty() {
        return "none".to_string();
    }
    let pid = text.rsplit('/').next().and_then(|rest| rest.split('=').next()).and_then(|pid| pid.parse::<u32>().ok());
    match pid {
        Some(14) => "date".to_string(),
        Some(12) => "size".to_string(),
        Some(4) => "type".to_string(),
        Some(10) | None => {
            if text.eq_ignore_ascii_case("none") {
                "none".to_string()
            } else {
                "name".to_string()
            }
        }
        Some(_) => "name".to_string(),
    }
}

/// Empty-space click. Details prefers the strip to the right of the last column.
pub(crate) fn empty_point(client_w: i32, client_h: i32, header_h: i32, columns_right: i32, details: bool) -> (i32, i32) {
    let y = (header_h + 12).clamp(4, (client_h - 4).max(4));
    if details && columns_right > 0 && columns_right + 16 < client_w {
        return ((columns_right + 12).min(client_w - 4), y);
    }
    ((client_w - 8).max(4), (client_h - 8).max(header_h + 4))
}

fn same_key(a: PROPERTYKEY, b: PROPERTYKEY) -> bool {
    a.pid == b.pid && a.fmtid == b.fmtid
}

/// File-list window of the pane on screen: drawn list, or the hosted Shell list.
pub(crate) unsafe fn shown_hwnd(pane: usize) -> HWND {
    if crate::pane::native::showing(pane) {
        return crate::pane::native::list_hwnd(pane);
    }
    let Some(fv) = crate::view_of::<IFolderView2>(pane) else {
        return HWND::default();
    };
    crate::view_list(&fv)
}

pub(crate) unsafe fn shell_view_hwnd(pane: usize) -> HWND {
    crate::view_of::<IShellView>(pane).and_then(|sv| sv.GetWindow().ok()).unwrap_or_default()
}

/// Put keyboard focus on the items view (DirectUIHWND / SysListView32), not the header.
pub(crate) unsafe fn focus_list(pane: usize) {
    crate::focus_view(pane);
    let list = shown_hwnd(pane);
    if !list.0.is_null() {
        let _ = SetFocus(Some(list));
    }
}

thread_local! {
    static SAVED_KEYS: std::cell::RefCell<Option<[u8; 256]>> = const { std::cell::RefCell::new(None) };
}

/// Thread-local Ctrl/Shift/Alt for Explorer's DirectUIHWND, which reads `GetKeyState`.
/// This never calls `SendInput` and never changes another process.
pub(crate) unsafe fn set_mods(ctrl: bool, shift: bool, alt: bool, restore: bool) {
    if restore {
        if let Some(saved) = SAVED_KEYS.with(|slot| slot.borrow_mut().take()) {
            let _ = SetKeyboardState(&saved);
        }
        return;
    }
    let mut state = [0u8; 256];
    let _ = GetKeyboardState(&mut state);
    SAVED_KEYS.with(|slot| {
        let mut saved = slot.borrow_mut();
        if saved.is_none() {
            *saved = Some(state);
        }
    });
    let paint = |state: &mut [u8; 256], vk: u16, on: bool| {
        state[vk as usize] = if on { 0x80 } else { 0 };
    };
    paint(&mut state, VK_CONTROL.0, ctrl);
    paint(&mut state, VK_LCONTROL.0, ctrl);
    paint(&mut state, VK_SHIFT.0, shift);
    paint(&mut state, VK_LSHIFT.0, shift);
    paint(&mut state, VK_MENU.0, alt);
    paint(&mut state, VK_LMENU.0, alt);
    let _ = SetKeyboardState(&state);
}

pub(crate) unsafe fn rename_edit_bits() -> i64 {
    let edit = shown_rename_edit();
    if edit.0.is_null() { 0 } else { edit.0 as isize as i64 }
}

/// Replace the inline rename text on the edit itself. Does not focus the list.
pub(crate) unsafe fn set_rename_text(text: &str) -> std::result::Result<(), String> {
    let edit = shown_rename_edit();
    if edit.0.is_null() || !IsWindow(Some(edit)).as_bool() {
        return Err("inline rename is not open".to_string());
    }
    let _ = SetFocus(Some(edit));
    let _ = SendMessageW(edit, 0x00B1, Some(WPARAM(0)), Some(LPARAM(-1))); // EM_SETSEL
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let _ = SendMessageW(edit, 0x00C2, Some(WPARAM(1)), Some(LPARAM(wide.as_ptr() as isize))); // EM_REPLACESEL
    Ok(())
}

/// Enter or Esc goes only to the open rename edit. Posted so Explorer's
/// invalid-name balloon cannot stall the harness channel.
pub(crate) unsafe fn rename_edit_key(vk: u16) -> std::result::Result<(), String> {
    let edit = shown_rename_edit();
    if edit.0.is_null() || !IsWindow(Some(edit)).as_bool() {
        return Err("inline rename is not open".to_string());
    }
    let _ = SetFocus(Some(edit));
    let down = key_lparam(vk, false);
    let up = key_lparam(vk, true);
    let ch = if vk == VK_ESCAPE.0 { 0x1B } else if vk == VK_RETURN.0 { 0x0D } else { vk as usize };
    let _ = PostMessageW(Some(edit), WM_KEYDOWN, WPARAM(vk as usize), LPARAM(down));
    let _ = PostMessageW(Some(edit), WM_CHAR, WPARAM(ch), LPARAM(down));
    let _ = PostMessageW(Some(edit), WM_KEYUP, WPARAM(vk as usize), LPARAM(up));
    Ok(())
}

fn key_lparam(vk: u16, up: bool) -> isize {
    let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as isize;
    let mut lp = 1 | (scan << 16);
    if up {
        lp |= 1 << 30;
        lp |= 1 << 31;
    }
    lp
}

pub(crate) unsafe fn send_wheel(pane: usize, delta: i32) -> bool {
    focus_list(pane);
    let list = shown_hwnd(pane);
    let view = shell_view_hwnd(pane);
    let mut pt = POINT { x: 24, y: 48 };
    let target = if !list.0.is_null() { list } else { view };
    if target.0.is_null() {
        return false;
    }
    let _ = ClientToScreen(target, &mut pt);
    let child = ChildWindowFromPoint(target, POINT { x: 24, y: 48 });
    let lp = ((pt.y as u16 as u32) << 16) | (pt.x as u16 as u32);
    let packed = ((delta as i16 as u16) as u32) << 16;
    let wp = WPARAM(packed as usize);
    let mut ok = false;
    for _ in 0..5 {
        for hwnd in [target, view, child] {
            if hwnd.0.is_null() {
                continue;
            }
            ok |= PostMessageW(Some(hwnd), WM_MOUSEWHEEL, wp, LPARAM(lp as isize)).is_ok();
        }
    }
    ok
}

/// DirectUI can ignore posted wheel messages. Page the same view with WM_VSCROLL
/// on the vertical scrollbar's parent, then Page Down / Page Up on DirectUIHWND.
pub(crate) unsafe fn send_vscroll(pane: usize, down: bool) -> bool {
    let list = shown_hwnd(pane);
    let view = shell_view_hwnd(pane);
    let code = if down { SB_PAGEDOWN.0 } else { SB_PAGEUP.0 } as usize;
    let mut ok = false;
    let bar = find_vert_scrollbar(view).or_else_hwnd(|| find_vert_scrollbar(list));
    if !bar.0.is_null() {
        let parent = GetParent(bar).unwrap_or(view);
        if !parent.0.is_null() {
            ok |= PostMessageW(Some(parent), WM_VSCROLL, WPARAM(code), LPARAM(bar.0 as isize)).is_ok();
        }
        ok |= PostMessageW(Some(bar), WM_VSCROLL, WPARAM(code), LPARAM(0)).is_ok();
    }
    for root in [list, view] {
        if root.0.is_null() {
            continue;
        }
        ok |= PostMessageW(Some(root), WM_VSCROLL, WPARAM(code), LPARAM(0)).is_ok();
    }
    if !list.0.is_null() {
        let vk = if down { VK_NEXT.0 } else { VK_PRIOR.0 };
        ok |= PostMessageW(Some(list), WM_KEYDOWN, WPARAM(vk as usize), LPARAM(1)).is_ok();
        ok |= PostMessageW(Some(list), WM_KEYUP, WPARAM(vk as usize), LPARAM(1)).is_ok();
    }
    ok
}

pub(crate) unsafe fn send_shift_click(pane: usize, x: i32, y: i32) -> bool {
    let list = shown_hwnd(pane);
    if list.0.is_null() {
        return false;
    }
    focus_list(pane);
    set_mods(false, true, false, false);
    let lp = ((y as u16 as u32) << 16) | (x as u16 as u32);
    let down = (MK_LBUTTON.0 | MK_SHIFT.0) as usize;
    let _ = PostMessageW(Some(list), WM_MOUSEMOVE, WPARAM(MK_SHIFT.0 as usize), LPARAM(lp as isize));
    let _ = PostMessageW(Some(list), WM_LBUTTONDOWN, WPARAM(down), LPARAM(lp as isize));
    let _ = PostMessageW(Some(list), WM_LBUTTONUP, WPARAM(MK_SHIFT.0 as usize), LPARAM(lp as isize));
    set_mods(false, false, false, true);
    true
}

/// Explorer range select used only after a posted Shift+click leaves one item.
pub(crate) unsafe fn shell_range_select(pane: usize, from: i32, to: i32) -> std::result::Result<(), String> {
    let rows = crate::rows_at(pane).ok_or_else(|| "the folder view is not ready".to_string())?;
    let total = rows.count_all().unwrap_or(0);
    if from < 0 || to < 0 || from >= total || to >= total {
        return Err("range select is outside the folder".to_string());
    }
    let start = from.min(to);
    let end = from.max(to);
    let first = (SVSI_SELECT.0 | SVSI_FOCUSED.0 | SVSI_ENSUREVISIBLE.0 | SVSI_DESELECTOTHERS.0) as u32;
    rows.select_index(start, first).map_err(|_| "the range anchor could not be selected".to_string())?;
    for index in start + 1..=end {
        let flags = (SVSI_SELECT.0 | SVSI_ENSUREVISIBLE.0) as u32;
        let _ = rows.select_index(index, flags);
    }
    let last = (SVSI_SELECT.0 | SVSI_FOCUSED.0 | SVSI_ENSUREVISIBLE.0) as u32;
    let _ = rows.select_index(to, last);
    Ok(())
}

/// Confirm dialogs owned by this process. Used so Shift+Delete cannot leave a modal up.
pub(crate) unsafe fn dismiss_confirm() -> bool {
    let mut found = HWND::default();
    let _ = EnumWindows(Some(enum_confirm), LPARAM(&mut found as *mut HWND as isize));
    if found.0.is_null() {
        return false;
    }
    let affirm = GetDlgItem(Some(found), 1).unwrap_or_default();
    if !affirm.0.is_null() {
        let _ = SendMessageW(affirm, 0x00F5, None, None);
    } else {
        let _ = PostMessageW(Some(found), WM_KEYDOWN, WPARAM(VK_RETURN.0 as usize), LPARAM(1));
        let _ = PostMessageW(Some(found), WM_KEYUP, WPARAM(VK_RETURN.0 as usize), LPARAM(1));
    }
    true
}

unsafe extern "system" fn enum_confirm(hwnd: HWND, lp: LPARAM) -> BOOL {
    let slot = &mut *(lp.0 as *mut HWND);
    if !hwnd_owned_local(hwnd) || !IsWindowVisible(hwnd).as_bool() {
        return BOOL(1);
    }
    let class = class_name(hwnd);
    if class == "MaguroConfirm" || class == "#32770" {
        *slot = hwnd;
        return BOOL(0);
    }
    BOOL(1)
}

fn hwnd_owned_local(hwnd: HWND) -> bool {
    if hwnd.0.is_null() || unsafe { !IsWindow(Some(hwnd)).as_bool() } {
        return false;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid != 0 && pid == unsafe { windows::Win32::System::Threading::GetCurrentProcessId() }
}

/// In-place rename edit of whichever list is showing.
pub(crate) unsafe fn shown_rename_edit() -> HWND {
    let pane = crate::active_pane();
    if crate::pane::native::showing(pane) {
        return crate::pane::native::rename_hwnd().unwrap_or_default();
    }
    let view = shell_view_hwnd(pane);
    let list = shown_hwnd(pane);
    let focus = GetFocus();
    if rename_edit_in_view(focus, view, list) {
        return focus;
    }
    if crate::is_sys_list(list) {
        let edit = HWND(SendMessageW(list, LVM_GETEDITCONTROL, None, None).0 as _);
        if rename_edit_in_view(edit, view, list) {
            return edit;
        }
    }
    // Address bar and filter boxes are also Edit controls. Only the Shell view
    // and DirectUIHWND can host Explorer's inline rename edit.
    for root in [view, list] {
        let found = find_visible_edit(root, 0);
        if rename_edit_in_view(found, view, list) {
            return found;
        }
        let found = enum_edit(root);
        if rename_edit_in_view(found, view, list) {
            return found;
        }
    }
    HWND::default()
}

unsafe fn rename_edit_in_view(edit: HWND, view: HWND, list: HWND) -> bool {
    if edit.0.is_null() || !IsWindowVisible(edit).as_bool() || class_name(edit) != "Edit" {
        return false;
    }
    (!view.0.is_null() && (edit == view || IsChild(view, edit).as_bool()))
        || (!list.0.is_null() && (edit == list || IsChild(list, edit).as_bool()))
}

unsafe fn enum_edit(root: HWND) -> HWND {
    if root.0.is_null() {
        return HWND::default();
    }
    let mut found = HWND::default();
    let _ = EnumChildWindows(Some(root), Some(enum_edit_child), LPARAM(&mut found as *mut HWND as isize));
    found
}

unsafe extern "system" fn enum_edit_child(hwnd: HWND, lp: LPARAM) -> BOOL {
    let slot = &mut *(lp.0 as *mut HWND);
    if IsWindowVisible(hwnd).as_bool() && class_name(hwnd) == "Edit" {
        *slot = hwnd;
        return BOOL(0);
    }
    BOOL(1)
}

unsafe fn find_visible_edit(parent: HWND, depth: u8) -> HWND {
    if parent.0.is_null() || depth > 6 {
        return HWND::default();
    }
    let mut after = None;
    loop {
        let Ok(child) = FindWindowExW(Some(parent), after, PCWSTR::null(), PCWSTR::null()) else {
            break;
        };
        if child.0.is_null() {
            break;
        }
        if IsWindowVisible(child).as_bool() && class_name(child) == "Edit" {
            return child;
        }
        let nested = find_visible_edit(child, depth + 1);
        if !nested.0.is_null() {
            return nested;
        }
        after = Some(child);
    }
    HWND::default()
}

fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
    String::from_utf16_lossy(&buf[..n])
}

pub(crate) unsafe fn shell_ready(pane: usize) -> bool {
    let busy = crate::app(|app| app.panes.get(pane).and_then(|slot| slot.as_ref()).is_some_and(|slot| slot.nav_busy));
    !busy && crate::view_of::<IFolderView2>(pane).is_some() && !shown_hwnd(pane).0.is_null()
}

pub(crate) unsafe fn shell_info_bits(pane: usize) -> Value {
    let Some(fv) = crate::view_of::<IFolderView2>(pane) else {
        return json!({});
    };
    let (mut mode, mut icon) = (FOLDERVIEWMODE(0), 0);
    let _ = fv.GetViewModeAndIconSize(&mut mode, &mut icon);
    let list = crate::view_list(&fv);
    let view = shell_view_hwnd(pane);
    let header = header_hwnd(list, view);
    let header_h = header_height(header, view_name(mode.0, icon) == "details");
    json!({
        "view": view_name(mode.0, icon),
        "icon_px": icon,
        "header": header_h > 0,
        "header_height": header_h,
        "list_class": class_name(list),
    })
}

pub(crate) unsafe fn shell_visible(pane: usize) -> std::result::Result<Value, String> {
    let state = shell_state(pane)?;
    Ok(json!({
        "kind": "explorer",
        "path": state.get("path").cloned().unwrap_or(Value::Null),
        "view": state.get("view").cloned().unwrap_or(Value::Null),
        "start": state.get("top").cloned().unwrap_or(json!(0)),
        "count": state.get("rows").and_then(|rows| rows.as_array()).map(|rows| rows.len()).unwrap_or(0),
        "total": state.get("total").cloned().unwrap_or(json!(0)),
        "rows": state.get("rows").cloned().unwrap_or(json!([])),
    }))
}

pub(crate) unsafe fn shell_state(pane: usize) -> std::result::Result<Value, String> {
    let rows = crate::rows_at(pane).ok_or_else(|| "the folder view is not ready".to_string())?;
    let fv = crate::view_of::<IFolderView2>(pane).ok_or_else(|| "the folder view is not ready".to_string())?;
    let total = rows.count_all().unwrap_or(0).max(0);
    let selected = rows.count_selected().unwrap_or(0).max(0);
    let focus = rows.focused().unwrap_or(-1);
    let path = crate::app(|app| app.s.paths.get(pane).cloned().unwrap_or_default());
    let (mut mode, mut icon) = (FOLDERVIEWMODE(0), 0);
    let _ = fv.GetViewModeAndIconSize(&mut mode, &mut icon);
    let view = view_name(mode.0, icon);
    let list = crate::view_list(&fv);
    let view_hwnd = shell_view_hwnd(pane);
    let header = header_hwnd(list, view_hwnd);
    let header_h = header_height(header, view == "details");
    let (client_w, client_h) = client_size(list);
    let columns_right = columns_right(list, header);
    let top = first_visible(&fv, list);
    let scroll = scroll_pos(list, view_hwnd).max(top);
    let mut names = Vec::new();
    let mut items = Vec::new();
    let cap = total.min(80);
    for index in 0..cap {
        if let Ok((item_path, name)) = rows.label_at(index) {
            let folder = std::path::Path::new(&item_path).is_dir();
            items.push(json!({"kind": "item", "index": index, "name": name, "folder": folder, "path": item_path}));
        }
    }
    if let Ok(array) = rows.selected_items() {
        let n = array.GetCount().unwrap_or(0);
        for i in 0..n.min(50) {
            if let Ok(item) = array.GetItemAt(i) {
                if let Ok(raw) = item.GetDisplayName(SIGDN_NORMALDISPLAY) {
                    names.push(crate::pwstr(raw));
                }
            }
        }
    }
    let focus_name = if focus >= 0 { rows.label_at(focus).ok().map(|(_, name)| name) } else { None };
    let (sort, sort_dir) = sort_now(&fv);
    let group = group_now(&fv);
    let groups = shell_groups(list);
    let rename = rename_body();
    let filter = crate::pane_ctl(pane, crate::ID_FILTER).map(|hwnd| crate::text_of(hwnd)).unwrap_or_default();
    let address = crate::pane_ctl(pane, crate::ID_EDIT).map(|hwnd| crate::text_of(hwnd)).unwrap_or_default();
    Ok(json!({
        "path": path,
        "focus": if focus >= 0 { json!(focus) } else { Value::Null },
        "focus_name": focus_name,
        "top": top,
        "item0_y": item0_y(&fv, list),
        "total": total,
        "selected": selected,
        "selected_names": names,
        "rows": items,
        "view": view,
        "sort": sort,
        "sort_dir": sort_dir,
        "group": group,
        "groups": groups,
        "header": !header.0.is_null() && header_h > 0 && view == "details",
        "header_height": header_h,
        "columns_right": columns_right,
        "client_w": client_w,
        "client_h": client_h,
        "scroll_pos": scroll,
        "rename": rename,
        "filter": filter,
        "address": address,
        "native": false,
        "kind": "explorer",
        "menu": crate::context_menu_state(),
        "status": crate::app(|app| app.status.clone()),
    }))
}

pub(crate) unsafe fn shell_point(pane: usize, index: Option<i64>, empty: bool, background: bool, right_strip: bool) -> std::result::Result<(i32, i32), String> {
    let fv = crate::view_of::<IFolderView2>(pane).ok_or_else(|| "the folder view is not ready".to_string())?;
    let list = crate::view_list(&fv);
    if list.0.is_null() {
        return Err("the folder list is not showing".to_string());
    }
    let (client_w, client_h) = client_size(list);
    let header_h = header_height(header_hwnd(list, shell_view_hwnd(pane)), details_mode(&fv));
    let (mut mode, mut icon) = (FOLDERVIEWMODE(0), 0);
    let _ = fv.GetViewModeAndIconSize(&mut mode, &mut icon);
    let details = view_name(mode.0, icon) == "details";
    if empty || background || right_strip {
        let mut point = empty_point(client_w, client_h, header_h, columns_right(list, header_hwnd(list, shell_view_hwnd(pane))), details || right_strip);
        if let Ok(total) = fv.ItemCount(SVGIO_ALLVIEW) {
            if total > 0 {
                if let Ok((_, last_y)) = item_point(&fv, list, total - 1) {
                    let below = last_y + 18;
                    if below < client_h - 4 {
                        point = (point.0, below);
                    } else {
                        point = ((client_w - 8).max(4), (client_h - 8).max(header_h + 8));
                    }
                }
            }
        }
        if background {
            point.1 = (client_h - 10).max(header_h + 8);
        }
        return Ok(point);
    }
    let Some(index) = index else {
        return Err("click needs an index".to_string());
    };
    if index < 0 {
        return Err("click index is out of range".to_string());
    }
    item_point(&fv, list, index as i32)
}

pub(crate) unsafe fn shell_open(pane: usize, index: usize) -> std::result::Result<Value, String> {
    let rows = crate::rows_at(pane).ok_or_else(|| "the folder view is not ready".to_string())?;
    let total = rows.count_all().unwrap_or(0);
    if index as i32 >= total {
        return Err(format!("row {index} is outside 0..{total}"));
    }
    let (path, _) = rows.label_at(index as i32).map_err(|_| "the row has no path".to_string())?;
    let folder = std::path::Path::new(&path).is_dir();
    if folder {
        let _ = crate::navigate(pane, &path);
    } else {
        let flags = (SVSI_SELECT.0 | SVSI_FOCUSED.0 | SVSI_ENSUREVISIBLE.0 | SVSI_DESELECTOTHERS.0) as u32;
        let _ = rows.select_index(index as i32, flags);
    }
    let here = crate::app(|app| app.s.paths.get(pane).cloned().unwrap_or_default());
    Ok(json!({"path": here, "opened": path, "folder": folder, "kind": "explorer"}))
}

pub(crate) unsafe fn shell_focus(pane: usize, index: Option<i64>, name: Option<&str>, select: bool) -> std::result::Result<Value, String> {
    focus_list(pane);
    let rows = crate::rows_at(pane).ok_or_else(|| "the folder view is not ready".to_string())?;
    let target = if let Some(index) = index {
        index as i32
    } else if let Some(name) = name {
        find_name(&rows, name).ok_or_else(|| format!("no row named {name}"))?
    } else {
        return Err("focus needs an index or a name".to_string());
    };
    let mut flags = (SVSI_FOCUSED.0 | SVSI_ENSUREVISIBLE.0) as u32;
    if select {
        flags |= (SVSI_SELECT.0 | SVSI_DESELECTOTHERS.0) as u32;
    }
    rows.select_index(target, flags).map_err(|_| "the row could not be focused".to_string())?;
    let focus_name = rows.label_at(target).ok().map(|(_, label)| label);
    Ok(json!({"index": target, "name": focus_name, "kind": "explorer", "select": select}))
}

pub(crate) unsafe fn shell_rename(pane: usize) -> std::result::Result<(), String> {
    focus_list(pane);
    let rows = crate::rows_at(pane).ok_or_else(|| "the folder view is not ready".to_string())?;
    let focus = rows.focused().unwrap_or(-1);
    if focus >= 0 {
        let flags = (SVSI_SELECT.0 | SVSI_FOCUSED.0 | SVSI_ENSUREVISIBLE.0) as u32;
        let _ = rows.select_index(focus, flags);
    }
    let _ = rows.rename_focused();
    if shown_rename_edit().0.is_null() {
        let list = shown_hwnd(pane);
        if !list.0.is_null() {
            let _ = PostMessageW(Some(list), WM_KEYDOWN, WPARAM(VK_F2.0 as usize), LPARAM(1));
            let _ = PostMessageW(Some(list), WM_KEYUP, WPARAM(VK_F2.0 as usize), LPARAM(1));
        }
    }
    Ok(())
}

pub(crate) unsafe fn shell_scroll(pane: usize, delta: Option<i32>, index: Option<usize>, name: Option<&str>) -> std::result::Result<Value, String> {
    let fv = crate::view_of::<IFolderView2>(pane).ok_or_else(|| "the folder view is not ready".to_string())?;
    let list = crate::view_list(&fv);
    if let Some(delta) = delta {
        wheel_list(list, if delta < 0 { -120 } else { 120 }, delta.unsigned_abs().max(1) as i32);
    } else {
        let rows = crate::rows_at(pane).ok_or_else(|| "the folder view is not ready".to_string())?;
        let target = if let Some(index) = index {
            index as i32
        } else if let Some(name) = name {
            find_name(&rows, name).ok_or_else(|| format!("no row named {name}"))?
        } else {
            return Err("scroll takes one of delta, index, or name".to_string());
        };
        let flags = (SVSI_ENSUREVISIBLE.0 | SVSI_FOCUSED.0) as u32;
        let _ = rows.select_index(target, flags);
        if crate::is_sys_list(list) {
            let _ = SendMessageW(list, LVM_ENSUREVISIBLE, Some(WPARAM(target as usize)), Some(LPARAM(0)));
        }
    }
    let top = first_visible(&fv, list);
    let focus = crate::rows_at(pane).and_then(|rows| rows.focused().ok()).unwrap_or(-1);
    let total = crate::rows_at(pane).and_then(|rows| rows.count_all().ok()).unwrap_or(0);
    Ok(json!({"top": top, "focus": focus, "total": total, "kind": "explorer"}))
}

pub(crate) unsafe fn shell_toggle_group(pane: usize, id: &str) -> std::result::Result<Value, String> {
    let fv = crate::view_of::<IFolderView2>(pane).ok_or_else(|| "the folder view is not ready".to_string())?;
    let list = crate::view_list(&fv);
    if crate::is_sys_list(list) {
        let groups = shell_groups(list);
        let found = groups.iter().find(|group| {
            group.get("id").and_then(|item| item.as_str()) == Some(id) || group.get("name").and_then(|item| item.as_str()) == Some(id)
        });
        if let Some(group) = found.or_else(|| groups.first()) {
            let gid = group.get("gid").and_then(|item| item.as_i64()).unwrap_or(0) as i32;
            let mut rc = RECT { top: LVGGR_HEADER, ..Default::default() };
            if SendMessageW(list, LVM_GETGROUPRECT, Some(WPARAM(gid as usize)), Some(LPARAM(&mut rc as *mut _ as isize))).0 != 0 {
                let x = (rc.right - 12).max(rc.left + 4);
                let y = (rc.top + rc.bottom) / 2;
                return Ok(json!({"x": x, "y": y, "id": group.get("id").cloned().unwrap_or(json!(id)), "kind": "explorer"}));
            }
        }
    }
    // Win10 hosts DirectUIHWND, which does not answer LVM_GETGROUPRECT. The
    // first group header sits just above the first item.
    let (x, y) = item_point(&fv, list, 0)?;
    let header_h = header_height(header_hwnd(list, shell_view_hwnd(pane)), details_mode(&fv));
    Ok(json!({"x": x.max(24), "y": (y - 18).max(header_h + 6), "id": id, "kind": "explorer"}))
}

pub(crate) unsafe fn chrome_body(pane: usize) -> Value {
    let path = crate::app(|app| app.s.paths.get(pane).cloned().unwrap_or_default());
    let address = crate::pane_ctl(pane, crate::ID_EDIT).map(|hwnd| crate::text_of(hwnd)).unwrap_or_default();
    let filter = crate::pane_ctl(pane, crate::ID_FILTER).map(|hwnd| crate::text_of(hwnd)).unwrap_or_default();
    let focus = GetFocus();
    json!({
        "path": path,
        "address": address,
        "filter": filter,
        "focus_hwnd": if focus.0.is_null() { 0 } else { focus.0 as isize as i64 },
        "focus_class": if focus.0.is_null() { String::new() } else { class_name(focus) },
        "kind": crate::harness::kind_name(crate::pane::native::showing(pane)),
        "theme": if crate::DARK_ON.load(Ordering::Relaxed) { "dark" } else { "light" },
        "native_list": crate::settings::native_list(),
    })
}

pub(crate) unsafe fn apply_theme_name(name: &str) -> std::result::Result<Value, String> {
    let theme = match name.trim().to_ascii_lowercase().as_str() {
        "light" => 1u8,
        "dark" => 2u8,
        "auto" => 0u8,
        _ => return Err("theme must be light, dark, or auto".to_string()),
    };
    crate::app(|app| app.s.theme = theme);
    crate::apply_theme();
    Ok(json!({
        "theme": if crate::DARK_ON.load(Ordering::Relaxed) { "dark" } else { "light" },
        "setting": name,
    }))
}

pub(crate) unsafe fn apply_filter_text(pane: usize, text: &str) -> std::result::Result<Value, String> {
    let Some(edit) = crate::pane_ctl(pane, crate::ID_FILTER) else {
        return Err("the filter box is not open".to_string());
    };
    SetWindowTextW(edit, &HSTRING::from(text)).map_err(|_| "the filter text could not be set".to_string())?;
    crate::apply_filter(pane);
    Ok(json!({"filter": text, "kind": crate::harness::kind_name(crate::pane::native::showing(pane))}))
}

pub(crate) unsafe fn refresh_pane(pane: usize) {
    if crate::pane::native::showing(pane) {
        crate::pane::native::reload(pane);
        return;
    }
    if let Some(sv) = crate::view_of::<IShellView>(pane) {
        let _ = sv.Refresh();
    }
}

unsafe fn item_point(fv: &IFolderView2, list: HWND, index: i32) -> std::result::Result<(i32, i32), String> {
    let total = fv.ItemCount(SVGIO_ALLVIEW).unwrap_or(0);
    if index < 0 || index >= total {
        return Err(format!("row {index} is outside 0..{total}"));
    }
    let _ = fv.SelectItem(index, SVSI_ENSUREVISIBLE.0 as u32);
    if crate::is_sys_list(list) {
        let _ = SendMessageW(list, LVM_ENSUREVISIBLE, Some(WPARAM(index as usize)), Some(LPARAM(0)));
        let mut rc = RECT { left: LVIR_SELECTBOUNDS, ..Default::default() };
        if SendMessageW(list, LVM_GETITEMRECT, Some(WPARAM(index as usize)), Some(LPARAM(&mut rc as *mut _ as isize))).0 == 0 {
            rc.left = LVIR_BOUNDS;
            if SendMessageW(list, LVM_GETITEMRECT, Some(WPARAM(index as usize)), Some(LPARAM(&mut rc as *mut _ as isize))).0 == 0 {
                return Err("the row has no cell".to_string());
            }
        }
        let y = (rc.top + rc.bottom) / 2;
        return Ok(((rc.left + rc.right) / 2, y.max(1)));
    }
    let pidl = fv.Item(index).map_err(|_| "the row has no item".to_string())?;
    let positioned = fv.cast::<IFolderView>().ok().and_then(|view| view.GetItemPosition(pidl).ok());
    CoTaskMemFree(Some(pidl as _));
    let view = fv.cast::<IShellView>().and_then(|sv| sv.GetWindow()).unwrap_or_default();
    let header_h = header_height(header_hwnd(list, view), details_mode(fv));
    if let Some(mut pt) = positioned {
        if !view.0.is_null() {
            let _ = ClientToScreen(view, &mut pt);
            let _ = ScreenToClient(list, &mut pt);
        }
        let mut y = pt.y + 8;
        // A failed or header-relative hit must not land on the column header.
        if y < header_h + 2 {
            y = header_h + 10;
        }
        return Ok((pt.x.max(8) + 8, y));
    }
    let top = first_visible(fv, list).max(0);
    let row_h = 22;
    let y = header_h + (index - top).max(0) * row_h + row_h / 2;
    Ok((36, y))
}

unsafe fn item0_y(fv: &IFolderView2, list: HWND) -> i32 {
    if fv.ItemCount(SVGIO_ALLVIEW).unwrap_or(0) <= 0 {
        return 0;
    }
    if crate::is_sys_list(list) {
        let mut rc = RECT { left: LVIR_BOUNDS, ..Default::default() };
        if SendMessageW(list, LVM_GETITEMRECT, Some(WPARAM(0)), Some(LPARAM(&mut rc as *mut _ as isize))).0 != 0 {
            return rc.top;
        }
    }
    let Ok(pidl) = fv.Item(0) else { return 0 };
    let mut pt = fv.cast::<IFolderView>().ok().and_then(|view| view.GetItemPosition(pidl).ok()).unwrap_or_default();
    CoTaskMemFree(Some(pidl as _));
    let view = fv.cast::<IShellView>().and_then(|sv| sv.GetWindow()).unwrap_or_default();
    if !view.0.is_null() && !list.0.is_null() {
        let _ = ClientToScreen(view, &mut pt);
        let _ = ScreenToClient(list, &mut pt);
    }
    pt.y
}

unsafe fn scroll_pos(list: HWND, view: HWND) -> i32 {
    let bar = find_vert_scrollbar(view).or_else_hwnd(|| find_vert_scrollbar(list));
    if !bar.0.is_null() {
        let mut info = SCROLLINFO { cbSize: std::mem::size_of::<SCROLLINFO>() as u32, fMask: SIF_ALL, ..Default::default() };
        if GetScrollInfo(bar, SB_CTL, &mut info).is_ok() {
            return info.nPos;
        }
    }
    for root in [list, view] {
        if root.0.is_null() {
            continue;
        }
        let mut info = SCROLLINFO { cbSize: std::mem::size_of::<SCROLLINFO>() as u32, fMask: SIF_ALL, ..Default::default() };
        if GetScrollInfo(root, SB_VERT, &mut info).is_ok() && info.nPos > 0 {
            return info.nPos;
        }
    }
    0
}

unsafe fn find_vert_scrollbar(root: HWND) -> HWND {
    if root.0.is_null() {
        return HWND::default();
    }
    let mut found = HWND::default();
    let _ = EnumChildWindows(Some(root), Some(enum_vert_scrollbar), LPARAM(&mut found as *mut HWND as isize));
    found
}

unsafe extern "system" fn enum_vert_scrollbar(hwnd: HWND, lp: LPARAM) -> BOOL {
    let slot = &mut *(lp.0 as *mut HWND);
    if class_name(hwnd) != "ScrollBar" || !IsWindowVisible(hwnd).as_bool() {
        return BOOL(1);
    }
    let mut rc = RECT::default();
    if GetWindowRect(hwnd, &mut rc).is_err() {
        return BOOL(1);
    }
    if (rc.bottom - rc.top) > (rc.right - rc.left) {
        *slot = hwnd;
        return BOOL(0);
    }
    BOOL(1)
}

unsafe fn first_visible(fv: &IFolderView2, list: HWND) -> i32 {
    if crate::is_sys_list(list) {
        let top = SendMessageW(list, LVM_GETTOPINDEX, None, None).0 as i32;
        if top >= 0 {
            return top;
        }
    }
    fv.GetVisibleItem(0, true).ok().filter(|index| *index >= 0).unwrap_or(0)
}

unsafe fn details_mode(fv: &IFolderView2) -> bool {
    let (mut mode, mut icon) = (FOLDERVIEWMODE(0), 0);
    let _ = fv.GetViewModeAndIconSize(&mut mode, &mut icon);
    view_name(mode.0, icon) == "details"
}

unsafe fn header_hwnd(list: HWND, view: HWND) -> HWND {
    if crate::is_sys_list(list) {
        let header = HWND(SendMessageW(list, LVM_GETHEADER, None, None).0 as _);
        if !header.0.is_null() {
            return header;
        }
    }
    find_class(list, "SysHeader32", 0).or_else_hwnd(|| find_class(view, "SysHeader32", 0))
}

trait OrElseHwnd {
    fn or_else_hwnd(self, other: impl FnOnce() -> HWND) -> HWND;
}

impl OrElseHwnd for HWND {
    fn or_else_hwnd(self, other: impl FnOnce() -> HWND) -> HWND {
        if self.0.is_null() { other() } else { self }
    }
}

unsafe fn find_class(parent: HWND, class: &str, depth: u8) -> HWND {
    if parent.0.is_null() || depth > 8 {
        return HWND::default();
    }
    if class_name(parent) == class {
        return parent;
    }
    let mut after = None;
    loop {
        let Ok(child) = FindWindowExW(Some(parent), after, PCWSTR::null(), PCWSTR::null()) else {
            break;
        };
        if child.0.is_null() {
            break;
        }
        let found = find_class(child, class, depth + 1);
        if !found.0.is_null() {
            return found;
        }
        after = Some(child);
    }
    HWND::default()
}

unsafe fn header_height(header: HWND, details: bool) -> i32 {
    if !header.0.is_null() && IsWindowVisible(header).as_bool() {
        let mut rc = RECT::default();
        if GetClientRect(header, &mut rc).is_ok() {
            let h = (rc.bottom - rc.top).max(0);
            if h > 0 {
                return h;
            }
        }
    }
    if details { 24 } else { 0 }
}

unsafe fn client_size(hwnd: HWND) -> (i32, i32) {
    let mut rc = RECT::default();
    if hwnd.0.is_null() || GetClientRect(hwnd, &mut rc).is_err() {
        return (0, 0);
    }
    (rc.right - rc.left, rc.bottom - rc.top)
}

unsafe fn columns_right(list: HWND, header: HWND) -> i32 {
    if crate::is_sys_list(list) && !header.0.is_null() {
        let n = SendMessageW(header, crate::HDM_GETITEMCOUNT, None, None).0.max(0) as i32;
        let mut right = 0;
        for index in 0..n {
            right += SendMessageW(list, LVM_GETCOLUMNWIDTH, Some(WPARAM(index as usize)), None).0 as i32;
        }
        if right > 0 {
            return right;
        }
    }
    if !header.0.is_null() {
        let mut rc = RECT::default();
        if GetClientRect(header, &mut rc).is_ok() {
            return (rc.right - rc.left).max(0);
        }
    }
    0
}

unsafe fn sort_now(fv: &IFolderView2) -> (&'static str, &'static str) {
    let n = fv.GetSortColumnCount().unwrap_or(0).max(0) as usize;
    if n == 0 {
        return ("name", "asc");
    }
    let mut cols = vec![SORTCOLUMN::default(); n];
    if fv.GetSortColumns(&mut cols).is_err() {
        return ("name", "asc");
    }
    let dir = if cols[0].direction.0 < 0 { "desc" } else { "asc" };
    (sort_id(cols[0].propkey), dir)
}

unsafe fn group_now(fv: &IFolderView2) -> String {
    let mut key = PROPERTYKEY::default();
    let mut asc = BOOL(0);
    if fv.GetGroupBy(&mut key, Some(&mut asc)).is_err() {
        return "none".to_string();
    }
    if key.pid == 0 {
        return "none".to_string();
    }
    sort_id(key).to_string()
}

unsafe fn shell_groups(list: HWND) -> Vec<Value> {
    if !crate::is_sys_list(list) {
        return Vec::new();
    }
    let n = SendMessageW(list, LVM_GETGROUPCOUNT, None, None).0.max(0) as i32;
    let mut out = Vec::new();
    for index in 0..n {
        let mut header = [0u16; 128];
        let mut info = LVGROUP {
            cbSize: std::mem::size_of::<LVGROUP>() as u32,
            mask: LVGROUP_MASK(LVGF_HEADER | LVGF_STATE | LVGF_GROUPID),
            stateMask: LIST_VIEW_GROUP_STATE_FLAGS(LVGS_COLLAPSED),
            pszHeader: PWSTR(header.as_mut_ptr()),
            cchHeader: header.len() as i32,
            ..Default::default()
        };
        if SendMessageW(list, LVM_GETGROUPINFOBYINDEX, Some(WPARAM(index as usize)), Some(LPARAM(&mut info as *mut _ as isize))).0 == -1 {
            continue;
        }
        let name = String::from_utf16_lossy(&header[..header.iter().position(|&c| c == 0).unwrap_or(0)]);
        let collapsed = info.state.0 & LVGS_COLLAPSED != 0;
        out.push(json!({
            "id": info.iGroupId.to_string(),
            "gid": info.iGroupId,
            "name": name,
            "collapsed": collapsed,
        }));
    }
    out
}

unsafe fn rename_body() -> Value {
    let edit = shown_rename_edit();
    if edit.0.is_null() {
        return json!({"open": false, "text": ""});
    }
    json!({"open": true, "text": crate::text_of(edit), "hwnd": edit.0 as isize as i64})
}

unsafe fn find_name(rows: &crate::FolderRows, name: &str) -> Option<i32> {
    let total = rows.count_all().ok()?;
    for index in 0..total {
        if let Ok((_, label)) = rows.label_at(index) {
            if label.eq_ignore_ascii_case(name) {
                return Some(index);
            }
        }
    }
    None
}

unsafe fn wheel_list(list: HWND, notch: i32, times: i32) {
    if list.0.is_null() {
        return;
    }
    let mut pt = POINT { x: 8, y: 24 };
    let _ = ClientToScreen(list, &mut pt);
    let lp = ((pt.y as u16 as u32) << 16) | (pt.x as u16 as u32);
    for _ in 0..times.max(1) {
        let wp = (((notch as i16 as u16) as u32) << 16) as usize;
        let _ = PostMessageW(Some(list), WM_MOUSEWHEEL, WPARAM(wp), LPARAM(lp as isize));
    }
}

#[cfg(test)]
mod tests {
    use super::{empty_point, group_name, sort_id, view_name};
    use crate::folderview::{PKEY_DateModified, PKEY_ItemNameDisplay, PKEY_Size};

    #[test]
    fn shell_view_names_match_the_harness_modes() {
        assert_eq!(view_name(4, 16), "details");
        assert_eq!(view_name(3, 16), "list");
        assert_eq!(view_name(6, 48), "tiles");
        assert_eq!(view_name(1, 48), "medium");
        assert_eq!(view_name(1, 96), "large");
        assert_eq!(view_name(1, 256), "extra");
        assert_eq!(view_name(5, 256), "extra");
    }

    #[test]
    fn sort_ids_follow_the_shell_property_keys() {
        assert_eq!(sort_id(PKEY_ItemNameDisplay), "name");
        assert_eq!(sort_id(PKEY_DateModified), "date");
        assert_eq!(sort_id(PKEY_Size), "size");
    }

    #[test]
    fn group_text_maps_to_the_view_menu_keys() {
        assert_eq!(group_name(""), "none");
        assert_eq!(group_name("none"), "none");
        assert_eq!(group_name("{B725F130-47EF-101A-A5F1-02608C9EEBAC}/10=1"), "name");
        assert_eq!(group_name("{B725F130-47EF-101A-A5F1-02608C9EEBAC}/14=1"), "date");
        assert_eq!(group_name("{B725F130-47EF-101A-A5F1-02608C9EEBAC}/12=-1"), "size");
    }

    #[test]
    fn details_empty_click_prefers_the_strip_past_the_last_column() {
        let (x, y) = empty_point(800, 600, 24, 530, true);
        assert!(x > 530, "x={x}");
        assert!(y > 24, "y={y}");
        let (x, _) = empty_point(400, 600, 0, 0, false);
        assert!(x >= 390, "x={x}");
    }
}
