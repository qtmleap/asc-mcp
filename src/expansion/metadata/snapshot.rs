//! Read localized text for every locale in one call.
use super::engine::{Op, descriptor};
use super::fields::{self, Group, TextField};
use super::remote::{self, Localization, Resource};
use super::schema::{flag, id, list, locale, object, one_of};
use crate::client::ApiClient;
use anyhow::{Result, ensure};
use serde_json::{Map, Value, json};

pub const NAME: &str = "get_metadata_snapshot";

pub fn tool() -> Value {
    let input = object(
        json!({
            "version_id":id("App Store version ID: description, keywords, promotional text, what's new, support and marketing URLs"),
            "app_info_id":id("App info ID from get_app_infos: name, subtitle and privacy fields"),
            "locales":list(locale(), 1, 100, "Only these locales"),
            "fields":list(one_of(&fields::names(None), "Field"), 1, 11, "Only these fields"),
            "include_text":flag("false returns lengths without the text (default true)")
        }),
        &[],
    );
    descriptor(
        NAME,
        "Read store text for all locales of an App Store version, an app info, or both, with lengths, limits and which locales lack each field. Use it before plan_metadata_update.",
        input,
        Op::Get,
    )
}

fn strings<'a>(args: &'a Value, key: &str) -> Option<Vec<&'a str>> {
    Some(
        args[key]
            .as_array()?
            .iter()
            .filter_map(Value::as_str)
            .collect(),
    )
}
fn shown(localization: &Localization, fields: &[&TextField], with_text: bool) -> Value {
    let mut map = Map::new();
    for field in fields {
        let text = localization.text(field.arg);
        let mut entry = json!({"length":fields::length(text)});
        if let Some(max) = field.max {
            entry["limit"] = json!(max);
        }
        if with_text {
            entry["text"] = json!(text);
        }
        map.insert(field.arg.into(), entry);
    }
    json!({"locale":localization.locale,"localization_id":localization.id,"fields":map})
}
pub fn header(group: Group, resource: &Resource) -> Value {
    json!({
        "target":group.name(),
        "id":resource.id,
        "app_id":resource.app_id,
        "state":resource.state,
        "platform":resource.platform,
        "version_string":resource.version
    })
}

pub async fn call(client: &ApiClient, args: &Value) -> Result<Value> {
    ensure!(
        args["version_id"].is_string() || args["app_info_id"].is_string(),
        "provide version_id, app_info_id or both"
    );
    let locales = strings(args, "locales");
    let wanted = strings(args, "fields");
    let with_text = args["include_text"].as_bool().unwrap_or(true);
    let mut resources = Vec::new();
    for group in Group::ALL {
        let Some(id) = args[group.argument()].as_str() else {
            continue;
        };
        let resource = remote::resource(client, group, id).await?;
        let fields: Vec<_> = group
            .fields()
            .filter(|field| {
                wanted
                    .as_ref()
                    .is_none_or(|wanted| wanted.contains(&field.arg))
            })
            .collect();
        let chosen: Vec<_> = resource
            .localizations
            .values()
            .filter(|item| {
                locales
                    .as_ref()
                    .is_none_or(|locales| locales.contains(&item.locale.as_str()))
            })
            .collect();
        let mut missing = Map::new();
        for field in &fields {
            let lacking: Vec<_> = chosen
                .iter()
                .filter(|item| item.text(field.arg).is_none())
                .map(|item| item.locale.as_str())
                .collect();
            if !lacking.is_empty() {
                missing.insert(field.arg.into(), json!(lacking));
            }
        }
        let absent: Vec<_> = locales
            .iter()
            .flatten()
            .filter(|locale| !resource.localizations.contains_key(**locale))
            .collect();
        let mut value = header(group, &resource);
        value["localizations"] = chosen
            .iter()
            .map(|item| shown(item, &fields, with_text))
            .collect();
        value["missing_text"] = missing.into();
        value["locales_not_found"] = json!(absent);
        resources.push(value);
    }
    Ok(json!({"resources":resources}))
}
