//! Windows shell icons for the drawn list.
//!
//! The UI thread never calls `SHGetFileInfoW`. A two-thread pool resolves an
//! image-list index, then the pixels. Extension icons are cached for the
//! process. A row paints the generic shell placeholder until those pixels exist,
//! and an arrival invalidates only the rows that show that icon.
//!
//! `.dll` is not per file. On this machine `kernel32.dll`, `shell32.dll`, and
//! `imageres.dll` share the `.dll` image-list index. Explorer's Type column
//! stays the extension name from [`super::model::shared_ext`]; this module does
//! not call `AssocQueryStringW`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Condvar, Mutex, Once, OnceLock};
use std::time::Duration;

use windows::core::HSTRING;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetObjectW, SelectObject, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HGDIOBJ,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, DrawIconEx, GetIconInfo, PostMessageW, DI_NORMAL, HICON, ICONINFO};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_PINNED, FILE_ATTRIBUTE_READONLY,
    FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_SYSTEM, FILE_ATTRIBUTE_UNPINNED, FILE_FLAGS_AND_ATTRIBUTES,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Controls::{IImageList, ILD_TRANSPARENT};
use windows::Win32::UI::Shell::{
    SHGetFileInfoW, SHGetImageList, SHFILEINFOW, SHGFI_ICON, SHGFI_OVERLAYINDEX, SHGFI_SYSICONINDEX, SHGFI_TYPENAME, SHGFI_USEFILEATTRIBUTES, SHIL_EXTRALARGE, SHIL_LARGE,
    SHIL_SMALL,
};

/// `SHIL_JUMBO`. The windows binding this crate uses does not name it; the value is 4.
const SHIL_JUMBO: i32 = 4;

use super::enumerate::assert_not_ui_thread;
use super::model::shared_ext;

/// Current-generation bitmap cap. The older generation is dropped whole when this or [`BYTE_CAP`] is hit.
pub(crate) const ITEM_CAP: usize = 512;
/// Premultiplied BGRA bytes kept across both generations.
/// A 16 px icon is 1 KiB. A 256 px jumbo icon is 256 KiB, so one extra-large
/// viewport plus the prefetch band of distinct files is several megabytes.
/// 24 MiB holds about 90 jumbo icons before the older generation is dropped.
/// The current generation is kept even when it alone is over this cap.
pub(crate) const BYTE_CAP: usize = 24 * 1024 * 1024;
/// Explorer draws hidden icons faded. Half opacity in the Direct2D draw.
pub(crate) const GHOST_OPACITY: f32 = 0.5;

/// One ghost level for a hidden row, a cut row, or both. Hidden and cut do not stack.
pub(crate) fn icon_opacity(hidden: bool, cut: bool) -> f32 {
    if hidden || cut { GHOST_OPACITY } else { 1.0 }
}

const CLOUD_ATTR: u32 = FILE_ATTRIBUTE_OFFLINE.0
    | FILE_ATTRIBUTE_PINNED.0
    | FILE_ATTRIBUTE_UNPINNED.0
    | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0
    | FILE_ATTRIBUTE_RECALL_ON_OPEN.0;
const CUSTOM_DIR: u32 = FILE_ATTRIBUTE_READONLY.0 | FILE_ATTRIBUTE_SYSTEM.0;

pub(crate) const WM_NATIVE_ICON: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 142;

/// Which image list supplies the source pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ImageListKind {
    Small,
    Large,
    Extra,
    Jumbo,
}

/// Sizes reported by the system image lists, in pixels.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ListSizes {
    pub small: u32,
    pub large: u32,
    pub extra: u32,
    pub jumbo: u32,
}

/// Extension cache, or one lookup of the real path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scope {
    Extension,
    File,
}

/// System image list index plus the overlay slot (0 means none).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct IconId {
    pub index: i32,
    pub overlay: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    Icon(IconId),
    Absent,
}

