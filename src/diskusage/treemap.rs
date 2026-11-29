//! Squarified treemap (Bruls, Huizing, van Wijk) drawn as a flat cell arena.
//!
//! [`layout`] is the one-level helper the tests still use for a weight list.
//! The window calls [`layout_mosaic`]: every directory under the folder on
//! screen is opened, and a file whose rectangle is at least 1×1 px becomes a
//! leaf. A child that would be under 1 px on either side is not a leaf. Its
//! bytes join the parent remainder, which is painted with the dominant
//! extension of those bytes. Nothing in that path is a flat gray block.
//!
//! Coordinates in the arena are pixels, origin at the top-left of the map.

use super::kind::Group;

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

/// Extension or type-group highlight. Built from the cells already on screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Highlight {
    Ext(String),
    Group(Group),
}

pub(crate) fn toggle_highlight(cur: &mut Option<Highlight>, next: Highlight) {
    if cur.as_ref() == Some(&next) {
        *cur = None;
    } else {
        *cur = Some(next);
    }
}

/// `ext` and `group` describe one visible cell. A cell with neither does not match a filter.
pub(crate) fn tile_lit(filter: Option<&Highlight>, ext: Option<&str>, group: Option<Group>) -> bool {
    match filter {
        None => true,
        Some(Highlight::Ext(want)) => ext == Some(want.as_str()),
        Some(Highlight::Group(g)) => group == Some(*g),
    }
}

/// File leaf. Painted with its extension colour.
pub(crate) const KIND_FILE: u8 = 1;
/// Sub-pixel bytes of a folder, painted with the dominant extension among them.
pub(crate) const KIND_REST: u8 = 2;
/// Folder outline. Not a fill.
pub(crate) const KIND_FRAME: u8 = 3;

/// One rectangle in the layout arena. `x`/`y` are pixels from the map origin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cell {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub node: u32,
    pub ext: u32,
    pub size: u64,
    pub depth: u16,
    pub kind: u8,
    pub group: u8,
}

impl Cell {
    pub(crate) fn area(self) -> i64 {
        (self.w as i64) * (self.h as i64)
    }

    fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }

    fn on_border(self, x: i32, y: i32) -> bool {
        if !self.contains(x, y) || self.w < 1 || self.h < 1 {
            return false;
        }
        x == self.x || y == self.y || x + 1 == self.x + self.w || y + 1 == self.y + self.h
    }
}

/// Flat result of one view. `ext_names` / `ext_color` are filled by the painter
/// when it knows the scan's extension table. Layout itself only writes `cells`.
#[derive(Clone, Debug)]
pub(crate) struct Mosaic {
    pub cells: Vec<Cell>,
    pub ext_names: Vec<String>,
    pub ext_color: Vec<u32>,
}

impl Mosaic {
    pub(crate) fn leaves(&self) -> impl Iterator<Item = &Cell> {
        self.cells.iter().filter(|c| c.kind != KIND_FRAME)
    }

    pub(crate) fn leaf_count(&self) -> usize {
        self.leaves().count()
    }
}

/// Pixel bounds of a node already on the map: the folder frame if we drew one,
/// otherwise the union of that node's cells.
pub(crate) fn bounds_of(cells: &[Cell], id: u32) -> Option<(i32, i32, i32, i32)> {
    if let Some(c) = cells.iter().find(|c| c.node == id && c.kind == KIND_FRAME) {
        return Some((c.x, c.y, c.w, c.h));
    }
    let mut acc: Option<(i32, i32, i32, i32)> = None;
    for c in cells.iter().filter(|c| c.node == id) {
        acc = Some(match acc {
            None => (c.x, c.y, c.w, c.h),
            Some((x, y, w, h)) => {
                let l = x.min(c.x);
                let t = y.min(c.y);
                let r = (x + w).max(c.x + c.w);
                let b = (y + h).max(c.y + c.h);
                (l, t, r - l, b - t)
            }
        });
    }
    acc
}

