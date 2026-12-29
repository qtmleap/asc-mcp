//! Small building blocks. Nothing here forbids extra properties: the output
//! layer adds its own keys and Apple adds attributes.
use serde_json::{Value, json};

pub fn string() -> Value {
    json!({"type":"string"})
}
pub fn integer() -> Value {
    json!({"type":"integer"})
}
pub fn number() -> Value {
    json!({"type":"number"})
}
pub fn boolean() -> Value {
    json!({"type":"boolean"})
}
pub fn object() -> Value {
    json!({"type":"object"})
}
pub fn array() -> Value {
    json!({"type":"array"})
}
/// For values copied from Apple or an `Option`, which may be `null`.
pub fn nullable(kind: &str) -> Value {
    json!({"type":[kind,"null"]})
}
pub fn array_of(items: Value) -> Value {
    json!({"type":"array","items":items})
}
pub fn record(properties: Value) -> Value {
    json!({"type":"object","properties":properties})
}
/// The result's own `status`. A failed call carries Apple's HTTP status, an
/// integer, under the same key, so the success values are bound per shape.
pub fn status() -> Value {
    json!({"type":["string","integer"]})
}

/// One `anyOf` branch: these keys exist.
pub fn has(required: &[&str]) -> Value {
    json!({"required":required})
}
/// One `anyOf` branch: these keys exist and `status` is one of `values`.
pub fn when(values: &[&str], required: &[&str]) -> Value {
    let mut keys = vec!["status"];
    keys.extend(required);
    json!({"required":keys,"properties":{"status":{"enum":values}}})
}

/// A workflow result: flat properties and one branch per success shape. Two
/// branches are always added, for Apple's error (`status`, `errors`) and for a
/// result the size limit replaced by a `preview`.
pub fn root(mut properties: Value, mut shapes: Vec<Value>) -> Value {
    properties["errors"] = array();
    properties["preview"] = string();
    properties["truncated"] = boolean();
    shapes.push(has(&["status", "errors"]));
    shapes.push(has(&["preview"]));
    json!({"type":"object","properties":properties,"anyOf":shapes})
}
