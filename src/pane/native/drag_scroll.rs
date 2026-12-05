//! Where an OLE drag scrolls the drawn list, and how fast.
//!
//! Explorer's view scrolls while the pointer rests in a band about one scroll-bar
//! arrow thick along the top or bottom of the body (and the left or right edge
//! when the view actually scrolls sideways). The band is inside the body. The
//! rubber-band marquee is a different gesture: it scrolls only once the pointer
//! has left the body. This module does not look at a window.

/// Scroll-bar arrow at 96 DPI. `SM_CYHSCROLL` is 16 on a standard 96 DPI desktop.
pub(crate) const BAND_96: i32 = 16;

/// One-shot period. `DoDragDrop` polls about this often; the timer also runs
/// when those polls stop arriving.
pub(crate) const TICK_MS: u32 = 50;

/// Rows in one tick at the outer edge. The inner edge of the band is one row.
pub(crate) const MAX_ROWS: i32 = 4;

/// Horizontal step, in pixels, for one row of the speed ramp.
pub(crate) const H_STEP_PX: i32 = 16;

/// One axis. `Minus` is up or left. The number is pixels of depth toward the
/// outer edge: 1 just inside the band, `band` on the outer edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Axis {
    None,
    Minus(i32),
    Plus(i32),
}

impl Axis {
    pub(crate) fn depth(self) -> i32 {
        match self {
            Axis::None => 0,
            Axis::Minus(depth) | Axis::Plus(depth) => depth,
        }
    }
}

/// What the one-shot should do. `Wait` rearms and does not scroll. `Stop` does
/// not rearm: the pointer left the band, the drag ended, the list cannot move
/// that way, or a rename editor is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Arm {
    Wait,
    Scroll,
    Stop,
}

