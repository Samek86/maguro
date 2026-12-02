//! Incremental directory updates for one native list.
//!
//! A burst of notify records becomes one add, remove, rename, or metadata
//! change per name. The view then keeps the focused name and the top row.
//! Overflow, or more than [`BURST_LIMIT`] events, asks for a full relist.

use std::collections::{HashMap, HashSet};

/// Quiet window measured from the first event of a burst.
pub(crate) const COALESCE_MS: u64 = 80;
/// A larger burst is thrown away and the folder is listed again.
pub(crate) const BURST_LIMIT: usize = 2_000;

/// `true` once `now_ms` is at least [`COALESCE_MS`] after the burst opened.
pub(crate) fn burst_due(started_ms: u64, now_ms: u64) -> bool {
    now_ms.saturating_sub(started_ms) >= COALESCE_MS
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EventKind {
    Added,
    Removed,
    Modified,
    Renamed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DirEvent {
    pub kind: EventKind,
    pub name: String,
    pub to: Option<String>,
}

/// One directory row the model can rebuild from. Names keep the casing on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Rec {
    pub name: String,
    pub written: u64,
    pub created: u64,
    pub size: u64,
    pub attrs: u32,
    pub is_dir: bool,
    pub link: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Change {
    pub rows: Vec<Rec>,
    pub refresh: Vec<String>,
    pub dropped: Vec<String>,
    pub renames: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The buffer overflowed, or the burst was too large to apply name by name.
    Relist,
    /// The batch did not change a row. A create and a delete of the same name land here.
    Same,
    Changed(Change),
}

#[derive(Clone, Debug)]
struct Node {
    origin: String,
    rec: Rec,
    alive: bool,
    dirty: bool,
    born: bool,
}

impl Node {
    fn kept(rec: Rec) -> Self {
        let origin = rec.name.clone();
        Self { origin, rec, alive: true, dirty: false, born: false }
    }

    fn born(name: &str) -> Self {
        Self {
            origin: name.to_string(),
            rec: Rec { name: name.to_string(), written: 0, created: 0, size: 0, attrs: 0, is_dir: false, link: false },
            alive: true,
            dirty: true,
            born: true,
        }
    }
}

/// Fold `events` onto `rows`. `stat` is asked only for names that still need disk metadata.
pub(crate) fn apply_batch(rows: &[Rec], events: &[DirEvent], overflow: bool, stat: &mut dyn FnMut(&str) -> Option<Rec>) -> Outcome {
    if overflow || events.len() > BURST_LIMIT {
        return Outcome::Relist;
    }
    let mut nodes: Vec<Node> = rows.iter().cloned().map(Node::kept).collect();
    let mut index: HashMap<String, usize> = HashMap::with_capacity(nodes.len());
    for (slot, node) in nodes.iter().enumerate() {
        index.insert(key(&node.rec.name), slot);
    }
    for event in events {
        apply_one(&mut nodes, &mut index, event);
    }
    let mut out = Vec::with_capacity(nodes.len());
    let mut refresh = Vec::new();
    let mut dropped = Vec::new();
    let mut renames = Vec::new();
    for node in nodes {
        if !node.alive {
            if !node.born {
                dropped.push(node.origin);
            }
            continue;
        }
        let before = node.rec.clone();
        let rec = if node.dirty {
            match stat(&before.name) {
                Some(got) => got,
                None => {
                    if !node.born {
                        dropped.push(node.origin);
                    }
                    continue;
                }
            }
        } else {
            before.clone()
        };
        let renamed = !node.born && !node.origin.eq_ignore_ascii_case(&rec.name);
        if renamed {
            renames.push((node.origin.clone(), rec.name.clone()));
            dropped.push(node.origin.clone());
        }
        if node.born || !meta_same(&before, &rec) || renamed {
            refresh.push(rec.name.clone());
        }
        out.push(rec);
    }
    if refresh.is_empty() && dropped.is_empty() && renames.is_empty() && same_rows(rows, &out) {
        Outcome::Same
    } else {
        Outcome::Changed(Change { rows: out, refresh, dropped, renames })
    }
}

fn apply_one(nodes: &mut Vec<Node>, index: &mut HashMap<String, usize>, event: &DirEvent) {
    match event.kind {
        EventKind::Added => {
            if let Some(name) = direct(&event.name) {
                touch_add(nodes, index, &name);
            }
        }
        EventKind::Removed => {
            if let Some(name) = direct(&event.name) {
                touch_remove(nodes, index, &name);
            }
        }
        EventKind::Modified => {
            if let Some(name) = direct(&event.name) {
                touch_modify(nodes, index, &name);
            }
        }
        EventKind::Renamed => {
            let from = direct(&event.name);
            let to = event.to.as_deref().and_then(direct);
            match (from, to) {
                (Some(from), Some(to)) => touch_rename(nodes, index, &from, &to),
                (Some(from), None) => touch_remove(nodes, index, &from),
                (None, Some(to)) => touch_add(nodes, index, &to),
                (None, None) => {}
            }
        }
    }
}

fn touch_add(nodes: &mut Vec<Node>, index: &mut HashMap<String, usize>, name: &str) {
    if let Some(&slot) = index.get(&key(name)) {
        nodes[slot].alive = true;
        nodes[slot].dirty = true;
        nodes[slot].rec.name = name.to_string();
        return;
    }
    let slot = nodes.len();
    nodes.push(Node::born(name));
    index.insert(key(name), slot);
}

fn touch_remove(nodes: &mut [Node], index: &HashMap<String, usize>, name: &str) {
    if let Some(&slot) = index.get(&key(name)) {
        nodes[slot].alive = false;
        nodes[slot].dirty = false;
    }
}

fn touch_modify(nodes: &mut Vec<Node>, index: &mut HashMap<String, usize>, name: &str) {
    if let Some(&slot) = index.get(&key(name)) {
        if nodes[slot].alive {
            nodes[slot].dirty = true;
        }
    } else {
        touch_add(nodes, index, name);
    }
}

fn touch_rename(nodes: &mut Vec<Node>, index: &mut HashMap<String, usize>, from: &str, to: &str) {
    if key(from) == key(to) {
        if let Some(&slot) = index.get(&key(from)) {
            nodes[slot].alive = true;
            nodes[slot].dirty = true;
            nodes[slot].rec.name = to.to_string();
        }
        return;
    }
    if let Some(&dest) = index.get(&key(to)) {
        if index.get(&key(from)).copied() != Some(dest) {
            nodes[dest].alive = false;
            nodes[dest].dirty = false;
        }
    }
    if let Some(src) = index.get(&key(from)).copied() {
        let old = key(&nodes[src].rec.name);
        nodes[src].rec.name = to.to_string();
        nodes[src].alive = true;
        nodes[src].dirty = true;
        index.remove(&old);
        index.insert(key(to), src);
    } else {
        touch_add(nodes, index, to);
    }
}

fn direct(name: &str) -> Option<String> {
    let name = name.trim_matches(['\\', '/']);
    if name.is_empty() || name == "." || name == ".." || name.contains(['\\', '/']) {
        None
    } else {
        Some(name.to_string())
    }
}

fn key(name: &str) -> String {
    name.to_ascii_lowercase()
}

fn meta_same(a: &Rec, b: &Rec) -> bool {
    a.name == b.name && a.written == b.written && a.created == b.created && a.size == b.size && a.attrs == b.attrs && a.is_dir == b.is_dir && a.link == b.link
}

fn same_rows(old: &[Rec], new: &[Rec]) -> bool {
    old.len() == new.len() && old.iter().zip(new).all(|(a, b)| meta_same(a, b))
}

/// Where focus and the top row sit after the view is rebuilt.
/// A rename follows the new name. A deleted anchor moves to the next remaining row.
pub(crate) fn place(old: &[String], new: &[String], focus: &str, top: &str, renames: &[(String, String)]) -> (usize, usize) {
    (follow(old, new, focus, renames), follow(old, new, top, renames))
}

/// Scroll offset after a delta. The anchor is the name that was at the top.
/// A list that fits in the window stays at 0, so every row is on screen.
/// A longer list keeps that anchor at the top, clamped so the last page can fill.
pub(crate) fn scroll_offset(count: usize, anchor: usize, page: usize) -> usize {
    let page = page.max(1);
    if count <= page {
        0
    } else {
        anchor.min(count - page)
    }
}

/// Scrollbar position, range, and page. `pos` is [`scroll_offset`]: one number
/// drives both the drawn window and the thumb.
pub(crate) fn bar_for(count: usize, anchor: usize, page: usize) -> (i32, i32, u32) {
    let page = page.max(1);
    let pos = scroll_offset(count, anchor, page) as i32;
    (pos, count.saturating_sub(1) as i32, page as u32)
}

fn follow(old: &[String], new: &[String], name: &str, renames: &[(String, String)]) -> usize {
    if new.is_empty() {
        return 0;
    }
    let wanted = mapped(name, renames);
    if let Some(index) = find(new, wanted) {
        return index;
    }
    if name.is_empty() {
        return 0;
    }
    neighbor(old, new, name, renames)
}

fn neighbor(old: &[String], new: &[String], name: &str, renames: &[(String, String)]) -> usize {
    let Some(at) = find(old, name) else { return 0 };
    for item in old.iter().skip(at + 1) {
        if let Some(index) = find(new, mapped(item, renames)) {
            return index;
        }
    }
    for item in old.iter().take(at).rev() {
        if let Some(index) = find(new, mapped(item, renames)) {
            return index;
        }
    }
    0
}

fn mapped<'a>(name: &'a str, renames: &'a [(String, String)]) -> &'a str {
    renames.iter().find(|(from, _)| from.eq_ignore_ascii_case(name)).map(|(_, to)| to.as_str()).unwrap_or(name)
}

fn find(names: &[String], want: &str) -> Option<usize> {
    if want.is_empty() {
        return None;
    }
    names.iter().position(|name| name.eq_ignore_ascii_case(want))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PaintPlan {
    pub full: bool,
    pub rows: Vec<usize>,
}

/// Rows whose pixels changed. An insert above `new_top` leaves the visible window alone.
pub(crate) fn paint_plan(old: &[String], new: &[String], old_top: usize, new_top: usize, page: usize, changed: &[String]) -> PaintPlan {
    if page == 0 {
        return PaintPlan { full: false, rows: Vec::new() };
    }
    let old_w = window(old, old_top, page);
    let new_w = window(new, new_top, page);
    let mut rows = Vec::new();
    let mut mismatch = None;
    let n = old_w.len().max(new_w.len());
    for i in 0..n {
        let same = match (old_w.get(i), new_w.get(i)) {
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
            _ => false,
        };
        if !same {
            mismatch = Some(i);
            break;
        }
        if new_w.get(i).is_some_and(|name| changed.iter().any(|item| item.eq_ignore_ascii_case(name))) {
            rows.push(new_top + i);
        }
    }
    if let Some(i) = mismatch {
        let end = new_top.saturating_add(new_w.len());
        for index in (new_top + i)..end {
            rows.push(index);
        }
        if i == 0 && !new_w.is_empty() {
            return PaintPlan { full: true, rows: Vec::new() };
        }
    }
    rows.sort_unstable();
    rows.dedup();
    PaintPlan { full: false, rows }
}

fn window(names: &[String], top: usize, page: usize) -> &[String] {
    let top = top.min(names.len());
    let end = top.saturating_add(page).min(names.len());
    &names[top..end]
}

/// Added, removed, and edited names between a full listing and the previous one.
/// A relist has no rename identity, so focus stays on the same name when it is still there.
pub(crate) fn diff_records(old: &[Rec], new: &[Rec]) -> (Vec<String>, Vec<String>, Vec<(String, String)>) {
    let mut previous: HashMap<String, &Rec> = HashMap::with_capacity(old.len());
    for rec in old {
        previous.insert(key(&rec.name), rec);
    }
    let mut seen = HashSet::with_capacity(new.len());
    let mut refresh = Vec::new();
    for rec in new {
        let id = key(&rec.name);
        seen.insert(id.clone());
        match previous.get(&id) {
            Some(prior) if meta_same(prior, rec) => {}
            _ => refresh.push(rec.name.clone()),
        }
    }
    let mut dropped = Vec::new();
    for rec in old {
        if !seen.contains(&key(&rec.name)) {
            dropped.push(rec.name.clone());
        }
    }
    (refresh, dropped, Vec::new())
}

/// The generation of one pane's watcher. Navigation moves it so a late batch is ignored.
#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WatchGate {
    generation: u64,
    path: String,
}

#[cfg(test)]
impl WatchGate {
    pub(crate) fn arm(path: &str) -> Self {
        Self { generation: 1, path: path.to_string() }
    }

    pub(crate) fn retarget(&mut self, path: &str) {
        self.generation = self.generation.wrapping_add(1).max(1);
        self.path = path.to_string();
    }

    pub(crate) fn live(&self, generation: u64) -> bool {
        generation == self.generation
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn path(&self) -> &str {
        &self.path
    }
}

/// Shell events that describe the watched folder itself, not a child file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ShellKind {
    RemoveDir,
    RenameFolder,
    DriveRemoved,
    MediaRemoved,
    NetUnshare,
    ServerDisconnect,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ShellEffect {
    Ignore,
    Climb,
}

pub(crate) fn shell_scope(kind: ShellKind, item: &str, watched: &str) -> ShellEffect {
    if watched.trim().is_empty() {
        return ShellEffect::Ignore;
    }
    match kind {
        ShellKind::RemoveDir | ShellKind::RenameFolder => {
            if same_path(item, watched) {
                ShellEffect::Climb
            } else {
                ShellEffect::Ignore
            }
        }
        ShellKind::DriveRemoved | ShellKind::MediaRemoved | ShellKind::NetUnshare | ShellKind::ServerDisconnect => {
            if drive_hit(item, watched) { ShellEffect::Climb } else { ShellEffect::Ignore }
        }
        ShellKind::Other => ShellEffect::Ignore,
    }
}

fn same_path(a: &str, b: &str) -> bool {
    trim_path(a).eq_ignore_ascii_case(trim_path(b))
}

fn trim_path(path: &str) -> &str {
    let path = path.trim();
    let trimmed = path.trim_end_matches(['\\', '/']);
    if trimmed.len() == 2 && trimmed.as_bytes().get(1) == Some(&b':') {
        trimmed
    } else if trimmed.is_empty() {
        path
    } else {
        trimmed
    }
}

fn drive_hit(item: &str, watched: &str) -> bool {
    let item = trim_path(item);
    let watched = trim_path(watched);
    if item.len() >= 2 && item.as_bytes()[1] == b':' {
        return watched.len() >= 2 && watched.as_bytes()[..2].eq_ignore_ascii_case(&item.as_bytes()[..2]);
    }
    if item.starts_with(r"\\") && !item.is_empty() {
        return watched.to_ascii_lowercase().starts_with(&item.to_ascii_lowercase());
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, size: u64, written: u64) -> Rec {
        Rec { name: name.into(), written, created: written, size, attrs: 0, is_dir: false, link: false }
    }

    fn add(name: &str) -> DirEvent {
        DirEvent { kind: EventKind::Added, name: name.into(), to: None }
    }

    fn rem(name: &str) -> DirEvent {
        DirEvent { kind: EventKind::Removed, name: name.into(), to: None }
    }

    fn modified(name: &str) -> DirEvent {
        DirEvent { kind: EventKind::Modified, name: name.into(), to: None }
    }

    fn renamed(from: &str, to: &str) -> DirEvent {
        DirEvent { kind: EventKind::Renamed, name: from.into(), to: Some(to.into()) }
    }

    fn names(change: &Change) -> Vec<String> {
        change.rows.iter().map(|row| row.name.clone()).collect()
    }

    fn changed(outcome: Outcome) -> Change {
        match outcome {
            Outcome::Changed(change) => change,
            other => panic!("expected a change, got {other:?}"),
        }
    }

    #[test]
    fn a_batch_adds_removes_renames_and_updates_one_row_each() {
        let rows = vec![file("a.txt", 1, 10), file("b.txt", 2, 20), file("c.txt", 3, 30)];
        let events = vec![add("d.txt"), rem("b.txt"), renamed("a.txt", "a2.txt"), modified("c.txt")];
        let mut asked = Vec::new();
        let outcome = apply_batch(&rows, &events, false, &mut |name| {
            asked.push(name.to_string());
            let size = if name.eq_ignore_ascii_case("c.txt") { 9 } else { 4 };
            Some(file(name, size, 40))
        });
        let change = changed(outcome);
        assert_eq!(names(&change), vec!["a2.txt".to_string(), "c.txt".to_string(), "d.txt".to_string()]);
        assert_eq!(change.rows[1].size, 9);
        assert_eq!(change.renames, vec![("a.txt".into(), "a2.txt".into())]);
        assert!(change.refresh.iter().any(|name| name == "a2.txt"));
        assert!(change.refresh.iter().any(|name| name == "c.txt"));
        assert!(change.refresh.iter().any(|name| name == "d.txt"));
        assert!(change.dropped.iter().any(|name| name == "b.txt"));
        assert!(change.dropped.iter().any(|name| name == "a.txt"));
        assert!(!asked.iter().any(|name| name == "b.txt"));
    }

    #[test]
    fn rename_onto_an_existing_name_keeps_a_single_row() {
        let rows = vec![file("a.txt", 1, 10), file("b.txt", 2, 20)];
        let outcome = apply_batch(&rows, &[renamed("a.txt", "b.txt")], false, &mut |name| Some(file(name, 7, 70)));
        let change = changed(outcome);
        assert_eq!(names(&change), vec!["b.txt".to_string()]);
        assert_eq!(change.rows[0].size, 7);
        assert_eq!(change.renames, vec![("a.txt".into(), "b.txt".into())]);
        assert!(change.dropped.iter().any(|name| name == "b.txt"));
    }

    #[test]
    fn create_then_delete_in_one_batch_cancels() {
        let rows = vec![file("keep.txt", 1, 1)];
        let mut called = false;
        let outcome = apply_batch(&rows, &[add("temp.txt"), rem("temp.txt")], false, &mut |_| {
            called = true;
            None
        });
        assert!(!called);
        assert_eq!(outcome, Outcome::Same);
    }

    #[test]
    fn delete_then_create_updates_the_row() {
        let rows = vec![file("a.txt", 1, 1)];
        let outcome = apply_batch(&rows, &[rem("a.txt"), add("a.txt")], false, &mut |name| Some(file(name, 8, 80)));
        let change = changed(outcome);
        assert_eq!(names(&change), vec!["a.txt".to_string()]);
        assert_eq!(change.rows[0].size, 8);
        assert!(change.dropped.is_empty());
    }

    #[test]
    fn overflow_or_a_huge_burst_asks_for_a_relist_without_stat() {
        let rows = vec![file("a.txt", 1, 1)];
        let outcome = apply_batch(&rows, &[], true, &mut |_| panic!("overflow must not stat"));
        assert_eq!(outcome, Outcome::Relist);
        let burst = vec![add("n"); BURST_LIMIT + 1];
        let outcome = apply_batch(&rows, &burst, false, &mut |_| panic!("a huge burst must not stat"));
        assert_eq!(outcome, Outcome::Relist);
        let edge = vec![add("n"); BURST_LIMIT];
        let outcome = apply_batch(&[], &edge, false, &mut |name| Some(file(name, 1, 1)));
        let change = changed(outcome);
        assert_eq!(change.rows.len(), 1);
    }

    #[test]
    fn a_subtree_name_is_not_applied_as_a_child_of_this_folder() {
        let rows = vec![file("a.txt", 1, 1)];
        let outcome = apply_batch(&rows, &[add(r"sub\b.txt")], false, &mut |_| Some(file("b.txt", 1, 1)));
        assert_eq!(outcome, Outcome::Same);
    }

    #[test]
    fn focus_and_the_top_row_follow_names_across_inserts_and_removes() {
        let old = vec!["b".into(), "c".into(), "d".into(), "e".into()];
        let inserted = vec!["a".into(), "b".into(), "c".into(), "d".into(), "e".into()];
        assert_eq!(place(&old, &inserted, "d", "c", &[]), (3, 2));
        let removed_above = vec!["c".into(), "d".into(), "e".into()];
        assert_eq!(place(&old, &removed_above, "d", "c", &[]), (1, 0));
        let removed_below = vec!["b".into(), "c".into(), "d".into()];
        assert_eq!(place(&old, &removed_below, "c", "b", &[]), (1, 0));
        let renamed = vec!["b".into(), "c2".into(), "d".into(), "e".into()];
        assert_eq!(place(&old, &renamed, "c", "b", &[("c".into(), "c2".into())]), (1, 0));
    }

    #[test]
    fn a_removed_anchor_moves_to_the_next_remaining_row() {
        let old = vec!["a".into(), "b".into(), "c".into()];
        let new = vec!["a".into(), "c".into()];
        assert_eq!(place(&old, &new, "b", "a", &[]), (1, 0));
        let no_top = vec!["b".into(), "c".into()];
        assert_eq!(place(&old, &no_top, "c", "a", &[]), (1, 0));
    }

    #[test]
    fn a_short_list_stays_at_zero_and_shows_every_insert() {
        let old = vec!["seed01".into(), "seed02".into(), "seed03".into()];
        let new = vec!["a-new".into(), "m-mid".into(), "seed01".into(), "seed02".into(), "seed03".into()];
        let page = 30;
        let anchor = place(&old, &new, "seed01", "seed01", &[]).1;
        let top = scroll_offset(new.len(), anchor, page);
        assert_eq!(top, 0, "a list shorter than the window cannot hide rows above the anchor");
        let shown = window(&new, top, page);
        assert_eq!(shown, new.as_slice());
        let plan = paint_plan(&old, &new, 0, top, page, &["a-new".into(), "m-mid".into()]);
        assert!(plan.full, "the first row changed, so the whole short list is drawn");
        let (pos, max, bar_page) = bar_for(new.len(), anchor, page);
        assert_eq!(pos, top as i32);
        assert_eq!(max, 4);
        assert_eq!(bar_page, 30);
    }

    #[test]
    fn the_scrollbar_position_is_the_anchor_offset() {
        let names: Vec<String> = (0..133).map(|i| format!("n{i:03}")).collect();
        let page = 25;
        assert_eq!(scroll_offset(names.len(), 0, page), 0);
        assert_eq!(scroll_offset(names.len(), 100, page), 100);
        assert_eq!(scroll_offset(names.len(), 130, page), 133 - 25);
        let (pos, max, _) = bar_for(names.len(), 100, page);
        assert_eq!(pos, 100);
        assert_eq!(max, 132);
        let renamed_anchor = place(&names, &names, "n010", "n040", &[]).1;
        assert_eq!(bar_for(names.len(), renamed_anchor, page).0, scroll_offset(names.len(), renamed_anchor, page) as i32);
        let short = names[..12].to_vec();
        assert_eq!(scroll_offset(short.len(), 11, page), 0);
        assert_eq!(window(&short, 0, page).len(), short.len());
    }

    #[test]
    fn an_insert_above_the_viewport_does_not_repaint_it() {
        let old = vec!["b".into(), "c".into(), "d".into(), "e".into(), "f".into()];
        let new = vec!["a".into(), "b".into(), "c".into(), "d".into(), "e".into(), "f".into()];
        let plan = paint_plan(&old, &new, 0, 1, 3, &["a".into()]);
        assert!(!plan.full);
        assert!(plan.rows.is_empty());
    }

    #[test]
    fn a_changed_visible_row_is_invalidated_and_a_shift_inside_the_page_is_not_the_whole_window() {
        let old = vec!["a".into(), "b".into(), "c".into(), "d".into()];
        let same = paint_plan(&old, &old, 0, 0, 4, &["c".into()]);
        assert_eq!(same.rows, vec![2]);
        assert!(!same.full);
        let shifted = vec!["a".into(), "b".into(), "x".into(), "c".into()];
        let plan = paint_plan(&old, &shifted, 0, 0, 4, &["x".into()]);
        assert!(!plan.full);
        assert_eq!(plan.rows, vec![2, 3]);
        let replaced = vec!["w".into(), "x".into(), "y".into(), "z".into()];
        assert!(paint_plan(&old, &replaced, 0, 0, 4, &[]).full);
    }

    #[test]
    fn a_relist_diff_refreshes_edits_and_drops_missing_names() {
        let old = vec![file("a.txt", 1, 1), file("b.txt", 2, 2)];
        let new = vec![file("a.txt", 5, 1), file("c.txt", 3, 3)];
        let (refresh, dropped, renames) = diff_records(&old, &new);
        assert_eq!(refresh, vec!["a.txt".to_string(), "c.txt".to_string()]);
        assert_eq!(dropped, vec!["b.txt".to_string()]);
        assert!(renames.is_empty());
    }

    #[test]
    fn navigation_retires_the_previous_watch_generation() {
        let mut gate = WatchGate::arm(r"C:\one");
        let first = gate.generation();
        assert!(gate.live(first));
        gate.retarget(r"C:\two");
        assert!(!gate.live(first));
        assert!(gate.live(gate.generation()));
        assert_eq!(gate.path(), r"C:\two");
    }

    #[test]
    fn shell_events_climb_only_for_the_watched_folder_or_its_drive() {
        assert_eq!(shell_scope(ShellKind::RemoveDir, r"C:\work\docs", r"C:\work"), ShellEffect::Ignore);
        assert_eq!(shell_scope(ShellKind::RemoveDir, r"C:\work\", r"C:\work"), ShellEffect::Climb);
        assert_eq!(shell_scope(ShellKind::RenameFolder, r"C:\work", r"C:\work"), ShellEffect::Climb);
        assert_eq!(shell_scope(ShellKind::RenameFolder, r"C:\work\docs", r"C:\work"), ShellEffect::Ignore);
        assert_eq!(shell_scope(ShellKind::DriveRemoved, r"E:\", r"E:\photos"), ShellEffect::Climb);
        assert_eq!(shell_scope(ShellKind::MediaRemoved, r"F:\", r"E:\photos"), ShellEffect::Ignore);
        assert_eq!(shell_scope(ShellKind::ServerDisconnect, r"\\server\share", r"\\server\share\docs"), ShellEffect::Climb);
        assert_eq!(shell_scope(ShellKind::Other, r"C:\work", r"C:\work"), ShellEffect::Ignore);
    }

    #[test]
    fn the_burst_window_opens_from_the_first_event() {
        assert!(!burst_due(1_000, 1_079));
        assert!(burst_due(1_000, 1_080));
        assert_eq!(COALESCE_MS, 80);
    }
}
