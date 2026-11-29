//! Squarified treemap (Bruls, Huizing, van Wijk).
//!
//! Each positive weight becomes a rectangle whose area is proportional to that
//! weight. Rows are laid along the shorter side, growing while the worst aspect
//! ratio does not get worse. The idea is the same one rustyfiles uses (MIT);
//! this is Maguro's own layout.
//!
//! [`layout_tree`] draws the folder on screen only. A folder rectangle is split
//! among its children. Files are leaves. A folder is a frame around those leaves,
//! not a solid colour. [`TILE_CAP`] is the maximum of frames plus leaves. A
//! directory whose file count is larger than the budget it was given is opened
//! only [`HUGE_DEPTH`] levels; everything under that becomes that folder's
//! small-files block. Resize runs this again for the current view and does not
//! walk the rest of the disk.

/// A rectangle in the same units as the bounds passed to [`squarify`] or [`layout`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RectF {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl RectF {
    pub(crate) fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    pub(crate) fn area(self) -> f64 {
        (self.w * self.h).max(0.0)
    }
}

/// One painted slice. `index` is the input weight's position. `None` is the merged Other slice.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Tile {
    pub index: Option<usize>,
    pub rect: RectF,
}

/// Worst aspect ratio of a row of areas laid along a side of length `side`. Higher is worse.
fn worst_ratio(areas: &[f64], sum: f64, side: f64) -> f64 {
    if sum <= 0.0 || side <= 0.0 || areas.is_empty() {
        return f64::MAX;
    }
    let mut lo = f64::MAX;
    let mut hi = 0.0f64;
    for &area in areas {
        if area <= 0.0 {
            return f64::MAX;
        }
        lo = lo.min(area);
        hi = hi.max(area);
    }
    let side2 = side * side;
    let sum2 = sum * sum;
    ((side2 * hi) / sum2).max(sum2 / (side2 * lo))
}

/// Lay `weights` inside `bounds`, preserving order. A non-positive weight is an empty
/// rectangle and ends the filled run, so callers put zeros at the end (see [`layout`]).
pub(crate) fn squarify(weights: &[u64], bounds: RectF) -> Vec<RectF> {
    let mut out = vec![RectF::new(bounds.x, bounds.y, 0.0, 0.0); weights.len()];
    let total: f64 = weights.iter().map(|w| *w as f64).sum();
    if total <= 0.0 || bounds.w <= 0.0 || bounds.h <= 0.0 {
        return out;
    }
    let scale = bounds.area() / total;
    let areas: Vec<f64> = weights.iter().map(|w| *w as f64 * scale).collect();
    let filled = areas.iter().position(|a| *a <= 0.0).unwrap_or(areas.len());
    let mut x = bounds.x;
    let mut y = bounds.y;
    let mut w = bounds.w;
    let mut h = bounds.h;
    let mut i = 0;
    while i < filled && w > 0.0 && h > 0.0 {
        let side = w.min(h);
        let mut row_end = i + 1;
        let mut sum = areas[i];
        while row_end < filled {
            let next = sum + areas[row_end];
            let with = worst_ratio(&areas[i..=row_end], next, side);
            let without = worst_ratio(&areas[i..row_end], sum, side);
            if with <= without {
                sum = next;
                row_end += 1;
            } else {
                break;
            }
        }
        let last = row_end == filled;
        if w >= h {
            let col_w = if last { w } else { (sum / h).min(w) };
            let mut cy = y;
            for k in i..row_end {
                let ch = if k + 1 == row_end { (y + h) - cy } else { areas[k] / col_w.max(f64::EPSILON) };
                out[k] = RectF::new(x, cy, col_w.max(0.0), ch.max(0.0));
                cy += ch;
            }
            x += col_w;
            w -= col_w;
        } else {
            let row_h = if last { h } else { (sum / w).min(h) };
            let mut cx = x;
            for k in i..row_end {
                let cw = if k + 1 == row_end { (x + w) - cx } else { areas[k] / row_h.max(f64::EPSILON) };
                out[k] = RectF::new(cx, y, cw.max(0.0), row_h.max(0.0));
                cx += cw;
            }
            y += row_h;
            h -= row_h;
        }
        i = row_end;
    }
    out
}

