//! `HAYT_SERIES_S_POOLS=fit`: scale the Series S render-target and page pools
//! proportionally to output and UI resolution instead of jumping straight to
//! full Series X pool sizes at 16:10 / smaller ultrawide dimensions.

use crate::options::{DisableUpscaling, Options};
use crate::patches::Patch;

/// Environment variable selecting proportional Series S pool sizing (`fit`).
pub const SWITCH: &str = "HAYT_SERIES_S_POOLS";

/// Series S render-target heap size entry (row 0, heap 2, 8 bytes).
pub(crate) const HEAP: usize = 0x6186250 + 8 + 2 * 8;
/// Series S page pool instruction (`mov eax, <64 KiB page count>`).
pub(crate) const PAGES: usize = 0x1d488ac;

const STOCK_OUTPUT: u64 = 1920 * 1080;
const STOCK_UI: u64 = 3840 * 2160;

/// Returns whether proportional Series S pool sizing is requested and safe to apply.
pub(crate) fn wanted(var: &dyn Fn(&str) -> Option<String>) -> bool {
    var(SWITCH).is_some_and(|v| v.trim().eq_ignore_ascii_case("fit"))
        && ["HAYT_RENDER_SCALE", "HAYT_RENDER_SIZE"]
            .iter()
            .all(|own| var(own).is_none_or(|v| v.trim().is_empty()))
}

fn grown(stock: u64, output: (u32, u32), ui: (u32, u32)) -> u64 {
    let px = |(w, h): (u32, u32)| u64::from(w) * u64::from(h);
    let by = |now: u64, then: u64| (stock * now.max(then)).div_ceil(then);
    let most = by(px(output), STOCK_OUTPUT).max(by(px(ui), STOCK_UI));
    most + most.div_ceil(8)
}

/// Reduces Series S pool patches to match `o`'s output and UI sizes with a 12.5% margin.
pub(crate) fn fit(patches: &mut [Patch], o: &Options, ui: (u32, u32)) {
    let Some(output) = o.res.filter(|_| o.disable_upscaling == DisableUpscaling::Off) else {
        return;
    };
    for (at, old, new) in patches {
        match *at {
            HEAP => {
                let (Ok(stock), Ok(large)) = (
                    <[u8; 8]>::try_from(&old[..]),
                    <[u8; 8]>::try_from(&new[..]),
                ) else {
                    continue;
                };
                let size = grown(u64::from_le_bytes(stock), output, ui).next_multiple_of(1 << 20);
                if size < u64::from_le_bytes(large) {
                    *new = size.to_le_bytes().to_vec();
                }
            }
            PAGES if old.len() == 5 && new.len() == 5 && old[0] == 0xb8 => {
                let count = |b: &[u8]| u64::from(u32::from_le_bytes([b[1], b[2], b[3], b[4]]));
                let pages = grown(count(old), output, ui);
                if pages < count(new) {
                    new[1..].copy_from_slice(&(pages as u32).to_le_bytes());
                }
            }
            _ => {}
        }
    }
}

/// Formats a startup summary line when pool patches are present.
pub(crate) fn line(patches: &[Patch]) -> Option<String> {
    let new = |at: usize| patches.iter().find(|p| p.0 == at).map(|p| &p.2);
    let heap = u64::from_le_bytes(new(HEAP)?.get(..8)?.try_into().ok()?);
    let pages = u32::from_le_bytes(new(PAGES)?.get(1..5)?.try_into().ok()?);
    Some(format!(
        "uw: {SWITCH}=fit: Series S render targets {} MB, page pool {} MB (2199 and 710 without)",
        heap >> 20,
        pages / 16
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::patches::{sized, ui_size};

    const MB: u64 = 1 << 20;

    fn stock(at: usize, n: usize) -> Option<Vec<u8>> {
        let mut b = vec![0u8; n];
        match at {
            HEAP => b.copy_from_slice(&(1277 * MB).to_le_bytes()),
            x if x == HEAP + 0x50 => b.copy_from_slice(&(2199 * MB).to_le_bytes()),
            PAGES => {
                b[0] = 0xb8;
                b[1..].copy_from_slice(&(297u32 * 16).to_le_bytes());
            }
            _ => {}
        }
        Some(b)
    }

    fn pools(o: &Options, fit: bool) -> (u64, u32) {
        let p = sized(o, &stock, fit).expect("patches");
        let new = |at: usize| p.iter().find(|x| x.0 == at).map(|x| x.2.clone());
        let heap = new(HEAP).map_or(1277 * MB, |b| u64::from_le_bytes(b.try_into().unwrap()));
        let pages = new(PAGES).map_or(297 * 16, |b| u32::from_le_bytes(b[1..5].try_into().unwrap()));
        (heap, pages)
    }

    fn at(res: (u32, u32)) -> Options {
        Options { res: Some(res), ..Default::default() }
    }

    #[test]
    fn macbook_sizes_shrink_series_s_pools() {
        for res in [(1280, 800), (1440, 900), (1470, 956), (1728, 1080), (1920, 1248)] {
            let (heap, pages) = pools(&at(res), true);
            assert!(heap < 1700 * MB && pages / 16 < 400, "{res:?}: {} MB, {} MB", heap >> 20, pages / 16);
            assert!(heap >= 1277 * MB && pages / 16 >= 297);
        }
        let (heap, pages) = pools(&at((1728, 1080)), false);
        assert_eq!((heap >> 20, pages / 16), (2199, 710));
    }

    #[test]
    fn switch_respects_render_overrides() {
        let env = |pairs: &[(&str, &str)]| {
            let pairs = pairs.to_vec();
            wanted(&move |k| pairs.iter().find(|p| p.0 == k).map(|p| p.1.to_owned()))
        };
        assert!(env(&[(SWITCH, "fit")]));
        assert!(env(&[(SWITCH, " FIT ")]));
        assert!(!env(&[]));
        assert!(!env(&[(SWITCH, "1")]));
        assert!(!env(&[(SWITCH, "fit"), ("HAYT_RENDER_SCALE", "0.75")]));
        assert!(!env(&[(SWITCH, "fit"), ("HAYT_RENDER_SIZE", "1280x720")]));
    }

    #[test]
    fn summary_line_reports_fitted_sizes() {
        let p = sized(&at((1728, 1080)), &stock, true).unwrap();
        let msg = line(&p).unwrap();
        assert!(msg.contains(SWITCH) && msg.contains("2199 and 710 without"), "{msg}");
        let ui = ui_size(&at((1728, 1080))).unwrap();
        assert!(ui.0 >= 3840 && ui.1 >= 2160);
    }
}