/// What [`layout_mosaic`] needs from the scan tree. It never clones that tree.
pub(crate) trait MosaicSrc {
    fn info(&self, id: u32) -> NodeInfo;
    fn child_at(&self, id: u32, index: u32) -> u32;
    /// Rolled-up extension sizes for a directory that is not opened.
    fn ext_hist(&self, id: u32) -> &[(u32, u64)];
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct NodeInfo {
    pub size: u64,
    pub is_dir: bool,
    pub ext: u32,
    pub group: u8,
    pub nchild: u32,
}

impl NodeInfo {
    #[cfg(test)]
    fn empty() -> Self {
        Self { size: 0, is_dir: false, ext: 0, group: Group::Other as u8, nchild: 0 }
    }
}

#[derive(Clone, Copy)]
struct Px {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

#[derive(Clone, Copy)]
struct Item {
    id: u32,
    size: u64,
    is_dir: bool,
    ext: u32,
    group: u8,
}

/// Nested squarify of `root` into a `width`×`height` pixel map.
/// `stop` aborts the walk; the caller discards the partial arena.
pub(crate) fn layout_mosaic(src: &impl MosaicSrc, root: u32, width: i32, height: i32, stop: &dyn Fn() -> bool) -> Option<Mosaic> {
    if stop() {
        return None;
    }
    let mut lay = Lay { cells: Vec::new(), hist: Vec::new() };
    if width < 1 || height < 1 {
        return Some(Mosaic { cells: Vec::new(), ext_names: Vec::new(), ext_color: Vec::new() });
    }
    let bounds = Px { x: 0, y: 0, w: width, h: height };
    if !lay.layout_dir(src, root, bounds, 0, stop) {
        return None;
    }
    Some(Mosaic { cells: lay.cells, ext_names: Vec::new(), ext_color: Vec::new() })
}

struct Lay {
    cells: Vec<Cell>,
    hist: Vec<(u32, u64)>,
}

impl Lay {
    fn layout_dir(&mut self, src: &impl MosaicSrc, id: u32, bounds: Px, depth: u16, stop: &dyn Fn() -> bool) -> bool {
        if stop() {
            return false;
        }
        if bounds.w < 1 || bounds.h < 1 {
            return true;
        }
        let info = src.info(id);
        self.cells.push(Cell {
            x: bounds.x,
            y: bounds.y,
            w: bounds.w,
            h: bounds.h,
            node: id,
            ext: 0,
            size: info.size,
            depth,
            kind: KIND_FRAME,
            group: Group::Folder as u8,
        });
        if info.size == 0 || !info.is_dir {
            if info.size > 0 && !info.is_dir {
                self.cells.push(file_cell(bounds, id, info.ext, info.group, info.size, depth));
            }
            return true;
        }
        self.hist.clear();
        let mut rest: u64 = 0;
        let mut big: Vec<Item> = Vec::new();
        let area = (bounds.w as u128) * (bounds.h as u128);
        let total = info.size as u128;
        for i in 0..info.nchild {
            if i % 4096 == 0 && stop() {
                return false;
            }
            let cid = src.child_at(id, i);
            let child = src.info(cid);
            if child.size == 0 {
                continue;
            }
            let share = (child.size as u128).saturating_mul(area);
            let visible = total > 0 && share >= total && bounds.w >= 1 && bounds.h >= 1;
            let item = Item { id: cid, size: child.size, is_dir: child.is_dir, ext: child.ext, group: child.group };
            if visible {
                big.push(item);
            } else {
                absorb(src, item, &mut rest, &mut self.hist);
            }
        }
        if big.is_empty() {
            if rest > 0 {
                self.push_rest(bounds, id, rest, depth);
            }
            return true;
        }
        big.sort_by(|a, b| b.size.cmp(&a.size).then(a.id.cmp(&b.id)));
        let rects = settle(src, &mut big, &mut rest, &mut self.hist, bounds);
        if big.is_empty() {
            if rest > 0 {
                self.push_rest(bounds, id, rest, depth);
            }
            return true;
        }
        let dom = dominant(&self.hist);
        let rem = if rest > 0 { rects.get(big.len()).copied() } else { None };
        let planned: Vec<(Item, Px)> = big.iter().copied().zip(rects.into_iter()).take(big.len()).collect();
        let next = depth.saturating_add(1);
        for (item, rect) in planned {
            if rect.w < 1 || rect.h < 1 {
                continue;
            }
            if item.is_dir {
                if !self.layout_dir(src, item.id, rect, next, stop) {
                    return false;
                }
            } else {
                self.cells.push(file_cell(rect, item.id, item.ext, item.group, item.size, next));
            }
        }
        if rest > 0 {
            if let Some(rect) = rem {
                if rect.w >= 1 && rect.h >= 1 {
                    self.cells.push(Cell {
                        x: rect.x,
                        y: rect.y,
                        w: rect.w,
                        h: rect.h,
                        node: id,
                        ext: dom,
                        size: rest,
                        depth,
                        kind: KIND_REST,
                        group: group_of_hist(&self.hist, dom),
                    });
                }
            }
        }
        true
    }

