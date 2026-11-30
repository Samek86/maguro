//! Path-based left tree for the disk-usage window: every drive, lazy listings,
//! and vivid rows only for folders covered by a committed (or staging) analysis.

use std::collections::{HashMap, HashSet};

use super::drives::DriveSeed;
use super::forest::{self, SpaceState};
use super::model::{self, Live};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Listing {
    Pending,
    Ready(Vec<String>),
    Failed,
}

#[derive(Clone, Debug)]
pub struct SpaceInfo {
    pub state: SpaceState,
    pub used: u64,
    pub total: u64,
    pub media_present: bool,
}

impl SpaceInfo {
    pub fn from_query(total: u64, free: u64, media_present: bool, state: SpaceState) -> Self {
        Self { state, used: total.saturating_sub(free), total, media_present }
    }
}

/// One visible row in the drive forest. `id` is a Live node in `analysis_root`
/// when the folder is analyzed; tree hit-testing should use the row index, not `id`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForestRow {
    pub id: Option<u32>,
    pub analysis_root: Option<String>,
    pub depth: u16,
    pub name: String,
    pub path: String,
    pub size: u64,
    pub files: u64,
    pub folders: u64,
    pub partial: bool,
    pub has_sub: bool,
    pub expanded: bool,
    pub analyzed: bool,
    pub is_drive: bool,
    pub placeholder: bool,
    pub drive_used: Option<u64>,
    pub drive_total: Option<u64>,
    /// Size of this row's parent in the scanned tree (the row itself when it is the scan root).
    pub bar_whole: u64,
}

pub struct ForestInput<'a> {
    pub drives: &'a [DriveSeed],
    pub spaces: &'a HashMap<String, SpaceInfo>,
    pub listings: &'a HashMap<String, Listing>,
    /// Committed and optional in-flight analyses, later entries do not hide earlier
    /// ones; [`forest::covering_root`] picks the longest prefix.
    pub analyses: &'a [(&'a str, &'a Live)],
    pub expanded: &'a HashSet<String>,
}

/// Build visible rows and the unanalyzed expanded paths that still need a listing.
pub fn forest_rows(input: ForestInput<'_>) -> (Vec<ForestRow>, Vec<String>) {
    let mut rows = Vec::new();
    let mut need = Vec::new();
    let roots: Vec<String> = input.analyses.iter().map(|(r, _)| forest::canon_path(r)).collect();
    let visible: Vec<&DriveSeed> = input
        .drives
        .iter()
        .filter(|drive| drive_visible(drive, input.spaces.get(&forest::canon_path(&drive.path))))
        .collect();
    // Normal tree: each drive's children sit directly under that drive, so
    // expanding C: pushes E: down below C:'s subtree. Drive rows stay depth 0.
    for drive in &visible {
        let path = forest::canon_path(&drive.path);
        push_path(&mut rows, &mut need, &input, &roots, &path, drive_name(drive, &path), 0, true, false, false);
    }
    (rows, need)
}

/// Ancestors to expand so `path` is visible under its drive, including the path itself.
pub fn expand_chain(path: &str) -> Vec<String> {
    let path = forest::canon_path(path);
    let mut chain = Vec::new();
    let mut cur = path;
    loop {
        chain.push(cur.clone());
        match parent_folder(&cur) {
            Some(p) => cur = p,
            None => break,
        }
    }
    chain.reverse();
    chain
}

pub(crate) fn parent_folder(path: &str) -> Option<String> {
    let path = forest::canon_path(path);
    if is_top(&path) {
        return None;
    }
    let trimmed = path.trim_end_matches('\\');
    let Some((parent, _)) = trimmed.rsplit_once('\\') else {
        return None;
    };
    if parent == r"\" || parent.is_empty() {
        // UNC \\server — no parent share we can open
        return None;
    }
    if parent.starts_with(r"\\") {
        // \\server\share is a top; its parent \\server is not a folder we list.
        let rest = parent.trim_start_matches('\\');
        if !rest.contains('\\') {
            return None;
        }
        return Some(forest::canon_path(parent));
    }
    if parent.len() == 2 && parent.as_bytes()[1] == b':' {
        return Some(format!("{}\\", parent));
    }
    Some(parent.to_string())
}

fn is_top(path: &str) -> bool {
    let p = forest::canon_path(path);
    if p.len() == 3 && p.as_bytes()[1] == b':' && p.as_bytes()[2] == b'\\' {
        return true;
    }
    if p.starts_with(r"\\") {
        let rest = p.trim_start_matches('\\');
        return rest.split('\\').filter(|s| !s.is_empty()).count() <= 2;
    }
    false
}

fn drive_visible(drive: &DriveSeed, space: Option<&SpaceInfo>) -> bool {
    match space {
        None | Some(SpaceInfo { state: SpaceState::Pending, .. }) => true,
        Some(s) => forest::should_list_drive(drive.kind, s.media_present),
    }
}

