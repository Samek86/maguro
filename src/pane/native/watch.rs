//! One watcher thread per native-list pane.
//!
//! `ReadDirectoryChangesW` runs overlapped on that thread and never watches a
//! subtree. The thread waits out [`COALESCE_MS`] from the first event, then
//! posts one batch. The UI thread turns the batch into a model delta.
//! `SHChangeNotifyRegister` is only for the folder itself (delete, rename,
//! drive and media loss). Child names stay on the directory watch.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

use windows::core::HSTRING;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_BAD_NETPATH, ERROR_BAD_NET_NAME, ERROR_FILE_NOT_FOUND, ERROR_INVALID_DRIVE,
    ERROR_IO_PENDING, ERROR_NETNAME_DELETED, ERROR_NOT_READY, ERROR_PATH_NOT_FOUND, HANDLE, HWND, LPARAM, WPARAM,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FindClose, FindFirstFileW, GetFileAttributesW, ReadDirectoryChangesW, FILE_ATTRIBUTE_DIRECTORY, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_ATTRIBUTES, FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME,
    FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, INVALID_FILE_ATTRIBUTES,
    OPEN_EXISTING, WIN32_FIND_DATAW,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{CreateEventW, ResetEvent, SetEvent, WaitForMultipleObjects, INFINITE};
use windows::Win32::UI::Shell::{
    SHChangeNotification_Lock, SHChangeNotification_Unlock, SHChangeNotifyDeregister, SHChangeNotifyRegister, SHCNRF_InterruptLevel,
    SHCNRF_NewDelivery, SHCNRF_ShellLevel, SHCNE_DRIVEREMOVED, SHCNE_MEDIAREMOVED, SHCNE_NETUNSHARE, SHCNE_RENAMEFOLDER, SHCNE_RMDIR,
    SHCNE_SERVERDISCONNECT, SHChangeNotifyEntry,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::WindowsAndMessaging::{IsWindow, PostMessageW, WM_APP};

use super::delta::{
    self, shell_scope, Change, DirEvent, EventKind, Outcome, Rec, ShellEffect, ShellKind, BURST_LIMIT, COALESCE_MS,
};
use super::enumerate::{self, assert_not_ui_thread, Kind, Listing};
use super::model::{ListModel, SortSpec};
use crate::watch::{parse_named, ChangeKind};

pub(crate) const WM_NATIVE_WATCH: u32 = WM_APP + 144;
pub(crate) const WM_NATIVE_SHELL: u32 = WM_APP + 145;

const BUF: usize = 64 * 1024;
const OVERFLOW: u32 = 1022;
const ABORTED: u32 = 995;
const WAIT_OBJECT_0: u32 = 0;
const WAIT_TIMEOUT: u32 = 258;

#[repr(align(16))]
struct Aligned([u8; BUF]);

#[derive(Clone, Debug)]
pub(crate) struct Incoming {
    pub generation: u64,
    pub relist: bool,
    pub gone: bool,
    pub events: Vec<DirEvent>,
}

struct Note {
    generation: u64,
    epoch: u64,
    body: NoteBody,
}

enum NoteBody {
    Quiet,
    Relist,
    Model { model: ListModel, change: Change, sort: SortSpec, filter: String },
}

struct Slot {
    incoming: Mutex<VecDeque<Incoming>>,
    notes: Mutex<VecDeque<Note>>,
    cv: Condvar,
}

impl Slot {
    fn new() -> Self {
        Self { incoming: Mutex::new(VecDeque::new()), notes: Mutex::new(VecDeque::new()), cv: Condvar::new() }
    }

    fn push_incoming(&self, item: Incoming) {
        self.incoming.lock().unwrap_or_else(|err| err.into_inner()).push_back(item);
        self.cv.notify_all();
    }

    fn push_note(&self, note: Note) {
        self.notes.lock().unwrap_or_else(|err| err.into_inner()).push_back(note);
        self.cv.notify_all();
    }
}

struct Shared {
    open: AtomicBool,
    posted: AtomicU64,
    events: AtomicU64,
    path: Mutex<String>,
    watching: AtomicBool,
    shell: AtomicBool,
    /// The first overlapped read has been issued. Tests wait on this.
    #[allow(dead_code)]
    ready: AtomicBool,
}

impl Shared {
    fn new() -> Self {
        Self {
            open: AtomicBool::new(false),
            posted: AtomicU64::new(0),
            events: AtomicU64::new(0),
            path: Mutex::new(String::new()),
            watching: AtomicBool::new(false),
            shell: AtomicBool::new(false),
            ready: AtomicBool::new(false),
        }
    }
}

struct Stop {
    event: isize,
}

impl Stop {
    fn new() -> Option<Arc<Self>> {
        let event = unsafe { CreateEventW(None, true, false, None).ok()? };
        Some(Arc::new(Self { event: event.0 as isize }))
    }

    fn signal(&self) {
        unsafe {
            let _ = SetEvent(self.handle());
        }
    }

    fn handle(&self) -> HANDLE {
        HANDLE(self.event as *mut core::ffi::c_void)
    }
}

impl Drop for Stop {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.handle());
        }
    }
}

