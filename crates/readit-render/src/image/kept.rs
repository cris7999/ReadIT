//! Images kept from one page to the next: a logo may be in all of them.

use std::collections::HashMap;

use readit_core::object::ObjectId;

use crate::image::Image;

/// Most bytes of the images of a generation. There are two: 64 MB.
const GENERATION: usize = 32 << 20;
/// What an image takes apart from its pixels, so that tiny ones count.
const OVERHEAD: usize = 256;

/// The last images used. They all belong to the same document.
#[derive(Debug, Default)]
pub(crate) struct KeptImages {
    recent: HashMap<ObjectId, Image>,
    /// The bytes of those that are recent.
    bytes: usize,
    /// Those that were recent before. They are forgotten all at once, unless
    /// they are used again.
    old: HashMap<ObjectId, Image>,
}

impl KeptImages {
    pub(crate) fn contains(&self, id: &ObjectId) -> bool {
        self.recent.contains_key(id) || self.old.contains_key(id)
    }

    /// The image `id`, if it is kept and takes at most `limit` bytes.
    pub(crate) fn get(&mut self, id: ObjectId, limit: usize) -> Option<Image> {
        if let Some(image) = self.old.remove(&id) {
            self.keep(id, image);
        }
        let image = self.recent.get(&id)?;
        (image.len() <= limit).then(|| image.clone())
    }

    /// Keeps `image`, unless it is too large.
    pub(crate) fn keep(&mut self, id: ObjectId, image: Image) {
        let bytes = image.len().saturating_add(OVERHEAD);
        if bytes > GENERATION || self.recent.contains_key(&id) {
            return;
        }
        if self.bytes + bytes > GENERATION {
            self.old = std::mem::take(&mut self.recent);
            self.bytes = 0;
        }
        self.bytes += bytes;
        self.recent.insert(id, image);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::picture::Raster;
    use std::sync::Arc;

    fn image(bytes: usize) -> Image {
        let raster = Raster::new(bytes, 1, vec![0; bytes]).expect("one row");
        Image::Stencil(Arc::new(raster))
    }

    fn id(number: u32) -> ObjectId {
        ObjectId::new(number, 0)
    }

    #[test]
    fn what_is_used_stays_and_the_rest_is_forgotten() {
        let mut kept = KeptImages::default();
        let third = GENERATION / 3 - OVERHEAD;
        for number in 0..60 {
            kept.keep(id(number), image(third));
            assert!(kept.get(id(0), usize::MAX).is_some(), "{number}");
            let images = kept.recent.values().chain(kept.old.values());
            let bytes: usize = images.map(Image::len).sum();
            assert!(bytes <= 2 * GENERATION, "{bytes}");
        }
        assert!(kept.contains(&id(59)));
        assert!(!kept.contains(&id(1)));
        assert!(kept.get(id(1), usize::MAX).is_none());
    }

    #[test]
    fn large_images_are_not_kept_nor_given() {
        let mut kept = KeptImages::default();
        kept.keep(id(1), image(GENERATION));
        assert!(!kept.contains(&id(1)));
        kept.keep(id(2), image(10));
        assert!(kept.get(id(2), 9).is_none());
        assert_eq!(kept.get(id(2), 10), Some(image(10)));
    }
}
