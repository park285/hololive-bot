use std::fs;
use std::io::Cursor;
use std::path::Path;

use hololive_render::Photo;
use hololive_render_calendar::{Entry, Kind, Member, Page, PageKind, Theme};
use hololive_render_schedule::{Card, Item, Status};

#[path = "../../hololive-render-calendar/src/tests/cases.rs"]
mod calendars;
#[path = "../src/tests/cases.rs"]
mod cards;

const WIDTH: usize = 2880;
const HEIGHT: usize = 3840;

fn pixels(png_bytes: &[u8]) -> Vec<u8> {
    let mut reader = png::Decoder::new(Cursor::new(png_bytes))
        .read_info()
        .expect("read PNG header");
    let mut rgba = vec![0; WIDTH * HEIGHT * 4];
    let frame = reader.next_frame(&mut rgba).expect("decode RGBA image");
    assert_eq!((frame.width, frame.height), (2880, 3840));
    assert_eq!(frame.color_type, png::ColorType::Rgba);
    assert_eq!(frame.bit_depth, png::BitDepth::Eight);
    assert_eq!(frame.buffer_size(), rgba.len());
    rgba
}

fn compare(path: &Path, actual: &[u8]) -> bool {
    let expected = fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    if expected.as_slice() == actual {
        return true;
    }
    let old = pixels(&expected);
    let new = pixels(actual);
    let mut changed = 0_usize;
    let mut max_delta = 0_u8;
    for (idx, (a, b)) in old
        .as_chunks::<4>()
        .0
        .iter()
        .zip(new.as_chunks::<4>().0)
        .enumerate()
    {
        if a == b {
            continue;
        }
        if changed == 0 {
            let (x, y) = (idx % WIDTH, idx / WIDTH);
            eprintln!(
                "{}: first mismatch ({x}, {y}), {a:?} -> {b:?}",
                path.display()
            );
        }
        changed += 1;
        for (&before, &after) in a.iter().zip(b) {
            max_delta = max_delta.max(before.abs_diff(after));
        }
    }
    if changed == 0 {
        eprintln!(
            "{}: PNG bytes differ, identical RGBA pixels",
            path.display()
        );
    } else {
        eprintln!(
            "{}: {changed} pixels differ, max channel delta {max_delta}",
            path.display()
        );
    }
    false
}

fn alpha_grid() -> Photo {
    let mut data = Vec::with_capacity(256 * 256 * 4);
    for alpha in 0..=u8::MAX {
        for red in 0..=u8::MAX {
            data.extend_from_slice(&[red, 255 - red, red ^ alpha, alpha]);
        }
    }
    Photo::from_rgba8(256, 256, &data).expect("alpha test photo")
}

fn render_cases(mut visit: impl FnMut(String, Vec<u8>)) {
    {
        let renderer = hololive_render_calendar::Renderer::new().expect("calendar fonts");
        for name in calendars::CASES.iter().map(|case| case.name) {
            let case = calendars::find(name);
            let png = renderer.render(&calendars::page(&case)).expect("calendar");
            visit(format!("calendar-{}", case.name), png);
        }
    }
    let renderer = hololive_render_schedule::Renderer::new().expect("card fonts");
    for case in cards::all() {
        let png = renderer.render(&cards::card(&case)).expect("schedule");
        visit(format!("schedule-{}", case.name), png);
    }
    for name in ["kyoko-3x4", "tsuzuri-3x4"] {
        let mut card = cards::card(&cards::find(name));
        card.photo = Some(alpha_grid());
        card.provisional = true;
        let png = renderer.render(&card).expect("translucent photo");
        visit(format!("alpha-{name}"), png);
    }
}

#[cfg(test)]
mod tests {
    use super::{compare, pixels, render_cases};
    use std::env;
    use std::fs;
    use std::path::PathBuf;

    fn record_mode() -> bool {
        match env::var("HOLO_RENDER_ACTION").as_deref() {
            Ok("record") => true,
            Ok("check") => false,
            _ => panic!("set HOLO_RENDER_ACTION to record or check"),
        }
    }

    #[test]
    #[ignore = "set HOLO_RENDER_BASELINE and HOLO_RENDER_ACTION (record or check) for a two-revision comparison"]
    fn render_parity() {
        let dir =
            PathBuf::from(env::var_os("HOLO_RENDER_BASELINE").expect("set HOLO_RENDER_BASELINE"));
        assert!(dir.is_absolute(), "use an absolute baseline directory");
        let record = record_mode();
        let manifest = dir.join("cases.txt");
        if record {
            fs::create_dir(&dir).expect("create a new baseline directory, never overwrite");
        } else {
            assert!(manifest.is_file(), "missing or incomplete baseline");
        }
        let mut names = Vec::new();
        let mut failures = Vec::new();
        render_cases(|name, png| {
            assert!(name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
            assert!(!names.contains(&name), "duplicate case {name}");
            let path = dir.join(format!("{name}.png"));
            if record {
                drop(pixels(&png));
                fs::write(path, png).expect("save reference PNG");
            } else if !compare(&path, &png) {
                failures.push(name.clone());
            }
            names.push(name);
        });
        let list = names.join("\n");
        if record {
            fs::write(manifest, list).expect("complete baseline");
        } else {
            assert_eq!(fs::read_to_string(manifest).expect("read case list"), list);
            assert!(failures.is_empty(), "different PNGs: {failures:?}");
        }
        let action = if record { "recorded" } else { "matched" };
        println!("{} PNGs {action} in {}", names.len(), dir.display());
    }
}