/// What the UI thread can draw without calling the shell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IconState {
    /// Not resolved yet. Draw the generic placeholder.
    Missing,
    /// The shell had no icon, or the raster failed. The placeholder stays.
    Settled,
    /// Index is known. Pixels are still on the worker.
    Pending(IconId),
    /// Premultiplied pixels are cached.
    Ready(IconId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Work {
    Ext { key: String, probe: String, attr: u32 },
    Path { path: String },
    Raster { index: i32, overlay: u8, shared: bool },
    Cloud { mask: u32, path: String },
}

impl Work {
    fn dedup(&self, px: u32) -> String {
        match self {
            Work::Ext { key, .. } => format!("e:{key}"),
            Work::Path { path } => format!("p:{}", path.to_ascii_lowercase()),
            Work::Raster { index, overlay, .. } => format!("r:{index}:{overlay}:{px}"),
            Work::Cloud { mask, .. } => format!("c:{mask}"),
        }
    }

    fn shared(&self) -> bool {
        match self {
            Work::Ext { .. } | Work::Cloud { .. } => true,
            Work::Path { .. } => false,
            Work::Raster { shared, .. } => *shared,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Decision {
    /// Index and pixels are both cached, or the lookup is already known to have failed.
    pub hit: bool,
    pub work: Vec<Work>,
}

pub(crate) struct RowAsk {
    pub row: u32,
    pub name: String,
    pub attrs: u32,
    pub link: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Arrival {
    pub hwnd: isize,
    pub gen: u64,
    pub index: i32,
    pub overlay: u8,
    pub px: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct IconStats {
    pub queued: u64,
    pub resolved: u64,
    pub dropped: u64,
    pub hits: u64,
    pub pixel_bytes: usize,
    pub entries: usize,
    pub hot: usize,
    pub cold: usize,
    pub index_entries: usize,
    /// Jobs still waiting. Not the lifetime queued count.
    pub queue_len: usize,
}

/// Icon edge at this window DPI. 16 px at 96, 20 at 120, 24 at 144, 32 at 192.
pub(crate) fn icon_px(dpi: i32) -> u32 {
    let dpi = dpi.max(96) as u32;
    (16 * dpi / 96).max(1)
}

/// Exact list size wins. Otherwise the smallest list that is larger than `target`.
#[cfg(test)]
pub(crate) fn choose_list(target: u32, sizes: ListSizes) -> (ImageListKind, u32) {
    let options = [
        (ImageListKind::Small, sizes.small),
        (ImageListKind::Large, sizes.large),
        (ImageListKind::Extra, sizes.extra),
        (ImageListKind::Jumbo, sizes.jumbo),
    ];
    let live: Vec<_> = options.into_iter().filter(|(_, px)| *px > 0).collect();
    if let Some(hit) = live.iter().copied().find(|(_, px)| *px == target) {
        return hit;
    }
    if let Some(hit) = live.iter().copied().filter(|(_, px)| *px > target).min_by_key(|(_, px)| *px) {
        return hit;
    }
    live.into_iter().max_by_key(|(_, px)| *px).unwrap_or((ImageListKind::Small, target.max(1)))
}

pub(crate) fn is_hidden(attrs: u32) -> bool {
    attrs & FILE_ATTRIBUTE_HIDDEN.0 != 0
}

pub(crate) fn cloud_mask(attrs: u32) -> u32 {
    attrs & CLOUD_ATTR
}

/// Per-file when the icon depends on this file. `.dll` stays on the extension: Explorer uses one icon.
pub(crate) fn scope_for(name: &str, attrs: u32, link: bool) -> Scope {
    if link {
        return Scope::File;
    }
    let dir = attrs & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
    if dir {
        return if attrs & CUSTOM_DIR != 0 { Scope::File } else { Scope::Extension };
    }
    match bare_ext(name) {
        Some(ext) if per_file_ext(&ext) => Scope::File,
        _ => Scope::Extension,
    }
}

fn per_file_ext(ext: &str) -> bool {
    matches!(ext, "exe" | "lnk" | "ico" | "url" | "cur" | "ani" | "scr" | "msc" | "appref-ms")
}

fn bare_ext(name: &str) -> Option<String> {
    shared_ext(name).map(|ext| ext.trim_start_matches('.').to_string())
}

/// Straight BGRA to premultiplied BGRA. Alpha 0 clears the colour channels.
pub(crate) fn premultiply_bgra(pixels: &mut [u8]) {
    for px in pixels.chunks_exact_mut(4) {
        let a = px[3] as u16;
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
            continue;
        }
        if a == 255 {
            continue;
        }
        px[0] = (px[0] as u16 * a / 255) as u8;
        px[1] = (px[1] as u16 * a / 255) as u8;
        px[2] = (px[2] as u16 * a / 255) as u8;
    }
}

/// Area-average downscale, or a bilinear upscale when the destination is larger.
pub(crate) fn downscale_bgra(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return Vec::new();
    }
    if sw == dw && sh == dh {
        return src.to_vec();
    }
    if dw > sw || dh > sh {
        return bilinear(src, sw, sh, dw, dh);
    }
    let mut dst = vec![0u8; (dw * dh * 4) as usize];
    for y in 0..dh {
        let y0 = y * sh / dh;
        let y1 = ((y + 1) * sh / dh).max(y0 + 1).min(sh);
        for x in 0..dw {
            let x0 = x * sw / dw;
            let x1 = ((x + 1) * sw / dw).max(x0 + 1).min(sw);
            let mut acc = [0u32; 4];
            let mut n = 0u32;
            for yy in y0..y1 {
                for xx in x0..x1 {
                    let i = ((yy * sw + xx) * 4) as usize;
                    if i + 3 >= src.len() {
                        continue;
                    }
                    for c in 0..4 {
                        acc[c] += src[i + c] as u32;
                    }
                    n += 1;
                }
            }
            let o = ((y * dw + x) * 4) as usize;
            if n > 0 {
                for c in 0..4 {
                    dst[o + c] = (acc[c] / n) as u8;
                }
            }
        }
    }
    dst
}

fn bilinear(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    let mut dst = vec![0u8; (dw * dh * 4) as usize];
    let max_x = sw.saturating_sub(1);
    let max_y = sh.saturating_sub(1);
    for y in 0..dh {
        let fy = if dh <= 1 { 0.0 } else { y as f32 * max_y as f32 / (dh - 1) as f32 };
        let y0 = (fy as u32).min(max_y);
        let y1 = (y0 + 1).min(max_y);
        let ty = fy - y0 as f32;
        for x in 0..dw {
            let fx = if dw <= 1 { 0.0 } else { x as f32 * max_x as f32 / (dw - 1) as f32 };
            let x0 = (fx as u32).min(max_x);
            let x1 = (x0 + 1).min(max_x);
            let tx = fx - x0 as f32;
            let o = ((y * dw + x) * 4) as usize;
            for c in 0..4 {
                let p00 = sample(src, sw, x0, y0, c);
                let p10 = sample(src, sw, x1, y0, c);
                let p01 = sample(src, sw, x0, y1, c);
                let p11 = sample(src, sw, x1, y1, c);
                let top = p00 as f32 + (p10 as f32 - p00 as f32) * tx;
                let bot = p01 as f32 + (p11 as f32 - p01 as f32) * tx;
                dst[o + c] = (top + (bot - top) * ty).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    dst
}

fn sample(src: &[u8], sw: u32, x: u32, y: u32, c: usize) -> u8 {
    let i = ((y * sw + x) * 4) as usize + c;
    src.get(i).copied().unwrap_or(0)
}

pub(crate) fn child_path(dir: &str, name: &str) -> String {
    let dir = dir.trim_end_matches(['\\', '/']);
    let joined = if dir.is_empty() {
        name.to_string()
    } else if dir.ends_with(':') {
        format!("{dir}\\{name}")
    } else {
        format!("{dir}\\{name}")
    };
    long_path(&joined)
}

fn long_path(path: &str) -> String {
    if path.starts_with(r"\\?\") {
        return path.to_string();
    }
    if path.encode_utf16().count() < 248 {
        return path.to_string();
    }
    if let Some(rest) = path.strip_prefix(r"\\") {
        format!(r"\\?\UNC\{rest}")
    } else {
        format!(r"\\?\{path}")
    }
}

fn ext_probe(name: &str, attrs: u32) -> (String, String, u32) {
    if attrs & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
        return ("dir".to_string(), "folder".to_string(), FILE_ATTRIBUTE_DIRECTORY.0);
    }
    match shared_ext(name) {
        Some(ext) => {
            let probe = ext.clone();
            (ext, probe, FILE_ATTRIBUTE_NORMAL.0)
        }
        None => ("file".to_string(), "file".to_string(), FILE_ATTRIBUTE_NORMAL.0),
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct IndexCache {
    ext: HashMap<String, Slot>,
    path: HashMap<String, Slot>,
    cloud: HashMap<u32, u8>,
}

impl IndexCache {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn insert_ext(&mut self, key: String, slot: Slot) {
        self.ext.insert(key, slot);
    }

    fn insert_path(&mut self, key: String, slot: Slot) {
        self.path.insert(key, slot);
    }

    fn forget_path(&mut self, key: &str) {
        self.path.remove(key);
    }

    fn insert_cloud(&mut self, mask: u32, overlay: u8) {
        self.cloud.insert(mask, overlay);
    }

    pub(crate) fn len_entries(&self) -> usize {
        self.ext.len() + self.path.len() + self.cloud.len()
    }
}

struct PixelEntry {
    pixels: Option<Vec<u8>>,
    small: bool,
    gen: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct PixelKey {
    index: i32,
    overlay: u8,
    px: u32,
}

pub(crate) struct PixelCache {
    map: HashMap<PixelKey, PixelEntry>,
    gen: u64,
    bytes: usize,
}

impl PixelCache {
    pub(crate) fn new() -> Self {
        Self { map: HashMap::new(), gen: 1, bytes: 0 }
    }

    pub(crate) fn bump(&mut self) {
        self.gen = self.gen.wrapping_add(1).max(1);
    }

    fn key(index: i32, overlay: u8, px: u32) -> PixelKey {
        PixelKey { index, overlay, px }
    }

    /// `Some(true)` pixels, `Some(false)` a failed raster, `None` missing.
    fn view(&mut self, index: i32, overlay: u8, px: u32) -> Option<bool> {
        let key = Self::key(index, overlay, px);
        let gen = self.gen;
        let entry = self.map.get_mut(&key)?;
        entry.gen = gen;
        Some(entry.pixels.is_some())
    }

    fn insert_ready(&mut self, index: i32, overlay: u8, px: u32, pixels: Vec<u8>, small: bool) {
        self.insert(index, overlay, px, Some(pixels), small);
    }

    fn insert_failed(&mut self, index: i32, overlay: u8, px: u32) {
        self.insert(index, overlay, px, None, false);
    }

    fn insert(&mut self, index: i32, overlay: u8, px: u32, pixels: Option<Vec<u8>>, small: bool) {
        let key = Self::key(index, overlay, px);
        let add = pixels.as_ref().map(|buf| buf.len()).unwrap_or(0);
        if let Some(old) = self.map.insert(key, PixelEntry { pixels, small, gen: self.gen }) {
            self.bytes = self.bytes.saturating_sub(old.pixels.as_ref().map(|buf| buf.len()).unwrap_or(0));
        }
        self.bytes += add;
        self.evict();
    }

    /// The cached small-glyph flag. `None` when missing or the raster failed.
    /// Does not touch the generation.
    fn small(&self, index: i32, overlay: u8, px: u32) -> Option<bool> {
        let entry = self.map.get(&Self::key(index, overlay, px))?;
        entry.pixels.as_ref()?;
        Some(entry.small)
    }

    fn evict(&mut self) {
        if self.map.len() <= ITEM_CAP && self.bytes <= BYTE_CAP {
            return;
        }
        let gen = self.gen;
        self.map.retain(|_, entry| entry.gen == gen);
        self.bytes = self.map.values().map(|entry| entry.pixels.as_ref().map(|buf| buf.len()).unwrap_or(0)).sum();
    }

    fn copy(&mut self, index: i32, overlay: u8, px: u32) -> Option<Vec<u8>> {
        let key = Self::key(index, overlay, px);
        let gen = self.gen;
        let entry = self.map.get_mut(&key)?;
        entry.gen = gen;
        entry.pixels.clone()
    }

    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }

    pub(crate) fn len(&self) -> usize {
        self.map.len()
    }

    pub(crate) fn hot(&self) -> usize {
        self.map.values().filter(|entry| entry.gen == self.gen).count()
    }

    pub(crate) fn cold(&self) -> usize {
        self.len().saturating_sub(self.hot())
    }
}

impl Default for PixelCache {
    fn default() -> Self {
        Self::new()
    }
}

/// What to resolve for one row. No shell calls.
pub(crate) fn decide(index: &IndexCache, pixels: &mut PixelCache, name: &str, attrs: u32, link: bool, dir_path: &str, px: u32) -> Decision {
    let mut work = Vec::new();
    let mask = cloud_mask(attrs);
    match scope_for(name, attrs, link) {
        Scope::Extension => {
            let (key, probe, attr) = ext_probe(name, attrs);
            match index.ext.get(&key).copied() {
                Some(Slot::Absent) => Decision { hit: true, work },
                Some(Slot::Icon(id)) => {
                    let overlay = cloud_overlay(index, id.overlay, mask);
                    match pixels.view(id.index, overlay, px) {
                        Some(_) => {}
                        None => work.push(Work::Raster { index: id.index, overlay, shared: true }),
                    }
                    if mask != 0 && !index.cloud.contains_key(&mask) {
                        work.push(Work::Cloud { mask, path: child_path(dir_path, name) });
                    }
                    Decision { hit: work.iter().all(|item| matches!(item, Work::Cloud { .. })), work }
                }
                None => {
                    work.push(Work::Ext { key, probe, attr });
                    if mask != 0 && !index.cloud.contains_key(&mask) {
                        work.push(Work::Cloud { mask, path: child_path(dir_path, name) });
                    }
                    Decision { hit: false, work }
                }
            }
        }
        Scope::File => {
            let path = child_path(dir_path, name);
            let key = path.to_ascii_lowercase();
            match index.path.get(&key).copied() {
                Some(Slot::Absent) => Decision { hit: true, work },
                Some(Slot::Icon(id)) => {
                    if pixels.view(id.index, id.overlay, px).is_none() {
                        work.push(Work::Raster { index: id.index, overlay: id.overlay, shared: false });
                    }
                    Decision { hit: work.is_empty(), work }
                }
                None => {
                    work.push(Work::Path { path });
                    Decision { hit: false, work }
                }
            }
        }
    }
}

fn decide_row(rt: &mut Runtime, name: &str, attrs: u32, link: bool, dir_path: &str, px: u32) -> Decision {
    decide(&rt.index, &mut rt.pixels, name, attrs, link, dir_path, px)
}

fn cloud_overlay(index: &IndexCache, base: u8, mask: u32) -> u8 {
    if mask == 0 {
        return base;
    }
    index.cloud.get(&mask).copied().filter(|overlay| *overlay != 0).unwrap_or(base)
}

struct Job {
    gen: u64,
    row: u32,
    px: u32,
    priority: u8,
    shared: bool,
    dedup: String,
    hwnd: isize,
    kind: Work,
}

pub(crate) struct Book {
    gen: u64,
    lo: u32,
    hi: u32,
    high: VecDeque<Job>,
    low: VecDeque<Job>,
    pending: HashSet<String>,
}

impl Book {
    pub(crate) fn new() -> Self {
        Self { gen: 0, lo: 0, hi: 0, high: VecDeque::new(), low: VecDeque::new(), pending: HashSet::new() }
    }

    pub(crate) fn set_window(&mut self, gen: u64, lo: u32, hi: u32) -> u64 {
        self.gen = gen;
        self.lo = lo;
        self.hi = hi;
        let mut dropped = 0;
        dropped += retain_queue(&mut self.high, &mut self.pending, gen, lo, hi);
        dropped += retain_queue(&mut self.low, &mut self.pending, gen, lo, hi);
        dropped
    }

    fn enqueue(&mut self, job: Job) -> bool {
        if job.gen != self.gen || job.row < self.lo || job.row >= self.hi {
            return false;
        }
        if !self.pending.insert(job.dedup.clone()) {
            return false;
        }
        if job.priority == 0 {
            self.high.push_back(job);
        } else {
            self.low.push_back(job);
        }
        true
    }

    fn pop(&mut self) -> (Option<Job>, u64) {
        let mut dropped = 0u64;
        loop {
            let Some(job) = self.high.pop_front().or_else(|| self.low.pop_front()) else {
                return (None, dropped);
            };
            self.pending.remove(&job.dedup);
            if job.gen != self.gen || job.row < self.lo || job.row >= self.hi {
                dropped += 1;
                continue;
            }
            return (Some(job), dropped);
        }
    }

    fn len(&self) -> usize {
        self.high.len() + self.low.len()
    }

    fn drop_paths(&mut self, keys: &[String]) -> u64 {
        let mut dropped = 0;
        dropped += drop_paths_in(&mut self.high, &mut self.pending, keys);
        dropped += drop_paths_in(&mut self.low, &mut self.pending, keys);
        dropped
    }
}

fn drop_paths_in(queue: &mut VecDeque<Job>, pending: &mut HashSet<String>, keys: &[String]) -> u64 {
    let mut kept = VecDeque::new();
    let mut dropped = 0u64;
    while let Some(job) = queue.pop_front() {
        let hit = match &job.kind {
            Work::Path { path } => keys.iter().any(|key| path.eq_ignore_ascii_case(key)),
            _ => false,
        };
        if hit {
            pending.remove(&job.dedup);
            dropped += 1;
        } else {
            kept.push_back(job);
        }
    }
    *queue = kept;
    dropped
}

impl Default for Book {
    fn default() -> Self {
        Self::new()
    }
}

fn retain_queue(queue: &mut VecDeque<Job>, pending: &mut HashSet<String>, gen: u64, lo: u32, hi: u32) -> u64 {
    let mut kept = VecDeque::new();
    let mut dropped = 0u64;
    while let Some(job) = queue.pop_front() {
        if job.gen == gen && job.row >= lo && job.row < hi {
            kept.push_back(job);
        } else {
            pending.remove(&job.dedup);
            dropped += 1;
        }
    }
    *queue = kept;
    dropped
}

fn in_window(book: &Book, job_gen: u64, row: u32) -> bool {
    job_gen == book.gen && row >= book.lo && row < book.hi
}

struct Runtime {
    index: IndexCache,
    pixels: PixelCache,
    book: Book,
    arrivals: Vec<Arrival>,
    posted: HashSet<isize>,
    queued: u64,
    resolved: u64,
    dropped: u64,
    hits: u64,
}

fn runtime() -> std::sync::MutexGuard<'static, Runtime> {
    static RT: OnceLock<Mutex<Runtime>> = OnceLock::new();
    RT.get_or_init(|| {
        Mutex::new(Runtime {
            index: IndexCache::new(),
            pixels: PixelCache::new(),
            book: Book::new(),
            arrivals: Vec::new(),
            posted: HashSet::new(),
            queued: 0,
            resolved: 0,
            dropped: 0,
            hits: 0,
        })
    })
    .lock()
    .unwrap_or_else(|err| err.into_inner())
}

fn wake() -> &'static Condvar {
    static WAKE: OnceLock<Condvar> = OnceLock::new();
    WAKE.get_or_init(Condvar::new)
}

fn ensure_pool() {
    static START: Once = Once::new();
    START.call_once(|| {
        for i in 0..2 {
            let _ = std::thread::Builder::new().name(format!("maguro-icon-{i}")).spawn(worker);
        }
    });
}

/// Drop path-scoped icons and queued lookups for names that left the folder or changed.
pub(crate) fn forget(dir: &str, names: &[String]) {
    if names.is_empty() {
        return;
    }
    let keys: Vec<String> = names.iter().map(|name| child_path(dir, name).to_ascii_lowercase()).collect();
    let mut rt = runtime();
    for key in &keys {
        rt.index.forget_path(key);
    }
    rt.dropped += rt.book.drop_paths(&keys);
}

/// Drop queued work for the previous view. The next [`request`] sets the window.
pub(crate) fn retire(gen: u64) {
    let mut rt = runtime();
    let dropped = rt.book.set_window(gen, 0, 0);
    rt.dropped += dropped;
}

pub(crate) fn bump_pixel_generation() {
    runtime().pixels.bump();
}

pub(crate) fn request(hwnd: isize, gen: u64, dir: &str, asks: &[RowAsk], visible: (u32, u32), prefetch: (u32, u32), px: u32) {
    ensure_pool();
    let mut queued_any = false;
    {
        let mut rt = runtime();
        let dropped = rt.book.set_window(gen, prefetch.0, prefetch.1);
        rt.dropped += dropped;
        for ask in asks {
            let decision = decide_row(&mut rt, &ask.name, ask.attrs, ask.link, dir, px);
            if decision.hit {
                rt.hits += 1;
            }
            let priority = if ask.row >= visible.0 && ask.row < visible.1 { 0 } else { 1 };
            for work in decision.work {
                let job = Job {
                    gen,
                    row: ask.row,
                    px,
                    priority,
                    shared: work.shared(),
                    dedup: work.dedup(px),
                    hwnd,
                    kind: work,
                };
                if rt.book.enqueue(job) {
                    rt.queued += 1;
                    queued_any = true;
                }
            }
        }
    }
    if queued_any {
        wake().notify_all();
    }
}

pub(crate) fn lookup(dir: &str, name: &str, attrs: u32, link: bool, px: u32) -> IconState {
    let rt = runtime();
    lookup_in(&rt.index, &rt.pixels, dir, name, attrs, link, px)
}

fn lookup_in(index: &IndexCache, pixels: &PixelCache, dir: &str, name: &str, attrs: u32, link: bool, px: u32) -> IconState {
    let mask = cloud_mask(attrs);
    match scope_for(name, attrs, link) {
        Scope::Extension => {
            let (key, _, _) = ext_probe(name, attrs);
            match index.ext.get(&key).copied() {
                None => IconState::Missing,
                Some(Slot::Absent) => IconState::Settled,
                Some(Slot::Icon(id)) => pixel_state(pixels, IconId { index: id.index, overlay: cloud_overlay(index, id.overlay, mask) }, px),
            }
        }
        Scope::File => {
            let key = child_path(dir, name).to_ascii_lowercase();
            match index.path.get(&key).copied() {
                None => IconState::Missing,
                Some(Slot::Absent) => IconState::Settled,
                Some(Slot::Icon(id)) => pixel_state(pixels, id, px),
            }
        }
    }
}

fn pixel_state(pixels: &PixelCache, id: IconId, px: u32) -> IconState {
    match pixels.map.get(&PixelCache::key(id.index, id.overlay, px)) {
        None => IconState::Pending(id),
        Some(entry) if entry.pixels.is_some() => IconState::Ready(id),
        Some(_) => IconState::Settled,
    }
}

pub(crate) fn icon_settled(state: IconState) -> bool {
    matches!(state, IconState::Settled | IconState::Ready(_))
}

pub(crate) fn same_icon(state: IconState, index: i32, overlay: u8) -> bool {
    match state {
        IconState::Ready(id) | IconState::Pending(id) => id.index == index && id.overlay == overlay,
        _ => false,
    }
}

/// Touch the generation and return the premultiplied pixels. UI thread creates the bitmap from this.
pub(crate) fn copy_pixels(index: i32, overlay: u8, px: u32) -> Option<Vec<u8>> {
    runtime().pixels.copy(index, overlay, px)
}

/// Mark the icon seen in the current generation. False when the pixels are gone.
pub(crate) fn touch_pixels(index: i32, overlay: u8, px: u32) -> bool {
    runtime().pixels.view(index, overlay, px).unwrap_or(false)
}

/// Whether the cached base glyph is a small glyph centred in the `px` box.
/// `None` when the pixels are missing or the raster failed.
pub(crate) fn glyph_is_small(index: i32, overlay: u8, px: u32) -> Option<bool> {
    runtime().pixels.small(index, overlay, px)
}

pub(crate) fn drain(hwnd: isize, gen: u64) -> Vec<Arrival> {
    let mut rt = runtime();
    rt.posted.remove(&hwnd);
    let mut keep = Vec::new();
    let mut mine = Vec::new();
    for arrival in rt.arrivals.drain(..) {
        if arrival.hwnd == hwnd && arrival.gen == gen {
            mine.push(arrival);
        } else if arrival.hwnd == hwnd {
            // Stale generation for this window.
        } else {
            keep.push(arrival);
        }
    }
    let repost = keep.first().map(|arrival| arrival.hwnd);
    rt.arrivals = keep;
    if let Some(other) = repost {
        if rt.posted.insert(other) {
            post_icon(other);
        }
    }
    mine
}

pub(crate) fn stats() -> IconStats {
    let rt = runtime();
    IconStats {
        queued: rt.queued,
        resolved: rt.resolved,
        dropped: rt.dropped,
        hits: rt.hits,
        pixel_bytes: rt.pixels.bytes(),
        entries: rt.pixels.len(),
        hot: rt.pixels.hot(),
        cold: rt.pixels.cold(),
        index_entries: rt.index.len_entries(),
        queue_len: rt.book.len(),
    }
}

pub(crate) fn reset_stats() {
    let mut rt = runtime();
    rt.queued = 0;
    rt.resolved = 0;
    rt.dropped = 0;
    rt.hits = 0;
}

fn worker() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    loop {
        let job = wait_job();
        run_job(job);
    }
}

fn wait_job() -> Job {
    let mut rt = runtime();
    loop {
        let (job, dropped) = rt.book.pop();
        rt.dropped += dropped;
        if let Some(job) = job {
            return job;
        }
        let (guard, result) = wake().wait_timeout(rt, Duration::from_secs(60)).unwrap_or_else(|err| err.into_inner());
        rt = guard;
        if result.timed_out() {
            // The loop checks the queue again. An empty pool just waits.
        }
    }
}

fn run_job(job: Job) {
    if !still_wanted(&job) && !job.shared {
        runtime().dropped += 1;
        return;
    }
    match job.kind {
        Work::Ext { ref key, ref probe, attr } => {
            let found = shell_lookup(probe, attr, false);
            finish_index(&job, true, key.clone(), found);
        }
        Work::Path { ref path } => {
            if !still_wanted(&job) {
                runtime().dropped += 1;
                return;
            }
            let found = shell_lookup(path, 0, true);
            if !still_wanted(&job) {
                runtime().dropped += 1;
                return;
            }
            finish_index(&job, false, path.to_ascii_lowercase(), found);
        }
        Work::Raster { index, overlay, shared } => {
            if !still_wanted(&job) && !shared {
                runtime().dropped += 1;
                return;
            }
            let pixels = raster(index, overlay, job.px);
            let mut rt = runtime();
            if !still_in(&rt.book, &job) && !shared {
                rt.dropped += 1;
                return;
            }
            match pixels {
                Some((buf, small)) => rt.pixels.insert_ready(index, overlay, job.px, buf, small),
                None => rt.pixels.insert_failed(index, overlay, job.px),
            }
            rt.resolved += 1;
            let notify = still_in(&rt.book, &job) || shared;
            if notify {
                push_arrival(&mut rt, Arrival { hwnd: job.hwnd, gen: job.gen, index, overlay, px: job.px });
            }
        }
        Work::Cloud { mask, path } => {
            let found = shell_lookup(&path, 0, true);
            let mut rt = runtime();
            let overlay = found.map(|id| id.overlay).unwrap_or(0);
            rt.index.insert_cloud(mask, overlay);
            rt.resolved += 1;
            // index < 0 asks the UI to schedule again so the composited raster is queued.
            let notify = in_window(&rt.book, job.gen, job.row);
            if notify {
                push_arrival(&mut rt, Arrival { hwnd: job.hwnd, gen: job.gen, index: -1, overlay, px: job.px });
            }
        }
    }
}

fn finish_index(job: &Job, extension: bool, key: String, found: Option<IconId>) {
    let mut rt = runtime();
    let slot = match found {
        Some(id) => Slot::Icon(id),
        None => Slot::Absent,
    };
    if extension {
        rt.index.insert_ext(key, slot);
    } else {
        rt.index.insert_path(key, slot);
    }
    rt.resolved += 1;
    let Some(id) = found else { return };
    let overlay = id.overlay;
    let missing = rt.pixels.view(id.index, overlay, job.px).is_none();
    let notify = still_in(&rt.book, job) || extension;
    if missing {
        let work = Work::Raster { index: id.index, overlay, shared: extension };
        let follow = Job {
            gen: job.gen,
            row: job.row,
            px: job.px,
            priority: 0,
            shared: extension,
            dedup: work.dedup(job.px),
            hwnd: job.hwnd,
            kind: work,
        };
        if rt.book.enqueue(follow) {
            rt.queued += 1;
            drop(rt);
            wake().notify_all();
        }
    } else if notify {
        push_arrival(&mut rt, Arrival { hwnd: job.hwnd, gen: job.gen, index: id.index, overlay, px: job.px });
    }
}

fn still_wanted(job: &Job) -> bool {
    let rt = runtime();
    still_in(&rt.book, job)
}

fn still_in(book: &Book, job: &Job) -> bool {
    in_window(book, job.gen, job.row)
}

fn push_arrival(rt: &mut Runtime, arrival: Arrival) {
    let hwnd = arrival.hwnd;
    rt.arrivals.push(arrival);
    if hwnd != 0 && rt.posted.insert(hwnd) {
        post_icon(hwnd);
    }
}

fn post_icon(hwnd: isize) {
    unsafe {
        let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WM_NATIVE_ICON, windows::Win32::Foundation::WPARAM(0), windows::Win32::Foundation::LPARAM(0));
    }
}

/// `SHGetFileInfoW` and the system image list are process-wide. One call at a time.
fn shell_gate() -> &'static Mutex<()> {
    static GATE: OnceLock<Mutex<()>> = OnceLock::new();
    GATE.get_or_init(|| Mutex::new(()))
}

fn shell_lookup(path: &str, attr: u32, real: bool) -> Option<IconId> {
    assert_not_ui_thread();
    let _gate = shell_gate().lock().unwrap_or_else(|err| err.into_inner());
    unsafe {
        let wide = HSTRING::from(path);
        let mut info = SHFILEINFOW::default();
        let flags = if real {
            SHGFI_SYSICONINDEX | SHGFI_ICON | SHGFI_OVERLAYINDEX
        } else {
            SHGFI_SYSICONINDEX | SHGFI_USEFILEATTRIBUTES
        };
        let ret = SHGetFileInfoW(&wide, FILE_FLAGS_AND_ATTRIBUTES(attr), Some(&mut info), std::mem::size_of::<SHFILEINFOW>() as u32, flags);
        if !info.hIcon.is_invalid() {
            let _ = DestroyIcon(info.hIcon);
        }
        if ret == 0 {
            return None;
        }
        let raw = info.iIcon as u32;
        let index = (raw & 0x00FF_FFFF) as i32;
        let overlay = if real { (raw >> 24) as u8 } else { 0 };
        Some(IconId { index, overlay })
    }
}

/// Localized type name for a name that may not exist. `SHGFI_USEFILEATTRIBUTES`
/// keeps this off the disk. The same gate as icon lookup, because
/// `SHGetFileInfoW` is process-wide.
pub(crate) fn file_type_name(pseudo: &str) -> Option<String> {
    assert_not_ui_thread();
    let _gate = shell_gate().lock().unwrap_or_else(|err| err.into_inner());
    unsafe {
        let wide = HSTRING::from(pseudo);
        let mut info = SHFILEINFOW::default();
        let flags = SHGFI_TYPENAME | SHGFI_USEFILEATTRIBUTES;
        let ret = SHGetFileInfoW(
            &wide,
            FILE_FLAGS_AND_ATTRIBUTES(FILE_ATTRIBUTE_NORMAL.0),
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            flags,
        );
        if !info.hIcon.is_invalid() {
            let _ = DestroyIcon(info.hIcon);
        }
        if ret == 0 {
            return None;
        }
        let end = info.szTypeName.iter().position(|&unit| unit == 0).unwrap_or(info.szTypeName.len());
        let text = String::from_utf16_lossy(&info.szTypeName[..end]).trim().to_string();
        (!text.is_empty()).then_some(text)
    }
}

/// Real icon pixels, cropped to the non-transparent bounds. Never a stretched canvas.
struct Glyph {
    pixels: Vec<u8>,
    w: u32,
    h: u32,
    /// Edge of the square image-list canvas the crop came from.
    edge: u32,
    /// Where the crop sat inside that canvas.
    ox: u32,
    oy: u32,
}

impl Glyph {
    /// A glyph that is its own canvas, nothing cropped away.
    #[cfg(test)]
    fn plain(pixels: Vec<u8>, w: u32, h: u32) -> Self {
        Glyph { pixels, w, h, edge: w.max(h), ox: 0, oy: 0 }
    }

    fn real(&self) -> u32 {
        self.w.max(self.h)
    }
}

/// Where the cropped art lands inside the square `target` box: `(x, y, w, h)`.
///
/// Explorer scales the whole list canvas, so the transparent margin of a 256 px
/// jumbo icon shrinks with it. A canvas that already fits is centred at its real
/// size, margin included. Art that is smaller than the box inside a larger canvas
/// is a small glyph parked in a corner: only the art is centred, unscaled.
fn art_rect(glyph: &Glyph, target: u32) -> (u32, u32, u32, u32) {
    let edge = glyph.edge.max(1);
    if edge <= target {
        let off = (target - edge) / 2;
        return (off + glyph.ox, off + glyph.oy, glyph.w, glyph.h);
    }
    if glyph.real() < target {
        return ((target - glyph.w) / 2, (target - glyph.h) / 2, glyph.w, glyph.h);
    }
    let scale = |v: u32| (v * target + edge / 2) / edge;
    let (x0, y0) = (scale(glyph.ox), scale(glyph.oy));
    let (x1, y1) = (scale(glyph.ox + glyph.w), scale(glyph.oy + glyph.h));
    (x0, y0, (x1 - x0).max(1), (y1 - y0).max(1))
}

fn raster(index: i32, overlay: u8, target: u32) -> Option<(Vec<u8>, bool)> {
    assert_not_ui_thread();
    if target == 0 || index < 0 {
        return None;
    }
    let (base, over) = {
        let _gate = shell_gate().lock().unwrap_or_else(|err| err.into_inner());
        let base = best_glyph(index, target)?;
        let over = if overlay > 0 { best_overlay(overlay, target) } else { None };
        (base, over)
    };
    let small = is_small(&base, target);
    Some((compose(&base, over.as_ref(), target), small))
}

/// A small glyph is the real cropped base size, before `fit_down`, strictly
/// smaller than the target box. It is drawn unscaled and centred.
fn is_small(glyph: &Glyph, target: u32) -> bool {
    glyph.w.max(glyph.h) < target
}

/// Which glyph a `target` box draws from.
///
/// Up to the extra-large list the exact list wins, so a 16 px row icon is the
/// hand-drawn 16 px bitmap, not a blurred jumbo. Above that the largest real frame
/// wins. A jumbo slot that only holds a small glyph in the corner loses to the
/// smaller list that holds the same art on a tight canvas.
fn best_glyph(index: i32, target: u32) -> Option<Glyph> {
    let by_size = [ImageListKind::Small, ImageListKind::Large, ImageListKind::Extra];
    for kind in by_size {
        let Some(edge) = list_edge(kind) else { continue };
        if edge < target {
            continue;
        }
        if let Some(glyph) = glyph_from_list(kind, index) {
            if glyph.real() > 0 {
                return Some(glyph);
            }
        }
    }
    let order = [ImageListKind::Jumbo, ImageListKind::Extra, ImageListKind::Large, ImageListKind::Small];
    let mut best: Option<Glyph> = None;
    for kind in order {
        let Some(glyph) = glyph_from_list(kind, index) else { continue };
        let real = glyph.real();
        if real == 0 {
            continue;
        }
        let better = best.as_ref().is_none_or(|prev| real > prev.real() || (real == prev.real() && glyph.edge < prev.edge));
        if better {
            let enough = real >= target;
            best = Some(glyph);
            if enough {
                break;
            }
        }
    }
    best
}

fn best_overlay(slot: u8, target: u32) -> Option<Glyph> {
    let order = [ImageListKind::Jumbo, ImageListKind::Extra, ImageListKind::Large, ImageListKind::Small];
    let mut best: Option<Glyph> = None;
    for kind in order {
        let Some(list) = image_list(kind) else { continue };
        let Ok(ov_index) = (unsafe { list.GetOverlayImage(slot as i32) }) else { continue };
        let Some(glyph) = glyph_from_image(&list, ov_index, list_edge(kind).unwrap_or(0)) else { continue };
        let real = glyph.w.max(glyph.h);
        if real == 0 {
            continue;
        }
        let better = best.as_ref().is_none_or(|prev| real > prev.w.max(prev.h));
        if better {
            let enough = real >= target / 2;
            best = Some(glyph);
            if enough {
                break;
            }
        }
    }
    best
}

fn glyph_from_list(kind: ImageListKind, index: i32) -> Option<Glyph> {
    let list = image_list(kind)?;
    let edge = list_edge(kind).unwrap_or(0);
    glyph_from_image(&list, index, edge)
}

fn glyph_from_image(list: &IImageList, index: i32, edge: u32) -> Option<Glyph> {
    if edge == 0 || index < 0 {
        return None;
    }
    let icon = unsafe { list.GetIcon(index, ILD_TRANSPARENT.0).ok()? };
    let native = hicon_edge(icon).unwrap_or(edge).max(1);
    let mut raw = hicon_straight(icon, native)?;
    unsafe { let _ = DestroyIcon(icon); }
    premultiply_bgra(&mut raw);
    crop_glyph(&raw, native, native)
}

fn hicon_edge(icon: HICON) -> Option<u32> {
    let mut info = ICONINFO::default();
    unsafe { GetIconInfo(icon, &mut info).ok()? };
    let color = info.hbmColor;
    let mask = info.hbmMask;
    let bmp = if color.is_invalid() { mask } else { color };
    let mut bm = BITMAP::default();
    let n = unsafe { GetObjectW(HGDIOBJ(bmp.0), std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as _)) };
    if !color.is_invalid() {
        let _ = unsafe { DeleteObject(HGDIOBJ(color.0)) };
    }
    if !mask.is_invalid() {
        let _ = unsafe { DeleteObject(HGDIOBJ(mask.0)) };
    }
    (n != 0 && bm.bmWidth > 0).then_some(bm.bmWidth.unsigned_abs().max(bm.bmHeight.unsigned_abs()))
}

fn crop_glyph(pixels: &[u8], width: u32, height: u32) -> Option<Glyph> {
    let (x0, y0, x1, y1) = opaque_bounds(pixels, width, height)?;
    let w = x1.saturating_sub(x0);
    let h = y1.saturating_sub(y0);
    if w == 0 || h == 0 {
        return None;
    }
    let mut out = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        let src = (((y0 + y) * width + x0) * 4) as usize;
        let dst = (y * w * 4) as usize;
        let n = (w * 4) as usize;
        if src + n <= pixels.len() && dst + n <= out.len() {
            out[dst..dst + n].copy_from_slice(&pixels[src..src + n]);
        }
    }
    Some(Glyph { pixels: out, w, h, edge: width.max(height), ox: x0, oy: y0 })
}

/// Square `target` canvas. A glyph that fits is placed at its real size, a larger one is area-averaged down
/// with its canvas margin (`art_rect`). It is never scaled up. The shortcut overlay sits inside that box, bottom-left.
/// Small icons keep a badge near half the icon. Larger icons stay near a quarter, which is how Explorer draws them.
fn compose(base: &Glyph, overlay: Option<&Glyph>, target: u32) -> Vec<u8> {
    let mut canvas = vec![0u8; (target.max(1) * target.max(1) * 4) as usize];
    if target == 0 {
        return canvas;
    }
    let (x, y, bw, bh) = art_rect(base, target);
    if bw == 0 || bh == 0 {
        return canvas;
    }
    let base_px = if (bw, bh) == (base.w, base.h) { base.pixels.clone() } else { downscale_bgra(&base.pixels, base.w, base.h, bw, bh) };
    blit_over(&mut canvas, target, &base_px, bw, bh, x as i32, y as i32);
    if let Some(overlay) = overlay {
        let max_edge = overlay_cap(bw.min(bh));
        let (ow, oh, ov_px) = fit_down(overlay, max_edge);
        if ow > 0 && oh > 0 {
            let ox = x as i32;
            let oy = y as i32 + bh as i32 - oh as i32;
            blit_over(&mut canvas, target, &ov_px, ow, oh, ox, oy);
        }
    }
    canvas
}

/// Explorer's shortcut badge is about half of a 16 px icon and about a quarter of a large one.
fn overlay_cap(icon: u32) -> u32 {
    if icon <= 32 { (icon / 2).max(1) } else { (icon / 4).max(1) }
}

/// Scale down so the longer side is at most `max_edge`. A smaller glyph is unchanged.
fn fit_down(glyph: &Glyph, max_edge: u32) -> (u32, u32, Vec<u8>) {
    let max_edge = max_edge.max(1);
    let real = glyph.w.max(glyph.h).max(1);
    if real <= max_edge {
        return (glyph.w, glyph.h, glyph.pixels.clone());
    }
    let w = (glyph.w * max_edge / real).max(1);
    let h = (glyph.h * max_edge / real).max(1);
    let pixels = downscale_bgra(&glyph.pixels, glyph.w, glyph.h, w, h);
    (w, h, pixels)
}

fn opaque_bounds(pixels: &[u8], width: u32, height: u32) -> Option<(u32, u32, u32, u32)> {
    let mut min_x = width;
    let mut min_y = height;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    let mut any = false;
    for y in 0..height {
        for x in 0..width {
            let i = ((y * width + x) * 4 + 3) as usize;
            if pixels.get(i).copied().unwrap_or(0) > 16 {
                any = true;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x + 1);
                max_y = max_y.max(y + 1);
            }
        }
    }
    any.then_some((min_x, min_y, max_x, max_y))
}

