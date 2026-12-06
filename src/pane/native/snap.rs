//! Folder-view columns, sort, and grouping for the drawn list.
//!
//! The text is the same `guid/pid=width;guid/pid=dir` string `folder-views.json`
//! already stores. Only Name, Date modified, Type, and Size are drawn. Any other
//! property stays in the string until the user edits a width or the sort.

use windows::Win32::Foundation::PROPERTYKEY;

use super::group::{self, GroupSpec};
use super::layout::{self, COLUMNS};
use super::model::{Column, Direction, FolderPlacement, SortSpec};
use crate::{cols_text, folderview, parse_cols};

pub(crate) fn column_id(column: Column) -> &'static str {
    match column {
        Column::Name => "name",
        Column::DateModified => "date",
        Column::Type => "type",
        Column::Size => "size",
    }
}

pub(crate) fn column_from_id(id: &str) -> Option<Column> {
    match id.trim().to_ascii_lowercase().as_str() {
        "name" => Some(Column::Name),
        "date" | "modified" | "date-modified" => Some(Column::DateModified),
        "type" => Some(Column::Type),
        "size" => Some(Column::Size),
        _ => None,
    }
}

pub(crate) fn key_of(column: Column) -> PROPERTYKEY {
    match column {
        Column::Name => folderview::PKEY_ItemNameDisplay,
        Column::DateModified => folderview::PKEY_DateModified,
        Column::Type => folderview::PKEY_ItemTypeText,
        Column::Size => folderview::PKEY_Size,
    }
}

pub(crate) fn column_of(key: &PROPERTYKEY) -> Option<Column> {
    let same = |column: Column| {
        let have = key_of(column);
        key.fmtid == have.fmtid && key.pid == have.pid
    };
    COLUMNS.into_iter().find(|column| same(*column))
}

/// Put a stored column string on the drawn columns.
///
/// Widths are the stored pixel widths. Columns this list cannot draw are skipped
/// here and kept by [`live_columns`] until the user changes a width or the sort.
/// An empty sort leaves `sort` alone, matching a details string with no sort section.
/// Returns whether the sort column or direction changed.
pub(crate) fn apply_columns(widths: &mut [i32; 4], shown: &mut Vec<Column>, sort: &mut SortSpec, text: &str) -> bool {
    let (cols, sort_cols) = parse_cols(text);
    if cols.is_empty() {
        return false;
    }
    let mut next = Vec::new();
    for (key, width) in cols {
        let Some(column) = column_of(&key) else { continue };
        if width > 0 {
            widths[layout::col_index(column)] = width as i32;
        }
        if !next.contains(&column) {
            next.push(column);
        }
    }
    if !next.is_empty() {
        *shown = next;
    }
    let Some((key, dir)) = sort_cols.into_iter().next() else { return false };
    let Some(column) = column_of(&key) else { return false };
    let direction = if dir >= 0 { Direction::Ascending } else { Direction::Descending };
    let changed = sort.column != column || sort.direction != direction;
    if changed {
        sort.column = column;
        sort.direction = direction;
    }
    changed
}

pub(crate) fn text_from_shown(shown: &[Column], widths: &[i32; 4], sort: Option<SortSpec>) -> String {
    let cols: Vec<(PROPERTYKEY, u32)> = shown
        .iter()
        .map(|column| (key_of(*column), widths[layout::col_index(*column)].max(0) as u32))
        .collect();
    let sort = sort
        .map(|spec| {
            let dir = if spec.direction == Direction::Ascending { 1 } else { -1 };
            vec![(key_of(spec.column), dir)]
        })
        .unwrap_or_default();
    cols_text(&cols, &sort)
}

/// Column text to compare with the stored snap.
///
/// Until the user drags a width or clicks a header, this is the stored string, so a
/// programmatic apply is not a new edit and unknown properties are not dropped.
pub(crate) fn live_columns(applied: &str, shown: &[Column], widths: &[i32; 4], sort: SortSpec, columns_dirty: bool, sort_dirty: bool) -> String {
    if !columns_dirty && !sort_dirty {
        return applied.to_string();
    }
    let mut columns = applied.to_string();
    if columns_dirty {
        let probe = text_from_shown(shown, widths, None);
        if let Some(next) = folderview::capture_columns(applied, &probe) {
            columns = next;
        }
    }
    if sort_dirty {
        columns = with_sort(&columns, sort);
    }
    columns
}

pub(crate) fn with_sort(columns: &str, sort: SortSpec) -> String {
    let (cols, _) = parse_cols(columns);
    let dir = if sort.direction == Direction::Ascending { 1 } else { -1 };
    cols_text(&cols, &[(key_of(sort.column), dir)])
}

/// Group text for the snap. `echo` is a stored value this list could not draw.
pub(crate) fn live_group(spec: GroupSpec, echo: Option<&str>) -> Option<String> {
    Some(echo.map(|text| text.to_string()).unwrap_or_else(|| group::to_group_text(spec)))
}

/// Apply a stored group when it round-trips. An unknown property is echoed, not cleared.
pub(crate) fn assign_group(spec: &mut GroupSpec, echo: &mut Option<String>, text: &str) {
    if text.is_empty() {
        *spec = GroupSpec::default();
        *echo = None;
        return;
    }
    let parsed = group::from_group_text(text);
    if group::to_group_text(parsed) == text {
        *spec = parsed;
        *echo = None;
    } else {
        *echo = Some(text.to_string());
    }
}

