//! In-memory JSON:API resources and two-way relationships for the fake.
use crate::schema;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

pub type Key = (String, String);

pub fn key(kind: &str, id: &str) -> Key {
    (kind.into(), id.into())
}

/// Both names of each relationship, so either side can be read or written.
const INVERSES: &[(&str, &str, &str, &str)] = &[
    ("appStoreVersions", "app", "apps", "appStoreVersions"),
    ("appStoreVersions", "build", "builds", "appStoreVersion"),
    (
        "appStoreVersionLocalizations",
        "appStoreVersion",
        "appStoreVersions",
        "appStoreVersionLocalizations",
    ),
    (
        "appPreviewSets",
        "appStoreVersionLocalization",
        "appStoreVersionLocalizations",
        "appPreviewSets",
    ),
    (
        "appPreviews",
        "appPreviewSet",
        "appPreviewSets",
        "appPreviews",
    ),
    ("reviewSubmissions", "app", "apps", "reviewSubmissions"),
    (
        "reviewSubmissionItems",
        "reviewSubmission",
        "reviewSubmissions",
        "items",
    ),
    ("builds", "app", "apps", "builds"),
    ("builds", "betaGroups", "betaGroups", "builds"),
    ("builds", "individualTesters", "betaTesters", "builds"),
    ("buildBetaDetails", "build", "builds", "buildBetaDetail"),
    (
        "betaBuildLocalizations",
        "build",
        "builds",
        "betaBuildLocalizations",
    ),
    (
        "betaAppReviewSubmissions",
        "build",
        "builds",
        "betaAppReviewSubmission",
    ),
    ("betaAppReviewDetails", "app", "apps", "betaAppReviewDetail"),
    ("betaGroups", "app", "apps", "betaGroups"),
    ("betaGroups", "betaTesters", "betaTesters", "betaGroups"),
    ("betaTesters", "apps", "apps", "betaTesters"),
    ("buildUploads", "app", "apps", "buildUploads"),
    (
        "buildUploadFiles",
        "buildUpload",
        "buildUploads",
        "buildUploadFiles",
    ),
];

fn inverse(kind: &str, rel: &str) -> Option<&'static str> {
    INVERSES.iter().find_map(|(a, ar, b, br)| {
        if (*a, *ar) == (kind, rel) {
            Some(*br)
        } else if (*b, *br) == (kind, rel) {
            Some(*ar)
        } else {
            None
        }
    })
}

#[derive(Default)]
pub struct State {
    resources: BTreeMap<Key, Value>,
    links: BTreeMap<(Key, String), Vec<Key>>,
    created: u128,
}

impl State {
    pub fn next_id(&mut self) -> String {
        self.created += 1;
        uuid::Uuid::from_u128(0xA5C0_0000_0000_4000_8000_0000_0000_0000 + self.created).to_string()
    }
    /// Panics when a fixture is not shaped like Apple's own resource.
    pub fn put(&mut self, at: &Key, attributes: Value) {
        schema::check_resource(&at.0, &attributes).expect("fixture matches Apple's schema");
        self.resources.insert(at.clone(), attributes);
    }
    pub fn merge(&mut self, at: &Key, attributes: &Value) {
        let mut current = self.resources[at].clone();
        for (name, value) in attributes.as_object().into_iter().flatten() {
            current[name] = value.clone();
        }
        self.put(at, current);
    }
    pub fn exists(&self, at: &Key) -> bool {
        self.resources.contains_key(at)
    }
    pub fn attr(&self, at: &Key, name: &str) -> Value {
        self.resources[at][name].clone()
    }
    pub fn all(&self, kind: &str) -> Vec<Key> {
        self.resources
            .keys()
            .filter(|k| k.0 == kind)
            .cloned()
            .collect()
    }
    pub fn delete(&mut self, at: &Key) {
        self.resources.remove(at);
        self.links.retain(|(owner, _), _| owner != at);
        for targets in self.links.values_mut() {
            targets.retain(|t| t != at);
        }
    }
    pub fn linked(&self, at: &Key, rel: &str) -> Vec<Key> {
        self.links
            .get(&(at.clone(), rel.into()))
            .cloned()
            .unwrap_or_default()
    }
    fn add_one_way(&mut self, from: &Key, rel: &str, to: &Key) {
        let many = schema::to_many(&from.0, rel).unwrap_or(true);
        let targets = self.links.entry((from.clone(), rel.into())).or_default();
        if !many {
            targets.clear();
        }
        if !targets.contains(to) {
            targets.push(to.clone());
        }
    }
    pub fn link(&mut self, from: &Key, rel: &str, to: &Key) {
        if schema::to_many(&from.0, rel) == Some(false) {
            for old in self.linked(from, rel) {
                self.unlink(from, rel, &old);
            }
        }
        self.add_one_way(from, rel, to);
        if let Some(back) = inverse(&from.0, rel) {
            self.add_one_way(to, back, from);
        }
    }
    pub fn unlink(&mut self, from: &Key, rel: &str, to: &Key) {
        let mut drop = |at: &Key, rel: &str, gone: &Key| {
            if let Some(targets) = self.links.get_mut(&(at.clone(), rel.into())) {
                targets.retain(|t| t != gone);
            }
        };
        drop(from, rel, to);
        if let Some(back) = inverse(&from.0, rel) {
            drop(to, back, from);
        }
    }

    /// Like Apple, linkage `data` appears only for relationships in `include`.
    pub fn render(&self, at: &Key, include: &[String], query: &[(String, String)]) -> Value {
        let sparse: Option<Vec<&str>> = query
            .iter()
            .find(|(k, _)| *k == format!("fields[{}]", at.0))
            .map(|(_, v)| v.split(',').collect());
        let wanted = |name: &str| sparse.as_ref().is_none_or(|s| s.contains(&name));
        let mut attributes = self.resources[at].as_object().cloned().unwrap_or_default();
        attributes.retain(|name, _| wanted(name));
        let mut relationships = Map::new();
        for rel in include.iter().filter(|r| wanted(r)) {
            let data: Vec<Value> = self
                .linked(at, rel)
                .iter()
                .map(|(kind, id)| json!({"type":kind,"id":id}))
                .collect();
            let data = match schema::to_many(&at.0, rel) {
                Some(true) => json!(data),
                _ => data.first().cloned().unwrap_or(Value::Null),
            };
            relationships.insert(rel.clone(), json!({"data":data}));
        }
        let mut value = json!({"type":at.0,"id":at.1,"links":{"self":format!("https://api.appstoreconnect.apple.com/v1/{}/{}", at.0, at.1)}});
        if !attributes.is_empty() {
            value["attributes"] = Value::Object(attributes);
        }
        if !relationships.is_empty() {
            value["relationships"] = Value::Object(relationships);
        }
        value
    }

    /// Applies `filter[...]`. Dotted names follow one relationship.
    pub fn matches(&self, at: &Key, filter: &str, allowed: &[&str]) -> bool {
        if filter == "id" {
            return allowed.contains(&at.1.as_str());
        }
        if let Some((rel, rest)) = filter.split_once('.') {
            return self
                .linked(at, rel)
                .iter()
                .any(|to| self.matches(to, rest, allowed));
        }
        if schema::to_many(&at.0, filter).is_some() {
            return self
                .linked(at, filter)
                .iter()
                .any(|to| allowed.contains(&to.1.as_str()));
        }
        match &self.resources[at][filter] {
            Value::String(s) => allowed.contains(&s.as_str()),
            Value::Null => false,
            other => allowed.contains(&other.to_string().as_str()),
        }
    }
}
