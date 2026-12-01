//! `MAGURO_LIST_TIMING=<file>` appends `navigate`, `first_rows`, and `complete`.
//! The clock is `QueryPerformanceCounter` from the moment navigation starts.
//! When the variable is unset the hot path is one relaxed load.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

static ARMED: AtomicBool = AtomicBool::new(false);
static READY: AtomicBool = AtomicBool::new(false);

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

/// `paint <reason> <rows drawn> <µs>`. No-op when the timing file is unset.
pub(crate) fn write_paint(reason: &str, rows: usize, micros: u64) {
    let Some(path) = path() else { return };
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "paint {reason} {rows} {micros}");
    }
}

pub(crate) fn write_line(start: u64, label: &str) {
    let Some(path) = path() else { return };
    let ms = elapsed_ms(start, now());
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{label} {ms}");
    }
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
}
