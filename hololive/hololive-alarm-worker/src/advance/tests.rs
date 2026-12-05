use super::Targets;

#[test]
fn advance_minutes_keep_the_three_and_one_minute_reminders_below_the_lead() {
    let targets = [1, 2, 3, 4, 1440]
        .map(|minutes| Targets::from_advance(minutes).map(|t| t.as_slice().to_vec()));

    assert_eq!(
        targets,
        [
            Some(vec![1]),
            Some(vec![2, 1]),
            Some(vec![3, 1]),
            Some(vec![4, 3, 1]),
            Some(vec![1440, 3, 1]),
        ]
    );
    assert_eq!(Targets::default().as_slice(), &[5, 3, 1]);
}

#[test]
fn advance_minutes_outside_one_day_are_refused() {
    for minutes in [0, 1441, u16::MAX] {
        assert_eq!(Targets::from_advance(minutes), None, "{minutes}");
    }
}