fn blit_over(dst: &mut [u8], dst_w: u32, src: &[u8], sw: u32, sh: u32, x: i32, y: i32) {
    for row in 0..sh {
        let dy = y + row as i32;
        if dy < 0 || dy >= dst_w as i32 {
            continue;
        }
        for col in 0..sw {
            let dx = x + col as i32;
            if dx < 0 || dx >= dst_w as i32 {
                continue;
            }
            let si = ((row * sw + col) * 4) as usize;
            let di = ((dy as u32 * dst_w + dx as u32) * 4) as usize;
            if si + 3 >= src.len() || di + 3 >= dst.len() {
                continue;
            }
            let inv = 255 - src[si + 3] as u32;
            for c in 0..4 {
                dst[di + c] = (src[si + c] as u32 + dst[di + c] as u32 * inv / 255) as u8;
            }
        }
    }
}

fn list_edge(kind: ImageListKind) -> Option<u32> {
    let list = image_list(kind)?;
    let mut cx = 0i32;
    let mut cy = 0i32;
    unsafe { list.GetIconSize(&mut cx, &mut cy).ok()? };
    let edge = cx.max(cy).max(0) as u32;
    (edge > 0).then_some(edge)
}

fn image_list(kind: ImageListKind) -> Option<IImageList> {
    let id = match kind {
        ImageListKind::Small => SHIL_SMALL as i32,
        ImageListKind::Large => SHIL_LARGE as i32,
        ImageListKind::Extra => SHIL_EXTRALARGE as i32,
        ImageListKind::Jumbo => SHIL_JUMBO,
    };
    unsafe { SHGetImageList(id).ok() }
}

