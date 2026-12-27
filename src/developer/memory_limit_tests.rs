use super::snapshot::snapshot;
use super::*;
use crate::developer::{DeveloperPortal, PortalCookie};
use httpmock::{Method::PATCH as HTTP_PATCH, Method::POST, Mock, MockServer};
use serde_json::{Value, json};

const LEGACY: &str = "/services-account/QH65B2/account";
const TEAM: &str = "ABCDE12345";
const BUNDLE: &str = "com.example.demo";
const APP: &str = "A1B2C3D4E5";
const PIN: &str = "ABCDE12345/com.example.demo/A1B2C3D4E5";
const CONFIRM: &str = "ENABLE INCREASED_MEMORY_LIMIT FOR ABCDE12345/com.example.demo/A1B2C3D4E5";
const PATH: &str = "/services-account/v1/bundleIds/A1B2C3D4E5";
const OLD: &str = "A1B2C3D4E5_APP_GROUPS";
const NEW: &str = "A1B2C3D4E5_INCREASED_MEMORY_LIMIT";

fn target() -> Target {
    Target::parse(PIN).unwrap()
}

fn base_args() -> Value {
    json!({"team_id":TEAM,"bundle_id":BUNDLE,"app_id":APP})
}

fn args(confirm: Option<&str>) -> Value {
    let mut value = base_args();
    if let Some(confirm) = confirm {
        value["confirm"] = json!(confirm);
    }
    value
}

fn detail(ids: &[&str]) -> Value {
    json!({"data":{"type":"bundleIds","id":APP,
        "attributes":{"identifier":BUNDLE,"seedId":"SEED123456","name":"private-name-sentinel"},
        "relationships":{"bundleIdCapabilities":{
            "meta":{"paging":{"total":ids.len(),"limit":2147483647}},
            "data":ids.iter().map(|id| json!({"type":"bundleIdCapabilities","id":id})).collect::<Vec<_>>()}}}})
}

async fn portal(server: &MockServer, root: &std::path::Path) -> DeveloperPortal {
    server.mock(|when, then| {
        when.method(POST).path(format!("{LEGACY}/listTeams.action"));
        then.header("content-type", "application/json")
            .json_body(json!({"resultCode":0,"teams":[{"teamId":TEAM}]}));
    });
    server.mock(|when, then| {
        when.method(POST).path(format!(
            "{LEGACY}/ios/identifiers/listApplicationGroups.action"
        ));
        then.header("content-type", "application/json")
            .header("csrf", "groups-csrf")
            .header("csrf_ts", "1")
            .json_body(json!({"resultCode":0,"applicationGroupList":[],"totalRecords":0}));
    });
    server.mock(|when, then| {
        when.method(POST)
            .path(format!("{LEGACY}/ios/identifiers/listAppIds.action"));
        then.header("content-type", "application/json").json_body(json!({"resultCode":0,
            "totalRecords":1,"appIds":[{"appIdId":APP,"identifier":BUNDLE,"appIdPlatform":"ios"}]}));
    });
    let mut portal =
        DeveloperPortal::for_test(&server.base_url(), root, &root.join("session.cookie")).unwrap();
    portal
        .publish_login(
            TEAM,
            vec![PortalCookie {
                name: "myacinfo".into(),
                value: "synthetic-secret".into(),
                origin_host: "idmsa.apple.com".into(),
                domain: "apple.com".into(),
                path: "/".into(),
                host_only: false,
                secure: true,
                expires: None,
            }],
        )
        .await
        .unwrap();
    portal.memory_limit = Some(target());
    portal
}

/// Reads carrying the Groups CSRF are preflight; the preflight response rotates
/// it, so the PATCH and the readback must carry the rotated pair.
fn read<'a>(server: &'a MockServer, csrf: &str, body: Value) -> Mock<'a> {
    let csrf = csrf.to_owned();
    server.mock(|when, then| {
        when.method(POST)
            .path(PATH)
            .header("content-type", "application/vnd.api+json")
            .header("x-http-method-override", "GET")
            .header("x-requested-with", "XMLHttpRequest")
            .header("cookie", "myacinfo=synthetic-secret")
            .header("csrf", csrf)
            .json_body(
                json!({"urlEncodedQueryParams":"include=bundleIdCapabilities","teamId":TEAM}),
            );
        then.header("content-type", "application/vnd.api+json")
            .header("csrf", "v1-csrf")
            .header("csrf_ts", "2")
            .json_body(body);
    })
}

