//! Background listing of one folder.
//!
//! One worker thread handles one request. The pane keeps an [`Generation`]
//! and bumps it on every navigation. The worker compares that token every
//! [`CHECK_EVERY`] names and, once it is stale, stops without posting. A
//! folder that finishes before 256 names and before 50 ms is posted once, as
//! a complete batch. A folder that is still running at either of those points
//! posts what it has (the first screen), then again every 200 ms, then the
//! complete list. The window message is only a nudge: the rows sit in an
//! [`EnumSlot`].
//!
//! Each [`Item`] is 40 bytes. Names live in one shared UTF-16 buffer, so a
//! listing costs 40 bytes plus two bytes per UTF-16 code unit, not a
//! `String` per file.
#![allow(dead_code)] // request API is wired in a later change; startup only marks the UI thread

use std::collections::{HashSet, VecDeque};
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_INVALID_FUNCTION, ERROR_INVALID_LEVEL, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED,
    ERROR_NO_MORE_FILES, FILETIME, HANDLE, HWND, LPARAM, WPARAM,
};
use windows::Win32::Storage::FileSystem::{
    FindClose, FindExInfoBasic, FindExInfoStandard, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW,
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FIND_FIRST_EX_FLAGS, FIND_FIRST_EX_LARGE_FETCH,
    WIN32_FIND_DATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{IsWindow, PostMessageW};

/// Names kept between generation checks. A stale token stops on this boundary.
pub(crate) const CHECK_EVERY: usize = 512;
/// Refuse a listing past this many names so one folder cannot grow without a bound.
pub(crate) const HARD_CAP: usize = 2_000_000;
/// First partial is due once this many names are buffered.
pub(crate) const FIRST_ITEMS: usize = 256;
/// Or once the scan has been running this long, whichever comes first.
pub(crate) const FIRST_DELAY_MS: u64 = 50;
/// Later partials, while new names have arrived.
pub(crate) const CADENCE_MS: u64 = 200;
/// Reparse tags with this bit are name surrogates: symlinks and junctions.
const NAME_SURROGATE: u32 = 0x2000_0000;
/// `\\?\` — already a long path, or the prefix we add.
const LONG_PREFIX: [u16; 4] = [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
/// `\\?\UNC\`.
const UNC_LONG_PREFIX: [u16; 8] = [
    b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16, b'U' as u16, b'N' as u16, b'C' as u16, b'\\' as u16,
];

std::thread_local! {
    static UI_THREAD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Call once on the thread that pumps the window loop.
pub(crate) fn mark_ui_thread() {
    UI_THREAD.with(|slot| slot.set(true));
}

#[cfg(test)]
pub(crate) fn unmark_ui_thread() {
    UI_THREAD.with(|slot| slot.set(false));
}

fn is_ui_thread() -> bool {
    UI_THREAD.with(|slot| slot.get())
}

/// Blocking reads must not run on the window thread.
///
/// Tests panic, including under `cargo test --release`. A shipping release
/// build only checks in debug: tripping this must not abort the process.
pub(crate) fn assert_not_ui_thread() {
    #[cfg(test)]
    if is_ui_thread() {
        panic!("blocking folder enumerate on the UI thread");
    }
    #[cfg(not(test))]
    {
        debug_assert!(!is_ui_thread(), "blocking folder enumerate on the UI thread");
    }
}

/// `IFileOperation` stays on a worker. Tests panic with a `&str` payload.
pub(crate) fn assert_fileop_off_ui() {
    #[cfg(test)]
    if is_ui_thread() {
        panic!("IFileOperation on the UI thread");
    }
    #[cfg(not(test))]
    {
        debug_assert!(!is_ui_thread(), "IFileOperation on the UI thread");
    }
}

/// Bumped on every navigation. Workers hold the value from when they started.
#[derive(Clone, Debug)]
pub(crate) struct Generation {
    token: Arc<AtomicU64>,
}

impl Generation {
    pub(crate) fn new() -> Self {
        Self { token: Arc::new(AtomicU64::new(1)) }
    }

    pub(crate) fn current(&self) -> u64 {
        self.token.load(Ordering::Acquire)
    }

    /// The value now current. In-flight workers still holding the old value go stale.
    pub(crate) fn bump(&self) -> u64 {
        self.token.fetch_add(1, Ordering::AcqRel).wrapping_add(1)
    }

    pub(crate) fn token(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.token)
    }
}

fn stale(token: &AtomicU64, generation: u64) -> bool {
    token.load(Ordering::Acquire) != generation
}

/// When the first and later partial batches go out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StreamTiming {
    pub first_items: usize,
    pub first_delay: Duration,
    pub cadence: Duration,
}

impl StreamTiming {
    pub(crate) const fn standard() -> Self {
        Self {
            first_items: FIRST_ITEMS,
            first_delay: Duration::from_millis(FIRST_DELAY_MS),
            cadence: Duration::from_millis(CADENCE_MS),
        }
    }
}

/// Scan bounds. Tests shrink these; the request path uses [`ReadLimits::standard`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ReadLimits {
    pub check_every: usize,
    pub hard_cap: usize,
}

impl ReadLimits {
    pub(crate) const fn standard() -> Self {
        Self { check_every: CHECK_EVERY, hard_cap: HARD_CAP }
    }
}

/// Clock for [`partial_due`]. `unsent` is names not yet posted.
#[derive(Clone, Copy, Debug)]
pub(crate) struct StreamClock {
    pub sent: bool,
    pub total: usize,
    pub unsent: usize,
    pub since_start: Duration,
    pub since_send: Duration,
}

/// `true` when a scan that is still running should post what it has.
///
/// The first post is at [`StreamTiming::first_items`] names or at
/// [`StreamTiming::first_delay`], whichever comes first. A folder that
/// finishes before both is one complete batch. Later posts follow
/// [`StreamTiming::cadence`] and only when new names arrived.
pub(crate) fn partial_due(clock: StreamClock, timing: StreamTiming) -> bool {
    if clock.unsent == 0 {
        return false;
    }
    if !clock.sent {
        clock.total >= timing.first_items || clock.since_start >= timing.first_delay
    } else {
        clock.since_send >= timing.cadence
    }
}

/// What [`open_plan`] says to do with a failed `FindFirstFileExW`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenPlan {
    /// The directory exists and has no children.
    Empty,
    /// These flags were rejected. Retry once with standard info and no large fetch.
    RetryPlain,
    /// Access, path, network, or anything else. Do not retry.
    Fail,
}

