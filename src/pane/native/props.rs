//! Which Properties sheet Alt+Enter asks for.
//!
//! The decision is pure: no shell calls, no attribute reads, and no change to
//! focus or the selection. One path is that item. Several paths are one
//! combined sheet. Nothing selected is the current folder, including a drive
//! root or a UNC path, passed through unchanged. A selection past
//! [`SELECTION_CAP`] is refused so the UI thread does not build a huge shell
//! data object. The shortcut table has no properties command; a chord that
//! table already owns is left for it.

/// Paths included in one sheet. One more selected row is a beep, not a
/// truncated sheet and not one sheet per file.
pub(crate) const SELECTION_CAP: usize = 1024;

const VK_RETURN: u16 = 0x0D;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    One(String),
    Many(Vec<String>),
    Folder(String),
    None,
}

/// `selected` is real paths already resolved by the list. Empty strings are
/// rows that could not give a path. `folder` is the pane's current path.
pub(crate) fn props_target(selected: &[String], folder: &str) -> Target {
    let mut paths = Vec::new();
    for path in selected {
        let path = path.trim();
        if path.is_empty() {
            continue;
        }
        if paths.len() == SELECTION_CAP {
            return Target::None;
        }
        paths.push(path.to_string());
    }
    match paths.len() {
        0 => {
            let folder = folder.trim();
            if folder.is_empty() { Target::None } else { Target::Folder(folder.to_string()) }
        }
        1 => Target::One(paths.pop().unwrap_or_default()),
        _ => Target::Many(paths),
    }
}

/// Alt from the keyboard state, from lParam bit 29, or from a posted Alt that
/// did not update `GetKeyState`.
pub(crate) fn alt_held(key_state: bool, context_bit: bool, tracked: bool) -> bool {
    key_state || context_bit || tracked
}

/// What happened to the posted Alt bit the list is remembering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AltEvent {
    KeyDown,
    KeyUp,
    FocusChange,
    SheetOpened,
}

/// Posted Alt stays set after a key-down this list sees. A key-up this list
/// sees, a focus change, or the Properties sheet opening replaces it with
/// clear. The sheet takes the key-up, so the bit must not outlive that call.
/// `tracked` is the bit stored before `event`.
pub(crate) fn tracked_alt_after(tracked: bool, event: AltEvent) -> bool {
    let down = matches!(event, AltEvent::KeyDown);
    let drop = matches!(event, AltEvent::KeyUp | AltEvent::FocusChange | AltEvent::SheetOpened);
    (tracked || down) && !drop
}

