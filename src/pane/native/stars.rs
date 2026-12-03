//! Gold stars drawn by the native list, in the overlay's box.
//!
//! The shape is [`crate::pane::marks_overlay::star_draw::MAGURO_STAR`]. The box is
//! [`crate::pane::marks_overlay::geom::star_rect`]: 10 px at 96 DPI on details, list, and
//! small icons, and about 22% of the icon (clamped 12–32, scaled with DPI) on medium and larger.
//! A mark on a folder is that folder's row in its parent. Files inside it are not marked.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::pane::marks_overlay::geom::{self, IRect};

static DRAWN: AtomicU64 = AtomicU64::new(0);
static LAST: AtomicU64 = AtomicU64::new(0);

/// Stars drawn by full native paints since the process started.
pub(crate) fn drawn() -> u64 {
    DRAWN.load(Ordering::Relaxed)
}

/// Marked rows in the last full native paint. A partial paint does not change this.
pub(crate) fn last_full() -> u64 {
    LAST.load(Ordering::Relaxed)
}

pub(crate) fn note_full(marked_rows: u64) {
    LAST.store(marked_rows, Ordering::Relaxed);
    DRAWN.fetch_add(marked_rows, Ordering::Relaxed);
}

/// File names in `folder` whose mark state is still `ok`, compared case-insensitively.
/// Empty when the star setting is off, so the list matches the overlay.
pub(crate) fn ok_names(folder: &str) -> HashSet<String> {
    if folder.is_empty() || !crate::app(|app| app.s.show_mark_stars) {
        return HashSet::new();
    }
    crate::marks::with_store(|store| {
        store
            .in_folder(folder)
            .into_iter()
            .filter(|mark| mark.state == "ok")
            .map(|mark| mark.path.rsplit(['\\', '/']).next().unwrap_or("").to_lowercase())
            .collect()
    })
    .unwrap_or_default()
}

pub(crate) fn name_marked(names: &HashSet<String>, name: &str) -> bool {
    !name.is_empty() && names.contains(&name.to_lowercase())
}

/// Overlay star centred on the icon rectangle the list is about to draw.
/// `icon_x` and `icon_y` are that bitmap's top-left. A half pixel rounds to the
/// nearest pixel, then [`geom::star_rect`] places the box.
pub(crate) fn star_on_icon(icon_x: f32, icon_y: f32, icon: i32, shell_mode: i32, shell_icon: i32, dpi: u32) -> IRect {
    let side = icon.max(1);
    let icon_box = IRect { x: icon_x.round() as i32, y: icon_y.round() as i32, w: side, h: side };
    geom::star_rect(icon_box, geom::large_badge(shell_mode, shell_icon), dpi)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::pane::marks_overlay::geom::{large_badge, star_rect, IRect};
    use crate::pane::marks_overlay::{ink_pad, render_star_bgra, MAGURO_STAR};
    use crate::pane::native::grid::{self, Mode};

    fn icon_at(x: i32, y: i32, side: i32) -> IRect {
        IRect { x, y, w: side, h: side }
    }

    #[test]
    fn details_and_small_use_the_ten_pixel_overlay_star() {
        let (mode, logical) = Mode::Details.shell();
        assert!(!large_badge(mode, logical));
        let icon_y = 28.0 + (21.0 - 16.0) / 2.0;
        let star = star_on_icon(12.0, icon_y, 16, mode, logical, 96);
        let icon = icon_at(12, icon_y.round() as i32, 16);
        assert_eq!(star, star_rect(icon, false, 96));
        assert_eq!((star.x, star.y, star.w, star.h), (15, 34, 10, 10));

        let (small_mode, small_icon) = Mode::Small.shell();
        let small = star_on_icon(12.0, 6.0, 16, small_mode, small_icon, 96);
        assert_eq!(small, star_rect(icon_at(12, 6, 16), false, 96));
        assert_eq!(small.w, 10);
    }

    #[test]
    fn medium_large_and_extra_use_the_overlay_badge() {
        let cases = [
            (Mode::Medium, 96, 104, 48, 12),
            (Mode::Large, 144, 160, 96, 21),
            (Mode::ExtraLarge, 272, 324, 256, 32),
        ];
        for (mode, cell_w, _cell_h, icon, expect) in cases {
            let (shell_mode, shell_icon) = mode.shell();
            assert!(large_badge(shell_mode, shell_icon), "{shell_mode} {shell_icon}");
            let pad = 12.min(cell_w / 4).max(1);
            let (x, y) = grid::icon_box_origin(0, 0, cell_w, pad, icon);
            let star = star_on_icon(x as f32, y as f32, icon, shell_mode, shell_icon, 96);
            let icon_box = icon_at(x, y, icon);
            assert_eq!(star, star_rect(icon_box, true, 96));
            assert_eq!(star.w, expect, "{mode:?}");
        }
    }

    #[test]
    fn the_bitmap_pad_matches_the_overlay_blit() {
        for side in [10u32, 12, 21, 32] {
            let bitmap = render_star_bgra(&MAGURO_STAR, side, side);
            assert_eq!(bitmap.pad as i32, ink_pad(side as i32, side as i32), "side {side}");
            assert!(bitmap.width > side && bitmap.height > side);
        }
    }

    #[test]
    fn a_marked_name_matches_ignoring_ascii_case_only_when_it_is_in_the_set() {
        let names = HashSet::from(["pics".to_string(), "a.txt".to_string()]);
        assert!(name_marked(&names, "Pics"));
        assert!(name_marked(&names, "A.TXT"));
        assert!(!name_marked(&names, "b.txt"));
        assert!(!name_marked(&names, ""));
    }
}
