//! Snapshot the hair colour-row lookup textures at command-list recording time.
//!
//! Each frame the title copies two small textures from a staging buffer, one
//! row per character's hair, and the hair resolve samples them by row index.
//! Deferring the buffer read until GPU execution lets the CPU overwrite that
//! buffer with the next frame's rows, flashing wrong hair colours.
//!
//! Once a known hair-resolve shader names those two textures in its first
//! descriptor table, subsequent buffer-to-texture copies into them snapshot
//! the bytes during recording into segment-owned memory.
//!
//! Shader list and table offsets adapted from earlier GPL-3.0-or-later projects (see NOTICE).

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, Once};

/// Eight variants of the hair resolve shader, by the first 16 hex digits of their container BLAKE3.
const RESOLVE: [&str; 8] = [
    "1c8165626a581de4",
    "0ccc14877cbec21e",
    "a83a0864ccef9b67",
    "738350c1a01b713a",
    "d240837d597ce9d1",
    "f7fecc64e2b98ed5",
    "0c0380d9ec648626",
    "54bcc8478432ba15",
];

/// Byte offsets of the two colour-row texture views in root table slot 0.
pub(crate) const VIEWS_AT: [u64; 2] = [31 * 32, 32 * 32];

struct Rows {
    textures: [AtomicUsize; 2],
    releases: Mutex<u64>,
}

static ROWS: Rows = Rows::new();

impl Rows {
    const fn new() -> Rows {
        Rows {
            textures: [const { AtomicUsize::new(0) }; 2],
            releases: Mutex::new(0),
        }
    }

    fn releases(&self) -> MutexGuard<'_, u64> {
        self.releases.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn note(&self, mut look_up: impl FnMut() -> [Option<usize>; 2]) -> [Option<usize>; 2] {
        for _ in 0..2 {
            let before = *self.releases();
            let found = look_up();
            let releases = self.releases();
            if *releases == before {
                for (kept, new) in self.textures.iter().zip(found) {
                    if let Some(new) = new {
                        kept.store(new, Relaxed);
                    }
                }
                return found;
            }
        }
        [None; 2]
    }

    fn holds(&self, texture: usize) -> bool {
        texture != 0 && self.textures.iter().any(|t| t.load(Relaxed) == texture)
    }

    fn forget(&self, resource: usize) {
        let mut releases = self.releases();
        *releases += 1;
        for t in self.textures.iter().filter(|t| t.load(Relaxed) == resource) {
            t.store(0, Relaxed);
        }
    }
}

/// Records the two colour-row textures bound when a hair resolve shader dispatches.
pub(crate) fn note(hash: &str, look_up: impl FnMut() -> [Option<usize>; 2]) {
    if !RESOLVE.contains(&hash) {
        return;
    }
    static SAID: [Once; 2] = [const { Once::new() }; 2];
    let found = ROWS.note(look_up);
    let both = found.iter().all(Option::is_some);
    SAID[usize::from(both)].call_once(|| {
        if both {
            tracing::info!(program = hash, "hair_rows: tracking both colour-row textures");
        } else {
            tracing::warn!(program = hash, ?found, "hair_rows: resolve missing one or both colour-row textures");
        }
    });
}

/// Whether copies into `texture` should snapshot source bytes at recording time.
pub(crate) fn read_at_recording(texture: usize) -> bool {
    ROWS.holds(texture)
}

/// Clears tracking for a released resource so reused addresses never match stale entries.
pub(crate) fn forget(resource: usize) {
    ROWS.forget(resource);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_only_last_resolved_textures() {
        let rows = Rows::new();
        assert!(!rows.holds(0) && !rows.holds(0x10));
        rows.note(|| [Some(0x10), Some(0x20)]);
        assert!(rows.holds(0x10) && rows.holds(0x20) && !rows.holds(0x30) && !rows.holds(0));
        rows.note(|| [None, None]);
        assert!(rows.holds(0x10) && rows.holds(0x20));
        rows.note(|| [Some(0x40), None]);
        assert!(rows.holds(0x40) && rows.holds(0x20) && !rows.holds(0x10));
    }

    #[test]
    fn released_texture_is_forgotten() {
        let rows = Rows::new();
        rows.note(|| [Some(0x10), Some(0x20)]);
        rows.forget(0x10);
        assert!(!rows.holds(0x10) && rows.holds(0x20));
        rows.note(|| [Some(0x10), None]);
        assert!(rows.holds(0x10));
    }

    #[test]
    fn resolve_list_is_eight_unique_hex_prefixes() {
        for (i, hash) in RESOLVE.iter().enumerate() {
            assert!(
                hash.len() == 16 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
                "{hash}"
            );
            assert!(!RESOLVE[..i].contains(hash), "{hash} repeated");
        }
    }
}
