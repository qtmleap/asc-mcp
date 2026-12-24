//! Argument validation. Every tool rejects unknown keys, nulls, wrong types and
//! unsafe identifiers before any request is sent.
use super::schema::MAX_CSR;
use crate::api_tools::resource_segment;
use anyhow::{Result, anyhow, bail, ensure};
use base64::Engine;
use serde_json::Value;

mod csr;

/// Validate `value` against the subset of JSON Schema used by this module.
pub fn check(schema: &Value, value: &Value, path: &str) -> Result<()> {
    let kind = schema["type"].as_str().unwrap_or_default();
    match kind {
        "object" => {
            let object = value
                .as_object()
                .ok_or_else(|| anyhow!("{path} must be an object"))?;
            let properties = &schema["properties"];
            for key in object.keys() {
                ensure!(
                    properties.get(key).is_some(),
                    "unknown argument {key} in {path}"
                );
            }
            for key in schema["required"].as_array().into_iter().flatten() {
                let key = key.as_str().unwrap_or_default();
                ensure!(object.contains_key(key), "{key} is required");
            }
            for (key, item) in object {
                check(&properties[key], item, key)?;
            }
        }
        "array" => {
            let items = value
                .as_array()
                .ok_or_else(|| anyhow!("{path} must be an array"))?;
            if let Some(max) = schema["maxItems"].as_u64() {
                ensure!(items.len() as u64 <= max, "{path} has too many items");
            }
            for item in items {
                check(&schema["items"], item, path)?;
            }
        }
        "string" => {
            let text = value
                .as_str()
                .ok_or_else(|| anyhow!("{path} must be a string"))?;
            ensure!(!text.trim().is_empty(), "{path} must not be empty");
            if let Some(max) = schema["maxLength"].as_u64() {
                ensure!(text.len() as u64 <= max, "{path} exceeds maximum length");
            }
        }
        "boolean" => ensure!(value.is_boolean(), "{path} must be a boolean"),
        "integer" => {
            let number = value
                .as_u64()
                .ok_or_else(|| anyhow!("{path} must be a positive integer"))?;
            let min = schema["minimum"].as_u64().unwrap_or(0);
            let max = schema["maximum"].as_u64().unwrap_or(u64::MAX);
            ensure!(
                (min..=max).contains(&number),
                "{path} must be between {min} and {max}"
            );
        }
        _ => bail!("unsupported schema for {path}"),
    }
    if let Some(allowed) = schema["enum"].as_array() {
        ensure!(allowed.contains(value), "{path} has an unsupported value");
    }
    Ok(())
}

/// A required, already schema-checked string.
pub fn string<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args[key]
        .as_str()
        .ok_or_else(|| anyhow!("{key} is required"))
}

pub fn boolean(args: &Value, key: &str) -> bool {
    args[key].as_bool().unwrap_or(false)
}

/// A display name: no control characters.
pub fn label<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    let value = string(args, key)?.trim();
    ensure!(
        !value.chars().any(char::is_control),
        "{key} must not contain control characters"
    );
    Ok(value)
}

/// A resource ID, as a percent-encoded path segment.
pub fn resource_id(args: &Value, key: &str) -> Result<String> {
    let value = string(args, key)?;
    ensure!(
        value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')),
        "invalid {key}"
    );
    resource_segment(value)
}

pub fn identifier<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    let value = string(args, key)?;
    ensure!(
        value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-')),
        "{key} contains unsupported characters"
    );
    Ok(value)
}

/// Accept exactly one PEM PKCS#10 certificate request. Anything that looks like key
/// material is refused without echoing the input.
pub fn csr(args: &Value) -> Result<&str> {
    let value = string(args, "csr_content")?;
    ensure!(value.len() <= MAX_CSR, "csr_content exceeds maximum length");
    ensure!(
        !value.contains("PRIVATE KEY"),
        "csr_content contains private key material; send only the certificate request and keep the key local"
    );
    let text = value.trim();
    let body = ["CERTIFICATE REQUEST", "NEW CERTIFICATE REQUEST"]
        .iter()
        .find_map(|label| {
            text.strip_prefix(&format!("-----BEGIN {label}-----"))?
                .strip_suffix(&format!("-----END {label}-----"))
        })
        .ok_or_else(|| anyhow!("csr_content must be one PEM certificate request"))?;
    let encoded: String = body.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    let der = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|_| anyhow!("csr_content is not valid base64 PEM"))?;
    ensure!(
        csr::is_request(&der),
        "csr_content is not a PKCS#10 certificate request"
    );
    Ok(text)
}
