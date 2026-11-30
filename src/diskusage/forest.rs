//! Drive-forest and analysis-session rules. Pure logic: no Win32.
//!
//! The left tree always lists drives. A folder is *analyzed* when some analysis
//! root is that folder or an ancestor of it. Analyzing a parent drops analyzed
//! children. A worker result is kept only when its generation is still current.

/// Strip a `\\?\` prefix, use `\`, and drop a trailing slash except on a drive root.
pub fn canon_path(path: &str) -> String {
    let path = path.trim();
    let path = if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        rest.to_string()
    } else if let Some(rest) = path.strip_prefix(r"//?/") {
        rest.replace('/', "\\")
    } else {
        path.replace('/', "\\")
    };
    let mut s = path.replace('/', "\\");
    if is_drive_only(&s) {
        let letter = s.chars().next().unwrap().to_ascii_uppercase();
        return format!("{letter}:\\");
    }
    while s.len() > 1 && s.ends_with('\\') && !is_drive_root(&s) {
        s.pop();
    }
    s
}

fn is_drive_only(s: &str) -> bool {
    let t = s.trim_end_matches('\\');
    t.len() == 2 && t.as_bytes()[1] == b':' && t.as_bytes()[0].is_ascii_alphabetic()
}

pub(crate) fn is_drive_root(s: &str) -> bool {
    s.len() == 3 && s.as_bytes()[1] == b':' && s.as_bytes()[2] == b'\\' && s.as_bytes()[0].is_ascii_alphabetic()
}

/// True when `path` is `root` or a descendant of `root`.
pub fn path_is_under(path: &str, root: &str) -> bool {
    let path = canon_path(path);
    let root = canon_path(root);
    if path.eq_ignore_ascii_case(&root) {
        return true;
    }
    let mut prefix = root;
    if !prefix.ends_with('\\') {
        prefix.push('\\');
    }
    path.len() >= prefix.len() && path.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriveKind {
    Fixed,
    Removable,
    Remote,
    Cdrom,
    Other,
}

/// Skip an empty card reader or a CD drive with no disc. Other kinds stay.
pub fn should_list_drive(kind: DriveKind, media_present: bool) -> bool {
    match kind {
        DriveKind::Removable | DriveKind::Cdrom => media_present,
        DriveKind::Fixed | DriveKind::Remote | DriveKind::Other => true,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpaceState {
    Pending,
    Ready,
    Unavailable,
}

/// The analysis root that covers `path`, if any. The longest root wins.
pub fn covering_root<'a>(analyses: &'a [String], path: &str) -> Option<&'a str> {
    let mut best: Option<(usize, &'a str)> = None;
    for root in analyses {
        if path_is_under(path, root) {
            let n = canon_path(root).len();
            if best.is_none_or(|(len, _)| n > len) {
                best = Some((n, root.as_str()));
            }
        }
    }
    best.map(|(_, r)| r)
}

pub fn is_analyzed(analyses: &[String], path: &str) -> bool {
    covering_root(analyses, path).is_some()
}

/// Drop roots that are `root` itself or lie under it, then record `root`.
pub fn supersede(analyses: &mut Vec<String>, root: String) {
    let root = canon_path(&root);
    analyses.retain(|a| !path_is_under(a, &root));
    analyses.push(root);
}

/// Confirm before analyzing `path`, except when it is already analyzed or it is
/// the folder the window was opened on from a pane or Explorer menu.
/// There is no "don't ask again" path.
pub fn confirm_needed(analyses: &[String], path: &str, opened_from_menu: Option<&str>) -> bool {
    if is_analyzed(analyses, path) {
        return false;
    }
    if let Some(boot) = opened_from_menu {
        if canon_path(path).eq_ignore_ascii_case(&canon_path(boot)) {
            return false;
        }
    }
    true
}

/// UNC paths and remote drive letters get the long-scan warning in the confirm text.
/// Body under the analyze confirm: the path, plus a network warning when needed.
pub fn analyze_confirm_detail(path: &str, drive_kind: Option<DriveKind>, network_warning: &str) -> String {
    let path = canon_path(path);
    if is_remote_path(&path, drive_kind) {
        format!("{path}\n{network_warning}")
    } else {
        path
    }
}

pub fn is_remote_path(path: &str, drive_kind: Option<DriveKind>) -> bool {
    if drive_kind == Some(DriveKind::Remote) {
        return true;
    }
    let p = canon_path(path);
    p.starts_with(r"\\") && !is_drive_root(&p)
}

/// The analyzed root Refresh should rescan for the current selection.
pub fn refresh_root<'a>(analyses: &'a [String], selected: &str) -> Option<&'a str> {
    covering_root(analyses, selected)
}

