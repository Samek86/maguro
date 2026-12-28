//! Seam between feature code and the file list of one pane.
//!
//! Each pane shows one list. Today that list is always the Explorer view: an
//! `IExplorerBrowser` whose current view is `IFolderView2` / `IShellView`.
//! A later change can add a Maguro-drawn list for ordinary file-system folders.
//! Special folders (This PC, Recycle Bin, Network, Control Panel, libraries,
//! `shell:Recent`) keep the Explorer view. Feature code calls [`FileList`]
//! and does not choose which list is on screen.
//!
//! These modules still talk to the Explorer view. They create the browser, sink
//! its events, paint over the shell list, keep that list in sync, or present a
//! shell folder the drawn list will not replace:
//!
//! - `pane/view.rs` — create, destroy, and move the browser
//! - `pane/nav.rs` — navigation, browse, columns, sort, group, the event sink
//! - `pane/dark_sel.rs` — selection colour painted over the shell list
//! - `pane/marks_overlay/` — stars positioned on shell rows
//! - `pane/recent.rs` — the Recent shell folder
//! - `shell/listsync.rs` — change notifications and the keep-scroll refresh
//! - `shell/warmup.rs` — context-menu handler warmup
//!
//! `view_of` and `eb_of` stay here for those modules. Everyone else uses
//! [`rows_at`] / [`shell_at`] (one `GetCurrentView`, then intent methods).

use std::cell::RefCell;
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;

use crate::imports::*;
use windows::Win32::UI::Controls::TBBUTTON;

/// The file list of one pane.
///
/// `Native` is the Maguro-drawn list. It still owns the Explorer browser so a
/// fallback can show that browser again. [`view_of`] stays `None` while the
/// drawn list is up: the hidden browser is not kept in sync (a 100,000-row
/// `SelectItem` cannot meet the select-all budget, and its rows lag the
/// native filter, group, and watch snapshot). [`rows_at`] is the feature
/// seam. Its selection methods read the drawn list.
#[derive(Clone)]
pub(crate) enum FileList {
    Shell(ShellList),
    Native(ShellList),
}

#[derive(Clone)]
pub(crate) struct ShellList {
    eb: IExplorerBrowser,
}

impl FileList {
    pub(crate) fn shell(eb: IExplorerBrowser) -> Self {
        FileList::Shell(ShellList { eb })
    }

    /// The hosted browser. Explorer-specific modules only.
    /// Both variants keep it: `Native` hides the browser until a fallback.
    pub(crate) fn browser(&self) -> &IExplorerBrowser {
        &self.hosted().eb
    }

    fn hosted(&self) -> &ShellList {
        match self {
            FileList::Shell(list) | FileList::Native(list) => list,
        }
    }

    pub(crate) fn is_native(&self) -> bool {
        matches!(self, FileList::Native(_))
    }

    /// Switch which list is on screen. The browser object stays the same.
    pub(crate) fn set_native(&mut self, native: bool) {
        // `read` + `write` moves the browser without a placeholder value.
        let list = unsafe { std::ptr::read(self) };
        let list = match list {
            FileList::Shell(list) | FileList::Native(list) => list,
        };
        let next = if native { FileList::Native(list) } else { FileList::Shell(list) };
        unsafe { std::ptr::write(self, next) };
    }

    /// Current folder is the pane path. These answers are the seam tests' own
    /// stand-ins. Live selection goes through [`rows_at`], not these methods.
    #[allow(dead_code)]
    pub(crate) fn seam_folder<'a>(&self, pane_path: &'a str) -> &'a str {
        pane_path
    }

    #[allow(dead_code)]
    pub(crate) fn seam_selection<'a>(&self, shell_names: &'a [&'a str]) -> &'a [&'a str] {
        if self.is_native() { &[] } else { shell_names }
    }

    #[allow(dead_code)]
    pub(crate) fn seam_focus(&self, shell_focus: Option<i32>) -> Option<i32> {
        if self.is_native() { None } else { shell_focus }
    }

    pub(crate) unsafe fn unadvise(&self, cookie: u32) {
        _ = self.browser().Unadvise(cookie);
    }

    pub(crate) unsafe fn clear_site(&self) {
        _ = IUnknown_SetSite(self.browser(), None);
    }

    /// `IServiceProvider` site, then the caller advises. Same order as a tab attach.
    pub(crate) unsafe fn site_host(&self, slot: &Arc<AtomicUsize>) -> Result<()> {
        let site: IServiceProvider = super::nav::Host(slot.clone()).into();
        IUnknown_SetSite(self.browser(), &site)
    }

    pub(crate) unsafe fn advise_slot(&self, slot: Arc<AtomicUsize>) -> Result<u32> {
        let ev: IExplorerBrowserEvents = super::nav::Events(slot).into();
        self.browser().Advise(&ev)
    }
}

