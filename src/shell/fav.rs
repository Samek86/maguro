use crate::imports::*;
use crate::app::*;
use crate::ui::*;
use crate::pane::*;
use crate::session::*;
use crate::i18n::*;
use crate::settings;
use super::{forget_hosts, launches, open_leaf};
use windows::Win32::System::DataExchange::{EnumClipboardFormats, GetClipboardFormatNameW};

// ---------- favourites: ☆+ in each pane header; Ctrl+B opens the same list ----------

pub(crate) unsafe fn repaint_fav_buttons() {
    for h in app(|a| a.panes.iter().flatten().map(|p| p.hwnd).collect::<Vec<_>>()) {
        if let Ok(b) = GetDlgItem(Some(h), ID_FAV) {
            _ = InvalidateRect(Some(b), None, false);
        }
    }
}

pub(crate) unsafe fn set_favs(paths: &[String], add: bool) {
    let items: Vec<(String, bool)> = paths.iter().cloned().map(|p| (p, false)).collect();
    set_entries(&items, add);
}

/// Add or remove folders and files on the favourites tree in the left panel.
/// Files are marked so a double-click opens them. The folder tree is left alone.
pub(crate) unsafe fn set_entries(items: &[(String, bool)], add: bool) {
    if items.is_empty() {
        return;
    }
    app(|a| {
        a.s.ensure_fav_tree();
        for (path, file) in items {
            if add {
                add_item(&mut a.s.tree, path, *file);
            } else {
                remove_path(&mut a.s.tree, path);
            }
        }
        a.s.sync_favs();
        a.fav_hot = None;
    });
    favs_changed();
}

/// The tree changed. Every window, the Ctrl+B list, and the settings page read it.
pub(crate) unsafe fn favs_changed() {
    publish_shared();
    let (pop, dpi, rows) = app(|a| (a.fav_popup, a.dpi, visible_rows(&a.s.tree)));
    if !pop.0.is_null() && IsWindow(Some(pop)).as_bool() {
        let g = fav_geo(&rows, dpi);
        _ = SetWindowPos(pop, None, 0, 0, g.w, g.h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        clip_fav_popup(pop, g.w, g.h, dpi);
        _ = InvalidateRect(Some(pop), None, false);
    }
    settings::refresh();
    refresh_fav_manager();
    across_windows(|| {
        // The rows under the pointer may have moved. Hide until the pointer moves.
        dismiss_side_fav_tip();
        repaint_fav_buttons();
        clamp_side_scroll();
        let h = app(|a| a.side_hwnd);
        if !h.0.is_null() {
            _ = InvalidateRect(Some(h), None, false);
        }
    });
    note_save();
}

fn server_of(row: &FavRow) -> Option<crate::session::ServerLink> {
    if row.in_tree() && !row.id.is_empty() {
        if let Some(link) = app(|a| node_ref(&a.s.tree, &row.id).and_then(|n| n.server.clone())) {
            return Some(link);
        }
    }
    app(|a| server_by_path(&a.s.tree, &row.path))
}

/// Servers on this node, including every server inside a group, before it is deleted.
pub(crate) fn servers_at(id: &[usize]) -> Vec<crate::session::ServerLink> {
    app(|a| node_ref(&a.s.tree, id).map(servers_in).unwrap_or_default())
}

/// RDP hosts on this node whose password flag should be dropped if nothing else uses them.
pub(crate) fn fav_rdp_hosts(id: &[usize]) -> Vec<String> {
    app(|a| node_ref(&a.s.tree, id).map(rdp_hosts_in).unwrap_or_default())
}

/// Unmount after the node is gone, when no remaining favourite uses the same mount.
pub(crate) fn release_servers(links: Vec<crate::session::ServerLink>) {
    for link in links {
        if !app(|a| crate::remote::still_used(&a.s.tree, &link)) {
            crate::remote::unmount_link(&link);
        }
    }
}

/// Connect, mounting first when the favourite is a server. SFTP/FTP ask once for rclone and WinFsp.
pub(crate) unsafe fn launch_server(owner: HWND, link: crate::session::ServerLink, open: Option<String>) {
    if crate::remote::needs_rclone(&link.kind) {
        let rclone = crate::remote::rclone_ok();
        let winfsp = crate::remote::winfsp_ok();
        if !rclone || !winfsp {
            let asked = app(|a| a.s.remote_asked);
            if crate::remote::should_ask_tools(asked, rclone, winfsp) {
                app(|a| a.s.remote_asked = true);
                save_session();
                let q = tr(crate::Key::InstallRcloneAndWinfspToConnectToSftp);
                if ask_confirm(owner, Confirm::ok("Maguro", q)) {
                    crate::remote::install_then_connect(owner.0 as isize, link, open);
                }
                return;
            }
            let q = tr(crate::Key::RcloneOrWinfspIsNotInstalled);
            let _ = MessageBoxW(Some(owner), &HSTRING::from(q), w!("Maguro"), MB_ICONWARNING);
            return;
        }
    }
    crate::remote::begin_connect(owner.0 as isize, link, open);
}

pub(crate) unsafe fn open_typed_remote(parsed: crate::remote::Parsed) {
    let owner = app(|a| a.main);
    let matched = app(|a| crate::remote::best_match(&a.s.tree, &parsed));
    if let Some(link) = matched {
        launch_server(owner, link, None);
        return;
    }
    open_server_dialog(owner, &[], None, Some(parsed));
}

pub(crate) unsafe fn remote_arrived() {
    let owner = app(|a| a.main);
    for done in crate::remote::take_done() {
        match done {
            crate::remote::Done::Quiet => {}
            crate::remote::Done::NeedTools => {
                let q = tr(crate::Key::RcloneOrWinfspIsNotInstalled);
                let _ = MessageBoxW(Some(owner), &HSTRING::from(q), w!("Maguro"), MB_ICONWARNING);
            }
            crate::remote::Done::Fail(detail) => {
                let base = tr(crate::Key::CouldNotConnectToTheServer);
                let text = if detail.trim().is_empty() { base.to_string() } else { format!("{base}\n\n{detail}") };
                let _ = MessageBoxW(Some(owner), &HSTRING::from(text), w!("Maguro"), MB_ICONWARNING);
            }
            crate::remote::Done::Open(path) => {
                let i = active_pane();
                if !navigate(i, &path) {
                    let q = tr(crate::Key::CouldNotConnectToTheServer);
                    let _ = MessageBoxW(Some(owner), &HSTRING::from(q), w!("Maguro"), MB_ICONWARNING);
                } else if !net_failed(i) {
                    focus_view(i);
                }
            }
        }
    }
}

/// The settings editor and the favourites window both write through here.
pub(crate) unsafe fn commit_favs() {
    favs_changed();
    save_session();
}

#[allow(dead_code)] // path-only entry; the panel passes the row through open_fav_row
pub(crate) unsafe fn open_fav_target(path: &str, file: bool) {
    open_fav_row(&FavRow {
        id: Vec::new(),
        depth: 0,
        group: false,
        file,
        open: false,
        name: String::new(),
        path: path.to_string(),
        kind: RowKind::Tree,
    });
}

/// Open a favourites row in the active pane. A local path that is already gone does not navigate:
/// the current folder stays, the row is dimmed, and a notice offers remove or a new location.
/// A UNC or mapped path is resolved in the background. If it does not answer, the pane shows
/// the network error view. The favourite is not removed.
pub(crate) unsafe fn open_fav_row(row: &FavRow) {
    if row.group || row.path.is_empty() {
        return;
    }
    if let Some(link) = server_of(row) {
        launch_server(app(|a| a.main), link, None);
        return;
    }
    if row.in_tree() && !row.id.is_empty() {
        let node = app(|a| node_ref(&a.s.tree, &row.id).cloned());
        if let Some(node) = node.filter(|n| launches(n)) {
            let owner = app(|a| a.main);
            if !open_leaf(owner, &node) {
                let q = tr(crate::Key::CouldNotStartItem);
                let _ = MessageBoxW(Some(owner), &HSTRING::from(q), w!("Maguro"), MB_ICONWARNING);
            }
            return;
        }
    }
    let unc = unc_path(&row.path);
    // Mapped drives are remote only when the path is not already a UNC. share_path stats a drive root, never the share itself.
    let place = path_place(unc, !unc && share_path(&row.path), is_fs(&row.path));
    let hit = if place == PathPlace::Local { Some(probe_local(&row.path)) } else { None };
    match fav_act(place, hit) {
        FavAct::Missing => {
            mark_missing(&row.path);
            show_fav_missing(row);
        }
        FavAct::Share => {
            let i = active_pane();
            if !open_share(i, &row.path, row.file) {
                _ = MessageBeep(MB_ICONWARNING);
            } else if !row.file && !net_failed(i) {
                focus_view(i);
            }
        }
        FavAct::Open => open_present(&row.path, row.file),
    }
}

unsafe fn open_present(path: &str, file: bool) {
    // A shortcut to a folder would ShellExecute, and that verb is us while the setting is on.
    // The link is loaded only after the local existence check above, so a missing favourite
    // still stays on the current pane. A UNC link is a share and is resolved off this thread.
    if crate::folderapp::shown_on() && crate::folderapp::link_file(path) {
        if let Some(dir) = folder_link_target(path) {
            let i = active_pane();
            if !navigate(i, &dir) {
                _ = MessageBeep(MB_ICONWARNING);
                return;
            }
            if !net_failed(i) {
                focus_view(i);
            }
            return;
        }
    }
    if file {
        if shell_open(path) {
            return;
        }
        if let Some(parent) = parent_of(path) {
            let i = active_pane();
            if navigate(i, &parent) {
                if !net_failed(i) {
                    focus_view(i);
                }
            } else {
                _ = MessageBeep(MB_ICONWARNING);
            }
        } else {
            _ = MessageBeep(MB_ICONWARNING);
        }
        return;
    }
    let i = active_pane();
    if !navigate(i, path) {
        _ = MessageBeep(MB_ICONWARNING);
        return;
    }
    if !net_failed(i) {
        focus_view(i);
    }
}

/// Open / Explore / our verb on one folder browses this pane while Maguro is the
/// folder handler. A file shortcut is not taken, so the verb still opens it.
/// Returns true when the command must not reach the shell (that launch is a new tab).
unsafe fn claim_folder_open(pane: usize, verb: &str, items: &[(String, bool)], default_item: bool) -> bool {
    let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
    let middle = GetKeyState(VK_MBUTTON.0 as i32) < 0;
    // New-window verbs and a multi-selection Open are meant to become tabs. Record that
    // before the verb runs, or the handoff would treat the child process as a slipped double-click.
    let opening = crate::folderapp::open_verb(verb) || (verb.trim().is_empty() && default_item);
    let new_window = matches!(verb.trim().to_ascii_lowercase().as_str(), "opennew" | "opennewwindow");
    let wants_tab = ctrl || middle || new_window || (items.len() > 1 && opening);
    crate::folderapp::note_activate(app(|a| a.main.0 as isize), pane, wants_tab);
    let file = items.len() == 1 && items[0].1;
    let link = items.len() == 1 && crate::folderapp::link_file(&items[0].0);
    if crate::folderapp::menu_open_item(crate::folderapp::shown_on(), ctrl, middle, verb, items.len(), file, link, default_item) != crate::folderapp::OpenWhere::Pane {
        return false;
    }
    let path = &items[0].0;
    let dest = if link { folder_link_target(path) } else { Some(path.clone()) };
    let Some(dest) = dest else { return false };
    if !navigate(pane, &dest) {
        _ = MessageBeep(MB_ICONWARNING);
    }
    focus_view(pane);
    true
}

fn shell_open(path: &str) -> bool {
    unsafe {
        // A value above 32 is success. Smaller values are the old error codes.
        let h = ShellExecuteW(None, w!("open"), &HSTRING::from(path), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
        h.0 as isize > 32
    }
}

/// Parent folder of a file path. `C:\a\b.txt` → `C:\a`, `C:\b.txt` → `C:\`.
pub(crate) fn parent_of(path: &str) -> Option<String> {
    let t = path.trim_end_matches(['\\', '/']);
    let i = t.rfind(['\\', '/'])?;
    let parent = t.get(..i)?;
    if parent.is_empty() {
        return None;
    }
    if parent.ends_with(':') {
        Some(format!("{parent}\\"))
    } else {
        Some(parent.to_string())
    }
}

pub(crate) unsafe fn toggle_fav(i: usize) {
    let path = app(|a| a.s.paths.get(i).cloned().unwrap_or_default());
    set_favs(std::slice::from_ref(&path), !app(|a| a.s.is_fav(&path)));
}

/// Every path already a favourite → the menu removes them; otherwise it adds the rest.
pub(crate) fn fav_removes(paths: &[&str], is_fav: impl Fn(&str) -> bool) -> bool {
    !paths.is_empty() && paths.iter().all(|p| is_fav(p))
}

pub(crate) fn fav_menu_label(paths: &[String]) -> &'static str {
    let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
    fav_action_label(fav_removes(&refs, |p| app(|a| a.s.is_fav(p))))
}

/// Maguro's own row on the shell menu. Explorer already shows its Home favourite
/// (`お気に入りに追加`), so this label names Maguro in every UI language.
pub(crate) fn fav_action_label(remove: bool) -> &'static str {
    if remove {
        tr(crate::Key::RemoveFromMaguroFavorites)
    } else {
        tr(crate::Key::AddMaguroFavorites)
    }
}

/// Batch rename sits directly above favourites. With that row hidden, it uses the same anchor.
pub(crate) fn batch_insert_at(fav_at: Option<u32>, anchor: u32) -> u32 {
    fav_at.unwrap_or(anchor)
}

/// Who-is-using sits above batch rename, then above favourites, then at the same anchor.
pub(crate) fn who_insert_at(batch_at: Option<u32>, fav_at: Option<u32>, anchor: u32) -> u32 {
    batch_at.or(fav_at).unwrap_or(anchor)
}

/// Menu index the favourites command sits above: the properties item, or the last item.
pub(crate) fn fav_anchor(properties: Option<u32>, count: i32) -> u32 {
    if count <= 0 {
        0
    } else {
        properties.filter(|&i| (i as i32) < count).unwrap_or(count as u32 - 1)
    }
}

