//! UI-thread cache of DirectWrite layouts and measured widths.
//!
//! A hit requires the same string, font version, max width, DPI, and role.
//! A font-version or DPI change drops every entry. Eviction prefers entries
//! that were not used in the current paint, then stops at the count and byte caps.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

/// Layouts kept at once. A screen is a few dozen rows by four columns, and
/// auto-fit looks at about five pages, so 768 covers the visible window plus
/// a few scrolls of history.
pub(crate) const TEXT_CACHE_CAP: usize = 768;
/// UTF-8 bytes of the key plus [`TEXT_ENTRY_OVERHEAD`] per entry.
/// 1 MiB is above the count cap for ordinary names and long type strings.
pub(crate) const TEXT_CACHE_BYTES: usize = 1024 * 1024;
/// Stand-in for the DirectWrite layout object. The string itself is counted separately.
pub(crate) const TEXT_ENTRY_OVERHEAD: usize = 512;

static FONT_VERSION: AtomicU64 = AtomicU64::new(1);

/// Bump after a font face or size rebuild. Returns the version now in force.
pub(crate) fn bump_font_version() -> u64 {
    FONT_VERSION.fetch_add(1, Ordering::Relaxed) + 1
}

pub(crate) fn entry_bytes(text: &str) -> usize {
    text.len().saturating_add(TEXT_ENTRY_OVERHEAD)
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    text: String,
    font_version: u64,
    max_width: i32,
    dpi: i32,
    role: u8,
}

struct Slot<T> {
    value: T,
    width: i32,
    bytes: usize,
    generation: u32,
}

pub(crate) struct TextCache<T> {
    map: HashMap<Key, Slot<T>>,
    generation: u32,
    bytes: usize,
    count_cap: usize,
    byte_cap: usize,
    font_version: u64,
    dpi: i32,
}

impl<T> TextCache<T> {
    pub(crate) fn new() -> Self {
        Self::with_caps(TEXT_CACHE_CAP, TEXT_CACHE_BYTES)
    }

    pub(crate) fn with_caps(count_cap: usize, byte_cap: usize) -> Self {
        Self {
            map: HashMap::new(),
            generation: 0,
            bytes: 0,
            count_cap: count_cap.max(1),
            byte_cap: byte_cap.max(1),
            font_version: 0,
            dpi: 0,
        }
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.map.len()
    }

