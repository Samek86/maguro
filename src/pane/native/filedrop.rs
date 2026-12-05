//! Drop target for the drawn list.
//!
//! OLE delivers a drop to the window under the pointer. The list covers the
//! pane, so the pane's target and the hidden Explorer view never see it.
//! `RegisterDragDrop` on the list window uses `AskDrop`
//! with a small inner target: hit-testing, the row highlight, the drag image,
//! and shell fallthrough. Copy and move stay on the worker `IFileOperation`
//! path. This module does not start a second one.

use crate::imports::*;
use super::drag::DragData;
use super::super::view::{drop_row, DropRow, DropRowItem};
use super::win::{self, DropFacts};

const PROP: PCWSTR = windows::core::w!("MaguroNativeDrop");

thread_local! {
    static HELD: RefCell<Option<Held>> = const { RefCell::new(None) };
}

struct Held {
    data: DragData,
    target: IDropTarget,
    point: POINTL,
    key: MODIFIERKEYS_FLAGS,
    allowed: u32,
    report: DropReport,
}

type DropEnd<T> = std::result::Result<T, String>;

/// What the harness reports after DragEnter, and after Drop.
pub(crate) struct DropReport {
    pub native: bool,
    pub effect: u32,
    pub dest: String,
    pub hot: String,
    pub kind: &'static str,
    pub selected: Vec<String>,
    pub dropped: bool,
}

pub(crate) enum DropAim {
    Index(usize),
    Name(String),
    /// Client coordinates. Does not scroll a row into view.
    At { x: i32, y: i32 },
}

/// Register while the list is showing. Revoke when it is hidden or destroyed.
/// A second show does not register again.
pub(crate) unsafe fn sync_drop_target(hwnd: HWND, show: bool) {
    if hwnd.0.is_null() || !IsWindow(Some(hwnd)).as_bool() {
        return;
    }
    if !show {
        revoke(hwnd);
        return;
    }
    if registered(hwnd) {
        return;
    }
    let Some(pane) = win::list_pane(hwnd) else { return };
    let Some(slot) = crate::app(|a| a.panes.get(pane).and_then(|p| p.as_ref()).map(|p| p.slot.clone())) else { return };
    let helper = CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER).ok();
    let inner: IDropTarget = NativeInner { hwnd, helper, cache_key: Cell::new(i64::MIN), cache_row: RefCell::new(DropRow::Here) }.into();
    let Some(target) = crate::shell::register_native_list(hwnd, slot, inner) else { return };
    let _ = SetPropW(hwnd, PROP, Some(HANDLE(1 as *mut core::ffi::c_void)));
    win::store_drop_target(hwnd, Some(target));
}

pub(crate) unsafe fn revoke(hwnd: HWND) {
    if hwnd.0.is_null() {
        return;
    }
    win::end_drag_scroll(hwnd);
    win::set_drop_hot(hwnd, None);
    if !registered(hwnd) && GetPropW(hwnd, windows::core::w!("MaguroAskDrop")).0.is_null() {
        win::store_drop_target(hwnd, None);
        return;
    }
    let _ = RevokeDragDrop(hwnd);
    let _ = RemovePropW(hwnd, PROP);
    let _ = RemovePropW(hwnd, windows::core::w!("MaguroAskDrop"));
    win::store_drop_target(hwnd, None);
}

pub(crate) fn registered(hwnd: HWND) -> bool {
    !hwnd.0.is_null() && unsafe { !GetPropW(hwnd, PROP).0.is_null() }
}

/// The row under a screen point while this pane is drawing the list.
/// Misses are the current folder, the same answer as an empty Explorer hit.
pub(crate) fn native_drop_row(pane: usize, screen: POINT) -> DropRow {
    let hwnd = win::list_hwnd(pane);
    let facts = win::drop_facts(hwnd, screen);
    let attr = facts.view.and_then(|_| (!facts.path.is_empty()).then(|| unsafe { shell_attr(&facts.path) })).flatten();
    classify_hit(&facts, attr)
}

