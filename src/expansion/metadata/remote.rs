//! Bounded reads of localized store text.
use super::fields::Group;
use crate::{api_error::ApiError, api_tools::resource_segment, client::ApiClient};
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::collections::BTreeMap;

const MAX_PAGES: usize = 10;

pub type Texts = BTreeMap<&'static str, Option<String>>;
#[derive(Clone, Debug, PartialEq)]
pub struct Localization {
    pub id: String,
    pub locale: String,
    pub texts: Texts,
}
impl Localization {
    pub fn text(&self, field: &str) -> Option<&str> {
        self.texts.get(field)?.as_deref()
    }
}
pub type Localizations = BTreeMap<String, Localization>;
pub struct Resource {
    pub id: String,
    pub app_id: Option<String>,
    pub state: Option<String>,
    pub platform: Option<String>,
    pub version: Option<String>,
    pub localizations: Localizations,
}

/// Apple reports an unset field as null or an empty string; both mean "none".
pub fn texts(group: Group, attributes: &Value) -> Texts {
    group
        .fields()
        .map(|field| {
            let text = attributes[field.apple].as_str().filter(|s| !s.is_empty());
            (field.arg, text.map(str::to_owned))
        })
        .collect()
}
fn parse(group: Group, data: &Value) -> Result<Localization> {
    let text = |value: &Value| value.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    ensure!(data["type"] == group.kind(), "unexpected localization type");
    Ok(Localization {
        id: text(&data["id"]).context("localization has no ID")?,
        locale: text(&data["attributes"]["locale"]).context("localization has no locale")?,
        texts: texts(group, &data["attributes"]),
    })
}
fn sparse(group: Group) -> (String, String) {
    let fields: Vec<_> = group.fields().map(|field| field.apple).collect();
    (
        format!("fields[{}]", group.kind()),
        format!("locale,{}", fields.join(",")),
    )
}

pub async fn localizations(client: &ApiClient, group: Group, id: &str) -> Result<Localizations> {
    let path = format!(
        "/v1/{}/{}/{}",
        group.parent(),
        resource_segment(id)?,
        group.kind()
    );
    let mut found = Localizations::new();
    let mut next = None::<String>;
    for _ in 0..MAX_PAGES {
        let page = match &next {
            None => {
                let query = vec![sparse(group), ("limit".into(), "200".into())];
                client.request("GET", &path, query, None).await?
            }
            Some(url) => client.request("GET", url, Vec::new(), None).await?,
        };
        for data in page["data"]
            .as_array()
            .context("invalid localization list")?
        {
            let item = parse(group, data)?;
            if found.insert(item.locale.clone(), item).is_some() {
                bail!("App Store Connect returned a locale twice");
            }
        }
        let Some(url) = page["links"]["next"].as_str() else {
            return Ok(found);
        };
        ensure!(
            url::Url::parse(url).is_ok_and(|url| url.path() == path),
            "unexpected localization page link"
        );
        next = Some(url.to_owned());
    }
    bail!("too many localization pages")
}
/// One localization, or `None` when it no longer exists.
pub async fn localization(
    client: &ApiClient,
    group: Group,
    id: &str,
) -> Result<Option<Localization>> {
    let path = format!("/v1/{}/{}", group.kind(), resource_segment(id)?);
    match client
        .request("GET", &path, vec![sparse(group)], None)
        .await
    {
        Ok(value) => parse(group, &value["data"]).map(Some),
        Err(error)
            if error
                .downcast_ref::<ApiError>()
                .is_some_and(|api| api.status == 404) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}
/// The version or app info itself, plus all of its localizations.
pub async fn resource(client: &ApiClient, group: Group, id: &str) -> Result<Resource> {
    let path = format!("/v1/{}/{}", group.parent(), resource_segment(id)?);
    let wanted = match group {
        Group::AppInfo => "state,app",
        Group::Version => "platform,versionString,appVersionState,app",
    };
    let query = vec![
        ("include".into(), "app".into()),
        (format!("fields[{}]", group.parent()), wanted.into()),
        ("fields[apps]".into(), "bundleId".into()),
    ];
    let value = client.request("GET", &path, query, None).await?;
    let data = &value["data"];
    ensure!(
        data["type"] == group.parent() && data["id"] == id,
        "App Store Connect returned a different resource"
    );
    let text = |value: &Value| value.as_str().map(str::to_owned);
    let attributes = &data["attributes"];
    Ok(Resource {
        id: id.to_owned(),
        app_id: text(&data["relationships"]["app"]["data"]["id"]),
        state: text(match group {
            Group::AppInfo => &attributes["state"],
            Group::Version => &attributes["appVersionState"],
        }),
        platform: text(&attributes["platform"]),
        version: text(&attributes["versionString"]),
        localizations: localizations(client, group, id).await?,
    })
}