    fn push_rest(&mut self, bounds: Px, id: u32, rest: u64, depth: u16) {
        let dom = dominant(&self.hist);
        self.cells.push(Cell {
            x: bounds.x,
            y: bounds.y,
            w: bounds.w,
            h: bounds.h,
            node: id,
            ext: dom,
            size: rest,
            depth,
            kind: KIND_REST,
            group: group_of_hist(&self.hist, dom),
        });
    }
}

fn file_cell(rect: Px, id: u32, ext: u32, group: u8, size: u64, depth: u16) -> Cell {
    Cell { x: rect.x, y: rect.y, w: rect.w, h: rect.h, node: id, ext, size, depth, kind: KIND_FILE, group }
}

fn group_of_hist(hist: &[(u32, u64)], dom: u32) -> u8 {
    // The group byte is filled by the caller when it knows the extension name.
    // Layout stores the dominant id; the window overwrites `group` only if it
    // was left at Other and a name is available. Tests that care about the
    // extension id read `ext`. A non-zero placeholder keeps group filters from
    // treating a remainder as a folder swatch.
    let _ = (hist, dom);
    Group::Other as u8
}

fn absorb(src: &impl MosaicSrc, item: Item, rest: &mut u64, hist: &mut Vec<(u32, u64)>) {
    *rest = rest.saturating_add(item.size);
    if !item.is_dir {
        hist_add(hist, item.ext, item.size);
        return;
    }
    let slots = src.ext_hist(item.id);
    if slots.is_empty() {
        hist_add(hist, 0, item.size);
        return;
    }
    for &(ext, size) in slots {
        hist_add(hist, ext, size);
    }
}

fn hist_add(hist: &mut Vec<(u32, u64)>, ext: u32, size: u64) {
    if size == 0 {
        return;
    }
    if let Some(slot) = hist.iter_mut().find(|s| s.0 == ext) {
        slot.1 = slot.1.saturating_add(size);
        return;
    }
    if hist.len() < 64 {
        hist.push((ext, size));
        return;
    }
    if let Some((i, _)) = hist.iter().enumerate().min_by_key(|(_, (_, n))| *n) {
        if hist[i].1 < size {
            hist[i] = (ext, size);
        }
    }
}

fn dominant(hist: &[(u32, u64)]) -> u32 {
    hist.iter().max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(&a.0))).map(|s| s.0).unwrap_or(0)
}

/// Move children whose placed rectangle is under 1 px into `rest`, then squarify again.
/// Every thin child in a round is absorbed together so a crowded row does not re-lay once per file.
fn settle(src: &impl MosaicSrc, big: &mut Vec<Item>, rest: &mut u64, hist: &mut Vec<(u32, u64)>, bounds: Px) -> Vec<Px> {
    let mut guard = 8;
    loop {
        let mut weights: Vec<u64> = big.iter().map(|c| c.size).collect();
        if *rest > 0 {
            weights.push(*rest);
        }
        let rects = squarify_px(&weights, bounds);
        if guard == 0 || big.is_empty() {
            return rects;
        }
        guard -= 1;
        let thin: Vec<usize> = rects.iter().enumerate().take(big.len()).filter(|(_, r)| r.w < 1 || r.h < 1).map(|(i, _)| i).collect();
        if thin.is_empty() {
            return rects;
        }
        if big.len() == 1 && *rest == 0 && bounds.w >= 1 && bounds.h >= 1 {
            return vec![bounds];
        }
        for i in thin.into_iter().rev() {
            let removed = big.remove(i);
            absorb(src, removed, rest, hist);
        }
        if big.is_empty() {
            return vec![bounds];
        }
    }
}

fn squarify_px(weights: &[u64], bounds: Px) -> Vec<Px> {
    let n = weights.len();
    let mut out = vec![Px { x: bounds.x, y: bounds.y, w: 0, h: 0 }; n];
    if n == 0 || bounds.w <= 0 || bounds.h <= 0 {
        return out;
    }
    let pix = (bounds.w as u128) * (bounds.h as u128);
    let areas = pixel_areas(weights, pix);
    let mut x = bounds.x;
    let mut y = bounds.y;
    let mut w = bounds.w;
    let mut h = bounds.h;
    let mut i = 0;
    while i < n && w > 0 && h > 0 {
        if areas[i] == 0 {
            i += 1;
            continue;
        }
        let side = w.min(h) as f64;
        let mut row_end = i + 1;
        let mut sum = areas[i] as f64;
        while row_end < n && areas[row_end] > 0 {
            let next = sum + areas[row_end] as f64;
            let with = worst_px(&areas[i..=row_end], next, side);
            let without = worst_px(&areas[i..row_end], sum, side);
            if with <= without {
                sum = next;
                row_end += 1;
            } else {
                break;
            }
        }
        let last = (row_end..n).all(|k| areas[k] == 0);
        if w >= h {
            let col_w = if last || w <= 1 {
                w
            } else {
                let cw = (sum / (h as f64)).round() as i32;
                cw.clamp(1, w - 1)
            };
            place_col(&mut out, &areas, i, row_end, x, y, col_w, h);
            x += col_w;
            w -= col_w;
        } else {
            let row_h = if last || h <= 1 {
                h
            } else {
                let rh = (sum / (w as f64)).round() as i32;
                rh.clamp(1, h - 1)
            };
            place_row(&mut out, &areas, i, row_end, x, y, w, row_h);
            y += row_h;
            h -= row_h;
        }
        i = row_end;
    }
    out
}