fn hicon_straight(icon: HICON, px: u32) -> Option<Vec<u8>> {
    if icon.is_invalid() || px == 0 {
        return None;
    }
    let mut pixels = draw_icon(icon, px)?;
    if !pixels.chunks_exact(4).any(|p| p[3] != 0) {
        for p in pixels.chunks_exact_mut(4) {
            if p[0] | p[1] | p[2] != 0 {
                p[3] = 255;
            }
        }
    }
    Some(pixels)
}

fn draw_icon(icon: HICON, px: u32) -> Option<Vec<u8>> {
    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return None;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: px as i32,
                biHeight: -(px as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let Ok(dib) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(dc);
            return None;
        };
        let old = SelectObject(dc, dib.into());
        let _ = DrawIconEx(dc, 0, 0, icon, px as i32, px as i32, 0, None, DI_NORMAL);
        let n = (px * px * 4) as usize;
        let out = std::slice::from_raw_parts(bits as *const u8, n).to_vec();
        SelectObject(dc, old);
        let _ = DeleteObject(windows::Win32::Graphics::Gdi::HGDIOBJ(dib.0));
        let _ = DeleteDC(dc);
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic::{catch_unwind, AssertUnwindSafe};

    const FILE: u32 = FILE_ATTRIBUTE_NORMAL.0;
    const DIR: u32 = FILE_ATTRIBUTE_DIRECTORY.0;

    fn job(row: u32, priority: u8) -> Job {
        let kind = Work::Path { path: format!("row-{row}") };
        Job {
            gen: 1,
            row,
            px: 16,
            priority,
            shared: false,
            dedup: kind.dedup(16),
            hwnd: 0,
            kind,
        }
    }

    #[test]
    fn dpi_picks_the_shell_icon_edge() {
        assert_eq!(icon_px(96), 16);
        assert_eq!(icon_px(120), 20);
        assert_eq!(icon_px(144), 24);
        assert_eq!(icon_px(192), 32);
        assert_eq!(icon_px(0), 16);
    }

    #[test]
    fn size_choice_prefers_exact_then_the_next_larger_list() {
        let sizes = ListSizes { small: 16, large: 32, extra: 48, jumbo: 256 };
        assert_eq!(choose_list(16, sizes).0, ImageListKind::Small);
        assert_eq!(choose_list(20, sizes), (ImageListKind::Large, 32));
        assert_eq!(choose_list(24, sizes).0, ImageListKind::Large);
        assert_eq!(choose_list(32, sizes), (ImageListKind::Large, 32));
        assert_eq!(choose_list(40, sizes), (ImageListKind::Extra, 48));
        assert_eq!(choose_list(48, sizes), (ImageListKind::Extra, 48));
        assert_eq!(choose_list(96, sizes), (ImageListKind::Jumbo, 256));
        assert_eq!(choose_list(256, sizes), (ImageListKind::Jumbo, 256));
        assert_eq!(choose_list(384, sizes).0, ImageListKind::Jumbo);
    }

    #[test]
    fn a_small_glyph_stays_its_real_size_and_a_larger_one_scales_down() {
        let glyph = Glyph::plain(vec![10, 20, 30, 255, 10, 20, 30, 255, 10, 20, 30, 255, 10, 20, 30, 255], 2, 2);
        let placed = compose(&glyph, None, 8);
        assert_eq!(placed.len(), 8 * 8 * 4);
        let opaque = placed.chunks(4).filter(|p| p[3] > 16).count();
        assert_eq!(opaque, 4, "the 2 px glyph is not scaled up");
        assert_eq!(placed[(3 * 8 + 3) * 4 + 3], 255, "it sits in the centre");
        assert_eq!(placed[3], 0, "the corner of the box stays empty");
        let mut big_px = vec![0u8; 4 * 4 * 4];
        for px in big_px.chunks_exact_mut(4) {
            px.copy_from_slice(&[9, 8, 7, 255]);
        }
        let big = Glyph::plain(big_px, 4, 4);
        let down = compose(&big, None, 2);
        assert_eq!(down.chunks(4).filter(|p| p[3] > 16).count(), 4);
        let mut arrow = vec![0u8; 6 * 6 * 4];
        for px in arrow.chunks_exact_mut(4) {
            px.copy_from_slice(&[1, 2, 3, 255]);
        }
        let overlay = Glyph::plain(arrow, 6, 6);
        let with_badge = compose(&big, Some(&overlay), 8);
        // Icon is 4 px centred at (2, 2). A small icon's badge is half of that (2 px), inside the icon.
        let badge = (4 * 8 + 2) * 4;
        assert!(with_badge[badge + 3] > 16, "badge sits at the icon's bottom-left");
        assert_eq!(with_badge[(2 * 8 + 2) * 4], 9, "the top of the icon stays the base glyph");
        assert_eq!(with_badge[(6 * 8 + 2) * 4 + 3], 0, "the badge does not spill under the icon");
        let mut huge_px = vec![0u8; 64 * 64 * 4];
        for px in huge_px.chunks_exact_mut(4) {
            px.copy_from_slice(&[9, 8, 7, 255]);
        }
        let huge = Glyph::plain(huge_px, 64, 64);
        let mut plate = vec![0u8; 40 * 40 * 4];
        for px in plate.chunks_exact_mut(4) {
            px.copy_from_slice(&[1, 2, 3, 255]);
        }
        let plate = Glyph::plain(plate, 40, 40);
        let large = compose(&huge, Some(&plate), 64);
        assert_eq!(large[(63 * 64) * 4], 1, "the badge reaches the icon's bottom-left");
        assert_eq!(large[(48 * 64) * 4], 1, "a large icon's badge is a quarter of the icon");
        assert_eq!(large[(47 * 64) * 4], 9, "the row above that badge stays the icon");
        assert_eq!(overlay_cap(16), 8);
        assert_eq!(overlay_cap(96), 24);
        assert_eq!(overlay_cap(256), 64);
    }

    fn crop(w: u32, h: u32, edge: u32, ox: u32, oy: u32) -> Glyph {
        Glyph { pixels: Vec::new(), w, h, edge, ox, oy }
    }

    #[test]
    fn a_jumbo_canvas_shrinks_with_its_margin_like_explorer() {
        // Folder art 219 px tall inside a 256 canvas: Explorer's 96 box shows it 82 px tall, not 96.
        let folder = crop(160, 219, 256, 48, 18);
        let (x, y, w, h) = art_rect(&folder, 96);
        assert_eq!((w, h), (60, 82));
        assert_eq!((x, y), (18, 7));
    }

    #[test]
    fn a_tight_canvas_keeps_its_margin_centred_at_real_size() {
        // A 48 px canvas with a 40 x 48 art at x 3: Explorer centres the canvas in the 96 box.
        let txt = crop(40, 48, 48, 3, 0);
        assert_eq!(art_rect(&txt, 96), (27, 24, 40, 48));
        // The same canvas in its own 48 box is not moved or scaled.
        assert_eq!(art_rect(&txt, 48), (3, 0, 40, 48));
        // A 16 px bitmap in a 16 px box is untouched.
        assert_eq!(art_rect(&crop(14, 15, 16, 1, 0), 16), (1, 0, 14, 15));
    }

    #[test]
    fn art_smaller_than_the_box_in_a_big_canvas_is_centred_unscaled() {
        let corner = crop(40, 40, 256, 0, 0);
        assert_eq!(art_rect(&corner, 96), (28, 28, 40, 40));
    }

    #[test]
    fn small_is_strictly_smaller_than_the_target_box() {
        let glyph = |w: u32, h: u32| Glyph::plain(Vec::new(), w, h);
        assert!(is_small(&glyph(40, 40), 96));
        assert!(!is_small(&glyph(200, 180), 96));
        assert!(!is_small(&glyph(40, 40), 40), "equal is not small");
    }

    #[test]
    fn the_pixel_cache_keeps_a_separate_entry_per_size() {
        let mut index = IndexCache::new();
        let mut pixels = PixelCache::new();
        index.insert_ext(".txt".into(), Slot::Icon(IconId { index: 5, overlay: 0 }));
        pixels.insert_ready(5, 0, 16, vec![1, 2, 3, 4], true);
        let small = decide(&index, &mut pixels, "a.txt", FILE, false, r"C:\box", 16);
        assert!(small.hit && small.work.is_empty());
        let large = decide(&index, &mut pixels, "a.txt", FILE, false, r"C:\box", 96);
        assert!(!large.hit);
        assert_eq!(large.work, vec![Work::Raster { index: 5, overlay: 0, shared: true }]);
        let raster = Work::Raster { index: 5, overlay: 0, shared: true };
        assert_ne!(raster.dedup(16), raster.dedup(96));
        pixels.insert_ready(5, 0, 96, vec![9, 9, 9, 9], false);
        assert_eq!(pixels.small(5, 0, 16), Some(true));
        assert_eq!(pixels.small(5, 0, 96), Some(false));
        assert_eq!(pixels.len(), 2);
        assert_eq!(pixels.copy(5, 0, 16).as_deref(), Some(&[1, 2, 3, 4][..]));
        assert_eq!(pixels.copy(5, 0, 96).as_deref(), Some(&[9, 9, 9, 9][..]));
    }

    #[test]
    fn the_byte_cap_drops_a_jumbo_sized_older_generation() {
        let mut cache = PixelCache::new();
        cache.insert_ready(1, 0, 256, vec![7u8; BYTE_CAP], false);
        assert!(cache.bytes() >= BYTE_CAP);
        assert_eq!(cache.len(), 1);
        cache.bump();
        cache.insert_ready(2, 0, 16, vec![1, 2, 3, 4], true);
        assert_eq!(cache.len(), 1);
        assert!(cache.copy(1, 0, 256).is_none());
        assert_eq!(cache.copy(2, 0, 16).as_deref(), Some(&[1, 2, 3, 4][..]));
        assert_eq!(cache.cold(), 0);
    }

    #[test]
    fn premultiply_scales_a_known_pixel() {
        let mut px = [10, 20, 30, 128];
        premultiply_bgra(&mut px);
        assert_eq!(px, [5, 10, 15, 128]);
        let mut clear = [10, 20, 30, 0];
        premultiply_bgra(&mut clear);
        assert_eq!(clear, [0, 0, 0, 0]);
        let mut solid = [1, 2, 3, 255];
        premultiply_bgra(&mut solid);
        assert_eq!(solid, [1, 2, 3, 255]);
    }

    #[test]
    fn downscale_averages_a_known_block() {
        let src = [
            0, 0, 0, 255, 255, 255, 255, 255, //
            0, 0, 0, 255, 255, 255, 255, 255,
        ];
        let dst = downscale_bgra(&src, 2, 2, 1, 1);
        assert_eq!(dst, vec![127, 127, 127, 255]);
        let same = downscale_bgra(&src[..4], 1, 1, 1, 1);
        assert_eq!(same, vec![0, 0, 0, 255]);
    }

    #[test]
    fn scope_table_matches_explorer_for_case_links_and_folders() {
        assert_eq!(scope_for("notes.txt", FILE, false), Scope::Extension);
        assert_eq!(scope_for("NOTES.TXT", FILE, false), Scope::Extension);
        assert_eq!(scope_for("readme", FILE, false), Scope::Extension);
        assert_eq!(scope_for(".gitignore", FILE, false), Scope::Extension);
        assert_eq!(scope_for("file.", FILE, false), Scope::Extension);
        assert_eq!(scope_for("app.exe", FILE, false), Scope::File);
        assert_eq!(scope_for("app.EXE", FILE, false), Scope::File);
        assert_eq!(scope_for("shortcut.LNK", FILE, false), Scope::File);
        assert_eq!(scope_for(".LNK", FILE, false), Scope::Extension);
        assert_eq!(scope_for("pic.ICO", FILE, false), Scope::File);
        assert_eq!(scope_for("site.URL", FILE, false), Scope::File);
        assert_eq!(scope_for("arrow.CUR", FILE, false), Scope::File);
        assert_eq!(scope_for("spin.ANI", FILE, false), Scope::File);
        assert_eq!(scope_for("saver.SCR", FILE, false), Scope::File);
        assert_eq!(scope_for("snap.MSC", FILE, false), Scope::File);
        assert_eq!(scope_for("app.appref-ms", FILE, false), Scope::File);
        assert_eq!(scope_for("kernel32.dll", FILE, false), Scope::Extension);
        assert_eq!(scope_for("SHELL32.DLL", FILE, false), Scope::Extension);
        assert_eq!(scope_for("folder", DIR, false), Scope::Extension);
        assert_eq!(scope_for("folder", DIR | FILE_ATTRIBUTE_HIDDEN.0, false), Scope::Extension);
        assert_eq!(scope_for("folder", DIR | FILE_ATTRIBUTE_READONLY.0, false), Scope::File);
        assert_eq!(scope_for("folder", DIR | FILE_ATTRIBUTE_SYSTEM.0, false), Scope::File);
        assert_eq!(scope_for("link", DIR, true), Scope::File);
        assert!(is_hidden(FILE_ATTRIBUTE_HIDDEN.0));
        assert!(!is_hidden(FILE));
        assert!((GHOST_OPACITY - 0.5).abs() < f32::EPSILON);
        assert!((icon_opacity(false, false) - 1.0).abs() < f32::EPSILON);
        assert!((icon_opacity(true, false) - 0.5).abs() < f32::EPSILON);
        assert!((icon_opacity(false, true) - 0.5).abs() < f32::EPSILON);
        assert!((icon_opacity(true, true) - 0.5).abs() < f32::EPSILON, "hidden and cut share one ghost");
    }

    #[test]
    fn a_cached_extension_with_pixels_queues_nothing() {
        let mut index = IndexCache::new();
        let mut pixels = PixelCache::new();
        index.insert_ext(".txt".into(), Slot::Icon(IconId { index: 5, overlay: 0 }));
        pixels.insert_ready(5, 0, 16, vec![1, 2, 3, 255], true);
        let hit = decide(&index, &mut pixels, "a.txt", FILE, false, r"C:\box", 16);
        assert!(hit.hit);
        assert!(hit.work.is_empty());
        let again = decide(&index, &mut pixels, "b.TXT", FILE, false, r"C:\box", 16);
        assert!(again.hit && again.work.is_empty());
    }

    #[test]
    fn a_cached_extension_without_pixels_queues_only_the_raster() {
        let mut index = IndexCache::new();
        let mut pixels = PixelCache::new();
        index.insert_ext(".txt".into(), Slot::Icon(IconId { index: 5, overlay: 0 }));
        let decision = decide(&index, &mut pixels, "a.txt", FILE, false, r"C:\box", 16);
        assert!(!decision.hit);
        assert_eq!(decision.work, vec![Work::Raster { index: 5, overlay: 0, shared: true }]);
    }

    #[test]
    fn a_miss_queues_one_extension_lookup() {
        let index = IndexCache::new();
        let mut pixels = PixelCache::new();
        let decision = decide(&index, &mut pixels, "a.txt", FILE, false, r"C:\box", 16);
        assert!(!decision.hit);
        assert_eq!(decision.work.len(), 1);
        assert!(matches!(decision.work[0], Work::Ext { .. }));
    }

    #[test]
    fn an_exe_and_a_custom_folder_are_path_lookups() {
        let index = IndexCache::new();
        let mut pixels = PixelCache::new();
        let exe = decide(&index, &mut pixels, "note.EXE", FILE, false, r"C:\box", 16);
        assert!(matches!(exe.work[0], Work::Path { ref path } if path.eq_ignore_ascii_case(r"C:\box\note.EXE")));
        let folder = decide(&index, &mut pixels, "Custom", DIR | FILE_ATTRIBUTE_READONLY.0, false, r"C:\box", 16);
        assert!(matches!(folder.work[0], Work::Path { .. }));
        let plain = decide(&index, &mut pixels, "Plain", DIR, false, r"C:\box", 16);
        assert!(matches!(plain.work[0], Work::Ext { ref key, .. } if key == "dir"));
    }

    #[test]
    fn scrolling_away_drops_queued_work() {
        let mut book = Book::new();
        assert_eq!(book.set_window(1, 0, 100), 0);
        for row in 0..100 {
            assert!(book.enqueue(job(row, 1)));
        }
        assert!(!book.enqueue(job(100, 1)));
        let dropped = book.set_window(1, 40, 50);
        assert_eq!(dropped, 90);
        assert_eq!(book.len(), 10);
        let (first, extra) = book.pop();
        assert_eq!(extra, 0);
        assert_eq!(first.unwrap().row, 40);
        assert_eq!(book.set_window(2, 0, 10), 9);
        assert_eq!(book.len(), 0);
    }

    #[test]
    fn visible_rows_are_popped_before_prefetch() {
        let mut book = Book::new();
        book.set_window(1, 0, 10);
        assert!(book.enqueue(job(8, 1)));
        assert!(book.enqueue(job(1, 0)));
        assert_eq!(book.pop().0.unwrap().row, 1);
        assert_eq!(book.pop().0.unwrap().row, 8);
    }

    #[test]
    fn the_pixel_cache_drops_the_older_generation_when_the_cap_is_hit() {
        let mut cache = PixelCache::new();
        for i in 0..ITEM_CAP + 40 {
            cache.insert_ready(i as i32, 0, 16, vec![1, 2, 3, 4], true);
        }
        assert!(cache.len() > ITEM_CAP, "the current generation is kept even past the cap");
        cache.bump();
        for i in 0..10 {
            assert_eq!(cache.view(i, 0, 16), Some(true));
        }
        cache.insert_ready(9_999, 0, 16, vec![9, 9, 9, 9], true);
        assert_eq!(cache.len(), 11);
        assert_eq!(cache.hot(), 11);
        assert_eq!(cache.cold(), 0);
        assert!(cache.bytes() < BYTE_CAP);
    }

    #[test]
    fn blocking_resolve_panics_on_the_ui_thread() {
        super::super::enumerate::mark_ui_thread();
        let caught = catch_unwind(AssertUnwindSafe(|| {
            let _ = shell_lookup(".txt", FILE_ATTRIBUTE_NORMAL.0, false);
        }));
        super::super::enumerate::unmark_ui_thread();
        assert!(caught.is_err());
    }

    #[test]
    fn a_text_file_matches_its_extension_and_an_exe_does_not() {
        init_com();
        let ext = shell_lookup(".txt", FILE_ATTRIBUTE_NORMAL.0, false).expect("txt ext");
        let dir = std::env::temp_dir().join(format!("maguro-icon-txt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("note.txt");
        std::fs::write(&file, b"hi").unwrap();
        let real = shell_lookup(&file.display().to_string(), 0, true).expect("txt file");
        assert_eq!(ext.index, real.index, "Explorer uses the extension icon for .txt");
        let dll = shell_lookup(".dll", FILE_ATTRIBUTE_NORMAL.0, false).expect("dll ext");
        let kernel = shell_lookup(r"C:\Windows\System32\kernel32.dll", 0, true).expect("kernel32");
        assert_eq!(dll.index, kernel.index, "Explorer uses one icon for .dll");
        let exe = shell_lookup(".exe", FILE_ATTRIBUTE_NORMAL.0, false).expect("exe ext");
        let notepad = shell_lookup(r"C:\Windows\System32\notepad.exe", 0, true).expect("notepad");
        assert_ne!(exe.index, notepad.index, "Explorer uses the exe's own icon");
        let lnk = r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Access.lnk";
        if std::path::Path::new(lnk).exists() {
            let link = shell_lookup(lnk, 0, true).expect("shortcut");
            assert!(link.overlay > 0, "shortcut overlay missing, index {}", link.index);
        }
        let msc_ext = shell_lookup(".msc", FILE_ATTRIBUTE_NORMAL.0, false);
        let msc_file = shell_lookup(r"C:\Windows\System32\eventvwr.msc", 0, true);
        if let (Some(ext_id), Some(file_id)) = (msc_ext, msc_file) {
            assert_ne!(ext_id.index, file_id.index, "Explorer uses a per-file icon for .msc");
        }
        let (pixels, _small) = raster(ext.index, 0, 16).expect("txt pixels");
        assert_eq!(pixels.len(), 16 * 16 * 4);
        assert!(pixels.chunks(4).any(|p| p[3] > 0), "the icon has coverage");
        for p in pixels.chunks(4) {
            assert!(p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3], "premultiplied {p:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_pool_answers_a_cached_extension_without_a_second_lookup() {
        let dir = std::env::temp_dir().join(format!("maguro-icon-pool-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let gen = 50_000 + (std::process::id() as u64 % 1000);
        retire(gen);
        let ask = RowAsk { row: 0, name: "notes.txt".into(), attrs: FILE, link: false };
        request(0, gen, &dir.display().to_string(), &[ask], (0, 1), (0, 1), 16);
        let start = std::time::Instant::now();
        let mut last_req = std::time::Instant::now();
        let ready = loop {
            let state = lookup(&dir.display().to_string(), "notes.txt", FILE, false, 16);
            if matches!(state, IconState::Ready(_)) {
                break state;
            }
            if start.elapsed() > Duration::from_secs(8) {
                panic!("extension icon did not arrive: {state:?} stats={:?}", stats());
            }
            if last_req.elapsed() > Duration::from_millis(250) {
                let again = RowAsk { row: 0, name: "notes.txt".into(), attrs: FILE, link: false };
                request(0, gen, &dir.display().to_string(), &[again], (0, 1), (0, 1), 16);
                last_req = std::time::Instant::now();
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let before = stats();
        let ask = RowAsk { row: 1, name: "other.txt".into(), attrs: FILE, link: false };
        request(0, gen, &dir.display().to_string(), &[ask], (0, 2), (0, 2), 16);
        let after = stats();
        assert!(after.hits > before.hits, "second .txt row should hit the cache");
        assert!(icon_settled(ready));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn init_com() {
        unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); }
    }
}
