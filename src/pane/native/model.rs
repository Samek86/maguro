//! Sort and filter for one in-memory [`Listing`].
//!
//! Each display name gets one Windows sort key, built with
//! `LCMapStringEx(LOCALE_NAME_USER_DEFAULT, LCMAP_SORTKEY | NORM_IGNORECASE | SORT_DIGITSASNUMBERS)`.
//! [`make_keys`] keys whatever UTF-16 it is given, which tests pass as the real
//! file name. The model worker keys [`super::display`] instead.
//! `LOCALE_NAME_USER_DEFAULT` is a null locale name. Keys live only in memory:
//! a Windows update can change them, so they are never written out. The bytes
//! sit in one buffer with a sentinel offset table, the same shape as the
//! listing's name buffer. The view is `Vec<u32>` item indices. Rows and names
//! are not copied.
//!
//! Explorer (Windows 7 and later) orders names on this collation.
//! [`FolderPlacement::LikeExplorer`] puts the folder block first when ascending
//! and last when descending. The default is [`FolderPlacement::AlwaysFirst`],
//! which keeps folders above files in both directions.
//!
//! Nothing in the window calls this yet.

#![allow(dead_code)] // the drawn list calls this in a later change; no UI caller yet

use std::cmp::Ordering;
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering as AtomOrd};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::ThreadId;

use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Globalization::{
    LCMapStringEx, LCMAP_SORTKEY, NORM_IGNORECASE, SORT_DIGITSASNUMBERS, COMPARE_STRING_FLAGS,
};
use windows::Win32::UI::Shell::{AssocQueryStringW, PathMatchSpecW, ASSOCF_NONE, ASSOCSTR_FRIENDLYDOCNAME};
use windows::Win32::UI::WindowsAndMessaging::{IsWindow, PostMessageW};

use super::display::DisplayNames;
use super::enumerate::{assert_not_ui_thread, Item, Listing};

/// Below this many new names, sort keys are built on the calling thread.
/// At and above it, the work is split across `min(available_parallelism, 8)` threads.
/// Measured on a 4c/8t Ryzen 5 PRO 2400GE: parallel was already faster at
/// 4619 names, and about twice as fast at 101000 names (11 ms vs 22 ms).
pub(crate) const PARALLEL_MIN: usize = 4096;
const PARALLEL_CAP: usize = 8;

/// `LCMAP_SORTKEY` plus the compare flags. `cchDest` for this call is a byte count.
const SORT_KEY_FLAGS: u32 = LCMAP_SORTKEY | NORM_IGNORECASE.0 | SORT_DIGITSASNUMBERS.0;

/// Cache key for every folder. Not a real extension.
const FOLDER_CACHE: &str = "\0folder";
/// Cache key for a file with no extension.
const FILE_CACHE: &str = "\0file";

/// `CompareStringEx` flags that match [`SORT_KEY_FLAGS`] without `LCMAP_SORTKEY`.
pub(crate) fn name_cmp_flags() -> COMPARE_STRING_FLAGS {
    NORM_IGNORECASE | SORT_DIGITSASNUMBERS
}

