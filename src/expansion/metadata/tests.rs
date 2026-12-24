//! Offline tests against a loopback mock server.
use super::*;
use httpmock::MockServer;
use serde_json::json;

mod apply_tests;
mod catalogue;
mod merchandising;
mod plan_tests;

pub fn client(server: &MockServer) -> ApiClient {
    ApiClient::with_endpoint(&server.base_url()).unwrap()
}
pub async fn run(server: &MockServer, name: &str, args: Value) -> Result<Value> {
    handle(&client(server), name, &args)
        .await
        .map(|value| value.expect("known tool"))
}
pub fn localization(id: &str, locale: &str, attributes: Value) -> Value {
    let mut attributes = attributes;
    attributes["locale"] = json!(locale);
    json!({"type":"appStoreVersionLocalizations","id":id,"attributes":attributes})
}
pub fn version(id: &str, app: &str, state: &str) -> Value {
    json!({"data":{
        "type":"appStoreVersions","id":id,
        "attributes":{"platform":"IOS","versionString":"2.0","appVersionState":state},
        "relationships":{"app":{"data":{"type":"apps","id":app}}}
    }})
}