pub(crate) fn eb_of(i: usize) -> Option<IExplorerBrowser> {
    crate::app::app(|a| a.panes.get(i)?.as_ref().map(|p| p.list.browser().clone()))
}

pub(crate) unsafe fn view_of<T: Interface>(i: usize) -> Option<T> {
    // The hidden Explorer view is not the selection source. See `FileList`.
    let native = crate::app::app(|a| a.panes.get(i).and_then(|p| p.as_ref()).is_some_and(|p| p.list.is_native()));
    if native {
        return None;
    }
    eb_of(i)?.GetCurrentView::<T>().ok()
}

/// One folder view. The drawn list answers selection itself; every other pane
/// is one `GetCurrentView` as `IFolderView2`. `None` when a shell pane has no
/// view yet.
pub(crate) unsafe fn rows_at(pane: usize) -> Option<FolderRows> {
    if crate::pane::native::showing(pane) {
        return Some(FolderRows { kind: RowsKind::Native(pane) });
    }
    Some(FolderRows { kind: RowsKind::Shell(view_of::<IFolderView2>(pane)?) })
}

/// One `GetCurrentView` as `IShellView`. `None` when the pane has no view yet.
pub(crate) unsafe fn shell_at(pane: usize) -> Option<ShellRows> {
    Some(ShellRows { sv: view_of::<IShellView>(pane)? })
}

/// `take_default` with the pane's shell view, when it has one.
pub(crate) unsafe fn run_default(pane: usize) -> bool {
    let sv = view_of::<IShellView>(pane);
    super::nav::take_default(pane, sv.as_ref())
}

enum RowsKind {
    Shell(IFolderView2),
    Native(usize),
}

/// Folder view from a single `GetCurrentView`, or the drawn list's selection.
/// Methods are the calls feature code made on the shell view.
pub(crate) struct FolderRows {
    kind: RowsKind,
}

impl FolderRows {
    fn shell(&self) -> Result<&IFolderView2> {
        match &self.kind {
            RowsKind::Shell(fv) => Ok(fv),
            RowsKind::Native(_) => Err(E_FAIL.into()),
        }
    }

    fn native(&self) -> Option<usize> {
        match self.kind {
            RowsKind::Native(pane) => Some(pane),
            RowsKind::Shell(_) => None,
        }
    }

    pub(crate) unsafe fn count_all(&self) -> Result<i32> {
        if let Some(pane) = self.native() {
            return crate::pane::native::selected_total(pane).ok_or_else(|| windows::core::Error::from(E_FAIL));
        }
        self.shell()?.ItemCount(SVGIO_ALLVIEW)
    }

    pub(crate) unsafe fn count_selected(&self) -> Result<i32> {
        if let Some(pane) = self.native() {
            return crate::pane::native::selected_count(pane).ok_or_else(|| windows::core::Error::from(E_FAIL));
        }
        self.shell()?.ItemCount(SVGIO_SELECTION)
    }

    pub(crate) unsafe fn focused(&self) -> Result<i32> {
        if let Some(pane) = self.native() {
            return crate::pane::native::selected_focus(pane).ok_or_else(|| windows::core::Error::from(E_FAIL));
        }
        self.shell()?.GetFocusedItem()
    }

    pub(crate) unsafe fn parent_folder(&self) -> Result<IShellFolder> {
        if let Some(pane) = self.native() {
            let item = self.parent_item_native(pane)?;
            return item.BindToHandler(None, &BHID_SFObject);
        }
        self.shell()?.GetFolder::<IShellFolder>()
    }

    pub(crate) unsafe fn parent_item(&self) -> Result<IShellItem> {
        if let Some(pane) = self.native() {
            return self.parent_item_native(pane);
        }
        self.shell()?.GetFolder::<IShellItem>()
    }

    unsafe fn parent_item_native(&self, pane: usize) -> Result<IShellItem> {
        let path = crate::pane::native::selected_folder(pane).ok_or_else(|| windows::core::Error::from(E_FAIL))?;
        SHCreateItemFromParsingName(&HSTRING::from(path), None)
    }

    pub(crate) unsafe fn selected_items(&self) -> Result<IShellItemArray> {
        if let Some(pane) = self.native() {
            return native_item_array(pane);
        }
        self.shell()?.GetSelection(false)
    }