/// `C:\WORK\CARGO_TARGET\native-drop` and `list-bench` only.
pub(crate) fn rooted(path: &str) -> bool {
    let Ok(abs) = std::path::absolute(path) else { return false };
    let text = abs.to_string_lossy().replace('/', "\\");
    let mut lower = text.trim_end_matches(['\\', '/']).to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix(r"\\?\") {
        lower = rest.to_string();
    }
    const ROOTS: &[&str] = &[
        r"c:\work\cargo_target\native-drop",
        r"c:\work\cargo_target\list-bench",
        r"c:\work\cargo_target\native-drag-autoscroll",
    ];
    ROOTS.iter().any(|root| lower == *root || lower.starts_with(&format!(r"{root}\")))
}

pub(crate) unsafe fn channel_drop_begin(hwnd: HWND, aim: DropAim, paths: &[String], copy: bool) -> DropEnd<DropReport> {
    channel_drop_end(hwnd);
    let live = enter(hwnd, aim, paths, copy)?;
    let report = live.report.clone_bits();
    HELD.with(|cell| *cell.borrow_mut() = Some(live));
    Ok(report)
}

pub(crate) unsafe fn channel_drop_end(hwnd: HWND) {
    let held = HELD.with(|cell| cell.borrow_mut().take());
    let Some(held) = held else { return };
    let _ = held.target.DragLeave();
    win::set_drop_hot(hwnd, None);
}

/// DragOver at a client point while a harness drag is already held.
pub(crate) unsafe fn channel_drop_at(hwnd: HWND, x: i32, y: i32) -> DropEnd<DropReport> {
    let held = HELD.with(|cell| cell.borrow_mut().take());
    let Some(mut held) = held else { return Err("no drag is held".to_string()) };
    let Some(screen) = win::client_to_screen_point(hwnd, x, y) else {
        HELD.with(|cell| *cell.borrow_mut() = Some(held));
        return Err("the point is not on the list".to_string());
    };
    let point = POINTL { x: screen.x, y: screen.y };
    let mut effect = DROPEFFECT(held.allowed);
    if let Err(err) = held.target.DragOver(held.key, point, &mut effect) {
        HELD.with(|cell| *cell.borrow_mut() = Some(held));
        return Err(err.message().to_string());
    }
    held.point = point;
    let report = report_at(hwnd, screen, effect.0);
    held.report = report.clone_bits();
    let out = report.clone_bits();
    HELD.with(|cell| *cell.borrow_mut() = Some(held));
    Ok(out)
}

pub(crate) unsafe fn channel_drop_commit(hwnd: HWND, aim: DropAim, paths: &[String], copy: bool) -> DropEnd<DropReport> {
    channel_drop_end(hwnd);
    let live = enter(hwnd, aim, paths, copy)?;
    if live.report.effect == DROPEFFECT_NONE.0 {
        let _ = live.target.DragLeave();
        return Err("the list refused the drop".to_string());
    }
    let mut effect = DROPEFFECT(live.report.effect);
    let point = live.point;
    let key = live.key;
    live.target.Drop(&live.data.data, key, point, &mut effect).map_err(|err| err.message().to_string())?;
    let mut report = live.report.clone_bits();
    report.effect = effect.0;
    report.dropped = true;
    let _ = live;
    Ok(report)
}

unsafe fn enter(hwnd: HWND, aim: DropAim, paths: &[String], copy: bool) -> DropEnd<Held> {
    if paths.is_empty() {
        return Err("dropon needs the test files".to_string());
    }
    if paths.iter().any(|path| !rooted(path)) {
        return Err("a drop file is outside the test folders".to_string());
    }
    if !showing_hwnd(hwnd) {
        return Err("native list is not showing".to_string());
    }
    sync_drop_target(hwnd, true);
    let Some(target) = win::clone_drop_target(hwnd) else { return Err("the list has no drop target".to_string()) };
    let screen = match &aim {
        DropAim::At { x, y } => win::client_to_screen_point(hwnd, *x, *y).ok_or_else(|| "the point is not on the list".to_string())?,
        DropAim::Index(index) => {
            let count = win::row_count_of(hwnd).ok_or_else(|| "native list is not showing".to_string())?;
            if *index >= count {
                return Err(format!("row {index} is outside 0..{count}"));
            }
            win::row_screen_point(hwnd, *index).ok_or_else(|| "the row has no cell".to_string())?
        }
        DropAim::Name(name) => {
            let view = win::view_named(hwnd, name).ok_or_else(|| format!("no row named {name}"))?;
            win::row_screen_point(hwnd, view).ok_or_else(|| "the row has no cell".to_string())?
        }
    };
    let facts = win::drop_facts(hwnd, screen);
    if !rooted(&facts.current) {
        return Err("the pane folder is outside the test folders".to_string());
    }
    let parent = parent_of(paths[0].as_str()).ok_or_else(|| "the test file has no folder".to_string())?;
    if paths.iter().any(|path| parent_of(path).as_deref() != Some(parent.as_str())) {
        return Err("the test files are not in one folder".to_string());
    }
    let Some(data) = drag_data_for(&parent, paths, hwnd) else { return Err("the shell data object was not created".to_string()) };
    let point = POINTL { x: screen.x, y: screen.y };
    let mut bits = MK_LBUTTON.0;
    if copy {
        bits |= MK_CONTROL.0;
    }
    let key = MODIFIERKEYS_FLAGS(bits);
    let allowed = (DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK).0;
    let mut effect = DROPEFFECT(allowed);
    target.DragEnter(&data.data, key, point, &mut effect).map_err(|err| err.message().to_string())?;
    if let Err(err) = target.DragOver(key, point, &mut effect) {
        let _ = target.DragLeave();
        return Err(err.message().to_string());
    }
    let row = native_drop_row(win::list_pane(hwnd).unwrap_or(0), screen);
    let dest = match &row {
        DropRow::Folder(path) => path.clone(),
        DropRow::Here | DropRow::Shell => facts.current.clone(),
    };
    if !rooted(&dest) {
        let _ = target.DragLeave();
        return Err("the destination is outside the test folders".to_string());
    }
    let pane = win::list_pane(hwnd).unwrap_or(0);
    let selected = super::selected_paths(pane, 50).unwrap_or_default().into_iter().map(|(path, _)| file_name(&path)).collect();
    let report = DropReport {
        native: super::showing(pane),
        effect: effect.0,
        dest,
        hot: hot_name(hwnd),
        kind: kind_name(&row),
        selected,
        dropped: false,
    };
    Ok(Held { data, target, point, key, allowed, report })
}

fn report_at(hwnd: HWND, screen: POINT, effect: u32) -> DropReport {
    let facts = win::drop_facts(hwnd, screen);
    let row = native_drop_row(win::list_pane(hwnd).unwrap_or(0), screen);
    let dest = match &row {
        DropRow::Folder(path) => path.clone(),
        DropRow::Here | DropRow::Shell => facts.current.clone(),
    };
    let pane = win::list_pane(hwnd).unwrap_or(0);
    let selected = super::selected_paths(pane, 50).unwrap_or_default().into_iter().map(|(path, _)| file_name(&path)).collect();
    DropReport {
        native: super::showing(pane),
        effect,
        dest,
        hot: hot_name(hwnd),
        kind: kind_name(&row),
        selected,
        dropped: false,
    }
}

fn drag_data_for(folder: &str, paths: &[String], owner: HWND) -> Option<DragData> {
    unsafe { super::drag::drag_data(folder, paths, owner) }
}

fn showing_hwnd(hwnd: HWND) -> bool {
    win::list_pane(hwnd).is_some_and(|pane| super::showing(pane))
}

fn parent_of(path: &str) -> Option<String> {
    let trimmed = path.trim_end_matches(['\\', '/']);
    trimmed.rsplit_once(['\\', '/']).map(|(parent, _)| parent.to_string()).filter(|parent| !parent.is_empty())
}

fn file_name(path: &str) -> String {
    path.trim_end_matches(['\\', '/']).rsplit(['\\', '/']).next().unwrap_or(path).to_string()
}

fn hot_name(hwnd: HWND) -> String {
    win::drop_hot_name(hwnd)
}

fn kind_name(row: &DropRow) -> &'static str {
    match row {
        DropRow::Here => "here",
        DropRow::Folder(_) => "folder",
        DropRow::Shell => "shell",
    }
}

impl DropReport {
    fn clone_bits(&self) -> Self {
        Self {
            native: self.native,
            effect: self.effect,
            dest: self.dest.clone(),
            hot: self.hot.clone(),
            kind: self.kind,
            selected: self.selected.clone(),
            dropped: self.dropped,
        }
    }
}

/// One row, from the listing and, when the shell has answered, its attributes.
pub(crate) fn item_from_facts(path: &str, is_dir: bool, attr: Option<u32>) -> DropRowItem {
    if let Some(attr) = attr {
        let folder = (crate::real_folder(attr) && attr & SFGAO_FILESYSTEM.0 != 0 && crate::is_fs(path)).then(|| path.to_string());
        let drop_target = attr & SFGAO_DROPTARGET.0 != 0 || (attr & SFGAO_FOLDER.0 != 0 && !crate::real_folder(attr));
        return DropRowItem { folder, drop_target };
    }
    if is_dir && crate::is_fs(path) {
        return DropRowItem { folder: Some(path.to_string()), drop_target: true };
    }
    let ext = std::path::Path::new(path).extension().and_then(|ext| ext.to_str()).unwrap_or("").to_ascii_lowercase();
    let shellish = matches!(ext.as_str(), "zip" | "cab" | "lnk" | "exe" | "msi" | "library-ms");
    DropRowItem { folder: None, drop_target: shellish }
}

pub(crate) fn classify_hit(facts: &DropFacts, attr: Option<u32>) -> DropRow {
    if !facts.on_list {
        return drop_row(None);
    }
    if facts.view.is_none() {
        return DropRow::Here;
    }
    if facts.path.is_empty() {
        return DropRow::Shell;
    }
    let item = item_from_facts(&facts.path, facts.is_dir, attr);
    drop_row(Some(&[item]))
}

/// The cursor effect. A folder into itself is refused. A shell row still offers
/// an effect so Drop can forward to that item.
pub(crate) fn list_effect(dropm: u8, ctrl: bool, shift: bool, alt: bool, allowed: u32, srcs: &[String], row: &DropRow, current: &str) -> u32 {
    if alt || (ctrl && shift) {
        return if allowed & DROPEFFECT_LINK.0 != 0 { DROPEFFECT_LINK.0 } else { DROPEFFECT_NONE.0 };
    }
    if matches!(row, DropRow::Shell) || srcs.is_empty() {
        return plain_effect(dropm, ctrl, shift, allowed);
    }
    let dst = match row {
        DropRow::Folder(path) => path.as_str(),
        DropRow::Here => current,
        DropRow::Shell => return plain_effect(dropm, ctrl, shift, allowed),
    };
    if !crate::is_fs(dst) {
        return DROPEFFECT_NONE.0;
    }
    if crate::drops_into_itself(srcs, dst) {
        return DROPEFFECT_NONE.0;
    }
    let same = crate::same_volume(srcs, dst);
    match crate::drop_choice(dropm, ctrl, shift, alt, allowed, same, false) {
        Some(mv) => match crate::drop_plan(srcs, dst, mv) {
            crate::DropPlan::Run => {
                if mv { DROPEFFECT_MOVE.0 } else { DROPEFFECT_COPY.0 }
            }
            crate::DropPlan::Refuse => DROPEFFECT_NONE.0,
            crate::DropPlan::Shell => plain_effect(dropm, ctrl, shift, allowed),
        },
        None => DROPEFFECT_NONE.0,
    }
}

fn plain_effect(dropm: u8, ctrl: bool, shift: bool, allowed: u32) -> u32 {
    if shift && allowed & DROPEFFECT_MOVE.0 != 0 {
        return DROPEFFECT_MOVE.0;
    }
    if (ctrl || dropm == 1) && allowed & DROPEFFECT_COPY.0 != 0 {
        return DROPEFFECT_COPY.0;
    }
    if !ctrl && allowed & DROPEFFECT_MOVE.0 != 0 {
        return DROPEFFECT_MOVE.0;
    }
    if allowed & DROPEFFECT_COPY.0 != 0 {
        return DROPEFFECT_COPY.0;
    }
    if allowed & DROPEFFECT_LINK.0 != 0 {
        DROPEFFECT_LINK.0
    } else {
        DROPEFFECT_NONE.0
    }
}

/// Highlight only a folder row the drop can land on. Selection is not an input.
pub(crate) fn hot_view(view: Option<usize>, row: &DropRow, effect: u32) -> Option<usize> {
    if effect == DROPEFFECT_NONE.0 {
        return None;
    }
    match row {
        DropRow::Folder(_) => view,
        DropRow::Here | DropRow::Shell => None,
    }
}

unsafe fn shell_attr(path: &str) -> Option<u32> {
    if path.is_empty() || !crate::is_fs(path) {
        return None;
    }
    let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path), None).ok()?;
    item.GetAttributes(SFGAO_FOLDER | SFGAO_STREAM | SFGAO_FILESYSTEM | SFGAO_DROPTARGET).ok().map(|flags| flags.0)
}

