//! Optional NTFS fast path. Used only when the process is already elevated.
//!
//! `USN_RECORD` has names and parents but no logical size, so this reader uses
//! `FSCTL_GET_NTFS_VOLUME_DATA` and the `$MFT` data runs instead. File records are
//! parsed here from the public NTFS record layout (signature, update sequence,
//! `$FILE_NAME`, unnamed `$DATA`). Nothing is copied from WinDirStat or WizTree.
//! Any failure, including "not elevated" and "not NTFS", returns [`MftScan::Fallback`]
//! and the directory walk runs. There is no UAC prompt.
//!
//! Hard links: one file record keeps the first Win32 name and its size. Extra names
//! for the same file reference are omitted, so the size is counted once.
//! Extension records (`BaseFileRecord != 0`) are skipped. A default `$DATA` stream
//! that lives only in an extension record is counted as size 0.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, GetFileInformationByHandle, GetVolumeInformationW, ReadFile, SetFilePointerEx, BY_HANDLE_FILE_INFORMATION,
    FILE_BEGIN, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{FSCTL_GET_NTFS_VOLUME_DATA, NTFS_VOLUME_DATA_BUFFER};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::HSTRING;

use super::kind::{self, Group};
use super::model::{Live, Node};

const FILE_SIG: &[u8; 4] = b"FILE";
const ATTR_END: u32 = 0xFFFF_FFFF;
const ATTR_FILE_NAME: u32 = 0x30;
const ATTR_DATA: u32 = 0x80;
const REC_IN_USE: u16 = 0x0001;
const REC_DIRECTORY: u16 = 0x0002;
const ATTR_DIRECTORY: u32 = 0x10;
const ATTR_REPARSE: u32 = 0x400;
const NAME_DOS: u8 = 2;
const NAME_WIN32: u8 = 1;
const NAME_WIN32_DOS: u8 = 3;
/// Stop rather than build a tree that would not fit comfortably in memory.
const RECORD_CAP: usize = 8_000_000;

pub(crate) enum MftScan {
    Done(Live),
    Cancelled,
    Fallback,
}

/// One synthetic or parsed file-name record. `size` is the unnamed `$DATA` logical size.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NameRec {
    pub frn: u64,
    pub parent: u64,
    pub name: String,
    pub is_dir: bool,
    pub reparse: bool,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Assembled {
    pub root: Node,
    pub orphans: usize,
    pub hard_links_skipped: usize,
}

pub(crate) fn try_scan(root: &Path, cancel: &AtomicBool) -> MftScan {
    if cancel.load(Ordering::Relaxed) {
        return MftScan::Cancelled;
    }
    if !elevated() {
        return MftScan::Fallback;
    }
    let Some(volume) = volume_root(root) else {
        return MftScan::Fallback;
    };
    if !is_ntfs(&volume) {
        return MftScan::Fallback;
    }
    let Some(frn) = file_frn(root) else {
        return MftScan::Fallback;
    };
    if cancel.load(Ordering::Relaxed) {
        return MftScan::Cancelled;
    }
    let Some(recs) = read_names(&volume, cancel) else {
        return if cancel.load(Ordering::Relaxed) { MftScan::Cancelled } else { MftScan::Fallback };
    };
    if cancel.load(Ordering::Relaxed) {
        return MftScan::Cancelled;
    }
    let Some(tree) = assemble(&recs, frn) else {
        return MftScan::Fallback;
    };
    MftScan::Done(Live::from_node(&tree.root))
}

/// Build the subtree of `root_frn`. Missing parents are orphans and are left out.
/// A second record with the same file reference is a hard link: it is skipped and
/// its size is not added again. Children of a reparse point are not attached.
pub(crate) fn assemble(recs: &[NameRec], root_frn: u64) -> Option<Assembled> {
    let mut map: HashMap<u64, NameRec> = HashMap::with_capacity(recs.len());
    let mut hard_links_skipped = 0usize;
    for rec in recs {
        if rec.name.is_empty() {
            continue;
        }
        if map.contains_key(&rec.frn) {
            hard_links_skipped += 1;
            continue;
        }
        map.insert(rec.frn, rec.clone());
    }
    if !map.contains_key(&root_frn) {
        return None;
    }
    let mut kids: HashMap<u64, Vec<u64>> = HashMap::new();
    let mut orphans = 0usize;
    for rec in map.values() {
        if rec.frn == root_frn {
            continue;
        }
        if !under(&map, rec.frn, root_frn) {
            orphans += 1;
            continue;
        }
        kids.entry(rec.parent).or_default().push(rec.frn);
    }
    let root = build(&map, &kids, root_frn, true)?;
    Some(Assembled { root, orphans, hard_links_skipped })
}

