//! Extract a supported archive into a real directory.
//!
//! Entry names go through [`super::names::sanitize`]. Symlinks and hard links
//! are skipped. The running total of bytes written stops at `limit`. Files keep
//! normal attributes so a copy taken out of the archive stays editable; the pane
//! shows a read-only note in the status bar instead.
//!
//! Each file's modification time is copied from the archive entry (tar header,
//! 7z last-modified time, ISO 9660 recording date). 7z also restores creation
//! time when the entry has one. Directory times come from directory entries and
//! are applied after every child is written, deepest first: writing a child
//! updates the parent. A folder with no directory entry of its own keeps the
//! time the filesystem assigned when it was created. That time is not replaced
//! with the newest child.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows::core::HSTRING;
use windows::Win32::Foundation::{CloseHandle, FILETIME};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, SetFileTime, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FILE_WRITE_ATTRIBUTES, OPEN_EXISTING,
};

use super::iso;
use super::kind::{browse_kind, BrowseKind};
use super::names::sanitize;

#[derive(Debug)]
pub(crate) enum ExtractError {
    Io(String),
    Bad(String),
    /// The archive needs a password and none was given.
    NeedPassword,
    /// A password was given and the archive did not open.
    WrongPassword,
    TooLarge { bytes: u64, limit: u64 },
    Cancelled,
}

impl std::fmt::Display for ExtractError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExtractError::Io(s) | ExtractError::Bad(s) => write!(f, "{s}"),
            ExtractError::NeedPassword => write!(f, "need password"),
            ExtractError::WrongPassword => write!(f, "wrong password"),
            ExtractError::TooLarge { bytes, limit } => write!(f, "size {bytes} exceeds {limit}"),
            ExtractError::Cancelled => write!(f, "cancelled"),
        }
    }
}

pub(crate) fn copy_limited(
    reader: &mut impl Read,
    out: &mut impl Write,
    written: &mut u64,
    limit: u64,
    cancel: &AtomicBool,
) -> Result<(), ExtractError> {
    let mut buf = [0u8; 64 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(ExtractError::Cancelled);
        }
        let n = reader.read(&mut buf).map_err(|e| ExtractError::Io(e.to_string()))?;
        if n == 0 {
            return Ok(());
        }
        let next = written.saturating_add(n as u64);
        if next > limit {
            return Err(ExtractError::TooLarge { bytes: next, limit });
        }
        out.write_all(&buf[..n]).map_err(|e| ExtractError::Io(e.to_string()))?;
        *written = next;
    }
}

fn place(dest: &Path, rel: &str) -> Result<PathBuf, ExtractError> {
    let mut path = dest.to_path_buf();
    for part in rel.split('\\') {
        if part.is_empty() {
            continue;
        }
        path.push(part);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| ExtractError::Io(e.to_string()))?;
    }
    Ok(path)
}

fn write_file(dest: &Path, rel: &str, reader: &mut impl Read, written: &mut u64, limit: u64, cancel: &AtomicBool) -> Result<(), ExtractError> {
    let path = place(dest, rel)?;
    let mut out = File::create(&path).map_err(|e| ExtractError::Io(e.to_string()))?;
    copy_limited(reader, &mut out, written, limit, cancel)?;
    drop(out);
    Ok(())
}

/// One restored timestamp. `depth` is the number of components under the extract root.
pub(crate) struct TimeStamp {
    pub path: PathBuf,
    pub modified: SystemTime,
    pub created: Option<SystemTime>,
    pub dir: bool,
    pub depth: usize,
}

pub(crate) fn time_stamp(path: PathBuf, modified: SystemTime, created: Option<SystemTime>, dir: bool, depth: usize) -> TimeStamp {
    TimeStamp { path, modified, created, dir, depth }
}

fn joined(dest: &Path, rel: &str) -> PathBuf {
    let mut path = dest.to_path_buf();
    for part in rel.split('\\') {
        if !part.is_empty() {
            path.push(part);
        }
    }
    path
}

fn depth_under(root: &Path, path: &Path) -> usize {
    path.strip_prefix(root).map(|p| p.components().count()).unwrap_or(0)
}

const FILETIME_UNIX_EPOCH: u64 = 11_644_473_600_000_0000;

