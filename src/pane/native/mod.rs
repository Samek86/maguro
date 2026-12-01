//! Drawn file list for ordinary folders.
//!
//! The pane still shows the Explorer list. This module only reads a directory
//! on a background thread so a later change can paint the rows itself.

pub(crate) mod enumerate;
#[allow(dead_code)] // sort and filter have no UI caller yet
pub(crate) mod model;

pub(crate) use enumerate::mark_ui_thread;