struct Running {
    stop: Arc<Stop>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.signal();
    }
}

struct ShellReg {
    cookie: u32,
    pidls: Vec<isize>,
}

impl Drop for ShellReg {
    fn drop(&mut self) {
        unsafe {
            if self.cookie != 0 {
                let _ = SHChangeNotifyDeregister(self.cookie);
            }
            for pidl in &self.pidls {
                if *pidl != 0 {
                    windows::Win32::UI::Shell::ILFree(Some(*pidl as *const ITEMIDLIST));
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DeltaPaint {
    pub full: bool,
    pub rows: Vec<usize>,
    pub refresh: Vec<String>,
    pub dropped: Vec<String>,
    pub path: String,
}

#[derive(Clone, Debug)]
pub(crate) struct WatchStats {
    pub path: String,
    pub watching: bool,
    pub events: u64,
    pub batches: u64,
    pub relists: u64,
    pub pending: bool,
    pub shell: bool,
}

pub(crate) struct PaneWatch {
    generation: u64,
    applying: bool,
    relisting: bool,
    epoch: u64,
    batches: u64,
    relists: u64,
    queued: VecDeque<Incoming>,
    slot: Arc<Slot>,
    shared: Arc<Shared>,
    running: Option<Running>,
    shell: Option<ShellReg>,
    paint: Option<DeltaPaint>,
}

impl PaneWatch {
    pub(crate) fn new() -> Self {
        Self {
            generation: 0,
            applying: false,
            relisting: false,
            epoch: 0,
            batches: 0,
            relists: 0,
            queued: VecDeque::new(),
            slot: Arc::new(Slot::new()),
            shared: Arc::new(Shared::new()),
            running: None,
            shell: None,
            paint: None,
        }
    }

    pub(crate) fn restart(&mut self, hwnd: HWND, path: &str) {
        self.stop();
        if path.is_empty() || hwnd.0.is_null() {
            return;
        }
        let generation = self.generation;
        *self.shared.path.lock().unwrap_or_else(|err| err.into_inner()) = path.to_string();
        self.shell = unsafe { register_shell(hwnd, path) };
        self.shared.shell.store(self.shell.is_some(), Ordering::Relaxed);
        let Some(stop) = Stop::new() else {
            self.shared.watching.store(false, Ordering::Relaxed);
            return;
        };
        self.shared.watching.store(true, Ordering::Relaxed);
        spawn_reader(path.to_string(), generation, Arc::clone(&stop), Arc::clone(&self.slot), Arc::clone(&self.shared), hwnd.0 as isize);
        self.running = Some(Running { stop });
    }

    pub(crate) fn stop(&mut self) {
        self.generation = self.generation.wrapping_add(1).max(1);
        self.running = None;
        self.shell = None;
        self.applying = false;
        self.relisting = false;
        self.queued.clear();
        self.shared.open.store(false, Ordering::Relaxed);
        self.shared.posted.store(0, Ordering::Relaxed);
        self.shared.watching.store(false, Ordering::Relaxed);
        self.shared.shell.store(false, Ordering::Relaxed);
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn applying(&self) -> bool {
        self.applying
    }

    pub(crate) fn relisting(&self) -> bool {
        self.relisting
    }

    pub(crate) fn mark_relisting(&mut self) {
        self.relisting = true;
        self.applying = true;
        self.relists = self.relists.saturating_add(1);
    }

    pub(crate) fn finish_relist(&mut self) {
        self.relisting = false;
        self.applying = false;
        self.batches = self.batches.saturating_add(1);
    }

    pub(crate) fn note_batch(&mut self) {
        self.batches = self.batches.saturating_add(1);
    }

    pub(crate) fn set_applying(&mut self, applying: bool) {
        self.applying = applying;
    }

    pub(crate) fn bump_epoch(&mut self) -> u64 {
        self.epoch = self.epoch.wrapping_add(1);
        self.epoch
    }

    pub(crate) fn epoch(&self) -> u64 {
        self.epoch
    }

    pub(crate) fn enqueue(&mut self, item: Incoming) {
        if item.relist {
            self.queued.clear();
        }
        self.queued.push_back(item);
    }

    pub(crate) fn defer(&mut self, item: Incoming) {
        self.queued.push_front(item);
    }

    pub(crate) fn pop_queued(&mut self) -> Option<Incoming> {
        self.queued.pop_front()
    }

    pub(crate) fn pending(&self) -> bool {
        self.applying
            || self.relisting
            || !self.queued.is_empty()
            || self.shared.open.load(Ordering::Relaxed)
            || self.shared.posted.load(Ordering::Relaxed) > 0
    }

    pub(crate) fn ack(&self) {
        let mut cur = self.shared.posted.load(Ordering::Relaxed);
        while cur > 0 {
            match self.shared.posted.compare_exchange_weak(cur, cur - 1, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => break,
                Err(now) => cur = now,
            }
        }
    }

    pub(crate) fn drain_incoming(&self) -> Vec<Incoming> {
        self.slot.incoming.lock().unwrap_or_else(|err| err.into_inner()).drain(..).collect()
    }

    pub(crate) fn take_notes(&self) -> Vec<Ready> {
        let notes: Vec<Note> = self.slot.notes.lock().unwrap_or_else(|err| err.into_inner()).drain(..).collect();
        notes
            .into_iter()
            .map(|note| {
                let body = match note.body {
                    NoteBody::Quiet => ReadyBody::Quiet,
                    NoteBody::Relist => ReadyBody::Relist,
                    NoteBody::Model { model, change, sort, filter } => ReadyBody::Model { model, change, sort, filter },
                };
                Ready { generation: note.generation, epoch: note.epoch, body }
            })
            .collect()
    }

    pub(crate) fn store_paint(&mut self, paint: DeltaPaint) {
        self.paint = Some(paint);
    }

    pub(crate) fn take_paint(&mut self) -> Option<DeltaPaint> {
        self.paint.take()
    }

    pub(crate) fn stats(&self) -> WatchStats {
        WatchStats {
            path: self.shared.path.lock().unwrap_or_else(|err| err.into_inner()).clone(),
            watching: self.shared.watching.load(Ordering::Relaxed),
            events: self.shared.events.load(Ordering::Relaxed),
            batches: self.batches,
            relists: self.relists,
            pending: self.pending(),
            shell: self.shared.shell.load(Ordering::Relaxed),
        }
    }
}

impl Drop for PaneWatch {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(crate) struct Ready {
    pub generation: u64,
    pub epoch: u64,
    pub body: ReadyBody,
}

pub(crate) enum ReadyBody {
    Quiet,
    Relist,
    Model { model: ListModel, change: Change, sort: SortSpec, filter: String },
}

pub(crate) fn spawn_apply(dir: String, rows: Vec<Rec>, events: Vec<DirEvent>, sort: SortSpec, filter: String, generation: u64, epoch: u64, hwnd: isize, slot_path: ApplySlot) {
    let _ = std::thread::Builder::new().name("maguro-watch".into()).spawn(move || {
        let outcome = delta::apply_batch(&rows, &events, false, &mut |name| stat_child(&dir, name));
        let body = match outcome {
            Outcome::Relist => NoteBody::Relist,
            Outcome::Same => NoteBody::Quiet,
            Outcome::Changed(change) => {
                let listing = std::sync::Arc::new(listing_from(&change.rows));
                let model = ListModel::open(listing, sort, &filter);
                NoteBody::Model { model, change, sort, filter }
            }
        };
        slot_path.push_note(Note { generation, epoch, body });
        post(hwnd);
    });
}

/// The apply thread and the pane share the slot. This is the piece `spawn_apply` keeps.
pub(crate) struct ApplySlot {
    slot: Arc<Slot>,
}

impl ApplySlot {
    fn push_note(&self, note: Note) {
        self.slot.push_note(note);
    }
}

impl PaneWatch {
    pub(crate) fn apply_slot(&self) -> ApplySlot {
        ApplySlot { slot: Arc::clone(&self.slot) }
    }
}

pub(crate) fn records_of(listing: &Listing) -> Vec<Rec> {
    let mut out = Vec::with_capacity(listing.len());
    for index in 0..listing.len() {
        let Some(item) = listing.items().get(index) else { continue };
        let Some(name) = listing.name(index) else { continue };
        out.push(Rec {
            name,
            written: item.written,
            created: item.created,
            size: item.size,
            attrs: item.attrs,
            is_dir: item.is_dir != 0,
            link: item.kind == Kind::Link,
        });
    }
    out
}

pub(crate) fn listing_from(rows: &[Rec]) -> Listing {
    let mut listing = Listing::new();
    for row in rows {
        let kind = if row.link {
            Kind::Link
        } else if row.is_dir {
            Kind::Dir
        } else {
            Kind::File
        };
        listing.push_record(&row.name, row.written, row.created, row.size, row.attrs, kind, row.is_dir);
    }
    listing
}

pub(crate) fn stat_child(dir: &str, name: &str) -> Option<Rec> {
    assert_not_ui_thread();
    let path = join_child(dir, name);
    let mut data = WIN32_FIND_DATAW::default();
    let handle = unsafe { FindFirstFileW(&HSTRING::from(&path), &mut data).ok()? };
    unsafe {
        let _ = FindClose(handle);
    }
    let file_name = utf16_buf(&data.cFileName);
    if file_name.is_empty() || file_name == "." || file_name == ".." {
        return None;
    }
    let (kind, is_dir) = enumerate::kind_of(data.dwFileAttributes, data.dwReserved0);
    let size = if is_dir { 0 } else { ((data.nFileSizeHigh as u64) << 32) | data.nFileSizeLow as u64 };
    Some(Rec {
        name: file_name,
        written: filetime(data.ftLastWriteTime),
        created: filetime(data.ftCreationTime),
        size,
        attrs: data.dwFileAttributes,
        is_dir,
        link: kind == Kind::Link,
    })
}

pub(crate) unsafe fn shell_effect(wp: WPARAM, lp: LPARAM, watched: &str) -> ShellEffect {
    let Some((kind, item)) = lock_shell(wp, lp) else { return ShellEffect::Ignore };
    shell_scope(kind, &item, watched)
}

fn spawn_reader(path: String, generation: u64, stop: Arc<Stop>, slot: Arc<Slot>, shared: Arc<Shared>, hwnd: isize) {
    let _ = std::thread::Builder::new().name("maguro-dirwatch".into()).spawn(move || {
        reader(&path, generation, &stop, &slot, &shared, hwnd);
        shared.watching.store(false, Ordering::Relaxed);
        shared.open.store(false, Ordering::Relaxed);
    });
}

fn reader(path: &str, generation: u64, stop: &Stop, slot: &Slot, shared: &Shared, hwnd: isize) {
    let dir = match unsafe { open_dir(path) } {
        Ok(handle) => handle,
        Err(()) => {
            if folder_missing(path) {
                deliver(slot, shared, hwnd, Incoming { generation, relist: false, gone: true, events: Vec::new() });
            }
            return;
        }
    };
    let io = match unsafe { CreateEventW(None, true, false, None) } {
        Ok(handle) => handle,
        Err(_) => {
            unsafe { let _ = CloseHandle(dir); }
            return;
        }
    };
    let mut buf = Aligned([0u8; BUF]);
    let mut ov = OVERLAPPED { hEvent: io, ..Default::default() };
    if unsafe { issue(dir, &mut buf, &mut ov) }.is_err() {
        unsafe {
            let _ = CloseHandle(io);
            let _ = CloseHandle(dir);
        }
        return;
    }
    shared.ready.store(true, Ordering::Release);
    let mut events: Vec<DirEvent> = Vec::new();
    let mut raw = 0usize;
    let mut relist = false;
    let mut opened: Option<Instant> = None;
    loop {
        if signaled(stop.handle()) {
            break;
        }
        if let Some(start) = opened {
            if delta::burst_due(0, start.elapsed().as_millis() as u64) {
                deliver_burst(slot, shared, hwnd, generation, &mut events, &mut raw, &mut relist);
                opened = None;
                continue;
            }
        }
        let wait = opened.map(|start| {
            let left = COALESCE_MS.saturating_sub(start.elapsed().as_millis() as u64);
            left.max(1) as u32
        }).unwrap_or(INFINITE);
        let woke = unsafe { WaitForMultipleObjects(&[stop.handle(), io], false, wait) };
        if woke.0 == WAIT_OBJECT_0 {
            break;
        }
        if woke.0 == WAIT_TIMEOUT {
            continue;
        }
        if woke.0 != WAIT_OBJECT_0 + 1 {
            if folder_missing(path) {
                deliver(slot, shared, hwnd, Incoming { generation, relist: false, gone: true, events: Vec::new() });
            } else {
                deliver(slot, shared, hwnd, Incoming { generation, relist: true, gone: false, events: Vec::new() });
            }
            break;
        }
        let mut n = 0u32;
        let read = unsafe { GetOverlappedResult(dir, &ov, &mut n, false) };
        unsafe { let _ = ResetEvent(io); }
        match read {
            Ok(()) if n == 0 => {
                relist = true;
                raw = raw.saturating_add(1);
                shared.events.fetch_add(1, Ordering::Relaxed);
            }
            Ok(()) => {
                let named = parse_named(&buf.0, n as usize);
                shared.events.fetch_add(named.len() as u64, Ordering::Relaxed);
                raw = raw.saturating_add(named.len());
                if raw > BURST_LIMIT {
                    relist = true;
                    events.clear();
                } else if !relist {
                    events.extend(to_events(named));
                }
            }
            Err(err) => {
                let code = win32_code(&err);
                if code == ABORTED {
                    break;
                }
                if code == OVERFLOW {
                    relist = true;
                    raw = raw.saturating_add(1);
                    shared.events.fetch_add(1, Ordering::Relaxed);
                    events.clear();
                } else if folder_missing(path) {
                    deliver(slot, shared, hwnd, Incoming { generation, relist: false, gone: true, events: Vec::new() });
                    break;
                } else {
                    relist = true;
                    events.clear();
                }
            }
        }
        if opened.is_none() && (relist || !events.is_empty()) {
            opened = Some(Instant::now());
            shared.open.store(true, Ordering::Relaxed);
        }
        if relist {
            deliver_burst(slot, shared, hwnd, generation, &mut events, &mut raw, &mut relist);
            opened = None;
        }
        ov = OVERLAPPED { hEvent: io, ..Default::default() };
        if unsafe { issue(dir, &mut buf, &mut ov) }.is_err() {
            if folder_missing(path) {
                deliver(slot, shared, hwnd, Incoming { generation, relist: false, gone: true, events: Vec::new() });
            } else {
                deliver(slot, shared, hwnd, Incoming { generation, relist: true, gone: false, events: Vec::new() });
            }
            break;
        }
    }
    unsafe {
        let _ = CancelIoEx(dir, Some(&ov));
        let mut n = 0u32;
        let _ = GetOverlappedResult(dir, &ov, &mut n, true);
        let _ = CloseHandle(io);
        let _ = CloseHandle(dir);
    }
}

fn deliver_burst(slot: &Slot, shared: &Shared, hwnd: isize, generation: u64, events: &mut Vec<DirEvent>, raw: &mut usize, relist: &mut bool) {
    let ev = std::mem::take(events);
    let do_relist = *relist || *raw > BURST_LIMIT;
    *relist = false;
    *raw = 0;
    shared.open.store(false, Ordering::Relaxed);
    if ev.is_empty() && !do_relist {
        return;
    }
    deliver(slot, shared, hwnd, Incoming { generation, relist: do_relist, gone: false, events: if do_relist { Vec::new() } else { ev } });
}

fn deliver(slot: &Slot, shared: &Shared, hwnd: isize, item: Incoming) {
    shared.open.store(false, Ordering::Relaxed);
    shared.posted.fetch_add(1, Ordering::Relaxed);
    slot.push_incoming(item);
    post(hwnd);
}

fn to_events(named: Vec<crate::watch::NamedChange>) -> Vec<DirEvent> {
    named
        .into_iter()
        .filter_map(|item| {
            if item.name.is_empty() {
                return None;
            }
            let kind = match item.kind {
                ChangeKind::Added => EventKind::Added,
                ChangeKind::Removed => EventKind::Removed,
                ChangeKind::Modified => EventKind::Modified,
                ChangeKind::Renamed => EventKind::Renamed,
            };
            Some(DirEvent { kind, name: item.name, to: item.to })
        })
        .collect()
}

fn post(hwnd_bits: isize) {
    if hwnd_bits == 0 {
        return;
    }
    unsafe {
        let hwnd = HWND(hwnd_bits as *mut core::ffi::c_void);
        if IsWindow(Some(hwnd)).as_bool() {
            let _ = PostMessageW(Some(hwnd), WM_NATIVE_WATCH, WPARAM(0), LPARAM(0));
        }
    }
}

unsafe fn open_dir(path: &str) -> Result<HANDLE, ()> {
    CreateFileW(
        &HSTRING::from(path),
        FILE_LIST_DIRECTORY.0,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        None,
        OPEN_EXISTING,
        FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
        None,
    )
    .map_err(|_| ())
}

unsafe fn issue(dir: HANDLE, buf: &mut Aligned, ov: &mut OVERLAPPED) -> Result<(), ()> {
    let filter = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME | FILE_NOTIFY_CHANGE_ATTRIBUTES | FILE_NOTIFY_CHANGE_SIZE | FILE_NOTIFY_CHANGE_LAST_WRITE;
    match ReadDirectoryChangesW(dir, buf.0.as_mut_ptr() as *mut _, BUF as u32, false, filter, None, Some(ov), None) {
        Ok(()) => Ok(()),
        Err(err) if win32_code(&err) == ERROR_IO_PENDING.0 => Ok(()),
        Err(_) => Err(()),
    }
}

fn signaled(stop: HANDLE) -> bool {
    unsafe { WaitForMultipleObjects(&[stop], false, 0).0 == WAIT_OBJECT_0 }
}

fn folder_missing(path: &str) -> bool {
    let attr = unsafe { GetFileAttributesW(&HSTRING::from(path)) };
    if attr != INVALID_FILE_ATTRIBUTES {
        return attr & FILE_ATTRIBUTE_DIRECTORY.0 == 0;
    }
    matches!(
        unsafe { GetLastError().0 },
        code if code == ERROR_FILE_NOT_FOUND.0
            || code == ERROR_PATH_NOT_FOUND.0
            || code == ERROR_INVALID_DRIVE.0
            || code == ERROR_NOT_READY.0
            || code == ERROR_BAD_NETPATH.0
            || code == ERROR_BAD_NET_NAME.0
            || code == ERROR_NETNAME_DELETED.0
            || code == ERROR_ACCESS_DENIED.0 && path.starts_with(r"\\")
    )
}

fn win32_code(err: &windows::core::Error) -> u32 {
    err.code().0 as u32 & 0xffff
}

unsafe fn register_shell(hwnd: HWND, path: &str) -> Option<ShellReg> {
    let mut pidl = std::ptr::null_mut();
    // UNC/mapped shares: SHParseDisplayName touches the folder, which can freeze the UI thread.
    if crate::unc_path(path) || unsafe { crate::share_path(path) } {
        pidl = windows::Win32::UI::Shell::SHSimpleIDListFromPath(&HSTRING::from(path));
        if pidl.is_null() {
            return None;
        }
    } else if windows::Win32::UI::Shell::SHParseDisplayName(&HSTRING::from(path), None, &mut pidl, 0, None).is_err() || pidl.is_null() {
        return None;
    }
    let entry = SHChangeNotifyEntry { pidl, fRecursive: false.into() };
    let mask = SHCNE_RMDIR | SHCNE_RENAMEFOLDER | SHCNE_DRIVEREMOVED | SHCNE_MEDIAREMOVED | SHCNE_NETUNSHARE | SHCNE_SERVERDISCONNECT;
    let sources = SHCNRF_ShellLevel | SHCNRF_InterruptLevel | SHCNRF_NewDelivery;
    let cookie = SHChangeNotifyRegister(hwnd, sources, mask.0 as i32, WM_NATIVE_SHELL, 1, &entry);
    if cookie == 0 {
        windows::Win32::UI::Shell::ILFree(Some(pidl));
        None
    } else {
        Some(ShellReg { cookie, pidls: vec![pidl as isize] })
    }
}

unsafe fn lock_shell(wp: WPARAM, lp: LPARAM) -> Option<(ShellKind, String)> {
    let mut pidls: *mut *mut ITEMIDLIST = std::ptr::null_mut();
    let mut event = 0i32;
    let lock = SHChangeNotification_Lock(HANDLE(wp.0 as *mut _), lp.0 as u32, Some(&mut pidls), Some(&mut event));
    if lock.0.is_null() {
        return None;
    }
    let item = path_at(pidls, 0);
    let _ = SHChangeNotification_Unlock(lock);
    Some((shell_kind(event as u32), item))
}

unsafe fn path_at(pidls: *mut *mut ITEMIDLIST, index: usize) -> String {
    if pidls.is_null() {
        return String::new();
    }
    let pidl = *pidls.add(index);
    if pidl.is_null() {
        return String::new();
    }
    crate::name(pidl, windows::Win32::UI::Shell::SIGDN_FILESYSPATH)
}

fn shell_kind(event: u32) -> ShellKind {
    if event == SHCNE_RMDIR.0 {
        ShellKind::RemoveDir
    } else if event == SHCNE_RENAMEFOLDER.0 {
        ShellKind::RenameFolder
    } else if event == SHCNE_DRIVEREMOVED.0 {
        ShellKind::DriveRemoved
    } else if event == SHCNE_MEDIAREMOVED.0 {
        ShellKind::MediaRemoved
    } else if event == SHCNE_NETUNSHARE.0 {
        ShellKind::NetUnshare
    } else if event == SHCNE_SERVERDISCONNECT.0 {
        ShellKind::ServerDisconnect
    } else {
        ShellKind::Other
    }
}

fn join_child(dir: &str, name: &str) -> String {
    let dir = dir.trim_end_matches(['\\', '/']);
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}\\{name}")
    }
}

fn utf16_buf(buf: &[u16]) -> String {
    let end = buf.iter().position(|unit| *unit == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn filetime(time: windows::Win32::Foundation::FILETIME) -> u64 {
    ((time.dwHighDateTime as u64) << 32) | time.dwLowDateTime as u64
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_created_file_is_one_batch_and_stop_drops_later_names() {
        let dir = std::env::temp_dir().join(format!("maguro-watch-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp watch dir");
        let slot = Arc::new(Slot::new());
        let shared = Arc::new(Shared::new());
        let stop = Stop::new().expect("stop event");
        shared.watching.store(true, Ordering::Relaxed);
        spawn_reader(dir.display().to_string(), 7, Arc::clone(&stop), Arc::clone(&slot), Arc::clone(&shared), 0);
        let armed = Instant::now() + Duration::from_secs(2);
        while !shared.ready.load(Ordering::Acquire) && Instant::now() < armed {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(shared.ready.load(Ordering::Acquire), "directory watch did not arm");
        std::fs::write(dir.join("a.txt"), b"hi").expect("create");
        let batch = wait_batch(&slot, 3_000);
        assert_eq!(batch.generation, 7);
        assert!(!batch.relist);
        assert!(!batch.gone);
        assert!(
            batch.events.iter().any(|event| event.name.eq_ignore_ascii_case("a.txt") && matches!(event.kind, EventKind::Added | EventKind::Modified)),
            "{:?}",
            batch.events
        );
        stop.signal();
        let deadline = Instant::now() + Duration::from_secs(2);
        while shared.watching.load(Ordering::Relaxed) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!shared.watching.load(Ordering::Relaxed), "watcher thread did not leave");
        let before = slot.incoming.lock().unwrap_or_else(|err| err.into_inner()).len();
        std::fs::write(dir.join("b.txt"), b"x").expect("create after stop");
        std::thread::sleep(Duration::from_millis(250));
        let after = slot.incoming.lock().unwrap_or_else(|err| err.into_inner()).len();
        assert_eq!(before, after, "a stopped watch must not deliver the old folder");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn wait_batch(slot: &Slot, ms: u64) -> Incoming {
        let deadline = Instant::now() + Duration::from_millis(ms);
        let mut guard = slot.incoming.lock().unwrap_or_else(|err| err.into_inner());
        loop {
            if let Some(item) = guard.pop_front() {
                return item;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                panic!("directory watch delivered nothing");
            }
            let (next, timeout) = slot.cv.wait_timeout(guard, left).unwrap_or_else(|err| err.into_inner());
            guard = next;
            if timeout.timed_out() && guard.is_empty() {
                panic!("directory watch delivered nothing");
            }
        }
    }
}
