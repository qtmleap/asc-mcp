//! Offline tests against a loopback mock; no Apple request is made.
use super::{confirm, handle, tools};
use crate::client::ApiClient;
use httpmock::{
    Method::{DELETE, GET, PATCH, POST},
    Mock, MockServer,
};
use serde_json::{Value, json};

mod csr;
mod guarded;
mod relations;

fn setup() -> (MockServer, ApiClient) {
    let server = MockServer::start();
    let client = ApiClient::with_endpoint(&server.base_url()).unwrap();
    (server, client)
}
async fn run(client: &ApiClient, name: &str, args: Value) -> anyhow::Result<Value> {
    handle(client, name, &args)
        .await
        .map(|value| value.expect("handled"))
}
fn reply<'a>(
    server: &'a MockServer,
    method: httpmock::Method,
    path: &str,
    status: u16,
    body: Value,
) -> Mock<'a> {
    server.mock(|when, then| {
        when.method(method).path(path);
        then.status(status).json_body(body);
    })
}
fn certificate() -> Value {
    json!({"data":{"type":"certificates","id":"CERT1","attributes":{
        "certificateType":"DISTRIBUTION","certificateContent":"SENTINELCONTENT"
    }}})
}
/// A real RSA request made with OpenSSL; its private key was discarded.
const CSR: &str = include_str!("tests/fixtures/request.csr");

#[test]
fn names_do_not_collide_and_annotations_are_consistent() {
    let mut seen = std::collections::HashSet::new();
    for tool in tools() {
        let name = tool["name"].as_str().unwrap();
        assert!(seen.insert(name.to_owned()), "duplicate {name}");
        assert!(crate::catalog::find(name).is_none(), "catalogue has {name}");
        assert!(
            !crate::provisioning::handles(name),
            "provisioning has {name}"
        );
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        let read = name.starts_with("get_") || name.starts_with("list_");
        assert_eq!(tool["annotations"]["readOnlyHint"], read, "{name}");
        let destroys = ["delete_", "revoke_", "disable_", "update_"]
            .iter()
            .any(|prefix| name.starts_with(prefix));
        assert_eq!(tool["annotations"]["destructiveHint"], destroys, "{name}");
    }
    assert_eq!(seen.len(), 24);
}

#[tokio::test]
async fn every_tool_rejects_unknown_arguments_before_http() {
    let (server, client) = setup();
    let any = server.mock(|when, then| {
        when.path_includes("/v1/");
        then.status(500);
    });
    for tool in tools() {
        let name = tool["name"].as_str().unwrap();
        assert!(
            run(&client, name, json!({"surprise":true})).await.is_err(),
            "{name}"
        );
    }
    assert!(
        handle(&client, "list_apps", &json!({}))
            .await
            .unwrap()
            .is_none()
    );
    any.assert_calls(0);
}

#[tokio::test]
async fn invalid_input_never_reaches_the_network() {
    let (server, client) = setup();
    let any = server.mock(|when, then| {
        when.path_includes("/v1/");
        then.status(500);
    });
    for (name, args) in [
        ("get_certificate", json!({"certificate_id":"../users"})),
        ("get_device", json!({"device_id":".."})),
        ("get_device", json!({"device_id":null})),
        ("update_device", json!({"device_id":"D1"})),
        ("update_device", json!({"device_id":"D1","status":"GONE"})),
        (
            "revoke_certificate",
            json!({"certificate_id":"C","dry_run":false}),
        ),
        (
            "enable_bundle_id_capability",
            json!({"bundle_id":"B","capability_type":"INCREASED_MEMORY_LIMIT"}),
        ),
        (
            "enable_bundle_id_capability",
            json!({"bundle_id":"B","capability_type":"ICLOUD","settings":[{"key":"NOPE"}]}),
        ),
        (
            "create_certificate",
            json!({"csr_content":CSR,"certificate_type":"DISTRIBUTION","merchant_id":"M"}),
        ),
        (
            "create_certificate",
            json!({"csr_content":"MAMCAQA=","certificate_type":"DISTRIBUTION"}),
        ),
        ("list_merchant_ids", json!({"limit":201})),
        (
            "list_merchant_ids",
            json!({"cursor":format!("{}/v1/users?cursor=x", server.base_url())}),
        ),
        (
            "list_merchant_ids",
            json!({"cursor":format!("{}/v1/merchantIds/../users", server.base_url())}),
        ),
    ] {
        assert!(
            run(&client, name, args.clone()).await.is_err(),
            "{name} {args}"
        );
    }
    any.assert_calls(0);
}

#[tokio::test]
async fn private_key_material_is_refused_without_echo() {
    let (_server, client) = setup();
    let secret = format!("{CSR}-----BEGIN PRIVATE KEY-----\nSENTINEL\n-----END PRIVATE KEY-----");
    let error = run(
        &client,
        "create_certificate",
        json!({"csr_content":secret,"certificate_type":"DISTRIBUTION"}),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(error.contains("private key"));
    assert!(!error.contains("SENTINEL"));
}

#[tokio::test]
async fn certificate_creation_posts_csr_and_withholds_content_by_default() {
    let (server, client) = setup();
    let post = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/certificates")
            .json_body(json!({"data":{
                "type":"certificates",
                "attributes":{"csrContent":CSR.trim(),"certificateType":"PASS_TYPE_ID"},
                "relationships":{"passTypeId":{"data":{"type":"passTypeIds","id":"P1"}}}
            }}));
        then.status(201).json_body(certificate());
    });
    let value = run(
        &client,
        "create_certificate",
        json!({"csr_content":CSR,"certificate_type":"PASS_TYPE_ID","pass_type_id":"P1"}),
    )
    .await
    .unwrap();
    post.assert_calls(1);
    assert!(!value.to_string().contains("SENTINELCONTENT"));
    let get = reply(&server, GET, "/v1/certificates/CERT1", 200, certificate());
    let full = run(
        &client,
        "get_certificate",
        json!({"certificate_id":"CERT1","include_content":true}),
    )
    .await
    .unwrap();
    get.assert_calls(1);
    assert!(full.to_string().contains("SENTINELCONTENT"));
}

