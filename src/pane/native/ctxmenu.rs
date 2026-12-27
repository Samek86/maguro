//! Native-list context menu: paste enablement, View/Sort/Group routing, and
//! the commands the throwaway shell view cannot run on the drawn list.
//!
//! The hosted Explorer list asks its live folder view for the background
//! menu. That view has a window, so `Def_IsPasteAvailable` sees the folder
//! drop target and Paste stays enabled when files are on the clipboard.
//! The drawn list used to create a folder view and never give it a window.
//! The same background object then lists Paste and Paste shortcut greyed
//! out even though Fast paste, which reads the clipboard itself, is enabled.
//! View, Sort by, Group by, Refresh, New folder, and Undo also landed on
//! that windowless view and did nothing to the native list.
//!
//! This module decides those commands from the shell verb and the menu
//! label. The window applies them to the native list.

use super::group::{GroupDir, GroupKey, GroupSpec};
use super::model::{Column, Direction};

/// Clipboard kinds that decide shell Paste and Paste shortcut.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PasteClip {
    pub files: bool,
    pub picture: bool,
}

/// File formats Explorer treats as a pasteable drop. Text and pictures alone
/// are not files. Paste shortcut needs a file.
pub(crate) fn clip_has_files(hdrop: bool, idlist: bool, file_contents: bool, fgd: bool) -> bool {
    hdrop || idlist || file_contents || fgd
}

/// Shell Paste is enabled for files and for a picture with no files.
pub(crate) fn shell_paste_enabled(clip: PasteClip) -> bool {
    clip.files || clip.picture
}

/// Paste shortcut writes `.lnk` files. A picture-only clipboard cannot.
pub(crate) fn paste_shortcut_enabled(clip: PasteClip) -> bool {
    clip.files
}

/// Canonical verb tail: `Windows.Paste` and `paste` are the same command.
pub(crate) fn verb_tail(raw: &str) -> String {
    let verb = raw.trim().trim_matches('\0');
    verb.rsplit(['.', '\\']).next().unwrap_or(verb).trim().to_ascii_lowercase()
}

pub(crate) fn is_paste_link_verb(verb: &str) -> bool {
    matches!(verb_tail(verb).as_str(), "pastelink" | "pastelinked")
}

pub(crate) fn is_cut_verb(verb: &str) -> bool {
    verb_tail(verb) == "cut"
}

pub(crate) fn is_copy_verb(verb: &str) -> bool {
    verb_tail(verb) == "copy"
}

pub(crate) fn is_delete_verb(verb: &str) -> bool {
    verb_tail(verb) == "delete"
}

pub(crate) fn is_refresh_verb(verb: &str) -> bool {
    verb_tail(verb) == "refresh"
}

pub(crate) fn is_new_folder_verb(verb: &str) -> bool {
    matches!(verb_tail(verb).as_str(), "newfolder")
}

pub(crate) fn is_undo_verb(verb: &str) -> bool {
    verb_tail(verb) == "undo"
}

pub(crate) fn is_redo_verb(verb: &str) -> bool {
    verb_tail(verb) == "redo"
}

/// Fold a menu label the same way the shell filter does: drop `&`, ASCII case.
pub(crate) fn fold_label(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '&' {
            if chars.peek() == Some(&'&') {
                chars.next();
                out.push('&');
            }
            continue;
        }
        out.push(c);
    }
    let mut t = out.trim().to_string();
    if let Some(stripped) = strip_accel_tail(&t) {
        t = stripped;
    }
    t.trim_end_matches(['.', '…']).trim().to_ascii_lowercase()
}

