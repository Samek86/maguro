//! In-memory size tree. Workers append children; the window reads one folder at a time.
//!
//! Sizes bubble to ancestors when a file is added, so a parent total is always the sum of
//! what has been seen so far. The root counts as one folder. A file's size is logical bytes.

use std::collections::{HashMap, HashSet};
use std::sync::RwLock;

use super::kind::{self, Group};
use super::treemap::{MosaicSrc, NodeInfo};

/// Extensions remembered on each directory. Past this, the smallest slot is dropped.
/// A view with fewer distinct extensions stays exact. 64 keeps the dominant extension
/// of a skipped folder accurate enough to colour a sub-pixel remainder.
const EXT_KEEP: usize = 64;

/// A finished node. Used by tests. The live scan keeps [`Live`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Node {
    pub name: String,
    pub size: u64,
    pub files: u64,
    pub folders: u64,
    pub is_dir: bool,
    pub group: Group,
    pub partial: bool,
    pub children: Vec<Node>,
}

#[derive(Clone, Debug)]
pub(crate) struct LNode {
    pub name: String,
    pub size: u64,
    pub files: u64,
    pub folders: u64,
    pub is_dir: bool,
    pub group: Group,
    pub partial: bool,
    pub children: Vec<u32>,
    /// File extension id. Directories use `u32::MAX`.
    ext: u32,
    parent: u32,
}

/// Append-only tree. Index 0 is the scan root. Indices stay valid for the life of one scan.
pub(crate) struct Live {
    nodes: Vec<LNode>,
    rev: u64,
    pub partial: bool,
    pub errors: u32,
    ext_names: Vec<String>,
    ext_ids: HashMap<String, u32>,
    /// Top extensions by size for each directory id. Files do not get an entry.
    ext_slots: HashMap<u32, Vec<(u32, u64)>>,
}

impl Live {
    pub(crate) fn new(root_name: &str) -> Self {
        Self {
            nodes: vec![LNode {
                name: root_name.to_string(),
                size: 0,
                files: 0,
                folders: 1,
                is_dir: true,
                group: Group::Folder,
                partial: false,
                children: Vec::new(),
                ext: u32::MAX,
                parent: u32::MAX,
            }],
            rev: 1,
            partial: false,
            errors: 0,
            ext_names: vec![String::new()],
            ext_ids: HashMap::from([(String::new(), 0)]),
            ext_slots: HashMap::new(),
        }
    }

    pub(crate) fn rev(&self) -> u64 {
        self.rev
    }

    pub(crate) fn len(&self) -> usize {
        self.nodes.len()
    }

    pub(crate) fn get(&self, idx: u32) -> Option<&LNode> {
        self.nodes.get(idx as usize)
    }

    pub(crate) fn parent(&self, idx: u32) -> Option<u32> {
        let parent = self.nodes.get(idx as usize)?.parent;
        (parent != u32::MAX).then_some(parent)
    }

    /// Denominator for this node's share of its parent. The scan root is 100% of itself.
    pub(crate) fn share_base(&self, idx: u32) -> u64 {
        let Some(node) = self.nodes.get(idx as usize) else {
            return 0;
        };
        match self.parent(idx) {
            Some(parent) => self.nodes.get(parent as usize).map(|p| p.size).unwrap_or(node.size),
            None => node.size,
        }
    }

    pub(crate) fn root_size(&self) -> u64 {
        self.nodes.first().map(|n| n.size).unwrap_or(0)
    }

    pub(crate) fn root_files(&self) -> u64 {
        self.nodes.first().map(|n| n.files).unwrap_or(0)
    }

    pub(crate) fn root_folders(&self) -> u64 {
        self.nodes.first().map(|n| n.folders).unwrap_or(0)
    }

    pub(crate) fn snap(&self) -> LiveSnap {
        LiveSnap {
            rev: self.rev,
            files: self.root_files(),
            folders: self.root_folders(),
            bytes: self.root_size(),
            partial: self.partial,
            errors: self.errors,
        }
    }

    /// A directory that will be scanned. Its size starts at 0 and grows as children arrive.
    pub(crate) fn add_dir(&mut self, parent: u32, name: &str) -> u32 {
        let id = self.push(parent, name, true, 0, Group::Folder, 0, 1, u32::MAX);
        self.bubble(parent, 0, 0, 1);
        self.rev += 1;
        id
    }

    /// A directory that must not be entered (reparse point or cloud placeholder).
    pub(crate) fn add_leaf_dir(&mut self, parent: u32, name: &str, size: u64) -> u32 {
        let id = self.push(parent, name, true, size, Group::Folder, 0, 1, u32::MAX);
        self.bubble(parent, size, 0, 1);
        self.rev += 1;
        id
    }

    pub(crate) fn add_file(&mut self, parent: u32, name: &str, size: u64) -> u32 {
        let group = kind::classify(name, false);
        let ext = self.intern_ext(&file_extension(name));
        let id = self.push(parent, name, false, size, group, 0, 0, ext);
        self.bubble(parent, size, 1, 0);
        if size > 0 {
            self.add_ext_ancestors(parent, ext, size);
        }
        self.rev += 1;
        id
    }

    pub(crate) fn mark_unreadable(&mut self, idx: u32) {
        self.partial = true;
        self.errors = self.errors.saturating_add(1);
        let mut cur = idx;
        loop {
            let Some(node) = self.nodes.get_mut(cur as usize) else { break };
            node.partial = true;
            if node.parent == u32::MAX {
                break;
            }
            cur = node.parent;
        }
        self.rev += 1;
    }

