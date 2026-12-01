//! Drawn file list for ordinary folders.
//!
//! The pane still shows the Explorer list. This module only reads a directory
//! on a background thread so a later change can paint the rows itself.

pub(crate) mod enumerate;

pub(crate) use enumerate::mark_ui_thread;
