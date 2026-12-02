//! Windows outside this module may not paint their own chrome.
//!
//! Brushes, fonts, and GDI colour setters live here. A path in [`ALLOW`] is a window
//! that still draws itself; drop it from the list once that window calls the shared
//! painters. System dialogs (message boxes, the file picker, the colour picker) are
//! not listed: they do not call these.

use std::path::{Path, PathBuf};

const BANNED: &[&str] = &[
    "CreateSolidBrush",
    "CreateFont",
    "RGB(",
    "SetTextColor",
    "SetBkColor",
    "SetDCBrushColor",
    "SetDCPenColor",
];

/// Follow-up windows. Each one still contains a banned call. A new file that
/// paints on its own fails the test, and so does leaving a finished file here.
const ALLOW: &[&str] = &[];

/// This pull request. These paint through the shared module, allow-list or not.
const MIGRATED: &[(&str, &[&str])] = &[
    (
        "src/excel/ui.rs",
        &[
            "paint_window(",
            "paint_check(",
            "paint_label(",
            "paint_button(",
            "style_dialog_caption(",
            "body_font(",
        ],
    ),
    (
        "src/ui/srvdlg.rs",
        &[
            "paint_window(",
            "paint_field(",
            "paint_segment_group(",
            "paint_check(",
            "paint_button(",
            "color_field_edit(",
            "style_popup_chrome(",
        ],
    ),
    (
        "src/ui/itemdlg.rs",
        &[
            "paint_window(",
            "paint_field(",
            "paint_card_fill(",
            "paint_segment_group(",
            "paint_check(",
            "paint_button(",
            "paint_meta(",
            "paint_label(",
            "paint_caption_header(",
            "color_field_edit(",
            "style_popup_chrome(",
            "body_font(",
            "bold_ui_font(",
            "wrap_text(",
        ],
    ),
    (
        "src/ui/iconpick.rs",
        &[
            "paint_window(",
            "paint_segment_group(",
            "paint_button(",
            "paint_section_header(",
            "style_popup_chrome(",
            "FocusRing",
        ],
    ),
    (
        "src/basket.rs",
        &[
            "paint_window(",
            "paint_card(",
            "paint_button(",
            "paint_meta(",
            "paint_label(",
            "restyle_dialog_caption(",
            "body_font(",
            "sel_mist(",
        ],
    ),
    (
        "src/rename/win.rs",
        &[
            "paint_window(",
            "paint_card(",
            "paint_plate(",
            "paint_field(",
            "paint_button(",
            "paint_check(",
            "paint_label(",
            "paint_meta(",
            "paint_section_header(",
            "style_dialog_caption(",
            "body_font(",
            "color_field_edit(",
        ],
    ),
    (
        "src/tablist.rs",
        &[
            "paint_window(",
            "paint_card(",
            "paint_field(",
            "paint_chip(",
            "paint_wash(",
            "paint_button(",
            "text_chip(",
            "paint_meta(",
            "restyle_dialog_caption(",
            "body_font(",
            "color_field_edit(",
        ],
    ),
    (
        "src/settings/win.rs",
        &[
            "paint_window(",
            "paint_card(",
            "paint_field(",
            "paint_field_on(",
            "paint_chip(",
            "paint_wash(",
            "paint_button(",
            "paint_check(",
            "paint_segment_group(",
            "paint_label(",
            "paint_meta(",
            "paint_section_header(",
            "style_dialog_caption(",
            "body_font(",
            "color_field_edit(",
            "sel_mist(",
        ],
    ),
    (
        "src/marks/list_win.rs",
        &[
            "paint_window(",
            "paint_button(",
            "style_dialog_caption(",
            "body_font(",
            "color_edit_on(",
        ],
    ),
    (
        "src/watch/win.rs",
        &[
            "paint_window(",
            "paint_card(",
            "paint_button(",
            "paint_check(",
            "paint_label(",
            "paint_meta(",
            "style_dialog_caption(",
            "body_font(",
        ],
    ),
    (
        "src/session/pick.rs",
        &[
            "paint_window(",
            "paint_card(",
            "paint_field(",
            "paint_chip(",
            "paint_wash(",
            "paint_button(",
            "paint_label(",
            "paint_meta(",
            "style_dialog_caption(",
            "body_font(",
            "color_field_edit(",
            "sel_mist(",
        ],
    ),
    (
        "src/session/load.rs",
        &[
            "paint_window(",
            "paint_card(",
            "paint_card_fill(",
            "paint_field(",
            "paint_chip(",
            "paint_button(",
            "paint_label(",
            "paint_meta(",
            "style_dialog_caption(",
            "body_font(",
            "icon_font(",
            "color_field_edit(",
            "sel_mist(",
        ],
    ),
    (
        "src/watch/notify.rs",
        &[
            "paint_window(",
            "paint_card(",
            "paint_button(",
            "paint_label(",
            "paint_meta(",
            "style_dialog_caption(",
            "body_font(",
        ],
    ),
    (
        "src/shell/fastcopy.rs",
        &[
            "paint_window(",
            "paint_meter(",
            "paint_button(",
            "paint_check(",
            "paint_label(",
            "paint_meta(",
            "wrap_text(",
            "style_dialog_caption(",
            "style_popup_chrome(",
            "body_font(",
            "bold_ui_font(",
            "meta_font(",
        ],
    ),
    (
        "src/app/wnd.rs",
        &[
            "paint_window(",
            "paint_meta(",
            "draw_button(",
            "color_edit_on(",
            "paint_pane(",
            "style_dialog_caption(",
        ],
    ),
    (
        "src/pane/nav.rs",
        &[
            "paint_window(",
            "paint_button(",
            "paint_center_wrap(",
            "visual_from_pointer(",
        ],
    ),
    (
        "src/pane/peek.rs",
        &[
            "paint_window(",
            "paint_card(",
            "paint_button(",
            "paint_wash(",
            "paint_label(",
            "paint_meta(",
            "paint_center_meta(",
            "wrap_text(",
            "wrap_text_ellipsis(",
            "style_dialog_caption(",
            "style_preview_visuals(",
            "body_font(",
            "bold_ui_font(",
            "icon_font(",
            "visual_from_pointer(",
        ],
    ),
    (
        "src/pane/select.rs",
        &[
            "paint_window(",
            "paint_field(",
            "paint_meta(",
            "style_dialog_caption(",
            "body_font(",
            "color_field_edit(",
        ],
    ),
    (
        "src/pane/view.rs",
        &[
            "paint_hint(",
            "paint_meta_align(",
            "paint_label_align(",
            "paint_chevron_mark(",
            "text_width(",
            "column_header_fill(",
            "group_title_fill(",
            "install_class_brush(",
            "fill(",
            "frame(",
        ],
    ),
    (
        "src/pane/pview.rs",
        &[
            "preview_fonts(",
            "paint_text_flags(",
            "paint_label(",
            "paint_meta(",
            "paint_meta_right(",
            "paint_center_meta(",
            "fill(",
        ],
    ),
];