#[tokio::test]
async fn new_app_id_flow_creates_enables_app_groups_and_profiles() {
    let (server, client) = setup();
    let bundle = reply(
        &server,
        POST,
        "/v1/bundleIds",
        201,
        json!({"data":{"type":"bundleIds","id":"B1"}}),
    );
    let capability = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/bundleIdCapabilities")
            .json_body(json!({"data":{
                "type":"bundleIdCapabilities",
                "attributes":{"capabilityType":"APP_GROUPS"},
                "relationships":{"bundleId":{"data":{"type":"bundleIds","id":"B1"}}}
            }}));
        then.status(201)
            .json_body(json!({"data":{"type":"bundleIdCapabilities","id":"B1_APP_GROUPS"}}));
    });
    let profile = reply(
        &server,
        POST,
        "/v1/profiles",
        201,
        json!({"data":{"type":"profiles","id":"PR1"}}),
    );
    crate::provisioning::call(
        &client,
        "create_bundle_id",
        &json!({"name":"App","identifier":"com.example.app"}),
    )
    .await
    .unwrap();
    let enabled = run(
        &client,
        "enable_bundle_id_capability",
        json!({"bundle_id":"B1","capability_type":"APP_GROUPS"}),
    )
    .await
    .unwrap();
    assert!(enabled["warning"].as_str().unwrap().contains("invalid"));
    assert!(
        enabled["next_step"]
            .as_str()
            .unwrap()
            .contains("associate_app_group")
    );
    crate::provisioning::call(
        &client,
        "create_profile",
        &json!({"name":"P","profile_type":"IOS_APP_STORE","bundle_id":"B1","certificate_ids":["C1"]}),
    )
    .await
    .unwrap();
    bundle.assert_calls(1);
    capability.assert_calls(1);
    profile.assert_calls(1);
}

#[tokio::test]
async fn containers_and_identifiers_use_official_payloads() {
    let (server, client) = setup();
    for (noun, resource) in [
        ("merchant_id", "merchantIds"),
        ("pass_type_id", "passTypeIds"),
    ] {
        let collection = format!("/v1/{resource}");
        let item = format!("{collection}/X1");
        let create = server.mock(|when, then| {
            when.method(POST)
                .path(&collection)
                .json_body(json!({"data":{
                    "type":resource,"attributes":{"name":"N","identifier":"x.example"}
                }}));
            then.status(201).json_body(json!({"data":{}}));
        });
        let update = server.mock(|when, then| {
            when.method(PATCH).path(&item).json_body(json!({"data":{
                "type":resource,"id":"X1","attributes":{"name":"New"}
            }}));
            then.status(200).json_body(json!({"data":{}}));
        });
        let list = server.mock(|when, then| {
            when.method(GET)
                .path(&collection)
                .query_param("limit", "50")
                .query_param("filter[identifier]", "x.example");
            then.status(200).json_body(json!({"data":[]}));
        });
        let linked = reply(
            &server,
            GET,
            &format!("{item}/certificates"),
            200,
            json!({"data":[certificate()["data"]]}),
        );
        let key = noun;
        run(
            &client,
            &format!("create_{noun}"),
            json!({"name":"N","identifier":"x.example"}),
        )
        .await
        .unwrap();
        run(
            &client,
            &format!("update_{noun}"),
            json!({key:"X1","name":"New"}),
        )
        .await
        .unwrap();
        run(
            &client,
            &format!("list_{noun}s"),
            json!({"identifier":"x.example"}),
        )
        .await
        .unwrap();
        let certificates = run(
            &client,
            &format!("list_{noun}_certificates"),
            json!({key:"X1"}),
        )
        .await
        .unwrap();
        assert!(!certificates.to_string().contains("SENTINELCONTENT"));
        create.assert_calls(1);
        update.assert_calls(1);
        list.assert_calls(1);
        linked.assert_calls(1);
    }
    let device = server.mock(|when, then| {
        when.method(PATCH)
            .path("/v1/devices/D1")
            .json_body(json!({"data":{
                "type":"devices","id":"D1","attributes":{"status":"DISABLED"}
            }}));
        then.status(200).json_body(json!({"data":{}}));
    });
    let value = run(
        &client,
        "update_device",
        json!({"device_id":"D1","status":"DISABLED"}),
    )
    .await
    .unwrap();
    assert!(value["warning"].is_string());
    device.assert_calls(1);
    let rename = reply(&server, PATCH, "/v1/bundleIds/B1", 200, json!({"data":{}}));
    run(
        &client,
        "update_bundle_id",
        json!({"bundle_id":"B1","name":"New"}),
    )
    .await
    .unwrap();
    rename.assert_calls(1);
}