unsafe fn bind_target(path: &str) -> Option<IDropTarget> {
    if path.is_empty() {
        return None;
    }
    let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path), None).ok()?;
    item.BindToHandler(None, &BHID_SFUIObject).ok()
}

fn bind_path(facts: &DropFacts, row: &DropRow) -> String {
    match row {
        DropRow::Folder(path) => path.clone(),
        DropRow::Shell if !facts.path.is_empty() => facts.path.clone(),
        DropRow::Shell | DropRow::Here => facts.current.clone(),
    }
}

#[implement(IDropTarget)]
struct NativeInner {
    hwnd: HWND,
    helper: Option<IDropTargetHelper>,
    cache_key: Cell<i64>,
    cache_row: RefCell<DropRow>,
}

impl NativeInner {
    unsafe fn place(&self, screen: POINT) -> (DropFacts, DropRow) {
        let facts = win::drop_facts(self.hwnd, screen);
        let epoch = win::drop_epoch(self.hwnd);
        let key = if facts.on_list { super::drag_scroll::cache_key(epoch, facts.view) } else { i64::MIN };
        if key != i64::MIN && self.cache_key.get() == key {
            return (facts, self.cache_row.borrow().clone());
        }
        let attr = facts.view.filter(|_| !facts.path.is_empty()).and_then(|_| shell_attr(&facts.path));
        let row = classify_hit(&facts, attr);
        self.cache_key.set(key);
        *self.cache_row.borrow_mut() = row.clone();
        (facts, row)
    }