    #[cfg(test)]
    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }

    /// Drop everything. The next paint rebuilds what it draws.
    pub(crate) fn set_font_version(&mut self, version: u64) {
        if version != self.font_version {
            self.map.clear();
            self.bytes = 0;
            self.font_version = version;
        }
    }

    /// Drop everything. Layouts are in pixels at the previous DPI.
    pub(crate) fn set_dpi(&mut self, dpi: i32) {
        if dpi != self.dpi {
            self.map.clear();
            self.bytes = 0;
            self.dpi = dpi;
        }
    }

    /// Mark a new paint. Entries not touched afterwards are older than this frame.
    pub(crate) fn begin_frame(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    pub(crate) fn peek(&mut self, text: &str, role: u8, max_width: i32) -> Option<&T> {
        let generation = self.generation;
        let key = self.key(text, role, max_width);
        let slot = self.map.get_mut(&key)?;
        slot.generation = generation;
        Some(&slot.value)
    }

    pub(crate) fn width_of(&mut self, text: &str, role: u8, max_width: i32) -> Option<i32> {
        let generation = self.generation;
        let key = self.key(text, role, max_width);
        let slot = self.map.get_mut(&key)?;
        slot.generation = generation;
        Some(slot.width)
    }

    pub(crate) fn insert(&mut self, text: &str, role: u8, max_width: i32, value: T, width: i32) {
        let key = self.key(text, role, max_width);
        let bytes = entry_bytes(text);
        if let Some(old) = self.map.remove(&key) {
            self.bytes = self.bytes.saturating_sub(old.bytes);
        }
        self.bytes = self.bytes.saturating_add(bytes);
        self.map.insert(key, Slot { value, width, bytes, generation: self.generation });
        self.evict();
    }

    fn key(&self, text: &str, role: u8, max_width: i32) -> Key {
        Key { text: text.to_string(), font_version: self.font_version, max_width, dpi: self.dpi, role }
    }

    fn over(&self) -> bool {
        self.map.len() > self.count_cap || self.bytes > self.byte_cap
    }

    fn evict(&mut self) {
        if !self.over() {
            return;
        }
        let current = self.generation;
        let mut older: Vec<Key> = self.map.iter().filter(|(_, slot)| slot.generation != current).map(|(key, _)| key.clone()).collect();
        older.sort_by(|a, b| {
            let gen_a = self.map[a].generation;
            let gen_b = self.map[b].generation;
            gen_a.cmp(&gen_b).then(a.text.cmp(&b.text)).then(a.role.cmp(&b.role))
        });
        for key in older {
            if !self.over() {
                return;
            }
            self.remove(&key);
        }
        if !self.over() {
            return;
        }
        let mut live: Vec<Key> = self.map.keys().cloned().collect();
        live.sort_by(|a, b| a.text.cmp(&b.text).then(a.max_width.cmp(&b.max_width)).then(a.role.cmp(&b.role)));
        for key in live {
            if !self.over() || self.map.len() <= 1 {
                break;
            }
            self.remove(&key);
        }
    }

    fn remove(&mut self, key: &Key) {
        if let Some(slot) = self.map.remove(key) {
            self.bytes = self.bytes.saturating_sub(slot.bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready(count: usize, bytes: usize) -> TextCache<i32> {
        let mut cache = TextCache::with_caps(count, bytes);
        cache.set_dpi(96);
        cache.set_font_version(1);
        cache
    }

    #[test]
    fn the_same_string_hits_and_a_different_key_misses() {
        let mut cache = ready(8, TEXT_CACHE_BYTES);
        cache.insert("alpha", 1, 120, 7, 40);
        assert_eq!(cache.peek("alpha", 1, 120).copied(), Some(7));
        assert_eq!(cache.width_of("alpha", 1, 120), Some(40));
        assert!(cache.peek("Alpha", 1, 120).is_none());
        assert!(cache.peek("alpha", 1, 80).is_none());
        assert!(cache.peek("alpha", 2, 120).is_none());
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn a_font_version_change_drops_the_cache() {
        let mut cache = ready(8, TEXT_CACHE_BYTES);
        cache.insert("alpha", 1, 120, 7, 40);
        cache.set_font_version(1);
        assert_eq!(cache.len(), 1);
        cache.set_font_version(2);
        assert_eq!(cache.len(), 0);
        assert_eq!(cache.bytes(), 0);
        assert!(cache.peek("alpha", 1, 120).is_none());
    }

    #[test]
    fn a_dpi_change_drops_the_cache() {
        let mut cache = ready(8, TEXT_CACHE_BYTES);
        cache.insert("alpha", 1, 120, 7, 40);
        cache.set_dpi(96);
        assert_eq!(cache.len(), 1);
        cache.set_dpi(144);
        assert_eq!(cache.len(), 0);
        assert!(cache.width_of("alpha", 1, 120).is_none());
    }

    #[test]
    fn eviction_drops_older_generations_before_the_current_paint() {
        let mut cache = ready(2, usize::MAX);
        cache.insert("a", 1, 10, 1, 1);
        cache.insert("b", 1, 10, 2, 2);
        cache.begin_frame();
        assert!(cache.peek("a", 1, 10).is_some(), "touched this paint");
        cache.insert("c", 1, 10, 3, 3);
        assert!(cache.peek("b", 1, 10).is_none(), "b was the older entry");
        assert!(cache.peek("a", 1, 10).is_some());
        assert!(cache.peek("c", 1, 10).is_some());
        assert!(cache.len() <= 2);
    }

    #[test]
    fn eviction_respects_the_byte_cap() {
        let one = entry_bytes("a");
        let mut cache = ready(10, one * 2);
        cache.insert("a", 1, 10, 1, 1);
        cache.insert("b", 1, 10, 2, 2);
        cache.begin_frame();
        assert!(cache.peek("b", 1, 10).is_some());
        cache.insert("c", 1, 10, 3, 3);
        assert!(cache.peek("a", 1, 10).is_none(), "the older entry is the one over the byte cap");
        assert!(cache.bytes() <= one * 2);
        assert!(cache.len() <= 2);
        assert_eq!(TEXT_CACHE_CAP, 768);
        assert_eq!(TEXT_CACHE_BYTES, 1024 * 1024);
        assert_eq!(TEXT_ENTRY_OVERHEAD, 512);
    }
}
