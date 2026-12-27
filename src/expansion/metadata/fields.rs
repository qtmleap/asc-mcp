//! Localized store text fields and their limits. Apple's OpenAPI has no length
//! limits; these come from App Store Connect Help (reference pages "App
//! information" and "Platform version information").
use super::schema;
use serde_json::{Value, json};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Group {
    AppInfo,
    Version,
}
impl Group {
    pub const ALL: [Self; 2] = [Self::AppInfo, Self::Version];
    /// Name used in tool output.
    pub fn name(self) -> &'static str {
        match self {
            Self::AppInfo => "app_info",
            Self::Version => "version",
        }
    }
    pub fn argument(self) -> &'static str {
        match self {
            Self::AppInfo => "app_info_id",
            Self::Version => "version_id",
        }
    }
    pub fn parent(self) -> &'static str {
        match self {
            Self::AppInfo => "appInfos",
            Self::Version => "appStoreVersions",
        }
    }
    pub fn parent_relation(self) -> &'static str {
        match self {
            Self::AppInfo => "appInfo",
            Self::Version => "appStoreVersion",
        }
    }
    pub fn kind(self) -> &'static str {
        match self {
            Self::AppInfo => "appInfoLocalizations",
            Self::Version => "appStoreVersionLocalizations",
        }
    }
    pub fn fields(self) -> impl Iterator<Item = &'static TextField> {
        FIELDS.iter().filter(move |field| field.group == self)
    }
}
pub struct TextField {
    pub arg: &'static str,
    pub apple: &'static str,
    pub group: Group,
    pub max: Option<usize>,
    pub url: bool,
}
const fn field(
    group: Group,
    arg: &'static str,
    apple: &'static str,
    max: Option<usize>,
    url: bool,
) -> TextField {
    TextField {
        arg,
        apple,
        group,
        max,
        url,
    }
}
pub static FIELDS: [TextField; 11] = [
    field(Group::AppInfo, "name", "name", Some(30), false),
    field(Group::AppInfo, "subtitle", "subtitle", Some(30), false),
    field(
        Group::AppInfo,
        "privacy_policy_url",
        "privacyPolicyUrl",
        None,
        true,
    ),
    field(
        Group::AppInfo,
        "privacy_choices_url",
        "privacyChoicesUrl",
        None,
        true,
    ),
    field(
        Group::AppInfo,
        "privacy_policy_text",
        "privacyPolicyText",
        None,
        false,
    ),
    field(
        Group::Version,
        "description",
        "description",
        Some(4000),
        false,
    ),
    field(Group::Version, "keywords", "keywords", Some(100), false),
    field(
        Group::Version,
        "promotional_text",
        "promotionalText",
        Some(170),
        false,
    ),
    field(Group::Version, "whats_new", "whatsNew", Some(4000), false),
    field(Group::Version, "support_url", "supportUrl", None, true),
    field(Group::Version, "marketing_url", "marketingUrl", None, true),
];

pub fn find(arg: &str) -> Option<&'static TextField> {
    FIELDS.iter().find(|field| field.arg == arg)
}
pub fn names(group: Option<Group>) -> Vec<&'static str> {
    FIELDS
        .iter()
        .filter(|field| group.is_none_or(|group| field.group == group))
        .map(|field| field.arg)
        .collect()
}
pub fn length(text: Option<&str>) -> usize {
    text.map_or(0, |text| text.chars().count())
}
impl TextField {
    /// Argument schema. Limits are only described here, because the plan tool
    /// reports every violation together instead of stopping at the first.
    pub fn schema(&self) -> Value {
        let limit = self
            .max
            .map(|max| format!("At most {max} characters. "))
            .unwrap_or_default();
        let clear = if self.arg == "name" {
            "Cannot be cleared"
        } else {
            "null clears it"
        };
        schema::nullable(json!({"type":"string","description":format!("{limit}{clear}")}))
    }
    pub fn violations(&self, value: Option<&str>) -> Vec<Value> {
        let mut found = Vec::new();
        let Some(text) = value else {
            if self.arg == "name" {
                found.push(json!({"code":"cannot_clear"}));
            }
            return found;
        };
        let length = length(Some(text));
        if length == 0 {
            found.push(json!({"code":"empty","hint":"use null to clear a field"}));
        } else if self.arg == "name" && length < 2 {
            found.push(json!({"code":"too_short","length":length,"minimum":2}));
        }
        if let Some(max) = self.max.filter(|max| length > *max) {
            found.push(
                json!({"code":"too_long","length":length,"limit":max,"over_by":length - max}),
            );
        }
        if self.url
            && length > 0
            && !url::Url::parse(text).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
        {
            found.push(json!({"code":"invalid_url","hint":"use a complete http or https URL"}));
        }
        found
    }
    /// Apple Help states the keyword limit as 100 bytes. Text within 100
    /// characters but over 100 bytes is left for Apple to accept or refuse.
    pub fn warning(&self, value: Option<&str>) -> Option<Value> {
        let bytes = value.map_or(0, str::len);
        (self.arg == "keywords" && bytes > 100 && length(value) <= 100).then(|| {
            json!({"code":"keywords_over_100_bytes","bytes":bytes,"hint":"Apple Help states a limit of 100 bytes; Apple may refuse this text"})
        })
    }
}
