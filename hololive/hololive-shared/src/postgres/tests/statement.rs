use crate::postgres::{Fragment, Quoted, Statement, Template};

#[test]
fn assets_are_trimmed_and_templates_resolve_every_placeholder() {
    let statement = Statement::asset("  SELECT 1;\n\t");
    assert_eq!(statement.sql(), "SELECT 1;");
    let template =
        Template::asset("SELECT {{columns}} FROM {{table}} WHERE id = $1 AND {{table}}.ok\n");
    let columns = Template::asset("id, state");
    let claim = template
        .with("{{columns}}", &columns)
        .with_token("{{table}}", "inbox")
        .finish();
    assert_eq!(
        claim.sql(),
        "SELECT id, state FROM inbox WHERE id = $1 AND inbox.ok"
    );
    assert_eq!(
        template.sql(),
        "SELECT {{columns}} FROM {{table}} WHERE id = $1 AND {{table}}.ok"
    );
    let nested = Template::asset("WITH ready AS ({{ready}}) SELECT * FROM ready")
        .with(
            "{{ready}}",
            &Template::asset("SELECT $1::int AS attempts LIMIT {{limit}}"),
        )
        .with_token("{{limit}}", "$2")
        .finish();
    assert_eq!(
        nested.sql(),
        "WITH ready AS (SELECT $1::int AS attempts LIMIT $2) SELECT * FROM ready"
    );
}

#[test]
#[should_panic(expected = "placeholder {{colums}} not found")]
fn missing_placeholder_panics() {
    let _ = Template::asset("SELECT {{columns}}").with_token("{{colums}}", "id");
}

#[test]
#[should_panic(expected = "empty token for {{table}}")]
fn empty_token_panics() {
    let _ = Template::asset("SELECT * FROM {{table}}").with_token("{{table}}", "");
}

#[test]
#[should_panic(expected = "unresolved placeholder in SQL template")]
fn unfinished_template_panics() {
    let _ = Template::asset("SELECT * FROM {{table}}").finish();
}

#[test]
#[should_panic(expected = "unresolved placeholder in SQL asset")]
fn statement_asset_rejects_placeholders() {
    let _ = Statement::asset("SELECT * FROM {{table}}");
}

#[test]
fn fragment_markers_from_shared_sql_are_placeholders() {
    let template = Template::asset(
        "SELECT id FROM outbox WHERE /* fragment:ready_predicate */ AND claimed_at IS NULL",
    );
    let filled = template
        .with(
            "/* fragment:ready_predicate */",
            &Template::asset("due_at <= $1"),
        )
        .finish();
    assert_eq!(
        filled.sql(),
        "SELECT id FROM outbox WHERE due_at <= $1 AND claimed_at IS NULL"
    );
}

#[test]
#[should_panic(expected = "unresolved placeholder in SQL template")]
fn unfilled_fragment_marker_panics() {
    let _ = Template::asset("UPDATE outbox SET state = 'done' WHERE /* fragment:handoff_fence */")
        .finish();
}

#[test]
#[should_panic(expected = "unresolved placeholder in SQL asset")]
fn statement_asset_rejects_fragment_markers() {
    let _ = Statement::asset("DELETE FROM outbox WHERE /* fragment:ready_predicate */");
}

#[test]
#[should_panic(expected = "empty SQL asset")]
fn empty_asset_panics() {
    let _ = Statement::asset(" \n\t");
}

#[test]
fn positional_templates_fill_each_verb_once_without_rescanning_values() {
    let template = Template::asset("GRANT %s TO %s CONNECTION LIMIT %d\n");
    let values: [&dyn Fragment; 3] = [
        &Template::asset("\"a%s{{b}}\""),
        &Template::asset("\"role\""),
        &Template::asset("7"),
    ];
    let statement = template.with_positional(&values);
    assert_eq!(
        statement.sql(),
        "GRANT \"a%s{{b}}\" TO \"role\" CONNECTION LIMIT 7"
    );
    assert_eq!(
        Template::asset("SELECT 1").with_positional(&[]).sql(),
        "SELECT 1"
    );
}

#[test]
#[should_panic(expected = "SQL template has more verbs than values")]
fn positional_templates_reject_missing_values() {
    let _ = Template::asset("GRANT %s TO %s").with_positional(&[&Template::asset("a")]);
}

#[test]
#[should_panic(expected = "SQL template has fewer verbs than values")]
fn positional_templates_reject_extra_values() {
    let _ = Template::asset("DROP ROLE %s")
        .with_positional(&[&Template::asset("a"), &Template::asset("b")]);
}

#[test]
#[should_panic(expected = "unsupported verb in SQL template")]
fn positional_templates_reject_unknown_verbs() {
    let _ = Template::asset("SELECT %q").with_positional(&[&Template::asset("a")]);
}

#[test]
fn quoted_fragments_escape_identifiers_and_literals() {
    let cases = [
        (Quoted::literal(""), "''"),
        (Quoted::literal("secret"), "'secret'"),
        (Quoted::literal("pa'ss"), "'pa''ss'"),
        (Quoted::literal("a'b'c"), "'a''b''c'"),
        (Quoted::identifier("plain"), "\"plain\""),
        (Quoted::identifier("scraper\"group"), "\"scraper\"\"group\""),
        (Quoted::identifier("nul\0name"), "\"nulname\""),
        (Quoted::integer(-7), "-7"),
    ];
    for (quoted, expected) in cases {
        assert_eq!(quoted.text(), expected);
        assert_eq!(quoted.to_string(), expected);
    }
}

#[test]
#[should_panic(expected = "NUL in SQL literal")]
fn quoted_literals_reject_nul() {
    let _ = Quoted::literal("a\0b");
}

#[test]
fn positional_templates_keep_escaped_percent_signs() {
    let filled = Template::asset("SELECT '%%' || %s, 7 %% %d")
        .with_positional(&[&Quoted::literal("a"), &Quoted::integer(3)]);
    assert_eq!(filled.sql(), "SELECT '%' || 'a', 7 % 3");
}

#[test]
fn filled_values_are_never_rescanned_for_placeholders() {
    let predicate = Quoted::literal("{{1,2},{3,4}}");
    let filled = Template::asset("SELECT coalesce(({{predicate}}), false)")
        .fill("{{predicate}}", &predicate);
    assert_eq!(filled.sql(), "SELECT coalesce(('{{1,2},{3,4}}'), false)");
}

#[test]
#[should_panic(expected = "unresolved placeholder in SQL template")]
fn fill_requires_the_last_placeholder() {
    let _ = Template::asset("SELECT {{a}}, {{b}}").fill("{{a}}", &Quoted::integer(1));
}

#[test]
#[should_panic(expected = "malformed placeholder")]
fn empty_placeholders_are_rejected() {
    let _ = Template::asset("SELECT 1").with_token("", "x");
}
