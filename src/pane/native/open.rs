//! Open, parent, and history for the drawn list.
//!
//! The decisions are pure. The window asks the shell and the filesystem, then
//! calls the same navigate and file-open paths the Explorer list uses.

use super::kind;

/// What a row is, once the shell and the filesystem have answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenKind {
    /// A directory, junction, or directory symlink. Browse `path`.
    Folder,
    /// A shortcut whose target is a folder. Browse `target`.
    FolderLink,
    /// A file, including a shortcut that does not resolve to a folder.
    File,
    /// Missing, denied, or an offline drive. The pane stays.
    Missing,
}

/// What the list does with one item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    Browse(String),
    Launch(String),
    Stay,
}

/// `target` is the folder a shortcut points at. A file ignores it.
pub(crate) fn decide(kind: OpenKind, path: &str, target: Option<&str>) -> Decision {
    match kind {
        OpenKind::Folder => Decision::Browse(path.to_string()),
        OpenKind::FolderLink => match target.map(str::trim).filter(|text| !text.is_empty()) {
            Some(target) => Decision::Browse(target.to_string()),
            None => Decision::Stay,
        },
        OpenKind::File => Decision::Launch(path.to_string()),
        OpenKind::Missing => Decision::Stay,
    }
}

/// One fake or real row. `blocked` is access denied, a missing target, or an offline drive.
pub(crate) struct RowInput<'a> {
    pub path: &'a str,
    pub folder: bool,
    pub link_target: Option<&'a str>,
    pub blocked: bool,
}

pub(crate) fn decide_row(row: &RowInput<'_>) -> Decision {
    let kind = if row.blocked {
        OpenKind::Missing
    } else if row.link_target.is_some_and(|target| !target.trim().is_empty()) {
        OpenKind::FolderLink
    } else if row.folder {
        OpenKind::Folder
    } else {
        OpenKind::File
    };
    decide(kind, row.path, row.link_target)
}

/// Attribute probe of a folder we might browse. A share is [`Probe::Skip`]:
/// this thread does not stat it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Probe {
    Directory,
    NotDirectory,
    Error,
    Skip,
}

/// `true` when browsing would move the pane onto a target it cannot open.
pub(crate) fn folder_stays(probe: Probe) -> bool {
    matches!(probe, Probe::Error | Probe::NotDirectory)
}

/// A listing failure other than "not found". Not found still walks to the parent.
/// 2 is file not found, 3 is path not found.
pub(crate) fn listing_failure_reverts(code: u32) -> bool {
    code != 0 && code != 2 && code != 3
}

/// Parent of `path`, and the name to focus there. A drive root and a UNC root stay.
pub(crate) struct UpPlan {
    pub parent: Option<String>,
    pub focus: Option<String>,
}

pub(crate) fn up_plan(path: &str) -> UpPlan {
    let parent = kind::parent_path(path);
    let focus = parent.as_ref().and_then(|_| child_name(path));
    UpPlan { parent, focus }
}

fn child_name(path: &str) -> Option<String> {
    let path = path.trim().trim_end_matches(['\\', '/']);
    let name = path.rsplit(['\\', '/']).next().unwrap_or("");
    if name.is_empty() || name.ends_with(':') { None } else { Some(name.to_string()) }
}

