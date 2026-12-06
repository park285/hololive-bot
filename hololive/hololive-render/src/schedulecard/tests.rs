use super::Template;

#[test]
fn templates_round_trip_through_their_stored_names() {
    for template in [Template::Classic, Template::Orbit] {
        assert_eq!(Template::parse(template.as_str()), Some(template));
    }
    assert_eq!(Template::parse("Classic"), None);
    assert_eq!(Template::parse(""), None);
}
