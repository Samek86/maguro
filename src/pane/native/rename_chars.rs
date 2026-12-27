//! Invalid characters in the native rename edit.
//!
//! Explorer's in-place rename refuses `\ / : * ? " < > |` as they are typed,
//! and strips those plus control characters from pasted text. The balloon
//! wording lives in the language tables (shell32's own sentence where that
//! MUI is on the machine). This module only decides.

/// How long the balloon stays up when nothing else hides it.
/// Inside Explorer's 4–5 s window, and gone before a 6 s check.
pub(crate) const TIP_HIDE_AFTER_MS: u32 = 4500;

/// One of the nine characters Explorer will not put in a file name.
pub(crate) fn is_invalid(c: char) -> bool {
    matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
}

/// True when `text` still contains one of the nine characters. Commit must
/// refuse that name and leave the edit open.
pub(crate) fn has_invalid(text: &str) -> bool {
    text.chars().any(is_invalid)
}

/// What Enter, or a focus loss that would commit, does with the typed name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Commit {
    /// Blank, or the same name as now. Close the edit and leave the file.
    Close,
    /// One of the nine characters is still in the name. Warn and keep editing.
    Reject,
    Apply,
}

pub(crate) fn commit_decision(text: &str, current: &str) -> Commit {
    let name = text.trim();
    if has_invalid(name) {
        return Commit::Reject;
    }
    if name.is_empty() || name == current {
        return Commit::Close;
    }
    Commit::Apply
}

/// Dropped from a paste. The nine filename characters, plus every Unicode
/// control (CR, LF, TAB, and the rest of `Cc`) so the edit stays one line.
pub(crate) fn is_paste_drop(c: char) -> bool {
    is_invalid(c) || c.is_control()
}

/// Keep the surviving characters in order. The flag is true when anything was removed.
pub(crate) fn strip_invalid(text: &str) -> (String, bool) {
    let mut out = String::with_capacity(text.len());
    let mut stripped = false;
    for c in text.chars() {
        if is_paste_drop(c) {
            stripped = true;
        } else {
            out.push(c);
        }
    }
    (out, stripped)
}

/// What the edit just received. The window maps keys onto these and follows [`tip_after`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TipInput {
    Invalid,
    ValidChar,
    Backspace,
    Arrow,
    Delete,
    Pointer,
    Enter,
    Escape,
    FocusLoss,
    RenameEnd,
    /// `elapsed_ms` is how long this showing has lasted.
    Elapsed { elapsed_ms: u32 },
}

/// `show` is whether the balloon should be up afterwards.
/// `restart` resets the auto-hide clock. Only a new invalid character does that.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TipDecision {
    pub show: bool,
    pub restart: bool,
}

pub(crate) fn tip_after(showing: bool, input: TipInput) -> TipDecision {
    match input {
        TipInput::Invalid => TipDecision { show: true, restart: true },
        TipInput::ValidChar | TipInput::Backspace | TipInput::Arrow | TipInput::Delete | TipInput::Pointer => {
            TipDecision { show: false, restart: false }
        }
        TipInput::Enter | TipInput::Escape | TipInput::FocusLoss | TipInput::RenameEnd => {
            TipDecision { show: false, restart: false }
        }
        TipInput::Elapsed { elapsed_ms } => {
            if showing && elapsed_ms < TIP_HIDE_AFTER_MS {
                TipDecision { show: true, restart: false }
            } else {
                TipDecision { show: false, restart: false }
            }
        }
    }
}