fn strip_accel_tail(s: &str) -> Option<String> {
    let t = s.trim_end();
    let close = t.chars().last()?;
    if close != ')' && close != '）' {
        return None;
    }
    let open = if close == ')' { '(' } else { '（' };
    let start = t.rfind(open)?;
    Some(t[..start].trim_end().to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ParentMenu {
    View,
    Sort,
    Group,
    New,
}

pub(crate) fn parent_menu(label: &str) -> Option<ParentMenu> {
    match fold_label(label).as_str() {
        "view" | "보기" | "表示" | "affichage" | "ansicht" | "вид" => Some(ParentMenu::View),
        "sort by" | "정렬 기준" | "並べ替え" | "trier par" | "sortieren nach" | "сортировка" => Some(ParentMenu::Sort),
        "group by" | "그룹 기준" | "분류 방법" | "グループ" | "グループ化" | "grouper par" | "gruppieren nach" | "группировка" => {
            Some(ParentMenu::Group)
        }
        "new" | "새로 만들기" | "新規作成" | "nouveau" | "neu" | "создать" => Some(ParentMenu::New),
        _ => None,
    }
}

/// Explorer View menu order. Content keeps its shell mode so
/// [`crate::pane::commit_pane_view`] can hand that folder back to Explorer.
pub(crate) fn view_from_label(label: &str) -> Option<(i32, i32)> {
    match fold_label(label).as_str() {
        "extra large icons" | "아주 큰 아이콘" | "特大アイコン" | "très grandes icônes" | "extra große symbole" | "огромные значки" => {
            Some((5, 256))
        }
        "large icons" | "큰 아이콘" | "大アイコン" | "grandes icônes" | "große symbole" | "крупные значки" => Some((1, 96)),
        "medium icons" | "보통 아이콘" | "중간 아이콘" | "中アイコン" | "icônes moyennes" | "mittelgroße symbole" | "обычные значки" => {
            Some((1, 48))
        }
        "small icons" | "작은 아이콘" | "小アイコン" | "petites icônes" | "kleine symbole" | "мелкие значки" => Some((2, 16)),
        "list" | "목록" | "一覧" | "liste" | "список" => Some((3, 16)),
        "details" | "자세히" | "詳細" | "détails" | "таблица" => Some((4, 16)),
        "tiles" | "타일" | "並べて表示" | "tuiles" | "kacheln" | "плитка" => Some((6, 48)),
        "content" | "내용" | "콘텐츠" | "コンテンツ" | "contenu" | "inhalt" | "содержимое" => Some((8, 32)),
        _ => None,
    }
}

pub(crate) fn view_from_index(index: usize) -> Option<(i32, i32)> {
    const VIEWS: [(i32, i32); 8] = [(5, 256), (1, 96), (1, 48), (2, 16), (3, 16), (4, 16), (6, 48), (8, 32)];
    VIEWS.get(index).copied()
}

pub(crate) fn sort_column_from_label(label: &str) -> Option<Column> {
    match fold_label(label).as_str() {
        "name" | "이름" | "名前" | "nom" | "имя" => Some(Column::Name),
        "date modified" | "수정한 날짜" | "更新日時" | "modifié le" | "änderungsdatum" | "дата изменения" => Some(Column::DateModified),
        "type" | "유형" | "종류" | "種類" | "typ" | "тип" => Some(Column::Type),
        "size" | "크기" | "サイズ" | "taille" | "größe" | "размер" => Some(Column::Size),
        _ => None,
    }
}

pub(crate) fn sort_column_from_index(index: usize) -> Option<Column> {
    match index {
        0 => Some(Column::Name),
        1 => Some(Column::DateModified),
        2 => Some(Column::Type),
        3 => Some(Column::Size),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SortPick {
    Column(Column),
    Ascending,
    Descending,
}

pub(crate) fn sort_pick(label: &str, index: usize) -> Option<SortPick> {
    match fold_label(label).as_str() {
        "ascending" | "오름차순" | "昇順" | "croissant" | "aufsteigend" | "по возрастанию" => Some(SortPick::Ascending),
        "descending" | "내림차순" | "降順" | "décroissant" | "absteigend" | "по убыванию" => Some(SortPick::Descending),
        _ => sort_column_from_label(label).or_else(|| sort_column_from_index(index)).map(SortPick::Column),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GroupPick {
    Key(GroupKey),
    Ascending,
    Descending,
}

pub(crate) fn group_pick(label: &str, index: usize) -> Option<GroupPick> {
    match fold_label(label).as_str() {
        "(none)" | "none" | "(없음)" | "없음" | "(なし)" | "なし" | "(aucun)" | "(keine)" | "(нет)" => Some(GroupPick::Key(GroupKey::None)),
        "ascending" | "오름차순" | "昇順" | "croissant" | "aufsteigend" | "по возрастанию" => Some(GroupPick::Ascending),
        "descending" | "내림차순" | "降順" | "décroissant" | "absteigend" | "по убыванию" => Some(GroupPick::Descending),
        _ => match sort_column_from_label(label).or_else(|| match index {
            1 => Some(Column::Name),
            2 => Some(Column::DateModified),
            3 => Some(Column::Type),
            4 => Some(Column::Size),
            0 => None,
            _ => None,
        }) {
            Some(Column::Name) => Some(GroupPick::Key(GroupKey::Name)),
            Some(Column::DateModified) => Some(GroupPick::Key(GroupKey::Date)),
            Some(Column::Type) => Some(GroupPick::Key(GroupKey::Type)),
            Some(Column::Size) => Some(GroupPick::Key(GroupKey::Size)),
            None if index == 0 => Some(GroupPick::Key(GroupKey::None)),
            None => None,
        },
    }
}

pub(crate) fn is_refresh_label(label: &str) -> bool {
    matches!(
        fold_label(label).as_str(),
        "refresh" | "새로 고침" | "最新の情報に更新" | "actualiser" | "aktualisieren" | "обновить"
    )
}

pub(crate) fn is_new_folder_label(label: &str) -> bool {
    matches!(
        fold_label(label).as_str(),
        "new folder" | "새 폴더" | "新しいフォルダー" | "新しいフォルダ" | "新規フォルダー" | "nouveau dossier" | "neuer ordner" | "создать папку"
    )
}

pub(crate) fn is_paste_label(label: &str) -> bool {
    matches!(fold_label(label).as_str(), "paste" | "붙여넣기" | "貼り付け" | "coller" | "einfügen" | "вставить")
}

pub(crate) fn is_paste_link_label(label: &str) -> bool {
    matches!(
        fold_label(label).as_str(),
        "paste shortcut" | "바로 가기 붙여넣기" | "ショートカットの貼り付け" | "coller le raccourci" | "verknüpfung einfügen" | "вставить ярлык"
    )
}

pub(crate) fn is_customize_label(label: &str) -> bool {
    let folded = fold_label(label);
    folded.contains("customize this folder")
        || folded.contains("현재 폴더 사용자 지정")
        || folded.contains("このフォルダーのカスタマイズ")
        || folded.contains("personnaliser ce dossier")
        || folded.contains("ordner anpassen")
}

pub(crate) fn is_properties_label(label: &str) -> bool {
    matches!(
        fold_label(label).as_str(),
        "properties" | "속성" | "プロパティ" | "propriétés" | "eigenschaften" | "свойства"
    )
}

/// One command the native list runs itself. Shell items that already work
/// through `InvokeCommand` stay `None`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NativeCmd {
    Paste,
    PasteLink,
    Refresh,
    NewFolder,
    NewItem,
    Undo,
    Redo,
    Properties,
    Customize,
    View { mode: i32, icon: i32 },
    Sort(SortPick),
    Group(GroupPick),
    Cut,
    Copy,
    Delete,
    Rename,
    Open,
}

/// Background command from verb, label, and optional parent submenu.
pub(crate) fn route_background(verb: &str, label: &str, parent: Option<ParentMenu>, index: usize) -> Option<NativeCmd> {
    let tail = verb_tail(verb);
    if crate::is_paste_verb(&tail) || (is_paste_label(label) && tail.is_empty()) {
        return Some(NativeCmd::Paste);
    }
    if is_paste_link_verb(&tail) || is_paste_link_label(label) {
        return Some(NativeCmd::PasteLink);
    }
    if is_refresh_verb(&tail) || is_refresh_label(label) {
        return Some(NativeCmd::Refresh);
    }
    if is_new_folder_verb(&tail) || is_new_folder_label(label) {
        return Some(NativeCmd::NewFolder);
    }
    if is_undo_verb(&tail) {
        return Some(NativeCmd::Undo);
    }
    if is_redo_verb(&tail) {
        return Some(NativeCmd::Redo);
    }
    if crate::properties_verb(&tail) || (is_properties_label(label) && tail.is_empty()) {
        return Some(NativeCmd::Properties);
    }
    if is_customize_label(label) {
        return Some(NativeCmd::Customize);
    }
    match parent {
        Some(ParentMenu::View) => view_from_label(label).or_else(|| view_from_index(index)).map(|(mode, icon)| NativeCmd::View { mode, icon }),
        Some(ParentMenu::Sort) => sort_pick(label, index).map(NativeCmd::Sort),
        Some(ParentMenu::Group) => group_pick(label, index).map(NativeCmd::Group),
        Some(ParentMenu::New) => Some(NativeCmd::NewItem),
        None => None,
    }
}

/// Item-menu command the native list must run itself.
pub(crate) fn route_item(verb: &str, label: &str) -> Option<NativeCmd> {
    let tail = verb_tail(verb);
    if is_cut_verb(&tail) {
        return Some(NativeCmd::Cut);
    }
    if is_copy_verb(&tail) {
        return Some(NativeCmd::Copy);
    }
    if is_delete_verb(&tail) {
        return Some(NativeCmd::Delete);
    }
    if crate::is_rename_verb(&tail) {
        return Some(NativeCmd::Rename);
    }
    if crate::is_paste_verb(&tail) || (is_paste_label(label) && tail.is_empty()) {
        return Some(NativeCmd::Paste);
    }
    if is_paste_link_verb(&tail) || is_paste_link_label(label) {
        return Some(NativeCmd::PasteLink);
    }
    if crate::properties_verb(&tail) {
        return Some(NativeCmd::Properties);
    }
    if matches!(tail.as_str(), "open" | "opennew" | "explore") {
        return Some(NativeCmd::Open);
    }
    None
}

pub(crate) fn apply_sort_pick(current: (Column, Direction), pick: SortPick) -> (Column, bool) {
    match pick {
        SortPick::Column(column) => (column, current.0 == column && current.1 == Direction::Descending),
        SortPick::Ascending => (current.0, false),
        SortPick::Descending => (current.0, true),
    }
}

pub(crate) fn apply_group_pick(current: GroupSpec, pick: GroupPick) -> GroupSpec {
    match pick {
        GroupPick::Key(key) => GroupSpec { key, dir: current.dir },
        GroupPick::Ascending => GroupSpec { key: current.key, dir: GroupDir::Asc },
        GroupPick::Descending => GroupSpec { key: current.key, dir: GroupDir::Desc },
    }
}

pub(crate) fn column_id(column: Column) -> &'static str {
    super::snap::column_id(column)
}

/// Unique shortcut file name in `existing`, Explorer-style `Name - Shortcut.lnk`.
pub(crate) fn shortcut_name(target: &str, existing: impl Fn(&str) -> bool) -> String {
    let leaf = target.trim_end_matches(['\\', '/']).rsplit(['\\', '/']).next().unwrap_or(target);
    let base = format!("{leaf} - Shortcut.lnk");
    if !existing(&base) {
        return base;
    }
    for n in 2..10_000 {
        let name = format!("{leaf} - Shortcut ({n}).lnk");
        if !existing(&name) {
            return name;
        }
    }
    format!("{leaf} - Shortcut (copy).lnk")
}

use std::cell::RefCell;
use std::collections::HashMap;

use std::mem::size_of;

use windows::Win32::System::DataExchange::IsClipboardFormatAvailable;

use crate::imports::*;

thread_local! {
    static CMD_MAP: RefCell<HashMap<u32, NativeCmd>> = RefCell::new(HashMap::new());
}

pub(crate) fn clear_menu_view() {
    CMD_MAP.with(|slot| slot.borrow_mut().clear());
}

/// Clipboard kinds currently available. Opening failure means nothing pasteable.
pub(crate) unsafe fn read_paste_clip() -> PasteClip {
    let hdrop = IsClipboardFormatAvailable(CF_HDROP.0 as u32).is_ok();
    let idlist = IsClipboardFormatAvailable(RegisterClipboardFormatW(w!("Shell IDList Array"))).is_ok();
    let contents = IsClipboardFormatAvailable(RegisterClipboardFormatW(w!("FileContents"))).is_ok();
    let fgd = IsClipboardFormatAvailable(RegisterClipboardFormatW(w!("FileGroupDescriptorW"))).is_ok()
        || IsClipboardFormatAvailable(RegisterClipboardFormatW(w!("FileGroupDescriptor"))).is_ok();
    let picture = IsClipboardFormatAvailable(CF_DIB.0 as u32).is_ok()
        || IsClipboardFormatAvailable(CF_DIBV5.0 as u32).is_ok()
        || IsClipboardFormatAvailable(CF_BITMAP.0 as u32).is_ok()
        || IsClipboardFormatAvailable(RegisterClipboardFormatW(w!("PNG"))).is_ok();
    PasteClip { files: clip_has_files(hdrop, idlist, contents, fgd), picture }
}

unsafe fn item_submenu(menu: HMENU, pos: u32) -> Option<HMENU> {
    let mut info = MENUITEMINFOW {
        cbSize: size_of::<MENUITEMINFOW>() as u32,
        fMask: MIIM_SUBMENU,
        ..Default::default()
    };
    if GetMenuItemInfoW(menu, pos, true, &mut info).is_err() {
        return None;
    }
    (!info.hSubMenu.0.is_null()).then_some(info.hSubMenu)
}

unsafe fn item_state(menu: HMENU, pos: u32) -> u32 {
    let mut info = MENUITEMINFOW {
        cbSize: size_of::<MENUITEMINFOW>() as u32,
        fMask: MIIM_STATE,
        ..Default::default()
    };
    if GetMenuItemInfoW(menu, pos, true, &mut info).is_err() {
        return 0;
    }
    info.fState.0
}

unsafe fn set_enabled(menu: HMENU, pos: u32, on: bool) {
    let flag = MF_BYPOSITION | if on { MF_ENABLED } else { MF_GRAYED };
    let _ = EnableMenuItem(menu, pos, flag);
}

unsafe fn set_checked(menu: HMENU, pos: u32, on: bool) {
    let mut info = MENUITEMINFOW {
        cbSize: size_of::<MENUITEMINFOW>() as u32,
        fMask: MIIM_STATE,
        fState: if on { MFS_CHECKED } else { MFS_UNCHECKED },
        ..Default::default()
    };
    let current = item_state(menu, pos);
    if on {
        info.fState = MENU_ITEM_STATE(current | MFS_CHECKED.0);
    } else {
        info.fState = MENU_ITEM_STATE(current & !MFS_CHECKED.0);
    }
    let _ = SetMenuItemInfoW(menu, pos, true, &info);
}

/// Enable Paste / Paste shortcut from the live clipboard, including nested rows.
pub(crate) unsafe fn sync_paste_items(menu: HMENU, cm: &IContextMenu) {
    let clip = read_paste_clip();
    sync_paste_walk(menu, cm, clip);
}

unsafe fn sync_paste_walk(menu: HMENU, cm: &IContextMenu, clip: PasteClip) {
    let n = GetMenuItemCount(Some(menu)).max(0) as u32;
    for i in 0..n {
        if crate::menu_sep(menu, i) {
            continue;
        }
        if let Some(sub) = item_submenu(menu, i) {
            sync_paste_walk(sub, cm, clip);
            continue;
        }
        let id = GetMenuItemID(menu, i as i32);
        if id == u32::MAX || id < 1 || id >= 0x8000 {
            continue;
        }
        let verb = crate::cmd_verb(cm, (id - 1) as usize);
        let label = crate::shell::ctxmenu::item_text(menu, i);
        let tail = verb_tail(&verb);
        if crate::is_paste_verb(&tail) || (is_paste_label(&label) && tail.is_empty()) {
            set_enabled(menu, i, shell_paste_enabled(clip));
        } else if is_paste_link_verb(&tail) || is_paste_link_label(&label) {
            set_enabled(menu, i, paste_shortcut_enabled(clip));
        }
    }
}

/// Radio bullets for View / Sort by / Group by, matching the native list.
pub(crate) unsafe fn sync_native_checks(menu: HMENU, pane: usize) {
    let mode = super::mode_pair(pane);
    let sort = super::pane_sort(pane);
    let group = super::pane_group(pane);
    let n = GetMenuItemCount(Some(menu)).max(0) as u32;
    for i in 0..n {
        let Some(sub) = item_submenu(menu, i) else { continue };
        let label = crate::shell::ctxmenu::item_text(menu, i);
        match parent_menu(&label) {
            Some(ParentMenu::View) => sync_view_checks(sub, mode),
            Some(ParentMenu::Sort) => sync_sort_checks(sub, sort),
            Some(ParentMenu::Group) => sync_group_checks(sub, group),
            _ => {}
        }
    }
}

unsafe fn sync_view_checks(menu: HMENU, mode: Option<(i32, i32)>) {
    let n = GetMenuItemCount(Some(menu)).max(0) as u32;
    let mut child = 0usize;
    for i in 0..n {
        if crate::menu_sep(menu, i) || item_submenu(menu, i).is_some() {
            continue;
        }
        let label = crate::shell::ctxmenu::item_text(menu, i);
        let want = view_from_label(&label).or_else(|| view_from_index(child));
        child += 1;
        let on = match (want, mode) {
            (Some((m, icon)), Some((live_m, live_i))) => m == live_m && (m != 1 || (icon - live_i).abs() < 24),
            _ => false,
        };
        set_checked(menu, i, on);
    }
}

unsafe fn sync_sort_checks(menu: HMENU, sort: Option<(Column, Direction)>) {
    let Some((column, direction)) = sort else { return };
    let n = GetMenuItemCount(Some(menu)).max(0) as u32;
    let mut child = 0usize;
    for i in 0..n {
        if crate::menu_sep(menu, i) || item_submenu(menu, i).is_some() {
            continue;
        }
        let label = crate::shell::ctxmenu::item_text(menu, i);
        let on = match sort_pick(&label, child) {
            Some(SortPick::Column(col)) => col == column,
            Some(SortPick::Ascending) => direction == Direction::Ascending,
            Some(SortPick::Descending) => direction == Direction::Descending,
            None => false,
        };
        child += 1;
        set_checked(menu, i, on);
    }
}

unsafe fn sync_group_checks(menu: HMENU, spec: GroupSpec) {
    let n = GetMenuItemCount(Some(menu)).max(0) as u32;
    let mut child = 0usize;
    for i in 0..n {
        if crate::menu_sep(menu, i) || item_submenu(menu, i).is_some() {
            continue;
        }
        let label = crate::shell::ctxmenu::item_text(menu, i);
        let on = match group_pick(&label, child) {
            Some(GroupPick::Key(key)) => key == spec.key,
            Some(GroupPick::Ascending) => spec.dir == GroupDir::Asc,
            Some(GroupPick::Descending) => spec.dir == GroupDir::Desc,
            None => false,
        };
        child += 1;
        set_checked(menu, i, on);
    }
}

/// Record every native command id on this menu, including submenu rows.
pub(crate) unsafe fn arm_command_map(menu: HMENU, cm: &IContextMenu, background: bool) {
    let mut map = HashMap::new();
    walk_commands(menu, cm, background, None, &mut map);
    CMD_MAP.with(|slot| *slot.borrow_mut() = map);
}

unsafe fn walk_commands(menu: HMENU, cm: &IContextMenu, background: bool, parent: Option<ParentMenu>, map: &mut HashMap<u32, NativeCmd>) {
    let n = GetMenuItemCount(Some(menu)).max(0) as u32;
    let mut child = 0usize;
    for i in 0..n {
        if crate::menu_sep(menu, i) {
            continue;
        }
        let label = crate::shell::ctxmenu::item_text(menu, i);
        if let Some(sub) = item_submenu(menu, i) {
            let next = parent_menu(&label).or(parent);
            walk_commands(sub, cm, background, next, map);
            continue;
        }
        let id = GetMenuItemID(menu, i as i32);
        if id == u32::MAX || id == 0 {
            child += 1;
            continue;
        }
        let verb = if (1..0x8000).contains(&id) { crate::cmd_verb(cm, (id - 1) as usize) } else { String::new() };
        let routed = if background {
            route_background(&verb, &label, parent, child)
        } else {
            route_item(&verb, &label)
        };
        if let Some(cmd) = routed {
            map.insert(id, cmd);
        }
        child += 1;
    }
}

pub(crate) fn mapped_command(id: u32) -> Option<NativeCmd> {
    CMD_MAP.with(|slot| slot.borrow().get(&id).cloned())
}

/// Run a native-list command. `false` leaves the shell invoke path in charge.
pub(crate) unsafe fn run_native_command(pane: usize, owner: HWND, cmd: NativeCmd, background: bool, items: &[(String, bool)], props_folder: &str, shift: bool) -> bool {
    match cmd {
        NativeCmd::Paste => {
            let dest = crate::fast_paste_dest(pane, background, items);
            crate::try_paste_to(pane, dest)
        }
        NativeCmd::PasteLink => paste_shortcuts(pane, background, items),
        NativeCmd::Refresh => {
            super::reload(pane);
            true
        }
        NativeCmd::NewFolder => {
            crate::new_folder(pane);
            true
        }
        NativeCmd::NewItem => false,
        NativeCmd::Undo => crate::pane::filelist::invoke_background_verb(pane, "undo", owner),
        NativeCmd::Redo => crate::pane::filelist::invoke_background_verb(pane, "redo", owner),
        NativeCmd::Customize => false,
        NativeCmd::Properties => show_properties(owner, pane, background, items, props_folder),
        NativeCmd::View { mode, icon } => {
            crate::commit_pane_view(pane, mode, icon);
            true
        }
        NativeCmd::Sort(pick) => {
            let current = super::pane_sort(pane).unwrap_or((Column::Name, Direction::Ascending));
            let (column, descending) = apply_sort_pick(current, pick);
            super::user_sort(pane, column_id(column), descending)
        }
        NativeCmd::Group(pick) => {
            let next = apply_group_pick(super::pane_group(pane), pick);
            super::set_pane_group(pane, next)
        }
        NativeCmd::Cut => place_selection(pane, owner, true),
        NativeCmd::Copy => place_selection(pane, owner, false),
        NativeCmd::Delete => {
            crate::delete_selection(pane, shift);
            true
        }
        NativeCmd::Rename => {
            super::begin_rename(pane);
            super::rename_hwnd().is_some()
        }
        NativeCmd::Open => false,
    }
}

unsafe fn place_selection(pane: usize, owner: HWND, cut: bool) -> bool {
    let folder = super::selected_folder(pane).unwrap_or_default();
    let paths: Vec<String> = super::selected_paths(pane, 1_000_000).unwrap_or_default().into_iter().map(|(path, _)| path).collect();
    if folder.is_empty() || paths.is_empty() {
        return false;
    }
    super::clip::begin_place();
    let ok = super::clip::place(&folder, &paths, cut, owner);
    super::clip::end_place();
    if ok {
        super::on_clipboard();
    }
    ok
}

unsafe fn show_properties(owner: HWND, pane: usize, background: bool, items: &[(String, bool)], props_folder: &str) -> bool {
    if background || items.is_empty() {
        let folder = if !props_folder.is_empty() {
            props_folder.to_string()
        } else {
            super::selected_folder(pane).unwrap_or_default()
        };
        if folder.is_empty() {
            return false;
        }
        return SHObjectProperties(Some(owner), SHOP_FILEPATH, &HSTRING::from(folder), None).as_bool();
    }
    if items.len() == 1 {
        return SHObjectProperties(Some(owner), SHOP_FILEPATH, &HSTRING::from(items[0].0.as_str()), None).as_bool();
    }
    let folder = super::selected_folder(pane).unwrap_or_default();
    let paths: Vec<String> = items.iter().map(|(path, _)| path.clone()).collect();
    let Some(held) = super::clip::shell_data(&folder, &paths, owner) else { return false };
    if SHMultiFileProperties(&held.data, 0).is_err() {
        return false;
    }
    super::clip::keep_for_sheet(held);
    true
}

unsafe fn clipboard_paths() -> Vec<String> {
    let mut out = Vec::new();
    if OpenClipboard(None).is_err() {
        return out;
    }
    if let Ok(handle) = GetClipboardData(CF_HDROP.0 as u32) {
        let drop = HDROP(handle.0);
        for k in 0..DragQueryFileW(drop, u32::MAX, None) {
            let need = DragQueryFileW(drop, k, None) as usize;
            let mut buf = vec![0u16; need + 1];
            let n = DragQueryFileW(drop, k, Some(&mut buf)) as usize;
            if n > 0 {
                out.push(String::from_utf16_lossy(&buf[..n]));
            }
        }
    }
    let _ = CloseClipboard();
    out
}

unsafe fn paste_shortcuts(pane: usize, background: bool, items: &[(String, bool)]) -> bool {
    let dest = crate::fast_paste_dest(pane, background, items);
    if dest.is_empty() || !Path::new(&dest).is_dir() {
        return false;
    }
    let srcs = clipboard_paths();
    if srcs.is_empty() {
        return false;
    }
    let mut created = Vec::new();
    for src in &srcs {
        let name = shortcut_name(src, |n| Path::new(&dest).join(n).exists());
        let link_path = Path::new(&dest).join(&name);
        if write_shortcut(src, &link_path.to_string_lossy()) {
            created.push(link_path.to_string_lossy().into_owned());
        }
    }
    if created.is_empty() {
        return false;
    }
    super::clip::note_created(&created);
    super::reload(pane);
    if created.len() == 1 {
        if let Some(name) = Path::new(&created[0]).file_name().map(|s| s.to_string_lossy().into_owned()) {
            let _ = super::begin_rename_named(pane, &name);
        }
    }
    true
}

unsafe fn write_shortcut(target: &str, link_path: &str) -> bool {
    let Ok(link) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) else { return false };
    if link.SetPath(&HSTRING::from(target)).is_err() {
        return false;
    }
    let Ok(file) = link.cast::<IPersistFile>() else { return false };
    file.Save(&HSTRING::from(link_path), true).is_ok()
}

/// After a shell New item, reload the native list and rename the new row.
pub(crate) unsafe fn finish_new_item(pane: usize, before: &[String]) {
    super::reload(pane);
    let after = listed_names(pane);
    let born: Vec<String> = after.into_iter().filter(|name| !before.iter().any(|old| old.eq_ignore_ascii_case(name))).collect();
    if born.len() == 1 {
        let folder = super::selected_folder(pane).unwrap_or_default();
        if !folder.is_empty() {
            super::clip::note_created(&[Path::new(&folder).join(&born[0]).to_string_lossy().into_owned()]);
        }
        let _ = super::begin_rename_named(pane, &born[0]);
    }
}

pub(crate) fn listed_names(pane: usize) -> Vec<String> {
    let n = super::row_count(pane).max(0) as usize;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        if let Some((_, name)) = super::label_at(pane, i as i32) {
            out.push(name);
        } else if let Some((path, _)) = super::selected_child(pane, i as i32) {
            if let Some(name) = Path::new(&path).file_name() {
                out.push(name.to_string_lossy().into_owned());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paste_enablement_follows_clipboard_files_and_pictures() {
        assert!(!clip_has_files(false, false, false, false));
        assert!(clip_has_files(true, false, false, false));
        assert!(clip_has_files(false, true, false, false));
        assert!(clip_has_files(false, false, true, false));
        assert!(clip_has_files(false, false, false, true));
        let empty = PasteClip { files: false, picture: false };
        let files = PasteClip { files: true, picture: false };
        let picture = PasteClip { files: false, picture: true };
        assert!(!shell_paste_enabled(empty));
        assert!(shell_paste_enabled(files));
        assert!(shell_paste_enabled(picture));
        assert!(!paste_shortcut_enabled(empty));
        assert!(paste_shortcut_enabled(files));
        assert!(!paste_shortcut_enabled(picture));
    }

    #[test]
    fn background_routes_paste_view_sort_group_refresh_and_new_folder() {
        assert_eq!(route_background("paste", "붙여넣기(P)", None, 0), Some(NativeCmd::Paste));
        assert_eq!(route_background("Windows.Paste", "Paste", None, 0), Some(NativeCmd::Paste));
        assert_eq!(route_background("pastelink", "바로 가기 붙여넣기(S)", None, 0), Some(NativeCmd::PasteLink));
        assert_eq!(route_background("refresh", "새로 고침", None, 0), Some(NativeCmd::Refresh));
        assert_eq!(route_background("NewFolder", "새 폴더(&N)", None, 0), Some(NativeCmd::NewFolder));
        assert_eq!(route_background("", "新しいフォルダー(N)", None, 0), Some(NativeCmd::NewFolder));
        assert_eq!(route_background("undo", "실행 취소", None, 0), Some(NativeCmd::Undo));
        assert_eq!(route_background("properties", "속성", None, 0), Some(NativeCmd::Properties));
        assert_eq!(route_background("", "현재 폴더 사용자 지정", None, 0), Some(NativeCmd::Customize));
        assert_eq!(route_background("refresh", "Refresh", None, 0), Some(NativeCmd::Refresh));
        assert_eq!(route_background("", "새로 만들기", Some(ParentMenu::New), 0), Some(NativeCmd::NewItem));
        assert_eq!(
            route_background("", "큰 아이콘(&R)", Some(ParentMenu::View), 1),
            Some(NativeCmd::View { mode: 1, icon: 96 })
        );
        assert_eq!(
            route_background("", "Details", Some(ParentMenu::View), 5),
            Some(NativeCmd::View { mode: 4, icon: 16 })
        );
        assert_eq!(
            route_background("", "목록", Some(ParentMenu::View), 4),
            Some(NativeCmd::View { mode: 3, icon: 16 })
        );
        assert_eq!(
            route_background("", "이름", Some(ParentMenu::Sort), 0),
            Some(NativeCmd::Sort(SortPick::Column(Column::Name)))
        );
        assert_eq!(
            route_background("", "Descending", Some(ParentMenu::Sort), 6),
            Some(NativeCmd::Sort(SortPick::Descending))
        );
        assert_eq!(
            route_background("", "(없음)", Some(ParentMenu::Group), 0),
            Some(NativeCmd::Group(GroupPick::Key(GroupKey::None)))
        );
        assert_eq!(
            route_background("", "크기", Some(ParentMenu::Group), 4),
            Some(NativeCmd::Group(GroupPick::Key(GroupKey::Size)))
        );
        assert_eq!(route_background("", "텍스트 문서", Some(ParentMenu::New), 1), Some(NativeCmd::NewItem));
        assert_eq!(parent_menu("보기(&V)"), Some(ParentMenu::View));
        assert_eq!(parent_menu("정렬 기준(&O)"), Some(ParentMenu::Sort));
        assert_eq!(parent_menu("분류 방법"), Some(ParentMenu::Group));
        assert_eq!(parent_menu("그룹 기준"), Some(ParentMenu::Group));
    }

    #[test]
    fn item_routes_cut_copy_delete_rename_paste_open_properties() {
        assert_eq!(route_item("cut", "잘라내기"), Some(NativeCmd::Cut));
        assert_eq!(route_item("copy", "복사"), Some(NativeCmd::Copy));
        assert_eq!(route_item("delete", "삭제"), Some(NativeCmd::Delete));
        assert_eq!(route_item("rename", "이름 바꾸기"), Some(NativeCmd::Rename));
        assert_eq!(route_item("paste", "붙여넣기"), Some(NativeCmd::Paste));
        assert_eq!(route_item("pastelink", "바로 가기 붙여넣기"), Some(NativeCmd::PasteLink));
        assert_eq!(route_item("properties", "속성"), Some(NativeCmd::Properties));
        assert_eq!(route_item("open", "열기"), Some(NativeCmd::Open));
        assert_eq!(route_item("opennew", "새 창에서 열기"), Some(NativeCmd::Open));
        assert_eq!(route_item("edit", "편집"), None);
        assert_eq!(route_item("print", "인쇄"), None);
        assert_eq!(route_item("openas", "연결 프로그램"), None);
        assert_eq!(route_item("link", "바로 가기 만들기"), None);
        assert_eq!(route_item("Windows.Copy", "복사(&C)"), Some(NativeCmd::Copy));
        assert_eq!(route_item("Windows.Cut", "잘라내기(&T)"), Some(NativeCmd::Cut));
        assert_eq!(route_item("Windows.Delete", "삭제(&D)"), Some(NativeCmd::Delete));
    }

    #[test]
    fn paste_labels_cover_korean_and_japanese_shell_strings() {
        assert!(is_paste_label("붙여넣기(P)"));
        assert!(is_paste_link_label("바로 가기 붙여넣기(S)"));
        assert!(is_new_folder_label("新しいフォルダー(N)"));
        assert!(is_new_folder_label("새 폴더(&N)"));
        assert_eq!(parent_menu("새로 만들기(&W)"), Some(ParentMenu::New));
        assert_eq!(view_from_label("아주 큰 아이콘"), Some((5, 256)));
        assert_eq!(view_from_label("타일"), Some((6, 48)));
        assert_eq!(view_from_label("내용"), Some((8, 32)));
    }

    #[test]
    fn sort_and_group_picks_keep_direction_until_asked() {
        let current = (Column::Name, Direction::Ascending);
        assert_eq!(apply_sort_pick(current, SortPick::Column(Column::Size)), (Column::Size, false));
        assert_eq!(apply_sort_pick((Column::Size, Direction::Descending), SortPick::Column(Column::Size)), (Column::Size, true));
        assert_eq!(apply_sort_pick(current, SortPick::Descending), (Column::Name, true));
        let spec = GroupSpec { key: GroupKey::Name, dir: GroupDir::Asc };
        assert_eq!(apply_group_pick(spec, GroupPick::Key(GroupKey::None)).key, GroupKey::None);
        assert_eq!(apply_group_pick(spec, GroupPick::Descending).dir, GroupDir::Desc);
    }

    #[test]
    fn shortcut_names_stay_unique() {
        let taken = ["a.txt - Shortcut.lnk"];
        assert_eq!(shortcut_name(r"C:\box\a.txt", |n| taken.contains(&n)), "a.txt - Shortcut (2).lnk");
        assert_eq!(shortcut_name(r"C:\box\b.txt", |_| false), "b.txt - Shortcut.lnk");
    }

    #[test]
    fn view_index_matches_explorer_order() {
        assert_eq!(view_from_index(0), Some((5, 256)));
        assert_eq!(view_from_index(5), Some((4, 16)));
        assert_eq!(view_from_index(7), Some((8, 32)));
        assert_eq!(super::super::grid::from_shell(4, 16), Some(super::super::grid::Mode::Details));
        assert_eq!(super::super::grid::from_shell(3, 16), Some(super::super::grid::Mode::List));
        assert_eq!(super::super::grid::from_shell(6, 48), Some(super::super::grid::Mode::Tiles));
    }
}
