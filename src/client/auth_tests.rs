//! Offline key authentication and profile selection tests with throwaway keys.
use super::super::profiles::credential_paths_in;
use super::*;
use base64::Engine;
use jsonwebtoken::{DecodingKey, Validation};
use p256::{
    SecretKey,
    pkcs8::{EncodePrivateKey, EncodePublicKey},
};
use rand_core::OsRng;
use serde_json::{Value, json};
use std::{collections::HashMap, path::Path};

pub(crate) fn keypair() -> (String, String) {
    let key = SecretKey::random(&mut OsRng);
    (
        key.to_pkcs8_pem(Default::default()).unwrap().to_string(),
        key.public_key()
            .to_public_key_pem(Default::default())
            .unwrap(),
    )
}
/// Verifies the ES256 signature, then returns header `kid` and the claims.
fn verified(token: &str, public: &str) -> (Option<String>, Value) {
    let mut validation = Validation::new(Algorithm::ES256);
    validation.set_audience(&["appstoreconnect-v1"]);
    let data = jsonwebtoken::decode::<Value>(
        token,
        &DecodingKey::from_ec_pem(public.as_bytes()).unwrap(),
        &validation,
    )
    .unwrap();
    (data.header.kid, data.claims)
}

#[test]
fn team_token_is_signed_bounded_and_cached() {
    let (private, public) = keypair();
    let client = ApiClient::with_key("test-issuer", "test-key", private.as_bytes()).unwrap();
    let first = client.token().unwrap();
    assert_eq!(first, client.token().unwrap());
    let (kid, claims) = verified(&first, &public);
    assert_eq!(kid.as_deref(), Some("test-key"));
    assert_eq!(claims["iss"], "test-issuer");
    assert!(claims.get("sub").is_none());
    assert_eq!(
        claims["exp"].as_u64().unwrap() - claims["iat"].as_u64().unwrap(),
        900
    );
    assert_eq!(client.key_type(), Some(KeyType::Team));
    assert!(!client.is_offline_test());
}

#[test]
fn individual_token_has_subject_and_no_issuer() {
    let (private, public) = keypair();
    let client = ApiClient::with_individual_key("test-key", private.as_bytes()).unwrap();
    let token = client.token().unwrap();
    let (_, claims) = verified(&token, &public);
    assert_eq!(claims["sub"], "user");
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(token.split('.').nth(1).unwrap())
        .unwrap();
    let raw: Value = serde_json::from_slice(&raw).unwrap();
    assert!(!raw.as_object().unwrap().contains_key("iss"));
    assert_eq!(client.key_type(), Some(KeyType::Individual));
}

#[test]
fn loopback_override_rejects_remote_hosts() {
    let (private, _) = keypair();
    let client = ApiClient::with_key("test-issuer", "test-key", private.as_bytes()).unwrap();
    assert!(
        client
            .with_loopback_endpoint("https://example.com")
            .is_err()
    );
}

fn lookup(pairs: &[(&str, &str)]) -> Result<Option<ApiClient>> {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    ApiClient::from_lookup(|key| map.get(key).cloned())
}
fn failure(pairs: &[(&str, &str)]) -> String {
    match lookup(pairs) {
        Ok(_) => panic!("configuration unexpectedly accepted: {pairs:?}"),
        Err(e) => e.to_string(),
    }
}
struct Fixture {
    _dir: tempfile::TempDir,
    key: String,
    profiles: String,
}
fn write_profiles(path: &Path, key: &str) {
    let value = json!({"profiles":{
        "alpha":{"key_type":"team","issuer_id":"SENTINEL-ISSUER","key_id":"SENTINELKEY","private_key_path":key},
        "me":{"key_type":"individual","key_id":"SENTINELKEY2","private_key_path":key}
    }});
    fs::write(path, value.to_string()).unwrap();
}
fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let key = dir.path().join("SENTINEL.p8");
    fs::write(&key, keypair().0).unwrap();
    let profiles = dir.path().join("profiles.json");
    write_profiles(&profiles, key.to_str().unwrap());
    Fixture {
        key: key.to_str().unwrap().into(),
        profiles: profiles.to_str().unwrap().into(),
        _dir: dir,
    }
}

