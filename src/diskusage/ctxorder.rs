//! Disk-usage window context-menu composition.
//!
//! The disk-usage window builds its own short menu. It does not include Explorer
//! shell items. The same two layouts are used for the folder tree and for the map:
//! a folder menu, and a file menu. Each has exactly two separators, never leading
//! or trailing.

/// A row in the planned disk-usage item menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Row {
    /// Open a file with the default app. File menu only.
    OpenDefault,
    OpenInMaguro,
    ShowInExplorer,
    CopyPath,
    Delete,
    Properties,
    Sep,
}

/// Folder menu: Open in Maguro, Show in Explorer, Copy path, sep, Delete, sep, Properties.
pub(crate) fn folder_menu() -> Vec<Row> {
    vec![
        Row::OpenInMaguro,
        Row::ShowInExplorer,
        Row::CopyPath,
        Row::Sep,
        Row::Delete,
        Row::Sep,
        Row::Properties,
    ]
}

/// File menu: Open, Open in Maguro, Show in Explorer, Copy path, sep, Delete, sep, Properties.
pub(crate) fn file_menu() -> Vec<Row> {
    vec![
        Row::OpenDefault,
        Row::OpenInMaguro,
        Row::ShowInExplorer,
        Row::CopyPath,
        Row::Sep,
        Row::Delete,
        Row::Sep,
        Row::Properties,
    ]
}

pub(crate) fn disk_item_menu(is_dir: bool) -> Vec<Row> {
    if is_dir { folder_menu() } else { file_menu() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seps(rows: &[Row]) -> Vec<usize> {
        rows.iter().enumerate().filter(|(_, r)| **r == Row::Sep).map(|(i, _)| i).collect()
    }

    fn assert_two_internal_seps(rows: &[Row]) {
        let s = seps(rows);
        assert_eq!(s.len(), 2, "{rows:?}");
        assert_ne!(s[0], 0);
        assert_ne!(s[1], rows.len() - 1);
        assert_ne!(rows.first(), Some(&Row::Sep));
        assert_ne!(rows.last(), Some(&Row::Sep));
        assert_eq!(rows.last(), Some(&Row::Properties));
    }

    #[test]
    fn folder_menu_is_open_show_copy_delete_properties_with_exactly_two_separators() {
        let rows = folder_menu();
        assert_eq!(
            rows,
            vec![
                Row::OpenInMaguro,
                Row::ShowInExplorer,
                Row::CopyPath,
                Row::Sep,
                Row::Delete,
                Row::Sep,
                Row::Properties,
            ]
        );
        assert_two_internal_seps(&rows);
        assert!(!rows.contains(&Row::OpenDefault));
    }

    #[test]
    fn file_menu_starts_with_open_then_matches_the_folder_tail() {
        let rows = file_menu();
        assert_eq!(
            rows,
            vec![
                Row::OpenDefault,
                Row::OpenInMaguro,
                Row::ShowInExplorer,
                Row::CopyPath,
                Row::Sep,
                Row::Delete,
                Row::Sep,
                Row::Properties,
            ]
        );
        assert_two_internal_seps(&rows);
        assert_eq!(&rows[1..], &folder_menu()[..]);
    }

    #[test]
    fn disk_item_menu_picks_the_folder_or_file_layout() {
        assert_eq!(disk_item_menu(true), folder_menu());
        assert_eq!(disk_item_menu(false), file_menu());
    }
}