pub(crate) unsafe fn cmd_verb(cm: &IContextMenu, offset: usize) -> String {
    let mut buf = [0u16; 80];
    if cm.GetCommandString(offset, GCS_VERBW, None, PSTR(buf.as_mut_ptr() as *mut u8), buf.len() as u32).is_err() {
        return String::new();
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// ANSI verb, for a handler that answers `GCS_VERBA` only. The canonical name is still English.
unsafe fn cmd_verb_ansi(cm: &IContextMenu, offset: usize) -> String {
    let mut buf = [0u8; 80];
    if cm.GetCommandString(offset, GCS_VERBA, None, PSTR(buf.as_mut_ptr()), buf.len() as u32).is_err() {
        return String::new();
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

/// Where a shell Rename click starts an inline edit.
/// The file pane's menu is that view's selection, so F2's `DoRename` applies.
/// A search hit is not that selection: the result list is drawn by Maguro, not by a folder view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CtxRename {
    ShellView,
    SearchHit,
}

pub(crate) fn ctx_rename_target(background: bool, pane_selection: bool, rename_verb: bool, one_item: bool) -> Option<CtxRename> {
    if background || !rename_verb {
        return None;
    }
    if pane_selection {
        Some(CtxRename::ShellView)
    } else if one_item {
        Some(CtxRename::SearchHit)
    } else {
        None
    }
}

/// Shell Rename. `GetCommandString` returns the canonical verb `rename` in every UI language
/// (or a dotted form such as `Windows.rename`). The drawn label (이름 바꾸기, Rename) is not a verb.
pub(crate) fn is_rename_verb(verb: &str) -> bool {
    let v = verb.trim().trim_matches('\0');
    if v.is_empty() {
        return false;
    }
    let tail = v.rsplit(['.', '\\']).next().unwrap_or(v);
    tail.eq_ignore_ascii_case("rename")
}

/// Shell Properties. The canonical verb is `properties`, sometimes `Windows.properties`.
/// The drawn label (속성, Properties, Eigenschaften) is not a verb.
pub(crate) fn properties_verb(verb: &str) -> bool {
    let v = verb.trim().trim_matches('\0');
    if v.is_empty() {
        return false;
    }
    let tail = v.rsplit(['.', '\\']).next().unwrap_or(v);
    tail.eq_ignore_ascii_case("properties")
}

/// Posted to the shell view after the popup is gone. A rename edit started inside
/// `WM_CONTEXTMENU` is cancelled when that message returns and focus settles.
const WM_CTX_RENAME: u32 = WM_APP + 90;

/// The file-pane menu comes from `IShellFolder::GetUIObjectOf`, which has no view site.
/// `CDefFolderMenu` handles `rename` by calling `DoRename` on that site, so
/// `InvokeCommand` returns without an edit. F2 reaches the same method on the view itself.
/// In-place rename of the focused item. The same edit F2 starts. Not batch rename.
pub(crate) unsafe fn rename_inplace(pane: usize) -> bool {
    if crate::pane::native::showing(pane) {
        crate::pane::native::begin_rename(pane);
        return crate::pane::native::rename_hwnd().is_some();
    }
    begin_shell_rename(pane)
}

unsafe fn begin_shell_rename(pane: usize) -> bool {
    if crate::pane::recent::locked(pane) {
        return false;
    }
    let Some(fv) = rows_at(pane) else { return false };
    if fv.rename_focused().is_ok() {
        return true;
    }
    focus_view(pane);
    if fv.rename_focused().is_ok() {
        return true;
    }
    // Same flags as a new file's edit when the view will not rename in place.
    let Some(sv) = shell_at(pane) else { return false };
    let Ok(idx) = fv.focused() else { return false };
    if idx < 0 {
        return false;
    }
    let Ok(pidl) = fv.child_pidl(idx) else { return false };
    let edit = (SVSI_EDIT.0 | SVSI_DESELECTOTHERS.0 | SVSI_ENSUREVISIBLE.0 | SVSI_FOCUSED.0) as u32;
    let ok = sv.select_pidl(pidl, edit).is_ok();
    CoTaskMemFree(Some(pidl as _));
    ok
}

unsafe fn queue_shell_rename(owner: HWND, pane: usize) -> bool {
    if ctx_surface(owner) && PostMessageW(Some(owner), WM_CTX_RENAME, WPARAM(pane), LPARAM(0)).is_ok() {
        return true;
    }
    begin_shell_rename(pane)
}

/// One GetCommandString pass for observe / properties / fav_anchor / fast paste / Excel read-only / WM_INITMENUPOPUP.
#[derive(Clone, Default)]
struct VerbIndex {
    by_id: std::collections::HashMap<u32, String>,
}

thread_local! {
    static VERB_INDEX: std::cell::RefCell<Option<VerbIndex>> = const { std::cell::RefCell::new(None) };
}

impl VerbIndex {
    unsafe fn build(menu: HMENU, cm: &IContextMenu, id_first: u32, id_last: u32) -> Self {
        let mut by_id = std::collections::HashMap::new();
        let n = GetMenuItemCount(Some(menu)).max(0) as u32;
        for i in 0..n {
            if menu_sep(menu, i) {
                continue;
            }
            let id = GetMenuItemID(menu, i as i32);
            if id == u32::MAX || id < id_first || id >= id_last {
                continue;
            }
            let verb = cmd_verb(cm, (id - id_first) as usize);
            if !verb.is_empty() {
                by_id.insert(id, verb);
            }
        }
        Self { by_id }
    }

    fn verb(&self, id: u32) -> &str {
        self.by_id.get(&id).map(String::as_str).unwrap_or("")
    }

    fn row_is_properties(&self, id: u32) -> bool {
        id == ID_CTX_PROPS || properties_verb(self.verb(id))
    }

    /// Shell `"properties"` / `"Windows.properties"`, or Maguro's own `ID_CTX_PROPS`.
    unsafe fn has_properties(&self, menu: HMENU) -> bool {
        let n = GetMenuItemCount(Some(menu)).max(0) as u32;
        (0..n).any(|i| {
            if menu_sep(menu, i) {
                return false;
            }
            self.row_is_properties(GetMenuItemID(menu, i as i32))
        })
    }

    unsafe fn find_pos_after(&self, menu: HMENU, want: &str) -> Option<u32> {
        let n = GetMenuItemCount(Some(menu)).max(0) as u32;
        for i in 0..n {
            if menu_sep(menu, i) {
                continue;
            }
            let id = GetMenuItemID(menu, i as i32);
            if self.verb(id).trim().eq_ignore_ascii_case(want) {
                return Some(i + 1);
            }
        }
        None
    }

    unsafe fn fav_anchor(&self, menu: HMENU, start: u32) -> u32 {
        let n = GetMenuItemCount(Some(menu));
        if n <= 0 {
            return 0;
        }
        let mut properties = None;
        for i in start.min(n as u32)..n as u32 {
            if menu_sep(menu, i) {
                continue;
            }
            let id = GetMenuItemID(menu, i as i32);
            if self.row_is_properties(id) {
                properties = Some(i);
                break;
            }
        }
        fav_anchor(properties, n)
    }
}

/// Records shell verbs for a constructed menu. Tests use this; the real menu fills the same index.
#[cfg(test)]
pub(crate) fn remember_verbs(pairs: &[(u32, &str)]) {
    let mut by_id = std::collections::HashMap::new();
    for &(id, verb) in pairs {
        by_id.insert(id, verb.to_string());
    }
    VERB_INDEX.with(|v| *v.borrow_mut() = Some(VerbIndex { by_id }));
}

#[cfg(test)]
pub(crate) fn clear_verbs() {
    VERB_INDEX.with(|v| *v.borrow_mut() = None);
}

/// Clipboard formats that matter for Fast paste. Text and pictures are not files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FastPasteFmt {
    Hdrop,
    ShellIdList,
    FileContents,
    FileGroupDescriptorW,
    FileGroupDescriptor,
    #[cfg(test)]
    Text,
    #[cfg(test)]
    UnicodeText,
    #[cfg(test)]
    Png,
    #[cfg(test)]
    Dib,
    #[cfg(test)]
    DibV5,
    #[cfg(test)]
    Bitmap,
}

/// True when Fast paste can copy files. Empty, text-only, and image-only clipboards cannot,
/// even when shell Paste stays enabled for a picture.
pub(crate) fn fast_paste_has_files(formats: impl IntoIterator<Item = FastPasteFmt>) -> bool {
    formats.into_iter().any(|fmt| {
        matches!(
            fmt,
            FastPasteFmt::Hdrop
                | FastPasteFmt::ShellIdList
                | FastPasteFmt::FileContents
                | FastPasteFmt::FileGroupDescriptorW
                | FastPasteFmt::FileGroupDescriptor
        )
    })
}

/// `MF_STRING` when files are present. Otherwise the row stays visible and grayed.
pub(crate) fn fast_paste_menu_flags(has_files: bool) -> MENU_ITEM_FLAGS {
    if has_files { MF_STRING } else { MF_STRING | MF_GRAYED }
}

/// Registered clipboard format name. Standard formats such as `CF_HDROP` are not names.
pub(crate) fn fast_paste_fmt_name(name: &str) -> Option<FastPasteFmt> {
    match name {
        "Shell IDList Array" => Some(FastPasteFmt::ShellIdList),
        "FileContents" => Some(FastPasteFmt::FileContents),
        "FileGroupDescriptorW" => Some(FastPasteFmt::FileGroupDescriptorW),
        "FileGroupDescriptor" => Some(FastPasteFmt::FileGroupDescriptor),
        _ => None,
    }
}

/// Closes a clipboard opened for a format probe. Does not empty it.
struct ClipboardOpen;

impl Drop for ClipboardOpen {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

/// File formats currently on the clipboard. Opening failure grays Fast paste.
unsafe fn clipboard_has_pasteable_files() -> bool {
    if OpenClipboard(None).is_err() {
        return false;
    }
    let _close = ClipboardOpen;
    fast_paste_has_files(clipboard_formats())
}

unsafe fn clipboard_formats() -> Vec<FastPasteFmt> {
    let mut out = Vec::new();
    let mut fmt = 0u32;
    for _ in 0..128 {
        fmt = EnumClipboardFormats(fmt);
        if fmt == 0 {
            break;
        }
        if let Some(kind) = classify_clipboard_format(fmt) {
            out.push(kind);
        }
    }
    out
}

unsafe fn classify_clipboard_format(fmt: u32) -> Option<FastPasteFmt> {
    if fmt == CF_HDROP.0 as u32 {
        return Some(FastPasteFmt::Hdrop);
    }
    // Registered names start at 0xC000. Standard picture and text formats are not files.
    if fmt < 0xC000 {
        return None;
    }
    let mut buf = [0u16; 128];
    let n = GetClipboardFormatNameW(fmt, &mut buf);
    if n <= 0 {
        return None;
    }
    let n = (n as usize).min(buf.len());
    let name = String::from_utf16_lossy(&buf[..n]);
    fast_paste_fmt_name(&name)
}

unsafe fn remove_fast_paste(menu: HMENU) {
    if let Some(i) = menu_index(menu, ID_CTX_FAST as usize) {
        let _ = DeleteMenu(menu, i, MF_BYPOSITION);
    }
}

unsafe fn insert_fast_paste_idx(menu: HMENU, verbs: &VerbIndex) {
    if !super::ctxmenu::maguro_shown("fast") {
        remove_fast_paste(menu);
        return;
    }
    let Some(at) = verbs.find_pos_after(menu, "paste") else {
        remove_fast_paste(menu);
        return;
    };
    place_fast_paste(menu, at);
}

/// Index of the "properties" verb. Shell command ids are `id_first + offset`; separators and submenus have no id.
pub(crate) unsafe fn fav_anchor_pos(menu: HMENU, cm: &IContextMenu, id_first: u32, id_last: u32, start: u32) -> u32 {
    let n = GetMenuItemCount(Some(menu));
    if n <= 0 {
        return 0;
    }
    let mut properties = None;
    for i in start.min(n as u32)..n as u32 {
        if menu_sep(menu, i) {
            continue;
        }
        let id = GetMenuItemID(menu, i as i32);
        if id == ID_CTX_PROPS {
            properties = Some(i);
            break;
        }
        if id == u32::MAX || id < id_first || id >= id_last {
            continue;
        }
        if properties_verb(&cmd_verb(cm, (id - id_first) as usize)) {
            properties = Some(i);
            break;
        }
    }
    fav_anchor(properties, n)
}

/// Puts Fast paste directly under the shell Paste row. No row when Paste is absent.
/// Gray when the clipboard has no pasteable files. A row already in that slot stays,
/// and its enabled state is refreshed so a stale insert cannot leave it enabled.
unsafe fn insert_fast_paste(menu: HMENU, cm: &IContextMenu) {
    if !super::ctxmenu::maguro_shown("fast") {
        remove_fast_paste(menu);
        return;
    }
    let n = GetMenuItemCount(Some(menu));
    if n <= 0 {
        remove_fast_paste(menu);
        return;
    }
    let mut at = None;
    for i in 0..n as u32 {
        if menu_sep(menu, i) {
            continue;
        }
        let id = GetMenuItemID(menu, i as i32);
        if id == u32::MAX || id < 1 || id >= ID_CTX_FAV {
            continue;
        }
        if cmd_verb(cm, (id - 1) as usize).trim().eq_ignore_ascii_case("paste") {
            at = Some(i + 1);
            break;
        }
    }
    let Some(at) = at else {
        remove_fast_paste(menu);
        return;
    };
    place_fast_paste(menu, at);
}

unsafe fn place_fast_paste(menu: HMENU, at: u32) {
    place_fast_paste_with(menu, at, clipboard_has_pasteable_files());
}

unsafe fn place_fast_paste_with(menu: HMENU, mut at: u32, has_files: bool) {
    let flags = fast_paste_menu_flags(has_files);
    if let Some(i) = menu_index(menu, ID_CTX_FAST as usize) {
        if i == at {
            let state = MF_BYPOSITION | if has_files { MF_ENABLED } else { MF_GRAYED };
            let _ = EnableMenuItem(menu, i, state);
            return;
        }
        let _ = DeleteMenu(menu, i, MF_BYPOSITION);
        if i < at {
            at = at.saturating_sub(1);
        }
    }
    let label = HSTRING::from(tr(crate::Key::FastPaste));
    let _ = InsertMenuW(menu, at, flags | MF_BYPOSITION, ID_CTX_FAST as usize, &label);
}

/// Directly under the top shell Open row. A csv file selected with an xlsx file
/// often has no shared Open verb, so the row goes at the top instead.
/// Hidden unless every selected file is an Excel workbook or CSV.
unsafe fn insert_excel_idx(menu: HMENU, verbs: &VerbIndex) {
    if let Some(i) = menu_index(menu, ID_CTX_EXCEL as usize) {
        let _ = DeleteMenu(menu, i, MF_BYPOSITION);
    }
    if !super::ctxmenu::maguro_shown("excelro") {
        return;
    }
    if !super::excelro::armed() {
        return;
    }
    let at = verbs.find_pos_after(menu, "open").unwrap_or(0);
    let _ = InsertMenuW(menu, at, MF_STRING | MF_BYPOSITION, ID_CTX_EXCEL as usize, &HSTRING::from(tr(crate::Key::OpenReadOnly)));
}

/// Same row when the verb index was not kept. Shell ids stop below the app range.
unsafe fn insert_excel(menu: HMENU, cm: &IContextMenu) {
    if let Some(i) = menu_index(menu, ID_CTX_EXCEL as usize) {
        let _ = DeleteMenu(menu, i, MF_BYPOSITION);
    }
    if !super::ctxmenu::maguro_shown("excelro") {
        return;
    }
    if !super::excelro::armed() {
        return;
    }
    let n = GetMenuItemCount(Some(menu));
    if n <= 0 {
        return;
    }
    let mut at = None;
    for i in 0..n as u32 {
        if menu_sep(menu, i) {
            continue;
        }
        let id = GetMenuItemID(menu, i as i32);
        if id == u32::MAX || id < 1 || id >= ID_CTX_FAV {
            continue;
        }
        if cmd_verb(cm, (id - 1) as usize).trim().eq_ignore_ascii_case("open") {
            at = Some(i + 1);
            break;
        }
    }
    let at = at.unwrap_or(0);
    let _ = InsertMenuW(menu, at, MF_STRING | MF_BYPOSITION, ID_CTX_EXCEL as usize, &HSTRING::from(tr(crate::Key::OpenReadOnly)));
}

/// The shell's Paste row, under either verb Windows gives it.
pub(crate) fn is_paste_verb(verb: &str) -> bool {
    let v = verb.trim();
    v.eq_ignore_ascii_case("paste") || v.eq_ignore_ascii_case("windows.paste")
}

pub(crate) fn fast_paste_dest(pane: usize, background: bool, items: &[(String, bool)]) -> String {
    if !background && items.len() == 1 && !items[0].1 && is_fs(&items[0].0) {
        return items[0].0.clone();
    }
    app(|a| a.s.paths.get(pane).cloned().unwrap_or_default())
}

/// Separators often have a zero id, so GetMenuItemID cannot tell them from a command. MFT_SEPARATOR can.
pub(crate) unsafe fn menu_sep(menu: HMENU, pos: u32) -> bool {
    let mut info = MENUITEMINFOW {
        cbSize: size_of::<MENUITEMINFOW>() as u32,
        fMask: MIIM_FTYPE,
        ..Default::default()
    };
    GetMenuItemInfoW(menu, pos, true, &mut info).is_ok() && info.fType.0 & MFT_SEPARATOR.0 != 0
}

/// Verb recorded for a shell command id while this menu was built. Empty when
/// the id is Maguro's own row or the index was not built.
pub(crate) fn indexed_verb(id: u32) -> String {
    VERB_INDEX.with(|v| v.borrow().as_ref().map(|idx| idx.verb(id).to_string()).unwrap_or_default())
}

pub(crate) unsafe fn menu_index(menu: HMENU, id: usize) -> Option<u32> {
    let n = GetMenuItemCount(Some(menu)).max(0);
    (0..n).find(|&i| GetMenuItemID(menu, i) as usize == id).map(|i| i as u32)
}

/// Exactly one separator above the favourites command, and none between it and Properties.
/// Run after the shell menu is filled (and again on WM_INITMENUPOPUP, once merged items exist).
pub(crate) unsafe fn tidy_fav_item(menu: HMENU, id: usize) {
    if id == usize::MAX {
        return;
    }
    loop {
        let Some(fav) = menu_index(menu, id) else { return };
        let n = GetMenuItemCount(Some(menu)).max(0) as u32;
        if fav + 1 >= n || !menu_sep(menu, fav + 1) {
            break;
        }
        if DeleteMenu(menu, fav + 1, MF_BYPOSITION).is_err() {
            break;
        }
    }
    loop {
        let Some(fav) = menu_index(menu, id) else { return };
        let anchor = pair_top(menu, fav);
        if anchor < 2 || !menu_sep(menu, anchor - 1) || !menu_sep(menu, anchor - 2) {
            break;
        }
        if DeleteMenu(menu, anchor - 1, MF_BYPOSITION).is_err() {
            break;
        }
    }
    let Some(fav) = menu_index(menu, id) else { return };
    // Batch rename is the row directly above favourites. The separator stays above that pair.
    let anchor = pair_top(menu, fav);
    if anchor > 0 && !menu_sep(menu, anchor - 1) {
        _ = InsertMenuW(menu, anchor, MF_SEPARATOR | MF_BYPOSITION, 0, PCWSTR::null());
    }
}

/// Favourites, or the app rows sitting directly above it (batch rename, who is using).
unsafe fn pair_top(menu: HMENU, fav: u32) -> u32 {
    let mut top = fav;
    while top > 0 {
        let id = GetMenuItemID(menu, (top - 1) as i32) as u32;
        if id == ID_CTX_BATCH || id == ID_CTX_WHO || id == crate::excel::ID_CTX_EXCEL {
            top -= 1;
        } else {
            break;
        }
    }
    top
}

/// Favourites command at `at` (directly above Properties, or the last item). The separator is decided afterwards.
pub(crate) unsafe fn insert_fav(menu: HMENU, at: u32, id: usize, label: &str) {
    let n = GetMenuItemCount(Some(menu)).max(0) as u32;
    let label = HSTRING::from(label);
    if n == 0 {
        _ = AppendMenuW(menu, MF_STRING, id, &label);
        return;
    }
    _ = InsertMenuW(menu, at.min(n - 1), MF_STRING | MF_BYPOSITION, id, &label);
    tidy_fav_item(menu, id);
}

pub(crate) fn wnd_class(h: HWND) -> String {
    let mut c = [0u16; 64];
    let n = unsafe { GetClassNameW(h, &mut c) } as usize;
    String::from_utf16_lossy(&c[..n])
}

// The real Explorer menu is built by the shell. These are the windows that show it; a header
// or an in-place rename box is left alone.
pub(crate) fn ctx_surface(h: HWND) -> bool {
    matches!(wnd_class(h).as_str(), "SHELLDLL_DefView" | "DirectUIHWND" | "SysListView32")
}

pub(crate) const CTX_SUB: usize = 4;
pub(crate) const ID_CTX_FAV: u32 = 0x8000; // outside the id range handed to IContextMenu::QueryContextMenu
pub(crate) const ID_CTX_PROPS: u32 = 0x8001; // folder Properties, added when the background menu has none (Windows 10)
pub(crate) const ID_CTX_BATCH: u32 = 0x8002; // batch rename, also outside the shell id range
pub(crate) const ID_CTX_FAST: u32 = 0x8003; // Fast paste, also outside the shell id range
pub(crate) const ID_CTX_WHO: u32 = 0x8004; // who is using this file, also outside the shell id range
pub(crate) const ID_CTX_REVEAL: u32 = 0x8005; // Recent files: show the target in its folder
pub(crate) const ID_CTX_EXCEL: u32 = 0x8006; // open Excel read-only, also outside the shell id range

pub(crate) struct MenuBridge {
    pub(crate) cm3: Option<IContextMenu3>,
    pub(crate) cm2: Option<IContextMenu2>,
}

thread_local! {
    static MENU_BRIDGE: RefCell<Option<MenuBridge>> = const { RefCell::new(None) };
    static CTX_MENU: Cell<isize> = const { Cell::new(0) }; // top HMENU; separator cleanup also walks its submenus
    static CTX_BACKGROUND: Cell<bool> = const { Cell::new(false) };
    static CTX_PANE: Cell<usize> = const { Cell::new(0) };
    static NEW_BEFORE: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static CTX_FOLDER: Cell<bool> = const { Cell::new(false) };
    static WHO_PATH: RefCell<Option<String>> = const { RefCell::new(None) };
    /// Posted Shift (a harness button) does not update `GetKeyState`.
    static MENU_SHIFT: Cell<bool> = const { Cell::new(false) };
}

/// Last menu the drawn list opened. `open` in the harness is [`CTX_OPEN`].
static LAST_MENU: Mutex<(usize, Vec<String>)> = Mutex::new((0, Vec::new()));

struct ClearShift;
impl Drop for ClearShift {
    fn drop(&mut self) {
        MENU_SHIFT.with(|cell| cell.set(false));
    }
}

pub(crate) fn menu_is_open() -> bool {
    CTX_OPEN.load(Ordering::Acquire)
}

/// Shift for `CMF_EXTENDEDVERBS`. A real key and a posted click both count.
fn menu_shift() -> bool {
    (unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0) || MENU_SHIFT.with(|cell| cell.get())
}

pub(crate) fn context_menu_state() -> serde_json::Value {
    let menu = CTX_MENU.with(|cell| HMENU(cell.get() as *mut _));
    let live = unsafe { menu_texts(menu) };
    // `CTX_OPEN` stays set while the slow label probe runs after the popup is gone.
    let open = menu_is_open() && !menu.0.is_null() && live.0 > 0;
    let (count, labels) = if open { live } else { LAST_MENU.lock().unwrap_or_else(|err| err.into_inner()).clone() };
    let shown: Vec<String> = labels.into_iter().take(20).collect();
    serde_json::json!({"open": open, "count": count, "labels": shown})
}

unsafe fn menu_texts(menu: HMENU) -> (usize, Vec<String>) {
    if menu.0.is_null() {
        return (0, Vec::new());
    }
    let n = GetMenuItemCount(Some(menu)).max(0) as usize;
    let mut labels = Vec::with_capacity(n);
    for i in 0..n {
        if menu_sep(menu, i as u32) {
            labels.push("---".to_string());
        } else {
            labels.push(super::ctxmenu::item_text(menu, i as u32));
        }
    }
    (n, labels)
}

unsafe fn remember_menu(menu: HMENU) {
    let (count, labels) = menu_texts(menu);
    let labels: Vec<String> = labels.into_iter().take(20).collect();
    *LAST_MENU.lock().unwrap_or_else(|err| err.into_inner()) = (count, labels);
}

pub(crate) static CTX_OPEN: AtomicBool = AtomicBool::new(false);

pub(crate) struct ClearBridge;
impl Drop for ClearBridge {
    fn drop(&mut self) {
        MENU_BRIDGE.with(|b| *b.borrow_mut() = None);
    VERB_INDEX.with(|v| *v.borrow_mut() = None);
        CTX_MENU.with(|m| m.set(0));
        CTX_BACKGROUND.with(|c| c.set(false));
        CTX_FOLDER.with(|c| c.set(false));
        CTX_OPEN.store(false, Ordering::Release);
        crate::pane::marks_overlay::note_menu(false);
    }
}

pub(crate) unsafe fn hook_ctx_hwnd(h: HWND, i: usize) {
    if !h.0.is_null() && ctx_surface(h) {
        _ = SetWindowSubclass(h, Some(ctx_proc), CTX_SUB, i);
    }
}

pub(crate) unsafe fn hook_ctx(i: usize) {
    let Some(sv) = shell_at(i) else { return };
    let Ok(view) = sv.window() else { return };
    hook_ctx_hwnd(view, i);
    let mut after = None;
    loop {
        let Ok(c) = FindWindowExW(Some(view), after, PCWSTR::null(), PCWSTR::null()) else { break };
        if c.0.is_null() {
            break;
        }
        hook_ctx_hwnd(c, i);
        let mut inner = None;
        loop {
            let Ok(g) = FindWindowExW(Some(c), inner, PCWSTR::null(), PCWSTR::null()) else { break };
            if g.0.is_null() {
                break;
            }
            hook_ctx_hwnd(g, i);
            inner = Some(g);
        }
        after = Some(c);
    }
}

#[repr(C)]
pub(crate) struct LvHit {
    pub(crate) pt: POINT,
    pub(crate) flags: u32,
    pub(crate) item: i32,
    pub(crate) sub: i32,
    pub(crate) group: i32,
}

// Right-click on a row the view hasn't selected yet: select it, unless it is already part of
// a multi-selection (Explorer keeps that selection).
pub(crate) unsafe fn select_clicked(i: usize, screen: POINT) {
    let Some(fv) = rows_at(i) else { return };
    let lv = fv.items_hwnd();
    // Win10's items view has no LVM_HITTEST. The accessible row name is the shell display name.
    if !is_sys_list(lv) {
        select_accessible_row(i, screen);
        return;
    }
    let mut pt = screen;
    if !ScreenToClient(lv, &mut pt).as_bool() {
        return;
    }
    let mut hit = LvHit { pt, flags: 0, item: -1, sub: 0, group: 0 };
    let idx = SendMessageW(lv, 0x1012, None, Some(LPARAM(&mut hit as *mut _ as isize))).0 as i32; // LVM_HITTEST
    if idx < 0 {
        return;
    }
    let Ok(pidl) = fv.child_pidl(idx) else { return };
    let selected = fv.selection_state(pidl).unwrap_or(0) & SVSI_SELECT.0 as u32 != 0;
    CoTaskMemFree(Some(pidl as _));
    if !selected {
        _ = fv.select_index(idx, (SVSI_SELECT.0 | SVSI_DESELECTOTHERS.0 | SVSI_FOCUSED.0) as u32);
    }
}

pub(crate) unsafe fn selection_pidls(i: usize) -> Vec<*mut ITEMIDLIST> {
    let Some(fv) = rows_at(i) else { return Vec::new() };
    let Ok(en) = fv.selected_enum() else { return Vec::new() };
    let mut out = Vec::new();
    loop {
        let mut slot = [std::ptr::null_mut()];
        let mut n = 0u32;
        let hr = en.Next(&mut slot, Some(&mut n));
        if !hr.is_ok() || n == 0 || slot[0].is_null() || out.len() == 2000 {
            break;
        }
        out.push(slot[0]);
    }
    out
}

/// Selected folders and files. The bool is true for a file.
pub(crate) unsafe fn selected_items(i: usize) -> Vec<(String, bool)> {
    let Some(fv) = rows_at(i) else { return Vec::new() };
    let Ok(arr) = fv.selected_items() else { return Vec::new() };
    let n = arr.GetCount().unwrap_or(0).min(500);
    let mut out = Vec::new();
    for k in 0..n {
        let Ok(it) = arr.GetItemAt(k) else { continue };
        // A failed attribute read is not a file. Leaving it unknown keeps Open from claiming it;
        // the handoff still browses this pane if the verb launches us.
        let file = item_is_container(&it) != Some(true);
        if let Ok(p) = it.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING) {
            let p = pwstr(p);
            if !p.is_empty() {
                out.push((p, file));
            }
        }
    }
    out
}

pub(crate) unsafe fn forward_menu(msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    MENU_BRIDGE.with(|b| {
        let b = b.borrow();
        let b = b.as_ref()?;
        unsafe {
            if let Some(cm3) = &b.cm3 {
                let mut lr = LRESULT(0);
                if cm3.HandleMenuMsg2(msg, wp, lp, Some(&mut lr)).is_ok() {
                    return Some(lr);
                }
            }
            if let Some(cm2) = &b.cm2 {
                if cm2.HandleMenuMsg(msg, wp, lp).is_ok() {
                    return Some(LRESULT(0));
                }
            }
        }
        None
    })
}

// Shell menu for the pane. Favourites sits directly above Properties. Batch rename sits
// directly above favourites. Returns false when the shell menu could not be built.
pub(crate) unsafe fn show_ctx(i: usize, pt: POINT) -> bool {
    if CTX_OPEN.swap(true, Ordering::AcqRel) {
        return true;
    }
    crate::pane::marks_overlay::note_menu(true);
    let t_pre = std::time::Instant::now();
    let _open = ClearBridge;
    let Some(sv) = shell_at(i) else { return false };
    let owner = sv.window().unwrap_or_else(|_| app(|a| a.main));
    if owner.0.is_null() {
        return false;
    }
    let t_select = std::time::Instant::now();
    select_clicked(i, pt);
    super::ctxmenu::log_phase("select", t_select);
    let items = selected_items(i);
    let paths: Vec<String> = items.iter().map(|(p, _)| p.clone()).collect();
    let pidls = selection_pidls(i);
    let refs: Vec<*const ITEMIDLIST> = pidls.iter().copied().map(|p| p as *const ITEMIDLIST).collect();
    let background = refs.is_empty();
    let props = if background { app(|a| a.s.paths.get(i).cloned().unwrap_or_default()) } else { String::new() };
    let targets = super::ctxmenu::click_targets(background, &items);
    // Same shell menu as an unfiltered click. Disabled commands are removed afterwards.
    // The probe is also how a handler's own menu strings are learned. It is not shown.
    let t_arm = std::time::Instant::now();
    let _probe = rows_at(i)
        .and_then(|fv| fv.parent_folder().ok())
        .map(|folder| super::ctxmenu::arm_probe(owner, &folder, &refs));
    if super::ctxmenu::needs_filter(targets) {
        super::ctxmenu::arm_strip(targets);
    }
    super::ctxmenu::log_phase("probe-arm", t_arm);
    let t_cm = std::time::Instant::now();
    let cm = if background {
        sv.background_menu().ok()
    } else if let Some(folder) = rows_at(i).and_then(|fv| fv.parent_folder().ok()) {
        folder.GetUIObjectOf::<IContextMenu>(owner, &refs, None).ok().or_else(|| sv.selection_menu().ok())
    } else {
        sv.selection_menu().ok()
    };
    super::ctxmenu::log_phase("get-cm", t_cm);
    for p in pidls {
        CoTaskMemFree(Some(p as _));
    }
    let Some(cm) = cm else {
        let _ = super::ctxmenu::take_strip();
        return false;
    };
    popup_ctx(owner, cm, &paths, &items, background, true, &props, pt, i, t_pre)
}

/// Shell menu for the drawn list. Same `popup_ctx` as the Explorer list: the folder's
/// own `IContextMenu`, the same hiding pass, and the same Maguro rows. `background`
/// is the empty-space hit. The selection is whatever the list already applied.
pub(crate) unsafe fn show_native_ctx(pane: usize, pt: POINT, background: bool, shift: bool) -> bool {
    if CTX_OPEN.swap(true, Ordering::AcqRel) {
        return true;
    }
    crate::pane::marks_overlay::note_menu(true);
    let t_pre = std::time::Instant::now();
    let _open = ClearBridge;
    MENU_SHIFT.with(|cell| cell.set(shift));
    let _shift = ClearShift;
    let owner = {
        let list = crate::pane::native::list_hwnd(pane);
        if list.0.is_null() { app(|a| a.main) } else { list }
    };
    if owner.0.is_null() {
        return false;
    }
    let _ = SetFocus(Some(owner));
    let items = if background { Vec::new() } else { selected_items(pane) };
    if !background && items.is_empty() {
        return false;
    }
    let paths: Vec<String> = items.iter().map(|(path, _)| path.clone()).collect();
    let Some(fv) = rows_at(pane) else { return false };
    let Ok(folder) = fv.parent_folder() else { return false };
    let props = if background { fv_folder(pane) } else { String::new() };
    let pidls = if background { Vec::new() } else { child_pidls(&folder, &paths) };
    let refs: Vec<*const ITEMIDLIST> = pidls.iter().copied().map(|pidl| pidl as *const ITEMIDLIST).collect();
    let t_arm = std::time::Instant::now();
    let _probe = super::ctxmenu::arm_probe(owner, &folder, &refs);
    let targets = super::ctxmenu::click_targets(background, &items);
    if super::ctxmenu::needs_filter(targets) {
        super::ctxmenu::arm_strip(targets);
    }
    super::ctxmenu::log_phase("probe-arm", t_arm);
    let t_cm = std::time::Instant::now();
    let cm = if background {
        // The folder's own menu has no Paste. The empty-space menu does, so Fast paste has a row under it.
        // Build it from this folder's view, with a window, so Paste is not greyed out.
        match crate::pane::native_background_menu(Some(pane), &folder, owner) {
            Some(cm) => cm,
            None => {
                let _ = super::ctxmenu::take_strip();
                return false;
            }
        }
    } else {
        match folder.GetUIObjectOf::<IContextMenu>(owner, &refs, None).ok().or_else(|| menu_for_paths(&paths)) {
            Some(cm) => cm,
            None => {
                for pidl in pidls {
                    CoTaskMemFree(Some(pidl as _));
                }
                let _ = super::ctxmenu::take_strip();
                return false;
            }
        }
    };
    super::ctxmenu::log_phase("get-cm", t_cm);
    for pidl in pidls {
        CoTaskMemFree(Some(pidl as _));
    }
    let shown = popup_ctx(owner, cm, &paths, &items, background, true, &props, pt, pane, t_pre);
    crate::pane::native::ctxmenu::clear_menu_view();
    crate::pane::clear_native_menu_view();
    shown
}

fn fv_folder(pane: usize) -> String {
    crate::pane::native::selected_folder(pane).unwrap_or_else(|| app(|a| a.s.paths.get(pane).cloned().unwrap_or_default()))
}

/// Relative child pidls. `GetUIObjectOf` does not take absolute pidls.
unsafe fn child_pidls(folder: &IShellFolder, paths: &[String]) -> Vec<*mut ITEMIDLIST> {
    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        let name = path.trim_end_matches(['\\', '/']).rsplit(['\\', '/']).next().unwrap_or(path);
        if name.is_empty() {
            continue;
        }
        let mut child = std::ptr::null_mut();
        let wide = HSTRING::from(name);
        if folder.ParseDisplayName(HWND::default(), None, &wide, None, &mut child, std::ptr::null_mut()).is_ok() && !child.is_null() {
            out.push(child);
        }
    }
    out
}

/// Explorer menu for files that are not the pane's current selection (search results, by full path).
/// The favourites item is inserted the same way as a click in the file list.
pub(crate) unsafe fn show_paths_ctx(i: usize, items: &[(String, bool)], pt: POINT) -> bool {
    if items.is_empty() {
        return false;
    }
    if CTX_OPEN.swap(true, Ordering::AcqRel) {
        return true;
    }
    crate::pane::marks_overlay::note_menu(true);
    let _open = ClearBridge;
    let Some(sv) = shell_at(i) else { return false };
    let owner = sv.window().unwrap_or_else(|_| app(|a| a.main));
    if owner.0.is_null() {
        return false;
    }
    let paths: Vec<String> = items.iter().map(|(p, _)| p.clone()).collect();
    let targets = super::ctxmenu::click_targets(false, items);
    let _probe = super::ctxmenu::arm_probe_paths(owner, items);
    if super::ctxmenu::needs_filter(targets) {
        super::ctxmenu::arm_strip(targets);
    }
    let Some(cm) = menu_for_paths(&paths) else {
        let _ = super::ctxmenu::take_strip();
        return false;
    };
    popup_ctx(owner, cm, &paths, items, false, false, "", pt, i, std::time::Instant::now())
}

pub(crate) unsafe fn menu_for_paths(paths: &[String]) -> Option<IContextMenu> {
    let mut pidls: Vec<*mut ITEMIDLIST> = Vec::new();
    for p in paths {
        let mut pidl = std::ptr::null_mut();
        if SHParseDisplayName(&HSTRING::from(p), None, &mut pidl, 0, None).is_ok() && !pidl.is_null() {
            pidls.push(pidl);
        }
    }
    if pidls.is_empty() {
        return None;
    }
    let refs: Vec<*const ITEMIDLIST> = pidls.iter().copied().map(|p| p as *const ITEMIDLIST).collect();
    let menu = SHCreateShellItemArrayFromIDLists(&refs).ok().and_then(|arr| arr.BindToHandler::<_, IContextMenu>(None, &BHID_SFUIObject).ok());
    for p in pidls {
        CoTaskMemFree(Some(p as _));
    }
    menu
}

fn open_cm() -> Option<IContextMenu> {
    MENU_BRIDGE.with(|b| {
        let b = b.borrow();
        let b = b.as_ref()?;
        if let Some(cm) = &b.cm3 {
            if let Ok(cm) = cm.cast() {
                return Some(cm);
            }
        }
        b.cm2.as_ref().and_then(|cm| cm.cast().ok())
    })
}

/// One New folder on a background menu, then no dangling separators.
unsafe fn finish_shell_menu(menu: HMENU, cm: Option<&IContextMenu>, background: bool) {
    if background {
        super::ctxmenu::dedupe_new_folder(menu, cm);
    }
    super::ctxmenu::normalize_menu(menu);
}

struct ClearPackIds;
impl Drop for ClearPackIds {
    fn drop(&mut self) {
        super::ctxpack::clear_ids();
    }
}

struct ClearWho;
impl Drop for ClearWho {
    fn drop(&mut self) {
        WHO_PATH.with(|p| *p.borrow_mut() = None);
    }
}

struct ClearExcel;
impl Drop for ClearExcel {
    fn drop(&mut self) {
        super::excelro::clear();
    }
}

/// A folder or drive click. Files and an empty background stay with the shell's own order.
pub(crate) fn folder_menu_click(background: bool, items: &[(String, bool)]) -> bool {
    !background && !items.is_empty() && items.iter().all(|(_, file)| !*file)
}

/// One filesystem file. Folders and a background click have no single file to ask about.
fn who_path(items: &[(String, bool)], background: bool) -> Option<String> {
    if background || items.len() != 1 {
        return None;
    }
    let (path, file) = &items[0];
    if *file && is_fs(path) { Some(path.clone()) } else { None }
}

/// Drop verbs that would change the Recent folder. App commands sit at 0x8000 and above.
unsafe fn strip_recent_writes(menu: HMENU, cm: &IContextMenu) {
    let n = GetMenuItemCount(Some(menu)).max(0);
    let mut drop_at = Vec::new();
    for i in 0..n as u32 {
        if menu_sep(menu, i) {
            continue;
        }
        let id = GetMenuItemID(menu, i as i32);
        if id == u32::MAX || id < 1 || id >= ID_CTX_FAV {
            continue;
        }
        if crate::pane::recent::write_verb(&cmd_verb(cm, (id - 1) as usize)) {
            drop_at.push(i);
        }
    }
    for i in drop_at.into_iter().rev() {
        let _ = DeleteMenu(menu, i, MF_BYPOSITION);
    }
}

/// Directly above batch rename (or favourites, if that row is the one present).
unsafe fn insert_who(menu: HMENU) {
    if let Some(i) = menu_index(menu, ID_CTX_WHO as usize) {
        let _ = DeleteMenu(menu, i, MF_BYPOSITION);
    }
    if !super::ctxmenu::maguro_shown("who") {
        return;
    }
    let Some(path) = WHO_PATH.with(|p| p.borrow().clone()) else { return };
    if path.is_empty() {
        return;
    }
    let anchor = VERB_INDEX.with(|v| v.borrow().as_ref().map(|verbs| verbs.fav_anchor(menu, 0)).unwrap_or(0));
    let at = who_insert_at(menu_index(menu, ID_CTX_BATCH as usize), menu_index(menu, ID_CTX_FAV as usize), anchor);
    let label = HSTRING::from(tr(crate::Key::WhoIsUsingThisFile));
    _ = InsertMenuW(menu, at, MF_STRING | MF_BYPOSITION, ID_CTX_WHO as usize, &label);
}

unsafe fn insert_term_admin_idx(menu: HMENU, verbs: &VerbIndex) {
    super::termadmin::insert(menu, |id| verbs.verb(id).to_string());
}

unsafe fn insert_term_admin(menu: HMENU, cm: &IContextMenu) {
    super::termadmin::insert(menu, |id| {
        if id == u32::MAX || id < 1 || id >= ID_CTX_FAV {
            String::new()
        } else {
            cmd_verb(cm, (id - 1) as usize)
        }
    });
}

/// `CMINVOKECOMMANDINFOEX.lpDirectoryW`. The windows crate does not export the flag.
const CMIC_MASK_UNICODE: u32 = 0x0000_4000;

/// Folder a background shell command starts in. There is no selected item, so
/// other apps take the working directory (and `%V`). A file click already
/// carries its path. Shell places and paths that are not a real directory stay unset.
fn shell_work_dir(background: bool, shown: &str) -> Option<String> {
    if !background {
        return None;
    }
    let dir = super::termadmin::terminal_folder(true, shown, &[])?;
    Path::new(&dir).is_dir().then_some(dir)
}

/// One shell invoke runs in `dir`. The process directory goes back afterwards.
struct WorkDir {
    prev: Option<std::path::PathBuf>,
}

impl WorkDir {
    fn enter(dir: &str) -> Self {
        let prev = std::env::current_dir().ok();
        if std::env::set_current_dir(dir).is_ok() {
            Self { prev }
        } else {
            Self { prev: None }
        }
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        if let Some(prev) = self.prev.take() {
            let _ = std::env::set_current_dir(prev);
        }
    }
}

/// Native list: run a mapped command. `false` leaves the shell invoke path.
unsafe fn native_menu_command(pane: usize, owner: HWND, cmd: u32, background: bool, items: &[(String, bool)], props_folder: &str) -> bool {
    if !crate::pane::native::showing(pane) {
        return false;
    }
    let Some(native) = crate::pane::native::ctxmenu::mapped_command(cmd) else { return false };
    if native == crate::pane::native::ctxmenu::NativeCmd::NewItem {
        NEW_BEFORE.with(|slot| *slot.borrow_mut() = crate::pane::native::ctxmenu::listed_names(pane));
        return false;
    }
    if native == crate::pane::native::ctxmenu::NativeCmd::Open {
        return false;
    }
    crate::pane::native::ctxmenu::run_native_command(pane, owner, native, background, items, props_folder, menu_shift())
}

unsafe fn popup_ctx(owner: HWND, cm: IContextMenu, paths: &[String], items: &[(String, bool)], background: bool, pane_selection: bool, props_folder: &str, pt: POINT, pane: usize, t_pre: std::time::Instant) -> bool {
    super::excelro::arm(background, items);
    let _clear_excel = ClearExcel;
    super::termadmin::arm(super::termadmin::terminal_folder(background, props_folder, items));
    let _clear_term = super::termadmin::ClearTerm;
    let _pack_ids = ClearPackIds;
    let _clear_who = ClearWho;
    WHO_PATH.with(|p| *p.borrow_mut() = who_path(items, background));
    CTX_BACKGROUND.with(|c| c.set(background));
    CTX_PANE.with(|c| c.set(pane));
    let folder_click = folder_menu_click(background, items);
    CTX_FOLDER.with(|c| c.set(folder_click));
    let Ok(menu) = CreatePopupMenu() else { return false };
    let mut flags = CMF_EXPLORE | CMF_CANRENAME;
    if !background {
        flags |= CMF_ITEMMENU;
    }
    if menu_shift() {
        flags |= CMF_EXTENDEDVERBS;
    }
    let t_query = std::time::Instant::now();
    let hr = cm.QueryContextMenu(menu, 0, 1, 0x7FFF, flags);
    super::ctxmenu::log_phase("query", t_query);
    if !hr.is_ok() {
        let _ = super::ctxmenu::take_strip();
        _ = DestroyMenu(menu);
        return false;
    }
    // Handlers are in memory now. A later idle period is measured from this menu.
    super::warmup::note_menu();
    let targets = super::ctxmenu::click_targets(background, items);
    // First open pays for the shell-extension catalogue scan once; strip/observe then hit the cache.
    let t_cat = std::time::Instant::now();
    super::ctxmenu::ensure_catalogue();
    super::ctxmenu::log_phase("catalogue", t_cat);
    // Labels are learned after TrackPopupMenu so settings writes are not on the open path.
    // One GetCommandString pass first; strip/app-insert reuse the index (and warm the COM cache).
    let t_verbs = std::time::Instant::now();
    let verbs = VerbIndex::build(menu, &cm, 1, ID_CTX_FAV);
    VERB_INDEX.with(|v| *v.borrow_mut() = Some(verbs.clone()));
    super::ctxmenu::log_phase("verbs-walk", t_verbs);
    let strip = super::ctxmenu::take_strip();
    if strip != 0 {
        let t_strip = std::time::Instant::now();
        super::ctxmenu::strip_disabled(menu, &cm, strip);
        super::ctxmenu::log_phase("strip", t_strip);
    }
    // The background menu of some views (Windows 10) comes without Properties. Add the folder's own.
    let t_app = std::time::Instant::now();
    let mut add_props = false;
    if background && super::ctxmenu::maguro_shown("props") {
        let has = verbs.has_properties(menu);
        let n = GetMenuItemCount(Some(menu)).max(0) as u32;
        if !has && n > 0 {
            if !menu_sep(menu, n - 1) {
                _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            }
            _ = AppendMenuW(menu, MF_STRING, ID_CTX_PROPS as usize, &HSTRING::from(tr(crate::Key::Properties)));
            add_props = true;
        }
    }
    if !paths.is_empty() && super::ctxmenu::maguro_shown("fav") {
        let at = verbs.fav_anchor(menu, 0);
        insert_fav(menu, at, ID_CTX_FAV as usize, fav_menu_label(&paths));
    }
    // Directly above favourites, in the normal menu and after a filtered shell menu.
    // Background clicks have nothing to rename. Recent files is read-only, so no rename there.
    if !background && !paths.is_empty() && !crate::pane::recent::locked(pane) && super::ctxmenu::maguro_shown("batch") {
        let at = batch_insert_at(menu_index(menu, ID_CTX_FAV as usize), verbs.fav_anchor(menu, 0));
        let label = HSTRING::from(crate::rename::menu_label());
        _ = InsertMenuW(menu, at, MF_STRING | MF_BYPOSITION, ID_CTX_BATCH as usize, &label);
    }
    insert_who(menu);
    crate::excel::insert_menu(menu, items);
    // Next to Favourites (or above Properties on a background click). Only commands that fit this click.
    if !paths.is_empty() {
        let at = menu_index(menu, ID_CTX_FAV as usize).map(|i| i + 1).unwrap_or_else(|| verbs.fav_anchor(menu, 0));
        crate::winmerge::insert_ctx(menu, at, pane, items);
    } else if background {
        let at = verbs.fav_anchor(menu, 0);
        crate::winmerge::insert_ctx(menu, at, pane, items);
    }
    super::ctxmenu::log_phase("app-insert", t_app);
    // After strip. Enabled packaged commands are inserted in the upper group, not after Properties.
    let t_inject = std::time::Instant::now();
    super::ctxpack::inject_menu(menu, paths, items, background, props_folder);
    super::ctxpack::strip_off_rows(menu);
    super::ctxmenu::log_phase("inject", t_inject);
    // After every removal and insertion. The shell can still add a row when the menu opens.
    finish_shell_menu(menu, Some(&cm), background);
    tidy_fav_item(menu, ID_CTX_FAV as usize);
    insert_fast_paste_idx(menu, &verbs);
    if crate::pane::recent::locked(pane) {
        strip_recent_writes(menu, &cm);
        if let Some(i) = menu_index(menu, ID_CTX_FAST as usize) {
            let _ = DeleteMenu(menu, i, MF_BYPOSITION);
        }
        if !background && items.len() == 1 && super::ctxmenu::maguro_shown("reveal") {
            let label = HSTRING::from(crate::pane::recent::reveal_label());
            let _ = InsertMenuW(menu, 0, MF_STRING | MF_BYPOSITION, ID_CTX_REVEAL as usize, &label);
        }
    }
    insert_excel_idx(menu, &verbs);
    // Directly under Open in Terminal, with that row's enabled state.
    insert_term_admin_idx(menu, &verbs);
    if !background && !items.is_empty() {
        super::ctxmenu::insert_mark_item(menu, items);
    }
    crate::archive::menu::insert(menu, items, background, props_folder);
    crate::diskusage::insert(menu, items, background, props_folder);
    // After every insert, including mark. Shell Properties and ID_CTX_PROPS stay last.
    super::ctxmenu::pin_properties_last(menu);
    // Folder and drive clicks: Open is the top default. The Maguro verb is hidden in this menu only.
    if folder_click {
        super::ctxmenu::pin_folder_open(menu);
    }
    super::ctxmenu::dump_menu_items(if background { "background" } else if items.first().is_some_and(|(_, f)| !*f) { "folder" } else { "file" }, menu);
    super::ctxmenu::log_phase("total-pre", t_pre);
    if crate::pane::native::showing(pane) {
        crate::pane::native::ctxmenu::sync_paste_items(menu, &cm);
        if background {
            crate::pane::native::ctxmenu::sync_native_checks(menu, pane);
        }
        crate::pane::native::ctxmenu::arm_command_map(menu, &cm, background);
    }
    MENU_BRIDGE.with(|b| {
        *b.borrow_mut() = Some(MenuBridge { cm3: cm.cast().ok(), cm2: cm.cast().ok() });
    });
    CTX_MENU.with(|m| m.set(menu.0 as isize));
    let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_TOPALIGN, pt.x, pt.y, None, owner, None).0;
    let mut start_rename = false;
    let mut start_native_rename = false;
    let mut search_rename: Option<String> = None;
    super::ctxmenu::observe_menu(menu, &cm, targets);
    MENU_BRIDGE.with(|b| *b.borrow_mut() = None);
    if cmd == ID_CTX_REVEAL as i32 {
        if let Some((path, _)) = items.first() {
            crate::pane::recent::show_item(pane, path);
        }
    } else if cmd == ID_CTX_WHO as i32 {
        if let Some(path) = WHO_PATH.with(|p| p.borrow().clone()) {
            super::inuse::show_who(owner, &path);
        }
    } else if cmd == ID_CTX_FAST as i32 {
        let dest = fast_paste_dest(pane, background, items);
        super::fileop::try_fast_paste(pane, Some(dest));
    } else if cmd == crate::excel::ID_CTX_EXCEL as i32 {
        crate::excel::run(owner, items);
    } else if cmd == ID_CTX_EXCEL as i32 {
        super::excelro::open_readonly(owner);
    } else if cmd == super::termadmin::ID_CTX_TERM as i32 {
        if let Some(folder) = super::termadmin::folder() {
            super::termadmin::launch(owner, &folder);
        }
    } else if cmd == super::ctxmenu::ID_CTX_MARK as i32 {
        crate::marks::toggle_items(items);
    } else if crate::archive::menu::handles(cmd) {
        crate::archive::menu::run(cmd, owner, pane, items, props_folder);
    } else if crate::diskusage::handles(cmd) {
        crate::diskusage::run(owner, pane, items, background, props_folder);
    } else if cmd == ID_CTX_BATCH as i32 {
        // The pane's own menu can re-read the selection in view order. Search results pass their paths.
        if pane_selection {
            crate::rename::open_pane(pane);
        } else {
            crate::rename::open_paths(owner, items);
        }
    } else if cmd == ID_CTX_FAV as i32 {
        let remove = app(|a| paths.iter().all(|p| a.s.is_fav(p)));
        set_entries(items, !remove);
    } else if add_props && cmd == ID_CTX_PROPS as i32 {
        if !props_folder.is_empty() {
            _ = SHObjectProperties(Some(owner), SHOP_FILEPATH, &HSTRING::from(props_folder), None);
        }
    } else if crate::winmerge::ctx_command(owner, cmd, pane, items) {
    } else if super::ctxpack::invoke_menu_command(cmd as u32, paths, background, props_folder) {
    } else if cmd > 0 && native_menu_command(pane, owner, cmd as u32, background, items, props_folder) {
    } else if cmd > 0 {
        let offset = (cmd as u32 - 1) as usize;
        let verb = cmd_verb(&cm, offset);
        // Paste runs the copy or move on Maguro's worker. The shell's Paste would run it here,
        // on the UI thread, and freeze the window until it finished. Virtual items stay with it.
        let paste_verb = if verb.is_empty() { cmd_verb_ansi(&cm, offset) } else { verb.clone() };
        let pasted = is_paste_verb(&paste_verb)
            && !crate::pane::recent::locked(pane)
            && super::fileop::try_paste_to(pane, fast_paste_dest(pane, background, items));
        if !pasted {
        let default_item = GetMenuDefaultItem(menu, 0, GET_MENU_DEFAULT_ITEM_FLAGS(0)) as i32 == cmd;
        // The shell item stays on the menu. InvokeCommand has no view site, so it does not edit.
        // A file-pane click uses the view's own F2. A search hit is not that selection.
        let rename_verb = if is_rename_verb(&verb) { true } else { verb.is_empty() && is_rename_verb(&cmd_verb_ansi(&cm, offset)) };
        match ctx_rename_target(background, pane_selection, rename_verb, items.len() == 1) {
            Some(CtxRename::ShellView) if crate::pane::native::showing(pane) => start_native_rename = true,
            Some(CtxRename::ShellView) => start_rename = true,
            Some(CtxRename::SearchHit) => search_rename = Some(items[0].0.clone()),
            None if !claim_folder_open(pane, &verb, items, default_item) => {
            let work = shell_work_dir(background, props_folder);
            let work_wide = work.as_ref().map(|dir| dir.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>());
            let _restore = work.as_deref().map(WorkDir::enter);
            let mut ici = CMINVOKECOMMANDINFOEX {
                cbSize: size_of::<CMINVOKECOMMANDINFOEX>() as u32,
                hwnd: owner,
                lpVerb: PCSTR(offset as *const u8),
                lpVerbW: PCWSTR(offset as *const u16),
                lpDirectoryW: work_wide.as_ref().map(|w| PCWSTR(w.as_ptr())).unwrap_or(PCWSTR::null()),
                nShow: SW_SHOWNORMAL.0 as i32,
                ..Default::default()
            };
            if work_wide.is_some() {
                ici.fMask |= CMIC_MASK_UNICODE;
            }
            if GetKeyState(VK_SHIFT.0 as i32) < 0 {
                ici.fMask |= CMIC_MASK_SHIFT_DOWN;
            }
            if GetKeyState(VK_CONTROL.0 as i32) < 0 {
                ici.fMask |= CMIC_MASK_CONTROL_DOWN;
            }
            // Open returns before a DDE server is ready. Delete, rename, properties
            // and the rest stay synchronous: the caller reads the result.
            // Shift or Ctrl can turn Open into a chooser, so the error dialog stays.
            let mut extra = crate::shell::fileopen::open_invoke_mask(&verb, default_item);
            if extra != 0 && (GetKeyState(VK_SHIFT.0 as i32) < 0 || GetKeyState(VK_CONTROL.0 as i32) < 0) {
                extra &= !crate::shell::fileopen::CMIC_MASK_FLAG_NO_UI;
            }
            if extra != 0 {
                ici.fMask |= extra;
                crate::shell::openlog::trace("input", || format!("source=menu verb={verb}"));
                crate::shell::openlog::trace("launch-before", || format!("source=menu mode=invoke verb={verb} mask={:#x}", ici.fMask));
            }
            let hr = cm.InvokeCommand(&ici as *const CMINVOKECOMMANDINFOEX as *const CMINVOKECOMMANDINFO);
            if crate::pane::native::showing(pane) && background {
                let before = NEW_BEFORE.with(|slot| slot.borrow().clone());
                if !before.is_empty() || crate::pane::native::ctxmenu::mapped_command(cmd as u32) == Some(crate::pane::native::ctxmenu::NativeCmd::NewItem) {
                    crate::pane::native::ctxmenu::finish_new_item(pane, &before);
                    NEW_BEFORE.with(|slot| slot.borrow_mut().clear());
                }
            }
            let _ = &work_wide;
            if extra != 0 {
                crate::shell::openlog::trace("launch-after", || {
                    let err = hr.as_ref().err().map(|e| e.code().0).unwrap_or(0);
                    let ok = hr.is_ok() as u8;
                    format!("source=menu mode=invoke ok={ok} err={err} verb={verb}")
                });
                if hr.is_err() {
                    _ = MessageBeep(MB_ICONWARNING);
                }
            }
            }
            None => {}
        }
        }
    }
    remember_menu(menu);
    _ = DestroyMenu(menu);
    // Label probes CoCreate handlers. The popup is already gone, so this is not the wait to open it.
    super::ctxmenu::learn_pending(targets);
    // After this function returns, so menu teardown cannot take focus away from the edit.
    if start_rename && !queue_shell_rename(owner, pane) {
        _ = MessageBeep(MB_ICONWARNING);
    }
    if let Some(path) = search_rename {
        if !queue_find_rename(pane, &path) {
            _ = MessageBeep(MB_ICONWARNING);
        }
    }
    // TrackPopupMenu deactivates the list. Restore it unless the user moved
    // to a field or another window while the menu was up.
    refocus_after_modal(pane);
    if start_native_rename {
        crate::pane::native::begin_rename(pane);
    }
    true
}

