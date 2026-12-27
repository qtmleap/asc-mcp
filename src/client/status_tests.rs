//! Connection probes against a local mock with throwaway keys.
use super::*;
use httpmock::{Method::GET, MockServer};
use p256::{SecretKey, pkcs8::EncodePrivateKey};
use rand_core::OsRng;

const ISSUER: &str = "SENTINEL-ISSUER-ID";
const KEY_ID: &str = "SENTINELKEY";

fn client(server: &str, individual: bool) -> ApiClient {
    let pem = SecretKey::random(&mut OsRng)
        .to_pkcs8_pem(Default::default())
        .unwrap();
    let client = if individual {
        ApiClient::with_individual_key(KEY_ID, pem.as_bytes())
    } else {
        ApiClient::with_key(ISSUER, KEY_ID, pem.as_bytes())
    };
    client.unwrap().with_loopback_endpoint(server).unwrap()
}
fn statuses(report: &Value) -> Vec<(&str, &str)> {
    report["probes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["check"].as_str().unwrap(), p["status"].as_str().unwrap()))
        .collect()
}

#[tokio::test]
async fn success_sends_one_signed_get_each_and_hides_bodies() {
    let server = MockServer::start();
    let client = client(&server.base_url(), false);
    let bearer = format!("Bearer {}", client.token().unwrap());
    let mocks = ["/v1/apps", "/v1/users", "/v1/bundleIds"].map(|path| {
        server.mock(|when, then| {
            when.method(GET)
                .path(path)
                .query_param("limit", "1")
                .header("authorization", &bearer);
            then.status(200).body("SENTINEL-BODY");
        })
    });
    let report = client.connection_status(&ConnectionCheck::ALL).await;
    for mock in mocks {
        mock.assert_calls(1);
    }
    assert_eq!(report["status"], "ok");
    assert_eq!(report["key_type"], "team");
    assert!(report["profile"].is_null());
    assert!(!report.to_string().contains("SENTINEL"));
}

#[tokio::test]
async fn failures_have_distinct_codes_and_never_echo_identifiers() {
    let token_marker = "eyJ";
    for (status, code, expected) in [
        (401, "NOT_AUTHORIZED", "authentication_failed"),
        (403, "FORBIDDEN_ERROR", "forbidden"),
        (
            403,
            "FORBIDDEN.REQUIRED_AGREEMENTS_FIXTURE",
            "agreement_required",
        ),
        (429, "RATE_LIMIT_FIXTURE", "rate_limited"),
        (503, "UNEXPECTED_ERROR", "apple_server_error"),
        (302, "REDIRECT", "unexpected_status"),
    ] {
        let server = MockServer::start();
        let client = client(&server.base_url(), false);
        let detail = format!("{ISSUER} {KEY_ID} {}", client.token().unwrap());
        let apps = server.mock(|when, then| {
            when.method(GET).path("/v1/apps");
            then.status(status)
                .header("content-type", "application/json")
                .json_body(json!({"errors":[{"code":code,"detail":detail}]}));
        });
        let report = client.connection_status(&[]).await;
        apps.assert_calls(1);
        assert_eq!(report["status"], expected);
        assert_eq!(report["probes"][0]["http_status"], status);
        assert!(!report["next_step"].as_str().unwrap().is_empty());
        let text = report.to_string();
        assert!(
            !text.contains("SENTINEL") && !text.contains(token_marker),
            "{text}"
        );
    }
}

#[tokio::test]
async fn ordinary_request_errors_also_redact_identifiers() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET).path("/v1/apps");
        then.status(401)
            .header("content-type", "application/json")
            .json_body(json!({"errors":[{"detail":format!("bad {ISSUER} {KEY_ID}")}]}));
    });
    let error = client(&server.base_url(), false)
        .request("GET", "/v1/apps", vec![], None)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("401") && !error.contains("SENTINEL"),
        "{error}"
    );
}

#[tokio::test]
async fn refused_resource_does_not_stop_later_probes_but_bad_key_does() {
    for (status, expected) in [(403, "forbidden"), (401, "authentication_failed")] {
        let server = MockServer::start();
        server.mock(|when, then| {
            when.method(GET).path("/v1/apps");
            then.status(200);
        });
        server.mock(|when, then| {
            when.method(GET).path("/v1/users");
            then.status(status);
        });
        let ids = server.mock(|when, then| {
            when.method(GET).path("/v1/bundleIds");
            then.status(200);
        });
        let report = client(&server.base_url(), false)
            .connection_status(&ConnectionCheck::ALL)
            .await;
        let last = if status == 403 { "ok" } else { "skipped" };
        assert_eq!(
            statuses(&report),
            [("apps", "ok"), ("users", expected), ("provisioning", last)]
        );
        ids.assert_calls(usize::from(status == 403));
    }
}

#[tokio::test]
async fn individual_key_never_probes_provisioning() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET).path("/v1/apps");
        then.status(200);
    });
    let ids = server.mock(|when, then| {
        when.method(GET).path("/v1/bundleIds");
        then.status(200);
    });
    let report = client(&server.base_url(), true)
        .connection_status(&[ConnectionCheck::Provisioning])
        .await;
    assert_eq!(
        statuses(&report),
        [("apps", "ok"), ("provisioning", "unsupported_for_key_type")]
    );
    assert_eq!(report["key_type"], "individual");
    ids.assert_calls(0);
}

#[tokio::test]
async fn network_failure_and_timeout_are_distinct() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let refused = client(&format!("http://127.0.0.1:{port}"), false)
        .connection_status(&[])
        .await;
    assert_eq!(refused["status"], "network_error");
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET).path("/v1/apps");
        then.status(200).delay(Duration::from_millis(500));
    });
    let slow = client(&server.base_url(), false)
        .connection_status_within(&[], Duration::from_millis(50))
        .await;
    assert_eq!(slow["status"], "timeout");
}