fn worst_px(areas: &[u64], sum: f64, side: f64) -> f64 {
    if sum <= 0.0 || side <= 0.0 || areas.is_empty() {
        return f64::MAX;
    }
    let mut lo = f64::MAX;
    let mut hi = 0.0f64;
    for &area in areas {
        if area == 0 {
            return f64::MAX;
        }
        let area = area as f64;
        lo = lo.min(area);
        hi = hi.max(area);
    }
    let side2 = side * side;
    let sum2 = sum * sum;
    ((side2 * hi) / sum2).max(sum2 / (side2 * lo))
}

fn pixel_areas(weights: &[u64], pix: u128) -> Vec<u64> {
    let n = weights.len();
    let mut areas = vec![0u64; n];
    let total: u128 = weights.iter().map(|&w| w as u128).sum();
    if total == 0 || pix == 0 {
        return areas;
    }
    let mut rem = Vec::new();
    let mut used = 0u128;
    for (i, &w) in weights.iter().enumerate() {
        if w == 0 {
            continue;
        }
        let prod = (w as u128) * pix;
        let base = prod / total;
        areas[i] = base as u64;
        used += base;
        rem.push((prod % total, i));
    }
    rem.sort_unstable_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut left = pix.saturating_sub(used);
    let mut k = 0;
    while left > 0 && !rem.is_empty() && k < rem.len().saturating_mul(8) {
        let i = rem[k % rem.len()].1;
        areas[i] = areas[i].saturating_add(1);
        left -= 1;
        k += 1;
    }
    areas
}

fn place_col(out: &mut [Px], areas: &[u64], i: usize, end: usize, x: i32, y: i32, col_w: i32, h: i32) {
    let mut cy = y;
    let mut left_h = h;
    let mut left_a: u64 = areas[i..end].iter().sum();
    for k in i..end {
        let ch = if k + 1 == end || left_a == 0 {
            left_h
        } else {
            let raw = ((areas[k] as f64 / left_a as f64) * left_h as f64).round() as i32;
            let remain_items = (end - k - 1) as i32;
            raw.clamp(0, (left_h - remain_items).max(0))
        };
        out[k] = Px { x, y: cy, w: col_w.max(0), h: ch.max(0) };
        cy += ch;
        left_h -= ch;
        left_a = left_a.saturating_sub(areas[k]);
    }
}

fn place_row(out: &mut [Px], areas: &[u64], i: usize, end: usize, x: i32, y: i32, w: i32, row_h: i32) {
    let mut cx = x;
    let mut left_w = w;
    let mut left_a: u64 = areas[i..end].iter().sum();
    for k in i..end {
        let cw = if k + 1 == end || left_a == 0 {
            left_w
        } else {
            let raw = ((areas[k] as f64 / left_a as f64) * left_w as f64).round() as i32;
            let remain_items = (end - k - 1) as i32;
            raw.clamp(0, (left_w - remain_items).max(0))
        };
        out[k] = Px { x: cx, y, w: cw.max(0), h: row_h.max(0) };
        cx += cw;
        left_w -= cw;
        left_a = left_a.saturating_sub(areas[k]);
    }
}

/// Deepest folder border wins. Otherwise the deepest file or remainder.
/// A remainder is the parent folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MapHit {
    pub node: u32,
    pub size: u64,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub folder: bool,
    pub ext: u32,
    pub kind: u8,
}

pub(crate) fn hit_map(cells: &[Cell], x: i32, y: i32) -> Option<MapHit> {
    let mut border: Option<&Cell> = None;
    for cell in cells {
        if cell.kind != KIND_FRAME || !cell.on_border(x, y) {
            continue;
        }
        if border.map(|b| cell.depth >= b.depth).unwrap_or(true) {
            border = Some(cell);
        }
    }
    if let Some(cell) = border {
        // A 1 px folder is the leaf itself. Prefer the leaf when the frame is that small,
        // so a coloured pixel stays selectable as a file.
        if cell.w > 2 && cell.h > 2 {
            return Some(hit_of(cell, true));
        }
    }
    let mut leaf: Option<&Cell> = None;
    for cell in cells {
        if cell.kind == KIND_FRAME || !cell.contains(x, y) {
            continue;
        }
        if leaf.map(|l| cell.depth >= l.depth).unwrap_or(true) {
            leaf = Some(cell);
        }
    }
    leaf.map(|cell| hit_of(cell, cell.kind == KIND_REST))
}

