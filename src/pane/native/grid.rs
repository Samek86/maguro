//! Icon-view geometry for the drawn list. Pure functions: no window, no disk.
//!
//! Details stays the column list. Small icons is a multi-column row of name
//! tiles (icon on the left, one line of text). Medium, large, and extra-large
//! are a grid: the shell icon is centred above at most two lines of the name.
//! Only the cells that intersect the client are laid out. Scroll is vertical,
//! one grid row at a time, and a blit is reused only when that shift keeps a
//! whole row of pixels.

use super::layout::{reveal, scroll_paint, FullReason, PxRect, ScrollBox, ScrollPaint};
use crate::{px, LIST_ROW_DIP};

/// Keeps the shared 28 DIP tile token referenced. Small icons use the 21 px
/// details pitch, not this tile.
const _: i32 = LIST_ROW_DIP;

/// One notch of a standard mouse wheel. High-resolution wheels add less.
pub(crate) const WHEEL_NOTCH: i32 = 120;

/// Drawn list modes this window implements. List, tiles, and content stay on Explorer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Details,
    Small,
    Medium,
    Large,
    ExtraLarge,
}

impl Mode {
    pub(crate) fn is_icon(self) -> bool {
        !matches!(self, Mode::Details)
    }

    /// `(FOLDERVIEWMODE, icon size)` Explorer stores for this mode.
    pub(crate) fn shell(self) -> (i32, i32) {
        match self {
            Mode::Details => (4, 16),
            Mode::Small => (2, 16),
            Mode::Medium => (1, 48),
            Mode::Large => (1, 96),
            Mode::ExtraLarge => (5, 256),
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Mode::Details => "details",
            Mode::Small => "small",
            Mode::Medium => "medium",
            Mode::Large => "large",
            Mode::ExtraLarge => "extra",
        }
    }

    /// Icon edge at 96 DPI. Small matches the details glyph. The others match Explorer.
    pub(crate) fn icon_dip(self) -> i32 {
        match self {
            Mode::Details | Mode::Small => 16,
            Mode::Medium => 48,
            Mode::Large => 96,
            Mode::ExtraLarge => 256,
        }
    }
}

const ORDER: [Mode; 5] = [Mode::Details, Mode::Small, Mode::Medium, Mode::Large, Mode::ExtraLarge];

/// `details`, `small`, `medium`, `large`, `extra` / `extra-large`.
pub(crate) fn parse(name: &str) -> Option<Mode> {
    match name.trim().to_ascii_lowercase().as_str() {
        "details" | "detail" => Some(Mode::Details),
        "small" => Some(Mode::Small),
        "medium" => Some(Mode::Medium),
        "large" => Some(Mode::Large),
        "extra" | "extra-large" | "extralarge" | "extra_large" => Some(Mode::ExtraLarge),
        _ => None,
    }
}

/// Shell mode and icon size, when this list can draw it.
/// Mode 1 is both medium (48) and large (96). A tie stays large, which is the historical size.
pub(crate) fn from_shell(mode: i32, icon: i32) -> Option<Mode> {
    match mode {
        4 => Some(Mode::Details),
        2 => Some(Mode::Small),
        5 => Some(Mode::ExtraLarge),
        1 => {
            let icon = if icon <= 0 { 96 } else { icon };
            if (icon - 48).abs() < (icon - 96).abs() { Some(Mode::Medium) } else { Some(Mode::Large) }
        }
        _ => None,
    }
}

/// Ctrl+wheel. Positive `notches` moves toward extra-large (wheel away, Explorer zoom-in).
/// Negative moves back toward details. The ends stop; list, tiles, and content are not in the cycle.
pub(crate) fn step(mode: Mode, notches: i32) -> Mode {
    let index = ORDER.iter().position(|item| *item == mode).unwrap_or(0) as i32;
    let next = (index + notches).clamp(0, ORDER.len() as i32 - 1) as usize;
    ORDER[next]
}

/// Notches accumulated from wheel deltas. The carry keeps a high-resolution wheel from skipping.
pub(crate) fn take_notches(carry: &mut i32, delta: i32) -> i32 {
    *carry = carry.saturating_add(delta);
    let notches = *carry / WHEEL_NOTCH;
    *carry -= notches * WHEEL_NOTCH;
    notches
}

