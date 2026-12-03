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

/// A gesture this list used to hand back to the app. Rename is handled here,
/// so this is false for every gesture the list receives today.
pub(crate) fn leaves_to_app(gesture: Gesture) -> bool {
    route(gesture) == Route::Fallback && matches!(gesture, Gesture::Rename)
}

pub(crate) fn route(gesture: Gesture) -> Route {
    match gesture {
        // Activate is handled here: double-click and Enter call the same
        // navigate and file-open paths as the Explorer list.
        // Right-click opens the shell menu from this selection. Copy, cut,
        // paste, delete, and drag-out use this selection and do not reach the
        // hidden Explorer list. Rename is an edit on this list: F2 does not
        // open the Explorer list or ask the hidden view to start `SVSI_EDIT`.
        Gesture::Rename => Route::Handle,
        Gesture::DragStart | Gesture::Delete | Gesture::Copy | Gesture::Cut | Gesture::Paste => Route::Handle,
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
        assert_eq!(route(Gesture::Rename), Route::Handle);
        assert!(!leaves_to_app(Gesture::Rename));
        assert_eq!(route(Gesture::DragStart), Route::Handle);
        assert!(!leaves_to_app(Gesture::DragStart));
        for gesture in [Gesture::Delete, Gesture::Copy, Gesture::Cut, Gesture::Paste] {
            assert_eq!(route(gesture), Route::Handle, "{gesture:?}");
            assert!(!leaves_to_app(gesture), "{gesture:?}");
        }
        assert!(!leaves_to_app(Gesture::Rename));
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
