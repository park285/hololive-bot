use minijinja::ErrorKind;
use serde_json::{Value, json};
use templates::{Bundle, Contract, Entry, Scope};

use super::{
    CONTRACT, Invalid, OUTPUT_LIMIT, RenderError, SOURCE_LIMIT, filters, notification, validate,
};
use crate::template::{Format, TemplateKey};

fn render(body: &str, context: &Value) -> Result<String, RenderError> {
    let key = TemplateKey::CmdMemberNotFound;
    let spec = notification(key, Format::Plain);
    let entry = Entry {
        key: spec.key.clone(),
        scope: Scope::Base,
        body: body.into(),
    };
    let catalog = Contract::new(CONTRACT, [spec])
        .unwrap()
        .with_jinja_filters(filters::register)
        .validate(Bundle {
            id: "test".into(),
            defaults_ref: "tests".into(),
            contract_id: CONTRACT.into(),
            entries: vec![entry],
        })?;
    catalog
        .for_channel("", "ko", "plain")
        .render_key(key.into_str(), context)
        .map_err(Into::into)
}

#[test]
fn output_keeps_trailing_newline_and_is_never_escaped() {
    let context = json!({"member_name": "<b>&\"" });
    assert_eq!(
        render("{{ member_name }}\n", &context).expect("render"),
        "<b>&\"\n"
    );
}

#[test]
fn undefined_names_fail_instead_of_rendering_empty() {
    let error = render("{{ member_name }}", &json!({})).expect_err("strict");
    assert!(
        matches!(error, RenderError::Engine(error) if error.kind() == ErrorKind::UndefinedError)
    );
}

#[test]
fn output_is_bounded_to_64_kib() {
    let exact = "x".repeat(OUTPUT_LIMIT);
    assert_eq!(
        render("{{ member_name }}", &json!({"member_name": exact })).expect("exact"),
        exact
    );
    let over = "x".repeat(OUTPUT_LIMIT + 1);
    let error = render("{{ member_name }}", &json!({"member_name": over })).expect_err("over");
    assert!(matches!(error, RenderError::OutputTooLarge { bytes } if bytes == OUTPUT_LIMIT + 1));
}

#[test]
fn output_stops_growing_once_it_passes_64_kib() {
    let chunk = "x".repeat(1024);
    let body = "{% for i in range(1000) %}{{ member_name }}{% endfor %}";
    let error = render(body, &json!({"member_name": chunk })).expect_err("over");
    assert!(
        matches!(error, RenderError::OutputTooLarge { bytes } if bytes <= OUTPUT_LIMIT + chunk.len()),
        "{error}"
    );
}

#[test]
fn validate_rejects_templates_that_fail_on_sample_data() {
    let error = validate(TemplateKey::CmdMemberNotFound, "{{ 1 / 0 }}").expect_err("division");
    assert!(matches!(error, Invalid::Render(_)), "{error}");
}

#[test]
fn source_is_bounded_to_64_kib() {
    assert!(validate(TemplateKey::CmdMemberNotFound, &"x".repeat(SOURCE_LIMIT)).is_ok());
    let error = validate(
        TemplateKey::CmdMemberNotFound,
        &"x".repeat(SOURCE_LIMIT + 1),
    )
    .expect_err("over");
    assert!(matches!(error, Invalid::TooLarge { bytes } if bytes == SOURCE_LIMIT + 1));
}

#[test]
fn runaway_loops_run_out_of_fuel() {
    let body = "{% for a in range(1000) %}{% for b in range(1000) %}{% endfor %}{% endfor %}";
    let error = render(body, &json!({})).expect_err("fuel");
    assert!(matches!(error, RenderError::Engine(error) if error.kind() == ErrorKind::OutOfFuel));
}

#[test]
fn format_widths_are_paid_for_before_the_padding_is_allocated() {
    let error = render("{{ \"%500000000d\"|format(1) }}", &json!({})).expect_err("width");
    assert!(matches!(error, RenderError::Engine(error) if error.kind() == ErrorKind::OutOfFuel));
    assert_eq!(
        render("{{ \"%05d|%-3s|\"|format(42, \"a\") }}", &json!({})).expect("small"),
        "00042|a  |"
    );
}

#[test]
fn validate_accepts_known_fields_filters_and_namespaces() {
    let body = "{% set n = namespace(value=0) %}{{ member_name|displayline|mdsafe }}{{ n.value }}";
    validate(TemplateKey::CmdMemberNotFound, body).expect("valid");
}

#[test]
fn validate_rejects_fields_the_key_context_does_not_have() {
    let error = validate(TemplateKey::CmdMemberNotFound, "{{ hours }}").expect_err("unknown");
    assert!(matches!(error, Invalid::UnknownVariable(name) if name == "hours"));
    validate(TemplateKey::CmdMemberNoUpcoming, "{{ hours }}").expect("known");
}

#[test]
fn validate_rejects_unknown_filters_and_syntax_errors() {
    let error =
        validate(TemplateKey::CmdMemberNotFound, "{{ member_name|upper2 }}").expect_err("filter");
    assert!(
        matches!(error, Invalid::Unresolved(error) if error.kind() == ErrorKind::UnknownFilter)
    );
    let error =
        validate(TemplateKey::CmdMemberNotFound, "{% if member_name %}").expect_err("syntax");
    assert!(matches!(error, Invalid::Syntax(_)));
}

#[test]
fn validate_checks_loop_bodies_against_the_element_type() {
    for body in [
        "{% for s in streams %}{{ s.titel }}{% endfor %}",
        "{% for s in streams %}{{ s.title|nofilter }}{% endfor %}",
        "{% for s in streams %}{% if s.title %}{{ s.title|nofilter }}{% endif %}{% endfor %}",
        "{% for s in streams %}{% if not s.title %}{{ s.nope }}{% endif %}{% endfor %}",
    ] {
        validate(TemplateKey::CmdLiveStreams, body).expect_err(body);
    }
    let nested = "{% for d in days %}{% for e in d.entries %}{{ e.nmae }}{% endfor %}{% endfor %}";
    validate(TemplateKey::CmdCalendar, nested).expect_err(nested);
    let valid = "{% for d in days %}{% for e in d.entries %}{{ e.name }}{% endfor %}{% endfor %}";
    validate(TemplateKey::CmdCalendar, valid).expect("valid nested");
}

#[test]
fn validate_rejects_go_template_syntax() {
    let error = validate(TemplateKey::CmdMemberNotFound, "{{mdsafe .MemberName}}").expect_err("go");
    assert!(matches!(error, Invalid::UnknownVariable(name) if name == "mdsafe"));
    let error =
        validate(TemplateKey::CmdAlarmAdded, "{{- if .Added -}}x{{- end -}}").expect_err("go");
    assert!(matches!(error, Invalid::UnknownVariable(name) if name == "end"));
}

#[test]
fn templates_that_exceed_the_render_budget_on_sample_data_are_rejected() {
    let runaway = "{% for a in range(1000) %}{% for b in range(1000) %}{% endfor %}{% endfor %}";
    let oversized = "{{ \"%70000s\"|format(\"x\") }}";
    for body in [runaway, oversized] {
        let error = validate(TemplateKey::CmdMemberNotFound, body).expect_err(body);
        assert!(matches!(error, Invalid::Budget(_)), "{body}: {error}");
    }
}
