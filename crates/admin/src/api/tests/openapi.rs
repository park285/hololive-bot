use std::sync::LazyLock;

use http::Method;
use regex::Regex;
use serde_json::{Map, Value};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::harness::{Answer, Harness};

static CONTRACT: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../../../../../docs/current/contracts/admin-api.openapi.json"
    ))
    .expect("admin OpenAPI contract")
});

fn operation(method: &Method, route: &str) -> &'static Value {
    let operation = &CONTRACT["paths"][route][method.as_str().to_ascii_lowercase()];
    assert!(
        operation.is_object(),
        "contract has no operation {method} {route}"
    );
    operation
}

fn media_type(answer: &Answer) -> String {
    answer
        .header("content-type")
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}

pub fn assert_response(method: &Method, route: &str, answer: &Answer) {
    let responses = &operation(method, route)["responses"];
    let status = answer.status.to_string();
    let response = responses
        .get(&status)
        .or_else(|| responses.get("default"))
        .unwrap_or_else(|| panic!("contract has no {status} response for {method} {route}"));
    let media = media_type(answer);
    let content = response["content"].get(&media).unwrap_or_else(|| {
        panic!("{method} {route} {status} content type {media:?} is not in the contract")
    });
    if media != "application/json" {
        assert!(
            content.get("schema").is_none() && !answer.body.is_empty(),
            "{method} {route} {status} {media} body must be non-empty bytes without a schema"
        );
        return;
    }
    let value: Value = serde_json::from_slice(&answer.body).unwrap_or_else(|error| {
        panic!(
            "{method} {route} {status} body is not JSON: {error}: {}",
            String::from_utf8_lossy(&answer.body)
        )
    });
    if let Err(violation) = check(&content["schema"], &value, "$") {
        panic!("{method} {route} {status} body violates the contract: {violation}: {value}");
    }
}

pub fn assert_request(method: &Method, route: &str, body: &str, accepted: bool) {
    let schema = &operation(method, route)["requestBody"]["content"]["application/json"]["schema"];
    assert!(
        !schema.is_null(),
        "contract has no request body for {method} {route}"
    );
    let value: Value = serde_json::from_str(body)
        .unwrap_or_else(|error| panic!("{method} {route} request is not JSON: {error}: {body}"));
    match (accepted, check(schema, &value, "$")) {
        (true, Err(violation)) => panic!(
            "{method} {route} producer accepted a request the contract rejects: {violation}: {body}"
        ),
        (false, Ok(())) => {
            panic!("{method} {route} producer rejected a request the contract accepts: {body}")
        }
        _ => {}
    }
}

pub fn assert_upload(route: &str, metadata: &Value, (size, bytes): (usize, usize), accepted: bool) {
    let content =
        &operation(&Method::POST, route)["requestBody"]["content"]["application/octet-stream"];
    let within = |key, count| {
        (1..=bound(content, key).expect("upload limit")).contains(&u64::try_from(count).unwrap())
    };
    let valid = within("x-image-max-bytes", bytes)
        && within("x-metadata-max-bytes", size)
        && check(&content["x-metadata-schema"], metadata, "$").is_ok();
    assert_eq!(valid, accepted, "{metadata}, {bytes} image bytes");
}

pub fn project(value: &Value, keys: &[&str]) -> Value {
    Value::Object(
        keys.iter()
            .map(|key| {
                (
                    (*key).to_owned(),
                    value.get(*key).cloned().unwrap_or(Value::Null),
                )
            })
            .collect(),
    )
}

pub fn component(name: &str) -> &'static Value {
    let schema = &CONTRACT["components"]["schemas"][name];
    assert!(schema.is_object(), "contract has no component {name}");
    schema
}

pub fn assert_component(name: &str, value: &Value) {
    let schema = serde_json::json!({ "$ref": format!("#/components/schemas/{name}") });
    if let Err(violation) = check(&schema, value, "$") {
        panic!("{name} violates the contract: {violation}: {value}");
    }
}

fn check(schema: &Value, value: &Value, at: &str) -> Result<(), String> {
    if let Some(reference) = schema.get("$ref").and_then(Value::as_str) {
        let target = reference
            .strip_prefix("#/components/schemas/")
            .and_then(|name| CONTRACT["components"]["schemas"].get(name))
            .ok_or_else(|| format!("{at}: unresolved {reference}"))?;
        return check(target, value, at);
    }
    check_type(schema.get("type"), value, at)?;
    if let Some(expected) = schema.get("const")
        && expected != value
    {
        return Err(format!("{at}: {value} is not const {expected}"));
    }
    if let Some(Value::Array(allowed)) = schema.get("enum")
        && !allowed.contains(value)
    {
        return Err(format!("{at}: {value} is not in enum {allowed:?}"));
    }
    match value {
        Value::String(text) => check_string(schema, text, at),
        Value::Number(_) => check_number(schema, value, at),
        Value::Array(items) => check_array(schema, items, at),
        Value::Object(fields) => check_object(schema, fields, at),
        Value::Null | Value::Bool(_) => Ok(()),
    }
}

fn json_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::String(_) => "string",
        Value::Number(number) if number.is_i64() || number.is_u64() => "integer",
        Value::Number(_) => "number",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn check_type(declared: Option<&Value>, value: &Value, at: &str) -> Result<(), String> {
    let allowed: Vec<&str> = match declared {
        None => return Ok(()),
        Some(Value::String(single)) => vec![single.as_str()],
        Some(Value::Array(many)) => many.iter().filter_map(Value::as_str).collect(),
        Some(other) => return Err(format!("{at}: unsupported type declaration {other}")),
    };
    let actual = json_type(value);
    if allowed.contains(&actual) || (actual == "integer" && allowed.contains(&"number")) {
        return Ok(());
    }
    Err(format!("{at}: type {actual}, want {allowed:?}"))
}