    unsafe fn offer(&self, key: MODIFIERKEYS_FLAGS, screen: POINT, effect: *mut DROPEFFECT) -> u32 {
        let (facts, row) = self.place(screen);
        let allowed = if effect.is_null() { DROPEFFECT_COPY.0 | DROPEFFECT_MOVE.0 | DROPEFFECT_LINK.0 } else { (*effect).0 };
        let (ctrl, shift, alt) = crate::basket::drag_modifiers(key);
        let dropm = crate::app(|a| a.s.dropm);
        let srcs = win::drop_sources(self.hwnd);
        let chosen = list_effect(dropm, ctrl, shift, alt, allowed, &srcs, &row, &facts.current);
        let hot = hot_view(facts.view, &row, chosen);
        win::set_drop_hot(self.hwnd, hot);
        if !effect.is_null() {
            *effect = DROPEFFECT(chosen);
        }
        chosen
    }

    fn forget(&self) {
        self.cache_key.set(i64::MIN);
        *self.cache_row.borrow_mut() = DropRow::Here;
    }
}

impl IDropTarget_Impl for NativeInner_Impl {
    fn DragEnter(&self, data: Ref<IDataObject>, key: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        unsafe {
            self.forget();
            let srcs = crate::drop_fs_paths(&data);
            win::set_drop_sources(self.hwnd, srcs);
            let allowed = if effect.is_null() { DROPEFFECT_COPY.0 | DROPEFFECT_MOVE.0 | DROPEFFECT_LINK.0 } else { (*effect).0 };
            let chosen = self.offer(key, POINT { x: pt.x, y: pt.y }, effect);
            win::note_drag_scroll(self.hwnd, pt.x, pt.y, key.0, allowed);
            if let Some(helper) = &self.helper {
                let _ = helper.DragEnter(self.hwnd, data.as_ref(), &POINT { x: pt.x, y: pt.y }, DROPEFFECT(chosen));
            }
        }
        Ok(())
    }

