//! Confirmations must cover every related resource, not the first page.
use super::{
    guarded::{confirmed, preview},
    *,
};
use crate::client::KeyType;

/// (tool, argument, resource collection, relation, other relations)
const DELETIONS: [(&str, &str, &str, &str, &[&str]); 4] = [
    (
        "delete_bundle_id",
        "bundle_id",
        "bundleIds",
        "profiles",
        &["bundleIdCapabilities"],
    ),
    (
        "delete_bundle_id",
        "bundle_id",
        "bundleIds",
        "bundleIdCapabilities",
        &["profiles"],
    ),
    (
        "delete_merchant_id",
        "merchant_id",
        "merchantIds",
        "certificates",
        &[],
    ),
    (
        "delete_pass_type_id",
        "pass_type_id",
        "passTypeIds",
        "certificates",
        &[],
    ),
];

fn items(kind: &str, range: std::ops::Range<usize>, renamed: Option<usize>) -> Vec<Value> {
    range
        .map(|n| {
            let name = if renamed == Some(n) {
                "changed"
            } else {
                "same"
            };
            json!({"type":kind,"id":format!("R{n}"),"attributes":{"name":name}})
        })
        .collect()
}
fn first_page<'a>(server: &'a MockServer, path: &str, body: Value) -> Mock<'a> {
    server.mock(|when, then| {
        when.method(GET)
            .path(path)
            .query_param("limit", "200")
            .query_param_missing("cursor");
        then.status(200).json_body(body);
    })
}
fn second_page<'a>(server: &'a MockServer, path: &str, body: Value) -> Mock<'a> {
    server.mock(|when, then| {
        when.method(GET).path(path).query_param("cursor", "two");
        then.status(200).json_body(body);
    })
}
fn next(server: &MockServer, path: &str) -> Value {
    json!({"next":server.url(format!("{path}?cursor=two&limit=200"))})
}
fn deletes(server: &MockServer) -> Mock<'_> {
    server.mock(|when, then| {
        when.method(DELETE);
        then.status(204);
    })
}

#[tokio::test]
async fn changes_beyond_the_first_fifty_relations_invalidate_the_token() {
    for (tool, key, resource, relation, others) in DELETIONS {
        let (server, client) = setup();
        let path = format!("/v1/{resource}/X1");
        reply(
            &server,
            GET,
            &path,
            200,
            json!({"data":{"type":resource,"id":"X1"}}),
        );
        for other in others {
            reply(
                &server,
                GET,
                &format!("{path}/{other}"),
                200,
                json!({"data":[]}),
            );
        }
        let related = format!("{path}/{relation}");
        first_page(
            &server,
            &related,
            json!({"data":items(relation, 0..50, None),"links":next(&server, &related)}),
        );
        let paging = json!({"paging":{"total":60,"limit":200}});
        let page = |changed| json!({"data":items(relation, 50..60, changed),"meta":paging});
        let mut before = second_page(&server, &related, page(None));
        let delete = deletes(&server);
        let args = json!({key:"X1"});

        let (token, shown) = preview(&client, tool, &args).await;
        let included = shown["current_state"]["included"].as_array().unwrap();
        assert_eq!(included.len(), 60, "{tool} {relation}");
        before.delete();
        let mut after = second_page(&server, &related, page(Some(55)));
        let error = run(&client, tool, confirmed(&args, &token))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("changed since"), "{tool}: {error}");
        delete.assert_calls(0);

        // Unchanged pages still confirm.
        let (token, _) = preview(&client, tool, &args).await;
        run(&client, tool, confirmed(&args, &token)).await.unwrap();
        delete.assert_calls(1);
        after.delete();
    }
}