fn bound(schema: &Value, key: &str) -> Option<u64> {
    schema.get(key).and_then(Value::as_u64)
}

fn check_string(schema: &Value, text: &str, at: &str) -> Result<(), String> {
    let length = text.chars().count() as u64;
    if let Some(min) = bound(schema, "minLength")
        && length < min
    {
        return Err(format!("{at}: length {length} < minLength {min}"));
    }
    if let Some(max) = bound(schema, "maxLength")
        && length > max
    {
        return Err(format!("{at}: length {length} > maxLength {max}"));
    }
    if let Some(pattern) = schema.get("pattern").and_then(Value::as_str)
        && !Regex::new(pattern)
            .expect("contract pattern")
            .is_match(text)
    {
        return Err(format!("{at}: {text:?} does not match {pattern}"));
    }
    match schema.get("format").and_then(Value::as_str) {
        None => Ok(()),
        Some("date-time") => OffsetDateTime::parse(text, &Rfc3339)
            .map(|_| ())
            .map_err(|error| format!("{at}: {text:?} is not an RFC 3339 date-time: {error}")),
        Some(other) => Err(format!("{at}: unsupported format {other}")),
    }
}

fn check_number(schema: &Value, value: &Value, at: &str) -> Result<(), String> {
    let number = value
        .as_f64()
        .ok_or_else(|| format!("{at}: invalid number {value}"))?;
    if let Some(min) = schema.get("minimum").and_then(Value::as_f64)
        && number < min
    {
        return Err(format!("{at}: {value} < minimum {min}"));
    }
    if let Some(max) = schema.get("maximum").and_then(Value::as_f64)
        && number > max
    {
        return Err(format!("{at}: {value} > maximum {max}"));
    }
    Ok(())
}

fn check_array(schema: &Value, items: &[Value], at: &str) -> Result<(), String> {
    let count = items.len() as u64;
    if let Some(min) = bound(schema, "minItems")
        && count < min
    {
        return Err(format!("{at}: {count} items < minItems {min}"));
    }
    if let Some(max) = bound(schema, "maxItems")
        && count > max
    {
        return Err(format!("{at}: {count} items > maxItems {max}"));
    }
    let Some(item_schema) = schema.get("items") else {
        return Ok(());
    };
    items
        .iter()
        .enumerate()
        .try_for_each(|(index, item)| check(item_schema, item, &format!("{at}[{index}]")))
}

fn check_object(schema: &Value, fields: &Map<String, Value>, at: &str) -> Result<(), String> {
    if let Some(Value::Array(required)) = schema.get("required") {
        for name in required.iter().filter_map(Value::as_str) {
            if !fields.contains_key(name) {
                return Err(format!("{at}: missing required {name:?}"));
            }
        }
    }
    for (name, item) in fields {
        let path = format!("{at}.{name}");
        if let Some(property) = schema
            .get("properties")
            .and_then(|properties| properties.get(name))
        {
            check(property, item, &path)?;
            continue;
        }
        match schema.get("additionalProperties") {
            None | Some(Value::Bool(true)) => {}
            Some(Value::Bool(false)) => return Err(format!("{at}: unexpected property {name:?}")),
            Some(additional) => check(additional, item, &path)?,
        }
    }
    Ok(())
}

pub struct Step {
    method: Method,
    path: String,
    route: &'static str,
    body: Option<String>,
    status: u16,
    response: Option<Value>,
}

pub fn call(method: Method, path: impl Into<String>, route: &'static str, status: u16) -> Step {
    Step {
        method,
        path: path.into(),
        route,
        body: None,
        status,
        response: None,
    }
}

pub fn get(path: impl Into<String>, route: &'static str, status: u16) -> Step {
    call(Method::GET, path, route, status)
}

pub type Row = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    u16,
    &'static str,
);

pub fn rows(table: &[Row], vars: &[(&str, String)]) -> Vec<Step> {
    let fill = |text: &str| {
        vars.iter().fold(text.to_owned(), |text, (name, value)| {
            text.replace(name, value)
        })
    };
    table
        .iter()
        .map(|&(method, path, route, body, status, answer)| Step {
            method: method.parse().expect("method"),
            path: fill(path),
            route,
            body: (!body.is_empty()).then(|| fill(body)),
            status,
            response: (!answer.is_empty())
                .then(|| serde_json::from_str(&fill(answer)).expect("answer JSON")),
        })
        .collect()
}

impl Step {
    pub fn answers(self, response: Value) -> Self {
        Self {
            response: Some(response),
            ..self
        }
    }
}

pub async fn exchange(harness: &Harness, step: Step) -> Answer {
    let Step {
        method,
        path,
        route,
        body,
        status,
        response,
    } = step;
    let answer = harness.send(method.clone(), &path, body.as_deref()).await;
    assert_eq!(
        answer.status,
        status,
        "{method} {path} {body:?} answered {}",
        String::from_utf8_lossy(&answer.body)
    );
    if let Some(expected) = response {
        assert_eq!(answer.json(), expected, "{method} {path}");
    }
    if let Some(body) = &body {
        assert_request(&method, route, body, answer.status != 400);
    }
    assert_response(&method, route, &answer);
    answer
}

pub async fn run(harness: &Harness, steps: Vec<Step>) {
    for step in steps {
        exchange(harness, step).await;
    }
}
