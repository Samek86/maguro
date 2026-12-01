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
mod timing;
mod win;

pub(crate) use enumerate::mark_ui_thread;
pub(crate) use win::{
    captures, go_back, go_forward, go_parent, list_proc, note_shell_arrival, on_hidden_changed, on_key, open_folder, reload, restyle_all, row_count, set_filter, showing, take_pending_top, wants_native,
};
