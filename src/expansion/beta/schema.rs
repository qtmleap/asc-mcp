//! MCP descriptors. Attribute names and enums mirror Apple's App Store Connect
//! OpenAPI (beta operations are identical in 4.4.1 and 4.6.1).
use serde_json::{Map, Value, json};

pub const PERIODS: &[&str] = &["P7D", "P30D", "P90D", "P365D"];

#[derive(Clone, Copy)]
enum Effect {
    Read,
    Create,
    Replace,
}

fn id(description: &str) -> Value {
    json!({"type":"string","minLength":1,"description":description})
}
fn ids(description: &str) -> Value {
    json!({"type":"array","minItems":1,"uniqueItems":true,
        "items":{"type":"string","minLength":1},"description":description})
}
fn flag(description: &str) -> Value {
    json!({"type":"boolean","description":description})
}
fn text(description: &str) -> Value {
    json!({"type":"string","description":description})
}
fn link_limit() -> Value {
    json!({"type":"integer","minimum":1,
        "description":"Maximum public-link testers; only applies while public_link_limit_enabled is true."})
}
fn limit() -> Value {
    json!({"type":"integer","minimum":1,"maximum":200,"description":"Page size (1-200)."})
}
fn cursor() -> Value {
    json!({"type":"string","minLength":1,
        "description":"links.next URL from the previous page of this same collection."})
}
fn period() -> Value {
    json!({"type":"string","enum":PERIODS,"description":"Reporting window."})
}

fn tool(
    name: &str,
    title: &str,
    description: &str,
    effect: Effect,
    properties: Value,
    required: &[&str],
) -> Value {
    let properties: Map<String, Value> = properties.as_object().cloned().unwrap_or_default();
    json!({
        "name": name,
        "title": title,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false
        },
        "annotations": {
            "title": title,
            "readOnlyHint": matches!(effect, Effect::Read),
            "destructiveHint": matches!(effect, Effect::Replace),
            "idempotentHint": !matches!(effect, Effect::Create),
            "openWorldHint": true
        }
    })
}

