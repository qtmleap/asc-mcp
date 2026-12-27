//! Compare requested text with the store and prepare a plan. Sends only GETs.
use super::engine::{Op, descriptor};
use super::fields::{self, Group, TextField};
use super::remote::{self, Resource};
use super::schema::{flag, id, list, locale, object, one_of};
use super::snapshot;
use super::store::{self, Change, Step};
use crate::client::ApiClient;
use anyhow::{Result, ensure};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

pub const NAME: &str = "plan_metadata_update";
const COPY_DEFAULT: [&str; 5] = [
    "description",
    "keywords",
    "promotional_text",
    "support_url",
    "marketing_url",
];
/// Requested value per (group, locale, field).
type Wanted = BTreeMap<(Group, String), BTreeMap<&'static str, Option<String>>>;

pub fn tool() -> Value {
    let mut change = Map::new();
    change.insert("locale".into(), locale());
    for field in &fields::FIELDS {
        change.insert(field.arg.into(), field.schema());
    }
    let input = object(
        json!({
            "version_id":id("App Store version to change. Required for description, keywords, promotional_text, whats_new, support_url and marketing_url"),
            "app_info_id":id("App info to change. Required for name, subtitle and the privacy fields"),
            "changes":list(object(change.into(), &["locale"]), 1, 100, "New text per locale. Omitted fields stay as they are"),
            "copy_from_version_id":id("Earlier version of the same app whose text is copied into version_id. Values in changes win; empty source fields are never copied"),
            "copy_fields":list(one_of(&fields::names(Some(Group::Version)), "Field"), 1, 6, "Fields to copy (default: all version fields except whats_new)"),
            "copy_locales":list(locale(), 1, 100, "Locales to copy (default: all in the source)"),
            "create_missing_locales":flag("Create localizations that do not exist yet (default false)")
        }),
        &[],
    );
    descriptor(
        NAME,
        "Prepare a bulk store text update without writing anything. Returns old and new text per field and, if every text is valid, a plan_id for apply_metadata_plan. Length and URL problems in changes are reported before any request.",
        input,
        Op::Get,
    )
}

fn issue(group: Group, locale: &str, field: &str, mut detail: Value) -> Value {
    detail["target"] = json!(group.name());
    detail["locale"] = json!(locale);
    detail["field"] = json!(field);
    detail
}
fn violations(wanted: &Wanted) -> Vec<Value> {
    let mut found = Vec::new();
    for ((group, locale), texts) in wanted {
        for (arg, text) in texts {
            let Some(field) = fields::find(arg) else {
                continue;
            };
            for detail in field.violations(text.as_deref()) {
                found.push(issue(*group, locale, arg, detail));
            }
        }
    }
    found
}
fn invalid(violations: Vec<Value>) -> Value {
    json!({"status":"invalid","violations":violations,"note":"Nothing was written and no plan was stored."})
}
fn requested(args: &Value) -> Result<Wanted> {
    let mut wanted = Wanted::new();
    let mut seen = std::collections::BTreeSet::new();
    for change in args["changes"].as_array().into_iter().flatten() {
        let locale = change["locale"].as_str().unwrap_or_default();
        ensure!(seen.insert(locale), "changes lists {locale} twice");
        let mut any = false;
        for field in &fields::FIELDS {
            let Some(value) = change.get(field.arg) else {
                continue;
            };
            any = true;
            ensure!(
                args[field.group.argument()].is_string(),
                "{} is required to change {}",
                field.group.argument(),
                field.arg
            );
            wanted
                .entry((field.group, locale.to_owned()))
                .or_default()
                .insert(field.arg, value.as_str().map(str::to_owned));
        }
        ensure!(any, "changes for {locale} has no fields");
    }
    Ok(wanted)
}
fn add_copies(args: &Value, source: &Resource, wanted: &mut Wanted, notes: &mut Vec<Value>) {
    let pick = |key: &str| -> Option<Vec<&str>> {
        Some(
            args[key]
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .collect(),
        )
    };
    let copied = pick("copy_fields").unwrap_or_else(|| COPY_DEFAULT.to_vec());
    let locales = pick("copy_locales");
    for locale in locales.iter().flatten() {
        if !source.localizations.contains_key(*locale) {
            notes.push(json!({"code":"copy_locale_not_in_source","locale":locale}));
        }
    }
    for (locale, item) in &source.localizations {
        if locales
            .as_ref()
            .is_some_and(|locales| !locales.contains(&locale.as_str()))
        {
            continue;
        }
        for field in Group::Version.fields() {
            if let Some(text) = item.text(field.arg).filter(|_| copied.contains(&field.arg)) {
                wanted
                    .entry((Group::Version, locale.clone()))
                    .or_default()
                    .entry(field.arg)
                    .or_insert_with(|| Some(text.to_owned()));
            }
        }
    }
}
/// `state` values in which Apple lets the general text be edited.
fn editable(state: &str) -> bool {
    [
        "PREPARE_FOR_SUBMISSION",
        "DEVELOPER_REJECTED",
        "REJECTED",
        "METADATA_REJECTED",
        "INVALID_BINARY",
    ]
    .contains(&state)
}
fn show(step: &Step) -> Value {
    let changes: Vec<_> = step
        .changes
        .iter()
        .map(|change| {
            json!({
                "field":change.field.arg,
                "old":change.old,
                "new":change.new,
                "old_length":fields::length(change.old.as_deref()),
                "new_length":fields::length(change.new.as_deref()),
                "limit":change.field.max
            })
        })
        .collect();
    json!({
        "target":step.group.name(),
        "locale":step.locale,
        "action":if step.localization_id.is_some() {"update"} else {"create"},
        "localization_id":step.localization_id,
        "fields":changes
    })
}