/// Column and direction from a stored folder view. Folders stay above files.
/// `folder-views.json` records only the column and the direction.
pub(crate) fn sort_of(column: Column, direction: Direction) -> SortSpec {
    SortSpec { column, direction, folders: FolderPlacement::AlwaysFirst }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::folderview::default_details_columns;

    #[test]
    fn builtin_details_columns_round_trip_without_type_or_sort() {
        let text = default_details_columns();
        let mut widths = [0; 4];
        let mut shown = Vec::new();
        let mut sort = SortSpec::default();
        assert!(!apply_columns(&mut widths, &mut shown, &mut sort, &text));
        assert_eq!(shown, vec![Column::Name, Column::DateModified, Column::Size]);
        assert_eq!(widths[layout::col_index(Column::Name)], 280);
        assert_eq!(widths[layout::col_index(Column::DateModified)], 160);
        assert_eq!(widths[layout::col_index(Column::Size)], 90);
        assert_eq!(sort.column, Column::Name);
        let back = text_from_shown(&shown, &widths, None);
        assert_eq!(back, text);
        assert_eq!(live_columns(&text, &shown, &widths, sort, false, false), text);
    }

    #[test]
    fn a_reordered_shown_list_stays_out_of_the_stored_string_until_a_width_edit() {
        // The column string's order is what the embedded list applies with SetColumns.
        // A native reorder therefore stays in `shown` for this session. Writing it back
        // would rebuild the hosted list. Width edits still patch the stored order.
        let text = default_details_columns();
        let mut widths = layout::WIDTH_96;
        let mut shown = Vec::new();
        let mut sort = SortSpec::default();
        assert!(!apply_columns(&mut widths, &mut shown, &mut sort, &text));
        shown = vec![Column::Size, Column::Name, Column::DateModified];
        assert_eq!(live_columns(&text, &shown, &widths, sort, false, false), text);
        let probe = text_from_shown(&shown, &widths, None);
        let (cols, _) = parse_cols(&probe);
        assert_eq!(cols[0].0.pid, key_of(Column::Size).pid);
        assert_eq!(cols[1].0.pid, key_of(Column::Name).pid);
        assert!(folderview::capture_columns(&text, &probe).is_none());
    }

    #[test]
    fn a_saved_width_order_and_sort_round_trip() {
        let date = key_of(Column::DateModified);
        let name = key_of(Column::Name);
        let size = key_of(Column::Size);
        let text = cols_text(&[(size, 220), (name, 410), (date, 180)], &[(date, -1)]);
        let mut widths = layout::WIDTH_96;
        let mut shown = COLUMNS.to_vec();
        let mut sort = SortSpec::default();
        assert!(apply_columns(&mut widths, &mut shown, &mut sort, &text));
        assert_eq!(shown, vec![Column::Size, Column::Name, Column::DateModified]);
        assert_eq!(widths[layout::col_index(Column::Size)], 220);
        assert_eq!(widths[layout::col_index(Column::Name)], 410);
        assert_eq!(sort, sort_of(Column::DateModified, Direction::Descending));
        assert_eq!(sort.folders, FolderPlacement::AlwaysFirst);
        assert_eq!(text_from_shown(&shown, &widths, Some(sort)), text);
    }

    #[test]
    fn width_edits_keep_unknown_columns_and_ignore_slop() {
        let name = key_of(Column::Name);
        let date = key_of(Column::DateModified);
        let size = key_of(Column::Size);
        let custom = PROPERTYKEY { fmtid: name.fmtid, pid: 99 };
        let stored = cols_text(&[(name, 280), (custom, 50), (date, 160), (size, 90)], &[(name, 1)]);
        let mut widths = [280, 160, 140, 90];
        let shown = vec![Column::Name, Column::DateModified, Column::Size];
        widths[0] = 282;
        let sort = SortSpec::default();
        assert_eq!(live_columns(&stored, &shown, &widths, sort, true, false), stored);
        widths[0] = 360;
        let live = live_columns(&stored, &shown, &widths, sort, true, false);
        let (cols, sort_cols) = parse_cols(&live);
        assert_eq!(cols.len(), 4);
        assert_eq!(cols[1].0.pid, 99);
        assert_eq!(cols[1].1, 50);
        assert_eq!(cols[0].1, 360);
        assert_eq!(sort_cols, vec![(name, 1)]);
        let resorted = live_columns(&stored, &shown, &widths, sort_of(Column::Size, Direction::Descending), true, true);
        let (_, sort_cols) = parse_cols(&resorted);
        assert_eq!(sort_cols, vec![(key_of(Column::Size), -1)]);
        assert!(resorted.contains(&format!("{:?}/99=50", custom.fmtid)));
    }

    #[test]
    fn group_text_uses_the_shell_property_shape() {
        let spec = GroupSpec { key: group::GroupKey::Type, dir: group::GroupDir::Asc };
        let text = group::to_group_text(spec);
        assert_eq!(group::from_group_text(&text), spec);
        let mut slot = GroupSpec::default();
        let mut echo = None;
        assign_group(&mut slot, &mut echo, &text);
        assert_eq!(slot, spec);
        assert!(echo.is_none());
        assert_eq!(live_group(slot, echo.as_deref()).as_deref(), Some(text.as_str()));
        assign_group(&mut slot, &mut echo, "not-a-group");
        assert_eq!(echo.as_deref(), Some("not-a-group"));
        assert_eq!(live_group(slot, echo.as_deref()).as_deref(), Some("not-a-group"));
    }
}