/// How many threads `make_keys` would use for `n` new names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeyMode {
    /// Parallel at [`PARALLEL_MIN`] names and above.
    Auto,
    Single,
    Parallel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Column {
    Name,
    DateModified,
    Type,
    Size,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Direction {
    Ascending,
    Descending,
}

/// Where the folder block sits.
///
/// Explorer leads with folders when the column is ascending and trails them
/// when it is descending. That is [`FolderPlacement::LikeExplorer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FolderPlacement {
    LikeExplorer,
    AlwaysFirst,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SortSpec {
    pub column: Column,
    pub direction: Direction,
    pub folders: FolderPlacement,
}

impl Default for SortSpec {
    fn default() -> Self {
        Self { column: Column::Name, direction: Direction::Ascending, folders: FolderPlacement::AlwaysFirst }
    }
}

/// Sort keys for items `0..count`. An empty span means Windows could not build a key.
#[derive(Clone, Debug)]
pub(crate) struct NameKeys {
    bytes: Vec<u8>,
    /// `offs.len() == count + 1`. Key `i` is `bytes[offs[i]..offs[i + 1]]`.
    offs: Vec<u32>,
    /// FNV-1a of the first `count` names. A later snapshot reuses this prefix only when it matches.
    prefix_hash: u64,
}

impl NameKeys {
    fn empty() -> Self {
        Self { bytes: Vec::new(), offs: vec![0], prefix_hash: hash_names_n(0) }
    }

    pub(crate) fn count(&self) -> usize {
        self.offs.len().saturating_sub(1)
    }

    /// `None` when the span is empty (Windows failed, or the index is past the end).
    pub(crate) fn key(&self, index: usize) -> Option<&[u8]> {
        let start = *self.offs.get(index)? as usize;
        let end = *self.offs.get(index + 1)? as usize;
        if start >= end || end > self.bytes.len() {
            return None;
        }
        Some(&self.bytes[start..end])
    }

    /// Bytes of sort-key payload. The offset table is extra.
    pub(crate) fn key_bytes(&self) -> usize {
        self.bytes.len()
    }

    /// Payload plus the sentinel offset table.
    pub(crate) fn storage_bytes(&self) -> usize {
        self.bytes.len() + self.offs.len() * std::mem::size_of::<u32>()
    }

    pub(crate) fn bytes_per_item(&self) -> f64 {
        if self.count() == 0 {
            0.0
        } else {
            self.storage_bytes() as f64 / self.count() as f64
        }
    }
}

/// One sort key per distinct type name, and one type index per item.
/// `labels` is the friendly name for each type id, filled on the worker.
#[derive(Clone, Debug)]
pub(crate) struct TypeKeys {
    bytes: Vec<u8>,
    offs: Vec<u32>,
    item: Vec<u32>,
    labels: Vec<String>,
    by_ext: HashMap<String, u32>,
}

impl TypeKeys {
    fn empty() -> Self {
        Self { bytes: Vec::new(), offs: vec![0], item: Vec::new(), labels: Vec::new(), by_ext: HashMap::new() }
    }

    pub(crate) fn len(&self) -> usize {
        self.item.len()
    }

    /// Friendly type name for item `index`. Empty when this snapshot has no type row yet.
    pub(crate) fn label(&self, index: usize) -> &str {
        let Some(&id) = self.item.get(index) else { return "" };
        self.labels.get(id as usize).map(String::as_str).unwrap_or("")
    }

    fn span(&self, id: u32) -> &[u8] {
        let id = id as usize;
        let Some(start) = self.offs.get(id).copied() else { return &[] };
        let Some(end) = self.offs.get(id + 1).copied() else { return &[] };
        let start = start as usize;
        let end = end as usize;
        if start >= end || end > self.bytes.len() {
            &[]
        } else {
            &self.bytes[start..end]
        }
    }

    fn cmp_items(&self, a: u32, b: u32) -> Ordering {
        let left = self.item.get(a as usize).copied().map(|id| self.span(id)).unwrap_or(&[]);
        let right = self.item.get(b as usize).copied().map(|id| self.span(id)).unwrap_or(&[]);
        cmp_bytes(left, right)
    }
}

/// Sorted indices for one listing. `view` is `sorted` after the current filter.
/// `display` is what paint, name order, and the filter read. Identity means
/// the real file name.
pub(crate) struct ListModel {
    listing: Arc<Listing>,
    display: Arc<DisplayNames>,
    /// `a.s.ext` captured when `display` was built.
    show_ext: bool,
    /// Folder the names were listed from. Empty for a synthetic listing.
    dir: String,
    keys: NameKeys,
    types: Option<TypeKeys>,
    sort: SortSpec,
    filter: String,
    sorted: Vec<u32>,
    view: Vec<u32>,
}

impl ListModel {
    pub(crate) fn open(listing: Arc<Listing>, sort: SortSpec, filter: &str) -> Self {
        Self::open_with(listing, None, sort, filter)
    }

    pub(crate) fn open_with(listing: Arc<Listing>, base: Option<NameKeys>, sort: SortSpec, filter: &str) -> Self {
        let keys = make_keys_mode(&listing, base, KeyMode::Auto);
        let mut model = Self {
            listing,
            display: Arc::new(DisplayNames::identity()),
            show_ext: true,
            dir: String::new(),
            keys,
            types: None,
            sort,
            filter: filter.to_string(),
            sorted: Vec::new(),
            view: Vec::new(),
        };
        model.rebuild(false);
        model
    }

    /// The string paint draws. The real file name when no display cache was built.
    pub(crate) fn shown_units(&self, index: usize) -> &[u16] {
        if let Some(units) = self.display.units(index) {
            return units;
        }
        self.listing.name_units(index).unwrap_or(&[])
    }

    pub(crate) fn shown_name(&self, index: usize) -> String {
        String::from_utf16_lossy(self.shown_units(index))
    }

    pub(crate) fn display(&self) -> &Arc<DisplayNames> {
        &self.display
    }

    pub(crate) fn view(&self) -> &[u32] {
        &self.view
    }

    pub(crate) fn sorted(&self) -> &[u32] {
        &self.sorted
    }

    pub(crate) fn keys(&self) -> &NameKeys {
        &self.keys
    }

    pub(crate) fn listing(&self) -> &Arc<Listing> {
        &self.listing
    }

    pub(crate) fn spec(&self) -> SortSpec {
        self.sort
    }

    pub(crate) fn filter_spec(&self) -> &str {
        &self.filter
    }

    /// Friendly type name. Built on the worker with the sort keys. Empty if the item is missing.
    pub(crate) fn type_label(&self, index: usize) -> &str {
        self.types.as_ref().map(|types| types.label(index)).unwrap_or("")
    }

    /// Type-group id for this item. `u32::MAX` until the type pass has filled it.
    pub(crate) fn type_token(&self, index: usize) -> u32 {
        self.types.as_ref().and_then(|types| types.item.get(index).copied()).unwrap_or(u32::MAX)
    }

    /// Friendly name for a [`type_token`]. Empty when the token is unknown.
    pub(crate) fn token_label(&self, token: u32) -> &str {
        self.types.as_ref().and_then(|types| types.labels.get(token as usize).map(String::as_str)).unwrap_or("")
    }

    /// Friendly names are present for every row. The first paint can skip them.
    pub(crate) fn types_ready(&self) -> bool {
        self.types.as_ref().is_some_and(|types| types.len() == self.listing.len())
    }

    /// New column or direction. Name keys are kept. The filter is applied again.
    pub(crate) fn resort(&mut self, sort: SortSpec) {
        self.sort = sort;
        self.rebuild(false);
    }

    /// New `PathMatchSpecW` spec, applied to the full sorted order. `""` keeps every row.
    pub(crate) fn refilter(&mut self, spec: &str) {
        self.filter = spec.to_string();
        self.view = filter_rows(&self.listing, &self.display, &self.sorted, &self.filter);
    }

    /// `listing` is a later snapshot. Keys for a matching display-name prefix are kept.
    pub(crate) fn extend(&mut self, listing: Arc<Listing>) {
        let display = Arc::new(super::display::build(std::path::Path::new(&self.dir), &listing, self.show_ext));
        let old = std::mem::replace(&mut self.keys, NameKeys::empty());
        self.keys = keys_from(display.as_ref(), Some(old), KeyMode::Auto);
        if let Some(types) = self.types.take() {
            self.types = Some(type_keys(&listing, Some(types)));
        }
        self.display = display;
        self.listing = listing;
        self.rebuild(false);
    }

    fn rebuild(&mut self, defer_types: bool) {
        // Name, date, and size do not need type labels. The first paint skips
        // `AssocQueryStringW` and a later pass fills the Type column.
        let count = self.listing.len();
        let ready = self.types_ready();
        let skip = defer_types && self.sort.column != Column::Type;
        if !ready && !skip {
            let old = self.types.take();
            self.types = Some(type_keys(&self.listing, old));
            super::timing::mark_worker_extra("types_done", &format!("items={count}"));
        } else if skip && !ready {
            super::timing::mark_worker_extra("types_deferred", &format!("items={count}"));
        }
        self.sorted = sort(&self.listing, &self.keys, self.types.as_ref(), self.sort);
        super::timing::mark_worker_extra("sort_done", &format!("items={count}"));
        self.view = filter_rows(&self.listing, &self.display, &self.sorted, &self.filter);
    }
}

/// UTF-16 the sort key is built from. The listing's real name, or a display name.
trait NameAt: Sync {
    fn name_at(&self, index: usize) -> &[u16];
    fn name_len(&self) -> usize;
}

impl NameAt for Listing {
    fn name_at(&self, index: usize) -> &[u16] {
        self.name_units(index).unwrap_or(&[])
    }

    fn name_len(&self) -> usize {
        self.len()
    }
}

impl NameAt for DisplayNames {
    fn name_at(&self, index: usize) -> &[u16] {
        self.units(index).unwrap_or(&[])
    }

    fn name_len(&self) -> usize {
        self.len()
    }
}

/// Keys for `listing`. `base` is a previous snapshot: a matching name prefix is not rebuilt.
pub(crate) fn make_keys(listing: &Listing, base: Option<NameKeys>) -> NameKeys {
    make_keys_mode(listing, base, KeyMode::Auto)
}

pub(crate) fn make_keys_mode(listing: &Listing, base: Option<NameKeys>, mode: KeyMode) -> NameKeys {
    keys_from(listing, base, mode)
}

fn keys_from(names: &impl NameAt, base: Option<NameKeys>, mode: KeyMode) -> NameKeys {
    assert_not_ui_thread();
    let mut keys = reuse_prefix(names, base);
    let start = keys.count();
    let end = names.name_len();
    if start >= end {
        return keys;
    }
    let n = end - start;
    let workers = worker_count(n, mode);
    if workers == 1 {
        append_chunk(&mut keys, fill_chunk(names, start, end));
    } else {
        let chunks = std::thread::scope(|scope| {
            let mut joins = Vec::with_capacity(workers);
            for w in 0..workers {
                let a = start + n * w / workers;
                let b = start + n * (w + 1) / workers;
                joins.push(scope.spawn(move || fill_chunk(names, a, b)));
            }
            joins.into_iter().map(|join| join.join().expect("sort key thread")).collect::<Vec<_>>()
        });
        for chunk in chunks {
            append_chunk(&mut keys, chunk);
        }
    }
    keys.prefix_hash = hash_units(names, keys.count());
    keys
}

/// Total order. Unstable sort, deterministic because the comparator never returns `Equal` for two indices.
pub(crate) fn sort(listing: &Listing, keys: &NameKeys, types: Option<&TypeKeys>, spec: SortSpec) -> Vec<u32> {
    assert_not_ui_thread();
    let mut order: Vec<u32> = (0..listing.len() as u32).collect();
    order.sort_unstable_by(|&a, &b| cmp_spec(listing, keys, types, spec, a, b));
    order
}

/// Keep `order`'s sequence. Folders stay. `spec` is a `PathMatchSpecW` pattern (`*.txt;*.md`). Empty keeps everything.
/// This path matches the real file name. The model matches the display name as well.
pub(crate) fn filter(listing: &Listing, order: &[u32], spec: &str) -> Vec<u32> {
    filter_rows(listing, &DisplayNames::identity(), order, spec)
}

/// Folders stay, as before. A file stays when the pattern hits the name on screen
/// or, when that differs, the real file name (`*.txt` still finds `a.txt` shown as `a`).
fn filter_rows(listing: &Listing, display: &DisplayNames, order: &[u32], spec: &str) -> Vec<u32> {
    assert_not_ui_thread();
    if spec.is_empty() {
        return order.to_vec();
    }
    let pattern = HSTRING::from(spec);
    let mut name = Vec::new();
    let mut out = Vec::new();
    for &index in order {
        let Some(item) = listing.items().get(index as usize) else { continue };
        if item.is_dir != 0 {
            out.push(index);
            continue;
        }
        let raw = listing.name_units(index as usize).unwrap_or(&[]);
        let shown = display.units(index as usize).unwrap_or(raw);
        if spec_hit(&mut name, shown, &pattern) || (shown != raw && spec_hit(&mut name, raw, &pattern)) {
            out.push(index);
        }
    }
    out
}

fn spec_hit(name: &mut Vec<u16>, units: &[u16], pattern: &HSTRING) -> bool {
    name.clear();
    name.extend_from_slice(units);
    name.push(0);
    unsafe { PathMatchSpecW(PCWSTR(name.as_ptr()), pattern).as_bool() }
}

/// Friendly type name for an extension (`.txt`) or `""` when the name has none.
/// The result is cached for the process. Folders use one shared label inside [`type_keys`].
pub(crate) fn type_name(ext: &str) -> String {
    assert_not_ui_thread();
    let mut owned = ext.to_ascii_lowercase();
    if owned.is_empty() {
        return label_for_cache_key(FILE_CACHE);
    }
    if !owned.starts_with('.') {
        owned.insert(0, '.');
    }
    label_for_cache_key(&owned)
}

pub(crate) fn type_keys(listing: &Listing, base: Option<TypeKeys>) -> TypeKeys {
    assert_not_ui_thread();
    if let Some(base) = base {
        if base.item.len() <= listing.len() && prefix_types_match(listing, &base) {
            return extend_types(listing, base);
        }
    }
    extend_types(listing, TypeKeys::empty())
}

/// One posted model. The window message is only a nudge (`wParam` = generation, `lParam` = 1).
pub(crate) struct ModelNote {
    pub generation: u64,
    pub model: ListModel,
    pub worker: ThreadId,
}

pub(crate) struct ModelSlot {
    notes: Mutex<VecDeque<ModelNote>>,
    cv: Condvar,
}

impl ModelSlot {
    pub(crate) fn new() -> Self {
        Self { notes: Mutex::new(VecDeque::new()), cv: Condvar::new() }
    }

    pub(crate) fn push(&self, note: ModelNote) {
        let mut guard = self.notes.lock().unwrap_or_else(|err| err.into_inner());
        guard.push_back(note);
        self.cv.notify_all();
    }

    pub(crate) fn drain(&self) -> Vec<ModelNote> {
        let mut guard = self.notes.lock().unwrap_or_else(|err| err.into_inner());
        guard.drain(..).collect()
    }
}

pub(crate) struct ModelRequest {
    pub listing: Arc<Listing>,
    pub base_keys: Option<NameKeys>,
    pub sort: SortSpec,
    pub filter: String,
    pub generation: u64,
    pub token: Arc<AtomicU64>,
    pub hwnd: isize,
    pub msg: u32,
    pub slot: Arc<ModelSlot>,
    /// Navigation clock. `0` when timing is off.
    pub t0: u64,
    /// Skip type-name queries so the first screen can paint first.
    pub defer_types: bool,
    /// `a.s.ext` for this build. Display names and name keys use it.
    pub show_ext: bool,
    /// Folder that was listed. Empty skips localized names.
    pub dir: String,
}

/// Safe on the UI thread. Key making, sorting, and filtering run on `maguro-sort`.
/// A stale generation posts nothing.
pub(crate) fn request_model(req: ModelRequest) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new().name("maguro-sort".into()).spawn(move || model_worker(req)).expect("start list model thread")
}