pub async fn call(client: &ApiClient, args: &Value) -> Result<Value> {
    let copy_from = args["copy_from_version_id"].as_str();
    ensure!(
        args["changes"].is_array() || copy_from.is_some(),
        "provide changes, copy_from_version_id or both"
    );
    ensure!(
        copy_from.is_some()
            || (args.get("copy_fields").is_none() && args.get("copy_locales").is_none()),
        "copy_fields and copy_locales need copy_from_version_id"
    );
    ensure!(
        copy_from.is_none() || args["version_id"].is_string(),
        "version_id is required to copy from another version"
    );
    ensure!(
        copy_from.is_none() || args["copy_from_version_id"] != args["version_id"],
        "copy_from_version_id must be a different version"
    );
    let mut wanted = requested(args)?;
    let found = violations(&wanted);
    if !found.is_empty() {
        return Ok(invalid(found));
    }

    let mut resources = BTreeMap::new();
    for group in Group::ALL {
        if let Some(id) = args[group.argument()].as_str() {
            resources.insert(group, remote::resource(client, group, id).await?);
        }
    }
    let mut warnings = Vec::new();
    let mut source = None;
    if let Some(id) = copy_from {
        let resource = remote::resource(client, Group::Version, id).await?;
        add_copies(args, &resource, &mut wanted, &mut warnings);
        source = Some(resource);
    }
    let involved: Vec<_> = resources.values().chain(&source).collect();
    ensure!(
        involved.len() < 2
            || involved
                .iter()
                .all(|item| item.app_id.is_some() && item.app_id == involved[0].app_id),
        "version_id, app_info_id and copy_from_version_id must belong to the same app"
    );
    if let (Some(source), Some(target)) = (&source, resources.get(&Group::Version))
        && source.platform != target.platform
    {
        warnings.push(json!({"code":"copy_from_other_platform","source_platform":source.platform,"target_platform":target.platform}));
    }

    let create = args["create_missing_locales"] == true;
    let mut found = violations(&wanted);
    let (mut steps, mut skipped, mut unchanged) = (Vec::new(), Vec::new(), 0);
    for ((group, locale), texts) in &wanted {
        let Some(resource) = resources.get(group) else {
            continue;
        };
        let current = resource.localizations.get(locale);
        if current.is_none() && !create {
            skipped.push(json!({"target":group.name(),"locale":locale,"reason":"locale does not exist; set create_missing_locales to create it"}));
            continue;
        }
        let mut changes = Vec::new();
        for (arg, new) in texts {
            let Some(field): Option<&'static TextField> = fields::find(arg) else {
                continue;
            };
            let old = current.and_then(|item| item.text(arg));
            if old == new.as_deref() {
                unchanged += 1;
                continue;
            }
            if let Some(warning) = field.warning(new.as_deref()) {
                warnings.push(issue(*group, locale, arg, warning));
            }
            changes.push(Change {
                field,
                old: old.map(str::to_owned),
                new: new.clone(),
            });
        }
        if current.is_none()
            && *group == Group::AppInfo
            && !changes.iter().any(|change| change.field.arg == "name")
        {
            let detail = json!({"code":"required_to_create"});
            found.push(issue(*group, locale, "name", detail));
        }
        if !changes.is_empty() {
            steps.push(Step {
                group: *group,
                parent_id: resource.id.clone(),
                locale: locale.clone(),
                localization_id: current.map(|item| item.id.clone()),
                changes,
            });
        }
    }
    if !found.is_empty() {
        return Ok(invalid(found));
    }
    for (group, resource) in &resources {
        if let Some(state) = resource.state.as_deref().filter(|state| !editable(state)) {
            warnings
                .push(json!({"code":"state_may_block_edits","target":group.name(),"state":state}));
        }
    }
    let headers: Vec<_> = resources
        .iter()
        .map(|(group, resource)| snapshot::header(*group, resource))
        .collect();
    let mut value = json!({
        "status":if steps.is_empty() {"no_changes"} else {"planned"},
        "resources":headers,
        "changes":steps.iter().map(show).collect::<Vec<_>>(),
        "unchanged_fields":unchanged,
        "skipped":skipped,
        "warnings":warnings
    });
    if !steps.is_empty() {
        value["plan_id"] = json!(store::put(steps));
        value["expires_in_seconds"] = json!(store::TTL.as_secs());
    }
    Ok(value)
}
