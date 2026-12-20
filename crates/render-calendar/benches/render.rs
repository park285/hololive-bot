use std::hint::black_box;
use std::time::Instant;

use hololive_render_calendar::{Entry, Kind, Member, Page, PageKind, Renderer, Theme};

#[path = "../src/tests/cases.rs"]
mod calendars;

const SAMPLES: usize = 5;

fn measure<T>(name: &str, mut render: impl FnMut() -> T, size: impl Fn(&T) -> (usize, usize)) {
    let start = Instant::now();
    let first = black_box(render());
    let first_us = start.elapsed().as_micros();
    let (pages, bytes) = size(&first);
    drop(first);
    let mut times = [0; SAMPLES];
    for duration in &mut times {
        let start = Instant::now();
        let output = black_box(render());
        *duration = start.elapsed().as_micros();
        assert_eq!(size(&output), (pages, bytes));
    }
    times.sort_unstable();
    println!("{name},{pages},{bytes},{first_us},{}", times[SAMPLES / 2]);
}

fn calendar_case(renderer: &Renderer, case: &calendars::Case) {
    let page = calendars::page(case);
    measure(
        case.name,
        || renderer.render(&page).expect("calendar"),
        |png| (1, png.len()),
    );
}

fn main() {
    let calendars = Renderer::new().expect("calendar fonts");
    let names: Vec<_> = std::env::args()
        .skip(1)
        .filter(|s| !s.starts_with('-'))
        .collect();
    println!("case,pages,png_bytes,first_us,median_us");
    if names.is_empty() {
        for case in &calendars::CASES {
            calendar_case(&calendars, case);
        }
        return;
    }
    for name in names {
        calendar_case(&calendars, &calendars::find(&name));
    }
}
