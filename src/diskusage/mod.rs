//! Disk usage: one tool window with a nested file treemap, a folder tree, and an extension legend.
//!
//! The scan runs on worker threads and walks the directory. The NTFS `$MFT` reader
//! stays unused unless the user turns it on. It still falls back to the walk when
//! the process is not elevated or the volume is not NTFS.

mod kind;
mod menu;
mod mft;
mod model;
mod scan;
mod treemap;
mod win;

pub(crate) use menu::{handles, insert, run};
pub(crate) use scan::scan_helper;
pub(crate) use win::{close, open_current, open_pane, restyle};

/// True when a pane path can be scanned (a drive or a filesystem folder).
pub(crate) fn menu_scan(path: &str) -> bool {
    menu::scan_target_strs(&[], true, path).is_some()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    #[test]
    fn disk_usage_keys_resolve_in_en_ko_ja() {
        use crate::Key;
        assert_eq!(crate::langkey::EN[Key::DiskUsage as usize], "Disk usage");
        assert_eq!(crate::langkey::EN[Key::ShowDiskUsage as usize], "Show disk usage");
        assert_eq!(crate::langkey::EN[Key::DiskNoPath as usize], "This location has no folder path.");
        assert_eq!(crate::langkey::EN[Key::DiskProgress as usize], "{files} files, {folders} folders, {size}");
        let prev = crate::UI.load(Ordering::Relaxed);
        crate::UI.store(1, Ordering::Relaxed);
        assert_eq!(crate::tr(Key::DiskUsage), "디스크 사용량", "ui={}", crate::ui());
        assert_eq!(crate::tr(Key::ShowDiskUsage), "디스크 사용량 보기");
        assert_eq!(crate::tr(Key::DiskUp), "위로");
        assert_eq!(crate::tr(Key::DiskPartial), "일부만 계산됨");
        crate::UI.store(2, Ordering::Relaxed);
        assert_eq!(crate::tr(Key::DiskUsage), "ディスク使用量");
        assert_eq!(crate::tr(Key::ShowDiskUsage), "ディスク使用量を表示");
        assert_eq!(crate::tr(Key::DiskNoPath), "この場所にはフォルダーのパスがありません。");
        crate::UI.store(0, Ordering::Relaxed);
        assert_eq!(crate::tr(Key::DiskUsageTitle), "Disk usage — {path}");
        assert_eq!(crate::tr(Key::DiskOpenInPane), "Open in pane");
        assert_eq!(crate::tr(Key::DiskSmallFiles), "Small files");
        assert_eq!(crate::tr(Key::DiskRendering), "Rendering");
        assert_eq!(crate::tr(Key::DiskUseMft), "Use the NTFS MFT when running as administrator");
        crate::UI.store(1, Ordering::Relaxed);
        assert_eq!(crate::tr(Key::DiskSmallFiles), "작은 파일");
        assert_eq!(crate::tr(Key::DiskRendering), "그리는 중");
        assert_eq!(crate::tr(Key::DiskOpenInMaguro), "Maguro에서 폴더 열기");
        assert_eq!(crate::tr(Key::DiskUseMft), "관리자일 때 NTFS MFT로 검사");
        crate::UI.store(2, Ordering::Relaxed);
        assert_eq!(crate::tr(Key::DiskSmallFiles), "小さいファイル");
        assert_eq!(crate::tr(Key::DiskRendering), "描画中");
        assert_eq!(crate::tr(Key::DiskUseMft), "管理者のとき NTFS MFT で検査");
        crate::UI.store(prev, Ordering::Relaxed);
    }
}
