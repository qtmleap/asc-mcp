//! Offline signing flow across the public API and the Developer Portal. Both
//! backends are loopback mocks, routed through the real tool dispatcher.
use super::*;
use crate::client::ApiClient;
use httpmock::Mock;

fn created<'a>(api: &'a MockServer, path: &str, body: Value, id: &str) -> Mock<'a> {
    let kind = body["data"]["type"].clone();
    api.mock(|when, then| {
        when.method(POST).path(path).json_body(body);
        then.status(201)
            .json_body(json!({"data":{"type":kind,"id":id}}));
    })
}

#[tokio::test]
async fn new_bundle_id_is_associated_with_app_group_before_profile_creation() {
    let api = MockServer::start();
    let bundle = created(
        &api,
        "/v1/bundleIds",
        json!({"data":{
            "type":"bundleIds",
            "attributes":{"name":"App","identifier":"com.example.app","platform":"IOS"}
        }}),
        "APPID123",
    );
    let capability = created(
        &api,
        "/v1/bundleIdCapabilities",
        json!({"data":{
            "type":"bundleIdCapabilities",
            "attributes":{"capabilityType":"APP_GROUPS"},
            "relationships":{"bundleId":{"data":{"type":"bundleIds","id":"APPID123"}}}
        }}),
        "APPID123_APP_GROUPS",
    );
    let profile = created(
        &api,
        "/v1/profiles",
        json!({"data":{
            "type":"profiles",
            "attributes":{"name":"App Store","profileType":"IOS_APP_STORE"},
            "relationships":{
                "bundleId":{"data":{"type":"bundleIds","id":"APPID123"}},
                "certificates":{"data":[{"type":"certificates","id":"CERT1"}]}
            }
        }}),
        "PROFILE1",
    );

    let fixture = StatefulFixture::start().await;
    {
        let mut state = fixture.state.lock().unwrap();
        state.created = true;
        state.empty_baseline = true;
    }
    let root = tempfile::tempdir().unwrap();
    let portal = fixture.client(root.path());
    portal
        .publish_login("ABCDEFGHIJ", vec![seed()])
        .await
        .unwrap();
    let server = crate::protocol::Server {
        api: Some(ApiClient::with_endpoint(&api.base_url()).unwrap()),
        reviewer: None,
        developer: Some(portal),
    };

    let identifier = "com.example.app";
    let registered = server
        .call(
            "create_bundle_id",
            &json!({"name":"App","identifier":identifier}),
        )
        .await
        .unwrap();
    let bundle_id = registered["data"]["id"].clone();

    let enabled = server
        .call(
            "enable_bundle_id_capability",
            &json!({"bundle_id":bundle_id,"capability_type":"APP_GROUPS"}),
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

    let association =
        json!({"team_id":"ABCDEFGHIJ","identifier":"group.example.new","bundle_id":identifier});
    let prepared = server
        .call("associate_app_group", &association)
        .await
        .unwrap();
    assert_eq!(prepared["existing_group_ids"], json!([]));
    assert_eq!(prepared["proposed_group_ids"], json!(["GROUPNEW1"]));
    assert_eq!(fixture.state.lock().unwrap().mutation_count, 0);
    profile.assert_calls(0);

    let associated = server
        .call("associate_app_group", &execution(&prepared, association))
        .await
        .unwrap();
    assert_eq!(associated["state"], "verified");
    {
        let state = fixture.state.lock().unwrap();
        assert_eq!(state.mutation_count, 1);
        assert!(
            state
                .captured
                .iter()
                .all(|(_, _, authorization, _)| !authorization)
        );
        let writes: Vec<_> = state
            .captured
            .iter()
            .filter(|(path, ..)| path.ends_with("assignApplicationGroupToAppId.action"))
            .collect();
        assert_eq!(writes.len(), 1);
        let (_, form, _, csrf) = writes[0];
        assert!(*csrf);
        let fields: Vec<_> = url::form_urlencoded::parse(form.as_bytes()).collect();
        let groups: Vec<_> = fields
            .iter()
            .filter(|(key, _)| key == "applicationGroups")
            .map(|(_, value)| value.as_ref())
            .collect();
        assert_eq!(groups, ["GROUPNEW1"]);
        assert!(fields.iter().all(|(key, _)| key != "applicationGroups[]"));
    }
    profile.assert_calls(0);

    let provisioned = server
        .call(
            "create_profile",
            &json!({"name":"App Store","profile_type":"IOS_APP_STORE","bundle_id":bundle_id,"certificate_ids":["CERT1"]}),
        )
        .await
        .unwrap();
    assert_eq!(provisioned["data"]["id"], "PROFILE1");
    bundle.assert_calls(1);
    capability.assert_calls(1);
    profile.assert_calls(1);
}
