//! Search keyword links on App Store version and custom product page
//! localizations. An `appKeywords` resource is an ID without attributes.
use super::engine::{self, Op, descriptor};
use super::schema::{id, list, locale, object, one_of, text_max};
use crate::{api_tools::resource_segment, client::ApiClient};
use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};

const LIST: &str = "list_search_keywords";
const ADD: &str = "add_search_keywords";
const REMOVE: &str = "remove_search_keywords";
const APP: &str = "app";
const OWNERS: [(&str, &str); 3] = [
    (APP, "apps"),
    ("version_localization", "appStoreVersionLocalizations"),
    (
        "custom_product_page_localization",
        "appCustomProductPageLocalizations",
    ),
];

pub fn handles(name: &str) -> bool {
    [LIST, ADD, REMOVE].contains(&name)
}
pub fn tools() -> Vec<Value> {
    let owners = |skip: usize| {
        let names: Vec<_> = OWNERS.iter().skip(skip).map(|owner| owner.0).collect();
        one_of(&names, "What owner_id identifies")
    };
    let mut read = json!({
        "owner_type":owners(0),
        "owner_id":id("App or localization ID"),
        "platform":one_of(&["IOS", "MAC_OS", "TV_OS", "VISION_OS"], "Only keywords for this platform"),
        "locale":locale()
    });
    if let Some(map) = read.as_object_mut() {
        map.extend(engine::paging());
    }
    let change = json!({
        "owner_type":owners(1),
        "owner_id":id("Localization ID"),
        "keyword_ids":list(text_max(256, "appKeywords ID"), 1, 100, "Keyword IDs from list_search_keywords with owner_type app")
    });
    let required = ["owner_type", "owner_id", "keyword_ids"];
    vec![
        descriptor(
            LIST,
            "List the search keywords of an app, or those assigned to one localization. The app list holds the keywords that can be assigned.",
            object(read, &["owner_type", "owner_id"]),
            Op::List,
        ),
        descriptor(
            ADD,
            "Assign existing search keywords to a localization. This is separate from the comma-separated keywords text field.",
            object(change.clone(), &required),
            Op::Create,
        ),
        descriptor(
            REMOVE,
            "Unassign search keywords from a localization.",
            object(change, &required),
            Op::Delete,
        ),
    ]
}
pub async fn call(client: &ApiClient, name: &str, args: &Value) -> Result<Value> {
    let Some((owner, resource)) = OWNERS.iter().find(|owner| args["owner_type"] == owner.0) else {
        bail!("unknown owner_type");
    };
    let owner_id = resource_segment(args["owner_id"].as_str().unwrap_or_default())?;
    if name == LIST {
        let query = ["platform", "locale"]
            .iter()
            .filter_map(|key| Some((format!("filter[{key}]"), args[*key].as_str()?.to_owned())))
            .collect();
        return engine::page(
            client,
            &format!("/v1/{resource}/{owner_id}/searchKeywords"),
            query,
            args,
        )
        .await;
    }
    ensure!(*owner != APP, "keywords are assigned to a localization");
    let keywords = args["keyword_ids"].as_array().into_iter().flatten();
    let data: Vec<_> = keywords
        .map(|id| engine::reference("appKeywords", id))
        .collect();
    engine::write(
        client,
        if name == ADD { "POST" } else { "DELETE" },
        &format!("/v1/{resource}/{owner_id}/relationships/searchKeywords"),
        Some(json!({"data":data})),
    )
    .await
}
