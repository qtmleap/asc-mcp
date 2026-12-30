//! The YAML shape of the file. serde_yaml replays an anchored node for every
//! alias, so a small file can describe a huge one. Limits are therefore applied
//! while reading, and text is never copied unless it is a valid bundle ID.
use super::{ANY, APP_STORE, CONFIG_PATH, MAX_APP_ENTRIES, MAX_STATUSES, TESTFLIGHT, is_bundle_id};
use anyhow::{Result, anyhow, bail};
use serde::{
    Deserialize, Deserializer,
    de::{self, DeserializeSeed},
};
use std::{fmt, iter};

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct File {
    pub(super) notifications: Option<Domains>,
    pub(super) apps: Option<Apps>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Domains {
    pub(super) testflight: Option<Domain>,
    pub(super) app_store: Option<Domain>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Domain {
    pub(super) statuses: Option<Statuses>,
}

/// At most `MAX_STATUSES` entries; `None` is a name that no domain knows.
pub(super) struct Statuses(pub(super) Vec<Option<&'static str>>);

/// At most `MAX_APP_ENTRIES` entries in file order; `None` is an invalid bundle
/// ID. A map would silently keep only the last duplicate.
#[derive(Default)]
pub(super) struct Apps(pub(super) Vec<(Option<String>, Option<Domains>)>);

/// `None` for an empty or comments-only file.
pub(super) fn parse(bytes: &[u8]) -> Result<Option<File>> {
    // The parser itself copies a `%TAG` prefix into every node that uses it.
    // It would also decode UTF-16, which would hide the directive from this check.
    let text = std::str::from_utf8(bytes)
        .ok()
        .filter(|text| !has_tag_directive(text));
    let Some(text) = text else {
        bail!("{CONFIG_PATH} file must be UTF-8 text without %TAG directives");
    };
    // serde_yaml messages can quote values, so only the position is reported.
    serde_yaml::from_str(text).map_err(|error| {
        let position = error
            .location()
            .map(|at| format!(" at line {} column {}", at.line(), at.column()))
            .unwrap_or_default();
        anyhow!(
            "invalid {CONFIG_PATH} file{position}: expected one YAML document with only notifications.{{testflight,app_store}}.statuses and apps.<bundle_id>.{{testflight,app_store}}.statuses lists, each key once, '*' in quotes, at most {MAX_APP_ENTRIES} apps and at most {MAX_STATUSES} entries per list"
        )
    })
}

/// Directives start in the first column, after any YAML 1.1 line break.
fn has_tag_directive(text: &str) -> bool {
    text.trim_start_matches('\u{feff}')
        .split(['\n', '\r', '\u{85}', '\u{2028}', '\u{2029}'])
        .any(|line| line.starts_with("%TAG"))
}

fn known_status(name: &str) -> Option<&'static str> {
    iter::once(ANY)
        .chain(TESTFLIGHT)
        .chain(APP_STORE)
        .find(|known| *known == name)
}

fn valid_bundle_id(id: &str) -> Option<String> {
    is_bundle_id(id).then(|| id.to_owned())
}

/// Converts a scalar in place, so rejected text is never copied.
struct Scalar<T>(fn(&str) -> T);

impl<'de, T> DeserializeSeed<'de> for Scalar<T> {
    type Value = T;
    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<T, D::Error> {
        deserializer.deserialize_str(self)
    }
}

impl<'de, T> de::Visitor<'de> for Scalar<T> {
    type Value = T;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a string")
    }
    fn visit_str<E: de::Error>(self, text: &str) -> Result<T, E> {
        Ok((self.0)(text))
    }
}

impl<'de> Deserialize<'de> for Statuses {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Entries;
        impl<'de> de::Visitor<'de> for Entries {
            type Value = Statuses;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a list of statuses")
            }
            fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Statuses, A::Error> {
                let mut entries = Vec::new();
                while let Some(status) = seq.next_element_seed(Scalar(known_status))? {
                    if entries.len() == MAX_STATUSES {
                        return Err(de::Error::custom("too many statuses"));
                    }
                    entries.push(status);
                }
                Ok(Statuses(entries))
            }
        }
        deserializer.deserialize_seq(Entries)
    }
}

impl<'de> Deserialize<'de> for Apps {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Entries;
        impl<'de> de::Visitor<'de> for Entries {
            type Value = Apps;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a map of bundle IDs")
            }
            fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Apps, A::Error> {
                let mut entries = Vec::new();
                while let Some(bundle_id) = map.next_key_seed(Scalar(valid_bundle_id))? {
                    if entries.len() == MAX_APP_ENTRIES {
                        return Err(de::Error::custom("too many apps"));
                    }
                    entries.push((bundle_id, map.next_value()?));
                }
                Ok(Apps(entries))
            }
        }
        deserializer.deserialize_map(Entries)
    }
}

#[cfg(test)]
#[path = "raw_tests.rs"]
mod tests;