fn system_to_filetime(t: SystemTime) -> FILETIME {
    let dur = t.duration_since(UNIX_EPOCH).unwrap_or_default();
    let ticks = dur.as_secs().saturating_mul(10_000_000).saturating_add(u64::from(dur.subsec_nanos()) / 100).saturating_add(FILETIME_UNIX_EPOCH);
    FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 }
}

fn nt_to_system(raw: u64) -> Option<SystemTime> {
    let ticks = raw.checked_sub(FILETIME_UNIX_EPOCH)?;
    let secs = ticks / 10_000_000;
    let nanos = ((ticks % 10_000_000) * 100) as u32;
    UNIX_EPOCH.checked_add(Duration::new(secs, nanos))
}

pub(crate) fn set_path_time(path: &Path, modified: SystemTime, created: Option<SystemTime>) -> Result<(), ExtractError> {
    let wide = HSTRING::from(path);
    let handle = unsafe {
        CreateFileW(
            &wide,
            FILE_WRITE_ATTRIBUTES.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
        .map_err(|e| ExtractError::Io(e.to_string()))?
    };
    let modified_ft = system_to_filetime(modified);
    let created_ft = created.map(system_to_filetime);
    let result = unsafe { SetFileTime(handle, created_ft.as_ref().map(|t| t as *const FILETIME), None, Some(&modified_ft)) };
    unsafe { let _ = CloseHandle(handle); }
    result.map_err(|e| ExtractError::Io(e.to_string()))
}

/// Files first, then directories from the deepest up, so a child's write cannot
/// leave the parent newer than its own archive entry.
pub(crate) fn apply_stamps(stamps: &mut [TimeStamp]) -> Result<(), ExtractError> {
    stamps.sort_by(|a, b| a.dir.cmp(&b.dir).then_with(|| b.depth.cmp(&a.depth)));
    for stamp in stamps {
        set_path_time(&stamp.path, stamp.modified, stamp.created)?;
    }
    Ok(())
}

fn unix_secs(secs: u64) -> Option<SystemTime> {
    UNIX_EPOCH.checked_add(Duration::from_secs(secs))
}

fn extract_tar(reader: impl Read, dest: &Path, limit: u64, cancel: &AtomicBool) -> Result<u64, ExtractError> {
    let mut archive = tar::Archive::new(reader);
    let entries = archive.entries().map_err(|e| ExtractError::Bad(e.to_string()))?;
    let mut written = 0u64;
    let mut dirs = Vec::new();
    for entry in entries {
        if cancel.load(Ordering::Relaxed) {
            return Err(ExtractError::Cancelled);
        }
        let mut entry = entry.map_err(|e| ExtractError::Bad(e.to_string()))?;
        let kind = entry.header().entry_type();
        if kind.is_symlink() || kind.is_hard_link() || kind.is_fifo() || kind.is_character_special() || kind.is_block_special() {
            continue;
        }
        let raw = entry.path().map_err(|e| ExtractError::Bad(e.to_string()))?;
        let raw = raw.to_string_lossy();
        let Some(rel) = sanitize(&raw) else { continue };
        let modified = entry.header().mtime().ok().and_then(unix_secs);
        if kind.is_dir() || rel.ends_with('\\') {
            let path = place(dest, &rel)?;
            if let Some(modified) = modified {
                dirs.push(time_stamp(path, modified, None, true, depth_under(dest, &joined(dest, &rel))));
            }
            continue;
        }
        let declared = entry.header().size().unwrap_or(0);
        if written.saturating_add(declared) > limit {
            return Err(ExtractError::TooLarge { bytes: written.saturating_add(declared), limit });
        }
        write_file(dest, &rel, &mut entry, &mut written, limit, cancel)?;
        if let Some(modified) = modified {
            set_path_time(&joined(dest, &rel), modified, None)?;
        }
    }
    apply_stamps(&mut dirs)?;
    Ok(written)
}

fn map_7z(err: sevenz_rust2::Error, had_password: bool) -> ExtractError {
    match err {
        sevenz_rust2::Error::PasswordRequired => {
            if had_password { ExtractError::WrongPassword } else { ExtractError::NeedPassword }
        }
        sevenz_rust2::Error::MaybeBadPassword(_) => ExtractError::WrongPassword,
        sevenz_rust2::Error::ChecksumVerificationFailed if had_password => ExtractError::WrongPassword,
        sevenz_rust2::Error::TotalSizeLimitExceeded { max, actual } => ExtractError::TooLarge { bytes: actual, limit: max },
        other => ExtractError::Bad(other.to_string()),
    }
}

fn extract_7z(src: &Path, dest: &Path, limit: u64, cancel: &AtomicBool, password: Option<&str>) -> Result<u64, ExtractError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(ExtractError::Cancelled);
    }
    let had_password = password.is_some_and(|p| !p.is_empty());
    let pwd = match password {
        Some(p) if !p.is_empty() => sevenz_rust2::Password::from(p),
        _ => sevenz_rust2::Password::empty(),
    };
    let limits = sevenz_rust2::ExtractLimits::new().max_total_size(limit).max_entries(200_000).max_memory_kb(512 * 1024);
    let file = File::open(src).map_err(|e| ExtractError::Io(e.to_string()))?;
    let mut dirs = Vec::new();
    sevenz_rust2::decompress_with_extract_fn_password_and_limits(file, dest, pwd, limits, |entry, reader, path| {
        if cancel.load(Ordering::Relaxed) {
            return Err(sevenz_rust2::Error::Other("cancelled".into()));
        }
        let name = entry.name();
        if sanitize(name).is_none() && !name.is_empty() && name != "/" {
            // Drain so the decoder stays aligned, then skip.
            let _ = std::io::copy(reader, &mut std::io::sink());
            return Ok(true);
        }
        let wrote = sevenz_rust2::default_entry_extract_fn(entry, reader, path)?;
        if let Some(stamp) = stamp_7z(entry, path, dest) {
            if stamp.dir {
                dirs.push(stamp);
            } else if let Err(e) = set_path_time(&stamp.path, stamp.modified, stamp.created) {
                return Err(sevenz_rust2::Error::Other(e.to_string().into()));
            }
        }
        Ok(wrote)
    })
    .map_err(|e| map_7z(e, had_password))?;
    apply_stamps(&mut dirs)?;
    Ok(dir_bytes(dest))
}

