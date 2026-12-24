//! Server-side secret references, so a demo account password never has to pass
//! through the model. Only `ASC_SECRET_*` variables can be referenced.
use super::{redact, schema};
use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};

const PREFIX: &str = "ASC_SECRET_";

pub fn resolve(
    name: &str,
    mut args: Value,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<Value> {
    let ours = schema::spec(name).is_some_and(|s| s.accepts(schema::PASSWORD_REF));
    let Some(object) = args.as_object_mut().filter(|_| ours) else {
        return Ok(args);
    };
    let Some(reference) = object.remove(schema::PASSWORD_REF) else {
        return Ok(args);
    };
    if reference.is_null() {
        return Ok(args);
    }
    if object
        .get("demo_account_password")
        .is_some_and(|v| !v.is_null())
    {
        bail!("pass demo_account_password or demo_account_password_ref, not both");
    }
    let reference = reference
        .as_str()
        .filter(|r| {
            !r.is_empty()
                && r.len() <= 64
                && r.bytes()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
        })
        .ok_or_else(|| anyhow!("demo_account_password_ref must match [A-Z0-9_]{{1,64}}"))?;
    let variable = format!("{PREFIX}{reference}");
    let secret = lookup(&variable)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| anyhow!("server secret {variable} is not set"))?;
    redact::remember(&secret);
    object.insert("demo_account_password".into(), json!(secret));
    Ok(args)
}