unsafe fn eat_list_activation(h: HWND, data: usize) -> bool {
    bind_hwnd(h);
    let pane = pane_of(h).unwrap_or(data);
    run_default(pane)
}

fn list_notify_item(lp: LPARAM) -> i32 {
    use windows::Win32::UI::Controls::NMLISTVIEW;
    unsafe { (*(lp.0 as *const NMLISTVIEW)).iItem }
}

/// Empty space in the list. Eating that double-click would open the focused folder
/// instead of going up a level.
unsafe fn dblclick_on_background(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> bool {
    let mut pt = POINT::default();
    if GetCursorPos(&mut pt).is_err() {
        return false;
    }
    let probe = MSG { hwnd: h, message: msg, wParam: wp, lParam: lp, pt, ..Default::default() };
    on_background(&probe)
}

/// Menu messages for the shell view and for the drawn list, which owns its popup.
pub(crate) unsafe fn on_menu_message(msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    if msg == WM_INITMENUPOPUP {
        // The shell may insert its own separator, or a second New folder, while the menu opens.
        let lr = forward_menu(msg, wp, lp);
        let popup = HMENU(wp.0 as _);
        let top = CTX_MENU.with(|m| m.get() != 0 && m.get() == popup.0 as isize);
        let background = CTX_BACKGROUND.with(|c| c.get());
        if top && background {
            finish_shell_menu(popup, open_cm().as_ref(), true);
        } else if !popup.0.is_null() {
            super::ctxmenu::normalize_menu(popup);
        }
        // Favourites keeps its one separator after New folder and the bars are settled.
        if top {
            // The shell can rebuild the top menu as it opens. Put the file row back, then the separator.
            insert_who(popup);
            tidy_fav_item(popup, ID_CTX_FAV as usize);
            if let Some(verbs) = VERB_INDEX.with(|v| v.borrow().clone()) {
                insert_fast_paste_idx(popup, &verbs);
                insert_excel_idx(popup, &verbs);
                insert_term_admin_idx(popup, &verbs);
            } else if let Some(cm) = open_cm() {
                insert_fast_paste(popup, &cm);
                insert_excel(popup, &cm);
                insert_term_admin(popup, &cm);
            }
            // The shell can append a row while the menu opens. Properties stays the last one.
            super::ctxmenu::pin_properties_last(popup);
            if CTX_FOLDER.with(|c| c.get()) {
                super::ctxmenu::pin_folder_open(popup);
            }
            remember_menu(popup);
        }
        if crate::pane::native::showing(CTX_PANE.with(|c| c.get())) {
            if let Some(cm) = open_cm() {
                crate::pane::native::ctxmenu::sync_paste_items(popup, &cm);
                if background {
                    crate::pane::native::ctxmenu::sync_native_checks(popup, CTX_PANE.with(|c| c.get()));
                }
                if top {
                    crate::pane::native::ctxmenu::arm_command_map(popup, &cm, background);
                }
            }
        }
        return lr;
    }
    if matches!(msg, WM_UNINITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR) {
        return forward_menu(msg, wp, lp);
    }
    None
}

pub(crate) unsafe extern "system" fn ctx_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _a1: usize, data: usize) -> LRESULT {
    crate::crash::catch_wnd(std::panic::AssertUnwindSafe(|| unsafe { ctx_proc_inner(h, msg, wp, lp, _a1, data) }))
}
unsafe fn ctx_proc_inner(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _a1: usize, data: usize) -> LRESULT {
    if msg == WM_CTX_RENAME {
        let pane = if shell_at(wp.0).is_some() { wp.0 } else { pane_of(h).unwrap_or(data) };
        if !begin_shell_rename(pane) {
            _ = MessageBeep(MB_ICONWARNING);
        }
        return LRESULT(0);
    }
    if let Some(lr) = on_menu_message(msg, wp, lp) {
        return lr;
    }
    if msg == WM_PARENTNOTIFY && (wp.0 & 0xFFFF) == WM_CREATE as usize {
        hook_ctx_hwnd(HWND(lp.0 as _), data);
    }
    if msg == WM_NOTIFY && wnd_class(h) == "SHELLDLL_DefView" {
        let hdr = &*(lp.0 as *const NMHDR);
        // DefView runs DoDragDrop inside these notifications. Refocus when it returns.
        if hdr.code == LVN_BEGINDRAG || hdr.code == LVN_BEGINRDRAG {
            let r = DefSubclassProc(h, msg, wp, lp);
            refocus_after_modal(pane_of(h).unwrap_or(data));
            return r;
        }
        let from = wnd_class(hdr.hwndFrom);
        // NM_DBLCLK (-3) and LVN_ITEMACTIVATE (-114). A header click auto-sizes a column and is not an open.
        let activate = hdr.code == (-3i32 as u32) || hdr.code == (-114i32 as u32);
        let background = hdr.code == (-3i32 as u32) && from == "SysListView32" && list_notify_item(lp) < 0;
        if activate && from != "SysHeader32" && !background && !pane_label_editing(h) && eat_list_activation(h, data) {
            return LRESULT(0);
        }
    }
    if msg == WM_LBUTTONDBLCLK && wnd_class(h) != "SHELLDLL_DefView" && ctx_surface(h) && !pane_label_editing(h) && !dblclick_on_background(h, msg, wp, lp) && eat_list_activation(h, data) {
        return LRESULT(0);
    }
    // Enter commits the rename. Eating it here opens the file instead.
    if msg == WM_KEYDOWN && wp.0 as u16 == VK_RETURN.0 && ctx_surface(h) && !pane_label_editing(h) && eat_list_activation(h, data) {
        return LRESULT(1);
    }
    if matches!(msg, WM_MBUTTONDOWN | WM_MBUTTONDBLCLK) && ctx_surface(h) {
        bind_hwnd(h);
        let pane = pane_of(h).unwrap_or(data);
        crate::folderapp::note_activate(app(|a| a.main.0 as isize), pane, true);
    }
    if msg == WM_CONTEXTMENU {
        let pt = if lp.0 == -1 {
            let mut rc = RECT::default();
            let _ = GetWindowRect(h, &mut rc);
            POINT { x: (rc.left + rc.right) / 2, y: (rc.top + rc.bottom) / 2 }
        } else {
            POINT { x: (lp.0 & 0xFFFF) as i16 as i32, y: ((lp.0 >> 16) & 0xFFFF) as i16 as i32 }
        };
        let under = if lp.0 == -1 { h } else { WindowFromPoint(pt) };
        if ctx_surface(under) && show_ctx(data, pt) {
            return LRESULT(0);
        }
    }
    // Items view (DirectUI) starts its drag inside the mouse message, not LVN_BEGINDRAG.
    // The outer message returns only after DoDragDrop. Nested messages during the drag do not.
    if shell_drag_message(h, msg, wp) {
        let outer = begin_shell_drag_watch();
        let r = DefSubclassProc(h, msg, wp, lp);
        if end_shell_drag_watch(outer) {
            refocus_after_modal(pane_of(h).unwrap_or(data));
        }
        return r;
    }
    DefSubclassProc(h, msg, wp, lp)
}