fn crate_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn code_without_line_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    for line in src.lines() {
        let code = match line.find("//") {
            Some(i) => &line[..i],
            None => line,
        };
        out.push_str(code);
        out.push('\n');
    }
    out
}

fn banned_hits(code: &str) -> Vec<&'static str> {
    BANNED
        .iter()
        .copied()
        .filter(|pat| if *pat == "CreateFont" { gdi_create_font(code) } else { code.contains(pat) })
        .collect()
}

fn ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// GDI `CreateFont`, `CreateFontW`, and `CreateFontIndirect*`.
///
/// The name has to end on an identifier boundary. DirectWrite
/// `IDWriteFont::CreateFontFace` contains those letters and is not a GDI call.
fn gdi_create_font(code: &str) -> bool {
    let needle = "CreateFont";
    let bytes = code.as_bytes();
    let mut from = 0;
    while let Some(at) = code[from..].find(needle) {
        let start = from + at;
        let end = start + needle.len();
        let boundary = start == 0 || !ident_byte(bytes[start - 1]);
        if boundary {
            let rest = &code[end..];
            let rest_b = rest.as_bytes();
            if rest_b.first().is_none_or(|b| !ident_byte(*b)) {
                return true;
            }
            if rest_b[0] == b'W' && rest_b.get(1).is_none_or(|b| !ident_byte(*b)) {
                return true;
            }
            if rest.starts_with("Indirect") {
                return true;
            }
        }
        from = end;
    }
    false
}