/// Left and top of the icon grid at 96 DPI, inside the list client.
///
/// Hosted ItemsView (Windows 10 19045, 96 DPI) places the first item at
/// x=14. The y=31 in that capture includes the 25 px details header the
/// browser still paints above icon views; the grid itself starts 6 px under
/// that band. Native icon view does not draw the details header, so the
/// 6 px is the top inset.
pub(crate) const GRID_ORIGIN_X_DIP: i32 = 14;
pub(crate) const GRID_ORIGIN_Y_DIP: i32 = 6;
/// Gap between the icon box and the label. Measured on medium icons: the
/// 48 px box ends and the 9 pt line starts 4 px later.
pub(crate) const ICON_LABEL_GAP_DIP: i32 = 4;

/// Cell pitch at 96 DPI: `(width, height)`.
///
/// Horizontal pitch is fixed (Explorer tightened it by about 3 px on a
/// narrower pane; that stretch is not copied). Vertical pitch is the
/// two-line row. Explorer packs a row of one-line names shorter (medium 69,
/// large 117) and grows only the row that wraps. A fixed two-line row keeps
/// scroll, hit-testing, and the blit on one pitch, and a wrapped name does
/// not run into the next icon.
pub(crate) fn cell_dip(mode: Mode) -> (i32, i32) {
    match mode {
        // One column in a ~460 px pane. 16 px icon, label to the right, 21 px pitch.
        Mode::Small => (308, super::layout::EXPLORER_ROW_DIP),
        // 86 fits five columns in the 446 px list client. Explorer's pitch was
        // 89 on a 461 px hosted window and 86 on a 291 px one.
        Mode::Medium => (86, 114),
        Mode::Large => (107, 147),
        Mode::ExtraLarge => (271, 277),
        Mode::Details => (0, super::layout::EXPLORER_ROW_DIP),
    }
}

/// Selection width at 96 DPI. Left-aligned in the cell. The rest of the pitch
/// is the gap before the next item. Height is the cell height.
pub(crate) fn content_dip(mode: Mode) -> i32 {
    match mode {
        Mode::Small => 308,
        Mode::Medium => 74,
        Mode::Large => 105,
        Mode::ExtraLarge => 271,
        Mode::Details => 0,
    }
}

/// How many label lines the cell draws. Small is one. Medium and up are two.
pub(crate) fn label_lines(mode: Mode) -> u8 {
    if matches!(mode, Mode::Medium | Mode::Large | Mode::ExtraLarge) { 2 } else { 1 }
}

/// Top-left of the square icon box. The box is `icon` px on a side and starts `pad` below the cell.
pub(crate) fn icon_box_origin(cell_x: i32, cell_y: i32, cell_w: i32, pad: i32, icon: i32) -> (i32, i32) {
    let icon = icon.max(1);
    (cell_x + (cell_w - icon) / 2, cell_y.saturating_add(pad.max(0)))
}

/// Where the name starts. The icon box has a fixed height, so this does not
/// depend on the bitmap that is centred inside the box.
pub(crate) fn label_top(cell_y: i32, pad: i32, icon: i32, gap: i32) -> i32 {
    cell_y.saturating_add(pad.max(0)).saturating_add(icon.max(0)).saturating_add(gap.max(0))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Grid {
    pub columns: usize,
    pub rows: usize,
    pub cell_w: i32,
    pub cell_h: i32,
    pub icon: i32,
    pub lines: u8,
    pub count: usize,
    pub origin_x: i32,
    pub origin_y: i32,
    /// Selection and label width. Left-aligned in the cell, no wider than `cell_w`.
    pub content_w: i32,
}

/// Columns from the client width. A window narrower than one cell still has one column.
/// `rows` is `ceil(count / columns)`. Resize uses this again; the folder is not re-read.
pub(crate) fn layout(mode: Mode, dpi: i32, client_w: i32, count: usize) -> Grid {
    let (w_dip, h_dip) = cell_dip(mode);
    let cell_w = px(dpi, w_dip).max(1);
    let cell_h = px(dpi, h_dip).max(1);
    let icon_view = mode.is_icon();
    let origin_x = if icon_view { px(dpi, GRID_ORIGIN_X_DIP) } else { 0 };
    let origin_y = if icon_view { px(dpi, GRID_ORIGIN_Y_DIP) } else { 0 };
    let inner = client_w.saturating_sub(origin_x);
    let columns = if client_w <= 0 || inner <= 0 { 1 } else { (inner / cell_w).max(1) as usize };
    let rows = if count == 0 { 0 } else { count.div_ceil(columns) };
    let content_w = px(dpi, content_dip(mode)).clamp(1, cell_w);
    Grid { columns, rows, cell_w, cell_h, icon: px(dpi, mode.icon_dip()).max(1), lines: label_lines(mode), count, origin_x, origin_y, content_w }
}

pub(crate) fn cell_of(index: usize, columns: usize) -> (usize, usize) {
    let columns = columns.max(1);
    (index / columns, index % columns)
}

pub(crate) fn index_of(row: usize, col: usize, columns: usize) -> usize {
    row.saturating_mul(columns.max(1)).saturating_add(col)
}

/// Fully visible grid rows. At least one, matching the details page size.
pub(crate) fn full_rows(body_h: i32, cell_h: i32) -> usize {
    if cell_h <= 0 { 1 } else { (body_h.max(0) / cell_h).max(1) as usize }
}

/// Rows a scrollbar page and a wheel "one screen" move. One full cell row stays on screen
/// when the body is taller than a cell, so the scroll can blit that row. Keyboard Page Up
/// and Page Down use [`full_rows`] instead, matching the fully visible page.
pub(crate) fn page_step(body_h: i32, cell_h: i32) -> usize {
    let full = full_rows(body_h, cell_h);
    if cell_h <= 0 || body_h <= cell_h {
        return 1;
    }
    let shift = (full as i32).saturating_mul(cell_h);
    if body_h.saturating_sub(shift) >= cell_h { full } else { full.saturating_sub(1).max(1) }
}

/// Items `[start, end)` whose cells intersect the body. `top` is the first visible item, aligned to a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Range {
    pub start: usize,
    pub end: usize,
    pub row: usize,
    pub rows: usize,
}