fn under(map: &HashMap<u64, NameRec>, frn: u64, root: u64) -> bool {
    if frn == root {
        return true;
    }
    let mut cur = frn;
    for _ in 0..64 {
        let Some(rec) = map.get(&cur) else { return false };
        let parent = rec.parent;
        if parent == cur {
            return false;
        }
        if let Some(p) = map.get(&parent) {
            if p.reparse && parent != root {
                return false;
            }
        }
        if parent == root {
            return true;
        }
        if !map.contains_key(&parent) {
            return false;
        }
        cur = parent;
    }
    false
}

fn build(map: &HashMap<u64, NameRec>, kids: &HashMap<u64, Vec<u64>>, frn: u64, is_root: bool) -> Option<Node> {
    let rec = map.get(&frn)?;
    let mut children = Vec::new();
    if rec.is_dir && !rec.reparse {
        if let Some(list) = kids.get(&frn) {
            for &child in list {
                if let Some(node) = build(map, kids, child, false) {
                    children.push(node);
                }
            }
        }
    }
    children.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase())));
    let size = if rec.is_dir {
        children.iter().map(|c| c.size).sum()
    } else {
        rec.size
    };
    let files = if rec.is_dir {
        children.iter().map(|c| c.files).sum()
    } else {
        1
    };
    let folders = if rec.is_dir {
        1 + children.iter().map(|c| c.folders).sum::<u64>()
    } else {
        0
    };
    Some(Node {
        name: if is_root { String::new() } else { rec.name.clone() },
        size,
        files,
        folders,
        is_dir: rec.is_dir || is_root,
        group: if rec.is_dir || is_root { Group::Folder } else { kind::classify(&rec.name, false) },
        partial: false,
        children,
    })
}

/// Parse one file record whose update sequence has not yet been applied.
pub(crate) fn parse_record(buf: &mut [u8], index: u64, sector: usize) -> Option<NameRec> {
    if !apply_usa(buf, sector) {
        return None;
    }
    if buf.len() < 48 || &buf[0..4] != FILE_SIG {
        return None;
    }
    let flags = u16::from_le_bytes([buf[22], buf[23]]);
    if flags & REC_IN_USE == 0 {
        return None;
    }
    let base = u64::from_le_bytes(buf[32..40].try_into().ok()?);
    if base != 0 {
        return None;
    }
    let seq = u16::from_le_bytes([buf[16], buf[17]]);
    let frn = ((seq as u64) << 48) | (index & 0x0000_FFFF_FFFF_FFFF);
    let mut off = u16::from_le_bytes([buf[20], buf[21]]) as usize;
    let mut best: Option<(u8, String, u64, u32)> = None;
    let mut size = 0u64;
    let mut saw_data = false;
    while off + 8 <= buf.len() {
        let typ = u32::from_le_bytes(buf[off..off + 4].try_into().ok()?);
        if typ == ATTR_END || typ == 0 {
            break;
        }
        let len = u32::from_le_bytes(buf[off + 4..off + 8].try_into().ok()?) as usize;
        if len < 16 || off + len > buf.len() {
            break;
        }
        let nonresident = buf[off + 8];
        let name_len = buf[off + 9] as usize;
        if typ == ATTR_FILE_NAME && nonresident == 0 {
            if let Some((rank, name, parent, attrs)) = file_name(&buf[off..off + len], name_len) {
                let replace = best.as_ref().map(|(r, ..)| rank < *r).unwrap_or(true);
                if replace {
                    best = Some((rank, name, parent, attrs));
                }
            }
        }
        if typ == ATTR_DATA && name_len == 0 && !saw_data {
            saw_data = true;
            size = data_size(&buf[off..off + len], nonresident);
        }
        off += len;
    }
    let (_, name, parent, attrs) = best?;
    let is_dir = flags & REC_DIRECTORY != 0 || attrs & ATTR_DIRECTORY != 0;
    Some(NameRec {
        frn,
        parent,
        name,
        is_dir,
        reparse: attrs & ATTR_REPARSE != 0,
        size: if is_dir { 0 } else { size },
    })
}

