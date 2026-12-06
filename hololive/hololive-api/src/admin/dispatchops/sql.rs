use std::sync::LazyLock;

use hololive_shared::postgres::{Fragment, Statement, Template};

const ERROR_CODE: Template = Template::asset(include_str!("queries/error_code_expression.sql"));
const LIST: Template = Template::asset(include_str!("queries/list.sql"));
const LIST_PAGE: Template = Template::asset(include_str!("queries/list_page.sql"));

pub(super) const ACTIONS: Statement = Statement::asset(include_str!("queries/actions.sql"));
pub(super) const REQUEUE: Statement = Statement::asset(include_str!("queries/requeue.sql"));
pub(super) const SETTLE: Statement = Statement::asset(include_str!("queries/settle.sql"));
pub(super) const SUMMARY: Statement = Statement::asset(include_str!("queries/summary.sql"));

fn projection() -> Template {
    LIST.with("{{errorCodeExpression}}", &ERROR_CODE)
}

fn over_projection(sql: &'static str) -> Statement {
    Template::asset(sql).fill("{{listProjection}}", &projection())
}

pub(super) static DETAIL: LazyLock<Statement> =
    LazyLock::new(|| over_projection(include_str!("queries/detail.sql")));
pub(super) static GROUP: LazyLock<Statement> =
    LazyLock::new(|| over_projection(include_str!("queries/group.sql")));
pub(super) static GROUP_LOCKED: LazyLock<Statement> =
    LazyLock::new(|| over_projection(include_str!("queries/group_locked.sql")));
pub(super) static FAILURES: LazyLock<Statement> = LazyLock::new(|| {
    Template::asset(include_str!("queries/failures.sql"))
        .fill("{{errorCodeExpression}}", &ERROR_CODE)
});
static PAGE: LazyLock<Template> =
    LazyLock::new(|| LIST_PAGE.with("{{listProjection}}", &projection()));

pub(super) const ERROR_CODE_EXPRESSION: &str =
    include_str!("queries/error_code_expression.sql").trim_ascii();

struct Clause(String);

impl Fragment for Clause {
    fn text(&self) -> &str {
        &self.0
    }
}

pub(super) fn page(predicates: &[String], limit_param: usize) -> Statement {
    PAGE.with("{{predicates}}", &Clause(predicates.join(" AND ")))
        .fill("{{limit}}", &Clause(format!("${limit_param}")))
}