fn patch(server: &MockServer, status: u16, body: Value) -> Mock<'_> {
    server.mock(|when, then| {
        when.method(HTTP_PATCH)
            .path(PATH)
            .header("content-type", "application/json")
            .header("cookie", "myacinfo=synthetic-secret")
            .header("csrf", "v1-csrf")
            .header("csrf_ts", "2")
            .json_body(json!({"data":{"type":"bundleIds","id":APP,
                "attributes":{"permissions":{"edit":true,"delete":true},"seedId":"SEED123456","teamId":TEAM},
                "relationships":{"bundleIdCapabilities":{"data":[{"type":"bundleIdCapabilities",
                    "attributes":{"enabled":true,"settings":[]},
                    "relationships":{"capability":{"data":{"type":"capabilities","id":"INCREASED_MEMORY_LIMIT"}}}}]}}}}));
        then.status(status)
            .header("content-type", "application/vnd.api+json")
            .json_body(body);
    })
}

#[test]
fn a_valid_pin_fixes_the_path_confirmation_and_schema() {
    let target = target();
    assert_eq!(target.path(), PATH);
    assert_eq!(target.confirmation(), CONFIRM);
    let tool = target.tool();
    assert_eq!(tool["name"], NAME);
    let properties = &tool["inputSchema"]["properties"];
    assert_eq!(properties["team_id"]["enum"], json!([TEAM]));
    assert_eq!(properties["bundle_id"]["enum"], json!([BUNDLE]));
    assert_eq!(properties["app_id"]["enum"], json!([APP]));
    assert_eq!(properties["confirm"]["enum"], json!([CONFIRM]));
    assert!(target.is_capability(NEW));
    for other in [
        OLD,
        "A1B2C3D4E5_INCREASED_MEMORY_LIMIT_DEBUGGING",
        "ZZZZZZZZZZ_INCREASED_MEMORY_LIMIT",
        "INCREASED_MEMORY_LIMIT",
    ] {
        assert!(!target.is_capability(other), "{other}");
    }
}

#[test]
fn malformed_or_multiple_pins_are_rejected() {
    let two = format!("{PIN},{PIN}");
    let spaced = format!("{PIN} {PIN}");
    let lines = format!("{PIN}\n{PIN}");
    let joined = format!("{PIN}/{PIN}");
    for bad in [
        "",
        "true",
        "*",
        "ABCDE12345",
        "ABCDE12345/com.example.demo",
        "com.example.demo/A1B2C3D4E5",
        "/com.example.demo/A1B2C3D4E5",
        "ABCDE12345//A1B2C3D4E5",
        "ABCDE12345/com.example.demo/",
        "ABCDE12345/com.example.demo/A1B2C3D4E5/",
        "abcde12345/com.example.demo/A1B2C3D4E5",
        "ABCDE1234/com.example.demo/A1B2C3D4E5",
        "ABCDE123456/com.example.demo/A1B2C3D4E5",
        "ABCDE12345/com.example.demo/A1B2C3D4E",
        "ABCDE12345/com.example.demo/a1b2c3d4e5",
        "ABCDE12345/com.example.demo/A1B2C3D4..",
        "ABCDE12345/com/A1B2C3D4E5",
        "ABCDE12345/com..demo/A1B2C3D4E5",
        "ABCDE12345/com.example.*/A1B2C3D4E5",
        "ABCDE12345/com.example.de_mo/A1B2C3D4E5",
        " ABCDE12345/com.example.demo/A1B2C3D4E5",
        "ABCDE12345/com.example.demo/A1B2C3D4E5\n",
        &two,
        &spaced,
        &lines,
        &joined,
    ] {
        let error = Target::parse(bad).expect_err(bad);
        assert_eq!(error.to_string(), "developer_configuration_invalid");
    }
}

