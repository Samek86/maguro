//! Ctrl+Z / Ctrl+Y for the drawn list, using Windows' shell undo stack.
//!
//! Explorer's folder background menu names the top of that stack with the
//! canonical verbs `undo` and `redo`. The drawn labels on this machine are
//! "Undo Rename" with the accelerator Ctrl+Z, and "Redo Rename" with Ctrl+Y.
//! Ctrl+Shift+Z is not that accelerator. This module only decides. The hosted
//! Explorer view invokes the command.

/// What Ctrl+Z or Ctrl+Y asks the shell to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UndoKind {
    Undo,
    Redo,
}

const VK_Y: u16 = 0x59;
const VK_Z: u16 = 0x5A;

/// Explorer's redo accelerator is Ctrl+Y. The background menu does not bind
/// Ctrl+Shift+Z.
pub(crate) const SHIFT_Z_REDOES: bool = false;

/// Canonical verb Explorer's background menu gives `GetCommandString(GCS_VERBW)`.
pub(crate) fn verb_of(kind: UndoKind) -> &'static str {
    match kind {
        UndoKind::Undo => "undo",
        UndoKind::Redo => "redo",
    }
}

/// `Windows.undo` and `undo` are the same command. The drawn label is not a verb.
pub(crate) fn canonical_verb(raw: &str) -> &str {
    let verb = raw.trim().trim_matches('\0');
    verb.rsplit(['.', '\\']).next().unwrap_or(verb)
}

/// `verbs` are canonical names, or raw `GetCommandString` values.
pub(crate) fn is_verb(raw: &str, verb: &str) -> bool {
    menu_has_verb(&[raw], verb)
}

pub(crate) fn menu_has_verb(verbs: &[&str], verb: &str) -> bool {
    let want = canonical_verb(verb);
    !want.is_empty() && verbs.iter().any(|raw| canonical_verb(raw).eq_ignore_ascii_case(want))
}

/// The verb to invoke, when the menu actually offers it. An empty stack has
/// neither name. Explorer's list then does nothing.
pub(crate) fn chosen_verb(verbs: &[&str], kind: UndoKind) -> Option<&'static str> {
    let verb = verb_of(kind);
    if menu_has_verb(verbs, verb) { Some(verb) } else { None }
}

/// Ctrl+Z undoes. Ctrl+Y redoes. Alt, the Windows key, a shortcut-table chord,
/// the rename edit, the filter edit, a live type-to-find prefix, and a drag
/// are not this command. Ctrl+Shift+Z follows [`SHIFT_Z_REDOES`].
pub(crate) fn wants_undo(
    vk: u16,
    ctrl: bool,
    shift: bool,
    alt: bool,
    win: bool,
    rename_open: bool,
    filter_focus: bool,
    type_to_find: bool,
    drag: bool,
    shortcut_owns: bool,
) -> Option<UndoKind> {
    if !ctrl || alt || win || shortcut_owns || rename_open || filter_focus || type_to_find || drag {
        return None;
    }
    match (vk, shift) {
        (VK_Z, false) => Some(UndoKind::Undo),
        (VK_Y, false) => Some(UndoKind::Redo),
        (VK_Z, true) if SHIFT_Z_REDOES => Some(UndoKind::Redo),
        _ => None,
    }
}

/// Ctrl+Shift+Z when Explorer does not use it as redo. The list swallows it
/// so the hidden view cannot treat the chord as Ctrl+Z.
pub(crate) fn swallow_unbound(vk: u16, ctrl: bool, shift: bool, alt: bool, win: bool) -> bool {
    ctrl && shift && !alt && !win && vk == VK_Z && !SHIFT_Z_REDOES
}

