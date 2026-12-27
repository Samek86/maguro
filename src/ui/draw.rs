use windows::Win32::UI::Controls::{IImageList, ILD_NORMAL, LoadIconWithScaleDown};

use crate::imports::*;
use super::*;
use crate::app::*;
use crate::pane::*;
use crate::session::*;
use crate::i18n::*;

// ---------- drawing (plain GDI: square shapes need no anti-aliasing, and fills are cheap) ----------

pub(crate) fn cref(rgb: u32) -> COLORREF {
    COLORREF((rgb & 0xFF) << 16 | (rgb & 0xFF00) | (rgb >> 16 & 0xFF))
}

pub(crate) unsafe fn fill(dc: HDC, r: RECT, rgb: u32) {
    SetDCBrushColor(dc, cref(rgb));
    FillRect(dc, &r, HBRUSH(GetStockObject(DC_BRUSH).0));
}

pub(crate) unsafe fn frame(dc: HDC, r: RECT, w: i32, rgb: u32) {
    let sides = [RECT { bottom: r.top + w, ..r }, RECT { top: r.bottom - w, ..r }, RECT { right: r.left + w, ..r }, RECT { left: r.right - w, ..r }];
    for side in sides {
        fill(dc, side, rgb);
    }
}

/// Y of chevron row `k` (`0..=arm`). `up` puts the point on `top`.
fn chevron_row(top: i32, up: bool, arm: i32, k: i32) -> i32 {
    top + if up { k } else { arm - k }
}

/// Sort and collapse mark. `top` is the first row. `up` puts the point on that row.
/// `thick` is the stroke in pixels, the same square the list header used.
pub(crate) unsafe fn paint_chevron_mark(dc: HDC, cx: i32, top: i32, up: bool, arm: i32, thick: i32, rgb: u32) {
    for k in 0..=arm {
        let y = chevron_row(top, up, arm, k);
        fill(dc, RECT { left: cx - k, top: y, right: cx - k + thick, bottom: y + thick }, rgb);
        fill(dc, RECT { left: cx + k, top: y, right: cx + k + thick, bottom: y + thick }, rgb);
    }
}

pub(crate) unsafe fn text(dc: HDC, mut r: RECT, s: &str, font: HFONT, rgb: u32, align: DRAW_TEXT_FORMAT) {
    draw_line(dc, &mut r, s, font, rgb, align | DT_END_ELLIPSIS);
}

/// A path, shortened in the middle so the last part stays visible.
pub(crate) unsafe fn text_path(dc: HDC, mut r: RECT, s: &str, font: HFONT, rgb: u32, align: DRAW_TEXT_FORMAT) {
    draw_line(dc, &mut r, s, font, rgb, align | DT_PATH_ELLIPSIS);
}

/// Folder-chip label. Same ellipsis rules as [`text`] / [`text_path`], placed by [`chip_ink_top`].
pub(crate) unsafe fn text_chip(dc: HDC, r: RECT, s: &str, font: HFONT, rgb: u32, align: DRAW_TEXT_FORMAT) {
    let mut w: Vec<u16> = s.encode_utf16().collect();
    if w.is_empty() {
        return;
    }
    let old = SelectObject(dc, font.into());
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, cref(rgb));
    let m = line_metrics(dc, font);
    let flags = without_vertical(align) | DT_SINGLELINE | DT_NOPREFIX;
    let top = if m.ascent <= 0 { r.top } else { chip_ink_top(r.top, r.bottom - r.top, m) };
    let mut placed = RECT { top, bottom: top.saturating_add(m.height().max(1)), ..r };
    let noclip = align.0 & DT_NOCLIP.0 != 0;
    let saved = if noclip { 0 } else { SaveDC(dc) };
    if saved != 0 {
        IntersectClipRect(dc, r.left, r.top, r.right, r.bottom);
    }
    DrawTextW(dc, &mut w, &mut placed, flags | DT_TOP);
    if saved != 0 {
        let _ = RestoreDC(dc, saved);
    }
    if !old.is_invalid() {
        SelectObject(dc, old);
    }
}

/// Which ink box `ink_line_top` centers. Chosen from the string, because one face
/// (and one cached `HFONT`) draws Hangul, kana, and Latin with different ink.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InkKind {
    /// Caps sit under the internal leading.
    Latin,
    /// Hangul, kana, and ideographs fill the top of the em and leave descent unused.
    Cjk,
    /// Icons, punctuation, and other marks that already fill the em square.
    Em,
}

/// Square CJK ink: Hangul, kana, ideographs, and the halfwidth katakana block.
fn is_cjk_ink(c: char) -> bool {
    matches!(
        c,
        '\u{1100}'..='\u{11FF}'
            | '\u{2E80}'..='\u{2FDF}'
            | '\u{3040}'..='\u{30FF}'
            | '\u{3130}'..='\u{318F}'
            | '\u{31F0}'..='\u{31FF}'
            | '\u{3200}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{A960}'..='\u{A97F}'
            | '\u{AC00}'..='\u{D7FF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{FF66}'..='\u{FF9D}'
            | '\u{20000}'..='\u{3FFFD}'
    )
}

/// CJK wins when a run mixes scripts: the square glyphs set the top of the ink.
pub(crate) fn ink_kind(s: &str) -> InkKind {
    let mut cjk = false;
    let mut cap = false;
    for c in s.chars() {
        if is_cjk_ink(c) {
            cjk = true;
        } else if c.is_alphabetic() || c.is_ascii_digit() {
            cap = true;
        }
    }
    if cjk {
        InkKind::Cjk
    } else if cap {
        InkKind::Latin
    } else {
        InkKind::Em
    }
}

/// Top of a `DT_TOP | DT_SINGLELINE` rect that centers the visible glyph box in the cell.
///
/// `DT_VCENTER` centers `tmAscent + tmDescent` and gives the extra pixel to the bottom,
/// so an odd leftover leaves the ink half a pixel high. Latin caps leave the internal
/// leading empty, so that center sits about `internalLeading / 2` too low (Segoe UI
/// at 11px). CJK ink on Malgun Gothic at 100% is only that leftover pixel high in a
/// 16 DIP chip (top gap 1, bottom gap 2). Shifting by the whole `descent / 2` (1px
/// for these faces) flips the chip to top 2 / bottom 1 and drops a centered button
/// from 4/4 to 5/3. The CJK step is about half of that, truncated toward zero so it
/// does not cross the cell center, and it is kept only when the gaps get strictly
/// closer. An even split stays even. Icons stay on the `tmHeight` center.
pub(crate) fn ink_line_top(cell_top: i32, cell_h: i32, m: LineMetrics, kind: InkKind) -> i32 {
    let tm_h = m.height();
    if cell_h <= 0 || tm_h <= 0 {
        return cell_top;
    }
    let vtop = cell_top + (cell_h - tm_h) / 2;
    let leading = m.internal_leading.clamp(0, m.ascent);
    let descent = m.descent.max(0);
    let nudge = match kind {
        InkKind::Latin => -(leading / 2),
        // Half of the old `descent / 2` step, truncated toward the unshifted
        // center. That half is 0 for descent 2 or 3 (100% and 12px faces). A
        // taller face would offer 1px or more, but `DT_VCENTER` is already
        // within half a pixel, so the step is not taken: it would only swap
        // the leftover pixel on a chip or open an even split on a button.
        InkKind::Cjk => cjk_nudge(descent, cell_h, tm_h),
        InkKind::Em => 0,
    };
    vtop + nudge
}

/// DrawText top that centers the visible glyph in the cell.
/// Latin uses the cap height, not the em box. The em box includes empty leading,
/// so centering it leaves the letters high in a short key chip.
pub(crate) fn visible_ink_top(cell_top: i32, cell_h: i32, m: LineMetrics, kind: InkKind) -> i32 {
    if cell_h <= 0 || m.ascent <= 0 {
        return cell_top;
    }
    match kind {
        InkKind::Latin => {
            let leading = m.internal_leading.clamp(0, m.ascent);
            let cap = (m.ascent - leading).max(1);
            let ink_top = cell_top + (cell_h - cap) / 2;
            ink_top - leading
        }
        _ => cell_top + (cell_h - m.height().max(1)) / 2,
    }
}

/// Top of a chip label. Centers the em square (`ascent` minus internal leading),
/// so the shift follows the face: Malgun, Yu Gothic, and Segoe each measure differently.
/// `ink_line_top` lifts Latin caps and leaves CJK on the em box, which sits high in a folder chip.
pub(crate) fn chip_ink_top(cell_top: i32, cell_h: i32, m: LineMetrics) -> i32 {
    if cell_h <= 0 || m.ascent <= 0 {
        return cell_top;
    }
    let leading = m.internal_leading.clamp(0, m.ascent);
    let ink_h = (m.ascent - leading).max(1);
    cell_top + (cell_h - ink_h) / 2 - leading
}

/// One line centered on its visible ink. `ink_line_top` is for buttons and fields.
pub(crate) unsafe fn text_visible(dc: HDC, r: RECT, s: &str, font: HFONT, rgb: u32, align: DRAW_TEXT_FORMAT) {
    let mut w: Vec<u16> = s.encode_utf16().collect();
    if w.is_empty() || r.bottom <= r.top {
        return;
    }
    let old = SelectObject(dc, font.into());
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, cref(rgb));
    let m = line_metrics(dc, font);
    let flags = without_vertical(align) | DT_SINGLELINE | DT_NOPREFIX;
    let top = if m.ascent <= 0 { r.top } else { visible_ink_top(r.top, r.bottom - r.top, m, ink_kind(s)) };
    let mut placed = RECT { top, bottom: top.saturating_add(m.height().max(1)), ..r };
    let saved = SaveDC(dc);
    if saved != 0 {
        IntersectClipRect(dc, r.left, r.top, r.right, r.bottom);
    }
    DrawTextW(dc, &mut w, &mut placed, flags | DT_TOP);
    if saved != 0 {
        let _ = RestoreDC(dc, saved);
    }
    if !old.is_invalid() {
        SelectObject(dc, old);
    }
}

/// Pane-number digit. [`text`] centers the em box, so the figure sits high in this
/// 22 DIP pill. The black box is centered instead. An odd leftover pixel stays below the ink.
pub(crate) unsafe fn paint_pane_num_digit(dc: HDC, r: RECT, s: &str, font: HFONT, rgb: u32) {
    let mut w: Vec<u16> = s.encode_utf16().collect();
    if w.is_empty() || r.bottom <= r.top {
        return;
    }
    let old = SelectObject(dc, font.into());
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, cref(rgb));
    let m = line_metrics(dc, font);
    let cell_h = r.bottom - r.top;
    let top = match digit_black_box(dc, &w, m.ascent) {
        Some((from_em, ink_h)) => pane_num_draw_top(r.top, cell_h, from_em, ink_h),
        None => visible_ink_top(r.top, cell_h, m, InkKind::Latin),
    };
    let mut placed = RECT { top, bottom: top.saturating_add(m.height().max(1)), ..r };
    let saved = SaveDC(dc);
    if saved != 0 {
        IntersectClipRect(dc, r.left, r.top, r.right, r.bottom);
    }
    DrawTextW(dc, &mut w, &mut placed, DT_CENTER | DT_END_ELLIPSIS | DT_SINGLELINE | DT_NOPREFIX | DT_TOP);
    if saved != 0 {
        let _ = RestoreDC(dc, saved);
    }
    if !old.is_invalid() {
        SelectObject(dc, old);
    }
}

/// `DT_TOP` y that centers `ink_h` pixels whose first row is `ink_from_em` below the em top.
/// The extra pixel of an odd split stays under the ink.
pub(crate) fn pane_num_draw_top(cell_top: i32, cell_h: i32, ink_from_em: i32, ink_h: i32) -> i32 {
    if cell_h <= 0 || ink_h <= 0 {
        return cell_top;
    }
    cell_top + (cell_h - ink_h) / 2 - ink_from_em
}

fn outline_matrix() -> MAT2 {
    MAT2 {
        eM11: FIXED { value: 1, fract: 0 },
        eM12: FIXED::default(),
        eM21: FIXED::default(),
        eM22: FIXED { value: 1, fract: 0 },
    }
}

/// Union of the glyph black boxes. `(pixels from the em top to the ink, ink height)`.
/// The font is already selected on `dc`.
unsafe fn digit_black_box(dc: HDC, words: &[u16], ascent: i32) -> Option<(i32, i32)> {
    if ascent <= 0 || words.is_empty() {
        return None;
    }
    let mat = outline_matrix();
    let mut top = i32::MAX;
    let mut bot = i32::MIN;
    for &ch in words {
        let mut gm = GLYPHMETRICS::default();
        if GetGlyphOutlineW(dc, ch as u32, GGO_METRICS, &mut gm, 0, None, &mat) == u32::MAX || gm.gmBlackBoxY == 0 {
            continue;
        }
        let y = ascent - gm.gmptGlyphOrigin.y;
        top = top.min(y);
        bot = bot.max(y + gm.gmBlackBoxY as i32);
    }
    (bot > top).then_some((top, bot - top))
}

/// Black-box rows below the em top. `to` is one past the last row, matching
/// `ascent - gmptGlyphOrigin.y` plus `gmBlackBoxY`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct InkSpan {
    pub from: i32,
    pub to: i32,
}

/// Half of `descent / 2`, kept only when the tm box is off by more than that.
/// The centered gap error is 0 or 1, so this is 0 whenever the line fits.
fn cjk_nudge(descent: i32, cell_h: i32, tm_h: i32) -> i32 {
    let half = (descent.max(0) / 2) / 2;
    let slack = cell_h - tm_h;
    let top = slack / 2;
    let bottom = slack - top;
    let error = (bottom - top).abs();
    if error > half { half } else { 0 }
}

/// One glyph's black box. The font is already selected. `None` when GDI has no outline.
unsafe fn glyph_span(dc: HDC, ch: char, ascent: i32) -> Option<InkSpan> {
    if ascent <= 0 {
        return None;
    }
    let mat = outline_matrix();
    let mut gm = GLYPHMETRICS::default();
    if GetGlyphOutlineW(dc, ch as u32, GGO_METRICS, &mut gm, 0, None, &mat) == u32::MAX || gm.gmBlackBoxY == 0 {
        return None;
    }
    let from = ascent - gm.gmptGlyphOrigin.y;
    Some(InkSpan { from, to: from + gm.gmBlackBoxY as i32 })
}

/// Union of the black boxes in `s`. Missing glyphs are skipped.
unsafe fn run_span(dc: HDC, s: &str, ascent: i32) -> Option<InkSpan> {
    span_of(dc, s.chars(), ascent)
}

/// Union of the black boxes of `chars`. Missing glyphs are skipped.
unsafe fn span_of(dc: HDC, chars: impl IntoIterator<Item = char>, ascent: i32) -> Option<InkSpan> {
    let mut from = i32::MAX;
    let mut to = i32::MIN;
    for ch in chars {
        if let Some(span) = glyph_span(dc, ch, ascent) {
            from = from.min(span.from);
            to = to.max(span.to);
        }
    }
    (to > from).then_some(InkSpan { from, to })
}

/// Fallback cap-to-baseline body when a Latin/Cyrillic run has no outlines.
/// Descenders stay out. Tall lowercase (`l`, `t`, `d`) is included because some
/// faces draw it above the caps.
const LATIN_BODY: &[char] = &[
    'A', 'B', 'C', 'D', 'E', 'F', 'H', 'L', 'M', 'N', 'O', 'T', 'U', 'W', '0',
    'b', 'd', 'f', 'h', 'i', 'k', 'l', 'n', 'o', 't', 'x',
    'А', 'Б', 'В', 'Н', 'О', 'Ф', 'а', 'б', 'н', 'о', 'ф',
];

/// Font-level Latin/Cyrillic body, or the metric cap box when outlines are missing.
unsafe fn latin_body_span(dc: HDC, m: LineMetrics) -> InkSpan {
    span_of(dc, LATIN_BODY.iter().copied(), m.ascent).unwrap_or_else(|| latin_body_from_metrics(m))
}

fn latin_body_from_metrics(m: LineMetrics) -> InkSpan {
    let leading = m.internal_leading.clamp(0, m.ascent);
    InkSpan { from: leading, to: m.ascent.max(leading + 1) }
}