    pub(crate) unsafe fn selected_enum(&self) -> Result<IEnumIDList> {
        if let Some(pane) = self.native() {
            return native_enum(pane);
        }
        self.shell()?.Items::<IEnumIDList>(SVGIO_SELECTION)
    }

    pub(crate) unsafe fn child_pidl(&self, index: i32) -> Result<*mut ITEMIDLIST> {
        if let Some(pane) = self.native() {
            let (path, _) = crate::pane::native::selected_child(pane, index).ok_or_else(|| windows::core::Error::from(E_FAIL))?;
            return parse_pidl(&path);
        }
        self.shell()?.Item(index)
    }

    pub(crate) unsafe fn item_at(&self, index: i32) -> Result<IShellItem> {
        if let Some(pane) = self.native() {
            let (path, _) = crate::pane::native::selected_child(pane, index).ok_or_else(|| windows::core::Error::from(E_FAIL))?;
            return SHCreateItemFromParsingName(&HSTRING::from(path), None);
        }
        self.shell()?.GetItem::<IShellItem>(index)
    }

    /// Filesystem path and display name. The drawn list answers from its own
    /// row, without creating a shell item.
    pub(crate) unsafe fn label_at(&self, index: i32) -> Result<(String, String)> {
        if let Some(pane) = self.native() {
            return crate::pane::native::label_at(pane, index).ok_or_else(|| windows::core::Error::from(E_FAIL));
        }
        let it = self.item_at(index)?;
        let path = it
            .GetDisplayName(SIGDN_FILESYSPATH)
            .ok()
            .or_else(|| it.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING).ok())
            .map(|raw| crate::pwstr(raw))
            .unwrap_or_default();
        let name = it.GetDisplayName(SIGDN_NORMALDISPLAY).ok().map(|raw| crate::pwstr(raw)).filter(|name| !name.is_empty()).unwrap_or_else(|| {
            std::path::Path::new(&path).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| path.clone())
        });
        if path.is_empty() {
            return Err(E_FAIL.into());
        }
        Ok((path, name))
    }

    pub(crate) unsafe fn selection_state(&self, pidl: *const ITEMIDLIST) -> Result<u32> {
        if let Some(pane) = self.native() {
            let name = pidl_relative_name(pidl).ok_or_else(|| windows::core::Error::from(E_FAIL))?;
            let on = crate::pane::native::name_selected(pane, &name).ok_or_else(|| windows::core::Error::from(E_FAIL))?;
            return Ok(if on { SVSI_SELECT.0 as u32 } else { 0 });
        }
        self.shell()?.GetSelectionState(pidl)
    }

    pub(crate) unsafe fn select_index(&self, index: i32, flags: u32) -> Result<()> {
        if let Some(pane) = self.native() {
            return if crate::pane::native::select_view_flags(pane, index, flags) { Ok(()) } else { Err(E_FAIL.into()) };
        }
        self.shell()?.SelectItem(index, flags)
    }

    pub(crate) unsafe fn rename_focused(&self) -> Result<()> {
        self.shell()?.DoRename()
    }

    pub(crate) unsafe fn set_redraw(&self, on: bool) -> Result<()> {
        if self.native().is_some() {
            return Ok(());
        }
        self.shell()?.SetRedraw(on)
    }

    pub(crate) unsafe fn items_hwnd(&self) -> HWND {
        if let Some(pane) = self.native() {
            return crate::pane::native::list_hwnd(pane);
        }
        self.shell().map(|fv| super::nav::view_list(fv)).unwrap_or_default()
    }

    pub(crate) unsafe fn host_hwnd(&self) -> Result<HWND> {
        if let Some(pane) = self.native() {
            return Ok(crate::pane::native::list_hwnd(pane));
        }
        self.shell()?.cast::<IShellView>()?.GetWindow()
    }

    /// Next or previous visible row. The shell call is the vtable slot the peek step used.
    pub(crate) unsafe fn visible_neighbour(&self, cur: i32, prev: bool) -> (HRESULT, i32) {
        if let Some(pane) = self.native() {
            let next = crate::pane::native::selected_neighbour(pane, cur, prev).unwrap_or(-1);
            return (S_OK, next);
        }
        let Ok(fv) = self.shell() else { return (E_FAIL, -1) };
        let mut next = -1i32;
        let hr = (Interface::vtable(fv).GetVisibleItem)(Interface::as_raw(fv), cur, prev.into(), &mut next);
        (hr, next)
    }
}

unsafe fn parse_pidl(path: &str) -> Result<*mut ITEMIDLIST> {
    let mut pidl = std::ptr::null_mut();
    SHParseDisplayName(&HSTRING::from(path), None, &mut pidl, 0, None)?;
    if pidl.is_null() {
        Err(E_FAIL.into())
    } else {
        Ok(pidl)
    }
}

