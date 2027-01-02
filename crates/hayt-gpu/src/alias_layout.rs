//! mac: which render targets of the title's alias pool may lie over each
//! other in the pool's Metal heap, and where each goes (`metal::poolheap`).
//! Plain std, so its tests run everywhere.

use std::collections::HashMap;

/// A page of the title's memory.
pub(crate) const PAGE: usize = 64 << 10;

/// The packing: `ones` (size, alignment), largest
/// first (ties by index), each at the lowest offset (0, or the end of one
/// placed, on its alignment) where everything placed that it would overlap
/// may lie over it (`shares`). The offsets and the top.
pub(crate) fn pack(ones: &[(u64, u64)], shares: impl Fn(usize, usize) -> bool) -> (Vec<u64>, u64) {
    let mut order: Vec<usize> = (0..ones.len()).collect();
    order.sort_by_key(|&i| (std::cmp::Reverse(ones[i].0), i));
    let mut placed: Vec<(u64, u64, usize)> = Vec::new();
    let mut ends: Vec<u64> = vec![0];
    let mut offsets = vec![0u64; ones.len()];
    for &i in &order {
        let (size, alignment) = (ones[i].0, ones[i].1.max(1));
        let at = ends
            .iter()
            .map(|&end| end.next_multiple_of(alignment))
            .find(|&at| placed.iter().all(|&(from, to, j)| to <= at || from >= at + size || shares(i, j)))
            .unwrap_or(0);
        offsets[i] = at;
        placed.push((at, at + size, i));
        if let Err(spot) = ends.binary_search(&(at + size)) {
            ends.insert(spot, at + size);
        }
    }
    (offsets, placed.iter().map(|p| p.1).max().unwrap_or(0))
}

/// What two spans have in common in title memory.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub(crate) struct Common {
    /// A physical page lies under both.
    pub(crate) page: bool,
    /// The bytes of those pages that are both spans'.
    bytes: usize,
}

impl Common {
    /// Whether the two may lie over each other: nine tenths of the `smaller`
    /// one's bytes are the other's too.
    pub(crate) fn allows(self, smaller: usize) -> bool {
        self.page && self.bytes != 0 && self.bytes * 10 >= smaller * 9
    }
}