/// True when the selected face actually contains `ch`. A missing glyph still
/// returns a `.notdef` outline from `GetGlyphOutlineW`, which is not the ink
/// DrawText paints through font linking.
unsafe fn font_has_char(dc: HDC, ch: char) -> bool {
    let mut wide = [0u16; 2];
    let units = ch.encode_utf16(&mut wide);
    let mut idx = [0u16; 2];
    let got = GetGlyphIndicesW(dc, PCWSTR(units.as_ptr()), units.len() as i32, idx.as_mut_ptr(), GGI_MARK_NONEXISTING_GLYPHS);
    got != u32::MAX && idx[..units.len()].iter().all(|&i| i != 0xFFFF)
}

/// CJK ink of `s` from outlines in the selected face. Missing glyphs are skipped
/// so a `.notdef` box cannot stand in for a linked fallback face.
unsafe fn cjk_run_span(dc: HDC, s: &str, ascent: i32) -> Option<InkSpan> {
    let mut from = i32::MAX;
    let mut to = i32::MIN;
    for ch in s.chars().filter(|c| is_cjk_ink(*c)) {
        if !font_has_char(dc, ch) {
            continue;
        }
        if let Some(span) = glyph_span(dc, ch, ascent) {
            from = from.min(span.from);
            to = to.max(span.to);
        }
    }
    (to > from).then_some(InkSpan { from, to })
}

/// True when any CJK character in `s` is absent from the selected face and will
/// be drawn by font linking.
unsafe fn cjk_needs_fallback(dc: HDC, s: &str) -> bool {
    s.chars().any(|c| is_cjk_ink(c) && !font_has_char(dc, c))
}

/// Rasterized ink of the CJK characters in `s`, relative to the selected face's
/// em top. DrawText linking is what the address bar paints, so the black box
/// has to come from that same path when the UI face has no CJK outlines.
unsafe fn rendered_cjk_span(dc: HDC, font: HFONT, s: &str, m: LineMetrics) -> Option<InkSpan> {
    let cjk: String = s.chars().filter(|c| is_cjk_ink(*c)).collect();
    if cjk.is_empty() || m.ascent <= 0 {
        return None;
    }
    let mut words: Vec<u16> = cjk.encode_utf16().collect();
    let pad = m.height().max(m.ascent) + 4;
    let mut sz = SIZE::default();
    let old_src = SelectObject(dc, font.into());
    let _ = GetTextExtentPoint32W(dc, &words, &mut sz);
    if !old_src.is_invalid() {
        SelectObject(dc, old_src);
    }
    let w = (sz.cx + 8).max(16);
    let h = pad * 2 + m.height().max(1);
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits_ptr = std::ptr::null_mut();
    let bmp = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0).ok()?;
    let mem = CreateCompatibleDC(Some(dc));
    if mem.is_invalid() || bits_ptr.is_null() {
        let _ = DeleteObject(bmp.into());
        if !mem.is_invalid() {
            let _ = DeleteDC(mem);
        }
        return None;
    }
    let old_bmp = SelectObject(mem, bmp.into());
    let old_font = SelectObject(mem, font.into());
    fill(mem, RECT { left: 0, top: 0, right: w, bottom: h }, 0xFFFFFF);
    SetBkMode(mem, TRANSPARENT);
    SetTextColor(mem, cref(0));
    let mut placed = RECT { left: 2, top: pad, right: w - 2, bottom: pad + m.height().max(1) };
    DrawTextW(mem, &mut words, &mut placed, DT_LEFT | DT_SINGLELINE | DT_NOPREFIX | DT_TOP | DT_NOCLIP);
    let _ = GdiFlush();
    let bits = std::slice::from_raw_parts(bits_ptr as *const u8, (w * h * 4) as usize);
    let mut first = None;
    let mut last = 0;
    for y in 0..h {
        let row = (y * w * 4) as usize;
        let hit = (0..w).any(|x| {
            let i = row + (x * 4) as usize;
            (bits[i] as i32 - 255).abs() + (bits[i + 1] as i32 - 255).abs() + (bits[i + 2] as i32 - 255).abs() > 40
        });
        if hit {
            if first.is_none() {
                first = Some(y);
            }
            last = y;
        }
    }
    SelectObject(mem, old_font);
    SelectObject(mem, old_bmp);
    let _ = DeleteDC(mem);
    let _ = DeleteObject(bmp.into());
    let top = first?;
    Some(InkSpan { from: top - pad, to: last + 1 - pad })
}

/// This Latin/Cyrillic run's ink, with descenders clipped at the baseline.
/// `Local` keeps the tall `l`; `AppData` does not grow a `p` tail.
unsafe fn latin_run_span(dc: HDC, s: &str, ascent: i32) -> Option<InkSpan> {
    if ascent <= 0 {
        return None;
    }
    let mut from = i32::MAX;
    let mut to = i32::MIN;
    for ch in s.chars() {
        let Some(span) = glyph_span(dc, ch, ascent) else { continue };
        if span.from >= ascent {
            continue;
        }
        from = from.min(span.from);
        to = to.max(span.to.min(ascent));
    }
    (to > from).then_some(InkSpan { from, to })
}

struct CrumbFaceInk {
    font: usize,
    latin: InkSpan,
    sep: Option<InkSpan>,
    ellipsis: Option<InkSpan>,
}

struct CrumbRunInk {
    font: usize,
    text: String,
    span: Option<InkSpan>,
}

static CRUMB_FACE_INK: Mutex<Vec<CrumbFaceInk>> = Mutex::new(Vec::new());
static CRUMB_RUN_INK: Mutex<Vec<CrumbRunInk>> = Mutex::new(Vec::new());

fn crumb_font_key(font: HFONT) -> usize {
    font.0 as usize
}

/// Drop cached crumb ink for `font`. `delete_font` calls this because GDI recycles handles.
pub(crate) fn forget_crumb_ink(font: HFONT) {
    let key = crumb_font_key(font);
    if key == 0 {
        return;
    }
    if let Ok(mut slots) = CRUMB_FACE_INK.lock() {
        slots.retain(|s| s.font != key);
    }
    if let Ok(mut slots) = CRUMB_RUN_INK.lock() {
        slots.retain(|s| s.font != key);
    }
}

fn remember_face_ink(slot: CrumbFaceInk) {
    if slot.font == 0 {
        return;
    }
    if let Ok(mut slots) = CRUMB_FACE_INK.lock() {
        if let Some(existing) = slots.iter_mut().find(|s| s.font == slot.font) {
            *existing = slot;
        } else {
            if slots.len() >= 64 {
                slots.remove(0);
            }
            slots.push(slot);
        }
    }
}

fn cached_face_ink(font: HFONT) -> Option<(InkSpan, Option<InkSpan>, Option<InkSpan>)> {
    let key = crumb_font_key(font);
    if key == 0 {
        return None;
    }
    CRUMB_FACE_INK.lock().ok().and_then(|slots| slots.iter().find(|s| s.font == key).map(|s| (s.latin, s.sep, s.ellipsis)))
}

fn cached_run_ink(font: HFONT, text: &str) -> Option<Option<InkSpan>> {
    let key = crumb_font_key(font);
    if key == 0 {
        return None;
    }
    CRUMB_RUN_INK.lock().ok().and_then(|slots| slots.iter().find(|s| s.font == key && s.text == text).map(|s| s.span))
}

fn remember_run_ink(font: HFONT, text: &str, span: Option<InkSpan>) {
    let key = crumb_font_key(font);
    if key == 0 {
        return;
    }
    if let Ok(mut slots) = CRUMB_RUN_INK.lock() {
        if let Some(existing) = slots.iter_mut().find(|s| s.font == key && s.text == text) {
            existing.span = span;
            return;
        }
        if slots.len() >= 64 {
            slots.remove(0);
        }
        slots.push(CrumbRunInk { font: key, text: text.to_string(), span });
    }
}

/// Face-level Latin body and the `›` / `…` marks. The font is already selected.
unsafe fn face_crumb_ink(dc: HDC, font: HFONT, m: LineMetrics) -> (InkSpan, Option<InkSpan>, Option<InkSpan>) {
    if let Some(hit) = cached_face_ink(font) {
        return hit;
    }
    let latin = latin_body_span(dc, m);
    let sep = glyph_span(dc, '›', m.ascent);
    let ellipsis = glyph_span(dc, '…', m.ascent);
    remember_face_ink(CrumbFaceInk { font: crumb_font_key(font), latin, sep, ellipsis });
    (latin, sep, ellipsis)
}

/// Ink box the address bar centers for `s`. Latin/Cyrillic uses the run with
/// descenders clipped at the baseline, CJK the run's square glyphs, and `›` /
/// `…` the mark itself.
unsafe fn crumb_ink_span(dc: HDC, font: HFONT, s: &str, m: LineMetrics) -> Option<InkSpan> {
    if m.ascent <= 0 {
        return None;
    }
    let (latin, sep, ellipsis) = face_crumb_ink(dc, font, m);
    match s {
        "›" => sep.or(Some(latin)),
        "…" => ellipsis.or(Some(latin)),
        _ if ink_kind(s) == InkKind::Cjk => {
            if let Some(hit) = cached_run_ink(font, s) {
                hit.or(Some(latin))
            } else {
                let span = if cjk_needs_fallback(dc, s) {
                    rendered_cjk_span(dc, font, s, m).or_else(|| cjk_run_span(dc, s, m.ascent))
                } else {
                    cjk_run_span(dc, s, m.ascent).or_else(|| run_span(dc, s, m.ascent))
                };
                remember_run_ink(font, s, span);
                span.or(Some(latin))
            }
        }
        _ if ink_kind(s) == InkKind::Em => run_span(dc, s, m.ascent).or(Some(latin)),
        _ => {
            if let Some(hit) = cached_run_ink(font, s) {
                hit.or(Some(latin))
            } else {
                let span = latin_run_span(dc, s, m.ascent);
                remember_run_ink(font, s, span);
                span.or(Some(latin))
            }
        }
    }
}

/// `DT_TOP` y that centers `ink` on the address-bar pill. An odd leftover stays below.
pub(crate) fn crumb_ink_draw_top(pill_top: i32, pill_h: i32, ink: InkSpan) -> i32 {
    pane_num_draw_top(pill_top, pill_h, ink.from, (ink.to - ink.from).max(0))
}

/// Address-bar crumb. Each script is centered on the pill from its own ink box,
/// so Malgun Gothic's large internal leading cannot lift the whole bar, and `›`
/// is not left on the em-box center used by buttons.
///
/// `pill` is the address bar: the field is inset, and the ink may use that
/// padding. The label width is unchanged, so the ellipsis still ends in the same place.
pub(crate) unsafe fn paint_crumb(dc: HDC, r: RECT, pill: RECT, s: &str, font: HFONT, rgb: u32, align: DRAW_TEXT_FORMAT) {
    let mut w: Vec<u16> = s.encode_utf16().collect();
    if w.is_empty() || r.bottom <= r.top {
        return;
    }
    let m = line_metrics(dc, font);
    let old = SelectObject(dc, font.into());
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, cref(rgb));
    let pill_h = (pill.bottom - pill.top).max(0);
    let top = match crumb_ink_span(dc, font, s, m) {
        Some(ink) => crumb_ink_draw_top(pill.top, pill_h, ink),
        None if m.ascent <= 0 => r.top,
        None => ink_line_top(r.top, r.bottom - r.top, m, ink_kind(s)),
    };
    let mut placed = RECT { top, bottom: top.saturating_add(m.height().max(1)), ..r };
    let noclip = align.0 & DT_NOCLIP.0 != 0;
    let saved = if noclip { 0 } else { SaveDC(dc) };
    if saved != 0 {
        IntersectClipRect(dc, r.left, pill.top.min(r.top), r.right, pill.bottom.max(r.bottom));
    }
    let flags = without_vertical(align) | DT_SINGLELINE | DT_NOPREFIX | DT_TOP | if noclip { DT_NOCLIP } else { DRAW_TEXT_FORMAT(0) };
    DrawTextW(dc, &mut w, &mut placed, flags);
    if saved != 0 {
        let _ = RestoreDC(dc, saved);
    }
    if !old.is_invalid() {
        SelectObject(dc, old);
    }
}

/// How far `ink_line_top` moves a line whose cell is exactly the font height.
/// Positive moves the glyphs down. Used when a block is already centered on `tmHeight`.
pub(crate) unsafe fn optical_nudge(dc: HDC, font: HFONT, s: &str) -> i32 {
    let m = line_metrics(dc, font);
    let h = m.height();
    if h <= 0 {
        return 0;
    }
    ink_line_top(0, h, m, ink_kind(s))
}

fn without_vertical(extra: DRAW_TEXT_FORMAT) -> DRAW_TEXT_FORMAT {
    DRAW_TEXT_FORMAT(extra.0 & !(DT_TOP.0 | DT_VCENTER.0 | DT_BOTTOM.0))
}

unsafe fn draw_line(dc: HDC, r: &mut RECT, s: &str, font: HFONT, rgb: u32, extra: DRAW_TEXT_FORMAT) {
    let mut w: Vec<u16> = s.encode_utf16().collect();
    if w.is_empty() {
        return; // an empty Vec's dangling pointer crashes DrawTextW even with length 0
    }
    let old = SelectObject(dc, font.into());
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, cref(rgb));
    paint_ink_words(dc, *r, &mut w, font, extra, s);
    SelectObject(dc, old);
}

/// Single line, font already selected, colours already set.
unsafe fn paint_ink_words(dc: HDC, r: RECT, words: &mut [u16], font: HFONT, extra: DRAW_TEXT_FORMAT, source: &str) {
    let m = line_metrics(dc, font);
    let flags = without_vertical(extra) | DT_SINGLELINE | DT_NOPREFIX;
    if m.ascent <= 0 {
        let mut fallback = r;
        DrawTextW(dc, words, &mut fallback, flags | DT_VCENTER);
        return;
    }
    let top = ink_line_top(r.top, r.bottom - r.top, m, ink_kind(source));
    let mut placed = RECT { top, bottom: top.saturating_add(m.height().max(1)), ..r };
    let noclip = extra.0 & DT_NOCLIP.0 != 0;
    let saved = if noclip { 0 } else { SaveDC(dc) };
    if saved != 0 {
        IntersectClipRect(dc, r.left, r.top, r.right, r.bottom);
    }
    DrawTextW(dc, words, &mut placed, flags | DT_TOP | if noclip { DT_NOCLIP } else { DRAW_TEXT_FORMAT(0) });
    if saved != 0 {
        let _ = RestoreDC(dc, saved);
    }
}

/// One line with the caller's flags. `DT_VCENTER` uses the same glyph box as `text`.
pub(crate) unsafe fn draw_ink_line(dc: HDC, mut r: RECT, s: &str, font: HFONT, rgb: u32, extra: DRAW_TEXT_FORMAT) {
    draw_line(dc, &mut r, s, font, rgb, extra);
}

/// DrawText with the caller's flags. A single line with `DT_VCENTER` uses the same glyph box as [`text`].
/// Wrapped and top-aligned runs keep the flags, including tab stops. No end ellipsis unless `flags` asks.
pub(crate) unsafe fn paint_text_flags(dc: HDC, mut r: RECT, s: &str, font: HFONT, rgb: u32, flags: DRAW_TEXT_FORMAT) {
    let vcenter = flags.0 & DT_VCENTER.0 != 0;
    let wrap = flags.0 & DT_WORDBREAK.0 != 0;
    let calc = flags.0 & DT_CALCRECT.0 != 0;
    if vcenter && !wrap && !calc {
        draw_ink_line(dc, r, s, font, rgb, flags);
        return;
    }
    let mut w: Vec<u16> = s.encode_utf16().collect();
    if w.is_empty() {
        return;
    }
    let old = SelectObject(dc, font.into());
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, cref(rgb));
    DrawTextW(dc, &mut w, &mut r, flags | DT_NOPREFIX);
    SelectObject(dc, old);
}

/// Width of `words` in `font`. Empty text is 0. A failed measure leaves 0, same as a zeroed `SIZE`.
pub(crate) unsafe fn text_width(dc: HDC, font: HFONT, words: &[u16]) -> i32 {
    if words.is_empty() {
        return 0;
    }
    let old = SelectObject(dc, font.into());
    let mut sz = SIZE::default();
    let _ = GetTextExtentPoint32W(dc, words, &mut sz);
    SelectObject(dc, old);
    sz.cx
}

