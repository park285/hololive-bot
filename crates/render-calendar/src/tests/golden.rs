use hololive_render::draw::image::Image;
use hololive_render::golden::{compare, compare_text};

use super::{cases, renderer};

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/tests/golden-2880x3840");
const TEXT_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/tests/golden-text");

fn golden(name: &str) -> Image {
    let case = cases::find(name);
    let img = renderer().paint(&cases::page(&case));
    compare(DIR, name, &img);
    img
}

macro_rules! calendar_goldens {
    ($($test:ident => $name:literal),* $(,)?) => {
        $(
            #[test]
            fn $test() {
                golden($name);
            }
        )*
    };
}

calendar_goldens! {
    prism_anniv => "prism-anniv",
    prism_empty => "prism-empty",
    prism_crowded => "prism-crowded",
    shirokami_bday => "shirokami-bday",
    shirokami_anniv => "shirokami-anniv",
    sakura_bday => "sakura-bday",
    sakura_anniv => "sakura-anniv",
    museum_bday => "museum-bday",
    museum_anniv => "museum-anniv",
    cream_bday => "cream-bday",
    cream_anniv => "cream-anniv",
    kurokami_bday => "kurokami-bday",
    kurokami_anniv => "kurokami-anniv",
    holo_bday => "holo-bday",
    holo_anniv => "holo-anniv",
    poster_empty => "poster-empty",
}

#[test]
fn prism_bday() {
    let img = golden("prism-bday");
    compare_text(TEXT_DIR, "prism-heading", &img, (552, 256));
}
