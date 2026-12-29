//! Screenshot and preview sets owned by custom product page and experiment
//! treatment localizations. The files themselves use the existing
//! `upload_app_screenshot` and `upload_app_preview` tools.
use super::engine::{self, Op, descriptor};
use super::schema::{id, object, one_of, text};
use crate::{api_tools::resource_segment, client::ApiClient};
use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};

const LIST: &str = "list_merchandising_asset_sets";
const CREATE: &str = "create_merchandising_asset_set";
const OWNERS: [(&str, &str); 2] = [
    ("custom_product_page", "appCustomProductPageLocalization"),
    (
        "experiment_treatment",
        "appStoreVersionExperimentTreatmentLocalization",
    ),
];
const DEVICES: &[&str] = &[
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
const WATCHES: &[&str] = &[
    "WATCH_ULTRA",
    "WATCH_SERIES_10",
    "WATCH_SERIES_7",
    "WATCH_SERIES_4",
    "WATCH_SERIES_3",
];

/// Screenshot types that Apple accepts but does not document yet. They have no
/// confirmed preview or iMessage counterpart here.
const UNDOCUMENTED: &[&str] = &["APP_IPHONE_DUO"];

/// Preview types are bare device names; screenshot types add `APP_`, watches
/// and iMessage variants.
fn valid_type(kind: &str, value: &str) -> bool {
    if kind == "preview" {
        return DEVICES.contains(&value);
    }
    if let Some(device) = value.strip_prefix("IMESSAGE_APP_") {
        return device != "IPHONE_35"
            && (device.starts_with("IPHONE") || device.starts_with("IPAD"))
            && DEVICES.contains(&device);
    }
    UNDOCUMENTED.contains(&value)
        || value
            .strip_prefix("APP_")
            .is_some_and(|device| DEVICES.contains(&device) || WATCHES.contains(&device))
}
pub fn handles(name: &str) -> bool {
    [LIST, CREATE].contains(&name)
}
pub fn tools() -> Vec<Value> {
    let base = json!({
        "asset_kind":one_of(&["screenshot", "preview"], "Kind of set"),
        "owner_type":one_of(&[OWNERS[0].0, OWNERS[1].0], "What localization_id belongs to"),
        "localization_id":id("Custom product page or treatment localization ID")
    });
    let (mut read, mut create) = (base.clone(), base);
    if let Some(map) = read.as_object_mut() {
        map.extend(engine::paging());
    }
    create["display_type"] = text(
        "Apple type for the set. Screenshots use ScreenshotDisplayType, e.g. APP_IPHONE_67; previews use PreviewType, e.g. IPHONE_67",
    );
    let required = ["asset_kind", "owner_type", "localization_id"];
    vec![
        descriptor(
            LIST,
            "List screenshot or preview sets of a custom product page or experiment treatment localization, with their files.",
            object(read, &required),
            Op::List,
        ),
        descriptor(
            CREATE,
            "Create a screenshot or preview set for a custom product page or experiment treatment localization. List sets first to avoid duplicates, then use upload_app_screenshot or upload_app_preview.",
            object(
                create,
                &[required[0], required[1], required[2], "display_type"],
            ),
            Op::Create,
        ),
    ]
}
pub async fn call(client: &ApiClient, name: &str, args: &Value) -> Result<Value> {
    let Some((_, relation)) = OWNERS.iter().find(|owner| args["owner_type"] == owner.0) else {
        bail!("unknown owner_type");
    };
    let kind = args["asset_kind"].as_str().unwrap_or_default();
    let (sets, files, attribute) = if kind == "preview" {
        ("appPreviewSets", "appPreviews", "previewType")
    } else {
        (
            "appScreenshotSets",
            "appScreenshots",
            "screenshotDisplayType",
        )
    };
    if name == LIST {
        let owner = resource_segment(args["localization_id"].as_str().unwrap_or_default())?;
        let query = vec![
            ("include".into(), files.into()),
            (
                format!("fields[{files}]"),
                "fileName,fileSize,assetDeliveryState".into(),
            ),
            (format!("limit[{files}]"), "50".into()),
        ];
        return engine::page(
            client,
            &format!("/v1/{relation}s/{owner}/{sets}"),
            query,
            args,
        )
        .await;
    }
    let display = args["display_type"].as_str().unwrap_or_default();
    ensure!(
        valid_type(kind, display),
        "display_type is not a valid Apple {kind} type"
    );
    let owner = engine::reference(&format!("{relation}s"), &args["localization_id"]);
    let body = json!({"data":{
        "type":sets,
        "attributes":{attribute:display},
        "relationships":{*relation:{"data":owner}}
    }});
    engine::write(client, "POST", &format!("/v1/{sets}"), Some(body)).await
}

#[cfg(test)]
mod tests {
    use super::valid_type;

    #[test]
    fn iphone_duo_is_a_screenshot_type_only() {
        assert!(valid_type("screenshot", "APP_IPHONE_DUO"));
        assert!(valid_type("screenshot", "APP_IPHONE_67"));
        assert!(!valid_type("screenshot", "IPHONE_DUO"));
        assert!(!valid_type("preview", "APP_IPHONE_DUO"));
    }
}