#[tokio::test]
async fn disabled_or_mismatched_calls_send_nothing() {
    let server = MockServer::start();
    let any = server.mock(|when, then| {
        when.path_includes("/");
        then.status(500);
    });
    let root = tempfile::tempdir().unwrap();
    let mut portal = DeveloperPortal::for_test(
        &server.base_url(),
        root.path(),
        &root.path().join("session.cookie"),
    )
    .unwrap();
    let listed = |portal: &DeveloperPortal| portal.tools().iter().any(|t| t["name"] == NAME);
    let without_pin = portal.tools().len();
    assert!(!listed(&portal));
    let error = portal.call(NAME, &args(Some(CONFIRM))).await.unwrap_err();
    assert_eq!(error.to_string(), "developer_tool_unknown");

    portal.memory_limit = Some(target());
    assert!(listed(&portal));
    assert_eq!(portal.tools().len(), without_pin + 1);
    for (key, value) in [
        ("team_id", json!("ZZZZZZZZZZ")),
        ("bundle_id", json!("com.example.other")),
        ("app_id", json!("ZZZZZZZZZZ")),
        ("app_id", Value::Null),
        ("extra", json!(1)),
    ] {
        let mut bad = args(Some(CONFIRM));
        bad[key] = value;
        let error = portal.call(NAME, &bad).await.unwrap_err();
        assert_eq!(error.to_string(), "developer_arguments_invalid", "{bad}");
    }
    for confirm in [
        json!("yes"),
        json!(true),
        json!(CONFIRM.to_lowercase()),
        json!(format!("{CONFIRM} ")),
        json!("ENABLE INCREASED_MEMORY_LIMIT"),
        json!("ENABLE INCREASED_MEMORY_LIMIT FOR ZZZZZZZZZZ/com.example.other/ZZZZZZZZZZ"),
    ] {
        let mut bad = base_args();
        bad["confirm"] = confirm;
        let error = portal.call(NAME, &bad).await.unwrap_err();
        assert_eq!(error.to_string(), "developer_confirmation_invalid", "{bad}");
    }
    any.assert_calls(0);
}

#[tokio::test]
async fn a_well_formed_but_wrong_pin_never_reaches_the_app_id() {
    let server = MockServer::start();
    let root = tempfile::tempdir().unwrap();
    let mut portal = portal(&server, root.path()).await;
    let wrong = Target::parse("ABCDE12345/com.example.demo/ZZZZZZZZZZ").unwrap();
    portal.memory_limit = Some(wrong.clone());
    let v1 = server.mock(|when, then| {
        when.path_includes("/services-account/v1/");
        then.status(500);
    });
    let error = portal.call(NAME, &args(Some(CONFIRM))).await.unwrap_err();
    assert_eq!(error.to_string(), "developer_arguments_invalid");
    let own = json!({"team_id":TEAM,"bundle_id":BUNDLE,"app_id":"ZZZZZZZZZZ",
        "confirm":wrong.confirmation()});
    let error = portal.call(NAME, &own).await.unwrap_err();
    assert_eq!(error.to_string(), "developer_app_identity_invalid");
    v1.assert_calls(0);
}

#[tokio::test]
async fn unconfirmed_call_is_preflight_only_and_never_writes() {
    let server = MockServer::start();
    let root = tempfile::tempdir().unwrap();
    let portal = portal(&server, root.path()).await;
    let before = read(&server, "groups-csrf", detail(&[OLD]));
    let write = patch(&server, 200, json!({}));
    let output = portal.call(NAME, &args(None)).await.unwrap();
    assert_eq!(output["state"], "preflight_only");
    assert_eq!(output["patch_sent"], false);
    assert_eq!(output["write_ready"], true);
    assert_eq!(output["confirm_required"], CONFIRM);
    assert!(!output.to_string().contains("sentinel"));
    before.assert_calls(1);
    write.assert_calls(0);
}

#[tokio::test]
async fn opaque_capability_ids_block_the_write() {
    let server = MockServer::start();
    let root = tempfile::tempdir().unwrap();
    let portal = portal(&server, root.path()).await;
    read(&server, "groups-csrf", detail(&["OPAQUE1"]));
    let write = patch(&server, 200, json!({}));
    let error = portal.call(NAME, &args(Some(CONFIRM))).await.unwrap_err();
    assert_eq!(error.to_string(), "developer_capability_ids_unrecognized");
    write.assert_calls(0);
}