/// Lower rank is a better name: Win32+DOS, Win32, POSIX, DOS.
fn file_name(attr: &[u8], name_chars_ignored: usize) -> Option<(u8, String, u64, u32)> {
    let _ = name_chars_ignored;
    if attr.len() < 24 || attr[8] != 0 {
        return None;
    }
    let value_len = u32::from_le_bytes(attr[16..20].try_into().ok()?) as usize;
    let value_off = u16::from_le_bytes([attr[20], attr[21]]) as usize;
    if value_off + value_len > attr.len() || value_len < 66 {
        return None;
    }
    let v = &attr[value_off..value_off + value_len];
    let parent = u64::from_le_bytes(v[0..8].try_into().ok()?);
    let attrs = u32::from_le_bytes(v[56..60].try_into().ok()?);
    let nlen = v[64] as usize;
    let ntype = v[65];
    if 66 + nlen * 2 > v.len() {
        return None;
    }
    let mut units = Vec::with_capacity(nlen);
    for i in 0..nlen {
        let o = 66 + i * 2;
        units.push(u16::from_le_bytes([v[o], v[o + 1]]));
    }
    let name = String::from_utf16_lossy(&units);
    if name.is_empty() || name.contains('\\') {
        return None;
    }
    let rank = match ntype {
        NAME_WIN32_DOS => 0,
        NAME_WIN32 => 1,
        NAME_DOS => 3,
        _ => 2,
    };
    Some((rank, name, parent, attrs))
}

fn data_size(attr: &[u8], nonresident: u8) -> u64 {
    if nonresident == 0 {
        if attr.len() < 20 {
            return 0;
        }
        return u32::from_le_bytes(attr[16..20].try_into().unwrap_or([0; 4])) as u64;
    }
    if attr.len() < 56 {
        return 0;
    }
    u64::from_le_bytes(attr[48..56].try_into().unwrap_or([0; 8]))
}

fn apply_usa(rec: &mut [u8], sector: usize) -> bool {
    if sector < 2 || rec.len() < 8 || &rec[0..4] != FILE_SIG {
        return false;
    }
    let usa_off = u16::from_le_bytes([rec[4], rec[5]]) as usize;
    let usa_count = u16::from_le_bytes([rec[6], rec[7]]) as usize;
    if usa_count < 2 || usa_off + usa_count * 2 > rec.len() {
        return false;
    }
    let usn = u16::from_le_bytes([rec[usa_off], rec[usa_off + 1]]);
    let sectors = usa_count - 1;
    for s in 0..sectors {
        let pos = (s + 1) * sector;
        if pos < 2 || pos > rec.len() {
            return false;
        }
        let at = pos - 2;
        let cur = u16::from_le_bytes([rec[at], rec[at + 1]]);
        if cur != usn {
            return false;
        }
        let src = usa_off + (s + 1) * 2;
        rec[at] = rec[src];
        rec[at + 1] = rec[src + 1];
    }
    true
}

fn elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elev = TOKEN_ELEVATION::default();
        let mut ret = 0u32;
        let ok = GetTokenInformation(token, TokenElevation, Some(&mut elev as *mut _ as *mut _), std::mem::size_of::<TOKEN_ELEVATION>() as u32, &mut ret);
        let _ = CloseHandle(token);
        ok.is_ok() && elev.TokenIsElevated != 0
    }
}

fn is_ntfs(root: &str) -> bool {
    let mut name = [0u16; 32];
    let ok = unsafe { GetVolumeInformationW(&HSTRING::from(root), None, None, None, None, Some(&mut name)) };
    if ok.is_err() {
        return false;
    }
    let text = String::from_utf16_lossy(&name);
    text.trim_end_matches('\0').eq_ignore_ascii_case("NTFS")
}

