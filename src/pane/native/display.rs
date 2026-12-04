//! Names the list shows. The listing keeps the real file name for identity,
//! open, copy, watch, and rename. Paint, name sort, type-to-find, the in-list
//! filter, and UIA read this cache.
//!
//! A file hides its last extension when the ProgID has `NeverShowExt` (`.lnk`
//! and `.url` do), and also when extensions are hidden and the extension is a
//! known type that does not set `AlwaysShowExt`. Folders are never stripped.
//! A directory with `desktop.ini` uses `SHGetLocalizedName`: a plain
//! `LocalizedResourceName` comes back with resource id 0, and `@dll,-id` comes
//! back as a module plus a string id. The cache is rebuilt with the model, not
//! on each paint. `show_ext` is Maguro's `a.s.ext` (the same flag `apply_ext`
//! writes to `HideFileExt`).

use std::collections::HashMap;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use windows::core::{link, PCWSTR, PWSTR};
use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS, FreeLibrary, HINSTANCE};
use windows::Win32::System::LibraryLoader::{LoadLibraryExW, LOAD_LIBRARY_AS_DATAFILE, LOAD_LIBRARY_AS_IMAGE_RESOURCE};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, KEY_READ,
};
use windows::Win32::UI::Shell::SHGetLocalizedName;
use windows::Win32::UI::WindowsAndMessaging::LoadStringW;

use super::enumerate::{assert_not_ui_thread, Listing};

link!("kernel32.dll" "system" fn ExpandEnvironmentStringsW(src: PCWSTR, dst: PWSTR, n: u32) -> u32);

/// One extension's shell flags. `known` is a non-empty ProgID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExtFlags {
    pub never: bool,
    pub always: bool,
    pub known: bool,
}

impl ExtFlags {
    const fn plain() -> Self {
        Self { never: false, always: false, known: false }
    }
}

/// Display names parallel to a [`Listing`]. An empty offset table means
/// "not built": callers keep the real file name.
#[derive(Debug)]
pub(crate) struct DisplayNames {
    names: Vec<u16>,
    /// `offs.len() == count + 1` when built. Empty means identity.
    offs: Vec<u32>,
}

impl DisplayNames {
    pub(crate) fn identity() -> Self {
        Self { names: Vec::new(), offs: Vec::new() }
    }

    pub(crate) fn len(&self) -> usize {
        self.offs.len().saturating_sub(1)
    }

    /// `None` when this cache was not built. An empty slice is a built name.
    pub(crate) fn units(&self, index: usize) -> Option<&[u16]> {
        if self.offs.is_empty() {
            return None;
        }
        let start = *self.offs.get(index)? as usize;
        let end = *self.offs.get(index + 1)? as usize;
        if end < start || end > self.names.len() {
            return None;
        }
        Some(&self.names[start..end])
    }

    pub(crate) fn text(&self, listing: &Listing, index: usize) -> String {
        let units = self.units(index).unwrap_or_else(|| listing.name_units(index).unwrap_or(&[]));
        String::from_utf16_lossy(units)
    }

    fn push(&mut self, units: &[u16]) {
        if self.offs.is_empty() {
            self.offs.push(0);
        }
        self.names.extend_from_slice(units);
        self.offs.push(self.names.len() as u32);
    }
}

/// Build one cache for `listing`. `show_ext` is `a.s.ext`: `true` shows
/// extensions except `NeverShowExt`. `dir` is the folder that was listed;
/// empty skips localized names (synthetic rows).
pub(crate) fn build(dir: &Path, listing: &Listing, show_ext: bool) -> DisplayNames {
    assert_not_ui_thread();
    let mut out = DisplayNames { names: Vec::with_capacity(listing.len().saturating_mul(16)), offs: Vec::with_capacity(listing.len() + 1) };
    if listing.is_empty() {
        out.offs.push(0);
        return out;
    }
    let mut flags_key = String::new();
    for index in 0..listing.len() {
        let raw = listing.name_units(index).unwrap_or(&[]);
        let item = listing.items().get(index);
        let is_dir = item.is_some_and(|item| item.is_dir != 0);
        if is_dir {
            if let Some(localized) = localized_units(dir, raw) {
                out.push(&localized);
                continue;
            }
            out.push(raw);
            continue;
        }
        let flags = flags_for(raw, &mut flags_key);
        out.push(file_shown(raw, show_ext, flags));
    }
    out
}

