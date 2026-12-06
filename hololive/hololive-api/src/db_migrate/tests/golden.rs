use std::future;

use envutil::Env;
use serde_json::Value;

use crate::db_migrate::{Command, report, run};

const GOLDEN: &str = include_str!("../../../testdata/db_migrate_args.jsonl");

struct Expected {
    args: Vec<String>,
    deployment_only: bool,
    exit: u8,
    stderr: String,
}

fn expected(line: &str) -> Expected {
    let record: Value = serde_json::from_str(line).expect("golden record");
    let args = record["args"]
        .as_array()
        .expect("args")
        .iter()
        .map(|arg| arg.as_str().expect("argument").to_owned())
        .collect();
    Expected {
        args,
        deployment_only: record["deployment_only"]
            .as_bool()
            .expect("deployment_only"),
        exit: u8::try_from(record["exit"].as_u64().expect("exit")).expect("exit code"),
        stderr: record["stderr"].as_str().expect("stderr").to_owned(),
    }
}

async fn observed(case: &Expected) -> (u8, String) {
    let env = Env::from_pairs(Vec::<(String, String)>::new());
    let command = Command {
        args: &case.args,
        env: &env,
        deployment_only: case.deployment_only,
    };
    let outcome = run(command, future::pending(), &mut Vec::new()).await;
    let mut stderr = Vec::new();
    let code = report(&outcome, &mut stderr);
    let text = String::from_utf8(stderr).expect("utf-8");
    (code, text.trim_end().to_owned())
}

#[tokio::test]
async fn arguments_and_early_failures_match_the_go_command() {
    let mut mismatches = Vec::new();
    for line in GOLDEN.lines() {
        let case = expected(line);
        let seen = observed(&case).await;
        if seen != (case.exit, case.stderr.clone()) {
            mismatches.push(format!("{line}\n  rust: {seen:?}"));
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}
