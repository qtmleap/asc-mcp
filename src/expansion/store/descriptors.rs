//! MCP descriptors of the new tools. Enums follow Apple OpenAPI 4.6.1.
use serde_json::{Map, Value, json};

/// App Info relationship arguments and their Apple relationship names.
pub const CATEGORIES: &[(&str, &str)] = &[
    ("primary_category_id", "primaryCategory"),
    ("primary_subcategory_one_id", "primarySubcategoryOne"),
    ("primary_subcategory_two_id", "primarySubcategoryTwo"),
    ("secondary_category_id", "secondaryCategory"),
    ("secondary_subcategory_one_id", "secondarySubcategoryOne"),
    ("secondary_subcategory_two_id", "secondarySubcategoryTwo"),
];

const PREVIEW_TYPES: &[&str] = &[
    "IPHONE_67",
    "IPHONE_61",
    "IPHONE_65",
    "IPHONE_58",
    "IPHONE_55",
    "IPHONE_47",
    "IPHONE_40",
    "IPHONE_35",
    "IPAD_PRO_3GEN_129",
    "IPAD_PRO_3GEN_11",
    "IPAD_PRO_129",
    "IPAD_105",
    "IPAD_97",
    "DESKTOP",
    "APPLE_TV",
    "APPLE_VISION_PRO",
];

const ITEM_INCLUDES: &[&str] = &[
    "appStoreVersion",
    "appCustomProductPageVersion",
    "appStoreVersionExperiment",
    "appStoreVersionExperimentV2",
    "appEvent",
    "appAssetLibraryImage",
    "appAssetLibraryVideo",
    "backgroundAssetVersion",
    "gameCenterAchievementVersion",
    "gameCenterActivityVersion",
    "gameCenterChallengeVersion",
    "gameCenterLeaderboardSetVersion",
    "gameCenterLeaderboardVersion",
    "inAppPurchaseVersion",
    "subscriptionVersion",
    "subscriptionGroupVersion",
    "retentionMessageVersion",
];

#[derive(Clone, Copy)]
enum Effect {
    Read,
    Create,
    Overwrite,
}

pub fn text(description: &str) -> Value {
    json!({"type": "string", "minLength": 1, "maxLength": 128, "description": description})
}

fn tool(
    name: &str,
    title: &str,
    description: &str,
    effect: Effect,
    required: &[&str],
    properties: Value,
) -> Value {
    let annotations = match effect {
        Effect::Read => (true, false, true),
        Effect::Create => (false, false, false),
        Effect::Overwrite => (false, true, true),
    };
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
            "readOnlyHint": annotations.0,
            "destructiveHint": annotations.1,
            "idempotentHint": annotations.2,
            "openWorldHint": true
        }
    })
}

fn app_info_properties() -> Value {
    let mut properties = Map::new();
    properties.insert(
        "app_info_id".into(),
        text("App Info ID from get_app_infos."),
    );
    for (argument, relationship) in CATEGORIES {
        properties.insert(
            (*argument).into(),
            text(&format!("appCategories ID for {relationship}.")),
        );
    }
    Value::Object(properties)
}

pub fn tools() -> Vec<Value> {
    use Effect::{Create, Overwrite, Read};
    vec![
        tool(
            "create_preview_set",
            "Create App Preview Set",
            "Create an app preview set for an App Store version localization. Pass the returned ID to upload_app_preview.",
            Create,
            &["localization_id", "preview_type"],
            json!({
                "localization_id": text("Version localization ID from list_version_localizations."),
                "preview_type": {"type": "string", "enum": PREVIEW_TYPES, "description": "Apple PreviewType."}
            }),
        ),
        tool(
            "reorder_screenshots",
            "Reorder Screenshots",
            "Set the display order of a screenshot set. screenshot_ids must list every screenshot currently in the set exactly once; this is checked before writing.",
            Overwrite,
            &["screenshot_set_id", "screenshot_ids"],
            json!({
                "screenshot_set_id": text("Screenshot set ID."),
                "screenshot_ids": {"type": "array", "minItems": 1, "maxItems": 200, "items": text("Screenshot ID."), "description": "All screenshot IDs in the new order."}
            }),
        ),
        tool(
            "delete_screenshot_set",
            "Delete Screenshot Set",
            "Permanently delete a screenshot set together with its screenshots.",
            Overwrite,
            &["screenshot_set_id"],
            json!({"screenshot_set_id": text("Screenshot set ID from list_screenshot_sets.")}),
        ),
        tool(
            "list_review_submission_items",
            "List Review Submission Items",
            "List the items of a review submission. Use include to see which resource each item carries.",
            Read,
            &["review_submission_id"],
            json!({
                "review_submission_id": text("Review submission ID."),
                "limit": {"type": "integer", "minimum": 1, "maximum": 200},
                "include": {"type": "array", "items": {"type": "string", "enum": ITEM_INCLUDES}},
                "cursor": {"type": "string", "maxLength": 4096, "description": "links.next URL of the previous page; it replaces limit and include."}
            }),
        ),
        tool(
            "update_review_submission_item",
            "Update Review Submission Item",
            "Mark a review submission item as resolved, or remove it from its submission (removed=true).",
            Overwrite,
            &["item_id"],
            json!({
                "item_id": {"type": "string", "minLength": 1, "maxLength": 256, "description": "Item ID from list_review_submission_items."},
                "resolved": {"type": "boolean"},
                "removed": {"type": "boolean"}
            }),
        ),
        tool(
            "update_app_info",
            "Update App Info Categories",
            "Set any of the primary and secondary categories and subcategories of an App Info. Provide at least one; omitted ones are unchanged.",
            Overwrite,
            &["app_info_id"],
            app_info_properties(),
        ),
        tool(
            "update_app",
            "Update App",
            "Update app attributes: content rights declaration, primary locale or bundle ID. Provide at least one. Changing bundle_id affects which builds can be uploaded to the app.",
            Overwrite,
            &["app_id"],
            json!({
                "app_id": text("App ID from list_apps."),
                "content_rights_declaration": {"type": "string", "enum": ["DOES_NOT_USE_THIRD_PARTY_CONTENT", "USES_THIRD_PARTY_CONTENT"]},
                "primary_locale": {"type": "string", "minLength": 1, "maxLength": 32, "description": "For example en-US or ja."},
                "bundle_id": {"type": "string", "minLength": 1, "maxLength": 256, "description": "Bundle identifier string."}
            }),
        ),
    ]
}