/// `LVN_BEGINDRAG` / `LVN_BEGINRDRAG`. The list tells DefView, which calls `DoDragDrop`.
const LVN_BEGINDRAG: u32 = (-109i32) as u32;
const LVN_BEGINRDRAG: u32 = (-111i32) as u32;

thread_local! {
    static DRAG_DEPTH: Cell<u32> = const { Cell::new(0) };
    static SAW_SHELL_DRAG: Cell<bool> = const { Cell::new(false) };
}

fn shell_drag_message(h: HWND, msg: u32, wp: WPARAM) -> bool {
    if !ctx_surface(h) {
        return false;
    }
    match msg {
        WM_LBUTTONDOWN => true,
        WM_MOUSEMOVE => wp.0 & MK_LBUTTON.0 as usize != 0,
        _ => false,
    }
}

fn begin_shell_drag_watch() -> bool {
    DRAG_DEPTH.with(|d| {
        let n = d.get();
        d.set(n.saturating_add(1));
        n == 0
    })
}

fn end_shell_drag_watch(outer: bool) -> bool {
    DRAG_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    let saw = SAW_SHELL_DRAG.with(|s| s.replace(false));
    if !outer {
        if saw {
            SAW_SHELL_DRAG.with(|s| s.set(true));
        }
        return false;
    }
    refocus_after_file_drag(true, saw)
}

