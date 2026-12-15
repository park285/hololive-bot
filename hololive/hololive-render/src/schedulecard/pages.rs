use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread;

use super::orbit::{PageAssets, PageNo, paint_page};
use super::orbit_layout::Page;
use super::{
    Canvas, Fallback, FontSet, Fonts, Format, Image, MAX_ALBUM_BYTES, MAX_PAGE_BYTES, RenderError,
    SUPERSAMPLE, encode,
};

pub(super) type Dispatch = dyn Fn(PageTask) + Send + Sync;

type PageSlot = Mutex<Option<Result<Vec<u8>, RenderError>>>;

pub(super) struct Batch {
    fonts: Arc<FontSet>,
    assets: PageAssets,
    pages: Vec<Page>,
    slots: Vec<PageSlot>,
    next: AtomicUsize,
}

pub struct PageTask {
    batch: Arc<Batch>,
    finished: mpsc::Sender<thread::Result<()>>,
}

impl PageTask {
    pub fn run_while(self, available: impl Fn() -> bool) {
        let result = catch_unwind(AssertUnwindSafe(|| self.batch.worker(available)));
        let _ = self.finished.send(result);
    }
}

impl Batch {
    pub(super) fn new(fonts: Arc<FontSet>, assets: PageAssets, pages: Vec<Page>) -> Self {
        Self {
            fonts,
            assets,
            slots: (0..pages.len()).map(|_| Mutex::new(None)).collect(),
            pages,
            next: AtomicUsize::new(0),
        }
    }

    pub(super) fn render(
        self,
        canvas: &mut Canvas<'_>,
        dispatch: Option<&Dispatch>,
    ) -> Result<Vec<Vec<u8>>, RenderError> {
        if self.pages.len() <= 1 {
            self.paint(canvas, || true);
        } else if let Some(submit) = dispatch {
            return Arc::new(self).dispatch(canvas, submit);
        } else {
            self.standalone(canvas);
        }
        self.collect()
    }

    fn standalone(&self, canvas: &mut Canvas<'_>) {
        let workers = thread::available_parallelism()
            .map_or(1, std::num::NonZeroUsize::get)
            .min(4)
            .min(self.pages.len());
        thread::scope(|scope| {
            for _ in 1..workers {
                scope.spawn(|| self.worker(|| true));
            }
            self.paint(canvas, || true);
        });
    }

    fn dispatch(
        self: Arc<Self>,
        canvas: &mut Canvas<'_>,
        submit: &Dispatch,
    ) -> Result<Vec<Vec<u8>>, RenderError> {
        let (finished, done) = mpsc::channel();
        submit(PageTask {
            batch: Arc::clone(&self),
            finished,
        });
        self.paint(canvas, || true);
        if let Ok(Err(payload)) = done.recv() {
            resume_unwind(payload);
        }
        self.collect()
    }

    fn worker(&self, available: impl Fn() -> bool) {
        let (w, h) = Format::Portrait3x4.size();
        let fonts = Fonts::new(&self.fonts, Fallback::ScheduleCard);
        self.paint(&mut Canvas::new(w, h, SUPERSAMPLE, &fonts), available);
    }

    fn paint(&self, canvas: &mut Canvas<'_>, available: impl Fn() -> bool) {
        let (w, h) = Format::Portrait3x4.size();
        let mut output = Image::sized(w, h);
        let total = self.pages.len();
        while available() {
            let i = self.next.fetch_add(1, Ordering::Relaxed);
            let Some(page) = self.pages.get(i) else {
                return;
            };
            let no = PageNo {
                number: i + 1,
                pages: total,
            };
            paint_page(canvas, &self.assets, (page, no));
            canvas.downscale_into(&mut output);
            let encoded = encode(&output, MAX_PAGE_BYTES);
            *self.slots[i].lock().unwrap_or_else(PoisonError::into_inner) = Some(encoded);
        }
    }

    fn collect(&self) -> Result<Vec<Vec<u8>>, RenderError> {
        let mut remaining = MAX_ALBUM_BYTES;
        let mut out = Vec::with_capacity(self.slots.len());
        for slot in &self.slots {
            let page = slot
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
                .ok_or(RenderError::Budget)??;
            remaining = remaining
                .checked_sub(page.len())
                .ok_or(RenderError::Budget)?;
            out.push(page);
        }
        Ok(out)
    }
}