    /// Extension names in id order. Index 0 is the empty extension.
    pub(crate) fn ext_names(&self) -> &[String] {
        &self.ext_names
    }

    pub(crate) fn file_ext(&self, idx: u32) -> u32 {
        self.nodes.get(idx as usize).map(|n| n.ext).unwrap_or(0)
    }

    /// Type group of an extension id, for a remainder cell.
    pub(crate) fn group_of_ext(&self, ext: u32) -> Group {
        let name = self.ext_names.get(ext as usize).map(|s| s.as_str()).unwrap_or("");
        if name.is_empty() {
            Group::Other
        } else {
            kind::classify(&format!("f.{name}"), false)
        }
    }

    /// Subfolders only, largest first. The left tree lists these, never files.
    pub(crate) fn subfolders(&self, idx: u32) -> Vec<u32> {
        let Some(node) = self.nodes.get(idx as usize) else {
            return Vec::new();
        };
        let mut ids: Vec<u32> = node.children.iter().copied().filter(|&id| self.nodes.get(id as usize).is_some_and(|n| n.is_dir)).collect();
        ids.sort_by(|&a, &b| {
            let na = &self.nodes[a as usize];
            let nb = &self.nodes[b as usize];
            nb.size.cmp(&na.size).then_with(|| cmp_name(&na.name, &nb.name))
        });
        ids
    }

    pub(crate) fn has_subfolder(&self, idx: u32) -> bool {
        self.nodes.get(idx as usize).is_some_and(|n| n.children.iter().any(|&id| self.nodes.get(id as usize).is_some_and(|c| c.is_dir)))
    }

    /// Top extensions for one directory, largest first. Empty when that directory has no files yet.
    pub(crate) fn extension_totals(&self, idx: u32) -> Vec<(String, u64)> {
        let Some(slots) = self.ext_slots.get(&idx) else {
            return Vec::new();
        };
        let mut rows: Vec<(String, u64)> = slots
            .iter()
            .filter_map(|&(eid, size)| {
                let name = self.ext_names.get(eid as usize)?.clone();
                (size > 0).then_some((name, size))
            })
            .collect();
        rows.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        rows
    }

    /// Children of `idx`, largest first. Equal sizes use the name, ASCII case-folded.
    pub(crate) fn sorted_children(&self, idx: u32) -> Vec<u32> {
        let Some(node) = self.nodes.get(idx as usize) else {
            return Vec::new();
        };
        let mut ids = node.children.clone();
        ids.sort_by(|&a, &b| {
            let na = &self.nodes[a as usize];
            let nb = &self.nodes[b as usize];
            nb.size.cmp(&na.size).then_with(|| cmp_name(&na.name, &nb.name))
        });
        ids
    }

    pub(crate) fn to_node(&self, idx: u32) -> Node {
        let node = &self.nodes[idx as usize];
        let children = if node.is_dir {
            self.sorted_children(idx).into_iter().map(|c| self.to_node(c)).collect()
        } else {
            Vec::new()
        };
        Node {
            name: node.name.clone(),
            size: node.size,
            files: node.files,
            folders: node.folders,
            is_dir: node.is_dir,
            group: node.group,
            partial: node.partial,
            children,
        }
    }

    /// Rebuild a live tree from an assembled node. Counts come from the same bubble rules.
    pub(crate) fn from_node(node: &Node) -> Self {
        let mut live = Self::new(&node.name);
        live.partial = node.partial;
        for child in &node.children {
            ingest(&mut live, 0, child);
        }
        if node.partial {
            live.nodes[0].partial = true;
        }
        live
    }

    /// Full path of a node. `root` is the scan root, including a trailing slash on a drive.
    pub(crate) fn path_in(&self, idx: u32, root: &str) -> String {
        let mut names = Vec::new();
        let mut cur = idx;
        while cur != 0 && (cur as usize) < self.nodes.len() {
            names.push(self.nodes[cur as usize].name.as_str());
            let parent = self.nodes[cur as usize].parent;
            if parent == u32::MAX {
                break;
            }
            cur = parent;
        }
        names.reverse();
        current_path(root, &names)
    }

    fn intern_ext(&mut self, ext: &str) -> u32 {
        if let Some(&id) = self.ext_ids.get(ext) {
            return id;
        }
        let id = self.ext_names.len() as u32;
        self.ext_names.push(ext.to_string());
        self.ext_ids.insert(ext.to_string(), id);
        id
    }

    fn add_ext_ancestors(&mut self, mut idx: u32, ext: u32, size: u64) {
        loop {
            self.add_ext_one(idx, ext, size);
            let Some(node) = self.nodes.get(idx as usize) else { return };
            if node.parent == u32::MAX {
                return;
            }
            idx = node.parent;
        }
    }

    fn add_ext_one(&mut self, id: u32, ext: u32, size: u64) {
        let slots = self.ext_slots.entry(id).or_default();
        if let Some(slot) = slots.iter_mut().find(|(e, _)| *e == ext) {
            slot.1 = slot.1.saturating_add(size);
            return;
        }
        if slots.len() < EXT_KEEP {
            slots.push((ext, size));
            return;
        }
        if let Some((i, _)) = slots.iter().enumerate().min_by_key(|(_, (_, n))| *n) {
            if slots[i].1 < size {
                slots[i] = (ext, size);
            }
        }
    }

