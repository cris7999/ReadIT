//! Many clips open at the same time. What each one leaves of every pixel is
//! as large as the page, so only a few are kept, and the others are found
//! again when they are needed.

use std::sync::atomic::{AtomicUsize, Ordering};

use vello_common::clip::ClipContext;
use vello_common::strip_generator::StripGenerator;
use vello_cpu::kurbo::{Affine, PathEl};
use vello_cpu::peniko::Fill;
use vello_cpu::{Level, Mask};

/// Counts what vello_cpu keeps of the clips that are open in a band, by doing
/// the same.
pub(super) struct Meter<'a> {
    /// The most that all the bands take.
    most: &'a AtomicUsize,
    limit: usize,
    size: (u16, u16),
    context: ClipContext,
    generator: StripGenerator,
    /// For each open clip, its bytes and whether it is in the context.
    open: Vec<(usize, bool)>,
    bytes: usize,
    own_most: usize,
}

impl<'a> Meter<'a> {
    pub(super) fn new(most: &'a AtomicUsize, limit: usize, size: (u16, u16)) -> Self {
        Self {
            most,
            limit,
            size,
            context: ClipContext::new(),
            generator: StripGenerator::new(size.0, size.1, Level::new()),
            open: Vec::new(),
            bytes: 0,
            own_most: 0,
        }
    }

    /// Opens a clip. `false` if all the bands together are over the limit.
    pub(super) fn open(
        &mut self,
        path: impl Iterator<Item = PathEl>,
        rule: Fill,
        place: Affine,
    ) -> bool {
        let mut segments = 0;
        let path = path.inspect(|_| segments += 1);
        self.context
            .push_clip_path(path, &mut self.generator, rule, place, None);
        let kept = self.context.get().map_or(0, |clip| {
            clip.path.alphas.len() + size_of_val(clip.path.strips)
        });
        // Each band keeps the whole path too.
        let bytes = kept + segments * size_of::<PathEl>();
        self.add(bytes, true)
    }

    /// The same for a huge clip, that only takes a mask.
    pub(super) fn open_huge(&mut self) -> bool {
        self.add(usize::from(self.size.0) * usize::from(self.size.1), false)
    }

    fn add(&mut self, bytes: usize, is_path: bool) -> bool {
        self.open.push((bytes, is_path));
        self.bytes += bytes;
        let more = self.bytes.saturating_sub(self.own_most);
        self.own_most += more;
        self.most.fetch_add(more, Ordering::Relaxed) + more <= self.limit
    }

    pub(super) fn close(&mut self) {
        if let Some((bytes, is_path)) = self.open.pop() {
            self.bytes -= bytes;
            if is_path {
                self.context.pop_clip();
            }
        }
    }
}

/// The open clips of a band.
#[derive(Default)]
pub(super) struct ClipStack {
    /// Their items.
    open: Vec<usize>,
    /// What the first clips leave together, by how many they are, from fewer
    /// to more. `None` if they leave nothing.
    kept: Vec<(usize, Option<Mask>)>,
}

/// What is seen through the open clips.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Seen {
    All,
    Part(Mask),
    Nothing,
}

impl ClipStack {
    pub(super) fn clear(&mut self) {
        self.open.clear();
        self.kept.clear();
    }

    pub(super) fn open(&mut self, item: usize) {
        self.open.push(item);
    }

    pub(super) fn close(&mut self) {
        self.open.pop();
        self.kept.retain(|(count, _)| *count <= self.open.len());
    }

    /// What is seen now. `clip` finds what an item leaves of a mask, and is
    /// `None` if it is nothing. It keeps at most `most` masks.
    pub(super) fn seen(
        &mut self,
        most: usize,
        mut clip: impl FnMut(usize, Option<&Mask>) -> Option<Mask>,
    ) -> Seen {
        let all = self.open.len();
        if all == 0 {
            return Seen::All;
        }
        let (mut count, mut mask) = match self.kept.last() {
            Some((count, mask)) => (*count, mask.clone()),
            None => (0, None),
        };
        while count < all {
            // Once nothing is seen, no clip changes it.
            if count == 0 || mask.is_some() {
                mask = clip(self.open[count], mask.as_ref());
            }
            count += 1;
            // The next clips to close are those at the end: most of what is
            // kept is near them.
            let left = all - count;
            if left == 0 || left.is_power_of_two() {
                self.keep(count, mask.clone(), most);
            }
        }
        mask.map_or(Seen::Nothing, Seen::Part)
    }

    fn keep(&mut self, count: usize, mask: Option<Mask>, most: usize) {
        self.kept.push((count, mask));
        if self.kept.len() <= most.max(1) {
            return;
        }
        // The one that is missed the least: close to its neighbors, and far
        // from the last one, which stays.
        let place = |i: usize| self.kept[i].0;
        let missed = |i: usize| {
            let before = i.checked_sub(1).map_or(0, place);
            (place(i + 1) - before) as f64 / (count - place(i)) as f64
        };
        let least = (0..self.kept.len() - 1).min_by(|a, b| missed(*a).total_cmp(&missed(*b)));
        if let Some(least) = least {
            self.kept.remove(least);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A mask that tells how many clips it has.
    fn mask(clips: usize) -> Mask {
        let bytes = u32::try_from(clips).expect("a few").to_be_bytes();
        Mask::from_parts(bytes.to_vec(), 4, 1)
    }

    #[test]
    fn few_masks_are_kept_and_few_are_found_again() {
        let clips = 1000;
        for most in [1, 4, 16, 64] {
            let mut stack = ClipStack::default();
            let mut found = 0;
            let mut check = |stack: &mut ClipStack| {
                let open = stack.open.len();
                let seen = stack.seen(most, |item, below| {
                    found += 1;
                    let expected = (item > 0).then(|| mask(item));
                    assert_eq!(below, expected.as_ref());
                    Some(mask(item + 1))
                });
                assert_eq!(seen, Seen::Part(mask(open)));
                assert!(stack.kept.len() <= most);
            };
            for item in 0..clips {
                stack.open(item);
                check(&mut stack);
            }
            while stack.open.len() > 1 {
                stack.close();
                check(&mut stack);
            }
            stack.close();
            assert_eq!(stack.seen(most, |_, _| None), Seen::All);
            let limit = match most {
                1 => clips * clips,
                4 => 40 * clips,
                _ => 12 * clips,
            };
            assert!(found <= limit, "{found} with {most}");
        }
    }

    #[test]
    fn nothing_is_found_once_nothing_is_seen() {
        let mut stack = ClipStack::default();
        (0..100).for_each(|item| stack.open(item));
        let mut found = 0;
        let mut seen = |stack: &mut ClipStack| {
            stack.seen(4, |item, _| {
                found += 1;
                (item < 3).then(|| mask(item))
            })
        };
        assert_eq!(seen(&mut stack), Seen::Nothing);
        (0..97).for_each(|_| stack.close());
        assert_eq!(seen(&mut stack), Seen::Part(mask(2)));
        assert!(found <= 7, "{found}");
    }
}
