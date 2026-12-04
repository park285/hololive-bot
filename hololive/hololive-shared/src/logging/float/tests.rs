use super::shortest;

#[test]
fn ties_between_shortest_digits_pick_the_even_one() {
    for (exact, want) in [
        ("82080058698655.625", "82080058698655.62"),
        ("-85211181640625.125", "-85211181640625.12"),
        ("4199829101562.03125", "4199829101562.0312"),
        ("986267089843750.75", "986267089843750.8"),
        ("191284179687.109375", "191284179687.10938"),
        ("5.9604644775390625e-8", "5.960464477539063e-8"),
        ("0.1", "0.1"),
        ("1e21", "1e+21"),
        ("-0", "0"),
    ] {
        let value: f64 = exact.parse().expect("float");
        assert_eq!(shortest(value).as_deref(), Some(want), "{exact}");
    }
}

#[test]
fn positions_follow_the_go_json_thresholds() {
    for (value, want) in [
        (1e20, "100000000000000000000"),
        (1.5e-6, "0.0000015"),
        (1e-7, "1e-7"),
        (123.456, "123.456"),
        (-2.5e22, "-2.5e+22"),
    ] {
        assert_eq!(shortest(value).as_deref(), Some(want), "{value}");
    }
    assert_eq!(shortest(f64::NAN), None);
    assert_eq!(shortest(f64::INFINITY), None);
}
