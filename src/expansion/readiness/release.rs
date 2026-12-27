//! Version state, build and export compliance.
use super::{
    fetch::{self, Fetch},
    report::Check,
};
use crate::client::ApiClient;
use serde_json::{Value, json};

const BUILD_FIX: &[&str] = &["list_builds", "set_app_store_version_build"];
const COMPLIANCE_FIX: &[&str] = &[
    "update_build",
    "create_encryption_declaration",
    "assign_build_to_encryption_declaration",
];

pub fn state_of(version: &Value) -> Option<&str> {
    let attributes = &version["attributes"];
    attributes["appVersionState"]
        .as_str()
        .or_else(|| attributes["appStoreState"].as_str())
}

pub fn version_state(version: &Value, owner_confirmed: bool) -> Check {
    let mut check = Check::new("version_state", &["create_app_store_version"]);
    if !owner_confirmed {
        check.unknown("could not confirm that the version belongs to app_id");
    }
    match state_of(version) {
        Some(
            "PREPARE_FOR_SUBMISSION"
            | "DEVELOPER_REJECTED"
            | "REJECTED"
            | "METADATA_REJECTED"
            | "INVALID_BINARY"
            | "READY_FOR_REVIEW",
        ) => {}
        Some(state) => check.fail(format!("version state {state} cannot be submitted")),
        None => check.unknown("version state is not readable"),
    }
    check
}

pub fn copyright(version: &Value) -> Check {
    let mut check = Check::new("copyright", &["update_app_store_version"]);
    if !version["attributes"].is_object() {
        check.unknown("version attributes are not readable");
    } else if !fetch::filled(version, "copyright") {
        check.fail("copyright is empty");
    }
    check
}

/// Returns the build check, the export compliance check and the build identity.
pub async fn build(client: &ApiClient, document: &Value) -> (Check, Check, Value) {
    let mut selected = Check::new("build", BUILD_FIX);
    let mut compliance = Check::new("export_compliance", COMPLIANCE_FIX);
    let build = match fetch::included(document, "build") {
        Ok(Some(build)) => build,
        Ok(None) => {
            selected.fail("no build is selected for this version");
            compliance.unknown("no build is selected");
            return (selected, compliance, Value::Null);
        }
        Err(reason) => {
            selected.unknown(reason.clone());
            compliance.unknown(reason);
            return (selected, compliance, Value::Null);
        }
    };
    let attributes = &build["attributes"];
    match attributes["processingState"].as_str() {
        Some("VALID") => {}
        Some(state) => selected.fail(format!("build processing state is {state}, not VALID")),
        None => selected.unknown("build processing state is not readable"),
    }
    match attributes["expired"].as_bool() {
        Some(false) => {}
        Some(true) => selected.fail("build has expired"),
        None => selected.unknown("build expiry is not readable"),
    }
    match attributes.get("usesNonExemptEncryption") {
        Some(Value::Bool(false)) => {}
        Some(Value::Bool(true)) => declaration(client, build, &mut compliance).await,
        Some(Value::Null) => compliance.fail("export compliance is not answered for the build"),
        _ => compliance.unknown("usesNonExemptEncryption is not readable"),
    }
    let identity = json!({"id": build["id"], "number": attributes["version"]});
    (selected, compliance, identity)
}

async fn declaration(client: &ApiClient, build: &Value, check: &mut Check) {
    let path = match fetch::child("/v1/builds", &build["id"], "/appEncryptionDeclaration") {
        Ok(path) => path,
        Err(reason) => return check.unknown(reason),
    };
    match fetch::get(client, &path, &[]).await {
        Fetch::Missing => {
            check.fail("build uses non-exempt encryption but has no encryption declaration")
        }
        Fetch::Unreadable(reason) => check.unknown(reason),
        Fetch::Found(value) => {
            match value["data"]["attributes"]["appEncryptionDeclarationState"].as_str() {
                Some("APPROVED") => {}
                Some(state) => check.fail(format!("encryption declaration is {state}")),
                None => check.unknown("encryption declaration state is not readable"),
            }
        }
    }
}