    fn push(&mut self, parent: u32, name: &str, is_dir: bool, size: u64, group: Group, files: u64, folders: u64, ext: u32) -> u32 {
        let id = self.nodes.len() as u32;
        self.nodes.push(LNode {
            name: name.to_string(),
            size,
            files,
            folders,
            is_dir,
            group,
            partial: false,
            children: Vec::new(),
            ext,
            parent,
        });
        if let Some(p) = self.nodes.get_mut(parent as usize) {
            p.children.push(id);
        }
        id
    }

    fn bubble(&mut self, mut idx: u32, size: u64, files: u64, folders: u64) {
        if size == 0 && files == 0 && folders == 0 {
            return;
        }
        loop {
            let Some(node) = self.nodes.get_mut(idx as usize) else { return };
            node.size = node.size.saturating_add(size);
            node.files = node.files.saturating_add(files);
            node.folders = node.folders.saturating_add(folders);
            if node.parent == u32::MAX {
                return;
            }
            idx = node.parent;
        }
    }

    /// Unlink `id` from its parent and subtract its size and counts from ancestors.
    /// The slot in `nodes` stays so other indices stay valid. The scan root (0) is left alone.
    pub(crate) fn remove_node(&mut self, id: u32) -> bool {
        if id == 0 {
            return false;
        }
        let Some(node) = self.nodes.get(id as usize) else {
            return false;
        };
        let parent = node.parent;
        if parent == u32::MAX {
            return false;
        }
        let linked = self.nodes.get(parent as usize).is_some_and(|p| p.children.contains(&id));
        if !linked {
            return false;
        }
        let size = node.size;
        let files = if node.is_dir { node.files } else { 1 };
        let folders = if node.is_dir { node.folders } else { 0 };
        let is_dir = node.is_dir;
        let ext = node.ext;
        let slots = if is_dir { self.ext_slots.get(&id).cloned() } else { None };
        if let Some(p) = self.nodes.get_mut(parent as usize) {
            p.children.retain(|&c| c != id);
        }
        self.unbubble(parent, size, files, folders);
        if is_dir {
            if let Some(slots) = slots {
                for (e, s) in slots {
                    self.sub_ext_ancestors(parent, e, s);
                }
            }
        } else if size > 0 {
            self.sub_ext_ancestors(parent, ext, size);
        }
        self.rev += 1;
        true
    }

    fn unbubble(&mut self, mut idx: u32, size: u64, files: u64, folders: u64) {
        if size == 0 && files == 0 && folders == 0 {
            return;
        }
        loop {
            let Some(node) = self.nodes.get_mut(idx as usize) else { return };
            node.size = node.size.saturating_sub(size);
            node.files = node.files.saturating_sub(files);
            node.folders = node.folders.saturating_sub(folders);
            if node.parent == u32::MAX {
                return;
            }
            idx = node.parent;
        }
    }

    fn sub_ext_ancestors(&mut self, mut idx: u32, ext: u32, size: u64) {
        if size == 0 {
            return;
        }
        loop {
            self.sub_ext_one(idx, ext, size);
            let Some(node) = self.nodes.get(idx as usize) else { return };
            if node.parent == u32::MAX {
                return;
            }
            idx = node.parent;
        }
    }

    fn sub_ext_one(&mut self, id: u32, ext: u32, size: u64) {
        let empty = {
            let Some(slots) = self.ext_slots.get_mut(&id) else { return };
            if let Some(i) = slots.iter().position(|(e, _)| *e == ext) {
                slots[i].1 = slots[i].1.saturating_sub(size);
                if slots[i].1 == 0 {
                    slots.remove(i);
                }
            }
            slots.is_empty()
        };
        if empty {
            self.ext_slots.remove(&id);
        }
    }
}

/// Cheap totals copied off `Live` so the UI can paint without holding the scan lock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LiveSnap {
    pub rev: u64,
    pub files: u64,
    pub folders: u64,
    pub bytes: u64,
    pub partial: bool,
    pub errors: u32,
}

/// Read `live` without blocking. A commit that holds the write lock must not stall the UI.
pub(crate) fn try_read(live: &RwLock<Live>) -> Option<std::sync::RwLockReadGuard<'_, Live>> {
    live.try_read().ok()
}

/// Copy cheap totals without blocking. When a writer is active, `fallback` is used.
pub(crate) fn try_snap(live: &RwLock<Live>, fallback: Option<&LiveSnap>) -> Option<LiveSnap> {
    match try_read(live) {
        Some(g) => Some(g.snap()),
        None => fallback.cloned(),
    }
}

impl MosaicSrc for Live {
    fn info(&self, id: u32) -> NodeInfo {
        let Some(n) = self.nodes.get(id as usize) else {
            return NodeInfo { size: 0, is_dir: false, ext: 0, group: Group::Other as u8, nchild: 0 };
        };
        NodeInfo {
            size: n.size,
            is_dir: n.is_dir,
            ext: n.ext,
            group: n.group as u8,
            nchild: n.children.len() as u32,
        }
    }

    fn child_at(&self, id: u32, index: u32) -> u32 {
        self.nodes.get(id as usize).and_then(|n| n.children.get(index as usize).copied()).unwrap_or(0)
    }

    fn ext_hist(&self, id: u32) -> &[(u32, u64)] {
        if let Some(slots) = self.ext_slots.get(&id) {
            slots.as_slice()
        } else {
            &[]
        }
    }
}

fn ingest(live: &mut Live, parent: u32, node: &Node) {
    let id = if node.is_dir {
        if node.children.is_empty() && node.size > 0 {
            live.add_leaf_dir(parent, &node.name, node.size)
        } else {
            live.add_dir(parent, &node.name)
        }
    } else {
        live.add_file(parent, &node.name, node.size)
    };
    if node.partial {
        live.mark_unreadable(id);
    }
    for child in &node.children {
        ingest(live, id, child);
    }
}