fn model_worker(req: ModelRequest) {
    super::timing::set_clock(req.t0);
    super::timing::mark_worker("model_running");
    let worker = std::thread::current().id();
    if stale(&req.token, req.generation) {
        super::timing::set_clock(0);
        return;
    }
    let count = req.listing.len();
    let display = Arc::new(super::display::build(std::path::Path::new(&req.dir), &req.listing, req.show_ext));
    let keys = keys_from(display.as_ref(), req.base_keys, KeyMode::Auto);
    super::timing::mark_worker_extra("keys_done", &format!("items={count}"));
    if stale(&req.token, req.generation) {
        super::timing::set_clock(0);
        return;
    }
    let model = ListModel::from_ready(req.listing, display, req.show_ext, req.dir, keys, req.sort, req.filter, req.defer_types);
    if stale(&req.token, req.generation) {
        super::timing::set_clock(0);
        return;
    }
    let generation = req.generation;
    let hwnd = req.hwnd;
    let msg = req.msg;
    req.slot.push(ModelNote { generation, model, worker });
    post(hwnd, msg, generation);
    super::timing::set_clock(0);
}

impl ListModel {
    fn from_ready(
        listing: Arc<Listing>,
        display: Arc<DisplayNames>,
        show_ext: bool,
        dir: String,
        keys: NameKeys,
        sort: SortSpec,
        filter: String,
        defer_types: bool,
    ) -> Self {
        let mut model = Self { listing, display, show_ext, dir, keys, types: None, sort, filter, sorted: Vec::new(), view: Vec::new() };
        model.rebuild(defer_types);
        model
    }
}

fn stale(token: &AtomicU64, generation: u64) -> bool {
    token.load(AtomOrd::Acquire) != generation
}

fn post(hwnd_bits: isize, msg: u32, generation: u64) {
    super::timing::mark_worker("post_model");
    if hwnd_bits == 0 || msg == 0 {
        return;
    }
    unsafe {
        let hwnd = HWND(hwnd_bits as *mut c_void);
        if IsWindow(Some(hwnd)).as_bool() {
            let _ = PostMessageW(Some(hwnd), msg, WPARAM(generation as usize), LPARAM(1));
        }
    }
}

fn worker_count(n: usize, mode: KeyMode) -> usize {
    if n <= 1 {
        return 1;
    }
    match mode {
        KeyMode::Single => 1,
        KeyMode::Auto if n < PARALLEL_MIN => 1,
        KeyMode::Auto | KeyMode::Parallel => {
            let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
            cores.min(PARALLEL_CAP).min(n).max(1)
        }
    }
}

struct Chunk {
    bytes: Vec<u8>,
    /// `0` is a missing key. Other lengths are packed in order inside `bytes`.
    len: Vec<u32>,
}

fn fill_chunk(names: &impl NameAt, start: usize, end: usize) -> Chunk {
    let mut chunk = Chunk { bytes: Vec::with_capacity((end - start) * 24), len: Vec::with_capacity(end - start) };
    for index in start..end {
        let units = names.name_at(index);
        let before = chunk.bytes.len();
        if map_sort_key(units, &mut chunk.bytes) {
            let n = chunk.bytes.len() - before;
            match u32::try_from(n) {
                Ok(n) => chunk.len.push(n),
                Err(_) => {
                    chunk.bytes.truncate(before);
                    chunk.len.push(0);
                }
            }
        } else {
            chunk.bytes.truncate(before);
            chunk.len.push(0);
        }
    }
    chunk
}

fn append_chunk(keys: &mut NameKeys, chunk: Chunk) {
    if keys.offs.is_empty() {
        keys.offs.push(0);
    }
    let mut src = 0usize;
    for len in chunk.len {
        let end_now = *keys.offs.last().unwrap();
        if len == 0 {
            keys.offs.push(end_now);
            continue;
        }
        let n = len as usize;
        if src + n > chunk.bytes.len() || u32::try_from(keys.bytes.len() + n).is_err() {
            keys.offs.push(end_now);
            src = src.saturating_add(n);
            continue;
        }
        keys.bytes.extend_from_slice(&chunk.bytes[src..src + n]);
        src += n;
        keys.offs.push(keys.bytes.len() as u32);
    }
}

fn reuse_prefix(names: &impl NameAt, base: Option<NameKeys>) -> NameKeys {
    let Some(base) = base else { return NameKeys::empty() };
    if base.count() == 0 || base.count() > names.name_len() {
        return NameKeys::empty();
    }
    if base.prefix_hash != hash_units(names, base.count()) {
        return NameKeys::empty();
    }
    base
}