#[test]
fn environment_keys_select_type_explicitly() {
    let f = fixture();
    assert!(lookup(&[]).unwrap().is_none());
    assert!(lookup(&[("ASC_KEY_TYPE", "team")]).unwrap().is_none());
    let team = lookup(&[
        ("ASC_ISSUER_ID", "issuer"),
        ("ASC_KEY_ID", "key"),
        ("ASC_PRIVATE_KEY_PATH", &f.key),
    ])
    .unwrap()
    .unwrap();
    assert_eq!(team.key_type(), Some(KeyType::Team));
    assert_eq!(team.profile_name(), None);
    let individual = lookup(&[
        ("ASC_KEY_TYPE", "individual"),
        ("ASC_KEY_ID", "key"),
        ("ASC_PRIVATE_KEY_PATH", &f.key),
    ])
    .unwrap()
    .unwrap();
    assert_eq!(individual.key_type(), Some(KeyType::Individual));
    // A missing issuer is never taken to mean an Individual key.
    assert!(
        failure(&[("ASC_KEY_ID", "key"), ("ASC_PRIVATE_KEY_PATH", &f.key)]).contains("together")
    );
    assert!(failure(&[("ASC_KEY_TYPE", "individual")]).contains("requires"));
    assert!(failure(&[("ASC_KEY_TYPE", "individual"), ("ASC_ISSUER_ID", "i")]).contains("unset"));
    assert!(failure(&[("ASC_KEY_TYPE", "other")]).contains("team or individual"));
}

#[test]
fn profiles_require_an_explicit_known_name() {
    let f = fixture();
    let path = ("ASC_PROFILES_PATH", f.profiles.as_str());
    for (name, kind) in [("alpha", KeyType::Team), ("me", KeyType::Individual)] {
        let client = lookup(&[path, ("ASC_PROFILE", name)]).unwrap().unwrap();
        assert_eq!(client.profile_name(), Some(name));
        assert_eq!(client.key_type(), Some(kind));
    }
    let errors = [
        failure(&[path]),
        failure(&[path, ("ASC_PROFILE", "SENTINEL-TYPO")]),
        failure(&[("ASC_PROFILE", "alpha")]),
        failure(&[
            path,
            ("ASC_PROFILE", "alpha"),
            ("ASC_KEY_ID", "SENTINELKEY"),
        ]),
    ];
    assert!(errors[0].contains("alpha, me"), "{}", errors[0]);
    assert!(errors[1].contains("alpha, me"), "{}", errors[1]);
    assert!(errors[3].contains("cannot be combined"));
    for error in errors {
        assert!(!error.contains("SENTINEL"), "{error}");
    }
}

#[test]
fn invalid_profile_files_fail_without_echoing_values() {
    let f = fixture();
    let team = |extra: &str| {
        format!(
            r#"{{"key_type":"team","issuer_id":"SENTINEL","key_id":"SENTINEL","private_key_path":"/SENTINEL"{extra}}}"#
        )
    };
    let cases = [
        format!(
            r#"{{"profiles":{{"a":{}}}}}"#,
            team(r#","endpoint":"SENTINEL""#)
        ),
        format!(r#"{{"profiles":{{"a":{0},"a":{0}}}}}"#, team("")),
        format!(r#"{{"profiles":{{"bad name":{}}}}}"#, team("")),
        r#"{"profiles":{"a":{"key_type":"SENTINEL","key_id":"k","private_key_path":"/k"}}}"#.into(),
        r#"{"profiles":{"a":{"key_type":"team","key_id":"k","private_key_path":"/k"}}}"#.into(),
        r#"{"profiles":{"a":{"key_type":"individual","issuer_id":"SENTINEL","key_id":"k","private_key_path":"/k"}}}"#.into(),
        r#"{"profiles":{"a":{"key_type":"individual","key_id":"k","private_key_path":"SENTINEL"}}}"#.into(),
        r#"{"profiles":{}}"#.into(),
        "SENTINEL".into(),
        " ".repeat(70_000),
    ];
    for body in cases {
        fs::write(&f.profiles, &body).unwrap();
        let error = failure(&[("ASC_PROFILES_PATH", &f.profiles), ("ASC_PROFILE", "a")]);
        assert!(!error.contains("SENTINEL"), "{error}");
        assert!(!error.contains(&f.profiles), "{error}");
    }
}

#[test]
fn credential_paths_cover_every_profile_key() {
    let f = fixture();
    let paths = credential_paths_in(Path::new(&f.profiles));
    assert_eq!(paths.len(), 3);
    assert_eq!(paths[0], Path::new(&f.profiles));
    assert!(paths[1..].iter().all(|p| p == Path::new(&f.key)));
}
