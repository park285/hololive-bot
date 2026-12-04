use crate::postgres::{Statement, Template};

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
#[should_panic(expected = "empty SQL asset")]
fn empty_asset_panics() {
    let _ = Statement::asset(" \n\t");
}
