use super::*;
use chrono::TimeZone;
use reqwest::Method;

fn creds() -> StsCredentials {
    StsCredentials {
        access_key_id: "ASIAIOSFODNN7EXAMPLE".into(),
        secret_access_key: Zeroizing::new("wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".into()),
        session_token: Zeroizing::new(
            "IQoJb3JpZ2luX2VjEJr//////////wEaCXVzLXdlc3QtMiJHMEUCIQEXAMPLE".into(),
        ),
    }
}

fn ts() -> chrono::DateTime<chrono::Utc> {
    chrono::Utc
        .with_ymd_and_hms(2026, 12, 19, 14, 30, 0)
        .unwrap()
}

#[test]
fn vector_a_virtual_hosted_put() {
    let target = build_s3_url(
        None,
        "apple-notary-prod",
        "submissions/team-1/My App (1.0)+rc1.dmg",
        &[],
    )
    .unwrap();
    assert_eq!(
        target.canonical_uri,
        "/submissions/team-1/My%20App%20%281.0%29%2Brc1.dmg"
    );
    assert_eq!(target.url.path(), target.canonical_uri);
    let payload = hex::encode(Sha256::digest(b"hello-notary"));
    assert_eq!(
        payload,
        "ceae5439e44f4f7a3d62c19ceebc7faa4365fea4b56596c4f7112985a8cb3bc2"
    );
    let c = creds();
    let req = SigV4Request {
        creds: &c,
        method: &Method::PUT,
        target_url: &target,
        content_type: Some("application/octet-stream"),
        content_length: Some(12),
        payload_sha256_hex: &payload,
        timestamp: ts(),
    };
    let (canonical, _) = canonical_request(&req, "20261219T143000Z");
    assert_eq!(
        hex::encode(Sha256::digest(canonical.as_bytes())),
        "257027ff6e8b34a6f358784cc2ea1b2bbcb2767670577667eedc0a68ad47732a"
    );
    let (sig, signed, _) = signature(&req).unwrap();
    assert_eq!(
        sig,
        "5ed6adde335ef29f44f3dadc9fa4af82d8bc8d85d8d3957b7a946c7177ca3ac8"
    );
    assert_eq!(
        signed,
        "content-length;content-type;host;x-amz-content-sha256;x-amz-date;x-amz-security-token"
    );
    let headers = sign_s3_request(&req).unwrap();
    let auth = headers.get("authorization").unwrap();
    assert!(auth.is_sensitive());
    assert!(headers.get("x-amz-security-token").unwrap().is_sensitive());
    assert!(auth.to_str().unwrap().ends_with(&sig));
    assert_eq!(
        headers.get("host").unwrap(),
        "apple-notary-prod.s3.us-west-2.amazonaws.com"
    );
}

#[test]
fn vector_b_post_uploads_query() {
    let target = build_s3_url(
        None,
        "apple-notary-prod",
        "submissions/team-1/App.pkg",
        &[("uploads", None)],
    )
    .unwrap();
    assert_eq!(
        target.url.as_str(),
        "https://apple-notary-prod.s3.us-west-2.amazonaws.com/submissions/team-1/App.pkg?uploads"
    );
    assert_eq!(target.url.query(), Some("uploads"));
    assert_eq!(target.canonical_query, "uploads=");
    let c = creds();
    let req = SigV4Request {
        creds: &c,
        method: &Method::POST,
        target_url: &target,
        content_type: None,
        content_length: None,
        payload_sha256_hex: EMPTY_SHA256,
        timestamp: ts(),
    };
    let (canonical, _) = canonical_request(&req, "20261219T143000Z");
    assert_eq!(
        hex::encode(Sha256::digest(canonical.as_bytes())),
        "ef12bb2bd40922afb5a705aa548e6e30ab7a56499828a2864dfdec914b223d40"
    );
    assert_eq!(
        signature(&req).unwrap().0,
        "7f96313995c048a2677ec2bb4574af3d7c1d29edec857209a0abfa1a643e94df"
    );
}

#[test]
fn query_is_sorted_and_encoded() {
    let target = build_s3_url(
        None,
        "bucket-1",
        "a/b.dmg",
        &[("uploadId", Some("x+y/z")), ("partNumber", Some("2"))],
    )
    .unwrap();
    assert_eq!(target.canonical_query, "partNumber=2&uploadId=x%2By%2Fz");
    assert_eq!(target.url.query(), Some("partNumber=2&uploadId=x%2By%2Fz"));
}

#[test]
fn loopback_endpoint_uses_path_style_and_strips_default_ports() {
    for (base, host) in [
        ("http://127.0.0.1:80", "127.0.0.1"),
        ("https://localhost:443", "localhost"),
        ("http://127.0.0.1:18080", "127.0.0.1:18080"),
        ("http://[::1]:9000", "[::1]:9000"),
    ] {
        let base = Url::parse(base).unwrap();
        let target = build_s3_url(Some(&base), "bucket-1", "k/App.dmg", &[]).unwrap();
        assert_eq!(target.host_header, host);
        assert_eq!(target.canonical_uri, "/bucket-1/k/App.dmg");
        assert_eq!(target.url.path(), "/bucket-1/k/App.dmg");
    }
}

#[test]
fn rejects_bad_buckets_and_keys() {
    for bucket in ["-abc", "abc-", "Abc", "a.b", "ab", "a/b", "a:1", "a@b"] {
        assert!(validate_s3_bucket(bucket).is_err(), "{bucket}");
    }
    assert!(validate_s3_bucket("abc").is_ok());
    for key in ["", "/abs", "a/../b", "./a", "a/.", "a\nb"] {
        assert!(validate_s3_object_key(key).is_err(), "{key:?}");
    }
    assert!(validate_s3_object_key("a/b c+.dmg").is_ok());
}

#[test]
fn debug_redacts_secrets() {
    let text = format!("{:?}", creds());
    assert!(text.contains("[REDACTED]"));
    assert!(!text.contains("wJalr"));
    assert!(!text.contains("IQoJ"));
}

#[test]
fn rejects_invalid_access_key() {
    let mut c = creds();
    c.access_key_id = "bad key\n".into();
    let target = build_s3_url(None, "bucket-1", "a.dmg", &[]).unwrap();
    let req = SigV4Request {
        creds: &c,
        method: &Method::PUT,
        target_url: &target,
        content_type: None,
        content_length: None,
        payload_sha256_hex: EMPTY_SHA256,
        timestamp: ts(),
    };
    assert!(sign_s3_request(&req).is_err());
}