/// A file drag entered one of our drop targets. The mouse message that contains
/// `DoDragDrop` reads this when it returns.
pub(crate) fn note_shell_drag() {
    SAW_SHELL_DRAG.with(|s| s.set(true));
}

/// DragEnter from another window (or the basket) must not look like our list's drag
/// once that drag has already ended.
pub(crate) fn end_shell_drag_target() {
    if DRAG_DEPTH.with(|d| d.get()) == 0 {
        SAW_SHELL_DRAG.with(|s| s.set(false));
    }
}

// Sidebar menu: the tree builds the shell menu, then asks us for a replacement. Ours forwards
// every shell command and puts the favourites item directly above Properties.
#[implement(IContextMenu, IContextMenu2, IContextMenu3)]
pub(crate) struct FavCtx {
    pub(crate) inner: IContextMenu,
    pub(crate) path: String,
    pub(crate) cmd: Cell<u32>,
    pub(crate) item: Cell<usize>, // menu id of the favourites command
    pub(crate) popup: Cell<isize>, // HMENU that command was inserted into
}

impl IContextMenu_Impl for FavCtx_Impl {
    fn QueryContextMenu(&self, hmenu: HMENU, indexmenu: u32, idcmdfirst: u32, idcmdlast: u32, uflags: u32) -> HRESULT {
        unsafe {
            let hr = self.inner.QueryContextMenu(hmenu, indexmenu, idcmdfirst, idcmdlast, uflags);
            if !hr.is_ok() || uflags & CMF_DEFAULTONLY != 0 {
                return hr;
            }
            let used = (hr.0 as u32) & 0xFFFF;
            // Offset 0 looks like a null verb, so an empty shell menu gets the next slot.
            let offset = if used == 0 { 1 } else { used };
            if idcmdfirst.saturating_add(offset) >= idcmdlast {
                return hr;
            }
            self.cmd.set(offset);
            let item = (idcmdfirst + offset) as usize;
            self.item.set(item);
            self.popup.set(hmenu.0 as isize);
            let at = fav_anchor_pos(hmenu, &self.inner, idcmdfirst, idcmdlast.saturating_add(1), indexmenu);
            insert_fav(hmenu, at, item, fav_menu_label(std::slice::from_ref(&self.path)));
            HRESULT((offset + 1) as i32)
        }
    }
    fn InvokeCommand(&self, pici: *const CMINVOKECOMMANDINFO) -> Result<()> {
        unsafe {
            if !pici.is_null() && verb_offset(pici) == Some(self.cmd.get()) {
                let remove = app(|a| a.s.is_fav(&self.path));
                set_favs(std::slice::from_ref(&self.path), !remove);
                return Ok(());
            }
            if !pici.is_null() {
                if let Some(offset) = verb_offset(pici) {
                    let verb = cmd_verb(&self.inner, offset as usize);
                    // Offset 0 with an empty verb is the menu default (Open) when the string could not be read.
                    let default_item = offset == 0 && verb.trim().is_empty();
                    let item = [(self.path.clone(), false)];
                    if claim_folder_open(active_pane(), &verb, &item, default_item) {
                        return Ok(());
                    }
                }
            }
            self.inner.InvokeCommand(pici)
        }
    }
    fn GetCommandString(&self, idcmd: usize, utype: u32, preserved: *const u32, pszname: PSTR, cchmax: u32) -> Result<()> {
        if idcmd == self.cmd.get() as usize {
            // No verb or help text for our item. Leave an empty string and say so, rather than Ok with an untouched buffer.
            if !pszname.is_null() && cchmax > 0 {
                unsafe {
                    if utype & GCS_UNICODE != 0 {
                        *(pszname.0 as *mut u16) = 0;
                    } else {
                        *pszname.0 = 0;
                    }
                }
            }
            return Err(E_NOTIMPL.into());
        }
        unsafe { self.inner.GetCommandString(idcmd, utype, Some(preserved), pszname, cchmax) }
    }
}

