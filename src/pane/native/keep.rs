//! Scroll and selection a native list keeps for a folder it already showed.
//!
//! A pane-tab switch and a window-tab eviction destroy the drawn list. The
//! next open of that folder would start at the top with nothing selected.
//! Explorer's hidden view is not consulted: this holds the names, the scroll,
//! and the view the list already had. A process restart does not see it.
//! The session file still stores the folder and the view, not the scroll.

use std::collections::HashMap;
use std::sync::Mutex;

use super::grid::Mode;
use super::group::GroupSpec;
use super::model::SortSpec;

/// Selected names kept with a folder. Select-all does not copy every name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum KeptSel {
    Names(Vec<String>),
    All,
}

/// What to put back when the same folder is listed again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Kept {
    pub focus: String,
    pub top: usize,
    pub scroll_x: i32,
    pub scroll_y: i32,
    pub sel: KeptSel,
    pub anchor: String,
    pub view: Mode,
    pub sort: SortSpec,
    pub group: GroupSpec,
}

/// One window tab's pane, or the pane on screen. Hidden pane tabs share a pane,
/// so they are stored beside the pane under the folder they left.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Slot {
    /// The folder this pane is showing (or was showing when the window went away).
    Pane { tab: usize, pane: usize },
    /// A pane tab that is not the one on screen. `index` is its place in the strip.
    PaneTab { tab: usize, pane: usize, index: usize },
}

fn bag() -> &'static Mutex<HashMap<(Slot, String), Kept>> {
    static BAG: std::sync::OnceLock<Mutex<HashMap<(Slot, String), Kept>>> = std::sync::OnceLock::new();
    BAG.get_or_init(|| Mutex::new(HashMap::new()))
}

fn key_of(path: &str) -> String {
    path.trim().trim_end_matches(['\\', '/']).to_ascii_lowercase()
}

/// Remember `kept` for `slot` at `path`. An empty path is ignored.
pub(crate) fn store(slot: Slot, path: &str, kept: Kept) {
    let key = key_of(path);
    if key.is_empty() {
        return;
    }
    let mut map = bag().lock().unwrap_or_else(|err| err.into_inner());
    map.insert((slot, key), kept);
}

/// Take the snapshot for `slot` at `path`. A second take finds nothing.
pub(crate) fn take(slot: Slot, path: &str) -> Option<Kept> {
    let key = key_of(path);
    if key.is_empty() {
        return None;
    }
    let mut map = bag().lock().unwrap_or_else(|err| err.into_inner());
    map.remove(&(slot, key))
}

/// A window tab was inserted at `at`. Slots at and after it move up by one.
pub(crate) fn shift_insert(at: usize) {
    let mut map = bag().lock().unwrap_or_else(|err| err.into_inner());
    let moved: Vec<_> = map.drain().map(|((slot, path), kept)| (shift_slot(slot, at, 1), path, kept)).collect();
    for (slot, path, kept) in moved {
        map.insert((slot, path), kept);
    }
}

/// A window tab was removed at `at`. Its snapshots go. Later tabs move down.
pub(crate) fn shift_remove(at: usize) {
    let mut map = bag().lock().unwrap_or_else(|err| err.into_inner());
    let moved: Vec<_> = map
        .drain()
        .filter_map(|((slot, path), kept)| {
            let tab = slot_tab(slot);
            if tab == at {
                return None;
            }
            let slot = if tab > at { shift_slot(slot, at, -1) } else { slot };
            Some((slot, path, kept))
        })
        .collect();
    for (slot, path, kept) in moved {
        map.insert((slot, path), kept);
    }
}

/// `from` and `to` traded places in the tab strip.
pub(crate) fn reorder(from: usize, to: usize) {
    if from == to {
        return;
    }
    let mut map = bag().lock().unwrap_or_else(|err| err.into_inner());
    let moved: Vec<_> = map
        .drain()
        .map(|((slot, path), kept)| {
            let tab = moved_index(slot_tab(slot), from, to);
            (set_tab(slot, tab), path, kept)
        })
        .collect();
    for (slot, path, kept) in moved {
        map.insert((slot, path), kept);
    }
}

fn slot_tab(slot: Slot) -> usize {
    match slot {
        Slot::Pane { tab, .. } | Slot::PaneTab { tab, .. } => tab,
    }
}

