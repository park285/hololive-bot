use std::hint::black_box;
use std::time::Instant;

use hololive_render::{Photo, calendar, schedulecard};

#[path = "../src/calendar/tests/cases.rs"]
mod calendars;
#[path = "../src/schedulecard/tests/cases.rs"]
mod cards;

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

fn calendar_case(renderer: &calendar::Renderer, case: &calendars::Case) {
    let page = calendars::page(case);
    measure(
        case.name,
        || renderer.render(&page).expect("calendar"),
        |jpeg| (1, jpeg.len()),
    );
}

fn card_case(renderer: &schedulecard::Renderer, case: &cards::Case) {
    let card = cards::card(case);
    let template = if case.name.starts_with("orbit-") {
        schedulecard::Template::Orbit
    } else {
        schedulecard::Template::Classic
    };
    measure(
        &case.name,
        || {
            renderer
                .render_pages(&card, case.format, template)
                .expect("card")
        },
        |album| (album.len(), album.iter().map(Vec::len).sum()),
    );
}

fn main() {
    let calendars = calendar::Renderer::new().expect("calendar fonts");
    let cards = schedulecard::Renderer::new().expect("schedule fonts");
    let names: Vec<_> = std::env::args()
        .skip(1)
        .filter(|s| !s.starts_with('-'))
        .collect();
    println!("case,pages,jpeg_bytes,first_us,median_us");
    if names.is_empty() {
        for case in &calendars::CASES {
            calendar_case(&calendars, case);
        }
        for case in cards::all() {
            card_case(&cards, &case);
        }
        return;
    }
    for name in names {
        if calendars::CASES.iter().any(|c| c.name == name) {
            calendar_case(&calendars, &calendars::find(&name));
        } else {
            card_case(&cards, &cards::find(&name));
        }
    }
}
