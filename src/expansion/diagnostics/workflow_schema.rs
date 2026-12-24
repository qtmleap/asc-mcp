//! Typed schemas for Apple's nested `ciWorkflows` attributes.
use serde_json::{Map, Value, json};

fn object(properties: Value, required: &[&str]) -> Value {
    json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
}
fn list(items: Value) -> Value {
    json!({"type":"array","items":items})
}
fn string() -> Value {
    json!({"type":"string"})
}
fn boolean() -> Value {
    json!({"type":"boolean"})
}
fn choice(values: &[&str]) -> Value {
    json!({"type":"string","enum":values})
}

fn patterns() -> Value {
    object(
        json!({
            "isAllMatch": boolean(),
            "patterns": list(object(json!({"pattern":string(),"isPrefix":boolean()}), &[]))
        }),
        &[],
    )
}
fn files_rule() -> Value {
    object(
        json!({
            "mode": choice(&["START_IF_ANY_FILE_MATCHES","DO_NOT_START_IF_ALL_FILES_MATCH"]),
            "matchers": list(object(
                json!({"directory":string(),"fileExtension":string(),"fileName":string()}),
                &[],
            ))
        }),
        &[],
    )
}
fn action() -> Value {
    let destination = object(
        json!({
            "deviceTypeName": string(), "deviceTypeIdentifier": string(),
            "runtimeName": string(), "runtimeIdentifier": string(),
            "kind": choice(&["SIMULATOR","MAC"])
        }),
        &[],
    );
    object(
        json!({
            "name": string(),
            "actionType": choice(&["BUILD","ANALYZE","TEST","ARCHIVE"]),
            "destination": choice(&[
                "ANY_IOS_DEVICE","ANY_IOS_SIMULATOR","ANY_TVOS_DEVICE","ANY_TVOS_SIMULATOR",
                "ANY_WATCHOS_DEVICE","ANY_WATCHOS_SIMULATOR","ANY_MAC","ANY_MAC_CATALYST",
                "ANY_VISIONOS_DEVICE","ANY_VISIONOS_SIMULATOR"
            ]),
            "buildDistributionAudience": choice(&["INTERNAL_ONLY","APP_STORE_ELIGIBLE"]),
            "testConfiguration": object(json!({
                "kind": choice(&["USE_SCHEME_SETTINGS","SPECIFIC_TEST_PLANS"]),
                "testPlanName": string(),
                "testDestinations": list(destination)
            }), &[]),
            "scheme": string(),
            "platform": choice(&["MACOS","IOS","TVOS","WATCHOS","VISIONOS"]),
            "isRequiredToPass": boolean()
        }),
        &[],
    )
}

fn condition(name: &str) -> Value {
    let mut properties = Map::new();
    properties.insert("source".into(), patterns());
    if name.to_ascii_lowercase().contains("pullrequest") {
        properties.insert("destination".into(), patterns());
    }
    match name {
        "branchStartCondition" | "tagStartCondition" | "pullRequestStartCondition" => {
            properties.insert("filesAndFoldersRule".into(), files_rule());
            properties.insert("autoCancel".into(), boolean());
        }
        "scheduledStartCondition" => {
            let day = choice(&[
                "SUNDAY",
                "MONDAY",
                "TUESDAY",
                "WEDNESDAY",
                "THURSDAY",
                "FRIDAY",
                "SATURDAY",
            ]);
            properties.insert(
                "schedule".into(),
                object(
                    json!({
                        "frequency": choice(&["WEEKLY","DAILY","HOURLY"]),
                        "days": list(day),
                        "hour": {"type":"integer"}, "minute": {"type":"integer"},
                        "timezone": string()
                    }),
                    &[],
                ),
            );
        }
        _ => {}
    }
    object(Value::Object(properties), &[])
}

/// Schema for one Apple attribute. Updates may send null to clear a condition.
pub fn schema(attribute: &str, update: bool) -> Value {
    if attribute == "actions" {
        return list(action());
    }
    let mut schema = condition(attribute);
    if update {
        schema["type"] = json!(["object", "null"]);
        schema["description"] = json!("Apple condition object; null removes it.");
    }
    schema
}