pub(crate) fn visible_range(top: usize, body_h: i32, cell_h: i32, columns: usize, count: usize) -> Range {
    let columns = columns.max(1);
    if count == 0 || cell_h <= 0 || body_h <= 0 {
        let start = (top / columns * columns).min(count);
        return Range { start, end: start, row: start / columns, rows: 0 };
    }
    let row = (top / columns).min(count.div_ceil(columns).saturating_sub(1));
    let rows = (body_h as usize).div_ceil(cell_h as usize);
    let start = row.saturating_mul(columns).min(count);
    let end = row.saturating_add(rows).saturating_mul(columns).min(count);
    Range { start, end, row, rows }
}

/// First visible item after a mode change or a resize, so `focus` stays on screen.
pub(crate) fn top_for_focus(focus: usize, count: usize, columns: usize, page_rows: usize) -> usize {
    if count == 0 {
        return 0;
    }
    let columns = columns.max(1);
    let grid_rows = count.div_ceil(columns);
    let page = page_rows.max(1).min(grid_rows.max(1));
    let focus_row = focus.min(count - 1) / columns;
    let top_row = reveal(focus_row, focus_row, page, grid_rows);
    top_row.saturating_mul(columns)
}

/// Scroll `top` so `focus` is inside the page, then snap to a row start.
pub(crate) fn reveal_top(focus: usize, top: usize, count: usize, columns: usize, page_rows: usize) -> usize {
    if count == 0 {
        return 0;
    }
    let columns = columns.max(1);
    let grid_rows = count.div_ceil(columns);
    let page = page_rows.max(1).min(grid_rows.max(1));
    let focus_row = focus.min(count - 1) / columns;
    let top_row = reveal(focus_row, top / columns, page, grid_rows);
    top_row.saturating_mul(columns)
}

/// Keep the same first item across a reflow, then bring `focus` back if the new columns hid it.
pub(crate) fn reflow_top(old_top: usize, focus: usize, count: usize, columns: usize, page_rows: usize) -> usize {
    if count == 0 {
        return 0;
    }
    let columns = columns.max(1);
    let page = page_rows.max(1);
    let page_items = page.saturating_mul(columns);
    let start = old_top.min(count - 1);
    let mut top = (start / columns) * columns;
    let focus = focus.min(count - 1);
    if focus < top || focus >= top.saturating_add(page_items) {
        top = top_for_focus(focus, count, columns, page);
    }
    let grid_rows = count.div_ceil(columns);
    let max_row = grid_rows.saturating_sub(page.min(grid_rows.max(1)));
    top.min(max_row.saturating_mul(columns))
}

/// Snap a scroll position to a row and keep the last page from running past the end.
pub(crate) fn clamp_top(top: usize, count: usize, columns: usize, page_rows: usize) -> usize {
    if count == 0 {
        return 0;
    }
    let columns = columns.max(1);
    let grid_rows = count.div_ceil(columns).max(1);
    let page = page_rows.max(1).min(grid_rows);
    let max_row = grid_rows.saturating_sub(page);
    let row = (top / columns).min(max_row);
    row * columns
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Left,
    Right,
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
}