/// The slice of `raw` that should be shown. The returned slice borrows `raw`
/// or `owned` when the caller needs a detached buffer. Here the file case
/// always borrows `raw` (a prefix, or the whole name).
fn file_shown(raw: &[u16], show_ext: bool, flags: ExtFlags) -> &[u16] {
    if !hide_extension(show_ext, flags) {
        return raw;
    }
    let Some(dot) = last_extension_dot(raw) else { return raw };
    let stem = &raw[..dot];
    if stem.is_empty() { raw } else { stem }
}

fn hide_extension(show_ext: bool, flags: ExtFlags) -> bool {
    if flags.never {
        return true;
    }
    if show_ext || flags.always {
        return false;
    }
    flags.known
}

/// Dot of the last real extension. A leading dot (`.gitignore`) and a trailing
/// dot have none. The returned index is the dot itself.
fn last_extension_dot(units: &[u16]) -> Option<usize> {
    let dot = units.iter().rposition(|&unit| unit == b'.' as u16)?;
    if dot == 0 || dot + 1 >= units.len() {
        None
    } else {
        Some(dot)
    }
}

fn flags_for(raw: &[u16], key: &mut String) -> ExtFlags {
    let Some(dot) = last_extension_dot(raw) else { return ExtFlags::plain() };
    key.clear();
    for unit in char::decode_utf16(raw[dot..].iter().copied()) {
        key.push(unit.unwrap_or('\u{FFFD}'));
    }
    key.make_ascii_lowercase();
    cached_flags(key)
}

fn cached_flags(ext: &str) -> ExtFlags {
    if ext.is_empty() {
        return ExtFlags::plain();
    }
    let cache = flag_cache();
    if let Some(flags) = cache.lock().unwrap_or_else(|err| err.into_inner()).get(ext).copied() {
        return flags;
    }
    let flags = read_flags(ext);
    cache.lock().unwrap_or_else(|err| err.into_inner()).insert(ext.to_string(), flags);
    flags
}

fn flag_cache() -> &'static Mutex<HashMap<String, ExtFlags>> {
    static CACHE: OnceLock<Mutex<HashMap<String, ExtFlags>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// ProgID from the user choice, then `HKCR\<ext>`. `NeverShowExt` /
/// `AlwaysShowExt` are values on that ProgID or on the extension key.
fn read_flags(ext: &str) -> ExtFlags {
    let prog = prog_id(ext);
    let known = !prog.is_empty();
    let mut never = false;
    let mut always = false;
    if known {
        if let Some(key) = open_key(HKEY_CLASSES_ROOT, &prog) {
            never = value_present(key.0, "NeverShowExt");
            always = value_present(key.0, "AlwaysShowExt");
        }
    }
    if let Some(key) = open_key(HKEY_CLASSES_ROOT, ext) {
        if value_present(key.0, "NeverShowExt") {
            never = true;
        }
        if value_present(key.0, "AlwaysShowExt") {
            always = true;
        }
    }
    ExtFlags { never, always, known }
}

fn prog_id(ext: &str) -> String {
    let user = format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{ext}\UserChoice");
    if let Some(key) = open_key(HKEY_CURRENT_USER, &user) {
        let id = value_sz(key.0, "ProgId");
        if !id.is_empty() {
            return id;
        }
    }
    open_key(HKEY_CLASSES_ROOT, ext).map(|key| value_sz(key.0, "")).unwrap_or_default()
}

struct RegKey(HKEY);

impl Drop for RegKey {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe { let _ = RegCloseKey(self.0); }
        }
    }
}

fn open_key(root: HKEY, path: &str) -> Option<RegKey> {
    if path.is_empty() {
        return None;
    }
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut key = HKEY::default();
    let err = unsafe { RegOpenKeyExW(root, PCWSTR(wide.as_ptr()), None, KEY_READ, &mut key) };
    (err == ERROR_SUCCESS && !key.is_invalid()).then_some(RegKey(key))
}