/// What pairs of `spans` (start, end, in title memory) have in common, given
/// the physical `pages` mapped there in address order: a matrix, and for
/// each span whether any page lies under it.
pub(crate) fn sharing(spans: &[(usize, usize)], pages: &[(usize, [usize; 2])]) -> (Vec<Vec<Common>>, Vec<bool>) {
    // Under each page: the spans over it, and which of its bytes are theirs.
    let mut by_page: HashMap<[usize; 2], Vec<(usize, usize, usize)>> = HashMap::new();
    let mut any = vec![false; spans.len()];
    for (i, &(from, to)) in spans.iter().enumerate() {
        let first = pages.partition_point(|p| p.0 < from & !(PAGE - 1));
        for p in pages[first..].iter().take_while(|p| p.0 < to) {
            let there = by_page.entry(p.1).or_default();
            if there.last().is_none_or(|t| t.0 != i) {
                there.push((i, from.saturating_sub(p.0), (to - p.0).min(PAGE)));
            }
            any[i] = true;
        }
    }
    let mut shares = vec![vec![Common::default(); spans.len()]; spans.len()];
    for there in by_page.values() {
        for &(i, from, to) in there {
            for &(j, start, end) in there.iter().filter(|t| t.0 != i) {
                let common = &mut shares[i][j];
                common.page = true;
                common.bytes += to.min(end).saturating_sub(from.max(start));
            }
        }
    }
    (shares, any)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_sharers_of_a_page_overlap_and_the_largest_goes_first() {
        // 0 and 1 share a page, 2 shares none: 1 lies over 0's start, 2 behind 0.
        let ones = [(300u64, 100u64), (100, 100), (200, 100)];
        let (offsets, top) = pack(&ones, |a, b| (a.min(b), a.max(b)) == (0, 1));
        assert_eq!(offsets, vec![0, 0, 300]);
        assert_eq!(top, 500);
        // Nothing shares: one after another, each on its alignment.
        let ones = [(150u64, 100u64), (100, 100), (64, 64)];
        let (offsets, top) = pack(&ones, |_, _| false);
        assert_eq!(offsets, vec![0, 200, 320]);
        assert_eq!(top, 384);
        // All share: all at 0.
        let (offsets, top) = pack(&ones, |a, b| a != b);
        assert_eq!(offsets, vec![0, 0, 0]);
        assert_eq!(top, 150);
    }

    #[test]
    fn one_that_shares_with_one_of_two_neighbours_does_not_lie_over_the_other() {
        // 0 and 1 are apart and fill 0..200 and 200..400; 2 shares with 1 only: it goes over 1, not over 0.
        let ones = [(200u64, 1u64), (200, 1), (150, 1)];
        let (offsets, top) = pack(&ones, |a, b| (a.min(b), a.max(b)) == (1, 2));
        assert_eq!(offsets, vec![0, 200, 200]);
        assert_eq!(top, 400);
    }

    #[test]
    fn spans_share_where_one_physical_page_lies_under_both() {
        // Three address pages; the first and the third show physical page 7, the second page 8.
        let pages = [(0x10000, [1, 7]), (0x20000, [1, 8]), (0x30000, [1, 7])];
        let spans = [(0x10000, 0x18000), (0x20000, 0x30000), (0x30000, 0x38000), (0x50000, 0x60000)];
        let (shares, any) = sharing(&spans, &pages);
        assert!(shares[0][2].page && shares[2][0].page);
        assert!(!shares[0][1].page && !shares[1][2].page && !shares[0][0].page);
        assert!(shares[0][2].allows(0x8000));
        assert_eq!(any, vec![true, true, true, false]);
        // A span that starts inside a page has that page under it.
        let (_, any) = sharing(&[(0x18000, 0x19000)], &pages);
        assert_eq!(any, vec![true]);
    }

    /// The layout of `spans`, each target as large as its span.
    fn laid(spans: &[(usize, usize)], pages: &[(usize, [usize; 2])]) -> (Vec<u64>, u64) {
        let ones: Vec<(u64, u64)> = spans.iter().map(|s| ((s.1 - s.0) as u64, 0x1000)).collect();
        let (shares, _) = sharing(spans, pages);
        pack(&ones, |a, b| shares[a][b].allows(ones[a].0.min(ones[b].0) as usize))
    }

    #[test]
    fn targets_that_meet_only_at_their_ends_lie_apart() {
        // Physical pages 0..10: the first target has 0 to 7, the second 7 to 9 (its first page is the first's
        // last), the third 2 and 3. Each is mapped at addresses of its own, as the title has them.
        let at = |k: usize| (k + 1) << 24;
        let targets = [(0, 8), (7, 3), (2, 2)];
        let spans: Vec<(usize, usize)> = (0..3).map(|k| (at(k), at(k) + targets[k].1 * PAGE)).collect();
        let pages: Vec<(usize, [usize; 2])> =
            (0..3).flat_map(|k| (0..targets[k].1).map(move |p| (at(k) + p * PAGE, [1, targets[k].0 + p]))).collect();
        let page = PAGE as u64;
        // The second shares one page of its three with the first, so it lies behind it; the third lies whole
        // inside the first and still shares its place.
        assert_eq!(laid(&spans, &pages), (vec![0, 8 * page, 0], 11 * page));
        // Only the bytes that are both targets' count, not the whole page they meet in.
        let pages = [(0x10000, [1, 7]), (0x40000, [1, 7])];
        let (shares, _) = sharing(&[(0x10000, 0x14000), (0x43000, 0x48000)], &pages);
        assert_eq!(shares[0][1], Common { page: true, bytes: 0x1000 });
        assert_eq!(shares[0][1], shares[1][0]);
        // Side by side in one page: a page in common, no byte.
        let (shares, _) = sharing(&[(0x10000, 0x14000), (0x44000, 0x48000)], &pages);
        assert_eq!(shares[0][1], Common { page: true, bytes: 0 });
        assert!(!shares[0][1].allows(0x4000));
        // Nine tenths, no less.
        let common = |bytes| Common { page: true, bytes };
        assert!(common(900).allows(1000) && !common(899).allows(1000));
    }
}
