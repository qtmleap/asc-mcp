//! MCP tool definitions for the Apple Notary API v2 tools.
use super::{LIST_NAME, LOG_NAME, STAPLE_NAME, STATUS_NAME, SUBMIT_NAME};
use serde_json::{Value, json};

fn submission_id_schema() -> Value {
    json!({
        "type": "string",
        "minLength": 36,
        "maxLength": 36,
        "pattern": "^[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}$",
        "description": "Notary submission id: 36-character hyphenated UUID (case-insensitive)."
    })
}

fn read_only() -> Value {
    json!({"readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": true})
}

pub fn tools() -> Vec<Value> {
    vec![
        json!({
            "name": SUBMIT_NAME,
            "title": "Submit for notarization",
            "description": "Submit a signed macOS .dmg, .zip or .pkg to Apple's notary service (Notary API v2): hashes the local file, creates a submission and uploads it to Apple's S3 bucket. Optionally polls until Accepted, Invalid or Rejected. Once a submission_id is returned (including in upload errors), check get_notarization_status before re-submitting. Over HTTP transport this tool requires ASC_NOTARY_ALLOWED_DIRS / --notary-allowed-dirs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "file_path": {"type": "string", "minLength": 1, "maxLength": 4096, "description": "Path to a signed .dmg, .zip or .pkg file."},
                    "submission_name": {"type": "string", "minLength": 1, "maxLength": 255, "description": "Submission name (a single file name). Defaults to the file name."},
                    "wait": {"type": "boolean", "default": false, "description": "Poll until a terminal status or timeout."},
                    "timeout_seconds": {"type": "integer", "minimum": 10, "maximum": 3600, "default": 1800, "description": "Polling budget after the upload completes (wait: true)."},
                    "poll_interval_seconds": {"type": "integer", "minimum": 2, "maximum": 300, "default": 10, "description": "Polling interval (wait: true)."}
                },
                "required": ["file_path"],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": true}
        }),
        json!({
            "name": LIST_NAME,
            "title": "List notarization submissions",
            "description": "List the team's notarization submissions. Apple Notary API v2 returns at most the 100 most recent submissions; status and limit are applied client-side over that window.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "status": {"type": "string", "enum": ["Accepted", "In Progress", "Invalid", "Rejected"]},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 100}
                },
                "additionalProperties": false
            },
            "annotations": read_only()
        }),
        json!({
            "name": STATUS_NAME,
            "title": "Get notarization status",
            "description": "Get the current status of a notarization submission.",
            "inputSchema": {
                "type": "object",
                "properties": {"submission_id": submission_id_schema()},
                "required": ["submission_id"],
                "additionalProperties": false
            },
            "annotations": read_only()
        }),
        json!({
            "name": LOG_NAME,
            "title": "Get notarization log",
            "description": "Fetch and summarize the developer log for a completed notarization submission (issues preview, status code and summary). Large logs are compacted. The presigned log URL is never returned.",
            "inputSchema": {
                "type": "object",
                "properties": {"submission_id": submission_id_schema()},
                "required": ["submission_id"],
                "additionalProperties": false
            },
            "annotations": read_only()
        }),
        json!({
            "name": STAPLE_NAME,
            "title": "Staple notarization ticket",
            "description": "macOS only: staple the notarization ticket to a local .dmg, .pkg or .app bundle in place (xcrun stapler staple), validate it, and optionally assess it with Gatekeeper (spctl). Over HTTP transport this tool requires ASC_NOTARY_ALLOWED_DIRS / --notary-allowed-dirs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "file_path": {"type": "string", "minLength": 1, "maxLength": 4096, "description": "Path to a local .dmg, .pkg or .app bundle."},
                    "verify_gatekeeper": {"type": "boolean", "default": true, "description": "Run spctl --assess after stapler validate."}
                },
                "required": ["file_path"],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": true, "openWorldHint": true}
        }),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_tools_with_closed_schemas() {
        let tools = tools();
        assert_eq!(tools.len(), super::super::TOOLS_COUNT);
        for tool in &tools {
            assert_eq!(tool["inputSchema"]["additionalProperties"], false);
            assert!(super::super::handles(tool["name"].as_str().unwrap()));
        }
        let status = tools.iter().find(|t| t["name"] == STATUS_NAME).unwrap();
        let id = &status["inputSchema"]["properties"]["submission_id"];
        assert_eq!(
            (id["minLength"].as_u64(), id["maxLength"].as_u64()),
            (Some(36), Some(36))
        );
        let staple = tools.iter().find(|t| t["name"] == STAPLE_NAME).unwrap();
        assert_eq!(staple["annotations"]["destructiveHint"], true);
    }
}