/// Shared checkbox. 16 DIP is the caller's box. The corner radius lives here.
/// `hot` uses the same accent wash as a hovered settings button. Light and dark come from `pal()`.
pub(crate) unsafe fn draw_tick(dc: HDC, r: RECT, tick: crate::shell::ctxmenu::Tick, accent: u32, dpi: i32, icon: HFONT, ground: u32, hot: bool) {
    let s = |v: i32| v * dpi.max(96) / 96;
    let rad = s(3).max(1);
    let card = pal().card;
    match tick {
        crate::shell::ctxmenu::Tick::On => {
            let wash = if hot { blend(accent, 0xFFFFFF, 0.12) } else { accent };
            aa_rfill(dc, r, rad, wash, Some(wash), ground);
            text(dc, r, "\u{E73E}", icon, on_color(wash), DT_CENTER);
        }
        crate::shell::ctxmenu::Tick::Mixed => {
            let wash = if hot { blend(card, accent, 0.12) } else { card };
            aa_rfill(dc, r, rad, wash, Some(accent), ground);
            let mid = (r.top + r.bottom) / 2;
            let bar = s(1).max(1);
            fill(dc, RECT { left: r.left + s(3), top: mid - bar, right: r.right - s(3), bottom: mid + bar }, accent);
        }
        crate::shell::ctxmenu::Tick::Off => {
            let wash = if hot { blend(card, accent, 0.12) } else { card };
            let edge = if hot { accent } else { pal().line };
            aa_rfill(dc, r, rad, wash, Some(edge), ground);
        }
    }
}

/// Checkbox on the token ground. On is cerulean. The mark is the shared icon font.
pub(crate) unsafe fn paint_check(dc: HDC, r: RECT, on: bool, hot: bool, dpi: i32, ground: u32) {
    let tick = if on { crate::shell::ctxmenu::Tick::On } else { crate::shell::ctxmenu::Tick::Off };
    draw_tick(dc, r, tick, crate::live_accent(), dpi, super::icon_font(), ground, hot);
}

/// Multi-line text wrapped at `r`'s width. `calc` only measures, with the same font and flags.
pub(crate) unsafe fn wrap_text(dc: HDC, r: RECT, s: &str, font: HFONT, rgb: u32, calc: bool) -> (i32, i32) {
    wrap_text_flags(dc, r, s, font, rgb, calc, DRAW_TEXT_FORMAT(0))
}

/// [`wrap_text`] with an end ellipsis when the block is taller than `r`.
pub(crate) unsafe fn wrap_text_ellipsis(dc: HDC, r: RECT, s: &str, font: HFONT, rgb: u32, calc: bool) -> (i32, i32) {
    wrap_text_flags(dc, r, s, font, rgb, calc, DT_END_ELLIPSIS)
}

unsafe fn wrap_text_flags(dc: HDC, mut r: RECT, s: &str, font: HFONT, rgb: u32, calc: bool, extra: DRAW_TEXT_FORMAT) -> (i32, i32) {
    let mut w: Vec<u16> = s.encode_utf16().collect();
    if w.is_empty() {
        return (0, 0);
    }
    let old = SelectObject(dc, font.into());
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, cref(rgb));
    let flags = DT_WORDBREAK | DT_EDITCONTROL | DT_NOPREFIX | extra | if calc { DT_CALCRECT } else { DRAW_TEXT_FORMAT(0) };
    DrawTextW(dc, &mut w, &mut r, flags);
    SelectObject(dc, old);
    (r.right - r.left, r.bottom - r.top)
}

/// Where a wrapped block of height `th` is drawn inside `r`.
/// A shorter block is centred, then shifted by `nudge` when the shift stays inside `r`.
/// A block as tall as `r`, or taller, keeps `r`.
fn center_block(r: RECT, th: i32, nudge: i32) -> RECT {
    let room = r.bottom - r.top;
    if th <= 0 || th >= room {
        return r;
    }
    let top = r.top + (room - th) / 2;
    let mut dest = RECT { top, bottom: top + th, ..r };
    if dest.top + nudge >= r.top && dest.bottom + nudge <= r.bottom {
        dest.top += nudge;
        dest.bottom += nudge;
    }
    dest
}

/// Word-wrapped text, centred in `r`, in the token text colour.
/// Same break flags as [`wrap_text`], plus `DT_CENTER`. A shorter block uses [`center_block`]
/// with [`optical_nudge`], so the glyphs sit on the same box as [`text`].
pub(crate) unsafe fn paint_center_wrap(dc: HDC, r: RECT, s: &str, font: HFONT) {
    if r.right <= r.left || r.bottom <= r.top {
        return;
    }
    let mut w: Vec<u16> = s.encode_utf16().collect();
    if w.is_empty() {
        return;
    }
    let old = SelectObject(dc, font.into());
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, cref(ui_tokens().text));
    let flags = DT_CENTER | DT_WORDBREAK | DT_EDITCONTROL | DT_NOPREFIX;
    let mut measure = r;
    DrawTextW(dc, &mut w, &mut measure, flags | DT_CALCRECT);
    let mut dest = center_block(r, measure.bottom - measure.top, optical_nudge(dc, font, s));
    DrawTextW(dc, &mut w, &mut dest, flags);
    SelectObject(dc, old);
}

// Paints only the invalid area into an off-screen buffer and blits once (no flicker mid-drag).
pub(crate) unsafe fn buffered(h: HWND, draw: impl FnOnce(HDC, RECT)) {
    buffered_inner(h, false, draw);
}

/// Like [`buffered`], then marks the buffer opaque. A GDI fill on `BPBF_TOPDOWNDIB`
/// leaves alpha at 0, and the blit keeps the frame that was already there.
pub(crate) unsafe fn buffered_solid(h: HWND, draw: impl FnOnce(HDC, RECT)) {
    buffered_inner(h, true, draw);
}

struct PaintFrame {
    h: HWND,
    ps: PAINTSTRUCT,
    pb: isize,
    solid: bool,
}

impl Drop for PaintFrame {
    fn drop(&mut self) {
        unsafe {
            if self.pb != 0 {
                if self.solid {
                    // Whole buffer: the ground fill has no alpha of its own.
                    let _ = BufferedPaintSetAlpha(self.pb, None, 255);
                }
                let _ = EndBufferedPaint(self.pb, true);
                self.pb = 0;
            }
            let _ = EndPaint(self.h, &self.ps);
        }
    }
}

unsafe fn buffered_inner(h: HWND, solid: bool, draw: impl FnOnce(HDC, RECT)) {
    let mut frame = PaintFrame { h, ps: PAINTSTRUCT::default(), pb: 0, solid };
    let hdc = BeginPaint(h, &mut frame.ps);
    let mut rc = RECT::default();
    _ = GetClientRect(h, &mut rc);
    let target = frame.ps.rcPaint;
    let mut mem = HDC::default();
    let pb = BeginBufferedPaint(hdc, &target, BPBF_TOPDOWNDIB, None, &mut mem);
    frame.pb = pb;
    if pb == 0 {
        draw(hdc, rc);
    } else {
        draw(mem, rc);
    }
}

// Pane header colours (background, text/icons). A colour label fills the bar the way the accent
// does: solid while this pane is active, the same colour softened into the card while it is not.
// No label keeps the accent on the active pane only. Address and filter fields keep their own colours.
fn header_chrome(pane: HWND) -> PaneChrome {
    app(|a| {
        let active = a.panes.get(a.s.active).and_then(|p| p.as_ref()).is_some_and(|p| p.hwnd == pane) || a.drop_hover == pane;
        let label = a.panes.iter().position(|p| p.as_ref().is_some_and(|p| p.hwnd == pane)).and_then(|i| tint_color(a.s.tints.get(i).copied().unwrap_or(0)));
        pane_chrome(a.s.accent_now(), label, active, a.s.edge, pal())
    })
}

pub(crate) fn header_colors(pane: HWND) -> (u32, u32) {
    let c = header_chrome(pane);
    (c.head, c.ink)
}

/// Pointer state of an owner-drawn chrome button. Pressed wins over hover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChromePress {
    Rest,
    Hover,
    Pressed,
}

/// Fill and icon for one chrome button. `fill` is the whole face, after hover or press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ChromeFace {
    pub fill: u32,
    pub icon: u32,
}

/// Face of an owner-drawn chrome button.
///
/// The horizontal bar, the vertical column, the overflow chevron, and the
/// right-hand icon strip all go through [`draw_button`]. An on toggle keeps the
/// same fill as the off button, including hover and press, and paints only the
/// icon in `accent`. A disabled command stays gray and does not look on.
pub(crate) fn chrome_button_face(on: bool, press: ChromePress, disabled: bool, tinted: bool, bg: u32, ink: u32, sub: u32, accent: u32) -> ChromeFace {
    if disabled {
        return ChromeFace { fill: bg, icon: blend(bg, sub, 0.45) };
    }
    // Same mixes the off button already used. They blend into the plain ground,
    // not into an accent wash, so an on toggle does not grow a second colour.
    let wash = match (tinted, press) {
        (_, ChromePress::Rest) => None,
        (true, ChromePress::Pressed) => Some(0.3),
        (true, ChromePress::Hover) => Some(0.18),
        (false, ChromePress::Pressed) => Some(0.13),
        (false, ChromePress::Hover) => Some(0.07),
    };
    let fill = match wash {
        Some(t) => blend(bg, ink, t),
        None => bg,
    };
    let icon = if on {
        accent
    } else if tinted || press != ChromePress::Rest {
        ink
    } else {
        sub
    };
    ChromeFace { fill, icon }
}

pub(crate) unsafe fn draw_button(d: &DRAWITEMSTRUCT) {
    let (hover, dpi, font, icon_font, main) = app(|a| (a.hover, a.dpi, a.font, a.icon_font, a.main));
    let parent = GetParent(d.hwndItem).unwrap_or_default();
    let on_main = parent == main;
    let (dc, rc, id) = (d.hDC, d.rcItem, d.CtlID as i32);
    // Command buttons stay enabled so a gray command still receives the mouse (its tooltip).
    // The logical flag is what paints gray and what ignores the click.
    let cmd = if on_main && crate::toolbar::is_command_control(id) {
        crate::toolbar::command_visual(id)
    } else {
        None
    };
    let disabled = d.itemState.0 & ODS_DISABLED.0 != 0 || cmd.as_ref().is_some_and(|c| !c.enabled);
    let pressed = !disabled && d.itemState.0 & ODS_SELECTED.0 != 0;
    let hot = !disabled && hover == d.hwndItem;
    let (bg, ink) = if on_main { (pal().bg, pal().text) } else { header_colors(parent) };
    let tinted = bg != pal().bg && bg != pal().card;
    let toggled = cmd.as_ref().is_some_and(|c| c.on && !disabled);
    let press = if pressed {
        ChromePress::Pressed
    } else if hot {
        ChromePress::Hover
    } else {
        ChromePress::Rest
    };
    let accent = if toggled { app(|a| a.s.accent_now()) } else { 0 };
    let paint = chrome_button_face(toggled, press, disabled, tinted, bg, ink, pal().sub, accent);
    fill(dc, rc, paint.fill);
    let fg = paint.icon;
    if id == ID_FAV {
        // ★ filled (gray, or the header ink when tinted) in a favourite folder, otherwise ☆ with a small +
        let fav = app(|a| a.panes.iter().position(|p| p.as_ref().is_some_and(|p| p.hwnd == parent)).is_some_and(|i| a.s.is_fav(&a.s.paths[i])));
        if fav {
            return draw_line_icon(dc, rc, LineIcon::StarFilled, if tinted { ink } else { pal().sub }, dpi);
        }
        // ☆ exactly where ★ goes, with a + at its centre
        return draw_line_icon(dc, rc, LineIcon::StarAdd, fg, dpi);
    }
    if !on_main {
        // F5: the up arrow is a refresh ring for one turn, in the same ink as the glyph.
        if id == ID_UP {
            if let Some(turn) = spin_turn(parent) {
                draw_refresh(dc, rc, fg, dpi, turn);
                return;
            }
        }
        if let Some(kind) = pane_line_icon(id) {
            draw_line_icon(dc, rc, kind, fg, dpi);
            return;
        }
        return text(dc, rc, glyph(id), icon_font, fg, DT_CENTER);
    }
    let s = |v: i32| v * dpi / 96;
    if (ID_DRIVE..ID_DRIVE + 26).contains(&id) {
        // The active pane's drive: full-strength letter over a selection-colour underline.
        let (mark, accent) = app(|a| (a.drive_mark, a.s.accent_now()));
        let marked = mark == Some(b'A' + (id - ID_DRIVE) as u8);
        if marked {
            fill(dc, RECT { left: rc.left + s(7), top: rc.bottom - s(2), right: rc.right - s(7), bottom: rc.bottom }, accent);
        }
        // Caps sit high next to the line icons. One DIP lowers the letter without touching the underline.
        let drop = s(1);
        let letter = RECT { top: rc.top + drop, bottom: rc.bottom + drop, ..rc };
        return text(dc, letter, &text_of(d.hwndItem), font, if marked { pal().text } else { fg }, DT_CENTER);
    }
    if id == ID_TB_LAYOUT {
        // the one label in the chrome: the current grid, after the 2×2 icon
        let icon = RECT { left: rc.left + s(4), right: rc.left + s(22), ..rc };
        draw_line_icon(dc, icon, LineIcon::Layout, fg, dpi);
        return text(dc, RECT { left: icon.right + s(4), ..rc }, &text_of(d.hwndItem), font, pal().text, DT_LEFT);
    }
    // icon only, names live in the tooltips. A dirty layout turns the whole save icon green.
    if let Some(kind) = tool_line_icon(id) {
        let dirty = id == ID_TB_SAVE && app(|a| a.dirty);
        draw_line_icon(dc, rc, kind, if dirty { GREEN } else { fg }, dpi);
        return;
    }
    // Command toolbar: icon only. The accessible name stays on the button window.
    if crate::toolbar::is_command_control(id) {
        if let Some(face) = &cmd {
            draw_line_icon(dc, rc, face.icon, fg, dpi);
        }
        return;
    }
    text(dc, rc, glyph(id), icon_font, fg, DT_CENTER);
}

fn pane_line_icon(id: i32) -> Option<LineIcon> {
    Some(match id {
        ID_BACK => LineIcon::Back,
        ID_FWD => LineIcon::Fwd,
        ID_UP => LineIcon::Up,
        ID_PANE_ADD => LineIcon::Add,
        _ => return None,
    })
}

// One turn per second. A press while it spins keeps going at least half a turn more, and it
// always stops on a whole turn, where the up arrow comes back.
const SPIN_TURN: std::time::Duration = std::time::Duration::from_millis(1000);

fn spin_window(now: Instant, existing: Option<(Instant, Instant)>) -> (Instant, Instant) {
    let start = match existing {
        Some((start, end)) if now < end => start,
        _ => now,
    };
    let need = (now + SPIN_TURN / 2 - start).as_nanos();
    let turns = need.div_ceil(SPIN_TURN.as_nanos()).max(1) as u32;
    (start, start + SPIN_TURN * turns)
}

fn spin_turn(pane: HWND) -> Option<f32> {
    let now = Instant::now();
    let (start, end) = app(|a| a.panes.iter().flatten().find(|p| p.hwnd == pane)?.spin)?;
    (now < end).then(|| (now - start).as_secs_f32() / SPIN_TURN.as_secs_f32() % 1.0)
}

/// F5 on this pane. The ring starts now; the pane timer advances it.
pub(crate) unsafe fn spin_refresh(i: usize) {
    let now = Instant::now();
    let h = app(|a| {
        let p = a.panes.get_mut(i)?.as_mut()?;
        p.spin = Some(spin_window(now, p.spin));
        Some(p.hwnd)
    });
    if let Some(h) = h {
        SetTimer(Some(h), TIMER_SPIN, 15, None);
        invalidate_up(h);
    }
}

pub(crate) unsafe fn spin_tick(h: HWND) {
    let now = Instant::now();
    let going = app(|a| {
        let p = a.panes.iter_mut().flatten().find(|p| p.hwnd == h)?;
        p.spin = p.spin.filter(|&(_, end)| now < end);
        Some(p.spin.is_some())
    });
    if going != Some(true) {
        _ = KillTimer(Some(h), TIMER_SPIN);
    }
    invalidate_up(h);
}

unsafe fn invalidate_up(h: HWND) {
    if let Ok(b) = GetDlgItem(Some(h), ID_UP) {
        _ = InvalidateRect(Some(b), None, false);
    }
}

/// One of the line masters in `sicon`, centred in `rc`.
pub(crate) unsafe fn draw_line_icon(dc: HDC, rc: RECT, kind: LineIcon, rgb: u32, dpi: i32) {
    let n = line_icon_px(dpi);
    let x = (rc.left + rc.right - n) / 2;
    let y = (rc.top + rc.bottom - n) / 2;
    blit_bgra(dc, RECT { left: x, top: y, right: x + n, bottom: y + n }, n, n, &line_icon_bgra(n, dpi, kind, rgb));
}