/// `WM_CHAR` / `WM_IME_CHAR`. `None` leaves the balloon alone (a control the edit still handles).
pub(crate) fn char_input(c: char) -> Option<TipInput> {
    if is_invalid(c) {
        Some(TipInput::Invalid)
    } else if c == '\u{8}' {
        Some(TipInput::Backspace)
    } else if !c.is_control() {
        Some(TipInput::ValidChar)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NINE: [char; 9] = ['\\', '/', ':', '*', '?', '"', '<', '>', '|'];
    const PUNCT: &str = ".-_()[]&'!#$%^+=,;~";

    #[test]
    fn each_of_the_nine_characters_is_rejected() {
        for c in NINE {
            assert!(is_invalid(c), "{c}");
            assert_eq!(char_input(c), Some(TipInput::Invalid));
            let typed = format!("bad{c}name.txt");
            assert!(has_invalid(&typed), "{typed}");
            assert_eq!(commit_decision(&typed, "notes.txt"), Commit::Reject, "{typed}");
            let (kept, stripped) = strip_invalid(&typed);
            assert!(stripped);
            assert_eq!(kept, "badname.txt", "a silent strip would commit this");
        }
        assert_eq!(commit_decision("bad:name.txt", "a.txt"), Commit::Reject);
        assert_eq!(commit_decision("notes.txt", "notes.txt"), Commit::Close);
        assert_eq!(commit_decision("  ", "notes.txt"), Commit::Close);
        assert_eq!(commit_decision("renamed.txt", "notes.txt"), Commit::Apply);
        assert!(!has_invalid("badname.txt"));
    }

    #[test]
    fn ordinary_punctuation_space_and_letters_are_accepted() {
        for c in PUNCT.chars().chain("abcXYZ 0".chars()) {
            assert!(!is_invalid(c), "{c}");
            assert_eq!(char_input(c), Some(TipInput::ValidChar));
        }
        assert_eq!(char_input('\u{8}'), Some(TipInput::Backspace));
        assert_eq!(char_input('\t'), None);
    }

    #[test]
    fn korean_japanese_and_emoji_surrogate_pairs_are_accepted() {
        let text = "한글ファイル😀\u{1F468}\u{200D}\u{1F4BB}";
        assert!(text.chars().all(|c| !is_invalid(c)));
        let (kept, stripped) = strip_invalid(text);
        assert!(!stripped);
        assert_eq!(kept, text);
        assert!(kept.contains('😀'));
    }

    #[test]
    fn paste_strips_invalid_and_controls_and_keeps_order() {
        let (kept, stripped) = strip_invalid("a<b>c:d.txt");
        assert!(stripped);
        assert_eq!(kept, "abcd.txt");
        let (mixed, mixed_flag) = strip_invalid("a\r\nb\tc<d>");
        assert!(mixed_flag);
        assert_eq!(mixed, "abcd");
        let (none, none_flag) = strip_invalid("<>:\"/\\|?*\r\n\t");
        assert!(none_flag);
        assert_eq!(none, "");
        let (empty, empty_flag) = strip_invalid("");
        assert!(!empty_flag);
        assert_eq!(empty, "");
        let (clean, clean_flag) = strip_invalid("notes.txt");
        assert!(!clean_flag);
        assert_eq!(clean, "notes.txt");
    }

    #[test]
    fn balloon_hides_on_a_valid_key_and_restarts_on_another_invalid() {
        assert_eq!(tip_after(false, TipInput::Invalid), TipDecision { show: true, restart: true });
        assert_eq!(tip_after(true, TipInput::Invalid), TipDecision { show: true, restart: true });
        for input in [TipInput::ValidChar, TipInput::Backspace, TipInput::Arrow, TipInput::Delete, TipInput::Pointer] {
            assert_eq!(tip_after(true, input), TipDecision { show: false, restart: false }, "{input:?}");
        }
        for input in [TipInput::Enter, TipInput::Escape, TipInput::FocusLoss, TipInput::RenameEnd] {
            assert_eq!(tip_after(true, input), TipDecision { show: false, restart: false }, "{input:?}");
        }
        assert_eq!(
            tip_after(true, TipInput::Elapsed { elapsed_ms: TIP_HIDE_AFTER_MS - 1 }),
            TipDecision { show: true, restart: false }
        );
        assert_eq!(
            tip_after(true, TipInput::Elapsed { elapsed_ms: TIP_HIDE_AFTER_MS }),
            TipDecision { show: false, restart: false }
        );
        assert_eq!(
            tip_after(false, TipInput::Elapsed { elapsed_ms: 0 }),
            TipDecision { show: false, restart: false }
        );
    }

    fn ini_value(file: &str, key: &str) -> String {
        for raw in file.split('\n') {
            let line = raw.trim_end_matches('\r');
            let Some((k, v)) = line.split_once('=') else { continue };
            if k.trim() != key {
                continue;
            }
            return unescape(v.strip_prefix(' ').unwrap_or(v));
        }
        panic!("missing {key}");
    }

    fn unescape(s: &str) -> String {
        let mut out = String::new();
        let mut chars = s.chars();
        while let Some(c) = chars.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('\\') => out.push('\\'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            }
        }
        out
    }

    #[test]
    fn the_tip_text_resolves_in_every_language_and_lists_the_nine_characters() {
        // shell32.dll.mui on this machine (en-US, ko-KR, ja-JP). fr-FR, de-DE and ru-RU
        // are not installed; those sentences are Explorer's wording with the
        // English character line.
        let en = "A file name can't contain any of the following characters:\n\t \\ / :  * ? \" < > | ";
        let ko = "파일 이름에는 다음 문자를 사용할 수 없습니다.\n\t \\ / :  * ? \" < > | ";
        let ja = "ファイル名には次の文字は使えません。\n\t \\ / : , ; * ? \" < > | ";
        let fr = "Un nom de fichier ne peut pas contenir les caractères suivants :\n\t \\ / :  * ? \" < > | ";
        let de = "Dateinamen dürfen keines der folgenden Zeichen enthalten:\n\t \\ / :  * ? \" < > | ";
        let ru = "Имя файла не должно содержать следующие знаки:\n\t \\ / :  * ? \" < > | ";
        let id = crate::langkey::KEY_ID[crate::Key::RenameInvalidChars as usize];
        assert_eq!(id, "rename_invalid_chars");
        assert_eq!(crate::langkey::EN[crate::Key::RenameInvalidChars as usize], en);
        let files = [
            ("ko", include_str!("../../../lang/lang.ko.ini"), ko),
            ("ja", include_str!("../../../lang/lang.ja.ini"), ja),
            ("fr", include_str!("../../../lang/lang.fr.ini"), fr),
            ("de", include_str!("../../../lang/lang.de.ini"), de),
            ("ru", include_str!("../../../lang/lang.ru.ini"), ru),
        ];
        for (code, file, want) in files {
            let got = ini_value(file, id);
            assert_eq!(got, want, "{code}");
            for c in NINE {
                assert!(got.contains(c), "{code} missing {c}");
            }
        }
        for c in NINE {
            assert!(en.contains(c), "en missing {c}");
        }
    }
}
