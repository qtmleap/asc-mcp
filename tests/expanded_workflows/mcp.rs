//! JSON-RPC client over `Server::dispatch`: what a real MCP client can do.
use crate::apple::Apple;
use asc_mcp::{
    client::ApiClient,
    protocol::{Server, Session},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub struct Mcp {
    server: Server,
    session: Session,
    tools: BTreeMap<String, Value>,
}

/// A preview of a guarded write, and the arguments that confirm it.
pub struct Preview {
    pub plan: Value,
    pub confirmed: Value,
}

impl Mcp {
    pub async fn connect(apple: &Apple) -> Self {
        let mut mcp = Self {
            server: Server {
                api: Some(ApiClient::with_endpoint(&apple.origin).unwrap()),
                reviewer: None,
                developer: None,
            },
            session: Session::default(),
            tools: BTreeMap::new(),
        };
        mcp.rpc(
            "initialize",
            json!({"protocolVersion":"2025-11-25","capabilities":{},
                "clientInfo":{"name":"expanded-workflows","version":"1"}}),
        )
        .await;
        let listed = mcp.rpc("tools/list", json!({})).await;
        for tool in listed["tools"].as_array().expect("tools/list") {
            let name = tool["name"].as_str().unwrap().to_owned();
            assert!(
                mcp.tools.insert(name.clone(), tool.clone()).is_none(),
                "{name} is listed twice"
            );
        }
        mcp
    }

    async fn rpc(&self, method: &str, params: Value) -> Value {
        let request = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
        let reply = self.server.dispatch(&request, &self.session).await.unwrap();
        assert!(reply.get("error").is_none(), "{method}: {reply}");
        reply["result"].clone()
    }

    /// The listed descriptor; a client may only use what is in it.
    pub fn tool(&self, name: &str) -> &Value {
        self.tools
            .get(name)
            .unwrap_or_else(|| panic!("tools/list does not offer {name}"))
    }

    async fn call(&self, name: &str, arguments: &Value) -> Value {
        let properties = &self.tool(name)["inputSchema"]["properties"];
        for key in arguments.as_object().unwrap().keys() {
            assert!(
                properties.get(key).is_some(),
                "{name} does not advertise {key}; it has {:?}",
                properties.as_object().map(|p| p.keys().collect::<Vec<_>>())
            );
        }
        self.rpc("tools/call", json!({"name":name,"arguments":arguments}))
            .await
    }

    /// A successful call; returns `structuredContent`.
    pub async fn ok(&self, name: &str, arguments: Value) -> Value {
        let result = self.call(name, &arguments).await;
        assert_eq!(result["isError"], false, "{name}: {result}");
        result["structuredContent"].clone()
    }

    /// A refused call. `reason` keeps an unrelated failure from passing.
    pub async fn refused(&self, name: &str, arguments: Value, reason: &str) {
        let result = self.call(name, &arguments).await;
        assert_eq!(result["isError"], true, "{name} should fail: {result}");
        assert!(
            result.to_string().contains(reason),
            "{name} failed for another reason than {reason:?}: {result}"
        );
    }

    /// Previews a guarded write and proves that the preview only read.
    pub async fn preview(&self, apple: &Apple, name: &str, arguments: Value) -> Preview {
        let mark = apple.mark();
        let plan = self.ok(name, arguments.clone()).await;
        let sent = apple.since(mark);
        assert!(!sent.is_empty(), "{name}: the preview resolved nothing");
        assert!(
            sent.iter().all(|e| e.method == "GET"),
            "{name}: a preview wrote: {sent:?}"
        );
        assert_eq!(plan["write_performed"], false, "{name}: {plan}");
        let mut confirmed = arguments;
        confirmed["dry_run"] = json!(false);
        confirmed["confirmation_token"] = plan["confirmation_token"].clone();
        Preview { plan, confirmed }
    }

    pub async fn confirm(&self, name: &str, preview: &Preview) -> Value {
        self.ok(name, preview.confirmed.clone()).await
    }

    /// Confirming must fail without sending any write.
    pub async fn confirm_refused(
        &self,
        apple: &Apple,
        name: &str,
        preview: &Preview,
        reason: &str,
    ) {
        let mark = apple.mark();
        self.refused(name, preview.confirmed.clone(), reason).await;
        assert_eq!(apple.writes(mark), Vec::<String>::new(), "{name}");
    }

    /// Preview, then confirm. The writes sent must be the ones previewed.
    pub async fn guarded(&self, apple: &Apple, name: &str, arguments: Value) -> Value {
        let preview = self.preview(apple, name, arguments).await;
        let mark = apple.mark();
        let result = self.confirm(name, &preview).await;
        let sent: Vec<_> = apple
            .since(mark)
            .into_iter()
            .filter(|e| e.method != "GET")
            .collect();
        let planned = preview.plan["requests"].as_array().unwrap();
        assert_eq!(sent.len(), planned.len(), "{name}: {sent:?}");
        for (sent, planned) in sent.iter().zip(planned) {
            assert_eq!(sent.method, planned["method"], "{name}");
            // Later steps carry an ID that Apple assigns in the first one.
            if !planned.to_string().contains("${") {
                assert_eq!(sent.path, planned["path"], "{name}");
                assert_eq!(sent.body, planned["body"], "{name}");
            }
        }
        result
    }
}

/// The ID of the one resource in a response.
pub fn id(response: &Value) -> String {
    let data = match &response["data"] {
        Value::Array(items) => {
            assert_eq!(items.len(), 1, "expected one match: {response}");
            &items[0]
        }
        data => data,
    };
    data["id"]
        .as_str()
        .unwrap_or_else(|| panic!("no resource ID in {response}"))
        .to_owned()
}

/// IDs of a list response, in order.
pub fn ids(response: &Value) -> Vec<String> {
    response["data"]
        .as_array()
        .unwrap_or_else(|| panic!("not a list: {response}"))
        .iter()
        .map(|item| item["id"].as_str().unwrap().to_owned())
        .collect()
}
