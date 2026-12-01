//! Details-view geometry. Pure functions: no window, no disk.
//!
//! Widths match Explorer's details columns at 96 DPI (name 280, date 160,
//! type 140, size 90) and scale with the window DPI. A paint draws the
//! visible rows plus one.

use super::model::{Column, Direction, SortSpec};
use crate::{blend, px, ACCENT, BG_DARK, BG_LIGHT, CARD_DARK, CARD_LIGHT, FONT_PX, LINE_DARK, LINE_LIGHT, SUB_DARK, SUB_LIGHT, TEXT_DARK, TEXT_LIGHT};

/// Colours for one theme. Hover and focus are an accent tint, not a solid accent fill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ListColors {
    pub bg: u32,
    pub header: u32,
    pub text: u32,
    pub sub: u32,
    pub line: u32,
    pub hover: u32,
    pub focus: u32,
    pub accent: u32,
}

pub(crate) fn list_colors(dark: bool) -> ListColors {
    let (bg, header, text, sub, line, mix) = if dark {
        (BG_DARK, CARD_DARK, TEXT_DARK, SUB_DARK, LINE_DARK, 0.22f32)
    } else {
        (BG_LIGHT, CARD_LIGHT, TEXT_LIGHT, SUB_LIGHT, LINE_LIGHT, 0.16f32)
    };
    ListColors {
        bg,
        header,
        text,
        sub,
        line,
        hover: blend(bg, ACCENT, mix),
        focus: blend(bg, ACCENT, mix + 0.06),
        accent: ACCENT,
    }
}

/// Explorer details widths at 96 DPI, in the column order Name, Date, Type, Size.
pub(crate) const WIDTH_96: [i32; 4] = [280, 160, 140, 90];
/// Row body at 96 DPI. The 16px stock icon plus padding fits in this.
pub(crate) const ROW_DIP: i32 = 22;
/// Header at 96 DPI.
pub(crate) const HEADER_DIP: i32 = 26;
/// Minimum column width at 96 DPI.
pub(crate) const MIN_COL_DIP: i32 = 40;
/// Divider hit slop at 96 DPI, total width (half on each side of the line).
pub(crate) const DIVIDER_DIP: i32 = 8;
/// Hover highlight corner radius at 96 DPI.
pub(crate) const RADIUS_DIP: i32 = 8;

pub(crate) const COLUMNS: [Column; 4] = [Column::Name, Column::DateModified, Column::Type, Column::Size];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Metrics {
    pub dpi: i32,
    pub row_h: i32,
    pub header_h: i32,
    pub icon: i32,
    pub pad_x: i32,
    pub radius: i32,
    pub divider: i32,
    pub min_col: i32,
    pub font_dip: i32,
}

pub(crate) fn metrics(dpi: i32) -> Metrics {
    let dpi = dpi.max(96);
    Metrics {
        dpi,
        row_h: px(dpi, ROW_DIP).max(1),
        header_h: px(dpi, HEADER_DIP).max(1),
        icon: px(dpi, 16).max(1),
        pad_x: px(dpi, 6).max(1),
        radius: px(dpi, RADIUS_DIP).max(1),
        divider: px(dpi, DIVIDER_DIP).max(4),
        min_col: px(dpi, MIN_COL_DIP).max(1),
        font_dip: FONT_PX,
    }
}

pub(crate) fn default_widths(dpi: i32) -> [i32; 4] {
    let dpi = dpi.max(96);
    WIDTH_96.map(|w| px(dpi, w).max(1))
}

pub(crate) fn col_index(column: Column) -> usize {
    COLUMNS.iter().position(|c| *c == column).unwrap_or(0)
}

pub(crate) fn col_left(widths: &[i32; 4], index: usize) -> i32 {
    widths[..index.min(4)].iter().sum()
}

pub(crate) fn content_width(widths: &[i32; 4]) -> i32 {
    widths.iter().sum()
}

/// Rows `[start, end)` to paint. `end` is one past the last painted row,
/// including the extra row past the visible ones.
pub(crate) fn visible_band(top: usize, body_h: i32, row_h: i32, count: usize) -> (usize, usize) {
    if count == 0 || row_h <= 0 || body_h <= 0 {
        let start = top.min(count);
        return (start, start);
    }
    let shown = (body_h as usize).div_ceil(row_h as usize).saturating_add(1);
    let start = top.min(count);
    let end = start.saturating_add(shown).min(count);
    (start, end)
}