impl IContextMenu2_Impl for FavCtx_Impl {
    fn HandleMenuMsg(&self, umsg: u32, wparam: WPARAM, lparam: LPARAM) -> Result<()> {
        unsafe {
            let result = if let Ok(m) = self.inner.cast::<IContextMenu2>() { m.HandleMenuMsg(umsg, wparam, lparam) } else { Ok(()) };
            if umsg == WM_INITMENUPOPUP {
                tidy_fav_popup(self.popup.get(), self.item.get(), HMENU(wparam.0 as _));
            }
            result
        }
    }
}

impl IContextMenu3_Impl for FavCtx_Impl {
    fn HandleMenuMsg2(&self, umsg: u32, wparam: WPARAM, lparam: LPARAM, plresult: *mut LRESULT) -> Result<()> {
        unsafe {
            let result = if let Ok(m) = self.inner.cast::<IContextMenu3>() {
                m.HandleMenuMsg2(umsg, wparam, lparam, Some(plresult))
            } else if let Ok(m) = self.inner.cast::<IContextMenu2>() {
                m.HandleMenuMsg(umsg, wparam, lparam)
            } else {
                Ok(())
            };
            if umsg == WM_INITMENUPOPUP {
                tidy_fav_popup(self.popup.get(), self.item.get(), HMENU(wparam.0 as _));
            }
            result
        }
    }
}

pub(crate) unsafe fn tidy_fav_popup(popup: isize, item: usize, menu: HMENU) {
    if popup != 0 && popup == menu.0 as isize {
        tidy_fav_item(menu, item);
    }
}

pub(crate) fn verb_offset(ici: *const CMINVOKECOMMANDINFO) -> Option<u32> {
    unsafe {
        let v = (*ici).lpVerb.0 as usize;
        if v > 0 && v < 0x10000 {
            return Some(v as u32);
        }
        if (*ici).cbSize >= size_of::<CMINVOKECOMMANDINFOEX>() as u32 {
            let w = (*(ici as *const CMINVOKECOMMANDINFOEX)).lpVerbW.0 as usize;
            if w > 0 && w < 0x10000 {
                return Some(w as u32);
            }
        }
        None
    }
}

pub(crate) fn shell_folder(it: &IShellItem) -> bool {
    unsafe { item_is_container(it) == Some(true) }
}

pub(crate) fn shell_parse(it: &IShellItem) -> String {
    unsafe { it.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING).map(|p| pwstr(p)).unwrap_or_default() }
}

pub(crate) struct FavGeo {
    pub(crate) w: i32,
    pub(crate) h: i32,
    /// Visible row and its remove control. Index matches [`fav_rows`].
    pub(crate) rows: Vec<(RECT, RECT)>,
    /// Hairline before a group that is not the first row.
    pub(crate) seps: Vec<RECT>,
    /// Hairline above the manage item.
    pub(crate) rule: RECT,
    pub(crate) manage: RECT,
    /// Shown when the tree has nothing visible. The manage item stays under it.
    pub(crate) empty: Option<RECT>,
}

/// Compact list. A group is shorter than a folder row. The manage item is one past the last row.
pub(crate) fn fav_geo(rows: &[FavRow], dpi: i32) -> FavGeo {
    let dpi = dpi.max(96);
    let s = |v: i32| v * dpi / 96;
    let w = s(280);
    let pad = s(6);
    let mut y = pad;
    let empty = if rows.is_empty() {
        let r = RECT { left: pad, top: y, right: w - pad, bottom: y + s(26) };
        y = r.bottom;
        Some(r)
    } else {
        None
    };
    let mut placed = Vec::with_capacity(rows.len());
    let mut seps = Vec::new();
    for (k, row) in rows.iter().enumerate() {
        if row.group && k > 0 {
            y += s(4);
            let sep = RECT { left: pad, top: y, right: w - pad, bottom: y + 1 };
            seps.push(sep);
            y = sep.bottom + s(4);
        }
        let rh = if row.group { s(20) } else { s(26) };
        let rect = RECT { left: pad, top: y, right: w - pad, bottom: y + rh };
        let remove = RECT { left: rect.right - s(28), top: rect.top, right: rect.right, bottom: rect.bottom };
        placed.push((rect, remove));
        y = rect.bottom;
    }
    y += s(4);
    let rule = RECT { left: pad, top: y, right: w - pad, bottom: y + 1 };
    y = rule.bottom + s(2);
    let manage = RECT { left: pad, top: y, right: w - pad, bottom: y + s(28) };
    y = manage.bottom + pad;
    FavGeo { w, h: y, rows: placed, seps, rule, manage, empty }
}

/// Win11 would otherwise replace this popup's corners. The region keeps a 4 DIP radius.
unsafe fn clip_fav_popup(h: HWND, w: i32, hgt: i32, dpi: i32) {
    let rad = (4 * dpi.max(96) / 96).max(1);
    let rgn = CreateRoundRectRgn(0, 0, w.saturating_add(1), hgt.saturating_add(1), rad.saturating_mul(2), rad.saturating_mul(2));
    if rgn.is_invalid() {
        return;
    }
    // Non-zero means the system owns the region. Zero leaves it with us.
    if SetWindowRgn(h, Some(rgn), true) != 0 {
        return;
    }
    let _ = DeleteObject(rgn.into());
}

fn fav_rows() -> Vec<FavRow> {
    app(|a| {
        a.s.ensure_fav_tree();
        visible_rows(&a.s.tree)
    })
}

/// Where the favourites list opens: under the gear, or at the top of the active pane when the bar is hidden.
unsafe fn fav_popup_anchor(main: HWND) -> RECT {
    let mut rc = RECT::default();
    if let Ok(b) = GetDlgItem(Some(main), ID_TB_SET) {
        if IsWindowVisible(b).as_bool() {
            _ = GetWindowRect(b, &mut rc);
            if rc.bottom > rc.top {
                return rc;
            }
        }
    }
    let pane = app(|a| a.panes.get(a.s.active).and_then(|p| p.as_ref()).map(|p| p.hwnd)).unwrap_or_default();
    if !pane.0.is_null() {
        _ = GetWindowRect(pane, &mut rc);
        rc.bottom = rc.top;
    }
    rc
}

