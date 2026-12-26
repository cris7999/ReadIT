//! What is kept from one page to the next: a logo or a font may be in all of
//! them.

use std::collections::HashMap;

use readit_core::object::ObjectId;

/// Most bytes of a generation. There are two: 64 MB of each kind of thing.
const GENERATION: usize = 32 << 20;
/// What a thing takes apart from its bytes, so that tiny ones count.
const OVERHEAD: usize = 256;

/// Something that takes memory. It may grow as it is used.
pub(crate) trait Weigh {
    /// The bytes it takes, about.
    fn weight(&self) -> usize;
}

/// The last things used. They all belong to the same document.
#[derive(Debug)]
pub(crate) struct Kept<T> {
    /// With what they weighed when they were kept.
    recent: HashMap<ObjectId, (T, usize)>,
    /// The bytes of those that are recent.
    bytes: usize,
    /// Those that were recent before. They are forgotten all at once, unless
    /// they are used again.
    old: HashMap<ObjectId, (T, usize)>,
}

impl<T> Default for Kept<T> {
    fn default() -> Self {
        Self {
            recent: HashMap::new(),
            bytes: 0,
            old: HashMap::new(),
        }
    }
}

impl<T: Clone + Weigh> Kept<T> {
    pub(crate) fn contains(&self, id: &ObjectId) -> bool {
        self.recent.contains_key(id) || self.old.contains_key(id)
    }

    pub(crate) fn get(&mut self, id: ObjectId) -> Option<T> {
        if let Some((thing, _)) = self.old.remove(&id) {
            self.keep(id, thing);
        }
        self.recent.get(&id).map(|(thing, _)| thing.clone())
    }

    /// Keeps `thing`, unless it is too large. If it was kept, it is weighed
    /// again.
    pub(crate) fn keep(&mut self, id: ObjectId, thing: T) {
        self.old.remove(&id);
        if let Some((_, bytes)) = self.recent.remove(&id) {
            self.bytes -= bytes;
        }
        let bytes = thing.weight().saturating_add(OVERHEAD);
        if bytes > GENERATION {
            return;
        }
        if self.bytes + bytes > GENERATION {
            self.old = std::mem::take(&mut self.recent);
            self.bytes = 0;
        }
        self.bytes += bytes;
        self.recent.insert(id, (thing, bytes));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    impl Weigh for Rc<Cell<usize>> {
        fn weight(&self) -> usize {
            self.get()
        }
    }

    fn thing(bytes: usize) -> Rc<Cell<usize>> {
        Rc::new(Cell::new(bytes))
    }

    fn id(number: u32) -> ObjectId {
        ObjectId::new(number, 0)
    }

    fn weight(kept: &Kept<Rc<Cell<usize>>>) -> usize {
        let things = kept.recent.values().chain(kept.old.values());
        things.map(|(thing, _)| thing.weight()).sum()
    }

    #[test]
    fn what_is_used_stays_and_the_rest_is_forgotten() {
        let mut kept = Kept::default();
        for number in 0..60 {
            kept.keep(id(number), thing(GENERATION / 3 - OVERHEAD));
            assert!(kept.get(id(0)).is_some(), "{number}");
            assert!(weight(&kept) <= 2 * GENERATION);
        }
        assert!(kept.contains(&id(59)));
        assert!(!kept.contains(&id(1)));
        assert!(kept.get(id(1)).is_none());
    }

    #[test]
    fn large_things_are_not_kept() {
        let mut kept = Kept::default();
        kept.keep(id(1), thing(GENERATION));
        assert!(!kept.contains(&id(1)));
        kept.keep(id(1), thing(GENERATION - OVERHEAD));
        assert!(kept.contains(&id(1)));
    }

    #[test]
    fn what_grows_is_weighed_again() {
        let mut kept = Kept::default();
        let things: Vec<_> = (0..30).map(|_| thing(0)).collect();
        for size in 1..100 {
            for (number, thing) in (0..).zip(&things) {
                thing.set(size * GENERATION / 100);
                kept.keep(id(number), thing.clone());
            }
            assert!(weight(&kept) <= 2 * GENERATION, "{size}");
        }
        // Alone, it is forgotten once it is too large.
        let mut kept = Kept::default();
        let one = thing(1);
        kept.keep(id(1), one.clone());
        one.set(GENERATION);
        kept.keep(id(1), one);
        assert!(!kept.contains(&id(1)));
        assert_eq!(kept.bytes, 0);
    }
}