/// Keep a worker result only when it still belongs to the current generation.
pub fn accept_generation(current: u64, incoming: u64) -> bool {
    current == incoming
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanRef {
    pub gen: u64,
    pub root: String,
    pub cancelling: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub analyses: Vec<String>,
    pub gen: u64,
    pub scanning: Option<ScanRef>,
    /// Brief status after a fast cancel, until the next begin or clear.
    pub cancel_notice: bool,
}

impl Session {
    pub fn new() -> Self {
        Self { analyses: Vec::new(), gen: 0, scanning: None, cancel_notice: false }
    }

    /// Start a scan of `root`. The previous worker is abandoned by bumping `gen`.
    pub fn begin_scan(&mut self, root: &str) -> u64 {
        self.gen = self.gen.wrapping_add(1);
        self.cancel_notice = false;
        self.scanning = Some(ScanRef {
            gen: self.gen,
            root: canon_path(root),
            cancelling: false,
        });
        self.gen
    }

    /// Return control at once: drop the in-flight scan from the session and bump
    /// `gen` so a late result cannot land on a newer scan (or this cancelled one).
    pub fn abandon(&mut self) -> u64 {
        if self.scanning.is_some() {
            self.cancel_notice = true;
        }
        self.scanning = None;
        self.gen = self.gen.wrapping_add(1);
        self.gen
    }

    /// Mark cancelling without abandoning yet, for the 'Cancelling…' paint, then
    /// [`Self::abandon`] is used when the UI is ready to drop the worker.
    pub fn request_cancel(&mut self) {
        if let Some(s) = &mut self.scanning {
            s.cancelling = true;
            self.cancel_notice = true;
        }
    }

    /// Apply a worker finish. Stale or cancelled work is discarded and does not
    /// change the committed analysis list.
    pub fn finish(&mut self, incoming_gen: u64, cancelled: bool) -> Finish {
        if !accept_generation(self.gen, incoming_gen) {
            return Finish::Discarded;
        }
        let Some(scan) = self.scanning.take() else {
            return Finish::Discarded;
        };
        if cancelled || scan.cancelling {
            self.cancel_notice = true;
            self.gen = self.gen.wrapping_add(1);
            return Finish::Cancelled;
        }
        supersede(&mut self.analyses, scan.root);
        self.cancel_notice = false;
        Finish::Committed
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Finish {
    Committed,
    Cancelled,
    Discarded,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_is_under_uses_a_directory_prefix_not_a_string_prefix() {
        assert!(path_is_under(r"C:\Windows\System32", r"C:\Windows"));
        assert!(path_is_under(r"C:\Windows", r"C:\Windows"));
        assert!(path_is_under(r"C:\windows\SYSTEM32", r"C:\Windows"));
        assert!(path_is_under(r"C:\Windows", r"C:\"));
        assert!(path_is_under(r"C:\", r"C:\"));
        assert!(path_is_under("C:", r"C:\"));
        assert!(!path_is_under(r"C:\Windows.old", r"C:\Windows"));
        assert!(!path_is_under(r"C:\Win", r"C:\Windows"));
        assert!(!path_is_under(r"D:\Windows", r"C:\Windows"));
        assert!(path_is_under(r"\\server\share\dir", r"\\server\share"));
        assert!(!path_is_under(r"\\server\share2\dir", r"\\server\share"));
        assert!(path_is_under(r"\\?\C:\Windows\System32", r"C:\Windows"));
        assert!(path_is_under(r"\\?\UNC\server\share\dir", r"\\server\share"));
    }

    #[test]
    fn covering_root_picks_the_most_specific_analysis() {
        let roots = vec![r"C:\".into(), r"C:\Windows".into()];
        assert_eq!(covering_root(&roots, r"C:\Windows\System32"), Some(r"C:\Windows"));
        assert_eq!(covering_root(&roots, r"C:\Users"), Some(r"C:\"));
        assert_eq!(covering_root(&roots, r"D:\"), None);
    }

    #[test]
    fn supersede_drops_children_and_keeps_siblings() {
        let mut roots = vec![r"C:\Windows".into(), r"C:\Users".into(), r"D:\".into()];
        supersede(&mut roots, r"C:\".into());
        assert_eq!(roots, vec![r"D:\".to_string(), r"C:\".to_string()]);
        supersede(&mut roots, r"C:\".into());
        assert_eq!(roots, vec![r"D:\".to_string(), r"C:\".to_string()]);
    }

    #[test]
    fn confirm_needed_skips_analyzed_folders_and_the_menu_folder() {
        let roots = vec![r"C:\Windows".into()];
        assert!(!confirm_needed(&roots, r"C:\Windows\System32", None));
        assert!(!confirm_needed(&roots, r"C:\Windows", None));
        assert!(confirm_needed(&roots, r"C:\Users", None));
        assert!(confirm_needed(&[], r"C:\Users", None));
        assert!(!confirm_needed(&[], r"C:\Users", Some(r"C:\Users")));
        assert!(!confirm_needed(&[], r"C:\Users", Some(r"C:\users")));
        assert!(confirm_needed(&[], r"C:\Users\Jun", Some(r"C:\Users")));
        // Always confirm for a later click, even on a path we already asked about.
        assert!(confirm_needed(&[], r"D:\data", Some(r"C:\Users")));
    }

    #[test]
    fn remote_paths_get_the_network_warning() {
        assert!(is_remote_path(r"\\server\share", None));
        assert!(is_remote_path(r"Z:\proj", Some(DriveKind::Remote)));
        assert!(!is_remote_path(r"C:\Windows", Some(DriveKind::Fixed)));
        assert!(!is_remote_path(r"D:\", Some(DriveKind::Removable)));
    }

    #[test]
    fn empty_removable_and_cd_drives_are_skipped() {
        assert!(!should_list_drive(DriveKind::Removable, false));
        assert!(!should_list_drive(DriveKind::Cdrom, false));
        assert!(should_list_drive(DriveKind::Removable, true));
        assert!(should_list_drive(DriveKind::Cdrom, true));
        assert!(should_list_drive(DriveKind::Fixed, true));
        assert!(should_list_drive(DriveKind::Remote, true));
        assert!(should_list_drive(DriveKind::Remote, false));
        assert!(should_list_drive(DriveKind::Fixed, false));
    }

    #[test]
    fn refresh_targets_the_covering_analyzed_root() {
        let roots = vec![r"C:\Windows".into(), r"D:\".into()];
        assert_eq!(refresh_root(&roots, r"C:\Windows\System32"), Some(r"C:\Windows"));
        assert_eq!(refresh_root(&roots, r"D:\data"), Some(r"D:\"));
        assert_eq!(refresh_root(&roots, r"E:\"), None);
    }

    #[test]
    fn finish_commits_only_a_live_generation_and_supersedes_children() {
        let mut s = Session::new();
        let first = s.begin_scan(r"C:\Windows");
        assert_eq!(s.finish(first, false), Finish::Committed);
        assert_eq!(s.analyses, vec![r"C:\Windows".to_string()]);
        let child = s.begin_scan(r"C:\Windows\System32");
        assert_eq!(s.finish(child, false), Finish::Committed);
        // A child analysis is allowed if started, but covering still prefers the parent
        // until a parent rescan… wait: System32 is under Windows, supersede of System32
        // does not drop Windows. Both exist; covering of System32 is System32 (longer).
        assert_eq!(s.analyses, vec![r"C:\Windows".to_string(), r"C:\Windows\System32".to_string()]);
        let parent = s.begin_scan(r"C:\");
        assert_eq!(s.finish(parent, false), Finish::Committed);
        assert_eq!(s.analyses, vec![r"C:\".to_string()]);
    }

    #[test]
    fn cancelled_and_stale_results_do_not_mutate_analyses() {
        let mut s = Session::new();
        let g1 = s.begin_scan(r"C:\Windows");
        assert_eq!(s.finish(g1, true), Finish::Cancelled);
        assert!(s.analyses.is_empty());
        assert!(s.cancel_notice);

        let g2 = s.begin_scan(r"C:\Windows");
        s.abandon();
        assert_eq!(s.finish(g2, false), Finish::Discarded);
        assert!(s.analyses.is_empty());

        let g3 = s.begin_scan(r"C:\Users");
        let stale = g3;
        let g4 = s.begin_scan(r"D:\");
        assert_ne!(stale, g4);
        assert_eq!(s.finish(stale, false), Finish::Discarded);
        assert!(s.analyses.is_empty());
        assert_eq!(s.finish(g4, false), Finish::Committed);
        assert_eq!(s.analyses, vec![r"D:\".to_string()]);
        // A late write from the abandoned Users scan still cannot land.
        assert_eq!(s.finish(stale, false), Finish::Discarded);
        assert_eq!(s.analyses, vec![r"D:\".to_string()]);
    }

    #[test]
    fn abandon_bumps_generation_so_the_ui_does_not_wait() {
        let mut s = Session::new();
        let g = s.begin_scan(r"\\server\share");
        let after = s.abandon();
        assert_ne!(g, after);
        assert!(s.scanning.is_none());
        assert!(s.cancel_notice);
        assert!(!accept_generation(s.gen, g));
    }

    #[test]
    fn analyze_confirm_detail_adds_the_network_warning_only_for_remote_paths() {
        let warn = "A network folder may take a long time.";
        assert_eq!(analyze_confirm_detail(r"C:\Windows", Some(DriveKind::Fixed), warn), r"C:\Windows");
        let remote = analyze_confirm_detail(r"\\server\share\docs", Some(DriveKind::Remote), warn);
        assert!(remote.starts_with(r"\\server\share\docs"), "{remote}");
        assert!(remote.contains(warn), "{remote}");
        let mapped = analyze_confirm_detail(r"Z:\docs", Some(DriveKind::Remote), warn);
        assert!(mapped.contains(warn), "{mapped}");
        assert!(!analyze_confirm_detail("D:\\", Some(DriveKind::Removable), warn).contains(warn));
    }
}