/// Where the pointer went down, or the second click of a double-click.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Press {
    Item(usize),
    /// Group header chevron. A single click toggles it; the second click of a
    /// double-click does not toggle it again.
    GroupChevron,
    /// Group header text. A single click does nothing; a double-click toggles.
    GroupText,
    Empty,
    Divider(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PressAct {
    Focus(usize),
    Toggle,
    Open(usize),
    Fit(usize),
    Ignore,
}

pub(crate) fn press_act(press: Press, double: bool) -> PressAct {
    match (double, press) {
        (false, Press::Item(index)) => PressAct::Focus(index),
        (false, Press::GroupChevron) => PressAct::Toggle,
        (true, Press::Item(index)) => PressAct::Open(index),
        (true, Press::Divider(index)) => PressAct::Fit(index),
        (false, Press::GroupText | Press::Divider(_) | Press::Empty)
        | (true, Press::GroupChevron | Press::GroupText | Press::Empty) => PressAct::Ignore,
    }
}

/// The group chevron's click target: the drawn mark plus a 4 DIP margin on
/// both sides. The painter draws it at `left = pad_x` with a 10 DIP mark.
/// Light and dark headers use the same mark and the same hit zone.
pub(crate) fn group_chevron_hit(x: i32, pad_x: i32, dpi: i32) -> bool {
    let scale = dpi.max(96) as f32 / 96.0;
    let left = pad_x as f32 - 4.0 * scale;
    let right = pad_x as f32 + 14.0 * scale;
    (x as f32) >= left && (x as f32) < right
}

/// Where the group header paints its chevron and label. Dark mode uses the
/// same geometry as light mode so a single click on the chevron still toggles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct GroupHeaderLayout {
    pub chevron: bool,
    pub chevron_left: f32,
    pub mark: f32,
    pub text_left: f32,
}

pub(crate) fn group_header_layout(pad_x: i32, dpi: i32) -> GroupHeaderLayout {
    let scale = dpi.max(96) as f32 / 96.0;
    let chevron_left = pad_x as f32 / 2.0;
    let mark = 10.0 * scale;
    let text_left = chevron_left + mark + (6.0 * scale).max(4.0);
    GroupHeaderLayout { chevron: true, chevron_left, mark, text_left }
}

/// What the hosted list calls a row when it decides a multi-selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RowClass {
    Folder,
    File,
}

/// Plain Enter / double-click, or Ctrl / middle-click, over `classes`.
/// Index 0 is the focused row, or the row under the pointer. The rest are the
/// other selected rows. A folder at index 0 is browsed in this pane and the
/// files are launched. A file at index 0 with a folder later only launches the
/// files. Ctrl or middle never browses this pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MultiOpen {
    Browse { folder: usize },
    Files,
    NewTab,
}

/// `wide` is Enter, or a selection of more than one row. The primary row stays
/// first even when it is not one of `selected`.
pub(crate) fn activation_views(primary: usize, selected: &[usize], wide: bool) -> Vec<usize> {
    if !wide {
        return vec![primary];
    }
    let mut out = Vec::with_capacity(selected.len() + 1);
    out.push(primary);
    for &view in selected {
        if view != primary {
            out.push(view);
        }
    }
    out
}

pub(crate) fn multi_open(new_tab: bool, classes: &[RowClass]) -> MultiOpen {
    if new_tab {
        return MultiOpen::NewTab;
    }
    // A folder at the focused row is browsed here. A file there, even with a
    // folder selected behind it, only launches files. Same split as
    // `list_activation` once every row is a folder or a file.
    if classes.first() == Some(&RowClass::Folder) {
        MultiOpen::Browse { folder: 0 }
    } else {
        MultiOpen::Files
    }
}

/// Blank double-click goes to the parent only when the session allows it and
/// neither Ctrl nor Shift is held. A row, the header, and a scrollbar are not blank.
pub(crate) fn empty_double_up(dblup: bool, ctrl: bool, shift: bool) -> bool {
    dblup && !ctrl && !shift
}

/// Second click. The item or header from the first click wins, so a header
/// that collapses and reveals a row underneath does not open that row. A
/// double-click on the header text toggles it once; the chevron already
/// toggled on the first click.
pub(crate) fn double_act(down: Press, here: Press) -> PressAct {
    match down {
        Press::GroupChevron | Press::Empty => PressAct::Ignore,
        Press::GroupText => match here {
            Press::GroupText | Press::GroupChevron => PressAct::Toggle,
            _ => PressAct::Ignore,
        },
        Press::Divider(index) => press_act(Press::Divider(index), true),
        Press::Item(index) => press_act(Press::Item(index), true),
    }
}

