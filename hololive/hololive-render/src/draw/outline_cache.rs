use std::sync::Arc;

use cache::concurrent::ConcurrentSieveCache;
use cache::sieve::Limits;

use super::geom::Shape;
use super::image::AlphaMask;

#[derive(PartialEq, Eq, Hash)]
struct Contour {
    closed: bool,
    points: Box<[[u64; 2]]>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct OutlineKey {
    scale: u64,
    width: u64,
    contours: Arc<[Contour]>,
}

pub(super) type Masks = ConcurrentSieveCache<OutlineKey, Arc<AlphaMask>>;

pub(super) struct OutlineCache {
    pub(super) titles: Masks,
    pub(super) strokes: Masks,
}

impl OutlineCache {
    pub(super) fn new() -> Self {
        Self {
            titles: Masks::new(Limits::with_bytes(32, 12 << 20)),
            strokes: Masks::new(Limits::with_bytes(192, 16 << 20)),
        }
    }
}

impl OutlineKey {
    pub(super) fn capture(shape: &Shape, scale: f64, width: f64) -> (Self, usize) {
        let contours: Arc<[_]> = shape
            .subs
            .iter()
            .map(|path| Contour {
                closed: path.closed,
                points: path
                    .pts
                    .iter()
                    .map(|p| [p.x.to_bits(), p.y.to_bits()])
                    .collect(),
            })
            .collect();
        let bytes = size_of_val(&*contours)
            + contours
                .iter()
                .map(|c| size_of_val(&*c.points))
                .sum::<usize>();
        let key = Self {
            scale: scale.to_bits(),
            width: width.to_bits(),
            contours,
        };
        (key, bytes)
    }
}