#[tokio::test]
async fn partial_relations_are_refused_without_a_token() {
    let related = "/v1/merchantIds/X1/certificates";
    let data = || items("certificates", 0..50, None);
    for (case, expected, first, second) in [
        (
            "total above the returned count",
            "more resources exist",
            json!({"data":data(),"meta":{"paging":{"total":51,"limit":50}}}),
            None,
        ),
        (
            "cursor without a next link",
            "more resources exist",
            json!({"data":data(),"meta":{"paging":{"limit":50,"nextCursor":"two"}}}),
            None,
        ),
        (
            "missing data",
            "data is not a list",
            json!({"links":{}}),
            None,
        ),
        (
            "resource without an ID",
            "without an ID",
            json!({"data":[{}]}),
            None,
        ),
        (
            "next link that is not a string",
            "invalid next link",
            json!({"data":data(),"links":{"next":7}}),
            None,
        ),
        (
            "next link to another collection",
            "does not belong",
            json!({"data":data(),"links":"elsewhere"}),
            None,
        ),
        (
            "repeated resource",
            "changed while it was read",
            json!({"data":data(),"links":"next"}),
            Some(json!({"data":items("certificates", 49..60, None)})),
        ),
        (
            "endless pages",
            "more pages than",
            json!({"data":data(),"links":"next"}),
            Some(json!({"data":[],"links":"next"})),
        ),
    ] {
        let (server, client) = setup();
        reply(
            &server,
            GET,
            "/v1/merchantIds/X1",
            200,
            json!({"data":{"type":"merchantIds","id":"X1"}}),
        );
        let link = |mut page: Value| {
            if page["links"] == "next" {
                page["links"] = next(&server, related);
            }
            if page["links"] == "elsewhere" {
                page["links"] = next(&server, "/v1/users");
            }
            page
        };
        first_page(&server, related, link(first));
        if let Some(second) = second {
            second_page(&server, related, link(second));
        }
        let delete = deletes(&server);
        let result = run(&client, "delete_merchant_id", json!({"merchant_id":"X1"})).await;
        let error = result.expect_err(case).to_string();
        assert!(error.contains(expected), "{case}: {error}");
        delete.assert_calls(0);
    }
}

#[tokio::test]
async fn failed_second_page_is_refused_without_a_token() {
    let (server, client) = setup();
    let related = "/v1/merchantIds/X1/certificates";
    reply(
        &server,
        GET,
        "/v1/merchantIds/X1",
        200,
        json!({"data":{"type":"merchantIds","id":"X1"}}),
    );
    first_page(
        &server,
        related,
        json!({"data":items("certificates", 0..50, None),"links":next(&server, related)}),
    );
    server.mock(|when, then| {
        when.method(GET).path(related).query_param("cursor", "two");
        then.status(403);
    });
    let args = json!({"merchant_id":"X1"});
    assert!(run(&client, "delete_merchant_id", args).await.is_err());
}

#[tokio::test]
async fn capability_on_a_later_page_can_be_disabled() {
    let (server, client) = setup();
    let related = "/v1/bundleIds/B1/bundleIdCapabilities";
    first_page(
        &server,
        related,
        json!({"data":items("bundleIdCapabilities", 0..200, None),"links":next(&server, related)}),
    );
    second_page(
        &server,
        related,
        json!({"data":items("bundleIdCapabilities", 200..201, None)}),
    );
    let args = json!({"bundle_id":"B1","capability_id":"R200"});
    let (_, shown) = preview(&client, "disable_bundle_id_capability", &args).await;
    assert_eq!(shown["current_state"]["id"], "R200");
}

#[test]
fn binding_depends_on_profile_and_key_type() {
    let plan = confirm::Plan {
        tool: "revoke_certificate",
        target: json!({"certificate_id":"C1"}),
        current: json!({"id":"C1"}),
        method: "DELETE",
        path: "/v1/certificates/C1".into(),
        body: None,
        warning: "",
    };
    let bindings: std::collections::HashSet<_> = [
        (None, None),
        (None, Some("team")),
        (Some("team"), None),
        (Some("a"), Some("team")),
        (Some("b"), Some("team")),
        (Some("a"), Some("individual")),
    ]
    .into_iter()
    .map(|(profile, key_type)| confirm::binding(profile, key_type, &plan))
    .collect();
    assert_eq!(bindings.len(), 6);
}

#[tokio::test]
async fn token_from_another_credential_kind_is_refused() {
    use p256::pkcs8::{EncodePrivateKey, LineEnding};
    let (server, client) = setup();
    let pem = p256::SecretKey::random(&mut rand_core::OsRng)
        .to_pkcs8_pem(LineEnding::LF)
        .unwrap();
    let team = ApiClient::with_key("test-issuer", "TESTKEY", pem.as_bytes())
        .unwrap()
        .with_loopback_endpoint(&server.base_url())
        .unwrap();
    assert_eq!(team.key_type(), Some(KeyType::Team));
    reply(&server, GET, "/v1/certificates/CERT1", 200, certificate());
    let delete = deletes(&server);
    let args = json!({"certificate_id":"CERT1"});
    let (token, _) = preview(&client, "revoke_certificate", &args).await;
    assert!(
        run(&team, "revoke_certificate", confirmed(&args, &token))
            .await
            .is_err()
    );
    delete.assert_calls(0);
}