/// `cchDest` is in bytes when `LCMAP_SORTKEY` is set. The `windows` crate passes
/// the `&[u16]` length as `cchDest`, so that length is the byte count, not the
/// UTF-16 length. The buffer itself is twice as large, which is enough.
fn map_sort_key(name: &[u16], out: &mut Vec<u8>) -> bool {
    if name.is_empty() {
        return false;
    }
    std::thread_local! {
        static SCRATCH: std::cell::RefCell<Vec<u16>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    SCRATCH.with(|slot| {
        let mut scratch = slot.borrow_mut();
        write_sort_key(name, &mut scratch, out)
    })
}

fn write_sort_key(name: &[u16], scratch: &mut Vec<u16>, out: &mut Vec<u8>) -> bool {
    let guess = name.len().saturating_mul(4).saturating_add(32);
    scratch.resize(guess, 0);
    let wrote = unsafe { LCMapStringEx(PCWSTR::null(), SORT_KEY_FLAGS, name, Some(scratch.as_mut_slice()), None, None, LPARAM(0)) };
    if wrote > 0 {
        append_mapped(scratch, wrote as usize, out);
        return true;
    }
    let need = unsafe { LCMapStringEx(PCWSTR::null(), SORT_KEY_FLAGS, name, None, None, None, LPARAM(0)) };
    if need <= 0 {
        return false;
    }
    scratch.resize(need as usize, 0);
    let wrote = unsafe { LCMapStringEx(PCWSTR::null(), SORT_KEY_FLAGS, name, Some(scratch.as_mut_slice()), None, None, LPARAM(0)) };
    if wrote <= 0 {
        return false;
    }
    append_mapped(scratch, wrote as usize, out);
    true
}

fn append_mapped(scratch: &[u16], nbytes: usize, out: &mut Vec<u8>) {
    let nbytes = nbytes.min(scratch.len().saturating_mul(2));
    let bytes = unsafe { std::slice::from_raw_parts(scratch.as_ptr() as *const u8, nbytes) };
    out.extend_from_slice(bytes);
}

fn cmp_bytes(a: &[u8], b: &[u8]) -> Ordering {
    let n = a.len().min(b.len());
    a[..n].cmp(&b[..n]).then(a.len().cmp(&b.len()))
}

fn cmp_spec(listing: &Listing, keys: &NameKeys, types: Option<&TypeKeys>, spec: SortSpec, a: u32, b: u32) -> Ordering {
    let asc = cmp_asc(listing, keys, types, spec.column, a, b);
    match (spec.folders, spec.direction) {
        (FolderPlacement::LikeExplorer, Direction::Ascending) | (FolderPlacement::AlwaysFirst, Direction::Ascending) => asc,
        (FolderPlacement::LikeExplorer, Direction::Descending) => asc.reverse(),
        (FolderPlacement::AlwaysFirst, Direction::Descending) => {
            let folders = folder_rank(listing, a, b);
            if folders != Ordering::Equal {
                folders
            } else {
                asc.reverse()
            }
        }
    }
}

fn cmp_asc(listing: &Listing, keys: &NameKeys, types: Option<&TypeKeys>, column: Column, a: u32, b: u32) -> Ordering {
    let (Some(left), Some(right)) = (listing.items().get(a as usize), listing.items().get(b as usize)) else {
        return a.cmp(&b);
    };
    let folders = dir_rank(left).cmp(&dir_rank(right));
    if folders != Ordering::Equal {
        return folders;
    }
    let primary = match column {
        Column::Name => Ordering::Equal,
        Column::DateModified => left.written.cmp(&right.written),
        Column::Size if left.is_dir != 0 => Ordering::Equal,
        Column::Size => left.size.cmp(&right.size),
        Column::Type => types.map(|types| types.cmp_items(a, b)).unwrap_or(Ordering::Equal),
    };
    if primary != Ordering::Equal {
        return primary;
    }
    cmp_name(listing, keys, a, b)
}

fn folder_rank(listing: &Listing, a: u32, b: u32) -> Ordering {
    match (listing.items().get(a as usize), listing.items().get(b as usize)) {
        (Some(left), Some(right)) => dir_rank(left).cmp(&dir_rank(right)),
        _ => a.cmp(&b),
    }
}

fn dir_rank(item: &Item) -> u8 {
    u8::from(item.is_dir == 0)
}

fn cmp_name(listing: &Listing, keys: &NameKeys, a: u32, b: u32) -> Ordering {
    match (keys.key(a as usize), keys.key(b as usize)) {
        (Some(left), Some(right)) => {
            let ord = cmp_bytes(left, right);
            if ord != Ordering::Equal {
                ord
            } else {
                raw_name(listing, a, b)
            }
        }
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => {
            let left = listing.name_units(a as usize).unwrap_or(&[]);
            let right = listing.name_units(b as usize).unwrap_or(&[]);
            natural_cmp(left, right).then_with(|| raw_name(listing, a, b))
        }
    }
}

fn raw_name(listing: &Listing, a: u32, b: u32) -> Ordering {
    let left = listing.name_units(a as usize).unwrap_or(&[]);
    let right = listing.name_units(b as usize).unwrap_or(&[]);
    left.cmp(right).then(a.cmp(&b))
}

/// Digits as numbers, ASCII case folded. Used only when Windows could not build a key.
fn natural_cmp(a: &[u16], b: &[u16]) -> Ordering {
    let (mut i, mut j) = (0usize, 0usize);
    let mut zero_bias = Ordering::Equal;
    while i < a.len() && j < b.len() {
        if is_digit(a[i]) && is_digit(b[j]) {
            let (za, ia, ea) = split_digits(a, i);
            let (zb, ib, eb) = split_digits(b, j);
            i = ea;
            j = eb;
            let ord = (ea - ia).cmp(&(eb - ib)).then_with(|| a[ia..ea].cmp(&b[ib..eb]));
            if ord != Ordering::Equal {
                return ord;
            }
            if zero_bias == Ordering::Equal {
                zero_bias = za.cmp(&zb);
            }
            continue;
        }
        let fa = fold_ascii(a[i]);
        let fb = fold_ascii(b[j]);
        if fa != fb {
            return fa.cmp(&fb);
        }
        i += 1;
        j += 1;
    }
    (a.len() - i).cmp(&(b.len() - j)).then(zero_bias)
}

fn split_digits(name: &[u16], start: usize) -> (usize, usize, usize) {
    let mut zeros = start;
    while zeros < name.len() && name[zeros] == b'0' as u16 {
        zeros += 1;
    }
    let mut end = zeros;
    while end < name.len() && is_digit(name[end]) {
        end += 1;
    }
    (zeros - start, zeros, end)
}

fn is_digit(unit: u16) -> bool {
    (b'0' as u16..=b'9' as u16).contains(&unit)
}

fn fold_ascii(unit: u16) -> u16 {
    if (b'A' as u16..=b'Z' as u16).contains(&unit) {
        unit + 32
    } else {
        unit
    }
}

fn hash_units(names: &impl NameAt, count: usize) -> u64 {
    let mut hash = hash_names_n(0);
    let count = count.min(names.name_len());
    for index in 0..count {
        let units = names.name_at(index);
        for &unit in units {
            hash ^= u64::from(unit);
            hash = hash.wrapping_mul(0x100000001b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash ^ count as u64
}

fn hash_names_n(count: usize) -> u64 {
    0xcbf29ce484222325u64 ^ count as u64
}

fn prefix_types_match(listing: &Listing, base: &TypeKeys) -> bool {
    let mut key = String::new();
    for index in 0..base.item.len() {
        write_item_key(listing, index, &mut key);
        match base.by_ext.get(&key) {
            Some(&id) if id == base.item[index] => {}
            _ => return false,
        }
    }
    true
}

fn extend_types(listing: &Listing, mut types: TypeKeys) -> TypeKeys {
    let mut key = String::new();
    let start = types.item.len();
    for index in start..listing.len() {
        write_item_key(listing, index, &mut key);
        let id = intern_type(&mut types, &key);
        types.item.push(id);
    }
    types
}

fn intern_type(types: &mut TypeKeys, key: &str) -> u32 {
    if let Some(&id) = types.by_ext.get(key) {
        return id;
    }
    if types.offs.is_empty() {
        types.offs.push(0);
    }
    let label = label_for_cache_key(key);
    let wide: Vec<u16> = label.encode_utf16().collect();
    let before = types.bytes.len();
    if !map_sort_key(&wide, &mut types.bytes) {
        types.bytes.truncate(before);
        types.bytes.extend_from_slice(label.as_bytes());
        if types.bytes.len() == before {
            types.bytes.push(0);
        }
    }
    types.labels.push(label);
    let end = u32::try_from(types.bytes.len()).unwrap_or(before as u32);
    if end as usize != types.bytes.len() {
        types.bytes.truncate(before);
        types.bytes.push(0);
    }
    types.offs.push(types.bytes.len() as u32);
    let id = (types.offs.len() - 2) as u32;
    types.by_ext.insert(key.to_string(), id);
    id
}

fn write_item_key(listing: &Listing, index: usize, out: &mut String) {
    out.clear();
    let Some(item) = listing.items().get(index) else {
        out.push_str(FILE_CACHE);
        return;
    };
    if item.is_dir != 0 {
        out.push_str(FOLDER_CACHE);
        return;
    }
    let Some(units) = listing.name_units(index) else {
        out.push_str(FILE_CACHE);
        return;
    };
    match extension_units(units) {
        Some(ext) => {
            for unit in char::decode_utf16(ext.iter().copied()) {
                out.push(unit.unwrap_or('\u{FFFD}'));
            }
            out.make_ascii_lowercase();
        }
        None => out.push_str(FILE_CACHE),
    }
}

fn extension_units(units: &[u16]) -> Option<&[u16]> {
    let dot = units.iter().rposition(|&unit| unit == b'.' as u16)?;
    if dot == 0 || dot + 1 >= units.len() {
        None
    } else {
        Some(&units[dot..])
    }
}

/// Extension the type-name cache uses, including the dot, lowercased.
/// A leading dot (`.gitignore`) and a trailing dot have none. The icon resolver
/// uses this so a file is classified once. It does not call `AssocQueryStringW`.
pub(crate) fn shared_ext(name: &str) -> Option<String> {
    let units: Vec<u16> = name.encode_utf16().collect();
    let ext = extension_units(&units)?;
    let mut text = String::from_utf16_lossy(ext);
    text.make_ascii_lowercase();
    Some(text)
}

fn label_for_cache_key(key: &str) -> String {
    if let Some(hit) = load_cache(key) {
        return hit;
    }
    let label = match key {
        // "." is the shell's generic file type ("File", localized). "Directory" is "File folder".
        FOLDER_CACHE => query_assoc("Directory").unwrap_or_else(|| "File folder".to_string()),
        FILE_CACHE => query_assoc(".").unwrap_or_else(|| "File".to_string()),
        ext => query_assoc(ext).unwrap_or_else(|| fallback_type_name(ext)),
    };
    store_cache(key, &label);
    label
}

/// Shell type name when `AssocQueryStringW` has none. A Japanese or Korean
/// Windows says `ZZQ ファイル` / `ZZQ 파일`, not the English `ZZQ File`.
fn fallback_type_name(ext: &str) -> String {
    let bare = ext.trim().trim_start_matches('.');
    if !bare.is_empty() {
        if let Some(name) = super::icons::file_type_name(&format!("file.{bare}")) {
            return name;
        }
    }
    super::icons::file_type_name("file").unwrap_or_default()
}

fn query_assoc(assoc: &str) -> Option<String> {
    let mut buf = vec![0u16; 256];
    let mut n = buf.len() as u32;
    let mut hr = unsafe {
        AssocQueryStringW(
            ASSOCF_NONE,
            ASSOCSTR_FRIENDLYDOCNAME,
            &HSTRING::from(assoc),
            PCWSTR::null(),
            Some(PWSTR(buf.as_mut_ptr())),
            &mut n,
        )
    };
    if hr.is_err() && (n as usize) > buf.len() && (n as usize) < 4096 {
        buf.resize(n as usize, 0);
        n = buf.len() as u32;
        hr = unsafe {
            AssocQueryStringW(
                ASSOCF_NONE,
                ASSOCSTR_FRIENDLYDOCNAME,
                &HSTRING::from(assoc),
                PCWSTR::null(),
                Some(PWSTR(buf.as_mut_ptr())),
                &mut n,
            )
        };
    }
    if hr.is_err() {
        return None;
    }
    let end = buf.iter().position(|&unit| unit == 0).unwrap_or(buf.len().min(n as usize));
    let text = String::from_utf16_lossy(&buf[..end]).trim().to_string();
    (!text.is_empty()).then_some(text)
}

fn type_cache() -> &'static Mutex<HashMap<String, String>> {
    static CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn load_cache(key: &str) -> Option<String> {
    type_cache().lock().unwrap_or_else(|err| err.into_inner()).get(key).cloned()
}

fn store_cache(key: &str, value: &str) {
    type_cache().lock().unwrap_or_else(|err| err.into_inner()).insert(key.to_string(), value.to_string());
}

#[cfg(test)]
mod tests {
    use std::fs::{self, OpenOptions};
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering as AtomOrd};
    use std::sync::Arc;
    use std::time::{Duration, Instant, UNIX_EPOCH};

    use windows::Win32::Globalization::{
        CompareStringEx, CSTR_EQUAL, CSTR_GREATER_THAN, CSTR_LESS_THAN,
    };
    use windows::Win32::UI::Shell::StrCmpLogicalW;
    use windows::core::PCWSTR;

    use super::super::enumerate::{enumerate_blocking, Generation};
    use super::*;

    fn live() -> AtomicU64 {
        AtomicU64::new(1)
    }

    struct Temp(PathBuf);

    impl Temp {
        fn new(label: &str) -> Self {
            static N: AtomicU64 = AtomicU64::new(0);
            let id = N.fetch_add(1, AtomOrd::Relaxed);
            let path = std::env::temp_dir().join(format!("maguro-sort-{label}-{id}-{}", std::process::id()));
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
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct UiMark;
    impl UiMark {
        fn new() -> Self {
            super::super::enumerate::mark_ui_thread();
            Self
        }
    }
    impl Drop for UiMark {
        fn drop(&mut self) {
            super::super::enumerate::unmark_ui_thread();
        }
    }

    fn touch(path: &Path, secs: u64) {
        let file = OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(UNIX_EPOCH + Duration::from_secs(secs)).unwrap();
    }

    fn list_temp(dir: &Path) -> Arc<Listing> {
        Arc::new(enumerate_blocking(dir, &live(), 1).unwrap())
    }

    fn names(listing: &Listing, order: &[u32]) -> Vec<String> {
        order.iter().map(|&index| listing.name(index as usize).unwrap_or_default()).collect()
    }

    fn user_cmp(a: &[u16], b: &[u16]) -> Ordering {
        let result = unsafe { CompareStringEx(PCWSTR::null(), name_cmp_flags(), a, b, None, None, None) };
        if result == CSTR_LESS_THAN {
            Ordering::Less
        } else if result == CSTR_EQUAL {
            Ordering::Equal
        } else if result == CSTR_GREATER_THAN {
            Ordering::Greater
        } else {
            a.cmp(b)
        }
    }

    fn logical_cmp(a: &[u16], b: &[u16]) -> Ordering {
        let mut left = Vec::with_capacity(a.len() + 1);
        let mut right = Vec::with_capacity(b.len() + 1);
        left.extend_from_slice(a);
        right.extend_from_slice(b);
        left.push(0);
        right.push(0);
        unsafe { StrCmpLogicalW(PCWSTR(left.as_ptr()), PCWSTR(right.as_ptr())) }.cmp(&0)
    }

    fn spec_of(column: Column, direction: Direction, folders: FolderPlacement) -> SortSpec {
        SortSpec { column, direction, folders }
    }

    fn oracle(listing: &Listing, spec: SortSpec, a: u32, b: u32) -> Ordering {
        let asc = oracle_asc(listing, spec.column, a, b);
        match (spec.folders, spec.direction) {
            (FolderPlacement::LikeExplorer, Direction::Ascending) | (FolderPlacement::AlwaysFirst, Direction::Ascending) => asc,
            (FolderPlacement::LikeExplorer, Direction::Descending) => asc.reverse(),
            (FolderPlacement::AlwaysFirst, Direction::Descending) => {
                let folders = oracle_folder(listing, a, b);
                if folders != Ordering::Equal {
                    folders
                } else {
                    asc.reverse()
                }
            }
        }
    }

    fn oracle_folder(listing: &Listing, a: u32, b: u32) -> Ordering {
        let left = listing.items()[a as usize].is_dir == 0;
        let right = listing.items()[b as usize].is_dir == 0;
        left.cmp(&right)
    }

    fn oracle_asc(listing: &Listing, column: Column, a: u32, b: u32) -> Ordering {
        let left = &listing.items()[a as usize];
        let right = &listing.items()[b as usize];
        let folders = (left.is_dir == 0).cmp(&(right.is_dir == 0));
        if folders != Ordering::Equal {
            return folders;
        }
        let primary = match column {
            Column::Name => Ordering::Equal,
            Column::DateModified => left.written.cmp(&right.written),
            Column::Size if left.is_dir != 0 => Ordering::Equal,
            Column::Size => left.size.cmp(&right.size),
            Column::Type => {
                let la = type_label(listing, a);
                let lb = type_label(listing, b);
                let wa: Vec<u16> = la.encode_utf16().collect();
                let wb: Vec<u16> = lb.encode_utf16().collect();
                user_cmp(&wa, &wb)
            }
        };
        if primary != Ordering::Equal {
            return primary;
        }
        let na = listing.name_units(a as usize).unwrap_or(&[]);
        let nb = listing.name_units(b as usize).unwrap_or(&[]);
        user_cmp(na, nb).then_with(|| na.cmp(nb)).then(a.cmp(&b))
    }

    fn type_label(listing: &Listing, index: u32) -> String {
        if listing.items()[index as usize].is_dir != 0 {
            return label_for_cache_key(FOLDER_CACHE);
        }
        let units = listing.name_units(index as usize).unwrap_or(&[]);
        match extension_units(units) {
            Some(ext) => type_name(&String::from_utf16_lossy(ext)),
            None => type_name(""),
        }
    }

    fn assert_oracle(listing: &Listing, order: &[u32], spec: SortSpec) {
        assert_eq!(order.len(), listing.len(), "{}", spec_label(spec));
        let mut seen = vec![false; listing.len()];
        for &index in order {
            let slot = index as usize;
            assert!(!seen[slot], "duplicate {}", listing.name(slot).unwrap_or_default());
            seen[slot] = true;
        }
        for pair in order.windows(2) {
            let ord = oracle(listing, spec, pair[0], pair[1]);
            assert_eq!(
                ord,
                Ordering::Less,
                "{:?} {} then {}",
                spec,
                listing.name(pair[0] as usize).unwrap_or_default(),
                listing.name(pair[1] as usize).unwrap_or_default()
            );
        }
    }

    fn spec_label(spec: SortSpec) -> String {
        format!("{:?} {:?} {:?}", spec.column, spec.direction, spec.folders)
    }

    fn sample_folder() -> (Temp, Arc<Listing>) {
        let temp = Temp::new("cols");
        fs::create_dir(temp.path().join("dir_b")).unwrap();
        fs::create_dir(temp.path().join("dir_a")).unwrap();
        let files = [
            ("a.txt", 10u64, 1_700_000_010u64),
            ("m.txt", 10, 1_700_000_030),
            ("big.txt", 100, 1_700_000_020),
            ("small.txt", 1, 1_700_000_010),
            ("notes.md", 20, 1_700_000_040),
            ("photo.jpg", 50, 1_700_000_005),
            ("weird.zzq", 5, 1_700_000_050),
            ("noext", 8, 1_700_000_015),
            ("file2.txt", 3, 1_700_000_012),
            ("file10.txt", 3, 1_700_000_011),
            ("file02.txt", 3, 1_700_000_013),
        ];
        for (name, size, secs) in files {
            let path = temp.path().join(name);
            fs::write(&path, vec![0u8; size as usize]).unwrap();
            touch(&path, secs);
        }
        let listing = list_temp(temp.path());
        (temp, listing)
    }

    fn tricky() -> Vec<String> {
        let mut names = vec![
            "file2.txt".into(),
            "file10.txt".into(),
            "file02.txt".into(),
            "File2.txt".into(),
            "file2.TXT".into(),
            " file.txt".into(),
            "file .txt".into(),
            ".hidden".into(),
            "a-b".into(),
            "a_b".into(),
            "a b".into(),
            "a(1)".into(),
            "a(2)".into(),
            "a(10)".into(),
            "a.txt".into(),
            "ａ.txt".into(),
            "e.txt".into(),
            "é.txt".into(),
            "è.txt".into(),
            "は.txt".into(),
            "ハ.txt".into(),
            "葉.txt".into(),
            "가.txt".into(),
            "나.txt".into(),
            "😀.txt".into(),
            "🙂.txt".into(),
            format!("n{}", "0".repeat(40)),
            format!("n1{}", "0".repeat(39)),
            format!("d{}", "9".repeat(30)),
            format!("d{}", "1".repeat(30)),
            "d2".into(),
            format!("d1{}", "0".repeat(20)),
            "co-op".into(),
            "co_op".into(),
            "coop".into(),
        ];
        names.sort();
        names.dedup();
        names
    }

    #[test]
    fn key_order_matches_compare_string_ex() {
        let mut listing = Listing::new();
        for name in tricky() {
            listing.push_synthetic(&name, 1, 1, false);
        }
        let keys = make_keys(&listing, None);
        let mut diffs = Vec::new();
        for i in 0..listing.len() {
            for j in (i + 1)..listing.len() {
                let left = listing.name_units(i).unwrap();
                let right = listing.name_units(j).unwrap();
                let by_key = cmp_bytes(keys.key(i).unwrap(), keys.key(j).unwrap());
                let by_api = user_cmp(left, right);
                assert_eq!(by_key, by_api, "{} vs {}", listing.name(i).unwrap(), listing.name(j).unwrap());
                let by_logical = logical_cmp(left, right);
                if by_logical != by_api {
                    diffs.push(format!(
                        "logical_diff left={} right={} key={by_api:?} logical={by_logical:?}",
                        listing.name(i).unwrap(),
                        listing.name(j).unwrap()
                    ));
                }
            }
        }
        println!("logical_diff_count={}", diffs.len());
        for line in diffs.iter().take(80) {
            println!("{line}");
        }
        let spec = SortSpec::default();
        let order = sort(&listing, &keys, None, spec);
        assert_oracle(&listing, &order, spec);
        let pos = |name: &str| order.iter().position(|&index| listing.name(index as usize).as_deref() == Some(name)).unwrap();
        assert!(pos("file2.txt") < pos("file10.txt"));
        assert!(pos("file02.txt") < pos("file10.txt"));
        assert!(pos("a(2)") < pos("a(10)"));
    }

    #[test]
    fn column_order_on_a_temp_folder() {
        let (_temp, listing) = sample_folder();
        assert!(listing.len() >= 13, "len {}", listing.len());
        for folders in [FolderPlacement::LikeExplorer, FolderPlacement::AlwaysFirst] {
            for column in [Column::Name, Column::DateModified, Column::Type, Column::Size] {
                for direction in [Direction::Ascending, Direction::Descending] {
                    let spec = spec_of(column, direction, folders);
                    let keys = make_keys(&listing, None);
                    let types = (column == Column::Type).then(|| type_keys(&listing, None));
                    let order = sort(&listing, &keys, types.as_ref(), spec);
                    assert_oracle(&listing, &order, spec);
                }
            }
        }
        let keys = make_keys(&listing, None);
        let asc = sort(&listing, &keys, None, SortSpec::default());
        let asc_names = names(&listing, &asc);
        let folders: Vec<_> = asc_names.iter().take_while(|name| name.starts_with("dir_")).cloned().collect();
        assert_eq!(folders, ["dir_a".to_string(), "dir_b".to_string()]);
        let file2 = asc.iter().position(|&i| listing.name(i as usize).as_deref() == Some("file2.txt")).unwrap();
        let file10 = asc.iter().position(|&i| listing.name(i as usize).as_deref() == Some("file10.txt")).unwrap();
        let file02 = asc.iter().position(|&i| listing.name(i as usize).as_deref() == Some("file02.txt")).unwrap();
        assert!(file2 < file10 && file02 < file10);

        let desc = spec_of(Column::Name, Direction::Descending, FolderPlacement::LikeExplorer);
        let down = sort(&listing, &keys, None, desc);
        let down_names = names(&listing, &down);
        assert!(down_names.last().unwrap().starts_with("dir_"), "{down_names:?}");
        assert!(!down_names.first().unwrap().starts_with("dir_"));

        let always = spec_of(Column::Name, Direction::Descending, FolderPlacement::AlwaysFirst);
        let pinned = names(&listing, &sort(&listing, &keys, None, always));
        assert!(pinned[0].starts_with("dir_") && pinned[1].starts_with("dir_"), "{pinned:?}");
    }

    /// The default and a restored column sort keep the folder block above the files.
    #[test]
    fn default_and_restored_sort_keep_folders_first() {
        let mut listing = Listing::new();
        listing.push_synthetic("zeta", 100, 1, true);
        listing.push_synthetic("inbox", 500, 1, true);
        listing.push_synthetic("alpha.txt", 400, 10, false);
        listing.push_synthetic("bravo.dat", 50, 20, false);
        let keys = make_keys(&listing, None);
        let order = |spec: SortSpec| names(&listing, &sort(&listing, &keys, None, spec));
        let def = SortSpec::default();
        assert_eq!(def.column, Column::Name);
        assert_eq!(def.direction, Direction::Ascending);
        assert_eq!(def.folders, FolderPlacement::AlwaysFirst);
        assert_eq!(order(def), ["inbox", "zeta", "alpha.txt", "bravo.dat"]);

        let name_desc = super::super::snap::sort_of(Column::Name, Direction::Descending);
        assert_eq!(name_desc.folders, FolderPlacement::AlwaysFirst);
        assert_eq!(order(name_desc), ["zeta", "inbox", "bravo.dat", "alpha.txt"]);

        let date_desc = super::super::snap::sort_of(Column::DateModified, Direction::Descending);
        assert_eq!(date_desc.column, Column::DateModified);
        assert_eq!(date_desc.direction, Direction::Descending);
        assert_eq!(date_desc.folders, FolderPlacement::AlwaysFirst);
        assert_eq!(order(date_desc), ["inbox", "zeta", "alpha.txt", "bravo.dat"]);

        let clicked = super::super::layout::next_sort(def, Column::DateModified);
        assert_eq!(clicked, date_desc);
        assert_eq!(order(clicked), order(date_desc));

        let explorer = spec_of(Column::DateModified, Direction::Descending, FolderPlacement::LikeExplorer);
        assert_eq!(order(explorer), ["alpha.txt", "bravo.dat", "inbox", "zeta"]);
    }

    #[test]
    fn size_and_date_ties_use_the_name() {
        let mut listing = Listing::new();
        listing.push_synthetic("dir_b", 50, 999, true);
        listing.push_synthetic("dir_a", 10, 999, true);
        listing.push_synthetic("m", 20, 10, false);
        listing.push_synthetic("a", 20, 10, false);
        listing.push_synthetic("A", 20, 10, false);
        listing.push_synthetic("big", 5, 100, false);
        listing.push_synthetic("small", 40, 1, false);
        let keys = make_keys(&listing, None);
        let size_asc = spec_of(Column::Size, Direction::Ascending, FolderPlacement::LikeExplorer);
        assert_eq!(
            names(&listing, &sort(&listing, &keys, None, size_asc)),
            ["dir_a", "dir_b", "small", "A", "a", "m", "big"]
        );
        let size_desc = spec_of(Column::Size, Direction::Descending, FolderPlacement::LikeExplorer);
        assert_eq!(
            names(&listing, &sort(&listing, &keys, None, size_desc)),
            ["big", "m", "a", "A", "small", "dir_b", "dir_a"]
        );
        let date_asc = spec_of(Column::DateModified, Direction::Ascending, FolderPlacement::LikeExplorer);
        let dated = names(&listing, &sort(&listing, &keys, None, date_asc));
        assert_eq!(&dated[..2], ["dir_a", "dir_b"]);
        let files: Vec<_> = dated.into_iter().filter(|name| !name.starts_with("dir_")).collect();
        assert_eq!(files, ["big", "A", "a", "m", "small"]);
    }

    #[test]
    fn type_column_uses_the_friendly_name() {
        let mut listing = Listing::new();
        listing.push_synthetic("z.txt", 1, 1, false);
        listing.push_synthetic("a.txt", 1, 1, false);
        listing.push_synthetic("b.md", 1, 1, false);
        listing.push_synthetic("c.jpg", 1, 1, false);
        listing.push_synthetic("d.zzq", 1, 1, false);
        listing.push_synthetic("noext", 1, 1, false);
        listing.push_synthetic("dir_b", 1, 0, true);
        listing.push_synthetic("dir_a", 1, 0, true);
        for (ext, label) in [(".txt", type_name(".txt")), (".md", type_name(".md")), (".jpg", type_name(".jpg")), (".zzq", type_name(".zzq")), ("", type_name(""))] {
            println!("type_name {ext:?} = {label}");
            assert!(!label.is_empty(), "{ext}");
        }
        let zzq = type_name(".zzq");
        assert!(zzq.to_ascii_uppercase().contains("ZZQ"), "{zzq}");
        assert_ne!(fallback_type_name(".txt"), "TXT File");
        assert!(!fallback_type_name(".txt").is_empty());
        assert_ne!(fallback_type_name(".zzq"), "ZZQ File");
        assert_ne!(fallback_type_name(""), "File");
        assert!(!fallback_type_name("").is_empty());
        let keys = make_keys(&listing, None);
        let types = type_keys(&listing, None);
        let spec = spec_of(Column::Type, Direction::Ascending, FolderPlacement::LikeExplorer);
        let order = sort(&listing, &keys, Some(&types), spec);
        assert_oracle(&listing, &order, spec);
        let got = names(&listing, &order);
        assert_eq!(&got[..2], ["dir_a", "dir_b"]);
        let txt: Vec<_> = got.iter().filter(|name| name.ends_with(".txt")).cloned().collect();
        assert_eq!(txt, ["a.txt", "z.txt"]);
    }

    /// Explorer's Type column is the extension, including types whose icon is per file.
    #[test]
    fn per_file_extensions_share_one_type_name() {
        let exe = type_name(".exe");
        assert_eq!(exe, type_name(".EXE"));
        assert_eq!(exe, type_name("exe"));
        let lnk = type_name(".lnk");
        assert_eq!(lnk, type_name(".LNK"));
        assert_ne!(exe, lnk);
        let mut listing = Listing::new();
        listing.push_synthetic("a.exe", 1, 1, false);
        listing.push_synthetic("b.EXE", 1, 1, false);
        listing.push_synthetic("c.lnk", 1, 1, false);
        let types = type_keys(&listing, None);
        assert_eq!(types.label(0), types.label(1));
        assert_eq!(types.label(0), exe);
        assert_eq!(types.label(2), lnk);
        assert_eq!(shared_ext("a.EXE").as_deref(), Some(".exe"));
        assert_eq!(shared_ext("shortcut.LNK").as_deref(), Some(".lnk"));
        assert_eq!(shared_ext("readme"), None);
        assert_eq!(shared_ext(".gitignore"), None);
        assert_eq!(shared_ext("file."), None);
    }

    #[test]
    fn filter_keeps_folders_and_the_sort() {
        let (_temp, listing) = sample_folder();
        let model = ListModel::open(Arc::clone(&listing), SortSpec::default(), "");
        assert_eq!(model.view().len(), listing.len());
        let mut model = model;
        model.refilter("*.txt");
        let txt = names(listing.as_ref(), model.view());
        assert!(txt.iter().any(|name| name == "dir_a"));
        assert!(txt.iter().any(|name| name == "dir_b"));
        assert!(txt.iter().all(|name| name.starts_with("dir_") || name.ends_with(".txt")), "{txt:?}");
        assert!(!txt.iter().any(|name| name.ends_with(".md") || name.ends_with(".jpg")));
        model.refilter("*.txt;*.md");
        let both = names(listing.as_ref(), model.view());
        assert!(both.iter().any(|name| name == "notes.md"));
        assert!(both.iter().any(|name| name == "a.txt"));
        assert!(!both.iter().any(|name| name.ends_with(".jpg")));
        model.refilter("*.qqqq");
        let none = names(listing.as_ref(), model.view());
        assert_eq!(none, ["dir_a".to_string(), "dir_b".to_string()]);
        model.refilter("");
        assert_eq!(model.view().len(), listing.len());
        let sorted_names = names(listing.as_ref(), model.sorted());
        let view_names = names(listing.as_ref(), model.view());
        assert_eq!(sorted_names, view_names);
    }

    #[test]
    fn name_order_follows_the_display_name_and_keeps_folders_first() {
        let mut listing = Listing::new();
        listing.push_synthetic("n.txt", 1, 1, false);
        listing.push_synthetic("n.a.zzq", 1, 1, false);
        listing.push_synthetic("dir", 1, 0, true);
        let listing = Arc::new(listing);
        let hidden = Arc::new(super::super::display::build(Path::new(""), &listing, false));
        let shown = Arc::new(super::super::display::build(Path::new(""), &listing, true));
        assert_eq!(hidden.text(&listing, 0), "n");
        assert_eq!(hidden.text(&listing, 1), "n.a.zzq");
        assert_eq!(shown.text(&listing, 0), "n.txt");
        let order_of = |display: &Arc<super::super::display::DisplayNames>| {
            let keys = keys_from(display.as_ref(), None, KeyMode::Single);
            sort(&listing, &keys, None, SortSpec::default())
        };
        let hidden_order = order_of(&hidden);
        let shown_order = order_of(&shown);
        assert_eq!(listing.name(hidden_order[0] as usize).as_deref(), Some("dir"));
        assert_eq!(listing.name(shown_order[0] as usize).as_deref(), Some("dir"));
        let pos = |order: &[u32], name: &str| order.iter().position(|&index| listing.name(index as usize).as_deref() == Some(name)).unwrap();
        assert!(pos(&hidden_order, "n.txt") < pos(&hidden_order, "n.a.zzq"));
        assert!(pos(&shown_order, "n.a.zzq") < pos(&shown_order, "n.txt"));
        let desc = spec_of(Column::Name, Direction::Descending, FolderPlacement::AlwaysFirst);
        let down = sort(&listing, &keys_from(hidden.as_ref(), None, KeyMode::Single), None, desc);
        assert_eq!(listing.name(down[0] as usize).as_deref(), Some("dir"));
    }

    #[test]
    fn the_filter_matches_the_name_on_screen_and_the_real_name() {
        let mut listing = Listing::new();
        listing.push_synthetic("a.txt", 1, 1, false);
        listing.push_synthetic("note.zzq", 1, 1, false);
        listing.push_synthetic("dir", 1, 0, true);
        let listing = Arc::new(listing);
        let display = Arc::new(super::super::display::build(Path::new(""), &listing, false));
        assert_eq!(display.text(&listing, 0), "a");
        assert_eq!(display.text(&listing, 1), "note.zzq");
        let order: Vec<u32> = (0..listing.len() as u32).collect();
        let by_screen = filter_rows(&listing, &display, &order, "*a*");
        let screen_names = names(&listing, &by_screen);
        assert!(screen_names.iter().any(|name| name == "a.txt"), "{screen_names:?}");
        assert!(screen_names.iter().any(|name| name == "dir"), "{screen_names:?}");
        assert!(!screen_names.iter().any(|name| name == "note.zzq"), "{screen_names:?}");
        let by_raw = filter_rows(&listing, &display, &order, "*.txt");
        let raw_names = names(&listing, &by_raw);
        assert!(raw_names.iter().any(|name| name == "a.txt"), "{raw_names:?}");
        assert!(!raw_names.iter().any(|name| name == "note.zzq"), "{raw_names:?}");
    }

    #[test]
    fn resort_and_refilter_do_not_read_the_folder() {
        let (temp, listing) = sample_folder();
        let mut model = ListModel::open(listing, SortSpec::default(), "");
        let before = model.view().to_vec();
        fs::remove_dir_all(temp.path()).unwrap();
        assert!(!temp.path().exists());
        model.resort(spec_of(Column::Size, Direction::Descending, FolderPlacement::AlwaysFirst));
        model.refilter("*.txt");
        assert!(!model.view().is_empty());
        assert!(model.view().len() < before.len());
        let again = sort(model.listing(), model.keys(), None, SortSpec::default());
        assert_eq!(again, before);
        let filtered = filter(model.listing(), &again, "*.md");
        assert!(filtered.len() >= 2);
    }

    #[test]
    fn incremental_keys_match_one_shot_and_skip_the_prefix() {
        let mut full = Listing::new();
        for i in 0..32 {
            full.push_synthetic(&format!("f{i:02}"), i, i, i % 5 == 0);
        }
        let part = full.prefix(10);
        let prefix_keys = make_keys(&part, None);
        let extended = make_keys(&full, Some(prefix_keys.clone()));
        let once = make_keys(&full, None);
        assert_eq!(extended.bytes, once.bytes);
        assert_eq!(extended.offs, once.offs);
        // A flipped prefix byte survives only when that prefix is not rebuilt.
        let mut marked = prefix_keys;
        let flipped = marked.bytes[0] ^ 0xff;
        marked.bytes[0] = flipped;
        let kept = make_keys(&full, Some(marked));
        assert_eq!(kept.bytes[0], flipped);
        assert_eq!(kept.offs, once.offs);
        let split = once.offs[10] as usize;
        assert_eq!(&kept.bytes[split..], &once.bytes[split..]);
        let again = make_keys(&full, Some(once.clone()));
        assert_eq!(again.bytes, once.bytes);

        let mut other = Listing::new();
        other.push_synthetic("different", 1, 1, false);
        let rebuilt = make_keys(&other, Some(extended));
        assert_eq!(rebuilt.count(), 1);
        assert_ne!(rebuilt.prefix_hash, once.prefix_hash);

        let single = make_keys_mode(&full, None, KeyMode::Single);
        let parallel = make_keys_mode(&full, None, KeyMode::Parallel);
        let mut same_len = Listing::new();
        for i in 0..full.len() {
            same_len.push_synthetic(&format!("z{i:02}"), 1, 1, false);
        }
        let mismatch = make_keys(&same_len, Some(single.clone()));
        assert_eq!(mismatch.count(), same_len.len());
        assert_ne!(mismatch.bytes, single.bytes);
        assert_eq!(single.bytes, parallel.bytes);
        assert_eq!(single.offs, parallel.offs);
    }

    #[test]
    fn the_same_listing_sorts_the_same_way_three_times() {
        let (_temp, listing) = sample_folder();
        let keys = make_keys(&listing, None);
        let spec = spec_of(Column::DateModified, Direction::Descending, FolderPlacement::LikeExplorer);
        let first = sort(&listing, &keys, None, spec);
        let second = sort(&listing, &keys, None, spec);
        let third = sort(&listing, &keys, None, spec);
        assert_eq!(first, second);
        assert_eq!(second, third);
    }

    #[test]
    fn a_missing_key_sorts_after_a_real_one_and_fallback_is_natural() {
        assert_eq!(natural_cmp(&utf16("file2"), &utf16("file10")), Ordering::Less);
        assert_eq!(natural_cmp(&utf16("file02"), &utf16("file2")), Ordering::Greater);
        assert_eq!(natural_cmp(&utf16("B"), &utf16("a")), Ordering::Greater);
        let mut listing = Listing::new();
        listing.push_synthetic("b", 1, 1, false);
        listing.push_synthetic("a", 1, 1, false);
        let mut keys = make_keys(&listing, None);
        let end = keys.offs[1];
        keys.offs[2] = end;
        let order = names(&listing, &sort(&listing, &keys, None, SortSpec::default()));
        assert_eq!(order, ["b", "a"]);
    }

    fn utf16(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn blocking_model_calls_panic_on_the_ui_thread() {
        let mut listing = Listing::new();
        listing.push_synthetic("a.txt", 1, 1, false);
        let result = catch_unwind(AssertUnwindSafe(|| {
            let _mark = UiMark::new();
            let _ = make_keys(&listing, None);
        }));
        assert!(result.is_err());
        let keys = make_keys(&listing, None);
        for call in [
            catch_unwind(AssertUnwindSafe(|| {
                let _mark = UiMark::new();
                let _ = sort(&listing, &keys, None, SortSpec::default());
            })),
            catch_unwind(AssertUnwindSafe(|| {
                let _mark = UiMark::new();
                let _ = filter(&listing, &[0], "*.txt");
            })),
            catch_unwind(AssertUnwindSafe(|| {
                let _mark = UiMark::new();
                let _ = type_name(".txt");
            })),
            catch_unwind(AssertUnwindSafe(|| {
                let _mark = UiMark::new();
                let _ = type_keys(&listing, None);
            })),
        ] {
            let err = call.expect_err("must panic on the UI thread");
            let text = err.downcast_ref::<&str>().copied().unwrap_or("");
            assert!(text.contains("UI thread"), "{text}");
        }
    }

    #[test]
    fn request_from_the_ui_thread_delivers_on_a_worker() {
        let _mark = UiMark::new();
        let mut listing = Listing::new();
        listing.push_synthetic("b.txt", 1, 2, false);
        listing.push_synthetic("a", 1, 1, true);
        let generation = Generation::new();
        let slot = Arc::new(ModelSlot::new());
        let handle = request_model(ModelRequest {
            listing: Arc::new(listing),
            base_keys: None,
            sort: SortSpec::default(),
            filter: "*.txt".into(),
            generation: generation.current(),
            token: generation.token(),
            hwnd: 0,
            msg: 0,
            slot: Arc::clone(&slot),
            t0: 0,
            defer_types: false,
            show_ext: true,
            dir: String::new(),
        });
        handle.join().unwrap();
        let notes = slot.drain();
        assert_eq!(notes.len(), 1);
        assert_ne!(notes[0].worker, std::thread::current().id());
        assert_eq!(notes[0].model.view().len(), 2);
        assert!(notes[0].model.types_ready());
    }

    #[test]
    fn the_first_sort_can_paint_before_type_names() {
        let _mark = UiMark::new();
        let mut listing = Listing::new();
        listing.push_synthetic("b.txt", 1, 2, false);
        listing.push_synthetic("a", 1, 1, true);
        let generation = Generation::new();
        let slot = Arc::new(ModelSlot::new());
        let handle = request_model(ModelRequest {
            listing: Arc::new(listing),
            base_keys: None,
            sort: SortSpec::default(),
            filter: String::new(),
            generation: generation.current(),
            token: generation.token(),
            hwnd: 0,
            msg: 0,
            slot: Arc::clone(&slot),
            t0: 0,
            defer_types: true,
            show_ext: true,
            dir: String::new(),
        });
        handle.join().unwrap();
        let notes = slot.drain();
        assert_eq!(notes.len(), 1);
        assert!(!notes[0].model.types_ready());
        assert_eq!(notes[0].model.type_label(0), "");
        assert_eq!(notes[0].model.view().len(), 2);
    }

    #[test]
    fn a_deferred_sort_then_the_type_pass_labels_a_folder_and_a_file() {
        let _mark = UiMark::new();
        let mut listing = Listing::new();
        listing.push_synthetic("notes.txt", 2, 20, false);
        listing.push_synthetic("docs", 1, 0, true);
        let listing = Arc::new(listing);
        let generation = Generation::new();
        let slot = Arc::new(ModelSlot::new());
        let request = |defer_types: bool, base_keys| {
            request_model(ModelRequest {
                listing: Arc::clone(&listing),
                base_keys,
                sort: SortSpec::default(),
                filter: String::new(),
                generation: generation.current(),
                token: generation.token(),
                hwnd: 0,
                msg: 0,
                slot: Arc::clone(&slot),
                t0: 0,
                defer_types,
                show_ext: true,
                dir: String::new(),
            })
        };
        request(true, None).join().unwrap();
        let deferred = slot.drain().pop().unwrap();
        assert!(!deferred.model.types_ready());
        let folder = view_index(&listing, &deferred.model, true);
        let file = view_index(&listing, &deferred.model, false);
        assert_eq!(deferred.model.type_label(folder), "");
        assert_eq!(deferred.model.type_label(file), "");
        request(false, Some(deferred.model.keys().clone())).join().unwrap();
        let ready = slot.drain().pop().unwrap();
        assert!(ready.model.types_ready());
        let folder = view_index(&listing, &ready.model, true);
        let file = view_index(&listing, &ready.model, false);
        assert!(!ready.model.type_label(folder).is_empty(), "folder type");
        assert!(!ready.model.type_label(file).is_empty(), "file type");
    }

    fn view_index(listing: &Listing, model: &ListModel, dir: bool) -> usize {
        model
            .view()
            .iter()
            .copied()
            .find(|&index| (listing.items()[index as usize].is_dir != 0) == dir)
            .expect("row") as usize
    }

    #[test]
    fn stale_generation_drops_the_model() {
        let mut listing = Listing::new();
        listing.push_synthetic("a.txt", 1, 1, false);
        let generation = Generation::new();
        let slot = Arc::new(ModelSlot::new());
        let handle = request_model(ModelRequest {
            listing: Arc::new(listing),
            base_keys: None,
            sort: SortSpec::default(),
            filter: String::new(),
            generation: generation.current().wrapping_add(5),
            token: generation.token(),
            hwnd: 0,
            msg: 0,
            slot: Arc::clone(&slot),
            t0: 0,
            defer_types: false,
            show_ext: true,
            dir: String::new(),
        });
        handle.join().unwrap();
        assert!(slot.drain().is_empty());
    }

    #[test]
    fn system32_sample_matches_compare_string_when_present() {
        let dir = Path::new(r"C:\Windows\System32");
        if !dir.is_dir() {
            return;
        }
        let Ok(listing) = enumerate_blocking(dir, &live(), 1) else { return };
        if listing.len() < 2 {
            return;
        }
        let step = (listing.len() / 80).max(1);
        let mut picked = Vec::new();
        let mut index = 0usize;
        while index < listing.len() && picked.len() < 80 {
            picked.push(index);
            index += step;
        }
        let mut sample = Listing::new();
        for index in &picked {
            let name = listing.name(*index).unwrap_or_default();
            let item = &listing.items()[*index];
            sample.push_synthetic(&name, item.written, item.size, item.is_dir != 0);
        }
        let keys = make_keys(&sample, None);
        let mut diffs = 0usize;
        for i in 0..sample.len() {
            for j in (i + 1)..sample.len() {
                let left = sample.name_units(i).unwrap();
                let right = sample.name_units(j).unwrap();
                let by_key = match (keys.key(i), keys.key(j)) {
                    (Some(a), Some(b)) => cmp_bytes(a, b),
                    _ => continue,
                };
                let by_api = user_cmp(left, right);
                assert_eq!(by_key, by_api, "{} vs {}", sample.name(i).unwrap(), sample.name(j).unwrap());
                if logical_cmp(left, right) != by_api {
                    diffs += 1;
                    if diffs <= 30 {
                        println!(
                            "sys32_logical_diff left={} right={} key={by_api:?} logical={:?}",
                            sample.name(i).unwrap(),
                            sample.name(j).unwrap(),
                            logical_cmp(left, right)
                        );
                    }
                }
            }
        }
        println!("sys32_sample={} logical_diff_count={diffs}", sample.len());
    }

    #[test]
    #[ignore = "micro-benchmark: cargo test --release -- --ignored --nocapture sort_bench"]
    fn sort_bench() {
        let raw = std::env::var("MAGURO_ENUM_BENCH_DIRS").unwrap_or_default();
        let dirs: Vec<_> = raw.split(';').map(str::trim).filter(|dir| !dir.is_empty()).collect();
        if dirs.is_empty() {
            println!("sort_bench: MAGURO_ENUM_BENCH_DIRS is empty");
            return;
        }
        println!("sort_bench cpu=Ryzen 5 PRO 2400GE parallel_min={PARALLEL_MIN}");
        for dir in dirs {
            let path = Path::new(dir);
            if !path.is_dir() {
                println!("sort_bench MISSING {dir}");
                continue;
            }
            let listing = match enumerate_blocking(path, &live(), 1) {
                Ok(listing) => listing,
                Err(err) => {
                    println!("sort_bench ERROR {dir} {err:?}");
                    continue;
                }
            };
            let single = make_keys_mode(&listing, None, KeyMode::Single);
            let parallel = make_keys_mode(&listing, None, KeyMode::Parallel);
            assert_eq!(single.bytes, parallel.bytes, "{dir}");
            assert_eq!(single.offs, parallel.offs, "{dir}");
            let per_key = if listing.len() == 0 { 0.0 } else { single.key_bytes() as f64 / listing.len() as f64 };
            println!(
                "sort_bench dir={dir} items={} key_bytes={} key_bytes_per_item={per_key:.2} storage_bytes={} storage_bytes_per_item={:.2}",
                listing.len(),
                single.key_bytes(),
                single.storage_bytes(),
                single.bytes_per_item()
            );
            let (med, min, max) = time5(|| {
                std::hint::black_box(make_keys_mode(&listing, None, KeyMode::Single).key_bytes());
            });
            print_span("keys_single", med, min, max);
            let (med, min, max) = time5(|| {
                std::hint::black_box(make_keys_mode(&listing, None, KeyMode::Parallel).key_bytes());
            });
            print_span("keys_parallel", med, min, max);

            let types = type_keys(&listing, None);
            for (label, spec) in bench_specs() {
                let types = (spec.column == Column::Type).then_some(&types);
                let (med, min, max) = time5(|| {
                    std::hint::black_box(sort(&listing, &single, types, spec).len());
                });
                print_span(label, med, min, max);
            }
            let name_order = sort(&listing, &single, None, SortSpec::default());
            for (label, spec) in [("filter_txt", "*.txt"), ("filter_5", "*5*"), ("filter_empty", "")] {
                let (med, min, max) = time5(|| {
                    std::hint::black_box(filter(&listing, &name_order, spec).len());
                });
                print_span(label, med, min, max);
            }
            let (med, min, max) = time5(|| {
                std::hint::black_box(sort_by_api(&listing, true).len());
            });
            print_span("sort_name_logical", med, min, max);
            let (med, min, max) = time5(|| {
                std::hint::black_box(sort_by_api(&listing, false).len());
            });
            print_span("sort_name_compare", med, min, max);
        }
    }

    fn bench_specs() -> [(&'static str, SortSpec); 8] {
        [
            ("sort_name_asc", spec_of(Column::Name, Direction::Ascending, FolderPlacement::LikeExplorer)),
            ("sort_name_desc", spec_of(Column::Name, Direction::Descending, FolderPlacement::LikeExplorer)),
            ("sort_date_asc", spec_of(Column::DateModified, Direction::Ascending, FolderPlacement::LikeExplorer)),
            ("sort_date_desc", spec_of(Column::DateModified, Direction::Descending, FolderPlacement::LikeExplorer)),
            ("sort_type_asc", spec_of(Column::Type, Direction::Ascending, FolderPlacement::LikeExplorer)),
            ("sort_type_desc", spec_of(Column::Type, Direction::Descending, FolderPlacement::LikeExplorer)),
            ("sort_size_asc", spec_of(Column::Size, Direction::Ascending, FolderPlacement::LikeExplorer)),
            ("sort_size_desc", spec_of(Column::Size, Direction::Descending, FolderPlacement::LikeExplorer)),
        ]
    }

    fn sort_by_api(listing: &Listing, logical: bool) -> Vec<u32> {
        let mut term = Vec::new();
        let mut off = Vec::with_capacity(listing.len());
        for index in 0..listing.len() {
            off.push(term.len());
            if let Some(units) = listing.name_units(index) {
                term.extend_from_slice(units);
            }
            term.push(0);
        }
        let mut order: Vec<u32> = (0..listing.len() as u32).collect();
        order.sort_unstable_by(|&a, &b| {
            let left = &listing.items()[a as usize];
            let right = &listing.items()[b as usize];
            let folders = (left.is_dir == 0).cmp(&(right.is_dir == 0));
            if folders != Ordering::Equal {
                return folders;
            }
            let primary = if logical {
                let pa = PCWSTR(term.as_ptr().wrapping_add(off[a as usize]));
                let pb = PCWSTR(term.as_ptr().wrapping_add(off[b as usize]));
                unsafe { StrCmpLogicalW(pa, pb) }.cmp(&0)
            } else {
                user_cmp(listing.name_units(a as usize).unwrap_or(&[]), listing.name_units(b as usize).unwrap_or(&[]))
            };
            let na = listing.name_units(a as usize).unwrap_or(&[]);
            let nb = listing.name_units(b as usize).unwrap_or(&[]);
            primary.then_with(|| na.cmp(nb)).then(a.cmp(&b))
        });
        order
    }

    fn time5(mut body: impl FnMut()) -> (u128, u128, u128) {
        body();
        let mut samples = Vec::with_capacity(5);
        for _ in 0..5 {
            let started = Instant::now();
            body();
            samples.push(started.elapsed().as_micros());
        }
        samples.sort_unstable();
        (samples[samples.len() / 2], samples[0], *samples.last().unwrap())
    }

    fn print_span(label: &str, med: u128, min: u128, max: u128) {
        println!(
            "  {label} median={}us ({:.3}ms) min={}us ({:.3}ms) max={}us ({:.3}ms)",
            med,
            med as f64 / 1000.0,
            min,
            min as f64 / 1000.0,
            max,
            max as f64 / 1000.0
        );
    }

    #[test]
    fn empty_listing_sorts_and_filters() {
        let listing = Listing::new();
        let keys = make_keys(&listing, None);
        assert!(sort(&listing, &keys, None, SortSpec::default()).is_empty());
        assert!(filter(&listing, &[], "*.txt").is_empty());
    }
}
