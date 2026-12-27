//! Credential selection: legacy single-key variables, or named profiles from
//! `ASC_PROFILES_PATH` with `ASC_PROFILE` naming exactly one of them. There is
//! no default profile and no fallback between the two sources. Errors never
//! echo file contents, key IDs, issuer IDs or paths.
use super::KeyType;
use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Deserializer, de};
use std::{
    collections::BTreeMap,
    fmt, fs,
    io::Read,
    path::{Path, PathBuf},
};

const PROFILES_PATH: &str = "ASC_PROFILES_PATH";
const PROFILE: &str = "ASC_PROFILE";
const KEY_TYPE: &str = "ASC_KEY_TYPE";
const ISSUER_ID: &str = "ASC_ISSUER_ID";
const KEY_ID: &str = "ASC_KEY_ID";
const KEY_PATH: &str = "ASC_PRIVATE_KEY_PATH";
const MAX_PROFILES_FILE: u64 = 64 * 1024;

pub(super) struct Selected {
    pub profile: Option<String>,
    /// `None` selects Individual key claims.
    pub issuer: Option<String>,
    pub key_id: String,
    pub key_path: PathBuf,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(deserialize_with = "unique_profiles")]
    profiles: BTreeMap<String, Profile>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    key_type: KeyType,
    issuer_id: Option<String>,
    key_id: String,
    private_key_path: PathBuf,
}

/// A repeated name would otherwise silently replace an earlier team's key.
fn unique_profiles<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, Profile>, D::Error> {
    struct Unique;
    impl<'de> de::Visitor<'de> for Unique {
        type Value = BTreeMap<String, Profile>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an object of uniquely named profiles")
        }
        fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut out = BTreeMap::new();
            while let Some((name, profile)) = map.next_entry::<String, Profile>()? {
                if out.insert(name, profile).is_some() {
                    return Err(de::Error::custom("duplicate profile name"));
                }
            }
            Ok(out)
        }
    }
    deserializer.deserialize_map(Unique)
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn load(path: &Path) -> Result<File> {
    let unreadable = || anyhow!("unable to read {PROFILES_PATH} file");
    let meta = fs::metadata(path).map_err(|_| unreadable())?;
    if !meta.is_file() {
        bail!("{PROFILES_PATH} must name a regular file")
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .map_err(|_| unreadable())?
        .take(MAX_PROFILES_FILE + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| unreadable())?;
    if bytes.len() as u64 > MAX_PROFILES_FILE {
        bail!("{PROFILES_PATH} file exceeds the size limit")
    }
    // serde_json messages can quote values, so only the position is reported.
    let file: File = serde_json::from_slice(&bytes).map_err(|e| {
        anyhow!(
            "invalid {PROFILES_PATH} file at line {} column {}: expected {{\"profiles\":{{name:{{key_type,issuer_id,key_id,private_key_path}}}}}} with unique names and no other fields",
            e.line(),
            e.column()
        )
    })?;
    if file.profiles.is_empty() {
        bail!("{PROFILES_PATH} file defines no profiles")
    }
    for (name, profile) in &file.profiles {
        if !valid_name(name) {
            bail!("profile names must be 1-64 characters of A-Z a-z 0-9 . _ -")
        }
        let issuer = profile.issuer_id.as_deref();
        match profile.key_type {
            KeyType::Team if issuer.is_none_or(str::is_empty) => {
                bail!("profile {name}: team keys require issuer_id")
            }
            KeyType::Individual if issuer.is_some() => {
                bail!("profile {name}: individual keys must not set issuer_id")
            }
            _ => {}
        }
        if profile.key_id.is_empty() || !profile.private_key_path.is_absolute() {
            bail!("profile {name}: key_id and an absolute private_key_path are required")
        }
    }
    Ok(file)
}

/// `get` reads one configuration variable; empty values count as unset.
pub(super) fn resolve(get: impl Fn(&str) -> Option<String>) -> Result<Option<Selected>> {
    let get = |key| get(key).filter(|value| !value.is_empty());
    let (path, selected) = (get(PROFILES_PATH), get(PROFILE));
    let [issuer, key_id, key_path, key_type] = [ISSUER_ID, KEY_ID, KEY_PATH, KEY_TYPE].map(get);
    if path.is_none() && selected.is_none() {
        return single_key(issuer, key_id, key_path, key_type);
    }
    let Some(path) = path else {
        bail!("{PROFILE} requires {PROFILES_PATH}")
    };
    if [&issuer, &key_id, &key_path, &key_type]
        .iter()
        .any(|value| value.is_some())
    {
        bail!(
            "{PROFILES_PATH} cannot be combined with {ISSUER_ID}, {KEY_ID}, {KEY_PATH} or {KEY_TYPE}"
        )
    }
    let mut file = load(Path::new(&path))?;
    let names = file.profiles.keys().cloned().collect::<Vec<_>>().join(", ");
    let Some(name) = selected else {
        bail!("{PROFILE} must select a profile; there is no default. Available: {names}")
    };
    // The rejected value is not echoed in case a secret was pasted into it.
    let Some(profile) = file.profiles.remove(&name) else {
        bail!("{PROFILE} does not name a configured profile. Available: {names}")
    };
    Ok(Some(Selected {
        profile: Some(name),
        issuer: profile.issuer_id,
        key_id: profile.key_id,
        key_path: profile.private_key_path,
    }))
}

fn single_key(
    issuer: Option<String>,
    key_id: Option<String>,
    key_path: Option<String>,
    key_type: Option<String>,
) -> Result<Option<Selected>> {
    let individual = match key_type.as_deref() {
        None | Some("team") => false,
        Some("individual") => true,
        Some(_) => bail!("{KEY_TYPE} must be team or individual"),
    };
    if individual {
        if issuer.is_some() {
            bail!("{ISSUER_ID} must be unset when {KEY_TYPE}=individual")
        }
        let (Some(key_id), Some(key_path)) = (key_id, key_path) else {
            bail!("{KEY_TYPE}=individual requires {KEY_ID} and {KEY_PATH}")
        };
        return Ok(Some(Selected {
            profile: None,
            issuer: None,
            key_id,
            key_path: key_path.into(),
        }));
    }
    match (issuer, key_id, key_path) {
        (None, None, None) => Ok(None),
        (Some(issuer), Some(key_id), Some(key_path)) => Ok(Some(Selected {
            profile: None,
            issuer: Some(issuer),
            key_id,
            key_path: key_path.into(),
        })),
        _ => bail!("{ISSUER_ID}, {KEY_ID} and {KEY_PATH} must be configured together"),
    }
}

/// The profiles file and every key file it references (selected or not), so
/// local-file tools can refuse to read them. Best effort: entries are
/// returned even if other parts of the file would fail validation.
pub fn profile_credential_paths() -> Vec<PathBuf> {
    match std::env::var_os(PROFILES_PATH).filter(|v| !v.is_empty()) {
        Some(path) => credential_paths_in(Path::new(&path)),
        None => Vec::new(),
    }
}

pub(super) fn credential_paths_in(path: &Path) -> Vec<PathBuf> {
    let mut paths = vec![path.to_path_buf()];
    let mut bytes = Vec::new();
    let read =
        fs::File::open(path).and_then(|file| file.take(MAX_PROFILES_FILE).read_to_end(&mut bytes));
    if read.is_ok()
        && let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes)
        && let Some(profiles) = value["profiles"].as_object()
    {
        paths.extend(
            profiles
                .values()
                .filter_map(|p| p["private_key_path"].as_str())
                .map(PathBuf::from),
        );
    }
    paths
}