/// One history entry: the folder, the focused name, and the scroll.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub(crate) struct Place {
    pub path: String,
    pub focus: String,
    pub top: usize,
    pub scroll_x: i32,
    pub scroll_y: i32,
}

/// Focus and scroll to apply once the new listing has rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Recall {
    pub focus: String,
    /// `None` scrolls the focused name into view. `Some` restores that top.
    pub top: Option<usize>,
    pub scroll_x: i32,
    pub scroll_y: Option<i32>,
    /// Selection from a folder this list already showed. History recall leaves it empty.
    pub kept: Option<super::keep::Kept>,
}

impl Recall {
    pub(crate) fn restore(place: &Place) -> Self {
        Self { focus: place.focus.clone(), top: Some(place.top), scroll_x: place.scroll_x, scroll_y: Some(place.scroll_y), kept: None }
    }

    pub(crate) fn reveal(name: String) -> Self {
        Self { focus: name, top: None, scroll_x: 0, scroll_y: None, kept: None }
    }

    /// Scroll, focus, and selection from a folder the drawn list already showed.
    pub(crate) fn kept(kept: super::keep::Kept) -> Self {
        Self { focus: kept.focus.clone(), top: Some(kept.top), scroll_x: kept.scroll_x, scroll_y: Some(kept.scroll_y), kept: Some(kept) }
    }
}

/// Per-pane back and forward stacks. `cur` is the folder on screen.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub(crate) struct Trail {
    pub back: Vec<Place>,
    pub cur: String,
    pub fwd: Vec<Place>,
}

/// A new folder (opened item or parent). `left` is the folder we were in.
pub(crate) fn arrive_new(trail: &mut Trail, arrived: &str, mut left: Place) {
    if trail.cur.eq_ignore_ascii_case(arrived) {
        return;
    }
    if !trail.cur.is_empty() {
        left.path = trail.cur.clone();
        trail.back.push(left);
    }
    trail.fwd.clear();
    trail.cur = arrived.to_string();
}

/// `dest` was popped before the browse. `left` is the folder we are leaving.
pub(crate) fn arrive_back(trail: &mut Trail, arrived: &str, mut left: Place) {
    if !trail.cur.is_empty() && !trail.cur.eq_ignore_ascii_case(arrived) {
        left.path = trail.cur.clone();
        trail.fwd.push(left);
    }
    trail.cur = arrived.to_string();
}

pub(crate) fn arrive_forward(trail: &mut Trail, arrived: &str, mut left: Place) {
    if !trail.cur.is_empty() && !trail.cur.eq_ignore_ascii_case(arrived) {
        left.path = trail.cur.clone();
        trail.back.push(left);
    }
    trail.cur = arrived.to_string();
}

/// Undo a visit that did not open. The failed path is dropped, not forwarded.
pub(crate) fn undo_arrival(trail: &mut Trail) -> Option<Place> {
    let prev = trail.back.pop()?;
    trail.cur.clear();
    Some(prev)
}

pub(crate) fn pop_back(trail: &mut Trail) -> Option<Place> {
    trail.back.pop()
}

