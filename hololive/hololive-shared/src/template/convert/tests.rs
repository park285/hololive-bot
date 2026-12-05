use minijinja::{Value, context};

use super::{ConvertError, Problem, convert};
use crate::template::engine::Compiled;

fn converted(go: &str) -> String {
    convert(go).unwrap_or_else(|error| panic!("{go:?}: {error}"))
}

fn problem(go: &str) -> Problem {
    let ConvertError { problem, .. } = convert(go).expect_err(go);
    problem
}

fn render(go: &str, context: &Value) -> String {
    Compiled::new(converted(go))
        .expect("compile converted")
        .render(context)
        .expect("render converted")
}

#[test]
fn fields_become_snake_case_names_rooted_at_the_context() {
    assert_eq!(
        converted("{{.MemberName}} {{.URL}} {{.VideoID}} {{.OfficialURL}} {{$.ChannelID}}"),
        "{{ member_name }} {{ url }} {{ video_id }} {{ official_url }} {{ channel_id }}"
    );
}

#[test]
fn functions_map_to_filters_with_go_argument_order() {
    assert_eq!(
        converted("{{mdsafe (truncate 64 (displayline .Title))}}"),
        "{{ title|displayline|truncate(64)|mdsafe }}"
    );
    assert_eq!(
        converted("{{.Title | displayline | mdescape}}"),
        "{{ title|displayline|mdescape }}"
    );
    assert_eq!(
        converted(
            "{{replace (mdsafe .A) \"\\r\\n\" \"\\n\"}}{{join (slice .Names 1) \" / \"}}{{index .Names 0}}{{len .Names}}"
        ),
        "{{ a|mdsafe|replace(\"\\r\\n\", \"\\n\") }}{{ names[1:]|join(\" / \") }}{{ names[0] }}{{ names|length }}"
    );
}

#[test]
fn comparisons_and_logic_keep_go_grouping() {
    assert_eq!(
        converted(
            "{{if not (eq .A 1)}}x{{else if and .B (or .C .D)}}y{{else if eq .E 1 2}}z{{end}}"
        ),
        "{% if not a == 1 %}x{% elif b and (c or d) %}y{% elif e == 1 or e == 2 %}z{% endif %}"
    );
    assert_eq!(
        converted("{{if gt .Count (len .Streams)}}{{end}}"),
        "{% if count > streams|length %}{% endif %}"
    );
}

#[test]
fn printf_becomes_a_literal_or_the_format_filter() {
    assert_eq!(
        converted("{{printf \"\\u200b\\t\\\"q\\\" 100%%\"}}"),
        "{{ \"\\u200b\\t\\\"q\\\" 100%\" }}"
    );
    assert_eq!(
        converted("{{printf \"%02d/%-3s\" .Month .Name}}"),
        "{{ \"%02d/%-3s\"|format(month, name) }}"
    );
    for unsupported in [
        "{{printf \"%v\" .A}}",
        "{{printf \"%05s\" .A}}",
        "{{printf \"%s\"}}",
        "{{printf .A}}",
    ] {
        assert!(
            matches!(problem(unsupported), Problem::UnsupportedPrintf(_)),
            "{unsupported}"
        );
    }
}

#[test]
fn range_binds_dot_index_and_element() {
    assert_eq!(
        converted(
            "{{range $i, $s := .Streams}}{{add $i 1}}{{.Title}}{{$s.URL}}{{$.Title}}{{else}}none{{end}}"
        ),
        "{% for s in streams %}{{ loop.index }}{{ s.title }}{{ s.url }}{{ title }}{% else %}none{% endfor %}"
    );
}

#[test]
fn generated_names_never_shadow_context_fields() {
    assert_eq!(
        converted("{{range .Items}}{{.Item}}{{end}}{{range .Items}}{{end}}"),
        "{% for item2 in items %}{{ item2.item }}{% endfor %}{% for item2 in items %}{% endfor %}"
    );
}

#[test]
fn with_rebinds_dot_through_a_scoped_name() {
    assert_eq!(
        converted("{{with displayline .Name}}**{{mdsafe .}}**{{else}}-{{end}}"),
        "{% with line = name|displayline %}{% if line %}**{{ line|mdsafe }}**{% else %}-{% endif %}{% endwith %}"
    );
    assert_eq!(
        converted("{{with .Name}}{{.}}{{end}}"),
        "{% if name %}{{ name }}{% endif %}"
    );
}

#[test]
fn variables_reassigned_anywhere_become_namespaces_that_survive_loops() {
    let go = "{{$n := 0}}{{range .Items}}{{$n = add $n 1}}{{end}}{{$n}}";
    assert_eq!(
        converted(go),
        "{% set n = namespace(value=0) %}{% for item in items %}{% set n.value = n.value + 1 %}{% endfor %}{{ n.value }}"
    );
    assert_eq!(render(go, &context! { items => vec![1, 2, 3] }), "3");
}

#[test]
fn trim_markers_keep_go_whitespace_semantics() {
    for (go, jinja, rendered) in [
        ("a \n{{- .X -}}\n b", "a \n{{- x -}}\n b", "a1b"),
        ("a\u{3000} {{- .X}}", "a\u{3000}{{ x }}", "a\u{3000}1"),
        ("a {{- /* note */ -}} b", "ab", "ab"),
        ("{{-3}}", "{{ -3 }}", "-3"),
    ] {
        assert_eq!(converted(go), jinja, "{go:?}");
        assert_eq!(render(go, &context! { x => 1 }), rendered, "{go:?}");
    }
}

#[test]
fn jinja_delimiters_in_text_are_kept_literal() {
    let go = "a {% b {# c {{.X}} d{";
    assert_eq!(
        converted(go),
        "{% raw %}a {% b {# c {% endraw %}{{ x }}{% raw %} d{{% endraw %}"
    );
    assert_eq!(render(go, &context! { x => 1 }), "a {% b {# c 1 d{");
}

#[test]
fn unsupported_constructs_are_reported_not_approximated() {
    let cases = [
        ("{{.}}", Problem::DotAtRoot),
        (
            "{{upper .A}}",
            Problem::UnsupportedFunction("upper".to_owned()),
        ),
        (
            "{{template \"x\"}}",
            Problem::UnsupportedAction("template".to_owned()),
        ),
        ("{{if .A}}", Problem::UnclosedBlock("if")),
        ("{{$x}}", Problem::UndefinedVariable("x".to_owned())),
        (
            "{{range $i, $a := .A}}{{range .B}}{{$i}}{{end}}{{end}}",
            Problem::OuterRangeIndex("i".to_owned()),
        ),
        ("{{.Loop}}", Problem::ReservedName("loop".to_owned())),
        (
            "{{mdsafe .A .B}}",
            Problem::Arity {
                function: "mdsafe".to_owned(),
                found: 2,
            },
        ),
        ("{{.A", Problem::UnclosedAction),
        (
            "{{with .A}}{{else with .B}}{{end}}",
            Problem::UnsupportedAction("else in with".to_owned()),
        ),
        (
            "{{range .A}}{{else if .B}}{{end}}",
            Problem::UnsupportedAction("else in range".to_owned()),
        ),
    ];
    for (go, expected) in cases {
        assert_eq!(problem(go), expected, "{go:?}");
    }
}