    fn DragOver(&self, key: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        unsafe {
            let allowed = if effect.is_null() { DROPEFFECT_COPY.0 | DROPEFFECT_MOVE.0 | DROPEFFECT_LINK.0 } else { (*effect).0 };
            let chosen = self.offer(key, POINT { x: pt.x, y: pt.y }, effect);
            win::note_drag_scroll(self.hwnd, pt.x, pt.y, key.0, allowed);
            if let Some(helper) = &self.helper {
                let _ = helper.DragOver(&POINT { x: pt.x, y: pt.y }, DROPEFFECT(chosen));
            }
        }
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        unsafe {
            self.forget();
            win::end_drag_scroll(self.hwnd);
            win::set_drop_sources(self.hwnd, Vec::new());
            win::set_drop_hot(self.hwnd, None);
            if let Some(helper) = &self.helper {
                let _ = helper.DragLeave();
            }
        }
        Ok(())
    }

    fn Drop(&self, data: Ref<IDataObject>, key: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        unsafe {
            // AskDrop calls Drop only when it did not take the copy or move:
            // right button, a shortcut, a shell row, or items that are not files.
            // The item menu is not opened here. End the scroll first so place()
            // cannot keep a row from before the last scroll step.
            win::end_drag_scroll(self.hwnd);
            let screen = POINT { x: pt.x, y: pt.y };
            let (facts, row) = self.place(screen);
            let path = bind_path(&facts, &row);
            self.forget();
            win::set_drop_sources(self.hwnd, Vec::new());
            win::set_drop_hot(self.hwnd, None);
            if let (Some(obj), Some(target)) = (data.as_ref(), bind_target(&path)) {
                let mut eff = if effect.is_null() { DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK } else { *effect };
                if target.DragEnter(obj, key, *pt, &mut eff).is_ok() {
                    let _ = target.Drop(obj, key, *pt, &mut eff);
                } else {
                    eff = DROPEFFECT_NONE;
                }
                if !effect.is_null() {
                    *effect = eff;
                }
            } else if !effect.is_null() {
                *effect = DROPEFFECT_NONE;
            }
            if let Some(helper) = &self.helper {
                let shown = if effect.is_null() { DROPEFFECT_NONE } else { *effect };
                let _ = helper.Drop(data.as_ref(), &POINT { x: pt.x, y: pt.y }, shown);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{classify_hit, hot_view, item_from_facts, list_effect, rooted, DropFacts};
    use crate::pane::view::{DropRow, DropRowItem};
    use windows::Win32::System::Ole::{DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, DROPEFFECT_NONE};
    use windows::Win32::System::SystemServices::{SFGAO_DROPTARGET, SFGAO_FILESYSTEM, SFGAO_FOLDER, SFGAO_STREAM};

    const ANY: u32 = DROPEFFECT_COPY.0 | DROPEFFECT_MOVE.0 | DROPEFFECT_LINK.0;

    fn facts(on_list: bool, path: &str, is_dir: bool) -> DropFacts {
        DropFacts {
            on_list,
            current: r"C:\work".into(),
            view: on_list.then_some(1),
            path: path.to_string(),
            is_dir,
        }
    }

    #[test]
    fn a_hit_is_here_a_folder_or_the_shell() {
        let file_attr = SFGAO_FILESYSTEM.0 | SFGAO_STREAM.0;
        let dir_attr = SFGAO_FOLDER.0 | SFGAO_FILESYSTEM.0 | SFGAO_DROPTARGET.0;
        let zip_attr = SFGAO_FOLDER.0 | SFGAO_STREAM.0 | SFGAO_FILESYSTEM.0 | SFGAO_DROPTARGET.0;
        assert_eq!(classify_hit(&facts(false, "", false), None), DropRow::Here, "point not on the list");
        assert_eq!(classify_hit(&DropFacts { view: None, path: String::new(), is_dir: false, ..facts(true, "", false) }, None), DropRow::Here, "empty space");
        assert_eq!(classify_hit(&facts(true, r"C:\work\a.txt", false), Some(file_attr)), DropRow::Here);
        assert_eq!(classify_hit(&facts(true, r"C:\work\sub", true), Some(dir_attr)), DropRow::Folder(r"C:\work\sub".into()));
        assert_eq!(classify_hit(&facts(true, r"C:\work\pack.zip", false), Some(zip_attr)), DropRow::Shell);
        assert_eq!(classify_hit(&facts(true, r"C:\work\note.lnk", false), None), DropRow::Shell, "a shortcut without a shell answer");
        let item = item_from_facts(r"C:\work\app.exe", false, None);
        assert_eq!(item, DropRowItem { folder: None, drop_target: true });
    }

    #[test]
    fn effects_follow_the_keys_and_refuse_a_folder_into_itself() {
        let files = vec![r"C:\work\a.txt".to_string()];
        let sub = DropRow::Folder(r"C:\work\sub".into());
        assert_eq!(list_effect(0, false, false, false, ANY, &files, &sub, r"C:\work"), DROPEFFECT_MOVE.0);
        assert_eq!(list_effect(0, true, false, false, ANY, &files, &sub, r"C:\work"), DROPEFFECT_COPY.0, "Ctrl copies");
        assert_eq!(list_effect(0, false, true, false, ANY, &files, &DropRow::Here, r"D:\other"), DROPEFFECT_MOVE.0, "Shift moves");
        assert_eq!(list_effect(0, false, false, true, ANY, &files, &sub, r"C:\work"), DROPEFFECT_LINK.0, "Alt links");
        assert_eq!(list_effect(0, true, true, false, ANY, &files, &sub, r"C:\work"), DROPEFFECT_LINK.0);
        assert_eq!(list_effect(0, false, false, false, ANY, &files, &DropRow::Here, r"C:\work"), DROPEFFECT_NONE.0, "move onto the same folder");
        assert_eq!(list_effect(0, true, false, false, ANY, &files, &DropRow::Here, r"C:\work"), DROPEFFECT_COPY.0);
        let own = vec![r"C:\work\sub".to_string()];
        assert_eq!(list_effect(0, false, false, false, ANY, &own, &sub, r"C:\work"), DROPEFFECT_NONE.0, "a folder into itself");
        assert_eq!(list_effect(0, false, false, false, ANY, &own, &DropRow::Folder(r"C:\work\sub\inner".into()), r"C:\work"), DROPEFFECT_NONE.0);
        let cross = vec![r"D:\a.txt".to_string()];
        assert_eq!(list_effect(0, false, false, false, ANY, &cross, &sub, r"C:\work"), DROPEFFECT_COPY.0);
        assert_eq!(list_effect(1, false, false, false, ANY, &files, &sub, r"C:\work"), DROPEFFECT_COPY.0, "Always copy");
        assert_ne!(list_effect(0, false, false, false, ANY, &files, &DropRow::Shell, r"C:\work"), DROPEFFECT_NONE.0);
        assert_eq!(hot_view(Some(3), &sub, DROPEFFECT_MOVE.0), Some(3));
        assert_eq!(hot_view(Some(3), &sub, DROPEFFECT_NONE.0), None);
        assert_eq!(hot_view(Some(3), &DropRow::Here, DROPEFFECT_COPY.0), None);
        assert_eq!(hot_view(Some(3), &DropRow::Shell, DROPEFFECT_COPY.0), None);
    }

    #[test]
    fn only_the_test_trees_are_drop_roots() {
        assert!(rooted(r"C:\WORK\CARGO_TARGET\native-drop\sample"));
        assert!(rooted(r"C:\WORK\CARGO_TARGET\list-bench\f10000"));
        assert!(rooted(r"C:\WORK\CARGO_TARGET\native-drag-autoscroll\sample"));
        assert!(!rooted(r"C:\Users\Jun\Desktop"));
        assert!(!rooted(r"C:\Users\Jun\Documents"));
        assert!(!rooted(r"C:\Users\Jun\Downloads"));
        assert!(!rooted(r"C:\WORK\Maguro"));
        assert!(!rooted(r"C:\WORK\CARGO_TARGET\native-drop-other\x"));
    }

    #[test]
    fn drag_leave_does_not_copy_the_test_files() {
        use std::sync::Arc;
        use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
        use windows::Win32::System::Ole::{IDropTarget, OleInitialize, OleUninitialize, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE};
        use windows::Win32::System::SystemServices::{MODIFIERKEYS_FLAGS, MK_LBUTTON};
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP, WINDOW_EX_STYLE};

        let dir = std::path::PathBuf::from(format!(r"C:\WORK\CARGO_TARGET\native-drop\unit-leave-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let one = dir.join("one.txt");
        let two = dir.join("two.txt");
        std::fs::write(&one, b"one").unwrap();
        std::fs::write(&two, b"two").unwrap();
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
        let ole = unsafe { OleInitialize(None).is_ok() };
        let hwnd = unsafe {
            CreateWindowExW(WINDOW_EX_STYLE::default(), windows::core::w!("Static"), windows::core::w!("maguro-drop-leave"), WS_POPUP, 0, 0, 10, 10, None, None, None, None)
        }
        .unwrap_or_default();
        let slot = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let helper = unsafe { windows::Win32::System::Com::CoCreateInstance(&windows::Win32::UI::Shell::CLSID_DragDropHelper, None, windows::Win32::System::Com::CLSCTX_INPROC_SERVER).ok() };
        let inner: IDropTarget = super::NativeInner { hwnd, helper, cache_key: std::cell::Cell::new(i64::MIN), cache_row: std::cell::RefCell::new(DropRow::Here) }.into();
        let target = unsafe { crate::shell::register_native_list(hwnd, slot.clone(), inner) };
        assert!(target.is_some(), "RegisterDragDrop failed");
        let mark = unsafe { windows::Win32::UI::WindowsAndMessaging::GetPropW(hwnd, windows::core::w!("OleDropTargetInterface")) };
        assert!(!mark.0.is_null(), "OLE did not record the target");
        let again = unsafe {
            let inner: IDropTarget = super::NativeInner { hwnd, helper: None, cache_key: std::cell::Cell::new(i64::MIN), cache_row: std::cell::RefCell::new(DropRow::Here) }.into();
            crate::shell::register_native_list(hwnd, slot, inner)
        };
        assert!(again.is_none(), "a second register must leave the first target in place");
        let still = unsafe { windows::Win32::UI::WindowsAndMessaging::GetPropW(hwnd, windows::core::w!("OleDropTargetInterface")) };
        assert_eq!(still.0, mark.0);
        let paths = vec![one.to_string_lossy().to_string(), two.to_string_lossy().to_string()];
        let data = unsafe { super::super::drag::drag_data(&dir.to_string_lossy(), &paths, hwnd) }.expect("data object");
        let mut effect = DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK;
        let pt = windows::Win32::Foundation::POINTL { x: 1, y: 1 };
        let key = MODIFIERKEYS_FLAGS(MK_LBUTTON.0);
        unsafe { target.as_ref().unwrap().DragEnter(&data.data, key, pt, &mut effect).unwrap() };
        unsafe { target.as_ref().unwrap().DragLeave().unwrap() };
        assert!(one.is_file() && two.is_file(), "leave copied or moved a file");
        assert!(std::fs::read_dir(&sub).unwrap().next().is_none(), "leave wrote into the subfolder");
        unsafe { super::revoke(hwnd) };
        assert!(!super::registered(hwnd));
        if !hwnd.0.is_null() {
            unsafe { let _ = DestroyWindow(hwnd); }
        }
        drop(data);
        drop(target);
        if ole {
            unsafe { OleUninitialize() };
        }
        if com {
            unsafe { CoUninitialize() };
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
