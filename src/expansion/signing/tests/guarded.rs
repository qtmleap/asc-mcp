//! Preview and confirmation behaviour.
use super::*;

pub(super) async fn preview(client: &ApiClient, name: &str, args: &Value) -> (String, Value) {
    let value = run(client, name, args.clone()).await.unwrap();
    assert_eq!(value["status"], "preview");
    (
        value["confirmation_token"].as_str().unwrap().to_owned(),
        value,
    )
}
pub(super) fn confirmed(args: &Value, token: &str) -> Value {
    let mut args = args.clone();
    args["dry_run"] = json!(false);
    args["confirmation_token"] = json!(token);
    args
}

#[tokio::test]
async fn revocation_is_previewed_and_sent_once() {
    let (server, client) = setup();
    let get = reply(&server, GET, "/v1/certificates/CERT1", 200, certificate());
    let delete = server.mock(|when, then| {
        when.method(DELETE).path("/v1/certificates/CERT1");
        then.status(204);
    });
    let args = json!({"certificate_id":"CERT1"});
    let (token, shown) = preview(&client, "revoke_certificate", &args).await;
    assert!(!shown.to_string().contains("SENTINELCONTENT"));
    delete.assert_calls(0);
    let done = run(&client, "revoke_certificate", confirmed(&args, &token))
        .await
        .unwrap();
    assert_eq!(done["status"], "success");
    assert!(
        run(&client, "revoke_certificate", confirmed(&args, &token))
            .await
            .is_err()
    );
    delete.assert_calls(1);
    assert!(get.calls() >= 2);
}

#[tokio::test]
async fn changed_state_other_tool_target_or_expiry_is_refused() {
    let (server, client) = setup();
    let mut first = reply(&server, GET, "/v1/certificates/CERT1", 200, certificate());
    let writes = server.mock(|when, then| {
        when.method(DELETE).path_includes("/v1/");
        then.status(204);
    });
    let patches = server.mock(|when, then| {
        when.method(PATCH).path_includes("/v1/");
        then.status(204);
    });
    let args = json!({"certificate_id":"CERT1"});
    // A token cannot be used for another tool.
    let (token, _) = preview(&client, "revoke_certificate", &args).await;
    let other = json!({"certificate_id":"CERT1","activated":false});
    assert!(
        run(&client, "update_certificate", confirmed(&other, &token))
            .await
            .is_err()
    );
    // Expired.
    let (token, _) = preview(&client, "revoke_certificate", &args).await;
    confirm::expire(&token);
    let error = run(&client, "revoke_certificate", confirmed(&args, &token))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("expired"));
    // Remote state changed after the preview.
    let (token, _) = preview(&client, "revoke_certificate", &args).await;
    first.delete();
    let mut changed = certificate();
    changed["data"]["attributes"]["activated"] = json!(false);
    reply(&server, GET, "/v1/certificates/CERT1", 200, changed);
    let error = run(&client, "revoke_certificate", confirmed(&args, &token))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("changed"));
    writes.assert_calls(0);
    patches.assert_calls(0);
}

#[tokio::test]
async fn capability_disable_requires_membership_then_deletes() {
    let (server, client) = setup();
    reply(
        &server,
        GET,
        "/v1/bundleIds/B1/bundleIdCapabilities",
        200,
        json!({"data":[{"type":"bundleIdCapabilities","id":"B1_PUSH_NOTIFICATIONS"}]}),
    );
    let delete = server.mock(|when, then| {
        when.method(DELETE)
            .path("/v1/bundleIdCapabilities/B1_PUSH_NOTIFICATIONS");
        then.status(204);
    });
    let wrong = json!({"bundle_id":"B1","capability_id":"B2_MAPS"});
    assert!(
        run(&client, "disable_bundle_id_capability", wrong)
            .await
            .is_err()
    );
    let args = json!({"bundle_id":"B1","capability_id":"B1_PUSH_NOTIFICATIONS"});
    let (token, shown) = preview(&client, "disable_bundle_id_capability", &args).await;
    assert!(shown["warning"].as_str().unwrap().contains("profiles"));
    run(
        &client,
        "disable_bundle_id_capability",
        confirmed(&args, &token),
    )
    .await
    .unwrap();
    delete.assert_calls(1);
}

#[tokio::test]
async fn identifier_deletions_are_guarded() {
    let (server, client) = setup();
    for (name, key, resource, relations) in [
        (
            "delete_bundle_id",
            "bundle_id",
            "bundleIds",
            &["bundleIdCapabilities", "profiles"][..],
        ),
        (
            "delete_merchant_id",
            "merchant_id",
            "merchantIds",
            &["certificates"],
        ),
        (
            "delete_pass_type_id",
            "pass_type_id",
            "passTypeIds",
            &["certificates"],
        ),
    ] {
        let path = format!("/v1/{resource}/X1");
        for relation in relations {
            let path = format!("{path}/{relation}");
            reply(&server, GET, &path, 200, json!({"data":[]}));
        }
        reply(
            &server,
            GET,
            &path,
            200,
            json!({"data":{"type":resource,"id":"X1"}}),
        );
        let delete = server.mock(|when, then| {
            when.method(DELETE).path(&path);
            then.status(204);
        });
        let args = json!({key:"X1"});
        let (token, shown) = preview(&client, name, &args).await;
        assert_eq!(shown["target"][key], "X1");
        delete.assert_calls(0);
        run(&client, name, confirmed(&args, &token)).await.unwrap();
        delete.assert_calls(1);
    }
}