fn cmp_name(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase()).then_with(|| a.cmp(b))
}

/// The extension used for colour and the legend. Empty when the name has none.
/// `archive.tar.gz` is `gz`. A leading-dot name such as `.gitignore` is empty.
pub(crate) fn file_extension(name: &str) -> String {
    let base = name.rsplit(['\\', '/']).next().unwrap_or(name);
    let Some((stem, ext)) = base.rsplit_once('.') else {
        return String::new();
    };
    if stem.is_empty() || ext.is_empty() || ext.len() > 16 || !ext.is_ascii() {
        return String::new();
    }
    ext.to_ascii_lowercase()
}

/// Where the map is looking. `view` is a directory id in the scan. `history` is the zoom stack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ViewNav {
    pub view: u32,
    pub history: Vec<u32>,
}

impl ViewNav {
    pub(crate) fn new() -> Self {
        Self { view: 0, history: Vec::new() }
    }

    pub(crate) fn zoom(&mut self, id: u32) {
        if id == self.view {
            return;
        }
        self.history.push(self.view);
        self.view = id;
    }

    pub(crate) fn back(&mut self) -> bool {
        let Some(prev) = self.history.pop() else {
            return false;
        };
        self.view = prev;
        true
    }

    /// Move to `parent`, remembering the current folder so Back returns here.
    pub(crate) fn up(&mut self, parent: Option<u32>) -> bool {
        let Some(parent) = parent else {
            return false;
        };
        if parent == self.view {
            return false;
        }
        self.history.push(self.view);
        self.view = parent;
        true
    }
}

/// True when `id` is `ancestor` or a descendant of it.
pub(crate) fn is_node_under(live: &Live, id: u32, ancestor: u32) -> bool {
    let mut cur = id;
    loop {
        if cur == ancestor {
            return true;
        }
        match live.parent(cur) {
            Some(p) => cur = p,
            None => return false,
        }
    }
}

/// If the current view is the removed node or inside it, move up to the removed node's parent
/// and drop now-stale history entries. Does not push the removed view onto the stack.
pub(crate) fn retreat_from_removed(nav: &mut ViewNav, live: &Live, removed: u32) {
    if !is_node_under(live, nav.view, removed) {
        return;
    }
    let dest = live.parent(removed).unwrap_or(0);
    nav.history.retain(|&id| !is_node_under(live, id, removed));
    nav.view = dest;
}

/// Folder the main pane should open, and a file name to select when `path` is a file.
pub(crate) fn folder_to_open(path: &str, is_dir: bool) -> (String, Option<String>) {
    if is_dir {
        return (path.to_string(), None);
    }
    let p = std::path::Path::new(path);
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned());
    let folder = match p.parent() {
        Some(dir) => {
            let s = dir.to_string_lossy().into_owned();
            if s.ends_with(':') {
                format!("{s}\\")
            } else {
                s
            }
        }
        None => String::new(),
    };
    (folder, name)
}

/// Parent folder to scan after the current scan root is deleted. `None` for a
/// drive root such as `C:\` or a UNC share root, where there is no folder to open.
pub(crate) fn parent_scan_path(root: &str) -> Option<String> {
    let root = root.strip_prefix(r"\\?\").unwrap_or(root);
    let parent = std::path::Path::new(root).parent()?;
    let mut s = parent.to_string_lossy().into_owned();
    if s.is_empty() {
        return None;
    }
    if s.ends_with(':') {
        return None;
    }
    // Path::parent on Windows may leave a trailing slash on a UNC share (`\\server\share\`).
    while (s.ends_with('\\') || s.ends_with('/')) && !is_drive_root(&s) {
        s.pop();
    }
    if s.is_empty() || s.ends_with(':') {
        return None;
    }
    if s.starts_with(r"\\") || s.starts_with("//") {
        let rest = s.trim_start_matches(['\\', '/']);
        if !rest.contains('\\') && !rest.contains('/') {
            return None;
        }
    }
    Some(s)
}

fn is_drive_root(s: &str) -> bool {
    s.len() == 3 && s.as_bytes().get(1) == Some(&b':')
}

/// Child names from the scan root down to `id`. Empty when `id` is the root.
pub(crate) fn names_from_root(live: &Live, id: u32) -> Vec<String> {
    let mut names = Vec::new();
    let mut cur = id;
    while cur != 0 {
        let Some(node) = live.get(cur) else { break };
        names.push(node.name.clone());
        match live.parent(cur) {
            Some(p) => cur = p,
            None => break,
        }
    }
    names.reverse();
    names
}

fn child_named(live: &Live, parent: u32, name: &str) -> Option<u32> {
    let node = live.get(parent)?;
    node.children.iter().copied().find(|&id| live.get(id).is_some_and(|n| n.name.eq_ignore_ascii_case(name)))
}

/// Deepest node along `names` that still exists. The root if the first name is gone.
pub(crate) fn nearest_existing(live: &Live, names: &[String]) -> u32 {
    let mut cur = 0u32;
    for name in names {
        let Some(child) = child_named(live, cur, name) else {
            return cur;
        };
        cur = child;
    }
    cur
}

/// The node at `names`, or `None` if any segment is missing.
pub(crate) fn find_by_names(live: &Live, names: &[String]) -> Option<u32> {
    let mut cur = 0u32;
    for name in names {
        cur = child_named(live, cur, name)?;
    }
    Some(cur)
}

/// View, selection, and expanded folders, remembered as names so a rescan can rebind new ids.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Restore {
    pub view: Vec<String>,
    pub history: Vec<Vec<String>>,
    pub selected: Option<Vec<String>>,
    pub selected_folder: Option<Vec<String>>,
    pub expanded: Vec<Vec<String>>,
}