pub(crate) fn move_item(focus: usize, top: usize, count: usize, columns: usize, page_rows: usize, step: Step) -> usize {
    if count == 0 {
        return 0;
    }
    let columns = columns.max(1);
    let last = count - 1;
    let focus = focus.min(last);
    match step {
        Step::Left => focus.saturating_sub(1),
        Step::Right => (focus + 1).min(last),
        Step::Up => focus.saturating_sub(columns),
        Step::Down => (focus + columns).min(last),
        Step::PageUp => page_item(focus, top, count, columns, page_rows, false),
        Step::PageDown => page_item(focus, top, count, columns, page_rows, true),
        Step::Home => 0,
        Step::End => last,
    }
}

/// Icon Page Up / Page Down. `full_rows` is fully visible grid rows. The column is kept.
/// The first press lands on that edge row. The next press scrolls one page of rows.
pub(crate) fn page_item(focus: usize, top: usize, count: usize, columns: usize, full_rows: usize, down: bool) -> usize {
    if count == 0 {
        return 0;
    }
    let columns = columns.max(1);
    let full = full_rows.max(1);
    let last = count - 1;
    let focus = focus.min(last);
    let grid_rows = count.div_ceil(columns);
    let top_row = (top / columns).min(grid_rows - 1);
    let focus_row = focus / columns;
    let col = focus % columns;
    let max_top_row = grid_rows.saturating_sub(full.min(grid_rows));
    let edge_row = top_row.saturating_add(full - 1).min(grid_rows - 1);
    // One grid row stays, matching details: the old edge row becomes the new top row.
    let span = full.saturating_sub(1).max(1);
    let dest_row = if down {
        if focus_row < edge_row {
            edge_row
        } else if top_row >= max_top_row {
            grid_rows - 1
        } else {
            let new_top = top_row.saturating_add(span).min(max_top_row);
            new_top.saturating_add(full - 1).min(grid_rows - 1)
        }
    } else if focus_row != top_row {
        top_row
    } else {
        top_row.saturating_sub(span)
    };
    item_on_row(dest_row, col, columns, count)
}

fn item_on_row(row: usize, col: usize, columns: usize, count: usize) -> usize {
    if count == 0 {
        return 0;
    }
    let columns = columns.max(1);
    let grid_rows = count.div_ceil(columns).max(1);
    let row = row.min(grid_rows - 1);
    let start = row.saturating_mul(columns);
    let len = (count - start).min(columns).max(1);
    start + col.min(len - 1)
}

pub(crate) fn hit_cell(x: i32, y: i32, top: usize, g: &Grid) -> Option<usize> {
    if g.cell_w <= 0 || g.cell_h <= 0 || g.count == 0 || g.columns == 0 {
        return None;
    }
    let x = x.saturating_sub(g.origin_x);
    let y = y.saturating_sub(g.origin_y);
    if x < 0 || y < 0 {
        return None;
    }
    let col = (x / g.cell_w) as usize;
    if col >= g.columns {
        return None;
    }
    let row = (top / g.columns).saturating_add((y / g.cell_h) as usize);
    let index = index_of(row, col, g.columns);
    (index < g.count).then_some(index)
}

/// Cell body clipped to the client. `None` when the item is scrolled off.
pub(crate) fn cell_rect(index: usize, top: usize, g: &Grid, client_w: i32, client_h: i32) -> Option<PxRect> {
    if g.columns == 0 || g.cell_w <= 0 || g.cell_h <= 0 || client_w <= 0 || client_h <= 0 || index >= g.count {
        return None;
    }
    let (row, col) = cell_of(index, g.columns);
    let top_row = top / g.columns;
    if row < top_row {
        return None;
    }
    let y = g.origin_y + (row - top_row) as i32 * g.cell_h;
    if y >= client_h {
        return None;
    }
    let x = g.origin_x + col as i32 * g.cell_w;
    if x >= client_w {
        return None;
    }
    let bottom = y.saturating_add(g.cell_h).min(client_h);
    let right = x.saturating_add(g.cell_w).min(client_w);
    (bottom > y && right > x).then_some(PxRect { left: x, top: y, right, bottom })
}

/// Invalidate box for one cell. Grown by about 2 DIP so the rounded fill is not clipped.
pub(crate) fn dirty_rect(index: usize, top: usize, g: &Grid, client_w: i32, client_h: i32, inflate: i32) -> Option<PxRect> {
    let body = cell_rect(index, top, g, client_w, client_h)?;
    inflate_rect(body, client_w, client_h, inflate)
}