#[tokio::test]
async fn already_enabled_never_writes() {
    let server = MockServer::start();
    let root = tempfile::tempdir().unwrap();
    let portal = portal(&server, root.path()).await;
    read(&server, "groups-csrf", detail(&[OLD, NEW]));
    let write = patch(&server, 200, json!({}));
    let output = portal.call(NAME, &args(Some(CONFIRM))).await.unwrap();
    assert_eq!(output["state"], "already_enabled");
    assert_eq!(output["patch_sent"], false);
    write.assert_calls(0);
}

#[tokio::test]
async fn confirmed_write_is_single_and_reports_the_readback() {
    let ok = || json!({"data":{}});
    let refusal = json!({"errors":[{"code":"ENTITY_ERROR","detail":"private-detail-sentinel"}]});
    let both = detail(&[OLD, NEW]);
    for (status, reply, after, result, state) in [
        (200, ok(), both.clone(), "accepted", "verified"),
        (200, ok(), detail(&[OLD]), "accepted", "not_enabled"),
        (
            200,
            ok(),
            detail(&[NEW]),
            "accepted",
            "capabilities_changed_unexpectedly",
        ),
        (200, ok(), ok(), "accepted", "readback_failed"),
        (
            409,
            refusal,
            detail(&[OLD]),
            "apple_rejected",
            "not_enabled",
        ),
        (
            502,
            json!({}),
            both,
            "delivery_unknown",
            "enabled_but_delivery_unconfirmed",
        ),
    ] {
        let server = MockServer::start();
        let root = tempfile::tempdir().unwrap();
        let portal = portal(&server, root.path()).await;
        let before = read(&server, "groups-csrf", detail(&[OLD]));
        let readback = read(&server, "v1-csrf", after);
        let write = patch(&server, status, reply);
        let output = portal.call(NAME, &args(Some(CONFIRM))).await.unwrap();
        assert_eq!(output["patch_sent"], true, "{output}");
        assert_eq!(output["patch_result"], result, "{output}");
        assert_eq!(output["state"], state, "{output}");
        assert!(!output.to_string().contains("sentinel"));
        assert!(!output.to_string().contains("synthetic-secret"));
        for mock in [&before, &write, &readback] {
            mock.assert_calls(1);
        }
        assert!(!root.path().join("receipts.json").exists());
    }
}

#[test]
fn truncated_or_foreign_details_are_rejected() {
    let target = target();
    assert!(snapshot(&target, &detail(&[OLD])).is_ok());
    let mut portal = detail(&[OLD]);
    portal["data"]["relationships"]["bundleIdCapabilities"]["meta"]["paging"]["total"] = json!(0);
    assert!(snapshot(&target, &portal).is_ok());
    portal["data"]["relationships"]["bundleIdCapabilities"]["meta"]["paging"]["limit"] = json!(100);
    let mut truncated = detail(&[OLD]);
    truncated["data"]["relationships"]["bundleIdCapabilities"]["meta"]["paging"] =
        json!({"total":12,"limit":1});
    let mut missing = detail(&[OLD]);
    missing["data"]["relationships"]["bundleIdCapabilities"]["meta"] = Value::Null;
    let mut mismatch = truncated.clone();
    mismatch["data"]["relationships"]["bundleIdCapabilities"]["meta"]["paging"]["limit"] =
        json!(100);
    let mut more = detail(&[OLD]);
    more["data"]["relationships"]["bundleIdCapabilities"]["links"] = json!({"next":"page2"});
    let mut other_bundle = detail(&[OLD]);
    other_bundle["data"]["attributes"]["identifier"] = json!("com.example.other");
    let mut other_app = detail(&[OLD]);
    other_app["data"]["id"] = json!("ZZZZZZZZZZ");
    for bad in [
        portal,
        truncated,
        missing,
        mismatch,
        more,
        other_bundle,
        other_app,
    ] {
        assert!(snapshot(&target, &bad).is_err(), "{bad}");
    }
}