/// Fully visible body rows. At least one when the body is shorter than a row.
pub(crate) fn page_rows(body_h: i32, row_h: i32) -> usize {
    if row_h <= 0 {
        return 1;
    }
    ((body_h.max(0) / row_h) as usize).max(1)
}

pub(crate) fn clamp_top(top: usize, count: usize, page: usize) -> usize {
    let max = count.saturating_sub(page.max(1));
    top.min(max)
}

/// Top row after a re-sort. `anchor` is the listing index that was at the top.
pub(crate) fn anchor_row(rows: &[u32], anchor: Option<u32>, page: usize) -> usize {
    let count = rows.len();
    if count == 0 {
        return 0;
    }
    let raw = match anchor {
        Some(id) => rows.iter().position(|&row| row == id).unwrap_or(0),
        None => 0,
    };
    clamp_top(raw, count, page)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Hit {
    None,
    Header(Column),
    /// Right edge of this column.
    Divider(usize),
    /// Index into the filtered view, not the listing.
    Row(usize),
}

pub(crate) fn hit_test(x: i32, y: i32, scroll_x: i32, top: usize, m: &Metrics, widths: &[i32; 4], count: usize) -> Hit {
    if x < 0 || y < 0 {
        return Hit::None;
    }
    let content_x = x.saturating_add(scroll_x);
    if y < m.header_h {
        return header_hit(content_x, m, widths);
    }
    if m.row_h <= 0 || count == 0 {
        return Hit::None;
    }
    let row = top.saturating_add(((y - m.header_h) / m.row_h) as usize);
    if row < count { Hit::Row(row) } else { Hit::None }
}

fn header_hit(content_x: i32, m: &Metrics, widths: &[i32; 4]) -> Hit {
    if content_x < 0 {
        return Hit::None;
    }
    let slop = (m.divider / 2).max(1);
    let mut x = 0i32;
    for (i, width) in widths.iter().copied().enumerate() {
        let right = x.saturating_add(width);
        if content_x >= right.saturating_sub(slop) && content_x < right.saturating_add(slop) {
            return Hit::Divider(i);
        }
        if content_x >= x && content_x < right {
            return Hit::Header(COLUMNS[i]);
        }
        x = right;
    }
    Hit::None
}

pub(crate) fn resize_width(width: i32, min_col: i32) -> i32 {
    width.max(min_col)
}

/// Widest sample plus padding, and at least `min_col`.
pub(crate) fn fitted_width(header: i32, cells: &[i32], pad: i32, min_col: i32) -> i32 {
    let widest = cells.iter().copied().max().unwrap_or(0).max(header);
    widest.saturating_add(pad).max(min_col)
}

pub(crate) fn clamp_hscroll(x: i32, content: i32, view: i32) -> i32 {
    let max = (content - view).max(0);
    x.clamp(0, max)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Move {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cursor {
    pub focus: usize,
    pub top: usize,
}

pub(crate) fn move_cursor(cur: Cursor, count: usize, page: usize, mv: Move) -> Cursor {
    if count == 0 {
        return Cursor { focus: 0, top: 0 };
    }
    let page = page.max(1);
    let last = count - 1;
    let focus = match mv {
        Move::Up => cur.focus.saturating_sub(1),
        Move::Down => (cur.focus + 1).min(last),
        Move::PageUp => cur.focus.saturating_sub(page),
        Move::PageDown => (cur.focus + page).min(last),
        Move::Home => 0,
        Move::End => last,
    };
    let top = reveal(focus, cur.top, page, count);
    Cursor { focus, top }
}

pub(crate) fn reveal(focus: usize, top: usize, page: usize, count: usize) -> usize {
    if count == 0 {
        return 0;
    }
    let page = page.max(1).min(count);
    let focus = focus.min(count - 1);
    let top = if focus < top {
        focus
    } else if focus >= top.saturating_add(page) {
        focus + 1 - page
    } else {
        top
    };
    clamp_top(top, count, page)
}

/// One notch of a standard wheel is 120. High-resolution wheels add less.
pub(crate) const WHEEL_DELTA: i32 = 120;
/// `lines` is negative when the system setting is "one screen".
pub(crate) fn wheel_rows(carry: &mut i32, delta: i32, lines: i32) -> i32 {
    if lines < 0 {
        *carry = 0;
        return if delta > 0 { -1 } else if delta < 0 { 1 } else { 0 };
    }
    *carry = carry.saturating_add(delta);
    let notches = *carry / WHEEL_DELTA;
    *carry -= notches * WHEEL_DELTA;
    -notches * lines.max(0)
}

pub(crate) fn first_direction(column: Column) -> Direction {
    match column {
        Column::DateModified | Column::Size => Direction::Descending,
        Column::Name | Column::Type => Direction::Ascending,
    }
}

pub(crate) fn next_sort(cur: SortSpec, clicked: Column) -> SortSpec {
    let direction = if cur.column == clicked { flip(cur.direction) } else { first_direction(clicked) };
    SortSpec { column: clicked, direction, folders: cur.folders }
}

fn flip(direction: Direction) -> Direction {
    match direction {
        Direction::Ascending => Direction::Descending,
        Direction::Descending => Direction::Ascending,
    }
}

/// Restoring a shell scroll position is cheap only for a real list-view of a modest size.
pub(crate) fn shell_scroll_is_cheap(list_view: bool, count: i32) -> bool {
    list_view && count > 0 && count <= 4096
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sort_name() -> SortSpec {
        SortSpec::default()
    }

    #[test]
    fn widths_and_row_height_scale_from_96_to_144() {
        assert_eq!(default_widths(96), WIDTH_96);
        assert_eq!(default_widths(144), [420, 240, 210, 135]);
        let a = metrics(96);
        let b = metrics(144);
        assert_eq!(a.row_h, ROW_DIP);
        assert_eq!(b.row_h, ROW_DIP * 144 / 96);
        assert_eq!(a.header_h, HEADER_DIP);
        assert_eq!(b.header_h, HEADER_DIP * 144 / 96);
        assert_eq!(a.font_dip, FONT_PX);
        assert_eq!(b.radius, crate::px(144, RADIUS_DIP));
        assert_ne!(a.row_h, b.row_h);
        assert_eq!(metrics(80).dpi, 96);
    }

    #[test]
    fn visible_band_is_the_window_plus_one_row() {
        assert_eq!(visible_band(0, 100, 20, 1000), (0, 6));
        assert_eq!(visible_band(50, 100, 20, 1000), (50, 56));
        assert_eq!(visible_band(998, 100, 20, 1000), (998, 1000));
        assert_eq!(visible_band(0, 0, 20, 10), (0, 0));
        assert_eq!(visible_band(3, 40, 20, 0), (0, 0));
    }

    #[test]
    fn hit_test_covers_header_divider_and_scrolled_rows() {
        let m = metrics(96);
        let w = default_widths(96);
        assert_eq!(hit_test(8, 4, 0, 0, &m, &w, 100), Hit::Header(Column::Name));
        assert_eq!(hit_test(280, 4, 0, 0, &m, &w, 100), Hit::Divider(0));
        assert_eq!(hit_test(280 + 160, 8, 0, 0, &m, &w, 100), Hit::Divider(1));
        assert_eq!(hit_test(280 + 80, 8, 0, 0, &m, &w, 100), Hit::Header(Column::DateModified));
        assert_eq!(hit_test(280 + 160 + 70, 4, 0, 0, &m, &w, 100), Hit::Header(Column::Type));
        assert_eq!(hit_test(280 + 160 + 140 + 20, 4, 0, 0, &m, &w, 100), Hit::Header(Column::Size));
        let body = m.header_h + 3;
        assert_eq!(hit_test(10, body, 0, 0, &m, &w, 100), Hit::Row(0));
        assert_eq!(hit_test(10, body + m.row_h, 0, 40, &m, &w, 100), Hit::Row(41));
        assert_eq!(hit_test(10, body, 200, 0, &m, &w, 100), Hit::Row(0));
        assert_eq!(hit_test(10, 4, 200, 0, &m, &w, 100), Hit::Header(Column::Name));
        assert_eq!(hit_test(100, 4, 200, 0, &m, &w, 100), Hit::Header(Column::DateModified));
        assert_eq!(hit_test(10, body, 0, 0, &m, &w, 0), Hit::None);

        let m144 = metrics(144);
        let w144 = default_widths(144);
        assert_eq!(hit_test(12, 6, 0, 0, &m144, &w144, 10), Hit::Header(Column::Name));
        assert_eq!(hit_test(420, 6, 0, 0, &m144, &w144, 10), Hit::Divider(0));
        assert_eq!(hit_test(8, m144.header_h + 2, 0, 7, &m144, &w144, 20), Hit::Row(7));
    }

    #[test]
    fn fitted_width_uses_the_widest_cell_and_the_minimum() {
        assert_eq!(fitted_width(40, &[10, 80, 20], 8, 48), 88);
        assert_eq!(fitted_width(10, &[4], 2, 48), 48);
        assert_eq!(fitted_width(30, &[], 4, 10), 34);
    }

    #[test]
    fn scroll_position_is_kept_across_resort() {
        let rows: Vec<u32> = (0..10).collect();
        let anchor = Some(rows[3]);
        let resorted = vec![9, 8, 7, 3, 2, 1, 0, 4, 5, 6];
        let top = anchor_row(&resorted, anchor, 4);
        assert_eq!(resorted[top], 3);
        assert_eq!(anchor_row(&resorted, Some(3), 4), 3);
        assert_eq!(anchor_row(&rows, None, 4), 0);
        let end = anchor_row(&rows, Some(9), 4);
        assert_eq!(rows[end], 6);
        assert_eq!(anchor_row(&[], Some(1), 4), 0);
    }

    #[test]
    fn keys_and_wheel_move_the_cursor() {
        let cur = Cursor { focus: 10, top: 8 };
        assert_eq!(move_cursor(cur, 100, 5, Move::Up).focus, 9);
        assert_eq!(move_cursor(cur, 100, 5, Move::Down).focus, 11);
        assert_eq!(move_cursor(cur, 100, 5, Move::PageDown), Cursor { focus: 15, top: 11 });
        assert_eq!(move_cursor(cur, 100, 5, Move::Home), Cursor { focus: 0, top: 0 });
        assert_eq!(move_cursor(cur, 100, 5, Move::End).focus, 99);
        let mut carry = 0;
        assert_eq!(wheel_rows(&mut carry, 120, 3), -3);
        assert_eq!(carry, 0);
        assert_eq!(wheel_rows(&mut carry, 40, 3), 0);
        assert_eq!(wheel_rows(&mut carry, 80, 3), -3);
        assert_eq!(wheel_rows(&mut carry, 120, -1), -1);
        assert!(!shell_scroll_is_cheap(false, 10));
        assert!(shell_scroll_is_cheap(true, 10));
        assert!(!shell_scroll_is_cheap(true, 5000));
    }

    #[test]
    fn header_click_toggles_and_picks_explorers_first_direction() {
        let name = sort_name();
        let again = next_sort(name, Column::Name);
        assert_eq!(again.column, Column::Name);
        assert_eq!(again.direction, Direction::Descending);
        let date = next_sort(name, Column::DateModified);
        assert_eq!(date.direction, Direction::Descending);
        let size = next_sort(name, Column::Size);
        assert_eq!(size.direction, Direction::Descending);
        let flipped = next_sort(size, Column::Size);
        assert_eq!(flipped.direction, Direction::Ascending);
    }

    #[test]
    fn theme_colours_follow_tokens_and_tint_with_the_accent() {
        let light = list_colors(false);
        let dark = list_colors(true);
        assert_eq!(light.bg, BG_LIGHT);
        assert_eq!(light.header, CARD_LIGHT);
        assert_eq!(light.text, TEXT_LIGHT);
        assert_eq!(light.sub, SUB_LIGHT);
        assert_eq!(light.line, LINE_LIGHT);
        assert_eq!(dark.bg, BG_DARK);
        assert_eq!(dark.text, TEXT_DARK);
        assert_eq!(dark.line, LINE_DARK);
        assert_eq!(light.accent, ACCENT);
        assert_eq!(dark.accent, ACCENT);
        assert_eq!(light.hover, blend(BG_LIGHT, ACCENT, 0.16));
        assert_eq!(dark.hover, blend(BG_DARK, ACCENT, 0.22));
        assert_ne!(light.hover, ACCENT);
        assert_ne!(light.hover, light.bg);
        assert_ne!(light.bg, dark.bg);
    }
}
