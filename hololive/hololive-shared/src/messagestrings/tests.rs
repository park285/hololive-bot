use super::{
    ALARM_WORKER_EGRESS, Error, MISC_ALARM_NO_STREAM, MISC_ALARM_NO_TITLE, MISC_VTUBER_FALLBACK,
    MessageStrings, NAMESPACE_CALENDAR, Requirements,
};

type Row<'a> = (&'a str, &'a str, &'a str);

fn strings(entries: &[Row<'_>]) -> MessageStrings {
    MessageStrings::from_entries(entries.iter().map(|(namespace, key, value)| {
        (
            (*namespace).to_owned(),
            (*key).to_owned(),
            (*value).to_owned(),
        )
    }))
}

#[test]
fn lookups_return_only_non_empty_values() {
    let loaded = strings(&[
        ("misc", "vtuber_fallback", "VTuber"),
        ("misc", "alarm_no_title", ""),
    ]);
    assert_eq!(loaded.text(MISC_VTUBER_FALLBACK), "VTuber");
    assert_eq!(loaded.lookup("misc", "vtuber_fallback"), Some("VTuber"));
    assert_eq!(loaded.lookup("misc", "alarm_no_title"), None);
    assert_eq!(loaded.lookup("calendar", "day"), None);
    assert_eq!(loaded.text(MISC_ALARM_NO_STREAM), "");
}

#[test]
fn validation_names_blank_keys_and_empty_namespaces_like_go() {
    let loaded = strings(&[
        ("misc", "vtuber_fallback", "VTuber"),
        ("misc", "alarm_no_title", "  "),
    ]);
    let requirements = Requirements {
        namespaces: &[NAMESPACE_CALENDAR],
        ..ALARM_WORKER_EGRESS
    };
    let Err(Error::Missing(missing)) = loaded.validate(&requirements) else {
        panic!("missing entries must fail validation");
    };
    assert_eq!(
        missing,
        ["misc/alarm_no_title", "misc/alarm_no_stream", "calendar/*"]
    );
    assert!(
        strings(&[
            ("misc", "vtuber_fallback", "a"),
            ("misc", "alarm_no_title", "b"),
            ("misc", "alarm_no_stream", "c"),
        ])
        .validate(&ALARM_WORKER_EGRESS)
        .is_ok()
    );
    assert_eq!(MISC_ALARM_NO_TITLE.to_string(), "misc/alarm_no_title");
}