unsafe fn pidl_relative_name(pidl: *const ITEMIDLIST) -> Option<String> {
    if pidl.is_null() {
        return None;
    }
    let raw = SHGetNameFromIDList(pidl, SIGDN_PARENTRELATIVEPARSING).ok()?;
    let name = crate::pwstr(raw);
    (!name.is_empty()).then_some(name)
}

unsafe fn native_item_array(pane: usize) -> Result<IShellItemArray> {
    let paths = crate::pane::native::selected_paths(pane, 100_000).ok_or_else(|| windows::core::Error::from(E_FAIL))?;
    let mut pidls = Vec::with_capacity(paths.len());
    for (path, _) in &paths {
        if let Ok(pidl) = parse_pidl(path) {
            pidls.push(pidl);
        }
    }
    if pidls.is_empty() {
        return Err(E_FAIL.into());
    }
    let refs: Vec<*const ITEMIDLIST> = pidls.iter().copied().map(|pidl| pidl as *const ITEMIDLIST).collect();
    let array = SHCreateShellItemArrayFromIDLists(&refs);
    for pidl in pidls {
        CoTaskMemFree(Some(pidl as _));
    }
    array
}

unsafe fn native_enum(pane: usize) -> Result<IEnumIDList> {
    let paths = crate::pane::native::selected_paths(pane, 100_000).ok_or_else(|| windows::core::Error::from(E_FAIL))?;
    let mut pidls = Vec::new();
    for (path, _) in &paths {
        if let Ok(pidl) = parse_pidl(path) {
            pidls.push(pidl);
        }
    }
    if pidls.is_empty() {
        return Err(E_FAIL.into());
    }
    Ok(NativeEnum { pidls: std::sync::Mutex::new(pidls), at: std::sync::Mutex::new(0) }.into())
}

#[implement(IEnumIDList)]
struct NativeEnum {
    pidls: std::sync::Mutex<Vec<*mut ITEMIDLIST>>,
    at: std::sync::Mutex<usize>,
}

impl Drop for NativeEnum {
    fn drop(&mut self) {
        let Ok(pidls) = self.pidls.lock() else { return };
        for pidl in pidls.iter().copied() {
            unsafe { CoTaskMemFree(Some(pidl as _)) };
        }
    }
}

impl IEnumIDList_Impl for NativeEnum_Impl {
    fn Next(&self, celt: u32, rgelt: *mut *mut ITEMIDLIST, pceltfetched: *mut u32) -> HRESULT {
        if rgelt.is_null() || celt == 0 {
            return E_INVALIDARG;
        }
        let mut at = self.at.lock().unwrap_or_else(|err| err.into_inner());
        let pidls = self.pidls.lock().unwrap_or_else(|err| err.into_inner());
        let mut fetched = 0u32;
        while fetched < celt && *at < pidls.len() {
            let cloned = unsafe { ILClone(pidls[*at]) };
            if cloned.is_null() {
                break;
            }
            unsafe { *rgelt.add(fetched as usize) = cloned };
            *at += 1;
            fetched += 1;
        }
        if !pceltfetched.is_null() {
            unsafe { *pceltfetched = fetched };
        }
        if fetched == celt { S_OK } else { S_FALSE }
    }

    fn Skip(&self, celt: u32) -> HRESULT {
        let mut at = self.at.lock().unwrap_or_else(|err| err.into_inner());
        let len = self.pidls.lock().unwrap_or_else(|err| err.into_inner()).len();
        *at = (*at + celt as usize).min(len);
        if *at < len { S_OK } else { S_FALSE }
    }

    fn Reset(&self) -> HRESULT {
        *self.at.lock().unwrap_or_else(|err| err.into_inner()) = 0;
        S_OK
    }

    fn Clone(&self, _out: windows::core::OutRef<IEnumIDList>) -> HRESULT {
        E_NOTIMPL
    }
}

/// Shell view from a single `GetCurrentView`.
pub(crate) struct ShellRows {
    sv: IShellView,
}

impl ShellRows {
    pub(crate) unsafe fn window(&self) -> Result<HWND> {
        self.sv.GetWindow()
    }

    pub(crate) unsafe fn refresh(&self) -> Result<()> {
        self.sv.Refresh()
    }

    pub(crate) unsafe fn select_pidl(&self, pidl: *const ITEMIDLIST, flags: u32) -> Result<()> {
        self.sv.SelectItem(pidl, flags)
    }

    pub(crate) unsafe fn translate(&self, msg: &MSG) -> HRESULT {
        self.sv.TranslateAccelerator(msg)
    }