pub(crate) unsafe fn open_favs() {
    let (main, dpi, open, closed, rows) = app(|a| {
        a.s.ensure_fav_tree();
        (a.main, a.dpi, a.fav_popup, a.fav_closed, visible_rows(&a.s.tree))
    });
    // a click on the button first deactivates (closes) the popup; don't reopen it right away
    if !open.0.is_null() || closed.is_some_and(|t| t.elapsed().as_millis() < 300) {
        return;
    }
    let g = fav_geo(&rows, dpi);
    let rc = fav_popup_anchor(main);
    let prev = GetFocus();
    app(|a| (a.fav_hot, a.fav_prev) = (None, prev));
    let style = WS_POPUP | WS_VISIBLE;
    let y = rc.bottom + 6 * dpi / 96;
    let Ok(h) = CreateWindowExW(WS_EX_TOOLWINDOW, w!("MaguroFav"), w!(""), style, rc.left, y, g.w, g.h, Some(main), None, None, None) else {
        return;
    };
    let square = DWMWCP_DONOTROUND;
    _ = DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, &square as *const _ as _, 4);
    clip_fav_popup(h, g.w, g.h, dpi);
    app(|a| a.fav_popup = h);
}

pub(crate) unsafe fn paint_favs(h: HWND) {
    let (rows, hot, dpi, font, small, icon_font) = app(|a| {
        a.s.ensure_fav_tree();
        (visible_rows(&a.s.tree), a.fav_hot, a.dpi, a.font, a.small_font, a.icon_font)
    });
    let g = fav_geo(&rows, dpi);
    let s = |v: i32| v * dpi.max(96) / 96;
    let t = ui_tokens();
    buffered(h, |dc, rc| {
        let rad = s(4).max(1);
        aa_rfill(dc, rc, rad, t.bg, Some(t.line), t.bg);
        for sep in &g.seps {
            fill(dc, *sep, t.line);
        }
        fill(dc, g.rule, t.line);
        if let Some(empty) = g.empty {
            text(dc, empty, tr(crate::Key::NoFavouritesYetAddOneWithIn), small, t.sub, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        }
        for (k, (f, (row, remove))) in rows.iter().zip(&g.rows).enumerate() {
            let on = hot.is_some_and(|(i, _)| i == k);
            if on {
                fill(dc, *row, t.sel_mist());
                if !f.group {
                    let inset = s(3).min((row.bottom - row.top) / 4);
                    let bar = RECT {
                        left: row.left,
                        top: row.top + inset,
                        right: row.left + s(3).max(2),
                        bottom: row.bottom - inset,
                    };
                    fill(dc, bar, crate::live_accent());
                }
            }
            let indent = s(12) * f.depth.min(6) as i32;
            let label_right = remove.left - s(2);
            if f.group {
                let chev = RECT { left: row.left + s(4) + indent, right: row.left + s(20) + indent, ..*row };
                let mark = if f.open { "\u{E70D}" } else { "\u{E76C}" };
                text(dc, chev, mark, icon_font, t.sub, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                let name = RECT { left: chev.right + s(2), right: label_right, ..*row };
                text(dc, name, &f.name, small, t.sub, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
            } else {
                let icon = RECT { left: row.left + s(8) + indent, right: row.left + s(26) + indent, ..*row };
                let glyph = if f.file { "\u{E8A5}" } else { "\u{E8B7}" };
                text(dc, icon, glyph, icon_font, t.sub, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                let name = if f.name.is_empty() { short_name(&f.path) } else { f.name.clone() };
                let ink = fav_name_ink(fav_row_missing(f), t.dark);
                let label = RECT { left: icon.right + s(4), right: label_right, ..*row };
                text(dc, label, &name, font, ink, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
            }
            if on {
                let x_on = hot == Some((k, true));
                text(dc, *remove, "\u{E711}", icon_font, if x_on { t.text } else { t.sub }, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            }
        }
        if hot.is_some_and(|(i, _)| i == rows.len()) {
            fill(dc, g.manage, t.sel_mist());
        }
        let manage = RECT { left: g.manage.left + s(8), ..g.manage };
        text(dc, manage, tr(crate::Key::FavManage), font, crate::live_accent(), DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    });
}

/// Row index, and whether the pointer is on that row's remove mark.
/// The manage item is `rows.len()` and never reports the remove mark.
pub(crate) fn fav_hit(g: &FavGeo, x: i32, y: i32) -> Option<(usize, bool)> {
    let inside = |r: &RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
    if inside(&g.manage) {
        return Some((g.rows.len(), false));
    }
    g.rows.iter().position(|(row, _)| inside(row)).map(|k| (k, inside(&g.rows[k].1)))
}

pub(crate) extern "system" fn fav_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    crate::crash::catch_wnd(std::panic::AssertUnwindSafe(|| fav_proc_inner(h, msg, wp, lp)))
}
fn fav_proc_inner(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        bind_hwnd(h);
        let g = fav_geo(&fav_rows(), app(|a| a.dpi));
        match msg {
            WM_PAINT => paint_favs(h),
            WM_ERASEBKGND => return LRESULT(1),
            WM_MOUSEMOVE => {
                let (x, y) = xy(lp);
                let hot = fav_hit(&g, x, y);
                if app(|a| std::mem::replace(&mut a.fav_hot, hot)) != hot {
                    _ = InvalidateRect(Some(h), None, false);
                }
            }
            WM_LBUTTONUP | WM_KEYDOWN => {
                // ✕ / Del: drop it and shrink the list in place
                let remove = |k: usize| {
                    let id = fav_rows().get(k).map(|r| r.id.clone());
                    if let Some(id) = id {
                        let links = servers_at(&id);
                        let hosts = fav_rdp_hosts(&id);
                        app(|a| {
                            delete_at(&mut a.s.tree, &id);
                            a.s.sync_favs();
                            a.fav_hot = None;
                        });
                        release_servers(links);
                        forget_hosts(&hosts);
                        favs_changed();
                    }
                };
                let open = |k: usize| {
                    let rows = fav_rows();
                    if k >= rows.len() {
                        let main = app(|a| a.main);
                        _ = DestroyWindow(h);
                        open_fav_manager(main);
                        return;
                    }
                    let Some(row) = rows.get(k).cloned() else { return };
                    if row.group {
                        app(|a| {
                            toggle_open(&mut a.s.tree, &row.id);
                        });
                        favs_changed();
                        return;
                    }
                    _ = DestroyWindow(h);
                    open_fav_row(&row);
                };
                if msg == WM_LBUTTONUP {
                    let (x, y) = xy(lp);
                    match fav_hit(&g, x, y) {
                        Some((k, true)) => remove(k),
                        Some((k, false)) => open(k),
                        None => {}
                    }
                    return LRESULT(0);
                }
                let (n, cur) = (fav_rows().len(), app(|a| a.fav_hot.map(|(k, _)| k)));
                // The manage item sits one past the last folder, so the list is never key-empty.
                let total = n + 1;
                match VIRTUAL_KEY(wp.0 as u16) {
                    VK_ESCAPE => {
                        let (main, prev, active) = app(|a| (a.main, a.fav_prev, a.s.active));
                        _ = DestroyWindow(h);
                        let gear = GetDlgItem(Some(main), ID_TB_SET).unwrap_or_default();
                        if !prev.0.is_null() && IsWindow(Some(prev)).as_bool() && prev != gear {
                            _ = SetFocus(Some(prev));
                        } else {
                            focus_view(active);
                        }
                    }
                    k @ (VK_DOWN | VK_UP) => {
                        let next = if k == VK_DOWN { cur.map_or(0, |i| (i + 1) % total) } else { cur.map_or(total - 1, |i| (i + total - 1) % total) };
                        app(|a| a.fav_hot = Some((next, false)));
                        _ = InvalidateRect(Some(h), None, false);
                    }
                    VK_RETURN => if let Some(k) = cur { open(k) },
                    VK_DELETE => if let Some(k) = cur.filter(|k| *k < n) {
                        remove(k);
                        let left = n - 1;
                        app(|a| {
                            a.fav_hot = if left > 0 { Some((k.min(left - 1), false)) } else { Some((0, false)) };
                        });
                    },
                    _ => {}
                }
            }
            WM_SYSKEYDOWN => {
                let vk = wp.0 as u16;
                let down = |k: VIRTUAL_KEY| GetKeyState(k.0 as i32) < 0;
                if fav_step(vk, down(VK_CONTROL), down(VK_MENU), down(VK_SHIFT)).is_none() {
                    return DefWindowProcW(h, msg, wp, lp);
                }
                let rows = fav_rows();
                let Some(row) = app(|a| a.fav_hot).and_then(|(k, _)| rows.get(k).cloned()).filter(|r| r.in_tree()) else {
                    return LRESULT(0);
                };
                let moved = app(|a| {
                    let id = nudge_node(&mut a.s.tree, &row.id, vk == VK_DOWN.0);
                    if id.is_some() {
                        a.s.sync_favs();
                    }
                    id
                });
                if let Some(id) = moved {
                    let i = fav_rows().iter().position(|r| r.id == id);
                    app(|a| a.fav_hot = i.map(|k| (k, false)));
                    favs_changed();
                    _ = InvalidateRect(Some(h), None, false);
                }
            }
            WM_ACTIVATE if (wp.0 & 0xffff) as u32 == WA_INACTIVE => _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)),
            WM_DESTROY => app(|a| (a.fav_popup, a.fav_closed) = (HWND::default(), Some(Instant::now()))),
            _ => return DefWindowProcW(h, msg, wp, lp),
        }
        LRESULT(0)
    }
}

// F7: the view's own "New folder", so the shell names it, selects it and starts rename.
pub(crate) unsafe fn explorer_new_folder(i: usize) {
    if crate::pane::recent::locked(i) {
        _ = MessageBeep(MB_ICONWARNING);
        return;
    }
    // The hidden view is not the list on screen. Create the folder here and
    // rename it on the native row, the same way Ctrl+Shift+N does.
    if crate::pane::native::showing(i) {
        new_folder(i);
        return;
    }
    let Some(sv) = shell_at(i) else {
        _ = MessageBeep(MB_ICONWARNING);
        return;
    };
    let Ok(cm) = sv.background_menu() else {
        _ = MessageBeep(MB_ICONWARNING);
        return;
    };
    // The view is the menu's site. Explorer's New folder asks that site to select the new
    // folder and open its name box. Without a site, F7 only creates "New folder".
    _ = sv.set_as_site(&cm);
    let Ok(menu) = CreatePopupMenu() else { return };
    let verb = b"NewFolder\0";
    if cm.QueryContextMenu(menu, 0, 1, 0x7fff, CMF_NORMAL).is_ok() {
        let ci = CMINVOKECOMMANDINFO {
            cbSize: size_of::<CMINVOKECOMMANDINFO>() as u32,
            hwnd: sv.window().unwrap_or_default(),
            lpVerb: PCSTR(verb.as_ptr()),
            nShow: SW_SHOWNORMAL.0 as i32,
            ..Default::default()
        };
        if cm.InvokeCommand(&ci).is_err() {
            _ = MessageBeep(MB_ICONWARNING);
        }
    } else {
        _ = MessageBeep(MB_ICONWARNING);
    }
    _ = DestroyMenu(menu);
}

/// The view's own Paste, for what Maguro's worker cannot take (virtual items, links).
pub(crate) unsafe fn shell_paste(i: usize) {
    if crate::pane::recent::locked(i) {
        _ = MessageBeep(MB_ICONWARNING);
        return;
    }
    let Some(sv) = shell_at(i) else {
        _ = MessageBeep(MB_ICONWARNING);
        return;
    };
    let Ok(cm) = sv.background_menu() else {
        _ = MessageBeep(MB_ICONWARNING);
        return;
    };
    _ = sv.set_as_site(&cm);
    let Ok(menu) = CreatePopupMenu() else { return };
    let verb = b"paste\0";
    if cm.QueryContextMenu(menu, 0, 1, 0x7fff, CMF_NORMAL).is_ok() {
        let ci = CMINVOKECOMMANDINFO {
            cbSize: size_of::<CMINVOKECOMMANDINFO>() as u32,
            hwnd: sv.window().unwrap_or_default(),
            lpVerb: PCSTR(verb.as_ptr()),
            nShow: SW_SHOWNORMAL.0 as i32,
            ..Default::default()
        };
        if cm.InvokeCommand(&ci).is_err() {
            _ = MessageBeep(MB_ICONWARNING);
        }
    } else {
        _ = MessageBeep(MB_ICONWARNING);
    }
    _ = DestroyMenu(menu);
}

// Ctrl+Shift+N: a new folder in the active pane, then rename once it shows up.
// The native list renames on its own edit. The shell list still uses `SVSI_EDIT`.
pub(crate) unsafe fn new_folder(i: usize) {
    if crate::pane::recent::locked(i) {
        _ = MessageBeep(MB_ICONWARNING);
        return;
    }
    let dir = app(|a| a.s.paths.get(i).cloned().unwrap_or_default());
    if !is_fs(&dir) {
        _ = MessageBeep(MB_ICONWARNING);
        return;
    }
    let base = tr(crate::Key::NewFolder);
    let name = fresh_folder(base, |n| Path::new(&dir).join(n).exists());
    let native = crate::pane::native::showing(i);
    // The drawn list's New folder goes through IFileOperation so Explorer's
    // Ctrl+Z can remove it. The shell list keeps the direct create.
    let created_ok = if native {
        super::run_new_item(&dir, &name, true).is_ok()
    } else {
        std::fs::create_dir(Path::new(&dir).join(&name)).is_ok()
    };
    if !created_ok {
        _ = MessageBeep(MB_ICONWARNING);
        return;
    }
    let full = Path::new(&dir).join(&name);
    if native {
        let created = full.to_string_lossy().into_owned();
        crate::pane::native::clip::note_created(std::slice::from_ref(&created));
    }
    let wide: Vec<u16> = full.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
    SHChangeNotify(SHCNE_MKDIR, SHCNF_PATHW, Some(wide.as_ptr() as _), None);
    if let Some(sv) = shell_at(i) {
        // The shell can echo this Refresh as SHCNE_UPDATEDIR about two seconds later.
        // Mark it first so that echo does not arm another Refresh over the rename box.
        crate::shell::listsync::note_own_refresh(&dir);
        _ = sv.refresh();
    }
    if native {
        focus_view(i);
        if crate::pane::native::begin_rename_named(i, &name) {
            if let Ok(mut p) = PENDING_NEW.lock() {
                *p = None;
            }
            return;
        }
    }
    // The native watch can take a moment. Keep trying until the row is listed.
    let tries: u8 = if native { 100 } else { 8 };
    if let Ok(mut p) = PENDING_NEW.lock() {
        *p = Some(PendingNew { pane: i, name, left: tries });
    }
    if let Some(h) = app(|a| a.panes.get(i).and_then(|p| p.as_ref()).map(|p| p.hwnd)) {
        SetTimer(Some(h), TIMER_NEWF, 40, None);
    }
    if !native {
        focus_view(i);
    }
}

// The view lists the new folder a moment after Refresh. Select it and start rename.
// On the native list that edit is ours. The shell list still uses `SVSI_EDIT`.
pub(crate) unsafe fn select_new_folder(i: usize, name: &str) -> bool {
    if crate::pane::native::showing(i) {
        return crate::pane::native::begin_rename_named(i, name);
    }
    let Some(fv) = rows_at(i) else { return false };
    let Ok(folder) = fv.parent_folder() else { return false };
    let mut pidl = std::ptr::null_mut();
    let parsed = folder.ParseDisplayName(HWND::default(), None, &HSTRING::from(name), None, &mut pidl, std::ptr::null_mut());
    if parsed.is_err() || pidl.is_null() {
        return false;
    }
    let Some(sv) = shell_at(i) else {
        CoTaskMemFree(Some(pidl as _));
        return false;
    };
    // SVSI_EDIT is the shell's rename. If this view won't edit, selecting is enough.
    let edit = (SVSI_EDIT.0 | SVSI_DESELECTOTHERS.0 | SVSI_ENSUREVISIBLE.0 | SVSI_FOCUSED.0) as u32;
    let ok = sv.select_pidl(pidl, edit).is_ok()
        || sv.select_pidl(pidl, (SVSI_SELECT.0 | SVSI_DESELECTOTHERS.0 | SVSI_ENSUREVISIBLE.0 | SVSI_FOCUSED.0) as u32).is_ok();
    CoTaskMemFree(Some(pidl as _));
    ok
}

#[cfg(test)]
mod geo_tests {
    use super::{fav_geo, fav_hit};
    use crate::session::{FavRow, RowKind};

    fn row(group: bool, depth: u8) -> FavRow {
        FavRow {
            id: vec![depth as usize],
            depth,
            group,
            file: false,
            open: group,
            name: if group { "Group".into() } else { "Folder".into() },
            path: if group { String::new() } else { r"C:\folder".into() },
            kind: RowKind::Tree,
        }
    }

    #[test]
    fn empty_list_still_offers_manage() {
        let g = fav_geo(&[], 96);
        assert_eq!(g.w, 280);
        assert!(g.rows.is_empty());
        assert!(g.seps.is_empty());
        let empty = g.empty.expect("empty copy");
        assert!(g.rule.top >= empty.bottom);
        assert!(g.manage.top >= g.rule.bottom);
        assert!(g.h > g.manage.bottom);
        let y = (g.manage.top + g.manage.bottom) / 2;
        assert_eq!(fav_hit(&g, 40, y), Some((0, false)));
    }

    #[test]
    fn groups_leaves_and_manage_stack() {
        let rows = vec![row(true, 0), row(false, 1), row(true, 0)];
        let g = fav_geo(&rows, 96);
        assert_eq!(g.rows.len(), 3);
        assert!(g.empty.is_none());
        assert_eq!(g.rows[0].0.bottom - g.rows[0].0.top, 20);
        assert_eq!(g.rows[1].0.bottom - g.rows[1].0.top, 26);
        assert_eq!(g.rows[2].0.bottom - g.rows[2].0.top, 20);
        assert_eq!(g.seps.len(), 1);
        assert!(g.seps[0].top >= g.rows[1].0.bottom);
        assert!(g.seps[0].bottom <= g.rows[2].0.top);
        assert!(g.manage.top >= g.rows[2].0.bottom);
        assert!(g.manage.top >= g.rule.bottom);
        let leaf = g.rows[1].0;
        assert_eq!(fav_hit(&g, leaf.left + 4, (leaf.top + leaf.bottom) / 2), Some((1, false)));
        let mark = g.rows[1].1;
        assert_eq!(fav_hit(&g, (mark.left + mark.right) / 2, (mark.top + mark.bottom) / 2), Some((1, true)));
        let y = (g.manage.top + g.manage.bottom) / 2;
        assert_eq!(fav_hit(&g, (g.manage.left + g.manage.right) / 2, y), Some((3, false)));
    }
}

#[cfg(test)]
mod tests {
    use super::{batch_insert_at, ctx_rename_target, fav_action_label, folder_menu_click, is_rename_verb, parent_of, properties_verb, shell_work_dir, who_insert_at, CtxRename};
    use crate::i18n::UI;
    use std::sync::atomic::Ordering;

    #[test]
    fn folder_menu_click_is_folders_and_drives_only() {
        assert!(!folder_menu_click(true, &[]));
        assert!(!folder_menu_click(false, &[]));
        assert!(!folder_menu_click(false, &[("a.txt".into(), true)]));
        assert!(!folder_menu_click(false, &[(r"C:\data".into(), false), ("a.txt".into(), true)]));
        assert!(folder_menu_click(false, &[(r"C:\data".into(), false)]));
        assert!(folder_menu_click(false, &[(r"C:\".into(), false)]));
        assert!(folder_menu_click(false, &[(r"D:\".into(), false), (r"E:\work".into(), false)]));
    }

    #[test]
    fn hidden_favourites_still_leaves_a_slot_for_the_other_maguro_rows() {
        assert_eq!(batch_insert_at(Some(12), 20), 12);
        assert_eq!(batch_insert_at(None, 20), 20);
        assert_eq!(who_insert_at(Some(11), Some(12), 20), 11);
        assert_eq!(who_insert_at(None, Some(12), 20), 12);
        assert_eq!(who_insert_at(None, None, 20), 20);
    }

    #[test]
    fn background_shell_verb_uses_the_open_folder() {
        let root = std::env::temp_dir().join(format!("maguro-ctx-{}", std::process::id()));
        let nested = root.join("サンプル");
        std::fs::create_dir_all(&nested).unwrap();
        let shown = nested.to_str().unwrap();
        assert_eq!(shell_work_dir(true, &format!("{shown}\\")).as_deref(), Some(shown));
        assert_eq!(shell_work_dir(false, shown), None);
        assert!(shell_work_dir(true, "").is_none());
        assert!(shell_work_dir(true, "This PC").is_none());
        assert!(shell_work_dir(true, r"C:\no-such-maguro-ctx\inner").is_none());
        let file = root.join("note.txt");
        std::fs::write(&file, b"x").unwrap();
        assert!(shell_work_dir(true, file.to_str().unwrap()).is_none());
        if std::path::Path::new(r"C:\").is_dir() {
            assert_eq!(shell_work_dir(true, r"C:\").as_deref(), Some(r"C:\"));
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn shell_invoke_puts_the_process_back() {
        let root = std::env::temp_dir().join(format!("maguro-cwd-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let before = std::env::current_dir().unwrap();
        {
            let _hold = super::WorkDir::enter(root.to_str().unwrap());
            assert_eq!(std::env::current_dir().unwrap(), root);
        }
        assert_eq!(std::env::current_dir().unwrap(), before);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn parent_of_a_file_keeps_the_drive_root() {
        assert_eq!(parent_of(r"C:\a\note.txt").as_deref(), Some(r"C:\a"));
        assert_eq!(parent_of(r"C:\note.txt").as_deref(), Some(r"C:\"));
        assert_eq!(parent_of("note.txt"), None);
    }

    #[test]
    fn search_hit_rename_is_not_the_folder_view() {
        assert_eq!(ctx_rename_target(false, false, true, true), Some(CtxRename::SearchHit));
        assert_eq!(ctx_rename_target(false, true, true, true), Some(CtxRename::ShellView));
        assert_eq!(ctx_rename_target(false, true, true, false), Some(CtxRename::ShellView));
        assert_eq!(ctx_rename_target(true, false, true, true), None);
        assert_eq!(ctx_rename_target(false, false, false, true), None);
        assert_eq!(ctx_rename_target(false, false, true, false), None);
    }

    #[test]
    fn rename_verb_is_the_canonical_name_not_the_label() {
        assert!(is_rename_verb("rename"));
        assert!(is_rename_verb("Rename"));
        assert!(is_rename_verb("RENAME"));
        assert!(is_rename_verb("  rename  "));
        assert!(is_rename_verb("rename\0"));
        assert!(is_rename_verb("Windows.rename"));
        assert!(is_rename_verb(r"something\rename"));
        assert!(!is_rename_verb(""));
        assert!(!is_rename_verb("\0"));
        assert!(!is_rename_verb("이름 바꾸기"));
        assert!(!is_rename_verb("名前の変更"));
        assert!(!is_rename_verb("Rename…"));
        assert!(!is_rename_verb("ren"));
        assert!(!is_rename_verb("renamex"));
        assert!(!is_rename_verb("properties"));
        assert!(!is_rename_verb("open"));
        assert!(!is_rename_verb("delete"));
    }

    #[test]
    fn properties_verb_is_the_canonical_name_not_the_label() {
        assert!(properties_verb("properties"));
        assert!(properties_verb("Properties"));
        assert!(properties_verb("  properties  "));
        assert!(properties_verb("properties\0"));
        assert!(properties_verb("Windows.properties"));
        assert!(properties_verb(r"something\properties"));
        assert!(!properties_verb(""));
        assert!(!properties_verb("\0"));
        assert!(!properties_verb("속성"));
        assert!(!properties_verb("プロパティ"));
        assert!(!properties_verb("Eigenschaften"));
        assert!(!properties_verb("open"));
        assert!(!properties_verb("propertiesx"));
        assert!(!properties_verb("rename"));
    }

    #[test]
    fn maguro_favourite_row_names_the_app_in_every_language() {
        let prev = UI.load(Ordering::Relaxed);
        UI.store(0, Ordering::Relaxed);
        assert_eq!(fav_action_label(false), "Add to Maguro favorites");
        assert_eq!(fav_action_label(true), "Remove from Maguro favorites");
        UI.store(1, Ordering::Relaxed);
        assert_eq!(fav_action_label(false), "Maguro 즐겨찾기에 추가");
        assert_eq!(fav_action_label(true), "Maguro 즐겨찾기에서 제거");
        UI.store(2, Ordering::Relaxed);
        assert_eq!(fav_action_label(false), "Maguro のお気に入りに追加");
        assert_eq!(fav_action_label(true), "Maguro のお気に入りから削除");
        UI.store(prev, Ordering::Relaxed);
    }
}

pub(crate) unsafe fn popup_menu(menu: HMENU, id: i32) {
    let main = app(|a| a.main);
    let mut rc = RECT::default();
    if let Ok(b) = GetDlgItem(Some(main), id) {
        _ = GetWindowRect(b, &mut rc);
    }
    _ = TrackPopupMenu(menu, TPM_LEFTALIGN | TPM_TOPALIGN, rc.left, rc.bottom + 4, None, main, None);
}

#[cfg(test)]
mod fast_paste_tests {
    use super::*;

    fn flags_grayed(has_files: bool) -> bool {
        fast_paste_menu_flags(has_files).contains(MF_GRAYED)
    }

    #[test]
    fn empty_text_and_image_clipboards_gray_fast_paste() {
        assert!(!fast_paste_has_files([]));
        assert!(flags_grayed(false));
        assert_eq!(fast_paste_menu_flags(false), MF_STRING | MF_GRAYED);
        for text in [FastPasteFmt::Text, FastPasteFmt::UnicodeText] {
            assert!(!fast_paste_has_files([text]));
        }
        assert!(!fast_paste_has_files([FastPasteFmt::Text, FastPasteFmt::UnicodeText]));
        for picture in [FastPasteFmt::Png, FastPasteFmt::Dib, FastPasteFmt::DibV5, FastPasteFmt::Bitmap] {
            assert!(!fast_paste_has_files([picture]), "{picture:?}");
        }
        assert!(!fast_paste_has_files([FastPasteFmt::Png, FastPasteFmt::UnicodeText, FastPasteFmt::Dib, FastPasteFmt::Bitmap]));
        assert_eq!(fast_paste_fmt_name("PNG"), None);
        assert_eq!(fast_paste_fmt_name("HTML Format"), None);
    }

    #[test]
    fn file_formats_enable_fast_paste_even_beside_text_or_a_picture() {
        assert!(fast_paste_has_files([FastPasteFmt::Hdrop]));
        assert!(fast_paste_has_files([FastPasteFmt::Hdrop, FastPasteFmt::UnicodeText, FastPasteFmt::Png]));
        assert!(fast_paste_has_files([FastPasteFmt::ShellIdList]));
        assert!(fast_paste_has_files([FastPasteFmt::FileContents]));
        assert!(fast_paste_has_files([FastPasteFmt::FileGroupDescriptorW]));
        assert!(fast_paste_has_files([FastPasteFmt::FileGroupDescriptor]));
        assert!(!flags_grayed(true));
        assert_eq!(fast_paste_menu_flags(true), MF_STRING);
        assert_eq!(fast_paste_fmt_name("Shell IDList Array"), Some(FastPasteFmt::ShellIdList));
        assert_eq!(fast_paste_fmt_name("FileContents"), Some(FastPasteFmt::FileContents));
        assert_eq!(fast_paste_fmt_name("FileGroupDescriptorW"), Some(FastPasteFmt::FileGroupDescriptorW));
        assert_eq!(fast_paste_fmt_name("FileGroupDescriptor"), Some(FastPasteFmt::FileGroupDescriptor));
    }

    fn grayed_at(menu: HMENU, pos: u32) -> bool {
        let mut info = MENUITEMINFOW {
            cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_STATE,
            ..Default::default()
        };
        unsafe { GetMenuItemInfoW(menu, pos, true, &mut info).is_ok() && info.fState.0 & (MF_GRAYED.0 | MF_DISABLED.0) != 0 }
    }

    #[test]
    fn a_kept_fast_paste_row_stays_visible_and_tracks_the_clipboard() {
        unsafe {
            let menu = CreatePopupMenu().unwrap();
            let _ = AppendMenuW(menu, MF_STRING, 1, &HSTRING::from("Paste"));
            // Already sitting somewhere else. The refresh must move it under Paste, not hide it.
            let _ = InsertMenuW(menu, 0, MF_STRING | MF_BYPOSITION, ID_CTX_FAST as usize, &HSTRING::from("Fast paste"));
            place_fast_paste_with(menu, 2, false);
            let ids = (0..GetMenuItemCount(Some(menu))).map(|i| GetMenuItemID(menu, i)).collect::<Vec<_>>();
            assert_eq!(ids, vec![1, ID_CTX_FAST], "{ids:?}");
            assert!(grayed_at(menu, 1));
            assert_eq!(super::super::ctxmenu::item_text(menu, 1), "Fast paste");
            // Same slot on the next open: keep the row and refresh the state.
            place_fast_paste_with(menu, 1, true);
            let ids = (0..GetMenuItemCount(Some(menu))).map(|i| GetMenuItemID(menu, i)).collect::<Vec<_>>();
            assert_eq!(ids, vec![1, ID_CTX_FAST], "{ids:?}");
            assert!(!grayed_at(menu, 1));
            place_fast_paste_with(menu, 1, false);
            assert!(grayed_at(menu, 1));
            assert_eq!(GetMenuItemCount(Some(menu)), 2);
            let _ = DestroyMenu(menu);
        }
    }
}

#[cfg(test)]
mod utf8_boundary_tests {
    #[test]
    fn japanese_korean_and_emoji_parents_do_not_panic() {
        assert_eq!(super::parent_of(r"F:\한글폴더\샘플.txt").as_deref(), Some(r"F:\한글폴더"));
        assert_eq!(super::parent_of(r"D:\サンプル\📄.txt").as_deref(), Some(r"D:\サンプル"));
        assert_eq!(super::parent_of(r"E:\😀\あ.txt").as_deref(), Some(r"E:\😀"));
        assert_eq!(super::parent_of(r"C:\abcdサ.txt").as_deref(), Some(r"C:\"));
        assert_eq!(super::parent_of("샘플.txt"), None);
    }
}

#[cfg(test)]
mod paste_verb_tests {
    use super::is_paste_verb;

    #[test]
    fn paste_rows_are_caught_under_either_verb() {
        assert!(is_paste_verb("paste"));
        assert!(is_paste_verb("Paste"));
        assert!(is_paste_verb("windows.paste"));
        assert!(!is_paste_verb("pastelink"));
        assert!(!is_paste_verb("copy"));
        assert!(!is_paste_verb(""));
    }
}
