//! With `HAYT_WHOLE_SCREEN=1` the startup movies fill the output in their own
//! 16:9. The title stretches them to the output's shape, and 20:13 is a good
//! deal higher; here what does not fit is cut off on both sides alike.

pub(crate) type Region = ([f32; 6], [u32; 4]);

/// The supported build puts the decoded movie on its interface plane with
/// this vertex and pixel program pair, as one strip of four vertices. The
/// decoder and the interface's text have other pairs.
pub(crate) fn movie_program(vertex: &str, pixel: &str) -> bool {
    vertex == "80cb958cde505e15" && pixel == "f9bf13c6c099ccec"
}

/// The viewport, past the target's edges where the movie is cut, and the
/// scissor, for a target of `w` x `h`. None if the movie has the target's
/// shape, or the draw does not cover the target.
pub(crate) fn fill([w, h]: [u32; 2], viewports: &[[f32; 6]], scissors: &[[u32; 4]]) -> Option<Region> {
    let (&[[x, y, width, height, near, far]], &[[left, top, sw, sh]]) = (viewports, scissors) else {
        return None;
    };
    // The title's viewport can go past the right edge; the target counts.
    let covers = width.is_finite() && width >= w as f32 && height == h as f32 && sw >= w && sh >= h;
    if w == 0 || h == 0 || (x, y, left, top) != (0.0, 0.0, 0, 0) || !covers {
        return None;
    }
    // Both the target's own, or one of them larger.
    let (wide, high) = (u64::from(w) * 9, u64::from(h) * 16);
    if wide.abs_diff(high) < 16 {
        return None;
    }
    let width = if wide < high { h as f32 * 16.0 / 9.0 } else { w as f32 };
    let height = if wide > high { w as f32 * 9.0 / 16.0 } else { h as f32 };
    let (x, y) = ((w as f32 - width) / 2.0, (h as f32 - height) / 2.0);
    Some(([x, y, width, height, near, far], [0, 0, w, h]))
}

#[cfg(test)]
mod tests {
    use super::{fill, movie_program};

    fn whole([w, h]: [u32; 2]) -> ([[f32; 6]; 1], [[u32; 4]; 1]) {
        ([[0., 0., w as f32, h as f32, 1., 0.]], [[0, 0, w, h]])
    }

    #[test]
    fn only_the_movies_programs_match() {
        assert!(movie_program("80cb958cde505e15", "f9bf13c6c099ccec"));
        assert!(!movie_program("other", "f9bf13c6c099ccec"));
        assert!(!movie_program("80cb958cde505e15", "other"));
    }

    #[test]
    fn a_movie_covers_the_target_and_keeps_its_shape() {
        for (size, [x, y, width, height]) in [
            // The interface's plane at 1920x1248 and 2560x1664, then outputs: the sides go.
            ([3840, 2496], [-298.66666, 0., 4437.3335, 2496.]),
            ([1920, 1248], [-149.33333, 0., 2218.6667, 1248.]),
            ([1728, 1080], [-96., 0., 1920., 1080.]),
            // Wider than the movie: as much above as below.
            ([2560, 1080], [0., -180., 2560., 1440.]),
        ] {
            let (vp, sc) = whole(size);
            let (got, cut) = fill(size, &vp, &sc).unwrap();
            for (got, want) in got.iter().zip([x, y, width, height, 1., 0.]) {
                assert!((got - want).abs() < 0.01, "{size:?}: {got} for {want}");
            }
            assert!((got[2] / got[3] - 16. / 9.).abs() < 1e-4, "{size:?} is squeezed");
            assert_eq!(cut, [0, 0, size[0], size[1]]);
        }
    }

    #[test]
    fn the_right_shape_and_other_draws_stay_as_they_are() {
        for size in [[1920, 1080], [1280, 720], [1664, 936], [3840, 2160]] {
            let (vp, sc) = whole(size);
            assert_eq!(fill(size, &vp, &sc), None, "{size:?}");
        }
        let size = [3840, 2496];
        let (vp, sc) = whole(size);
        // The title's viewport past the right edge still covers it.
        assert_eq!(fill(size, &[[0., 0., 4438., 2496., 1., 0.]], &sc), fill(size, &vp, &sc));
        for part in [[1., 0., 3840., 2496., 1., 0.], [0., 0., 3839., 2496., 1., 0.], [0., 168., 3840., 2160., 1., 0.]] {
            assert_eq!(fill(size, &[part], &sc), None, "{part:?}");
        }
        assert_eq!(fill(size, &vp, &[[0, 0, 3839, 2496]]), None);
        assert_eq!(fill(size, &[vp[0], vp[0]], &sc), None);
        assert_eq!(fill(size, &[], &[]), None);
        assert_eq!(fill([0, 0], &vp, &sc), None);
    }
}
