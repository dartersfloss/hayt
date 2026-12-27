//! Pixel shaders whose draws the title issues only once (character skin/tattoo
//! baking while loading, and light/reflectance lookup tables at world start).
//!
//! If one of these misses the frame's short pipeline wait budget, its target
//! stays uninitialized until the title reloads it (black skin, dark interiors).
//! These pipelines are routed to the screen-pass worker pool regardless of
//! vertex/depth state, and keep the long wait even while another screen pass is
//! in a late spell. Each one-time pipeline may time out at most [`WAITS`] times
//! before falling back to the normal short wait.
//!
//! Shader list adapted from earlier GPL-3.0-or-later projects (see NOTICE).

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use super::Shader;

/// Pixel programs drawn once, by the first 16 hex digits of their container BLAKE3.
const PROGRAMS: [&str; 12] = [
    // Character decoration baking
    "c0a7fe77b1862e10",
    "0d1575a396dfe513",
    "b7cfd8dda91ebb6b",
    "280967ad158cee0b",
    // Decoration blending
    "fcee612943c008e0",
    "d126bcae5d5d8d26",
    // Environment reflectance, area light, and hair lookup tables
    "a467d848ace5810d",
    "8992ac65c3b6b5eb",
    "f9b6e2728e0628b0",
    "1b86ffadd1d70850",
    "8919e24c5ce2816a",
    "2a0d503ba0532798",
];

/// Maximum number of long waits allowed to time out for one pipeline.
const WAITS: u8 = 2;

/// Whether a pipeline containing `shaders` is a known one-time draw.
pub(super) fn drawn_once(shaders: &[Arc<Shader>]) -> bool {
    shaders
        .iter()
        .any(|s| s.stage == "pixel" && PROGRAMS.contains(&s.hash.as_str()))
}

/// Per-pipeline timeout tracker for a one-time draw.
pub(super) struct Once {
    once: bool,
    ran_out: AtomicU8,
}

impl Once {
    pub(super) fn new(once: bool) -> Once {
        Once {
            once,
            ran_out: AtomicU8::new(0),
        }
    }

    pub(super) fn waits_long(&self) -> bool {
        self.once && self.ran_out.load(Ordering::Relaxed) < WAITS
    }

    pub(super) fn ran_out(&self) {
        let _ = self
            .ran_out
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < WAITS).then_some(n + 1)
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_contains_twelve_unique_hex_prefixes() {
        for (i, hash) in PROGRAMS.iter().enumerate() {
            assert!(
                hash.len() == 16
                    && hash
                        .bytes()
                        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
                "{hash}"
            );
            assert!(!PROGRAMS[..i].contains(hash), "{hash} repeated");
        }
    }

    #[test]
    fn pipeline_waits_long_until_two_timeouts() {
        let p = Once::new(true);
        assert!(p.waits_long());
        p.ran_out();
        assert!(p.waits_long());
        for _ in 0..300 {
            p.ran_out();
            assert!(!p.waits_long());
        }
        assert!(!Once::new(false).waits_long());
    }
}
