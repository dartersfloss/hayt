//! Whether the title has drawn its world yet, told from the draws of its
//! frames. The bridge needs it for `HAYT_WHOLE_SCREEN=1`: what the title
//! shows before that are whole pictures, and they stay where they are
//! (`bridge/metal/whole-screen.h`). An upscale says it too, but the title can
//! upscale by itself (`HAYT_UPSCALER=own`), and then the bridge sees none.

/// On Apple family 10 (M5) a frame of the world had about 4500 draws, one of
/// the startup pictures and of loading 11 at most, both as means.
const DRAWS: u64 = 1000;
/// So many frames in a row: what is drawn once while loading does not count.
const FRAMES: u32 = 60;

#[derive(Debug, Default)]
pub(super) struct World {
    /// The title's draws since the start, at the frame before.
    before: u64,
    /// Frames of the world in a row, up to [`FRAMES`]; then it has come, for good.
    seen: u32,
}

impl World {
    /// The next frame, by the title's draws since the start. Always false
    /// without `HAYT_WHOLE_SCREEN=1`.
    #[cfg(windows)]
    pub(super) fn frame(&mut self, draws: u64) -> bool {
        hayt_core::platform::whole_screen() && self.come(draws)
    }

    fn come(&mut self, draws: u64) -> bool {
        let of_frame = draws.saturating_sub(std::mem::replace(&mut self.before, draws));
        if self.seen < FRAMES {
            self.seen = if of_frame >= DRAWS { self.seen + 1 } else { 0 };
        }
        self.seen == FRAMES
    }
}

#[cfg(test)]
mod tests {
    use super::{DRAWS, FRAMES, World};

    #[test]
    fn the_world_comes_after_enough_full_frames_and_stays() {
        let (mut world, mut draws) = (World::default(), 0);
        let mut frames = |each: u64, count: u32| {
            (0..count).fold(false, |_, _| {
                draws += each;
                world.come(draws)
            })
        };
        assert!(!frames(11, 2000), "startup pictures");
        assert!(!frames(DRAWS - 1, 2000), "a full menu");
        assert!(!frames(DRAWS, FRAMES - 1));
        assert!(!frames(11, 1), "not in a row");
        assert!(!frames(4500, FRAMES - 1));
        assert!(frames(4500, 1));
        assert!(frames(11, 2000), "a later menu or loading picture");
    }

    /// Why `queue::present` counts before it waits: with the next frame's draws already in a worker's count, the
    /// 30th frame, which is presented without the worker, seems to have too few each time.
    #[test]
    fn a_count_read_late_would_never_see_the_world() {
        let at_the_present = |frame: u64| frame * 1500;
        let on_the_worker = |frame: u64| if frame % 30 == 0 { frame * 1500 } else { frame * 1500 + 900 };
        let comes = |count: &dyn Fn(u64) -> u64| {
            let mut world = World::default();
            (1..=600).any(|frame| world.come(count(frame)))
        };
        assert!(comes(&at_the_present));
        assert!(!comes(&on_the_worker));
    }
}