pub(crate) fn capture_restore(
    live: &Live,
    nav: &ViewNav,
    selected: Option<u32>,
    selected_folder: Option<u32>,
    expanded: &HashSet<u32>,
) -> Restore {
    Restore {
        view: names_from_root(live, nav.view),
        history: nav.history.iter().map(|&id| names_from_root(live, id)).collect(),
        selected: selected.map(|id| names_from_root(live, id)),
        selected_folder: selected_folder.map(|id| names_from_root(live, id)),
        expanded: expanded.iter().copied().map(|id| names_from_root(live, id)).collect(),
    }
}

/// Rebind a captured view onto a new tree. Missing folders retreat to the nearest existing parent.
pub(crate) fn apply_restore(
    live: &Live,
    snap: &Restore,
) -> (ViewNav, Option<u32>, Option<u32>, HashSet<u32>) {
    let view = nearest_existing(live, &snap.view);
    let mut history = Vec::new();
    for path in &snap.history {
        if let Some(id) = find_by_names(live, path) {
            if id != view && history.last().copied() != Some(id) {
                history.push(id);
            }
        }
    }
    let selected = snap.selected.as_ref().map(|path| nearest_existing(live, path));
    let selected_folder = match &snap.selected_folder {
        None => selected.filter(|&id| live.get(id).is_some_and(|n| n.is_dir)).or(Some(view)),
        Some(path) => {
            let id = nearest_existing(live, path);
            if live.get(id).is_some_and(|n| n.is_dir) {
                Some(id)
            } else {
                live.parent(id).or(Some(view))
            }
        }
    };
    let mut expanded = HashSet::new();
    expanded.insert(0);
    expanded.insert(view);
    for path in &snap.expanded {
        if let Some(id) = find_by_names(live, path) {
            if live.get(id).is_some_and(|n| n.is_dir) {
                expanded.insert(id);
            }
        }
    }
    (ViewNav { view, history }, selected, selected_folder, expanded)
}



/// One folder row in the left tree. Files are not rows. Only `expanded` folders
/// contribute their children, so a closed branch is a single row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FolderRow {
    pub id: u32,
    pub depth: u16,
    pub size: u64,
    pub has_sub: bool,
}

/// Rows for the folder tree. The current view is row 0. Its child folders are
/// listed only while `view` is in `expanded`. Deeper folders appear only when
/// their parent is expanded. The percent bar is this row's size over the scan
/// root (the node at 0), which stays put when the user zooms.
pub(crate) fn folder_rows(live: &Live, view: u32, expanded: &HashSet<u32>) -> Vec<FolderRow> {
    let mut rows = Vec::new();
    let Some(node) = live.get(view) else {
        return rows;
    };
    if !node.is_dir {
        return rows;
    }
    rows.push(FolderRow { id: view, depth: 0, size: node.size, has_sub: live.has_subfolder(view) });
    if expanded.contains(&view) {
        push_folders(live, view, 1, expanded, &mut rows);
    }
    rows
}

fn push_folders(live: &Live, parent: u32, depth: u16, expanded: &HashSet<u32>, rows: &mut Vec<FolderRow>) {
    for id in live.subfolders(parent) {
        let Some(node) = live.get(id) else { continue };
        let has_sub = live.has_subfolder(id);
        rows.push(FolderRow { id, depth, size: node.size, has_sub });
        if has_sub && expanded.contains(&id) {
            push_folders(live, id, depth.saturating_add(1), expanded, rows);
        }
    }
}

/// Folder currently on screen. `root` is the scan root. `names` are the segments
/// from that root down to the view (empty when the view is the scan root).
/// A drive root keeps its trailing slash. Going back passes an empty `names`.
pub(crate) fn current_path(root: &str, names: &[&str]) -> String {
    if names.is_empty() {
        return root.to_string();
    }
    let mut out = root.trim_end_matches('\\').to_string();
    if out.ends_with(':') {
        out.push('\\');
    }
    for name in names {
        if !out.ends_with('\\') {
            out.push('\\');
        }
        out.push_str(name);
    }
    out
}

/// `part` of `whole` as a short percent. Zero whole is `0%`. Values above 100% cap at `100%`.
pub(crate) fn percent_text(part: u64, whole: u64) -> String {
    if whole == 0 || part == 0 {
        return "0%".to_string();
    }
    let pct = ((part as f64) * 100.0 / (whole as f64)).min(100.0);
    if pct >= 10.0 {
        format!("{pct:.0}%")
    } else {
        format!("{pct:.1}%")
    }
}

/// Used space minus scanned total, only for a whole-volume analysis when used is larger.
pub(crate) fn unmeasured_space(is_volume: bool, used: Option<u64>, scanned: u64) -> Option<u64> {
    if !is_volume {
        return None;
    }
    let used = used?;
    (used > scanned).then(|| used - scanned)
}

