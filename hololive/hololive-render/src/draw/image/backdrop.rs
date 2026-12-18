use super::Image;

struct Run {
    color: [u8; 4],
    pixels: u16,
}

pub struct Backdrop(Box<[Run]>);

impl Backdrop {
    pub fn capture(image: &Image) -> Self {
        let pixels = image.pixels.as_chunks::<4>().0;
        let mut runs = Vec::new();
        for stretch in pixels.chunk_by(<[u8; 4]>::eq) {
            for chunk in stretch.chunks(usize::from(u16::MAX)) {
                runs.push(Run {
                    color: chunk[0],
                    pixels: u16::try_from(chunk.len()).expect("bounded run"),
                });
            }
        }
        Self(runs.into_boxed_slice())
    }

    pub fn bytes(&self) -> usize {
        size_of_val(&*self.0)
    }

    pub fn paint(&self, image: &mut Image) {
        let mut remaining = image.pixels.as_chunks_mut::<4>().0;
        for run in &self.0 {
            let (pixels, rest) = remaining.split_at_mut(usize::from(run.pixels));
            pixels.fill(run.color);
            remaining = rest;
        }
        debug_assert_eq!(remaining.len(), 0);
    }
}