fn set_tab(slot: Slot, tab: usize) -> Slot {
    match slot {
        Slot::Pane { pane, .. } => Slot::Pane { tab, pane },
        Slot::PaneTab { pane, index, .. } => Slot::PaneTab { tab, pane, index },
    }
}

fn shift_slot(slot: Slot, at: usize, delta: isize) -> Slot {
    let tab = slot_tab(slot);
    let tab = if tab >= at { tab.saturating_add_signed(delta) } else { tab };
    set_tab(slot, tab)
}

fn moved_index(index: usize, from: usize, to: usize) -> usize {
    if index == from {
        to
    } else if from < to && index > from && index <= to {
        index - 1
    } else if to < from && index >= to && index < from {
        index + 1
    } else {
        index
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::model::{Column, Direction, FolderPlacement};

    fn sample(focus: &str) -> Kept {
        Kept {
            focus: focus.into(),
            top: 12,
            scroll_x: 4,
            scroll_y: 0,
            sel: KeptSel::Names(vec!["a.txt".into(), "b.txt".into()]),
            anchor: "a.txt".into(),
            view: Mode::Details,
            sort: SortSpec { column: Column::Name, direction: Direction::Ascending, folders: FolderPlacement::LikeExplorer },
            group: GroupSpec::default(),
        }
    }

    #[test]
    fn take_returns_a_folder_once_and_ignores_a_slash() {
        let slot = Slot::Pane { tab: 9_001, pane: 0 };
        store(slot, r"C:\Work\Sample\", sample("n.txt"));
        let got = take(slot, r"c:\work\sample").unwrap();
        assert_eq!(got.focus, "n.txt");
        assert_eq!(got.top, 12);
        assert!(take(slot, r"C:\work\sample").is_none());
        store(slot, "  ", sample("x"));
        assert!(take(slot, "").is_none());
    }

    #[test]
    fn pane_tabs_do_not_share_a_slot_and_a_closed_window_tab_drops_both() {
        let live = Slot::Pane { tab: 3, pane: 1 };
        let other = Slot::PaneTab { tab: 3, pane: 1, index: 0 };
        let neighbour = Slot::Pane { tab: 4, pane: 1 };
        store(live, r"C:\a", sample("live"));
        store(other, r"C:\b", sample("other"));
        store(neighbour, r"C:\c", sample("near"));
        assert_eq!(take(other, r"C:\b").unwrap().focus, "other");
        store(other, r"C:\b", sample("other"));
        shift_remove(3);
        assert!(take(live, r"C:\a").is_none());
        assert!(take(other, r"C:\b").is_none());
        let neighbour_after = Slot::Pane { tab: 3, pane: 1 };
        assert_eq!(take(neighbour_after, r"C:\c").unwrap().focus, "near");
    }

    #[test]
    fn insert_remove_and_reorder_follow_the_window_tabs() {
        store(Slot::Pane { tab: 0, pane: 0 }, r"C:\a", sample("zero"));
        store(Slot::PaneTab { tab: 1, pane: 0, index: 2 }, r"C:\b", sample("one"));
        shift_insert(1);
        assert!(take(Slot::Pane { tab: 0, pane: 0 }, r"C:\a").unwrap().focus == "zero");
        store(Slot::Pane { tab: 0, pane: 0 }, r"C:\a", sample("zero"));
        assert_eq!(take(Slot::PaneTab { tab: 2, pane: 0, index: 2 }, r"C:\b").unwrap().focus, "one");
        store(Slot::PaneTab { tab: 2, pane: 0, index: 2 }, r"C:\b", sample("one"));
        shift_remove(0);
        assert!(take(Slot::Pane { tab: 0, pane: 0 }, r"C:\a").is_none());
        assert_eq!(take(Slot::PaneTab { tab: 1, pane: 0, index: 2 }, r"C:\b").unwrap().focus, "one");
        store(Slot::Pane { tab: 0, pane: 0 }, r"C:\a", sample("zero"));
        store(Slot::Pane { tab: 2, pane: 0 }, r"C:\c", sample("two"));
        reorder(0, 2);
        assert_eq!(take(Slot::Pane { tab: 2, pane: 0 }, r"C:\a").unwrap().focus, "zero");
        assert_eq!(take(Slot::Pane { tab: 1, pane: 0 }, r"C:\c").unwrap().focus, "two");
    }
}
