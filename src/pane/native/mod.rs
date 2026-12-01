//! Drawn file list for ordinary folders.
//!
//! When `native_list` is on, a plain drive or UNC folder is painted here.
//! Special folders stay on the Explorer list. The UI thread does not read the
//! directory: [`enumerate`] posts snapshots and [`model`] sorts them.

pub(crate) mod enumerate;
pub(crate) mod format;
pub(crate) mod kind;
pub(crate) mod layout;
pub(crate) mod model;
mod paint;
mod route;
pub(crate) mod timing;
mod win;

pub(crate) use enumerate::mark_ui_thread;
pub(crate) use win::{
    captures, go_back, go_forward, go_parent, list_proc, note_shell_arrival, on_hidden_changed, on_key, open_folder, paint_if_pending, prime_native, reload, restyle_all, row_count, set_filter, shell_deferred, showing,
    take_pending_top, wants_native,
};

/// Direct2D and DirectWrite, once, on the UI thread, before the first folder.
pub(crate) fn warm_paint() {
    let dpi = unsafe { windows::Win32::UI::HiDpi::GetDpiForSystem() }.max(96) as i32;
    paint::warm(dpi);
}