fn hit_of(cell: &Cell, folder: bool) -> MapHit {
    MapHit { node: cell.node, size: cell.size, x: cell.x, y: cell.y, w: cell.w, h: cell.h, folder, ext: cell.ext, kind: cell.kind }
}

/// Paint leaves into a top-down 32-bit buffer (`0xAARRGGBB` is not used: pixels are BGRA).
/// `color_of` returns `0xRRGGBB` for a leaf. Frames are a 1 px darker edge, not a fill.
pub(crate) fn paint_cells(buf: &mut [u32], stride: i32, width: i32, height: i32, cells: &[Cell], mut color_of: impl FnMut(&Cell) -> u32) {
    if stride <= 0 || width <= 0 || height <= 0 {
        return;
    }
    let stride = stride as usize;
    let need = stride.saturating_mul(height as usize);
    if buf.len() < need {
        return;
    }
    for cell in cells {
        if cell.kind == KIND_FRAME || cell.w < 1 || cell.h < 1 {
            continue;
        }
        let rgb = color_of(cell);
        let px = rgb_to_bgra(rgb);
        fill_rect(buf, stride, width, height, cell, px);
        if cell.w >= 4 && cell.h >= 4 {
            let hi = rgb_to_bgra(crate::blend(rgb, 0xFFFFFF, 0.42));
            let lo = rgb_to_bgra(crate::blend(rgb, 0x000000, 0.38));
            fill_rect(buf, stride, width, height, &Cell { h: 1, ..*cell }, hi);
            fill_rect(buf, stride, width, height, &Cell { w: 1, ..*cell }, hi);
            fill_rect(buf, stride, width, height, &Cell { y: cell.y + cell.h - 1, h: 1, ..*cell }, lo);
            fill_rect(buf, stride, width, height, &Cell { x: cell.x + cell.w - 1, w: 1, ..*cell }, lo);
        }
    }
    for cell in cells {
        if cell.kind != KIND_FRAME || cell.w < 2 || cell.h < 2 {
            continue;
        }
        darken_border(buf, stride, width, height, cell);
    }
}

pub(crate) fn rgb_to_bgra(rgb: u32) -> u32 {
    let r = (rgb >> 16) & 0xFF;
    let g = (rgb >> 8) & 0xFF;
    let b = rgb & 0xFF;
    b | (g << 8) | (r << 16) | (0xFF << 24)
}

pub(crate) fn bgra_to_rgb(px: u32) -> u32 {
    let b = px & 0xFF;
    let g = (px >> 8) & 0xFF;
    let r = (px >> 16) & 0xFF;
    (r << 16) | (g << 8) | b
}

fn fill_rect(buf: &mut [u32], stride: usize, width: i32, height: i32, cell: &Cell, px: u32) {
    let x0 = cell.x.max(0);
    let y0 = cell.y.max(0);
    let x1 = (cell.x + cell.w).min(width).max(x0);
    let y1 = (cell.y + cell.h).min(height).max(y0);
    for y in y0..y1 {
        let start = y as usize * stride + x0 as usize;
        let end = y as usize * stride + x1 as usize;
        if end <= buf.len() {
            buf[start..end].fill(px);
        }
    }
}