pub(crate) fn pop_forward(trail: &mut Trail) -> Option<Place> {
    trail.fwd.pop()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row<'a>(path: &'a str, folder: bool, link: Option<&'a str>, blocked: bool) -> RowInput<'a> {
        RowInput { path, folder, link_target: link, blocked }
    }

    #[test]
    fn open_dispatch_covers_folder_link_file_and_missing() {
        let folder = decide_row(&row(r"C:\work\docs", true, None, false));
        assert_eq!(folder, Decision::Browse(r"C:\work\docs".into()));
        let link = decide_row(&row(r"C:\work\docs.lnk", false, Some(r"D:\docs"), false));
        assert_eq!(link, Decision::Browse(r"D:\docs".into()));
        let file = decide_row(&row(r"C:\work\notes.txt", false, None, false));
        assert_eq!(file, Decision::Launch(r"C:\work\notes.txt".into()));
        let missing = decide_row(&row(r"C:\work\gone.lnk", false, Some(r"D:\missing"), true));
        assert_eq!(missing, Decision::Stay);
        let denied = decide_row(&row(r"C:\work\secret", true, None, true));
        assert_eq!(denied, Decision::Stay);
        assert_eq!(decide(OpenKind::FolderLink, r"C:\a.lnk", None), Decision::Stay);
        assert!(folder_stays(Probe::Error));
        assert!(folder_stays(Probe::NotDirectory));
        assert!(!folder_stays(Probe::Directory));
        assert!(!folder_stays(Probe::Skip));
    }

    #[test]
    fn up_from_a_nested_folder_a_drive_root_and_a_unc_root() {
        let nested = up_plan(r"C:\work\docs");
        assert_eq!(nested.parent.as_deref(), Some(r"C:\work"));
        assert_eq!(nested.focus.as_deref(), Some("docs"));
        let deep = up_plan(r"C:\work\docs\");
        assert_eq!(deep.parent.as_deref(), Some(r"C:\work"));
        assert_eq!(deep.focus.as_deref(), Some("docs"));
        let root = up_plan(r"C:\");
        assert_eq!(root.parent, None);
        assert_eq!(root.focus, None);
        let letter = up_plan(r"C:\Windows");
        assert_eq!(letter.parent.as_deref(), Some(r"C:\"));
        assert_eq!(letter.focus.as_deref(), Some("Windows"));
        let unc_root = up_plan(r"\\server\share");
        assert_eq!(unc_root.parent, None);
        assert_eq!(unc_root.focus, None);
        let unc = up_plan(r"\\server\share\docs");
        assert_eq!(unc.parent.as_deref(), Some(r"\\server\share"));
        assert_eq!(unc.focus.as_deref(), Some("docs"));
        assert_eq!(up_plan("shell:Desktop").parent, None);
    }

    #[test]
    fn back_after_open_restores_focus_and_scroll() {
        let mut trail = Trail::default();
        arrive_new(&mut trail, r"C:\work", Place { focus: "docs".into(), top: 12, scroll_x: 40, scroll_y: 80, ..Place::default() });
        assert_eq!(trail.cur, r"C:\work");
        assert!(trail.back.is_empty(), "the first folder has nothing behind it");
        arrive_new(&mut trail, r"C:\work\docs", Place { focus: "docs".into(), top: 12, scroll_x: 40, scroll_y: 80, ..Place::default() });
        assert_eq!(trail.back.len(), 1);
        assert_eq!(trail.back[0].path, r"C:\work");
        assert_eq!(trail.back[0].focus, "docs");
        assert_eq!(trail.back[0].top, 12);
        assert_eq!(trail.back[0].scroll_x, 40);
        assert_eq!(trail.back[0].scroll_y, 80);
        assert!(trail.fwd.is_empty());
        let dest = pop_back(&mut trail).unwrap();
        let recall = Recall::restore(&dest);
        assert_eq!(recall.focus, "docs");
        assert_eq!(recall.top, Some(12));
        assert_eq!(recall.scroll_x, 40);
        assert_eq!(recall.scroll_y, Some(80));
        arrive_back(&mut trail, r"C:\work", Place { focus: "readme.txt".into(), top: 1, scroll_x: 0, scroll_y: 16, ..Place::default() });
        assert_eq!(trail.cur, r"C:\work");
        assert_eq!(trail.fwd.len(), 1);
        assert_eq!(trail.fwd[0].path, r"C:\work\docs");
        assert_eq!(trail.fwd[0].focus, "readme.txt");
        assert_eq!(trail.fwd[0].scroll_y, 16);
        let again = pop_forward(&mut trail).unwrap();
        arrive_forward(&mut trail, r"C:\work\docs", Place::default());
        assert_eq!(again.focus, "readme.txt");
        assert_eq!(trail.cur, r"C:\work\docs");
    }

    #[test]
    fn up_is_a_new_history_entry_and_a_failed_open_drops_that_entry() {
        let mut trail = Trail::default();
        arrive_new(&mut trail, r"C:\work\docs", Place::default());
        arrive_new(&mut trail, r"C:\work", Place { focus: "readme.txt".into(), top: 2, ..Place::default() });
        assert_eq!(trail.cur, r"C:\work");
        assert_eq!(trail.back[0].path, r"C:\work\docs");
        assert_eq!(trail.back[0].focus, "readme.txt");
        let back = undo_arrival(&mut trail).unwrap();
        assert_eq!(back.path, r"C:\work\docs");
        assert_eq!(back.focus, "readme.txt");
        assert_eq!(back.top, 2);
        assert!(trail.cur.is_empty());
        assert!(trail.fwd.is_empty(), "a failed open is not a forward target");
    }

    #[test]
    fn a_header_chevron_click_toggles_and_a_text_click_does_not() {
        assert_eq!(press_act(Press::GroupChevron, false), PressAct::Toggle);
        assert_eq!(press_act(Press::GroupText, false), PressAct::Ignore);
        assert_eq!(press_act(Press::GroupChevron, true), PressAct::Ignore);
        assert_eq!(press_act(Press::GroupText, true), PressAct::Ignore);
        assert_eq!(press_act(Press::Item(3), false), PressAct::Focus(3));
        assert_eq!(double_act(Press::Divider(1), Press::Empty), PressAct::Fit(1));
    }

    #[test]
    fn a_header_text_double_click_toggles_once_and_never_opens_a_row() {
        // The first text click does nothing, so the double-click toggles once.
        let text = [press_act(Press::GroupText, false), double_act(Press::GroupText, Press::GroupText)];
        assert_eq!(text, [PressAct::Ignore, PressAct::Toggle]);
        // The chevron toggled on the way down; the second click must not repeat it.
        let chevron = [press_act(Press::GroupChevron, false), double_act(Press::GroupChevron, Press::GroupChevron)];
        assert_eq!(chevron, [PressAct::Toggle, PressAct::Ignore]);
        // The text toggles once on the double-click; the chevron already
        // toggled on the way down, so its second click is ignored.
        assert_eq!(double_act(Press::GroupText, Press::GroupText), PressAct::Toggle);
        assert_eq!(double_act(Press::GroupText, Press::GroupChevron), PressAct::Toggle);
        assert_eq!(double_act(Press::GroupChevron, Press::GroupText), PressAct::Ignore);
        // A double-click that started on the header must not open a row that
        // slid under the cursor when the group collapsed, and one that ends
        // off the header does nothing.
        assert_eq!(double_act(Press::GroupText, Press::Item(4)), PressAct::Ignore);
        assert_eq!(double_act(Press::GroupText, Press::Empty), PressAct::Ignore);
        assert_eq!(double_act(Press::GroupChevron, Press::Item(4)), PressAct::Ignore);
        assert_eq!(double_act(Press::Empty, Press::Item(1)), PressAct::Ignore);
        assert_eq!(double_act(Press::Item(3), Press::Item(9)), PressAct::Open(3));
    }

    #[test]
    fn the_group_chevron_hit_zone_covers_the_mark_and_a_four_dip_margin() {
        // 96 DPI: pad_x = 12, mark 10, margin 4 -> [8, 26).
        assert!(!group_chevron_hit(7, 12, 96));
        assert!(group_chevron_hit(8, 12, 96));
        assert!(group_chevron_hit(25, 12, 96));
        assert!(!group_chevron_hit(26, 12, 96));
        // 144 DPI: scale 1.5, pad_x = 18, mark 15, margin 6 -> [12, 39).
        assert!(!group_chevron_hit(11, 18, 144));
        assert!(group_chevron_hit(12, 18, 144));
        assert!(group_chevron_hit(38, 18, 144));
        assert!(!group_chevron_hit(39, 18, 144));
        // Below 96 DPI the painter clamps to 96.
        assert!(group_chevron_hit(8, 12, 72));
        assert!(!group_chevron_hit(26, 12, 72));
    }

    #[test]
    fn dark_group_headers_keep_the_same_chevron_layout_and_hit_zone() {
        for dark in [false, true] {
            let layout = group_header_layout(12, 96);
            assert!(layout.chevron, "dark={dark} still draws the chevron");
            assert_eq!(layout.chevron_left, 6.0);
            assert_eq!(layout.mark, 10.0);
            assert_eq!(layout.text_left, 6.0 + 10.0 + 6.0);
            // The drawn mark sits inside the click target, in both themes.
            let mid = (layout.chevron_left + layout.mark * 0.5) as i32;
            assert!(group_chevron_hit(mid, 12, 96), "dark={dark} chevron x={mid}");
            // The 4 DIP margin can overlap the first pixels of the label. A click
            // well into the label is header text, not the chevron.
            assert!(!group_chevron_hit(layout.text_left as i32 + 20, 12, 96), "label is not the chevron");
            assert_eq!(press_act(Press::GroupChevron, false), PressAct::Toggle);
            assert_eq!(press_act(Press::GroupText, false), PressAct::Ignore);
            assert_eq!(double_act(Press::GroupText, Press::GroupText), PressAct::Toggle);
        }
        let scaled = group_header_layout(18, 144);
        assert!(scaled.chevron);
        assert_eq!(scaled.chevron_left, 9.0);
        assert_eq!(scaled.mark, 15.0);
        let scaled_mid = (scaled.chevron_left + scaled.mark * 0.5) as i32;
        assert!(group_chevron_hit(scaled_mid, 18, 144));
    }

    #[test]
    fn activation_opens_the_focused_row_then_the_other_selected_rows() {
        assert_eq!(activation_views(2, &[0, 2, 4], true), vec![2, 0, 4]);
        assert_eq!(activation_views(1, &[1], false), vec![1]);
        assert_eq!(activation_views(1, &[1], true), vec![1]);
        // Enter still names the focused row when it is not part of the selection.
        assert_eq!(activation_views(3, &[0, 1], true), vec![3, 0, 1]);
        assert_eq!(activation_views(0, &[], false), vec![0]);
    }

    #[test]
    fn multi_open_matches_the_hosted_list() {
        use RowClass::*;
        assert_eq!(multi_open(false, &[Folder]), MultiOpen::Browse { folder: 0 });
        assert_eq!(multi_open(false, &[File]), MultiOpen::Files);
        assert_eq!(multi_open(false, &[Folder, File, Folder]), MultiOpen::Browse { folder: 0 });
        // Focused file: launch the files, leave the selected folder closed.
        assert_eq!(multi_open(false, &[File, Folder]), MultiOpen::Files);
        assert_eq!(multi_open(false, &[File, File]), MultiOpen::Files);
        assert_eq!(multi_open(false, &[]), MultiOpen::Files);
        assert_eq!(multi_open(true, &[Folder]), MultiOpen::NewTab);
        assert_eq!(multi_open(true, &[File, Folder]), MultiOpen::NewTab);
        assert_eq!(multi_open(true, &[Folder, File]), MultiOpen::NewTab);
    }

    #[test]
    fn a_blank_double_click_goes_up_only_when_dblup_is_on_and_no_modifier_is_held() {
        assert!(empty_double_up(true, false, false));
        assert!(!empty_double_up(false, false, false));
        assert!(!empty_double_up(true, true, false));
        assert!(!empty_double_up(true, false, true));
        assert!(!empty_double_up(true, true, true));
    }

    #[test]
    fn access_denied_and_not_ready_revert_and_not_found_does_not() {
        assert!(listing_failure_reverts(5));
        assert!(listing_failure_reverts(21));
        assert!(listing_failure_reverts(53));
        assert!(!listing_failure_reverts(2));
        assert!(!listing_failure_reverts(3));
        assert!(!listing_failure_reverts(0));
    }
}
