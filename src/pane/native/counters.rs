//! Paint counters for the test channel.
//!
//! Relaxed atomics. The native list paint path is the only writer. When the
//! channel is off, each call is one relaxed load and does not store.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

static ARMED: AtomicBool = AtomicBool::new(false);
static PAINTS: AtomicU64 = AtomicU64::new(0);
static ROWS: AtomicU64 = AtomicU64::new(0);
static LAYOUTS: AtomicU64 = AtomicU64::new(0);
static INVALIDATES: AtomicU64 = AtomicU64::new(0);
static IDLE: AtomicU64 = AtomicU64::new(0);
/// Invalidates waiting for a paint. A paint with this at zero was not asked for.
static PENDING: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub paints: u64,
    pub rows_painted: u64,
    pub text_layouts: u64,
    pub invalidates: u64,
    pub idle_paints: u64,
}

pub(crate) fn arm() {
    ARMED.store(true, Ordering::Relaxed);
}

pub(crate) fn armed() -> bool {
    ARMED.load(Ordering::Relaxed)
}

pub(crate) fn note_invalidate() {
    if !armed() {
        return;
    }
    INVALIDATES.fetch_add(1, Ordering::Relaxed);
    PENDING.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn note_paint(rows: u64) {
    if !armed() {
        return;
    }
    PAINTS.fetch_add(1, Ordering::Relaxed);
    ROWS.fetch_add(rows, Ordering::Relaxed);
    if idle_if_unsolicited(PENDING.swap(0, Ordering::Relaxed)) {
        IDLE.fetch_add(1, Ordering::Relaxed);
    }
}

/// One DirectWrite text format created for this list. The list does not keep a
/// per-row text layout; formats are the text objects the paint path creates.
pub(crate) fn note_text_layout() {
    if !armed() {
        return;
    }
    LAYOUTS.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn snapshot() -> Snapshot {
    Snapshot {
        paints: PAINTS.load(Ordering::Relaxed),
        rows_painted: ROWS.load(Ordering::Relaxed),
        text_layouts: LAYOUTS.load(Ordering::Relaxed),
        invalidates: INVALIDATES.load(Ordering::Relaxed),
        idle_paints: IDLE.load(Ordering::Relaxed),
    }
}

pub(crate) fn reset() {
    PAINTS.store(0, Ordering::Relaxed);
    ROWS.store(0, Ordering::Relaxed);
    LAYOUTS.store(0, Ordering::Relaxed);
    INVALIDATES.store(0, Ordering::Relaxed);
    IDLE.store(0, Ordering::Relaxed);
    PENDING.store(0, Ordering::Relaxed);
}

/// A paint is idle when nothing has invalidated the list since the previous paint.
pub(crate) fn idle_if_unsolicited(pending_invalidates: u64) -> bool {
    pending_invalidates == 0
}

#[cfg(test)]
mod tests {
    use super::idle_if_unsolicited;

    #[test]
    fn a_paint_with_no_invalidate_is_idle() {
        assert!(idle_if_unsolicited(0));
        assert!(!idle_if_unsolicited(1));
        assert!(!idle_if_unsolicited(4));
    }
}