fn darken_border(buf: &mut [u32], stride: usize, width: i32, height: i32, cell: &Cell) {
    let x0 = cell.x.max(0);
    let y0 = cell.y.max(0);
    let x1 = (cell.x + cell.w).min(width);
    let y1 = (cell.y + cell.h).min(height);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let darken = |buf: &mut [u32], idx: usize| {
        if idx < buf.len() {
            let rgb = bgra_to_rgb(buf[idx]);
            buf[idx] = rgb_to_bgra(crate::blend(rgb, 0x000000, 0.45));
        }
    };
    for x in x0..x1 {
        darken(buf, y0 as usize * stride + x as usize);
        darken(buf, (y1 - 1) as usize * stride + x as usize);
    }
    for y in y0..y1 {
        darken(buf, y as usize * stride + x0 as usize);
        darken(buf, y as usize * stride + (x1 - 1) as usize);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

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
    fn squarify_px_survives_a_one_pixel_side() {
        let tall = squarify_px(&[8, 4, 2, 1], Px { x: 0, y: 0, w: 1, h: 40 });
        assert_eq!(tall.len(), 4);
        assert!(tall.iter().all(|r| r.w <= 1 && r.x == 0));
        let wide = squarify_px(&[8, 4, 2, 1], Px { x: 3, y: 5, w: 40, h: 1 });
        assert_eq!(wide.len(), 4);
        assert!(wide.iter().all(|r| r.h <= 1 && r.y == 5));
        let tiny = squarify_px(&[3, 1], Px { x: 0, y: 0, w: 1, h: 1 });
        assert_eq!(tiny.len(), 2);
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
        walked: RefCell<Vec<u32>>,
    }

    struct MemNode {
        size: u64,
        is_dir: bool,
        ext: u32,
        group: u8,
        kids: Vec<u32>,
        hist: Vec<(u32, u64)>,
    }

    impl MosaicSrc for Mem {
        fn info(&self, id: u32) -> NodeInfo {
            let Some(n) = self.nodes.get(id as usize) else {
                return NodeInfo::empty();
            };
            NodeInfo { size: n.size, is_dir: n.is_dir, ext: n.ext, group: n.group, nchild: n.kids.len() as u32 }
        }
        fn child_at(&self, id: u32, index: u32) -> u32 {
            self.walked.borrow_mut().push(id);
            self.nodes[id as usize].kids[index as usize]
        }
        fn ext_hist(&self, id: u32) -> &[(u32, u64)] {
            if let Some(n) = self.nodes.get(id as usize) {
                n.hist.as_slice()
            } else {
                &[]
            }
        }
    }

    fn file_node(size: u64, ext: u32) -> MemNode {
        MemNode { size, is_dir: false, ext, group: Group::Other as u8, kids: Vec::new(), hist: Vec::new() }
    }

    fn dir_node(size: u64, kids: Vec<u32>, hist: Vec<(u32, u64)>) -> MemNode {
        MemNode { size, is_dir: true, ext: 0, group: Group::Folder as u8, kids, hist }
    }

    fn mem(nodes: Vec<MemNode>) -> Mem {
        Mem { nodes, walked: RefCell::new(Vec::new()) }
    }

    fn lay(src: &Mem, w: i32, h: i32) -> Mosaic {
        layout_mosaic(src, 0, w, h, &|| false).expect("layout")
    }

    fn leaves_of(map: &Mosaic) -> Vec<&Cell> {
        map.leaves().collect()
    }

    fn overlap_px(a: &Cell, b: &Cell) -> i64 {
        let w = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
        let h = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
        if w > 0 && h > 0 { (w as i64) * (h as i64) } else { 0 }
    }

    fn assert_leaves_tile(map: &Mosaic, w: i32, h: i32) {
        let leaves = leaves_of(map);
        assert!(!leaves.is_empty());
        for leaf in &leaves {
            assert!(leaf.x >= 0 && leaf.y >= 0, "origin");
            assert!(leaf.x + leaf.w <= w && leaf.y + leaf.h <= h, "outside {leaf:?}");
            assert!(leaf.w >= 1 && leaf.h >= 1);
            assert_ne!(leaf.kind, KIND_FRAME);
        }
        for a in 0..leaves.len() {
            for b in a + 1..leaves.len() {
                assert_eq!(overlap_px(leaves[a], leaves[b]), 0, "overlap {:?} {:?}", leaves[a], leaves[b]);
            }
        }
        let sum: i64 = leaves.iter().map(|c| c.area()).sum();
        let want = (w as i64) * (h as i64);
        let slack = (want / 50).max(8);
        assert!((sum - want).abs() <= slack, "covered {sum} of {want}");
    }

    #[test]
    fn nested_files_keep_their_share_of_the_parent() {
        // 0 dir: file 8, dir(file 3, file 1), file 4. Total 16.
        let src = mem(vec![
            dir_node(16, vec![1, 2, 5], vec![]),
            file_node(8, 1),
            dir_node(4, vec![3, 4], vec![(1, 3), (2, 1)]),
            file_node(3, 1),
            file_node(1, 2),
            file_node(4, 3),
        ]);
        let map = lay(&src, 400, 400);
        let total = 400 * 400;
        for (id, weight) in [(1u32, 8i64), (3, 3), (4, 1), (5, 4)] {
            let cell = map.cells.iter().find(|c| c.kind == KIND_FILE && c.node == id).unwrap_or_else(|| panic!("missing file {id}"));
            let want = total * weight / 16;
            let slack = (want / 25).max(4);
            assert!((cell.area() - want).abs() <= slack, "file {id} area {} want {want}", cell.area());
        }
        let frame = map.cells.iter().find(|c| c.kind == KIND_FRAME && c.node == 2).expect("inner frame");
        let inner: i64 = map.cells.iter().filter(|c| c.kind == KIND_FILE && (c.node == 3 || c.node == 4)).map(|c| c.area()).sum();
        let want = total * 4 / 16;
        assert!((inner - want).abs() <= (want / 25).max(4));
        assert!(frame.w >= 1 && frame.h >= 1);
        assert_leaves_tile(&map, 400, 400);
        assert!(map.cells.iter().filter(|c| c.kind == KIND_FILE).count() >= 4);
        assert!(src.walked.borrow().contains(&2), "inner folder must be opened");
    }

    #[test]
    fn subpixel_children_become_a_dominant_extension_remainder() {
        // 1600 txt (ext 2) and 400 dll (ext 1), each 1 byte, plus one large dll.
        // Each tiny file is under 1 px². Together they form a remainder coloured as txt.
        let mut kids = vec![1u32];
        let mut nodes = vec![dir_node(12_000, Vec::new(), vec![]), file_node(10_000, 1)];
        for _ in 0..1600 {
            kids.push(nodes.len() as u32);
            nodes.push(file_node(1, 2));
        }
        for _ in 0..400 {
            kids.push(nodes.len() as u32);
            nodes.push(file_node(1, 1));
        }
        nodes[0].kids = kids;
        nodes[0].size = 12_000;
        let src = mem(nodes);
        let map = lay(&src, 40, 30);
        let files: Vec<_> = map.cells.iter().filter(|c| c.kind == KIND_FILE).collect();
        assert_eq!(files.len(), 1, "tiny files must not each become a leaf");
        assert_eq!(files[0].node, 1);
        let rest = map.cells.iter().find(|c| c.kind == KIND_REST).expect("remainder");
        assert_eq!(rest.ext, 2, "dominant extension of the aggregated files");
        assert!(rest.size >= 2_000);
        assert!(rest.w >= 1 && rest.h >= 1);
        assert!(map.cells.iter().all(|c| c.kind != 0));
        assert_leaves_tile(&map, 40, 30);
    }

    #[test]
    fn skipped_folder_uses_its_rollup_and_deep_files_stay_when_pixels_remain() {
        // Folder 2 is large enough to open six levels down. Folder 3 and the
        // extra files are each under 1 px², but together they fill a remainder.
        // 3's children must not be walked; its rolled-up extension colours the block.
        let mut nodes = vec![
            dir_node(0, vec![1, 2, 3], vec![]),
            file_node(600_000, 1),
            dir_node(399_999, vec![4], vec![(4, 399_999)]),
            dir_node(4, vec![9], vec![(7, 4)]),
            dir_node(399_999, vec![5], vec![(4, 399_999)]),
            dir_node(399_999, vec![6], vec![(4, 399_999)]),
            dir_node(399_999, vec![7], vec![(4, 399_999)]),
            dir_node(399_999, vec![8], vec![(4, 399_999)]),
            file_node(399_999, 4),
            file_node(1, 9),
        ];
        // Size 4 is under 1 px² on this map. Two hundred of them are not.
        for _ in 0..200 {
            let id = nodes.len() as u32;
            nodes.push(file_node(4, 7));
            nodes[0].kids.push(id);
        }
        nodes[0].size = nodes[0].kids.iter().map(|&id| nodes[id as usize].size).sum();
        let src = mem(nodes);
        let map = lay(&src, 600, 400);
        assert!(map.cells.iter().any(|c| c.kind == KIND_FILE && c.node == 8), "deep file must stay while pixels remain");
        assert!(!map.cells.iter().any(|c| c.kind == KIND_FILE && c.node == 9), "sub-pixel folder is not opened into leaves");
        let walked = src.walked.borrow().clone();
        assert!(walked.contains(&2) && walked.contains(&7), "deep folder was opened {walked:?}");
        assert!(!walked.contains(&3), "sub-pixel folder must not be walked {walked:?}");
        let rest = map.cells.iter().find(|c| c.kind == KIND_REST && c.node == 0).expect("root remainder");
        assert_eq!(rest.ext, 7, "skipped folder contributes its rolled-up extension");
        assert_leaves_tile(&map, 600, 400);
    }

    #[test]
    fn highlight_uses_the_visible_cells_only() {
        let src = mem(vec![
            dir_node(10, vec![1, 2], vec![]),
            file_node(9, 1),
            file_node(1, 2),
        ]);
        let map = lay(&src, 80, 40);
        let names = ["", "dll", "txt"];
        let lit = |ext: u32, kind: u8| {
            let name = names.get(ext as usize).copied();
            tile_lit(Some(&Highlight::Ext("dll".into())), name, Some(Group::Executable))
                && map.cells.iter().any(|c| c.ext == ext && c.kind == kind)
        };
        assert!(lit(1, KIND_FILE));
        assert!(!map.cells.iter().any(|c| c.ext == 2 && c.kind == KIND_FILE && tile_lit(Some(&Highlight::Ext("dll".into())), Some("txt"), Some(Group::Document))));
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
        // A node that was aggregated has no file cell, so a highlight pass cannot see it except via the remainder.
        let hidden = map.cells.iter().filter(|c| c.kind == KIND_FILE).count();
        assert!(hidden >= 1);
        assert!(hidden < 3 || map.cells.iter().any(|c| c.kind == KIND_REST));
    }

    #[test]
    fn one_pixel_leaf_is_painted_and_larger_leaves_get_an_edge() {
        let mut buf = vec![0u32; 8 * 8];
        let cells = vec![
            Cell { x: 0, y: 0, w: 8, h: 8, node: 1, ext: 1, size: 10, depth: 1, kind: KIND_FILE, group: 0 },
            Cell { x: 0, y: 0, w: 8, h: 8, node: 0, ext: 0, size: 10, depth: 0, kind: KIND_FRAME, group: 0 },
        ];
        paint_cells(&mut buf, 8, 8, 8, &cells, |_| 0x2266CC);
        let center = bgra_to_rgb(buf[3 * 8 + 3]);
        let top = bgra_to_rgb(buf[0]);
        let corner = bgra_to_rgb(buf[0]);
        assert_eq!(center, 0x2266CC);
        assert_ne!(top, center, "top edge is shaded");
        assert_ne!(bgra_to_rgb(buf[7 * 8 + 7]), center, "bottom edge is shaded");
        // Folder outline darkens the outer pixel after the cushion.
        assert_ne!(corner, 0x2266CC);

        let mut one = vec![0u32; 4];
        let dot = vec![Cell { x: 1, y: 1, w: 1, h: 1, node: 2, ext: 3, size: 1, depth: 1, kind: KIND_FILE, group: 0 }];
        paint_cells(&mut one, 2, 2, 2, &dot, |_| 0xCC3300);
        assert_eq!(bgra_to_rgb(one[1 * 2 + 1]), 0xCC3300);
        assert_eq!(one[0], 0, "neighbours stay empty");
    }

    #[test]

    #[test]
    fn bounds_of_prefers_the_folder_frame() {
        let cells = vec![
            Cell { x: 0, y: 0, w: 40, h: 30, node: 1, ext: 0, size: 10, depth: 0, kind: KIND_FRAME, group: 0 },
            Cell { x: 2, y: 2, w: 10, h: 8, node: 2, ext: 1, size: 6, depth: 1, kind: KIND_FILE, group: 0 },
            Cell { x: 20, y: 2, w: 8, h: 8, node: 1, ext: 3, size: 2, depth: 0, kind: KIND_REST, group: 0 },
        ];
        assert_eq!(bounds_of(&cells, 1), Some((0, 0, 40, 30)));
        assert_eq!(bounds_of(&cells, 2), Some((2, 2, 10, 8)));
        assert_eq!(bounds_of(&cells, 9), None);
    }

    #[test]
    fn bounds_of_unions_cells_when_there_is_no_frame() {
        let cells = vec![
            Cell { x: 10, y: 4, w: 6, h: 6, node: 4, ext: 1, size: 3, depth: 1, kind: KIND_FILE, group: 0 },
            Cell { x: 20, y: 8, w: 5, h: 7, node: 4, ext: 2, size: 2, depth: 1, kind: KIND_REST, group: 0 },
        ];
        assert_eq!(bounds_of(&cells, 4), Some((10, 4, 15, 11)));
    }

    fn hit_test_remainder_is_the_parent_folder() {
        let cells = [
            Cell { x: 0, y: 0, w: 20, h: 20, node: 0, ext: 0, size: 10, depth: 0, kind: KIND_FRAME, group: 0 },
            Cell { x: 0, y: 0, w: 12, h: 20, node: 1, ext: 1, size: 8, depth: 1, kind: KIND_FILE, group: 0 },
            Cell { x: 12, y: 0, w: 8, h: 20, node: 0, ext: 4, size: 2, depth: 0, kind: KIND_REST, group: 0 },
        ];
        let file = hit_map(&cells, 4, 4).unwrap();
        assert!(!file.folder && file.node == 1);
        let edge = hit_map(&cells, 0, 8).unwrap();
        assert!(edge.folder && edge.node == 0 && edge.kind == KIND_FRAME);
        let rest = hit_map(&cells, 15, 10).unwrap();
        assert!(rest.folder && rest.node == 0 && rest.kind == KIND_REST && rest.ext == 4);
    }
}