/// Maximum frames plus leaves for one on-screen folder. Past this, the smallest
/// leftovers in that folder become one small-files block.
pub(crate) const TILE_CAP: usize = 6_000;

/// How many extra directory levels a huge child may open. A child is huge when
/// its file count is greater than the tile budget handed to it. Deeper bytes
/// sit in that child's small-files block until the user zooms in.
pub(crate) const HUGE_DEPTH: u32 = 2;

/// One child of a directory, already ordered largest first by the source.
#[derive(Clone, Debug)]
pub(crate) struct ChildIn {
    pub id: u32,
    pub size: u64,
    pub is_dir: bool,
    /// Files inside this child. Zero for a file. Used only to decide the depth cap.
    pub files: u64,
}

/// Reads just the directories [`layout_tree`] decides to open.
pub(crate) trait DirSource {
    fn size(&self, id: u32) -> u64;
    fn files(&self, id: u32) -> u64;
    /// The largest `limit` children, and the total size of every child left out.
    fn children(&self, id: u32, limit: usize) -> (Vec<ChildIn>, u64);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LeafKind {
    File(u32),
    /// Leftovers that were too small or past the tile cap, inside `parent`.
    Small { parent: u32 },
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Frame {
    pub id: u32,
    pub rect: RectF,
    pub depth: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Leaf {
    pub kind: LeafKind,
    pub rect: RectF,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MapLayout {
    pub frames: Vec<Frame>,
    pub leaves: Vec<Leaf>,
}

pub(crate) struct LayoutOpts {
    pub min_px: f64,
    pub cap: usize,
    pub huge_depth: u32,
}

impl Default for LayoutOpts {
    fn default() -> Self {
        Self { min_px: 2.0, cap: TILE_CAP, huge_depth: HUGE_DEPTH }
    }
}

/// Extension or type-group highlight. Built from the tiles already on screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Highlight {
    Ext(String),
    Group(super::kind::Group),
}

pub(crate) fn toggle_highlight(cur: &mut Option<Highlight>, next: Highlight) {
    if cur.as_ref() == Some(&next) {
        *cur = None;
    } else {
        *cur = Some(next);
    }
}

/// `ext` and `group` are `None` for a small-files block, which never matches a filter.
pub(crate) fn tile_lit(filter: Option<&Highlight>, ext: Option<&str>, group: Option<super::kind::Group>) -> bool {
    match filter {
        None => true,
        Some(Highlight::Ext(want)) => ext == Some(want.as_str()),
        Some(Highlight::Group(g)) => group == Some(*g),
    }
}

/// Nested squarify of `root` inside `bounds`. See the module note for the cap.
pub(crate) fn layout_tree(src: &impl DirSource, root: u32, bounds: RectF, opts: LayoutOpts) -> MapLayout {
    let mut frames = Vec::new();
    let mut leaves = Vec::new();
    if opts.cap == 0 || bounds.w <= 0.0 || bounds.h <= 0.0 {
        return MapLayout { frames, leaves };
    }
    let allow = if src.files(root) > opts.cap as u64 { opts.huge_depth } else { u32::MAX };
    layout_dir(src, root, bounds, opts.cap, allow, opts.min_px.max(0.0), opts.huge_depth.max(1), 0, &mut frames, &mut leaves);
    MapLayout { frames, leaves }
}

fn layout_dir(
    src: &impl DirSource,
    id: u32,
    bounds: RectF,
    budget: usize,
    depth_allow: u32,
    min_px: f64,
    huge_depth: u32,
    depth: u32,
    frames: &mut Vec<Frame>,
    leaves: &mut Vec<Leaf>,
) {
    if budget == 0 || bounds.w <= 0.0 || bounds.h <= 0.0 {
        return;
    }
    frames.push(Frame { id, rect: bounds, depth });
    let budget = budget - 1;
    let size = src.size(id);
    if size == 0 || budget == 0 {
        return;
    }
    if depth_allow == 0 {
        leaves.push(Leaf { kind: LeafKind::Small { parent: id }, rect: bounds, size });
        return;
    }
    let (kids, rest) = src.children(id, budget);
    let mut small = rest;
    let mut keep: Vec<ChildIn> = Vec::new();
    let mut used = 0usize;
    for (i, child) in kids.iter().enumerate() {
        if child.size == 0 {
            continue;
        }
        let share = if size == 0 { 0.0 } else { (child.size as f64 / size as f64) * bounds.area() };
        if too_thin(share, bounds, min_px) {
            small = small.saturating_add(child.size);
            continue;
        }
        let cost = if child.is_dir { 2 } else { 1 };
        let tail = small > 0 || i + 1 < kids.len();
        if used + cost + usize::from(tail) > budget {
            small = small.saturating_add(child.size);
            continue;
        }
        keep.push(child.clone());
        used += cost;
    }
    if keep.is_empty() {
        if small > 0 {
            leaves.push(Leaf { kind: LeafKind::Small { parent: id }, rect: bounds, size: small });
        }
        return;
    }
    let rects = settle_thin(&mut keep, &mut small, bounds, min_px);
    if keep.is_empty() {
        if small > 0 {
            let rect = rects.last().copied().unwrap_or(bounds);
            leaves.push(Leaf { kind: LeafKind::Small { parent: id }, rect, size: small });
        }
        return;
    }
    let small_slot = usize::from(small > 0);
    let base: usize = keep.iter().map(|c| if c.is_dir { 2 } else { 1 }).sum::<usize>() + small_slot;
    let extra = budget.saturating_sub(base);
    let mut extras = vec![0usize; keep.len()];
    let dir_weight: u64 = keep.iter().filter(|c| c.is_dir).map(|c| c.size).sum();
    if extra > 0 && dir_weight > 0 {
        let mut given = 0usize;
        let dirs: Vec<usize> = keep.iter().enumerate().filter(|(_, c)| c.is_dir).map(|(i, _)| i).collect();
        for (n, &i) in dirs.iter().enumerate() {
            let share = if n + 1 == dirs.len() {
                extra - given
            } else {
                ((keep[i].size as u128 * extra as u128) / dir_weight as u128) as usize
            };
            extras[i] = share;
            given += share;
        }
    }
    let next_allow = depth_allow.saturating_sub(1);
    for (i, child) in keep.iter().enumerate() {
        let rect = rects.get(i).copied().unwrap_or(bounds);
        if !child.is_dir {
            leaves.push(Leaf { kind: LeafKind::File(child.id), rect, size: child.size });
            continue;
        }
        let child_budget = 2 + extras[i];
        let allow = if child.files > child_budget as u64 { next_allow.min(huge_depth) } else { next_allow };
        layout_dir(src, child.id, rect, child_budget, allow, min_px, huge_depth, depth + 1, frames, leaves);
    }
    if small > 0 {
        let rect = rects.get(keep.len()).copied().unwrap_or(bounds);
        leaves.push(Leaf { kind: LeafKind::Small { parent: id }, rect, size: small });
    }
}

fn too_thin(share: f64, bounds: RectF, min_px: f64) -> bool {
    if min_px <= 0.0 || share <= 0.0 {
        return share <= 0.0;
    }
    if share < min_px * min_px {
        return true;
    }
    let long = bounds.w.max(bounds.h);
    long > 0.0 && share / long < min_px
}

/// Move children whose placed rectangle is thinner than `min_px` into `small`, then squarify again.
fn settle_thin(keep: &mut Vec<ChildIn>, small: &mut u64, bounds: RectF, min_px: f64) -> Vec<RectF> {
    let mut guard = keep.len() + 2;
    loop {
        let mut weights: Vec<u64> = keep.iter().map(|c| c.size).collect();
        if *small > 0 {
            weights.push(*small);
        }
        let rects = squarify(&weights, bounds);
        if guard == 0 || keep.is_empty() {
            return rects;
        }
        guard -= 1;
        let thin = rects.iter().enumerate().take(keep.len()).find(|(_, r)| r.w < min_px || r.h < min_px).map(|(i, _)| i);
        let Some(i) = thin else {
            return rects;
        };
        if keep.len() == 1 && *small == 0 {
            return rects;
        }
        let removed = keep.remove(i);
        *small = small.saturating_add(removed.size);
        if keep.is_empty() {
            return vec![bounds];
        }
    }
}

/// Squarify positive weights. Items whose square side would be thinner than `min_px`
/// are merged into one Other tile (`index == None`). The list of names stays outside
/// this function, so merged items are still listed one by one.
pub(crate) fn layout(weights: &[u64], bounds: RectF, min_px: f64) -> Vec<Tile> {
    if bounds.w <= 0.0 || bounds.h <= 0.0 {
        return Vec::new();
    }
    let total: u64 = weights.iter().copied().sum();
    if total == 0 {
        return Vec::new();
    }
    let area = bounds.area();
    let mut keep: Vec<usize> = Vec::new();
    let mut other: u64 = 0;
    for (i, &weight) in weights.iter().enumerate() {
        if weight == 0 {
            continue;
        }
        let share = (weight as f64 / total as f64) * area;
        if share.sqrt() < min_px {
            other += weight;
        } else {
            keep.push(i);
        }
    }
    if keep.is_empty() {
        return if other > 0 { vec![Tile { index: None, rect: bounds }] } else { Vec::new() };
    }
    keep.sort_by(|&a, &b| weights[b].cmp(&weights[a]).then(a.cmp(&b)));
    let mut sized: Vec<u64> = keep.iter().map(|&i| weights[i]).collect();
    if other > 0 {
        sized.push(other);
    }
    let rects = squarify(&sized, bounds);
    let mut tiles = Vec::with_capacity(rects.len());
    for (k, rect) in rects.into_iter().enumerate() {
        if other > 0 && k + 1 == sized.len() {
            tiles.push(Tile { index: None, rect });
        } else if k < keep.len() {
            tiles.push(Tile { index: Some(keep[k]), rect });
        }
    }
    tiles
}

#[cfg(test)]
mod tests {
    use super::*;

    fn overlap(a: RectF, b: RectF) -> f64 {
        let w = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
        let h = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
        if w > 0.0 && h > 0.0 { w * h } else { 0.0 }
    }

    fn assert_tiled(weights: &[u64], bounds: RectF) {
        let rects = squarify(weights, bounds);
        assert_eq!(rects.len(), weights.len());
        let total: u64 = weights.iter().copied().sum();
        assert!(total > 0);
        let mut sum = 0.0;
        for (i, (rect, &weight)) in rects.iter().zip(weights).enumerate() {
            if weight == 0 {
                assert!(rect.area() < 0.01, "zero weight {i} still has area");
                continue;
            }
            let want = bounds.area() * (weight as f64 / total as f64);
            let slack = want * 0.002 + 0.05;
            assert!((rect.area() - want).abs() <= slack, "item {i}: area {} want {want}", rect.area());
            assert!(rect.x >= bounds.x - 0.05 && rect.y >= bounds.y - 0.05);
            assert!(rect.x + rect.w <= bounds.x + bounds.w + 0.05);
            assert!(rect.y + rect.h <= bounds.y + bounds.h + 0.05);
            sum += rect.area();
        }
        assert!((sum - bounds.area()).abs() <= bounds.area() * 0.002 + 0.05);
        for a in 0..rects.len() {
            if weights[a] == 0 {
                continue;
            }
            for b in a + 1..rects.len() {
                if weights[b] == 0 {
                    continue;
                }
                assert!(overlap(rects[a], rects[b]) <= 0.5, "overlap {a}/{b}");
            }
        }
    }

    #[test]
    fn areas_stay_inside_and_do_not_overlap() {
        assert_tiled(&[6, 6, 4, 3, 2, 2, 1], RectF::new(0.0, 0.0, 600.0, 400.0));
        assert_tiled(&[100, 50, 25, 12, 6, 3, 1, 1, 1], RectF::new(10.0, 20.0, 300.0, 700.0));
        assert_tiled(&[1], RectF::new(0.0, 0.0, 50.0, 80.0));
        let many: Vec<u64> = (1..=200).rev().collect();
        assert_tiled(&many, RectF::new(0.0, 0.0, 800.0, 500.0));
    }

    #[test]
    fn empty_zero_and_single() {
        assert!(squarify(&[], RectF::new(0.0, 0.0, 10.0, 10.0)).is_empty());
        assert!(layout(&[], RectF::new(0.0, 0.0, 10.0, 10.0), 2.0).is_empty());
        assert!(layout(&[0, 0], RectF::new(0.0, 0.0, 10.0, 10.0), 2.0).is_empty());
        let one = layout(&[40], RectF::new(0.0, 0.0, 100.0, 50.0), 2.0);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].index, Some(0));
        assert!((one[0].rect.area() - 5000.0).abs() < 1.0);
        let mixed = squarify(&[10, 5, 0, 0], RectF::new(0.0, 0.0, 100.0, 100.0));
        assert!(mixed[2].area() < 0.01 && mixed[3].area() < 0.01);
        assert!((mixed[0].area() + mixed[1].area() - 10000.0).abs() < 1.0);
        assert!(squarify(&[1, 2], RectF::new(0.0, 0.0, 0.0, 10.0)).iter().all(|r| r.area() == 0.0));
    }

    #[test]
    fn tiny_children_merge_into_other() {
        let tiny = vec![1u64; 10_000];
        let tiles = layout(&tiny, RectF::new(0.0, 0.0, 100.0, 100.0), 4.0);
        assert_eq!(tiles.len(), 1);
        assert_eq!(tiles[0].index, None);
        assert!((tiles[0].rect.area() - 10_000.0).abs() < 1.0);

        let mut mixed = vec![10_000u64];
        mixed.extend(std::iter::repeat(1).take(1_000));
        let tiles = layout(&mixed, RectF::new(0.0, 0.0, 200.0, 200.0), 4.0);
        assert!(tiles.iter().any(|t| t.index == Some(0)));
        assert!(tiles.iter().any(|t| t.index.is_none()));
        assert!(tiles.iter().all(|t| t.index != Some(1)));
        let area: f64 = tiles.iter().map(|t| t.rect.area()).sum();
        assert!((area - 40_000.0).abs() < 2.0);
    }

    struct Mem {
        nodes: Vec<MemNode>,
        calls: std::cell::RefCell<Vec<u32>>,
    }

    struct MemNode {
        size: u64,
        files: u64,
        kids: Vec<ChildIn>,
    }

    impl DirSource for Mem {
        fn size(&self, id: u32) -> u64 {
            self.nodes.get(id as usize).map(|n| n.size).unwrap_or(0)
        }
        fn files(&self, id: u32) -> u64 {
            self.nodes.get(id as usize).map(|n| n.files).unwrap_or(0)
        }
        fn children(&self, id: u32, limit: usize) -> (Vec<ChildIn>, u64) {
            self.calls.borrow_mut().push(id);
            let kids = self.nodes.get(id as usize).map(|n| n.kids.as_slice()).unwrap_or(&[]);
            if limit == 0 || kids.is_empty() {
                return (Vec::new(), kids.iter().map(|k| k.size).sum());
            }
            if kids.len() <= limit {
                return (kids.to_vec(), 0);
            }
            let rest = kids[limit..].iter().map(|k| k.size).sum();
            (kids[..limit].to_vec(), rest)
        }
    }

    fn file(id: u32, size: u64) -> ChildIn {
        ChildIn { id, size, is_dir: false, files: 0 }
    }

    fn dir_child(id: u32, size: u64, files: u64) -> ChildIn {
        ChildIn { id, size, is_dir: true, files }
    }

    fn mem(nodes: Vec<MemNode>) -> Mem {
        Mem { nodes, calls: std::cell::RefCell::new(Vec::new()) }
    }

    fn opts(cap: usize) -> LayoutOpts {
        LayoutOpts { min_px: 2.0, cap, huge_depth: HUGE_DEPTH }
    }

    fn contains(outer: RectF, inner: RectF) -> bool {
        inner.x >= outer.x - 0.51
            && inner.y >= outer.y - 0.51
            && inner.x + inner.w <= outer.x + outer.w + 0.51
            && inner.y + inner.h <= outer.y + outer.h + 0.51
    }

    #[test]
    fn nested_files_keep_their_share_of_the_parent() {
        // A[file 8, B[file 3, file 1], file 4]
        let src = mem(vec![
            MemNode { size: 16, files: 3, kids: vec![file(1, 8), dir_child(2, 4, 2), file(5, 4)] },
            MemNode { size: 8, files: 0, kids: Vec::new() },
            MemNode { size: 4, files: 2, kids: vec![file(3, 3), file(4, 1)] },
            MemNode { size: 3, files: 0, kids: Vec::new() },
            MemNode { size: 1, files: 0, kids: Vec::new() },
            MemNode { size: 4, files: 0, kids: Vec::new() },
        ]);
        let bounds = RectF::new(0.0, 0.0, 400.0, 400.0);
        let map = layout_tree(&src, 0, bounds, opts(200));
        let leaf = |id: u32| map.leaves.iter().find(|l| l.kind == LeafKind::File(id)).unwrap().rect;
        let frame = |id: u32| map.frames.iter().find(|f| f.id == id).unwrap().rect;
        let total = bounds.area();
        for (id, weight) in [(1, 8.0), (3, 3.0), (4, 1.0), (5, 4.0)] {
            let want = total * weight / 16.0;
            let got = leaf(id).area();
            assert!((got - want).abs() <= want * 0.02 + 1.0, "file {id} area {got} want {want}");
            assert!(contains(bounds, leaf(id)), "file {id} outside the root");
        }
        assert!(contains(frame(0), frame(2)));
        assert!(contains(frame(2), leaf(3)) && contains(frame(2), leaf(4)));
        assert!((frame(2).area() - total * 4.0 / 16.0).abs() <= total * 0.02);
        let leaves: Vec<RectF> = map.leaves.iter().map(|l| l.rect).collect();
        for a in 0..leaves.len() {
            for b in a + 1..leaves.len() {
                assert!(overlap(leaves[a], leaves[b]) <= 1.0, "overlap {a}/{b}");
            }
        }
        assert!(map.frames.iter().any(|f| f.id == 2));
        assert_eq!(map.leaves.iter().filter(|l| matches!(l.kind, LeafKind::File(_))).count(), 4);
    }

    #[test]
    fn tiny_weights_collapse_to_one_small_files_tile() {
        let kids: Vec<ChildIn> = (1..4001).map(|id| file(id, 1)).collect();
        let src = mem(vec![MemNode { size: 4000, files: 4000, kids }]);
        let bounds = RectF::new(0.0, 0.0, 50.0, 40.0);
        let map = layout_tree(&src, 0, bounds, opts(TILE_CAP));
        assert_eq!(map.leaves.len(), 1);
        assert_eq!(map.leaves[0].kind, LeafKind::Small { parent: 0 });
        assert!((map.leaves[0].rect.area() - bounds.area()).abs() < 1.0);
        assert!(contains(bounds, map.leaves[0].rect));
    }

    #[test]
    fn tile_cap_is_honoured() {
        let kids: Vec<ChildIn> = (1..101).map(|id| file(id, 1_000)).collect();
        let src = mem(vec![MemNode { size: 100_000, files: 100, kids }]);
        let map = layout_tree(&src, 0, RectF::new(0.0, 0.0, 800.0, 600.0), opts(10));
        assert!(map.frames.len() + map.leaves.len() <= 10, "frames {} leaves {}", map.frames.len(), map.leaves.len());
        assert!(map.leaves.iter().any(|l| matches!(l.kind, LeafKind::Small { .. })));
        assert!(map.leaves.len() >= 2);
    }

    #[test]
    fn huge_child_stops_after_the_depth_cap() {
        let src = mem(vec![
            MemNode { size: 10, files: 1_000_000, kids: vec![dir_child(1, 10, 10)] },
            MemNode { size: 10, files: 10, kids: vec![dir_child(2, 10, 10)] },
            MemNode { size: 10, files: 10, kids: vec![dir_child(3, 10, 10)] },
            MemNode { size: 10, files: 10, kids: vec![file(4, 10)] },
            MemNode { size: 10, files: 0, kids: Vec::new() },
        ]);
        let map = layout_tree(&src, 0, RectF::new(0.0, 0.0, 300.0, 300.0), opts(100));
        let calls = src.calls.borrow().clone();
        assert!(calls.contains(&0) && calls.contains(&1));
        assert!(!calls.contains(&2), "depth cap must not list the grandchild {calls:?}");
        assert!(!map.leaves.iter().any(|l| l.kind == LeafKind::File(4)));
        assert!(map.leaves.iter().any(|l| matches!(l.kind, LeafKind::Small { .. })));

        let open = mem(vec![
            MemNode { size: 10, files: 1, kids: vec![dir_child(1, 10, 1)] },
            MemNode { size: 10, files: 1, kids: vec![dir_child(2, 10, 1)] },
            MemNode { size: 10, files: 1, kids: vec![dir_child(3, 10, 1)] },
            MemNode { size: 10, files: 1, kids: vec![file(4, 10)] },
            MemNode { size: 10, files: 0, kids: Vec::new() },
        ]);
        let deep = layout_tree(&open, 0, RectF::new(0.0, 0.0, 300.0, 300.0), opts(100));
        assert!(deep.leaves.iter().any(|l| l.kind == LeafKind::File(4)));
        assert!(contains(deep.frames.iter().find(|f| f.id == 0).unwrap().rect, deep.leaves.iter().find(|l| l.kind == LeafKind::File(4)).unwrap().rect));
    }

    #[test]
    fn highlight_uses_the_visible_tiles_only() {
        use super::super::kind::Group;
        let rs = Some(Highlight::Ext("rs".into()));
        assert!(tile_lit(rs.as_ref(), Some("rs"), Some(Group::Code)));
        assert!(!tile_lit(rs.as_ref(), Some("txt"), Some(Group::Document)));
        assert!(!tile_lit(rs.as_ref(), None, None));
        let group = Some(Highlight::Group(Group::Code));
        assert!(tile_lit(group.as_ref(), Some("rs"), Some(Group::Code)));
        assert!(!tile_lit(group.as_ref(), Some("txt"), Some(Group::Document)));
        assert!(tile_lit(None, Some("txt"), Some(Group::Document)));
        let mut cur = None;
        toggle_highlight(&mut cur, Highlight::Ext("rs".into()));
        assert_eq!(cur, Some(Highlight::Ext("rs".into())));
        toggle_highlight(&mut cur, Highlight::Ext("rs".into()));
        assert_eq!(cur, None);
        toggle_highlight(&mut cur, Highlight::Ext("rs".into()));
        toggle_highlight(&mut cur, Highlight::Group(Group::Image));
        assert_eq!(cur, Some(Highlight::Group(Group::Image)));
    }
}