/// Geometric cell of `index`, including a slot past `count`.
/// `cell_rect` refuses those so a paint cannot draw an item there. This rect is only for clearing one.
pub(crate) fn slot_rect(index: usize, top: usize, columns: usize, cell_w: i32, cell_h: i32, client_w: i32, client_h: i32) -> Option<PxRect> {
    let columns = columns.max(1);
    if cell_w <= 0 || cell_h <= 0 || client_w <= 0 || client_h <= 0 {
        return None;
    }
    let (row, col) = cell_of(index, columns);
    let top_row = top / columns;
    if row < top_row || col >= columns {
        return None;
    }
    let y = (row - top_row) as i32 * cell_h;
    if y >= client_h {
        return None;
    }
    let x = col as i32 * cell_w;
    if x >= client_w {
        return None;
    }
    let bottom = y.saturating_add(cell_h).min(client_h);
    let right = x.saturating_add(cell_w).min(client_w);
    (bottom > y && right > x).then_some(PxRect { left: x, top: y, right, bottom })
}

/// Same inflate as `dirty_rect`, for a slot that no longer holds an item.
pub(crate) fn slot_dirty(index: usize, top: usize, columns: usize, cell_w: i32, cell_h: i32, client_w: i32, client_h: i32, inflate: i32) -> Option<PxRect> {
    inflate_rect(slot_rect(index, top, columns, cell_w, cell_h, client_w, client_h)?, client_w, client_h, inflate)
}

fn inflate_rect(body: PxRect, client_w: i32, client_h: i32, inflate: i32) -> Option<PxRect> {
    let inf = inflate.max(0);
    let top = body.top.saturating_sub(inf).max(0);
    let bottom = body.bottom.saturating_add(inf).min(client_h);
    if bottom <= top {
        return None;
    }
    Some(PxRect {
        left: body.left.saturating_sub(inf),
        top,
        right: body.right.saturating_add(inf).min(client_w.saturating_add(inf)),
        bottom,
    })
}

/// Item indexes that were on screen and are past `new_count`.
/// A paint fills these slots with the list background and does not draw an item in them.
/// `columns` is 1 for a details or list row.
pub(crate) fn vacated(old_count: usize, new_count: usize, top: usize, columns: usize, body_h: i32, cell_h: i32) -> Vec<usize> {
    if new_count >= old_count {
        return Vec::new();
    }
    let seen = visible_range(top, body_h, cell_h, columns, old_count);
    (new_count.max(seen.start)..old_count.min(seen.end)).collect()
}

/// Items next to a vacated slot. A 2 DIP inflate overlaps them, so they are redrawn with the clear.
pub(crate) fn adjacent(index: usize, columns: usize, count: usize) -> Vec<usize> {
    let columns = columns.max(1);
    if count == 0 {
        return Vec::new();
    }
    let (row, col) = cell_of(index, columns);
    let mut out = Vec::new();
    for dr in -1isize..=1 {
        for dc in -1isize..=1 {
            if dr == 0 && dc == 0 {
                continue;
            }
            let r = row as isize + dr;
            let c = col as isize + dc;
            if r < 0 || c < 0 || c as usize >= columns {
                continue;
            }
            let item = index_of(r as usize, c as usize, columns);
            if item < count {
                out.push(item);
            }
        }
    }
    out
}

/// Pixel shift of a vertical scroll, when both ends sit on a row boundary.
/// `None` means the scroll is not a whole number of grid rows.
pub(crate) fn row_delta_px(old_top: usize, new_top: usize, columns: usize, cell_h: i32) -> Option<i32> {
    let columns = columns.max(1);
    if cell_h <= 0 || old_top % columns != 0 || new_top % columns != 0 {
        return None;
    }
    let rows = new_top as i32 / columns as i32 - old_top as i32 / columns as i32;
    Some(rows.saturating_mul(cell_h))
}

