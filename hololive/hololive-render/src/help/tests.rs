use std::io::Cursor;

use super::{Card, HEIGHT, WIDTH, images};

#[test]
fn help_images_are_the_three_cards_in_reply_order() {
    let ids: Vec<&str> = Card::ALL.iter().map(Card::into_str).collect();
    assert_eq!(ids, ["broadcast", "member-alarm", "anniversary-more"]);
    assert_eq!(images(), Card::ALL.map(Card::png));
}

#[test]
fn every_help_card_is_a_full_size_png() {
    for card in Card::ALL {
        let mut decoder = png::Decoder::new(Cursor::new(card.png()));
        let info = decoder.read_header_info().expect("help card png header");
        assert_eq!(
            (info.width, info.height),
            (WIDTH, HEIGHT),
            "{}",
            card.into_str()
        );
    }
}

#[test]
fn help_cards_are_distinct_images() {
    let [a, b, c] = images();
    assert!(a != b && b != c && a != c);
}