fn stamp_7z(entry: &sevenz_rust2::ArchiveEntry, path: &Path, dest: &Path) -> Option<TimeStamp> {
    if !entry.has_last_modified_date {
        return None;
    }
    let modified = nt_to_system(u64::from(entry.last_modified_date))?;
    let created = if entry.has_creation_date { nt_to_system(u64::from(entry.creation_date)) } else { None };
    Some(time_stamp(path.to_path_buf(), modified, created, entry.is_directory(), depth_under(dest, path)))
}

fn dir_bytes(root: &Path) -> u64 {
    let mut n = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for ent in rd.flatten() {
            let path = ent.path();
            if path.is_dir() {
                stack.push(path);
            } else if let Ok(meta) = path.metadata() {
                n = n.saturating_add(meta.len());
            }
        }
    }
    n
}

pub(crate) fn extract(src: &Path, dest: &Path, limit: u64, cancel: &AtomicBool) -> Result<u64, ExtractError> {
    extract_with_password(src, dest, limit, cancel, None)
}

/// `password` is used only for an encrypted 7z. It is not written anywhere.
/// Other archive kinds ignore it. `None` and `""` both mean no password.
pub(crate) fn extract_with_password(src: &Path, dest: &Path, limit: u64, cancel: &AtomicBool, password: Option<&str>) -> Result<u64, ExtractError> {
    let name = src.to_string_lossy();
    let kind = browse_kind(&name).ok_or_else(|| ExtractError::Bad("unsupported archive".into()))?;
    std::fs::create_dir_all(dest).map_err(|e| ExtractError::Io(e.to_string()))?;
    match kind {
        BrowseKind::Iso => iso::extract_file(src, dest, limit, cancel),
        BrowseKind::SevenZ => extract_7z(src, dest, limit, cancel, password),
        BrowseKind::Tar => {
            let file = File::open(src).map_err(|e| ExtractError::Io(e.to_string()))?;
            extract_tar(file, dest, limit, cancel)
        }
        BrowseKind::TarGz => {
            let file = File::open(src).map_err(|e| ExtractError::Io(e.to_string()))?;
            extract_tar(flate2::read::GzDecoder::new(file), dest, limit, cancel)
        }
        BrowseKind::TarXz => {
            let file = File::open(src).map_err(|e| ExtractError::Io(e.to_string()))?;
            extract_tar(lzma_rust2::XzReader::new(file, false), dest, limit, cancel)
        }
        BrowseKind::TarBz2 => {
            let file = File::open(src).map_err(|e| ExtractError::Io(e.to_string()))?;
            extract_tar(bzip2::read::BzDecoder::new(file), dest, limit, cancel)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("maguro-arc-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn tar_bytes() -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_path("dir/hello.txt").unwrap();
        header.set_size(5);
        header.set_mode(0o644);
        header.set_cksum();
        builder.append(&header, &b"hello"[..]).unwrap();
        let mut link = tar::Header::new_gnu();
        link.set_entry_type(tar::EntryType::Symlink);
        link.set_path("dir/link.txt").unwrap();
        link.set_link_name("hello.txt").unwrap();
        link.set_size(0);
        link.set_cksum();
        builder.append(&link, std::io::empty()).unwrap();
        builder.into_inner().unwrap()
    }

    fn roundtrip(name: &str, bytes: &[u8]) {
        let dir = temp(name);
        let arch = dir.join(name);
        std::fs::write(&arch, bytes).unwrap();
        let dest = dir.join("out");
        let n = extract(&arch, &dest, 8 * 1024 * 1024, &AtomicBool::new(false)).unwrap();
        assert!(n >= 5, "{name} wrote {n}");
        let hello = dest.join("dir").join("hello.txt");
        assert_eq!(std::fs::read(&hello).unwrap(), b"hello");
        assert!(!hello.metadata().unwrap().permissions().readonly());
        assert!(!dest.join("dir").join("link.txt").exists());
        assert!(!dir.join("outside.txt").exists());
        assert!(!dest.join("outside.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn near(path: &Path, expect: SystemTime) {
        let got = std::fs::metadata(path).unwrap().modified().unwrap();
        let delta = got.duration_since(expect).or_else(|_| expect.duration_since(got)).unwrap();
        assert!(delta.as_secs() <= 2, "{path:?} mtime off by {}s", delta.as_secs());
    }

    fn tar_with_times() -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        let mut dir = tar::Header::new_gnu();
        dir.set_entry_type(tar::EntryType::Directory);
        dir.set_path("nest").unwrap();
        dir.set_size(0);
        dir.set_mode(0o755);
        dir.set_mtime(1_700_000_000);
        dir.set_cksum();
        builder.append(&dir, std::io::empty()).unwrap();
        let mut header = tar::Header::new_gnu();
        header.set_path("nest/hello.txt").unwrap();
        header.set_size(5);
        header.set_mode(0o644);
        header.set_mtime(1_700_000_100);
        header.set_cksum();
        builder.append(&header, &b"hello"[..]).unwrap();
        builder.into_inner().unwrap()
    }

    #[test]
    fn tar_restores_file_and_directory_mtimes() {
        let dir = temp("times-tar");
        let arch = dir.join("plain.tar");
        std::fs::write(&arch, tar_with_times()).unwrap();
        let dest = dir.join("out");
        extract(&arch, &dest, 8 * 1024 * 1024, &AtomicBool::new(false)).unwrap();
        let file_at = UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_100);
        let dir_at = UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        near(&dest.join("nest").join("hello.txt"), file_at);
        near(&dest.join("nest"), dir_at);
        assert_eq!(std::fs::read(dest.join("nest").join("hello.txt")).unwrap(), b"hello");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sevenz_restores_file_and_directory_times() {
        let dir = temp("times-7z");
        let src = dir.join("src");
        let nest = src.join("nest");
        std::fs::create_dir_all(&nest).unwrap();
        let hello = nest.join("hello.txt");
        std::fs::write(&hello, b"hello").unwrap();
        let file_at = UNIX_EPOCH + std::time::Duration::from_secs(1_590_996_600);
        let made = UNIX_EPOCH + std::time::Duration::from_secs(1_546_300_800);
        let dir_at = UNIX_EPOCH + std::time::Duration::from_secs(1_579_089_600);
        set_path_time(&hello, file_at, Some(made)).unwrap();
        set_path_time(&nest, dir_at, Some(dir_at)).unwrap();
        let arch = dir.join("pack.7z");
        sevenz_rust2::compress_to_path(&src, &arch).unwrap();
        let dest = dir.join("out");
        extract(&arch, &dest, 8 * 1024 * 1024, &AtomicBool::new(false)).unwrap();
        let out_file = dest.join("nest").join("hello.txt");
        let out_dir = dest.join("nest");
        near(&out_file, file_at);
        near(&out_dir, dir_at);
        let created = std::fs::metadata(&out_file).unwrap().created().unwrap();
        let delta = created.duration_since(made).or_else(|_| made.duration_since(created)).unwrap();
        assert!(delta.as_secs() <= 2, "creation off by {}s", delta.as_secs());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tar_gz_xz_and_bz2_roundtrip() {
        let raw = tar_bytes();
        roundtrip("plain.tar", &raw);

        let mut gz = Vec::new();
        {
            let mut enc = flate2::write::GzEncoder::new(&mut gz, flate2::Compression::fast());
            enc.write_all(&raw).unwrap();
            enc.finish().unwrap();
        }
        roundtrip("plain.tar.gz", &gz);

        let mut xz = Vec::new();
        {
            let opts = lzma_rust2::XzOptions::with_preset(1);
            let mut enc = lzma_rust2::XzWriter::new(&mut xz, opts).unwrap();
            enc.write_all(&raw).unwrap();
            enc.finish().unwrap();
        }
        roundtrip("plain.tar.xz", &xz);

        let mut bz = Vec::new();
        {
            let mut enc = bzip2::write::BzEncoder::new(&mut bz, bzip2::Compression::fast());
            enc.write_all(&raw).unwrap();
            enc.finish().unwrap();
        }
        roundtrip("plain.tar.bz2", &bz);
    }

    #[test]
    fn sevenz_roundtrip_and_password_maps() {
        let dir = temp("seven");
        let src = dir.join("src");
        std::fs::create_dir_all(src.join("dir")).unwrap();
        std::fs::write(src.join("dir").join("hello.txt"), b"hello").unwrap();
        let arch = dir.join("pack.7z");
        sevenz_rust2::compress_to_path(&src, &arch).unwrap();
        let dest = dir.join("out");
        let n = extract(&arch, &dest, 8 * 1024 * 1024, &AtomicBool::new(false)).unwrap();
        assert!(n >= 5);
        assert_eq!(std::fs::read(dest.join("dir").join("hello.txt")).unwrap(), b"hello");
        assert!(!dest.join("dir").join("hello.txt").metadata().unwrap().permissions().readonly());
        let err = map_7z(sevenz_rust2::Error::PasswordRequired, false);
        assert!(matches!(err, ExtractError::NeedPassword));
        let err = map_7z(sevenz_rust2::Error::MaybeBadPassword(std::io::Error::other("x")), true);
        assert!(matches!(err, ExtractError::WrongPassword));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn refuses_over_the_size_cap() {
        let dir = temp("cap");
        let arch = dir.join("plain.tar");
        std::fs::write(&arch, tar_bytes()).unwrap();
        let err = extract(&arch, &dir.join("out"), 2, &AtomicBool::new(false)).unwrap_err();
        assert!(matches!(err, ExtractError::TooLarge { .. }), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn encrypted_sevenz_needs_the_right_password() {
        let dir = temp("crypt");
        let src = dir.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("hello.txt"), b"secret-body").unwrap();
        let arch = dir.join("pack.7z");
        sevenz_rust2::compress_to_path_encrypted(&src, &arch, sevenz_rust2::Password::from("correct")).unwrap();
        let dest = dir.join("out");
        let missing = extract(&arch, &dest, 8 * 1024 * 1024, &AtomicBool::new(false)).unwrap_err();
        assert!(matches!(missing, ExtractError::NeedPassword), "{missing}");
        let wrong = extract_with_password(&arch, &dir.join("bad"), 8 * 1024 * 1024, &AtomicBool::new(false), Some("nope")).unwrap_err();
        assert!(matches!(wrong, ExtractError::WrongPassword), "{wrong}");
        assert!(!format!("{wrong}").contains("nope") && !format!("{missing}").contains("correct"));
        let n = extract_with_password(&arch, &dest, 8 * 1024 * 1024, &AtomicBool::new(false), Some("correct")).unwrap();
        assert!(n >= 11, "{n}");
        assert_eq!(std::fs::read(dest.join("hello.txt")).unwrap(), b"secret-body");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