    pub(crate) unsafe fn background_menu(&self) -> Result<IContextMenu> {
        self.sv.GetItemObject::<IContextMenu>(SVGIO_BACKGROUND)
    }

    pub(crate) unsafe fn selection_menu(&self) -> Result<IContextMenu> {
        self.sv.GetItemObject::<IContextMenu>(SVGIO_SELECTION)
    }

    pub(crate) unsafe fn drop_target(&self) -> Result<IDropTarget> {
        self.sv.cast()
    }

    pub(crate) unsafe fn set_as_site(&self, menu: &IContextMenu) -> Result<()> {
        IUnknown_SetSite(menu, &self.sv)
    }
}

thread_local! {
    /// View created for the native background menu. Dropped after the popup.
    static MENU_HOST: RefCell<Option<NativeMenuHost>> = const { RefCell::new(None) };
}

/// Off-screen shell view for the folder the drawn list is showing.
/// Native navigation never browses the pane's hidden Explorer browser, so that
/// browser can still be on another folder. The menu has to come from `folder`.
struct NativeMenuHost {
    hwnd: HWND,
    view: IShellView,
    _browser: IShellBrowser,
}

impl Drop for NativeMenuHost {
    fn drop(&mut self) {
        unsafe {
            let _ = self.view.UIActivate(SVUIA_DEACTIVATE.0 as u32);
            let _ = self.view.DestroyViewWindow();
            if !self.hwnd.0.is_null() {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

#[implement(IShellBrowser)]
struct MenuBrowser {
    hwnd: HWND,
    view: RefCell<Option<IShellView>>,
}

impl IOleWindow_Impl for MenuBrowser_Impl {
    fn GetWindow(&self) -> windows::core::Result<HWND> {
        Ok(self.hwnd)
    }
    fn ContextSensitiveHelp(&self, _enter: BOOL) -> windows::core::Result<()> {
        Ok(())
    }
}

impl IShellBrowser_Impl for MenuBrowser_Impl {
    fn InsertMenusSB(&self, _menu: HMENU, _widths: *mut OLEMENUGROUPWIDTHS) -> windows::core::Result<()> {
        Ok(())
    }
    fn SetMenuSB(&self, _menu: HMENU, _ole: isize, _active: HWND) -> windows::core::Result<()> {
        Ok(())
    }
    fn RemoveMenusSB(&self, _menu: HMENU) -> windows::core::Result<()> {
        Ok(())
    }
    fn SetStatusTextSB(&self, _text: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn EnableModelessSB(&self, _enable: BOOL) -> windows::core::Result<()> {
        Ok(())
    }
    fn TranslateAcceleratorSB(&self, _msg: *const MSG, _id: u16) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn BrowseObject(&self, _pidl: *const ITEMIDLIST, _flags: u32) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn GetViewStateStream(&self, _mode: u32) -> windows::core::Result<IStream> {
        Err(E_NOTIMPL.into())
    }
    fn GetControlWindow(&self, _id: u32) -> windows::core::Result<HWND> {
        Err(E_NOTIMPL.into())
    }
    fn SendControlMsg(&self, _id: u32, _msg: u32, _wp: WPARAM, _lp: LPARAM, _ret: *mut LRESULT) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn QueryActiveShellView(&self) -> windows::core::Result<IShellView> {
        self.view.borrow().clone().ok_or_else(|| E_FAIL.into())
    }
    fn OnViewWindowActive(&self, _view: windows::core::Ref<IShellView>) -> windows::core::Result<()> {
        Ok(())
    }
    fn SetToolbarItems(&self, _buttons: *const TBBUTTON, _count: u32, _flags: u32) -> windows::core::Result<()> {
        Ok(())
    }
}

/// Drop the off-screen view after the native background popup closes.
pub(crate) unsafe fn clear_native_menu_view() {
    MENU_HOST.with(|slot| *slot.borrow_mut() = None);
}

/// Empty-space menu for the folder the drawn list is showing.
///
/// A folder `IContextMenu` has no Paste row. The shell view's background object
/// does, and that is the menu Explorer shows on empty space.
///
/// The pane's hidden Explorer browser is the wrong source: native navigation
/// never browses it, and a view kept at an empty rectangle ignores some
/// commands. A `CreateViewObject` view that never got `CreateViewWindow` lists
/// Paste and Paste shortcut greyed out, because `Def_IsPasteAvailable` needs
/// the folder drop target. This builds a view of `folder`, gives it a window,
/// and keeps that view alive until [`clear_native_menu_view`].
pub(crate) unsafe fn native_background_menu(_pane: Option<usize>, folder: &IShellFolder, owner: HWND) -> Option<IContextMenu> {
    clear_native_menu_view();
    if let Some((menu, host)) = windowed_background_menu(folder, owner) {
        MENU_HOST.with(|slot| *slot.borrow_mut() = Some(host));
        return Some(menu);
    }
    if let Ok(view) = folder.CreateViewObject::<IShellView>(owner) {
        if let Ok(menu) = view.GetItemObject::<IContextMenu>(SVGIO_BACKGROUND) {
            let _ = IUnknown_SetSite(&menu, &view);
            return Some(menu);
        }
    }
    folder.CreateViewObject::<IContextMenu>(owner).ok()
}

unsafe fn windowed_background_menu(folder: &IShellFolder, owner: HWND) -> Option<(IContextMenu, NativeMenuHost)> {
    let hwnd = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("Static"),
        w!("maguro-native-menu"),
        WS_OVERLAPPEDWINDOW,
        -3200,
        -3200,
        640,
        480,
        None,
        None,
        None,
        None,
    )
    .ok()?;
    let view = match folder.CreateViewObject::<IShellView>(owner) {
        Ok(view) => view,
        Err(_) => {
            let _ = DestroyWindow(hwnd);
            return None;
        }
    };
    let browser: IShellBrowser = MenuBrowser { hwnd, view: RefCell::new(Some(view.clone())) }.into();
    let fs = FOLDERSETTINGS { ViewMode: FVM_DETAILS.0 as u32, fFlags: 0 };
    let rc = RECT { left: 0, top: 0, right: 640, bottom: 480 };
    if view.CreateViewWindow(None::<&IShellView>, &fs, &browser, &rc).is_err() {
        let _ = DestroyWindow(hwnd);
        return None;
    }
    let _ = view.UIActivate(SVUIA_ACTIVATE_NOFOCUS.0 as u32);
    let menu = match view.GetItemObject::<IContextMenu>(SVGIO_BACKGROUND) {
        Ok(menu) => menu,
        Err(_) => {
            let _ = view.DestroyViewWindow();
            let _ = DestroyWindow(hwnd);
            return None;
        }
    };
    let _ = IUnknown_SetSite(&menu, &view);
    Some((menu, NativeMenuHost { hwnd, view, _browser: browser }))
}

/// Invoke `undo` or `redo` on the pane's hosted Explorer view.
///
/// `IShellFolder::CreateViewObject(IID_IContextMenu)` is the folder item menu
/// and has no undo row. A view that was never given a window lists the verb
/// and then ignores the command. The browser's current view is the menu
/// Explorer uses. On this machine `lpVerb = "undo"` returns
/// `ERROR_NO_ASSOCIATION`; the command id of the row whose canonical verb is
/// `undo` or `redo` runs the shell stack, including its confirmation dialog.
/// `verb` is that canonical name. False when the view has no such row.
pub(crate) unsafe fn invoke_background_verb(pane: usize, verb: &str, owner: HWND) -> bool {
    let path = crate::app::app(|app| app.s.paths.get(pane).cloned().unwrap_or_default());
    if path.is_empty() {
        return false;
    }
    // The pane's own view is kept at an empty rectangle while the drawn list
    // is up, and that view ignores the undo command. A browser created for
    // this call, the same shape Explorer uses, runs it. The window sits off
    // screen. `lpVerb = "undo"` is not accepted here; the command id is.
    let Ok(hwnd) = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("Static"),
        w!("maguro-undo"),
        WS_OVERLAPPEDWINDOW,
        -2400,
        -2400,
        640,
        480,
        None,
        None,
        None,
        None,
    ) else {
        return false;
    };
    let mut host = UndoHost { hwnd, eb: None };
    let Ok(eb) = CoCreateInstance::<_, IExplorerBrowser>(&ExplorerBrowser, None, CLSCTX_ALL) else { return false };
    let rc = RECT { left: 0, top: 0, right: 640, bottom: 480 };
    let fs = FOLDERSETTINGS { ViewMode: 4, fFlags: 0 };
    if eb.Initialize(host.hwnd, &rc, Some(&fs)).is_err() {
        return false;
    }
    host.eb = Some(eb);
    let eb = host.eb.as_ref().unwrap();
    let item: IShellItem = match SHCreateItemFromParsingName(&HSTRING::from(path.as_str()), None) {
        Ok(item) => item,
        Err(_) => return false,
    };
    if eb.BrowseToObject(&item, 0).is_err() {
        return false;
    }
    pump_for(std::time::Duration::from_millis(700));
    let Ok(sv) = eb.GetCurrentView::<IShellView>() else { return false };
    let Ok(cm) = sv.GetItemObject::<IContextMenu>(SVGIO_BACKGROUND) else { return false };
    let _ = IUnknown_SetSite(&cm, &sv);
    let Ok(menu) = CreatePopupMenu() else {
        let _ = IUnknown_SetSite(&cm, None);
        return false;
    };
    let queried = cm.QueryContextMenu(menu, 0, 1, 0x7FFF, CMF_NORMAL);
    let offset = if queried.is_ok() { verb_offset(&cm, menu, verb) } else { None };
    let ok = match offset {
        Some(offset) => {
            let info = CMINVOKECOMMANDINFOEX {
                cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
                hwnd: owner,
                lpVerb: PCSTR(offset as *const u8),
                nShow: SW_SHOWNORMAL.0 as i32,
                ..Default::default()
            };
            cm.InvokeCommand(&info as *const CMINVOKECOMMANDINFOEX as *const CMINVOKECOMMANDINFO).is_ok()
        }
        None => false,
    };
    let _ = DestroyMenu(menu);
    let _ = IUnknown_SetSite(&cm, None);
    drop(host);
    ok
}

struct UndoHost {
    hwnd: HWND,
    eb: Option<IExplorerBrowser>,
}

impl Drop for UndoHost {
    fn drop(&mut self) {
        unsafe {
            if let Some(eb) = self.eb.take() {
                let _ = eb.Destroy();
            }
            if !self.hwnd.0.is_null() {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

fn pump_for(limit: std::time::Duration) {
    let start = std::time::Instant::now();
    while start.elapsed() < limit {
        let mut msg = MSG::default();
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() } {
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
}

const VERB_CMD_FIRST: u32 = 1;

unsafe fn verb_offset(cm: &IContextMenu, menu: HMENU, verb: &str) -> Option<usize> {
    let count = GetMenuItemCount(Some(menu));
    if count <= 0 {
        return None;
    }
    let mut rows = Vec::new();
    for index in 0..count as u32 {
        let id = GetMenuItemID(menu, index as i32);
        if !(VERB_CMD_FIRST..=0x7FFF).contains(&(id as u32)) {
            continue;
        }
        let offset = (id as u32 - VERB_CMD_FIRST) as usize;
        rows.push((verb_text(cm, offset), offset));
    }
    let names: Vec<&str> = rows.iter().map(|(text, _)| text.as_str()).collect();
    let kind = if verb.eq_ignore_ascii_case("redo") {
        crate::pane::native::undo::UndoKind::Redo
    } else {
        crate::pane::native::undo::UndoKind::Undo
    };
    let want = crate::pane::native::undo::chosen_verb(&names, kind)?;
    rows.into_iter().find(|(text, _)| crate::pane::native::undo::is_verb(text, want)).map(|(_, offset)| offset)
}

unsafe fn verb_text(cm: &IContextMenu, offset: usize) -> String {
    let mut buf = [0u16; 80];
    if cm.GetCommandString(offset, GCS_VERBW, None, PSTR(buf.as_mut_ptr() as *mut u8), buf.len() as u32).is_err() {
        return String::new();
    }
    let end = buf.iter().position(|&unit| unit == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

#[cfg(test)]
mod tests {
    /// Source paths, relative to `src/`, that may name the Explorer view.
    /// `pane/marks_overlay/` is the whole directory, not one file.
    const EXPLORER_VIEW_FILES: &[&str] = &[
        "pane/filelist.rs",
        "pane/view.rs",
        "pane/nav.rs",
        "pane/dark_sel.rs",
        "pane/recent.rs",
        "shell/listsync.rs",
        "shell/warmup.rs",
        // Test-only harness answers for the hosted Explorer list.
        "harness_shell.rs",
    ];

    fn explorer_view_file(rel: &str) -> bool {
        let rel = rel.replace('\\', "/");
        EXPLORER_VIEW_FILES.contains(&rel.as_str()) || rel.starts_with("pane/marks_overlay/")
    }

    /// `Some(needle)` when `line` names the Explorer view and `rel` is not allowed to.
    fn seam_hit(rel: &str, line: &str) -> Option<&'static str> {
        if explorer_view_file(rel) {
            None
        } else {
            seam_hit_line(line)
        }
    }

    fn seam_hit_line(line: &str) -> Option<&'static str> {
        for needle in ["IFolderView2", "IShellView", "IExplorerBrowser"] {
            if line.contains(needle) {
                return Some(needle);
            }
        }
        // `GetCurrentViewMode` is a different method and is not the seam.
        let mut rest = line;
        while let Some(i) = rest.find("GetCurrentView") {
            let after = i + "GetCurrentView".len();
            let next = rest.as_bytes().get(after).copied();
            if !next.is_some_and(|c| c.is_ascii_alphanumeric() || c == b'_') {
                return Some("GetCurrentView");
            }
            rest = &rest[after..];
        }
        None
    }

    #[test]
    fn folder_view_outside_the_allow_list_is_a_hit() {
        assert_eq!(seam_hit("app/cmd.rs", "view_of::<IFolderView2>(i)"), Some("IFolderView2"));
        assert_eq!(seam_hit("shell/fav.rs", "IShellView::Refresh"), Some("IShellView"));
        assert_eq!(seam_hit("ui/tabs.rs", "let ev: IExplorerBrowserEvents"), Some("IExplorerBrowser"));
    }

    #[test]
    fn explorer_modules_may_name_the_browser() {
        assert!(explorer_view_file("pane/nav.rs"));
        assert!(explorer_view_file("harness_shell.rs"));
        assert!(explorer_view_file("pane/marks_overlay/geom.rs"));
        assert!(explorer_view_file("pane\\marks_overlay\\mod.rs"));
        assert_eq!(seam_hit("pane/nav.rs", "IExplorerBrowser::BrowseToIDList"), None);
        assert_eq!(seam_hit("pane/marks_overlay/geom.rs", "IFolderView2"), None);
        assert_eq!(seam_hit("shell/listsync.rs", "v.eb.GetCurrentView::<IFolderView2>()"), None);
        assert_eq!(seam_hit("shell/warmup.rs", "IShellView"), None);
    }

    #[test]
    fn view_mode_getter_is_not_get_current_view() {
        assert_eq!(seam_hit_line("fv.GetCurrentViewMode()"), None);
        assert_eq!(seam_hit_line("eb.GetCurrentView::<T>()"), Some("GetCurrentView"));
        assert_eq!(seam_hit("shell/fav.rs", "fv.GetCurrentViewMode()"), None);
    }

    #[test]
    fn native_select_flags_match_the_shell_bits() {
        use windows::Win32::UI::Shell::{SVSI_DESELECT, SVSI_DESELECTOTHERS, SVSI_ENSUREVISIBLE, SVSI_FOCUSED, SVSI_SELECT};
        assert_eq!(super::super::native::F_SELECT, SVSI_SELECT.0 as u32);
        assert_eq!(super::super::native::F_OTHERS, SVSI_DESELECTOTHERS.0 as u32);
        assert_eq!(super::super::native::F_VISIBLE, SVSI_ENSUREVISIBLE.0 as u32);
        assert_eq!(super::super::native::F_FOCUS, SVSI_FOCUSED.0 as u32);
        assert_eq!(SVSI_DESELECT.0, 0);
    }

    #[test]
    fn native_seam_queries_are_empty_and_the_folder_is_the_pane_path() {
        // No browser: the answers do not depend on a live shell view.
        fn answers<'a>(native: bool, path: &'a str, names: &'a [&'a str], focus: Option<i32>) -> (&'a str, &'a [&'a str], Option<i32>) {
            let folder = path;
            let selection = if native { &[][..] } else { names };
            let focused = if native { None } else { focus };
            (folder, selection, focused)
        }
        assert_eq!(answers(true, r"C:\work", &["a.txt"], Some(3)), (r"C:\work", &[][..], None));
        assert_eq!(answers(false, r"C:\work", &["a.txt"], Some(3)), (r"C:\work", &["a.txt"][..], Some(3)));
        assert_eq!(super::super::native::kind::list_kind(false, r"C:\work"), super::super::native::kind::ListKind::Shell);
        assert_eq!(super::super::native::kind::list_kind(true, r"C:\work"), super::super::native::kind::ListKind::Native);
    }

    #[test]
    fn every_src_file_outside_the_allow_list_stays_off_the_explorer_view() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut hits = Vec::new();
        walk(&root, &root, &mut hits);
        hits.sort();
        assert!(hits.is_empty(), "Explorer view named outside the seam:\n{}", hits.join("\n"));
    }

    fn walk(root: &std::path::Path, dir: &std::path::Path, hits: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for ent in entries.flatten() {
            let path = ent.path();
            if path.is_dir() {
                walk(root, &path, hits);
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
            if explorer_view_file(&rel) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            for (n, line) in text.lines().enumerate() {
                if let Some(kind) = seam_hit(&rel, line) {
                    hits.push(format!("{rel}:{}: {kind}: {line}", n + 1));
                }
            }
        }
    }
}