pub fn tools() -> Vec<Value> {
    use Effect::{Create, Read, Replace};
    vec![
        tool(
            "update_beta_group",
            "Update Beta Group",
            "Rename a TestFlight group or change its public link, link limit, feedback or Mac/Vision availability (PATCH /v1/betaGroups/{id}). Only the fields you pass change; pass at least one.",
            Replace,
            json!({
                "beta_group_id": id("Beta group ID (list_beta_groups)."),
                "name": {"type":"string","minLength":1,"description":"New group name."},
                "public_link_enabled": flag("Turn the public invitation link on or off."),
                "public_link_limit_enabled": flag("Whether the public link has a tester limit."),
                "public_link_limit": link_limit(),
                "feedback_enabled": flag("Whether testers can send feedback."),
                "ios_builds_available_for_apple_silicon_mac": flag("Offer iOS builds on Apple silicon Macs."),
                "ios_builds_available_for_apple_vision": flag("Offer iOS builds on Apple Vision Pro.")
            }),
            &["beta_group_id"],
        ),
        tool(
            "remove_testers_from_group",
            "Remove Testers From Group",
            "Remove testers from ONE beta group (DELETE /v1/betaGroups/{id}/relationships/betaTesters). The tester records and their other groups stay. Use this, not remove_beta_tester, to take someone out of a group.",
            Replace,
            json!({
                "beta_group_id": id("Beta group ID."),
                "tester_ids": ids("Beta tester IDs (list_beta_testers).")
            }),
            &["beta_group_id", "tester_ids"],
        ),
        tool(
            "remove_builds_from_beta_group",
            "Remove Builds From Beta Group",
            "Withdraw builds from one beta group (DELETE /v1/betaGroups/{id}/relationships/builds). The builds are not expired and stay in other groups; use update_build to expire a bad build everywhere.",
            Replace,
            json!({
                "beta_group_id": id("Beta group ID."),
                "build_ids": ids("Build IDs (list_builds).")
            }),
            &["beta_group_id", "build_ids"],
        ),
        tool(
            "update_build",
            "Update Build",
            "Set export compliance on a build, or expire it (PATCH /v1/builds/{id}). Expiring stops TestFlight testing of the build and cannot be undone. Pass at least one of expired or uses_non_exempt_encryption.",
            Replace,
            json!({
                "build_id": id("Build ID (list_builds)."),
                "expired": flag("true expires the build for all testers."),
                "uses_non_exempt_encryption": flag("Export compliance answer. Ask the app owner; do not guess.")
            }),
            &["build_id"],
        ),
        tool(
            "set_build_individual_testers",
            "Set Build Individual Testers",
            "Add or remove individually assigned testers on a build (POST or DELETE /v1/builds/{id}/relationships/individualTesters). One request per call; this does not replace the list. Adding can notify testers.",
            Replace,
            json!({
                "build_id": id("Build ID."),
                "action": {"type":"string","enum":["add","remove"],"description":"Whether to add or remove the testers."},
                "tester_ids": ids("Beta tester IDs.")
            }),
            &["build_id", "action", "tester_ids"],
        ),
        tool(
            "list_build_individual_testers",
            "List Build Individual Testers",
            "Testers assigned to a build individually rather than through a group (GET /v1/builds/{id}/individualTesters). Returns personal data.",
            Read,
            json!({"build_id": id("Build ID."), "limit": limit(), "cursor": cursor()}),
            &["build_id"],
        ),
        tool(
            "resend_beta_invitation",
            "Resend Beta Invitation",
            "Send a TestFlight invitation email to an existing tester again (POST /v1/betaTesterInvitations). Sends email immediately; do not repeat after an unclear failure.",
            Create,
            json!({
                "app_id": id("App ID."),
                "tester_id": id("Existing beta tester ID (list_beta_testers).")
            }),
            &["app_id", "tester_id"],
        ),
        tool(
            "get_beta_app_review_detail",
            "Get Beta App Review Detail",
            "Read the TestFlight Beta App Review contact, demo account and notes for an app (GET /v1/apps/{id}/betaAppReviewDetail). The demo password is redacted.",
            Read,
            json!({"app_id": id("App ID.")}),
            &["app_id"],
        ),
        tool(
            "update_beta_app_review_detail",
            "Update Beta App Review Detail",
            "Change the Beta App Review contact, demo account or notes needed for external testing (PATCH /v1/betaAppReviewDetails/{id}). Only the fields you pass change; an empty string clears a text field.",
            Replace,
            json!({
                "detail_id": id("Detail ID (data.id from get_beta_app_review_detail)."),
                "contact_first_name": text("Review contact first name."),
                "contact_last_name": text("Review contact last name."),
                "contact_phone": text("Review contact phone."),
                "contact_email": text("Review contact email."),
                "demo_account_name": text("Demo account user name."),
                "demo_account_password": text("Demo account password; never echoed back."),
                "demo_account_required": flag("Whether review needs a demo account."),
                "notes": text("Notes for the reviewer.")
            }),
            &["detail_id"],
        ),
        tool(
            "get_beta_tester_usage_metrics",
            "Get Beta Tester Usage Metrics",
            "Tester sessions, crashes and feedback for an app or a beta group (betaTesterUsages metrics). Pass exactly one of app_id or beta_group_id. Omit limit unless needed; Apple may reject it without grouping or filters (not verified live).",
            Read,
            json!({
                "app_id": id("App ID."),
                "beta_group_id": id("Beta group ID."),
                "period": period(),
                "group_by_tester": flag("Break results down per tester."),
                "tester_id": id("Only this tester."),
                "limit": limit(),
                "cursor": cursor()
            }),
            &[],
        ),
        tool(
            "get_individual_beta_tester_usage",
            "Get Individual Beta Tester Usage",
            "One tester's usage of one app (GET /v1/betaTesters/{id}/metrics/betaTesterUsages). Omit limit unless needed; Apple may reject it without grouping or filters (not verified live).",
            Read,
            json!({
                "tester_id": id("Beta tester ID."),
                "app_id": id("App ID (required by Apple)."),
                "period": period(),
                "limit": limit(),
                "cursor": cursor()
            }),
            &["tester_id", "app_id"],
        ),
        tool(
            "get_beta_public_link_metrics",
            "Get Public Link Metrics",
            "Views and acceptances of a group's public TestFlight link (publicLinkUsages metrics). Omit limit unless needed; Apple may reject it without grouping or filters (not verified live).",
            Read,
            json!({"beta_group_id": id("Beta group ID."), "limit": limit(), "cursor": cursor()}),
            &["beta_group_id"],
        ),
        tool(
            "get_beta_recruitment_criteria",
            "Get Beta Recruitment Criteria",
            "Device and OS criteria limiting who can join a group by public link (GET /v1/betaGroups/{id}/betaRecruitmentCriteria).",
            Read,
            json!({"beta_group_id": id("Beta group ID.")}),
            &["beta_group_id"],
        ),
        tool(
            "list_beta_recruitment_criterion_options",
            "List Recruitment Criterion Options",
            "Device families and OS versions Apple allows in recruitment criteria (GET /v1/betaRecruitmentCriterionOptions).",
            Read,
            json!({"limit": limit(), "cursor": cursor()}),
            &[],
        ),
        tool(
            "check_beta_recruitment_compatible_build",
            "Check Recruitment Compatible Build",
            "Whether a group has a build matching its recruitment criteria (betaRecruitmentCriterionCompatibleBuildCheck).",
            Read,
            json!({"beta_group_id": id("Beta group ID.")}),
            &["beta_group_id"],
        ),
    ]
}

/// Arguments added to the existing `create_beta_group`.
pub fn create_additions() -> [(&'static str, Value); 4] {
    [
        ("is_internal_group", flag("Create an internal group.")),
        (
            "has_access_to_all_builds",
            flag("Give the group every build automatically (internal groups)."),
        ),
        (
            "public_link_limit_enabled",
            flag("Whether the public link has a tester limit."),
        ),
        ("public_link_limit", link_limit()),
    ]
}

pub fn enhance(tools: &mut [Value]) {
    for tool in tools {
        match tool["name"].as_str() {
            Some("create_beta_group") => {
                tool["description"] = json!(
                    "Create a new TestFlight beta group for an app. Set is_internal_group for an internal group (App Store Connect users only, no public link)."
                );
                if let Some(properties) = tool["inputSchema"]["properties"].as_object_mut() {
                    for (key, value) in create_additions() {
                        properties.insert(key.into(), value);
                    }
                }
            }
            Some("remove_beta_tester") => {
                tool["description"] = json!(
                    "DELETE a beta tester entirely: removes them from EVERY group and build (DELETE /v1/betaTesters/{id}). To remove someone from one group only, use remove_testers_from_group."
                );
            }
            _ => {}
        }
    }
}
