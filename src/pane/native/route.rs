//! What the drawn list handles itself, and what falls back to Explorer.
//!
//! Hidden files follow Explorer: a hidden name is shown only when "show hidden
//! files" is on, and a name that is both hidden and system stays hidden.

use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_SYSTEM};

/// A gesture the list window can receive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Gesture {
    RightClick,
    DragStart,
    Rename,
    Activate,
    Delete,
    Copy,
    Cut,
    Paste,
    SelectAll,
    TypeToFind,
    Scroll,
    Header,
    Wheel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Route {
    /// Open this folder in the Explorer list and let it take the next action.
    Fallback,
    /// The drawn list handles it.
    Handle,
}

/// Copy, cut, paste, rename, and delete stay with the app handler. The
/// keyboard does not open the Explorer list for them.
pub(crate) fn leaves_to_app(gesture: Gesture) -> bool {
    const APP: [Gesture; 5] = [Gesture::Rename, Gesture::Delete, Gesture::Copy, Gesture::Cut, Gesture::Paste];
    APP.contains(&gesture) && route(gesture) == Route::Fallback
}

pub(crate) fn route(gesture: Gesture) -> Route {
    match gesture {
        // Activate is handled here: double-click and Enter call the same
        // navigate and file-open paths as the Explorer list.
        // Right-click opens the shell menu from this selection. Select-all and
        // type-to-find are handled here. Copy, cut, paste, rename, and delete
        // stay with the app key handler; the keyboard does not open the
        // Explorer list for them.
        Gesture::DragStart | Gesture::Rename | Gesture::Delete | Gesture::Copy | Gesture::Cut | Gesture::Paste => Route::Fallback,
        Gesture::RightClick => Route::Handle,
        Gesture::SelectAll | Gesture::TypeToFind => Route::Handle,
        Gesture::Scroll | Gesture::Header | Gesture::Wheel | Gesture::Activate => Route::Handle,
    }
}

/// Same rule as the Explorer list: hidden+system stays hidden.
pub(crate) fn row_visible(attrs: u32, show_hidden: bool) -> bool {
    let hidden = attrs & FILE_ATTRIBUTE_HIDDEN.0 != 0;
    let system = attrs & FILE_ATTRIBUTE_SYSTEM.0 != 0;
    if hidden && system {
        return false;
    }
    !hidden || show_hidden
}

/// Filtered view order with hidden rows removed. `order` is listing indexes.
pub(crate) fn shown_rows(attrs_of: impl Fn(u32) -> Option<u32>, order: &[u32], show_hidden: bool) -> Vec<u32> {
    order.iter().copied().filter(|&index| attrs_of(index).is_some_and(|attrs| row_visible(attrs, show_hidden))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_routing_matches_the_unsupported_set() {
        let fallback = [
            Gesture::DragStart,
            Gesture::Rename,
            Gesture::Delete,
            Gesture::Copy,
            Gesture::Cut,
            Gesture::Paste,
        ];
        for gesture in fallback {
            assert_eq!(route(gesture), Route::Fallback, "{gesture:?}");
        }
        assert_eq!(route(Gesture::SelectAll), Route::Handle);
        assert_eq!(route(Gesture::TypeToFind), Route::Handle);
        assert_eq!(route(Gesture::Scroll), Route::Handle);
        assert_eq!(route(Gesture::Header), Route::Handle);
        assert_eq!(route(Gesture::Wheel), Route::Handle);
        assert_eq!(route(Gesture::Activate), Route::Handle);
        assert_eq!(route(Gesture::RightClick), Route::Handle);
    }

    #[test]
    fn hidden_and_system_rows_follow_explorer() {
        let hidden = FILE_ATTRIBUTE_HIDDEN.0;
        let system = FILE_ATTRIBUTE_SYSTEM.0;
        assert!(row_visible(0, false));
        assert!(row_visible(system, false));
        assert!(!row_visible(hidden, false));
        assert!(row_visible(hidden, true));
        assert!(!row_visible(hidden | system, false));
        assert!(!row_visible(hidden | system, true));
        let order = [0, 1, 2, 3];
        let attrs = |index: u32| match index {
            0 => Some(0),
            1 => Some(hidden),
            2 => Some(hidden | system),
            _ => Some(system),
        };
        assert_eq!(shown_rows(attrs, &order, false), vec![0, 3]);
        assert_eq!(shown_rows(attrs, &order, true), vec![0, 1, 3]);
    }
}
