// The current folder's shell icon, to the left of the address field.
// Looked up off the UI thread: a slow share must not freeze the window. One request per pane.
// A late result is dropped unless its ticket is still the one the pane is waiting for.

use std::sync::atomic::AtomicU32;
use std::sync::OnceLock;

use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
use windows::Win32::System::Threading::{CreateEventW, SetEvent};
use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MsgWaitForMultipleObjectsEx, PeekMessageW, TranslateMessage, MWMO_INPUTAVAILABLE, PM_REMOVE, QS_ALLINPUT};

use crate::imports::*;

pub(crate) const WM_PANE_ICON: u32 = WM_APP + 46; // wParam = ticket, lParam = system image-list index (-1 none)

pub(crate) static ICON_TICKET: AtomicU32 = AtomicU32::new(1);

pub(crate) fn next_ticket(t: &AtomicU32) -> u32 {
    loop {
        let n = t.fetch_add(1, Ordering::Relaxed);
        if n != 0 {
            return n;
        }
    }
}

/// A result is kept only for the lookup the pane is still waiting on.
pub(crate) fn take_icon(cur: u32, msg: u32, idx: i32) -> Option<i32> {
    (cur != 0 && cur == msg).then_some(idx)
}

/// A PIDL is already parsed. A path is parsed on the worker: `SHParseDisplayName` can touch the disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum IconSrc {
    Pidl(usize),
    Path(String),
}

/// (pane hwnd, ticket, what to resolve). At most one queued lookup per pane.
pub(crate) type IconReq = (isize, u32, IconSrc);
pub(crate) static ICON_Q: Mutex<Vec<IconReq>> = Mutex::new(Vec::new());
static ICON_WORKER: OnceLock<Option<isize>> = OnceLock::new();

pub(crate) fn icon_q() -> std::sync::MutexGuard<'static, Vec<IconReq>> {
    ICON_Q.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn enqueue(q: &mut Vec<IconReq>, req: IconReq) -> Option<IconSrc> {
    let old = unqueue(q, req.0);
    q.push(req);
    old
}

pub(crate) fn unqueue(q: &mut Vec<IconReq>, h: isize) -> Option<IconSrc> {
    let k = q.iter().position(|r| r.0 == h)?;
    Some(q.remove(k).2)
}

unsafe fn free_src(src: Option<IconSrc>) {
    if let Some(IconSrc::Pidl(old)) = src {
        ILFree(Some(old as *const ITEMIDLIST));
    }
}

fn worker_event() -> Option<isize> {
    *ICON_WORKER.get_or_init(|| unsafe {
        let Ok(ev) = CreateEventW(None, false, false, PCWSTR::null()) else { return None };
        let raw = ev.0 as isize;
        match std::thread::Builder::new().name("maguro-icon".into()).spawn(move || icon_worker(raw)) {
            Ok(_) => Some(raw),
            Err(_) => {
                _ = CloseHandle(ev);
                None
            }
        }
    })
}

pub(crate) unsafe fn request_icon(h: HWND, ticket: u32, pidl: *const ITEMIDLIST) {
    let c = ILClone(pidl);
    if c.is_null() {
        return;
    }
    let Some(ev) = worker_event() else {
        ILFree(Some(c));
        return;
    };
    let old = enqueue(&mut icon_q(), (h.0 as isize, ticket, IconSrc::Pidl(c as usize)));
    free_src(old);
    _ = SetEvent(HANDLE(ev as *mut _));
}

/// Shell icon of `path`, posted to `h` as [`WM_PANE_ICON`]. The parse and the lookup run on the icon worker.
pub(crate) unsafe fn request_icon_path(h: HWND, ticket: u32, path: &str) {
    if h.0.is_null() || path.is_empty() {
        return;
    }
    let Some(ev) = worker_event() else { return };
    let old = enqueue(&mut icon_q(), (h.0 as isize, ticket, IconSrc::Path(path.to_string())));
    free_src(old);
    _ = SetEvent(HANDLE(ev as *mut _));
}