/// A drag or a live type-to-find prefix keeps the undo chord from falling
/// through to the hidden Explorer view. The rename edit and the filter edit
/// still receive the key. A shortcut the user bound still wins.
pub(crate) fn swallow_gated(
    vk: u16,
    ctrl: bool,
    shift: bool,
    alt: bool,
    win: bool,
    rename_open: bool,
    filter_focus: bool,
    type_to_find: bool,
    drag: bool,
    shortcut_owns: bool,
) -> bool {
    if shortcut_owns || rename_open || filter_focus || !(type_to_find || drag) {
        return false;
    }
    wants_undo(vk, ctrl, shift, alt, win, false, false, false, false, false).is_some() || swallow_unbound(vk, ctrl, shift, alt, win)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(vk: u16, ctrl: bool, shift: bool, alt: bool, win: bool) -> Option<UndoKind> {
        wants_undo(vk, ctrl, shift, alt, win, false, false, false, false, false)
    }

    #[test]
    fn ctrl_z_undoes_and_ctrl_y_redoes() {
        assert_eq!(ask(VK_Z, true, false, false, false), Some(UndoKind::Undo));
        assert_eq!(ask(VK_Y, true, false, false, false), Some(UndoKind::Redo));
        assert_eq!(verb_of(UndoKind::Undo), "undo");
        assert_eq!(verb_of(UndoKind::Redo), "redo");
    }

    #[test]
    fn ctrl_shift_z_follows_the_measured_explorer_accelerator() {
        let kind = ask(VK_Z, true, true, false, false);
        if SHIFT_Z_REDOES {
            assert_eq!(kind, Some(UndoKind::Redo));
        } else {
            assert_eq!(kind, None);
            assert!(swallow_unbound(VK_Z, true, true, false, false));
        }
        assert!(!swallow_unbound(VK_Z, true, false, false, false), "ctrl+z is undo, not a swallow");
        assert!(!swallow_unbound(VK_Y, true, false, false, false));
    }

    #[test]
    fn alt_win_and_plain_letters_are_not_undo() {
        assert_eq!(ask(VK_Z, true, false, true, false), None, "ctrl+alt+z");
        assert_eq!(ask(VK_Y, true, false, true, false), None, "ctrl+alt+y");
        assert_eq!(ask(VK_Z, true, true, true, false), None, "ctrl+shift+alt+z");
        assert_eq!(ask(VK_Z, true, false, false, true), None, "ctrl+win+z");
        assert_eq!(ask(VK_Y, true, false, false, true), None, "ctrl+win+y");
        assert_eq!(ask(VK_Z, true, true, false, true), None, "ctrl+shift+win+z");
        assert_eq!(ask(VK_Z, false, false, false, false), None, "plain z");
        assert_eq!(ask(VK_Y, false, false, false, false), None, "plain y");
        assert_eq!(ask(VK_Z, false, true, false, false), None, "shift+z");
        assert_eq!(ask(VK_Y, true, true, false, false), None, "ctrl+shift+y");
        assert_eq!(ask(0x41, true, false, false, false), None, "ctrl+a");
        assert!(!swallow_unbound(VK_Z, true, false, true, false));
        assert!(!swallow_unbound(VK_Z, true, true, false, true));
    }

    #[test]
    fn rename_filter_find_drag_and_a_bound_shortcut_are_not_undo() {
        let blocked = |rename, filter, find, drag, owned| {
            wants_undo(VK_Z, true, false, false, false, rename, filter, find, drag, owned)
        };
        assert_eq!(blocked(true, false, false, false, false), None, "rename edit");
        assert_eq!(blocked(false, true, false, false, false), None, "filter edit");
        assert_eq!(blocked(false, false, true, false, false), None, "type-to-find");
        assert_eq!(blocked(false, false, false, true, false), None, "drag");
        assert_eq!(blocked(false, false, false, false, true), None, "shortcut table");
        assert_eq!(wants_undo(VK_Y, true, false, false, false, true, false, false, false, false), None);
        assert!(swallow_gated(VK_Z, true, false, false, false, false, false, true, false, false), "find swallows");
        assert!(swallow_gated(VK_Y, true, false, false, false, false, false, false, true, false), "drag swallows redo");
        assert!(swallow_gated(VK_Z, true, true, false, false, false, false, true, false, false), "find swallows shift+z");
        assert!(!swallow_gated(VK_Z, true, false, false, false, true, false, true, false, false), "rename edit keeps the key");
        assert!(!swallow_gated(VK_Z, true, false, false, false, false, true, false, true, false), "filter keeps the key");
        assert!(!swallow_gated(VK_Z, true, false, false, false, false, false, true, false, true), "bound shortcut wins");
        assert!(!swallow_gated(VK_Z, true, false, false, false, false, false, false, false, false), "a clear list runs undo");
    }

    #[test]
    fn the_menu_verb_is_canonical_and_an_empty_stack_has_neither() {
        assert_eq!(canonical_verb("undo"), "undo");
        assert_eq!(canonical_verb(" Windows.undo "), "undo");
        assert_eq!(canonical_verb("redo"), "redo");
        assert_eq!(canonical_verb(""), "");
        assert!(menu_has_verb(&["paste", "Windows.undo", "properties"], "undo"));
        assert!(menu_has_verb(&["REDO"], "redo"));
        assert!(!menu_has_verb(&["paste", "properties"], "undo"));
        assert!(!menu_has_verb(&[], "undo"));
        assert!(!menu_has_verb(&[""], "undo"));
        assert_eq!(chosen_verb(&["undo", "paste"], UndoKind::Undo), Some("undo"));
        assert_eq!(chosen_verb(&["undo", "paste"], UndoKind::Redo), None);
        assert_eq!(chosen_verb(&["Windows.redo"], UndoKind::Redo), Some("redo"));
        assert_eq!(chosen_verb(&[], UndoKind::Undo), None, "empty stack");
    }
}
