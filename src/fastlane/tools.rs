//! MCP descriptors and argument parsing. Handlers check arguments themselves
//! as well, so a caller that skips schema validation gains nothing.
use super::{
    STATUS, SYNC,
    config::{PLATFORMS, Settings, TYPES},
    error::ErrorCode,
    sync::Request,
};
use anyhow::{Result, bail};
use serde_json::{Map, Value, json};

pub fn descriptors() -> Vec<Value> {
    vec![
        json!({
            "name": STATUS,
            "title": "Get Fastlane match status",
            "description": "Report whether the opt-in local Fastlane match sync is ready: pinned configuration, Fastlane version, allowed types and platforms, which credentials are configured (never their values), and the last run. Call it before sync_fastlane_match.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
            "annotations": {"readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}
        }),
        json!({
            "name": SYNC,
            "title": "Sync signing assets with Fastlane match",
            "description": "Install existing certificates, keys and provisioning profiles from the operator's match git repository on this Mac with `fastlane match --readonly true`. Writes to the local keychain and profile directory. Never creates, renews or revokes anything at Apple or in the repository. Returns a status or a closed error code, never Fastlane output.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "type": {"type": "string", "enum": TYPES, "description": "Match type. The server may allow fewer; see allowed_types in get_fastlane_match_status."},
                    "platform": {"type": "string", "enum": PLATFORMS, "description": "Match platform. The server may allow fewer; see allowed_platforms."},
                    "dry_run": {"type": "boolean", "default": false, "description": "true runs every check and returns the planned arguments without running match."}
                },
                "required": ["type", "platform"],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": true}
        }),
    ]
}

fn object<'a>(args: &'a Value, known: &[&str]) -> Result<&'a Map<String, Value>> {
    let Some(object) = args.as_object() else {
        bail!("arguments must be an object")
    };
    // The unknown name is not echoed: it is client-controlled text.
    if object.keys().any(|key| !known.contains(&key.as_str())) {
        bail!("unknown argument; accepted: [{}]", known.join(", "))
    }
    Ok(object)
}

pub fn parse_status(args: &Value) -> Result<()> {
    object(args, &[]).map(|_| ())
}

pub fn parse_sync(settings: &Settings, args: &Value) -> Result<Request> {
    let object = object(args, &["type", "platform", "dry_run"])?;
    let pick = |key: &str, allowed: &[&'static str], refusal: ErrorCode| -> Result<&'static str> {
        let Some(value) = object.get(key).and_then(Value::as_str) else {
            bail!("{key} is required and must be a string")
        };
        match allowed.iter().find(|entry| **entry == value) {
            Some(entry) => Ok(entry),
            None => Err(refusal.into()),
        }
    };
    let dry_run = match object.get("dry_run") {
        None => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => bail!("dry_run must be a boolean"),
    };
    Ok(Request {
        kind: pick("type", &settings.types, ErrorCode::TypeNotAllowed)?,
        platform: pick(
            "platform",
            &settings.platforms,
            ErrorCode::PlatformNotAllowed,
        )?,
        dry_run,
    })
}