/// Lives until the process ends. One lookup at a time. It pumps messages so COM on this apartment keeps moving.
pub(crate) fn icon_worker(ev: isize) {
    unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let mut m = MSG::default();
        loop {
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
            let next = {
                let mut q = icon_q();
                (!q.is_empty()).then(|| q.remove(0))
            };
            let Some((h, ticket, src)) = next else {
                _ = MsgWaitForMultipleObjectsEx(Some(&[HANDLE(ev as *mut _)]), INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
                continue;
            };
            let idx = match src {
                IconSrc::Pidl(pidl) => lookup_pidl(pidl, com),
                IconSrc::Path(path) => lookup_path(&path, com),
            };
            _ = PostMessageW(Some(HWND(h as *mut _)), WM_PANE_ICON, WPARAM(ticket as usize), LPARAM(idx as isize));
        }
    }
}

/// Same flags as the Explorer browse: small system-image-list index of this PIDL.
fn lookup_pidl(pidl: usize, com: bool) -> i32 {
    unsafe {
        let pidl = pidl as *const ITEMIDLIST;
        let mut sfi = SHFILEINFOW::default();
        let flags = SHGFI_PIDL | SHGFI_SYSICONINDEX | SHGFI_SMALLICON;
        let found = crate::crash::guard(std::panic::AssertUnwindSafe(|| {
            com && SHGetFileInfoW(PCWSTR(pidl as _), FILE_FLAGS_AND_ATTRIBUTES(0), Some(&mut sfi), size_of::<SHFILEINFOW>() as u32, flags) != 0
        }))
        .unwrap_or(false);
        ILFree(Some(pidl));
        if found { sfi.iIcon.max(-1) } else { -1 }
    }
}

/// Parse on this worker, then the same image-list lookup the shell browse uses.
fn lookup_path(path: &str, com: bool) -> i32 {
    if !com || path.is_empty() {
        return -1;
    }
    unsafe {
        let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        let parsed = crate::crash::guard(std::panic::AssertUnwindSafe(|| {
            SHParseDisplayName(&HSTRING::from(path), None, &mut pidl, 0, None).is_ok() && !pidl.is_null()
        }))
        .unwrap_or(false);
        if !parsed || pidl.is_null() {
            if !pidl.is_null() {
                ILFree(Some(pidl));
            }
            return -1;
        }
        lookup_pidl(pidl as usize, com)
    }
}

pub(crate) unsafe fn drop_icon_request(h: HWND) {
    free_src(unqueue(&mut icon_q(), h.0 as isize));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_ticket_matches_only_the_current_lookup() {
        assert_eq!(take_icon(6, 5, 3), None);
        assert_eq!(take_icon(0, 0, 3), None);
        assert_eq!(take_icon(7, 5, 3), None);
        assert_eq!(take_icon(6, 6, 3), Some(3));
        assert_eq!(take_icon(6, 6, -1), Some(-1));
    }

    #[test]
    fn icon_queue_keeps_one_request_per_pane() {
        let mut q = Vec::new();
        assert!(enqueue(&mut q, (1, 2, IconSrc::Pidl(10))).is_none());
        assert_eq!(enqueue(&mut q, (1, 3, IconSrc::Pidl(11))), Some(IconSrc::Pidl(10)));
        assert_eq!(q, vec![(1, 3, IconSrc::Pidl(11))]);
        assert_eq!(unqueue(&mut q, 1), Some(IconSrc::Pidl(11)));
        assert!(q.is_empty());
        assert!(unqueue(&mut q, 1).is_none());
        assert!(enqueue(&mut q, (1, 4, IconSrc::Path(r"C:\work".into()))).is_none());
        assert_eq!(enqueue(&mut q, (1, 5, IconSrc::Pidl(12))), Some(IconSrc::Path(r"C:\work".into())));
        assert_eq!(q, vec![(1, 5, IconSrc::Pidl(12))]);
    }
}