fn read_code(rel: &str) -> String {
    let path = crate_root().join(rel);
    let src =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    code_without_line_comments(&src)
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = std::fs::read_dir(dir).unwrap_or_else(|e| panic!("read {}: {e}", dir.display()));
    for entry in entries {
        let entry = entry.unwrap_or_else(|e| panic!("read {}: {e}", dir.display()));
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

fn rel_from_root(path: &Path) -> String {
    path.strip_prefix(crate_root())
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comment_lines_do_not_count_as_paint_calls() {
        let code = code_without_line_comments(
            "// CreateSolidBrush\nlet _ = CreateFontIndirectW(&lf); // RGB(1, 2, 3)\n",
        );
        assert_eq!(banned_hits(&code), vec!["CreateFont"]);
        assert!(banned_hits("SetTextColor(dc, c)\nSetBkColor(dc, c)\n").len() >= 2);
        assert!(banned_hits("paint_button(dc, r)").is_empty());
    }

    #[test]
    fn create_font_face_is_not_gdi_and_create_font_w_is() {
        assert!(banned_hits("font.CreateFontFace().ok()?").is_empty());
        assert!(banned_hits("IDWriteFont::CreateFontFace").is_empty());
        assert_eq!(banned_hits("CreateFontW(0, 0, &name)"), vec!["CreateFont"]);
        assert_eq!(banned_hits("CreateFont(&lf)"), vec!["CreateFont"]);
        assert_eq!(banned_hits("CreateFontIndirectW(&lf)"), vec!["CreateFont"]);
        assert_eq!(banned_hits("CreateFontIndirectA(&lf)"), vec!["CreateFont"]);
        assert_eq!(banned_hits("let face = font.CreateFontFace(); CreateFontW(1);"), vec!["CreateFont"]);
    }

    #[test]
    fn windows_outside_ui_do_not_grow_their_own_brushes_fonts_or_colours() {
        let mut sorted = ALLOW.to_vec();
        sorted.sort_unstable();
        assert_eq!(ALLOW, sorted.as_slice(), "keep ALLOW sorted");

        let mut files = Vec::new();
        rust_files(&crate_root().join("src"), &mut files);
        let mut offenders = Vec::new();
        for path in files {
            let rel = rel_from_root(&path);
            if rel.starts_with("src/ui/") {
                continue;
            }
            let code = code_without_line_comments(&std::fs::read_to_string(&path).unwrap());
            let hits = banned_hits(&code);
            if hits.is_empty() {
                assert!(
                    !ALLOW.contains(&rel.as_str()),
                    "{rel} is on ALLOW but no longer paints on its own"
                );
                continue;
            }
            if !ALLOW.contains(&rel.as_str()) {
                offenders.push(format!("{rel}: {}", hits.join(", ")));
            }
        }
        assert!(
            offenders.is_empty(),
            "direct paint outside src/ui:\n{}",
            offenders.join("\n")
        );

        for rel in ALLOW {
            let hits = banned_hits(&read_code(rel));
            assert!(
                !hits.is_empty(),
                "{rel} is on ALLOW but no longer paints on its own: remove it"
            );
        }
    }

    #[test]
    fn migrated_windows_paint_only_through_the_shared_module() {
        for (rel, needles) in MIGRATED {
            assert!(
                !ALLOW.contains(rel),
                "{rel} is migrated and must not be exempt"
            );
            let code = read_code(rel);
            let hits = banned_hits(&code);
            assert!(hits.is_empty(), "{rel} paints on its own: {hits:?}");
            assert!(
                !code.contains("aa_rfill("),
                "{rel} still paints its own rounded rect"
            );
            for needle in *needles {
                assert!(code.contains(needle), "{rel} no longer calls {needle}");
            }
        }
    }

    #[test]
    fn segment_painter_uses_tokens_not_raw_gdi_colours() {
        let code = read_code("src/ui/segment.rs");
        let hits = banned_hits(&code);
        assert!(hits.is_empty(), "segment.rs paints with raw GDI: {hits:?}");
        assert!(code.contains("paint_segment_group("));
        assert!(code.contains("tokens_for("));
        assert!(code.contains("segment_border("));
        let callers = ["src/ui/itemdlg.rs", "src/ui/srvdlg.rs", "src/ui/iconpick.rs", "src/settings/win.rs"];
        for rel in callers {
            let code = read_code(rel);
            assert!(code.contains("paint_segment_group("), "{rel}");
            let stripped = code.replace("paint_segment_group(", "");
            assert!(!stripped.contains("paint_segment("), "{rel} still calls paint_segment");
        }
    }
}