/// `ERROR_FILE_NOT_FOUND` is an empty directory. The four flag codes retry only
/// when the advanced flags were used. Every other code, including access denied,
/// path not found, and network failures, is final.
pub(crate) fn open_plan(code: u32, advanced: bool) -> OpenPlan {
    if code == ERROR_FILE_NOT_FOUND.0 {
        return OpenPlan::Empty;
    }
    if advanced && flags_unsupported(code) {
        return OpenPlan::RetryPlain;
    }
    OpenPlan::Fail
}

pub(crate) fn flags_unsupported(code: u32) -> bool {
    matches!(
        code,
        c if c == ERROR_INVALID_FUNCTION.0
            || c == ERROR_NOT_SUPPORTED.0
            || c == ERROR_INVALID_PARAMETER.0
            || c == ERROR_INVALID_LEVEL.0
    )
}

fn is_name_surrogate(tag: u32) -> bool {
    tag & NAME_SURROGATE != 0
}

/// Directory bit, and a link when the reparse tag is a name surrogate.
pub(crate) fn kind_of(attrs: u32, reparse_tag: u32) -> (Kind, bool) {
    let is_dir = attrs & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
    let kind = if attrs & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 && is_name_surrogate(reparse_tag) {
        Kind::Link
    } else if is_dir {
        Kind::Dir
    } else {
        Kind::File
    };
    (kind, is_dir)
}

/// Drive letter (`C:`) or UNC share (`\\server\share`), or empty when there is neither.
pub(crate) fn volume_key(path: &str) -> String {
    let path = path.trim_end_matches(['\\', '/', '*']);
    let path = strip_prefix_ci(path, r"\\?\").unwrap_or(path);
    if let Some(rest) = strip_prefix_ci(path, r"UNC\") {
        return unc_share(rest);
    }
    if let Some(rest) = strip_prefix_ci(path, r"\\") {
        return unc_share(rest);
    }
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return path[..2].to_ascii_uppercase();
    }
    String::new()
}

fn strip_prefix_ci<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    let n = prefix.len();
    (path.len() >= n && path[..n].eq_ignore_ascii_case(prefix)).then_some(&path[n..])
}

fn unc_share(rest: &str) -> String {
    let mut parts = rest.split(['\\', '/']).filter(|part| !part.is_empty());
    match (parts.next(), parts.next()) {
        (Some(server), Some(share)) => format!(r"\\{server}\{share}").to_ascii_lowercase(),
        _ => String::new(),
    }
}

/// Volumes that rejected `FindExInfoBasic` + `FIND_FIRST_EX_LARGE_FETCH`.
fn plain_volumes() -> &'static Mutex<HashSet<String>> {
    static PLAIN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    PLAIN.get_or_init(|| Mutex::new(HashSet::new()))
}

fn volume_needs_plain(volume: &str) -> bool {
    if volume.is_empty() {
        return false;
    }
    plain_volumes().lock().unwrap_or_else(|err| err.into_inner()).contains(volume)
}

fn remember_plain(volume: &str) {
    if volume.is_empty() {
        return;
    }
    plain_volumes().lock().unwrap_or_else(|err| err.into_inner()).insert(volume.to_string());
}

#[cfg(test)]
fn forget_plain(volume: &str) {
    plain_volumes().lock().unwrap_or_else(|err| err.into_inner()).remove(volume);
}

struct FindMode {
    advanced: bool,
    large_fetch: bool,
}

fn find_mode(plain: bool) -> FindMode {
    if plain {
        FindMode { advanced: false, large_fetch: false }
    } else {
        FindMode { advanced: true, large_fetch: true }
    }
}

/// File, directory, or a name-surrogate reparse point (symlink or junction).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Kind {
    File = 0,
    Dir = 1,
    Link = 2,
}

/// One directory entry. 40 bytes, 8-byte aligned.
///
/// `name_off` / `name_len` index the listing's UTF-16 buffer (code units, no
/// trailing NUL). `written` and `created` are the `FILETIME` bit patterns.
/// `size` is the logical size for a file and 0 for a directory. `attrs` is
/// `dwFileAttributes` unchanged. `is_dir` is 1 when the directory attribute
/// is set, including a directory link.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Item {
    pub written: u64,
    pub created: u64,
    pub size: u64,
    pub attrs: u32,
    pub name_off: u32,
    pub name_len: u16,
    pub kind: Kind,
    pub is_dir: u8,
}

const _: () = assert!(std::mem::size_of::<Item>() == 40);
const _: () = assert!(std::mem::align_of::<Item>() == 8);

/// Fixed record size. Name bytes are extra, in [`Listing::names`].
pub(crate) const ITEM_STRIDE: usize = std::mem::size_of::<Item>();

/// The names and records of one folder, in enumeration order.
#[derive(Clone, Debug, Default)]
pub(crate) struct Listing {
    names: Vec<u16>,
    items: Vec<Item>,
}

impl Listing {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub(crate) fn items(&self) -> &[Item] {
        &self.items
    }

    pub(crate) fn name(&self, index: usize) -> Option<String> {
        Some(String::from_utf16_lossy(self.name_units(index)?))
    }

    pub(crate) fn name_units(&self, index: usize) -> Option<&[u16]> {
        let item = self.items.get(index)?;
        let start = item.name_off as usize;
        let end = start.checked_add(item.name_len as usize)?;
        self.names.get(start..end)
    }

    /// Record bytes plus the name bytes actually stored.
    pub(crate) fn logical_bytes(&self) -> usize {
        self.items.len() * ITEM_STRIDE + self.names.len() * std::mem::size_of::<u16>()
    }

    /// Bytes reserved for the two buffers. This is the result's heap, not the process.
    pub(crate) fn heap_bytes(&self) -> usize {
        self.items.capacity() * ITEM_STRIDE + self.names.capacity() * std::mem::size_of::<u16>()
    }

    fn snapshot(&self) -> Arc<Self> {
        Arc::new(self.clone())
    }

    /// One row from a watch update. `None` when the name cannot be stored.
    pub(crate) fn push_record(&mut self, name: &str, written: u64, created: u64, size: u64, attrs: u32, kind: Kind, is_dir: bool) -> bool {
        let units: Vec<u16> = name.encode_utf16().collect();
        let Some((name_off, name_len)) = self.push_units(&units) else { return false };
        self.items.push(Item {
            written,
            created,
            size: if is_dir { 0 } else { size },
            attrs,
            name_off,
            name_len,
            kind,
            is_dir: u8::from(is_dir),
        });
        true
    }

    /// `None` when `units` contains a NUL. The name is not stored.
    fn push_units(&mut self, units: &[u16]) -> Option<(u32, u16)> {
        if units.is_empty() || units.iter().any(|unit| *unit == 0) || units.len() > u16::MAX as usize {
            return None;
        }
        let off = u32::try_from(self.names.len()).ok()?;
        self.names.extend_from_slice(units);
        Some((off, units.len() as u16))
    }
}

