use crate::bot::render::variant::{VariantPicker, random_index};

#[test]
fn picker_remembers_each_scope_separately() {
    let picker = VariantPicker::new(|_| 0);
    let pool = ["a", "b"];
    let got = [
        picker.pick("x", &pool),
        picker.pick("y", &pool),
        picker.pick("x", &pool),
        picker.pick("y", &[]),
        picker.pick("z", &pool[..1]),
        picker.pick("z", &pool[..1]),
    ];
    assert_eq!(
        got,
        [Some("a"), Some("a"), Some("b"), None, Some("a"), Some("a")]
    );
}

#[test]
fn picker_covers_the_pool_without_repeats() {
    let picker = VariantPicker::new(random_index);
    let pool = ["original", "a", "b", "c"];
    let mut seen = std::collections::HashSet::new();
    let mut last = None;
    for _ in 0..400 {
        let pick = picker.pick("UC", &pool);
        assert!(pick.is_some() && pick != last);
        seen.insert(pick);
        last = pick;
    }
    assert_eq!(seen.len(), pool.len());
}