fn value_sz(key: HKEY, name: &str) -> String {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let name_ptr = if name.is_empty() { PCWSTR::null() } else { PCWSTR(wide.as_ptr()) };
    let mut n = 0u32;
    let err = unsafe { RegQueryValueExW(key, name_ptr, None, None, None, Some(&mut n)) };
    if err != ERROR_SUCCESS && err != ERROR_MORE_DATA || n < 2 {
        return String::new();
    }
    let mut buf = vec![0u16; (n as usize / 2) + 1];
    let mut bytes = (buf.len() * 2) as u32;
    let err = unsafe { RegQueryValueExW(key, name_ptr, None, None, Some(buf.as_mut_ptr() as *mut u8), Some(&mut bytes)) };
    if err != ERROR_SUCCESS {
        return String::new();
    }
    let chars = (bytes as usize / 2).min(buf.len());
    let end = buf[..chars].iter().position(|&unit| unit == 0).unwrap_or(chars);
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

fn value_present(key: HKEY, name: &str) -> bool {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut n = 0u32;
    let err = unsafe { RegQueryValueExW(key, PCWSTR(wide.as_ptr()), None, None, None, Some(&mut n)) };
    err == ERROR_SUCCESS || err == ERROR_MORE_DATA
}

fn localized_units(dir: &Path, raw: &[u16]) -> Option<Vec<u16>> {
    if dir.as_os_str().is_empty() || raw.is_empty() {
        return None;
    }
    let name = String::from_utf16_lossy(raw);
    let path = dir.join(&name);
    if !path.join("desktop.ini").is_file() {
        return None;
    }
    let text = localized_text(&path)?;
    if text.is_empty() || text.eq_ignore_ascii_case(&name) {
        return None;
    }
    Some(text.encode_utf16().collect())
}

fn localized_text(path: &Path) -> Option<String> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut module = [0u16; 1024];
    let mut id = 0i32;
    if unsafe { SHGetLocalizedName(PCWSTR(wide.as_ptr()), &mut module, &mut id) }.is_err() {
        return None;
    }
    if id == 0 {
        return literal_name(&module);
    }
    let module_path = nul_string(&module);
    if module_path.is_empty() {
        return None;
    }
    load_indirect(&module_path, id as u32)
}

fn literal_name(buf: &[u16]) -> Option<String> {
    let text = nul_string(buf);
    let lower = text.to_ascii_lowercase();
    if text.is_empty() || lower.contains(".dll") || text.contains('\\') || text.contains('%') {
        return None;
    }
    Some(text)
}

fn nul_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&unit| unit == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

fn load_indirect(module: &str, id: u32) -> Option<String> {
    let expanded = expand_env(module);
    let wide: Vec<u16> = expanded.encode_utf16().chain(std::iter::once(0)).collect();
    let lib = unsafe { LoadLibraryExW(PCWSTR(wide.as_ptr()), None, LOAD_LIBRARY_AS_DATAFILE | LOAD_LIBRARY_AS_IMAGE_RESOURCE) }.ok()?;
    let mut buf = [0u16; 512];
    let n = unsafe { LoadStringW(Some(HINSTANCE(lib.0)), id, PWSTR(buf.as_mut_ptr()), buf.len() as i32) };
    unsafe { let _ = FreeLibrary(lib); }
    if n <= 0 {
        return None;
    }
    let n = (n as usize).min(buf.len());
    let text = String::from_utf16_lossy(&buf[..n]).trim().to_string();
    (!text.is_empty()).then_some(text)
}