fn drive_name(drive: &DriveSeed, path: &str) -> String {
    if let Some(letter) = drive.letter {
        return format!("{}:", letter as char);
    }
    let trimmed = path.trim_end_matches('\\');
    trimmed.rsplit('\\').next().filter(|s| !s.is_empty()).unwrap_or(trimmed).to_string()
}

fn push_path(
    rows: &mut Vec<ForestRow>,
    need: &mut Vec<String>,
    input: &ForestInput<'_>,
    roots: &[String],
    path: &str,
    name: String,
    depth: u16,
    is_drive: bool,
    children_only: bool,
    row_only: bool,
) {
    let path = forest::canon_path(path);
    let covering = forest::covering_root(roots, &path).map(|s| s.to_string());
    let analyzed = covering.is_some();
    let live_info = covering.as_deref().and_then(|root| lookup_live(input.analyses, root, &path));
    let (id, size, files, folders, partial, has_sub_live, bar_whole) = match live_info {
        Some(info) => (Some(info.id), info.size, info.files, info.folders, info.partial, info.has_sub, info.root_size),
        None => (None, 0, 0, 0, false, false, 0),
    };
    let listing = input.listings.get(&path);
    let has_sub = if analyzed {
        has_sub_live
    } else {
        match listing {
            Some(Listing::Ready(names)) => !names.is_empty(),
            Some(Listing::Failed) => false,
            Some(Listing::Pending) | None => true,
        }
    };
    let expanded = has_sub && input.expanded.iter().any(|e| forest::canon_path(e).eq_ignore_ascii_case(&path));
    let (drive_used, drive_total) = if is_drive {
        match input.spaces.get(&path) {
            Some(s) if s.state == SpaceState::Ready => (Some(s.used), Some(s.total)),
            _ => (None, None),
        }
    } else {
        (None, None)
    };
    if !children_only {
        rows.push(ForestRow {
            id,
            analysis_root: covering.clone(),
            depth,
            name,
            path: path.clone(),
            size,
            files,
            folders,
            partial,
            has_sub,
            expanded,
            analyzed,
            is_drive,
            placeholder: false,
            drive_used,
            drive_total,
            bar_whole,
        });
        if row_only || !expanded {
            return;
        }
    } else if !expanded {
        return;
    }
    if analyzed {
        if let (Some(root), Some(id)) = (covering.as_deref(), id) {
            if let Some((_, live)) = input.analyses.iter().find(|(r, _)| forest::canon_path(r).eq_ignore_ascii_case(root)) {
                for child in live.subfolders(id) {
                    let Some(node) = live.get(child) else { continue };
                    let child_path = join_path(&path, &node.name);
                    push_path(rows, need, input, roots, &child_path, node.name.clone(), depth + 1, false, false, false);
                }
            }
        }
        return;
    }
    match listing {
        Some(Listing::Ready(names)) => {
            for name in names {
                let child_path = join_path(&path, name);
                push_path(rows, need, input, roots, &child_path, name.clone(), depth + 1, false, false, false);
            }
        }
        Some(Listing::Failed) => {}
        Some(Listing::Pending) => {
            rows.push(placeholder(depth + 1, &path));
        }
        None => {
            rows.push(placeholder(depth + 1, &path));
            if !need.iter().any(|p| p.eq_ignore_ascii_case(&path)) {
                need.push(path);
            }
        }
    }
}

fn placeholder(depth: u16, parent: &str) -> ForestRow {
    ForestRow {
        id: None,
        analysis_root: None,
        depth,
        name: "…".into(),
        path: format!("{}\\<pending>", parent.trim_end_matches('\\')),
        size: 0,
        files: 0,
        folders: 0,
        partial: false,
        has_sub: false,
        expanded: false,
        analyzed: false,
        is_drive: false,
        placeholder: true,
        drive_used: None,
        drive_total: None,
        bar_whole: 0,
    }
}

fn join_path(parent: &str, name: &str) -> String {
    let parent = forest::canon_path(parent);
    if parent.ends_with('\\') {
        forest::canon_path(&format!("{parent}{name}"))
    } else {
        forest::canon_path(&format!("{parent}\\{name}"))
    }
}

struct LiveInfo {
    id: u32,
    size: u64,
    files: u64,
    folders: u64,
    partial: bool,
    has_sub: bool,
    root_size: u64,
}

fn lookup_live(analyses: &[(&str, &Live)], root: &str, path: &str) -> Option<LiveInfo> {
    let live = analyses.iter().find(|(r, _)| forest::canon_path(r).eq_ignore_ascii_case(&forest::canon_path(root)))?.1;
    let names = names_under(root, path)?;
    let id = model::find_by_names(live, &names)?;
    let n = live.get(id)?;
    if !n.is_dir {
        return None;
    }
    Some(LiveInfo {
        id,
        size: n.size,
        files: n.files,
        folders: n.folders,
        partial: n.partial,
        has_sub: live.has_subfolder(id),
        root_size: live.share_base(id),
    })
}

