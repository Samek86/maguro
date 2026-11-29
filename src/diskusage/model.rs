//! In-memory size tree. Workers append children; the window reads one folder at a time.
//!
//! Sizes bubble to ancestors when a file is added, so a parent total is always the sum of
//! what has been seen so far. The root counts as one folder. A file's size is logical bytes.

use super::kind::{self, Group};

/// A finished node. Used by tests and by the MFT assembler. The live scan keeps [`Live`].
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
    parent: u32,
}

/// Append-only tree. Index 0 is the scan root. Indices stay valid for the life of one scan.
pub(crate) struct Live {
    nodes: Vec<LNode>,
    rev: u64,
    pub partial: bool,
    pub errors: u32,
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
                parent: u32::MAX,
            }],
            rev: 1,
            partial: false,
            errors: 0,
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

    pub(crate) fn root_size(&self) -> u64 {
        self.nodes.first().map(|n| n.size).unwrap_or(0)
    }

    pub(crate) fn root_files(&self) -> u64 {
        self.nodes.first().map(|n| n.files).unwrap_or(0)
    }

    pub(crate) fn root_folders(&self) -> u64 {
        self.nodes.first().map(|n| n.folders).unwrap_or(0)
    }

    /// A directory that will be scanned. Its size starts at 0 and grows as children arrive.
    pub(crate) fn add_dir(&mut self, parent: u32, name: &str) -> u32 {
        let id = self.push(parent, name, true, 0, Group::Folder, 0, 1);
        self.bubble(parent, 0, 0, 1);
        self.rev += 1;
        id
    }

    /// A directory that must not be entered (reparse point or cloud placeholder).
    pub(crate) fn add_leaf_dir(&mut self, parent: u32, name: &str, size: u64) -> u32 {
        let id = self.push(parent, name, true, size, Group::Folder, 0, 1);
        self.bubble(parent, size, 0, 1);
        self.rev += 1;
        id
    }

    pub(crate) fn add_file(&mut self, parent: u32, name: &str, size: u64) -> u32 {
        let group = kind::classify(name, false);
        let id = self.push(parent, name, false, size, group, 0, 0);
        self.bubble(parent, size, 1, 0);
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

    fn push(&mut self, parent: u32, name: &str, is_dir: bool, size: u64, group: Group, files: u64, folders: u64) -> u32 {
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

/// `part` of `whole` as a short percent. Zero whole is `0%`.
pub(crate) fn percent_text(part: u64, whole: u64) -> String {
    if whole == 0 || part == 0 {
        return "0%".to_string();
    }
    let pct = (part as f64) * 100.0 / (whole as f64);
    if pct >= 10.0 {
        format!("{pct:.0}%")
    } else {
        format!("{pct:.1}%")
    }
}

/// Elapsed scan time as `m:ss` or `h:mm:ss`.
pub(crate) fn elapsed_text(ms: u64) -> String {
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
    fn percent_and_elapsed_text() {
        assert_eq!(percent_text(0, 10), "0%");
        assert_eq!(percent_text(5, 0), "0%");
        assert_eq!(percent_text(5, 10), "50%");
        assert_eq!(percent_text(1, 1000), "0.1%");
        assert_eq!(elapsed_text(0), "0:00");
        assert_eq!(elapsed_text(1500), "0:01");
        assert_eq!(elapsed_text(65_000), "1:05");
        assert_eq!(elapsed_text(3_661_000), "1:01:01");
    }
}
