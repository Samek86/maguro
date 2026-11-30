//! Disk-usage window context-menu order.
//!
//! Shell items are identified by canonical verb (or a `Windows.*` tail), never by
//! position or by the localized label. The same layout is used for the folder tree
//! and for the map.

/// A row in the planned disk-usage item menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Row {
    OpenInMaguro,
    ShowInExplorer,
    CopyPath,
    SendTo,
    Cut,
    Copy,
    Shortcut,
    Other(usize),
    Delete,
    Properties,
    Sep,
}

/// Canonical verb tail: `Windows.properties` and `properties` are the same command.
pub(crate) fn verb_tail(verb: &str) -> &str {
    let v = verb.trim().trim_matches('\0');
    if v.is_empty() {
        return "";
    }
    v.rsplit(['.', '\\']).next().unwrap_or(v)
}

fn verb_is(verb: &str, name: &str) -> bool {
    let tail = verb_tail(verb);
    !tail.is_empty() && tail.eq_ignore_ascii_case(name)
}

pub(crate) fn is_shell_delete_verb(verb: &str) -> bool {
    verb_is(verb, "delete") || verb_is(verb, "recycle")
}

/// Classify a shell verb for the disk-usage menu. `None` is any other kept shell row
/// (including a submenu whose verb could not be read). Localized labels are not verbs.
pub(crate) fn classify_shell_verb(verb: &str) -> ShellKind {
    if verb_is(verb, "sendto") {
        ShellKind::SendTo
    } else if verb_is(verb, "cut") {
        ShellKind::Cut
    } else if verb_is(verb, "copy") {
        ShellKind::Copy
    } else if verb_is(verb, "link") {
        ShellKind::Shortcut
    } else if verb_is(verb, "properties") {
        ShellKind::Properties
    } else if is_shell_delete_verb(verb) {
        ShellKind::Delete
    } else {
        ShellKind::Other
    }
}

const SENDTO_LABELS: &[&str] = &[
    "send to",
    "보내기",
    "送る",
    "envoyer vers",
    "senden an",
];

fn normalize_label(label: &str) -> String {
    let raw = label.replace('&', "").replace(char::from(0), "");
    let s = raw.split(char::from(9)).next().unwrap_or(raw.as_str()).trim();
    if let Some(i) = s.rfind('(') {
        if s.ends_with(')') {
            let inner = &s[i + 1..s.len() - 1];
            if inner.chars().count() <= 8 {
                return s[..i].trim().to_string();
            }
        }
    }
    s.to_string()
}

