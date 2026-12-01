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

use std::sync::atomic::AtomicUsize;
use std::sync::Arc;

use crate::imports::*;

/// The file list of one pane. Only `Shell` exists today.
#[derive(Clone)]
pub(crate) enum FileList {
    Shell(ShellList),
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
    pub(crate) fn browser(&self) -> &IExplorerBrowser {
        match self {
            FileList::Shell(s) => &s.eb,
        }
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
    eb_of(i)?.GetCurrentView::<T>().ok()
}

/// One `GetCurrentView` as `IFolderView2`. `None` when the pane has no view yet.
pub(crate) unsafe fn rows_at(pane: usize) -> Option<FolderRows> {
    Some(FolderRows { fv: view_of::<IFolderView2>(pane)? })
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

/// Folder view from a single `GetCurrentView`. Methods are the calls feature code made on it.
pub(crate) struct FolderRows {
    fv: IFolderView2,
}

impl FolderRows {
    pub(crate) unsafe fn count_all(&self) -> Result<i32> {
        self.fv.ItemCount(SVGIO_ALLVIEW)
    }

    pub(crate) unsafe fn count_selected(&self) -> Result<i32> {
        self.fv.ItemCount(SVGIO_SELECTION)
    }

    pub(crate) unsafe fn focused(&self) -> Result<i32> {
        self.fv.GetFocusedItem()
    }

    pub(crate) unsafe fn parent_folder(&self) -> Result<IShellFolder> {
        self.fv.GetFolder::<IShellFolder>()
    }

    pub(crate) unsafe fn parent_item(&self) -> Result<IShellItem> {
        self.fv.GetFolder::<IShellItem>()
    }

    pub(crate) unsafe fn selected_items(&self) -> Result<IShellItemArray> {
        self.fv.GetSelection(false)
    }

    pub(crate) unsafe fn selected_enum(&self) -> Result<IEnumIDList> {
        self.fv.Items::<IEnumIDList>(SVGIO_SELECTION)
    }

    pub(crate) unsafe fn child_pidl(&self, index: i32) -> Result<*mut ITEMIDLIST> {
        self.fv.Item(index)
    }

    pub(crate) unsafe fn item_at(&self, index: i32) -> Result<IShellItem> {
        self.fv.GetItem::<IShellItem>(index)
    }

    pub(crate) unsafe fn selection_state(&self, pidl: *const ITEMIDLIST) -> Result<u32> {
        self.fv.GetSelectionState(pidl)
    }

    pub(crate) unsafe fn select_index(&self, index: i32, flags: u32) -> Result<()> {
        self.fv.SelectItem(index, flags)
    }

    pub(crate) unsafe fn rename_focused(&self) -> Result<()> {
        self.fv.DoRename()
    }

    pub(crate) unsafe fn set_redraw(&self, on: bool) -> Result<()> {
        self.fv.SetRedraw(on)
    }

    pub(crate) unsafe fn items_hwnd(&self) -> HWND {
        super::nav::view_list(&self.fv)
    }

    pub(crate) unsafe fn host_hwnd(&self) -> Result<HWND> {
        self.fv.cast::<IShellView>()?.GetWindow()
    }

    /// Next or previous visible row. The shell call is the vtable slot the peek step used.
    pub(crate) unsafe fn visible_neighbour(&self, cur: i32, prev: bool) -> (HRESULT, i32) {
        let mut next = -1i32;
        let hr = (Interface::vtable(&self.fv).GetVisibleItem)(Interface::as_raw(&self.fv), cur, prev.into(), &mut next);
        (hr, next)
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
