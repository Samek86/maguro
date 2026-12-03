//! Placement for the system IME on the rename edit.
//!
//! The edit is a normal `EDIT`. Korean and Japanese composition stays with
//! Windows. These helpers only say where that UI sits, and when a focus loss
//! belongs to the IME rather than a click away from the name.

/// Caret in the edit's client coordinates, plus the line height under it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Caret {
    pub x: i32,
    pub y: i32,
    pub line: i32,
}

/// Composition window at the caret. Candidate window on the next line, so it
/// does not cover the name being typed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ImeAnchor {
    pub composition: (i32, i32),
    pub candidate: (i32, i32),
}

pub(crate) fn ime_anchor(caret: Caret) -> ImeAnchor {
    let line = caret.line.max(1);
    ImeAnchor {
        composition: (caret.x, caret.y),
        candidate: (caret.x, caret.y.saturating_add(line)),
    }
}

/// Low 32 bits of `EM_POSFROMCHAR`: x in the low word, y in the high word.
pub(crate) fn unpack_point(packed: isize) -> (i32, i32) {
    let low = packed as u32;
    let x = low as u16 as i16 as i32;
    let y = (low >> 16) as u16 as i16 as i32;
    (x, y)
}

/// `GCS_COMPSTR` byte count from `ImmGetCompositionStringW`. A positive length
/// means a composition is open.
pub(crate) fn composition_open(comp_bytes: i32) -> bool {
    comp_bytes > 0
}

/// Focus moved to an IME window. Ending the edit would drop the composition.
pub(crate) fn ime_window_class(class: &str) -> bool {
    let lower = class.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    lower == "ime" || lower.contains("ime") || lower.contains("msctf") || lower.contains("cicero")
}

/// `sel` is a UTF-16 range, the same indexes an edit control reports.
/// `already_applied` means the IME already wrote `composition` into `text`.
pub(crate) fn text_with_composition(text: &str, sel: (i32, i32), composition: &str, already_applied: bool) -> String {
    if composition.is_empty() || already_applied {
        return text.to_string();
    }
    let units: Vec<u16> = text.encode_utf16().collect();
    let extra: Vec<u16> = composition.encode_utf16().collect();
    let mut start = sel.0.max(0) as usize;
    let mut end = sel.1.max(0) as usize;
    if start > end {
        std::mem::swap(&mut start, &mut end);
    }
    start = start.min(units.len());
    end = end.min(units.len());
    let mut out = Vec::with_capacity(units.len() - (end - start) + extra.len());
    out.extend_from_slice(&units[..start]);
    out.extend_from_slice(&extra);
    out.extend_from_slice(&units[end..]);
    String::from_utf16_lossy(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composition_sits_on_the_caret_and_the_candidate_on_the_next_line() {
        let anchor = ime_anchor(Caret { x: 40, y: 12, line: 21 });
        assert_eq!(anchor.composition, (40, 12));
        assert_eq!(anchor.candidate, (40, 33));
        let tiny = ime_anchor(Caret { x: -3, y: 0, line: 0 });
        assert_eq!(tiny.composition, (-3, 0));
        assert_eq!(tiny.candidate, (-3, 1));
    }

    #[test]
    fn packed_caret_words_keep_their_sign() {
        assert_eq!(unpack_point(0x000A_0014), (0x14, 0x0A));
        assert_eq!(unpack_point(0x0005_FFFF), (-1, 5));
        assert_eq!(unpack_point(0x1_0000_0000), (0, 0));
    }

    #[test]
    fn composition_is_open_only_when_the_string_has_bytes() {
        assert!(!composition_open(0));
        assert!(!composition_open(-1));
        assert!(composition_open(2));
    }

    #[test]
    fn ime_windows_are_recognised_by_class() {
        assert!(ime_window_class("IME"));
        assert!(ime_window_class("MSCTFIME UI"));
        assert!(ime_window_class("CiceroUIWndFrame"));
        assert!(!ime_window_class("Edit"));
        assert!(!ime_window_class(""));
        assert!(!ime_window_class("MaguroNativeList"));
    }

    #[test]
    fn composition_replaces_the_stem_until_the_ime_has_written_it() {
        assert_eq!(text_with_composition("notes.txt", (0, 5), "가나다", false), "가나다.txt");
        assert_eq!(text_with_composition("notes.txt", (0, 5), "가나다", true), "notes.txt");
        assert_eq!(text_with_composition("あい.txt", (0, 2), "あいう", false), "あいう.txt");
        assert_eq!(text_with_composition("readme", (0, 6), "アイウ", false), "アイウ");
        assert_eq!(text_with_composition("a.txt", (5, 0), "", false), "a.txt");
        let emoji = "a😀.txt";
        assert_eq!(text_with_composition(emoji, (1, 3), "x", false), "ax.txt");
    }
}