/// Every path that kills the timer. The handler also kills it before each tick.
/// Variants are named so the tests can lock the list. Call sites pass the one
/// that happened; a few share `DragLeave` when OLE does not say which.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum Stop {
    LeaveZone,
    DragLeave,
    Drop,
    Cancel,
    Hidden,
    Destroyed,
    FolderChanged,
    Clamped,
    RenameOpen,
    NotOverList,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Body {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub band: i32,
    /// Left and right bands exist only when the list has a horizontal range.
    pub hscroll: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Zone {
    pub vertical: Axis,
    pub horizontal: Axis,
    pub v_band: i32,
    pub h_band: i32,
}

impl Zone {
    pub(crate) fn active(self) -> bool {
        self.vertical.depth() > 0 || self.horizontal.depth() > 0
    }
}

pub(crate) fn band_px(dpi: i32) -> i32 {
    let dpi = dpi.max(96);
    (BAND_96 * dpi / 96).max(1)
}

/// `GetDoubleClickTime() / 5`. At the default 500 ms that is 100 ms.
pub(crate) fn delay_ms(double_click_ms: u32) -> u32 {
    (double_click_ms / 5).max(1)
}

pub(crate) fn still_waiting(elapsed_ms: u64, delay_ms: u32) -> bool {
    elapsed_ms < delay_ms as u64
}

pub(crate) fn stops(why: Stop) -> bool {
    matches!(
        why,
        Stop::LeaveZone
            | Stop::DragLeave
            | Stop::Drop
            | Stop::Cancel
            | Stop::Hidden
            | Stop::Destroyed
            | Stop::FolderChanged
            | Stop::Clamped
            | Stop::RenameOpen
            | Stop::NotOverList
    )
}

pub(crate) fn arm_reason(elapsed_ms: u64, delay_ms: u32, in_zone: bool, can_move: bool, drag_alive: bool, rename_open: bool) -> Arm {
    if !drag_alive || rename_open || !in_zone || !can_move {
        return Arm::Stop;
    }
    if still_waiting(elapsed_ms, delay_ms) {
        Arm::Wait
    } else {
        Arm::Scroll
    }
}

pub(crate) fn can_move(vertical: Axis, horizontal: Axis, up: bool, down: bool, left: bool, right: bool) -> bool {
    let vertical = match vertical {
        Axis::None => false,
        Axis::Minus(_) => up,
        Axis::Plus(_) => down,
    };
    let horizontal = match horizontal {
        Axis::None => false,
        Axis::Minus(_) => left,
        Axis::Plus(_) => right,
    };
    vertical || horizontal
}

pub(crate) fn zone(x: i32, y: i32, body: Body) -> Zone {
    let v_band = fit_band(body.bottom - body.top, body.band);
    let h_band = if body.hscroll { fit_band(body.right - body.left, body.band) } else { 0 };
    if x < body.left || y < body.top || x >= body.right || y >= body.bottom {
        return Zone { vertical: Axis::None, horizontal: Axis::None, v_band, h_band };
    }
    Zone {
        vertical: axis_at(y, body.top, body.bottom, v_band),
        horizontal: if body.hscroll { axis_at(x, body.left, body.right, h_band) } else { Axis::None },
        v_band,
        h_band,
    }
}

/// A client point the harness can hold. `None` when `edge` is not a zone name.
pub(crate) fn sample_point(body: &Body, edge: &str) -> Option<(i32, i32)> {
    if body.right <= body.left || body.bottom <= body.top {
        return None;
    }
    let mid_x = body.left + (body.right - body.left) / 2;
    let mid_y = body.top + (body.bottom - body.top) / 2;
    let band = body.band.max(1);
    let (x, y) = match edge {
        "top" => (mid_x, body.top),
        "top-inner" => (mid_x, body.top + band - 1),
        "bottom" => (mid_x, body.bottom - 1),
        "bottom-inner" => (mid_x, body.bottom - band),
        "middle" => (mid_x, mid_y),
        "left" => (body.left, mid_y),
        "right" => (body.right - 1, mid_y),
        _ => return None,
    };
    Some((x.clamp(body.left, body.right - 1), y.clamp(body.top, body.bottom - 1)))
}

pub(crate) fn rows_for(depth: i32, band: i32) -> i32 {
    if depth <= 0 || band <= 0 {
        return 0;
    }
    let depth = depth.min(band);
    if band == 1 {
        return 1;
    }
    1 + (depth - 1) * (MAX_ROWS - 1) / (band - 1)
}

pub(crate) fn px_for(depth: i32, band: i32) -> i32 {
    rows_for(depth, band).saturating_mul(H_STEP_PX)
}

pub(crate) fn rows_delta(axis: Axis, band: i32) -> i32 {
    match axis {
        Axis::None => 0,
        Axis::Minus(depth) => -rows_for(depth, band),
        Axis::Plus(depth) => rows_for(depth, band),
    }
}

pub(crate) fn px_delta(axis: Axis, band: i32) -> i32 {
    match axis {
        Axis::None => 0,
        Axis::Minus(depth) => -px_for(depth, band),
        Axis::Plus(depth) => px_for(depth, band),
    }
}

/// The list cannot take another step in this direction.
pub(crate) fn clamped(delta: i32, pos: i32, max_pos: i32) -> bool {
    if delta == 0 {
        return true;
    }
    if delta < 0 { pos <= 0 } else { pos >= max_pos.max(0) }
}

/// Mix the scroll generation into the drop-target cache key. `i64::MIN` stays
/// reserved for a point that is not on the list.
pub(crate) fn cache_key(epoch: u64, view: Option<usize>) -> i64 {
    let low = match view {
        Some(view) => (view as u64) & 0x7FFF_FFFF,
        None => 0x7FFF_FFFF,
    };
    let mixed = ((epoch & 0x7FFF_FFFF) << 32) | low;
    let key = mixed as i64;
    if key == i64::MIN { 1 } else { key }
}

fn fit_band(span: i32, band: i32) -> i32 {
    if span <= 0 || band <= 0 {
        return 0;
    }
    if span < band.saturating_mul(2) { (span / 3).max(0) } else { band }
}

fn axis_at(pos: i32, start: i32, end: i32, band: i32) -> Axis {
    if band <= 0 || end <= start || pos < start || pos >= end {
        return Axis::None;
    }
    let from_start = pos - start;
    if from_start < band {
        return Axis::Minus((band - from_start).max(1));
    }
    let from_end = end - 1 - pos;
    if from_end < band {
        return Axis::Plus((band - from_end).max(1));
    }
    Axis::None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(dpi: i32, hscroll: bool) -> Body {
        let band = band_px(dpi);
        let (top, bottom) = if dpi >= 144 { (42, 642) } else { (28, 428) };
        Body { left: 0, top, right: 500, bottom, band, hscroll }
    }

    #[test]
    fn zone_edges_follow_the_band_at_96_and_144() {
        for dpi in [96, 144] {
            let body = body(dpi, true);
            let band = body.band;
            assert_eq!(band_px(96), 16);
            assert_eq!(band_px(144), 24);
            let top = zone(body.left + 40, body.top, body);
            assert_eq!(top.vertical, Axis::Minus(band), "dpi {dpi} outer top");
            assert_eq!(top.v_band, band);
            let inner = zone(40, body.top + band - 1, body);
            assert_eq!(inner.vertical, Axis::Minus(1), "dpi {dpi} inner top");
            let dead = zone(40, body.top + band, body);
            assert_eq!(dead.vertical, Axis::None, "dpi {dpi} just under the top band");
            let bottom = zone(40, body.bottom - 1, body);
            assert_eq!(bottom.vertical, Axis::Plus(band), "dpi {dpi} outer bottom");
            let bottom_inner = zone(40, body.bottom - band, body);
            assert_eq!(bottom_inner.vertical, Axis::Plus(1), "dpi {dpi} inner bottom");
            let above_bottom = zone(40, body.bottom - band - 1, body);
            assert_eq!(above_bottom.vertical, Axis::None, "dpi {dpi} just above the bottom band");
            let mid_y = body.top + (body.bottom - body.top) / 2;
            assert_eq!(zone(40, mid_y, body).vertical, Axis::None, "dead area");
            assert_eq!(zone(40, body.top - 1, body).vertical, Axis::None, "header is not a band");
            assert_eq!(zone(-4, mid_y, body).vertical, Axis::None, "outside the list");
        }
    }

    #[test]
    fn horizontal_bands_exist_only_when_the_list_scrolls_sideways() {
        let wide = body(96, true);
        let mid_y = wide.top + (wide.bottom - wide.top) / 2;
        let left = zone(wide.left, mid_y, wide);
        assert_eq!(left.horizontal, Axis::Minus(wide.band));
        assert_eq!(left.vertical, Axis::None, "a side band is not also a vertical scroll");
        let right = zone(wide.right - 1, mid_y, wide);
        assert_eq!(right.horizontal, Axis::Plus(wide.band));
        let inner = zone(wide.band - 1, mid_y, wide);
        assert_eq!(inner.horizontal, Axis::Minus(1));
        let parked = zone(wide.band, mid_y, wide);
        assert_eq!(parked.horizontal, Axis::None);
        let plain = body(96, false);
        assert_eq!(zone(plain.left, mid_y, plain).horizontal, Axis::None);
        assert_eq!(zone(plain.right - 1, mid_y, plain).horizontal, Axis::None);
        assert!(!can_move(Axis::None, Axis::Plus(8), false, false, false, false));
        assert!(can_move(Axis::None, Axis::Plus(8), false, false, false, true));
    }

    #[test]
    fn speed_rises_toward_the_edge_and_stays_capped() {
        let band = band_px(96);
        let mut prev = 0;
        for depth in 1..=band {
            let rows = rows_for(depth, band);
            assert!(rows >= prev, "depth {depth} went backwards");
            assert!(rows >= 1 && rows <= MAX_ROWS);
            prev = rows;
        }
        assert_eq!(rows_for(1, band), 1, "inner edge is one row");
        assert_eq!(rows_for(band, band), MAX_ROWS, "outer edge is the cap");
        assert!(rows_for(band, band) > rows_for(1, band));
        assert_eq!(rows_for(0, band), 0);
        assert_eq!(rows_for(band + 40, band), MAX_ROWS, "depth past the band stays capped");
        assert_eq!(rows_delta(Axis::None, band), 0);
        assert_eq!(rows_delta(Axis::Minus(1), band), -1);
        assert_eq!(rows_delta(Axis::Plus(band), band), MAX_ROWS);
        let mut px_prev = 0;
        for depth in 1..=band {
            let px = px_for(depth, band);
            assert!(px >= px_prev);
            assert_eq!(px, rows_for(depth, band) * H_STEP_PX);
            px_prev = px;
        }
        assert_eq!(px_delta(Axis::Minus(band), band), -MAX_ROWS * H_STEP_PX);
    }

    #[test]
    fn the_first_ticks_wait_and_a_clamp_stops() {
        assert_eq!(delay_ms(500), 100);
        assert_eq!(delay_ms(2500), 500);
        assert_eq!(delay_ms(0), 1);
        assert!(still_waiting(0, 100));
        assert!(still_waiting(99, 100));
        assert!(!still_waiting(100, 100));
        assert_eq!(arm_reason(0, 100, true, true, true, false), Arm::Wait);
        assert_eq!(arm_reason(99, 100, true, true, true, false), Arm::Wait);
        assert_eq!(arm_reason(100, 100, true, true, true, false), Arm::Scroll);
        assert_eq!(arm_reason(500, 100, false, true, true, false), Arm::Stop, "left the band");
        assert_eq!(arm_reason(500, 100, true, false, true, false), Arm::Stop, "nothing left to scroll");
        assert_eq!(arm_reason(500, 100, true, true, false, false), Arm::Stop, "drag ended");
        assert_eq!(arm_reason(500, 100, true, true, true, true), Arm::Stop, "rename editor");
        assert!(clamped(1, 10, 10), "bottom");
        assert!(clamped(-1, 0, 10), "top");
        assert!(!clamped(1, 9, 10));
        assert!(!clamped(-1, 1, 10));
        assert!(clamped(0, 3, 10));
        assert!(clamped(4, 0, 0), "no range");
    }

    #[test]
    fn every_stop_kills_the_timer_and_the_cache_key_tracks_the_epoch() {
        let reasons = [
            Stop::LeaveZone,
            Stop::DragLeave,
            Stop::Drop,
            Stop::Cancel,
            Stop::Hidden,
            Stop::Destroyed,
            Stop::FolderChanged,
            Stop::Clamped,
            Stop::RenameOpen,
            Stop::NotOverList,
        ];
        assert_eq!(reasons.len(), 10);
        for why in reasons {
            assert!(stops(why), "{why:?}");
        }
        assert_ne!(cache_key(0, Some(3)), cache_key(1, Some(3)));
        assert_ne!(cache_key(0, Some(3)), cache_key(0, Some(4)));
        assert_ne!(cache_key(0, None), cache_key(1, None));
        assert_ne!(cache_key(0, Some(0)), i64::MIN);
        assert_ne!(cache_key(u64::MAX, None), i64::MIN);
    }

    #[test]
    fn sample_points_land_on_the_matching_edge() {
        let body = body(96, true);
        let (x, y) = sample_point(&body, "bottom").unwrap();
        assert_eq!(zone(x, y, body).vertical, Axis::Plus(body.band));
        let (x, y) = sample_point(&body, "bottom-inner").unwrap();
        assert_eq!(zone(x, y, body).vertical, Axis::Plus(1));
        let (x, y) = sample_point(&body, "top").unwrap();
        assert_eq!(zone(x, y, body).vertical, Axis::Minus(body.band));
        let (x, y) = sample_point(&body, "top-inner").unwrap();
        assert_eq!(zone(x, y, body).vertical, Axis::Minus(1));
        let (x, y) = sample_point(&body, "middle").unwrap();
        let mid = zone(x, y, body);
        assert_eq!(mid.vertical, Axis::None);
        assert_eq!(mid.horizontal, Axis::None);
        let (x, y) = sample_point(&body, "left").unwrap();
        assert_eq!(zone(x, y, body).horizontal, Axis::Minus(body.band));
        let (x, y) = sample_point(&body, "right").unwrap();
        assert_eq!(zone(x, y, body).horizontal, Axis::Plus(body.band));
        assert!(sample_point(&body, "nope").is_none());
    }
}