// ↻ from geometry, not a font glyph. A glyph turned by GDI snaps to whole pixels and is
// re-hinted at every angle, and its ink box is not the ring's centre, so it shook. This one
// turns about the ring's centre. Each pixel's coverage is its distance to the stroke, the
// same premultiplied blit the line icons use, and `stroke` is theirs, so it matches the up arrow.
pub(crate) fn refresh_coverage(n: i32, turn: f32, stroke: f32) -> Vec<u8> {
    let n = n.max(0);
    let c = n as f32 / 2.0;
    let (r, half) = (n as f32 * 0.35, stroke.max(1.0) / 2.0);
    let (a0, sweep) = ((-50f32).to_radians(), 290f32.to_radians());
    let a1 = a0 + sweep;
    let end = (r * a1.cos(), r * a1.sin());
    let tangent = (-a1.sin(), a1.cos()); // clockwise on screen (y down)
    let (len, fan) = (n as f32 * 0.22, 45f32.to_radians());
    let wings = [fan, -fan].map(|f| {
        let (sf, cf) = f.sin_cos();
        let (bx, by) = (-tangent.0, -tangent.1);
        (end.0 + len * (bx * cf - by * sf), end.1 + len * (bx * sf + by * cf))
    });
    let start = (r * a0.cos(), r * a0.sin());
    let seg = |p: (f32, f32), q: (f32, f32), x: f32, y: f32| {
        let (dx, dy) = (q.0 - p.0, q.1 - p.1);
        let t = (((x - p.0) * dx + (y - p.1) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
        (x - p.0 - t * dx).hypot(y - p.1 - t * dy)
    };
    let (sn, cs) = (turn * std::f32::consts::TAU).sin_cos();
    let mut out = Vec::with_capacity((n * n) as usize);
    for j in 0..n {
        for i in 0..n {
            let (u, v) = (i as f32 + 0.5 - c, j as f32 + 0.5 - c);
            let (x, y) = (u * cs + v * sn, -u * sn + v * cs);
            let ang = (y.atan2(x) - a0).rem_euclid(std::f32::consts::TAU);
            let ring = if ang <= sweep { (x.hypot(y) - r).abs() } else { (x - end.0).hypot(y - end.1).min((x - start.0).hypot(y - start.1)) };
            let d = wings.iter().fold(ring, |d, &w| d.min(seg(end, w, x, y)));
            out.push(((half - d + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8);
        }
    }
    out
}

unsafe fn draw_refresh(dc: HDC, rc: RECT, rgb: u32, dpi: i32, turn: f32) {
    let n = line_icon_px(dpi);
    let px = coverage_bgra(&refresh_coverage(n, turn, line_icon_stroke(dpi)), rgb);
    let (x, y) = ((rc.left + rc.right - n) / 2, (rc.top + rc.bottom - n) / 2);
    blit_bgra(dc, RECT { left: x, top: y, right: x + n, bottom: y + n }, n, n, &px);
}

#[cfg(test)]
mod spin_tests {
    use super::*;

    #[test]
    fn refresh_ring_turns_about_its_centre_and_keeps_its_ink() {
        for dpi in [96, 144, 192] {
            let (n, w) = (line_icon_px(dpi), line_icon_stroke(dpi));
            let rest = refresh_coverage(n, 0.0, w);
            let quarter = refresh_coverage(n, 0.25, w);
            for j in 0..n {
                for i in 0..n {
                    let (a, b) = (quarter[(j * n + i) as usize] as i32, rest[((n - 1 - i) * n + j) as usize] as i32);
                    assert!((a - b).abs() <= 1, "{n} ({i},{j}) {a} vs {b}");
                }
            }
            let ink = |t: f32| refresh_coverage(n, t, w).iter().map(|&a| a as f32).sum::<f32>();
            for t in [0.07, 0.13, 0.31, 0.5, 0.77] {
                assert!((ink(t) / ink(0.0) - 1.0).abs() < 0.04, "{n} {t}");
            }
            assert!(rest.iter().any(|&a| a >= 200) && rest[(n / 2 * n + n / 2) as usize] == 0, "{n}: a ring, hollow middle");
        }
    }

    #[test]
    fn one_f5_is_one_turn_and_another_finishes_on_a_whole_turn() {
        let t0 = Instant::now();
        let first = spin_window(t0, None);
        assert_eq!(first, (t0, t0 + std::time::Duration::from_millis(1000)));
        let second = spin_window(t0 + std::time::Duration::from_millis(900), Some(first));
        let third = spin_window(t0 + std::time::Duration::from_millis(1500), Some(second));
        assert_eq!(third, (t0, t0 + std::time::Duration::from_millis(2000)));
        let again = spin_window(t0 + std::time::Duration::from_millis(2000), Some(third));
        assert_eq!(again.0, t0 + std::time::Duration::from_millis(2000));
        assert_eq!(again.1 - again.0, std::time::Duration::from_millis(1000));
    }
}

/// Premultiplied top-down BGRA (`w`×`h`) drawn into `to` through a throwaway DIB.
pub(crate) unsafe fn blit_bgra(dc: HDC, to: RECT, w: i32, h: i32, px: &[u8]) {
    if w <= 0 || h <= 0 || px.len() < (w as usize) * (h as usize) * 4 {
        return;
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    let Ok(bmp) = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else { return };
    std::slice::from_raw_parts_mut(bits as *mut u8, (w as usize) * (h as usize) * 4).copy_from_slice(&px[..(w as usize) * (h as usize) * 4]);
    let mem = CreateCompatibleDC(Some(dc));
    let old = SelectObject(mem, bmp.into());
    let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
    _ = AlphaBlend(dc, to.left, to.top, to.right - to.left, to.bottom - to.top, mem, 0, 0, w, h, blend);
    SelectObject(mem, old);
    _ = DeleteDC(mem);
    _ = DeleteObject(bmp.into());
}

/// Square app mark from an exe icon group, centered in `r`.
/// `LoadIconWithScaleDown` loads that side from the exe so the frame stays sharp. The icon is destroyed here.
pub(crate) unsafe fn draw_app_icon(dc: HDC, r: RECT, group: usize) {
    let w = r.right - r.left;
    let h = r.bottom - r.top;
    if w < 1 || h < 1 {
        return;
    }
    let side = w.min(h);
    let Ok(module) = GetModuleHandleW(None) else { return };
    let hinst: HINSTANCE = module.into();
    let Ok(icon) = LoadIconWithScaleDown(Some(hinst), PCWSTR(group as _), side, side) else { return };
    let x = (r.left + r.right - side) / 2;
    let y = (r.top + r.bottom - side) / 2;
    _ = DrawIconEx(dc, x, y, icon, side, side, 0, None, DI_NORMAL);
    _ = DestroyIcon(icon);
}

// Repaints the save icon and puts the session name / unsaved state into its tooltip.
pub(crate) unsafe fn refresh_save_button() {
    let (main, tip, file, dirty) = app(|a| (a.main, a.tip, a.s.file.clone(), a.dirty));
    let Ok(b) = GetDlgItem(Some(main), ID_TB_SAVE) else { return };
    _ = InvalidateRect(Some(b), None, false);
    let mut hint = match Path::new(&file).file_stem() {
        None => tr(crate::Key::SaveThisTabCtrlS).into(),
        Some(n) => tf(crate::Key::SaveTabTo, &[("name", &n.to_string_lossy())]),
    };
    if dirty {
        hint += tr(crate::Key::UnsavedLayoutChanges);
    }
    let hint = HSTRING::from(hint);
    let ti = TTTOOLINFOW {
        cbSize: size_of::<TTTOOLINFOW>() as u32,
        uFlags: TTF_IDISHWND,
        hwnd: main,
        uId: b.0 as usize,
        lpszText: PWSTR(hint.as_ptr() as *mut u16),
        ..Default::default()
    };
    SendMessageW(tip, TTM_UPDATETIPTEXTW, None, Some(LPARAM(&ti as *const _ as isize)));
}

/// Active pane every tick. The others every fifth tick (1.5s), which is enough for a
/// column change the user is not looking at. Header drags are stored as they end.
pub(crate) fn poll_this_pane(i: usize, active: usize, phase: u32) -> bool {
    i == active || phase % 5 == 0
}

#[cfg(test)]
mod tests {
    use super::poll_this_pane;

    #[test]
    fn status_poll_reads_the_active_pane_every_tick() {
        assert!(poll_this_pane(1, 1, 1));
        assert!(!poll_this_pane(0, 1, 1));
        assert!(!poll_this_pane(3, 1, 4));
        assert!(poll_this_pane(0, 1, 5));
        assert!(poll_this_pane(3, 1, 10));
        assert!(poll_this_pane(2, 2, 10));
    }
}

// Polled with the status timer: view modes are only observable by asking the views.
pub(crate) unsafe fn check_dirty() {
    let (n, active, phase) = app(|a| {
        a.status_phase = a.status_phase.wrapping_add(1);
        (a.s.panes(), a.s.active, a.status_phase)
    });
    for i in 0..n {
        if poll_this_pane(i, active, phase) {
            save_view_poll(i);
        }
    }
    let changed = app(|a| {
        let (n, cols, tab) = (a.s.panes(), a.s.cols.clone(), a.s.tab);
        if let Some(b) = a.tab_base.get_mut(tab) {
            absorb_cols(&mut b.grid, &cols, n);
        }
        pull_dirty(a)
    });
    if changed {
        refresh_save_button();
    }
}

// Hover highlight for owner-drawn buttons (they have no hot state of their own).
pub(crate) unsafe fn set_hover(h: HWND) {
    let old = app(|a| std::mem::replace(&mut a.hover, h));
    if old == h {
        return;
    }
    for w in [old, h].into_iter().filter(|w| !w.0.is_null()) {
        _ = InvalidateRect(Some(w), None, false);
    }
    if !h.0.is_null() {
        let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
        _ = TrackMouseEvent(&mut t);
    }
}

pub(crate) unsafe fn is_icon_button(h: HWND) -> bool {
    let mut c = [0u16; 16];
    let n = GetClassNameW(h, &mut c) as usize;
    String::from_utf16_lossy(&c[..n]).eq_ignore_ascii_case("Button")
        && GetWindowLongPtrW(h, GWL_STYLE) as i32 & 0xF == BS_OWNERDRAW
}

pub(crate) unsafe fn add_tip(btn: HWND, tip: &str) {
    tip_text(btn, tip, TTM_ADDTOOLW);
}

unsafe fn send_tip(ti: &TTTOOLINFOW, msg: u32, wp: Option<WPARAM>) {
    SendMessageW(app(|a| a.tip), msg, wp, Some(LPARAM(ti as *const _ as isize)));
}

// TTM_ADDTOOLW to add a control's tooltip, TTM_UPDATETIPTEXTW to change its text.
pub(crate) unsafe fn tip_text(btn: HWND, tip: &str, msg: u32) {
    let tip = HSTRING::from(tip);
    let ti = TTTOOLINFOW {
        cbSize: size_of::<TTTOOLINFOW>() as u32,
        uFlags: TTF_IDISHWND | TTF_SUBCLASS,
        hwnd: GetParent(btn).unwrap_or_default(),
        uId: btn.0 as usize,
        lpszText: PWSTR(tip.as_ptr() as *mut u16),
        ..Default::default()
    };
    send_tip(&ti, msg, None);
}

pub(crate) unsafe fn pwstr(p: PWSTR) -> String {
    let s = p.to_string().unwrap_or_default();
    CoTaskMemFree(Some(p.0 as _));
    s
}

pub(crate) unsafe fn name(pidl: *const ITEMIDLIST, kind: SIGDN) -> String {
    SHGetNameFromIDList(pidl, kind).map(|p| pwstr(p)).unwrap_or_default()
}

#[derive(Clone, PartialEq)]
pub(crate) enum Crumb {
    Here,
    Go(String),
    More(Vec<(String, String)>), // omitted middle (or leading) segments
    /// `›`: the folder on its left, and the crumb shown after it (bold in the menu).
    Kids(String, Option<String>),
}

/// The folder icon's square at the front of the address pill. None when the pill is too narrow.
/// The slot depends only on the pill's size, so crumbs and the edit do not shift when an icon arrives.
pub(crate) fn addr_icon(addr: RECT, dpi: i32) -> Option<RECT> {
    let s = |v: i32| v * dpi / 96;
    if addr.right - addr.left < s(90) {
        return None;
    }
    let (left, top) = (addr.left + s(6), addr.top + (addr.bottom - addr.top - s(16)) / 2);
    Some(RECT { left, top, right: left + s(16), bottom: top + s(16) })
}

/// Connecting / unreachable line. The whole address pill: this is not a path, so it does not
/// keep the icon gutter or a breadcrumb segment.
pub(crate) fn net_note_rect(addr: RECT, dpi: i32) -> RECT {
    let pad = 8 * dpi / 96;
    RECT { left: addr.left + pad, right: (addr.right - pad).max(addr.left + pad), ..addr }
}

/// Where crumbs sit in the address pill: the edit's horizontal span, a little inside the pill vertically.
pub(crate) fn crumb_field(addr: RECT, dpi: i32) -> RECT {
    let s = |v: i32| v * dpi / 96;
    let left = addr.left + if addr_icon(addr, dpi).is_some() { s(26) } else { s(8) };
    RECT { left, top: addr.top + s(3), right: (addr.right - s(6)).max(left), bottom: addr.bottom - s(3) }
}

pub(crate) fn addr_rect(h: HWND, dpi: i32) -> RECT {
    let mut rc = RECT::default();
    unsafe { _ = GetClientRect(h, &mut rc) };
    pane_geo_of(h, rc.right, rc.bottom, dpi).addr
}

struct CrumbMetrics {
    items: Vec<(String, String)>,
    w: Vec<i32>,
    sep: i32,
    ell: i32,
    min: i32,
    fs: bool,
    /// Archive-file segment, when this path is inside an archive and that segment is not the leaf.
    pin: Option<usize>,
}

/// Segment widths the breadcrumb row lays out with. Same measure `crumb_layout` paints from.
unsafe fn crumb_metrics(dc: HDC, font: HFONT, dpi: i32, parse: &str, disp: &str) -> CrumbMetrics {
    let s = |v: i32| v * dpi / 96;
    let shown = crate::archive::display_path(parse);
    let mut items = crumbs(&shown);
    let fs = !items.is_empty();
    if items.is_empty() {
        let name = if disp.is_empty() { tr(crate::Key::ThisPc).to_string() } else { disp.to_string() };
        items.push((name, String::new()));
    }
    let old = SelectObject(dc, font.into());
    let width = |t: &str| {
        let w: Vec<u16> = t.encode_utf16().collect();
        let mut sz = SIZE::default();
        _ = GetTextExtentPoint32W(dc, &w, &mut sz);
        sz.cx
    };
    let w: Vec<i32> = items.iter().map(|(n, _)| width(n) + 2 * s(4)).collect();
    let (sep, ell) = (width("›") + 2 * s(2), width("…") + 2 * s(4));
    SelectObject(dc, old);
    let go: Vec<&str> = items.iter().map(|(_, p)| p.as_str()).collect();
    let pin = crate::archive::archive_crumb_index(&go).filter(|p| *p + 1 < items.len());
    CrumbMetrics { items, w, sep, ell, min: s(16), fs, pin }
}

/// Pane `i`'s crumbs in `field`: (rect, label, what a click does).
/// The **leaf** stays at the right (full unless it alone is too wide). Leftover width keeps the
/// drive when possible, folds the middle into `…`, and shows crumbs next to the leaf.
pub(crate) unsafe fn crumb_layout(dc: HDC, font: HFONT, i: usize, field: RECT) -> Vec<(RECT, String, Crumb)> {
    let Some((parse, disp, dpi)) = app(|a| Some((a.s.paths[i].clone(), a.panes[i].as_ref()?.disp.clone(), a.dpi))) else {
        return Vec::new();
    };
    let m = crumb_metrics(dc, font, dpi, &parse, &disp);
    let (sep, ell) = (m.sep, m.ell);
    let avail = field.right - field.left;
    let (items, w) = (m.items, m.w);
    if let Some(pin) = m.pin {
        return paint_archive_crumbs(&items, &w, field, avail, sep, ell, m.min, m.fs, pin);
    }
    let (pre, suf, mid, last, tail) = crumb_fit_tail(&w, avail, sep, ell, m.min, m.fs);
    let mut out = Vec::new();
    let mut x = field.left;
    let mut put = |wd: i32, label: &str, c: Crumb| {
        out.push((RECT { left: x, right: x + wd, ..field }, label.to_string(), c));
        x += wd;
    };
    let kids = |k: usize| Crumb::Kids(items[k].1.clone(), items.get(k + 1).map(|n| n.0.clone()));
    let n = items.len();

    for k in 0..pre {
        put(w[k], &items[k].0, Crumb::Go(items[k].1.clone()));
        put(sep, "›", kids(k));
    }
    if mid {
        put(ell, "…", Crumb::More(items[pre..suf].iter().cloned().collect()));
        if suf < n {
            let anchor = if pre > 0 { pre - 1 } else if suf > 0 { suf - 1 } else { 0 };
            put(sep, "›", kids(anchor.min(n.saturating_sub(1))));
        }
    }
    for k in suf..n {
        let wd = if k + 1 == n { last } else { w[k] };
        let crumb = if k + 1 == n {
            Crumb::Here
        } else {
            Crumb::Go(items[k].1.clone())
        };
        put(wd, &items[k].0, crumb);
        if k + 1 == n {
            if tail {
                put(sep, "›", kids(k));
            }
        } else {
            put(sep, "›", kids(k));
        }
    }
    out.retain_mut(|(r, ..)| {
        (r.left, r.right) = (r.left.max(field.left), r.right.min(field.right));
        r.right > r.left
    });
    out
}

/// Paint a row from [`layout_archive_crumbs`]. A click on a segment still navigates to that
/// segment's path: inside the archive that is the virtual path, which opens the cache folder,
/// and above the archive it is the real folder.
unsafe fn paint_archive_crumbs(
    items: &[(String, String)],
    w: &[i32],
    field: RECT,
    avail: i32,
    sep: i32,
    ell: i32,
    min: i32,
    fs: bool,
    pin: usize,
) -> Vec<(RECT, String, Crumb)> {
    let row = layout_archive_crumbs(w, avail, sep, ell, min, fs, pin);
    let n = items.len();
    let mut out = Vec::new();
    let mut x = field.left;
    let mut put = |wd: i32, label: &str, c: Crumb| {
        out.push((RECT { left: x, right: x + wd, ..field }, label.to_string(), c));
        x += wd;
    };
    let kids = |k: usize| Crumb::Kids(items[k].1.clone(), items.get(k + 1).map(|seg| seg.0.clone()));
    for (i, piece) in row.pieces.iter().enumerate() {
        match piece {
            CrumbPiece::Ellipsis => {
                let next = row.pieces[i + 1..].iter().find_map(|p| match p { CrumbPiece::Seg(k) => Some(*k), _ => None });
                let prev = row.pieces[..i].iter().rev().find_map(|p| match p { CrumbPiece::Seg(k) => Some(*k), _ => None });
                let start = prev.map(|k| k + 1).unwrap_or(0);
                let end = next.unwrap_or(n);
                let hidden = items.get(start..end).unwrap_or(&[]).to_vec();
                put(ell, "…", Crumb::More(hidden));
                if next.is_some() {
                    let anchor = prev.or(next).unwrap_or(0).min(n.saturating_sub(1));
                    put(sep, "›", kids(anchor));
                }
            }
            CrumbPiece::Seg(k) => {
                let wd = if *k + 1 == n { row.leaf } else { w.get(*k).copied().unwrap_or(0) };
                let crumb = if *k + 1 == n { Crumb::Here } else { Crumb::Go(items[*k].1.clone()) };
                put(wd, &items[*k].0, crumb);
                if i + 1 < row.pieces.len() || (*k + 1 == n && row.tail) {
                    put(sep, "›", kids(*k));
                }
            }
        }
    }
    out.retain_mut(|(r, ..)| {
        (r.left, r.right) = (r.left.max(field.left), r.right.min(field.right));
        r.right > r.left
    });
    out
}

/// None when the edit is showing or the point misses the pill. Some(None) is empty space on the pill.
pub(crate) unsafe fn crumb_at(h: HWND, i: usize, x: i32, y: i32) -> Option<Option<(usize, RECT, Crumb)>> {
    if GetDlgItem(Some(h), ID_EDIT).is_ok_and(|e| IsWindowVisible(e).as_bool()) {
        return None;
    }
    let (dpi, font) = app(|a| (a.dpi, a.font));
    let inr = |r: &RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
    let addr = addr_rect(h, dpi);
    if !inr(&addr) {
        return None;
    }
    let dc = GetDC(Some(h));
    let items = crumb_layout(dc, font, i, crumb_field(addr, dpi));
    ReleaseDC(Some(h), dc);
    Some(items.into_iter().enumerate().find(|(_, (r, ..))| inr(r)).map(|(k, (r, _, c))| (k, r, c)))
}

/// The address edit shows only while it is focused or its text is not the folder on display.
/// After a share failure it stays up with the path that failed, so the bar does not go empty.
pub(crate) unsafe fn sync_addr(h: HWND) {
    let Ok(e) = GetDlgItem(Some(h), ID_EDIT) else { return };
    let failed = app(|a| {
        if a.crumb_hot.is_some_and(|(w, _)| w == h) {
            a.crumb_hot = None;
        }
        a.panes.iter().flatten().find(|p| p.hwnd == h).and_then(|p| p.net.as_ref()).filter(|n| n.bad).map(|n| n.path.clone())
    });
    if let Some(path) = failed {
        if let Some(keep) = addr_keep(&path, &text_of(e), GetFocus() == e) {
            _ = SetWindowTextW(e, &HSTRING::from(keep));
        }
        if !IsWindowVisible(e).as_bool() {
            _ = ShowWindow(e, SW_SHOWNA);
        }
        _ = InvalidateRect(Some(h), None, false);
        refresh_addr_tip(h);
        return;
    }
    let disp = app(|a| a.panes.iter().flatten().find(|p| p.hwnd == h).map(|p| p.disp.clone()));
    let show = GetFocus() == e || text_of(e) != disp.unwrap_or_default();
    _ = ShowWindow(e, if show { SW_SHOWNA } else { SW_HIDE });
    _ = InvalidateRect(Some(h), None, false);
    refresh_addr_tip(h);
}

pub(crate) unsafe fn crumb_click(h: HWND, i: usize, x: i32, y: i32) {
    let target = match crumb_at(h, i, x, y) {
        None => return,
        Some(Some((_, _, Crumb::Go(p)))) => Some(p),
        Some(Some((_, r, Crumb::More(list)))) => {
            let Ok(menu) = CreatePopupMenu() else { return };
            for (k, (n, _)) in list.iter().enumerate() {
                _ = AppendMenuW(menu, MF_STRING, k + 1, &HSTRING::from(n.replace('&', "&&")));
            }
            let mut p = POINT { x: r.left, y: r.bottom };
            _ = ClientToScreen(h, &mut p);
            let pick = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_LEFTALIGN | TPM_TOPALIGN, p.x, p.y, None, h, None).0;
            _ = DestroyMenu(menu);
            (pick > 0).then(|| list.get(pick as usize - 1).map(|(_, path)| path.clone())).flatten()
        }
        // The worker lists the folder. The menu opens on WM_KIDS. Focus moves first, so a key
        // pressed meanwhile (which cancels the list) belongs to this pane, and the request
        // records the pane as it is after that.
        Some(Some((_, _, Crumb::Kids(dir, next)))) => {
            kids_cancel();
            focus_view(i);
            let Some((ph, path, dpi)) = app(|a| Some((a.panes[i].as_ref()?.hwnd, a.s.paths[i].clone(), a.dpi))) else { return };
            let id = want_kids(ph, &dir, hidden());
            app(|a| a.kids = Some(KidsAsk { id, hwnd: ph, i, path, gen: gen(), dir, next, at: Instant::now() }));
            if kids_job().net_wait(id) {
                SetTimer(Some(ph), TIMER_KIDS, NET_WAIT_MS, None);
            }
            _ = InvalidateRect(Some(ph), Some(&addr_rect(ph, dpi)), false);
            return;
        }
        Some(_) => {
            _ = focus_ctl(i, ID_EDIT);
            return;
        }
    };
    if target.as_deref().is_some_and(|p| !p.is_empty() && !navigate(i, p)) {
        _ = MessageBeep(MB_ICONWARNING);
    }
    focus_view(i);
}

/// Posted when a subfolder list is ready. wParam is the request id. The names stay in `KIDS`.
pub(crate) const WM_KIDS: u32 = WM_APP + 49;

/// A `›` click waiting for its list. Checked again before the menu opens.
pub(crate) struct KidsAsk {
    pub(crate) id: usize,
    pub(crate) hwnd: HWND,
    pub(crate) i: usize,
    pub(crate) path: String, // the pane's folder when the click happened
    pub(crate) gen: usize,
    pub(crate) dir: String, // folder being listed
    pub(crate) next: Option<String>,
    pub(crate) at: Instant, // when the click was accepted; a share list is given up after NET_WAIT_MS
}

impl KidsAsk {
    /// A `WM_KIDS` from an older request, or another pane, leaves this one alone.
    pub(crate) fn owns(&self, id: usize, h: HWND) -> bool {
        self.id == id && self.hwnd == h
    }
}

pub(crate) type KidsList = std::result::Result<(Vec<String>, bool), ()>; // (names, cut short), Err = unreadable

/// One worker, newest request only. `id` moves on every ask or cancel. A result is kept
/// only for the current id, and handed out only to that id.
/// A UNC or mapped drive is not read here. `read_dir` on a dead share would block this
/// thread, and the next local `›` would wait behind it. Those lists run beside the worker
/// and are given up after `NET_WAIT_MS`.
pub(crate) struct KidsJob {
    pub(crate) id: usize,
    pub(crate) hwnd: isize,
    pub(crate) dir: String,
    pub(crate) hidden: bool,
    pub(crate) net: bool,
    pub(crate) result: Option<(usize, KidsList)>,
}

impl KidsJob {
    pub(crate) fn ask(&mut self, hwnd: isize, dir: &str, hidden: bool, net: bool) -> usize {
        (self.id, self.hwnd, self.dir, self.hidden, self.net, self.result) = (self.id + 1, hwnd, dir.to_string(), hidden, net, None);
        self.id
    }

    pub(crate) fn publish(&mut self, id: usize, r: KidsList) -> bool {
        if self.id != id {
            return false;
        }
        self.result = Some((id, r));
        true
    }

    pub(crate) fn take(&mut self, id: usize) -> Option<KidsList> {
        self.result.take_if(|(k, _)| *k == id).map(|(_, r)| r)
    }

    /// This id is still the share list the worker handed off, and nothing has arrived.
    pub(crate) fn net_wait(&self, id: usize) -> bool {
        self.id == id && self.net && self.result.is_none()
    }

    /// The wait is over. A result that already arrived is left for `take`. Later reads are dropped.
    pub(crate) fn fail(&mut self, id: usize) -> bool {
        if self.id != id || self.result.is_some() {
            return false;
        }
        self.id += 1;
        self.dir.clear();
        self.net = false;
        self.result = Some((id, Err(())));
        true
    }

    pub(crate) fn cancel(&mut self) {
        (self.id, self.result) = (self.id + 1, None);
        self.dir.clear();
        self.net = false;
    }
}

pub(crate) static KIDS: Mutex<KidsJob> = Mutex::new(KidsJob { id: 0, hwnd: 0, dir: String::new(), hidden: false, net: false, result: None });
pub(crate) static KIDS_WAKE: Condvar = Condvar::new();
pub(crate) const KIDS_MAX: usize = 500;
const KIDS_NET_CAP: usize = 2;
static KIDS_NET: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn kids_job() -> std::sync::MutexGuard<'static, KidsJob> {
    KIDS.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn want_kids(h: HWND, dir: &str, hidden: bool) -> usize {
    let net = unsafe { share_path(dir) };
    let id = kids_job().ask(h.0 as isize, dir, hidden, net);
    static WORKER: Once = Once::new();
    WORKER.call_once(|| _ = std::thread::Builder::new().name("maguro-kids".into()).spawn(kids_worker));
    KIDS_WAKE.notify_one();
    id
}

fn read_kids(dir: &str, hidden: bool) -> KidsList {
    use std::os::windows::fs::MetadataExt;
    std::fs::read_dir(dir)
        .map(|rd| {
            let named = rd.flatten().filter_map(|e| Some((e.file_name().to_string_lossy().into_owned(), e.metadata().ok()?.file_attributes())));
            kid_names(named, hidden)
        })
        .map_err(|_| ())
}

/// A share list does not occupy the worker. At most `KIDS_NET_CAP` of them run at once;
/// past that the click fails immediately instead of queueing behind a dead share.
fn spawn_kids_net(id: usize, hwnd: isize, dir: String, hidden: bool) -> bool {
    if KIDS_NET.fetch_add(1, Ordering::Relaxed) >= KIDS_NET_CAP {
        KIDS_NET.fetch_sub(1, Ordering::Relaxed);
        return false;
    }
    let spawned = std::thread::Builder::new().name("maguro-kids-net".into()).spawn(move || {
        let current = kids_job().id == id;
        let r = if current { read_kids(&dir, hidden) } else { Err(()) };
        if current && kids_job().publish(id, r) {
            unsafe { _ = PostMessageW(Some(HWND(hwnd as _)), WM_KIDS, WPARAM(id), LPARAM(0)) };
        }
        KIDS_NET.fetch_sub(1, Ordering::Relaxed);
    });
    if spawned.is_err() {
        KIDS_NET.fetch_sub(1, Ordering::Relaxed);
        return false;
    }
    true
}

/// Lives until the process ends. The lock is never held across the directory read.
pub(crate) fn kids_worker() {
    let mut seen = 0usize;
    loop {
        let (id, hwnd, dir, hidden, net) = {
            let mut j = kids_job();
            while j.id == seen || j.dir.is_empty() {
                j = KIDS_WAKE.wait(j).unwrap_or_else(|e| e.into_inner());
            }
            (j.id, j.hwnd, j.dir.clone(), j.hidden, j.net)
        };
        seen = id;
        if net {
            if !spawn_kids_net(id, hwnd, dir, hidden) && kids_job().publish(id, Err(())) {
                unsafe { _ = PostMessageW(Some(HWND(hwnd as _)), WM_KIDS, WPARAM(id), LPARAM(0)) };
            }
            continue;
        }
        let r = read_kids(&dir, hidden);
        if kids_job().publish(id, r) {
            unsafe { _ = PostMessageW(Some(HWND(hwnd as _)), WM_KIDS, WPARAM(id), LPARAM(0)) };
        }
    }
}

/// The share list did not come back. A newer click, or a result already in, is left alone.
pub(crate) unsafe fn kids_timeout(h: HWND) {
    _ = KillTimer(Some(h), TIMER_KIDS);
    let Some((id, at)) = app(|a| a.kids.as_ref().filter(|k| k.hwnd == h).map(|k| (k.id, k.at))) else { return };
    if !kids_job().net_wait(id) {
        return;
    }
    let age = at.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
    if age < NET_WAIT_MS {
        SetTimer(Some(h), TIMER_KIDS, (NET_WAIT_MS - age).max(1), None);
        return;
    }
    if kids_job().fail(id) {
        kids_show(h, id);
    }
}

/// Subfolders from `(name, attributes)`. Hidden ones only when the shell shows them.
/// Hidden and system together are never listed, the same as Explorer. Order is Explorer's
/// (`2` before `10`). At most `KIDS_MAX`. Returns `(names, cut short)`.
pub(crate) fn kid_names(all: impl Iterator<Item = (String, u32)>, show_hidden: bool) -> (Vec<String>, bool) {
    use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_SYSTEM};
    let (dir, hid, hs) = (FILE_ATTRIBUTE_DIRECTORY.0, FILE_ATTRIBUTE_HIDDEN.0, FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0);
    let mut v: Vec<HSTRING> = all
        .filter(|&(_, a)| a & dir != 0 && a & hs != hs && (show_hidden || a & hid == 0))
        .map(|(n, _)| HSTRING::from(n))
        .collect();
    v.sort_by(|a, b| unsafe { StrCmpLogicalW(a, b) }.cmp(&0));
    let cut = v.len() > KIDS_MAX;
    (v.iter().take(KIDS_MAX).map(|n| n.to_string_lossy()).collect(), cut)
}

/// Where the `›` of `dir` sits in a fresh layout. None once that chevron has folded away.
pub(crate) fn kids_anchor(items: &[(RECT, String, Crumb)], dir: &str) -> Option<RECT> {
    items.iter().find(|(_, _, c)| matches!(c, Crumb::Kids(d, _) if d == dir)).map(|(r, ..)| *r)
}

/// A click, a key, a resize, or a DPI change drops a waiting `›` list.
pub(crate) unsafe fn kids_cancel() {
    let Some((h, dpi)) = app(|a| a.kids.take().map(|k| (k.hwnd, a.dpi))) else { return };
    _ = KillTimer(Some(h), TIMER_KIDS);
    kids_job().cancel();
    _ = InvalidateRect(Some(h), Some(&addr_rect(h, dpi)), false);
}

/// `WM_KIDS`: the list is in. Shown only while it is still this request, the pane still shows
/// the same folder, nothing is being resized, Maguro is in front, and the `›` is still laid out
/// where it is now.
pub(crate) unsafe fn kids_show(h: HWND, id: usize) {
    _ = KillTimer(Some(h), TIMER_KIDS);
    if !app(|a| a.kids.as_ref().is_some_and(|k| k.owns(id, h))) {
        return;
    }
    let Some(list) = kids_job().take(id) else { return };
    let Some(k) = app(|a| a.kids.take()) else { return };
    let (dpi, font, main) = app(|a| (a.dpi, a.font, a.main));
    let addr = addr_rect(h, dpi);
    _ = InvalidateRect(Some(h), Some(&addr), false);
    let same = app(|a| a.panes[k.i].as_ref().is_some_and(|p| p.hwnd == h) && a.s.paths[k.i] == k.path && !a.sizing);
    if !same || gen() != k.gen || GetForegroundWindow() != main || GetDlgItem(Some(h), ID_EDIT).is_ok_and(|e| IsWindowVisible(e).as_bool()) {
        return;
    }
    let dc = GetDC(Some(h));
    let items = crumb_layout(dc, font, k.i, crumb_field(addr, dpi));
    ReleaseDC(Some(h), dc);
    let Some(r) = kids_anchor(&items, &k.dir) else { return };
    let Ok(menu) = CreatePopupMenu() else { return };
    let gray = |t: &str| _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, &HSTRING::from(t));
    let names = match &list {
        Ok((names, cut)) => {
            for (n, name) in names.iter().enumerate() {
                _ = AppendMenuW(menu, MF_STRING, n + 1, &HSTRING::from(name.replace('&', "&&")));
                if k.next.as_ref().is_some_and(|x| x.eq_ignore_ascii_case(name)) {
                    _ = SetMenuDefaultItem(menu, n as u32 + 1, 0); // the folder this pane is in: bold
                }
            }
            if *cut {
                gray("…");
            } else if names.is_empty() {
                gray(tr(crate::Key::NoSubfolders));
            }
            names.as_slice()
        }
        Err(()) => {
            gray(tr(crate::Key::CanTOpenThisFolder));
            &[]
        }
    };
    let mut p = POINT { x: r.left, y: r.bottom };
    _ = ClientToScreen(h, &mut p);
    let pick = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_LEFTALIGN | TPM_TOPALIGN, p.x, p.y, None, h, None).0;
    _ = DestroyMenu(menu);
    if let Some(name) = names.get((pick as usize).wrapping_sub(1)) {
        if !navigate(k.i, &format!("{}\\{name}", k.dir.trim_end_matches('\\'))) {
            _ = MessageBeep(MB_ICONWARNING);
        }
    }
    focus_view(k.i);
}

/// Tracking tooltip for one pane's address. Same id space as the tab tips (lock 7, paths 8).
const ADDR_TIP_ID: usize = 9;
/// Pane-number badge. 10/11 are favourites, 13 is find, 14/15 are pane tabs.
const PANE_NUM_TIP: usize = 12;
const EM_GETRECT: u32 = 0xB2;

unsafe fn cursor_on_addr(h: HWND) -> bool {
    let mut pt = POINT::default();
    if GetCursorPos(&mut pt).is_err() {
        return false;
    }
    _ = ScreenToClient(h, &mut pt);
    let dpi = app(|a| a.dpi);
    let r = addr_rect(h, dpi);
    pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom
}

unsafe fn text_px(dc: HDC, font: HFONT, text: &str) -> i32 {
    if text.is_empty() {
        return 0;
    }
    let old = SelectObject(dc, font.into());
    let w: Vec<u16> = text.encode_utf16().collect();
    let mut sz = SIZE::default();
    _ = GetTextExtentPoint32W(dc, &w, &mut sz);
    SelectObject(dc, old);
    sz.cx
}

/// The edit is showing this pane's place, not a path the user is still typing.
fn edit_shows_place(shown: &str, parse: &str, disp: &str, failed: Option<&str>) -> bool {
    if shown.is_empty() {
        return false;
    }
    shown == parse || (!disp.is_empty() && shown == disp) || failed.is_some_and(|p| !p.is_empty() && shown == p)
}

/// Full address tooltip, or None when the bar already shows the whole path.
/// Connecting is a status line, not a path. The edit, while it is up, is the path display.
unsafe fn addr_tip_body(h: HWND) -> Option<String> {
    let i = pane_of(h)?;
    let (parse, disp, failed, connecting) = app(|a| {
        let p = a.panes.get(i)?.as_ref()?;
        if p.hwnd != h {
            return None;
        }
        let failed = p.net.as_ref().filter(|n| n.bad).map(|n| n.path.clone());
        let connecting = p.net.as_ref().is_some_and(|n| !n.bad);
        Some((crate::archive::display_path(&a.s.paths.get(i).cloned().unwrap_or_default()), p.disp.clone(), failed, connecting))
    })?;
    if connecting {
        return None;
    }
    let tip = match failed.as_deref() {
        Some(path) => addr_tip_text(path, ""),
        None => addr_tip_text(&parse, &disp),
    };
    if tip.is_empty() {
        return None;
    }
    let (dpi, font) = app(|a| (a.dpi, a.font));
    let edit = GetDlgItem(Some(h), ID_EDIT).unwrap_or_default();
    if !edit.0.is_null() && IsWindowVisible(edit).as_bool() {
        let shown = text_of(edit);
        if !edit_shows_place(&shown, &parse, &disp, failed.as_deref()) {
            return None;
        }
        let dc = GetDC(Some(edit));
        let face = HFONT(SendMessageW(edit, WM_GETFONT, None, None).0 as _);
        let px = text_px(dc, if face.0.is_null() { font } else { face }, &shown);
        _ = ReleaseDC(Some(edit), dc);
        let mut box_r = RECT::default();
        SendMessageW(edit, EM_GETRECT, None, Some(LPARAM(&mut box_r as *mut RECT as isize)));
        return addr_line_truncated(px, box_r.right - box_r.left).then_some(tip);
    }
    let field = crumb_field(addr_rect(h, dpi), dpi);
    let dc = GetDC(Some(h));
    let m = crumb_metrics(dc, font, dpi, &parse, &disp);
    _ = ReleaseDC(Some(h), dc);
    addr_path_truncated_pin(&m.w, field.right - field.left, m.sep, m.ell, m.min, m.fs, m.pin).then_some(tip)
}

/// A visible address tip hides when the pointer is no longer on that pane's address pill.
pub(crate) fn addr_tip_hides(shown: bool, on_addr: bool) -> bool {
    shown && !on_addr
}

/// Hide the pane-number tooltip. The tool stays installed. No messages when it is not the live tip.
pub(crate) unsafe fn hide_num_tip() {
    let (main, added) = app(|a| (a.main, a.num_tip));
    if main.0.is_null() {
        return;
    }
    let (now, _) = crate::ui::tip_leave(main, PANE_NUM_TIP, added);
    app(|a| a.num_tip = now);
}

/// `over` is the pointer on pane `h`'s number badge. A drag hides it. The text does not
/// include the pane number, so the same badge sends nothing on later moves.
pub(crate) unsafe fn num_tip_at(h: HWND, over: bool) {
    if !over {
        hide_num_tip();
        return;
    }
    let (tip, main, dpi, zoomed) = app(|a| (a.tip, a.main, a.dpi, a.zoom.is_some()));
    if tip.0.is_null() || main.0.is_null() || h.0.is_null() {
        return;
    }
    let text = tr(if zoomed { Key::PaneNumTipZoomed } else { Key::PaneNumTip });
    let mut rc = RECT::default();
    _ = GetClientRect(h, &mut rc);
    let item = crate::ui::tip_screen_rect(h, pane_geo_of(h, rc.right, rc.bottom, dpi).num);
    let key = 0xB100_0000_0000_0000u64 ^ (h.0 as usize as u64);
    let added = app(|a| a.num_tip);
    let (now, _) = crate::ui::tip_enter(main, PANE_NUM_TIP, key, text, item, crate::ui::TipSide::Below, added);
    app(|a| a.num_tip = now);
    let mut t = TRACKMOUSEEVENT {
        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: h,
        dwHoverTime: 0,
    };
    _ = TrackMouseEvent(&mut t);
}

/// Hide the address tooltip. The tool stays installed for the next hover.
/// Hiding sends `TTM_POP` as well as deactivating — same as #175 / #189.
pub(crate) unsafe fn hide_addr_tip() {
    let (main, added, shown) = app(|a| {
        let shown = std::mem::replace(&mut a.addr_tip_shown, false);
        a.addr_tip_pane = HWND::default();
        (a.main, a.addr_tip, shown)
    });
    if !shown && !added {
        return;
    }
    if shown {
        let (now, _) = crate::ui::tip_leave(main, ADDR_TIP_ID, added);
        app(|a| a.addr_tip = now);
    }
}

/// `over` is the pointer on pane `h`'s address pill. A drag hides it. The text is the full
/// path, and only while that path does not fit. Anchored just below the address rect + 4px.
pub(crate) unsafe fn addr_tip_at(h: HWND, over: bool) {
    let (tip, main) = app(|a| (a.tip, a.main));
    if tip.0.is_null() || main.0.is_null() || h.0.is_null() {
        return;
    }
    // Text selection / drag in the address edit: never measure or re-track the tip.
    if GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0 || GetAsyncKeyState(VK_RBUTTON.0 as i32) < 0 {
        return;
    }
    let over = over && app(|a| a.pane_drag.is_none() && a.pane_press.is_none());
    let text = if over { addr_tip_body(h) } else { None };
    let Some(text) = text else {
        let (pane, shown) = app(|a| (a.addr_tip_pane, a.addr_tip_shown));
        if shown || pane == h || (over && !pane.0.is_null()) {
            hide_addr_tip();
        }
        return;
    };
    let dpi = app(|a| a.dpi);
    let item = crate::ui::tip_screen_rect(h, addr_rect(h, dpi));
    let key = 0x9000_0000_0000_0000u64 ^ (h.0 as usize as u64);
    let added = app(|a| a.addr_tip);
    let (now, shown) = crate::ui::tip_enter(
        main,
        ADDR_TIP_ID,
        key,
        &text,
        item,
        crate::ui::TipSide::Below,
        added,
    );
    app(|a| {
        a.addr_tip = now;
        a.addr_tip_pane = h;
        a.addr_tip_shown = shown;
    });
    // The folder list is a child; leaving the address into it may not deliver WM_MOUSELEAVE.
    let mut t = TRACKMOUSEEVENT {
        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: h,
        dwHoverTime: 0,
    };
    _ = TrackMouseEvent(&mut t);
}

/// Navigation and resize: keep the tip in step with the path now on screen.
pub(crate) unsafe fn refresh_addr_tip(h: HWND) {
    if h.0.is_null() || !IsWindow(Some(h)).as_bool() {
        if app(|a| a.addr_tip_pane == h || a.addr_tip_shown) {
            hide_addr_tip();
        }
        return;
    }
    addr_tip_at(h, cursor_on_addr(h));
}

/// Mouse moved over `hwnd`. The address tip hides once the pointer is off that pane's
/// address pill, including when it lands on the tip window or the folder list (#175 pattern).
pub(crate) unsafe fn hide_addr_tip_if_pointer_left(hwnd: HWND) {
    let (shown, tip, pane) = app(|a| (a.addr_tip_shown, a.tip, a.addr_tip_pane));
    if !shown {
        return;
    }
    let on_addr = !pane.0.is_null() && hwnd != tip && cursor_on_addr(pane);
    if addr_tip_hides(shown, on_addr) {
        hide_addr_tip();
    }
}

pub(crate) unsafe fn crumb_hover(h: HWND, at: Option<usize>) {
    let (changed, became) = app(|a| {
        let next = at.map(|k| (h, k));
        let old = a.crumb_hot;
        if old == next {
            return (false, false);
        }
        a.crumb_hot = next;
        (true, next.is_some() && old.is_none_or(|(w, _)| w != h))
    });
    if !changed {
        return;
    }
    let dpi = app(|a| a.dpi);
    _ = InvalidateRect(Some(h), Some(&addr_rect(h, dpi)), false);
    if became {
        let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
        _ = TrackMouseEvent(&mut t);
    }
}

// One white plate per pane: a single accent border when active, flat fields in the top bar.
pub(crate) unsafe fn paint_pane(h: HWND) {
    let (active, i, dpi, icon_font, small_font, font, accent, hot, tint, folder, waiting, link, num_hot) = app(|a| {
        let i = a.panes.iter().position(|p| p.as_ref().is_some_and(|p| p.hwnd == h));
        // a drop target-to-be looks active too
        let active = a.panes[a.s.active].as_ref().is_some_and(|p| p.hwnd == h) || a.drop_hover == h;
        let hot = a.crumb_hot.filter(|(w, _)| *w == h).map(|(_, k)| k);
        let tint = i.and_then(|i| tint_color(a.s.tints.get(i).copied().unwrap_or(0)));
        let link = i.and_then(|i| a.panes[i].as_ref()).and_then(|p| p.net.clone());
        // While a share is unresolved the previous folder's icon stays out of the pill.
        let folder = if link.is_some() { -1 } else { i.and_then(|i| a.panes[i].as_ref()).map_or(-1, |p| p.icon) };
        let waiting = a.kids.as_ref().filter(|k| k.hwnd == h).map(|k| k.dir.clone());
        let num_hot = a.num_hot == Some(h);
        (active, i, a.dpi, a.icon_font, a.small_font, a.font, a.s.accent_now(), hot, tint, folder, waiting, link, num_hot)
    });
    let ilist = match app(|a| a.ilist.clone()) {
        None if folder >= 0 => {
            let l = SHGetImageList::<IImageList>(SHIL_SMALL as i32).ok();
            app(|a| a.ilist = l.clone());
            l
        }
        l => l,
    };
    let filtered = i.is_some_and(|i| FILTERS.lock().is_ok_and(|f| !f[i].is_empty()));
    let chrome = header_chrome(h);
    let (head, ink) = (chrome.head, chrome.ink);
    let focus = GetFocus();
    let focused = |id: i32| GetDlgItem(Some(h), id).is_ok_and(|e| e == focus);
    let (addr_on, filt_on) = (focused(ID_EDIT), focused(ID_FILTER));
    let crumbs_on = GetDlgItem(Some(h), ID_EDIT).is_ok_and(|e| !IsWindowVisible(e).as_bool());
    let file_hot = i.and_then(|pane| crate::pane_file_hot(pane, h));
    buffered(h, |dc, rc| {
        let s = |v: i32| v * dpi / 96;
        let pg = pane_geo_of(h, rc.right, rc.bottom, dpi);
        fill(dc, rc, pal().card);
        // Header and border. A colour label fills both, the same areas the accent uses on an active pane.
        fill(dc, RECT { bottom: pg.view.top, ..rc }, head);
        let edge = app(|a| a.s.edge);
        if active && edge {
            frame(dc, rc, s(2), chrome.border);
        } else {
            frame(dc, rc, 1, chrome.border);
            fill(dc, RECT { left: pg.view.left, top: pg.view.top - 1, right: pg.view.right, bottom: pg.view.top }, pal().line);
        }
        if let Some(i) = i.filter(|_| pg.num.right > pg.num.left) {
            // Digit ink stays the header ink on a tint or the active bar, and sub otherwise.
            // The pill is a light wash of that ink so it still reads on a coloured header.
            let num_ink = if tint.is_some() || active { ink } else { pal().sub };
            let (fill_c, edge_c) = pane_num_face(head, num_ink, num_hot);
            aa_rfill(dc, pg.num, pane_num_radius(pg.num), fill_c, Some(edge_c), head);
            paint_pane_num_digit(dc, pg.num, &(i + 1).to_string(), small_font, num_ink);
        }
        for (p, on) in [(pg.addr, addr_on), (pg.filt, filt_on)] {
            fill(dc, p, pal().pill);
            if on {
                frame(dc, p, 1, if active { ink } else { accent });
            }
        }
        if link.is_none() {
            if let (Some(il), Some(r), true) = (&ilist, addr_icon(pg.addr, dpi), folder >= 0) {
                if let Ok(icon) = il.GetIcon(folder, ILD_NORMAL.0) {
                    _ = DrawIconEx(dc, r.left, r.top, icon, r.right - r.left, r.bottom - r.top, 0, None, DI_NORMAL);
                    _ = DestroyIcon(icon);
                }
            }
        }
        // Connecting replaces the crumbs. A failure keeps the path in the edit, so it is not painted here.
        if link.as_ref().is_some_and(|n| !n.bad) && crumbs_on {
            text(dc, net_note_rect(pg.addr, dpi), net_bar_text(false), font, pal().text, DT_LEFT);
        } else if let Some(i) = i.filter(|_| crumbs_on) {
            for (k, (r, label, c)) in crumb_layout(dc, font, i, crumb_field(pg.addr, dpi)).into_iter().enumerate() {
                let wait = matches!(&c, Crumb::Kids(d, _) if waiting.as_ref() == Some(d));
                if wait {
                    fill(dc, r, blend(pal().pill, accent, 0.25));
                } else if hot == Some(k) {
                    fill(dc, r, blend(pal().pill, pal().text, 0.08));
                }
                if matches!(c, Crumb::Kids(..)) {
                    if wait {
                        // `…` is a little wider than the `›` slot, so it reaches into the neighbours' padding.
                        paint_crumb(dc, r, pg.addr, "…", font, pal().sub, DT_CENTER | DT_NOCLIP);
                    } else {
                        paint_crumb(dc, r, pg.addr, &label, font, pal().sub, DT_CENTER);
                    }
                    continue;
                }
                if matches!(c, Crumb::More(_)) {
                    paint_crumb(dc, r, pg.addr, &label, font, pal().sub, DT_CENTER);
                    continue;
                }
                let ink = if c == Crumb::Here { pal().text } else { pal().sub };
                let label_r = RECT { left: r.left + s(4), right: r.right - s(4), ..r };
                // Each segment is centered on the pill from its own script ink.
                paint_crumb(dc, label_r, pg.addr, &label, font, ink, DT_LEFT | DT_END_ELLIPSIS);
            }
        }
        if pg.tabs.bottom > pg.tabs.top {
            if let Some(i) = i {
                let (list, locks, names, cur) = app(|a| {
                    let list = a.s.pane_tab_list(i);
                    let locks = a.s.pane_tab_locks(i);
                    let names = a.s.pane_tab_names(i);
                    let cur = if list.len() > 1 { a.s.pane_cur.get(i).copied().unwrap_or(0).min(list.len() - 1) } else { 0 };
                    (list, locks, names, cur)
                });
                paint_pane_tabs(dc, &pg, &list, &locks, &names, cur, dpi, font, icon_font, accent, file_hot);
            }
        }
        if pg.filt.right - pg.filt.left < s(24) {
            // Too narrow for the icon slot. Drawing it anyway would cover the pane number.
        } else if filtered {
            // filter applied: accent chip left of the edit (which starts at filt.left + s(24))
            let chip =
                RECT { left: pg.filt.left + s(3), top: pg.filt.top + s(3), right: pg.filt.left + s(21), bottom: pg.filt.bottom - s(3) };
            fill(dc, chip, accent);
            text(dc, chip, ICON_FILTER, icon_font, on_color(accent), DT_CENTER);
        } else {
            let icon = RECT { left: pg.filt.left + s(4), right: pg.filt.left + s(22), ..pg.filt };
            text(dc, icon, ICON_SEARCH, icon_font, pal().sub, DT_CENTER);
        }
    });
}

#[cfg(test)]
mod kids_tests {
    use super::*;
    use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_SYSTEM};

    #[test]
    fn kid_name_rules() {
        let (d, h, sy) = (FILE_ATTRIBUTE_DIRECTORY.0, FILE_ATTRIBUTE_HIDDEN.0, FILE_ATTRIBUTE_SYSTEM.0);
        let all = || [("10", d), ("2", d), ("file.txt", FILE_ATTRIBUTE_ARCHIVE.0), ("Secret", d | h), ("Config.Msi", d | h | sy), ("a", d | sy)];
        let names = |show| kid_names(all().into_iter().map(|(n, a)| (n.to_string(), a)), show);
        assert_eq!(names(false), (vec!["2".to_string(), "10".into(), "a".into()], false));
        assert_eq!(names(true), (vec!["2".to_string(), "10".into(), "a".into(), "Secret".into()], false));
        let (v, cut) = kid_names((0..501).map(|k| (format!("f{k}"), d)), false);
        assert_eq!((v.len(), cut, v[0].as_str(), v[499].as_str()), (500, true, "f0", "f499"));
        assert!(!kid_names((0..500).map(|k| (format!("f{k}"), d)), false).1);
    }

    #[test]
    fn kids_late_results_dropped() {
        let mut j = KidsJob { id: 0, hwnd: 0, dir: String::new(), hidden: false, net: false, result: None };
        let a = j.ask(1, r"C:\Users", false, false);
        assert!(j.publish(a, Ok((vec!["A".into()], false))));
        let b = j.ask(1, r"C:\", false, false);
        assert!(!j.publish(a, Ok((vec!["A".into()], false))));
        assert!(j.take(a).is_none() && j.take(b).is_none());
        assert!(j.publish(b, Err(())));
        assert!(j.take(b).is_some() && j.take(b).is_none());
        let w = HWND(1 as _);
        let ask = KidsAsk { id: b, hwnd: w, i: 0, path: r"C:\Users\Public".into(), gen: 0, dir: r"C:\".into(), next: None, at: Instant::now() };
        assert!(!ask.owns(a, w) && ask.owns(b, w) && !ask.owns(b, HWND(2 as _)));
        j.cancel();
        assert!(!j.publish(b, Err(())) && j.dir.is_empty());
        let net = j.ask(1, r"\\dead\share", false, true);
        assert!(j.net_wait(net) && j.fail(net) && !j.net_wait(net));
        assert!(!j.publish(net, Ok((vec!["A".into()], false))));
        assert!(matches!(j.take(net), Some(Err(()))));
        let kept = j.ask(1, r"C:\", false, false);
        assert!(j.publish(kept, Ok((vec!["A".into()], false))));
        assert!(!j.fail(kept));
        assert!(matches!(j.take(kept), Some(Ok(_))));
    }

    #[test]
    fn address_tip_hides_once_the_pointer_leaves_the_pill() {
        assert!(addr_tip_hides(true, false));
        assert!(!addr_tip_hides(true, true));
        assert!(!addr_tip_hides(false, false));
        assert!(!addr_tip_hides(false, true));
    }

    #[test]
    fn kids_anchor_follows_layout() {
        let r = |l| RECT { left: l, top: 0, right: l + 10, bottom: 20 };
        let kids = |d: &str| Crumb::Kids(d.into(), None);
        let wide = vec![(r(0), "C:".into(), Crumb::Go(r"C:\".into())), (r(10), "›".into(), kids(r"C:\")), (r(20), "Users".into(), Crumb::Here)];
        assert_eq!(kids_anchor(&wide, r"C:\"), Some(r(10)));
        let folded = vec![(r(0), "…".into(), Crumb::More(Vec::new())), (r(30), "›".into(), kids(r"C:\Users")), (r(40), "Users".into(), Crumb::Here)];
        assert_eq!(kids_anchor(&folded, r"C:\"), None);
    }
}

#[cfg(test)]
mod ink_tests {
    use super::{chip_ink_top, crumb_ink_draw_top, ink_kind, ink_line_top, latin_body_from_metrics, visible_ink_top, InkKind, InkSpan};
    use crate::LineMetrics;

    fn span(from: i32, to: i32) -> InkSpan {
        InkSpan { from, to }
    }

    #[test]
    fn crumb_ink_centers_on_the_address_pill() {
        // 22px pill. Caps 5..14 (height 9) land at y=1, so the ink sits on 6..15.
        // An odd leftover pixel stays below the ink.
        let caps = span(5, 14);
        let top = crumb_ink_draw_top(0, 22, caps);
        assert_eq!(top, 1);
        assert_eq!((top + caps.from, 22 - (top + caps.to)), (6, 7));
        // Taller CJK ink 3..15 (height 12) uses its own box, still on the pill center.
        let kana = span(3, 15);
        let kana_top = crumb_ink_draw_top(0, 22, kana);
        assert_eq!(kana_top, 2);
        assert_eq!((kana_top + kana.from, 22 - (kana_top + kana.to)), (5, 5));
        // `›` sits lower in the em (8..14). Centering that box lifts the mark.
        let chevron = span(8, 14);
        let chev_top = crumb_ink_draw_top(0, 22, chevron);
        assert_eq!((chev_top + chevron.from, 22 - (chev_top + chevron.to)), (8, 8));
        assert_eq!(crumb_ink_draw_top(10, 22, span(0, 0)), 10);
        // Malgun's large internal leading is not an input: the measured body is.
        let malgun = latin_body_from_metrics(m(10, 3, 4));
        assert_eq!(malgun, span(4, 10));
        let segoe = latin_body_from_metrics(m(11, 2, 2));
        assert_eq!(segoe, span(2, 11));
        assert_ne!(crumb_ink_draw_top(0, 22, malgun), ink_line_top(3, 16, m(10, 3, 4), InkKind::Latin));
    }

    fn m(ascent: i32, descent: i32, internal_leading: i32) -> LineMetrics {
        LineMetrics { ascent, descent, internal_leading }
    }

    /// 96 DPI text metrics from the chip/tab investigation.
    fn malgun11() -> LineMetrics {
        m(10, 3, 2)
    }
    fn yu11() -> LineMetrics {
        m(11, 2, 2)
    }
    fn segoe11() -> LineMetrics {
        m(11, 2, 2)
    }
    fn face12() -> LineMetrics {
        m(12, 3, 3)
    }

    #[test]
    fn folder_chip_text_drops_by_the_face_metrics() {
        // Visible em square, not the Latin lift. A taller leading (Yu vs Malgun) drops further.
        let drop = |metrics: LineMetrics, cell: i32| {
            chip_ink_top(0, cell, metrics) - ink_line_top(0, cell, metrics, InkKind::Latin)
        };
        assert!(drop(malgun11(), 22) > 0);
        assert!(drop(yu11(), 22) > 0);
        assert!(drop(segoe11(), 22) > 0);
        assert_ne!(drop(malgun11(), 22), drop(face12(), 24));
        let face = malgun11();
        let top = chip_ink_top(0, 22, face);
        let ink_top = top + face.internal_leading;
        let ink_h = face.ascent - face.internal_leading;
        let above = ink_top;
        let below = 22 - (ink_top + ink_h);
        assert!((above - below).abs() <= 1, "above {above} below {below}");
    }

    #[test]
    fn latin_caps_are_centered_in_an_18px_key_chip() {
        let face = face12();
        let top = visible_ink_top(0, 18, face, InkKind::Latin);
        let cap_top = top + face.internal_leading;
        let cap_h = face.ascent - face.internal_leading;
        let above = cap_top;
        let below = 18 - (cap_top + cap_h);
        assert!((above - below).abs() <= 1, "above {above} below {below}");
    }

    #[test]
    fn script_picks_the_glyph_box() {
        assert_eq!(ink_kind("2026 보고서"), InkKind::Cjk);
        assert_eq!(ink_kind("보고서"), InkKind::Cjk);
        assert_eq!(ink_kind("レポート"), InkKind::Cjk);
        assert_eq!(ink_kind("報告"), InkKind::Cjk);
        assert_eq!(ink_kind("File 파일"), InkKind::Cjk);
        assert_eq!(ink_kind("Reports"), InkKind::Latin);
        assert_eq!(ink_kind("Maguro"), InkKind::Latin);
        assert_eq!(ink_kind("2026"), InkKind::Latin);
        assert_eq!(ink_kind("…"), InkKind::Em);
        assert_eq!(ink_kind("+"), InkKind::Em);
        assert_eq!(ink_kind("×"), InkKind::Em);
        assert_eq!(ink_kind("\u{E73E}"), InkKind::Em);
        assert_eq!(ink_kind(""), InkKind::Em);
    }

    /// Gaps above and below a tmHeight ink block placed by `ink_line_top`.
    fn gaps(cell: i32, metrics: LineMetrics, kind: InkKind) -> (i32, i32) {
        let top = ink_line_top(0, cell, metrics, kind);
        let bottom = cell - metrics.height() - top;
        (top, bottom)
    }

    #[test]
    fn chip_shift_follows_the_measured_faces() {
        // 16px chip at 96 DPI. Positive would move the glyphs down from DT_VCENTER.
        // Malgun/Yu CJK ink is only the odd leftover pixel high there, so the CJK
        // step rounds to 0. Segoe caps are still about 1px low and move up.
        let shift = |metrics: LineMetrics, kind| ink_line_top(0, 16, metrics, kind) - (16 - metrics.height()) / 2;
        assert_eq!(shift(malgun11(), InkKind::Cjk), 0);
        assert_eq!(shift(yu11(), InkKind::Cjk), 0);
        assert_eq!(shift(segoe11(), InkKind::Latin), -1);
        assert_eq!(shift(malgun11(), InkKind::Latin), -1);
        assert_eq!(shift(segoe11(), InkKind::Em), 0);
        // Korean on the Segoe metrics no longer takes the full descent step.
        assert_eq!(shift(segoe11(), InkKind::Cjk), 0);
        assert_ne!(shift(segoe11(), InkKind::Cjk), shift(segoe11(), InkKind::Latin));
    }

    #[test]
    fn malgun_chip_stays_within_half_a_pixel() {
        // PC measurement, 100% Malgun Gothic, 16 DIP chip. Before the descent/2
        // shift the ink was top 1 / bottom 2 (0.5px high). After, top 2 / bottom 1
        // (0.5px low). Half of that 1px step rounds back toward the center.
        let (top, bottom) = gaps(16, malgun11(), InkKind::Cjk);
        assert_eq!((top, bottom), (1, 2));
        assert!(bottom.abs_diff(top) <= 1);
        assert_ne!((top, bottom), (2, 1));
        let (yu_top, yu_bottom) = gaps(16, yu11(), InkKind::Cjk);
        assert_eq!((yu_top, yu_bottom), (1, 2));
    }

    #[test]
    fn centered_button_keeps_equal_gaps() {
        // PC measurement, 100% Malgun Gothic. A 19px ink box with 11px ink was
        // top 4 / bottom 4, then the 1px descent shift made it top 5 / bottom 3.
        let button = m(8, 3, 2);
        assert_eq!(button.height(), 11);
        assert_eq!(gaps(19, button, InkKind::Cjk), (4, 4));
        // The same face, already centered: Malgun 11 (tmHeight 13) in slack 8.
        assert_eq!(gaps(21, malgun11(), InkKind::Cjk), (4, 4));
        // 12px row (tmHeight 15) with an even split.
        assert_eq!(gaps(23, face12(), InkKind::Cjk), (4, 4));
    }

    #[test]
    fn twelve_px_rows_keep_cjk_on_the_metric_center() {
        let shift = |kind| ink_line_top(0, 24, face12(), kind) - (24 - face12().height()) / 2;
        assert_eq!(shift(InkKind::Cjk), 0);
        assert_eq!(shift(InkKind::Latin), -1);
        assert_eq!(shift(InkKind::Em), 0);
        // 40 + (16 - 13) / 2, with no CJK step.
        assert_eq!(ink_line_top(40, 16, malgun11(), InkKind::Cjk), 41);
        assert_eq!(ink_line_top(40, 16, segoe11(), InkKind::Latin), 40);
    }

    #[test]
    fn offset_scales_with_the_metrics_at_higher_dpi() {
        // 16 DIP chip. The font is created at lfHeight = -(px * dpi / 96), so the
        // cached TEXTMETRIC grows with DPI. Latin still moves by internalLeading/2.
        // The old CJK shift was descent/2 (1, 2, 2, 3 at these rows). Half of that
        // is 0 or 1, and 1px cannot beat a gap error of at most 1, so CJK stays on
        // the DT_VCENTER center: within 0.5px when the slack is odd, equal when even.
        let at_100 = m(10, 3, 2);
        let at_125 = m(13, 4, 3);
        let at_150 = m(15, 5, 3);
        let at_200 = m(20, 6, 4);
        let cjk = |cell: i32, metrics: LineMetrics| ink_line_top(0, cell, metrics, InkKind::Cjk) - (cell - metrics.height()) / 2;
        let latin = |cell: i32, metrics: LineMetrics| ink_line_top(0, cell, metrics, InkKind::Latin) - (cell - metrics.height()) / 2;
        assert_eq!((cjk(16, at_100), latin(16, at_100)), (0, -1));
        assert_eq!((cjk(20, at_125), latin(20, at_125)), (0, -1));
        assert_eq!((cjk(24, at_150), latin(24, at_150)), (0, -1));
        assert_eq!((cjk(32, at_200), latin(32, at_200)), (0, -2));
        assert_eq!(gaps(16, at_100, InkKind::Cjk), (1, 2));
        assert_eq!(gaps(20, at_125, InkKind::Cjk), (1, 2));
        assert_eq!(gaps(24, at_150, InkKind::Cjk), (2, 2));
        assert_eq!(gaps(32, at_200, InkKind::Cjk), (3, 3));
        assert_ne!(latin(16, at_100), latin(32, at_200));
    }
}

#[cfg(test)]
mod crumb_ink_center_tests {
    use super::*;
    use crate::{delete_font, logfont, FONT_PX};

    fn pill_h(dpi: i32) -> i32 {
        22 * dpi / 96
    }

    fn field_inset(dpi: i32) -> i32 {
        3 * dpi / 96
    }

    /// First and last ink rows of `s` painted as an address-bar crumb.
    unsafe fn crumb_ink_rows(font: HFONT, dpi: i32, s: &str, align: DRAW_TEXT_FORMAT) -> (i32, i32) {
        let (w, h) = (240 * dpi / 96, pill_h(dpi));
        let inset = field_inset(dpi);
        let cell = RECT { left: 4, top: inset, right: w - 4, bottom: h - inset };
        let pill = RECT { left: 0, top: 0, right: w, bottom: h };
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let screen = GetDC(None);
        let mut bits_ptr = std::ptr::null_mut();
        let bmp = CreateDIBSection(Some(screen), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0).expect("dib");
        let mem = CreateCompatibleDC(Some(screen));
        ReleaseDC(None, screen);
        let old = SelectObject(mem, bmp.into());
        fill(mem, pill, 0xFFFFFF);
        paint_crumb(mem, cell, pill, s, font, 0, align);
        _ = GdiFlush();
        let bits = std::slice::from_raw_parts(bits_ptr as *const u8, (w * h * 4) as usize);
        let mut first = None;
        let mut last = 0;
        for y in 0..h {
            let row = (y * w * 4) as usize;
            let hit = (0..w).any(|x| {
                let i = row + (x * 4) as usize;
                (bits[i] as i32 - 255).abs() + (bits[i + 1] as i32 - 255).abs() + (bits[i + 2] as i32 - 255).abs() > 40
            });
            if hit {
                if first.is_none() {
                    first = Some(y);
                }
                last = y;
            }
        }
        SelectObject(mem, old);
        _ = DeleteDC(mem);
        _ = DeleteObject(bmp.into());
        (first.unwrap_or_else(|| panic!("no ink for {s:?} at {dpi} DPI")), last)
    }

    fn gaps(dpi: i32, rows: (i32, i32)) -> (i32, i32) {
        (rows.0, pill_h(dpi) - (rows.1 + 1))
    }

    fn center(rows: (i32, i32)) -> f32 {
        (rows.0 + rows.1) as f32 / 2.0
    }

    fn assert_centered(face: &str, dpi: i32, sample: &str, rows: (i32, i32)) {
        let (above, below) = gaps(dpi, rows);
        assert!(
            (above - below).abs() <= 1,
            "{face} {dpi} '{sample}' gaps {above}/{below} rows {}..{}",
            rows.0,
            rows.1
        );
        let mid = (pill_h(dpi) - 1) as f32 / 2.0;
        let c = center(rows);
        assert!((c - mid).abs() <= 1.0, "{face} {dpi} '{sample}' center {c} pill {mid}");
    }

    #[test]
    fn address_crumbs_center_each_script_on_the_pill() {
        // Body samples have no descenders, so the rasterized ink is the box we centered.
        // Descender samples keep that same top: `p`, `g`, `у`, and `р` must not lift the run.
        let body: &[(&str, DRAW_TEXT_FORMAT)] = &[
            ("Users", DT_LEFT),
            ("Local", DT_LEFT),
            ("C:", DT_LEFT),
            ("한글폴더", DT_LEFT),
            ("보고서", DT_LEFT),
            ("日本語フォルダ", DT_LEFT),
            ("答え", DT_LEFT),
            ("File 파일", DT_LEFT),
            ("20261005図面認識", DT_LEFT),
            ("›", DT_CENTER),
            ("…", DT_CENTER),
        ];
        let descenders: &[&str] = &["AppData", "Русская папка", "Папка"];
        unsafe {
            for face in ["Segoe UI", "Yu Gothic UI", "Malgun Gothic"] {
                for dpi in [96, 120, 144, 192] {
                    let px = (FONT_PX * dpi / 96).max(1);
                    let font = CreateFontIndirectW(&logfont(face, px));
                    assert!(!font.is_invalid(), "{face} {dpi}");
                    let slack = (dpi as f32 / 96.0).max(1.0);
                    let mut centers = Vec::new();
                    for &(sample, align) in body {
                        let rows = crumb_ink_rows(font, dpi, sample, align);
                        assert_centered(face, dpi, sample, rows);
                        centers.push((sample, center(rows)));
                    }
                    let users = crumb_ink_rows(font, dpi, "Users", DT_LEFT);
                    for sample in descenders {
                        let rows = crumb_ink_rows(font, dpi, sample, DT_LEFT);
                        assert!(
                            (users.0 - rows.0).abs() <= 1,
                            "{face} {dpi} '{sample}' top {} vs Users {}",
                            rows.0,
                            users.0
                        );
                    }
                    let latin = center(users);
                    for (sample, c) in &centers {
                        assert!(
                            (c - latin).abs() <= slack + 0.5,
                            "{face} {dpi} '{sample}' center {c} vs Users {latin}"
                        );
                    }
                    delete_font(font);
                }
            }
        }
    }

    #[test]
    fn latin_body_metrics_ignore_descent() {
        let face = LineMetrics { ascent: 11, descent: 4, internal_leading: 2 };
        let body = latin_body_from_metrics(face);
        assert_eq!(body, InkSpan { from: 2, to: 11 });
        assert_eq!(body.to - body.from, face.ascent - face.internal_leading);
    }
}

#[cfg(test)]
mod center_wrap_tests {
    use super::center_block;
    use crate::imports::RECT;

    fn cell() -> RECT {
        RECT { left: 10, top: 20, right: 110, bottom: 80 }
    }

    #[test]
    fn a_short_block_sits_in_the_middle_and_keeps_a_nudge_that_fits() {
        let mid = center_block(cell(), 20, 0);
        assert_eq!(mid.top, 40);
        assert_eq!(mid.bottom, 60);
        assert_eq!(mid.left, 10);
        assert_eq!(mid.right, 110);
        let nudged = center_block(cell(), 20, -2);
        assert_eq!(nudged.top, 38);
        assert_eq!(nudged.bottom, 58);
    }

    #[test]
    fn a_nudge_that_would_leave_the_cell_is_dropped() {
        let stayed = center_block(cell(), 20, -30);
        assert_eq!(stayed.top, 40);
        assert_eq!(stayed.bottom, 60);
    }

    #[test]
    fn a_block_as_tall_as_the_cell_is_not_moved() {
        let r = cell();
        assert_eq!(center_block(r, 0, 3), r);
        assert_eq!(center_block(r, 60, 3), r);
        assert_eq!(center_block(r, 80, 3), r);
    }
}

#[cfg(test)]
mod chevron_tests {
    use super::chevron_row;

    #[test]
    fn the_point_sits_on_the_first_row_when_the_mark_points_up() {
        assert_eq!(chevron_row(10, true, 4, 0), 10);
        assert_eq!(chevron_row(10, true, 4, 4), 14);
        assert_eq!(chevron_row(10, false, 4, 0), 14);
        assert_eq!(chevron_row(10, false, 4, 4), 10);
    }
}

#[cfg(test)]
mod pane_num_digit_tests {
    use super::*;
    use crate::{delete_font, logfont, tier_heights, FONT_BODY_BASE};

    /// Same small face `apply_font` builds: message font, named face, then the 85% tier.
    unsafe fn small_font(dpi: i32, face_name: &str) -> HFONT {
        let mut ncm = NONCLIENTMETRICSW { cbSize: size_of::<NONCLIENTMETRICSW>() as u32, ..Default::default() };
        let sys = SystemParametersInfoForDpi(SPI_GETNONCLIENTMETRICS.0, ncm.cbSize, Some(&mut ncm as *mut _ as _), 0, dpi as u32);
        let mut lf = if sys.is_ok() { ncm.lfMessageFont } else { logfont(face_name, FONT_BODY_BASE * dpi / 96) };
        lf.lfFaceName = logfont(face_name, 0).lfFaceName;
        let (_, small_h) = tier_heights(lf.lfHeight, dpi);
        CreateFontIndirectW(&LOGFONTW { lfHeight: small_h, ..lf })
    }

    fn badge_cell(dpi: i32) -> RECT {
        let num = pane_geo(800, 500, dpi, false).num;
        RECT { left: 0, top: 0, right: num.right - num.left, bottom: num.bottom - num.top }
    }

    /// Gaps above and below the rasterized digit. A channel 30 away from white counts as ink.
    unsafe fn ink_gaps(font: HFONT, cell: RECT, s: &str) -> (i32, i32) {
        let (w, h) = (cell.right - cell.left, cell.bottom - cell.top);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let screen = GetDC(None);
        let mut bits_ptr = std::ptr::null_mut();
        let bmp = CreateDIBSection(Some(screen), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0).expect("dib");
        let mem = CreateCompatibleDC(Some(screen));
        ReleaseDC(None, screen);
        let old = SelectObject(mem, bmp.into());
        fill(mem, cell, 0xFFFFFF);
        paint_pane_num_digit(mem, cell, s, font, 0);
        _ = GdiFlush();
        let bits = std::slice::from_raw_parts(bits_ptr as *const u8, (w * h * 4) as usize);
        let mut first = None;
        let mut last = 0;
        for y in 0..h {
            let row = (y * w * 4) as usize;
            let ink = bits[row..row + (w * 4) as usize].chunks_exact(4).any(|p| {
                p[0].abs_diff(255).max(p[1].abs_diff(255)).max(p[2].abs_diff(255)) >= 30
            });
            if ink {
                if first.is_none() {
                    first = Some(y);
                }
                last = y;
            }
        }
        SelectObject(mem, old);
        _ = DeleteDC(mem);
        _ = DeleteObject(bmp.into());
        let top = first.expect("digit ink");
        (top - cell.top, cell.bottom - (last + 1))
    }

    #[test]
    fn odd_ink_keeps_the_extra_pixel_under_the_digit() {
        // 15px figure whose ink starts 9px below the em top, in a 44px pill (22 DIP at 192).
        let draw = pane_num_draw_top(0, 44, 9, 15);
        let above = draw + 9;
        assert_eq!((above, 44 - (above + 15)), (14, 15));
        let even = pane_num_draw_top(0, 22, 3, 8);
        assert_eq!((even + 3, 22 - (even + 3 + 8)), (7, 7));
    }

    #[test]
    fn pane_number_digit_is_centered_at_each_dpi() {
        // `text` / ink_line_top centered the em box. Segoe UI "1" in the 22 DIP pill was
        // 96 DPI 6/8, 144 DPI 10/12, 192 DPI 11/17. The black box is centered now.
        // An odd leftover stays under the ink (Malgun at 144, Yu Gothic at 192).
        let expect = [
            ("Segoe UI", 96, (7, 7)),
            ("Segoe UI", 144, (11, 11)),
            ("Segoe UI", 192, (14, 14)),
            ("Malgun Gothic", 96, (7, 7)),
            ("Malgun Gothic", 144, (10, 11)),
            ("Malgun Gothic", 192, (14, 14)),
            ("Yu Gothic UI", 96, (7, 7)),
            ("Yu Gothic UI", 144, (11, 11)),
            ("Yu Gothic UI", 192, (14, 15)),
        ];
        unsafe {
            for (face, dpi, want) in expect {
                let font = small_font(dpi, face);
                let cell = badge_cell(dpi);
                assert_eq!(cell.bottom - cell.top, 22 * dpi / 96, "{dpi}");
                assert_eq!(cell.right - cell.left, 30 * dpi / 96, "{dpi}");
                for sample in ["1", "8", "10"] {
                    let (above, below) = ink_gaps(font, cell, sample);
                    assert!(below >= above && below - above <= 1, "{face} {dpi} '{sample}' {above}/{below}");
                    assert_eq!((above, below), want, "{face} {dpi} '{sample}'");
                }
                delete_font(font);
            }
        }
    }
}

#[cfg(test)]
mod chrome_face_tests {
    use super::{chrome_button_face, ChromePress};
    use crate::{blend, group_tint, DARK, LIGHT};

    fn contrast(a: u32, b: u32) -> f32 {
        let channel = |c: u32, shift: u32| {
            let x = (c >> shift & 0xFF) as f32 / 255.0;
            if x <= 0.04045 {
                x / 12.92
            } else {
                ((x + 0.055) / 1.055).powf(2.4)
            }
        };
        let lum = |c: u32| 0.2126 * channel(c, 16) + 0.7152 * channel(c, 8) + 0.0722 * channel(c, 0);
        let (x, y) = (lum(a), lum(b));
        let (hi, lo) = if x > y { (x, y) } else { (y, x) };
        (hi + 0.05) / (lo + 0.05)
    }

    fn assert_theme(bg: u32, ink: u32, sub: u32, accent: u32, dark: bool) {
        let rest_on = chrome_button_face(true, ChromePress::Rest, false, false, bg, ink, sub, accent);
        let rest_off = chrome_button_face(false, ChromePress::Rest, false, false, bg, ink, sub, accent);
        assert_eq!(rest_on.fill, bg);
        assert_eq!(rest_off.fill, rest_on.fill);
        assert_ne!(rest_on.fill, group_tint(accent, bg, dark), "on does not fill with the accent wash");
        assert_eq!(rest_on.icon, accent);
        assert_eq!(rest_off.icon, sub);
        assert_ne!(rest_off.icon, accent);

        for (press, tinted) in [(ChromePress::Hover, false), (ChromePress::Pressed, false), (ChromePress::Hover, true), (ChromePress::Pressed, true), (ChromePress::Rest, true)] {
            let on = chrome_button_face(true, press, false, tinted, bg, ink, sub, accent);
            let off = chrome_button_face(false, press, false, tinted, bg, ink, sub, accent);
            assert_eq!(on.fill, off.fill, "{press:?} tinted={tinted}");
            assert_eq!(on.icon, accent, "{press:?} tinted={tinted}");
            if press == ChromePress::Rest && !tinted {
                assert_eq!(off.icon, sub);
            } else {
                assert_eq!(off.icon, ink, "{press:?} tinted={tinted}");
            }
            if press != ChromePress::Rest {
                let t = match (tinted, press) {
                    (true, ChromePress::Pressed) => 0.3,
                    (true, ChromePress::Hover) => 0.18,
                    (false, ChromePress::Pressed) => 0.13,
                    _ => 0.07,
                };
                assert_eq!(off.fill, blend(bg, ink, t), "{press:?} tinted={tinted}");
                let old = blend(group_tint(accent, bg, dark), ink, t);
                assert_ne!(on.fill, old, "{press:?} tinted={tinted} dropped the accent wash");
            }
        }

        let disabled = chrome_button_face(true, ChromePress::Hover, true, false, bg, ink, sub, accent);
        assert_eq!(disabled.fill, bg);
        assert_eq!(disabled.icon, blend(bg, sub, 0.45));
        assert_ne!(disabled.icon, accent);

        // The accent icon sits on the plain ground, which is further from the accent
        // than the old wash, so the on state does not lose contrast.
        let wash = group_tint(accent, bg, dark);
        assert!(contrast(accent, bg) + 0.05 >= contrast(accent, wash));
    }

    #[test]
    fn on_toggle_keeps_the_plain_ground_and_paints_only_the_icon_in_accent() {
        assert_theme(LIGHT.bg, LIGHT.text, LIGHT.sub, 0x0A9BD6, false);
        assert_theme(DARK.bg, DARK.text, DARK.sub, 0x0A9BD6, true);
        assert_theme(LIGHT.bg, LIGHT.text, LIGHT.sub, 0xA65A78, false);
        assert_theme(DARK.bg, DARK.text, DARK.sub, 0x4B4B4B, true);
    }
}

