//! `MAGURO_LIST_TIMING=<file>` appends stage lines from one navigation.
//!
//! The clock is `QueryPerformanceCounter` at [`begin`], which is the native
//! navigate entry. Lines are `<label> <ms>` and an optional suffix. When the
//! variable is unset the hot path is one relaxed load.

use std::cell::Cell;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

static ARMED: AtomicBool = AtomicBool::new(false);
static READY: AtomicBool = AtomicBool::new(false);
static ORIGIN: AtomicU64 = AtomicU64::new(0);
/// Set by the address bar before shell parsing, so [`enter`] keeps that clock.
static HELD: AtomicBool = AtomicBool::new(false);

thread_local! {
    static CLOCK: Cell<u64> = const { Cell::new(0) };
}

fn path() -> Option<&'static PathBuf> {
    static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    if !READY.load(Ordering::Relaxed) {
        let value = std::env::var_os("MAGURO_LIST_TIMING").filter(|v| !v.is_empty());
        let _ = PATH.set(value.map(PathBuf::from));
        READY.store(true, Ordering::Relaxed);
        ARMED.store(PATH.get().and_then(|p| p.as_ref()).is_some(), Ordering::Relaxed);
    }
    PATH.get().and_then(|p| p.as_ref())
}

pub(crate) fn enabled() -> bool {
    if ARMED.load(Ordering::Relaxed) {
        return true;
    }
    path().is_some()
}

pub(crate) fn now() -> u64 {
    let mut ticks = 0i64;
    unsafe { QueryPerformanceCounter(&mut ticks).ok() };
    ticks as u64
}

fn freq() -> u64 {
    static FREQ: OnceLock<u64> = OnceLock::new();
    *FREQ.get_or_init(|| {
        let mut freq = 0i64;
        unsafe { QueryPerformanceFrequency(&mut freq).ok() };
        (freq as u64).max(1)
    })
}

fn elapsed_ms(start: u64, now: u64) -> u64 {
    now.saturating_sub(start).saturating_mul(1000) / freq()
}

pub(crate) fn elapsed_us(start: u64, now: u64) -> u64 {
    now.saturating_sub(start).saturating_mul(1_000_000) / freq()
}

/// Start a navigation clock. Later [`mark`] lines use this origin.
pub(crate) fn begin(path_text: &str) {
    if !enabled() {
        return;
    }
    HELD.store(false, Ordering::Relaxed);
    let t = now();
    ORIGIN.store(t, Ordering::Relaxed);
    write_parts(t, "navigate", path_text);
}

/// Address-bar entry. [`enter`] keeps this clock so shell parsing stays on it.
pub(crate) fn arm(path_text: &str) {
    begin(path_text);
    if enabled() {
        HELD.store(true, Ordering::Relaxed);
    }
}

/// Clears the address-bar hold when `go_edit` returns, including early returns.
pub(crate) struct HoldRelease;

impl Drop for HoldRelease {
    fn drop(&mut self) {
        HELD.store(false, Ordering::Relaxed);
    }
}

/// `navigate` entry. Keeps a clock [`arm`] already started.
pub(crate) fn enter(path_text: &str) {
    if HELD.swap(false, Ordering::Relaxed) {
        mark("nav_enter");
        return;
    }
    begin(path_text);
}

pub(crate) fn origin() -> u64 {
    if !enabled() {
        return 0;
    }
    ORIGIN.load(Ordering::Relaxed)
}

/// Worker-local clock so a later navigation does not rewrite an in-flight scan.
pub(crate) fn set_clock(t0: u64) {
    CLOCK.with(|cell| cell.set(t0));
}

pub(crate) fn mark(label: &str) {
    mark_from(origin(), label);
}

pub(crate) fn mark_extra(label: &str, extra: &str) {
    mark_from_extra(origin(), label, extra);
}

pub(crate) fn mark_from(start: u64, label: &str) {
    mark_from_extra(start, label, "");
}

pub(crate) fn mark_from_extra(start: u64, label: &str, extra: &str) {
    if start == 0 {
        return;
    }
    write_parts(start, label, extra);
}

pub(crate) fn mark_worker(label: &str) {
    mark_worker_extra(label, "");
}

pub(crate) fn mark_worker_extra(label: &str, extra: &str) {
    let start = CLOCK.with(|cell| cell.get());
    mark_from_extra(start, label, extra);
}

/// `paint <reason> <rows drawn> <µs>`. No-op when the timing file is unset.
pub(crate) fn write_paint(reason: &str, rows: usize, micros: u64) {
    let Some(path) = path() else { return };
    let _gate = gate().lock().unwrap_or_else(|err| err.into_inner());
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "paint {reason} {rows} {micros}");
    }
}

pub(crate) fn write_line(start: u64, label: &str) {
    write_parts(start, label, "");
}

fn write_parts(start: u64, label: &str, extra: &str) {
    let Some(path) = path() else { return };
    let ms = elapsed_ms(start, now());
    let _gate = gate().lock().unwrap_or_else(|err| err.into_inner());
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        if extra.is_empty() {
            let _ = writeln!(file, "{label} {ms}");
        } else {
            let _ = writeln!(file, "{label} {ms} {extra}");
        }
    }
}

fn gate() -> &'static Mutex<()> {
    static GATE: OnceLock<Mutex<()>> = OnceLock::new();
    GATE.get_or_init(|| Mutex::new(()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elapsed_is_zero_for_the_same_tick() {
        let t = now();
        assert!(t > 0);
        assert_eq!(elapsed_ms(t, t), 0);
        assert_eq!(elapsed_us(t, t), 0);
    }

    #[test]
    fn a_zero_clock_does_not_write() {
        set_clock(0);
        mark_from(0, "absent");
        mark_worker("absent");
    }
}