/// Elapsed scan time as `m:ss` or `h:mm:ss`.
pub(crate) fn elapsed_text(ms: u64) -> String {
    if ms < 60_000 {
        let tenths = (ms + 50) / 100;
        return format!("{}.{} s", tenths / 10, tenths % 10);
    }
    let total = ms / 1000;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_bubble_and_sort_largest_first() {
        let mut live = Live::new("root");
        let sub = live.add_dir(0, "sub");
        live.add_file(sub, "a.txt", 10);
        live.add_file(0, "b.bin", 30);
        live.add_file(sub, "c.txt", 1);
        assert_eq!(live.root_size(), 41);
        assert_eq!(live.root_files(), 3);
        assert_eq!(live.root_folders(), 2);
        assert_eq!(live.get(sub).unwrap().size, 11);
        let kids = live.sorted_children(0);
        assert_eq!(live.get(kids[0]).unwrap().name, "b.bin");
        assert_eq!(live.get(kids[1]).unwrap().name, "sub");
        let node = live.to_node(0);
        assert_eq!(node.children[0].name, "b.bin");
        assert_eq!(node.children[1].children.len(), 2);
        assert_eq!(node.children[1].children[0].size, 10);
    }

    #[test]
    fn unreadable_marks_ancestors_partial() {
        let mut live = Live::new("root");
        let sub = live.add_dir(0, "sub");
        live.mark_unreadable(sub);
        assert!(live.partial);
        assert!(live.get(0).unwrap().partial);
        assert!(live.get(sub).unwrap().partial);
        assert_eq!(live.errors, 1);
    }

    #[test]
    fn leaf_dir_keeps_its_own_size_and_is_not_a_file() {
        let mut live = Live::new("root");
        live.add_leaf_dir(0, "link", 8);
        live.add_file(0, "a.txt", 4);
        assert_eq!(live.root_size(), 12);
        assert_eq!(live.root_files(), 1);
        assert_eq!(live.root_folders(), 2);
    }

    #[test]
    fn path_joins_under_the_scan_root() {
        let mut live = Live::new("Windows");
        let sub = live.add_dir(0, "System32");
        let file = live.add_file(sub, "ntdll.dll", 1);
        assert_eq!(live.path_in(0, r"C:\Windows"), r"C:\Windows");
        assert_eq!(live.path_in(sub, r"C:\Windows"), r"C:\Windows\System32");
        assert_eq!(live.path_in(file, r"C:\"), r"C:\System32\ntdll.dll");
    }

    #[test]
    fn current_path_follows_drill_and_back_to_the_root() {
        assert_eq!(current_path(r"C:\", &[]), r"C:\");
        assert_eq!(current_path(r"C:\", &["Windows"]), r"C:\Windows");
        assert_eq!(current_path(r"C:\", &["Windows", "assembly"]), r"C:\Windows\assembly");
        assert_eq!(current_path(r"C:\Windows\", &["assembly"]), r"C:\Windows\assembly");
        // Back / Up to the scan root passes no names and keeps the root text.
        assert_eq!(current_path(r"C:\Windows", &[]), r"C:\Windows");
        assert_eq!(current_path(r"C:\", &[]), r"C:\");
        assert_eq!(current_path(r"D:\work\proj", &["src", "diskusage"]), r"D:\work\proj\src\diskusage");
    }

    #[test]
    fn from_node_round_trip_keeps_totals() {
        let mut live = Live::new("root");
        let sub = live.add_dir(0, "sub");
        live.add_file(sub, "a.txt", 5);
        live.add_file(0, "b.txt", 9);
        let again = Live::from_node(&live.to_node(0));
        assert_eq!(again.root_size(), 14);
        assert_eq!(again.root_files(), 2);
        assert_eq!(again.root_folders(), 2);
    }

    #[test]
    fn extension_totals_follow_the_current_folder() {
        let mut live = Live::new("root");
        let sub = live.add_dir(0, "sub");
        live.add_file(0, "a.TXT", 10);
        live.add_file(sub, "b.rs", 30);
        live.add_file(sub, "c.rs", 5);
        live.add_file(0, "note", 7);
        assert_eq!(file_extension("a.TXT"), "txt");
        assert_eq!(file_extension(".gitignore"), "");
        assert_eq!(file_extension(r"C:\a\archive.tar.gz"), "gz");
        let root = live.extension_totals(0);
        assert_eq!(root[0], ("rs".into(), 35));
        assert!(root.iter().any(|(e, n)| e == "txt" && *n == 10));
        assert!(root.iter().any(|(e, n)| e.is_empty() && *n == 7));
        assert_eq!(live.extension_totals(sub), vec![("rs".into(), 35)]);
        assert_eq!(live.file_ext(live.sorted_children(sub)[0]), live.ext_names().iter().position(|n| n == "rs").unwrap() as u32);
    }

    #[test]
    fn folder_rows_are_lazy_and_skip_files() {
        let mut live = Live::new("root");
        let big = live.add_dir(0, "big");
        let small = live.add_dir(0, "small");
        live.add_file(0, "alone.bin", 100);
        live.add_file(big, "a.bin", 50);
        let nested = live.add_dir(big, "nested");
        live.add_file(nested, "b.bin", 9);
        live.add_file(small, "c.bin", 3);
        let open = HashSet::from([0]);
        let rows = folder_rows(&live, 0, &open);
        let ids: Vec<u32> = rows.iter().map(|r| r.id).collect();
        assert_eq!(ids, vec![0, big, small]);
        assert!(rows.iter().all(|r| live.get(r.id).unwrap().is_dir));
        assert!(rows[1].has_sub && !rows.iter().any(|r| r.id == nested));
        let mut deeper = open.clone();
        deeper.insert(big);
        let rows = folder_rows(&live, 0, &deeper);
        assert_eq!(rows.iter().map(|r| r.id).collect::<Vec<_>>(), vec![0, big, nested, small]);
        assert_eq!(rows[2].depth, 2);
        let closed = HashSet::new();
        assert_eq!(folder_rows(&live, 0, &closed).len(), 1);
    }

    #[test]
    fn zoom_then_back_keeps_the_current_path() {
        let mut live = Live::new("Windows");
        let sys = live.add_dir(0, "System32");
        let drivers = live.add_dir(sys, "drivers");
        live.add_file(drivers, "etc", 4);
        let root = r"C:\Windows";
        let mut nav = ViewNav::new();
        assert_eq!(live.path_in(nav.view, root), r"C:\Windows");
        nav.zoom(sys);
        assert_eq!(live.path_in(nav.view, root), r"C:\Windows\System32");
        nav.zoom(drivers);
        assert_eq!(live.path_in(nav.view, root), r"C:\Windows\System32\drivers");
        assert!(nav.up(live.parent(nav.view)));
        assert_eq!(live.path_in(nav.view, root), r"C:\Windows\System32");
        assert!(nav.back());
        assert_eq!(live.path_in(nav.view, root), r"C:\Windows\System32\drivers");
        assert!(nav.back());
        assert_eq!(live.path_in(nav.view, root), r"C:\Windows\System32");
        assert!(nav.back());
        assert_eq!(live.path_in(nav.view, root), r"C:\Windows");
        assert!(!nav.back());
    }

    #[test]
    fn percent_and_elapsed_text() {
        assert_eq!(percent_text(0, 10), "0%");
        assert_eq!(percent_text(5, 0), "0%");
        assert_eq!(percent_text(5, 10), "50%");
        assert_eq!(percent_text(1, 1000), "0.1%");
        assert_eq!(percent_text(10, 10), "100%");
        assert_eq!(percent_text(200, 10), "100%");
        assert_eq!(elapsed_text(0), "0.0 s");
        assert_eq!(elapsed_text(400), "0.4 s");
        assert_eq!(elapsed_text(1500), "1.5 s");
        assert_eq!(elapsed_text(65_000), "1:05");
        assert_eq!(elapsed_text(3_661_000), "1:01:01");
    }

    #[test]
    fn share_base_is_the_parent_size_and_the_root_is_itself() {
        let mut live = Live::new(r"C:\");
        let docs = live.add_dir(0, "docs");
        live.add_file(docs, "x.txt", 100);
        live.add_file(0, "pagefile.sys", 50);
        assert_eq!(live.root_size(), 150);
        assert_eq!(live.share_base(0), 150);
        assert_eq!(live.share_base(docs), 150);
        let x = live.get(docs).unwrap().children[0];
        assert_eq!(live.share_base(x), 100);
        assert_eq!(percent_text(100, live.share_base(docs)), "67%");
        assert_eq!(percent_text(150, live.share_base(0)), "100%");
    }

    #[test]
    fn unmeasured_space_only_for_a_volume_when_used_is_larger() {
        assert_eq!(unmeasured_space(false, Some(100), 40), None);
        assert_eq!(unmeasured_space(true, None, 40), None);
        assert_eq!(unmeasured_space(true, Some(40), 40), None);
        assert_eq!(unmeasured_space(true, Some(30), 40), None);
        assert_eq!(unmeasured_space(true, Some(100), 40), Some(60));
    }

    #[test]
    fn try_read_does_not_block_when_a_writer_holds_the_lock() {
        let live = RwLock::new(Live::new("root"));
        live.write().unwrap().add_file(0, "a.txt", 10);
        let snap = try_snap(&live, None).expect("first snap");
        assert_eq!(snap.files, 1);
        assert_eq!(snap.bytes, 10);
        let _writer = live.write().unwrap();
        assert!(try_read(&live).is_none(), "try_read must not wait on the writer");
        let fallback = try_snap(&live, Some(&snap)).expect("fallback");
        assert_eq!(fallback, snap);
    }

    #[test]
    fn try_snap_without_fallback_is_none_while_locked() {
        let live = RwLock::new(Live::new("root"));
        let _writer = live.write().unwrap();
        assert!(try_snap(&live, None).is_none());
    }

    #[test]
    fn folder_to_open_uses_the_parent_for_a_file() {
        assert_eq!(folder_to_open(r"C:\work\notes.txt", false), (r"C:\work".into(), Some("notes.txt".into())));
        assert_eq!(folder_to_open(r"C:\work", true), (r"C:\work".into(), None));
        let (folder, name) = folder_to_open(r"C:\notes.txt", false);
        assert_eq!(name.as_deref(), Some("notes.txt"));
        assert!(folder == "C:\\" || folder == "C:", "parent of C:\\notes.txt was {folder:?}");
    }

    #[test]
    fn remove_node_updates_ancestor_sizes_and_counts() {
        let mut live = Live::new("root");
        let sub = live.add_dir(0, "sub");
        let deep = live.add_dir(sub, "deep");
        let txt = live.add_file(deep, "a.txt", 10);
        live.add_file(0, "b.log", 5);
        assert_eq!(live.root_size(), 15);
        assert_eq!(live.root_files(), 2);
        assert_eq!(live.root_folders(), 3);
        assert!(live.extension_totals(0).iter().any(|(n, s)| n == "txt" && *s == 10));
        assert!(live.remove_node(txt));
        assert_eq!(live.root_size(), 5);
        assert_eq!(live.root_files(), 1);
        assert_eq!(live.root_folders(), 3);
        assert_eq!(live.get(deep).map(|n| n.size), Some(0));
        assert!(live.sorted_children(deep).is_empty());
        assert!(!live.extension_totals(0).iter().any(|(n, _)| n == "txt"));
        assert!(live.extension_totals(0).iter().any(|(n, s)| n == "log" && *s == 5));
        assert!(live.remove_node(sub));
        assert_eq!(live.root_size(), 5);
        assert_eq!(live.root_files(), 1);
        assert_eq!(live.root_folders(), 1);
        assert!(live.subfolders(0).is_empty());
        assert!(!live.remove_node(sub));
        assert!(!live.remove_node(0));
        assert_eq!(live.root_size(), 5);
    }

    #[test]
    fn retreat_from_removed_moves_the_view_to_the_parent() {
        let mut live = Live::new("root");
        let sub = live.add_dir(0, "sub");
        let deep = live.add_dir(sub, "deep");
        live.add_file(deep, "a.txt", 4);
        let other = live.add_dir(0, "other");
        let mut nav = ViewNav::new();
        nav.zoom(sub);
        nav.zoom(deep);
        retreat_from_removed(&mut nav, &live, deep);
        assert_eq!(nav.view, sub);
        assert_eq!(nav.history, vec![0, sub]);
        nav.zoom(deep);
        retreat_from_removed(&mut nav, &live, sub);
        assert_eq!(nav.view, 0);
        assert_eq!(nav.history, vec![0]);
        let mut nav = ViewNav::new();
        nav.zoom(other);
        retreat_from_removed(&mut nav, &live, sub);
        assert_eq!(nav.view, other);
        assert_eq!(nav.history, vec![0]);
    }

    #[test]
    fn parent_scan_path_stops_at_a_drive_or_share_root() {
        assert_eq!(parent_scan_path(r"C:\work\notes"), Some(r"C:\work".into()));
        assert_eq!(parent_scan_path(r"C:\work"), Some("C:\\".into()));
        assert_eq!(parent_scan_path("C:\\"), None);
        assert_eq!(parent_scan_path("C:"), None);
        assert_eq!(parent_scan_path(r"\\server\share\dir"), Some(r"\\server\share".into()));
        assert_eq!(parent_scan_path(r"\\server\share"), None);
        assert_eq!(parent_scan_path(r"\\?\C:\work\notes"), Some(r"C:\work".into()));
    }

    #[test]
    fn restore_keeps_the_view_when_the_folder_still_exists() {
        let mut a = Live::new("root");
        let docs = a.add_dir(0, "docs");
        let work = a.add_dir(docs, "work");
        let _file = a.add_file(work, "notes.txt", 10);
        let mut nav = ViewNav::new();
        nav.zoom(docs);
        nav.zoom(work);
        let mut expanded = HashSet::new();
        expanded.insert(0);
        expanded.insert(docs);
        expanded.insert(work);
        let snap = capture_restore(&a, &nav, Some(_file), Some(work), &expanded);

        let mut b = Live::new("root");
        let docs2 = b.add_dir(0, "docs");
        let work2 = b.add_dir(docs2, "work");
        let file2 = b.add_file(work2, "notes.txt", 10);
        let (nav2, selected, folder, expanded2) = apply_restore(&b, &snap);
        assert_eq!(nav2.view, work2);
        assert_eq!(nav2.history, vec![0, docs2]);
        assert_eq!(selected, Some(file2));
        assert_eq!(folder, Some(work2));
        assert!(expanded2.contains(&0) && expanded2.contains(&docs2) && expanded2.contains(&work2));
    }

    #[test]
    fn restore_retreats_to_the_nearest_existing_parent() {
        let mut a = Live::new("root");
        let docs = a.add_dir(0, "docs");
        let work = a.add_dir(docs, "work");
        let gone = a.add_dir(work, "gone");
        let file = a.add_file(gone, "notes.txt", 10);
        let mut nav = ViewNav::new();
        nav.zoom(docs);
        nav.zoom(work);
        nav.zoom(gone);
        let mut expanded = HashSet::new();
        expanded.insert(0);
        expanded.insert(docs);
        expanded.insert(work);
        expanded.insert(gone);
        let snap = capture_restore(&a, &nav, Some(file), Some(gone), &expanded);

        let mut b = Live::new("root");
        let docs2 = b.add_dir(0, "docs");
        let work2 = b.add_dir(docs2, "work");
        let (nav2, selected, folder, expanded2) = apply_restore(&b, &snap);
        assert_eq!(nav2.view, work2, "gone folder retreats to work");
        assert_eq!(nav2.history, vec![0, docs2], "history keeps folders that still exist");
        assert_eq!(selected, Some(work2), "missing file selects the nearest parent");
        assert_eq!(folder, Some(work2));
        assert!(expanded2.contains(&work2));
        assert!(!expanded2.iter().any(|&id| b.get(id).is_some_and(|n| n.name == "gone")));
    }

    #[test]
    fn restore_matches_child_names_without_regard_to_case() {
        let mut a = Live::new("root");
        let docs = a.add_dir(0, "Docs");
        let mut nav = ViewNav::new();
        nav.zoom(docs);
        let snap = capture_restore(&a, &nav, Some(docs), Some(docs), &HashSet::from([0, docs]));

        let mut b = Live::new("root");
        let docs2 = b.add_dir(0, "docs");
        let (nav2, selected, folder, _) = apply_restore(&b, &snap);
        assert_eq!(nav2.view, docs2);
        assert_eq!(selected, Some(docs2));
        assert_eq!(folder, Some(docs2));
    }


}