fn expand_env(text: &str) -> String {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let mut buf = [0u16; 1024];
    let n = unsafe { ExpandEnvironmentStringsW(PCWSTR(wide.as_ptr()), PWSTR(buf.as_mut_ptr()), buf.len() as u32) };
    if n == 0 || n as usize > buf.len() {
        return text.to_string();
    }
    let n = (n as usize).saturating_sub(1).min(buf.len());
    let got = String::from_utf16_lossy(&buf[..n]);
    if got.is_empty() { text.to_string() } else { got }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use windows::Win32::Storage::FileSystem::{
        SetFileAttributesW, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_SYSTEM,
    };

    struct Temp(PathBuf);

    impl Temp {
        fn new(label: &str) -> Self {
            static N: AtomicU64 = AtomicU64::new(0);
            let id = N.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("maguro-disp-{label}-{id}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            clear_tree(&self.0);
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn clear_tree(path: &Path) {
        let _ = set_normal(path);
        let Ok(read) = fs::read_dir(path) else { return };
        for entry in read.flatten() {
            let child = entry.path();
            if child.is_dir() {
                clear_tree(&child);
            } else {
                let _ = set_normal(&child);
            }
        }
    }

    fn set_normal(path: &Path) -> bool {
        set_attr(path, FILE_ATTRIBUTE_NORMAL)
    }

    fn set_attr(path: &Path, attr: windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES) -> bool {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        unsafe { SetFileAttributesW(PCWSTR(wide.as_ptr()), attr).is_ok() }
    }

    fn write_ini(folder: &Path, line: &str) {
        let ini = folder.join("desktop.ini");
        let text = format!("[.ShellClassInfo]\r\nLocalizedResourceName={line}\r\n");
        let mut bytes = vec![0xFF, 0xFE];
        for unit in text.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        fs::write(&ini, bytes).unwrap();
        assert!(set_attr(&ini, FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM));
    }

    fn shown(listing: &Listing, display: &DisplayNames, index: usize) -> String {
        display.text(listing, index)
    }

    #[test]
    fn extension_rules_follow_the_shell_flags() {
        let lnk = read_flags(".lnk");
        let url = read_flags(".url");
        assert!(lnk.never && lnk.known, "{lnk:?}");
        assert!(url.never && url.known, "{url:?}");
        let txt = read_flags(".txt");
        assert!(txt.known && !txt.never, "{txt:?}");
        let unknown = read_flags(".zzq-maguro-not-a-type");
        assert!(!unknown.known && !unknown.never, "{unknown:?}");

        let mut listing = Listing::new();
        listing.push_synthetic("link.lnk", 1, 1, false);
        listing.push_synthetic("web.url", 1, 1, false);
        listing.push_synthetic("x.LNK", 1, 1, false);
        listing.push_synthetic("a.txt", 1, 1, false);
        listing.push_synthetic("note.zzq", 1, 1, false);
        listing.push_synthetic("folder.txt", 1, 0, true);
        listing.push_synthetic(".gitignore", 1, 1, false);
        let on = build(Path::new(""), &listing, true);
        assert_eq!(shown(&listing, &on, 0), "link");
        assert_eq!(shown(&listing, &on, 1), "web");
        assert_eq!(shown(&listing, &on, 2), "x");
        assert_eq!(shown(&listing, &on, 3), "a.txt");
        assert_eq!(shown(&listing, &on, 4), "note.zzq");
        assert_eq!(shown(&listing, &on, 5), "folder.txt");
        assert_eq!(shown(&listing, &on, 6), ".gitignore");
        let off = build(Path::new(""), &listing, false);
        assert_eq!(shown(&listing, &off, 0), "link");
        assert_eq!(shown(&listing, &off, 3), "a");
        assert_eq!(shown(&listing, &off, 4), "note.zzq");
        assert_eq!(shown(&listing, &off, 5), "folder.txt");
        assert_eq!(shown(&listing, &off, 6), ".gitignore");
        assert_eq!(listing.name(0).as_deref(), Some("link.lnk"));
    }

    #[test]
    fn localized_folder_name_comes_from_desktop_ini() {
        let temp = Temp::new("loc");
        let plain = temp.path().join("rawdir");
        let resource = temp.path().join("rawres");
        let unmarked = temp.path().join("rawplain");
        fs::create_dir(&plain).unwrap();
        fs::create_dir(&resource).unwrap();
        fs::create_dir(&unmarked).unwrap();
        write_ini(&plain, "ProbeLabel");
        write_ini(&resource, r"@%SystemRoot%\system32\shell32.dll,-21770");
        write_ini(&unmarked, "ShouldNotShow");
        assert!(set_attr(&plain, FILE_ATTRIBUTE_SYSTEM));
        assert!(set_attr(&resource, FILE_ATTRIBUTE_SYSTEM));

        let mut listing = Listing::new();
        listing.push_synthetic("rawdir", 1, 0, true);
        listing.push_synthetic("rawres", 1, 0, true);
        listing.push_synthetic("rawplain", 1, 0, true);
        listing.push_synthetic("a.txt", 1, 1, false);
        let display = build(temp.path(), &listing, true);
        assert_eq!(shown(&listing, &display, 0), "ProbeLabel");
        let resource_name = shown(&listing, &display, 1);
        assert_ne!(resource_name, "rawres", "{resource_name}");
        assert!(!resource_name.is_empty());
        assert!(!resource_name.to_ascii_lowercase().contains(".dll"), "{resource_name}");
        assert_eq!(shown(&listing, &display, 2), "rawplain");
        assert_eq!(shown(&listing, &display, 3), "a.txt");
        assert_eq!(listing.name(0).as_deref(), Some("rawdir"));
    }

    #[test]
    fn hide_extension_never_strips_a_folder_or_an_unknown_type() {
        let known = ExtFlags { never: false, always: false, known: true };
        let never = ExtFlags { never: true, always: false, known: true };
        let always = ExtFlags { never: false, always: true, known: true };
        let unknown = ExtFlags::plain();
        let name: Vec<u16> = "a.txt".encode_utf16().collect();
        assert_eq!(String::from_utf16_lossy(file_shown(&name, true, known)), "a.txt");
        assert_eq!(String::from_utf16_lossy(file_shown(&name, false, known)), "a");
        assert_eq!(String::from_utf16_lossy(file_shown(&name, true, never)), "a");
        assert_eq!(String::from_utf16_lossy(file_shown(&name, false, always)), "a.txt");
        assert_eq!(String::from_utf16_lossy(file_shown(&name, false, unknown)), "a.txt");
    }
}