fn names_under(root: &str, path: &str) -> Option<Vec<String>> {
    if !forest::path_is_under(path, root) {
        return None;
    }
    let path = forest::canon_path(path);
    let root = forest::canon_path(root);
    if path.eq_ignore_ascii_case(&root) {
        return Some(Vec::new());
    }
    let mut prefix = root;
    if !prefix.ends_with('\\') {
        prefix.push('\\');
    }
    if path.len() < prefix.len() {
        return None;
    }
    let rest = &path[prefix.len()..];
    Some(rest.split('\\').filter(|s| !s.is_empty()).map(|s| s.to_string()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::forest::DriveKind;

    fn seed(path: &str, letter: Option<u8>, kind: DriveKind) -> DriveSeed {
        DriveSeed { path: path.into(), letter, kind }
    }

    fn live_tree() -> Live {
        let mut live = Live::new("docs");
        let a = live.add_dir(0, "a");
        live.add_file(a, "x.txt", 100);
        let b = live.add_dir(0, "b");
        live.add_file(b, "y.txt", 50);
        live
    }

    #[test]
    fn all_drives_show_and_empty_removable_hides_after_query() {
        let drives = vec![
            seed(r"C:\", Some(b'C'), DriveKind::Fixed),
            seed(r"D:\", Some(b'D'), DriveKind::Removable),
            seed(r"E:\", Some(b'E'), DriveKind::Remote),
        ];
        let mut spaces = HashMap::new();
        spaces.insert(r"C:\".into(), SpaceInfo::from_query(100, 40, true, SpaceState::Ready));
        spaces.insert(r"D:\".into(), SpaceInfo::from_query(0, 0, false, SpaceState::Unavailable));
        spaces.insert(r"E:\".into(), SpaceInfo::from_query(200, 50, true, SpaceState::Ready));
        let listings = HashMap::new();
        let expanded = HashSet::new();
        let input = ForestInput { drives: &drives, spaces: &spaces, listings: &listings, analyses: &[], expanded: &expanded };
        let (rows, _) = forest_rows(input);
        let names: Vec<_> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["C:", "E:"]);
        assert!(rows.iter().all(|r| !r.analyzed && r.is_drive && r.size == 0));
        assert_eq!(rows[0].drive_used, Some(60));
        assert_eq!(rows[0].drive_total, Some(100));
    }

    #[test]
    fn expanded_drive_children_sit_directly_under_that_drive() {
        let drives = vec![
            seed("C:\\", Some(b'C'), DriveKind::Fixed),
            seed("E:\\", Some(b'E'), DriveKind::Fixed),
        ];
        let mut spaces = HashMap::new();
        spaces.insert("C:\\".into(), SpaceInfo::from_query(100, 40, true, SpaceState::Ready));
        spaces.insert("E:\\".into(), SpaceInfo::from_query(200, 50, true, SpaceState::Ready));
        let mut listings = HashMap::new();
        listings.insert("C:\\".into(), Listing::Ready(vec!["Windows".into(), "Users".into()]));
        let mut expanded = HashSet::new();
        expanded.insert("C:\\".into());
        let input = ForestInput { drives: &drives, spaces: &spaces, listings: &listings, analyses: &[], expanded: &expanded };
        let (rows, _) = forest_rows(input);
        let names: Vec<_> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["C:", "Windows", "Users", "E:"]);
        assert_eq!(rows[0].depth, 0);
        assert_eq!(rows[1].depth, 1);
        assert_eq!(rows[2].depth, 1);
        assert_eq!(rows[3].depth, 0);
    }

    #[test]
    fn pending_removable_stays_visible_until_space_arrives() {
        let drives = vec![seed(r"D:\", Some(b'D'), DriveKind::Removable)];
        let spaces = HashMap::new();
        let listings = HashMap::new();
        let expanded = HashSet::new();
        let input = ForestInput { drives: &drives, spaces: &spaces, listings: &listings, analyses: &[], expanded: &expanded };
        let (rows, _) = forest_rows(input);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "D:");
        assert!(rows[0].drive_used.is_none());
    }

    #[test]
    fn unanalyzed_expand_lists_dirs_and_asks_for_missing_listing() {
        let drives = vec![seed(r"C:\", Some(b'C'), DriveKind::Fixed)];
        let mut spaces = HashMap::new();
        spaces.insert(r"C:\".into(), SpaceInfo::from_query(100, 10, true, SpaceState::Ready));
        let mut listings = HashMap::new();
        listings.insert(r"C:\".into(), Listing::Ready(vec!["Windows".into(), "Users".into()]));
        let mut expanded = HashSet::new();
        expanded.insert(r"C:\".into());
        expanded.insert(r"C:\Users".into());
        let input = ForestInput { drives: &drives, spaces: &spaces, listings: &listings, analyses: &[], expanded: &expanded };
        let (rows, need) = forest_rows(input);
        let paths: Vec<_> = rows.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(paths, [r"C:\", r"C:\Windows", r"C:\Users", r"C:\Users\<pending>"]);
        assert!(rows[3].placeholder);
        assert!(rows.iter().all(|r| !r.analyzed || r.placeholder));
        assert_eq!(need, [r"C:\Users"]);
    }

    #[test]
    fn analyzed_folders_are_vivid_with_size_and_supersede_listings() {
        let live = live_tree();
        let drives = vec![seed(r"C:\", Some(b'C'), DriveKind::Fixed)];
        let spaces = HashMap::new();
        let mut listings = HashMap::new();
        listings.insert(r"C:\docs".into(), Listing::Ready(vec!["stale".into()]));
        let mut expanded = HashSet::new();
        expanded.insert(r"C:\".into());
        expanded.insert(r"C:\docs".into());
        listings.insert(r"C:\".into(), Listing::Ready(vec!["docs".into(), "other".into()]));
        let analyses = [(r"C:\docs", &live)];
        let input = ForestInput { drives: &drives, spaces: &spaces, listings: &listings, analyses: &analyses, expanded: &expanded };
        let (rows, need) = forest_rows(input);
        assert!(need.is_empty());
        let docs = rows.iter().find(|r| r.path.eq_ignore_ascii_case(r"C:\docs")).unwrap();
        assert!(docs.analyzed);
        assert_eq!(docs.size, 150);
        assert_eq!(docs.bar_whole, 150);
        let names: Vec<_> = rows.iter().map(|r| r.name.as_str()).collect();
        assert!(names.contains(&"a"));
        assert!(names.contains(&"b"));
        assert!(!names.contains(&"stale"));
        // C:\ itself is not analyzed; "other" is a listing child of the unanalyzed drive.
        // Wait: C:\ is expanded and not analyzed, so it uses the listing (docs, other).
        // docs is analyzed and expanded so its live children appear. other is dimmed.
        let other = rows.iter().find(|r| r.path.eq_ignore_ascii_case(r"C:\other")).unwrap();
        assert!(!other.analyzed);
        assert_eq!(other.size, 0);
    }

    #[test]
    fn bar_whole_is_the_parent_in_the_scanned_tree() {
        let mut live = Live::new(r"C:\");
        let docs = live.add_dir(0, "docs");
        live.add_file(docs, "x.txt", 100);
        live.add_file(0, "root.txt", 50);
        let drives = vec![seed(r"C:\", Some(b'C'), DriveKind::Fixed)];
        let spaces = HashMap::new();
        let listings = HashMap::new();
        let mut expanded = HashSet::new();
        expanded.insert(r"C:\".into());
        expanded.insert(r"C:\docs".into());
        let analyses = [(r"C:\", &live)];
        let input = ForestInput { drives: &drives, spaces: &spaces, listings: &listings, analyses: &analyses, expanded: &expanded };
        let (rows, _) = forest_rows(input);
        let drive = rows.iter().find(|r| r.path.eq_ignore_ascii_case(r"C:\")).unwrap();
        assert_eq!(drive.size, 150);
        assert_eq!(drive.bar_whole, 150);
        let docs = rows.iter().find(|r| r.path.eq_ignore_ascii_case(r"C:\docs")).unwrap();
        assert_eq!(docs.size, 100);
        assert_eq!(docs.bar_whole, 150);
        assert_eq!(model::percent_text(docs.size, docs.bar_whole), "67%");
    }

    #[test]
    fn expand_chain_includes_drive_and_intermediates() {
        assert_eq!(expand_chain(r"C:\Users\Jun\Docs"), [r"C:\", r"C:\Users", r"C:\Users\Jun", r"C:\Users\Jun\Docs"]);
        assert_eq!(expand_chain(r"\\server\share\dir"), [r"\\server\share", r"\\server\share\dir"]);
        assert_eq!(expand_chain(r"C:\"), [r"C:\"]);
    }

    #[test]
    fn parent_folder_stops_at_drive_and_share() {
        assert_eq!(parent_folder(r"C:\Users\Jun"), Some(r"C:\Users".into()));
        assert_eq!(parent_folder(r"C:\Users"), Some(r"C:\".into()));
        assert_eq!(parent_folder(r"C:\"), None);
        assert_eq!(parent_folder(r"\\server\share\dir"), Some(r"\\server\share".into()));
        assert_eq!(parent_folder(r"\\server\share"), None);
    }
}