/// Verb first. A Send To row is often a submenu with id 0xFFFFFFFF, so GetCommandString
/// cannot be used; fall back to the known localized labels already used for CtxSendTo.
pub(crate) fn classify_shell_item(verb: &str, label: &str) -> ShellKind {
    let by_verb = classify_shell_verb(verb);
    if by_verb != ShellKind::Other {
        return by_verb;
    }
    let t = normalize_label(label);
    if t.is_empty() {
        return ShellKind::Other;
    }
    if SENDTO_LABELS.iter().any(|l| t.eq_ignore_ascii_case(l)) {
        ShellKind::SendTo
    } else {
        ShellKind::Other
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ShellKind {
    SendTo,
    Cut,
    Copy,
    Shortcut,
    Properties,
    Delete,
    Other,
}

/// Plan the menu from the shell rows that were actually present, in their original
/// relative order. Shell Delete is dropped (the window has its own Recycle Bin item).
/// Other Explorer items stay in the middle group, after the named file operations
/// and before our Delete. Properties is last. Exactly two separators when Properties
/// is present; never a leading or trailing separator.
pub(crate) fn order_disk_ctx(shell: &[ShellKind]) -> Vec<Row> {
    let mut used = vec![false; shell.len()];
    let mut out = vec![Row::OpenInMaguro, Row::ShowInExplorer, Row::CopyPath, Row::Sep];

    for want in [ShellKind::SendTo, ShellKind::Cut, ShellKind::Copy, ShellKind::Shortcut] {
        if let Some(i) = shell.iter().position(|k| *k == want) {
            if !used[i] {
                used[i] = true;
                out.push(kind_row(want, i));
            }
        }
    }
    for (i, kind) in shell.iter().enumerate() {
        if used[i] {
            continue;
        }
        match kind {
            ShellKind::Properties | ShellKind::Delete => {}
            ShellKind::Other => {
                used[i] = true;
                out.push(Row::Other(i));
            }
            ShellKind::SendTo | ShellKind::Cut | ShellKind::Copy | ShellKind::Shortcut => {
                // Already placed once in the named file-ops block; drop a second copy.
                used[i] = true;
            }
        }
    }
    out.push(Row::Delete);
    if shell.iter().any(|k| *k == ShellKind::Properties) {
        out.push(Row::Sep);
        out.push(Row::Properties);
    }
    out
}

fn kind_row(kind: ShellKind, index: usize) -> Row {
    match kind {
        ShellKind::SendTo => Row::SendTo,
        ShellKind::Cut => Row::Cut,
        ShellKind::Copy => Row::Copy,
        ShellKind::Shortcut => Row::Shortcut,
        ShellKind::Other => Row::Other(index),
        ShellKind::Properties => Row::Properties,
        ShellKind::Delete => Row::Delete,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(verbs: &[&str]) -> Vec<ShellKind> {
        verbs.iter().map(|v| classify_shell_verb(v)).filter(|k| *k != ShellKind::Delete).collect()
    }

    fn seps(rows: &[Row]) -> Vec<usize> {
        rows.iter().enumerate().filter(|(_, r)| **r == Row::Sep).map(|(i, _)| i).collect()
    }

    #[test]
    fn typical_folder_menu_has_exactly_two_separators_and_the_asked_order() {
        let shell = kinds(&["sendto", "cut", "copy", "link", "rename", "properties"]);
        let rows = order_disk_ctx(&shell);
        assert_eq!(
            rows,
            vec![
                Row::OpenInMaguro,
                Row::ShowInExplorer,
                Row::CopyPath,
                Row::Sep,
                Row::SendTo,
                Row::Cut,
                Row::Copy,
                Row::Shortcut,
                Row::Other(4),
                Row::Delete,
                Row::Sep,
                Row::Properties,
            ]
        );
        let s = seps(&rows);
        assert_eq!(s.len(), 2);
        assert_ne!(s[0], 0);
        assert_ne!(s[1], rows.len() - 1);
    }

    #[test]
    fn named_shell_ops_are_pulled_to_the_middle_even_when_the_shell_listed_them_out_of_order() {
        let shell = kinds(&["properties", "link", "sendto", "copy", "cut", "open"]);
        let rows = order_disk_ctx(&shell);
        let mid = &rows[4..rows.len() - 2];
        assert_eq!(
            mid,
            &[Row::SendTo, Row::Cut, Row::Copy, Row::Shortcut, Row::Other(5), Row::Delete]
        );
        assert_eq!(rows.last(), Some(&Row::Properties));
    }

    #[test]
    fn shell_delete_is_dropped_and_a_missing_properties_row_does_not_leave_a_trailing_separator() {
        let shell = kinds(&["cut", "delete", "windows.delete", "copy"]);
        let rows = order_disk_ctx(&shell);
        assert!(!rows.contains(&Row::Properties));
        assert!(!rows.iter().any(|r| matches!(r, Row::Other(_))));
        assert_eq!(
            rows,
            vec![Row::OpenInMaguro, Row::ShowInExplorer, Row::CopyPath, Row::Sep, Row::Cut, Row::Copy, Row::Delete]
        );
        assert_ne!(rows.last(), Some(&Row::Sep));
        assert_ne!(rows.first(), Some(&Row::Sep));
        assert_eq!(seps(&rows).len(), 1);
    }

    #[test]
    fn a_duplicate_sendto_appears_only_once() {
        let shell = vec![ShellKind::SendTo, ShellKind::SendTo, ShellKind::Properties];
        let rows = order_disk_ctx(&shell);
        assert_eq!(rows.iter().filter(|r| **r == Row::SendTo).count(), 1);
    }

    #[test]
    fn verbs_are_canonical_tails_not_localized_labels() {
        assert_eq!(classify_shell_verb("sendto"), ShellKind::SendTo);
        assert_eq!(classify_shell_verb("Windows.sendto"), ShellKind::SendTo);
        assert_eq!(classify_shell_verb("  windows.sendto  "), ShellKind::SendTo);
        assert_eq!(classify_shell_verb("cut"), ShellKind::Cut);
        assert_eq!(classify_shell_verb("windows.cut"), ShellKind::Cut);
        assert_eq!(classify_shell_verb("copy"), ShellKind::Copy);
        assert_eq!(classify_shell_verb("Windows.copy"), ShellKind::Copy);
        assert_eq!(classify_shell_verb("copyaspath"), ShellKind::Other);
        assert_eq!(classify_shell_verb("link"), ShellKind::Shortcut);
        assert_eq!(classify_shell_verb("windows.link"), ShellKind::Shortcut);
        assert_eq!(classify_shell_verb("properties"), ShellKind::Properties);
        assert_eq!(classify_shell_verb("Windows.properties"), ShellKind::Properties);
        assert_eq!(classify_shell_verb("delete"), ShellKind::Delete);
        assert_eq!(classify_shell_verb("windows.delete"), ShellKind::Delete);
        assert!(is_shell_delete_verb("recycle"));
        assert_eq!(classify_shell_verb("보내기"), ShellKind::Other);
        assert_eq!(classify_shell_verb("잘라내기"), ShellKind::Other);
        assert_eq!(classify_shell_verb("복사"), ShellKind::Other);
        assert_eq!(classify_shell_verb("바로 가기 만들기"), ShellKind::Other);
        assert_eq!(classify_shell_verb("속성"), ShellKind::Other);
        assert_eq!(classify_shell_verb("プロパティ"), ShellKind::Other);
        assert_eq!(classify_shell_verb(""), ShellKind::Other);
    }

    #[test]
    fn sendto_submenu_is_recognized_by_known_label_when_the_verb_is_missing() {
        assert_eq!(classify_shell_item("", "보내기(&N)"), ShellKind::SendTo);
        assert_eq!(classify_shell_item("", "Send to"), ShellKind::SendTo);
        assert_eq!(classify_shell_item("", "送る"), ShellKind::SendTo);
        assert_eq!(classify_shell_item("", "&TortoiseGit"), ShellKind::Other);
        assert_eq!(classify_shell_item("cut", "보내기"), ShellKind::Cut);
        let shell = vec![ShellKind::Copy, ShellKind::SendTo, ShellKind::Properties];
        let rows = order_disk_ctx(&shell);
        assert_eq!(rows[4], Row::SendTo);
        assert_eq!(rows.last(), Some(&Row::Properties));
    }
}