#[cfg(test)]
impl Listing {
    /// First `count` items. Enumeration snapshots are prefixes of the final list.
    pub(crate) fn prefix(&self, count: usize) -> Self {
        let count = count.min(self.items.len());
        let name_end = if count == 0 {
            0
        } else {
            let item = &self.items[count - 1];
            item.name_off as usize + item.name_len as usize
        };
        Self { names: self.names[..name_end].to_vec(), items: self.items[..count].to_vec() }
    }

    /// One row that never touches disk. `is_dir` sets the directory attribute and clears `size`.
    pub(crate) fn push_synthetic(&mut self, name: &str, written: u64, size: u64, is_dir: bool) {
        let units: Vec<u16> = name.encode_utf16().collect();
        let (name_off, name_len) = self.push_units(&units).expect("synthetic name");
        self.items.push(Item {
            written,
            created: written,
            size: if is_dir { 0 } else { size },
            attrs: if is_dir { FILE_ATTRIBUTE_DIRECTORY.0 } else { 0 },
            name_off,
            name_len,
            kind: if is_dir { Kind::Dir } else { Kind::File },
            is_dir: u8::from(is_dir),
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NameClass {
    Keep,
    Skip,
    Reject,
}

fn classify_name(units: &[u16]) -> NameClass {
    if units.iter().any(|unit| *unit == 0) {
        return NameClass::Reject;
    }
    if units.is_empty() || units == [b'.' as u16] || units == [b'.' as u16, b'.' as u16] {
        return NameClass::Skip;
    }
    NameClass::Keep
}

/// Why a listing did not complete.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EnumError {
    /// Empty path, or a path whose UTF-16 form contains NUL.
    BadPath,
    /// The generation moved. Nothing further is posted.
    Stale,
    /// More names than [`HARD_CAP`].
    Capped,
    /// Win32 code. Not an empty directory and not a flag retry.
    Win32(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Partial,
    Complete,
    Failed,
}

/// One posted batch. `listing` is a snapshot; the worker keeps its own buffer.
#[derive(Clone, Debug)]
pub(crate) struct EnumNote {
    pub generation: u64,
    pub phase: Phase,
    pub listing: Option<Arc<Listing>>,
    pub error: Option<EnumError>,
    pub worker: std::thread::ThreadId,
}

/// Queue of notes. The window message only says that something was pushed.
#[derive(Debug)]
pub(crate) struct EnumSlot {
    notes: Mutex<VecDeque<EnumNote>>,
    cv: Condvar,
}

impl EnumSlot {
    pub(crate) fn new() -> Self {
        Self { notes: Mutex::new(VecDeque::new()), cv: Condvar::new() }
    }

    pub(crate) fn push(&self, note: EnumNote) {
        let mut guard = self.notes.lock().unwrap_or_else(|err| err.into_inner());
        guard.push_back(note);
        self.cv.notify_all();
    }

    pub(crate) fn drain(&self) -> Vec<EnumNote> {
        let mut guard = self.notes.lock().unwrap_or_else(|err| err.into_inner());
        guard.drain(..).collect()
    }
}

/// What [`request_listing`] runs on a fresh thread.
pub(crate) struct ListingRequest {
    pub dir: PathBuf,
    pub generation: u64,
    pub token: Arc<AtomicU64>,
    pub hwnd: isize,
    pub msg: u32,
    pub slot: Arc<EnumSlot>,
    pub timing: StreamTiming,
    pub limits: ReadLimits,
    /// Navigation clock. `0` when timing is off.
    pub t0: u64,
    #[cfg(test)]
    pub on_item: Option<Arc<dyn Fn(usize) + Send + Sync>>,
}

/// Start one worker. Dropping the handle detaches it; the worker still finishes.
/// Safe to call on the UI thread: the disk read happens on the worker.
pub(crate) fn request_listing(req: ListingRequest) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new().name("maguro-enum".into()).spawn(move || worker(req)).expect("start folder enumerate thread")
}

fn worker(req: ListingRequest) {
    super::timing::set_clock(req.t0);
    super::timing::mark_worker("worker_running");
    let worker_id = std::thread::current().id();
    let slot = Arc::clone(&req.slot);
    let hwnd = req.hwnd;
    let msg = req.msg;
    let generation = req.generation;
    #[cfg(test)]
    let on_item = req.on_item.clone();
    #[cfg(not(test))]
    let on_item: Option<Arc<dyn Fn(usize) + Send + Sync>> = None;

    let mut sink = |listing: Arc<Listing>| {
        deliver(
            &slot,
            hwnd,
            msg,
            EnumNote { generation, phase: Phase::Partial, listing: Some(listing), error: None, worker: worker_id },
        );
    };
    let result = read_folder(&req.dir, &req.token, generation, req.timing, req.limits, Some(&mut sink), on_item.as_deref());
    match result {
        Err(EnumError::Stale) => {}
        Err(error) => deliver(
            &slot,
            hwnd,
            msg,
            EnumNote { generation, phase: Phase::Failed, listing: None, error: Some(error), worker: worker_id },
        ),
        Ok(listing) => {
            super::timing::mark_worker_extra("listing_complete", &format!("items={}", listing.len()));
            deliver(
                &slot,
                hwnd,
                msg,
                EnumNote {
                    generation,
                    phase: Phase::Complete,
                    listing: Some(Arc::new(listing)),
                    error: None,
                    worker: worker_id,
                },
            );
        }
    }
    super::timing::set_clock(0);
}

fn deliver(slot: &EnumSlot, hwnd: isize, msg: u32, note: EnumNote) {
    let generation = note.generation;
    let phase = note.phase;
    let items = note.listing.as_ref().map(|listing| listing.len()).unwrap_or(0);
    let kind = match phase {
        Phase::Partial => "partial",
        Phase::Complete => "complete",
        Phase::Failed => "failed",
    };
    super::timing::mark_worker_extra("post_enum", &format!("{kind} items={items}"));
    slot.push(note);
    post(hwnd, msg, generation, phase);
}

fn post(hwnd_bits: isize, msg: u32, generation: u64, phase: Phase) {
    if hwnd_bits == 0 || msg == 0 {
        return;
    }
    let kind = match phase {
        Phase::Partial => 0,
        Phase::Complete => 1,
        Phase::Failed => 2,
    };
    unsafe {
        let hwnd = HWND(hwnd_bits as *mut c_void);
        if IsWindow(Some(hwnd)).as_bool() {
            let _ = PostMessageW(Some(hwnd), msg, WPARAM(generation as usize), LPARAM(kind));
        }
    }
}

/// Read `dir` on this thread. Panics in tests when called on the marked UI thread.
pub(crate) fn enumerate_blocking(dir: &Path, token: &AtomicU64, generation: u64) -> Result<Listing, EnumError> {
    read_folder(dir, token, generation, StreamTiming::standard(), ReadLimits::standard(), None, None)
}

fn read_folder(
    dir: &Path,
    token: &AtomicU64,
    generation: u64,
    timing: StreamTiming,
    limits: ReadLimits,
    mut sink: Option<&mut dyn FnMut(Arc<Listing>)>,
    on_item: Option<&(dyn Fn(usize) + Send + Sync)>,
) -> Result<Listing, EnumError> {
    assert_not_ui_thread();
    if stale(token, generation) {
        return Err(EnumError::Stale);
    }
    let pattern = build_pattern(dir)?;
    let opened = open_directory(&pattern)?;
    super::timing::mark_worker("find_first");
    let (guard, mut data) = match opened {
        Opened::Empty => {
            if stale(token, generation) {
                return Err(EnumError::Stale);
            }
            return Ok(Listing::new());
        }
        Opened::Found(guard, data) => (guard, data),
    };

    let mut listing = Listing::new();
    let started = Instant::now();
    let mut last_emit = started;
    let mut sent = false;
    let mut unsent = 0usize;
    let mut seen = 0usize;
    loop {
        seen += 1;
        if let Some(hook) = on_item {
            hook(seen);
        }
        if push_item(&data, &mut listing) {
            unsent += 1;
        }
        if limits.check_every > 0 && seen.is_multiple_of(limits.check_every) && stale(token, generation) {
            return Err(EnumError::Stale);
        }
        if listing.len() >= limits.hard_cap {
            return Err(EnumError::Capped);
        }
        if let Some(sink) = sink.as_mut() {
            let clock = StreamClock {
                sent,
                total: listing.len(),
                unsent,
                since_start: started.elapsed(),
                since_send: last_emit.elapsed(),
            };
            if partial_due(clock, timing) {
                if stale(token, generation) {
                    return Err(EnumError::Stale);
                }
                sink(listing.snapshot());
                sent = true;
                unsent = 0;
                last_emit = Instant::now();
            }
        }
        match unsafe { FindNextFileW(guard.0, &mut data) } {
            Ok(()) => {}
            Err(err) => {
                let code = win32_code(&err);
                if code == ERROR_NO_MORE_FILES.0 {
                    break;
                }
                return Err(EnumError::Win32(code));
            }
        }
    }
    if stale(token, generation) {
        return Err(EnumError::Stale);
    }
    Ok(listing)
}

fn push_item(data: &WIN32_FIND_DATAW, listing: &mut Listing) -> bool {
    let units = name_units(&data.cFileName);
    if classify_name(units) != NameClass::Keep {
        return false;
    }
    let Some((name_off, name_len)) = listing.push_units(units) else {
        return false;
    };
    let attrs = data.dwFileAttributes;
    let (kind, is_dir) = kind_of(attrs, data.dwReserved0);
    let size = if is_dir { 0 } else { ((data.nFileSizeHigh as u64) << 32) | data.nFileSizeLow as u64 };
    listing.items.push(Item {
        written: filetime(data.ftLastWriteTime),
        created: filetime(data.ftCreationTime),
        size,
        attrs,
        name_off,
        name_len,
        kind,
        is_dir: u8::from(is_dir),
    });
    true
}

fn name_units(buf: &[u16]) -> &[u16] {
    let end = buf.iter().position(|unit| *unit == 0).unwrap_or(buf.len());
    &buf[..end]
}

fn filetime(time: FILETIME) -> u64 {
    ((time.dwHighDateTime as u64) << 32) | time.dwLowDateTime as u64
}

fn build_pattern(dir: &Path) -> Result<Vec<u16>, EnumError> {
    build_pattern_units(dir.as_os_str().encode_wide().collect())
}

fn build_pattern_units(wide: Vec<u16>) -> Result<Vec<u16>, EnumError> {
    if wide.is_empty() || wide.contains(&0) {
        return Err(EnumError::BadPath);
    }
    Ok(prefix_long(with_star(wide)))
}

fn is_sep(unit: u16) -> bool {
    unit == b'\\' as u16 || unit == b'/' as u16
}

fn with_star(mut wide: Vec<u16>) -> Vec<u16> {
    while wide.len() > 1 && is_sep(wide[wide.len() - 1]) {
        wide.pop();
    }
    if wide.last() == Some(&(b':' as u16)) {
        wide.push(b'\\' as u16);
    }
    if !wide.last().is_some_and(|unit| is_sep(*unit)) {
        wide.push(b'\\' as u16);
    }
    wide.push(b'*' as u16);
    wide
}

/// Add `\\?\` or `\\?\UNC\` once the pattern's UTF-16 length reaches the classic limit.
fn prefix_long(wide: Vec<u16>) -> Vec<u16> {
    if starts_with(&wide, &LONG_PREFIX) {
        return wide;
    }
    // 248 leaves room for a trailing NUL inside the 260-unit classic limit.
    if wide.len() < 248 {
        return wide;
    }
    if starts_with(&wide, &[b'\\' as u16, b'\\' as u16]) {
        let mut out = Vec::with_capacity(UNC_LONG_PREFIX.len() + wide.len());
        out.extend_from_slice(&UNC_LONG_PREFIX);
        out.extend_from_slice(&wide[2..]);
        out
    } else {
        let mut out = Vec::with_capacity(LONG_PREFIX.len() + wide.len());
        out.extend_from_slice(&LONG_PREFIX);
        out.extend_from_slice(&wide);
        out
    }
}

fn starts_with(hay: &[u16], needle: &[u16]) -> bool {
    hay.len() >= needle.len() && hay[..needle.len()] == needle[..]
}

enum Opened {
    Empty,
    Found(FindGuard, WIN32_FIND_DATAW),
}

enum OpenFail {
    Rejected(u32),
    Other(u32),
}

fn open_directory(pattern: &[u16]) -> Result<Opened, EnumError> {
    let volume = volume_key(&String::from_utf16_lossy(pattern));
    let advanced = !volume_needs_plain(&volume);
    match open_once(pattern, advanced) {
        Ok(opened) => Ok(opened),
        Err(OpenFail::Rejected(_)) => {
            remember_plain(&volume);
            match open_once(pattern, false) {
                Ok(opened) => Ok(opened),
                Err(OpenFail::Rejected(code) | OpenFail::Other(code)) => Err(EnumError::Win32(code)),
            }
        }
        Err(OpenFail::Other(code)) => Err(EnumError::Win32(code)),
    }
}

fn open_once(pattern: &[u16], advanced: bool) -> Result<Opened, OpenFail> {
    let mut wide = pattern.to_vec();
    wide.push(0);
    let mut data = WIN32_FIND_DATAW::default();
    let mode = find_mode(!advanced);
    let level = if mode.advanced { FindExInfoBasic } else { FindExInfoStandard };
    let flags = if mode.large_fetch { FIND_FIRST_EX_LARGE_FETCH } else { FIND_FIRST_EX_FLAGS::default() };
    let found = unsafe {
        FindFirstFileExW(PCWSTR(wide.as_ptr()), level, &mut data as *mut WIN32_FIND_DATAW as *mut c_void, FindExSearchNameMatch, None, flags)
    };
    match found {
        Ok(handle) => Ok(Opened::Found(FindGuard(handle), data)),
        Err(err) => {
            let code = win32_code(&err);
            match open_plan(code, advanced) {
                OpenPlan::Empty => Ok(Opened::Empty),
                OpenPlan::RetryPlain => Err(OpenFail::Rejected(code)),
                OpenPlan::Fail => Err(OpenFail::Other(code)),
            }
        }
    }
}

fn win32_code(err: &windows::core::Error) -> u32 {
    let bits = err.code().0 as u32;
    if bits & 0xFFFF_0000 == 0x8007_0000 { bits & 0xFFFF } else { bits }
}

struct FindGuard(HANDLE);

impl Drop for FindGuard {
    fn drop(&mut self) {
        let handle = self.0;
        self.0 = HANDLE::default();
        if !handle.is_invalid() {
            unsafe {
                let _ = FindClose(handle);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_INVALID_FUNCTION, ERROR_INVALID_LEVEL, ERROR_INVALID_PARAMETER,
        ERROR_NOT_SUPPORTED, ERROR_NO_MORE_FILES, ERROR_PATH_NOT_FOUND,
    };
    use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT};
    use windows::core::HSTRING;

    use super::*;

    fn live_token() -> AtomicU64 {
        AtomicU64::new(1)
    }

    struct Temp(PathBuf);

    impl Temp {
        fn new(label: &str) -> Self {
            static N: AtomicU64 = AtomicU64::new(0);
            let id = N.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("maguro-enum-{label}-{id}-{}", std::process::id()));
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
            let text = self.0.to_string_lossy();
            let long = crate::winpath::win_long_path(&text);
            if long != text {
                let _ = fs::remove_dir_all(&long);
            }
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct UiMark;

    impl UiMark {
        fn new() -> Self {
            mark_ui_thread();
            Self
        }
    }

    impl Drop for UiMark {
        fn drop(&mut self) {
            unmark_ui_thread();
        }
    }

    fn basic_request(dir: &Path, slot: Arc<EnumSlot>) -> ListingRequest {
        let generation = Generation::new();
        let current = generation.current();
        ListingRequest {
            dir: dir.to_path_buf(),
            generation: current,
            token: generation.token(),
            hwnd: 0,
            msg: 0,
            slot,
            timing: StreamTiming::standard(),
            limits: ReadLimits::standard(),
            t0: 0,
            on_item: None,
        }
    }

    fn run(req: ListingRequest, slot: &EnumSlot) -> Vec<EnumNote> {
        let handle = request_listing(req);
        handle.join().unwrap();
        slot.drain()
    }

    fn by_name<'a>(listing: &'a Listing, name: &str) -> &'a Item {
        listing.items.iter().find(|item| listing.name_units_of(item) == name).unwrap_or_else(|| panic!("missing {name}"))
    }

    trait NameOf {
        fn name_units_of(&self, item: &Item) -> String;
    }

    impl NameOf for Listing {
        fn name_units_of(&self, item: &Item) -> String {
            let start = item.name_off as usize;
            let end = start + item.name_len as usize;
            String::from_utf16_lossy(&self.names[start..end])
        }
    }

    #[test]
    fn item_record_is_forty_bytes() {
        assert_eq!(ITEM_STRIDE, 40);
        assert_eq!(std::mem::size_of::<Item>(), 40);
        assert_eq!(std::mem::align_of::<Item>(), 8);
    }

    #[test]
    fn standard_timing_posts_the_first_batch_early() {
        let timing = StreamTiming::standard();
        assert_eq!(timing.first_items, 256);
        assert_eq!(timing.first_delay, Duration::from_millis(50));
        assert_eq!(timing.cadence, Duration::from_millis(200));
        assert_eq!(CHECK_EVERY, 512);
        assert_eq!(HARD_CAP, 2_000_000);
        let hold = StreamClock { sent: false, total: 10, unsent: 10, since_start: Duration::from_millis(10), since_send: Duration::ZERO };
        assert!(!partial_due(hold, timing));
        let screen = StreamClock { total: 256, unsent: 256, ..hold };
        assert!(partial_due(screen, timing));
        let slow = StreamClock { total: 10, unsent: 10, since_start: Duration::from_millis(50), ..hold };
        assert!(partial_due(slow, timing));
        let early = StreamClock { sent: true, total: 300, unsent: 40, since_start: Duration::from_millis(100), since_send: Duration::from_millis(199) };
        assert!(!partial_due(early, timing));
        let cadence = StreamClock { since_send: Duration::from_millis(200), ..early };
        assert!(partial_due(cadence, timing));
        let quiet = StreamClock { unsent: 0, ..cadence };
        assert!(!partial_due(quiet, timing));
    }

    #[test]
    fn open_plan_retries_only_unsupported_flags() {
        for code in [ERROR_INVALID_FUNCTION.0, ERROR_NOT_SUPPORTED.0, ERROR_INVALID_PARAMETER.0, ERROR_INVALID_LEVEL.0] {
            assert_eq!(open_plan(code, true), OpenPlan::RetryPlain, "{code}");
            assert_eq!(open_plan(code, false), OpenPlan::Fail, "{code}");
        }
        assert_eq!(open_plan(ERROR_FILE_NOT_FOUND.0, true), OpenPlan::Empty);
        assert_eq!(open_plan(ERROR_FILE_NOT_FOUND.0, false), OpenPlan::Empty);
        assert_eq!(open_plan(ERROR_ACCESS_DENIED.0, true), OpenPlan::Fail);
        assert_eq!(open_plan(ERROR_PATH_NOT_FOUND.0, true), OpenPlan::Fail);
        assert_eq!(open_plan(53, true), OpenPlan::Fail); // ERROR_BAD_NETPATH
        assert_eq!(open_plan(ERROR_NO_MORE_FILES.0, true), OpenPlan::Fail);
        assert!(flags_unsupported(ERROR_INVALID_LEVEL.0));
        assert!(!flags_unsupported(ERROR_ACCESS_DENIED.0));
    }

    #[test]
    fn volume_key_is_the_drive_or_unc_share() {
        assert_eq!(volume_key(r"C:\foo\*"), "C:");
        assert_eq!(volume_key(r"c:\foo"), "C:");
        assert_eq!(volume_key(r"\\?\C:\foo\bar\*"), "C:");
        assert_eq!(volume_key(r"\\server\share\dir\*"), r"\\server\share");
        assert_eq!(volume_key(r"\\?\UNC\Server\Share\dir\*"), r"\\server\share");
        assert_eq!(volume_key(r"\\?\unc\Server\Share\*"), r"\\server\share");
        assert_eq!(volume_key("relative"), "");
    }

    #[test]
    fn a_rejected_flag_is_remembered_for_the_volume() {
        let key = r"\\enum-plain\share";
        forget_plain(key);
        assert!(!volume_needs_plain(key));
        remember_plain(key);
        assert!(volume_needs_plain(key));
        let mode = find_mode(true);
        assert!(!mode.advanced);
        assert!(!mode.large_fetch);
        let fast = find_mode(false);
        assert!(fast.advanced);
        assert!(fast.large_fetch);
        forget_plain(key);
        assert!(!volume_needs_plain(key));
    }

    #[test]
    fn name_surrogate_bit_marks_links_not_cloud_reparse() {
        use windows::Win32::System::SystemServices::{IO_REPARSE_TAG_CLOUD, IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_SYMLINK};
        assert!(is_name_surrogate(IO_REPARSE_TAG_MOUNT_POINT));
        assert!(is_name_surrogate(IO_REPARSE_TAG_SYMLINK));
        assert!(!is_name_surrogate(IO_REPARSE_TAG_CLOUD));
    }

    #[test]
    fn nul_in_a_name_or_path_is_rejected() {
        assert_eq!(classify_name(&[b'a' as u16, 0, b'b' as u16]), NameClass::Reject);
        assert_eq!(classify_name(&[b'.' as u16]), NameClass::Skip);
        assert_eq!(classify_name(&[b'.' as u16, b'.' as u16]), NameClass::Skip);
        assert_eq!(classify_name(&[b'.' as u16, b'a' as u16]), NameClass::Keep);
        assert!(matches!(build_pattern_units(vec![b'C' as u16, 0, b':' as u16]), Err(EnumError::BadPath)));
        assert!(matches!(build_pattern_units(Vec::new()), Err(EnumError::BadPath)));
        let mut listing = Listing::new();
        assert!(listing.push_units(&[b'a' as u16, 0]).is_none());
        assert!(listing.is_empty());
        assert!(matches!(enumerate_blocking(Path::new(""), &live_token(), 1), Err(EnumError::BadPath)));
    }

    #[test]
    fn name_buffer_round_trip() {
        let mut listing = Listing::new();
        let first: Vec<u16> = "日本語.txt".encode_utf16().collect();
        let (off, len) = listing.push_units(&first).unwrap();
        assert_eq!((off, len), (0, first.len() as u16));
        let (off2, len2) = listing.push_units(&[b'a' as u16]).unwrap();
        assert_eq!(off2, first.len() as u32);
        assert_eq!(len2, 1);
        listing.items.push(Item {
            written: 1,
            created: 2,
            size: 3,
            attrs: 0,
            name_off: off,
            name_len: len,
            kind: Kind::File,
            is_dir: 0,
        });
        listing.items.push(Item {
            written: 0,
            created: 0,
            size: 0,
            attrs: FILE_ATTRIBUTE_DIRECTORY.0,
            name_off: off2,
            name_len: len2,
            kind: Kind::Dir,
            is_dir: 1,
        });
        assert_eq!(listing.name_units(0), Some(first.as_slice()));
        assert_eq!(listing.name(0).as_deref(), Some("日本語.txt"));
        assert_eq!(listing.name(1).as_deref(), Some("a"));
        assert_eq!(listing.logical_bytes(), 2 * ITEM_STRIDE + (first.len() + 1) * 2);
    }

    #[test]
    fn pattern_uses_the_long_prefix_past_max_path() {
        let short = build_pattern(Path::new(r"C:\Windows")).unwrap();
        assert_eq!(String::from_utf16_lossy(&short), r"C:\Windows\*");
        let root = build_pattern(Path::new(r"C:")).unwrap();
        assert_eq!(String::from_utf16_lossy(&root), r"C:\*");
        let slash = build_pattern(Path::new(r"C:\Windows\")).unwrap();
        assert_eq!(String::from_utf16_lossy(&slash), r"C:\Windows\*");
        let unc = build_pattern(Path::new(r"\\server\share\d")).unwrap();
        assert_eq!(String::from_utf16_lossy(&unc), r"\\server\share\d\*");
        let long = PathBuf::from(format!(r"C:\{}", "a".repeat(300)));
        let pat = build_pattern(&long).unwrap();
        let text = String::from_utf16_lossy(&pat);
        assert!(text.starts_with(r"\\?\C:\"), "{text}");
        assert!(text.ends_with(r"\*"), "{text}");
        assert!(!text[4..].contains(r"\\?\"));
        let long_unc = PathBuf::from(format!(r"\\server\share\{}", "b".repeat(260)));
        let unc_pat = String::from_utf16_lossy(&build_pattern(&long_unc).unwrap());
        assert!(unc_pat.starts_with(r"\\?\UNC\server\share\"), "{unc_pat}");
        let already = build_pattern(Path::new(r"\\?\C:\already")).unwrap();
        assert_eq!(String::from_utf16_lossy(&already), r"\\?\C:\already\*");
    }

    #[test]
    fn empty_folder_is_a_complete_listing() {
        let temp = Temp::new("empty");
        let listing = enumerate_blocking(temp.path(), &live_token(), 1).unwrap();
        assert!(listing.is_empty());
        let slot = Arc::new(EnumSlot::new());
        let notes = run(basic_request(temp.path(), Arc::clone(&slot)), &slot);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].phase, Phase::Complete);
        assert!(notes[0].listing.as_ref().unwrap().is_empty());
        assert!(notes[0].error.is_none());
    }

    #[test]
    fn files_and_directories_keep_kind_and_size() {
        let temp = Temp::new("kinds");
        fs::write(temp.path().join("notes.txt"), b"seventeen bytes!").unwrap();
        fs::create_dir(temp.path().join("sub")).unwrap();
        fs::write(temp.path().join("日本語.txt"), "あ").unwrap();
        fs::write(temp.path().join(".hidden"), b"z").unwrap();
        let listing = enumerate_blocking(temp.path(), &live_token(), 1).unwrap();
        assert_eq!(listing.len(), 4, "{:?}", (0..listing.len()).map(|i| listing.name(i)).collect::<Vec<_>>());
        let notes = by_name(&listing, "notes.txt");
        assert_eq!(notes.kind, Kind::File);
        assert_eq!(notes.is_dir, 0);
        assert_eq!(notes.size, 16);
        assert_ne!(notes.written, 0);
        assert_ne!(notes.created, 0);
        let sub = by_name(&listing, "sub");
        assert_eq!(sub.kind, Kind::Dir);
        assert_eq!(sub.is_dir, 1);
        assert_eq!(sub.size, 0);
        assert_ne!(sub.attrs & FILE_ATTRIBUTE_DIRECTORY.0, 0);
        assert_eq!(by_name(&listing, "日本語.txt").kind, Kind::File);
        assert_eq!(listing.name_units_of(by_name(&listing, "日本語.txt")), "日本語.txt");
        assert_eq!(by_name(&listing, ".hidden").kind, Kind::File);
    }

    #[test]
    fn hidden_and_system_attributes_are_kept() {
        use windows::Win32::Storage::FileSystem::{SetFileAttributesW, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_SYSTEM};
        let temp = Temp::new("attr");
        let file = temp.path().join("secret.txt");
        fs::write(&file, b"x").unwrap();
        unsafe {
            SetFileAttributesW(&HSTRING::from(file.to_string_lossy().as_ref()), FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM).unwrap();
        }
        let listing = enumerate_blocking(temp.path(), &live_token(), 1).unwrap();
        let item = by_name(&listing, "secret.txt");
        assert_ne!(item.attrs & FILE_ATTRIBUTE_HIDDEN.0, 0);
        assert_ne!(item.attrs & FILE_ATTRIBUTE_SYSTEM.0, 0);
        assert_eq!(item.kind, Kind::File);
        assert_eq!(item.is_dir, 0);
    }

    #[test]
    fn junction_is_a_directory_link() {
        let temp = Temp::new("link");
        let target = temp.path().join("real");
        let link = temp.path().join("link");
        fs::create_dir(&target).unwrap();
        if !try_link(&link, &target) {
            eprintln!("skip junction: could not create a junction or directory symlink");
            return;
        }
        let listing = enumerate_blocking(temp.path(), &live_token(), 1).unwrap();
        let item = by_name(&listing, "link");
        assert_eq!(item.kind, Kind::Link);
        assert_eq!(item.is_dir, 1);
        assert_ne!(item.attrs & FILE_ATTRIBUTE_REPARSE_POINT.0, 0);
        assert_eq!(item.size, 0);
        assert_eq!(by_name(&listing, "real").kind, Kind::Dir);
    }

    fn try_link(link: &Path, target: &Path) -> bool {
        use std::os::windows::process::CommandExt;
        let ok = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J", &link.to_string_lossy(), &target.to_string_lossy()])
            .creation_flags(0x0800_0000)
            .output()
            .map(|out| out.status.success())
            .unwrap_or(false);
        if ok {
            return true;
        }
        std::os::windows::fs::symlink_dir(target, link).is_ok()
    }

    #[test]
    fn long_path_is_enumerated() {
        let temp = Temp::new("long");
        let mut dir = temp.path().to_path_buf();
        loop {
            dir.push("n".repeat(50));
            if crate::winpath::utf16_len(&dir.to_string_lossy()) > 260 {
                break;
            }
        }
        assert!(crate::winpath::utf16_len(&dir.to_string_lossy()) > 260);
        let long_dir = crate::winpath::win_long_path(&dir.to_string_lossy());
        fs::create_dir_all(&long_dir).unwrap();
        fs::write(format!(r"{long_dir}\hello.txt"), b"abcdef").unwrap();
        let listing = enumerate_blocking(&dir, &live_token(), 1).unwrap();
        let item = by_name(&listing, "hello.txt");
        assert_eq!(item.kind, Kind::File);
        assert_eq!(item.size, 6);
    }

    #[test]
    fn missing_path_is_a_real_error() {
        let temp = Temp::new("miss");
        let err = enumerate_blocking(&temp.path().join("no-such"), &live_token(), 1).unwrap_err();
        assert_eq!(err, EnumError::Win32(ERROR_PATH_NOT_FOUND.0));
    }

    #[test]
    fn small_folder_posts_one_complete_batch() {
        let temp = Temp::new("fast");
        fs::write(temp.path().join("a.txt"), b"a").unwrap();
        fs::write(temp.path().join("b.txt"), b"b").unwrap();
        fs::create_dir(temp.path().join("c")).unwrap();
        let slot = Arc::new(EnumSlot::new());
        let notes = run(basic_request(temp.path(), Arc::clone(&slot)), &slot);
        assert_eq!(notes.len(), 1, "phases {:?}", notes.iter().map(|n| n.phase).collect::<Vec<_>>());
        assert_eq!(notes[0].phase, Phase::Complete);
        assert_eq!(notes[0].listing.as_ref().unwrap().len(), 3);
    }

    #[test]
    fn partial_then_complete_order() {
        let temp = Temp::new("stream");
        for name in ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"] {
            fs::write(temp.path().join(name), b"x").unwrap();
        }
        let slot = Arc::new(EnumSlot::new());
        let mut req = basic_request(temp.path(), Arc::clone(&slot));
        req.timing = StreamTiming { first_items: 2, first_delay: Duration::from_secs(3600), cadence: Duration::from_secs(3600) };
        let notes = run(req, &slot);
        assert!(notes.len() >= 2, "phases {:?}", notes.iter().map(|n| n.phase).collect::<Vec<_>>());
        assert_eq!(notes[0].phase, Phase::Partial);
        assert_eq!(notes.last().unwrap().phase, Phase::Complete);
        let partial = notes[0].listing.as_ref().unwrap();
        let complete = notes.last().unwrap().listing.as_ref().unwrap();
        assert!(partial.len() >= 2);
        assert_eq!(complete.len(), 5);
        for i in 0..partial.len() {
            assert_eq!(partial.name(i), complete.name(i));
        }
        assert!(notes.iter().rev().skip(1).all(|note| note.phase == Phase::Partial));
    }

    #[test]
    fn stale_generation_drops_the_result() {
        let temp = Temp::new("stale");
        fs::write(temp.path().join("a.txt"), b"a").unwrap();
        let generation = Generation::new();
        let old = generation.current();
        generation.bump();
        let slot = Arc::new(EnumSlot::new());
        let req = ListingRequest {
            dir: temp.path().to_path_buf(),
            generation: old,
            token: generation.token(),
            hwnd: 0,
            msg: 0,
            slot: Arc::clone(&slot),
            timing: StreamTiming::standard(),
            limits: ReadLimits::standard(),
            t0: 0,
            on_item: None,
        };
        let notes = run(req, &slot);
        assert!(notes.is_empty());
        let err = enumerate_blocking(temp.path(), &generation.token(), old).unwrap_err();
        assert_eq!(err, EnumError::Stale);
    }

    #[test]
    fn stale_generation_stops_within_the_check_interval() {
        let temp = Temp::new("interval");
        for i in 0..520 {
            fs::File::create(temp.path().join(format!("f{i:04}"))).unwrap();
        }
        let seen = Arc::new(AtomicUsize::new(0));
        let token = Arc::new(AtomicU64::new(1));
        let seen_hook = Arc::clone(&seen);
        let token_hook = Arc::clone(&token);
        let slot = Arc::new(EnumSlot::new());
        let req = ListingRequest {
            dir: temp.path().to_path_buf(),
            generation: 1,
            token: Arc::clone(&token),
            hwnd: 0,
            msg: 0,
            slot: Arc::clone(&slot),
            timing: StreamTiming { first_items: usize::MAX, first_delay: Duration::from_secs(3600), cadence: Duration::from_secs(3600) },
            limits: ReadLimits { check_every: 512, hard_cap: HARD_CAP },
            t0: 0,
            on_item: Some(Arc::new(move |n| {
                seen_hook.store(n, Ordering::Relaxed);
                if n == 1 {
                    token_hook.store(2, Ordering::Release);
                }
            })),
        };
        let notes = run(req, &slot);
        assert!(notes.is_empty());
        assert_eq!(seen.load(Ordering::Relaxed), 512);
    }

    #[test]
    fn hard_cap_returns_an_error() {
        let temp = Temp::new("cap");
        for i in 0..8 {
            fs::write(temp.path().join(format!("f{i}")), b"x").unwrap();
        }
        let err = read_folder(
            temp.path(),
            &live_token(),
            1,
            StreamTiming { first_items: usize::MAX, first_delay: Duration::from_secs(3600), cadence: Duration::from_secs(3600) },
            ReadLimits { check_every: 512, hard_cap: 3 },
            None,
            None,
        )
        .unwrap_err();
        assert_eq!(err, EnumError::Capped);
        let slot = Arc::new(EnumSlot::new());
        let mut req = basic_request(temp.path(), Arc::clone(&slot));
        req.limits.hard_cap = 3;
        req.timing = StreamTiming { first_items: usize::MAX, first_delay: Duration::from_secs(3600), cadence: Duration::from_secs(3600) };
        let notes = run(req, &slot);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].phase, Phase::Failed);
        assert_eq!(notes[0].error, Some(EnumError::Capped));
    }

    #[test]
    fn blocking_enumerate_panics_on_the_ui_thread() {
        let temp = Temp::new("panic");
        let dir = temp.path().join("nope");
        let result = catch_unwind(AssertUnwindSafe(|| {
            let _mark = UiMark::new();
            let _ = enumerate_blocking(&dir, &live_token(), 1);
        }));
        assert!(!is_ui_thread());
        let err = result.expect_err("blocking enumerate must panic on the UI thread");
        let text = err.downcast_ref::<&str>().copied().unwrap_or("");
        assert!(text.contains("UI thread"), "{text}");
    }

    #[test]
    fn request_from_the_ui_thread_delivers_on_a_worker() {
        let _mark = UiMark::new();
        let temp = Temp::new("worker");
        fs::write(temp.path().join("a.txt"), b"a").unwrap();
        let slot = Arc::new(EnumSlot::new());
        let notes = run(basic_request(temp.path(), Arc::clone(&slot)), &slot);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].phase, Phase::Complete);
        assert_ne!(notes[0].worker, std::thread::current().id());
        assert_eq!(notes[0].listing.as_ref().unwrap().len(), 1);
    }

    #[test]
    #[ignore = "micro-benchmark: cargo test --release -- --ignored --nocapture enum_bench"]
    fn enum_bench() {
        let raw = std::env::var("MAGURO_ENUM_BENCH_DIRS").unwrap_or_default();
        let dirs: Vec<_> = raw.split(';').map(str::trim).filter(|dir| !dir.is_empty()).collect();
        if dirs.is_empty() {
            println!("enum_bench: MAGURO_ENUM_BENCH_DIRS is empty");
            return;
        }
        println!("enum_bench stride={ITEM_STRIDE}");
        for dir in dirs {
            let path = Path::new(dir);
            if !path.is_dir() {
                println!("enum_bench MISSING {dir}");
                continue;
            }
            let token = live_token();
            let warm = enumerate_blocking(path, &token, 1).unwrap();
            std::hint::black_box(warm.len());
            let mut native = Vec::with_capacity(5);
            let mut last = Listing::new();
            for _ in 0..5 {
                let started = Instant::now();
                last = enumerate_blocking(path, &token, 1).unwrap();
                native.push(started.elapsed().as_micros());
                std::hint::black_box(last.len());
            }
            let _ = std_fs_list(path);
            let mut std_us = Vec::with_capacity(5);
            let mut std_n = 0usize;
            for _ in 0..5 {
                let started = Instant::now();
                std_n = std_fs_list(path);
                std_us.push(started.elapsed().as_micros());
                std::hint::black_box(std_n);
            }
            let (n_med, n_min, n_max) = spread(&native);
            let (s_med, s_min, s_max) = spread(&std_us);
            let per = if last.len() == 0 { 0.0 } else { last.logical_bytes() as f64 / last.len() as f64 };
            println!(
                "enum_bench dir={dir} items={} std_items={std_n} native_us median={n_med} min={n_min} max={n_max} std_us median={s_med} min={s_min} max={s_max} logical_bytes={} heap_bytes={} bytes_per_item={per:.2} stride={ITEM_STRIDE}",
                last.len(),
                last.logical_bytes(),
                last.heap_bytes(),
            );
        }
    }

    fn spread(samples: &[u128]) -> (u128, u128, u128) {
        let mut sorted = samples.to_vec();
        sorted.sort_unstable();
        (sorted[sorted.len() / 2], sorted[0], *sorted.last().unwrap())
    }

    fn std_fs_list(dir: &Path) -> usize {
        let mut count = 0usize;
        let Ok(read) = fs::read_dir(dir) else { return 0 };
        for entry in read.flatten() {
            let name = entry.file_name();
            let meta = entry.metadata();
            let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
            let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
            let written = meta.as_ref().ok().and_then(|m| m.modified().ok());
            let created = meta.as_ref().ok().and_then(|m| m.created().ok());
            std::hint::black_box((name, size, is_dir, written, created));
            count += 1;
        }
        count
    }
}