/// Plain Alt+Enter while the list itself has the key. Ctrl, Shift, a shortcut
/// already bound to this chord, the rename edit, a drag, and a live
/// type-to-find prefix are not this command.
pub(crate) fn wants_properties(vk: u16, ctrl: bool, alt: bool, shift: bool, rename_open: bool, drag: bool, type_to_find: bool, shortcut_owns: bool) -> bool {
    vk == VK_RETURN && alt && !ctrl && !shift && !rename_open && !drag && !type_to_find && !shortcut_owns
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_selected_is_the_current_folder_verbatim() {
        assert_eq!(props_target(&[], r"C:\work\sample"), Target::Folder(r"C:\work\sample".into()));
        assert_eq!(props_target(&[String::new(), "  ".into()], r"C:\"), Target::Folder(r"C:\".into()));
        assert_eq!(props_target(&[], r"\\server\share"), Target::Folder(r"\\server\share".into()));
        assert_eq!(props_target(&[], r"  \\server\share\  "), Target::Folder(r"\\server\share\".into()));
        assert_eq!(props_target(&[], "   "), Target::None);
        assert_eq!(props_target(&[String::new()], ""), Target::None);
    }

    #[test]
    fn one_path_is_that_item_and_blank_paths_are_skipped() {
        assert_eq!(props_target(&[r"C:\work\sample\a.txt".into()], r"C:\work\sample"), Target::One(r"C:\work\sample\a.txt".into()));
        assert_eq!(
            props_target(&[String::new(), " ".into(), r"D:\drive\read-only.txt".into()], r"D:\"),
            Target::One(r"D:\drive\read-only.txt".into())
        );
    }

    #[test]
    fn several_paths_are_one_sheet_in_selection_order() {
        let paths = [r"C:\work\c.txt".into(), r"C:\work\a.txt".into(), r"C:\work\b.txt".into()];
        assert_eq!(props_target(&paths, r"C:\work"), Target::Many(paths.to_vec()));
    }

    #[test]
    fn a_selection_past_the_cap_is_not_a_sheet() {
        let over: Vec<String> = (0..=SELECTION_CAP).map(|index| format!(r"C:\box\{index}.txt")).collect();
        assert_eq!(props_target(&over, r"C:\box"), Target::None);
        let fit: Vec<String> = (0..SELECTION_CAP).map(|index| format!(r"C:\box\{index}.txt")).collect();
        match props_target(&fit, r"C:\box") {
            Target::Many(paths) => assert_eq!(paths.len(), SELECTION_CAP),
            other => panic!("expected many, got {other:?}"),
        }
    }

    #[test]
    fn only_plain_alt_enter_asks_for_properties() {
        let ask = |ctrl, alt, shift, rename, drag, find, owned| wants_properties(VK_RETURN, ctrl, alt, shift, rename, drag, find, owned);
        assert!(ask(false, true, false, false, false, false, false));
        assert!(!ask(true, true, false, false, false, false, false), "ctrl+alt+enter");
        assert!(!ask(false, true, true, false, false, false, false), "shift+alt+enter");
        assert!(!ask(true, true, true, false, false, false, false), "ctrl+shift+alt+enter");
        assert!(!ask(false, false, false, false, false, false, false), "enter");
        assert!(!ask(true, false, false, false, false, false, false), "ctrl+enter");
        assert!(!ask(false, false, true, false, false, false, false), "shift+enter");
        assert!(!wants_properties(0x71, false, true, false, false, false, false, false), "alt+f2");
        assert!(!ask(false, true, false, true, false, false, false), "rename edit is open");
        assert!(!ask(false, true, false, false, true, false, false), "drag");
        assert!(!ask(false, true, false, false, false, true, false), "type-to-find");
        assert!(!ask(false, true, false, false, false, false, true), "shortcut table owns the chord");
    }

    #[test]
    fn alt_comes_from_the_key_state_the_context_bit_or_a_posted_alt() {
        assert!(!alt_held(false, false, false));
        assert!(alt_held(true, false, false));
        assert!(alt_held(false, true, false));
        assert!(alt_held(false, false, true));
    }

    #[test]
    fn key_down_sets_tracked_alt() {
        assert!(tracked_alt_after(false, AltEvent::KeyDown));
        assert!(tracked_alt_after(true, AltEvent::KeyDown));
    }

    #[test]
    fn key_up_clears_tracked_alt() {
        assert!(!tracked_alt_after(true, AltEvent::KeyUp));
        assert!(!tracked_alt_after(false, AltEvent::KeyUp));
    }

    #[test]
    fn focus_change_clears_tracked_alt() {
        assert!(!tracked_alt_after(true, AltEvent::FocusChange));
        assert!(!tracked_alt_after(false, AltEvent::FocusChange));
    }

    #[test]
    fn sheet_opened_clears_tracked_alt() {
        assert!(!tracked_alt_after(true, AltEvent::SheetOpened));
        assert!(!tracked_alt_after(false, AltEvent::SheetOpened));
    }

    #[test]
    fn alt_held_is_false_when_only_the_tracked_bit_was_cleared_by_focus() {
        let tracked = tracked_alt_after(true, AltEvent::FocusChange);
        assert!(!alt_held(false, false, tracked));
    }

    #[test]
    fn deciding_properties_does_not_change_focus_or_selection() {
        let selected = vec![r"C:\work\a.txt".to_string(), r"C:\work\b.txt".to_string(), r"C:\work\c.txt".to_string()];
        let focus = 1usize;
        let snapshot = (selected.clone(), focus);
        let target = props_target(&selected, r"C:\work");
        assert!(wants_properties(VK_RETURN, false, true, false, false, false, false, false));
        assert_eq!(target, Target::Many(snapshot.0.clone()));
        assert_eq!((selected, focus), snapshot);
    }
}