/// Icon-view scroll. The header height is 0. A page, a jump, or an unaligned top is a full paint.
pub(crate) fn scroll_delta(old_top: usize, new_top: usize, columns: usize, cell_h: i32, client_w: i32, client_h: i32, inflate: i32, force: Option<FullReason>) -> ScrollPaint {
    let Some(delta_px) = row_delta_px(old_top, new_top, columns, cell_h) else {
        return ScrollPaint::Full(FullReason::Unaligned);
    };
    let view = ScrollBox { row_h: cell_h, header_h: 0, client_w, client_h, inflate };
    scroll_paint(delta_px, view, force)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_and_rows_follow_width_and_dpi() {
        let small = layout(Mode::Small, 96, 800, 10);
        assert_eq!((small.cell_w, small.cell_h, small.icon), (308, 21, 16));
        assert_eq!(small.origin_x, 14);
        assert_eq!((800 - 14) / 308, 2);
        assert_eq!(small.columns, 2);
        assert_eq!(small.rows, 5);
        assert_eq!(layout(Mode::Small, 96, 179, 10).columns, 1);
        assert_eq!(layout(Mode::Small, 96, 360, 1).rows, 1);
        assert_eq!(layout(Mode::Small, 96, 360, 0).rows, 0);

        let medium = layout(Mode::Medium, 96, 800, 20);
        assert_eq!((medium.cell_w, medium.cell_h, medium.icon, medium.lines, medium.content_w), (86, 114, 48, 2, 74));
        assert_eq!(medium.columns, (800 - 14) / 86);
        assert_eq!(medium.rows, 3);

        let large = layout(Mode::Large, 96, 800, 11);
        assert_eq!((large.cell_w, large.cell_h, large.icon, large.content_w), (107, 147, 96, 105));
        assert_eq!(large.columns, (800 - 14) / 107);
        assert_eq!(large.rows, 2);

        let extra = layout(Mode::ExtraLarge, 96, 800, 5);
        assert_eq!((extra.cell_w, extra.cell_h, extra.icon), (271, 277, 256));
        assert_eq!(extra.columns, 2);
        assert_eq!(extra.rows, 3);
        assert_eq!(layout(Mode::ExtraLarge, 96, 1200, 5).columns, (1200 - 14) / 271);

        // 461 px client, the measured pane: five medium columns, one extra-large column.
        let hosted = layout(Mode::Medium, 96, 461, 30);
        assert_eq!(hosted.columns, 5);
        assert_eq!(cell_rect(0, 0, &hosted, 461, 400).map(|r| (r.left, r.top)), Some((14, 6)));
        assert_eq!(cell_rect(1, 0, &hosted, 461, 400).map(|r| r.left), Some(14 + 86));
        assert_eq!(hit_cell(14, 6, 0, &hosted), Some(0));
        assert_eq!(hit_cell(13, 6, 0, &hosted), None);
        assert_eq!(layout(Mode::ExtraLarge, 96, 461, 8).columns, 1);

        // 144 DPI. 308*144/96 = 462, 21*144/96 = 31, origin 21. One column in 800 px.
        let hidpi = layout(Mode::Small, 144, 800, 10);
        assert_eq!((hidpi.cell_w, hidpi.cell_h, hidpi.icon, hidpi.origin_x), (462, 31, 24, 21));
        assert_eq!(hidpi.columns, 1);
        let med_hi = layout(Mode::Medium, 144, 900, 4);
        assert_eq!((med_hi.cell_w, med_hi.cell_h, med_hi.content_w, med_hi.origin_y), (129, 171, 111, 9));
        assert_eq!(layout(Mode::Large, 144, 800, 4).icon, 144);
        assert_eq!(layout(Mode::ExtraLarge, 120, 2000, 3).icon, 320);
        assert_eq!(layout(Mode::Medium, 192, 400, 2).icon, 96);
    }

    #[test]
    fn visible_cells_follow_the_scroll_row() {
        // 4 columns, 28 px cells, 100 px body → 4 intersecting rows. Top item 8 is row 2.
        let range = visible_range(8, 100, 28, 4, 100);
        assert_eq!(range, Range { start: 8, end: 24, row: 2, rows: 4 });
        assert_eq!(cell_of(10, 4), (2, 2));
        assert_eq!(index_of(2, 2, 4), 10);
        assert_eq!(cell_of(0, 4), (0, 0));
        assert_eq!(visible_range(0, 28, 28, 4, 100).end, 4);
        assert_eq!(visible_range(96, 50, 28, 4, 100).start, 96);
        assert_eq!(visible_range(0, 0, 28, 4, 10).end, 0);
    }

    #[test]
    fn ctrl_wheel_steps_details_through_extra_large_and_back() {
        assert_eq!(step(Mode::Details, 1), Mode::Small);
        assert_eq!(step(Mode::Small, 1), Mode::Medium);
        assert_eq!(step(Mode::Medium, 1), Mode::Large);
        assert_eq!(step(Mode::Large, 1), Mode::ExtraLarge);
        assert_eq!(step(Mode::ExtraLarge, 1), Mode::ExtraLarge);
        assert_eq!(step(Mode::ExtraLarge, -1), Mode::Large);
        assert_eq!(step(Mode::Large, -1), Mode::Medium);
        assert_eq!(step(Mode::Medium, -1), Mode::Small);
        assert_eq!(step(Mode::Small, -1), Mode::Details);
        assert_eq!(step(Mode::Details, -1), Mode::Details);
        assert_eq!(step(Mode::Details, 4), Mode::ExtraLarge);
        assert_eq!(step(Mode::Large, -2), Mode::Small);
        let mut carry = 0;
        assert_eq!(take_notches(&mut carry, 80), 0);
        assert_eq!(take_notches(&mut carry, 50), 1);
        assert_eq!(carry, 10);
        // Toward zero, same as the details wheel. -110 is not yet a notch; -120 is.
        assert_eq!(take_notches(&mut carry, -130), -1);
        assert_eq!(carry, 0);
    }

    /// Centre a picture that already fits. Used only to show the label does not follow it.
    fn centre_in_box(edge: i32, img_w: i32, img_h: i32) -> (i32, i32, i32, i32) {
        let w = img_w.min(edge);
        let h = img_h.min(edge);
        ((edge - w) / 2, (edge - h) / 2, w, h)
    }

    #[test]
    fn label_y_is_independent_of_the_drawn_image_size() {
        let cell_y = 40;
        let pad = 8;
        let icon = 96;
        let gap = 6;
        let label = label_top(cell_y, pad, icon, gap);
        assert_eq!(label, cell_y + pad + icon + gap);
        let (box_x, box_y) = icon_box_origin(10, cell_y, 144, pad, icon);
        assert_eq!((box_x, box_y), (10 + (144 - 96) / 2, cell_y + pad));
        // A 16 px glyph and a wide thumbnail sit at different places in the box.
        let small = centre_in_box(icon, 16, 16);
        let wide = centre_in_box(icon, 96, 32);
        assert_ne!(small.1, wide.1);
        assert!(small.3 < wide.3);
        // The name starts at the box bottom plus the gap, for both pictures.
        assert_eq!(label_top(cell_y, pad, icon, gap), label);
        assert_eq!(box_y + icon + gap, label);
        assert!(box_y + small.1 + small.3 <= label);
        assert!(box_y + wide.1 + wide.3 <= label);
        // Medium and extra-large use the same rule with their own box.
        assert_eq!(label_top(0, 8, 48, 4), 8 + 48 + 4);
        assert_eq!(label_top(0, 8, 256, 8), 8 + 256 + 8);
        let tiny = centre_in_box(256, 16, 16);
        let full = centre_in_box(256, 256, 256);
        assert_eq!(label_top(0, 8, 256, 8), 8 + 256 + 8);
        assert_ne!(tiny.1 + tiny.3, full.1 + full.3);
    }

    #[test]
    fn icon_page_lands_on_the_visible_row_then_the_next_page() {
        // 4 columns, 3 fully visible rows. Focus on row 0 column 1 moves to row 2, same column.
        assert_eq!(page_item(1, 0, 40, 4, 3, true), 9);
        assert_eq!(reveal_top(9, 0, 40, 4, 3), 0);
        // Already on that edge: one page of rows, focus on the new bottom row, same column.
        assert_eq!(page_item(9, 0, 40, 4, 3, true), 17);
        assert_eq!(reveal_top(17, 0, 40, 4, 3), 8);
        // 10 items, 2 fully visible rows. The third item-row is not fully visible, so it is not the edge.
        assert_eq!(page_item(0, 0, 10, 4, 2, true), 4);
        assert_ne!(page_item(0, 0, 10, 4, 2, true), 8);
        // Next page clamps the column onto the short last row.
        assert_eq!(page_item(5, 0, 10, 4, 2, true), 9);
        assert_eq!(reveal_top(9, 0, 10, 4, 2), 4);
        // Page Up mirror, and the tail stays put.
        assert_eq!(page_item(9, 4, 10, 4, 2, false), 5);
        assert_eq!(page_item(5, 4, 10, 4, 2, false), 1);
        let rows = 10usize;
        let full = 3usize;
        let top = (rows - full) * 4;
        assert_eq!(page_item(top + 1, top, 40, 4, full, true), 37);
        assert_eq!(page_item(37, top, 40, 4, full, true), 37);
    }

    #[test]
    fn a_mode_change_keeps_the_focus_item_on_screen() {
        // 100 items, 5 columns, 3 fully visible rows. Focus 73 is row 14.
        let top = top_for_focus(73, 100, 5, 3);
        assert_eq!(top, 70);
        let focus_row = 73 / 5;
        let top_row = top / 5;
        assert!(focus_row >= top_row && focus_row < top_row + 3);
        // The last item stays on the last page instead of scrolling past the end.
        let last = top_for_focus(98, 100, 5, 3);
        assert_eq!(last, 85);
        assert!(98 >= last && 98 < last + 15);
        assert_eq!(top_for_focus(0, 100, 5, 3), 0);
        assert_eq!(top_for_focus(3, 0, 4, 2), 0);
    }

    #[test]
    fn one_grid_row_blits_and_a_page_does_not() {
        let one = scroll_delta(0, 4, 4, 160, 800, 640, 2, None);
        assert!(matches!(one, ScrollPaint::Blit(_)), "{one:?}");
        let page = scroll_delta(0, 16, 4, 160, 800, 640, 2, None);
        assert!(matches!(page, ScrollPaint::Full(FullReason::Jump)), "{page:?}");
        let skew = scroll_delta(1, 5, 4, 160, 800, 640, 2, None);
        assert!(matches!(skew, ScrollPaint::Full(FullReason::Unaligned)));
        // 700 px body, 160 px cells: a 4-row jump leaves only a partial cell, so the
        // scrollbar page moves 3 rows and a full cell row stays to be blitted.
        assert_eq!(page_step(700, 160), 3);
        let kept = scroll_delta(0, 3 * 4, 4, 160, 800, 700, 2, None);
        assert!(matches!(kept, ScrollPaint::Blit(_)), "{kept:?}");
        assert_eq!(from_shell(4, 16), Some(Mode::Details));
        assert_eq!(from_shell(2, 16), Some(Mode::Small));
        assert_eq!(from_shell(1, 48), Some(Mode::Medium));
        assert_eq!(from_shell(1, 96), Some(Mode::Large));
        assert_eq!(from_shell(1, 0), Some(Mode::Large));
        assert_eq!(from_shell(1, 72), Some(Mode::Large));
        assert_eq!(from_shell(5, 256), Some(Mode::ExtraLarge));
        assert_eq!(from_shell(3, 16), None);
        assert_eq!(from_shell(6, 48), None);
        assert_eq!(from_shell(8, 32), None);
        assert_eq!(parse("Extra-Large"), Some(Mode::ExtraLarge));
        assert_eq!(crate::LIST_ICON_GAP_DIP, 8);
        assert_eq!(crate::LIST_PAD_X_DIP, 12);
    }

    #[test]
    fn a_shrink_visits_only_the_remaining_cells_and_the_extra_slot_is_empty() {
        let columns = 4;
        let old_count = 4;
        let new_count = 3;
        let seen = visible_range(0, 400, 160, columns, new_count);
        let visits: Vec<usize> = (seen.start..seen.end).collect();
        assert_eq!(visits, vec![0, 1, 2]);
        assert_eq!(visits.len(), new_count);
        let empty = vacated(old_count, new_count, 0, columns, 400, 160);
        assert_eq!(empty, vec![3]);
        assert!(!visits.contains(&3));
        let grid = layout(Mode::Large, 96, 800, new_count);
        assert_eq!(grid.count, new_count);
        assert!(cell_rect(3, 0, &grid, 800, 400).is_none());
        let slot = slot_rect(3, 0, columns, grid.cell_w, grid.cell_h, 800, 400).expect("empty slot");
        assert!(slot.right > slot.left && slot.bottom > slot.top);
        let old_names = vec!["four".into(), "one".into(), "three".into(), "two".into()];
        let new_names = vec!["four".into(), "three".into(), "two".into()];
        let plan = super::super::delta::paint_plan(&old_names, &new_names, 0, 0, 8, &[]);
        assert!(!plan.full);
        assert!(!plan.rows.contains(&3));
        assert!(plan.rows.iter().all(|index| *index < new_count));
        // Details and list use one column. The row past the new count is the empty slot.
        let detail = visible_range(0, 800, 28, 1, 6);
        assert_eq!(detail.end - detail.start, 6);
        assert!(!((detail.start..detail.end).contains(&6)));
        assert_eq!(vacated(7, 6, 0, 1, 800, 28), vec![6]);
        let row = slot_rect(6, 0, 1, 800, 28, 800, 800).expect("detail slot");
        assert_eq!(row.top, 6 * 28);
        // A tail that is scrolled off is not a slot to clear.
        assert!(vacated(100, 99, 0, columns, 320, 160).is_empty());
        // Small (tile) and medium use the same grid math.
        assert_eq!(vacated(8, 7, 0, layout(Mode::Small, 96, 800, 7).columns, 400, 28).len(), 1);
        assert_eq!(vacated(8, 7, 0, layout(Mode::Medium, 96, 800, 7).columns, 400, 104).len(), 1);
    }
}
