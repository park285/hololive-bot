use super::{Face, Fallback, FontSet, Fonts, Txt, tracked};

fn reference(f: &Fonts<'_>, t: Txt, text: &str, width: f64) -> String {
    if f.width(t, text) <= width {
        return text.to_owned();
    }
    for (i, _) in text.char_indices().rev() {
        let candidate = format!("{}…", text[..i].trim_end_matches(' '));
        if f.width(t, &candidate) <= width {
            return candidate;
        }
    }
    String::new()
}

#[test]
fn ellipsis_preserves_the_longest_fitting_prefix_at_exact_widths() {
    let set = FontSet::load().expect("fonts");
    let f = Fonts::new(&set, Fallback::ScheduleCard);
    for t in [
        tracked(18.5, Face::Bold, 1.5),
        tracked(22.0, Face::Impact, -0.75),
    ] {
        for text in [
            "",
            " ",
            "한  글  ",
            "한국어 (English) 日本語",
            "🧪 test",
            " 가\t나다라",
        ] {
            let mut widths = vec![-1.0, 0.0, f.width(t, text)];
            widths.extend(
                text.char_indices()
                    .map(|(i, _)| f.width(t, &format!("{}…", &text[..i]))),
            );
            for w in widths {
                assert_eq!(f.clamp(t, text, w), reference(&f, t, text, w));
            }
        }
    }
}

#[test]
fn wrapping_preserves_spaces_parentheses_and_multibyte_boundaries() {
    let set = FontSet::load().expect("fonts");
    let f = Fonts::new(&set, Fallback::ScheduleCard);
    let t = tracked(20.0, Face::Bold, 1.0);
    let space = f.width(t, "가나다 ");
    let words = f.wrap(t, "  가나다  라마 ", (space, 2));
    assert_eq!(words, (vec!["가나다".to_owned(), "라마".to_owned()], false));
    let paren = f.wrap(t, "가나다(라)", (f.width(t, "가나다("), 2));
    assert_eq!(paren, (vec!["가나다".to_owned(), "(라)".to_owned()], false));
    let cut = f.wrap(t, "가나다라마", (f.width(t, "가나"), 3));
    assert_eq!(
        cut,
        (
            vec!["가나".to_owned(), "다라".to_owned(), "마".to_owned()],
            true
        )
    );
}
