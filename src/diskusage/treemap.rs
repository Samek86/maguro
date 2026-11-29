//! Squarified treemap (Bruls, Huizing, van Wijk).
//!
//! Each positive weight becomes a rectangle whose area is proportional to that
//! weight. Rows are laid along the shorter side, growing while the worst aspect
//! ratio does not get worse. The idea is the same one rustyfiles uses (MIT);
//! this is Maguro's own layout, including the "Other" merge for slivers.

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
}
