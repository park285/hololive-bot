use hololive_render::draw::canvas::Canvas;
use hololive_render::draw::text::{Fallback, Fonts};
use time::Month;

use super::renderer;
use crate::model::Spec;
use crate::{Page, PageKind, Theme, poster, prism};

fn drawn_texts(page: &Page) -> Vec<String> {
    let r = renderer();
    let fonts = Fonts::new(&r.fonts, Fallback::Calendar);
    let spec = Spec::new(page);
    let mut c = Canvas::recording_card(&fonts);
    if page.theme == Theme::PrismDaylight {
        prism::paint(&mut c, &spec, &r.skies[usize::from(spec.is_bday)]);
    } else {
        poster::paint(&mut c, &spec, page.theme);
    }
    c.drawn_text
        .expect("recording canvas")
        .into_iter()
        .map(|d| d.value)
        .collect()
}

#[test]
fn empty_pages_are_not_labelled_as_debut_anniversaries() {
    for theme in [Theme::PrismDaylight, Theme::KurokamiRisograph] {
        let texts = drawn_texts(&Page {
            year: 2026,
            month: Month::June,
            kind: PageKind::Empty,
            theme,
            entries: Vec::new(),
            empty_text: String::new(),
            unknown_name: String::new(),
        });
        for want in ["6월 기념일 달력", "기념일 없음"] {
            assert!(texts.iter().any(|t| t == want), "{theme:?}: {texts:?}");
        }
        assert!(
            !texts.iter().any(|t| t.contains("데뷔 기념일")),
            "{theme:?}: {texts:?}"
        );
    }
}