fn volume_root(path: &Path) -> Option<String> {
    let text = path.to_string_lossy();
    let text = text.trim_start_matches(r"\\?\");
    if let Some(rest) = text.strip_prefix(r"\\") {
        let mut parts = rest.split('\\');
        let server = parts.next()?;
        let share = parts.next()?;
        if server.is_empty() || share.is_empty() {
            return None;
        }
        return Some(format!(r"\\{server}\{share}\"));
    }
    let bytes = text.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        return Some(format!("{}:\\", bytes[0] as char));
    }
    None
}

fn file_frn(path: &Path) -> Option<u64> {
    let text = crate::winpath::win_long_path(&path.to_string_lossy());
    unsafe {
        let handle = CreateFileW(
            &HSTRING::from(text),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
        .ok()?;
        let mut info = std::mem::zeroed::<BY_HANDLE_FILE_INFORMATION>();
        let ok = GetFileInformationByHandle(handle, &mut info);
        let _ = CloseHandle(handle);
        ok.ok()?;
        Some(((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64)
    }
}

fn read_names(volume: &str, cancel: &AtomicBool) -> Option<Vec<NameRec>> {
    let letter = volume_letter(volume)?;
    let device = format!(r"\\.\{letter}:");
    unsafe {
        let handle = CreateFileW(
            &HSTRING::from(device),
            0x8000_0000, // GENERIC_READ
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
        .ok()?;
        let names = read_volume(handle, cancel);
        let _ = CloseHandle(handle);
        names
    }
}

fn volume_letter(volume: &str) -> Option<char> {
    let bytes = volume.as_bytes();
    (bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic()).then_some(bytes[0] as char)
}

unsafe fn read_volume(handle: HANDLE, cancel: &AtomicBool) -> Option<Vec<NameRec>> {
    let mut info = std::mem::zeroed::<NTFS_VOLUME_DATA_BUFFER>();
    let mut got = 0u32;
    DeviceIoControl(
        handle,
        FSCTL_GET_NTFS_VOLUME_DATA,
        None,
        0,
        Some(&mut info as *mut _ as *mut _),
        std::mem::size_of::<NTFS_VOLUME_DATA_BUFFER>() as u32,
        Some(&mut got),
        None,
    )
    .ok()?;
    let sector = info.BytesPerSector as usize;
    let cluster = info.BytesPerCluster as usize;
    let rec_size = record_size(&info);
    if sector == 0 || cluster == 0 || rec_size < sector || rec_size > 4096 || rec_size % sector != 0 {
        return None;
    }
    let boot = read_at(handle, info.MftStartLcn as u64 * cluster as u64, rec_size)?;
    let mut first = boot;
    let runs = data_runs(&mut first, sector, cluster)?;
    let mut out = Vec::new();
    let mut index = 0u64;
    for run in runs {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let (lcn, clusters) = match run {
            Run::Hole(clusters) => {
                index = index.saturating_add(clusters.saturating_mul(cluster as u64) / rec_size as u64);
                continue;
            }
            Run::Data(lcn, clusters) => (lcn, clusters),
        };
        let bytes = clusters.saturating_mul(cluster as u64);
        if bytes > (1u64 << 32) {
            return None;
        }
        let mut off = 0u64;
        while off < bytes {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let chunk = ((bytes - off) as usize).min(1024 * 1024);
            let aligned = chunk - (chunk % rec_size);
            if aligned == 0 {
                break;
            }
            let Some(buf) = read_at(handle, lcn.saturating_mul(cluster as u64) + off, aligned) else {
                break;
            };
            if buf.is_empty() {
                break;
            }
            let mut pos = 0;
            while pos + rec_size <= buf.len() {
                let mut rec = buf[pos..pos + rec_size].to_vec();
                if let Some(name) = parse_record(&mut rec, index, sector) {
                    out.push(name);
                    if out.len() > RECORD_CAP {
                        return None;
                    }
                }
                index += 1;
                pos += rec_size;
            }
            off += buf.len() as u64;
            if buf.len() < aligned {
                break;
            }
        }
    }
    (!out.is_empty()).then_some(out)
}

fn record_size(info: &NTFS_VOLUME_DATA_BUFFER) -> usize {
    let direct = info.BytesPerFileRecordSegment as usize;
    if (512..=4096).contains(&direct) {
        return direct;
    }
    let clusters = info.ClustersPerFileRecordSegment as i32;
    if clusters > 0 {
        return (clusters as usize).saturating_mul(info.BytesPerCluster as usize);
    }
    if clusters < 0 {
        return 1usize << ((-clusters) as usize);
    }
    0
}

/// Unnamed `$DATA` run list of an already-fixup'd record, as `(lcn, clusters)`.
fn data_runs(rec: &mut [u8], sector: usize, _cluster: usize) -> Option<Vec<Run>> {
    if !apply_usa(rec, sector) {
        return None;
    }
    let mut off = u16::from_le_bytes(rec.get(20..22)?.try_into().ok()?) as usize;
    while off + 64 <= rec.len() {
        let typ = u32::from_le_bytes(rec[off..off + 4].try_into().ok()?);
        if typ == ATTR_END || typ == 0 {
            break;
        }
        let len = u32::from_le_bytes(rec[off + 4..off + 8].try_into().ok()?) as usize;
        if len < 16 || off + len > rec.len() {
            break;
        }
        let name_len = rec[off + 9];
        if typ == ATTR_DATA && name_len == 0 && rec[off + 8] == 1 {
            let map_off = u16::from_le_bytes(rec[off + 32..off + 34].try_into().ok()?) as usize;
            if map_off >= len {
                return None;
            }
            return parse_runs(&rec[off + map_off..off + len]);
        }
        off += len;
    }
    None
}

/// One `$DATA` run. A hole has no LCN; the record index still advances across it.
enum Run {
    Data(u64, u64),
    Hole(u64),
}

fn parse_runs(data: &[u8]) -> Option<Vec<Run>> {
    let mut i = 0;
    let mut lcn: i64 = 0;
    let mut out = Vec::new();
    while i < data.len() {
        let head = data[i];
        i += 1;
        if head == 0 {
            break;
        }
        let len_len = (head & 0x0F) as usize;
        let off_len = (head >> 4) as usize;
        if len_len == 0 || len_len > 8 || off_len > 8 || i + len_len + off_len > data.len() {
            return None;
        }
        let mut length = 0u64;
        for k in 0..len_len {
            length |= (data[i + k] as u64) << (8 * k);
        }
        i += len_len;
        if off_len == 0 {
            out.push(Run::Hole(length));
        } else {
            let mut offset = 0i64;
            for k in 0..off_len {
                offset |= (data[i + k] as i64) << (8 * k);
            }
            let shift = 64 - off_len * 8;
            offset = (offset << shift) >> shift;
            i += off_len;
            lcn = lcn.checked_add(offset)?;
            if lcn < 0 {
                return None;
            }
            out.push(Run::Data(lcn as u64, length));
        }
        if out.len() > 100_000 {
            return None;
        }
    }
    (!out.is_empty()).then_some(out)
}

unsafe fn read_at(handle: HANDLE, offset: u64, len: usize) -> Option<Vec<u8>> {
    if len == 0 || len > 2 * 1024 * 1024 {
        return None;
    }
    SetFilePointerEx(handle, offset as i64, None, FILE_BEGIN).ok()?;
    let mut buf = vec![0u8; len];
    let mut got = 0u32;
    ReadFile(handle, Some(&mut buf), Some(&mut got), None).ok()?;
    let got = got as usize;
    if got == 0 {
        return None;
    }
    buf.truncate(got);
    Some(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(frn: u64, parent: u64, name: &str, is_dir: bool, reparse: bool, size: u64) -> NameRec {
        NameRec { frn, parent, name: name.to_string(), is_dir, reparse, size }
    }

    #[test]
    fn assembles_a_root_slice_and_drops_orphans_and_reparse_children() {
        let recs = vec![
            rec(5, 5, "root", true, false, 0),
            rec(10, 5, "Windows", true, false, 0),
            rec(11, 10, "a.txt", false, false, 100),
            rec(12, 5, "b.txt", false, false, 50),
            rec(20, 5, "link", true, true, 0),
            rec(21, 20, "hidden.txt", false, false, 9),
            rec(99, 12345, "lost.dat", false, false, 7),
        ];
        let tree = assemble(&recs, 5).unwrap();
        // lost.dat has no parent. hidden.txt sits under a reparse point and is not attached.
        assert_eq!(tree.orphans, 2);
        assert_eq!(tree.root.size, 150);
        assert_eq!(tree.root.files, 2);
        let names: Vec<_> = tree.root.children.iter().map(|c| c.name.as_str()).collect();
        assert!(names.contains(&"Windows"));
        assert!(names.contains(&"b.txt"));
        assert!(names.contains(&"link"));
        assert!(!names.contains(&"hidden.txt"));
        assert!(!names.contains(&"lost.dat"));
        let windows = tree.root.children.iter().find(|c| c.name == "Windows").unwrap();
        assert_eq!(windows.size, 100);
        assert_eq!(windows.children.len(), 1);
        let link = tree.root.children.iter().find(|c| c.name == "link").unwrap();
        assert!(link.children.is_empty());

        let slice = assemble(&recs, 10).unwrap();
        assert_eq!(slice.root.size, 100);
        assert_eq!(slice.root.children.len(), 1);
        assert_eq!(slice.root.children[0].name, "a.txt");
        assert!(slice.orphans >= 1);
    }

    #[test]
    fn hard_link_is_counted_once() {
        let recs = vec![
            rec(5, 5, "root", true, false, 0),
            rec(8, 5, "a.txt", false, false, 40),
            rec(8, 5, "b.txt", false, false, 40),
        ];
        let tree = assemble(&recs, 5).unwrap();
        assert_eq!(tree.hard_links_skipped, 1);
        assert_eq!(tree.root.size, 40);
        assert_eq!(tree.root.children.len(), 1);
        assert_eq!(tree.root.children[0].name, "a.txt");
    }

    #[test]
    fn missing_root_is_none() {
        assert!(assemble(&[rec(1, 1, "a", true, false, 0)], 5).is_none());
    }

    #[test]
    fn run_list_keeps_holes_so_later_records_stay_aligned() {
        // length 4 at LCN 2, then a 3-cluster hole, then length 1 at relative -1 (LCN 1).
        let bytes = [0x11, 4, 2, 0x01, 3, 0x11, 1, 0xFF, 0x00];
        let runs = parse_runs(&bytes).unwrap();
        assert!(matches!(runs[0], Run::Data(2, 4)));
        assert!(matches!(runs[1], Run::Hole(3)));
        assert!(matches!(runs[2], Run::Data(1, 1)));
    }

    #[test]
    fn parses_a_synthetic_file_record() {
        let mut rec = vec![0u8; 1024];
        rec[0..4].copy_from_slice(b"FILE");
        rec[4..6].copy_from_slice(&48u16.to_le_bytes());
        rec[6..8].copy_from_slice(&3u16.to_le_bytes());
        rec[16..18].copy_from_slice(&1u16.to_le_bytes());
        rec[20..22].copy_from_slice(&64u16.to_le_bytes());
        rec[22..24].copy_from_slice(&1u16.to_le_bytes());
        rec[48] = 7;
        rec[510] = 7;
        rec[1022] = 7;
        // $FILE_NAME, resident, value at 24, length 78, attribute padded to 104.
        let name = "hi.txt";
        let mut value = vec![0u8; 66 + name.encode_utf16().count() * 2];
        value[0..8].copy_from_slice(&5u64.to_le_bytes());
        value[64] = name.encode_utf16().count() as u8;
        value[65] = 1;
        for (i, u) in name.encode_utf16().enumerate() {
            value[66 + i * 2..68 + i * 2].copy_from_slice(&u.to_le_bytes());
        }
        let attr_len = 104u32;
        rec[64..68].copy_from_slice(&0x30u32.to_le_bytes());
        rec[68..72].copy_from_slice(&attr_len.to_le_bytes());
        rec[80..84].copy_from_slice(&(value.len() as u32).to_le_bytes());
        rec[84..86].copy_from_slice(&24u16.to_le_bytes());
        rec[88..88 + value.len()].copy_from_slice(&value);
        // Unnamed nonresident $DATA. Logical size at attribute+48.
        let data_at = 64 + attr_len as usize;
        rec[data_at..data_at + 4].copy_from_slice(&0x80u32.to_le_bytes());
        rec[data_at + 4..data_at + 8].copy_from_slice(&72u32.to_le_bytes());
        rec[data_at + 8] = 1;
        rec[data_at + 48..data_at + 56].copy_from_slice(&1234u64.to_le_bytes());
        let end = data_at + 72;
        rec[end..end + 4].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());

        let parsed = parse_record(&mut rec, 11, 512).unwrap();
        assert_eq!(parsed.name, "hi.txt");
        assert_eq!(parsed.parent, 5);
        assert_eq!(parsed.size, 1234);
        assert!(!parsed.is_dir);
        assert_eq!(parsed.frn, (1u64 << 48) | 11);
    }
}
